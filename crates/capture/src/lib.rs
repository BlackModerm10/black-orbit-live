//! Captura de ventanas con Windows Graphics Capture (sin inyección en el proceso del juego).

mod media;
mod thumbs;
mod webcam;

use std::sync::Mutex;

pub use media::{MediaFile, shuffle};
pub use thumbs::Thumbs;
pub use webcam::{Webcam, list_cameras};

use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    Graphics::{
        Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession},
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
    },
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, RECT},
        Graphics::{
            Direct3D11::{ID3D11Device, ID3D11Texture2D},
            Dxgi::IDXGIDevice,
            Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
        },
        System::{
            Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
            WinRT::{
                Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
                Graphics::Capture::IGraphicsCaptureItemInterop,
            },
        },
        UI::WindowsAndMessaging::{EnumWindows, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible},
    },
    core::{BOOL, Interface, PWSTR, Result},
};

/// Ventana visible más grande cuyo ejecutable se llama `exe` (p. ej. `osu!.exe`).
pub fn find_window_by_process(exe: &str) -> Option<HWND> {
    struct Search<'a> {
        exe: &'a str,
        best: Option<(HWND, i64)>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let s = unsafe { &mut *(lp.0 as *mut Search) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return true.into();
        }
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if process_exe_name(pid).is_some_and(|n| n.eq_ignore_ascii_case(s.exe)) {
            let mut r = RECT::default();
            let _ = unsafe { GetWindowRect(hwnd, &mut r) };
            let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
            if s.best.is_none_or(|(_, a)| area > a) {
                s.best = Some((hwnd, area));
            }
        }
        true.into()
    }
    let mut s = Search { exe, best: None };
    let _ = unsafe { EnumWindows(Some(cb), LPARAM(&mut s as *mut _ as isize)) };
    s.best.map(|(h, _)| h)
}

/// Monitores en el orden de Windows: (identificador, tamaño, principal).
fn monitors() -> Vec<(HMONITOR, (i32, i32), bool)> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = unsafe { &mut *(lp.0 as *mut Vec<(HMONITOR, (i32, i32), bool)>) };
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if unsafe { GetMonitorInfoW(m, &mut info) }.as_bool() {
            let r = info.rcMonitor;
            v.push((m, (r.right - r.left, r.bottom - r.top), info.dwFlags & windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY != 0));
        }
        true.into()
    }
    let mut v = Vec::new();
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut v as *mut _ as isize)) };
    v
}

/// Las pantallas para elegir, en el orden de `Target::Display`: «Pantalla 1 · 1920×1080 (principal)».
pub fn list_monitors() -> Vec<String> {
    monitors().iter().enumerate().map(|(i, (_, (w, h), main))| format!("Pantalla {} · {w}×{h}{}", i + 1, if *main { " (principal)" } else { "" })).collect()
}

/// Posición y tamaño de cada pantalla en el escritorio (x, y, ancho, alto), en el orden de `list_monitors`.
pub fn monitor_rects() -> Vec<[i32; 4]> {
    monitors()
        .iter()
        .filter_map(|(m, ..)| {
            let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            unsafe { GetMonitorInfoW(*m, &mut info) }.as_bool().then(|| {
                let r = info.rcMonitor;
                [r.left, r.top, r.right - r.left, r.bottom - r.top]
            })
        })
        .collect()
}

/// Ventanas visibles con título, para elegir qué capturar: (ejecutable, título), sin repetir ejecutable.
pub fn list_windows() -> Vec<(String, String)> {
    // ventanas de Windows que salen como visibles pero no son nada que capturar (o son esta misma app)
    // msedgewebview2: suelto (sin dueño) solo sale el navegador de nuestras capas web
    const SYSTEM: [&str; 9] = ["ApplicationFrameHost.exe", "TextInputHost.exe", "SystemSettings.exe", "ShellExperienceHost.exe", "StartMenuExperienceHost.exe", "SearchHost.exe", "LockApp.exe", "blackorbit.exe", "msedgewebview2.exe"];
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let v = unsafe { &mut *(lp.0 as *mut Vec<(String, String)>) };
        let mut title = [0u16; 256];
        let n = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(hwnd, &mut title) };
        if n > 0 && unsafe { IsWindowVisible(hwnd) }.as_bool() && unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindow(hwnd, windows::Win32::UI::WindowsAndMessaging::GW_OWNER) }.is_err() {
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            if let Some(exe) = process_exe_name(pid)
                && !SYSTEM.iter().any(|s| s.eq_ignore_ascii_case(&exe))
                && !v.iter().any(|(e, _)| e.eq_ignore_ascii_case(&exe))
            {
                v.push((exe, String::from_utf16_lossy(&title[..n as usize])));
            }
        }
        true.into()
    }
    let mut v: Vec<(String, String)> = Vec::new();
    let _ = unsafe { EnumWindows(Some(cb), LPARAM(&mut v as *mut _ as isize)) };
    v.sort_by_key(|(e, _)| e.to_lowercase());
    v
}

/// Una ventana de este proceso por su título exacto (las ventanas aparte de la interfaz, como «Añadir»).
pub fn own_window_titled(title: &str) -> Option<isize> {
    struct Search {
        title: Vec<u16>,
        found: Option<isize>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let s = unsafe { &mut *(lp.0 as *mut Search) };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == std::process::id() {
            let mut buf = [0u16; 256];
            let n = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(hwnd, &mut buf) } as usize;
            if buf[..n] == s.title[..] {
                s.found = Some(hwnd.0 as isize);
                return false.into();
            }
        }
        true.into()
    }
    let mut s = Search { title: title.encode_utf16().collect(), found: None };
    let _ = unsafe { EnumWindows(Some(cb), LPARAM(&mut s as *mut _ as isize)) };
    s.found
}

/// Ejecutable de la ventana que tiene el foco (la que está delante), p. ej. «osu!.exe».
pub fn foreground_exe() -> Option<String> {
    let hwnd = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid != 0).then(|| process_exe_name(pid)).flatten()
}

/// La ventana de este programa se ve aunque otra esté delante: no está minimizada y está en otro monitor
/// que la ventana en primer plano (p. ej. la app en el segundo monitor mientras se juega en el primero).
pub fn own_window_visible_beside_foreground() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsIconic};
    let Some(exe) = std::env::current_exe().ok().and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned())) else { return false };
    let Some(own) = find_window_by_process(&exe) else { return false };
    unsafe { !IsIconic(own).as_bool() && MonitorFromWindow(own, MONITOR_DEFAULTTONEAREST) != MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTONEAREST) }
}

/// La ventana `title` de este proceso está minimizada (nadie ve su vista previa). Por título y no por ejecutable:
/// minimizada no es la más grande, y con otra instancia abierta se miraría la suya.
pub fn own_window_minimized(title: &str) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::IsIconic;
    own_window_titled(title).is_some_and(|w| unsafe { IsIconic(HWND(w as _)) }.as_bool())
}

fn process_exe_name(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit('\\').next().map(str::to_owned)
    }
}

/// El dispositivo WinRT de Direct3D envuelve un ID3D11Device, que es seguro entre hilos,
/// pero el binding no lo marca como Send/Sync.
struct SharedDevice(IDirect3DDevice);
unsafe impl Send for SharedDevice {}
unsafe impl Sync for SharedDevice {}

/// Qué capturar.
#[derive(Clone, Copy)]
pub enum Target {
    Window(HWND),
    MonitorOf(HWND),
    /// Un monitor por su número en `list_monitors` (0 = el primero).
    Display(usize),
}

/// Captura activa de una ventana. Se detiene al soltarla.
pub struct WindowCapture {
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
}

const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;

impl WindowCapture {
    /// `on_frame` recibe la textura del fotograma y su marca de tiempo (unidades de 100 ns, reloj QPC).
    /// La textura pertenece al pool y se reutiliza: hay que copiarla antes de volver.
    /// `max_fps` limita la frecuencia de captura (el juego puede ir a 1000+ FPS; no necesitamos más que la salida).
    pub fn start(
        device: &ID3D11Device,
        target: Target,
        max_fps: u32,
        on_frame: impl FnMut(&ID3D11Texture2D, i64) + Send + 'static,
    ) -> Result<Self> {
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = match target {
            Target::Window(hwnd) => unsafe { interop.CreateForWindow(hwnd)? },
            // el monitor donde está la ventana: sirve con juegos en pantalla completa exclusiva
            Target::MonitorOf(hwnd) => unsafe { interop.CreateForMonitor(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST))? },
            Target::Display(i) => {
                let m = monitors().get(i).map(|m| m.0).ok_or_else(|| windows::core::Error::new(windows::Win32::Foundation::E_INVALIDARG, format!("no hay pantalla {}", i + 1)))?;
                unsafe { interop.CreateForMonitor(m)? }
            }
        };
        Self::start_item(device, &item, max_fps, on_frame)
    }

    /// Igual que `start`, con cualquier origen (por ejemplo un visual de composición: la fuente web).
    pub fn start_item(
        device: &ID3D11Device,
        item: &GraphicsCaptureItem,
        max_fps: u32,
        on_frame: impl FnMut(&ID3D11Texture2D, i64) + Send + 'static,
    ) -> Result<Self> {
        let dxgi: IDXGIDevice = device.cast()?;
        let d3d = SharedDevice(unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?);

        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d3d.0, FORMAT, 2, size)?;
        let session = pool.CreateCaptureSession(item)?;
        let _ = session.SetIsBorderRequired(false); // sin borde amarillo (Windows 11)
        let _ = session.SetIsCursorCaptureEnabled(false); // osu! y la mayoría de juegos dibujan su propio cursor
        if max_fps > 0 {
            let _ = session.SetMinUpdateInterval(TimeSpan { duration: 10_000_000 / max_fps as i64 });
        }

        let state = Mutex::new((size, on_frame));
        pool.FrameArrived(&TypedEventHandler::new(move |pool: windows::core::Ref<Direct3D11CaptureFramePool>, _| {
            let d3d = &d3d;
            let pool = pool.ok()?;
            let frame = pool.TryGetNextFrame()?;
            let mut st = state.lock().unwrap();
            let content = frame.ContentSize()?;
            if content != st.0 {
                // la ventana cambió de tamaño: el pool necesita buffers nuevos
                pool.Recreate(&d3d.0, FORMAT, 2, content)?;
                st.0 = content;
            }
            let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
            let tex: ID3D11Texture2D = unsafe { access.GetInterface()? };
            (st.1)(&tex, frame.SystemRelativeTime()?.duration);
            Ok(())
        }))?;
        session.StartCapture()?;
        Ok(Self { session, pool })
    }
}

impl Drop for WindowCapture {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

/// Resumen de los intervalos entre fotogramas capturados.
#[derive(Debug, PartialEq)]
pub struct FrameStats {
    pub frames: usize,
    pub avg_fps: f64,
    pub max_gap_ms: f64,
    pub p99_gap_ms: f64,
}

/// `times` en unidades de 100 ns, en orden de llegada.
pub fn frame_stats(times: &[i64]) -> Option<FrameStats> {
    if times.len() < 2 {
        return None;
    }
    let mut gaps: Vec<f64> = times.windows(2).map(|w| (w[1] - w[0]) as f64 / 10_000.0).collect();
    let span_ms = (times[times.len() - 1] - times[0]) as f64 / 10_000.0;
    gaps.sort_by(f64::total_cmp);
    let p99 = gaps[((gaps.len() as f64 * 0.99).ceil() as usize).saturating_sub(1)];
    Some(FrameStats {
        frames: times.len(),
        avg_fps: (times.len() - 1) as f64 / (span_ms / 1000.0),
        max_gap_ms: *gaps.last().unwrap(),
        p99_gap_ms: p99,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_of_steady_60fps_with_one_hitch() {
        let mut t: Vec<i64> = (0..100).map(|i| i * 166_667).collect();
        t.push(t[99] + 500_000); // un parón de 50 ms
        let s = frame_stats(&t).unwrap();
        assert_eq!(s.frames, 101);
        assert!((s.max_gap_ms - 50.0).abs() < 0.01);
        assert!((s.p99_gap_ms - 16.6667).abs() < 0.01);
        assert!(s.avg_fps > 55.0 && s.avg_fps < 60.0);
        assert_eq!(frame_stats(&[1]), None);
    }
}

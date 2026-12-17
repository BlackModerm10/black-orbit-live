//! Prueba de captura: mide FPS, CPU y RAM capturando la ventana de un juego.
//! Uso: cargo run -p capture --example probe --release -- [proceso.exe] [segundos] [fps_max]
//! Por defecto: osu!.exe 20 60. Guarda el primer fotograma en capture-probe.bmp para comprobar que no sale negro.

use std::{
    env,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use capture::{Target, WindowCapture, find_window_by_process, frame_stats};
use windows::{
    Win32::{
        Foundation::{FILETIME, HMODULE},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::*,
            Dxgi::IDXGIDevice,
        },
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{GetCurrentProcess, GetProcessTimes},
            WinRT::{RO_INIT_MULTITHREADED, RoInitialize},
        },
    },
    core::{Interface, Result},
};

/// El contexto inmediato solo se usa desde el hilo de captura.
struct Gpu(ID3D11Device, ID3D11DeviceContext);
unsafe impl Send for Gpu {}

#[derive(Default)]
struct Shared {
    times: Vec<i64>,
    size: (u32, u32),
    snapshot_done: bool,
    snapshot_err: Option<String>,
    brightness: f64,
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let exe = args.next().unwrap_or_else(|| "osu!.exe".into());
    let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(20);
    let max_fps: u32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(60);

    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
    // "monitor:osu!.exe" captura el monitor entero donde está la ventana del juego
    let (monitor, exe) = match exe.strip_prefix("monitor:") {
        Some(e) => (true, e.to_owned()),
        None => (false, exe),
    };
    let Some(hwnd) = find_window_by_process(&exe) else {
        eprintln!("No encuentro ninguna ventana visible de {exe}. ¿Está abierto?");
        std::process::exit(1);
    };
    let target = if monitor { Target::MonitorOf(hwnd) } else { Target::Window(hwnd) };

    let (device, ctx) = create_device()?;
    let adapter = unsafe { device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()? };
    let name = String::from_utf16_lossy(&adapter.Description);
    println!("GPU: {}", name.trim_end_matches('\0'));
    println!("Capturando {exe} durante {secs} s (máx. {max_fps} FPS)...");

    let shared = Arc::new(Mutex::new(Shared::default()));
    let start = Instant::now();
    let gpu = Gpu(device.clone(), ctx);
    let sh = shared.clone();
    let cap = WindowCapture::start(&device, target, max_fps, move |tex, t| {
        let mut s = sh.lock().unwrap();
        s.times.push(t);
        if !s.snapshot_done {
            s.snapshot_done = true;
            match snapshot(&gpu, tex) {
                Ok((w, h, px)) => {
                    s.size = (w, h);
                    s.brightness = px.as_chunks::<4>().0.iter().map(|p| (p[0] as u32 + p[1] as u32 + p[2] as u32) as f64 / 3.0).sum::<f64>()
                        / (px.len() / 4).max(1) as f64;
                    if let Err(e) = write_bmp("capture-probe.bmp", w, h, &px) {
                        s.snapshot_err = Some(e.to_string());
                    }
                }
                Err(e) => s.snapshot_err = Some(e.to_string()),
            }
        }
    })?;

    let cpu0 = process_cpu_100ns();
    let mut last = 0;
    for i in 1..=secs {
        thread::sleep(Duration::from_secs(1));
        let n = shared.lock().unwrap().times.len();
        println!("  {i:>3} s: {} fotogramas/s", n - last);
        last = n;
    }
    let wall = start.elapsed().as_secs_f64();
    let cpu = (process_cpu_100ns() - cpu0) as f64 / 1e7;
    drop(cap);

    let s = shared.lock().unwrap();
    let cores = thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    let (ws, private) = memory_mb();
    println!("\n--- Resultado ---");
    match frame_stats(&s.times) {
        Some(st) => println!(
            "Fotogramas: {} | media {:.1} FPS | p99 entre fotogramas {:.1} ms | peor {:.1} ms",
            st.frames, st.avg_fps, st.p99_gap_ms, st.max_gap_ms
        ),
        None if s.times.len() == 1 => {
            println!("Solo 1 fotograma: la ventana no cambió (la captura solo entrega fotogramas cuando hay movimiento).")
        }
        None => println!("No llegó ningún fotograma: la ventana no se puede capturar así (¿minimizada o pantalla completa exclusiva?)."),
    }
    println!("CPU de la app: {:.2} % del total ({:.2} % de un núcleo)", cpu / wall / cores * 100.0, cpu / wall * 100.0);
    println!("RAM: {ws:.0} MB en uso, {private:.0} MB privados");
    match (&s.snapshot_err, s.snapshot_done) {
        (Some(e), _) => println!("Imagen: error al guardarla: {e}"),
        (None, true) => println!(
            "Imagen: capture-probe.bmp ({}x{}), brillo medio {:.0}/255{}",
            s.size.0,
            s.size.1,
            s.brightness,
            if s.brightness < 2.0 { " ⚠ parece negra" } else { "" }
        ),
        (None, false) => println!("Imagen: no se guardó (no llegó ningún fotograma)"),
    }
    Ok(())
}

fn create_device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut dev, mut ctx) = (None, None);
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut ctx),
        )?
    };
    Ok((dev.unwrap(), ctx.unwrap()))
}

/// Copia la textura a memoria de CPU (solo para la prueba; el motor real nunca hará esto).
fn snapshot(gpu: &Gpu, tex: &ID3D11Texture2D) -> Result<(u32, u32, Vec<u8>)> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { tex.GetDesc(&mut desc) };
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = Default::default();
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as _;
    desc.MiscFlags = Default::default();
    let mut staging = None;
    unsafe { gpu.0.CreateTexture2D(&desc, None, Some(&mut staging))? };
    let staging = staging.unwrap();
    let (w, h) = (desc.Width, desc.Height);
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    unsafe {
        gpu.1.CopyResource(&staging, tex);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        gpu.1.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        for y in 0..h as usize {
            let row = (m.pData as *const u8).add(y * m.RowPitch as usize);
            px.extend_from_slice(std::slice::from_raw_parts(row, w as usize * 4));
        }
        gpu.1.Unmap(&staging, 0);
    }
    Ok((w, h, px))
}

/// BMP de 32 bits de arriba abajo; los píxeles ya vienen en BGRA.
fn write_bmp(path: &str, w: u32, h: u32, bgra: &[u8]) -> std::io::Result<()> {
    let mut f = Vec::with_capacity(54 + bgra.len());
    f.extend(b"BM");
    f.extend((54 + bgra.len() as u32).to_le_bytes());
    f.extend(0u32.to_le_bytes());
    f.extend(54u32.to_le_bytes());
    f.extend(40u32.to_le_bytes());
    f.extend((w as i32).to_le_bytes());
    f.extend((-(h as i32)).to_le_bytes());
    f.extend(1u16.to_le_bytes());
    f.extend(32u16.to_le_bytes());
    f.extend([0u8; 24]);
    f.extend_from_slice(bgra);
    std::fs::write(path, f)
}

fn process_cpu_100ns() -> u64 {
    let ft = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
    let (mut c, mut e, mut k, mut u) = Default::default();
    let _ = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
    ft(k) + ft(u)
}

fn memory_mb() -> (f64, f64) {
    let mut pmc = PROCESS_MEMORY_COUNTERS::default();
    let _ = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, size_of::<PROCESS_MEMORY_COUNTERS>() as u32) };
    let mb = |b: usize| b as f64 / 1024.0 / 1024.0;
    (mb(pmc.WorkingSetSize), mb(pmc.PagefileUsage))
}

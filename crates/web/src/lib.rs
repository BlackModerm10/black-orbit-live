//! Fuente de navegador (overlays web: alertas, chat, widgets) con WebView2, el navegador que ya trae Windows.
//!
//! WebView2 no dibuja en una textura por sí solo: se aloja en un visual de composición (sin ventana visible)
//! y ese visual se captura con Windows Graphics Capture, como el juego. La captura llega con alfa
//! premultiplicado, el mismo que usa el compositor de la app.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
    thread,
};

use capture::WindowCapture;
use w62::core::Interface as _;
use webview2_com::{
    CoreWebView2EnvironmentOptions, CreateCoreWebView2CompositionControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_COLOR, CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2CompositionController, ICoreWebView2Controller, ICoreWebView2Controller2,
        ICoreWebView2Environment3, ICoreWebView2EnvironmentOptions,
    },
};
use windows::{
    Foundation::Numerics::Vector2,
    Graphics::Capture::GraphicsCaptureItem,
    System::DispatcherQueueController,
    UI::Composition::{Compositor, Visual},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
            LibraryLoader::GetModuleHandleW,
            Threading::GetCurrentThreadId,
            WinRT::{CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions},
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, MSG, PostThreadMessageW, RegisterClassW, TranslateMessage, WM_QUIT,
            WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
        },
    },
    core::{Interface, w},
};

/// Página web viva. Al soltarla se cierra el navegador.
pub struct WebSource {
    thread_id: u32,
    thread: Option<thread::JoinHandle<()>>,
    /// Fotogramas recibidos (la página solo produce uno nuevo cuando cambia algo).
    pub frames: Arc<AtomicU32>,
}

impl WebSource {
    /// Abre `url` a `size` píxeles; `on_frame` recibe cada fotograma (hay que copiarlo antes de volver).
    pub fn start(device: &ID3D11Device, url: &str, size: (u32, u32), max_fps: u32, on_frame: impl FnMut(&ID3D11Texture2D) + Send + 'static) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel();
        let frames = Arc::new(AtomicU32::new(0));
        let (device, url, count) = (SendDevice(device.clone()), url.to_string(), frames.clone());
        let thread = thread::Builder::new()
            .name("web".into())
            .spawn(move || {
                let device = device;
                match open(&device.0, &url, size, max_fps, count, on_frame) {
                    Ok(_alive) => {
                        let _ = tx.send(Ok(unsafe { GetCurrentThreadId() }));
                        // WebView2 y la composición viven de los mensajes de este hilo
                        let mut msg = MSG::default();
                        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                            unsafe {
                                let _ = TranslateMessage(&msg);
                                DispatchMessageW(&msg);
                            }
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        let thread_id = rx.recv().map_err(|_| "el hilo del navegador terminó sin responder".to_string())??;
        Ok(Self { thread_id, thread: Some(thread), frames })
    }
}

impl Drop for WebSource {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct SendDevice(ID3D11Device);
unsafe impl Send for SendDevice {}

/// Todo lo que debe seguir vivo mientras se muestra la página.
struct Alive {
    _queue: DispatcherQueueController,
    _controller: ICoreWebView2CompositionController,
    _capture: WindowCapture,
    host: HWND,
}

impl Drop for Alive {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.host);
        }
    }
}

extern "system" fn host_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Tope de FPS de las páginas (OBS usa 30 por defecto): un overlay a 60 se ve fluido y cuesta un tercio que a 180.
const WEB_FPS: u32 = 60;

fn web_fps(canvas_fps: u32) -> u32 {
    if canvas_fps == 0 { WEB_FPS } else { canvas_fps.min(WEB_FPS) }
}

/// requestAnimationFrame a FPS como mucho: las llamadas se juntan y se sueltan en el primer vsync tras 1/FPS s.
const THROTTLE_JS: &str = r#"(() => {
  const step = 1000 / FPS - 1, raf = window.requestAnimationFrame.bind(window);
  let queue = new Map(), id = 0, last = 0, pumping = false;
  const pump = t => {
    if (t - last < step) { raf(pump); return; }
    last = t; pumping = false;
    const q = queue; queue = new Map();
    q.forEach(cb => { try { cb(t); } catch (e) { setTimeout(() => { throw e; }); } });
  };
  window.requestAnimationFrame = cb => { queue.set(++id, cb); if (!pumping) { pumping = true; raf(pump); } return id; };
  window.cancelAnimationFrame = i => { queue.delete(i); };
})();"#;

fn open(device: &ID3D11Device, url: &str, (w, h): (u32, u32), max_fps: u32, count: Arc<AtomicU32>, mut on_frame: impl FnMut(&ID3D11Texture2D) + Send + 'static) -> Result<Alive, String> {
    let err = |what: &'static str| move |e: windows::core::Error| format!("{what}: {}", e.message());
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().map_err(err("COM"))?;
    // Windows.UI.Composition necesita una cola de mensajes WinRT en el hilo
    let queue = unsafe { CreateDispatcherQueueController(DispatcherQueueOptions { dwSize: size_of::<DispatcherQueueOptions>() as u32, threadType: DQTYPE_THREAD_CURRENT, apartmentType: DQTAT_COM_STA }) }.map_err(err("cola de composición"))?;

    // ventana anfitriona que nunca se muestra: WebView2 la pide para el DPI y la entrada
    let host = unsafe {
        let inst = GetModuleHandleW(None).map_err(err("módulo"))?;
        let class = WNDCLASSW { lpfnWndProc: Some(host_proc), hInstance: inst.into(), lpszClassName: w!("blackorbit-web"), ..Default::default() };
        RegisterClassW(&class);
        // fuera de toda pantalla: WebView2 pone a su altura ventanas invisibles que recogen los clics, y en (0, 0)
        // tapaban el escritorio del monitor principal
        CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("blackorbit-web"), w!(""), WS_POPUP, -32000, -32000, w as i32, h as i32, None, None, Some(inst.into()), None).map_err(err("ventana anfitriona"))?
    };

    let compositor = Compositor::new().map_err(err("compositor"))?;
    let root = compositor.CreateContainerVisual().map_err(err("visual"))?;
    root.SetSize(Vector2 { x: w as f32, y: h as f32 }).map_err(err("visual"))?;

    let env = {
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(|handler| unsafe {
                // los datos del navegador (caché, cookies) van a %LOCALAPPDATA%: la carpeta de la app puede no admitir escritura
                // (la app se llamaba «multistream»: su carpeta pasa al nombre nuevo y se conservan las sesiones)
                let dir = std::env::var("LOCALAPPDATA").map(|d| {
                    let (old, new) = (format!("{d}\\multistream"), format!("{d}\\Black Orbit Live"));
                    if std::path::Path::new(&old).exists() && !std::path::Path::new(&new).exists() {
                        let _ = std::fs::rename(&old, &new);
                    }
                    format!("{new}\\WebView2")
                }).unwrap_or_default();
                // las alertas suenan sin que nadie haga clic en la página (como en OBS)
                let options = CoreWebView2EnvironmentOptions::default();
                // y la ventana fuera de pantalla no cuenta como tapada (si no, Chromium deja de pintar la página)
                options.set_additional_browser_arguments("--autoplay-policy=no-user-gesture-required --disable-features=CalculateNativeWinOcclusion --disable-backgrounding-occluded-windows".into());
                let options: ICoreWebView2EnvironmentOptions = options.into();
                CreateCoreWebView2EnvironmentWithOptions(w62::core::PCWSTR::null(), &w62::core::HSTRING::from(dir), &options, &handler).map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |code, env| {
                code?;
                let _ = tx.send(env);
                Ok(())
            }),
        )
        .map_err(|e| format!("WebView2 no arranca ({e:?}): ¿está instalado el runtime de WebView2?"))?;
        rx.recv().ok().flatten().ok_or("WebView2 no devolvió un entorno")?
    };
    let env3: ICoreWebView2Environment3 = env.cast().map_err(|e| format!("WebView2 demasiado antiguo: {}", e.message()))?;
    let host62 = w62::Win32::Foundation::HWND(host.0);
    let controller = {
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2CompositionControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe { env3.CreateCoreWebView2CompositionController(host62, &handler).map_err(webview2_com::Error::WindowsError) }),
            Box::new(move |code, c| {
                code?;
                let _ = tx.send(c);
                Ok(())
            }),
        )
        .map_err(|e| format!("WebView2 no crea el navegador: {e:?}"))?;
        rx.recv().ok().flatten().ok_or("WebView2 no devolvió el navegador")?
    };
    unsafe {
        let unk: windows::core::IUnknown = root.cast().map_err(err("visual"))?;
        let raw = unk.as_raw();
        let unk62 = w62::core::IUnknown::from_raw_borrowed(&raw).ok_or("visual nulo")?;
        controller.SetRootVisualTarget(unk62).map_err(|e| format!("visual de WebView2: {}", e.message()))?;
        let c: ICoreWebView2Controller = controller.cast().map_err(|e| e.message())?;
        c.SetBounds(w62::Win32::Foundation::RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 }).map_err(|e| e.message())?;
        c.SetIsVisible(true).map_err(|e| e.message())?;
        // fondo transparente: lo que la página no pinta deja ver la escena de debajo
        let c2: ICoreWebView2Controller2 = c.cast().map_err(|e| e.message())?;
        c2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 0, R: 0, G: 0, B: 0 }).map_err(|e| e.message())?;
        // la página anima al ritmo del monitor (180 Hz → ~19 % de GPU con un overlay); el directo no necesita más de WEB_FPS
        let wv = c.CoreWebView2().map_err(|e| e.message())?;
        let js = THROTTLE_JS.replace("FPS", &web_fps(max_fps).to_string());
        wv.AddScriptToExecuteOnDocumentCreated(&w62::core::HSTRING::from(js), None::<&webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2AddScriptToExecuteOnDocumentCreatedCompletedHandler>)
            .map_err(|e| format!("WebView2: {}", e.message()))?;
        wv.Navigate(&w62::core::HSTRING::from(url)).map_err(|e| format!("no se pudo abrir {url}: {}", e.message()))?;
    }

    let visual: Visual = root.cast().map_err(err("visual"))?;
    let item = GraphicsCaptureItem::CreateFromVisual(&visual).map_err(err("captura del visual"))?;
    let capture = WindowCapture::start_item(device, &item, web_fps(max_fps), move |tex, _| {
        count.fetch_add(1, Ordering::Relaxed);
        on_frame(tex);
    })
    .map_err(err("captura del visual"))?;
    Ok(Alive { _queue: queue, _controller: controller, _capture: capture, host })
}

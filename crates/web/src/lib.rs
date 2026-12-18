//! Fuente de navegador (overlays web: alertas, chat, widgets) con WebView2, el navegador que ya trae Windows.
//!
//! WebView2 no dibuja en una textura por sí solo: se aloja en un visual de composición (sin ventana visible)
//! y ese visual se captura con Windows Graphics Capture, como el juego. La captura llega con alfa
//! premultiplicado, el mismo que usa el compositor de la app.

use std::{
    cell::RefCell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    thread,
};

use capture::WindowCapture;
use w62::core::Interface as _;
use webview2_com::{
    CoTaskMemPWSTR, CoreWebView2EnvironmentOptions, CreateCoreWebView2CompositionControllerCompletedHandler, CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    DownloadStartingEventHandler, LaunchingExternalUriSchemeEventHandler, NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, ScriptDialogOpeningEventHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_COLOR, COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY, COREWEBVIEW2_PERMISSION_STATE_DENY,
        CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2_4, ICoreWebView2_18, ICoreWebView2CompositionController,
        ICoreWebView2Controller, ICoreWebView2Controller2, ICoreWebView2Environment, ICoreWebView2Environment3, ICoreWebView2EnvironmentOptions, ICoreWebView2Settings3,
        ICoreWebView2Settings4,
    },
};
use windows::{
    Foundation::Numerics::Vector2,
    Graphics::Capture::GraphicsCaptureItem,
    System::DispatcherQueueController,
    UI::Composition::{Compositor, Visual},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
            LibraryLoader::GetModuleHandleW,
            Threading::GetCurrentThreadId,
            WinRT::{CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions},
        },
        UI::WindowsAndMessaging::{
            CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW, GetWindowRect, IDC_ARROW, IsIconic, LoadCursorW, MSG,
            PM_NOREMOVE, PeekMessageW, PostQuitMessage, PostThreadMessageW, RegisterClassW, TranslateMessage, WINDOW_EX_STYLE, WM_CLOSE, WM_DESTROY, WM_EXITSIZEMOVE, WM_MOVE,
            WM_QUIT, WM_SIZE, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
        },
    },
    core::{HSTRING, Interface, w},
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

/// Navegación permitida: http(s) siempre; `file:` solo si el usuario puso un archivo local (SEG-07).
/// Así una página de internet no puede abrir archivos del PC ni esquemas como `ms-settings:`.
fn allowed_nav(uri: &str, initial: &str) -> bool {
    let scheme = |u: &str| u.split_once(':').map(|(s, _)| s.to_ascii_lowercase()).unwrap_or_default();
    matches!(scheme(uri).as_str(), "http" | "https") || (scheme(uri) == "file" && scheme(initial) == "file")
}

/// Solo el host de una URL, para el log: la ruta y la consulta pueden llevar tokens.
fn host(uri: &str) -> &str {
    let rest = uri.split_once("://").map_or("", |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let h = authority.rsplit('@').next().unwrap_or("");
    if h.is_empty() { "archivo local" } else { h }
}

fn uri_of(get: impl FnOnce(*mut w62::core::PWSTR) -> w62::core::Result<()>) -> String {
    let mut p = w62::core::PWSTR::null();
    if get(&mut p).is_err() {
        return String::new();
    }
    CoTaskMemPWSTR::from(p).to_string()
}

/// Un overlay no necesita nada del navegador (SEG-07, SEG-11): sin permisos, ventanas, descargas, diálogos,
/// DevTools, menús, atajos ni autocompletado. Un panel (`menus`) solo añade el menú contextual (copiar, pegar…).
fn lock_down(wv: &ICoreWebView2, initial: &str, menus: bool) -> w62::core::Result<()> {
    unsafe {
        let s = wv.Settings()?;
        s.SetAreDevToolsEnabled(false)?;
        s.SetAreDefaultContextMenusEnabled(menus)?;

        // alert/confirm no se pintan ni bloquean: sin Accept en ScriptDialogOpening se dan por cerrados
        s.SetAreDefaultScriptDialogsEnabled(false)?;
        if let Ok(s3) = s.cast::<ICoreWebView2Settings3>() {
            s3.SetAreBrowserAcceleratorKeysEnabled(false)?;
        }
        if let Ok(s4) = s.cast::<ICoreWebView2Settings4>() {
            s4.SetIsPasswordAutosaveEnabled(false)?;
            s4.SetIsGeneralAutofillEnabled(false)?;
        }
        let mut token = 0i64;
        wv.add_ScriptDialogOpening(&ScriptDialogOpeningEventHandler::create(Box::new(|_, _| Ok(()))), &mut token)?;
        wv.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(|_, args| {
                let Some(a) = args else { return Ok(()) };
                let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                a.PermissionKind(&mut kind)?;
                // la reproducción automática la necesitan las alertas con sonido
                if kind == COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY {
                    return Ok(());
                }
                a.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                log::info!("Web: permiso {} denegado a {}", kind.0, host(&uri_of(|p| a.Uri(p))));
                Ok(())
            })),
            &mut token,
        )?;
        wv.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(|_, args| {
                if let Some(a) = args {
                    a.SetHandled(true)?;
                    log::info!("Web: ventana emergente bloqueada ({})", host(&uri_of(|p| a.Uri(p))));
                }
                Ok(())
            })),
            &mut token,
        )?;
        let initial = initial.to_string();
        wv.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(a) = args {
                    let uri = uri_of(|p| a.Uri(p));
                    if !allowed_nav(&uri, &initial) {
                        a.SetCancel(true)?;
                        log::info!("Web: navegación bloqueada a un esquema no permitido ({})", uri.split(':').next().unwrap_or(""));
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        if let Ok(wv4) = wv.cast::<ICoreWebView2_4>() {
            wv4.add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(|_, args| {
                    if let Some(a) = args {
                        a.SetCancel(true)?;
                        log::info!("Web: descarga cancelada");
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        // los iframes también pueden pedir abrir otra app (ms-settings:, steam:…): nunca
        if let Ok(wv18) = wv.cast::<ICoreWebView2_18>() {
            wv18.add_LaunchingExternalUriScheme(
                &LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
                    if let Some(a) = args {
                        a.SetCancel(true)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
    }
    Ok(())
}

/// Entorno de WebView2 de la app: el mismo para las fuentes y los paneles (con la misma carpeta de datos,
/// unas opciones distintas harían fallar a los que se abran después).
fn environment() -> Result<ICoreWebView2Environment, String> {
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
    rx.recv().ok().flatten().ok_or_else(|| "WebView2 no devolvió un entorno".to_string())
}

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

    let env = environment()?;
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
        lock_down(&wv, url, false).map_err(|e| format!("WebView2: {}", e.message()))?;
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

/// Panel web interactivo en su propia ventana (PAN-16): la actividad de Streamlabs o StreamElements, un chat…
/// Es un WebView2 normal (con ratón y teclado), con los mismos candados que las fuentes salvo el menú contextual.
/// Al soltarlo se cierra la ventana.
pub struct Panel {
    thread_id: u32,
    quit: Arc<AtomicBool>,
    rect: Arc<Mutex<[i32; 4]>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Panel {
    /// Abre la ventana en otro hilo sin esperar a la página; `rect` = x, y, ancho, alto (todo 0 = donde diga Windows).
    /// Si WebView2 falla se ve en el log y `closed()` pasa a ser cierto.
    pub fn open(title: &str, url: &str, rect: [i32; 4]) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel();
        let (quit, shared) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(rect)));
        let (q, r, title, url) = (quit.clone(), shared.clone(), title.to_string(), url.to_string());
        let thread = thread::Builder::new()
            .name("panel-web".into())
            .spawn(move || {
                let mut msg = MSG::default();
                // crea la cola de mensajes del hilo antes de dar su id: así no se pierde un cierre temprano
                unsafe {
                    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                    let _ = tx.send(GetCurrentThreadId());
                }
                let hwnd = match open_panel(&title, &url, rect, r) {
                    Ok(h) => h,
                    Err(e) => {
                        log::warn!("Panel «{title}»: {e}");
                        return;
                    }
                };
                // la espera a WebView2 también reparte mensajes: un cierre pedido entonces queda en `quit`
                while !q.load(Ordering::Relaxed) && unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                    if msg.hwnd.is_invalid() && msg.message == WM_CLOSE {
                        break;
                    }
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            })
            .map_err(|e| e.to_string())?;
        let thread_id = rx.recv().map_err(|_| "el hilo del panel terminó sin responder".to_string())?;
        Ok(Self { thread_id, quit, rect: shared, thread: Some(thread) })
    }

    /// Posición y tamaño de la ventana (x, y, ancho, alto) la última vez que se movió.
    pub fn rect(&self) -> [i32; 4] {
        *self.rect.lock().unwrap()
    }

    /// La cerró el usuario (o no se pudo abrir).
    pub fn closed(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::Relaxed);
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Lo que necesita el procedimiento de la ventana del panel (una por hilo).
struct PanelSlot {
    controller: Option<ICoreWebView2Controller>,
    rect: Arc<Mutex<[i32; 4]>>,
}

thread_local! {
    static PANEL: RefCell<Option<PanelSlot>> = const { RefCell::new(None) };
}

fn panel_controller() -> Option<ICoreWebView2Controller> {
    PANEL.with(|p| p.borrow().as_ref().and_then(|s| s.controller.clone()))
}

fn client_rect(hwnd: HWND) -> w62::Win32::Foundation::RECT {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
    }
    w62::Win32::Foundation::RECT { left: 0, top: 0, right: r.right, bottom: r.bottom }
}

fn remember_rect(hwnd: HWND) {
    let mut r = RECT::default();
    // minimizada, la posición es la de fuera de pantalla: se guarda la de antes
    if unsafe { IsIconic(hwnd) }.as_bool() || unsafe { GetWindowRect(hwnd, &mut r) }.is_err() {
        return;
    }
    PANEL.with(|p| {
        if let Some(s) = p.borrow().as_ref() {
            *s.rect.lock().unwrap() = [r.left, r.top, r.right - r.left, r.bottom - r.top];
        }
    });
}

extern "system" fn panel_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            if let Some(c) = panel_controller() {
                unsafe {
                    let _ = c.SetBounds(client_rect(hwnd));
                }
            }
        }
        WM_MOVE => {
            if let Some(c) = panel_controller() {
                unsafe {
                    let _ = c.NotifyParentWindowPositionChanged();
                }
            }
        }
        WM_EXITSIZEMOVE => remember_rect(hwnd),
        WM_DESTROY => {
            remember_rect(hwnd);
            if let Some(c) = PANEL.with(|p| p.borrow_mut().take()).and_then(|s| s.controller) {
                unsafe {
                    let _ = c.Close();
                }
            }
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn open_panel(title: &str, url: &str, [x, y, w, h]: [i32; 4], rect: Arc<Mutex<[i32; 4]>>) -> Result<HWND, String> {
    let err = |what: &'static str| move |e: windows::core::Error| format!("{what}: {}", e.message());
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().map_err(err("COM"))?;
    let hwnd = unsafe {
        let inst = GetModuleHandleW(None).map_err(err("módulo"))?;
        let class = WNDCLASSW { lpfnWndProc: Some(panel_proc), hInstance: inst.into(), hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), lpszClassName: w!("blackorbit-panel"), ..Default::default() };
        RegisterClassW(&class); // la segunda vez falla porque ya existe: da igual
        // shortcut: no se comprueba que la posición guardada siga en alguna pantalla; si se quita un monitor, borrar y añadir el panel
        let (x, y, w, h) = if w >= 100 && h >= 100 { (x, y, w, h) } else { (CW_USEDEFAULT, CW_USEDEFAULT, 420, 640) };
        CreateWindowExW(WINDOW_EX_STYLE(0), w!("blackorbit-panel"), &HSTRING::from(format!("{title} · Black Orbit")), WS_OVERLAPPEDWINDOW | WS_VISIBLE, x, y, w, h, None, None, Some(inst.into()), None).map_err(err("ventana del panel"))?
    };
    PANEL.with(|p| *p.borrow_mut() = Some(PanelSlot { controller: None, rect }));
    let env = environment()?;
    let host62 = w62::Win32::Foundation::HWND(hwnd.0);
    let controller = {
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe { env.CreateCoreWebView2Controller(host62, &handler).map_err(webview2_com::Error::WindowsError) }),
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
        controller.SetBounds(client_rect(hwnd)).map_err(|e| e.message())?;
        controller.SetIsVisible(true).map_err(|e| e.message())?;
        let wv = controller.CoreWebView2().map_err(|e| e.message())?;
        lock_down(&wv, url, true).map_err(|e| format!("WebView2: {}", e.message()))?;
        wv.Navigate(&w62::core::HSTRING::from(url)).map_err(|e| format!("no se pudo abrir la página: {}", e.message()))?;
    }
    PANEL.with(|p| {
        if let Some(s) = p.borrow_mut().as_mut() {
            s.controller = Some(controller);
        }
    });
    Ok(hwnd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navegacion_solo_web_o_el_archivo_del_usuario() {
        let web = "https://streamelements.com/overlay/abc?token=x";
        assert!(allowed_nav("https://otra.com/", web));
        assert!(allowed_nav("HTTP://a.b", web));
        assert!(!allowed_nav("file:///C:/Windows/win.ini", web));
        assert!(!allowed_nav("ms-settings:privacy", web));
        assert!(!allowed_nav("data:text/html,x", web));
        let local = "file:///C:/overlays/alerta.html";
        assert!(allowed_nav(local, local));
        assert!(allowed_nav("file:///C:/overlays/otra.html", local));
        assert!(!allowed_nav("steam://run/1", local));
    }

    #[test]
    fn el_log_solo_ve_el_host() {
        assert_eq!(host("https://user:pw@widgets.example.com:8080/a/b?token=SECRETO#x"), "widgets.example.com:8080");
        assert_eq!(host("https://x.com"), "x.com");
        assert_eq!(host("file:///C:/a.html"), "archivo local");
        assert_eq!(host(""), "archivo local");
    }
}

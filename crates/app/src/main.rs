//! Herramienta de línea de comandos: captura un juego y el audio, los codifica y los graba o los emite.
//! Uso: blackorbit [proceso.exe | monitor:proceso.exe | -] [segundos] [kbps] [destino 16:9] [destino 9:16]
//!   Sin argumentos abre la ventana, como OBS: las escenas guardadas con sus capturas (pantalla, ventanas,
//!   cámara, web…). El proceso de la línea de comandos es lo que dibujan las capas «juego» (`-`: ninguno).
//!   Sin destinos en la línea de comandos se usan los `destinations` de blackorbit.json (M4).
//!   El juego se captura una vez y se compone en un lienzo 1920x1080 y, si hay segundo destino, en uno 1080x1920
//!   (juego entero centrado, con espacio arriba y abajo para cámara, chat o texto).
//!   destino: archivo .h264 (por defecto record.h264, solo vídeo), rtmp:// o rtmps://servidor/app/clave,
//!            o env:NOMBRE para leer la URL de .env.local (así la clave no queda en el historial de la terminal)
//! Ejemplos: blackorbit monitor:osu!.exe 60 6000 rtmp://127.0.0.1/live/test
//!           blackorbit osu!.exe 120 6000 env:TWITCH_URL
//!   blackorbit revisar <archivo> [sincro] → comprueba una grabación (pistas, muestras, duración, picos);
//!     con sincro mide el desfase imagen-sonido grabando docs/prueba-sincro.html
//!   blackorbit diag → escribe diagnostico-<fecha>.txt para pedir ayuda (sin claves). Cada ejecución deja un log en logs/.
//! Durante la emisión se escriben comandos en la consola (ver `parse_command`); los cambios se guardan en blackorbit.json.

use std::{
    env,
    io,
    path::Path,
    sync::{
        Arc, Mutex, mpsc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

mod auto;
mod chat;
mod dest;
mod diag;
mod secret;
mod stats;
mod ui;
mod wizard;

use dest::{Meta, Msg, Output, Stats};
use audio::{CHANNELS, Channel, Device, Mixer, Monitor, RATE, Source};
use capture::{Target, WindowCapture, find_window_by_process};
use encode::{
    AAC_FRAME, AacEncoder, H264Encoder, Nv12Converter, Packet, create_device, create_nv12, fit_rect,
};
use log::{error, info, warn};
use msa_core::{Action, AudioSource, Config, Crop, Filter, History, SourceKind, TransitionKind, Visual, parse_color};
use render::{Compositor, FrameSlot, Layer, Preview, Texture};
use windows::Win32::{
    Foundation::{FILETIME, HWND, RECT},
    Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D},
    Media::MediaFoundation::{MF_VERSION, MFSTARTUP_FULL, MFStartup},
    System::{
        Console::SetConsoleOutputCP,
        Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState},
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::{GetCurrentProcess, GetProcessTimes},
        WinRT::{RO_INIT_MULTITHREADED, RoInitialize},
    },
    UI::WindowsAndMessaging::IsWindow,
};

const CONFIG_FILE: &str = "blackorbit.json";
/// Carpeta de datos (en %APPDATA%) y de grabaciones (en Vídeos) de la app instalada.
pub const DATA_DIR: &str = "Black Orbit Live";
/// Los datos están en %APPDATA%\Black Orbit Live (app instalada): las grabaciones nuevas van a Vídeos.
static INSTALLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Ventana abierta sin captura en la línea de comandos.
const NO_TARGET: &str = "-";
/// Fotogramas por segundo de la vista previa en la ventana (copiar a la CPU cuesta: no a los FPS del motor).
pub const PREVIEW_FPS: u32 = 30;
const AUDIO_KBPS: u32 = 160;
/// El audio llega a los destinos este tiempo por detrás de la imagen (cola anti-tirones de 35 ms + retardo
/// del AAC − latencia de la captura de vídeo): medido con docs/prueba-sincro.html y `revisar … sincro`
/// (+37 y +40 ms en GTX 1660 Super). Se compensa adelantando sus marcas de tiempo.
/// shortcut: fijo, medido en un solo PC; hacerlo ajustable si en otras GPU sale distinto.
const AUDIO_LEAD_MS: u64 = 40;
/// Texturas en vuelo: el codificador lee cada una de forma asíncrona varios fotogramas después.
const RING: usize = 8;

fn main() {
    let _ = unsafe { SetConsoleOutputCP(65001) }; // UTF-8: acentos correctos en la consola de Windows
    // la app se llamaba «multistream»: sus datos pasan al nombre nuevo sin perder nada (solo si aún no hay de los nuevos)
    let migrate = |old: &Path, new: &Path| {
        if old.exists() && !new.exists() {
            let _ = std::fs::rename(old, new);
        }
    };
    migrate(Path::new("multistream.json"), Path::new(CONFIG_FILE));
    // con blackorbit.json en la carpeta actual (desarrollo o copia portable) los datos se quedan ahí;
    // si no (instalada, abierta desde el menú Inicio), van a %APPDATA%\Black Orbit Live: en Archivos de programa no se puede escribir
    let installed = !Path::new(CONFIG_FILE).exists()
        && env::var_os("APPDATA").map(|d| Path::new(&d).to_path_buf()).is_some_and(|d| {
            migrate(&d.join("Multistream"), &d.join(DATA_DIR));
            std::fs::create_dir_all(d.join(DATA_DIR)).is_ok() && env::set_current_dir(d.join(DATA_DIR)).is_ok()
        });
    if installed {
        migrate(Path::new("multistream.json"), Path::new(CONFIG_FILE));
        if let Some(home) = env::var_os("USERPROFILE") {
            let videos = Path::new(&home).join("Videos");
            migrate(&videos.join("Multistream"), &videos.join(DATA_DIR));
        }
    }
    INSTALLED.store(installed, std::sync::atomic::Ordering::Relaxed);
    diag::init_logging();
    if env::args().nth(1).as_deref() == Some("desinstalar") {
        installer::uninstall_dialog();
        return;
    }
    // sin consola, un fallo de la ventana no se vería en ningún sitio: va al log
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        error!("fallo interno: {info}");
        log::logger().flush();
        default_hook(info);
    }));
    let mut args: Vec<String> = env::args().skip(1).collect();
    let (tx, rx) = mpsc::channel();
    // doble clic o acceso directo sin argumentos: la ventana, como cualquier app
    if args.is_empty() {
        args.push("ventana".into());
    }
    if args.first().is_some_and(|a| a == "ventana") {
        // la ventana en el hilo principal (lo pide Windows para la entrada); el motor en el suyo
        args.remove(0);
        // sin juego indicado se abre como OBS: con las escenas guardadas, sin esperar a nada
        if args.is_empty() {
            args.push(NO_TARGET.into());
        }
        // sin límite de tiempo: se emite hasta cerrar la ventana
        args.truncate(1);
        args.push("0".into());
        hide_own_console();
        let shared = Arc::new(Mutex::new(ui::Shared::default()));
        let (engine_tx, engine_shared) = (tx.clone(), shared.clone());
        auto::spawn(shared.clone(), tx.clone());
        let engine = thread::spawn(move || {
            // un fallo inesperado del motor también se ve en la ventana, no solo un hilo muerto
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(args, engine_tx, rx, Some(engine_shared.clone())))) {
                Ok(Err(e)) => error!("{e}"),
                Err(p) => error!("el motor falló: {}", p.downcast_ref::<String>().map(String::as_str).or(p.downcast_ref::<&str>().copied()).unwrap_or("error interno")),
                Ok(Ok(())) => {}
            }
            engine_shared.lock().unwrap().ended = true;
        });
        let options = eframe::NativeOptions {
            viewport: eframe::egui::ViewportBuilder::default().with_inner_size([1280.0, 800.0]).with_title("Black Orbit Live").with_icon(eframe::egui::IconData {
                rgba: include_bytes!("../../../assets/icono-64.rgba").to_vec(),
                width: 64,
                height: 64,
            }),
            // paneles y tamaño de la ventana, junto a la configuración
            persistence_path: Some("ventana.ron".into()),
            ..Default::default()
        };
        let app_tx = tx.clone();
        if let Err(e) = eframe::run_native("Black Orbit Live", options, Box::new(move |cc| Ok(Box::new(ui::App::new(cc, shared, app_tx))))) {
            error!("no se pudo abrir la ventana: {e}");
        }
        // al cerrar la ventana se para todo y se espera a que las grabaciones se cierren bien
        let _ = tx.send("salir".into());
        let _ = engine.join();
        log::logger().flush();
        return;
    }
    if let Err(e) = run(args, tx, rx, None) {
        error!("{e}");
        log::logger().flush();
        std::process::exit(1);
    }
}

fn run(args: Vec<String>, command_tx: mpsc::Sender<String>, commands: mpsc::Receiver<String>, ui: Option<Arc<Mutex<ui::Shared>>>) -> Result<(), Box<dyn std::error::Error>> {
    let mut args = args.into_iter();
    let arg = args.next().unwrap_or_else(|| "osu!.exe".into());
    if arg == "diag" {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL)? };
        let path = diag::write_report(CONFIG_FILE)?;
        info!(
            "Diagnóstico guardado en {} (no contiene claves: revísalo antes de enviarlo si quieres)",
            path.display()
        );
        return Ok(());
    }
    if arg == "revisar" {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL)? };
        let path = args.next().ok_or("uso: blackorbit revisar <archivo.mkv> [sincro|tiempo]")?;
        let mode = args.next();
        for l in diag::probe(&path, mode.as_deref() == Some("sincro"), mode.as_deref() == Some("tiempo")).map_err(|e| format!("{path} no se puede abrir: {}", e.message()))? {
            info!("{l}");
        }
        return Ok(());
    }
    let secs: u32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(30);
    let mut cfg = Config::load(Path::new(CONFIG_FILE))?;
    // FPS del motor (los de los lienzos): fijos hasta reabrir, como los codificadores
    #[allow(non_snake_case)]
    let FPS = cfg.video.fps;
    let kbps: u32 = args
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(cfg.video.kbps);
    // destinos de la línea de comandos (destino n → lienzo n) o, si no hay, los de la configuración
    let cli: Vec<String> = args.collect();
    // la ventana sin destinos no se pone a grabar sola: se ofrece una grabación apagada y se guarda
    if ui.is_some() && cli.is_empty() && cfg.destinations.is_empty() {
        let canvas = cfg.canvases.first().map(|c| c.id.clone()).unwrap_or_default();
        cfg.destinations.push(msa_core::Destination { id: "grabacion".into(), canvas, url: recordings_default(), enabled: false, replay_seconds: 0, delay_seconds: 0, kbps: None, height: None, fps: None });
        cfg.save(Path::new(CONFIG_FILE))?;
    }
    // los destinos de la config se pueden añadir con la app abierta; los de la línea de comandos son fijos
    let hot_dests = cli.is_empty();
    let plan: Vec<msa_core::Destination> = if !cli.is_empty() || cfg.destinations.is_empty() {
        let cli = if cli.is_empty() { vec!["record.h264".to_string()] } else { cli };
        if cli.len() > cfg.canvases.len() {
            return Err(format!("hay {} destinos y solo {} lienzos en {CONFIG_FILE}", cli.len(), cfg.canvases.len()).into());
        }
        cli.into_iter().zip(&cfg.canvases).map(|(url, c)| msa_core::Destination { id: c.id.clone(), canvas: c.id.clone(), url, enabled: true, replay_seconds: 0, delay_seconds: 0, kbps: None, height: None, fps: None }).collect()
    } else {
        cfg.destinations.clone()
    };
    // la captura de la línea de comandos: la usan las capas «juego» (Visual::Game)
    let game_spec = match arg.strip_prefix("monitor:") {
        _ if arg == NO_TARGET => None,
        Some(e) => Some(format!("monitor {e}")),
        None => Some(format!("ventana {arg}")),
    };
    // la ventana sin juego indicado: las capas «juego» de antes pasan a ser la captura de osu! y se guarda
    if ui.is_some() && game_spec.is_none() {
        let mut changed = false;
        for l in cfg.scenes.iter_mut().flat_map(|s| s.layers.values_mut().flatten()) {
            if l.source == Visual::Game {
                (l.source, changed) = (Visual::Window { exe: "osu!.exe".into() }, true);
            }
        }
        if changed {
            info!("Las capas «juego» pasan a ser «ventana osu!.exe» (se pueden cambiar o añadir otras)");
            cfg.save(Path::new(CONFIG_FILE))?;
        }
    }

    unsafe {
        RoInitialize(RO_INIT_MULTITHREADED)?;
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
    }
    // en consola (pruebas) el juego indicado tiene que estar abierto; con ventana se espera a que aparezca
    if ui.is_none()
        && let Some(exe) = game_spec.as_deref().and_then(|s| s.strip_prefix("ventana ").or(s.strip_prefix("monitor ")))
        && find_window_by_process(exe).is_none()
    {
        return Err(format!("no encuentro ninguna ventana visible de {exe}").into());
    }
    let game_exe = game_spec.as_deref().and_then(|s| s.split_once(' ')).map(|(_, e)| e.to_string());

    // audio según la configuración: el escritorio es imprescindible; sin micrófono o sin una app se sigue
    let (mut sources, mut ids) = (Vec::new(), Vec::new());
    for a in &cfg.audio {
        let started = match &a.kind {
            SourceKind::DesktopOutput => Source::start(Device::DesktopOutput)?,
            SourceKind::Microphone | SourceKind::App(_) | SourceKind::DesktopExcept(_) | SourceKind::Web | SourceKind::Media => {
                let dev = match &a.kind {
                    SourceKind::Web => Device::Web,
                    SourceKind::Media => Device::Media,
                    SourceKind::App(exe) => Device::App(exe.clone()),
                    SourceKind::DesktopExcept(exe) => Device::DesktopExcept(exe.clone()),
                    _ => Device::Microphone,
                };
                match Source::start(dev) {
                    Ok(m) => m,
                    Err(e) => {
                        warn!("audio «{}» no disponible ({})", a.id, e.message());
                        continue;
                    }
                }
            }
        };
        sources.push((started, channel(a)));
        ids.push(a.id.clone());
    }
    let mut mixer = Mixer::new(sources);
    apply_mixer(&mut mixer, &cfg, &ids, &[]);
    let mut listen: Option<Monitor> = None;
    let mut monitor_pcm = Vec::new();
    let mut clip_warned = (0u64, Instant::now());
    for (name, id) in mixer.names().zip(&ids) {
        info!("Audio «{id}»: {name}");
    }
    spawn_console(command_tx.clone());

    let (device, ctx) = create_device()?;
    // capturas de pantalla y de ventanas abiertas (clave → captura): una por fuente distinta que usa alguna escena
    let mut captures: std::collections::HashMap<String, Capture> = std::collections::HashMap::new();
    let comp = Compositor::new(&device)?;
    // la webcam solo se abre si alguna escena la usa (la luz de la cámara se enciende)
    let cam_slot = Arc::new(FrameSlot::new(&device));
    // se abre y se cierra en marcha (cada medio segundo se mira si alguna escena la usa): así vale conectarla con la app
    // abierta o añadir una capa de webcam; se abre en otro hilo porque tarda y el reloj no puede esperar
    let mut webcam: Option<capture::Webcam> = None;
    let (cam_tx, cam_rx) = mpsc::channel::<Result<capture::Webcam, String>>();
    let (mut cam_pending, mut cam_warned) = (false, false);
    // con qué cámara y modo se abrió (o se está abriendo): si la escena pide otro, se reabre
    let mut cam_with: Option<(Option<String>, Option<[u32; 3]>)> = None;
    let mut cam_failed = Instant::now() - Duration::from_secs(60);
    // overlays web abiertos (clave → navegador y su último fotograma) y los que se están abriendo
    let mut webs: std::collections::HashMap<String, (web::WebSource, Arc<FrameSlot>)> = std::collections::HashMap::new();
    let mut web_pending: Vec<String> = Vec::new();
    // «recargar» una página: se vuelve a abrir en el siguiente tick, sin esperar a la vuelta de 3 s
    let mut web_now = false;
    // vídeos de archivo de la escena activa: se abren al entrar en ella (desde el principio) y se cierran al salir
    let mut medias: std::collections::HashMap<String, (capture::MediaFile, Arc<FrameSlot>)> = std::collections::HashMap::new();
    let mut media_pending: Vec<String> = Vec::new();
    let (media_tx, media_rx) = mpsc::channel::<(String, Result<(capture::MediaFile, Arc<FrameSlot>), String>)>();
    // chats abiertos: «twitch/canal» → lector
    let mut chats: std::collections::HashMap<String, chat::Reader> = std::collections::HashMap::new();
    let (web_tx, web_rx) = mpsc::channel::<(String, Result<(web::WebSource, Arc<FrameSlot>), String>)>();
    // solo se componen y codifican los lienzos que usa algún destino
    let mut lanes: Vec<Lane> = Vec::new();
    let mut dests = Vec::new();
    let mut outputs = Vec::new();
    for d in &plan {
        dests.push(build_dest(&device, &cfg, &mut lanes, &mut outputs, &ids, kbps, FPS, d)?);
    }
    apply_mixer(&mut mixer, &cfg, &ids, &outputs);
    for (d, p) in dests.iter_mut().zip(&plan) {
        if p.enabled {
            // una clave mal puesta en un destino no impide emitir en los demás
            d.wanted = true;
            if let Err(e) = d.start(&lanes[d.lane], 0) {
                warn!("{}: no se pudo iniciar: {e}", d.id);
            }
        } else {
            info!("{}: apagado (iniciar {} para emitir)", d.id, d.id);
        }
    }
    // con ventana se ven todos los lienzos aunque ningún destino los use (para montar el vertical antes de
    // emitirlo); esos solo se componen cuando se copia la vista previa, no a los FPS del motor
    if ui.is_some() {
        for c in &cfg.canvases {
            if !lanes.iter().any(|l| l.label == c.id) {
                lanes.push(Lane::new(&device, c, &cfg.scenes)?);
            }
        }
    }
    // la tecla de guardar solo se registra si hay replay: si no, se le quitaría a otras apps sin motivo
    let has_replay = dests.iter().any(|d| d.replay_secs > 0);
    let wanted_keys = |cfg: &Config| -> Vec<(String, String)> { cfg.hotkeys.iter().filter(|(_, c)| has_replay || c.trim() != "guardar").map(|(k, c)| (k.clone(), c.clone())).collect() };
    let keys = wanted_keys(&cfg);
    if !keys.is_empty() {
        info!("Atajos (funcionan con el juego en primer plano): {}", keys.iter().map(|(k, c)| format!("{k} → {c}")).collect::<Vec<_>>().join(", "));
    }
    // el hilo de atajos vive siempre: al cambiar los atajos se le avisa y los vuelve a registrar
    let hotkeys = spawn_hotkeys(command_tx, keys);
    let encoders: Vec<String> = lanes.iter().flat_map(|l| l.encs.iter().map(move |e| format!("{} {}x{} {} FPS {} kbps", l.label, e.size.0, e.size.1, e.fps, e.kbps))).collect();
    info!("Codificador: {} × {} ({})", lanes[0].encs[0].enc.name, encoders.len(), encoders.join("; "));
    info!(
        "{}composición a {FPS} FPS + AAC {AUDIO_KBPS} kbps, {}",
        game_spec.as_ref().map_or(String::new(), |s| format!("{s}: ")),
        if secs == 0 { "hasta cerrar".to_string() } else { format!("{secs} s") }
    );

    // NEW-04: ni suspensión ni pantalla apagada mientras se emite (Windows lo revierte al salir el proceso)
    unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED) };
    let total = if secs == 0 { u32::MAX } else { secs * FPS }; // 0: sin límite (la ventana)
    // muestras de audio hasta el fotograma n: a 180 FPS salen 266,67 por fotograma y se reparten sin deriva
    let samples_until = |n: u32| (n as u64 * RATE as u64 / FPS as u64) as usize;
    let mut pcms = vec![Vec::with_capacity((samples_until(1) + 1) * CHANNELS); outputs.len()];
    let (mut late, mut worst_call) = (0u32, Duration::ZERO);
    let (mut minute_late, mut minute_worst) = (0u32, Duration::ZERO);
    let mut history = History::default();
    let mut mix_peak = 0u16; // pico de la mezcla (tras el volumen) desde el último cambio
    info!(
        "Comandos: vol <fuente> <0-200>, mute <fuente>, unmute <fuente>, balance <fuente> <-100…100>, mono/estereo <fuente>, escuchar/noescuchar <fuente>, filtro <fuente> <ruido|puerta|compresor|limitador> <si|no>, filtro <fuente> ganancia <dB>, maestro <0-200>, retraso <fuente> <ms>, ruta <fuente> <lienzo|destino> si|no, niveles, estado, destinos, iniciar/parar <destino|todo>, guardar (replay), escena <nombre>, escena-nueva/duplicar/renombrar/mover/borrar, capa-nueva/mover/quitar (sin argumentos dicen su uso), silenciar <fuente> (alterna), undo, redo, foto, apps"
    );
    info!(
        "Escenas: {} (activa: {})",
        cfg.scenes
            .iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        cfg.active_scene
    );
    let cpu0 = process_cpu_100ns();
    let start = Instant::now();
    let mut n_ticks = 0u32;
    let gpu = stats::spawn_gpu_monitor();
    // el segundo en curso y el último completo, para `estado` y los avisos
    let (mut sec, mut last_sec) = (Second::default(), Second::default());
    let mut minute_captured = 0u32;
    let mut sec_cpu = (process_cpu_100ns(), Instant::now());
    let (mut overload_warned, mut disk_warned) = (None::<Instant>, None::<Instant>);
    // vista previa reducida de cada lienzo, solo con ventana
    let mut previews: Vec<Preview> = match &ui {
        Some(_) => lanes.iter().map(|l| Preview::new(&device, l.canvas.size, 640)).collect::<Result<_, _>>()?,
        None => Vec::new(),
    };
    let (mut shown_scene, mut fade) = (cfg.active_scene.clone(), None::<(String, u32)>);
    // modo estudio (ventana): escena en preparación y su vista previa reducida por lienzo
    let mut studio_scene: Option<String> = None;
    let mut studio_previews: Vec<Preview> = Vec::new();
    let mut prepared_scenes = cfg.scenes.clone();
    // modo gaming (GAM): con el juego delante, la vista previa se pausa y la ventana casi no se redibuja
    let mut gaming = false;
    let mut preview_on = true;
    gaming_priorities();
    // la composición y el codificador pasan por delante del juego en la GPU (como OBS): con el juego a 180 FPS
    // la GPU va llena y la app esperaba turno (tirones en el directo). Windows lo rechaza sin permiso: se sigue igual
    match windows::core::Interface::cast::<windows::Win32::Graphics::Dxgi::IDXGIDevice>(&device).and_then(|d| unsafe { d.SetGPUThreadPriority(7) }) {
        Ok(()) => info!("GPU: la app tiene prioridad sobre el juego"),
        Err(e) => info!("GPU: prioridad normal ({})", e.message()),
    }
    // escenas preparadas en segundo plano: (lienzo, escena, capas con las que se preparó, resultado)
    type Prepared = (usize, String, Option<Vec<msa_core::Layer>>, Result<Vec<PreparedLayer>, String>);
    let (prep_tx, prep_rx) = mpsc::channel::<Prepared>();
    'clock: for n in 0..total {
        n_ticks = n + 1;
        // se instala solo si nadie cambió esa escena mientras tanto
        while let Ok((li, sid, layers, prep)) = prep_rx.try_recv() {
            let lane = &mut lanes[li];
            let current = cfg.scenes.iter().find(|s| s.id == sid).map(|s| s.layers.get(&lane.label).cloned());
            match (prep, current) {
                (Ok(prep), Some(now)) if now == layers => {
                    if let Some(slot) = lane.scenes.iter_mut().find(|(id, _)| *id == sid) {
                        slot.1 = prep;
                    }
                }
                (Err(e), _) => warn!("no se pudo preparar la escena «{sid}» en {}: {e}", lane.label),
                _ => {}
            }
        }
        let deadline = start + Duration::from_nanos(n as u64 * 1_000_000_000 / FPS as u64);
        let now = Instant::now();
        if now < deadline {
            thread::sleep(deadline - now);
        } else if (now - deadline).as_nanos() * FPS as u128 > 1_000_000_000 {
            late += 1;
            sec.late += 1;
        }
        let t = Instant::now();
        let cap_frames: Vec<(&str, Option<Texture>)> = captures.iter().map(|(k, c)| (k.as_str(), c.slot.latest())).collect();
        let cam_frame = cam_slot.latest();
        let web_frames: Vec<(&str, Option<Texture>)> =
            webs.iter().map(|(k, (_, s))| (k, s)).chain(medias.iter().map(|(k, (_, s))| (k, s))).map(|(k, slot)| (k.as_str(), slot.latest())).collect();
        // cambio de escena: fundido desde la que se veía (TRA-02) o corte si la transición es 0 ms
        if cfg.active_scene != shown_scene {
            let old = std::mem::replace(&mut shown_scene, cfg.active_scene.clone());
            fade = (cfg.transition_ms > 0).then_some((old, n));
        }
        let fading = fade.as_ref().and_then(|(old, start)| {
            let t = (n - start) as f32 * 1000.0 / FPS as f32 / cfg.transition_ms.max(1) as f32;
            (t < 1.0).then_some((old.as_str(), t))
        });
        let preview_tick = ui.is_some() && n % (FPS / PREVIEW_FPS).max(1) == 0 && preview_on && !gaming;
        // un codificador quiere fotograma si algún destino suyo emite y le toca (180 → 60: uno de cada tres)
        let live: Vec<(usize, usize)> = dests.iter().filter(|d| d.out.is_some()).map(|d| (d.lane, d.enc)).collect();
        let wants = |li: usize, ei: usize, fps: u32| live.contains(&(li, ei)) && (n == 0 || n as u64 * fps as u64 / FPS as u64 != (n - 1) as u64 * fps as u64 / FPS as u64);
        for (li, lane) in lanes.iter_mut().enumerate() {
            // sin nadie que lo use en este tick no se compone: sin emitir, el lienzo iba a 180 FPS solo para la vista previa
            let encode: Vec<bool> = lane.encs.iter().enumerate().map(|(ei, e)| wants(li, ei, e.fps)).collect();
            if !encode.contains(&true) && !preview_tick && fading.is_none() {
                continue;
            }
            let (index, layers): (Vec<usize>, Vec<Layer>) = scene_layers(&comp, &lane.scenes, &shown_scene, &cap_frames, &cam_frame, &web_frames).into_iter().unzip();
            lane.drawn = index.into_iter().zip(layers.iter().map(|l| l.dest)).collect();
            match fading {
                None => comp.draw(&lane.canvas, lane.background, &layers)?,
                Some((old, t)) => {
                    // las dos escenas enteras (fondo incluido) y la nueva encima con opacidad t
                    let (w, h) = lane.canvas.size;
                    if lane.fade.is_none() {
                        lane.fade = Some((Texture::new(&device, w, h)?, Texture::new(&device, w, h)?));
                    }
                    let (from, to) = lane.fade.as_ref().unwrap();
                    comp.draw(from, lane.background, &scene_layers(&comp, &lane.scenes, old, &cap_frames, &cam_frame, &web_frames).into_iter().map(|x| x.1).collect::<Vec<_>>())?;
                    comp.draw(to, lane.background, &layers)?;
                    let (w, h) = (w as i32, h as i32);
                    let full = RECT { left: 0, top: 0, right: w, bottom: h };
                    // deslizar y barrer arrancan y frenan suave; el fundido, lineal
                    let x = ((t * t * (3.0 - 2.0 * t)) * w as f32).round() as i32;
                    let mix = match cfg.transition_kind {
                        TransitionKind::Fade => vec![Layer { opaque: true, ..Layer::full(from, full) }, Layer { opaque: true, opacity: t, ..Layer::full(to, full) }],
                        TransitionKind::Slide => vec![
                            Layer { opaque: true, ..Layer::full(from, RECT { left: -x, right: w - x, ..full }) },
                            Layer { opaque: true, ..Layer::full(to, RECT { left: w - x, right: 2 * w - x, ..full }) },
                        ],
                        TransitionKind::Wipe => {
                            let part = RECT { right: x.max(1), ..full };
                            vec![Layer { opaque: true, ..Layer::full(from, full) }, Layer { opaque: true, crop: part, dest: part, ..Layer::full(to, full) }]
                        }
                    };
                    comp.draw(&lane.canvas, lane.background, &mix)?;
                }
            }
            if preview_tick
                && let Some(sc) = studio_scene.as_deref()
            {
                if lane.studio.is_none() {
                    lane.studio = Some(Texture::new(&device, lane.canvas.size.0, lane.canvas.size.1)?);
                }
                let (index, layers): (Vec<usize>, Vec<Layer>) = scene_layers(&comp, &lane.scenes, sc, &cap_frames, &cam_frame, &web_frames).into_iter().unzip();
                lane.studio_drawn = index.into_iter().zip(layers.iter().map(|l| l.dest)).collect();
                comp.draw(lane.studio.as_ref().unwrap(), lane.background, &layers)?;
            }
            for (ei, e) in lane.encs.iter_mut().enumerate() {
                if !encode[ei] {
                    continue;
                }
                e.conv.convert(&lane.canvas.tex)?;
                let tex = &e.ring[e.frames as usize % RING];
                e.frames += 1;
                unsafe { ctx.CopyResource(tex, e.conv.output()) };
                let (enc, header) = (&mut e.enc, &mut e.header);
                enc.encode(tex, n as i64 * 10_000_000 / FPS as i64, &mut |p| fan_out(&p, (li, ei), header, &mut dests))?;
            }
        }
        pcms.iter_mut().for_each(Vec::clear);
        monitor_pcm.clear();
        mixer.pull(samples_until(n + 1) - samples_until(n), &mut pcms, &mut monitor_pcm);
        if !monitor_pcm.is_empty() {
            // se abre la primera vez que hace falta, sin frenar el reloj
            let m = listen.get_or_insert_with(Monitor::start);
            m.push(&monitor_pcm);
        }
        if mixer.clipped > clip_warned.0 && clip_warned.1.elapsed() >= Duration::from_secs(5) {
            warn!("la mezcla satura ({} muestras recortadas): baja el volumen de la fuente más fuerte o el maestro", mixer.clipped - clip_warned.0);
            clip_warned = (mixer.clipped, Instant::now());
        }
        for d in &mut dests {
            d.audio(&pcms)?;
        }
        mix_peak = pcms
            .iter()
            .flatten()
            .map(|s| s.unsigned_abs())
            .fold(mix_peak, u16::max);
        while let Ok(line) = commands.try_recv() {
            let result = match parse_command(&line) {
                Ok(Command::Do(a)) => history.apply(&mut cfg, &a).map(|()| true),
                Ok(Command::Filter { source, name, value }) => filter_action(&cfg, &source, &name, &value)
                    .and_then(|a| history.apply(&mut cfg, &a))
                    .map(|()| true),
                Ok(Command::Collection(line)) => collection_action(&cfg, &line).and_then(|a| history.apply(&mut cfg, &a)).map(|()| {
                    info!("  colección «{}»: {}", cfg.collection, cfg.scenes.iter().map(|s| s.id.as_str()).collect::<Vec<_>>().join(", "));
                    true
                }),
                Ok(Command::Media(line)) => match media_command(&cfg, &line).and_then(|(key, op)| {
                    let (m, _) = medias.get(&key).ok_or("ese vídeo no está sonando: solo se controla el de la escena en el aire")?;
                    let c = &m.control;
                    match op {
                        MediaOp::Pause => c.paused.store(true, Ordering::Relaxed),
                        MediaOp::Resume => c.paused.store(false, Ordering::Relaxed),
                        MediaOp::Seek(ms) => c.seek(ms),
                    }
                    Ok((key, op))
                }) {
                    // no cambia la configuración: ni se guarda ni entra en deshacer
                    Ok((key, op)) => {
                        info!("  {}: {}", media_shown(&key), match op { MediaOp::Pause => "en pausa".into(), MediaOp::Resume => "sigue".into(), MediaOp::Seek(ms) => format!("a {:.1} s", ms as f64 / 1000.0) });
                        continue;
                    }
                    Err(e) => Err(e),
                },
                // recargar <escena> <lienzo> <nº>: vuelve a leer la página, la imagen o el vídeo (fuentes que cambian)
                Ok(Command::Reload(line)) => match line.split_whitespace().collect::<Vec<_>>()[..] {
                    [_, scene, canvas, n] => match cfg.scene(scene).map(|s| s.layers.get(canvas).and_then(|l| l.get(n.parse::<usize>().ok()?))) {
                        Err(e) => Err(e),
                        Ok(None) => Err(format!("no hay capa {n} en «{scene}» / «{canvas}»")),
                        Ok(Some(l)) => match &l.source {
                            Visual::Web { url, width, height } => {
                                if let Some((source, _)) = webs.remove(&web_key(url, *width, *height)) {
                                    thread::spawn(move || drop(source));
                                }
                                web_now = true;
                                info!("  recargando la página {}", msa_core::mask_url(url));
                                continue;
                            }
                            Visual::Media { path, .. } => {
                                // la cierra; el bucle de vídeos la abre de nuevo desde el principio
                                medias.remove(&media_key(path));
                                info!("  recargando {}", media_shown(&media_key(path)));
                                continue;
                            }
                            Visual::Image { .. } | Visual::Text { .. } => {
                                // shortcut: vuelve a preparar todas las escenas, no solo esa capa; basta para un clic a mano
                                prepared_scenes.clear();
                                info!("  recargando imágenes y textos");
                                Ok(true)
                            }
                            _ => Err("esa fuente se actualiza sola".into()),
                        },
                    },
                    _ => Err("uso: recargar <escena> <lienzo> <nº>".into()),
                },
                Ok(Command::Test(id)) => match cfg.destinations.iter().find(|d| d.id == id) {
                    None => Err(format!("no existe el destino «{id}»")),
                    Some(d) if !d.url.starts_with("rtmp") && !d.url.starts_with("clave:") && !d.url.starts_with("env:") => Err(format!("{id} es una grabación: no hace falta probarla")),
                    Some(d) => {
                        let (url, ui) = (d.url.clone(), ui.clone());
                        info!("  probando {id}…");
                        thread::spawn(move || {
                            let t = Instant::now();
                            let result = resolve_dest(url).and_then(|u| {
                                let warn = service_warning(&u);
                                // solo el saludo y «publish»: sin vídeo la plataforma no te pone en directo
                                output::Publisher::connect(&u).map(drop).map_err(|e| e.to_string())?;
                                Ok(warn)
                            });
                            let msg = match result {
                                Ok(None) => format!("✓ conecta y acepta la clave ({} ms)", t.elapsed().as_millis()),
                                Ok(Some(w)) => format!("✓ conecta, pero: {w}"),
                                Err(e) => format!("✗ {e}"),
                            };
                            info!("  prueba de {id}: {msg}");
                            if let Some(ui) = ui {
                                let mut sh = ui.lock().unwrap();
                                sh.tests.retain(|(d, _)| *d != id);
                                sh.tests.push((id, msg));
                            }
                        });
                        Ok(false)
                    }
                },
                Ok(Command::Profile(id, name)) => {
                    let canvas_h = cfg.destinations.iter().find(|d| d.id == id).and_then(|d| cfg.canvases.iter().find(|c| c.id == d.canvas)).map(|c| c.height);
                    match (canvas_h, output_profile(&name, canvas_h.unwrap_or(0))) {
                        (None, _) => Err(format!("no existe el destino «{id}»")),
                        (_, None) => Err(format!("no hay perfil «{name}» (hay: {})", PROFILES.join(", "))),
                        (_, Some((kbps, height, fps))) => history.apply(&mut cfg, &Action::SetDestinationOutput { id, kbps, height, fps }).map(|()| {
                            info!("  perfil «{name}» guardado: si está emitiendo, se aplica al volver a iniciarlo");
                            true
                        }),
                    }
                }
                Ok(Command::Chat(line)) => chat_action(&cfg, &line).and_then(|a| history.apply(&mut cfg, &a)).map(|()| true),
                Ok(Command::Auto(line)) => auto_action(&cfg, &line).and_then(|a| history.apply(&mut cfg, &a)).map(|()| true),
                Ok(Command::Hotkey(line)) => {
                    let mut w = line.splitn(3, ' ');
                    let (cmd, combo, rest) = (w.next().unwrap_or(""), w.next().unwrap_or("").to_string(), w.next().map(str::trim).unwrap_or(""));
                    let mut hotkeys = cfg.hotkeys.clone();
                    let r = match cmd {
                        _ if combo.is_empty() => Err("uso: atajo <Ctrl+Alt+1> <comando…> | atajo-quitar <combinación>".to_string()),
                        "atajo-quitar" => hotkeys.remove(&combo).map(drop).ok_or(format!("no hay atajo «{combo}»")),
                        _ if rest.is_empty() => Err("falta el comando del atajo".into()),
                        _ => parse_command(rest).map(|_| { hotkeys.insert(combo, rest.to_string()); }),
                    };
                    r.and_then(|()| history.apply(&mut cfg, &Action::SetHotkeys { hotkeys })).map(|()| {
                        info!("  atajos guardados");
                        true
                    })
                }
                Ok(Command::Scenes(line)) => scenes_action(&cfg, &line).and_then(|a| history.apply(&mut cfg, &a)).and_then(|()| {
                    // un atajo «escena <vieja>» sigue al renombrar (es otro paso de deshacer)
                    let mut w = line.split_whitespace();
                    if let (Some("escena-renombrar"), Some(old), Some(new)) = (w.next(), w.next(), w.next()) {
                        let hotkeys: std::collections::BTreeMap<_, _> = cfg.hotkeys.iter().map(|(k, c)| (k.clone(), if c.split_whitespace().eq(["escena", old]) { format!("escena {new}") } else { c.clone() })).collect();
                        if hotkeys != cfg.hotkeys {
                            history.apply(&mut cfg, &Action::SetHotkeys { hotkeys })?;
                        }
                    }
                    Ok(true)
                }),
                Ok(Command::Undo) => history.undo(&mut cfg),
                Ok(Command::Redo) => history.redo(&mut cfg),
                Ok(Command::Levels) => {
                    for ((id, name), level) in ids.iter().zip(mixer.names()).zip(&mixer.levels) {
                        info!("  {} {id} ({name})", meter(*level));
                    }
                    info!("  {} MEZCLA | {} muestras saturadas", meter(mixer.master_level), mixer.clipped);
                    continue;
                }
                Ok(Command::ListApps) => {
                    // la consulta tarda unos ms: aceptable, es un comando manual
                    match audio::apps_playing_audio() {
                        Ok(v) => info!("  apps con audio: {}", v.join(", ")),
                        Err(e) => warn!("no se pudo listar las apps con audio: {e}"),
                    }
                    continue;
                }
                Ok(Command::Preview(on)) => {
                    preview_on = on;
                    info!("  vista previa {}", if on { "encendida" } else { "apagada" });
                    Ok(false)
                }
                Ok(Command::Status) => {
                    for l in status_lines(&last_sec, late, &gpu, &dests, &lanes) {
                        info!("  {l}");
                    }
                    continue;
                }
                Ok(Command::Quit) => break 'clock,
                Ok(Command::ToggleMute(source)) => match cfg.audio.iter().find(|a| a.id == source) {
                    Some(a) => {
                        let a = Action::SetMuted { muted: !a.muted, source };
                        history.apply(&mut cfg, &a).map(|()| true)
                    }
                    None => Err(format!("no existe la fuente «{source}»")),
                },
                Ok(Command::Dests) => {
                    for d in &dests {
                        let s = d.stats();
                        info!("  {} ({}) → {}: {} | {:.1} MB, {} descartados", d.id, lanes[d.lane].label, d.shown, d.state(), s.bytes as f64 / 1e6, s.dropped);
                    }
                    continue;
                }
                Ok(Command::SaveReplay) => {
                    let mut any = false;
                    for d in dests.iter_mut().filter(|d| d.replay_secs > 0) {
                        match &d.out {
                            // se escribe en su hilo: el reloj no espera al disco
                            Some(o) if o.save() => {
                                any = true;
                                d.saves += 1;
                            }
                            Some(_) => info!("  ✗ {}: no se pudo pedir el guardado (¿caído o atascado?)", d.id),
                            None => info!("  ✗ {}: el replay está parado (iniciar {})", d.id, d.id),
                        }
                    }
                    if !any && !dests.iter().any(|d| d.replay_secs > 0) {
                        info!("  ✗ no hay ningún replay: añade un destino .mkv con \"replay_seconds\" en {CONFIG_FILE}");
                    }
                    continue;
                }
                Ok(Command::Start(id)) | Ok(Command::Stop(id)) if id != "todo" && !dests.iter().any(|d| d.id == id) => {
                    let ids: Vec<&str> = dests.iter().map(|d| d.id.as_str()).collect();
                    info!("  ✗ no existe el destino «{id}» (hay: {}, o todo)", ids.join(", "));
                    continue;
                }
                Ok(Command::Start(id)) => {
                    if hot_dests {
                        sync_dests(&device, &cfg, &mut lanes, &mut outputs, &ids, kbps, FPS, &mut dests);
                        pcms.resize(outputs.len(), Vec::with_capacity((samples_until(1) + 1) * CHANNELS));
                        apply_mixer(&mut mixer, &cfg, &ids, &outputs);
                    }
                    let now_ms = n as u64 * 1000 / FPS as u64;
                    for d in dests.iter_mut().filter(|d| id == "todo" || d.id == id) {
                        // uno caído se reinicia desde cero, sin esperar al reintento
                        d.wanted = true;
                        (d.retries, d.retry_at) = (0, None);
                        if d.out.as_ref().is_some_and(Output::failed) {
                            d.stop(Duration::ZERO);
                        }
                        match d.start(&lanes[d.lane], now_ms) {
                            Ok(()) => info!("  {}: iniciando → {}", d.id, d.shown),
                            Err(e) => info!("  ✗ {}: {e}", d.id),
                        }
                    }
                    continue;
                }
                Ok(Command::Stop(id)) => {
                    for d in dests.iter_mut().filter(|d| (id == "todo" || d.id == id) && d.out.is_some()) {
                        (d.wanted, d.retries, d.retry_at) = (false, 0, None);
                        // no se espera: el hilo envía lo que tiene en cola y se cierra solo, sin frenar el reloj
                        d.stop(Duration::ZERO);
                        info!("  {}: parado", d.id);
                    }
                    continue;
                }
                Ok(Command::Snapshot) => {
                    for l in &lanes {
                        let path = format!(
                            "foto-{}-{}.bmp",
                            l.label.replace(':', "x"),
                            diag::timestamp().replace([':', ' '], "-")
                        );
                        match l.canvas.save_bmp(Path::new(&path)) {
                            Ok(()) => info!("  foto del lienzo {}: {path}", l.label),
                            Err(e) => warn!("no se pudo guardar {path}: {e}"),
                        }
                    }
                    continue;
                }
                Err(e) => Err(e),
            };
            match result {
                Ok(true) => {
                    if hot_dests {
                        sync_dests(&device, &cfg, &mut lanes, &mut outputs, &ids, kbps, FPS, &mut dests);
                    }
                    pcms.resize(outputs.len(), Vec::with_capacity((samples_until(1) + 1) * CHANNELS));
                    apply_mixer(&mut mixer, &cfg, &ids, &outputs);
                    for d in &mut dests {
                        if let Some(c) = cfg.destinations.iter().find(|c| c.id == d.id && c.delay_seconds != d.delay_secs) {
                            d.delay_secs = c.delay_seconds;
                            if let Some(o) = &d.out {
                                o.set_delay(d.delay_secs);
                            }
                            info!("  {}: delay de {} s{}", d.id, d.delay_secs, if d.out.is_some() { " (ya aplicado en directo)" } else { "" });
                        }
                        if let Some(c) = cfg.destinations.iter().find(|c| c.id == d.id && c.url != d.url) {
                            (d.url, d.shown) = (c.url.clone(), if c.url.starts_with("rtmp") { mask_key(&c.url) } else { c.url.clone() });
                            info!("  {}: ahora emite a {} (se aplica al iniciarlo{})", d.id, d.shown, if d.out.is_some() { "; ahora está emitiendo, páralo e inícialo" } else { "" });
                        }
                    }
                    // capas cambiadas (editor, deshacer…): se preparan de nuevo solo las de ese lienzo y escena
                    // (escenas nuevas, renombradas o borradas incluidas)
                    // Se preparan en otro hilo (una imagen grande tarda casi un segundo en abrirse y el reloj no
                    // puede esperar); mientras, se ve lo que había.
                    if cfg.scenes != prepared_scenes {
                        for (li, lane) in lanes.iter_mut().enumerate() {
                            let mut old = std::mem::take(&mut lane.scenes);
                            let was = |id: &str| prepared_scenes.iter().find(|p| p.id == id).map(|p| p.layers.get(&lane.label));
                            for sc in &cfg.scenes {
                                let now = sc.layers.get(&lane.label);
                                // igual que antes (también renombrada o duplicada): se reutiliza tal cual
                                if let Some(i) = old.iter().position(|(id, _)| was(id) == Some(now)) {
                                    lane.scenes.push((sc.id.clone(), old.swap_remove(i).1));
                                    continue;
                                }
                                let placeholder = old.iter().position(|(id, _)| *id == sc.id).map_or(Vec::new(), |i| old.swap_remove(i).1);
                                lane.scenes.push((sc.id.clone(), placeholder));
                                let (tx, device, label, size, sid, layers) = (prep_tx.clone(), SendDevice(device.clone()), lane.label.clone(), lane.canvas.size, sc.id.clone(), now.cloned());
                                // shortcut: recarga todas las imágenes y textos de esa escena; reutilizar texturas si las ediciones se notan lentas
                                thread::spawn(move || {
                                    let device = device;
                                    let prep = prepare_layers(&device.0, &label, size, layers.as_deref().unwrap_or(&[])).map_err(|e| e.to_string());
                                    let _ = tx.send((li, sid, layers, prep));
                                });
                            }
                        }
                        prepared_scenes = cfg.scenes.clone();
                        // la escena en pantalla se renombró o se borró: se pasa a la activa sin transición
                        if !cfg.scenes.iter().any(|s| s.id == shown_scene) {
                            (shown_scene, fade) = (cfg.active_scene.clone(), None);
                        }
                    }
                    // shortcut: guarda en el hilo del reloj (un archivo pequeño, pocos ms); pasarlo a un hilo si se guarda más estado
                    if let Err(e) = cfg.save(Path::new(CONFIG_FILE)) {
                        warn!("no se pudo guardar {CONFIG_FILE}: {e}");
                    }
                    let state: Vec<_> = cfg
                        .audio
                        .iter()
                        .map(|a| {
                            let mut s = format!("{} {:.0} %", a.id, a.volume * 100.0);
                            if a.muted {
                                s += " (silenciado)";
                            }
                            if a.balance != 0.0 {
                                s += &format!(" balance {:+.0}", a.balance * 100.0);
                            }
                            if a.mono {
                                s += " mono";
                            }
                            if !a.muted_on.is_empty() {
                                s += &format!(" (no en {})", a.muted_on.join(", "));
                            }
                            if a.delay_ms > 0 {
                                s += &format!(" +{} ms", a.delay_ms);
                            }
                            if a.monitor {
                                s += " 🎧";
                            }
                            if !a.filters.is_empty() {
                                let names: Vec<String> = a.filters.iter().map(filter_label).collect();
                                s += &format!(" [{}]", names.join(" → "));
                            }
                            s
                        })
                        .collect();
                    info!(
                        "  [escena] {} | [mezcla] {}, maestro {:.0} % | pico de salida antes del cambio: {:.1} dBFS",
                        cfg.active_scene,
                        state.join(", "),
                        cfg.master_volume * 100.0,
                        dbfs(mix_peak as f32 / 32767.0)
                    );
                    mix_peak = 0;
                }
                Ok(false) => info!("  nada que deshacer/rehacer"),
                Err(e) => info!("  ✗ {e}"),
            }
        }
        worst_call = worst_call.max(t.elapsed());
        minute_worst = minute_worst.max(t.elapsed());
        sec.ticks += 1;
        sec.busy += t.elapsed();
        sec.worst = sec.worst.max(t.elapsed());
        if (n + 1) % (FPS * 60) == 0 {
            // informe por minuto: en pruebas largas muestra si algo se degrada con el tiempo
            let (ws, _) = memory_mb();
            let rates: Vec<String> = dests
                .iter_mut()
                .map(|d| {
                    let s = d.stats();
                    let kbps = (s.video_bytes - d.minute_bytes) as f64 * 8.0 / 60_000.0;
                    d.minute_bytes = s.video_bytes;
                    let dropped = if s.dropped > 0 { format!(" ({} descartados)", s.dropped) } else { String::new() };
                    format!("{} {kbps:>4.0} kbps{dropped}", d.id)
                })
                .collect();
            let g = gpu.lock().unwrap().map_or("?".into(), |g| format!("{:.0} % (codificador {:.0} %)", g.render, g.encode));
            info!(
                "  min {:>3}: vídeo {} | juego hasta {:>3} FPS | retrasos {:>3} | peor tick {:>5.1} ms | GPU {g} | RAM {:>4.0} MB",
                (n + 1) / (FPS * 60),
                rates.join(", "),
                std::mem::take(&mut minute_captured),
                late - minute_late,
                minute_worst.as_secs_f64() * 1000.0,
                ws
            );
            (minute_late, minute_worst) = (late, Duration::ZERO);
        }
        // un destino caído no corta los demás (criterio de M4) y se reintenta solo
        if n % FPS == 0 {
            let now_ms = n as u64 * 1000 / FPS as u64;
            for d in &mut dests {
                d.watch(&lanes[d.lane], now_ms);
                d.second();
            }
            let cpu = process_cpu_100ns();
            sec.cpu = (cpu - sec_cpu.0) as f64 / 1e7 / sec_cpu.1.elapsed().as_secs_f64() * 100.0;
            sec_cpu = (cpu, Instant::now());
            // la captura que más fotogramas nuevos trajo (el juego, normalmente)
            sec.captured = captures.values_mut().map(|c| {
                let stored = c.slot.stored.load(Ordering::Relaxed);
                stored - std::mem::replace(&mut c.counted, stored)
            }).max().unwrap_or(0);
            minute_captured = minute_captured.max(sec.captured);
            last_sec = std::mem::take(&mut sec);
            // STA: avisos con un mínimo de 30 s entre repeticiones
            let quiet = |t: Option<Instant>| t.is_none_or(|t| t.elapsed() > Duration::from_secs(30));
            if last_sec.late > FPS / 10 && quiet(overload_warned) {
                warn!("el PC no da abasto: {} fotogramas tarde en el último segundo; baja los FPS o la resolución de algún destino, o cierra programas", last_sec.late);
                overload_warned = Some(Instant::now());
            }
            for d in dests.iter().filter(|d| d.records() && d.out.is_some()) {
                if let Some(free) = stats::disk_free(&d.shown)
                    && free < 5 << 30
                    && quiet(disk_warned)
                {
                    warn!("{}: quedan {:.1} GB libres en el disco (~{:.0} min de grabación)", d.id, free as f64 / (1u64 << 30) as f64, d.minutes_left(free));
                    disk_warned = Some(Instant::now());
                }
            }
        }
        if let Ok(r) = cam_rx.try_recv() {
            cam_pending = false;
            match r {
                Ok(c) => {
                    info!("Webcam: {} ({}x{} a {:.0} FPS)", c.name, c.size.0, c.size.1, c.fps);
                    if let Some(ui) = &ui {
                        ui.lock().unwrap().camera = Some((c.name.clone(), c.size, c.fps, c.modes.clone(), c.cameras.clone()));
                    }
                    (webcam, cam_warned) = (Some(c), false);
                }
                // se reintenta cada 3 s; el aviso sale una vez hasta que funcione
                Err(e) => {
                    cam_failed = Instant::now();
                    if !cam_warned {
                        warn!("webcam no disponible, sus capas no se dibujan hasta que aparezca: {e}");
                        cam_warned = true;
                    }
                }
            }
        }
        // cada medio segundo: así cambiar de cámara o de modo se nota enseguida (recorrer las capas es nada)
        if n % (FPS / 2).max(1) == 0 {
            let want = cfg.scenes.iter().flat_map(|s| s.layers.values().flatten()).find_map(|l| match &l.source {
                Visual::Webcam { device, mode } => Some((device.clone(), *mode)),
                _ => None,
            });
            // otra cámara u otro modo: se cierra la abierta y se abre la nueva en el mismo hilo (la cámara no se
            // puede abrir dos veces a la vez)
            let reopen = want.is_some() && webcam.is_some() && cam_with != want;
            match (want, &webcam) {
                (None, Some(_)) => {
                    // apaga la luz de la cámara; cerrarla espera a su hilo, así que se hace fuera del reloj
                    if let Some(c) = webcam.take() {
                        thread::spawn(move || drop(c));
                    }
                    cam_with = None;
                    if let Some(ui) = &ui {
                        ui.lock().unwrap().camera = None;
                    }
                    info!("Webcam cerrada: ninguna escena la usa");
                }
                (Some((filter, mode)), _) if !cam_pending && (reopen || (webcam.is_none() && cam_failed.elapsed() >= Duration::from_secs(3))) => {
                    cam_pending = true;
                    cam_with = Some((filter.clone(), mode));
                    let (slot, tx, old) = (cam_slot.clone(), cam_tx.clone(), webcam.take());
                    thread::spawn(move || {
                        drop(old);
                        let cam = capture::Webcam::start(filter.as_deref(), mode, move |w, h, px| {
                            if let Err(e) = slot.store_bgra(w, h, px) {
                                warn!("error al subir el fotograma de la webcam: {e}");
                            }
                        });
                        let _ = tx.send(cam.map_err(|e| e.to_string()));
                    });
                }
                _ => {}
            }
        }
        if n % (FPS * 3) == 0
            && let Some(sh) = &ui
        {
            // chats: abiertos los de la config, cerrados los demás (soltar el lector cierra su hilo)
            chats.retain(|k, _| cfg.chat.iter().any(|c| &chat::key(&c.platform, &c.channel) == k));
            for c in &cfg.chat {
                chats.entry(chat::key(&c.platform, &c.channel)).or_insert_with(|| chat::twitch(c.channel.clone(), sh.clone()));
            }
        }
        if n % (FPS * 3) == 0 || std::mem::take(&mut web_now) {
            // overlays web: abiertos mientras alguna escena los use (así el cambio de escena es instantáneo)
            let mut want: Vec<(String, String, (u32, u32))> = Vec::new();
            for l in cfg.scenes.iter().flat_map(|s| s.layers.values().flatten()) {
                if let Visual::Web { url, width, height } = &l.source
                    && !want.iter().any(|w| w.0 == web_key(url, *width, *height))
                {
                    want.push((web_key(url, *width, *height), url.clone(), (*width, *height)));
                }
            }
            for k in webs.keys().filter(|k| !want.iter().any(|w| &w.0 == *k)).cloned().collect::<Vec<_>>() {
                let (source, _) = webs.remove(&k).unwrap();
                info!("Web cerrada: {}", web_shown(&k));
                thread::spawn(move || drop(source)); // cerrar el navegador espera a su hilo
            }
            for (key, url, size) in want {
                if webs.contains_key(&key) || web_pending.contains(&key) {
                    continue;
                }
                web_pending.push(key.clone());
                let (slot, tx, dev) = (Arc::new(FrameSlot::new(&device)), web_tx.clone(), SendDevice(device.clone()));
                thread::spawn(move || {
                    let dev = dev;
                    let s = slot.clone();
                    let r = web::WebSource::start(&dev.0, &url, size, FPS, move |tex| {
                        let _ = s.store(tex);
                    });
                    let _ = tx.send((key, r.map(|w| (w, slot))));
                });
            }
        }
        if n % (FPS / 10).max(1) == 0 {
            // vídeos: solo los de la escena activa (en cualquier lienzo); cambiar a su escena los empieza de cero
            let mut want: Vec<(String, String, bool)> = Vec::new();
            for l in on_air(&cfg) {
                if let Visual::Media { path, repeat } = &l.source
                    && !want.iter().any(|w| w.0 == media_key(path))
                {
                    want.push((media_key(path), path.clone(), *repeat));
                }
            }
            for k in medias.keys().filter(|k| !want.iter().any(|w| &w.0 == *k)).cloned().collect::<Vec<_>>() {
                let (m, _) = medias.remove(&k).unwrap();
                thread::spawn(move || drop(m)); // parar espera a su hilo
            }
            for (key, path, repeat) in want {
                if medias.contains_key(&key) || media_pending.contains(&key) {
                    continue;
                }
                media_pending.push(key.clone());
                let (slot, tx) = (Arc::new(FrameSlot::new(&device)), media_tx.clone());
                thread::spawn(move || {
                    let s = slot.clone();
                    let r = capture::MediaFile::start(&path, repeat, audio::media_feed(), move |w, h, px| {
                        let _ = s.store_bgra(w, h, px);
                    });
                    let _ = tx.send((key, r.map(|m| (m, slot)).map_err(|e| e.message())));
                });
            }
        }
        while let Ok((key, r)) = media_rx.try_recv() {
            media_pending.retain(|k| *k != key);
            let still = on_air(&cfg).any(|l| matches!(&l.source, Visual::Media { path, .. } if media_key(path) == key));
            match r {
                // se cambió de escena mientras se abría: no se queda sonando
                Ok(m) if !still => drop(thread::spawn(move || drop(m))),
                Ok(m) => {
                    let dur = m.0.control.dur_ms.load(Ordering::Relaxed);
                    info!("Vídeo: {} ({}, {})", media_shown(&key), m.0.size.map_or("solo audio".into(), |(w, h)| format!("{w}x{h}{}", if m.0.has_audio { " con audio" } else { "" })), if dur > 0 { clock_text(dur) } else { "duración desconocida".into() });
                    medias.insert(key, m);
                }
                Err(e) => warn!("no se pudo abrir {}: {e}", media_shown(&key)),
            }
        }
        while let Ok((key, r)) = web_rx.try_recv() {
            web_pending.retain(|k| *k != key);
            match r {
                Ok(w) => {
                    info!("Web abierta: {}", web_shown(&key));
                    webs.insert(key, w);
                }
                Err(e) => warn!("no se pudo abrir la página {}: {e}", web_shown(&key)),
            }
        }
        if n % (FPS / 2).max(1) == 0 {
            // capturas: abiertas mientras alguna escena las use (cambiar de escena es instantáneo); abrirlas es
            // lanzar un hilo, así que se mira dos veces por segundo y una fuente nueva se ve casi al momento
            let want: Vec<String> = cfg.scenes.iter().flat_map(|s| s.layers.values().flatten()).filter_map(|l| capture_key(&l.source)).collect();
            captures.retain(|k, c| {
                let keep = want.contains(k);
                if !keep {
                    c.stop.store(true, Ordering::Relaxed);
                    info!("Captura cerrada: {k}");
                }
                keep
            });
            for k in want {
                if let std::collections::hash_map::Entry::Vacant(e) = captures.entry(k) {
                    let spec = if e.key() == "juego" { game_spec.clone().unwrap_or_else(|| "ventana osu!.exe".into()) } else { e.key().clone() };
                    e.insert(Capture::start(&device, spec, FPS));
                }
            }
            let keys = wanted_keys(&cfg);
            if *hotkeys.1.lock().unwrap() != keys {
                *hotkeys.1.lock().unwrap() = keys;
                let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(hotkeys.0, windows::Win32::UI::WindowsAndMessaging::WM_APP, Default::default(), Default::default()) };
            }
            // con la app a la vista en otro monitor la vista previa sigue: alguien la está mirando
            // «el juego» es cualquier ventana capturada en la escena activa
            let game_front = capture::foreground_exe().is_some_and(|e| {
                cfg.scene(&cfg.active_scene).ok().into_iter().flat_map(|s| s.layers.values().flatten()).any(|l| match &l.source {
                    Visual::Window { exe } => exe.eq_ignore_ascii_case(&e),
                    Visual::Game => game_exe.as_deref().unwrap_or("osu!.exe").eq_ignore_ascii_case(&e),
                    _ => false,
                })
            });
            let now = game_front && (ui.is_none() || !capture::own_window_visible_beside_foreground());
            if now != gaming {
                gaming = now;
                info!("{}", if gaming { "Modo gaming: el juego está delante y la app no se ve; vista previa en pausa" } else { "Modo gaming desactivado: vista previa en marcha" });
            }
        }
        // la vista previa va a PREVIEW_FPS; el resto del estado, unas 10 veces por segundo
        if let Some(ui) = &ui
            && n % (FPS / PREVIEW_FPS).max(1) == 0
        {
            // la vista previa se dibuja a los píxeles reales que ocupa en la ventana (estirar una pequeña la
            // emborrona): se rehace cuando la ventana pide otro tamaño, como mucho al del lienzo
            let (want, studio) = {
                let sh = ui.lock().unwrap();
                (sh.preview_want.clone(), sh.studio.clone())
            };
            studio_scene = studio.filter(|sc| cfg.scenes.iter().any(|s| &s.id == sc));
            if studio_scene.is_none() {
                // fuera del modo estudio no se guarda nada de más
                studio_previews.clear();
                lanes.iter_mut().for_each(|l| l.studio = None);
            } else if studio_previews.len() != previews.len() {
                studio_previews = previews.iter().zip(&lanes).map(|(p, l)| Preview::new(&device, l.canvas.size, p.size().0.max(p.size().1))).collect::<Result<_, _>>()?;
            }
            for (i, (p, l)) in previews.iter_mut().zip(&lanes).enumerate() {
                let max = l.canvas.size.0.max(l.canvas.size.1);
                let long = want.get(i).copied().filter(|w| *w > 0).map_or(640, |w| w.clamp(128, max));
                if long != p.size().0.max(p.size().1) {
                    *p = Preview::new(&device, l.canvas.size, long)?;
                    if let Some(sp) = studio_previews.get_mut(i) {
                        *sp = Preview::new(&device, l.canvas.size, long)?;
                    }
                }
            }
            let studio_images: Vec<Option<Vec<u8>>> = if gaming || !preview_on {
                vec![None; studio_previews.len()]
            } else {
                studio_previews.iter_mut().zip(&lanes).map(|(p, l)| l.studio.as_ref().map_or(Ok(None), |t| p.frame(&comp, t))).collect::<Result<_, _>>()?
            };
            // con el juego delante no se copia la imagen a la CPU: nadie la está mirando
            let images: Vec<Option<Vec<u8>>> = if gaming || !preview_on { vec![None; previews.len()] } else { previews.iter_mut().zip(&lanes).map(|(p, l)| p.frame(&comp, &l.canvas)).collect::<Result<_, _>>()? };
            let mut sh = ui.lock().unwrap();
            if sh.previews.len() != previews.len() {
                sh.previews = previews.iter().zip(&lanes).map(|(p, l)| (l.label.clone(), p.size(), Vec::new(), 0)).collect();
            }
            for ((slot, img), p) in sh.previews.iter_mut().zip(images).zip(&previews) {
                // los píxeles van con su tamaño: una copia pedida antes de cambiarlo no llega (`frame` empieza de nuevo)
                if let Some(px) = img {
                    (slot.1, slot.2, slot.3) = (p.size(), px, slot.3 + 1);
                }
            }
            if sh.studio_previews.len() != studio_previews.len() {
                sh.studio_previews = studio_previews.iter().zip(&lanes).map(|(p, l)| (l.label.clone(), p.size(), Vec::new(), 0)).collect();
            }
            for ((slot, img), p) in sh.studio_previews.iter_mut().zip(studio_images).zip(&studio_previews) {
                if let Some(px) = img {
                    (slot.1, slot.2, slot.3) = (p.size(), px, slot.3 + 1);
                }
            }
            drop(sh);
        }
        if let Some(ui) = &ui
            && n % (FPS / 10).max(1) == 0
        {
            let lines = status_lines(&last_sec, late, &gpu, &dests, &lanes);
            let mut sh = ui.lock().unwrap();
            sh.scenes = cfg.scenes.iter().map(|s| s.id.clone()).collect();
            sh.config_dests = cfg.destinations.iter().filter(|d| !msa_core::is_recording(&d.url)).map(|d| (d.id.clone(), d.canvas.clone())).collect();
            sh.collections = std::iter::once(cfg.collection.clone()).chain(cfg.collections.keys().cloned()).collect();
            // capas de la escena que se edita en cada lienzo (la de preparación en modo estudio), para el editor
            let edit = studio_scene.clone().unwrap_or_else(|| cfg.active_scene.clone());
            sh.canvases = lanes
                .iter()
                .map(|l| {
                    let layers = cfg.scene(&edit).ok().and_then(|s| s.layers.get(&l.label)).map_or(&[][..], |v| v);
                    let drawn = if studio_scene.is_some() { &l.studio_drawn } else { &l.drawn };
                    let boxes = layers
                        .iter()
                        .enumerate()
                        .map(|(i, c)| {
                            // lo que de verdad ocupa (encajada, una cámara 4:3 no llena su recuadro 16:9); si aún no se
                            // dibujó, el recuadro guardado
                            let r = drawn.iter().find(|d| d.0 == i).map(|(_, d)| msa_core::Rect { x: d.left, y: d.top, w: d.right - d.left, h: d.bottom - d.top });
                            let r = r.or(c.rect).unwrap_or(msa_core::Rect { x: 0, y: 0, w: l.canvas.size.0 as i32, h: l.canvas.size.1 as i32 });
                            let cr = c.crop.unwrap_or_default();
                            ui::LayerBox {
                                name: layer_name(&c.source),
                                label: c.name.clone(),
                                source: c.source.clone(),
                                rect: [r.x, r.y, r.w, r.h],
                                crop: [cr.left, cr.top, cr.right, cr.bottom],
                                rotation: c.rotation,
                                locked: c.locked,
                                hidden: c.hidden,
                                opacity: c.opacity,
                                flip: c.flip,
                                color: c.color.map(|c| [c.brightness, c.contrast, c.saturation, c.gamma]),
                                frame: c.frame.as_ref().map(|f| (f.radius, f.width, f.color.clone())),
                                key: c.key.as_ref().map(|k| (k.color.clone(), [k.similarity, k.smoothness, k.spill])),
                                text: match &c.source {
                                    Visual::Text { font, size, color, bold, .. } => Some((font.clone(), *size, parse_color(color).unwrap_or([1.0; 4]), *bold)),
                                    _ => None,
                                },
                                media: match &c.source {
                                    Visual::Media { path, repeat } => Some(medias.get(&media_key(path)).map_or((0.0, -1.0, true, *repeat), |(m, _)| {
                                        let c = &m.control;
                                        (c.pos_ms.load(Ordering::Relaxed) as f32 / 1000.0, c.dur_ms.load(Ordering::Relaxed) as f32 / 1000.0, c.paused.load(Ordering::Relaxed), *repeat)
                                    })),
                                    _ => None,
                                },
                            }
                        })
                        .collect();
                    (l.canvas.size, boxes)
                })
                .collect();
            sh.scene = cfg.active_scene.clone();
            sh.edit_scene = edit;
            sh.automations = cfg.automations.clone();
            sh.chat_channels = cfg.chat.iter().map(|c| (c.platform.clone(), c.channel.clone())).collect();
            sh.transition_kind = cfg.transition_kind.name().to_string();
            sh.audio = ids
                .iter()
                .zip(mixer.names())
                .zip(&mixer.levels)
                .map(|((id, name), level)| {
                    let a = cfg.audio.iter().find(|a| &a.id == id);
                    ui::AudioRow {
                        id: id.clone(),
                        name: name.to_string(),
                        level: *level,
                        volume: a.map_or(1.0, |a| a.volume),
                        muted: a.is_some_and(|a| a.muted),
                        balance: a.map_or(0.0, |a| a.balance),
                        mono: a.is_some_and(|a| a.mono),
                        monitor: a.is_some_and(|a| a.monitor),
                        delay_ms: a.map_or(0, |a| a.delay_ms),
                        filters: a.map_or(Vec::new(), |a| {
                            a.filters
                                .iter()
                                .map(|f| match f {
                                    Filter::Gain { db } => ("ganancia".to_string(), *db),
                                    f => (filter_label(f), 0.0),
                                })
                                .collect()
                        }),
                    }
                })
                .collect();
            sh.master = mixer.master_level;
            sh.replay = dests.iter().any(|d| d.replay_secs > 0);
            // ninguna plataforma acepta más de 60 FPS: una emisión sin perfil iría a los del lienzo (180)
            sh.too_fast = dests.iter().filter(|d| !msa_core::is_recording(&d.url) && lanes[d.lane].encs[d.enc].fps > 60).map(|d| d.id.clone()).collect();
            sh.keyless = cfg.destinations.iter().filter(|d| d.url.strip_prefix("clave:").is_some_and(|k| !secret::exists(k))).map(|d| d.id.clone()).collect();
            sh.dests = dests
                .iter()
                .zip(&lines[2..])
                .map(|(d, l)| {
                    let profile = cfg.destinations.iter().find(|c| c.id == d.id).and_then(|c| {
                        let h = cfg.canvases.iter().find(|k| k.id == c.canvas)?.height;
                        PROFILES.iter().find(|p| output_profile(p, h) == Some((c.kbps, c.height, c.fps))).copied()
                    });
                    (d.id.clone(), l.clone(), d.wanted, !msa_core::is_recording(&d.url), profile.unwrap_or("personalizado").to_string(), d.delay_secs)
                })
                .collect();
            sh.status = lines[..2].to_vec();
            sh.fps = (cfg.video.fps, FPS);
            (sh.transition_ms, sh.hotkeys) = (cfg.transition_ms, cfg.hotkeys.iter().map(|(k, c)| (k.clone(), c.clone())).collect());
            (sh.gaming, sh.preview_off) = (gaming, !preview_on);
            sh.bar = ui::Bar { fps: last_sec.ticks, gpu: gpu.lock().unwrap().map(|g| (g.render, g.encode)), cpu: last_sec.cpu, ram_mb: memory_mb().0 };
        }
    }
    for (li, lane) in lanes.iter_mut().enumerate() {
        for (ei, e) in lane.encs.iter_mut().enumerate() {
            let (enc, header) = (&mut e.enc, &mut e.header);
            enc.finish(&mut |p| fan_out(&p, (li, ei), header, &mut dests))?;
        }
    }
    // los que tienen delay aún deben enviar sus últimos segundos: se espera a que terminen
    if let Some(longest) = dests.iter().filter(|d| d.out.is_some()).map(|d| d.delay_secs).max().filter(|s| *s > 0) {
        info!("Esperando {longest} s a que los destinos con delay envíen el final…");
    }
    for d in &mut dests {
        d.stop(Duration::from_secs(3 + d.delay_secs as u64));
    }
    unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    let wall = start.elapsed().as_secs_f64();
    let cpu = (process_cpu_100ns() - cpu0) as f64 / 1e7;
    drop(captures);

    let cores = thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    let (ws, private) = memory_mb();
    info!("\n--- Resultado ---");
    info!("Fotogramas por lienzo: {n_ticks}");
    for d in &dests {
        let (o, l) = (&d.done, &lanes[d.lane]);
        if d.replay_secs > 0 {
            info!("{} (replay de {} s, {}): {} guardados", d.id, d.replay_secs, l.label, d.saves);
            continue;
        }
        if let Some(e) = &o.err {
            info!("⚠ {}: la salida falló y se detuvo: {e}", d.id);
        }
        info!(
            "{} ({} {}x{}) → {}: {} paquetes de vídeo, {} clave, {} fotogramas AAC (pico {:.1} dBFS), {} descartados | {:.1} MB, {:.0} kbps de media",
            d.id,
            l.label,
            l.encs[d.enc].size.0,
            l.encs[d.enc].size.1,
            d.shown,
            o.packets,
            o.keyframes,
            o.audio_frames,
            dbfs(d.audio_peak as f32 / 32767.0),
            o.dropped,
            o.bytes as f64 / 1e6,
            o.bytes as f64 * 8.0 / 1000.0 / wall
        );
    }
    info!(
        "Audio: {:.2} s | picos: {}",
        n_ticks as f64 / FPS as f64,
        mixer
            .names()
            .zip(&mixer.peaks)
            .map(|(n, p)| format!("{n} {:.1} dBFS", dbfs(*p)))
            .collect::<Vec<_>>()
            .join(", ")
    );
    // saltos: el primero es el arranque; más indican tirones del sistema. vacíos: la fuente dejó de entregar audio
    info!(
        "Sincronía (cola media antes de mezclar, objetivo {} ms + retraso): {}",
        audio::TARGET_FRAMES * 1000 / RATE as usize,
        ids.iter()
            .zip(&mixer.drift)
            .map(|(id, d)| format!("{id} {:.0} ms, {} saltos, {} vacíos", d.avg_fill * 1000.0 / RATE as f64, d.jumps, d.underruns))
            .collect::<Vec<_>>()
            .join("; ")
    );
    info!(
        "Ticks con retraso: {late} | peor tick (vídeo + audio): {:.1} ms",
        worst_call.as_secs_f64() * 1000.0
    );
    info!(
        "CPU de la app: {:.2} % del total ({:.2} % de un núcleo)",
        cpu / wall / cores * 100.0,
        cpu / wall * 100.0
    );
    info!("RAM: {ws:.0} MB en uso, {private:.0} MB privados");
    Ok(())
}

enum Content {
    /// Una captura (su clave en el mapa de capturas): se encaja en el área en cada fotograma (puede cambiar de tamaño).
    Capture(String),
    Webcam,
    /// Una página web: su clave en el mapa de navegadores abiertos (`web_key`).
    Web(String),
    /// Color, imagen o texto ya generados, con su rectángulo final.
    Fixed(Texture, RECT),
    /// Otra escena: se compone en su textura (tamaño de lienzo, fondo transparente) antes de cada fotograma.
    Nested(String, Texture),
}

/// Que Windows no frene la app cuando el juego está delante: sin «modo eficiencia» (EcoQoS) para el proceso
/// y el hilo del reloj por encima de lo normal, para que los fotogramas salgan a tiempo. El proceso sigue con
/// prioridad normal: no se le quita CPU al juego.
fn gaming_priorities() {
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling,
        SetProcessInformation, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    };
    let state = PROCESS_POWER_THROTTLING_STATE { Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION, ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED, StateMask: 0 };
    let r1 = unsafe { SetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, &state as *const _ as _, size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32) };
    let r2 = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
    if let Err(e) = r1.and(r2) {
        warn!("no se pudo ajustar la prioridad para jugar: {e}");
    }
}

/// El dispositivo se crea con protección multihilo (ver encode::create_device): se puede usar desde otro hilo.
struct SendDevice(ID3D11Device);
unsafe impl Send for SendDevice {}

struct PreparedLayer {
    /// Su número en la lista de la escena (contando las ocultas), para decirle a la ventana dónde se dibuja.
    index: usize,
    content: Content,
    area: RECT,
    stretch: bool,
    opacity: f32,
    crop: Option<Crop>,
    rotation: f32,
    flip: bool,
    adjust: [f32; 4],
    key: Option<([f32; 3], [f32; 3])>,
    frame: Option<(f32, f32, [f32; 4])>,
}

/// Un lienzo con sus capas (16:9, 9:16…) y sus codificadores: uno por cada combinación de ajustes que piden
/// sus destinos (SAL-20: los destinos iguales comparten codificador).
struct Lane {
    label: String,
    canvas: Texture,
    background: [f32; 4],
    /// (id de escena, capas de este lienzo en esa escena)
    scenes: Vec<(String, Vec<PreparedLayer>)>,
    encs: Vec<Enc>,
    /// Lienzos de paso del fundido (escena saliente, entrante); se crean con el primer cambio de escena.
    fade: Option<(Texture, Texture)>,
    /// Dónde se dibujó cada capa visible de la escena activa (número en la lista, rectángulo), para el editor.
    drawn: Vec<(usize, RECT)>,
    /// Modo estudio: la escena que se prepara sin salir al aire, y dónde se dibujó cada capa suya.
    studio: Option<Texture>,
    studio_drawn: Vec<(usize, RECT)>,
}

/// Nombre corto de una capa para la ventana.
/// `escena-…` y `capa-…` → la lista de escenas entera ya cambiada.
/// `coleccion <nombre>` (cambiar), `coleccion-nueva <nombre>` (copia de la actual), `coleccion-renombrar <nombre>`
/// (la actual) y `coleccion-borrar <nombre>` (otra). Una sola acción con deshacer.
fn collection_action(cfg: &msa_core::Config, line: &str) -> Result<Action, String> {
    const USE: &str = "uso: coleccion <nombre> | coleccion-nueva <nombre> | coleccion-renombrar <nombre> | coleccion-borrar <nombre>";
    let mut w = line.split_whitespace();
    let (cmd, name) = (w.next().unwrap_or(""), w.next().ok_or(USE)?.to_string());
    let (mut current, mut others, mut scenes, mut active) = (cfg.collection.clone(), cfg.collections.clone(), cfg.scenes.clone(), cfg.active_scene.clone());
    let taken = |n: &str| n == cfg.collection || cfg.collections.contains_key(n);
    match cmd {
        "coleccion" if name == current => return Err(format!("ya estás en «{name}»")),
        "coleccion" => {
            let (s, a) = others.remove(&name).ok_or(format!("no existe la colección «{name}»"))?;
            others.insert(std::mem::replace(&mut current, name), (std::mem::replace(&mut scenes, s), std::mem::replace(&mut active, a)));
        }
        "coleccion-nueva" if taken(&name) => return Err(format!("ya hay una colección «{name}»")),
        "coleccion-nueva" => {
            others.insert(std::mem::replace(&mut current, name), (scenes.clone(), active.clone()));
        }
        "coleccion-renombrar" if taken(&name) => return Err(format!("ya hay una colección «{name}»")),
        "coleccion-renombrar" => current = name,
        "coleccion-borrar" if name == current => return Err("no se puede borrar la colección en uso: cambia a otra antes".into()),
        "coleccion-borrar" => drop(others.remove(&name).ok_or(format!("no existe la colección «{name}»"))?),
        _ => return Err(USE.into()),
    }
    Ok(Action::SetCollections { collection: current, collections: others, scenes, active })
}

fn scenes_action(cfg: &msa_core::Config, line: &str) -> Result<Action, String> {
    // capa-camara <auto|ANCHOxALTO@FPS> [nombre de la cámara]: cambia todas las capas de cámara (se abre una sola)
    if let Some(rest) = line.trim().strip_prefix("capa-camara") {
        const USE: &str = "uso: capa-camara <auto|1280x720@30> [nombre de la cámara]";
        let rest = rest.trim();
        let (m, dev) = rest.split_once(' ').map_or((rest, ""), |(m, d)| (m, d.trim()));
        let mode = match m {
            "auto" => None,
            _ => {
                let (wh, f) = m.split_once('@').ok_or(USE)?;
                let (w, h) = wh.split_once('x').ok_or(USE)?;
                Some([w.parse().map_err(|_| USE)?, h.parse().map_err(|_| USE)?, f.parse().map_err(|_| USE)?])
            }
        };
        let device = (!dev.is_empty()).then(|| dev.to_string());
        let mut scenes = cfg.scenes.clone();
        let mut any = false;
        for l in scenes.iter_mut().flat_map(|s| s.layers.values_mut().flatten()) {
            if let Visual::Webcam { .. } = l.source {
                (l.source, any) = (Visual::Webcam { device: device.clone(), mode }, true);
            }
        }
        if !any {
            return Err("no hay ninguna capa de cámara".into());
        }
        return Ok(Action::SetScenes { scenes, active: cfg.active_scene.clone() });
    }
    const USE: &str = "uso: escena-nueva <nombre> | escena-duplicar <escena> <nombre> | escena-renombrar <escena> <nombre> | escena-mover <escena> arriba|abajo | escena-borrar <escena> | capa-nueva <escena> <lienzo> pantalla <n>|ventana <proceso.exe>|juego|webcam|web <url>|color <#RRGGBB>|imagen <ruta>|video <ruta>|escena <nombre>|texto <texto> | capa-mover <escena> <lienzo> <nº> arriba|abajo | capa-quitar <escena> <lienzo> <nº> | capa-cambiar <escena> <lienzo> <nº> <tipo> <valor> | capa-nombre <escena> <lienzo> <nº> [nombre]";
    let mut words = line.splitn(5, char::is_whitespace).filter(|w| !w.is_empty());
    let (cmd, a, b) = (words.next().unwrap_or(""), words.next().ok_or(USE)?, words.next());
    let (mut scenes, mut active) = (cfg.scenes.clone(), cfg.active_scene.clone());
    let at = |scenes: &[msa_core::Scene], id: &str| scenes.iter().position(|s| s.id == id).ok_or_else(|| cfg.scene(id).map(drop).unwrap_err());
    let up = |w: Option<&str>| match w {
        Some("arriba") => Ok(true),
        Some("abajo") => Ok(false),
        _ => Err(USE),
    };
    match cmd {
        "escena-nueva" => scenes.push(msa_core::Scene { id: a.into(), layers: Default::default() }),
        "escena-duplicar" => {
            let mut copy = scenes[at(&scenes, a)?].clone();
            copy.id = b.ok_or(USE)?.into();
            scenes.insert(at(&scenes, a)? + 1, copy);
        }
        "escena-renombrar" => {
            let i = at(&scenes, a)?;
            scenes[i].id = b.ok_or(USE)?.into();
            // las capas que la muestran dentro de otras escenas la siguen
            for l in scenes.iter_mut().flat_map(|s| s.layers.values_mut().flatten()) {
                if let Visual::Scene { scene } = &mut l.source
                    && scene == a
                {
                    *scene = b.unwrap().into();
                }
            }
            if active == a {
                active = scenes[i].id.clone();
            }
        }
        "escena-mover" => {
            let i = at(&scenes, a)?;
            let j = if up(b)? { i.checked_sub(1) } else { Some(i + 1).filter(|j| *j < scenes.len()) };
            scenes.swap(i, j.ok_or("ya está en ese extremo")?);
        }
        "escena-borrar" => {
            scenes.remove(at(&scenes, a)?);
            if active == a {
                active = scenes.first().ok_or("hace falta al menos una escena")?.id.clone();
            }
        }
        // capa-copiar <escena> <lienzo> <nº> <escena destino> [lienzo destino]: pegar una fuente (Ctrl+C / Ctrl+V)
        "capa-copiar" => {
            const COPY: &str = "uso: capa-copiar <escena> <lienzo> <nº> <escena destino> [lienzo destino]";
            let canvas = b.ok_or(COPY)?;
            let rest: Vec<&str> = words.flat_map(str::split_whitespace).collect();
            let layer = scenes[at(&scenes, a)?].layers.get(canvas).and_then(|l| l.get(rest.first()?.parse::<usize>().ok()?)).cloned().ok_or(format!("no hay capa con ese número en «{a}» / «{canvas}»"))?;
            let to_canvas = rest.get(2).copied().unwrap_or(canvas);
            if !cfg.canvases.iter().any(|c| c.id == to_canvas) {
                return Err(format!("no existe el lienzo «{to_canvas}»"));
            }
            let j = at(&scenes, rest.get(1).ok_or(COPY)?)?;
            scenes[j].layers.entry(to_canvas.to_string()).or_default().push(layer);
        }
        "capa-nueva" | "capa-mover" | "capa-quitar" | "capa-texto" | "capa-repetir" | "capa-cambiar" | "capa-nombre" => {
            let (i, canvas) = (at(&scenes, a)?, b.ok_or(USE)?);
            if !cfg.canvases.iter().any(|c| c.id == canvas) {
                return Err(format!("no existe el lienzo «{canvas}»"));
            }
            let rest: Vec<&str> = words.collect();
            let layers = scenes[i].layers.entry(canvas.to_string()).or_default();
            let c = cfg.canvases.iter().find(|c| c.id == canvas).unwrap();
            // «web 1280x720 <url>»: la página a ese tamaño; sin él, al del lienzo
            let web_size = |arg: &str| arg.split_once(' ').and_then(|(s, u)| Some((s.split_once('x')?.0.parse::<u32>().ok().filter(|v| (16..=7680).contains(v))?, s.split_once('x')?.1.parse::<u32>().ok().filter(|v| (16..=7680).contains(v))?, u.trim().to_string())));
            let source_of = |kind: &str, arg: &str| -> Result<Visual, String> {
                Ok(match kind {
                    "juego" if arg.is_empty() => Visual::Game,
                    "juego" | "ventana" if !arg.is_empty() => Visual::Window { exe: arg.into() },
                    // 1 = la primera pantalla, como en Windows
                    "pantalla" => Visual::Display { index: arg.parse::<usize>().ok().filter(|n| (1..=16).contains(n)).ok_or("uso: capa-nueva <escena> <lienzo> pantalla <1-16>")? - 1 },
                    // hay una sola cámara abierta a la vez: la capa nueva usa la misma que las demás
                    "webcam" => cfg
                        .scenes
                        .iter()
                        .flat_map(|s| s.layers.values().flatten())
                        .find_map(|l| matches!(l.source, Visual::Webcam { .. }).then(|| l.source.clone()))
                        .unwrap_or(Visual::Webcam { device: None, mode: None }),
                    // la página a tamaño de lienzo y a pantalla completa: así se diseñan los overlays de alertas
                    "web" if !arg.is_empty() => match web_size(arg) {
                        Some((width, height, url)) => Visual::Web { url, width, height },
                        None => Visual::Web { url: arg.into(), width: c.width, height: c.height },
                    },
                    "color" => Visual::Color { color: arg.into() },
                    "imagen" if !arg.is_empty() => Visual::Image { path: arg.trim_matches('"').into() },
                    "video" if !arg.is_empty() => Visual::Media { path: arg.trim_matches('"').into(), repeat: true },
                    "escena" if !arg.is_empty() => {
                        if arg == a {
                            return Err("una escena no puede mostrarse dentro de sí misma".into());
                        }
                        cfg.scene(arg)?;
                        Visual::Scene { scene: arg.into() }
                    }
                    "texto" if !arg.is_empty() => Visual::Text { text: arg.into(), font: "Segoe UI".into(), size: 64.0, color: "#FFFFFF".into(), bold: false },
                    _ => return Err(USE.into()),
                })
            };
            let n = || rest.first().and_then(|v| v.parse::<usize>().ok()).filter(|n| *n < layers.len()).ok_or(format!("no hay capa con ese número en «{a}» / «{canvas}»"));
            match cmd {
                "capa-nueva" => {
                    let (kind, arg) = (rest.first().copied().ok_or(USE)?, rest.get(1).copied().unwrap_or("").trim());
                    let source = source_of(kind, arg)?;
                    // las capas nuevas van arriba de todo; texto, imagen y color en un recuadro para que no tapen el lienzo
                    let (w, h) = cfg.canvases.iter().find(|c| c.id == canvas).map(|c| (c.width as i32, c.height as i32)).unwrap();
                    let rect = matches!(source, Visual::Text { .. } | Visual::Image { .. } | Visual::Color { .. }).then(|| msa_core::Rect { x: w / 4, y: h / 4, w: w / 2, h: h / 2 });
                    layers.push(msa_core::Layer { source, rect, opacity: 1.0, crop: None, rotation: 0.0, flip: false, locked: false, hidden: false, color: None, key: None, frame: None, stretch: false, name: None });
                }
                "capa-quitar" => {
                    layers.remove(n()?);
                }
                // capa-cambiar <escena> <lienzo> <nº> <tipo> <valor>: otro enlace, archivo, ventana… sin perder
                // posición, filtros ni nombre (como Propiedades en OBS)
                "capa-cambiar" => {
                    let i = n()?;
                    let (kind, arg) = rest.get(1).map(|r| r.trim()).map(|r| r.split_once(' ').map_or((r, ""), |(k, v)| (k, v.trim()))).ok_or(USE)?;
                    let mut source = source_of(kind, arg)?;
                    match (&layers[i].source, &mut source) {
                        // la página guarda su tamaño si no se da otro
                        (Visual::Web { width, height, .. }, Visual::Web { width: w, height: h, .. }) if web_size(arg).is_none() => (*w, *h) = (*width, *height),
                        // el texto guarda su estilo
                        (Visual::Text { font, size, color, bold, .. }, Visual::Text { font: f, size: z, color: c, bold: b, .. }) => (*f, *z, *c, *b) = (font.clone(), *size, color.clone(), *bold),
                        _ => {}
                    }
                    layers[i].source = source;
                }
                // capa-nombre <escena> <lienzo> <nº> [nombre]: sin nombre, vuelve a describirse por su contenido
                "capa-nombre" => {
                    let i = n()?;
                    let name = rest.get(1).map(|v| v.trim()).filter(|v| !v.is_empty());
                    if name.is_some_and(|v| v.chars().count() > 60) {
                        return Err("el nombre es demasiado largo (60 letras como mucho)".into());
                    }
                    layers[i].name = name.map(String::from);
                }
                "capa-repetir" => {
                    let i = n()?;
                    let Visual::Media { repeat, .. } = &mut layers[i].source else { return Err("esa capa no es un vídeo".into()) };
                    *repeat = matches!(rest.get(1).map(|v| v.trim()), Some("si" | "sí"));
                }
                "capa-texto" => {
                    // capa-texto <escena> <lienzo> <nº> <tamaño> <#color> <si|no negrita> <fuente…>
                    let i = n()?;
                    let mut p = rest.get(1).copied().unwrap_or("").splitn(4, ' ');
                    let usage = "uso: capa-texto <escena> <lienzo> <nº> <tamaño> <#color> <si|no negrita> <fuente>";
                    let (sz, col, b, f) = (p.next().and_then(|v| v.parse().ok()).ok_or(usage)?, p.next().ok_or(usage)?, p.next().ok_or(usage)?, p.next().map(str::trim).filter(|f| !f.is_empty()).ok_or(usage)?);
                    let Visual::Text { size, color, bold, font, .. } = &mut layers[i].source else { return Err("esa capa no es de texto".into()) };
                    (*size, *color, *bold, *font) = (sz, col.to_string(), b == "si" || b == "sí", f.to_string());
                }
                _ => {
                    let i = n()?;
                    // arriba/abajo: un puesto; un número: a ese puesto (arrastrar en la lista de fuentes)
                    if let Some(to) = rest.get(1).and_then(|v| v.trim().parse::<usize>().ok()) {
                        let to = to.min(layers.len() - 1);
                        let l = layers.remove(i);
                        layers.insert(to, l);
                    } else {
                        let j = if up(rest.get(1).copied())? { Some(i + 1).filter(|j| *j < layers.len()) } else { i.checked_sub(1) };
                        layers.swap(i, j.ok_or("ya está en ese extremo")?);
                    }
                }
            }
        }
        _ => return Err(USE.into()),
    }
    if cmd.starts_with("escena-") && cmd != "escena-mover" && cmd != "escena-borrar" {
        // un nombre que ya existe lo rechaza validate(); aquí solo el mensaje más claro
        let id = if cmd == "escena-nueva" { a } else { b.unwrap_or("") };
        if cfg.scenes.iter().any(|s| s.id == id) {
            return Err(format!("ya hay una escena «{id}»"));
        }
    }
    Ok(Action::SetScenes { scenes, active })
}

fn layer_name(v: &Visual) -> String {
    match v {
        Visual::Game => "juego".into(),
        Visual::Window { exe } => format!("ventana {exe}"),
        Visual::Display { index } => format!("pantalla {}", index + 1),
        Visual::Webcam { .. } => "webcam".into(),
        Visual::Web { url, .. } => format!("web {}", msa_core::mask_url(url)),
        Visual::Color { color } => format!("color {color}"),
        Visual::Image { path } => format!("imagen {}", Path::new(path).file_name().map_or(path.clone(), |f| f.to_string_lossy().into_owned())),
        Visual::Media { path, .. } => format!("video {}", media_shown(&media_key(path))),
        Visual::Scene { scene } => format!("escena {scene}"),
        Visual::Text { text, .. } => format!("texto «{}»", text.chars().take(20).collect::<String>()),
    }
}

/// Las capas de la escena en el aire, también las de las escenas que muestra dentro.
fn on_air(cfg: &Config) -> impl Iterator<Item = &msa_core::Layer> {
    let active: Vec<&msa_core::Layer> = cfg.scene(&cfg.active_scene).ok().into_iter().flat_map(|s| s.layers.values().flatten()).collect();
    let nested: Vec<&msa_core::Layer> = active
        .iter()
        .filter_map(|l| if let Visual::Scene { scene } = &l.source { cfg.scene(scene).ok() } else { None })
        .flat_map(|s| s.layers.values().flatten())
        .collect();
    active.into_iter().chain(nested)
}

/// «1:05,3» para el log.
fn clock_text(ms: u64) -> String {
    format!("{}:{:02},{}", ms / 60_000, ms / 1000 % 60, ms / 100 % 10)
}

#[derive(Debug, PartialEq)]
enum MediaOp {
    Pause,
    Resume,
    Seek(u64),
}

/// `video <escena> <lienzo> <nº> pausa|seguir|reiniciar|ir <s>` → el vídeo (por su clave) y qué hacer.
fn media_command(cfg: &Config, line: &str) -> Result<(String, MediaOp), String> {
    const USE: &str = "uso: video <escena> <lienzo> <nº> pausa|seguir|reiniciar|ir <segundos>";
    let w: Vec<&str> = line.split_whitespace().collect();
    let (Some(scene), Some(canvas), Some(n), Some(op)) = (w.get(1), w.get(2), w.get(3).and_then(|v| v.parse::<usize>().ok()), w.get(4)) else { return Err(USE.into()) };
    let layer = cfg.scene(scene)?.layers.get(*canvas).and_then(|l| l.get(n)).ok_or(format!("no hay capa {n} en «{scene}» / «{canvas}»"))?;
    let Visual::Media { path, .. } = &layer.source else { return Err("esa capa no es un vídeo".into()) };
    let op = match *op {
        "pausa" => MediaOp::Pause,
        "seguir" => MediaOp::Resume,
        "reiniciar" => MediaOp::Seek(0),
        "ir" => MediaOp::Seek((w.get(5).and_then(|v| v.parse::<f64>().ok()).filter(|s| *s >= 0.0).ok_or(USE)? * 1000.0) as u64),
        _ => return Err(USE.into()),
    };
    Ok((media_key(path), op))
}

/// Un vídeo de archivo en la lista de fotogramas (comparte el camino de dibujo con las páginas web).
fn media_key(path: &str) -> String {
    format!("archivo {path}")
}

fn media_shown(key: &str) -> String {
    let path = key.strip_prefix("archivo ").unwrap_or(key);
    Path::new(path).file_name().map_or(path.to_string(), |f| f.to_string_lossy().into_owned())
}

/// Una página web abierta se identifica por tamaño y dirección: «1920x1080 https://…».
fn web_key(url: &str, w: u32, h: u32) -> String {
    format!("{w}x{h} {url}")
}

/// La clave de una página para el log, sin el token de la dirección.
fn web_shown(key: &str) -> String {
    key.split_once(' ').map_or("…".into(), |(size, url)| format!("{} ({size})", msa_core::mask_url(url)))
}

/// Las capas de `scene` en un lienzo, con el último fotograma del juego y de la webcam. Antes compone las escenas
/// que lleva dentro, cada una en su textura.
fn scene_layers<'a>(comp: &Compositor, scenes: &'a [(String, Vec<PreparedLayer>)], scene: &str, caps: &'a [(&str, Option<Texture>)], cam: &'a Option<Texture>, webs: &'a [(&str, Option<Texture>)]) -> Vec<(usize, Layer<'a>)> {
    for l in scenes.iter().find(|(id, _)| id == scene).into_iter().flat_map(|(_, layers)| layers) {
        if let Content::Nested(sub, t) = &l.content {
            // shortcut: un solo nivel (lo anidado dentro de lo anidado no se dibuja; así tampoco hay bucles); anidar más si se pide
            let inner: Vec<Layer> = flat_layers(scenes, sub, caps, cam, webs).into_iter().map(|x| x.1).collect();
            if let Err(e) = comp.draw(t, [0.0; 4], &inner) {
                warn!("no se pudo componer la escena «{sub}» dentro de «{scene}»: {e}");
            }
        }
    }
    flat_layers(scenes, scene, caps, cam, webs)
}

fn flat_layers<'a>(scenes: &'a [(String, Vec<PreparedLayer>)], scene: &str, caps: &'a [(&str, Option<Texture>)], cam: &'a Option<Texture>, webs: &'a [(&str, Option<Texture>)]) -> Vec<(usize, Layer<'a>)> {
    scenes
        .iter()
        .find(|(id, _)| id == scene)
        .into_iter()
        .flat_map(|(_, layers)| layers)
        .filter_map(|l| match &l.content {
            Content::Capture(_) | Content::Webcam => {
                let f = match &l.content {
                    Content::Capture(key) => caps.iter().find(|(k, _)| k == key).and_then(|(_, f)| f.as_ref()),
                    _ => cam.as_ref(),
                };
                f.map(|g| {
                    let crop = crop_rect(g.size, l.crop);
                    Layer { opaque: true, ..l.layer(g, crop, l.dest(crop)) }
                })
            }
            Content::Web(key) => webs.iter().find(|(k, _)| k == key).and_then(|(_, f)| f.as_ref()).map(|t| {
                let crop = crop_rect(t.size, l.crop);
                l.layer(t, crop, l.dest(crop))
            }),
            Content::Fixed(t, dest) => Some(l.layer(t, crop_rect(t.size, l.crop), *dest)),
            Content::Nested(sub, t) => (sub != scene).then(|| {
                let crop = crop_rect(t.size, l.crop);
                l.layer(t, crop, l.dest(crop))
            }),
        }.map(|x| (l.index, x)))
        .collect()
}

/// Escalado + NV12 + H.264 con unos ajustes concretos.
struct Enc {
    size: (u32, u32),
    fps: u32,
    kbps: u32,
    conv: Nv12Converter,
    ring: Vec<ID3D11Texture2D>,
    enc: H264Encoder,
    frames: u64,
    /// SPS y PPS del codificador (Annex B): un destino que empieza a mitad los necesita antes de su primer clave.
    header: Vec<u8>,
}

impl Enc {
    fn new(device: &ID3D11Device, size: (u32, u32), fps: u32, kbps: u32) -> Result<Self, Box<dyn std::error::Error>> {
        let (w, h) = size;
        Ok(Self {
            size,
            fps,
            kbps,
            // el procesador de vídeo escala del tamaño del lienzo al de salida en la misma pasada
            conv: Nv12Converter::new(device, w, h)?,
            ring: (0..RING).map(|_| create_nv12(device, w, h)).collect::<Result<_, _>>()?,
            enc: H264Encoder::new(device, w, h, fps, kbps)
                .map_err(|e| format!("no se pudo crear el codificador {w}x{h} {fps} FPS {kbps} kbps ({}): la GPU admite pocos a la vez; iguala los ajustes de algunos destinos", e.message()))?,
            frames: 0,
            header: Vec::new(),
        })
    }
}

/// Tamaño de salida con la altura `h`, manteniendo la proporción del lienzo (anchura par).
fn scaled(canvas: (u32, u32), h: u32) -> (u32, u32) {
    let w = (canvas.0 as u64 * h as u64 / canvas.1 as u64) as u32;
    (w + w % 2, h)
}

impl Lane {
    fn new(
        device: &ID3D11Device,
        c: &msa_core::Canvas,
        scenes: &[msa_core::Scene],
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let (label, w, h) = (c.id.clone(), c.width, c.height);
        // todas las escenas se preparan al arrancar: cambiar de escena en directo es instantáneo
        // shortcut: las imágenes de todas las escenas ocupan memoria de vídeo a la vez; cargar bajo demanda si pesa
        let scenes = scenes
            .iter()
            .map(|sc| {
                let layers = sc.layers.get(&c.id).map_or(&[][..], |v| v);
                Ok((sc.id.clone(), prepare_layers(device, &label, (w, h), layers)?))
            })
            .collect::<Result<_, Box<dyn std::error::Error>>>()?;
        Ok(Self {
            canvas: Texture::new(device, w, h)?,
            background: parse_color(&c.background)?,
            scenes,
            encs: Vec::new(),
            fade: None,
            drawn: Vec::new(),
            studio: None,
            studio_drawn: Vec::new(),
            label,
        })
    }
}

/// Reparte un paquete del codificador `enc` del lienzo `lane` a sus destinos; guarda el SPS/PPS para los que
/// empiecen más tarde.
fn fan_out(p: &Packet, (lane, enc): (usize, usize), header: &mut Vec<u8>, dests: &mut [Dest]) {
    if header.is_empty() {
        for nal in output::flv::nal_units(p.data) {
            if matches!(output::flv::nal_type(nal), output::flv::NAL_SPS | output::flv::NAL_PPS) {
                header.extend_from_slice(&[0, 0, 0, 1]);
                header.extend_from_slice(nal);
            }
        }
    }
    for d in dests.iter_mut().filter(|d| d.lane == lane && d.enc == enc) {
        d.video(p, header);
    }
}

/// Un destino: la imagen de un lienzo, su propia mezcla de audio (MIX-16) y su hilo de envío.
struct Dest {
    id: String,
    lane: usize,
    /// Su codificador dentro del lienzo.
    enc: usize,
    url: String,
    shown: String,
    out: Option<Output>,
    /// Sus salidas del mezclador: la primera es su mezcla; en una grabación sigue una por fuente (MIX-15).
    outs: std::ops::Range<usize>,
    /// Nombre de cada pista de audio.
    track_names: Vec<String>,
    aacs: Vec<AacEncoder>,
    /// Instante (ms de emisión) en que arrancó: sus marcas de tiempo empiezan en 0 ahí.
    start_ms: u64,
    audio_frames: Vec<u64>,
    got_key: bool,
    audio_peak: u16,
    minute_bytes: u64,
    /// Contadores de las salidas ya paradas (un destino puede pararse y volver a iniciarse).
    done: Stats,
    /// El usuario lo quiere emitiendo: si cae se reintenta solo (MUL-12).
    wanted: bool,
    /// > 0: Replay Buffer de estos segundos (en memoria hasta `guardar`).
    replay_secs: u32,
    saves: u32,
    /// > 0: se emite con este retraso.
    delay_secs: u32,
    /// kbps del último segundo, conexiones perdidas y desde cuándo está conectado.
    kbps_now: f64,
    last_bytes: u64,
    reconnects: u32,
    up_since: Option<Instant>,
    /// Reintentos seguidos sin llegar a conectar, y cuándo toca el siguiente.
    retries: u32,
    retry_at: Option<Instant>,
    /// Lienzo y perfil (kbps, altura, fps) con que se preparó: si cambian estando parado se rehace.
    made_with: (String, Option<u32>, Option<u32>, Option<u32>),
}

/// Las líneas de `estado`: motor, sistema y una por destino (en su orden).
fn status_lines(last_sec: &Second, late: u32, gpu: &Mutex<Option<stats::Gpu>>, dests: &[Dest], lanes: &[Lane]) -> Vec<String> {
    let mut out = Vec::new();
    let (ws, _) = memory_mb();
    let g = gpu.lock().unwrap().map_or("sin datos".into(), |g| format!("3D {:.0} %, codificador {:.0} %", g.render, g.encode));
    out.push(format!(
        "motor: {} FPS (juego {} FPS), {} tarde (total {late}), composición + codificación {:.1} ms de media, peor {:.1} ms",
        last_sec.ticks,
        last_sec.captured,
        last_sec.late,
        last_sec.busy.as_secs_f64() * 1000.0 / last_sec.ticks.max(1) as f64,
        last_sec.worst.as_secs_f64() * 1000.0
    ));
    out.push(format!("sistema: GPU (todo el equipo) {g} | CPU de la app {:.1} % de un núcleo | RAM {ws:.0} MB", last_sec.cpu));
    for d in dests {
        let e = &lanes[d.lane].encs[d.enc];
        let s = d.stats();
        let up = d.up_since.map_or(String::new(), |t| {
            let secs = t.elapsed().as_secs();
            format!(" {}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
        });
        let mut line = format!("{} ({} {}x{} {} FPS) → {}: {}{up}", d.id, lanes[d.lane].label, e.size.0, e.size.1, e.fps, d.shown, d.state());
        if d.out.is_some() && d.replay_secs == 0 {
            line += &format!(", {:.0} kbps, {} descartados", d.kbps_now, s.dropped);
        }
        if d.reconnects > 0 {
            line += &format!(", {} reconexiones", d.reconnects);
        }
        if d.records()
            && let Some(free) = stats::disk_free(&d.shown)
        {
            line += &format!(", disco libre {:.0} GB", free as f64 / (1u64 << 30) as f64);
            if d.kbps_now > 0.0 {
                line += &format!(" (~{:.0} min)", d.minutes_left(free));
            }
        }
        out.push(line);
    }
    out
}

/// Un segundo del reloj, para `estado` y los avisos.
#[derive(Default)]
struct Second {
    ticks: u32,
    late: u32,
    busy: Duration,
    worst: Duration,
    /// CPU de la app en % de un núcleo.
    cpu: f64,
    /// Fotogramas nuevos del juego (WGC solo entrega cuando la imagen cambia, como mucho uno por refresco del monitor).
    captured: u32,
}

/// Espera antes del reintento n: 2, 4, 8, 16 y luego 30 s.
fn backoff(retries: u32) -> Duration {
    Duration::from_secs((2u64 << retries.min(4)).min(30))
}

impl Dest {
    fn new(id: String, lane: usize, url: String, outs: std::ops::Range<usize>, track_names: Vec<String>) -> Self {
        let shown = if url.starts_with("rtmp") { mask_key(&url) } else { url.clone() };
        Self { id, lane, enc: 0, url, shown, out: None, outs, track_names, aacs: Vec::new(), start_ms: 0, audio_frames: Vec::new(), got_key: false, audio_peak: 0, minute_bytes: 0, done: Stats::default(), wanted: false, replay_secs: 0, saves: 0, delay_secs: 0, kbps_now: 0.0, last_bytes: 0, reconnects: 0, up_since: None, retries: 0, retry_at: None, made_with: Default::default() }
    }

    fn start(&mut self, lane: &Lane, now_ms: u64) -> Result<(), String> {
        if self.out.is_some() {
            return Err(format!("{} ya está emitiendo", self.id));
        }
        let mut url = resolve_dest(self.url.clone())?;
        // el replay pone la fecha al guardar: puede guardar muchos archivos en una sesión
        if let Some((stem, ext)) = url.rsplit_once('.').filter(|_| self.replay_secs == 0 && msa_core::is_recording(&url)) {
            // cada grabación en su archivo: nunca se pisa una anterior
            url = format!("{stem}-{}.{ext}", diag::timestamp().replace([':', ' '], "-"));
            if let Some(dir) = Path::new(&url).parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir).map_err(|e| format!("no se pudo crear {}: {e}", dir.display()))?;
            }
            self.shown = url.clone();
        }
        let aacs = self.track_names.iter().map(|_| AacEncoder::new(RATE, CHANNELS as u32, AUDIO_KBPS)).collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
        let tracks = aacs.iter().zip(&self.track_names).map(|(a, name)| output::AudioTrack { name: name.clone(), config: a.config().to_vec(), rate: RATE, channels: CHANNELS as u32 }).collect();
        let e = &lane.encs[self.enc];
        let meta = Meta { width: e.size.0, height: e.size.1, fps: e.fps, kbps: e.kbps, audio_rate: RATE, audio_kbps: AUDIO_KBPS, replay_secs: self.replay_secs, delay_secs: self.delay_secs };
        self.out = Some(Output::start(url, self.id.clone(), self.shown.clone(), meta, tracks));
        self.audio_frames = vec![0; aacs.len()];
        (self.aacs, self.start_ms, self.got_key) = (aacs, now_ms, false);
        Ok(())
    }

    fn stop(&mut self, wait: Duration) {
        if let Some(o) = self.out.take() {
            let s = o.stop(wait);
            let d = &mut self.done;
            (d.packets, d.keyframes, d.bytes, d.video_bytes) = (d.packets + s.packets, d.keyframes + s.keyframes, d.bytes + s.bytes, d.video_bytes + s.video_bytes);
            (d.audio_frames, d.dropped) = (d.audio_frames + s.audio_frames, d.dropped + s.dropped);
            d.err = s.err; // solo el de la última conexión: uno que se recuperó no sale como fallido
        }
        self.aacs.clear();
    }

    fn stats(&self) -> Stats {
        let mut s = self.done.clone();
        if let Some(o) = &self.out {
            let c = o.stats.lock().unwrap();
            (s.packets, s.keyframes, s.bytes, s.video_bytes) = (s.packets + c.packets, s.keyframes + c.keyframes, s.bytes + c.bytes, s.video_bytes + c.video_bytes);
            (s.audio_frames, s.dropped, s.connected) = (s.audio_frames + c.audio_frames, s.dropped + c.dropped, c.connected);
            s.err = c.err.clone().or(s.err);
        }
        s
    }

    fn state(&self) -> String {
        match &self.out {
            None => "parado".into(),
            Some(o) if o.failed() && self.retry_at.is_some() => format!("caído, reintento {} en {} s", self.retries + 1, self.retry_at.unwrap().saturating_duration_since(Instant::now()).as_secs()),
            Some(o) if o.failed() => "caído".into(),
            Some(o) if o.stats.lock().unwrap().connected && self.replay_secs > 0 => format!("últimos {} s en memoria", self.replay_secs),
            Some(o) if o.stats.lock().unwrap().connected && self.records() => "grabando".into(),
            Some(o) if o.stats.lock().unwrap().connected => if self.delay_secs > 0 { format!("emitiendo con {} s de delay", self.delay_secs) } else { "emitiendo".into() },
            Some(_) if self.delay_secs > 0 => format!("en delay: empieza {} s después de iniciarse", self.delay_secs),
            Some(_) => "conectando".into(),
        }
    }

    /// Una vez por segundo: kbps y tiempo conectado.
    fn second(&mut self) {
        let s = self.stats();
        // media móvil: el vídeo llega a golpes (un clave cada 2 s pesa mucho más)
        let now = s.bytes.saturating_sub(self.last_bytes) as f64 * 8.0 / 1000.0;
        self.kbps_now = if self.kbps_now == 0.0 { now } else { self.kbps_now * 0.7 + now * 0.3 };
        self.last_bytes = s.bytes;
        match (s.connected, self.up_since) {
            (true, None) => self.up_since = Some(Instant::now()),
            (false, Some(_)) => (self.up_since, self.kbps_now) = (None, 0.0),
            _ => {}
        }
    }

    /// Graba a disco (no el replay, que solo escribe al guardar).
    fn records(&self) -> bool {
        self.replay_secs == 0 && msa_core::is_recording(&self.url)
    }

    /// Minutos de grabación que caben en `free` bytes al ritmo actual.
    fn minutes_left(&self, free: u64) -> f64 {
        free as f64 * 8.0 / 1000.0 / self.kbps_now.max(1.0) / 60.0
    }

    /// Una vez por segundo: si cayó y se quiere emitiendo, programa o hace el reintento.
    fn watch(&mut self, lane: &Lane, now_ms: u64) {
        let Some(out) = &self.out else { return };
        if !out.failed() {
            if out.stats.lock().unwrap().connected {
                self.retries = 0;
            }
            return;
        }
        if !self.wanted {
            return;
        }
        match self.retry_at {
            None => {
                let wait = backoff(self.retries);
                // un solo aviso por caída, con el motivo (el hilo de envío no avisa por su cuenta)
                let why = out.stats.lock().unwrap().err.clone().unwrap_or_default();
                warn!("{}: caído ({why}); reintento en {} s", self.id, wait.as_secs());
                self.retry_at = Some(Instant::now() + wait);
            }
            Some(t) if Instant::now() >= t => {
                self.stop(Duration::ZERO);
                self.retry_at = None;
                self.retries += 1;
                self.reconnects += 1;
                match self.start(lane, now_ms) {
                    Ok(()) => info!("{}: reconectando (intento {})", self.id, self.retries),
                    Err(e) => warn!("{}: no se pudo reintentar: {e}", self.id),
                }
            }
            Some(_) => {}
        }
    }

    /// Un paquete de vídeo de su lienzo. Antes del primer clave no se manda nada (el receptor no podría decodificar).
    fn video(&mut self, p: &Packet, header: &[u8]) {
        let Some(out) = &mut self.out else { return };
        let pts_ms = (p.pts / 10_000) as u64;
        if pts_ms < self.start_ms || (!self.got_key && !p.keyframe) {
            return; // fotogramas codificados antes de iniciar este destino
        }
        let mut data = Vec::with_capacity(header.len() + p.data.len());
        if !self.got_key {
            data.extend_from_slice(header);
            self.got_key = true;
        }
        data.extend_from_slice(p.data);
        out.send(Msg::Video { data, ts_ms: (pts_ms - self.start_ms) as u32, key: p.keyframe });
    }

    /// `pcms`: todas las salidas del mezclador; usa las suyas.
    fn audio(&mut self, pcms: &[Vec<i16>]) -> windows::core::Result<()> {
        let Some(out) = &mut self.out else { return Ok(()) };
        if out.failed() {
            return Ok(()); // caído: no gastar CPU en su AAC hasta que se reinicie
        }
        let pcms = &pcms[self.outs.clone()];
        self.audio_peak = pcms[0].iter().map(|s| s.unsigned_abs()).fold(self.audio_peak, u16::max);
        for (track, ((aac, pcm), frames)) in self.aacs.iter_mut().zip(pcms).zip(&mut self.audio_frames).enumerate() {
            aac.encode(pcm, &mut |f| {
                let t = *frames * AAC_FRAME as u64 * 1000 / RATE as u64;
                *frames += 1;
                // los primeros ~40 ms no tienen imagen con la que ir: se descartan
                if let Some(ts) = t.checked_sub(AUDIO_LEAD_MS) {
                    out.send(Msg::Audio { track, data: f.to_vec(), ts_ms: ts as u32 });
                }
            })?;
        }
        Ok(())
    }
}

/// La clave de una fuente de captura: «juego» (la de la línea de comandos), «ventana osu!.exe» o «pantalla 0».
fn capture_key(v: &Visual) -> Option<String> {
    match v {
        Visual::Game => Some("juego".into()),
        Visual::Window { exe } => Some(format!("ventana {exe}")),
        Visual::Display { index } => Some(format!("pantalla {index}")),
        _ => None,
    }
}

/// Una captura en su propio hilo: solo guarda el fotograma nuevo (el reloj del motor compone y codifica).
/// Si la ventana no está abierta, la busca cada segundo y aparece sola al abrirse; si se cierra, deja de
/// dibujarse y vuelve a esperarla (GAM-12). Arrancar una captura tarda decenas de ms: aquí no frena el vídeo.
struct Capture {
    slot: Arc<FrameSlot>,
    stop: Arc<AtomicBool>,
    /// Fotogramas guardados hasta el último segundo (para «juego hasta N FPS»).
    counted: u32,
}

impl Capture {
    /// `spec`: «ventana <exe>», «monitor <exe>» (el monitor donde está esa ventana) o «pantalla <n>».
    fn start(device: &ID3D11Device, spec: String, fps: u32) -> Self {
        let (slot, stop) = (Arc::new(FrameSlot::new(device)), Arc::new(AtomicBool::new(false)));
        let (s, st) = (slot.clone(), stop.clone());
        thread::spawn(move || {
            let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
            let (kind, what) = spec.split_once(' ').unwrap_or((spec.as_str(), ""));
            let start = |target| {
                let g = s.clone();
                WindowCapture::start(s.device(), target, fps, move |tex, _| {
                    if let Err(e) = g.store(tex) {
                        warn!("error al copiar el fotograma: {e}");
                    }
                })
            };
            let (mut cap, mut hwnd, mut waiting, mut failed) = (None, None::<usize>, false, false);
            while !st.load(Ordering::Relaxed) {
                if let Some(h) = hwnd
                    && !unsafe { IsWindow(Some(HWND(h as *mut _))) }.as_bool()
                {
                    warn!("la ventana de {what} se cerró; espero a que vuelva");
                    (cap, hwnd) = (None, None);
                    s.clear();
                }
                if cap.is_none() {
                    let target = match kind {
                        "pantalla" => what.parse().ok().map(Target::Display),
                        _ => find_window_by_process(what).map(|h| {
                            hwnd = (kind == "ventana").then_some(h.0 as usize);
                            if kind == "monitor" { Target::MonitorOf(h) } else { Target::Window(h) }
                        }),
                    };
                    match target.map(start) {
                        Some(Ok(c)) => {
                            info!("Captura conectada: {spec}");
                            (cap, waiting, failed) = (Some(c), false, false);
                        }
                        Some(Err(e)) if !failed => {
                            warn!("no se pudo capturar {spec}: {e}; lo reintento cada segundo");
                            (hwnd, failed) = (None, true);
                        }
                        Some(Err(_)) => hwnd = None,
                        None if !waiting => {
                            info!("{spec}: no está abierta; aparecerá sola al abrirla");
                            waiting = true;
                        }
                        None => {}
                    }
                }
                for _ in 0..10 {
                    if st.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        });
        Self { slot, stop, counted: 0 }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Genera las texturas de las capas de un lienzo en una escena.
fn prepare_layers(
    device: &ID3D11Device,
    label: &str,
    (w, h): (u32, u32),
    layers_cfg: &[msa_core::Layer],
) -> Result<Vec<PreparedLayer>, Box<dyn std::error::Error>> {
    let mut layers = Vec::new();
    for (index, l) in layers_cfg.iter().enumerate().filter(|(_, l)| !l.hidden) {
        let area = l.rect.map_or(
            RECT {
                left: 0,
                top: 0,
                right: w as i32,
                bottom: h as i32,
            },
            |r| RECT {
                left: r.x,
                top: r.y,
                right: r.x + r.w,
                bottom: r.y + r.h,
            },
        );
        // una imagen que falta o una fuente rara no deben impedir emitir: se avisa y se salta la capa
        let content = match &l.source {
            Visual::Game | Visual::Window { .. } | Visual::Display { .. } => Ok(Content::Capture(capture_key(&l.source).unwrap())),
            Visual::Webcam { .. } => Ok(Content::Webcam),
            Visual::Web { url, width, height } => Ok(Content::Web(web_key(url, *width, *height))),
            Visual::Media { path, .. } => Ok(Content::Web(media_key(path))),
            Visual::Scene { scene } => Texture::new(device, w, h).map(|t| Content::Nested(scene.clone(), t)),
            Visual::Color { color } => {
                Texture::solid(device, parse_color(color)?).map(|t| Content::Fixed(t, area))
            }
            Visual::Image { path } => render::load_image(device, path).map(|t| {
                let dest = if l.stretch { area } else { fit_in(rect_size(crop_rect(t.size, l.crop)), area) };
                Content::Fixed(t, dest)
            }),
            Visual::Text {
                text,
                font,
                size,
                color,
                bold,
            } => render::render_text(device, text, font, *size, parse_color(color)?, *bold).map(
                |t| {
                    let dest = if l.stretch { area } else { center_in(rect_size(crop_rect(t.size, l.crop)), area) };
                    Content::Fixed(t, dest)
                },
            ),
        };
        match content {
            Ok(content) => layers.push(PreparedLayer {
                index,
                content,
                area,
                stretch: l.stretch,
                opacity: l.opacity,
                crop: l.crop,
                rotation: l.rotation,
                flip: l.flip,
                adjust: l.color.map_or(render::NO_ADJUST, |c| [c.brightness, c.contrast, c.saturation, c.gamma]),
                // el color ya se validó al cargar la configuración
                frame: l.frame.as_ref().and_then(|f| parse_color(&f.color).ok().map(|c| (f.radius, f.width, c))),
                key: l.key.as_ref().and_then(|k| parse_color(&k.color).ok().map(|c| ([c[0], c[1], c[2]], [k.similarity, k.smoothness, k.spill]))),
            }),
            Err(e) => warn!("lienzo {label}: capa omitida ({}): {e}", layer_name(&l.source)),
        }
    }
    Ok(layers)
}

impl PreparedLayer {
    /// Dónde se dibuja una fuente de tamaño variable: el recuadro exacto o encajada dentro sin deformarse.
    fn dest(&self, crop: RECT) -> RECT {
        if self.stretch { self.area } else { fit_in(rect_size(crop), self.area) }
    }

    fn layer<'a>(&self, source: &'a Texture, crop: RECT, dest: RECT) -> Layer<'a> {
        Layer { source, crop, dest, opacity: self.opacity, opaque: false, rotation: self.rotation, flip: self.flip, adjust: self.adjust, key: self.key, frame: self.frame }
    }
}

/// La parte de la fuente que queda tras el recorte; siempre deja al menos 1 píxel
/// (el juego puede cambiar de tamaño y quedar más pequeño que el recorte).
fn crop_rect((w, h): (u32, u32), crop: Option<Crop>) -> RECT {
    let c = crop.unwrap_or_default();
    let (w, h) = (w as i32, h as i32);
    let left = (c.left as i32).min(w - 1);
    let top = (c.top as i32).min(h - 1);
    RECT { left, top, right: (w - c.right as i32).max(left + 1), bottom: (h - c.bottom as i32).max(top + 1) }
}

fn rect_size(r: RECT) -> (u32, u32) {
    ((r.right - r.left) as u32, (r.bottom - r.top) as u32)
}

/// `size` encajado dentro de `area` sin deformarse, centrado.
fn fit_in(size: (u32, u32), area: RECT) -> RECT {
    let r = fit_rect(
        size,
        (
            (area.right - area.left) as u32,
            (area.bottom - area.top) as u32,
        ),
    );
    RECT {
        left: area.left + r.left,
        top: area.top + r.top,
        right: area.left + r.right,
        bottom: area.top + r.bottom,
    }
}

/// A su tamaño natural, centrado en `area`; si no cabe, se reduce como `fit_in`.
fn center_in(size: (u32, u32), area: RECT) -> RECT {
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    let (w, h) = (size.0 as i32, size.1 as i32);
    if w > aw || h > ah {
        return fit_in(size, area);
    }
    let (x, y) = (area.left + (aw - w) / 2, area.top + (ah - h) / 2);
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

/// `clave:NOMBRE` → la URL cifrada en secrets/; `env:NOMBRE` → la URL de .env.local; cualquier otra cosa tal cual.
/// Aviso si una URL de emisión no tiene la forma que pide su plataforma (MUL-18). Sin aviso si no se reconoce.
/// Nunca incluye la clave en el texto.
pub fn service_warning(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (app, key) = path.rsplit_once('/').unwrap_or(("", path));
    let host = host.to_lowercase();
    if key.trim().is_empty() {
        return Some("falta la clave al final de la dirección".into());
    }
    let (name, want) = if host.contains("youtube") {
        ("YouTube", "live2")
    } else if host.contains("twitch") || host.contains("contribute.live-video.net") {
        ("Twitch/Kick", "app")
    } else {
        return None;
    };
    (app != want).then(|| format!("{name} espera el servidor …/{want}/ y la clave después; revisa que copiaste el servidor entero"))
}

fn resolve_dest(dest: String) -> Result<String, String> {
    if let Some(name) = dest.strip_prefix("clave:") {
        return secret::load(name);
    }
    let Some(name) = dest.strip_prefix("env:") else {
        return Ok(dest);
    };
    let text = std::fs::read_to_string(".env.local")
        .map_err(|e| format!("no puedo leer .env.local en esta carpeta: {e}"))?;
    let url = env_value(&text, name).ok_or(format!("{name} no está en .env.local"))?;
    if url.contains("PEGA_AQUI") {
        return Err(format!(
            "{name} en .env.local todavía tiene la plantilla: pega tu clave"
        ));
    }
    Ok(url)
}

enum Command {
    Do(Action),
    /// `coleccion…`: se traduce a SetCollections con la configuración actual.
    Collection(String),
    /// `probar <destino>`: conecta y publica sin enviar vídeo, para comprobar servidor y clave (MUL-17).
    Test(String),
    /// Enciende o apaga la vista previa (EST-04): apagada no se copia nada a la CPU.
    Preview(bool),
    Dests,
    /// Para todo y sale (al cerrar la ventana).
    Quit,
    /// Silencia o quita el silencio, según cómo esté (para un solo atajo).
    ToggleMute(String),
    /// Estadísticas del motor, del sistema y de cada destino (STA).
    Status,
    /// Vuelca el Replay Buffer a un archivo.
    SaveReplay,
    Start(String),
    Stop(String),
    Undo,
    Redo,
    Snapshot,
    ListApps,
    Levels,
    /// Activa, quita o ajusta (ganancia) un filtro; se traduce a SetFilters con la cadena entera.
    Filter { source: String, name: String, value: String },
    /// Crear, duplicar, renombrar, mover o borrar escenas y añadir, mover o quitar capas: la línea entera,
    /// porque rutas y textos llevan espacios. Se traduce a SetScenes con la lista entera.
    Scenes(String),
    /// `video <escena> <lienzo> <nº> pausa|seguir|reiniciar|ir <s>`: mandos del vídeo que está sonando (no se deshacen).
    Media(String),
    /// `recargar <escena> <lienzo> <nº>`: vuelve a abrir una página, imagen o vídeo (no se deshace).
    Reload(String),
    /// `destino-perfil <destino> <perfil>`: necesita el lienzo del destino para calcular la altura.
    Profile(String, String),
    /// `atajo <combinación> <comando…>` o `atajo-quitar <combinación>`; se traduce a SetHotkeys.
    Hotkey(String),
    /// `chat twitch <canal>` o `chat-quitar twitch <canal>`; se traduce a SetChat.
    Chat(String),
    /// `auto <nombre> cuando <evento> haz <comando>; <comando>…`, `auto-quitar <nombre>`, `auto-activar <nombre> si|no`.
    Auto(String),
}

/// Comandos de consola → acciones. Es la primera entrada del bus; atajos e interfaz llegarán al mismo `History::apply`.
/// Bitrate de grabación de calidad alta: ~0,12 bits por píxel y fotograma (1080p60 ≈ 15 Mbps, 1080p180 ≈ 45 Mbps).
fn record_kbps((w, h): (u32, u32), fps: u32) -> u32 {
    ((w as u64 * h as u64 * fps as u64 * 12 / 100 / 1000) as u32).clamp(6000, 80_000)
}

/// Automatizaciones (MAC-01, MAC-09): crear o reemplazar, quitar y encender o apagar.
fn auto_action(cfg: &Config, line: &str) -> Result<Action, String> {
    const USE: &str = "uso: auto <nombre> cuando <evento> haz <comando>; <comando>… | auto-quitar <nombre> | auto-activar <nombre> si|no";
    let (cmd, rest) = line.split_once(' ').ok_or(USE)?;
    let (name, rest) = rest.trim().split_once(' ').map_or((rest.trim(), ""), |(n, r)| (n, r.trim()));
    let mut all = cfg.automations.clone();
    let find = |all: &[msa_core::Automation]| all.iter().position(|a| a.name == name).ok_or(format!("no hay automatización «{name}»"));
    match cmd {
        "auto-quitar" => {
            all.remove(find(&all)?);
        }
        "auto-activar" => {
            let i = find(&all)?;
            all[i].enabled = matches!(rest, "si" | "sí");
        }
        _ => {
            let (when, actions) = rest.strip_prefix("cuando ").and_then(|r| r.split_once(" haz ")).ok_or(USE)?;
            let actions: Vec<String> = actions.split(';').map(str::trim).filter(|a| !a.is_empty()).map(String::from).collect();
            for a in &actions {
                // «esperar <s>» lo hace el lanzador; lo demás tiene que ser un comando que exista
                match a.strip_prefix("esperar ") {
                    Some(s) => drop(s.trim().parse::<u32>().ok().filter(|s| (1..=3600).contains(s)).ok_or("uso: esperar <segundos, 1–3600>")?),
                    None if a.starts_with("auto") => return Err("una automatización no puede crear otras".into()),
                    None => drop(parse_command(a).map_err(|e| format!("«{a}»: {e}"))?),
                }
            }
            let new = msa_core::Automation { name: name.to_string(), enabled: true, when: msa_core::Trigger::parse(when)?, actions };
            new.validate()?;
            match all.iter().position(|a| a.name == name) {
                Some(i) => all[i] = new,
                None => all.push(new),
            }
        }
    }
    Ok(Action::SetAutomations { automations: all })
}

/// Dónde graba la grabación que se crea sola: junto a los datos en desarrollo; en Vídeos\Black Orbit Live instalada
/// (en %APPDATA% nadie la encontraría).
fn recordings_default() -> String {
    match env::var_os("USERPROFILE") {
        Some(home) if INSTALLED.load(std::sync::atomic::Ordering::Relaxed) => Path::new(&home).join("Videos").join(DATA_DIR).join("directo.mkv").to_string_lossy().into_owned(),
        _ => "grabaciones/directo.mkv".into(),
    }
}

/// `chat twitch <canal>` añade el chat y `chat-quitar twitch <canal>` lo quita. Vale pegar el enlace del canal.
fn chat_action(cfg: &Config, line: &str) -> Result<Action, String> {
    const USE: &str = "uso: chat twitch <canal> | chat-quitar twitch <canal>";
    let w: Vec<&str> = line.split_whitespace().collect();
    let (Some(cmd), Some(platform), Some(name)) = (w.first(), w.get(1), w.get(2)) else { return Err(USE.into()) };
    // «https://www.twitch.tv/Canal/» o «@Canal» → «canal»
    let channel = name.trim_end_matches('/').rsplit('/').next().unwrap_or(name).trim_start_matches(['@', '#']).to_lowercase();
    let c = msa_core::ChatChannel { platform: platform.to_lowercase(), channel };
    let mut chat = cfg.chat.clone();
    if *cmd == "chat-quitar" {
        let before = chat.len();
        chat.retain(|x| *x != c);
        if chat.len() == before {
            return Err(format!("no se lee el chat de {} {}", c.platform, c.channel));
        }
    } else {
        c.validate()?;
        if chat.contains(&c) {
            return Err(format!("el chat de {} {} ya está", c.platform, c.channel));
        }
        chat.push(c);
    }
    Ok(Action::SetChat { chat })
}

/// Perfiles de salida del modo simplificado (APA): eligen bitrate, altura y FPS sin saber de codificación.
const PROFILES: [&str; 5] = ["lienzo", "twitch", "youtube", "tiktok", "ligero"];

/// (kbps, altura, fps) del perfil para un lienzo de `canvas_h` de alto. «lienzo» = sin ajustes propios.
fn output_profile(name: &str, canvas_h: u32) -> Option<(Option<u32>, Option<u32>, Option<u32>)> {
    Some(match name {
        "lienzo" => (None, None, None),
        "twitch" => (Some(6000), None, Some(60)), // Twitch (y Kick y X) no pasan de 60 FPS aunque el lienzo vaya a 180
        "youtube" => (Some(9000), None, Some(60)),  // YouTube recomienda 9000–12000 para 1080p60
        "tiktok" => (Some(4000), None, Some(30)),   // TikTok LIVE va a 30 FPS
        "ligero" => (Some(3000), Some(canvas_h * 2 / 3 / 2 * 2), Some(30)), // 720p (o 720×1280 en vertical) para internet lento
        _ => return None,
    })
}

/// El perfil que conviene al destino según su plataforma (por el principio de su nombre: «youtube», «tiktok-2»…).
fn platform_profile(id: &str) -> &'static str {
    match id.split(['-', '_']).next().unwrap_or("") {
        "youtube" => "youtube",
        "tiktok" | "instagram" => "tiktok",
        "twitch" | "kick" | "x" => "twitch",
        _ => "lienzo",
    }
}

fn parse_command(line: &str) -> Result<Command, String> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let source = |i: usize| {
        words
            .get(i)
            .map(|s| s.to_string())
            .ok_or("falta el nombre de la fuente")
    };
    Ok(match words.first().copied() {
        Some("vista-previa") => Command::Preview(match words.get(1).copied() {
            Some("si" | "sí") => true,
            Some("no") => false,
            _ => return Err("uso: vista-previa si|no".into()),
        }),
        Some("vol") => {
            let pct: f32 = words
                .get(2)
                .and_then(|v| v.parse().ok())
                .ok_or("uso: vol <fuente> <0-200>")?;
            Command::Do(Action::SetVolume {
                source: source(1)?,
                volume: pct / 100.0,
            })
        }
        Some("mute") => Command::Do(Action::SetMuted {
            source: source(1)?,
            muted: true,
        }),
        Some("unmute") => Command::Do(Action::SetMuted {
            source: source(1)?,
            muted: false,
        }),
        Some("undo" | "deshacer") => Command::Undo,
        Some("redo" | "rehacer") => Command::Redo,
        Some("foto") => Command::Snapshot,
        Some("apps") => Command::ListApps,
        Some("niveles") => Command::Levels,
        Some("filtro") => Command::Filter {
            source: source(1)?,
            name: words.get(2).ok_or("uso: filtro <fuente> <ganancia|ruido|puerta|compresor|limitador> <si|no|dB>")?.to_string(),
            value: words.get(3).ok_or("falta si, no o los dB de la ganancia")?.to_string(),
        },
        Some("maestro") => Command::Do(Action::SetMasterVolume {
            volume: words.get(1).and_then(|v| v.parse::<f32>().ok()).ok_or("uso: maestro <0-200>")? / 100.0,
        }),
        Some("balance") => Command::Do(Action::SetBalance {
            source: source(1)?,
            balance: words.get(2).and_then(|v| v.parse::<f32>().ok()).ok_or("uso: balance <fuente> <-100 izquierda … 100 derecha>")? / 100.0,
        }),
        Some("destinos") => Command::Dests,
        // la clave no pasa por aquí (los comandos se registran en el log): la ventana la cifra y guarda antes
        Some("transicion" | "transición") => {
            const USE: &str = "uso: transicion <ms, 0 = corte> | transicion fundido|deslizar|barrido";
            let w = words.get(1).ok_or(USE)?;
            match TransitionKind::named(w) {
                Some(kind) => Command::Do(Action::SetTransitionKind { kind }),
                None => Command::Do(Action::SetTransition { ms: w.parse().map_err(|_| USE)? }),
            }
        }
        Some("fps") => Command::Do(Action::SetFps {
            fps: words.get(1).and_then(|v| v.parse().ok()).ok_or("uso: fps <1-240> (se aplica al reabrir la app)")?,
        }),
        Some("atajo" | "atajo-quitar") => Command::Hotkey(line.trim().to_string()),
        Some("chat" | "chat-quitar") => Command::Chat(line.trim().to_string()),
        Some("auto" | "auto-quitar" | "auto-activar") => Command::Auto(line.trim().to_string()),
        Some("video") => Command::Media(line.trim().to_string()),
        Some("recargar") => Command::Reload(line.trim().to_string()),
        Some("probar") => Command::Test(words.get(1).ok_or("uso: probar <destino>")?.to_string()),
        Some("delay") => Command::Do(Action::SetDestinationDelay {
            id: words.get(1).ok_or("uso: delay <destino> <segundos, 0 = sin delay>")?.to_string(),
            secs: words.get(2).and_then(|v| v.parse().ok()).ok_or("uso: delay <destino> <segundos, 0 = sin delay>")?,
        }),
        Some("destino-perfil") => {
            let (Some(id), Some(name)) = (words.get(1), words.get(2)) else { return Err(format!("uso: destino-perfil <destino> <{}>", PROFILES.join("|"))) };
            Command::Profile(id.to_string(), name.to_string())
        }
        Some("destino-nuevo") => {
            let (Some(id), Some(canvas)) = (words.get(1), words.get(2)) else { return Err("uso: destino-nuevo <nombre> <lienzo> (la clave se pone después en su ventana)".into()) };
            // apagado: con `enabled` empezaría a emitir solo al abrir la app; se emite con «Iniciar transmisión»
            // con el perfil de su plataforma: si no, codificaría a los FPS del lienzo (180), que ninguna acepta
            let (kbps, height, fps) = output_profile(platform_profile(id), 0).unwrap();
            let dest = msa_core::Destination { id: id.to_string(), canvas: canvas.to_string(), url: format!("clave:{id}"), enabled: false, replay_seconds: 0, delay_seconds: 0, kbps, height, fps };
            Command::Do(Action::AddDestination { dest, at: usize::MAX, muted_from: Vec::new() })
        }
        Some("destino-quitar") => Command::Do(Action::RemoveDestination { id: words.get(1).ok_or("uso: destino-quitar <destino>")?.to_string() }),
        Some("destino-clave") => {
            let id = words.get(1).ok_or("uso: destino-clave <destino> (después de guardar su clave en el panel Destinos)")?;
            Command::Do(Action::SetDestinationUrl { id: id.to_string(), url: format!("clave:{id}") })
        }
        Some(w) if w.starts_with("escena-") || w.starts_with("capa-") => Command::Scenes(line.trim().to_string()),
        Some(w) if w == "coleccion" || w.starts_with("coleccion-") => Command::Collection(line.trim().to_string()),
        Some("estado") => Command::Status,
        Some("salir") => Command::Quit,
        Some("silenciar") => Command::ToggleMute(source(1)?),
        Some("guardar") => Command::SaveReplay,
        Some(w @ ("iniciar" | "parar")) => {
            let id = words.get(1).ok_or(format!("uso: {w} <destino|todo>"))?.to_string();
            if w == "iniciar" { Command::Start(id) } else { Command::Stop(id) }
        }
        Some("ruta") => Command::Do(Action::SetRoute {
            source: source(1)?,
            target: words.get(2).ok_or("uso: ruta <fuente> <lienzo|destino> si|no")?.to_string(),
            heard: match words.get(3).copied() {
                Some("si" | "sí") => true,
                Some("no") => false,
                _ => return Err("uso: ruta <fuente> <lienzo|destino> si|no".into()),
            },
        }),
        Some("retraso") => Command::Do(Action::SetDelay {
            source: source(1)?,
            delay_ms: words.get(2).and_then(|v| v.parse().ok()).ok_or("uso: retraso <fuente> <ms 0-2000>")?,
        }),
        Some("mono") => Command::Do(Action::SetMono { source: source(1)?, mono: true }),
        Some("estereo" | "estéreo") => Command::Do(Action::SetMono { source: source(1)?, mono: false }),
        Some("escuchar") => Command::Do(Action::SetMonitor { source: source(1)?, monitor: true }),
        Some("noescuchar") => Command::Do(Action::SetMonitor { source: source(1)?, monitor: false }),
        Some("capa") => {
            const USE: &str = "uso: capa <escena> <lienzo> <nº> <x> <y> <ancho> <alto> | capa <escena> <lienzo> <nº> completa";
            let n = |i: usize| words.get(i).and_then(|v| v.parse::<i32>().ok()).ok_or(USE);
            let rect = if words.get(4) == Some(&"completa") { None } else { Some(msa_core::Rect { x: n(4)?, y: n(5)?, w: n(6)?, h: n(7)? }) };
            Command::Do(Action::SetLayerRect {
                scene: words.get(1).ok_or(USE)?.to_string(),
                canvas: words.get(2).ok_or(USE)?.to_string(),
                layer: words.get(3).and_then(|v| v.parse().ok()).ok_or(USE)?,
                // a mano se coloca exacta; «completa» vuelve a encajarla en el lienzo
                stretch: rect.is_some(),
                rect,
            })
        }
        Some(w @ ("recorte" | "rotar" | "bloquear" | "ocultar" | "opacidad" | "espejo" | "color-capa" | "croma" | "marco")) => {
            let usage = match w {
                "marco" => "uso: marco <escena> <lienzo> <nº> <radio px> <grosor px> <#RRGGBB[AA]> | marco <escena> <lienzo> <nº> no",
                "croma" => "uso: croma <escena> <lienzo> <nº> <#RRGGBB> <similitud %> <suavizado %> <quitar reflejo %> | croma <escena> <lienzo> <nº> no",
                "color-capa" => "uso: color-capa <escena> <lienzo> <nº> <brillo -100…100> <contraste %> <saturación %> <gamma %> | color-capa <escena> <lienzo> <nº> no",
                "opacidad" => "uso: opacidad <escena> <lienzo> <nº> <0-100>",
                "espejo" => "uso: espejo <escena> <lienzo> <nº> si|no",
                "recorte" => "uso: recorte <escena> <lienzo> <nº> <izq> <arriba> <der> <abajo>",
                "rotar" => "uso: rotar <escena> <lienzo> <nº> <grados>",
                "ocultar" => "uso: ocultar <escena> <lienzo> <nº> si|no",
                _ => "uso: bloquear <escena> <lienzo> <nº> si|no",
            };
            let (scene, canvas) = (words.get(1).ok_or(usage)?.to_string(), words.get(2).ok_or(usage)?.to_string());
            let layer = words.get(3).and_then(|v| v.parse().ok()).ok_or(usage)?;
            let num = |i: usize| words.get(i).and_then(|v| v.parse::<u32>().ok()).ok_or(usage);
            Command::Do(match w {
                "recorte" => Action::SetLayerCrop { scene, canvas, layer, crop: Some(Crop { left: num(4)?, top: num(5)?, right: num(6)?, bottom: num(7)? }) },
                "rotar" => Action::SetLayerRotation { scene, canvas, layer, rotation: words.get(4).and_then(|v| v.parse().ok()).ok_or(usage)? },
                "marco" => Action::SetLayerFrame {
                    scene,
                    canvas,
                    layer,
                    frame: match words.get(4).copied() {
                        Some("no") => None,
                        _ => {
                            let num = |i: usize| words.get(i).and_then(|v| v.parse::<f32>().ok()).ok_or(usage);
                            Some(msa_core::Frame { radius: num(4)?, width: num(5)?, color: words.get(6).ok_or(usage)?.to_string() })
                        }
                    },
                },
                "croma" => Action::SetLayerKey {
                    scene,
                    canvas,
                    layer,
                    key: match words.get(4).copied() {
                        Some("no") => None,
                        c => {
                            let pct = |i: usize| words.get(i).and_then(|v| v.parse::<f32>().ok()).map(|v| v / 100.0).ok_or(usage);
                            Some(msa_core::ChromaKey { color: c.ok_or(usage)?.to_string(), similarity: pct(5)?, smoothness: pct(6)?, spill: pct(7)? })
                        }
                    },
                },
                "color-capa" => Action::SetLayerColor {
                    scene,
                    canvas,
                    layer,
                    color: match words.get(4).copied() {
                        Some("no") => None,
                        _ => {
                            let pct = |i: usize| words.get(i).and_then(|v| v.parse::<f32>().ok()).map(|v| v / 100.0).ok_or(usage);
                            Some(msa_core::ColorAdjust { brightness: pct(4)?, contrast: pct(5)?, saturation: pct(6)?, gamma: pct(7)? })
                        }
                    },
                },
                "opacidad" => Action::SetLayerOpacity { scene, canvas, layer, opacity: words.get(4).and_then(|v| v.parse::<f32>().ok()).ok_or(usage)? / 100.0 },
                "espejo" => Action::SetLayerFlip {
                    scene,
                    canvas,
                    layer,
                    flip: match words.get(4).copied() {
                        Some("si" | "sí") => true,
                        Some("no") => false,
                        _ => return Err(usage.into()),
                    },
                },
                "ocultar" => Action::SetLayerHidden {
                    scene,
                    canvas,
                    layer,
                    hidden: match words.get(4).copied() {
                        Some("si" | "sí") => true,
                        Some("no") => false,
                        _ => return Err(usage.into()),
                    },
                },
                _ => Action::SetLayerLocked {
                    scene,
                    canvas,
                    layer,
                    locked: match words.get(4).copied() {
                        Some("si" | "sí") => true,
                        Some("no") => false,
                        _ => return Err(usage.into()),
                    },
                },
            })
        }
        Some("escena") => Command::Do(Action::SetScene {
            scene: words.get(1).ok_or("uso: escena <nombre>")?.to_string(),
        }),
        _ => return Err(format!("comando desconocido: «{}»", line.trim())),
    })
}

/// Abierta con doble clic, Windows crea una consola solo para la app: se cierra (el log sigue en logs/ y en
/// la ventana). Lanzada desde un terminal, la consola es de este y se deja.
fn hide_own_console() {
    use windows::Win32::{
        Foundation::HANDLE,
        System::Console::{FreeConsole, GetConsoleProcessList, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle},
    };
    let mut pids = [0u32; 2];
    if unsafe { GetConsoleProcessList(&mut pids) } == 1 {
        let _ = unsafe { FreeConsole() };
        // sin salida estándar, Rust descarta lo que se escriba en vez de usar un identificador ya cerrado
        for h in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let _ = unsafe { SetStdHandle(h, HANDLE::default()) };
        }
    }
}

/// Atajos registrados: (combinación, comando).
type Hotkeys = Arc<Mutex<Vec<(String, String)>>>;

/// Lee la consola en otro hilo para no bloquear el reloj de 60 FPS.
/// Registra los atajos globales en su propio hilo y los convierte en comandos (ATA-01).
/// RegisterHotKey es la API normal de Windows para atajos globales: nada se inyecta en el juego.
/// Devuelve el id del hilo (para avisarle con WM_APP) y la lista que registra al recibir el aviso.
fn spawn_hotkeys(tx: mpsc::Sender<String>, keys: Vec<(String, String)>) -> (u32, Hotkeys) {
    use windows::Win32::{
        System::Threading::GetCurrentThreadId,
        UI::{
            Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey},
            WindowsAndMessaging::{GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, WM_APP, WM_HOTKEY},
        },
    };
    let shared = Arc::new(Mutex::new(keys.clone()));
    let (id_tx, id_rx) = mpsc::channel();
    let list = shared.clone();
    thread::spawn(move || unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE); // crea la cola de mensajes antes de dar el id
        let _ = id_tx.send(GetCurrentThreadId());
        let register = |keys: &[(String, String)]| {
            // los atajos pertenecen a este hilo: sus avisos llegan a su cola de mensajes
            for (i, (combo, cmd)) in keys.iter().enumerate() {
                let Ok((mods, vk)) = msa_core::parse_hotkey(combo) else { continue }; // ya validado al cargar
                if let Err(e) = RegisterHotKey(None, i as i32 + 1, HOT_KEY_MODIFIERS(mods) | MOD_NOREPEAT, vk) {
                    warn!("no se pudo registrar {combo} (¿otra app lo usa?): {}; «{cmd}» queda solo como comando", e.message());
                }
            }
        };
        let mut keys = keys;
        register(&keys);
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_APP {
                for i in 0..keys.len() {
                    let _ = UnregisterHotKey(None, i as i32 + 1);
                }
                keys = list.lock().unwrap().clone();
                register(&keys);
                info!("Atajos activos: {}", if keys.is_empty() { "ninguno".into() } else { keys.iter().map(|(k, c)| format!("{k} → {c}")).collect::<Vec<_>>().join(", ") });
                continue;
            }
            if msg.message == WM_HOTKEY
                && let Some((_, cmd)) = keys.get(msg.wParam.0.wrapping_sub(1))
                && tx.send(cmd.clone()).is_err()
            {
                break;
            }
        }
    });
    (id_rx.recv().unwrap_or(0), shared)
}

/// Devuelve también un emisor para que otras fuentes de comandos (la tecla del replay) usen la misma cola.
fn spawn_console(tx: mpsc::Sender<String>) {
    thread::spawn(move || {
        for line in io::stdin().lines().map_while(Result::ok) {
            if !line.trim().is_empty() && tx.send(line).is_err() {
                break;
            }
        }
    });
}

fn channel(a: &AudioSource) -> Channel {
    Channel { gain: if a.muted { 0.0 } else { a.volume }, balance: a.balance, mono: a.mono, monitor: a.monitor, delay_ms: a.delay_ms }
}

/// La cadena de filtros de `source` con `name` añadido (al final, salvo la supresión de ruido, que va primero),
/// quitado (`no`) o, para la ganancia, con `value` dB.
fn filter_action(cfg: &Config, source: &str, name: &str, value: &str) -> Result<Action, String> {
    let current = &cfg.audio.iter().find(|a| a.id == source).ok_or(format!("no existe la fuente «{source}»"))?.filters;
    let mut filter = Filter::named(name)?;
    let on = match (value, &mut filter) {
        ("si" | "sí", _) => true,
        ("no", _) => false,
        (v, Filter::Gain { db }) => {
            *db = v.parse().map_err(|_| format!("ganancia no válida: {v} (dB, p. ej. 6 o -3)"))?;
            true
        }
        (v, _) => return Err(format!("usa si o no, no «{v}»")),
    };
    let mut filters: Vec<Filter> = current.iter().filter(|f| !f.same_kind(&filter)).cloned().collect();
    if on {
        // RNNoise funciona mejor con la señal sin tocar; el resto en el orden en que se piden
        if matches!(filter, Filter::NoiseSuppression) {
            filters.insert(0, filter);
        } else {
            filters.push(filter);
        }
    }
    Ok(Action::SetFilters { source: source.into(), filters })
}

/// Lleva al mezclador lo que diga la configuración (tras una acción o un deshacer).
/// Una salida del mezclador.
enum Route {
    /// La mezcla de un destino (id, lienzo): una fuente no se oye si se silenció en él o en su lienzo.
    Dest(String, String),
    /// Solo la fuente n (pista aparte de una grabación).
    Solo(usize),
}

/// La salida de un destino: su lienzo, su codificador (compartido con otro destino igual), su mezcla de audio y
/// su emisión o grabación. Al arrancar y al añadir uno con la app abierta.
#[allow(clippy::too_many_arguments)]
fn build_dest(device: &ID3D11Device, cfg: &Config, lanes: &mut Vec<Lane>, outputs: &mut Vec<Route>, ids: &[String], kbps: u32, max_fps: u32, dest: &msa_core::Destination) -> Result<Dest, Box<dyn std::error::Error>> {
    let msa_core::Destination { id, canvas, url, replay_seconds, delay_seconds, kbps: d_kbps, height, fps, .. } = dest;
    let lane = match lanes.iter().position(|l| &l.label == canvas) {
        Some(i) => i,
        None => {
            let c = cfg.canvases.iter().find(|c| &c.id == canvas).ok_or(format!("el destino {id} usa el lienzo «{canvas}», que no existe"))?;
            lanes.push(Lane::new(device, c, &cfg.scenes)?);
            lanes.len() - 1
        }
    };
    let l = &mut lanes[lane];
    let (size, fps) = (height.map_or(l.canvas.size, |h| scaled(l.canvas.size, h)), fps.map_or(max_fps, |f| f.min(max_fps)));
    // una grabación sin bitrate propio va a calidad alta: no sale por internet, solo ocupa disco
    let kbps = d_kbps.unwrap_or(if msa_core::is_recording(url) { record_kbps(size, fps).max(kbps) } else { kbps });
    let want = (size, fps, kbps);
    let enc = match l.encs.iter().position(|e| (e.size, e.fps, e.kbps) == want) {
        Some(i) => i,
        None => {
            l.encs.push(Enc::new(device, want.0, want.1, want.2)?);
            l.encs.len() - 1
        }
    };
    // cada destino lleva su propia mezcla (MIX-16) y por tanto su propio AAC (~1 % de un núcleo cada uno);
    // una grabación lleva además una pista por fuente para editar luego (MIX-15)
    let first = outputs.len();
    outputs.push(Route::Dest(id.clone(), canvas.clone()));
    let mut names = vec!["Mezcla".to_string()];
    if msa_core::is_recording(url) {
        for (i, sid) in ids.iter().enumerate() {
            outputs.push(Route::Solo(i));
            names.push(sid.clone());
        }
    }
    let mut d = Dest::new(id.clone(), lane, url.clone(), first..outputs.len(), names);
    (d.enc, d.made_with) = (enc, (canvas.clone(), *d_kbps, *height, dest.fps));
    (d.replay_secs, d.delay_secs) = (*replay_seconds, *delay_seconds);
    Ok(d)
}

/// Pone los destinos al día con la configuración sin reabrir la app: crea los nuevos (Destinos › Conectar),
/// quita los borrados y rehace los parados cuyo perfil o lienzo cambió. Uno que emite sigue como está.
#[allow(clippy::too_many_arguments)]
fn sync_dests(device: &ID3D11Device, cfg: &Config, lanes: &mut Vec<Lane>, outputs: &mut Vec<Route>, ids: &[String], kbps: u32, max_fps: u32, dests: &mut Vec<Dest>) {
    // shortcut: las salidas del mezclador de un destino quitado o rehecho se quedan (se mezclan sin usarse, ~1 % de un núcleo cada una); compactarlas si se acumulan muchas
    dests.retain_mut(|d| {
        let keep = cfg.destinations.iter().any(|c| c.id == d.id);
        if !keep {
            d.stop(Duration::ZERO);
            info!("  {}: quitado", d.id);
        }
        keep
    });
    for c in &cfg.destinations {
        let made = (c.canvas.clone(), c.kbps, c.height, c.fps);
        let at = dests.iter().position(|d| d.id == c.id);
        if at.is_some_and(|i| dests[i].out.is_some() || dests[i].made_with == made) {
            continue;
        }
        match build_dest(device, cfg, lanes, outputs, ids, kbps, max_fps, c) {
            Ok(d) => {
                let e = &lanes[d.lane].encs[d.enc];
                info!("  {}: listo para emitir ({}, {}x{} {} FPS {} kbps)", d.id, c.canvas, e.size.0, e.size.1, e.fps, e.kbps);
                match at {
                    Some(i) => dests[i] = d,
                    None => dests.push(d),
                }
            }
            Err(e) => warn!("{}: no se pudo preparar: {e}", c.id),
        }
    }
}

fn apply_mixer(mixer: &mut Mixer, cfg: &Config, ids: &[String], outputs: &[Route]) {
    for (i, id) in ids.iter().enumerate() {
        if let Some(a) = cfg.audio.iter().find(|a| &a.id == id) {
            mixer.set(i, channel(a));
            // shortcut: reenvía la cadena en cada cambio (reinicia su estado, p. ej. 10 ms de RNNoise); comparar si molesta
            mixer.set_filters(i, a.filters.clone());
        }
    }
    mixer.master = cfg.master_volume;
    // una fuente que falta en la configuración (no debería pasar) se oye en todas partes
    mixer.set_routes(
        outputs
            .iter()
            .map(|o| match o {
                Route::Dest(d, c) => ids.iter().map(|id| cfg.audio.iter().find(|a| &a.id == id).is_none_or(|a| !a.muted_on.contains(d) && !a.muted_on.contains(c))).collect(),
                Route::Solo(n) => (0..ids.len()).map(|i| i == *n).collect(),
            })
            .collect(),
    );
}

fn filter_label(f: &Filter) -> String {
    match f {
        Filter::Gain { db } => format!("ganancia {db:+} dB"),
        Filter::NoiseSuppression => "ruido".into(),
        Filter::NoiseGate { .. } => "puerta".into(),
        Filter::Compressor { .. } => "compresor".into(),
        Filter::Limiter { .. } => "limitador".into(),
    }
}

/// Medidor de texto de -60 a 0 dBFS: `[########------]  -18.3 dB`.
fn meter(level: f32) -> String {
    let db = dbfs(level);
    let filled = (((db + 60.0) / 60.0).clamp(0.0, 1.0) * 20.0).round() as usize;
    format!("[{}{}] {:>6.1} dB{}", "#".repeat(filled), "-".repeat(20 - filled), db, if level >= 1.0 { " ¡SATURA!" } else { "" })
}

fn dbfs(peak: f32) -> f32 {
    20.0 * peak.max(1e-6).log10()
}

/// Valor de `name` en un archivo de líneas `NOMBRE=valor` (se ignoran comentarios y espacios alrededor).
fn env_value(text: &str, name: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .find_map(|l| {
            l.split_once('=')
                .filter(|(k, _)| k.trim() == name)
                .map(|(_, v)| v.trim().to_owned())
        })
        .filter(|v| !v.is_empty())
}


/// La clave de emisión nunca se muestra entera (SEG-02).
fn mask_key(url: &str) -> String {
    match url.rsplit_once('/') {
        Some((base, key)) if key.len() > 4 => format!("{base}/{}…", &key[..4]),
        Some((base, _)) => format!("{base}/…"),
        None => url.into(),
    }
}

fn process_cpu_100ns() -> u64 {
    let ft = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
    let (mut c, mut e, mut k, mut u) = Default::default();
    let _ = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
    ft(k) + ft(u)
}

fn memory_mb() -> (f64, f64) {
    let mut pmc = PROCESS_MEMORY_COUNTERS::default();
    let _ = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut pmc,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
    };
    let mb = |b: usize| b as f64 / 1024.0 / 1024.0;
    (mb(pmc.WorkingSetSize), mb(pmc.PagefileUsage))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_scene_collections() {
        let mut cfg = msa_core::Config::sample();
        let run = |cfg: &mut msa_core::Config, line: &str| collection_action(cfg, line).and_then(|a| a.apply(cfg));
        run(&mut cfg, "coleccion-nueva charla").unwrap();
        scenes_action(&cfg, "escena-nueva hablando").and_then(|a| a.apply(&mut cfg)).unwrap();
        assert_eq!((cfg.collection.as_str(), cfg.scenes.len()), ("charla", 3));
        run(&mut cfg, "coleccion principal").unwrap();
        assert_eq!((cfg.collection.as_str(), cfg.scenes.len()), ("principal", 2)); // la escena nueva era de «charla»
        let undo = run(&mut cfg, "coleccion charla").unwrap();
        assert_eq!(cfg.scenes.len(), 3);
        undo.apply(&mut cfg).unwrap();
        assert_eq!(cfg.collection, "principal");
        assert!(run(&mut cfg, "coleccion-borrar principal").is_err());
        assert!(run(&mut cfg, "coleccion-nueva charla").is_err());
        assert!(run(&mut cfg, "coleccion nada").is_err());
        run(&mut cfg, "coleccion-renombrar osu").unwrap();
        run(&mut cfg, "coleccion-borrar charla").unwrap();
        assert_eq!((cfg.collection.as_str(), cfg.collections.len()), ("osu", 0));
    }

    #[test]
    fn edits_automations_by_command() {
        let mut cfg = Config::sample();
        let apply = |cfg: &mut Config, line: &str| auto_action(cfg, line).and_then(|a| History::default().apply(cfg, &a));
        apply(&mut cfg, "auto osu cuando abre osu!.exe haz escena jugando; esperar 2; mute mic").unwrap();
        let a = &cfg.automations[0];
        assert_eq!((a.when.text().as_str(), a.actions.len(), a.enabled), ("abre osu!.exe", 3, true));
        // mismo nombre: se reemplaza
        apply(&mut cfg, "auto osu cuando cierra osu!.exe haz escena pausa").unwrap();
        assert_eq!((cfg.automations.len(), cfg.automations[0].when.text().as_str()), (1, "cierra osu!.exe"));
        apply(&mut cfg, "auto-activar osu no").unwrap();
        assert!(!cfg.automations[0].enabled);
        assert!(apply(&mut cfg, "auto mal cuando cada 5 haz comando-que-no-existe").is_err());
        assert!(apply(&mut cfg, "auto mal cuando cada 5 haz esperar 0").is_err());
        assert!(apply(&mut cfg, "auto mal cuando cada 5 haz auto-quitar osu").is_err());
        apply(&mut cfg, "auto-quitar osu").unwrap();
        assert!(cfg.automations.is_empty());
    }

    #[test]
    fn adds_and_removes_chats_by_command() {
        let mut cfg = Config::sample();
        let a = chat_action(&cfg, "chat twitch https://www.twitch.tv/Mi_Canal/").unwrap();
        History::default().apply(&mut cfg, &a).unwrap();
        assert_eq!(cfg.chat, vec![msa_core::ChatChannel { platform: "twitch".into(), channel: "mi_canal".into() }]);
        assert!(chat_action(&cfg, "chat twitch @mi_canal").is_err(), "repetido");
        // nada que pueda colarse en la orden JOIN del chat
        assert!(chat_action(&cfg, "chat twitch canal;PRIVMSG").is_err());
        assert!(chat_action(&cfg, "chat kick canal").is_err(), "solo Twitch por ahora");
        let a = chat_action(&cfg, "chat-quitar twitch mi_canal").unwrap();
        History::default().apply(&mut cfg, &a).unwrap();
        assert!(cfg.chat.is_empty());
    }

    #[test]
    fn nests_scenes_and_controls_videos() {
        let mut cfg = msa_core::Config::sample();
        let run = |cfg: &mut msa_core::Config, line: &str| scenes_action(cfg, line).and_then(|a| a.apply(cfg)).map(drop);
        assert!(run(&mut cfg, "capa-nueva pausa horizontal escena pausa").is_err(), "no dentro de sí misma");
        assert!(run(&mut cfg, "capa-nueva pausa horizontal escena nadie").is_err());
        run(&mut cfg, "capa-nueva pausa horizontal escena jugando").unwrap();
        run(&mut cfg, "escena-renombrar jugando osu").unwrap();
        assert!(cfg.scene("pausa").unwrap().layers["horizontal"].iter().any(|l| l.source == Visual::Scene { scene: "osu".into() }), "sigue al renombrar");
        // vídeo: mandos por su capa y repetir con deshacer
        run(&mut cfg, "capa-nueva pausa horizontal video C:\\v\\intro.mp4").unwrap();
        let n = cfg.scene("pausa").unwrap().layers["horizontal"].len() - 1;
        assert_eq!(media_command(&cfg, &format!("video pausa horizontal {n} ir 12.5")), Ok((media_key("C:\\v\\intro.mp4"), MediaOp::Seek(12_500))));
        assert_eq!(media_command(&cfg, &format!("video pausa horizontal {n} pausa")).unwrap().1, MediaOp::Pause);
        assert!(media_command(&cfg, "video pausa horizontal 0 pausa").is_err(), "no es un vídeo");
        run(&mut cfg, &format!("capa-repetir pausa horizontal {n} no")).unwrap();
        // un destino nuevo nunca arranca solo al abrir la app
        let Ok(Command::Do(Action::AddDestination { dest, .. })) = parse_command("destino-nuevo kick horizontal") else { panic!() };
        assert!(!dest.enabled && dest.url == "clave:kick" && dest.fps == Some(60));
        let Ok(Command::Do(Action::AddDestination { dest, .. })) = parse_command("destino-nuevo tiktok-vertical vertical") else { panic!() };
        assert_eq!((dest.kbps, dest.fps), (Some(4000), Some(30)));
        assert!(matches!(cfg.scene("pausa").unwrap().layers["horizontal"][n].source, Visual::Media { repeat: false, .. }));
    }

    #[test]
    fn renames_and_changes_sources_keeping_their_place() {
        let mut cfg = msa_core::Config::sample();
        let run = |cfg: &mut msa_core::Config, line: &str| scenes_action(cfg, line).and_then(|a| a.apply(cfg)).map(drop);
        run(&mut cfg, "capa-nueva pausa horizontal web 800x600 http://127.0.0.1:24050/a").unwrap();
        let n = cfg.scene("pausa").unwrap().layers["horizontal"].len() - 1;
        let layer = |cfg: &msa_core::Config| cfg.scene("pausa").unwrap().layers["horizontal"][n].clone();
        assert_eq!(layer(&cfg).source, Visual::Web { url: "http://127.0.0.1:24050/a".into(), width: 800, height: 600 });
        run(&mut cfg, &format!("capa-nombre pausa horizontal {n} Overlay de osu!")).unwrap();
        run(&mut cfg, &format!("capa 'pausa' horizontal {n} 10 20 300 200").replace('\'', "")).ok();
        let rect = layer(&cfg).rect;
        // otro enlace: guarda nombre, sitio y tamaño de la página
        run(&mut cfg, &format!("capa-cambiar pausa horizontal {n} web http://127.0.0.1:24050/b")).unwrap();
        let l = layer(&cfg);
        assert_eq!((l.name.as_deref(), l.rect, &l.source), (Some("Overlay de osu!"), rect, &Visual::Web { url: "http://127.0.0.1:24050/b".into(), width: 800, height: 600 }));
        run(&mut cfg, &format!("capa-cambiar pausa horizontal {n} web 1920x1080 http://127.0.0.1:24050/b")).unwrap();
        assert!(matches!(layer(&cfg).source, Visual::Web { width: 1920, height: 1080, .. }));
        // el texto guarda su estilo
        run(&mut cfg, "capa-nueva pausa horizontal texto Hola").unwrap();
        run(&mut cfg, &format!("capa-texto pausa horizontal {} 90 #FF0000FF si Arial", n + 1)).unwrap();
        run(&mut cfg, &format!("capa-cambiar pausa horizontal {} texto Vuelvo enseguida", n + 1)).unwrap();
        let Visual::Text { text, size, bold, .. } = cfg.scene("pausa").unwrap().layers["horizontal"][n + 1].source.clone() else { panic!() };
        assert_eq!((text.as_str(), size, bold), ("Vuelvo enseguida", 90.0, true));
        // sin nombre vuelve a describirse por su contenido; nombres larguísimos no
        run(&mut cfg, &format!("capa-nombre pausa horizontal {n}")).unwrap();
        assert_eq!(layer(&cfg).name, None);
        assert!(run(&mut cfg, &format!("capa-nombre pausa horizontal {n} {}", "a".repeat(61))).is_err());
        assert!(run(&mut cfg, &format!("capa-cambiar pausa horizontal {n} pantalla 99")).is_err());
        assert!(matches!(parse_command("recargar pausa horizontal 0"), Ok(Command::Reload(_))));
    }

    #[test]
    fn edits_scenes_and_layers_by_command() {
        let mut cfg = msa_core::Config::sample();
        let run = |cfg: &mut msa_core::Config, line: &str| scenes_action(cfg, line).and_then(|a| a.apply(cfg)).map(drop);
        run(&mut cfg, "escena-nueva charla").unwrap();
        run(&mut cfg, "capa-nueva charla horizontal texto Vuelvo  en 5").unwrap();
        run(&mut cfg, "capa-nueva charla horizontal imagen C:/fondos/mi fondo.png").unwrap();
        run(&mut cfg, "capa-mover charla horizontal 1 abajo").unwrap();
        run(&mut cfg, "escena-renombrar jugando juego").unwrap();
        assert_eq!(output_profile("ligero", 1080), Some((Some(3000), Some(720), Some(30))));
        assert_eq!(output_profile("ligero", 1920), Some((Some(3000), Some(1280), Some(30))));
        assert_eq!(output_profile("nada", 1080), None);
        assert_eq!(service_warning("rtmp://live.twitch.tv/app/live_123"), None);
        assert_eq!(service_warning("rtmp://a.rtmp.youtube.com/live2/abcd-efgh"), None);
        assert_eq!(service_warning("rtmps://fa72.global-contribute.live-video.net:443/app/sk_x"), None);
        assert_eq!(service_warning("rtmp://127.0.0.1/live/a"), None);
        assert!(service_warning("rtmp://live.twitch.tv/live_123").is_some());
        assert!(service_warning("rtmp://a.rtmp.youtube.com/app/abcd").is_some());
        assert!(service_warning("rtmp://live.twitch.tv/app/").is_some());
        assert!(!service_warning("rtmp://a.rtmp.youtube.com/app/secreta").unwrap().contains("secreta"));
        run(&mut cfg, "capa-texto charla horizontal 1 90 #F6B3E5E0 si Segoe UI Black").unwrap();
        assert!(matches!(&cfg.scene("charla").unwrap().layers["horizontal"][1].source, Visual::Text { size, bold: true, font, .. } if *size == 90.0 && font == "Segoe UI Black"));
        assert!(run(&mut cfg, "capa-texto charla horizontal 1 90 rosa no Arial").is_err());
        assert!(run(&mut cfg, "capa-texto charla horizontal 0 90 #FFFFFF no Arial").is_err());
        assert!(run(&mut cfg, "escena-nueva charla").is_err());
        assert!(run(&mut cfg, "capa-quitar charla horizontal 7").is_err());
        assert!(run(&mut cfg, "capa-nueva charla nada juego").is_err());
        run(&mut cfg, "capa-nueva pausa horizontal pantalla 2").unwrap();
        // copiar y pegar en otra escena: la copia va arriba de todo y es igual a la original
        let n = cfg.scene("charla").unwrap().layers["horizontal"].len();
        run(&mut cfg, "capa-copiar pausa horizontal 0 charla").unwrap();
        assert_eq!(cfg.scene("charla").unwrap().layers["horizontal"][n], cfg.scene("pausa").unwrap().layers["horizontal"][0]);
        run(&mut cfg, "capa-copiar pausa horizontal 0 charla vertical").unwrap();
        assert!(run(&mut cfg, "capa-copiar pausa horizontal 99 charla").is_err());
        assert!(run(&mut cfg, "capa-copiar pausa horizontal 0 nadie").is_err());
        // cámara: sin capas de cámara no hay nada que cambiar; con ellas, cambian todas y las nuevas la heredan
        assert!(run(&mut cfg, "capa-camara auto").is_err());
        run(&mut cfg, "capa-nueva pausa horizontal webcam").unwrap();
        run(&mut cfg, "capa-camara 1920x1080@30 Trust USB Camera").unwrap();
        run(&mut cfg, "capa-nueva pausa vertical webcam").unwrap();
        let cams: Vec<_> = cfg.scenes.iter().flat_map(|s| s.layers.values().flatten()).filter(|l| matches!(l.source, Visual::Webcam { .. })).map(|l| l.source.clone()).collect();
        assert!(cams.len() >= 2 && cams.iter().all(|c| *c == Visual::Webcam { device: Some("Trust USB Camera".into()), mode: Some([1920, 1080, 30]) }));
        assert!(run(&mut cfg, "capa-camara 1920x1080").is_err());
        assert!(run(&mut cfg, "capa-camara 1x1@30").is_err());
        run(&mut cfg, "capa-camara auto").unwrap();
        for _ in 0..2 {
            let i = cfg.scenes.iter().find(|s| s.id == "pausa").unwrap().layers.iter().find_map(|(c, v)| v.iter().position(|l| matches!(l.source, Visual::Webcam { .. })).map(|i| (c.clone(), i)));
            let (c, i) = i.unwrap();
            run(&mut cfg, &format!("capa-quitar pausa {c} {i}")).unwrap();
        }
        run(&mut cfg, "capa-mover pausa horizontal 1 0").unwrap();
        run(&mut cfg, "capa-mover pausa horizontal 0 1").unwrap();
        run(&mut cfg, "capa-nueva pausa horizontal ventana Mi Juego.exe").unwrap();
        let added: Vec<_> = cfg.scene("pausa").unwrap().layers["horizontal"].iter().rev().take(2).map(|l| (layer_name(&l.source), capture_key(&l.source))).collect();
        assert_eq!(added, [("ventana Mi Juego.exe".into(), Some("ventana Mi Juego.exe".into())), ("pantalla 2".into(), Some("pantalla 1".into()))]);
        assert!(run(&mut cfg, "capa-nueva pausa horizontal pantalla 0").is_err());
        let ids: Vec<_> = cfg.scenes.iter().map(|s| s.id.as_str()).collect();
        assert_eq!((ids, cfg.active_scene.as_str()), (vec!["juego", "pausa", "charla"], "juego"));
        let names: Vec<_> = cfg.scene("charla").unwrap().layers["horizontal"].iter().map(|l| layer_name(&l.source)).collect();
        assert_eq!(names, ["imagen mi fondo.png", "texto «Vuelvo  en 5»", "texto «Vuelvo enseguida»"]);
        run(&mut cfg, "escena-borrar juego").unwrap();
        assert_eq!(cfg.active_scene, "pausa");
    }

    #[test]
    fn reads_env_values() {
        let t = "# comentario\nTWITCH_URL = rtmp://live.twitch.tv/app/abc=1\n\nKICK_URL=\n";
        assert_eq!(
            env_value(t, "TWITCH_URL").as_deref(),
            Some("rtmp://live.twitch.tv/app/abc=1")
        );
        assert_eq!(env_value(t, "KICK_URL"), None);
        assert_eq!(env_value(t, "YOUTUBE_URL"), None);
        assert_eq!(mask_key("rtmp://h/app/live_123456"), "rtmp://h/app/live…");
    }

    #[test]
    fn filter_command_builds_the_chain() {
        let mut cfg = Config::sample();
        let set = |cfg: &mut Config, name, value| {
            let a = filter_action(cfg, "mic", name, value).unwrap();
            a.apply(cfg).unwrap();
            cfg.audio[1].filters.iter().map(filter_label).collect::<Vec<_>>()
        };
        set(&mut cfg, "compresor", "si");
        assert_eq!(set(&mut cfg, "ruido", "si"), ["ruido", "compresor"], "la supresión de ruido va primero");
        assert_eq!(set(&mut cfg, "ganancia", "6"), ["ruido", "compresor", "ganancia +6 dB"]);
        assert_eq!(set(&mut cfg, "ganancia", "-3"), ["ruido", "compresor", "ganancia -3 dB"], "se reemplaza, no se duplica");
        assert_eq!(set(&mut cfg, "ruido", "no"), ["compresor", "ganancia -3 dB"]);
        assert!(filter_action(&cfg, "mic", "eco", "si").is_err());
        assert!(filter_action(&cfg, "mic", "ruido", "quizá").is_err());
    }

    #[test]
    fn scales_keeping_the_canvas_shape() {
        assert_eq!(scaled((1920, 1080), 720), (1280, 720));
        assert_eq!(scaled((1080, 1920), 1280), (720, 1280));
        assert_eq!(scaled((1920, 1080), 478), (850, 478)); // 849.8 → par
    }

    #[test]
    fn backoff_grows_and_caps() {
        let secs: Vec<u64> = (0..7).map(|r| backoff(r).as_secs()).collect();
        assert_eq!(secs, [2, 4, 8, 16, 30, 30, 30]);
    }

    #[test]
    fn crops_within_the_source() {
        let c = |l, t, r, b| Some(Crop { left: l, top: t, right: r, bottom: b });
        assert_eq!(rect_size(crop_rect((1920, 1080), c(100, 0, 100, 40))), (1720, 1040));
        assert_eq!(rect_size(crop_rect((1920, 1080), None)), (1920, 1080));
        // recorte mayor que la fuente (el juego encogió): queda 1 píxel, nunca un tamaño negativo
        assert_eq!(rect_size(crop_rect((100, 100), c(200, 0, 200, 0))), (1, 100));
    }

    #[test]
    fn places_layers() {
        let area = RECT {
            left: 0,
            top: 1500,
            right: 1080,
            bottom: 1900,
        };
        let r = center_in((200, 100), area);
        assert_eq!((r.left, r.top, r.right, r.bottom), (440, 1650, 640, 1750));
        // más ancho que el área: se reduce manteniendo la proporción
        let r = center_in((2160, 100), area);
        assert_eq!((r.left, r.right, r.bottom - r.top), (0, 1080, 50));
        let r = fit_in(
            (1920, 1080),
            RECT {
                left: 0,
                top: 0,
                right: 1080,
                bottom: 1920,
            },
        );
        assert_eq!((r.left, r.top, r.right, r.bottom), (0, 656, 1080, 1262));
    }

    #[test]
    fn recordings_get_high_quality_bitrate() {
        assert_eq!(super::record_kbps((1920, 1080), 60), 14929);
        assert_eq!(super::record_kbps((1920, 1080), 180), 44789);
        assert_eq!(super::record_kbps((1920, 1080), 240), 59719);
        assert_eq!(super::record_kbps((640, 360), 30), 6000, "nunca menos que una emisión");
    }

    #[test]
    fn parses_commands() {
        assert!(
            matches!(parse_command("vol mic 50"), Ok(Command::Do(Action::SetVolume { ref source, volume })) if source == "mic" && volume == 0.5)
        );
        assert!(matches!(
            parse_command(" mute escritorio "),
            Ok(Command::Do(Action::SetMuted { muted: true, .. }))
        ));
        assert!(matches!(parse_command("deshacer"), Ok(Command::Undo)));
        assert!(parse_command("vol mic").is_err());
        assert!(parse_command("mute").is_err());
        assert!(parse_command("saltar").is_err());
    }
}

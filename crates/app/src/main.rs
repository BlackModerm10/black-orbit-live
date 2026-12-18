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
mod crash;
mod dest;
mod diag;
mod remote;
mod secret;
mod stats;
mod ui;
mod update;
mod wizard;

use dest::{Meta, Msg, Output, Stats};
use audio::{CHANNELS, Channel, Device, Mixer, Monitor, RATE, Source};
use capture::{Target, WindowCapture, find_window_by_process};
use encode::{
    AAC_FRAME, AacEncoder, H264Encoder, Nv12Converter, Packet, VideoCodec, create_device, create_nv12, fit_rect,
};
use log::{error, info, warn};
use msa_core::{Action, AudioSource, Config, Crop, Filter, FilterSlot, History, SourceKind, Transition, TransitionKind, Visual, parse_color};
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
/// `reiniciar-motor`: el motor se para y vuelve a arrancar con la configuración nueva sin cerrar la ventana
/// (FPS, resolución de los lienzos, destinos y perfiles nuevos).
static RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Ventana abierta sin captura en la línea de comandos.
const NO_TARGET: &str = "-";
/// Fotogramas por segundo de la vista previa en la ventana (copiar a la CPU cuesta: no a los FPS del motor);
/// el perfil «Máximo rendimiento del juego» y la sobrecarga la bajan a 10.
pub const PREVIEW_FPS: u32 = 30;
const AUDIO_KBPS: u32 = 160;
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
        crash::mark_crash(Path::new(diag::LOG_DIR));
        log::logger().flush();
        default_hook(info);
    }));
    crash::install_dump_handler();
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
        // la vez anterior cayó: se abre sin fuentes por si alguna era la culpable (NEW-06)
        let logs = Path::new(diag::LOG_DIR);
        if crash::begin(logs) {
            crash::SAFE_MODE.store(true, Ordering::Relaxed);
            info!("Modo seguro: la app se cerró de forma inesperada la última vez y se abre sin fuentes (volcados en {}/)", diag::LOG_DIR);
        }
        thread::spawn(|| {
            thread::sleep(Duration::from_secs(20));
            crash::started_ok(Path::new(diag::LOG_DIR));
        });
        let shared = Arc::new(Mutex::new(ui::Shared::default()));
        let (engine_tx, engine_shared) = (tx.clone(), shared.clone());
        auto::spawn(shared.clone(), tx.clone());
        let engine = thread::spawn(move || {
            // un fallo inesperado del motor también se ve en la ventana, no solo un hilo muerto
            loop {
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(args.clone(), engine_tx.clone(), &rx, Some(engine_shared.clone())))) {
                    Ok(Err(e)) => error!("{e}"),
                    Err(p) => error!("el motor falló: {}", p.downcast_ref::<String>().map(String::as_str).or(p.downcast_ref::<&str>().copied()).unwrap_or("error interno")),
                    Ok(Ok(())) if RESTART.swap(false, std::sync::atomic::Ordering::Relaxed) => {
                        info!("Reiniciando el motor con la configuración nueva…");
                        continue;
                    }
                    Ok(Ok(())) => {}
                }
                break;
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
        crash::started_ok(logs);
        log::logger().flush();
        return;
    }
    if let Err(e) = run(args, tx, &rx, None) {
        error!("{e}");
        log::logger().flush();
        std::process::exit(1);
    }
}

fn run(args: Vec<String>, command_tx: mpsc::Sender<String>, commands: &mpsc::Receiver<String>, ui: Option<Arc<Mutex<ui::Shared>>>) -> Result<(), Box<dyn std::error::Error>> {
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
    if arg == "remux" {
        let path = args.next().ok_or("uso: blackorbit remux <archivo.mkv>")?;
        let (dst, secs) = remux_file(&path, |pct| info!("{pct} %"))?;
        info!("Listo: {dst} ({secs:.0} s de vídeo)");
        return Ok(());
    }
    let secs: u32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(30);
    let mut cfg = Config::load(Path::new(CONFIG_FILE))?;
    // FPS del motor (los de los lienzos): fijos hasta reiniciar el motor (`reiniciar-motor`), como los codificadores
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
        cfg.destinations.push(msa_core::Destination { id: "grabacion".into(), canvas, url: recordings_default(), enabled: false, replay_seconds: 0, delay_seconds: 0, kbps: None, height: None, fps: None, split_minutes: 0, split_mb: 0, ..Default::default() });
        cfg.save(Path::new(CONFIG_FILE))?;
    }
    // los destinos de la config se pueden añadir con la app abierta; los de la línea de comandos son fijos
    let hot_dests = cli.is_empty();
    let plan: Vec<msa_core::Destination> = if !cli.is_empty() || cfg.destinations.is_empty() {
        let cli = if cli.is_empty() { vec!["record.h264".to_string()] } else { cli };
        if cli.len() > cfg.canvases.len() {
            return Err(format!("hay {} destinos y solo {} lienzos en {CONFIG_FILE}", cli.len(), cfg.canvases.len()).into());
        }
        cli.into_iter().zip(&cfg.canvases).map(|(url, c)| msa_core::Destination { id: c.id.clone(), canvas: c.id.clone(), url, enabled: true, replay_seconds: 0, delay_seconds: 0, kbps: None, height: None, fps: None, split_minutes: 0, split_mb: 0, ..Default::default() }).collect()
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
        sources.push((started, channel(&cfg, a)));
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
    // una sola vez por proceso: al reiniciar el motor sigue leyendo la misma consola
    static CONSOLE: std::sync::Once = std::sync::Once::new();
    CONSOLE.call_once(|| spawn_console(command_tx.clone()));

    let (device, ctx) = create_device()?;
    // códecs que esta GPU codifica por hardware (para la ventana de cada destino)
    let codecs = encode::hardware_codecs(&device);
    // capturas de pantalla y de ventanas abiertas (clave → captura): una por fuente distinta que usa alguna escena
    let mut captures: std::collections::HashMap<String, Capture> = std::collections::HashMap::new();
    let comp = Compositor::new(&device)?;
    // cámaras y capturadoras (FUE-06): una por dispositivo distinto que use alguna escena (la luz de la cámara se
    // enciende solo entonces). Se abren y se cierran en marcha (cada medio segundo se mira qué piden las escenas): así
    // vale conectarla con la app abierta o añadir una capa; se abren en otro hilo porque tarda y el reloj no puede esperar
    let mut cams: std::collections::HashMap<String, Cam> = std::collections::HashMap::new();
    let (cam_tx, cam_rx) = mpsc::channel::<(String, Result<capture::Webcam, String>)>();
    // la cámara de las capas sin dispositivo (`Config::webcam_device`), si es otra que «la primera»
    let mut cam_alias: Option<String> = None;
    // textos con variables o leídos de archivo (FUE-24, FUE-16): se dibujan en otro hilo cuando cambian
    let (text_tx, text_rx) = spawn_texts(SendDevice(device.clone()));
    let mut texts: std::collections::HashMap<String, Texture> = std::collections::HashMap::new();
    // presentaciones de imágenes (FUE-11), abiertas mientras alguna escena las use
    let mut slides: std::collections::HashMap<String, Slides> = std::collections::HashMap::new();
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
    let hotkeys = spawn_hotkeys(command_tx.clone(), keys);
    // SEG-13: escena de la que se salió por perder la captura y segundos seguidos sin ella
    let (mut fallback_from, mut lost_secs) = (None::<String>, 0u32);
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
    let mut replay = Replay::Idle;
    let mut templates = msa_core::load_templates(Path::new(msa_core::TEMPLATES_FILE));
    let mut mix_peak = 0u16; // pico de la mezcla (tras el volumen) desde el último cambio
    info!(
        "Comandos: vol <fuente> <0-200>, mute <fuente>, unmute <fuente>, balance <fuente> <-100…100>, mono/estereo <fuente>, escuchar/noescuchar <fuente>, filtro <fuente> <ruido|puerta|compresor|limitador|expansor|ecualizador|polaridad|autoganancia|ducking> <si|no>, filtro <fuente> ganancia <dB>, filtro-activar/mover/ajustar, filtros-copiar <origen> <destino>, filtros-preset <fuente> <voz|diadema|condensador|ninguno>, fuente-ocultar/fuente-mover, volumen-escena <escena> <fuente> <0-200|quitar>, solo <fuente|no>, escuchar-sin-filtros <fuente> si|no, maestro <0-200>, retraso <fuente> <ms>, ruta <fuente> <lienzo|destino> si|no, niveles, estado, destinos, iniciar/parar <destino|todo>, guardar (replay), escena <nombre> [transición] [ms], escena-nueva/duplicar/renombrar/mover/borrar/transicion, capa-nueva/mover/quitar/colocar (sin argumentos dicen su uso), transicion <ms|tipo>, transicion-archivo/punto/suavizado/lienzo, transicion-ya, animar, contador <nombre> +1|-1|<n>, silenciar <fuente> (alterna), undo, redo, foto, apps"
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
    // un solo hilo de medida por proceso, también tras reiniciar el motor
    static GPU: std::sync::OnceLock<Arc<Mutex<Option<stats::Gpu>>>> = std::sync::OnceLock::new();
    let gpu = GPU.get_or_init(stats::spawn_gpu_monitor).clone();
    // el segundo en curso y el último completo, para `estado` y los avisos
    let (mut sec, mut last_sec) = (Second::default(), Second::default());
    let mut minute_captured = 0u32;
    let mut sec_cpu = (process_cpu_100ns(), Instant::now());
    let mut sys_times = stats::system_times();
    let (mut overload_warned, mut disk_warned) = (None::<Instant>, None::<Instant>);
    // segundos seguidos con ticks tardíos (MUL-15)
    let mut overload_secs = 0u32;
    // el último paro de las grabaciones por falta de disco: la ventana lo enseña hasta que se vuelva a grabar
    let mut disk_stopped: Option<String> = None;
    // vista previa reducida de cada lienzo, solo con ventana
    let mut previews: Vec<Preview> = match &ui {
        Some(_) => lanes.iter().map(|l| Preview::new(&device, l.canvas.size, 640)).collect::<Result<_, _>>()?,
        None => Vec::new(),
    };
    // transición en curso: escena de la que se sale, tick en que empezó y la transición de cada lienzo
    let (mut shown_scene, mut fade) = (cfg.active_scene.clone(), None::<(String, u32, Vec<Transition>)>);
    // `escena <nombre> <transición> [ms]` (TRA-08): la del próximo cambio, en vez de la configurada
    let mut next_transition: Option<Transition> = None;
    // vídeos de stinger (abiertos en pausa) e imágenes del luma por ruta; se abren en otro hilo al elegirlos
    let mut trans_files: std::collections::HashMap<String, TransFile> = std::collections::HashMap::new();
    let mut trans_pending: Vec<String> = Vec::new();
    let (trans_tx, trans_rx) = mpsc::channel::<(String, Result<TransFile, String>)>();
    // animaciones de capas en curso (DIN-16, DIN-17)
    let mut anims: Vec<Anim> = Vec::new();
    // modo estudio (ventana): escena en preparación y su vista previa reducida por lienzo
    let mut studio_scene: Option<String> = None;
    let mut studio_previews: Vec<Preview> = Vec::new();
    let mut prepared_scenes = cfg.scenes.clone();
    // Multiview (EST-07), solo con su ventana abierta: en cada tick de vista previa se dibuja una escena en `thumb_tex`
    // (por turnos) y se copia en pequeño; `thumb_asked` es la escena de la copia que está pendiente
    let (mut multiview, mut thumb_at, mut thumb_tex, mut thumb_prev) = (false, 0usize, None::<Texture>, None::<Preview>);
    let (mut thumb_drawn, mut thumb_asked) = (None::<String>, None::<String>);
    // modo gaming (GAM): con el juego delante, la vista previa se pausa y la ventana casi no se redibuja
    let mut gaming = false;
    let mut preview_on = true;
    // GAM-10: intervalos (ms) entre fotogramas del juego, por segundo, de los últimos 5 s; último aviso de tirones
    let mut pace_win: std::collections::VecDeque<Vec<f64>> = Default::default();
    let mut pace_warned = None::<Instant>;
    // GAM-14: recorte por sobrecarga (0 nada, 1 vista previa a 10 FPS, 2 apagada) y segundos seguidos con y sin ella
    let (mut degrade, mut over_secs, mut calm_secs) = (0u8, 0u32, 0u32);
    // STA-20: tardíos en la última muestra de 5 s y peor tick desde entonces
    let (mut sample_late, mut five_worst) = (0u32, Duration::ZERO);
    // GAM-09: «medir-impacto» en curso (fase, segundos en ella, FPS medios del juego por fase) y su resultado
    let mut impact: Option<(usize, u32, [f64; 3])> = None;
    let mut impact_msg: Option<String> = None;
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
        while let Ok((k, t)) = text_rx.try_recv() {
            texts.insert(k, t);
        }
        // el último fotograma de cada fuente que cambia (clave, textura, opacidad: solo la del fundido de una presentación)
        let mut frames: Vec<(&str, Option<Texture>, f32)> = captures.iter().map(|(k, c)| (k.as_str(), c.slot.latest(), 1.0)).collect();
        frames.extend(cams.iter().map(|(k, c)| (k.as_str(), c.slot.latest(), 1.0)));
        if let Some(c) = cam_alias.as_ref().and_then(|k| cams.get(k)) {
            frames.push((CAM_DEFAULT, c.slot.latest(), 1.0));
        }
        frames.extend(webs.iter().map(|(k, (_, s))| (k, s)).chain(medias.iter().map(|(k, (_, s))| (k, s))).map(|(k, slot)| (k.as_str(), slot.latest(), 1.0)));
        frames.extend(texts.iter().map(|(k, t)| (k.as_str(), Some(t.clone()), 1.0)));
        for (k, s) in &slides {
            let mut st = s.state.lock().unwrap();
            let t = if s.fade { (st.1.elapsed().as_secs_f32() / SLIDE_FADE).min(1.0) } else { 1.0 };
            if t >= 1.0 {
                st.2 = None; // acabado el fundido, la anterior sobra
            }
            frames.push((k.as_str(), st.0.clone(), t));
            frames.push((s.prev_key.as_str(), st.2.clone(), 1.0));
        }
        // cambio de escena: transición desde la que se veía (TRA-02), la de cada lienzo (escena > lienzo > general)
        if cfg.active_scene != shown_scene {
            let old = std::mem::replace(&mut shown_scene, cfg.active_scene.clone());
            let once = next_transition.take();
            let trs: Vec<Transition> = lanes.iter().map(|l| once.clone().map_or_else(|| cfg.transition(&shown_scene, &l.label), |t| cfg.with_general_file(t))).collect();
            for t in trs.iter().filter(|t| t.kind == TransitionKind::Stinger) {
                // desde el principio y sin el último fotograma de la vez anterior
                if let Some(TransFile::Video(m, slot)) = trans_files.get(&t.file) {
                    slot.clear();
                    m.control.seek(0);
                    m.control.paused.store(false, Ordering::Relaxed);
                }
            }
            fade = trs.iter().any(|t| !t.is_cut()).then_some((old, n, trs));
        }
        // avance (0..1) de la transición de cada lienzo; None = ya acabó o es un corte
        let fading: Vec<Option<(&str, f32, &Transition)>> = (0..lanes.len())
            .map(|li| {
                fade.as_ref().and_then(|(old, start, trs)| {
                    let tr = trs.get(li).filter(|t| !t.is_cut())?;
                    let t = (n - start) as f32 * 1000.0 / FPS as f32 / transition_ms(tr, &trans_files).max(1) as f32;
                    (t < 1.0).then_some((old.as_str(), t, tr))
                })
            })
            .collect();
        // una animación terminada se guarda con un comando (un paso de deshacer) y se sigue aplicando su final
        // hasta que la escena se vuelve a preparar con los valores nuevos: así no salta atrás
        anims.retain_mut(|a| {
            if a.sent.is_none() && a.progress(n) >= 1.0 {
                let (r, op, rot) = a.to;
                let _ = command_tx.send(format!("capa-colocar {} {} {} {} {} {} {} {} {}", a.scene, a.canvas, a.layer, r.x, r.y, r.w, r.h, op * 100.0, rot));
                a.sent = Some(n);
            }
            let ready = || {
                let prepared = lanes.iter().find(|l| l.label == a.canvas).and_then(|l| l.scenes.iter().find(|(id, _)| *id == a.scene)).and_then(|(_, ls)| ls.iter().find(|p| p.index == a.layer));
                prepared.is_none_or(|p| p.area == rect_of(a.to.0) && (p.opacity - a.to.1).abs() < 0.001 && (p.rotation - a.to.2).abs() < 0.01)
            };
            a.sent.is_none_or(|s| n - s < FPS * 10 && !ready())
        });
        // la prueba de impacto manda sobre la vista previa y la codificación; si no, el perfil y la sobrecarga
        let phase = impact.as_ref().map(|i| IMPACT_PHASES[i.0]);
        let preview_fps = if degrade >= 1 { 10 } else { cfg.video.profile.preview_fps() };
        let show_preview = phase.map_or(preview_on && !gaming && degrade < 2, |p| p.0);
        let preview_tick = ui.is_some() && n % (FPS / preview_fps).max(1) == 0 && show_preview;
        // un codificador quiere fotograma si algún destino suyo emite y le toca (180 → 60: uno de cada tres)
        let live: Vec<(usize, usize)> = dests.iter().filter(|d| d.out.is_some()).map(|d| (d.lane, d.enc)).collect();
        let forced = phase.is_some_and(|p| p.1);
        let wants = |li: usize, ei: usize, fps: u32| (live.contains(&(li, ei)) || (forced && (li, ei) == (0, 0))) && (n == 0 || n as u64 * fps as u64 / FPS as u64 != (n - 1) as u64 * fps as u64 / FPS as u64);
        for (li, lane) in lanes.iter_mut().enumerate() {
            // sin nadie que lo use en este tick no se compone: sin emitir, el lienzo iba a 180 FPS solo para la vista previa
            let encode: Vec<bool> = lane.encs.iter().enumerate().map(|(ei, e)| wants(li, ei, e.fps)).collect();
            let fading = fading.get(li).copied().flatten();
            if !encode.contains(&true) && !preview_tick && fading.is_none() {
                continue;
            }
            let (index, mut layers): (Vec<usize>, Vec<Layer>) = scene_layers(&comp, &lane.scenes, &shown_scene, &frames).into_iter().unzip();
            animate(&mut layers, &index, &anims, &lane.scenes, &shown_scene, &lane.label, n);
            lane.drawn = index.iter().copied().zip(layers.iter().map(|l| l.dest)).collect();
            match fading {
                None => comp.draw(&lane.canvas, lane.background, &layers)?,
                Some((old, t, tr)) if tr.kind == TransitionKind::Move => {
                    // TRA-09: se compone directamente, sin las dos escenas por separado
                    let (oi, olds): (Vec<usize>, Vec<Layer>) = scene_layers(&comp, &lane.scenes, old, &frames).into_iter().unzip();
                    let source = |sc: &str, i: usize| cfg.scenes.iter().find(|s| s.id == sc).and_then(|s| s.layers.get(&lane.label)?.get(i)).map(|l| &l.source);
                    let pairs = pair_layers(&oi.iter().map(|i| source(old, *i)).collect::<Vec<_>>(), &index.iter().map(|i| source(&shown_scene, *i)).collect::<Vec<_>>());
                    comp.draw(&lane.canvas, lane.background, &move_mix(&olds, &layers, &pairs, t))?;
                }
                Some((old, t, tr)) => {
                    // las dos escenas enteras (fondo incluido) y la nueva encima con opacidad t
                    let (w, h) = lane.canvas.size;
                    if lane.fade.is_none() {
                        lane.fade = Some((Texture::new(&device, w, h)?, Texture::new(&device, w, h)?));
                    }
                    let (from, to) = lane.fade.as_ref().unwrap();
                    comp.draw(from, lane.background, &scene_layers(&comp, &lane.scenes, old, &frames).into_iter().map(|x| x.1).collect::<Vec<_>>())?;
                    comp.draw(to, lane.background, &layers)?;
                    let (w, h) = (w as i32, h as i32);
                    let full = RECT { left: 0, top: 0, right: w, bottom: h };
                    // deslizar y barrer arrancan y frenan suave; el fundido, lineal
                    let x = (ease(t, true) * w as f32).round() as i32;
                    let file = trans_files.get(&tr.file);
                    let frame = match file {
                        Some(TransFile::Video(_, slot)) if tr.kind == TransitionKind::Stinger => slot.latest(),
                        _ => None,
                    };
                    let mix = match (tr.kind, file) {
                        (TransitionKind::Slide, _) => vec![
                            Layer { opaque: true, ..Layer::full(from, RECT { left: -x, right: w - x, ..full }) },
                            Layer { opaque: true, ..Layer::full(to, RECT { left: w - x, right: 2 * w - x, ..full }) },
                        ],
                        (TransitionKind::Wipe, _) => {
                            let part = RECT { right: x.max(1), ..full };
                            vec![Layer { opaque: true, ..Layer::full(from, full) }, Layer { opaque: true, crop: part, dest: part, ..Layer::full(to, full) }]
                        }
                        // TRA-05: la escena cambia por debajo en el punto de corte; el vídeo va encima (RGB32: sin alfa)
                        (TransitionKind::Stinger, Some(TransFile::Video(..))) => {
                            let cut = tr.cut_ms as f32 / transition_ms(tr, &trans_files).max(1) as f32;
                            let mut v = vec![Layer { opaque: true, ..Layer::full(if t < cut { from } else { to }, full) }];
                            v.extend(frame.as_ref().map(|f| Layer::full(f, fit_in(f.size, full))));
                            v
                        }
                        // TRA-06: la nueva se descubre por donde la imagen es más oscura
                        (TransitionKind::Luma, Some(TransFile::Image(img))) => vec![
                            Layer { opaque: true, ..Layer::full(from, full) },
                            Layer { opaque: true, fx: render::Effects { mask: Some((img, true)), wipe: Some((t, tr.softness)), ..Default::default() }, ..Layer::full(to, full) },
                        ],
                        // fundido, y stinger o luma cuyo archivo aún no está abierto (o no se pudo abrir)
                        _ => vec![Layer { opaque: true, ..Layer::full(from, full) }, Layer { opaque: true, opacity: t, ..Layer::full(to, full) }],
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
                let (index, mut layers): (Vec<usize>, Vec<Layer>) = scene_layers(&comp, &lane.scenes, sc, &frames).into_iter().unzip();
                animate(&mut layers, &index, &anims, &lane.scenes, sc, &lane.label, n);
                lane.studio_drawn = index.into_iter().zip(layers.iter().map(|l| l.dest)).collect();
                comp.draw(lane.studio.as_ref().unwrap(), lane.background, &layers)?;
            }
            // una composición más por tick de vista previa, y solo con el Multiview abierto
            if preview_tick
                && multiview
                && li == 0
                && let Some(sc) = cfg.scenes.get(thumb_at % cfg.scenes.len().max(1))
            {
                if thumb_tex.is_none() {
                    thumb_tex = Some(Texture::new(&device, lane.canvas.size.0, lane.canvas.size.1)?);
                }
                let layers: Vec<Layer> = scene_layers(&comp, &lane.scenes, &sc.id, &frames).into_iter().map(|x| x.1).collect();
                comp.draw(thumb_tex.as_ref().unwrap(), lane.background, &layers)?;
                thumb_drawn = Some(sc.id.clone());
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
                let codec = enc.codec;
                enc.encode(tex, n as i64 * 10_000_000 / FPS as i64, &mut |p| fan_out(&p, codec, (li, ei), header, &mut dests))?;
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
                Ok(Command::Filters(line)) => filters_command(&cfg, &line).and_then(|a| history.apply(&mut cfg, &a)).map(|()| true),
                Ok(Command::Solo(id)) => match id.map(|id| ids.iter().position(|i| *i == id).ok_or(format!("no existe la fuente «{id}»"))).transpose() {
                    Ok(solo) => {
                        mixer.solo = solo;
                        info!("  {}", solo.map_or("solo: no (se escucha lo marcado)".into(), |i| format!("solo: {} por los auriculares (la emisión no cambia)", ids[i])));
                        continue;
                    }
                    Err(e) => Err(e),
                },
                Ok(Command::RawMonitor(id, on)) => match ids.iter().position(|i| *i == id) {
                    Some(i) => {
                        mixer.set_raw_monitor(i, on);
                        info!("  {id}: se escucha {} filtros (la emisión los lleva igual)", if on { "sin" } else { "con" });
                        continue;
                    }
                    None => Err(format!("no existe la fuente «{id}»")),
                },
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
                        MediaOp::Skip(d) => c.skip(d),
                    }
                    Ok((key, op))
                }) {
                    // no cambia la configuración: ni se guarda ni entra en deshacer
                    Ok((key, op)) => {
                        info!("  {}: {}", media_shown(&key), match op { MediaOp::Pause => "en pausa".into(), MediaOp::Resume => "sigue".into(), MediaOp::Seek(ms) => format!("a {:.1} s", ms as f64 / 1000.0), MediaOp::Skip(d) => if d > 0 { "siguiente".into() } else { "anterior".into() } });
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
                            Visual::Media { path, more, shuffle, .. } => {
                                // la cierra; el bucle de vídeos la abre de nuevo desde el principio
                                medias.remove(&media_key(path, more, *shuffle));
                                info!("  recargando {}", media_shown(&media_key(path, more, *shuffle)));
                                continue;
                            }
                            Visual::Text { file: Some(_), .. } => Err("ese texto se vuelve a leer solo cuando cambia el archivo".into()),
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
                Ok(Command::Impact) => {
                    if dests.iter().any(|d| d.out.is_some()) {
                        Err("para antes las emisiones y grabaciones: la prueba compara con la codificación apagada".into())
                    } else if captures.is_empty() || lanes.first().is_none_or(|l| l.encs.is_empty()) {
                        Err("no hay ninguna captura en las escenas: añade el juego y vuelve a medir".into())
                    } else {
                        impact = Some((0, 0, [0.0; 3]));
                        impact_msg = Some(format!("Midiendo… fase 1 de 3: {}", IMPACT_NAMES[0]));
                        info!("  midiendo el impacto en el juego ({} s); no cierres el juego", 3 * IMPACT_SECS);
                        continue;
                    }
                }
                Ok(Command::UploadTest(id)) => match cfg.destinations.iter().find(|d| d.id == id) {
                    None => Err(format!("no existe el destino «{id}»")),
                    Some(d) => {
                        let (url, ui) = (d.url.clone(), ui.clone());
                        info!("  midiendo la subida con {id} (10 s, prueba de ancho de banda: no sale en directo)…");
                        thread::spawn(move || {
                            let r = resolve_dest(url).and_then(|u| wizard::bandwidth_test(&u, 10));
                            let msg = match &r {
                                Ok(kbps) => format!("✓ {:.1} Mbps de subida medidos con {id}", *kbps as f64 / 1000.0),
                                Err(e) => format!("✗ no se pudo medir la subida: {e}"),
                            };
                            info!("  {msg}");
                            if let Some(ui) = ui {
                                ui.lock().unwrap().upload_test = Some((msg, r.unwrap_or(0)));
                            }
                        });
                        Ok(false)
                    }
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
                Ok(Command::Counter(line)) => counter_action(&cfg, &line).and_then(|a| history.apply(&mut cfg, &a)).map(|()| true),
                Ok(Command::ChatShow(id)) => match &ui {
                    Some(sh) => crate::chat::feature(sh, id).map(|()| false),
                    None => Err("el chat solo se ve con la ventana abierta".into()),
                },
                Ok(Command::Auto(line)) => auto_action(&cfg, &line).and_then(|a| history.apply(&mut cfg, &a)).map(|()| true),
                Ok(Command::Fx(line)) => fx_action(&cfg, &line).and_then(|a| history.apply(&mut cfg, &a)).map(|()| true),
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
                Ok(Command::DestCfg(line)) => dest_action(&cfg, &line).and_then(|a| history.apply(&mut cfg, &a)).map(|()| true),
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
                Ok(Command::Restart) if dests.iter().any(|d| d.out.is_some() && d.replay_secs == 0) => Err("para antes las emisiones y grabaciones para aplicar los cambios".into()),
                Ok(Command::Restart) => {
                    RESTART.store(true, std::sync::atomic::Ordering::Relaxed);
                    break 'clock;
                }
                Ok(Command::LoadSources) => {
                    crash::SAFE_MODE.store(false, Ordering::Relaxed);
                    web_now = true;
                    info!("  cargando las fuentes");
                    continue;
                }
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
                Ok(Command::Repeat(secs)) => {
                    // antes de pedirlo: un archivo de un `guardar` anterior no se toma por este
                    dest::SAVED.lock().unwrap().clear();
                    let mut any = false;
                    for d in dests.iter_mut().filter(|d| d.replay_secs > 0) {
                        if d.out.as_ref().is_some_and(|o| o.save()) {
                            (any, d.saves) = (true, d.saves + 1);
                        }
                    }
                    if any {
                        replay = Replay::Waiting { prev: cfg.active_scene.clone(), secs, at_ms: n as u64 * 1000 / FPS as u64 };
                        info!("  guardando el replay para repetirlo en «{REPLAY_SCENE}»…");
                        continue;
                    }
                    Err("no hay ningún replay en marcha: inicia un destino .mkv con replay para usar repetir".into())
                }
                Ok(Command::ReplayShow(path)) => {
                    let a = replay_scene(&cfg, &path);
                    history.apply(&mut cfg, &a).map(|()| true)
                }
                Ok(Command::Transfer(cmd, path)) if cmd == "coleccion-exportar" => {
                    // copiar vídeos puede tardar: en otro hilo
                    let (name, active, scenes) = (cfg.collection.clone(), cfg.active_scene.clone(), cfg.scenes.clone());
                    thread::spawn(move || match msa_core::export_collection(&name, &active, &scenes, Path::new(&path)) {
                        Ok(report) => {
                            for l in report {
                                info!("  {l}");
                                diag::ALERTS.lock().unwrap().push((false, l));
                            }
                        }
                        Err(e) => warn!("no se pudo exportar la colección: {e}"),
                    });
                    continue;
                }
                Ok(Command::Transfer(cmd, path)) => import_command(&cfg, &cmd, &path).and_then(|(a, report)| {
                    history.apply(&mut cfg, &a)?;
                    for l in report {
                        info!("  {l}");
                        diag::ALERTS.lock().unwrap().push((false, l));
                    }
                    Ok(true)
                }),
                Ok(Command::Template(line)) => {
                    let before = templates.clone();
                    match template_command(&cfg, &mut templates, &line) {
                        Ok(Some(a)) => history.apply(&mut cfg, &a).map(|()| true),
                        Ok(None) => match msa_core::save_templates(Path::new(msa_core::TEMPLATES_FILE), &templates) {
                            Ok(()) => {
                                info!("  plantillas: {}", templates.keys().cloned().collect::<Vec<_>>().join(", "));
                                continue;
                            }
                            Err(e) => {
                                templates = before;
                                Err(format!("no se pudo guardar {}: {e}", msa_core::TEMPLATES_FILE))
                            }
                        },
                        Err(e) => Err(e),
                    }
                }
                Ok(Command::Pause(id, on)) => {
                    // un nombre que no es de ningún destino («grabacion», «todo») vale por todas
                    let one = id.as_ref().filter(|i| dests.iter().any(|d| &d.id == *i));
                    if one.is_none() && id.as_deref().is_some_and(|i| !matches!(i, "todo" | "grabacion" | "grabación")) {
                        info!("  ✗ no existe la grabación «{}»", id.as_deref().unwrap_or_default());
                        continue;
                    }
                    let mut any = false;
                    for d in dests.iter_mut().filter(|d| d.records() && d.out.is_some() && one.is_none_or(|i| *i == d.id)) {
                        any = true;
                        if d.paused == on {
                            continue;
                        }
                        if !d.out.as_ref().is_some_and(|o| o.request(Msg::Pause(on))) {
                            info!("  ✗ {}: no se pudo {} (¿atascada?)", d.id, if on { "pausar" } else { "reanudar" });
                            continue;
                        }
                        d.paused = on;
                        // sigue en un clave: se pide ya para no esperar hasta 2 s (si no lo admite, llega con el intervalo normal)
                        if !on && let Err(e) = lanes[d.lane].encs[d.enc].enc.force_keyframe() {
                            log::debug!("{}: el codificador no acepta pedir un fotograma clave: {e}", d.id);
                        }
                        info!("  {}: {}", d.id, if on { "en pausa" } else { "reanudada" });
                    }
                    if !any {
                        info!("  ✗ no hay ninguna grabación en marcha");
                    }
                    continue;
                }
                Ok(Command::Marker(text)) => {
                    let recs: Vec<&Dest> = dests.iter().filter(|d| d.records() && d.out.is_some()).collect();
                    if recs.is_empty() {
                        info!("  ✗ no hay ninguna grabación en marcha: los marcadores se guardan junto a la grabación");
                    }
                    for d in recs {
                        // el hilo de la grabación apunta el instante y lo dice en el log
                        if !d.out.as_ref().is_some_and(|o| o.request(Msg::Marker(text.clone()))) {
                            info!("  ✗ {}: no se pudo guardar el marcador (¿atascada?)", d.id);
                        }
                    }
                    continue;
                }
                Ok(Command::Remux(path)) => {
                    // en otro hilo: leer y escribir un archivo de horas tarda, y el reloj no puede esperar
                    thread::spawn(move || {
                        info!("  remux: convirtiendo {path} a .mp4 sin recodificar…");
                        match remux_file(&path, |pct| info!("  remux: {pct} %")) {
                            Ok((dst, secs)) => {
                                let msg = format!("Remux listo: {dst} ({:.0} min de vídeo)", secs / 60.0);
                                info!("  {msg}");
                                diag::ALERTS.lock().unwrap().push((false, msg));
                            }
                            Err(e) => warn!("remux de {path}: {e}"),
                        }
                    });
                    continue;
                }
                Ok(Command::Start(id)) | Ok(Command::Stop(id, _)) if id != "todo" && !dests.iter().any(|d| d.id == id) => {
                    let ids: Vec<&str> = dests.iter().map(|d| d.id.as_str()).collect();
                    info!("  ✗ no existe el destino «{id}» (hay: {}, o todo)", ids.join(", "));
                    continue;
                }
                Ok(Command::Start(id)) => {
                    if hot_dests {
                        sync_dests(&device, &cfg, &mut lanes, &mut outputs, &ids, kbps, FPS, &mut dests, n as u64 * 1000 / FPS as u64);
                        pcms.resize(outputs.len(), Vec::with_capacity((samples_until(1) + 1) * CHANNELS));
                        apply_mixer(&mut mixer, &cfg, &ids, &outputs);
                    }
                    let now_ms = n as u64 * 1000 / FPS as u64;
                    for d in dests.iter_mut().filter(|d| id == "todo" || d.id == id) {
                        // uno caído se reinicia desde cero, sin esperar al reintento
                        (d.wanted, d.with_stream) = (true, false);
                        (d.retries, d.retry_at) = (0, None);
                        if d.out.as_ref().is_some_and(Output::failed) {
                            d.stop(Duration::ZERO);
                        }
                        match d.start(&lanes[d.lane], now_ms) {
                            Ok(()) => info!("  {}: iniciando → {}", d.id, d.shown),
                            Err(e) => info!("  ✗ {}: {e}", d.id),
                        }
                    }
                    // GRA-14: con el directo arrancan también las grabaciones paradas
                    if cfg.record_with_stream && dests.iter().any(|d| !msa_core::is_recording(&d.url) && d.out.is_some()) {
                        for d in dests.iter_mut().filter(|d| d.records() && d.out.is_none()) {
                            match d.start(&lanes[d.lane], now_ms) {
                                Ok(()) => {
                                    (d.wanted, d.with_stream) = (true, true);
                                    info!("  {}: grabando a la vez que el directo → {}", d.id, d.shown);
                                }
                                Err(e) => info!("  ✗ {}: {e}", d.id),
                            }
                        }
                    }
                    continue;
                }
                Ok(Command::Stop(id, cut)) => {
                    for d in dests.iter_mut().filter(|d| (id == "todo" || d.id == id) && d.out.is_some()) {
                        (d.wanted, d.retries, d.retry_at) = (false, 0, None);
                        let cut = cut.unwrap_or(d.cut_on_stop) && d.delay_secs > 0;
                        if cut && let Some(o) = &d.out {
                            o.cut();
                        }
                        // no se espera: el hilo envía lo que tiene en cola (o corta) y se cierra solo, sin frenar el reloj
                        d.stop(Duration::ZERO);
                        let how = if cut { " (cortado: lo pendiente del delay no se envía)".to_string() } else if d.delay_secs > 0 { format!("; envía aún sus últimos {} s", d.delay_secs) } else { String::new() };
                        info!("  {}: parado{how}", d.id);
                    }
                    // las grabaciones que arrancó el directo se paran con la última emisión
                    if !dests.iter().any(|d| !msa_core::is_recording(&d.url) && d.out.is_some()) {
                        for d in dests.iter_mut().filter(|d| d.with_stream && d.out.is_some()) {
                            (d.wanted, d.with_stream) = (false, false);
                            d.stop(Duration::ZERO);
                            info!("  {}: grabación parada con el directo", d.id);
                        }
                    }
                    continue;
                }
                Ok(Command::TransitionNow) => match studio_scene.clone().filter(|s| *s != cfg.active_scene) {
                    Some(scene) => history.apply(&mut cfg, &Action::SetScene { scene }).map(|()| true),
                    None => Err("transicion-ya: solo en modo estudio y con otra escena en la vista previa".into()),
                },
                Ok(Command::SceneWith(scene, kind, ms)) => {
                    let t = Transition { kind, ms: ms.unwrap_or(cfg.transition_ms), ..Default::default() };
                    let changes = scene != cfg.active_scene;
                    t.validate().and_then(|()| history.apply(&mut cfg, &Action::SetScene { scene })).map(|()| {
                        if changes {
                            next_transition = Some(t);
                        }
                        true
                    })
                }
                Ok(Command::Animate(spec)) => {
                    let same = |a: &Anim| (a.scene.as_str(), a.canvas.as_str(), a.layer) == (spec.scene.as_str(), spec.canvas.as_str(), spec.layer);
                    let layer = cfg.scene(&spec.scene).ok().and_then(|s| s.layers.get(&spec.canvas)?.get(spec.layer));
                    match (layer, cfg.canvases.iter().find(|c| c.id == spec.canvas)) {
                        (Some(l), Some(c)) => {
                            // sale de donde esté: si ya se animaba, desde su punto actual
                            let full = msa_core::Rect { x: 0, y: 0, w: c.width as i32, h: c.height as i32 };
                            let from = anims.iter().find(|a| same(a)).map_or((rect_of(l.rect.unwrap_or(full)), l.opacity, l.rotation), |a| a.current(n));
                            let to = (spec.rect, spec.opacity.unwrap_or(l.opacity), spec.rotation.unwrap_or(l.rotation));
                            anims.retain(|a| !same(a));
                            info!("  animando la capa {} de «{}» en {} ({} ms)", spec.layer, spec.scene, spec.canvas, spec.ms);
                            anims.push(Anim { scene: spec.scene, canvas: spec.canvas, layer: spec.layer, from, to, start: n, ticks: (spec.ms as u64 * FPS as u64 / 1000) as u32, smooth: spec.smooth, sent: None });
                            continue;
                        }
                        _ => Err(format!("no existe la capa {} del lienzo «{}» en la escena «{}»", spec.layer, spec.canvas, spec.scene)),
                    }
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
                        sync_dests(&device, &cfg, &mut lanes, &mut outputs, &ids, kbps, FPS, &mut dests, n as u64 * 1000 / FPS as u64);
                    }
                    pcms.resize(outputs.len(), Vec::with_capacity((samples_until(1) + 1) * CHANNELS));
                    apply_mixer(&mut mixer, &cfg, &ids, &outputs);
                    for d in &mut dests {
                        if let Some(c) = cfg.destinations.iter().find(|c| c.id == d.id) {
                            d.split = (c.split_minutes, c.split_mb);
                            let base = lanes[d.lane].encs[d.enc].kbps;
                            d.set_options(c, base);
                        }
                        // el adelanto del audio cambia sus marcas de tiempo: solo al iniciarlo
                        if d.out.is_none() {
                            d.lead_ms = cfg.video.audio_lead_ms as u64;
                        }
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
            // SEG-13: en directo, si todas las capturas visibles de la escena al aire llevan 3 s sin imagen, a la de respaldo;
            // se vuelve sola cuando alguna regresa (si mientras tanto se cambió de escena a mano, ya no se vuelve)
            // una escena de respaldo borrada o renombrada no cuenta (si no, se pediría cada pocos segundos sin éxito)
            if let Some(fb) = cfg.fallback_scene.clone().filter(|f| cfg.scenes.iter().any(|s| s.id == *f)) {
                let lost = |scene: &str| {
                    let keys: Vec<String> = scene_layers_of(&cfg, scene).filter(|l| !l.hidden).filter_map(|l| capture_key(&l.source)).collect();
                    !keys.is_empty() && keys.iter().all(|k| captures.get(k).is_none_or(|c| c.slot.latest().is_none()))
                };
                let streaming = dests.iter().any(|d| d.out.is_some() && !d.records());
                match fallback_from.clone() {
                    Some(_) if cfg.active_scene != fb => fallback_from = None,
                    Some(from) if !lost(&from) => {
                        info!("La captura volvió: de vuelta a la escena «{from}»");
                        let _ = command_tx.send(format!("escena {from}"));
                        fallback_from = None;
                    }
                    Some(_) => {}
                    None if streaming && cfg.active_scene != fb && lost(&cfg.active_scene) => {
                        lost_secs += 1;
                        if lost_secs >= 3 {
                            warn!("Se perdió la captura de «{}»: paso a la escena de respaldo «{fb}»", cfg.active_scene);
                            fallback_from = Some(cfg.active_scene.clone());
                            let _ = command_tx.send(format!("escena {fb}"));
                            lost_secs = 0;
                        }
                    }
                    None => lost_secs = 0,
                }
            }
            let now_ms = n as u64 * 1000 / FPS as u64;
            for d in &mut dests {
                d.watch(&lanes[d.lane], now_ms);
                d.second();
            }
            // textos dinámicos: los de todas las escenas (cambiar de escena es instantáneo) y lo que vale cada variable
            let since = |rec: bool| dests.iter().filter(|d| d.out.is_some() && d.records() == rec && (rec || d.replay_secs == 0)).map(|d| now_ms.saturating_sub(d.start_ms) / 1000).max();
            let mut want: Vec<(String, Visual)> = Vec::new();
            for l in cfg.scenes.iter().flat_map(|s| s.layers.values().flatten()) {
                if let Visual::Text { text, file, .. } = &l.source
                    && (file.is_some() || msa_core::has_vars(text))
                    && !want.iter().any(|w| w.1 == l.source)
                {
                    want.push((text_key(&l.source), l.source.clone()));
                }
            }
            texts.retain(|k, _| want.iter().any(|w| &w.0 == k));
            let tick = TextTick { now: local_now(), live_secs: since(false), rec_secs: since(true), fps: last_sec.ticks, scene: cfg.active_scene.clone(), counters: cfg.counters.clone() };
            let _ = text_tx.send((want, tick));
            adapt_bitrates(&mut dests, &mut lanes, cfg.upload_kbps);
            let cpu = process_cpu_100ns();
            sec.cpu = (cpu - sec_cpu.0) as f64 / 1e7 / sec_cpu.1.elapsed().as_secs_f64() * 100.0;
            sec_cpu = (cpu, Instant::now());
            let sys = stats::system_times();
            sec.sys_cpu = stats::system_cpu(std::mem::replace(&mut sys_times, sys), sys);
            sec.vram_mb = stats::vram_mb(&device);
            // la captura que más fotogramas nuevos trajo (el juego, normalmente)
            sec.captured = captures.values_mut().map(|c| {
                let stored = c.slot.stored.load(Ordering::Relaxed);
                stored - std::mem::replace(&mut c.counted, stored)
            }).max().unwrap_or(0);
            minute_captured = minute_captured.max(sec.captured);
            // GAM-10: los instantes de llegada de la captura con más fotogramas (el juego); 5 s de ventana
            let mut best: Vec<i64> = Vec::new();
            for c in captures.values() {
                let v = std::mem::take(&mut *c.times.lock().unwrap());
                if v.len() > best.len() {
                    best = v;
                }
            }
            pace_win.push_back(best.windows(2).map(|w| (w[1] - w[0]) as f64 / 10_000.0).filter(|d| *d > 0.0).collect());
            if pace_win.len() > 5 {
                pace_win.pop_front();
            }
            sec.pacing = stats::pacing(&pace_win.iter().flatten().copied().collect::<Vec<_>>());
            last_sec = std::mem::take(&mut sec);
            if let Some(p) = last_sec.pacing
                && p.irregular()
                && pace_warned.is_none_or(|t| t.elapsed() > Duration::from_secs(120))
            {
                warn!("el juego va a tirones: {:.0} FPS, pero 1 % low de {:.0} y variación de {:.1} ms; limita sus FPS (p. ej. a los del monitor) o baja su calidad gráfica", p.fps, p.low1, p.jitter_ms);
                pace_warned = Some(Instant::now());
            }
            // GAM-14 y AUT-13: sobrecarga sostenida → primero lo secundario (la vista previa) y una sugerencia concreta
            if stats::overloaded(last_sec.late, FPS) {
                (over_secs, calm_secs) = (over_secs + 1, 0);
            } else {
                (over_secs, calm_secs) = (0, calm_secs + 1);
            }
            let level = stats::degrade(degrade, over_secs, calm_secs);
            if level != degrade {
                let encs: Vec<(String, (u32, u32), u32)> = dests.iter().filter(|d| d.out.is_some()).map(|d| (d.id.clone(), lanes[d.lane].encs[d.enc].size, lanes[d.lane].encs[d.enc].fps)).collect();
                let tip = stats::overload_tip(&encs, FPS);
                match level {
                    0 => info!("Sobrecarga pasada: la vista previa vuelve a la normalidad"),
                    1 => warn!("Sobrecarga sostenida (10 s): vista previa a 10 FPS para no perder fotogramas. Sugerencia: {tip}"),
                    _ => warn!("Sigue la sobrecarga (20 s): vista previa apagada. Sugerencia: {tip}"),
                }
                degrade = level;
            }
            // STA-20: una muestra cada 5 s, en memoria y en logs/estadisticas-<fecha>.csv
            five_worst = five_worst.max(last_sec.worst);
            if n > 0 && (n / FPS) % 5 == 0 {
                let g = *gpu.lock().unwrap();
                stats::record(stats::Sample {
                    time: diag::timestamp()[11..].to_string(),
                    fps: last_sec.ticks as f64,
                    late: late - sample_late,
                    worst_ms: five_worst.as_secs_f64() * 1000.0,
                    cpu_app: last_sec.cpu,
                    cpu_sys: last_sec.sys_cpu,
                    gpu_3d: g.map(|g| g.render),
                    gpu_enc: g.map(|g| g.encode),
                    vram_mb: last_sec.vram_mb,
                    ram_mb: memory_mb().0,
                    dests: dests.iter().filter(|d| d.out.is_some()).map(|d| (d.id.clone(), d.kbps_now, d.stats().dropped)).collect(),
                });
                (sample_late, five_worst) = (late, Duration::ZERO);
            }
            // GAM-09: cada fase dura IMPACT_SECS; los 2 primeros segundos no cuentan (el cambio se asienta)
            if let Some((phase, secs, fps)) = &mut impact {
                *secs += 1;
                if *secs > 2 {
                    fps[*phase] += last_sec.captured as f64 / (IMPACT_SECS - 2) as f64;
                }
                if *secs >= IMPACT_SECS {
                    (*phase, *secs) = (*phase + 1, 0);
                }
                if *phase < 3 {
                    impact_msg = Some(format!("Midiendo… fase {} de 3: {}", *phase + 1, IMPACT_NAMES[*phase]));
                } else {
                    let msg = impact_text(fps);
                    info!("Impacto en el juego: {msg}");
                    (impact_msg, impact) = (Some(msg), None);
                }
            }
            // STA: avisos con un mínimo de 30 s entre repeticiones
            let quiet = |t: Option<Instant>| t.is_none_or(|t| t.elapsed() > Duration::from_secs(30));
            // MUL-15: ticks tardíos sostenidos (falta CPU/GPU): se sugiere parar la emisión de menos prioridad
            overload_secs = if last_sec.late > FPS / 10 { overload_secs + 1 } else { 0 };
            if last_sec.late > FPS / 10 && quiet(overload_warned) {
                let live: Vec<&Dest> = dests.iter().filter(|d| d.out.is_some() && !d.records()).collect();
                let least = live.iter().min_by_key(|d| d.priority).filter(|_| live.len() > 1 && overload_secs >= 5);
                match least {
                    Some(d) => warn!("el PC no da abasto ({} fotogramas tarde por segundo desde hace {overload_secs} s): para «{}», la emisión de menos prioridad (parar {}), o baja los FPS o la resolución de algún destino", last_sec.late, d.id, d.id),
                    None => warn!("el PC no da abasto: {} fotogramas tarde en el último segundo; baja los FPS o la resolución de algún destino, o cierra programas", last_sec.late),
                }
                // con varias emisiones, si sigue, se repite a los 5 s con la sugerencia; luego cada 30 s
                let soon = least.is_none() && live.len() > 1 && overload_secs < 5;
                overload_warned = Some(if soon { Instant::now() - Duration::from_secs(26) } else { Instant::now() });
            }
            for d in dests.iter_mut().filter(|d| d.records() && d.out.is_some()) {
                let Some(free) = stats::disk_free(&d.shown) else { continue };
                let gb = free as f64 / (1u64 << 30) as f64;
                if free < 1 << 30 {
                    // se para limpiamente (con su índice) antes de que el disco lleno la corte a medias; las emisiones siguen
                    (d.wanted, d.retries, d.retry_at) = (false, 0, None);
                    d.stop(Duration::ZERO);
                    let msg = format!("{}: grabación parada, queda menos de 1 GB libre en el disco ({gb:.2} GB). Libera espacio para seguir grabando", d.id);
                    error!("{msg}");
                    disk_stopped = Some(msg);
                } else if free < 5 << 30 && quiet(disk_warned) {
                    warn!("{}: quedan {gb:.1} GB libres en el disco (~{:.0} min de grabación)", d.id, d.minutes_left(free));
                    disk_warned = Some(Instant::now());
                }
            }
        }
        while let Ok((key, r)) = cam_rx.try_recv() {
            let Some(c) = cams.get_mut(&key) else {
                // ninguna escena la quiere ya: se cierra sin llegar a usarla
                if let Ok(w) = r {
                    thread::spawn(move || drop(w));
                }
                continue;
            };
            c.pending = false;
            match r {
                Ok(w) => {
                    info!("Cámara: {} ({}x{} a {:.0} FPS)", w.name, w.size.0, w.size.1, w.fps);
                    (c.cam, c.warned) = (Some(w), false);
                }
                // se reintenta cada 3 s; el aviso sale una vez hasta que funcione
                Err(e) => {
                    c.failed = Instant::now();
                    if !c.warned {
                        warn!("{}: no disponible, sus capas no se dibujan hasta que aparezca: {e}", c.device.as_deref().unwrap_or("cámara"));
                        c.warned = true;
                    }
                }
            }
        }
        // cada medio segundo: así cambiar de cámara o de modo se nota enseguida (recorrer las capas es nada)
        if n % (FPS / 2).max(1) == 0 {
            // cada dispositivo distinto con el modo de su primera capa (uno abierto no puede ir a dos modos);
            // en modo seguro no se abre ninguna fuente (NEW-06): las capas se ven vacías
            let mut want: Vec<(Option<String>, Option<[u32; 3]>)> = Vec::new();
            for l in cfg.scenes.iter().flat_map(|s| s.layers.values().flatten()).filter(|_| !crash::SAFE_MODE.load(Ordering::Relaxed)) {
                if let Visual::Webcam { device, mode } = &l.source {
                    let d = cfg.webcam_device(device);
                    if !want.iter().any(|w| w.0 == d) {
                        want.push((d, *mode));
                    }
                }
            }
            cam_alias = cfg.webcam_device(&None).map(|d| cam_key(&Some(d)));
            cams.retain(|k, c| {
                let keep = want.iter().any(|w| cam_key(&w.0) == *k);
                if !keep {
                    // apaga la luz de la cámara; cerrarla espera a su hilo, así que se hace fuera del reloj
                    if let Some(w) = c.cam.take() {
                        thread::spawn(move || drop(w));
                    }
                    info!("Cámara cerrada: {} (ninguna escena la usa)", c.device.as_deref().unwrap_or("la primera"));
                }
                keep
            });
            for (dev, mode) in want {
                let key = cam_key(&dev);
                let c = cams.entry(key.clone()).or_insert_with(|| Cam { device: dev.clone(), mode, cam: None, slot: Arc::new(FrameSlot::new(&device)), pending: false, warned: false, failed: Instant::now() - Duration::from_secs(60) });
                // otro modo: se cierra y se abre de nuevo en el mismo hilo (la cámara no se puede abrir dos veces a la vez)
                let reopen = c.cam.is_some() && c.mode != mode;
                if !c.pending && (reopen || (c.cam.is_none() && c.failed.elapsed() >= Duration::from_secs(3))) {
                    (c.pending, c.mode) = (true, mode);
                    let (slot, tx, old) = (c.slot.clone(), cam_tx.clone(), c.cam.take());
                    thread::spawn(move || {
                        drop(old);
                        let cam = capture::Webcam::start(dev.as_deref(), mode, move |w, h, px| {
                            if let Err(e) = slot.store_bgra(w, h, px) {
                                warn!("error al subir el fotograma de la cámara: {e}");
                            }
                        });
                        let _ = tx.send((key, cam.map_err(|e| e.to_string())));
                    });
                }
            }
            if let Some(ui) = &ui {
                // para Propiedades: lo que da cada cámara abierta, por el dispositivo que dicen sus capas
                let mut info: Vec<(Option<String>, ui::Camera)> = cams.values().filter_map(|c| c.cam.as_ref().map(|w| (c.device.clone(), (w.name.clone(), w.size, w.fps, w.modes.clone(), w.cameras.clone())))).collect();
                if let Some(c) = cam_alias.as_ref().and_then(|k| cams.get(k)).and_then(|c| c.cam.as_ref()) {
                    info.push((None, (c.name.clone(), c.size, c.fps, c.modes.clone(), c.cameras.clone())));
                }
                ui.lock().unwrap().cameras = info;
            }
            // presentaciones: abiertas mientras alguna escena las use, como las capturas
            let want: Vec<&Visual> = cfg.scenes.iter().flat_map(|s| s.layers.values().flatten()).filter(|_| !crash::SAFE_MODE.load(Ordering::Relaxed)).map(|l| &l.source).filter(|v| matches!(v, Visual::Slideshow { .. })).collect();
            slides.retain(|k, _| want.iter().any(|v| slide_key(v) == *k));
            for v in want {
                if let (Visual::Slideshow { paths, seconds, shuffle, fade }, std::collections::hash_map::Entry::Vacant(e)) = (v, slides.entry(slide_key(v))) {
                    let prev_key = slide_prev(e.key());
                    e.insert(Slides::start(SendDevice(device.clone()), paths.clone(), *seconds, *shuffle, *fade, prev_key));
                }
            }
        }
        if n % (FPS * 3) == 0
            && let Some(sh) = &ui
        {
            // chats: abiertos los de la config, cerrados los demás (soltar el lector cierra su hilo)
            chats.retain(|k, _| cfg.chat.iter().any(|c| &chat::key(&c.platform, &c.channel) == k));
            for c in &cfg.chat {
                chats.entry(chat::key(&c.platform, &c.channel)).or_insert_with(|| match c.platform.as_str() {
                    "kick" => chat::kick(c.channel.clone(), sh.clone()),
                    _ => chat::twitch(c.channel.clone(), sh.clone()),
                });
            }
            chat::serve_once(cfg.chat_overlay_port, sh);
        }
        if n % (FPS * 3) == 0 || std::mem::take(&mut web_now) {
            // overlays web: abiertos mientras alguna escena los use (así el cambio de escena es instantáneo)
            let mut want: Vec<(String, String, (u32, u32))> = Vec::new();
            for l in cfg.scenes.iter().flat_map(|s| s.layers.values().flatten()).filter(|_| !crash::SAFE_MODE.load(Ordering::Relaxed)) {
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
        if n % (FPS / 10).max(1) == 0 && replay != Replay::Idle {
            let saved = matches!(replay, Replay::Waiting { .. }).then(|| dest::SAVED.lock().unwrap().drain(..).next()).flatten();
            let video = cfg.scene(REPLAY_SCENE).ok().into_iter().flat_map(|s| s.layers.values().flatten()).find_map(|l| match &l.source {
                Visual::Media { path, more, shuffle, .. } => medias.get(&media_key(path, more, *shuffle)),
                _ => None,
            });
            let media = video.map(|(m, _)| (m.control.pos_ms.load(Ordering::Relaxed), m.control.dur_ms.load(Ordering::Relaxed)));
            match replay.step(&cfg.active_scene, saved, media, n as u64 * 1000 / FPS as u64) {
                ReplayDo::Nothing => {}
                // por la cola de comandos, como un cambio más (se guarda y se puede deshacer)
                ReplayDo::Show(path) => drop(command_tx.send(format!("repetir-mostrar {path}"))),
                ReplayDo::Seek(ms) => video.unwrap().0.control.seek(ms),
                ReplayDo::Back(prev) => drop(command_tx.send(format!("escena {prev}"))),
                ReplayDo::Fail(e) => warn!("{e}"),
            }
        }
        if n % (FPS / 10).max(1) == 0 {
            // vídeos: solo los de la escena activa (en cualquier lienzo); cambiar a su escena los empieza de cero
            let mut want: Vec<(String, Vec<String>, bool, bool)> = Vec::new();
            for l in on_air(&cfg).filter(|_| !crash::SAFE_MODE.load(Ordering::Relaxed)) {
                if let Visual::Media { path, repeat, more, shuffle } = &l.source
                    && !want.iter().any(|w| w.0 == media_key(path, more, *shuffle))
                {
                    want.push((media_key(path, more, *shuffle), std::iter::once(path).chain(more).cloned().collect(), *repeat, *shuffle));
                }
            }
            for k in medias.keys().filter(|k| !want.iter().any(|w| &w.0 == *k)).cloned().collect::<Vec<_>>() {
                let (m, _) = medias.remove(&k).unwrap();
                thread::spawn(move || drop(m)); // parar espera a su hilo
            }
            for (key, paths, repeat, shuffle) in want {
                if medias.contains_key(&key) || media_pending.contains(&key) {
                    continue;
                }
                media_pending.push(key.clone());
                let (slot, tx) = (Arc::new(FrameSlot::new(&device)), media_tx.clone());
                thread::spawn(move || {
                    let s = slot.clone();
                    let r = capture::MediaFile::start(paths, repeat, shuffle, false, audio::media_feed(), move |w, h, px| {
                        let _ = s.store_bgra(w, h, px);
                    });
                    let _ = tx.send((key, r.map(|m| (m, slot)).map_err(|e| e.message())));
                });
            }
        }
        while let Ok((key, r)) = media_rx.try_recv() {
            media_pending.retain(|k| *k != key);
            let still = on_air(&cfg).any(|l| matches!(&l.source, Visual::Media { path, more, shuffle, .. } if media_key(path, more, *shuffle) == key));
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
        if n % (FPS / 10).max(1) == 0 {
            // stingers e imágenes del luma: se abren al elegirlos (no al pulsar) y se cierran al dejar de usarse
            let want = if crash::SAFE_MODE.load(Ordering::Relaxed) { Vec::new() } else { transition_files(&cfg) };
            for k in trans_files.keys().filter(|k| !want.contains(k)).cloned().collect::<Vec<_>>() {
                let f = trans_files.remove(&k).unwrap();
                thread::spawn(move || drop(f)); // parar un vídeo espera a su hilo
            }
            for path in want {
                if trans_files.contains_key(&path) || trans_pending.contains(&path) {
                    continue;
                }
                trans_pending.push(path.clone());
                let (tx, dev) = (trans_tx.clone(), SendDevice(device.clone()));
                thread::spawn(move || {
                    let dev = dev;
                    let r = if is_image_path(&path) {
                        render::load_image(&dev.0, &path).map(TransFile::Image).map_err(|e| e.to_string())
                    } else {
                        let slot = Arc::new(FrameSlot::new(&dev.0));
                        let s = slot.clone();
                        capture::MediaFile::start(vec![path.clone()], false, false, true, audio::media_feed(), move |w, h, px| {
                            let _ = s.store_bgra(w, h, px);
                        })
                        .map(|m| TransFile::Video(m, slot))
                        .map_err(|e| e.message())
                    };
                    let _ = tx.send((path, r));
                });
            }
        }
        while let Ok((path, r)) = trans_rx.try_recv() {
            match r {
                Ok(f) => {
                    trans_pending.retain(|k| *k != path);
                    info!("Transición lista: {path}");
                    trans_files.insert(path, f);
                }
                // se queda como pendiente para no reintentarlo cada 100 ms; otro archivo sí se abre
                Err(e) => warn!("no se pudo abrir el archivo de la transición {path}: {e}"),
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
            let want: Vec<String> = cfg.scenes.iter().flat_map(|s| s.layers.values().flatten()).filter(|_| !crash::SAFE_MODE.load(Ordering::Relaxed)).filter_map(|l| capture_key(&l.source)).collect();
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
        // la vista previa va a `preview_fps`; el resto del estado, unas 10 veces por segundo
        if let Some(ui) = &ui
            && n % (FPS / preview_fps).max(1) == 0
        {
            // la vista previa se dibuja a los píxeles reales que ocupa en la ventana (estirar una pequeña la
            // emborrona): se rehace cuando la ventana pide otro tamaño, como mucho al del lienzo
            let (want, studio) = {
                let sh = ui.lock().unwrap();
                multiview = sh.multiview;
                (sh.preview_want.clone(), sh.studio.clone())
            };
            if !multiview {
                (thumb_tex, thumb_prev, thumb_asked) = (None, None, None);
            }
            let thumb_img = match (&thumb_tex, thumb_drawn.take()) {
                (Some(t), Some(drawn)) if !gaming && preview_on => {
                    let p = match &mut thumb_prev {
                        Some(p) => p,
                        None => thumb_prev.insert(Preview::new(&device, lanes[0].canvas.size, 320)?),
                    };
                    // `frame` da la copia anterior y pide otra; si aún se está copiando no pide nada
                    match (p.frame(&comp, t)?, thumb_asked.take()) {
                        (Some(px), asked) => {
                            (thumb_asked, thumb_at) = (Some(drawn), thumb_at + 1);
                            asked.map(|a| (a, px))
                        }
                        (None, None) => {
                            (thumb_asked, thumb_at) = (Some(drawn), thumb_at + 1);
                            None
                        }
                        (None, asked) => {
                            thumb_asked = asked;
                            None
                        }
                    }
                }
                _ => None,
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
            let studio_images: Vec<Option<Vec<u8>>> = if !show_preview {
                vec![None; studio_previews.len()]
            } else {
                studio_previews.iter_mut().zip(&lanes).map(|(p, l)| l.studio.as_ref().map_or(Ok(None), |t| p.frame(&comp, t))).collect::<Result<_, _>>()?
            };
            // con el juego delante no se copia la imagen a la CPU: nadie la está mirando
            let images: Vec<Option<Vec<u8>>> = if !show_preview { vec![None; previews.len()] } else { previews.iter_mut().zip(&lanes).map(|(p, l)| p.frame(&comp, &l.canvas)).collect::<Result<_, _>>()? };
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
            if !multiview {
                sh.thumbs.clear();
            }
            if let (Some((sc, px)), Some(p)) = (thumb_img, &thumb_prev) {
                match sh.thumbs.iter_mut().find(|t| t.0 == sc) {
                    Some(t) => (t.1, t.2, t.3) = (p.size(), px, t.3 + 1),
                    None => sh.thumbs.push((sc, p.size(), px, 1)),
                }
            }
            sh.thumbs.retain(|t| cfg.scenes.iter().any(|s| s.id == t.0));
            drop(sh);
        }
        if let Some(ui) = &ui
            && n % (FPS / 10).max(1) == 0
        {
            let lines = status_lines(&last_sec, late, &gpu, &dests, &lanes);
            let mut sh = ui.lock().unwrap();
            sh.scenes = cfg.scenes.iter().map(|s| s.id.clone()).collect();
            sh.scene_folders = cfg.scenes.iter().map(|s| s.folder.clone()).collect();
            sh.templates = templates.keys().cloned().collect();
            sh.dest_check = cfg.destinations.iter().map(|d| {
                let (video, audio) = dest_check(&cfg, d);
                (d.id.clone(), video, audio)
            }).collect();
            sh.config_dests = cfg.destinations.iter().filter(|d| !msa_core::is_recording(&d.url)).map(|d| (d.id.clone(), d.canvas.clone())).collect();
            sh.dest_opts = cfg.destinations.iter().map(|d| ui::DestOpts { id: d.id.clone(), adaptive: d.adaptive_on(), priority: d.priority, codec: d.codec, other_codecs: other_codecs(d), cut_on_stop: d.cut_on_stop }).collect();
            sh.off_dests = cfg.destinations.iter().filter(|d| d.off).map(|d| d.id.clone()).collect();
            sh.dest_groups = cfg.dest_groups.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            sh.delay_profiles = cfg.delay_profiles.iter().map(|(k, v)| (k.clone(), *v)).collect();
            (sh.upload_kbps, sh.codecs) = (cfg.upload_kbps, codecs.clone());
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
                                stretch: c.stretch,
                                fill: c.fill,
                                fx: c.fx.clone(),
                                text: match &c.source {
                                    Visual::Text { font, size, color, bold, .. } => Some((font.clone(), *size, parse_color(color).unwrap_or([1.0; 4]), *bold)),
                                    _ => None,
                                },
                                media: match &c.source {
                                    Visual::Media { path, repeat, more, shuffle } => Some(medias.get(&media_key(path, more, *shuffle)).map_or((0.0, -1.0, true, *repeat), |(m, _)| {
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
            sh.chat_highlight = cfg.chat_highlight.clone();
            sh.transition_kind = cfg.transition_kind.name().to_string();
            sh.transition = cfg.general_transition();
            sh.canvas_transitions = cfg.canvases.iter().map(|c| (c.id.clone(), c.transition.clone())).collect();
            sh.scene_transitions = cfg.scenes.iter().map(|s| (s.id.clone(), s.transition.clone())).collect();
            sh.audio = ids
                .iter()
                .zip(mixer.names())
                .zip(&mixer.levels)
                .enumerate()
                .map(|(i, ((id, name), level))| {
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
                        filters: a.map_or(Vec::new(), |a| a.filters.clone()),
                        hidden: a.is_some_and(|a| a.hidden_in_mixer),
                        mic: a.is_some_and(|a| a.kind == SourceKind::Microphone),
                        solo: mixer.solo == Some(i),
                        raw_monitor: mixer.raw_monitor[i],
                        scene_volume: cfg.scene(&cfg.active_scene).ok().and_then(|s| s.volumes.get(id).copied()),
                    }
                })
                .collect();
            // en el orden de la configuración (MIX-14): el del motor es el del arranque
            sh.audio.sort_by_key(|r| cfg.audio.iter().position(|a| a.id == r.id));
            sh.master = mixer.master_level;
            sh.replay = dests.iter().any(|d| d.replay_secs > 0);
            if dests.iter().any(|d| d.records() && d.out.is_some()) {
                disk_stopped = None;
            }
            sh.disk_stopped = disk_stopped.clone();
            sh.rec_paused = dests.iter().any(|d| d.records() && d.out.is_some() && d.paused);
            sh.rec_split = cfg.destinations.iter().filter(|d| msa_core::is_recording(&d.url) && d.replay_seconds == 0).map(|d| (d.id.clone(), d.split_minutes, d.split_mb)).collect();
            sh.record_with_stream = cfg.record_with_stream;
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
            sh.canvas_cfg = cfg.canvases.iter().map(|c| (c.id.clone(), (c.width, c.height))).collect();
            sh.fallback_scene = cfg.fallback_scene.clone();
            (sh.transition_ms, sh.hotkeys) = (cfg.transition_ms, cfg.hotkeys.iter().map(|(k, c)| (k.clone(), c.clone())).collect());
            (sh.gaming, sh.preview_off) = (gaming, !preview_on);
            sh.links = dests.iter().map(|d| (d.id.clone(), d.link())).collect();
            sh.recording = dests.iter().any(|d| d.records() && d.out.is_some());
            sh.replay_saves = dests.iter().map(|d| d.saves).sum();
            (sh.audio_lead_ms, sh.profile, sh.degraded) = (cfg.video.audio_lead_ms, cfg.video.profile, degrade);
            sh.impact = impact_msg.clone();
            sh.bar = ui::Bar { fps: last_sec.ticks, gpu: gpu.lock().unwrap().map(|g| (g.render, g.encode)), cpu: last_sec.cpu, ram_mb: memory_mb().0, sys_cpu: last_sec.sys_cpu, vram_mb: last_sec.vram_mb };
        }
    }
    for (li, lane) in lanes.iter_mut().enumerate() {
        for (ei, e) in lane.encs.iter_mut().enumerate() {
            let (enc, header) = (&mut e.enc, &mut e.header);
            let codec = enc.codec;
            enc.finish(&mut |p| fan_out(&p, codec, (li, ei), header, &mut dests))?;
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
    // el hilo de atajos suelta sus combinaciones: si el motor se reinicia, el nuevo las vuelve a registrar
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(hotkeys.0, windows::Win32::UI::WindowsAndMessaging::WM_QUIT, Default::default(), Default::default()) };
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
    /// Una cámara: su clave en el mapa de cámaras (`cam_key`).
    Webcam(String),
    /// Un texto con variables o de archivo: su clave en el mapa de textos (`text_key`).
    Text(String),
    /// Una presentación: su clave y la de la imagen anterior (`slide_key`).
    Slides(String, String),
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
    /// Rellenar el área recortando lo que sobra (manda sobre `stretch`).
    fill: bool,
    fx: PreparedFx,
}

/// Los filtros de vídeo ya listos para el compositor (con la LUT y la máscara cargadas en la GPU).
#[derive(Default)]
struct PreparedFx {
    color_key: Option<([f32; 3], f32, f32)>,
    luma_key: Option<[f32; 3]>,
    sharpen: f32,
    blur: f32,
    pixelate: f32,
    scroll: [f32; 2],
    lut: Option<(render::Lut, f32)>,
    mask: Option<(Texture, bool)>,
    blend: render::Blend,
}

impl PreparedFx {
    /// Los filtros apagados (`filtro-capa … no`) no se preparan; una LUT o máscara que no abre se avisa y se salta.
    fn new(device: &ID3D11Device, label: &str, fx: &msa_core::VideoFx) -> Self {
        use msa_core::BlendMode as B;
        let on = |name: &str| fx.on(name);
        Self {
            color_key: fx.color_key.as_ref().filter(|_| on("color-key")).and_then(|k| parse_color(&k.color).ok().map(|c| ([c[0], c[1], c[2]], k.similarity, k.smoothness))),
            luma_key: fx.luma_key.filter(|_| on("luma")).map(|k| [k.min, k.max, k.smoothness]),
            sharpen: if on("nitidez") { fx.sharpen } else { 0.0 },
            blur: if on("desenfoque") { fx.blur } else { 0.0 },
            pixelate: if on("pixelado") { fx.pixelate as f32 } else { 0.0 },
            scroll: if on("desplazar") { fx.scroll } else { [0.0; 2] },
            lut: fx.lut.as_ref().filter(|l| on("lut") && l.amount > 0.0).and_then(|l| {
                render::load_lut(device, &l.path).map(|t| (t, l.amount)).inspect_err(|e| warn!("lienzo {label}: LUT omitida: {e}")).ok()
            }),
            mask: fx.mask.as_ref().filter(|_| on("mascara")).and_then(|m| {
                render::load_image(device, &m.path).map(|t| (t, m.luma)).inspect_err(|e| warn!("lienzo {label}: máscara omitida ({}): {e}", m.path)).ok()
            }),
            blend: match fx.blend {
                B::Normal => render::Blend::Normal,
                B::Add => render::Blend::Add,
                B::Multiply => render::Blend::Multiply,
                B::Screen => render::Blend::Screen,
                B::Subtract => render::Blend::Subtract,
                B::Lighten => render::Blend::Lighten,
                B::Darken => render::Blend::Darken,
            },
        }
    }

    fn effects(&self) -> render::Effects<'_> {
        render::Effects {
            color_key: self.color_key,
            luma_key: self.luma_key,
            sharpen: self.sharpen,
            blur: self.blur,
            pixelate: self.pixelate,
            scroll: self.scroll,
            lut: self.lut.as_ref().map(|(t, a)| (t, *a)),
            mask: self.mask.as_ref().map(|(t, l)| (t, *l)),
            wipe: None,
            blend: self.blend,
        }
    }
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
    let words: Vec<&str> = line.split_whitespace().collect();
    // capa-colocar <escena> <lienzo> <nº> <x> <y> <ancho> <alto> <opacidad %> <rotación °>: todo a la vez (el final de `animar`)
    if words.first() == Some(&"capa-colocar") {
        const USE: &str = "uso: capa-colocar <escena> <lienzo> <nº> <x> <y> <ancho> <alto> <opacidad 0-100> <rotación>";
        let [_, scene, canvas, i, x, y, w, h, op, rot] = words[..] else { return Err(USE.into()) };
        let int = |v: &str| v.parse::<i32>().map_err(|_| USE);
        let num = |v: &str| v.parse::<f32>().ok().filter(|v| v.is_finite()).ok_or(USE);
        let (rect, opacity, rotation) = (msa_core::Rect { x: int(x)?, y: int(y)?, w: int(w)?, h: int(h)? }, num(op)? / 100.0, num(rot)?);
        if !(0.0..=1.0).contains(&opacity) || rect.w <= 0 || rect.h <= 0 {
            return Err(USE.into());
        }
        let mut scenes = cfg.scenes.clone();
        let l = scenes.iter_mut().find(|s| s.id == scene).and_then(|s| s.layers.get_mut(canvas)?.get_mut(i.parse::<usize>().ok()?));
        let l = l.ok_or(format!("no existe la capa {i} del lienzo «{canvas}» en la escena «{scene}»"))?;
        (l.rect, l.opacity, l.rotation) = (Some(rect), opacity, rotation);
        return Ok(Action::SetScenes { scenes, active: cfg.active_scene.clone() });
    }
    // escena-transicion <escena> <tipo|general> [ms] [archivo] (ESC-07)
    if let Some(rest) = line.trim().strip_prefix("escena-transicion ") {
        let (scene, rest) = rest.trim().split_once(char::is_whitespace).ok_or("uso: escena-transicion <escena> <tipo|general> [ms] [archivo]")?;
        let mut scenes = cfg.scenes.clone();
        let s = scenes.iter_mut().find(|s| s.id == scene).ok_or_else(|| cfg.scene(scene).map(drop).unwrap_err())?;
        s.transition = parse_transition(rest)?;
        return Ok(Action::SetScenes { scenes, active: cfg.active_scene.clone() });
    }
    // capa-camara <auto|ANCHOxALTO@FPS> [nombre de la cámara]: el modo de las capas de esa cámara (un dispositivo
    // abierto va a un solo modo); si ninguna es de esa cámara, o sin nombre, todas las capas de cámara (como antes)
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
        let own = device.is_some() && cfg.scenes.iter().flat_map(|s| s.layers.values().flatten()).any(|l| matches!(&l.source, Visual::Webcam { device: d, .. } if cfg.webcam_device(d) == device));
        for l in scenes.iter_mut().flat_map(|s| s.layers.values_mut().flatten()) {
            if let Visual::Webcam { device: d, .. } = &l.source
                && (!own || cfg.webcam_device(d) == device)
            {
                (l.source, any) = (Visual::Webcam { device: device.clone(), mode }, true);
            }
        }
        if !any {
            return Err("no hay ninguna capa de cámara".into());
        }
        return Ok(Action::SetScenes { scenes, active: cfg.active_scene.clone() });
    }
    const USE: &str = "uso: escena-nueva <nombre> | escena-duplicar <escena> <nombre> | escena-renombrar <escena> <nombre> | escena-mover <escena> arriba|abajo | escena-borrar <escena> | escena-carpeta <escena> [carpeta] | capa-nueva <escena> <lienzo> pantalla <n>|ventana <proceso.exe>|juego|webcam|web <url>|color <#RRGGBB>|imagen <ruta>|video <ruta>|escena <nombre>|texto <texto> | capa-mover <escena> <lienzo> <nº> arriba|abajo | capa-quitar <escena> <lienzo> <nº> | capa-cambiar <escena> <lienzo> <nº> <tipo> <valor> | capa-nombre <escena> <lienzo> <nº> [nombre]";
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
        "escena-nueva" => scenes.push(msa_core::Scene { id: a.into(), layers: Default::default(), volumes: Default::default(), folder: None, transition: None }),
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
        // escena-carpeta <escena> [carpeta]: sin carpeta, la saca de la suya (ESC-05)
        "escena-carpeta" => {
            let i = at(&scenes, a)?;
            scenes[i].folder = line.trim().splitn(3, char::is_whitespace).nth(2).map(str::trim).filter(|f| !f.is_empty()).map(String::from);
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
        // capa-copiar-filtros / capa-copiar-transformacion <escena> <lienzo> <nº> <escena destino> <lienzo destino> <nº destino>:
        // pegar en otra capa sus filtros (color, croma, marco y los de vídeo) o su posición, tamaño, recorte, giro y ajuste
        "capa-copiar-filtros" | "capa-copiar-transformacion" => {
            let usage = format!("uso: {cmd} <escena> <lienzo> <nº> <escena destino> <lienzo destino> <nº destino>");
            let canvas = b.ok_or(usage.clone())?;
            let rest: Vec<&str> = words.flat_map(str::split_whitespace).collect();
            let (Some(n), Some(to_scene), Some(to_canvas), Some(m)) = (rest.first().and_then(|v| v.parse::<usize>().ok()), rest.get(1), rest.get(2), rest.get(3).and_then(|v| v.parse::<usize>().ok())) else { return Err(usage) };
            let from = scenes[at(&scenes, a)?].layers.get(canvas).and_then(|l| l.get(n)).cloned().ok_or(format!("no hay capa {n} en «{a}» / «{canvas}»"))?;
            let j = at(&scenes, to_scene)?;
            let to = scenes[j].layers.get_mut(*to_canvas).and_then(|l| l.get_mut(m)).ok_or(format!("no hay capa {m} en «{to_scene}» / «{to_canvas}»"))?;
            if cmd == "capa-copiar-filtros" {
                (to.color, to.key, to.frame, to.fx) = (from.color, from.key, from.frame, from.fx);
            } else {
                (to.rect, to.crop, to.rotation, to.flip, to.stretch, to.fill) = (from.rect, from.crop, from.rotation, from.flip, from.stretch, from.fill);
            }
        }
        "capa-nueva" | "capa-mover" | "capa-quitar" | "capa-texto" | "capa-repetir" | "capa-aleatorio" | "capa-fundido" | "capa-cambiar" | "capa-nombre" => {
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
                    // una cámara o capturadora por su nombre
                    "webcam" if !arg.is_empty() => Visual::Webcam { device: Some(arg.into()), mode: None },
                    // sin nombre, la capa nueva usa la misma que las demás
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
                    // varios archivos separados por «|» (no puede ir en una ruta): una lista de reproducción
                    "video" if !arg.is_empty() => {
                        let mut files = paths_arg(arg).into_iter();
                        Visual::Media { path: files.next().ok_or(USE)?, repeat: true, more: files.collect(), shuffle: false }
                    }
                    // pase <segundos> <carpeta o imagen>|<…>: presentación de imágenes
                    "pase" if !arg.is_empty() => {
                        let (secs, list) = arg.split_once(' ').ok_or("uso: pase <segundos> <carpeta o imágenes separadas por |>")?;
                        Visual::Slideshow { paths: paths_arg(list), seconds: secs.parse().map_err(|_| "uso: pase <segundos> <carpeta o imágenes separadas por |>")?, shuffle: false, fade: true }
                    }
                    "texto-archivo" if !arg.is_empty() => Visual::Text { text: String::new(), font: "Segoe UI".into(), size: 64.0, color: "#FFFFFF".into(), bold: false, file: Some(arg.trim_matches('"').into()) },
                    "escena" if !arg.is_empty() => {
                        if arg == a {
                            return Err("una escena no puede mostrarse dentro de sí misma".into());
                        }
                        cfg.scene(arg)?;
                        Visual::Scene { scene: arg.into() }
                    }
                    "texto" if !arg.is_empty() => Visual::Text { text: arg.into(), font: "Segoe UI".into(), size: 64.0, color: "#FFFFFF".into(), bold: false, file: None },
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
                    let rect = matches!(source, Visual::Text { .. } | Visual::Image { .. } | Visual::Slideshow { .. } | Visual::Color { .. }).then(|| msa_core::Rect { x: w / 4, y: h / 4, w: w / 2, h: h / 2 });
                    layers.push(msa_core::Layer { source, rect, opacity: 1.0, crop: None, rotation: 0.0, flip: false, locked: false, hidden: false, color: None, key: None, frame: None, stretch: false, fill: false, fx: Default::default(), name: None });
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
                        // la lista y la presentación guardan sus opciones
                        (Visual::Media { repeat, shuffle, .. }, Visual::Media { repeat: r, shuffle: s, .. }) => (*r, *s) = (*repeat, *shuffle),
                        (Visual::Slideshow { shuffle, fade, .. }, Visual::Slideshow { shuffle: s, fade: f, .. }) => (*s, *f) = (*shuffle, *fade),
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
                "capa-repetir" | "capa-aleatorio" | "capa-fundido" => {
                    let i = n()?;
                    let on = matches!(rest.get(1).map(|v| v.trim()), Some("si" | "sí"));
                    match (cmd, &mut layers[i].source) {
                        ("capa-repetir", Visual::Media { repeat, .. }) => *repeat = on,
                        ("capa-aleatorio", Visual::Media { shuffle, .. } | Visual::Slideshow { shuffle, .. }) => *shuffle = on,
                        ("capa-fundido", Visual::Slideshow { fade, .. }) => *fade = on,
                        ("capa-fundido", _) => return Err("esa capa no es una presentación".into()),
                        _ => return Err("esa capa no es un vídeo ni una presentación".into()),
                    }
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
    if cmd.starts_with("escena-") && !matches!(cmd, "escena-mover" | "escena-borrar" | "escena-carpeta") {
        // un nombre que ya existe lo rechaza validate(); aquí solo el mensaje más claro
        let id = if cmd == "escena-nueva" { a } else { b.unwrap_or("") };
        if cfg.scenes.iter().any(|s| s.id == id) {
            return Err(format!("ya hay una escena «{id}»"));
        }
    }
    Ok(Action::SetScenes { scenes, active })
}

/// «C:\a.mp4|C:\b.mp4» → los archivos (sin comillas ni huecos vacíos).
fn paths_arg(arg: &str) -> Vec<String> {
    arg.split('|').map(|p| p.trim().trim_matches('"').to_string()).filter(|p| !p.is_empty()).collect()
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
        Visual::Media { path, more, shuffle, .. } => format!("video {}", media_shown(&media_key(path, more, *shuffle))),
        Visual::Slideshow { paths, .. } => format!("presentación {}", paths.first().map_or(String::new(), |p| Path::new(p).file_name().map_or(p.clone(), |f| f.to_string_lossy().into_owned()))),
        Visual::Scene { scene } => format!("escena {scene}"),
        Visual::Text { file: Some(f), .. } => format!("texto «{}»", Path::new(f).file_name().map_or(f.clone(), |n| n.to_string_lossy().into_owned())),
        Visual::Text { text, .. } => format!("texto «{}»", text.chars().take(20).collect::<String>()),
    }
}

/// Las capas de la escena en el aire, también las de las escenas que muestra dentro.
fn on_air(cfg: &Config) -> impl Iterator<Item = &msa_core::Layer> {
    scene_layers_of(cfg, &cfg.active_scene)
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
    /// Otro archivo de la lista: +1 siguiente, -1 anterior.
    Skip(i64),
}

/// `video <escena> <lienzo> <nº> pausa|seguir|reiniciar|ir <s>` → el vídeo (por su clave) y qué hacer.
fn media_command(cfg: &Config, line: &str) -> Result<(String, MediaOp), String> {
    const USE: &str = "uso: video <escena> <lienzo> <nº> pausa|seguir|reiniciar|siguiente|anterior|ir <segundos>";
    let w: Vec<&str> = line.split_whitespace().collect();
    let (Some(scene), Some(canvas), Some(n), Some(op)) = (w.get(1), w.get(2), w.get(3).and_then(|v| v.parse::<usize>().ok()), w.get(4)) else { return Err(USE.into()) };
    let layer = cfg.scene(scene)?.layers.get(*canvas).and_then(|l| l.get(n)).ok_or(format!("no hay capa {n} en «{scene}» / «{canvas}»"))?;
    let Visual::Media { path, more, shuffle, .. } = &layer.source else { return Err("esa capa no es un vídeo".into()) };
    let op = match *op {
        "siguiente" => MediaOp::Skip(1),
        "anterior" => MediaOp::Skip(-1),
        "pausa" => MediaOp::Pause,
        "seguir" => MediaOp::Resume,
        "reiniciar" => MediaOp::Seek(0),
        "ir" => MediaOp::Seek((w.get(5).and_then(|v| v.parse::<f64>().ok()).filter(|s| *s >= 0.0).ok_or(USE)? * 1000.0) as u64),
        _ => return Err(USE.into()),
    };
    Ok((media_key(path, more, *shuffle), op))
}

/// Un vídeo de archivo (o su lista) en la lista de fotogramas (comparte el camino de dibujo con las páginas web).
/// Los archivos van separados por U+0001, que no sale en una ruta.
fn media_key(path: &str, more: &[String], shuffle: bool) -> String {
    let mut k = format!("archivo {path}");
    for m in more {
        k.push('\u{1}');
        k.push_str(m);
    }
    if shuffle {
        k.push_str("\u{1}*");
    }
    k
}

fn media_shown(key: &str) -> String {
    let key = key.strip_prefix("archivo ").unwrap_or(key);
    let mut parts = key.split('\u{1}').filter(|p| *p != "*");
    let path = parts.next().unwrap_or("");
    let name = Path::new(path).file_name().map_or(path.to_string(), |f| f.to_string_lossy().into_owned());
    match parts.count() {
        0 => name,
        n => format!("{name} (+{n})"),
    }
}

/// `contador <nombre> +N|-N|N|quitar` → el contador con su valor nuevo (`+`/`-`: sumar o restar; sin signo: poner).
fn counter_action(cfg: &Config, line: &str) -> Result<Action, String> {
    const USE: &str = "uso: contador <nombre> +1|-1|<número>|0|quitar";
    let w: Vec<&str> = line.split_whitespace().collect();
    let (Some(name), Some(op), None) = (w.get(1), w.get(2), w.get(3)) else { return Err(USE.into()) };
    let now = cfg.counters.get(*name).copied().unwrap_or(0);
    let value = match *op {
        "quitar" => None,
        _ => {
            let n: i64 = op.trim_start_matches('+').parse().map_err(|_| USE)?;
            Some(if op.starts_with(['+', '-']) { now.saturating_add(n) } else { n })
        }
    };
    Ok(Action::SetCounter { name: name.to_string(), value })
}

/// Cámara de las capas sin dispositivo cuando ninguna dice cuál (la primera de Windows).
const CAM_DEFAULT: &str = "webcam";

/// Una cámara en la lista de fotogramas, por el dispositivo que dice su capa.
fn cam_key(device: &Option<String>) -> String {
    device.as_ref().map_or(CAM_DEFAULT.into(), |d| format!("webcam {d}"))
}

/// Una cámara o capturadora abierta (o abriéndose) y lo que se pidió.
struct Cam {
    device: Option<String>,
    mode: Option<[u32; 3]>,
    cam: Option<capture::Webcam>,
    slot: Arc<FrameSlot>,
    pending: bool,
    warned: bool,
    failed: Instant,
}

/// Un texto con variables o de archivo en la lista de fotogramas: su contenido y estilo enteros.
fn text_key(v: &Visual) -> String {
    format!("texto {v:?}")
}

/// Lo que cambia los textos en este segundo (lo que pide `msa_core::TextVars`, ya sin préstamos).
struct TextTick {
    now: [u32; 6],
    live_secs: Option<u64>,
    rec_secs: Option<u64>,
    fps: u32,
    scene: String,
    counters: std::collections::BTreeMap<String, i64>,
}

/// Los textos que usan las escenas (clave, capa) y lo que vale cada variable en este segundo.
type TextJob = (Vec<(String, Visual)>, TextTick);
/// Un texto leído de archivo: la fecha de modificación con que se leyó y su contenido.
type FileText = (Option<std::time::SystemTime>, String);
/// Una presentación: (imagen actual, desde cuándo se ve, la anterior).
type SlideState = (Option<Texture>, Instant, Option<Texture>);

/// La hora local (año, mes, día, hora, minuto, segundo).
fn local_now() -> [u32; 6] {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond].map(u32::from)
}

/// El hilo de los textos dinámicos: cada segundo recibe los que usan las escenas y lo que vale cada variable,
/// relee los archivos cuya fecha cambió y dibuja con DirectWrite solo los que cambiaron (el reloj nunca espera).
/// Acaba cuando el motor suelta el emisor.
fn spawn_texts(device: SendDevice) -> (mpsc::Sender<TextJob>, mpsc::Receiver<(String, Texture)>) {
    let (tx, rx) = mpsc::channel::<TextJob>();
    let (out_tx, out_rx) = mpsc::channel();
    thread::spawn(move || {
        let device = device;
        // por clave: lo último dibujado y el archivo leído (fecha, contenido)
        let mut last: std::collections::HashMap<String, (Option<String>, Option<FileText>)> = std::collections::HashMap::new();
        while let Ok((want, t)) = rx.recv() {
            last.retain(|k, _| want.iter().any(|w| &w.0 == k));
            let vars = msa_core::TextVars { now: t.now, live_secs: t.live_secs, rec_secs: t.rec_secs, fps: t.fps, scene: &t.scene, counters: &t.counters };
            for (key, v) in want {
                let Visual::Text { text, font, size, color, bold, file } = v else { continue };
                let entry = last.entry(key.clone()).or_default();
                let raw = match &file {
                    Some(f) => {
                        let modified = std::fs::metadata(f).and_then(|m| m.modified()).ok();
                        if entry.1.as_ref().is_none_or(|c| c.0 != modified) {
                            let text = std::fs::read(f).map(|b| String::from_utf8_lossy(&b).trim_start_matches('\u{feff}').trim_end().to_string());
                            if let Err(e) = &text
                                && entry.1.is_none()
                            {
                                warn!("no se puede leer el texto de {f}: {e} (se mira cada segundo)");
                            }
                            entry.1 = Some((modified, text.unwrap_or_default()));
                        }
                        entry.1.as_ref().unwrap().1.clone()
                    }
                    None => text,
                };
                let s = msa_core::expand_text(&raw, &vars);
                if entry.0.as_ref() == Some(&s) {
                    continue;
                }
                match render::render_text(&device.0, &s, &font, size, parse_color(&color).unwrap_or([1.0; 4]), bold) {
                    Ok(tex) => {
                        entry.0 = Some(s);
                        if out_tx.send((key, tex)).is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        warn!("no se pudo dibujar el texto: {e}");
                        entry.0 = Some(s);
                    }
                }
            }
        }
    });
    (tx, out_rx)
}

/// Una presentación de imágenes en la lista de fotogramas: su configuración entera.
fn slide_key(v: &Visual) -> String {
    format!("pase {v:?}")
}

/// La imagen anterior de una presentación (la que se ve debajo durante el fundido).
fn slide_prev(key: &str) -> String {
    format!("{key} antes")
}

/// Segundos del fundido entre imágenes.
const SLIDE_FADE: f32 = 1.0;

/// Una presentación en su propio hilo: carga cada imagen (y precarga la siguiente) sin frenar el reloj, que
/// solo dibuja la actual y, mientras dura el fundido, la anterior debajo.
struct Slides {
    /// (imagen actual, desde cuándo se ve, la anterior)
    state: Arc<Mutex<SlideState>>,
    stop: Arc<AtomicBool>,
    prev_key: String,
    fade: bool,
}

impl Slides {
    fn start(device: SendDevice, paths: Vec<String>, seconds: u32, shuffle: bool, fade: bool, prev_key: String) -> Self {
        let state = Arc::new(Mutex::new((None, Instant::now(), None)));
        let stop = Arc::new(AtomicBool::new(false));
        let (st, s) = (state.clone(), stop.clone());
        thread::spawn(move || {
            let device = device;
            let wait = |d: Duration| {
                let end = Instant::now() + d;
                while Instant::now() < end && !s.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(100));
                }
                !s.load(Ordering::Relaxed)
            };
            let mut deck = Deck { paths, shuffle, files: Vec::new(), order: Vec::new(), pos: 0, warned: false };
            let (mut ready, mut shown) = (deck.next(&device.0), false);
            while !s.load(Ordering::Relaxed) {
                if let Some(t) = ready.take() {
                    let mut g = st.lock().unwrap();
                    let old = g.0.replace(t);
                    (g.1, g.2, shown) = (Instant::now(), old, true);
                } else if !shown && !deck.warned {
                    warn!("presentación sin imágenes que abrir ({}): lo reintento cada 5 s", deck.paths.join(", "));
                    deck.warned = true;
                }
                // la siguiente se precarga mientras se ve esta; con una sola imagen, esa se queda
                if deck.files.len() > 1 || !shown {
                    ready = deck.next(&device.0);
                }
                if !wait(Duration::from_secs(if shown { seconds.max(1) } else { 5 } as u64)) {
                    return;
                }
                if ready.is_none() && shown {
                    // ¿trae la carpeta más imágenes ahora?
                    deck.relist();
                    if deck.files.len() > 1 {
                        ready = deck.next(&device.0);
                    }
                }
            }
        });
        Self { state, stop, prev_key, fade }
    }
}

/// La lista de una presentación y por dónde va.
struct Deck {
    paths: Vec<String>,
    shuffle: bool,
    files: Vec<String>,
    order: Vec<usize>,
    pos: usize,
    warned: bool,
}

impl Deck {
    /// Vuelve a leer las carpetas (así salen las imágenes nuevas) y empieza otra vuelta.
    fn relist(&mut self) {
        self.files = msa_core::slideshow_files(&self.paths);
        self.order = (0..self.files.len()).collect();
        if self.shuffle {
            capture::shuffle(&mut self.order);
        }
        self.pos = 0;
    }

    /// La siguiente imagen que se pueda abrir (las que fallan se saltan con un aviso); al acabar, otra vuelta.
    fn next(&mut self, device: &ID3D11Device) -> Option<Texture> {
        for _ in 0..2 {
            if self.pos >= self.order.len() {
                self.relist();
            }
            while self.pos < self.order.len() {
                let path = &self.files[self.order[self.pos]];
                self.pos += 1;
                match render::load_image(device, path) {
                    Ok(t) => return Some(t),
                    Err(e) if !self.warned => {
                        warn!("presentación: no se pudo abrir {path}: {e}");
                        self.warned = true;
                    }
                    Err(_) => {}
                }
            }
        }
        None
    }
}

impl Drop for Slides {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Una página web abierta se identifica por tamaño y dirección: «1920x1080 https://…».
fn web_key(url: &str, w: u32, h: u32) -> String {
    format!("{w}x{h} {url}")
}

/// La clave de una página para el log, sin el token de la dirección.
fn web_shown(key: &str) -> String {
    key.split_once(' ').map_or("…".into(), |(size, url)| format!("{} ({size})", msa_core::mask_url(url)))
}

/// Último fotograma de cada fuente que cambia: (clave, textura, opacidad extra).
type Frames<'a> = [(&'a str, Option<Texture>, f32)];

fn frame<'a>(frames: &'a Frames, key: &str) -> Option<(&'a Texture, f32)> {
    frames.iter().find(|(k, ..)| *k == key).and_then(|(_, t, a)| t.as_ref().map(|t| (t, *a)))
}

/// Las capas de `scene` en un lienzo, con el último fotograma de capturas, cámaras, webs, vídeos, textos y
/// presentaciones. Antes compone las escenas que lleva dentro, cada una en su textura.
fn scene_layers<'a>(comp: &Compositor, scenes: &'a [(String, Vec<PreparedLayer>)], scene: &str, frames: &'a Frames) -> Vec<(usize, Layer<'a>)> {
    for l in scenes.iter().find(|(id, _)| id == scene).into_iter().flat_map(|(_, layers)| layers) {
        if let Content::Nested(sub, t) = &l.content {
            // shortcut: un solo nivel (lo anidado dentro de lo anidado no se dibuja; así tampoco hay bucles); anidar más si se pide
            let inner: Vec<Layer> = flat_layers(scenes, sub, frames).into_iter().map(|x| x.1).collect();
            if let Err(e) = comp.draw(t, [0.0; 4], &inner) {
                warn!("no se pudo componer la escena «{sub}» dentro de «{scene}»: {e}");
            }
        }
    }
    flat_layers(scenes, scene, frames)
}

fn flat_layers<'a>(scenes: &'a [(String, Vec<PreparedLayer>)], scene: &str, frames: &'a Frames) -> Vec<(usize, Layer<'a>)> {
    let fitted = |l: &'a PreparedLayer, t: &'a Texture| {
        let crop = crop_rect(t.size, l.crop);
        l.layer(t, crop, l.dest(crop))
    };
    scenes
        .iter()
        .find(|(id, _)| id == scene)
        .into_iter()
        .flat_map(|(_, layers)| layers)
        .flat_map(|l| {
            let (below, main) = match &l.content {
                Content::Capture(key) | Content::Webcam(key) => (None, frame(frames, key).map(|(g, _)| Layer { opaque: true, ..fitted(l, g) })),
                Content::Web(key) => (None, frame(frames, key).map(|(t, _)| fitted(l, t))),
                // la anterior debajo mientras dura el fundido, y la nueva encima apareciendo
                Content::Slides(key, prev) => (
                    frame(frames, prev).map(|(t, _)| fitted(l, t)),
                    frame(frames, key).map(|(t, a)| {
                        let x = fitted(l, t);
                        Layer { opacity: x.opacity * a, ..x }
                    }),
                ),
                // el texto, a su tamaño y centrado (como el fijo), aunque cambie de ancho
                Content::Text(key) => (None, frame(frames, key).map(|(t, _)| {
                    let crop = crop_rect(t.size, l.crop);
                    l.layer(t, crop, if l.stretch { l.area } else { center_in(rect_size(crop), l.area) })
                })),
                Content::Fixed(t, dest) => (None, Some(l.layer(t, crop_rect(t.size, l.crop), *dest))),
                Content::Nested(sub, t) => (None, (sub != scene).then(|| fitted(l, t))),
            };
            [below, main].into_iter().flatten().map(|x| (l.index, x))
        })
        .collect()
}

/// Escalado + NV12 + H.264 (o HEVC/AV1) con unos ajustes concretos.
struct Enc {
    size: (u32, u32),
    fps: u32,
    /// Bitrate pedido (el del perfil): con él se buscan los destinos iguales.
    kbps: u32,
    /// El códec que se pidió (si la GPU no lo tiene, `enc.codec` es H.264): con él se buscan los destinos iguales.
    asked: VideoCodec,
    /// Bitrate puesto ahora en el codificador (MUL-13/15) y por qué es menor que `kbps`.
    applied: u32,
    why: Option<&'static str>,
    conv: Nv12Converter,
    ring: Vec<ID3D11Texture2D>,
    enc: H264Encoder,
    frames: u64,
    /// Parámetros del codificador (SPS/PPS, VPS en HEVC, sequence header en AV1): un destino que empieza a mitad
    /// los necesita antes de su primer clave.
    header: Vec<u8>,
    /// De grabaciones: no se comparte con emisiones, que el bitrate adaptativo bajaría también a la grabación.
    recording: bool,
}

impl Enc {
    fn new(device: &ID3D11Device, size: (u32, u32), fps: u32, kbps: u32, codec: VideoCodec, quality: bool) -> Result<Self, Box<dyn std::error::Error>> {
        let (w, h) = size;
        let busy = |e: windows::core::Error| format!("no se pudo crear el codificador {w}x{h} {fps} FPS {kbps} kbps ({}): la GPU admite pocos a la vez; iguala los ajustes de algunos destinos", e.message());
        let enc = match H264Encoder::with_codec(device, w, h, fps, kbps, codec) {
            Ok(e) => e,
            // sin codificador de ese códec: se avisa y va en H.264
            Err(e) if codec != VideoCodec::H264 => {
                warn!("{}: {}; se usa H.264", codec.label(), e.message());
                H264Encoder::new(device, w, h, fps, kbps).map_err(busy)?
            }
            Err(e) => return Err(busy(e).into()),
        };
        Ok(Self {
            size,
            fps,
            kbps,
            asked: codec,
            applied: kbps,
            why: None,
            // el procesador de vídeo escala del tamaño del lienzo al de salida en la misma pasada
            conv: Nv12Converter::new(device, w, h, quality)?,
            ring: (0..RING).map(|_| create_nv12(device, w, h)).collect::<Result<_, _>>()?,
            enc,
            frames: 0,
            header: Vec::new(),
            recording: false,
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
fn fan_out(p: &Packet, codec: VideoCodec, (lane, enc): (usize, usize), header: &mut Vec<u8>, dests: &mut [Dest]) {
    if header.is_empty() && p.keyframe {
        *header = output::video::param_sets(codec, p.data);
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
    /// Lienzo, perfil (kbps, altura, fps) y códec con que se preparó: si cambian se rehace (emitiendo, se
    /// reconecta con el nuevo).
    made_with: (String, Option<u32>, Option<u32>, Option<u32>, VideoCodec),
    /// Bitrate adaptativo (MUL-13; None = apagado), prioridad (MUL-14) y si al pararlo se corta el delay (DEL-12).
    adaptive: Option<dest::Adaptive>,
    priority: u8,
    cut_on_stop: bool,
    /// Descartes hasta el último segundo (para ver si hubo nuevos).
    last_dropped: u64,
    /// Grabación: dividir cada (minutos, MB), 0 = no; se aplica al iniciarla.
    split: (u32, u32),
    /// Grabación en pausa (GRA-07).
    paused: bool,
    /// La inició «Iniciar transmisión» (GRA-14): se para con la última emisión.
    with_stream: bool,
    /// El audio va este tiempo por delante (`video.audio_lead_ms`): compensa la cola anti-tirones, el retardo
    /// del AAC y la latencia de la captura (medido +37 y +40 ms en GTX 1660 Super con `revisar … sincro`).
    lead_ms: u64,
}

/// Las líneas de `estado`: motor, sistema y una por destino (en su orden).
fn status_lines(last_sec: &Second, late: u32, gpu: &Mutex<Option<stats::Gpu>>, dests: &[Dest], lanes: &[Lane]) -> Vec<String> {
    let mut out = Vec::new();
    let (ws, _) = memory_mb();
    let g = gpu.lock().unwrap().map_or("sin datos".into(), |g| {
        let temp = g.temp_c.map_or("temperatura no disponible".into(), |t| format!("temperatura (zona ACPI) {t:.0} °C"));
        format!("3D {:.0} %, codificador {:.0} % | {temp}", g.render, g.encode)
    });
    // GAM-10: ritmo del juego medido por la captura
    let pace = last_sec.pacing.map_or(String::new(), |p| format!(", 1 % low {:.0}, variación {:.1} ms{}", p.low1, p.jitter_ms, if p.irregular() { " ⚠ irregular" } else { "" }));
    out.push(format!(
        "motor: {} FPS (juego {} FPS{pace}), {} tarde (total {late}), composición + codificación {:.1} ms de media, peor {:.1} ms",
        last_sec.ticks,
        last_sec.captured,
        last_sec.late,
        last_sec.busy.as_secs_f64() * 1000.0 / last_sec.ticks.max(1) as f64,
        last_sec.worst.as_secs_f64() * 1000.0
    ));
    let vram = last_sec.vram_mb.map_or(String::new(), |v| format!(" | VRAM de la app {v:.0} MB"));
    out.push(format!("sistema: GPU (todo el equipo) {g} | CPU del equipo {:.0} %, de la app {:.1} % de un núcleo | RAM {ws:.0} MB{vram}", last_sec.sys_cpu, last_sec.cpu));
    for d in dests {
        let e = &lanes[d.lane].encs[d.enc];
        let s = d.stats();
        let up = d.up_since.map_or(String::new(), |t| {
            let secs = t.elapsed().as_secs();
            format!(" {}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
        });
        let codec = if e.enc.codec == VideoCodec::H264 { String::new() } else { format!(" {}", e.enc.codec.name().to_uppercase()) };
        let mut line = format!("{} ({} {}x{} {} FPS{codec}) → {}: {}{up}", d.id, lanes[d.lane].label, e.size.0, e.size.1, e.fps, d.shown, d.state());
        if d.out.is_some() && d.replay_secs == 0 {
            line += &format!(", {:.0} kbps, {} descartados", d.kbps_now, s.dropped);
            if let Some(why) = e.why {
                line += &format!(", bajado a {} kbps {why}", e.applied);
            }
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
    // STA-16: lo enviado a las plataformas en esta sesión (sin las grabaciones); va al final, tras una línea por destino
    let sent: u64 = dests.iter().filter(|d| !d.records()).map(|d| d.stats().bytes).sum();
    if sent > 0 {
        out.push(format!("enviado a las plataformas: {:.1} MB", sent as f64 / 1e6));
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
    /// CPU de todo el equipo en % y memoria de vídeo de la app en MB (si Windows la da).
    sys_cpu: f64,
    vram_mb: Option<f64>,
    /// Fotogramas nuevos del juego (WGC solo entrega cuando la imagen cambia, como mucho uno por refresco del monitor).
    captured: u32,
    /// Ritmo de los fotogramas del juego en los últimos 5 s (GAM-10).
    pacing: Option<stats::Pacing>,
}

/// Espera antes del reintento n: 2, 4, 8, 16 y luego 30 s.
fn backoff(retries: u32) -> Duration {
    Duration::from_secs((2u64 << retries.min(4)).min(30))
}

impl Dest {
    fn new(id: String, lane: usize, url: String, outs: std::ops::Range<usize>, track_names: Vec<String>) -> Self {
        let shown = if url.starts_with("rtmp") { mask_key(&url) } else { url.clone() };
        Self { id, lane, enc: 0, url, shown, out: None, outs, track_names, aacs: Vec::new(), start_ms: 0, audio_frames: Vec::new(), got_key: false, audio_peak: 0, minute_bytes: 0, done: Stats::default(), wanted: false, replay_secs: 0, saves: 0, delay_secs: 0, kbps_now: 0.0, last_bytes: 0, reconnects: 0, up_since: None, retries: 0, retry_at: None, made_with: Default::default(), adaptive: None, priority: 0, cut_on_stop: false, last_dropped: 0, split: (0, 0), paused: false, with_stream: false, lead_ms: 40 }
    }

    fn start(&mut self, lane: &Lane, now_ms: u64) -> Result<(), String> {
        if self.out.is_some() {
            return Err(format!("{} ya está emitiendo", self.id));
        }
        let base = resolve_dest(self.url.clone())?;
        let mut url = base.clone();
        // el replay pone la fecha al guardar: puede guardar muchos archivos en una sesión
        if self.records() {
            // cada grabación en su archivo: nunca se pisa una anterior
            url = dest::dated(&base).map_err(|e| format!("no se pudo crear la carpeta de {base}: {e}"))?;
            self.shown = url.clone();
        }
        let aacs = self.track_names.iter().map(|_| AacEncoder::new(RATE, CHANNELS as u32, AUDIO_KBPS)).collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
        let tracks = aacs.iter().zip(&self.track_names).map(|(a, name)| output::AudioTrack { name: name.clone(), config: a.config().to_vec(), rate: RATE, channels: CHANNELS as u32 }).collect();
        let e = &lane.encs[self.enc];
        let meta = Meta { width: e.size.0, height: e.size.1, fps: e.fps, kbps: e.kbps, audio_rate: RATE, audio_kbps: AUDIO_KBPS, replay_secs: self.replay_secs, delay_secs: self.delay_secs, base, split_minutes: self.split.0, split_mb: self.split.1, codec: e.enc.codec };
        self.out = Some(Output::start(url, self.id.clone(), self.shown.clone(), meta, tracks));
        self.audio_frames = vec![0; aacs.len()];
        (self.aacs, self.start_ms, self.got_key, self.paused) = (aacs, now_ms, false, false);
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
        self.paused = false;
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
            Some(o) if o.stats.lock().unwrap().connected && self.records() && self.paused => "en pausa".into(),
            Some(o) if o.stats.lock().unwrap().connected && self.records() => "grabando".into(),
            Some(o) if o.stats.lock().unwrap().connected => if self.delay_secs > 0 { format!("emitiendo con {} s de delay", self.delay_secs) } else { "emitiendo".into() },
            Some(_) if self.delay_secs > 0 => format!("en delay: empieza {} s después de iniciarse", self.delay_secs),
            Some(_) => "conectando".into(),
        }
    }

    /// Bitrate adaptativo, prioridad y «al parar» según la configuración (en marcha, sin reconectar).
    fn set_options(&mut self, c: &msa_core::Destination, base_kbps: u32) {
        let on = c.adaptive_on() && self.replay_secs == 0;
        if on != self.adaptive.is_some() || self.adaptive.as_ref().is_some_and(|a| a.base != base_kbps) {
            self.adaptive = on.then(|| dest::Adaptive::new(base_kbps));
        }
        (self.priority, self.cut_on_stop) = (c.priority, c.cut_on_stop);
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

    /// Para las automatizaciones (MAC-08): parado, conectando, conectado, caido o reconectando.
    fn link(&self) -> &'static str {
        match &self.out {
            None => "parado",
            Some(o) if o.failed() => "caido",
            Some(o) if o.stats.lock().unwrap().connected => "conectado",
            Some(_) if self.retries > 0 => "reconectando",
            Some(_) => "conectando",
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
                if let Some(ts) = t.checked_sub(self.lead_ms) {
                    out.send(Msg::Audio { track, data: f.to_vec(), ts_ms: ts as u32 });
                }
            })?;
        }
        Ok(())
    }
}

/// La clave de una fuente de captura: «juego» (la de la línea de comandos), «ventana osu!.exe» o «pantalla 0».
/// Las capas de una escena en todos los lienzos, con las de las escenas que lleva dentro (un nivel, como al dibujar).
fn scene_layers_of<'a>(cfg: &'a Config, scene: &str) -> impl Iterator<Item = &'a msa_core::Layer> {
    let own: Vec<&msa_core::Layer> = cfg.scene(scene).ok().into_iter().flat_map(|s| s.layers.values().flatten()).collect();
    let nested: Vec<&msa_core::Layer> = own
        .iter()
        .filter_map(|l| if let Visual::Scene { scene } = &l.source { cfg.scene(scene).ok() } else { None })
        .flat_map(|s| s.layers.values().flatten())
        .collect();
    own.into_iter().chain(nested)
}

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
    /// Instantes de llegada de los fotogramas (100 ns, reloj de la captura) desde la última lectura (GAM-10).
    times: Arc<Mutex<Vec<i64>>>,
}

impl Capture {
    /// `spec`: «ventana <exe>», «monitor <exe>» (el monitor donde está esa ventana) o «pantalla <n>».
    fn start(device: &ID3D11Device, spec: String, fps: u32) -> Self {
        let (slot, stop, times) = (Arc::new(FrameSlot::new(device)), Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Vec::new())));
        let (s, st, tm) = (slot.clone(), stop.clone(), times.clone());
        thread::spawn(move || {
            let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
            let (kind, what) = spec.split_once(' ').unwrap_or((spec.as_str(), ""));
            let start = |target| {
                let (g, tm) = (s.clone(), tm.clone());
                WindowCapture::start(s.device(), target, fps, move |tex, at| {
                    // sin lector (motor parado) no crece sin fin: con 1000 se ha perdido la cuenta igualmente
                    if let Ok(mut v) = tm.lock()
                        && v.len() < 1000
                    {
                        v.push(at);
                    }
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
        Self { slot, stop, counted: 0, times }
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
            Visual::Webcam { device, .. } => Ok(Content::Webcam(cam_key(device))),
            Visual::Web { url, width, height } => Ok(Content::Web(web_key(url, *width, *height))),
            Visual::Media { path, more, shuffle, .. } => Ok(Content::Web(media_key(path, more, *shuffle))),
            Visual::Slideshow { .. } => {
                let k = slide_key(&l.source);
                Ok(Content::Slides(k.clone(), slide_prev(&k)))
            }
            Visual::Text { text, file, .. } if file.is_some() || msa_core::has_vars(text) => Ok(Content::Text(text_key(&l.source))),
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
                ..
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
                adjust: l.color.filter(|_| l.fx.on("color")).map_or(render::NO_ADJUST, |c| [c.brightness, c.contrast, c.saturation, c.gamma]),
                // el color ya se validó al cargar la configuración
                frame: l.frame.as_ref().filter(|_| l.fx.on("marco")).and_then(|f| parse_color(&f.color).ok().map(|c| (f.radius, f.width, c))),
                key: l.key.as_ref().filter(|_| l.fx.on("croma")).and_then(|k| parse_color(&k.color).ok().map(|c| ([c[0], c[1], c[2]], [k.similarity, k.smoothness, k.spill]))),
                fill: l.fill,
                fx: PreparedFx::new(device, label, &l.fx),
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

    fn layer<'a>(&'a self, source: &'a Texture, crop: RECT, dest: RECT) -> Layer<'a> {
        let (crop, dest) = if self.fill { (cover_crop(crop, self.area), self.area) } else { (crop, dest) };
        Layer { source, crop, dest, opacity: self.opacity, opaque: false, rotation: self.rotation, flip: self.flip, adjust: self.adjust, key: self.key, frame: self.frame, fx: self.fx.effects() }
    }
}

/// La parte central de `crop` con la forma de `area`: así la fuente la llena sin deformarse (lo que sobra se recorta).
fn cover_crop(crop: RECT, area: RECT) -> RECT {
    let (cw, ch) = ((crop.right - crop.left) as i64, (crop.bottom - crop.top) as i64);
    let (aw, ah) = ((area.right - area.left).max(1) as i64, (area.bottom - area.top).max(1) as i64);
    if cw * ah > aw * ch {
        let w = (ch * aw / ah).max(1) as i32;
        let left = crop.left + ((cw as i32 - w) / 2);
        RECT { left, right: left + w, ..crop }
    } else {
        let h = (cw * ah / aw).max(1) as i32;
        let top = crop.top + ((ch as i32 - h) / 2);
        RECT { top, bottom: top + h, ..crop }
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
    /// Parar el motor y arrancarlo otra vez con la configuración (sin cerrar la ventana).
    Restart,
    /// `coleccion…`: se traduce a SetCollections con la configuración actual.
    Collection(String),
    /// `probar <destino>`: conecta y publica sin enviar vídeo, para comprobar servidor y clave (MUL-17).
    Test(String),
    /// `prueba-subida <destino>`: mide la subida con la prueba de ancho de banda de Twitch (AUT-06).
    UploadTest(String),
    /// `medir-impacto`: FPS del juego sin vista previa ni codificación, con vista previa y codificando (GAM-09).
    Impact,
    /// Enciende o apaga la vista previa (EST-04): apagada no se copia nada a la CPU.
    Preview(bool),
    Dests,
    /// Para todo y sale (al cerrar la ventana).
    Quit,
    /// Sale del modo seguro: abre las capturas, la webcam, las páginas y los vídeos (NEW-06).
    LoadSources,
    /// Silencia o quita el silencio, según cómo esté (para un solo atajo).
    ToggleMute(String),
    /// Estadísticas del motor, del sistema y de cada destino (STA).
    Status,
    /// Vuelca el Replay Buffer a un archivo.
    SaveReplay,
    /// `pausar|reanudar [grabación|todo]` (GRA-07); sin nombre, todas las grabaciones en marcha.
    Pause(Option<String>, bool),
    /// `marcador [texto]` (GRA-16): en todas las grabaciones en marcha.
    Marker(String),
    /// `remux <archivo.mkv>` (GRA-12): lo copia a .mp4 sin recodificar, en otro hilo.
    Remux(String),
    Start(String),
    /// `parar <destino|todo> [enviar|cortar]` y `cortar <destino|todo>`: con delay pendiente, enviar lo que falta
    /// o cortar ya (DEL-12); sin decirlo, lo que diga el destino.
    Stop(String, Option<bool>),
    /// Opciones de destinos, encendidos, grupos y perfiles de delay: necesitan la configuración (`dest_action`).
    DestCfg(String),
    Undo,
    Redo,
    Snapshot,
    ListApps,
    Levels,
    /// Activa, quita o ajusta (ganancia) un filtro; se traduce a SetFilters con la cadena entera.
    Filter { source: String, name: String, value: String },
    /// Encender, mover, ajustar, copiar o poner un preset de filtros, y mover una fuente: la línea entera (`filters_command`).
    Filters(String),
    /// `solo <fuente>|no`: solo esa fuente por los auriculares (MIX-14); no cambia la emisión ni se guarda.
    Solo(Option<String>),
    /// `escuchar-sin-filtros <fuente> si|no` (FAU-17); no se guarda.
    RawMonitor(String, bool),
    /// Crear, duplicar, renombrar, mover o borrar escenas y añadir, mover o quitar capas: la línea entera,
    /// porque rutas y textos llevan espacios. Se traduce a SetScenes con la lista entera.
    Scenes(String),
    /// `video <escena> <lienzo> <nº> pausa|seguir|reiniciar|ir <s>`: mandos del vídeo que está sonando (no se deshacen).
    Media(String),
    /// `contador <nombre> +1|-1|<n>|0|quitar`: los contadores de los textos (se deshace; vale en atajos).
    Counter(String),
    /// `recargar <escena> <lienzo> <nº>`: vuelve a abrir una página, imagen o vídeo (no se deshace).
    Reload(String),
    /// `destino-perfil <destino> <perfil>`: necesita el lienzo del destino para calcular la altura.
    Profile(String, String),
    /// `atajo <combinación> <comando…>` o `atajo-quitar <combinación>`; se traduce a SetHotkeys.
    Hotkey(String),
    /// `chat twitch|kick <canal>`, `chat-quitar twitch|kick <canal>` o `chat-resaltar [quitar] <palabra>`;
    /// se traduce a SetChat o SetChatHighlight.
    Chat(String),
    /// `chat-mostrar <nº de mensaje>`: lo saca en `/destacado` del chat en pantalla (no se deshace ni se guarda).
    ChatShow(u64),
    /// `auto <nombre> cuando <evento> haz <comando>; <comando>…`, `auto-quitar <nombre>`, `auto-activar <nombre> si|no`.
    Auto(String),
    /// Filtros de vídeo de una capa (`color-key`, `luma`, `nitidez`…, `filtro-capa … si|no`): la línea entera;
    /// se traduce a SetLayerFx con los demás filtros de la capa tal cual.
    Fx(String),
    /// `importar-obs`, `coleccion-importar` o `coleccion-exportar` y el archivo (ESC-12, ESC-04, NEW-09).
    Transfer(String, String),
    /// `escena-plantilla <escena> <nombre>`, `escena-desde-plantilla <plantilla> <nombre>`, `plantilla-borrar <nombre>` (ESC-13).
    Template(String),
    /// `repetir [segundos]` (REP-07): guarda el replay y lo pone en la escena «Repetición».
    Repeat(Option<u32>),
    /// Interno de `repetir`: el replay ya está escrito en ese archivo, a la escena de repetición.
    ReplayShow(String),
    /// `transicion-ya` (TRA-08): en modo estudio, la vista previa sale al aire.
    TransitionNow,
    /// `escena <nombre> <transición> [ms]` (TRA-08): un cambio puntual con otra transición.
    SceneWith(String, TransitionKind, Option<u32>),
    /// `animar …` (DIN-16, DIN-17): se interpola en el reloj y se guarda al acabar.
    Animate(AnimSpec),
}

/// La escena donde `repetir` pone el replay recién guardado.
const REPLAY_SCENE: &str = "Repetición";

/// Lo que hace `repetir` (REP-07) entre tick y tick: esperar al archivo, ponerlo y volver a la escena de antes.
#[derive(Debug, Clone, PartialEq)]
enum Replay {
    Idle,
    /// Se pidió guardar el replay: falta que el archivo quede escrito.
    Waiting { prev: String, secs: Option<u32>, at_ms: u64 },
    /// En el aire; `sought`: ya se saltó a los últimos `secs` segundos.
    Playing { prev: String, secs: Option<u32>, at_ms: u64, sought: bool },
}

#[derive(Debug, PartialEq)]
enum ReplayDo {
    Nothing,
    /// A la escena de repetición con este archivo.
    Show(String),
    /// Saltar a este ms del vídeo.
    Seek(u64),
    /// Acabó: de vuelta a esta escena.
    Back(String),
    Fail(&'static str),
}

impl Replay {
    /// `active`: la escena al aire; `saved`: el archivo si acaba de escribirse; `media`: posición y duración (ms) del
    /// vídeo de la escena de repetición si está abierto.
    fn step(&mut self, active: &str, saved: Option<String>, media: Option<(u64, u64)>, now_ms: u64) -> ReplayDo {
        match std::mem::replace(self, Replay::Idle) {
            Replay::Idle => ReplayDo::Nothing,
            Replay::Waiting { secs, prev, .. } if saved.is_some() => {
                *self = Replay::Playing { prev, secs, at_ms: now_ms, sought: false };
                ReplayDo::Show(saved.unwrap())
            }
            Replay::Waiting { at_ms, .. } if now_ms > at_ms + 20_000 => ReplayDo::Fail("el replay no se guardó en 20 s: no se repite"),
            w @ Replay::Waiting { .. } => {
                *self = w;
                ReplayDo::Nothing
            }
            // se cambió de escena a mano: ya no se vuelve sola
            Replay::Playing { .. } if active != REPLAY_SCENE => ReplayDo::Nothing,
            Replay::Playing { prev, secs, at_ms, sought } => match media {
                // al final (o atascado pasado su final): de vuelta
                Some((pos, dur)) if dur > 0 && (pos + 300 >= dur || now_ms > at_ms + dur + 5_000) => ReplayDo::Back(prev),
                Some((_, dur)) if !sought && secs.is_some_and(|s| (s as u64 * 1000) < dur) => {
                    *self = Replay::Playing { prev, secs, at_ms, sought: true };
                    ReplayDo::Seek(dur - secs.unwrap() as u64 * 1000)
                }
                None if now_ms > at_ms + 10_000 => ReplayDo::Back(prev),
                _ => {
                    *self = Replay::Playing { prev, secs, at_ms, sought };
                    ReplayDo::Nothing
                }
            },
        }
    }
}

/// La escena de repetición con `path`: creada con el vídeo a lienzo entero en cada lienzo si no existe; si existe, sus
/// vídeos pasan a ser ese archivo (lo demás que se le añadiera se queda). Se pone al aire.
fn replay_scene(cfg: &Config, path: &str) -> Action {
    let video = || msa_core::Layer::of(Visual::Media { path: path.into(), repeat: false, more: vec![], shuffle: false });
    let mut scenes = cfg.scenes.clone();
    match scenes.iter_mut().find(|s| s.id == REPLAY_SCENE) {
        Some(sc) => {
            for c in &cfg.canvases {
                let layers = sc.layers.entry(c.id.clone()).or_default();
                match layers.iter_mut().find(|l| matches!(l.source, Visual::Media { .. })) {
                    Some(l) => l.source = Visual::Media { path: path.into(), repeat: false, more: vec![], shuffle: false },
                    None => layers.insert(0, video()),
                }
            }
        }
        None => scenes.push(msa_core::Scene { id: REPLAY_SCENE.into(), layers: cfg.canvases.iter().map(|c| (c.id.clone(), vec![video()])).collect(), volumes: Default::default(), folder: None, transition: None }),
    }
    Action::SetScenes { scenes, active: REPLAY_SCENE.into() }
}

/// `importar-obs` y `coleccion-importar`: la colección del archivo como colección nueva, y el informe.
/// shortcut: lee el archivo en el hilo del reloj (un JSON pequeño); pasarlo a otro hilo si se notan tirones al importar
fn import_command(cfg: &Config, cmd: &str, path: &str) -> Result<(Action, Vec<String>), String> {
    let imp = if cmd == "importar-obs" {
        let text = std::fs::read_to_string(path).map_err(|e| format!("no puedo leer {path}: {e}"))?;
        msa_core::import_obs(&text, msa_core::obs_base_near(Path::new(path)), &cfg.canvases[0])?
    } else {
        msa_core::import_collection(Path::new(path), &cfg.canvases)?
    };
    let mut report = imp.report.clone();
    report.insert(0, format!("Colección «{}» importada: {} escenas", imp.name, imp.scenes.len()));
    Ok((msa_core::add_collection(cfg, imp), report))
}

/// `escena-plantilla <escena> <nombre>` guarda la escena como plantilla; `plantilla-borrar <nombre>` la quita;
/// `escena-desde-plantilla <plantilla> <nombre>` crea una escena (con deshacer). Cambia `templates` si hace falta guardarlas.
fn template_command(cfg: &Config, templates: &mut std::collections::BTreeMap<String, msa_core::Scene>, line: &str) -> Result<Option<Action>, String> {
    const USE: &str = "uso: escena-plantilla <escena> <nombre> | escena-desde-plantilla <plantilla> <nombre> | plantilla-borrar <nombre>";
    let w: Vec<&str> = line.split_whitespace().collect();
    match w[..] {
        ["escena-plantilla", scene, name] => {
            templates.insert(name.into(), msa_core::Scene { folder: None, transition: None, ..cfg.scene(scene)?.clone() });
            Ok(None)
        }
        ["plantilla-borrar", name] => templates.remove(name).map(|_| None).ok_or(format!("no hay plantilla «{name}»")),
        ["escena-desde-plantilla", t, name] => msa_core::scene_from_template(cfg, templates.get(t).ok_or(format!("no hay plantilla «{t}»"))?, name).map(Some),
        _ => Err(USE.into()),
    }
}

/// Qué sale en un destino con la escena al aire (EST-10): las fuentes visibles de su lienzo (de abajo arriba) y el
/// audio que se oye en él.
fn dest_check(cfg: &Config, dest: &msa_core::Destination) -> (Vec<String>, Vec<String>) {
    let layers = cfg.scene(&cfg.active_scene).ok().and_then(|s| s.layers.get(&dest.canvas)).map_or(&[][..], |v| v);
    let video = layers.iter().filter(|l| !l.hidden && l.opacity > 0.0).map(|l| l.name.clone().unwrap_or_else(|| layer_name(&l.source))).collect();
    let audio = cfg.audio.iter().filter(|a| !a.muted && cfg.volume_now(a) > 0.0 && !a.muted_on.iter().any(|m| *m == dest.id || *m == dest.canvas)).map(|a| a.id.clone()).collect();
    (video, audio)
}


/// Lo que pide `animar`: la capa y adónde va (opacidad y rotación, si no se dan, como estén).
#[derive(Debug, PartialEq)]
struct AnimSpec {
    scene: String,
    canvas: String,
    layer: usize,
    rect: msa_core::Rect,
    opacity: Option<f32>,
    rotation: Option<f32>,
    ms: u32,
    smooth: bool,
}

/// Una animación más larga que esto es un error de tecleo.
const MAX_ANIM_MS: u32 = 60_000;

/// `animar <escena> <lienzo> <nº> <x> <y> <ancho> <alto> [opacidad %] [rotación °] <ms> [suave|lineal]`.
fn parse_animate(words: &[&str]) -> Result<AnimSpec, String> {
    const USE: &str = "uso: animar <escena> <lienzo> <nº> <x> <y> <ancho> <alto> [opacidad 0-100] [rotación] <ms> [suave|lineal]";
    let mut w = words.get(1..).unwrap_or(&[]).to_vec();
    let smooth = match w.last().copied() {
        Some(word @ ("lineal" | "suave")) => {
            w.pop();
            word == "suave"
        }
        _ => true,
    };
    if !(8..=10).contains(&w.len()) {
        return Err(USE.into());
    }
    let int = |v: &str| v.parse::<i32>().map_err(|_| USE.to_string());
    let num = |v: &str| v.parse::<f32>().ok().filter(|v| v.is_finite()).ok_or(USE.to_string());
    let rect = msa_core::Rect { x: int(w[3])?, y: int(w[4])?, w: int(w[5])?, h: int(w[6])? };
    if rect.w <= 0 || rect.h <= 0 {
        return Err("animar: el ancho y el alto tienen que ser mayores que 0".into());
    }
    let ms: u32 = w[w.len() - 1].parse().map_err(|_| USE)?;
    if ms > MAX_ANIM_MS {
        return Err(format!("animar: {ms} ms es demasiado (máximo {MAX_ANIM_MS})"));
    }
    let extra = &w[7..w.len() - 1];
    let opacity = extra.first().map(|v| num(v).map(|p| p / 100.0)).transpose()?;
    if opacity.is_some_and(|o| !(0.0..=1.0).contains(&o)) {
        return Err("animar: la opacidad va de 0 a 100".into());
    }
    let rotation = extra.get(1).map(|v| num(v)).transpose()?;
    Ok(AnimSpec { scene: w[0].into(), canvas: w[1].into(), layer: w[2].parse().map_err(|_| USE)?, rect, opacity, rotation, ms, smooth })
}

/// «<tipo|general> [ms] [archivo]» de `escena-transicion` y `transicion-lienzo`; «general» = sin transición propia.
/// Sin archivo, el stinger o el luma usan el de la general.
fn parse_transition(rest: &str) -> Result<Option<Transition>, String> {
    let rest = rest.trim();
    let (kind, rest) = rest.split_once(char::is_whitespace).map_or((rest, ""), |(k, r)| (k, r.trim()));
    if kind == "general" {
        return Ok(None);
    }
    let names: Vec<&str> = TransitionKind::ALL.iter().map(|k| k.name()).collect();
    let kind = TransitionKind::named(kind).ok_or(format!("transición desconocida «{kind}» (hay: general, {})", names.join(", ")))?;
    let (first, more) = rest.split_once(char::is_whitespace).map_or((rest, ""), |(a, b)| (a, b.trim()));
    let (ms, file) = match first.parse::<u32>() {
        Ok(ms) => (ms, more),
        // el stinger dura lo que su vídeo
        Err(_) => (if kind == TransitionKind::Stinger { 0 } else { 300 }, rest),
    };
    let t = Transition { kind, ms, file: file.trim_matches('"').into(), ..Default::default() };
    t.validate()?;
    Ok(Some(t))
}

/// Un stinger abierto en pausa (con su último fotograma) o la imagen de un barrido luma.
enum TransFile {
    Video(capture::MediaFile, Arc<FrameSlot>),
    Image(Texture),
}

/// Archivos que usan las transiciones: se precargan para que cambiar de escena no espere.
fn transition_files(cfg: &Config) -> Vec<String> {
    let own = cfg.canvases.iter().filter_map(|c| c.transition.clone()).chain(cfg.scenes.iter().filter_map(|s| s.transition.clone()));
    let mut v: Vec<String> = own.map(|t| cfg.with_general_file(t)).filter(|t| t.kind.uses_file()).map(|t| t.file).collect();
    // el de la general siempre: `escena <nombre> stinger` lo usa aunque la general sea otra
    v.push(cfg.transition_file.clone());
    v.retain(|f| !f.is_empty());
    v.sort();
    v.dedup();
    v
}

/// Las imágenes van al luma; lo demás se abre como vídeo.
fn is_image_path(path: &str) -> bool {
    let p = path.to_lowercase();
    [".png", ".jpg", ".jpeg", ".bmp", ".gif", ".webp", ".tif", ".tiff"].iter().any(|e| p.ends_with(e))
}

/// Lo que dura una transición: el stinger, lo que su vídeo (si se sabe ya).
fn transition_ms(t: &Transition, files: &std::collections::HashMap<String, TransFile>) -> u32 {
    match files.get(&t.file) {
        Some(TransFile::Video(m, _)) if t.kind == TransitionKind::Stinger => match m.control.dur_ms.load(Ordering::Relaxed) {
            0 => t.ms,
            d => d.min(msa_core::MAX_STINGER_MS as u64) as u32,
        },
        _ => t.ms,
    }
}

/// Animación en curso de una capa: de dónde sale (rectángulo, opacidad, rotación), adónde va y cuándo.
struct Anim {
    scene: String,
    canvas: String,
    layer: usize,
    from: (RECT, f32, f32),
    to: (msa_core::Rect, f32, f32),
    start: u32,
    /// Duración en ticks del reloj.
    ticks: u32,
    smooth: bool,
    /// Tick en que se mandó guardar el final.
    sent: Option<u32>,
}

impl Anim {
    fn progress(&self, n: u32) -> f32 {
        ((n - self.start) as f32 / self.ticks.max(1) as f32).min(1.0)
    }

    fn current(&self, n: u32) -> (RECT, f32, f32) {
        let e = ease(self.progress(n), self.smooth);
        (lerp_rect(self.from.0, rect_of(self.to.0), e), lerp(self.from.1, self.to.1, e), lerp(self.from.2, self.to.2, e))
    }
}

/// Aplica las animaciones a las capas ya colocadas de `scene` en `canvas`: el destino calculado (encajado,
/// centrado…) se lleva del área preparada al área animada.
fn animate(layers: &mut [Layer], index: &[usize], anims: &[Anim], prepared: &[(String, Vec<PreparedLayer>)], scene: &str, canvas: &str, n: u32) {
    for a in anims.iter().filter(|a| a.scene == scene && a.canvas == canvas) {
        let Some(k) = index.iter().position(|i| *i == a.layer) else { continue };
        let Some(p) = prepared.iter().find(|(id, _)| id == scene).and_then(|(_, ls)| ls.iter().find(|l| l.index == a.layer)) else { continue };
        let (rect, opacity, rotation) = a.current(n);
        let l = &mut layers[k];
        (l.dest, l.opacity, l.rotation) = (remap_rect(l.dest, p.area, rect), opacity, rotation);
    }
}

/// 0..1 → 0..1: suave arranca y frena (smoothstep); lineal, tal cual.
fn ease(t: f32, smooth: bool) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if smooth { t * t * (3.0 - 2.0 * t) } else { t }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn lerp_rect(a: RECT, b: RECT, t: f32) -> RECT {
    let l = |x: i32, y: i32| lerp(x as f32, y as f32, t).round() as i32;
    RECT { left: l(a.left, b.left), top: l(a.top, b.top), right: l(a.right, b.right), bottom: l(a.bottom, b.bottom) }
}

fn rect_of(r: msa_core::Rect) -> RECT {
    RECT { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h }
}

/// `r` estaba dentro de `from`; dónde queda si `from` pasa a ser `to` (se escala y se desplaza con él).
fn remap_rect(r: RECT, from: RECT, to: RECT) -> RECT {
    let sx = (to.right - to.left) as f32 / (from.right - from.left).max(1) as f32;
    let sy = (to.bottom - to.top) as f32 / (from.bottom - from.top).max(1) as f32;
    let x = |v: i32| to.left + ((v - from.left) as f32 * sx).round() as i32;
    let y = |v: i32| to.top + ((v - from.top) as f32 * sy).round() as i32;
    RECT { left: x(r.left), top: y(r.top), right: x(r.right), bottom: y(r.bottom) }
}

/// Transición de movimiento: para cada capa nueva, la vieja con la misma fuente (la primera libre), si la hay.
fn pair_layers<T: PartialEq>(old: &[Option<T>], new: &[Option<T>]) -> Vec<Option<usize>> {
    let mut used = vec![false; old.len()];
    new.iter()
        .map(|n| {
            let j = old.iter().enumerate().position(|(j, o)| !used[j] && o.is_some() && o == n)?;
            used[j] = true;
            Some(j)
        })
        .collect()
}

/// TRA-09: las capas emparejadas viajan de su sitio viejo al nuevo (posición, tamaño, opacidad y rotación);
/// las que se van se apagan debajo y las que llegan aparecen.
fn move_mix<'a>(olds: &[Layer<'a>], news: &[Layer<'a>], pairs: &[Option<usize>], t: f32) -> Vec<Layer<'a>> {
    let e = ease(t, true);
    let gone = olds.iter().enumerate().filter(|(j, _)| !pairs.contains(&Some(*j))).map(|(_, l)| Layer { opacity: l.opacity * (1.0 - t), ..*l });
    let came = news.iter().zip(pairs).map(|(l, p)| match p.map(|j| &olds[j]) {
        Some(o) => Layer { dest: lerp_rect(o.dest, l.dest, e), opacity: lerp(o.opacity, l.opacity, e), rotation: lerp(o.rotation, l.rotation, e), ..*l },
        None => Layer { opacity: l.opacity * t, ..*l },
    });
    gone.chain(came).collect()
}

/// Comandos de consola → acciones. Es la primera entrada del bus; atajos e interfaz llegarán al mismo `History::apply`.
/// Bitrate de grabación de calidad alta: ~0,12 bits por píxel y fotograma (1080p60 ≈ 15 Mbps, 1080p180 ≈ 45 Mbps).
/// `bpp`: centésimas de bit por píxel y fotograma, según el perfil de rendimiento.
fn record_kbps((w, h): (u32, u32), fps: u32, bpp: u64) -> u32 {
    ((w as u64 * h as u64 * fps as u64 * bpp / 100 / 1000) as u32).clamp(6000, 80_000)
}

/// Automatizaciones (MAC-01, MAC-09): crear o reemplazar, quitar y encender o apagar.
fn auto_action(cfg: &Config, line: &str) -> Result<Action, String> {
    const USE: &str = "uso: auto <nombre> cuando <evento> [si <condición>] haz <comando>; <comando>… | auto-quitar <nombre> | auto-activar <nombre> si|no | auto-importar <archivo.json>";
    let (cmd, rest) = line.split_once(' ').ok_or(USE)?;
    let (name, rest) = rest.trim().split_once(' ').map_or((rest.trim(), ""), |(n, r)| (n, r.trim()));
    let mut all = cfg.automations.clone();
    let find = |all: &[msa_core::Automation]| all.iter().position(|a| a.name == name).ok_or(format!("no hay automatización «{name}»"));
    match cmd {
        "auto-importar" => {
            // MAC-11: las del archivo se añaden; una con el mismo nombre reemplaza a la de aquí
            let path = line.split_once(' ').map_or("", |x| x.1).trim().trim_matches('"');
            let text = std::fs::read_to_string(path).map_err(|e| format!("no puedo leer {path}: {e}"))?;
            for new in msa_core::automations_from_json(&text)? {
                check_actions(&new.actions)?;
                match all.iter().position(|a| a.name == new.name) {
                    Some(i) => all[i] = new,
                    None => all.push(new),
                }
            }
        }
        "auto-quitar" => {
            all.remove(find(&all)?);
        }
        "auto-activar" => {
            let i = find(&all)?;
            all[i].enabled = matches!(rest, "si" | "sí");
        }
        _ => {
            let (when, actions) = rest.strip_prefix("cuando ").and_then(|r| r.split_once(" haz ")).ok_or(USE)?;
            let (when, cond) = when.split_once(" si ").map_or((when, None), |(w, c)| (w, Some(c)));
            let actions: Vec<String> = actions.split(';').map(str::trim).filter(|a| !a.is_empty()).map(String::from).collect();
            check_actions(&actions)?;
            let conditions = cond.map(msa_core::Cond::parse).transpose()?;
            let new = msa_core::Automation { name: name.to_string(), enabled: true, when: msa_core::Trigger::parse(when)?, conditions, actions };
            new.validate()?;
            match all.iter().position(|a| a.name == name) {
                Some(i) => all[i] = new,
                None => all.push(new),
            }
        }
    }
    Ok(Action::SetAutomations { automations: all })
}

/// «esperar <s>» lo hace el lanzador; lo demás tiene que ser un comando que exista (y no crear otras automatizaciones).
fn check_actions(actions: &[String]) -> Result<(), String> {
    for a in actions {
        match a.strip_prefix("esperar ") {
            Some(s) => drop(s.trim().parse::<u32>().ok().filter(|s| (1..=3600).contains(s)).ok_or("uso: esperar <segundos, 1–3600>")?),
            None if a.starts_with("auto") => return Err("una automatización no puede crear otras".into()),
            None => drop(parse_command(a).map_err(|e| format!("«{a}»: {e}"))?),
        }
    }
    Ok(())
}

/// GAM-09: las tres fases de «medir-impacto»: (vista previa, codificación) y su nombre.
const IMPACT_PHASES: [(bool, bool); 3] = [(false, false), (true, false), (true, true)];
const IMPACT_NAMES: [&str; 3] = ["sin vista previa ni codificación", "con la vista previa", "con la vista previa y codificando"];
const IMPACT_SECS: u32 = 10;

/// «143 FPS sin vista previa ni codificación · 140 con la vista previa (−2 %) · …».
fn impact_text(fps: &[f64; 3]) -> String {
    if fps[0] < 1.0 {
        return "no llegó ningún fotograma del juego: ábrelo (en movimiento, no en un menú quieto) y vuelve a medir".into();
    }
    let pct = |v: f64| (v - fps[0]) / fps[0] * 100.0;
    let parts: Vec<String> = (0..3).map(|i| if i == 0 { format!("juego a {:.0} FPS {}", fps[0], IMPACT_NAMES[0]) } else { format!("{:.0} {} ({:+.0} %)", fps[i], IMPACT_NAMES[i], pct(fps[i])) }).collect();
    let worst = pct(fps[1]).min(pct(fps[2]));
    let verdict = if worst > -5.0 { "la app casi no le quita nada" } else if worst > -15.0 { "le quita algo: el perfil «Máximo rendimiento del juego» ayuda" } else { "le quita bastante: usa «Máximo rendimiento del juego», apaga la vista previa o baja la resolución de las emisiones" };
    format!("{} · {verdict}", parts.join(" · "))
}

/// GRA-12: `<archivo>.mkv` → `<archivo>.mp4` al lado, sin recodificar. `progress` recibe el % cada 10 %.
/// Devuelve la ruta del .mp4 y los segundos de vídeo. Nunca pisa un .mp4 que ya exista.
fn remux_file(src: &str, mut progress: impl FnMut(u64)) -> Result<(String, f64), String> {
    if !src.to_lowercase().ends_with(".mkv") {
        return Err(format!("{src}: solo se convierten grabaciones .mkv"));
    }
    let file = std::fs::File::open(src).map_err(|e| format!("no se puede abrir {src}: {e}"))?;
    let total = file.metadata().map_or(0, |m| m.len()).max(1);
    let dst = Path::new(src).with_extension("mp4");
    let out = std::fs::OpenOptions::new().write(true).create_new(true).open(&dst).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => format!("ya existe {}: bórralo o cámbiale el nombre antes", dst.display()),
        _ => format!("no se puede crear {}: {e}", dst.display()),
    })?;
    let mut shown = 0;
    let r = output::mkv_to_mp4(std::io::BufReader::new(file), std::io::BufWriter::new(out), |pos| {
        let pct = pos * 100 / total / 10 * 10;
        if pct > shown && pct < 100 {
            shown = pct;
            progress(pct);
        }
    });
    match r {
        Ok((_, ms)) => Ok((dst.to_string_lossy().into_owned(), ms as f64 / 1000.0)),
        Err(e) => {
            // el .mp4 a medias es nuestro (create_new): no se deja un archivo roto
            let _ = std::fs::remove_file(&dst);
            Err(format!("no se pudo convertir: {e}"))
        }
    }
}

/// Dónde graba la grabación que se crea sola: junto a los datos en desarrollo; en Vídeos\Black Orbit Live instalada
/// (en %APPDATA% nadie la encontraría).
fn recordings_default() -> String {
    match env::var_os("USERPROFILE") {
        Some(home) if INSTALLED.load(std::sync::atomic::Ordering::Relaxed) => Path::new(&home).join("Videos").join(DATA_DIR).join("directo.mkv").to_string_lossy().into_owned(),
        _ => "grabaciones/directo.mkv".into(),
    }
}

/// Las palabras de `line` desde la n-ésima, juntas: los nombres de grupos y perfiles pueden llevar espacios.
fn words_from(line: &str, n: usize) -> String {
    line.split_whitespace().skip(n).collect::<Vec<_>>().join(" ")
}

/// `destino-opcion <destino> adaptativo si|no|auto | prioridad <0-10> | codec h264|hevc|av1 | al-parar enviar|cortar`,
/// `destino-incluir <destino> si|no` (en «Iniciar transmisión»), `grupo-destinos guardar|cargar|borrar <nombre>`
/// (MUL-20) y `delay-perfil guardar <s> <nombre> | borrar <nombre> | aplicar <destino,…|todo> <nombre>` (DEL-10).
/// Una acción con deshacer cada uno.
fn dest_action(cfg: &Config, line: &str) -> Result<Action, String> {
    let w: Vec<&str> = line.split_whitespace().collect();
    let dest = |id: Option<&&str>, usage: &str| -> Result<&msa_core::Destination, String> {
        let id = id.ok_or(usage)?;
        cfg.destinations.iter().find(|d| d.id == *id).ok_or(format!("no existe el destino «{id}»"))
    };
    let streams = || cfg.destinations.iter().filter(|d| !msa_core::is_recording(&d.url));
    match w[0] {
        "destino-opcion" => {
            const USE: &str = "uso: destino-opcion <destino> adaptativo si|no|auto | prioridad <0-10> | codec h264|hevc|av1 | al-parar enviar|cortar";
            let d = dest(w.get(1), USE)?;
            let (mut adaptive, mut priority, mut codec, mut cut_on_stop) = (d.adaptive, d.priority, d.codec, d.cut_on_stop);
            match (w.get(2).copied(), w.get(3).copied()) {
                (Some("adaptativo"), Some("auto")) => adaptive = None,
                (Some("adaptativo"), Some("si" | "sí")) => adaptive = Some(true),
                (Some("adaptativo"), Some("no")) => adaptive = Some(false),
                (Some("prioridad"), Some(n)) => priority = n.parse().map_err(|_| USE)?,
                (Some("codec"), Some(c)) => codec = VideoCodec::named(c).ok_or(USE)?,
                (Some("al-parar"), Some("enviar")) => cut_on_stop = false,
                (Some("al-parar"), Some("cortar")) => cut_on_stop = true,
                _ => return Err(USE.into()),
            }
            Ok(Action::SetDestinationOptions { id: d.id.clone(), adaptive, priority, codec, cut_on_stop })
        }
        "destino-incluir" => {
            const USE: &str = "uso: destino-incluir <destino> si|no";
            let d = dest(w.get(1), USE)?;
            let on = match w.get(2).copied() {
                Some("si" | "sí") => true,
                Some("no") => false,
                _ => return Err(USE.into()),
            };
            let mut off: Vec<String> = cfg.destinations.iter().filter(|x| x.off && x.id != d.id).map(|x| x.id.clone()).collect();
            if !on {
                off.push(d.id.clone());
            }
            Ok(Action::SetOffDests { off })
        }
        "grupo-destinos" => {
            const USE: &str = "uso: grupo-destinos guardar|cargar|borrar <nombre>";
            let name = words_from(line, 2);
            if name.is_empty() {
                return Err(USE.into());
            }
            let mut groups = cfg.dest_groups.clone();
            match w.get(1).copied() {
                // los encendidos de ahora (solo emisiones: las grabaciones van con «Iniciar grabación»)
                Some("guardar") => {
                    groups.insert(name, streams().filter(|d| !d.off).map(|d| d.id.clone()).collect());
                    Ok(Action::SetDestGroups { groups })
                }
                Some("borrar") => {
                    groups.remove(&name).ok_or(format!("no hay ningún grupo «{name}»"))?;
                    Ok(Action::SetDestGroups { groups })
                }
                Some("cargar") => {
                    let on = groups.get(&name).ok_or(format!("no hay ningún grupo «{name}» (hay: {})", groups.keys().cloned().collect::<Vec<_>>().join(", ")))?;
                    Ok(Action::SetOffDests { off: streams().filter(|d| !on.contains(&d.id)).map(|d| d.id.clone()).collect() })
                }
                _ => Err(USE.into()),
            }
        }
        _ => {
            const USE: &str = "uso: delay-perfil guardar <segundos> <nombre> | borrar <nombre> | aplicar <destino,destino…|todo> <nombre>";
            let mut profiles = cfg.delay_profiles.clone();
            match w.get(1).copied() {
                Some("guardar") => {
                    let secs = w.get(2).and_then(|s| s.parse().ok()).ok_or(USE)?;
                    let name = words_from(line, 3);
                    if name.is_empty() {
                        return Err(USE.into());
                    }
                    profiles.insert(name, secs);
                    Ok(Action::SetDelayProfiles { profiles })
                }
                Some("borrar") => {
                    let name = words_from(line, 2);
                    profiles.remove(&name).ok_or(format!("no hay ningún perfil de delay «{name}»"))?;
                    Ok(Action::SetDelayProfiles { profiles })
                }
                Some("aplicar") => {
                    let name = words_from(line, 3);
                    let secs = *profiles.get(&name).ok_or(format!("no hay ningún perfil de delay «{name}»"))?;
                    let targets: Vec<String> = match w.get(2).copied().ok_or(USE)? {
                        "todo" => streams().map(|d| d.id.clone()).collect(),
                        list => list.split(',').map(str::to_string).collect(),
                    };
                    Ok(Action::SetDestinationDelays { delays: targets.into_iter().map(|id| (id, secs)).collect() })
                }
                _ => Err(USE.into()),
            }
        }
    }
}

/// `chat twitch <canal>` añade el chat y `chat-quitar twitch <canal>` lo quita (o `kick`). Vale pegar el enlace del canal.
/// `chat-resaltar <palabra>` y `chat-resaltar quitar <palabra>`: palabras que resaltan mensajes (CHA-07).
fn chat_action(cfg: &Config, line: &str) -> Result<Action, String> {
    const USE: &str = "uso: chat twitch|kick <canal> | chat-quitar twitch|kick <canal> | chat-resaltar [quitar] <palabra>";
    let w: Vec<&str> = line.split_whitespace().collect();
    if w.first() == Some(&"chat-resaltar") {
        let (remove, word) = match (w.get(1), w.get(2)) {
            (Some(&"quitar"), Some(word)) => (true, word),
            (Some(word), None) => (false, word),
            _ => return Err(USE.into()),
        };
        let word = word.trim_start_matches('@').to_lowercase();
        let mut words = cfg.chat_highlight.clone();
        match (remove, words.contains(&word)) {
            (true, false) => return Err(format!("no se resalta «{word}»")),
            (false, true) => return Err(format!("«{word}» ya se resalta")),
            (true, true) => words.retain(|x| *x != word),
            (false, false) => words.push(word),
        }
        return Ok(Action::SetChatHighlight { words });
    }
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
        Some("filtro-activar" | "filtro-mover" | "filtro-ajustar" | "filtros-copiar" | "filtros-preset" | "fuente-mover") => Command::Filters(line.trim().to_string()),
        Some("fuente-ocultar") => Command::Do(Action::SetMixerHidden {
            source: source(1)?,
            hidden: match words.get(2).copied() {
                Some("si" | "sí") => true,
                Some("no") => false,
                _ => return Err("uso: fuente-ocultar <fuente> si|no (oculta en el mezclador; sigue sonando)".into()),
            },
        }),
        Some("volumen-escena") => {
            const USE: &str = "uso: volumen-escena <escena> <fuente> <0-200|quitar>";
            let v = words.get(3).ok_or(USE)?;
            Command::Do(Action::SetSceneVolume {
                scene: words.get(1).ok_or(USE)?.to_string(),
                source: source(2)?,
                volume: if *v == "quitar" { None } else { Some(v.trim_end_matches('%').parse::<f32>().map_err(|_| USE)? / 100.0) },
            })
        }
        Some("solo") => Command::Solo(Some(source(1)?).filter(|s| s != "no")),
        Some("escuchar-sin-filtros") => Command::RawMonitor(
            source(1)?,
            match words.get(2).copied() {
                Some("si" | "sí") => true,
                Some("no") => false,
                _ => return Err("uso: escuchar-sin-filtros <fuente> si|no".into()),
            },
        ),
        Some("filtro") => Command::Filter {
            source: source(1)?,
            name: words.get(2).ok_or(format!("uso: filtro <fuente> <{}> <si|no|dB de la ganancia|fuente del ducking>", Filter::KINDS.join("|")))?.to_string(),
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
        Some("transicion-ya" | "transición-ya") => Command::TransitionNow,
        Some("transicion-archivo") => {
            let path = line.trim().split_once(char::is_whitespace).map_or("", |x| x.1).trim().trim_matches('"');
            if path.is_empty() {
                return Err("uso: transicion-archivo <vídeo del stinger o imagen del luma | quitar>".into());
            }
            Command::Do(Action::SetTransitionParams { file: Some(if path == "quitar" { String::new() } else { path.into() }), cut_ms: None, softness: None })
        }
        Some("transicion-punto") => Command::Do(Action::SetTransitionParams {
            file: None,
            cut_ms: Some(words.get(1).and_then(|v| v.parse().ok()).ok_or("uso: transicion-punto <ms del stinger en que cambia la escena>")?),
            softness: None,
        }),
        Some("transicion-suavizado") => Command::Do(Action::SetTransitionParams {
            file: None,
            cut_ms: None,
            softness: Some(words.get(1).and_then(|v| v.parse::<f32>().ok()).ok_or("uso: transicion-suavizado <0-100>")? / 100.0),
        }),
        Some("transicion-lienzo") => {
            let rest = line.trim().split_once(char::is_whitespace).map_or("", |x| x.1).trim();
            let (id, rest) = rest.split_once(char::is_whitespace).ok_or("uso: transicion-lienzo <lienzo> <tipo|general> [ms] [archivo]")?;
            Command::Do(Action::SetCanvasTransition { id: id.into(), transition: parse_transition(rest)? })
        }
        Some("animar") => Command::Animate(parse_animate(&words)?),
        Some("transicion" | "transición") => {
            const USE: &str = "uso: transicion <ms, 0 = corte> | transicion corte|fundido|deslizar|barrido|stinger|luma|movimiento";
            let w = words.get(1).ok_or(USE)?;
            match TransitionKind::named(w) {
                Some(kind) => Command::Do(Action::SetTransitionKind { kind }),
                None => Command::Do(Action::SetTransition { ms: w.parse().map_err(|_| USE)? }),
            }
        }
        Some("fps") => Command::Do(Action::SetFps {
            fps: words.get(1).and_then(|v| v.parse().ok()).ok_or("uso: fps <1-240> (se aplica con reiniciar-motor)")?,
        }),
        Some("lienzo") => {
            let usage = "uso: lienzo <lienzo> <ancho>x<alto> (p. ej. lienzo horizontal 1280x720; se aplica al reiniciar el motor)";
            let (w, h) = words.get(2).and_then(|v| v.split_once(['x', 'X', '×'])).ok_or(usage)?;
            Command::Do(Action::SetCanvasSize { id: words.get(1).ok_or(usage)?.to_string(), width: w.parse().map_err(|_| usage)?, height: h.parse().map_err(|_| usage)? })
        }
        Some("atajo" | "atajo-quitar") => Command::Hotkey(line.trim().to_string()),
        Some("chat" | "chat-quitar" | "chat-resaltar") => Command::Chat(line.trim().to_string()),
        Some("chat-mostrar") => Command::ChatShow(words.get(1).and_then(|v| v.parse().ok()).ok_or("uso: chat-mostrar <nº de mensaje>")?),
        Some("auto" | "auto-quitar" | "auto-activar" | "auto-importar") => Command::Auto(line.trim().to_string()),
        Some("video") => Command::Media(line.trim().to_string()),
        Some("contador") => Command::Counter(line.trim().to_string()),
        Some("recargar") => Command::Reload(line.trim().to_string()),
        Some("probar") => Command::Test(words.get(1).ok_or("uso: probar <destino>")?.to_string()),
        Some("prueba-subida") => Command::UploadTest(words.get(1).ok_or("uso: prueba-subida <destino de Twitch>")?.to_string()),
        Some("medir-impacto") => Command::Impact,
        Some("adelanto-audio") => Command::Do(Action::SetAudioLead {
            ms: words.get(1).and_then(|v| v.trim_end_matches("ms").parse().ok()).ok_or("uso: adelanto-audio <ms, 0–300> (cuánto se adelanta el audio a la imagen; por defecto 40)")?,
        }),
        Some("rendimiento") => Command::Do(Action::SetPerfProfile {
            profile: words.get(1).and_then(|w| msa_core::PerfProfile::named(w)).ok_or("uso: rendimiento rendimiento|equilibrado|calidad")?,
        }),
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
            let dest = msa_core::Destination { id: id.to_string(), canvas: canvas.to_string(), url: format!("clave:{id}"), enabled: false, replay_seconds: 0, delay_seconds: 0, kbps, height, fps, split_minutes: 0, split_mb: 0, ..Default::default() };
            Command::Do(Action::AddDestination { dest, at: usize::MAX, muted_from: Vec::new() })
        }
        Some("destino-quitar") => Command::Do(Action::RemoveDestination { id: words.get(1).ok_or("uso: destino-quitar <destino>")?.to_string() }),
        Some("destino-clave") => {
            let id = words.get(1).ok_or("uso: destino-clave <destino> (después de guardar su clave en el panel Destinos)")?;
            Command::Do(Action::SetDestinationUrl { id: id.to_string(), url: format!("clave:{id}") })
        }
        Some(w @ ("importar-obs" | "coleccion-importar" | "coleccion-exportar")) => {
            let path = line.trim()[w.len()..].trim().trim_matches('"');
            if path.is_empty() {
                return Err(format!("uso: {w} <archivo{}>", if w == "importar-obs" { ".json de %APPDATA%\\obs-studio\\basic\\scenes" } else { ".bolcol" }));
            }
            Command::Transfer(w.to_string(), path.to_string())
        }
        Some("escena-plantilla" | "escena-desde-plantilla" | "plantilla-borrar") => Command::Template(line.trim().to_string()),
        Some("repetir") => Command::Repeat(match words.get(1) {
            None => None,
            Some(s) => Some(s.parse().ok().filter(|s| (1..=600).contains(s)).ok_or("uso: repetir [segundos, 1–600]")?),
        }),
        Some("repetir-mostrar") => Command::ReplayShow(line.trim()["repetir-mostrar".len()..].trim().to_string()),
        Some(w) if w.starts_with("escena-") || w.starts_with("capa-") => Command::Scenes(line.trim().to_string()),
        Some(w) if w == "coleccion" || w.starts_with("coleccion-") => Command::Collection(line.trim().to_string()),
        Some("estado") => Command::Status,
        Some("salir") => Command::Quit,
        Some("respaldo") => Command::Do(Action::SetFallbackScene { scene: match words.get(1) {
            None => return Err("uso: respaldo <escena> | respaldo quitar (escena si se pierde la captura en directo)".into()),
            Some(&"quitar") => None,
            Some(s) => Some(s.to_string()),
        } }),
        Some("reiniciar-motor") => Command::Restart,
        Some("cargar-fuentes") => Command::LoadSources,
        Some("silenciar") => Command::ToggleMute(source(1)?),
        Some("guardar") => Command::SaveReplay,
        Some(w @ ("pausar" | "reanudar")) => Command::Pause(words.get(1).map(|s| s.to_string()), w == "pausar"),
        Some("marcador") => Command::Marker(line.trim().strip_prefix("marcador").unwrap_or("").trim().to_string()),
        Some("remux") => {
            let path = line.trim().strip_prefix("remux").unwrap_or("").trim().trim_matches('"');
            if path.is_empty() {
                return Err("uso: remux <archivo.mkv> (crea al lado el .mp4, sin recodificar)".into());
            }
            Command::Remux(path.to_string())
        }
        Some("dividir") => {
            const USE: &str = "uso: dividir <grabación> <minutos, 0 = no> [MB, 0 = no]";
            let n = |i: usize| words.get(i).map_or(Ok(0), |v| v.parse::<u32>().map_err(|_| USE));
            Command::Do(Action::SetDestinationSplit { id: words.get(1).ok_or(USE)?.to_string(), minutes: words.get(2).ok_or(USE).and_then(|_| n(2))?, mb: n(3)? })
        }
        Some("grabar-con-directo") => Command::Do(Action::SetRecordWithStream {
            on: match words.get(1).copied() {
                Some("si" | "sí") => true,
                Some("no") => false,
                _ => return Err("uso: grabar-con-directo si|no".into()),
            },
        }),
        Some(w @ ("iniciar" | "parar" | "cortar")) => {
            let id = words.get(1).ok_or(format!("uso: {w} <destino|todo>{}", if w == "parar" { " [enviar|cortar]" } else { "" }))?.to_string();
            match (w, words.get(2).copied()) {
                ("iniciar", _) => Command::Start(id),
                ("cortar", _) | ("parar", Some("cortar")) => Command::Stop(id, Some(true)),
                ("parar", Some("enviar")) => Command::Stop(id, Some(false)),
                ("parar", None) => Command::Stop(id, None),
                _ => return Err("uso: parar <destino|todo> [enviar|cortar]".into()),
            }
        }
        Some("destino-opcion" | "destino-incluir" | "grupo-destinos" | "delay-perfil") => Command::DestCfg(line.trim().to_string()),
        Some("subida") => Command::Do(Action::SetUploadLimit {
            kbps: words.get(1).and_then(|v| v.parse().ok()).ok_or("uso: subida <kbps, 0 = sin límite> (límite de subida de todas las emisiones)")?,
        }),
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
        Some("color-key" | "luma" | "nitidez" | "desenfoque" | "pixelado" | "desplazar" | "lut" | "mascara" | "fusion" | "filtro-capa") => Command::Fx(line.trim().to_string()),
        Some("ajuste") => {
            const USE: &str = "uso: ajuste <escena> <lienzo> <nº> encajar|estirar|rellenar";
            let (stretch, fill) = match words.get(4).copied() {
                Some("encajar") => (false, false),
                Some("estirar") => (true, false),
                Some("rellenar") => (false, true),
                _ => return Err(USE.into()),
            };
            Command::Do(Action::SetLayerFit { scene: words.get(1).ok_or(USE)?.to_string(), canvas: words.get(2).ok_or(USE)?.to_string(), layer: words.get(3).and_then(|v| v.parse().ok()).ok_or(USE)?, stretch, fill })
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
        Some("escena") => {
            const USE: &str = "uso: escena <nombre> [transición] [ms]";
            let scene = words.get(1).ok_or(USE)?.to_string();
            match words.get(2) {
                None => Command::Do(Action::SetScene { scene }),
                Some(k) => Command::SceneWith(
                    scene,
                    TransitionKind::named(k).ok_or(format!("transición desconocida «{k}» ({USE})"))?,
                    words.get(3).map(|v| v.parse().map_err(|_| USE)).transpose()?,
                ),
            }
        }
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
        for i in 0..keys.len() {
            let _ = UnregisterHotKey(None, i as i32 + 1);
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

/// Con el volumen de la escena activa si tiene uno propio (MIX-13).
fn channel(cfg: &Config, a: &AudioSource) -> Channel {
    Channel { gain: if a.muted { 0.0 } else { cfg.volume_now(a) }, balance: a.balance, mono: a.mono, monitor: a.monitor, delay_ms: a.delay_ms }
}

/// Un filtro de vídeo de una capa (FVI-04…15, DIN-15, DIN-18) → SetLayerFx con todos los de la capa.
/// Porcentajes de 0 a 100; las rutas van al final y pueden llevar espacios.
fn fx_action(cfg: &Config, line: &str) -> Result<Action, String> {
    let mut w = line.trim().splitn(5, char::is_whitespace).filter(|v| !v.is_empty());
    let cmd = w.next().unwrap_or("");
    let usage = match cmd {
        "color-key" => "uso: color-key <escena> <lienzo> <nº> <#RRGGBB> <similitud %> <suavizado %> | color-key <escena> <lienzo> <nº> no",
        "luma" => "uso: luma <escena> <lienzo> <nº> <mín. %> <máx. %> <suavizado %> | luma <escena> <lienzo> <nº> no",
        "nitidez" => "uso: nitidez <escena> <lienzo> <nº> <0-100 %>",
        "desenfoque" => "uso: desenfoque <escena> <lienzo> <nº> <radio px 0-16>",
        "pixelado" => "uso: pixelado <escena> <lienzo> <nº> <bloque px, 0 = sin>",
        "desplazar" => "uso: desplazar <escena> <lienzo> <nº> <x px/s> <y px/s>",
        "lut" => "uso: lut <escena> <lienzo> <nº> <intensidad %> <archivo .cube> | lut <escena> <lienzo> <nº> no",
        "mascara" => "uso: mascara <escena> <lienzo> <nº> alfa|luminancia <imagen> | mascara <escena> <lienzo> <nº> no",
        "fusion" => "uso: fusion <escena> <lienzo> <nº> normal|sumar|multiplicar|trama|restar|aclarar|oscurecer",
        _ => "uso: filtro-capa <escena> <lienzo> <nº> <filtro> si|no",
    };
    let (scene, canvas) = (w.next().ok_or(usage)?.to_string(), w.next().ok_or(usage)?.to_string());
    let layer = w.next().and_then(|v| v.parse::<usize>().ok()).ok_or(usage)?;
    let rest = w.next().unwrap_or("").trim();
    let args: Vec<&str> = rest.split_whitespace().collect();
    let num = |i: usize| args.get(i).and_then(|v| v.parse::<f32>().ok()).ok_or(usage);
    let pct = |i: usize| num(i).map(|v| v / 100.0);
    let no = args.first() == Some(&"no");
    let current = cfg.scene(&scene)?.layers.get(&canvas).and_then(|l| l.get(layer)).ok_or(format!("la escena «{scene}» no tiene capa {layer} en el lienzo «{canvas}»"))?;
    let mut fx = current.fx.clone();
    match cmd {
        "color-key" => fx.color_key = if no { None } else { Some(msa_core::ColorKey { color: args.first().ok_or(usage)?.to_string(), similarity: pct(1)?, smoothness: pct(2)? }) },
        "luma" => fx.luma_key = if no { None } else { Some(msa_core::LumaKey { min: pct(0)?, max: pct(1)?, smoothness: pct(2)? }) },
        "nitidez" => fx.sharpen = pct(0)?,
        "desenfoque" => fx.blur = num(0)?,
        "pixelado" => fx.pixelate = args.first().and_then(|v| v.parse().ok()).ok_or(usage)?,
        "desplazar" => fx.scroll = [num(0)?, num(1)?],
        "lut" => {
            fx.lut = if no {
                None
            } else {
                let path = rest.split_once(char::is_whitespace).map(|(_, p)| p.trim().trim_matches('"')).filter(|p| !p.is_empty()).ok_or(usage)?;
                Some(msa_core::Lut { path: path.into(), amount: pct(0)? })
            }
        }
        "mascara" => {
            fx.mask = if no {
                None
            } else {
                let luma = match args.first().copied() {
                    Some("alfa") => false,
                    Some("luminancia") => true,
                    _ => return Err(usage.into()),
                };
                let path = rest.split_once(char::is_whitespace).map(|(_, p)| p.trim().trim_matches('"')).filter(|p| !p.is_empty()).ok_or(usage)?;
                Some(msa_core::Mask { path: path.into(), luma })
            }
        }
        "fusion" => fx.blend = args.first().and_then(|v| msa_core::BlendMode::named(v)).ok_or(usage)?,
        _ => {
            let (Some(name), Some(v)) = (args.first(), args.get(1)) else { return Err(usage.into()) };
            if !msa_core::VIDEO_FILTERS.contains(name) {
                return Err(format!("no hay filtro «{name}» (hay: {})", msa_core::VIDEO_FILTERS.join(", ")));
            }
            fx.off.retain(|o| o != name);
            match *v {
                "si" | "sí" => {}
                "no" => fx.off.push(name.to_string()),
                _ => return Err(usage.into()),
            }
        }
    }
    Ok(Action::SetLayerFx { scene, canvas, layer, fx })
}

/// La cadena de filtros de `source` con `name` añadido (al final, salvo la supresión de ruido, que va primero),
/// quitado (`no`) o, para la ganancia, con `value` dB. Si ya estaba, se enciende y se queda en su sitio con sus
/// valores. El ducking lo manda el micro (o `value`, si es una fuente).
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
        (v, Filter::Ducking { source: s, .. }) if cfg.audio.iter().any(|a| a.id == v) => {
            *s = v.into();
            true
        }
        (v, _) => return Err(format!("usa si o no, no «{v}»")),
    };
    if let Filter::Ducking { source: s, .. } = &mut filter
        && s.is_empty()
    {
        let others = || cfg.audio.iter().filter(|a| a.id != source);
        *s = others().find(|a| a.kind == SourceKind::Microphone).or_else(|| others().next()).map(|a| a.id.clone()).ok_or("no hay otra fuente que mande el ducking")?;
    }
    let mut filters = current.clone();
    match (on, filters.iter().position(|f| f.filter.same_kind(&filter))) {
        (true, Some(i)) => {
            let explicit = !matches!(value, "si" | "sí");
            match (&mut filters[i].filter, filter) {
                (Filter::Gain { db }, Filter::Gain { db: new }) if explicit => *db = new,
                (Filter::Ducking { source: s, .. }, Filter::Ducking { source: new, .. }) if explicit => *s = new,
                _ => {}
            }
            filters[i].enabled = true;
        }
        // RNNoise funciona mejor con la señal sin tocar; el resto en el orden en que se piden
        (true, None) if matches!(filter, Filter::NoiseSuppression) => filters.insert(0, filter.into()),
        (true, None) => filters.push(filter.into()),
        (false, Some(i)) => drop(filters.remove(i)),
        (false, None) => {}
    }
    Ok(Action::SetFilters { source: source.into(), filters })
}

/// `filtro-activar <fuente> <nº> si|no`, `filtro-mover <fuente> <nº> arriba|abajo`, `filtro-ajustar <fuente> <nº> <valor> <número>`,
/// `filtros-copiar <origen> <destino>`, `filtros-preset <fuente> <preset>` (FAU-16, FAU-18) y `fuente-mover <fuente> arriba|abajo`
/// (MIX-14). Los filtros se cuentan desde 0, como las capas.
fn filters_command(cfg: &Config, line: &str) -> Result<Action, String> {
    const USE: &str = "uso: filtro-activar <fuente> <nº> si|no | filtro-mover <fuente> <nº> arriba|abajo | filtro-ajustar <fuente> <nº> <valor> <número> (en el ducking también «fuente <id>») | filtros-copiar <origen> <destino> | filtros-preset <fuente> voz|diadema|condensador|ninguno | fuente-mover <fuente> arriba|abajo";
    let w: Vec<&str> = line.split_whitespace().collect();
    let id = *w.get(1).ok_or(USE)?;
    let at = cfg.audio.iter().position(|a| a.id == id).ok_or(format!("no existe la fuente «{id}»"))?;
    let mut filters = cfg.audio[at].filters.clone();
    let n = w.get(2).and_then(|v| v.parse::<usize>().ok());
    let n = || n.filter(|n| *n < filters.len()).ok_or(format!("{id} no tiene el filtro nº {} (tiene {}, desde 0)", w.get(2).unwrap_or(&"?"), filters.len()));
    let up = |i: usize| match w.get(i).copied() {
        Some("arriba") => Ok(true),
        Some("abajo") => Ok(false),
        _ => Err(USE.to_string()),
    };
    match w[0] {
        "filtro-activar" => {
            let i = n()?;
            filters[i].enabled = match w.get(3).copied() {
                Some("si" | "sí") => true,
                Some("no") => false,
                _ => return Err(USE.into()),
            };
        }
        "filtro-mover" => {
            let i = n()?;
            let j = if up(3)? { i.checked_sub(1) } else { Some(i + 1).filter(|j| *j < filters.len()) }.ok_or("ya está en el extremo")?;
            filters.swap(i, j);
        }
        "filtro-ajustar" => {
            let i = n()?;
            let (param, value) = (*w.get(3).ok_or(USE)?, *w.get(4).ok_or(USE)?);
            match &mut filters[i].filter {
                Filter::Ducking { source, .. } if param == "fuente" => *source = value.into(),
                f => f.set_param(param, value.parse().map_err(|_| format!("{value} no es un número"))?)?,
            }
        }
        "filtros-copiar" => {
            let to = *w.get(2).ok_or(USE)?;
            cfg.audio.iter().find(|a| a.id == to).ok_or(format!("no existe la fuente «{to}»"))?;
            return Ok(Action::SetFilters { source: to.into(), filters });
        }
        "filtros-preset" => filters = Filter::preset(w.get(2).ok_or(USE)?)?,
        "fuente-mover" => {
            let to = if up(2)? { at.checked_sub(1) } else { Some(at + 1).filter(|j| *j < cfg.audio.len()) }.ok_or("ya está en el extremo")?;
            return Ok(Action::MoveSource { source: id.into(), to });
        }
        _ => return Err(USE.into()),
    }
    Ok(Action::SetFilters { source: id.into(), filters })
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
    let kbps = d_kbps.unwrap_or(if msa_core::is_recording(url) { record_kbps(size, fps, cfg.video.profile.record_bpp()).max(kbps) } else { kbps });
    let codec = codec_for(dest);
    let rec = msa_core::is_recording(url);
    let want = (size, fps, kbps, codec, rec);
    let enc = match l.encs.iter().position(|e| (e.size, e.fps, e.kbps, e.asked, e.recording) == want) {
        Some(i) => i,
        None => {
            let mut e = Enc::new(device, want.0, want.1, want.2, want.3, cfg.video.profile.quality_scaling())?;
            e.recording = rec;
            l.encs.push(e);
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
    (d.enc, d.made_with) = (enc, (canvas.clone(), *d_kbps, *height, dest.fps, dest.codec));
    (d.replay_secs, d.delay_secs, d.split) = (*replay_seconds, *delay_seconds, (dest.split_minutes, dest.split_mb));
    d.set_options(dest, kbps);
    d.lead_ms = cfg.video.audio_lead_ms as u64;
    Ok(d)
}

/// Si el destino puede ir en HEVC o AV1: una grabación .mkv o una emisión a YouTube.
fn other_codecs(d: &msa_core::Destination) -> bool {
    if msa_core::is_recording(&d.url) { d.url.to_lowercase().ends_with(".mkv") } else { platform_profile(&d.id) == "youtube" || d.url.contains("youtube.com") }
}

/// El códec con que va un destino: HEVC y AV1 solo en grabaciones .mkv (y el replay) y en emisiones a YouTube,
/// que los acepta por Enhanced RTMP; en lo demás, H.264 (avisando si se pidió otro).
fn codec_for(d: &msa_core::Destination) -> VideoCodec {
    if d.codec != VideoCodec::H264 && !other_codecs(d) {
        let why = if msa_core::is_recording(&d.url) { "un .mp4 va siempre en H.264 (graba en .mkv)" } else { "solo YouTube lo acepta por Enhanced RTMP" };
        warn!("{}: {} no disponible ({why}); se usa H.264", d.id, d.codec.label());
        return VideoCodec::H264;
    }
    d.codec
}

/// Pone los destinos al día con la configuración sin reabrir la app (MUL-04): crea los nuevos (Destinos ›
/// Conectar) con su codificador si hace falta otro, sin tocar los que emiten; quita los borrados y rehace los
/// cuyo perfil, lienzo o códec cambió. Uno que emite se reconecta enseguida con el perfil nuevo.
/// Solo los FPS y la resolución de los lienzos necesitan reiniciar el motor.
#[allow(clippy::too_many_arguments)]
fn sync_dests(device: &ID3D11Device, cfg: &Config, lanes: &mut Vec<Lane>, outputs: &mut Vec<Route>, ids: &[String], kbps: u32, max_fps: u32, dests: &mut Vec<Dest>, now_ms: u64) {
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
        let made = (c.canvas.clone(), c.kbps, c.height, c.fps, c.codec);
        let at = dests.iter().position(|d| d.id == c.id);
        if at.is_some_and(|i| dests[i].made_with == made) {
            continue;
        }
        match build_dest(device, cfg, lanes, outputs, ids, kbps, max_fps, c) {
            Ok(mut d) => {
                let e = &lanes[d.lane].encs[d.enc];
                info!("  {}: listo para emitir ({}, {}x{} {} FPS {} kbps {})", d.id, c.canvas, e.size.0, e.size.1, e.fps, e.kbps, e.enc.codec.label());
                match at {
                    Some(i) => {
                        // emitiendo: se para el viejo (envía lo que tenía) y el nuevo conecta con el perfil nuevo
                        let old = &mut dests[i];
                        if old.out.is_some() {
                            old.stop(Duration::ZERO);
                            (d.wanted, d.with_stream, d.done, d.reconnects) = (old.wanted, old.with_stream, std::mem::take(&mut old.done), old.reconnects);
                            match d.start(&lanes[d.lane], now_ms) {
                                Ok(()) => info!("  {}: reconectando con el perfil nuevo", d.id),
                                Err(e) => warn!("{}: no se pudo reiniciar con el perfil nuevo: {e}", d.id),
                            }
                        }
                        dests[i] = d;
                    }
                    None => dests.push(d),
                }
            }
            Err(e) => warn!("{}: no se pudo preparar: {e}", c.id),
        }
    }
    prune_encoders(lanes, dests);
}

/// Suelta los codificadores que ya no usa ningún destino (perfil cambiado, destino quitado): la GPU admite pocos
/// a la vez (NVENC de consumo, unas 8 sesiones).
fn prune_encoders(lanes: &mut [Lane], dests: &mut [Dest]) {
    for (li, lane) in lanes.iter_mut().enumerate() {
        let used: Vec<bool> = (0..lane.encs.len()).map(|ei| dests.iter().any(|d| d.lane == li && d.enc == ei)).collect();
        if used.iter().all(|u| *u) {
            continue;
        }
        // nuevo índice de cada uno que se queda
        let map: Vec<usize> = used.iter().scan(0, |next, u| {
            let i = *next;
            *next += *u as usize;
            Some(i)
        }).collect();
        let mut keep = used.iter();
        lane.encs.retain(|_| *keep.next().unwrap());
        for d in dests.iter_mut().filter(|d| d.lane == li) {
            d.enc = map[d.enc];
        }
    }
}

/// Una vez por segundo: bitrate adaptativo de cada emisión (MUL-13) y reparto del límite de subida por
/// prioridad (MUL-15). Un codificador compartido por varios destinos va al bitrate del que peor va (si no, el
/// lento seguiría descartando); el reparto baja antes los de menos prioridad.
fn adapt_bitrates(dests: &mut [Dest], lanes: &mut [Lane], upload_kbps: u32) {
    for d in dests.iter_mut() {
        let Some(out) = &d.out else {
            if let Some(a) = &mut d.adaptive {
                a.reset();
            }
            continue;
        };
        let lag = out.take_lag_ms();
        let dropped = d.stats().dropped;
        let new_drops = dropped > d.last_dropped;
        d.last_dropped = dropped;
        if let Some(a) = &mut d.adaptive
            && a.second(lag, new_drops)
        {
            info!("{}: bitrate adaptativo a {} kbps ({})", d.id, a.now, if a.now < a.base { "la red no da abasto" } else { "la red va bien" });
        }
    }
    let mut items = Vec::new();
    let mut keys = Vec::new();
    let mut streams = 0;
    for (li, lane) in lanes.iter_mut().enumerate() {
        for (ei, e) in lane.encs.iter_mut().enumerate() {
            let users: Vec<&Dest> = dests.iter().filter(|d| d.lane == li && d.enc == ei && d.out.is_some()).collect();
            if users.is_empty() {
                // sin nadie: vuelve al suyo para el siguiente que arranque
                if e.applied != e.kbps && e.enc.set_bitrate(e.kbps).is_ok() {
                    (e.applied, e.why) = (e.kbps, None);
                }
                continue;
            }
            let net = users.iter().filter_map(|d| d.adaptive.as_ref().map(|a| a.now)).min().unwrap_or(e.kbps);
            let online = users.iter().filter(|d| !d.records()).count() as u32;
            streams += online;
            items.push((net, e.kbps * 2 / 5, online, users.iter().map(|d| d.priority).max().unwrap_or(0)));
            keys.push((li, ei, net));
        }
    }
    // el audio de cada emisión también sube
    let limit = if upload_kbps == 0 { 0 } else { upload_kbps.saturating_sub(AUDIO_KBPS * streams).max(1) };
    for ((li, ei, net), k) in keys.into_iter().zip(dest::share(limit, &items)) {
        let e = &mut lanes[li].encs[ei];
        e.why = if k < net { Some("por el límite de subida") } else if k < e.kbps { Some("por la red") } else { None };
        if k != e.applied {
            match e.enc.set_bitrate(k) {
                Ok(()) => e.applied = k,
                Err(err) => log::debug!("el codificador no acepta cambiar el bitrate en marcha: {err}"),
            }
        }
    }
}

fn apply_mixer(mixer: &mut Mixer, cfg: &Config, ids: &[String], outputs: &[Route]) {
    for (i, id) in ids.iter().enumerate() {
        if let Some(a) = cfg.audio.iter().find(|a| &a.id == id) {
            mixer.set(i, channel(cfg, a));
            // shortcut: reenvía la cadena en cada cambio (reinicia su estado, p. ej. 10 ms de RNNoise); comparar si molesta
            mixer.set_filters(i, a.filters.clone());
            let duck = a.filters.iter().filter(|f| f.enabled).find_map(|f| match &f.filter {
                Filter::Ducking { source, threshold_db, reduction_db, attack_ms, release_ms } => Some((ids.iter().position(|id| id == source)?, [*threshold_db, *reduction_db, *attack_ms, *release_ms])),
                _ => None,
            });
            mixer.set_ducking(i, duck);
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

fn filter_label(f: &FilterSlot) -> String {
    let s = match &f.filter {
        Filter::Gain { db } => format!("ganancia {db:+} dB"),
        Filter::Ducking { source, .. } => format!("ducking con {source}"),
        f => f.kind().into(),
    };
    if f.enabled { s } else { s + " (apagado)" }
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
    fn easing_and_rects() {
        assert_eq!((ease(0.0, true), ease(1.0, true), ease(0.5, true)), (0.0, 1.0, 0.5));
        assert!(ease(0.25, true) < 0.25 && ease(0.75, true) > 0.75, "suave arranca y frena despacio");
        assert_eq!((ease(0.25, false), ease(2.0, false), ease(-1.0, true)), (0.25, 1.0, 0.0));
        let (a, b) = (RECT { left: 0, top: 0, right: 100, bottom: 50 }, RECT { left: 100, top: 100, right: 300, bottom: 200 });
        assert_eq!(lerp_rect(a, b, 0.5), RECT { left: 50, top: 50, right: 200, bottom: 125 });
        // una imagen encajada en el centro de su área sigue en el centro al doblar el área
        let fit = RECT { left: 25, top: 0, right: 75, bottom: 50 };
        assert_eq!(remap_rect(fit, a, RECT { left: 0, top: 0, right: 200, bottom: 100 }), RECT { left: 50, top: 0, right: 150, bottom: 100 });
        let anim = Anim { scene: "s".into(), canvas: "c".into(), layer: 0, from: (a, 1.0, 0.0), to: (msa_core::Rect { x: 100, y: 100, w: 200, h: 100 }, 0.0, 90.0), start: 10, ticks: 100, smooth: false, sent: None };
        assert_eq!(anim.current(10), (a, 1.0, 0.0));
        assert_eq!(anim.current(60), (lerp_rect(a, b, 0.5), 0.5, 45.0));
        assert_eq!(anim.current(500), (b, 0.0, 90.0), "se queda en el final");
    }

    #[test]
    fn move_transition_pairs_layers_by_source() {
        let (game, cam, text) = (Visual::Game, Visual::Webcam { device: None, mode: None }, Visual::Color { color: "#FFFFFF".into() });
        // dos cámaras viejas y una nueva: se empareja con la primera; el juego, con el juego; el texto no estaba
        let old = [Some(&game), Some(&cam), Some(&cam), None];
        let new = [Some(&cam), Some(&text), Some(&game), None];
        assert_eq!(pair_layers(&old, &new), vec![Some(1), None, Some(0), None]);
        assert_eq!(pair_layers::<&Visual>(&[], &new), vec![None; 4]);
    }

    #[test]
    fn transition_and_animation_commands() {
        assert!(matches!(parse_command("transicion-ya"), Ok(Command::TransitionNow)));
        assert!(matches!(parse_command("escena pausa"), Ok(Command::Do(Action::SetScene { .. }))));
        assert!(matches!(parse_command("escena pausa luma 800"), Ok(Command::SceneWith(s, TransitionKind::Luma, Some(800))) if s == "pausa"));
        assert!(matches!(parse_command("escena pausa movimiento"), Ok(Command::SceneWith(_, TransitionKind::Move, None))));
        assert!(parse_command("escena pausa girar").is_err());
        assert!(matches!(parse_command("transicion stinger"), Ok(Command::Do(Action::SetTransitionKind { kind: TransitionKind::Stinger }))));
        assert!(matches!(parse_command("transicion-archivo \"C:\\v\\mi stinger.webm\""), Ok(Command::Do(Action::SetTransitionParams { file: Some(f), .. })) if f == "C:\\v\\mi stinger.webm"));
        assert!(matches!(parse_command("transicion-punto 450"), Ok(Command::Do(Action::SetTransitionParams { cut_ms: Some(450), file: None, .. }))));
        assert!(matches!(parse_command("transicion-lienzo vertical general"), Ok(Command::Do(Action::SetCanvasTransition { transition: None, .. }))));
        let Ok(Command::Do(Action::SetCanvasTransition { id, transition: Some(t) })) = parse_command("transicion-lienzo vertical luma 700 C:\\m\\barrido 1.png") else { panic!() };
        assert_eq!((id.as_str(), t.kind, t.ms, t.file.as_str()), ("vertical", TransitionKind::Luma, 700, "C:\\m\\barrido 1.png"));
        let Ok(Command::Animate(a)) = parse_command("animar jugando horizontal 1 10 20 640 360 50 15 800 lineal") else { panic!() };
        assert_eq!(a, AnimSpec { scene: "jugando".into(), canvas: "horizontal".into(), layer: 1, rect: msa_core::Rect { x: 10, y: 20, w: 640, h: 360 }, opacity: Some(0.5), rotation: Some(15.0), ms: 800, smooth: false });
        let Ok(Command::Animate(a)) = parse_command("animar jugando horizontal 0 0 0 1920 1080 500") else { panic!() };
        assert_eq!((a.opacity, a.rotation, a.smooth, a.ms), (None, None, true, 500));
        for bad in ["animar jugando horizontal 0 0 0 0 1080 500", "animar jugando horizontal 0 0 0 10 10", "animar jugando horizontal 0 0 0 10 10 150 500", "animar a b c 0 0 10 10 500"] {
            assert!(parse_command(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn scene_transition_and_layer_placement_undo() {
        let mut cfg = msa_core::Config::sample();
        let mut h = History::default();
        let mut run = |cfg: &mut msa_core::Config, line: &str| scenes_action(cfg, line).and_then(|a| h.apply(cfg, &a));
        run(&mut cfg, "escena-transicion pausa stinger").unwrap();
        let t = cfg.scene("pausa").unwrap().transition.clone().unwrap();
        assert_eq!((t.kind, t.ms, t.file.as_str()), (TransitionKind::Stinger, 0, ""));
        run(&mut cfg, "escena-transicion pausa fundido 600").unwrap();
        assert_eq!(cfg.transition("pausa", "vertical").ms, 600, "la de la escena manda");
        assert!(run(&mut cfg, "escena-transicion nada fundido").is_err());
        assert!(run(&mut cfg, "escena-transicion pausa fundido 99999").is_err());
        run(&mut cfg, "capa-colocar jugando horizontal 0 10 20 300 200 40 30").unwrap();
        let l = &cfg.scene("jugando").unwrap().layers["horizontal"][0];
        assert_eq!((l.rect, l.opacity, l.rotation), (Some(msa_core::Rect { x: 10, y: 20, w: 300, h: 200 }), 0.4, 30.0));
        assert!(run(&mut cfg, "capa-colocar jugando horizontal 0 10 20 300 200 140 30").is_err());
        h.undo(&mut cfg).unwrap();
        assert_eq!(cfg.scene("jugando").unwrap().layers["horizontal"][0].rect, None, "un solo paso de deshacer");
        h.undo(&mut cfg).unwrap();
        h.undo(&mut cfg).unwrap();
        assert_eq!(cfg.scene("pausa").unwrap().transition, None);
    }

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
    fn scene_folders_with_undo() {
        let mut cfg = Config::sample();
        let mut h = History::default();
        let run = |cfg: &mut Config, h: &mut History, line: &str| scenes_action(cfg, line).and_then(|a| h.apply(cfg, &a));
        run(&mut cfg, &mut h, "escena-carpeta pausa Descansos largos").unwrap();
        assert_eq!(cfg.scene("pausa").unwrap().folder.as_deref(), Some("Descansos largos"));
        // una carpeta que se llama como una escena no es «escena repetida»
        run(&mut cfg, &mut h, "escena-carpeta jugando pausa").unwrap();
        run(&mut cfg, &mut h, "escena-carpeta pausa").unwrap();
        assert_eq!(cfg.scene("pausa").unwrap().folder, None);
        assert!(run(&mut cfg, &mut h, "escena-carpeta nadie x").is_err());
        while h.undo(&mut cfg).unwrap() {}
        assert_eq!(cfg, Config::sample());
    }

    #[test]
    fn replay_goes_on_air_and_back() {
        let mut r = Replay::Waiting { prev: "jugando".into(), secs: Some(5), at_ms: 0 };
        assert_eq!(r.step("jugando", None, None, 500), ReplayDo::Nothing, "aún sin archivo");
        assert_eq!(r.step("jugando", Some("rep.mkv".into()), None, 1000), ReplayDo::Show("rep.mkv".into()));
        assert_eq!(r.step(REPLAY_SCENE, None, None, 1100), ReplayDo::Nothing, "el vídeo se está abriendo");
        // 30 s de replay y se piden 5: salta a los 25
        assert_eq!(r.step(REPLAY_SCENE, None, Some((0, 30_000)), 1200), ReplayDo::Seek(25_000));
        assert_eq!(r.step(REPLAY_SCENE, None, Some((26_000, 30_000)), 2200), ReplayDo::Nothing);
        assert_eq!(r.step(REPLAY_SCENE, None, Some((29_800, 30_000)), 6200), ReplayDo::Back("jugando".into()));
        assert_eq!(r, Replay::Idle);
        // cambiar de escena a mano lo cancela; sin archivo en 20 s, se rinde
        let mut r = Replay::Playing { prev: "jugando".into(), secs: None, at_ms: 0, sought: false };
        assert_eq!(r.step("pausa", None, Some((100, 30_000)), 100), ReplayDo::Nothing);
        assert_eq!(r, Replay::Idle);
        let mut r = Replay::Waiting { prev: "jugando".into(), secs: None, at_ms: 0 };
        assert!(matches!(r.step("jugando", None, None, 21_000), ReplayDo::Fail(_)));
        // el vídeo no abre en 10 s: se vuelve
        let mut r = Replay::Playing { prev: "jugando".into(), secs: None, at_ms: 0, sought: false };
        assert_eq!(r.step(REPLAY_SCENE, None, None, 11_000), ReplayDo::Back("jugando".into()));
        // la escena se crea con el vídeo a lienzo entero y, si ya existe, solo cambia el archivo
        let mut cfg = Config::sample();
        replay_scene(&cfg, "a.mkv").apply(&mut cfg).unwrap();
        assert_eq!(cfg.active_scene, REPLAY_SCENE);
        let sc = cfg.scene(REPLAY_SCENE).unwrap();
        assert!(sc.layers.values().all(|l| l.len() == 1 && l[0].rect.is_none() && l[0].source == Visual::Media { path: "a.mkv".into(), repeat: false, more: vec![], shuffle: false }));
        scenes_action(&cfg, &format!("capa-nueva {REPLAY_SCENE} horizontal texto REPETICIÓN")).unwrap().apply(&mut cfg).unwrap();
        replay_scene(&cfg, "b.mkv").apply(&mut cfg).unwrap();
        let l = &cfg.scene(REPLAY_SCENE).unwrap().layers["horizontal"];
        assert_eq!((l.len(), &l[0].source), (2, &Visual::Media { path: "b.mkv".into(), repeat: false, more: vec![], shuffle: false }));
        assert!(matches!(parse_command("repetir 10"), Ok(Command::Repeat(Some(10)))) && matches!(parse_command("repetir"), Ok(Command::Repeat(None))));
        assert!(parse_command("repetir 0").is_err());
    }

    #[test]
    fn imports_obs_and_shows_what_goes_out() {
        let dir = std::env::temp_dir().join(format!("msa-obs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Mi escena.json");
        std::fs::write(&path, r#"{"name": "De OBS", "sources": [
            {"id": "scene", "name": "Juego", "settings": {"items": [{"name": "Captura"}, {"name": "Mic"}]}},
            {"id": "window_capture", "name": "Captura", "settings": {"window": "osu!:WindowsForms:osu!.exe"}},
            {"id": "wasapi_input_capture", "name": "Mic"}]}"#).unwrap();
        let line = format!("importar-obs \"{}\"", path.display());
        let Ok(Command::Transfer(cmd, p)) = parse_command(&line) else { panic!() };
        let mut cfg = Config::sample();
        let (a, report) = import_command(&cfg, &cmd, &p).unwrap();
        a.apply(&mut cfg).unwrap();
        assert_eq!((cfg.collection.as_str(), cfg.active_scene.as_str()), ("De-OBS", "Juego"));
        assert!(report[0].contains("1 escenas") && report[1].contains("1 fuentes no convertidas: Mic"), "{report:?}");
        assert!(parse_command("coleccion-exportar").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
        // EST-10: lo visible del lienzo del destino y el audio que se oye en él
        let mut cfg = Config::sample();
        cfg.destinations.push(msa_core::Destination { id: "tiktok".into(), canvas: "vertical".into(), url: "clave:tiktok".into(), enabled: false, replay_seconds: 0, delay_seconds: 0, kbps: None, height: None, fps: None, split_minutes: 0, split_mb: 0, ..Default::default() });
        cfg.audio[0].muted_on = vec!["vertical".into()];
        cfg.audio[3].muted = true;
        scenes_action(&cfg, "capa-nueva jugando vertical color #FF0000").unwrap().apply(&mut cfg).unwrap();
        scenes_action(&cfg, "capa-nombre jugando vertical 1 Fondo rojo").unwrap().apply(&mut cfg).unwrap();
        Action::SetLayerHidden { scene: "jugando".into(), canvas: "vertical".into(), layer: 0, hidden: true }.apply(&mut cfg).unwrap();
        assert_eq!(dest_check(&cfg, &cfg.destinations[0]), (vec!["Fondo rojo".to_string()], vec!["mic".to_string(), "alertas".to_string()]));
    }

    #[test]
    fn templates_by_command() {
        let mut cfg = Config::sample();
        let mut t = std::collections::BTreeMap::new();
        assert_eq!(template_command(&cfg, &mut t, "escena-plantilla pausa descanso").unwrap(), None);
        assert!(t.contains_key("descanso"));
        let a = template_command(&cfg, &mut t, "escena-desde-plantilla descanso charla").unwrap().unwrap();
        a.apply(&mut cfg).unwrap();
        assert_eq!(cfg.scene("charla").unwrap().layers, cfg.scene("pausa").unwrap().layers);
        assert!(template_command(&cfg, &mut t, "escena-desde-plantilla nada x").is_err());
        assert!(template_command(&cfg, &mut t, "escena-plantilla no-existe x").is_err());
        template_command(&cfg, &mut t, "plantilla-borrar descanso").unwrap();
        assert!(t.is_empty());
        assert!(matches!(parse_command("escena-plantilla pausa x"), Ok(Command::Template(_))), "no va a escenas_action");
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
    fn parses_stop_with_delay_choices() {
        assert!(matches!(parse_command("parar twitch"), Ok(Command::Stop(ref id, None)) if id == "twitch"));
        assert!(matches!(parse_command("parar todo enviar"), Ok(Command::Stop(_, Some(false)))));
        assert!(matches!(parse_command("parar todo cortar"), Ok(Command::Stop(_, Some(true)))));
        assert!(matches!(parse_command("cortar youtube"), Ok(Command::Stop(_, Some(true)))));
        assert!(parse_command("parar todo ya").is_err());
        assert!(matches!(parse_command("subida 8000"), Ok(Command::Do(Action::SetUploadLimit { kbps: 8000 }))));
        assert!(matches!(parse_command("grupo-destinos cargar Solo Twitch"), Ok(Command::DestCfg(_))));
    }

    #[test]
    fn destination_groups_and_options_with_undo() {
        let mut cfg = Config::sample();
        let canvas = cfg.canvases[0].id.clone();
        for (id, url) in [("twitch", "rtmp://live.twitch.tv/app"), ("twitch-2", "rtmp://live.twitch.tv/app"), ("youtube", "rtmp://a.rtmp.youtube.com/live2"), ("grabacion", "grabacion.mkv")] {
            cfg.destinations.push(msa_core::Destination { id: id.into(), url: url.into(), canvas: canvas.clone(), ..Default::default() });
        }
        cfg.validate().unwrap();
        let streams: Vec<String> = cfg.destinations.iter().filter(|d| !msa_core::is_recording(&d.url)).map(|d| d.id.clone()).collect();
        assert_eq!(streams, ["twitch", "twitch-2", "youtube"], "dos cuentas de Twitch a la vez (MUL-19)");
        let (a, b) = (streams[0].clone(), streams[1].clone());
        let mut h = History::default();
        let run = |cfg: &mut Config, h: &mut History, line: &str| {
            let act = dest_action(cfg, line).unwrap();
            h.apply(cfg, &act).unwrap();
        };
        let off = |cfg: &Config| cfg.destinations.iter().filter(|d| d.off).map(|d| d.id.clone()).collect::<Vec<_>>();
        // todos encendidos → grupo «Todo»; luego solo `a` → grupo «Solo uno» (con espacios en el nombre)
        run(&mut cfg, &mut h, "grupo-destinos guardar Todo");
        for id in &streams[1..] {
            run(&mut cfg, &mut h, &format!("destino-incluir {id} no"));
        }
        run(&mut cfg, &mut h, "grupo-destinos guardar Solo uno");
        assert_eq!(cfg.dest_groups["Solo uno"], std::slice::from_ref(&a));
        assert_eq!(cfg.dest_groups["Todo"], streams);
        run(&mut cfg, &mut h, "grupo-destinos cargar Todo");
        assert!(off(&cfg).is_empty());
        run(&mut cfg, &mut h, "grupo-destinos cargar Solo uno");
        assert_eq!(off(&cfg), streams[1..]);
        // deshacer la carga vuelve a todos encendidos
        h.undo(&mut cfg).unwrap();
        assert!(off(&cfg).is_empty());
        run(&mut cfg, &mut h, "grupo-destinos borrar Todo");
        assert!(!cfg.dest_groups.contains_key("Todo"));
        h.undo(&mut cfg).unwrap();
        assert!(cfg.dest_groups.contains_key("Todo"));
        assert!(dest_action(&cfg, "grupo-destinos cargar No existe").is_err());
        assert!(dest_action(&cfg, "grupo-destinos guardar").is_err());
        // opciones de un destino
        run(&mut cfg, &mut h, &format!("destino-opcion {b} prioridad 7"));
        run(&mut cfg, &mut h, &format!("destino-opcion {b} codec hevc"));
        run(&mut cfg, &mut h, &format!("destino-opcion {b} al-parar cortar"));
        run(&mut cfg, &mut h, &format!("destino-opcion {b} adaptativo no"));
        let d = cfg.destinations.iter().find(|d| d.id == b).unwrap();
        assert_eq!((d.priority, d.codec, d.cut_on_stop, d.adaptive_on()), (7, VideoCodec::Hevc, true, false));
        h.undo(&mut cfg).unwrap();
        assert!(cfg.destinations.iter().find(|d| d.id == b).unwrap().adaptive_on(), "una emisión lo trae encendido");
        assert!(dest_action(&cfg, &format!("destino-opcion {b} prioridad 11")).and_then(|act| h.apply(&mut cfg, &act)).is_err());
        // perfiles de delay para varios destinos
        run(&mut cfg, &mut h, "delay-perfil guardar 120 Torneo 120 s");
        run(&mut cfg, &mut h, &format!("delay-perfil aplicar {a},{b} Torneo 120 s"));
        assert!(cfg.destinations.iter().filter(|d| d.id == a || d.id == b).all(|d| d.delay_seconds == 120));
        h.undo(&mut cfg).unwrap();
        assert!(cfg.destinations.iter().filter(|d| d.id == a || d.id == b).all(|d| d.delay_seconds == 0));
        assert!(dest_action(&cfg, "delay-perfil aplicar todo Otro").is_err());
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
        assert!(chat_action(&cfg, "chat youtube canal").is_err(), "YouTube necesita conectar la cuenta");
        let a = chat_action(&cfg, "chat kick https://kick.com/Mi-Canal").unwrap();
        assert!(matches!(&a, Action::SetChat { chat } if chat[1].platform == "kick" && chat[1].channel == "mi-canal"));
        let a = chat_action(&cfg, "chat-quitar twitch mi_canal").unwrap();
        History::default().apply(&mut cfg, &a).unwrap();
        assert!(cfg.chat.is_empty());
    }

    #[test]
    fn highlights_chat_words_with_undo() {
        let mut cfg = Config::sample();
        let mut h = History::default();
        let a = chat_action(&cfg, "chat-resaltar Sorteo").unwrap();
        h.apply(&mut cfg, &a).unwrap();
        assert_eq!(cfg.chat_highlight, ["sorteo"]);
        assert!(chat_action(&cfg, "chat-resaltar sorteo").is_err(), "repetida");
        assert!(chat_action(&cfg, "chat-resaltar quitar otra").is_err());
        let a = chat_action(&cfg, "chat-resaltar quitar sorteo").unwrap();
        h.apply(&mut cfg, &a).unwrap();
        assert!(cfg.chat_highlight.is_empty());
        h.undo(&mut cfg).unwrap();
        assert_eq!(cfg.chat_highlight, ["sorteo"]);
        assert!(matches!(parse_command("chat-mostrar 12"), Ok(Command::ChatShow(12))));
        assert!(parse_command("chat-mostrar x").is_err());
    }

    #[test]
    fn video_filter_commands_with_undo() {
        let mut cfg = msa_core::Config::sample();
        let mut h = History::default();
        let mut run = |cfg: &mut msa_core::Config, line: &str| -> Result<(), String> {
            match parse_command(line)? {
                Command::Fx(l) => fx_action(cfg, &l).and_then(|a| h.apply(cfg, &a)),
                Command::Do(a) => h.apply(cfg, &a),
                Command::Scenes(l) => scenes_action(cfg, &l).and_then(|a| h.apply(cfg, &a)),
                _ => Err("otro comando".into()),
            }
        };
        let before = cfg.clone();
        run(&mut cfg, "color-key jugando horizontal 0 #FFFFFF 30 10").unwrap();
        run(&mut cfg, "luma jugando horizontal 0 10 90 5").unwrap();
        run(&mut cfg, "nitidez jugando horizontal 0 50").unwrap();
        run(&mut cfg, "desenfoque jugando horizontal 0 4").unwrap();
        run(&mut cfg, "pixelado jugando horizontal 0 8").unwrap();
        run(&mut cfg, "desplazar jugando horizontal 0 30 -10").unwrap();
        run(&mut cfg, "lut jugando horizontal 0 70 C:\\mis luts\\cine.cube").unwrap();
        run(&mut cfg, "mascara jugando horizontal 0 luminancia \"C:\\m\\círculo.png\"").unwrap();
        run(&mut cfg, "fusion jugando horizontal 0 trama").unwrap();
        run(&mut cfg, "filtro-capa jugando horizontal 0 desenfoque no").unwrap();
        run(&mut cfg, "ajuste jugando horizontal 0 rellenar").unwrap();
        let l = &cfg.scene("jugando").unwrap().layers["horizontal"][0];
        let fx = &l.fx;
        assert_eq!((fx.sharpen, fx.blur, fx.pixelate, fx.scroll, fx.blend), (0.5, 4.0, 8, [30.0, -10.0], msa_core::BlendMode::Screen));
        assert_eq!(fx.lut.as_ref().unwrap().path, "C:\\mis luts\\cine.cube");
        assert_eq!(fx.mask, Some(msa_core::Mask { path: "C:\\m\\círculo.png".into(), luma: true }));
        assert_eq!(fx.luma_key, Some(msa_core::LumaKey { min: 0.1, max: 0.9, smoothness: 0.05 }));
        assert!(!fx.on("desenfoque") && fx.blur == 4.0, "apagado guarda el valor");
        assert!(l.fill);
        for bad in ["desenfoque jugando horizontal 0 99", "luma jugando horizontal 0 90 10 5", "fusion jugando horizontal 0 otra", "filtro-capa jugando horizontal 0 nada no", "nitidez jugando horizontal 9 50", "mascara jugando horizontal 0 alfa", "ajuste jugando horizontal 0 girar"] {
            assert!(run(&mut cfg, bad).is_err(), "{bad}");
        }
        run(&mut cfg, "filtro-capa jugando horizontal 0 desenfoque si").unwrap();
        run(&mut cfg, "color-key jugando horizontal 0 no").unwrap();
        assert!(cfg.scene("jugando").unwrap().layers["horizontal"][0].fx.color_key.is_none());
        // copiar filtros y transformación a la capa de otra escena
        run(&mut cfg, "capa jugando horizontal 0 10 20 300 200").unwrap();
        run(&mut cfg, "capa-copiar-filtros jugando horizontal 0 pausa horizontal 0").unwrap();
        run(&mut cfg, "capa-copiar-transformacion jugando horizontal 0 pausa horizontal 0").unwrap();
        let (a, b) = (&cfg.scene("jugando").unwrap().layers["horizontal"][0], &cfg.scene("pausa").unwrap().layers["horizontal"][0]);
        assert_eq!((&a.fx, a.rect, a.fill), (&b.fx, b.rect, b.fill));
        assert!(matches!(b.source, Visual::Text { .. }), "la fuente no cambia");
        assert!(run(&mut cfg, "capa-copiar-filtros jugando horizontal 0 pausa horizontal 5").is_err());
        while h.undo(&mut cfg).unwrap() {}
        assert_eq!(cfg, before);
    }

    #[test]
    fn fill_crops_to_the_area_shape() {
        let r = |l, t, rr, b| RECT { left: l, top: t, right: rr, bottom: b };
        // 1920x1080 en un hueco cuadrado: se queda el centro
        assert_eq!(cover_crop(r(0, 0, 1920, 1080), r(0, 0, 500, 500)), r(420, 0, 1500, 1080));
        // 1080x1920 en 16:9: la franja central
        assert_eq!(cover_crop(r(0, 0, 1080, 1920), r(0, 0, 1600, 900)), r(0, 656, 1080, 1263));
        assert_eq!(cover_crop(r(10, 10, 20, 20), r(0, 0, 100, 100)), r(10, 10, 20, 20));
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
        assert_eq!(media_command(&cfg, &format!("video pausa horizontal {n} ir 12.5")), Ok((media_key("C:\\v\\intro.mp4", &[], false), MediaOp::Seek(12_500))));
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
    fn playlists_slideshows_and_text_from_file() {
        let mut cfg = msa_core::Config::sample();
        let run = |cfg: &mut msa_core::Config, line: &str| scenes_action(cfg, line).and_then(|a| a.apply(cfg)).map(drop);
        // lista: «|» separa archivos; cambiarla guarda repetir y aleatorio
        run(&mut cfg, "capa-nueva pausa horizontal video C:\\v\\a.mp4|C:\\v\\b.mp3").unwrap();
        let n = cfg.scene("pausa").unwrap().layers["horizontal"].len() - 1;
        run(&mut cfg, &format!("capa-aleatorio pausa horizontal {n} si")).unwrap();
        run(&mut cfg, &format!("capa-cambiar pausa horizontal {n} video C:\\v\\a.mp4|C:\\v\\b.mp3|C:\\v\\c.mkv")).unwrap();
        let src = cfg.scene("pausa").unwrap().layers["horizontal"][n].source.clone();
        assert_eq!(src, Visual::Media { path: "C:\\v\\a.mp4".into(), repeat: true, more: vec!["C:\\v\\b.mp3".into(), "C:\\v\\c.mkv".into()], shuffle: true });
        let Visual::Media { path, more, shuffle, .. } = &src else { unreachable!() };
        assert_eq!(media_shown(&media_key(path, more, *shuffle)), "a.mp4 (+2)");
        assert_eq!(media_command(&cfg, &format!("video pausa horizontal {n} siguiente")).unwrap().1, MediaOp::Skip(1));
        assert_eq!(media_command(&cfg, &format!("video pausa horizontal {n} anterior")).unwrap().1, MediaOp::Skip(-1));
        // presentación
        run(&mut cfg, "capa-nueva pausa vertical pase 8 C:\\fotos|C:\\x.png").unwrap();
        let m = cfg.scene("pausa").unwrap().layers["vertical"].len() - 1;
        run(&mut cfg, &format!("capa-fundido pausa vertical {m} no")).unwrap();
        assert_eq!(cfg.scene("pausa").unwrap().layers["vertical"][m].source, Visual::Slideshow { paths: vec!["C:\\fotos".into(), "C:\\x.png".into()], seconds: 8, shuffle: false, fade: false });
        assert!(run(&mut cfg, "capa-nueva pausa vertical pase 0 C:\\fotos").is_err(), "0 s no vale");
        assert!(run(&mut cfg, &format!("capa-fundido pausa horizontal {n} si")).is_err(), "un vídeo no tiene fundido");
        // texto leído de archivo: guarda el estilo
        run(&mut cfg, "capa-cambiar pausa horizontal 0 texto-archivo C:\\snip\\cancion.txt").unwrap();
        assert!(matches!(&cfg.scene("pausa").unwrap().layers["horizontal"][0].source, Visual::Text { file: Some(f), size: 96.0, bold: true, .. } if f == "C:\\snip\\cancion.txt"));
    }

    #[test]
    fn counters_command_with_undo_and_hotkeys() {
        let mut cfg = msa_core::Config::sample();
        let mut h = History::default();
        let mut run = |cfg: &mut msa_core::Config, line: &str| counter_action(cfg, line).and_then(|a| h.apply(cfg, &a));
        run(&mut cfg, "contador muertes +1").unwrap();
        run(&mut cfg, "contador muertes +1").unwrap();
        run(&mut cfg, "contador muertes -1").unwrap();
        assert_eq!(cfg.counters["muertes"], 1);
        run(&mut cfg, "contador muertes 10").unwrap();
        assert_eq!(cfg.counters["muertes"], 10);
        run(&mut cfg, "contador muertes 0").unwrap();
        assert_eq!(cfg.counters["muertes"], 0);
        assert!(run(&mut cfg, "contador muertes mucho").is_err() && run(&mut cfg, "contador").is_err());
        run(&mut cfg, "contador muertes quitar").unwrap();
        assert!(cfg.counters.is_empty());
        drop(run);
        assert!(h.undo(&mut cfg).unwrap());
        assert_eq!(cfg.counters["muertes"], 0);
        assert!(h.undo(&mut cfg).unwrap() && h.undo(&mut cfg).unwrap());
        assert_eq!(cfg.counters["muertes"], 1);
        // vale como atajo
        assert!(matches!(parse_command("contador muertes +1"), Ok(Command::Counter(_))));
    }

    #[test]
    fn each_camera_keeps_its_own_device_and_mode() {
        let mut cfg = msa_core::Config::sample();
        let run = |cfg: &mut msa_core::Config, line: &str| scenes_action(cfg, line).and_then(|a| a.apply(cfg)).map(drop);
        run(&mut cfg, "capa-nueva pausa horizontal webcam").unwrap();
        run(&mut cfg, "capa-nueva pausa horizontal webcam Elgato HD60 X").unwrap();
        run(&mut cfg, "capa-nueva pausa vertical webcam Trust USB Camera").unwrap();
        // el modo de la capturadora no toca la otra cámara; la capa sin dispositivo sigue a la primera que dice cuál
        run(&mut cfg, "capa-camara 1920x1080@60 Elgato HD60 X").unwrap();
        let cams: Vec<Visual> = cfg.scene("pausa").unwrap().layers.values().flatten().filter(|l| matches!(l.source, Visual::Webcam { .. })).map(|l| l.source.clone()).collect();
        let elgato = Visual::Webcam { device: Some("Elgato HD60 X".into()), mode: Some([1920, 1080, 60]) };
        assert_eq!(cams, [elgato.clone(), elgato, Visual::Webcam { device: Some("Trust USB Camera".into()), mode: None }]);
        assert_eq!(cam_key(&None), CAM_DEFAULT);
        assert_ne!(cam_key(&Some("Elgato HD60 X".into())), cam_key(&Some("Trust USB Camera".into())));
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
    fn filter_management_commands_undo() {
        let mut cfg = Config::sample();
        let mut h = History::default();
        let before = cfg.clone();
        let mut run = |cfg: &mut Config, line: &str| -> Result<Vec<String>, String> {
            let a = if line.starts_with("filtro ") {
                let w: Vec<&str> = line.split_whitespace().collect();
                filter_action(cfg, w[1], w[2], w[3])?
            } else {
                filters_command(cfg, line)?
            };
            h.apply(cfg, &a)?;
            Ok(cfg.audio.iter().find(|a| a.id == "mic").unwrap().filters.iter().map(filter_label).collect())
        };
        assert_eq!(run(&mut cfg, "filtros-preset mic voz").unwrap(), ["ruido", "puerta", "compresor", "limitador"]);
        assert_eq!(run(&mut cfg, "filtro-activar mic 1 no").unwrap(), ["ruido", "puerta (apagado)", "compresor", "limitador"]);
        assert_eq!(run(&mut cfg, "filtro mic puerta si").unwrap()[1], "puerta", "«si» la vuelve a encender en su sitio");
        assert_eq!(run(&mut cfg, "filtro-mover mic 3 arriba").unwrap(), ["ruido", "puerta", "limitador", "compresor"]);
        assert!(run(&mut cfg, "filtro-mover mic 0 arriba").is_err() && run(&mut cfg, "filtro-activar mic 9 si").is_err());
        run(&mut cfg, "filtro-ajustar mic 3 relacion 6").unwrap();
        assert!(matches!(cfg.audio[1].filters[3].filter, Filter::Compressor { ratio: 6.0, .. }));
        assert!(run(&mut cfg, "filtro-ajustar mic 3 relacion 600").is_err() && run(&mut cfg, "filtro-ajustar mic 0 umbral -3").is_err());
        assert_eq!(run(&mut cfg, "filtro mic ecualizador si").unwrap().len(), 5);
        // el ducking de la música lo manda el micro por defecto; la fuente se cambia con «fuente»
        run(&mut cfg, "filtro escritorio ducking si").unwrap();
        assert!(matches!(&cfg.audio[0].filters[0].filter, Filter::Ducking { source, .. } if source == "mic"));
        run(&mut cfg, "filtro-ajustar escritorio 0 fuente alertas").unwrap();
        assert!(run(&mut cfg, "filtro-ajustar escritorio 0 fuente escritorio").is_err(), "no consigo misma");
        assert!(run(&mut cfg, "filtros-copiar escritorio alertas").is_err(), "el ducking copiado dependería de sí misma");
        run(&mut cfg, "filtros-copiar mic multimedia").unwrap();
        assert_eq!(cfg.audio[3].filters, cfg.audio[1].filters);
        run(&mut cfg, "fuente-mover mic arriba").unwrap();
        assert_eq!(cfg.audio[0].id, "mic");
        assert!(run(&mut cfg, "fuente-mover mic arriba").is_err());
        while h.undo(&mut cfg).unwrap() {}
        assert_eq!(cfg, before, "todo se deshace");
    }

    #[test]
    fn mixer_commands_parse() {
        assert!(matches!(parse_command("solo mic"), Ok(Command::Solo(Some(s))) if s == "mic"));
        assert!(matches!(parse_command("solo no"), Ok(Command::Solo(None))));
        assert!(matches!(parse_command("escuchar-sin-filtros mic si"), Ok(Command::RawMonitor(s, true)) if s == "mic"));
        assert!(matches!(parse_command("fuente-ocultar alertas si"), Ok(Command::Do(Action::SetMixerHidden { hidden: true, .. }))));
        assert!(matches!(parse_command("volumen-escena pausa mic 50%"), Ok(Command::Do(Action::SetSceneVolume { volume: Some(v), .. })) if v == 0.5));
        assert!(matches!(parse_command("volumen-escena pausa mic quitar"), Ok(Command::Do(Action::SetSceneVolume { volume: None, .. }))));
        assert!(parse_command("volumen-escena pausa mic mucho").is_err());
        let mut cfg = Config::sample();
        let Ok(Command::Do(a)) = parse_command("volumen-escena jugando mic 40") else { panic!() };
        a.apply(&mut cfg).unwrap();
        assert_eq!(channel(&cfg, &cfg.audio[1]).gain, 0.4, "en el aire manda el volumen de la escena");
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
        assert_eq!(super::record_kbps((1920, 1080), 60, 12), 14929);
        assert_eq!(super::record_kbps((1920, 1080), 180, 12), 44789);
        assert_eq!(super::record_kbps((1920, 1080), 240, 12), 59719);
        assert_eq!(super::record_kbps((640, 360), 30, 12), 6000, "nunca menos que una emisión");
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

    #[test]
    fn parses_recording_commands() {
        assert!(matches!(parse_command("pausar"), Ok(Command::Pause(None, true))));
        assert!(matches!(parse_command("reanudar grabacion"), Ok(Command::Pause(Some(ref id), false)) if id == "grabacion"));
        assert!(matches!(parse_command("marcador  jugada buena "), Ok(Command::Marker(ref t)) if t == "jugada buena"));
        assert!(matches!(parse_command("marcador"), Ok(Command::Marker(ref t)) if t.is_empty()));
        assert!(matches!(parse_command(r#"remux "C:\Mis vídeos\directo.mkv""#), Ok(Command::Remux(ref p)) if p == r"C:\Mis vídeos\directo.mkv"));
        assert!(parse_command("remux").is_err());
        assert!(matches!(parse_command("dividir grabacion 30"), Ok(Command::Do(Action::SetDestinationSplit { minutes: 30, mb: 0, .. }))));
        assert!(matches!(parse_command("dividir grabacion 0 4000"), Ok(Command::Do(Action::SetDestinationSplit { minutes: 0, mb: 4000, .. }))));
        assert!(parse_command("dividir grabacion").is_err() && parse_command("dividir grabacion x").is_err());
        assert!(matches!(parse_command("grabar-con-directo si"), Ok(Command::Do(Action::SetRecordWithStream { on: true }))));
    }

    #[test]
    fn remux_refuses_other_files_and_never_overwrites() {
        assert!(remux_file("video.avi", |_| {}).is_err());
        let dir = std::env::temp_dir().join(format!("bol-remux-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (mkv, mp4) = (dir.join("a.mkv"), dir.join("a.mp4"));
        std::fs::write(&mkv, b"no es un mkv").unwrap();
        let e = remux_file(&mkv.to_string_lossy(), |_| {}).unwrap_err();
        assert!(e.contains("Matroska") && !mp4.exists(), "{e}: no deja un .mp4 roto");
        std::fs::write(&mp4, b"mio").unwrap();
        assert!(remux_file(&mkv.to_string_lossy(), |_| {}).unwrap_err().contains("ya existe"));
        assert_eq!(std::fs::read(&mp4).unwrap(), b"mio");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

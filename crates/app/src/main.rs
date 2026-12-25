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
mod commands;
mod compose;
mod crash;
mod dest;
mod diag;
mod remote;
mod secret;
mod stats;
mod outputs;
mod ui;
mod update;
mod wizard;

use audio::{CHANNELS, Channel, Device, Mixer, Monitor, RATE, Source};
use capture::{Target, WindowCapture, find_window_by_process};
use commands::*;
use compose::*;
use dest::{Meta, Msg, Output, Stats};
use encode::{
    AAC_FRAME, AacEncoder, H264Encoder, Nv12Converter, Packet, VideoCodec, create_device, create_nv12, fit_rect,
};
use log::{error, info, warn};
use msa_core::{Action, AudioSource, Config, Crop, Filter, FilterSlot, History, SourceKind, Transition, TransitionKind, Visual, parse_color};
use outputs::*;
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
/// Título de la ventana principal (se busca por él para saber si está minimizada).
const APP_TITLE: &str = "Black Orbit Live";
/// Los datos están en %APPDATA%\Black Orbit Live (app instalada): las grabaciones nuevas van a Vídeos.
static INSTALLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// `reiniciar-motor`: el motor se para y vuelve a arrancar con la configuración nueva sin cerrar la ventana
/// (FPS, resolución de los lienzos, destinos y perfiles nuevos).
static RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Ventana abierta sin captura en la línea de comandos.
const NO_TARGET: &str = "-";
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
            viewport: eframe::egui::ViewportBuilder::default().with_inner_size([1280.0, 800.0]).with_title(APP_TITLE).with_icon(eframe::egui::IconData {
                rgba: include_bytes!("../../../assets/icono-64.rgba").to_vec(),
                width: 64,
                height: 64,
            }),
            // paneles y tamaño de la ventana, junto a la configuración
            persistence_path: Some("ventana.ron".into()),
            ..Default::default()
        };
        let app_tx = tx.clone();
        if let Err(e) = eframe::run_native(APP_TITLE, options, Box::new(move |cc| Ok(Box::new(ui::App::new(cc, shared, app_tx))))) {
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
    let mut audio_failed: std::collections::HashMap<String, AudioSpec> = Default::default();
    let (mut sources, mut ids, mut specs) = (Vec::new(), Vec::new(), Vec::new());
    for a in &cfg.audio {
        let started = match start_audio(a) {
            Ok(m) => m,
            Err(e) if a.kind == SourceKind::DesktopOutput => return Err(e.into()),
            Err(e) => {
                warn!("audio «{}» no disponible ({})", a.id, e.message());
                // no se reintenta en marcha hasta que cambie (otro micro, por ejemplo)
                audio_failed.insert(a.id.clone(), audio_spec(a));
                continue;
            }
        };
        sources.push((started, channel(&cfg, a)));
        ids.push(a.id.clone());
        specs.push(audio_spec(a));
    }
    // fuentes de audio que se abren en marcha (otro micro, una nueva) en otro hilo: abrir WASAPI tarda
    let (audio_tx, audio_rx) = mpsc::channel::<(String, AudioSpec, windows::core::Result<Source>)>();
    let mut audio_opening: std::collections::HashMap<String, AudioSpec> = Default::default();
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
    // los que no abrieron (borrados, dañados) y en qué tick: se reintentan cada 10 s, avisando solo la primera vez
    let mut media_failed: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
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
        "Comandos: vol <fuente> <0-200>, mute <fuente>, unmute <fuente>, balance <fuente> <-100…100>, mono/estereo <fuente>, escuchar/noescuchar <fuente>, filtro <fuente> <ruido|puerta|compresor|limitador|expansor|ecualizador|polaridad|autoganancia|ducking> <si|no>, filtro <fuente> ganancia <dB>, filtro-activar/mover/ajustar, filtros-copiar <origen> <destino>, filtros-preset <fuente> <voz|diadema|condensador|ninguno>, fuente-ocultar/fuente-mover, micros, micro <fuente> <id|predeterminado>, audio-nueva <nombre> micro|app|escritorio-sin …, audio-quitar <fuente>, volumen-escena <escena> <fuente> <0-200|quitar>, solo <fuente|no>, escuchar-sin-filtros <fuente> si|no, maestro <0-200>, retraso <fuente> <ms>, ruta <fuente> <lienzo|destino> si|no, niveles, estado, destinos, iniciar/parar <destino|todo>, guardar (replay), escena <nombre> [transición] [ms], escena-nueva/duplicar/renombrar/mover/borrar/transicion, capa-nueva/mover/quitar/colocar (sin argumentos dicen su uso), transicion <ms|tipo>, transicion-archivo/punto/suavizado/lienzo, transicion-ya, animar, contador <nombre> +1|-1|<n>, silenciar <fuente> (alterna), undo, redo, foto, apps"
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
    // la ventana minimizada (sin proyector): la vista previa no se copia, como en modo gaming
    let mut ui_minimized = false;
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
        // el mezclador sigue a la configuración: micro cambiado, fuente nueva o quitada (sin reiniciar el motor)
        let mut audio_changed = false;
        while let Ok((id, spec, opened)) = audio_rx.try_recv() {
            audio_opening.remove(&id);
            let wanted = cfg.audio.iter().find(|a| a.id == id);
            match opened {
                // la configuración cambió mientras se abría: se descarta y se vuelve a mirar abajo
                Ok(_) if wanted.is_none_or(|a| audio_spec(a) != spec) => {}
                Ok(src) => {
                    info!("Audio «{id}»: {}", src.name);
                    match ids.iter().position(|i| *i == id) {
                        Some(i) => {
                            mixer.replace(i, src);
                            specs[i] = spec;
                        }
                        None => {
                            mixer.push(src, channel(&cfg, wanted.unwrap()));
                            ids.push(id);
                            specs.push(spec);
                        }
                    }
                    audio_changed = true;
                }
                Err(e) => {
                    warn!("audio «{id}» no disponible ({})", e.message());
                    audio_failed.insert(id, spec);
                }
            }
        }
        if n % 10 == 0 {
            while let Some(i) = ids.iter().position(|id| !cfg.audio.iter().any(|a| &a.id == id)) {
                info!("Audio «{}» quitado del mezclador", ids[i]);
                mixer.remove(i);
                ids.remove(i);
                specs.remove(i);
                audio_changed = true;
            }
            // una que falló y se quitó vuelve a intentarse si se añade otra vez (p. ej. con Deshacer)
            audio_failed.retain(|id, _| cfg.audio.iter().any(|a| &a.id == id));
            for a in &cfg.audio {
                let spec = audio_spec(a);
                let running = ids.iter().position(|id| *id == a.id).map(|i| &specs[i]);
                if running == Some(&spec) || audio_opening.get(&a.id) == Some(&spec) || audio_failed.get(&a.id) == Some(&spec) {
                    continue;
                }
                audio_failed.remove(&a.id);
                audio_opening.insert(a.id.clone(), spec.clone());
                let (tx, a) = (audio_tx.clone(), a.clone());
                std::thread::spawn(move || {
                    let opened = start_audio(&a);
                    let _ = tx.send((a.id, spec, opened));
                });
            }
        }
        if audio_changed {
            apply_mixer(&mut mixer, &cfg, &ids, &outputs);
        }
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
        let preview_fps = if degrade >= 1 { 10 } else { cfg.video.profile.preview_fps(FPS) };
        let show_preview = phase.map_or(preview_on && !gaming && !ui_minimized && degrade < 2, |p| p.0);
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
            lane.drawn = index.iter().copied().zip(&layers).map(|(i, l)| (i, l.dest, l.crop)).collect();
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
                lane.studio_drawn = index.into_iter().zip(&layers).map(|(i, l)| (i, l.dest, l.crop)).collect();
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
                Ok(Command::ListMics) => {
                    match audio::microphones() {
                        Ok(v) => v.iter().for_each(|(id, name, default)| info!("  {name}{}: {id}", if *default { " (predeterminado)" } else { "" })),
                        Err(e) => warn!("no se pudo listar los micrófonos: {e}"),
                    }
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
            // la cámara que entrega muchos menos fotogramas de los de su modo: casi siempre es la exposición automática
            for c in cams.values_mut() {
                let (Some(low), Some(w)) = (c.minute_low.take(), &c.cam) else { continue };
                if (low as f32) < w.fps / 2.0 {
                    warn!("la cámara {} llegó a dar solo {low} FPS de {:.0} (se verá a tirones): suele ser poca luz con la exposición automática; da más luz o fija la exposición en los ajustes de la cámara", w.name, w.fps);
                }
            }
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
            for c in cams.values_mut().filter(|c| c.cam.is_some()) {
                let stored = c.slot.stored.load(Ordering::Relaxed);
                // el primer segundo con imagen va a medias (la cámara acaba de abrirse): no cuenta
                let before = std::mem::replace(&mut c.counted, stored);
                if before == 0 {
                    continue;
                }
                let got = stored - before;
                c.minute_low = Some(c.minute_low.map_or(got, |l| l.min(got)));
            }
            // GAM-10: los instantes de llegada de la captura con más fotogramas de las que son un juego («juego» o la
            // ventana que está delante); 5 s de ventana. Las demás (el escritorio, un navegador) solo mandan imagen
            // cuando cambia algo y sus «tirones» no lo son
            let front = capture::foreground_exe().filter(|e| !e.eq_ignore_ascii_case("explorer.exe"));
            let is_game = |k: &str| k == "juego" || front.as_deref().is_some_and(|f| k.strip_prefix("ventana ").is_some_and(|e| e.eq_ignore_ascii_case(f)));
            let mut best: Vec<i64> = Vec::new();
            for (k, c) in &captures {
                let v = std::mem::take(&mut *c.times.lock().unwrap());
                if is_game(k) && v.len() > best.len() {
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
                let c = cams.entry(key.clone()).or_insert_with(|| Cam { device: dev.clone(), mode, cam: None, slot: Arc::new(FrameSlot::new(&device)), pending: false, warned: false, failed: Instant::now() - Duration::from_secs(60), counted: 0, minute_low: None });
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
                if medias.contains_key(&key) || media_pending.contains(&key) || media_failed.get(&key).is_some_and(|t| n < t + 10 * FPS) {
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
                    media_failed.remove(&key);
                    medias.insert(key, m);
                }
                Err(e) => {
                    if media_failed.insert(key.clone(), n).is_none() {
                        warn!("no se pudo abrir {}: {e} (se reintenta cada 10 s)", media_shown(&key));
                    }
                }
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
            ui_minimized = ui.as_ref().is_some_and(|u| !u.lock().unwrap().projector_open) && capture::own_window_minimized(APP_TITLE);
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
            // los medidores al ritmo de la vista previa (el resto del estado va a 10 Hz y se veían a saltos)
            // por id: `sh.audio` va en el orden de la configuración y el mezclador en el suyo
            for row in sh.audio.iter_mut() {
                if let Some(i) = ids.iter().position(|id| *id == row.id) {
                    row.level = mixer.levels[i];
                }
            }
            sh.master = mixer.master_level;
            // la ventana se dibuja cuando hay imagen nueva: con su propio temporizador iba desfasada y daba tirones
            let wake = show_preview.then(|| sh.repaint.clone()).flatten();
            drop(sh);
            // con retraso (aunque sea 1 ms) egui repinta una vez; sin él, dos seguidas
            if let Some(ctx) = wake {
                ctx.request_repaint_after(Duration::from_millis(1));
            }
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
                            let seen = drawn.iter().find(|d| d.0 == i);
                            let r = seen.map(|(_, d, _)| msa_core::Rect { x: d.left, y: d.top, w: d.right - d.left, h: d.bottom - d.top });
                            // píxeles de la fuente por píxel del lienzo, para recortar arrastrando (Alt)
                            let scale = seen.map_or([0.0; 2], |(_, d, c)| [(c.right - c.left) as f32 / (d.right - d.left).max(1) as f32, (c.bottom - c.top) as f32 / (d.bottom - d.top).max(1) as f32]);
                            let r = r.or(c.rect).unwrap_or(msa_core::Rect { x: 0, y: 0, w: l.canvas.size.0 as i32, h: l.canvas.size.1 as i32 });
                            let cr = c.crop.unwrap_or_default();
                            ui::LayerBox {
                                name: layer_name(&c.source),
                                label: c.name.clone(),
                                source: c.source.clone(),
                                rect: [r.x, r.y, r.w, r.h],
                                crop: [cr.left, cr.top, cr.right, cr.bottom],
                                scale,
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
            // en el orden de la configuración (MIX-14), también las que aún se abren o no se pudieron abrir: así se
            // pueden quitar o cambiar de micro desde el mezclador
            let names: Vec<&str> = mixer.names().collect();
            sh.audio = cfg
                .audio
                .iter()
                .map(|a| {
                    let i = ids.iter().position(|id| *id == a.id);
                    let name = match i {
                        Some(i) => names[i].to_string(),
                        None if audio_opening.contains_key(&a.id) => "Conectando…".into(),
                        None => "No disponible".into(),
                    };
                    ui::AudioRow {
                        id: a.id.clone(),
                        name,
                        level: i.map_or(0.0, |i| mixer.levels[i]),
                        volume: a.volume,
                        muted: a.muted,
                        balance: a.balance,
                        mono: a.mono,
                        monitor: a.monitor,
                        delay_ms: a.delay_ms,
                        filters: a.filters.clone(),
                        hidden: a.hidden_in_mixer,
                        mic: a.kind == SourceKind::Microphone,
                        device: a.device.clone(),
                        solo: i.is_some() && mixer.solo == i,
                        raw_monitor: i.is_some_and(|i| mixer.raw_monitor[i]),
                        scene_volume: cfg.scene(&cfg.active_scene).ok().and_then(|s| s.volumes.get(&a.id).copied()),
                    }
                })
                .collect();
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
    // se cerró a mitad de una repetición: la próxima vez se abre en la escena de antes, no en el clip
    if let Replay::Playing { prev, .. } | Replay::Waiting { prev, .. } = &replay
        && cfg.active_scene == REPLAY_SCENE
        && cfg.scenes.iter().any(|s| s.id == *prev)
    {
        cfg.active_scene = prev.clone();
        if let Err(e) = cfg.save(Path::new(CONFIG_FILE)) {
            warn!("no se pudo guardar {CONFIG_FILE}: {e}");
        }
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

/// Qué abre una fuente de audio: si cambia (otro micro) hay que reabrirla.
type AudioSpec = (SourceKind, Option<String>);

fn audio_spec(a: &msa_core::AudioSource) -> AudioSpec {
    (a.kind.clone(), a.device.clone())
}

/// Abre la captura de una fuente de audio de la configuración.
fn start_audio(a: &msa_core::AudioSource) -> windows::core::Result<Source> {
    Source::start(match &a.kind {
        SourceKind::DesktopOutput => Device::DesktopOutput,
        SourceKind::Microphone => Device::Microphone(a.device.clone()),
        SourceKind::Web => Device::Web,
        SourceKind::Media => Device::Media,
        SourceKind::App(exe) => Device::App(exe.clone()),
        SourceKind::DesktopExcept(exe) => Device::DesktopExcept(exe.clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_files_in_any_windows_encoding() {
        let mut le = vec![0xFF, 0xFE];
        le.extend("canción ♪".encode_utf16().flat_map(u16::to_le_bytes));
        let mut be = vec![0xFE, 0xFF];
        be.extend("canción ♪".encode_utf16().flat_map(u16::to_be_bytes));
        assert_eq!(decode_text(&le), "canción ♪");
        assert_eq!(decode_text(&be), "canción ♪");
        assert_eq!(decode_text("\u{feff}canción ♪".as_bytes()), "canción ♪");
        assert_eq!(decode_text(b"canci\xF3n"), "canción", "ANSI");
    }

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
        assert!(matches!(parse_command("micro mic predeterminado"), Ok(Command::Do(Action::SetAudioDevice { device: None, .. }))));
        assert!(matches!(parse_command("micro mic {0.0.1.00000000}.{x}"), Ok(Command::Do(Action::SetAudioDevice { device: Some(_), .. }))));
        assert!(matches!(parse_command("audio-nueva discord app Discord.exe"), Ok(Command::Do(Action::AddAudioSource { source: AudioSource { kind: SourceKind::App(_), .. }, .. }))));
        assert!(matches!(parse_command("audio-nueva mic-2 micro {0.0.1.00000000}.{x}"), Ok(Command::Do(Action::AddAudioSource { source: AudioSource { device: Some(_), .. }, .. }))));
        assert!(parse_command("audio-nueva x app").is_err());
        assert!(matches!(parse_command("audio-quitar mic"), Ok(Command::Do(Action::RemoveAudioSource { .. }))));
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

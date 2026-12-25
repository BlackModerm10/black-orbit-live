//! Logs a archivo (RNF-20) y paquete de diagnóstico (NEW-01).
//! Nada de lo que se escribe aquí puede contener una clave de emisión entera (SEG-02).

use std::{
    fmt::Write as _,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

use log::{Level, LevelFilter, Log, Metadata, Record};
use windows::{
    Win32::{
        Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1},
        System::{
            Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
            SystemInformation::{GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX},
        },
    },
    core::{HSTRING, Interface, PCWSTR},
};

pub(crate) const LOG_DIR: &str = "logs";

/// Últimas líneas del log, para la ventana.
pub static LOG_TAIL: Mutex<std::collections::VecDeque<String>> = Mutex::new(std::collections::VecDeque::new());
const TAIL_LINES: usize = 300;
/// Avisos y errores que la ventana aún no ha mostrado como aviso flotante (se vacía al leerla).
pub static ALERTS: Mutex<Vec<(bool, String)>> = Mutex::new(Vec::new());
const KEEP_LOGS: usize = 10;

/// Consola + archivo. Info va a la consola tal cual; avisos y errores con prefijo.
struct Logger {
    file: Mutex<Option<File>>,
}

impl Log for Logger {
    fn enabled(&self, m: &Metadata) -> bool {
        m.level() <= Level::Info
    }

    fn log(&self, r: &Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let line = match r.level() {
            Level::Error => format!("error: {}", r.args()),
            Level::Warn => format!("aviso: {}", r.args()),
            _ => r.args().to_string(),
        };
        // sin println!: si la consola ya no existe (ventana abierta con doble clic) haría caer el hilo
        let _ = if r.level() <= Level::Warn { writeln!(io::stderr(), "{line}") } else { writeln!(io::stdout(), "{line}") };
        let mut tail = LOG_TAIL.lock().unwrap();
        if tail.len() == TAIL_LINES {
            tail.pop_front();
        }
        tail.push_back(line);
        drop(tail);
        if r.level() <= Level::Warn {
            let mut a = ALERTS.lock().unwrap();
            // sin ventana nadie los lee: no crecer sin límite
            if a.len() < 20 {
                a.push((r.level() == Level::Error, r.args().to_string()));
            }
        }
        if let Some(f) = self.file.lock().unwrap().as_mut() {
            let _ = writeln!(f, "{} {:<5} {}", timestamp(), r.level(), r.args());
        }
    }

    fn flush(&self) {
        if let Some(f) = self.file.lock().unwrap().as_mut() {
            let _ = f.flush();
        }
    }
}

/// Activa el log en `logs/blackorbit-<fecha>.log` y borra los antiguos (se quedan los últimos 10).
/// Si no se puede crear el archivo se sigue solo con la consola.
pub fn init_logging() {
    let file = fs::create_dir_all(LOG_DIR)
        .and_then(|()| {
            File::create(Path::new(LOG_DIR).join(format!(
                "blackorbit-{}.log",
                timestamp().replace([':', ' '], "-")
            )))
        })
        .ok();
    let missing = file.is_none();
    log::set_logger(Box::leak(Box::new(Logger {
        file: Mutex::new(file),
    })))
    .expect("logger ya iniciado");
    log::set_max_level(LevelFilter::Info);
    if missing {
        log::warn!("no se pudo crear el archivo de log en {LOG_DIR}/; solo consola");
    }
    let mut old = log_files();
    if old.len() > KEEP_LOGS {
        old.truncate(old.len() - KEEP_LOGS);
        for p in old {
            let _ = fs::remove_file(p);
        }
    }
}

/// Logs ordenados del más antiguo al más nuevo, por la fecha del nombre: por el nombre entero, los
/// «blackorbit-…» iban antes que los antiguos «multistream-…» y se borraba el de la sesión en curso.
fn log_files() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(LOG_DIR)
        .map(|d| {
            d.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "log"))
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|p| log_date(p).to_owned());
    v
}

fn log_date(p: &Path) -> &str {
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    name.split_once('-').map_or(name, |(_, date)| date)
}

pub(crate) fn timestamp() -> String {
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

/// Minuto del día en hora local (para «hora 22:00-02:00» en las automatizaciones).
pub(crate) fn local_minute() -> u32 {
    let t = unsafe { GetLocalTime() };
    t.wHour as u32 * 60 + t.wMinute as u32
}

/// Ajustes de Windows que pesan al jugar y emitir (NEW-08). `None` = Windows no lo dice (sin el valor en el registro).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WinChecks {
    /// Programación de GPU acelerada por hardware.
    pub hags: Option<bool>,
    pub game_mode: bool,
    /// Optimizaciones para juegos en ventana.
    pub windowed_opt: Option<bool>,
    /// Plan de energía «Economizador» activo.
    pub power_saver_plan: bool,
    pub on_battery: bool,
    /// Ahorro de batería (o de energía) encendido.
    pub battery_saver: bool,
}

const HAGS_KEY: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\GraphicsDrivers\HwSchMode";
const GAME_MODE_KEY: &str = r"HKCU\Software\Microsoft\GameBar\AutoGameModeEnabled";
const WINDOWED_KEY: &str = r"HKCU\Software\Microsoft\DirectX\UserGpuPreferences\DirectXUserGlobalSettings";

impl WinChecks {
    /// `get`: valor del registro por ruta («HKLM\…\valor»; un DWORD en decimal); `plan_saver`: plan Economizador;
    /// `power`: (ACLineStatus, SystemStatusFlag) de GetSystemPowerStatus. Separado para probarlo con valores inyectados.
    /// Los valores no están documentados en Microsoft Learn: son los que escribe Configuración de Windows.
    pub fn from(get: impl Fn(&str) -> Option<String>, plan_saver: bool, power: Option<(u8, u8)>) -> Self {
        let dword = |k: &str| get(k).and_then(|v| v.trim().parse::<u32>().ok());
        Self {
            hags: dword(HAGS_KEY).map(|v| v == 2),
            // sin el valor Windows lo tiene encendido (de serie desde Windows 10 1703)
            game_mode: dword(GAME_MODE_KEY) != Some(0),
            windowed_opt: get(WINDOWED_KEY).and_then(|v| v.split(';').find_map(|kv| kv.trim().strip_prefix("SwapEffectUpgradeEnable=").map(|x| x == "1"))),
            power_saver_plan: plan_saver,
            on_battery: power.is_some_and(|p| p.0 == 0),
            battery_saver: power.is_some_and(|p| p.1 == 1),
        }
    }

    /// Una línea por ajuste con su estado y, si conviene cambiarlo, la recomendación.
    pub fn lines(&self) -> Vec<(String, Option<String>)> {
        let yn = |v: Option<bool>| v.map_or("no se sabe", |v| if v { "activada" } else { "desactivada" });
        let mut out = vec![
            (
                format!("Programación de GPU acelerada por hardware: {}", yn(self.hags)),
                (self.hags == Some(false)).then(|| "Actívala en Configuración › Pantalla › Gráficos › Cambiar la configuración de gráficos predeterminada (y reinicia): la app y el juego se reparten mejor la GPU.".into()),
            ),
            (
                format!("Modo de juego: {}", if self.game_mode { "activado" } else { "desactivado" }),
                (!self.game_mode).then(|| "Actívalo en Configuración › Juegos › Modo de juego: Windows da prioridad al juego y no instala actualizaciones mientras juegas.".into()),
            ),
            (
                format!("Optimizaciones para juegos en ventana: {}", yn(self.windowed_opt)),
                (self.windowed_opt != Some(true)).then(|| "Actívalas en Configuración › Pantalla › Gráficos: los juegos en ventana o sin bordes van con menos retraso y tirones.".into()),
            ),
        ];
        let power = if self.on_battery { "con batería" } else { "enchufado" };
        let saver = self.power_saver_plan || self.battery_saver;
        out.push((
            format!("Energía: {power}{}{}", if self.power_saver_plan { ", plan Economizador" } else { "" }, if self.battery_saver { ", ahorro de batería activado" } else { "" }),
            (self.on_battery || saver).then(|| "Enchufa el portátil y pon el plan Equilibrado o Alto rendimiento (y quita el ahorro de batería): con batería la gráfica y el procesador van más lentos.".into()),
        ));
        out
    }
}

/// Lee los ajustes de este equipo.
pub fn windows_checks() -> WinChecks {
    use windows::Win32::System::Power::{GetSystemPowerStatus, PowerGetActiveScheme, SYSTEM_POWER_STATUS};
    // GUID_MAX_POWER_SAVINGS (plan Economizador, «Power Setting GUIDs» en Microsoft Learn)
    const GUID_MAX_POWER_SAVINGS: windows::core::GUID = windows::core::GUID::from_u128(0xa1841308_3541_4fab_bc81_f71556f20b4a);
    let mut guid = std::ptr::null_mut();
    let plan_saver = unsafe { PowerGetActiveScheme(None, &mut guid) }.is_ok() && !guid.is_null() && {
        let saver = unsafe { *guid } == GUID_MAX_POWER_SAVINGS;
        unsafe { windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(guid.cast()))) };
        saver
    };
    let mut ps = SYSTEM_POWER_STATUS::default();
    let power = unsafe { GetSystemPowerStatus(&mut ps) }.is_ok().then_some((ps.ACLineStatus, ps.SystemStatusFlag));
    WinChecks::from(reg_read, plan_saver, power)
}

/// Escribe `diagnostico-<fecha>.txt` con sistema, GPU, codificadores, audio, configuración y el último log.
/// Las claves de .env.local se enmascaran; el resto de archivos no contiene claves.
/// Lo que el asistente y el informe necesitan saber del equipo (AUT-01, AUT-02).
#[derive(Clone, Debug)]
pub struct Hardware {
    pub cpu: String,
    pub threads: usize,
    pub ram_gb: f64,
    pub ram_load: u32,
    /// Nombre, VRAM en GB e id del fabricante (0x10DE NVIDIA, 0x1002 AMD, 0x8086 Intel); sin el adaptador por software.
    pub gpus: Vec<(String, f64, u32)>,
    /// Codificadores H.264 por hardware.
    pub encoders: Result<Vec<String>, String>,
}

const GIB: f64 = (1u64 << 30) as f64;

/// Lee CPU, RAM, gráficas y codificadores (unas decenas de ms).
pub fn hardware() -> Hardware {
    let cpu = reg_str(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").unwrap_or_default().trim().to_string();
    let threads = std::thread::available_parallelism().map_or(0, |n| n.get());
    let mut mem = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    let (ram_gb, ram_load) = if unsafe { GlobalMemoryStatusEx(&mut mem) }.is_ok() { (mem.ullTotalPhys as f64 / GIB, mem.dwMemoryLoad) } else { (0.0, 0) };
    let mut gpus = Vec::new();
    if let Ok(f) = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
        for i in 0.. {
            let Ok(a) = (unsafe { f.EnumAdapters1(i) }) else { break };
            if let Ok(d) = unsafe { a.GetDesc1() }
                && d.VendorId != 0x1414
            {
                // 0x1414: «Microsoft Basic Render Driver», no es una gráfica de verdad; y Windows puede listar la misma dos veces
                let g = (String::from_utf16_lossy(&d.Description).trim_end_matches('\0').to_owned(), d.DedicatedVideoMemory as f64 / GIB, d.VendorId);
                if !gpus.contains(&g) {
                    gpus.push(g);
                }
            }
        }
    }
    Hardware { cpu, threads, ram_gb, ram_load, gpus, encoders: encode::hardware_h264_encoders().map_err(|e| e.to_string()) }
}

pub fn write_report(config_file: &str) -> io::Result<PathBuf> {
    let mut r = String::new();
    let _ = writeln!(
        r,
        "# Diagnóstico de Black Orbit Live {} — {}\n",
        env!("CARGO_PKG_VERSION"),
        timestamp()
    );

    let _ = writeln!(r, "## Sistema");
    let cur = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let build = reg_str(cur, "CurrentBuild").unwrap_or_default();
    let mut product = reg_str(cur, "ProductName").unwrap_or_default();
    if build.parse::<u32>().is_ok_and(|b| b >= 22000) {
        product = product.replace("Windows 10", "Windows 11"); // el registro sigue diciendo 10 en Windows 11
    }
    let _ = writeln!(
        r,
        "Windows: {product} {} (compilación {build})",
        reg_str(cur, "DisplayVersion").unwrap_or_default()
    );
    let hw = hardware();
    let _ = writeln!(r, "CPU: {} ({} hilos)", hw.cpu, hw.threads);
    if hw.ram_gb > 0.0 {
        let _ = writeln!(r, "RAM: {:.1} GB, {} % en uso", hw.ram_gb, hw.ram_load);
    }
    let _ = writeln!(r, "\n## Gráficas");
    for (name, vram, vendor) in &hw.gpus {
        let _ = writeln!(r, "- {name} (VRAM {vram:.1} GB, fabricante 0x{vendor:04X})");
    }
    if hw.gpus.is_empty() {
        let _ = writeln!(r, "no se pudieron enumerar");
    }
    let _ = writeln!(r, "\n## Codificadores H.264 por hardware");
    match &hw.encoders {
        Ok(v) if v.is_empty() => {
            let _ = writeln!(r, "ninguno (se usará el de software de Windows: mucha más CPU)");
        }
        Ok(v) => v.iter().for_each(|n| {
            let _ = writeln!(r, "- {n}");
        }),
        Err(e) => {
            let _ = writeln!(r, "error: {e}");
        }
    }

    let _ = writeln!(r, "\n## Windows (NEW-08)");
    for (line, tip) in windows_checks().lines() {
        let _ = writeln!(r, "- {line}{}", tip.map_or(String::new(), |t| format!("\n  → {t}")));
    }

    let _ = writeln!(r, "\n## Audio (dispositivos predeterminados)");
    for (label, dev) in [
        ("Escritorio", audio::Device::DesktopOutput),
        ("Micrófono", audio::Device::Microphone(None)),
    ] {
        let name = audio::Source::start(dev)
            .map_or_else(|e| format!("no disponible ({e})"), |s| s.name.clone());
        let _ = writeln!(r, "{label}: {name}");
    }
    match audio::apps_playing_audio() {
        Ok(v) => {
            let _ = writeln!(r, "Apps con audio: {}", if v.is_empty() { "ninguna".into() } else { v.join(", ") });
        }
        Err(e) => {
            let _ = writeln!(r, "Apps con audio: error ({e})");
        }
    }

    let _ = writeln!(r, "\n## Cámaras");
    match capture::list_cameras() {
        Ok(v) if v.is_empty() => {
            let _ = writeln!(r, "ninguna");
        }
        Ok(v) => v.iter().for_each(|n| {
            let _ = writeln!(r, "- {n}");
        }),
        Err(e) => {
            let _ = writeln!(r, "error: {e}");
        }
    }

    let _ = writeln!(r, "\n## Configuración ({config_file})");
    let _ = writeln!(
        r,
        "{}",
        fs::read_to_string(config_file).map_or_else(|_| "(no existe: valores por defecto)".into(), |t| masked_web_urls(&t))
    );

    let _ = writeln!(r, "\n## .env.local (claves enmascaradas)");
    match fs::read_to_string(".env.local") {
        Ok(text) => r.push_str(&masked_env(&text)),
        Err(_) => r.push_str("(no existe)\n"),
    }

    // el log actual es el de este mismo comando: interesa el anterior
    let logs = log_files();
    let _ = writeln!(r, "\n## Último log");
    match logs.len().checked_sub(2).and_then(|i| logs.get(i)) {
        Some(p) => {
            let text = fs::read_to_string(p).unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            let _ = writeln!(
                r,
                "{} (últimas {} líneas)",
                p.display(),
                lines.len().min(300)
            );
            for l in &lines[lines.len().saturating_sub(300)..] {
                let _ = writeln!(r, "{l}");
            }
        }
        None => r.push_str("(ninguno)\n"),
    }

    let path = PathBuf::from(format!(
        "diagnostico-{}.txt",
        timestamp().replace([':', ' '], "-")
    ));
    fs::write(&path, r)?;
    Ok(path)
}

/// `NOMBRE=valor` → `NOMBRE=<valor enmascarado>`; comentarios fuera.
/// Las direcciones de los overlays web llevan un token: en el informe solo el servidor.
fn masked_web_urls(config: &str) -> String {
    config
        .lines()
        .map(|l| match l.split_once("\"url\": \"") {
            Some((pre, rest)) if rest.starts_with("http") || rest.starts_with("file:") => {
                let (url, post) = rest.split_once('"').unwrap_or((rest, ""));
                format!("{pre}\"url\": \"{}\"{post}\n", msa_core::mask_url(url))
            }
            _ => format!("{l}\n"),
        })
        .collect()
}

fn masked_env(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| match l.split_once('=') {
            Some((k, v)) => format!("{}={}\n", k.trim(), crate::mask_key(v.trim())),
            None => "(línea sin '=')\n".into(),
        })
        .collect()
}

fn reg_str(key: &str, value: &str) -> Option<String> {
    let mut buf = [0u16; 256];
    let mut len = (buf.len() * 2) as u32;
    let (k, v) = (HSTRING::from(key), HSTRING::from(value));
    let ok = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(k.as_ptr()),
            PCWSTR(v.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        )
    };
    ok.is_ok()
        .then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]))
}

/// Un valor del registro por ruta completa: «HKLM\\…\\valor» o «HKCU\\…\\valor». Los DWORD salen en decimal.
fn reg_read(path: &str) -> Option<String> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_DWORD, REG_VALUE_TYPE, RRF_RT_REG_DWORD};
    let (hive, rest) = path.split_once('\\')?;
    let hive = match hive {
        "HKLM" => HKEY_LOCAL_MACHINE,
        "HKCU" => HKEY_CURRENT_USER,
        _ => return None,
    };
    let (key, value) = rest.rsplit_once('\\')?;
    let mut buf = [0u16; 512];
    let mut len = (buf.len() * 2) as u32;
    let mut kind = REG_VALUE_TYPE::default();
    let (k, v) = (HSTRING::from(key), HSTRING::from(value));
    unsafe { RegGetValueW(hive, PCWSTR(k.as_ptr()), PCWSTR(v.as_ptr()), RRF_RT_REG_SZ | RRF_RT_REG_DWORD, Some(&mut kind), Some(buf.as_mut_ptr().cast()), Some(&mut len)) }.ok().ok()?;
    Some(if kind == REG_DWORD { (buf[0] as u32 | (buf[1] as u32) << 16).to_string() } else { String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_logs_sort_after_the_old_multistream_ones() {
        let mut v: Vec<PathBuf> = ["blackorbit-2026-12-18-13-00-00.log", "multistream-2026-12-11-10-00-00.log", "blackorbit-2026-12-17-09-00-00.log"].map(PathBuf::from).into();
        v.sort_by_key(|p| log_date(p).to_owned());
        assert_eq!(v[0], PathBuf::from("multistream-2026-12-11-10-00-00.log"));
        assert_eq!(v[2], PathBuf::from("blackorbit-2026-12-18-13-00-00.log"), "el de ahora es el más nuevo y no se borra");
    }

    #[test]
    fn web_urls_are_masked_in_config() {
        let out = masked_web_urls("{\n  \"url\": \"https://streamelements.com/overlay/SECRETO\",\n  \"url\": \"env:TWITCH_URL\"\n}");
        assert!(!out.contains("SECRETO") && out.contains("https://streamelements.com/…") && out.contains("env:TWITCH_URL"), "{out}");
    }

    #[test]
    fn reads_windows_settings_from_injected_values() {
        let reg = |pairs: &'static [(&'static str, &'static str)]| move |k: &str| pairs.iter().find(|p| p.0 == k).map(|p| p.1.to_string());
        let good = WinChecks::from(reg(&[(HAGS_KEY, "2"), (GAME_MODE_KEY, "1"), (WINDOWED_KEY, "VRROptimizeEnable=0;SwapEffectUpgradeEnable=1;")]), false, Some((1, 0)));
        assert_eq!(good, WinChecks { hags: Some(true), game_mode: true, windowed_opt: Some(true), ..Default::default() });
        assert!(good.lines().iter().all(|l| l.1.is_none()), "{:?}", good.lines());
        let bad = WinChecks::from(reg(&[(HAGS_KEY, "1"), (GAME_MODE_KEY, "0"), (WINDOWED_KEY, "SwapEffectUpgradeEnable=0;")]), true, Some((0, 1)));
        assert_eq!(bad, WinChecks { hags: Some(false), game_mode: false, windowed_opt: Some(false), power_saver_plan: true, on_battery: true, battery_saver: true });
        assert_eq!(bad.lines().iter().filter(|l| l.1.is_some()).count(), 4);
        // sin valores: el Modo de juego viene encendido de serie; lo demás no se sabe
        let none = WinChecks::from(|_: &str| None, false, None);
        assert_eq!((none.hags, none.game_mode, none.windowed_opt), (None, true, None));
    }

    #[test]
    fn env_keys_are_masked() {
        let out = masked_env(
            "# twitch\nTWITCH_URL=rtmp://live.twitch.tv/app/live_123456789_secreto\n\nraro\n",
        );
        assert_eq!(
            out,
            "TWITCH_URL=rtmp://live.twitch.tv/app/live…\n(línea sin '=')\n"
        );
        assert!(!out.contains("secreto"));
    }
}

/// `blackorbit revisar <archivo>`: abre una grabación con los decodificadores de Windows y cuenta por pista
/// las muestras y su primer y último instante. Sirve para comprobar que el archivo es válido sin otras herramientas.
/// Con `sync`, además mide el desfase imagen-sonido: busca destellos (subidas de brillo) y pitidos (subidas
/// de volumen en la primera pista de audio) y empareja cada destello con el pitido más cercano.
/// `timeline`: además, el pico de cada pista de audio segundo a segundo (para ver cuándo suena algo).
pub fn probe(path: &str, sync: bool, timeline: bool) -> windows::core::Result<Vec<String>> {
    use windows::Win32::Media::MediaFoundation::*;
    let mut lines = Vec::new();
    unsafe {
        let r = MFCreateSourceReaderFromURL(&HSTRING::from(path), None)?;
        let mut stats = Vec::new(); // (tipo, muestras, primero, último) en ms
        while let Ok(t) = r.GetNativeMediaType(stats.len() as u32, 0) {
            let major = t.GetGUID(&MF_MT_MAJOR_TYPE)?;
            let kind = if major == MFMediaType_Video { "vídeo" } else if major == MFMediaType_Audio { "audio" } else { "otra" };
            if sync && major == MFMediaType_Video {
                // decodificado a NV12: el plano Y es el brillo
                let nv12 = MFCreateMediaType()?;
                nv12.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                nv12.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
                r.SetCurrentMediaType(stats.len() as u32, None, &nv12)?;
            }
            if major == MFMediaType_Audio {
                // decodificado a float para medir el pico de cada pista
                let pcm = MFCreateMediaType()?;
                pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
                r.SetCurrentMediaType(stats.len() as u32, None, &pcm)?;
            }
            stats.push((kind, 0u64, None::<i64>, 0i64));
        }
        let mut peaks = vec![0f32; stats.len()];
        let mut per_sec: Vec<Vec<f32>> = vec![Vec::new(); stats.len()];
        let first_audio = stats.iter().position(|s| s.0 == "audio");
        // (ms, brillo medio) por fotograma; la primera pista de audio en mono y el instante de su primera muestra
        let (mut light, mut mono, mut mono_start) = (Vec::new(), Vec::new(), None);
        r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, true)?;
        let mut ended = vec![false; stats.len()];
        // shortcut: sin límite de tiempo; una grabación de horas tarda en leerse entera (solo para comprobar)
        while !ended.iter().all(|e| *e) {
            let (mut idx, mut flags, mut ts) = (0u32, 0u32, 0i64);
            let mut sample = None;
            r.ReadSample(MF_SOURCE_READER_ANY_STREAM.0 as u32, 0, Some(&mut idx), Some(&mut flags), Some(&mut ts), Some(&mut sample))?;
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                break;
            }
            if sample.is_some()
                && let Some(s) = stats.get_mut(idx as usize)
            {
                let ms = ts / 10_000;
                (s.1, s.2, s.3) = (s.1 + 1, Some(s.2.unwrap_or(ms)), s.3.max(ms));
                if s.0 == "audio"
                    && let Some(smp) = &sample
                {
                    let buf = smp.ConvertToContiguousBuffer()?;
                    let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
                    buf.Lock(&mut p, None, Some(&mut len))?;
                    let v = std::slice::from_raw_parts(p as *const f32, len as usize / 4);
                    let p = v.iter().fold(0f32, |m, x| m.max(x.abs()));
                    peaks[idx as usize] = peaks[idx as usize].max(p);
                    let (secs, sec) = (&mut per_sec[idx as usize], (ts / 10_000_000) as usize);
                    if secs.len() <= sec {
                        secs.resize(sec + 1, 0.0);
                    }
                    secs[sec] = secs[sec].max(p);
                    if sync && Some(idx as usize) == first_audio {
                        mono_start.get_or_insert(ts as f64 / 10_000.0);
                        mono.extend(v.chunks(2).map(|c| (c[0] + c.get(1).unwrap_or(&c[0])) / 2.0));
                    }
                    buf.Unlock()?;
                }
                if sync
                    && s.0 == "vídeo"
                    && let Some(smp) = &sample
                {
                    let t = r.GetCurrentMediaType(idx)?;
                    let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
                    let (w, h) = ((size >> 32) as usize, (size & 0xFFFF_FFFF) as usize);
                    let buf: IMF2DBuffer = smp.GetBufferByIndex(0)?.cast()?;
                    let (mut p, mut pitch) = (std::ptr::null_mut(), 0i32);
                    buf.Lock2D(&mut p, &mut pitch)?;
                    // uno de cada 8x8 píxeles basta
                    let (mut sum, mut n) = (0u64, 0u64);
                    for y in (0..h).step_by(8) {
                        let row = std::slice::from_raw_parts(p.offset(y as isize * pitch as isize), w);
                        for &px in row.iter().step_by(8) {
                            (sum, n) = (sum + px as u64, n + 1);
                        }
                    }
                    buf.Unlock2D()?;
                    light.push((ts as f64 / 10_000.0, sum as f32 / n.max(1) as f32));
                }
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0
                && let Some(e) = ended.get_mut(idx as usize)
            {
                *e = true;
            }
        }
        for (i, (kind, n, first, last)) in stats.iter().enumerate() {
            let peak = if *kind == "audio" { format!(", pico {:.1} dBFS", 20.0 * peaks[i].max(1e-6).log10()) } else { String::new() };
            lines.push(format!("pista {} ({kind}): {n} muestras, de {:.2} s a {:.2} s{peak}", i + 1, first.unwrap_or(0) as f64 / 1000.0, *last as f64 / 1000.0));
            if timeline && *kind == "audio" {
                let db: Vec<String> = per_sec[i].iter().map(|p| format!("{:.0}", 20.0 * p.max(1e-6).log10())).collect();
                lines.push(format!("  pico por segundo (dBFS): {}", db.join(" ")));
            }
        }
        if sync {
            let loud = tone_envelope(&mono, mono_start.unwrap_or(0.0));
            let offs = sync_offsets(&light, &loud);
            let ms = |v: Vec<f64>| v.iter().map(|t| format!("{:.2}", t / 1000.0)).collect::<Vec<_>>().join(" ");
            lines.push(format!("pitidos (s): {}", ms(rising_edges(&loud))));
            if offs.is_empty() {
                lines.push("sincronía: no hay pares destello-pitido (¿se ve y se oye la página de prueba?)".into());
            } else {
                let mut sorted = offs.clone();
                sorted.sort_by(f64::total_cmp);
                let list: Vec<String> = offs.iter().map(|o| format!("{o:+.0}")).collect();
                lines.push(format!(
                    "sincronía: {} pares, el sonido va {:+.0} ms respecto a la imagen (mediana; + = sonido tarde) | de {:+.0} a {:+.0} ms | {}",
                    offs.len(),
                    sorted[sorted.len() / 2],
                    sorted[0],
                    sorted[sorted.len() - 1],
                    list.join(" ")
                ));
            }
        }
    }
    Ok(lines)
}

/// Energía del tono de 1 kHz del pitido (Goertzel sobre 5 ms) en cada milisegundo, audio mono a 48 kHz.
/// Por tono y no por volumen: la música o el juego que suene a la vez no tapan el pitido.
fn tone_envelope(mono: &[f32], start_ms: f64) -> Vec<(f64, f32)> {
    const WIN: usize = 240;
    let coeff = 2.0 * (2.0 * std::f32::consts::PI * 1000.0 / 48_000.0).cos();
    (WIN..mono.len())
        .step_by(48)
        .map(|end| {
            let (mut s1, mut s2) = (0f32, 0f32);
            for &x in &mono[end - WIN..end] {
                (s1, s2) = (x + coeff * s1 - s2, s1);
            }
            // el instante es el final de la ventana: el tono ya llena la ventana entera unos ms después de empezar
            (start_ms + (end - WIN / 2) as f64 / 48.0, (s1 * s1 + s2 * s2 - coeff * s1 * s2).sqrt())
        })
        .collect()
}

/// Instantes (ms) en que la serie cruza hacia arriba la mitad entre su mínimo y su máximo, con al menos
/// 500 ms entre uno y otro.
fn rising_edges(series: &[(f64, f32)]) -> Vec<f64> {
    let (lo, hi) = series.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &(_, v)| (lo.min(v), hi.max(v)));
    let thr = (lo + hi) / 2.0;
    let mut edges: Vec<f64> = Vec::new();
    for w in series.windows(2) {
        if w[0].1 < thr && w[1].1 >= thr && edges.last().is_none_or(|&e| w[1].0 - e > 500.0) {
            edges.push(w[1].0);
        }
    }
    edges
}

/// Para cada pitido, el mayor salto de brillo entre fotogramas a menos de 500 ms (el destello): sonido - imagen
/// en ms. Por pitido y no por umbral global: otros cambios de pantalla no confunden la búsqueda.
fn sync_offsets(light: &[(f64, f32)], loud: &[(f64, f32)]) -> Vec<f64> {
    rising_edges(loud)
        .iter()
        .filter_map(|b| {
            light
                .windows(2)
                .filter(|w| (w[1].0 - b).abs() < 500.0)
                .max_by(|x, y| (x[1].1 - x[0].1).total_cmp(&(y[1].1 - y[0].1)))
                .filter(|w| w[1].1 - w[0].1 > 2.0) // el destello tiene que notarse en el brillo medio
                .map(|w| b - w[1].0)
        })
        .collect()
}

#[cfg(test)]
mod sync_tests {
    use super::*;

    #[test]
    fn pairs_flashes_with_beeps() {
        // destellos cada 2 s en el fotograma 0, 120, 240 (60 FPS); pitidos 30 ms después
        let light: Vec<(f64, f32)> = (0..360).map(|f| (f as f64 * 1000.0 / 60.0, if f % 120 < 6 && f >= 60 { 230.0 } else { 16.0 })).collect();
        // pitido de 1 kHz encima de un ruido fuerte (como música sonando a la vez)
        let mut seed = 1u32;
        let mono: Vec<f32> = (0..6000 * 48)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 8) as f32 / (1 << 24) as f32 - 0.5;
                let ms = i / 48;
                let beep = if (ms + 2000 - 30) % 2000 < 100 && ms >= 1030 { 0.3 * (i as f32 * 2.0 * std::f32::consts::PI / 48.0).sin() } else { 0.0 };
                0.8 * noise + beep
            })
            .collect();
        let offs = sync_offsets(&light, &tone_envelope(&mono, 0.0));
        assert_eq!(offs.len(), 2);
        assert!(offs.iter().all(|o| (o - 30.0).abs() < 3.0), "{offs:?}");
    }
}

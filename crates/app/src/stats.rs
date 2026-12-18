//! Estadísticas del sistema para `estado` (STA-*): uso de la GPU de todo el equipo (el juego incluido),
//! temperatura si Windows la da, espacio libre en disco, historial cada 5 s (STA-20, STA-21), ritmo de los
//! fotogramas del juego (GAM-10) y recorte ante sobrecarga (GAM-14). Los contadores de la GPU son los del
//! Administrador de tareas: valen para NVIDIA, AMD e Intel.

use std::{
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use log::warn;
use windows::{
    Win32::{
        Storage::FileSystem::GetDiskFreeSpaceExW,
        System::Performance::{
            PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCollectQueryData,
            PdhGetFormattedCounterArrayW, PdhOpenQueryW,
        },
    },
    core::{HSTRING, PCWSTR},
};

/// Uso de la GPU en %: (3D, codificador de vídeo). El motor con más carga de cada tipo, como el Administrador
/// de tareas.
#[derive(Clone, Copy, Default)]
pub struct Gpu {
    pub render: f32,
    pub encode: f32,
    /// Zona térmica ACPI más caliente en °C (STA-18): el contador público de Windows, sin drivers propios.
    /// Muchos equipos de sobremesa no la tienen o dan un valor fijo; las de la CPU y la GPU de verdad solo las
    /// leen los drivers del fabricante.
    pub temp_c: Option<f32>,
}

/// Lee los contadores cada segundo en su propio hilo (con cientos de instancias tarda unos ms: fuera del reloj).
pub fn spawn_gpu_monitor() -> Arc<Mutex<Option<Gpu>>> {
    let out = Arc::new(Mutex::new(None));
    let o = out.clone();
    thread::spawn(move || {
        if let Err(e) = unsafe { gpu_loop(&o) } {
            warn!("sin datos de uso de la GPU: {e}");
        }
    });
    out
}

unsafe fn gpu_loop(out: &Mutex<Option<Gpu>>) -> Result<(), String> {
    unsafe {
        let mut q = Default::default();
        let st = PdhOpenQueryW(PCWSTR::null(), 0, &mut q);
        if st != 0 {
            return Err(format!("PdhOpenQuery {st:#x}"));
        }
        let mut c = Default::default();
        let st = PdhAddEnglishCounterW(q, &HSTRING::from(r"\GPU Engine(*)\Utilization Percentage"), 0, &mut c);
        if st != 0 {
            return Err(format!("contador de GPU no disponible ({st:#x})"));
        }
        // shortcut: solo la zona térmica ACPI; sin ella, «no disponible» (no hay otra API pública sin drivers)
        let mut t = Default::default();
        let temp = PdhAddEnglishCounterW(q, &HSTRING::from(r"\Thermal Zone Information(*)\Temperature"), 0, &mut t) == 0;
        PdhCollectQueryData(q);
        loop {
            thread::sleep(Duration::from_secs(1));
            if PdhCollectQueryData(q) != 0 {
                continue;
            }
            let (mut size, mut count) = (0u32, 0u32);
            if PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, None) != PDH_MORE_DATA {
                continue;
            }
            // u64 para que el búfer quede alineado como piden los elementos
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) != 0 {
                continue;
            }
            // instancias: pid_<n>_luid_<…>_phys_<n>_eng_<n>_engtype_<tipo>; se suma por motor y se toma el mayor
            let mut engines: std::collections::HashMap<String, (bool, f64)> = Default::default();
            for it in std::slice::from_raw_parts(items, count as usize) {
                let name = it.szName.to_string().unwrap_or_default();
                let Some((_, rest)) = name.split_once("_luid_") else { continue };
                let engine = rest.split("_engtype_").next().unwrap_or("").to_string();
                let is_encode = name.ends_with("engtype_VideoEncode");
                if !(is_encode || name.ends_with("engtype_3D")) {
                    continue;
                }
                let e = engines.entry(engine).or_insert((is_encode, 0.0));
                e.1 += it.FmtValue.Anonymous.doubleValue;
            }
            let max = |enc: bool| engines.values().filter(|(e, _)| *e == enc).map(|(_, v)| *v).fold(0.0, f64::max).min(100.0) as f32;
            let temp_c = if temp { counter_values(t).into_iter().map(|(_, k)| k).filter(|k| *k > 200.0).fold(None, |m: Option<f64>, k| Some(m.map_or(k, |m| m.max(k)))).map(|k| (k - 273.15) as f32) } else { None };
            *out.lock().unwrap() = Some(Gpu { render: max(false), encode: max(true), temp_c });
        }
    }
}

/// Todas las instancias de un contador ya recogido: (nombre, valor).
unsafe fn counter_values(c: windows::Win32::System::Performance::PDH_HCOUNTER) -> Vec<(String, f64)> {
    unsafe {
        let (mut size, mut count) = (0u32, 0u32);
        if PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, None) != PDH_MORE_DATA {
            return Vec::new();
        }
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        if PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) != 0 {
            return Vec::new();
        }
        std::slice::from_raw_parts(items, count as usize).iter().map(|it| (it.szName.to_string().unwrap_or_default(), it.FmtValue.Anonymous.doubleValue)).collect()
    }
}

/// Una muestra cada 5 s del motor (STA-20).
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Sample {
    /// Hora local «HH:MM:SS».
    pub time: String,
    pub fps: f64,
    /// Fotogramas tarde y peor tick en esos 5 s.
    pub late: u32,
    pub worst_ms: f64,
    /// CPU de la app (% de un núcleo) y de todo el equipo (%).
    pub cpu_app: f64,
    pub cpu_sys: f64,
    pub gpu_3d: Option<f32>,
    pub gpu_enc: Option<f32>,
    pub vram_mb: Option<f64>,
    pub ram_mb: f64,
    /// Por destino en marcha: id, kbps y descartados (desde que arrancó la app).
    pub dests: Vec<(String, f64, u64)>,
}

/// Un dato de la muestra (puede no haberlo).
pub type Metric = Box<dyn Fn(&Sample) -> Option<f64>>;

/// Una hora de muestras.
pub const HISTORY_LEN: usize = 720;
pub static HISTORY: Mutex<std::collections::VecDeque<Sample>> = Mutex::new(std::collections::VecDeque::new());
pub const CSV_HEADER: &str = "hora,fps,tardios,peor_tick_ms,cpu_app_pct,cpu_equipo_pct,gpu_3d_pct,gpu_codificador_pct,vram_mb,ram_mb,destinos";

pub fn csv_line(s: &Sample) -> String {
    let opt = |v: Option<f64>| v.map_or(String::new(), |v| format!("{v:.1}"));
    let dests: Vec<String> = s.dests.iter().map(|(id, kbps, drop)| format!("{id}:{kbps:.0}:{drop}")).collect();
    format!(
        "{},{:.1},{},{:.1},{:.1},{:.1},{},{},{},{:.0},{}",
        s.time,
        s.fps,
        s.late,
        s.worst_ms,
        s.cpu_app,
        s.cpu_sys,
        opt(s.gpu_3d.map(f64::from)),
        opt(s.gpu_enc.map(f64::from)),
        opt(s.vram_mb),
        s.ram_mb,
        dests.join(" ")
    )
}

/// Guarda la muestra en memoria y la añade a `logs/estadisticas-<fecha>.csv` en otro hilo (el reloj no espera al disco).
pub fn record(s: Sample) {
    static WRITER: std::sync::OnceLock<std::sync::mpsc::Sender<String>> = std::sync::OnceLock::new();
    let tx = WRITER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        thread::spawn(move || {
            for line in rx {
                let path = std::path::Path::new(crate::diag::LOG_DIR).join(format!("estadisticas-{}.csv", &crate::diag::timestamp()[..10]));
                let new = !path.exists();
                let r = std::fs::OpenOptions::new().create(true).append(true).open(&path).and_then(|mut f| {
                    use std::io::Write;
                    if new {
                        writeln!(f, "{CSV_HEADER}")?;
                    }
                    writeln!(f, "{line}")
                });
                if let Err(e) = r {
                    warn!("no se pudo escribir {}: {e}", path.display());
                }
            }
        });
        tx
    });
    let _ = tx.send(csv_line(&s));
    let mut h = HISTORY.lock().unwrap();
    if h.len() >= HISTORY_LEN {
        h.pop_front();
    }
    h.push_back(s);
}

/// Resumen del informe (STA-21): medias y picos.
pub fn summary(samples: &[Sample]) -> String {
    use std::fmt::Write as _;
    let mut r = String::new();
    if samples.is_empty() {
        return "Sin muestras todavía (se toma una cada 5 s).\n".into();
    }
    let n = samples.len() as f64;
    let stat = |f: &dyn Fn(&Sample) -> Option<f64>| {
        let v: Vec<f64> = samples.iter().filter_map(f).collect();
        (!v.is_empty()).then(|| (v.iter().sum::<f64>() / v.len() as f64, v.iter().copied().fold(f64::MIN, f64::max), v.iter().copied().fold(f64::MAX, f64::min)))
    };
    let _ = writeln!(r, "Informe de Black Orbit Live: {} a {} ({} muestras de 5 s, {:.0} min)", samples[0].time, samples[samples.len() - 1].time, samples.len(), n * 5.0 / 60.0);
    if let Some((avg, _, min)) = stat(&|s| Some(s.fps)) {
        let _ = writeln!(r, "FPS del motor: media {avg:.1}, mínimo {min:.1}");
    }
    let _ = writeln!(r, "Fotogramas tarde: {} en total | peor tick: {:.1} ms", samples.iter().map(|s| s.late).sum::<u32>(), samples.iter().map(|s| s.worst_ms).fold(0.0, f64::max));
    let rows: [(&str, Metric, &str); 6] = [
        ("CPU de la app (% de un núcleo)", Box::new(|s| Some(s.cpu_app)), "%"),
        ("CPU del equipo", Box::new(|s| Some(s.cpu_sys)), "%"),
        ("GPU 3D (equipo)", Box::new(|s| s.gpu_3d.map(f64::from)), "%"),
        ("Codificador de la GPU", Box::new(|s| s.gpu_enc.map(f64::from)), "%"),
        ("VRAM de la app", Box::new(|s| s.vram_mb), " MB"),
        ("RAM de la app", Box::new(|s| Some(s.ram_mb)), " MB"),
    ];
    for (name, f, unit) in rows {
        if let Some((avg, max, _)) = stat(&*f) {
            let _ = writeln!(r, "{name}: media {avg:.1}{unit}, pico {max:.1}{unit}");
        }
    }
    let mut ids: Vec<&str> = samples.iter().flat_map(|s| s.dests.iter().map(|d| d.0.as_str())).collect();
    ids.sort();
    ids.dedup();
    for id in ids {
        let v: Vec<&(String, f64, u64)> = samples.iter().filter_map(|s| s.dests.iter().find(|d| d.0 == id)).collect();
        let (avg, min) = (v.iter().map(|d| d.1).sum::<f64>() / v.len() as f64, v.iter().map(|d| d.1).fold(f64::MAX, f64::min));
        let dropped = v.last().map_or(0, |d| d.2) - v.first().map_or(0, |d| d.2);
        let _ = writeln!(r, "{id}: {avg:.0} kbps de media (mínimo {min:.0}), {dropped} fotogramas descartados");
    }
    r
}

/// «Exportar informe»: `logs/informe-<fecha>.csv` con todas las muestras en memoria y `.txt` con el resumen.
/// Devuelve la ruta del resumen.
pub fn export_report() -> std::io::Result<std::path::PathBuf> {
    let samples: Vec<Sample> = HISTORY.lock().unwrap().iter().cloned().collect();
    let base = std::path::Path::new(crate::diag::LOG_DIR).join(format!("informe-{}", crate::diag::timestamp().replace([':', ' '], "-")));
    std::fs::create_dir_all(crate::diag::LOG_DIR)?;
    let csv: String = std::iter::once(CSV_HEADER.to_string()).chain(samples.iter().map(csv_line)).map(|l| l + "\n").collect();
    std::fs::write(base.with_extension("csv"), csv)?;
    std::fs::write(base.with_extension("txt"), summary(&samples))?;
    Ok(base.with_extension("txt"))
}

/// Ritmo de los fotogramas del juego (GAM-10), de los intervalos entre llegadas a la captura.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pacing {
    pub fps: f64,
    /// Media de FPS del 1 % de fotogramas más lentos.
    pub low1: f64,
    /// Desviación típica de los intervalos, en ms.
    pub jitter_ms: f64,
}

impl Pacing {
    /// Tirones a la vista: la variación pasa de un cuarto del intervalo, o el 1 % low baja de la mitad.
    /// Por debajo de 20 FPS no se juzga: la captura solo entrega cuando la imagen cambia (un menú quieto).
    pub fn irregular(&self) -> bool {
        self.fps >= 20.0 && (self.jitter_ms > 250.0 / self.fps || self.low1 < self.fps / 2.0)
    }
}

/// `None` con menos de 10 intervalos.
pub fn pacing(intervals_ms: &[f64]) -> Option<Pacing> {
    if intervals_ms.len() < 10 {
        return None;
    }
    let n = intervals_ms.len() as f64;
    let mean = intervals_ms.iter().sum::<f64>() / n;
    let jitter_ms = (intervals_ms.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n).sqrt();
    let mut worst = intervals_ms.to_vec();
    worst.sort_by(|a, b| b.total_cmp(a));
    let k = (worst.len() / 100).max(1);
    let low = worst[..k].iter().sum::<f64>() / k as f64;
    Some(Pacing { fps: 1000.0 / mean.max(0.001), low1: 1000.0 / low.max(0.001), jitter_ms })
}

/// Con cuántos fotogramas tarde en un segundo el motor está sobrecargado (lo mismo que el aviso de siempre).
pub fn overloaded(late: u32, fps: u32) -> bool {
    late > fps / 10
}

/// Recorte ante sobrecarga sostenida (GAM-14): 0 nada, 1 vista previa a 10 FPS, 2 vista previa apagada.
/// Sube a los 10 y 20 s seguidos de sobrecarga; vuelve a 0 tras 60 s tranquilo.
pub fn degrade(level: u8, over_secs: u32, calm_secs: u32) -> u8 {
    if over_secs >= 20 {
        2
    } else if over_secs >= 10 {
        level.max(1)
    } else if calm_secs >= 60 {
        0
    } else {
        level
    }
}

/// Lo siguiente que conviene bajar (AUT-13): `live`, codificadores en marcha (destino, tamaño, FPS).
pub fn overload_tip(live: &[(String, (u32, u32), u32)], engine_fps: u32) -> String {
    if let Some((id, ..)) = live.iter().find(|(_, (w, h), _)| h > w && *w > 720) {
        return format!("baja la emisión vertical a 720p (destino-perfil {id} ligero)");
    }
    if engine_fps > 60 {
        return format!("baja los FPS de los lienzos de {engine_fps} a 60 en Ajustes › Vídeo");
    }
    if let Some((id, ..)) = live.iter().find(|(_, (w, h), _)| (*w).min(*h) > 720) {
        return format!("baja «{id}» a 720p (destino-perfil {id} ligero)");
    }
    "elige «Máximo rendimiento del juego» en Ajustes › Vídeo o cierra programas en segundo plano".into()
}

/// Bytes libres en el disco de `path` (o de la carpeta actual si aún no existe).
pub fn disk_free(path: &str) -> Option<u64> {
    let dir = std::path::Path::new(path).parent().filter(|p| p.exists()).map_or_else(|| ".".into(), |p| p.to_string_lossy().into_owned());
    let mut free = 0u64;
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(dir), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// Memoria de vídeo que usa la app en su GPU, en MB (STA-04): la que cuenta Windows para este proceso.
pub fn vram_mb(device: &windows::Win32::Graphics::Direct3D11::ID3D11Device) -> Option<f64> {
    use windows::{
        Win32::Graphics::Dxgi::{DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3, IDXGIDevice},
        core::Interface,
    };
    let adapter: IDXGIAdapter3 = unsafe { device.cast::<IDXGIDevice>().ok()?.GetAdapter().ok()? }.cast().ok()?;
    let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    unsafe { adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info).ok()? };
    Some(info.CurrentUsage as f64 / (1u64 << 20) as f64)
}

/// Tiempos de CPU de todo el sistema (inactivo, total) en unidades de 100 ns, para el % entre dos lecturas (STA-01).
pub fn system_times() -> (u64, u64) {
    use windows::Win32::{Foundation::FILETIME, System::Threading::GetSystemTimes};
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_err() {
        return (0, 0);
    }
    let v = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
    // el tiempo de núcleo ya incluye el inactivo
    (v(idle), v(kernel) + v(user))
}

/// % de CPU de todo el sistema entre dos lecturas de `system_times`.
pub fn system_cpu(before: (u64, u64), after: (u64, u64)) -> f64 {
    let (idle, total) = (after.0.saturating_sub(before.0), after.1.saturating_sub(before.1));
    if total == 0 { 0.0 } else { (total - idle.min(total)) as f64 * 100.0 / total as f64 }
}

#[cfg(test)]
mod tests {
    #[test]
    fn system_cpu_percent() {
        assert_eq!(super::system_cpu((100, 1000), (150, 1100)), 50.0);
        assert_eq!(super::system_cpu((0, 0), (0, 0)), 0.0);
        let now = super::system_times();
        assert!(now.1 >= now.0 && now.1 > 0);
    }

    #[test]
    fn pacing_low_and_jitter() {
        // 144 FPS parejos: sin variación
        let even = vec![1000.0 / 144.0; 200];
        let p = super::pacing(&even).unwrap();
        assert!((p.fps - 144.0).abs() < 0.01 && (p.low1 - 144.0).abs() < 0.01 && p.jitter_ms < 1e-9 && !p.irregular());
        // un tirón de 50 ms cada 100: 1 % low = 20 FPS
        let mut stutter = vec![10.0; 198];
        stutter.extend([50.0, 50.0]);
        let p = super::pacing(&stutter).unwrap();
        assert!((p.low1 - 20.0).abs() < 0.01, "{p:?}");
        assert!(p.irregular() && p.jitter_ms > 3.0);
        assert!(super::pacing(&[10.0; 9]).is_none());
    }

    #[test]
    fn overload_steps_and_tips() {
        assert!(super::overloaded(7, 60) && !super::overloaded(6, 60));
        assert_eq!((super::degrade(0, 9, 0), super::degrade(0, 10, 0), super::degrade(1, 20, 0)), (0, 1, 2));
        assert_eq!((super::degrade(2, 0, 59), super::degrade(2, 0, 60)), (2, 0));
        let v = |w, h| vec![("tiktok".to_string(), (w, h), 30)];
        assert!(super::overload_tip(&v(1080, 1920), 60).contains("vertical a 720p"));
        assert!(super::overload_tip(&v(720, 1280), 180).contains("a 60"));
        assert!(super::overload_tip(&[("twitch".into(), (1920, 1080), 60)], 60).contains("«twitch» a 720p"));
        assert!(super::overload_tip(&[], 60).contains("Máximo rendimiento"));
    }

    #[test]
    fn csv_and_summary() {
        let s = |fps, cpu, kbps, drop| super::Sample { time: "12:00:00".into(), fps, late: 1, worst_ms: 9.5, cpu_app: 3.0, cpu_sys: cpu, gpu_3d: Some(50.0), gpu_enc: None, vram_mb: Some(300.0), ram_mb: 210.0, dests: vec![("twitch".into(), kbps, drop)] };
        assert_eq!(super::csv_line(&s(60.0, 40.0, 6000.0, 2)), "12:00:00,60.0,1,9.5,3.0,40.0,50.0,,300.0,210,twitch:6000:2");
        assert_eq!(super::CSV_HEADER.split(',').count(), super::csv_line(&s(1.0, 1.0, 1.0, 0)).split(',').count());
        let r = super::summary(&[s(60.0, 40.0, 6000.0, 2), s(50.0, 80.0, 5000.0, 5)]);
        assert!(r.contains("media 55.0, mínimo 50.0") && r.contains("CPU del equipo: media 60.0%, pico 80.0%") && r.contains("twitch: 5500 kbps de media (mínimo 5000), 3 fotogramas descartados") && r.contains("Fotogramas tarde: 2"), "{r}");
        assert!(!r.contains("Codificador"), "sin datos no sale");
    }
}

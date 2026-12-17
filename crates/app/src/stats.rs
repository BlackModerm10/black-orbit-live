//! Estadísticas del sistema para `estado` (STA-*): uso de la GPU de todo el equipo (el juego incluido) y
//! espacio libre en disco. Los contadores de la GPU son los del Administrador de tareas: valen para
//! NVIDIA, AMD e Intel.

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
            *out.lock().unwrap() = Some(Gpu { render: max(false), encode: max(true) });
        }
    }
}

/// Bytes libres en el disco de `path` (o de la carpeta actual si aún no existe).
pub fn disk_free(path: &str) -> Option<u64> {
    let dir = std::path::Path::new(path).parent().filter(|p| p.exists()).map_or_else(|| ".".into(), |p| p.to_string_lossy().into_owned());
    let mut free = 0u64;
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(dir), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

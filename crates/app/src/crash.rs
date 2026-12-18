//! Modo seguro tras un cierre inesperado y volcados de las caídas (NEW-06).
//!
//! Al abrir la ventana se deja `arrancando.lock` en la carpeta de logs y se borra a los 20 s o al cerrar bien.
//! Si al abrir sigue ahí (la vez anterior cayó arrancando) o el panic hook o el filtro de excepciones dejaron
//! `caida.lock`, la app se abre sin fuentes: si una captura, la webcam o una página tumbaban la app, así se puede
//! abrir y arreglar la escena.

use std::{
    fs::{self, File},
    os::windows::io::AsRawHandle,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use windows::Win32::{
    Foundation::HANDLE,
    System::{
        Diagnostics::Debug::{EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, MINIDUMP_EXCEPTION_INFORMATION, MiniDumpNormal, MiniDumpWriteDump, SetUnhandledExceptionFilter},
        Threading::{GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId},
    },
};

/// La app está en modo seguro: el motor no abre capturas, webcam, páginas ni vídeos hasta `cargar-fuentes`.
pub static SAFE_MODE: AtomicBool = AtomicBool::new(false);
const STARTING: &str = "arrancando.lock";
const CRASHED: &str = "caida.lock";
const KEEP_DUMPS: usize = 3;

/// Decide el modo seguro según lo que dejó la vez anterior y pone el marcador de este arranque.
pub fn begin(dir: &Path) -> bool {
    let safe = dir.join(STARTING).exists() || dir.join(CRASHED).exists();
    let _ = fs::remove_file(dir.join(CRASHED));
    let _ = fs::create_dir_all(dir);
    let _ = fs::write(dir.join(STARTING), b"");
    safe
}

/// La app arrancó bien (lleva un rato abierta o se cerró sola): la próxima vez se abre normal.
pub fn started_ok(dir: &Path) {
    let _ = fs::remove_file(dir.join(STARTING));
}

/// Un fallo interno: la próxima vez se abre en modo seguro.
pub fn mark_crash(dir: &Path) {
    let _ = fs::write(dir.join(CRASHED), b"");
}

/// Minivolcado al recibir una excepción no controlada (un fallo de un driver o de una DLL, no un pánico de Rust).
pub fn install_dump_handler() {
    unsafe { SetUnhandledExceptionFilter(Some(on_exception)) };
}

unsafe extern "system" fn on_exception(info: *const EXCEPTION_POINTERS) -> i32 {
    // dbghelp es de un solo hilo: si caen dos a la vez, solo vuelca el primero
    static ONCE: AtomicBool = AtomicBool::new(false);
    if ONCE.swap(true, Ordering::SeqCst) {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let dir = Path::new(crate::diag::LOG_DIR);
    mark_crash(dir);
    // sin log aquí: el hilo que cayó podría tener su candado
    if let Ok(f) = File::create(dir.join(format!("caida-{}.dmp", crate::diag::timestamp().replace([':', ' '], "-")))) {
        let e = MINIDUMP_EXCEPTION_INFORMATION { ThreadId: unsafe { GetCurrentThreadId() }, ExceptionPointers: info as *mut _, ClientPointers: false.into() };
        // MiniDumpNormal: pilas y módulos, sin el resto de la memoria (ahí estarían las claves)
        let _ = unsafe { MiniDumpWriteDump(GetCurrentProcess(), GetCurrentProcessId(), HANDLE(f.as_raw_handle()), MiniDumpNormal, Some(&e), None, None) };
    }
    prune_dumps(dir);
    // sigue el tratamiento normal de Windows (cierra la app e informa a WER)
    EXCEPTION_CONTINUE_SEARCH
}

/// Deja solo los `KEEP_DUMPS` volcados más recientes (el nombre lleva la fecha).
fn prune_dumps(dir: &Path) {
    let mut dumps: Vec<_> = fs::read_dir(dir)
        .map(|d| d.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("caida-") && n.ends_with(".dmp"))).collect())
        .unwrap_or_default();
    dumps.sort();
    for p in dumps.iter().rev().skip(KEEP_DUMPS) {
        let _ = fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("blackorbit-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn modo_seguro_segun_los_marcadores() {
        let d = dir("seguro");
        assert!(!begin(&d), "primera vez: normal");
        assert!(begin(&d), "cayó arrancando: seguro");
        started_ok(&d);
        assert!(!begin(&d), "arrancó bien: normal");
        mark_crash(&d);
        started_ok(&d);
        assert!(begin(&d), "cayó después de arrancar: seguro");
        started_ok(&d);
        assert!(!begin(&d), "el marcador de caída se gasta");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn solo_quedan_los_ultimos_volcados() {
        let d = dir("volcados");
        fs::create_dir_all(&d).unwrap();
        for s in ["01", "02", "03", "04", "05"] {
            fs::write(d.join(format!("caida-2026-12-17-10-00-{s}.dmp")), b"").unwrap();
        }
        fs::write(d.join("blackorbit-x.log"), b"").unwrap();
        prune_dumps(&d);
        let mut left: Vec<_> = fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["blackorbit-x.log", "caida-2026-12-17-10-00-03.dmp", "caida-2026-12-17-10-00-04.dmp", "caida-2026-12-17-10-00-05.dmp"]);
        let _ = fs::remove_dir_all(&d);
    }
}

//! blackorbit-instalar.exe: lleva dentro la app y su icono y los instala para el usuario actual.
#![windows_subsystem = "windows"]

use installer::{NAME, ask, install};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO};

const APP: &[u8] = include_bytes!(env!("MSA_APP_EXE"));
const ICO: &[u8] = include_bytes!("../../../assets/blackorbit.ico");
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    let text = format!(
        "¿Instalar {NAME} {VERSION}?\n\nSe instala solo para tu usuario (no pide permisos de administrador), con accesos en el menú Inicio y el escritorio. Si ya estaba instalado, se actualiza y tus escenas se conservan."
    );
    if !ask(&text, MB_YESNO | MB_ICONQUESTION) {
        return;
    }
    match install(APP, ICO, VERSION) {
        Ok(exe) => {
            if ask(&format!("{NAME} está instalado. ¿Abrirlo ahora?"), MB_YESNO | MB_ICONINFORMATION) {
                let _ = std::process::Command::new(&exe).current_dir(exe.parent().unwrap_or(&exe)).spawn();
            }
        }
        Err(e) => {
            ask(&format!("No se pudo instalar: {e}"), MB_OK | MB_ICONERROR);
        }
    }
}

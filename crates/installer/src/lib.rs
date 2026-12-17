//! Instalar y desinstalar para el usuario actual, sin permisos de administrador: la app va a
//! %LOCALAPPDATA%\Programs\Black Orbit Live, con accesos en el menú Inicio y el escritorio y su entrada en
//! «Aplicaciones instaladas». Los datos (escenas, claves cifradas, logs) quedan en %APPDATA%\Black Orbit Live.

use std::path::{Path, PathBuf};

use windows::{
    Win32::{
        Foundation::ERROR_SUCCESS,
        System::{
            Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile},
            Registry::{HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW},
        },
        UI::{
            Shell::{FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_UserProgramFiles, IShellLinkW, KF_FLAG_CREATE, SHGetKnownFolderPath, ShellLink},
            WindowsAndMessaging::{IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO, MESSAGEBOX_STYLE, MessageBoxW},
        },
    },
    core::{GUID, HSTRING, Interface, PCWSTR},
};

pub const NAME: &str = "Black Orbit Live";
pub const EXE: &str = "blackorbit.exe";
const ICO: &str = "blackorbit.ico";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\BlackOrbitLive";

/// Ventana de mensaje; devuelve si se pulsó «Sí».
pub fn ask(text: &str, style: MESSAGEBOX_STYLE) -> bool {
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(NAME), style) == IDYES }
}

fn known(id: &GUID) -> Result<PathBuf, String> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_CREATE, None).map_err(|e| format!("carpeta del sistema: {e}"))?;
        let path = PathBuf::from(p.to_string().map_err(|e| e.to_string())?);
        CoTaskMemFree(Some(p.0 as _));
        Ok(path)
    }
}

/// Carpeta de la app instalada.
pub fn install_dir() -> Result<PathBuf, String> {
    Ok(known(&FOLDERID_UserProgramFiles)?.join(NAME))
}

fn shortcuts() -> Result<[PathBuf; 2], String> {
    let lnk = format!("{NAME}.lnk");
    Ok([known(&FOLDERID_Programs)?.join(&lnk), known(&FOLDERID_Desktop)?.join(&lnk)])
}

fn shortcut(lnk: &Path, exe: &Path, ico: &Path) -> windows::core::Result<()> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe.as_os_str()))?;
        link.SetWorkingDirectory(&HSTRING::from(exe.parent().unwrap_or(exe).as_os_str()))?;
        link.SetIconLocation(&HSTRING::from(ico.as_os_str()), 0)?;
        link.SetDescription(&HSTRING::from("Emite a varias plataformas y en horizontal y vertical a la vez"))?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(lnk.as_os_str()), true)
    }
}

fn reg_set(key: HKEY, name: &str, value: &str) -> Result<(), String> {
    let wide: Vec<u16> = value.encode_utf16().chain([0]).collect();
    let bytes = unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2) };
    let r = unsafe { RegSetValueExW(key, &HSTRING::from(name), None, REG_SZ, Some(bytes)) };
    if r == ERROR_SUCCESS { Ok(()) } else { Err(format!("registro ({name}): {r:?}")) }
}

/// Copia la app y su icono, crea los accesos y la entrada para desinstalarla. Sobrescribe una versión anterior.
pub fn install(app: &[u8], ico: &[u8], version: &str) -> Result<PathBuf, String> {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let dir = install_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("no se pudo crear {}: {e}", dir.display()))?;
    let (exe, icon) = (dir.join(EXE), dir.join(ICO));
    std::fs::write(&exe, app).map_err(|e| format!("no se pudo copiar la app ({e}). Si Black Orbit Live está abierto, ciérralo y vuelve a intentarlo."))?;
    std::fs::write(&icon, ico).map_err(|e| format!("no se pudo copiar el icono: {e}"))?;
    for lnk in shortcuts()? {
        shortcut(&lnk, &exe, &icon).map_err(|e| format!("no se pudo crear el acceso {}: {e}", lnk.display()))?;
    }
    unsafe {
        let mut key = HKEY::default();
        let r = RegCreateKeyExW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY), None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut key, None);
        if r != ERROR_SUCCESS {
            return Err(format!("no se pudo registrar la desinstalación: {r:?}"));
        }
        let quoted = format!("\"{}\"", exe.display());
        let set = [
            ("DisplayName", NAME.to_string()),
            ("DisplayVersion", version.to_string()),
            ("Publisher", "BlackModerm".to_string()),
            ("DisplayIcon", icon.display().to_string()),
            ("InstallLocation", dir.display().to_string()),
            ("UninstallString", format!("{quoted} desinstalar")),
        ]
        .iter()
        .try_for_each(|(n, v)| reg_set(key, n, v));
        // sin «Modificar» ni «Reparar»: no hay nada que elegir
        for n in ["NoModify", "NoRepair"] {
            let _ = RegSetValueExW(key, &HSTRING::from(n), None, REG_DWORD, Some(&1u32.to_le_bytes()));
        }
        let kb = ((app.len() + ico.len()) / 1024) as u32;
        let _ = RegSetValueExW(key, &HSTRING::from("EstimatedSize"), None, REG_DWORD, Some(&kb.to_le_bytes()));
        let _ = RegCloseKey(key);
        set?;
    }
    Ok(exe)
}

/// `blackorbit.exe desinstalar` (desde «Aplicaciones instaladas»): pregunta, quita accesos y registro y borra
/// la carpeta de la app cuando esta se cierra. Solo actúa si se ejecuta la copia instalada.
pub fn uninstall_dialog() {
    let r = (|| -> Result<Option<PathBuf>, String> {
        let dir = install_dir()?;
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        let same = |a: &Path, b: &Path| a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy());
        if !me.parent().is_some_and(|p| same(p, &dir)) {
            return Err(format!("Esta copia no es la instalada ({}): no hay nada que desinstalar.", dir.display()));
        }
        if !ask("¿Desinstalar Black Orbit Live?\n\nTus escenas, ajustes y claves cifradas se quedan en %APPDATA%\\Black Orbit Live y tus grabaciones en Vídeos\\Black Orbit Live, por si vuelves a instalarla.", MB_YESNO | MB_ICONQUESTION) {
            return Ok(None);
        }
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        for lnk in shortcuts()? {
            let _ = std::fs::remove_file(lnk);
        }
        let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY)) };
        Ok(Some(dir))
    })();
    match r {
        Ok(Some(dir)) => {
            ask("Black Orbit Live se ha desinstalado.", MB_OK | MB_ICONINFORMATION);
            // el .exe en marcha no se puede borrar: lo borra cmd un par de segundos después, ya cerrado este
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let _ = std::process::Command::new("cmd").raw_arg(format!("/c ping -n 3 127.0.0.1 >nul & rmdir /s /q \"{}\"", dir.display())).creation_flags(CREATE_NO_WINDOW).spawn();
        }
        Ok(None) => {}
        Err(e) => {
            ask(&e, MB_OK | MB_ICONERROR);
        }
    }
}

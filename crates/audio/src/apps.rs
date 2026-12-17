//! Audio por aplicación (FUE-09, MIX-09): loopback de proceso de Windows (10 2004+ / 11).
//! Sin inyección: Windows entrega solo lo que suena desde ese proceso y sus hijos.

use std::{collections::BTreeSet, sync::mpsc, sync::Mutex};

use windows::{
    Win32::{
        Foundation::{CloseHandle, E_FAIL},
        Media::Audio::*,
        System::{
            Com::{BLOB, CLSCTX_ALL, CoCreateInstance, StructuredStorage::*},
            Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS},
            Variant::VT_BLOB,
        },
    },
    core::{Error, HRESULT, IUnknown, Interface, Result, implement},
};

/// (pid, pid del padre, nombre del ejecutable) de todos los procesos.
fn processes() -> Vec<(u32, u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            out.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..len])));
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// Nombres de los ejecutables en marcha (para las automatizaciones «abre/cierra <programa>»).
pub fn running_exes() -> Vec<String> {
    processes().into_iter().map(|(_, _, n)| n).collect()
}

/// El proceso «raíz» de una app: uno llamado `exe` cuyo padre no se llama igual.
/// Discord, Chrome o Spotify suenan desde un proceso hijo; capturando el árbol de la raíz se coge todo.
pub fn find_root_process(exe: &str) -> Option<u32> {
    root_of(&processes(), exe)
}

/// Procesos que cuelgan de esta app (hijos, nietos…), ordenados.
pub fn own_descendants() -> Vec<u32> {
    let procs = processes();
    let mut tree = vec![std::process::id()];
    let mut i = 0;
    while i < tree.len() {
        let p = tree[i];
        tree.extend(procs.iter().filter(|(pid, parent, _)| *parent == p && *pid != p).map(|(pid, _, _)| *pid));
        i += 1;
    }
    tree.remove(0);
    tree.sort_unstable();
    tree
}

/// El proceso `exe` cuyo padre es `parent` (el navegador WebView2 que abrió esta app, no el de otras).
pub fn find_child_process(exe: &str, parent: u32) -> Option<u32> {
    processes().into_iter().find(|(_, p, n)| *p == parent && n.eq_ignore_ascii_case(exe)).map(|(pid, _, _)| pid)
}

fn root_of(procs: &[(u32, u32, String)], exe: &str) -> Option<u32> {
    let named = |pid: u32| procs.iter().any(|(p, _, n)| *p == pid && n.eq_ignore_ascii_case(exe));
    procs
        .iter()
        .filter(|(_, _, n)| n.eq_ignore_ascii_case(exe))
        .find(|(_, parent, _)| !named(*parent))
        .map(|(pid, _, _)| *pid)
}

/// Ejecutables con una sesión de audio en la salida predeterminada (los que suenan o han sonado).
/// Requiere COM inicializado en el hilo.
pub fn apps_playing_audio() -> Result<Vec<String>> {
    let procs = processes();
    let mut names = BTreeSet::new();
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = en.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let mgr: IAudioSessionManager2 = dev.Activate(CLSCTX_ALL, None)?;
        let list = mgr.GetSessionEnumerator()?;
        for i in 0..list.GetCount()? {
            let Ok(s) = list.GetSession(i).and_then(|s| s.cast::<IAudioSessionControl2>()) else { continue };
            let pid = s.GetProcessId().unwrap_or(0);
            if pid == 0 || s.GetState().is_ok_and(|st| st == AudioSessionStateExpired) {
                continue; // pid 0: sonidos del sistema
            }
            if let Some((_, _, n)) = procs.iter().find(|(p, _, _)| *p == pid) {
                names.insert(n.clone());
            }
        }
    }
    Ok(names.into_iter().collect())
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Done(Mutex<mpsc::Sender<()>>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(&self, _: windows::core::Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        let _ = self.0.lock().unwrap().send(());
        Ok(())
    }
}

/// Un IAudioClient que oye solo `pid` y sus hijos (incluir) o todo menos ellos (excluir).
pub(crate) fn activate_process_loopback(pid: u32, mode: PROCESS_LOOPBACK_MODE) -> Result<IAudioClient> {
    unsafe {
        let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: mode,
                },
            },
        };
        // ManuallyDrop: PROPVARIANT llama a PropVariantClear al soltarse y liberaría `params`, que es de la pila
        let mut pv = std::mem::ManuallyDrop::new(PROPVARIANT::default());
        let inner = &mut *pv.Anonymous.Anonymous;
        inner.vt = VT_BLOB;
        inner.Anonymous.blob = BLOB { cbSize: size_of_val(&params) as u32, pBlobData: (&raw mut params).cast() };

        let (tx, rx) = mpsc::channel();
        let handler: IActivateAudioInterfaceCompletionHandler = Done(Mutex::new(tx)).into();
        let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*pv), &handler)?;
        rx.recv_timeout(std::time::Duration::from_secs(5)).map_err(|_| Error::new(E_FAIL, "Windows no respondió al pedir el audio de la app"))?;
        let (mut hr, mut unk) = (HRESULT(0), None::<IUnknown>);
        op.GetActivateResult(&mut hr, &mut unk)?;
        hr.ok()?;
        unk.ok_or_else(|| Error::from(E_FAIL))?.cast()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_root_of_a_process_tree() {
        let p = |pid, parent, n: &str| (pid, parent, n.to_string());
        let procs = [p(4, 1, "explorer.exe"), p(10, 4, "Discord.exe"), p(11, 10, "Discord.exe"), p(12, 10, "Discord.exe")];
        assert_eq!(root_of(&procs, "discord.exe"), Some(10));
        assert_eq!(root_of(&procs, "spotify.exe"), None);
    }
}

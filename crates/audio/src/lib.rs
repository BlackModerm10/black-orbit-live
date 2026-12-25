//! Captura de audio con WASAPI (salida del escritorio por loopback, micrófono y apps sueltas) y mezcla.
//! Windows convierte cada dispositivo a 48 kHz estéreo float (AUTOCONVERTPCM), así la mezcla es una suma.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::{CloseHandle, HANDLE},
        Media::Audio::*,
        System::{
            Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, STGM_READ},
            Threading::{CreateEventW, WaitForSingleObject},
        },
    },
    core::Result,
};

mod apps;
mod drift;
mod filters;
mod monitor;
pub use apps::{apps_playing_audio, find_root_process, running_exes};
pub use drift::{Drift, TARGET_FRAMES};
pub use filters::{Chain, Ducker};
pub use monitor::Monitor;

pub const RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;

#[derive(Clone, Debug)]
pub enum Device {
    /// Lo que suena por los altavoces/auriculares (juego, Discord, música…).
    DesktopOutput,
    /// Un micrófono por su id de Windows; `None` = el predeterminado, y se cambia con él.
    Microphone(Option<String>),
    /// Solo lo que suena desde una aplicación y sus procesos hijos (FUE-09), por nombre de ejecutable.
    /// Si no está abierta da silencio y se conecta sola cuando aparece.
    App(String),
    /// Todo lo que suena menos una aplicación (p. ej. el juego, que va en su propio canal).
    /// shortcut: Windows solo permite excluir un árbol de procesos por captura; para excluir varias
    /// apps haría falta restar señales.
    DesktopExcept(String),
    /// El navegador de las capas web de esta app (sus alertas), sin nada más.
    Web,
    /// El sonido de los vídeos y audios de archivo que se están reproduciendo (`media_feed`), sumados.
    Media,
}

/// Colas de audio de los archivos que suenan; la fuente `Device::Media` las suma mientras existan.
static MEDIA: Mutex<Vec<std::sync::Weak<Mutex<VecDeque<f32>>>>> = Mutex::new(Vec::new());

/// Una cola nueva donde un archivo deja su audio (48 kHz estéreo intercalado) a su ritmo. Se desconecta al soltarla.
pub fn media_feed() -> Arc<Mutex<VecDeque<f32>>> {
    let f = Arc::new(Mutex::new(VecDeque::new()));
    MEDIA.lock().unwrap().push(Arc::downgrade(&f));
    f
}

/// Cada 10 ms suma lo que toca de cada archivo (lo que falte, silencio) y lo pasa a la cola de la fuente.
fn media_loop(buf: &Mutex<VecDeque<f32>>, stop: &AtomicBool, taps: &Taps, chain: &mut Chain) {
    let (start, mut sent) = (std::time::Instant::now(), 0u64);
    while !stop.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(10));
        let frames = (start.elapsed().as_secs_f64() * RATE as f64) as u64 - sent;
        sent += frames;
        let mut mix = vec![0.0f32; frames as usize * CHANNELS];
        MEDIA.lock().unwrap().retain(|w| match w.upgrade() {
            Some(f) => {
                let mut q = f.lock().unwrap();
                let n = q.len().min(mix.len());
                for (m, v) in mix.iter_mut().zip(q.drain(..n)) {
                    *m += v;
                }
                true
            }
            None => false,
        });
        taps.process(chain, &mut mix);
        push_capped(&mut buf.lock().unwrap(), &mix);
    }
}

/// Añade a la cola sin pasar de 1 s: si nadie la lee (aún no empezó la emisión) no se acumula más.
fn push_capped(b: &mut VecDeque<f32>, samples: &[f32]) {
    b.extend(samples);
    let cap_len = RATE as usize * CHANNELS;
    if b.len() > cap_len {
        let extra = b.len() - cap_len;
        b.drain(..extra);
    }
}

/// Lo que la app le pasa al hilo de captura de una fuente.
#[derive(Default)]
struct Taps {
    /// Cadena de filtros nueva pendiente de aplicar; el hilo de captura la recoge en el siguiente paquete.
    filters: Mutex<Option<Vec<msa_core::FilterSlot>>>,
    /// Copia sin filtros para escuchar la fuente sin ellos (FAU-17); `Some` solo mientras se pide.
    raw: Mutex<Option<VecDeque<f32>>>,
}

impl Taps {
    /// Recoge la cadena nueva si la hay, guarda la copia sin filtros si se pide y filtra `samples`.
    fn process(&self, chain: &mut Chain, samples: &mut [f32]) {
        if let Some(f) = self.filters.lock().unwrap().take() {
            *chain = Chain::new(&f);
        }
        if let Some(r) = self.raw.lock().unwrap().as_mut() {
            push_capped(r, samples);
        }
        if !chain.is_empty() {
            chain.process(samples);
        }
    }
}

/// Ejecutable de WebView2.
const WEB_EXE: &str = "msedgewebview2.exe";

/// El proceso que se captura para `dev`, si está abierto.
fn target_pid(dev: &Device, exe: &str) -> Option<u32> {
    match dev {
        Device::Web => apps::find_child_process(exe, std::process::id()),
        _ => find_root_process(exe),
    }
}

/// Un dispositivo capturándose en su propio hilo.
pub struct Source {
    pub name: String,
    buf: Arc<Mutex<VecDeque<f32>>>,
    taps: Arc<Taps>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Source {
    /// Abre el dispositivo predeterminado de Windows para `dev`.
    pub fn start(dev: Device) -> Result<Self> {
        let buf = Arc::new(Mutex::new(VecDeque::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let taps = Arc::new(Taps::default());
        let (b, s, f) = (buf.clone(), stop.clone(), taps.clone());
        let thread = thread::spawn(move || {
            if let Err(e) = capture_loop(dev, &b, &s, &f, &tx) {
                let _ = tx.send(Err(e));
            }
        });
        match rx.recv() {
            Ok(Ok(name)) => Ok(Self { name, buf, taps, stop, thread: Some(thread) }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL)),
        }
    }
}

impl Source {
    pub fn set_filters(&self, filters: Vec<msa_core::FilterSlot>) {
        *self.taps.filters.lock().unwrap() = Some(filters);
    }

    /// Guardar (o dejar de guardar) la copia sin filtros para la escucha.
    pub fn set_raw(&self, on: bool) {
        let mut r = self.taps.raw.lock().unwrap();
        if on != r.is_some() {
            *r = on.then(VecDeque::new);
        }
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Cada cuánto se comprueba si la app vigilada se cerró o se abrió.
const WATCH_EVERY: Duration = Duration::from_secs(2);

fn capture_loop(dev: Device, buf: &Mutex<VecDeque<f32>>, stop: &AtomicBool, taps: &Taps, ready: &mpsc::Sender<Result<String>>) -> Result<()> {
    let mut chain = Chain::new(&[]);
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    if matches!(dev, Device::Media) {
        let _ = ready.send(Ok("vídeos y audios de archivo".into()));
        media_loop(buf, stop, taps, &mut chain);
        return Ok(());
    }
    let watched = match &dev {
        Device::App(exe) | Device::DesktopExcept(exe) => Some(exe.as_str()),
        Device::Web => Some(WEB_EXE),
        Device::DesktopOutput | Device::Microphone(_) | Device::Media => None,
    };
    let mut ready = Some(ready);
    let mut lost = false;
    while !stop.load(Ordering::Relaxed) {
        let pid = watched.and_then(|exe| target_pid(&dev, exe));
        if matches!(dev, Device::App(_) | Device::Web) && pid.is_none() {
            // la app aún no está abierta (o se cerró): silencio hasta que aparezca
            if let Some(r) = ready.take() {
                log::info!("audio: {} no está abierto; se conectará cuando se abra", watched.unwrap());
                // el nombre que sale en el mezclador: dice qué es y que espera, no el ejecutable a secas
                let shown = match &dev {
                    Device::Web => "sonido de las capas web".to_string(),
                    _ => format!("{} (cerrada: se conecta al abrirla)", watched.unwrap()),
                };
                let _ = r.send(Ok(shown));
            }
            let t = std::time::Instant::now();
            while t.elapsed() < WATCH_EVERY && !stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(100));
            }
            continue;
        }
        let opened = unsafe { open(&dev, pid) };
        let what = watched.map_or_else(|| format!("{dev:?}"), str::to_string);
        match (opened, ready.take()) {
            (Ok((client, name)), first) => {
                match first {
                    Some(r) => drop(r.send(Ok(name.clone()))),
                    None => log::info!("audio: {name} conectado"),
                }
                lost = false;
                // vuelve aquí si la app vigilada cambió de proceso o cambió el dispositivo predeterminado:
                // se reabre con el nuevo. Si el dispositivo desaparece (micro desenchufado) da error y se reintenta.
                // Windows fija el árbol excluido al abrir: si la app abre procesos después (el navegador de las
                // capas web) hay que reabrir, o su sonido entraría también por el escritorio (doble)
                let tree = matches!(dev, Device::DesktopOutput).then(apps::own_descendants);
                if let Err(e) = unsafe { run(&client, buf, stop, (&mut chain, taps), watched.map(|exe| (&dev, exe, pid)), tree) } {
                    // AUDCLNT_E_DEVICE_INVALIDATED (0x88890004) no trae texto: se muestra el código
                    log::warn!("audio: {name} dejó de responder (código {:#010X}); busco el dispositivo predeterminado", e.code().0);
                    lost = true;
                }
            }
            // sin micro al arrancar se sigue en silencio y se conecta cuando aparezca; sin escritorio no tiene sentido emitir
            (Err(e), Some(r)) if matches!(dev, Device::Microphone(_)) => {
                let what = if matches!(dev, Device::Microphone(Some(_))) { "el micrófono elegido" } else { "micrófono" };
                log::warn!("audio: no está {what} ({}); se conectará cuando aparezca", e.message());
                let _ = r.send(Ok(if matches!(dev, Device::Microphone(Some(_))) { "micrófono elegido (desconectado)" } else { "micrófono predeterminado" }.into()));
                lost = true;
            }
            (Err(e), Some(_)) => return Err(e),
            (Err(e), None) => {
                if !lost {
                    log::warn!("audio de {what}: {}; reintento cada {} s", e.message(), WATCH_EVERY.as_secs());
                    lost = true;
                }
            }
        }
        if lost {
            let t = std::time::Instant::now();
            while t.elapsed() < WATCH_EVERY && !stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
    Ok(())
}

/// Abre y arranca el cliente de WASAPI. Para `DesktopExcept` sin la app abierta se excluye a sí misma
/// (que no suena): así es el escritorio entero hasta que la app aparece.
unsafe fn open(dev: &Device, pid: Option<u32>) -> Result<(Client, String)> {
    unsafe {
        let mut endpoint = None;
        let (client, name, flags): (IAudioClient, String, u32) = match dev {
            Device::Media => return Err(windows::Win32::Foundation::E_INVALIDARG.into()), // no es WASAPI: lo lleva media_loop
            Device::Web => {
                let target = pid.unwrap_or_else(std::process::id);
                (apps::activate_process_loopback(target, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE)?, "sonido de las capas web".into(), AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK)
            }
            Device::App(exe) | Device::DesktopExcept(exe) => {
                let (mode, name) = match dev {
                    Device::App(_) => (PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, exe.clone()),
                    _ => (PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE, format!("escritorio sin {exe}")),
                };
                let target = pid.unwrap_or_else(std::process::id);
                // la notificación por evento es obligatoria en el loopback de proceso
                (apps::activate_process_loopback(target, mode)?, name, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK)
            }
            Device::DesktopOutput | Device::Microphone(_) => {
                let (flow, loopback) = match dev {
                    Device::DesktopOutput => (eRender, AUDCLNT_STREAMFLAGS_LOOPBACK),
                    _ => (eCapture, 0),
                };
                // uno elegido no sigue al predeterminado: si se desenchufa da error y se reintenta hasta que vuelva
                let d = match dev {
                    Device::Microphone(Some(id)) => {
                        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                        let d = en.GetDevice(&windows::core::HSTRING::from(id.as_str()))?;
                        if d.GetState()? != DEVICE_STATE_ACTIVE {
                            return Err(windows::Win32::Foundation::ERROR_NOT_FOUND.to_hresult().into());
                        }
                        d
                    }
                    _ => {
                        let (d, id) = default_endpoint(flow)?;
                        endpoint = Some((flow, id));
                        d
                    }
                };
                let name = d
                    .OpenPropertyStore(STGM_READ)
                    .and_then(|p| p.GetValue(&PKEY_Device_FriendlyName))
                    .map(|v| v.to_string())
                    .unwrap_or_else(|_| format!("{dev:?}"));
                // el escritorio se captura sin esta app: si no, la escucha por auriculares volvería a entrar (eco).
                // Con capas web se excluye en cambio al navegador (sus alertas van en su propia fuente): Windows no
                // excluye a los nietos (el proceso de audio del navegador) al excluir el árbol de la app.
                // shortcut: solo se puede excluir un árbol por captura; mientras haya capas web, la escucha por
                // auriculares entra también por el escritorio. Para las dos cosas habría que restar señales.
                let web = apps::find_child_process(WEB_EXE, std::process::id());
                if matches!(dev, Device::DesktopOutput)
                    && let Ok(c) = apps::activate_process_loopback(web.unwrap_or_else(std::process::id), PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE)
                {
                    if web.is_some() {
                        log::info!("audio: el escritorio va sin las capas web (suenan en «alertas»); con capas web abiertas, «escuchar» por auriculares también entraría por el escritorio");
                    }
                    (c, name, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK)
                } else {
                    // Windows anterior a 10 2004: loopback clásico
                    (d.Activate(CLSCTX_ALL, None)?, name, loopback)
                }
            }
        };
        let fmt = WAVEFORMATEX {
            wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
            nChannels: CHANNELS as u16,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 4 * CHANNELS as u32,
            nBlockAlign: 4 * CHANNELS as u16,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            1_000_000, // búfer de 100 ms
            0,
            &fmt,
            None,
        )?;
        let cap: IAudioCaptureClient = client.GetService()?;
        let event = if flags & AUDCLNT_STREAMFLAGS_EVENTCALLBACK != 0 {
            let e = CreateEventW(None, false, false, None)?;
            client.SetEventHandle(e)?;
            Some(e)
        } else {
            None
        };
        client.Start()?;
        Ok((Client { client, cap, event, endpoint }, name))
    }
}

struct Client {
    client: IAudioClient,
    cap: IAudioCaptureClient,
    event: Option<HANDLE>,
    /// El dispositivo predeterminado con el que se abrió (no en las apps): si Windows cambia de
    /// predeterminado (p. ej. de altavoces a auriculares) se reabre con el nuevo (MIX-18, AUD-07).
    endpoint: Option<(EDataFlow, String)>,
}

/// Los micrófonos conectados: (id, nombre, es el predeterminado), en el orden de Windows.
pub fn microphones() -> Result<Vec<(String, String, bool)>> {
    unsafe {
        // en un hilo ya iniciado con otro modelo da RPC_E_CHANGED_MODE, y COM sirve igual
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let default = default_endpoint(eCapture).map(|(_, id)| id).unwrap_or_default();
        let list = en.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        let mut out = Vec::new();
        for i in 0..list.GetCount()? {
            let d = list.Item(i)?;
            let raw = d.GetId()?;
            let id = raw.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(raw.0 as _));
            let name = d.OpenPropertyStore(STGM_READ).and_then(|p| p.GetValue(&PKEY_Device_FriendlyName)).map(|v| v.to_string()).unwrap_or_else(|_| id.clone());
            out.push((id.clone(), name, id == default));
        }
        Ok(out)
    }
}

/// El dispositivo predeterminado de `flow` y su id.
unsafe fn default_endpoint(flow: EDataFlow) -> Result<(IMMDevice, String)> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let d = en.GetDefaultAudioEndpoint(flow, eConsole)?;
        let raw = d.GetId()?;
        let id = raw.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(Some(raw.0 as _));
        Ok((d, id))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            if let Some(e) = self.event {
                let _ = CloseHandle(e);
            }
        }
    }
}

/// Lee hasta que se pide parar o, si vigila una app (`watch = (exe, pid con el que se abrió)`),
/// hasta que esa app pasa a otro proceso, se cierra o se abre.
unsafe fn run(c: &Client, buf: &Mutex<VecDeque<f32>>, stop: &AtomicBool, (chain, taps): (&mut Chain, &Taps), watch: Option<(&Device, &str, Option<u32>)>, tree: Option<Vec<u32>>) -> Result<()> {
    let mut last_check = std::time::Instant::now();
    let mut samples = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        if last_check.elapsed() >= WATCH_EVERY {
            last_check = std::time::Instant::now();
            if let Some((dev, exe, pid)) = watch
                && target_pid(dev, exe) != pid
            {
                return Ok(());
            }
            if let Some(t) = &tree
                && apps::own_descendants() != *t
            {
                return Ok(());
            }
            if let Some((flow, id)) = &c.endpoint
                && unsafe { default_endpoint(*flow) }.map(|(_, now)| now) != Ok(id.clone())
            {
                log::info!("audio: cambió el dispositivo predeterminado; cambio a él");
                return Ok(());
            }
        }
        unsafe {
            match c.event {
                Some(e) => {
                    WaitForSingleObject(e, 20);
                }
                None => thread::sleep(Duration::from_millis(5)),
            }
            while c.cap.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                c.cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let n = frames as usize * CHANNELS;
                samples.clear();
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                    samples.resize(n, 0.0);
                } else {
                    samples.extend_from_slice(std::slice::from_raw_parts(data as *const f32, n));
                }
                c.cap.ReleaseBuffer(frames)?;
                // los filtros corren aquí, fuera del reloj de vídeo (RNNoise es lo más caro: ~1 ms por paquete)
                taps.process(chain, &mut samples);
                push_capped(&mut buf.lock().unwrap(), &samples);
            }
        }
    }
    Ok(())
}

/// Ajustes de una fuente en la mezcla.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Channel {
    /// 0 = silenciada.
    pub gain: f32,
    /// -1 izquierda … 1 derecha.
    pub balance: f32,
    pub mono: bool,
    /// También va a la escucha por auriculares.
    pub monitor: bool,
    /// Retraso añadido para sincronizar con el vídeo (p. ej. un micro que llega antes que la imagen).
    pub delay_ms: u32,
}

impl Default for Channel {
    fn default() -> Self {
        Self { gain: 1.0, balance: 0.0, mono: false, monitor: false, delay_ms: 0 }
    }
}

/// Caída de los medidores, como en los mezcladores habituales.
const METER_DECAY_DB_PER_S: f32 = 20.0;

/// Mezcla varias fuentes con su volumen, balance y mono, y lleva los medidores.
pub struct Mixer {
    sources: Vec<(Source, Channel)>,
    /// Control de deriva de cada fuente.
    pub drift: Vec<Drift>,
    pub master: f32,
    routes: Vec<Vec<bool>>,
    /// Pico de cada fuente (0..1) desde el inicio, antes del volumen.
    pub peaks: Vec<f32>,
    /// Medidor de cada fuente tras volumen y balance: pico reciente que cae ~20 dB/s.
    pub levels: Vec<f32>,
    /// Medidor de la mezcla final, tras el maestro.
    pub master_level: f32,
    /// Muestras de la mezcla que pasaron de 0 dBFS y se recortaron (MIX-04).
    pub clipped: u64,
    /// Solo esta fuente va a la escucha por auriculares (MIX-14); la emisión no cambia.
    pub solo: Option<usize>,
    /// Ducking de cada fuente: la fuente que manda y su estado (FAU-09).
    ducks: Vec<Option<(usize, Ducker)>>,
    /// Control de deriva de las copias sin filtros (FAU-17).
    raw_drift: Vec<Drift>,
    /// Fuentes que se escuchan sin filtros.
    pub raw_monitor: Vec<bool>,
}

impl Mixer {
    pub fn new(sources: Vec<(Source, Channel)>) -> Self {
        let n = sources.len();
        Self {
            sources,
            drift: (0..n).map(|_| Drift::default()).collect(),
            master: 1.0,
            routes: Vec::new(),
            peaks: vec![0.0; n],
            levels: vec![0.0; n],
            master_level: 0.0,
            clipped: 0,
            solo: None,
            ducks: vec![None; n],
            raw_drift: (0..n).map(|_| Drift::default()).collect(),
            raw_monitor: vec![false; n],
        }
    }

    pub fn set(&mut self, i: usize, ch: Channel) {
        self.sources[i].1 = ch;
    }

    /// Una fuente más, al final (sin parar la mezcla).
    pub fn push(&mut self, source: Source, ch: Channel) {
        self.sources.push((source, ch));
        self.drift.push(Drift::default());
        self.peaks.push(0.0);
        self.levels.push(0.0);
        self.ducks.push(None);
        self.raw_drift.push(Drift::default());
        self.raw_monitor.push(false);
    }

    /// Cambia el dispositivo de la fuente `i` (otro micro) y conserva sus ajustes; los filtros hay que volver a darlos.
    pub fn replace(&mut self, i: usize, source: Source) {
        source.set_raw(self.raw_monitor[i]);
        self.sources[i].0 = source;
        (self.drift[i], self.raw_drift[i], self.peaks[i]) = (Drift::default(), Drift::default(), 0.0);
    }

    /// Quita la fuente `i`; las de detrás pasan un puesto adelante.
    pub fn remove(&mut self, i: usize) {
        self.sources.remove(i);
        self.drift.remove(i);
        self.peaks.remove(i);
        self.levels.remove(i);
        self.raw_drift.remove(i);
        self.raw_monitor.remove(i);
        self.ducks.remove(i);
        // el ducking que mandaba la quitada se suelta; los índices de detrás bajan uno
        for d in &mut self.ducks {
            match d {
                Some((t, _)) if *t == i => *d = None,
                Some((t, _)) if *t > i => *t -= 1,
                _ => {}
            }
        }
        self.solo = match self.solo {
            Some(s) if s == i => None,
            Some(s) if s > i => Some(s - 1),
            s => s,
        };
    }

    pub fn set_filters(&self, i: usize, filters: Vec<msa_core::FilterSlot>) {
        self.sources[i].0.set_filters(filters);
    }

    /// La fuente `i` se escucha por auriculares sin sus filtros (la emisión los lleva igual).
    pub fn set_raw_monitor(&mut self, i: usize, on: bool) {
        self.raw_monitor[i] = on;
        self.sources[i].0.set_raw(on);
    }

    /// Ducking de la fuente `i`: (fuente que manda, umbral, reducción, ataque, liberación). Con los mismos
    /// valores se conserva el estado, para no dar un salto cada vez que cambia otra cosa.
    pub fn set_ducking(&mut self, i: usize, duck: Option<(usize, [f32; 4])>) {
        let same = match (&self.ducks[i], duck) {
            (Some((t, d)), Some((nt, p))) => *t == nt && d.params == p,
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.ducks[i] = duck.map(|(t, [th, red, at, rel])| (t, Ducker::new(th, red, at, rel)));
        }
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.sources.iter().map(|(s, _)| s.name.as_str())
    }

    /// Qué fuentes se oyen en cada salida: `routes[salida][fuente]` (MIX-16). Sin rutas, una salida con todas.
    pub fn set_routes(&mut self, routes: Vec<Vec<bool>>) {
        self.routes = routes;
    }

    /// Añade a cada `outs[i]` `frames` fotogramas estéreo de su mezcla, en PCM de 16 bits intercalado.
    /// Si alguna fuente va a la escucha, su mezcla (sin el maestro) se añade a `monitor`.
    pub fn pull(&mut self, frames: usize, outs: &mut [Vec<i16>], monitor: &mut Vec<f32>) {
        let mut parts: Vec<Vec<f32>> = self
            .sources
            .iter()
            .zip(&mut self.drift)
            .map(|((src, ch), d)| d.pull(&mut src.buf.lock().unwrap(), frames, (ch.delay_ms * RATE / 1000) as usize))
            .collect();
        // sin filtros ni retraso: solo para la escucha
        let raw: Vec<Option<Vec<f32>>> = self.sources.iter().zip(&mut self.raw_drift).map(|((src, _), d)| src.taps.raw.lock().unwrap().as_mut().map(|b| d.pull(b, frames, 0))).collect();
        let chans: Vec<Channel> = self.sources.iter().map(|(_, c)| *c).collect();
        duck(&mut parts, &chans, &mut self.ducks);
        let decay = 10f32.powf(-METER_DECAY_DB_PER_S * frames as f32 / RATE as f32 / 20.0);
        // la mezcla con todas las fuentes lleva los medidores; las salidas que excluyen alguna se mezclan aparte
        let all = mix(&parts, &chans, &mut self.peaks, &mut self.levels, decay);
        let only = |keep: &dyn Fn(usize) -> bool| -> Vec<Channel> {
            chans.iter().enumerate().map(|(i, c)| if keep(i) { *c } else { Channel { gain: 0.0, ..*c } }).collect()
        };
        let heard = |i: usize| self.solo.map_or(chans[i].monitor, |s| s == i);
        if (0..chans.len()).any(heard) {
            let mixed = if raw.iter().any(Option::is_some) {
                let mon: Vec<Vec<f32>> = parts.iter().zip(raw).map(|(p, r)| r.unwrap_or_else(|| p.clone())).collect();
                mix_quiet(&mon, &only(&heard))
            } else {
                mix_quiet(&parts, &only(&heard))
            };
            monitor.extend(mixed);
        }
        let mut level = self.master_level * decay;
        for (o, out) in outs.iter_mut().enumerate() {
            let route = self.routes.get(o);
            let custom;
            let mix = match route {
                Some(r) if r.iter().any(|heard| !heard) => {
                    custom = mix_quiet(&parts, &only(&|i| r.get(i).copied().unwrap_or(true)));
                    &custom
                }
                _ => &all,
            };
            for &v in mix {
                let v = v * self.master;
                level = level.max(v.abs());
                if v.abs() > 1.0 {
                    self.clipped += 1;
                }
                out.push((v.clamp(-1.0, 1.0) * 32767.0) as i16);
            }
        }
        self.master_level = level;
    }
}

/// Baja cada fuente con ducking según la fuente que la manda, con su volumen (silenciada no baja nada).
/// Va por orden: una fuente bajada por otra manda ya bajada.
fn duck(parts: &mut [Vec<f32>], chans: &[Channel], ducks: &mut [Option<(usize, Ducker)>]) {
    for (i, d) in ducks.iter_mut().enumerate() {
        if let Some((t, d)) = d
            && *t != i
            && *t < parts.len()
        {
            let trigger = std::mem::take(&mut parts[*t]);
            d.process(&trigger, chans[*t].gain, &mut parts[i]);
            parts[*t] = trigger;
        }
    }
}

/// Suma las fuentes aplicando mono, balance y volumen; actualiza picos y medidores.
fn mix(parts: &[Vec<f32>], chans: &[Channel], peaks: &mut [f32], levels: &mut [f32], decay: f32) -> Vec<f32> {
    let mut mix = vec![0f32; parts.first().map_or(0, Vec::len)];
    for (i, (part, ch)) in parts.iter().zip(chans).enumerate() {
        let (gl, gr) = (ch.gain * (1.0 - ch.balance).min(1.0), ch.gain * (1.0 + ch.balance).min(1.0));
        let mut level = levels[i] * decay;
        for (m, f) in mix.as_chunks_mut::<2>().0.iter_mut().zip(part.as_chunks::<2>().0) {
            peaks[i] = peaks[i].max(f[0].abs()).max(f[1].abs());
            let (l, r) = if ch.mono { ((f[0] + f[1]) / 2.0, (f[0] + f[1]) / 2.0) } else { (f[0], f[1]) };
            let (l, r) = (l * gl, r * gr);
            level = level.max(l.abs()).max(r.abs());
            m[0] += l;
            m[1] += r;
        }
        levels[i] = level;
    }
    mix
}

fn mix_quiet(parts: &[Vec<f32>], chans: &[Channel]) -> Vec<f32> {
    let n = parts.len();
    mix(parts, chans, &mut vec![0.0; n], &mut vec![0.0; n], 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_with_balance_mono_and_gain() {
        let a = vec![0.5, 0.0, 0.5, 0.0]; // solo por la izquierda
        let b = vec![0.2, 0.2, 0.2, 0.2];
        let ch = |gain, balance, mono| Channel { gain, balance, mono, ..Channel::default() };
        let (mut peaks, mut levels) = (vec![0.0; 2], vec![0.0; 2]);
        let m = mix(&[a, b], &[ch(1.0, 0.0, true), ch(0.5, 1.0, false)], &mut peaks, &mut levels, 0.0);
        // a en mono: 0.25 a cada lado; b a la mitad y solo a la derecha: 0.1
        assert_eq!(m, vec![0.25, 0.35, 0.25, 0.35]);
        assert_eq!(peaks, vec![0.5, 0.2]);
        assert_eq!(levels, vec![0.25, 0.1]);
    }

    #[test]
    fn ducking_in_the_mix_uses_the_other_source() {
        let voice: Vec<f32> = vec![0.5; 9600];
        let music: Vec<f32> = vec![0.5; 9600];
        let mut parts = vec![voice, music];
        let mut ducks = vec![None, Some((0, Ducker::new(-30.0, 20.0, 1.0, 100.0)))];
        duck(&mut parts, &[Channel::default(); 2], &mut ducks);
        assert_eq!(parts[0][9599], 0.5, "la que manda no cambia");
        assert!((parts[1][9599] - 0.05).abs() < 1e-3, "-20 dB: {}", parts[1][9599]);
    }
}

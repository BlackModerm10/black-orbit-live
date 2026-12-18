//! Un destino de emisión en su propio hilo (MUL-01..03): conectar o escribir en la red nunca frena el
//! reloj de vídeo, y un destino lento o caído no afecta a los demás (criterio de M4).

use std::{
    collections::VecDeque,
    fs::File,
    io::{self, BufWriter, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use log::{info, warn};
use output::{AudioTrack, MkvWriter, Mp4Writer, Publisher, video::{self, Codec}};

/// ~9 s de vídeo y audio: si la red se atasca más que eso se descarta hasta el siguiente fotograma clave.
const QUEUE: usize = 1000;

/// Archivos de replay recién escritos, para `repetir` (REP-07).
pub static SAVED: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub enum Msg {
    Video { data: Vec<u8>, ts_ms: u32, key: bool },
    /// `track`: 0 = la mezcla del destino; las demás solo existen en la grabación (una por fuente).
    Audio { track: usize, data: Vec<u8>, ts_ms: u32 },
    /// Replay Buffer: vuelca lo que tiene en memoria a un archivo.
    Save,
    /// Grabación: en pausa no se escribe nada; al reanudar sigue en el siguiente clave sin hueco en los tiempos.
    Pause(bool),
    /// Grabación: apunta el instante actual con este texto en `<archivo>.marcadores.txt`.
    Marker(String),
}

#[derive(Default, Clone)]
pub struct Stats {
    pub connected: bool,
    pub packets: u64,
    pub keyframes: u64,
    pub bytes: u64,
    pub video_bytes: u64,
    pub audio_frames: u64,
    /// Mensajes descartados porque la cola estaba llena (red más lenta que el bitrate).
    pub dropped: u64,
    /// El mayor retraso de envío del vídeo (ms desde que tocaba enviarlo) desde la última lectura: si crece, la
    /// red no da abasto (MUL-13).
    pub lag_ms: u64,
    pub err: Option<String>,
}

/// Lo que el hilo necesita para presentarse al servidor.
pub struct Meta {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub kbps: u32,
    pub audio_rate: u32,
    pub audio_kbps: u32,
    /// > 0 con un .mkv: Replay Buffer de estos segundos.
    pub replay_secs: u32,
    /// > 0: todo se envía estos segundos más tarde (y la conexión se abre cuando toca).
    pub delay_secs: u32,
    /// Grabación: la ruta sin fecha (para nombrar las partes) y cada cuántos minutos y MB se divide (0 = no).
    pub base: String,
    pub split_minutes: u32,
    pub split_mb: u32,
    pub codec: Codec,
}

/// Entrega los mensajes `delay` después de recibirlos (DEL-01). Termina cuando se cierra la cola y ya se
/// entregó todo: al parar un destino con delay, los espectadores ven también sus últimos segundos.
/// Cada mensaje va con el instante en que se puso en la cola: así se sabe cuánto tarda en salir.
struct Delayed {
    rx: Receiver<(Instant, Msg)>,
    /// En ms; se puede cambiar en directo (`Output::set_delay`).
    delay: Arc<AtomicU64>,
    queue: VecDeque<(Instant, Msg)>,
    open: bool,
    /// «Cortar ya» (DEL-12): lo pendiente se tira y la emisión se cierra.
    cut: Arc<AtomicBool>,
}

impl Iterator for Delayed {
    /// El mensaje y cuánto lleva de retraso sobre cuando tocaba enviarlo.
    type Item = (Duration, Msg);

    fn next(&mut self) -> Option<(Duration, Msg)> {
        loop {
            if self.cut.load(Ordering::Relaxed) {
                return None;
            }
            // leído en cada vuelta: al subirlo la emisión espera; al bajarlo lo acumulado sale de golpe
            let delay = Duration::from_millis(self.delay.load(Ordering::Relaxed));
            if let Some((t, _)) = self.queue.front()
                && t.elapsed() >= delay
            {
                return self.queue.pop_front().map(|(t, m)| (t.elapsed() - delay, m));
            }
            let wait = self.queue.front().map_or(Duration::from_millis(100), |(t, _)| delay.saturating_sub(t.elapsed())).min(Duration::from_millis(100));
            if !self.open {
                if self.queue.is_empty() {
                    return None;
                }
                thread::sleep(wait);
                continue;
            }
            match self.rx.recv_timeout(wait) {
                Ok(m) => self.queue.push_back(m),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => self.open = false,
            }
        }
    }
}

pub struct Output {
    tx: Option<SyncSender<(Instant, Msg)>>,
    pub stats: Arc<Mutex<Stats>>,
    delay: Arc<AtomicU64>,
    cut: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Tras descartar vídeo, el siguiente fotograma útil es un clave.
    waiting_key: bool,
}

impl Output {
    /// `url`: rtmp(s)://…, un archivo .mkv o .mp4 (grabación con todas las pistas) o .h264 (solo vídeo, pruebas).
    /// `tracks`: pistas de audio; RTMP solo lleva la primera. `label` sale en el log.
    pub fn start(url: String, label: String, shown: String, meta: Meta, tracks: Vec<AudioTrack>) -> Self {
        let (tx, rx) = mpsc::sync_channel::<(Instant, Msg)>(QUEUE);
        let stats = Arc::new(Mutex::new(Stats::default()));
        let st = stats.clone();
        let delay = Arc::new(AtomicU64::new(meta.delay_secs as u64 * 1000));
        let thread_delay = delay.clone();
        let cut = Arc::new(AtomicBool::new(false));
        let thread_cut = cut.clone();
        let thread = thread::spawn(move || {
            let r = (|| -> io::Result<()> {
                // las emisiones pasan siempre por la cola de delay (con 0 s no espera) para poder cambiarlo en directo
                let mut msgs: Box<dyn Iterator<Item = (Duration, Msg)>> = if meta.delay_secs > 0 || url.starts_with("rtmp") {
                    if meta.delay_secs > 0 {
                        info!("{label}: delay de {} s; se conecta a {shown} cuando pase", meta.delay_secs);
                    }
                    Box::new(Delayed { rx, delay: thread_delay, queue: VecDeque::new(), open: true, cut: thread_cut })
                } else {
                    Box::new(rx.into_iter().map(|(t, m)| (t.elapsed(), m)))
                };
                let mut msgs = msgs.by_ref().peekable();
                // con delay, la conexión se abre con el primer mensaje que toca enviar: no se tiene abierta sin datos
                if msgs.peek().is_none() {
                    return Ok(());
                }
                let mut sink = if url.starts_with("rtmp://") || url.starts_with("rtmps://") {
                    let mut p = Publisher::connect_codec(&url, meta.codec)?;
                    p.send_metadata(meta.width, meta.height, meta.fps, meta.kbps, meta.audio_rate, meta.audio_kbps)?;
                    Sink::Rtmp(p, tracks[0].config.clone())
                } else if meta.replay_secs > 0 {
                    Sink::Replay(Replay { path: url.clone(), keep_ms: meta.replay_secs * 1000, size: (meta.width, meta.height), tracks, header: Vec::new(), buf: VecDeque::new(), codec: meta.codec })
                } else if msa_core::is_recording(&url) {
                    Sink::Rec(Box::new(Recording::new(url.clone(), &meta, tracks)?))
                } else {
                    Sink::File(BufWriter::new(File::create(&url)?))
                };
                match &sink {
                    Sink::Rtmp(..) => info!("{label}: conectado a {shown}"),
                    Sink::Replay(r) => info!("{label}: últimos {} s en memoria; `guardar` los escribe en {shown} (con la fecha)", r.keep_ms / 1000),
                    _ => info!("{label}: grabando en {shown}"),
                }
                st.lock().unwrap().connected = true;
                for (lag, msg) in msgs {
                    if let Msg::Video { .. } = msg {
                        let mut s = st.lock().unwrap();
                        s.lag_ms = s.lag_ms.max(lag.as_millis() as u64);
                    }
                    if let Sink::Replay(r) = &mut sink {
                        // en memoria: el envío y los contadores son al guardar
                        match msg {
                            Msg::Save => match r.save() {
                                Ok((path, secs)) => {
                                    info!("{label}: guardados {secs:.1} s en {path}");
                                    SAVED.lock().unwrap().push(path);
                                }
                                // un fallo al guardar (disco lleno…) no detiene el replay
                                Err(e) => warn!("{label}: no se pudo guardar: {e}"),
                            },
                            Msg::Pause(_) | Msg::Marker(_) => {}
                            m => r.push(m),
                        }
                        continue;
                    }
                    match msg {
                        Msg::Save => {}
                        Msg::Pause(on) => {
                            if let Sink::Rec(r) = &mut sink {
                                r.pause.set(on);
                                info!("{label}: {}", if on { "grabación en pausa" } else { "grabación reanudada (en el siguiente fotograma clave)" });
                            }
                        }
                        Msg::Marker(text) => {
                            if let Sink::Rec(r) = &mut sink {
                                match r.marker(&text) {
                                    Ok((file, at)) => info!("{label}: marcador en {at} → {file}"),
                                    Err(e) => warn!("{label}: no se pudo guardar el marcador: {e}"),
                                }
                            }
                        }
                        Msg::Video { data, ts_ms, key } => {
                            match &mut sink {
                                Sink::File(f) => f.write_all(&data)?,
                                Sink::Rtmp(p, _) => p.send_video(&data, ts_ms, key)?,
                                Sink::Rec(r) => {
                                    if let Some(part) = r.video(&data, ts_ms as u64, key)? {
                                        info!("{label}: archivo nuevo {part}");
                                    }
                                }
                                Sink::Replay(_) => unreachable!("el replay se atiende antes"),
                            }
                            let mut s = st.lock().unwrap();
                            s.packets += 1;
                            s.keyframes += key as u64;
                            s.bytes += data.len() as u64;
                            s.video_bytes += data.len() as u64;
                        }
                        Msg::Audio { track, data, ts_ms } => {
                            match &mut sink {
                                Sink::Rtmp(p, config) if track == 0 => p.send_audio(config, &data, ts_ms)?,
                                Sink::Rec(r) => r.audio(track, &data, ts_ms as u64)?,
                                _ => continue, // el .h264 no admite audio
                            }
                            let mut s = st.lock().unwrap();
                            s.audio_frames += 1;
                            s.bytes += data.len() as u64;
                        }
                    }
                }
                match sink {
                    Sink::File(mut f) => f.flush()?,
                    // duración e índice para poder saltar; si no se llega aquí el archivo se reproduce igual
                    Sink::Rec(r) => r.finish()?,
                    Sink::Rtmp(..) | Sink::Replay(_) => {}
                }
                Ok(())
            })();
            let mut s = st.lock().unwrap();
            s.connected = false;
            // el aviso lo da quien vigila el destino (con el reintento); aquí solo queda anotado
            if let Err(e) = r {
                log::debug!("{label}: la salida falló: {e}");
                s.err = Some(e.to_string());
            }
        });
        Self { tx: Some(tx), stats, delay, cut, thread: Some(thread), waiting_key: false }
    }

    /// Nunca bloquea: si la cola está llena se descarta (y el vídeo espera al siguiente clave para no corromperse).
    pub fn send(&mut self, msg: Msg) {
        let Some(tx) = &self.tx else { return };
        if let Msg::Video { key, .. } = &msg {
            if self.waiting_key && !key {
                self.stats.lock().unwrap().dropped += 1;
                return;
            }
            self.waiting_key = false;
        }
        match tx.try_send((Instant::now(), msg)) {
            Ok(()) => {}
            Err(TrySendError::Full((_, m))) => {
                self.stats.lock().unwrap().dropped += 1;
                if matches!(m, Msg::Video { .. }) {
                    self.waiting_key = true;
                }
            }
            // el hilo terminó (error ya registrado en stats)
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    /// Pide al Replay Buffer que se guarde, a la grabación que se pause o reanude, o un marcador (sin bloquear).
    pub fn save(&self) -> bool {
        self.request(Msg::Save)
    }

    pub fn request(&self, m: Msg) -> bool {
        self.tx.as_ref().is_some_and(|tx| tx.try_send((Instant::now(), m)).is_ok())
    }

    pub fn failed(&self) -> bool {
        self.stats.lock().unwrap().err.is_some()
    }

    /// Cierra la cola y espera a que se envíe lo pendiente, como mucho `wait`; si la red está atascada
    /// el hilo se abandona (termina solo cuando falle la conexión o al salir del programa).
    /// Cambia el delay en directo: subirlo pausa la emisión lo que se añade; bajarlo envía de golpe lo que ya tocaba.
    pub fn set_delay(&self, secs: u32) {
        self.delay.store(secs as u64 * 1000, Ordering::Relaxed);
    }

    /// «Cortar ya» (DEL-12): al parar no se envía lo que quedaba en el delay.
    pub fn cut(&self) {
        self.cut.store(true, Ordering::Relaxed);
    }

    /// El mayor retraso de envío desde la última vez (y lo pone a 0).
    pub fn take_lag_ms(&self) -> u64 {
        std::mem::take(&mut self.stats.lock().unwrap().lag_ms)
    }

    pub fn stop(mut self, wait: Duration) -> Stats {
        self.tx = None;
        let t = Instant::now();
        if let Some(h) = self.thread.take() {
            while !h.is_finished() && t.elapsed() < wait {
                thread::sleep(Duration::from_millis(10));
            }
            if h.is_finished() {
                let _ = h.join();
            }
        }
        self.stats.lock().unwrap().clone()
    }
}

enum Sink {
    File(BufWriter<File>),
    /// Con el AudioSpecificConfig de la mezcla.
    Rtmp(Publisher, Vec<u8>),
    Rec(Box<Recording>),
    Replay(Replay),
}

/// `<ruta>-<fecha>.<ext>`, sin pisar nunca un archivo que ya exista; crea la carpeta si hace falta.
pub fn dated(url: &str) -> io::Result<String> {
    let (stem, ext) = url.rsplit_once('.').unwrap_or((url, ""));
    let date = crate::diag::timestamp().replace([':', ' '], "-");
    let path = (1..).map(|n| if n == 1 { format!("{stem}-{date}.{ext}") } else { format!("{stem}-{date}-{n}.{ext}") }).find(|p| !std::path::Path::new(p).exists()).unwrap();
    if let Some(dir) = std::path::Path::new(&path).parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    Ok(path)
}

/// Un archivo de grabación, .mkv o .mp4.
enum RecFile {
    Mkv(MkvWriter<BufWriter<File>>),
    Mp4(Mp4Writer<BufWriter<File>>),
}

impl RecFile {
    /// Un .mp4 es siempre H.264 (la app no le pide otro códec).
    fn create(path: &str, size: (u32, u32), tracks: Vec<AudioTrack>, codec: Codec) -> io::Result<Self> {
        let w = BufWriter::new(File::create(path)?);
        Ok(if path.to_lowercase().ends_with(".mp4") { RecFile::Mp4(Mp4Writer::new(w, size.0, size.1, tracks)) } else { RecFile::Mkv(MkvWriter::new(w, size.0, size.1, tracks).with_codec(codec)) })
    }

    fn video(&mut self, d: &[u8], ts: u64, key: bool) -> io::Result<()> {
        match self {
            RecFile::Mkv(m) => m.video(d, ts, key),
            RecFile::Mp4(m) => m.video(d, ts, key),
        }
    }

    fn audio(&mut self, track: usize, d: &[u8], ts: u64) -> io::Result<()> {
        match self {
            RecFile::Mkv(m) => m.audio(track, d, ts),
            RecFile::Mp4(m) => m.audio(track, d, ts),
        }
    }

    /// Duración e índice para poder saltar; si no se llega aquí el archivo se reproduce igual.
    fn finish(self) -> io::Result<()> {
        match self {
            RecFile::Mkv(m) => m.finish()?.flush(),
            RecFile::Mp4(m) => m.finish()?.flush(),
        }
    }
}

/// Lo que puede llegar con retraso tras cambiar de archivo: el audio va unos ms por detrás del vídeo.
const LATE_MS: u64 = 1000;

/// Grabación con pausa (GRA-07), división en partes (GRA-11) y marcadores (GRA-16).
struct Recording {
    base: String,
    path: String,
    size: (u32, u32),
    tracks: Vec<AudioTrack>,
    codec: Codec,
    file: RecFile,
    /// La parte anterior, abierta hasta que pasa `LATE_MS` desde el clave que abrió la nueva (su audio rezagado).
    prev: Option<(RecFile, u64)>,
    /// SPS/PPS del primer clave: el que abre cada parte nueva los necesita delante.
    header: Vec<u8>,
    split_ms: u64,
    split_bytes: u64,
    /// Instante (ya sin pausas) del clave con que empezó la parte y bytes escritos en ella.
    part_start: Option<u64>,
    part_bytes: u64,
    last_ts: u64,
    pause: Pause,
}

impl Recording {
    fn new(path: String, meta: &Meta, tracks: Vec<AudioTrack>) -> io::Result<Self> {
        let size = (meta.width, meta.height);
        Ok(Self {
            base: meta.base.clone(),
            file: RecFile::create(&path, size, tracks.clone(), meta.codec)?,
            path,
            size,
            tracks,
            codec: meta.codec,
            prev: None,
            header: Vec::new(),
            split_ms: meta.split_minutes as u64 * 60_000,
            split_bytes: meta.split_mb as u64 * 1_000_000,
            part_start: None,
            part_bytes: 0,
            last_ts: 0,
            pause: Pause::default(),
        })
    }

    /// Escribe un fotograma; si abre una parte nueva, devuelve su ruta.
    fn video(&mut self, data: &[u8], ts: u64, key: bool) -> io::Result<Option<String>> {
        if key && self.header.is_empty() {
            self.header = video::param_sets(self.codec, data);
        }
        let Some(ts) = self.pause.video(ts, key) else { return Ok(None) };
        self.last_ts = ts;
        if self.prev.as_ref().is_some_and(|(_, at)| ts >= at + LATE_MS) {
            self.prev.take().unwrap().0.finish()?;
        }
        if key {
            match self.part_start {
                None => self.part_start = Some(ts),
                Some(start) if (self.split_ms > 0 && ts - start >= self.split_ms) || (self.split_bytes > 0 && self.part_bytes >= self.split_bytes) => {
                    let path = dated(&self.base)?;
                    let old = std::mem::replace(&mut self.file, RecFile::create(&path, self.size, self.tracks.clone(), self.codec)?);
                    // una parte anterior aún abierta (partes muy cortas) se cierra ya
                    if let Some((p, _)) = self.prev.replace((old, ts)) {
                        p.finish()?;
                    }
                    (self.path, self.part_start, self.part_bytes) = (path.clone(), Some(ts), 0);
                    self.file.video(&[&self.header[..], data].concat(), ts, key)?;
                    self.part_bytes += data.len() as u64;
                    return Ok(Some(path));
                }
                Some(_) => {}
            }
        }
        if self.part_start.is_some() {
            self.part_bytes += data.len() as u64;
        }
        self.file.video(data, ts, key)?;
        Ok(None)
    }

    fn audio(&mut self, track: usize, data: &[u8], ts: u64) -> io::Result<()> {
        let Some(ts) = self.pause.audio(ts) else { return Ok(()) };
        self.part_bytes += data.len() as u64;
        match &mut self.prev {
            // de antes del clave que abrió la parte nueva: va al final de la anterior
            Some((p, at)) if ts < *at => p.audio(track, data, ts),
            _ => self.file.audio(track, data, ts),
        }
    }

    /// Añade `hh:mm:ss.mmm texto` a `<archivo sin extensión>.marcadores.txt`: el instante de la parte en curso.
    fn marker(&self, text: &str) -> io::Result<(String, String)> {
        let ms = self.last_ts.saturating_sub(self.part_start.unwrap_or(self.last_ts));
        let at = format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
        let file = format!("{}.marcadores.txt", self.path.rsplit_once('.').map_or(self.path.as_str(), |p| p.0));
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&file)?;
        writeln!(f, "{at}\t{}", text.trim())?;
        Ok((file, at))
    }

    fn finish(self) -> io::Result<()> {
        if let Some((p, _)) = self.prev {
            p.finish()?;
        }
        self.file.finish()
    }
}

/// Pausa de la grabación: quita del tiempo lo pausado para que el archivo no tenga hueco.
#[derive(Default)]
struct Pause {
    paused: bool,
    /// Reanudada: espera al siguiente clave (antes de él no se puede decodificar).
    waiting: bool,
    /// Milisegundos pausados en total, y el último fotograma escrito (sin restar) con la distancia al anterior.
    shift: u64,
    last: u64,
    step: u64,
    /// El clave con que se reanudó por última vez: el audio de antes es de la pausa.
    resumed_at: u64,
}

impl Pause {
    fn set(&mut self, on: bool) {
        if on {
            (self.paused, self.waiting) = (true, false);
        } else if self.paused {
            (self.paused, self.waiting) = (false, true);
        }
    }

    /// Instante con que se escribe el fotograma, o None si no se escribe.
    fn video(&mut self, ts: u64, key: bool) -> Option<u64> {
        if self.paused || (self.waiting && !key) {
            return None;
        }
        if self.waiting {
            // el primero tras la pausa va un fotograma después del último de antes
            self.shift += ts.saturating_sub(self.last + self.step);
            (self.waiting, self.resumed_at) = (false, ts);
        } else {
            self.step = ts.saturating_sub(self.last).min(1000);
        }
        self.last = ts;
        Some(ts - self.shift)
    }

    fn audio(&self, ts: u64) -> Option<u64> {
        (!self.paused && !self.waiting && ts >= self.resumed_at).then(|| ts.saturating_sub(self.shift))
    }
}

/// Los últimos segundos ya codificados, empezando siempre en un fotograma clave (REP-01..05).
struct Replay {
    path: String,
    keep_ms: u32,
    size: (u32, u32),
    tracks: Vec<AudioTrack>,
    /// SPS/PPS del primer clave: los siguientes pueden no traerlos y el archivo los necesita al principio.
    header: Vec<u8>,
    buf: VecDeque<Msg>,
    codec: Codec,
}

impl Replay {
    fn push(&mut self, m: Msg) {
        if let Msg::Video { data, key: true, .. } = &m
            && self.header.is_empty()
        {
            self.header = video::param_sets(self.codec, data);
        }
        let newest = match &m {
            Msg::Video { ts_ms, .. } => Some(*ts_ms),
            _ => None,
        };
        self.buf.push_back(m);
        // se descarta hasta el último clave que ya queda fuera de la ventana: lo guardado empieza en un clave
        if let Some(newest) = newest {
            let cutoff = newest.saturating_sub(self.keep_ms);
            if let Some(k) = self.buf.iter().rposition(|m| matches!(m, Msg::Video { ts_ms, key: true, .. } if *ts_ms <= cutoff)) {
                self.buf.drain(..k);
            }
        }
    }

    /// Escribe lo que hay en memoria (que sigue ahí: se puede volver a guardar). Devuelve archivo y segundos.
    fn save(&self) -> io::Result<(String, f64)> {
        let stem = self.path.strip_suffix(".mkv").or(self.path.strip_suffix(".MKV")).unwrap_or(&self.path);
        let path = format!("{stem}-{}.mkv", crate::diag::timestamp().replace([':', ' '], "-"));
        if let Some(dir) = std::path::Path::new(&path).parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let tracks = self.tracks.iter().map(|t| AudioTrack { name: t.name.clone(), config: t.config.clone(), rate: t.rate, channels: t.channels }).collect();
        let mut m = MkvWriter::new(BufWriter::new(File::create(&path)?), self.size.0, self.size.1, tracks).with_codec(self.codec);
        let (mut first, mut last) = (None, 0);
        for msg in &self.buf {
            match msg {
                Msg::Video { data, ts_ms, key } => {
                    if first.is_none() {
                        if !key {
                            continue;
                        }
                        first = Some(*ts_ms);
                        m.video(&[&self.header[..], data].concat(), *ts_ms as u64, true)?;
                    } else {
                        m.video(data, *ts_ms as u64, *key)?;
                    }
                    last = *ts_ms;
                }
                Msg::Audio { track, data, ts_ms } => m.audio(*track, data, *ts_ms as u64)?,
                Msg::Save | Msg::Pause(_) | Msg::Marker(_) => {}
            }
        }
        m.finish()?.flush()?;
        Ok((path, (last - first.unwrap_or(last)) as f64 / 1000.0))
    }
}

/// Más retraso que esto al enviar (o un descarte) es que la red no da abasto; menos que `LAG_OK_MS`, que va sobrada.
const LAG_BAD_MS: u64 = 1500;
const LAG_OK_MS: u64 = 300;
/// Segundos sanos seguidos antes de subir un escalón, y de espera tras bajar uno (la cola tarda en vaciarse).
const CALM_SECS: u32 = 10;
const SETTLE_SECS: u32 = 3;

/// Bitrate adaptativo de una emisión (MUL-13): baja un 20 % por escalón, hasta el 40 % del suyo, si la cola de
/// envío se atasca o descarta; sube un 10 % cada 10 s sanos hasta volver al suyo.
#[derive(Clone, Debug)]
pub struct Adaptive {
    pub base: u32,
    pub now: u32,
    calm: u32,
    settle: u32,
}

impl Adaptive {
    pub fn new(base: u32) -> Self {
        Self { base, now: base, calm: 0, settle: 0 }
    }

    pub fn floor(&self) -> u32 {
        self.base * 2 / 5
    }

    /// Al parar: la próxima vez empieza con el suyo.
    pub fn reset(&mut self) {
        *self = Self::new(self.base);
    }

    /// Una vez por segundo con el mayor retraso de envío y si hubo descartes. `true` si cambió el bitrate.
    pub fn second(&mut self, lag_ms: u64, dropped: bool) -> bool {
        let old = self.now;
        self.settle = self.settle.saturating_sub(1);
        if dropped || lag_ms > LAG_BAD_MS {
            self.calm = 0;
            if self.settle == 0 {
                (self.now, self.settle) = ((self.now * 4 / 5).max(self.floor()), SETTLE_SECS);
            }
        } else if lag_ms < LAG_OK_MS {
            self.calm += 1;
            if self.calm >= CALM_SECS && self.now < self.base {
                (self.now, self.calm) = ((self.now + self.base / 10).min(self.base), 0);
            }
        } else {
            self.calm = 0;
        }
        self.now != old
    }
}

/// Reparte el límite de subida (MUL-15). Por codificador: (kbps que quiere, mínimo, emisiones que lo usan,
/// prioridad). Si la suma (kbps × emisiones) pasa del límite, baja antes los de menos prioridad (a igual, el de
/// después), cada uno como mucho hasta su mínimo. Si ni así cabe, se quedan en el mínimo. 0 = sin límite.
pub fn share(limit: u32, items: &[(u32, u32, u32, u8)]) -> Vec<u32> {
    let mut out: Vec<u32> = items.iter().map(|i| i.0).collect();
    if limit == 0 {
        return out;
    }
    let total = |o: &[u32]| o.iter().zip(items).map(|(k, i)| *k as u64 * i.2 as u64).sum::<u64>();
    let mut order: Vec<usize> = (0..items.len()).filter(|&i| items[i].2 > 0).collect();
    order.sort_by_key(|&i| (items[i].3, std::cmp::Reverse(i)));
    for i in order {
        let over = total(&out).saturating_sub(limit as u64);
        if over == 0 {
            break;
        }
        let room = out[i].saturating_sub(items[i].1) as u64;
        out[i] -= over.div_ceil(items[i].2 as u64).min(room) as u32;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_steps_down_to_the_floor_and_back() {
        let mut a = Adaptive::new(6000);
        // red atascada: −20 % y espera 3 s antes del siguiente escalón
        assert!(a.second(2000, false));
        assert_eq!(a.now, 4800);
        assert!(!a.second(2000, false) && !a.second(2000, false), "espera a que la cola se vacíe");
        assert!(a.second(0, true), "un descarte también baja");
        assert_eq!(a.now, 3840);
        for _ in 0..30 {
            a.second(5000, true);
        }
        assert_eq!(a.now, 2400, "nunca por debajo del 40 %");
        // sana: +10 % del suyo cada 10 s
        for _ in 0..9 {
            assert!(!a.second(100, false));
        }
        assert!(a.second(100, false));
        assert_eq!(a.now, 3000);
        // un retraso intermedio no sube ni baja, pero reinicia la cuenta
        for _ in 0..5 {
            a.second(100, false);
        }
        assert!(!a.second(800, false));
        for _ in 0..9 {
            assert!(!a.second(100, false));
        }
        assert!(a.second(100, false));
        for _ in 0..200 {
            a.second(0, false);
        }
        assert_eq!(a.now, 6000, "vuelve al suyo y no pasa");
        a.second(2000, false);
        a.reset();
        assert_eq!(a.now, 6000);
    }

    #[test]
    fn upload_limit_lowers_the_lowest_priority_first() {
        // (quiere, mínimo, emisiones, prioridad)
        let items = [(6000, 2400, 1, 5), (6000, 2400, 1, 0), (4000, 1600, 2, 2)];
        assert_eq!(share(0, &items), [6000, 6000, 4000], "sin límite");
        assert_eq!(share(20_000, &items), [6000, 6000, 4000], "cabe");
        // 20000 en total, límite 17000: sobran 3000, los quita el de prioridad 0
        assert_eq!(share(17_000, &items), [6000, 3000, 4000]);
        // 12000: el de prioridad 0 al mínimo (2400) y el de 2 (que cuenta doble) baja lo que falta
        assert_eq!(share(12_000, &items), [6000, 2400, 1800]);
        // ni con todos al mínimo cabe: todos al mínimo
        assert_eq!(share(1000, &items), [2400, 2400, 1600]);
        // una grabación (0 emisiones) no cuenta ni se baja
        assert_eq!(share(5000, &[(6000, 2400, 1, 0), (20_000, 8000, 0, 0)]), [5000, 20_000]);
    }

    #[test]
    fn delayed_delivers_late_and_drains_on_close() {
        let (tx, rx) = mpsc::sync_channel(10);
        let start = Instant::now();
        let mut d = Delayed { rx, delay: Arc::new(AtomicU64::new(200)), queue: VecDeque::new(), open: true, cut: Arc::default() };
        let sender = thread::spawn(move || {
            for i in 0..3 {
                tx.send((Instant::now(), Msg::Audio { track: 0, data: vec![i], ts_ms: 0 })).unwrap();
                thread::sleep(Duration::from_millis(50));
            }
            // se cierra la cola con mensajes aún pendientes de entregar
        });
        let got: Vec<(u8, u128)> = d.by_ref().map(|(_, m)| match m { Msg::Audio { data, .. } => (data[0], start.elapsed().as_millis()), _ => unreachable!() }).collect();
        sender.join().unwrap();
        assert_eq!(got.iter().map(|g| g.0).collect::<Vec<_>>(), [0, 1, 2]);
        // cada uno ~200 ms después de enviarse (a los 0, 50 y 100 ms)
        for (i, (_, t)) in got.iter().enumerate() {
            let expected = 200 + 50 * i as u128;
            assert!((expected..expected + 60).contains(t), "{got:?}");
        }
    }

    #[test]
    fn delay_can_change_while_running() {
        let (tx, rx) = mpsc::sync_channel(10);
        let delay = Arc::new(AtomicU64::new(0));
        let mut d = Delayed { rx, delay: delay.clone(), queue: VecDeque::new(), open: true, cut: Arc::default() };
        let start = Instant::now();
        let msg = |i| (Instant::now(), Msg::Audio { track: 0, data: vec![i], ts_ms: 0 });
        tx.send(msg(0)).unwrap();
        assert!(d.next().is_some() && start.elapsed() < Duration::from_millis(50), "sin delay pasa al momento");
        delay.store(300, Ordering::Relaxed);
        tx.send(msg(1)).unwrap();
        thread::sleep(Duration::from_millis(100));
        delay.store(0, Ordering::Relaxed); // al bajarlo, lo que esperaba sale ya
        let t = Instant::now();
        assert!(d.next().is_some() && t.elapsed() < Duration::from_millis(150));
    }

    #[test]
    fn replay_keeps_window_from_a_keyframe() {
        let mut r = Replay { path: String::new(), keep_ms: 10_000, size: (2, 2), tracks: Vec::new(), header: Vec::new(), buf: VecDeque::new(), codec: Codec::H264 };
        // 60 FPS durante 30 s, clave cada 2 s, y un AAC cada ~21 ms
        for f in 0..1800u32 {
            let ts_ms = f * 1000 / 60;
            r.push(Msg::Audio { track: 0, data: vec![0], ts_ms });
            r.push(Msg::Video { data: vec![0, 0, 0, 1, 0x65], ts_ms, key: f % 120 == 0 });
        }
        let video: Vec<(u32, bool)> = r.buf.iter().filter_map(|m| match m { Msg::Video { ts_ms, key, .. } => Some((*ts_ms, *key)), _ => None }).collect();
        assert!(video[0].1, "empieza en un clave");
        let span = video.last().unwrap().0 - video[0].0;
        // al menos los 10 s pedidos y como mucho un intervalo de claves más
        assert!((10_000..12_000).contains(&span), "{span}");
    }

    #[test]
    fn pause_removes_the_paused_time() {
        let mut p = Pause::default();
        let ts = |f: u64| f * 1000 / 60;
        let mut written = Vec::new();
        for f in 0..600 {
            match f {
                100 => p.set(true),
                200 => p.set(false), // el siguiente clave es el 240
                _ => {}
            }
            if f == 150 {
                assert_eq!(p.audio(ts(f)), None, "en pausa no se escribe audio");
            }
            if let Some(t) = p.video(ts(f), f % 120 == 0) {
                written.push((f, t));
            }
        }
        assert_eq!(written.len(), 100 + 360);
        assert_eq!(written[100].0, 240, "sigue en el clave");
        // sin hueco: cada fotograma a 16–17 ms del anterior, también al reanudar
        assert!(written.windows(2).all(|w| (16..=17).contains(&(w[1].1 - w[0].1))), "{written:?}");
        let (f, t) = written[200];
        assert_eq!(p.audio(ts(f)), Some(t), "el audio se mueve igual que el vídeo");
        assert_eq!(p.audio(ts(239)), None, "el audio de antes del clave de reanudar es de la pausa");
    }

    #[test]
    fn splits_on_keyframes_without_losing_packets() {
        let dir = std::env::temp_dir().join(format!("bol-dividir-{}", std::process::id()));
        let base = dir.join("rec.mkv").to_string_lossy().into_owned();
        let meta = Meta { width: 64, height: 64, fps: 60, kbps: 1000, audio_rate: 48_000, audio_kbps: 160, replay_secs: 0, delay_secs: 0, base: base.clone(), split_minutes: 0, split_mb: 0, codec: Codec::H264 };
        let tracks = vec![AudioTrack { name: "Mezcla".into(), config: vec![0x11, 0x90], rate: 48_000, channels: 2 }];
        let mut r = Recording::new(dated(&base).unwrap(), &meta, tracks).unwrap();
        r.split_ms = 4000;
        let key = [0u8, 0, 0, 1, 0x67, 0x64, 0, 0x1f, 0, 0, 0, 1, 0x68, 0xee, 0, 0, 0, 1, 0x65, 1, 2, 3];
        let mut parts = 1;
        for f in 0..600u64 {
            let ts = f * 1000 / 60;
            let k = f % 120 == 0;
            parts += r.video(if k { &key } else { &[0, 0, 0, 1, 0x41, 9] }, ts, k).unwrap().is_some() as u32;
            // el audio llega ~33 ms por detrás del vídeo: el de justo antes de un corte va a la parte anterior
            r.audio(0, &[7; 4], ts.saturating_sub(33)).unwrap();
            if f == 300 {
                let (file, at) = r.marker("jugada").unwrap();
                assert_eq!(at, "00:00:01.000");
                assert_eq!(std::fs::read_to_string(file).unwrap(), "00:00:01.000\tjugada\n");
            }
        }
        r.finish().unwrap();
        assert_eq!(parts, 3, "a los 4 y a los 8 s");
        let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "mkv")).collect();
        files.sort();
        assert_eq!(files.len(), 3);
        let (mut video, mut audio) = (0, 0);
        for f in &files {
            let mut m = output::MkvReader::new(std::io::BufReader::new(File::open(f).unwrap())).unwrap();
            let mut first = true;
            while let Some(b) = m.next_block().unwrap() {
                if b.track == 1 {
                    assert!(!first || (b.key && b.ts_ms == 0), "cada parte empieza en un clave, en 0");
                    first = false;
                    video += 1;
                } else {
                    audio += 1;
                }
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((video, audio), (600, 600), "ningún paquete perdido");
    }
}

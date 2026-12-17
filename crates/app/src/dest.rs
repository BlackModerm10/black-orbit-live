//! Un destino de emisión en su propio hilo (MUL-01..03): conectar o escribir en la red nunca frena el
//! reloj de vídeo, y un destino lento o caído no afecta a los demás (criterio de M4).

use std::{
    collections::VecDeque,
    fs::File,
    io::{self, BufWriter, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use log::{info, warn};
use output::{AudioTrack, MkvWriter, Mp4Writer, Publisher};

/// ~9 s de vídeo y audio: si la red se atasca más que eso se descarta hasta el siguiente fotograma clave.
const QUEUE: usize = 1000;

pub enum Msg {
    Video { data: Vec<u8>, ts_ms: u32, key: bool },
    /// `track`: 0 = la mezcla del destino; las demás solo existen en la grabación (una por fuente).
    Audio { track: usize, data: Vec<u8>, ts_ms: u32 },
    /// Replay Buffer: vuelca lo que tiene en memoria a un archivo.
    Save,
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
}

/// Entrega los mensajes `delay` después de recibirlos (DEL-01). Termina cuando se cierra la cola y ya se
/// entregó todo: al parar un destino con delay, los espectadores ven también sus últimos segundos.
struct Delayed {
    rx: Receiver<Msg>,
    /// En ms; se puede cambiar en directo (`Output::set_delay`).
    delay: Arc<AtomicU64>,
    queue: VecDeque<(Instant, Msg)>,
    open: bool,
}

impl Iterator for Delayed {
    type Item = Msg;

    fn next(&mut self) -> Option<Msg> {
        loop {
            // leído en cada vuelta: al subirlo la emisión espera; al bajarlo lo acumulado sale de golpe
            let delay = Duration::from_millis(self.delay.load(Ordering::Relaxed));
            if let Some((t, _)) = self.queue.front()
                && t.elapsed() >= delay
            {
                return self.queue.pop_front().map(|(_, m)| m);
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
                Ok(m) => self.queue.push_back((Instant::now(), m)),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => self.open = false,
            }
        }
    }
}

pub struct Output {
    tx: Option<SyncSender<Msg>>,
    pub stats: Arc<Mutex<Stats>>,
    delay: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
    /// Tras descartar vídeo, el siguiente fotograma útil es un clave.
    waiting_key: bool,
}

impl Output {
    /// `url`: rtmp(s)://…, un archivo .mkv o .mp4 (grabación con todas las pistas) o .h264 (solo vídeo, pruebas).
    /// `tracks`: pistas de audio; RTMP solo lleva la primera. `label` sale en el log.
    pub fn start(url: String, label: String, shown: String, meta: Meta, tracks: Vec<AudioTrack>) -> Self {
        let (tx, rx) = mpsc::sync_channel::<Msg>(QUEUE);
        let stats = Arc::new(Mutex::new(Stats::default()));
        let st = stats.clone();
        let delay = Arc::new(AtomicU64::new(meta.delay_secs as u64 * 1000));
        let thread_delay = delay.clone();
        let thread = thread::spawn(move || {
            let r = (|| -> io::Result<()> {
                // las emisiones pasan siempre por la cola de delay (con 0 s no espera) para poder cambiarlo en directo
                let mut msgs: Box<dyn Iterator<Item = Msg>> = if meta.delay_secs > 0 || url.starts_with("rtmp") {
                    if meta.delay_secs > 0 {
                        info!("{label}: delay de {} s; se conecta a {shown} cuando pase", meta.delay_secs);
                    }
                    Box::new(Delayed { rx, delay: thread_delay, queue: VecDeque::new(), open: true })
                } else {
                    Box::new(rx.into_iter())
                };
                let mut msgs = msgs.by_ref().peekable();
                // con delay, la conexión se abre con el primer mensaje que toca enviar: no se tiene abierta sin datos
                if msgs.peek().is_none() {
                    return Ok(());
                }
                let mut sink = if url.starts_with("rtmp://") || url.starts_with("rtmps://") {
                    let mut p = Publisher::connect(&url)?;
                    p.send_metadata(meta.width, meta.height, meta.fps, meta.kbps, meta.audio_rate, meta.audio_kbps)?;
                    Sink::Rtmp(p, tracks[0].config.clone())
                } else if meta.replay_secs > 0 {
                    Sink::Replay(Replay { path: url.clone(), keep_ms: meta.replay_secs * 1000, size: (meta.width, meta.height), tracks, header: Vec::new(), buf: VecDeque::new() })
                } else if url.to_lowercase().ends_with(".mp4") {
                    Sink::Mp4(Mp4Writer::new(BufWriter::new(File::create(&url)?), meta.width, meta.height, tracks))
                } else if url.to_lowercase().ends_with(".mkv") {
                    Sink::Mkv(MkvWriter::new(BufWriter::new(File::create(&url)?), meta.width, meta.height, tracks))
                } else {
                    Sink::File(BufWriter::new(File::create(&url)?))
                };
                match &sink {
                    Sink::Rtmp(..) => info!("{label}: conectado a {shown}"),
                    Sink::Replay(r) => info!("{label}: últimos {} s en memoria; `guardar` los escribe en {shown} (con la fecha)", r.keep_ms / 1000),
                    _ => info!("{label}: grabando en {shown}"),
                }
                st.lock().unwrap().connected = true;
                for msg in msgs {
                    if let Sink::Replay(r) = &mut sink {
                        // en memoria: el envío y los contadores son al guardar
                        match msg {
                            Msg::Save => match r.save() {
                                Ok((path, secs)) => info!("{label}: guardados {secs:.1} s en {path}"),
                                // un fallo al guardar (disco lleno…) no detiene el replay
                                Err(e) => warn!("{label}: no se pudo guardar: {e}"),
                            },
                            m => r.push(m),
                        }
                        continue;
                    }
                    match msg {
                        Msg::Save => {}
                        Msg::Video { data, ts_ms, key } => {
                            match &mut sink {
                                Sink::File(f) => f.write_all(&data)?,
                                Sink::Rtmp(p, _) => p.send_video(&data, ts_ms, key)?,
                                Sink::Mkv(m) => m.video(&data, ts_ms as u64, key)?,
                                Sink::Mp4(m) => m.video(&data, ts_ms as u64, key)?,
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
                                Sink::Mkv(m) => m.audio(track, &data, ts_ms as u64)?,
                                Sink::Mp4(m) => m.audio(track, &data, ts_ms as u64)?,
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
                    Sink::Mkv(m) => m.finish()?.flush()?,
                    Sink::Mp4(m) => m.finish()?.flush()?,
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
        Self { tx: Some(tx), stats, delay, thread: Some(thread), waiting_key: false }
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
        match tx.try_send(msg) {
            Ok(()) => {}
            Err(TrySendError::Full(m)) => {
                self.stats.lock().unwrap().dropped += 1;
                if matches!(m, Msg::Video { .. }) {
                    self.waiting_key = true;
                }
            }
            // el hilo terminó (error ya registrado en stats)
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    /// Pide al Replay Buffer que se guarde (sin bloquear).
    pub fn save(&self) -> bool {
        self.tx.as_ref().is_some_and(|tx| tx.try_send(Msg::Save).is_ok())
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
    Mkv(MkvWriter<BufWriter<File>>),
    Mp4(Mp4Writer<BufWriter<File>>),
    Replay(Replay),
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
}

impl Replay {
    fn push(&mut self, m: Msg) {
        if let Msg::Video { data, key: true, .. } = &m
            && self.header.is_empty()
        {
            for nal in output::flv::nal_units(data) {
                if matches!(output::flv::nal_type(nal), output::flv::NAL_SPS | output::flv::NAL_PPS) {
                    self.header.extend_from_slice(&[0, 0, 0, 1]);
                    self.header.extend_from_slice(nal);
                }
            }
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
        let mut m = MkvWriter::new(BufWriter::new(File::create(&path)?), self.size.0, self.size.1, tracks);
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
                Msg::Save => {}
            }
        }
        m.finish()?.flush()?;
        Ok((path, (last - first.unwrap_or(last)) as f64 / 1000.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_delivers_late_and_drains_on_close() {
        let (tx, rx) = mpsc::sync_channel(10);
        let start = Instant::now();
        let mut d = Delayed { rx, delay: Arc::new(AtomicU64::new(200)), queue: VecDeque::new(), open: true };
        let sender = thread::spawn(move || {
            for i in 0..3 {
                tx.send(Msg::Audio { track: 0, data: vec![i], ts_ms: 0 }).unwrap();
                thread::sleep(Duration::from_millis(50));
            }
            // se cierra la cola con mensajes aún pendientes de entregar
        });
        let got: Vec<(u8, u128)> = d.by_ref().map(|m| match m { Msg::Audio { data, .. } => (data[0], start.elapsed().as_millis()), _ => unreachable!() }).collect();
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
        let mut d = Delayed { rx, delay: delay.clone(), queue: VecDeque::new(), open: true };
        let start = Instant::now();
        let msg = |i| Msg::Audio { track: 0, data: vec![i], ts_ms: 0 };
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
        let mut r = Replay { path: String::new(), keep_ms: 10_000, size: (2, 2), tracks: Vec::new(), header: Vec::new(), buf: VecDeque::new() };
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
}

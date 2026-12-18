//! Vídeo o audio de un archivo: Media Foundation decodifica (MP4, MOV, MKV, MP3, WAV… lo que sepa Windows),
//! convierte el vídeo a BGRA y el audio a 48 kHz estéreo float, y aquí se reproduce a su velocidad real.
//! shortcut: como la webcam, el vídeo pasa por CPU (BGRA) y se sube a la GPU; el camino D3D/NV12 queda para
//! cuando un vídeo 4K pese de verdad.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Media::MediaFoundation::*,
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, StructuredStorage::PROPVARIANT},
    },
    core::{GUID, HSTRING, Result},
};

use crate::webcam::{copy_rows, unpack};

const ANY: u32 = MF_SOURCE_READER_ANY_STREAM.0 as u32;
const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
/// El audio se entrega un poco antes de su hora: el mezclador lo lee a su ritmo y así nunca se queda sin muestras.
const AUDIO_LEAD: Duration = Duration::from_millis(80);
/// Más de 1 s esperando en la cola de audio: nadie lo está leyendo (fuente «multimedia» quitada); se tira lo viejo.
const AUDIO_MAX: usize = 48_000 * 2;

/// Mandos y estado de un archivo que suena: los lee la ventana y los cambia el motor sin esperar al hilo.
#[derive(Default)]
pub struct MediaControl {
    pub paused: AtomicBool,
    /// Posición a la que saltar en ms (-1: ninguna); se atiende antes del siguiente fotograma.
    seek_ms: AtomicI64,
    /// Archivos que saltar en la lista (+1 siguiente, -1 anterior); se atiende como `seek_ms`.
    skip: AtomicI64,
    pub pos_ms: AtomicU64,
    pub dur_ms: AtomicU64,
    /// Puesto en la lista del archivo que suena (en el orden en que suena).
    pub item: AtomicU64,
}

impl MediaControl {
    pub fn seek(&self, ms: u64) {
        self.seek_ms.store(ms as i64, Ordering::Relaxed);
    }

    /// Al siguiente (`1`) o al anterior (`-1`) de la lista; da la vuelta en los extremos.
    pub fn skip(&self, delta: i64) {
        self.skip.fetch_add(delta, Ordering::Relaxed);
    }
}

/// Baraja `v` (Fisher-Yates con xorshift): para el orden aleatorio no hace falta más.
pub fn shuffle(v: &mut [usize]) {
    let mut x = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1;
    for i in (1..v.len()).rev() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.swap(i, (x % (i as u64 + 1)) as usize);
    }
}

/// Un archivo reproduciéndose en su propio hilo. Se para al soltarlo.
pub struct MediaFile {
    pub size: Option<(u32, u32)>,
    pub has_audio: bool,
    pub control: Arc<MediaControl>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MediaFile {
    /// `on_frame(ancho, alto, BGRA de arriba abajo)` con cada fotograma a su hora; el audio (48 kHz estéreo
    /// intercalado) se añade a `audio`. Los archivos de `paths` suenan uno tras otro (en orden aleatorio con
    /// `shuffle`); con `repeat`, al acabar el último se vuelve al primero; si no, se queda en el último fotograma.
    /// Con `paused` se abre sin avanzar (un stinger precargado espera así a su transición).
    pub fn start(paths: Vec<String>, repeat: bool, shuffle: bool, paused: bool, audio: Arc<Mutex<VecDeque<f32>>>, on_frame: impl FnMut(u32, u32, &[u8]) + Send + 'static) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let s = stop.clone();
        let control = Arc::new(MediaControl { seek_ms: AtomicI64::new(-1), paused: AtomicBool::new(paused), ..Default::default() });
        let c = control.clone();
        let mut order: Vec<usize> = (0..paths.len()).collect();
        if shuffle {
            self::shuffle(&mut order);
        }
        let thread = thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let _ = unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) };
            // el primero que abra: uno roto al principio de una lista no la deja en negro
            let mut first = Err(windows::core::Error::new(windows::Win32::Foundation::E_INVALIDARG, "la lista está vacía"));
            for (k, &i) in order.iter().enumerate() {
                first = open(&paths[i]).map(|r| (r, k));
                match &first {
                    Ok(_) => break,
                    Err(e) if order.len() > 1 => log::warn!("{}: no se pudo abrir ({e}); se salta", paths[i]),
                    Err(_) => {}
                }
            }
            if let Ok((_, k)) = &first {
                order.rotate_left(*k);
            }
            match first.map(|(r, _)| r) {
                Ok(r) => {
                    let _ = tx.send(Ok((r.size, r.has_audio)));
                    c.dur_ms.store(r.dur_ms, Ordering::Relaxed);
                    play(r, &paths, order, (repeat, shuffle), &s, &c, &audio, on_frame);
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                }
            }
        });
        let (size, has_audio) = rx.recv().map_err(|_| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))??;
        Ok(Self { size, has_audio, control, stop, thread: Some(thread) })
    }
}

impl Drop for MediaFile {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Reader {
    reader: IMFSourceReader,
    size: Option<(u32, u32)>,
    has_audio: bool,
    dur_ms: u64,
}

fn open(path: &str) -> Result<Reader> {
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.unwrap();
        // el lector convierte YUV → RGB32 él solo
        attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attrs)?;
        let _ = reader.SetStreamSelection(ANY, false);
        let video = (|| -> Result<(u32, u32)> {
            reader.SetStreamSelection(VIDEO, true)?;
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(VIDEO, None, &t)?;
            Ok(unpack(reader.GetCurrentMediaType(VIDEO)?.GetUINT64(&MF_MT_FRAME_SIZE)?))
        })();
        if video.is_err() {
            let _ = reader.SetStreamSelection(VIDEO, false);
        }
        let audio = (|| -> Result<()> {
            reader.SetStreamSelection(AUDIO, true)?;
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
            t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
            t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
            t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32)?;
            t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 8)?;
            t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48_000 * 8)?;
            reader.SetCurrentMediaType(AUDIO, None, &t)
        })();
        if audio.is_err() {
            let _ = reader.SetStreamSelection(AUDIO, false);
        }
        if video.is_err() && audio.is_err() {
            return Err(windows::core::Error::new(windows::Win32::Foundation::E_FAIL, "el archivo no tiene vídeo ni audio que Windows sepa leer"));
        }
        let source = MF_SOURCE_READER_MEDIASOURCE.0 as u32;
        // un MP4 fragmentado (las grabaciones de esta app) no la trae: se sabe al acabar la primera vuelta
        let dur_ms = reader.GetPresentationAttribute(source, &MF_PD_DURATION).ok().and_then(|v| u64::try_from(&v).ok()).map_or(0, |d| d / 10_000);
        Ok(Reader { reader, size: video.ok(), has_audio: audio.is_ok(), dur_ms })
    }
}

/// Duerme hasta `t` en trozos cortos para enterarse a tiempo de la parada. false = hay que parar.
fn sleep_until(t: Instant, stop: &AtomicBool) -> bool {
    loop {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let now = Instant::now();
        if now >= t {
            return true;
        }
        thread::sleep((t - now).min(Duration::from_millis(20)));
    }
}

#[allow(clippy::too_many_arguments)]
fn play(mut r: Reader, paths: &[String], mut order: Vec<usize>, (repeat, shuffled): (bool, bool), stop: &AtomicBool, control: &MediaControl, audio: &Mutex<VecDeque<f32>>, mut on_frame: impl FnMut(u32, u32, &[u8])) {
    let mut px = Vec::new();
    let mut origin = Instant::now();
    let (mut ended, mut end_ts) = (0usize, 0i64);
    let mut major: Vec<(u32, GUID)> = Vec::new();
    // puesto en `order` del archivo que suena
    let mut pos = 0usize;
    let mut path = paths[order[0]].as_str();
    while !stop.load(Ordering::Relaxed) {
        let skip = control.skip.swap(0, Ordering::Relaxed);
        if skip != 0 {
            // siguiente/anterior: desde el principio de ese archivo, con el reloj de ahora
            let to = (pos as i64 + skip).rem_euclid(order.len() as i64) as usize;
            match open(&paths[order[to]]) {
                Ok(n) => (r, pos, path) = (n, to, paths[order[to]].as_str()),
                Err(e) => log::warn!("{}: no se pudo abrir ({e})", paths[order[to]]),
            }
            (origin, ended, end_ts) = (Instant::now(), 0, 0);
            major.clear();
            audio.lock().unwrap().clear();
            control.pos_ms.store(0, Ordering::Relaxed);
            control.dur_ms.store(r.dur_ms, Ordering::Relaxed);
            control.item.store(pos as u64, Ordering::Relaxed);
            continue;
        }
        let seek = control.seek_ms.swap(-1, Ordering::Relaxed);
        if seek >= 0 {
            // el lector salta al fotograma clave anterior: lo que quede antes llega tarde y se salta solo
            if let Err(e) = unsafe { r.reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(seek * 10_000)) } {
                log::warn!("{path}: no se pudo ir a {} s ({e})", seek / 1000);
            }
            (origin, ended, end_ts) = (Instant::now() - Duration::from_millis(seek as u64), 0, 0);
            audio.lock().unwrap().clear();
            control.pos_ms.store(seek as u64, Ordering::Relaxed);
        }
        if control.paused.load(Ordering::Relaxed) {
            // en pausa el reloj del archivo no avanza: al seguir, todo llega a su hora
            let t = Instant::now();
            while control.paused.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) && control.seek_ms.load(Ordering::Relaxed) < 0 {
                thread::sleep(Duration::from_millis(20));
            }
            origin += t.elapsed();
            continue;
        }
        let (mut idx, mut flags, mut ts, mut sample) = (0u32, 0u32, 0i64, None);
        if let Err(e) = unsafe { r.reader.ReadSample(ANY, 0, Some(&mut idx), Some(&mut flags), Some(&mut ts), Some(&mut sample)) } {
            log::warn!("{path}: error al leer ({e})");
            return;
        }
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            log::warn!("{path}: error al decodificar");
            return;
        }
        if let Some(s) = &sample {
            end_ts = end_ts.max(ts + unsafe { s.GetSampleDuration() }.unwrap_or(0));
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            ended += 1;
            if ended < r.size.is_some() as usize + r.has_audio as usize {
                continue;
            }
            if control.dur_ms.load(Ordering::Relaxed) == 0 {
                control.dur_ms.store(end_ts.max(0) as u64 / 10_000, Ordering::Relaxed);
            }
            let next = if pos + 1 < order.len() { Some(pos + 1) } else { repeat.then_some(0) };
            let Some(next) = next else {
                // la capa se queda con el último fotograma hasta que se pida volver a empezar, ir a otro punto u otro archivo
                while !stop.load(Ordering::Relaxed) && control.seek_ms.load(Ordering::Relaxed) < 0 && control.skip.load(Ordering::Relaxed) == 0 {
                    thread::sleep(Duration::from_millis(50));
                }
                continue;
            };
            // el siguiente (u otra vuelta: se reabre, más simple que buscar el principio) y el reloj sigue donde acabó
            let at = origin + Duration::from_nanos(end_ts.max(0) as u64 * 100);
            if !sleep_until(at, stop) {
                return;
            }
            if next == 0 && shuffled && order.len() > 2 {
                // otra vuelta en otro orden, sin repetir seguido el que acaba de sonar
                let last = order[pos];
                shuffle(&mut order);
                if order[0] == last {
                    order.swap(0, 1);
                }
            }
            // uno que no abre (borrado, dañado) se salta: la lista sigue con el siguiente que sí
            let Some((n, at_pos)) = (0..order.len()).map(|k| (next + k) % order.len()).filter(|&i| i >= next || repeat).find_map(|i| match open(&paths[order[i]]) {
                Ok(n) => Some((n, i)),
                Err(e) => {
                    log::warn!("{}: no se pudo abrir ({e}); se salta", paths[order[i]]);
                    None
                }
            }) else {
                return;
            };
            (r, pos, path) = (n, at_pos, paths[order[at_pos]].as_str());
            (origin, ended, end_ts) = (at, 0, 0);
            major.clear();
            control.dur_ms.store(r.dur_ms, Ordering::Relaxed);
            control.item.store(pos as u64, Ordering::Relaxed);
            continue;
        }
        let Some(sample) = sample else { continue };
        let kind = match major.iter().find(|m| m.0 == idx) {
            Some(m) => m.1,
            None => {
                let g = unsafe { r.reader.GetCurrentMediaType(idx).and_then(|t| t.GetGUID(&MF_MT_MAJOR_TYPE)) }.unwrap_or_default();
                major.push((idx, g));
                g
            }
        };
        let due = origin + Duration::from_nanos(ts.max(0) as u64 * 100);
        control.pos_ms.store(ts.max(0) as u64 / 10_000, Ordering::Relaxed);
        if kind == MFMediaType_Audio {
            if !sleep_until(due.checked_sub(AUDIO_LEAD).unwrap_or(due), stop) {
                return;
            }
            push_audio(&sample, audio);
        } else if let Some((w, h)) = r.size {
            if !sleep_until(due, stop) {
                return;
            }
            // muy atrasado (el PC iba justo): se salta el fotograma para alcanzar al audio
            if Instant::now().duration_since(due) > Duration::from_millis(50) {
                continue;
            }
            let ty = unsafe { r.reader.GetCurrentMediaType(idx) };
            let (w, h) = ty.as_ref().ok().and_then(|t| unsafe { t.GetUINT64(&MF_MT_FRAME_SIZE) }.ok()).map(unpack).unwrap_or((w, h));
            // sin el dato, RGB32 se supone de abajo arriba (lo que dice Media Foundation por defecto)
            let bottom_up = ty.ok().and_then(|t| unsafe { t.GetUINT32(&MF_MT_DEFAULT_STRIDE) }.ok()).is_none_or(|s| (s as i32) < 0);
            if copy_rows(&sample, w, h, &mut px, bottom_up).is_ok() {
                on_frame(w, h, &px);
            }
        }
    }
}

fn push_audio(sample: &IMFSample, audio: &Mutex<VecDeque<f32>>) {
    unsafe {
        let Ok(buf) = sample.ConvertToContiguousBuffer() else { return };
        let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
        if buf.Lock(&mut p, None, Some(&mut len)).is_err() {
            return;
        }
        let pcm = std::slice::from_raw_parts(p as *const f32, len as usize / 4);
        let mut q = audio.lock().unwrap();
        q.extend(pcm);
        if q.len() > AUDIO_MAX {
            let extra = q.len() - AUDIO_MAX;
            q.drain(..extra);
        }
        drop(q);
        let _ = buf.Unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_file_in_a_playlist_is_skipped() {
        // 1 s de silencio en WAV de 16 bits, 48 kHz estéreo
        let (rate, n) = (48_000u32, 48_000u32);
        let data = n * 4;
        let mut wav = [&b"RIFF"[..], &(36 + data).to_le_bytes(), b"WAVEfmt ", &16u32.to_le_bytes(), &1u16.to_le_bytes(), &2u16.to_le_bytes(), &rate.to_le_bytes(), &(rate * 4).to_le_bytes(), &4u16.to_le_bytes(), &16u16.to_le_bytes(), b"data", &data.to_le_bytes()].concat();
        wav.resize(wav.len() + data as usize, 0);
        let p = std::env::temp_dir().join(format!("msa-lista-{}.wav", std::process::id()));
        std::fs::write(&p, wav).unwrap();
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE).unwrap() };
        let audio = Arc::new(Mutex::new(VecDeque::new()));
        let m = MediaFile::start(vec!["no/existe.wav".into(), p.to_string_lossy().into_owned()], false, false, false, audio.clone(), |_, _, _| {});
        assert!(m.is_ok(), "la lista sigue con el que sí abre");
        let t = Instant::now();
        while audio.lock().unwrap().is_empty() && t.elapsed() < Duration::from_secs(3) {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!audio.lock().unwrap().is_empty(), "suena el segundo archivo");
        drop(m);
        let _ = std::fs::remove_file(p);
    }
}

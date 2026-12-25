//! Webcam con Media Foundation (FUE-05): el lector de Windows decodifica (MJPG/YUY2/NV12) y convierte a BGRA.
//! Con el procesado de vídeo avanzado: medido con una cámara MJPG a 1280×960 y 30 FPS, 13–15 % de un núcleo y los
//! 30 FPS, frente a 21 % y ~24 FPS con el sencillo.
//! shortcut: la conversión a BGRA y la subida a la GPU siguen en la CPU; el camino todo-GPU (lector con D3D y NV12)
//! queda para cuando se mida en PC débiles.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

use windows::{
    Win32::{
        Foundation::E_FAIL,
        Media::MediaFoundation::*,
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree},
    },
    core::{Error, Interface, PWSTR, Result},
};

const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

fn devices() -> Result<Vec<(IMFActivate, String)>> {
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.unwrap();
        attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
        let mut arr: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut n = 0u32;
        MFEnumDeviceSources(&attrs, &mut arr, &mut n)?;
        let list: Vec<IMFActivate> = (0..n as usize).filter_map(|i| (*arr.add(i)).take()).collect();
        CoTaskMemFree(Some(arr as _));
        Ok(list
            .into_iter()
            .map(|a| {
                let (mut name, mut len) = (PWSTR::null(), 0);
                let s = match a.GetAllocatedString(&MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, &mut name, &mut len) {
                    Ok(()) => {
                        let s = name.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(name.0 as _));
                        s
                    }
                    Err(_) => "cámara sin nombre".into(),
                };
                (a, s)
            })
            .collect())
    }
}

/// Nombres de las cámaras conectadas. Requiere MFStartup.
pub fn list_cameras() -> Result<Vec<String>> {
    Ok(devices()?.into_iter().map(|(_, n)| n).collect())
}

/// Una cámara leyéndose en su propio hilo.
pub struct Webcam {
    pub name: String,
    pub size: (u32, u32),
    pub fps: f32,
    /// Modos que da la cámara (ancho, alto, FPS), sin repetir, de mayor a menor.
    pub modes: Vec<(u32, u32, u32)>,
    /// Todas las cámaras conectadas al abrirla (para elegir otra).
    pub cameras: Vec<String>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Webcam {
    /// Abre la primera cámara cuyo nombre contiene `filter` (o la primera, sin filtro), en el modo `mode`
    /// (ancho, alto, FPS) si lo tiene; si no, a ~720p y ≥ 25 FPS si puede.
    /// `on_frame(ancho, alto, píxeles BGRA de arriba abajo, alfa a 255)`.
    pub fn start(filter: Option<&str>, mode: Option<[u32; 3]>, on_frame: impl FnMut(u32, u32, &[u8]) + Send + 'static) -> Result<Self> {
        let filter = filter.map(str::to_lowercase);
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let s = stop.clone();
        let thread = thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            // si una cámara no se deja abrir con el procesado avanzado, con el sencillo
            match open(filter.as_deref(), mode, true).or_else(|e| {
                log::info!("webcam: sin procesado avanzado ({}); con el sencillo", e.message());
                open(filter.as_deref(), mode, false)
            }) {
                Ok((reader, source, info)) => {
                    let _ = tx.send(Ok(info));
                    read_loop(&reader, &s, on_frame);
                    let _ = unsafe { source.Shutdown() };
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                }
            }
        });
        let (name, size, fps, modes, cameras) = rx.recv().map_err(|_| Error::from(E_FAIL))??;
        Ok(Self { name, size, fps, modes, cameras, stop, thread: Some(thread) })
    }
}

impl Drop for Webcam {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

type Opened = (IMFSourceReader, IMFMediaSource, (String, (u32, u32), f32, Vec<(u32, u32, u32)>, Vec<String>));

/// El modo a usar: el pedido (mismo tamaño, FPS más cercanos) o, sin él o si no lo hay, el más cercano a 1280 de
/// ancho con ≥ 25 FPS (720p es lo habitual para streaming). `modes` son (ancho, alto, FPS).
fn pick_mode(modes: &[(u32, u32, f32)], want: Option<[u32; 3]>) -> Option<usize> {
    if let Some([w, h, f]) = want
        && let Some(i) = (0..modes.len()).filter(|&i| (modes[i].0, modes[i].1) == (w, h)).min_by(|&a, &b| (modes[a].2 - f as f32).abs().total_cmp(&(modes[b].2 - f as f32).abs()))
    {
        return Some(i);
    }
    (0..modes.len()).filter(|&i| modes[i].0 <= 1920).max_by_key(|&i| (modes[i].2 >= 25.0, -(modes[i].0 as i64 - 1280).abs(), modes[i].2 as i64))
}

fn open(filter: Option<&str>, mode: Option<[u32; 3]>, advanced: bool) -> Result<Opened> {
    let all = devices()?;
    let cameras = all.iter().map(|(_, n)| n.clone()).collect();
    let (activate, name) = all
        .into_iter()
        .find(|(_, n)| filter.is_none_or(|f| n.to_lowercase().contains(f)))
        .ok_or_else(|| Error::new(E_FAIL, "no hay ninguna cámara (o ninguna coincide con el nombre pedido)"))?;
    unsafe {
        let source: IMFMediaSource = activate.ActivateObject()?;
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.unwrap();
        // decodifica y convierte a BGRA; el avanzado gasta menos y no pierde fotogramas (ver arriba)
        if advanced {
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        } else {
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        }
        let reader = MFCreateSourceReaderFromMediaSource(&source, &attrs)?;

        let mut native = Vec::new();
        for i in 0.. {
            let Ok(t) = reader.GetNativeMediaType(STREAM, i) else { break };
            let (w, h) = unpack(t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0));
            let (num, den) = unpack(t.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(0));
            native.push((t, (w, h, if den == 0 { 0.0 } else { num as f32 / den as f32 })));
        }
        let info: Vec<_> = native.iter().map(|n| n.1).collect();
        if let Some(i) = pick_mode(&info, mode) {
            reader.SetCurrentMediaType(STREAM, None, &native[i].0)?;
        }
        // el mismo modo sale una vez por formato (MJPG, YUY2…): al usuario solo le importa tamaño y FPS
        let mut modes: Vec<(u32, u32, u32)> = info.iter().map(|m| (m.0, m.1, m.2.round() as u32)).filter(|m| m.0 > 0 && m.2 > 0).collect();
        modes.sort_by(|a, b| b.cmp(a));
        modes.dedup();
        let out = MFCreateMediaType()?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        reader.SetCurrentMediaType(STREAM, None, &out)?;
        let cur = reader.GetCurrentMediaType(STREAM)?;
        let size = unpack(cur.GetUINT64(&MF_MT_FRAME_SIZE)?);
        let (num, den) = unpack(cur.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(0));
        let fps = if den == 0 { 0.0 } else { num as f32 / den as f32 };
        Ok((reader, source, (name, size, fps, modes, cameras)))
    }
}

pub(crate) fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

fn read_loop(reader: &IMFSourceReader, stop: &AtomicBool, mut on_frame: impl FnMut(u32, u32, &[u8])) {
    let mut px = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        let (mut flags, mut sample) = (0u32, None);
        // bloquea hasta el siguiente fotograma (~33 ms a 30 FPS): el aviso de parada llega a tiempo
        if let Err(e) = unsafe { reader.ReadSample(STREAM, 0, None, Some(&mut flags), None, Some(&mut sample)) } {
            log::warn!("la webcam dejó de responder: {e}");
            return;
        }
        if flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32 != 0 {
            log::warn!("la webcam se desconectó");
            return;
        }
        let Some(sample) = sample else { continue };
        let Ok(ty) = (unsafe { reader.GetCurrentMediaType(STREAM) }) else { continue };
        let Ok(size) = (unsafe { ty.GetUINT64(&MF_MT_FRAME_SIZE) }) else { continue };
        let (w, h) = unpack(size);
        // un búfer plano viene de arriba abajo si el paso es positivo: el sencillo lo da así (5120 a 1280 de ancho)
        // y suponerlo al revés dejaba la cámara boca abajo
        let bottom_up = unsafe { ty.GetUINT32(&MF_MT_DEFAULT_STRIDE) }.ok().is_none_or(|s| (s as i32) < 0);
        if copy_rows(&sample, w, h, &mut px, bottom_up).is_ok() {
            on_frame(w, h, &px);
        }
    }
}

/// Copia el fotograma a `px` de arriba abajo. Con IMF2DBuffer, `Lock2D` da la primera fila visible y el paso con su
/// signo; un búfer plano viene de abajo arriba si `bottom_up` (MF_MT_DEFAULT_STRIDE negativo o sin dato, lo que dice
/// Media Foundation por defecto para RGB32).
pub(crate) fn copy_rows(sample: &IMFSample, w: u32, h: u32, px: &mut Vec<u8>, bottom_up: bool) -> Result<()> {
    let row = w as usize * 4;
    px.resize(row * h as usize, 0);
    unsafe {
        let buf = sample.ConvertToContiguousBuffer()?;
        if let Ok(b2) = buf.cast::<IMF2DBuffer>() {
            let (mut scan0, mut pitch) = (std::ptr::null_mut(), 0i32);
            b2.Lock2D(&mut scan0, &mut pitch)?;
            for y in 0..h as usize {
                let src = scan0.offset(y as isize * pitch as isize);
                std::ptr::copy_nonoverlapping(src, px[y * row..].as_mut_ptr(), row);
            }
            b2.Unlock2D()?;
        } else {
            // sin IMF2DBuffer: búfer plano, en el sentido que diga `bottom_up`
            let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
            buf.Lock(&mut p, None, Some(&mut len))?;
            if len as usize >= row * h as usize {
                for y in 0..h as usize {
                    let src = if bottom_up { h as usize - 1 - y } else { y };
                    std::ptr::copy_nonoverlapping(p.add(src * row), px[y * row..].as_mut_ptr(), row);
                }
            }
            buf.Unlock()?;
        }
    }
    for p in px.as_chunks_mut::<4>().0 {
        p[3] = 255; // RGB32 trae basura en el byte de alfa
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_requested_mode_or_720p() {
        let modes = [(1920, 1080, 5.0), (1280, 720, 30.0), (1280, 720, 15.0), (640, 480, 30.0)];
        assert_eq!(pick_mode(&modes, None), Some(1));
        assert_eq!(pick_mode(&modes, Some([1280, 720, 15])), Some(2));
        assert_eq!(pick_mode(&modes, Some([1920, 1080, 30])), Some(0));
        // un tamaño que la cámara no tiene: el automático
        assert_eq!(pick_mode(&modes, Some([800, 600, 30])), Some(1));
        assert_eq!(pick_mode(&[], None), None);
    }

    /// Usa la cámara real si hay una: abre, lee un par de fotogramas y cierra.
    #[test]
    fn opens_a_camera_if_present() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
        }
        let cams = list_cameras().unwrap();
        if cams.is_empty() {
            eprintln!("sin cámara: prueba omitida");
            return;
        }
        let (tx, rx) = mpsc::channel();
        let cam = match Webcam::start(None, None, move |w, h, px| {
            let _ = tx.send((w, h, px.len(), px.as_chunks::<4>().0.iter().filter(|p| p[..3] != [0, 0, 0]).count()));
        }) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("la cámara no se pudo abrir (¿la usa otra app?): {e}");
                return;
            }
        };
        let (w, h, len, _) = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("llega un fotograma");
        assert_eq!((w, h), cam.size);
        assert!(!cam.modes.is_empty() && cam.cameras.contains(&cam.name));
        assert_eq!(len, (w * h * 4) as usize);
        drop(cam);
    }
}

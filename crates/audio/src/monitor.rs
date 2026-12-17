//! Escucha por auriculares (MIX-19): reproduce en la salida predeterminada las fuentes marcadas.
//! El escritorio se captura excluyendo esta app, así que lo que suena aquí no vuelve a entrar.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Media::Audio::*,
        System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, STGM_READ},
    },
    core::Result,
};

use crate::{CHANNELS, RATE};

/// Más retraso que esto en la escucha se descarta: oírse con eco molesta más que un salto.
const MAX_QUEUED: usize = RATE as usize / 10 * CHANNELS; // 100 ms

pub struct Monitor {
    buf: Arc<Mutex<VecDeque<f32>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Monitor {
    /// No espera a que se abra la salida (tarda decenas de ms y se llama desde el reloj de vídeo):
    /// el resultado va al log.
    pub fn start() -> Self {
        let buf = Arc::new(Mutex::new(VecDeque::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (b, s) = (buf.clone(), stop.clone());
        let thread = thread::spawn(move || match play(&b, &s) {
            Ok(()) => {}
            Err(e) => log::warn!("no se pudo abrir la escucha por auriculares: {e}"),
        });
        Self { buf, stop, thread: Some(thread) }
    }

    /// Estéreo intercalado a 48 kHz.
    pub fn push(&self, samples: &[f32]) {
        let mut b = self.buf.lock().unwrap();
        b.extend(samples);
        if b.len() > MAX_QUEUED {
            let extra = b.len() - MAX_QUEUED;
            b.drain(..extra - extra % CHANNELS);
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn play(buf: &Mutex<VecDeque<f32>>, stop: &AtomicBool) -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let d = en.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let name = d
            .OpenPropertyStore(STGM_READ)
            .and_then(|p| p.GetValue(&PKEY_Device_FriendlyName))
            .map(|v| v.to_string())
            .unwrap_or_else(|_| "salida predeterminada".into());
        let client: IAudioClient = d.Activate(CLSCTX_ALL, None)?;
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
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            1_000_000, // 100 ms
            0,
            &fmt,
            None,
        )?;
        let size = client.GetBufferSize()?;
        let render: IAudioRenderClient = client.GetService()?;
        client.Start()?;
        log::info!("Escucha por: {name}");
        while !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(5));
            let free = size - client.GetCurrentPadding()?;
            let mut b = buf.lock().unwrap();
            let frames = free.min((b.len() / CHANNELS) as u32);
            if frames == 0 {
                continue;
            }
            let data = render.GetBuffer(frames)? as *mut f32;
            for (i, v) in b.drain(..frames as usize * CHANNELS).enumerate() {
                *data.add(i) = v;
            }
            drop(b);
            render.ReleaseBuffer(frames, 0)?;
        }
        client.Stop()
    }
}

//! Codificador AAC-LC de Media Foundation (incluido en Windows, por software; el audio cuesta muy poca CPU).

use std::mem::ManuallyDrop;

use windows::{
    Win32::{Foundation::E_INVALIDARG, Media::MediaFoundation::*},
    core::{Error, Result},
};

use crate::h264::find_mft;

pub struct AacEncoder {
    mft: IMFTransform,
    out_size: u32,
    block_align: u32,
    rate: u32,
    config: [u8; 2],
    frames_in: i64,
}

// MFT síncrono usado desde un solo hilo cada vez.
unsafe impl Send for AacEncoder {}

/// Muestras por fotograma AAC-LC.
pub const AAC_FRAME: u32 = 1024;

impl AacEncoder {
    /// `kbps`: 96, 128, 160 o 192 (los únicos que admite el codificador de Windows).
    pub fn new(rate: u32, channels: u32, kbps: u32) -> Result<Self> {
        if ![96, 128, 160, 192].contains(&kbps) {
            return Err(Error::new(E_INVALIDARG, "bitrate de AAC no admitido: usa 96, 128, 160 o 192"));
        }
        let config = audio_specific_config(rate, channels).ok_or_else(|| Error::new(E_INVALIDARG, "frecuencia de muestreo no admitida"))?;
        let (activate, _) = find_mft(
            MFT_CATEGORY_AUDIO_ENCODER,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            (MFMediaType_Audio, MFAudioFormat_PCM, MFAudioFormat_AAC),
            "no hay codificador AAC",
        )?;
        let mft: IMFTransform = unsafe { activate.ActivateObject()? };
        let block_align = 2 * channels;
        unsafe {
            let inp = MFCreateMediaType()?;
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            inp.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            inp.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            inp.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
            inp.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
            inp.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)?;
            inp.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, rate * block_align)?;
            mft.SetInputType(0, &inp, 0)?;

            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
            out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
            out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, kbps * 1000 / 8)?;
            out.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?; // AAC en bruto, sin cabeceras ADTS: RTMP lo quiere así
            mft.SetOutputType(0, &out, 0)?;

            let out_size = mft.GetOutputStreamInfo(0)?.cbSize.max(8192);
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            Ok(Self { mft, out_size, block_align, rate, config, frames_in: 0 })
        }
    }

    /// AudioSpecificConfig: lo que el receptor necesita para decodificar (va en la cabecera de la emisión).
    pub fn config(&self) -> &[u8] {
        &self.config
    }

    /// Entrega PCM de 16 bits intercalado; `out` recibe cada fotograma AAC (1024 muestras) en orden.
    pub fn encode(&mut self, pcm: &[i16], out: &mut dyn FnMut(&[u8])) -> Result<()> {
        if pcm.is_empty() {
            return Ok(());
        }
        unsafe {
            let bytes = std::slice::from_raw_parts(pcm.as_ptr() as *const u8, size_of_val(pcm));
            let buf = MFCreateMemoryBuffer(bytes.len() as u32)?;
            let mut p = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            buf.Unlock()?;
            buf.SetCurrentLength(bytes.len() as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&buf)?;
            let frames = (bytes.len() as u32 / self.block_align) as i64;
            let at = |f: i64| f * 10_000_000 / self.rate as i64;
            s.SetSampleTime(at(self.frames_in))?;
            s.SetSampleDuration(at(self.frames_in + frames) - at(self.frames_in))?;
            self.frames_in += frames;
            self.mft.ProcessInput(0, &s, 0)?;
        }
        loop {
            let sample = unsafe {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(self.out_size)?)?;
                s
            };
            let mut db = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(Some(sample)),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            };
            let mut status = 0;
            let r = unsafe { self.mft.ProcessOutput(0, std::slice::from_mut(&mut db), &mut status) };
            let sample = unsafe { ManuallyDrop::take(&mut db.pSample) };
            unsafe { ManuallyDrop::drop(&mut db.pEvents) };
            match r {
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                r => r?,
            }
            let Some(sample) = sample else { continue };
            unsafe {
                let mb = sample.ConvertToContiguousBuffer()?;
                let (mut p, mut len) = (std::ptr::null_mut(), 0);
                mb.Lock(&mut p, None, Some(&mut len))?;
                if len > 0 {
                    out(std::slice::from_raw_parts(p, len as usize));
                }
                mb.Unlock()?;
            }
        }
    }
}

/// AAC-LC: 5 bits de tipo de objeto (2), 4 de índice de frecuencia, 4 de canales.
pub fn audio_specific_config(rate: u32, channels: u32) -> Option<[u8; 2]> {
    let idx = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000].iter().position(|&r| r == rate)? as u8;
    Some([(2 << 3) | (idx >> 1), ((idx & 1) << 7) | ((channels as u8) << 3)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asc_for_common_rates() {
        assert_eq!(audio_specific_config(48000, 2), Some([0x11, 0x90]));
        assert_eq!(audio_specific_config(44100, 2), Some([0x12, 0x10]));
        assert_eq!(audio_specific_config(12345, 2), None);
    }
}

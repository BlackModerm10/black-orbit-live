//! Codificador H.264 por hardware mediante Media Foundation.
//! Media Foundation expone NVENC, AMF y Quick Sync con la misma interfaz: un solo código para las tres marcas.
#![allow(non_upper_case_globals)] // constantes de eventos con el nombre de Windows (METransformNeedInput…)

use std::mem::ManuallyDrop;

use windows::{
    Win32::{
        Foundation::E_FAIL,
        Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D},
        Media::MediaFoundation::*,
        System::{Com::CoTaskMemFree, Variant::VARIANT},
    },
    core::{Error, GUID, Interface, PWSTR, Result},
};

pub struct H264Encoder {
    mft: IMFTransform,
    events: IMFMediaEventGenerator,
    _manager: IMFDXGIDeviceManager,
    frame_dur: i64,
    provides_samples: bool,
    out_size: u32,
    /// Nombre del codificador elegido, p. ej. "NVIDIA H.264 Encoder MFT".
    pub name: String,
}

// El MFT de hardware es libre de hilos y el dispositivo D3D tiene protección multihilo.
unsafe impl Send for H264Encoder {}

/// Un trozo de vídeo codificado (Annex B, con SPS/PPS delante de cada fotograma clave).
pub struct Packet<'a> {
    pub data: &'a [u8],
    /// Unidades de 100 ns.
    pub pts: i64,
    pub keyframe: bool,
}

impl H264Encoder {
    /// Requiere `MFStartup` previo. CBR, fotograma clave cada 2 s, sin B-frames (latencia mínima).
    pub fn new(device: &ID3D11Device, width: u32, height: u32, fps: u32, kbps: u32) -> Result<Self> {
        let (activate, name) = find_hardware_h264()?;
        let mft: IMFTransform = unsafe { activate.ActivateObject()? };
        unsafe {
            let attrs = mft.GetAttributes()?;
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
        }

        let mut token = 0;
        let mut manager = None;
        unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager)? };
        let manager = manager.unwrap();
        unsafe {
            manager.ResetDevice(device, token)?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
        }

        let codec: ICodecAPI = mft.cast()?;
        let set = |key: &GUID, what: &str, v: VARIANT| {
            if let Err(e) = unsafe { codec.SetValue(key, &v) } {
                log::warn!("el codificador no acepta {what}: {e}");
            }
        };
        set(&CODECAPI_AVEncCommonRateControlMode, "CBR", VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32));
        set(&CODECAPI_AVEncCommonMeanBitRate, "bitrate", VARIANT::from(kbps * 1000));
        // búfer de 1 s (= bitrate): lo recomendado para streaming, picos acotados para la red
        set(&CODECAPI_AVEncCommonBufferSize, "tamaño de búfer", VARIANT::from(kbps * 1000));
        set(&CODECAPI_AVEncMPVGOPSize, "intervalo de keyframes", VARIANT::from(fps * 2));
        // baja latencia = sin B-frames (verificado en NVIDIA: solo fotogramas I y P); FLV va con composition time 0
        set(&CODECAPI_AVLowLatencyMode, "baja latencia", VARIANT::from(true));

        let size = (width as u64) << 32 | height as u64;
        let rate = (fps as u64) << 32 | 1;
        unsafe {
            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, kbps * 1000)?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            out.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            mft.SetOutputType(0, &out, 0)?;

            let inp = MFCreateMediaType()?;
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            inp.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            inp.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            inp.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            mft.SetInputType(0, &inp, 0)?;
        }

        let info = unsafe { mft.GetOutputStreamInfo(0)? };
        unsafe {
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        Ok(Self {
            events: mft.cast()?,
            mft,
            _manager: manager,
            frame_dur: 10_000_000 / fps as i64,
            provides_samples: info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0,
            out_size: info.cbSize,
            name,
        })
    }

    /// Entrega un fotograma NV12. La GPU lo lee de forma asíncrona: no reescribas `tex`
    /// hasta varios fotogramas después (usa un anillo de texturas).
    pub fn encode(&mut self, tex: &ID3D11Texture2D, pts: i64, out: &mut dyn FnMut(Packet)) -> Result<()> {
        let sample = unsafe {
            let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false)?;
            buf.SetCurrentLength(buf.cast::<IMF2DBuffer>()?.GetContiguousLength()?)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&buf)?;
            s.SetSampleTime(pts)?;
            s.SetSampleDuration(self.frame_dur)?;
            s
        };
        loop {
            match self.next_event()? {
                METransformNeedInput => return unsafe { self.mft.ProcessInput(0, &sample, 0) },
                METransformHaveOutput => self.pull(out)?,
                _ => {}
            }
        }
    }

    /// Vacía el codificador al terminar.
    pub fn finish(&mut self, out: &mut dyn FnMut(Packet)) -> Result<()> {
        unsafe {
            self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        }
        loop {
            match self.next_event()? {
                METransformHaveOutput => self.pull(out)?,
                METransformDrainComplete => return Ok(()),
                _ => {}
            }
        }
    }

    fn next_event(&self) -> Result<MF_EVENT_TYPE> {
        let ev = unsafe { self.events.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0))? };
        Ok(MF_EVENT_TYPE(unsafe { ev.GetType()? } as i32))
    }

    fn pull(&mut self, out: &mut dyn FnMut(Packet)) -> Result<()> {
        let own = if self.provides_samples {
            None
        } else {
            unsafe {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(self.out_size)?)?;
                Some(s)
            }
        };
        let mut buf = MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(own),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        };
        let mut status = 0;
        let r = unsafe { self.mft.ProcessOutput(0, std::slice::from_mut(&mut buf), &mut status) };
        let sample = unsafe { ManuallyDrop::take(&mut buf.pSample) };
        unsafe { ManuallyDrop::drop(&mut buf.pEvents) };
        if let Err(e) = &r
            && e.code() == MF_E_TRANSFORM_STREAM_CHANGE
        {
            // el codificador renegocia el formato de salida (algunos lo hacen al empezar)
            unsafe {
                let t = self.mft.GetOutputAvailableType(0, 0)?;
                self.mft.SetOutputType(0, &t, 0)?;
            }
            return Ok(());
        }
        r?;
        let Some(sample) = sample else { return Ok(()) };
        unsafe {
            let pts = sample.GetSampleTime()?;
            let keyframe = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
            let mb = sample.ConvertToContiguousBuffer()?;
            let mut p = std::ptr::null_mut();
            let mut len = 0;
            mb.Lock(&mut p, None, Some(&mut len))?;
            out(Packet { data: std::slice::from_raw_parts(p, len as usize), pts, keyframe });
            mb.Unlock()?;
        }
        Ok(())
    }
}

const H264_HW: (GUID, MFT_ENUM_FLAG, (GUID, GUID, GUID)) = (
    MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_FLAG(MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0),
    (MFMediaType_Video, MFVideoFormat_NV12, MFVideoFormat_H264),
);

/// El primer codificador H.264 por hardware que ofrece el sistema.
/// shortcut: no comprueba en qué GPU está; con varias GPU habrá que filtrar por MFT_ENUM_ADAPTER_LUID.
fn find_hardware_h264() -> Result<(IMFActivate, String)> {
    let (category, flags, kinds) = H264_HW;
    find_mft(category, flags, kinds, "no hay codificador H.264 por hardware")
}

/// Nombres de todos los codificadores H.264 por hardware (para el diagnóstico). Requiere MFStartup.
pub fn hardware_h264_encoders() -> Result<Vec<String>> {
    let (category, flags, kinds) = H264_HW;
    Ok(list_mfts(category, flags, kinds)?.into_iter().map(|(_, name)| name).collect())
}

/// El primer MFT de `category` que convierte `kinds` = (tipo, subtipo de entrada, subtipo de salida), con su nombre.
pub(crate) fn find_mft(
    category: GUID,
    flags: MFT_ENUM_FLAG,
    kinds: (GUID, GUID, GUID),
    missing: &str,
) -> Result<(IMFActivate, String)> {
    list_mfts(category, flags, kinds)?.into_iter().next().ok_or_else(|| Error::new(E_FAIL, missing))
}

fn list_mfts(category: GUID, flags: MFT_ENUM_FLAG, kinds: (GUID, GUID, GUID)) -> Result<Vec<(IMFActivate, String)>> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: kinds.0, guidSubtype: kinds.1 };
    let output = MFT_REGISTER_TYPE_INFO { guidMajorType: kinds.0, guidSubtype: kinds.2 };
    let mut arr: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut n = 0u32;
    unsafe { MFTEnumEx(category, flags, Some(&input), Some(&output), &mut arr, &mut n)? };
    let list: Vec<IMFActivate> = (0..n as usize).filter_map(|i| unsafe { (*arr.add(i)).take() }).collect();
    unsafe { CoTaskMemFree(Some(arr as _)) };
    Ok(list
        .into_iter()
        .map(|activate| {
            let mut name = PWSTR::null();
            let mut len = 0;
            let name = match unsafe { activate.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut name, &mut len) } {
                Ok(()) => {
                    let s = unsafe { name.to_string() }.unwrap_or_default();
                    unsafe { CoTaskMemFree(Some(name.0 as _)) };
                    s
                }
                Err(_) => "desconocido".into(),
            };
            (activate, name)
        })
        .collect())
}

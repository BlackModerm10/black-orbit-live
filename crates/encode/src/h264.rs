//! Codificador H.264 (y HEVC o AV1, SAL-07/08) por hardware mediante Media Foundation.
//! Media Foundation expone NVENC, AMF y Quick Sync con la misma interfaz: un solo código para las tres marcas.
//! Sin codificador H.264 por hardware en la GPU del dispositivo se usa el de software de Windows (SAL-05);
//! HEVC y AV1 solo por hardware (por software ahogarían la CPU).
#![allow(non_upper_case_globals)] // constantes de eventos con el nombre de Windows (METransformNeedInput…)

use std::mem::ManuallyDrop;

use windows::{
    Win32::{
        Foundation::{E_FAIL, LUID},
        Graphics::{
            Direct3D11::*,
            Dxgi::{Common::*, IDXGIDevice},
        },
        Media::MediaFoundation::*,
        System::{Com::CoTaskMemFree, Variant::VARIANT},
    },
    core::{Error, GUID, Interface, PWSTR, Result},
};

pub use msa_core::VideoCodec;

/// Subtipo de salida de Media Foundation de cada códec.
fn subtype(codec: VideoCodec) -> GUID {
    match codec {
        VideoCodec::H264 => MFVideoFormat_H264,
        VideoCodec::Hevc => MFVideoFormat_HEVC,
        VideoCodec::Av1 => MFVideoFormat_AV1,
    }
}

pub struct H264Encoder {
    mft: IMFTransform,
    /// Eventos del MFT asíncrono (hardware); `None` = MFT síncrono (el de software).
    events: Option<IMFMediaEventGenerator>,
    _manager: Option<IMFDXGIDeviceManager>,
    /// Solo con el de software: copia legible por la CPU, porque no acepta texturas de la GPU.
    staging: Option<(ID3D11DeviceContext, ID3D11Texture2D)>,
    size: (u32, u32),
    codec_api: ICodecAPI,
    frame_dur: i64,
    provides_samples: bool,
    out_size: u32,
    dts_warned: bool,
    /// Códec que sale (H.264 salvo que se pidiera otro y la GPU lo tenga).
    pub codec: VideoCodec,
    /// Nombre del codificador elegido, p. ej. "NVIDIA H.264 Encoder MFT" o "H264 Encoder MFT (software)".
    pub name: String,
}

// El MFT de hardware es libre de hilos, el de software se usa desde un solo hilo cada vez
// y el dispositivo D3D tiene protección multihilo.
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
    /// Usa el codificador por hardware de la GPU de `device`; solo si esa GPU no tiene ninguno, el de software.
    /// Si lo tiene y falla (p. ej. sin sesiones libres de NVENC) da el error: a 1080p60 el de software ahogaría la CPU sin avisar.
    pub fn new(device: &ID3D11Device, width: u32, height: u32, fps: u32, kbps: u32) -> Result<Self> {
        Self::with_codec(device, width, height, fps, kbps, VideoCodec::H264)
    }

    /// Como `new`, con otro códec. HEVC y AV1 solo por hardware: si la GPU no lo tiene, el error (quien llama
    /// avisa y usa H.264).
    pub fn with_codec(device: &ID3D11Device, width: u32, height: u32, fps: u32, kbps: u32, codec: VideoCodec) -> Result<Self> {
        let luid = unsafe { device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()?.AdapterLuid };
        if let Err(e) = find_hardware(luid, codec) {
            if codec != VideoCodec::H264 {
                return Err(e);
            }
            log::warn!("sin codificador por hardware en esta GPU ({}): se usa el de software (más CPU)", e.message());
            return Self::software(device, width, height, fps, kbps);
        }
        Self::hardware(device, width, height, fps, kbps, codec)
            .map_err(|e| windows::core::Error::new(e.code(), format!("el codificador de la GPU no se pudo abrir (¿demasiadas emisiones a la vez para esta gráfica?): {}", e.message())))
    }

    fn hardware(device: &ID3D11Device, width: u32, height: u32, fps: u32, kbps: u32, codec: VideoCodec) -> Result<Self> {
        let luid = unsafe { device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()?.AdapterLuid };
        let (activate, name) = find_hardware(luid, codec)?;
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
        configure(&mft, width, height, fps, kbps, codec)?;
        Self::start(mft, Some(manager), None, (width, height), fps, name, codec)
    }

    /// El H.264 de software de Windows (síncrono): recibe el NV12 en memoria, copiado desde una textura staging.
    fn software(device: &ID3D11Device, width: u32, height: u32, fps: u32, kbps: u32) -> Result<Self> {
        let (activate, name) = find_mft(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG(MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0),
            H264_HW.2,
            "no hay codificador H.264 (ni por hardware ni por software)",
        )?;
        let mft: IMFTransform = unsafe { activate.ActivateObject()? };
        if let Ok(attrs) = unsafe { mft.GetAttributes() } {
            let _ = unsafe { attrs.SetUINT32(&MF_LOW_LATENCY, 1) };
        }
        configure(&mft, width, height, fps, kbps, VideoCodec::H264)?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as _,
            ..Default::default()
        };
        let mut tex = None;
        let staging = unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut tex))?;
            (device.GetImmediateContext()?, tex.unwrap())
        };
        Self::start(mft, None, Some(staging), (width, height), fps, format!("{name} (software)"), VideoCodec::H264)
    }

    fn start(
        mft: IMFTransform,
        manager: Option<IMFDXGIDeviceManager>,
        staging: Option<(ID3D11DeviceContext, ID3D11Texture2D)>,
        size: (u32, u32),
        fps: u32,
        name: String,
        codec: VideoCodec,
    ) -> Result<Self> {
        let info = unsafe { mft.GetOutputStreamInfo(0)? };
        unsafe {
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        Ok(Self {
            // el hardware es asíncrono (eventos); el de software no los tiene
            events: if manager.is_some() { Some(mft.cast()?) } else { None },
            codec_api: mft.cast()?,
            mft,
            _manager: manager,
            staging,
            size,
            dts_warned: false,
            frame_dur: 10_000_000 / fps as i64,
            provides_samples: info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0,
            out_size: info.cbSize,
            codec,
            name,
        })
    }

    /// Entrega un fotograma NV12. La GPU lo lee de forma asíncrona: no reescribas `tex`
    /// hasta varios fotogramas después (usa un anillo de texturas).
    pub fn encode(&mut self, tex: &ID3D11Texture2D, pts: i64, out: &mut dyn FnMut(Packet)) -> Result<()> {
        let buf = match &self.staging {
            None => unsafe {
                let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false)?;
                buf.SetCurrentLength(buf.cast::<IMF2DBuffer>()?.GetContiguousLength()?)?;
                buf
            },
            Some((ctx, staging)) => unsafe { read_nv12(ctx, staging, tex, self.size)? },
        };
        let sample = unsafe {
            let s = MFCreateSample()?;
            s.AddBuffer(&buf)?;
            s.SetSampleTime(pts)?;
            s.SetSampleDuration(self.frame_dur)?;
            s
        };
        if self.events.is_none() {
            // MFT síncrono: si no acepta la entrada, antes hay que sacarle la salida pendiente
            loop {
                match unsafe { self.mft.ProcessInput(0, &sample, 0) } {
                    Err(e) if e.code() == MF_E_NOTACCEPTING => {
                        // sin salida que sacar no aceptaría nunca: error en vez de bucle infinito
                        if !self.pull(out)? {
                            return Err(e);
                        }
                        while self.pull(out)? {}
                    }
                    r => break r?,
                }
            }
            while self.pull(out)? {}
            return Ok(());
        }
        loop {
            match self.next_event()? {
                METransformNeedInput => return unsafe { self.mft.ProcessInput(0, &sample, 0) },
                METransformHaveOutput => {
                    self.pull(out)?;
                }
                _ => {}
            }
        }
    }

    /// Pide que el siguiente fotograma sea clave (CODECAPI_AVEncVideoForceKeyFrame, VT_UI4). Si el codificador
    /// no lo admite devuelve el error y el clave llega con el intervalo normal (2 s como mucho).
    pub fn force_keyframe(&self) -> Result<()> {
        unsafe { self.codec_api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32)) }
    }

    /// Cambia el bitrate en marcha (MUL-13). Desde Windows 8 CODECAPI_AVEncCommonMeanBitRate se puede cambiar
    /// durante la codificación y el codificador se adapta desde el siguiente fotograma.
    pub fn set_bitrate(&self, kbps: u32) -> Result<()> {
        unsafe { self.codec_api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &VARIANT::from(kbps * 1000)) }
    }

    /// Vacía el codificador al terminar.
    pub fn finish(&mut self, out: &mut dyn FnMut(Packet)) -> Result<()> {
        unsafe {
            self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        }
        if self.events.is_none() {
            while self.pull(out)? {}
            return Ok(());
        }
        loop {
            match self.next_event()? {
                METransformHaveOutput => {
                    self.pull(out)?;
                }
                METransformDrainComplete => return Ok(()),
                _ => {}
            }
        }
    }

    fn next_event(&self) -> Result<MF_EVENT_TYPE> {
        let events = self.events.as_ref().expect("solo el MFT asíncrono tiene eventos");
        let ev = unsafe { events.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0))? };
        Ok(MF_EVENT_TYPE(unsafe { ev.GetType()? } as i32))
    }

    /// Saca una salida. `false` = el codificador necesita más entrada (lo normal en el síncrono).
    fn pull(&mut self, out: &mut dyn FnMut(Packet)) -> Result<bool> {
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
            && e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT
        {
            return Ok(false);
        }
        if let Err(e) = &r
            && e.code() == MF_E_TRANSFORM_STREAM_CHANGE
        {
            // el codificador renegocia el formato de salida (algunos lo hacen al empezar)
            unsafe {
                let t = self.mft.GetOutputAvailableType(0, 0)?;
                self.mft.SetOutputType(0, &t, 0)?;
            }
            return Ok(true);
        }
        r?;
        let Some(sample) = sample else { return Ok(true) };
        unsafe {
            let pts = sample.GetSampleTime()?;
            // red de seguridad: con B-frames el DTS va por detrás del PTS y FLV (composition time 0) los rompería
            if !self.dts_warned
                && let Ok(dts) = sample.GetUINT64(&MFSampleExtension_DecodeTimestamp)
                && dts as i64 != pts
            {
                self.dts_warned = true;
                log::warn!("el codificador «{}» da DTS ≠ PTS ({dts} ≠ {pts}): parece que usa B-frames", self.name);
            }
            let keyframe = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
            let mb = sample.ConvertToContiguousBuffer()?;
            let mut p = std::ptr::null_mut();
            let mut len = 0;
            mb.Lock(&mut p, None, Some(&mut len))?;
            out(Packet { data: std::slice::from_raw_parts(p, len as usize), pts, keyframe });
            mb.Unlock()?;
        }
        Ok(true)
    }
}

/// Ajustes del codificador y tipos de salida (H.264 High, HEVC Main, AV1 Main) y de entrada (NV12). Igual para
/// hardware y software.
fn configure(mft: &IMFTransform, width: u32, height: u32, fps: u32, kbps: u32, codec: VideoCodec) -> Result<()> {
    let api: ICodecAPI = mft.cast()?;
    let set = |key: &GUID, what: &str, v: VARIANT| {
        if let Err(e) = unsafe { api.SetValue(key, &v) } {
            log::warn!("el codificador no acepta {what}: {e}");
        }
    };
    set(&CODECAPI_AVEncCommonRateControlMode, "CBR", VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32));
    set(&CODECAPI_AVEncCommonMeanBitRate, "bitrate", VARIANT::from(kbps * 1000));
    // búfer de 1 s (= bitrate): lo recomendado para streaming, picos acotados para la red
    set(&CODECAPI_AVEncCommonBufferSize, "tamaño de búfer", VARIANT::from(kbps * 1000));
    set(&CODECAPI_AVEncMPVGOPSize, "intervalo de keyframes", VARIANT::from(fps * 2));
    set(&CODECAPI_AVLowLatencyMode, "baja latencia", VARIANT::from(true));
    // FLV va con composition time 0: sin B-frames. Baja latencia no basta en AMD AMF ni en Intel QSV;
    // hay que fijarlo antes de SetOutputType.
    // NVIDIA lo rechaza (ya va sin B-frames): sin aviso; si alguno los usara, lo avisa la red de seguridad del DTS
    if let Err(e) = unsafe { api.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &VARIANT::from(0u32)) } {
        log::debug!("el codificador no acepta 0 B-frames: {e}");
    }

    let size = (width as u64) << 32 | height as u64;
    let rate = (fps as u64) << 32 | 1;
    unsafe {
        let out = MFCreateMediaType()?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out.SetGUID(&MF_MT_SUBTYPE, &subtype(codec))?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, kbps * 1000)?;
        out.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
        out.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
        out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        // MF_MT_VIDEO_PROFILE es el mismo atributo que MF_MT_MPEG2_PROFILE
        let profile = match codec {
            VideoCodec::H264 => eAVEncH264VProfile_High.0 as u32,
            VideoCodec::Hevc => eAVEncH265VProfile_Main_420_8.0 as u32,
            VideoCodec::Av1 => eAVEncAV1VProfile_Main_420_8.0 as u32,
        };
        out.SetUINT32(&MF_MT_VIDEO_PROFILE, profile)?;
        mft.SetOutputType(0, &out, 0)?;

        let inp = MFCreateMediaType()?;
        inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        inp.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        inp.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
        inp.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
        inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        mft.SetInputType(0, &inp, 0)?;
    }
    Ok(())
}

/// Copia el NV12 de `tex` a un búfer de memoria a través de `staging` (el codificador de software lo pide así).
unsafe fn read_nv12(
    ctx: &ID3D11DeviceContext,
    staging: &ID3D11Texture2D,
    tex: &ID3D11Texture2D,
    (w, h): (u32, u32),
) -> Result<IMFMediaBuffer> {
    let len = w * h * 3 / 2;
    unsafe {
        let buf = MFCreateMemoryBuffer(len)?;
        let mut dst = std::ptr::null_mut();
        buf.Lock(&mut dst, None, None)?;
        ctx.CopyResource(staging, tex);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        let mapped = ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut m));
        if mapped.is_ok() {
            let pitch = m.RowPitch as usize;
            let src = std::slice::from_raw_parts(m.pData as *const u8, pitch * (h + h / 2) as usize);
            copy_nv12(src, pitch, w as usize, h as usize, std::slice::from_raw_parts_mut(dst, len as usize));
            ctx.Unmap(staging, 0);
        }
        buf.Unlock()?;
        mapped?;
        buf.SetCurrentLength(len)?;
        Ok(buf)
    }
}

/// NV12 con filas de `pitch` bytes → NV12 compacto (filas de `w` bytes): `h` filas de Y y `h / 2` de UV.
fn copy_nv12(src: &[u8], pitch: usize, w: usize, h: usize, dst: &mut [u8]) {
    for (row, d) in dst.chunks_exact_mut(w).take(h + h / 2).enumerate() {
        d.copy_from_slice(&src[row * pitch..][..w]);
    }
}


const H264_HW: (GUID, MFT_ENUM_FLAG, (GUID, GUID, GUID)) = (
    MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_FLAG(MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0),
    (MFMediaType_Video, MFVideoFormat_NV12, MFVideoFormat_H264),
);

/// El primer codificador por hardware de ese códec en la GPU con ese LUID (la del dispositivo D3D11).
fn find_hardware(luid: LUID, codec: VideoCodec) -> Result<(IMFActivate, String)> {
    let (category, flags, (major, input, _)) = H264_HW;
    list_mfts(category, flags, (major, input, subtype(codec)), Some(luid))?
        .into_iter()
        .next()
        .ok_or_else(|| Error::new(E_FAIL, format!("no hay codificador {} por hardware en esta GPU", codec.label())))
}

/// Códecs con codificador por hardware en la GPU de `device` (H.264 siempre: si no, va por software).
pub fn hardware_codecs(device: &ID3D11Device) -> Vec<VideoCodec> {
    let luid = unsafe { device.cast::<IDXGIDevice>().and_then(|d| d.GetAdapter()).and_then(|a| a.GetDesc()) }.map(|d| d.AdapterLuid);
    VideoCodec::ALL.into_iter().filter(|c| *c == VideoCodec::H264 || luid.as_ref().is_ok_and(|l| find_hardware(*l, *c).is_ok())).collect()
}

/// Nombres de los codificadores H.264 por hardware de todas las GPU (para el diagnóstico). Requiere MFStartup.
/// No incluye el de software de Windows, que se usa cuando la GPU del dispositivo no tiene ninguno.
pub fn hardware_h264_encoders() -> Result<Vec<String>> {
    let (category, flags, kinds) = H264_HW;
    Ok(list_mfts(category, flags, kinds, None)?.into_iter().map(|(_, name)| name).collect())
}

/// El primer MFT de `category` que convierte `kinds` = (tipo, subtipo de entrada, subtipo de salida), con su nombre.
pub(crate) fn find_mft(
    category: GUID,
    flags: MFT_ENUM_FLAG,
    kinds: (GUID, GUID, GUID),
    missing: &str,
) -> Result<(IMFActivate, String)> {
    list_mfts(category, flags, kinds, None)?.into_iter().next().ok_or_else(|| Error::new(E_FAIL, missing))
}

/// `luid`: solo los MFT por hardware de esa GPU (exige MFT_ENUM_FLAG_HARDWARE en `flags`).
fn list_mfts(
    category: GUID,
    flags: MFT_ENUM_FLAG,
    kinds: (GUID, GUID, GUID),
    luid: Option<LUID>,
) -> Result<Vec<(IMFActivate, String)>> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: kinds.0, guidSubtype: kinds.1 };
    let output = MFT_REGISTER_TYPE_INFO { guidMajorType: kinds.0, guidSubtype: kinds.2 };
    let attrs = match luid {
        Some(l) => unsafe {
            let mut a = None;
            MFCreateAttributes(&mut a, 1)?;
            let a = a.unwrap();
            a.SetBlob(&MFT_ENUM_ADAPTER_LUID, &luid_bytes(l))?;
            Some(a)
        },
        None => None,
    };
    let mut arr: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut n = 0u32;
    unsafe { MFTEnum2(category, flags, Some(&input), Some(&output), attrs.as_ref(), &mut arr, &mut n)? };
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

/// El LUID tal como lo guarda Windows en memoria (struct de C: LowPart y luego HighPart).
fn luid_bytes(l: LUID) -> [u8; 8] {
    let mut b = [0; 8];
    b[..4].copy_from_slice(&l.LowPart.to_ne_bytes());
    b[4..].copy_from_slice(&l.HighPart.to_ne_bytes());
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_nv12_without_row_padding() {
        // 4x2: 2 filas de Y y 1 de UV, con 2 bytes de relleno (0xEE) al final de cada fila
        let (w, h, pitch) = (4, 2, 6);
        let src = [1, 2, 3, 4, 0xEE, 0xEE, 5, 6, 7, 8, 0xEE, 0xEE, 9, 10, 11, 12, 0xEE, 0xEE];
        let mut dst = [0; 12];
        copy_nv12(&src, pitch, w, h, &mut dst);
        assert_eq!(dst, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
    }

    #[test]
    fn luid_keeps_the_c_layout() {
        let l = LUID { LowPart: 0x0403_0201, HighPart: -1 };
        assert_eq!(luid_bytes(l), [1, 2, 3, 4, 0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!(luid_bytes(l).len(), std::mem::size_of::<LUID>());
    }

    #[test]
    #[ignore = "usa la GPU"]
    fn software_encoder_produces_h264() {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap() };
        let (device, _) = crate::create_device().unwrap();
        let tex = crate::create_nv12(&device, 320, 240).unwrap();
        let mut enc = H264Encoder::software(&device, 320, 240, 30, 1000).unwrap();
        assert!(enc.name.contains("software"));
        let mut bytes = 0;
        for i in 0..30 {
            enc.encode(&tex, i * 333_333, &mut |p| bytes += p.data.len()).unwrap();
        }
        enc.finish(&mut |p| bytes += p.data.len()).unwrap();
        assert!(bytes > 0);
    }

    #[test]
    #[ignore = "usa la GPU"]
    fn hardware_encoder_is_on_the_device_gpu() {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap() };
        let (device, _) = crate::create_device().unwrap();
        let luid = unsafe { device.cast::<IDXGIDevice>().unwrap().GetAdapter().unwrap().GetDesc().unwrap().AdapterLuid };
        let (_, name) = find_hardware(luid, VideoCodec::H264).unwrap();
        assert!(!name.is_empty());
    }
}

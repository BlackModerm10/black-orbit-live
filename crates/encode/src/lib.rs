//! Conversión de color en GPU y codificación por hardware.

mod aac;
mod convert;
mod h264;

pub use aac::{AAC_FRAME, AacEncoder, audio_specific_config};
pub use convert::{Nv12Converter, create_nv12, fit_rect};
pub use h264::{H264Encoder, Packet, VideoCodec, hardware_codecs, hardware_h264_encoders};

use windows::{
    Win32::{
        Foundation::{HMODULE, LUID},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN},
            Direct3D11::*,
            Dxgi::*,
        },
    },
    core::{Interface, Result},
};

/// Dispositivo D3D11 apto para captura, conversión y codificación, en la GPU de alto rendimiento.
/// Protegido para multihilo: la captura y el codificador de Media Foundation lo usan desde sus propios hilos.
pub fn create_device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    create_device_on(None)
}

/// Como [`create_device`], pero en la GPU con ese LUID (`None`: la de alto rendimiento).
/// Si no se puede, usa el adaptador por defecto.
pub fn create_device_on(luid: Option<LUID>) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let adapter = unsafe {
        CreateDXGIFactory1::<IDXGIFactory6>().and_then(|f| match luid {
            Some(l) => f.EnumAdapterByLuid::<IDXGIAdapter>(l),
            None => f.EnumAdapterByGpuPreference::<IDXGIAdapter>(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE),
        })
    };
    match adapter {
        Ok(a) => match device_on(Some(&a)) {
            Ok(d) => return Ok(d),
            Err(e) => log::warn!("no se pudo crear el dispositivo D3D11 en la GPU elegida ({e}): se usa la de por defecto"),
        },
        Err(e) => log::warn!("no se pudo elegir la GPU ({e}): se usa la de por defecto"),
    }
    device_on(None)
}

fn device_on(adapter: Option<&IDXGIAdapter>) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    // con un adaptador concreto D3D11 exige el tipo UNKNOWN; sin él, HARDWARE = el por defecto
    let kind = if adapter.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { D3D_DRIVER_TYPE_HARDWARE };
    let (mut dev, mut ctx) = (None, None);
    unsafe {
        D3D11CreateDevice(
            adapter,
            kind,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut ctx),
        )?
    };
    let (dev, ctx) = (dev.unwrap(), ctx.unwrap());
    let _ = unsafe { dev.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true) };
    Ok((dev, ctx))
}

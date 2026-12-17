//! Conversión de color en GPU y codificación por hardware.

mod aac;
mod convert;
mod h264;

pub use aac::{AAC_FRAME, AacEncoder, audio_specific_config};
pub use convert::{Nv12Converter, create_nv12, fit_rect};
pub use h264::{H264Encoder, Packet, hardware_h264_encoders};

use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{Direct3D::D3D_DRIVER_TYPE_HARDWARE, Direct3D11::*},
    },
    core::{Interface, Result},
};

/// Dispositivo D3D11 apto para captura, conversión y codificación.
/// Protegido para multihilo: la captura y el codificador de Media Foundation lo usan desde sus propios hilos.
pub fn create_device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut dev, mut ctx) = (None, None);
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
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

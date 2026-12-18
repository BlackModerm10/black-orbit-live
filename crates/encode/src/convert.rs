//! BGRA (lo que entrega la captura) → NV12 (lo que piden los codificadores), con escalado, todo en la GPU.

use std::mem::ManuallyDrop;

use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::{
            Direct3D11::*,
            Dxgi::Common::*,
        },
    },
    core::{Interface, Result},
};

pub struct Nv12Converter {
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext1,
    enumr: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    out_view: ID3D11VideoProcessorOutputView,
    output: ID3D11Texture2D,
    size: (u32, u32),
}

// El dispositivo se crea con protección multihilo (ver create_device).
unsafe impl Send for Nv12Converter {}

impl Nv12Converter {
    /// `quality`: el procesador de vídeo escala con calidad en vez de velocidad (perfil «Máxima calidad»).
    pub fn new(device: &ID3D11Device, width: u32, height: u32, quality: bool) -> Result<Self> {
        let vdev: ID3D11VideoDevice = device.cast()?;
        let vctx: ID3D11VideoContext1 = unsafe { device.GetImmediateContext()? }.cast()?;
        let rate = DXGI_RATIONAL { Numerator: 60, Denominator: 1 };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: width,
            InputHeight: height,
            OutputFrameRate: rate,
            OutputWidth: width,
            OutputHeight: height,
            Usage: if quality { D3D11_VIDEO_USAGE_OPTIMAL_QUALITY } else { D3D11_VIDEO_USAGE_OPTIMAL_SPEED },
        };
        let enumr = unsafe { vdev.CreateVideoProcessorEnumerator(&desc)? };
        let vp = unsafe { vdev.CreateVideoProcessor(&enumr, 0)? };
        let output = create_nv12(device, width, height)?;
        let ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
        };
        let mut out_view = None;
        unsafe { vdev.CreateVideoProcessorOutputView(&output, &enumr, &ovd, Some(&mut out_view))? };
        unsafe {
            // la captura es RGB de rango completo; los servicios de streaming esperan BT.709 de rango limitado
            vctx.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            vctx.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            let black = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 { RGBA: D3D11_VIDEO_COLOR_RGBA { R: 0.0, G: 0.0, B: 0.0, A: 1.0 } },
            };
            vctx.VideoProcessorSetOutputBackgroundColor(&vp, false, &black);
        }
        Ok(Self { vdev, vctx, enumr, vp, out_view: out_view.unwrap(), output, size: (width, height) })
    }

    /// Textura NV12 con el último fotograma convertido.
    pub fn output(&self) -> &ID3D11Texture2D {
        &self.output
    }

    /// Convierte `input` (BGRA de cualquier tamaño) y lo encaja en la salida manteniendo la proporción.
    pub fn convert(&self, input: &ID3D11Texture2D) -> Result<()> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { input.GetDesc(&mut desc) };
        let ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
        };
        // shortcut: una vista nueva por fotograma (es barato); cachearlas si aparece en el perfil de rendimiento
        let mut view = None;
        unsafe { self.vdev.CreateVideoProcessorInputView(input, &self.enumr, &ivd, Some(&mut view))? };
        let src = RECT { left: 0, top: 0, right: desc.Width as i32, bottom: desc.Height as i32 };
        let dst = fit_rect((desc.Width, desc.Height), self.size);
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(view),
            ..Default::default()
        };
        let r = unsafe {
            self.vctx.VideoProcessorSetStreamSourceRect(&self.vp, 0, true, Some(&src));
            self.vctx.VideoProcessorSetStreamDestRect(&self.vp, 0, true, Some(&dst));
            self.vctx.VideoProcessorBlt(&self.vp, &self.out_view, 0, std::slice::from_ref(&stream))
        };
        unsafe { ManuallyDrop::drop(&mut stream.pInputSurface) };
        r
    }
}

pub fn create_nv12(device: &ID3D11Device, width: u32, height: u32) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as _,
        ..Default::default()
    };
    let mut tex = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex))? };
    Ok(tex.unwrap())
}

/// Rectángulo donde cabe `src` dentro de `dst` sin deformarse, centrado (bandas negras si hace falta).
/// Coordenadas pares: NV12 guarda el color a media resolución.
pub fn fit_rect(src: (u32, u32), dst: (u32, u32)) -> RECT {
    let (sw, sh, dw, dh) = (src.0 as u64, src.1 as u64, dst.0 as u64, dst.1 as u64);
    let (w, h) = if sw * dh > sh * dw { (dw, sh * dw / sw) } else { (sw * dh / sh, dh) };
    let (w, h) = (w & !1, h & !1);
    let (x, y) = (((dw - w) / 2) & !1, ((dh - h) / 2) & !1);
    RECT { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: rr, bottom: b }
    }

    #[test]
    fn fit_keeps_aspect_and_centers() {
        assert_eq!(fit_rect((1920, 1080), (1920, 1080)), r(0, 0, 1920, 1080));
        assert_eq!(fit_rect((3840, 2160), (1920, 1080)), r(0, 0, 1920, 1080));
        // ventana 4:3 en lienzo 16:9 → bandas a los lados
        assert_eq!(fit_rect((1024, 768), (1920, 1080)), r(240, 0, 1680, 1080));
        // 16:9 en lienzo vertical → bandas arriba y abajo
        assert_eq!(fit_rect((1920, 1080), (1080, 1920)), r(0, 656, 1080, 1262));
    }
}

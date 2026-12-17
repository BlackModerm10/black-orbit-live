//! Fuentes fijas: color, imagen (WIC) y texto (DirectWrite). Se generan una vez y quedan como textura.
//! Todo con componentes de Windows: sin librerías de imagen ni de fuentes propias.

use windows::{
    Win32::{
        Foundation::GENERIC_READ,
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D11::*,
            DirectWrite::*,
            Dxgi::Common::*,
            Imaging::*,
        },
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    },
    core::{HSTRING, Result, w},
};

use crate::Texture;

impl Texture {
    /// Textura con píxeles BGRA de alfa premultiplicado (`px.len() == w * h * 4`).
    pub fn from_bgra(device: &ID3D11Device, width: u32, height: u32, px: &[u8]) -> Result<Self> {
        assert_eq!(px.len(), (width * height * 4) as usize);
        let t = Self::new(device, width, height)?;
        unsafe { device.GetImmediateContext()?.UpdateSubresource(&t.tex, 0, None, px.as_ptr().cast(), width * 4, 0) };
        Ok(t)
    }

    /// Un píxel de color; el compositor lo estira al rectángulo que toque.
    pub fn solid(device: &ID3D11Device, rgba: [f32; 4]) -> Result<Self> {
        let a = rgba[3].clamp(0.0, 1.0);
        let b = |v: f32| (v.clamp(0.0, 1.0) * a * 255.0).round() as u8;
        Self::from_bgra(device, 1, 1, &[b(rgba[2]), b(rgba[1]), b(rgba[0]), (a * 255.0).round() as u8])
    }
}

fn wic() -> Result<IWICImagingFactory> {
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}

/// Abre una imagen con los decodificadores de Windows (PNG, JPG, BMP, GIF, TIFF, WebP si está instalado…).
/// Requiere COM iniciado en el hilo.
pub fn load_image(device: &ID3D11Device, path: &str) -> Result<Texture> {
    unsafe {
        let wic = wic()?;
        let dec = wic.CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
        let conv = wic.CreateFormatConverter()?;
        conv.Initialize(&dec.GetFrame(0)?, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let (mut w, mut h) = (0, 0);
        conv.GetSize(&mut w, &mut h)?;
        let mut px = vec![0u8; (w * h * 4) as usize];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
        Texture::from_bgra(device, w, h, &px)
    }
}

/// Dibuja `text` (admite varias líneas) a su tamaño natural sobre fondo transparente.
/// shortcut: sin contorno ni sombra; sobre fondos claros cuesta leerlo. Añadirlos cuando haya filtros de fuente.
pub fn render_text(device: &ID3D11Device, text: &str, font: &str, size: f32, rgba: [f32; 4], bold: bool) -> Result<Texture> {
    unsafe {
        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let weight = if bold { DWRITE_FONT_WEIGHT_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        let format = dw.CreateTextFormat(&HSTRING::from(font), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("es-es"))?;
        format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?; // varias líneas: centradas entre sí
        let wide: Vec<u16> = text.encode_utf16().collect();
        let layout = dw.CreateTextLayout(&wide, &format, 8192.0, 8192.0)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        layout.GetMetrics(&mut m)?;
        let pad = (size / 8.0).ceil(); // margen para letras que sobresalen (j, f cursiva…)
        let w = (m.widthIncludingTrailingWhitespace + 2.0 * pad).ceil().max(1.0) as u32;
        let h = (m.height + 2.0 * pad).ceil().max(1.0) as u32;

        let wic = wic()?;
        let bitmap = wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
        let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            ..Default::default()
        };
        let rt = d2d.CreateWicBitmapRenderTarget(&bitmap, &props)?;
        // ClearType necesita fondo opaco; sobre transparente, escala de grises
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let brush = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: rgba[0], g: rgba[1], b: rgba[2], a: rgba[3] }, None)?;
        rt.BeginDraw();
        rt.Clear(Some(&D2D1_COLOR_F::default()));
        // centrado en una caja de 8192 de ancho: `m.left` dice dónde empieza el texto de verdad
        rt.DrawTextLayout(windows_numerics::Vector2 { x: pad - m.left, y: pad - m.top }, &layout, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        rt.EndDraw(None, None)?;

        let mut px = vec![0u8; (w * h * 4) as usize];
        bitmap.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
        Texture::from_bgra(device, w, h, &px)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

    #[test]
    fn text_and_images_become_textures() {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let (device, _) = encode::create_device().unwrap();
        let t = render_text(&device, "Hola osu!", "Segoe UI", 48.0, [1.0, 1.0, 1.0, 1.0], true).unwrap();
        assert!(t.size.0 > 150 && t.size.1 > 48, "tamaño del texto: {:?}", t.size);
        let px = t.read_bgra().unwrap();
        assert!(px.as_chunks::<4>().0.contains(&[255, 255, 255, 255]), "hay píxeles blancos opacos");
        assert!(px.as_chunks::<4>().0.iter().any(|p| p[3] == 0), "y fondo transparente");

        // una imagen de 2x1 escrita como BMP y leída con WIC
        let path = std::env::temp_dir().join(format!("msa-img-{}.bmp", std::process::id()));
        let src = Texture::from_bgra(&device, 2, 1, &[0, 0, 255, 255, 255, 0, 0, 255]).unwrap();
        src.save_bmp(&path).unwrap();
        let img = load_image(&device, path.to_str().unwrap()).unwrap();
        assert_eq!(img.size, (2, 1));
        assert_eq!(img.read_bgra().unwrap()[..3], [0, 0, 255]);
        std::fs::remove_file(path).unwrap();
        assert!(load_image(&device, "no-existe.png").is_err());
    }
}

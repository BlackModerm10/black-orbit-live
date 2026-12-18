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

    /// Como `from_bgra`, con mipmaps: una imagen muy reducida (un 4K en un recuadro pequeño) se filtra sin
    /// parpadeos (el compositor usa el mip que toca cuando se reduce más de 2x).
    pub fn from_bgra_mips(device: &ID3D11Device, width: u32, height: u32, px: &[u8]) -> Result<Self> {
        assert_eq!(px.len(), (width * height * 4) as usize);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 0, // la cadena entera
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as _,
            MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as _,
            ..Default::default()
        };
        let (mut tex, mut srv, mut rtv) = (None, None, None);
        unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut tex))?;
            let tex = tex.as_ref().unwrap();
            device.CreateShaderResourceView(tex, None, Some(&mut srv))?;
            device.CreateRenderTargetView(tex, None, Some(&mut rtv))?; // nivel 0
            let ctx = device.GetImmediateContext()?;
            ctx.UpdateSubresource(tex, 0, None, px.as_ptr().cast(), width * 4, 0);
            ctx.GenerateMips(srv.as_ref().unwrap());
        }
        Ok(Self { tex: tex.unwrap(), srv: srv.unwrap(), rtv: rtv.unwrap(), size: (width, height), mips: true })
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
    let (w, h, px) = decode_bgra(path)?;
    Texture::from_bgra_mips(device, w, h, &px)
}

/// Como `load_image` pero sin GPU: ancho, alto y píxeles BGRA premultiplicados (del primer fotograma si es animada).
/// Inicia COM en el hilo si hace falta (los emotes del chat se decodifican en un hilo propio).
pub fn decode_image(path: &str) -> Result<(u32, u32, Vec<u8>)> {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    // ya iniciado (incluso en otro modo) también vale para WIC
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    decode_bgra(path)
}

fn decode_bgra(path: &str) -> Result<(u32, u32, Vec<u8>)> {
    unsafe {
        let wic = wic()?;
        let dec = wic.CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
        let conv = wic.CreateFormatConverter()?;
        conv.Initialize(&dec.GetFrame(0)?, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let (mut w, mut h) = (0, 0);
        conv.GetSize(&mut w, &mut h)?;
        let mut px = vec![0u8; (w * h * 4) as usize];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
        Ok((w, h, px))
    }
}

/// Una LUT 3D (.cube) en la GPU.
#[derive(Clone)]
pub struct Lut {
    pub srv: ID3D11ShaderResourceView,
    /// Lado del cubo.
    pub size: u32,
}

unsafe impl Send for Lut {}

/// Lee una LUT .cube (Adobe/Resolve): `LUT_3D_SIZE N` y N³ filas «r g b», con el rojo cambiando más rápido.
/// shortcut: solo dominio 0–1 y sin LUT 1D (casi todas las de cine y de OBS son así); añadirlos si alguien los trae.
pub fn parse_cube(text: &str) -> std::result::Result<(u32, Vec<[f32; 3]>), String> {
    let (mut size, mut data) = (0u32, Vec::new());
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let mut w = line.split_whitespace();
        match w.next().unwrap() {
            "TITLE" => {}
            "LUT_3D_SIZE" => size = w.next().and_then(|v| v.parse().ok()).filter(|n| (2..=128).contains(n)).ok_or("LUT_3D_SIZE no válido (2–128)")?,
            "LUT_1D_SIZE" => return Err("solo se admiten LUT 3D".into()),
            k @ ("DOMAIN_MIN" | "DOMAIN_MAX") => {
                let want = if k == "DOMAIN_MIN" { 0.0 } else { 1.0 };
                if !w.all(|v| v.parse::<f32>() == Ok(want)) {
                    return Err(format!("{k} distinto de 0–1: no se admite"));
                }
            }
            first => {
                let mut rgb = [0.0; 3];
                for (i, v) in std::iter::once(first).chain(w).enumerate() {
                    *rgb.get_mut(i).ok_or(format!("fila con más de 3 valores: «{line}»"))? = v.parse().map_err(|_| format!("línea no válida: «{line}»"))?;
                }
                data.push(rgb);
            }
        }
    }
    if size == 0 {
        return Err("falta LUT_3D_SIZE".into());
    }
    if data.len() != (size * size * size) as usize {
        return Err(format!("la LUT de {size}³ necesita {} filas y tiene {}", size * size * size, data.len()));
    }
    Ok((size, data))
}

/// Abre una .cube y la sube como textura 3D (RGBA de 16 bits: filtrable en cualquier GPU).
pub fn load_lut(device: &ID3D11Device, path: &str) -> std::result::Result<Lut, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("no puedo leer {path}: {e}"))?;
    let (n, data) = parse_cube(&text)?;
    let px: Vec<u16> = data.iter().flat_map(|c| [c[0], c[1], c[2], 1.0]).map(|v| (v.clamp(0.0, 1.0) * 65535.0).round() as u16).collect();
    let desc = D3D11_TEXTURE3D_DESC {
        Width: n,
        Height: n,
        Depth: n,
        MipLevels: 1,
        Format: DXGI_FORMAT_R16G16B16A16_UNORM,
        Usage: D3D11_USAGE_IMMUTABLE,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as _,
        ..Default::default()
    };
    // el orden de la .cube (r, luego g, luego b) es el de la textura: x, filas y, capas z
    let init = D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr().cast(), SysMemPitch: n * 8, SysMemSlicePitch: n * n * 8 };
    let (mut tex, mut srv) = (None, None);
    unsafe {
        device.CreateTexture3D(&desc, Some(&init), Some(&mut tex)).map_err(|e| e.to_string())?;
        device.CreateShaderResourceView(tex.as_ref().unwrap(), None, Some(&mut srv)).map_err(|e| e.to_string())?;
    }
    Ok(Lut { srv: srv.unwrap(), size: n })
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
    fn parses_cube_luts() {
        let id = "# identidad 2x2x2\nTITLE \"x\"\nLUT_3D_SIZE 2\nDOMAIN_MIN 0 0 0\nDOMAIN_MAX 1.0 1 1\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
        let (n, d) = parse_cube(id).unwrap();
        assert_eq!((n, d.len(), d[1], d[6]), (2, 8, [1.0, 0.0, 0.0], [0.0, 1.0, 1.0]), "el rojo cambia más rápido");
        assert!(parse_cube("LUT_3D_SIZE 2\n0 0 0\n").unwrap_err().contains("8 filas"));
        assert!(parse_cube("0 0 0\n").is_err(), "sin tamaño");
        assert!(parse_cube("LUT_1D_SIZE 4\n").is_err());
        assert!(parse_cube("LUT_3D_SIZE 999\n").is_err());
        assert!(parse_cube("LUT_3D_SIZE 2\nDOMAIN_MAX 2 2 2\n").is_err());
        assert!(parse_cube("LUT_3D_SIZE 2\n0 0 x\n").is_err());
        assert!(parse_cube("LUT_3D_SIZE 2\n0 0 0 0\n").is_err());
    }

    #[test]
    #[ignore = "usa la GPU"]
    fn luts_become_3d_textures() {
        let (device, _) = encode::create_device().unwrap();
        let path = std::env::temp_dir().join(format!("msa-lut-{}.cube", std::process::id()));
        std::fs::write(&path, "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n").unwrap();
        assert_eq!(load_lut(&device, path.to_str().unwrap()).unwrap().size, 2);
        std::fs::remove_file(path).unwrap();
        assert!(load_lut(&device, "no-existe.cube").is_err());
    }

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

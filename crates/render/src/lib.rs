//! Compositor en la GPU (VID-04, DIN-14): dibuja capas (juego, imágenes, texto…) sobre lienzos BGRA.
//! Una misma fuente se comparte entre lienzos: el juego se captura una vez y se dibuja en el 16:9 y en el 9:16.

mod sources;

use std::{ffi::c_void, sync::Mutex};

pub use sources::{Lut, decode_image, load_image, load_lut, parse_cube, render_text};

use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::{
            Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, Fxc::D3DCompile, ID3DBlob},
            Direct3D11::*,
            Dxgi::Common::*,
        },
    },
    core::{Error, HRESULT, PCSTR, Result, s},
};

/// Textura BGRA que se puede dibujar (fuente) y sobre la que se puede dibujar (lienzo).
#[derive(Clone)]
pub struct Texture {
    pub tex: ID3D11Texture2D,
    pub srv: ID3D11ShaderResourceView,
    pub rtv: ID3D11RenderTargetView,
    pub size: (u32, u32),
    /// Tiene la cadena de mipmaps (imágenes fijas, ver `from_bgra_mips`).
    pub mips: bool,
}

// El dispositivo se crea con protección multihilo (ver encode::create_device).
unsafe impl Send for Texture {}

impl Texture {
    pub fn new(device: &ID3D11Device, width: u32, height: u32) -> Result<Self> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as _,
            ..Default::default()
        };
        let (mut tex, mut srv, mut rtv) = (None, None, None);
        unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut tex))?;
            let tex = tex.as_ref().unwrap();
            device.CreateShaderResourceView(tex, None, Some(&mut srv))?;
            device.CreateRenderTargetView(tex, None, Some(&mut rtv))?;
        }
        Ok(Self { tex: tex.unwrap(), srv: srv.unwrap(), rtv: rtv.unwrap(), size: (width, height), mips: false })
    }

    /// Copia los píxeles BGRA a memoria (lento: solo para fotos y tests, nunca por fotograma).
    pub fn read_bgra(&self) -> Result<Vec<u8>> {
        let (w, h) = self.size;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        unsafe {
            let device = self.tex.GetDevice()?;
            let mut st = None;
            device.CreateTexture2D(&desc, None, Some(&mut st))?;
            let st = st.unwrap();
            let ctx = device.GetImmediateContext()?;
            ctx.CopySubresourceRegion(&st, 0, 0, 0, 0, &self.tex, 0, None); // solo el nivel 0 si tiene mipmaps
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            for y in 0..h as usize {
                let row = (m.pData as *const u8).add(y * m.RowPitch as usize);
                px.extend_from_slice(std::slice::from_raw_parts(row, w as usize * 4));
            }
            ctx.Unmap(&st, 0);
        }
        Ok(px)
    }

    /// Guarda la textura como BMP de 32 bits (se abre con cualquier visor de imágenes).
    pub fn save_bmp(&self, path: &std::path::Path) -> std::io::Result<()> {
        let px = self.read_bgra().map_err(std::io::Error::other)?;
        let (w, h) = self.size;
        let mut f = Vec::with_capacity(54 + px.len());
        f.extend(b"BM");
        f.extend((54 + px.len() as u32).to_le_bytes());
        f.extend(0u32.to_le_bytes());
        f.extend(54u32.to_le_bytes());
        f.extend(40u32.to_le_bytes());
        f.extend((w as i32).to_le_bytes());
        f.extend((-(h as i32)).to_le_bytes()); // alto negativo: filas de arriba abajo
        f.extend(1u16.to_le_bytes());
        f.extend(32u16.to_le_bytes());
        f.extend([0u8; 24]);
        f.extend(px);
        std::fs::write(path, f)
    }
}

/// Una capa: qué parte de `source` (en píxeles) va a qué rectángulo del lienzo.
pub struct Layer<'a> {
    pub source: &'a Texture,
    pub crop: RECT,
    pub dest: RECT,
    pub opacity: f32,
    /// Ignorar el alfa de la fuente (se trata como opaca): la captura de juegos y monitores no trae un alfa fiable.
    pub opaque: bool,
    /// Grados en el sentido de las agujas del reloj, alrededor del centro de `dest`.
    pub rotation: f32,
    /// Espejo horizontal.
    pub flip: bool,
    /// Brillo (-1…1), contraste, saturación y gamma (1 = sin cambio).
    pub adjust: [f32; 4],
    /// Chroma key: color a quitar (RGB 0–1) y similitud, suavizado y quitar reflejo (0–1). Sin él, nada.
    pub key: Option<([f32; 3], [f32; 3])>,
    /// Esquinas redondeadas y marco: radio y grosor en píxeles del lienzo, y color del marco (RGBA 0–1).
    pub frame: Option<(f32, f32, [f32; 4])>,
    pub fx: Effects<'a>,
}

/// Cómo se mezcla una capa con lo de debajo. Con estados de blend fijos de D3D11 sobre alfa premultiplicado:
/// sumar (ONE, ONE), multiplicar (DEST_COLOR, INV_SRC_ALPHA), trama (INV_DEST_COLOR, ONE), restar (REV_SUBTRACT),
/// aclarar y oscurecer (MAX y MIN, que ignoran los factores: con opacidad parcial se aproximan; en oscurecer lo
/// transparente se pinta blanco en el sombreador para que no oscurezca).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Blend {
    #[default]
    Normal,
    Add,
    Multiply,
    Screen,
    Subtract,
    Lighten,
    Darken,
}

/// Filtros de vídeo de una capa (todo apagado por defecto: el sombreador se salta lo que no se usa).
#[derive(Clone, Copy, Default)]
pub struct Effects<'a> {
    /// Color key por distancia RGB: color (0–1), similitud y suavizado.
    pub color_key: Option<([f32; 3], f32, f32)>,
    /// Luma key: mínimo, máximo y suavizado (0–1).
    pub luma_key: Option<[f32; 3]>,
    /// Nitidez 0–1.
    pub sharpen: f32,
    /// Radio del desenfoque en píxeles de la fuente (hasta 16).
    pub blur: f32,
    /// Lado del bloque de pixelado en píxeles de la fuente (≤ 1 = sin).
    pub pixelate: f32,
    /// Desplazamiento continuo en píxeles de la fuente por segundo.
    pub scroll: [f32; 2],
    /// LUT e intensidad (0–1).
    pub lut: Option<(&'a Lut, f32)>,
    /// Imagen que recorta la capa (estirada a su rectángulo) y si usa su luminancia en vez del alfa.
    pub mask: Option<(&'a Texture, bool)>,
    /// Barrido luma (TRA-06) con la máscara: avance 0–1 y suavizado del borde (0–1); lo oscuro aparece antes.
    pub wipe: Option<(f32, f32)>,
    pub blend: Blend,
}

/// Sin corrección de color.
pub const NO_ADJUST: [f32; 4] = [0.0, 1.0, 1.0, 1.0];

impl<'a> Layer<'a> {
    /// La fuente entera en `dest`.
    pub fn full(source: &'a Texture, dest: RECT) -> Self {
        let crop = RECT { left: 0, top: 0, right: source.size.0 as i32, bottom: source.size.1 as i32 };
        Self { source, crop, dest, opacity: 1.0, opaque: false, rotation: 0.0, flip: false, adjust: NO_ADJUST, key: None, frame: None, fx: Effects::default() }
    }
}

#[repr(C)]
struct Consts {
    pos: [f32; 8], // esquinas sup. izq., sup. der., inf. izq., inf. der. en coordenadas de recorte (-1..1)
    uv: [f32; 4],  // u0, v0, u1, v1
    opacity: f32,
    opaque: f32,
    tex_size: [f32; 2],
    adjust: [f32; 4],
    key_color: [f32; 4], // rgb y w = 1 si hay chroma key
    key: [f32; 4],       // similitud, suavizado, quitar reflejo
    shape: [f32; 4],     // ancho y alto de la capa en píxeles, radio de las esquinas, grosor del marco
    border: [f32; 4],    // color del marco, premultiplicado
    ck_color: [f32; 4],  // color key: rgb y w = 1 si hay
    fx0: [f32; 4],       // color key similitud y suavizado, luma key (1 = sí), nitidez
    luma: [f32; 4],      // luma key mín., máx., suavizado
    fx1: [f32; 4],       // desenfoque (px), pixelado (px), mip a usar (0 = bicúbico), 1 = oscurecer
    scroll: [f32; 4],    // desplazamiento (fracción de la parte visible) y w = 1 si desplaza
    fx2: [f32; 4],       // intensidad de la LUT, máscara (1 alfa, 2 luminancia), lado de la LUT
    fx3: [f32; 4],       // barrido luma: avance, suavizado y z = 1 si hay
}

const SHADER: &str = r#"
cbuffer C : register(b0) { float4 p01; float4 p23; float4 uv; float opacity; float opaque; float2 texSize; float4 adj; float4 keyColor; float4 key; float4 shape; float4 border;
    float4 ckColor; float4 fx0; float4 luma; float4 fx1; float4 scroll; float4 fx2; float4 fx3; };
struct V { float4 pos : SV_Position; float2 uv : TEXCOORD0; float2 t : TEXCOORD1; };
V vs(uint id : SV_VertexID) {
    float2 t = float2(id & 1, id >> 1);
    V o;
    float2 c[4] = { p01.xy, p01.zw, p23.xy, p23.zw };
    o.pos = float4(c[id], 0, 1);
    o.uv = float2(lerp(uv.x, uv.z, t.x), lerp(uv.y, uv.w, t.y));
    o.t = t; // posición dentro de la capa (0..1), para las esquinas y el marco
    return o;
}
Texture2D tex : register(t0);
Texture2D mask : register(t1);
Texture3D lut : register(t2);
SamplerState smp : register(s0); // con repetición si la capa se desplaza
SamplerState clampSmp : register(s1);

// Bicúbico Catmull-Rom con 9 lecturas bilineales (en vez de 16). A escala 1:1 devuelve el píxel exacto.
float4 bicubic(float2 uv) {
    float2 p = uv * texSize;
    float2 p1 = floor(p - 0.5) + 0.5;
    float2 f = p - p1;
    float2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    float2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    float2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    float2 w3 = f * f * (-0.5 + 0.5 * f);
    float2 w12 = w1 + w2;
    float2 t0 = (p1 - 1) / texSize;
    float2 t12 = (p1 + w2 / w12) / texSize;
    float2 t3 = (p1 + 2) / texSize;
    float4 c = 0;
    c += tex.SampleLevel(smp, float2(t0.x, t0.y), 0) * w0.x * w0.y;
    c += tex.SampleLevel(smp, float2(t12.x, t0.y), 0) * w12.x * w0.y;
    c += tex.SampleLevel(smp, float2(t3.x, t0.y), 0) * w3.x * w0.y;
    c += tex.SampleLevel(smp, float2(t0.x, t12.y), 0) * w0.x * w12.y;
    c += tex.SampleLevel(smp, float2(t12.x, t12.y), 0) * w12.x * w12.y;
    c += tex.SampleLevel(smp, float2(t3.x, t12.y), 0) * w3.x * w12.y;
    c += tex.SampleLevel(smp, float2(t0.x, t3.y), 0) * w0.x * w3.y;
    c += tex.SampleLevel(smp, float2(t12.x, t3.y), 0) * w12.x * w3.y;
    c += tex.SampleLevel(smp, float2(t3.x, t3.y), 0) * w3.x * w3.y;
    return c;
}

// Desenfoque gaussiano (sigma = r/2) con 8x8 lecturas bilineales separadas r/4 px: cada una ya promedia 2x2 píxeles.
// shortcut: con radio > 8 px los huecos entre lecturas dejan algo de grano en bordes duros; pasar a dos pasadas separables si molesta
float4 blur(float2 uv, float r) {
    float s = r / 4;
    float4 acc = 0;
    float wsum = 0;
    [unroll] for (int y = 0; y < 8; y++) {
        [unroll] for (int x = 0; x < 8; x++) {
            float2 o = (float2(x, y) - 3.5) * s;
            float w = exp(-dot(o, o) / (0.5 * r * r));
            acc += tex.SampleLevel(smp, uv + o / texSize, 0) * w;
            wsum += w;
        }
    }
    return acc / wsum;
}

// Las texturas guardan alfa premultiplicado: así el filtrado no deja halos oscuros en los bordes transparentes.
// Cada filtro va en una rama uniforme ([branch]): una capa que no lo usa no paga sus lecturas.
float4 ps(V i) : SV_Target {
    float2 st = i.uv;
    [branch] if (scroll.w > 0) {
        // se repite dentro de la parte recortada
        float2 span = uv.zw - uv.xy;
        st = uv.xy + frac((st - uv.xy) / span + scroll.xy) * span;
    }
    [branch] if (fx1.y > 1) st = (floor(st * texSize / fx1.y) + 0.5) * fx1.y / texSize;
    float4 c;
    [branch] if (fx1.x > 0) c = blur(st, fx1.x);
    else [branch] if (fx1.y > 1) c = tex.SampleLevel(smp, st, 0);
    else [branch] if (fx1.z > 0) c = tex.SampleLevel(smp, st, fx1.z); // trilineal al reducir más de 2x
    else c = bicubic(st);
    [branch] if (fx0.w > 0) {
        // máscara de enfoque: se resta el promedio de los 4 vecinos
        float2 d = 1 / texSize;
        float4 n = tex.SampleLevel(smp, st + float2(d.x, 0), 0) + tex.SampleLevel(smp, st - float2(d.x, 0), 0)
                 + tex.SampleLevel(smp, st + float2(0, d.y), 0) + tex.SampleLevel(smp, st - float2(0, d.y), 0);
        c += (c - n * 0.25) * fx0.w * 2;
    }
    c.a = max(c.a, opaque);
    c = clamp(c, 0, 1); // Catmull-Rom se pasa un poco de rango en los bordes duros
    c.rgb = min(c.rgb, c.a);
    // chroma key (como en OBS): lo que está cerca del color clave en el plano de color (Cb, Cr) se vuelve
    // transparente, con un borde suave; el verde que rebota en la persona se apaga hacia gris
    if (keyColor.w > 0 && c.a > 0) {
        float3 rgb = c.rgb / c.a;
        float3x2 m = float3x2(-0.1146, 0.5, -0.3854, -0.4542, 0.5, -0.0458);
        float d = distance(mul(rgb, m), mul(keyColor.rgb, m));
        float a = saturate((d - key.x) / max(key.y, 0.0001));
        float gray = dot(rgb, float3(0.2126, 0.7152, 0.0722));
        float spill = pow(saturate(d / (key.x + key.y + 0.0001)), 1.5);
        rgb = lerp(rgb, lerp(gray, rgb, spill), key.z);
        c = float4(rgb, 1) * (c.a * a);
    }
    // color key: como el chroma, pero por distancia en RGB
    [branch] if (ckColor.w > 0 && c.a > 0) {
        float d = distance(c.rgb / c.a, ckColor.rgb);
        c *= saturate((d - fx0.x) / max(fx0.y, 0.0001));
    }
    // luma key: se queda lo que tiene la luminancia entre mín. y máx., con borde suave
    [branch] if (fx0.z > 0 && c.a > 0) {
        float l = dot(c.rgb / c.a, float3(0.2126, 0.7152, 0.0722));
        float s = max(luma.z, 0.0001);
        c *= smoothstep(luma.x - s, luma.x, l) * (1 - smoothstep(luma.y, luma.y + s, l));
    }
    // corrección de color sobre el color sin premultiplicar (si no, oscurecería los bordes semitransparentes)
    if (any(adj != float4(0, 1, 1, 1)) && c.a > 0) {
        float3 rgb = c.rgb / c.a;
        rgb = pow(rgb, 1.0 / adj.w);
        rgb = (rgb - 0.5) * adj.y + 0.5 + adj.x;
        rgb = lerp(dot(rgb, float3(0.2126, 0.7152, 0.0722)), rgb, adj.z);
        c.rgb = saturate(rgb) * c.a;
    }
    [branch] if (fx2.x > 0 && c.a > 0) {
        float3 rgb = saturate(c.rgb / c.a);
        float3 g = lut.SampleLevel(clampSmp, rgb * (fx2.z - 1) / fx2.z + 0.5 / fx2.z, 0).rgb;
        c.rgb = lerp(rgb, g, fx2.x) * c.a;
    }
    // esquinas redondeadas y marco: distancia con signo al borde del rectángulo redondeado, en píxeles,
    // con 1 px de suavizado; el marco va por dentro del borde
    if (shape.z > 0 || shape.w > 0) {
        float2 p = (i.t - 0.5) * shape.xy;
        float r = min(shape.z, min(shape.x, shape.y) * 0.5);
        float2 q = abs(p) - (shape.xy * 0.5 - r);
        float d = length(max(q, 0)) + min(max(q.x, q.y), 0) - r;
        if (shape.w > 0) {
            float inner = saturate(0.5 - (d + shape.w));
            c = c * inner + border * (1 - inner);
        }
        c *= saturate(0.5 - d);
    }
    // máscara de imagen, estirada al rectángulo de la capa
    [branch] if (fx2.y > 0) {
        float4 m = mask.SampleLevel(clampSmp, i.t, 0);
        float l = dot(m.rgb, float3(0.2126, 0.7152, 0.0722));
        // barrido luma: el umbral recorre 0..1+suavizado, así empieza con todo fuera y acaba con todo dentro
        if (fx3.z > 0) c *= smoothstep(l, l + fx3.y, fx3.x * (1 + fx3.y));
        else c *= fx2.y > 1.5 ? l : m.a;
    }
    c *= opacity;
    // oscurecer (MIN): lo transparente se vuelve blanco para no oscurecer lo de debajo
    [branch] if (fx1.w > 0) c.rgb += 1 - c.a;
    return c;
}
"#;

pub struct Compositor {
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    consts: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    /// Igual pero repitiendo la textura: para el desplazamiento continuo.
    wrap: ID3D11SamplerState,
    /// Uno por modo de `Blend`, en su orden.
    blends: Vec<ID3D11BlendState>,
    raster: ID3D11RasterizerState,
    /// Reloj del desplazamiento continuo.
    start: std::time::Instant,
}

unsafe impl Send for Compositor {}

impl Compositor {
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        let vs_code = compile(s!("vs"), s!("vs_4_0"))?;
        let ps_code = compile(s!("ps"), s!("ps_4_0"))?;
        let (mut vs, mut ps, mut consts, mut sampler, mut wrap, mut raster) = (None, None, None, None, None, None);
        let mut blends = Vec::new();
        unsafe {
            device.CreateVertexShader(blob(&vs_code), None, Some(&mut vs))?;
            device.CreatePixelShader(blob(&ps_code), None, Some(&mut ps))?;
            let cb = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Consts>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            device.CreateBuffer(&cb, None, Some(&mut consts))?;
            // bicúbico hasta reducir a la mitad; las imágenes con mipmaps usan el trilineal al reducir más
            let sd = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            device.CreateSamplerState(&sd, Some(&mut sampler))?;
            let wd = D3D11_SAMPLER_DESC { AddressU: D3D11_TEXTURE_ADDRESS_WRAP, AddressV: D3D11_TEXTURE_ADDRESS_WRAP, ..sd };
            device.CreateSamplerState(&wd, Some(&mut wrap))?;
            // en el orden de `Blend`; el alfa siempre se compone como en normal
            use D3D11_BLEND_OP_ADD as ADD;
            for (src, dst, op) in [
                (D3D11_BLEND_ONE, D3D11_BLEND_INV_SRC_ALPHA, ADD),
                (D3D11_BLEND_ONE, D3D11_BLEND_ONE, ADD),
                (D3D11_BLEND_DEST_COLOR, D3D11_BLEND_INV_SRC_ALPHA, ADD),
                (D3D11_BLEND_INV_DEST_COLOR, D3D11_BLEND_ONE, ADD),
                (D3D11_BLEND_ONE, D3D11_BLEND_ONE, D3D11_BLEND_OP_REV_SUBTRACT), // destino - fuente
                (D3D11_BLEND_ONE, D3D11_BLEND_ONE, D3D11_BLEND_OP_MAX),
                (D3D11_BLEND_ONE, D3D11_BLEND_ONE, D3D11_BLEND_OP_MIN),
            ] {
                let mut bd = D3D11_BLEND_DESC::default();
                bd.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                    BlendEnable: true.into(),
                    SrcBlend: src,
                    DestBlend: dst,
                    BlendOp: op,
                    SrcBlendAlpha: D3D11_BLEND_ONE,
                    DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                    BlendOpAlpha: ADD,
                    RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
                };
                let mut b = None;
                device.CreateBlendState(&bd, Some(&mut b))?;
                blends.push(b.unwrap());
            }
            let rd = D3D11_RASTERIZER_DESC { FillMode: D3D11_FILL_SOLID, CullMode: D3D11_CULL_NONE, DepthClipEnable: true.into(), ..Default::default() };
            device.CreateRasterizerState(&rd, Some(&mut raster))?;
        }
        Ok(Self {
            ctx: unsafe { device.GetImmediateContext()? },
            vs: vs.unwrap(),
            ps: ps.unwrap(),
            consts: consts.unwrap(),
            sampler: sampler.unwrap(),
            wrap: wrap.unwrap(),
            blends,
            raster: raster.unwrap(),
            start: std::time::Instant::now(),
        })
    }

    /// Borra `canvas` con `background` (RGBA 0..1) y dibuja las capas en orden (la última queda encima).
    pub fn draw(&self, canvas: &Texture, background: [f32; 4], layers: &[Layer]) -> Result<()> {
        let (cw, ch) = (canvas.size.0 as f32, canvas.size.1 as f32);
        let c = &self.ctx;
        unsafe {
            c.ClearRenderTargetView(&canvas.rtv, &background);
            c.OMSetRenderTargets(Some(&[Some(canvas.rtv.clone())]), None);
            c.OMSetBlendState(&self.blends[0], None, 0xffff_ffff);
            c.RSSetState(&self.raster);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: cw, Height: ch, MaxDepth: 1.0, ..Default::default() }]));
            c.IASetInputLayout(None);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            c.VSSetShader(&self.vs, None);
            c.PSSetShader(&self.ps, None);
            c.VSSetConstantBuffers(0, Some(&[Some(self.consts.clone())]));
            c.PSSetConstantBuffers(0, Some(&[Some(self.consts.clone())]));
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone()), Some(self.sampler.clone())]));
        }
        let secs = self.start.elapsed().as_secs_f64();
        let (mut blend, mut wrapping) = (Blend::Normal, false);
        for l in layers {
            let (sw, sh) = (l.source.size.0 as f32, l.source.size.1 as f32);
            let d = l.dest;
            // las esquinas giran en píxeles (no en -1..1) para que un lienzo no cuadrado no deforme la capa
            let (cx, cy) = ((d.left + d.right) as f32 / 2.0, (d.top + d.bottom) as f32 / 2.0);
            let (hw, hh) = ((d.right - d.left) as f32 / 2.0, (d.bottom - d.top) as f32 / 2.0);
            let (sin, cos) = l.rotation.to_radians().sin_cos();
            let mut pos = [0.0; 8];
            for (i, (x, y)) in [(-hw, -hh), (hw, -hh), (-hw, hh), (hw, hh)].into_iter().enumerate() {
                pos[i * 2] = (cx + x * cos - y * sin) / cw * 2.0 - 1.0;
                pos[i * 2 + 1] = 1.0 - (cy + x * sin + y * cos) / ch * 2.0;
            }
            let (u0, u1) = (l.crop.left as f32 / sw, l.crop.right as f32 / sw);
            let (u0, u1) = if l.flip { (u1, u0) } else { (u0, u1) };
            let fx = &l.fx;
            let (crop_w, crop_h) = ((l.crop.right - l.crop.left) as f64, (l.crop.bottom - l.crop.top) as f64);
            // el desplazamiento se calcula aquí en f64 y en vueltas (0..1): en f32, tras horas, perdería precisión
            let scrolling = fx.scroll != [0.0; 2];
            let turn = |speed: f32, span: f64| (speed as f64 * secs / span.max(1.0)).rem_euclid(1.0) as f32;
            let scroll = if scrolling { [turn(fx.scroll[0], crop_w), turn(fx.scroll[1], crop_h), 0.0, 1.0] } else { [0.0; 4] };
            // mip que toca si se reduce más de 2x (con mipmaps); si no, bicúbico
            let reduce = (crop_w / (hw as f64 * 2.0).max(1.0)).min(crop_h / (hh as f64 * 2.0).max(1.0));
            let lod = if l.source.mips && reduce > 2.0 { reduce.log2() as f32 } else { 0.0 };
            let k = Consts {
                pos,
                uv: [u0, l.crop.top as f32 / sh, u1, l.crop.bottom as f32 / sh],
                opacity: l.opacity,
                opaque: if l.opaque { 1.0 } else { 0.0 },
                tex_size: [sw, sh],
                adjust: l.adjust,
                key_color: l.key.map_or([0.0; 4], |(c, _)| [c[0], c[1], c[2], 1.0]),
                key: l.key.map_or([0.0; 4], |(_, k)| [k[0], k[1], k[2], 0.0]),
                shape: l.frame.map_or([0.0; 4], |(r, w, _)| [hw * 2.0, hh * 2.0, r, w]),
                border: l.frame.map_or([0.0; 4], |(_, _, c)| [c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]]),
                ck_color: fx.color_key.map_or([0.0; 4], |(c, _, _)| [c[0], c[1], c[2], 1.0]),
                fx0: [fx.color_key.map_or(0.0, |k| k.1), fx.color_key.map_or(0.0, |k| k.2), fx.luma_key.map_or(0.0, |_| 1.0), fx.sharpen],
                luma: fx.luma_key.map_or([0.0; 4], |k| [k[0], k[1], k[2], 0.0]),
                fx1: [fx.blur, fx.pixelate, lod, if fx.blend == Blend::Darken { 1.0 } else { 0.0 }],
                scroll,
                fx2: [fx.lut.map_or(0.0, |l| l.1), fx.mask.map_or(0.0, |m| if m.1 { 2.0 } else { 1.0 }), fx.lut.map_or(0.0, |l| l.0.size as f32), 0.0],
                fx3: fx.wipe.filter(|_| fx.mask.is_some()).map_or([0.0; 4], |(p, s)| [p, s.max(0.001), 1.0, 0.0]),
            };
            unsafe {
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                c.Map(&self.consts, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
                std::ptr::write(m.pData as *mut Consts, k);
                c.Unmap(&self.consts, 0);
                // los estados solo se cambian cuando cambian (casi todas las capas van en normal y sin desplazar)
                if fx.blend != blend {
                    blend = fx.blend;
                    c.OMSetBlendState(&self.blends[blend as usize], None, 0xffff_ffff);
                }
                if scrolling != wrapping {
                    wrapping = scrolling;
                    c.PSSetSamplers(0, Some(&[Some(if wrapping { &self.wrap } else { &self.sampler }.clone())]));
                }
                c.PSSetShaderResources(0, Some(&[Some(l.source.srv.clone()), fx.mask.map(|m| m.0.srv.clone()), fx.lut.map(|l| l.0.srv.clone())]));
                c.Draw(4, 0);
            }
        }
        unsafe {
            // soltar fuente y lienzo: la captura copia sobre la fuente y el conversor lee el lienzo
            c.PSSetShaderResources(0, Some(&[None, None, None]));
            c.OMSetRenderTargets(None, None);
        }
        Ok(())
    }
}

fn compile(entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    let (mut code, mut errors) = (None, None);
    let r = unsafe {
        D3DCompile(SHADER.as_ptr() as *const c_void, SHADER.len(), s!("compositor"), None, None, entry, target, 0, 0, &mut code, Some(&mut errors))
    };
    if let Err(e) = r {
        let msg = errors.map(|b| String::from_utf8_lossy(blob(&b)).into_owned()).unwrap_or_default();
        return Err(Error::new(HRESULT(e.code().0), format!("shader: {msg}")));
    }
    Ok(code.unwrap())
}

fn blob(b: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) }
}

/// Último fotograma de una captura, compartido entre el hilo de captura (escribe) y el reloj de 60 FPS (lee).
pub struct FrameSlot {
    device: ID3D11Device,
    frame: Mutex<Option<Texture>>,
    /// Fotogramas recibidos desde el inicio: el motor mide así los FPS reales del juego.
    pub stored: std::sync::atomic::AtomicU32,
}

unsafe impl Send for FrameSlot {}
unsafe impl Sync for FrameSlot {}

impl FrameSlot {
    pub fn new(device: &ID3D11Device) -> Self {
        Self { device: device.clone(), frame: Mutex::new(None), stored: Default::default() }
    }

    /// Copia un fotograma BGRA; si cambió de tamaño (ventana redimensionada) se crea una textura nueva.
    pub fn store(&self, src: &ID3D11Texture2D) -> Result<()> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { src.GetDesc(&mut desc) };
        let mut slot = self.frame.lock().unwrap();
        if slot.as_ref().is_none_or(|t| t.size != (desc.Width, desc.Height)) {
            *slot = Some(Texture::new(&self.device, desc.Width, desc.Height)?);
        }
        unsafe { self.device.GetImmediateContext()?.CopyResource(&slot.as_ref().unwrap().tex, src) };
        self.stored.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// Guarda un fotograma que viene de la CPU (webcam), BGRA opaco de arriba abajo.
    pub fn store_bgra(&self, width: u32, height: u32, px: &[u8]) -> Result<()> {
        let mut slot = self.frame.lock().unwrap();
        if slot.as_ref().is_none_or(|t| t.size != (width, height)) {
            *slot = Some(Texture::new(&self.device, width, height)?);
        }
        let t = slot.as_ref().unwrap();
        unsafe { self.device.GetImmediateContext()?.UpdateSubresource(&t.tex, 0, None, px.as_ptr().cast(), width * 4, 0) };
        self.stored.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    /// Sin fotograma: la capa del juego deja de dibujarse (por ejemplo, el juego se cerró).
    pub fn clear(&self) {
        *self.frame.lock().unwrap() = None;
    }

    pub fn latest(&self) -> Option<Texture> {
        self.frame.lock().unwrap().clone()
    }
}

/// Copia reducida de un lienzo para la vista previa de la interfaz (EST-03). Se lee de la GPU sin esperar, de una
/// rueda de copias: la de un tick antes a veces aún no estaba (a 60 FPS la GPU tiene 16 ms y comparte con el resto)
/// y se perdía la imagen; con tres se lee la más nueva ya terminada y el reloj nunca se para por ella.
pub struct Preview {
    tex: Texture,
    staging: Vec<ID3D11Texture2D>,
    /// Copias pedidas y aún no leídas, de la más vieja a la más nueva (índices de `staging`).
    pending: std::collections::VecDeque<usize>,
}

/// Copias en vuelo de cada vista previa.
const PREVIEW_RING: usize = 3;

/// El tamaño de una vista previa con el lado largo de `long`. En enteros: con `f32`, 22 anchos de un lienzo de
/// 1920 daban un píxel menos, el motor la rehacía en cada tick (no era del tamaño pedido) y no salía ninguna imagen.
pub fn preview_size((w, h): (u32, u32), long: u32) -> (u32, u32) {
    let max = w.max(h).max(1) as u64;
    let side = |s: u32| ((s as u64 * long as u64 / max) as u32).max(2);
    (side(w), side(h))
}

impl Preview {
    /// Con el lado largo de `long` píxeles y la forma del lienzo.
    pub fn new(device: &ID3D11Device, canvas: (u32, u32), long: u32) -> Result<Self> {
        let size = preview_size(canvas, long);
        let tex = Texture::new(device, size.0, size.1)?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut staging = Vec::with_capacity(PREVIEW_RING);
        for _ in 0..PREVIEW_RING {
            let mut st = None;
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut st))? };
            staging.push(st.unwrap());
        }
        Ok(Self { tex, staging, pending: Default::default() })
    }

    pub fn size(&self) -> (u32, u32) {
        self.tex.size
    }

    /// Los píxeles BGRA de la copia más vieja que la GPU ya terminó, y pide otra.
    pub fn frame(&mut self, comp: &Compositor, canvas: &Texture) -> Result<Option<Vec<u8>>> {
        let ctx = &comp.ctx;
        let mut out = None;
        // una por llamada y en orden: la GPU las termina a ráfagas (dos a la vez tras un tick sin ninguna) y quedarse
        // con la más nueva dejaba un hueco; así llegan al ritmo del motor, con un tick más de retraso como mucho.
        // Solo con la rueda llena se salta a la más nueva, para no ir cada vez más atrasada
        while let Some(&i) = self.pending.front() {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            match unsafe { ctx.Map(&self.staging[i], 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut m)) } {
                Ok(()) => {
                    self.pending.pop_front();
                    if self.pending.len() + 1 == self.staging.len() {
                        let mut next = D3D11_MAPPED_SUBRESOURCE::default();
                        let j = self.pending[0];
                        if unsafe { ctx.Map(&self.staging[j], 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut next)) }.is_ok() {
                            unsafe {
                                ctx.Unmap(&self.staging[j], 0);
                                ctx.Unmap(&self.staging[i], 0);
                            }
                            continue;
                        }
                    }
                    let (w, h) = self.tex.size;
                    let mut px = Vec::with_capacity((w * h * 4) as usize);
                    for y in 0..h as usize {
                        let row = unsafe { (m.pData as *const u8).add(y * m.RowPitch as usize) };
                        px.extend_from_slice(unsafe { std::slice::from_raw_parts(row, w as usize * 4) });
                    }
                    unsafe { ctx.Unmap(&self.staging[i], 0) };
                    out = Some(px);
                    break;
                }
                Err(e) if e.code() == windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAS_STILL_DRAWING => break,
                Err(e) => return Err(e),
            }
        }
        // con todas en vuelo no se pide otra: la GPU va atrasada y una más solo la cargaría
        let Some(free) = (0..self.staging.len()).find(|i| !self.pending.contains(i)) else { return Ok(out) };
        let (w, h) = self.tex.size;
        let full = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
        comp.draw(&self.tex, [0.0, 0.0, 0.0, 1.0], &[Layer { opaque: true, ..Layer::full(canvas, full) }])?;
        unsafe {
            ctx.CopyResource(&self.staging[free], &self.tex.tex);
            // sin Flush la copia se queda en la cola del contexto hasta que otra cosa la envíe: sin emitir nadie lo
            // hace, y al ir a leerla aún no había empezado
            ctx.Flush();
        }
        self.pending.push_back(free);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_preview_has_the_long_side_asked_for() {
        for canvas in [(1920, 1080), (1080, 1920), (1280, 720), (2560, 1440), (1080, 1080)] {
            for long in 128..=canvas.0.max(canvas.1) {
                let (w, h) = preview_size(canvas, long);
                assert_eq!(w.max(h), long, "{canvas:?} a {long}");
            }
        }
        assert_eq!(preview_size((1920, 1080), 640), (640, 360));
    }

    #[test]
    fn shader_compiles() {
        compile(s!("vs"), s!("vs_4_0")).unwrap();
        compile(s!("ps"), s!("ps_4_0")).unwrap();
    }

    #[test]
    fn consts_match_hlsl_layout() {
        assert_eq!(size_of::<Consts>(), 256); // múltiplo de 16, como exige un constant buffer
    }

    fn pixel(t: &Texture, x: u32, y: u32) -> [u8; 4] {
        let px = t.read_bgra().unwrap();
        let i = ((y * t.size.0 + x) * 4) as usize;
        px[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn rotates_and_flips() {
        let (device, _) = encode::create_device().unwrap();
        let comp = Compositor::new(&device).unwrap();
        // mitad izquierda roja, derecha verde
        let src = Texture::from_bgra(&device, 2, 1, &[0, 0, 255, 255, 0, 255, 0, 255]).unwrap();
        let canvas = Texture::new(&device, 4, 4).unwrap();
        let full = RECT { left: 0, top: 0, right: 4, bottom: 4 };
        let red = |p: [u8; 4]| p[2] > 200 && p[1] < 60;
        let green = |p: [u8; 4]| p[1] > 200 && p[2] < 60;
        comp.draw(&canvas, [0.0; 4], &[Layer { rotation: 90.0, ..Layer::full(&src, full) }]).unwrap();
        assert!(red(pixel(&canvas, 0, 0)) && red(pixel(&canvas, 3, 0)), "girada 90°: la izquierda pasa arriba");
        assert!(green(pixel(&canvas, 0, 3)) && green(pixel(&canvas, 3, 3)));
        comp.draw(&canvas, [0.0; 4], &[Layer { flip: true, ..Layer::full(&src, full) }]).unwrap();
        assert!(green(pixel(&canvas, 0, 1)) && red(pixel(&canvas, 3, 1)), "en espejo: verde a la izquierda");
    }

    #[test]
    fn rounds_corners_and_draws_a_frame() {
        let (device, _) = encode::create_device().unwrap();
        let comp = Compositor::new(&device).unwrap();
        let src = Texture::from_bgra(&device, 1, 1, &[0, 0, 255, 255]).unwrap(); // rojo
        let canvas = Texture::new(&device, 40, 40).unwrap();
        let full = RECT { left: 0, top: 0, right: 40, bottom: 40 };
        // radio 15 y marco blanco de 4 px, sobre fondo azul
        let frame = Some((15.0, 4.0, [1.0, 1.0, 1.0, 1.0]));
        comp.draw(&canvas, [0.0, 0.0, 1.0, 1.0], &[Layer { frame, ..Layer::full(&src, full) }]).unwrap();
        let (corner, edge, mid) = (pixel(&canvas, 0, 0), pixel(&canvas, 20, 1), pixel(&canvas, 20, 20));
        assert!(corner[0] > 200 && corner[2] < 60, "la esquina se recorta y se ve el fondo: {corner:?}");
        assert!(edge.iter().take(3).all(|v| *v > 200), "el borde es el marco blanco: {edge:?}");
        assert!(mid[2] > 200 && mid[0] < 60, "el centro sigue rojo: {mid:?}");
    }

    #[test]
    fn chroma_key_removes_green_and_keeps_the_rest() {
        let (device, _) = encode::create_device().unwrap();
        let comp = Compositor::new(&device).unwrap();
        // mitad izquierda roja, derecha verde; sobre fondo azul
        let src = Texture::from_bgra(&device, 2, 1, &[0, 0, 255, 255, 0, 255, 0, 255]).unwrap();
        let canvas = Texture::new(&device, 4, 1).unwrap();
        let full = RECT { left: 0, top: 0, right: 4, bottom: 1 };
        let key = Some(([0.0, 1.0, 0.0], [0.4, 0.08, 0.1]));
        comp.draw(&canvas, [0.0, 0.0, 1.0, 1.0], &[Layer { key, ..Layer::full(&src, full) }]).unwrap();
        let (l, r) = (pixel(&canvas, 0, 0), pixel(&canvas, 3, 0));
        assert!(l[2] > 200 && l[0] < 60, "el rojo se queda: {l:?}");
        assert!(r[0] > 200 && r[1] < 60, "el verde se vuelve transparente y se ve el fondo azul: {r:?}");
    }

    #[test]
    #[ignore = "usa la GPU"]
    fn video_filters_and_blend_modes() {
        let (device, _) = encode::create_device().unwrap();
        let comp = Compositor::new(&device).unwrap();
        let canvas = Texture::new(&device, 4, 1).unwrap();
        let full = RECT { left: 0, top: 0, right: 4, bottom: 1 };
        // negro a la izquierda, blanco a la derecha, sobre fondo azul
        let bw = Texture::from_bgra(&device, 2, 1, &[0, 0, 0, 255, 255, 255, 255, 255]).unwrap();
        let blue = [0.0, 0.0, 1.0, 1.0];
        let draw = |fx: Effects| {
            comp.draw(&canvas, blue, &[Layer { fx, ..Layer::full(&bw, full) }]).unwrap();
            (pixel(&canvas, 0, 0), pixel(&canvas, 3, 0))
        };
        let (l, r) = draw(Effects { luma_key: Some([0.2, 1.0, 0.05]), ..Default::default() });
        assert!(l[0] > 200 && l[2] < 60 && r[1] > 200, "luma key: el negro se va: {l:?} {r:?}");
        let (l, r) = draw(Effects { color_key: Some(([1.0; 3], 0.2, 0.05)), ..Default::default() });
        assert!(l[0] < 60 && r[0] > 200 && r[1] < 60, "color key: el blanco se va: {l:?} {r:?}");
        let (l, r) = draw(Effects { blend: Blend::Multiply, ..Default::default() });
        assert!(l[0] < 60 && r == [255, 0, 0, 255], "multiplicar: {l:?} {r:?}");
        let (l, r) = draw(Effects { blend: Blend::Add, ..Default::default() });
        assert!(l[0] > 200 && l[1] < 60 && r[1] > 200, "sumar: {l:?} {r:?}");
        let (l, r) = draw(Effects { blend: Blend::Darken, ..Default::default() });
        assert!(l[0] < 60 && r == [255, 0, 0, 255], "oscurecer: {l:?} {r:?}");
        let (_, r) = draw(Effects { blend: Blend::Subtract, ..Default::default() });
        assert!(r[0] < 60, "restar: blanco quita el azul: {r:?}");
        let (l, r) = draw(Effects { pixelate: 2.0, ..Default::default() });
        assert_eq!(l, r, "pixelado de 2 px: un solo bloque");
        let (l, _) = draw(Effects { blur: 2.0, ..Default::default() });
        assert!(l[1] > 20, "desenfoque: el negro se aclara junto al blanco: {l:?}");
        let mask = Texture::from_bgra(&device, 2, 1, &[0, 0, 0, 0, 255, 255, 255, 255]).unwrap();
        let (l, r) = draw(Effects { mask: Some((&mask, false)), ..Default::default() });
        assert!(l[0] > 200 && r[1] > 200, "máscara: la izquierda se recorta: {l:?} {r:?}");
        // barrido luma a mitad: donde la máscara es negra la capa (negra) ya se ve; donde es blanca, aún el fondo azul
        let (l, r) = draw(Effects { mask: Some((&mask, true)), wipe: Some((0.5, 0.1)), ..Default::default() });
        assert!(l[0] < 60 && r[0] > 200 && r[1] < 60, "barrido luma: {l:?} {r:?}");
        // un 64x64 a 4x1 usa los mipmaps sin fallar
        let big = Texture::from_bgra_mips(&device, 64, 64, &[255; 64 * 64 * 4]).unwrap();
        comp.draw(&canvas, blue, &[Layer::full(&big, full)]).unwrap();
        assert_eq!(pixel(&canvas, 1, 0), [255; 4]);
        let path = std::env::temp_dir().join(format!("msa-lutfx-{}.cube", std::process::id()));
        // LUT que invierte
        std::fs::write(&path, "LUT_3D_SIZE 2\n1 1 1\n0 1 1\n1 0 1\n0 0 1\n1 1 0\n0 1 0\n1 0 0\n0 0 0\n").unwrap();
        let lut = load_lut(&device, path.to_str().unwrap()).unwrap();
        std::fs::remove_file(path).unwrap();
        let (l, r) = draw(Effects { lut: Some((&lut, 1.0)), ..Default::default() });
        assert!(l[0] > 200 && l[1] > 200 && r[1] < 60, "LUT invertida: {l:?} {r:?}");
        let (l, r) = draw(Effects { scroll: [1.0, 0.0], sharpen: 1.0, ..Default::default() });
        assert!(l[3] == 255 && r[3] == 255, "desplazar y nitidez dibujan: {l:?} {r:?}");
    }

    #[test]
    fn preview_reads_back_without_blocking() {
        let (device, _) = encode::create_device().unwrap();
        let comp = Compositor::new(&device).unwrap();
        let canvas = Texture::new(&device, 1080, 1920).unwrap();
        comp.draw(&canvas, [0.0, 1.0, 0.0, 1.0], &[]).unwrap();
        let mut p = Preview::new(&device, canvas.size, 640).unwrap();
        assert_eq!(p.size(), (360, 640));
        assert!(p.frame(&comp, &canvas).unwrap().is_none(), "la primera llamada solo pide la copia");
        let px = (0..200).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            p.frame(&comp, &canvas).unwrap()
        });
        let px = px.expect("la copia llega en < 1 s");
        assert_eq!(px.len(), 360 * 640 * 4);
        assert_eq!(&px[..4], &[0, 255, 0, 255], "verde en BGRA");
        // pidiendo seguido sin esperar no se acumulan más copias que las de la rueda, y llega la más nueva
        comp.draw(&canvas, [1.0, 0.0, 0.0, 1.0], &[]).unwrap();
        for _ in 0..10 {
            p.frame(&comp, &canvas).unwrap();
            assert!(p.pending.len() <= PREVIEW_RING);
        }
        let px = (0..200).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            p.frame(&comp, &canvas).unwrap()
        });
        assert!(px.is_some(), "sigue llegando");
        let last = (0..200).filter_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            p.frame(&comp, &canvas).unwrap()
        }).last();
        assert_eq!(&last.unwrap()[..4], &[0, 0, 255, 255], "rojo: acaba llegando la nueva");
    }

    #[test]
    fn draws_layers_in_place() {
        let (device, _) = encode::create_device().unwrap();
        let comp = Compositor::new(&device).unwrap();
        let red = Texture::new(&device, 2, 2).unwrap();
        let canvas = Texture::new(&device, 8, 8).unwrap();
        comp.draw(&red, [1.0, 0.0, 0.0, 0.0], &[]).unwrap(); // rojo con alfa 0, como algunas capturas
        let clear = Texture::solid(&device, [0.0, 0.0, 0.0, 0.0]).unwrap();
        let rect = |l, t, r, b| RECT { left: l, top: t, right: r, bottom: b };
        let opaque = Layer { opaque: true, ..Layer::full(&red, rect(0, 0, 4, 4)) };
        let half = Layer { opaque: true, opacity: 0.5, ..Layer::full(&red, rect(4, 4, 8, 8)) };
        let invisible = Layer::full(&clear, rect(4, 0, 8, 4));
        comp.draw(&canvas, [0.0, 0.0, 1.0, 1.0], &[opaque, half, invisible]).unwrap();
        assert_eq!(pixel(&canvas, 1, 1), [0, 0, 255, 255], "arriba a la izquierda: rojo opaco");
        assert_eq!(pixel(&canvas, 6, 1), [255, 0, 0, 255], "una capa transparente deja ver el fondo azul");
        let p = pixel(&canvas, 6, 6);
        assert!(p[0].abs_diff(128) <= 1 && p[2].abs_diff(128) <= 1, "mitad rojo, mitad azul: {p:?}");
    }
}

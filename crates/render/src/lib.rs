//! Compositor en la GPU (VID-04, DIN-14): dibuja capas (juego, imágenes, texto…) sobre lienzos BGRA.
//! Una misma fuente se comparte entre lienzos: el juego se captura una vez y se dibuja en el 16:9 y en el 9:16.

mod sources;

use std::{ffi::c_void, sync::Mutex};

pub use sources::{load_image, render_text};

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
        Ok(Self { tex: tex.unwrap(), srv: srv.unwrap(), rtv: rtv.unwrap(), size: (width, height) })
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
            ctx.CopyResource(&st, &self.tex);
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
}

/// Sin corrección de color.
pub const NO_ADJUST: [f32; 4] = [0.0, 1.0, 1.0, 1.0];

impl<'a> Layer<'a> {
    /// La fuente entera en `dest`.
    pub fn full(source: &'a Texture, dest: RECT) -> Self {
        let crop = RECT { left: 0, top: 0, right: source.size.0 as i32, bottom: source.size.1 as i32 };
        Self { source, crop, dest, opacity: 1.0, opaque: false, rotation: 0.0, flip: false, adjust: NO_ADJUST, key: None, frame: None }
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
}

const SHADER: &str = r#"
cbuffer C : register(b0) { float4 p01; float4 p23; float4 uv; float opacity; float opaque; float2 texSize; float4 adj; float4 keyColor; float4 key; float4 shape; float4 border; };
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
SamplerState smp : register(s0);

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

// Las texturas guardan alfa premultiplicado: así el filtrado no deja halos oscuros en los bordes transparentes.
float4 ps(V i) : SV_Target {
    float4 c = bicubic(i.uv);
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
    // corrección de color sobre el color sin premultiplicar (si no, oscurecería los bordes semitransparentes)
    if (any(adj != float4(0, 1, 1, 1)) && c.a > 0) {
        float3 rgb = c.rgb / c.a;
        rgb = pow(rgb, 1.0 / adj.w);
        rgb = (rgb - 0.5) * adj.y + 0.5 + adj.x;
        rgb = lerp(dot(rgb, float3(0.2126, 0.7152, 0.0722)), rgb, adj.z);
        c.rgb = saturate(rgb) * c.a;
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
    return c * opacity;
}
"#;

pub struct Compositor {
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    consts: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    blend: ID3D11BlendState,
    raster: ID3D11RasterizerState,
}

unsafe impl Send for Compositor {}

impl Compositor {
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        let vs_code = compile(s!("vs"), s!("vs_4_0"))?;
        let ps_code = compile(s!("ps"), s!("ps_4_0"))?;
        let (mut vs, mut ps, mut consts, mut sampler, mut blend, mut raster) = (None, None, None, None, None, None);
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
            // shortcut: bicúbico basta hasta reducir a la mitad; para reducir más (4K → 720p) harían falta mipmaps
            let sd = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            device.CreateSamplerState(&sd, Some(&mut sampler))?;
            let mut bd = D3D11_BLEND_DESC::default();
            bd.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            device.CreateBlendState(&bd, Some(&mut blend))?;
            let rd = D3D11_RASTERIZER_DESC { FillMode: D3D11_FILL_SOLID, CullMode: D3D11_CULL_NONE, DepthClipEnable: true.into(), ..Default::default() };
            device.CreateRasterizerState(&rd, Some(&mut raster))?;
        }
        Ok(Self {
            ctx: unsafe { device.GetImmediateContext()? },
            vs: vs.unwrap(),
            ps: ps.unwrap(),
            consts: consts.unwrap(),
            sampler: sampler.unwrap(),
            blend: blend.unwrap(),
            raster: raster.unwrap(),
        })
    }

    /// Borra `canvas` con `background` (RGBA 0..1) y dibuja las capas en orden (la última queda encima).
    pub fn draw(&self, canvas: &Texture, background: [f32; 4], layers: &[Layer]) -> Result<()> {
        let (cw, ch) = (canvas.size.0 as f32, canvas.size.1 as f32);
        let c = &self.ctx;
        unsafe {
            c.ClearRenderTargetView(&canvas.rtv, &background);
            c.OMSetRenderTargets(Some(&[Some(canvas.rtv.clone())]), None);
            c.OMSetBlendState(&self.blend, None, 0xffff_ffff);
            c.RSSetState(&self.raster);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: cw, Height: ch, MaxDepth: 1.0, ..Default::default() }]));
            c.IASetInputLayout(None);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            c.VSSetShader(&self.vs, None);
            c.PSSetShader(&self.ps, None);
            c.VSSetConstantBuffers(0, Some(&[Some(self.consts.clone())]));
            c.PSSetConstantBuffers(0, Some(&[Some(self.consts.clone())]));
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
        }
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
            };
            unsafe {
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                c.Map(&self.consts, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
                std::ptr::write(m.pData as *mut Consts, k);
                c.Unmap(&self.consts, 0);
                c.PSSetShaderResources(0, Some(&[Some(l.source.srv.clone())]));
                c.Draw(4, 0);
            }
        }
        unsafe {
            // soltar fuente y lienzo: la captura copia sobre la fuente y el conversor lee el lienzo
            c.PSSetShaderResources(0, Some(&[None]));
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

/// Copia reducida de un lienzo para la vista previa de la interfaz (EST-03). Se lee de la GPU un ciclo después
/// de dibujarla y sin esperar: el reloj de 60 FPS nunca se para por ella.
pub struct Preview {
    tex: Texture,
    staging: ID3D11Texture2D,
    pending: bool,
}

impl Preview {
    /// Con el lado largo de `long` píxeles y la forma del lienzo.
    pub fn new(device: &ID3D11Device, canvas: (u32, u32), long: u32) -> Result<Self> {
        let k = long as f32 / canvas.0.max(canvas.1) as f32;
        let size = (((canvas.0 as f32 * k) as u32).max(2), ((canvas.1 as f32 * k) as u32).max(2));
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
        let mut st = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut st))? };
        Ok(Self { tex, staging: st.unwrap(), pending: false })
    }

    pub fn size(&self) -> (u32, u32) {
        self.tex.size
    }

    /// Devuelve los píxeles BGRA de la copia anterior si la GPU ya la terminó, y pide la siguiente.
    pub fn frame(&mut self, comp: &Compositor, canvas: &Texture) -> Result<Option<Vec<u8>>> {
        let ctx = &comp.ctx;
        let mut out = None;
        if self.pending {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            match unsafe { ctx.Map(&self.staging, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut m)) } {
                Ok(()) => {
                    let (w, h) = self.tex.size;
                    let mut px = Vec::with_capacity((w * h * 4) as usize);
                    for y in 0..h as usize {
                        let row = unsafe { (m.pData as *const u8).add(y * m.RowPitch as usize) };
                        px.extend_from_slice(unsafe { std::slice::from_raw_parts(row, w as usize * 4) });
                    }
                    unsafe { ctx.Unmap(&self.staging, 0) };
                    (out, self.pending) = (Some(px), false);
                }
                Err(e) if e.code() == windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAS_STILL_DRAWING => return Ok(None),
                Err(e) => return Err(e),
            }
        }
        let (w, h) = self.tex.size;
        let full = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
        comp.draw(&self.tex, [0.0, 0.0, 0.0, 1.0], &[Layer { opaque: true, ..Layer::full(canvas, full) }])?;
        unsafe { ctx.CopyResource(&self.staging, &self.tex.tex) };
        self.pending = true;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_compiles() {
        compile(s!("vs"), s!("vs_4_0")).unwrap();
        compile(s!("ps"), s!("ps_4_0")).unwrap();
    }

    #[test]
    fn consts_match_hlsl_layout() {
        assert_eq!(size_of::<Consts>(), 144); // múltiplo de 16, como exige un constant buffer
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

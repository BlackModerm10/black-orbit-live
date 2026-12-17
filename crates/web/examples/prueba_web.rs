//! Prueba aislada de la fuente web: FPS que entrega, transparencia y que funcione sin ventana visible.
//! `cargo run -p web --release --example prueba_web [fps]`

use std::{sync::Arc, thread, time::Duration};

use render::FrameSlot;
use windows::Win32::Graphics::{
    Direct3D11::{D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Texture2D},
    Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
};

const PAGE: &str = r#"<!doctype html><html><head><style>
html,body{margin:0;background:transparent;overflow:hidden}
#opaco{position:absolute;left:100px;top:100px;width:100px;height:100px;background:#00ff00}
#medio{position:absolute;left:300px;top:100px;width:100px;height:100px;background:rgba(0,0,255,.5)}
#bola{position:absolute;top:400px;width:80px;height:80px;border-radius:40px;background:#ff3366}
#n{position:absolute;left:600px;top:100px;font:bold 48px sans-serif;color:white;text-shadow:0 0 6px #000}
</style></head><body>
<div id="opaco"></div><div id="medio"></div><div id="bola"></div><div id="n"></div>
<script>let f=0;function t(ts){f++;bola.style.left=(100+400+400*Math.sin(ts/300))+'px';n.textContent=f;requestAnimationFrame(t)}requestAnimationFrame(t)</script>
</body></html>"#;

fn main() {
    let fps: u32 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(180);
    let page = std::env::temp_dir().join("blackorbit-prueba-web.html");
    std::fs::write(&page, PAGE).unwrap();
    let url = format!("file:///{}", page.display().to_string().replace('\\', "/"));
    let (device, ctx) = encode::create_device().unwrap();
    let slot = Arc::new(FrameSlot::new(&device));
    let s = slot.clone();
    let (w, h) = (1280, 720);
    let web = web::WebSource::start(&device, &url, (w, h), fps, move |tex| {
        let _ = s.store(tex);
    })
    .unwrap_or_else(|e| panic!("{e}"));
    println!("ventana anfitriona oculta; esperando a que cargue la página…");
    thread::sleep(Duration::from_secs(3));
    let start = web.frames.load(std::sync::atomic::Ordering::Relaxed);
    thread::sleep(Duration::from_secs(5));
    let got = web.frames.load(std::sync::atomic::Ordering::Relaxed) - start;
    println!("FPS entregados (pedidos {fps}): {:.1}", got as f64 / 5.0);

    let Some(frame) = slot.latest() else {
        println!("✗ no llegó ningún fotograma");
        return;
    };
    println!("tamaño del fotograma: {:?}", frame.size);
    let desc = D3D11_TEXTURE2D_DESC {
        Width: frame.size.0,
        Height: frame.size.1,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        ..Default::default()
    };
    let mut staging: Option<ID3D11Texture2D> = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut staging)).unwrap() };
    let staging = staging.unwrap();
    let mut map = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        ctx.CopyResource(&staging, &frame.tex);
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map)).unwrap();
    }
    let px = |x: usize, y: usize| unsafe {
        let p = (map.pData as *const u8).add(y * map.RowPitch as usize + x * 4);
        std::slice::from_raw_parts(p, 4).to_vec()
    };
    println!("fondo transparente (10,10)  BGRA {:?}  (esperado A=0)", px(10, 10));
    println!("verde opaco (150,150)       BGRA {:?}  (esperado 0,255,0,255)", px(150, 150));
    println!("azul al 50 % (350,150)      BGRA {:?}  (premultiplicado ≈128,0,0,128)", px(350, 150));
    unsafe { ctx.Unmap(&staging, 0) };
}

//! Lo que se compone en cada fotograma: capas preparadas, capturas, textos, presentaciones, recortes,
//! transiciones y animaciones.

use super::*;

pub(super) enum Content {
    /// Una captura (su clave en el mapa de capturas): se encaja en el área en cada fotograma (puede cambiar de tamaño).
    Capture(String),
    /// Una cámara: su clave en el mapa de cámaras (`cam_key`).
    Webcam(String),
    /// Un texto con variables o de archivo: su clave en el mapa de textos (`text_key`).
    Text(String),
    /// Una presentación: su clave y la de la imagen anterior (`slide_key`).
    Slides(String, String),
    /// Una página web: su clave en el mapa de navegadores abiertos (`web_key`).
    Web(String),
    /// Color, imagen o texto ya generados, con su rectángulo final.
    Fixed(Texture, RECT),
    /// Otra escena: se compone en su textura (tamaño de lienzo, fondo transparente) antes de cada fotograma.
    Nested(String, Texture),
}

pub(super) struct PreparedLayer {
    /// Su número en la lista de la escena (contando las ocultas), para decirle a la ventana dónde se dibuja.
    pub(super) index: usize,
    pub(super) content: Content,
    pub(super) area: RECT,
    pub(super) stretch: bool,
    pub(super) opacity: f32,
    pub(super) crop: Option<Crop>,
    pub(super) rotation: f32,
    pub(super) flip: bool,
    pub(super) adjust: [f32; 4],
    pub(super) key: Option<([f32; 3], [f32; 3])>,
    pub(super) frame: Option<(f32, f32, [f32; 4])>,
    /// Rellenar el área recortando lo que sobra (manda sobre `stretch`).
    pub(super) fill: bool,
    pub(super) fx: PreparedFx,
}

/// Los filtros de vídeo ya listos para el compositor (con la LUT y la máscara cargadas en la GPU).
#[derive(Default)]
pub(super) struct PreparedFx {
    pub(super) color_key: Option<([f32; 3], f32, f32)>,
    pub(super) luma_key: Option<[f32; 3]>,
    pub(super) sharpen: f32,
    pub(super) blur: f32,
    pub(super) pixelate: f32,
    pub(super) scroll: [f32; 2],
    pub(super) lut: Option<(render::Lut, f32)>,
    pub(super) mask: Option<(Texture, bool)>,
    pub(super) blend: render::Blend,
}

impl PreparedFx {
    /// Los filtros apagados (`filtro-capa … no`) no se preparan; una LUT o máscara que no abre se avisa y se salta.
    pub(super) fn new(device: &ID3D11Device, label: &str, fx: &msa_core::VideoFx) -> Self {
        use msa_core::BlendMode as B;
        let on = |name: &str| fx.on(name);
        Self {
            color_key: fx.color_key.as_ref().filter(|_| on("color-key")).and_then(|k| parse_color(&k.color).ok().map(|c| ([c[0], c[1], c[2]], k.similarity, k.smoothness))),
            luma_key: fx.luma_key.filter(|_| on("luma")).map(|k| [k.min, k.max, k.smoothness]),
            sharpen: if on("nitidez") { fx.sharpen } else { 0.0 },
            blur: if on("desenfoque") { fx.blur } else { 0.0 },
            pixelate: if on("pixelado") { fx.pixelate as f32 } else { 0.0 },
            scroll: if on("desplazar") { fx.scroll } else { [0.0; 2] },
            lut: fx.lut.as_ref().filter(|l| on("lut") && l.amount > 0.0).and_then(|l| {
                render::load_lut(device, &l.path).map(|t| (t, l.amount)).inspect_err(|e| warn!("lienzo {label}: LUT omitida: {e}")).ok()
            }),
            mask: fx.mask.as_ref().filter(|_| on("mascara")).and_then(|m| {
                render::load_image(device, &m.path).map(|t| (t, m.luma)).inspect_err(|e| warn!("lienzo {label}: máscara omitida ({}): {e}", m.path)).ok()
            }),
            blend: match fx.blend {
                B::Normal => render::Blend::Normal,
                B::Add => render::Blend::Add,
                B::Multiply => render::Blend::Multiply,
                B::Screen => render::Blend::Screen,
                B::Subtract => render::Blend::Subtract,
                B::Lighten => render::Blend::Lighten,
                B::Darken => render::Blend::Darken,
            },
        }
    }

    pub(super) fn effects(&self) -> render::Effects<'_> {
        render::Effects {
            color_key: self.color_key,
            luma_key: self.luma_key,
            sharpen: self.sharpen,
            blur: self.blur,
            pixelate: self.pixelate,
            scroll: self.scroll,
            lut: self.lut.as_ref().map(|(t, a)| (t, *a)),
            mask: self.mask.as_ref().map(|(t, l)| (t, *l)),
            wipe: None,
            blend: self.blend,
        }
    }
}

/// Un vídeo de archivo (o su lista) en la lista de fotogramas (comparte el camino de dibujo con las páginas web).
/// Los archivos van separados por U+0001, que no sale en una ruta.
pub(super) fn media_key(path: &str, more: &[String], shuffle: bool) -> String {
    let mut k = format!("archivo {path}");
    for m in more {
        k.push('\u{1}');
        k.push_str(m);
    }
    if shuffle {
        k.push_str("\u{1}*");
    }
    k
}

pub(super) fn media_shown(key: &str) -> String {
    let key = key.strip_prefix("archivo ").unwrap_or(key);
    let mut parts = key.split('\u{1}').filter(|p| *p != "*");
    let path = parts.next().unwrap_or("");
    let name = Path::new(path).file_name().map_or(path.to_string(), |f| f.to_string_lossy().into_owned());
    match parts.count() {
        0 => name,
        n => format!("{name} (+{n})"),
    }
}

/// Cámara de las capas sin dispositivo cuando ninguna dice cuál (la primera de Windows).
pub(super) const CAM_DEFAULT: &str = "webcam";

/// Una cámara en la lista de fotogramas, por el dispositivo que dice su capa.
pub(super) fn cam_key(device: &Option<String>) -> String {
    device.as_ref().map_or(CAM_DEFAULT.into(), |d| format!("webcam {d}"))
}

/// Una cámara o capturadora abierta (o abriéndose) y lo que se pidió.
pub(super) struct Cam {
    pub(super) device: Option<String>,
    pub(super) mode: Option<[u32; 3]>,
    pub(super) cam: Option<capture::Webcam>,
    pub(super) slot: Arc<FrameSlot>,
    pub(super) pending: bool,
    pub(super) warned: bool,
    pub(super) failed: Instant,
    /// Fotogramas contados hasta el último segundo y el peor segundo del minuto (con poca luz bajan solas).
    pub(super) counted: u32,
    pub(super) minute_low: Option<u32>,
}

/// Un texto con variables o de archivo en la lista de fotogramas: su contenido y estilo enteros.
pub(super) fn text_key(v: &Visual) -> String {
    format!("texto {v:?}")
}

/// Lo que cambia los textos en este segundo (lo que pide `msa_core::TextVars`, ya sin préstamos).
pub(super) struct TextTick {
    pub(super) now: [u32; 6],
    pub(super) live_secs: Option<u64>,
    pub(super) rec_secs: Option<u64>,
    pub(super) fps: u32,
    pub(super) scene: String,
    pub(super) counters: std::collections::BTreeMap<String, i64>,
}

/// Los textos que usan las escenas (clave, capa) y lo que vale cada variable en este segundo.
pub(super) type TextJob = (Vec<(String, Visual)>, TextTick);
/// Un texto leído de archivo: la fecha de modificación con que se leyó y su contenido.
pub(super) type FileText = (Option<std::time::SystemTime>, String);
/// Una presentación: (imagen actual, desde cuándo se ve, la anterior).
pub(super) type SlideState = (Option<Texture>, Instant, Option<Texture>);

/// La hora local (año, mes, día, hora, minuto, segundo).
pub(super) fn local_now() -> [u32; 6] {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond].map(u32::from)
}

/// El hilo de los textos dinámicos: cada segundo recibe los que usan las escenas y lo que vale cada variable,
/// relee los archivos cuya fecha cambió y dibuja con DirectWrite solo los que cambiaron (el reloj nunca espera).
/// Acaba cuando el motor suelta el emisor.
pub(super) fn spawn_texts(device: SendDevice) -> (mpsc::Sender<TextJob>, mpsc::Receiver<(String, Texture)>) {
    let (tx, rx) = mpsc::channel::<TextJob>();
    let (out_tx, out_rx) = mpsc::channel();
    thread::spawn(move || {
        let device = device;
        // por clave: lo último dibujado y el archivo leído (fecha, contenido)
        let mut last: std::collections::HashMap<String, (Option<String>, Option<FileText>)> = std::collections::HashMap::new();
        while let Ok((want, t)) = rx.recv() {
            last.retain(|k, _| want.iter().any(|w| &w.0 == k));
            let vars = msa_core::TextVars { now: t.now, live_secs: t.live_secs, rec_secs: t.rec_secs, fps: t.fps, scene: &t.scene, counters: &t.counters };
            for (key, v) in want {
                let Visual::Text { text, font, size, color, bold, file } = v else { continue };
                let entry = last.entry(key.clone()).or_default();
                let raw = match &file {
                    Some(f) => {
                        let modified = std::fs::metadata(f).and_then(|m| m.modified()).ok();
                        if entry.1.as_ref().is_none_or(|c| c.0 != modified) {
                            let text = std::fs::read(f).map(|b| decode_text(&b).trim_end().to_string());
                            if let Err(e) = &text
                                && entry.1.is_none()
                            {
                                warn!("no se puede leer el texto de {f}: {e} (se mira cada segundo)");
                            }
                            entry.1 = Some((modified, text.unwrap_or_default()));
                        }
                        entry.1.as_ref().unwrap().1.clone()
                    }
                    None => text,
                };
                let s = msa_core::expand_text(&raw, &vars);
                if entry.0.as_ref() == Some(&s) {
                    continue;
                }
                match render::render_text(&device.0, &s, &font, size, parse_color(&color).unwrap_or([1.0; 4]), bold) {
                    Ok(tex) => {
                        entry.0 = Some(s);
                        if out_tx.send((key, tex)).is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        warn!("no se pudo dibujar el texto: {e}");
                        entry.0 = Some(s);
                    }
                }
            }
        }
    });
    (tx, out_rx)
}

/// Una presentación de imágenes en la lista de fotogramas: su configuración entera.
pub(super) fn slide_key(v: &Visual) -> String {
    format!("pase {v:?}")
}

/// La imagen anterior de una presentación (la que se ve debajo durante el fundido).
pub(super) fn slide_prev(key: &str) -> String {
    format!("{key} antes")
}

/// Segundos del fundido entre imágenes.
pub(super) const SLIDE_FADE: f32 = 1.0;

/// Una presentación en su propio hilo: carga cada imagen (y precarga la siguiente) sin frenar el reloj, que
/// solo dibuja la actual y, mientras dura el fundido, la anterior debajo.
pub(super) struct Slides {
    /// (imagen actual, desde cuándo se ve, la anterior)
    pub(super) state: Arc<Mutex<SlideState>>,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) prev_key: String,
    pub(super) fade: bool,
}

impl Slides {
    pub(super) fn start(device: SendDevice, paths: Vec<String>, seconds: u32, shuffle: bool, fade: bool, prev_key: String) -> Self {
        let state = Arc::new(Mutex::new((None, Instant::now(), None)));
        let stop = Arc::new(AtomicBool::new(false));
        let (st, s) = (state.clone(), stop.clone());
        thread::spawn(move || {
            let device = device;
            let wait = |d: Duration| {
                let end = Instant::now() + d;
                while Instant::now() < end && !s.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(100));
                }
                !s.load(Ordering::Relaxed)
            };
            let mut deck = Deck { paths, shuffle, files: Vec::new(), order: Vec::new(), pos: 0, warned: false };
            let (mut ready, mut shown) = (deck.next(&device.0), false);
            while !s.load(Ordering::Relaxed) {
                if let Some(t) = ready.take() {
                    let mut g = st.lock().unwrap();
                    let old = g.0.replace(t);
                    (g.1, g.2, shown) = (Instant::now(), old, true);
                } else if !shown && !deck.warned {
                    warn!("presentación sin imágenes que abrir ({}): lo reintento cada 5 s", deck.paths.join(", "));
                    deck.warned = true;
                }
                // la siguiente se precarga mientras se ve esta; con una sola imagen, esa se queda
                if deck.files.len() > 1 || !shown {
                    ready = deck.next(&device.0);
                }
                if !wait(Duration::from_secs(if shown { seconds.max(1) } else { 5 } as u64)) {
                    return;
                }
                if ready.is_none() && shown {
                    // ¿trae la carpeta más imágenes ahora?
                    deck.relist();
                    if deck.files.len() > 1 {
                        ready = deck.next(&device.0);
                    }
                }
            }
        });
        Self { state, stop, prev_key, fade }
    }
}

/// La lista de una presentación y por dónde va.
pub(super) struct Deck {
    pub(super) paths: Vec<String>,
    pub(super) shuffle: bool,
    pub(super) files: Vec<String>,
    pub(super) order: Vec<usize>,
    pub(super) pos: usize,
    pub(super) warned: bool,
}

impl Deck {
    /// Vuelve a leer las carpetas (así salen las imágenes nuevas) y empieza otra vuelta.
    pub(super) fn relist(&mut self) {
        self.files = msa_core::slideshow_files(&self.paths);
        self.order = (0..self.files.len()).collect();
        if self.shuffle {
            capture::shuffle(&mut self.order);
        }
        self.pos = 0;
    }

    /// La siguiente imagen que se pueda abrir (las que fallan se saltan con un aviso); al acabar, otra vuelta.
    pub(super) fn next(&mut self, device: &ID3D11Device) -> Option<Texture> {
        for _ in 0..2 {
            if self.pos >= self.order.len() {
                self.relist();
            }
            while self.pos < self.order.len() {
                let path = &self.files[self.order[self.pos]];
                self.pos += 1;
                match render::load_image(device, path) {
                    Ok(t) => return Some(t),
                    Err(e) if !self.warned => {
                        warn!("presentación: no se pudo abrir {path}: {e}");
                        self.warned = true;
                    }
                    Err(_) => {}
                }
            }
        }
        None
    }
}

impl Drop for Slides {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Una página web abierta se identifica por tamaño y dirección: «1920x1080 https://…».
pub(super) fn web_key(url: &str, w: u32, h: u32) -> String {
    format!("{w}x{h} {url}")
}

/// La clave de una página para el log, sin el token de la dirección.
pub(super) fn web_shown(key: &str) -> String {
    key.split_once(' ').map_or("…".into(), |(size, url)| format!("{} ({size})", msa_core::mask_url(url)))
}

/// Último fotograma de cada fuente que cambia: (clave, textura, opacidad extra).
pub(super) type Frames<'a> = [(&'a str, Option<Texture>, f32)];

pub(super) fn frame<'a>(frames: &'a Frames, key: &str) -> Option<(&'a Texture, f32)> {
    frames.iter().find(|(k, ..)| *k == key).and_then(|(_, t, a)| t.as_ref().map(|t| (t, *a)))
}

/// Las capas de `scene` en un lienzo, con el último fotograma de capturas, cámaras, webs, vídeos, textos y
/// presentaciones. Antes compone las escenas que lleva dentro, cada una en su textura.
pub(super) fn scene_layers<'a>(comp: &Compositor, scenes: &'a [(String, Vec<PreparedLayer>)], scene: &str, frames: &'a Frames) -> Vec<(usize, Layer<'a>)> {
    for l in scenes.iter().find(|(id, _)| id == scene).into_iter().flat_map(|(_, layers)| layers) {
        if let Content::Nested(sub, t) = &l.content {
            // shortcut: un solo nivel (lo anidado dentro de lo anidado no se dibuja; así tampoco hay bucles); anidar más si se pide
            let inner: Vec<Layer> = flat_layers(scenes, sub, frames).into_iter().map(|x| x.1).collect();
            if let Err(e) = comp.draw(t, [0.0; 4], &inner) {
                warn!("no se pudo componer la escena «{sub}» dentro de «{scene}»: {e}");
            }
        }
    }
    flat_layers(scenes, scene, frames)
}

pub(super) fn flat_layers<'a>(scenes: &'a [(String, Vec<PreparedLayer>)], scene: &str, frames: &'a Frames) -> Vec<(usize, Layer<'a>)> {
    let fitted = |l: &'a PreparedLayer, t: &'a Texture| {
        let crop = crop_rect(t.size, l.crop);
        l.layer(t, crop, l.dest(crop))
    };
    scenes
        .iter()
        .find(|(id, _)| id == scene)
        .into_iter()
        .flat_map(|(_, layers)| layers)
        .flat_map(|l| {
            let (below, main) = match &l.content {
                Content::Capture(key) | Content::Webcam(key) => (None, frame(frames, key).map(|(g, _)| Layer { opaque: true, ..fitted(l, g) })),
                Content::Web(key) => (None, frame(frames, key).map(|(t, _)| fitted(l, t))),
                // la anterior debajo mientras dura el fundido, y la nueva encima apareciendo
                Content::Slides(key, prev) => (
                    frame(frames, prev).map(|(t, _)| fitted(l, t)),
                    frame(frames, key).map(|(t, a)| {
                        let x = fitted(l, t);
                        Layer { opacity: x.opacity * a, ..x }
                    }),
                ),
                // el texto, a su tamaño y centrado (como el fijo), aunque cambie de ancho
                Content::Text(key) => (None, frame(frames, key).map(|(t, _)| {
                    let crop = crop_rect(t.size, l.crop);
                    l.layer(t, crop, if l.stretch { l.area } else { center_in(rect_size(crop), l.area) })
                })),
                Content::Fixed(t, dest) => (None, Some(l.layer(t, crop_rect(t.size, l.crop), *dest))),
                Content::Nested(sub, t) => (None, (sub != scene).then(|| fitted(l, t))),
            };
            [below, main].into_iter().flatten().map(|x| (l.index, x))
        })
        .collect()
}

/// La clave de una fuente de captura: «juego» (la de la línea de comandos), «ventana osu!.exe» o «pantalla 0».
/// Las capas de una escena en todos los lienzos, con las de las escenas que lleva dentro (un nivel, como al dibujar).
pub(super) fn scene_layers_of<'a>(cfg: &'a Config, scene: &str) -> impl Iterator<Item = &'a msa_core::Layer> {
    let own: Vec<&msa_core::Layer> = cfg.scene(scene).ok().into_iter().flat_map(|s| s.layers.values().flatten()).collect();
    let nested: Vec<&msa_core::Layer> = own
        .iter()
        .filter_map(|l| if let Visual::Scene { scene } = &l.source { cfg.scene(scene).ok() } else { None })
        .flat_map(|s| s.layers.values().flatten())
        .collect();
    own.into_iter().chain(nested)
}

pub(super) fn capture_key(v: &Visual) -> Option<String> {
    match v {
        Visual::Game => Some("juego".into()),
        Visual::Window { exe } => Some(format!("ventana {exe}")),
        Visual::Display { index } => Some(format!("pantalla {index}")),
        _ => None,
    }
}

/// Una captura en su propio hilo: solo guarda el fotograma nuevo (el reloj del motor compone y codifica).
/// Si la ventana no está abierta, la busca cada segundo y aparece sola al abrirse; si se cierra, deja de
/// dibujarse y vuelve a esperarla (GAM-12). Arrancar una captura tarda decenas de ms: aquí no frena el vídeo.
pub(super) struct Capture {
    pub(super) slot: Arc<FrameSlot>,
    pub(super) stop: Arc<AtomicBool>,
    /// Fotogramas guardados hasta el último segundo (para «juego hasta N FPS»).
    pub(super) counted: u32,
    /// Instantes de llegada de los fotogramas (100 ns, reloj de la captura) desde la última lectura (GAM-10).
    pub(super) times: Arc<Mutex<Vec<i64>>>,
}

impl Capture {
    /// `spec`: «ventana <exe>», «monitor <exe>» (el monitor donde está esa ventana) o «pantalla <n>».
    pub(super) fn start(device: &ID3D11Device, spec: String, fps: u32) -> Self {
        let (slot, stop, times) = (Arc::new(FrameSlot::new(device)), Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Vec::new())));
        let (s, st, tm) = (slot.clone(), stop.clone(), times.clone());
        thread::spawn(move || {
            let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
            let (kind, what) = spec.split_once(' ').unwrap_or((spec.as_str(), ""));
            let start = |target| {
                let (g, tm) = (s.clone(), tm.clone());
                WindowCapture::start(s.device(), target, fps, move |tex, at| {
                    // sin lector (motor parado) no crece sin fin: con 1000 se ha perdido la cuenta igualmente
                    if let Ok(mut v) = tm.lock()
                        && v.len() < 1000
                    {
                        v.push(at);
                    }
                    if let Err(e) = g.store(tex) {
                        warn!("error al copiar el fotograma: {e}");
                    }
                })
            };
            let (mut cap, mut hwnd, mut waiting, mut failed) = (None, None::<usize>, false, false);
            while !st.load(Ordering::Relaxed) {
                if let Some(h) = hwnd
                    && !unsafe { IsWindow(Some(HWND(h as *mut _))) }.as_bool()
                {
                    warn!("la ventana de {what} se cerró; espero a que vuelva");
                    (cap, hwnd) = (None, None);
                    s.clear();
                }
                if cap.is_none() {
                    let target = match kind {
                        "pantalla" => what.parse().ok().map(Target::Display),
                        _ => find_window_by_process(what).map(|h| {
                            hwnd = (kind == "ventana").then_some(h.0 as usize);
                            if kind == "monitor" { Target::MonitorOf(h) } else { Target::Window(h) }
                        }),
                    };
                    match target.map(start) {
                        Some(Ok(c)) => {
                            info!("Captura conectada: {spec}");
                            (cap, waiting, failed) = (Some(c), false, false);
                        }
                        Some(Err(e)) if !failed => {
                            warn!("no se pudo capturar {spec}: {e}; lo reintento cada segundo");
                            (hwnd, failed) = (None, true);
                        }
                        Some(Err(_)) => hwnd = None,
                        None if !waiting => {
                            info!("{spec}: no está abierta; aparecerá sola al abrirla");
                            waiting = true;
                        }
                        None => {}
                    }
                }
                for _ in 0..10 {
                    if st.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        });
        Self { slot, stop, counted: 0, times }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Genera las texturas de las capas de un lienzo en una escena.
pub(super) fn prepare_layers(
    device: &ID3D11Device,
    label: &str,
    (w, h): (u32, u32),
    layers_cfg: &[msa_core::Layer],
) -> Result<Vec<PreparedLayer>, Box<dyn std::error::Error>> {
    let mut layers = Vec::new();
    for (index, l) in layers_cfg.iter().enumerate().filter(|(_, l)| !l.hidden) {
        let area = l.rect.map_or(
            RECT {
                left: 0,
                top: 0,
                right: w as i32,
                bottom: h as i32,
            },
            |r| RECT {
                left: r.x,
                top: r.y,
                right: r.x + r.w,
                bottom: r.y + r.h,
            },
        );
        // una imagen que falta o una fuente rara no deben impedir emitir: se avisa y se salta la capa
        let content = match &l.source {
            Visual::Game | Visual::Window { .. } | Visual::Display { .. } => Ok(Content::Capture(capture_key(&l.source).unwrap())),
            Visual::Webcam { device, .. } => Ok(Content::Webcam(cam_key(device))),
            Visual::Web { url, width, height } => Ok(Content::Web(web_key(url, *width, *height))),
            Visual::Media { path, more, shuffle, .. } => Ok(Content::Web(media_key(path, more, *shuffle))),
            Visual::Slideshow { .. } => {
                let k = slide_key(&l.source);
                Ok(Content::Slides(k.clone(), slide_prev(&k)))
            }
            Visual::Text { text, file, .. } if file.is_some() || msa_core::has_vars(text) => Ok(Content::Text(text_key(&l.source))),
            Visual::Scene { scene } => Texture::new(device, w, h).map(|t| Content::Nested(scene.clone(), t)),
            Visual::Color { color } => {
                Texture::solid(device, parse_color(color)?).map(|t| Content::Fixed(t, area))
            }
            Visual::Image { path } => render::load_image(device, path).map(|t| {
                let dest = if l.stretch { area } else { fit_in(rect_size(crop_rect(t.size, l.crop)), area) };
                Content::Fixed(t, dest)
            }),
            Visual::Text {
                text,
                font,
                size,
                color,
                bold,
                ..
            } => render::render_text(device, text, font, *size, parse_color(color)?, *bold).map(
                |t| {
                    let dest = if l.stretch { area } else { center_in(rect_size(crop_rect(t.size, l.crop)), area) };
                    Content::Fixed(t, dest)
                },
            ),
        };
        match content {
            Ok(content) => layers.push(PreparedLayer {
                index,
                content,
                area,
                stretch: l.stretch,
                opacity: l.opacity,
                crop: l.crop,
                rotation: l.rotation,
                flip: l.flip,
                adjust: l.color.filter(|_| l.fx.on("color")).map_or(render::NO_ADJUST, |c| [c.brightness, c.contrast, c.saturation, c.gamma]),
                // el color ya se validó al cargar la configuración
                frame: l.frame.as_ref().filter(|_| l.fx.on("marco")).and_then(|f| parse_color(&f.color).ok().map(|c| (f.radius, f.width, c))),
                key: l.key.as_ref().filter(|_| l.fx.on("croma")).and_then(|k| parse_color(&k.color).ok().map(|c| ([c[0], c[1], c[2]], [k.similarity, k.smoothness, k.spill]))),
                fill: l.fill,
                fx: PreparedFx::new(device, label, &l.fx),
            }),
            Err(e) => warn!("lienzo {label}: capa omitida ({}): {e}", layer_name(&l.source)),
        }
    }
    Ok(layers)
}

impl PreparedLayer {
    /// Dónde se dibuja una fuente de tamaño variable: el recuadro exacto o encajada dentro sin deformarse.
    pub(super) fn dest(&self, crop: RECT) -> RECT {
        if self.stretch { self.area } else { fit_in(rect_size(crop), self.area) }
    }

    pub(super) fn layer<'a>(&'a self, source: &'a Texture, crop: RECT, dest: RECT) -> Layer<'a> {
        let (crop, dest) = if self.fill { (cover_crop(crop, self.area), self.area) } else { (crop, dest) };
        Layer { source, crop, dest, opacity: self.opacity, opaque: false, rotation: self.rotation, flip: self.flip, adjust: self.adjust, key: self.key, frame: self.frame, fx: self.fx.effects() }
    }
}

/// La parte central de `crop` con la forma de `area`: así la fuente la llena sin deformarse (lo que sobra se recorta).
pub(super) fn cover_crop(crop: RECT, area: RECT) -> RECT {
    let (cw, ch) = ((crop.right - crop.left) as i64, (crop.bottom - crop.top) as i64);
    let (aw, ah) = ((area.right - area.left).max(1) as i64, (area.bottom - area.top).max(1) as i64);
    if cw * ah > aw * ch {
        let w = (ch * aw / ah).max(1) as i32;
        let left = crop.left + ((cw as i32 - w) / 2);
        RECT { left, right: left + w, ..crop }
    } else {
        let h = (cw * ah / aw).max(1) as i32;
        let top = crop.top + ((ch as i32 - h) / 2);
        RECT { top, bottom: top + h, ..crop }
    }
}

/// La parte de la fuente que queda tras el recorte; siempre deja al menos 1 píxel
/// (el juego puede cambiar de tamaño y quedar más pequeño que el recorte).
pub(super) fn crop_rect((w, h): (u32, u32), crop: Option<Crop>) -> RECT {
    let c = crop.unwrap_or_default();
    let (w, h) = (w as i32, h as i32);
    let left = (c.left as i32).min(w - 1);
    let top = (c.top as i32).min(h - 1);
    RECT { left, top, right: (w - c.right as i32).max(left + 1), bottom: (h - c.bottom as i32).max(top + 1) }
}

pub(super) fn rect_size(r: RECT) -> (u32, u32) {
    ((r.right - r.left) as u32, (r.bottom - r.top) as u32)
}

/// `size` encajado dentro de `area` sin deformarse, centrado.
pub(super) fn fit_in(size: (u32, u32), area: RECT) -> RECT {
    let r = fit_rect(
        size,
        (
            (area.right - area.left) as u32,
            (area.bottom - area.top) as u32,
        ),
    );
    RECT {
        left: area.left + r.left,
        top: area.top + r.top,
        right: area.left + r.right,
        bottom: area.top + r.bottom,
    }
}

/// A su tamaño natural, centrado en `area`; si no cabe, se reduce como `fit_in`.
pub(super) fn center_in(size: (u32, u32), area: RECT) -> RECT {
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    let (w, h) = (size.0 as i32, size.1 as i32);
    if w > aw || h > ah {
        return fit_in(size, area);
    }
    let (x, y) = (area.left + (aw - w) / 2, area.top + (ah - h) / 2);
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

/// Un stinger abierto en pausa (con su último fotograma) o la imagen de un barrido luma.
pub(super) enum TransFile {
    Video(capture::MediaFile, Arc<FrameSlot>),
    Image(Texture),
}

/// Archivos que usan las transiciones: se precargan para que cambiar de escena no espere.
pub(super) fn transition_files(cfg: &Config) -> Vec<String> {
    let own = cfg.canvases.iter().filter_map(|c| c.transition.clone()).chain(cfg.scenes.iter().filter_map(|s| s.transition.clone()));
    let mut v: Vec<String> = own.map(|t| cfg.with_general_file(t)).filter(|t| t.kind.uses_file()).map(|t| t.file).collect();
    // el de la general siempre: `escena <nombre> stinger` lo usa aunque la general sea otra
    v.push(cfg.transition_file.clone());
    v.retain(|f| !f.is_empty());
    v.sort();
    v.dedup();
    v
}

/// Las imágenes van al luma; lo demás se abre como vídeo.
pub(super) fn is_image_path(path: &str) -> bool {
    let p = path.to_lowercase();
    [".png", ".jpg", ".jpeg", ".bmp", ".gif", ".webp", ".tif", ".tiff"].iter().any(|e| p.ends_with(e))
}

/// Lo que dura una transición: el stinger, lo que su vídeo (si se sabe ya).
pub(super) fn transition_ms(t: &Transition, files: &std::collections::HashMap<String, TransFile>) -> u32 {
    match files.get(&t.file) {
        Some(TransFile::Video(m, _)) if t.kind == TransitionKind::Stinger => match m.control.dur_ms.load(Ordering::Relaxed) {
            0 => t.ms,
            d => d.min(msa_core::MAX_STINGER_MS as u64) as u32,
        },
        _ => t.ms,
    }
}

/// Animación en curso de una capa: de dónde sale (rectángulo, opacidad, rotación), adónde va y cuándo.
pub(super) struct Anim {
    pub(super) scene: String,
    pub(super) canvas: String,
    pub(super) layer: usize,
    pub(super) from: (RECT, f32, f32),
    pub(super) to: (msa_core::Rect, f32, f32),
    pub(super) start: u32,
    /// Duración en ticks del reloj.
    pub(super) ticks: u32,
    pub(super) smooth: bool,
    /// Tick en que se mandó guardar el final.
    pub(super) sent: Option<u32>,
}

impl Anim {
    pub(super) fn progress(&self, n: u32) -> f32 {
        ((n - self.start) as f32 / self.ticks.max(1) as f32).min(1.0)
    }

    pub(super) fn current(&self, n: u32) -> (RECT, f32, f32) {
        let e = ease(self.progress(n), self.smooth);
        (lerp_rect(self.from.0, rect_of(self.to.0), e), lerp(self.from.1, self.to.1, e), lerp(self.from.2, self.to.2, e))
    }
}

/// Aplica las animaciones a las capas ya colocadas de `scene` en `canvas`: el destino calculado (encajado,
/// centrado…) se lleva del área preparada al área animada.
pub(super) fn animate(layers: &mut [Layer], index: &[usize], anims: &[Anim], prepared: &[(String, Vec<PreparedLayer>)], scene: &str, canvas: &str, n: u32) {
    for a in anims.iter().filter(|a| a.scene == scene && a.canvas == canvas) {
        let Some(k) = index.iter().position(|i| *i == a.layer) else { continue };
        let Some(p) = prepared.iter().find(|(id, _)| id == scene).and_then(|(_, ls)| ls.iter().find(|l| l.index == a.layer)) else { continue };
        let (rect, opacity, rotation) = a.current(n);
        let l = &mut layers[k];
        (l.dest, l.opacity, l.rotation) = (remap_rect(l.dest, p.area, rect), opacity, rotation);
    }
}

/// 0..1 → 0..1: suave arranca y frena (smoothstep); lineal, tal cual.
pub(super) fn ease(t: f32, smooth: bool) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if smooth { t * t * (3.0 - 2.0 * t) } else { t }
}

pub(super) fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub(super) fn lerp_rect(a: RECT, b: RECT, t: f32) -> RECT {
    let l = |x: i32, y: i32| lerp(x as f32, y as f32, t).round() as i32;
    RECT { left: l(a.left, b.left), top: l(a.top, b.top), right: l(a.right, b.right), bottom: l(a.bottom, b.bottom) }
}

pub(super) fn rect_of(r: msa_core::Rect) -> RECT {
    RECT { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h }
}

/// `r` estaba dentro de `from`; dónde queda si `from` pasa a ser `to` (se escala y se desplaza con él).
pub(super) fn remap_rect(r: RECT, from: RECT, to: RECT) -> RECT {
    let sx = (to.right - to.left) as f32 / (from.right - from.left).max(1) as f32;
    let sy = (to.bottom - to.top) as f32 / (from.bottom - from.top).max(1) as f32;
    let x = |v: i32| to.left + ((v - from.left) as f32 * sx).round() as i32;
    let y = |v: i32| to.top + ((v - from.top) as f32 * sy).round() as i32;
    RECT { left: x(r.left), top: y(r.top), right: x(r.right), bottom: y(r.bottom) }
}

/// Transición de movimiento: para cada capa nueva, la vieja con la misma fuente (la primera libre), si la hay.
pub(super) fn pair_layers<T: PartialEq>(old: &[Option<T>], new: &[Option<T>]) -> Vec<Option<usize>> {
    let mut used = vec![false; old.len()];
    new.iter()
        .map(|n| {
            let j = old.iter().enumerate().position(|(j, o)| !used[j] && o.is_some() && o == n)?;
            used[j] = true;
            Some(j)
        })
        .collect()
}

/// TRA-09: las capas emparejadas viajan de su sitio viejo al nuevo (posición, tamaño, opacidad y rotación);
/// las que se van se apagan debajo y las que llegan aparecen.
pub(super) fn move_mix<'a>(olds: &[Layer<'a>], news: &[Layer<'a>], pairs: &[Option<usize>], t: f32) -> Vec<Layer<'a>> {
    let e = ease(t, true);
    let gone = olds.iter().enumerate().filter(|(j, _)| !pairs.contains(&Some(*j))).map(|(_, l)| Layer { opacity: l.opacity * (1.0 - t), ..*l });
    let came = news.iter().zip(pairs).map(|(l, p)| match p.map(|j| &olds[j]) {
        Some(o) => Layer { dest: lerp_rect(o.dest, l.dest, e), opacity: lerp(o.opacity, l.opacity, e), rotation: lerp(o.rotation, l.rotation, e), ..*l },
        None => Layer { opacity: l.opacity * t, ..*l },
    });
    gone.chain(came).collect()
}

/// El texto de un archivo como lo guardan los programas de Windows: UTF-8 (con o sin BOM), UTF-16 con BOM
/// (el Bloc de notas antiguo, algunos de música) o ANSI.
pub(super) fn decode_text(b: &[u8]) -> String {
    let utf16 = |be: bool| char::decode_utf16(b[2..].as_chunks::<2>().0.iter().map(|&c| if be { u16::from_be_bytes(c) } else { u16::from_le_bytes(c) })).map(|c| c.unwrap_or('\u{fffd}')).collect();
    match b {
        [0xFF, 0xFE, ..] => utf16(false),
        [0xFE, 0xFF, ..] => utf16(true),
        _ => match std::str::from_utf8(b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(b)) {
            Ok(t) => t.to_string(),
            // shortcut: ANSI leído como Latin-1 (igual que Windows-1252 salvo comillas y guiones tipográficos); usar MultiByteToWideChar si hiciera falta
            Err(_) => b.iter().map(|&c| c as char).collect(),
        },
    }
}

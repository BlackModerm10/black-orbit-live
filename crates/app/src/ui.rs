//! Ventana (M5): vista previa de los lienzos, escenas, mezclador, destinos, estado y log.
//! No toca el motor: le manda los mismos comandos de texto que la consola y lee una foto de su estado
//! que el motor deja en `Shared` unas 10 veces por segundo.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc::Sender},
    time::{Duration, Instant},
};

use eframe::egui::{self, Color32, ColorImage, RichText, Slider, TextureHandle, TextureOptions};

/// Un mensaje de chat.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatLine {
    pub platform: &'static str,
    pub channel: String,
    pub user: String,
    /// Color del nombre que eligió la persona, si tiene.
    pub color: Option<[u8; 3]>,
    pub text: String,
    /// «/me …»: se muestra en cursiva y sin «:».
    pub action: bool,
}

/// Imagen de un lienzo: nombre, tamaño, píxeles BGRA y contador de versión.
pub type Preview = (String, (u32, u32), Vec<u8>, u64);
/// Webcam elegida: nombre, tamaño, FPS, formatos (ancho, alto, FPS) y cámaras disponibles.
pub type Camera = (String, (u32, u32), f32, Vec<(u32, u32, u32)>, Vec<String>);
/// Valores de Propiedades que se están editando.
type Props = (usize, usize, [i32; 4], [u32; 4], f32, Instant, f32, [f32; 4], [f32; 3], [f32; 2]);
/// Listas de los selectores (ventanas, apps) y cuándo se pidieron.
type Pickers = Arc<Mutex<(Vec<String>, Vec<(String, String)>, Option<Instant>)>>;

#[derive(Default, Clone)]
pub struct Shared {
    /// Por lienzo: nombre, tamaño, píxeles BGRA y un contador que cambia con cada imagen nueva.
    pub previews: Vec<Preview>,
    pub scenes: Vec<String>,
    pub scene: String,
    /// Colecciones de escenas: la primera es la que está en uso.
    pub collections: Vec<String>,
    pub audio: Vec<AudioRow>,
    pub master: f32,
    /// Por destino: id, línea de estado y si debe estar encendido.
    /// (id, línea de estado, encendido, es una emisión y no una grabación)
    /// id, línea de estado, encendido, es una emisión, perfil de salida («personalizado» si no es ninguno).
    pub dests: Vec<(String, String, bool, bool, String, u32)>,
    /// Emisiones de la configuración (id, lienzo): las que no están en `dests` se añadieron y empiezan al reabrir.
    pub config_dests: Vec<(String, String)>,
    /// Destinos de `clave:` cuya clave aún no se guardó: no pueden emitir.
    pub keyless: Vec<String>,
    /// Emisiones a más de 60 FPS (sin perfil, con el lienzo a 180): las plataformas no lo aceptan.
    pub too_fast: Vec<String>,
    pub replay: bool,
    /// Motor y sistema (las dos primeras líneas de `estado`).
    pub status: Vec<String>,
    /// Último resultado de `probar` por destino.
    pub tests: Vec<(String, String)>,
    /// El motor terminó (por error o al acabar el tiempo).
    pub ended: bool,
    /// Por lienzo (en el orden de `previews`): tamaño y capas de la escena activa, de abajo arriba.
    pub canvases: Vec<((u32, u32), Vec<LayerBox>)>,
    pub bar: Bar,
    pub transition_ms: u32,
    /// «fundido», «deslizar» o «barrido».
    pub transition_kind: String,
    /// Modo estudio: la ventana pide la escena en preparación (None = apagado)…
    pub studio: Option<String>,
    /// …y el motor devuelve su vista previa por lienzo (como `previews`).
    pub studio_previews: Vec<Preview>,
    /// Chat unificado: los últimos mensajes de todos los chats, un contador que sube con cada uno,
    /// los chats de la config (plataforma, canal) y el estado de cada lector («twitch/canal» → texto).
    pub chat: std::collections::VecDeque<ChatLine>,
    pub chat_seq: u64,
    pub chat_channels: Vec<(String, String)>,
    /// Automatizaciones de la config: las lee el hilo que las vigila y las enseña Ajustes.
    pub automations: Vec<msa_core::Automation>,
    pub chat_status: HashMap<String, String>,
    /// La escena cuyas capas están en `canvases`: la de preparación en modo estudio, si no la activa.
    pub edit_scene: String,
    /// FPS (configurados, con los que corre el motor): difieren hasta reabrir la app.
    pub fps: (u32, u32),
    /// El juego está delante: vista previa en pausa (modo gaming).
    pub gaming: bool,
    /// Vista previa apagada a mano (por defecto encendida).
    pub preview_off: bool,
    pub hotkeys: Vec<(String, String)>,
    /// Lado largo en píxeles reales con que se ve cada vista previa (la ventana lo pide; 0 = sin decir).
    pub preview_want: Vec<u32>,
    /// Cámara abierta: nombre, tamaño, FPS, modos que tiene (ancho, alto, FPS) y cámaras conectadas.
    pub camera: Option<Camera>,
}

/// Números de la barra de estado.
#[derive(Default, Clone)]
pub struct Bar {
    pub fps: u32,
    /// GPU de todo el equipo: 3D y codificador, en %.
    pub gpu: Option<(f32, f32)>,
    /// CPU de la app en % de un núcleo.
    pub cpu: f64,
    pub ram_mb: f64,
}

/// Paleta de Black Orbit: los temas de blackmoderm.netlify.app (Nebula, Supernova, Matrix y Void). El fondo,
/// los paneles, los bordes y los textos cambian con el tema; verde, amarillo y rojo dicen siempre lo mismo.
mod nebula {
    use eframe::egui::Color32;
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    pub struct Theme {
        pub name: &'static str,
        /// Fondo, paneles, superficies, elevado, borde, destello (el «neón cian» de la web), texto y apagado.
        rgb: [u32; 8],
        /// Acento de partida del tema (el «neón violeta» de la web).
        pub accent: [u8; 3],
    }
    pub const THEMES: [Theme; 4] = [
        Theme { name: "Nebula", rgb: [0x0d0c17, 0x13121f, 0x1a1929, 0x252338, 0x2e2c45, 0xa3e7f0, 0xffffff, 0xb4b3c9], accent: [0xc3, 0xa9, 0xf8] },
        Theme { name: "Supernova", rgb: [0x0e0505, 0x170a0b, 0x231113, 0x331a1c, 0x452627, 0xffbe53, 0xffffff, 0xd4b4b4], accent: [0xff, 0x8e, 0x3c] },
        Theme { name: "Matrix", rgb: [0x040c07, 0x08130d, 0x0c1b12, 0x12281b, 0x1b3a26, 0x55f991, 0xffffff, 0xa6cbb5], accent: [0x55, 0xf9, 0x91] },
        Theme { name: "Void", rgb: [0x070709, 0x0e0e11, 0x15161a, 0x202227, 0x2c2e35, 0xffffff, 0xffffff, 0x94a3b8], accent: [0xcb, 0xd5, 0xe1] },
    ];
    static THEME: AtomicUsize = AtomicUsize::new(0);
    pub fn set_theme(i: usize) {
        THEME.store(i.min(THEMES.len() - 1), Ordering::Relaxed);
    }
    pub fn theme() -> usize {
        THEME.load(Ordering::Relaxed)
    }
    fn rgb(v: u32) -> Color32 {
        Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }
    fn pick(i: usize) -> Color32 {
        rgb(THEMES[theme()].rgb[i])
    }
    pub fn bg() -> Color32 {
        pick(0)
    }
    pub fn panel() -> Color32 {
        pick(1)
    }
    pub fn surface() -> Color32 {
        pick(2)
    }
    pub fn raised() -> Color32 {
        pick(3)
    }
    pub fn border() -> Color32 {
        pick(4)
    }
    pub fn cyan() -> Color32 {
        pick(5)
    }
    pub fn text() -> Color32 {
        pick(6)
    }
    pub fn muted() -> Color32 {
        pick(7)
    }
    /// Acento de partida (el lila de Nebula); el usuario puede elegir otro.
    pub const ACCENT_DEFAULT: [u8; 3] = THEMES[0].accent;
    static ACCENT_RGB: AtomicU32 = AtomicU32::new(0xc3a9f8);
    /// Relleno de los botones principales y de lo seleccionado.
    pub fn accent() -> Color32 {
        rgb(ACCENT_RGB.load(Ordering::Relaxed))
    }
    /// El acento aclarado, para texto y bordes (el acento tal cual no se lee bien sobre el fondo).
    pub fn accent_text() -> Color32 {
        accent().lerp_to_gamma(Color32::WHITE, 0.45)
    }
    /// Texto sobre un relleno: oscuro sobre los acentos claros de la web (lila, verde neón), blanco sobre los fuertes.
    pub fn on(fill: Color32) -> Color32 {
        let l = 0.2126 * fill.r() as f32 + 0.7152 * fill.g() as f32 + 0.0722 * fill.b() as f32;
        if l > 150.0 { Color32::from_rgb(0x0d, 0x0c, 0x17) } else { Color32::WHITE }
    }
    pub fn set_accent(c: [u8; 3]) {
        ACCENT_RGB.store(u32::from_be_bytes([0, c[0], c[1], c[2]]), Ordering::Relaxed);
    }
    /// Verde de «listo» y de los medidores.
    pub const GREEN: Color32 = Color32::from_rgb(0x3e, 0xcf, 0x8e);
    pub const YELLOW: Color32 = Color32::from_rgb(0xf5, 0xc5, 0x42);
    /// En directo y avisos (texto sobre fondo oscuro).
    pub const PINK: Color32 = Color32::from_rgb(0xff, 0x8a, 0x93);
    /// Rojo de «en directo» para rellenos.
    pub const LIVE: Color32 = Color32::from_rgb(0xf2, 0x54, 0x5b);
}

/// Las letras de blackmoderm.netlify.app: Manrope para el texto, JetBrains Mono para las cifras y Unbounded
/// (familia «display») para el nombre y los títulos. Las de serie de egui quedan detrás para símbolos y emojis.
pub fn install_fonts(ctx: &egui::Context) {
    use egui::{FontData, FontFamily, epaint::text::{FontTweak, VariationCoords}};
    let mut f = egui::FontDefinitions::default();
    let weight = |bytes: &'static [u8], w: f32| FontData { tweak: FontTweak { coords: VariationCoords::new([(b"wght", w)]), ..Default::default() }, ..FontData::from_static(bytes) };
    f.font_data.insert("manrope".into(), weight(include_bytes!("../../../assets/fuentes/manrope.ttf"), 500.0).into());
    f.font_data.insert("jetbrains".into(), weight(include_bytes!("../../../assets/fuentes/jetbrainsmono.ttf"), 400.0).into());
    f.font_data.insert("unbounded".into(), weight(include_bytes!("../../../assets/fuentes/unbounded.ttf"), 600.0).into());
    let fallback = f.families[&FontFamily::Proportional].clone();
    f.families.get_mut(&FontFamily::Proportional).unwrap().insert(0, "manrope".into());
    f.families.get_mut(&FontFamily::Monospace).unwrap().insert(0, "jetbrains".into());
    f.families.insert(FontFamily::Name("display".into()), std::iter::once("unbounded".to_string()).chain(fallback).collect());
    ctx.set_fonts(f);
}

/// Texto con la letra de títulos (Unbounded).
fn display(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).family(egui::FontFamily::Name("display".into())).size(size)
}

/// Tema de la ventana: el de la web elegido, bordes finos, esquinas redondeadas y el color de acento.
pub fn apply_theme(ctx: &egui::Context, theme_index: usize, accent_rgb: [u8; 3]) {
    use nebula::*;
    set_theme(theme_index);
    set_accent(accent_rgb);
    let mut v = egui::Visuals::dark();
    (v.panel_fill, v.window_fill, v.extreme_bg_color, v.faint_bg_color) = (panel(), surface(), bg(), surface());
    v.override_text_color = Some(text());
    v.hyperlink_color = cyan();
    v.selection.bg_fill = accent().gamma_multiply(0.55);
    v.selection.stroke = egui::Stroke::new(1.0, Color32::WHITE);
    v.window_stroke = egui::Stroke::new(1.0, border());
    v.window_corner_radius = egui::CornerRadius::same(12);
    v.menu_corner_radius = egui::CornerRadius::same(10);
    let r = egui::CornerRadius::same(8);
    for (w, fill) in [(&mut v.widgets.noninteractive, panel()), (&mut v.widgets.inactive, surface()), (&mut v.widgets.hovered, raised()), (&mut v.widgets.active, raised()), (&mut v.widgets.open, raised())] {
        (w.bg_fill, w.weak_bg_fill, w.corner_radius) = (fill, fill, r);
    }
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, border());
    v.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, muted());
    v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, border());
    v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, accent_text().gamma_multiply(0.7));
    v.widgets.active.bg_stroke = egui::Stroke::new(1.0, accent_text());
    v.slider_trailing_fill = true;
    ctx.set_theme(egui::Theme::Dark);
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.style_mut_of(egui::Theme::Dark, |s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.slider_width = 170.0;
        s.spacing.interact_size.y = 24.0;
    });
}

/// Iconos dibujados (las fuentes de egui no traen ojo, candado ni papelera).
#[derive(Clone, Copy)]
enum Icon {
    Eye(bool),
    Lock(bool),
    Trash,
    Close,
    Plus,
    Up,
    Down,
    Gear,
    Copy,
    Undo,
    Redo,
    Speaker(bool),
}

/// Un icono de 18×18 que se pulsa; `on` lo pinta con color, apagado en gris.
fn icon_button(ui: &mut egui::Ui, icon: Icon, color: Color32, tip: &str) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::click());
    let resp = resp.on_hover_text(tip);
    let color = if resp.hovered() { Color32::WHITE } else { color };
    let (p, c, st) = (ui.painter(), r.center(), egui::Stroke::new(1.4, color));
    match icon {
        Icon::Eye(open) => {
            let pts = |sign: f32| (0..=12).map(|i| {
                let t = i as f32 / 12.0 * std::f32::consts::PI;
                c + egui::vec2(-7.0 * t.cos(), sign * 4.5 * t.sin())
            }).collect::<Vec<_>>();
            p.add(egui::Shape::line(pts(1.0), st));
            p.add(egui::Shape::line(pts(-1.0), st));
            p.circle_stroke(c, 2.0, st);
            if !open {
                p.line_segment([c + egui::vec2(-6.0, 6.0), c + egui::vec2(6.0, -6.0)], st);
            }
        }
        Icon::Lock(locked) => {
            p.rect_stroke(egui::Rect::from_center_size(c + egui::vec2(0.0, 2.5), egui::vec2(10.0, 7.0)), 1.5, st, egui::StrokeKind::Middle);
            let off = if locked { 0.0 } else { 3.0 };
            let arc: Vec<_> = (0..=10).map(|i| {
                let t = i as f32 / 10.0 * std::f32::consts::PI;
                c + egui::vec2(-3.0 * t.cos() + off, -1.0 - 3.5 * t.sin())
            }).collect();
            p.add(egui::Shape::line(arc, st));
        }
        Icon::Trash => {
            p.line_segment([c + egui::vec2(-5.5, -4.0), c + egui::vec2(5.5, -4.0)], st);
            p.line_segment([c + egui::vec2(-2.0, -6.0), c + egui::vec2(2.0, -6.0)], st);
            p.add(egui::Shape::line(vec![c + egui::vec2(-4.0, -4.0), c + egui::vec2(-3.2, 6.0), c + egui::vec2(3.2, 6.0), c + egui::vec2(4.0, -4.0)], st));
        }
        Icon::Close => {
            p.line_segment([c + egui::vec2(-4.0, -4.0), c + egui::vec2(4.0, 4.0)], st);
            p.line_segment([c + egui::vec2(-4.0, 4.0), c + egui::vec2(4.0, -4.0)], st);
        }
        Icon::Plus => {
            p.line_segment([c + egui::vec2(-5.0, 0.0), c + egui::vec2(5.0, 0.0)], st);
            p.line_segment([c + egui::vec2(0.0, -5.0), c + egui::vec2(0.0, 5.0)], st);
        }
        Icon::Up | Icon::Down => {
            let s = if matches!(icon, Icon::Up) { 1.0 } else { -1.0 };
            p.line_segment([c + egui::vec2(0.0, 5.0 * s), c + egui::vec2(0.0, -5.0 * s)], st);
            p.add(egui::Shape::line(vec![c + egui::vec2(-4.0, -s), c + egui::vec2(0.0, -5.0 * s), c + egui::vec2(4.0, -s)], st));
        }
        Icon::Gear => {
            p.circle_stroke(c, 2.2, st);
            p.circle_stroke(c, 5.0, st);
            for i in 0..8 {
                let a = i as f32 / 8.0 * std::f32::consts::TAU;
                let d = egui::vec2(a.cos(), a.sin());
                p.line_segment([c + d * 5.0, c + d * 7.0], egui::Stroke::new(2.0, color));
            }
        }
        Icon::Copy => {
            p.rect_stroke(egui::Rect::from_min_size(c + egui::vec2(-5.5, -3.5), egui::vec2(8.0, 9.0)), 1.5, st, egui::StrokeKind::Middle);
            p.add(egui::Shape::line(vec![c + egui::vec2(-2.5, -5.5), c + egui::vec2(5.5, -5.5), c + egui::vec2(5.5, 3.5)], st));
        }
        Icon::Undo | Icon::Redo => {
            let s = if matches!(icon, Icon::Undo) { 1.0 } else { -1.0 };
            let arc: Vec<_> = (0..=12).map(|i| {
                let t = i as f32 / 12.0 * std::f32::consts::PI;
                c + egui::vec2(s * 4.5 * t.cos(), 1.0 - 4.5 * t.sin())
            }).collect();
            let tip = arc[arc.len() - 1];
            p.add(egui::Shape::line(arc, st));
            p.add(egui::Shape::line(vec![tip + egui::vec2(-3.0 * s, -2.5), tip, tip + egui::vec2(2.5 * s, -2.5)], st));
        }
        Icon::Speaker(muted) => {
            p.add(egui::Shape::closed_line(vec![c + egui::vec2(-6.0, -2.0), c + egui::vec2(-3.0, -2.0), c + egui::vec2(1.0, -5.5), c + egui::vec2(1.0, 5.5), c + egui::vec2(-3.0, 2.0), c + egui::vec2(-6.0, 2.0)], st));
            if muted {
                p.line_segment([c + egui::vec2(3.5, -3.0), c + egui::vec2(7.5, 3.0)], st);
                p.line_segment([c + egui::vec2(3.5, 3.0), c + egui::vec2(7.5, -3.0)], st);
            } else {
                let arc: Vec<_> = (0..=8).map(|i| {
                    let t = (i as f32 / 8.0 - 0.5) * 1.6;
                    c + egui::vec2(3.0 + 3.5 * t.cos(), 3.5 * t.sin())
                }).collect();
                p.add(egui::Shape::line(arc, st));
            }
        }
    }
    resp
}

/// El logo: un planeta con su órbita.
fn logo(ui: &mut egui::Ui, live: bool) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
    planet(ui.painter(), r.center(), r.width() / 128.0, live);
}

/// El logo de blackmoderm.netlify.app (favicon.svg): planeta oscuro con un anillo inclinado en degradado
/// lila → cian → rosa. `s` = escala sobre su caja de 128; con `live`, una luna roja recorre el anillo.
fn planet(p: &egui::Painter, c: egui::Pos2, s: f32, live: bool) {
    let grad = |t: f32| {
        let (a, b, k) = if t < 0.5 { ([0xc3, 0xa9, 0xf8], [0xa3, 0xe7, 0xf0], t * 2.0) } else { ([0xa3, 0xe7, 0xf0], [0xf6, 0xb3, 0xe5], t * 2.0 - 1.0) };
        let m = |i: usize| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * k) as u8;
        Color32::from_rgb(m(0), m(1), m(2))
    };
    let (sin, cos) = (-16f32).to_radians().sin_cos();
    // mitad del anillo: de detrás (arriba, tenue) o de delante (abajo, gruesa)
    let ring = |front: bool, width: f32, alpha: f32| {
        let n = 24;
        for i in 0..n {
            let at = |j: usize| {
                let t = std::f32::consts::PI * j as f32 / n as f32;
                let (x, y) = (-52.0 * t.cos(), if front { 15.0 } else { -15.0 } * t.sin());
                c + egui::vec2(x * cos - y * sin, x * sin + y * cos) * s
            };
            p.line_segment([at(i), at(i + 1)], egui::Stroke::new(width * s, grad(i as f32 / n as f32).gamma_multiply(alpha)));
        }
    };
    ring(false, 7.0, 0.5);
    p.circle_stroke(c, 29.0 * s, egui::Stroke::new(6.0 * s, grad(0.5)));
    p.circle_filled(c, 25.0 * s, Color32::from_rgb(0x05, 0x04, 0x0a));
    ring(true, 9.0, 1.0);
    if live {
        let t = (p.ctx().input(|i| i.time) as f32 * 1.2) % std::f32::consts::TAU;
        let (x, y) = (52.0 * t.cos(), 15.0 * t.sin());
        p.circle_filled(c + egui::vec2(x * cos - y * sin, x * sin + y * cos) * s, 9.0 * s, nebula::LIVE);
        p.ctx().request_repaint();
    }
}

/// «01:24:07» desde `t`.
fn elapsed(t: Instant) -> String {
    let s = t.elapsed().as_secs();
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// Pastilla de estado («EN VIVO 01:24:07»).
fn pill(ui: &mut egui::Ui, text: String, fg: Color32, bg: Color32, dot: Option<Color32>) {
    egui::Frame::new().fill(bg).corner_radius(99).inner_margin(egui::Margin::symmetric(10, 4)).show(ui, |ui| {
        ui.horizontal(|ui| {
            if let Some(d) = dot {
                let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 4.0, d);
            }
            ui.label(RichText::new(text).strong().color(fg));
        });
    });
}

/// Tras iniciar o parar algo, el botón que lo deshace no responde 2 s: un doble clic no corta un directo
/// (el botón cambia de Iniciar a Detener en el mismo sitio).
fn just_toggled(ui: &egui::Ui, key: &str) -> bool {
    ui.ctx().data(|d| d.get_temp::<Instant>(egui::Id::unique(("cambio", key)))).is_some_and(|t| t.elapsed() < Duration::from_secs(2))
}

fn mark_toggled(ui: &egui::Ui, key: &str) {
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(("cambio", key)), Instant::now()));
}

/// Barra de estado: si estás en directo y cómo va el equipo, siempre a la vista.
fn status_bar(ui: &mut egui::Ui, s: &Shared) {
    ui.horizontal(|ui| {
        let live = s.dests.iter().filter(|d| d.2).count();
        let (dot, text) = if live > 0 { (nebula::PINK, format!("En directo · {live}")) } else { (nebula::muted(), "Sin emisión".to_string()) };
        let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
        ui.painter().circle_filled(r.center(), 4.0, dot);
        ui.label(RichText::new(text).small().color(dot));
        if s.gaming {
            ui.label(RichText::new("· Modo gaming: vista previa en pausa mientras juegas").small().color(nebula::accent_text()));
        }
        if s.ended {
            ui.label(RichText::new("· el motor se ha detenido: mira el log").small().color(Color32::LIGHT_RED));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let b = &s.bar;
            let mono = |t: String| RichText::new(t).small().monospace().color(nebula::muted());
            ui.label(mono(format!("RAM {:.0} MB", b.ram_mb)));
            ui.label(mono(format!("CPU {:.0} %", b.cpu)));
            if let Some((g, e)) = b.gpu {
                ui.label(mono(format!("GPU {g:.0} % · cod. {e:.0} %")));
            }
            let fps_color = if b.fps + 2 < 60 && b.fps > 0 { Color32::LIGHT_RED } else { nebula::cyan() };
            ui.label(RichText::new(format!("{} fps", b.fps)).small().monospace().color(fps_color));
        });
    });
}

/// Título de sección en mayúsculas pequeñas, como en la web.
fn heading(ui: &mut egui::Ui, text: &str) {
    ui.label(display(text.to_uppercase(), 10.0).color(nebula::muted()));
}

/// Botón principal: relleno de color y texto blanco.
fn primary(text: &str, fill: Color32) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).strong().color(nebula::on(fill))).fill(fill).min_size(egui::vec2(0.0, 34.0))
}

#[derive(Clone)]
pub struct LayerBox {
    pub name: String,
    /// Nombre que le puso el usuario.
    pub label: Option<String>,
    /// Lo que muestra (enlace, archivo, ventana…), para cambiarlo en Propiedades. El enlace de una web puede
    /// llevar un token: solo se enseña si se pide.
    pub source: msa_core::Visual,
    /// Vídeo de archivo: posición y duración en s (0: aún no se sabe; -1: no está sonando, su escena no está en el
    /// aire), en pausa y si se repite.
    pub media: Option<(f32, f32, bool, bool)>,
    /// x, y, ancho, alto en píxeles del lienzo.
    pub rect: [i32; 4],
    /// Recorte izq., arriba, der., abajo en píxeles de la fuente.
    pub crop: [u32; 4],
    pub rotation: f32,
    pub locked: bool,
    pub hidden: bool,
    /// 0–1.
    pub opacity: f32,
    pub flip: bool,
    /// Brillo, contraste, saturación y gamma (sin corrección: None).
    pub color: Option<[f32; 4]>,
    /// Pantalla verde: color (#RRGGBB) y similitud, suavizado y quitar reflejo (0–1).
    pub key: Option<(String, [f32; 3])>,
    /// Radio de las esquinas y grosor del marco (px del lienzo) y color del marco.
    pub frame: Option<(f32, f32, String)>,
    /// Si es de texto: fuente, tamaño, color RGBA (0–1) y negrita.
    pub text: Option<(String, f32, [f32; 4], bool)>,
}

#[derive(Clone)]
pub struct AudioRow {
    pub id: String,
    pub name: String,
    /// Pico lineal del último tramo.
    pub level: f32,
    /// 1.0 = 100 %.
    pub volume: f32,
    pub muted: bool,
    /// -1 izquierda … 1 derecha.
    pub balance: f32,
    pub mono: bool,
    /// Se oye por los auriculares.
    pub monitor: bool,
    pub delay_ms: u32,
    /// Filtros activos en orden: nombre («ruido», «puerta», «compresor», «limitador», «ganancia») y dB (ganancia).
    pub filters: Vec<(String, f32)>,
}

/// Preferencias de la interfaz: van en `ventana.ron`, no en la configuración de la emisión.
const ACCENT_KEY: &str = "acento";
const THEME_KEY: &str = "tema";
const OFF_DESTS_KEY: &str = "destinos-apagados";
const DOCK_H_KEY: &str = "alto-paneles";
const WIZARD_KEY: &str = "asistente-visto";

/// Estado del asistente: paso, respuestas y el equipo (se lee al abrirlo).
struct Wizard {
    step: usize,
    content: crate::wizard::Content,
    upload_mbps: f32,
    hw: crate::diag::Hardware,
    use_fps: bool,
    use_profiles: bool,
}
/// Acentos para elegir con un clic.
const ACCENTS: [(&str, [u8; 3]); 6] = [("Lila", nebula::ACCENT_DEFAULT), ("Cian", [0x2f, 0xb8, 0xd8]), ("Rosa", [0xe0, 0x4f, 0x9a]), ("Verde", [0x2f, 0xb3, 0x7a]), ("Naranja", [0xe8, 0x84, 0x2c]), ("Azul", [0x3d, 0x7b, 0xf0])];

pub struct App {
    shared: Arc<Mutex<Shared>>,
    tx: Sender<String>,
    textures: Vec<(TextureHandle, u64)>,
    /// Vista previa de la escena en preparación (modo estudio), por lienzo.
    studio_textures: Vec<(TextureHandle, u64)>,
    /// Volumen que se está moviendo o que se acaba de mandar: manda sobre el del motor un momento.
    vols: HashMap<String, (f32, Option<Instant>)>,
    edit: Edit,
    /// Desde cuándo se emite y se graba (para los relojes de la barra de arriba).
    live_since: Option<Instant>,
    rec_since: Option<Instant>,
    /// Primer fotograma: el alto del panel de abajo se impone hasta que la ventana toma su tamaño.
    started: Option<Instant>,
    /// Avisos flotantes abajo a la derecha: es error, texto, cuándo llegó y cuántas veces seguidas.
    toasts: Vec<(bool, String, Instant, u32)>,
}

impl App {
    /// Avisos y errores del log como tarjetas flotantes (6 s; los errores, 12 s), sin tener que abrir el log.
    fn toasts(&mut self, ctx: &egui::Context) {
        for (err, text) in std::mem::take(&mut *crate::diag::ALERTS.lock().unwrap()) {
            // el mismo aviso repetido (p. ej. saturación cada 5 s) no apila tarjetas: cuenta y se renueva
            match self.toasts.iter_mut().find(|t| t.1 == text) {
                Some(t) => (t.2, t.3) = (Instant::now(), t.3 + 1),
                None => self.toasts.push((err, text, Instant::now(), 1)),
            }
        }
        self.toasts.retain(|t| t.2.elapsed() < Duration::from_secs(if t.0 { 12 } else { 6 }));
        if self.toasts.len() > 3 {
            self.toasts.drain(..self.toasts.len() - 3);
        }
        if self.toasts.is_empty() {
            return;
        }
        let mut close = None;
        egui::Area::new(egui::Id::unique("avisos")).order(egui::Order::Foreground).anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -40.0)).show(ctx, |ui| {
            for (i, (err, text, at, n)) in self.toasts.iter().enumerate() {
                // aparece deslizándose desde la derecha
                let t = (at.elapsed().as_secs_f32() / 0.25).min(1.0);
                let c = if *err { nebula::LIVE } else { nebula::YELLOW };
                egui::Frame::new().fill(nebula::raised()).stroke(egui::Stroke::new(1.0, c.gamma_multiply(0.7))).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8)).outer_margin(egui::Margin { left: ((1.0 - t) * 60.0) as i8, ..Default::default() }).show(ui, |ui| {
                    ui.set_max_width(360.0);
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                        ui.painter().circle_filled(r.center(), 4.0, c);
                        let extra = if *n > 1 { format!(" (×{n})") } else { String::new() };
                        ui.add(egui::Label::new(RichText::new(format!("{}{text}{extra}", if *err { "Error: " } else { "" })).color(nebula::text())).wrap());
                        if icon_button(ui, Icon::Close, nebula::muted(), "Cerrar").clicked() {
                            close = Some(i);
                        }
                    });
                });
                ui.add_space(6.0);
            }
        });
        if let Some(i) = close {
            self.toasts.remove(i);
        }
        if self.toasts.iter().any(|t| t.2.elapsed() < Duration::from_millis(250)) {
            ctx.request_repaint(); // mientras entra deslizándose
        } else {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    /// El lienzo a pantalla completa en otra pantalla (para verlo en grande o en un monitor de cara al público).
    /// Esc o doble clic lo cierran.
    fn projector(&mut self, ctx: &egui::Context) {
        let Some((lane, mon)) = self.edit.projector else { return };
        let Some(&[x, y, w, h]) = capture::monitor_rects().get(mon) else {
            self.edit.projector = None;
            return;
        };
        // el motor dibuja la vista previa de ese lienzo al tamaño de la pantalla, no al del panel
        if let Some(want) = self.edit.want.get_mut(lane) {
            *want = (*want).max(w.max(h) as u32);
        }
        let ppp = ctx.pixels_per_point();
        let builder = egui::ViewportBuilder::default()
            .with_title("Proyector · Black Orbit")
            .with_position([x as f32 / ppp + 40.0, y as f32 / ppp + 40.0])
            .with_inner_size([w as f32 / ppp / 2.0, h as f32 / ppp / 2.0])
            .with_fullscreen(true);
        let tex = self.textures.get(lane).map(|t| t.0.clone());
        let mut close = false;
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("proyector"), builder, |ui, _| {
            egui::CentralPanel::default().frame(egui::Frame::new().fill(Color32::BLACK)).show(ui, |ui| {
                let area = ui.max_rect();
                let resp = ui.allocate_rect(area, egui::Sense::click());
                match &tex {
                    Some(t) => {
                        let ar = t.aspect_ratio();
                        let size = if area.aspect_ratio() > ar { egui::vec2(area.height() * ar, area.height()) } else { egui::vec2(area.width(), area.width() / ar) };
                        let r = egui::Rect::from_center_size(area.center(), size);
                        ui.painter().image(t.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                    }
                    None => {
                        ui.painter().text(area.center(), egui::Align2::CENTER_CENTER, "La vista previa está apagada", egui::FontId::proportional(20.0), nebula::muted());
                    }
                }
                resp.on_hover_text("Esc o doble clic para cerrar").double_clicked().then(|| close = true);
            });
            if ui.ctx().input(|i| i.key_pressed(egui::Key::Escape) || i.viewport().close_requested()) {
                close = true;
            }
        });
        if close {
            self.edit.projector = None;
        }
    }

    pub fn new(cc: &eframe::CreationContext, shared: Arc<Mutex<Shared>>, tx: Sender<String>) -> Self {
        let mut edit = Edit::default();
        edit.theme = cc.storage.and_then(|st| eframe::get_value(st, THEME_KEY)).unwrap_or(0);
        // el violeta de serie de antes pasa al lila de Black Orbit; un acento elegido a mano se respeta
        edit.accent = cc.storage.and_then(|st| eframe::get_value(st, ACCENT_KEY)).filter(|c| *c != [0x7c, 0x6c, 0xf2]).unwrap_or(nebula::THEMES[edit.theme.min(3)].accent);
        install_fonts(&cc.egui_ctx);
        edit.off_dests = cc.storage.and_then(|st| eframe::get_value(st, OFF_DESTS_KEY)).unwrap_or_default();
        apply_theme(&cc.egui_ctx, edit.theme, edit.accent);
        edit.dock_h = cc.storage.and_then(|st| eframe::get_value(st, DOCK_H_KEY)).unwrap_or(300.0);
        edit.wizard_seen = cc.storage.and_then(|st| eframe::get_value(st, WIZARD_KEY)).unwrap_or(false);
        Self { shared, tx, textures: Vec::new(), studio_textures: Vec::new(), vols: HashMap::new(), edit, live_since: None, rec_since: None, started: None, toasts: Vec::new() }
    }
}

/// Tipos de fuente que se pueden añadir (cada uno abre su ventana, como en OBS).
#[derive(Clone, Copy, PartialEq)]
enum SrcKind {
    Pantalla,
    Ventana,
    Camara,
    Web,
    Imagen,
    Video,
    Escena,
    Texto,
    Color,
}

impl SrcKind {
    const ALL: [SrcKind; 9] = [SrcKind::Pantalla, SrcKind::Ventana, SrcKind::Camara, SrcKind::Web, SrcKind::Imagen, SrcKind::Video, SrcKind::Escena, SrcKind::Texto, SrcKind::Color];
    fn label(self) -> &'static str {
        match self {
            SrcKind::Pantalla => "Captura de pantalla",
            SrcKind::Ventana => "Juego o ventana",
            SrcKind::Camara => "Cámara",
            SrcKind::Web => "Navegador (cualquier página)",
            SrcKind::Imagen => "Imagen",
            SrcKind::Video => "Vídeo o audio",
            SrcKind::Escena => "Escena (grupo reutilizable)",
            SrcKind::Texto => "Texto",
            SrcKind::Color => "Color",
        }
    }
}

/// Nombre legible de una capa a partir del que da el motor («ventana osu!.exe» → «osu!.exe»), y su tipo.
/// Lo que se escribe en Propiedades antes de aplicarlo; se rehace al cambiar de fuente o si cambia por otro
/// lado (deshacer) mientras no se está escribiendo.
struct SrcForm {
    at: (usize, usize),
    base: (Option<String>, msa_core::Visual),
    name: String,
    /// Enlace, texto o color (#RRGGBBAA), según el tipo.
    value: String,
    web_size: [u32; 2],
    show_url: bool,
    color: Color32,
}

/// El nombre propio de la fuente o, sin él, su descripción.
fn shown_name(b: &LayerBox) -> String {
    b.label.clone().unwrap_or_else(|| pretty(&b.name).1)
}

fn pretty(name: &str) -> (&'static str, String) {
    let (kind, rest) = name.split_once(' ').unwrap_or((name, ""));
    match kind {
        "pantalla" => ("pantalla", format!("Pantalla {rest}")),
        "ventana" => ("ventana", rest.to_string()),
        "juego" => ("ventana", "Juego".into()),
        "webcam" => ("camara", "Cámara".into()),
        "web" => ("web", format!("Navegador · {}", rest.trim_start_matches("https://").trim_start_matches("http://"))),
        "imagen" => ("imagen", rest.to_string()),
        "video" => ("video", rest.to_string()),
        "escena" => ("escena", format!("Escena {rest}")),
        "texto" => ("texto", format!("Texto {rest}")),
        "color" => ("color", format!("Color {rest}")),
        _ => ("", name.to_string()),
    }
}

/// Icono pequeño del tipo de fuente.
fn kind_icon(ui: &mut egui::Ui, kind: &str, color: Color32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
    let (p, c, st) = (ui.painter(), r.center(), egui::Stroke::new(1.2, color));
    match kind {
        "pantalla" => {
            p.rect_stroke(egui::Rect::from_center_size(c + egui::vec2(0.0, -1.5), egui::vec2(12.0, 8.0)), 1.5, st, egui::StrokeKind::Middle);
            p.line_segment([c + egui::vec2(-3.0, 5.5), c + egui::vec2(3.0, 5.5)], st);
        }
        "ventana" => {
            p.rect_stroke(egui::Rect::from_center_size(c, egui::vec2(12.0, 10.0)), 1.5, st, egui::StrokeKind::Middle);
            p.line_segment([c + egui::vec2(-6.0, -2.0), c + egui::vec2(6.0, -2.0)], st);
        }
        "camara" => {
            p.rect_stroke(egui::Rect::from_center_size(c + egui::vec2(-1.5, 0.0), egui::vec2(9.0, 8.0)), 1.5, st, egui::StrokeKind::Middle);
            p.add(egui::Shape::closed_line(vec![c + egui::vec2(3.0, -1.5), c + egui::vec2(6.5, -3.5), c + egui::vec2(6.5, 3.5), c + egui::vec2(3.0, 1.5)], st));
        }
        "web" => {
            p.circle_stroke(c, 5.5, st);
            p.line_segment([c + egui::vec2(-5.5, 0.0), c + egui::vec2(5.5, 0.0)], st);
            p.add(egui::Shape::ellipse_stroke(c, egui::vec2(2.5, 5.5), st));
        }
        "imagen" => {
            p.rect_stroke(egui::Rect::from_center_size(c, egui::vec2(12.0, 10.0)), 1.5, st, egui::StrokeKind::Middle);
            p.add(egui::Shape::line(vec![c + egui::vec2(-5.0, 4.0), c + egui::vec2(-1.5, 0.0), c + egui::vec2(1.0, 2.5), c + egui::vec2(2.5, 1.0), c + egui::vec2(5.0, 4.0)], st));
        }
        "escena" => {
            p.rect_stroke(egui::Rect::from_center_size(c + egui::vec2(1.5, 1.5), egui::vec2(10.0, 8.0)), 1.5, st, egui::StrokeKind::Middle);
            p.rect_filled(egui::Rect::from_center_size(c - egui::vec2(1.5, 1.5), egui::vec2(10.0, 8.0)), 1.5, nebula::panel());
            p.rect_stroke(egui::Rect::from_center_size(c - egui::vec2(1.5, 1.5), egui::vec2(10.0, 8.0)), 1.5, st, egui::StrokeKind::Middle);
        }
        "video" => {
            p.rect_stroke(egui::Rect::from_center_size(c, egui::vec2(12.0, 10.0)), 1.5, st, egui::StrokeKind::Middle);
            p.add(egui::Shape::convex_polygon(vec![c + egui::vec2(-1.5, -2.5), c + egui::vec2(2.5, 0.0), c + egui::vec2(-1.5, 2.5)], color, egui::Stroke::NONE));
        }
        "texto" => {
            p.line_segment([c + egui::vec2(-4.5, -4.5), c + egui::vec2(4.5, -4.5)], st);
            p.line_segment([c + egui::vec2(0.0, -4.5), c + egui::vec2(0.0, 5.0)], st);
        }
        "color" => {
            p.rect_filled(egui::Rect::from_center_size(c, egui::vec2(10.0, 10.0)), 2.0, color.gamma_multiply(0.7));
        }
        _ => {
            p.circle_filled(c, 2.5, color);
        }
    }
}

/// «1:05» o «1:02:03».
fn clock(secs: f32) -> String {
    let s = secs.max(0.0) as u32;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// La capa que se crea al soltar un archivo en la vista previa, según su extensión.
fn dropped_layer(path: &std::path::Path) -> Option<String> {
    const IMAGES: [&str; 6] = ["png", "jpg", "jpeg", "bmp", "gif", "webp"];
    const MEDIA: [&str; 12] = ["mp4", "mov", "mkv", "webm", "avi", "wmv", "mp3", "wav", "m4a", "aac", "flac", "wma"];
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    let kind = if IMAGES.contains(&ext.as_str()) { "imagen" } else if MEDIA.contains(&ext.as_str()) { "video" } else { return None };
    Some(format!("{kind} {}", path.display()))
}

/// Etiqueta pequeña con fondo, como «Vertical» en un destino.
fn tag(ui: &mut egui::Ui, text: &str, on: bool) {
    let c = if on { nebula::accent_text() } else { nebula::muted() };
    let g = ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(11.0), c);
    let (r, _) = ui.allocate_exact_size(g.size() + egui::vec2(10.0, 3.0), egui::Sense::hover());
    ui.painter().rect_filled(r, 4.0, nebula::accent().gamma_multiply(if on { 0.22 } else { 0.1 }));
    ui.painter().galley(r.center() - g.size() / 2.0, g, c);
}

/// Interruptor redondo, como el de los móviles.
fn toggle(ui: &mut egui::Ui, on: bool, enabled: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(egui::vec2(34.0, 18.0), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    let t = ui.ctx().animate_bool_responsive(resp.id, on);
    let bg = if on { nebula::accent() } else { nebula::raised() };
    let bg = if enabled { bg } else { bg.gamma_multiply(0.5) };
    ui.painter().rect_filled(r, 9.0, bg);
    let x = egui::lerp((r.left() + 9.0)..=(r.right() - 9.0), t);
    ui.painter().circle_filled(egui::pos2(x, r.center().y), 6.5, if on { nebula::on(bg) } else { Color32::WHITE });
    resp
}

/// Una columna del panel de abajo, de ancho fijo y a toda la altura; lo que no quepa se recorta.
fn column(ui: &mut egui::Ui, w: f32, h: f32, add: impl FnOnce(&mut egui::Ui)) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::hover());
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Min)));
    child.shrink_clip_rect(rect.expand(2.0));
    add(&mut child);
}

/// Cabecera de una columna: título a la izquierda y sus botones a la derecha.
fn head(ui: &mut egui::Ui, title: &str, tools: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(22.0);
        heading(ui, title);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), tools);
    });
    ui.add_space(4.0);
}

/// Fila de lista que se pulsa entera (escenas, fuentes, destinos): primero el fondo que recibe los clics y
/// después, encima, lo que lleva dentro (sus iconos se pulsan aparte).
fn row(ui: &mut egui::Ui, h: f32, selected: bool, sense: egui::Sense, inner: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), sense);
    // el resaltado entra y sale en ~0,1 s en vez de saltar
    let hover = ui.ctx().animate_bool_with_time(resp.id.with("hover"), resp.hovered(), 0.1);
    let fill = if selected { nebula::accent().gamma_multiply(0.28) } else { nebula::surface().gamma_multiply(hover) };
    ui.painter().rect_filled(rect, 6.0, fill);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(egui::vec2(8.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    // el texto seleccionable se quedaría con el clic de la fila
    child.style_mut().interaction.selectable_labels = false;
    inner(&mut child);
    resp
}

/// Ventana aparte (de Windows, como las de OBS). `open` pasa a false al cerrarla.
fn tool_window(ctx: &egui::Context, key: &str, title: &str, size: [f32; 2], open: &mut bool, mut add: impl FnMut(&mut egui::Ui)) {
    let id = egui::ViewportId::from_hash_of(key);
    // encima de la ventana principal mientras se usa la app (si no, un clic en ella la tapa), pero no encima del juego
    let focused = |v| ctx.input_for(v, |i| i.viewport().focused.unwrap_or(false));
    let level = if focused(egui::ViewportId::ROOT) || focused(id) { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal };
    let builder = egui::ViewportBuilder::default().with_title(title).with_inner_size(size).with_min_inner_size([320.0, 220.0]).with_window_level(level);
    ctx.show_viewport_immediate(id, builder, |ui, _| {
        egui::CentralPanel::default().frame(egui::Frame::new().fill(nebula::panel()).inner_margin(16)).show(ui, |ui| add(ui));
        if ui.ctx().input(|i| i.viewport().close_requested()) {
            *open = false;
        }
    });
}

/// Medidor horizontal de -60 a 0 dBFS en celdas: verde, amarillo desde -18 y rojo desde -6, con el pico de los
/// últimos 1,5 s marcado.
fn hmeter(ui: &mut egui::Ui, level: f32, peak: f32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 2.0, nebula::bg());
    let to_db = |v: f32| 20.0 * v.max(1e-6).log10();
    let (db, pk) = (to_db(level), to_db(peak));
    let x_of = |db: f32| r.left() + r.width() * ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    let cells = ((r.width() / 4.0) as usize).max(1);
    for i in 0..cells {
        let (x0, x1) = (r.left() + i as f32 * r.width() / cells as f32, r.left() + (i + 1) as f32 * r.width() / cells as f32 - 1.0);
        let cell_db = (x0 - r.left()) / r.width() * 60.0 - 60.0;
        let c = if cell_db >= -6.0 { nebula::LIVE } else if cell_db >= -18.0 { nebula::YELLOW } else { nebula::GREEN };
        let lit = x1 <= x_of(db);
        p.rect_filled(egui::Rect::from_x_y_ranges(x0..=x1, r.y_range()), 1.0, if lit { c } else { c.gamma_multiply(0.12) });
    }
    if pk > -60.0 {
        let x = x_of(pk);
        p.line_segment([egui::pos2(x, r.top()), egui::pos2(x, r.bottom())], egui::Stroke::new(2.0, Color32::WHITE));
    }
}

/// Logos de las plataformas (64x64 RGBA, preparados desde los oficiales sin cambiarlos).
const LOGOS: [(&str, &[u8]); 6] = [
    ("twitch", include_bytes!("../../../assets/plataformas/twitch.rgba")),
    ("youtube", include_bytes!("../../../assets/plataformas/youtube.rgba")),
    ("kick", include_bytes!("../../../assets/plataformas/kick.rgba")),
    ("tiktok", include_bytes!("../../../assets/plataformas/tiktok.rgba")),
    ("instagram", include_bytes!("../../../assets/plataformas/instagram.rgba")),
    ("x", include_bytes!("../../../assets/plataformas/x.rgba")),
];

/// La plataforma de un destino o chat por su nombre («youtube vertical» → youtube).
/// Las plataformas que se muestran siempre en Destinos (con «Conectar» si aún no hay ninguna).
const PLATFORMS: [(&str, &str); 6] = [("Twitch", "twitch"), ("YouTube", "youtube"), ("Kick", "kick"), ("TikTok", "tiktok"), ("Instagram", "instagram"), ("X", "x")];

/// El servidor fijo de la plataforma (Twitch y YouTube tienen uno para todos; Kick, TikTok, Instagram y X
/// dan el suyo a cada cuenta o directo).
fn ingest(id: &str) -> Option<&'static str> {
    match platform_of(id)? {
        "twitch" => Some("rtmp://live.twitch.tv/app"),
        "youtube" => Some("rtmp://a.rtmp.youtube.com/live2"),
        _ => None,
    }
}

/// Pide un destino nuevo de esa plataforma en ese lienzo con un nombre libre («kick», «kick-vertical»,
/// «kick-2»…) y devuelve el nombre, para abrir su ventana y pegar servidor y clave.
fn new_dest(s: &Shared, slug: &str, lane: usize, cmds: &mut Vec<String>) -> String {
    let canvas = s.previews.get(lane).or(s.previews.first()).map_or("horizontal".to_string(), |p| p.0.clone());
    let base = if lane > 0 { format!("{slug}-{canvas}") } else { slug.to_string() };
    let taken = |id: &str| s.dests.iter().any(|d| d.0 == id) || s.config_dests.iter().any(|d| d.0 == id) || s.previews.iter().any(|p| p.0 == id);
    let id = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base}-{n}") }).find(|id| !taken(id)).unwrap();
    cmds.push(format!("destino-nuevo {id} {canvas}"));
    id
}

fn platform_of(id: &str) -> Option<&'static str> {
    let l = id.to_lowercase();
    let words: Vec<&str> = l.split(|c: char| !c.is_alphanumeric()).collect();
    LOGOS.iter().map(|l| l.0).find(|p| if *p == "x" { words.contains(&"x") || l.contains("twitter") } else { l.contains(p) || (*p == "youtube" && words.contains(&"yt")) })
}

/// El logo de la plataforma (cargado una vez y guardado en el contexto de egui), si se reconoce.
fn platform_logo(ctx: &egui::Context, id: &str) -> Option<egui::TextureHandle> {
    let p = platform_of(id)?;
    let key = egui::Id::unique(("logo", p));
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(key)) {
        return Some(t);
    }
    let px = LOGOS.iter().find(|l| l.0 == p)?.1;
    let t = ctx.load_texture(format!("logo-{p}"), egui::ColorImage::from_rgba_unmultiplied([64, 64], px), TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(key, t.clone()));
    Some(t)
}

/// Nombre para mostrar de un destino: «youtube-vertical» → «YouTube» (el lienzo va en su etiqueta), «kick-2» → «Kick 2».
fn dest_title(id: &str, canvases: &[&str]) -> String {
    let words: Vec<&str> = id.split(['-', '_', ' ']).filter(|w| !w.is_empty() && !canvases.contains(w)).collect();
    let brand = |w: &str| match w {
        "youtube" => "YouTube".to_string(),
        "tiktok" => "TikTok".into(),
        "x" => "X".into(),
        w => capitalize(w),
    };
    let t = words.iter().enumerate().map(|(i, w)| if i == 0 { brand(w) } else { w.to_string() }).collect::<Vec<_>>().join(" ");
    if t.is_empty() { capitalize(id) } else { t }
}

/// Logo de la plataforma del destino, o su color y letra si no se reconoce. `dim`: destino apagado, en gris.
fn badge_sized(ui: &mut egui::Ui, id: &str, side: f32, dim: bool) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
    if let Some(t) = platform_logo(ui.ctx(), id) {
        let tint = if dim { Color32::from_gray(110).gamma_multiply(0.6) } else { Color32::WHITE };
        egui::Image::new(&t).tint(tint).paint_at(ui, r.shrink(side * 0.04));
        return;
    }
    let (c, t) = brand(id);
    let c = if dim { nebula::muted() } else { c };
    ui.painter().rect_filled(r, side * 0.23, c.gamma_multiply(0.25));
    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, t.to_uppercase(), egui::FontId::proportional(side * 0.55), c);
}

fn badge(ui: &mut egui::Ui, id: &str) {
    badge_sized(ui, id, 22.0, false);
}

fn brand(id: &str) -> (Color32, &str) {
    let l = id.to_lowercase();
    if l.contains("twitch") {
        (Color32::from_rgb(0x91, 0x46, 0xff), "T")
    } else if l.contains("youtube") || l.contains("yt") {
        (Color32::from_rgb(0xff, 0x30, 0x30), "Y")
    } else if l.contains("kick") {
        (Color32::from_rgb(0x53, 0xfc, 0x18), "K")
    } else if l.contains("tiktok") {
        (Color32::from_rgb(0x25, 0xf4, 0xee), "T")
    } else {
        (nebula::accent(), &id[..id.char_indices().nth(1).map_or(id.len(), |(i, _)| i)])
    }
}

/// Combinación «Ctrl+Alt+K» de una tecla pulsada, en el formato de los atajos globales; sin modificador solo valen
/// las F (si no, la tecla dejaría de escribirse en todo Windows).
fn combo_of(key: egui::Key, m: egui::Modifiers) -> Result<String, String> {
    let name = key.name();
    let f_key = name.len() > 1 && name.starts_with('F') && name[1..].parse::<u32>().is_ok_and(|n| (1..=24).contains(&n));
    if !(name.len() == 1 && name.chars().all(|c| c.is_ascii_alphanumeric()) || f_key) {
        return Err(format!("La tecla «{name}» no vale para un atajo: usa letras, números o F1–F24"));
    }
    if !(m.ctrl || m.alt || m.shift) && !f_key {
        return Err("Añade Ctrl, Alt o Mayús: sin ellas la tecla dejaría de funcionar en los demás programas".into());
    }
    let mut parts = Vec::new();
    for (on, t) in [(m.ctrl, "Ctrl"), (m.alt, "Alt"), (m.shift, "Shift")] {
        if on {
            parts.push(t);
        }
    }
    parts.push(name);
    Ok(parts.join("+"))
}

struct Viewer<'a> {
    s: &'a Shared,
    textures: &'a [(TextureHandle, u64)],
    studio_textures: &'a [(TextureHandle, u64)],
    vols: &'a mut HashMap<String, (f32, Option<Instant>)>,
    cmds: &'a mut Vec<String>,
    edit: &'a mut Edit,
}

/// Editor con el ratón (DIN-03): seleccionar una capa en la vista previa, moverla, escalarla y rotarla
/// arrastrando, con guías magnéticas (DIN-11). Se manda un solo comando al soltar, para que deshacer vuelva
/// atrás el gesto entero.
#[derive(Default)]
pub struct Edit {
    /// Proyector a pantalla completa: (lienzo, pantalla).
    projector: Option<(usize, usize)>,
    /// Lienzo elegido al añadir un destino.
    new_dest_lane: usize,
    /// (lienzo, capa) seleccionada.
    sel: Option<(usize, usize)>,
    drag: Option<Drag>,
    /// Fuente que se arrastra en la lista (lienzo, capa).
    row_drag: Option<(usize, usize)>,
    /// Lo último soltado (lienzo, capa, rectángulo, rotación): se muestra hasta que el motor lo refleje.
    pending: Option<(usize, usize, [i32; 4], f32, Instant)>,
    /// Valores del panel Capa mientras se editan: (lienzo, capa, rect, recorte, rotación, último cambio).
    props: Option<Props>,
    /// Lo que se escribe en el panel Escenas: nombre de escena, texto y color de una capa nueva.
    name: String,
    text: String,
    /// Dirección del overlay web que se está escribiendo (va oculta: suele llevar un token).
    web_url: String,
    color: Color32,
    /// Formulario de clave abierto para ese destino: (destino, servidor, clave). La clave no sale de aquí
    /// más que cifrada.
    key_form: Option<(String, String, String)>,
    key_msg: String,
    /// Transición mientras se arrastra (manda sobre la del motor un momento).
    trans: Option<(u32, Instant)>,
    /// Acción a la que se le está asignando un atajo (se espera la combinación) y el último aviso.
    hk_capture: Option<String>,
    hk_msg: String,
    /// Estilo de texto que se está editando: (lienzo, capa, fuente, tamaño, color, negrita).
    tstyle: Option<(usize, usize, String, f32, Color32, bool)>,
    /// Nombre y contenido de la fuente que se están editando en Propiedades.
    src_form: Option<SrcForm>,
    /// Lienzo ampliado en la vista previa (None = todos).
    focus: Option<usize>,
    /// Vista previa a tamaño real: un píxel del lienzo, un píxel de la pantalla (con barras para moverse).
    one_to_one: bool,
    /// Lado largo que se le pide al motor para cada vista previa (se manda al empezar el siguiente fotograma).
    want: Vec<u32>,
    /// Se cambió un perfil: avisar de que se aplica al reabrir la app.
    profile_note: bool,
    /// Delay a medida que se está escribiendo, en segundos.
    delay_custom: u32,
    /// FPS a medida que se están escribiendo.
    fps_custom: u32,
    /// Pantallas y ventanas para los menús de captura y cuándo se leyeron. Se leen en otro hilo: recorrer las
    /// ventanas tarda y aquí se tiene el estado compartido con el motor, que no puede esperar.
    pickers: Pickers,
    /// Lienzo cuyas fuentes se ven en el panel Fuentes.
    src_lane: usize,
    /// Ventana de propiedades abierta, y desde cuándo se espera una fuente recién añadida.
    props_open: bool,
    props_wait: Option<Instant>,
    /// Ventana «Añadir» abierta para ese tipo, en qué lienzo (usize::MAX = todos) y pantalla y ventana elegidas.
    add_kind: Option<SrcKind>,
    add_to: usize,
    add_pick: (usize, String),
    img_path: String,
    /// Escena elegida para mostrar dentro de otra.
    scene_pick: String,
    settings_open: bool,
    /// Ventana de chat: abierta, plataforma que se ve (None = todas) y canal que se está escribiendo.
    chat_open: bool,
    chat_filter: Option<String>,
    chat_input: String,
    /// Asistente de configuración abierto (y si ya se enseñó una vez: se abre solo la primera vez).
    wizard: Option<Wizard>,
    auto_form: AutoForm,
    wizard_seen: bool,
    settings_tab: usize,
    /// Ventana de ese destino abierta.
    dest_win: Option<String>,
    /// Fuente copiada (Ctrl+C): escena, lienzo y número.
    clip: Option<(String, String, usize)>,
    /// Destinos apagados: «Iniciar transmisión» no los incluye.
    off_dests: std::collections::BTreeSet<String>,
    accent: [u8; 3],
    /// Tema de nebula::THEMES.
    theme: usize,
    /// Pico de cada medidor y cuándo se marcó.
    peaks: HashMap<String, (f32, Instant)>,
    /// Balance y retraso mientras se editan: (balance, retraso, último cambio).
    aux: HashMap<String, (f32, u32, Instant)>,
    /// Alto del panel de abajo (se guarda).
    dock_h: f32,
    /// Modo estudio: se edita `preview_scene` sin que salga al aire hasta pulsar «Transición».
    studio: bool,
    preview_scene: String,
}

/// Vuelve a abrir la app con los mismos argumentos en cuanto esta se cierre (atajos y captura quedan libres).
fn reopen() -> std::io::Result<()> {
    let q = |s: &str| format!("'{}'", s.replace('\'', "''"));
    let exe = std::env::current_exe()?;
    let args: Vec<String> = std::env::args().skip(1).map(|a| q(&a)).collect();
    let mut script = format!("Wait-Process -Id {}; Start-Process -FilePath {} -WorkingDirectory {}", std::process::id(), q(&exe.to_string_lossy()), q(&std::env::current_dir()?.to_string_lossy()));
    if !args.is_empty() {
        script += &format!(" -ArgumentList {}", args.join(","));
    }
    std::process::Command::new("powershell").args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script]).spawn().map(drop)
}

/// Valores de delay listos para elegir (DEL-04), en segundos.
const DELAY_PRESETS: [u32; 7] = [0, 5, 10, 30, 60, 120, 180];

/// Perfiles de salida (deben coincidir con `PROFILES` del motor) y lo que hacen.
const PROFILES: [(&str, &str); 5] = [
    ("lienzo", "Los ajustes generales de vídeo, al tamaño del lienzo"),
    ("twitch", "6000 kbps · 60 FPS · tamaño del lienzo"),
    ("youtube", "9000 kbps · 60 FPS · tamaño del lienzo"),
    ("tiktok", "4000 kbps · 30 FPS · tamaño del lienzo"),
    ("ligero", "3000 kbps · 30 FPS · 720p, para internet lento"),
];

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Move,
    /// Tirador de una esquina o un lado: qué bordes se mueven (`L`, `T`, `R`, `B`).
    Resize(u8),
    Rotate,
}

struct Drag {
    lane: usize,
    layer: usize,
    mode: Mode,
    start: [i32; 4],
    /// Desplazamiento acumulado en píxeles del lienzo.
    acc: egui::Vec2,
    /// Rotación mientras se gira.
    rot: f32,
}

const HANDLE: f32 = 7.0;
/// Distancia en pantalla a la que se pega una guía.
const SNAP_PX: f32 = 8.0;
/// Separación del tirador de rotación sobre la capa.
const ROT_HANDLE: f32 = 28.0;

/// El rectángulo tras arrastrar: mover, o estirar desde una esquina dejando fija la opuesta
/// (con Shift se mantiene la proporción).
/// Menú de una fuente (clic derecho en la vista previa o en la lista).
/// Devuelve `MENU_PROPS` o `MENU_COPY` si se pidió abrir las propiedades o copiar la capa.
fn layer_menu(ui: &mut egui::Ui, (scene, canvas): (&str, &str), size: (u32, u32), li: usize, b: &LayerBox, count: usize, cmds: &mut Vec<String>) -> u8 {
    ui.set_min_width(190.0);
    ui.label(RichText::new(shown_name(b)).strong());
    ui.separator();
    let mut ask = 0;
    if ui.button("Propiedades…").clicked() {
        ask = MENU_PROPS;
        ui.close();
    }
    if ui.button("Cambiar nombre…").on_hover_text("En Propiedades, arriba").clicked() {
        ask = MENU_PROPS;
        ui.close();
    }
    let reload = match b.source {
        msa_core::Visual::Web { .. } => Some("Actualizar página"),
        msa_core::Visual::Image { .. } | msa_core::Visual::Media { .. } => Some("Recargar archivo"),
        _ => None,
    };
    if let Some(text) = reload
        && ui.button(text).clicked()
    {
        cmds.push(format!("recargar {scene} {canvas} {li}"));
        ui.close();
    }
    if ui.add(egui::Button::new("Copiar").shortcut_text("Ctrl+C")).clicked() {
        ask = MENU_COPY;
        ui.close();
    }
    ui.separator();
    let mut item = |ui: &mut egui::Ui, on: bool, text: &str, cmd: String| {
        if ui.add_enabled(on, egui::Button::new(text)).clicked() {
            cmds.push(cmd);
            ui.close();
        }
    };
    let yn = |v: bool| if v { "no" } else { "si" };
    item(ui, true, if b.hidden { "Mostrar" } else { "Ocultar" }, format!("ocultar {scene} {canvas} {li} {}", yn(b.hidden)));
    item(ui, true, if b.locked { "Desbloquear" } else { "Bloquear" }, format!("bloquear {scene} {canvas} {li} {}", yn(b.locked)));
    item(ui, true, if b.flip { "Quitar espejo" } else { "Espejo" }, format!("espejo {scene} {canvas} {li} {}", yn(b.flip)));
    ui.separator();
    let [_, _, w, h] = b.rect;
    let (cw, ch) = (size.0 as i32, size.1 as i32);
    item(ui, !b.locked, "Llenar lienzo", format!("capa {scene} {canvas} {li} completa"));
    item(ui, !b.locked, "Centrar", format!("capa {scene} {canvas} {li} {} {} {w} {h}", (cw - w) / 2, (ch - h) / 2));
    item(ui, !b.locked && b.rotation != 0.0, "Quitar giro", format!("rotar {scene} {canvas} {li} 0"));
    item(ui, !b.locked && b.crop != [0; 4], "Quitar recorte", format!("recorte {scene} {canvas} {li} 0 0 0 0"));
    ui.separator();
    item(ui, li + 1 < count, "Traer al frente", format!("capa-mover {scene} {canvas} {li} {}", count - 1));
    item(ui, li + 1 < count, "Subir", format!("capa-mover {scene} {canvas} {li} arriba"));
    item(ui, li > 0, "Bajar", format!("capa-mover {scene} {canvas} {li} abajo"));
    item(ui, li > 0, "Enviar al fondo", format!("capa-mover {scene} {canvas} {li} 0"));
    ui.separator();
    if ui.add(egui::Button::new(RichText::new("Quitar").color(nebula::PINK)).shortcut_text("Supr")).clicked() {
        cmds.push(format!("capa-quitar {scene} {canvas} {li}"));
        ui.close();
    }
    ask
}

const MENU_PROPS: u8 = 1;
const MENU_COPY: u8 = 2;

/// Similitud, suavizado y quitar reflejo de partida (los de OBS).
const KEY_DEFAULT: [f32; 3] = [0.40, 0.08, 0.10];

/// Bordes que mueve un tirador.
const L: u8 = 1;
const T: u8 = 2;
const R: u8 = 4;
const B: u8 = 8;
/// Los 8 tiradores: esquinas (arriba-izq., arriba-der., abajo-der., abajo-izq.) y lados (arriba, der., abajo, izq.).
const HANDLES: [u8; 8] = [L | T, R | T, R | B, L | B, T, R, B, L];

/// Dónde se ve un tirador de la capa girada `deg` grados alrededor de su centro.
fn handle_pos(r: egui::Rect, sides: u8, deg: f32) -> egui::Pos2 {
    let x = if sides & L != 0 { r.left() } else if sides & R != 0 { r.right() } else { r.center().x };
    let y = if sides & T != 0 { r.top() } else if sides & B != 0 { r.bottom() } else { r.center().y };
    r.center() + egui::emath::Rot2::from_angle(deg.to_radians()) * (egui::pos2(x, y) - r.center())
}

fn resize_cursor(sides: u8) -> egui::CursorIcon {
    match sides {
        s if s == L | T || s == R | B => egui::CursorIcon::ResizeNwSe,
        s if s == R | T || s == L | B => egui::CursorIcon::ResizeNeSw,
        L | R => egui::CursorIcon::ResizeHorizontal,
        _ => egui::CursorIcon::ResizeVertical,
    }
}

/// Como `dragged`, con la capa girada `deg` grados: el arrastre se mide en los ejes de la capa y el lado
/// opuesto queda quieto en pantalla.
fn dragged_rot(start: [i32; 4], sides: Option<u8>, d: egui::Vec2, keep_aspect: bool, deg: f32) -> [i32; 4] {
    if sides.is_none() || deg == 0.0 {
        return dragged(start, sides, d, keep_aspect);
    }
    let rot = egui::emath::Rot2::from_angle(deg.to_radians());
    let r = dragged(start, sides, rot.inverse() * d, keep_aspect);
    let center = |r: [i32; 4]| egui::vec2(r[0] as f32 + r[2] as f32 / 2.0, r[1] as f32 + r[3] as f32 / 2.0);
    let moved = center(start) - center(r);
    let off = moved - rot * moved;
    [(r[0] as f32 + off.x).round() as i32, (r[1] as f32 + off.y).round() as i32, r[2], r[3]]
}

fn dragged(start: [i32; 4], sides: Option<u8>, d: egui::Vec2, keep_aspect: bool) -> [i32; 4] {
    let [x, y, w, h] = start.map(|v| v as f32);
    let Some(sd) = sides else { return [(x + d.x).round() as i32, (y + d.y).round() as i32, start[2], start[3]] };
    let (mut l, mut t, mut r, mut b) = (x, y, x + w, y + h);
    if sd & L != 0 { l += d.x }
    if sd & R != 0 { r += d.x }
    if sd & T != 0 { t += d.y }
    if sd & B != 0 { b += d.y }
    let min = 8.0;
    let (mut nw, mut nh) = ((r - l).max(min), (b - t).max(min));
    if keep_aspect {
        let (horiz, vert) = (sd & (L | R) != 0, sd & (T | B) != 0);
        let k = if horiz && vert { (nw / w).max(nh / h) } else if horiz { nw / w } else { nh / h };
        (nw, nh) = ((w * k).max(min), (h * k).max(min));
    }
    // el borde opuesto queda en su sitio
    let nx = if sd & L != 0 { x + w - nw } else { x };
    let ny = if sd & T != 0 { y + h - nh } else { y };
    [nx.round() as i32, ny.round() as i32, nw.round() as i32, nh.round() as i32]
}

/// Guías magnéticas: pega los bordes y el centro (al mover) o el borde que se estira (desde una esquina) a la
/// línea más cercana de `xs`/`ys` si está a `thr` px o menos. Devuelve también las líneas usadas, para dibujarlas.
fn snap(r: [i32; 4], sides: Option<u8>, xs: &[f32], ys: &[f32], thr: f32) -> ([i32; 4], Option<f32>, Option<f32>) {
    let best = |cands: &[f32], lines: &[f32]| {
        cands.iter().flat_map(|c| lines.iter().map(move |l| (l - c, *l))).filter(|(d, _)| d.abs() <= thr).min_by(|a, b| a.0.abs().total_cmp(&b.0.abs()))
    };
    let [mut x, mut y, mut w, mut h] = r.map(|v| v as f32);
    let (mut gx, mut gy) = (None, None);
    match sides {
        None => {
            if let Some((d, l)) = best(&[x, x + w / 2.0, x + w], xs) {
                (x, gx) = (x + d, Some(l));
            }
            if let Some((d, l)) = best(&[y, y + h / 2.0, y + h], ys) {
                (y, gy) = (y + d, Some(l));
            }
        }
        Some(sd) => {
            let (left, top) = (sd & L != 0, sd & T != 0);
            if sd & (L | R) != 0
                && let Some((d, l)) = best(&[if left { x } else { x + w }], xs)
            {
                if left { (x, w) = (x + d, w - d) } else { w += d }
                gx = Some(l);
            }
            if sd & (T | B) != 0
                && let Some((d, l)) = best(&[if top { y } else { y + h }], ys)
            {
                if top { (y, h) = (y + d, h - d) } else { h += d }
                gy = Some(l);
            }
        }
    }
    ([x.round() as i32, y.round() as i32, w.max(8.0).round() as i32, h.max(8.0).round() as i32], gx, gy)
}

/// Esquinas de `r` giradas `deg` grados alrededor de su centro (para dibujar el contorno de una capa rotada).
fn rotated(r: egui::Rect, deg: f32) -> [egui::Pos2; 4] {
    let (c, rot) = (r.center(), egui::emath::Rot2::from_angle(deg.to_radians()));
    [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()].map(|p| c + rot * (p - c))
}

impl Edit {
    #[allow(clippy::too_many_arguments)]
    fn canvas_ui(&mut self, ui: &egui::Ui, resp: &egui::Response, area: egui::Rect, lane: usize, (scene, canvas): (&str, &str), size: (u32, u32), boxes: &[LayerBox], cmds: &mut Vec<String>) {
        let k = area.height() / size.1 as f32;
        let to_screen = |r: [i32; 4]| egui::Rect::from_min_size(area.min + egui::vec2(r[0] as f32, r[1] as f32) * k, egui::vec2(r[2] as f32, r[3] as f32) * k);
        if self.pending.as_ref().is_some_and(|p| p.4.elapsed() > Duration::from_millis(600)) {
            self.pending = None;
        }
        if let Some((l, li)) = self.sel
            && l == lane
            && li >= boxes.len()
            && self.props_wait.is_none_or(|t| t.elapsed() > Duration::from_secs(2))
        {
            self.sel = None; // la escena cambió y ya no existe esa capa (o la recién añadida no llegó)
        }
        let (shift, ctrl) = ui.input(|i| (i.modifiers.shift, i.modifiers.ctrl));
        // líneas a las que se pega: bordes y centro del lienzo y de las demás capas (Ctrl las desactiva)
        let moving = self.drag.as_ref().filter(|d| d.lane == lane).map(|d| d.layer);
        let (mut xs, mut ys) = (vec![0.0, size.0 as f32 / 2.0, size.0 as f32], vec![0.0, size.1 as f32 / 2.0, size.1 as f32]);
        for (_, b) in boxes.iter().enumerate().filter(|(li, _)| Some(*li) != moving) {
            let [x, y, w, h] = b.rect.map(|v| v as f32);
            xs.extend([x, x + w / 2.0, x + w]);
            ys.extend([y, y + h / 2.0, y + h]);
        }
        let snapping = !ctrl;
        let live = |me: &Self, li: usize| -> ([i32; 4], f32, Option<f32>, Option<f32>) {
            match (&me.drag, &me.pending) {
                (Some(d), _) if d.lane == lane && d.layer == li => match d.mode {
                    Mode::Rotate => (d.start, d.rot, None, None),
                    Mode::Move | Mode::Resize(_) => {
                        let corner = if let Mode::Resize(c) = d.mode { Some(c) } else { None };
                        // como en OBS: desde una esquina mantiene la proporción (Shift la estira libre); desde un lado, estira
                        let keep = corner.is_some_and(|c| c & (L | R) != 0 && c & (T | B) != 0) && !shift;
                        let r = dragged_rot(d.start, corner, d.acc, keep, d.rot);
                        if snapping && !keep && d.rot == 0.0 {
                            let (r, gx, gy) = snap(r, corner, &xs, &ys, SNAP_PX / k);
                            (r, boxes[li].rotation, gx, gy)
                        } else {
                            (r, boxes[li].rotation, None, None)
                        }
                    }
                },
                (_, Some(p)) if p.0 == lane && p.1 == li => (p.2, p.3, None, None),
                _ => (boxes[li].rect, boxes[li].rotation, None, None),
            }
        };
        let shown = |me: &Self, li: usize| live(me, li).0;
        let top_at = |me: &Self, p: egui::Pos2| (0..boxes.len()).rev().find(|&li| !boxes[li].hidden && to_screen(shown(me, li)).contains(p));
        // encima de la capa o, si no cabe en la vista previa, debajo
        let rot_handle = |r: egui::Rect, deg: f32| {
            let up = if r.top() - ROT_HANDLE - HANDLE < area.top() { -1.0 } else { 1.0 };
            r.center() + egui::emath::Rot2::from_angle(deg.to_radians()) * egui::vec2(0.0, -up * (r.height() / 2.0 + ROT_HANDLE))
        };
        let sel_here = self.sel.filter(|(l, _)| *l == lane).map(|(_, li)| li).filter(|&li| li < boxes.len());

        // el arrastre empieza tras unos px de movimiento: se mira dónde se pulsó, no dónde está ya el ratón
        if resp.drag_started()
            && let Some(p) = ui.input(|i| i.pointer.press_origin())
        {
            // primero los tiradores de la seleccionada; si no, la capa de más arriba bajo el ratón
            let handle = sel_here.filter(|li| !boxes[*li].locked).and_then(|li| {
                let (r, rot, ..) = live(self, li);
                let sr = to_screen(r);
                if rot_handle(sr, rot).distance(p) <= HANDLE * 1.5 {
                    return Some((li, Mode::Rotate));
                }
                HANDLES.iter().find(|&&h| handle_pos(sr, h, rot).distance(p) <= HANDLE * 1.5).map(|&h| (li, Mode::Resize(h)))
            });
            if let Some((li, mode)) = handle.or_else(|| top_at(self, p).map(|li| (li, Mode::Move))) {
                self.sel = Some((lane, li));
                if !boxes[li].locked {
                    let (start, rot, ..) = live(self, li);
                    self.drag = Some(Drag { lane, layer: li, mode, start, acc: egui::Vec2::ZERO, rot });
                }
            }
        } else if resp.clicked() {
            self.sel = resp.interact_pointer_pos().and_then(|p| top_at(self, p)).map(|li| (lane, li));
        }
        if let Some(d) = self.drag.as_mut().filter(|d| d.lane == lane)
            && resp.dragged()
        {
            d.acc += resp.drag_delta() / k;
            if d.mode == Mode::Rotate
                && let Some(p) = resp.interact_pointer_pos()
            {
                let v = p - to_screen(d.start).center();
                let mut deg = v.x.atan2(-v.y).to_degrees();
                // con el tirador debajo de la capa, apuntar hacia abajo es 0°
                if to_screen(d.start).top() - ROT_HANDLE - HANDLE < area.top() {
                    deg = (deg + 360.0) % 360.0 - 180.0;
                }
                if shift {
                    deg = (deg / 15.0).round() * 15.0;
                }
                d.rot = (deg * 10.0).round() / 10.0;
            }
        }
        if resp.drag_stopped()
            && let Some(d) = self.drag.as_ref().filter(|d| d.lane == lane)
        {
            let (r, rot, ..) = live(self, d.layer);
            if d.mode == Mode::Rotate {
                if rot != boxes[d.layer].rotation {
                    cmds.push(format!("rotar {scene} {canvas} {} {rot}", d.layer));
                }
            } else if r != d.start {
                cmds.push(format!("capa {scene} {canvas} {} {} {} {} {}", d.layer, r[0], r[1], r[2], r[3]));
            }
            self.pending = Some((lane, d.layer, r, rot, Instant::now()));
            self.drag = None;
        }
        // flechas: 1 px (10 con Shift) si no se está escribiendo en otro sitio
        if let Some(li) = sel_here
            && !boxes[li].locked
            && self.drag.is_none()
            && ui.ctx().memory(|m| m.focused().is_none())
        {
            let step = if shift { 10 } else { 1 };
            let (dx, dy) = ui.input(|i| {
                let key = |k| i.num_presses(k) as i32;
                ((key(egui::Key::ArrowRight) - key(egui::Key::ArrowLeft)) * step, (key(egui::Key::ArrowDown) - key(egui::Key::ArrowUp)) * step)
            });
            if dx != 0 || dy != 0 {
                let (mut r, rot, ..) = live(self, li);
                (r[0], r[1]) = (r[0] + dx, r[1] + dy);
                cmds.push(format!("capa {scene} {canvas} {li} {} {} {} {}", r[0], r[1], r[2], r[3]));
                self.pending = Some((lane, li, r, rot, Instant::now()));
            }
        }

        // cursor según lo que hay bajo el ratón: tirador, girar o mover
        if let Some(p) = resp.hover_pos().or(resp.interact_pointer_pos()) {
            let icon = match self.drag.as_ref().filter(|d| d.lane == lane).map(|d| d.mode) {
                Some(Mode::Resize(h)) => Some(resize_cursor(h)),
                Some(Mode::Rotate) => Some(egui::CursorIcon::Grabbing),
                Some(Mode::Move) => Some(egui::CursorIcon::Move),
                None => sel_here.filter(|li| !boxes[*li].locked).and_then(|li| {
                    let (r, rot, ..) = live(self, li);
                    let sr = to_screen(r);
                    if rot_handle(sr, rot).distance(p) <= HANDLE * 1.5 {
                        Some(egui::CursorIcon::Grab)
                    } else {
                        // girada, la flecha de la esquina ya no apunta bien: se usa la de mover en diagonal
                        HANDLES.iter().find(|&&h| handle_pos(sr, h, rot).distance(p) <= HANDLE * 1.5).map(|&h| if rot == 0.0 { resize_cursor(h) } else { egui::CursorIcon::Crosshair })
                    }
                }).or_else(|| top_at(self, p).filter(|li| !boxes[*li].locked).map(|_| egui::CursorIcon::Move)),
            };
            if let Some(icon) = icon {
                ui.ctx().set_cursor_icon(icon);
            }
        }
        // clic derecho: selecciona la capa de debajo y abre su menú
        if resp.secondary_clicked() {
            self.sel = resp.interact_pointer_pos().and_then(|p| top_at(self, p)).map(|li| (lane, li));
        }
        resp.context_menu(|ui| match self.sel.filter(|(l, _)| *l == lane).and_then(|(_, li)| boxes.get(li).map(|b| (li, b))) {
            Some((li, b)) => match layer_menu(ui, (scene, canvas), size, li, b, boxes.len(), cmds) {
                MENU_PROPS => self.props_open = true,
                MENU_COPY => self.clip = Some((scene.to_string(), canvas.to_string(), li)),
                _ => {}
            },
            None => {
                ui.label(RichText::new("Clic derecho sobre una fuente para ver sus opciones").color(nebula::muted()));
                ui.separator();
                ui.menu_button("Proyector a pantalla completa", |ui| {
                    for (m, name) in capture::list_monitors().into_iter().enumerate() {
                        if ui.button(name).clicked() {
                            self.projector = Some((lane, m));
                        }
                    }
                });
            }
        });

        let painter = ui.painter_at(area);
        if let Some(p) = resp.hover_pos()
            && self.drag.is_none()
            && let Some(li) = top_at(self, p)
        {
            let (r, rot, ..) = live(self, li);
            painter.add(egui::Shape::closed_line(rotated(to_screen(r), rot).to_vec(), egui::Stroke::new(1.0, Color32::from_white_alpha(120))));
        }
        if let Some(li) = sel_here {
            let (r, rot, gx, gy) = live(self, li);
            let guide = egui::Stroke::new(1.0, Color32::from_rgb(0, 200, 255));
            if let Some(x) = gx {
                let x = area.min.x + x * k;
                painter.line_segment([egui::pos2(x, area.min.y), egui::pos2(x, area.max.y)], guide);
            }
            if let Some(y) = gy {
                let y = area.min.y + y * k;
                painter.line_segment([egui::pos2(area.min.x, y), egui::pos2(area.max.x, y)], guide);
            }
            let sr = to_screen(r);
            let c = if boxes[li].locked { Color32::from_rgb(200, 80, 80) } else { Color32::from_rgb(255, 170, 0) };
            painter.add(egui::Shape::closed_line(rotated(sr, rot).to_vec(), egui::Stroke::new(2.0, c)));
            if !boxes[li].locked {
                for (i, h) in HANDLES.iter().enumerate() {
                    // esquinas cuadradas, lados más pequeños
                    let size = if i < 4 { HANDLE * 2.0 } else { HANDLE * 1.5 };
                    painter.rect_filled(egui::Rect::from_center_size(handle_pos(sr, *h, rot), egui::vec2(size, size)), 2.0, c);
                }
                let h = rot_handle(sr, rot);
                painter.line_segment([sr.center() + (h - sr.center()) * (sr.height() / 2.0 / (sr.height() / 2.0 + ROT_HANDLE)), h], egui::Stroke::new(1.0, c));
                painter.circle_filled(h, HANDLE, c);
            }
        }
    }

    /// Lo que se hace con una escena (menú ··· y clic derecho). `name` es el nombre escrito abajo.
    fn scene_menu(&mut self, ui: &mut egui::Ui, sc: &str, i: usize, s: &Shared, name: &str, cmds: &mut Vec<String>) {
        ui.set_min_width(200.0);
        ui.label(RichText::new("Nuevo nombre:").small().color(nebula::muted()));
        ui.add(egui::TextEdit::singleline(&mut self.name).hint_text("nombre").desired_width(190.0));
        let name = if self.name.trim().is_empty() { name.to_string() } else { self.name.trim().replace(char::is_whitespace, "-") };
        if ui.add_enabled(!name.is_empty(), egui::Button::new("Renombrar")).clicked() {
            cmds.push(format!("escena-renombrar {sc} {name}"));
            self.name.clear();
            ui.close();
        }
        if ui.add_enabled(!name.is_empty(), egui::Button::new("Duplicar con ese nombre")).clicked() {
            cmds.push(format!("escena-duplicar {sc} {name}"));
            self.name.clear();
            ui.close();
        }
        ui.separator();
        if ui.add_enabled(i > 0, egui::Button::new("Subir")).clicked() {
            cmds.push(format!("escena-mover {sc} arriba"));
        }
        if ui.add_enabled(i + 1 < s.scenes.len(), egui::Button::new("Bajar")).clicked() {
            cmds.push(format!("escena-mover {sc} abajo"));
        }
        ui.separator();
        if ui.add_enabled(s.scenes.len() > 1, egui::Button::new(RichText::new("Borrar escena").color(nebula::PINK))).on_hover_text("Deshacer la recupera").clicked() {
            cmds.push(format!("escena-borrar {sc}"));
            ui.close();
        }
    }

    /// Clave de emisión (SEG-01, SEG-02): se escribe oculta, se cifra con DPAPI aquí mismo y al motor solo le llega
    /// `destino-clave <id>`; nunca pasa por el log ni por blackorbit.json.
    fn key_ui(&mut self, ui: &mut egui::Ui, cmds: &mut Vec<String>) {
        let Some((id, server, key)) = self.key_form.as_mut() else { return };
        egui::Grid::new("clave").num_columns(2).show(ui, |ui| {
            ui.label("Servidor");
            let hint = platform_of(id).and_then(|p| PLATFORMS.iter().find(|x| x.1 == p)).map_or("rtmp://…".to_string(), |p| format!("cópialo de tu panel de {}", p.0));
            ui.add(egui::TextEdit::singleline(server).hint_text(hint).desired_width(220.0));
            ui.end_row();
            ui.label("Clave");
            ui.add(egui::TextEdit::singleline(key).password(true).hint_text("pega la clave").desired_width(220.0));
            ui.end_row();
        });
        // también vale pegar la URL entera en la clave, con el servidor vacío
        let url = if server.trim().is_empty() { key.trim().to_string() } else { format!("{}/{}", server.trim().trim_end_matches('/'), key.trim()) };
        let ok = (url.starts_with("rtmp://") || url.starts_with("rtmps://")) && !key.trim().is_empty() && !url.contains(char::is_whitespace) && url.rsplit_once('/').is_some_and(|(b, k)| !k.is_empty() && b.matches('/').count() >= 3);
        let id = id.clone();
        if ok && let Some(w) = crate::service_warning(&url) {
            ui.label(RichText::new(format!("Ojo: {w}")).small().color(nebula::PINK));
        }
        let (save, cancel) = ui.horizontal(|ui| (ui.add_enabled(ok, egui::Button::new("Guardar cifrada")).clicked(), ui.button("Cancelar").clicked())).inner;
        if save {
            match crate::secret::save(&id, &url) {
                Ok(()) => {
                    cmds.push(format!("destino-clave {id}"));
                    self.key_msg = format!("Clave de {id} guardada cifrada en secrets/{id}.bin; se usa la próxima vez que lo inicies.");
                    self.key_form = None;
                }
                Err(e) => self.key_msg = e,
            }
        }
        if cancel {
            self.key_form = None;
        }
        ui.label(RichText::new("Se cifra con tu usuario de Windows: solo tú, en este PC, puedes leerla. No se muestra ni se escribe en el log.").small().weak());
    }

    /// Panel Capa: valores exactos de la capa seleccionada (posición, tamaño, recorte, rotación, bloqueo).
    /// Nombre y contenido de la fuente (enlace, archivo, ventana, texto…), como las propiedades de OBS.
    fn source_ui(&mut self, ui: &mut egui::Ui, s: &Shared, b: &LayerBox, at: (usize, usize), (scene, canvas): (&str, &str), cmds: &mut Vec<String>) {
        use msa_core::Visual;
        let target = format!("{scene} {canvas} {}", at.1);
        let typing = ui.ctx().memory(|m| m.focused().is_some());
        let base = (b.label.clone(), b.source.clone());
        if self.src_form.as_ref().is_none_or(|f| f.at != at || (f.base != base && !typing)) {
            let (value, web_size, color) = match &b.source {
                Visual::Web { url, width, height } => (url.clone(), [*width, *height], Color32::TRANSPARENT),
                Visual::Text { text, .. } => (text.clone(), [0; 2], Color32::TRANSPARENT),
                Visual::Color { color } => {
                    let c = msa_core::parse_color(color).unwrap_or([0.0, 0.0, 0.0, 1.0]).map(|v| (v * 255.0).round() as u8);
                    (color.clone(), [0; 2], Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]))
                }
                _ => (String::new(), [0; 2], Color32::TRANSPARENT),
            };
            let show_url = self.src_form.as_ref().is_some_and(|f| f.at == at && f.show_url);
            self.src_form = Some(SrcForm { at, base, name: b.label.clone().unwrap_or_default(), value, web_size, show_url, color });
        }
        let f = self.src_form.as_mut().unwrap();
        // nombre: se guarda al salir del campo o con Intro
        let r = ui.add(egui::TextEdit::singleline(&mut f.name).hint_text(pretty(&b.name).1).font(egui::TextStyle::Heading).desired_width(f32::INFINITY));
        if r.lost_focus() && f.name.trim() != b.label.as_deref().unwrap_or("") {
            cmds.push(format!("capa-nombre {target} {}", f.name.trim()));
        }
        ui.label(RichText::new(format!("{} · escena {scene} · el nombre es solo para ti", capitalize(canvas))).small().color(nebula::muted()));
        ui.add_space(6.0);
        let file_row = |ui: &mut egui::Ui, path: &str, filter: &str, kind: &str, cmds: &mut Vec<String>| {
            let name = std::path::Path::new(path).file_name().map_or(path.to_string(), |f| f.to_string_lossy().into_owned());
            ui.label(RichText::new(name).color(nebula::text())).on_hover_text(path);
            ui.horizontal(|ui| {
                if ui.button("Cambiar archivo…").clicked()
                    && let Some(p) = pick_file(filter)
                {
                    cmds.push(format!("capa-cambiar {target} {kind} {p}"));
                }
                if ui.button("Recargar").on_hover_text("Vuelve a leer el archivo (si lo cambiaste en otro programa)").clicked() {
                    cmds.push(format!("recargar {target}"));
                }
            });
        };
        match &b.source {
            Visual::Web { .. } => {
                heading(ui, "Página web");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut f.value).password(!f.show_url).hint_text("https://…").desired_width(ui.available_width() - 70.0));
                    ui.checkbox(&mut f.show_url, "Ver").on_hover_text("Muestra el enlace entero: suele llevar tu token, no lo enseñes en directo");
                });
                ui.horizontal(|ui| {
                    ui.label("Tamaño");
                    ui.add(egui::DragValue::new(&mut f.web_size[0]).range(16..=7680).suffix(" px"));
                    ui.label("×");
                    ui.add(egui::DragValue::new(&mut f.web_size[1]).range(16..=7680).suffix(" px"));
                });
                let Visual::Web { url, width, height } = &b.source else { unreachable!() };
                let link = web_link(&f.value);
                let changed = link.as_deref().is_some_and(|l| l != url) || f.web_size != [*width, *height];
                ui.horizontal(|ui| {
                    if ui.add_enabled(changed && link.is_some(), primary("Aplicar", nebula::accent())).clicked()
                        && let Some(l) = &link
                    {
                        cmds.push(format!("capa-cambiar {target} web {}x{} {l}", f.web_size[0], f.web_size[1]));
                    }
                    if ui.button("Actualizar página").on_hover_text("La vuelve a cargar (como F5), p. ej. si el overlay se quedó congelado").clicked() {
                        cmds.push(format!("recargar {target}"));
                    }
                });
                if link.is_none() && !f.value.trim().is_empty() {
                    ui.label(RichText::new("Ese enlace no es válido").small().color(nebula::PINK));
                }
            }
            Visual::Image { path } => {
                heading(ui, "Imagen");
                file_row(ui, path, "Imágenes\0*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.webp\0Todos los archivos\0*.*\0\0", "imagen", cmds);
            }
            Visual::Media { path, .. } => {
                heading(ui, "Archivo");
                file_row(ui, path, "Vídeo y audio\0*.mp4;*.mov;*.mkv;*.webm;*.avi;*.wmv;*.mp3;*.wav;*.m4a;*.aac;*.flac;*.wma\0Todos los archivos\0*.*\0\0", "video", cmds);
            }
            Visual::Text { text, .. } => {
                heading(ui, "Texto");
                let r = ui.add(egui::TextEdit::singleline(&mut f.value).desired_width(f32::INFINITY));
                if r.lost_focus() && !f.value.trim().is_empty() && f.value.trim() != text {
                    cmds.push(format!("capa-cambiar {target} texto {}", f.value.trim()));
                }
            }
            Visual::Color { color } => {
                heading(ui, "Color");
                ui.horizontal(|ui| {
                    ui.color_edit_button_srgba(&mut f.color);
                    let [r, g, bl, a] = f.color.to_srgba_unmultiplied();
                    let hex = format!("#{r:02X}{g:02X}{bl:02X}{a:02X}");
                    let now = msa_core::parse_color(color).map(|c| c.map(|v| (v * 255.0).round() as u8)).ok();
                    if ui.add_enabled(now != Some([r, g, bl, a]), egui::Button::new("Aplicar")).clicked() {
                        cmds.push(format!("capa-cambiar {target} color {hex}"));
                    }
                });
            }
            Visual::Window { exe } => {
                heading(ui, "Ventana");
                let windows = self.lists().1;
                egui::ComboBox::from_id_salt("cambiar-ventana").selected_text(exe.as_str()).width(ui.available_width()).show_ui(ui, |ui| {
                    if windows.is_empty() {
                        ui.label(RichText::new("Buscando ventanas…").color(nebula::muted()));
                    }
                    for (w, title) in &windows {
                        if ui.selectable_label(w == exe, format!("{w}  ·  {}", title.chars().take(40).collect::<String>())).clicked() && w != exe {
                            cmds.push(format!("capa-cambiar {target} ventana {w}"));
                        }
                    }
                });
                ui.label(RichText::new("Si la ventana está cerrada, aparece sola al abrirla.").small().color(nebula::muted()));
            }
            Visual::Display { index } => {
                heading(ui, "Pantalla");
                let monitors = self.lists().0;
                egui::ComboBox::from_id_salt("cambiar-pantalla").selected_text(monitors.get(*index).cloned().unwrap_or(format!("Pantalla {}", index + 1))).width(ui.available_width()).show_ui(ui, |ui| {
                    for (i, m) in monitors.iter().enumerate() {
                        if ui.selectable_label(i == *index, m).clicked() && i != *index {
                            cmds.push(format!("capa-cambiar {target} pantalla {}", i + 1));
                        }
                    }
                });
            }
            Visual::Scene { scene: sub } => {
                heading(ui, "Escena que muestra");
                egui::ComboBox::from_id_salt("cambiar-escena").selected_text(capitalize(sub)).width(ui.available_width()).show_ui(ui, |ui| {
                    for n in s.scenes.iter().filter(|n| n.as_str() != scene) {
                        if ui.selectable_label(n == sub, capitalize(n)).clicked() && n != sub {
                            cmds.push(format!("capa-cambiar {target} escena {n}"));
                        }
                    }
                });
            }
            Visual::Game | Visual::Webcam { .. } => {}
        }
    }

    fn props_ui(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
        let Some((lane, li)) = self.sel else {
            ui.label(RichText::new("Selecciona una fuente en la lista o haz clic en ella en la vista previa.").color(nebula::muted()));
            return;
        };
        let (Some((_, boxes)), Some((canvas, ..))) = (s.canvases.get(lane), s.previews.get(lane)) else { return };
        let Some(b) = boxes.get(li) else { return };
        let scene = &s.edit_scene;
        self.source_ui(ui, s, b, (lane, li), (scene, canvas), cmds);
        if let Some((pos, dur, paused, repeat)) = b.media {
            ui.add_space(6.0);
            heading(ui, "Reproducción");
            let target = format!("{scene} {canvas} {li}");
            if dur < 0.0 {
                ui.label(RichText::new("Suena cuando su escena está en el aire.").small().color(nebula::muted()));
            } else {
                ui.horizontal(|ui| {
                    let (label, verb) = if paused { ("Seguir", "seguir") } else { ("Pausa", "pausa") };
                    if ui.add(egui::Button::new(label).min_size(egui::vec2(86.0, 26.0))).clicked() {
                        cmds.push(format!("video {target} {verb}"));
                    }
                    if ui.add(egui::Button::new("Reiniciar").min_size(egui::vec2(86.0, 26.0))).clicked() {
                        cmds.push(format!("video {target} reiniciar"));
                    }
                });
                if dur == 0.0 {
                    ui.label(RichText::new(format!("{} · la barra aparece al acabar la primera vuelta (el archivo no dice cuánto dura)", clock(pos))).small().color(nebula::muted()));
                }
                // mientras se arrastra manda la barra; al soltar se salta ahí
                let key = egui::Id::unique(("video-barra", lane, li));
                let mut at = ui.data(|d| d.get_temp::<f32>(key)).unwrap_or(pos.min(dur));
                if dur > 0.0 { ui.horizontal(|ui| {
                    ui.label(RichText::new(clock(at)).small().monospace());
                    ui.spacing_mut().slider_width = (ui.available_width() - 48.0).max(60.0);
                    let r = ui.add(egui::Slider::new(&mut at, 0.0..=dur).show_value(false));
                    ui.label(RichText::new(clock(dur)).small().monospace().color(nebula::muted()));
                    if r.dragged() {
                        ui.data_mut(|d| d.insert_temp(key, at));
                    } else {
                        ui.data_mut(|d| d.remove::<f32>(key));
                    }
                    if r.drag_stopped() || (r.changed() && !r.dragged()) {
                        cmds.push(format!("video {target} ir {at:.2}"));
                    }
                }); }
            }
            let mut rep = repeat;
            if ui.checkbox(&mut rep, "Repetir al acabar").changed() {
                cmds.push(format!("capa-repetir {target} {}", if rep { "si" } else { "no" }));
            }
        }
        // los valores propios mandan mientras se editan y un momento después (el motor tarda ~100 ms)
        // y nunca mientras se escribe en un campo: se perdería lo tecleado
        let typing = ui.ctx().memory(|m| m.focused().is_some());
        let fresh = self.props.as_ref().is_none_or(|p| (p.0, p.1) != (lane, li) || (!typing && p.5.elapsed() > Duration::from_millis(600)));
        if fresh {
            self.props = Some((lane, li, b.rect, b.crop, b.rotation, Instant::now() - Duration::from_secs(1), b.opacity * 100.0, b.color.unwrap_or([0.0, 1.0, 1.0, 1.0]).map(|v| v * 100.0), b.key.as_ref().map_or(KEY_DEFAULT, |k| k.1).map(|v| v * 100.0), b.frame.as_ref().map_or([0.0; 2], |f| [f.0, f.1])));
        }
        let p = self.props.as_mut().unwrap();
        let done = |r: &egui::Response, p5: &mut Instant| {
            if r.changed() || r.dragged() {
                *p5 = Instant::now();
            }
            r.drag_stopped() || r.lost_focus() || (r.changed() && !r.dragged() && !r.has_focus())
        };
        let (mut send_rect, mut send_crop, mut send_rot, mut send_op, mut send_color, mut send_key, mut send_frame) = (false, false, false, false, false, false, false);
        // pares en dos columnas, como en la maqueta: X Y / Ancho Alto
        let pair = |ui: &mut egui::Ui, id: &str, names: [(&str, usize); 4], f: &mut dyn FnMut(&mut egui::Ui, usize) -> bool| {
            let mut any = false;
            egui::Grid::new(id).num_columns(4).spacing([6.0, 6.0]).show(ui, |ui| {
                for (k, (name, i)) in names.into_iter().enumerate() {
                    ui.label(RichText::new(name).color(nebula::muted()));
                    any |= f(ui, i);
                    if k % 2 == 1 {
                        ui.end_row();
                    }
                }
            });
            any
        };
        heading(ui, "Posición y tamaño");
        send_rect |= pair(ui, "pos", [("X", 0), ("Y", 1), ("Ancho", 2), ("Alto", 3)], &mut |ui, i| {
            let r = ui.add(egui::DragValue::new(&mut p.2[i]).range(if i < 2 { -16384..=16384 } else { 1..=16384 }).suffix(" px"));
            done(&r, &mut p.5)
        });
        ui.horizontal(|ui| {
            let (cw, ch) = (s.canvases[lane].0 .0 as i32, s.canvases[lane].0 .1 as i32);
            if ui.button("Llenar lienzo").on_hover_text("Ocupa el lienzo entero (sin deformar)").clicked() {
                cmds.push(format!("capa {scene} {canvas} {li} completa"));
            }
            if ui.button("Centrar").clicked() {
                let r = b.rect;
                cmds.push(format!("capa {scene} {canvas} {li} {} {} {} {}", (cw - r[2]) / 2, (ch - r[3]) / 2, r[2], r[3]));
            }
        });
        ui.add_space(6.0);
        heading(ui, "Recorte");
        send_crop |= pair(ui, "rec", [("Izq.", 0), ("Der.", 2), ("Arriba", 1), ("Abajo", 3)], &mut |ui, i| {
            let r = ui.add(egui::DragValue::new(&mut p.3[i]).range(0..=16384).suffix(" px"));
            done(&r, &mut p.5)
        });
        ui.add_space(6.0);
        heading(ui, "Apariencia");
        egui::Grid::new("apariencia").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            ui.label(RichText::new("Rotación").color(nebula::muted()));
            let r = ui.add(egui::DragValue::new(&mut p.4).range(-360.0..=360.0).speed(0.5).suffix("°"));
            send_rot |= done(&r, &mut p.5);
            ui.end_row();
            ui.label(RichText::new("Opacidad").color(nebula::muted()));
            let r = ui.add(egui::Slider::new(&mut p.6, 0.0..=100.0).suffix(" %").fixed_decimals(0));
            send_op |= done(&r, &mut p.5);
            ui.end_row();
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            heading(ui, "Color");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(b.color.is_some(), egui::Button::new("Restablecer").small()).clicked() {
                    cmds.push(format!("color-capa {scene} {canvas} {li} no"));
                    p.7 = [0.0, 100.0, 100.0, 100.0];
                }
            });
        });
        egui::Grid::new("color").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            for (name, i, range) in [("Brillo", 0, -100.0..=100.0), ("Contraste", 1, 0.0..=200.0), ("Saturación", 2, 0.0..=200.0), ("Gamma", 3, 10.0..=300.0)] {
                ui.label(RichText::new(name).color(nebula::muted()));
                let r = ui.add(egui::Slider::new(&mut p.7[i], range).fixed_decimals(0));
                send_color |= done(&r, &mut p.5);
                ui.end_row();
            }
        });
        ui.add_space(6.0);
        heading(ui, "Pantalla verde");
        let key_cmd = |color: &str, v: [f32; 3]| format!("croma {scene} {canvas} {li} {color} {} {} {}", v[0].round(), v[1].round(), v[2].round());
        let mut on = b.key.is_some();
        ui.horizontal(|ui| {
            if ui.checkbox(&mut on, "Quitar un color de fondo").changed() {
                cmds.push(if on { key_cmd("#00FF00", KEY_DEFAULT.map(|v| v * 100.0)) } else { format!("croma {scene} {canvas} {li} no") });
            }
        });
        if let Some((color, _)) = &b.key {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Color").color(nebula::muted()));
                for (name, c) in [("Verde", "#00FF00"), ("Azul", "#0000FF")] {
                    if ui.selectable_label(color.eq_ignore_ascii_case(c), name).clicked() && !color.eq_ignore_ascii_case(c) {
                        cmds.push(key_cmd(c, p.8));
                    }
                }
                let mut c = msa_core::parse_color(color).map_or(Color32::GREEN, |c| Color32::from_rgb((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8));
                if ui.color_edit_button_srgba(&mut c).on_hover_text("Otro color").changed() {
                    let [r, g, bl, _] = c.to_srgba_unmultiplied();
                    cmds.push(key_cmd(&format!("#{r:02X}{g:02X}{bl:02X}"), p.8));
                }
            });
            egui::Grid::new("croma").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                for (name, i, tip) in [("Similitud", 0, "Cuánto se parece un color al de fondo para quitarlo"), ("Suavizado", 1, "Borde suave entre lo que se quita y lo que queda"), ("Quitar reflejo", 2, "Apaga el verde que rebota en ti")] {
                    ui.label(RichText::new(name).color(nebula::muted())).on_hover_text(tip);
                    let r = ui.add(egui::Slider::new(&mut p.8[i], 0.0..=100.0).fixed_decimals(0));
                    send_key |= done(&r, &mut p.5);
                    ui.end_row();
                }
            });
            if send_key && b.key.as_ref().is_some_and(|k| k.1.map(|v| (v * 100.0).round()) != p.8.map(f32::round)) {
                cmds.push(key_cmd(color, p.8));
            }
        }
        ui.add_space(6.0);
        heading(ui, "Bordes y marco");
        let frame_color = b.frame.as_ref().map_or("#7C6CF2", |f| f.2.as_str());
        let frame_cmd = |v: [f32; 2], color: &str| {
            if v.map(f32::round) == [0.0, 0.0] { format!("marco {scene} {canvas} {li} no") } else { format!("marco {scene} {canvas} {li} {} {} {color}", v[0].round(), v[1].round()) }
        };
        egui::Grid::new("marco").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            for (name, i, max) in [("Esquinas", 0, 200.0), ("Marco", 1, 40.0)] {
                ui.label(RichText::new(name).color(nebula::muted()));
                let r = ui.add(egui::Slider::new(&mut p.9[i], 0.0..=max).suffix(" px").fixed_decimals(0));
                send_frame |= done(&r, &mut p.5);
                ui.end_row();
            }
            ui.label(RichText::new("Color").color(nebula::muted()));
            let [r, g, bl, a] = msa_core::parse_color(frame_color).unwrap_or([1.0; 4]).map(|v| (v * 255.0).round() as u8);
            let mut c = Color32::from_rgba_unmultiplied(r, g, bl, a);
            if ui.color_edit_button_srgba(&mut c).changed() {
                let [r, g, bl, a] = c.to_srgba_unmultiplied();
                // sin marco aún: el color se guarda con un marco de 4 px para que se vea
                let v = if p.9[1] < 1.0 { [p.9[0], 4.0] } else { p.9 };
                p.9 = v;
                cmds.push(frame_cmd(v, &format!("#{r:02X}{g:02X}{bl:02X}{a:02X}")));
            }
            ui.end_row();
        });
        if send_frame && b.frame.as_ref().map_or([0.0; 2], |f| [f.0, f.1]).map(f32::round) != p.9.map(f32::round) {
            cmds.push(frame_cmd(p.9, frame_color));
        }
        if send_rect && p.2 != b.rect {
            cmds.push(format!("capa {scene} {canvas} {li} {} {} {} {}", p.2[0], p.2[1], p.2[2], p.2[3]));
        }
        if send_crop && p.3 != b.crop {
            cmds.push(format!("recorte {scene} {canvas} {li} {} {} {} {}", p.3[0], p.3[1], p.3[2], p.3[3]));
        }
        if send_rot && p.4 != b.rotation {
            cmds.push(format!("rotar {scene} {canvas} {li} {}", p.4));
        }
        if send_op && (p.6 / 100.0 - b.opacity).abs() > 0.001 {
            cmds.push(format!("opacidad {scene} {canvas} {li} {}", p.6.round()));
        }
        if send_color {
            let c = p.7.map(f32::round);
            // todo en su valor neutro: sin corrección (la capa se dibuja como si no la tuviera)
            if c == [0.0, 100.0, 100.0, 100.0] {
                if b.color.is_some() {
                    cmds.push(format!("color-capa {scene} {canvas} {li} no"));
                }
            } else if b.color.is_none_or(|old| old.map(|v| (v * 100.0).round()) != c) {
                cmds.push(format!("color-capa {scene} {canvas} {li} {} {} {} {}", c[0], c[1], c[2], c[3]));
            }
        }
        ui.horizontal_wrapped(|ui| {
            let (mut flip, mut hidden, mut locked) = (b.flip, b.hidden, b.locked);
            if ui.checkbox(&mut flip, "Espejo").on_hover_text("Volteo horizontal (lo normal en una webcam)").changed() {
                cmds.push(format!("espejo {scene} {canvas} {li} {}", if flip { "si" } else { "no" }));
            }
            if ui.checkbox(&mut hidden, "Oculta").changed() {
                cmds.push(format!("ocultar {scene} {canvas} {li} {}", if hidden { "si" } else { "no" }));
            }
            if ui.checkbox(&mut locked, "Bloqueada").on_hover_text("No se mueve con el ratón").changed() {
                cmds.push(format!("bloquear {scene} {canvas} {li} {}", if locked { "si" } else { "no" }));
            }
        });
        // `layer_name` llama «webcam» a toda capa de cámara
        if b.name == "webcam" {
            ui.add_space(6.0);
            heading(ui, "Cámara");
            match &s.camera {
                None => {
                    ui.label(RichText::new("Abriendo la cámara…").color(nebula::muted()));
                }
                Some((name, (w, h), fps, modes, cameras)) => {
                    let mode_cmd = |m: Option<(u32, u32, u32)>| m.map_or("auto".to_string(), |(w, h, f)| format!("{w}x{h}@{f}"));
                    let current = (*w, *h, fps.round() as u32);
                    egui::Grid::new("camara").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                        ui.label(RichText::new("Dispositivo").color(nebula::muted()));
                        egui::ComboBox::from_id_salt("cam-dev").selected_text(name.as_str()).width(190.0).show_ui(ui, |ui| {
                            for c in cameras {
                                // otra cámara: con su modo automático (los modos son de cada una)
                                if ui.selectable_label(c == name, c).clicked() && c != name {
                                    cmds.push(format!("capa-camara auto {c}"));
                                }
                            }
                        });
                        ui.end_row();
                        ui.label(RichText::new("Resolución").color(nebula::muted()));
                        egui::ComboBox::from_id_salt("cam-modo").selected_text(format!("{w}×{h} · {} FPS", current.2)).width(190.0).show_ui(ui, |ui| {
                            if ui.selectable_label(false, "Automática (~720p)").clicked() {
                                cmds.push(format!("capa-camara auto {name}"));
                            }
                            for &m in modes {
                                if ui.selectable_label(m == current, format!("{}×{} · {} FPS", m.0, m.1, m.2)).clicked() && m != current {
                                    cmds.push(format!("capa-camara {} {name}", mode_cmd(Some(m))));
                                }
                            }
                        });
                        ui.end_row();
                    });
                    ui.label(RichText::new("Hay una sola cámara abierta a la vez: el cambio vale para todas sus capas.").small().color(nebula::muted()));
                }
            }
        }
        if let Some((font, size, c, bold)) = &b.text {
            ui.add_space(6.0);
            heading(ui, "Texto");
            if self.tstyle.as_ref().is_none_or(|t| (t.0, t.1) != (lane, li)) {
                let col = Color32::from_rgba_unmultiplied((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8, (c[3] * 255.0) as u8);
                self.tstyle = Some((lane, li, font.clone(), *size, col, *bold));
            }
            let t = self.tstyle.as_mut().unwrap();
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut t.2).hint_text("fuente").desired_width(120.0));
                ui.add(egui::DragValue::new(&mut t.3).range(8.0..=400.0).suffix(" px"));
                ui.color_edit_button_srgba(&mut t.4);
                ui.checkbox(&mut t.5, "Negrita");
            });
            let changed = t.2.trim() != font || t.3 != *size || t.5 != *bold || t.4.to_srgba_unmultiplied().map(|v| v as f32 / 255.0).iter().zip(c).any(|(a, b)| (a - b).abs() > 0.003);
            if ui.add_enabled(changed && !t.2.trim().is_empty(), egui::Button::new("Aplicar estilo")).clicked() {
                let [r, g, bl, a] = t.4.to_srgba_unmultiplied();
                cmds.push(format!("capa-texto {scene} {canvas} {li} {} #{r:02X}{g:02X}{bl:02X}{a:02X} {} {}", t.3, if t.5 { "si" } else { "no" }, t.2.trim()));
                self.tstyle = None;
            }
        }
        ui.add_space(6.0);
        ui.label(RichText::new("Arrastra para mover; esquinas para escalar (Shift: proporción); círculo para girar (Shift: de 15 en 15°); flechas: 1 px (Shift: 10); Ctrl: sin guías.").small().weak());
    }
}

impl Viewer<'_> {
    /// Las vistas previas de los lienzos, una al lado de la otra, al mayor tamaño que quepa (o a tamaño real).
    fn preview(&mut self, ui: &mut egui::Ui) {
        let s = self.s;
        if s.preview_off {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Vista previa apagada: la emisión y las grabaciones siguen igual.").color(nebula::muted())));
            return;
        }
        if self.textures.is_empty() {
            ui.centered_and_justified(|ui| ui.label(RichText::new(s.status.first().map_or("Esperando la primera imagen…", |l| l.as_str())).color(nebula::muted())));
            return;
        }
        let avail = ui.available_size();
        let focus = self.edit.focus;
        let shown = move |i: usize| focus.is_none_or(|f| f == i);
        // modo estudio: se edita la escena en preparación; el programa (lo que está al aire) se ve a la derecha
        let studio = self.edit.studio && self.studio_textures.len() == self.textures.len();
        let editable = if studio { self.studio_textures } else { self.textures };
        let mut aspects: Vec<f32> = editable.iter().enumerate().filter(|(i, _)| shown(*i)).map(|(_, (t, _))| t.aspect_ratio()).collect();
        if studio {
            aspects.extend(aspects.clone());
        }
        let gap = 16.0;
        // cada vista lleva su hueco más el espacio que egui deja entre elementos; en estudio, también la flecha
        let per = gap + ui.spacing().item_spacing.x * 2.0;
        let extra = if studio { 32.0 + per } else { 0.0 } + 8.0;
        let h = (avail.x - per * aspects.len() as f32 - extra) / aspects.iter().sum::<f32>();
        let h = h.min(avail.y - 28.0).max(50.0);
        let ppp = ui.ctx().pixels_per_point();
        let one = self.edit.one_to_one;
        let sizes: Vec<egui::Vec2> = s
            .canvases
            .iter()
            .zip(editable.iter())
            .map(|((c, _), (t, _))| if one { egui::vec2(c.0 as f32, c.1 as f32) / ppp } else { egui::vec2(h * t.aspect_ratio(), h) })
            .collect();
        // el motor dibuja cada vista previa a los píxeles reales que ocupa; las ocultas, pequeñas
        self.edit.want = sizes.iter().enumerate().map(|(i, v)| if shown(i) { (v.x.max(v.y) * ppp).round() as u32 } else { 128 }).collect();
        // arrastrar archivos desde el Explorador: se resaltan los lienzos y al soltar se añade la capa
        let dragging = ui.input(|i| !i.raw.hovered_files.is_empty());
        let mut areas: Vec<(usize, egui::Rect)> = Vec::new();
        egui::ScrollArea::both().auto_shrink([false; 2]).show(ui, |ui| {
            let used: f32 = sizes.iter().enumerate().filter(|(i, _)| shown(*i)).map(|(_, v)| v.x + per).sum::<f32>() * if studio { 2.0 } else { 1.0 } + extra;
            let used_h = sizes.iter().enumerate().filter(|(i, _)| shown(*i)).map(|(_, v)| v.y).fold(0.0, f32::max) + 22.0;
            ui.add_space(((avail.y - used_h) / 2.0).max(0.0));
            ui.horizontal_top(|ui| {
                ui.add_space(((avail.x - used) / 2.0).max(0.0));
                for (i, ((t, _), (label, ..))) in editable.iter().zip(&s.previews).enumerate() {
                    if !shown(i) {
                        continue;
                    }
                    ui.vertical(|ui| {
                        let sel = self.edit.sel.filter(|(l, _)| *l == i).and_then(|(_, li)| s.canvases.get(i)?.1.get(li));
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                            ui.painter().circle_filled(r.center(), 3.5, if sel.is_some() { nebula::accent() } else { nebula::muted() });
                            ui.label(RichText::new(if studio { format!("Vista previa · {} · {}", capitalize(&s.edit_scene), capitalize(label)) } else { capitalize(label) }).strong());
                            if let Some(b) = sel {
                                ui.label(RichText::new(format!("{} · {}, {} · {}×{}{}", shown_name(b), b.rect[0], b.rect[1], b.rect[2], b.rect[3], if b.locked { " · bloqueada" } else { "" })).small().color(nebula::muted()));
                            }
                        });
                        let size = sizes.get(i).copied().unwrap_or(egui::vec2(h * t.aspect_ratio(), h));
                        let (area, resp) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
                        ui.painter().image(t.id(), area, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                        areas.push((i, area));
                        if !dragging && s.canvases.get(i).is_some_and(|c| c.1.is_empty()) {
                            ui.painter().text(area.center() - egui::vec2(0.0, 10.0), egui::Align2::CENTER_CENTER, "Escena vacía", egui::FontId::proportional(18.0), nebula::text().gamma_multiply(0.8));
                            // en el lienzo vertical (estrecho) el texto parte en varias líneas
                            let mut job = egui::text::LayoutJob::simple("Añade fuentes abajo o arrastra aquí imágenes y vídeos".into(), egui::FontId::proportional(13.0), nebula::muted(), area.width() - 24.0);
                            job.halign = egui::Align::Center;
                            let g = ui.painter().layout_job(job);
                            ui.painter().galley(area.center() + egui::vec2(0.0, 4.0), g, nebula::muted());
                        }
                        if dragging {
                            ui.painter().rect_filled(area, 6.0, nebula::accent().gamma_multiply(0.18));
                            ui.painter().rect_stroke(area, 6.0, egui::Stroke::new(2.0, nebula::accent()), egui::StrokeKind::Inside);
                            ui.painter().text(area.center(), egui::Align2::CENTER_CENTER, "Suelta aquí", egui::FontId::proportional(16.0), nebula::text());
                        }
                        if let Some((size, boxes)) = s.canvases.get(i) {
                            let canvas = &s.previews[i].0;
                            self.edit.canvas_ui(ui, &resp, area, i, (&s.edit_scene, canvas), *size, boxes, self.cmds);
                            if self.edit.sel.is_some_and(|(l, _)| l == i) {
                                self.edit.src_lane = i;
                                if resp.double_clicked() {
                                    self.edit.props_open = true;
                                }
                            }
                        }
                    });
                    ui.add_space(gap);
                }
                if studio {
                    // separador con el botón que manda la preparada al aire
                    ui.vertical(|ui| {
                        ui.add_space(h / 2.0);
                        let r = ui.add(egui::Button::new("").min_size(egui::vec2(32.0, 32.0))).on_hover_text("Transición: poner la vista previa al aire");
                        // flecha dibujada: la fuente de la app no trae «→»
                        let (c, st) = (r.rect.center(), egui::Stroke::new(2.0, nebula::text()));
                        ui.painter().line_segment([c - egui::vec2(7.0, 0.0), c + egui::vec2(7.0, 0.0)], st);
                        ui.painter().line_segment([c + egui::vec2(7.0, 0.0), c + egui::vec2(2.0, -5.0)], st);
                        ui.painter().line_segment([c + egui::vec2(7.0, 0.0), c + egui::vec2(2.0, 5.0)], st);
                        if r.clicked() {
                            transition(self.s, self.edit, self.cmds);
                        }
                    });
                    ui.add_space(gap);
                    for (i, ((t, _), (label, ..))) in self.textures.iter().zip(&s.previews).enumerate() {
                        if !shown(i) {
                            continue;
                        }
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                                ui.painter().circle_filled(r.center(), 3.5, nebula::LIVE);
                                ui.label(RichText::new(format!("Programa · {} · {}", capitalize(&s.scene), capitalize(label))).strong());
                            });
                            let size = sizes.get(i).copied().unwrap_or(egui::vec2(h * t.aspect_ratio(), h));
                            let (area, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                            ui.painter().image(t.id(), area, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                            ui.painter().rect_stroke(area, 0.0, egui::Stroke::new(1.0, nebula::LIVE.gamma_multiply(0.6)), egui::StrokeKind::Outside);
                        });
                        ui.add_space(gap);
                    }
                }
            });
        });
        let dropped = ui.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect::<Vec<_>>());
        if !dropped.is_empty() && !areas.is_empty() {
            // el lienzo bajo el ratón; si Windows no da la posición al soltar, el primero que se ve
            let at = ui.input(|i| i.pointer.latest_pos());
            let lane = at.and_then(|p| areas.iter().find(|(_, r)| r.contains(p))).unwrap_or(&areas[0]).0;
            for path in dropped {
                match dropped_layer(&path) {
                    Some(arg) => {
                        self.cmds.push(format!("capa-nueva {} {} {arg}", s.edit_scene, s.previews[lane].0));
                        // como al añadir desde el menú: queda elegida con sus propiedades abiertas
                        self.edit.sel = Some((lane, s.canvases.get(lane).map_or(0, |c| c.1.len())));
                        self.edit.src_lane = lane;
                        self.edit.props_open = true;
                        self.edit.props_wait = Some(Instant::now());
                    }
                    None => log::warn!("no sé añadir {} a una escena: arrastra imágenes, vídeos o audios", path.file_name().map_or(String::new(), |f| f.to_string_lossy().into_owned())),
                }
            }
        }
    }

    /// Escenas: lista simple; «+» crea, los iconos duplican y borran la activa, clic derecho para el resto.
    fn scenes(&mut self, ui: &mut egui::Ui) {
        let (s, cmds) = (self.s, &mut *self.cmds);
        let e = &mut *self.edit;
        let active = s.edit_scene.clone();
        head(ui, "Escenas", |ui| {
            if icon_button(ui, Icon::Trash, nebula::muted(), "Borrar la escena activa (Deshacer la recupera)").clicked() && s.scenes.len() > 1 {
                cmds.push(format!("escena-borrar {active}"));
            }
            if icon_button(ui, Icon::Copy, nebula::muted(), "Duplicar la escena activa").clicked() {
                let name = (1..).map(|n| if n == 1 { format!("{active}-copia") } else { format!("{active}-copia{n}") }).find(|n| !s.scenes.contains(n)).unwrap();
                cmds.push(format!("escena-duplicar {active} {name}"));
            }
            let plus = icon_button(ui, Icon::Plus, nebula::muted(), "Nueva escena");
            egui::Popup::menu(&plus).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                ui.set_min_width(220.0);
                ui.label(RichText::new("Nombre de la escena").small().color(nebula::muted()));
                let r = ui.add(egui::TextEdit::singleline(&mut e.name).hint_text("charlando").desired_width(200.0));
                r.request_focus();
                let name = e.name.trim().replace(char::is_whitespace, "-");
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.add_enabled(!name.is_empty(), egui::Button::new("Crear")).clicked() || enter) && !name.is_empty() {
                    cmds.push(format!("escena-nueva {name}"));
                    e.name.clear();
                    ui.close();
                }
            });
        });
        egui::ScrollArea::vertical().id_salt("escenas").auto_shrink([false; 2]).show(ui, |ui| {
            let typed = e.name.trim().replace(char::is_whitespace, "-");
            for (i, sc) in s.scenes.iter().enumerate() {
                let on = *sc == active;
                let on_air = e.studio && *sc == s.scene;
                let resp = row(ui, 28.0, on, egui::Sense::click(), |ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.0, if on_air { nebula::LIVE } else if on { nebula::accent_text() } else { nebula::border() });
                    ui.label(RichText::new(capitalize(sc)).color(if on { Color32::WHITE } else { nebula::text() }));
                    if on_air {
                        ui.label(RichText::new("al aire").small().color(nebula::PINK));
                    }
                });
                if resp.double_clicked() && e.studio {
                    // doble clic en modo estudio: esa escena directa al aire
                    e.preview_scene = sc.clone();
                    transition(s, e, cmds);
                } else if resp.clicked() && !on {
                    if e.studio {
                        e.preview_scene = sc.clone();
                        e.sel = None;
                    } else {
                        cmds.push(format!("escena {sc}"));
                    }
                }
                resp.context_menu(|ui| e.scene_menu(ui, sc, i, s, &typed, cmds));
            }
        });
    }

    /// Fuentes de la escena activa en un lienzo: doble clic abre sus propiedades, «+» añade, arrastrar ordena.
    fn sources(&mut self, ui: &mut egui::Ui) {
        let (s, cmds) = (self.s, &mut *self.cmds);
        let e = &mut *self.edit;
        let scene = &s.edit_scene;
        e.src_lane = e.src_lane.min(s.canvases.len().saturating_sub(1));
        let lane = e.src_lane;
        let (Some((size, boxes)), Some((canvas, ..))) = (s.canvases.get(lane), s.previews.get(lane)) else {
            head(ui, "Fuentes", |_| {});
            return;
        };
        let sel = e.sel.filter(|(l, _)| *l == lane).map(|(_, li)| li).filter(|&li| li < boxes.len());
        head(ui, "Fuentes", |ui| {
            let off = nebula::border();
            if icon_button(ui, Icon::Trash, if sel.is_some() { nebula::muted() } else { off }, "Quitar la fuente (Supr)").clicked()
                && let Some(li) = sel
            {
                cmds.push(format!("capa-quitar {scene} {canvas} {li}"));
                e.sel = None;
            }
            if icon_button(ui, Icon::Gear, if sel.is_some() { nebula::muted() } else { off }, "Propiedades (doble clic en la fuente)").clicked() && sel.is_some() {
                e.props_open = true;
            }
            if icon_button(ui, Icon::Down, nebula::muted(), "Bajar").clicked()
                && let Some(li) = sel.filter(|li| *li > 0)
            {
                cmds.push(format!("capa-mover {scene} {canvas} {li} abajo"));
                e.sel = Some((lane, li - 1));
            }
            if icon_button(ui, Icon::Up, nebula::muted(), "Subir").clicked()
                && let Some(li) = sel.filter(|li| li + 1 < boxes.len())
            {
                cmds.push(format!("capa-mover {scene} {canvas} {li} arriba"));
                e.sel = Some((lane, li + 1));
            }
            let plus = icon_button(ui, Icon::Plus, nebula::muted(), "Añadir fuente");
            egui::Popup::menu(&plus).show(|ui| {
                ui.set_min_width(220.0);
                for k in SrcKind::ALL {
                    if ui.button(k.label()).clicked() {
                        e.add_kind = Some(k);
                        e.add_to = lane;
                        ui.close();
                    }
                }
            });
        });
        // un lienzo u otro: cada uno tiene sus fuentes
        if s.previews.len() > 1 {
            ui.horizontal(|ui| {
                for (i, (label, ..)) in s.previews.iter().enumerate() {
                    if ui.selectable_label(lane == i, RichText::new(capitalize(label)).small()).clicked() {
                        e.src_lane = i;
                    }
                }
            });
            ui.add_space(2.0);
        }
        egui::ScrollArea::vertical().id_salt("fuentes").auto_shrink([false; 2]).show(ui, |ui| {
            let mut rows = Vec::new();
            let mut released = false;
            for (li, b) in boxes.iter().enumerate().rev() {
                let (kind, name) = (pretty(&b.name).0, shown_name(b));
                let resp = row(ui, 26.0, sel == Some(li), egui::Sense::click_and_drag(), |ui| {
                    kind_icon(ui, kind, nebula::muted());
                    let t = RichText::new(&name).color(if b.hidden { nebula::muted() } else { nebula::text() });
                    ui.add(egui::Label::new(if b.hidden { t.strikethrough() } else { t }).truncate().selectable(false));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (color, tip) = if b.hidden { (nebula::muted(), "Mostrar") } else { (nebula::text(), "Ocultar") };
                        if icon_button(ui, Icon::Eye(!b.hidden), color, tip).clicked() {
                            cmds.push(format!("ocultar {scene} {canvas} {li} {}", if b.hidden { "no" } else { "si" }));
                        }
                        let (color, tip) = if b.locked { (nebula::accent_text(), "Desbloquear") } else { (nebula::muted(), "Bloquear: no se mueve con el ratón") };
                        if icon_button(ui, Icon::Lock(b.locked), color, tip).clicked() {
                            cmds.push(format!("bloquear {scene} {canvas} {li} {}", if b.locked { "no" } else { "si" }));
                        }
                    });
                });
                if resp.clicked() || resp.secondary_clicked() || resp.drag_started() {
                    e.sel = Some((lane, li));
                }
                if resp.double_clicked() {
                    e.props_open = true;
                }
                if resp.drag_started() {
                    e.row_drag = Some((lane, li));
                }
                released |= resp.drag_stopped();
                resp.context_menu(|ui| match layer_menu(ui, (scene, canvas), *size, li, b, boxes.len(), cmds) {
                    MENU_PROPS => e.props_open = true,
                    MENU_COPY => e.clip = Some((scene.clone(), canvas.clone(), li)),
                    _ => {}
                });
                rows.push((li, resp.rect));
            }
            // mientras se arrastra: la fila bajo el ratón se marca; al soltar, la capa pasa a ese puesto
            if let Some((l, from)) = e.row_drag
                && l == lane
            {
                let y = ui.ctx().pointer_latest_pos().map_or(f32::NAN, |p| p.y);
                let target = rows.iter().find(|(_, r)| r.y_range().contains(y)).map(|(li, r)| (*li, *r));
                if let Some((to, r)) = target
                    && to != from
                {
                    ui.painter().rect_stroke(r, 6.0, egui::Stroke::new(1.5, nebula::accent()), egui::StrokeKind::Inside);
                }
                if released || !ui.input(|i| i.pointer.any_down()) {
                    e.row_drag = None;
                    if let Some((to, _)) = target.filter(|(to, _)| *to != from) {
                        cmds.push(format!("capa-mover {scene} {canvas} {from} {to}"));
                        e.sel = Some((lane, to));
                    }
                }
            }
            if boxes.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(6.0);
                    ui.label(RichText::new("Añade tu primera fuente").color(nebula::text()));
                    ui.add_space(4.0);
                    for k in [SrcKind::Ventana, SrcKind::Pantalla, SrcKind::Camara] {
                        if ui.add(egui::Button::new(k.label()).min_size(egui::vec2(ui.available_width().min(220.0), 26.0))).clicked() {
                            e.add_kind = Some(k);
                            e.add_to = lane;
                        }
                    }
                    ui.label(RichText::new("o arrastra imágenes y vídeos a la vista previa; «+» tiene el resto").small().color(nebula::muted()));
                });
            }
        });
    }

    /// Mezclador: por fuente, nombre y volumen en dB, medidor en celdas con su pico, silencio y fader; el engranaje
    /// abre balance, mono, escucha y retraso.
    fn mixer(&mut self, ui: &mut egui::Ui) {
        let (s, cmds) = (self.s, &mut *self.cmds);
        let e = &mut *self.edit;
        head(ui, "Mezclador de audio", |_| {});
        let mut peak = |id: &str, level: f32| {
            let p = e.peaks.entry(id.to_string()).or_insert((0.0, Instant::now()));
            if level >= p.0 || p.1.elapsed() > Duration::from_millis(1500) {
                *p = (level, Instant::now());
            }
            p.0
        };
        let peaks: Vec<f32> = s.audio.iter().map(|a| peak(&a.id, if a.muted { 0.0 } else { a.level })).collect();
        let master_peak = peak("·máster", s.master);
        egui::ScrollArea::vertical().id_salt("mezclador").auto_shrink([false; 2]).show(ui, |ui| {
            for (a, pk) in s.audio.iter().zip(peaks) {
                let entry = self.vols.entry(a.id.clone()).or_insert((a.volume * 100.0, None));
                // el motor tarda ~100 ms en reflejar un cambio: mientras, se muestra el valor propio
                if entry.1.is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
                    entry.0 = a.volume * 100.0;
                }
                let db = if entry.0 <= 0.0 { "-∞ dB".to_string() } else { format!("{:+.1} dB", 20.0 * (entry.0 / 100.0).log10()) };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(capitalize(&a.id)).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let gear = icon_button(ui, Icon::Gear, nebula::muted(), "Balance, mono, escuchar y retraso");
                        egui::Popup::menu(&gear).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| audio_menu(ui, a, &mut e.aux, cmds));
                        ui.label(RichText::new(db).small().monospace().color(nebula::muted()));
                    });
                });
                ui.label(RichText::new(&a.name).small().color(nebula::muted()));
                hmeter(ui, if a.muted { 0.0 } else { a.level }, pk);
                ui.horizontal(|ui| {
                    let (color, tip) = if a.muted { (nebula::LIVE, "Activar") } else { (nebula::muted(), "Silenciar") };
                    if icon_button(ui, Icon::Speaker(a.muted), color, tip).clicked() {
                        cmds.push(format!("{} {}", if a.muted { "unmute" } else { "mute" }, a.id));
                    }
                    ui.spacing_mut().slider_width = (ui.available_width() - ui.spacing().item_spacing.x - 6.0).max(40.0);
                    let r = ui.add(Slider::new(&mut entry.0, 0.0..=200.0).show_value(false)).on_hover_text(format!("{:.0} %", entry.0));
                    if r.dragged() || r.changed() {
                        entry.1 = Some(Instant::now());
                    }
                    // un solo paso de deshacer por gesto: se manda al soltar
                    if r.drag_stopped() || (r.changed() && !r.dragged()) {
                        cmds.push(format!("vol {} {:.0}", a.id, entry.0));
                    }
                });
                ui.add_space(10.0);
            }
            ui.label(RichText::new("Salida (máster)").small().color(nebula::muted()));
            hmeter(ui, s.master, master_peak);
        });
    }

    /// Destinos de emisión: el interruptor decide si «Iniciar transmisión» lo incluye (en directo, lo arranca o lo
    /// para). Doble clic o el engranaje abren su clave, delay y perfil.
    fn destinations(&mut self, ui: &mut egui::Ui) {
        let (s, cmds) = (self.s, &mut *self.cmds);
        let e = &mut *self.edit;
        head(ui, "Destinos", |ui| {
            let plus = icon_button(ui, Icon::Plus, nebula::muted(), "Añadir destino");
            egui::Popup::menu(&plus).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                ui.set_min_width(230.0);
                ui.label(RichText::new("Emitir en").small().color(nebula::muted()));
                ui.horizontal(|ui| {
                    for (i, (label, ..)) in s.previews.iter().enumerate() {
                        ui.selectable_value(&mut e.new_dest_lane, i, capitalize(label));
                    }
                });
                ui.add_space(4.0);
                for (name, slug) in [("Twitch", "twitch"), ("YouTube", "youtube"), ("Kick", "kick"), ("TikTok", "tiktok"), ("Instagram", "instagram"), ("X", "x"), ("Otro servidor RTMP", "destino")] {
                    let r = row(ui, 30.0, false, egui::Sense::click(), |ui| {
                        badge_sized(ui, slug, 20.0, false);
                        ui.label(name);
                    });
                    if r.clicked() {
                        let lane = e.new_dest_lane;
                        e.dest_win = Some(new_dest(s, slug, lane, cmds));
                        ui.close();
                    }
                }
            });
        });
        let live = s.dests.iter().any(|d| d.3 && d.2);
        egui::ScrollArea::vertical().id_salt("destinos").auto_shrink([false; 2]).show(ui, |ui| {
            for (id, line, on, ..) in s.dests.iter().filter(|d| d.3) {
                let keyless = s.keyless.contains(id);
                let enabled = !e.off_dests.contains(id) && !keyless;
                let state = line.split_once(": ").map_or(line.as_str(), |(_, st)| st);
                let canvas = line.split_once('(').and_then(|(_, r)| r.split_whitespace().next()).unwrap_or("");
                let resp = row(ui, 40.0, e.dest_win.as_deref() == Some(id), egui::Sense::click(), |ui| {
                    badge_sized(ui, id, 24.0, !enabled);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            let canvases: Vec<&str> = s.previews.iter().map(|p| p.0.as_str()).collect();
                            ui.label(RichText::new(dest_title(id, &canvases)).strong().color(if enabled { nebula::text() } else { nebula::muted() }));
                            // solo se marca el lienzo que no es el principal, como «Vertical» (si cabe junto a los botones)
                            if !canvas.is_empty() && s.previews.first().is_some_and(|p| p.0 != canvas) && ui.available_width() > 120.0 {
                                tag(ui, &capitalize(canvas), enabled);
                            }
                        });
                        let (text, c) = if !s.config_dests.iter().any(|c| &c.0 == id) {
                            ("Quitado · desaparece al reabrir".to_string(), nebula::PINK)
                        } else if keyless && !*on {
                            ("Falta la clave de emisión".to_string(), nebula::YELLOW)
                        } else if s.too_fast.contains(id) && !*on {
                            (format!("A {} FPS: la plataforma no pasa de 60", s.fps.1), nebula::YELLOW)
                        } else if *on {
                            (state.to_string(), if state.contains("conectado") { nebula::GREEN } else { nebula::YELLOW })
                        } else if enabled {
                            ("Listo".to_string(), nebula::muted())
                        } else {
                            ("No se emitirá".to_string(), nebula::border().gamma_multiply(2.0))
                        };
                        ui.label(RichText::new(text).small().color(c)).on_hover_text(line.replace('→', "»"));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if keyless {
                            if ui.button("Poner clave").clicked() {
                                e.dest_win = Some(id.clone());
                            }
                        } else if s.too_fast.contains(id) && !*on {
                            // un servidor propio sin plataforma conocida: el de 60 FPS sin más cambios
                            let p = match crate::platform_profile(id) { "lienzo" => "twitch", p => p };
                            if ui.button("Arreglar").on_hover_text(format!("Poner el perfil «{p}» (60 FPS o menos)")).clicked() {
                                cmds.push(format!("destino-perfil {id} {p}"));
                            }
                        } else if toggle(ui, enabled, !just_toggled(ui, id)).on_hover_text("Incluir en «Iniciar transmisión»").clicked() {
                            if enabled {
                                e.off_dests.insert(id.clone());
                                if *on {
                                    cmds.push(format!("parar {id}"));
                                }
                            } else {
                                e.off_dests.remove(id);
                                if live && !*on {
                                    cmds.push(format!("iniciar {id}"));
                                }
                            }
                            mark_toggled(ui, id);
                        }
                        if icon_button(ui, Icon::Gear, nebula::muted(), "Clave, delay y perfil").clicked() {
                            e.dest_win = Some(id.clone());
                        }
                    });
                });
                if resp.double_clicked() {
                    e.dest_win = Some(id.clone());
                }
            }
            // añadidos o quitados desde que se abrió la app: los destinos se crean al arrancar
            let added: Vec<&(String, String)> = s.config_dests.iter().filter(|c| !s.dests.iter().any(|d| d.0 == c.0)).collect();
            let removed = s.dests.iter().filter(|d| d.3 && !s.config_dests.iter().any(|c| c.0 == d.0)).count();
            for (id, canvas) in &added {
                let resp = row(ui, 40.0, e.dest_win.as_deref() == Some(id.as_str()), egui::Sense::click(), |ui| {
                    badge_sized(ui, id, 24.0, true);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            let canvases: Vec<&str> = s.previews.iter().map(|p| p.0.as_str()).collect();
                            ui.label(RichText::new(dest_title(id, &canvases)).strong());
                            if s.previews.first().is_some_and(|p| &p.0 != canvas) && ui.available_width() > 120.0 {
                                tag(ui, &capitalize(canvas), true);
                            }
                        });
                        ui.label(RichText::new("Nuevo · empieza al reabrir la app").small().color(nebula::accent_text()));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icon_button(ui, Icon::Gear, nebula::muted(), "Clave y prueba").clicked() {
                            e.dest_win = Some(id.clone());
                        }
                    });
                });
                if resp.clicked() || resp.double_clicked() {
                    e.dest_win = Some(id.clone());
                }
            }
            if !added.is_empty() || removed > 0 {
                ui.add_space(4.0);
                if ui.add_enabled(!live, egui::Button::new("Reabrir ahora para aplicar")).on_disabled_hover_text("Detén antes la transmisión").clicked() {
                    match reopen() {
                        Ok(()) => ui.ctx().send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close),
                        Err(e) => log::warn!("no se pudo reabrir la app: {e}"),
                    }
                }
            }
            // las plataformas que aún no tienes, siempre a la vista, para conectarlas desde aquí
            let has = |slug: &str| s.dests.iter().filter(|d| d.3).any(|d| platform_of(&d.0) == Some(slug)) || s.config_dests.iter().any(|c| platform_of(&c.0) == Some(slug));
            for (name, slug) in PLATFORMS.iter().filter(|p| !has(p.1)) {
                let mut connect = false;
                let resp = row(ui, 40.0, false, egui::Sense::click(), |ui| {
                    badge_sized(ui, slug, 24.0, true);
                    ui.vertical(|ui| {
                        ui.label(RichText::new(*name).strong().color(nebula::muted()));
                        ui.label(RichText::new("Sin conectar").small().color(nebula::border().gamma_multiply(2.0)));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| connect = ui.add(egui::Button::new("Conectar")).clicked());
                });
                if connect || resp.clicked() {
                    // TikTok e Instagram emiten en vertical; las demás, en el lienzo principal
                    let lane = if matches!(*slug, "tiktok" | "instagram") { s.previews.len().min(2).saturating_sub(1) } else { 0 };
                    e.dest_win = Some(new_dest(s, slug, lane, cmds));
                }
            }
        });
    }

    /// Controles: emitir, grabar, transición y ajustes.
    fn controls(&mut self, ui: &mut egui::Ui) {
        let (s, cmds) = (self.s, &mut *self.cmds);
        let e = &mut *self.edit;
        head(ui, "Controles", |_| {});
        let w = ui.available_width();
        let streams: Vec<_> = s.dests.iter().filter(|d| d.3).collect();
        // sin clave no se puede emitir: «Iniciar transmisión» se los salta
        let armed: Vec<_> = streams.iter().filter(|d| !e.off_dests.contains(&d.0) && !s.keyless.contains(&d.0)).collect();
        let live = streams.iter().filter(|d| d.2).count();
        if live == 0 {
            let b = primary("Iniciar transmisión", nebula::accent()).min_size(egui::vec2(w, 36.0));
            if ui.vertical_centered(|ui| ui.add_enabled(!armed.is_empty() && !just_toggled(ui, "emision"), b)).inner.on_disabled_hover_text("Enciende algún destino").clicked() {
                cmds.extend(armed.iter().map(|d| format!("iniciar {}", d.0)));
                mark_toggled(ui, "emision");
            }
            ui.vertical_centered(|ui| ui.label(RichText::new(format!("Emitirás a {} destino{} a la vez", armed.len(), if armed.len() == 1 { "" } else { "s" })).small().color(nebula::muted())));
        } else {
            if ui.vertical_centered(|ui| ui.add_enabled(!just_toggled(ui, "emision"), primary("Detener transmisión", nebula::LIVE).min_size(egui::vec2(w, 36.0)))).inner.clicked() {
                cmds.extend(streams.iter().filter(|d| d.2).map(|d| format!("parar {}", d.0)));
                mark_toggled(ui, "emision");
            }
            ui.vertical_centered(|ui| ui.label(RichText::new(format!("En directo en {live} de {}", streams.len())).small().color(nebula::PINK)));
        }
        ui.add_space(4.0);
        // grabar: todo lo que no es una emisión (grabaciones y replay)
        let recs: Vec<_> = s.dests.iter().filter(|d| !d.3).collect();
        if !recs.is_empty() {
            let recording = recs.iter().any(|d| d.2);
            let text = if recording { "Detener grabación" } else { "Iniciar grabación" };
            let r = ui.vertical_centered(|ui| ui.add_enabled(!just_toggled(ui, "grabar"), egui::Button::new(text).min_size(egui::vec2(w, 30.0)))).inner;
            let tw = ui.painter().layout_no_wrap(text.to_string(), egui::TextStyle::Button.resolve(ui.style()), Color32::WHITE).size().x;
            let dot = r.rect.center() - egui::vec2(tw / 2.0 + 12.0, 0.0);
            if recording {
                ui.painter().rect_filled(egui::Rect::from_center_size(dot, egui::vec2(9.0, 9.0)), 1.5, nebula::LIVE);
            } else {
                ui.painter().circle_stroke(dot, 5.0, egui::Stroke::new(1.5, nebula::text()));
            }
            if r.on_hover_text(recs.iter().map(|d| d.0.as_str()).collect::<Vec<_>>().join(", ")).clicked() {
                cmds.extend(recs.iter().filter(|d| d.2 == recording).map(|d| format!("{} {}", if recording { "parar" } else { "iniciar" }, d.0)));
                mark_toggled(ui, "grabar");
            }
        }
        if s.replay && ui.vertical_centered(|ui| ui.add(egui::Button::new("Guardar replay").min_size(egui::vec2(w, 28.0)))).inner.clicked() {
            cmds.push("guardar".into());
        }
        ui.add_space(4.0);
        if e.studio {
            let b = egui::Button::new(RichText::new(format!("Transición a {}", capitalize(&s.edit_scene))).strong()).min_size(egui::vec2(w, 30.0));
            if ui.vertical_centered(|ui| ui.add_enabled(s.edit_scene != s.scene, b)).inner.on_disabled_hover_text("La vista previa ya es lo que está al aire").clicked() {
                transition(s, e, cmds);
            }
        }
        transition_combo(ui, s, w - 8.0, cmds);
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
            let r = ui.add(egui::Button::new("     Ajustes").min_size(egui::vec2(110.0, 28.0)));
            let c = r.rect.left_center() + egui::vec2(18.0, 0.0);
            let st = egui::Stroke::new(1.3, nebula::text());
            ui.painter().circle_stroke(c, 2.0, st);
            ui.painter().circle_stroke(c, 4.8, st);
            if r.clicked() {
                e.settings_open = true;
            }
            ui.label(RichText::new(format!("{} FPS · {} lienzo{}", s.fps.1, s.previews.len(), if s.previews.len() == 1 { "" } else { "s" })).small().color(nebula::muted()));
        });
    }
}

/// Opciones de una fuente de audio (engranaje del mezclador).
fn audio_menu(ui: &mut egui::Ui, a: &AudioRow, aux: &mut HashMap<String, (f32, u32, Instant)>, cmds: &mut Vec<String>) {
    ui.set_min_width(240.0);
    let v = aux.entry(a.id.clone()).or_insert((a.balance * 100.0, a.delay_ms, Instant::now() - Duration::from_secs(1)));
    if v.2.elapsed() > Duration::from_millis(600) {
        (v.0, v.1) = (a.balance * 100.0, a.delay_ms);
    }
    ui.label(RichText::new(capitalize(&a.id)).strong());
    egui::Grid::new(("audio", &a.id)).num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
        ui.label(RichText::new("Balance").color(nebula::muted()));
        let r = ui.add(Slider::new(&mut v.0, -100.0..=100.0).fixed_decimals(0)).on_hover_text("-100 solo izquierda · 100 solo derecha");
        if r.changed() || r.dragged() {
            v.2 = Instant::now();
        }
        if r.drag_stopped() || (r.changed() && !r.dragged()) {
            cmds.push(format!("balance {} {:.0}", a.id, v.0));
        }
        ui.end_row();
        ui.label(RichText::new("Retraso").color(nebula::muted()));
        let r = ui.add(egui::DragValue::new(&mut v.1).range(0..=2000).suffix(" ms")).on_hover_text("Para que el sonido vaya a la par con la imagen");
        if r.changed() || r.dragged() {
            v.2 = Instant::now();
        }
        if (r.drag_stopped() || r.lost_focus() || (r.changed() && !r.dragged() && !r.has_focus())) && v.1 != a.delay_ms {
            cmds.push(format!("retraso {} {}", a.id, v.1));
        }
        ui.end_row();
    });
    let mut mono = a.mono;
    if ui.checkbox(&mut mono, "Mono (un micro que suena por un solo lado)").changed() {
        cmds.push(format!("{} {}", if mono { "mono" } else { "estereo" }, a.id));
    }
    let mut mon = a.monitor;
    if ui.checkbox(&mut mon, "Escuchar por mis auriculares").changed() {
        cmds.push(format!("{} {}", if mon { "escuchar" } else { "noescuchar" }, a.id));
    }
    ui.add_space(6.0);
    heading(ui, "Filtros");
    for (name, label, help) in [
        ("ruido", "Supresión de ruido", "Quita ventilador, teclado y zumbidos (RNNoise); añade 10 ms"),
        ("puerta", "Puerta de ruido", "Silencia entre frases lo que no llega a -45 dB"),
        ("compresor", "Compresor", "Iguala el volumen: lo fuerte baja, lo flojo se oye mejor"),
        ("limitador", "Limitador", "Nunca pasa de -1 dB: un grito no satura"),
    ] {
        let mut on = a.filters.iter().any(|f| f.0 == name);
        if ui.checkbox(&mut on, label).on_hover_text(help).changed() {
            cmds.push(format!("filtro {} {name} {}", a.id, if on { "si" } else { "no" }));
        }
    }
    // la ganancia se aplica al soltar, para no rehacer la cadena con cada píxel
    let gain = a.filters.iter().find(|f| f.0 == "ganancia").map_or(0.0, |f| f.1);
    let key = format!("{}#ganancia", a.id);
    let g = aux.entry(key).or_insert((gain, 0, Instant::now() - Duration::from_secs(1)));
    if g.2.elapsed() > Duration::from_millis(600) {
        g.0 = gain;
    }
    ui.horizontal(|ui| {
        ui.label("Ganancia");
        let r = ui.add(Slider::new(&mut g.0, -20.0..=20.0).step_by(0.5).suffix(" dB"));
        if r.changed() || r.dragged() {
            g.2 = Instant::now();
        }
        if (r.drag_stopped() || (r.changed() && !r.dragged())) && g.0 != gain {
            cmds.push(if g.0 == 0.0 { format!("filtro {} ganancia no", a.id) } else { format!("filtro {} ganancia {}", a.id, g.0) });
        }
    });
}

/// Modo estudio: la escena preparada sale al aire y la que estaba pasa a la vista previa (como en OBS).
fn transition(s: &Shared, e: &mut Edit, cmds: &mut Vec<String>) {
    if s.edit_scene != s.scene {
        cmds.push(format!("escena {}", s.edit_scene));
        e.preview_scene = s.scene.clone();
        e.sel = None;
    }
}

/// Tipo y duración de la transición entre escenas.
fn transition_combo(ui: &mut egui::Ui, s: &Shared, width: f32, cmds: &mut Vec<String>) {
    let (t, kind) = (s.transition_ms, s.transition_kind.as_str());
    let label = if t == 0 { "Corte".to_string() } else { format!("{} · {t} ms", capitalize(kind)) };
    egui::ComboBox::from_id_salt("transicion").selected_text(label).width(width).show_ui(ui, |ui| {
        if ui.selectable_label(t == 0, "Corte").clicked() && t != 0 {
            cmds.push("transicion 0".into());
        }
        for k in msa_core::TransitionKind::ALL.map(|k| k.name()) {
            if ui.selectable_label(t > 0 && kind == k, capitalize(k)).clicked() {
                cmds.push(format!("transicion {k}"));
                if t == 0 {
                    cmds.push("transicion 300".into());
                }
            }
        }
        ui.separator();
        for ms in [150, 300, 500, 800, 1000] {
            if ui.add_enabled(t > 0, egui::Button::selectable(t == ms, format!("{ms} ms"))).clicked() && t != ms {
                cmds.push(format!("transicion {ms}"));
            }
        }
    })
    .response
    .on_hover_text("Transición al cambiar de escena");
}

/// Color del nombre en el chat: el que eligió la persona, aclarado si no se leería sobre fondo oscuro;
/// sin color, uno fijo sacado del nombre.
fn name_color(m: &ChatLine) -> Color32 {
    let [r, g, b] = m.color.unwrap_or_else(|| {
        const SET: [[u8; 3]; 6] = [[0xff, 0x7f, 0x50], [0x1e, 0x90, 0xff], [0x9a, 0xcd, 0x32], [0xda, 0xa5, 0x20], [0xff, 0x69, 0xb4], [0x5f, 0x9e, 0xa0]];
        SET[m.user.bytes().fold(0usize, |h, c| h.wrapping_mul(31).wrapping_add(c as usize)) % SET.len()]
    });
    let c = Color32::from_rgb(r, g, b);
    if (r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000 < 90 { c.lerp_to_gamma(Color32::WHITE, 0.5) } else { c }
}

/// «horizontal» → «Horizontal».
fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

/// Un enlace tal como se pega, listo para abrir: sin http(s):// se supone http:// (tosu y otros programas locales
/// dan «localhost:24050/…» o «127.0.0.1:24050/…»), y los espacios (nombres de carpeta de overlays) van como %20.
fn web_link(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let t = t.replace(' ', "%20");
    Some(if ["http://", "https://", "file:///"].iter().any(|p| t.to_ascii_lowercase().starts_with(p)) { t } else { format!("http://{t}") })
}

/// Secciones de la ventana de Ajustes.
const SETTINGS: [&str; 7] = ["General", "Vídeo", "Audio", "Estilo", "Atajos", "Automatizaciones", "Estado y log"];

/// Cuándo, en la ventana: texto y la palabra del comando.
const AUTO_WHEN: [(&str, &str); 6] = [
    ("Se abre un programa", "abre"),
    ("Se cierra un programa", "cierra"),
    ("Un programa pasa a primer plano", "activa"),
    ("Empieza el directo", "empieza-directo"),
    ("Termina el directo", "termina-directo"),
    ("Cada cierto tiempo", "cada"),
];
const AUTO_DO: [&str; 8] = ["Cambiar a la escena", "Silenciar", "Quitar el silencio", "Iniciar destino", "Detener destino", "Guardar replay", "Esperar", "Comando"];

/// Formulario de una automatización: nombre, cuándo (índice en AUTO_WHEN, programa, minutos) y acciones
/// (índice en AUTO_DO, valor, segundos).
#[derive(Default)]
struct AutoForm {
    name: String,
    when: usize,
    app: String,
    minutes: u32,
    actions: Vec<(usize, String, u32)>,
}

impl AutoForm {
    fn command(&self) -> Option<String> {
        let (_, word) = AUTO_WHEN[self.when];
        let when = match word {
            "abre" | "cierra" | "activa" if self.app.trim().is_empty() => return None,
            "abre" | "cierra" | "activa" => format!("{word} {}", self.app.trim()),
            "cada" => format!("cada {}", self.minutes.max(1)),
            w => w.to_string(),
        };
        let actions: Vec<String> = self
            .actions
            .iter()
            .map(|(k, v, secs)| match k {
                0 => format!("escena {v}"),
                1 => format!("mute {v}"),
                2 => format!("unmute {v}"),
                3 => format!("iniciar {v}"),
                4 => format!("parar {v}"),
                5 => "guardar".into(),
                6 => format!("esperar {}", secs.max(&1)),
                _ => v.trim().to_string(),
            })
            .collect();
        let name = self.name.trim().replace(char::is_whitespace, "-");
        (!name.is_empty() && !actions.is_empty() && actions.iter().all(|a| !a.is_empty() && !a.ends_with(' '))).then(|| format!("auto {name} cuando {when} haz {}", actions.join("; ")))
    }
}

/// «abre osu!.exe» → «Al abrir osu!.exe».
fn auto_when_label(t: &msa_core::Trigger) -> String {
    use msa_core::Trigger::*;
    match t {
        Opens { app } => format!("Al abrir {app}"),
        Closes { app } => format!("Al cerrar {app}"),
        Focused { app } => format!("Al pasar {app} a primer plano"),
        StreamStarts => "Al empezar el directo".into(),
        StreamEnds => "Al terminar el directo".into(),
        Every { minutes } => format!("Cada {minutes} min"),
    }
}

impl Viewer<'_> {
    /// Ventanas aparte: propiedades de una fuente, añadir fuente, un destino y Ajustes.
    fn windows(&mut self, ctx: &egui::Context) {
        let (s, cmds) = (self.s, &mut *self.cmds);
        let e = &mut *self.edit;
        // añadir y propiedades comparten ventana: al añadir pasa a las propiedades de lo nuevo sin cerrarse
        // (cerrar una ventana y abrir otra en el mismo fotograma cierra la app)
        if let Some(k) = e.add_kind {
            let (mut open, mut done) = (true, false);
            tool_window(ctx, "fuente", &format!("Añadir: {}", k.label()), [480.0, 460.0], &mut open, |ui| done |= e.add_ui(ui, k, s, cmds));
            if !open || done {
                e.add_kind = None;
            }
            if !open {
                e.props_open = false;
            }
        } else if e.props_open {
            let layer = e.sel.and_then(|(l, li)| s.canvases.get(l)?.1.get(li));
            let waiting = e.props_wait.is_some_and(|t| t.elapsed() < Duration::from_secs(2));
            if layer.is_some() || waiting {
                let title = layer.map_or("Propiedades".to_string(), |b| format!("Propiedades: {}", shown_name(b)));
                let mut open = true;
                tool_window(ctx, "fuente", &title, [400.0, 700.0], &mut open, |ui| match layer {
                    Some(_) => {
                        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| e.props_ui(ui, s, cmds));
                    }
                    None => {
                        ui.label(RichText::new("Cargando…").color(nebula::muted()));
                    }
                });
                e.props_open = open;
            } else {
                e.props_open = false;
            }
        }
        if let Some(id) = e.dest_win.clone() {
            let mut open = true;
            tool_window(ctx, "destino", &format!("Destino: {id}"), [460.0, 440.0], &mut open, |ui| e.dest_ui(ui, &id, s, cmds));
            if !open {
                e.dest_win = None;
                e.key_form = None;
            }
        }
        if !e.wizard_seen {
            // primera vez que se abre la app
            e.wizard_seen = true;
            e.open_wizard();
        }
        if e.wizard.is_some() {
            let mut open = true;
            tool_window(ctx, "asistente", "Asistente de configuración", [560.0, 600.0], &mut open, |ui| e.wizard_ui(ui, s, cmds));
            if !open {
                e.wizard = None;
            }
        }
        if e.chat_open {
            let mut open = true;
            tool_window(ctx, "chat", "Chat", [380.0, 620.0], &mut open, |ui| e.chat_ui(ui, s, cmds));
            e.chat_open = open;
        }
        if e.settings_open {
            let mut open = true;
            tool_window(ctx, "ajustes", "Ajustes", [860.0, 620.0], &mut open, |ui| e.settings_ui(ui, s, cmds));
            e.settings_open = open;
        }
    }
}

impl Edit {
    fn open_wizard(&mut self) {
        self.wizard = Some(Wizard { step: 0, content: crate::wizard::Content::Game, upload_mbps: 0.0, hw: crate::diag::hardware(), use_fps: true, use_profiles: true });
    }

    /// Asistente (AUT-01..15): el equipo, para qué se emite y la subida → recomendación que se aplica marcando.
    fn wizard_ui(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
        use crate::wizard::{Content, plan};
        let Some(w) = self.wizard.as_mut() else { return };
        const STEPS: [&str; 3] = ["Tu equipo", "¿Qué vas a emitir?", "Recomendación"];
        let mut close = false;
        egui::Panel::bottom("asistente-botones").frame(egui::Frame::new().inner_margin(egui::Margin { top: 10, ..Default::default() })).show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.add_enabled(w.step > 0, egui::Button::new("Atrás")).clicked() {
                    w.step -= 1;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if w.step + 1 < STEPS.len() {
                        if ui.add(primary("Siguiente", nebula::accent())).clicked() {
                            w.step += 1;
                        }
                    } else if ui.add(primary("Aplicar lo marcado", nebula::accent())).clicked() {
                        close = true;
                    }
                    if ui.button("Cerrar").clicked() {
                        w.step = usize::MAX;
                    }
                });
            });
        });
        if w.step == usize::MAX {
            self.wizard = None;
            return;
        }
        ui.label(RichText::new(format!("Paso {} de {}", w.step + 1, STEPS.len())).small().color(nebula::muted()));
        ui.label(RichText::new(STEPS[w.step]).size(18.0).strong());
        ui.add_space(10.0);
        let streams: Vec<String> = s.dests.iter().filter(|d| d.3).map(|d| d.0.clone()).collect();
        let recordings = s.dests.iter().filter(|d| !d.3).count();
        let kbps_of = |p: &str| crate::output_profile(p, 1080).and_then(|x| x.0).unwrap_or(0);
        let p = plan(&w.hw, w.content, (w.upload_mbps * 1000.0) as u32, &streams, recordings, kbps_of);
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| match w.step {
            0 => {
                let hw = &w.hw;
                egui::Grid::new("equipo").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                    ui.label(RichText::new("Procesador").color(nebula::muted()));
                    ui.label(format!("{} ({} hilos)", hw.cpu, hw.threads));
                    ui.end_row();
                    ui.label(RichText::new("Memoria").color(nebula::muted()));
                    ui.label(format!("{:.0} GB", hw.ram_gb));
                    ui.end_row();
                    for (name, vram, _) in &hw.gpus {
                        ui.label(RichText::new("Gráfica").color(nebula::muted()));
                        ui.label(format!("{name} · {vram:.0} GB de VRAM"));
                        ui.end_row();
                    }
                    ui.label(RichText::new("Codificador").color(nebula::muted()));
                    ui.label(match &hw.encoders {
                        Ok(v) if v.is_empty() => "ninguno por hardware".to_string(),
                        Ok(v) => v.join(", "),
                        Err(e) => format!("no se pudo leer: {e}"),
                    });
                    ui.end_row();
                    ui.label(RichText::new("Emisiones").color(nebula::muted()));
                    ui.label(format!("{} emisión{} y {recordings} grabación{}", streams.len(), if streams.len() == 1 { "" } else { "es" }, if recordings == 1 { "" } else { "es" }));
                    ui.end_row();
                });
                ui.add_space(8.0);
                ui.label(RichText::new("La app codifica con la gráfica (no con el procesador), así que al juego casi no le quita nada.").small().color(nebula::muted()));
            }
            1 => {
                for (c, name, help) in Content::ALL {
                    ui.radio_value(&mut w.content, c, name);
                    ui.label(RichText::new(help).small().color(nebula::muted()));
                    ui.add_space(4.0);
                }
                ui.add_space(10.0);
                heading(ui, "Velocidad de subida");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut w.upload_mbps).range(0.0..=1000.0).speed(0.5).suffix(" Mbps"));
                    ui.label(RichText::new(if w.upload_mbps == 0.0 { "no lo sé" } else { "" }).color(nebula::muted()));
                });
                ui.label(RichText::new("Mídela en speedtest.net (el número de «Subida»). Con ella el asistente comprueba que te llega para todas las emisiones.").small().color(nebula::muted()));
            }
            _ => {
                let changed_fps = p.fps != s.fps.0;
                ui.add_enabled_ui(changed_fps, |ui| {
                    ui.checkbox(&mut w.use_fps, format!("FPS de los lienzos: de {} a {}", s.fps.0, p.fps));
                });
                if !changed_fps {
                    ui.label(RichText::new(format!("Los FPS ({}) ya son los recomendados.", s.fps.0)).small().color(nebula::muted()));
                }
                ui.add_space(6.0);
                ui.checkbox(&mut w.use_profiles, "Calidad de cada emisión");
                for (id, profile, kbps) in &p.profiles {
                    let now = s.dests.iter().find(|d| &d.0 == id).map_or("—", |d| d.4.as_str());
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        badge(ui, id);
                        ui.label(format!("{id}: de {now} a {profile} ({:.1} Mbps)", *kbps as f64 / 1000.0));
                    });
                }
                if p.profiles.is_empty() {
                    ui.label(RichText::new("No hay emisiones: añade un destino y vuelve a abrir el asistente.").small().color(nebula::muted()));
                }
                ui.add_space(6.0);
                let upload = if w.upload_mbps > 0.0 { format!(" de tus {:.1} Mbps de subida", w.upload_mbps) } else { String::new() };
                ui.label(RichText::new(format!("En total {:.1} Mbps{upload}.", p.total_kbps as f64 / 1000.0)).color(nebula::muted()));
                if !p.warnings.is_empty() {
                    ui.add_space(10.0);
                    heading(ui, "A tener en cuenta");
                    for warn in &p.warnings {
                        ui.label(RichText::new(format!("• {warn}")).color(nebula::YELLOW));
                    }
                }
                ui.add_space(10.0);
                ui.label(RichText::new("Todo se puede cambiar después en Ajustes › Vídeo y en cada destino. Los FPS se aplican al reabrir la app.").small().color(nebula::muted()));
            }
        });
        if close {
            if w.use_fps && p.fps != s.fps.0 {
                cmds.push(format!("fps {}", p.fps));
            }
            if w.use_profiles {
                for (id, profile, _) in &p.profiles {
                    if s.dests.iter().any(|d| &d.0 == id && d.4 != *profile) {
                        cmds.push(format!("destino-perfil {id} {profile}"));
                    }
                }
            }
            self.wizard = None;
        }
    }

    /// Chat unificado (CHA-01..03, PAN-06): mensajes de todos los chats con su plataforma, filtro por plataforma
    /// y, abajo, los canales que se leen.
    fn chat_ui(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
        egui::Panel::bottom("chat-canales").frame(egui::Frame::new().inner_margin(egui::Margin { top: 10, ..Default::default() })).show(ui, |ui| {
            for (platform, channel) in &s.chat_channels {
                ui.horizontal(|ui| {
                    badge(ui, platform);
                    ui.label(RichText::new(channel).strong());
                    let st = s.chat_status.get(&format!("{platform}/{channel}")).map_or("esperando…", |v| v.as_str());
                    ui.label(RichText::new(st).small().color(if st == "conectado" { nebula::GREEN } else { nebula::muted() }));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icon_button(ui, Icon::Trash, nebula::muted(), "Dejar de leer este chat").clicked() {
                            cmds.push(format!("chat-quitar {platform} {channel}"));
                        }
                    });
                });
            }
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut self.chat_input).hint_text("Canal de Twitch (nombre o enlace)").desired_width(ui.available_width() - 80.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let name = self.chat_input.trim().to_string();
                if (ui.add_enabled(!name.is_empty(), egui::Button::new("Añadir")).clicked() || enter) && !name.is_empty() {
                    cmds.push(format!("chat twitch {name}"));
                    self.chat_input.clear();
                }
            });
            ui.label(RichText::new("Se lee sin iniciar sesión: no hace falta ninguna clave.").small().color(nebula::muted()));
        });
        // filtro por plataforma (CHA-03): solo aparece con más de una
        let mut platforms: Vec<&str> = s.chat_channels.iter().map(|c| c.0.as_str()).collect();
        platforms.dedup();
        if platforms.len() > 1 {
            ui.horizontal(|ui| {
                if ui.selectable_label(self.chat_filter.is_none(), "Todas").clicked() {
                    self.chat_filter = None;
                }
                for p in platforms {
                    if ui.selectable_label(self.chat_filter.as_deref() == Some(p), capitalize(p)).clicked() {
                        self.chat_filter = Some(p.to_string());
                    }
                }
            });
            ui.separator();
        }
        if s.chat_channels.is_empty() {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Añade abajo tu canal para ver aquí su chat.").color(nebula::muted())));
            return;
        }
        let several = s.chat_channels.len() > 1;
        egui::ScrollArea::vertical().id_salt("chat").auto_shrink([false; 2]).stick_to_bottom(true).show(ui, |ui| {
            let font = egui::TextStyle::Body.resolve(ui.style());
            for m in s.chat.iter().filter(|m| self.chat_filter.as_deref().is_none_or(|f| f == m.platform)) {
                let mut job = egui::text::LayoutJob::default();
                let fmt = |color: Color32| egui::TextFormat { font_id: font.clone(), color, ..Default::default() };
                let lg = platform_logo(ui.ctx(), m.platform);
                if lg.is_none() {
                    let (bc, bt) = brand(m.platform);
                    job.append(&format!("{} ", bt.to_uppercase()), 0.0, fmt(bc));
                }
                if several {
                    job.append(&format!("#{} ", m.channel), 0.0, fmt(nebula::muted()));
                }
                job.append(&m.user, 0.0, egui::TextFormat { italics: m.action, ..fmt(name_color(m)) });
                job.append(if m.action { " " } else { ": " }, 0.0, fmt(nebula::muted()));
                job.append(&m.text, 0.0, egui::TextFormat { italics: m.action, ..fmt(nebula::text()) });
                match lg {
                    Some(t) => {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.add(egui::Image::new(&t).fit_to_exact_size(egui::vec2(15.0, 15.0)));
                            ui.add(egui::Label::new(job).wrap());
                        });
                    }
                    None => {
                        ui.label(job);
                    }
                }
            }
        });
    }

    /// Pantallas y ventanas para elegir; se leen en otro hilo (recorrer las ventanas tarda y aquí se tiene el estado
    /// compartido con el motor) y se refrescan cada 2 s mientras se miran.
    fn lists(&self) -> (Vec<String>, Vec<(String, String)>) {
        let mut g = self.pickers.lock().unwrap();
        if g.2.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            g.2 = Some(Instant::now());
            let p = self.pickers.clone();
            std::thread::spawn(move || {
                let (m, w) = (capture::list_monitors(), capture::list_windows());
                let mut g = p.lock().unwrap();
                (g.0, g.1) = (m, w);
            });
        }
        (g.0.clone(), g.1.clone())
    }

    /// Ventana «Añadir»: lo propio de cada tipo y en qué lienzo. Devuelve true al añadir o cancelar.
    fn add_ui(&mut self, ui: &mut egui::Ui, k: SrcKind, s: &Shared, cmds: &mut Vec<String>) -> bool {
        if self.color == Color32::TRANSPARENT {
            self.color = Color32::from_rgb(20, 20, 30);
        }
        ui.label(RichText::new(k.label()).size(17.0).strong());
        ui.add_space(10.0);
        let arg = match k {
            SrcKind::Pantalla => {
                let monitors = self.lists().0;
                if monitors.is_empty() {
                    ui.label(RichText::new("Buscando pantallas…").color(nebula::muted()));
                }
                for (i, m) in monitors.iter().enumerate() {
                    ui.radio_value(&mut self.add_pick.0, i, m);
                }
                (!monitors.is_empty()).then(|| format!("pantalla {}", self.add_pick.0.min(monitors.len() - 1) + 1))
            }
            SrcKind::Ventana => {
                ui.label(RichText::new("Si el juego está cerrado, aparece solo al abrirlo.").small().color(nebula::muted()));
                ui.add_space(4.0);
                egui::Frame::new().fill(nebula::bg()).corner_radius(6).inner_margin(6).show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(230.0).auto_shrink([false, true]).show(ui, |ui| {
                        let windows = self.lists().1;
                        if windows.is_empty() {
                            ui.label(RichText::new("Buscando ventanas…").color(nebula::muted()));
                        }
                        for (exe, title) in windows {
                            let text = format!("{exe}  ·  {}", title.chars().take(48).collect::<String>());
                            if ui.selectable_label(self.add_pick.1 == exe, text).clicked() {
                                self.add_pick.1 = exe;
                            }
                        }
                    });
                });
                (!self.add_pick.1.is_empty()).then(|| format!("ventana {}", self.add_pick.1))
            }
            SrcKind::Camara => {
                ui.label("Se abre la misma cámara que en las demás escenas (hay una abierta a la vez).");
                ui.label(RichText::new("La cámara y su resolución se eligen después, en Propiedades.").small().color(nebula::muted()));
                Some("webcam".to_string())
            }
            SrcKind::Web => {
                ui.label("Enlace de la página (overlay de tosu, alertas, un chat, cualquier web…)");
                ui.add(egui::TextEdit::singleline(&mut self.web_url).password(true).hint_text("https://…").desired_width(f32::INFINITY));
                ui.label(RichText::new("Se escribe oculto y nunca se muestra entero: suele llevar tu token. La página ocupa el lienzo con fondo transparente.").small().color(nebula::muted()));
                web_link(&self.web_url).map(|url| format!("web {url}"))
            }
            SrcKind::Imagen => {
                ui.horizontal(|ui| {
                    if ui.button("Elegir archivo…").clicked()
                        && let Some(p) = pick_file("Imágenes\0*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.webp\0Todos los archivos\0*.*\0\0")
                    {
                        self.img_path = p;
                    }
                    let name = std::path::Path::new(&self.img_path).file_name().map_or(String::new(), |f| f.to_string_lossy().into_owned());
                    ui.label(RichText::new(if name.is_empty() { "Ningún archivo".into() } else { name }).color(nebula::muted()));
                });
                (!self.img_path.is_empty()).then(|| format!("imagen {}", self.img_path))
            }
            SrcKind::Video => {
                ui.horizontal(|ui| {
                    if ui.button("Elegir archivo…").clicked()
                        && let Some(p) = pick_file("Vídeo y audio\0*.mp4;*.mov;*.mkv;*.webm;*.avi;*.wmv;*.mp3;*.wav;*.m4a;*.aac;*.flac;*.wma\0Todos los archivos\0*.*\0\0")
                    {
                        self.img_path = p;
                    }
                    let name = std::path::Path::new(&self.img_path).file_name().map_or(String::new(), |f| f.to_string_lossy().into_owned());
                    ui.label(RichText::new(if name.is_empty() { "Ningún archivo".into() } else { name }).color(nebula::muted()));
                });
                ui.label(RichText::new("Empieza desde el principio al entrar en su escena y se repite. Suena por «multimedia» en el mezclador.").small().color(nebula::muted()));
                (!self.img_path.is_empty()).then(|| format!("video {}", self.img_path))
            }
            SrcKind::Escena => {
                let others: Vec<&String> = s.scenes.iter().filter(|n| **n != s.edit_scene).collect();
                if others.is_empty() {
                    ui.label(RichText::new("Crea antes otra escena con lo que quieras reutilizar (por ejemplo cámara + marco + nombre).").color(nebula::muted()));
                    None
                } else {
                    if !others.contains(&&self.scene_pick) {
                        self.scene_pick = others[0].clone();
                    }
                    egui::ComboBox::from_id_salt("escena-anidada").selected_text(capitalize(&self.scene_pick)).width(220.0).show_ui(ui, |ui| {
                        for n in &others {
                            ui.selectable_value(&mut self.scene_pick, (*n).clone(), capitalize(n));
                        }
                    });
                    ui.label(RichText::new("Se ve la escena entera, con sus cambios al momento: arma una vez tu cámara con marco y nombre y úsala en todas.").small().color(nebula::muted()));
                    Some(format!("escena {}", self.scene_pick))
                }
            }
            SrcKind::Texto => {
                ui.add(egui::TextEdit::singleline(&mut self.text).hint_text("Vuelvo enseguida").desired_width(f32::INFINITY));
                ui.label(RichText::new("La fuente, el tamaño y el color se cambian después en Propiedades.").small().color(nebula::muted()));
                (!self.text.trim().is_empty()).then(|| format!("texto {}", self.text.trim()))
            }
            SrcKind::Color => {
                ui.horizontal(|ui| {
                    ui.label("Color");
                    ui.color_edit_button_srgba(&mut self.color);
                });
                let [r, g, b, a] = self.color.to_srgba_unmultiplied();
                Some(format!("color #{r:02X}{g:02X}{b:02X}{a:02X}"))
            }
        };
        ui.add_space(12.0);
        if s.previews.len() > 1 {
            ui.horizontal(|ui| {
                ui.label("Añadir en");
                let name = |i: usize| if i == usize::MAX { "Todos los lienzos".to_string() } else { s.previews.get(i).map_or(String::new(), |p| capitalize(&p.0)) };
                egui::ComboBox::from_id_salt("anadir-en").selected_text(name(self.add_to)).show_ui(ui, |ui| {
                    for i in (0..s.previews.len()).chain([usize::MAX]) {
                        ui.selectable_value(&mut self.add_to, i, name(i));
                    }
                });
            });
        }
        let mut done = false;
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Max), |ui| {
            ui.horizontal(|ui| {
                if ui.add_enabled(arg.is_some(), primary("Añadir", nebula::accent()).min_size(egui::vec2(100.0, 30.0))).clicked()
                    && let Some(arg) = &arg
                {
                    let lanes: Vec<usize> = if self.add_to == usize::MAX { (0..s.previews.len()).collect() } else { vec![self.add_to.min(s.previews.len().saturating_sub(1))] };
                    for &l in &lanes {
                        cmds.push(format!("capa-nueva {} {} {arg}", s.edit_scene, s.previews[l].0));
                    }
                    // como en OBS: al añadir se abren sus propiedades
                    let l = lanes[0];
                    self.sel = Some((l, s.canvases.get(l).map_or(0, |c| c.1.len())));
                    self.src_lane = l;
                    self.props_open = true;
                    self.props_wait = Some(Instant::now());
                    (self.web_url, self.text, self.img_path) = Default::default();
                    done = true;
                }
                if ui.add(egui::Button::new("Cancelar").min_size(egui::vec2(90.0, 30.0))).clicked() {
                    done = true;
                }
            });
        });
        done
    }

    /// Ventana de un destino: estado, clave, prueba, delay y perfil de salida.
    fn dest_ui(&mut self, ui: &mut egui::Ui, id: &str, s: &Shared, cmds: &mut Vec<String>) {
        let Some((_, line, _, _, profile, delay)) = s.dests.iter().find(|d| d.0 == id) else {
            if !s.config_dests.iter().any(|d| d.0 == id) {
                ui.label("Ese destino ya no existe.");
                return;
            }
            // añadido en esta sesión: ya se le puede poner la clave y probar; emite al reabrir la app
            ui.horizontal(|ui| {
                badge(ui, id);
                ui.label(RichText::new(dest_title(id, &s.previews.iter().map(|p| p.0.as_str()).collect::<Vec<_>>())).size(17.0).strong());
            });
            ui.label(RichText::new("Nuevo: empieza a funcionar al reabrir la app (delay y perfil, también entonces).").small().color(nebula::accent_text()));
            ui.add_space(10.0);
            heading(ui, "Clave de emisión");
            if self.key_form.as_ref().is_none_or(|f| f.0 != id) {
                self.key_form = Some((id.to_string(), ingest(id).unwrap_or_default().to_string(), String::new()));
            }
            self.key_ui(ui, cmds);
            if !self.key_msg.is_empty() {
                ui.label(RichText::new(&self.key_msg).small());
            }
            ui.add_space(8.0);
            if ui.button("Probar conexión").clicked() {
                cmds.push(format!("probar {id}"));
            }
            if let Some((_, msg)) = s.tests.iter().find(|(d, _)| d == id) {
                ui.label(RichText::new(msg).small().color(if msg.starts_with('✓') { nebula::GREEN } else { nebula::PINK }));
            }
            ui.add_space(12.0);
            if ui.button("Quitar este destino").clicked() {
                cmds.push(format!("destino-quitar {id}"));
                self.dest_win = None;
            }
            return;
        };
        ui.horizontal(|ui| {
            badge(ui, id);
            ui.label(RichText::new(dest_title(id, &s.previews.iter().map(|p| p.0.as_str()).collect::<Vec<_>>())).size(17.0).strong());
        });
        ui.label(RichText::new(line.replace('→', "»")).small().color(nebula::muted()));
        ui.add_space(10.0);
        egui::Grid::new("destino").num_columns(2).spacing([12.0, 10.0]).show(ui, |ui| {
            ui.label(RichText::new("Delay").color(nebula::muted()));
            let label = if *delay == 0 { "Sin delay".to_string() } else { format!("{delay} s") };
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("delay").selected_text(label).width(110.0).show_ui(ui, |ui| {
                    for p in DELAY_PRESETS {
                        let text = if p == 0 { "Sin delay".to_string() } else { format!("{p} s") };
                        if ui.selectable_label(*delay == p, text).clicked() && *delay != p {
                            cmds.push(format!("delay {id} {p}"));
                        }
                    }
                })
                .response
                .on_hover_text("Contra el stream sniping. Se puede cambiar en directo: subirlo pausa la emisión lo que añades.");
                ui.add(egui::DragValue::new(&mut self.delay_custom).range(0..=600).suffix(" s"));
                if ui.button("Usar").clicked() {
                    cmds.push(format!("delay {id} {}", self.delay_custom));
                }
            });
            ui.end_row();
            ui.label(RichText::new("Perfil").color(nebula::muted()));
            egui::ComboBox::from_id_salt("perfil").selected_text(profile.as_str()).width(140.0).show_ui(ui, |ui| {
                for &(p, help) in &PROFILES {
                    if ui.selectable_label(profile == p, p).on_hover_text(help).clicked() && profile != p {
                        cmds.push(format!("destino-perfil {id} {p}"));
                        self.profile_note = true;
                    }
                }
            })
            .response
            .on_hover_text("Calidad lista para cada plataforma");
            ui.end_row();
        });
        if self.profile_note {
            ui.label(RichText::new("Perfil guardado: se aplica la próxima vez que abras la app.").small().color(nebula::accent_text()));
        }
        ui.add_space(12.0);
        heading(ui, "Clave de emisión");
        if self.key_form.as_ref().is_none_or(|f| f.0 != id) {
            self.key_form = Some((id.to_string(), ingest(id).unwrap_or_default().to_string(), String::new()));
        }
        self.key_ui(ui, cmds);
        if !self.key_msg.is_empty() {
            ui.label(RichText::new(&self.key_msg).small());
        }
        ui.add_space(8.0);
        if ui.button("Probar conexión").on_hover_text("Conecta unos segundos sin enviar vídeo para comprobar servidor y clave; no te pone en directo").clicked() {
            cmds.push(format!("probar {id}"));
        }
        if let Some((_, msg)) = s.tests.iter().find(|(d, _)| d == id) {
            ui.label(RichText::new(msg).small().color(if msg.starts_with('✓') { nebula::GREEN } else { nebula::PINK }));
        }
        ui.add_space(12.0);
        if s.config_dests.iter().any(|d| d.0 == id) {
            if ui.button("Quitar este destino").on_hover_text("Se quita ya (si emite, se para); Deshacer lo recupera").clicked() {
                cmds.push(format!("destino-quitar {id}"));
                (self.dest_win, self.key_form) = (None, None);
            }
        } else {
            ui.label(RichText::new("Quitado: desaparece al reabrir la app (Deshacer lo recupera).").small().color(nebula::PINK));
        }
    }

    /// Ventana de Ajustes: secciones a la izquierda y su contenido a la derecha.
    fn settings_ui(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
        egui::Panel::left("ajustes-nav").resizable(false).exact_size(160.0).frame(egui::Frame::new()).show(ui, |ui| {
            for (i, name) in SETTINGS.iter().enumerate() {
                if row(ui, 32.0, self.settings_tab == i, egui::Sense::click(), |ui| {
                    ui.label(*name);
                })
                .clicked()
                {
                    self.settings_tab = i;
                }
            }
        });
        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin { left: 20, ..Default::default() })).show(ui, |ui| {
            ui.label(RichText::new(SETTINGS[self.settings_tab]).size(18.0).strong());
            ui.add_space(10.0);
            egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| match self.settings_tab {
                0 => self.general_ui(ui, s, cmds),
                1 => self.video_ui(ui, s, cmds),
                2 => {
                    ui.label(RichText::new("Lo mismo que el engranaje de cada fuente en el mezclador.").small().color(nebula::muted()));
                    ui.add_space(6.0);
                    for a in &s.audio {
                        egui::Frame::new().fill(nebula::surface()).corner_radius(8).inner_margin(12).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            audio_menu(ui, a, &mut self.aux, cmds);
                        });
                        ui.add_space(8.0);
                    }
                }
                3 => self.style_ui(ui),
                4 => self.hotkeys_ui(ui, s, cmds),
                5 => self.automations_ui(ui, s, cmds),
                _ => {
                    for l in &s.status {
                        ui.monospace(l);
                    }
                    ui.add_space(8.0);
                    heading(ui, "Log");
                    egui::Frame::new().fill(nebula::bg()).corner_radius(6).inner_margin(8).show(ui, |ui| {
                        egui::ScrollArea::vertical().id_salt("log").max_height(360.0).stick_to_bottom(true).auto_shrink([false, true]).show(ui, |ui| {
                            for l in crate::diag::LOG_TAIL.lock().unwrap().iter() {
                                let t = RichText::new(l).monospace().small();
                                ui.label(if l.starts_with("error") { t.color(Color32::LIGHT_RED) } else if l.starts_with("aviso") { t.color(nebula::YELLOW) } else { t });
                            }
                        });
                    });
                }
            });
        });
    }

    fn general_ui(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
        heading(ui, "Asistente de configuración");
        if ui.button("Abrir el asistente").on_hover_text("Mira tu equipo y tu conexión y recomienda FPS y calidad de cada emisión").clicked() {
            self.open_wizard();
        }
        ui.add_space(14.0);
        heading(ui, "Colección de escenas");
        if let Some(current) = s.collections.first() {
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("coleccion").selected_text(current.as_str()).width(160.0).show_ui(ui, |ui| {
                    for c in &s.collections[1..] {
                        if ui.selectable_label(false, c).clicked() {
                            cmds.push(format!("coleccion {c}"));
                        }
                    }
                });
                ui.add(egui::TextEdit::singleline(&mut self.name).hint_text("nombre").desired_width(140.0));
                let name = self.name.trim().replace(char::is_whitespace, "-");
                if ui.add_enabled(!name.is_empty(), egui::Button::new("Nueva (copia)")).clicked() {
                    cmds.push(format!("coleccion-nueva {name}"));
                    self.name.clear();
                }
                if ui.add_enabled(!name.is_empty(), egui::Button::new("Renombrar")).clicked() {
                    cmds.push(format!("coleccion-renombrar {name}"));
                    self.name.clear();
                }
            });
            for c in &s.collections[1..] {
                if ui.small_button(format!("Borrar «{c}»")).clicked() {
                    cmds.push(format!("coleccion-borrar {c}"));
                }
            }
            ui.label(RichText::new("Cada colección guarda sus escenas y fuentes.").small().color(nebula::muted()));
        }
        ui.add_space(14.0);
        heading(ui, "Transición entre escenas");
        transition_combo(ui, s, 200.0, cmds);
        ui.add_space(4.0);
        if self.trans.is_none_or(|t| t.1.elapsed() > Duration::from_millis(600)) {
            self.trans = Some((s.transition_ms, Instant::now() - Duration::from_secs(1)));
        }
        let t = self.trans.as_mut().unwrap();
        let kind = if t.0 == 0 { "corte" } else { "fundido" };
        let r = ui.add(Slider::new(&mut t.0, 0..=2000).step_by(50.0).suffix(" ms").text(kind));
        if r.changed() || r.dragged() {
            t.1 = Instant::now();
        }
        if (r.drag_stopped() || (r.changed() && !r.dragged())) && t.0 != s.transition_ms {
            cmds.push(format!("transicion {}", t.0));
        }
    }

    fn video_ui(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
        heading(ui, "Fotogramas por segundo");
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("fps").selected_text(format!("{} FPS", s.fps.0)).show_ui(ui, |ui| {
                for f in [30, 60, 120, 144, 165, 180, 240] {
                    if ui.selectable_label(s.fps.0 == f, format!("{f} FPS")).clicked() && s.fps.0 != f {
                        cmds.push(format!("fps {f}"));
                    }
                }
            });
            if self.fps_custom == 0 {
                self.fps_custom = s.fps.0;
            }
            ui.add(egui::DragValue::new(&mut self.fps_custom).range(1..=240).suffix(" FPS"));
            if ui.button("Usar").clicked() && self.fps_custom != s.fps.0 {
                cmds.push(format!("fps {}", self.fps_custom));
            }
        });
        ui.label(RichText::new("De los lienzos y de las emisiones que no piden menos. Más de 60 solo se nota si el juego y tu monitor llegan; súbele el bitrate al destino.").small().color(nebula::muted()));
        if s.fps.0 != s.fps.1 {
            ui.label(RichText::new(format!("Ahora a {} FPS: los {} se aplican al reabrir la app", s.fps.1, s.fps.0)).small().color(nebula::PINK));
            let busy = s.dests.iter().any(|d| d.2);
            if ui.add_enabled(!busy, egui::Button::new("Reabrir ahora")).on_disabled_hover_text("Para antes las emisiones y grabaciones").clicked() {
                match reopen() {
                    Ok(()) => ui.ctx().send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close),
                    Err(e) => log::warn!("no se pudo reabrir la app: {e}"),
                }
            }
        }
        ui.add_space(14.0);
        heading(ui, "Vista previa");
        let mut on = !s.preview_off;
        if ui.checkbox(&mut on, "Mostrar la vista previa").on_hover_text("Apagada no gasta GPU ni CPU en copiar la imagen; la emisión sigue igual").changed() {
            cmds.push(format!("vista-previa {}", if on { "si" } else { "no" }));
        }
        ui.label(RichText::new("Con el juego delante y la app sin verse, se pausa sola (modo gaming).").small().color(nebula::muted()));
    }

    fn style_ui(&mut self, ui: &mut egui::Ui) {
        heading(ui, "Tema");
        ui.horizontal_wrapped(|ui| {
            for (i, t) in nebula::THEMES.iter().enumerate() {
                let (r, resp) = ui.allocate_exact_size(egui::vec2(96.0, 44.0), egui::Sense::click());
                nebula::set_theme(i);
                let (bg, panel, glow, text) = (nebula::bg(), nebula::surface(), nebula::cyan(), nebula::muted());
                nebula::set_theme(self.theme);
                let a = Color32::from_rgb(t.accent[0], t.accent[1], t.accent[2]);
                let p = ui.painter();
                p.rect_filled(r, 8.0, bg);
                p.rect_filled(r.shrink2(egui::vec2(8.0, 10.0)).translate(egui::vec2(0.0, 6.0)), 4.0, panel);
                p.circle_filled(r.left_top() + egui::vec2(14.0, 12.0), 4.0, a);
                p.circle_filled(r.left_top() + egui::vec2(26.0, 12.0), 4.0, glow);
                p.text(r.center() + egui::vec2(0.0, 6.0), egui::Align2::CENTER_CENTER, t.name, egui::FontId::proportional(11.0), text);
                let sel = i == self.theme;
                p.rect_stroke(r, 8.0, egui::Stroke::new(if sel { 1.5 } else { 1.0 }, if sel { Color32::WHITE } else { nebula::border() }), egui::StrokeKind::Inside);
                if resp.on_hover_text(format!("Tema {} de blackmoderm.netlify.app", t.name)).clicked() {
                    (self.theme, self.accent) = (i, t.accent);
                    apply_theme(ui.ctx(), i, t.accent);
                }
            }
        });
        ui.add_space(10.0);
        heading(ui, "Color de acento");
        let mut pick = None;
        ui.horizontal_wrapped(|ui| {
            for (name, c) in ACCENTS {
                let (r, resp) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::click());
                ui.painter().circle_filled(r.center(), 11.0, Color32::from_rgb(c[0], c[1], c[2]));
                if c == self.accent {
                    ui.painter().circle_stroke(r.center(), 13.0, egui::Stroke::new(1.5, Color32::WHITE));
                }
                if resp.on_hover_text(name).clicked() {
                    pick = Some(c);
                }
            }
            let mut c = Color32::from_rgb(self.accent[0], self.accent[1], self.accent[2]);
            if ui.color_edit_button_srgba(&mut c).on_hover_text("Otro color").changed() {
                pick = Some([c.r(), c.g(), c.b()]);
            }
        });
        if let Some(c) = pick {
            self.accent = c;
            apply_theme(ui.ctx(), self.theme, c);
        }
        ui.label(RichText::new("Botones, deslizadores, interruptores y lo seleccionado.").small().color(nebula::muted()));
    }

    /// Atajos globales (funcionan con el juego delante) y teclas de la app.
    /// Automatizaciones (MAC-01): las que hay (encender, editar, borrar) y un formulario sin escribir comandos.
    fn automations_ui(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
        ui.label(RichText::new("Cuando pasa algo, la app hace una lista de cosas por ti. Por ejemplo: al abrir osu! cambia a la escena «jugando».").small().color(nebula::muted()));
        ui.add_space(8.0);
        for a in &s.automations {
            egui::Frame::new().fill(nebula::surface()).corner_radius(8).inner_margin(10).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let mut on = a.enabled;
                    if ui.checkbox(&mut on, RichText::new(&a.name).strong()).on_hover_text("Encendida o apagada").changed() {
                        cmds.push(format!("auto-activar {} {}", a.name, if on { "si" } else { "no" }));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icon_button(ui, Icon::Trash, nebula::muted(), "Borrar (Deshacer la recupera)").clicked() {
                            cmds.push(format!("auto-quitar {}", a.name));
                        }
                        if ui.small_button("Editar").clicked() {
                            let (when, app, minutes) = match &a.when {
                                msa_core::Trigger::Opens { app } => (0, app.clone(), 5),
                                msa_core::Trigger::Closes { app } => (1, app.clone(), 5),
                                msa_core::Trigger::Focused { app } => (2, app.clone(), 5),
                                msa_core::Trigger::StreamStarts => (3, String::new(), 5),
                                msa_core::Trigger::StreamEnds => (4, String::new(), 5),
                                msa_core::Trigger::Every { minutes } => (5, String::new(), *minutes),
                            };
                            let actions = a.actions.iter().map(|c| (7, c.clone(), 1)).collect();
                            self.auto_form = AutoForm { name: a.name.clone(), when, app, minutes, actions };
                        }
                    });
                });
                ui.label(RichText::new(format!("{}: {}", auto_when_label(&a.when), a.actions.join(" · "))).small().color(nebula::muted()));
            });
            ui.add_space(6.0);
        }
        ui.add_space(8.0);
        heading(ui, "Nueva automatización (con el mismo nombre, se reemplaza)");
        let apps: Vec<String> = {
            let mut v: Vec<String> = self.lists().1.into_iter().map(|w| w.0).collect();
            v.sort_by_key(|a| a.to_lowercase());
            v.dedup();
            v
        };
        let f = &mut self.auto_form;
        if f.minutes == 0 {
            f.minutes = 30;
        }
        egui::Grid::new("auto-form").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Nombre");
            ui.add(egui::TextEdit::singleline(&mut f.name).hint_text("p. ej. osu").desired_width(220.0));
            ui.end_row();
            ui.label("Cuándo");
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("auto-cuando").selected_text(AUTO_WHEN[f.when].0).width(220.0).show_ui(ui, |ui| {
                    for (i, (label, _)) in AUTO_WHEN.iter().enumerate() {
                        ui.selectable_value(&mut f.when, i, *label);
                    }
                });
                if f.when <= 2 {
                    egui::ComboBox::from_id_salt("auto-app").selected_text(if f.app.is_empty() { "elige programa…" } else { f.app.as_str() }).width(180.0).show_ui(ui, |ui| {
                        for a in &apps {
                            ui.selectable_value(&mut f.app, a.clone(), a);
                        }
                    });
                    ui.add(egui::TextEdit::singleline(&mut f.app).hint_text("o escríbelo: osu!.exe").desired_width(140.0));
                } else if f.when == 5 {
                    ui.add(egui::DragValue::new(&mut f.minutes).range(1..=1440).suffix(" min"));
                }
            });
            ui.end_row();
        });
        ui.add_space(6.0);
        ui.label("Qué hace, en orden");
        let mut remove = None;
        for (i, (k, v, secs)) in f.actions.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{}.", i + 1)).color(nebula::muted()));
                egui::ComboBox::from_id_salt(("auto-hace", i)).selected_text(AUTO_DO[*k]).width(170.0).show_ui(ui, |ui| {
                    for (j, label) in AUTO_DO.iter().enumerate() {
                        if ui.selectable_value(k, j, *label).clicked() {
                            v.clear();
                        }
                    }
                });
                let options: Vec<String> = match k {
                    0 => s.scenes.clone(),
                    1 | 2 => s.audio.iter().map(|a| a.id.clone()).collect(),
                    3 | 4 => s.dests.iter().map(|d| d.0.clone()).collect(),
                    _ => Vec::new(),
                };
                match k {
                    0..=4 => {
                        egui::ComboBox::from_id_salt(("auto-valor", i)).selected_text(if v.is_empty() { "elige…" } else { v.as_str() }).width(160.0).show_ui(ui, |ui| {
                            for o in options {
                                ui.selectable_value(v, o.clone(), o);
                            }
                        });
                    }
                    6 => {
                        ui.add(egui::DragValue::new(secs).range(1..=3600).suffix(" s"));
                    }
                    7 => {
                        ui.add(egui::TextEdit::singleline(v).hint_text("comando, p. ej. vol mic 80").desired_width(220.0));
                    }
                    _ => {}
                }
                if icon_button(ui, Icon::Trash, nebula::muted(), "Quitar esta acción").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            f.actions.remove(i);
        }
        if ui.button("+ Añadir acción").clicked() {
            f.actions.push((0, String::new(), 2));
        }
        ui.add_space(8.0);
        let cmd = f.command();
        ui.horizontal(|ui| {
            if ui.add_enabled(cmd.is_some(), primary("Guardar automatización", nebula::accent())).on_disabled_hover_text("Falta el nombre, el programa o alguna acción por completar").clicked()
                && let Some(c) = cmd
            {
                cmds.push(c);
                *f = AutoForm::default();
            }
            if ui.button("Vaciar").clicked() {
                *f = AutoForm::default();
            }
        });
    }

    fn hotkeys_ui(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
        let combo_for = |cmd: &str| s.hotkeys.iter().find(|(_, c)| c.trim() == cmd).map(|(k, _)| k.clone());
        // pulsando «Asignar», la siguiente combinación de teclas queda para esa acción (Esc cancela)
        if let Some(cmd) = self.hk_capture.clone() {
            let pressed = ui.input(|i| i.events.iter().find_map(|ev| match ev {
                egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
                _ => None,
            }));
            if let Some((key, m)) = pressed {
                if key == egui::Key::Escape {
                    self.hk_capture = None;
                    self.hk_msg.clear();
                } else {
                    match combo_of(key, m) {
                        Ok(c) => {
                            if let Some(old) = combo_for(&cmd) {
                                cmds.push(format!("atajo-quitar {old}"));
                            }
                            cmds.push(format!("atajo {c} {cmd}"));
                            self.hk_capture = None;
                            self.hk_msg.clear();
                        }
                        Err(e) => self.hk_msg = e,
                    }
                }
            }
        }
        heading(ui, "Atajos globales");
        ui.label(RichText::new("Funcionan aunque estés en el juego.").small().color(nebula::muted()));
        ui.add_space(4.0);
        let mut actions: Vec<(String, String)> = vec![("Iniciar todo".into(), "iniciar todo".into()), ("Parar todo".into(), "parar todo".into()), ("Guardar replay".into(), "guardar".into())];
        if let Some(mic) = s.audio.iter().find(|a| a.id.contains("mic")) {
            actions.push((format!("Silenciar o activar «{}»", mic.id), format!("silenciar {}", mic.id)));
        }
        actions.extend(s.scenes.iter().map(|sc| (format!("Escena «{sc}»"), format!("escena {sc}"))));
        for (_, c) in &s.hotkeys {
            if !actions.iter().any(|(_, a)| a == c.trim()) {
                actions.push((c.clone(), c.trim().to_string()));
            }
        }
        egui::Grid::new("atajos").num_columns(3).striped(true).spacing([16.0, 8.0]).min_col_width(120.0).show(ui, |ui| {
            for (label, cmd) in &actions {
                ui.label(label);
                let capturing = self.hk_capture.as_deref() == Some(cmd.as_str());
                let current = combo_for(cmd);
                let text = if capturing { "Pulsa la combinación…".to_string() } else { current.clone().unwrap_or_else(|| "—".into()) };
                let b = egui::Button::new(RichText::new(text).monospace().color(if capturing { Color32::WHITE } else if current.is_some() { nebula::cyan() } else { nebula::muted() }))
                    .fill(if capturing { nebula::accent() } else { nebula::surface() })
                    .min_size(egui::vec2(170.0, 26.0));
                if ui.add(b).on_hover_text("Clic y pulsa la combinación (Esc cancela)").clicked() {
                    self.hk_capture = (!capturing).then(|| cmd.clone());
                    self.hk_msg.clear();
                }
                match &current {
                    Some(k) if ui.small_button("Quitar").clicked() => cmds.push(format!("atajo-quitar {k}")),
                    _ => {
                        ui.label("");
                    }
                }
                ui.end_row();
            }
        });
        if !self.hk_msg.is_empty() {
            ui.label(RichText::new(&self.hk_msg).small().color(nebula::PINK));
        }
        ui.add_space(14.0);
        heading(ui, "Teclas de la app");
        egui::Grid::new("teclas").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
            for (k, what) in [
                ("Ctrl+Z", "Deshacer"),
                ("Ctrl+Y · Ctrl+Mayús+Z", "Rehacer"),
                ("Ctrl+C", "Copiar la fuente seleccionada"),
                ("Ctrl+V", "Pegarla en la escena activa (también en otra escena)"),
                ("Ctrl+D", "Duplicar la fuente seleccionada"),
                ("Supr", "Quitar la fuente seleccionada"),
                ("Flechas", "Mover la fuente 1 px (Mayús: 10 px)"),
                ("Doble clic", "Abrir las propiedades de una fuente"),
            ] {
                ui.label(RichText::new(k).monospace().color(nebula::cyan()));
                ui.label(what);
                ui.end_row();
            }
        });
    }
}

/// Teclas de la app (no globales): deshacer, rehacer y copiar, pegar, duplicar y quitar la fuente seleccionada.
/// No actúan mientras se escribe en un campo.
fn shortcuts(ctx: &egui::Context, s: &Shared, e: &mut Edit, cmds: &mut Vec<String>) {
    if ctx.egui_wants_keyboard_input() || e.hk_capture.is_some() {
        return;
    }
    let (redo, undo, copy, paste, dup, del) = ctx.input_mut(|i| {
        let redo = i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z) || i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y);
        let undo = i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z);
        let copy = i.events.iter().any(|ev| matches!(ev, egui::Event::Copy));
        let paste = i.events.iter().any(|ev| matches!(ev, egui::Event::Paste(_) | egui::Event::PasteImage(_)));
        let dup = i.consume_key(egui::Modifiers::COMMAND, egui::Key::D);
        let del = i.consume_key(egui::Modifiers::NONE, egui::Key::Delete);
        (redo, undo, copy, paste, dup, del)
    });
    if redo {
        cmds.push("rehacer".into());
    } else if undo {
        cmds.push("deshacer".into());
    }
    let sel = e.sel.and_then(|(l, li)| {
        let name = s.previews.get(l)?.0.clone();
        s.canvases.get(l).is_some_and(|c| li < c.1.len()).then_some((l, li, name))
    });
    if copy && let Some((_, li, canvas)) = &sel {
        e.clip = Some((s.edit_scene.clone(), canvas.clone(), *li));
        // si el portapapeles no tiene texto, Windows no avisa del Ctrl+V: se deja una nota
        ctx.copy_text("Black Orbit: fuente copiada".into());
    }
    let paste_from = if paste { e.clip.clone() } else if dup { sel.as_ref().map(|(_, li, c)| (s.edit_scene.clone(), c.clone(), *li)) } else { None };
    if let Some((from_scene, from_canvas, li)) = paste_from {
        // al mismo lienzo del que salió (si no, al que se está mirando en Fuentes)
        let lane = s.previews.iter().position(|p| p.0 == from_canvas).unwrap_or(e.src_lane);
        if let Some((canvas, ..)) = s.previews.get(lane) {
            cmds.push(format!("capa-copiar {from_scene} {from_canvas} {li} {} {canvas}", s.edit_scene));
            e.sel = Some((lane, s.canvases.get(lane).map_or(0, |c| c.1.len())));
            e.src_lane = lane;
            e.props_wait = Some(Instant::now());
        }
    }
    if del && let Some((l, li, canvas)) = sel {
        cmds.push(format!("capa-quitar {} {canvas} {li}", s.edit_scene));
        let _ = l;
        e.sel = None;
    }
}

impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, ACCENT_KEY, &self.edit.accent);
        eframe::set_value(storage, THEME_KEY, &self.edit.theme);
        eframe::set_value(storage, OFF_DESTS_KEY, &self.edit.off_dests);
        eframe::set_value(storage, DOCK_H_KEY, &self.edit.dock_h);
        eframe::set_value(storage, WIZARD_KEY, &self.edit.wizard_seen);
    }

    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = &root.ctx().clone();
        self.toasts(ctx);
        // las imágenes nuevas de la vista previa se sacan con el candado un instante y se convierten sin él:
        // el motor también lo necesita y no puede esperar a que se pasen ~1 M de píxeles
        let (fresh, gaming) = {
            let mut s = self.shared.lock().unwrap();
            s.preview_want = std::mem::take(&mut self.edit.want);
            if self.edit.studio && self.edit.preview_scene.is_empty() {
                // al entrar en modo estudio se prepara una copia de lo que está al aire, como en OBS
                self.edit.preview_scene = s.scene.clone();
            }
            s.studio = self.edit.studio.then(|| self.edit.preview_scene.clone());
            let (textures, studio_textures) = (&self.textures, &self.studio_textures);
            let fresh_of = |list: &mut Vec<Preview>, have: &[(TextureHandle, u64)], studio: bool| -> Vec<_> {
                list.iter_mut()
                    .enumerate()
                    .filter(|(i, p)| !p.2.is_empty() && have.get(*i).is_none_or(|t| t.1 != p.3))
                    .map(|(i, p)| (studio, i, p.0.clone(), p.1, std::mem::take(&mut p.2), p.3))
                    .collect()
            };
            let mut fresh = fresh_of(&mut s.previews, textures, false);
            fresh.extend(fresh_of(&mut s.studio_previews, studio_textures, true));
            if s.studio_previews.is_empty() {
                self.studio_textures.clear();
            }
            (fresh, s.gaming)
        };
        // modo gaming: dos veces por segundo basta para la barra de estado; si no, al ritmo de la vista previa
        ctx.request_repaint_after(Duration::from_millis(if gaming { 500 } else { 1000 / crate::PREVIEW_FPS as u64 }));
        for (studio, i, label, size, bgra, seq) in fresh {
            if bgra.len() != size.0 as usize * size.1 as usize * 4 {
                continue;
            }
            let img = ColorImage::new([size.0 as usize, size.1 as usize], bgra.as_chunks::<4>().0.iter().map(|p| Color32::from_rgb(p[2], p[1], p[0])).collect());
            // se reutiliza la textura: crear una nueva cada fotograma sobra
            let list = if studio { &mut self.studio_textures } else { &mut self.textures };
            if let Some(t) = list.get_mut(i) {
                t.0.set(img, TextureOptions::LINEAR);
                t.1 = seq;
            } else if i == list.len() {
                list.push((ctx.load_texture(if studio { format!("estudio-{label}") } else { label }, img, TextureOptions::LINEAR), seq));
            }
        }
        // se dibuja con una copia: el motor usa el mismo candado en cada tick, y dibujar (y mostrar las ventanas
        // aparte, que esperan al refresco del monitor) lo retendría muchos milisegundos
        let s = {
            let mut guard = self.shared.lock().unwrap();
            let g = &mut *guard;
            // sin los píxeles de las vistas previas, que ya se subieron arriba
            let px: Vec<Vec<u8>> = g.previews.iter_mut().chain(g.studio_previews.iter_mut()).map(|p| std::mem::take(&mut p.2)).collect();
            let snap = g.clone();
            for (p, px) in g.previews.iter_mut().chain(g.studio_previews.iter_mut()).zip(px) {
                p.2 = px;
            }
            snap
        };
        let mut cmds = Vec::new();
        shortcuts(ctx, &s, &mut self.edit, &mut cmds);

        let live = s.dests.iter().any(|d| d.3 && d.2);
        let recording = s.dests.iter().any(|d| !d.3 && d.2);
        self.live_since = if live { self.live_since.or(Some(Instant::now())) } else { None };
        self.rec_since = if recording { self.rec_since.or(Some(Instant::now())) } else { None };
        let (live_since, rec_since) = (self.live_since, self.rec_since);
        let mut v = Viewer { s: &s, textures: &self.textures, studio_textures: &self.studio_textures, vols: &mut self.vols, cmds: &mut cmds, edit: &mut self.edit };

        egui::Panel::top("barra").frame(egui::Frame::new().fill(nebula::panel()).inner_margin(egui::Margin::symmetric(14, 7)).stroke(egui::Stroke::new(1.0, nebula::border()))).show(root, |ui| {
            ui.horizontal(|ui| {
                logo(ui, live_since.is_some());
                ui.label(display("Black Orbit", 14.0).color(nebula::text()));
                ui.label(RichText::new("/").color(nebula::border().gamma_multiply(2.5)));
                ui.label(RichText::new(capitalize(&s.scene)).color(nebula::muted()));
                ui.add_space(8.0);
                if let Some(t) = live_since {
                    pill(ui, format!("EN VIVO {}", elapsed(t)), nebula::PINK, Color32::from_rgb(0x2a, 0x14, 0x18), Some(nebula::LIVE));
                }
                if let Some(t) = rec_since {
                    pill(ui, format!("REC {}", elapsed(t)), nebula::text(), nebula::surface(), Some(nebula::LIVE));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(ui, Icon::Gear, nebula::muted(), "Ajustes").clicked() {
                        v.edit.settings_open = true;
                    }
                    if icon_button(ui, Icon::Redo, nebula::muted(), "Rehacer (Ctrl+Y)").clicked() {
                        v.cmds.push("rehacer".into());
                    }
                    if icon_button(ui, Icon::Undo, nebula::muted(), "Deshacer (Ctrl+Z)").clicked() {
                        v.cmds.push("deshacer".into());
                    }
                    if ui.selectable_label(v.edit.chat_open, "Chat").on_hover_text("Chat de tus canales, en una ventana que puedes llevar a otro monitor").clicked() {
                        v.edit.chat_open = !v.edit.chat_open;
                    }
                    ui.add_space(6.0);
                    if ui.selectable_label(v.edit.studio, "Modo estudio").on_hover_text("Prepara una escena en la vista previa sin que salga al aire; «Transición» la manda").clicked() {
                        v.edit.studio = !v.edit.studio;
                        v.edit.preview_scene.clear();
                        v.edit.sel = None;
                    }
                    ui.toggle_value(&mut v.edit.one_to_one, "1:1").on_hover_text("Tamaño real: cada píxel del directo es un píxel de tu pantalla");
                    // los lienzos, de derecha a izquierda: pulsar uno lo muestra solo; otra vez, todos
                    for (i, (label, ..)) in s.previews.iter().enumerate().rev() {
                        let on = v.edit.focus.is_none_or(|f| f == i);
                        if ui.selectable_label(on, capitalize(label)).on_hover_text("Ver solo este lienzo; otra vez, todos").clicked() {
                            v.edit.focus = if v.edit.focus == Some(i) { None } else { Some(i) };
                        }
                    }
                    let (color, tip) = if s.preview_off { (nebula::muted(), "Encender la vista previa") } else { (nebula::text(), "Apagar la vista previa (la emisión sigue igual)") };
                    if icon_button(ui, Icon::Eye(!s.preview_off), color, tip).clicked() {
                        v.cmds.push(format!("vista-previa {}", if s.preview_off { "si" } else { "no" }));
                    }
                });
            });
        });
        egui::Panel::bottom("estado").frame(egui::Frame::new().fill(nebula::bg()).inner_margin(egui::Margin::symmetric(14, 4))).show(root, |ui| status_bar(ui, &s));
        let starting = self.started.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(1);
        let dock_h = v.edit.dock_h.clamp(220.0, 700.0);
        let panel = egui::Panel::bottom("paneles").resizable(true).min_size(220.0);
        let panel = if starting { panel.exact_size(dock_h) } else { panel.default_size(dock_h) };
        let shown = panel
            .frame(egui::Frame::new().fill(nebula::panel()).inner_margin(egui::Margin::symmetric(14, 10)).stroke(egui::Stroke::new(1.0, nebula::border())))
            .show(root, |ui| {
                // cinco columnas, como en la referencia: escenas, fuentes, mezclador, destinos y controles
                let gap = |ui: &mut egui::Ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(25.0, ui.available_height()), egui::Sense::hover());
                    ui.painter().vline(r.center().x, r.y_range(), egui::Stroke::new(1.0, nebula::border()));
                };
                // el panel mide lo que mide su contenido: las columnas ocupan todo el alto
                let (w, h) = (ui.available_width() - 4.0 * 25.0 - 8.0 * ui.spacing().item_spacing.x - 4.0, ui.available_height());
                ui.set_min_height(h);
                ui.horizontal_top(|ui| {
                    column(ui, w * 0.13, h, |ui| v.scenes(ui));
                    gap(ui);
                    column(ui, w * 0.23, h, |ui| v.sources(ui));
                    gap(ui);
                    column(ui, w * 0.29, h, |ui| v.mixer(ui));
                    gap(ui);
                    column(ui, w * 0.19, h, |ui| v.destinations(ui));
                    gap(ui);
                    column(ui, w * 0.16, h, |ui| v.controls(ui));
                });
            });
        if !starting {
            v.edit.dock_h = shown.response.rect.height();
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(nebula::bg()).inner_margin(egui::Margin::symmetric(16, 12))).show(root, |ui| v.preview(ui));
        v.windows(ctx);
        drop(s);
        self.projector(ctx);
        for c in cmds {
            let _ = self.tx.send(c);
        }
    }
}


/// El cuadro de Windows para elegir un archivo (`filter`: pares nombre\0patrones\0, acabado en \0\0). Bloquea la ventana mientras está abierto, como en cualquier programa;
/// el motor sigue emitiendo en su hilo.
fn pick_file(filter: &str) -> Option<String> {
    use windows::{
        Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OPENFILENAMEW},
        core::{PCWSTR, PWSTR},
    };
    let mut file = [0u16; 1024];
    let filter: Vec<u16> = filter.encode_utf16().collect();
    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        // sin NOCHANGEDIR cambiaría la carpeta de trabajo y blackorbit.json se guardaría en otro sitio
        Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    unsafe { GetOpenFileNameW(&mut ofn) }.as_bool().then(|| String::from_utf16_lossy(&file[..file.iter().position(|&c| c == 0).unwrap_or(0)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resizes_a_rotated_layer_keeping_the_opposite_corner() {
        // girada 180°, el tirador de abajo a la derecha se ve arriba a la izquierda; la esquina contraria
        // (que se ve abajo a la derecha, en 300,200) no se mueve
        assert_eq!(dragged_rot([100, 100, 200, 100], Some(R | B), egui::vec2(-20.0, -10.0), false, 180.0), [80, 90, 220, 110]);
        assert_eq!(dragged_rot([100, 100, 200, 100], Some(R | B), egui::vec2(20.0, 10.0), false, 0.0), [100, 100, 220, 110]);
        // desde una esquina con la proporción fija: 2:1 sigue siendo 2:1
        let r = dragged([0, 0, 200, 100], Some(R | B), egui::vec2(100.0, 0.0), true);
        assert_eq!(r, [0, 0, 300, 150]);
    }

    #[test]
    fn readable_destination_titles() {
        let c = ["horizontal", "vertical"];
        assert_eq!(dest_title("youtube-vertical", &c), "YouTube");
        assert_eq!(dest_title("tiktok", &c), "TikTok");
        assert_eq!(dest_title("kick-2", &c), "Kick 2");
        assert_eq!(dest_title("vertical", &c), "Vertical");
    }

    #[test]
    fn dropped_files_become_layers() {
        use std::path::Path;
        assert_eq!(dropped_layer(Path::new(r"C:\Fotos\Mi logo.PNG")).as_deref(), Some(r"imagen C:\Fotos\Mi logo.PNG"));
        assert_eq!(dropped_layer(Path::new(r"C:\v\intro.mp4")).as_deref(), Some(r"video C:\v\intro.mp4"));
        assert_eq!(dropped_layer(Path::new(r"C:\v\nota.txt")), None);
    }

    #[test]
    fn builds_the_automation_command() {
        let mut f = AutoForm { name: "mi osu".into(), when: 0, app: "osu!.exe".into(), minutes: 30, actions: vec![(0, "jugando".into(), 1), (6, String::new(), 3), (1, "mic".into(), 1)] };
        assert_eq!(f.command().as_deref(), Some("auto mi-osu cuando abre osu!.exe haz escena jugando; esperar 3; mute mic"));
        f.actions[0].1.clear(); // escena sin elegir
        assert_eq!(f.command(), None);
        let f = AutoForm { name: "pausa".into(), when: 5, minutes: 15, actions: vec![(5, String::new(), 1)], ..Default::default() };
        assert_eq!(f.command().as_deref(), Some("auto pausa cuando cada 15 haz guardar"));
    }

    #[test]
    fn accepts_any_web_link() {
        assert_eq!(web_link("  https://streamlabs.com/alert-box/x  ").as_deref(), Some("https://streamlabs.com/alert-box/x"));
        assert_eq!(web_link("localhost:24050/Mi Overlay/").as_deref(), Some("http://localhost:24050/Mi%20Overlay/"));
        assert_eq!(web_link("HTTP://127.0.0.1:24050").as_deref(), Some("HTTP://127.0.0.1:24050"));
        assert_eq!(web_link("   "), None);
    }

    #[test]
    fn drags_move_and_resize_from_corners() {
        let r = [100, 100, 200, 100];
        assert_eq!(dragged(r, None, egui::vec2(10.4, -20.0), false), [110, 80, 200, 100]);
        // abajo-derecha: crece hacia allí, arriba-izquierda fija
        assert_eq!(dragged(r, Some(R | B), egui::vec2(50.0, 10.0), false), [100, 100, 250, 110]);
        // arriba-izquierda: la esquina de abajo-derecha queda fija
        assert_eq!(dragged(r, Some(L | T), egui::vec2(-50.0, 0.0), false), [50, 100, 250, 100]);
        // con Shift se mantiene 2:1
        assert_eq!(dragged(r, Some(R | B), egui::vec2(200.0, 0.0), true), [100, 100, 400, 200]);
        // nunca menos de 8 px
        assert_eq!(dragged(r, Some(R | B), egui::vec2(-500.0, -500.0), false), [100, 100, 8, 8]);
        // lado izquierdo: solo cambia el ancho, aunque el ratón también baje
        assert_eq!(dragged(r, Some(L), egui::vec2(-20.0, 30.0), false), [80, 100, 220, 100]);
        // lado de abajo con Shift: crece en proporción
        assert_eq!(dragged(r, Some(B), egui::vec2(0.0, 50.0), true), [100, 100, 300, 150]);
    }

    #[test]
    fn snaps_to_the_nearest_guide() {
        let (xs, ys) = ([0.0, 960.0, 1920.0], [0.0, 540.0, 1080.0]);
        // al mover, el borde izq. a 3 px del 0 se pega a él
        assert_eq!(snap([3, 300, 200, 100], None, &xs, &ys, 8.0), ([0, 300, 200, 100], Some(0.0), None));
        // el centro vertical (495 + 50 = 545) se pega al centro del lienzo
        assert_eq!(snap([500, 495, 200, 100], None, &xs, &ys, 8.0), ([500, 490, 200, 100], None, Some(540.0)));
        // lejos de todo: no se toca
        assert_eq!(snap([500, 300, 200, 100], None, &xs, &ys, 8.0).0, [500, 300, 200, 100]);
        // estirando la esquina abajo-der., solo se mueve ese borde (der. 1915 → 1920)
        assert_eq!(snap([1715, 300, 200, 100], Some(R | B), &xs, &ys, 8.0), ([1715, 300, 205, 100], Some(1920.0), None));
        // estirando el lado de arriba, el borde derecho cerca de 1920 no se pega
        assert_eq!(snap([1715, 3, 200, 100], Some(T), &xs, &ys, 8.0), ([1715, 0, 200, 103], None, Some(0.0)));
    }
}

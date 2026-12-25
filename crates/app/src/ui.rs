//! Ventana (M5): vista previa de los lienzos, escenas, mezclador, destinos, estado y log.
//! No toca el motor: le manda los mismos comandos de texto que la consola y lee una foto de su estado
//! que el motor deja en `Shared` unas 10 veces por segundo.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc::Sender},
    time::{Duration, Instant},
};

use eframe::egui::{self, Color32, ColorImage, RichText, Slider, TextureHandle, TextureOptions};

mod canvas;
mod panels;
mod settings;

use canvas::*;
use panels::*;
use settings::*;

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
    /// Insignias que se enseñan («broadcaster», «moderator», «vip», «subscriber»).
    pub badges: Vec<&'static str>,
    /// Emotes del texto: bytes [inicio, fin) y enlace de la imagen, en orden y sin solaparse.
    pub emotes: Vec<(usize, usize, String)>,
    /// Twitch lo marcó como destacado (canjeado con puntos del canal).
    pub highlighted: bool,
    /// Número del mensaje (`chat_seq` al llegar): con él se elige para el directo.
    pub id: u64,
}

/// Imagen de un lienzo: nombre, tamaño, píxeles BGRA y contador de versión.
pub type Preview = (String, (u32, u32), Vec<u8>, u64);
/// Webcam elegida: nombre, tamaño, FPS, formatos (ancho, alto, FPS) y cámaras disponibles.
pub type Camera = (String, (u32, u32), f32, Vec<(u32, u32, u32)>, Vec<String>);
/// Valores de Propiedades que se están editando.
type Props = (usize, usize, [i32; 4], [u32; 4], f32, Instant, f32, [f32; 4], [f32; 3], [f32; 2]);
/// Listas de los selectores (ventanas, apps) y cuándo se pidieron.
/// …y la ventana de cada ejecutable (HWND), para su miniatura.
type Pickers = Arc<Mutex<(Vec<String>, Vec<(String, String)>, Option<Instant>, Vec<String>, Vec<(String, isize)>)>>;

#[derive(Default, Clone)]
pub struct Shared {
    /// Para que el motor despierte a la ventana justo cuando hay una imagen o unos niveles nuevos (sin esperar
    /// a un temporizador que va desfasado con el motor y da tirones).
    pub repaint: Option<egui::Context>,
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
    /// Emisiones de la configuración (id, lienzo): las que no están en `dests` aún se están preparando (o no se
    /// pudieron preparar; con destinos de la línea de comandos, empiezan al reiniciar el motor).
    pub config_dests: Vec<(String, String)>,
    /// Opciones de cada destino de la configuración (MUL-13/14, SAL-07, DEL-12).
    pub dest_opts: Vec<DestOpts>,
    /// Emisiones apagadas en el panel (no entran en «Iniciar transmisión»; se guardan en la configuración).
    pub off_dests: std::collections::BTreeSet<String>,
    /// Grupos de destinos (nombre, encendidos; MUL-20) y perfiles de delay (nombre, segundos; DEL-10).
    pub dest_groups: Vec<(String, Vec<String>)>,
    pub delay_profiles: Vec<(String, u32)>,
    /// Límite de subida total en kbps (0 = sin límite; MUL-15).
    pub upload_kbps: u32,
    /// Códecs con codificador por hardware en esta GPU.
    pub codecs: Vec<msa_core::VideoCodec>,
    /// Destinos de `clave:` cuya clave aún no se guardó: no pueden emitir.
    pub keyless: Vec<String>,
    /// Emisiones a más de 60 FPS (sin perfil, con el lienzo a 180): las plataformas no lo aceptan.
    pub too_fast: Vec<String>,
    pub replay: bool,
    /// Grabaciones: alguna en pausa (GRA-07), cada cuánto se divide cada una (id, minutos, MB; GRA-11), si se
    /// inician con el directo (GRA-14) y por qué se pararon solas por falta de disco (GRA-15).
    pub rec_paused: bool,
    pub rec_split: Vec<(String, u32, u32)>,
    pub record_with_stream: bool,
    pub disk_stopped: Option<String>,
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
    /// La transición general entera (con su archivo, punto de corte y suavizado)…
    pub transition: msa_core::Transition,
    /// …y las propias de cada lienzo y de cada escena (None = la general).
    pub canvas_transitions: Vec<(String, Option<msa_core::Transition>)>,
    pub scene_transitions: Vec<(String, Option<msa_core::Transition>)>,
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
    /// Palabras que resaltan mensajes (CHA-07), el mensaje elegido para el directo y cuándo (CHA-15),
    /// y el puerto del chat en pantalla (0 = cerrado).
    pub chat_highlight: Vec<String>,
    pub chat_featured: Option<(ChatLine, Instant)>,
    pub chat_port: u16,
    /// La escena cuyas capas están en `canvases`: la de preparación en modo estudio, si no la activa.
    pub edit_scene: String,
    /// FPS (configurados, con los que corre el motor): difieren hasta reiniciar el motor.
    pub fps: (u32, u32),
    /// El juego está delante: vista previa en pausa (modo gaming).
    pub gaming: bool,
    /// Vista previa apagada a mano (por defecto encendida).
    pub preview_off: bool,
    pub hotkeys: Vec<(String, String)>,
    /// Lado largo en píxeles reales con que se ve cada vista previa (la ventana lo pide; 0 = sin decir).
    pub preview_want: Vec<u32>,
    /// Cámaras abiertas, por el dispositivo que dicen sus capas (`None`: las capas sin dispositivo): nombre,
    /// tamaño, FPS, modos que tiene (ancho, alto, FPS) y cámaras conectadas.
    pub cameras: Vec<(Option<String>, Camera)>,
    /// Lienzos de la configuración y su resolución (difiere de la de `canvases` hasta reiniciar el motor).
    pub canvas_cfg: Vec<(String, (u32, u32))>,
    /// Escena de respaldo si se pierde la captura en directo (SEG-13).
    pub fallback_scene: Option<String>,
    /// Carpeta de cada escena de `scenes`, en el mismo orden (ESC-05).
    pub scene_folders: Vec<Option<String>>,
    /// Plantillas de escena guardadas (ESC-13).
    pub templates: Vec<String>,
    /// La ventana Multiview está abierta (EST-07): el motor dibuja entonces una miniatura de cada escena…
    pub multiview: bool,
    /// Hay un proyector abierto: con la ventana minimizada la vista previa sigue haciendo falta.
    pub projector_open: bool,
    /// …que deja aquí, como `previews` pero con el nombre de la escena.
    pub thumbs: Vec<Preview>,
    /// Por destino: fuentes visibles de su lienzo y audio que se oye en él con la escena al aire (EST-10).
    pub dest_check: Vec<(String, Vec<String>, Vec<String>)>,
    /// Para las automatizaciones (MAC-08): estado de cada destino, si se graba y cuántos replays se guardaron.
    pub links: Vec<(String, &'static str)>,
    pub recording: bool,
    pub replay_saves: u32,
    /// Adelanto del audio (ms) y perfil de rendimiento de la configuración.
    pub audio_lead_ms: u32,
    pub profile: msa_core::PerfProfile,
    /// Recorte por sobrecarga en marcha (GAM-14): 0 nada, 1 vista previa a 10 FPS, 2 apagada.
    pub degraded: u8,
    /// «Medir impacto» (GAM-09): progreso o resultado.
    pub impact: Option<String>,
    /// Última prueba de subida (AUT-06): texto y kbps medidos (0 si falló).
    pub upload_test: Option<(String, u32)>,
}

/// Opciones de un destino para su ventana.
#[derive(Default, Clone)]
pub struct DestOpts {
    pub id: String,
    pub adaptive: bool,
    pub priority: u8,
    pub codec: msa_core::VideoCodec,
    /// Puede ir en HEVC o AV1: grabación .mkv o emisión a YouTube (Enhanced RTMP).
    pub other_codecs: bool,
    pub cut_on_stop: bool,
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
    /// CPU de todo el equipo en %.
    pub sys_cpu: f64,
    /// Memoria de vídeo de la app.
    pub vram_mb: Option<f64>,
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
        // 30 fps para la luna: sin límite, toda la ventana iba a la frecuencia del monitor mientras se emite
        p.ctx().request_repaint_after(std::time::Duration::from_millis(33));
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
            if let Some(v) = b.vram_mb {
                ui.label(mono(format!("VRAM {v:.0} MB")));
            }
            ui.label(mono(format!("RAM {:.0} MB", b.ram_mb)));
            ui.label(mono(format!("CPU {:.0} % · equipo {:.0} %", b.cpu, b.sys_cpu))).on_hover_text("La app en % de un núcleo · todo el equipo en %");
            if let Some((g, e)) = b.gpu {
                ui.label(mono(format!("GPU {g:.0} % · cod. {e:.0} %")));
            }
            // en rojo si el motor no llega a sus FPS (antes comparaba siempre con 60: un lienzo a 30 salía en rojo)
            let fps_color = if b.fps > 0 && b.fps + 2 < s.fps.1 { Color32::LIGHT_RED } else { nebula::cyan() };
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
    /// Píxeles de la fuente por píxel del lienzo en horizontal y vertical (0: aún no se dibujó).
    pub scale: [f32; 2],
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
    /// Estirar o rellenar recortando (los dos `false`: encajar).
    pub stretch: bool,
    pub fill: bool,
    /// Los demás filtros de vídeo, el modo de fusión y los apagados.
    pub fx: msa_core::VideoFx,
    /// Si es de texto: fuente, tamaño, color RGBA (0–1) y negrita.
    pub text: Option<(String, f32, [f32; 4], bool)>,
}

#[derive(Clone, Default)]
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
    /// La cadena de filtros en orden, apagados incluidos.
    pub filters: Vec<msa_core::FilterSlot>,
    /// Oculta en el mezclador (sale en Ajustes › Audio).
    pub hidden: bool,
    /// Es un micrófono: el engranaje ofrece los presets de voz.
    pub mic: bool,
    /// El micrófono elegido (id de Windows); `None` = el predeterminado.
    pub device: Option<String>,
    /// Es la única que suena por los auriculares.
    pub solo: bool,
    /// Se escucha sin filtros por los auriculares.
    pub raw_monitor: bool,
    /// Volumen propio en la escena en el aire.
    pub scene_volume: Option<f32>,
}

/// Preferencias de la interfaz: van en `ventana.ron`, no en la configuración de la emisión.
const ACCENT_KEY: &str = "acento";
const THEME_KEY: &str = "tema";
const OFF_DESTS_KEY: &str = "destinos-apagados";
const DOCK_H_KEY: &str = "alto-paneles";
const WIZARD_KEY: &str = "asistente-visto";
const SAFE_KEY: &str = "areas-seguras";
const UPDATES_KEY: &str = "buscar-actualizaciones";
/// Control remoto: encendido, puerto y si se permite la red local (la contraseña va cifrada en secrets/).
const REMOTE_KEY: &str = "control-remoto";
const PANELS_KEY: &str = "paneles-web";

/// Panel web en su propia ventana (PAN-16): nombre, URL, posición y tamaño (x, y, ancho, alto) y si estaba abierto.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct WebPanel {
    name: String,
    url: String,
    rect: [i32; 4],
    open: bool,
}

/// `rect` (x, y, ancho, alto) si su barra de título se ve en algún monitor; si no, en el primero, a 100 px de
/// su esquina y sin pasar de su tamaño.
fn on_screen(rect: [i32; 4], monitors: &[[i32; 4]]) -> [i32; 4] {
    let [x, y, w, h] = rect;
    // la franja de arriba (por donde se arrastra), al menos 80 × 20 px visibles
    let seen = monitors.iter().any(|m| (x + w).min(m[0] + m[2]) - x.max(m[0]) >= 80 && (y + 30).min(m[1] + m[3]) - y.max(m[1]) >= 20);
    match monitors.first() {
        Some(m) if !seen => [m[0] + 100, m[1] + 100, w.min(m[2] - 200).max(200), h.min(m[3] - 200).max(150)],
        _ => rect,
    }
}

/// Resultado de medir el codificador, que llega de otro hilo (None = midiendo).
type Bench = Arc<Mutex<Option<Result<Vec<String>, String>>>>;

/// Estado del asistente: paso, respuestas y el equipo (se lee al abrirlo).
struct Wizard {
    step: usize,
    content: crate::wizard::Content,
    upload_mbps: f32,
    hw: crate::diag::Hardware,
    use_fps: bool,
    use_profiles: bool,
    /// Ajustes de Windows (NEW-08), leídos al abrirlo.
    win: crate::diag::WinChecks,
    /// Medida del codificador (AUT-05): None = sin pedir; dentro, None = midiendo.
    bench: Option<Bench>,
}
/// Acentos para elegir con un clic.
const ACCENTS: [(&str, [u8; 3]); 6] = [("Lila", nebula::ACCENT_DEFAULT), ("Cian", [0x2f, 0xb8, 0xd8]), ("Rosa", [0xe0, 0x4f, 0x9a]), ("Verde", [0x2f, 0xb3, 0x7a]), ("Naranja", [0xe8, 0x84, 0x2c]), ("Azul", [0x3d, 0x7b, 0xf0])];

pub struct App {
    shared: Arc<Mutex<Shared>>,
    tx: Sender<String>,
    textures: Vec<(TextureHandle, u64)>,
    /// Vista previa de la escena en preparación (modo estudio), por lienzo.
    studio_textures: Vec<(TextureHandle, u64)>,
    /// Miniatura de cada escena en el Multiview (EST-07).
    thumb_textures: HashMap<String, (TextureHandle, u64)>,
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
    /// Miniaturas en vivo de ventanas (DWM), dibujadas sobre la ventana de la interfaz con ese título.
    thumbs: Option<(String, capture::Thumbs)>,
    /// Servidor de control remoto en marcha y con qué puerto, red y contraseña (None si no se pudo abrir).
    remote: Option<((u16, bool, String), Option<crate::remote::Server>)>,
}

impl App {
    /// Las miniaturas de ventanas que pidió la interfaz: se dibujan (o se quitan) al final de cada fotograma.
    fn live_thumbs(&mut self) {
        let req = std::mem::take(&mut self.edit.thumb_req);
        if req.is_empty() {
            self.thumbs = None;
            return;
        }
        let dest = self.edit.thumb_dest.clone();
        if self.thumbs.as_ref().is_none_or(|t| t.0 != dest) {
            // la ventana aparte tarda un fotograma en existir: se vuelve a buscar en el siguiente
            let Some(hwnd) = capture::own_window_titled(&dest) else { return };
            self.thumbs = Some((dest, capture::Thumbs::new(hwnd)));
        }
        let thumbs = &mut self.thumbs.as_mut().unwrap().1;
        self.edit.thumb_ok = req.iter().filter_map(|(src, area, clip)| thumbs.show(*src, *area, *clip).map(|_| *src)).collect();
        thumbs.finish();
    }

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

    /// Multiview (EST-07): vista previa y programa grandes arriba y todas las escenas abajo. Clic en una escena: a
    /// preparación en modo estudio, o al aire sin él; doble clic, al aire.
    fn multiview_window(&mut self, ctx: &egui::Context, s: &Shared, cmds: &mut Vec<String>) {
        if !self.edit.multiview {
            return;
        }
        let program = self.textures.first().map(|t| t.0.clone());
        let preview = if self.edit.studio { self.studio_textures.first().map(|t| t.0.clone()) } else { program.clone() };
        let ratio = s.canvases.first().map_or(9.0 / 16.0, |c| c.0.1 as f32 / c.0.0.max(1) as f32);
        let (thumbs, e) = (&self.thumb_textures, &mut self.edit);
        let mut open = true;
        tool_window(ctx, "multiview", "Multiview", [960.0, 680.0], &mut open, |ui| {
            let w = (ui.available_width() - 12.0) / 2.0;
            ui.horizontal(|ui| {
                screen(ui, preview.as_ref(), egui::vec2(w, w * ratio), if e.studio { "Vista previa" } else { "Vista previa (sin modo estudio, es el programa)" }, nebula::GREEN);
                screen(ui, program.as_ref(), egui::vec2(w, w * ratio), "Programa", nebula::LIVE);
            });
            ui.add_space(8.0);
            let tw = (ui.available_width() - 3.0 * ui.spacing().item_spacing.x) / 4.0 - 1.0;
            egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for sc in &s.scenes {
                        let color = if *sc == s.scene { nebula::LIVE } else if e.studio && *sc == e.preview_scene { nebula::GREEN } else { nebula::border() };
                        let r = screen(ui, thumbs.get(sc).map(|t| &t.0), egui::vec2(tw, tw * ratio), &capitalize(sc), color);
                        if r.double_clicked() && e.studio {
                            e.preview_scene = sc.clone();
                            transition(s, e, cmds);
                        } else if r.clicked() && e.studio {
                            (e.preview_scene, e.sel) = (sc.clone(), None);
                        } else if r.clicked() && *sc != s.scene {
                            cmds.push(format!("escena {sc}"));
                        }
                    }
                });
            });
        });
        e.multiview = open;
    }

    pub fn new(cc: &eframe::CreationContext, shared: Arc<Mutex<Shared>>, tx: Sender<String>) -> Self {
        let mut edit = Edit::default();
        edit.theme = cc.storage.and_then(|st| eframe::get_value(st, THEME_KEY)).unwrap_or(0);
        // el violeta de serie de antes pasa al lila de Black Orbit; un acento elegido a mano se respeta
        edit.accent = cc.storage.and_then(|st| eframe::get_value(st, ACCENT_KEY)).filter(|c| *c != [0x7c, 0x6c, 0xf2]).unwrap_or(nebula::THEMES[edit.theme.min(3)].accent);
        install_fonts(&cc.egui_ctx);
        shared.lock().unwrap().repaint = Some(cc.egui_ctx.clone());
        // los apagados se guardaban en la ventana; ahora van en la configuración (para los grupos de destinos)
        let old_off: std::collections::BTreeSet<String> = cc.storage.and_then(|st| eframe::get_value(st, OFF_DESTS_KEY)).unwrap_or_default();
        for id in &old_off {
            let _ = tx.send(format!("destino-incluir {id} no"));
        }
        apply_theme(&cc.egui_ctx, edit.theme, edit.accent);
        edit.dock_h = cc.storage.and_then(|st| eframe::get_value(st, DOCK_H_KEY)).unwrap_or(300.0);
        edit.wizard_seen = cc.storage.and_then(|st| eframe::get_value(st, WIZARD_KEY)).unwrap_or(false);
        edit.safe_areas = cc.storage.and_then(|st| eframe::get_value(st, SAFE_KEY)).unwrap_or(false);
        // se puede apagar en Ajustes › General: es la única conexión que la app hace por su cuenta
        edit.no_updates = cc.storage.and_then(|st| eframe::get_value(st, UPDATES_KEY)).unwrap_or(false);
        if !edit.no_updates {
            crate::update::spawn_check();
        }
        (edit.remote_on, edit.remote_port, edit.remote_lan) = cc.storage.and_then(|st| eframe::get_value(st, REMOTE_KEY)).unwrap_or((false, crate::remote::DEFAULT_PORT, false));
        if edit.remote_on {
            edit.set_remote_password(false);
        }
        edit.web_panels = cc.storage.and_then(|st| eframe::get_value::<Vec<WebPanel>>(st, PANELS_KEY)).unwrap_or_default();
        // las URL van cifradas en ventana.ron: pueden llevar el token de un overlay
        for p in &mut edit.web_panels {
            p.url = crate::secret::unseal(&p.url);
        }
        for i in 0..edit.web_panels.len() {
            if edit.web_panels[i].open {
                edit.open_panel(i);
            }
        }
        Self { shared, tx, textures: Vec::new(), studio_textures: Vec::new(), thumb_textures: HashMap::new(), vols: HashMap::new(), edit, live_since: None, rec_since: None, started: None, toasts: Vec::new(), thumbs: None, remote: None }
    }

    /// Arranca, para o reinicia el servidor de control remoto cuando cambian sus ajustes.
    fn sync_remote(&mut self) {
        let e = &mut self.edit;
        let want = e.remote_on.then(|| (e.remote_port, e.remote_lan, e.remote_pw.clone()));
        if want.as_ref() == self.remote.as_ref().map(|r| &r.0) {
            return;
        }
        self.remote = None; // suelta el puerto antes de abrir el nuevo
        self.remote = want.map(|w| {
            let srv = crate::remote::start(w.0, w.1, w.2.clone(), self.shared.clone(), self.tx.clone());
            e.remote_err = srv.as_ref().err().cloned();
            if let Some(err) = &e.remote_err {
                log::warn!("{err}");
            }
            (w, srv.ok())
        });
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
    Presentacion,
    Escena,
    Texto,
    Color,
}

impl SrcKind {
    fn label(self) -> &'static str {
        match self {
            SrcKind::Pantalla => "Captura de pantalla",
            SrcKind::Ventana => "Juego o ventana",
            SrcKind::Camara => "Cámara",
            SrcKind::Web => "Navegador (cualquier página)",
            SrcKind::Imagen => "Imagen",
            SrcKind::Video => "Vídeo o audio",
            SrcKind::Presentacion => "Presentación de imágenes",
            SrcKind::Escena => "Escena (grupo reutilizable)",
            SrcKind::Texto => "Texto",
            SrcKind::Color => "Color",
        }
    }

    /// Una línea que dice para qué sirve, en el menú de añadir.
    fn hint(self) -> &'static str {
        match self {
            SrcKind::Pantalla => "Un monitor entero o una parte",
            SrcKind::Ventana => "Lo mejor para juegos: solo esa ventana, sin notificaciones",
            SrcKind::Camara => "Webcam o capturadora HDMI",
            SrcKind::Web => "Alertas, chat, overlays de tosu o cualquier página",
            SrcKind::Imagen => "Logo, marco o fondo (PNG, JPG, GIF…)",
            SrcKind::Video => "Un archivo que se repite, o una lista",
            SrcKind::Presentacion => "Varias imágenes, una tras otra",
            SrcKind::Escena => "Otra escena dentro de esta (cámara con marco…)",
            SrcKind::Texto => "Títulos, hora, contadores…",
            SrcKind::Color => "Un fondo de un color",
        }
    }

    /// Su icono en `kind_icon`.
    fn icon(self) -> &'static str {
        match self {
            SrcKind::Pantalla => "pantalla",
            SrcKind::Ventana => "ventana",
            SrcKind::Camara => "camara",
            SrcKind::Web => "web",
            SrcKind::Imagen | SrcKind::Presentacion => "imagen",
            SrcKind::Video => "video",
            SrcKind::Escena => "escena",
            SrcKind::Texto => "texto",
            SrcKind::Color => "color",
        }
    }
}

/// Menú de añadir fuente: por grupos, cada una con su icono y para qué sirve. Devuelve la elegida.
fn source_menu(ui: &mut egui::Ui) -> Option<SrcKind> {
    ui.set_min_width(300.0);
    let mut picked = None;
    for (title, kinds) in [
        ("Capturar", &[SrcKind::Ventana, SrcKind::Pantalla, SrcKind::Camara][..]),
        ("Archivos", &[SrcKind::Imagen, SrcKind::Video, SrcKind::Presentacion][..]),
        ("Otros", &[SrcKind::Web, SrcKind::Texto, SrcKind::Color, SrcKind::Escena][..]),
    ] {
        ui.label(RichText::new(title).small().color(nebula::muted()));
        for &k in kinds {
            let r = row(ui, 38.0, false, egui::Sense::click(), |ui| {
                kind_icon(ui, k.icon(), nebula::accent_text());
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.add(egui::Label::new(RichText::new(k.label()).color(nebula::text())).selectable(false));
                    ui.add(egui::Label::new(RichText::new(k.hint()).small().color(nebula::muted())).selectable(false));
                });
            });
            // para lectores de pantalla (y la automatización de Windows): es un botón con su nombre
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, k.label()));
            if r.clicked() {
                picked = Some(k);
            }
        }
        ui.add_space(4.0);
    }
    picked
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
        "web" => ("web", format!("Navegador · {}", rest.trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("www.").trim_end_matches("/…"))),
        "imagen" => ("imagen", rest.to_string()),
        "video" => ("video", rest.to_string()),
        "presentación" => ("imagen", format!("Presentación {rest}")),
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

/// Una pantalla del Multiview: la imagen encajada en `size` con su título y un borde de color; se pulsa entera.
fn screen(ui: &mut egui::Ui, tex: Option<&TextureHandle>, size: egui::Vec2, title: &str, border: Color32) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(size + egui::vec2(0.0, 18.0), egui::Sense::click());
    let area = egui::Rect::from_min_size(r.min + egui::vec2(0.0, 18.0), size);
    let p = ui.painter();
    p.text(r.min, egui::Align2::LEFT_TOP, title, egui::FontId::proportional(12.0), nebula::text());
    p.rect_filled(area, 4.0, Color32::BLACK);
    match tex {
        Some(t) => {
            let ar = t.aspect_ratio();
            let fit = if area.aspect_ratio() > ar { egui::vec2(area.height() * ar, area.height()) } else { egui::vec2(area.width(), area.width() / ar) };
            p.image(t.id(), egui::Rect::from_center_size(area.center(), fit), egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
        }
        None => drop(p.text(area.center(), egui::Align2::CENTER_CENTER, "…", egui::FontId::proportional(16.0), nebula::muted())),
    }
    p.rect_stroke(area, 4.0, egui::Stroke::new(if resp.hovered() { 2.5 } else { 1.5 }, border), egui::StrokeKind::Inside);
    resp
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
        // Esc la cierra, salvo si es para otra cosa: salir de un campo de texto o cerrar un menú abierto
        let ctx = ui.ctx().clone();
        let esc_closes = !ctx.egui_wants_keyboard_input() && !egui::Popup::is_any_open(&ctx);
        egui::CentralPanel::default().frame(egui::Frame::new().fill(nebula::panel()).inner_margin(16)).show(ui, |ui| add(ui));
        if ctx.input(|i| i.viewport().close_requested() || (esc_closes && i.key_pressed(egui::Key::Escape))) {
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

/// Textura de un emote del chat, si ya se descargó (`chat::emote_image` la pide si no).
fn emote_texture(ctx: &egui::Context, url: &str) -> Option<egui::TextureHandle> {
    let key = egui::Id::unique(("emote", url));
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(key)) {
        return Some(t);
    }
    let img = crate::chat::emote_image(url)?;
    let t = ctx.load_texture(format!("emote-{url}"), egui::ColorImage::from_rgba_premultiplied([img.0 as usize, img.1 as usize], &img.2), TextureOptions::LINEAR);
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
    /// Ventana Multiview abierta (EST-07).
    multiview: bool,
    /// Carpeta que se escribe en «Mover a carpeta…» (ESC-05).
    folder_name: String,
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
    /// Punto de corte (ms) y suavizado (%) mientras se arrastran.
    trans_extra: Option<(u32, u32, Instant)>,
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
    /// Áreas seguras de TikTok, Reels y Shorts sobre el lienzo vertical (EST-08).
    safe_areas: bool,
    /// Avisos de la comprobación previa al pulsar «Iniciar transmisión» (se pide confirmar).
    preflight: Option<Vec<String>>,
    /// Confirmado: añadir una captura a la escena que está en directo (SEG-06).
    confirm_live: bool,
    /// No buscar versiones nuevas al abrir.
    no_updates: bool,
    /// Lado largo que se le pide al motor para cada vista previa (se manda al empezar el siguiente fotograma).
    want: Vec<u32>,
    /// Se cambió un perfil: avisar de que, emitiendo, se reconecta con él.
    profile_note: bool,
    /// Delay a medida que se está escribiendo, en segundos.
    delay_custom: u32,
    /// FPS a medida que se están escribiendo.
    fps_custom: u32,
    /// Adelanto del audio a medida que se escribe (None = el de la configuración).
    lead_edit: Option<u32>,
    /// División de cada grabación (minutos, MB) a medida que se escribe.
    split_edit: HashMap<String, (u32, u32)>,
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
    /// Buscador del selector de ventanas.
    win_filter: String,
    /// Doble clic en una tarjeta: se añade sin pulsar «Añadir».
    add_now: bool,
    /// Miniaturas en vivo que pide la interfaz en este fotograma: (ventana, dónde, recorte), en píxeles de la
    /// ventana de la interfaz titulada `thumb_dest` (la de «Añadir» es una ventana de Windows aparte).
    thumb_req: Vec<(isize, [i32; 4], [i32; 4])>,
    thumb_dest: String,
    /// Ventanas cuya miniatura se vio en el fotograma anterior (las demás muestran su aviso).
    thumb_ok: std::collections::HashSet<isize>,
    img_path: String,
    /// «Solo una región» de la pantalla al añadirla: x, y, ancho y alto en píxeles de la pantalla.
    region: Option<[u32; 4]>,
    /// Carpetas o imágenes de la presentación que se está añadiendo, y segundos por imagen.
    slide_paths: Vec<String>,
    slide_secs: u32,
    /// Cámara elegida al añadir una (vacío: la misma que las demás capas).
    cam_pick: String,
    /// Escena elegida para mostrar dentro de otra.
    scene_pick: String,
    settings_open: bool,
    /// Ventana de chat: abierta, plataforma que se ve (None = todas) y canal que se está escribiendo.
    chat_open: bool,
    chat_filter: Option<String>,
    chat_input: String,
    /// Palabra a resaltar que se está escribiendo.
    chat_word: String,
    /// Asistente de configuración abierto (y si ya se enseñó una vez: se abre solo la primera vez).
    wizard: Option<Wizard>,
    auto_form: AutoForm,
    wizard_seen: bool,
    settings_tab: usize,
    /// Control remoto (EXT-03): lo arranca y para `App::sync_remote` según estos valores.
    remote_on: bool,
    remote_port: u16,
    remote_lan: bool,
    remote_pw: String,
    remote_show_pw: bool,
    remote_err: Option<String>,
    lan_ip: Option<String>,
    /// Paneles web guardados, los abiertos (nombre, ventana) y el formulario para añadir uno.
    web_panels: Vec<WebPanel>,
    open_panels: Vec<(String, web::Panel)>,
    panel_name: String,
    panel_url: String,
    /// Ventana de ese destino abierta.
    dest_win: Option<String>,
    /// Fuente copiada (Ctrl+C): escena, lienzo y número.
    clip: Option<(String, String, usize)>,
    /// Destinos apagados: «Iniciar transmisión» no los incluye. Copia de `Shared::off_dests` (la última, en `off_seen`).
    off_dests: std::collections::BTreeSet<String>,
    off_seen: std::collections::BTreeSet<String>,
    /// Nombre de grupo de destinos o de perfil de delay que se está escribiendo.
    group_name: String,
    delay_name: String,
    /// Límite de subida a medida que se escribe.
    upload_edit: u32,
    /// Diálogo «Detener transmisión» con delay pendiente (DEL-12).
    stop_ask: bool,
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
        // ya pasados a la configuración: no se vuelven a aplicar al abrir
        eframe::set_value(storage, OFF_DESTS_KEY, &std::collections::BTreeSet::<String>::new());
        eframe::set_value(storage, DOCK_H_KEY, &self.edit.dock_h);
        eframe::set_value(storage, WIZARD_KEY, &self.edit.wizard_seen);
        eframe::set_value(storage, SAFE_KEY, &self.edit.safe_areas);
        eframe::set_value(storage, UPDATES_KEY, &self.edit.no_updates);
        eframe::set_value(storage, REMOTE_KEY, &(self.edit.remote_on, self.edit.remote_port, self.edit.remote_lan));
        self.edit.sync_panels();
        let sealed: Vec<WebPanel> = self.edit.web_panels.iter().map(|p| WebPanel { url: crate::secret::seal(&p.url), ..p.clone() }).collect();
        eframe::set_value(storage, PANELS_KEY, &sealed);
    }

    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = &root.ctx().clone();
        self.toasts(ctx);
        self.sync_remote();
        self.edit.sync_panels();

        // las imágenes nuevas de la vista previa se sacan con el candado un instante y se convierten sin él:
        // el motor también lo necesita y no puede esperar a que se pasen ~1 M de píxeles
        let (fresh, gaming, thumbs) = {
            let mut s = self.shared.lock().unwrap();
            s.preview_want = std::mem::take(&mut self.edit.want);

            if self.edit.studio && self.edit.preview_scene.is_empty() {
                // al entrar en modo estudio se prepara una copia de lo que está al aire, como en OBS
                self.edit.preview_scene = s.scene.clone();
            }
            s.studio = self.edit.studio.then(|| self.edit.preview_scene.clone());
            // los apagados vienen de la configuración; el clic se ve ya (se copia solo cuando el motor cambia)
            if s.off_dests != self.edit.off_seen {
                (self.edit.off_seen, self.edit.off_dests) = (s.off_dests.clone(), s.off_dests.clone());
            }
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
            s.multiview = self.edit.multiview;
            s.projector_open = self.edit.projector.is_some();
            let have = &self.thumb_textures;
            let thumbs: Vec<Preview> = s.thumbs.iter_mut().filter(|t| !t.2.is_empty() && have.get(&t.0).is_none_or(|h| h.1 != t.3)).map(|t| (t.0.clone(), t.1, std::mem::take(&mut t.2), t.3)).collect();
            if s.thumbs.is_empty() {
                self.thumb_textures.clear();
            }
            (fresh, s.gaming, thumbs)
        };
        for (sc, size, bgra, seq) in thumbs {
            if bgra.len() != size.0 as usize * size.1 as usize * 4 {
                continue;
            }
            let img = ColorImage::new([size.0 as usize, size.1 as usize], bgra.as_chunks::<4>().0.iter().map(|p| Color32::from_rgb(p[2], p[1], p[0])).collect());
            match self.thumb_textures.get_mut(&sc) {
                Some(t) => {
                    t.0.set(img, TextureOptions::LINEAR);
                    t.1 = seq;
                }
                None => {
                    let t = ctx.load_texture(format!("miniatura-{sc}"), img, TextureOptions::LINEAR);
                    self.thumb_textures.insert(sc, (t, seq));
                }
            }
        }
        // el motor la despierta con cada imagen de la vista previa; esto es solo para relojes y avisos (y el modo
        // gaming, sin vista previa: dos veces por segundo basta para la barra de estado)
        ctx.request_repaint_after(Duration::from_millis(if gaming { 500 } else { 250 }));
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
                if s.rec_paused {
                    pill(ui, "PAUSA".into(), nebula::YELLOW, nebula::surface(), Some(nebula::YELLOW));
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
                    if ui.selectable_label(v.edit.multiview, "Multiview").on_hover_text("Vista previa, programa y todas las escenas en una ventana; clic en una escena la prepara (o la pone al aire sin modo estudio), doble clic al aire").clicked() {
                        v.edit.multiview = !v.edit.multiview;
                    }
                    ui.add_space(6.0);
                    if ui.selectable_label(v.edit.studio, "Modo estudio").on_hover_text("Prepara una escena en la vista previa sin que salga al aire; «Transición» la manda").clicked() {
                        v.edit.studio = !v.edit.studio;
                        v.edit.preview_scene.clear();
                        v.edit.sel = None;
                    }
                    if s.canvases.iter().any(|(c, _)| c.1 > c.0) {
                        ui.toggle_value(&mut v.edit.safe_areas, "Áreas seguras").on_hover_text("Marca en el lienzo vertical lo que tapan los botones y textos de TikTok, Reels y Shorts");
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
        if crate::crash::SAFE_MODE.load(std::sync::atomic::Ordering::Relaxed) {
            egui::Panel::top("modo-seguro").frame(egui::Frame::new().fill(nebula::raised()).inner_margin(egui::Margin::symmetric(14, 6)).stroke(egui::Stroke::new(1.0, nebula::YELLOW.gamma_multiply(0.7)))).show(root, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("La app se cerró de forma inesperada la última vez: se abrió sin fuentes. Pulsa «Cargar fuentes» para volver a la normalidad.").color(nebula::text()));
                    if ui.button("Cargar fuentes").on_hover_text("Abre las capturas, la webcam, las páginas y los vídeos de las escenas").clicked() {
                        v.cmds.push("cargar-fuentes".into());
                    }
                });
            });
        }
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
        self.multiview_window(ctx, &s, &mut cmds);
        drop(s);
        self.projector(ctx);
        self.live_thumbs();
        for c in cmds {
            let _ = self.tx.send(c);
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_drag_crops_the_source() {
        // fuente a 2 px por px del lienzo; el borde izquierdo entra 100 px: recorta 200 de la fuente
        let start = [100, 100, 800, 450];
        assert_eq!(alt_crop(start, [200, 100, 700, 450], [0; 4], [2.0, 2.0]), ([200, 100, 700, 450], [200, 0, 0, 0]));
        // abajo hacia fuera con 40 px recortados: se deshace hasta quitarlo, no más
        assert_eq!(alt_crop(start, [100, 100, 800, 500], [0, 0, 0, 40], [2.0, 2.0]), ([100, 100, 800, 470], [0; 4]));
        // derecha hacia dentro con recorte ya puesto: se suma
        assert_eq!(alt_crop(start, [100, 100, 750, 450], [10, 0, 20, 0], [1.0, 1.0]), ([100, 100, 750, 450], [10, 0, 70, 0]));
    }

    #[test]
    fn a_panel_on_a_missing_monitor_comes_back() {
        let mons = [[0, 0, 1920, 1080]];
        assert_eq!(on_screen([300, 200, 400, 600], &mons), [300, 200, 400, 600]);
        assert_eq!(on_screen([2200, 100, 400, 600], &mons), [100, 100, 400, 600], "estaba en el segundo monitor");
        assert_eq!(on_screen([500, -500, 400, 300], &mons), [100, 100, 400, 300], "la barra quedaba por encima");
        assert_eq!(on_screen([3000, 0, 2500, 1500], &mons), [100, 100, 1720, 880]);
        assert_eq!(on_screen([5, 5, 10, 10], &[]), [5, 5, 10, 10]);
    }

    #[test]
    fn a_second_twitch_account_gets_its_own_id_and_name() {
        // MUL-19: dos cuentas de Twitch (cada una con su clave, guardada por id) no chocan
        let mut s = Shared { config_dests: vec![("twitch".into(), "horizontal".into())], ..Default::default() };
        let mut cmds = Vec::new();
        assert_eq!(new_dest(&s, "twitch", 0, &mut cmds), "twitch-2");
        assert_eq!(cmds, ["destino-nuevo twitch-2 horizontal"]);
        assert_eq!(dest_title("twitch-2", &["horizontal", "vertical"]), "Twitch 2");
        s.config_dests.push(("twitch-2".into(), "horizontal".into()));
        assert_eq!(new_dest(&s, "twitch", 0, &mut cmds), "twitch-3");
    }

    #[test]
    fn auto_form_builds_events_and_conditions() {
        let mut f = AutoForm { name: "caida".into(), when: 7, app: "twitch".into(), actions: vec![(0, "pausa".into(), 1)], cond: "en-directo y no escena pausa".into(), ..Default::default() };
        assert_eq!(f.command().as_deref(), Some("auto caida cuando cae twitch si en-directo y no escena pausa haz escena pausa"));
        (f.when, f.percent, f.secs, f.cond) = (9, 95, 30, String::new());
        assert_eq!(f.command().as_deref(), Some("auto caida cuando cpu-alta 95 30 haz escena pausa"));
        f.cond = "abierto".into();
        assert!(f.command().is_none(), "condición a medias: no se guarda");
        // editar vuelve a dar lo mismo
        let a = msa_core::Automation { name: "x".into(), enabled: true, when: msa_core::Trigger::parse("gpu-alta 90 15").unwrap(), conditions: Some(msa_core::Cond::parse("grabando").unwrap()), actions: vec!["guardar".into()] };
        assert_eq!(AutoForm::from(&a).command().as_deref(), Some("auto x cuando gpu-alta 90 15 si grabando haz guardar"));
    }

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
    fn warns_before_streaming() {
        let mut s = Shared { scene: "principal".into(), edit_scene: "principal".into(), fps: (60, 60), ..Default::default() };
        s.previews = vec![("horizontal".into(), (16, 9), Vec::new(), 0)];
        s.canvases = vec![((1920, 1080), Vec::new())];
        s.config_dests = vec![("twitch".into(), "horizontal".into())];
        s.keyless = vec!["youtube".into()];
        s.bar.fps = 60;
        let w = preflight(&s, &Default::default(), &["twitch"]);
        assert_eq!(w.len(), 2, "{w:?}"); // sin clave y escena vacía
        // el destino apagado sin clave no avisa; el motor a 40 de 60 FPS sí
        s.bar.fps = 40;
        let w = preflight(&s, &["youtube".to_string()].into(), &["twitch"]);
        assert!(w.len() == 2 && w[1].contains("40 de 60"), "{w:?}");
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
        let mut f = AutoForm { name: "mi osu".into(), when: 0, app: "osu!.exe".into(), minutes: 30, actions: vec![(0, "jugando".into(), 1), (6, String::new(), 3), (1, "mic".into(), 1)], ..Default::default() };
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

    #[test]
    fn places_a_layer_in_a_corner_or_half() {
        use canvas::{Spot, place};
        // una cámara pequeña conserva su tamaño, con 27 px de margen en 1920×1080
        assert_eq!(place((1920, 1080), (480, 270), Spot::Corner(true, true)), [1413, 783, 480, 270]);
        assert_eq!(place((1920, 1080), (480, 270), Spot::Corner(false, false)), [27, 27, 480, 270]);
        // a lienzo completo no se notaría: pasa a un cuarto del ancho con su forma
        assert_eq!(place((1920, 1080), (1920, 1080), Spot::Corner(true, false)), [1413, 27, 480, 270]);
        assert_eq!(place((1920, 1080), (480, 270), Spot::Half(true)), [960, 0, 960, 1080]);
    }

    #[test]
    fn a_new_camera_goes_to_a_corner() {
        // horizontal: abajo a la derecha, un cuarto del ancho en 16:9; vertical: la franja de arriba
        let r = crate::commands::webcam_spot(1920, 1080);
        assert_eq!((r.x, r.y, r.w, r.h), (1392, 762, 480, 270));
        let r = crate::commands::webcam_spot(1080, 1920);
        assert_eq!((r.x, r.y, r.w, r.h), (0, 0, 1080, 607));
    }

    #[test]
    fn audio_ids_for_new_sources() {
        assert_eq!(panels::audio_id_of("Discord.exe"), "discord");
        assert_eq!(panels::audio_id_of("osu!.exe"), "osu");
        let s = Shared { audio: vec![AudioRow { id: "mic".into(), ..Default::default() }], ..Default::default() };
        assert_eq!(panels::free_audio_id(&s, "mic"), "mic-2");
        assert_eq!(panels::free_audio_id(&s, "discord"), "discord");
    }
}


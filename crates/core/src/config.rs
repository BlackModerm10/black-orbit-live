//! Configuración persistente, versionada (RNF-24) y guardada de forma atómica (RNF-19).

use std::{collections::BTreeMap, fs, io, path::Path};

use serde::{Deserialize, Serialize};

/// Súbelo cuando cambie el formato y añade el paso de migración en `Config::load`.
pub const CONFIG_VERSION: u32 = 2;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub video: Video,
    pub audio: Vec<AudioSource>,
    /// Volumen de la mezcla final (MIX-07), 1.0 = 100 %.
    pub master_volume: f32,
    /// Lienzos en orden: el primer destino de emisión va al primero, el segundo al segundo.
    pub canvases: Vec<Canvas>,
    /// Cada escena dice qué capas lleva cada lienzo; al cambiar de escena cambian todos a la vez.
    pub scenes: Vec<Scene>,
    pub active_scene: String,
    /// Adónde se emite (MUL-01): cada destino toma la imagen de un lienzo y lleva su propia mezcla de audio.
    pub destinations: Vec<Destination>,
    /// Atajos globales (ATA-01): combinación («Ctrl+Alt+1») → comando de consola («escena jugando»).
    /// Funcionan con el juego en primer plano (RegisterHotKey: nada se inyecta en el juego).
    pub hotkeys: BTreeMap<String, String>,
    /// Fundido al cambiar de escena (TRA-01, TRA-02), en ms; 0 = corte.
    pub transition_ms: u32,
    /// Cómo pasa de una escena a otra durante `transition_ms`.
    pub transition_kind: TransitionKind,
    /// Chats que se leen en el panel de chat (CHA-01).
    pub chat: Vec<ChatChannel>,
    /// Automatizaciones (MAC-*): cuando pasa algo, una lista de comandos.
    pub automations: Vec<Automation>,
    /// Colección de escenas en uso (ESC-03): `scenes` y `active_scene` son las suyas.
    pub collection: String,
    /// Las demás colecciones guardadas: nombre → (escenas, escena activa).
    pub collections: BTreeMap<String, (Vec<Scene>, String)>,
}

pub const MAX_TRANSITION_MS: u32 = 5000;

/// Un chat que se lee: por ahora solo Twitch (sin iniciar sesión).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ChatChannel {
    pub platform: String,
    pub channel: String,
}

impl ChatChannel {
    /// El nombre de canal va tal cual al servidor de chat: solo letras, números y «_» (como los usuarios de Twitch).
    pub fn validate(&self) -> Result<(), String> {
        let ok = self.platform == "twitch" && (1..=25).contains(&self.channel.len()) && self.channel.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if ok { Ok(()) } else { Err(format!("chat no válido: {} «{}» (canal de Twitch: letras, números y _)", self.platform, self.channel)) }
    }
}

/// Cuándo salta una automatización (MAC-02, 03, 04, 05).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case", tag = "evento")]
pub enum Trigger {
    /// Se abre un programa (o ya estaba abierto al arrancar la app).
    Opens { app: String },
    Closes { app: String },
    /// Su ventana pasa a primer plano.
    Focused { app: String },
    StreamStarts,
    StreamEnds,
    /// Cada tantos minutos (1–1440).
    Every { minutes: u32 },
}

impl Trigger {
    /// «abre osu!.exe», «cierra …», «activa …», «empieza-directo», «termina-directo», «cada 30».
    pub fn parse(text: &str) -> Result<Trigger, String> {
        let text = text.trim();
        let (word, rest) = text.split_once(' ').map_or((text, ""), |(w, r)| (w, r.trim()));
        let app = || if rest.is_empty() { Err(format!("«{word}» necesita el programa, p. ej. «{word} osu!.exe»")) } else { Ok(rest.to_string()) };
        Ok(match word {
            "abre" => Trigger::Opens { app: app()? },
            "cierra" => Trigger::Closes { app: app()? },
            "activa" => Trigger::Focused { app: app()? },
            "empieza-directo" => Trigger::StreamStarts,
            "termina-directo" => Trigger::StreamEnds,
            "cada" => Trigger::Every { minutes: rest.parse().ok().filter(|m| (1..=1440).contains(m)).ok_or("uso: cada <minutos, 1–1440>")? },
            _ => return Err(format!("no sé cuándo es «{text}»: abre, cierra o activa <programa>, empieza-directo, termina-directo o cada <minutos>")),
        })
    }

    /// Lo contrario de `parse`.
    pub fn text(&self) -> String {
        match self {
            Trigger::Opens { app } => format!("abre {app}"),
            Trigger::Closes { app } => format!("cierra {app}"),
            Trigger::Focused { app } => format!("activa {app}"),
            Trigger::StreamStarts => "empieza-directo".into(),
            Trigger::StreamEnds => "termina-directo".into(),
            Trigger::Every { minutes } => format!("cada {minutes}"),
        }
    }
}

/// Una automatización: cuando pasa `when`, se ejecutan `actions` en orden (comandos de consola y «esperar <s>»).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Automation {
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub when: Trigger,
    pub actions: Vec<String>,
}

impl Automation {
    /// Los comandos los comprueba la app (aquí no se conocen); aquí, la forma.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty() || !self.name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
            return Err(format!("nombre de automatización no válido: «{}» (letras, números, - y _)", self.name));
        }
        if self.actions.is_empty() {
            return Err(format!("la automatización «{}» no hace nada", self.name));
        }
        Trigger::parse(&self.when.text()).map(drop)
    }
}

/// Tipo de transición entre escenas (TRA-03).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TransitionKind {
    /// La nueva aparece encima de la anterior.
    #[default]
    Fade,
    /// La nueva entra desde la derecha empujando a la anterior.
    Slide,
    /// La nueva se descubre de izquierda a derecha.
    Wipe,
}

impl TransitionKind {
    pub const ALL: [TransitionKind; 3] = [TransitionKind::Fade, TransitionKind::Slide, TransitionKind::Wipe];

    /// Nombre en los comandos y en la ventana.
    pub fn name(self) -> &'static str {
        match self {
            TransitionKind::Fade => "fundido",
            TransitionKind::Slide => "deslizar",
            TransitionKind::Wipe => "barrido",
        }
    }

    pub fn named(name: &str) -> Option<TransitionKind> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }
}

/// Dirección sin la parte privada: los enlaces de alertas (StreamElements, Streamlabs…) llevan el token en la ruta
/// o en la consulta, así que solo se enseña el servidor.
pub fn mask_url(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let host = rest.split(['/', '?', '#']).next().unwrap_or("");
            let more = rest.len() > host.len() && rest[host.len()..] != *"/";
            format!("{scheme}://{host}{}", if more { "/…" } else { "" })
        }
        None => "…".into(),
    }
}

/// Un destino que es un archivo (.mkv o .mp4) graba en vez de emitir.
pub fn is_recording(url: &str) -> bool {
    let u = url.to_lowercase();
    u.ends_with(".mkv") || u.ends_with(".mp4")
}

/// «Ctrl+Alt+R» → (modificadores, tecla virtual) de RegisterHotKey. Teclas: A–Z, 0–9, F1–F24 y Num0–Num9.
pub fn parse_hotkey(s: &str) -> Result<(u32, u32), String> {
    let (mut mods, mut key) = (0u32, None);
    for part in s.split('+').map(str::trim) {
        let p = part.to_ascii_uppercase();
        let m = match p.as_str() {
            "ALT" => 1,
            "CTRL" | "CONTROL" => 2,
            "SHIFT" | "MAYUS" | "MAYÚS" => 4,
            "WIN" => 8,
            _ => 0,
        };
        if m != 0 {
            mods |= m;
            continue;
        }
        let vk = match p.as_bytes() {
            [c] if c.is_ascii_alphanumeric() => *c as u32,
            [b'F', n @ ..] if !n.is_empty() => match p[1..].parse::<u32>() {
                Ok(n @ 1..=24) => 0x6F + n,
                _ => return Err(format!("tecla desconocida «{part}» en «{s}»")),
            },
            [b'N', b'U', b'M', d] if d.is_ascii_digit() => 0x60 + (d - b'0') as u32,
            _ => return Err(format!("tecla desconocida «{part}» en «{s}»")),
        };
        if key.replace(vk).is_some() {
            return Err(format!("«{s}» tiene más de una tecla"));
        }
    }
    let key = key.ok_or(format!("«{s}» no tiene tecla"))?;
    // sin modificador, una letra o un número dejarían de escribirse en el juego y el chat
    if mods == 0 && !(0x70..=0x87).contains(&key) {
        return Err(format!("«{s}» necesita Ctrl, Alt, Shift o Win (solo F1–F24 van solas)"));
    }
    Ok((mods, key))
}

/// Un destino de emisión (Twitch, YouTube, Kick, un servidor propio…).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Destination {
    pub id: String,
    /// id del lienzo que emite.
    pub canvas: String,
    /// `rtmp(s)://servidor/app/clave`, o mejor `clave:NOMBRE` (cifrada con Windows en secrets/, la escribe el panel
    /// Destinos) o `env:NOMBRE` (en `.env.local`), para no dejar la clave aquí.
    /// Un archivo `.mkv` es una grabación: se le añade la fecha al nombre y lleva una pista de audio por fuente.
    pub url: String,
    /// Si arranca al empezar; los apagados se inician a mano con `iniciar <id>`.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Replay Buffer (REP-01): con un .mkv, en vez de grabar todo guarda en memoria los últimos N segundos
    /// y `guardar` los vuelca a un archivo. 0 = grabación normal.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub replay_seconds: u32,
    /// Delay (DEL-01): se emite con estos segundos de retraso, p. ej. contra el stream sniping.
    /// Ocupa ~45 MB de memoria por minuto a 6000 kbps. Solo en emisiones, no en grabaciones.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub delay_seconds: u32,
    /// Ajustes propios (MUL-05..08); sin ellos, los de `video` y el tamaño del lienzo. Los destinos con los
    /// mismos ajustes comparten codificador (SAL-20); cada combinación distinta gasta uno más de la GPU.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kbps: Option<u32>,
    /// Altura de salida (la anchura sigue la proporción del lienzo), p. ej. 720 en un lienzo 1080.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// 60 o 30.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<u32>,
}

/// 10 min de delay son ~450 MB de memoria a 6000 kbps.
pub const MAX_DELAY_SECONDS: u32 = 600;

/// Más de 10 min de vídeo a 6000 kbps serían más de 450 MB de memoria.
pub const MAX_REPLAY_SECONDS: u32 = 600;

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Scene {
    pub id: String,
    /// id del lienzo → capas de abajo arriba. Un lienzo que no aparece queda solo con su fondo.
    pub layers: BTreeMap<String, Vec<Layer>>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Video {
    pub fps: u32,
    pub kbps: u32,
}

/// Un lienzo de salida (16:9, 9:16…). Sus capas las pone cada escena.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Canvas {
    pub id: String,
    pub width: u32,
    pub height: u32,
    /// "#RRGGBB" o "#RRGGBBAA"
    pub background: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Layer {
    pub source: Visual,
    /// Dónde va en el lienzo. Sin `rect`, el lienzo entero.
    /// El juego y las imágenes se encajan dentro sin deformarse; el texto se centra a su tamaño; el color lo rellena.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect: Option<Rect>,
    #[serde(default = "one")]
    pub opacity: f32,
    /// Píxeles que se quitan de cada borde de la fuente antes de colocarla.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<Crop>,
    /// Grados en el sentido de las agujas del reloj, alrededor del centro de la capa.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rotation: f32,
    /// Espejo horizontal (lo normal en una webcam).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub flip: bool,
    /// Bloqueada en el editor (DIN-06): no se mueve con el ratón.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
    /// Oculta (el «ojo» de la lista de fuentes): no se dibuja, pero sigue en la escena.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// Corrección de color; sin ella, la imagen tal cual.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<ColorAdjust>,
    /// Pantalla verde: quitar un color de fondo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<ChromaKey>,
    /// Esquinas redondeadas y marco.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<Frame>,
    /// La fuente ocupa `rect` exacto (estirándose si hace falta), como al colocarla a mano en el editor.
    /// Si no, se encaja dentro sin deformarse (las capas de antes y las recién añadidas).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stretch: bool,
    /// Nombre propio en la lista de fuentes («Alertas», «Overlay tosu»); sin él se describe por su contenido.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Radio de las esquinas y grosor del marco en píxeles del lienzo (0 = sin), y color del marco (#RRGGBB o #RRGGBBAA).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Frame {
    pub radius: f32,
    pub width: f32,
    pub color: String,
}

impl Frame {
    pub fn validate(&self) -> Result<(), String> {
        parse_color(&self.color)?;
        if (0.0..=2000.0).contains(&self.radius) && (0.0..=200.0).contains(&self.width) {
            Ok(())
        } else {
            Err(format!("marco no válido: {self:?}"))
        }
    }
}

/// Chroma key: color a quitar (#RRGGBB) y similitud, suavizado y quitar reflejo (0–1).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ChromaKey {
    pub color: String,
    pub similarity: f32,
    pub smoothness: f32,
    pub spill: f32,
}

impl ChromaKey {
    pub fn validate(&self) -> Result<(), String> {
        parse_color(&self.color)?;
        if [self.similarity, self.smoothness, self.spill].iter().all(|v| (0.0..=1.0).contains(v)) {
            Ok(())
        } else {
            Err(format!("pantalla verde no válida: {self:?}"))
        }
    }
}

/// Brillo (-1…1, 0 = igual), contraste, saturación y gamma (0…4, 1 = igual).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct ColorAdjust {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub gamma: f32,
}

impl ColorAdjust {
    pub fn validate(&self) -> Result<(), String> {
        let ok = |v: f32, r: std::ops::RangeInclusive<f32>| v.is_finite() && r.contains(&v);
        if ok(self.brightness, -1.0..=1.0) && ok(self.contrast, 0.0..=4.0) && ok(self.saturation, 0.0..=4.0) && ok(self.gamma, 0.1..=4.0) {
            Ok(())
        } else {
            Err(format!("corrección de color no válida: {self:?}"))
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Crop {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

impl Layer {
    fn validate(&self) -> Result<(), String> {
        if !(0.0..=1.0).contains(&self.opacity) {
            return Err(format!("opacidad {} fuera de 0–1", self.opacity));
        }
        if !(-360.0..=360.0).contains(&self.rotation) {
            return Err(format!("rotación {} fuera de -360–360 grados", self.rotation));
        }
        if let Some(c) = &self.color {
            c.validate()?;
        }
        if let Some(k) = &self.key {
            k.validate()?;
        }
        if let Some(f) = &self.frame {
            f.validate()?;
        }
        if let Some(r) = self.rect
            && (r.w <= 0 || r.h <= 0)
        {
            return Err("rect con ancho o alto ≤ 0".into());
        }
        match &self.source {
            Visual::Color { color } => parse_color(color).map(drop),
            Visual::Text { color, size, .. } if *size > 0.0 && *size <= 1000.0 => parse_color(color).map(drop),
            Visual::Text { size, .. } => Err(format!("tamaño de texto no válido: {size}")),
            Visual::Web { url, width, height } => {
                if !(url.starts_with("https://") || url.starts_with("http://") || url.starts_with("file:///")) {
                    return Err(format!("la capa web necesita una dirección https://, http:// o file:/// ({})", mask_url(url)));
                }
                if !(16..=3840).contains(width) || !(16..=2160).contains(height) {
                    return Err(format!("tamaño de página no válido: {width}x{height} (16x16 a 3840x2160)"));
                }
                Ok(())
            }
            Visual::Scene { scene } if scene.trim().is_empty() => Err("falta la escena que se quiere mostrar".into()),
            Visual::Media { path, .. } if path.trim().is_empty() => Err("el vídeo necesita un archivo".into()),
            Visual::Window { exe } if exe.trim().is_empty() => Err("la captura de ventana necesita un ejecutable".into()),
            Visual::Display { index } if *index > 15 => Err(format!("no hay pantalla {}", index + 1)),
            Visual::Webcam { mode: Some([w, h, f]), .. } if !(16..=7680).contains(w) || !(16..=4320).contains(h) || !(1..=240).contains(f) => {
                Err(format!("modo de cámara no válido: {w}x{h} a {f} FPS"))
            }
            Visual::Game | Visual::Window { .. } | Visual::Display { .. } | Visual::Webcam { .. } | Visual::Image { .. } | Visual::Media { .. } | Visual::Scene { .. } => Ok(()),
        }
    }
}

fn one() -> f32 {
    1.0
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Visual {
    /// La captura que se pasa por la línea de comandos (`blackorbit osu!.exe`); la ventana la convierte en `Window`.
    Game,
    /// Una ventana (un juego, el navegador…) por su ejecutable. Cerrada no se dibuja y aparece sola al abrirla.
    Window { exe: String },
    /// Un monitor entero, por su número (0 = el primero que da Windows).
    Display { index: usize },
    /// Una cámara; `device` es parte de su nombre (sin él, la primera). Una sola cámara a la vez por ahora.
    Webcam {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device: Option<String>,
        /// Ancho, alto y FPS pedidos; sin él, ~720p (si la cámara no lo tiene, también).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<[u32; 3]>,
    },
    Color { color: String },
    /// PNG, JPG, BMP, GIF (primer fotograma) o cualquier formato que Windows sepa abrir.
    Image { path: String },
    /// Otra escena entera como una fuente (como «Escena» en OBS): se arma una vez —cámara, marco, nombre— y se
    /// reutiliza en todas. Una escena dentro de otra no muestra a su vez escenas anidadas.
    Scene { scene: String },
    /// Vídeo o audio de archivo (MP4, MOV, MKV, MP3, WAV…). Suena por la fuente «multimedia»; empieza desde el
    /// principio cada vez que su escena pasa a estar activa y solo se reproduce mientras lo está.
    Media {
        path: String,
        /// Volver a empezar al acabar; si no, se queda en el último fotograma.
        #[serde(default = "yes")]
        repeat: bool,
    },
    /// Página web (overlay de alertas, chat, widgets) dibujada a `width`×`height` píxeles con fondo transparente.
    /// La dirección suele llevar un token: se muestra siempre enmascarada (`mask_url`).
    Web { url: String, width: u32, height: u32 },
    Text {
        text: String,
        #[serde(default = "default_font")]
        font: String,
        #[serde(default = "default_text_size")]
        size: f32,
        #[serde(default = "white")]
        color: String,
        #[serde(default)]
        bold: bool,
    },
}

fn default_font() -> String {
    "Segoe UI".into()
}
fn default_text_size() -> f32 {
    64.0
}
fn white() -> String {
    "#FFFFFF".into()
}

/// "#RRGGBB" o "#RRGGBBAA" → RGBA de 0 a 1.
pub fn parse_color(s: &str) -> Result<[f32; 4], String> {
    let hex = s.strip_prefix('#').filter(|h| (h.len() == 6 || h.len() == 8) && h.chars().all(|c| c.is_ascii_hexdigit()));
    let hex = hex.ok_or_else(|| format!("color no válido: «{s}» (usa #RRGGBB o #RRGGBBAA)"))?;
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap() as f32 / 255.0;
    Ok([byte(0), byte(2), byte(4), if hex.len() == 8 { byte(6) } else { 1.0 }])
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum SourceKind {
    DesktopOutput,
    Microphone,
    /// Solo el audio de una aplicación, por su ejecutable: `{ "App": "Discord.exe" }`.
    /// Si no está abierta suena en silencio y se conecta sola cuando se abre.
    App(String),
    /// Todo el escritorio menos una aplicación, para no oírla dos veces: `{ "DesktopExcept": "osu!.exe" }`.
    DesktopExcept(String),
    /// El sonido de las capas web (alertas): el navegador es hijo de la app y el escritorio lo excluye
    /// (para no oír la escucha por auriculares dos veces), así que va en su propia fuente.
    Web,
    /// El sonido de las capas de vídeo y audio de archivo.
    Media,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AudioSource {
    /// Nombre corto con el que se refiere a la fuente en acciones y comandos ("escritorio", "mic").
    pub id: String,
    pub kind: SourceKind,
    /// 1.0 = 100 %. Hasta 2.0 para amplificar un micro bajo.
    pub volume: f32,
    pub muted: bool,
    /// -1 = solo izquierda, 0 = centro, 1 = solo derecha (MIX-05).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub balance: f32,
    /// Une los dos canales (MIX-06): un micro que solo suena por un lado.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mono: bool,
    /// Se oye por los auriculares (MIX-19).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub monitor: bool,
    /// Retraso en ms para sincronizar con la imagen (FAU-14), p. ej. un micro que se oye antes de que se vea la boca.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub delay_ms: u32,
    /// Lienzos (y por tanto destinos) donde esta fuente NO se oye (MIX-16): p. ej. la música fuera de YouTube.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub muted_on: Vec<String>,
    /// Se aplican en orden, antes del volumen (FAU-01..06).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<Filter>,
}

/// Filtro de audio. Los umbrales van en dBFS y los tiempos en ms.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Filter {
    Gain {
        db: f32,
    },
    /// Supresión de ruido con RNNoise (ventilador, teclado, zumbido). Añade 10 ms de retraso.
    NoiseSuppression,
    /// Silencia la fuente cuando baja de `threshold_db` (corta el ruido de fondo entre frases).
    NoiseGate {
        #[serde(default = "gate_threshold")]
        threshold_db: f32,
        #[serde(default = "gate_release")]
        release_ms: f32,
    },
    /// Iguala el volumen: lo que pasa de `threshold_db` se reduce según `ratio`.
    Compressor {
        #[serde(default = "comp_threshold")]
        threshold_db: f32,
        #[serde(default = "comp_ratio")]
        ratio: f32,
        #[serde(default = "comp_attack")]
        attack_ms: f32,
        #[serde(default = "comp_release")]
        release_ms: f32,
        #[serde(default)]
        makeup_db: f32,
    },
    /// Nunca deja pasar de `threshold_db`: evita saturar con un grito.
    Limiter {
        #[serde(default = "limiter_threshold")]
        threshold_db: f32,
        #[serde(default = "comp_release")]
        release_ms: f32,
    },
}

fn gate_threshold() -> f32 {
    -45.0
}
fn gate_release() -> f32 {
    150.0
}
fn comp_threshold() -> f32 {
    -18.0
}
fn comp_ratio() -> f32 {
    4.0
}
fn comp_attack() -> f32 {
    6.0
}
fn comp_release() -> f32 {
    60.0
}
fn limiter_threshold() -> f32 {
    -1.0
}

impl Filter {
    /// El filtro de un tipo con sus valores recomendados (`ganancia`, `ruido`, `puerta`, `compresor`, `limitador`).
    pub fn named(name: &str) -> Result<Filter, String> {
        Ok(match name {
            "ganancia" => Filter::Gain { db: 0.0 },
            "ruido" => Filter::NoiseSuppression,
            "puerta" => Filter::NoiseGate { threshold_db: gate_threshold(), release_ms: gate_release() },
            "compresor" => Filter::Compressor {
                threshold_db: comp_threshold(),
                ratio: comp_ratio(),
                attack_ms: comp_attack(),
                release_ms: comp_release(),
                makeup_db: 0.0,
            },
            "limitador" => Filter::Limiter { threshold_db: limiter_threshold(), release_ms: comp_release() },
            _ => return Err(format!("filtro desconocido: {name} (ganancia, ruido, puerta, compresor, limitador)")),
        })
    }

    pub fn same_kind(&self, other: &Filter) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }

    pub fn validate(&self) -> Result<(), String> {
        let db = |v: f32, what: &str| if (-100.0..=0.0).contains(&v) { Ok(()) } else { Err(format!("{what} {v} dB fuera de -100–0")) };
        let ms = |v: f32| if (0.0..=5000.0).contains(&v) { Ok(()) } else { Err(format!("tiempo {v} ms fuera de 0–5000")) };
        match *self {
            Filter::Gain { db } if !(-30.0..=30.0).contains(&db) => Err(format!("ganancia {db} dB fuera de -30–30")),
            Filter::Gain { .. } | Filter::NoiseSuppression => Ok(()),
            Filter::NoiseGate { threshold_db, release_ms } => db(threshold_db, "umbral").and(ms(release_ms)),
            Filter::Compressor { threshold_db, ratio, attack_ms, release_ms, makeup_db } => {
                if !(1.0..=30.0).contains(&ratio) {
                    return Err(format!("relación {ratio} fuera de 1–30"));
                }
                if !(0.0..=30.0).contains(&makeup_db) {
                    return Err(format!("ganancia de compensación {makeup_db} dB fuera de 0–30"));
                }
                db(threshold_db, "umbral").and(ms(attack_ms)).and(ms(release_ms))
            }
            Filter::Limiter { threshold_db, release_ms } => db(threshold_db, "umbral").and(ms(release_ms)),
        }
    }
}

impl AudioSource {
    pub fn new(id: &str, kind: SourceKind) -> Self {
        Self { id: id.into(), kind, volume: 1.0, muted: false, balance: 0.0, mono: false, monitor: false, delay_ms: 0, muted_on: Vec::new(), filters: Vec::new() }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            video: Video::default(),
            audio: vec![
                AudioSource::new("escritorio", SourceKind::DesktopOutput),
                AudioSource::new("mic", SourceKind::Microphone),
                AudioSource::new("alertas", SourceKind::Web),
                AudioSource::new("multimedia", SourceKind::Media),
            ],
            master_volume: 1.0,
            canvases: vec![
                Canvas { id: "horizontal".into(), width: 1920, height: 1080, background: "#000000".into() },
                // gris muy oscuro: el hueco de arriba y abajo se distingue del negro del juego
                Canvas { id: "vertical".into(), width: 1080, height: 1920, background: "#0F0F14".into() },
            ],
            scenes: vec![
                // vacía, como OBS: cada uno añade sus fuentes (pantalla, juego, cámara…)
                Scene::same_everywhere("escena", Vec::new()),
            ],
            active_scene: "escena".into(),
            destinations: Vec::new(),
            hotkeys: BTreeMap::from([("Ctrl+Alt+R".into(), "guardar".into())]),
            transition_ms: 300,
            transition_kind: TransitionKind::Fade,
            chat: Vec::new(),
            automations: Vec::new(),
            collection: "principal".into(),
            collections: BTreeMap::new(),
        }
    }
}

impl Config {
    /// La configuración de antes (escenas «jugando» con el juego y «pausa» con un texto): base de las pruebas.
    #[doc(hidden)]
    pub fn sample() -> Self {
        Self {
            scenes: vec![Scene::same_everywhere("jugando", vec![Layer::game()]), Scene::same_everywhere("pausa", vec![Layer::text("Vuelvo enseguida")])],
            active_scene: "jugando".into(),
            ..Self::default()
        }
    }
}

impl Default for Video {
    fn default() -> Self {
        Self { fps: 60, kbps: 6000 }
    }
}

impl Layer {
    pub fn game() -> Self {
        Self { source: Visual::Game, rect: None, opacity: 1.0, crop: None, rotation: 0.0, flip: false, locked: false, hidden: false, color: None, key: None, frame: None, stretch: false, name: None }
    }

    pub fn text(text: &str) -> Self {
        let source = Visual::Text { text: text.into(), font: default_font(), size: 96.0, color: white(), bold: true };
        Self { source, rect: None, opacity: 1.0, crop: None, rotation: 0.0, flip: false, locked: false, hidden: false, color: None, key: None, frame: None, stretch: false, name: None }
    }
}

impl Scene {
    /// Las mismas capas en los dos lienzos por defecto.
    fn same_everywhere(id: &str, layers: Vec<Layer>) -> Self {
        let layers = ["horizontal", "vertical"].into_iter().map(|c| (c.to_owned(), layers.clone())).collect();
        Self { id: id.into(), layers }
    }
}

/// v1 → v2: las capas pasan de cada lienzo a una escena «principal».
fn migrate_v1(raw: &mut serde_json::Value) {
    let mut layers = serde_json::Map::new();
    if let Some(canvases) = raw.get_mut("canvases").and_then(|c| c.as_array_mut()) {
        for c in canvases {
            let id = c.get("id").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
            if let Some(l) = c.as_object_mut().and_then(|o| o.remove("layers")) {
                layers.insert(id, l);
            }
        }
    }
    if !layers.is_empty() {
        raw["scenes"] = serde_json::json!([{ "id": "principal", "layers": layers }]);
        raw["active_scene"] = "principal".into();
    }
}

pub const MAX_VOLUME: f32 = 2.0;
pub const MAX_DELAY_MS: u32 = 2000;

impl Config {
    /// Lee `path`; si no existe devuelve la configuración por defecto.
    /// El archivo lo puede editar el usuario a mano: se valida todo.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("no puedo leer {}: {e}", path.display())),
        };
        let mut raw: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{} no es JSON válido: {e}", path.display()))?;
        let version = raw.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
        if version > CONFIG_VERSION as u64 {
            return Err(format!("{} es de una versión más nueva de la app ({version})", path.display()));
        }
        if version < 2 {
            migrate_v1(&mut raw);
        }
        let mut cfg: Self = serde_json::from_value(raw).map_err(|e| format!("{}: {e}", path.display()))?;
        cfg.version = CONFIG_VERSION;
        // configuraciones anteriores a las capas web: sin esta fuente las alertas no se oirían en el directo
        if !cfg.audio.iter().any(|a| a.kind == SourceKind::Web) && !cfg.audio.iter().any(|a| a.id == "alertas") {
            cfg.audio.push(AudioSource::new("alertas", SourceKind::Web));
        }
        // igual con los vídeos de archivo: sin ella no sonarían
        if !cfg.audio.iter().any(|a| a.kind == SourceKind::Media) && !cfg.audio.iter().any(|a| a.id == "multimedia") {
            cfg.audio.push(AudioSource::new("multimedia", SourceKind::Media));
        }
        cfg.validate()?;
        Ok(cfg)
    }

    /// Escribe a un temporal y lo renombra: un corte de luz nunca deja el archivo a medias.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(self).map_err(io::Error::other)?)?;
        fs::rename(&tmp, path)
    }

    pub fn validate(&self) -> Result<(), String> {
        let mut combos = Vec::new();
        for k in self.hotkeys.keys() {
            let c = parse_hotkey(k)?;
            if combos.contains(&c) {
                return Err(format!("el atajo «{k}» está repetido"));
            }
            combos.push(c);
        }
        for name in std::iter::once(&self.collection).chain(self.collections.keys()) {
            if name.is_empty() || name.contains(char::is_whitespace) {
                return Err(format!("nombre de colección no válido: «{name}» (sin espacios)"));
            }
        }
        if self.collections.contains_key(&self.collection) {
            return Err(format!("la colección «{}» está repetida", self.collection));
        }
        for c in &self.chat {
            c.validate()?;
        }
        for (i, a) in self.automations.iter().enumerate() {
            a.validate()?;
            if self.automations[..i].iter().any(|b| b.name == a.name) {
                return Err(format!("hay dos automatizaciones «{}»", a.name));
            }
        }
        if self.transition_ms > MAX_TRANSITION_MS {
            return Err(format!("transición de {} ms: el máximo es {MAX_TRANSITION_MS}", self.transition_ms));
        }
        let v = &self.video;
        if !(1..=240).contains(&v.fps) {
            return Err(format!("FPS no válidos: {} (1–240)", v.fps));
        }
        if !(500..=50_000).contains(&v.kbps) {
            return Err(format!("bitrate no válido: {} kbps (500–50000)", v.kbps));
        }
        if !(0.0..=MAX_VOLUME).contains(&self.master_volume) {
            return Err(format!("volumen maestro fuera de rango: {} (0–{MAX_VOLUME})", self.master_volume));
        }
        for (i, a) in self.audio.iter().enumerate() {
            if !(0.0..=MAX_VOLUME).contains(&a.volume) {
                return Err(format!("volumen de {} fuera de rango: {} (0–{MAX_VOLUME})", a.id, a.volume));
            }
            if !(-1.0..=1.0).contains(&a.balance) {
                return Err(format!("balance de {} fuera de rango: {} (-1–1)", a.id, a.balance));
            }
            if let Some(c) = a.muted_on.iter().find(|c| !self.is_output(c)) {
                return Err(format!("{} se silencia en «{c}», que no es ningún lienzo ni destino", a.id));
            }
            if a.delay_ms > MAX_DELAY_MS {
                return Err(format!("retraso de {} fuera de rango: {} ms (0–{MAX_DELAY_MS})", a.id, a.delay_ms));
            }
            for f in &a.filters {
                f.validate().map_err(|e| format!("filtro de {}: {e}", a.id))?;
            }
            if self.audio[..i].iter().any(|b| b.id == a.id) {
                return Err(format!("fuente de audio repetida: {}", a.id));
            }
        }
        for (i, d) in self.destinations.iter().enumerate() {
            if self.destinations[..i].iter().any(|e| e.id == d.id) || self.canvases.iter().any(|c| c.id == d.id) {
                return Err(format!("id de destino repetido (o igual a un lienzo): {}", d.id));
            }
            if !self.canvases.iter().any(|c| c.id == d.canvas) {
                return Err(format!("el destino {} usa el lienzo «{}», que no existe", d.id, d.canvas));
            }
            if !(d.url.starts_with("env:") || d.url.starts_with("clave:") || d.url.starts_with("rtmp://") || d.url.starts_with("rtmps://") || is_recording(&d.url)) {
                return Err(format!("el destino {} necesita una url rtmp://, rtmps://, clave:NOMBRE (cifrada desde el panel Destinos), env:NOMBRE o un archivo .mkv o .mp4", d.id));
            }
            if d.replay_seconds > 0 && !d.url.to_lowercase().ends_with(".mkv") {
                return Err(format!("el replay {} necesita un archivo .mkv", d.id));
            }
            if let Some(k) = d.kbps
                && !(500..=50_000).contains(&k)
            {
                return Err(format!("el bitrate de {} debe ir de 500 a 50000 kbps", d.id));
            }
            if let Some(f) = d.fps
                && !(1..=240).contains(&f)
            {
                return Err(format!("{}: fps de 1 a 240 (con más que el lienzo se usan los del lienzo)", d.id));
            }
            let canvas_h = self.canvases.iter().find(|c| c.id == d.canvas).map_or(0, |c| c.height);
            if let Some(h) = d.height
                && (h % 2 != 0 || h < 240 || h > canvas_h)
            {
                return Err(format!("{}: altura par entre 240 y la del lienzo ({canvas_h})", d.id));
            }
            if d.delay_seconds > 0 && is_recording(&d.url) {
                return Err(format!("{}: el delay es para emisiones; una grabación no lo necesita", d.id));
            }
            if d.delay_seconds > MAX_DELAY_SECONDS {
                return Err(format!("el delay de {} es como mucho {MAX_DELAY_SECONDS} s", d.id));
            }
            if d.replay_seconds > MAX_REPLAY_SECONDS {
                return Err(format!("el replay {} guarda como mucho {MAX_REPLAY_SECONDS} s", d.id));
            }
        }
        if self.canvases.is_empty() {
            return Err("hace falta al menos un lienzo".into());
        }
        for (i, c) in self.canvases.iter().enumerate() {
            if self.canvases[..i].iter().any(|d| d.id == c.id) {
                return Err(format!("lienzo repetido: {}", c.id));
            }
            // pares (NV12) y dentro de lo que codifica H.264 por hardware
            if !(64..=4096).contains(&c.width) || !(64..=4096).contains(&c.height) || c.width % 2 != 0 || c.height % 2 != 0 {
                return Err(format!("lienzo {}: tamaño no válido {}x{} (pares, 64–4096)", c.id, c.width, c.height));
            }
            parse_color(&c.background).map_err(|e| format!("lienzo {}: {e}", c.id))?;
        }
        if self.scenes.is_empty() {
            return Err("hace falta al menos una escena".into());
        }
        for (i, sc) in self.scenes.iter().enumerate() {
            // los comandos separan por espacios: un nombre con espacios no se podría escribir
            if sc.id.is_empty() || sc.id.chars().any(char::is_whitespace) {
                return Err(format!("nombre de escena no válido: «{}» (sin espacios)", sc.id));
            }
            if self.scenes[..i].iter().any(|o| o.id == sc.id) {
                return Err(format!("escena repetida: {}", sc.id));
            }
            for (canvas, layers) in &sc.layers {
                let at = |e: String| format!("escena {}, lienzo {canvas}: {e}", sc.id);
                if !self.canvases.iter().any(|c| &c.id == canvas) {
                    return Err(at("ese lienzo no existe".into()));
                }
                for l in layers {
                    l.validate().map_err(at)?;
                }
            }
        }
        self.scene(&self.active_scene)?;
        Ok(())
    }

    /// La capa nº `layer` (de abajo arriba) del lienzo `canvas` en la escena `scene`.
    pub fn layer_mut(&mut self, scene: &str, canvas: &str, layer: usize) -> Result<&mut Layer, String> {
        self.scene(scene)?;
        self.scenes
            .iter_mut()
            .find(|s| s.id == scene)
            .and_then(|s| s.layers.get_mut(canvas))
            .and_then(|v| v.get_mut(layer))
            .ok_or(format!("la escena «{scene}» no tiene capa {layer} en el lienzo «{canvas}»"))
    }

    pub fn scene(&self, id: &str) -> Result<&Scene, String> {
        self.scenes.iter().find(|s| s.id == id).ok_or_else(|| {
            let ids: Vec<&str> = self.scenes.iter().map(|s| s.id.as_str()).collect();
            format!("no existe la escena «{id}» (hay: {})", ids.join(", "))
        })
    }

    /// Un lienzo o un destino: lo que acepta `muted_on`.
    pub fn is_output(&self, id: &str) -> bool {
        self.canvases.iter().any(|c| c.id == id) || self.destinations.iter().any(|d| d.id == id)
    }

    pub fn source_mut(&mut self, id: &str) -> Result<&mut AudioSource, String> {
        self.audio.iter_mut().find(|a| a.id == id).ok_or_else(|| format!("no existe la fuente de audio «{id}»"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("msa-test-{}-{name}.json", std::process::id()))
    }

    #[test]
    fn missing_file_gives_defaults_and_roundtrips() {
        let p = tmp("roundtrip");
        let _ = fs::remove_file(&p);
        let mut c = Config::load(&p).unwrap();
        assert_eq!(c, Config::default());
        c.audio[1].volume = 0.5;
        c.save(&p).unwrap();
        assert_eq!(Config::load(&p).unwrap(), c);
        fs::remove_file(&p).unwrap();
    }

    #[test]
    fn rejects_bad_files() {
        let p = tmp("bad");
        fs::write(&p, r#"{"version": 99}"#).unwrap();
        assert!(Config::load(&p).unwrap_err().contains("más nueva"));
        fs::write(&p, r#"{"version": 1, "video": {"fps": 0}}"#).unwrap();
        assert!(Config::load(&p).unwrap_err().contains("FPS"));
        fs::write(&p, "{no es json").unwrap();
        assert!(Config::load(&p).is_err());
        fs::remove_file(&p).unwrap();
    }

    #[test]
    fn parses_colors() {
        assert_eq!(parse_color("#FF0000").unwrap(), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(parse_color("#00000080").unwrap()[3], 128.0 / 255.0);
        assert!(parse_color("rojo").is_err() && parse_color("#12345").is_err() && parse_color("#GG0000").is_err());
    }

    /// Un archivo v1 (capas dentro de cada lienzo) se migra a una escena «principal».
    #[test]
    fn migrates_v1_layers_to_a_scene() {
        let p = tmp("layers");
        fs::write(
            &p,
            r##"{"version": 1, "canvases": [{"id": "v", "width": 1080, "height": 1920, "background": "#101010", "layers": [
                {"source": {"type": "game"}},
                {"source": {"type": "text", "text": "hola"}, "rect": {"x": 0, "y": 0, "w": 1080, "h": 300}, "opacity": 0.8}
            ]}]}"##,
        )
        .unwrap();
        let c = Config::load(&p).unwrap();
        assert_eq!((c.version, c.active_scene.as_str(), c.scenes.len()), (2, "principal", 1));
        let l = &c.scenes[0].layers["v"][1];
        assert!(matches!(&l.source, Visual::Text { size, font, .. } if *size == 64.0 && font == "Segoe UI"));
        assert_eq!((l.rect.unwrap().h, l.opacity), (300, 0.8));
        fs::write(&p, r##"{"version": 1, "canvases": [{"id": "v", "width": 1081, "height": 1920, "background": "#101010", "layers": []}]}"##).unwrap();
        assert!(Config::load(&p).unwrap_err().contains("tamaño no válido"));
        fs::remove_file(&p).unwrap();
    }

    #[test]
    fn parses_hotkeys() {
        assert_eq!(parse_hotkey("Ctrl+Alt+R"), Ok((3, b'R' as u32)));
        assert_eq!(parse_hotkey("ctrl + shift + 1"), Ok((6, b'1' as u32)));
        assert_eq!(parse_hotkey("F9"), Ok((0, 0x78)));
        assert_eq!(parse_hotkey("Alt+Num5"), Ok((1, 0x65)));
        assert!(parse_hotkey("M").is_err(), "una letra sola se comería la tecla en el juego");
        assert!(parse_hotkey("Ctrl+").is_err());
        assert!(parse_hotkey("Ctrl+A+B").is_err());
        assert!(parse_hotkey("Ctrl+Flecha").is_err());
        let mut c = Config::sample();
        c.hotkeys.insert("alt+ctrl+r".into(), "guardar".into());
        assert!(c.validate().unwrap_err().contains("repetido"));
    }

    #[test]
    fn validates_destinations() {
        let d = |id: &str, canvas: &str, url: &str| Destination { id: id.into(), canvas: canvas.into(), url: url.into(), enabled: true, replay_seconds: 0, delay_seconds: 0, kbps: None, height: None, fps: None };
        let mut c = Config::sample();
        c.destinations = vec![d("twitch", "horizontal", "env:TWITCH"), d("tiktok", "vertical", "clave:tiktok")];
        c.validate().unwrap();
        c.audio[0].muted_on = vec!["tiktok".into()];
        c.validate().unwrap();
        c.destinations.push(Destination { replay_seconds: 30, ..d("replay", "horizontal", "grabaciones/jugada.mkv") });
        c.validate().unwrap();
        c.destinations.push(Destination { delay_seconds: 120, ..d("kick", "horizontal", "env:KICK") });
        c.validate().unwrap();
        c.destinations.push(Destination { kbps: Some(4000), height: Some(720), fps: Some(30), ..d("yt", "horizontal", "env:YT") });
        c.validate().unwrap();
        for bad in [Destination { kbps: Some(100), ..d("b1", "horizontal", "env:B") }, Destination { fps: Some(300), ..d("b2", "horizontal", "env:B") }, Destination { height: Some(721), ..d("b3", "horizontal", "env:B") }, Destination { height: Some(1440), ..d("b4", "horizontal", "env:B") }, Destination { delay_seconds: 10, ..d("r4", "horizontal", "b.mkv") }, Destination { delay_seconds: 601, ..d("r5", "horizontal", "env:X") }, Destination { replay_seconds: 30, ..d("r2", "horizontal", "env:R") }, Destination { replay_seconds: 601, ..d("r3", "horizontal", "a.mkv") }, d("twitch", "horizontal", "env:OTRA"), d("yt", "cuadrado", "env:YT"), d("yt", "horizontal", "http://x"), d("vertical", "vertical", "env:V")] {
            let mut c2 = c.clone();
            c2.destinations.push(bad.clone());
            assert!(c2.validate().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn validates_scenes() {
        let mut c = Config { active_scene: "no-existe".into(), ..Config::sample() };
        assert!(c.validate().unwrap_err().contains("hay: jugando, pausa"));
        c.active_scene = "pausa".into();
        c.validate().unwrap();
        c.scenes[0].layers.insert("cuadrado".into(), vec![]);
        assert!(c.validate().unwrap_err().contains("ese lienzo no existe"));
    }

    #[test]
    fn web_urls_are_masked_and_validated() {
        assert_eq!(mask_url("https://streamelements.com/overlay/abc123/SECRETO"), "https://streamelements.com/…");
        assert_eq!(mask_url("https://streamlabs.com/alert-box/v3/TOKEN?x=1"), "https://streamlabs.com/…");
        assert_eq!(mask_url("https://example.com/"), "https://example.com");
        assert_eq!(mask_url("sin-esquema"), "…");
        let l = |url: &str, w| Layer { source: Visual::Web { url: url.into(), width: w, height: 1080 }, rect: None, opacity: 1.0, crop: None, rotation: 0.0, flip: false, locked: false, hidden: false, color: None, key: None, frame: None, stretch: false, name: None };
        assert!(l("https://streamelements.com/overlay/x", 1920).validate().is_ok());
        assert!(l("javascript:alert(1)", 1920).validate().is_err());
        assert!(l("https://x.com/a", 8000).validate().is_err());
        let e = l("ftp://x.com/SECRETO", 1920).validate().unwrap_err();
        assert!(!e.contains("SECRETO"), "el error no enseña el token: {e}");
    }

    #[test]
    fn partial_file_fills_defaults() {
        let p = tmp("partial");
        fs::write(&p, r#"{"version": 1, "video": {"kbps": 8000}}"#).unwrap();
        let c = Config::load(&p).unwrap();
        assert_eq!((c.video.kbps, c.video.fps, c.audio.len()), (8000, 60, 4));
        fs::remove_file(&p).unwrap();
    }

    #[test]
    fn old_configs_get_the_alerts_source() {
        let p = tmp("sin-alertas");
        fs::write(&p, r#"{"version": 2, "audio": [{"id": "escritorio", "kind": "DesktopOutput", "volume": 0.5, "muted": false}]}"#).unwrap();
        let c = Config::load(&p).unwrap();
        assert_eq!(c.audio.iter().map(|a| (a.id.as_str(), &a.kind)).collect::<Vec<_>>(), [("escritorio", &SourceKind::DesktopOutput), ("alertas", &SourceKind::Web), ("multimedia", &SourceKind::Media)]);
        assert_eq!(c.audio[0].volume, 0.5, "lo que había no cambia");
        fs::remove_file(&p).unwrap();
    }
}

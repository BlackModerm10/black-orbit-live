//! Configuración persistente, versionada (RNF-24) y guardada de forma atómica (RNF-19).

use std::{collections::BTreeMap, fs, io, path::Path};

use serde::{Deserialize, Serialize};

/// Súbelo cuando cambie el formato y añade el paso de migración en `Config::load`.
pub const CONFIG_VERSION: u32 = 2;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    /// La cámara ya se lee del derecho: hasta diciembre de 2026 salía boca abajo y se compensaba girando su capa
    /// unos 180°, giro que se quita una vez al cargar. Sin el dato (archivo viejo) es `false`.
    #[serde(default)]
    pub webcam_upright: bool,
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
    /// Vídeo del stinger o imagen en escala de grises del barrido luma (TRA-05, TRA-06).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub transition_file: String,
    /// Stinger: ms del vídeo en los que se cambia de escena por debajo.
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub transition_cut_ms: u32,
    /// Barrido luma: suavizado del borde, 0–1.
    #[serde(skip_serializing_if = "is_zero")]
    pub transition_softness: f32,
    /// Chats que se leen en el panel de chat (CHA-01).
    pub chat: Vec<ChatChannel>,
    /// Palabras que resaltan un mensaje del chat (CHA-07), además del nombre de los canales propios.
    pub chat_highlight: Vec<String>,
    /// Puerto del servidor local del chat en pantalla (CHA-15): `http://127.0.0.1:<puerto>/chat`; 0 = apagado.
    /// Se lee al abrir la app.
    pub chat_overlay_port: u16,
    /// Automatizaciones (MAC-*): cuando pasa algo, una lista de comandos.
    pub automations: Vec<Automation>,
    /// Colección de escenas en uso (ESC-03): `scenes` y `active_scene` son las suyas.
    pub collection: String,
    /// Las demás colecciones guardadas: nombre → (escenas, escena activa).
    pub collections: BTreeMap<String, (Vec<Scene>, String)>,
    /// Escena de respaldo (SEG-13): en directo, si se pierde la captura de la escena al aire, se pasa a esta
    /// y se vuelve sola cuando la captura regresa.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_scene: Option<String>,
    /// Al iniciar la transmisión se inician también las grabaciones, y se paran al detenerla (GRA-14).
    pub record_with_stream: bool,
    /// Contadores de los textos dinámicos (`{contador:nombre}`), que cambia el comando `contador` (FUE-24).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub counters: BTreeMap<String, i64>,
    /// Límite de subida total de las emisiones en kbps (MUL-15); 0 = sin límite. Si la suma lo pasa, se baja
    /// antes el bitrate de los destinos de menos prioridad.
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub upload_kbps: u32,
    /// Grupos de destinos (MUL-20): nombre → ids de los destinos encendidos («Solo Twitch», «Todo»).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub dest_groups: BTreeMap<String, Vec<String>>,
    /// Perfiles de delay (DEL-10): nombre → segundos («Torneo 120 s» → 120), aplicables a varios destinos.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub delay_profiles: BTreeMap<String, u32>,
}

pub const MAX_TRANSITION_MS: u32 = 5000;

/// Un chat que se lee sin iniciar sesión: Twitch o Kick.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ChatChannel {
    pub platform: String,
    pub channel: String,
}

impl ChatChannel {
    /// El nombre de canal va tal cual al servidor de chat: solo letras, números y «_» (como los usuarios de Twitch;
    /// en Kick también «-»).
    pub fn validate(&self) -> Result<(), String> {
        let dash = self.platform == "kick";
        let ok = (self.platform == "twitch" || dash)
            && (1..=25).contains(&self.channel.len())
            && self.channel.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || (dash && c == '-'));
        if ok { Ok(()) } else { Err(format!("chat no válido: {} «{}» (twitch o kick; canal: letras, números y _)", self.platform, self.channel)) }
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
    /// Un destino conecta, cae o reintenta (MAC-08); `dest` vacío = cualquiera.
    DestConnected {
        #[serde(default)]
        dest: String,
    },
    DestDown {
        #[serde(default)]
        dest: String,
    },
    DestReconnecting {
        #[serde(default)]
        dest: String,
    },
    /// CPU o GPU (3D) de todo el equipo por encima de `percent` durante `secs` seguidos (MAC-10).
    CpuAbove { percent: u32, secs: u32 },
    GpuAbove { percent: u32, secs: u32 },
    /// Los FPS del motor bajan de `fps`.
    FpsBelow { fps: u32 },
    RecordingStarts,
    RecordingEnds,
    ReplaySaved,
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
            "conecta" => Trigger::DestConnected { dest: rest.into() },
            "cae" => Trigger::DestDown { dest: rest.into() },
            "reconecta" => Trigger::DestReconnecting { dest: rest.into() },
            "cpu-alta" | "gpu-alta" => {
                let mut w = rest.split_whitespace().map(|v| v.trim_end_matches(['%', 's']).parse::<u32>().ok());
                let (Some(Some(percent)), Some(Some(secs)), None) = (w.next(), w.next(), w.next()) else { return Err(format!("uso: {word} <%, 1–100> <segundos, 1–3600>")) };
                if !(1..=100).contains(&percent) || !(1..=3600).contains(&secs) {
                    return Err(format!("uso: {word} <%, 1–100> <segundos, 1–3600>"));
                }
                if word == "cpu-alta" { Trigger::CpuAbove { percent, secs } } else { Trigger::GpuAbove { percent, secs } }
            }
            "fps-bajo" => Trigger::FpsBelow { fps: rest.parse().ok().filter(|f| (1..=240).contains(f)).ok_or("uso: fps-bajo <FPS, 1–240>")? },
            "empieza-grabacion" => Trigger::RecordingStarts,
            "termina-grabacion" => Trigger::RecordingEnds,
            "replay-guardado" => Trigger::ReplaySaved,
            _ => return Err(format!("no sé cuándo es «{text}»: abre, cierra o activa <programa>, empieza-directo, termina-directo, cada <minutos>, conecta, cae o reconecta [destino], cpu-alta o gpu-alta <%> <s>, fps-bajo <FPS>, empieza-grabacion, termina-grabacion o replay-guardado")),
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
            Trigger::DestConnected { dest } => format!("conecta {dest}").trim_end().into(),
            Trigger::DestDown { dest } => format!("cae {dest}").trim_end().into(),
            Trigger::DestReconnecting { dest } => format!("reconecta {dest}").trim_end().into(),
            Trigger::CpuAbove { percent, secs } => format!("cpu-alta {percent} {secs}"),
            Trigger::GpuAbove { percent, secs } => format!("gpu-alta {percent} {secs}"),
            Trigger::FpsBelow { fps } => format!("fps-bajo {fps}"),
            Trigger::RecordingStarts => "empieza-grabacion".into(),
            Trigger::RecordingEnds => "termina-grabacion".into(),
            Trigger::ReplaySaved => "replay-guardado".into(),
        }
    }
}

/// Condición sobre el estado para que una automatización salte (MAC-06, 07): «en-directo y no escena pausa»,
/// «(abierto osu!.exe o delante osu!.exe) y hora 18:00-23:30». «y» va antes que «o», como en las matemáticas.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case", tag = "si")]
pub enum Cond {
    And { all: Vec<Cond> },
    Or { any: Vec<Cond> },
    Not { not: Box<Cond> },
    /// El programa está abierto.
    Running { app: String },
    /// Su ventana está en primer plano.
    Focused { app: String },
    Live,
    Recording,
    Scene { scene: String },
    /// Entre dos horas «HH:MM» (si `to` < `from`, cruza la medianoche).
    Time { from: String, to: String },
}

/// «18:30» → minutos desde medianoche.
pub fn parse_hhmm(t: &str) -> Option<u32> {
    let (h, m) = t.split_once(':')?;
    let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
    (h < 24 && m < 60 && t.len() <= 5).then_some(h * 60 + m)
}

impl Cond {
    pub fn parse(text: &str) -> Result<Cond, String> {
        let padded = text.replace('(', " ( ").replace(')', " ) ");
        let toks: Vec<&str> = padded.split_whitespace().collect();
        let mut i = 0;
        let c = Self::or(&toks, &mut i)?;
        if i < toks.len() {
            return Err(format!("condición: sobra «{}»", toks[i..].join(" ")));
        }
        Ok(c)
    }

    fn or(t: &[&str], i: &mut usize) -> Result<Cond, String> {
        let mut v = vec![Self::and(t, i)?];
        while t.get(*i) == Some(&"o") {
            *i += 1;
            v.push(Self::and(t, i)?);
        }
        Ok(if v.len() == 1 { v.remove(0) } else { Cond::Or { any: v } })
    }

    fn and(t: &[&str], i: &mut usize) -> Result<Cond, String> {
        let mut v = vec![Self::unary(t, i)?];
        while t.get(*i) == Some(&"y") {
            *i += 1;
            v.push(Self::unary(t, i)?);
        }
        Ok(if v.len() == 1 { v.remove(0) } else { Cond::And { all: v } })
    }

    fn unary(t: &[&str], i: &mut usize) -> Result<Cond, String> {
        const USE: &str = "condición: abierto <programa>, delante <programa>, en-directo, grabando, escena <escena> u hora <HH:MM>-<HH:MM>, con y, o, no y paréntesis";
        let word = *t.get(*i).ok_or(USE)?;
        *i += 1;
        let arg = |i: &mut usize| {
            let a = t.get(*i).filter(|a| !matches!(**a, "y" | "o" | "(" | ")")).ok_or(USE)?;
            *i += 1;
            Ok::<String, String>(a.to_string())
        };
        Ok(match word {
            "no" => Cond::Not { not: Box::new(Self::unary(t, i)?) },
            "(" => {
                let c = Self::or(t, i)?;
                if t.get(*i) != Some(&")") {
                    return Err("condición: falta «)»".into());
                }
                *i += 1;
                c
            }
            "abierto" => Cond::Running { app: arg(i)? },
            "delante" => Cond::Focused { app: arg(i)? },
            "escena" => Cond::Scene { scene: arg(i)? },
            "hora" => {
                let a = arg(i)?;
                let (from, to) = a.split_once('-').filter(|(f, t)| parse_hhmm(f).is_some() && parse_hhmm(t).is_some()).ok_or("uso: hora <HH:MM>-<HH:MM>, p. ej. hora 22:00-02:00")?;
                Cond::Time { from: from.into(), to: to.into() }
            }
            "en-directo" => Cond::Live,
            "grabando" => Cond::Recording,
            _ => return Err(format!("no entiendo «{word}»; {USE}")),
        })
    }

    /// Lo contrario de `parse`.
    pub fn text(&self) -> String {
        let wrap = |c: &Cond| if matches!(c, Cond::And { .. } | Cond::Or { .. }) { format!("({})", c.text()) } else { c.text() };
        match self {
            Cond::And { all } => all.iter().map(|c| if matches!(c, Cond::Or { .. }) { wrap(c) } else { c.text() }).collect::<Vec<_>>().join(" y "),
            Cond::Or { any } => any.iter().map(Cond::text).collect::<Vec<_>>().join(" o "),
            Cond::Not { not } => format!("no {}", wrap(not)),
            Cond::Running { app } => format!("abierto {app}"),
            Cond::Focused { app } => format!("delante {app}"),
            Cond::Scene { scene } => format!("escena {scene}"),
            Cond::Time { from, to } => format!("hora {from}-{to}"),
            Cond::Live => "en-directo".into(),
            Cond::Recording => "grabando".into(),
        }
    }

    /// Evalúa Y/O/NO; `atom` dice si se cumple cada condición simple.
    pub fn eval(&self, atom: &dyn Fn(&Cond) -> bool) -> bool {
        match self {
            Cond::And { all } => all.iter().all(|c| c.eval(atom)),
            Cond::Or { any } => any.iter().any(|c| c.eval(atom)),
            Cond::Not { not } => !not.eval(atom),
            a => atom(a),
        }
    }

    /// Si alguna condición simple cumple `f` (para no recorrer los procesos si nadie los pide).
    pub fn mentions(&self, f: &dyn Fn(&Cond) -> bool) -> bool {
        match self {
            Cond::And { all } => all.iter().any(|c| c.mentions(f)),
            Cond::Or { any } => any.iter().any(|c| c.mentions(f)),
            Cond::Not { not } => not.mentions(f),
            a => f(a),
        }
    }

    /// `Time`: si `minute` (desde medianoche) está dentro; el resto, falso.
    pub fn time_matches(&self, minute: u32) -> bool {
        let Cond::Time { from, to } = self else { return false };
        let (Some(f), Some(t)) = (parse_hhmm(from), parse_hhmm(to)) else { return false };
        if f <= t { (f..=t).contains(&minute) } else { minute >= f || minute <= t }
    }
}

/// Una automatización: cuando pasa `when`, se ejecutan `actions` en orden (comandos de consola y «esperar <s>»).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Automation {
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub when: Trigger,
    /// Además del evento, el estado tiene que cumplir esto (MAC-06, 07); sin ella, basta el evento.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conditions: Option<Cond>,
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
        // la vuelta por el texto comprueba lo mismo que al escribirla (horas, porcentajes…)
        if let Some(c) = &self.conditions {
            Cond::parse(&c.text()).map_err(|e| format!("«{}»: {e}", self.name))?;
        }
        Trigger::parse(&self.when.text()).map(drop)
    }
}

/// Archivo de automatizaciones para compartir (MAC-11): la lista tal cual, en JSON.
pub fn automations_to_json(list: &[Automation]) -> String {
    serde_json::to_string_pretty(list).unwrap_or_default()
}

/// Lee un archivo de `automations_to_json` y comprueba la forma de cada una.
pub fn automations_from_json(text: &str) -> Result<Vec<Automation>, String> {
    let list: Vec<Automation> = serde_json::from_str(text).map_err(|e| format!("no es un archivo de automatizaciones: {e}"))?;
    for a in &list {
        a.validate()?;
    }
    Ok(list)
}

/// Tipo de transición entre escenas (TRA-03).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TransitionKind {
    /// Sin transición (como 0 ms).
    Cut,
    /// La nueva aparece encima de la anterior.
    #[default]
    Fade,
    /// La nueva entra desde la derecha empujando a la anterior.
    Slide,
    /// La nueva se descubre de izquierda a derecha.
    Wipe,
    /// Un vídeo por encima; la escena cambia por debajo en el punto de corte (TRA-05).
    Stinger,
    /// Barrido guiado por una imagen en escala de grises: lo oscuro cambia antes (TRA-06).
    Luma,
    /// Las capas que están en las dos escenas viajan a su sitio nuevo; las demás funden (TRA-09).
    Move,
}

impl TransitionKind {
    pub const ALL: [TransitionKind; 7] =
        [TransitionKind::Cut, TransitionKind::Fade, TransitionKind::Slide, TransitionKind::Wipe, TransitionKind::Stinger, TransitionKind::Luma, TransitionKind::Move];

    /// Nombre en los comandos y en la ventana.
    pub fn name(self) -> &'static str {
        match self {
            TransitionKind::Cut => "corte",
            TransitionKind::Fade => "fundido",
            TransitionKind::Slide => "deslizar",
            TransitionKind::Wipe => "barrido",
            TransitionKind::Stinger => "stinger",
            TransitionKind::Luma => "luma",
            TransitionKind::Move => "movimiento",
        }
    }

    /// Necesita un archivo: el vídeo del stinger o la imagen del luma.
    pub fn uses_file(self) -> bool {
        matches!(self, TransitionKind::Stinger | TransitionKind::Luma)
    }

    pub fn named(name: &str) -> Option<TransitionKind> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }
}

/// Una transición propia de una escena (ESC-07) o de un lienzo (TRA-10). Sin `file`, usa el vídeo o la imagen
/// (con su punto de corte y suavizado) de la transición general.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Transition {
    pub kind: TransitionKind,
    pub ms: u32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file: String,
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub cut_ms: u32,
    #[serde(skip_serializing_if = "is_zero")]
    pub softness: f32,
}

impl Transition {
    pub fn validate(&self) -> Result<(), String> {
        if self.ms > MAX_TRANSITION_MS {
            return Err(format!("transición de {} ms: el máximo es {MAX_TRANSITION_MS}", self.ms));
        }
        if !(self.softness.is_finite() && (0.0..=1.0).contains(&self.softness)) {
            return Err(format!("suavizado {} fuera de 0–100 %", self.softness * 100.0));
        }
        if self.cut_ms > MAX_STINGER_MS {
            return Err(format!("punto de corte de {} ms: el máximo es {MAX_STINGER_MS}", self.cut_ms));
        }
        Ok(())
    }

    /// Sin efecto: se cambia de golpe (el stinger dura lo que su vídeo, aunque sean 0 ms).
    pub fn is_cut(&self) -> bool {
        self.kind == TransitionKind::Cut || (self.ms == 0 && self.kind != TransitionKind::Stinger)
    }

    /// «Fundido · 300 ms» para la ventana.
    pub fn label(&self) -> String {
        let name = self.kind.name();
        match self.kind {
            _ if self.is_cut() => "Corte".into(),
            TransitionKind::Stinger if self.ms == 0 => "Stinger".into(),
            _ => format!("{}{} · {} ms", name[..1].to_uppercase(), &name[1..], self.ms),
        }
    }
}

/// Un stinger más largo que esto es un vídeo, no una transición.
pub const MAX_STINGER_MS: u32 = 30_000;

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

/// Códec de vídeo de un destino (SAL-07, SAL-08). HEVC y AV1 solo con codificador por hardware; en emisiones,
/// solo donde el servicio los acepta por Enhanced RTMP (YouTube).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    #[default]
    H264,
    Hevc,
    Av1,
}

impl VideoCodec {
    pub const ALL: [VideoCodec; 3] = [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1];

    /// Nombre en los comandos.
    pub fn name(self) -> &'static str {
        match self {
            VideoCodec::H264 => "h264",
            VideoCodec::Hevc => "hevc",
            VideoCodec::Av1 => "av1",
        }
    }

    /// Nombre para la ventana.
    pub fn label(self) -> &'static str {
        match self {
            VideoCodec::H264 => "H.264",
            VideoCodec::Hevc => "HEVC (H.265)",
            VideoCodec::Av1 => "AV1",
        }
    }

    pub fn named(name: &str) -> Option<VideoCodec> {
        Self::ALL.into_iter().find(|c| c.name() == name.to_lowercase())
    }

    fn is_h264(&self) -> bool {
        *self == VideoCodec::H264
    }
}

/// Prioridad más alta de un destino (MUL-14): con el límite de subida se baja antes el de menos.
pub const MAX_PRIORITY: u8 = 10;

/// Un destino de emisión (Twitch, YouTube, Kick, un servidor propio…).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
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
    /// Grabación (GRA-11): abre un archivo nuevo, en el siguiente fotograma clave, cada tantos minutos o MB
    /// (lo que llegue antes; 0 = sin dividir).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub split_minutes: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub split_mb: u32,
    /// Bitrate adaptativo (MUL-13): baja el bitrate si la red no da abasto. `None` = sí en emisiones, no en grabaciones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adaptive: Option<bool>,
    /// 0–10 (MUL-14): con el límite de subida o sin CPU/GPU se baja o se sugiere parar antes el de menos.
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub priority: u8,
    #[serde(default, skip_serializing_if = "VideoCodec::is_h264")]
    pub codec: VideoCodec,
    /// Al pararlo con delay pendiente (DEL-12): cortar ya en vez de enviar lo que falta.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut_on_stop: bool,
    /// Apagado en el panel Destinos: «Iniciar transmisión» no lo incluye.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}

impl Destination {
    pub fn adaptive_on(&self) -> bool {
        self.adaptive.unwrap_or(!is_recording(&self.url))
    }
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

/// Un día por archivo y 1 TB como mucho; menos de 10 MB serían archivos de pocos segundos.
pub const MAX_SPLIT_MINUTES: u32 = 1440;
pub const SPLIT_MB: std::ops::RangeInclusive<u32> = 10..=1_000_000;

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
    /// Volumen propio de algunas fuentes mientras esta escena está en el aire (MIX-13): fuente → 1.0 = 100 %.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub volumes: BTreeMap<String, f32>,
    /// Carpeta en el panel Escenas (ESC-05); sin ella, la escena va suelta arriba.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Transición al entrar en esta escena (ESC-07); manda sobre la del lienzo y la general.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<Transition>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Video {
    pub fps: u32,
    pub kbps: u32,
    /// El audio va este tiempo por delante en las marcas de tiempo para compensar su retraso (0–300 ms);
    /// se aplica al iniciar cada destino.
    pub audio_lead_ms: u32,
    /// Perfil de rendimiento (GAM-13): FPS de la vista previa, calidad del escalado y bitrate de grabación.
    pub profile: PerfProfile,
}

pub const MAX_AUDIO_LEAD_MS: u32 = 300;

/// Cuánto se lleva la app frente al juego (GAM-13, GAM-14).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PerfProfile {
    /// Máximo rendimiento del juego: vista previa a 10 FPS, escalado rápido y grabación más ligera.
    Rendimiento,
    #[default]
    Equilibrado,
    /// Máxima calidad: escalado de calidad y grabación con más bitrate.
    Calidad,
}

impl PerfProfile {
    pub const ALL: [PerfProfile; 3] = [PerfProfile::Rendimiento, PerfProfile::Equilibrado, PerfProfile::Calidad];

    pub fn name(self) -> &'static str {
        match self {
            PerfProfile::Rendimiento => "rendimiento",
            PerfProfile::Equilibrado => "equilibrado",
            PerfProfile::Calidad => "calidad",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == name)
    }

    /// FPS de la vista previa con el lienzo a `canvas_fps`: la del lienzo (como OBS) hasta 60; a 30 en
    /// rendimiento, que con un PC justo cada copia a la ventana cuenta.
    pub fn preview_fps(self, canvas_fps: u32) -> u32 {
        canvas_fps.clamp(1, if self == PerfProfile::Rendimiento { 30 } else { 60 })
    }

    /// El procesador de vídeo escala pidiendo calidad en vez de velocidad.
    pub fn quality_scaling(self) -> bool {
        self == PerfProfile::Calidad
    }

    /// Bits por píxel y fotograma de una grabación sin bitrate propio, en centésimas.
    pub fn record_bpp(self) -> u64 {
        match self {
            PerfProfile::Rendimiento => 8,
            PerfProfile::Equilibrado => 12,
            PerfProfile::Calidad => 18,
        }
    }
}

/// Un lienzo de salida (16:9, 9:16…). Sus capas las pone cada escena.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Canvas {
    pub id: String,
    pub width: u32,
    pub height: u32,
    /// "#RRGGBB" o "#RRGGBBAA"
    pub background: String,
    /// Transición propia de este lienzo (TRA-10); sin ella, la general.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<Transition>,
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
    /// Rellena `rect` sin deformarse recortando lo que sobra (FVI-08); manda sobre `stretch`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fill: bool,
    /// Los demás filtros de vídeo y el modo de fusión.
    #[serde(default, skip_serializing_if = "VideoFx::is_empty")]
    pub fx: VideoFx,
    /// Nombre propio en la lista de fuentes («Alertas», «Overlay tosu»); sin él se describe por su contenido.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Nombres de los filtros de vídeo que se pueden apagar sin perder sus valores (`filtro … no`).
pub const VIDEO_FILTERS: [&str; 11] = ["color", "croma", "marco", "color-key", "luma", "nitidez", "desenfoque", "pixelado", "desplazar", "lut", "mascara"];

/// Filtros de vídeo de una capa (FVI-04…15, DIN-15, DIN-18). Sin ninguno, la capa se dibuja tal cual.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct VideoFx {
    /// Quitar un color por distancia RGB (FVI-04).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_key: Option<ColorKey>,
    /// Quitar lo muy oscuro o muy claro (FVI-05).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub luma_key: Option<LumaKey>,
    /// Nitidez (máscara de enfoque), 0–1.
    #[serde(skip_serializing_if = "is_zero")]
    pub sharpen: f32,
    /// Radio del desenfoque en píxeles de la fuente, 0–16.
    #[serde(skip_serializing_if = "is_zero")]
    pub blur: f32,
    /// Lado del bloque de pixelado en píxeles de la fuente (0 o 1 = sin), hasta 256.
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub pixelate: u32,
    /// Desplazamiento continuo en píxeles de la fuente por segundo (x, y); la imagen se repite.
    #[serde(skip_serializing_if = "is_zero2")]
    pub scroll: [f32; 2],
    /// LUT .cube aplicada con una intensidad.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lut: Option<Lut>,
    /// Imagen que recorta la capa con su alfa o su luminancia.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mask: Option<Mask>,
    #[serde(skip_serializing_if = "BlendMode::is_normal")]
    pub blend: BlendMode,
    /// Filtros apagados (de `VIDEO_FILTERS`): guardan sus valores pero no se aplican.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub off: Vec<String>,
}

impl VideoFx {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Si el filtro `name` está encendido (tenga o no valores).
    pub fn on(&self, name: &str) -> bool {
        !self.off.iter().any(|o| o == name)
    }

    pub fn validate(&self) -> Result<(), String> {
        let ok = |v: f32, r: std::ops::RangeInclusive<f32>| v.is_finite() && r.contains(&v);
        if let Some(k) = &self.color_key {
            parse_color(&k.color)?;
            if !ok(k.similarity, 0.0..=1.0) || !ok(k.smoothness, 0.0..=1.0) {
                return Err(format!("color key no válido: {k:?}"));
            }
        }
        if let Some(k) = &self.luma_key
            && !(ok(k.min, 0.0..=1.0) && ok(k.max, 0.0..=1.0) && ok(k.smoothness, 0.0..=1.0) && k.min <= k.max)
        {
            return Err(format!("luma key no válido (mín. ≤ máx., 0–1): {k:?}"));
        }
        if !ok(self.sharpen, 0.0..=1.0) {
            return Err(format!("nitidez {} fuera de 0–100 %", self.sharpen * 100.0));
        }
        if !ok(self.blur, 0.0..=MAX_BLUR) {
            return Err(format!("desenfoque {} fuera de 0–{MAX_BLUR} px", self.blur));
        }
        if self.pixelate > 256 {
            return Err(format!("pixelado {} fuera de 0–256 px", self.pixelate));
        }
        if !self.scroll.iter().all(|v| ok(*v, -5000.0..=5000.0)) {
            return Err(format!("desplazamiento {:?} fuera de ±5000 px/s", self.scroll));
        }
        if let Some(l) = &self.lut
            && (l.path.trim().is_empty() || !ok(l.amount, 0.0..=1.0))
        {
            return Err("la LUT necesita un archivo .cube y una intensidad de 0–100 %".into());
        }
        if self.mask.as_ref().is_some_and(|m| m.path.trim().is_empty()) {
            return Err("la máscara necesita una imagen".into());
        }
        if let Some(o) = self.off.iter().find(|o| !VIDEO_FILTERS.contains(&o.as_str())) {
            return Err(format!("filtro desconocido «{o}» (hay: {})", VIDEO_FILTERS.join(", ")));
        }
        Ok(())
    }
}

pub const MAX_BLUR: f32 = 16.0;

/// Color key: color a quitar (#RRGGBB) y similitud y suavizado (0–1) por distancia RGB.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ColorKey {
    pub color: String,
    pub similarity: f32,
    pub smoothness: f32,
}

/// Luma key: se queda lo que tiene la luminancia entre `min` y `max` (0–1), con un borde suave.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct LumaKey {
    pub min: f32,
    pub max: f32,
    pub smoothness: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Lut {
    pub path: String,
    /// 0–1.
    pub amount: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Mask {
    pub path: String,
    /// Recorta por la luminancia de la imagen (blanco = se ve) en vez de por su alfa.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub luma: bool,
}

/// Cómo se mezcla la capa con lo que hay debajo (DIN-15).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum BlendMode {
    #[default]
    Normal,
    Add,
    Multiply,
    Screen,
    Subtract,
    Lighten,
    Darken,
}

impl BlendMode {
    pub const ALL: [BlendMode; 7] = [BlendMode::Normal, BlendMode::Add, BlendMode::Multiply, BlendMode::Screen, BlendMode::Subtract, BlendMode::Lighten, BlendMode::Darken];

    fn is_normal(&self) -> bool {
        *self == BlendMode::Normal
    }

    /// Nombre en los comandos y en la ventana.
    pub fn name(self) -> &'static str {
        match self {
            BlendMode::Normal => "normal",
            BlendMode::Add => "sumar",
            BlendMode::Multiply => "multiplicar",
            BlendMode::Screen => "trama",
            BlendMode::Subtract => "restar",
            BlendMode::Lighten => "aclarar",
            BlendMode::Darken => "oscurecer",
        }
    }

    pub fn named(name: &str) -> Option<BlendMode> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }
}

fn is_zero2(v: &[f32; 2]) -> bool {
    *v == [0.0; 2]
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
    pub(crate) fn validate(&self) -> Result<(), String> {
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
        self.fx.validate()?;
        if let Some(r) = self.rect
            && (r.w <= 0 || r.h <= 0)
        {
            return Err("rect con ancho o alto ≤ 0".into());
        }
        match &self.source {
            Visual::Color { color } => parse_color(color).map(drop),
            Visual::Text { file: Some(f), .. } if f.trim().is_empty() => Err("falta el archivo del texto".into()),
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
            Visual::Media { path, more, .. } if path.trim().is_empty() || more.iter().any(|m| m.trim().is_empty()) => Err("el vídeo necesita un archivo".into()),
            Visual::Slideshow { paths, .. } if paths.is_empty() || paths.iter().any(|p| p.trim().is_empty()) => Err("la presentación necesita una carpeta o imágenes".into()),
            Visual::Slideshow { seconds, .. } if !(1..=3600).contains(seconds) => Err(format!("segundos por imagen fuera de 1–3600: {seconds}")),
            Visual::Window { exe } if exe.trim().is_empty() => Err("la captura de ventana necesita un ejecutable".into()),
            Visual::Display { index } if *index > 15 => Err(format!("no hay pantalla {}", index + 1)),
            Visual::Webcam { mode: Some([w, h, f]), .. } if !(16..=7680).contains(w) || !(16..=4320).contains(h) || !(1..=240).contains(f) => {
                Err(format!("modo de cámara no válido: {w}x{h} a {f} FPS"))
            }
            Visual::Game | Visual::Window { .. } | Visual::Display { .. } | Visual::Webcam { .. } | Visual::Image { .. } | Visual::Media { .. } | Visual::Slideshow { .. } | Visual::Scene { .. } => Ok(()),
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
    /// Una cámara o capturadora (UVC); `device` es parte de su nombre. Sin él, la que usen las demás capas de cámara
    /// (como cuando había una sola abierta a la vez) o, si ninguna dice cuál, la primera (`Config::webcam_device`).
    /// Cada dispositivo distinto se abre una vez y lo comparten sus capas.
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
        /// Volver a empezar al acabar (la lista entera si hay varios); si no, se queda en el último fotograma.
        #[serde(default = "yes")]
        repeat: bool,
        /// Más archivos después de `path` (lista de reproducción, FUE-13).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        more: Vec<String>,
        /// La lista en orden aleatorio.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        shuffle: bool,
    },
    /// Presentación de imágenes (FUE-11): carpetas (sus imágenes por nombre) o archivos, `seconds` cada una.
    Slideshow {
        paths: Vec<String>,
        #[serde(default = "default_slide_seconds")]
        seconds: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        shuffle: bool,
        /// Fundido de un segundo entre imágenes; si no, corte.
        #[serde(default = "yes")]
        fade: bool,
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
        /// Leer el texto de este archivo (.txt) y volver a leerlo cuando cambia (FUE-16); manda sobre `text`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
    },
}

/// Nombre de un contador (`{contador:nombre}`, `contador <nombre> +1`).
pub fn valid_counter(name: &str) -> bool {
    (1..=40).contains(&name.chars().count()) && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

fn default_slide_seconds() -> u32 {
    5
}

/// Extensiones de imagen que lee una presentación (las que abre Windows sin instalar nada más).
const SLIDE_EXTS: [&str; 9] = ["png", "jpg", "jpeg", "bmp", "gif", "webp", "tif", "tiff", "jxr"];

/// Las imágenes de una presentación en orden: cada carpeta aporta las suyas ordenadas por nombre (sin subcarpetas)
/// y cada archivo va tal cual. Una carpeta que no se puede leer no aporta nada.
pub fn slideshow_files(paths: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for p in paths {
        let path = Path::new(p);
        if !path.is_dir() {
            out.push(p.clone());
            continue;
        }
        let mut files: Vec<String> = fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|f| f.is_file() && f.extension().is_some_and(|x| SLIDE_EXTS.iter().any(|e| x.eq_ignore_ascii_case(e))))
            .map(|f| f.to_string_lossy().into_owned())
            .collect();
        files.sort_by_key(|f| f.to_lowercase());
        out.extend(files);
    }
    out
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
    /// Se aplican en orden, antes del volumen (FAU-01..13).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<FilterSlot>,
    /// No sale en el mezclador (MIX-12); sigue sonando y se ajusta desde Ajustes › Audio.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden_in_mixer: bool,
    /// Micrófono concreto (id de Windows del dispositivo); `None` = el predeterminado de Windows, que se sigue si cambia.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

/// Un filtro en la cadena de una fuente: apagado se queda en su sitio con sus valores, pero no actúa (FAU-18).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FilterSlot {
    #[serde(flatten)]
    pub filter: Filter,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
}

fn is_true(v: &bool) -> bool {
    *v
}

impl From<Filter> for FilterSlot {
    fn from(filter: Filter) -> Self {
        Self { filter, enabled: true }
    }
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
    /// Lo contrario del compresor (FAU-04): lo que baja de `threshold_db` se hunde según `ratio`. Una puerta suave.
    Expander {
        #[serde(default = "expander_threshold")]
        threshold_db: f32,
        #[serde(default = "expander_ratio")]
        ratio: f32,
        #[serde(default = "comp_attack")]
        attack_ms: f32,
        #[serde(default = "gate_release")]
        release_ms: f32,
    },
    /// Ecualizador de 3 bandas (FAU-07): graves (estante a 150 Hz), medios (campana a 1 kHz) y agudos (estante a 6 kHz).
    Equalizer {
        #[serde(default)]
        low_db: f32,
        #[serde(default)]
        mid_db: f32,
        #[serde(default)]
        high_db: f32,
    },
    /// Invierte la polaridad (FAU-13): para un micro que se anula con otro.
    InvertPolarity,
    /// Control automático de ganancia (FAU-10): sube o baja poco a poco para que la fuente ronde `target_db` (RMS).
    AutoGain {
        #[serde(default = "agc_target")]
        target_db: f32,
        #[serde(default = "agc_max")]
        max_gain_db: f32,
    },
    /// Baja esta fuente `reduction_db` mientras `source` (p. ej. el micro) pasa de `threshold_db` (FAU-09).
    /// Lo aplica el mezclador, que tiene las dos señales a la vez: no añade retraso.
    Ducking {
        source: String,
        #[serde(default = "duck_threshold")]
        threshold_db: f32,
        #[serde(default = "duck_reduction")]
        reduction_db: f32,
        #[serde(default = "duck_attack")]
        attack_ms: f32,
        #[serde(default = "duck_release")]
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
fn expander_threshold() -> f32 {
    -40.0
}
fn expander_ratio() -> f32 {
    2.0
}
fn agc_target() -> f32 {
    -20.0
}
fn agc_max() -> f32 {
    12.0
}
fn duck_threshold() -> f32 {
    -35.0
}
fn duck_reduction() -> f32 {
    12.0
}
fn duck_attack() -> f32 {
    20.0
}
fn duck_release() -> f32 {
    400.0
}

/// Un valor ajustable de un filtro, para la consola (`filtro-ajustar`) y los deslizadores de la ventana.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilterParam {
    /// Nombre en la consola: `umbral`, `relacion`, `ataque`…
    pub name: &'static str,
    pub value: f32,
    pub min: f32,
    pub max: f32,
    pub unit: &'static str,
}

impl Filter {
    /// Los tipos, por su nombre en la consola.
    pub const KINDS: [&'static str; 10] = ["ganancia", "ruido", "puerta", "compresor", "limitador", "expansor", "ecualizador", "polaridad", "autoganancia", "ducking"];

    /// El filtro de un tipo con sus valores recomendados. El ducking sale sin fuente que lo active.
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
            "expansor" => Filter::Expander { threshold_db: expander_threshold(), ratio: expander_ratio(), attack_ms: comp_attack(), release_ms: gate_release() },
            "ecualizador" => Filter::Equalizer { low_db: 0.0, mid_db: 0.0, high_db: 0.0 },
            "polaridad" => Filter::InvertPolarity,
            "autoganancia" => Filter::AutoGain { target_db: agc_target(), max_gain_db: agc_max() },
            "ducking" => Filter::Ducking { source: String::new(), threshold_db: duck_threshold(), reduction_db: duck_reduction(), attack_ms: duck_attack(), release_ms: duck_release() },
            _ => return Err(format!("filtro desconocido: {name} ({})", Self::KINDS.join(", "))),
        })
    }

    /// Su nombre en la consola (el que acepta `named`).
    pub fn kind(&self) -> &'static str {
        match self {
            Filter::Gain { .. } => "ganancia",
            Filter::NoiseSuppression => "ruido",
            Filter::NoiseGate { .. } => "puerta",
            Filter::Compressor { .. } => "compresor",
            Filter::Limiter { .. } => "limitador",
            Filter::Expander { .. } => "expansor",
            Filter::Equalizer { .. } => "ecualizador",
            Filter::InvertPolarity => "polaridad",
            Filter::AutoGain { .. } => "autoganancia",
            Filter::Ducking { .. } => "ducking",
        }
    }

    /// Nombre para la ventana.
    pub fn title(&self) -> &'static str {
        match self {
            Filter::Gain { .. } => "Ganancia",
            Filter::NoiseSuppression => "Supresión de ruido",
            Filter::NoiseGate { .. } => "Puerta de ruido",
            Filter::Compressor { .. } => "Compresor",
            Filter::Limiter { .. } => "Limitador",
            Filter::Expander { .. } => "Expansor",
            Filter::Equalizer { .. } => "Ecualizador de 3 bandas",
            Filter::InvertPolarity => "Invertir polaridad",
            Filter::AutoGain { .. } => "Ganancia automática",
            Filter::Ducking { .. } => "Bajar con otra fuente (ducking)",
        }
    }

    pub fn same_kind(&self, other: &Filter) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }

    /// Los valores numéricos con su nombre y rango: una sola tabla para validar, la consola y la ventana.
    fn fields_mut(&mut self) -> Vec<(&'static str, &mut f32, f32, f32, &'static str)> {
        const DB: (f32, f32) = (-100.0, 0.0);
        const MS: (f32, f32) = (0.0, 5000.0);
        match self {
            Filter::Gain { db } => vec![("db", db, -30.0, 30.0, "dB")],
            Filter::NoiseSuppression | Filter::InvertPolarity => Vec::new(),
            Filter::NoiseGate { threshold_db, release_ms } => vec![("umbral", threshold_db, DB.0, DB.1, "dB"), ("liberacion", release_ms, MS.0, MS.1, "ms")],
            Filter::Compressor { threshold_db, ratio, attack_ms, release_ms, makeup_db } => vec![
                ("umbral", threshold_db, DB.0, DB.1, "dB"),
                ("relacion", ratio, 1.0, 30.0, ":1"),
                ("ataque", attack_ms, MS.0, MS.1, "ms"),
                ("liberacion", release_ms, MS.0, MS.1, "ms"),
                ("compensacion", makeup_db, 0.0, 30.0, "dB"),
            ],
            Filter::Limiter { threshold_db, release_ms } => vec![("umbral", threshold_db, DB.0, DB.1, "dB"), ("liberacion", release_ms, MS.0, MS.1, "ms")],
            Filter::Expander { threshold_db, ratio, attack_ms, release_ms } => vec![
                ("umbral", threshold_db, DB.0, DB.1, "dB"),
                ("relacion", ratio, 1.0, 10.0, ":1"),
                ("ataque", attack_ms, MS.0, MS.1, "ms"),
                ("liberacion", release_ms, MS.0, MS.1, "ms"),
            ],
            Filter::Equalizer { low_db, mid_db, high_db } => vec![("graves", low_db, -20.0, 20.0, "dB"), ("medios", mid_db, -20.0, 20.0, "dB"), ("agudos", high_db, -20.0, 20.0, "dB")],
            Filter::AutoGain { target_db, max_gain_db } => vec![("objetivo", target_db, -60.0, 0.0, "dB"), ("maximo", max_gain_db, 0.0, 30.0, "dB")],
            Filter::Ducking { threshold_db, reduction_db, attack_ms, release_ms, .. } => vec![
                ("umbral", threshold_db, DB.0, DB.1, "dB"),
                ("reduccion", reduction_db, 0.0, 60.0, "dB"),
                ("ataque", attack_ms, MS.0, MS.1, "ms"),
                ("liberacion", release_ms, MS.0, MS.1, "ms"),
            ],
        }
    }

    pub fn params(&self) -> Vec<FilterParam> {
        self.clone().fields_mut().into_iter().map(|(name, v, min, max, unit)| FilterParam { name, value: *v, min, max, unit }).collect()
    }

    /// Cambia un valor por su nombre (`umbral`, `relacion`…), dentro de su rango.
    pub fn set_param(&mut self, name: &str, value: f32) -> Result<(), String> {
        let kind = self.kind();
        let mut fields = self.fields_mut();
        let names: Vec<&str> = fields.iter().map(|f| f.0).collect();
        let Some((_, v, min, max, unit)) = fields.iter_mut().find(|f| f.0 == name) else {
            return Err(format!("{kind} no tiene «{name}» (tiene: {})", if names.is_empty() { "nada que ajustar".into() } else { names.join(", ") }));
        };
        if !(*min..=*max).contains(&value) {
            return Err(format!("{name} {value} {unit} fuera de {min}–{max}"));
        }
        **v = value;
        Ok(())
    }

    pub fn validate(&self) -> Result<(), String> {
        for p in self.params() {
            if !(p.min..=p.max).contains(&p.value) {
                return Err(format!("{} {}: {} {} fuera de {}–{}", self.kind(), p.name, p.value, p.unit, p.min, p.max));
            }
        }
        Ok(())
    }

    /// Cadenas recomendadas para un micro (FAU-16): `voz`, `diadema`, `condensador` o `ninguno`.
    pub fn preset(name: &str) -> Result<Vec<FilterSlot>, String> {
        let gate = |threshold_db| Filter::NoiseGate { threshold_db, release_ms: gate_release() };
        let eq = |low_db, mid_db, high_db| Filter::Equalizer { low_db, mid_db, high_db };
        let comp = |threshold_db, ratio| Filter::Compressor { threshold_db, ratio, attack_ms: comp_attack(), release_ms: comp_release(), makeup_db: 3.0 };
        let limit = Filter::Limiter { threshold_db: limiter_threshold(), release_ms: comp_release() };
        let chain = match name {
            "voz" => vec![Filter::NoiseSuppression, gate(-45.0), comp(-18.0, 4.0), limit],
            // pegado a la boca: entra flojo y con golpes de aire; se recortan graves y se aclara la voz
            "diadema" => vec![Filter::NoiseSuppression, gate(-50.0), eq(-4.0, 0.0, 2.0), comp(-22.0, 3.0), limit],
            // muy sensible: coge la habitación y el teclado; puerta más alta y menos graves y sibilancia
            "condensador" => vec![Filter::NoiseSuppression, gate(-40.0), eq(-3.0, 1.0, -1.5), comp(-18.0, 3.0), limit],
            "ninguno" => Vec::new(),
            _ => return Err(format!("preset desconocido: {name} (voz, diadema, condensador, ninguno)")),
        };
        Ok(chain.into_iter().map(FilterSlot::from).collect())
    }
}

impl FilterSlot {
    pub fn validate(&self) -> Result<(), String> {
        self.filter.validate()
    }
}

impl AudioSource {
    pub fn new(id: &str, kind: SourceKind) -> Self {
        Self { id: id.into(), kind, volume: 1.0, muted: false, balance: 0.0, mono: false, monitor: false, delay_ms: 0, muted_on: Vec::new(), filters: Vec::new(), hidden_in_mixer: false, device: None }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            webcam_upright: true,
            video: Video::default(),
            audio: vec![
                AudioSource::new("escritorio", SourceKind::DesktopOutput),
                AudioSource::new("mic", SourceKind::Microphone),
                AudioSource::new("alertas", SourceKind::Web),
                AudioSource::new("multimedia", SourceKind::Media),
            ],
            master_volume: 1.0,
            canvases: vec![
                Canvas { id: "horizontal".into(), width: 1920, height: 1080, background: "#000000".into(), transition: None },
                // gris muy oscuro: el hueco de arriba y abajo se distingue del negro del juego
                Canvas { id: "vertical".into(), width: 1080, height: 1920, background: "#0F0F14".into(), transition: None },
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
            transition_file: String::new(),
            transition_cut_ms: 0,
            transition_softness: 0.0,
            chat: Vec::new(),
            chat_highlight: Vec::new(),
            chat_overlay_port: 8787,
            automations: Vec::new(),
            collection: "principal".into(),
            collections: BTreeMap::new(),
            fallback_scene: None,
            record_with_stream: false,
            counters: BTreeMap::new(),
            upload_kbps: 0,
            dest_groups: BTreeMap::new(),
            delay_profiles: BTreeMap::new(),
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
        Self { fps: 60, kbps: 6000, audio_lead_ms: 40, profile: PerfProfile::Equilibrado }
    }
}

impl Layer {
    /// Una capa con esa fuente, a lienzo entero y sin filtros.
    pub fn of(source: Visual) -> Self {
        Self { source, rect: None, opacity: 1.0, crop: None, rotation: 0.0, flip: false, locked: false, hidden: false, color: None, key: None, frame: None, stretch: false, fill: false, fx: VideoFx::default(), name: None }
    }

    pub fn game() -> Self {
        Self { source: Visual::Game, rect: None, opacity: 1.0, crop: None, rotation: 0.0, flip: false, locked: false, hidden: false, color: None, key: None, frame: None, stretch: false, fill: false, fx: VideoFx::default(), name: None }
    }

    pub fn text(text: &str) -> Self {
        let source = Visual::Text { text: text.into(), font: default_font(), size: 96.0, color: white(), bold: true, file: None };
        Self { source, rect: None, opacity: 1.0, crop: None, rotation: 0.0, flip: false, locked: false, hidden: false, color: None, key: None, frame: None, stretch: false, fill: false, fx: VideoFx::default(), name: None }
    }
}

impl Scene {
    /// Las mismas capas en los dos lienzos por defecto.
    fn same_everywhere(id: &str, layers: Vec<Layer>) -> Self {
        let layers = ["horizontal", "vertical"].into_iter().map(|c| (c.to_owned(), layers.clone())).collect();
        Self { id: id.into(), layers, volumes: BTreeMap::new(), folder: None, transition: None }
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
    /// Quita el giro de ~180° con que se compensaba la cámara boca abajo. Girar 180° es voltear en vertical y en
    /// horizontal, así que se pone el espejo al revés: se ve igual que antes, sin la inclinación de girarla a mano.
    fn unflip_webcams(&mut self) {
        for l in self.scenes.iter_mut().flat_map(|s| s.layers.values_mut().flatten()) {
            if matches!(l.source, Visual::Webcam { .. }) && (l.rotation.abs() - 180.0).abs() <= 10.0 {
                l.rotation = 0.0;
                l.flip = !l.flip;
            }
        }
        self.webcam_upright = true;
    }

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
        if !cfg.webcam_upright {
            cfg.unflip_webcams();
        }
        // configuraciones anteriores a las capas web: sin esta fuente las alertas no se oirían en el directo
        if !cfg.audio.iter().any(|a| a.kind == SourceKind::Web) && !cfg.audio.iter().any(|a| a.id == "alertas") {
            cfg.audio.push(AudioSource::new("alertas", SourceKind::Web));
        }
        // igual con los vídeos de archivo: sin ella no sonarían
        if !cfg.audio.iter().any(|a| a.kind == SourceKind::Media) && !cfg.audio.iter().any(|a| a.id == "multimedia") {
            cfg.audio.push(AudioSource::new("multimedia", SourceKind::Media));
        }
        // un destino o lienzo borrado a mano en el archivo: la fuente deja de nombrarlo en vez de impedir abrir la app
        let stale: Vec<(usize, String)> = cfg.audio.iter().enumerate().flat_map(|(i, a)| a.muted_on.iter().filter(|m| !cfg.is_output(m)).map(move |m| (i, m.clone()))).collect();
        for (i, m) in stale {
            cfg.audio[i].muted_on.retain(|x| *x != m);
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
        self.general_transition().validate()?;
        for t in self.scenes.iter().flat_map(|s| &s.transition).chain(self.canvases.iter().flat_map(|c| &c.transition)) {
            t.validate()?;
        }
        let v = &self.video;
        if !(1..=240).contains(&v.fps) {
            return Err(format!("FPS no válidos: {} (1–240)", v.fps));
        }
        if !(500..=50_000).contains(&v.kbps) {
            return Err(format!("bitrate no válido: {} kbps (500–50000)", v.kbps));
        }
        if v.audio_lead_ms > MAX_AUDIO_LEAD_MS {
            return Err(format!("adelanto del audio de {} ms: el máximo es {MAX_AUDIO_LEAD_MS}", v.audio_lead_ms));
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
            self.check_ducking(&a.id, &a.filters)?;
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
            if (d.split_minutes > 0 || d.split_mb > 0) && (!is_recording(&d.url) || d.replay_seconds > 0) {
                return Err(format!("{}: dividir en archivos es para grabaciones (no emisiones ni replay)", d.id));
            }
            if d.split_minutes > MAX_SPLIT_MINUTES || (d.split_mb > 0 && !SPLIT_MB.contains(&d.split_mb)) {
                return Err(format!("{}: dividir cada 1–{MAX_SPLIT_MINUTES} min o {}–{} MB", d.id, SPLIT_MB.start(), SPLIT_MB.end()));
            }
            if d.priority > MAX_PRIORITY {
                return Err(format!("{}: prioridad de 0 a {MAX_PRIORITY}", d.id));
            }
        }
        if self.upload_kbps != 0 && !(500..=1_000_000).contains(&self.upload_kbps) {
            return Err(format!("límite de subida no válido: {} kbps (500–1000000, 0 = sin límite)", self.upload_kbps));
        }
        for name in self.dest_groups.keys().chain(self.delay_profiles.keys()) {
            if name.trim().is_empty() || name.trim() != name || name.chars().count() > 40 {
                return Err(format!("nombre no válido: «{name}» (1–40 caracteres, sin espacios al principio ni al final)"));
            }
        }
        if let Some((name, s)) = self.delay_profiles.iter().find(|(_, s)| **s > MAX_DELAY_SECONDS) {
            return Err(format!("el perfil de delay «{name}» tiene {s} s: el máximo es {MAX_DELAY_SECONDS}"));
        }
        if self.canvases.is_empty() {
            return Err("hace falta al menos un lienzo".into());
        }
        if let Some(n) = self.counters.keys().find(|n| !valid_counter(n)) {
            return Err(format!("nombre de contador no válido: «{n}» (letras, números, «_» o «-», hasta 40)"));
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
            if let Some((a, v)) = sc.volumes.iter().find(|(_, v)| !(0.0..=MAX_VOLUME).contains(*v)) {
                return Err(format!("escena {}: volumen de {a} fuera de rango: {v} (0–{MAX_VOLUME})", sc.id));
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

    /// La transición general, la de Ajustes.
    pub fn general_transition(&self) -> Transition {
        Transition { kind: self.transition_kind, ms: self.transition_ms, file: self.transition_file.clone(), cut_ms: self.transition_cut_ms, softness: self.transition_softness }
    }

    /// La transición al entrar en `scene` en el lienzo `canvas`: la de la escena, si no la del lienzo, si no la general.
    pub fn transition(&self, scene: &str, canvas: &str) -> Transition {
        let own = self.scenes.iter().find(|s| s.id == scene).and_then(|s| s.transition.as_ref());
        let own = own.or_else(|| self.canvases.iter().find(|c| c.id == canvas).and_then(|c| c.transition.as_ref()));
        self.with_general_file(own.cloned().unwrap_or_else(|| self.general_transition()))
    }

    /// Una transición sin archivo toma el vídeo o la imagen de la general (con su corte y suavizado).
    pub fn with_general_file(&self, mut t: Transition) -> Transition {
        if t.file.is_empty() {
            (t.file, t.cut_ms, t.softness) = (self.transition_file.clone(), self.transition_cut_ms, self.transition_softness);
        }
        t
    }

    /// La cámara de una capa de webcam: la suya o, sin ella, la primera que diga alguna capa de cámara (la que se
    /// abría para todas cuando había una sola); `None` = la primera que dé Windows.
    pub fn webcam_device(&self, device: &Option<String>) -> Option<String> {
        device.clone().or_else(|| {
            self.scenes.iter().flat_map(|s| s.layers.values().flatten()).find_map(|l| match &l.source {
                Visual::Webcam { device: Some(d), .. } => Some(d.clone()),
                _ => None,
            })
        })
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

    /// El ducking de `id` lo tiene que activar otra fuente que exista.
    pub fn check_ducking(&self, id: &str, filters: &[FilterSlot]) -> Result<(), String> {
        for f in filters {
            if let Filter::Ducking { source, .. } = &f.filter {
                if source == id {
                    return Err(format!("el ducking de {id} no puede depender de sí misma"));
                }
                if !self.audio.iter().any(|a| &a.id == source) {
                    return Err(format!("el ducking de {id} depende de «{source}», que no es ninguna fuente de audio"));
                }
            }
        }
        Ok(())
    }

    /// El volumen de una fuente con la escena activa: el propio de la escena si lo tiene (MIX-13).
    pub fn volume_now(&self, a: &AudioSource) -> f32 {
        self.scene(&self.active_scene).ok().and_then(|s| s.volumes.get(&a.id).copied()).unwrap_or(a.volume)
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
    fn a_deleted_destination_in_the_file_does_not_block_loading() {
        let mut cfg = Config::sample();
        cfg.audio[0].muted_on = vec!["borrado".into(), "vertical".into()];
        let p = tmp("silencio-huerfano");
        fs::write(&p, serde_json::to_string(&cfg).unwrap()).unwrap();
        assert!(cfg.validate().is_err());
        assert_eq!(Config::load(&p).unwrap().audio[0].muted_on, ["vertical"]);
        let _ = fs::remove_file(p);
    }

    #[test]
    fn slideshow_lists_folder_images_by_name_then_files() {
        let dir = std::env::temp_dir().join(format!("msa-test-{}-pase", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        for f in ["b.PNG", "a.jpg", "notas.txt", "sub/c.png"] {
            fs::write(dir.join(f), b"x").unwrap();
        }
        let d = dir.to_string_lossy().into_owned();
        let got = slideshow_files(&[d.clone(), "C:/suelta.png".into()]);
        let names: Vec<_> = got.iter().map(|p| Path::new(p).file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["a.jpg", "b.PNG", "suelta.png"], "sin el .txt ni la subcarpeta");
        fs::remove_dir_all(&dir).unwrap();
        // una presentación se valida y sus valores por defecto llegan
        let l: Layer = serde_json::from_str(&format!(r#"{{"source": {{"type": "slideshow", "paths": [{}]}}}}"#, serde_json::to_string(&d).unwrap())).unwrap();
        assert_eq!(l.source, Visual::Slideshow { paths: vec![d], seconds: 5, shuffle: false, fade: true });
        l.validate().unwrap();
    }

    #[test]
    fn old_webcam_layers_use_the_camera_chosen_before() {
        // antes había una sola cámara para todas: la de la primera capa que la decía
        let mut c = Config::sample();
        let cam = |device: Option<&str>| Layer { source: Visual::Webcam { device: device.map(String::from), mode: None }, ..Layer::game() };
        let old: Layer = serde_json::from_str(r#"{"source": {"type": "webcam"}}"#).unwrap();
        assert_eq!(old.source, cam(None).source);
        c.scenes[0].layers.get_mut("horizontal").unwrap().push(old);
        assert_eq!(c.webcam_device(&None), None, "ninguna dice cuál: la primera de Windows");
        c.scenes[1].layers.get_mut("vertical").unwrap().push(cam(Some("Elgato HD60 X")));
        assert_eq!(c.webcam_device(&None).as_deref(), Some("Elgato HD60 X"));
        assert_eq!(c.webcam_device(&Some("Trust".into())).as_deref(), Some("Trust"));
        // y los textos y vídeos de antes siguen leyéndose
        let t: Visual = serde_json::from_str(r#"{"type": "text", "text": "hola"}"#).unwrap();
        assert!(matches!(t, Visual::Text { file: None, .. }));
        let m: Visual = serde_json::from_str(r#"{"type": "media", "path": "a.mp4"}"#).unwrap();
        assert_eq!(m, Visual::Media { path: "a.mp4".into(), repeat: true, more: vec![], shuffle: false });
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
    fn filters_roundtrip_with_enabled_flag() {
        for k in Filter::KINDS {
            let f = Filter::named(k).unwrap();
            assert_eq!(f.kind(), k);
            f.validate().unwrap();
        }
        // lo de antes (sin `enabled`) se lee encendido y encendido no se escribe
        let old: Vec<FilterSlot> = serde_json::from_str(r#"[{"type":"noise_suppression"},{"type":"gain","db":3.0}]"#).unwrap();
        assert!(old.iter().all(|f| f.enabled) && old[1].filter == Filter::Gain { db: 3.0 });
        assert_eq!(serde_json::to_string(&old[0]).unwrap(), r#"{"type":"noise_suppression"}"#);
        let off = FilterSlot { filter: Filter::named("ecualizador").unwrap(), enabled: false };
        let text = serde_json::to_string(&off).unwrap();
        assert!(text.contains(r#""enabled":false"#), "{text}");
        assert_eq!(serde_json::from_str::<FilterSlot>(&text).unwrap(), off);
        let mut comp = Filter::named("compresor").unwrap();
        comp.set_param("relacion", 8.0).unwrap();
        assert!(matches!(comp, Filter::Compressor { ratio: 8.0, .. }));
        assert!(comp.set_param("relacion", 99.0).is_err() && comp.set_param("graves", 1.0).is_err());
        for p in ["voz", "diadema", "condensador", "ninguno"] {
            assert!(Filter::preset(p).unwrap().iter().all(|f| f.validate().is_ok()));
        }
        assert!(Filter::preset("otro").is_err());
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

    /// Una cámara girada ~180° (la compensación de cuando salía boca abajo) se endereza una sola vez.
    #[test]
    fn unflips_old_webcam_rotation_once() {
        let p = tmp("camara");
        let mut c = Config::default();
        let cam = |rotation: f32| Layer { source: Visual::Webcam { device: None, mode: None }, rotation, ..Layer::game() };
        c.scenes[0].layers.insert("horizontal".into(), vec![cam(-179.7), cam(45.0), Layer { rotation: 180.0, ..Layer::game() }]);
        c.webcam_upright = false;
        c.save(&p).unwrap();
        let c = Config::load(&p).unwrap();
        let l = &c.scenes[0].layers["horizontal"];
        assert_eq!((l[0].rotation, l[0].flip), (0.0, true));
        assert_eq!((l[1].rotation, l[1].flip), (45.0, false), "otro giro es del usuario");
        assert_eq!(l[2].rotation, 180.0, "solo las cámaras");
        assert!(c.webcam_upright);
        // ya migrada: girarla otra vez es cosa del usuario
        let mut c = c;
        c.scenes[0].layers.get_mut("horizontal").unwrap()[0].rotation = 180.0;
        c.save(&p).unwrap();
        assert_eq!(Config::load(&p).unwrap().scenes[0].layers["horizontal"][0].rotation, 180.0);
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
        let d = |id: &str, canvas: &str, url: &str| Destination { id: id.into(), canvas: canvas.into(), url: url.into(), enabled: true, replay_seconds: 0, delay_seconds: 0, kbps: None, height: None, fps: None, split_minutes: 0, split_mb: 0, ..Default::default() };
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
    fn transition_priority_scene_then_canvas_then_general() {
        let mut cfg = Config { transition_file: "general.mp4".into(), transition_cut_ms: 500, ..Config::default() };
        let scene = cfg.scenes[0].id.clone();
        assert_eq!(cfg.transition(&scene, "vertical"), cfg.general_transition());
        cfg.canvases[1].transition = Some(Transition { kind: TransitionKind::Stinger, ms: 0, ..Default::default() });
        let t = cfg.transition(&scene, "vertical");
        assert_eq!((t.kind, t.file.as_str(), t.cut_ms), (TransitionKind::Stinger, "general.mp4", 500), "sin archivo, el de la general");
        assert_eq!(cfg.transition(&scene, "horizontal").kind, TransitionKind::Fade);
        cfg.scenes[0].transition = Some(Transition { kind: TransitionKind::Luma, ms: 900, file: "barrido.png".into(), ..Default::default() });
        for canvas in ["horizontal", "vertical"] {
            let t = cfg.transition(&scene, canvas);
            assert_eq!((t.kind, t.ms, t.file.as_str(), t.cut_ms), (TransitionKind::Luma, 900, "barrido.png", 0));
        }
        assert!(!cfg.transition(&scene, "vertical").is_cut());
        assert!(Transition { kind: TransitionKind::Fade, ms: 0, ..Default::default() }.is_cut());
        assert!(!Transition { kind: TransitionKind::Stinger, ms: 0, ..Default::default() }.is_cut());
        cfg.validate().unwrap();
        cfg.scenes[0].transition.as_mut().unwrap().ms = MAX_TRANSITION_MS + 1;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn web_urls_are_masked_and_validated() {
        assert_eq!(mask_url("https://streamelements.com/overlay/abc123/SECRETO"), "https://streamelements.com/…");
        assert_eq!(mask_url("https://streamlabs.com/alert-box/v3/TOKEN?x=1"), "https://streamlabs.com/…");
        assert_eq!(mask_url("https://example.com/"), "https://example.com");
        assert_eq!(mask_url("sin-esquema"), "…");
        let l = |url: &str, w| Layer { source: Visual::Web { url: url.into(), width: w, height: 1080 }, rect: None, opacity: 1.0, crop: None, rotation: 0.0, flip: false, locked: false, hidden: false, color: None, key: None, frame: None, stretch: false, fill: false, fx: VideoFx::default(), name: None };
        assert!(l("https://streamelements.com/overlay/x", 1920).validate().is_ok());
        assert!(l("javascript:alert(1)", 1920).validate().is_err());
        assert!(l("https://x.com/a", 8000).validate().is_err());
        let e = l("ftp://x.com/SECRETO", 1920).validate().unwrap_err();
        assert!(!e.contains("SECRETO"), "el error no enseña el token: {e}");
    }

    #[test]
    fn validates_video_filters_and_keeps_old_layers() {
        let ok = VideoFx {
            color_key: Some(ColorKey { color: "#00FF00".into(), similarity: 0.3, smoothness: 0.1 }),
            luma_key: Some(LumaKey { min: 0.1, max: 0.9, smoothness: 0.05 }),
            sharpen: 0.5,
            blur: 4.0,
            pixelate: 8,
            scroll: [30.0, -10.0],
            lut: Some(Lut { path: "a.cube".into(), amount: 0.7 }),
            mask: Some(Mask { path: "m.png".into(), luma: true }),
            blend: BlendMode::Screen,
            off: vec!["croma".into()],
        };
        ok.validate().unwrap();
        for bad in [
            VideoFx { luma_key: Some(LumaKey { min: 0.8, max: 0.2, smoothness: 0.0 }), ..ok.clone() },
            VideoFx { blur: 17.0, ..ok.clone() },
            VideoFx { sharpen: f32::NAN, ..ok.clone() },
            VideoFx { pixelate: 300, ..ok.clone() },
            VideoFx { scroll: [9000.0, 0.0], ..ok.clone() },
            VideoFx { lut: Some(Lut { path: " ".into(), amount: 0.5 }), ..ok.clone() },
            VideoFx { color_key: Some(ColorKey { color: "verde".into(), similarity: 0.3, smoothness: 0.1 }), ..ok.clone() },
            VideoFx { off: vec!["otro".into()], ..ok.clone() },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
        assert!(!ok.on("croma") && ok.on("lut"));
        assert_eq!(BlendMode::named("trama"), Some(BlendMode::Screen));
        // una capa de antes no lleva `fx` ni `fill`, y una sin filtros tampoco los escribe
        let l: Layer = serde_json::from_str(r#"{"source": {"type": "game"}}"#).unwrap();
        assert!(l.fx.is_empty() && !l.fill);
        let json = serde_json::to_string(&l).unwrap();
        assert!(!json.contains("fx") && !json.contains("fill"), "{json}");
        let l2 = Layer { fx: ok.clone(), ..l };
        let back: Layer = serde_json::from_str(&serde_json::to_string(&l2).unwrap()).unwrap();
        assert_eq!(back.fx, ok);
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

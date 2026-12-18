//! Codificadores y destinos (emisiones, grabaciones, replay): crearlos, ponerlos al día con la configuración,
//! repartir el bitrate y la mezcla de cada uno.

use super::*;

/// Un lienzo con sus capas (16:9, 9:16…) y sus codificadores: uno por cada combinación de ajustes que piden
/// sus destinos (SAL-20: los destinos iguales comparten codificador).
pub(super) struct Lane {
    pub(super) label: String,
    pub(super) canvas: Texture,
    pub(super) background: [f32; 4],
    /// (id de escena, capas de este lienzo en esa escena)
    pub(super) scenes: Vec<(String, Vec<PreparedLayer>)>,
    pub(super) encs: Vec<Enc>,
    /// Lienzos de paso del fundido (escena saliente, entrante); se crean con el primer cambio de escena.
    pub(super) fade: Option<(Texture, Texture)>,
    /// Dónde se dibujó cada capa visible de la escena activa (número en la lista, rectángulo y la parte de la
    /// fuente que se ve), para el editor.
    pub(super) drawn: Vec<(usize, RECT, RECT)>,
    /// Modo estudio: la escena que se prepara sin salir al aire, y dónde se dibujó cada capa suya.
    pub(super) studio: Option<Texture>,
    pub(super) studio_drawn: Vec<(usize, RECT, RECT)>,
}

/// Escalado + NV12 + H.264 (o HEVC/AV1) con unos ajustes concretos.
pub(super) struct Enc {
    pub(super) size: (u32, u32),
    pub(super) fps: u32,
    /// Bitrate pedido (el del perfil): con él se buscan los destinos iguales.
    pub(super) kbps: u32,
    /// El códec que se pidió (si la GPU no lo tiene, `enc.codec` es H.264): con él se buscan los destinos iguales.
    pub(super) asked: VideoCodec,
    /// Bitrate puesto ahora en el codificador (MUL-13/15) y por qué es menor que `kbps`.
    pub(super) applied: u32,
    pub(super) why: Option<&'static str>,
    pub(super) conv: Nv12Converter,
    pub(super) ring: Vec<ID3D11Texture2D>,
    pub(super) enc: H264Encoder,
    pub(super) frames: u64,
    /// Parámetros del codificador (SPS/PPS, VPS en HEVC, sequence header en AV1): un destino que empieza a mitad
    /// los necesita antes de su primer clave.
    pub(super) header: Vec<u8>,
    /// De grabaciones: no se comparte con emisiones, que el bitrate adaptativo bajaría también a la grabación.
    pub(super) recording: bool,
}

impl Enc {
    pub(super) fn new(device: &ID3D11Device, size: (u32, u32), fps: u32, kbps: u32, codec: VideoCodec, quality: bool) -> Result<Self, Box<dyn std::error::Error>> {
        let (w, h) = size;
        let busy = |e: windows::core::Error| format!("no se pudo crear el codificador {w}x{h} {fps} FPS {kbps} kbps ({}): la GPU admite pocos a la vez; iguala los ajustes de algunos destinos", e.message());
        let enc = match H264Encoder::with_codec(device, w, h, fps, kbps, codec) {
            Ok(e) => e,
            // sin codificador de ese códec: se avisa y va en H.264
            Err(e) if codec != VideoCodec::H264 => {
                warn!("{}: {}; se usa H.264", codec.label(), e.message());
                H264Encoder::new(device, w, h, fps, kbps).map_err(busy)?
            }
            Err(e) => return Err(busy(e).into()),
        };
        Ok(Self {
            size,
            fps,
            kbps,
            asked: codec,
            applied: kbps,
            why: None,
            // el procesador de vídeo escala del tamaño del lienzo al de salida en la misma pasada
            conv: Nv12Converter::new(device, w, h, quality)?,
            ring: (0..RING).map(|_| create_nv12(device, w, h)).collect::<Result<_, _>>()?,
            enc,
            frames: 0,
            header: Vec::new(),
            recording: false,
        })
    }
}

/// Tamaño de salida con la altura `h`, manteniendo la proporción del lienzo (anchura par).
pub(super) fn scaled(canvas: (u32, u32), h: u32) -> (u32, u32) {
    let w = (canvas.0 as u64 * h as u64 / canvas.1 as u64) as u32;
    (w + w % 2, h)
}

impl Lane {
    pub(super) fn new(
        device: &ID3D11Device,
        c: &msa_core::Canvas,
        scenes: &[msa_core::Scene],
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let (label, w, h) = (c.id.clone(), c.width, c.height);
        // todas las escenas se preparan al arrancar: cambiar de escena en directo es instantáneo
        // shortcut: las imágenes de todas las escenas ocupan memoria de vídeo a la vez; cargar bajo demanda si pesa
        let scenes = scenes
            .iter()
            .map(|sc| {
                let layers = sc.layers.get(&c.id).map_or(&[][..], |v| v);
                Ok((sc.id.clone(), prepare_layers(device, &label, (w, h), layers)?))
            })
            .collect::<Result<_, Box<dyn std::error::Error>>>()?;
        Ok(Self {
            canvas: Texture::new(device, w, h)?,
            background: parse_color(&c.background)?,
            scenes,
            encs: Vec::new(),
            fade: None,
            drawn: Vec::new(),
            studio: None,
            studio_drawn: Vec::new(),
            label,
        })
    }
}

/// Reparte un paquete del codificador `enc` del lienzo `lane` a sus destinos; guarda el SPS/PPS para los que
/// empiecen más tarde.
pub(super) fn fan_out(p: &Packet, codec: VideoCodec, (lane, enc): (usize, usize), header: &mut Vec<u8>, dests: &mut [Dest]) {
    if header.is_empty() && p.keyframe {
        *header = output::video::param_sets(codec, p.data);
    }
    for d in dests.iter_mut().filter(|d| d.lane == lane && d.enc == enc) {
        d.video(p, header);
    }
}

/// Un destino: la imagen de un lienzo, su propia mezcla de audio (MIX-16) y su hilo de envío.
pub(super) struct Dest {
    pub(super) id: String,
    pub(super) lane: usize,
    /// Su codificador dentro del lienzo.
    pub(super) enc: usize,
    pub(super) url: String,
    pub(super) shown: String,
    pub(super) out: Option<Output>,
    /// Sus salidas del mezclador: la primera es su mezcla; en una grabación sigue una por fuente (MIX-15).
    pub(super) outs: std::ops::Range<usize>,
    /// Nombre de cada pista de audio.
    pub(super) track_names: Vec<String>,
    pub(super) aacs: Vec<AacEncoder>,
    /// Instante (ms de emisión) en que arrancó: sus marcas de tiempo empiezan en 0 ahí.
    pub(super) start_ms: u64,
    pub(super) audio_frames: Vec<u64>,
    pub(super) got_key: bool,
    pub(super) audio_peak: u16,
    pub(super) minute_bytes: u64,
    /// Contadores de las salidas ya paradas (un destino puede pararse y volver a iniciarse).
    pub(super) done: Stats,
    /// El usuario lo quiere emitiendo: si cae se reintenta solo (MUL-12).
    pub(super) wanted: bool,
    /// > 0: Replay Buffer de estos segundos (en memoria hasta `guardar`).
    pub(super) replay_secs: u32,
    pub(super) saves: u32,
    /// > 0: se emite con este retraso.
    pub(super) delay_secs: u32,
    /// kbps del último segundo, conexiones perdidas y desde cuándo está conectado.
    pub(super) kbps_now: f64,
    pub(super) last_bytes: u64,
    pub(super) reconnects: u32,
    pub(super) up_since: Option<Instant>,
    /// Reintentos seguidos sin llegar a conectar, y cuándo toca el siguiente.
    pub(super) retries: u32,
    pub(super) retry_at: Option<Instant>,
    /// Lienzo, perfil (kbps, altura, fps) y códec con que se preparó: si cambian se rehace (emitiendo, se
    /// reconecta con el nuevo).
    pub(super) made_with: (String, Option<u32>, Option<u32>, Option<u32>, VideoCodec),
    /// Bitrate adaptativo (MUL-13; None = apagado), prioridad (MUL-14) y si al pararlo se corta el delay (DEL-12).
    pub(super) adaptive: Option<dest::Adaptive>,
    pub(super) priority: u8,
    pub(super) cut_on_stop: bool,
    /// Descartes hasta el último segundo (para ver si hubo nuevos).
    pub(super) last_dropped: u64,
    /// Grabación: dividir cada (minutos, MB), 0 = no; se aplica al iniciarla.
    pub(super) split: (u32, u32),
    /// Grabación en pausa (GRA-07).
    pub(super) paused: bool,
    /// La inició «Iniciar transmisión» (GRA-14): se para con la última emisión.
    pub(super) with_stream: bool,
    /// El audio va este tiempo por delante (`video.audio_lead_ms`): compensa la cola anti-tirones, el retardo
    /// del AAC y la latencia de la captura (medido +37 y +40 ms en GTX 1660 Super con `revisar … sincro`).
    pub(super) lead_ms: u64,
}

/// Las líneas de `estado`: motor, sistema y una por destino (en su orden).
pub(super) fn status_lines(last_sec: &Second, late: u32, gpu: &Mutex<Option<stats::Gpu>>, dests: &[Dest], lanes: &[Lane]) -> Vec<String> {
    let mut out = Vec::new();
    let (ws, _) = memory_mb();
    let g = gpu.lock().unwrap().map_or("sin datos".into(), |g| {
        let temp = g.temp_c.map_or("temperatura no disponible".into(), |t| format!("temperatura (zona ACPI) {t:.0} °C"));
        format!("3D {:.0} %, codificador {:.0} % | {temp}", g.render, g.encode)
    });
    // GAM-10: ritmo del juego medido por la captura
    let pace = last_sec.pacing.map_or(String::new(), |p| format!(", 1 % low {:.0}, variación {:.1} ms{}", p.low1, p.jitter_ms, if p.irregular() { " ⚠ irregular" } else { "" }));
    out.push(format!(
        "motor: {} FPS (juego {} FPS{pace}), {} tarde (total {late}), composición + codificación {:.1} ms de media, peor {:.1} ms",
        last_sec.ticks,
        last_sec.captured,
        last_sec.late,
        last_sec.busy.as_secs_f64() * 1000.0 / last_sec.ticks.max(1) as f64,
        last_sec.worst.as_secs_f64() * 1000.0
    ));
    let vram = last_sec.vram_mb.map_or(String::new(), |v| format!(" | VRAM de la app {v:.0} MB"));
    out.push(format!("sistema: GPU (todo el equipo) {g} | CPU del equipo {:.0} %, de la app {:.1} % de un núcleo | RAM {ws:.0} MB{vram}", last_sec.sys_cpu, last_sec.cpu));
    for d in dests {
        let e = &lanes[d.lane].encs[d.enc];
        let s = d.stats();
        let up = d.up_since.map_or(String::new(), |t| {
            let secs = t.elapsed().as_secs();
            format!(" {}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
        });
        let codec = if e.enc.codec == VideoCodec::H264 { String::new() } else { format!(" {}", e.enc.codec.name().to_uppercase()) };
        let mut line = format!("{} ({} {}x{} {} FPS{codec}) → {}: {}{up}", d.id, lanes[d.lane].label, e.size.0, e.size.1, e.fps, d.shown, d.state());
        if d.out.is_some() && d.replay_secs == 0 {
            line += &format!(", {:.0} kbps, {} descartados", d.kbps_now, s.dropped);
            if let Some(why) = e.why {
                line += &format!(", bajado a {} kbps {why}", e.applied);
            }
        }
        if d.reconnects > 0 {
            line += &format!(", {} reconexiones", d.reconnects);
        }
        if d.records()
            && let Some(free) = stats::disk_free(&d.shown)
        {
            line += &format!(", disco libre {:.0} GB", free as f64 / (1u64 << 30) as f64);
            if d.kbps_now > 0.0 {
                line += &format!(" (~{:.0} min)", d.minutes_left(free));
            }
        }
        out.push(line);
    }
    // STA-16: lo enviado a las plataformas en esta sesión (sin las grabaciones); va al final, tras una línea por destino
    let sent: u64 = dests.iter().filter(|d| !d.records()).map(|d| d.stats().bytes).sum();
    if sent > 0 {
        out.push(format!("enviado a las plataformas: {:.1} MB", sent as f64 / 1e6));
    }
    out
}

/// Un segundo del reloj, para `estado` y los avisos.
#[derive(Default)]
pub(super) struct Second {
    pub(super) ticks: u32,
    pub(super) late: u32,
    pub(super) busy: Duration,
    pub(super) worst: Duration,
    /// CPU de la app en % de un núcleo.
    pub(super) cpu: f64,
    /// CPU de todo el equipo en % y memoria de vídeo de la app en MB (si Windows la da).
    pub(super) sys_cpu: f64,
    pub(super) vram_mb: Option<f64>,
    /// Fotogramas nuevos del juego (WGC solo entrega cuando la imagen cambia, como mucho uno por refresco del monitor).
    pub(super) captured: u32,
    /// Ritmo de los fotogramas del juego en los últimos 5 s (GAM-10).
    pub(super) pacing: Option<stats::Pacing>,
}

/// Espera antes del reintento n: 2, 4, 8, 16 y luego 30 s.
pub(super) fn backoff(retries: u32) -> Duration {
    Duration::from_secs((2u64 << retries.min(4)).min(30))
}

impl Dest {
    pub(super) fn new(id: String, lane: usize, url: String, outs: std::ops::Range<usize>, track_names: Vec<String>) -> Self {
        let shown = if url.starts_with("rtmp") { mask_key(&url) } else { url.clone() };
        Self { id, lane, enc: 0, url, shown, out: None, outs, track_names, aacs: Vec::new(), start_ms: 0, audio_frames: Vec::new(), got_key: false, audio_peak: 0, minute_bytes: 0, done: Stats::default(), wanted: false, replay_secs: 0, saves: 0, delay_secs: 0, kbps_now: 0.0, last_bytes: 0, reconnects: 0, up_since: None, retries: 0, retry_at: None, made_with: Default::default(), adaptive: None, priority: 0, cut_on_stop: false, last_dropped: 0, split: (0, 0), paused: false, with_stream: false, lead_ms: 40 }
    }

    pub(super) fn start(&mut self, lane: &Lane, now_ms: u64) -> Result<(), String> {
        if self.out.is_some() {
            return Err(format!("{} ya está emitiendo", self.id));
        }
        let base = resolve_dest(self.url.clone())?;
        let mut url = base.clone();
        // el replay pone la fecha al guardar: puede guardar muchos archivos en una sesión
        if self.records() {
            // cada grabación en su archivo: nunca se pisa una anterior
            url = dest::dated(&base).map_err(|e| format!("no se pudo crear la carpeta de {base}: {e}"))?;
            self.shown = url.clone();
        }
        let aacs = self.track_names.iter().map(|_| AacEncoder::new(RATE, CHANNELS as u32, AUDIO_KBPS)).collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
        let tracks = aacs.iter().zip(&self.track_names).map(|(a, name)| output::AudioTrack { name: name.clone(), config: a.config().to_vec(), rate: RATE, channels: CHANNELS as u32 }).collect();
        let e = &lane.encs[self.enc];
        let meta = Meta { width: e.size.0, height: e.size.1, fps: e.fps, kbps: e.kbps, audio_rate: RATE, audio_kbps: AUDIO_KBPS, replay_secs: self.replay_secs, delay_secs: self.delay_secs, base, split_minutes: self.split.0, split_mb: self.split.1, codec: e.enc.codec };
        self.out = Some(Output::start(url, self.id.clone(), self.shown.clone(), meta, tracks));
        self.audio_frames = vec![0; aacs.len()];
        (self.aacs, self.start_ms, self.got_key, self.paused) = (aacs, now_ms, false, false);
        Ok(())
    }

    pub(super) fn stop(&mut self, wait: Duration) {
        if let Some(o) = self.out.take() {
            let s = o.stop(wait);
            let d = &mut self.done;
            (d.packets, d.keyframes, d.bytes, d.video_bytes) = (d.packets + s.packets, d.keyframes + s.keyframes, d.bytes + s.bytes, d.video_bytes + s.video_bytes);
            (d.audio_frames, d.dropped) = (d.audio_frames + s.audio_frames, d.dropped + s.dropped);
            d.err = s.err; // solo el de la última conexión: uno que se recuperó no sale como fallido
        }
        self.aacs.clear();
        self.paused = false;
    }

    pub(super) fn stats(&self) -> Stats {
        let mut s = self.done.clone();
        if let Some(o) = &self.out {
            let c = o.stats.lock().unwrap();
            (s.packets, s.keyframes, s.bytes, s.video_bytes) = (s.packets + c.packets, s.keyframes + c.keyframes, s.bytes + c.bytes, s.video_bytes + c.video_bytes);
            (s.audio_frames, s.dropped, s.connected) = (s.audio_frames + c.audio_frames, s.dropped + c.dropped, c.connected);
            s.err = c.err.clone().or(s.err);
        }
        s
    }

    pub(super) fn state(&self) -> String {
        match &self.out {
            None => "parado".into(),
            Some(o) if o.failed() && self.retry_at.is_some() => format!("caído, reintento {} en {} s", self.retries + 1, self.retry_at.unwrap().saturating_duration_since(Instant::now()).as_secs()),
            Some(o) if o.failed() => "caído".into(),
            Some(o) if o.stats.lock().unwrap().connected && self.replay_secs > 0 => format!("últimos {} s en memoria", self.replay_secs),
            Some(o) if o.stats.lock().unwrap().connected && self.records() && self.paused => "en pausa".into(),
            Some(o) if o.stats.lock().unwrap().connected && self.records() => "grabando".into(),
            Some(o) if o.stats.lock().unwrap().connected => if self.delay_secs > 0 { format!("emitiendo con {} s de delay", self.delay_secs) } else { "emitiendo".into() },
            Some(_) if self.delay_secs > 0 => format!("en delay: empieza {} s después de iniciarse", self.delay_secs),
            Some(_) => "conectando".into(),
        }
    }

    /// Bitrate adaptativo, prioridad y «al parar» según la configuración (en marcha, sin reconectar).
    pub(super) fn set_options(&mut self, c: &msa_core::Destination, base_kbps: u32) {
        let on = c.adaptive_on() && self.replay_secs == 0;
        if on != self.adaptive.is_some() || self.adaptive.as_ref().is_some_and(|a| a.base != base_kbps) {
            self.adaptive = on.then(|| dest::Adaptive::new(base_kbps));
        }
        (self.priority, self.cut_on_stop) = (c.priority, c.cut_on_stop);
    }

    /// Una vez por segundo: kbps y tiempo conectado.
    pub(super) fn second(&mut self) {
        let s = self.stats();
        // media móvil: el vídeo llega a golpes (un clave cada 2 s pesa mucho más)
        let now = s.bytes.saturating_sub(self.last_bytes) as f64 * 8.0 / 1000.0;
        self.kbps_now = if self.kbps_now == 0.0 { now } else { self.kbps_now * 0.7 + now * 0.3 };
        self.last_bytes = s.bytes;
        match (s.connected, self.up_since) {
            (true, None) => self.up_since = Some(Instant::now()),
            (false, Some(_)) => (self.up_since, self.kbps_now) = (None, 0.0),
            _ => {}
        }
    }

    /// Para las automatizaciones (MAC-08): parado, conectando, conectado, caido o reconectando.
    pub(super) fn link(&self) -> &'static str {
        match &self.out {
            None => "parado",
            Some(o) if o.failed() => "caido",
            Some(o) if o.stats.lock().unwrap().connected => "conectado",
            Some(_) if self.retries > 0 => "reconectando",
            Some(_) => "conectando",
        }
    }

    /// Graba a disco (no el replay, que solo escribe al guardar).
    pub(super) fn records(&self) -> bool {
        self.replay_secs == 0 && msa_core::is_recording(&self.url)
    }

    /// Minutos de grabación que caben en `free` bytes al ritmo actual.
    pub(super) fn minutes_left(&self, free: u64) -> f64 {
        free as f64 * 8.0 / 1000.0 / self.kbps_now.max(1.0) / 60.0
    }

    /// Una vez por segundo: si cayó y se quiere emitiendo, programa o hace el reintento.
    pub(super) fn watch(&mut self, lane: &Lane, now_ms: u64) {
        let Some(out) = &self.out else { return };
        if !out.failed() {
            if out.stats.lock().unwrap().connected {
                self.retries = 0;
            }
            return;
        }
        if !self.wanted {
            return;
        }
        match self.retry_at {
            None => {
                let wait = backoff(self.retries);
                // un solo aviso por caída, con el motivo (el hilo de envío no avisa por su cuenta)
                let why = out.stats.lock().unwrap().err.clone().unwrap_or_default();
                warn!("{}: caído ({why}); reintento en {} s", self.id, wait.as_secs());
                self.retry_at = Some(Instant::now() + wait);
            }
            Some(t) if Instant::now() >= t => {
                self.stop(Duration::ZERO);
                self.retry_at = None;
                self.retries += 1;
                self.reconnects += 1;
                match self.start(lane, now_ms) {
                    Ok(()) => info!("{}: reconectando (intento {})", self.id, self.retries),
                    Err(e) => warn!("{}: no se pudo reintentar: {e}", self.id),
                }
            }
            Some(_) => {}
        }
    }

    /// Un paquete de vídeo de su lienzo. Antes del primer clave no se manda nada (el receptor no podría decodificar).
    pub(super) fn video(&mut self, p: &Packet, header: &[u8]) {
        let Some(out) = &mut self.out else { return };
        let pts_ms = (p.pts / 10_000) as u64;
        if pts_ms < self.start_ms || (!self.got_key && !p.keyframe) {
            return; // fotogramas codificados antes de iniciar este destino
        }
        let mut data = Vec::with_capacity(header.len() + p.data.len());
        if !self.got_key {
            data.extend_from_slice(header);
            self.got_key = true;
        }
        data.extend_from_slice(p.data);
        out.send(Msg::Video { data, ts_ms: (pts_ms - self.start_ms) as u32, key: p.keyframe });
    }

    /// `pcms`: todas las salidas del mezclador; usa las suyas.
    pub(super) fn audio(&mut self, pcms: &[Vec<i16>]) -> windows::core::Result<()> {
        let Some(out) = &mut self.out else { return Ok(()) };
        if out.failed() {
            return Ok(()); // caído: no gastar CPU en su AAC hasta que se reinicie
        }
        let pcms = &pcms[self.outs.clone()];
        self.audio_peak = pcms[0].iter().map(|s| s.unsigned_abs()).fold(self.audio_peak, u16::max);
        for (track, ((aac, pcm), frames)) in self.aacs.iter_mut().zip(pcms).zip(&mut self.audio_frames).enumerate() {
            aac.encode(pcm, &mut |f| {
                let t = *frames * AAC_FRAME as u64 * 1000 / RATE as u64;
                *frames += 1;
                // los primeros ~40 ms no tienen imagen con la que ir: se descartan
                if let Some(ts) = t.checked_sub(self.lead_ms) {
                    out.send(Msg::Audio { track, data: f.to_vec(), ts_ms: ts as u32 });
                }
            })?;
        }
        Ok(())
    }
}

/// `clave:NOMBRE` → la URL cifrada en secrets/; `env:NOMBRE` → la URL de .env.local; cualquier otra cosa tal cual.
/// Aviso si una URL de emisión no tiene la forma que pide su plataforma (MUL-18). Sin aviso si no se reconoce.
/// Nunca incluye la clave en el texto.
pub fn service_warning(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (app, key) = path.rsplit_once('/').unwrap_or(("", path));
    let host = host.to_lowercase();
    if key.trim().is_empty() {
        return Some("falta la clave al final de la dirección".into());
    }
    let (name, want) = if host.contains("youtube") {
        ("YouTube", "live2")
    } else if host.contains("twitch") || host.contains("contribute.live-video.net") {
        ("Twitch/Kick", "app")
    } else {
        return None;
    };
    (app != want).then(|| format!("{name} espera el servidor …/{want}/ y la clave después; revisa que copiaste el servidor entero"))
}

pub(super) fn resolve_dest(dest: String) -> Result<String, String> {
    if let Some(name) = dest.strip_prefix("clave:") {
        return secret::load(name);
    }
    let Some(name) = dest.strip_prefix("env:") else {
        return Ok(dest);
    };
    let text = std::fs::read_to_string(".env.local")
        .map_err(|e| format!("no puedo leer .env.local en esta carpeta: {e}"))?;
    let url = env_value(&text, name).ok_or(format!("{name} no está en .env.local"))?;
    if url.contains("PEGA_AQUI") {
        return Err(format!(
            "{name} en .env.local todavía tiene la plantilla: pega tu clave"
        ));
    }
    Ok(url)
}

/// La escena donde `repetir` pone el replay recién guardado.
pub(super) const REPLAY_SCENE: &str = "Repetición";

/// Lo que hace `repetir` (REP-07) entre tick y tick: esperar al archivo, ponerlo y volver a la escena de antes.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Replay {
    Idle,
    /// Se pidió guardar el replay: falta que el archivo quede escrito.
    Waiting { prev: String, secs: Option<u32>, at_ms: u64 },
    /// En el aire; `sought`: ya se saltó a los últimos `secs` segundos.
    Playing { prev: String, secs: Option<u32>, at_ms: u64, sought: bool },
}

#[derive(Debug, PartialEq)]
pub(super) enum ReplayDo {
    Nothing,
    /// A la escena de repetición con este archivo.
    Show(String),
    /// Saltar a este ms del vídeo.
    Seek(u64),
    /// Acabó: de vuelta a esta escena.
    Back(String),
    Fail(&'static str),
}

impl Replay {
    /// `active`: la escena al aire; `saved`: el archivo si acaba de escribirse; `media`: posición y duración (ms) del
    /// vídeo de la escena de repetición si está abierto.
    pub(super) fn step(&mut self, active: &str, saved: Option<String>, media: Option<(u64, u64)>, now_ms: u64) -> ReplayDo {
        match std::mem::replace(self, Replay::Idle) {
            Replay::Idle => ReplayDo::Nothing,
            Replay::Waiting { secs, prev, .. } if saved.is_some() => {
                *self = Replay::Playing { prev, secs, at_ms: now_ms, sought: false };
                ReplayDo::Show(saved.unwrap())
            }
            Replay::Waiting { at_ms, .. } if now_ms > at_ms + 20_000 => ReplayDo::Fail("el replay no se guardó en 20 s: no se repite"),
            w @ Replay::Waiting { .. } => {
                *self = w;
                ReplayDo::Nothing
            }
            // se cambió de escena a mano: ya no se vuelve sola
            Replay::Playing { .. } if active != REPLAY_SCENE => ReplayDo::Nothing,
            Replay::Playing { prev, secs, at_ms, sought } => match media {
                // al final (o atascado pasado su final): de vuelta
                Some((pos, dur)) if dur > 0 && (pos + 300 >= dur || now_ms > at_ms + dur + 5_000) => ReplayDo::Back(prev),
                Some((_, dur)) if !sought && secs.is_some_and(|s| (s as u64 * 1000) < dur) => {
                    *self = Replay::Playing { prev, secs, at_ms, sought: true };
                    ReplayDo::Seek(dur - secs.unwrap() as u64 * 1000)
                }
                None if now_ms > at_ms + 10_000 => ReplayDo::Back(prev),
                _ => {
                    *self = Replay::Playing { prev, secs, at_ms, sought };
                    ReplayDo::Nothing
                }
            },
        }
    }
}

/// La escena de repetición con `path`: creada con el vídeo a lienzo entero en cada lienzo si no existe; si existe, sus
/// vídeos pasan a ser ese archivo (lo demás que se le añadiera se queda). Se pone al aire.
pub(super) fn replay_scene(cfg: &Config, path: &str) -> Action {
    let video = || msa_core::Layer::of(Visual::Media { path: path.into(), repeat: false, more: vec![], shuffle: false });
    let mut scenes = cfg.scenes.clone();
    match scenes.iter_mut().find(|s| s.id == REPLAY_SCENE) {
        Some(sc) => {
            for c in &cfg.canvases {
                let layers = sc.layers.entry(c.id.clone()).or_default();
                match layers.iter_mut().find(|l| matches!(l.source, Visual::Media { .. })) {
                    Some(l) => l.source = Visual::Media { path: path.into(), repeat: false, more: vec![], shuffle: false },
                    None => layers.insert(0, video()),
                }
            }
        }
        None => scenes.push(msa_core::Scene { id: REPLAY_SCENE.into(), layers: cfg.canvases.iter().map(|c| (c.id.clone(), vec![video()])).collect(), volumes: Default::default(), folder: None, transition: None }),
    }
    Action::SetScenes { scenes, active: REPLAY_SCENE.into() }
}

/// Comandos de consola → acciones. Es la primera entrada del bus; atajos e interfaz llegarán al mismo `History::apply`.
/// Bitrate de grabación de calidad alta: ~0,12 bits por píxel y fotograma (1080p60 ≈ 15 Mbps, 1080p180 ≈ 45 Mbps).
/// `bpp`: centésimas de bit por píxel y fotograma, según el perfil de rendimiento.
pub(super) fn record_kbps((w, h): (u32, u32), fps: u32, bpp: u64) -> u32 {
    ((w as u64 * h as u64 * fps as u64 * bpp / 100 / 1000) as u32).clamp(6000, 80_000)
}

/// GRA-12: `<archivo>.mkv` → `<archivo>.mp4` al lado, sin recodificar. `progress` recibe el % cada 10 %.
/// Devuelve la ruta del .mp4 y los segundos de vídeo. Nunca pisa un .mp4 que ya exista.
pub(super) fn remux_file(src: &str, mut progress: impl FnMut(u64)) -> Result<(String, f64), String> {
    if !src.to_lowercase().ends_with(".mkv") {
        return Err(format!("{src}: solo se convierten grabaciones .mkv"));
    }
    let file = std::fs::File::open(src).map_err(|e| format!("no se puede abrir {src}: {e}"))?;
    let total = file.metadata().map_or(0, |m| m.len()).max(1);
    let dst = Path::new(src).with_extension("mp4");
    let out = std::fs::OpenOptions::new().write(true).create_new(true).open(&dst).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => format!("ya existe {}: bórralo o cámbiale el nombre antes", dst.display()),
        _ => format!("no se puede crear {}: {e}", dst.display()),
    })?;
    let mut shown = 0;
    let r = output::mkv_to_mp4(std::io::BufReader::new(file), std::io::BufWriter::new(out), |pos| {
        let pct = pos * 100 / total / 10 * 10;
        if pct > shown && pct < 100 {
            shown = pct;
            progress(pct);
        }
    });
    match r {
        Ok((_, ms)) => Ok((dst.to_string_lossy().into_owned(), ms as f64 / 1000.0)),
        Err(e) => {
            // el .mp4 a medias es nuestro (create_new): no se deja un archivo roto
            let _ = std::fs::remove_file(&dst);
            Err(format!("no se pudo convertir: {e}"))
        }
    }
}

/// Dónde graba la grabación que se crea sola: junto a los datos en desarrollo; en Vídeos\Black Orbit Live instalada
/// (en %APPDATA% nadie la encontraría).
pub(super) fn recordings_default() -> String {
    match env::var_os("USERPROFILE") {
        Some(home) if INSTALLED.load(std::sync::atomic::Ordering::Relaxed) => Path::new(&home).join("Videos").join(DATA_DIR).join("directo.mkv").to_string_lossy().into_owned(),
        _ => "grabaciones/directo.mkv".into(),
    }
}

/// Lleva al mezclador lo que diga la configuración (tras una acción o un deshacer).
/// Una salida del mezclador.
pub(super) enum Route {
    /// La mezcla de un destino (id, lienzo): una fuente no se oye si se silenció en él o en su lienzo.
    Dest(String, String),
    /// Solo la fuente n (pista aparte de una grabación).
    Solo(usize),
}

/// La salida de un destino: su lienzo, su codificador (compartido con otro destino igual), su mezcla de audio y
/// su emisión o grabación. Al arrancar y al añadir uno con la app abierta.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_dest(device: &ID3D11Device, cfg: &Config, lanes: &mut Vec<Lane>, outputs: &mut Vec<Route>, ids: &[String], kbps: u32, max_fps: u32, dest: &msa_core::Destination) -> Result<Dest, Box<dyn std::error::Error>> {
    let msa_core::Destination { id, canvas, url, replay_seconds, delay_seconds, kbps: d_kbps, height, fps, .. } = dest;
    let lane = match lanes.iter().position(|l| &l.label == canvas) {
        Some(i) => i,
        None => {
            let c = cfg.canvases.iter().find(|c| &c.id == canvas).ok_or(format!("el destino {id} usa el lienzo «{canvas}», que no existe"))?;
            lanes.push(Lane::new(device, c, &cfg.scenes)?);
            lanes.len() - 1
        }
    };
    let l = &mut lanes[lane];
    let (size, fps) = (height.map_or(l.canvas.size, |h| scaled(l.canvas.size, h)), fps.map_or(max_fps, |f| f.min(max_fps)));
    // una grabación sin bitrate propio va a calidad alta: no sale por internet, solo ocupa disco
    let kbps = d_kbps.unwrap_or(if msa_core::is_recording(url) { record_kbps(size, fps, cfg.video.profile.record_bpp()).max(kbps) } else { kbps });
    let codec = codec_for(dest);
    let rec = msa_core::is_recording(url);
    let want = (size, fps, kbps, codec, rec);
    let enc = match l.encs.iter().position(|e| (e.size, e.fps, e.kbps, e.asked, e.recording) == want) {
        Some(i) => i,
        None => {
            let mut e = Enc::new(device, want.0, want.1, want.2, want.3, cfg.video.profile.quality_scaling())?;
            e.recording = rec;
            l.encs.push(e);
            l.encs.len() - 1
        }
    };
    // cada destino lleva su propia mezcla (MIX-16) y por tanto su propio AAC (~1 % de un núcleo cada uno);
    // una grabación lleva además una pista por fuente para editar luego (MIX-15)
    let first = outputs.len();
    outputs.push(Route::Dest(id.clone(), canvas.clone()));
    let mut names = vec!["Mezcla".to_string()];
    if msa_core::is_recording(url) {
        for (i, sid) in ids.iter().enumerate() {
            outputs.push(Route::Solo(i));
            names.push(sid.clone());
        }
    }
    let mut d = Dest::new(id.clone(), lane, url.clone(), first..outputs.len(), names);
    (d.enc, d.made_with) = (enc, (canvas.clone(), *d_kbps, *height, dest.fps, dest.codec));
    (d.replay_secs, d.delay_secs, d.split) = (*replay_seconds, *delay_seconds, (dest.split_minutes, dest.split_mb));
    d.set_options(dest, kbps);
    d.lead_ms = cfg.video.audio_lead_ms as u64;
    Ok(d)
}

/// Si el destino puede ir en HEVC o AV1: una grabación .mkv o una emisión a YouTube.
pub(super) fn other_codecs(d: &msa_core::Destination) -> bool {
    if msa_core::is_recording(&d.url) { d.url.to_lowercase().ends_with(".mkv") } else { platform_profile(&d.id) == "youtube" || d.url.contains("youtube.com") }
}

/// El códec con que va un destino: HEVC y AV1 solo en grabaciones .mkv (y el replay) y en emisiones a YouTube,
/// que los acepta por Enhanced RTMP; en lo demás, H.264 (avisando si se pidió otro).
pub(super) fn codec_for(d: &msa_core::Destination) -> VideoCodec {
    if d.codec != VideoCodec::H264 && !other_codecs(d) {
        let why = if msa_core::is_recording(&d.url) { "un .mp4 va siempre en H.264 (graba en .mkv)" } else { "solo YouTube lo acepta por Enhanced RTMP" };
        warn!("{}: {} no disponible ({why}); se usa H.264", d.id, d.codec.label());
        return VideoCodec::H264;
    }
    d.codec
}

/// Pone los destinos al día con la configuración sin reabrir la app (MUL-04): crea los nuevos (Destinos ›
/// Conectar) con su codificador si hace falta otro, sin tocar los que emiten; quita los borrados y rehace los
/// cuyo perfil, lienzo o códec cambió. Uno que emite se reconecta enseguida con el perfil nuevo.
/// Solo los FPS y la resolución de los lienzos necesitan reiniciar el motor.
#[allow(clippy::too_many_arguments)]
pub(super) fn sync_dests(device: &ID3D11Device, cfg: &Config, lanes: &mut Vec<Lane>, outputs: &mut Vec<Route>, ids: &[String], kbps: u32, max_fps: u32, dests: &mut Vec<Dest>, now_ms: u64) {
    // shortcut: las salidas del mezclador de un destino quitado o rehecho se quedan (se mezclan sin usarse, ~1 % de un núcleo cada una); compactarlas si se acumulan muchas
    dests.retain_mut(|d| {
        let keep = cfg.destinations.iter().any(|c| c.id == d.id);
        if !keep {
            d.stop(Duration::ZERO);
            info!("  {}: quitado", d.id);
        }
        keep
    });
    for c in &cfg.destinations {
        let made = (c.canvas.clone(), c.kbps, c.height, c.fps, c.codec);
        let at = dests.iter().position(|d| d.id == c.id);
        if at.is_some_and(|i| dests[i].made_with == made) {
            continue;
        }
        match build_dest(device, cfg, lanes, outputs, ids, kbps, max_fps, c) {
            Ok(mut d) => {
                let e = &lanes[d.lane].encs[d.enc];
                info!("  {}: listo para emitir ({}, {}x{} {} FPS {} kbps {})", d.id, c.canvas, e.size.0, e.size.1, e.fps, e.kbps, e.enc.codec.label());
                match at {
                    Some(i) => {
                        // emitiendo: se para el viejo (envía lo que tenía) y el nuevo conecta con el perfil nuevo
                        let old = &mut dests[i];
                        if old.out.is_some() {
                            old.stop(Duration::ZERO);
                            (d.wanted, d.with_stream, d.done, d.reconnects) = (old.wanted, old.with_stream, std::mem::take(&mut old.done), old.reconnects);
                            match d.start(&lanes[d.lane], now_ms) {
                                Ok(()) => info!("  {}: reconectando con el perfil nuevo", d.id),
                                Err(e) => warn!("{}: no se pudo reiniciar con el perfil nuevo: {e}", d.id),
                            }
                        }
                        dests[i] = d;
                    }
                    None => dests.push(d),
                }
            }
            Err(e) => warn!("{}: no se pudo preparar: {e}", c.id),
        }
    }
    prune_encoders(lanes, dests);
}

/// Suelta los codificadores que ya no usa ningún destino (perfil cambiado, destino quitado): la GPU admite pocos
/// a la vez (NVENC de consumo, unas 8 sesiones).
pub(super) fn prune_encoders(lanes: &mut [Lane], dests: &mut [Dest]) {
    for (li, lane) in lanes.iter_mut().enumerate() {
        let used: Vec<bool> = (0..lane.encs.len()).map(|ei| dests.iter().any(|d| d.lane == li && d.enc == ei)).collect();
        if used.iter().all(|u| *u) {
            continue;
        }
        // nuevo índice de cada uno que se queda
        let map: Vec<usize> = used.iter().scan(0, |next, u| {
            let i = *next;
            *next += *u as usize;
            Some(i)
        }).collect();
        let mut keep = used.iter();
        lane.encs.retain(|_| *keep.next().unwrap());
        for d in dests.iter_mut().filter(|d| d.lane == li) {
            d.enc = map[d.enc];
        }
    }
}

/// Una vez por segundo: bitrate adaptativo de cada emisión (MUL-13) y reparto del límite de subida por
/// prioridad (MUL-15). Un codificador compartido por varios destinos va al bitrate del que peor va (si no, el
/// lento seguiría descartando); el reparto baja antes los de menos prioridad.
pub(super) fn adapt_bitrates(dests: &mut [Dest], lanes: &mut [Lane], upload_kbps: u32) {
    for d in dests.iter_mut() {
        let Some(out) = &d.out else {
            if let Some(a) = &mut d.adaptive {
                a.reset();
            }
            continue;
        };
        let lag = out.take_lag_ms();
        let dropped = d.stats().dropped;
        let new_drops = dropped > d.last_dropped;
        d.last_dropped = dropped;
        if let Some(a) = &mut d.adaptive
            && a.second(lag, new_drops)
        {
            info!("{}: bitrate adaptativo a {} kbps ({})", d.id, a.now, if a.now < a.base { "la red no da abasto" } else { "la red va bien" });
        }
    }
    let mut items = Vec::new();
    let mut keys = Vec::new();
    let mut streams = 0;
    for (li, lane) in lanes.iter_mut().enumerate() {
        for (ei, e) in lane.encs.iter_mut().enumerate() {
            let users: Vec<&Dest> = dests.iter().filter(|d| d.lane == li && d.enc == ei && d.out.is_some()).collect();
            if users.is_empty() {
                // sin nadie: vuelve al suyo para el siguiente que arranque
                if e.applied != e.kbps && e.enc.set_bitrate(e.kbps).is_ok() {
                    (e.applied, e.why) = (e.kbps, None);
                }
                continue;
            }
            let net = users.iter().filter_map(|d| d.adaptive.as_ref().map(|a| a.now)).min().unwrap_or(e.kbps);
            let online = users.iter().filter(|d| !d.records()).count() as u32;
            streams += online;
            items.push((net, e.kbps * 2 / 5, online, users.iter().map(|d| d.priority).max().unwrap_or(0)));
            keys.push((li, ei, net));
        }
    }
    // el audio de cada emisión también sube
    let limit = if upload_kbps == 0 { 0 } else { upload_kbps.saturating_sub(AUDIO_KBPS * streams).max(1) };
    for ((li, ei, net), k) in keys.into_iter().zip(dest::share(limit, &items)) {
        let e = &mut lanes[li].encs[ei];
        e.why = if k < net { Some("por el límite de subida") } else if k < e.kbps { Some("por la red") } else { None };
        if k != e.applied {
            match e.enc.set_bitrate(k) {
                Ok(()) => {
                    info!("codificador {}x{}: {k} kbps{}", e.size.0, e.size.1, e.why.map_or(String::new(), |w| format!(" ({w})")));
                    e.applied = k;
                }
                Err(err) => log::debug!("el codificador no acepta cambiar el bitrate en marcha: {err}"),
            }
        }
    }
}

pub(super) fn apply_mixer(mixer: &mut Mixer, cfg: &Config, ids: &[String], outputs: &[Route]) {
    for (i, id) in ids.iter().enumerate() {
        if let Some(a) = cfg.audio.iter().find(|a| &a.id == id) {
            mixer.set(i, channel(cfg, a));
            // shortcut: reenvía la cadena en cada cambio (reinicia su estado, p. ej. 10 ms de RNNoise); comparar si molesta
            mixer.set_filters(i, a.filters.clone());
            let duck = a.filters.iter().filter(|f| f.enabled).find_map(|f| match &f.filter {
                Filter::Ducking { source, threshold_db, reduction_db, attack_ms, release_ms } => Some((ids.iter().position(|id| id == source)?, [*threshold_db, *reduction_db, *attack_ms, *release_ms])),
                _ => None,
            });
            mixer.set_ducking(i, duck);
        }
    }
    mixer.master = cfg.master_volume;
    // una fuente que falta en la configuración (no debería pasar) se oye en todas partes
    mixer.set_routes(
        outputs
            .iter()
            .map(|o| match o {
                Route::Dest(d, c) => ids.iter().map(|id| cfg.audio.iter().find(|a| &a.id == id).is_none_or(|a| !a.muted_on.contains(d) && !a.muted_on.contains(c))).collect(),
                Route::Solo(n) => (0..ids.len()).map(|i| i == *n).collect(),
            })
            .collect(),
    );
}

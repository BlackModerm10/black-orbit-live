//! Acciones y su historial de deshacer/rehacer.

use serde::{Deserialize, Serialize};

use crate::config::{Config, Crop, Destination, FilterSlot, MAX_DELAY_MS, MAX_VOLUME, Rect, Scene};

/// Un cambio de estado. Serializable: sirve igual para atajos, macros, WebSocket o guardarlo en un log.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    SetVolume { source: String, volume: f32 },
    SetMuted { source: String, muted: bool },
    SetBalance { source: String, balance: f32 },
    SetMono { source: String, mono: bool },
    SetMonitor { source: String, monitor: bool },
    SetMasterVolume { volume: f32 },
    SetDelay { source: String, delay_ms: u32 },
    /// Si `source` se oye en `target` (un destino o todos los destinos de un lienzo).
    SetRoute { source: String, target: String, heard: bool },
    /// La cadena entera: así deshacer es simplemente volver a la anterior.
    SetFilters { source: String, filters: Vec<FilterSlot> },
    /// Oculta o muestra la fuente en el mezclador (MIX-12).
    SetMixerHidden { source: String, hidden: bool },
    /// Lleva la fuente al puesto `to` de la lista (MIX-14): el orden del mezclador.
    MoveSource { source: String, to: usize },
    /// El micrófono de una fuente de micro (`None` = el predeterminado de Windows). Cambia al momento.
    SetAudioDevice { source: String, device: Option<String> },
    /// Una fuente de audio nueva en el puesto `at` del mezclador (al final si no cabe). Suena al momento.
    AddAudioSource { source: crate::config::AudioSource, at: usize },
    RemoveAudioSource { id: String },
    /// Volumen propio de `source` en `scene` (MIX-13); `None` = el global.
    SetSceneVolume { scene: String, source: String, volume: Option<f32> },
    SetScene { scene: String },
    /// Dónde va la capa `layer` (posición en la lista, de abajo arriba) de `canvas` en `scene` (DIN-01, DIN-03).
    /// `None` = el lienzo entero. Con `stretch`, la fuente ocupa el rectángulo exacto; si no, se encaja dentro.
    SetLayerRect { scene: String, canvas: String, layer: usize, rect: Option<Rect>, stretch: bool },
    /// Píxeles de la fuente que se quitan de cada borde (FVI-07, DIN-04).
    SetLayerCrop { scene: String, canvas: String, layer: usize, crop: Option<Crop> },
    /// Grados en el sentido de las agujas del reloj (DIN-05).
    SetLayerRotation { scene: String, canvas: String, layer: usize, rotation: f32 },
    SetLayerOpacity { scene: String, canvas: String, layer: usize, opacity: f32 },
    SetLayerFlip { scene: String, canvas: String, layer: usize, flip: bool },
    SetLayerColor { scene: String, canvas: String, layer: usize, color: Option<crate::ColorAdjust> },
    SetLayerKey { scene: String, canvas: String, layer: usize, key: Option<crate::ChromaKey> },
    SetLayerFrame { scene: String, canvas: String, layer: usize, frame: Option<crate::Frame> },
    /// Los demás filtros de vídeo y el modo de fusión, todos juntos (deshacer vuelve a los anteriores).
    SetLayerFx { scene: String, canvas: String, layer: usize, fx: crate::VideoFx },
    /// Encajar (los dos `false`), estirar (`stretch`) o rellenar recortando (`fill`) (FVI-08).
    SetLayerFit { scene: String, canvas: String, layer: usize, stretch: bool, fill: bool },
    /// Bloqueada en el editor (DIN-06).
    SetLayerLocked { scene: String, canvas: String, layer: usize, locked: bool },
    SetLayerHidden { scene: String, canvas: String, layer: usize, hidden: bool },
    /// La lista entera de escenas y la activa: crear, duplicar, renombrar, ordenar o borrar escenas y añadir,
    /// ordenar o quitar capas (DIN-01, DIN-02). Toda la lista para que deshacer sea volver a la anterior.
    SetScenes { scenes: Vec<Scene>, active: String },
    /// Colecciones de escenas (ESC-03), todo junto: la actual con sus escenas y las guardadas.
    SetCollections { collection: String, collections: std::collections::BTreeMap<String, (Vec<Scene>, String)>, scenes: Vec<Scene>, active: String },
    /// A dónde emite un destino; la clave va aparte, cifrada (`clave:<id>`). Se aplica al iniciarlo.
    SetDestinationUrl { id: String, url: String },
    /// Bitrate, altura y FPS propios de un destino (None = los de `video` y el lienzo).
    SetDestinationOutput { id: String, kbps: Option<u32>, height: Option<u32>, fps: Option<u32> },
    /// Delay de una emisión en segundos (0 = sin delay); se aplica también en directo.
    SetDestinationDelay { id: String, secs: u32 },
    /// Dividir una grabación cada `minutes` o `mb` (0 = no); se aplica al iniciarla.
    SetDestinationSplit { id: String, minutes: u32, mb: u32 },
    /// Grabar a la vez que se emite (GRA-14).
    SetRecordWithStream { on: bool },
    /// Bitrate adaptativo, prioridad, códec y qué hacer al pararlo con delay pendiente, juntos.
    SetDestinationOptions { id: String, adaptive: Option<bool>, priority: u8, codec: crate::config::VideoCodec, cut_on_stop: bool },
    /// Los destinos apagados en el panel (los demás, encendidos): un interruptor o cargar un grupo (MUL-20).
    SetOffDests { off: Vec<String> },
    /// Todos los grupos de destinos (nombre → encendidos).
    SetDestGroups { groups: std::collections::BTreeMap<String, Vec<String>> },
    /// Todos los perfiles de delay (nombre → segundos; DEL-10).
    SetDelayProfiles { profiles: std::collections::BTreeMap<String, u32> },
    /// El delay de varios destinos a la vez (aplicar un perfil): un solo paso de deshacer.
    SetDestinationDelays { delays: Vec<(String, u32)> },
    /// Límite de subida total en kbps (0 = sin límite; MUL-15).
    SetUploadLimit { kbps: u32 },
    /// Un destino nuevo en el puesto `at` (al final si no cabe). Empieza a funcionar al reiniciar el motor.
    /// `muted_from`: fuentes de audio que estaban silenciadas en él (al deshacer un borrado vuelven a estarlo).
    AddDestination { dest: Destination, at: usize, #[serde(default)] muted_from: Vec<String> },
    RemoveDestination { id: String },
    /// Duración del fundido entre escenas (0 = corte).
    SetTransition { ms: u32 },
    SetTransitionKind { kind: crate::config::TransitionKind },
    /// Vídeo del stinger o imagen del luma, punto de corte (ms) y suavizado (0–1) de la general; `None` = como está.
    SetTransitionParams { file: Option<String>, cut_ms: Option<u32>, softness: Option<f32> },
    /// Transición propia de un lienzo (TRA-10); `None` = la general.
    SetCanvasTransition { id: String, transition: Option<crate::config::Transition> },
    /// Los chats que se leen, enteros.
    SetChat { chat: Vec<crate::config::ChatChannel> },
    /// Las palabras que resaltan mensajes del chat, enteras.
    SetChatHighlight { words: Vec<String> },
    /// Todas las automatizaciones.
    SetAutomations { automations: Vec<crate::config::Automation> },
    /// FPS de los lienzos (1–240); el motor los usa al reiniciar.
    SetFps { fps: u32 },
    /// Resolución base de un lienzo (pares, 64–4096). Las fuentes no se reescalan, como en OBS; el motor la usa al reiniciarse.
    SetCanvasSize { id: String, width: u32, height: u32 },
    /// Escena de respaldo ante la pérdida de la captura (SEG-13); None la quita.
    SetFallbackScene { scene: Option<String> },
    /// Todos los atajos (combinación → comando). Se registran al arrancar.
    SetHotkeys { hotkeys: std::collections::BTreeMap<String, String> },
    /// Valor de un contador de los textos (`{contador:nombre}`); `None` = quitarlo.
    SetCounter { name: String, value: Option<i64> },
    /// Adelanto del audio en ms (0–300); cada destino lo toma al iniciarse.
    SetAudioLead { ms: u32 },
    /// Perfil de rendimiento (GAM-13): la vista previa cambia al momento; escalado y grabación, al reiniciar el motor.
    SetPerfProfile { profile: crate::config::PerfProfile },
}

impl Action {
    /// Aplica la acción y devuelve la que la deshace. Si falla, `cfg` queda intacto.
    pub fn apply(&self, cfg: &mut Config) -> Result<Action, String> {
        match self {
            Action::SetVolume { source, volume } => {
                if !(0.0..=MAX_VOLUME).contains(volume) {
                    return Err(format!("volumen fuera de rango: {volume} (0–{MAX_VOLUME})"));
                }
                let s = cfg.source_mut(source)?;
                let old = std::mem::replace(&mut s.volume, *volume);
                Ok(Action::SetVolume { source: source.clone(), volume: old })
            }
            Action::SetMuted { source, muted } => {
                let s = cfg.source_mut(source)?;
                let old = std::mem::replace(&mut s.muted, *muted);
                Ok(Action::SetMuted { source: source.clone(), muted: old })
            }
            Action::SetBalance { source, balance } => {
                if !(-1.0..=1.0).contains(balance) {
                    return Err(format!("balance fuera de rango: {balance} (-1–1)"));
                }
                let s = cfg.source_mut(source)?;
                let old = std::mem::replace(&mut s.balance, *balance);
                Ok(Action::SetBalance { source: source.clone(), balance: old })
            }
            Action::SetMono { source, mono } => {
                let s = cfg.source_mut(source)?;
                let old = std::mem::replace(&mut s.mono, *mono);
                Ok(Action::SetMono { source: source.clone(), mono: old })
            }
            Action::SetMonitor { source, monitor } => {
                let s = cfg.source_mut(source)?;
                let old = std::mem::replace(&mut s.monitor, *monitor);
                Ok(Action::SetMonitor { source: source.clone(), monitor: old })
            }
            Action::SetMasterVolume { volume } => {
                if !(0.0..=MAX_VOLUME).contains(volume) {
                    return Err(format!("volumen fuera de rango: {volume} (0–{MAX_VOLUME})"));
                }
                let old = std::mem::replace(&mut cfg.master_volume, *volume);
                Ok(Action::SetMasterVolume { volume: old })
            }
            Action::SetDelay { source, delay_ms } => {
                if *delay_ms > MAX_DELAY_MS {
                    return Err(format!("retraso fuera de rango: {delay_ms} ms (0–{MAX_DELAY_MS})"));
                }
                let s = cfg.source_mut(source)?;
                let old = std::mem::replace(&mut s.delay_ms, *delay_ms);
                Ok(Action::SetDelay { source: source.clone(), delay_ms: old })
            }
            Action::SetRoute { source, target, heard } => {
                if !cfg.is_output(target) {
                    let ids: Vec<&str> = cfg.canvases.iter().map(|c| c.id.as_str()).chain(cfg.destinations.iter().map(|d| d.id.as_str())).collect();
                    return Err(format!("no existe el lienzo o destino «{target}» (hay: {})", ids.join(", ")));
                }
                let s = cfg.source_mut(source)?;
                let was = !s.muted_on.contains(target);
                s.muted_on.retain(|c| c != target);
                if !heard {
                    s.muted_on.push(target.clone());
                }
                Ok(Action::SetRoute { source: source.clone(), target: target.clone(), heard: was })
            }
            Action::SetFilters { source, filters } => {
                for f in filters {
                    f.validate()?;
                }
                cfg.check_ducking(source, filters)?;
                let s = cfg.source_mut(source)?;
                let old = std::mem::replace(&mut s.filters, filters.clone());
                Ok(Action::SetFilters { source: source.clone(), filters: old })
            }
            Action::SetMixerHidden { source, hidden } => {
                let old = std::mem::replace(&mut cfg.source_mut(source)?.hidden_in_mixer, *hidden);
                Ok(Action::SetMixerHidden { source: source.clone(), hidden: old })
            }
            Action::MoveSource { source, to } => {
                cfg.source_mut(source)?;
                let from = cfg.audio.iter().position(|a| &a.id == source).unwrap();
                let a = cfg.audio.remove(from);
                cfg.audio.insert((*to).min(cfg.audio.len()), a);
                Ok(Action::MoveSource { source: source.clone(), to: from })
            }
            Action::SetAudioDevice { source, device } => {
                let s = cfg.source_mut(source)?;
                if s.kind != crate::config::SourceKind::Microphone {
                    return Err(format!("«{source}» no es un micrófono: solo a los micros se les elige dispositivo"));
                }
                if device.as_deref().is_some_and(|d| d.trim().is_empty() || d.chars().any(char::is_whitespace)) {
                    return Err("id de dispositivo no válido".into());
                }
                let old = std::mem::replace(&mut s.device, device.clone());
                Ok(Action::SetAudioDevice { source: source.clone(), device: old })
            }
            Action::AddAudioSource { source, at } => {
                let id = source.id.trim();
                if id.is_empty() || id != source.id || id.chars().any(char::is_whitespace) || id.starts_with('#') {
                    return Err(format!("nombre de fuente no válido: «{}» (sin espacios)", source.id));
                }
                if cfg.audio.iter().any(|a| a.id == source.id) {
                    return Err(format!("ya hay una fuente de audio «{id}»"));
                }
                if !(0.0..=MAX_VOLUME).contains(&source.volume) {
                    return Err(format!("volumen fuera de rango: {}", source.volume));
                }
                if source.device.is_some() && source.kind != crate::config::SourceKind::Microphone {
                    return Err("solo a los micros se les elige dispositivo".into());
                }
                cfg.audio.insert((*at).min(cfg.audio.len()), source.clone());
                Ok(Action::RemoveAudioSource { id: source.id.clone() })
            }
            Action::RemoveAudioSource { id } => {
                cfg.source_mut(id)?;
                let at = cfg.audio.iter().position(|a| &a.id == id).unwrap();
                let source = cfg.audio.remove(at);
                Ok(Action::AddAudioSource { source, at })
            }
            Action::SetSceneVolume { scene, source, volume } => {
                if let Some(v) = volume
                    && !(0.0..=MAX_VOLUME).contains(v)
                {
                    return Err(format!("volumen fuera de rango: {v} (0–{MAX_VOLUME})"));
                }
                cfg.scene(scene)?;
                cfg.source_mut(source)?;
                let sc = cfg.scenes.iter_mut().find(|s| &s.id == scene).unwrap();
                let old = match volume {
                    Some(v) => sc.volumes.insert(source.clone(), *v),
                    None => sc.volumes.remove(source),
                };
                Ok(Action::SetSceneVolume { scene: scene.clone(), source: source.clone(), volume: old })
            }
            Action::SetScene { scene } => {
                cfg.scene(scene)?;
                let old = std::mem::replace(&mut cfg.active_scene, scene.clone());
                Ok(Action::SetScene { scene: old })
            }
            Action::SetLayerRect { scene, canvas, layer, rect, stretch } => {
                if let Some(r) = rect
                    && (r.w < 1 || r.h < 1 || r.w > 16384 || r.h > 16384 || r.x.abs() > 16384 || r.y.abs() > 16384)
                {
                    return Err(format!("tamaño o posición de capa no válidos: {r:?}"));
                }
                let l = cfg.layer_mut(scene, canvas, *layer)?;
                let (old, was) = (std::mem::replace(&mut l.rect, *rect), std::mem::replace(&mut l.stretch, *stretch));
                Ok(Action::SetLayerRect { scene: scene.clone(), canvas: canvas.clone(), layer: *layer, rect: old, stretch: was })
            }
            Action::SetLayerCrop { scene, canvas, layer, crop } => {
                if let Some(c) = crop
                    && [c.left, c.top, c.right, c.bottom].iter().any(|v| *v > 16384)
                {
                    return Err(format!("recorte no válido: {c:?}"));
                }
                let crop = crop.filter(|c| *c != Crop::default());
                let old = std::mem::replace(&mut cfg.layer_mut(scene, canvas, *layer)?.crop, crop);
                Ok(Action::SetLayerCrop { scene: scene.clone(), canvas: canvas.clone(), layer: *layer, crop: old })
            }
            Action::SetLayerRotation { scene, canvas, layer, rotation } => {
                if !rotation.is_finite() || rotation.abs() > 360.0 {
                    return Err(format!("rotación no válida: {rotation} (-360–360)"));
                }
                let old = std::mem::replace(&mut cfg.layer_mut(scene, canvas, *layer)?.rotation, *rotation);
                Ok(Action::SetLayerRotation { scene: scene.clone(), canvas: canvas.clone(), layer: *layer, rotation: old })
            }
            Action::SetLayerOpacity { scene, canvas, layer, opacity } => {
                if !(0.0..=1.0).contains(opacity) {
                    return Err(format!("opacidad no válida: {opacity} (0–1)"));
                }
                let old = std::mem::replace(&mut cfg.layer_mut(scene, canvas, *layer)?.opacity, *opacity);
                Ok(Action::SetLayerOpacity { scene: scene.clone(), canvas: canvas.clone(), layer: *layer, opacity: old })
            }
            Action::SetLayerColor { scene, canvas, layer, color } => {
                if let Some(c) = color {
                    c.validate()?;
                }
                let old = std::mem::replace(&mut cfg.layer_mut(scene, canvas, *layer)?.color, *color);
                Ok(Action::SetLayerColor { scene: scene.clone(), canvas: canvas.clone(), layer: *layer, color: old })
            }
            Action::SetLayerFrame { scene, canvas, layer, frame } => {
                if let Some(f) = frame {
                    f.validate()?;
                }
                let old = std::mem::replace(&mut cfg.layer_mut(scene, canvas, *layer)?.frame, frame.clone());
                Ok(Action::SetLayerFrame { scene: scene.clone(), canvas: canvas.clone(), layer: *layer, frame: old })
            }
            Action::SetLayerKey { scene, canvas, layer, key } => {
                if let Some(k) = key {
                    k.validate()?;
                }
                let old = std::mem::replace(&mut cfg.layer_mut(scene, canvas, *layer)?.key, key.clone());
                Ok(Action::SetLayerKey { scene: scene.clone(), canvas: canvas.clone(), layer: *layer, key: old })
            }
            Action::SetLayerFx { scene, canvas, layer, fx } => {
                fx.validate()?;
                let old = std::mem::replace(&mut cfg.layer_mut(scene, canvas, *layer)?.fx, fx.clone());
                Ok(Action::SetLayerFx { scene: scene.clone(), canvas: canvas.clone(), layer: *layer, fx: old })
            }
            Action::SetLayerFit { scene, canvas, layer, stretch, fill } => {
                let l = cfg.layer_mut(scene, canvas, *layer)?;
                let old = (std::mem::replace(&mut l.stretch, *stretch), std::mem::replace(&mut l.fill, *fill));
                Ok(Action::SetLayerFit { scene: scene.clone(), canvas: canvas.clone(), layer: *layer, stretch: old.0, fill: old.1 })
            }
            Action::SetLayerFlip { scene, canvas, layer, flip } => {
                let old = std::mem::replace(&mut cfg.layer_mut(scene, canvas, *layer)?.flip, *flip);
                Ok(Action::SetLayerFlip { scene: scene.clone(), canvas: canvas.clone(), layer: *layer, flip: old })
            }
            Action::SetLayerLocked { scene, canvas, layer, locked } => {
                let old = std::mem::replace(&mut cfg.layer_mut(scene, canvas, *layer)?.locked, *locked);
                Ok(Action::SetLayerLocked { scene: scene.clone(), canvas: canvas.clone(), layer: *layer, locked: old })
            }
            Action::SetLayerHidden { scene, canvas, layer, hidden } => {
                let old = std::mem::replace(&mut cfg.layer_mut(scene, canvas, *layer)?.hidden, *hidden);
                Ok(Action::SetLayerHidden { scene: scene.clone(), canvas: canvas.clone(), layer: *layer, hidden: old })
            }
            Action::SetDestinationUrl { id, url } => {
                let d = cfg.destinations.iter_mut().find(|d| d.id == *id).ok_or(format!("no existe el destino «{id}»"))?;
                let old = std::mem::replace(&mut d.url, url.clone());
                if let Err(e) = cfg.validate() {
                    cfg.destinations.iter_mut().find(|d| d.id == *id).unwrap().url = old;
                    return Err(e);
                }
                Ok(Action::SetDestinationUrl { id: id.clone(), url: old })
            }
            Action::SetDestinationOutput { id, kbps, height, fps } => {
                let d = cfg.destinations.iter_mut().find(|d| d.id == *id).ok_or(format!("no existe el destino «{id}»"))?;
                let old = Action::SetDestinationOutput { id: id.clone(), kbps: d.kbps, height: d.height, fps: d.fps };
                (d.kbps, d.height, d.fps) = (*kbps, *height, *fps);
                if let Err(e) = cfg.validate() {
                    let Action::SetDestinationOutput { kbps, height, fps, .. } = old else { unreachable!() };
                    let d = cfg.destinations.iter_mut().find(|d| d.id == *id).unwrap();
                    (d.kbps, d.height, d.fps) = (kbps, height, fps);
                    return Err(e);
                }
                Ok(old)
            }
            Action::SetDestinationDelay { id, secs } => {
                let d = cfg.destinations.iter_mut().find(|d| d.id == *id).ok_or(format!("no existe el destino «{id}»"))?;
                let old = std::mem::replace(&mut d.delay_seconds, *secs);
                if let Err(e) = cfg.validate() {
                    cfg.destinations.iter_mut().find(|d| d.id == *id).unwrap().delay_seconds = old;
                    return Err(e);
                }
                Ok(Action::SetDestinationDelay { id: id.clone(), secs: old })
            }
            Action::SetDestinationSplit { id, minutes, mb } => {
                let d = cfg.destinations.iter_mut().find(|d| d.id == *id).ok_or(format!("no existe el destino «{id}»"))?;
                let old = (std::mem::replace(&mut d.split_minutes, *minutes), std::mem::replace(&mut d.split_mb, *mb));
                if let Err(e) = cfg.validate() {
                    let d = cfg.destinations.iter_mut().find(|d| d.id == *id).unwrap();
                    (d.split_minutes, d.split_mb) = old;
                    return Err(e);
                }
                Ok(Action::SetDestinationSplit { id: id.clone(), minutes: old.0, mb: old.1 })
            }
            Action::SetRecordWithStream { on } => Ok(Action::SetRecordWithStream { on: std::mem::replace(&mut cfg.record_with_stream, *on) }),
            Action::SetDestinationOptions { id, adaptive, priority, codec, cut_on_stop } => {
                let d = cfg.destinations.iter_mut().find(|d| d.id == *id).ok_or(format!("no existe el destino «{id}»"))?;
                let old = (std::mem::replace(&mut d.adaptive, *adaptive), std::mem::replace(&mut d.priority, *priority), std::mem::replace(&mut d.codec, *codec), std::mem::replace(&mut d.cut_on_stop, *cut_on_stop));
                if let Err(e) = cfg.validate() {
                    let d = cfg.destinations.iter_mut().find(|d| d.id == *id).unwrap();
                    (d.adaptive, d.priority, d.codec, d.cut_on_stop) = old;
                    return Err(e);
                }
                Ok(Action::SetDestinationOptions { id: id.clone(), adaptive: old.0, priority: old.1, codec: old.2, cut_on_stop: old.3 })
            }
            Action::SetOffDests { off } => {
                let old = cfg.destinations.iter().filter(|d| d.off).map(|d| d.id.clone()).collect();
                for d in &mut cfg.destinations {
                    d.off = off.contains(&d.id);
                }
                Ok(Action::SetOffDests { off: old })
            }
            Action::SetDestGroups { groups } => {
                let old = std::mem::replace(&mut cfg.dest_groups, groups.clone());
                if let Err(e) = cfg.validate() {
                    cfg.dest_groups = old;
                    return Err(e);
                }
                Ok(Action::SetDestGroups { groups: old })
            }
            Action::SetDelayProfiles { profiles } => {
                let old = std::mem::replace(&mut cfg.delay_profiles, profiles.clone());
                if let Err(e) = cfg.validate() {
                    cfg.delay_profiles = old;
                    return Err(e);
                }
                Ok(Action::SetDelayProfiles { profiles: old })
            }
            Action::SetDestinationDelays { delays } => {
                let before = cfg.destinations.clone();
                let mut old = Vec::new();
                for (id, secs) in delays {
                    let d = cfg.destinations.iter_mut().find(|d| d.id == *id).ok_or(format!("no existe el destino «{id}»"));
                    match d {
                        Ok(d) => old.push((id.clone(), std::mem::replace(&mut d.delay_seconds, *secs))),
                        Err(e) => {
                            cfg.destinations = before;
                            return Err(e);
                        }
                    }
                }
                if let Err(e) = cfg.validate() {
                    cfg.destinations = before;
                    return Err(e);
                }
                old.reverse(); // un id repetido vuelve a su primer valor
                Ok(Action::SetDestinationDelays { delays: old })
            }
            Action::SetUploadLimit { kbps } => {
                let old = std::mem::replace(&mut cfg.upload_kbps, *kbps);
                if let Err(e) = cfg.validate() {
                    cfg.upload_kbps = old;
                    return Err(e);
                }
                Ok(Action::SetUploadLimit { kbps: old })
            }
            Action::AddDestination { dest, at, muted_from } => {
                let at = (*at).min(cfg.destinations.len());
                cfg.destinations.insert(at, dest.clone());
                if let Err(e) = cfg.validate() {
                    cfg.destinations.remove(at);
                    return Err(e);
                }
                for a in cfg.audio.iter_mut().filter(|a| muted_from.contains(&a.id)) {
                    a.muted_on.push(dest.id.clone());
                }
                Ok(Action::RemoveDestination { id: dest.id.clone() })
            }
            Action::RemoveDestination { id } => {
                let at = cfg.destinations.iter().position(|d| d.id == *id).ok_or(format!("no existe el destino «{id}»"))?;
                let dest = cfg.destinations.remove(at);
                // las fuentes silenciadas en él dejan de nombrarlo (si no, la config no sería válida)
                let mut muted_from = Vec::new();
                for a in &mut cfg.audio {
                    if a.muted_on.contains(id) {
                        a.muted_on.retain(|m| m != id);
                        muted_from.push(a.id.clone());
                    }
                }
                Ok(Action::AddDestination { dest, at, muted_from })
            }
            Action::SetTransition { ms } => {
                if *ms > crate::config::MAX_TRANSITION_MS {
                    return Err(format!("transición de {ms} ms: el máximo es {}", crate::config::MAX_TRANSITION_MS));
                }
                Ok(Action::SetTransition { ms: std::mem::replace(&mut cfg.transition_ms, *ms) })
            }
            Action::SetTransitionKind { kind } => Ok(Action::SetTransitionKind { kind: std::mem::replace(&mut cfg.transition_kind, *kind) }),
            Action::SetTransitionParams { file, cut_ms, softness } => {
                let mut t = cfg.general_transition();
                (t.file, t.cut_ms, t.softness) = (file.clone().unwrap_or(t.file), cut_ms.unwrap_or(t.cut_ms), softness.unwrap_or(t.softness));
                t.validate()?;
                let old = Action::SetTransitionParams { file: Some(cfg.transition_file.clone()), cut_ms: Some(cfg.transition_cut_ms), softness: Some(cfg.transition_softness) };
                (cfg.transition_file, cfg.transition_cut_ms, cfg.transition_softness) = (t.file, t.cut_ms, t.softness);
                Ok(old)
            }
            Action::SetCanvasTransition { id, transition } => {
                if let Some(t) = transition {
                    t.validate()?;
                }
                let c = cfg.canvases.iter_mut().find(|c| c.id == *id).ok_or(format!("no existe el lienzo «{id}»"))?;
                Ok(Action::SetCanvasTransition { id: id.clone(), transition: std::mem::replace(&mut c.transition, transition.clone()) })
            }
            Action::SetAudioLead { ms } => {
                if *ms > crate::config::MAX_AUDIO_LEAD_MS {
                    return Err(format!("adelanto del audio de {ms} ms: el máximo es {}", crate::config::MAX_AUDIO_LEAD_MS));
                }
                Ok(Action::SetAudioLead { ms: std::mem::replace(&mut cfg.video.audio_lead_ms, *ms) })
            }
            Action::SetPerfProfile { profile } => Ok(Action::SetPerfProfile { profile: std::mem::replace(&mut cfg.video.profile, *profile) }),
            Action::SetFps { fps } => {
                if !(1..=240).contains(fps) {
                    return Err(format!("FPS no válidos: {fps} (1–240)"));
                }
                Ok(Action::SetFps { fps: std::mem::replace(&mut cfg.video.fps, *fps) })
            }
            Action::SetFallbackScene { scene } => {
                if let Some(sc) = scene {
                    cfg.scene(sc)?;
                }
                Ok(Action::SetFallbackScene { scene: std::mem::replace(&mut cfg.fallback_scene, scene.clone()) })
            }
            Action::SetCanvasSize { id, width, height } => {
                let c = cfg.canvases.iter_mut().find(|c| c.id == *id).ok_or(format!("no existe el lienzo «{id}»"))?;
                let old = (std::mem::replace(&mut c.width, *width), std::mem::replace(&mut c.height, *height));
                if let Err(e) = cfg.validate() {
                    let c = cfg.canvases.iter_mut().find(|c| c.id == *id).unwrap();
                    (c.width, c.height) = old;
                    return Err(e);
                }
                Ok(Action::SetCanvasSize { id: id.clone(), width: old.0, height: old.1 })
            }
            Action::SetAutomations { automations } => {
                let old = std::mem::replace(&mut cfg.automations, automations.clone());
                if let Err(e) = cfg.validate() {
                    cfg.automations = old;
                    return Err(e);
                }
                Ok(Action::SetAutomations { automations: old })
            }
            Action::SetChat { chat } => {
                for c in chat {
                    c.validate()?;
                }
                Ok(Action::SetChat { chat: std::mem::replace(&mut cfg.chat, chat.clone()) })
            }
            Action::SetCounter { name, value } => {
                if !crate::config::valid_counter(name) {
                    return Err(format!("nombre de contador no válido: «{name}» (letras, números, «_» o «-», hasta 40)"));
                }
                let old = match value {
                    Some(v) => cfg.counters.insert(name.clone(), *v),
                    None => cfg.counters.remove(name),
                };
                Ok(Action::SetCounter { name: name.clone(), value: old })
            }
            Action::SetChatHighlight { words } => Ok(Action::SetChatHighlight { words: std::mem::replace(&mut cfg.chat_highlight, words.clone()) }),
            Action::SetHotkeys { hotkeys } => {
                let old = std::mem::replace(&mut cfg.hotkeys, hotkeys.clone());
                if let Err(e) = cfg.validate() {
                    cfg.hotkeys = old;
                    return Err(e);
                }
                Ok(Action::SetHotkeys { hotkeys: old })
            }
            Action::SetCollections { collection, collections, scenes, active } => {
                let old = Action::SetCollections {
                    collection: std::mem::replace(&mut cfg.collection, collection.clone()),
                    collections: std::mem::replace(&mut cfg.collections, collections.clone()),
                    scenes: std::mem::replace(&mut cfg.scenes, scenes.clone()),
                    active: std::mem::replace(&mut cfg.active_scene, active.clone()),
                };
                if let Err(e) = cfg.validate() {
                    let Action::SetCollections { collection, collections, scenes, active } = old else { unreachable!() };
                    (cfg.collection, cfg.collections, cfg.scenes, cfg.active_scene) = (collection, collections, scenes, active);
                    return Err(e);
                }
                Ok(old)
            }
            Action::SetScenes { scenes, active } => {
                let old = (std::mem::replace(&mut cfg.scenes, scenes.clone()), std::mem::replace(&mut cfg.active_scene, active.clone()));
                if let Err(e) = cfg.validate() {
                    (cfg.scenes, cfg.active_scene) = old;
                    return Err(e);
                }
                Ok(Action::SetScenes { scenes: old.0, active: old.1 })
            }
        }
    }
}

/// Historial acotado: guarda la acción inversa de cada cambio.
#[derive(Default)]
pub struct History {
    undo: Vec<Action>,
    redo: Vec<Action>,
}

const MAX_HISTORY: usize = 100;

impl History {
    /// Aplica `action` y la registra; un cambio nuevo borra lo que hubiera para rehacer.
    pub fn apply(&mut self, cfg: &mut Config, action: &Action) -> Result<(), String> {
        let inverse = action.apply(cfg)?;
        if self.undo.len() == MAX_HISTORY {
            self.undo.remove(0);
        }
        self.undo.push(inverse);
        self.redo.clear();
        Ok(())
    }

    /// Devuelve `false` si no hay nada que deshacer.
    pub fn undo(&mut self, cfg: &mut Config) -> Result<bool, String> {
        Self::step(cfg, &mut self.undo, &mut self.redo)
    }

    pub fn redo(&mut self, cfg: &mut Config) -> Result<bool, String> {
        Self::step(cfg, &mut self.redo, &mut self.undo)
    }

    fn step(cfg: &mut Config, from: &mut Vec<Action>, to: &mut Vec<Action>) -> Result<bool, String> {
        let Some(a) = from.pop() else { return Ok(false) };
        to.push(a.apply(cfg)?);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Filter;

    fn vol(source: &str, volume: f32) -> Action {
        Action::SetVolume { source: source.into(), volume }
    }

    #[test]
    fn undo_redo_roundtrip() {
        let mut cfg = Config::sample();
        let mut h = History::default();
        h.apply(&mut cfg, &vol("mic", 0.5)).unwrap();
        h.apply(&mut cfg, &Action::SetMuted { source: "escritorio".into(), muted: true }).unwrap();
        assert!(cfg.audio[0].muted && cfg.audio[1].volume == 0.5);

        assert!(h.undo(&mut cfg).unwrap());
        assert!(h.undo(&mut cfg).unwrap());
        assert_eq!(cfg, Config::sample());
        assert!(!h.undo(&mut cfg).unwrap());

        assert!(h.redo(&mut cfg).unwrap());
        assert_eq!(cfg.audio[1].volume, 0.5);
        h.apply(&mut cfg, &vol("mic", 0.8)).unwrap();
        assert!(!h.redo(&mut cfg).unwrap(), "un cambio nuevo borra lo que había para rehacer");
    }

    #[test]
    fn counters_undo_to_missing() {
        let mut cfg = Config::sample();
        let mut h = History::default();
        let set = |v| Action::SetCounter { name: "muertes".into(), value: Some(v) };
        h.apply(&mut cfg, &set(1)).unwrap();
        h.apply(&mut cfg, &set(2)).unwrap();
        assert_eq!(cfg.counters["muertes"], 2);
        assert!(h.undo(&mut cfg).unwrap());
        assert_eq!(cfg.counters["muertes"], 1);
        assert!(h.undo(&mut cfg).unwrap());
        assert!(cfg.counters.is_empty(), "deshacer el primero lo quita, no lo deja a 0");
        assert!(h.redo(&mut cfg).unwrap());
        assert_eq!(cfg.counters["muertes"], 1);
        assert!(Action::SetCounter { name: "con espacio".into(), value: Some(1) }.apply(&mut cfg).is_err());
    }

    #[test]
    fn fps_up_to_240_with_undo() {
        let mut cfg = Config::sample();
        let mut h = History::default();
        h.apply(&mut cfg, &Action::SetFps { fps: 180 }).unwrap();
        assert_eq!(cfg.video.fps, 180);
        assert!(h.apply(&mut cfg, &Action::SetFps { fps: 241 }).is_err() && h.apply(&mut cfg, &Action::SetFps { fps: 0 }).is_err());
        assert!(h.undo(&mut cfg).unwrap());
        assert_eq!(cfg.video.fps, 60);
    }

    #[test]
    fn mixer_settings_undo() {
        let mut cfg = Config::sample();
        let mut h = History::default();
        h.apply(&mut cfg, &Action::SetBalance { source: "mic".into(), balance: -0.5 }).unwrap();
        h.apply(&mut cfg, &Action::SetMono { source: "mic".into(), mono: true }).unwrap();
        h.apply(&mut cfg, &Action::SetMonitor { source: "mic".into(), monitor: true }).unwrap();
        h.apply(&mut cfg, &Action::SetMasterVolume { volume: 0.8 }).unwrap();
        h.apply(&mut cfg, &Action::SetDelay { source: "mic".into(), delay_ms: 120 }).unwrap();
        let route = |heard| Action::SetRoute { source: "escritorio".into(), target: "vertical".into(), heard };
        h.apply(&mut cfg, &route(false)).unwrap();
        h.apply(&mut cfg, &route(false)).unwrap(); // dos veces no duplica
        assert_eq!(cfg.audio[0].muted_on, ["vertical"]);
        assert!(h.apply(&mut cfg, &Action::SetRoute { source: "mic".into(), target: "tiktok".into(), heard: false }).is_err());
        assert!(h.apply(&mut cfg, &Action::SetDelay { source: "mic".into(), delay_ms: 5000 }).is_err());
        let chain: Vec<FilterSlot> = vec![Filter::named("ruido").unwrap().into(), Filter::named("compresor").unwrap().into()];
        h.apply(&mut cfg, &Action::SetFilters { source: "mic".into(), filters: chain.clone() }).unwrap();
        assert_eq!(cfg.audio[1].filters, chain);
        let bad = vec![Filter::Gain { db: 99.0 }.into()];
        assert!(h.apply(&mut cfg, &Action::SetFilters { source: "mic".into(), filters: bad }).is_err());
        let duck = |source: &str| vec![FilterSlot::from(Filter::Ducking { source: source.into(), threshold_db: -30.0, reduction_db: 12.0, attack_ms: 20.0, release_ms: 400.0 })];
        assert!(h.apply(&mut cfg, &Action::SetFilters { source: "escritorio".into(), filters: duck("escritorio") }).is_err(), "no se activa consigo misma");
        assert!(h.apply(&mut cfg, &Action::SetFilters { source: "escritorio".into(), filters: duck("nadie") }).is_err());
        h.apply(&mut cfg, &Action::SetFilters { source: "escritorio".into(), filters: duck("mic") }).unwrap();
        h.apply(&mut cfg, &Action::SetMixerHidden { source: "alertas".into(), hidden: true }).unwrap();
        assert!(cfg.audio[2].hidden_in_mixer);
        h.apply(&mut cfg, &Action::MoveSource { source: "mic".into(), to: 0 }).unwrap();
        h.apply(&mut cfg, &Action::MoveSource { source: "multimedia".into(), to: 99 }).unwrap();
        let order: Vec<&str> = cfg.audio.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(order, ["mic", "escritorio", "alertas", "multimedia"]);
        // micro concreto, fuentes nuevas y quitadas, con deshacer
        h.apply(&mut cfg, &Action::SetAudioDevice { source: "mic".into(), device: Some("{0.0.1.00000000}.{abc}".into()) }).unwrap();
        assert_eq!(cfg.source_mut("mic").unwrap().device.as_deref(), Some("{0.0.1.00000000}.{abc}"));
        assert!(h.apply(&mut cfg, &Action::SetAudioDevice { source: "escritorio".into(), device: None }).is_err(), "el escritorio no es un micro");
        h.undo(&mut cfg).unwrap();
        assert_eq!(cfg.source_mut("mic").unwrap().device, None);
        let mic2 = crate::config::AudioSource::new("mic-2", crate::config::SourceKind::Microphone);
        h.apply(&mut cfg, &Action::AddAudioSource { source: mic2.clone(), at: 1 }).unwrap();
        assert_eq!(cfg.audio[1].id, "mic-2");
        assert!(h.apply(&mut cfg, &Action::AddAudioSource { source: mic2.clone(), at: 0 }).is_err(), "nombre repetido");
        assert!(h.apply(&mut cfg, &Action::AddAudioSource { source: crate::config::AudioSource::new("con espacio", crate::config::SourceKind::Microphone), at: 0 }).is_err());
        h.apply(&mut cfg, &Action::RemoveAudioSource { id: "mic-2".into() }).unwrap();
        assert!(cfg.audio.iter().all(|a| a.id != "mic-2"));
        h.undo(&mut cfg).unwrap();
        assert_eq!(cfg.audio[1].id, "mic-2", "deshacer la devuelve a su puesto");
        h.undo(&mut cfg).unwrap();
        assert!(cfg.audio.iter().all(|a| a.id != "mic-2"));
        h.apply(&mut cfg, &Action::SetSceneVolume { scene: "pausa".into(), source: "mic".into(), volume: Some(0.3) }).unwrap();
        assert!(h.apply(&mut cfg, &Action::SetSceneVolume { scene: "pausa".into(), source: "mic".into(), volume: Some(3.0) }).is_err());
        assert_eq!(cfg.volume_now(&cfg.audio[0]), 1.0, "en «jugando» manda el global");
        h.apply(&mut cfg, &Action::SetScene { scene: "pausa".into() }).unwrap();
        assert_eq!(cfg.volume_now(&cfg.audio[0]), 0.3);
        cfg.validate().unwrap();
        assert!(cfg.audio[0].mono && cfg.audio[0].monitor && cfg.master_volume == 0.8, "mic, ya arriba del todo");
        while h.undo(&mut cfg).unwrap() {}
        assert_eq!(cfg, Config::sample());
    }

    #[test]
    fn scenes_switch_and_undo() {
        let mut cfg = Config::sample();
        let mut h = History::default();
        h.apply(&mut cfg, &Action::SetScene { scene: "pausa".into() }).unwrap();
        assert_eq!(cfg.active_scene, "pausa");
        assert!(h.apply(&mut cfg, &Action::SetScene { scene: "no-existe".into() }).is_err());
        h.undo(&mut cfg).unwrap();
        assert_eq!(cfg.active_scene, "jugando");
    }

    #[test]
    fn edits_the_scene_list_and_undoes_it() {
        let mut cfg = Config::sample();
        let mut h = History::default();
        let before = cfg.clone();
        let mut scenes = cfg.scenes.clone();
        scenes[0].id = "juego".into();
        scenes.reverse();
        h.apply(&mut cfg, &Action::SetScenes { scenes: scenes.clone(), active: "juego".into() }).unwrap();
        assert_eq!((cfg.scenes.clone(), cfg.active_scene.as_str()), (scenes.clone(), "juego"));
        // activa inexistente, nombre con espacios o vacía: no se toca nada
        for bad in [Action::SetScenes { scenes: scenes.clone(), active: "jugando".into() }, Action::SetScenes { scenes: vec![], active: "juego".into() }] {
            assert!(h.apply(&mut cfg, &bad).is_err());
        }
        scenes[0].id = "con espacio".into();
        assert!(h.apply(&mut cfg, &Action::SetScenes { scenes, active: "juego".into() }).is_err());
        h.undo(&mut cfg).unwrap();
        assert_eq!(cfg, before);
    }

    #[test]
    fn adds_and_removes_destinations_with_undo() {
        let mut cfg = Config::sample();
        let d = Destination { id: "kick".into(), canvas: "horizontal".into(), url: "clave:kick".into(), enabled: true, replay_seconds: 0, delay_seconds: 0, kbps: None, height: None, fps: None, split_minutes: 0, split_mb: 0, ..Default::default() };
        let undo_add = Action::AddDestination { dest: d.clone(), at: 99, muted_from: Vec::new() }.apply(&mut cfg).unwrap();
        assert_eq!(cfg.destinations.last(), Some(&d));
        assert!(Action::AddDestination { dest: d.clone(), at: 0, muted_from: Vec::new() }.apply(&mut cfg).is_err(), "repetido");
        cfg.audio[0].muted_on = vec!["kick".into()];
        let before = cfg.clone();
        let undo_rm = Action::RemoveDestination { id: "kick".into() }.apply(&mut cfg).unwrap();
        assert!(cfg.audio[0].muted_on.is_empty() && cfg.validate().is_ok());
        undo_rm.apply(&mut cfg).unwrap();
        assert_eq!(cfg, before, "deshacer lo deja igual, silencio incluido");
        Action::RemoveDestination { id: "kick".into() }.apply(&mut cfg).unwrap();
        assert!(undo_add.apply(&mut cfg).is_err(), "ya no está");
    }

    #[test]
    fn splits_only_recordings() {
        let mut cfg = Config::sample();
        let d = |id: &str, url: &str| Destination { id: id.into(), canvas: "horizontal".into(), url: url.into(), enabled: false, replay_seconds: 0, delay_seconds: 0, kbps: None, height: None, fps: None, split_minutes: 0, split_mb: 0, ..Default::default() };
        cfg.destinations = vec![d("rec", "grabaciones/directo.mkv"), d("kick", "clave:kick")];
        let mut h = History::default();
        h.apply(&mut cfg, &Action::SetDestinationSplit { id: "rec".into(), minutes: 30, mb: 2000 }).unwrap();
        assert_eq!((cfg.destinations[0].split_minutes, cfg.destinations[0].split_mb), (30, 2000));
        assert!(h.apply(&mut cfg, &Action::SetDestinationSplit { id: "kick".into(), minutes: 30, mb: 0 }).is_err(), "una emisión no se divide");
        assert!(h.apply(&mut cfg, &Action::SetDestinationSplit { id: "rec".into(), minutes: 0, mb: 1 }).is_err(), "demasiado pequeño");
        h.undo(&mut cfg).unwrap();
        assert_eq!((cfg.destinations[0].split_minutes, cfg.destinations[0].split_mb), (0, 0));
    }

    #[test]
    fn reads_automation_triggers() {
        use crate::config::Trigger;
        for t in ["abre osu!.exe", "cierra League of Legends.exe", "activa osu!.exe", "empieza-directo", "termina-directo", "cada 30", "conecta", "cae twitch", "reconecta tiktok", "cpu-alta 90 10", "gpu-alta 95 30", "fps-bajo 50", "empieza-grabacion", "termina-grabacion", "replay-guardado"] {
            assert_eq!(Trigger::parse(t).unwrap().text(), t);
        }
        assert!(Trigger::parse("abre").is_err() && Trigger::parse("cada 0").is_err() && Trigger::parse("nunca").is_err());
        assert!(Trigger::parse("cpu-alta 101 5").is_err() && Trigger::parse("gpu-alta 90").is_err() && Trigger::parse("fps-bajo 0").is_err());
        let mut cfg = Config::sample();
        let a = |name: &str| crate::config::Automation { name: name.into(), enabled: true, when: Trigger::StreamStarts, conditions: None, actions: vec!["escena jugando".into()] };
        let mut h = History::default();
        assert!(h.apply(&mut cfg, &Action::SetAutomations { automations: vec![a("x"), a("x")] }).is_err(), "nombres repetidos");
        assert!(cfg.automations.is_empty());
        h.apply(&mut cfg, &Action::SetAutomations { automations: vec![a("x")] }).unwrap();
        h.undo(&mut cfg).unwrap();
        assert!(cfg.automations.is_empty());
    }

    #[test]
    fn parses_and_evaluates_conditions() {
        use crate::config::Cond;
        for t in ["en-directo", "no grabando", "abierto osu!.exe y delante osu!.exe", "en-directo o grabando", "(en-directo o grabando) y no escena pausa", "no (abierto a.exe y abierto b.exe)", "hora 22:00-02:00"] {
            assert_eq!(Cond::parse(t).unwrap().text(), t, "{t}");
        }
        assert!(Cond::parse("hora 25:00-01:00").is_err() && Cond::parse("abierto").is_err() && Cond::parse("(en-directo").is_err() && Cond::parse("en-directo y").is_err());
        // «y» va antes que «o»: a o b y c = a o (b y c)
        let c = Cond::parse("en-directo o grabando y escena pausa").unwrap();
        let atoms = |live: bool, rec: bool, scene: &'static str| move |a: &Cond| match a {
            Cond::Live => live,
            Cond::Recording => rec,
            Cond::Scene { scene: s } => s == scene,
            _ => false,
        };
        assert!(c.eval(&atoms(true, false, "x")));
        assert!(!c.eval(&atoms(false, true, "x")));
        assert!(c.eval(&atoms(false, true, "pausa")));
        assert!(Cond::parse("no en-directo").unwrap().eval(&atoms(false, false, "")));
        let night = Cond::parse("hora 22:00-02:00").unwrap();
        assert!(night.time_matches(23 * 60) && night.time_matches(60) && !night.time_matches(12 * 60));
        assert!(Cond::parse("hora 08:00-09:30").unwrap().time_matches(9 * 60 + 30));
        // las configuraciones de antes (sin condiciones ni campos de vídeo nuevos) siguen cargando
        let old: crate::config::Automation = serde_json::from_str(r#"{"name":"x","when":{"evento":"stream-starts"},"actions":["escena jugando"]}"#).unwrap();
        assert!(old.conditions.is_none() && old.enabled);
        let v: crate::config::Video = serde_json::from_str(r#"{"fps":60,"kbps":6000}"#).unwrap();
        assert_eq!((v.audio_lead_ms, v.profile), (40, crate::config::PerfProfile::Equilibrado));
    }

    #[test]
    fn exports_and_imports_automations() {
        use crate::config::{Automation, Cond, Trigger};
        let a = Automation { name: "caida".into(), enabled: true, when: Trigger::DestDown { dest: "twitch".into() }, conditions: Some(Cond::parse("en-directo y no escena pausa").unwrap()), actions: vec!["escena pausa".into()] };
        let text = crate::config::automations_to_json(std::slice::from_ref(&a));
        assert_eq!(crate::config::automations_from_json(&text).unwrap(), vec![a]);
        assert!(crate::config::automations_from_json("{}").is_err());
        assert!(crate::config::automations_from_json(r#"[{"name":"mal nombre","when":{"evento":"stream-starts"},"actions":["x"]}]"#).is_err());
    }

    #[test]
    fn sets_audio_lead_and_profile() {
        let mut cfg = Config::sample();
        let mut h = History::default();
        h.apply(&mut cfg, &Action::SetAudioLead { ms: 80 }).unwrap();
        assert!(h.apply(&mut cfg, &Action::SetAudioLead { ms: 301 }).is_err());
        h.apply(&mut cfg, &Action::SetPerfProfile { profile: crate::config::PerfProfile::Rendimiento }).unwrap();
        assert_eq!((cfg.video.audio_lead_ms, cfg.video.profile.preview_fps(60)), (80, 30));
        h.undo(&mut cfg).unwrap();
        h.undo(&mut cfg).unwrap();
        assert_eq!((cfg.video.audio_lead_ms, cfg.video.profile), (40, crate::config::PerfProfile::Equilibrado));
    }

    #[test]
    fn changes_the_transition_kind_and_undoes_it() {
        use crate::config::TransitionKind;
        let mut cfg = Config::sample();
        let mut h = History::default();
        h.apply(&mut cfg, &Action::SetTransitionKind { kind: TransitionKind::Slide }).unwrap();
        assert_eq!(cfg.transition_kind, TransitionKind::Slide);
        h.undo(&mut cfg).unwrap();
        assert_eq!(cfg.transition_kind, TransitionKind::Fade);
        assert_eq!(TransitionKind::named("barrido"), Some(TransitionKind::Wipe));
        assert_eq!(TransitionKind::named("otra"), None);
    }

    #[test]
    fn transition_params_and_canvas_transition_undo() {
        use crate::config::{Transition, TransitionKind};
        let mut cfg = Config::default();
        let mut h = History::default();
        h.apply(&mut cfg, &Action::SetTransitionParams { file: Some("s.webm".into()), cut_ms: Some(400), softness: None }).unwrap();
        assert_eq!((cfg.transition_file.as_str(), cfg.transition_cut_ms, cfg.transition_softness), ("s.webm", 400, 0.0));
        assert!(h.apply(&mut cfg, &Action::SetTransitionParams { file: None, cut_ms: None, softness: Some(2.0) }).is_err());
        h.undo(&mut cfg).unwrap();
        assert_eq!((cfg.transition_file.as_str(), cfg.transition_cut_ms), ("", 0));
        let t = Transition { kind: TransitionKind::Luma, ms: 800, ..Default::default() };
        h.apply(&mut cfg, &Action::SetCanvasTransition { id: "vertical".into(), transition: Some(t.clone()) }).unwrap();
        assert_eq!(cfg.canvases[1].transition, Some(t));
        h.undo(&mut cfg).unwrap();
        assert_eq!(cfg.canvases[1].transition, None);
        assert!(h.apply(&mut cfg, &Action::SetCanvasTransition { id: "otro".into(), transition: None }).is_err());
    }

    #[test]
    fn moves_a_layer_and_undoes_it() {
        let mut cfg = Config::sample();
        let mut h = History::default();
        let before = cfg.clone();
        let rect = Some(Rect { x: 10, y: 20, w: 300, h: 200 });
        let set = |layer, rect: Option<Rect>| Action::SetLayerRect { scene: "jugando".into(), canvas: "horizontal".into(), layer, rect, stretch: rect.is_some() };
        h.apply(&mut cfg, &set(0, rect)).unwrap();
        assert_eq!(cfg.scene("jugando").unwrap().layers["horizontal"][0].rect, rect);
        assert!(cfg.scene("jugando").unwrap().layers["horizontal"][0].stretch);
        assert!(h.apply(&mut cfg, &set(99, rect)).is_err());
        assert!(h.apply(&mut cfg, &set(0, Some(Rect { x: 0, y: 0, w: 0, h: 5 }))).is_err());
        let at = |layer| (String::from("jugando"), String::from("horizontal"), layer);
        let (scene, canvas, layer) = at(0);
        h.apply(&mut cfg, &Action::SetLayerCrop { scene: scene.clone(), canvas: canvas.clone(), layer, crop: Some(Crop { left: 10, ..Default::default() }) }).unwrap();
        h.apply(&mut cfg, &Action::SetLayerRotation { scene: scene.clone(), canvas: canvas.clone(), layer, rotation: 90.0 }).unwrap();
        h.apply(&mut cfg, &Action::SetLayerLocked { scene: scene.clone(), canvas: canvas.clone(), layer, locked: true }).unwrap();
        h.apply(&mut cfg, &Action::SetLayerHidden { scene: scene.clone(), canvas: canvas.clone(), layer, hidden: true }).unwrap();
        assert!(cfg.scene(&scene).unwrap().layers[&canvas][layer].hidden);
        h.undo(&mut cfg).unwrap();
        assert!(h.apply(&mut cfg, &Action::SetLayerOpacity { scene: scene.clone(), canvas: canvas.clone(), layer, opacity: 1.5 }).is_err());
        h.apply(&mut cfg, &Action::SetLayerOpacity { scene: scene.clone(), canvas: canvas.clone(), layer, opacity: 0.5 }).unwrap();
        h.apply(&mut cfg, &Action::SetLayerFlip { scene: scene.clone(), canvas: canvas.clone(), layer, flip: true }).unwrap();
        assert_eq!(cfg.scene(&scene).unwrap().layers[&canvas][layer].opacity, 0.5);
        h.undo(&mut cfg).unwrap();
        h.undo(&mut cfg).unwrap();
        assert_eq!(cfg.scene(&scene).unwrap().layers[&canvas][layer].opacity, 1.0);
        let c = crate::ColorAdjust { brightness: 0.1, contrast: 1.2, saturation: 0.0, gamma: 1.0 };
        assert!(h.apply(&mut cfg, &Action::SetLayerColor { scene: scene.clone(), canvas: canvas.clone(), layer, color: Some(crate::ColorAdjust { gamma: 0.0, ..c }) }).is_err());
        h.apply(&mut cfg, &Action::SetLayerColor { scene: scene.clone(), canvas: canvas.clone(), layer, color: Some(c) }).unwrap();
        assert_eq!(cfg.scene(&scene).unwrap().layers[&canvas][layer].color, Some(c));
        h.undo(&mut cfg).unwrap();
        assert_eq!(cfg.scene(&scene).unwrap().layers[&canvas][layer].color, None);
        let k = crate::ChromaKey { color: "#00FF00".into(), similarity: 0.4, smoothness: 0.08, spill: 0.1 };
        assert!(h.apply(&mut cfg, &Action::SetLayerKey { scene: scene.clone(), canvas: canvas.clone(), layer, key: Some(crate::ChromaKey { color: "verde".into(), ..k.clone() }) }).is_err());
        h.apply(&mut cfg, &Action::SetLayerKey { scene: scene.clone(), canvas: canvas.clone(), layer, key: Some(k.clone()) }).unwrap();
        assert_eq!(cfg.scene(&scene).unwrap().layers[&canvas][layer].key, Some(k));
        h.undo(&mut cfg).unwrap();
        assert_eq!(cfg.scene(&scene).unwrap().layers[&canvas][layer].key, None);
        let f = crate::Frame { radius: 24.0, width: 4.0, color: "#7C6CF2".into() };
        assert!(h.apply(&mut cfg, &Action::SetLayerFrame { scene: scene.clone(), canvas: canvas.clone(), layer, frame: Some(crate::Frame { width: -1.0, ..f.clone() }) }).is_err());
        h.apply(&mut cfg, &Action::SetLayerFrame { scene: scene.clone(), canvas: canvas.clone(), layer, frame: Some(f.clone()) }).unwrap();
        assert_eq!(cfg.scene(&scene).unwrap().layers[&canvas][layer].frame, Some(f));
        h.undo(&mut cfg).unwrap();
        assert_eq!(cfg.scene(&scene).unwrap().layers[&canvas][layer].frame, None);
        assert!(h.apply(&mut cfg, &Action::SetLayerRotation { scene, canvas, layer, rotation: f32::NAN }).is_err());
        let l = &cfg.scene("jugando").unwrap().layers["horizontal"][0];
        assert_eq!((l.crop.unwrap().left, l.rotation, l.locked), (10, 90.0, true));
        for _ in 0..4 {
            h.undo(&mut cfg).unwrap();
        }
        assert_eq!(cfg, before);
    }

    #[test]
    fn video_filters_and_fit_undo() {
        let mut cfg = Config::sample();
        let mut h = History::default();
        let before = cfg.clone();
        let (scene, canvas) = (String::from("jugando"), String::from("horizontal"));
        let fx = crate::VideoFx { blur: 3.0, blend: crate::BlendMode::Add, off: vec!["desenfoque".into()], ..Default::default() };
        h.apply(&mut cfg, &Action::SetLayerFx { scene: scene.clone(), canvas: canvas.clone(), layer: 0, fx: fx.clone() }).unwrap();
        assert_eq!(cfg.scene(&scene).unwrap().layers[&canvas][0].fx, fx);
        let bad = crate::VideoFx { blur: 99.0, ..Default::default() };
        assert!(h.apply(&mut cfg, &Action::SetLayerFx { scene: scene.clone(), canvas: canvas.clone(), layer: 0, fx: bad }).is_err());
        assert!(h.apply(&mut cfg, &Action::SetLayerFx { scene: scene.clone(), canvas: canvas.clone(), layer: 9, fx: fx.clone() }).is_err());
        h.apply(&mut cfg, &Action::SetLayerFit { scene: scene.clone(), canvas: canvas.clone(), layer: 0, stretch: false, fill: true }).unwrap();
        assert!(cfg.scene(&scene).unwrap().layers[&canvas][0].fill);
        while h.undo(&mut cfg).unwrap() {}
        assert_eq!(cfg, before);
    }

    #[test]
    fn invalid_actions_change_nothing() {
        let mut cfg = Config::sample();
        let mut h = History::default();
        assert!(h.apply(&mut cfg, &vol("mic", 3.0)).is_err());
        assert!(h.apply(&mut cfg, &vol("no-existe", 1.0)).is_err());
        assert!(h.apply(&mut cfg, &Action::SetBalance { source: "mic".into(), balance: 1.5 }).is_err());
        assert!(h.apply(&mut cfg, &Action::SetMasterVolume { volume: -0.1 }).is_err());
        assert_eq!(cfg, Config::sample());
        assert!(!h.undo(&mut cfg).unwrap());
    }

    #[test]
    fn resizes_a_canvas_and_undoes_it() {
        let mut cfg = Config::sample();
        let mut h = History::default();
        let id = cfg.canvases[0].id.clone();
        let before = (cfg.canvases[0].width, cfg.canvases[0].height);
        h.apply(&mut cfg, &Action::SetCanvasSize { id: id.clone(), width: 1280, height: 720 }).unwrap();
        assert_eq!((cfg.canvases[0].width, cfg.canvases[0].height), (1280, 720));
        // impar o fuera de rango: no cambia nada
        assert!(h.apply(&mut cfg, &Action::SetCanvasSize { id: id.clone(), width: 1281, height: 720 }).is_err());
        assert!(h.apply(&mut cfg, &Action::SetCanvasSize { id: "no-existe".into(), width: 1280, height: 720 }).is_err());
        assert_eq!((cfg.canvases[0].width, cfg.canvases[0].height), (1280, 720));
        h.undo(&mut cfg).unwrap();
        assert_eq!((cfg.canvases[0].width, cfg.canvases[0].height), before);
    }

    #[test]
    fn actions_serialize_as_tagged_json() {
        let json = serde_json::to_string(&vol("mic", 0.5)).unwrap();
        assert_eq!(json, r#"{"action":"set_volume","source":"mic","volume":0.5}"#);
        assert_eq!(serde_json::from_str::<Action>(&json).unwrap(), vol("mic", 0.5));
    }
}

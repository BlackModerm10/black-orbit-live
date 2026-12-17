//! Acciones y su historial de deshacer/rehacer.

use serde::{Deserialize, Serialize};

use crate::config::{Config, Crop, Destination, Filter, MAX_DELAY_MS, MAX_VOLUME, Rect, Scene};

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
    SetFilters { source: String, filters: Vec<Filter> },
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
    /// Un destino nuevo en el puesto `at` (al final si no cabe). Empieza a funcionar al reabrir la app.
    /// `muted_from`: fuentes de audio que estaban silenciadas en él (al deshacer un borrado vuelven a estarlo).
    AddDestination { dest: Destination, at: usize, #[serde(default)] muted_from: Vec<String> },
    RemoveDestination { id: String },
    /// Duración del fundido entre escenas (0 = corte).
    SetTransition { ms: u32 },
    SetTransitionKind { kind: crate::config::TransitionKind },
    /// Los chats que se leen, enteros.
    SetChat { chat: Vec<crate::config::ChatChannel> },
    /// Todas las automatizaciones.
    SetAutomations { automations: Vec<crate::config::Automation> },
    /// FPS de los lienzos (1–240); el motor los usa al reabrir la app.
    SetFps { fps: u32 },
    /// Todos los atajos (combinación → comando). Se registran al arrancar.
    SetHotkeys { hotkeys: std::collections::BTreeMap<String, String> },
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
                let s = cfg.source_mut(source)?;
                let old = std::mem::replace(&mut s.filters, filters.clone());
                Ok(Action::SetFilters { source: source.clone(), filters: old })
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
            Action::SetFps { fps } => {
                if !(1..=240).contains(fps) {
                    return Err(format!("FPS no válidos: {fps} (1–240)"));
                }
                Ok(Action::SetFps { fps: std::mem::replace(&mut cfg.video.fps, *fps) })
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
        let chain = vec![Filter::named("ruido").unwrap(), Filter::named("compresor").unwrap()];
        h.apply(&mut cfg, &Action::SetFilters { source: "mic".into(), filters: chain.clone() }).unwrap();
        assert_eq!(cfg.audio[1].filters, chain);
        let bad = vec![Filter::Gain { db: 99.0 }];
        assert!(h.apply(&mut cfg, &Action::SetFilters { source: "mic".into(), filters: bad }).is_err());
        assert!(cfg.audio[1].mono && cfg.audio[1].monitor && cfg.master_volume == 0.8);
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
        let d = Destination { id: "kick".into(), canvas: "horizontal".into(), url: "clave:kick".into(), enabled: true, replay_seconds: 0, delay_seconds: 0, kbps: None, height: None, fps: None };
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
    fn reads_automation_triggers() {
        use crate::config::Trigger;
        for t in ["abre osu!.exe", "cierra League of Legends.exe", "activa osu!.exe", "empieza-directo", "termina-directo", "cada 30"] {
            assert_eq!(Trigger::parse(t).unwrap().text(), t);
        }
        assert!(Trigger::parse("abre").is_err() && Trigger::parse("cada 0").is_err() && Trigger::parse("nunca").is_err());
        let mut cfg = Config::sample();
        let a = |name: &str| crate::config::Automation { name: name.into(), enabled: true, when: Trigger::StreamStarts, actions: vec!["escena jugando".into()] };
        let mut h = History::default();
        assert!(h.apply(&mut cfg, &Action::SetAutomations { automations: vec![a("x"), a("x")] }).is_err(), "nombres repetidos");
        assert!(cfg.automations.is_empty());
        h.apply(&mut cfg, &Action::SetAutomations { automations: vec![a("x")] }).unwrap();
        h.undo(&mut cfg).unwrap();
        assert!(cfg.automations.is_empty());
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
    fn actions_serialize_as_tagged_json() {
        let json = serde_json::to_string(&vol("mic", 0.5)).unwrap();
        assert_eq!(json, r#"{"action":"set_volume","source":"mic","volume":0.5}"#);
        assert_eq!(serde_json::from_str::<Action>(&json).unwrap(), vol("mic", 0.5));
    }
}

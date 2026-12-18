//! Escenas que entran y salen de la app: importar una colección de OBS (ESC-12), exportar e importar colecciones con
//! sus archivos para compartirlas (ESC-04, NEW-09) y plantillas de escena (ESC-13).

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Action,
    config::{Canvas, Config, Crop, Layer, Rect, Scene, Visual, mask_url},
};

/// Una colección leída de fuera, lista para añadirse; `report` dice lo que no se pudo traer.
#[derive(Debug, Clone, PartialEq)]
pub struct Imported {
    pub name: String,
    pub scenes: Vec<Scene>,
    pub active: String,
    pub report: Vec<String>,
}

/// Nombre válido de escena o colección: los comandos separan por espacios.
fn ident(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join("-");
    if s.is_empty() { "importada".into() } else { s }
}

/// `base` si está libre; si no, `base-2`, `base-3`…
fn free(base: &str, taken: impl Fn(&str) -> bool) -> String {
    (1..).map(|i| if i == 1 { base.to_string() } else { format!("{base}-{i}") }).find(|n| !taken(n)).unwrap()
}

/// La resolución base de OBS (`BaseCX`/`BaseCY` de la sección `[Video]` de basic.ini).
pub fn obs_base(ini: &str) -> Option<(u32, u32)> {
    let get = |k: &str| ini.lines().find_map(|l| l.trim().strip_prefix(k)?.trim_start().strip_prefix('=')?.trim().parse::<u32>().ok());
    Some((get("BaseCX")?, get("BaseCY")?)).filter(|(w, h)| *w > 0 && *h > 0)
}

/// La resolución base del perfil de OBS junto a `basic/scenes/<colección>.json`; si no se encuentra, 1920×1080.
pub fn obs_base_near(json: &Path) -> (u32, u32) {
    // shortcut: toma el primer perfil que se lea; con varios perfiles de distinto tamaño puede no ser el de esa colección
    let profiles = json.parent().and_then(Path::parent).map(|basic| basic.join("profiles"));
    profiles
        .and_then(|p| fs::read_dir(p).ok())
        .into_iter()
        .flatten()
        .flatten()
        .find_map(|e| obs_base(&fs::read_to_string(e.path().join("basic.ini")).ok()?))
        .unwrap_or((1920, 1080))
}

/// Color de OBS (0xAABBGGRR) → #RRGGBBAA.
fn obs_color(abgr: u64) -> String {
    let c = abgr as u32;
    format!("#{:02X}{:02X}{:02X}{:02X}", c & 0xFF, (c >> 8) & 0xFF, (c >> 16) & 0xFF, c >> 24)
}

/// Ancho y alto de un PNG o un JPG por su cabecera (para colocar una imagen escalada como en OBS).
fn image_size(path: &Path) -> Option<(f32, f32)> {
    let b = fs::read(path).ok()?;
    if b.starts_with(b"\x89PNG") {
        let be = |i: usize| Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?) as f32);
        return Some((be(16)?, be(20)?));
    }
    if b.starts_with(&[0xFF, 0xD8]) {
        let mut i = 2;
        while i + 9 < b.len() && b[i] == 0xFF {
            let m = b[i + 1];
            // SOF0…SOF15 llevan el tamaño (C4, C8 y CC son otras cosas)
            if (0xC0..=0xCF).contains(&m) && ![0xC4, 0xC8, 0xCC].contains(&m) {
                return Some((u16::from_be_bytes([b[i + 7], b[i + 8]]) as f32, u16::from_be_bytes([b[i + 5], b[i + 6]]) as f32));
            }
            i += 2 + u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
        }
    }
    None
}

/// Convierte una colección de escenas de OBS (`basic/scenes/*.json`) con lienzo base `base` a capas del lienzo `canvas`.
pub fn import_obs(text: &str, base: (u32, u32), canvas: &Canvas) -> Result<Imported, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("no es una colección de escenas de OBS: {e}"))?;
    let sources = v["sources"].as_array().ok_or("no es una colección de escenas de OBS (no tiene «sources»)")?;
    let by_name: BTreeMap<&str, &Value> = sources.iter().filter_map(|s| Some((s["name"].as_str()?, s))).collect();
    let mut order: Vec<&str> = v["scene_order"].as_array().map(|a| a.iter().filter_map(|s| s["name"].as_str()).collect()).unwrap_or_default();
    for s in sources.iter().filter(|s| s["id"] == "scene") {
        if let Some(n) = s["name"].as_str()
            && !order.contains(&n)
        {
            order.push(n);
        }
    }
    if order.is_empty() {
        return Err("la colección de OBS no tiene escenas".into());
    }
    let mut ids: BTreeMap<&str, String> = BTreeMap::new();
    for n in &order {
        let id = free(&ident(n), |c| ids.values().any(|v| v == c));
        ids.insert(n, id);
    }
    let k = (canvas.width as f32 / base.0 as f32, canvas.height as f32 / base.1 as f32);
    let (mut skipped, mut scenes) = (Vec::<String>::new(), Vec::new());
    for n in &order {
        let items = by_name.get(n).and_then(|s| s["settings"]["items"].as_array()).cloned().unwrap_or_default();
        let mut layers = Vec::new();
        // en OBS el primer elemento es el de abajo, como en BOL
        for it in &items {
            let name = it["name"].as_str().unwrap_or("");
            match by_name.get(name).ok_or("no está en el archivo".to_string()).and_then(|s| obs_layer(s, it, &ids, base, k)) {
                Ok(l) => layers.push(l),
                Err(e) => {
                    let e = format!("{name} ({e})");
                    if !skipped.contains(&e) {
                        skipped.push(e);
                    }
                }
            }
        }
        scenes.push(Scene { id: ids[n].clone(), layers: BTreeMap::from([(canvas.id.clone(), layers)]), volumes: BTreeMap::new(), folder: None, transition: None });
    }
    let active = v["current_scene"].as_str().and_then(|c| ids.get(c)).cloned().unwrap_or_else(|| scenes[0].id.clone());
    let report = if skipped.is_empty() { Vec::new() } else { vec![format!("{} fuentes no convertidas: {}", skipped.len(), skipped.join(", "))] };
    Ok(Imported { name: ident(v["name"].as_str().unwrap_or("obs")), scenes, active, report })
}

/// Una fuente de OBS colocada en una escena (`it`) → capa de BOL, con su transformación pasada al lienzo de destino.
fn obs_layer(src: &Value, it: &Value, ids: &BTreeMap<&str, String>, base: (u32, u32), (kx, ky): (f32, f32)) -> Result<Layer, String> {
    let set = &src["settings"];
    let s = |key: &str| set[key].as_str().unwrap_or("").to_string();
    let num = |key: &str, def: f64| set[key].as_f64().unwrap_or(def) as f32;
    let full = (base.0 as f32, base.1 as f32);
    let id = src["id"].as_str().unwrap_or("");
    // la fuente y su tamaño propio; sin saberlo (capturas, vídeos), el del lienzo base de OBS
    let (source, size) = match id {
        "image_source" => {
            let path = s("file");
            let size = image_size(Path::new(&path));
            (Visual::Image { path }, size)
        }
        "color_source" | "color_source_v2" | "color_source_v3" => (Visual::Color { color: obs_color(set["color"].as_u64().unwrap_or(0xFFD1D1D1)) }, Some((num("width", full.0 as f64), num("height", full.1 as f64)))),
        "text_gdiplus" | "text_gdiplus_v2" | "text_gdiplus_v3" | "text_ft2_source" | "text_ft2_source_v2" => {
            let text = s("text");
            let size = set["font"]["size"].as_f64().unwrap_or(32.0) as f32;
            let color = set[if id.starts_with("text_ft2") { "color1" } else { "color" }].as_u64().unwrap_or(0xFFFFFFFF);
            // shortcut: el recuadro del texto se estima (0,6 em por letra); OBS lo mide con la fuente real
            let longest = text.lines().map(|l| l.chars().count()).max().unwrap_or(1).max(1) as f32;
            let lines = text.lines().count().max(1) as f32;
            let font = set["font"]["face"].as_str().unwrap_or("Segoe UI").to_string();
            (Visual::Text { text, font, size, color: obs_color(color), bold: set["font"]["flags"].as_u64().unwrap_or(0) & 1 != 0, file: None }, Some((longest * size * 0.6, lines * size * 1.3)))
        }
        "browser_source" => {
            let (w, h) = (num("width", 800.0), num("height", 600.0));
            let url = if set["is_local_file"].as_bool() == Some(true) { format!("file:///{}", s("local_file").replace('\\', "/")) } else { s("url") };
            (Visual::Web { url, width: w as u32, height: h as u32 }, Some((w, h)))
        }
        "window_capture" | "game_capture" => {
            // «título:clase:programa.exe»
            let window = s("window");
            match window.rsplit(':').next().filter(|e| !e.is_empty()) {
                Some(exe) => (Visual::Window { exe: exe.to_string() }, None),
                None if id == "game_capture" => (Visual::Game, None),
                None => return Err("sin ventana elegida".into()),
            }
        }
        "monitor_capture" => (Visual::Display { index: set["monitor"].as_u64().unwrap_or(0) as usize }, None),
        // «nombre de la cámara:\\?\usb#…»
        "dshow_input" => (Visual::Webcam { device: s("video_device_id").split(':').next().filter(|d| !d.is_empty()).map(String::from), mode: None }, Some((1280.0, 720.0))),
        "ffmpeg_source" if set["is_local_file"].as_bool() != Some(false) => (Visual::Media { path: s("local_file"), repeat: set["looping"].as_bool().unwrap_or(false), more: vec![], shuffle: false }, None),
        "ffmpeg_source" => return Err("vídeo de red".into()),
        "scene" => (Visual::Scene { scene: ids.get(src["name"].as_str().unwrap_or("")).cloned().ok_or("escena desconocida")? }, None),
        "" => return Err("sin tipo".into()),
        other => return Err(format!("{other} sin equivalente")),
    };
    let (w0, h0) = size.unwrap_or(full);
    let item = |a: &str, b: &str, def: f64| it[a][b].as_f64().unwrap_or(def) as f32;
    let px = |key: &str| it[key].as_u64().unwrap_or(0) as u32;
    let crop = Crop { left: px("crop_left"), top: px("crop_top"), right: px("crop_right"), bottom: px("crop_bottom") };
    let (sx, sy) = (item("scale", "x", 1.0), item("scale", "y", 1.0));
    let bounds = it["bounds_type"].as_u64().unwrap_or(0);
    let (w, h) = if bounds != 0 {
        (item("bounds", "x", 0.0), item("bounds", "y", 0.0))
    } else {
        ((w0 - (crop.left + crop.right) as f32).max(1.0) * sx.abs(), (h0 - (crop.top + crop.bottom) as f32).max(1.0) * sy.abs())
    };
    // `pos` es el punto de anclaje (por defecto arriba a la izquierda): 1 izquierda, 2 derecha, 4 arriba, 8 abajo
    let align = it["align"].as_u64().unwrap_or(5);
    let ox = if align & 1 != 0 { 0.0 } else if align & 2 != 0 { w } else { w / 2.0 };
    let oy = if align & 4 != 0 { 0.0 } else if align & 8 != 0 { h } else { h / 2.0 };
    // OBS gira alrededor del anclaje y BOL alrededor del centro: se pone el centro donde lo deja OBS
    let rot = it["rot"].as_f64().unwrap_or(0.0) as f32 % 360.0;
    let (sin, cos) = rot.to_radians().sin_cos();
    let (dx, dy) = (w / 2.0 - ox, h / 2.0 - oy);
    let (cx, cy) = (item("pos", "x", 0.0) + dx * cos - dy * sin, item("pos", "y", 0.0) + dx * sin + dy * cos);
    let mut l = Layer::of(source);
    l.rect = Some(Rect { x: ((cx - w / 2.0) * kx).round() as i32, y: ((cy - h / 2.0) * ky).round() as i32, w: ((w * kx).round() as i32).max(1), h: ((h * ky).round() as i32).max(1) });
    // sin caja OBS escala la fuente a ese tamaño; con caja: 1 estirar, 3 rellenar, el resto encajar
    (l.stretch, l.fill) = (bounds <= 1, bounds == 3);
    l.crop = (crop != Crop::default()).then_some(crop);
    (l.rotation, l.flip) = (rot, sx < 0.0);
    (l.hidden, l.locked) = (!it["visible"].as_bool().unwrap_or(true), it["locked"].as_bool().unwrap_or(false));
    l.name = it["name"].as_str().filter(|n| !n.is_empty()).map(|n| n.chars().take(60).collect());
    if let Visual::Text { size, .. } = &mut l.source {
        // el texto se dibuja a su tamaño: lleva la escala de OBS y la del lienzo
        *size = (*size * if bounds == 0 { sy.abs() } else { 1.0 } * ky).clamp(1.0, 1000.0);
    }
    l.validate()?;
    Ok(l)
}

/// Archivo .bolcol: una colección con sus escenas y capas; nunca destinos ni claves.
#[derive(Serialize, Deserialize)]
struct Bolcol {
    bolcol: u32,
    name: String,
    active: String,
    scenes: Vec<Scene>,
}

/// Rutas de archivo de una escena: imagen, vídeo y su lista, presentación (archivos o carpetas), texto leído de un
/// archivo, LUT, máscara y el vídeo o la imagen de su transición de entrada.
fn paths_mut(sc: &mut Scene) -> Vec<&mut String> {
    let mut v = Vec::new();
    for l in sc.layers.values_mut().flatten() {
        match &mut l.source {
            Visual::Image { path } => v.push(path),
            Visual::Media { path, more, .. } => {
                v.push(path);
                v.extend(more.iter_mut());
            }
            Visual::Slideshow { paths, .. } => v.extend(paths.iter_mut()),
            Visual::Text { file: Some(f), .. } => v.push(f),
            _ => {}
        }
        if let Some(x) = &mut l.fx.lut {
            v.push(&mut x.path);
        }
        if let Some(x) = &mut l.fx.mask {
            v.push(&mut x.path);
        }
    }
    if let Some(t) = sc.transition.as_mut().filter(|t| !t.file.is_empty()) {
        v.push(&mut t.file);
    }
    v
}

/// El enlace sin su parte privada (los de alertas llevan el token): «https://servidor/vuelve-a-pegar-el-enlace».
pub fn strip_token(url: &str) -> String {
    let m = mask_url(url);
    match m.strip_suffix("/…") {
        Some(host) => format!("{host}/vuelve-a-pegar-el-enlace"),
        None => m,
    }
}

/// Escribe la colección en `file` (.bolcol) y copia junto a él, en «<nombre>-archivos», las imágenes, vídeos, LUT y
/// máscaras que usa, con rutas relativas. Los enlaces web pierden el token. Devuelve el informe.
pub fn export_collection(name: &str, active: &str, scenes: &[Scene], file: &Path) -> Result<Vec<String>, String> {
    let stem = file.file_stem().ok_or("falta el nombre del archivo")?.to_string_lossy().into_owned();
    let folder = format!("{stem}-archivos");
    let dir = file.with_file_name(&folder);
    let mut scenes = scenes.to_vec();
    let (mut copied, mut report) = (BTreeMap::<String, String>::new(), Vec::new());
    for l in scenes.iter_mut().flat_map(|s| s.layers.values_mut().flatten()) {
        if let Visual::Web { url, .. } = &mut l.source {
            *url = strip_token(url);
        }
    }
    for p in scenes.iter_mut().flat_map(paths_mut) {
        if let Some(rel) = copied.get(p.as_str()) {
            *p = rel.clone();
            continue;
        }
        let src = PathBuf::from(p.as_str());
        if !src.is_file() && !src.is_dir() {
            report.push(format!("no encontrado, se deja la ruta: {p}"));
            continue;
        }
        fs::create_dir_all(&dir).map_err(|e| format!("no puedo crear {}: {e}", dir.display()))?;
        let (st, ext) = (src.file_stem().map_or("archivo".into(), |f| f.to_string_lossy().into_owned()), src.extension().filter(|_| src.is_file()).map_or(String::new(), |e| format!(".{}", e.to_string_lossy())));
        // dos archivos con el mismo nombre en carpetas distintas: logo.png y logo-2.png
        let unique = (1..).map(|i| if i == 1 { format!("{st}{ext}") } else { format!("{st}-{i}{ext}") }).find(|f| !copied.values().any(|r| *r == format!("{folder}/{f}"))).unwrap();
        if src.is_dir() {
            // la carpeta de una presentación: se copian sus archivos (sin subcarpetas)
            let to = dir.join(&unique);
            fs::create_dir_all(&to).map_err(|e| format!("no puedo crear {}: {e}", to.display()))?;
            for f in fs::read_dir(&src).map_err(|e| format!("no puedo leer {}: {e}", src.display()))?.filter_map(Result::ok).map(|e| e.path()).filter(|f| f.is_file()) {
                fs::copy(&f, to.join(f.file_name().unwrap_or_default())).map_err(|e| format!("no puedo copiar {}: {e}", f.display()))?;
            }
        } else {
            fs::copy(&src, dir.join(&unique)).map_err(|e| format!("no puedo copiar {}: {e}", src.display()))?;
        }
        let rel = format!("{folder}/{unique}");
        copied.insert(p.clone(), rel.clone());
        *p = rel;
    }
    let n = scenes.len();
    let text = serde_json::to_string_pretty(&Bolcol { bolcol: 1, name: name.into(), active: active.into(), scenes }).map_err(|e| e.to_string())?;
    fs::write(file, text).map_err(|e| format!("no puedo escribir {}: {e}", file.display()))?;
    report.insert(0, format!("Colección «{name}» exportada: {n} escenas y {} archivos en {}", copied.len(), file.display()));
    Ok(report)
}

/// Lee un .bolcol: las rutas relativas pasan a ser las de la carpeta del archivo y se quitan las capas de lienzos
/// que aquí no existen.
pub fn import_collection(file: &Path, canvases: &[Canvas]) -> Result<Imported, String> {
    let text = fs::read_to_string(file).map_err(|e| format!("no puedo leer {}: {e}", file.display()))?;
    let b: Bolcol = serde_json::from_str(&text).map_err(|e| format!("{} no es una colección de Black Orbit: {e}", file.display()))?;
    if b.scenes.is_empty() {
        return Err("la colección no tiene escenas".into());
    }
    let dir = file.parent().unwrap_or(Path::new("."));
    let (mut scenes, mut report) = (b.scenes, Vec::new());
    for sc in &mut scenes {
        sc.layers.retain(|c, _| {
            let ok = canvases.iter().any(|k| &k.id == c);
            if !ok {
                report.push(format!("la escena «{}» tenía capas en el lienzo «{c}», que aquí no existe", sc.id));
            }
            ok
        });
        for p in paths_mut(sc) {
            if Path::new(p.as_str()).is_relative() {
                *p = dir.join(&*p).to_string_lossy().into_owned();
            }
        }
    }
    let active = if scenes.iter().any(|s| s.id == b.active) { b.active } else { scenes[0].id.clone() };
    Ok(Imported { name: ident(&b.name), scenes, active, report })
}

/// La importada como colección nueva (con un nombre libre) y en uso; la de antes queda guardada. Con deshacer.
pub fn add_collection(cfg: &Config, imp: Imported) -> Action {
    let name = free(&imp.name, |n| n == cfg.collection || cfg.collections.contains_key(n));
    let mut others = cfg.collections.clone();
    others.insert(cfg.collection.clone(), (cfg.scenes.clone(), cfg.active_scene.clone()));
    Action::SetCollections { collection: name, collections: others, scenes: imp.scenes, active: imp.active }
}

/// Archivo de plantillas de escena, en la carpeta de datos junto a la configuración.
pub const TEMPLATES_FILE: &str = "plantillas.json";

/// Plantillas guardadas (nombre → escena); sin archivo, ninguna.
pub fn load_templates(path: &Path) -> BTreeMap<String, Scene> {
    fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save_templates(path: &Path, t: &BTreeMap<String, Scene>) -> io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(t).map_err(io::Error::other)?)?;
    fs::rename(&tmp, path)
}

/// Una escena nueva `id` copiada de la plantilla (solo los lienzos que existen), al final de la lista.
pub fn scene_from_template(cfg: &Config, t: &Scene, id: &str) -> Result<Action, String> {
    if cfg.scenes.iter().any(|s| s.id == id) {
        return Err(format!("ya hay una escena «{id}»"));
    }
    let mut sc = Scene { id: id.into(), folder: None, ..t.clone() };
    sc.layers.retain(|c, _| cfg.canvases.iter().any(|k| &k.id == c));
    let mut scenes = cfg.scenes.clone();
    scenes.push(sc);
    Ok(Action::SetScenes { scenes, active: cfg.active_scene.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Una colección de OBS escrita a mano con un poco de todo.
    const OBS: &str = r#"{
        "name": "Mi directo",
        "current_scene": "Jugando",
        "scene_order": [{"name": "Jugando"}, {"name": "Vuelvo enseguida"}],
        "sources": [
            {"id": "scene", "name": "Jugando", "settings": {"items": [
                {"name": "Juego", "visible": true, "locked": true, "rot": 0.0, "pos": {"x": 0, "y": 0}, "scale": {"x": 1.0, "y": 1.0}, "align": 5, "bounds_type": 0, "crop_left": 0, "crop_top": 0, "crop_right": 0, "crop_bottom": 0},
                {"name": "Cámara", "visible": true, "pos": {"x": 1920, "y": 1080}, "scale": {"x": -0.5, "y": 0.5}, "align": 10, "bounds_type": 0, "crop_left": 40, "crop_right": 40},
                {"name": "Alertas", "visible": false, "pos": {"x": 0, "y": 0}, "scale": {"x": 1.0, "y": 1.0}, "align": 5},
                {"name": "Mic", "visible": true},
                {"name": "Fondo", "visible": true, "pos": {"x": 960, "y": 540}, "rot": 90.0, "align": 0, "bounds_type": 2, "bounds": {"x": 400, "y": 200}},
                {"name": "Pausa", "visible": true, "pos": {"x": 0, "y": 0}}
            ]}},
            {"id": "scene", "name": "Vuelvo enseguida", "settings": {"items": [
                {"name": "Texto", "pos": {"x": 100, "y": 50}, "scale": {"x": 2.0, "y": 2.0}},
                {"name": "Pantalla"}, {"name": "Intro"}, {"name": "Juego2"}, {"name": "Grupo"}, {"name": "Directo de red"}
            ]}},
            {"id": "game_capture", "name": "Juego", "settings": {"capture_mode": "window", "window": "osu!:WindowsForms10:osu!.exe"}},
            {"id": "game_capture", "name": "Juego2", "settings": {"capture_mode": "any_fullscreen"}},
            {"id": "dshow_input", "name": "Cámara", "settings": {"video_device_id": "Logi C920:\\\\?\\usb#vid"}},
            {"id": "browser_source", "name": "Alertas", "settings": {"url": "https://streamelements.com/overlay/abc/SECRETO", "width": 1920, "height": 1080}},
            {"id": "wasapi_input_capture", "name": "Mic", "settings": {}},
            {"id": "color_source_v3", "name": "Fondo", "settings": {"color": 4278190335, "width": 400, "height": 200}},
            {"id": "scene", "name": "Pausa", "settings": {"items": []}},
            {"id": "text_gdiplus_v2", "name": "Texto", "settings": {"text": "Vuelvo", "font": {"face": "Arial", "size": 40, "flags": 1}, "color": 4294967295}},
            {"id": "monitor_capture", "name": "Pantalla", "settings": {"monitor": 1}},
            {"id": "ffmpeg_source", "name": "Intro", "settings": {"local_file": "C:/v/intro.mp4", "looping": true}},
            {"id": "group", "name": "Grupo", "settings": {}},
            {"id": "ffmpeg_source", "name": "Directo de red", "settings": {"is_local_file": false, "input": "rtmp://x"}}
        ]
    }"#;

    fn canvas(w: u32, h: u32) -> Canvas {
        Canvas { id: "horizontal".into(), width: w, height: h, background: "#000000".into(), transition: None }
    }

    #[test]
    fn converts_an_obs_collection() {
        let imp = import_obs(OBS, (1920, 1080), &canvas(1920, 1080)).unwrap();
        assert_eq!(imp.name, "Mi-directo");
        assert_eq!(imp.scenes.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["Jugando", "Vuelvo-enseguida", "Pausa"]);
        assert_eq!(imp.active, "Jugando");
        let l = &imp.scenes[0].layers["horizontal"];
        assert_eq!(l.len(), 5, "el micro no es una capa");
        assert_eq!(l[0].source, Visual::Window { exe: "osu!.exe".into() });
        assert!(l[0].locked && l[0].rect == Some(Rect { x: 0, y: 0, w: 1920, h: 1080 }));
        // cámara anclada abajo a la derecha, a media escala, recortada y en espejo
        assert_eq!(l[1].source, Visual::Webcam { device: Some("Logi C920".into()), mode: None });
        assert_eq!(l[1].rect, Some(Rect { x: 1320, y: 720, w: 600, h: 360 }));
        assert!(l[1].flip && l[1].crop == Some(Crop { left: 40, top: 0, right: 40, bottom: 0 }));
        assert!(l[2].hidden && matches!(&l[2].source, Visual::Web { width: 1920, .. }));
        // color rojo opaco centrado y girado: el centro sigue en el del lienzo; caja «encajar»
        assert_eq!(l[3].source, Visual::Color { color: "#FF0000FF".into() });
        assert_eq!((l[3].rect, l[3].rotation, l[3].stretch), (Some(Rect { x: 760, y: 440, w: 400, h: 200 }), 90.0, false));
        assert_eq!(l[4].source, Visual::Scene { scene: "Pausa".into() });
        let v = &imp.scenes[1].layers["horizontal"];
        assert!(matches!(&v[0].source, Visual::Text { text, size, bold: true, .. } if text == "Vuelvo" && *size == 80.0));
        assert_eq!(v[1].source, Visual::Display { index: 1 });
        assert_eq!(v[2].source, Visual::Media { path: "C:/v/intro.mp4".into(), repeat: true, more: vec![], shuffle: false });
        assert_eq!(v[3].source, Visual::Game);
        assert_eq!(imp.report.len(), 1);
        let r = &imp.report[0];
        assert!(r.starts_with("3 fuentes no convertidas") && r.contains("Mic") && r.contains("Grupo") && r.contains("Directo de red"), "{r}");
    }

    #[test]
    fn scales_obs_to_the_canvas_and_reads_the_base() {
        assert_eq!(obs_base("[General]\nName=x\n[Video]\nBaseCX=2560\nBaseCY = 1440\nOutputCX=1920\n"), Some((2560, 1440)));
        assert_eq!(obs_base("[Video]\nBaseCX=0\nBaseCY=1080"), None);
        // OBS a 2560x1440 en un lienzo de 1280x720: todo a la mitad
        let imp = import_obs(OBS, (2560, 1440), &canvas(1280, 720)).unwrap();
        assert_eq!(imp.scenes[0].layers["horizontal"][0].rect, Some(Rect { x: 0, y: 0, w: 1280, h: 720 }));
        assert!(import_obs("{}", (1920, 1080), &canvas(1920, 1080)).is_err());
        assert!(import_obs("no", (1920, 1080), &canvas(1920, 1080)).is_err());
    }

    fn tmp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("msa-transfer-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn exports_and_imports_without_tokens() {
        let d = tmp_dir("col");
        fs::write(d.join("logo.png"), b"png").unwrap();
        fs::create_dir_all(d.join("otra")).unwrap();
        fs::write(d.join("otra").join("logo.png"), b"otro").unwrap();
        let logo = d.join("logo.png").to_string_lossy().into_owned();
        let mut img = Layer::of(Visual::Image { path: logo.clone() });
        img.fx.mask = Some(crate::config::Mask { path: logo.clone(), luma: false });
        let other = Layer::of(Visual::Image { path: d.join("otra").join("logo.png").to_string_lossy().into_owned() });
        let web = Layer::of(Visual::Web { url: "https://streamlabs.com/alert-box/v3/TOKEN?x=1".into(), width: 800, height: 600 });
        let missing = Layer::of(Visual::Media { path: "no/existe.mp4".into(), repeat: true, more: vec![], shuffle: false });
        // la carpeta de una presentación y el archivo de un texto también viajan
        fs::create_dir_all(d.join("fotos")).unwrap();
        fs::write(d.join("fotos").join("a.jpg"), b"jpg").unwrap();
        fs::write(d.join("cancion.txt"), b"tema").unwrap();
        let slides = Layer::of(Visual::Slideshow { paths: vec![d.join("fotos").to_string_lossy().into_owned()], seconds: 5, shuffle: false, fade: true });
        let text = Layer::of(Visual::Text { text: String::new(), font: "Segoe UI".into(), size: 32.0, color: "#ffffff".into(), bold: false, file: Some(d.join("cancion.txt").to_string_lossy().into_owned()) });
        let sc = Scene { id: "uno".into(), layers: BTreeMap::from([("horizontal".into(), vec![img, other, web, missing, slides, text]), ("cuadrado".into(), vec![])]), volumes: BTreeMap::new(), folder: Some("Juegos".into()), transition: None };
        let out = d.join("compartir").join("mi colección.bolcol");
        fs::create_dir_all(out.parent().unwrap()).unwrap();
        let report = export_collection("principal", "uno", &[sc], &out).unwrap();
        assert!(report[0].contains("1 escenas y 4 archivos"), "{report:?}");
        assert!(report.iter().any(|r| r.contains("no/existe.mp4")));
        let text = fs::read_to_string(&out).unwrap();
        assert!(!text.contains("TOKEN") && text.contains("vuelve-a-pegar-el-enlace"), "{text}");
        assert!(!text.contains(&*d.to_string_lossy().replace('\\', "\\\\")), "sin rutas absolutas: {text}");
        let files = d.join("compartir").join("mi colección-archivos");
        assert_eq!(fs::read(files.join("logo.png")).unwrap(), b"png");
        assert_eq!(fs::read(files.join("logo-2.png")).unwrap(), b"otro");
        assert_eq!(fs::read(files.join("fotos").join("a.jpg")).unwrap(), b"jpg");
        assert_eq!(fs::read(files.join("cancion.txt")).unwrap(), b"tema");
        let imp = import_collection(&out, &[canvas(1920, 1080)]).unwrap();
        let l = &imp.scenes[0].layers["horizontal"];
        let Visual::Image { path } = &l[0].source else { panic!() };
        assert_eq!(fs::read(path).unwrap(), b"png", "la ruta apunta a la copia");
        assert_eq!(l[0].fx.mask.as_ref().unwrap().path, *path);
        assert!(imp.report.iter().any(|r| r.contains("cuadrado")) && !imp.scenes[0].layers.contains_key("cuadrado"));
        assert_eq!((imp.name.as_str(), imp.active.as_str(), imp.scenes[0].folder.as_deref()), ("principal", "uno", Some("Juegos")));
        // como colección nueva con nombre libre, y deshacer deja todo como estaba
        let mut cfg = Config::sample();
        let before = cfg.clone();
        let mut h = crate::History::default();
        let add = add_collection(&cfg, imp);
        h.apply(&mut cfg, &add).unwrap();
        assert_eq!((cfg.collection.as_str(), cfg.active_scene.as_str()), ("principal-2", "uno"));
        assert!(cfg.collections.contains_key("principal") && cfg.destinations == before.destinations);
        h.undo(&mut cfg).unwrap();
        assert_eq!(cfg, before);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn saves_and_uses_templates() {
        let d = tmp_dir("plantillas");
        let p = d.join(TEMPLATES_FILE);
        assert!(load_templates(&p).is_empty());
        let mut cfg = Config::sample();
        let mut t = load_templates(&p);
        t.insert("charla".into(), Scene { folder: Some("x".into()), ..cfg.scene("pausa").unwrap().clone() });
        save_templates(&p, &t).unwrap();
        let t = load_templates(&p);
        let a = scene_from_template(&cfg, &t["charla"], "charla-2").unwrap();
        a.apply(&mut cfg).unwrap();
        let sc = cfg.scene("charla-2").unwrap();
        assert_eq!((sc.layers.clone(), sc.folder.clone()), (Config::sample().scene("pausa").unwrap().layers.clone(), None));
        assert!(scene_from_template(&cfg, &t["charla"], "jugando").is_err(), "nombre ocupado");
        fs::remove_dir_all(&d).unwrap();
    }
}

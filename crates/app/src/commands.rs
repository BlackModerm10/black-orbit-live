//! Comandos de texto (consola, atajos, macros, control remoto): `parse_command` y las acciones que arman.

use super::*;

/// Nombre corto de una capa para la ventana.
/// `escena-…` y `capa-…` → la lista de escenas entera ya cambiada.
/// `coleccion <nombre>` (cambiar), `coleccion-nueva <nombre>` (copia de la actual), `coleccion-renombrar <nombre>`
/// (la actual) y `coleccion-borrar <nombre>` (otra). Una sola acción con deshacer.
pub(super) fn collection_action(cfg: &msa_core::Config, line: &str) -> Result<Action, String> {
    const USE: &str = "uso: coleccion <nombre> | coleccion-nueva <nombre> | coleccion-renombrar <nombre> | coleccion-borrar <nombre>";
    let mut w = line.split_whitespace();
    let (cmd, name) = (w.next().unwrap_or(""), w.next().ok_or(USE)?.to_string());
    let (mut current, mut others, mut scenes, mut active) = (cfg.collection.clone(), cfg.collections.clone(), cfg.scenes.clone(), cfg.active_scene.clone());
    let taken = |n: &str| n == cfg.collection || cfg.collections.contains_key(n);
    match cmd {
        "coleccion" if name == current => return Err(format!("ya estás en «{name}»")),
        "coleccion" => {
            let (s, a) = others.remove(&name).ok_or(format!("no existe la colección «{name}»"))?;
            others.insert(std::mem::replace(&mut current, name), (std::mem::replace(&mut scenes, s), std::mem::replace(&mut active, a)));
        }
        "coleccion-nueva" if taken(&name) => return Err(format!("ya hay una colección «{name}»")),
        "coleccion-nueva" => {
            others.insert(std::mem::replace(&mut current, name), (scenes.clone(), active.clone()));
        }
        "coleccion-renombrar" if taken(&name) => return Err(format!("ya hay una colección «{name}»")),
        "coleccion-renombrar" => current = name,
        "coleccion-borrar" if name == current => return Err("no se puede borrar la colección en uso: cambia a otra antes".into()),
        "coleccion-borrar" => drop(others.remove(&name).ok_or(format!("no existe la colección «{name}»"))?),
        _ => return Err(USE.into()),
    }
    Ok(Action::SetCollections { collection: current, collections: others, scenes, active })
}

pub(super) fn scenes_action(cfg: &msa_core::Config, line: &str) -> Result<Action, String> {
    let words: Vec<&str> = line.split_whitespace().collect();
    // capa-colocar <escena> <lienzo> <nº> <x> <y> <ancho> <alto> <opacidad %> <rotación °>: todo a la vez (el final de `animar`)
    if words.first() == Some(&"capa-colocar") {
        const USE: &str = "uso: capa-colocar <escena> <lienzo> <nº> <x> <y> <ancho> <alto> <opacidad 0-100> <rotación>";
        let [_, scene, canvas, i, x, y, w, h, op, rot] = words[..] else { return Err(USE.into()) };
        let int = |v: &str| v.parse::<i32>().map_err(|_| USE);
        let num = |v: &str| v.parse::<f32>().ok().filter(|v| v.is_finite()).ok_or(USE);
        let (rect, opacity, rotation) = (msa_core::Rect { x: int(x)?, y: int(y)?, w: int(w)?, h: int(h)? }, num(op)? / 100.0, num(rot)?);
        if !(0.0..=1.0).contains(&opacity) || rect.w <= 0 || rect.h <= 0 {
            return Err(USE.into());
        }
        let mut scenes = cfg.scenes.clone();
        let l = scenes.iter_mut().find(|s| s.id == scene).and_then(|s| s.layers.get_mut(canvas)?.get_mut(i.parse::<usize>().ok()?));
        let l = l.ok_or(format!("no existe la capa {i} del lienzo «{canvas}» en la escena «{scene}»"))?;
        (l.rect, l.opacity, l.rotation) = (Some(rect), opacity, rotation);
        return Ok(Action::SetScenes { scenes, active: cfg.active_scene.clone() });
    }
    // escena-transicion <escena> <tipo|general> [ms] [archivo] (ESC-07)
    if let Some(rest) = line.trim().strip_prefix("escena-transicion ") {
        let (scene, rest) = rest.trim().split_once(char::is_whitespace).ok_or("uso: escena-transicion <escena> <tipo|general> [ms] [archivo]")?;
        let mut scenes = cfg.scenes.clone();
        let s = scenes.iter_mut().find(|s| s.id == scene).ok_or_else(|| cfg.scene(scene).map(drop).unwrap_err())?;
        s.transition = parse_transition(rest)?;
        return Ok(Action::SetScenes { scenes, active: cfg.active_scene.clone() });
    }
    // capa-camara <auto|ANCHOxALTO@FPS> [nombre de la cámara]: el modo de las capas de esa cámara (un dispositivo
    // abierto va a un solo modo); si ninguna es de esa cámara, o sin nombre, todas las capas de cámara (como antes)
    if let Some(rest) = line.trim().strip_prefix("capa-camara") {
        const USE: &str = "uso: capa-camara <auto|1280x720@30> [nombre de la cámara]";
        let rest = rest.trim();
        let (m, dev) = rest.split_once(' ').map_or((rest, ""), |(m, d)| (m, d.trim()));
        let mode = match m {
            "auto" => None,
            _ => {
                let (wh, f) = m.split_once('@').ok_or(USE)?;
                let (w, h) = wh.split_once('x').ok_or(USE)?;
                Some([w.parse().map_err(|_| USE)?, h.parse().map_err(|_| USE)?, f.parse().map_err(|_| USE)?])
            }
        };
        let device = (!dev.is_empty()).then(|| dev.to_string());
        let mut scenes = cfg.scenes.clone();
        let mut any = false;
        let own = device.is_some() && cfg.scenes.iter().flat_map(|s| s.layers.values().flatten()).any(|l| matches!(&l.source, Visual::Webcam { device: d, .. } if cfg.webcam_device(d) == device));
        for l in scenes.iter_mut().flat_map(|s| s.layers.values_mut().flatten()) {
            if let Visual::Webcam { device: d, .. } = &l.source
                && (!own || cfg.webcam_device(d) == device)
            {
                (l.source, any) = (Visual::Webcam { device: device.clone(), mode }, true);
            }
        }
        if !any {
            return Err("no hay ninguna capa de cámara".into());
        }
        return Ok(Action::SetScenes { scenes, active: cfg.active_scene.clone() });
    }
    const USE: &str = "uso: escena-nueva <nombre> | escena-duplicar <escena> <nombre> | escena-renombrar <escena> <nombre> | escena-mover <escena> arriba|abajo | escena-borrar <escena> | escena-carpeta <escena> [carpeta] | capa-nueva <escena> <lienzo> pantalla <n>|ventana <proceso.exe>|juego|webcam|web <url>|color <#RRGGBB>|imagen <ruta>|video <ruta>|escena <nombre>|texto <texto> | capa-mover <escena> <lienzo> <nº> arriba|abajo | capa-quitar <escena> <lienzo> <nº> | capa-cambiar <escena> <lienzo> <nº> <tipo> <valor> | capa-nombre <escena> <lienzo> <nº> [nombre]";
    let mut words = line.splitn(5, char::is_whitespace).filter(|w| !w.is_empty());
    let (cmd, a, b) = (words.next().unwrap_or(""), words.next().ok_or(USE)?, words.next());
    let (mut scenes, mut active) = (cfg.scenes.clone(), cfg.active_scene.clone());
    let at = |scenes: &[msa_core::Scene], id: &str| scenes.iter().position(|s| s.id == id).ok_or_else(|| cfg.scene(id).map(drop).unwrap_err());
    let up = |w: Option<&str>| match w {
        Some("arriba") => Ok(true),
        Some("abajo") => Ok(false),
        _ => Err(USE),
    };
    match cmd {
        "escena-nueva" => scenes.push(msa_core::Scene { id: a.into(), layers: Default::default(), volumes: Default::default(), folder: None, transition: None }),
        "escena-duplicar" => {
            let mut copy = scenes[at(&scenes, a)?].clone();
            copy.id = b.ok_or(USE)?.into();
            scenes.insert(at(&scenes, a)? + 1, copy);
        }
        "escena-renombrar" => {
            let i = at(&scenes, a)?;
            scenes[i].id = b.ok_or(USE)?.into();
            // las capas que la muestran dentro de otras escenas la siguen
            for l in scenes.iter_mut().flat_map(|s| s.layers.values_mut().flatten()) {
                if let Visual::Scene { scene } = &mut l.source
                    && scene == a
                {
                    *scene = b.unwrap().into();
                }
            }
            if active == a {
                active = scenes[i].id.clone();
            }
        }
        "escena-mover" => {
            let i = at(&scenes, a)?;
            let j = if up(b)? { i.checked_sub(1) } else { Some(i + 1).filter(|j| *j < scenes.len()) };
            scenes.swap(i, j.ok_or("ya está en ese extremo")?);
        }
        // escena-carpeta <escena> [carpeta]: sin carpeta, la saca de la suya (ESC-05)
        "escena-carpeta" => {
            let i = at(&scenes, a)?;
            scenes[i].folder = line.trim().splitn(3, char::is_whitespace).nth(2).map(str::trim).filter(|f| !f.is_empty()).map(String::from);
        }
        "escena-borrar" => {
            scenes.remove(at(&scenes, a)?);
            if active == a {
                active = scenes.first().ok_or("hace falta al menos una escena")?.id.clone();
            }
        }
        // capa-copiar <escena> <lienzo> <nº> <escena destino> [lienzo destino]: pegar una fuente (Ctrl+C / Ctrl+V)
        "capa-copiar" => {
            const COPY: &str = "uso: capa-copiar <escena> <lienzo> <nº> <escena destino> [lienzo destino]";
            let canvas = b.ok_or(COPY)?;
            let rest: Vec<&str> = words.flat_map(str::split_whitespace).collect();
            let layer = scenes[at(&scenes, a)?].layers.get(canvas).and_then(|l| l.get(rest.first()?.parse::<usize>().ok()?)).cloned().ok_or(format!("no hay capa con ese número en «{a}» / «{canvas}»"))?;
            let to_canvas = rest.get(2).copied().unwrap_or(canvas);
            if !cfg.canvases.iter().any(|c| c.id == to_canvas) {
                return Err(format!("no existe el lienzo «{to_canvas}»"));
            }
            let j = at(&scenes, rest.get(1).ok_or(COPY)?)?;
            scenes[j].layers.entry(to_canvas.to_string()).or_default().push(layer);
        }
        // capa-copiar-filtros / capa-copiar-transformacion <escena> <lienzo> <nº> <escena destino> <lienzo destino> <nº destino>:
        // pegar en otra capa sus filtros (color, croma, marco y los de vídeo) o su posición, tamaño, recorte, giro y ajuste
        "capa-copiar-filtros" | "capa-copiar-transformacion" => {
            let usage = format!("uso: {cmd} <escena> <lienzo> <nº> <escena destino> <lienzo destino> <nº destino>");
            let canvas = b.ok_or(usage.clone())?;
            let rest: Vec<&str> = words.flat_map(str::split_whitespace).collect();
            let (Some(n), Some(to_scene), Some(to_canvas), Some(m)) = (rest.first().and_then(|v| v.parse::<usize>().ok()), rest.get(1), rest.get(2), rest.get(3).and_then(|v| v.parse::<usize>().ok())) else { return Err(usage) };
            let from = scenes[at(&scenes, a)?].layers.get(canvas).and_then(|l| l.get(n)).cloned().ok_or(format!("no hay capa {n} en «{a}» / «{canvas}»"))?;
            let j = at(&scenes, to_scene)?;
            let to = scenes[j].layers.get_mut(*to_canvas).and_then(|l| l.get_mut(m)).ok_or(format!("no hay capa {m} en «{to_scene}» / «{to_canvas}»"))?;
            if cmd == "capa-copiar-filtros" {
                (to.color, to.key, to.frame, to.fx) = (from.color, from.key, from.frame, from.fx);
            } else {
                (to.rect, to.crop, to.rotation, to.flip, to.stretch, to.fill) = (from.rect, from.crop, from.rotation, from.flip, from.stretch, from.fill);
            }
        }
        "capa-nueva" | "capa-mover" | "capa-quitar" | "capa-texto" | "capa-repetir" | "capa-aleatorio" | "capa-fundido" | "capa-cambiar" | "capa-nombre" => {
            let (i, canvas) = (at(&scenes, a)?, b.ok_or(USE)?);
            if !cfg.canvases.iter().any(|c| c.id == canvas) {
                return Err(format!("no existe el lienzo «{canvas}»"));
            }
            let rest: Vec<&str> = words.collect();
            let layers = scenes[i].layers.entry(canvas.to_string()).or_default();
            let c = cfg.canvases.iter().find(|c| c.id == canvas).unwrap();
            // «web 1280x720 <url>»: la página a ese tamaño; sin él, al del lienzo
            let web_size = |arg: &str| arg.split_once(' ').and_then(|(s, u)| Some((s.split_once('x')?.0.parse::<u32>().ok().filter(|v| (16..=7680).contains(v))?, s.split_once('x')?.1.parse::<u32>().ok().filter(|v| (16..=7680).contains(v))?, u.trim().to_string())));
            let source_of = |kind: &str, arg: &str| -> Result<Visual, String> {
                Ok(match kind {
                    "juego" if arg.is_empty() => Visual::Game,
                    "juego" | "ventana" if !arg.is_empty() => Visual::Window { exe: arg.into() },
                    // 1 = la primera pantalla, como en Windows
                    "pantalla" => Visual::Display { index: arg.parse::<usize>().ok().filter(|n| (1..=16).contains(n)).ok_or("uso: capa-nueva <escena> <lienzo> pantalla <1-16>")? - 1 },
                    // una cámara o capturadora por su nombre
                    "webcam" if !arg.is_empty() => Visual::Webcam { device: Some(arg.into()), mode: None },
                    // sin nombre, la capa nueva usa la misma que las demás
                    "webcam" => cfg
                        .scenes
                        .iter()
                        .flat_map(|s| s.layers.values().flatten())
                        .find_map(|l| matches!(l.source, Visual::Webcam { .. }).then(|| l.source.clone()))
                        .unwrap_or(Visual::Webcam { device: None, mode: None }),
                    // la página a tamaño de lienzo y a pantalla completa: así se diseñan los overlays de alertas
                    "web" if !arg.is_empty() => match web_size(arg) {
                        Some((width, height, url)) => Visual::Web { url, width, height },
                        None => Visual::Web { url: arg.into(), width: c.width, height: c.height },
                    },
                    "color" => Visual::Color { color: arg.into() },
                    "imagen" if !arg.is_empty() => Visual::Image { path: arg.trim_matches('"').into() },
                    // varios archivos separados por «|» (no puede ir en una ruta): una lista de reproducción
                    "video" if !arg.is_empty() => {
                        let mut files = paths_arg(arg).into_iter();
                        Visual::Media { path: files.next().ok_or(USE)?, repeat: true, more: files.collect(), shuffle: false }
                    }
                    // pase <segundos> <carpeta o imagen>|<…>: presentación de imágenes
                    "pase" if !arg.is_empty() => {
                        let (secs, list) = arg.split_once(' ').ok_or("uso: pase <segundos> <carpeta o imágenes separadas por |>")?;
                        Visual::Slideshow { paths: paths_arg(list), seconds: secs.parse().map_err(|_| "uso: pase <segundos> <carpeta o imágenes separadas por |>")?, shuffle: false, fade: true }
                    }
                    "texto-archivo" if !arg.is_empty() => Visual::Text { text: String::new(), font: "Segoe UI".into(), size: 64.0, color: "#FFFFFF".into(), bold: false, file: Some(arg.trim_matches('"').into()) },
                    "escena" if !arg.is_empty() => {
                        if arg == a {
                            return Err("una escena no puede mostrarse dentro de sí misma".into());
                        }
                        cfg.scene(arg)?;
                        Visual::Scene { scene: arg.into() }
                    }
                    "texto" if !arg.is_empty() => Visual::Text { text: arg.into(), font: "Segoe UI".into(), size: 64.0, color: "#FFFFFF".into(), bold: false, file: None },
                    _ => return Err(USE.into()),
                })
            };
            let n = || rest.first().and_then(|v| v.parse::<usize>().ok()).filter(|n| *n < layers.len()).ok_or(format!("no hay capa con ese número en «{a}» / «{canvas}»"));
            match cmd {
                "capa-nueva" => {
                    let (kind, arg) = (rest.first().copied().ok_or(USE)?, rest.get(1).copied().unwrap_or("").trim());
                    let source = source_of(kind, arg)?;
                    // las capas nuevas van arriba de todo; texto, imagen y color en un recuadro para que no tapen el lienzo
                    let (w, h) = cfg.canvases.iter().find(|c| c.id == canvas).map(|c| (c.width as i32, c.height as i32)).unwrap();
                    let rect = if matches!(source, Visual::Text { .. } | Visual::Image { .. } | Visual::Slideshow { .. } | Visual::Color { .. }) {
                        Some(msa_core::Rect { x: w / 4, y: h / 4, w: w / 2, h: h / 2 })
                    } else if matches!(source, Visual::Webcam { .. }) && !layers.is_empty() {
                        // encima de otra cosa (el juego), la cámara va donde se suele poner y no tapándolo todo:
                        // abajo a la derecha en horizontal y arriba, a lo ancho, en vertical
                        Some(webcam_spot(w, h))
                    } else {
                        None
                    };
                    // la cámara en su esquina la llena recortando: una 4:3 en el hueco 16:9 dejaba franjas y un margen distinto
                    let fill = matches!(source, Visual::Webcam { .. }) && rect.is_some();
                    layers.push(msa_core::Layer { source, rect, opacity: 1.0, crop: None, rotation: 0.0, flip: false, locked: false, hidden: false, color: None, key: None, frame: None, stretch: false, fill, fx: Default::default(), name: None });
                }
                "capa-quitar" => {
                    layers.remove(n()?);
                }
                // capa-cambiar <escena> <lienzo> <nº> <tipo> <valor>: otro enlace, archivo, ventana… sin perder
                // posición, filtros ni nombre (como Propiedades en OBS)
                "capa-cambiar" => {
                    let i = n()?;
                    let (kind, arg) = rest.get(1).map(|r| r.trim()).map(|r| r.split_once(' ').map_or((r, ""), |(k, v)| (k, v.trim()))).ok_or(USE)?;
                    let mut source = source_of(kind, arg)?;
                    match (&layers[i].source, &mut source) {
                        // la página guarda su tamaño si no se da otro
                        (Visual::Web { width, height, .. }, Visual::Web { width: w, height: h, .. }) if web_size(arg).is_none() => (*w, *h) = (*width, *height),
                        // el texto guarda su estilo
                        (Visual::Text { font, size, color, bold, .. }, Visual::Text { font: f, size: z, color: c, bold: b, .. }) => (*f, *z, *c, *b) = (font.clone(), *size, color.clone(), *bold),
                        // la lista y la presentación guardan sus opciones
                        (Visual::Media { repeat, shuffle, .. }, Visual::Media { repeat: r, shuffle: s, .. }) => (*r, *s) = (*repeat, *shuffle),
                        (Visual::Slideshow { shuffle, fade, .. }, Visual::Slideshow { shuffle: s, fade: f, .. }) => (*s, *f) = (*shuffle, *fade),
                        _ => {}
                    }
                    layers[i].source = source;
                }
                // capa-nombre <escena> <lienzo> <nº> [nombre]: sin nombre, vuelve a describirse por su contenido
                "capa-nombre" => {
                    let i = n()?;
                    let name = rest.get(1).map(|v| v.trim()).filter(|v| !v.is_empty());
                    if name.is_some_and(|v| v.chars().count() > 60) {
                        return Err("el nombre es demasiado largo (60 letras como mucho)".into());
                    }
                    layers[i].name = name.map(String::from);
                }
                "capa-repetir" | "capa-aleatorio" | "capa-fundido" => {
                    let i = n()?;
                    let on = matches!(rest.get(1).map(|v| v.trim()), Some("si" | "sí"));
                    match (cmd, &mut layers[i].source) {
                        ("capa-repetir", Visual::Media { repeat, .. }) => *repeat = on,
                        ("capa-aleatorio", Visual::Media { shuffle, .. } | Visual::Slideshow { shuffle, .. }) => *shuffle = on,
                        ("capa-fundido", Visual::Slideshow { fade, .. }) => *fade = on,
                        ("capa-fundido", _) => return Err("esa capa no es una presentación".into()),
                        _ => return Err("esa capa no es un vídeo ni una presentación".into()),
                    }
                }
                "capa-texto" => {
                    // capa-texto <escena> <lienzo> <nº> <tamaño> <#color> <si|no negrita> <fuente…>
                    let i = n()?;
                    let mut p = rest.get(1).copied().unwrap_or("").splitn(4, ' ');
                    let usage = "uso: capa-texto <escena> <lienzo> <nº> <tamaño> <#color> <si|no negrita> <fuente>";
                    let (sz, col, b, f) = (p.next().and_then(|v| v.parse().ok()).ok_or(usage)?, p.next().ok_or(usage)?, p.next().ok_or(usage)?, p.next().map(str::trim).filter(|f| !f.is_empty()).ok_or(usage)?);
                    let Visual::Text { size, color, bold, font, .. } = &mut layers[i].source else { return Err("esa capa no es de texto".into()) };
                    (*size, *color, *bold, *font) = (sz, col.to_string(), b == "si" || b == "sí", f.to_string());
                }
                _ => {
                    let i = n()?;
                    // arriba/abajo: un puesto; un número: a ese puesto (arrastrar en la lista de fuentes)
                    if let Some(to) = rest.get(1).and_then(|v| v.trim().parse::<usize>().ok()) {
                        let to = to.min(layers.len() - 1);
                        let l = layers.remove(i);
                        layers.insert(to, l);
                    } else {
                        let j = if up(rest.get(1).copied())? { Some(i + 1).filter(|j| *j < layers.len()) } else { i.checked_sub(1) };
                        layers.swap(i, j.ok_or("ya está en ese extremo")?);
                    }
                }
            }
        }
        _ => return Err(USE.into()),
    }
    if cmd.starts_with("escena-") && !matches!(cmd, "escena-mover" | "escena-borrar" | "escena-carpeta") {
        // un nombre que ya existe lo rechaza validate(); aquí solo el mensaje más claro
        let id = if cmd == "escena-nueva" { a } else { b.unwrap_or("") };
        if cfg.scenes.iter().any(|s| s.id == id) {
            return Err(format!("ya hay una escena «{id}»"));
        }
    }
    Ok(Action::SetScenes { scenes, active })
}

/// «C:\a.mp4|C:\b.mp4» → los archivos (sin comillas ni huecos vacíos).
pub(super) fn paths_arg(arg: &str) -> Vec<String> {
    arg.split('|').map(|p| p.trim().trim_matches('"').to_string()).filter(|p| !p.is_empty()).collect()
}

pub(super) fn layer_name(v: &Visual) -> String {
    match v {
        Visual::Game => "juego".into(),
        Visual::Window { exe } => format!("ventana {exe}"),
        Visual::Display { index } => format!("pantalla {}", index + 1),
        Visual::Webcam { .. } => "webcam".into(),
        // una página local se reconoce por su archivo; una de internet, solo por el servidor (la ruta puede llevar un token)
        Visual::Web { url, .. } if url.starts_with("file:") => format!("web {}", url.rsplit(['/', '\\']).next().unwrap_or(url).split(['?', '#']).next().unwrap_or("")),
        Visual::Web { url, .. } => format!("web {}", msa_core::mask_url(url)),
        Visual::Color { color } => format!("color {color}"),
        Visual::Image { path } => format!("imagen {}", Path::new(path).file_name().map_or(path.clone(), |f| f.to_string_lossy().into_owned())),
        Visual::Media { path, more, shuffle, .. } => format!("video {}", media_shown(&media_key(path, more, *shuffle))),
        Visual::Slideshow { paths, .. } => format!("presentación {}", paths.first().map_or(String::new(), |p| Path::new(p).file_name().map_or(p.clone(), |f| f.to_string_lossy().into_owned()))),
        Visual::Scene { scene } => format!("escena {scene}"),
        Visual::Text { file: Some(f), .. } => format!("texto «{}»", Path::new(f).file_name().map_or(f.clone(), |n| n.to_string_lossy().into_owned())),
        Visual::Text { text, .. } => format!("texto «{}»", text.chars().take(20).collect::<String>()),
    }
}

/// Las capas de la escena en el aire, también las de las escenas que muestra dentro.
pub(super) fn on_air(cfg: &Config) -> impl Iterator<Item = &msa_core::Layer> {
    scene_layers_of(cfg, &cfg.active_scene)
}

/// «1:05,3» para el log.
pub(super) fn clock_text(ms: u64) -> String {
    format!("{}:{:02},{}", ms / 60_000, ms / 1000 % 60, ms / 100 % 10)
}

#[derive(Debug, PartialEq)]
pub(super) enum MediaOp {
    Pause,
    Resume,
    Seek(u64),
    /// Otro archivo de la lista: +1 siguiente, -1 anterior.
    Skip(i64),
}

/// `video <escena> <lienzo> <nº> pausa|seguir|reiniciar|ir <s>` → el vídeo (por su clave) y qué hacer.
pub(super) fn media_command(cfg: &Config, line: &str) -> Result<(String, MediaOp), String> {
    const USE: &str = "uso: video <escena> <lienzo> <nº> pausa|seguir|reiniciar|siguiente|anterior|ir <segundos>";
    let w: Vec<&str> = line.split_whitespace().collect();
    let (Some(scene), Some(canvas), Some(n), Some(op)) = (w.get(1), w.get(2), w.get(3).and_then(|v| v.parse::<usize>().ok()), w.get(4)) else { return Err(USE.into()) };
    let layer = cfg.scene(scene)?.layers.get(*canvas).and_then(|l| l.get(n)).ok_or(format!("no hay capa {n} en «{scene}» / «{canvas}»"))?;
    let Visual::Media { path, more, shuffle, .. } = &layer.source else { return Err("esa capa no es un vídeo".into()) };
    let op = match *op {
        "siguiente" => MediaOp::Skip(1),
        "anterior" => MediaOp::Skip(-1),
        "pausa" => MediaOp::Pause,
        "seguir" => MediaOp::Resume,
        "reiniciar" => MediaOp::Seek(0),
        "ir" => MediaOp::Seek((w.get(5).and_then(|v| v.parse::<f64>().ok()).filter(|s| *s >= 0.0).ok_or(USE)? * 1000.0) as u64),
        _ => return Err(USE.into()),
    };
    Ok((media_key(path, more, *shuffle), op))
}

/// `contador <nombre> +N|-N|N|quitar` → el contador con su valor nuevo (`+`/`-`: sumar o restar; sin signo: poner).
pub(super) fn counter_action(cfg: &Config, line: &str) -> Result<Action, String> {
    const USE: &str = "uso: contador <nombre> +1|-1|<número>|0|quitar";
    let w: Vec<&str> = line.split_whitespace().collect();
    let (Some(name), Some(op), None) = (w.get(1), w.get(2), w.get(3)) else { return Err(USE.into()) };
    let now = cfg.counters.get(*name).copied().unwrap_or(0);
    let value = match *op {
        "quitar" => None,
        _ => {
            let n: i64 = op.trim_start_matches('+').parse().map_err(|_| USE)?;
            Some(if op.starts_with(['+', '-']) { now.saturating_add(n) } else { n })
        }
    };
    Ok(Action::SetCounter { name: name.to_string(), value })
}

pub(super) enum Command {
    Do(Action),
    /// Parar el motor y arrancarlo otra vez con la configuración (sin cerrar la ventana).
    Restart,
    /// `coleccion…`: se traduce a SetCollections con la configuración actual.
    Collection(String),
    /// `probar <destino>`: conecta y publica sin enviar vídeo, para comprobar servidor y clave (MUL-17).
    Test(String),
    /// `prueba-subida <destino>`: mide la subida con la prueba de ancho de banda de Twitch (AUT-06).
    UploadTest(String),
    /// `medir-impacto`: FPS del juego sin vista previa ni codificación, con vista previa y codificando (GAM-09).
    Impact,
    /// Enciende o apaga la vista previa (EST-04): apagada no se copia nada a la CPU.
    Preview(bool),
    Dests,
    /// Para todo y sale (al cerrar la ventana).
    Quit,
    /// Sale del modo seguro: abre las capturas, la webcam, las páginas y los vídeos (NEW-06).
    LoadSources,
    /// Silencia o quita el silencio, según cómo esté (para un solo atajo).
    ToggleMute(String),
    /// Estadísticas del motor, del sistema y de cada destino (STA).
    Status,
    /// Vuelca el Replay Buffer a un archivo.
    SaveReplay,
    /// `pausar|reanudar [grabación|todo]` (GRA-07); sin nombre, todas las grabaciones en marcha.
    Pause(Option<String>, bool),
    /// `marcador [texto]` (GRA-16): en todas las grabaciones en marcha.
    Marker(String),
    /// `remux <archivo.mkv>` (GRA-12): lo copia a .mp4 sin recodificar, en otro hilo.
    Remux(String),
    Start(String),
    /// `parar <destino|todo> [enviar|cortar]` y `cortar <destino|todo>`: con delay pendiente, enviar lo que falta
    /// o cortar ya (DEL-12); sin decirlo, lo que diga el destino.
    Stop(String, Option<bool>),
    /// Opciones de destinos, encendidos, grupos y perfiles de delay: necesitan la configuración (`dest_action`).
    DestCfg(String),
    Undo,
    Redo,
    Snapshot,
    ListApps,
    /// Los micrófonos conectados, con su id (para `micro`).
    ListMics,
    Levels,
    /// Activa, quita o ajusta (ganancia) un filtro; se traduce a SetFilters con la cadena entera.
    Filter { source: String, name: String, value: String },
    /// Encender, mover, ajustar, copiar o poner un preset de filtros, y mover una fuente: la línea entera (`filters_command`).
    Filters(String),
    /// `solo <fuente>|no`: solo esa fuente por los auriculares (MIX-14); no cambia la emisión ni se guarda.
    Solo(Option<String>),
    /// `escuchar-sin-filtros <fuente> si|no` (FAU-17); no se guarda.
    RawMonitor(String, bool),
    /// Crear, duplicar, renombrar, mover o borrar escenas y añadir, mover o quitar capas: la línea entera,
    /// porque rutas y textos llevan espacios. Se traduce a SetScenes con la lista entera.
    Scenes(String),
    /// `video <escena> <lienzo> <nº> pausa|seguir|reiniciar|ir <s>`: mandos del vídeo que está sonando (no se deshacen).
    Media(String),
    /// `contador <nombre> +1|-1|<n>|0|quitar`: los contadores de los textos (se deshace; vale en atajos).
    Counter(String),
    /// `recargar <escena> <lienzo> <nº>`: vuelve a abrir una página, imagen o vídeo (no se deshace).
    Reload(String),
    /// `destino-perfil <destino> <perfil>`: necesita el lienzo del destino para calcular la altura.
    Profile(String, String),
    /// `atajo <combinación> <comando…>` o `atajo-quitar <combinación>`; se traduce a SetHotkeys.
    Hotkey(String),
    /// `chat twitch|kick <canal>`, `chat-quitar twitch|kick <canal>` o `chat-resaltar [quitar] <palabra>`;
    /// se traduce a SetChat o SetChatHighlight.
    Chat(String),
    /// `chat-mostrar <nº de mensaje>`: lo saca en `/destacado` del chat en pantalla (no se deshace ni se guarda).
    ChatShow(u64),
    /// `auto <nombre> cuando <evento> haz <comando>; <comando>…`, `auto-quitar <nombre>`, `auto-activar <nombre> si|no`.
    Auto(String),
    /// Filtros de vídeo de una capa (`color-key`, `luma`, `nitidez`…, `filtro-capa … si|no`): la línea entera;
    /// se traduce a SetLayerFx con los demás filtros de la capa tal cual.
    Fx(String),
    /// `importar-obs`, `coleccion-importar` o `coleccion-exportar` y el archivo (ESC-12, ESC-04, NEW-09).
    Transfer(String, String),
    /// `escena-plantilla <escena> <nombre>`, `escena-desde-plantilla <plantilla> <nombre>`, `plantilla-borrar <nombre>` (ESC-13).
    Template(String),
    /// `repetir [segundos]` (REP-07): guarda el replay y lo pone en la escena «Repetición».
    Repeat(Option<u32>),
    /// Interno de `repetir`: el replay ya está escrito en ese archivo, a la escena de repetición.
    ReplayShow(String),
    /// `transicion-ya` (TRA-08): en modo estudio, la vista previa sale al aire.
    TransitionNow,
    /// `escena <nombre> <transición> [ms]` (TRA-08): un cambio puntual con otra transición.
    SceneWith(String, TransitionKind, Option<u32>),
    /// `animar …` (DIN-16, DIN-17): se interpola en el reloj y se guarda al acabar.
    Animate(AnimSpec),
}

/// `importar-obs` y `coleccion-importar`: la colección del archivo como colección nueva, y el informe.
/// shortcut: lee el archivo en el hilo del reloj (un JSON pequeño); pasarlo a otro hilo si se notan tirones al importar
pub(super) fn import_command(cfg: &Config, cmd: &str, path: &str) -> Result<(Action, Vec<String>), String> {
    let imp = if cmd == "importar-obs" {
        let text = std::fs::read_to_string(path).map_err(|e| format!("no puedo leer {path}: {e}"))?;
        msa_core::import_obs(&text, msa_core::obs_base_near(Path::new(path)), &cfg.canvases[0])?
    } else {
        msa_core::import_collection(Path::new(path), &cfg.canvases)?
    };
    let mut report = imp.report.clone();
    report.insert(0, format!("Colección «{}» importada: {} escenas", imp.name, imp.scenes.len()));
    Ok((msa_core::add_collection(cfg, imp), report))
}

/// `escena-plantilla <escena> <nombre>` guarda la escena como plantilla; `plantilla-borrar <nombre>` la quita;
/// `escena-desde-plantilla <plantilla> <nombre>` crea una escena (con deshacer). Cambia `templates` si hace falta guardarlas.
pub(super) fn template_command(cfg: &Config, templates: &mut std::collections::BTreeMap<String, msa_core::Scene>, line: &str) -> Result<Option<Action>, String> {
    const USE: &str = "uso: escena-plantilla <escena> <nombre> | escena-desde-plantilla <plantilla> <nombre> | plantilla-borrar <nombre>";
    let w: Vec<&str> = line.split_whitespace().collect();
    match w[..] {
        ["escena-plantilla", scene, name] => {
            templates.insert(name.into(), msa_core::Scene { folder: None, transition: None, ..cfg.scene(scene)?.clone() });
            Ok(None)
        }
        ["plantilla-borrar", name] => templates.remove(name).map(|_| None).ok_or(format!("no hay plantilla «{name}»")),
        ["escena-desde-plantilla", t, name] => msa_core::scene_from_template(cfg, templates.get(t).ok_or(format!("no hay plantilla «{t}»"))?, name).map(Some),
        _ => Err(USE.into()),
    }
}

/// Qué sale en un destino con la escena al aire (EST-10): las fuentes visibles de su lienzo (de abajo arriba) y el
/// audio que se oye en él.
pub(super) fn dest_check(cfg: &Config, dest: &msa_core::Destination) -> (Vec<String>, Vec<String>) {
    let layers = cfg.scene(&cfg.active_scene).ok().and_then(|s| s.layers.get(&dest.canvas)).map_or(&[][..], |v| v);
    let video = layers.iter().filter(|l| !l.hidden && l.opacity > 0.0).map(|l| l.name.clone().unwrap_or_else(|| layer_name(&l.source))).collect();
    let audio = cfg.audio.iter().filter(|a| !a.muted && cfg.volume_now(a) > 0.0 && !a.muted_on.iter().any(|m| *m == dest.id || *m == dest.canvas)).map(|a| a.id.clone()).collect();
    (video, audio)
}


/// Lo que pide `animar`: la capa y adónde va (opacidad y rotación, si no se dan, como estén).
#[derive(Debug, PartialEq)]
pub(super) struct AnimSpec {
    pub(super) scene: String,
    pub(super) canvas: String,
    pub(super) layer: usize,
    pub(super) rect: msa_core::Rect,
    pub(super) opacity: Option<f32>,
    pub(super) rotation: Option<f32>,
    pub(super) ms: u32,
    pub(super) smooth: bool,
}

/// Una animación más larga que esto es un error de tecleo.
pub(super) const MAX_ANIM_MS: u32 = 60_000;

/// `animar <escena> <lienzo> <nº> <x> <y> <ancho> <alto> [opacidad %] [rotación °] <ms> [suave|lineal]`.
pub(super) fn parse_animate(words: &[&str]) -> Result<AnimSpec, String> {
    const USE: &str = "uso: animar <escena> <lienzo> <nº> <x> <y> <ancho> <alto> [opacidad 0-100] [rotación] <ms> [suave|lineal]";
    let mut w = words.get(1..).unwrap_or(&[]).to_vec();
    let smooth = match w.last().copied() {
        Some(word @ ("lineal" | "suave")) => {
            w.pop();
            word == "suave"
        }
        _ => true,
    };
    if !(8..=10).contains(&w.len()) {
        return Err(USE.into());
    }
    let int = |v: &str| v.parse::<i32>().map_err(|_| USE.to_string());
    let num = |v: &str| v.parse::<f32>().ok().filter(|v| v.is_finite()).ok_or(USE.to_string());
    let rect = msa_core::Rect { x: int(w[3])?, y: int(w[4])?, w: int(w[5])?, h: int(w[6])? };
    if rect.w <= 0 || rect.h <= 0 {
        return Err("animar: el ancho y el alto tienen que ser mayores que 0".into());
    }
    let ms: u32 = w[w.len() - 1].parse().map_err(|_| USE)?;
    if ms > MAX_ANIM_MS {
        return Err(format!("animar: {ms} ms es demasiado (máximo {MAX_ANIM_MS})"));
    }
    let extra = &w[7..w.len() - 1];
    let opacity = extra.first().map(|v| num(v).map(|p| p / 100.0)).transpose()?;
    if opacity.is_some_and(|o| !(0.0..=1.0).contains(&o)) {
        return Err("animar: la opacidad va de 0 a 100".into());
    }
    let rotation = extra.get(1).map(|v| num(v)).transpose()?;
    Ok(AnimSpec { scene: w[0].into(), canvas: w[1].into(), layer: w[2].parse().map_err(|_| USE)?, rect, opacity, rotation, ms, smooth })
}

/// «<tipo|general> [ms] [archivo]» de `escena-transicion` y `transicion-lienzo`; «general» = sin transición propia.
/// Sin archivo, el stinger o el luma usan el de la general.
pub(super) fn parse_transition(rest: &str) -> Result<Option<Transition>, String> {
    let rest = rest.trim();
    let (kind, rest) = rest.split_once(char::is_whitespace).map_or((rest, ""), |(k, r)| (k, r.trim()));
    if kind == "general" {
        return Ok(None);
    }
    let names: Vec<&str> = TransitionKind::ALL.iter().map(|k| k.name()).collect();
    let kind = TransitionKind::named(kind).ok_or(format!("transición desconocida «{kind}» (hay: general, {})", names.join(", ")))?;
    let (first, more) = rest.split_once(char::is_whitespace).map_or((rest, ""), |(a, b)| (a, b.trim()));
    let (ms, file) = match first.parse::<u32>() {
        Ok(ms) => (ms, more),
        // el stinger dura lo que su vídeo
        Err(_) => (if kind == TransitionKind::Stinger { 0 } else { 300 }, rest),
    };
    let t = Transition { kind, ms, file: file.trim_matches('"').into(), ..Default::default() };
    t.validate()?;
    Ok(Some(t))
}

/// Automatizaciones (MAC-01, MAC-09): crear o reemplazar, quitar y encender o apagar.
pub(super) fn auto_action(cfg: &Config, line: &str) -> Result<Action, String> {
    const USE: &str = "uso: auto <nombre> cuando <evento> [si <condición>] haz <comando>; <comando>… | auto-quitar <nombre> | auto-activar <nombre> si|no | auto-importar <archivo.json>";
    let (cmd, rest) = line.split_once(' ').ok_or(USE)?;
    let (name, rest) = rest.trim().split_once(' ').map_or((rest.trim(), ""), |(n, r)| (n, r.trim()));
    let mut all = cfg.automations.clone();
    let find = |all: &[msa_core::Automation]| all.iter().position(|a| a.name == name).ok_or(format!("no hay automatización «{name}»"));
    match cmd {
        "auto-importar" => {
            // MAC-11: las del archivo se añaden; una con el mismo nombre reemplaza a la de aquí
            let path = line.split_once(' ').map_or("", |x| x.1).trim().trim_matches('"');
            let text = std::fs::read_to_string(path).map_err(|e| format!("no puedo leer {path}: {e}"))?;
            for new in msa_core::automations_from_json(&text)? {
                check_actions(&new.actions)?;
                match all.iter().position(|a| a.name == new.name) {
                    Some(i) => all[i] = new,
                    None => all.push(new),
                }
            }
        }
        "auto-quitar" => {
            all.remove(find(&all)?);
        }
        "auto-activar" => {
            let i = find(&all)?;
            all[i].enabled = matches!(rest, "si" | "sí");
        }
        _ => {
            let (when, actions) = rest.strip_prefix("cuando ").and_then(|r| r.split_once(" haz ")).ok_or(USE)?;
            let (when, cond) = when.split_once(" si ").map_or((when, None), |(w, c)| (w, Some(c)));
            let actions: Vec<String> = actions.split(';').map(str::trim).filter(|a| !a.is_empty()).map(String::from).collect();
            check_actions(&actions)?;
            let conditions = cond.map(msa_core::Cond::parse).transpose()?;
            let new = msa_core::Automation { name: name.to_string(), enabled: true, when: msa_core::Trigger::parse(when)?, conditions, actions };
            new.validate()?;
            match all.iter().position(|a| a.name == name) {
                Some(i) => all[i] = new,
                None => all.push(new),
            }
        }
    }
    Ok(Action::SetAutomations { automations: all })
}

/// «esperar <s>» lo hace el lanzador; lo demás tiene que ser un comando que exista (y no crear otras automatizaciones).
pub(super) fn check_actions(actions: &[String]) -> Result<(), String> {
    for a in actions {
        match a.strip_prefix("esperar ") {
            Some(s) => drop(s.trim().parse::<u32>().ok().filter(|s| (1..=3600).contains(s)).ok_or("uso: esperar <segundos, 1–3600>")?),
            None if a.starts_with("auto") => return Err("una automatización no puede crear otras".into()),
            None => drop(parse_command(a).map_err(|e| format!("«{a}»: {e}"))?),
        }
    }
    Ok(())
}

/// Las palabras de `line` desde la n-ésima, juntas: los nombres de grupos y perfiles pueden llevar espacios.
pub(super) fn words_from(line: &str, n: usize) -> String {
    line.split_whitespace().skip(n).collect::<Vec<_>>().join(" ")
}

/// `destino-opcion <destino> adaptativo si|no|auto | prioridad <0-10> | codec h264|hevc|av1 | al-parar enviar|cortar`,
/// `destino-incluir <destino> si|no` (en «Iniciar transmisión»), `grupo-destinos guardar|cargar|borrar <nombre>`
/// (MUL-20) y `delay-perfil guardar <s> <nombre> | borrar <nombre> | aplicar <destino,…|todo> <nombre>` (DEL-10).
/// Una acción con deshacer cada uno.
pub(super) fn dest_action(cfg: &Config, line: &str) -> Result<Action, String> {
    let w: Vec<&str> = line.split_whitespace().collect();
    let dest = |id: Option<&&str>, usage: &str| -> Result<&msa_core::Destination, String> {
        let id = id.ok_or(usage)?;
        cfg.destinations.iter().find(|d| d.id == *id).ok_or(format!("no existe el destino «{id}»"))
    };
    let streams = || cfg.destinations.iter().filter(|d| !msa_core::is_recording(&d.url));
    match w[0] {
        "destino-opcion" => {
            const USE: &str = "uso: destino-opcion <destino> adaptativo si|no|auto | prioridad <0-10> | codec h264|hevc|av1 | al-parar enviar|cortar";
            let d = dest(w.get(1), USE)?;
            let (mut adaptive, mut priority, mut codec, mut cut_on_stop) = (d.adaptive, d.priority, d.codec, d.cut_on_stop);
            match (w.get(2).copied(), w.get(3).copied()) {
                (Some("adaptativo"), Some("auto")) => adaptive = None,
                (Some("adaptativo"), Some("si" | "sí")) => adaptive = Some(true),
                (Some("adaptativo"), Some("no")) => adaptive = Some(false),
                (Some("prioridad"), Some(n)) => priority = n.parse().map_err(|_| USE)?,
                (Some("codec"), Some(c)) => codec = VideoCodec::named(c).ok_or(USE)?,
                (Some("al-parar"), Some("enviar")) => cut_on_stop = false,
                (Some("al-parar"), Some("cortar")) => cut_on_stop = true,
                _ => return Err(USE.into()),
            }
            Ok(Action::SetDestinationOptions { id: d.id.clone(), adaptive, priority, codec, cut_on_stop })
        }
        "destino-incluir" => {
            const USE: &str = "uso: destino-incluir <destino> si|no";
            let d = dest(w.get(1), USE)?;
            let on = match w.get(2).copied() {
                Some("si" | "sí") => true,
                Some("no") => false,
                _ => return Err(USE.into()),
            };
            let mut off: Vec<String> = cfg.destinations.iter().filter(|x| x.off && x.id != d.id).map(|x| x.id.clone()).collect();
            if !on {
                off.push(d.id.clone());
            }
            Ok(Action::SetOffDests { off })
        }
        "grupo-destinos" => {
            const USE: &str = "uso: grupo-destinos guardar|cargar|borrar <nombre>";
            let name = words_from(line, 2);
            if name.is_empty() {
                return Err(USE.into());
            }
            let mut groups = cfg.dest_groups.clone();
            match w.get(1).copied() {
                // los encendidos de ahora (solo emisiones: las grabaciones van con «Iniciar grabación»)
                Some("guardar") => {
                    groups.insert(name, streams().filter(|d| !d.off).map(|d| d.id.clone()).collect());
                    Ok(Action::SetDestGroups { groups })
                }
                Some("borrar") => {
                    groups.remove(&name).ok_or(format!("no hay ningún grupo «{name}»"))?;
                    Ok(Action::SetDestGroups { groups })
                }
                Some("cargar") => {
                    let on = groups.get(&name).ok_or(format!("no hay ningún grupo «{name}» (hay: {})", groups.keys().cloned().collect::<Vec<_>>().join(", ")))?;
                    Ok(Action::SetOffDests { off: streams().filter(|d| !on.contains(&d.id)).map(|d| d.id.clone()).collect() })
                }
                _ => Err(USE.into()),
            }
        }
        _ => {
            const USE: &str = "uso: delay-perfil guardar <segundos> <nombre> | borrar <nombre> | aplicar <destino,destino…|todo> <nombre>";
            let mut profiles = cfg.delay_profiles.clone();
            match w.get(1).copied() {
                Some("guardar") => {
                    let secs = w.get(2).and_then(|s| s.parse().ok()).ok_or(USE)?;
                    let name = words_from(line, 3);
                    if name.is_empty() {
                        return Err(USE.into());
                    }
                    profiles.insert(name, secs);
                    Ok(Action::SetDelayProfiles { profiles })
                }
                Some("borrar") => {
                    let name = words_from(line, 2);
                    profiles.remove(&name).ok_or(format!("no hay ningún perfil de delay «{name}»"))?;
                    Ok(Action::SetDelayProfiles { profiles })
                }
                Some("aplicar") => {
                    let name = words_from(line, 3);
                    let secs = *profiles.get(&name).ok_or(format!("no hay ningún perfil de delay «{name}»"))?;
                    let targets: Vec<String> = match w.get(2).copied().ok_or(USE)? {
                        "todo" => streams().map(|d| d.id.clone()).collect(),
                        list => list.split(',').map(str::to_string).collect(),
                    };
                    Ok(Action::SetDestinationDelays { delays: targets.into_iter().map(|id| (id, secs)).collect() })
                }
                _ => Err(USE.into()),
            }
        }
    }
}

/// `chat twitch <canal>` añade el chat y `chat-quitar twitch <canal>` lo quita (o `kick`). Vale pegar el enlace del canal.
/// `chat-resaltar <palabra>` y `chat-resaltar quitar <palabra>`: palabras que resaltan mensajes (CHA-07).
pub(super) fn chat_action(cfg: &Config, line: &str) -> Result<Action, String> {
    const USE: &str = "uso: chat twitch|kick <canal> | chat-quitar twitch|kick <canal> | chat-resaltar [quitar] <palabra>";
    let w: Vec<&str> = line.split_whitespace().collect();
    if w.first() == Some(&"chat-resaltar") {
        let (remove, word) = match (w.get(1), w.get(2)) {
            (Some(&"quitar"), Some(word)) => (true, word),
            (Some(word), None) => (false, word),
            _ => return Err(USE.into()),
        };
        let word = word.trim_start_matches('@').to_lowercase();
        let mut words = cfg.chat_highlight.clone();
        match (remove, words.contains(&word)) {
            (true, false) => return Err(format!("no se resalta «{word}»")),
            (false, true) => return Err(format!("«{word}» ya se resalta")),
            (true, true) => words.retain(|x| *x != word),
            (false, false) => words.push(word),
        }
        return Ok(Action::SetChatHighlight { words });
    }
    let (Some(cmd), Some(platform), Some(name)) = (w.first(), w.get(1), w.get(2)) else { return Err(USE.into()) };
    // «https://www.twitch.tv/Canal/» o «@Canal» → «canal»
    let channel = name.trim_end_matches('/').rsplit('/').next().unwrap_or(name).trim_start_matches(['@', '#']).to_lowercase();
    let c = msa_core::ChatChannel { platform: platform.to_lowercase(), channel };
    let mut chat = cfg.chat.clone();
    if *cmd == "chat-quitar" {
        let before = chat.len();
        chat.retain(|x| *x != c);
        if chat.len() == before {
            return Err(format!("no se lee el chat de {} {}", c.platform, c.channel));
        }
    } else {
        c.validate()?;
        if chat.contains(&c) {
            return Err(format!("el chat de {} {} ya está", c.platform, c.channel));
        }
        chat.push(c);
    }
    Ok(Action::SetChat { chat })
}

/// Perfiles de salida del modo simplificado (APA): eligen bitrate, altura y FPS sin saber de codificación.
pub(super) const PROFILES: [&str; 5] = ["lienzo", "twitch", "youtube", "tiktok", "ligero"];

/// (kbps, altura, fps) del perfil para un lienzo de `canvas_h` de alto. «lienzo» = sin ajustes propios.
pub(super) fn output_profile(name: &str, canvas_h: u32) -> Option<(Option<u32>, Option<u32>, Option<u32>)> {
    Some(match name {
        "lienzo" => (None, None, None),
        "twitch" => (Some(6000), None, Some(60)), // Twitch (y Kick y X) no pasan de 60 FPS aunque el lienzo vaya a 180
        "youtube" => (Some(9000), None, Some(60)),  // YouTube recomienda 9000–12000 para 1080p60
        "tiktok" => (Some(4000), None, Some(30)),   // TikTok LIVE va a 30 FPS
        "ligero" => (Some(3000), Some(canvas_h * 2 / 3 / 2 * 2), Some(30)), // 720p (o 720×1280 en vertical) para internet lento
        _ => return None,
    })
}

/// El perfil que conviene al destino según su plataforma (por el principio de su nombre: «youtube», «tiktok-2»…).
pub(super) fn platform_profile(id: &str) -> &'static str {
    match id.split(['-', '_']).next().unwrap_or("") {
        "youtube" => "youtube",
        "tiktok" | "instagram" => "tiktok",
        "twitch" | "kick" | "x" => "twitch",
        _ => "lienzo",
    }
}

/// Dónde va una cámara añadida sobre otras capas en un lienzo de `w`×`h`: una esquina en 16:9 en horizontal (un
/// cuarto del ancho, con margen) y la franja de arriba en vertical.
pub(super) fn webcam_spot(w: i32, h: i32) -> msa_core::Rect {
    if h > w {
        return msa_core::Rect { x: 0, y: 0, w, h: w * 9 / 16 };
    }
    let (cw, margin) = (w / 4, w / 40);
    let ch = cw * 9 / 16;
    msa_core::Rect { x: w - cw - margin, y: h - ch - margin, w: cw, h: ch }
}

pub(super) fn parse_command(line: &str) -> Result<Command, String> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let source = |i: usize| {
        words
            .get(i)
            .map(|s| s.to_string())
            .ok_or("falta el nombre de la fuente")
    };
    Ok(match words.first().copied() {
        Some("vista-previa") => Command::Preview(match words.get(1).copied() {
            Some("si" | "sí") => true,
            Some("no") => false,
            _ => return Err("uso: vista-previa si|no".into()),
        }),
        Some("vol") => {
            let pct: f32 = words
                .get(2)
                .and_then(|v| v.parse().ok())
                .ok_or("uso: vol <fuente> <0-200>")?;
            Command::Do(Action::SetVolume {
                source: source(1)?,
                volume: pct / 100.0,
            })
        }
        Some("mute") => Command::Do(Action::SetMuted {
            source: source(1)?,
            muted: true,
        }),
        Some("unmute") => Command::Do(Action::SetMuted {
            source: source(1)?,
            muted: false,
        }),
        Some("undo" | "deshacer") => Command::Undo,
        Some("redo" | "rehacer") => Command::Redo,
        Some("foto") => Command::Snapshot,
        Some("apps") => Command::ListApps,
        Some("niveles") => Command::Levels,
        Some("filtro-activar" | "filtro-mover" | "filtro-ajustar" | "filtros-copiar" | "filtros-preset" | "fuente-mover") => Command::Filters(line.trim().to_string()),
        Some("fuente-ocultar") => Command::Do(Action::SetMixerHidden {
            source: source(1)?,
            hidden: match words.get(2).copied() {
                Some("si" | "sí") => true,
                Some("no") => false,
                _ => return Err("uso: fuente-ocultar <fuente> si|no (oculta en el mezclador; sigue sonando)".into()),
            },
        }),
        Some("micro") => Command::Do(Action::SetAudioDevice {
            source: source(1)?,
            device: match words.get(2).copied() {
                Some("predeterminado") => None,
                Some(id) => Some(id.to_string()),
                None => return Err("uso: micro <fuente> <id del dispositivo|predeterminado> (los ids salen con «micros»)".into()),
            },
        }),
        Some("audio-nueva") => {
            const USE: &str = "uso: audio-nueva <nombre> micro [id del dispositivo] | app <ejecutable> | escritorio-sin <ejecutable>";
            let id = words.get(1).ok_or(USE)?.to_string();
            let kind = match (words.get(2).copied(), words.get(3)) {
                (Some("micro"), _) => SourceKind::Microphone,
                (Some("app"), Some(exe)) => SourceKind::App(exe.to_string()),
                (Some("escritorio-sin"), Some(exe)) => SourceKind::DesktopExcept(exe.to_string()),
                _ => return Err(USE.into()),
            };
            let mut a = msa_core::AudioSource::new(&id, kind);
            if a.kind == SourceKind::Microphone {
                a.device = words.get(3).map(|d| d.to_string());
            }
            Command::Do(Action::AddAudioSource { source: a, at: usize::MAX })
        }
        Some("audio-quitar") => Command::Do(Action::RemoveAudioSource { id: source(1)? }),
        Some("micros") => Command::ListMics,
        Some("volumen-escena") => {
            const USE: &str = "uso: volumen-escena <escena> <fuente> <0-200|quitar>";
            let v = words.get(3).ok_or(USE)?;
            Command::Do(Action::SetSceneVolume {
                scene: words.get(1).ok_or(USE)?.to_string(),
                source: source(2)?,
                volume: if *v == "quitar" { None } else { Some(v.trim_end_matches('%').parse::<f32>().map_err(|_| USE)? / 100.0) },
            })
        }
        Some("solo") => Command::Solo(Some(source(1)?).filter(|s| s != "no")),
        Some("escuchar-sin-filtros") => Command::RawMonitor(
            source(1)?,
            match words.get(2).copied() {
                Some("si" | "sí") => true,
                Some("no") => false,
                _ => return Err("uso: escuchar-sin-filtros <fuente> si|no".into()),
            },
        ),
        Some("filtro") => Command::Filter {
            source: source(1)?,
            name: words.get(2).ok_or(format!("uso: filtro <fuente> <{}> <si|no|dB de la ganancia|fuente del ducking>", Filter::KINDS.join("|")))?.to_string(),
            value: words.get(3).ok_or("falta si, no o los dB de la ganancia")?.to_string(),
        },
        Some("maestro") => Command::Do(Action::SetMasterVolume {
            volume: words.get(1).and_then(|v| v.parse::<f32>().ok()).ok_or("uso: maestro <0-200>")? / 100.0,
        }),
        Some("balance") => Command::Do(Action::SetBalance {
            source: source(1)?,
            balance: words.get(2).and_then(|v| v.parse::<f32>().ok()).ok_or("uso: balance <fuente> <-100 izquierda … 100 derecha>")? / 100.0,
        }),
        Some("destinos") => Command::Dests,
        // la clave no pasa por aquí (los comandos se registran en el log): la ventana la cifra y guarda antes
        Some("transicion-ya" | "transición-ya") => Command::TransitionNow,
        Some("transicion-archivo") => {
            let path = line.trim().split_once(char::is_whitespace).map_or("", |x| x.1).trim().trim_matches('"');
            if path.is_empty() {
                return Err("uso: transicion-archivo <vídeo del stinger o imagen del luma | quitar>".into());
            }
            Command::Do(Action::SetTransitionParams { file: Some(if path == "quitar" { String::new() } else { path.into() }), cut_ms: None, softness: None })
        }
        Some("transicion-punto") => Command::Do(Action::SetTransitionParams {
            file: None,
            cut_ms: Some(words.get(1).and_then(|v| v.parse().ok()).ok_or("uso: transicion-punto <ms del stinger en que cambia la escena>")?),
            softness: None,
        }),
        Some("transicion-suavizado") => Command::Do(Action::SetTransitionParams {
            file: None,
            cut_ms: None,
            softness: Some(words.get(1).and_then(|v| v.parse::<f32>().ok()).ok_or("uso: transicion-suavizado <0-100>")? / 100.0),
        }),
        Some("transicion-lienzo") => {
            let rest = line.trim().split_once(char::is_whitespace).map_or("", |x| x.1).trim();
            let (id, rest) = rest.split_once(char::is_whitespace).ok_or("uso: transicion-lienzo <lienzo> <tipo|general> [ms] [archivo]")?;
            Command::Do(Action::SetCanvasTransition { id: id.into(), transition: parse_transition(rest)? })
        }
        Some("animar") => Command::Animate(parse_animate(&words)?),
        Some("transicion" | "transición") => {
            const USE: &str = "uso: transicion <ms, 0 = corte> | transicion corte|fundido|deslizar|barrido|stinger|luma|movimiento";
            let w = words.get(1).ok_or(USE)?;
            match TransitionKind::named(w) {
                Some(kind) => Command::Do(Action::SetTransitionKind { kind }),
                None => Command::Do(Action::SetTransition { ms: w.parse().map_err(|_| USE)? }),
            }
        }
        Some("fps") => Command::Do(Action::SetFps {
            fps: words.get(1).and_then(|v| v.parse().ok()).ok_or("uso: fps <1-240> (se aplica con reiniciar-motor)")?,
        }),
        Some("lienzo") => {
            let usage = "uso: lienzo <lienzo> <ancho>x<alto> (p. ej. lienzo horizontal 1280x720; se aplica al reiniciar el motor)";
            let (w, h) = words.get(2).and_then(|v| v.split_once(['x', 'X', '×'])).ok_or(usage)?;
            Command::Do(Action::SetCanvasSize { id: words.get(1).ok_or(usage)?.to_string(), width: w.parse().map_err(|_| usage)?, height: h.parse().map_err(|_| usage)? })
        }
        Some("atajo" | "atajo-quitar") => Command::Hotkey(line.trim().to_string()),
        Some("chat" | "chat-quitar" | "chat-resaltar") => Command::Chat(line.trim().to_string()),
        Some("chat-mostrar") => Command::ChatShow(words.get(1).and_then(|v| v.parse().ok()).ok_or("uso: chat-mostrar <nº de mensaje>")?),
        Some("auto" | "auto-quitar" | "auto-activar" | "auto-importar") => Command::Auto(line.trim().to_string()),
        Some("video") => Command::Media(line.trim().to_string()),
        Some("contador") => Command::Counter(line.trim().to_string()),
        Some("recargar") => Command::Reload(line.trim().to_string()),
        Some("probar") => Command::Test(words.get(1).ok_or("uso: probar <destino>")?.to_string()),
        Some("prueba-subida") => Command::UploadTest(words.get(1).ok_or("uso: prueba-subida <destino de Twitch>")?.to_string()),
        Some("medir-impacto") => Command::Impact,
        Some("adelanto-audio") => Command::Do(Action::SetAudioLead {
            ms: words.get(1).and_then(|v| v.trim_end_matches("ms").parse().ok()).ok_or("uso: adelanto-audio <ms, 0–300> (cuánto se adelanta el audio a la imagen; por defecto 40)")?,
        }),
        Some("rendimiento") => Command::Do(Action::SetPerfProfile {
            profile: words.get(1).and_then(|w| msa_core::PerfProfile::named(w)).ok_or("uso: rendimiento rendimiento|equilibrado|calidad")?,
        }),
        Some("delay") => Command::Do(Action::SetDestinationDelay {
            id: words.get(1).ok_or("uso: delay <destino> <segundos, 0 = sin delay>")?.to_string(),
            secs: words.get(2).and_then(|v| v.parse().ok()).ok_or("uso: delay <destino> <segundos, 0 = sin delay>")?,
        }),
        Some("destino-perfil") => {
            let (Some(id), Some(name)) = (words.get(1), words.get(2)) else { return Err(format!("uso: destino-perfil <destino> <{}>", PROFILES.join("|"))) };
            Command::Profile(id.to_string(), name.to_string())
        }
        Some("destino-nuevo") => {
            let (Some(id), Some(canvas)) = (words.get(1), words.get(2)) else { return Err("uso: destino-nuevo <nombre> <lienzo> (la clave se pone después en su ventana)".into()) };
            // apagado: con `enabled` empezaría a emitir solo al abrir la app; se emite con «Iniciar transmisión»
            // con el perfil de su plataforma: si no, codificaría a los FPS del lienzo (180), que ninguna acepta
            let (kbps, height, fps) = output_profile(platform_profile(id), 0).unwrap();
            let dest = msa_core::Destination { id: id.to_string(), canvas: canvas.to_string(), url: format!("clave:{id}"), enabled: false, replay_seconds: 0, delay_seconds: 0, kbps, height, fps, split_minutes: 0, split_mb: 0, ..Default::default() };
            Command::Do(Action::AddDestination { dest, at: usize::MAX, muted_from: Vec::new() })
        }
        Some("destino-quitar") => Command::Do(Action::RemoveDestination { id: words.get(1).ok_or("uso: destino-quitar <destino>")?.to_string() }),
        Some("destino-clave") => {
            let id = words.get(1).ok_or("uso: destino-clave <destino> (después de guardar su clave en el panel Destinos)")?;
            Command::Do(Action::SetDestinationUrl { id: id.to_string(), url: format!("clave:{id}") })
        }
        Some(w @ ("importar-obs" | "coleccion-importar" | "coleccion-exportar")) => {
            let path = line.trim()[w.len()..].trim().trim_matches('"');
            if path.is_empty() {
                return Err(format!("uso: {w} <archivo{}>", if w == "importar-obs" { ".json de %APPDATA%\\obs-studio\\basic\\scenes" } else { ".bolcol" }));
            }
            Command::Transfer(w.to_string(), path.to_string())
        }
        Some("escena-plantilla" | "escena-desde-plantilla" | "plantilla-borrar") => Command::Template(line.trim().to_string()),
        Some("repetir") => Command::Repeat(match words.get(1) {
            None => None,
            Some(s) => Some(s.parse().ok().filter(|s| (1..=600).contains(s)).ok_or("uso: repetir [segundos, 1–600]")?),
        }),
        Some("repetir-mostrar") => Command::ReplayShow(line.trim()["repetir-mostrar".len()..].trim().to_string()),
        Some(w) if w.starts_with("escena-") || w.starts_with("capa-") => Command::Scenes(line.trim().to_string()),
        Some(w) if w == "coleccion" || w.starts_with("coleccion-") => Command::Collection(line.trim().to_string()),
        Some("estado") => Command::Status,
        Some("salir") => Command::Quit,
        Some("respaldo") => Command::Do(Action::SetFallbackScene { scene: match words.get(1) {
            None => return Err("uso: respaldo <escena> | respaldo quitar (escena si se pierde la captura en directo)".into()),
            Some(&"quitar") => None,
            Some(s) => Some(s.to_string()),
        } }),
        Some("reiniciar-motor") => Command::Restart,
        Some("cargar-fuentes") => Command::LoadSources,
        Some("silenciar") => Command::ToggleMute(source(1)?),
        Some("guardar") => Command::SaveReplay,
        Some(w @ ("pausar" | "reanudar")) => Command::Pause(words.get(1).map(|s| s.to_string()), w == "pausar"),
        Some("marcador") => Command::Marker(line.trim().strip_prefix("marcador").unwrap_or("").trim().to_string()),
        Some("remux") => {
            let path = line.trim().strip_prefix("remux").unwrap_or("").trim().trim_matches('"');
            if path.is_empty() {
                return Err("uso: remux <archivo.mkv> (crea al lado el .mp4, sin recodificar)".into());
            }
            Command::Remux(path.to_string())
        }
        Some("dividir") => {
            const USE: &str = "uso: dividir <grabación> <minutos, 0 = no> [MB, 0 = no]";
            let n = |i: usize| words.get(i).map_or(Ok(0), |v| v.parse::<u32>().map_err(|_| USE));
            Command::Do(Action::SetDestinationSplit { id: words.get(1).ok_or(USE)?.to_string(), minutes: words.get(2).ok_or(USE).and_then(|_| n(2))?, mb: n(3)? })
        }
        Some("grabar-con-directo") => Command::Do(Action::SetRecordWithStream {
            on: match words.get(1).copied() {
                Some("si" | "sí") => true,
                Some("no") => false,
                _ => return Err("uso: grabar-con-directo si|no".into()),
            },
        }),
        Some(w @ ("iniciar" | "parar" | "cortar")) => {
            let id = words.get(1).ok_or(format!("uso: {w} <destino|todo>{}", if w == "parar" { " [enviar|cortar]" } else { "" }))?.to_string();
            match (w, words.get(2).copied()) {
                ("iniciar", _) => Command::Start(id),
                ("cortar", _) | ("parar", Some("cortar")) => Command::Stop(id, Some(true)),
                ("parar", Some("enviar")) => Command::Stop(id, Some(false)),
                ("parar", None) => Command::Stop(id, None),
                _ => return Err("uso: parar <destino|todo> [enviar|cortar]".into()),
            }
        }
        Some("destino-opcion" | "destino-incluir" | "grupo-destinos" | "delay-perfil") => Command::DestCfg(line.trim().to_string()),
        Some("subida") => Command::Do(Action::SetUploadLimit {
            kbps: words.get(1).and_then(|v| v.parse().ok()).ok_or("uso: subida <kbps, 0 = sin límite> (límite de subida de todas las emisiones)")?,
        }),
        Some("ruta") => Command::Do(Action::SetRoute {
            source: source(1)?,
            target: words.get(2).ok_or("uso: ruta <fuente> <lienzo|destino> si|no")?.to_string(),
            heard: match words.get(3).copied() {
                Some("si" | "sí") => true,
                Some("no") => false,
                _ => return Err("uso: ruta <fuente> <lienzo|destino> si|no".into()),
            },
        }),
        Some("retraso") => Command::Do(Action::SetDelay {
            source: source(1)?,
            delay_ms: words.get(2).and_then(|v| v.parse().ok()).ok_or("uso: retraso <fuente> <ms 0-2000>")?,
        }),
        Some("mono") => Command::Do(Action::SetMono { source: source(1)?, mono: true }),
        Some("estereo" | "estéreo") => Command::Do(Action::SetMono { source: source(1)?, mono: false }),
        Some("escuchar") => Command::Do(Action::SetMonitor { source: source(1)?, monitor: true }),
        Some("noescuchar") => Command::Do(Action::SetMonitor { source: source(1)?, monitor: false }),
        Some("capa") => {
            const USE: &str = "uso: capa <escena> <lienzo> <nº> <x> <y> <ancho> <alto> | capa <escena> <lienzo> <nº> completa";
            let n = |i: usize| words.get(i).and_then(|v| v.parse::<i32>().ok()).ok_or(USE);
            let rect = if words.get(4) == Some(&"completa") { None } else { Some(msa_core::Rect { x: n(4)?, y: n(5)?, w: n(6)?, h: n(7)? }) };
            Command::Do(Action::SetLayerRect {
                scene: words.get(1).ok_or(USE)?.to_string(),
                canvas: words.get(2).ok_or(USE)?.to_string(),
                layer: words.get(3).and_then(|v| v.parse().ok()).ok_or(USE)?,
                // a mano se coloca exacta; «completa» vuelve a encajarla en el lienzo
                stretch: rect.is_some(),
                rect,
            })
        }
        Some("color-key" | "luma" | "nitidez" | "desenfoque" | "pixelado" | "desplazar" | "lut" | "mascara" | "fusion" | "filtro-capa") => Command::Fx(line.trim().to_string()),
        Some("ajuste") => {
            const USE: &str = "uso: ajuste <escena> <lienzo> <nº> encajar|estirar|rellenar";
            let (stretch, fill) = match words.get(4).copied() {
                Some("encajar") => (false, false),
                Some("estirar") => (true, false),
                Some("rellenar") => (false, true),
                _ => return Err(USE.into()),
            };
            Command::Do(Action::SetLayerFit { scene: words.get(1).ok_or(USE)?.to_string(), canvas: words.get(2).ok_or(USE)?.to_string(), layer: words.get(3).and_then(|v| v.parse().ok()).ok_or(USE)?, stretch, fill })
        }
        Some(w @ ("recorte" | "rotar" | "bloquear" | "ocultar" | "opacidad" | "espejo" | "color-capa" | "croma" | "marco")) => {
            let usage = match w {
                "marco" => "uso: marco <escena> <lienzo> <nº> <radio px> <grosor px> <#RRGGBB[AA]> | marco <escena> <lienzo> <nº> no",
                "croma" => "uso: croma <escena> <lienzo> <nº> <#RRGGBB> <similitud %> <suavizado %> <quitar reflejo %> | croma <escena> <lienzo> <nº> no",
                "color-capa" => "uso: color-capa <escena> <lienzo> <nº> <brillo -100…100> <contraste %> <saturación %> <gamma %> | color-capa <escena> <lienzo> <nº> no",
                "opacidad" => "uso: opacidad <escena> <lienzo> <nº> <0-100>",
                "espejo" => "uso: espejo <escena> <lienzo> <nº> si|no",
                "recorte" => "uso: recorte <escena> <lienzo> <nº> <izq> <arriba> <der> <abajo>",
                "rotar" => "uso: rotar <escena> <lienzo> <nº> <grados>",
                "ocultar" => "uso: ocultar <escena> <lienzo> <nº> si|no",
                _ => "uso: bloquear <escena> <lienzo> <nº> si|no",
            };
            let (scene, canvas) = (words.get(1).ok_or(usage)?.to_string(), words.get(2).ok_or(usage)?.to_string());
            let layer = words.get(3).and_then(|v| v.parse().ok()).ok_or(usage)?;
            let num = |i: usize| words.get(i).and_then(|v| v.parse::<u32>().ok()).ok_or(usage);
            Command::Do(match w {
                "recorte" => Action::SetLayerCrop { scene, canvas, layer, crop: Some(Crop { left: num(4)?, top: num(5)?, right: num(6)?, bottom: num(7)? }) },
                "rotar" => Action::SetLayerRotation { scene, canvas, layer, rotation: words.get(4).and_then(|v| v.parse().ok()).ok_or(usage)? },
                "marco" => Action::SetLayerFrame {
                    scene,
                    canvas,
                    layer,
                    frame: match words.get(4).copied() {
                        Some("no") => None,
                        _ => {
                            let num = |i: usize| words.get(i).and_then(|v| v.parse::<f32>().ok()).ok_or(usage);
                            Some(msa_core::Frame { radius: num(4)?, width: num(5)?, color: words.get(6).ok_or(usage)?.to_string() })
                        }
                    },
                },
                "croma" => Action::SetLayerKey {
                    scene,
                    canvas,
                    layer,
                    key: match words.get(4).copied() {
                        Some("no") => None,
                        c => {
                            let pct = |i: usize| words.get(i).and_then(|v| v.parse::<f32>().ok()).map(|v| v / 100.0).ok_or(usage);
                            Some(msa_core::ChromaKey { color: c.ok_or(usage)?.to_string(), similarity: pct(5)?, smoothness: pct(6)?, spill: pct(7)? })
                        }
                    },
                },
                "color-capa" => Action::SetLayerColor {
                    scene,
                    canvas,
                    layer,
                    color: match words.get(4).copied() {
                        Some("no") => None,
                        _ => {
                            let pct = |i: usize| words.get(i).and_then(|v| v.parse::<f32>().ok()).map(|v| v / 100.0).ok_or(usage);
                            Some(msa_core::ColorAdjust { brightness: pct(4)?, contrast: pct(5)?, saturation: pct(6)?, gamma: pct(7)? })
                        }
                    },
                },
                "opacidad" => Action::SetLayerOpacity { scene, canvas, layer, opacity: words.get(4).and_then(|v| v.parse::<f32>().ok()).ok_or(usage)? / 100.0 },
                "espejo" => Action::SetLayerFlip {
                    scene,
                    canvas,
                    layer,
                    flip: match words.get(4).copied() {
                        Some("si" | "sí") => true,
                        Some("no") => false,
                        _ => return Err(usage.into()),
                    },
                },
                "ocultar" => Action::SetLayerHidden {
                    scene,
                    canvas,
                    layer,
                    hidden: match words.get(4).copied() {
                        Some("si" | "sí") => true,
                        Some("no") => false,
                        _ => return Err(usage.into()),
                    },
                },
                _ => Action::SetLayerLocked {
                    scene,
                    canvas,
                    layer,
                    locked: match words.get(4).copied() {
                        Some("si" | "sí") => true,
                        Some("no") => false,
                        _ => return Err(usage.into()),
                    },
                },
            })
        }
        Some("escena") => {
            const USE: &str = "uso: escena <nombre> [transición] [ms]";
            let scene = words.get(1).ok_or(USE)?.to_string();
            match words.get(2) {
                None => Command::Do(Action::SetScene { scene }),
                Some(k) => Command::SceneWith(
                    scene,
                    TransitionKind::named(k).ok_or(format!("transición desconocida «{k}» ({USE})"))?,
                    words.get(3).map(|v| v.parse().map_err(|_| USE)).transpose()?,
                ),
            }
        }
        _ => return Err(format!("comando desconocido: «{}»", line.trim())),
    })
}

/// Un filtro de vídeo de una capa (FVI-04…15, DIN-15, DIN-18) → SetLayerFx con todos los de la capa.
/// Porcentajes de 0 a 100; las rutas van al final y pueden llevar espacios.
pub(super) fn fx_action(cfg: &Config, line: &str) -> Result<Action, String> {
    let mut w = line.trim().splitn(5, char::is_whitespace).filter(|v| !v.is_empty());
    let cmd = w.next().unwrap_or("");
    let usage = match cmd {
        "color-key" => "uso: color-key <escena> <lienzo> <nº> <#RRGGBB> <similitud %> <suavizado %> | color-key <escena> <lienzo> <nº> no",
        "luma" => "uso: luma <escena> <lienzo> <nº> <mín. %> <máx. %> <suavizado %> | luma <escena> <lienzo> <nº> no",
        "nitidez" => "uso: nitidez <escena> <lienzo> <nº> <0-100 %>",
        "desenfoque" => "uso: desenfoque <escena> <lienzo> <nº> <radio px 0-16>",
        "pixelado" => "uso: pixelado <escena> <lienzo> <nº> <bloque px, 0 = sin>",
        "desplazar" => "uso: desplazar <escena> <lienzo> <nº> <x px/s> <y px/s>",
        "lut" => "uso: lut <escena> <lienzo> <nº> <intensidad %> <archivo .cube> | lut <escena> <lienzo> <nº> no",
        "mascara" => "uso: mascara <escena> <lienzo> <nº> alfa|luminancia <imagen> | mascara <escena> <lienzo> <nº> no",
        "fusion" => "uso: fusion <escena> <lienzo> <nº> normal|sumar|multiplicar|trama|restar|aclarar|oscurecer",
        _ => "uso: filtro-capa <escena> <lienzo> <nº> <filtro> si|no",
    };
    let (scene, canvas) = (w.next().ok_or(usage)?.to_string(), w.next().ok_or(usage)?.to_string());
    let layer = w.next().and_then(|v| v.parse::<usize>().ok()).ok_or(usage)?;
    let rest = w.next().unwrap_or("").trim();
    let args: Vec<&str> = rest.split_whitespace().collect();
    let num = |i: usize| args.get(i).and_then(|v| v.parse::<f32>().ok()).ok_or(usage);
    let pct = |i: usize| num(i).map(|v| v / 100.0);
    let no = args.first() == Some(&"no");
    let current = cfg.scene(&scene)?.layers.get(&canvas).and_then(|l| l.get(layer)).ok_or(format!("la escena «{scene}» no tiene capa {layer} en el lienzo «{canvas}»"))?;
    let mut fx = current.fx.clone();
    match cmd {
        "color-key" => fx.color_key = if no { None } else { Some(msa_core::ColorKey { color: args.first().ok_or(usage)?.to_string(), similarity: pct(1)?, smoothness: pct(2)? }) },
        "luma" => fx.luma_key = if no { None } else { Some(msa_core::LumaKey { min: pct(0)?, max: pct(1)?, smoothness: pct(2)? }) },
        "nitidez" => fx.sharpen = pct(0)?,
        "desenfoque" => fx.blur = num(0)?,
        "pixelado" => fx.pixelate = args.first().and_then(|v| v.parse().ok()).ok_or(usage)?,
        "desplazar" => fx.scroll = [num(0)?, num(1)?],
        "lut" => {
            fx.lut = if no {
                None
            } else {
                let path = rest.split_once(char::is_whitespace).map(|(_, p)| p.trim().trim_matches('"')).filter(|p| !p.is_empty()).ok_or(usage)?;
                Some(msa_core::Lut { path: path.into(), amount: pct(0)? })
            }
        }
        "mascara" => {
            fx.mask = if no {
                None
            } else {
                let luma = match args.first().copied() {
                    Some("alfa") => false,
                    Some("luminancia") => true,
                    _ => return Err(usage.into()),
                };
                let path = rest.split_once(char::is_whitespace).map(|(_, p)| p.trim().trim_matches('"')).filter(|p| !p.is_empty()).ok_or(usage)?;
                Some(msa_core::Mask { path: path.into(), luma })
            }
        }
        "fusion" => fx.blend = args.first().and_then(|v| msa_core::BlendMode::named(v)).ok_or(usage)?,
        _ => {
            let (Some(name), Some(v)) = (args.first(), args.get(1)) else { return Err(usage.into()) };
            if !msa_core::VIDEO_FILTERS.contains(name) {
                return Err(format!("no hay filtro «{name}» (hay: {})", msa_core::VIDEO_FILTERS.join(", ")));
            }
            fx.off.retain(|o| o != name);
            match *v {
                "si" | "sí" => {}
                "no" => fx.off.push(name.to_string()),
                _ => return Err(usage.into()),
            }
        }
    }
    Ok(Action::SetLayerFx { scene, canvas, layer, fx })
}

/// La cadena de filtros de `source` con `name` añadido (al final, salvo la supresión de ruido, que va primero),
/// quitado (`no`) o, para la ganancia, con `value` dB. Si ya estaba, se enciende y se queda en su sitio con sus
/// valores. El ducking lo manda el micro (o `value`, si es una fuente).
pub(super) fn filter_action(cfg: &Config, source: &str, name: &str, value: &str) -> Result<Action, String> {
    let current = &cfg.audio.iter().find(|a| a.id == source).ok_or(format!("no existe la fuente «{source}»"))?.filters;
    let mut filter = Filter::named(name)?;
    let on = match (value, &mut filter) {
        ("si" | "sí", _) => true,
        ("no", _) => false,
        (v, Filter::Gain { db }) => {
            *db = v.parse().map_err(|_| format!("ganancia no válida: {v} (dB, p. ej. 6 o -3)"))?;
            true
        }
        (v, Filter::Ducking { source: s, .. }) if cfg.audio.iter().any(|a| a.id == v) => {
            *s = v.into();
            true
        }
        (v, _) => return Err(format!("usa si o no, no «{v}»")),
    };
    if let Filter::Ducking { source: s, .. } = &mut filter
        && s.is_empty()
    {
        let others = || cfg.audio.iter().filter(|a| a.id != source);
        *s = others().find(|a| a.kind == SourceKind::Microphone).or_else(|| others().next()).map(|a| a.id.clone()).ok_or("no hay otra fuente que mande el ducking")?;
    }
    let mut filters = current.clone();
    match (on, filters.iter().position(|f| f.filter.same_kind(&filter))) {
        (true, Some(i)) => {
            let explicit = !matches!(value, "si" | "sí");
            match (&mut filters[i].filter, filter) {
                (Filter::Gain { db }, Filter::Gain { db: new }) if explicit => *db = new,
                (Filter::Ducking { source: s, .. }, Filter::Ducking { source: new, .. }) if explicit => *s = new,
                _ => {}
            }
            filters[i].enabled = true;
        }
        // RNNoise funciona mejor con la señal sin tocar; el resto en el orden en que se piden
        (true, None) if matches!(filter, Filter::NoiseSuppression) => filters.insert(0, filter.into()),
        (true, None) => filters.push(filter.into()),
        (false, Some(i)) => drop(filters.remove(i)),
        (false, None) => {}
    }
    Ok(Action::SetFilters { source: source.into(), filters })
}

/// `filtro-activar <fuente> <nº> si|no`, `filtro-mover <fuente> <nº> arriba|abajo`, `filtro-ajustar <fuente> <nº> <valor> <número>`,
/// `filtros-copiar <origen> <destino>`, `filtros-preset <fuente> <preset>` (FAU-16, FAU-18) y `fuente-mover <fuente> arriba|abajo`
/// (MIX-14). Los filtros se cuentan desde 0, como las capas.
pub(super) fn filters_command(cfg: &Config, line: &str) -> Result<Action, String> {
    const USE: &str = "uso: filtro-activar <fuente> <nº> si|no | filtro-mover <fuente> <nº> arriba|abajo | filtro-ajustar <fuente> <nº> <valor> <número> (en el ducking también «fuente <id>») | filtros-copiar <origen> <destino> | filtros-preset <fuente> voz|diadema|condensador|ninguno | fuente-mover <fuente> arriba|abajo";
    let w: Vec<&str> = line.split_whitespace().collect();
    let id = *w.get(1).ok_or(USE)?;
    let at = cfg.audio.iter().position(|a| a.id == id).ok_or(format!("no existe la fuente «{id}»"))?;
    let mut filters = cfg.audio[at].filters.clone();
    let n = w.get(2).and_then(|v| v.parse::<usize>().ok());
    let n = || n.filter(|n| *n < filters.len()).ok_or(format!("{id} no tiene el filtro nº {} (tiene {}, desde 0)", w.get(2).unwrap_or(&"?"), filters.len()));
    let up = |i: usize| match w.get(i).copied() {
        Some("arriba") => Ok(true),
        Some("abajo") => Ok(false),
        _ => Err(USE.to_string()),
    };
    match w[0] {
        "filtro-activar" => {
            let i = n()?;
            filters[i].enabled = match w.get(3).copied() {
                Some("si" | "sí") => true,
                Some("no") => false,
                _ => return Err(USE.into()),
            };
        }
        "filtro-mover" => {
            let i = n()?;
            let j = if up(3)? { i.checked_sub(1) } else { Some(i + 1).filter(|j| *j < filters.len()) }.ok_or("ya está en el extremo")?;
            filters.swap(i, j);
        }
        "filtro-ajustar" => {
            let i = n()?;
            let (param, value) = (*w.get(3).ok_or(USE)?, *w.get(4).ok_or(USE)?);
            match &mut filters[i].filter {
                Filter::Ducking { source, .. } if param == "fuente" => *source = value.into(),
                f => f.set_param(param, value.parse().map_err(|_| format!("{value} no es un número"))?)?,
            }
        }
        "filtros-copiar" => {
            let to = *w.get(2).ok_or(USE)?;
            cfg.audio.iter().find(|a| a.id == to).ok_or(format!("no existe la fuente «{to}»"))?;
            return Ok(Action::SetFilters { source: to.into(), filters });
        }
        "filtros-preset" => filters = Filter::preset(w.get(2).ok_or(USE)?)?,
        "fuente-mover" => {
            let to = if up(2)? { at.checked_sub(1) } else { Some(at + 1).filter(|j| *j < cfg.audio.len()) }.ok_or("ya está en el extremo")?;
            return Ok(Action::MoveSource { source: id.into(), to });
        }
        _ => return Err(USE.into()),
    }
    Ok(Action::SetFilters { source: id.into(), filters })
}

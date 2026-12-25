//! El lienzo de edición: vista previa con asas para mover, girar y recortar capas, y el panel de
//! propiedades de una capa (fuente, filtros, chroma key, transición de escena).

use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    Move,
    /// Tirador de una esquina o un lado: qué bordes se mueven (`L`, `T`, `R`, `B`).
    Resize(u8),
    Rotate,
    /// Alt + tirador: recortar por esos bordes en vez de estirar (como en OBS).
    Crop(u8),
}

pub(super) struct Drag {
    pub(super) lane: usize,
    pub(super) layer: usize,
    pub(super) mode: Mode,
    pub(super) start: [i32; 4],
    /// Desplazamiento acumulado en píxeles del lienzo.
    pub(super) acc: egui::Vec2,
    /// Rotación mientras se gira.
    pub(super) rot: f32,
}

pub(super) const HANDLE: f32 = 7.0;
/// Distancia en pantalla a la que se pega una guía.
pub(super) const SNAP_PX: f32 = 8.0;
/// Separación del tirador de rotación sobre la capa.
pub(super) const ROT_HANDLE: f32 = 28.0;

/// Menú de una fuente (clic derecho en la vista previa o en la lista).
/// Devuelve `MENU_PROPS` o `MENU_COPY` si se pidió abrir las propiedades o copiar la capa.
/// Con una fuente copiada (`clip`), también se pegan sus filtros o su transformación en esta (DIN-13).
pub(super) fn layer_menu(ui: &mut egui::Ui, (scene, canvas): (&str, &str), size: (u32, u32), (li, count): (usize, usize), b: &LayerBox, clip: Option<&(String, String, usize)>, cmds: &mut Vec<String>) -> u8 {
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
    // de la fuente copiada a esta (no a sí misma)
    let from = clip.filter(|c| (c.0.as_str(), c.1.as_str(), c.2) != (scene, canvas, li));
    for (text, cmd, tip) in [("Pegar filtros", "capa-copiar-filtros", "Color, pantalla verde, marco y filtros de vídeo de la fuente copiada"), ("Pegar transformación", "capa-copiar-transformacion", "Posición, tamaño, recorte, giro, espejo y ajuste de la fuente copiada")] {
        let hint = if from.is_some() { tip } else { "Copia antes otra fuente (Ctrl+C)" };
        if ui.add_enabled(from.is_some(), egui::Button::new(text)).on_hover_text(hint).on_disabled_hover_text(hint).clicked()
            && let Some((fs, fc, fl)) = from
        {
            cmds.push(format!("{cmd} {fs} {fc} {fl} {scene} {canvas} {li}"));
            ui.close();
        }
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
    // a una esquina o a una mitad en un clic (la cámara abajo a la derecha, el chat a un lado…)
    ui.add_enabled_ui(!b.locked, |ui| {
        ui.menu_button("Colocar", |ui| {
            ui.set_min_width(200.0);
            for (text, spot) in PLACES {
                let [x, y, pw, ph] = place((cw, ch), (w, h), *spot);
                item(ui, true, text, format!("capa {scene} {canvas} {li} {x} {y} {pw} {ph}"));
            }
        });
    });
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

/// Sitios a los que se manda una capa con «Colocar».
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Spot {
    Corner(bool, bool),
    Half(bool),
}

const PLACES: &[(&str, Spot)] = &[
    ("Arriba a la izquierda", Spot::Corner(false, false)),
    ("Arriba a la derecha", Spot::Corner(true, false)),
    ("Abajo a la izquierda", Spot::Corner(false, true)),
    ("Abajo a la derecha", Spot::Corner(true, true)),
    ("Mitad izquierda", Spot::Half(false)),
    ("Mitad derecha", Spot::Half(true)),
];

/// Dónde queda una capa de `w`×`h` en un lienzo `cw`×`ch` al colocarla en `spot`. En una esquina conserva su
/// tamaño si cabe con margen; si es casi del lienzo (no se notaría), pasa a un cuarto del ancho con su forma.
/// En una mitad ocupa esa mitad entera.
pub(super) fn place((cw, ch): (i32, i32), (w, h): (i32, i32), spot: Spot) -> [i32; 4] {
    match spot {
        Spot::Half(right) => [if right { cw / 2 } else { 0 }, 0, cw / 2, ch],
        Spot::Corner(right, bottom) => {
            let m = cw.min(ch) / 40;
            let (mut w, mut h) = (w.max(2), h.max(2));
            if w > cw * 3 / 4 || h > ch * 3 / 4 {
                let nw = cw / 4;
                (w, h) = (nw, (h as i64 * nw as i64 / w as i64) as i32);
            }
            [if right { cw - w - m } else { m }, if bottom { ch - h - m } else { m }, w, h]
        }
    }
}

/// Cabecera de un filtro de vídeo: título, casilla para encenderlo o apagarlo sin perder sus valores (si tiene)
/// y «Restablecer» (devuelve `true` si se pulsó: quién llama manda el comando que lo quita).
pub(super) fn filter_header(ui: &mut egui::Ui, title: &str, fx: &msa_core::VideoFx, name: &str, set: bool, target: &str, cmds: &mut Vec<String>) -> bool {
    let mut reset = false;
    ui.horizontal(|ui| {
        heading(ui, title);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            reset = ui.add_enabled(set, egui::Button::new("Restablecer").small()).clicked();
            if set {
                let mut on = fx.on(name);
                if ui.checkbox(&mut on, "Activo").on_hover_text("Apagado no se aplica, pero guarda sus valores").changed() {
                    cmds.push(format!("filtro-capa {target} {name} {}", if on { "si" } else { "no" }));
                }
            }
        });
    });
    reset
}

/// Deslizador de un filtro: mientras se arrastra (y un momento después, lo que tarda el motor) manda su valor;
/// devuelve el valor al soltarlo.
pub(super) fn fx_slider(ui: &mut egui::Ui, id: (&str, &str), value: f32, range: std::ops::RangeInclusive<f32>, suffix: &str) -> Option<f32> {
    let id = egui::Id::unique(id);
    let now = ui.input(|i| i.time);
    let mut v = ui.data(|d| d.get_temp::<(f32, f64)>(id)).filter(|(_, t)| now - t < 0.6).map_or(value, |(v, _)| v);
    let r = ui.add(egui::Slider::new(&mut v, range).suffix(suffix).fixed_decimals(0));
    if r.changed() || r.dragged() {
        ui.data_mut(|d| d.insert_temp(id, (v, now)));
    }
    (r.drag_stopped() || r.lost_focus() || (r.changed() && !r.dragged() && !r.has_focus())).then_some(v)
}

/// Filtros de vídeo de Propiedades (FVI-04…15, DIN-15, DIN-18): cada uno con su casilla de activo y «Restablecer».
pub(super) fn fx_ui(ui: &mut egui::Ui, b: &LayerBox, target: &str, cmds: &mut Vec<String>) {
    let fx = &b.fx;
    let muted = |ui: &mut egui::Ui, t: &str| {
        ui.label(RichText::new(t).color(nebula::muted()));
    };
    let pct = |v: f32| (v * 100.0).round();
    ui.add_space(6.0);
    if filter_header(ui, "Color key", fx, "color-key", fx.color_key.is_some(), target, cmds) {
        cmds.push(format!("color-key {target} no"));
    }
    let (color, sim, smooth) = fx.color_key.as_ref().map_or(("#00FF00", 30.0, 8.0), |k| (k.color.as_str(), pct(k.similarity), pct(k.smoothness)));
    let ck = |c: &str, s: f32, m: f32| format!("color-key {target} {c} {} {}", s.round(), m.round());
    egui::Grid::new("color-key").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
        muted(ui, "Color");
        let mut c = msa_core::parse_color(color).map_or(Color32::GREEN, |c| Color32::from_rgb((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8));
        if ui.color_edit_button_srgba(&mut c).on_hover_text("Color que se quita (por distancia RGB)").changed() {
            let [r, g, bl, _] = c.to_srgba_unmultiplied();
            cmds.push(ck(&format!("#{r:02X}{g:02X}{bl:02X}"), sim, smooth));
        }
        ui.end_row();
        muted(ui, "Similitud");
        if let Some(v) = fx_slider(ui, (target, "ck-sim"), sim, 0.0..=100.0, " %") {
            cmds.push(ck(color, v, smooth));
        }
        ui.end_row();
        muted(ui, "Suavizado");
        if let Some(v) = fx_slider(ui, (target, "ck-suave"), smooth, 0.0..=100.0, " %") {
            cmds.push(ck(color, sim, v));
        }
        ui.end_row();
    });
    ui.add_space(6.0);
    if filter_header(ui, "Luma key", fx, "luma", fx.luma_key.is_some(), target, cmds) {
        cmds.push(format!("luma {target} no"));
    }
    let lk = fx.luma_key.map_or([0.0, 100.0, 5.0], |k| [pct(k.min), pct(k.max), pct(k.smoothness)]);
    egui::Grid::new("luma").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
        for (i, name, tip) in [(0, "Mínimo", "Lo más oscuro que esto se vuelve transparente"), (1, "Máximo", "Lo más claro que esto se vuelve transparente"), (2, "Suavizado", "Borde suave")] {
            ui.label(RichText::new(name).color(nebula::muted())).on_hover_text(tip);
            if let Some(v) = fx_slider(ui, (target, name), lk[i], 0.0..=100.0, " %") {
                let mut n = lk;
                n[i] = v.round();
                // el mínimo nunca pasa del máximo
                if i == 0 { n[1] = n[1].max(n[0]) } else if i == 1 { n[0] = n[0].min(n[1]) }
                cmds.push(format!("luma {target} {} {} {}", n[0], n[1], n[2]));
            }
            ui.end_row();
        }
    });
    ui.add_space(6.0);
    // nitidez, desenfoque y pixelado: un número cada uno (0 = sin)
    for (title, name, cmd, value, range, suffix) in [
        ("Nitidez", "nitidez", "nitidez", pct(fx.sharpen), 0.0..=100.0, " %"),
        ("Desenfoque", "desenfoque", "desenfoque", fx.blur, 0.0..=msa_core::MAX_BLUR, " px"),
        ("Pixelado", "pixelado", "pixelado", fx.pixelate as f32, 0.0..=64.0, " px"),
    ] {
        if filter_header(ui, title, fx, name, value > 0.0, target, cmds) {
            cmds.push(format!("{cmd} {target} 0"));
        }
        if let Some(v) = fx_slider(ui, (target, name), value, range, suffix) {
            cmds.push(format!("{cmd} {target} {}", v.round()));
        }
        ui.add_space(6.0);
    }
    if filter_header(ui, "Desplazamiento", fx, "desplazar", fx.scroll != [0.0; 2], target, cmds) {
        cmds.push(format!("desplazar {target} 0 0"));
    }
    ui.horizontal(|ui| {
        let mut v = fx.scroll;
        let mut send = false;
        for (i, name) in [(0, "X"), (1, "Y")] {
            muted(ui, name);
            let r = ui.add(egui::DragValue::new(&mut v[i]).range(-5000.0..=5000.0).suffix(" px/s"));
            send |= r.drag_stopped() || r.lost_focus() || (r.changed() && !r.dragged() && !r.has_focus());
        }
        if send && v != fx.scroll {
            cmds.push(format!("desplazar {target} {} {}", v[0], v[1]));
        }
    });
    ui.label(RichText::new("La imagen se mueve sin parar y se repite (fondos, marquesinas).").small().color(nebula::muted()));
    ui.add_space(6.0);
    if filter_header(ui, "LUT", fx, "lut", fx.lut.is_some(), target, cmds) {
        cmds.push(format!("lut {target} no"));
    }
    ui.horizontal(|ui| {
        let amount = fx.lut.as_ref().map_or(100.0, |l| pct(l.amount));
        let shown = fx.lut.as_ref().map_or("Ninguna".into(), |l| std::path::Path::new(&l.path).file_name().map_or(l.path.clone(), |f| f.to_string_lossy().into_owned()));
        if ui.button("Elegir .cube…").on_hover_text(shown.as_str()).clicked()
            && let Some(p) = pick_file("LUT\0*.cube\0Todos los archivos\0*.*\0\0")
        {
            cmds.push(format!("lut {target} {amount} {p}"));
        }
        muted(ui, &shown);
        if let Some(l) = &fx.lut
            && let Some(v) = fx_slider(ui, (target, "lut"), amount, 0.0..=100.0, " %")
        {
            cmds.push(format!("lut {target} {} {}", v.round(), l.path));
        }
    });
    ui.add_space(6.0);
    if filter_header(ui, "Máscara de imagen", fx, "mascara", fx.mask.is_some(), target, cmds) {
        cmds.push(format!("mascara {target} no"));
    }
    ui.horizontal(|ui| {
        let luma = fx.mask.as_ref().is_some_and(|m| m.luma);
        let how = if luma { "luminancia" } else { "alfa" };
        let shown = fx.mask.as_ref().map_or("Ninguna".into(), |m| std::path::Path::new(&m.path).file_name().map_or(m.path.clone(), |f| f.to_string_lossy().into_owned()));
        if ui.button("Elegir imagen…").on_hover_text(shown.as_str()).clicked()
            && let Some(p) = pick_file("Imágenes\0*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.webp\0Todos los archivos\0*.*\0\0")
        {
            cmds.push(format!("mascara {target} {how} {p}"));
        }
        muted(ui, &shown);
        if let Some(m) = &fx.mask {
            egui::ComboBox::from_id_salt("mascara-modo").selected_text(if luma { "Por luminancia" } else { "Por transparencia" }).show_ui(ui, |ui| {
                for (on, name, word) in [(false, "Por transparencia", "alfa"), (true, "Por luminancia", "luminancia")] {
                    if ui.selectable_label(on == luma, name).clicked() && on != luma {
                        cmds.push(format!("mascara {target} {word} {}", m.path));
                    }
                }
            });
        }
    });
    ui.label(RichText::new("Se estira a la capa: lo transparente (o lo negro) de la imagen recorta la fuente.").small().color(nebula::muted()));
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        heading(ui, "Fusión");
        let names = ["Normal", "Sumar", "Multiplicar", "Trama", "Restar", "Aclarar", "Oscurecer"];
        let now = msa_core::BlendMode::ALL.iter().position(|m| *m == fx.blend).unwrap_or(0);
        egui::ComboBox::from_id_salt("fusion").selected_text(names[now]).show_ui(ui, |ui| {
            for (i, m) in msa_core::BlendMode::ALL.into_iter().enumerate() {
                if ui.selectable_label(i == now, names[i]).clicked() && i != now {
                    cmds.push(format!("fusion {target} {}", m.name()));
                }
            }
        });
    });
}

pub(super) const MENU_PROPS: u8 = 1;
pub(super) const MENU_COPY: u8 = 2;

/// Similitud, suavizado y quitar reflejo de partida (los de OBS).
pub(super) const KEY_DEFAULT: [f32; 3] = [0.40, 0.08, 0.10];

/// Bordes que mueve un tirador.
pub(super) const L: u8 = 1;
pub(super) const T: u8 = 2;
pub(super) const R: u8 = 4;
pub(super) const B: u8 = 8;
/// Los 8 tiradores: esquinas (arriba-izq., arriba-der., abajo-der., abajo-izq.) y lados (arriba, der., abajo, izq.).
pub(super) const HANDLES: [u8; 8] = [L | T, R | T, R | B, L | B, T, R, B, L];

/// Dónde se ve un tirador de la capa girada `deg` grados alrededor de su centro.
pub(super) fn handle_pos(r: egui::Rect, sides: u8, deg: f32) -> egui::Pos2 {
    let x = if sides & L != 0 { r.left() } else if sides & R != 0 { r.right() } else { r.center().x };
    let y = if sides & T != 0 { r.top() } else if sides & B != 0 { r.bottom() } else { r.center().y };
    r.center() + egui::emath::Rot2::from_angle(deg.to_radians()) * (egui::pos2(x, y) - r.center())
}

pub(super) fn resize_cursor(sides: u8) -> egui::CursorIcon {
    match sides {
        s if s == L | T || s == R | B => egui::CursorIcon::ResizeNwSe,
        s if s == R | T || s == L | B => egui::CursorIcon::ResizeNeSw,
        L | R => egui::CursorIcon::ResizeHorizontal,
        _ => egui::CursorIcon::ResizeVertical,
    }
}

/// Como `dragged`, con la capa girada `deg` grados: el arrastre se mide en los ejes de la capa y el lado
/// opuesto queda quieto en pantalla.
pub(super) fn dragged_rot(start: [i32; 4], sides: Option<u8>, d: egui::Vec2, keep_aspect: bool, deg: f32) -> [i32; 4] {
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

/// El rectángulo tras arrastrar: mover, o estirar desde una esquina dejando fija la opuesta
/// (con Shift se mantiene la proporción).
pub(super) fn dragged(start: [i32; 4], sides: Option<u8>, d: egui::Vec2, keep_aspect: bool) -> [i32; 4] {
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

/// Recorte arrastrando: los bordes que entran en `new` respecto a `start` recortan la fuente lo mismo (en sus
/// píxeles, con `scale`); al salir se deshace el recorte, hasta quitarlo del todo. Devuelve el recuadro y el recorte.
pub(super) fn alt_crop(start: [i32; 4], new: [i32; 4], crop: [u32; 4], scale: [f32; 2]) -> ([i32; 4], [u32; 4]) {
    // lo que entra cada borde, en px del lienzo: izq., arriba, der., abajo
    let inward = [new[0] - start[0], new[1] - start[1], start[0] + start[2] - new[0] - new[2], start[1] + start[3] - new[1] - new[3]];
    let (mut d, mut c) = ([0i32; 4], crop);
    for i in 0..4 {
        let k = scale[i % 2].max(1e-3);
        // no más fuera que el recorte que hay (sin recorte no se puede ampliar la imagen)
        d[i] = inward[i].max(-((crop[i] as f32 / k).floor() as i32));
        c[i] = (crop[i] as f32 + d[i] as f32 * k).round().max(0.0) as u32;
    }
    ([start[0] + d[0], start[1] + d[1], start[2] - d[0] - d[2], start[3] - d[1] - d[3]], c)
}

/// Guías magnéticas: pega los bordes y el centro (al mover) o el borde que se estira (desde una esquina) a la
/// línea más cercana de `xs`/`ys` si está a `thr` px o menos. Devuelve también las líneas usadas, para dibujarlas.
pub(super) fn snap(r: [i32; 4], sides: Option<u8>, xs: &[f32], ys: &[f32], thr: f32) -> ([i32; 4], Option<f32>, Option<f32>) {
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
pub(super) fn rotated(r: egui::Rect, deg: f32) -> [egui::Pos2; 4] {
    let (c, rot) = (r.center(), egui::emath::Rot2::from_angle(deg.to_radians()));
    [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()].map(|p| c + rot * (p - c))
}

impl Edit {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn canvas_ui(&mut self, ui: &egui::Ui, resp: &egui::Response, area: egui::Rect, lane: usize, (scene, canvas): (&str, &str), size: (u32, u32), boxes: &[LayerBox], cmds: &mut Vec<String>) {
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
                    Mode::Crop(c) => (alt_crop(d.start, dragged(d.start, Some(c), d.acc, false), boxes[li].crop, boxes[li].scale).0, d.rot, None, None),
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
                    let alt = ui.input(|i| i.modifiers.alt);
                    let mode = match mode {
                        Mode::Resize(h) if alt && rot == 0.0 && boxes[li].scale[0] > 0.0 => Mode::Crop(h),
                        m => m,
                    };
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
            } else if let Mode::Crop(h) = d.mode
                && r != d.start
            {
                let c = alt_crop(d.start, dragged(d.start, Some(h), d.acc, false), boxes[d.layer].crop, boxes[d.layer].scale).1;
                cmds.push(format!("recorte {scene} {canvas} {} {} {} {} {}", d.layer, c[0], c[1], c[2], c[3]));
                cmds.push(format!("capa {scene} {canvas} {} {} {} {} {}", d.layer, r[0], r[1], r[2], r[3]));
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
                Some(Mode::Resize(h) | Mode::Crop(h)) => Some(resize_cursor(h)),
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
            Some((li, b)) => match layer_menu(ui, (scene, canvas), size, (li, boxes.len()), b, self.clip.clone().as_ref(), cmds) {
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
    pub(super) fn scene_menu(&mut self, ui: &mut egui::Ui, sc: &str, i: usize, s: &Shared, name: &str, cmds: &mut Vec<String>) {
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
        if ui.add_enabled(!name.is_empty(), egui::Button::new("Guardar como plantilla")).on_hover_text("Con ese nombre; luego «+» › Nueva desde plantilla").clicked() {
            cmds.push(format!("escena-plantilla {sc} {name}"));
            self.name.clear();
            ui.close();
        }
        ui.separator();
        // Mover a carpeta… (ESC-05): una que ya existe o una nueva escrita aquí
        let current = s.scene_folders.get(i).cloned().flatten();
        ui.menu_button("Mover a carpeta…", |ui| {
            let mut folders: Vec<&String> = s.scene_folders.iter().flatten().collect();
            folders.sort();
            folders.dedup();
            for f in folders.into_iter().filter(|f| current.as_ref() != Some(*f)) {
                if ui.button(f).clicked() {
                    cmds.push(format!("escena-carpeta {sc} {f}"));
                    ui.close();
                }
            }
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.folder_name).hint_text("carpeta nueva").desired_width(130.0));
                let f = self.folder_name.trim().to_string();
                if ui.add_enabled(!f.is_empty(), egui::Button::new("Mover")).clicked() {
                    cmds.push(format!("escena-carpeta {sc} {f}"));
                    self.folder_name.clear();
                    ui.close();
                }
            });
            if current.is_some() && ui.button("Sacar de la carpeta").clicked() {
                cmds.push(format!("escena-carpeta {sc}"));
                ui.close();
            }
        });
        ui.separator();
        if ui.add_enabled(i > 0, egui::Button::new("Subir")).clicked() {
            cmds.push(format!("escena-mover {sc} arriba"));
        }
        if ui.add_enabled(i + 1 < s.scenes.len(), egui::Button::new("Bajar")).clicked() {
            cmds.push(format!("escena-mover {sc} abajo"));
        }
        ui.separator();
        // ESC-07: transición propia al entrar en esta escena (sin archivo, el stinger o el luma usan el de la general)
        ui.menu_button("Transición de entrada…", |ui| {
            let own = s.scene_transitions.iter().find(|(id, _)| id == sc).and_then(|(_, t)| t.as_ref());
            if ui.selectable_label(own.is_none(), format!("General ({})", s.transition.label())).clicked() && own.is_some() {
                cmds.push(format!("escena-transicion {sc} general"));
            }
            for k in msa_core::TransitionKind::ALL {
                let ms = match (own, k) {
                    (_, msa_core::TransitionKind::Stinger) => 0,
                    (Some(t), _) if t.ms > 0 => t.ms,
                    _ => s.transition.ms.max(300),
                };
                if ui.selectable_label(own.is_some_and(|t| t.kind == k), capitalize(k.name())).clicked() {
                    cmds.push(format!("escena-transicion {sc} {} {ms}", k.name()));
                }
            }
            if let Some(t) = own.filter(|t| !matches!(t.kind, msa_core::TransitionKind::Cut | msa_core::TransitionKind::Stinger)) {
                ui.separator();
                for ms in [150, 300, 500, 800, 1000] {
                    if ui.selectable_label(t.ms == ms, format!("{ms} ms")).clicked() {
                        cmds.push(format!("escena-transicion {sc} {} {ms}", t.kind.name()));
                    }
                }
            }
        });
        ui.separator();
        if ui.add_enabled(s.scenes.len() > 1, egui::Button::new(RichText::new("Borrar escena").color(nebula::PINK))).on_hover_text("Deshacer la recupera").clicked() {
            cmds.push(format!("escena-borrar {sc}"));
            ui.close();
        }
    }

    /// Archivo, punto de corte y suavizado de la transición general, y la transición de cada lienzo (TRA-10).
    pub(super) fn transition_params(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
        use msa_core::TransitionKind as K;
        let tr = &s.transition;
        if tr.kind.uses_file() {
            ui.horizontal(|ui| {
                let name = std::path::Path::new(&tr.file).file_name().map_or("sin archivo".into(), |f| f.to_string_lossy().to_string());
                ui.label(RichText::new(name).small().color(if tr.file.is_empty() { nebula::PINK } else { nebula::muted() })).on_hover_text(&tr.file);
                let filter = if tr.kind == K::Stinger {
                    "Vídeo\0*.mp4;*.mov;*.mkv;*.webm;*.avi;*.wmv\0Todos los archivos\0*.*\0\0"
                } else {
                    "Imágenes en escala de grises\0*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.webp\0Todos los archivos\0*.*\0\0"
                };
                if ui.button(if tr.kind == K::Stinger { "Elegir vídeo…" } else { "Elegir imagen…" }).clicked()
                    && let Some(p) = pick_file(filter)
                {
                    cmds.push(format!("transicion-archivo {p}"));
                }
            });
            if self.trans_extra.is_none_or(|t| t.2.elapsed() > Duration::from_millis(600)) {
                self.trans_extra = Some((tr.cut_ms, (tr.softness * 100.0).round() as u32, Instant::now() - Duration::from_secs(1)));
            }
            let x = self.trans_extra.as_mut().unwrap();
            let r = if tr.kind == K::Stinger {
                ui.add(Slider::new(&mut x.0, 0..=5000).step_by(10.0).suffix(" ms").text("punto de corte"))
                    .on_hover_text("Momento del vídeo en que se cambia de escena por debajo (cuando lo tapa todo)")
            } else {
                ui.add(Slider::new(&mut x.1, 0..=100).suffix(" %").text("suavizado")).on_hover_text("Borde del barrido: 0 = duro")
            };
            if r.changed() || r.dragged() {
                x.2 = Instant::now();
            }
            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                cmds.push(if tr.kind == K::Stinger { format!("transicion-punto {}", x.0) } else { format!("transicion-suavizado {}", x.1) });
            }
            if tr.kind == K::Stinger {
                ui.label(RichText::new("Dura lo que el vídeo. MP4/MOV de Windows no traen transparencia: el vídeo tapa la escena entera.").small().color(nebula::muted()));
            }
        }
        // el primer lienzo usa siempre la general; los demás pueden tener otra (p. ej. un corte en el vertical)
        for (id, own) in s.canvas_transitions.iter().skip(1) {
            ui.horizontal(|ui| {
                ui.label(format!("Lienzo {id}:"));
                let shown = own.as_ref().map_or("Igual que la general".into(), |t| t.label());
                egui::ComboBox::from_id_salt(("transicion-lienzo", id)).selected_text(shown).width(170.0).show_ui(ui, |ui| {
                    if ui.selectable_label(own.is_none(), "Igual que la general").clicked() && own.is_some() {
                        cmds.push(format!("transicion-lienzo {id} general"));
                    }
                    for k in K::ALL {
                        let ms = if k == K::Stinger { 0 } else { tr.ms.max(300) };
                        if ui.selectable_label(own.as_ref().is_some_and(|t| t.kind == k), capitalize(k.name())).clicked() {
                            cmds.push(format!("transicion-lienzo {id} {} {ms}", k.name()));
                        }
                    }
                });
            });
        }
    }

    /// Clave de emisión (SEG-01, SEG-02): se escribe oculta, se cifra con DPAPI aquí mismo y al motor solo le llega
    /// `destino-clave <id>`; nunca pasa por el log ni por blackorbit.json.
    pub(super) fn key_ui(&mut self, ui: &mut egui::Ui, cmds: &mut Vec<String>) {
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
    pub(super) fn source_ui(&mut self, ui: &mut egui::Ui, s: &Shared, b: &LayerBox, at: (usize, usize), (scene, canvas): (&str, &str), cmds: &mut Vec<String>) {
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
            Visual::Media { path, more, shuffle, .. } => {
                const FILTER: &str = "Vídeo y audio\0*.mp4;*.mov;*.mkv;*.webm;*.avi;*.wmv;*.mp3;*.wav;*.m4a;*.aac;*.flac;*.wma\0Todos los archivos\0*.*\0\0";
                if more.is_empty() {
                    heading(ui, "Archivo");
                    file_row(ui, path, FILTER, "video", cmds);
                } else {
                    // FUE-13: la lista entera; quitar uno o añadir más rehace la lista (con deshacer)
                    heading(ui, "Lista de reproducción");
                    let all: Vec<&String> = std::iter::once(path).chain(more).collect();
                    let mut remove = None;
                    for (i, p) in all.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let name = std::path::Path::new(p.as_str()).file_name().map_or(p.to_string(), |f| f.to_string_lossy().into_owned());
                            ui.label(RichText::new(format!("{}. {name}", i + 1)).color(nebula::text())).on_hover_text(p.as_str());
                            if ui.small_button("Quitar").clicked() {
                                remove = Some(i);
                            }
                        });
                    }
                    if let Some(i) = remove {
                        let rest: Vec<&str> = all.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, p)| p.as_str()).collect();
                        cmds.push(format!("capa-cambiar {target} video {}", rest.join("|")));
                    }
                }
                ui.horizontal(|ui| {
                    if ui.button("Añadir a la lista…").clicked()
                        && let Some(p) = pick_file(FILTER)
                    {
                        let all: Vec<&str> = std::iter::once(path).chain(more).map(String::as_str).chain([p.as_str()]).collect();
                        cmds.push(format!("capa-cambiar {target} video {}", all.join("|")));
                    }
                    let mut sh = *shuffle;
                    if !more.is_empty() && ui.checkbox(&mut sh, "Aleatorio").changed() {
                        cmds.push(format!("capa-aleatorio {target} {}", if sh { "si" } else { "no" }));
                    }
                });
            }
            Visual::Text { text, file, .. } => {
                heading(ui, "Texto");
                let mut from_file = file.is_some();
                if ui.checkbox(&mut from_file, "Leer de un archivo").on_hover_text("Un .txt que escribe otro programa (la canción que suena…): se vuelve a leer en cuanto cambia").changed() {
                    if from_file {
                        if let Some(p) = pick_file("Texto\0*.txt\0Todos los archivos\0*.*\0\0") {
                            cmds.push(format!("capa-cambiar {target} texto-archivo {p}"));
                        }
                    } else {
                        cmds.push(format!("capa-cambiar {target} texto {}", if text.trim().is_empty() { "Texto" } else { text.trim() }));
                    }
                }
                match file {
                    Some(p) => file_row(ui, p, "Texto\0*.txt\0Todos los archivos\0*.*\0\0", "texto-archivo", cmds),
                    None => {
                        let r = ui.add(egui::TextEdit::singleline(&mut f.value).desired_width(f32::INFINITY));
                        if r.lost_focus() && !f.value.trim().is_empty() && f.value.trim() != text {
                            cmds.push(format!("capa-cambiar {target} texto {}", f.value.trim()));
                        }
                    }
                }
                ui.label(RichText::new("Variables: {hora} {fecha} {tiempo_directo} {tiempo_grabacion} {cuenta_atras:21:30} {contador:nombre} {fps} {escena}. Un contador se cambia con el comando «contador nombre +1» (asígnalo a un atajo).").small().color(nebula::muted()));
            }
            Visual::Slideshow { paths, seconds, shuffle, fade } => {
                heading(ui, "Presentación");
                let mut list = paths.clone();
                slide_list_ui(ui, &mut list);
                let mut secs = *seconds;
                ui.horizontal(|ui| {
                    ui.label("Cada imagen");
                    ui.add(egui::DragValue::new(&mut secs).range(1..=3600).suffix(" s"));
                });
                if (list != *paths || secs != *seconds) && !list.is_empty() {
                    cmds.push(format!("capa-cambiar {target} pase {secs} {}", list.join("|")));
                }
                ui.horizontal(|ui| {
                    let (mut sh, mut fa) = (*shuffle, *fade);
                    if ui.checkbox(&mut sh, "Orden aleatorio").changed() {
                        cmds.push(format!("capa-aleatorio {target} {}", if sh { "si" } else { "no" }));
                    }
                    if ui.checkbox(&mut fa, "Fundido").changed() {
                        cmds.push(format!("capa-fundido {target} {}", if fa { "si" } else { "no" }));
                    }
                });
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

    pub(super) fn props_ui(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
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
                    if matches!(&b.source, msa_core::Visual::Media { more, .. } if !more.is_empty()) {
                        if ui.button("Anterior").clicked() {
                            cmds.push(format!("video {target} anterior"));
                        }
                        if ui.button("Siguiente").clicked() {
                            cmds.push(format!("video {target} siguiente"));
                        }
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
            let multi = matches!(&b.source, msa_core::Visual::Media { more, .. } if !more.is_empty());
            if ui.checkbox(&mut rep, if multi { "Repetir la lista al acabar" } else { "Repetir al acabar" }).changed() {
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
        ui.horizontal(|ui| {
            ui.label(RichText::new("Ajuste").color(nebula::muted())).on_hover_text("Cómo ocupa la fuente su recuadro");
            let now = if b.fill { 2 } else if b.stretch { 1 } else { 0 };
            let names = ["Encajar", "Estirar", "Rellenar recortando"];
            egui::ComboBox::from_id_salt("ajuste").selected_text(names[now]).show_ui(ui, |ui| {
                for (i, (name, word)) in names.iter().zip(["encajar", "estirar", "rellenar"]).enumerate() {
                    if ui.selectable_label(i == now, *name).clicked() && i != now {
                        cmds.push(format!("ajuste {scene} {canvas} {li} {word}"));
                    }
                }
            });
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
        let target = format!("{scene} {canvas} {li}");
        if filter_header(ui, "Color", &b.fx, "color", b.color.is_some(), &target, cmds) {
            cmds.push(format!("color-capa {target} no"));
            p.7 = [0.0, 100.0, 100.0, 100.0];
        }
        egui::Grid::new("color").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            for (name, i, range) in [("Brillo", 0, -100.0..=100.0), ("Contraste", 1, 0.0..=200.0), ("Saturación", 2, 0.0..=200.0), ("Gamma", 3, 10.0..=300.0)] {
                ui.label(RichText::new(name).color(nebula::muted()));
                let r = ui.add(egui::Slider::new(&mut p.7[i], range).fixed_decimals(0));
                send_color |= done(&r, &mut p.5);
                ui.end_row();
            }
        });
        ui.add_space(6.0);
        if filter_header(ui, "Pantalla verde", &b.fx, "croma", b.key.is_some(), &target, cmds) {
            cmds.push(format!("croma {target} no"));
        }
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
        if filter_header(ui, "Bordes y marco", &b.fx, "marco", b.frame.is_some(), &target, cmds) {
            cmds.push(format!("marco {target} no"));
            p.9 = [0.0; 2];
        }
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
        fx_ui(ui, b, &target, cmds);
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
        if let msa_core::Visual::Webcam { device, .. } = &b.source {
            ui.add_space(6.0);
            heading(ui, "Cámara");
            let target = format!("{scene} {canvas} {li}");
            match s.cameras.iter().find(|(d, _)| d == device).map(|(_, c)| c) {
                None => {
                    ui.label(RichText::new("Abriendo la cámara…").color(nebula::muted()));
                    // si no abre (otra app la tiene, o ya no está), se puede elegir otra
                    let list = self.camera_list();
                    egui::ComboBox::from_id_salt("cam-dev-otra").selected_text(device.as_deref().unwrap_or("La primera")).width(190.0).show_ui(ui, |ui| {
                        for c in &list {
                            if ui.selectable_label(device.as_ref() == Some(c), c).clicked() && device.as_ref() != Some(c) {
                                cmds.push(format!("capa-cambiar {target} webcam {c}"));
                            }
                        }
                    });
                }
                Some((name, (w, h), fps, modes, cameras)) => {
                    let mode_cmd = |m: Option<(u32, u32, u32)>| m.map_or("auto".to_string(), |(w, h, f)| format!("{w}x{h}@{f}"));
                    let current = (*w, *h, fps.round() as u32);
                    egui::Grid::new("camara").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                        ui.label(RichText::new("Dispositivo").color(nebula::muted()));
                        egui::ComboBox::from_id_salt("cam-dev").selected_text(name.as_str()).width(190.0).show_ui(ui, |ui| {
                            for c in cameras {
                                // otra cámara solo para esta capa: con su modo automático (los modos son de cada una)
                                if ui.selectable_label(c == name, c).clicked() && c != name {
                                    cmds.push(format!("capa-cambiar {target} webcam {c}"));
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
                    ui.label(RichText::new("Cada dispositivo se abre una vez: la resolución vale para todas las capas de esta cámara.").small().color(nebula::muted()));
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
        ui.label(RichText::new("Arrastra para mover; esquinas para escalar (Shift: proporción; Alt: recortar); círculo para girar (Shift: de 15 en 15°); flechas: 1 px (Shift: 10); Ctrl: sin guías.").small().weak());
    }
}

/// Márgenes (arriba, abajo, izquierda, derecha) que tapan las apps verticales, en fracción del lienzo: los mayores de
/// TikTok, Reels y Shorts sobre 1080×1920 (cabecera ~160 px, descripción y botones ~480 px abajo, iconos ~150 px a la derecha).
pub(super) const SAFE_MARGINS: [f32; 4] = [160.0 / 1920.0, 480.0 / 1920.0, 60.0 / 1080.0, 150.0 / 1080.0];

/// Oscurece lo que taparía la interfaz de las apps verticales; en un lienzo horizontal no hace nada.
pub(super) fn safe_area_overlay(p: &egui::Painter, area: egui::Rect, (w, h): (u32, u32)) {
    if h <= w {
        return;
    }
    let [t, b, l, r] = SAFE_MARGINS;
    let inner = egui::Rect::from_min_max(
        egui::pos2(area.left() + area.width() * l, area.top() + area.height() * t),
        egui::pos2(area.right() - area.width() * r, area.bottom() - area.height() * b),
    );
    let shade = Color32::from_black_alpha(110);
    p.rect_filled(egui::Rect::from_min_max(area.min, egui::pos2(area.right(), inner.top())), 0.0, shade);
    p.rect_filled(egui::Rect::from_min_max(egui::pos2(area.left(), inner.bottom()), area.max), 0.0, shade);
    p.rect_filled(egui::Rect::from_min_max(egui::pos2(area.left(), inner.top()), egui::pos2(inner.left(), inner.bottom())), 0.0, shade);
    p.rect_filled(egui::Rect::from_min_max(egui::pos2(inner.right(), inner.top()), egui::pos2(area.right(), inner.bottom())), 0.0, shade);
    p.rect_stroke(inner, 0.0, egui::Stroke::new(1.0, nebula::cyan().gamma_multiply(0.8)), egui::StrokeKind::Inside);
    p.text(inner.left_top() + egui::vec2(4.0, 2.0), egui::Align2::LEFT_TOP, "zona segura", egui::FontId::proportional(11.0), nebula::cyan());
}

/// El cuadro de Windows para elegir un archivo (`filter`: pares nombre\0patrones\0, acabado en \0\0). Bloquea la ventana mientras está abierto, como en cualquier programa;
/// el motor sigue emitiendo en su hilo.
/// Las carpetas e imágenes de una presentación: quitar una, añadir una imagen o la carpeta de una imagen.
pub(super) fn slide_list_ui(ui: &mut egui::Ui, paths: &mut Vec<String>) {
    const FILTER: &str = "Imágenes\0*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.webp;*.tif;*.tiff\0Todos los archivos\0*.*\0\0";
    let mut remove = None;
    for (i, p) in paths.iter().enumerate() {
        ui.horizontal(|ui| {
            let folder = std::path::Path::new(p).is_dir();
            let name = std::path::Path::new(p).file_name().map_or(p.clone(), |f| f.to_string_lossy().into_owned());
            ui.label(RichText::new(if folder { format!("Carpeta {name}") } else { name }).color(nebula::text())).on_hover_text(p);
            if ui.small_button("Quitar").clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        paths.remove(i);
    }
    ui.horizontal(|ui| {
        if ui.button("Añadir imagen…").clicked()
            && let Some(p) = pick_file(FILTER)
        {
            paths.push(p);
        }
        if ui.button("Añadir su carpeta…").on_hover_text("Elige una imagen de la carpeta: entra la carpeta entera (y las imágenes que pongas después)").clicked()
            && let Some(dir) = pick_file(FILTER).and_then(|p| Some(std::path::Path::new(&p).parent()?.to_string_lossy().into_owned()))
            && !paths.contains(&dir)
        {
            paths.push(dir);
        }
    });
}

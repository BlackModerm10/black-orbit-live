//! Los paneles de la ventana principal: vista previa, escenas, fuentes, mezclador, destinos y controles.

use super::*;

impl Viewer<'_> {
    /// Las vistas previas de los lienzos, una al lado de la otra, al mayor tamaño que quepa (o a tamaño real).
    pub(super) fn preview(&mut self, ui: &mut egui::Ui) {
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
                        if self.edit.safe_areas
                            && let Some((size, _)) = s.canvases.get(i)
                        {
                            safe_area_overlay(ui.painter(), area, *size);
                        }
                        if !dragging && s.canvases.get(i).is_some_and(|c| c.1.is_empty()) {
                            ui.painter().text(area.center() - egui::vec2(0.0, 10.0), egui::Align2::CENTER_CENTER, "Escena vacía", egui::FontId::proportional(18.0), nebula::text().gamma_multiply(0.8));
                            // en el lienzo vertical (estrecho) el texto parte en varias líneas
                            let mut job = egui::text::LayoutJob::simple("Añade fuentes abajo o arrastra aquí imágenes y vídeos".into(), egui::FontId::proportional(13.0), nebula::muted(), area.width() - 24.0);
                            job.halign = egui::Align::Center;
                            let g = ui.painter().layout_job(job);
                            let below = area.center().y + 4.0 + g.size().y + 12.0;
                            ui.painter().galley(area.center() + egui::vec2(0.0, 4.0), g, nebula::muted());
                            // el atajo a la vista: el mismo menú que el «+» de Fuentes, para este lienzo
                            let btn = egui::Rect::from_center_size(egui::pos2(area.center().x, below + 14.0), egui::vec2(150.0, 28.0));
                            if area.contains_rect(btn) {
                                let add = ui.put(btn, primary("+ Añadir fuente", nebula::accent()));
                                egui::Popup::menu(&add).show(|ui| {
                                    if let Some(k) = source_menu(ui) {
                                        self.edit.add_kind = Some(k);
                                        self.edit.add_to = i;
                                        ui.close();
                                    }
                                });
                            }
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
    pub(super) fn scenes(&mut self, ui: &mut egui::Ui) {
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
                if !s.templates.is_empty() {
                    ui.separator();
                    ui.label(RichText::new("Nueva desde plantilla (con ese nombre o el suyo)").small().color(nebula::muted()));
                    for t in &s.templates {
                        if ui.button(t).clicked() {
                            let base = if name.is_empty() { t.clone() } else { name.clone() };
                            let id = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base}-{n}") }).find(|n| !s.scenes.contains(n)).unwrap();
                            cmds.push(format!("escena-desde-plantilla {t} {id}"));
                            e.name.clear();
                            ui.close();
                        }
                    }
                }
            });
        });
        egui::ScrollArea::vertical().id_salt("escenas").auto_shrink([false; 2]).show(ui, |ui| {
            let typed = e.name.trim().replace(char::is_whitespace, "-");
            // sueltas arriba y luego cada carpeta plegable, en el orden de la primera escena de cada una (ESC-05)
            let mut groups: Vec<(Option<&String>, Vec<usize>)> = Vec::new();
            for i in 0..s.scenes.len() {
                let f = s.scene_folders.get(i).and_then(Option::as_ref);
                match groups.iter_mut().find(|g| g.0 == f) {
                    Some(g) => g.1.push(i),
                    None => groups.push((f, vec![i])),
                }
            }
            groups.sort_by_key(|g| g.0.is_some());
            let mut scene_row = |ui: &mut egui::Ui, i: usize| {
                let sc = &s.scenes[i];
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
            };
            for (folder, idx) in groups {
                match folder {
                    None => idx.into_iter().for_each(|i| scene_row(ui, i)),
                    Some(f) => {
                        egui::CollapsingHeader::new(RichText::new(f).color(nebula::muted())).id_salt(("carpeta", f)).default_open(true).show(ui, |ui| idx.into_iter().for_each(|i| scene_row(ui, i)));
                    }
                }
            }
        });
    }

    /// Fuentes de la escena activa en un lienzo: doble clic abre sus propiedades, «+» añade, arrastrar ordena.
    pub(super) fn sources(&mut self, ui: &mut egui::Ui) {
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
                if let Some(k) = source_menu(ui) {
                    e.add_kind = Some(k);
                    e.add_to = lane;
                    ui.close();
                }
                // atajos del chat en pantalla (CHA-15): una capa web con la página del servidor local ya puesta
                if s.chat_port != 0 {
                    ui.separator();
                    for (label, page) in [("Chat en pantalla", "chat"), ("Mensaje destacado", "destacado")] {
                        if ui.button(label).clicked() {
                            e.web_url = format!("http://127.0.0.1:{}/{page}", s.chat_port);
                            e.add_kind = Some(SrcKind::Web);
                            e.add_to = lane;
                            ui.close();
                        }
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
                resp.context_menu(|ui| match layer_menu(ui, (scene, canvas), *size, (li, boxes.len()), b, e.clip.clone().as_ref(), cmds) {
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
    pub(super) fn mixer(&mut self, ui: &mut egui::Ui) {
        let (s, cmds) = (self.s, &mut *self.cmds);
        let e = &mut *self.edit;
        let (mics, apps) = audio_devices();
        head(ui, "Mezclador de audio", |ui| {
            let plus = icon_button(ui, Icon::Plus, nebula::muted(), "Añadir audio: otro micrófono o el sonido de una app");
            egui::Popup::menu(&plus).show(|ui| {
                ui.set_min_width(240.0);
                ui.label(RichText::new("Micrófono").small().color(nebula::muted()));
                if mics.is_empty() {
                    ui.label(RichText::new("No hay micrófonos conectados").small().color(nebula::muted()));
                }
                for (id, name, default) in &mics {
                    // ya en el mezclador (elegido o, si es el predeterminado, el de «Predeterminado de Windows»)
                    let used = s.audio.iter().any(|a| a.mic && (a.device.as_deref() == Some(id.as_str()) || (*default && a.device.is_none())));
                    let text = if used { RichText::new(format!("{name} · ya está")).color(nebula::muted()) } else { RichText::new(name) };
                    if ui.button(text).on_hover_text(if used { "Ya lo tienes en el mezclador: así sale dos veces" } else { "Añadirlo como otra fuente" }).clicked() {
                        cmds.push(format!("audio-nueva {} micro {id}", free_audio_id(s, "mic")));
                        ui.close();
                    }
                }
                ui.separator();
                ui.label(RichText::new("Solo el sonido de una app").small().color(nebula::muted()));
                let taken = |exe: &str| s.audio.iter().any(|a| a.id == audio_id_of(exe));
                let playing: Vec<&String> = apps.iter().filter(|exe| !taken(exe)).collect();
                if playing.is_empty() {
                    ui.label(RichText::new("Ninguna app está sonando ahora: ábrela y ponla a sonar").small().color(nebula::muted()));
                }
                for exe in playing {
                    if ui.button(exe.trim_end_matches(".exe")).on_hover_text("Por ejemplo Discord o Spotify en su propio canal, con su volumen").clicked() {
                        cmds.push(format!("audio-nueva {} app {exe}", free_audio_id(s, &audio_id_of(exe))));
                        ui.close();
                    }
                }
            });
        });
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
            for (a, pk) in s.audio.iter().zip(peaks).filter(|(a, _)| !a.hidden) {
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
                        egui::Popup::menu(&gear).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| audio_menu(ui, s, a, &mut e.aux, cmds));
                        ui.label(RichText::new(db).small().monospace().color(nebula::muted()));
                        if let Some(v) = a.scene_volume {
                            tag(ui, &format!("{:.0} % en esta escena", v * 100.0), true);
                        }
                        if a.solo {
                            tag(ui, "Solo", true);
                        }
                    });
                });
                if a.mic {
                    mic_picker(ui, a, &mics, cmds);
                } else {
                    ui.label(RichText::new(&a.name).small().color(nebula::muted()));
                }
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
            let hidden = s.audio.iter().filter(|a| a.hidden).count();
            if hidden > 0 {
                ui.label(RichText::new(format!("{hidden} oculta{} · se muestran en Ajustes › Audio", if hidden == 1 { "" } else { "s" })).small().color(nebula::muted()));
                ui.add_space(6.0);
            }
            ui.label(RichText::new("Salida (máster)").small().color(nebula::muted()));
            hmeter(ui, s.master, master_peak);
        });
    }

    /// Destinos de emisión: el interruptor decide si «Iniciar transmisión» lo incluye (en directo, lo arranca o lo
    /// para). Doble clic o el engranaje abren su clave, delay y perfil.
    pub(super) fn destinations(&mut self, ui: &mut egui::Ui) {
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
        // MUL-20: grupos de destinos encendidos («Solo Twitch», «Todo»): un botón con su menú, para que la columna
        // no se ensanche (con el cuadro de nombre a la vista se salía y cortaba los botones de las filas)
        // con uno o ninguno no hay nada que agrupar (salvo grupos guardados de antes)
        let configured = s.dests.iter().filter(|d| d.3).count() + s.config_dests.iter().filter(|c| !s.dests.iter().any(|d| d.0 == c.0)).count();
        if configured >= 2 || !s.dest_groups.is_empty() {
        let groups = ui.add(egui::Button::new(RichText::new("Grupos…").small()).small()).on_hover_text("Cargar o guardar qué destinos van encendidos («Solo Twitch», «Todo»…)");
        egui::Popup::menu(&groups).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_min_width(240.0);
            if s.dest_groups.is_empty() {
                ui.label(RichText::new("Aún no hay grupos").small().color(nebula::muted()));
            }
            for (name, on) in &s.dest_groups {
                if ui.button(name).on_hover_text(format!("Enciende {} y apaga los demás (Deshacer lo revierte)", if on.is_empty() { "ninguno".to_string() } else { on.join(", ") })).clicked() {
                    cmds.push(format!("grupo-destinos cargar {name}"));
                    e.off_dests = s.dests.iter().filter(|d| d.3 && !on.contains(&d.0)).map(|d| d.0.clone()).collect();
                    // en directo se inician los que entran y se paran los que salen, como con el interruptor
                    if live {
                        for d in s.dests.iter().filter(|d| d.3) {
                            match (on.contains(&d.0), d.2) {
                                (true, false) if !s.keyless.contains(&d.0) => cmds.push(format!("iniciar {}", d.0)),
                                (false, true) => cmds.push(format!("parar {}", d.0)),
                                _ => {}
                            }
                        }
                    }
                    ui.close();
                }
            }
            ui.separator();
            ui.label(RichText::new("Guardar los encendidos ahora como…").small().color(nebula::muted()));
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut e.group_name).hint_text("nombre").desired_width(130.0));
                let name = e.group_name.trim().to_string();
                if ui.add_enabled(!name.is_empty(), egui::Button::new("Guardar").small()).clicked() {
                    cmds.push(format!("grupo-destinos guardar {name}"));
                    e.group_name.clear();
                }
                if s.dest_groups.iter().any(|g| g.0 == name) && ui.small_button("Borrar").clicked() {
                    cmds.push(format!("grupo-destinos borrar {name}"));
                    e.group_name.clear();
                }
            });
        });
        }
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
                            ("Quitado".to_string(), nebula::PINK)
                        } else if keyless && !*on {
                            ("Sin clave".to_string(), nebula::YELLOW)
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
                                cmds.push(format!("destino-incluir {id} no"));
                                if *on {
                                    cmds.push(format!("parar {id}"));
                                }
                            } else {
                                e.off_dests.remove(id);
                                cmds.push(format!("destino-incluir {id} si"));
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
            // recién añadidos: el motor los prepara al momento (con su codificador si hace falta otro); con
            // destinos de la línea de comandos, al reiniciar el motor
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
                        ui.label(RichText::new("Nuevo · preparándose (si no aparece, mira el log o «Aplicar ahora»)").small().color(nebula::accent_text()));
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
                let busy = s.dests.iter().any(|d| d.2);
                if ui.add_enabled(!busy, egui::Button::new("Aplicar ahora")).on_hover_text("Reinicia el motor en un segundo, sin cerrar la ventana").on_disabled_hover_text("Detén antes las emisiones y grabaciones").clicked() {
                    cmds.push("reiniciar-motor".into());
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
    pub(super) fn controls(&mut self, ui: &mut egui::Ui) {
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
                let ids: Vec<&str> = armed.iter().map(|d| d.0.as_str()).collect();
                let warnings = preflight(s, &e.off_dests, &ids);
                if warnings.is_empty() {
                    cmds.extend(armed.iter().map(|d| format!("iniciar {}", d.0)));
                } else {
                    e.preflight = Some(warnings);
                }
                mark_toggled(ui, "emision");
            }
            if let Some(warnings) = e.preflight.clone() {
                let m = egui::Modal::new(egui::Id::unique("comprobacion")).show(ui.ctx(), |ui| {
                    ui.set_max_width(420.0);
                    heading(ui, "Antes de emitir");
                    for w in &warnings {
                        ui.label(RichText::new(format!("• {w}")).color(nebula::YELLOW));
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add(primary("Emitir igualmente", nebula::accent())).clicked() {
                            cmds.extend(armed.iter().map(|d| format!("iniciar {}", d.0)));
                            e.preflight = None;
                        }
                        if ui.button("Cancelar").clicked() {
                            e.preflight = None;
                        }
                    });
                });
                if m.should_close() {
                    e.preflight = None;
                }
            }
            let hint = match armed.len() {
                0 => "Conecta un destino (a la izquierda) para emitir".to_string(),
                1 => "Emitirás a 1 destino".to_string(),
                n => format!("Emitirás a {n} destinos a la vez"),
            };
            ui.vertical_centered(|ui| ui.label(RichText::new(hint).small().color(nebula::muted())));
        } else {
            if ui.vertical_centered(|ui| ui.add_enabled(!just_toggled(ui, "emision"), primary("Detener transmisión", nebula::LIVE).min_size(egui::vec2(w, 36.0)))).inner.clicked() {
                // con delay pendiente se pregunta (DEL-12): enviar lo que falta o cortar ya
                if streams.iter().any(|d| d.2 && d.5 > 0) {
                    e.stop_ask = true;
                } else {
                    cmds.extend(streams.iter().filter(|d| d.2).map(|d| format!("parar {}", d.0)));
                }
                mark_toggled(ui, "emision");
            }
            if e.stop_ask {
                let longest = streams.iter().filter(|d| d.2).map(|d| d.5).max().unwrap_or(0);
                let m = egui::Modal::new(egui::Id::unique("parar-con-delay")).show(ui.ctx(), |ui| {
                    ui.set_max_width(420.0);
                    heading(ui, "Detener con delay");
                    ui.label(format!("Hay emisiones con delay: a los espectadores aún les faltan hasta {longest} s."));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add(primary("Enviar lo que falta", nebula::accent())).on_hover_text("Siguen emitiendo hasta acabar lo pendiente").clicked() {
                            cmds.extend(streams.iter().filter(|d| d.2).map(|d| format!("parar {} enviar", d.0)));
                            e.stop_ask = false;
                        }
                        if ui.button(RichText::new("Cortar ya").color(nebula::PINK)).on_hover_text("Lo pendiente no se emite").clicked() {
                            cmds.extend(streams.iter().filter(|d| d.2).map(|d| format!("parar {} cortar", d.0)));
                            e.stop_ask = false;
                        }
                        if ui.button("Cancelar").clicked() {
                            e.stop_ask = false;
                        }
                    });
                });
                if m.should_close() {
                    e.stop_ask = false;
                }
            }
            ui.vertical_centered(|ui| ui.label(RichText::new(format!("En directo en {live} de {}", streams.len())).small().color(nebula::PINK)));
        }
        ui.add_space(4.0);
        // grabar: todo lo que no es una emisión (grabaciones y replay)
        let recs: Vec<_> = s.dests.iter().filter(|d| !d.3).collect();
        if !recs.is_empty() {
            let recording = recs.iter().any(|d| d.2);
            let text = if recording { "Detener grabación" } else { "Iniciar grabación" };
            // grabando (no el replay): «Pausar» al lado (GRA-07); `rec_split` son las grabaciones sin el replay
            let r = if recording && recs.iter().any(|d| d.2 && s.rec_split.iter().any(|r| r.0 == d.0)) {
                ui.horizontal(|ui| {
                    let r = ui.add_enabled(!just_toggled(ui, "grabar"), egui::Button::new(text).min_size(egui::vec2(w - 104.0, 30.0)));
                    let (label, cmd) = if s.rec_paused { ("Reanudar", "reanudar") } else { ("Pausar", "pausar") };
                    if ui.add(egui::Button::new(label).min_size(egui::vec2(96.0, 30.0))).on_hover_text("En pausa no se escribe nada; al reanudar el archivo sigue sin hueco").clicked() {
                        cmds.push(cmd.into());
                    }
                    r
                })
                .inner
            } else {
                ui.vertical_centered(|ui| ui.add_enabled(!just_toggled(ui, "grabar"), egui::Button::new(text).min_size(egui::vec2(w, 30.0)))).inner
            };
            let tw = ui.painter().layout_no_wrap(text.to_string(), egui::TextStyle::Button.resolve(ui.style()), Color32::WHITE).size().x;
            let dot = r.rect.center() - egui::vec2(tw / 2.0 + 12.0, 0.0);
            if recording {
                ui.painter().rect_filled(egui::Rect::from_center_size(dot, egui::vec2(9.0, 9.0)), 1.5, if s.rec_paused { nebula::YELLOW } else { nebula::LIVE });
            } else {
                ui.painter().circle_stroke(dot, 5.0, egui::Stroke::new(1.5, nebula::text()));
            }
            if r.on_hover_text(recs.iter().map(|d| d.0.as_str()).collect::<Vec<_>>().join(", ")).clicked() {
                cmds.extend(recs.iter().filter(|d| d.2 == recording).map(|d| format!("{} {}", if recording { "parar" } else { "iniciar" }, d.0)));
                mark_toggled(ui, "grabar");
            }
            if s.rec_paused {
                ui.vertical_centered(|ui| ui.label(RichText::new("PAUSA").strong().color(nebula::YELLOW)));
            }
        }
        // GRA-15: paradas por falta de disco; se queda a la vista hasta que se vuelva a grabar
        if let Some(why) = &s.disk_stopped {
            ui.label(RichText::new(why).small().color(nebula::PINK));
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

/// Filas de la ventana de un destino (o de una grabación): bitrate adaptativo, prioridad, códec y qué hacer al
/// pararlo con delay pendiente. Van dentro de una rejilla de dos columnas.
pub(super) fn dest_options(ui: &mut egui::Ui, s: &Shared, o: &DestOpts, cmds: &mut Vec<String>) {
    let id = &o.id;
    ui.label(RichText::new("Bitrate adaptativo").color(nebula::muted()));
    let mut on = o.adaptive;
    if ui.checkbox(&mut on, "Bajar si la red no da abasto").on_hover_text("Si la cola de envío crece o descarta, baja el bitrate un 20 % por escalón (hasta el 40 %) y lo sube poco a poco cuando la red va bien").changed() {
        cmds.push(format!("destino-opcion {id} adaptativo {}", if on { "si" } else { "no" }));
    }
    ui.end_row();
    ui.label(RichText::new("Prioridad").color(nebula::muted()));
    egui::ComboBox::from_id_salt(("prioridad", id)).selected_text(o.priority.to_string()).width(60.0).show_ui(ui, |ui| {
        for p in (0..=msa_core::MAX_PRIORITY).rev() {
            if ui.selectable_label(o.priority == p, p.to_string()).clicked() && o.priority != p {
                cmds.push(format!("destino-opcion {id} prioridad {p}"));
            }
        }
    })
    .response
    .on_hover_text("0–10. Con el límite de subida, o si falta CPU/GPU, se baja (o se sugiere parar) antes el de menos prioridad");
    ui.end_row();
    if o.other_codecs {
        ui.label(RichText::new("Códec").color(nebula::muted()));
        egui::ComboBox::from_id_salt(("codec", id)).selected_text(o.codec.label()).width(140.0).show_ui(ui, |ui| {
            for c in msa_core::VideoCodec::ALL {
                let have = s.codecs.contains(&c);
                let r = ui.add_enabled(have, egui::Button::selectable(o.codec == c, c.label())).on_disabled_hover_text("Esta GPU no tiene codificador por hardware de ese códec");
                if r.clicked() && o.codec != c {
                    cmds.push(format!("destino-opcion {id} codec {}", c.name()));
                }
            }
        })
        .response
        .on_hover_text("HEVC y AV1 dan más calidad por kbps; en emisiones solo YouTube los acepta (Enhanced RTMP)");
        ui.end_row();
    }
    ui.label(RichText::new("Al parar con delay").color(nebula::muted()));
    egui::ComboBox::from_id_salt(("al-parar", id)).selected_text(if o.cut_on_stop { "Cortar ya" } else { "Enviar lo que falta" }).width(160.0).show_ui(ui, |ui| {
        for (cut, text) in [(false, "Enviar lo que falta"), (true, "Cortar ya")] {
            if ui.selectable_label(o.cut_on_stop == cut, text).clicked() && o.cut_on_stop != cut {
                cmds.push(format!("destino-opcion {id} al-parar {}", if cut { "cortar" } else { "enviar" }));
            }
        }
    });
    ui.end_row();
}

/// Lo que conviene revisar antes de emitir a `ids` (destinos encendidos con clave). Vacío: todo en orden.
pub(super) fn preflight(s: &Shared, off: &std::collections::BTreeSet<String>, ids: &[&str]) -> Vec<String> {
    let mut w = Vec::new();
    let labels: Vec<&str> = s.previews.iter().map(|p| p.0.as_str()).collect();
    let dest_title = |id: &str| dest_title(id, &labels);
    for id in s.keyless.iter().filter(|k| !off.contains(*k)) {
        w.push(format!("{} no tiene clave de emisión: se lo salta", dest_title(id)));
    }
    for id in s.too_fast.iter().filter(|k| ids.contains(&k.as_str())) {
        w.push(format!("{} va a más de 60 FPS y la plataforma lo rechazará (ponle su perfil en Destinos)", dest_title(id)));
    }
    // lienzos que se van a emitir con la escena al aire vacía o con todo oculto
    let lanes: Vec<&str> = s.config_dests.iter().filter(|(d, _)| ids.contains(&d.as_str())).map(|(_, c)| c.as_str()).collect();
    if s.edit_scene == s.scene {
        for (i, (label, ..)) in s.previews.iter().enumerate() {
            if lanes.contains(&label.as_str()) && s.canvases.get(i).is_some_and(|c| c.1.iter().all(|l| l.hidden)) {
                w.push(format!("La escena «{}» no tiene nada visible en el lienzo {label}", s.scene));
            }
        }
    }
    if !s.audio.is_empty() && s.audio.iter().all(|a| a.muted || a.volume == 0.0) {
        w.push("Todo el audio está silenciado".into());
    }
    // el motor no llega a sus FPS: emitir lo empeora (baja los FPS del lienzo o la calidad)
    if s.fps.1 > 0 && s.bar.fps > 0 && s.bar.fps * 10 < s.fps.1 * 9 {
        w.push(format!("El motor va a {} de {} FPS: el equipo no da abasto", s.bar.fps, s.fps.1));
    }
    w
}

/// Micrófonos conectados (id, nombre, predeterminado) y apps que suenan, leídos en otro hilo cada 3 s: preguntar a
/// Windows tarda unos milisegundos y la ventana no debe esperar. Empieza a leerse la primera vez que se pide.
pub(super) fn audio_devices() -> (Vec<(String, String, bool)>, Vec<String>) {
    type Lists = (Vec<(String, String, bool)>, Vec<String>);
    static LISTS: std::sync::Mutex<Option<Lists>> = std::sync::Mutex::new(None);
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        std::thread::spawn(|| {
            loop {
                let mics = audio::microphones().unwrap_or_default();
                let mut apps = audio::apps_playing_audio().unwrap_or_default();
                // la propia app (y su navegador) ya tienen su fuente
                apps.retain(|e| !e.eq_ignore_ascii_case("blackorbit.exe") && !e.eq_ignore_ascii_case("msedgewebview2.exe"));
                *LISTS.lock().unwrap() = Some((mics, apps));
                std::thread::sleep(Duration::from_secs(3));
            }
        });
    });
    LISTS.lock().unwrap().clone().unwrap_or_default()
}

/// Nombre corto de la fuente del sonido de una app: «Discord.exe» → «discord».
pub(super) fn audio_id_of(exe: &str) -> String {
    let stem = exe.strip_suffix(".exe").or(exe.strip_suffix(".EXE")).unwrap_or(exe);
    stem.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect::<String>().trim_matches('-').to_string()
}

/// `base` si está libre; si no, `base-2`, `base-3`…
pub(super) fn free_audio_id(s: &Shared, base: &str) -> String {
    let base = if base.is_empty() { "audio" } else { base };
    let taken = |id: &str| s.audio.iter().any(|a| a.id == id);
    if !taken(base) {
        return base.to_string();
    }
    (2..).map(|n| format!("{base}-{n}")).find(|id| !taken(id)).unwrap()
}

/// Qué micrófono usa la fuente: el predeterminado de Windows (y lo sigue si cambia) o uno concreto.
fn mic_picker(ui: &mut egui::Ui, a: &AudioRow, mics: &[(String, String, bool)], cmds: &mut Vec<String>) {
    let default = mics.iter().find(|m| m.2).map(|m| m.1.as_str());
    let shown = match &a.device {
        None => format!("Predeterminado · {}", default.unwrap_or(&a.name)),
        Some(id) => mics.iter().find(|m| &m.0 == id).map_or_else(|| format!("{} (desconectado)", a.name), |m| m.1.clone()),
    };
    egui::ComboBox::from_id_salt(("micro", &a.id))
        .selected_text(RichText::new(shown).small().color(nebula::muted()))
        .width(ui.available_width().min(260.0))
        .show_ui(ui, |ui| {
            let t = format!("Predeterminado de Windows{}", default.map_or(String::new(), |d| format!(" ({d})")));
            if ui.selectable_label(a.device.is_none(), t).on_hover_text("Si cambias el micro predeterminado en Windows, la app cambia con él").clicked() && a.device.is_some() {
                cmds.push(format!("micro {} predeterminado", a.id));
            }
            for (id, name, _) in mics {
                if ui.selectable_label(a.device.as_ref() == Some(id), name).clicked() && a.device.as_ref() != Some(id) {
                    cmds.push(format!("micro {} {id}", a.id));
                }
            }
            if mics.is_empty() {
                ui.label(RichText::new("No hay micrófonos conectados").small().color(nebula::muted()));
            }
        });
}

/// Opciones de una fuente de audio (engranaje del mezclador).
pub(super) fn audio_menu(ui: &mut egui::Ui, s: &Shared, a: &AudioRow, aux: &mut HashMap<String, (f32, u32, Instant)>, cmds: &mut Vec<String>) {
    ui.set_min_width(260.0);
    let v = aux.entry(a.id.clone()).or_insert((a.balance * 100.0, a.delay_ms, Instant::now() - Duration::from_secs(1)));
    if v.2.elapsed() > Duration::from_millis(600) {
        (v.0, v.1) = (a.balance * 100.0, a.delay_ms);
    }
    ui.horizontal(|ui| {
        ui.label(RichText::new(capitalize(&a.id)).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let at = s.audio.iter().position(|r| r.id == a.id).unwrap_or(0);
            if at + 1 < s.audio.len() && icon_button(ui, Icon::Down, nebula::muted(), "Bajar en el mezclador").clicked() {
                cmds.push(format!("fuente-mover {} abajo", a.id));
            }
            if at > 0 && icon_button(ui, Icon::Up, nebula::muted(), "Subir en el mezclador").clicked() {
                cmds.push(format!("fuente-mover {} arriba", a.id));
            }
        });
    });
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
    let mut solo = a.solo;
    if ui.checkbox(&mut solo, "Solo esta por mis auriculares").on_hover_text("Para revisar un canal: la emisión no cambia y no se guarda").changed() {
        cmds.push(if solo { format!("solo {}", a.id) } else { "solo no".into() });
    }
    let mut hidden = a.hidden;
    if ui.checkbox(&mut hidden, "Ocultar en el mezclador").on_hover_text("Sigue sonando; se ajusta desde Ajustes › Audio").changed() {
        cmds.push(format!("fuente-ocultar {} {}", a.id, if hidden { "si" } else { "no" }));
    }
    // volumen propio mientras la escena en el aire lo esté (MIX-13)
    let mut own = a.scene_volume.is_some();
    if ui.checkbox(&mut own, format!("Volumen propio en «{}»", s.scene)).on_hover_text("Sustituye al del mezclador mientras esta escena está en el aire").changed() {
        cmds.push(if own { format!("volumen-escena {} {} {:.0}", s.scene, a.id, a.volume * 100.0) } else { format!("volumen-escena {} {} quitar", s.scene, a.id) });
    }
    if let Some(sv) = a.scene_volume {
        let sv = sv * 100.0;
        let g = aux.entry(format!("{}#escena", a.id)).or_insert((sv, 0, Instant::now() - Duration::from_secs(1)));
        if g.2.elapsed() > Duration::from_millis(600) {
            g.0 = sv;
        }
        let r = ui.add(Slider::new(&mut g.0, 0.0..=200.0).fixed_decimals(0).suffix(" %"));
        if r.changed() || r.dragged() {
            g.2 = Instant::now();
        }
        if (r.drag_stopped() || (r.changed() && !r.dragged())) && g.0 != sv {
            cmds.push(format!("volumen-escena {} {} {:.0}", s.scene, a.id, g.0));
        }
    }
    ui.add_space(6.0);
    heading(ui, "Filtros");
    if a.mic {
        ui.horizontal_wrapped(|ui| {
            for (preset, label, help) in [
                ("voz", "Voz clara", "Ruido, puerta, compresor y limitador"),
                ("diadema", "Micro de diadema", "Pegado a la boca: menos graves y golpes de aire"),
                ("condensador", "Micro de condensador", "Coge la habitación: puerta más alta y menos graves"),
                ("ninguno", "Sin procesar", "Quita todos los filtros"),
            ] {
                if ui.small_button(label).on_hover_text(format!("{help} (sustituye la cadena; deshacer la recupera)")).clicked() {
                    cmds.push(format!("filtros-preset {} {preset}", a.id));
                }
            }
        });
    }
    let last = a.filters.len().saturating_sub(1);
    for (n, f) in a.filters.iter().enumerate() {
        ui.horizontal(|ui| {
            let mut on = f.enabled;
            if ui.checkbox(&mut on, f.filter.title()).on_hover_text(filter_help(&f.filter)).changed() {
                cmds.push(format!("filtro-activar {} {n} {}", a.id, if on { "si" } else { "no" }));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_button(ui, Icon::Trash, nebula::muted(), "Quitar").clicked() {
                    cmds.push(format!("filtro {} {} no", a.id, f.filter.kind()));
                }
                if n < last && icon_button(ui, Icon::Down, nebula::muted(), "Después en la cadena").clicked() {
                    cmds.push(format!("filtro-mover {} {n} abajo", a.id));
                }
                if n > 0 && icon_button(ui, Icon::Up, nebula::muted(), "Antes en la cadena").clicked() {
                    cmds.push(format!("filtro-mover {} {n} arriba", a.id));
                }
            });
        });
        ui.indent(("filtro", &a.id, n), |ui| {
            if let msa_core::Filter::Ducking { source, .. } = &f.filter {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Cuando suena").color(nebula::muted()));
                    for o in s.audio.iter().filter(|o| o.id != a.id) {
                        if ui.selectable_label(*source == o.id, capitalize(&o.id)).clicked() && *source != o.id {
                            cmds.push(format!("filtro-ajustar {} {n} fuente {}", a.id, o.id));
                        }
                    }
                });
            }
            for p in f.filter.params() {
                let key = format!("{}#{n}#{}", a.id, p.name);
                let g = aux.entry(key).or_insert((p.value, 0, Instant::now() - Duration::from_secs(1)));
                if g.2.elapsed() > Duration::from_millis(600) {
                    g.0 = p.value;
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new(param_label(p.name)).color(nebula::muted()));
                    let slider = Slider::new(&mut g.0, p.min..=p.max).suffix(format!(" {}", p.unit));
                    // los tiempos y la relación se ajustan mejor en escala logarítmica; los dB, en lineal
                    let slider = match p.unit {
                        "ms" => slider.logarithmic(true).fixed_decimals(0),
                        ":1" => slider.logarithmic(true).fixed_decimals(1),
                        _ => slider.step_by(0.5).fixed_decimals(1),
                    };
                    let r = ui.add(slider);
                    if r.changed() || r.dragged() {
                        g.2 = Instant::now();
                    }
                    // se aplica al soltar: un paso de deshacer por gesto y sin rehacer la cadena con cada píxel
                    if (r.drag_stopped() || (r.changed() && !r.dragged())) && g.0 != p.value {
                        cmds.push(format!("filtro-ajustar {} {n} {} {}", a.id, p.name, g.0));
                    }
                });
            }
        });
    }
    ui.horizontal(|ui| {
        ui.menu_button("Añadir filtro", |ui| {
            for k in msa_core::Filter::KINDS {
                let f = msa_core::Filter::named(k).unwrap();
                if a.filters.iter().any(|x| x.filter.same_kind(&f)) {
                    continue;
                }
                if ui.button(f.title()).on_hover_text(filter_help(&f)).clicked() {
                    cmds.push(format!("filtro {} {k} si", a.id));
                    ui.close();
                }
            }
        });
        ui.add_enabled_ui(!a.filters.is_empty(), |ui| {
            ui.menu_button("Copiar a…", |ui| {
                for o in s.audio.iter().filter(|o| o.id != a.id) {
                    if ui.button(capitalize(&o.id)).on_hover_text("Sustituye sus filtros por estos (deshacer los recupera)").clicked() {
                        cmds.push(format!("filtros-copiar {} {}", a.id, o.id));
                        ui.close();
                    }
                }
            });
        });
    });
    let mut raw = a.raw_monitor;
    if ui
        .add_enabled(!a.filters.is_empty() || raw, egui::Checkbox::new(&mut raw, "Escuchar sin filtros"))
        .on_hover_text("Solo en tus auriculares, para comparar: la emisión los lleva igual. Activa «Escuchar» o «Solo» para oírla")
        .changed()
    {
        cmds.push(format!("escuchar-sin-filtros {} {}", a.id, if raw { "si" } else { "no" }));
    }
    ui.add_space(6.0);
    if ui.button(RichText::new("Quitar del mezclador").color(nebula::PINK)).on_hover_text("Deja de capturarse; Ctrl+Z la recupera con todos sus ajustes").clicked() {
        cmds.push(format!("audio-quitar {}", a.id));
    }
}

pub(super) fn filter_help(f: &msa_core::Filter) -> &'static str {
    use msa_core::Filter::*;
    match f {
        Gain { .. } => "Sube o baja el nivel antes del volumen",
        NoiseSuppression => "Quita ventilador, teclado y zumbidos (RNNoise); añade 10 ms",
        NoiseGate { .. } => "Silencia entre frases lo que no llega al umbral",
        Compressor { .. } => "Iguala el volumen: lo fuerte baja, lo flojo se oye mejor",
        Limiter { .. } => "Nunca pasa del umbral: un grito no satura",
        Expander { .. } => "Una puerta suave: hunde lo que baja del umbral sin cortarlo de golpe",
        Equalizer { .. } => "Graves (150 Hz), medios (1 kHz) y agudos (6 kHz)",
        InvertPolarity => "Da la vuelta a la onda: para un micro que se anula con otro",
        AutoGain { .. } => "Sube o baja poco a poco para que la fuente ronde el objetivo; en silencio no sube",
        Ducking { .. } => "Baja esta fuente mientras otra (el micro) habla; lo hace el mezclador, sin retraso",
    }
}

pub(super) fn param_label(name: &str) -> &'static str {
    match name {
        "db" => "Ganancia",
        "umbral" => "Umbral",
        "relacion" => "Relación",
        "ataque" => "Ataque",
        "liberacion" => "Liberación",
        "compensacion" => "Compensación",
        "graves" => "Graves",
        "medios" => "Medios",
        "agudos" => "Agudos",
        "objetivo" => "Objetivo",
        "maximo" => "Ganancia máx.",
        "reduccion" => "Reducción",
        _ => "Valor",
    }
}

/// Modo estudio: la escena preparada sale al aire y la que estaba pasa a la vista previa (como en OBS).
pub(super) fn transition(s: &Shared, e: &mut Edit, cmds: &mut Vec<String>) {
    if s.edit_scene != s.scene {
        cmds.push(format!("escena {}", s.edit_scene));
        e.preview_scene = s.scene.clone();
        e.sel = None;
    }
}

/// Tipo y duración de la transición entre escenas.
pub(super) fn transition_combo(ui: &mut egui::Ui, s: &Shared, width: f32, cmds: &mut Vec<String>) {
    use msa_core::TransitionKind as K;
    let tr = &s.transition;
    let t = tr.ms;
    egui::ComboBox::from_id_salt("transicion").selected_text(tr.label()).width(width).show_ui(ui, |ui| {
        for k in K::ALL {
            let on = if k == K::Cut { tr.is_cut() } else { !tr.is_cut() && tr.kind == k };
            if ui.selectable_label(on, capitalize(k.name())).clicked() && !on {
                cmds.push(format!("transicion {}", k.name()));
                if t == 0 && !matches!(k, K::Cut | K::Stinger) {
                    cmds.push("transicion 300".into());
                }
            }
        }
        ui.separator();
        for ms in [150, 300, 500, 800, 1000] {
            if ui.add_enabled(!tr.is_cut() && tr.kind != K::Stinger, egui::Button::selectable(t == ms, format!("{ms} ms"))).clicked() && t != ms {
                cmds.push(format!("transicion {ms}"));
            }
        }
    })
    .response
    .on_hover_text("Transición al cambiar de escena");
}

/// Color del nombre en el chat: el que eligió la persona, aclarado si no se leería sobre fondo oscuro;
/// sin color, uno fijo sacado del nombre.
pub(super) fn name_color(m: &ChatLine) -> Color32 {
    let [r, g, b] = m.color.unwrap_or_else(|| {
        const SET: [[u8; 3]; 6] = [[0xff, 0x7f, 0x50], [0x1e, 0x90, 0xff], [0x9a, 0xcd, 0x32], [0xda, 0xa5, 0x20], [0xff, 0x69, 0xb4], [0x5f, 0x9e, 0xa0]];
        SET[m.user.bytes().fold(0usize, |h, c| h.wrapping_mul(31).wrapping_add(c as usize)) % SET.len()]
    });
    let c = Color32::from_rgb(r, g, b);
    if (r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000 < 90 { c.lerp_to_gamma(Color32::WHITE, 0.5) } else { c }
}

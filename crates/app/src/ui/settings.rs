//! Ventanas aparte: asistente, chat, añadir fuente, destino, Ajustes (general, vídeo, control remoto, paneles
//! web, estilo, automatizaciones, atajos) y diálogos de archivo.

use super::*;

/// Secciones de la ventana de Ajustes.
pub(super) const SETTINGS: [&str; 9] = ["General", "Vídeo", "Audio", "Estilo", "Atajos", "Automatizaciones", "Control remoto", "Paneles web", "Estado y log"];

/// Cuándo, en la ventana: texto y la palabra del comando.
pub(super) const AUTO_WHEN: [(&str, &str); 15] = [
    ("Se abre un programa", "abre"),
    ("Se cierra un programa", "cierra"),
    ("Un programa pasa a primer plano", "activa"),
    ("Empieza el directo", "empieza-directo"),
    ("Termina el directo", "termina-directo"),
    ("Cada cierto tiempo", "cada"),
    ("Un destino conecta", "conecta"),
    ("Un destino se cae", "cae"),
    ("Un destino reintenta conectar", "reconecta"),
    ("La CPU pasa de un uso", "cpu-alta"),
    ("La GPU pasa de un uso", "gpu-alta"),
    ("Los FPS del motor bajan de", "fps-bajo"),
    ("Empieza una grabación", "empieza-grabacion"),
    ("Termina una grabación", "termina-grabacion"),
    ("Se guarda un replay", "replay-guardado"),
];
/// Condiciones del editor: texto y palabra (MAC-06, 07).
pub(super) const AUTO_IF: [(&str, &str); 6] = [("Programa abierto", "abierto"), ("Programa en primer plano", "delante"), ("En directo", "en-directo"), ("Grabando", "grabando"), ("Escena actual", "escena"), ("Hora entre", "hora")];
pub(super) const AUTO_DO: [&str; 8] = ["Cambiar a la escena", "Silenciar", "Quitar el silencio", "Iniciar destino", "Detener destino", "Guardar replay", "Esperar", "Comando"];

/// Formulario de una automatización: nombre, cuándo (índice en AUTO_WHEN, programa, minutos) y acciones
/// (índice en AUTO_DO, valor, segundos).
/// `app` vale también para el destino; `minutes`, `percent` y `secs` para cada, uso y FPS. `cond`: la condición
/// en texto («en-directo y no escena pausa»); `add_if`: la que se está preparando (tipo, valor, «no», unir con «o»).
#[derive(Default)]
pub(super) struct AutoForm {
    pub(super) name: String,
    pub(super) when: usize,
    pub(super) app: String,
    pub(super) minutes: u32,
    pub(super) percent: u32,
    pub(super) secs: u32,
    pub(super) actions: Vec<(usize, String, u32)>,
    pub(super) cond: String,
    pub(super) add_if: (usize, String, bool, bool),
}

impl AutoForm {
    /// Rellena el formulario con una automatización guardada (para editarla).
    pub(super) fn from(a: &msa_core::Automation) -> Self {
        let text = a.when.text();
        let (word, rest) = text.split_once(' ').unwrap_or((text.as_str(), ""));
        let nums: Vec<u32> = rest.split_whitespace().filter_map(|n| n.parse().ok()).collect();
        let when = AUTO_WHEN.iter().position(|w| w.1 == word).unwrap_or(0);
        let (minutes, percent, secs) = match word {
            "cada" => (nums[0], 90, 10),
            "cpu-alta" | "gpu-alta" => (30, nums[0], nums[1]),
            "fps-bajo" => (30, nums[0], 10),
            _ => (30, 90, 10),
        };
        let app = if nums.is_empty() { rest.to_string() } else { String::new() };
        let actions = a.actions.iter().map(|c| (7, c.clone(), 1)).collect();
        Self { name: a.name.clone(), when, app, minutes, percent, secs, actions, cond: a.conditions.as_ref().map_or(String::new(), |c| c.text()), add_if: (0, String::new(), false, false) }
    }

    pub(super) fn command(&self) -> Option<String> {
        let (_, word) = AUTO_WHEN[self.when];
        let when = match word {
            "abre" | "cierra" | "activa" if self.app.trim().is_empty() => return None,
            "abre" | "cierra" | "activa" | "conecta" | "cae" | "reconecta" => format!("{word} {}", self.app.trim()).trim_end().to_string(),
            "cada" => format!("cada {}", self.minutes.max(1)),
            "cpu-alta" | "gpu-alta" => format!("{word} {} {}", self.percent.clamp(1, 100), self.secs.clamp(1, 3600)),
            "fps-bajo" => format!("fps-bajo {}", self.percent.clamp(1, 240)),
            w => w.to_string(),
        };
        let cond = self.cond.trim();
        if !cond.is_empty() && msa_core::Cond::parse(cond).is_err() {
            return None;
        }
        let when = if cond.is_empty() { when } else { format!("{when} si {cond}") };
        let actions: Vec<String> = self
            .actions
            .iter()
            .map(|(k, v, secs)| match k {
                0 => format!("escena {v}"),
                1 => format!("mute {v}"),
                2 => format!("unmute {v}"),
                3 => format!("iniciar {v}"),
                4 => format!("parar {v}"),
                5 => "guardar".into(),
                6 => format!("esperar {}", secs.max(&1)),
                _ => v.trim().to_string(),
            })
            .collect();
        let name = self.name.trim().replace(char::is_whitespace, "-");
        (!name.is_empty() && !actions.is_empty() && actions.iter().all(|a| !a.is_empty() && !a.ends_with(' '))).then(|| format!("auto {name} cuando {when} haz {}", actions.join("; ")))
    }
}

/// «abre osu!.exe» → «Al abrir osu!.exe».
pub(super) fn auto_when_label(t: &msa_core::Trigger) -> String {
    use msa_core::Trigger::*;
    let dest = |d: &str| if d.is_empty() { "un destino".to_string() } else { format!("«{d}»") };
    match t {
        Opens { app } => format!("Al abrir {app}"),
        Closes { app } => format!("Al cerrar {app}"),
        Focused { app } => format!("Al pasar {app} a primer plano"),
        StreamStarts => "Al empezar el directo".into(),
        StreamEnds => "Al terminar el directo".into(),
        Every { minutes } => format!("Cada {minutes} min"),
        DestConnected { dest: d } => format!("Al conectar {}", dest(d)),
        DestDown { dest: d } => format!("Al caerse {}", dest(d)),
        DestReconnecting { dest: d } => format!("Al reintentar {}", dest(d)),
        CpuAbove { percent, secs } => format!("CPU por encima del {percent} % durante {secs} s"),
        GpuAbove { percent, secs } => format!("GPU por encima del {percent} % durante {secs} s"),
        FpsBelow { fps } => format!("Motor por debajo de {fps} FPS"),
        RecordingStarts => "Al empezar a grabar".into(),
        RecordingEnds => "Al terminar de grabar".into(),
        ReplaySaved => "Al guardar un replay".into(),
    }
}

impl Viewer<'_> {
    /// Ventanas aparte: propiedades de una fuente, añadir fuente, un destino y Ajustes.
    pub(super) fn windows(&mut self, ctx: &egui::Context) {
        let (s, cmds) = (self.s, &mut *self.cmds);
        let e = &mut *self.edit;
        // añadir y propiedades comparten ventana: al añadir pasa a las propiedades de lo nuevo sin cerrarse
        // (cerrar una ventana y abrir otra en el mismo fotograma cierra la app)
        if let Some(k) = e.add_kind {
            let (mut open, mut done) = (true, false);
            e.thumb_dest = format!("Añadir: {}", k.label());
            tool_window(ctx, "fuente", &format!("Añadir: {}", k.label()), if k == SrcKind::Ventana { [660.0, 560.0] } else { [480.0, 460.0] }, &mut open, |ui| done |= e.add_ui(ui, k, s, cmds));
            if !open || done {
                e.add_kind = None;
            }
            if !open {
                e.props_open = false;
            }
        } else if e.props_open {
            let layer = e.sel.and_then(|(l, li)| s.canvases.get(l)?.1.get(li));
            let waiting = e.props_wait.is_some_and(|t| t.elapsed() < Duration::from_secs(2));
            if layer.is_some() || waiting {
                let title = layer.map_or("Propiedades".to_string(), |b| format!("Propiedades: {}", shown_name(b)));
                let mut open = true;
                tool_window(ctx, "fuente", &title, [400.0, 700.0], &mut open, |ui| match layer {
                    Some(_) => {
                        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| e.props_ui(ui, s, cmds));
                    }
                    None => {
                        ui.label(RichText::new("Cargando…").color(nebula::muted()));
                    }
                });
                e.props_open = open;
            } else {
                e.props_open = false;
            }
        }
        if let Some(id) = e.dest_win.clone() {
            let mut open = true;
            tool_window(ctx, "destino", &format!("Destino: {id}"), [480.0, 560.0], &mut open, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| e.dest_ui(ui, &id, s, cmds));
            });
            if !open {
                e.dest_win = None;
                e.key_form = None;
            }
        }
        if !e.wizard_seen {
            // primera vez que se abre la app
            e.wizard_seen = true;
            e.open_wizard();
        }
        if e.wizard.is_some() {
            let mut open = true;
            tool_window(ctx, "asistente", "Asistente de configuración", [560.0, 600.0], &mut open, |ui| e.wizard_ui(ui, s, cmds));
            if !open {
                e.wizard = None;
            }
        }
        if e.chat_open {
            let mut open = true;
            tool_window(ctx, "chat", "Chat", [380.0, 620.0], &mut open, |ui| e.chat_ui(ui, s, cmds));
            e.chat_open = open;
        }
        if e.settings_open {
            let mut open = true;
            tool_window(ctx, "ajustes", "Ajustes", [860.0, 620.0], &mut open, |ui| e.settings_ui(ui, s, cmds));
            e.settings_open = open;
        }
    }
}

impl Edit {
    pub(super) fn open_wizard(&mut self) {
        self.wizard = Some(Wizard { step: 0, content: crate::wizard::Content::Game, upload_mbps: 0.0, hw: crate::diag::hardware(), use_fps: true, use_profiles: true, win: crate::diag::windows_checks(), bench: None });
    }

    /// Asistente (AUT-01..15): el equipo, para qué se emite y la subida → recomendación que se aplica marcando.
    pub(super) fn wizard_ui(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
        use crate::wizard::{Content, plan};
        let Some(w) = self.wizard.as_mut() else { return };
        const STEPS: [&str; 3] = ["Tu equipo", "¿Qué vas a emitir?", "Recomendación"];
        let mut close = false;
        // una plataforma pulsada en «No hay emisiones»: se cierra el asistente y se abre su destino
        let mut connect: Option<&str> = None;
        egui::Panel::bottom("asistente-botones").frame(egui::Frame::new().inner_margin(egui::Margin { top: 10, ..Default::default() })).show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.add_enabled(w.step > 0, egui::Button::new("Atrás")).clicked() {
                    w.step -= 1;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if w.step + 1 < STEPS.len() {
                        if ui.add(primary("Siguiente", nebula::accent())).clicked() {
                            w.step += 1;
                        }
                    } else if ui.add(primary("Aplicar lo marcado", nebula::accent())).clicked() {
                        close = true;
                    }
                    if ui.button("Cerrar").clicked() {
                        w.step = usize::MAX;
                    }
                });
            });
        });
        if w.step == usize::MAX {
            self.wizard = None;
            return;
        }
        ui.label(RichText::new(format!("Paso {} de {}", w.step + 1, STEPS.len())).small().color(nebula::muted()));
        ui.label(RichText::new(STEPS[w.step]).size(18.0).strong());
        ui.add_space(10.0);
        let streams: Vec<String> = s.dests.iter().filter(|d| d.3).map(|d| d.0.clone()).collect();
        let recordings = s.dests.iter().filter(|d| !d.3).count();
        let kbps_of = |p: &str| crate::output_profile(p, 1080).and_then(|x| x.0).unwrap_or(0);
        let p = plan(&w.hw, w.content, (w.upload_mbps * 1000.0) as u32, &streams, recordings, kbps_of);
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| match w.step {
            0 => {
                let hw = &w.hw;
                egui::Grid::new("equipo").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                    ui.label(RichText::new("Procesador").color(nebula::muted()));
                    ui.label(format!("{} ({} hilos)", hw.cpu, hw.threads));
                    ui.end_row();
                    ui.label(RichText::new("Memoria").color(nebula::muted()));
                    ui.label(format!("{:.0} GB", hw.ram_gb));
                    ui.end_row();
                    for (name, vram, _) in &hw.gpus {
                        ui.label(RichText::new("Gráfica").color(nebula::muted()));
                        ui.label(format!("{name} · {vram:.0} GB de VRAM"));
                        ui.end_row();
                    }
                    ui.label(RichText::new("Codificador").color(nebula::muted()));
                    ui.label(match &hw.encoders {
                        Ok(v) if v.is_empty() => "ninguno por hardware".to_string(),
                        Ok(v) => v.join(", "),
                        Err(e) => format!("no se pudo leer: {e}"),
                    });
                    ui.end_row();
                    ui.label(RichText::new("Emisiones").color(nebula::muted()));
                    ui.label(format!("{} emisión{} y {recordings} grabación{}", streams.len(), if streams.len() == 1 { "" } else { "es" }, if recordings == 1 { "" } else { "es" }));
                    ui.end_row();
                });
                ui.add_space(8.0);
                ui.label(RichText::new("La app codifica con la gráfica (no con el procesador), así que al juego casi no le quita nada.").small().color(nebula::muted()));
                ui.add_space(10.0);
                heading(ui, "¿Llega el codificador?");
                match w.bench.as_ref().map(|b| b.lock().unwrap().clone()) {
                    None => {
                        if ui.button("Medir el codificador").on_hover_text("Codifica 120 fotogramas a 1080p60 con 6, 12 y 20 Mbps. Mejor con el juego cerrado").clicked() {
                            let b = Arc::new(Mutex::new(None));
                            let out = b.clone();
                            // en otro hilo: crear el codificador y codificar tarda segundos
                            std::thread::spawn(move || *out.lock().unwrap() = Some(crate::wizard::bench_encoder().map(|r| crate::wizard::bench_text(&r))));
                            w.bench = Some(b);
                        }
                        ui.label(RichText::new("Puede tardar unos segundos.").small().color(nebula::muted()));
                    }
                    Some(None) => {
                        ui.label("Midiendo el codificador… puede tardar unos segundos.");
                    }
                    Some(Some(Ok(lines))) => {
                        for l in lines {
                            ui.label(l);
                        }
                    }
                    Some(Some(Err(e))) => drop(ui.label(RichText::new(format!("No se pudo medir: {e}")).color(nebula::YELLOW))),
                }
                ui.add_space(10.0);
                heading(ui, "Windows");
                for (line, tip) in w.win.lines() {
                    ui.label(line);
                    if let Some(t) = tip {
                        ui.label(RichText::new(format!("  → {t}")).small().color(nebula::YELLOW));
                    }
                }
            }
            1 => {
                for (c, name, help) in Content::ALL {
                    ui.radio_value(&mut w.content, c, name);
                    ui.label(RichText::new(help).small().color(nebula::muted()));
                    ui.add_space(4.0);
                }
                ui.add_space(10.0);
                heading(ui, "Velocidad de subida");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut w.upload_mbps).range(0.0..=1000.0).speed(0.5).suffix(" Mbps"));
                    ui.label(RichText::new(if w.upload_mbps == 0.0 { "no lo sé" } else { "" }).color(nebula::muted()));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.label(RichText::new("Mídela en ").small().color(nebula::muted()));
                    ui.hyperlink_to(RichText::new("speedtest.net").small(), "https://www.speedtest.net");
                    ui.label(RichText::new(" (el número de «Subida»). Con ella el asistente comprueba que te llega para todas las emisiones.").small().color(nebula::muted()));
                });
                // AUT-06: con la clave de Twitch se mide de verdad, con su prueba de ancho de banda (no sale en directo)
                if let Some((id, _)) = s.config_dests.iter().find(|(id, _)| id.starts_with("twitch") && !s.keyless.contains(id)) {
                    ui.horizontal(|ui| {
                        if ui.button("Medir con Twitch (10 s)").on_hover_text("Envía 10 s de prueba al servidor de Twitch en modo «bandwidthtest»: nadie lo ve y no sales en directo").clicked() {
                            cmds.push(format!("prueba-subida {id}"));
                        }
                        if let Some((msg, kbps)) = &s.upload_test {
                            ui.label(msg);
                            if *kbps > 0 && ui.button("Usar").clicked() {
                                w.upload_mbps = *kbps as f32 / 1000.0;
                            }
                        }
                    });
                }
            }
            _ => {
                let changed_fps = p.fps != s.fps.0;
                ui.add_enabled_ui(changed_fps, |ui| {
                    ui.checkbox(&mut w.use_fps, format!("FPS de los lienzos: de {} a {}", s.fps.0, p.fps));
                });
                if !changed_fps {
                    ui.label(RichText::new(format!("Los FPS ({}) ya son los recomendados.", s.fps.0)).small().color(nebula::muted()));
                }
                ui.add_space(6.0);
                ui.checkbox(&mut w.use_profiles, "Calidad de cada emisión");
                for (id, profile, kbps) in &p.profiles {
                    let now = s.dests.iter().find(|d| &d.0 == id).map_or("—", |d| d.4.as_str());
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        badge(ui, id);
                        ui.label(format!("{id}: de {now} a {profile} ({:.1} Mbps)", *kbps as f64 / 1000.0));
                    });
                }
                if p.profiles.is_empty() {
                    ui.label(RichText::new("Aún no hay dónde emitir. Conecta una plataforma (luego vuelve a abrir el asistente para ajustar su calidad):").small().color(nebula::muted()));
                    ui.horizontal_wrapped(|ui| {
                        for (name, slug) in PLATFORMS.iter().take(4) {
                            if ui.button(*name).clicked() {
                                connect = Some(slug);
                            }
                        }
                    });
                }
                ui.add_space(6.0);
                let upload = if w.upload_mbps > 0.0 { format!(" de tus {:.1} Mbps de subida", w.upload_mbps) } else { String::new() };
                ui.label(RichText::new(format!("En total {:.1} Mbps{upload}.", p.total_kbps as f64 / 1000.0)).color(nebula::muted()));
                if !p.warnings.is_empty() {
                    ui.add_space(10.0);
                    heading(ui, "A tener en cuenta");
                    for warn in &p.warnings {
                        ui.label(RichText::new(format!("• {warn}")).color(nebula::YELLOW));
                    }
                }
                ui.add_space(10.0);
                ui.label(RichText::new("Todo se puede cambiar después en Ajustes › Vídeo y en cada destino. Los FPS se aplican con «Aplicar ahora» en Ajustes › Vídeo.").small().color(nebula::muted()));
            }
        });
        if let Some(slug) = connect {
            // TikTok e Instagram emiten en vertical, como desde Destinos
            let lane = if matches!(slug, "tiktok" | "instagram") { s.previews.len().min(2).saturating_sub(1) } else { 0 };
            self.wizard = None;
            self.dest_win = Some(new_dest(s, slug, lane, cmds));
            return;
        }
        if close {
            if w.use_fps && p.fps != s.fps.0 {
                cmds.push(format!("fps {}", p.fps));
            }
            if w.use_profiles {
                for (id, profile, _) in &p.profiles {
                    if s.dests.iter().any(|d| &d.0 == id && d.4 != *profile) {
                        cmds.push(format!("destino-perfil {id} {profile}"));
                    }
                }
            }
            self.wizard = None;
        }
    }

    /// Chat unificado (CHA-01..03, PAN-06): mensajes de todos los chats con su plataforma, filtro por plataforma
    /// y, abajo, los canales que se leen.
    pub(super) fn chat_ui(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
        egui::Panel::bottom("chat-canales").frame(egui::Frame::new().inner_margin(egui::Margin { top: 10, ..Default::default() })).show(ui, |ui| {
            for (platform, channel) in &s.chat_channels {
                ui.horizontal(|ui| {
                    badge(ui, platform);
                    ui.label(RichText::new(channel).strong());
                    let st = s.chat_status.get(&format!("{platform}/{channel}")).map_or("esperando…", |v| v.as_str());
                    ui.label(RichText::new(st).small().color(if st == "conectado" { nebula::GREEN } else { nebula::muted() }));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icon_button(ui, Icon::Trash, nebula::muted(), "Dejar de leer este chat").clicked() {
                            cmds.push(format!("chat-quitar {platform} {channel}"));
                        }
                    });
                });
            }
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut self.chat_input).hint_text("Canal de Twitch o enlace de kick.com").desired_width(ui.available_width() - 80.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let name = self.chat_input.trim().to_string();
                if (ui.add_enabled(!name.is_empty(), egui::Button::new("Añadir")).clicked() || enter) && !name.is_empty() {
                    let platform = if name.to_lowercase().contains("kick.com") { "kick" } else { "twitch" };
                    cmds.push(format!("chat {platform} {name}"));
                    self.chat_input.clear();
                }
            });
            // palabras que resaltan (CHA-07): clic en una para quitarla
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Resaltar:").small().color(nebula::muted()));
                for w in &s.chat_highlight {
                    if ui.small_button(format!("{w} ×")).on_hover_text("Dejar de resaltar").clicked() {
                        cmds.push(format!("chat-resaltar quitar {w}"));
                    }
                }
                let r = ui.add(egui::TextEdit::singleline(&mut self.chat_word).hint_text("palabra").desired_width(90.0));
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.chat_word.trim().is_empty() {
                    cmds.push(format!("chat-resaltar {}", self.chat_word.trim()));
                    self.chat_word.clear();
                }
            });
            ui.label(RichText::new("Se lee sin iniciar sesión: no hace falta ninguna clave. Se resaltan las menciones a tu canal. YouTube y escribir en el chat necesitan conectar la cuenta (próximamente).").small().color(nebula::muted()));
        });
        // filtro por plataforma (CHA-03): solo aparece con más de una
        let mut platforms: Vec<&str> = s.chat_channels.iter().map(|c| c.0.as_str()).collect();
        platforms.dedup();
        if platforms.len() > 1 {
            ui.horizontal(|ui| {
                if ui.selectable_label(self.chat_filter.is_none(), "Todas").clicked() {
                    self.chat_filter = None;
                }
                for p in platforms {
                    if ui.selectable_label(self.chat_filter.as_deref() == Some(p), capitalize(p)).clicked() {
                        self.chat_filter = Some(p.to_string());
                    }
                }
            });
            ui.separator();
        }
        if s.chat_channels.is_empty() {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Añade abajo tu canal para ver aquí su chat.").color(nebula::muted())));
            return;
        }
        let several = s.chat_channels.len() > 1;
        let words = crate::chat::highlight_words(s);
        egui::ScrollArea::vertical().id_salt("chat").auto_shrink([false; 2]).stick_to_bottom(true).show(ui, |ui| {
            ui.style_mut().interaction.selectable_labels = false;
            let font = egui::TextStyle::Body.resolve(ui.style());
            let side = font.size * 1.4;
            for m in s.chat.iter().filter(|m| self.chat_filter.as_deref().is_none_or(|f| f == m.platform)) {
                let fmt = |color: Color32| egui::TextFormat { font_id: font.clone(), color, italics: m.action, ..Default::default() };
                let hl = crate::chat::is_highlight(m, &words);
                let fill = if hl { nebula::accent().gamma_multiply(0.25) } else { Color32::TRANSPARENT };
                let row = egui::Frame::new().fill(fill).corner_radius(4).inner_margin(egui::Margin::symmetric(3, 1)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        let mut job = egui::text::LayoutJob::default();
                        match platform_logo(ui.ctx(), m.platform) {
                            Some(t) => {
                                ui.add(egui::Image::new(&t).fit_to_exact_size(egui::vec2(15.0, 15.0)));
                                ui.add_space(5.0);
                            }
                            None => {
                                let (bc, bt) = brand(m.platform);
                                job.append(&format!("{} ", bt.to_uppercase()), 0.0, fmt(bc));
                            }
                        }
                        // insignias: etiquetas pequeñas de color
                        for b in &m.badges {
                            let c = match *b {
                                "broadcaster" => Color32::from_rgb(0xe9, 0x19, 0x16),
                                "moderator" => Color32::from_rgb(0x00, 0xad, 0x03),
                                "vip" => Color32::from_rgb(0xe0, 0x05, 0xb9),
                                _ => Color32::from_rgb(0x82, 0x05, 0xb4),
                            };
                            egui::Frame::new().fill(c).corner_radius(3).inner_margin(egui::Margin::symmetric(3, 0)).show(ui, |ui| {
                                ui.label(RichText::new(crate::chat::badge_label(b)).size(9.0).strong().color(Color32::WHITE));
                            });
                            ui.add_space(3.0);
                        }
                        if several {
                            job.append(&format!("#{} ", m.channel), 0.0, fmt(nebula::muted()));
                        }
                        job.append(&m.user, 0.0, fmt(name_color(m)));
                        job.append(if m.action { " " } else { ": " }, 0.0, fmt(nebula::muted()));
                        ui.label(job);
                        // texto y emotes: el emote que aún no está (o no se pudo bajar) se ve como texto
                        for (text, url) in crate::chat::segments(m) {
                            match url.and_then(|u| emote_texture(ui.ctx(), u)) {
                                Some(t) => {
                                    let size = t.resolution_vec2();
                                    ui.add(egui::Image::new(&t).fit_to_exact_size(egui::vec2(side * size.x / size.y.max(1.0), side))).on_hover_text(text);
                                }
                                None => {
                                    ui.label(egui::text::LayoutJob::single_section(text.to_string(), fmt(nebula::text())));
                                }
                            }
                        }
                    });
                });
                row.response.interact(egui::Sense::click()).context_menu(|ui| {
                    if ui.button("Mostrar en el directo").on_hover_text("Sale en la fuente «Mensaje destacado» unos segundos").clicked() {
                        cmds.push(format!("chat-mostrar {}", m.id));
                        ui.close();
                    }
                });
            }
        });
    }

    /// Pantallas y ventanas para elegir; se leen en otro hilo (recorrer las ventanas tarda y aquí se tiene el estado
    /// compartido con el motor) y se refrescan cada 2 s mientras se miran.
    pub(super) fn lists(&self) -> (Vec<String>, Vec<(String, String)>) {
        let mut g = self.pickers.lock().unwrap();
        if g.2.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            g.2 = Some(Instant::now());
            let p = self.pickers.clone();
            std::thread::spawn(move || {
                // cámaras y capturadoras (UVC: Elgato, etc.) incluidas
                let (m, w, c) = (capture::list_monitors(), capture::list_windows(), capture::list_cameras().unwrap_or_default());
                // la ventana más grande de cada ejecutable, la que se captura: su miniatura
                let h = w.iter().filter_map(|(exe, _)| Some((exe.clone(), capture::find_window_by_process(exe)?.0 as isize))).collect();
                let mut g = p.lock().unwrap();
                (g.0, g.1, g.3, g.4) = (m, w, c, h);
            });
        }
        (g.0.clone(), g.1.clone())
    }

    /// Cámaras y capturadoras conectadas (se leen con `lists`).
    pub(super) fn camera_list(&self) -> Vec<String> {
        self.lists();
        self.pickers.lock().unwrap().3.clone()
    }

    /// Ventana «Añadir»: lo propio de cada tipo y en qué lienzo. Devuelve true al añadir o cancelar.
    pub(super) fn add_ui(&mut self, ui: &mut egui::Ui, k: SrcKind, s: &Shared, cmds: &mut Vec<String>) -> bool {
        if self.color == Color32::TRANSPARENT {
            self.color = Color32::from_rgb(20, 20, 30);
        }
        ui.label(RichText::new(k.label()).size(17.0).strong());
        ui.add_space(10.0);
        let arg = match k {
            SrcKind::Pantalla => {
                let monitors = self.lists().0;
                if monitors.is_empty() {
                    ui.label(RichText::new("Buscando pantallas…").color(nebula::muted()));
                }
                // las pantallas como están colocadas en Windows: se elige haciendo clic en la que se quiere
                let rects = capture::monitor_rects();
                if rects.len() == monitors.len() && !rects.is_empty() {
                    let (x0, y0) = (rects.iter().map(|r| r[0]).min().unwrap(), rects.iter().map(|r| r[1]).min().unwrap());
                    let (x1, y1) = (rects.iter().map(|r| r[0] + r[2]).max().unwrap(), rects.iter().map(|r| r[1] + r[3]).max().unwrap());
                    let (aw, ah) = (ui.available_width().min(440.0), 150.0);
                    let k = (aw / (x1 - x0).max(1) as f32).min(ah / (y1 - y0).max(1) as f32);
                    let (area, _) = ui.allocate_exact_size(egui::vec2(aw, (y1 - y0) as f32 * k), egui::Sense::hover());
                    for (i, r) in rects.iter().enumerate() {
                        let rect = egui::Rect::from_min_size(area.min + egui::vec2((r[0] - x0) as f32 * k, (r[1] - y0) as f32 * k), egui::vec2(r[2] as f32 * k, r[3] as f32 * k)).shrink(3.0);
                        let resp = ui.interact(rect, ui.scope_id().with(("pantalla", i)), egui::Sense::click());
                        let sel = self.add_pick.0 == i;
                        let p = ui.painter();
                        p.rect_filled(rect, 6.0, if sel { nebula::accent().gamma_multiply(0.3) } else if resp.hovered() { nebula::surface().gamma_multiply(1.4) } else { nebula::surface() });
                        p.rect_stroke(rect, 6.0, egui::Stroke::new(if sel { 2.0 } else { 1.0 }, if sel { nebula::accent() } else { nebula::border() }), egui::StrokeKind::Inside);
                        p.text(rect.center() - egui::vec2(0.0, 8.0), egui::Align2::CENTER_CENTER, (i + 1).to_string(), egui::FontId::proportional(26.0), nebula::text());
                        p.text(rect.center() + egui::vec2(0.0, 14.0), egui::Align2::CENTER_CENTER, format!("{}×{}", r[2], r[3]), egui::FontId::proportional(11.0), nebula::muted());
                        if resp.clicked() {
                            self.add_pick.0 = i;
                        }
                    }
                    ui.add_space(4.0);
                    ui.label(RichText::new(monitors.get(self.add_pick.0).map_or("", |m| m.as_str())).small().color(nebula::muted()));
                } else {
                    for (i, m) in monitors.iter().enumerate() {
                        ui.radio_value(&mut self.add_pick.0, i, m);
                    }
                }
                // FUE-04: una parte de la pantalla = la pantalla entera con recorte (el de cualquier capa)
                let size = capture::monitor_rects().get(self.add_pick.0).map(|r| [r[2].max(1) as u32, r[3].max(1) as u32]);
                let mut on = self.region.is_some();
                if ui.checkbox(&mut on, "Solo una región").on_hover_text("Captura solo un rectángulo de la pantalla (p. ej. un chat o un mapa)").changed() {
                    self.region = on.then(|| size.map_or([0, 0, 640, 360], |[w, h]| [w / 4, h / 4, w / 2, h / 2]));
                }
                if let (Some(r), Some([mw, mh])) = (self.region.as_mut(), size) {
                    egui::Grid::new("region").num_columns(4).spacing([6.0, 4.0]).show(ui, |ui| {
                        ui.label("X");
                        ui.add(egui::DragValue::new(&mut r[0]).range(0..=mw - 1).suffix(" px"));
                        ui.label("Y");
                        ui.add(egui::DragValue::new(&mut r[1]).range(0..=mh - 1).suffix(" px"));
                        ui.end_row();
                        ui.label("Ancho");
                        let (wmax, hmax) = (mw - r[0], mh - r[1]);
                        ui.add(egui::DragValue::new(&mut r[2]).range(1..=wmax).suffix(" px"));
                        ui.label("Alto");
                        ui.add(egui::DragValue::new(&mut r[3]).range(1..=hmax).suffix(" px"));
                        ui.end_row();
                    });
                    (r[2], r[3]) = (r[2].min(mw - r[0]).max(1), r[3].min(mh - r[1]).max(1));
                    ui.label(RichText::new(format!("En píxeles de la pantalla ({mw}×{mh}). Luego se ajusta con el recorte en Propiedades.")).small().color(nebula::muted()));
                }
                (!monitors.is_empty()).then(|| format!("pantalla {}", self.add_pick.0.min(monitors.len() - 1) + 1))
            }
            SrcKind::Ventana => {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.win_filter).hint_text("Buscar ventana…").desired_width(220.0));
                    ui.label(RichText::new("Si el juego está cerrado, aparece solo al abrirlo.").small().color(nebula::muted()));
                });
                ui.add_space(6.0);
                let (windows, hwnds) = {
                    let w = self.lists().1;
                    (w, self.pickers.lock().unwrap().4.clone())
                };
                let filter = self.win_filter.to_lowercase();
                let shown: Vec<&(String, String)> = windows.iter().filter(|(exe, title)| filter.is_empty() || exe.to_lowercase().contains(&filter) || title.to_lowercase().contains(&filter)).collect();
                let mut add_now = false;
                egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
                    if windows.is_empty() {
                        ui.label(RichText::new("Buscando ventanas…").color(nebula::muted()));
                    } else if shown.is_empty() {
                        ui.label(RichText::new("Ninguna ventana coincide").color(nebula::muted()));
                    }
                    // tarjetas con la ventana en vivo (como Alt+Tab): se reconoce el juego de un vistazo
                    let ppp = ui.ctx().pixels_per_point();
                    let px = |r: egui::Rect| [(r.min.x * ppp).round() as i32, (r.min.y * ppp).round() as i32, (r.max.x * ppp).round() as i32, (r.max.y * ppp).round() as i32];
                    let clip = px(ui.clip_rect());
                    let cols = ((ui.available_width() + 8.0) / 152.0).floor().max(1.0) as usize;
                    let tile_w = (ui.available_width() - 8.0 * (cols as f32 - 1.0)) / cols as f32;
                    for chunk in shown.chunks(cols) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            for (exe, title) in chunk {
                                let (rect, resp) = ui.allocate_exact_size(egui::vec2(tile_w, tile_w * 9.0 / 16.0 + 40.0), egui::Sense::click());
                                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, self.add_pick.1 == *exe, format!("{exe} · {title}")));
                                let selected = self.add_pick.1 == *exe;
                                let hover = resp.hovered();
                                let p = ui.painter();
                                p.rect_filled(rect, 8.0, if selected { nebula::accent().gamma_multiply(0.22) } else if hover { nebula::surface().gamma_multiply(1.4) } else { nebula::surface() });
                                if selected {
                                    p.rect_stroke(rect, 8.0, egui::Stroke::new(2.0, nebula::accent()), egui::StrokeKind::Inside);
                                }
                                let img = egui::Rect::from_min_size(rect.min + egui::vec2(6.0, 6.0), egui::vec2(rect.width() - 12.0, tile_w * 9.0 / 16.0 - 6.0));
                                p.rect_filled(img, 4.0, nebula::bg());
                                let hwnd = hwnds.iter().find(|(e, _)| e == exe).map(|(_, h)| *h);
                                // la miniatura la pinta Windows encima: solo si esta tarjeta es lo de arriba (sin menús encima)
                                let on_top = ui.ctx().layer_id_at(img.center()) == Some(ui.layer_id());
                                match hwnd {
                                    Some(h) if on_top => {
                                        self.thumb_req.push((h, px(img.shrink(2.0)), clip));
                                        if !self.thumb_ok.contains(&h) {
                                            p.text(img.center(), egui::Align2::CENTER_CENTER, "Minimizada", egui::FontId::proportional(12.0), nebula::muted());
                                        }
                                    }
                                    _ => {
                                        p.text(img.center(), egui::Align2::CENTER_CENTER, "Sin vista", egui::FontId::proportional(12.0), nebula::muted());
                                    }
                                }
                                let name = exe.strip_suffix(".exe").unwrap_or(exe);
                                let font = egui::FontId::proportional(13.0);
                                let title_line: String = if title.chars().count() > 26 { title.chars().take(25).collect::<String>() + "…" } else { title.clone() };
                                p.text(egui::pos2(rect.min.x + 8.0, img.max.y + 6.0), egui::Align2::LEFT_TOP, name, font, nebula::text());
                                p.text(egui::pos2(rect.min.x + 8.0, img.max.y + 22.0), egui::Align2::LEFT_TOP, title_line, egui::FontId::proportional(11.0), nebula::muted());
                                if resp.clicked() {
                                    self.add_pick.1 = exe.clone();
                                }
                                if resp.double_clicked() {
                                    (self.add_pick.1, add_now) = (exe.clone(), true);
                                }
                            }
                        });
                        ui.add_space(8.0);
                    }
                });
                self.add_now = add_now;
                (!self.add_pick.1.is_empty()).then(|| format!("ventana {}", self.add_pick.1))
            }
            SrcKind::Camara => {
                let list = self.camera_list();
                // la que ya usan otras capas sale como opción solo si hay alguna; si no, se elige de la lista
                let used = s.canvases.iter().flat_map(|c| &c.1).any(|b| pretty(&b.name).0 == "camara");
                if !used && self.cam_pick.is_empty()
                    && let Some(first) = list.first()
                {
                    self.cam_pick = first.clone();
                }
                if list.is_empty() {
                    ui.label(RichText::new("Buscando cámaras… (si no sale, revisa que esté conectada y que Windows deje usarla en Privacidad › Cámara)").color(nebula::muted()));
                }
                for c in &list {
                    ui.radio_value(&mut self.cam_pick, c.clone(), c);
                }
                if used {
                    ui.radio_value(&mut self.cam_pick, String::new(), "La misma que las demás capas");
                }
                ui.label(RichText::new("Las capturadoras HDMI (Elgato y otras UVC) salen aquí como una cámara más. Cada dispositivo se abre una vez; la resolución y los FPS (hasta 1080p60 o lo que dé) se eligen en Propiedades.").small().color(nebula::muted()));
                Some(if self.cam_pick.is_empty() { "webcam".to_string() } else { format!("webcam {}", self.cam_pick) })
            }
            SrcKind::Web => {
                ui.label("Enlace de la página (overlay de tosu, alertas, un chat, cualquier web…)");
                ui.add(egui::TextEdit::singleline(&mut self.web_url).password(true).hint_text("https://…").desired_width(f32::INFINITY));
                ui.label(RichText::new("Se escribe oculto y nunca se muestra entero: suele llevar tu token. La página ocupa el lienzo con fondo transparente.").small().color(nebula::muted()));
                web_link(&self.web_url).map(|url| format!("web {url}"))
            }
            SrcKind::Imagen => {
                ui.horizontal(|ui| {
                    if ui.button("Elegir archivo…").clicked()
                        && let Some(p) = pick_file("Imágenes\0*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.webp\0Todos los archivos\0*.*\0\0")
                    {
                        self.img_path = p;
                    }
                    let name = std::path::Path::new(&self.img_path).file_name().map_or(String::new(), |f| f.to_string_lossy().into_owned());
                    ui.label(RichText::new(if name.is_empty() { "Ningún archivo".into() } else { name }).color(nebula::muted()));
                });
                (!self.img_path.is_empty()).then(|| format!("imagen {}", self.img_path))
            }
            SrcKind::Video => {
                ui.horizontal(|ui| {
                    if ui.button("Elegir archivo…").clicked()
                        && let Some(p) = pick_file("Vídeo y audio\0*.mp4;*.mov;*.mkv;*.webm;*.avi;*.wmv;*.mp3;*.wav;*.m4a;*.aac;*.flac;*.wma\0Todos los archivos\0*.*\0\0")
                    {
                        self.img_path = p;
                    }
                    let name = std::path::Path::new(&self.img_path).file_name().map_or(String::new(), |f| f.to_string_lossy().into_owned());
                    ui.label(RichText::new(if name.is_empty() { "Ningún archivo".into() } else { name }).color(nebula::muted()));
                });
                ui.label(RichText::new("Empieza desde el principio al entrar en su escena y se repite. Suena por «multimedia» en el mezclador. En Propiedades se añaden más archivos (lista de reproducción).").small().color(nebula::muted()));
                (!self.img_path.is_empty()).then(|| format!("video {}", self.img_path))
            }
            SrcKind::Presentacion => {
                if self.slide_secs == 0 {
                    self.slide_secs = 5;
                }
                slide_list_ui(ui, &mut self.slide_paths);
                ui.horizontal(|ui| {
                    ui.label("Cada imagen");
                    ui.add(egui::DragValue::new(&mut self.slide_secs).range(1..=3600).suffix(" s"));
                });
                ui.label(RichText::new("Una carpeta muestra sus imágenes por orden de nombre (y las nuevas que pongas). Orden aleatorio y fundido, en Propiedades.").small().color(nebula::muted()));
                (!self.slide_paths.is_empty()).then(|| format!("pase {} {}", self.slide_secs, self.slide_paths.join("|")))
            }
            SrcKind::Escena => {
                let others: Vec<&String> = s.scenes.iter().filter(|n| **n != s.edit_scene).collect();
                if others.is_empty() {
                    ui.label(RichText::new("Crea antes otra escena con lo que quieras reutilizar (por ejemplo cámara + marco + nombre).").color(nebula::muted()));
                    None
                } else {
                    if !others.contains(&&self.scene_pick) {
                        self.scene_pick = others[0].clone();
                    }
                    egui::ComboBox::from_id_salt("escena-anidada").selected_text(capitalize(&self.scene_pick)).width(220.0).show_ui(ui, |ui| {
                        for n in &others {
                            ui.selectable_value(&mut self.scene_pick, (*n).clone(), capitalize(n));
                        }
                    });
                    ui.label(RichText::new("Se ve la escena entera, con sus cambios al momento: arma una vez tu cámara con marco y nombre y úsala en todas.").small().color(nebula::muted()));
                    Some(format!("escena {}", self.scene_pick))
                }
            }
            SrcKind::Texto => {
                ui.add(egui::TextEdit::singleline(&mut self.text).hint_text("Vuelvo enseguida").desired_width(f32::INFINITY));
                ui.label(RichText::new("La fuente, el tamaño y el color se cambian después en Propiedades.").small().color(nebula::muted()));
                (!self.text.trim().is_empty()).then(|| format!("texto {}", self.text.trim()))
            }
            SrcKind::Color => {
                ui.horizontal(|ui| {
                    ui.label("Color");
                    ui.color_edit_button_srgba(&mut self.color);
                });
                let [r, g, b, a] = self.color.to_srgba_unmultiplied();
                Some(format!("color #{r:02X}{g:02X}{b:02X}{a:02X}"))
            }
        };
        ui.add_space(12.0);
        if s.previews.len() > 1 {
            ui.horizontal(|ui| {
                ui.label("Añadir en");
                let name = |i: usize| if i == usize::MAX { "Todos los lienzos".to_string() } else { s.previews.get(i).map_or(String::new(), |p| capitalize(&p.0)) };
                egui::ComboBox::from_id_salt("anadir-en").selected_text(name(self.add_to)).show_ui(ui, |ui| {
                    for i in (0..s.previews.len()).chain([usize::MAX]) {
                        ui.selectable_value(&mut self.add_to, i, name(i));
                    }
                });
            });
        }
        // SEG-06: una pantalla o ventana nueva en la escena que está al aire sale en directo al instante (notificaciones,
        // contraseñas…): se pide confirmarlo. En modo estudio se añade a la vista previa y no hace falta.
        let risky = matches!(k, SrcKind::Pantalla | SrcKind::Ventana) && s.edit_scene == s.scene && s.dests.iter().any(|d| d.3 && d.2);
        if risky {
            ui.add_space(8.0);
            ui.checkbox(&mut self.confirm_live, RichText::new("Estás en directo: se verá al momento lo que haya en esa pantalla o ventana").color(nebula::YELLOW));
        }
        let mut done = false;
        let allowed = arg.is_some() && (!risky || self.confirm_live);
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Max), |ui| {
            ui.horizontal(|ui| {
                let add_now = std::mem::take(&mut self.add_now) && allowed;
                if (ui.add_enabled(allowed, primary("Añadir", nebula::accent()).min_size(egui::vec2(100.0, 30.0))).clicked() || add_now)
                    && let Some(arg) = &arg
                {
                    let lanes: Vec<usize> = if self.add_to == usize::MAX { (0..s.previews.len()).collect() } else { vec![self.add_to.min(s.previews.len().saturating_sub(1))] };
                    for &l in &lanes {
                        cmds.push(format!("capa-nueva {} {} {arg}", s.edit_scene, s.previews[l].0));
                        // la región: recorte de la pantalla entera (izquierda, arriba, derecha, abajo)
                        if let (SrcKind::Pantalla, Some([x, y, w, h]), Some(r)) = (k, self.region, capture::monitor_rects().get(self.add_pick.0)) {
                            let (mw, mh) = (r[2].max(1) as u32, r[3].max(1) as u32);
                            let n = s.canvases.get(l).map_or(0, |c| c.1.len());
                            cmds.push(format!("recorte {} {} {n} {x} {y} {} {}", s.edit_scene, s.previews[l].0, mw.saturating_sub(x + w), mh.saturating_sub(y + h)));
                        }
                    }
                    // como en OBS: al añadir se abren sus propiedades
                    let l = lanes[0];
                    self.sel = Some((l, s.canvases.get(l).map_or(0, |c| c.1.len())));
                    self.src_lane = l;
                    self.props_open = true;
                    self.props_wait = Some(Instant::now());
                    (self.web_url, self.text, self.img_path, self.slide_paths, self.region, self.win_filter) = Default::default();
                    self.confirm_live = false;
                    done = true;
                }
                if ui.add(egui::Button::new("Cancelar").min_size(egui::vec2(90.0, 30.0))).clicked() {
                    done = true;
                }
            });
        });
        done
    }

    /// Ventana de un destino: estado, clave, prueba, delay y perfil de salida.
    pub(super) fn dest_ui(&mut self, ui: &mut egui::Ui, id: &str, s: &Shared, cmds: &mut Vec<String>) {
        let Some((_, line, _, _, profile, delay)) = s.dests.iter().find(|d| d.0 == id) else {
            if !s.config_dests.iter().any(|d| d.0 == id) {
                ui.label("Ese destino ya no existe.");
                return;
            }
            // recién añadido: el motor lo está preparando; ya se le puede poner la clave y probar
            ui.horizontal(|ui| {
                badge(ui, id);
                ui.label(RichText::new(dest_title(id, &s.previews.iter().map(|p| p.0.as_str()).collect::<Vec<_>>())).size(17.0).strong());
            });
            ui.label(RichText::new("Nuevo: se está preparando. Si no aparece enseguida, mira el log (p. ej. la GPU sin codificadores libres).").small().color(nebula::accent_text()));
            ui.add_space(10.0);
            self.key_section(ui, id, s, cmds);
            ui.add_space(12.0);
            if ui.button("Quitar este destino").clicked() {
                cmds.push(format!("destino-quitar {id}"));
                self.dest_win = None;
            }
            return;
        };
        ui.horizontal(|ui| {
            badge(ui, id);
            ui.label(RichText::new(dest_title(id, &s.previews.iter().map(|p| p.0.as_str()).collect::<Vec<_>>())).size(17.0).strong());
        });
        ui.label(RichText::new(line.replace('→', "»")).small().color(nebula::muted()));
        ui.add_space(10.0);
        // sin clave, lo primero es ponerla: arriba, antes de los ajustes avanzados
        let missing_key = s.keyless.iter().any(|k| k == id);
        if missing_key {
            self.key_section(ui, id, s, cmds);
            ui.add_space(12.0);
        }
        egui::Grid::new("destino").num_columns(2).spacing([12.0, 10.0]).show(ui, |ui| {
            ui.label(RichText::new("Delay").color(nebula::muted()));
            let label = if *delay == 0 { "Sin delay".to_string() } else { format!("{delay} s") };
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("delay").selected_text(label).width(110.0).show_ui(ui, |ui| {
                    for p in DELAY_PRESETS {
                        let text = if p == 0 { "Sin delay".to_string() } else { format!("{p} s") };
                        if ui.selectable_label(*delay == p, text).clicked() && *delay != p {
                            cmds.push(format!("delay {id} {p}"));
                        }
                    }
                })
                .response
                .on_hover_text("Contra el stream sniping. Se puede cambiar en directo: subirlo pausa la emisión lo que añades.");
                ui.add(egui::DragValue::new(&mut self.delay_custom).range(0..=600).suffix(" s"));
                if ui.button("Usar").clicked() {
                    cmds.push(format!("delay {id} {}", self.delay_custom));
                }
            });
            ui.end_row();
            ui.label(RichText::new("Perfil").color(nebula::muted()));
            egui::ComboBox::from_id_salt("perfil").selected_text(profile.as_str()).width(140.0).show_ui(ui, |ui| {
                for &(p, help) in &PROFILES {
                    if ui.selectable_label(profile == p, p).on_hover_text(help).clicked() && profile != p {
                        cmds.push(format!("destino-perfil {id} {p}"));
                        self.profile_note = true;
                    }
                }
            })
            .response
            .on_hover_text("Calidad lista para cada plataforma");
            ui.end_row();
            if let Some(o) = s.dest_opts.iter().find(|o| o.id == id) {
                dest_options(ui, s, o, cmds);
            }
            // DEL-10: perfiles de delay con nombre, para varios destinos a la vez
            ui.label(RichText::new("Perfil de delay").color(nebula::muted()));
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("perfil-delay").selected_text(s.delay_profiles.iter().find(|p| p.1 == *delay).map_or("—", |p| p.0.as_str())).width(120.0).show_ui(ui, |ui| {
                    if s.delay_profiles.is_empty() {
                        ui.label(RichText::new("Guarda uno con el delay de ahora").small().color(nebula::muted()));
                    }
                    for (name, secs) in &s.delay_profiles {
                        if ui.selectable_label(*secs == *delay, format!("{name} ({secs} s)")).clicked() {
                            cmds.push(format!("delay-perfil aplicar {id} {name}"));
                        }
                    }
                });
                ui.add(egui::TextEdit::singleline(&mut self.delay_name).hint_text("Torneo 120 s").desired_width(100.0));
                let name = self.delay_name.trim().to_string();
                if ui.add_enabled(!name.is_empty(), egui::Button::new("Guardar")).on_hover_text("Guarda el delay de ahora con ese nombre").clicked() {
                    cmds.push(format!("delay-perfil guardar {delay} {name}"));
                    self.delay_name.clear();
                }
                if let Some((name, _)) = s.delay_profiles.iter().find(|p| p.1 == *delay)
                    && ui.button("A todas").on_hover_text(format!("Pone «{name}» en todas las emisiones")).clicked()
                {
                    cmds.push(format!("delay-perfil aplicar todo {name}"));
                }
            });
            ui.end_row();
        });
        if self.profile_note {
            ui.label(RichText::new("Perfil guardado: ya está aplicado (si emitía, se reconecta con él en un segundo).").small().color(nebula::accent_text()));
        }
        // EST-10: lo que sale aquí con la escena al aire, para comprobarlo antes de emitir
        if let Some((_, video, audio)) = s.dest_check.iter().find(|d| d.0 == id) {
            ui.add_space(12.0);
            heading(ui, &format!("Qué sale ahora (escena {})", capitalize(&s.scene)));
            let list = |v: &[String]| if v.is_empty() { "nada".to_string() } else { v.join(", ") };
            ui.label(RichText::new(format!("Imagen: {}", list(video))).small()).on_hover_text("Fuentes visibles de su lienzo, de abajo arriba");
            ui.label(RichText::new(format!("Audio: {}", list(audio))).small()).on_hover_text("Fuentes sin silenciar que se oyen en este destino (rutas del mezclador)");
        }
        if !missing_key {
            ui.add_space(12.0);
            self.key_section(ui, id, s, cmds);
        }
        ui.add_space(12.0);
        if s.config_dests.iter().any(|d| d.0 == id) {
            if ui.button("Quitar este destino").on_hover_text("Se quita ya (si emite, se para); Deshacer lo recupera").clicked() {
                cmds.push(format!("destino-quitar {id}"));
                (self.dest_win, self.key_form) = (None, None);
            }
        } else {
            ui.label(RichText::new("Quitado (Deshacer lo recupera).").small().color(nebula::PINK));
        }
    }

    /// Clave de emisión de un destino, con «Probar conexión» y su resultado.
    fn key_section(&mut self, ui: &mut egui::Ui, id: &str, s: &Shared, cmds: &mut Vec<String>) {
        heading(ui, "Clave de emisión");
        // dónde la da cada plataforma (las demás cambian la página a menudo: se deja sin enlace)
        let page = match platform_of(id) {
            Some("twitch") => Some(("Copia tu clave en el panel de Twitch", "https://dashboard.twitch.tv/settings/stream")),
            Some("youtube") => Some(("Copia tu clave en YouTube Studio (Emitir en directo)", "https://www.youtube.com/live_dashboard")),
            _ => None,
        };
        if let Some((text, url)) = page {
            ui.hyperlink_to(RichText::new(format!("{text} ↗")).small(), url);
        }
        if self.key_form.as_ref().is_none_or(|f| f.0 != id) {
            self.key_form = Some((id.to_string(), ingest(id).unwrap_or_default().to_string(), String::new()));
        }
        self.key_ui(ui, cmds);
        if !self.key_msg.is_empty() {
            ui.label(RichText::new(&self.key_msg).small());
        }
        ui.add_space(8.0);
        if ui.button("Probar conexión").on_hover_text("Conecta unos segundos sin enviar vídeo para comprobar servidor y clave; no te pone en directo").clicked() {
            cmds.push(format!("probar {id}"));
        }
        if let Some((_, msg)) = s.tests.iter().find(|(d, _)| d == id) {
            ui.label(RichText::new(msg).small().color(if msg.starts_with('✓') { nebula::GREEN } else { nebula::PINK }));
        }
    }

    /// Ventana de Ajustes: secciones a la izquierda y su contenido a la derecha.
    pub(super) fn settings_ui(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
        egui::Panel::left("ajustes-nav").resizable(false).exact_size(160.0).frame(egui::Frame::new()).show(ui, |ui| {
            for (i, name) in SETTINGS.iter().enumerate() {
                if row(ui, 32.0, self.settings_tab == i, egui::Sense::click(), |ui| {
                    ui.label(*name);
                })
                .clicked()
                {
                    self.settings_tab = i;
                }
            }
        });
        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin { left: 20, ..Default::default() })).show(ui, |ui| {
            ui.label(RichText::new(SETTINGS[self.settings_tab]).size(18.0).strong());
            ui.add_space(10.0);
            egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| match self.settings_tab {
                0 => self.general_ui(ui, s, cmds),
                1 => self.video_ui(ui, s, cmds),
                2 => {
                    heading(ui, "Adelanto del audio");
                    ui.horizontal(|ui| {
                        let v = self.lead_edit.get_or_insert(s.audio_lead_ms);
                        ui.add(egui::DragValue::new(v).range(0..=msa_core::MAX_AUDIO_LEAD_MS).suffix(" ms"));
                        if ui.add_enabled(*v != s.audio_lead_ms, egui::Button::new("Usar")).clicked() {
                            cmds.push(format!("adelanto-audio {v}"));
                            self.lead_edit = None;
                        }
                    });
                    ui.label(RichText::new("Cuánto se adelanta el sonido para ir a la par que la imagen (40 ms por defecto). Si en tus grabaciones el sonido llega tarde, súbelo; si llega antes, bájalo. Se aplica al iniciar cada emisión o grabación.").small().color(nebula::muted()));
                    ui.add_space(10.0);
                    ui.label(RichText::new("Lo mismo que el engranaje de cada fuente en el mezclador.").small().color(nebula::muted()));
                    ui.add_space(6.0);
                    for a in &s.audio {
                        egui::Frame::new().fill(nebula::surface()).corner_radius(8).inner_margin(12).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            audio_menu(ui, s, a, &mut self.aux, cmds);
                        });
                        ui.add_space(8.0);
                    }
                }
                3 => self.style_ui(ui),
                4 => self.hotkeys_ui(ui, s, cmds),
                5 => self.automations_ui(ui, s, cmds),
                6 => self.remote_ui(ui),
                7 => self.panels_ui(ui),
                _ => {
                    for l in &s.status {
                        ui.monospace(l);
                    }
                    ui.add_space(8.0);
                    heading(ui, "Últimos 10 minutos");
                    let samples: Vec<crate::stats::Sample> = {
                        let h = crate::stats::HISTORY.lock().unwrap();
                        h.iter().skip(h.len().saturating_sub(120)).cloned().collect()
                    };
                    stats_graph(ui, &samples, s.fps.1);
                    ui.horizontal(|ui| {
                        if ui.button("Exportar informe").on_hover_text("La última hora en CSV y un resumen con medias y picos, en la carpeta de logs").clicked() {
                            std::thread::spawn(|| match crate::stats::export_report() {
                                Ok(path) => {
                                    log::info!("Informe guardado en {}", path.display());
                                    let _ = std::process::Command::new("explorer").arg(format!("/select,{}", path.display())).spawn();
                                }
                                Err(e) => log::warn!("no se pudo guardar el informe: {e}"),
                            });
                        }
                        let busy = s.impact.as_deref().is_some_and(|m| m.starts_with("Midiendo"));
                        if ui.add_enabled(!busy, egui::Button::new("Medir impacto (30 s)")).on_hover_text("Con el juego abierto y en movimiento: FPS del juego sin vista previa ni codificación, con vista previa y codificando (sin emitir)").clicked() {
                            cmds.push("medir-impacto".into());
                        }
                    });
                    if let Some(m) = &s.impact {
                        ui.label(RichText::new(m).color(nebula::cyan()));
                    }
                    ui.add_space(8.0);
                    heading(ui, "Log");
                    egui::Frame::new().fill(nebula::bg()).corner_radius(6).inner_margin(8).show(ui, |ui| {
                        egui::ScrollArea::vertical().id_salt("log").max_height(360.0).stick_to_bottom(true).auto_shrink([false, true]).show(ui, |ui| {
                            for l in crate::diag::LOG_TAIL.lock().unwrap().iter() {
                                let t = RichText::new(l).monospace().small();
                                ui.label(if l.starts_with("error") { t.color(Color32::LIGHT_RED) } else if l.starts_with("aviso") { t.color(nebula::YELLOW) } else { t });
                            }
                        });
                    });
                }
            });
        });
    }

    pub(super) fn general_ui(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
        // lo de cada día arriba; lo de ayuda y mantenimiento, al final
        heading(ui, "Transición entre escenas");
        transition_combo(ui, s, 200.0, cmds);
        self.transition_params(ui, s, cmds);
        ui.add_space(4.0);
        if self.trans.is_none_or(|t| t.1.elapsed() > Duration::from_millis(600)) {
            self.trans = Some((s.transition_ms, Instant::now() - Duration::from_secs(1)));
        }
        let t = self.trans.as_mut().unwrap();
        let kind = if t.0 == 0 { "corte" } else { "fundido" };
        let r = ui.add(Slider::new(&mut t.0, 0..=2000).step_by(50.0).suffix(" ms").text(kind));
        if r.changed() || r.dragged() {
            t.1 = Instant::now();
        }
        if (r.drag_stopped() || (r.changed() && !r.dragged())) && t.0 != s.transition_ms {
            cmds.push(format!("transicion {}", t.0));
        }
        ui.add_space(14.0);
        heading(ui, "Grabación");
        let mut with = s.record_with_stream;
        if ui.checkbox(&mut with, "Grabar también al iniciar la transmisión").on_hover_text("«Iniciar transmisión» inicia las grabaciones y «Detener transmisión» las para").changed() {
            cmds.push(format!("grabar-con-directo {}", if with { "si" } else { "no" }));
        }
        // códec de cada grabación .mkv (SAL-07/08): HEVC y AV1 si la GPU los codifica
        for o in s.dest_opts.iter().filter(|o| o.other_codecs && !s.dests.iter().any(|d| d.0 == o.id && d.3)) {
            ui.horizontal(|ui| {
                ui.label(format!("Códec de «{}»", o.id));
                egui::ComboBox::from_id_salt(("codec-grab", &o.id)).selected_text(o.codec.label()).show_ui(ui, |ui| {
                    for c in msa_core::VideoCodec::ALL {
                        if ui.add_enabled(s.codecs.contains(&c), egui::Button::selectable(o.codec == c, c.label())).on_disabled_hover_text("Esta GPU no tiene codificador por hardware de ese códec").clicked() && o.codec != c {
                            cmds.push(format!("destino-opcion {} codec {}", o.id, c.name()));
                        }
                    }
                });
            });
        }
        for (id, minutes, mb) in &s.rec_split {
            let v = self.split_edit.entry(id.clone()).or_insert((*minutes, *mb));
            ui.horizontal(|ui| {
                ui.label(format!("Dividir «{id}» cada"));
                ui.add(egui::DragValue::new(&mut v.0).range(0..=msa_core::MAX_SPLIT_MINUTES).suffix(" min"));
                ui.label("o");
                ui.add(egui::DragValue::new(&mut v.1).range(0..=*msa_core::SPLIT_MB.end()).speed(10.0).suffix(" MB"));
                if ui.add_enabled(*v != (*minutes, *mb), egui::Button::new("Usar")).on_hover_text("0 = sin dividir. Se aplica al iniciar la grabación; cada parte empieza en un fotograma clave").clicked() {
                    cmds.push(format!("dividir {id} {} {}", v.0, v.1));
                }
            });
        }
        ui.horizontal(|ui| {
            if ui.button("Convertir MKV a MP4…").on_hover_text("Copia una grabación .mkv a .mp4 al lado, sin recodificar (rápido, misma calidad)").clicked()
                && let Some(p) = pick_file("Grabaciones MKV\0*.mkv\0\0")
            {
                cmds.push(format!("remux {p}"));
            }
        });
        ui.label(RichText::new("Pausar, reanudar y «marcador <texto>» también van con atajo (Ajustes › Atajos).").small().color(nebula::muted()));
        ui.add_space(14.0);
        heading(ui, "Escena de respaldo");
        let shown = s.fallback_scene.as_deref().map_or("Ninguna".to_string(), capitalize);
        egui::ComboBox::from_id_salt("respaldo").selected_text(shown).width(200.0).show_ui(ui, |ui| {
            if ui.selectable_label(s.fallback_scene.is_none(), "Ninguna").clicked() && s.fallback_scene.is_some() {
                cmds.push("respaldo quitar".into());
            }
            for sc in &s.scenes {
                if ui.selectable_label(s.fallback_scene.as_ref() == Some(sc), capitalize(sc)).clicked() {
                    cmds.push(format!("respaldo {sc}"));
                }
            }
        });
        ui.label(RichText::new("En directo, si el juego o la ventana capturada desaparece 3 s, se pasa a esta escena (p. ej. «Vuelvo enseguida») y se vuelve sola cuando regresa.").small().color(nebula::muted()));
        ui.add_space(14.0);
        heading(ui, "Colección de escenas");
        if let Some(current) = s.collections.first() {
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("coleccion").selected_text(current.as_str()).width(160.0).show_ui(ui, |ui| {
                    for c in &s.collections[1..] {
                        if ui.selectable_label(false, c).clicked() {
                            cmds.push(format!("coleccion {c}"));
                        }
                    }
                });
                ui.add(egui::TextEdit::singleline(&mut self.name).hint_text("nombre").desired_width(140.0));
                let name = self.name.trim().replace(char::is_whitespace, "-");
                if ui.add_enabled(!name.is_empty(), egui::Button::new("Nueva (copia)")).clicked() {
                    cmds.push(format!("coleccion-nueva {name}"));
                    self.name.clear();
                }
                if ui.add_enabled(!name.is_empty(), egui::Button::new("Renombrar")).clicked() {
                    cmds.push(format!("coleccion-renombrar {name}"));
                    self.name.clear();
                }
            });
            for c in &s.collections[1..] {
                if ui.small_button(format!("Borrar «{c}»")).clicked() {
                    cmds.push(format!("coleccion-borrar {c}"));
                }
            }
            ui.label(RichText::new("Cada colección guarda sus escenas y fuentes.").small().color(nebula::muted()));
            ui.horizontal(|ui| {
                if ui.button("Importar de OBS…").on_hover_text("Una colección de escenas de OBS (%APPDATA%\\obs-studio\\basic\\scenes); entra como colección nueva").clicked()
                    && let Some(p) = pick_file("Colecciones de OBS\0*.json\0\0")
                {
                    cmds.push(format!("importar-obs {p}"));
                }
                if ui.button("Exportar colección…").on_hover_text("Un .bolcol y una carpeta con sus imágenes y vídeos, para compartir: sin destinos, claves ni tokens de las páginas").clicked()
                    && let Some(p) = save_file("Colecciones de Black Orbit\0*.bolcol\0\0", "", "bolcol")
                {
                    cmds.push(format!("coleccion-exportar {p}"));
                }
                if ui.button("Importar colección…").clicked()
                    && let Some(p) = pick_file("Colecciones de Black Orbit\0*.bolcol\0\0")
                {
                    cmds.push(format!("coleccion-importar {p}"));
                }
            });
        }
        ui.add_space(14.0);
        heading(ui, "Asistente de configuración");
        if ui.button("Abrir el asistente").on_hover_text("Mira tu equipo y tu conexión y recomienda FPS y calidad de cada emisión").clicked() {
            self.open_wizard();
        }
        ui.add_space(14.0);
        heading(ui, "Actualizaciones");
        if let Some(tag) = crate::update::NEWER.lock().unwrap().clone() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Hay una versión nueva: {tag}")).color(nebula::YELLOW));
                if ui.button("Descargar").clicked() {
                    let _ = std::process::Command::new("explorer").arg(crate::update::RELEASES_URL).spawn();
                }
            });
        }
        let mut check = !self.no_updates;
        if ui.checkbox(&mut check, "Buscar versiones nuevas al abrir").on_hover_text("Pregunta a GitHub por la última versión publicada; no se envía nada tuyo. La app no tiene telemetría (SEG-09).").changed() {
            self.no_updates = !check;
        }
        ui.add_space(14.0);
        heading(ui, "Diagnóstico");
        ui.horizontal(|ui| {
            if ui.button("Crear paquete de diagnóstico").on_hover_text("Equipo, codificadores, configuración y logs, sin claves: para pedir ayuda (NEW-01)").clicked() {
                // en otro hilo: lista codificadores y lee el log, y la ventana no debe congelarse
                std::thread::spawn(|| match crate::diag::write_report(crate::CONFIG_FILE) {
                    Ok(path) => {
                        log::info!("Diagnóstico guardado en {} (sin claves; revísalo antes de enviarlo)", path.display());
                        let _ = std::process::Command::new("explorer").arg(format!("/select,{}", path.display())).spawn();
                    }
                    Err(e) => log::warn!("no se pudo crear el diagnóstico: {e}"),
                });
            }
            if ui.button("Abrir carpeta de logs").clicked() {
                let _ = std::process::Command::new("explorer").arg(std::env::current_dir().unwrap_or_default().join("logs")).spawn();
            }
        });
    }

    pub(super) fn video_ui(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
        heading(ui, "Fotogramas por segundo");
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("fps").selected_text(format!("{} FPS", s.fps.0)).show_ui(ui, |ui| {
                for f in [30, 60, 120, 144, 165, 180, 240] {
                    if ui.selectable_label(s.fps.0 == f, format!("{f} FPS")).clicked() && s.fps.0 != f {
                        cmds.push(format!("fps {f}"));
                    }
                }
            });
            if self.fps_custom == 0 {
                self.fps_custom = s.fps.0;
            }
            ui.add(egui::DragValue::new(&mut self.fps_custom).range(1..=240).suffix(" FPS"));
            if ui.button("Usar").clicked() && self.fps_custom != s.fps.0 {
                cmds.push(format!("fps {}", self.fps_custom));
            }
        });
        ui.label(RichText::new("De los lienzos y de las emisiones que no piden menos. Más de 60 solo se nota si el juego y tu monitor llegan; súbele el bitrate al destino.").small().color(nebula::muted()));
        if s.fps.0 != s.fps.1 {
            ui.label(RichText::new(format!("Ahora a {} FPS: los {} se aplican con «Aplicar ahora»", s.fps.1, s.fps.0)).small().color(nebula::PINK));
            let busy = s.dests.iter().any(|d| d.2);
            if ui.add_enabled(!busy, egui::Button::new("Aplicar ahora")).on_hover_text("Reinicia el motor en un segundo, sin cerrar la ventana").on_disabled_hover_text("Para antes las emisiones y grabaciones").clicked() {
                cmds.push("reiniciar-motor".into());
            }
        }
        ui.add_space(14.0);
        heading(ui, "Rendimiento");
        let label = |p: msa_core::PerfProfile| match p {
            msa_core::PerfProfile::Rendimiento => "Máximo rendimiento del juego",
            msa_core::PerfProfile::Equilibrado => "Equilibrado",
            msa_core::PerfProfile::Calidad => "Máxima calidad",
        };
        egui::ComboBox::from_id_salt("perfil-rendimiento").selected_text(label(s.profile)).width(240.0).show_ui(ui, |ui| {
            for p in msa_core::PerfProfile::ALL {
                if ui.selectable_label(s.profile == p, label(p)).clicked() && s.profile != p {
                    cmds.push(format!("rendimiento {}", p.name()));
                }
            }
        });
        ui.label(RichText::new("Máximo rendimiento: vista previa a 30 FPS, escalado rápido y grabaciones más ligeras. Máxima calidad: escalado de calidad y grabaciones con más bitrate. La vista previa cambia al momento; el escalado y la grabación, al reiniciar el motor.").small().color(nebula::muted()));
        if s.degraded > 0 {
            ui.label(RichText::new(if s.degraded == 1 { "Sobrecarga: la vista previa va a 10 FPS hasta que pase" } else { "Sobrecarga: vista previa apagada hasta que pase" }).small().color(nebula::PINK));
        }
        ui.add_space(14.0);
        heading(ui, "Resolución de los lienzos");
        for (id, size) in &s.canvas_cfg {
            let running = s.previews.iter().position(|p| p.0 == *id).and_then(|i| s.canvases.get(i)).map(|c| c.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(capitalize(id)).strong());
                let presets: &[(u32, u32)] = if size.1 > size.0 { &[(1080, 1920), (720, 1280), (1440, 2560)] } else { &[(1920, 1080), (1280, 720), (2560, 1440), (1600, 900)] };
                egui::ComboBox::from_id_salt(("lienzo", id)).selected_text(format!("{}×{}", size.0, size.1)).show_ui(ui, |ui| {
                    for &(w, h) in presets {
                        if ui.selectable_label(*size == (w, h), format!("{w}×{h}")).clicked() && *size != (w, h) {
                            cmds.push(format!("lienzo {id} {w}x{h}"));
                        }
                    }
                });
                if running.is_some_and(|r| r != *size) {
                    ui.label(RichText::new(format!("ahora {}×{}", running.unwrap().0, running.unwrap().1)).small().color(nebula::PINK));
                }
            });
        }
        ui.label(RichText::new("Las fuentes no se reescalan (usa «Llenar lienzo» en cada una). Para emitir a menos calidad en un PC modesto es mejor bajar la resolución de cada destino.").small().color(nebula::muted()));
        if s.canvas_cfg.iter().any(|(id, size)| s.previews.iter().position(|p| p.0 == *id).and_then(|i| s.canvases.get(i)).is_some_and(|c| c.0 != *size)) {
            let busy = s.dests.iter().any(|d| d.2);
            if ui.add_enabled(!busy, egui::Button::new("Aplicar la resolución ahora")).on_disabled_hover_text("Para antes las emisiones y grabaciones").clicked() {
                cmds.push("reiniciar-motor".into());
            }
        }
        ui.add_space(14.0);
        heading(ui, "Límite de subida");
        ui.horizontal(|ui| {
            if self.upload_edit == 0 {
                self.upload_edit = s.upload_kbps;
            }
            ui.add(egui::DragValue::new(&mut self.upload_edit).range(0..=1_000_000).speed(50.0).suffix(" kbps"));
            if ui.add_enabled(self.upload_edit != s.upload_kbps, egui::Button::new("Usar")).clicked() {
                cmds.push(format!("subida {}", self.upload_edit));
            }
            if s.upload_kbps > 0 && ui.button("Sin límite").clicked() {
                self.upload_edit = 0;
                cmds.push("subida 0".into());
            }
        });
        ui.label(RichText::new("0 = sin límite. Si la suma de las emisiones (vídeo y audio) lo pasa, se baja antes el bitrate de las de menos prioridad (en la ventana de cada destino). Pon algo menos de lo que da tu conexión.").small().color(nebula::muted()));
        ui.add_space(14.0);
        heading(ui, "Vista previa");
        let mut on = !s.preview_off;
        if ui.checkbox(&mut on, "Mostrar la vista previa").on_hover_text("Apagada no gasta GPU ni CPU en copiar la imagen; la emisión sigue igual").changed() {
            cmds.push(format!("vista-previa {}", if on { "si" } else { "no" }));
        }
        ui.label(RichText::new("Con el juego delante y la app sin verse, se pausa sola (modo gaming).").small().color(nebula::muted()));
    }

    /// Carga la contraseña del control remoto (o crea una); si no se puede, lo deja apagado.
    pub(super) fn set_remote_password(&mut self, regenerate: bool) {
        match crate::remote::password(regenerate) {
            Ok(p) => (self.remote_pw, self.remote_err) = (p, None),
            Err(e) => (self.remote_on, self.remote_err) = (false, Some(e)),
        }
    }

    pub(super) fn remote_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Controla la app desde un Stream Deck, un bot o el móvil: un servidor WebSocket con contraseña. Desde fuera solo se puede cambiar de escena, emitir, grabar, silenciar y guardar el replay; nunca tocar destinos ni claves. Protocolo: docs/control-remoto.md.").small().color(nebula::muted()));
        ui.add_space(8.0);
        if ui.checkbox(&mut self.remote_on, "Activar el control remoto").changed() && self.remote_on {
            self.set_remote_password(false);
        }
        ui.add_enabled_ui(self.remote_on, |ui| {
            ui.horizontal(|ui| {
                ui.label("Puerto");
                ui.add(egui::DragValue::new(&mut self.remote_port).range(1024..=65535));
            });
            ui.checkbox(&mut self.remote_lan, "Permitir desde la red local").on_hover_text("Escucha en todas las redes de este PC (0.0.0.0) y no solo en 127.0.0.1");
            if self.remote_lan {
                ui.label(RichText::new("Cualquier aparato de tu red (o de la wifi en la que estés) puede intentar entrar: solo lo para la contraseña, y lo que se manda no va cifrado. Úsalo solo en redes de confianza; Windows puede pedir permiso en el firewall.").small().color(nebula::YELLOW));
            }
            ui.horizontal(|ui| {
                ui.label("Contraseña");
                let shown = if self.remote_show_pw { self.remote_pw.clone() } else { "•".repeat(self.remote_pw.chars().count()) };
                ui.label(RichText::new(shown).monospace());
                ui.toggle_value(&mut self.remote_show_pw, "Mostrar");
                if ui.button("Copiar").clicked() {
                    ui.ctx().copy_text(self.remote_pw.clone());
                }
                if ui.button("Generar otra").on_hover_text("Las conexiones abiertas se cierran y habrá que escribir la nueva").clicked() {
                    self.set_remote_password(true);
                }
            });
            ui.add_space(10.0);
            heading(ui, "Desde el móvil");
            let port = self.remote_port;
            if self.remote_lan {
                let ip = self.lan_ip.get_or_insert_with(crate::remote::lan_ip);
                ui.label(format!("Con el móvil en la misma wifi, abre http://{ip}:{port} en su navegador y escribe la contraseña: tendrás botones de escenas, emitir, grabar, silenciar y replay."));
            } else {
                ui.label(format!("Ahora solo acepta conexiones de este PC (ws://127.0.0.1:{port}). Para usarlo desde el móvil activa «Permitir desde la red local»."));
            }
        });
        if let Some(e) = &self.remote_err {
            ui.label(RichText::new(e).small().color(nebula::PINK));
        }
    }

    /// Abre la ventana del panel `i` (si no lo está ya).
    pub(super) fn open_panel(&mut self, i: usize) {
        let Some(p) = self.web_panels.get_mut(i) else { return };
        if self.open_panels.iter().any(|o| o.0 == p.name) {
            return;
        }
        // guardado en un monitor que ya no está: vuelve al principal
        p.rect = on_screen(p.rect, &capture::monitor_rects());
        match web::Panel::open(&p.name, &p.url, p.rect) {
            Ok(h) => {
                p.open = true;
                self.open_panels.push((p.name.clone(), h));
            }
            Err(e) => log::warn!("no se pudo abrir el panel «{}»: {e}", p.name),
        }
    }

    /// Recoge la posición de los paneles abiertos y quita los que el usuario cerró.
    pub(super) fn sync_panels(&mut self) {
        let panels = &mut self.web_panels;
        self.open_panels.retain(|(name, h)| {
            if let Some(p) = panels.iter_mut().find(|p| &p.name == name) {
                p.rect = h.rect();
                p.open &= !h.closed();
            }
            !h.closed()
        });
    }

    pub(super) fn panels_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Páginas en su propia ventana, para usarlas con el ratón: la actividad de Streamlabs o StreamElements, un chat, una encuesta… Sin descargas, ventanas emergentes ni permisos (cámara, micrófono…). Se recuerdan su tamaño y su posición.").small().color(nebula::muted()));
        ui.add_space(8.0);
        let (mut toggle, mut remove) = (None, None);
        for (i, p) in self.web_panels.iter().enumerate() {
            // solo el dominio: la dirección de estos paneles suele llevar un token
            let host = p.url.split_once("://").map_or("", |(_, r)| r).split(['/', '?', '#']).next().unwrap_or("");
            let open = self.open_panels.iter().any(|o| o.0 == p.name);
            ui.horizontal(|ui| {
                ui.label(RichText::new(&p.name).strong());
                ui.label(RichText::new(host).small().color(nebula::muted()));
                if ui.button(if open { "Cerrar" } else { "Abrir" }).clicked() {
                    toggle = Some(i);
                }
                if ui.small_button("Quitar").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = toggle {
            let name = self.web_panels[i].name.clone();
            match self.open_panels.iter().position(|o| o.0 == name) {
                Some(j) => {
                    let (_, h) = self.open_panels.remove(j);
                    self.web_panels[i].rect = h.rect();
                    self.web_panels[i].open = false;
                }
                None => self.open_panel(i),
            }
        }
        if let Some(i) = remove {
            let name = self.web_panels.remove(i).name;
            self.open_panels.retain(|o| o.0 != name);
        }
        ui.add_space(10.0);
        heading(ui, "Añadir panel web");
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.panel_name).hint_text("nombre").desired_width(140.0));
            // oculta: si se está emitiendo la pantalla, el token de la URL no sale en directo
            ui.add(egui::TextEdit::singleline(&mut self.panel_url).hint_text("https://…").password(true).desired_width(280.0));
        });
        let name = self.panel_name.trim().to_string();
        let url = self.panel_url.trim().to_string();
        let ok = !name.is_empty() && !self.web_panels.iter().any(|p| p.name == name) && (url.starts_with("https://") || url.starts_with("http://"));
        if ui.add_enabled(ok, egui::Button::new("Añadir panel web")).on_disabled_hover_text("Pon un nombre que no exista y una dirección http(s)://").clicked() {
            self.web_panels.push(WebPanel { name, url, rect: [0; 4], open: false });
            (self.panel_name, self.panel_url) = (String::new(), String::new());
            self.open_panel(self.web_panels.len() - 1);
        }
    }

    pub(super) fn style_ui(&mut self, ui: &mut egui::Ui) {
        heading(ui, "Tema");
        ui.horizontal_wrapped(|ui| {
            for (i, t) in nebula::THEMES.iter().enumerate() {
                let (r, resp) = ui.allocate_exact_size(egui::vec2(96.0, 44.0), egui::Sense::click());
                nebula::set_theme(i);
                let (bg, panel, glow, text) = (nebula::bg(), nebula::surface(), nebula::cyan(), nebula::muted());
                nebula::set_theme(self.theme);
                let a = Color32::from_rgb(t.accent[0], t.accent[1], t.accent[2]);
                let p = ui.painter();
                p.rect_filled(r, 8.0, bg);
                p.rect_filled(r.shrink2(egui::vec2(8.0, 10.0)).translate(egui::vec2(0.0, 6.0)), 4.0, panel);
                p.circle_filled(r.left_top() + egui::vec2(14.0, 12.0), 4.0, a);
                p.circle_filled(r.left_top() + egui::vec2(26.0, 12.0), 4.0, glow);
                p.text(r.center() + egui::vec2(0.0, 6.0), egui::Align2::CENTER_CENTER, t.name, egui::FontId::proportional(11.0), text);
                let sel = i == self.theme;
                p.rect_stroke(r, 8.0, egui::Stroke::new(if sel { 1.5 } else { 1.0 }, if sel { Color32::WHITE } else { nebula::border() }), egui::StrokeKind::Inside);
                if resp.on_hover_text(format!("Tema {} de blackmoderm.netlify.app", t.name)).clicked() {
                    (self.theme, self.accent) = (i, t.accent);
                    apply_theme(ui.ctx(), i, t.accent);
                }
            }
        });
        ui.add_space(10.0);
        heading(ui, "Color de acento");
        let mut pick = None;
        ui.horizontal_wrapped(|ui| {
            for (name, c) in ACCENTS {
                let (r, resp) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::click());
                ui.painter().circle_filled(r.center(), 11.0, Color32::from_rgb(c[0], c[1], c[2]));
                if c == self.accent {
                    ui.painter().circle_stroke(r.center(), 13.0, egui::Stroke::new(1.5, Color32::WHITE));
                }
                if resp.on_hover_text(name).clicked() {
                    pick = Some(c);
                }
            }
            let mut c = Color32::from_rgb(self.accent[0], self.accent[1], self.accent[2]);
            if ui.color_edit_button_srgba(&mut c).on_hover_text("Otro color").changed() {
                pick = Some([c.r(), c.g(), c.b()]);
            }
        });
        if let Some(c) = pick {
            self.accent = c;
            apply_theme(ui.ctx(), self.theme, c);
        }
        ui.label(RichText::new("Botones, deslizadores, interruptores y lo seleccionado.").small().color(nebula::muted()));
    }

    /// Atajos globales (funcionan con el juego delante) y teclas de la app.
    /// Automatizaciones (MAC-01): las que hay (encender, editar, borrar) y un formulario sin escribir comandos.
    pub(super) fn automations_ui(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
        ui.label(RichText::new("Cuando pasa algo, la app hace una lista de cosas por ti. Por ejemplo: al abrir osu! cambia a la escena «jugando».").small().color(nebula::muted()));
        ui.add_space(8.0);
        for a in &s.automations {
            egui::Frame::new().fill(nebula::surface()).corner_radius(8).inner_margin(10).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let mut on = a.enabled;
                    if ui.checkbox(&mut on, RichText::new(&a.name).strong()).on_hover_text("Encendida o apagada").changed() {
                        cmds.push(format!("auto-activar {} {}", a.name, if on { "si" } else { "no" }));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icon_button(ui, Icon::Trash, nebula::muted(), "Borrar (Deshacer la recupera)").clicked() {
                            cmds.push(format!("auto-quitar {}", a.name));
                        }
                        if ui.small_button("Editar").clicked() {
                            self.auto_form = AutoForm::from(a);
                        }
                    });
                });
                let cond = a.conditions.as_ref().map_or(String::new(), |c| format!(" (si {})", c.text()));
                ui.label(RichText::new(format!("{}{cond}: {}", auto_when_label(&a.when), a.actions.join(" · "))).small().color(nebula::muted()));
            });
            ui.add_space(6.0);
        }
        ui.horizontal(|ui| {
            // MAC-11: compartirlas entre equipos o con amigos
            if ui.add_enabled(!s.automations.is_empty(), egui::Button::new("Exportar…")).on_hover_text("Guarda todas en un archivo .json").clicked()
                && let Some(p) = save_file("Automatizaciones\0*.json\0\0", "automatizaciones.json", "json")
            {
                match std::fs::write(&p, msa_core::automations_to_json(&s.automations)) {
                    Ok(()) => log::info!("Automatizaciones exportadas a {p}"),
                    Err(e) => log::warn!("no se pudo escribir {p}: {e}"),
                }
            }
            if ui.button("Importar…").on_hover_text("Añade las de un archivo .json; una con el mismo nombre reemplaza a la de aquí (Deshacer lo revierte)").clicked()
                && let Some(p) = pick_file("Automatizaciones\0*.json\0\0")
            {
                cmds.push(format!("auto-importar {p}"));
            }
        });
        ui.add_space(8.0);
        heading(ui, "Nueva automatización (con el mismo nombre, se reemplaza)");
        let apps: Vec<String> = {
            let mut v: Vec<String> = self.lists().1.into_iter().map(|w| w.0).collect();
            v.sort_by_key(|a| a.to_lowercase());
            v.dedup();
            v
        };
        let f = &mut self.auto_form;
        if f.minutes == 0 {
            (f.minutes, f.percent, f.secs) = (30, 90, 10);
        }
        egui::Grid::new("auto-form").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Nombre");
            ui.add(egui::TextEdit::singleline(&mut f.name).hint_text("p. ej. osu").desired_width(220.0));
            ui.end_row();
            ui.label("Cuándo");
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("auto-cuando").selected_text(AUTO_WHEN[f.when].0).width(220.0).show_ui(ui, |ui| {
                    for (i, (label, _)) in AUTO_WHEN.iter().enumerate() {
                        ui.selectable_value(&mut f.when, i, *label);
                    }
                });
                if f.when <= 2 {
                    egui::ComboBox::from_id_salt("auto-app").selected_text(if f.app.is_empty() { "elige programa…" } else { f.app.as_str() }).width(180.0).show_ui(ui, |ui| {
                        for a in &apps {
                            ui.selectable_value(&mut f.app, a.clone(), a);
                        }
                    });
                    ui.add(egui::TextEdit::singleline(&mut f.app).hint_text("o escríbelo: osu!.exe").desired_width(140.0));
                } else if f.when == 5 {
                    ui.add(egui::DragValue::new(&mut f.minutes).range(1..=1440).suffix(" min"));
                } else if (6..=8).contains(&f.when) {
                    let shown = if f.app.is_empty() { "cualquiera".to_string() } else { f.app.clone() };
                    egui::ComboBox::from_id_salt("auto-destino").selected_text(shown).width(180.0).show_ui(ui, |ui| {
                        ui.selectable_value(&mut f.app, String::new(), "cualquiera");
                        for d in &s.dests {
                            ui.selectable_value(&mut f.app, d.0.clone(), &d.0);
                        }
                    });
                } else if f.when == 9 || f.when == 10 {
                    ui.add(egui::DragValue::new(&mut f.percent).range(1..=100).suffix(" %"));
                    ui.label("durante");
                    ui.add(egui::DragValue::new(&mut f.secs).range(1..=3600).suffix(" s"));
                } else if f.when == 11 {
                    ui.add(egui::DragValue::new(&mut f.percent).range(1..=240).suffix(" FPS"));
                }
            });
            ui.end_row();
            ui.label("Solo si");
            ui.vertical(|ui| {
                ui.add(egui::TextEdit::singleline(&mut f.cond).hint_text("siempre (sin condiciones)").desired_width(420.0));
                if let Err(e) = msa_core::Cond::parse(&f.cond).map(drop).or_else(|e| if f.cond.trim().is_empty() { Ok(()) } else { Err(e) }) {
                    ui.label(RichText::new(e).small().color(Color32::LIGHT_RED));
                }
                ui.horizontal(|ui| {
                    let c = &mut f.add_if;
                    if !f.cond.trim().is_empty() {
                        egui::ComboBox::from_id_salt("auto-une").selected_text(if c.3 { "o" } else { "y" }).width(44.0).show_ui(ui, |ui| {
                            ui.selectable_value(&mut c.3, false, "y");
                            ui.selectable_value(&mut c.3, true, "o");
                        });
                    }
                    ui.checkbox(&mut c.2, "no");
                    egui::ComboBox::from_id_salt("auto-si").selected_text(AUTO_IF[c.0].0).width(170.0).show_ui(ui, |ui| {
                        for (i, (label, _)) in AUTO_IF.iter().enumerate() {
                            if ui.selectable_value(&mut c.0, i, *label).clicked() {
                                c.1.clear();
                            }
                        }
                    });
                    match AUTO_IF[c.0].1 {
                        "abierto" | "delante" => {
                            egui::ComboBox::from_id_salt("auto-si-app").selected_text(if c.1.is_empty() { "programa…" } else { c.1.as_str() }).width(150.0).show_ui(ui, |ui| {
                                for a in &apps {
                                    ui.selectable_value(&mut c.1, a.clone(), a);
                                }
                            });
                        }
                        "escena" => {
                            egui::ComboBox::from_id_salt("auto-si-escena").selected_text(if c.1.is_empty() { "escena…" } else { c.1.as_str() }).width(150.0).show_ui(ui, |ui| {
                                for sc in &s.scenes {
                                    ui.selectable_value(&mut c.1, sc.clone(), sc);
                                }
                            });
                        }
                        "hora" => {
                            ui.add(egui::TextEdit::singleline(&mut c.1).hint_text("18:00-23:30").desired_width(100.0));
                        }
                        _ => {}
                    }
                    let needs = matches!(AUTO_IF[c.0].1, "abierto" | "delante" | "escena" | "hora");
                    if ui.add_enabled(!needs || !c.1.trim().is_empty(), egui::Button::new("+ Añadir condición")).clicked() {
                        let piece = format!("{}{} {}", if c.2 { "no " } else { "" }, AUTO_IF[c.0].1, c.1.trim()).trim_end().to_string();
                        f.cond = if f.cond.trim().is_empty() { piece } else { format!("{} {} {piece}", f.cond.trim(), if c.3 { "o" } else { "y" }) };
                        c.1.clear();
                    }
                });
                ui.label(RichText::new("«y» va antes que «o»; usa paréntesis para cambiarlo: (abierto osu!.exe o delante osu!.exe) y en-directo").small().color(nebula::muted()));
            });
            ui.end_row();
        });
        ui.add_space(6.0);
        ui.label("Qué hace, en orden");
        let mut remove = None;
        for (i, (k, v, secs)) in f.actions.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{}.", i + 1)).color(nebula::muted()));
                egui::ComboBox::from_id_salt(("auto-hace", i)).selected_text(AUTO_DO[*k]).width(170.0).show_ui(ui, |ui| {
                    for (j, label) in AUTO_DO.iter().enumerate() {
                        if ui.selectable_value(k, j, *label).clicked() {
                            v.clear();
                        }
                    }
                });
                let options: Vec<String> = match k {
                    0 => s.scenes.clone(),
                    1 | 2 => s.audio.iter().map(|a| a.id.clone()).collect(),
                    3 | 4 => s.dests.iter().map(|d| d.0.clone()).collect(),
                    _ => Vec::new(),
                };
                match k {
                    0..=4 => {
                        egui::ComboBox::from_id_salt(("auto-valor", i)).selected_text(if v.is_empty() { "elige…" } else { v.as_str() }).width(160.0).show_ui(ui, |ui| {
                            for o in options {
                                ui.selectable_value(v, o.clone(), o);
                            }
                        });
                    }
                    6 => {
                        ui.add(egui::DragValue::new(secs).range(1..=3600).suffix(" s"));
                    }
                    7 => {
                        ui.add(egui::TextEdit::singleline(v).hint_text("comando, p. ej. vol mic 80").desired_width(220.0));
                    }
                    _ => {}
                }
                if icon_button(ui, Icon::Trash, nebula::muted(), "Quitar esta acción").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            f.actions.remove(i);
        }
        if ui.button("+ Añadir acción").clicked() {
            f.actions.push((0, String::new(), 2));
        }
        ui.add_space(8.0);
        let cmd = f.command();
        ui.horizontal(|ui| {
            if ui.add_enabled(cmd.is_some(), primary("Guardar automatización", nebula::accent())).on_disabled_hover_text("Falta el nombre, el programa o alguna acción por completar").clicked()
                && let Some(c) = cmd
            {
                cmds.push(c);
                *f = AutoForm::default();
            }
            if ui.button("Vaciar").clicked() {
                *f = AutoForm::default();
            }
        });
    }

    pub(super) fn hotkeys_ui(&mut self, ui: &mut egui::Ui, s: &Shared, cmds: &mut Vec<String>) {
        let combo_for = |cmd: &str| s.hotkeys.iter().find(|(_, c)| c.trim() == cmd).map(|(k, _)| k.clone());
        // pulsando «Asignar», la siguiente combinación de teclas queda para esa acción (Esc cancela)
        if let Some(cmd) = self.hk_capture.clone() {
            let pressed = ui.input(|i| i.events.iter().find_map(|ev| match ev {
                egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
                _ => None,
            }));
            if let Some((key, m)) = pressed {
                if key == egui::Key::Escape {
                    self.hk_capture = None;
                    self.hk_msg.clear();
                } else {
                    match combo_of(key, m) {
                        Ok(c) => {
                            if let Some(old) = combo_for(&cmd) {
                                cmds.push(format!("atajo-quitar {old}"));
                            }
                            cmds.push(format!("atajo {c} {cmd}"));
                            self.hk_capture = None;
                            self.hk_msg.clear();
                        }
                        Err(e) => self.hk_msg = e,
                    }
                }
            }
        }
        heading(ui, "Atajos globales");
        ui.label(RichText::new("Funcionan aunque estés en el juego.").small().color(nebula::muted()));
        ui.add_space(4.0);
        let mut actions: Vec<(String, String)> = vec![("Iniciar todo".into(), "iniciar todo".into()), ("Parar todo".into(), "parar todo".into()), ("Guardar replay".into(), "guardar".into()), ("Repetir la jugada en el directo".into(), "repetir".into()), ("Marcador en la grabación".into(), "marcador".into()), ("Pausar grabación".into(), "pausar".into()), ("Reanudar grabación".into(), "reanudar".into())];
        actions.push(("Transición ya (modo estudio)".into(), "transicion-ya".into()));
        if let Some(mic) = s.audio.iter().find(|a| a.id.contains("mic")) {
            actions.push((format!("Silenciar o activar «{}»", mic.id), format!("silenciar {}", mic.id)));
        }
        actions.extend(s.scenes.iter().map(|sc| (format!("Escena «{sc}»"), format!("escena {sc}"))));
        for (_, c) in &s.hotkeys {
            if !actions.iter().any(|(_, a)| a == c.trim()) {
                actions.push((c.clone(), c.trim().to_string()));
            }
        }
        egui::Grid::new("atajos").num_columns(3).striped(true).spacing([16.0, 8.0]).min_col_width(120.0).show(ui, |ui| {
            for (label, cmd) in &actions {
                ui.label(label);
                let capturing = self.hk_capture.as_deref() == Some(cmd.as_str());
                let current = combo_for(cmd);
                let text = if capturing { "Pulsa la combinación…".to_string() } else { current.clone().unwrap_or_else(|| "—".into()) };
                let b = egui::Button::new(RichText::new(text).monospace().color(if capturing { Color32::WHITE } else if current.is_some() { nebula::cyan() } else { nebula::muted() }))
                    .fill(if capturing { nebula::accent() } else { nebula::surface() })
                    .min_size(egui::vec2(170.0, 26.0));
                if ui.add(b).on_hover_text("Clic y pulsa la combinación (Esc cancela)").clicked() {
                    self.hk_capture = (!capturing).then(|| cmd.clone());
                    self.hk_msg.clear();
                }
                match &current {
                    Some(k) if ui.small_button("Quitar").clicked() => cmds.push(format!("atajo-quitar {k}")),
                    _ => {
                        ui.label("");
                    }
                }
                ui.end_row();
            }
        });
        if !self.hk_msg.is_empty() {
            ui.label(RichText::new(&self.hk_msg).small().color(nebula::PINK));
        }
        ui.add_space(14.0);
        heading(ui, "Teclas de la app");
        egui::Grid::new("teclas").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
            for (k, what) in [
                ("Ctrl+Z", "Deshacer"),
                ("Ctrl+Y · Ctrl+Mayús+Z", "Rehacer"),
                ("Ctrl+C", "Copiar la fuente seleccionada"),
                ("Ctrl+V", "Pegarla en la escena activa (también en otra escena)"),
                ("Ctrl+D", "Duplicar la fuente seleccionada"),
                ("Supr", "Quitar la fuente seleccionada"),
                ("Flechas", "Mover la fuente 1 px (Mayús: 10 px)"),
                ("Doble clic", "Abrir las propiedades de una fuente"),
            ] {
                ui.label(RichText::new(k).monospace().color(nebula::cyan()));
                ui.label(what);
                ui.end_row();
            }
        });
    }
}

pub(super) fn pick_file(filter: &str) -> Option<String> {
    use windows::{
        Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OPENFILENAMEW},
        core::{PCWSTR, PWSTR},
    };
    let mut file = [0u16; 1024];
    let filter: Vec<u16> = filter.encode_utf16().collect();
    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        // sin NOCHANGEDIR cambiaría la carpeta de trabajo y blackorbit.json se guardaría en otro sitio
        Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    unsafe { GetOpenFileNameW(&mut ofn) }.as_bool().then(|| String::from_utf16_lossy(&file[..file.iter().position(|&c| c == 0).unwrap_or(0)]))
}

/// Gráfica de los últimos minutos (STA-20): CPU y GPU del equipo en %, y FPS del motor respecto a los suyos.
pub(super) fn stats_graph(ui: &mut egui::Ui, samples: &[crate::stats::Sample], engine_fps: u32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width().min(640.0), 120.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 6.0, nebula::bg());
    let series: [(&str, Color32, crate::stats::Metric); 3] = [
        ("CPU del equipo", nebula::cyan(), Box::new(|s| Some(s.cpu_sys))),
        ("GPU 3D", nebula::accent(), Box::new(|s| s.gpu_3d.map(f64::from))),
        ("FPS del motor", nebula::GREEN, Box::new(move |s| Some(s.fps * 100.0 / engine_fps.max(1) as f64))),
    ];
    let x = |i: usize| rect.left() + rect.width() * i as f32 / 119.0;
    let y = |v: f64| rect.bottom() - rect.height() * (v.clamp(0.0, 100.0) / 100.0) as f32;
    let start = 120 - samples.len().min(120);
    for (_, color, f) in &series {
        let pts: Vec<egui::Pos2> = samples.iter().enumerate().filter_map(|(i, s)| f(s).map(|v| egui::pos2(x(start + i), y(v)))).collect();
        if pts.len() > 1 {
            p.add(egui::Shape::line(pts, egui::Stroke::new(1.5, *color)));
        }
    }
    ui.horizontal(|ui| {
        for (name, color, _) in &series {
            ui.label(RichText::new(format!("— {name}")).small().color(*color));
        }
        ui.label(RichText::new(if samples.is_empty() { "una muestra cada 5 s; aún no hay".to_string() } else { "0–100 %".to_string() }).small().color(nebula::muted()));
    });
}

/// El cuadro de Windows para guardar un archivo, con `name` propuesto (puede ir vacío); `ext` se añade si no se
/// escribe. Pregunta antes de sobrescribir.
pub(super) fn save_file(filter: &str, name: &str, ext: &str) -> Option<String> {
    use windows::{
        Win32::UI::Controls::Dialogs::{GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OPENFILENAMEW},
        core::{PCWSTR, PWSTR},
    };
    let mut file = [0u16; 1024];
    for (d, c) in file.iter_mut().zip(name.encode_utf16()) {
        *d = c;
    }
    let filter: Vec<u16> = filter.encode_utf16().collect();
    let ext: Vec<u16> = ext.encode_utf16().chain([0]).collect();
    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        lpstrDefExt: PCWSTR(ext.as_ptr()),
        Flags: OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    unsafe { GetSaveFileNameW(&mut ofn) }.as_bool().then(|| String::from_utf16_lossy(&file[..file.iter().position(|&c| c == 0).unwrap_or(0)]))
}

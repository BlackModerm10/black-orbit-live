//! Automatizaciones (MAC-02…11): un hilo mira cada segundo qué programas están abiertos, cuál está delante, si
//! se emite o graba, el estado de cada destino y el uso del equipo, y cuando salta una regla (y se cumplen sus
//! condiciones) manda sus comandos al motor por el mismo canal que la consola.
//! Recorrer los procesos tarda unos ms: aquí no retrasa al motor.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use log::info;
use msa_core::{Automation, Cond, Trigger};

use crate::ui::Shared;

/// Lo que se mira en cada vuelta (nombres de programa en minúsculas).
#[derive(Default)]
struct State {
    running: HashSet<String>,
    focused: Option<String>,
    live: bool,
    recording: bool,
    scene: String,
    /// Destino → «parado», «conectando», «conectado», «caido» o «reconectando».
    links: HashMap<String, &'static str>,
    replay_saves: u32,
    /// FPS del motor, CPU y GPU 3D de todo el equipo (%).
    fps: u32,
    cpu: f64,
    gpu: f32,
    /// Minuto del día (hora local).
    minute: u32,
}

/// Si el disparador de uso está por encima de su umbral ahora (para contar los segundos seguidos).
fn over(when: &Trigger, now: &State) -> bool {
    match when {
        Trigger::CpuAbove { percent, .. } => now.cpu > *percent as f64,
        Trigger::GpuAbove { percent, .. } => now.gpu > *percent as f32,
        _ => false,
    }
}

/// Si la regla salta al pasar de `prev` a `now`; `since_last` = desde que saltó por última vez (para «cada N
/// minutos») y `over_secs` = segundos seguidos por encima del umbral (CPU o GPU).
fn fired(when: &Trigger, prev: &State, now: &State, since_last: Duration, over_secs: u32) -> bool {
    let is = |app: &str, s: &State| s.running.contains(&app.to_lowercase());
    // un destino concreto o cualquiera (vacío): pasó a `state` en esta vuelta
    let link = |dest: &str, state: &str| now.links.iter().any(|(id, st)| (dest.is_empty() || id == dest) && *st == state && prev.links.get(id) != Some(st));
    match when {
        Trigger::Opens { app } => is(app, now) && !is(app, prev),
        Trigger::Closes { app } => !is(app, now) && is(app, prev),
        Trigger::Focused { app } => {
            let app = app.to_lowercase();
            now.focused.as_ref() == Some(&app) && prev.focused.as_ref() != Some(&app)
        }
        Trigger::StreamStarts => now.live && !prev.live,
        Trigger::StreamEnds => !now.live && prev.live,
        Trigger::Every { minutes } => since_last >= Duration::from_secs(*minutes as u64 * 60),
        Trigger::DestConnected { dest } => link(dest, "conectado"),
        Trigger::DestDown { dest } => link(dest, "caido"),
        Trigger::DestReconnecting { dest } => link(dest, "reconectando"),
        Trigger::CpuAbove { secs, .. } | Trigger::GpuAbove { secs, .. } => over_secs == *secs,
        // sin motor (0 FPS) no es «van lentos»
        Trigger::FpsBelow { fps } => now.fps > 0 && now.fps < *fps && !(prev.fps > 0 && prev.fps < *fps),
        Trigger::RecordingStarts => now.recording && !prev.recording,
        Trigger::RecordingEnds => !now.recording && prev.recording,
        Trigger::ReplaySaved => now.replay_saves > prev.replay_saves,
    }
}

/// Si el estado cumple una condición simple.
fn holds(c: &Cond, s: &State) -> bool {
    match c {
        Cond::Running { app } => s.running.contains(&app.to_lowercase()),
        Cond::Focused { app } => s.focused.as_deref() == Some(app.to_lowercase().as_str()),
        Cond::Live => s.live,
        Cond::Recording => s.recording,
        Cond::Scene { scene } => s.scene == *scene,
        t @ Cond::Time { .. } => t.time_matches(s.minute),
        _ => false,
    }
}

/// Ejecuta las acciones en orden en su propio hilo: «esperar <s>» no para a las demás reglas.
fn run(a: &Automation, tx: &Sender<String>) {
    info!("Automatización «{}»: {}", a.name, a.when.text());
    let (actions, tx) = (a.actions.clone(), tx.clone());
    thread::spawn(move || {
        for action in actions {
            match action.strip_prefix("esperar ").and_then(|s| s.trim().parse::<u64>().ok()) {
                Some(secs) => thread::sleep(Duration::from_secs(secs)),
                None => {
                    if tx.send(action).is_err() {
                        return; // la app se está cerrando
                    }
                }
            }
        }
    });
}

pub fn spawn(shared: Arc<Mutex<Shared>>, tx: Sender<String>) {
    let _ = thread::Builder::new().name("automatizaciones".into()).spawn(move || {
        // sin estado previo: «abre <programa>» salta al arrancar si ya estaba abierto
        let mut prev = State::default();
        let mut last: HashMap<String, Instant> = HashMap::new();
        let mut over_secs: HashMap<String, u32> = HashMap::new();
        loop {
            thread::sleep(Duration::from_secs(1));
            let (rules, mut now, ended) = {
                let sh = shared.lock().unwrap();
                let now = State {
                    live: sh.dests.iter().any(|d| d.3 && d.2),
                    recording: sh.recording,
                    scene: sh.scene.clone(),
                    links: sh.links.iter().cloned().collect(),
                    replay_saves: sh.replay_saves,
                    fps: sh.bar.fps,
                    cpu: sh.bar.sys_cpu,
                    gpu: sh.bar.gpu.map_or(0.0, |g| g.0),
                    ..State::default()
                };
                (sh.automations.clone(), now, sh.ended)
            };
            if ended {
                return;
            }
            let rules: Vec<Automation> = rules.into_iter().filter(|a| a.enabled).collect();
            let needs = |t: fn(&Trigger) -> bool, c: fn(&Cond) -> bool| rules.iter().any(|a| t(&a.when) || a.conditions.as_ref().is_some_and(|x| x.mentions(&c)));
            // solo se recorre lo que alguna regla necesita
            if needs(|t| matches!(t, Trigger::Opens { .. } | Trigger::Closes { .. }), |c| matches!(c, Cond::Running { .. })) {
                now.running = audio::running_exes().into_iter().map(|n| n.to_lowercase()).collect();
            }
            if needs(|t| matches!(t, Trigger::Focused { .. }), |c| matches!(c, Cond::Focused { .. })) {
                now.focused = capture::foreground_exe().map(|n| n.to_lowercase());
            }
            now.minute = crate::diag::local_minute();
            for a in &rules {
                let since = last.entry(a.name.clone()).or_insert_with(Instant::now).elapsed();
                let secs = over_secs.entry(a.name.clone()).or_default();
                *secs = if over(&a.when, &now) { *secs + 1 } else { 0 };
                if fired(&a.when, &prev, &now, since, *secs) && a.conditions.as_ref().is_none_or(|c| c.eval(&|x| holds(x, &now))) {
                    last.insert(a.name.clone(), Instant::now());
                    run(a, &tx);
                }
            }
            prev = now;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(running: &[&str], focused: Option<&str>, live: bool) -> State {
        State { running: running.iter().map(|s| s.to_string()).collect(), focused: focused.map(String::from), live, ..State::default() }
    }

    #[test]
    fn fires_on_changes_only() {
        let opens = Trigger::Opens { app: "osu!.exe".into() };
        let none = Duration::ZERO;
        assert!(fired(&opens, &st(&[], None, false), &st(&["osu!.exe"], None, false), none, 0));
        assert!(!fired(&opens, &st(&["osu!.exe"], None, false), &st(&["osu!.exe"], None, false), none, 0), "sigue abierto: no vuelve a saltar");
        let closes = Trigger::Closes { app: "OSU!.EXE".into() };
        assert!(fired(&closes, &st(&["osu!.exe"], None, false), &st(&[], None, false), none, 0));
        let focus = Trigger::Focused { app: "osu!.exe".into() };
        assert!(fired(&focus, &st(&[], Some("explorer.exe"), false), &st(&[], Some("osu!.exe"), false), none, 0));
        assert!(fired(&Trigger::StreamStarts, &st(&[], None, false), &st(&[], None, true), none, 0));
        assert!(fired(&Trigger::StreamEnds, &st(&[], None, true), &st(&[], None, false), none, 0));
        let every = Trigger::Every { minutes: 5 };
        assert!(!fired(&every, &st(&[], None, false), &st(&[], None, false), Duration::from_secs(299), 0));
        assert!(fired(&every, &st(&[], None, false), &st(&[], None, false), Duration::from_secs(300), 0));
    }

    #[test]
    fn fires_on_new_events() {
        let none = Duration::ZERO;
        let links = |l: &[(&str, &'static str)]| State { links: l.iter().map(|(a, b)| (a.to_string(), *b)).collect(), ..State::default() };
        let (up, down) = (links(&[("twitch", "conectado"), ("tiktok", "conectado")]), links(&[("twitch", "caido"), ("tiktok", "conectado")]));
        assert!(fired(&Trigger::DestDown { dest: "twitch".into() }, &up, &down, none, 0));
        assert!(fired(&Trigger::DestDown { dest: String::new() }, &up, &down, none, 0), "vacío = cualquiera");
        assert!(!fired(&Trigger::DestDown { dest: "tiktok".into() }, &up, &down, none, 0));
        assert!(!fired(&Trigger::DestDown { dest: "twitch".into() }, &down, &down, none, 0), "sigue caído: no repite");
        let retry = links(&[("twitch", "reconectando")]);
        assert!(fired(&Trigger::DestReconnecting { dest: "twitch".into() }, &down, &retry, none, 0));
        assert!(fired(&Trigger::DestConnected { dest: "twitch".into() }, &retry, &up, none, 0));
        // uso alto: salta justo al cumplir los segundos seguidos, una vez
        let cpu = Trigger::CpuAbove { percent: 90, secs: 10 };
        let busy = State { cpu: 95.0, ..State::default() };
        assert!(over(&cpu, &busy) && !over(&cpu, &State { cpu: 80.0, ..State::default() }));
        assert!(!fired(&cpu, &busy, &busy, none, 9) && fired(&cpu, &busy, &busy, none, 10) && !fired(&cpu, &busy, &busy, none, 11));
        assert!(over(&Trigger::GpuAbove { percent: 90, secs: 5 }, &State { gpu: 99.0, ..State::default() }));
        let fps = |f| State { fps: f, ..State::default() };
        let low = Trigger::FpsBelow { fps: 50 };
        assert!(fired(&low, &fps(60), &fps(40), none, 0) && !fired(&low, &fps(40), &fps(30), none, 0) && !fired(&low, &fps(60), &fps(0), none, 0));
        let rec = |r| State { recording: r, ..State::default() };
        assert!(fired(&Trigger::RecordingStarts, &rec(false), &rec(true), none, 0) && fired(&Trigger::RecordingEnds, &rec(true), &rec(false), none, 0));
        let saves = |n| State { replay_saves: n, ..State::default() };
        assert!(fired(&Trigger::ReplaySaved, &saves(1), &saves(2), none, 0) && !fired(&Trigger::ReplaySaved, &saves(2), &saves(2), none, 0));
    }

    #[test]
    fn checks_conditions_against_the_state() {
        let s = State { running: ["osu!.exe".to_string()].into(), live: true, scene: "jugando".into(), minute: 23 * 60, ..State::default() };
        let ok = |t: &str| Cond::parse(t).unwrap().eval(&|c| holds(c, &s));
        assert!(ok("abierto OSU!.exe y en-directo"));
        assert!(!ok("grabando"));
        assert!(ok("grabando o escena jugando"));
        assert!(ok("no delante osu!.exe y hora 22:00-01:00"));
        assert!(!ok("no (en-directo o grabando)"));
    }
}

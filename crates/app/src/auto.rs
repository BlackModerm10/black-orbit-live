//! Automatizaciones (MAC-02, 03, 04, 05, 09): un hilo mira cada segundo qué programas están abiertos, cuál está
//! delante y si se emite, y cuando salta una regla manda sus comandos al motor por el mismo canal que la consola.
//! Recorrer los procesos tarda unos ms: aquí no retrasa al motor.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use log::info;
use msa_core::{Automation, Trigger};

use crate::ui::Shared;

/// Lo que se mira en cada vuelta (nombres de programa en minúsculas).
#[derive(Default)]
struct State {
    running: HashSet<String>,
    focused: Option<String>,
    live: bool,
}

/// Si la regla salta al pasar de `prev` a `now`; `last` = cuándo saltó por última vez (para «cada N minutos»).
fn fired(when: &Trigger, prev: &State, now: &State, since_last: Duration) -> bool {
    let is = |app: &str, s: &State| s.running.contains(&app.to_lowercase());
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
        loop {
            thread::sleep(Duration::from_secs(1));
            let (rules, live, ended) = {
                let sh = shared.lock().unwrap();
                (sh.automations.clone(), sh.dests.iter().any(|d| d.3 && d.2), sh.ended)
            };
            if ended {
                return;
            }
            let rules: Vec<Automation> = rules.into_iter().filter(|a| a.enabled).collect();
            let needs = |f: fn(&Trigger) -> bool| rules.iter().any(|a| f(&a.when));
            // solo se recorre lo que alguna regla necesita
            let now = State {
                running: if needs(|t| matches!(t, Trigger::Opens { .. } | Trigger::Closes { .. })) { audio::running_exes().into_iter().map(|n| n.to_lowercase()).collect() } else { HashSet::new() },
                focused: if needs(|t| matches!(t, Trigger::Focused { .. })) { capture::foreground_exe().map(|n| n.to_lowercase()) } else { None },
                live,
            };
            for a in &rules {
                let since = last.entry(a.name.clone()).or_insert_with(Instant::now).elapsed();
                if fired(&a.when, &prev, &now, since) {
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
        State { running: running.iter().map(|s| s.to_string()).collect(), focused: focused.map(String::from), live }
    }

    #[test]
    fn fires_on_changes_only() {
        let opens = Trigger::Opens { app: "osu!.exe".into() };
        let none = Duration::ZERO;
        assert!(fired(&opens, &st(&[], None, false), &st(&["osu!.exe"], None, false), none));
        assert!(!fired(&opens, &st(&["osu!.exe"], None, false), &st(&["osu!.exe"], None, false), none), "sigue abierto: no vuelve a saltar");
        let closes = Trigger::Closes { app: "OSU!.EXE".into() };
        assert!(fired(&closes, &st(&["osu!.exe"], None, false), &st(&[], None, false), none));
        let focus = Trigger::Focused { app: "osu!.exe".into() };
        assert!(fired(&focus, &st(&[], Some("explorer.exe"), false), &st(&[], Some("osu!.exe"), false), none));
        assert!(fired(&Trigger::StreamStarts, &st(&[], None, false), &st(&[], None, true), none));
        assert!(fired(&Trigger::StreamEnds, &st(&[], None, true), &st(&[], None, false), none));
        let every = Trigger::Every { minutes: 5 };
        assert!(!fired(&every, &st(&[], None, false), &st(&[], None, false), Duration::from_secs(299)));
        assert!(fired(&every, &st(&[], None, false), &st(&[], None, false), Duration::from_secs(300)));
    }
}

//! Variables de las capas de texto (FUE-24): `{hora}`, `{fecha}`, `{tiempo_directo}`, `{tiempo_grabacion}`,
//! `{cuenta_atras:HH:MM}`, `{contador:nombre}`, `{fps}` y `{escena}`. Sin reloj propio: quien llama pasa la hora,
//! así se prueba sin esperar.

use std::collections::BTreeMap;

/// Lo que hace falta para sustituir las variables en un momento dado.
pub struct TextVars<'a> {
    /// Hora local: año, mes, día, hora, minuto, segundo.
    pub now: [u32; 6],
    /// Segundos desde que empezó la emisión (`None`: no se emite).
    pub live_secs: Option<u64>,
    /// Segundos desde que empezó la grabación (`None`: no se graba).
    pub rec_secs: Option<u64>,
    pub fps: u32,
    pub scene: &'a str,
    pub counters: &'a BTreeMap<String, i64>,
}

/// «1:05» o «1:02:03».
fn duration(secs: u64) -> String {
    match secs / 3600 {
        0 => format!("{}:{:02}", secs / 60, secs % 60),
        h => format!("{h}:{:02}:{:02}", secs / 60 % 60, secs % 60),
    }
}

/// «21:30» o «21:30:15» → segundos del día.
fn time_of_day(s: &str) -> Option<i64> {
    let p: Vec<i64> = s.split(':').map(|v| v.trim().parse().ok()).collect::<Option<_>>()?;
    let (h, m, sec) = match p[..] {
        [h, m] => (h, m, 0),
        [h, m, s] => (h, m, s),
        _ => return None,
    };
    ((0..24).contains(&h) && (0..60).contains(&m) && (0..60).contains(&sec)).then_some(h * 3600 + m * 60 + sec)
}

/// El valor de una variable (lo que va entre llaves); `None` si no es ninguna.
fn value(name: &str, v: &TextVars) -> Option<String> {
    let [y, mo, d, h, mi, s] = v.now;
    Some(match name {
        "hora" => format!("{h:02}:{mi:02}"),
        "fecha" => format!("{d:02}/{mo:02}/{y}"),
        "tiempo_directo" => duration(v.live_secs.unwrap_or(0)),
        "tiempo_grabacion" => duration(v.rec_secs.unwrap_or(0)),
        "fps" => v.fps.to_string(),
        "escena" => v.scene.to_string(),
        _ => {
            if let Some(c) = name.strip_prefix("contador:") {
                return Some(v.counters.get(c).copied().unwrap_or(0).to_string());
            }
            let target = time_of_day(name.strip_prefix("cuenta_atras:")?)?;
            let mut left = target - (h as i64 * 3600 + mi as i64 * 60 + s as i64);
            // una hora de pasada medianoche (son las 23:50 y pone 00:10) es de mañana; una que ya pasó hoy, 0:00
            if left < -12 * 3600 {
                left += 24 * 3600;
            }
            duration(left.max(0) as u64)
        }
    })
}

/// Las variables de `text` (las que no se conocen se dejan tal cual).
pub fn expand_text(text: &str, v: &TextVars) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('}').and_then(|j| Some((value(&after[..j], v)?, j))) {
            Some((val, j)) => {
                out.push_str(&val);
                rest = &after[j + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// El texto lleva alguna variable: hay que volver a dibujarlo cuando cambie.
pub fn has_vars(text: &str) -> bool {
    let counters = BTreeMap::new();
    let v = TextVars { now: [2000, 1, 1, 0, 0, 0], live_secs: None, rec_secs: None, fps: 0, scene: "", counters: &counters };
    expand_text(text, &v) != text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_variables_with_an_injected_clock() {
        let counters = BTreeMap::from([("muertes".to_string(), 7)]);
        let v = TextVars { now: [2026, 12, 17, 20, 5, 9], live_secs: Some(3723), rec_secs: Some(65), fps: 60, scene: "jugando", counters: &counters };
        assert_eq!(expand_text("{hora} · {fecha}", &v), "20:05 · 17/12/2026");
        assert_eq!(expand_text("En directo {tiempo_directo}, grabando {tiempo_grabacion}", &v), "En directo 1:02:03, grabando 1:05");
        assert_eq!(expand_text("Muertes: {contador:muertes} / {contador:otro}", &v), "Muertes: 7 / 0");
        assert_eq!(expand_text("{fps} FPS en {escena}", &v), "60 FPS en jugando");
        // hasta las 20:30 quedan 24:51; una hora ya pasada se queda en 0; pasada medianoche, es de mañana
        assert_eq!(expand_text("Empieza en {cuenta_atras:20:30}", &v), "Empieza en 24:51");
        assert_eq!(expand_text("{cuenta_atras:21:00:00}", &v), "54:51");
        assert_eq!(expand_text("{cuenta_atras:19:00}", &v), "0:00");
        let late = TextVars { now: [2026, 12, 17, 23, 50, 0], ..v };
        assert_eq!(expand_text("{cuenta_atras:00:10}", &late), "20:00");
        // lo que no es una variable se deja tal cual
        assert_eq!(expand_text("{nada} {cuenta_atras:99:00} {hora", &v), "{nada} {cuenta_atras:99:00} {hora");
        let idle = TextVars { live_secs: None, ..v };
        assert_eq!(expand_text("{tiempo_directo}", &idle), "0:00");
        assert!(has_vars("Son las {hora}") && has_vars("{contador:x}") && !has_vars("Vuelvo {pronto}") && !has_vars("hola"));
    }
}

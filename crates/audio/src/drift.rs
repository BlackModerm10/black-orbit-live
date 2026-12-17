//! Deriva de reloj (AUD-12) y retraso por fuente (FAU-14).
//! Cada tarjeta de sonido tiene su propio reloj y no va exactamente a 48 kHz respecto al reloj de vídeo:
//! la cola de cada fuente crecería o se vaciaría poco a poco. En vez de tirar o rellenar a saltos
//! (un chasquido cada pocos minutos), se lee la cola un poco más rápido o más despacio (±0,5 %, inaudible)
//! para mantenerla en su objetivo. Solo se salta si se aleja mucho (arranque, tirón del sistema, cambio de retraso).

use std::collections::VecDeque;

use crate::{CHANNELS, RATE};

/// Cola que se mantiene en cada fuente, medida justo antes de leer: un tick (16,7 ms) más lo justo
/// para absorber que los paquetes de audio (cada ~10 ms) no van alineados con los ticks de vídeo.
pub const TARGET_FRAMES: usize = RATE as usize * 35 / 1000; // 35 ms
/// Más lejos del objetivo que esto se corrige de golpe.
const JUMP_FRAMES: usize = RATE as usize * 6 / 100; // 60 ms
const MAX_SPEED: f64 = 0.005;
/// Corrección de velocidad por fotograma de error: 10 ms de más → ~0,5 % más rápido.
const GAIN: f64 = 1e-5;

#[derive(Default)]
pub struct Drift {
    /// Posición fraccionaria dentro de la cola (entre la muestra 0 y la 1).
    frac: f64,
    /// Error medio suavizado, en fotogramas.
    err: f64,
    /// Correcciones bruscas (la primera es el arranque).
    pub jumps: u64,
    /// Veces que la cola se quedó vacía y se rellenó con silencio.
    pub underruns: u64,
    /// Ocupación media de la cola (fotogramas), para el informe de latencia.
    pub avg_fill: f64,
}

impl Drift {
    /// Saca `frames` fotogramas estéreo de `buf` manteniendo la cola en `TARGET_FRAMES + delay`.
    pub fn pull(&mut self, buf: &mut VecDeque<f32>, frames: usize, delay: usize) -> Vec<f32> {
        let target = TARGET_FRAMES + delay;
        let fill = buf.len() / CHANNELS;
        if fill.abs_diff(target) > JUMP_FRAMES {
            if fill > target {
                buf.drain(..(fill - target) * CHANNELS);
            } else {
                for _ in 0..(target - fill) * CHANNELS {
                    buf.push_front(0.0);
                }
            }
            self.err = 0.0;
            self.frac = 0.0;
            self.jumps += 1;
        }
        let fill = (buf.len() / CHANNELS) as f64;
        self.avg_fill = if self.avg_fill == 0.0 { fill } else { self.avg_fill * 0.999 + fill * 0.001 };
        self.err = self.err * 0.95 + (fill - target as f64) * 0.05;
        let speed = 1.0 + (self.err * GAIN).clamp(-MAX_SPEED, MAX_SPEED);

        // interpolación lineal: a ±0,5 % de velocidad la pérdida de agudos es despreciable
        let avail = buf.len() / CHANNELS;
        let mut out = Vec::with_capacity(frames * CHANNELS);
        for i in 0..frames {
            let p = self.frac + i as f64 * speed;
            let (idx, t) = (p as usize, (p - p.floor()) as f32);
            if idx + 1 >= avail {
                out.resize(frames * CHANNELS, 0.0);
                self.underruns += 1;
                buf.clear();
                self.frac = 0.0;
                return out;
            }
            for c in 0..CHANNELS {
                let (a, b) = (buf[idx * CHANNELS + c], buf[(idx + 1) * CHANNELS + c]);
                out.push(a + (b - a) * t);
            }
        }
        let end = self.frac + frames as f64 * speed;
        let used = end as usize;
        self.frac = end - used as f64;
        buf.drain(..used * CHANNELS);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simula una tarjeta que va a `rate` Hz (paquetes de 10 ms) leída a 48 kHz en ticks de 60 FPS.
    fn simulate(rate: f64, secs: usize, delay: usize) -> (Drift, Vec<usize>) {
        // como en la app: cuando empieza la emisión la captura ya lleva un rato llenando la cola
        let mut buf: VecDeque<f32> = vec![0.0; TARGET_FRAMES * CHANNELS].into();
        let mut d = Drift::default();
        let (mut produced, mut phase, mut fills) = (0f64, 0f64, Vec::new());
        for tick in 0..secs * 60 {
            // lo que la tarjeta ha entregado hasta ahora, en paquetes de 10 ms
            let due = (tick + 1) as f64 / 60.0 * rate;
            while produced + rate / 100.0 <= due {
                for _ in 0..(rate / 100.0) as usize {
                    let v = (phase * 440.0 * std::f64::consts::TAU / rate).sin() as f32;
                    buf.extend([v, v]);
                    phase += 1.0;
                }
                produced += rate / 100.0;
            }
            fills.push(buf.len() / CHANNELS); // la ocupación que regula el control, justo antes de leer
            let out = d.pull(&mut buf, 800, delay);
            assert_eq!(out.len(), 1600);
        }
        (d, fills)
    }

    #[test]
    fn follows_clock_drift_without_jumps() {
        // ±0,1 %: bastante más de lo que se desvía una tarjeta real
        for rate in [48_048.0, 47_952.0] {
            let (d, fills) = simulate(rate, 600, 0);
            assert_eq!(d.jumps, 0, "{rate} Hz: ningún salto, solo cambios de velocidad");
            assert_eq!(d.underruns, 0, "{rate} Hz");
            let settled = &fills[60 * 60..];
            let (lo, hi) = (*settled.iter().min().unwrap(), *settled.iter().max().unwrap());
            let avg = settled.iter().sum::<usize>() / settled.len();
            // pese a la deriva (sin corregir, a los 10 min serían 600 ms) la media queda a ±5 ms del objetivo
            // y nunca se aleja más de 15 ms (los paquetes de 10 ms y los ticks de 16,7 ms no van alineados)
            assert!(avg.abs_diff(TARGET_FRAMES) <= 240, "{rate} Hz: media {avg}");
            assert!(lo + 720 >= TARGET_FRAMES && hi <= TARGET_FRAMES + 720, "{rate} Hz: {lo}..{hi}");
        }
    }

    #[test]
    fn delay_adds_latency_in_one_step() {
        let (d, fills) = simulate(48_000.0, 30, 9_600); // 200 ms
        assert_eq!(d.jumps, 1, "un único salto para añadir el retraso");
        let avg = fills[600..].iter().sum::<usize>() / fills[600..].len();
        assert!(avg.abs_diff(TARGET_FRAMES + 9_600) < 480, "{avg}");
    }

    #[test]
    fn pads_with_silence_when_empty() {
        let mut d = Drift::default();
        let mut b: VecDeque<f32> = VecDeque::new();
        assert_eq!(d.pull(&mut b, 4, 0), vec![0.0; 8]);
    }
}

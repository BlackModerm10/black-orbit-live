//! Filtros de audio por fuente (FAU-01..06), en el hilo de captura de cada fuente.
//! Trabajan sobre estéreo intercalado a 48 kHz, en el sitio.

use std::collections::VecDeque;

use msa_core::Filter;
use nnnoiseless::DenoiseState;

use crate::{CHANNELS, RATE};

/// Coeficiente de un suavizado exponencial que tarda `ms` en llegar a ~63 %.
fn coeff(ms: f32) -> f32 {
    if ms <= 0.0 { 0.0 } else { (-1.0 / (ms * 0.001 * RATE as f32)).exp() }
}

fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn lin_to_db(v: f32) -> f32 {
    20.0 * v.max(1e-9).log10()
}

enum Stage {
    Gain(f32),
    Gate(Gate),
    Comp(Comp),
    Limiter { threshold: f32, release: f32, env: f32 },
    Denoise(Box<Denoise>),
}

/// Los filtros de una fuente, con su estado.
pub struct Chain {
    stages: Vec<Stage>,
}

impl Chain {
    pub fn new(filters: &[Filter]) -> Self {
        let stages = filters
            .iter()
            .map(|f| match *f {
                Filter::Gain { db } => Stage::Gain(db_to_lin(db)),
                Filter::NoiseSuppression => Stage::Denoise(Box::new(Denoise::new())),
                Filter::NoiseGate { threshold_db, release_ms } => Stage::Gate(Gate {
                    open: db_to_lin(threshold_db),
                    // histéresis: cierra 6 dB por debajo para no tartamudear en el umbral
                    close: db_to_lin(threshold_db - 6.0),
                    hold: (RATE / 5) as usize, // 200 ms abierta tras la última palabra
                    release: coeff(release_ms),
                    attack: coeff(1.0),
                    held: 0,
                    gain: 0.0,
                    env: 0.0,
                }),
                Filter::Compressor { threshold_db, ratio, attack_ms, release_ms, makeup_db } => Stage::Comp(Comp {
                    threshold_db,
                    slope: 1.0 - 1.0 / ratio,
                    attack: coeff(attack_ms),
                    release: coeff(release_ms),
                    makeup: db_to_lin(makeup_db),
                    env_db: -120.0,
                }),
                Filter::Limiter { threshold_db, release_ms } => Stage::Limiter { threshold: db_to_lin(threshold_db), release: coeff(release_ms), env: 0.0 },
            })
            .collect();
        Self { stages }
    }

    pub fn is_empty(&self) -> bool {
        self.stages.is_empty()
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for stage in &mut self.stages {
            match stage {
                Stage::Gain(g) => buf.iter_mut().for_each(|v| *v *= *g),
                Stage::Gate(g) => g.process(buf),
                Stage::Comp(c) => c.process(buf),
                Stage::Limiter { threshold, release, env } => {
                    // ataque instantáneo: la envolvente nunca está por debajo del pico, así |salida| ≤ umbral
                    for f in buf.as_chunks_mut::<CHANNELS>().0 {
                        let peak = f[0].abs().max(f[1].abs());
                        *env = peak.max(*env * *release);
                        if *env > *threshold {
                            let g = *threshold / *env;
                            f.iter_mut().for_each(|v| *v *= g);
                        }
                    }
                }
                Stage::Denoise(d) => d.process(buf),
            }
        }
    }
}

struct Gate {
    open: f32,
    close: f32,
    hold: usize,
    attack: f32,
    release: f32,
    held: usize,
    gain: f32,
    env: f32,
}

impl Gate {
    fn process(&mut self, buf: &mut [f32]) {
        let fast = coeff(5.0);
        for f in buf.as_chunks_mut::<CHANNELS>().0 {
            let peak = f[0].abs().max(f[1].abs());
            self.env = peak.max(self.env * fast);
            let target = if self.env >= self.open {
                self.held = self.hold;
                1.0
            } else if self.env < self.close && self.held == 0 {
                0.0
            } else {
                self.held = self.held.saturating_sub(1);
                1.0
            };
            let k = if target > self.gain { self.attack } else { self.release };
            self.gain = target + (self.gain - target) * k;
            f.iter_mut().for_each(|v| *v *= self.gain);
        }
    }
}

struct Comp {
    threshold_db: f32,
    slope: f32,
    attack: f32,
    release: f32,
    makeup: f32,
    env_db: f32,
}

impl Comp {
    fn process(&mut self, buf: &mut [f32]) {
        for f in buf.as_chunks_mut::<CHANNELS>().0 {
            let level = lin_to_db(f[0].abs().max(f[1].abs()));
            let k = if level > self.env_db { self.attack } else { self.release };
            self.env_db = level + (self.env_db - level) * k;
            let reduction = (self.env_db - self.threshold_db).max(0.0) * self.slope;
            let g = db_to_lin(-reduction) * self.makeup;
            f.iter_mut().for_each(|v| *v *= g);
        }
    }
}

const BLOCK: usize = DenoiseState::FRAME_SIZE; // 480 = 10 ms

/// RNNoise por canal en bloques de 10 ms; la salida va 10 ms por detrás de la entrada.
struct Denoise {
    states: [Box<DenoiseState<'static>>; CHANNELS],
    input: [Vec<f32>; CHANNELS],
    output: [VecDeque<f32>; CHANNELS],
    out_block: Vec<f32>,
}

impl Denoise {
    fn new() -> Self {
        Self {
            states: [DenoiseState::new(), DenoiseState::new()],
            input: [Vec::with_capacity(BLOCK), Vec::with_capacity(BLOCK)],
            output: [VecDeque::from(vec![0.0; BLOCK]), VecDeque::from(vec![0.0; BLOCK])],
            out_block: vec![0.0; BLOCK],
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        for f in buf.as_chunks_mut::<CHANNELS>().0 {
            for (c, v) in f.iter_mut().enumerate() {
                // RNNoise trabaja en la escala de 16 bits
                self.input[c].push(*v * 32768.0);
                if self.input[c].len() == BLOCK {
                    self.states[c].process_frame(&mut self.out_block, &self.input[c]);
                    self.output[c].extend(self.out_block.iter().map(|s| s / 32768.0));
                    self.input[c].clear();
                }
                *v = self.output[c].pop_front().unwrap_or(0.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(amp: f32, frames: usize) -> Vec<f32> {
        (0..frames).flat_map(|i| {
            let v = amp * (i as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin();
            [v, v]
        }).collect()
    }

    fn peak(v: &[f32]) -> f32 {
        v.iter().fold(0.0, |m, x| m.max(x.abs()))
    }

    #[test]
    fn gain_and_limiter() {
        let mut buf = tone(0.5, 4800);
        Chain::new(&[Filter::Gain { db: 6.0 }, Filter::Limiter { threshold_db: -6.0, release_ms: 60.0 }]).process(&mut buf);
        assert!(peak(&buf) <= db_to_lin(-6.0) + 1e-6, "el limitador nunca deja pasar del umbral: {}", peak(&buf));
    }

    #[test]
    fn gate_cuts_quiet_noise_and_lets_speech_through() {
        let gate = Filter::NoiseGate { threshold_db: -40.0, release_ms: 50.0 };
        let mut noise = tone(0.003, 48_000); // -50 dB
        Chain::new(std::slice::from_ref(&gate)).process(&mut noise);
        assert!(peak(&noise[48_000..]) < 1e-4, "ruido de fondo silenciado");
        let mut voice = tone(0.3, 48_000);
        Chain::new(&[gate]).process(&mut voice);
        assert!(peak(&voice[48_000..]) > 0.29, "la voz pasa entera");
    }

    #[test]
    fn compressor_reduces_loud_parts() {
        let mut loud = tone(1.0, 48_000); // 0 dB, 18 dB por encima del umbral
        Chain::new(&[Filter::named("compresor").unwrap()]).process(&mut loud);
        // ratio 4: 18 dB por encima → quedan 4.5 → salida ≈ -13.5 dB
        let out = lin_to_db(peak(&loud[48_000..]));
        // la envolvente cae entre picos del seno, así que reduce algo menos que en teoría
        assert!((-15.0..=-11.0).contains(&out), "{out} dB");
    }

    /// RNNoise es un modelo de voz: con ruido sintético su efecto varía mucho según el nivel,
    /// así que aquí solo se exige que un siseo suave baje claramente y que la salida sea válida.
    /// El efecto real se comprueba con el micro.
    #[test]
    fn noise_suppression_quiets_soft_hiss() {
        let mut seed = 7u32;
        let mut hiss: Vec<f32> = (0..240_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0) * 0.001 // -60 dBFS
            })
            .collect();
        let energy = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>();
        let before = energy(&hiss[192_000..]);
        let mut chain = Chain::new(&[Filter::NoiseSuppression]);
        for block in hiss.chunks_mut(800) {
            chain.process(block); // bloques que no son múltiplo de 480, como los paquetes reales
        }
        assert!(hiss.iter().all(|v| v.is_finite()));
        let reduction = 10.0 * (energy(&hiss[192_000..]) / before).log10();
        assert!(reduction < -20.0, "{reduction} dB");
    }
}

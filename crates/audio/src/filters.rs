//! Filtros de audio por fuente (FAU-01..13), en el hilo de captura de cada fuente.
//! Trabajan sobre estéreo intercalado a 48 kHz (Windows convierte cada dispositivo a eso), en el sitio.
//! El ducking no va aquí sino en el mezclador (`Ducker`), que tiene a la vez la señal que manda.

use std::collections::VecDeque;

use msa_core::{Filter, FilterSlot};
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
    Expander(Expander),
    Eq(Vec<Biquad>),
    Invert,
    Agc(Agc),
}

/// Los filtros de una fuente, con su estado.
pub struct Chain {
    stages: Vec<Stage>,
}

impl Chain {
    pub fn new(filters: &[FilterSlot]) -> Self {
        let stages = filters
            .iter()
            .filter(|f| f.enabled)
            .filter_map(|f| Some(match f.filter {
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
                Filter::Expander { threshold_db, ratio, attack_ms, release_ms } => Stage::Expander(Expander {
                    threshold_db,
                    slope: ratio - 1.0,
                    attack: coeff(attack_ms),
                    release: coeff(release_ms),
                    env: 0.0,
                    gain: 0.0,
                }),
                Filter::Equalizer { low_db, mid_db, high_db } => {
                    let bands = [(BandKind::LowShelf, 150.0, low_db), (BandKind::Peak, 1000.0, mid_db), (BandKind::HighShelf, 6000.0, high_db)];
                    // una banda a 0 dB no cambia nada: ni se calcula
                    Stage::Eq(bands.into_iter().filter(|b| b.2 != 0.0).map(|(k, hz, db)| Biquad::new(k, hz, db)).collect())
                }
                Filter::InvertPolarity => Stage::Invert,
                Filter::AutoGain { target_db, max_gain_db } => Stage::Agc(Agc { target_db, max_gain_db, power: 0.0, gain_db: 0.0 }),
                Filter::Ducking { .. } => return None,
            }))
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
                Stage::Expander(e) => e.process(buf),
                Stage::Eq(bands) => bands.iter_mut().for_each(|b| b.process(buf)),
                Stage::Invert => buf.iter_mut().for_each(|v| *v = -*v),
                Stage::Agc(a) => a.process(buf),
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

/// Expansor hacia abajo: por debajo del umbral, cada dB que falta se convierte en `ratio` dB.
/// Como la puerta: envolvente de pico (no cae entre las crestas de una onda) y la ganancia se mueve con
/// ataque al abrir y liberación al cerrar.
struct Expander {
    threshold_db: f32,
    /// ratio - 1: dB de más que se quitan por cada dB bajo el umbral.
    slope: f32,
    attack: f32,
    release: f32,
    env: f32,
    gain: f32,
}

impl Expander {
    fn process(&mut self, buf: &mut [f32]) {
        let fast = coeff(10.0);
        for f in buf.as_chunks_mut::<CHANNELS>().0 {
            self.env = f[0].abs().max(f[1].abs()).max(self.env * fast);
            // tope de 60 dB: más ya es silencio y evita números absurdos con la señal a cero
            let reduction = ((self.threshold_db - lin_to_db(self.env)).max(0.0) * self.slope).min(60.0);
            let target = db_to_lin(-reduction);
            let k = if target > self.gain { self.attack } else { self.release };
            self.gain = target + (self.gain - target) * k;
            f.iter_mut().for_each(|v| *v *= self.gain);
        }
    }
}

#[derive(Clone, Copy)]
enum BandKind {
    LowShelf,
    Peak,
    HighShelf,
}

/// Una banda del ecualizador: biquad del «Audio EQ Cookbook» (R. Bristow-Johnson), con su estado por canal.
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    /// Forma directa II traspuesta: dos memorias por canal.
    z: [[f32; 2]; CHANNELS],
}

impl Biquad {
    fn new(kind: BandKind, hz: f32, db: f32) -> Self {
        let a = 10f32.powf(db / 40.0);
        let w = std::f32::consts::TAU * hz / RATE as f32;
        let (sin, cos) = w.sin_cos();
        let (b, den) = match kind {
            BandKind::Peak => {
                let alpha = sin / (2.0 * 0.7); // Q 0,7: una campana ancha, musical
                ([1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a], [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a])
            }
            BandKind::LowShelf | BandKind::HighShelf => {
                let alpha = sin / 2.0 * std::f32::consts::SQRT_2; // pendiente S = 1
                let k = 2.0 * a.sqrt() * alpha;
                let s = if matches!(kind, BandKind::LowShelf) { 1.0 } else { -1.0 };
                (
                    [a * ((a + 1.0) - s * (a - 1.0) * cos + k), s * 2.0 * a * ((a - 1.0) - s * (a + 1.0) * cos), a * ((a + 1.0) - s * (a - 1.0) * cos - k)],
                    [(a + 1.0) + s * (a - 1.0) * cos + k, -s * 2.0 * ((a - 1.0) + s * (a + 1.0) * cos), (a + 1.0) + s * (a - 1.0) * cos - k],
                )
            }
        };
        Self { b: b.map(|v| v / den[0]), a: [den[1] / den[0], den[2] / den[0]], z: [[0.0; 2]; CHANNELS] }
    }

    fn process(&mut self, buf: &mut [f32]) {
        for f in buf.as_chunks_mut::<CHANNELS>().0 {
            for (v, z) in f.iter_mut().zip(&mut self.z) {
                let x = *v;
                let y = self.b[0] * x + z[0];
                z[0] = self.b[1] * x - self.a[0] * y + z[1];
                z[1] = self.b[2] * x - self.a[1] * y;
                *v = y;
            }
        }
    }
}

/// Control automático de ganancia: mide el nivel medio (RMS, ~0,4 s) y mueve la ganancia despacio hacia el
/// objetivo; baja rápido (algo fuerte) y sube despacio (para no bombear). En silencio no sube: no amplifica el ruido.
struct Agc {
    target_db: f32,
    max_gain_db: f32,
    power: f32,
    gain_db: f32,
}

impl Agc {
    /// Por debajo de esto se considera silencio y la ganancia se queda como está.
    const SILENCE_DB: f32 = -50.0;

    fn process(&mut self, buf: &mut [f32]) {
        let (avg, down, up) = (coeff(400.0), 1.0 - coeff(300.0), 1.0 - coeff(3000.0));
        for f in buf.as_chunks_mut::<CHANNELS>().0 {
            self.power = (f[0] * f[0] + f[1] * f[1]) / 2.0 + (self.power - (f[0] * f[0] + f[1] * f[1]) / 2.0) * avg;
            let level = 10.0 * self.power.max(1e-12).log10();
            if level > Self::SILENCE_DB {
                let want = (self.target_db - level).clamp(-self.max_gain_db, self.max_gain_db);
                self.gain_db += (want - self.gain_db) * if want < self.gain_db { down } else { up };
            }
            let g = db_to_lin(self.gain_db);
            f.iter_mut().for_each(|v| *v *= g);
        }
    }
}

/// Ducking (FAU-09): baja una fuente mientras otra suena por encima del umbral. Lo lleva el mezclador, que lee las
/// dos señales en el mismo tick: no añade retraso ni espera a ningún otro hilo.
#[derive(Clone, Debug)]
pub struct Ducker {
    /// Umbral, reducción, ataque y liberación tal como vienen del filtro, para saber si hay que rehacerlo.
    pub params: [f32; 4],
    threshold: f32,
    floor: f32,
    attack: f32,
    release: f32,
    /// Fotogramas que sigue bajada tras la última vez que la otra fuente pasó del umbral (entre palabras).
    hold: usize,
    held: usize,
    gain: f32,
}

impl Ducker {
    pub fn new(threshold_db: f32, reduction_db: f32, attack_ms: f32, release_ms: f32) -> Self {
        Self {
            params: [threshold_db, reduction_db, attack_ms, release_ms],
            threshold: db_to_lin(threshold_db),
            floor: db_to_lin(-reduction_db),
            attack: coeff(attack_ms),
            release: coeff(release_ms),
            hold: (RATE / 4) as usize,
            held: 0,
            gain: 1.0,
        }
    }

    /// `trigger`: la señal que manda, ya con su volumen (silenciada no baja nada). `target` se baja en el sitio.
    pub fn process(&mut self, trigger: &[f32], trigger_gain: f32, target: &mut [f32]) {
        for (t, f) in trigger.as_chunks::<CHANNELS>().0.iter().zip(target.as_chunks_mut::<CHANNELS>().0) {
            if t[0].abs().max(t[1].abs()) * trigger_gain >= self.threshold {
                self.held = self.hold;
            } else {
                self.held = self.held.saturating_sub(1);
            }
            let want = if self.held > 0 { self.floor } else { 1.0 };
            let k = if want < self.gain { self.attack } else { self.release };
            self.gain = want + (self.gain - want) * k;
            f.iter_mut().for_each(|v| *v *= self.gain);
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
        tone_at(440.0, amp, frames)
    }

    fn tone_at(hz: f32, amp: f32, frames: usize) -> Vec<f32> {
        (0..frames).flat_map(|i| {
            let v = amp * (i as f32 * hz * std::f32::consts::TAU / RATE as f32).sin();
            [v, v]
        }).collect()
    }

    fn chain<const N: usize>(f: [Filter; N]) -> Vec<FilterSlot> {
        f.into_iter().map(FilterSlot::from).collect()
    }

    fn rms_db(v: &[f32]) -> f32 {
        10.0 * (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).log10()
    }

    #[test]
    fn disabled_filters_and_ducking_do_nothing_in_the_chain() {
        let off = FilterSlot { filter: Filter::Gain { db: -20.0 }, enabled: false };
        let duck: FilterSlot = Filter::named("ducking").unwrap().into();
        let c = Chain::new(&[off, duck]);
        assert!(c.is_empty());
    }

    #[test]
    fn polarity_inverts_exactly() {
        let src = tone(0.5, 480);
        let mut buf = src.clone();
        Chain::new(&chain([Filter::InvertPolarity])).process(&mut buf);
        assert!(buf.iter().zip(&src).all(|(a, b)| *a == -*b));
    }

    #[test]
    fn expander_sinks_quiet_parts_and_leaves_loud_ones() {
        let ex = Filter::Expander { threshold_db: -40.0, ratio: 2.0, attack_ms: 1.0, release_ms: 50.0 };
        let mut quiet = tone(0.003, 48_000); // pico -50 dB: 10 dB bajo el umbral → 10 dB más abajo
        Chain::new(&chain([ex.clone()])).process(&mut quiet);
        let out = lin_to_db(peak(&quiet[48_000..]));
        assert!((-62.0..=-58.0).contains(&out), "{out} dB");
        let mut loud = tone(0.3, 48_000);
        Chain::new(&chain([ex])).process(&mut loud);
        assert!(peak(&loud[48_000..]) > 0.29, "lo que pasa del umbral no se toca");
    }

    #[test]
    fn equalizer_boosts_and_cuts_each_band() {
        let band = |eq: Filter, hz: f32| {
            let mut buf = tone_at(hz, 0.1, 48_000);
            Chain::new(&chain([eq])).process(&mut buf);
            rms_db(&buf[48_000..]) - rms_db(&tone_at(hz, 0.1, 48_000)[48_000..])
        };
        let eq = |low_db, mid_db, high_db| Filter::Equalizer { low_db, mid_db, high_db };
        // estantes: casi toda la ganancia lejos de su frecuencia; campana: entera en su centro
        assert!((band(eq(6.0, 0.0, 0.0), 30.0) - 6.0).abs() < 0.5);
        assert!(band(eq(6.0, 0.0, 0.0), 8000.0).abs() < 0.3, "los graves no tocan los agudos");
        assert!((band(eq(0.0, -6.0, 0.0), 1000.0) + 6.0).abs() < 0.3);
        assert!(band(eq(0.0, -6.0, 0.0), 40.0).abs() < 0.5);
        assert!((band(eq(0.0, 0.0, 6.0), 18_000.0) - 6.0).abs() < 0.5);
        assert!(band(eq(0.0, 0.0, 6.0), 100.0).abs() < 0.3);
        assert!(Chain::new(&chain([eq(0.0, 0.0, 0.0)])).stages.iter().all(|s| matches!(s, Stage::Eq(b) if b.is_empty())), "plano: nada que calcular");
    }

    #[test]
    fn auto_gain_reaches_target_and_respects_max() {
        let agc = |target_db, max_gain_db| Filter::AutoGain { target_db, max_gain_db };
        // seno de pico 0,05: RMS ≈ -29 dB; objetivo -20 → sube ~9 dB
        let mut buf = tone(0.05, 48_000 * 20);
        Chain::new(&chain([agc(-20.0, 12.0)])).process(&mut buf);
        let out = rms_db(&buf[48_000 * 18..]);
        assert!((out + 20.0).abs() < 1.0, "{out} dB");
        let mut buf = tone(0.05, 48_000 * 20);
        Chain::new(&chain([agc(-20.0, 3.0)])).process(&mut buf);
        let out = rms_db(&buf[48_000 * 18..]);
        assert!((out + 26.0).abs() < 1.0, "como mucho 3 dB: {out} dB");
        let mut hiss = tone(0.001, 48_000 * 5); // -63 dB: silencio, no se amplifica
        Chain::new(&chain([agc(-20.0, 12.0)])).process(&mut hiss);
        assert!(peak(&hiss) <= 0.001 + 1e-6);
    }

    #[test]
    fn ducker_lowers_target_while_trigger_speaks() {
        let mut d = Ducker::new(-30.0, 12.0, 10.0, 100.0);
        let voice = tone(0.3, 48_000);
        let mut music = tone(0.5, 48_000);
        d.process(&voice, 1.0, &mut music);
        let low = lin_to_db(peak(&music[24_000..]));
        assert!((low - (lin_to_db(0.5) - 12.0)).abs() < 0.5, "{low} dB");
        // la voz calla: tras la espera y la liberación vuelve entera
        let mut music = tone(0.5, 48_000);
        d.process(&vec![0.0; 96_000], 1.0, &mut music);
        assert!(peak(&music[36_000..]) > 0.49);
        // silenciada (volumen 0) no manda
        let mut music = tone(0.5, 48_000);
        Ducker::new(-30.0, 12.0, 10.0, 100.0).process(&voice, 0.0, &mut music);
        assert!(peak(&music) > 0.49);
    }

    fn peak(v: &[f32]) -> f32 {
        v.iter().fold(0.0, |m, x| m.max(x.abs()))
    }

    #[test]
    fn gain_and_limiter() {
        let mut buf = tone(0.5, 4800);
        Chain::new(&chain([Filter::Gain { db: 6.0 }, Filter::Limiter { threshold_db: -6.0, release_ms: 60.0 }])).process(&mut buf);
        assert!(peak(&buf) <= db_to_lin(-6.0) + 1e-6, "el limitador nunca deja pasar del umbral: {}", peak(&buf));
    }

    #[test]
    fn gate_cuts_quiet_noise_and_lets_speech_through() {
        let gate = Filter::NoiseGate { threshold_db: -40.0, release_ms: 50.0 };
        let mut noise = tone(0.003, 48_000); // -50 dB
        Chain::new(&chain([gate.clone()])).process(&mut noise);
        assert!(peak(&noise[48_000..]) < 1e-4, "ruido de fondo silenciado");
        let mut voice = tone(0.3, 48_000);
        Chain::new(&chain([gate])).process(&mut voice);
        assert!(peak(&voice[48_000..]) > 0.29, "la voz pasa entera");
    }

    #[test]
    fn compressor_reduces_loud_parts() {
        let mut loud = tone(1.0, 48_000); // 0 dB, 18 dB por encima del umbral
        Chain::new(&chain([Filter::named("compresor").unwrap()])).process(&mut loud);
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
        let mut c = Chain::new(&chain([Filter::NoiseSuppression]));
        for block in hiss.chunks_mut(800) {
            c.process(block); // bloques que no son múltiplo de 480, como los paquetes reales
        }
        assert!(hiss.iter().all(|v| v.is_finite()));
        let reduction = 10.0 * (energy(&hiss[192_000..]) / before).log10();
        assert!(reduction < -20.0, "{reduction} dB");
    }
}

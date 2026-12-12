//! Metronome: a click that follows the transport, with the bar's first beat
//! accented and optional subdivisions, in several tones (click, beep,
//! woodblock, cowbell, rim, hi-hat, clave). Patch it into a Mixer channel
//! routed to an output pair of its own (the headphones) or into the main
//! mix.

use std::f32::consts::TAU;
use std::sync::Arc;

use super::{ModuleDef, ModuleParams, Rng};
use crate::audio::engine::{Buf, Inputs, ProcessCtx, Processor};
use crate::audio::params::{ParamSpec, Unit};

pub const LEVEL: usize = 0;
pub const PITCH: usize = 1;
pub const DECAY: usize = 2;
pub const BEATS: usize = 3;
pub const SUBDIV: usize = 4;
pub const SUB_LEVEL: usize = 5;

const PARAMS: [ParamSpec; 6] = [
    ParamSpec::lin("LEVEL", 0.0, 1.0, 0.7, Unit::Decibel),
    ParamSpec::lin("PITCH", -12.0, 12.0, 0.0, Unit::Semitones),
    ParamSpec::lin("DECAY", 0.0, 1.0, 0.5, Unit::Percent),
    ParamSpec::lin("BEATS", 1.0, 16.0, 4.0, Unit::Integer),
    ParamSpec::lin("SUBDIV", 1.0, 4.0, 1.0, Unit::Integer),
    ParamSpec::lin("SUB LVL", 0.0, 1.0, 0.5, Unit::Percent),
];

/// The tones, in mode order.
pub const TONES: [&str; 7] = ["CLICK", "BEEP", "WOOD", "BELL", "RIM", "HAT", "CLAVE"];

/// `viz`: the beat in the bar (0-based), the subdivision, and the last
/// tick's envelope (for the display's flash).
pub mod viz {
    pub const BEAT: usize = 0;
    pub const SUB: usize = 1;
    pub const FLASH: usize = 2;
    pub const LEN: usize = 3;
}

pub static DEF: ModuleDef = ModuleDef {
    name: "Metronome",
    prefix: "CLICK",
    hint: "click · accents · tones",
    inputs: &[],
    outputs: &["OUT"],
    params: &PARAMS,
    cv_depth: &[],
    modes: &TONES,
    toggle: Some("ACCENT"),
    toggle_default: true,
    map: false,
    midi_in: false,
    midi_out: false,
    data: &[],
    display_h: 42.0,
    controls_h: 0.0,
    viz: viz::LEN,
};

/// The bar's shape the knobs set: (beats per bar, ticks per beat).
pub fn meter(p: &ModuleParams) -> (usize, usize) {
    (
        p.get(BEATS).round().clamp(1.0, 16.0) as usize,
        p.get(SUBDIV).round().clamp(1.0, 4.0) as usize,
    )
}

/// What a tick is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tick {
    /// The bar's first beat (when ACCENT is on).
    Accent,
    Beat,
    /// A subdivision between beats.
    Sub,
}

/// One sounding click.
#[derive(Default)]
struct Voice {
    /// Seconds since it started (negative: silent).
    t: f32,
    on: bool,
    freq: f32,
    gain: f32,
    /// Envelope time constant, seconds.
    decay: f32,
    phase: [f32; 2],
    /// Filter state for the noisy tones.
    hp: [f32; 2],
    lp: f32,
}

pub struct Metronome {
    params: Arc<ModuleParams>,
    sr: f32,
    rng: Rng,
    /// The last tick's number (beats × subdivision, floored), if any.
    last: Option<i64>,
    voice: Voice,
    level: f32,
}

impl Metronome {
    pub fn new(params: Arc<ModuleParams>, sample_rate: f32) -> Self {
        Self {
            level: params.get(LEVEL),
            params,
            sr: sample_rate,
            rng: Rng::new(0x71C4_C10C),
            last: None,
            voice: Voice::default(),
        }
    }

    fn trigger(&mut self, tick: Tick) {
        let p = &self.params;
        let tone = p.mode().min(TONES.len() - 1);
        let base = [2400.0, 1000.0, 1250.0, 560.0, 1700.0, 7000.0, 2500.0][tone];
        let pitch = (p.get(PITCH) / 12.0).exp2();
        let (ratio, gain) = match tick {
            Tick::Accent => (if tone == 1 { 1.5 } else { 1.26 }, 1.0),
            Tick::Beat => (1.0, 0.72),
            Tick::Sub => (0.84, 0.72 * p.get(SUB_LEVEL)),
        };
        // Each tone's own length, stretched by DECAY (×0.33 … ×3).
        let length = [0.006, 0.06, 0.03, 0.12, 0.014, 0.03, 0.025][tone];
        let stretch = (p.get(DECAY) * 2.0 - 1.0) * 1.585;
        self.voice = Voice {
            t: 0.0,
            on: gain > 0.0,
            freq: base * pitch * ratio,
            gain,
            decay: length * stretch.exp(),
            phase: [0.0; 2],
            hp: [0.0; 2],
            lp: 0.0,
        };
    }

    /// One sample of the sounding click.
    fn sample(&mut self) -> f32 {
        let v = &mut self.voice;
        if !v.on {
            return 0.0;
        }
        let dt = 1.0 / self.sr;
        let tone = self.params.mode().min(TONES.len() - 1);
        let env = (-v.t / v.decay).exp() * (v.t * 4000.0).min(1.0);
        if env < 1e-4 && v.t > 0.002 {
            v.on = false;
            return 0.0;
        }
        let noise = self.rng.bipolar();
        let osc = |phase: &mut f32, f: f32| {
            *phase = (*phase + f * dt).fract();
            (*phase * TAU).sin()
        };
        let y = match tone {
            // A short filtered tick: a bright sine and a burst of noise.
            0 => {
                let s = osc(&mut v.phase[0], v.freq);
                let burst = noise * (-v.t / 0.0015).exp();
                0.55 * s + 0.45 * burst
            }
            // A sine beep.
            1 => osc(&mut v.phase[0], v.freq),
            // Woodblock: a falling pitch and a hollow overtone.
            2 => {
                let f = v.freq * (1.0 + 0.6 * (-v.t / 0.004).exp());
                0.7 * osc(&mut v.phase[0], f) + 0.3 * osc(&mut v.phase[1], f * 2.76)
            }
            // Cowbell: two detuned squares, band-limited a little.
            3 => {
                let a = osc(&mut v.phase[0], v.freq).signum();
                let b = osc(&mut v.phase[1], v.freq * 1.48).signum();
                v.lp += (0.5 * (a + b) - v.lp) * 0.35;
                0.8 * v.lp
            }
            // Rim: a bright triangle and a noise snap.
            4 => {
                let s = osc(&mut v.phase[0], v.freq);
                0.5 * s + 0.5 * noise * (-v.t / 0.003).exp()
            }
            // Hi-hat: high-passed noise.
            5 => {
                let a = 0.8f32;
                let hp = a * (v.hp[0] + noise - v.hp[1]);
                v.hp = [hp, noise];
                0.55 * hp
            }
            // Clave: a pure, short, high sine.
            _ => osc(&mut v.phase[0], v.freq),
        };
        v.t += dt;
        (y * env * v.gain).clamp(-1.0, 1.0)
    }
}

impl Processor for Metronome {
    fn process(&mut self, ctx: &ProcessCtx, _inputs: &Inputs, outputs: &mut [Buf], n: usize) {
        let (beats, subdiv) = meter(&self.params);
        let accent = self.params.toggled();
        let level_t = self.params.get(LEVEL);
        if ctx.restart {
            self.last = None;
        }
        let mut peak = 0.0f32;
        let per_tick = ctx.beats_per_sample * subdiv as f64;
        let start = ctx.beat * subdiv as f64;
        for i in 0..n {
            if ctx.playing {
                let pos = start + per_tick * i as f64;
                let k = (pos + 1e-9).floor() as i64;
                let due = match self.last {
                    Some(last) => k != last,
                    // Started now: only on a tick itself (beat 0 after a
                    // rewind), not part way through one.
                    None => pos - k as f64 <= per_tick.max(1e-9),
                };
                if due {
                    let ticks_in_bar = (beats * subdiv) as i64;
                    let in_bar = k.rem_euclid(ticks_in_bar);
                    let sub = (in_bar % subdiv as i64) as usize;
                    let beat = (in_bar / subdiv as i64) as usize;
                    let tick = if sub != 0 {
                        Tick::Sub
                    } else if beat == 0 && accent {
                        Tick::Accent
                    } else {
                        Tick::Beat
                    };
                    self.trigger(tick);
                    self.params.viz[viz::BEAT].set(beat as f32);
                    self.params.viz[viz::SUB].set(sub as f32);
                }
                self.last = Some(k);
            }
            self.level += (level_t - self.level) * ctx.smooth;
            let y = self.sample() * self.level;
            peak = peak.max(y.abs());
            outputs[0][0][i] = y;
            outputs[0][1][i] = y;
        }
        let flash = self.params.viz[viz::FLASH].get();
        let now = if self.voice.on && self.voice.t < 0.08 {
            1.0
        } else {
            flash * 0.9
        };
        self.params.viz[viz::FLASH].set(now);
        self.params.meter.fetch_max(peak);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::engine::{BLOCK, MAX_INPUTS, MidiBuf};
    use crate::audio::modules::ModuleKind;

    fn inputs() -> Box<Inputs> {
        Box::new(Inputs {
            bufs: [[[0.0; BLOCK]; 2]; MAX_INPUTS],
            connected: [false; MAX_INPUTS],
            midi: MidiBuf::default(),
            midi_connected: false,
        })
    }

    /// The frames at which a click starts over `seconds` at 120 BPM.
    fn onsets(p: Arc<ModuleParams>, seconds: f32) -> Vec<(usize, f32)> {
        let sr = 48_000.0;
        let mut m = Metronome::new(p, sr);
        let ins = inputs();
        let mut out = vec![[[0.0f32; BLOCK]; 2]; 1];
        let mut ctx = ProcessCtx {
            sample_rate: sr,
            smooth: 1.0,
            beat: 0.0,
            beats_per_sample: 2.0 / sr as f64,
            playing: true,
            restart: true,
        };
        let mut found: Vec<(usize, f32)> = Vec::new();
        let blocks = (seconds * sr) as usize / BLOCK;
        for b in 0..blocks {
            m.process(&ctx, &ins, &mut out, BLOCK);
            // A click started in this block: its time is under a block.
            if m.voice.on && m.voice.t <= (BLOCK as f32 + 0.5) / sr {
                found.push((b * BLOCK, 0.0));
            }
            if let Some(last) = found.last_mut() {
                let peak = out[0][0].iter().fold(0.0f32, |a, y| a.max(y.abs()));
                last.1 = last.1.max(peak);
            }
            ctx.beat += ctx.beats_per_sample * BLOCK as f64;
            ctx.restart = false;
        }
        found
    }

    #[test]
    fn it_clicks_on_every_beat_with_the_first_of_the_bar_louder() {
        let p = Arc::new(ModuleParams::new(ModuleKind::Metronome));
        p.set_mode(1); // BEEP
        let clicks = onsets(p, 2.1);
        // 120 BPM: a beat every 24 000 frames, from 0.
        assert_eq!(clicks.len(), 5, "{clicks:?}");
        for (k, &(at, _)) in clicks.iter().enumerate() {
            assert!(at.abs_diff(k * 24_000) < BLOCK, "{at}");
        }
        assert!(clicks[0].1 > clicks[1].1 * 1.2, "the accent is louder");
        assert!(clicks[4].1 > clicks[3].1 * 1.2, "the next bar's first beat too");
    }

    #[test]
    fn subdivisions_tick_between_the_beats_and_every_tone_sounds() {
        let p = Arc::new(ModuleParams::new(ModuleKind::Metronome));
        p.set(SUBDIV, 2.0);
        p.set(DECAY, 0.0);
        let clicks = onsets(p.clone(), 1.05);
        assert_eq!(clicks.len(), 5, "eighths at 120 BPM: {clicks:?}");
        for tone in 0..TONES.len() {
            p.set_mode(tone);
            let c = onsets(p.clone(), 0.3);
            assert!(!c.is_empty() && c[0].1 > 0.05, "tone {}: {c:?}", TONES[tone]);
        }
    }

    #[test]
    fn it_is_silent_while_stopped() {
        let p = Arc::new(ModuleParams::new(ModuleKind::Metronome));
        let mut m = Metronome::new(p, 48_000.0);
        let ins = inputs();
        let mut out = vec![[[0.0f32; BLOCK]; 2]; 1];
        let ctx = ProcessCtx {
            sample_rate: 48_000.0,
            smooth: 1.0,
            beat: 0.0,
            beats_per_sample: 2.0 / 48_000.0,
            playing: false,
            restart: true,
        };
        for _ in 0..100 {
            m.process(&ctx, &ins, &mut out, BLOCK);
            assert!(out[0][0].iter().all(|y| *y == 0.0));
        }
    }
}

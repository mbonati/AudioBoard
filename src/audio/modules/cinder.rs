//! Cinder: distortion and saturation, from a breath of warmth to a
//! sputtering fuzz, after the classic stompboxes but voiced for anything:
//! guitar and bass, vocals, drums, synths, a bus.
//!
//! Five characters, each a gain range, a voicing before the curve and a
//! curve: WARM (a soft, symmetric tanh: tape-like glue), TUBE (a triode's
//! uneven curve: even harmonics, a gentle squeeze), DRIVE (an overdrive's
//! soft diodes after a mid hump, a little clean signal kept), DIST (hard
//! clipping after an op-amp's gain, tight and biting) and FUZZ (a starved
//! transistor's lopsided, square-ish clip; BIAS up gates it into sputter).
//!
//! The chain: INPUT → TIGHT (a high-pass before the curve: less mud, less
//! flub on low notes) → the character's voicing → the curve, at 8× the rate
//! (three half-band stages), with BIAS shifting it for even harmonics → a DC
//! trap → TONE (the character's top cut, swept, plus presence) → CAB (a
//! guitar speaker's band, optional) → OUTPUT, AUTO GAIN keeping the level as
//! DRIVE rises → MIX against the dry signal (passed through the same
//! oversampling filters, so the two line up exactly).

use std::sync::Arc;

use super::equalizer::{BELL, Coeffs, HIGH_SHELF, LOW_SHELF, Svf, amp};
use super::oversample::Oversampler;
use super::{ModuleDef, ModuleParams, Quiet, approach, mix_gains, silence, soft_limit};
use crate::audio::engine::{Buf, Inputs, ProcessCtx, Processor};
use crate::audio::fastmath;
use crate::audio::params::{ParamSpec, Unit};

pub const DRIVE: usize = 0;
pub const TONE: usize = 1;
pub const TIGHT: usize = 2;
pub const BIAS: usize = 3;
pub const MIX: usize = 4;
pub const OUTPUT: usize = 5;

const PARAMS: [ParamSpec; 6] = [
    ParamSpec::lin("DRIVE", 0.0, 1.0, 0.45, Unit::Percent),
    ParamSpec::lin("TONE", -1.0, 1.0, 0.0, Unit::Percent).bipolar(),
    ParamSpec::log("TIGHT", 20.0, 1000.0, 20.0, Unit::Hz),
    ParamSpec::lin("BIAS", -1.0, 1.0, 0.0, Unit::Percent).bipolar(),
    ParamSpec::lin("MIX", 0.0, 1.0, 1.0, Unit::Percent),
    ParamSpec::lin("OUTPUT", -24.0, 12.0, 0.0, Unit::Db),
];

/// The switches, kept with the settings.
pub mod data {
    /// [`super::STYLES`].
    pub const STYLE: usize = 0;
    /// The speaker's band after the curve.
    pub const CAB: usize = 1;
    /// The level held as DRIVE rises.
    pub const AUTO: usize = 2;
    pub const LEN: usize = 3;
}

const DATA: [f32; data::LEN] = [2.0, 0.0, 1.0];

/// What the processor shows the panel.
pub mod viz {
    /// The loudest the curve was driven (its own input: 1 is where it
    /// bends), held and decaying.
    pub const DRIVEN: usize = 0;
    /// RMS in and out (linear), 300 ms.
    pub const IN: usize = 1;
    pub const OUT: usize = 2;
    pub const END: usize = 3;
}

pub static DEF: ModuleDef = ModuleDef {
    name: "Cinder",
    prefix: "CINDER",
    hint: "distortion · saturation · fuzz",
    inputs: &["IN"],
    outputs: &["OUT"],
    params: &PARAMS,
    cv_depth: &[],
    modes: &[],
    toggle: None,
    toggle_default: false,
    map: false,
    midi_in: false,
    midi_out: false,
    data: &DATA,
    display_h: 0.0,
    controls_h: 0.0,
    viz: viz::END,
};

/// A character: how it is voiced and how it clips.
pub struct Style {
    pub name: &'static str,
    pub hint: &'static str,
    /// DRIVE's range, in dB of gain into the curve.
    gain_db: [f32; 2],
    /// The voicing before the curve: low shelf (Hz, dB), bell (Hz, dB, Q),
    /// high shelf (Hz, dB).
    low: (f32, f32),
    mid: (f32, f32, f32),
    high: (f32, f32),
    /// The top cut after the curve at TONE 0 (Hz).
    top: f32,
    /// The clean signal kept beside the clipped one (DRIVE's transparency).
    clean: f32,
}

pub const WARM: usize = 0;
pub const TUBE: usize = 1;
pub const OVERDRIVE: usize = 2;
pub const DIST: usize = 3;
pub const FUZZ: usize = 4;

pub const STYLES: [Style; 5] = [
    Style {
        name: "WARM",
        hint: "Soft, even saturation: warmth and glue for vocals, drums, buses",
        gain_db: [0.0, 24.0],
        low: (100.0, 0.0),
        mid: (1000.0, 0.0, 0.7),
        high: (4000.0, 0.0),
        top: 20_000.0,
        clean: 0.0,
    },
    Style {
        name: "TUBE",
        hint: "A triode's uneven curve: even harmonics, a gentle squeeze, a rounder top",
        gain_db: [0.0, 30.0],
        low: (150.0, -2.0),
        mid: (1000.0, 0.0, 0.7),
        high: (4000.0, 0.0),
        top: 12_000.0,
        clean: 0.0,
    },
    Style {
        name: "DRIVE",
        hint: "Overdrive: soft diodes after a mid hump, the clean note kept under it",
        gain_db: [3.0, 38.0],
        low: (250.0, -6.0),
        mid: (720.0, 8.0, 0.6),
        high: (4000.0, 0.0),
        top: 7000.0,
        clean: 0.5,
    },
    Style {
        name: "DIST",
        hint: "Distortion: hard clipping after an op-amp's gain, tight and biting",
        gain_db: [8.0, 48.0],
        low: (120.0, -3.0),
        mid: (1000.0, 0.0, 0.7),
        high: (2000.0, 3.0),
        top: 6000.0,
        clean: 0.0,
    },
    Style {
        name: "FUZZ",
        hint: "Fuzz: a starved transistor, lopsided and square; BIAS up gates it into sputter",
        gain_db: [12.0, 56.0],
        low: (120.0, 2.0),
        mid: (1000.0, 0.0, 0.7),
        high: (4000.0, 0.0),
        top: 5500.0,
        clean: 0.0,
    },
];

pub fn choice(p: &ModuleParams, i: usize, count: usize) -> usize {
    (p.data[i].get().round().max(0.0) as usize).min(count - 1)
}

pub fn on(p: &ModuleParams, i: usize) -> bool {
    p.data[i].get() > 0.5
}

pub fn style(p: &ModuleParams) -> usize {
    choice(p, data::STYLE, STYLES.len())
}

pub fn spec(i: usize) -> &'static ParamSpec {
    &PARAMS[i]
}

/// dB to a linear gain (`amp` is the filters' A, half as much).
fn level(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// The curve's input gain for DRIVE `d` (linear).
fn gain(style: usize, d: f32) -> f32 {
    let [lo, hi] = STYLES[style].gain_db;
    level(lo + (hi - lo) * d.clamp(0.0, 1.0))
}

/// BIAS as a shift along the curve, and (FUZZ) the gate it opens.
fn bias_of(style: usize, b: f32) -> (f32, f32) {
    let shift = 0.45 * b;
    let gate = if style == FUZZ { 0.35 * b.max(0.0) } else { 0.0 };
    (shift, gate)
}

/// tanh, as a [7/6] Padé (within 2e-4 up to |u| = 5, then 1).
#[inline]
fn soft(u: f32) -> f32 {
    let u = u.clamp(-5.0, 5.0);
    let u2 = u * u;
    let n = u * (135_135.0 + u2 * (17_325.0 + u2 * (378.0 + u2)));
    let d = 135_135.0 + u2 * (62_370.0 + u2 * (3150.0 + 28.0 * u2));
    (n / d).clamp(-1.0, 1.0)
}

/// Smooth clips heading to ±1, u / (1 + |u|^k)^(1/k): a diode's knee at
/// k = 4, nearly hard at k = 8 (square roots only, cheap at 8×).
#[inline]
fn knee4(u: f32) -> f32 {
    let u = u.clamp(-1e4, 1e4);
    let u2 = u * u;
    u / (1.0 + u2 * u2).sqrt().sqrt()
}

#[inline]
fn knee8(u: f32) -> f32 {
    let u = u.clamp(-1e4, 1e4);
    let u4 = (u * u) * (u * u);
    u / (1.0 + u4 * u4).sqrt().sqrt().sqrt()
}

/// The bare curve of a character, through 0 with slope 1.
#[inline]
pub fn shape(style: usize, u: f32) -> f32 {
    match style {
        WARM => soft(u),
        TUBE => {
            // A triode: the grid side flattens slowly, the cut-off side
            // stops sooner (to −0.7).
            if u >= 0.0 { u / (1.0 + u) } else { u / (1.0 - 1.4 * u) }
        }
        OVERDRIVE => knee4(u),
        DIST => knee8(u),
        _ => {
            // Lopsided: the negative side gives up at 0.6.
            if u >= 0.0 {
                knee8(u)
            } else {
                0.6 * knee4(u / 0.6)
            }
        }
    }
}

/// The curve with BIAS: shifted along, and back to 0 at rest; FUZZ's gate
/// swallows what is smaller than it.
#[inline]
fn biased(style: usize, u: f32, shift: f32, gate: f32) -> f32 {
    let u = if gate > 0.0 {
        let m = (u.abs() - gate).max(0.0);
        m.copysign(u)
    } else {
        u
    };
    shape(style, u + shift) - shape(style, shift)
}

/// What a signal at the reference level (about −12 dBFS peak) loses in the
/// curve at this setting: AUTO GAIN gives it back, so DRIVE changes the
/// colour and not the loudness.
const REFERENCE: f32 = 0.25;

fn makeup(style: usize, g: f32, shift: f32, gate: f32) -> f32 {
    let h = hump(style);
    let (mut sx, mut sy) = (0.0f32, 0.0f32);
    for k in 0..32 {
        let x = REFERENCE * fastmath::sin_turns((k as f32 + 0.5) / 32.0);
        let y = biased(style, x * h * g, shift, gate) + STYLES[style].clean * x * h;
        sx += x * x;
        sy += y * y;
    }
    (sx / sy.max(1e-12)).sqrt()
}

/// The voicing's peak gain (DRIVE's mid hump): the curve is drawn, and AUTO
/// GAIN set, for a note there.
fn hump(style: usize) -> f32 {
    level(STYLES[style].mid.1.max(0.0))
}

/// The level after the curve: AUTO GAIN's, or a fixed trim that only
/// roughly follows DRIVE.
fn after(style: usize, g: f32, shift: f32, gate: f32, auto: bool) -> f32 {
    if auto {
        makeup(style, g, shift, gate)
    } else {
        1.0 / (hump(style) * g.max(1.0).sqrt())
    }
}

/// The whole curve as the panel draws it: input level `x` (±1 at full
/// scale) to output, with DRIVE, BIAS and AUTO GAIN as set (not the
/// filters).
pub fn transfer(p: &ModuleParams, x: f32) -> f32 {
    let s = style(p);
    let g = gain(s, p.get(DRIVE));
    let (shift, gate) = bias_of(s, p.get(BIAS));
    let h = hump(s);
    let m = after(s, g, shift, gate, on(p, data::AUTO));
    (biased(s, x * h * g, shift, gate) + STYLES[s].clean * x * h) * m
}

/// The curve alone, for the panel: its own input `u` (1 is where it bends)
/// to its output, BIAS as set, before the level.
pub fn curve(p: &ModuleParams, u: f32) -> f32 {
    let s = style(p);
    let g = gain(s, p.get(DRIVE)) * hump(s);
    let (shift, gate) = bias_of(s, p.get(BIAS));
    biased(s, u, shift, gate) + STYLES[s].clean * u / g
}

/// A knob's value as the panel shows it.
pub fn format(p: &ModuleParams, i: usize) -> String {
    let v = p.get(i);
    match i {
        DRIVE => {
            let s = style(p);
            format!("{:.0} dB", 20.0 * gain(s, v).log10())
        }
        TONE if v.abs() < 0.02 => "flat".to_owned(),
        TONE if v < 0.0 => format!("dark {:.0}", -v * 100.0),
        TONE => format!("bright {:.0}", v * 100.0),
        TIGHT if v <= 21.0 => "off".to_owned(),
        TIGHT => format!("{v:.0} Hz"),
        BIAS if v.abs() < 0.02 => "even".to_owned(),
        BIAS => format!("{:+.0}", v * 100.0),
        OUTPUT => format!("{v:+.1} dB"),
        _ => format!("{:.0}%", v * 100.0),
    }
}

/// Filters at the track's rate, set once per block.
#[derive(Default)]
struct Filters {
    tight: Coeffs,
    pre: [Coeffs; 3],
    top: [Coeffs; 2],
    presence: Coeffs,
    cab: [Coeffs; 5],
}

/// One channel's filter states.
#[derive(Default, Clone, Copy)]
struct Chain {
    tight: [Svf; 2],
    pre: [Svf; 3],
    dc: f32,
    top: [Svf; 2],
    presence: Svf,
    cab: [Svf; 5],
}

pub struct Cinder {
    params: Arc<ModuleParams>,
    sr: f32,
    quiet: Quiet,
    /// 8×: three half-band stages, for the wet signal and (linear) for the
    /// dry one, so they line up.
    over: [Oversampler; 3],
    dry: [Oversampler; 3],
    chains: [Chain; 2],
    f: Filters,
    gain: f32,
    shift: f32,
    makeup: f32,
    out: f32,
    mix: f32,
    /// VU mean squares (in, out) and the curve's drive.
    ms: [f32; 2],
    driven: f32,
}

impl Cinder {
    pub fn new(params: Arc<ModuleParams>, sample_rate: f32) -> Self {
        let s = style(&params);
        let g = gain(s, params.get(DRIVE));
        Self {
            quiet: Quiet::new((0.3 * sample_rate) as usize),
            over: stages(),
            dry: stages(),
            chains: [Chain::default(); 2],
            f: Filters::default(),
            gain: g,
            shift: bias_of(s, params.get(BIAS)).0,
            makeup: 1.0,
            out: 1.0,
            mix: params.get(MIX),
            ms: [0.0; 2],
            driven: 0.0,
            params,
            sr: sample_rate,
        }
    }

    fn tune(&mut self, p: &ModuleParams, s: usize) {
        let st = &STYLES[s];
        let sr = self.sr;
        let g = |f: f32| fastmath::tan_turns(f.clamp(5.0, sr * 0.45) / (2.0 * sr));
        let q = std::f32::consts::FRAC_1_SQRT_2;
        let hp = |f: f32| Coeffs::svf(g(f), 1.0 / q, (1.0, -1.0 / q, -1.0));
        let lp = |f: f32, q: f32| Coeffs::svf(g(f), 1.0 / q, (0.0, 0.0, 1.0));
        // TIGHT: a 4-pole high-pass (off at its bottom).
        let tight = p.get(TIGHT);
        self.f.tight = if tight <= 21.0 { Coeffs::svf(g(5.0), 1.0 / q, (1.0, 0.0, 0.0)) } else { hp(tight) };
        self.f.pre = [
            Coeffs::band(LOW_SHELF, g(st.low.0), 0.7, amp(st.low.1)),
            Coeffs::band(BELL, g(st.mid.0), st.mid.2, amp(st.mid.1)),
            Coeffs::band(HIGH_SHELF, g(st.high.0), 0.7, amp(st.high.1)),
        ];
        // TONE: the character's top cut swept an octave and a half either
        // way; bright side adds presence.
        let tone = p.get(TONE);
        let top = (st.top * fastmath::exp2(tone * 1.5)).clamp(900.0, 20_000.0);
        self.f.top = [lp(top, 0.54), lp(top, 1.31)];
        self.f.presence = Coeffs::band(HIGH_SHELF, g(3500.0), 0.7, amp(4.0 * tone.max(0.0)));
        // CAB: a closed-back 12" speaker, roughly: lows under 90 Hz gone,
        // a thump at 120 Hz, a dip at 450, a bark at 2.2 kHz, nothing past
        // 5 kHz.
        self.f.cab = [
            hp(90.0),
            Coeffs::band(BELL, g(120.0), 1.2, amp(3.0)),
            Coeffs::band(BELL, g(450.0), 0.9, amp(-4.0)),
            Coeffs::band(BELL, g(2200.0), 1.4, amp(3.5)),
            lp(5200.0, 0.9),
        ];
    }
}

/// The three stages: the outer one sharp (its band ends at the track's
/// Nyquist), the inner ones shorter, as their input is band-limited already
/// (31 and 19 taps, still past 80 dB where it matters).
fn stages() -> [Oversampler; 3] {
    [Oversampler::new(), Oversampler::with_side(8), Oversampler::with_side(5)]
}

/// 8×: up through three half-band stages, `f` on every sample there, and
/// back down.
fn oversampled(
    st: &mut [Oversampler; 3],
    x: [f32; 2],
    mut f: impl FnMut([f32; 2]) -> [f32; 2],
) -> [f32; 2] {
    let mut twice = [[0.0f32; 2]; 2];
    for (k, a) in st[0].up(x).into_iter().enumerate() {
        let mut four = [[0.0f32; 2]; 2];
        for (j, b) in st[1].up(a).into_iter().enumerate() {
            let c = st[2].up(b);
            four[j] = st[2].down([f(c[0]), f(c[1])]);
        }
        twice[k] = st[1].down(four);
    }
    st[0].down(twice)
}

impl Processor for Cinder {
    #[allow(clippy::needless_range_loop)] // both channels in lockstep
    fn process(&mut self, ctx: &ProcessCtx, inputs: &Inputs, outputs: &mut [Buf], n: usize) {
        let p = self.params.clone();
        let input = inputs.get(0);
        let silent_in = Quiet::silent(input, n);
        if silent_in && self.quiet.resting() {
            silence(outputs, n);
            for i in [viz::IN, viz::OUT, viz::DRIVEN] {
                p.viz[i].set(0.0);
            }
            self.ms = [0.0; 2];
            self.driven = 0.0;
            return;
        }

        let s = style(&p);
        self.tune(&p, s);
        let st = &STYLES[s];
        let gain_t = gain(s, p.get(DRIVE));
        let (shift_t, gate) = bias_of(s, p.get(BIAS));
        let auto = on(&p, data::AUTO);
        let cab = on(&p, data::CAB);
        let makeup_t = after(s, gain_t, shift_t, gate, auto);
        let out_t = level(p.get(OUTPUT));
        let mix_t = p.get(MIX);
        let dc_k = 1.0 - (-std::f32::consts::TAU * 8.0 / self.sr).exp();

        let wet_only = mix_t >= 1.0 && self.mix >= 0.9999;
        let mut peak = 0.0f32;
        let mut inner_peak = 0.0f32;
        let mut ms = [0.0f32; 2];
        let mut driven = 0.0f32;
        for i in 0..n {
            approach(&mut self.gain, gain_t, ctx.smooth);
            approach(&mut self.shift, shift_t, ctx.smooth);
            approach(&mut self.makeup, makeup_t, ctx.smooth);
            approach(&mut self.out, out_t, ctx.smooth);
            approach(&mut self.mix, mix_t, ctx.smooth);
            let x = match input {
                Some(b) => [b[0][i], b[1][i]],
                None => [0.0; 2],
            };

            // Before the curve: TIGHT, the voicing, the gain.
            let mut pre = [0.0; 2];
            for ch in 0..2 {
                ms[0] += x[ch] * x[ch];
                let c = &mut self.chains[ch];
                let mut v = x[ch];
                for st in &mut c.tight {
                    v = st.apply(&self.f.tight, v);
                }
                for (st, k) in c.pre.iter_mut().zip(&self.f.pre) {
                    v = st.apply(k, v);
                }
                pre[ch] = v * self.gain;
            }

            // The curve at 8×, the dry signal through the same filters.
            let shift = self.shift;
            let base = shape(s, shift);
            let inv_g = 1.0 / self.gain.max(1e-6);
            let wet = oversampled(&mut self.over, pre, |s8| {
                let mut y8 = [0.0f32; 2];
                for ch in 0..2 {
                    let u = s8[ch];
                    driven = driven.max((u + shift).abs());
                    let um = if gate > 0.0 { (u.abs() - gate).max(0.0).copysign(u) } else { u };
                    let y = shape(s, um + shift) - base + st.clean * u * inv_g;
                    y8[ch] = y;
                }
                y8
            });
            // Fully wet, the dry filters rest (and ramp back in at no gain).
            let dry = if wet_only { [0.0; 2] } else { oversampled(&mut self.dry, x, |v| v) };

            // After: the DC trap, TONE, CAB, the level.
            let (dry_g, wet_g) = mix_gains(self.mix);
            for ch in 0..2 {
                let c = &mut self.chains[ch];
                let mut y = wet[ch];
                c.dc += (y - c.dc) * dc_k;
                y -= c.dc;
                for (st, k) in c.top.iter_mut().zip(&self.f.top) {
                    y = st.apply(k, y);
                }
                y = c.presence.apply(&self.f.presence, y);
                if cab {
                    for (st, k) in c.cab.iter_mut().zip(&self.f.cab) {
                        y = st.apply(k, y);
                    }
                }
                let w = y * self.makeup * self.out;
                inner_peak = inner_peak.max(w.abs());
                let o = soft_limit(dry[ch] * dry_g + w * wet_g);
                outputs[0][ch][i] = o;
                ms[1] += o * o;
                peak = peak.max(o.abs());
            }
        }

        // The panel's readings.
        let k = 1.0 - (-(n as f32) / (0.3 * self.sr)).exp();
        for (m, s) in self.ms.iter_mut().zip(ms) {
            *m += (s / (2 * n) as f32 - *m) * k;
        }
        p.viz[viz::IN].set(self.ms[0].sqrt());
        p.viz[viz::OUT].set(self.ms[1].sqrt());
        self.driven = driven.max(self.driven * (1.0 - k));
        p.viz[viz::DRIVEN].set(self.driven);
        self.quiet.update(silent_in, inner_peak, n);
        p.meter.fetch_max(peak);
    }
}

/// For the collapsed node and the panel: what is set.
pub fn readout(p: &ModuleParams) -> (String, String) {
    let s = style(p);
    let cab = if on(p, data::CAB) { " · CAB" } else { "" };
    (
        format!("{} {}", STYLES[s].name, format(p, DRIVE)),
        format!("tone {}{cab}", format(p, TONE)),
    )
}

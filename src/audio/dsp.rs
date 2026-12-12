//! Signal processors for each node type.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::engine::{BLOCK, Buf, Inputs, MAX_INPUTS, ProcessCtx, Processor};
use super::fastmath;
use super::params::{
    BusStrip, GROUPS, HW_SLOTS, MixerParams, OscParams, RETURNS, SENDS, Waveform, fader_gain, osc,
    route,
};

/// Band-limited step correction (PolyBLEP) for the discontinuities of
/// saw and pulse waves; removes most of the audible aliasing.
#[inline]
pub fn poly_blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let t = t / dt;
        t + t - t * t - 1.0
    } else if t > 1.0 - dt {
        let t = (t - 1.0) / dt;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

#[inline]
pub fn drive(x: f32, amount: f32) -> f32 {
    if amount < 0.001 {
        x
    } else {
        let k = 1.0 + amount * 9.0;
        fastmath::tanh(k * x) / fastmath::tanh(k)
    }
}

/// Naive (non band-limited) waveform used by the UI for previews.
pub fn preview_sample(wave: Waveform, shape: f32, t: f32, noise_seed: u32) -> f32 {
    let t = t - t.floor();
    match wave {
        Waveform::Sine => drive((t * TAU).sin(), shape),
        Waveform::Triangle => triangle(t, shape),
        Waveform::Saw => drive(2.0 * t - 1.0, shape),
        Waveform::Square => {
            if t < pulse_width(shape) {
                1.0
            } else {
                -1.0
            }
        }
        Waveform::Noise => {
            let mut x = ((t * 97.0) as u32)
                .wrapping_mul(2_654_435_761)
                .wrapping_add(noise_seed.wrapping_mul(40_503));
            x ^= x >> 15;
            x = x.wrapping_mul(2_246_822_519);
            x ^= x >> 13;
            let white = (x & 0xffff) as f32 / 32_767.5 - 1.0;
            white * (1.0 - 0.6 * shape)
        }
    }
}

fn triangle(t: f32, shape: f32) -> f32 {
    let peak = 0.5 + 0.49 * shape;
    if t < peak {
        -1.0 + 2.0 * t / peak
    } else {
        1.0 - 2.0 * (t - peak) / (1.0 - peak)
    }
}

fn pulse_width(shape: f32) -> f32 {
    0.5 - 0.45 * shape
}

pub struct Oscillator {
    params: Arc<OscParams>,
    phase: f64,
    freq: f32,
    level: f32,
    rng: u32,
    noise_lp: f32,
    /// Fades the output in on Start and out on Stop.
    run: f32,
}

impl Oscillator {
    pub fn new(params: Arc<OscParams>) -> Self {
        let freq = params.get(osc::FREQ);
        let level = params.get(osc::LEVEL);
        Self {
            params,
            phase: 0.0,
            freq,
            level,
            rng: 0x9E37_79B9,
            noise_lp: 0.0,
            run: 0.0,
        }
    }

    fn white(&mut self) -> f32 {
        // xorshift32
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    fn sample(&mut self, wave: Waveform, shape: f32, dt: f32) -> f32 {
        let t = self.phase as f32;
        let adt = dt.abs().max(1e-9);
        match wave {
            Waveform::Sine => drive(fastmath::sin_turns(t), shape),
            Waveform::Triangle => triangle(t, shape),
            Waveform::Saw => drive(2.0 * t - 1.0 - poly_blep(t, adt), shape),
            Waveform::Square => {
                let pw = pulse_width(shape);
                let naive = if t < pw { 1.0 } else { -1.0 };
                let t2 = (t - pw + 1.0).fract();
                naive + poly_blep(t, adt) - poly_blep(t2, adt)
            }
            Waveform::Noise => {
                // One-pole low-pass for "colour", with rough RMS compensation.
                let a = 1.0 - shape * 0.985;
                let w = self.white();
                self.noise_lp += a * (w - self.noise_lp);
                (self.noise_lp * ((2.0 - a) / a).sqrt() * 0.6).clamp(-1.0, 1.0)
            }
        }
    }
}

impl Processor for Oscillator {
    fn process(&mut self, ctx: &ProcessCtx, inputs: &Inputs, outputs: &mut [Buf], n: usize) {
        let p = &self.params;
        let wave = p.waveform();
        let freq_target = p.get(osc::FREQ) * (p.get(osc::FINE) / 1200.0).exp2();
        let level_target = p.get(osc::LEVEL);
        let shape = p.get(osc::SHAPE);
        let fm_amount = p.get(osc::FM);
        let am_amount = p.get(osc::AM);
        let fm_in = inputs.cv(0);
        let am_in = inputs.cv(1);
        let sr = ctx.sample_rate;
        // Sources sound only while the transport plays; faded out, they rest.
        let run_t = if ctx.playing { 1.0 } else { 0.0 };
        if !ctx.playing && self.run < 1e-6 {
            for ch in outputs[0].iter_mut() {
                ch[..n].fill(0.0);
            }
            return;
        }

        let mut peak = 0.0f32;
        for i in 0..n {
            self.freq += (freq_target - self.freq) * ctx.smooth;
            self.level += (level_target - self.level) * ctx.smooth;

            // Linear (through-zero) FM: the modulator scales the frequency.
            let mut f = self.freq;
            if let Some(fm) = &fm_in {
                f *= 1.0 + fm_amount * 4.0 * fm[i];
            }
            let dt = (f / sr).clamp(-0.49, 0.49);

            let s = self.sample(wave, shape, dt);
            self.phase += dt as f64;
            self.phase -= self.phase.floor();

            let mut gain = self.level;
            if let Some(am) = &am_in {
                gain *= 1.0 - am_amount * 0.5 * (1.0 - am[i].clamp(-1.0, 1.0));
            }

            self.run += (run_t - self.run) * ctx.smooth;
            let y = s * gain * self.run;
            outputs[0][0][i] = y;
            outputs[0][1][i] = y;
            peak = peak.max(y.abs());
        }
        self.params.meter.fetch_max(peak);
    }
}

/// A channel's pan as a stereo balance: both sides at unity in the centre
/// (signals here are stereo, so a centred channel keeps its level), the
/// far side fading out (on a quarter cosine) as it turns.
pub fn balance(pan: f32) -> (f32, f32) {
    let pan = pan.clamp(-1.0, 1.0);
    let fade = |x: f32| (x * FRAC_PI_2).cos();
    (
        if pan > 0.0 { fade(pan) } else { 1.0 },
        if pan < 0.0 { fade(-pan) } else { 1.0 },
    )
}

// ---------------------------------------------------------------------------
// Mixer
// ---------------------------------------------------------------------------
//
// A mixer runs as two processors, so that an effect fed by one of its sends
// can come back into the same mixer without a loop in the graph:
//
// - the *channel stage* (the node's own id) takes the channels, and puts out
//   the channels' sum for the main mix, the four sends, the four groups'
//   sums and its hardware outputs;
// - the *bus stage* (a second id, see `MixerNode::bus`) takes the main sum,
//   the groups and the FX returns, and puts out the main mix and its own
//   hardware outputs.
//
// Effects sit between the two: send → effect → return.

/// Channel stage outputs: the sum for the main mix…
pub const MAIN_SUM: usize = 0;
/// …sends A–D (A is the AUX output: port 1, as it always was)…
pub const SEND_PORT: usize = 1;
/// …the groups' sums…
pub const GROUP_PORT: usize = SEND_PORT + SENDS;
/// …and hardware slots (see `MixerParams::hw_slots`).
pub const CHANNEL_HW_PORT: usize = GROUP_PORT + GROUPS;
pub const CHANNEL_OUTPUTS: usize = CHANNEL_HW_PORT + HW_SLOTS;

/// Bus stage inputs: the channel stage's main sum (0), groups, returns.
pub const BUS_GROUP_IN: usize = 1;
pub const BUS_RETURN_IN: usize = BUS_GROUP_IN + GROUPS;
/// Bus stage outputs: the main mix, then hardware slots.
pub const BUS_HW_PORT: usize = 1;
pub const BUS_OUTPUTS: usize = BUS_HW_PORT + HW_SLOTS;

/// The slot outputs (from `first`) that `params` assigns, zeroed for `n`
/// frames; the rest are left alone (the engine doesn't read them).
fn clear_hw(params: &MixerParams, outputs: &mut [Buf], first: usize, n: usize) -> [bool; HW_SLOTS] {
    let mut used = [false; HW_SLOTS];
    for (s, u) in used.iter_mut().enumerate() {
        if params.hw_slots[s].load(Ordering::Relaxed) > 0
            && let Some(out) = outputs.get_mut(first + s)
        {
            *u = true;
            out[0][..n].fill(0.0);
            out[1][..n].fill(0.0);
        }
    }
    used
}

/// Where a signal routed by `r` lands among `outputs`: the main sum, a
/// group's, or a hardware slot (None: nowhere, e.g. a pair with no slot).
fn destination(params: &MixerParams, r: u32, main: usize, group: Option<usize>, hw: usize) -> Option<usize> {
    if let Some(g) = route::group(r) {
        group.map(|first| first + g)
    } else if let Some(pair) = route::hw(r) {
        params.hw_slot(pair).map(|s| hw + s)
    } else {
        Some(main)
    }
}

/// Smoothed settings of one channel.
#[derive(Clone, Copy)]
struct ChannelState {
    /// Trim, with the polarity.
    trim: f32,
    /// On (not muted): for the pre-fader sends.
    on: f32,
    gain: f32,
    pan_l: f32,
    pan_r: f32,
    send: [f32; SENDS],
    idle: bool,
}

impl Default for ChannelState {
    fn default() -> Self {
        Self {
            trim: 1.0,
            on: 1.0,
            gain: 0.0,
            pan_l: 1.0,
            pan_r: 1.0,
            send: [0.0; SENDS],
            idle: true,
        }
    }
}

/// The channel stage (see above).
pub struct Mixer {
    params: Arc<MixerParams>,
    ch: Box<[ChannelState]>,
    send_master: [f32; SENDS],
}

impl Mixer {
    pub fn new(params: Arc<MixerParams>) -> Self {
        let n = params.channels().min(MAX_INPUTS);
        Self {
            params,
            ch: vec![ChannelState::default(); n].into(),
            send_master: [0.0; SENDS],
        }
    }
}

/// `db` as a gain.
#[inline]
fn db_gain(db: f32) -> f32 {
    if db == 0.0 { 1.0 } else { (db * (std::f32::consts::LN_10 / 20.0)).exp() }
}

impl Processor for Mixer {
    fn process(&mut self, ctx: &ProcessCtx, inputs: &Inputs, outputs: &mut [Buf], n: usize) {
        let r = Ordering::Relaxed;
        let p = &*self.params;
        let count = p.count().min(self.ch.len());
        let k = ctx.smooth;
        for out in outputs.iter_mut().take(CHANNEL_HW_PORT) {
            out[0][..n].fill(0.0);
            out[1][..n].fill(0.0);
        }
        let hw_used = clear_hw(p, outputs, CHANNEL_HW_PORT, n);
        // Channels sent straight to a hardware pair stay out of the main
        // mix: soloing elsewhere doesn't silence them (a click track).
        let any_solo = (0..count).any(|c| p.solo[c].load(r) && route::hw(p.route[c].load(r)).is_none());
        let mut sends = [[[0.0f32; BLOCK]; 2]; SENDS];
        let mut sending = [false; SENDS];

        for c in 0..count {
            let state = &mut self.ch[c];
            let Some([xl, xr]) = inputs.get(c) else {
                state.idle = true;
                continue;
            };
            let to = p.route[c].load(r);
            let direct = route::hw(to).is_some();
            let muted = p.mute[c].load(r);
            let soloed = p.solo[c].load(r);
            let audible = !muted && (direct || !any_solo || soloed);
            let on_t = if audible { 1.0 } else { 0.0 };
            let gain_t = on_t * fader_gain(p.fader[c].get());
            let trim_t = db_gain(p.trim[c].get()) * if p.phase[c].load(r) { -1.0 } else { 1.0 };
            let (pan_lt, pan_rt) = balance(p.pan[c].get());
            let send_t: [f32; SENDS] = std::array::from_fn(|s| fader_gain(p.send(s)[c].get()));
            let pre: [bool; SENDS] = std::array::from_fn(|s| p.pre[s][c].load(r));
            if state.idle {
                *state = ChannelState {
                    trim: trim_t,
                    on: on_t,
                    gain: gain_t,
                    pan_l: pan_lt,
                    pan_r: pan_rt,
                    send: send_t,
                    idle: false,
                };
            }
            let dest = destination(p, to, MAIN_SUM, Some(GROUP_PORT), CHANNEL_HW_PORT);
            let mut st = *state;
            let mut peak = 0.0f32;
            let active: [bool; SENDS] = std::array::from_fn(|s| send_t[s] > 0.0 || st.send[s] > 1e-5);
            let any_pre = (0..SENDS).any(|s| active[s] && pre[s]);
            // The strip first (post-fader, and pre-fader if a send wants
            // it), then each sum in a loop of its own: no branches per
            // sample, and loops the compiler can vectorize.
            let mut post = [[0.0f32; BLOCK]; 2];
            let mut pre_fader = [[0.0f32; BLOCK]; 2];
            for i in 0..n {
                st.trim += (trim_t - st.trim) * k;
                st.on += (on_t - st.on) * k;
                st.gain += (gain_t - st.gain) * k;
                st.pan_l += (pan_lt - st.pan_l) * k;
                st.pan_r += (pan_rt - st.pan_r) * k;
                let (l, r) = (xl[i] * st.trim, xr[i] * st.trim);
                // Stereo inputs: the pan acts as a balance control.
                let (pl, pr) = (l * st.pan_l, r * st.pan_r);
                post[0][i] = pl * st.gain;
                post[1][i] = pr * st.gain;
                peak = peak.max((l * st.gain).abs()).max((r * st.gain).abs());
                if any_pre {
                    pre_fader[0][i] = pl * st.on;
                    pre_fader[1][i] = pr * st.on;
                }
            }
            if let Some(d) = dest {
                for (o, y) in outputs[d].iter_mut().zip(&post) {
                    for (a, b) in o[..n].iter_mut().zip(&y[..n]) {
                        *a += *b;
                    }
                }
            }
            for s in 0..SENDS {
                if !active[s] {
                    st.send[s] = 0.0;
                    continue;
                }
                sending[s] = true;
                let src = if pre[s] { &pre_fader } else { &post };
                let mut g = st.send[s];
                let [sl, sr] = &mut sends[s];
                for i in 0..n {
                    g += (send_t[s] - g) * k;
                    sl[i] += src[0][i] * g;
                    sr[i] += src[1][i] * g;
                }
                st.send[s] = g;
            }
            *state = st;
            p.ch_meter[c].fetch_max(peak);
        }

        // The sends' masters, on their ports and, if routed, a hardware pair.
        for s in 0..SENDS {
            let master_t = fader_gain(p.send_master(s).get());
            let hw = route::hw(p.send_route[s].load(r))
                .and_then(|pair| p.hw_slot(pair))
                .filter(|&slot| hw_used[slot]);
            let mut g = self.send_master[s];
            let mut peak = [0.0f32; 2];
            if sending[s] {
                for i in 0..n {
                    g += (master_t - g) * k;
                    for c in 0..2 {
                        let y = sends[s][c][i] * g;
                        peak[c] = peak[c].max(y.abs());
                        outputs[SEND_PORT + s][c][i] = y;
                        if let Some(slot) = hw {
                            outputs[CHANNEL_HW_PORT + slot][c][i] += y;
                        }
                    }
                }
            } else {
                g = master_t;
            }
            self.send_master[s] = g;
            for (m, v) in p.send_meter(s).iter().zip(peak) {
                m.fetch_max(v);
            }
        }
    }
}

/// Smoothed settings of a group or return.
#[derive(Clone, Copy, Default)]
struct StripState {
    gain: f32,
    pan_l: f32,
    pan_r: f32,
}

/// The bus stage (see above): groups, returns and the main mix.
pub struct MixerBus {
    params: Arc<MixerParams>,
    groups: [StripState; GROUPS],
    returns: [StripState; RETURNS],
    master: f32,
    mono: f32,
}

impl MixerBus {
    pub fn new(params: Arc<MixerParams>) -> Self {
        let r = Ordering::Relaxed;
        let at = |s: &BusStrip| {
            let (pan_l, pan_r) = balance(s.pan.get());
            StripState {
                gain: if s.mute.load(r) { 0.0 } else { fader_gain(s.fader.get()) },
                pan_l,
                pan_r,
            }
        };
        Self {
            groups: std::array::from_fn(|g| at(&params.groups[g])),
            returns: std::array::from_fn(|g| at(&params.returns[g])),
            master: fader_gain(params.master.get()),
            mono: 0.0,
            params,
        }
    }
}

/// Adds strip `s` (input `x`, smoothed in `st`) into `outputs[dest]`.
#[allow(clippy::too_many_arguments)]
fn bus_strip(
    s: &BusStrip,
    st: &mut StripState,
    x: &Buf,
    dest: Option<usize>,
    outputs: &mut [Buf],
    k: f32,
    n: usize,
) {
    let gain_t = if s.mute.load(Ordering::Relaxed) {
        0.0
    } else {
        fader_gain(s.fader.get())
    };
    let (pan_lt, pan_rt) = balance(s.pan.get());
    let mut peak = [0.0f32; 2];
    let mut y = [[0.0f32; BLOCK]; 2];
    for i in 0..n {
        st.gain += (gain_t - st.gain) * k;
        st.pan_l += (pan_lt - st.pan_l) * k;
        st.pan_r += (pan_rt - st.pan_r) * k;
        y[0][i] = x[0][i] * st.gain * st.pan_l;
        y[1][i] = x[1][i] * st.gain * st.pan_r;
        peak[0] = peak[0].max(y[0][i].abs());
        peak[1] = peak[1].max(y[1][i].abs());
    }
    if let Some(d) = dest {
        for (o, y) in outputs[d].iter_mut().zip(&y) {
            for (a, b) in o[..n].iter_mut().zip(&y[..n]) {
                *a += *b;
            }
        }
    }
    for (m, v) in s.meter.iter().zip(peak) {
        m.fetch_max(v);
    }
}

impl Processor for MixerBus {
    fn process(&mut self, ctx: &ProcessCtx, inputs: &Inputs, outputs: &mut [Buf], n: usize) {
        let r = Ordering::Relaxed;
        let p = &*self.params;
        let k = ctx.smooth;
        let hw_used = clear_hw(p, outputs, BUS_HW_PORT, n);
        // The groups something is routed to (a channel or a return): the
        // others are silent, and skipped.
        let mut used = [false; GROUPS];
        for to in p.route.iter().take(p.count()) {
            if let Some(g) = route::group(to.load(r)) {
                used[g] = true;
            }
        }
        for ret in &p.returns {
            if let Some(g) = route::group(ret.route.load(r)) {
                used[g] = true;
            }
        }
        // Groups gather here first, then go on.
        let mut groups = [[[0.0f32; BLOCK]; 2]; GROUPS];
        for (g, sum) in groups.iter_mut().enumerate() {
            if used[g]
                && let Some(x) = inputs.get(BUS_GROUP_IN + g)
            {
                *sum = *x;
            }
        }
        let mut main = [[0.0f32; BLOCK]; 2];
        if let Some(x) = inputs.get(0) {
            main = *x;
        }
        // Main is output 0 while summing; groups use the scratch above.
        outputs[0] = main;
        for (i, s) in p.returns.iter().enumerate() {
            let Some(x) = inputs.get(BUS_RETURN_IN + i) else {
                continue;
            };
            let to = s.route.load(r);
            if let Some(g) = route::group(to) {
                let mut tmp = [groups[g]];
                bus_strip(s, &mut self.returns[i], x, Some(0), &mut tmp, k, n);
                groups[g] = tmp[0];
            } else {
                let dest = destination(p, to, 0, None, BUS_HW_PORT)
                    .filter(|&d| d == 0 || hw_used[d - BUS_HW_PORT]);
                bus_strip(s, &mut self.returns[i], x, dest, outputs, k, n);
            }
        }
        for (g, s) in p.groups.iter().enumerate() {
            if !used[g] {
                continue;
            }
            let dest = destination(p, s.route.load(r), 0, None, BUS_HW_PORT)
                .filter(|&d| d == 0 || hw_used[d - BUS_HW_PORT]);
            let x = groups[g];
            bus_strip(s, &mut self.groups[g], &x, dest, outputs, k, n);
        }

        let master_t = if p.master_mute.load(r) {
            0.0
        } else {
            fader_gain(p.master.get())
        };
        let mono_t = if p.master_mono.load(r) { 1.0 } else { 0.0 };
        let mut peak = [0.0f32; 2];
        let out = &mut outputs[0];
        for i in 0..n {
            self.master += (master_t - self.master) * k;
            self.mono += (mono_t - self.mono) * k;
            let (l, r) = (out[0][i], out[1][i]);
            let m = 0.5 * (l + r);
            let y = [
                (l + (m - l) * self.mono) * self.master,
                (r + (m - r) * self.mono) * self.master,
            ];
            for c in 0..2 {
                out[c][i] = y[c];
                peak[c] = peak[c].max(y[c].abs());
            }
        }
        for (m, v) in p.master_meter.iter().zip(peak) {
            m.fetch_max(v);
        }
    }
}

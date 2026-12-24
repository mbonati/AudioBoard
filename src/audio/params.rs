//! Parameters shared lock-free between the UI thread and the audio thread.
//!
//! The UI writes parameter values into atomics; the audio thread reads them
//! once per block. Meters flow the other way: the audio thread accumulates
//! peaks and the UI drains them every frame.
//!
//! The vocabulary every node shares (atomics, specs, tapers, units and how
//! values read) comes from the node SDK, `audioboard_node::param`.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

pub use audioboard_node::param::{
    AtomicF32, DIVISIONS, FADER_UNITY, NOTE_NAMES, NOTE_VALUES, ParamSpec, SYNC_DIVISIONS, Taper,
    Unit, fader_gain, format_db, format_hz, format_seconds, gain_to_db, note_label, sync_division,
};

// ---------------------------------------------------------------------------
// Oscillator
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Waveform {
    Sine,
    Triangle,
    Saw,
    Square,
    Noise,
}

impl Waveform {
    pub const ALL: [Waveform; 5] = [
        Waveform::Sine,
        Waveform::Triangle,
        Waveform::Saw,
        Waveform::Square,
        Waveform::Noise,
    ];

    pub fn from_u32(v: u32) -> Self {
        Self::ALL.get(v as usize).copied().unwrap_or(Waveform::Sine)
    }

    pub fn name(self) -> &'static str {
        match self {
            Waveform::Sine => "SINE",
            Waveform::Triangle => "TRI",
            Waveform::Saw => "SAW",
            Waveform::Square => "PULSE",
            Waveform::Noise => "NOISE",
        }
    }

    /// What the SHAPE knob does for this waveform.
    pub fn shape_label(self) -> &'static str {
        match self {
            Waveform::Sine | Waveform::Saw => "DRIVE",
            Waveform::Triangle => "SKEW",
            Waveform::Square => "WIDTH",
            Waveform::Noise => "COLOR",
        }
    }
}

pub mod osc {
    pub const FREQ: usize = 0;
    pub const FINE: usize = 1;
    pub const LEVEL: usize = 2;
    pub const SHAPE: usize = 3;
    pub const FM: usize = 4;
    pub const AM: usize = 5;
    pub const COUNT: usize = 6;
}

pub const OSC_PARAMS: [ParamSpec; osc::COUNT] = [
    ParamSpec {
        name: "FREQ",
        min: 0.1,
        max: 20_000.0,
        default: 220.0,
        taper: Taper::Log,
        unit: Unit::Hz,
        bipolar: false,
    },
    ParamSpec {
        name: "FINE",
        min: -100.0,
        max: 100.0,
        default: 0.0,
        taper: Taper::Linear,
        unit: Unit::Cents,
        bipolar: true,
    },
    ParamSpec {
        name: "LEVEL",
        min: 0.0,
        max: 1.0,
        default: 0.5,
        taper: Taper::Linear,
        unit: Unit::Decibel,
        bipolar: false,
    },
    ParamSpec {
        name: "SHAPE",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        taper: Taper::Linear,
        unit: Unit::Percent,
        bipolar: false,
    },
    ParamSpec {
        name: "FM",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        taper: Taper::Linear,
        unit: Unit::Percent,
        bipolar: false,
    },
    ParamSpec {
        name: "AM",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        taper: Taper::Linear,
        unit: Unit::Percent,
        bipolar: false,
    },
];

pub struct OscParams {
    pub wave: AtomicU32,
    pub values: [AtomicF32; osc::COUNT],
    /// Output peak since the UI last looked.
    pub meter: AtomicF32,
}

impl OscParams {
    pub fn new() -> Self {
        Self {
            wave: AtomicU32::new(Waveform::Sine as u32),
            values: std::array::from_fn(|i| AtomicF32::new(OSC_PARAMS[i].default)),
            meter: AtomicF32::new(0.0),
        }
    }

    pub fn get(&self, i: usize) -> f32 {
        self.values[i].get()
    }

    pub fn set(&self, i: usize, v: f32) {
        self.values[i].set(v);
    }

    pub fn waveform(&self) -> Waveform {
        Waveform::from_u32(self.wave.load(Ordering::Relaxed))
    }

    pub fn set_waveform(&self, w: Waveform) {
        self.wave.store(w as u32, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// Mixer
// ---------------------------------------------------------------------------

/// Channels of a new Mixer (it grows to [`MIXER_MAX_CHANNELS`]).
pub const MIXER_CHANNELS: usize = 4;
/// The most channels a Mixer takes (the engine's inputs per node).
pub const MIXER_MAX_CHANNELS: usize = 24;
/// The Console's channels (it shows 12 or all 24).
pub const CONSOLE_CHANNELS: usize = 24;

/// Send buses (A is the AUX output of earlier versions).
pub const SENDS: usize = 4;
/// Group buses (subgroups) a channel can be routed to.
pub const GROUPS: usize = 4;
/// FX returns: stereo inputs that come back after the effects.
pub const RETURNS: usize = 4;
/// Distinct hardware output pairs one mixer can feed (besides the main
/// output).
pub const HW_SLOTS: usize = 8;

/// Where a channel, group, return or send goes (`*.route`).
pub mod route {
    /// The main mix (for a send: only its own output port).
    pub const MAIN: u32 = 0;
    /// Group `g` (0-based): `GROUP + g`.
    pub const GROUP: u32 = 1;
    /// A hardware output pair: `HW + p`, `p` the pair (channels `2p`,
    /// `2p + 1`, 0-based), straight to the device.
    pub const HW: u32 = 256;

    pub fn group(r: u32) -> Option<usize> {
        (GROUP..GROUP + super::GROUPS as u32)
            .contains(&r)
            .then(|| (r - GROUP) as usize)
    }

    pub fn hw(r: u32) -> Option<usize> {
        (r >= HW).then(|| (r - HW) as usize)
    }
}

// FADER_UNITY and fader_gain (the fader law) come from the node SDK.

/// A group bus or an FX return: a stereo strip of its own.
pub struct BusStrip {
    pub fader: AtomicF32,
    pub pan: AtomicF32,
    pub mute: AtomicBool,
    /// See [`route`]: the main mix, a group (returns only) or a hardware pair.
    pub route: AtomicU32,
    pub meter: [AtomicF32; 2],
}

impl BusStrip {
    fn new() -> Self {
        Self {
            fader: AtomicF32::new(FADER_UNITY),
            pan: AtomicF32::new(0.0),
            mute: AtomicBool::new(false),
            route: AtomicU32::new(route::MAIN),
            meter: std::array::from_fn(|_| AtomicF32::new(0.0)),
        }
    }

    fn copy_from(&self, o: &Self) {
        let r = Ordering::Relaxed;
        self.fader.set(o.fader.get());
        self.pan.set(o.pan.get());
        self.mute.store(o.mute.load(r), r);
        self.route.store(o.route.load(r), r);
    }
}

/// A mixer's settings, for any number of channels (up to its capacity,
/// [`MixerParams::channels`]; [`MixerParams::count`] are in use).
///
/// Each channel: input trim and phase, fader, pan, mute and solo, four
/// sends (pre or post fader) and a destination: the main mix, a group or
/// a hardware output pair. Sends A–D leave on their own ports (and,
/// optionally, a hardware pair, e.g. a headphone cue mix); the FX returns
/// come back on inputs of their own; groups and returns end in the main mix
/// or on a hardware pair. Levels use the fader law.
pub struct MixerParams {
    pub fader: Box<[AtomicF32]>,
    pub pan: Box<[AtomicF32]>,
    pub mute: Box<[AtomicBool]>,
    pub solo: Box<[AtomicBool]>,
    /// Send A (the AUX send).
    pub aux: Box<[AtomicF32]>,
    /// Sends B, C and D.
    pub more_sends: [Box<[AtomicF32]>; SENDS - 1],
    /// Each send taken before the fader (per send, per channel).
    pub pre: [Box<[AtomicBool]>; SENDS],
    /// Input gain in dB.
    pub trim: Box<[AtomicF32]>,
    /// Polarity inverted.
    pub phase: Box<[AtomicBool]>,
    /// Where each channel goes (see [`route`]).
    pub route: Box<[AtomicU32]>,
    /// Channels in use (the rest have no input port).
    pub count: AtomicUsize,
    pub master: AtomicF32,
    /// Silences the main output (the sends go on).
    pub master_mute: AtomicBool,
    /// The main output summed to mono.
    pub master_mono: AtomicBool,
    /// Send A's master (the AUX level).
    pub aux_master: AtomicF32,
    /// Sends B–D's masters.
    pub more_masters: [AtomicF32; SENDS - 1],
    /// Each send's hardware pair too (see [`route`]: MAIN is none).
    pub send_route: [AtomicU32; SENDS],
    pub groups: [BusStrip; GROUPS],
    pub returns: [BusStrip; RETURNS],
    /// The hardware pairs in use, as the UI assigned them (pair + 1; 0:
    /// free). Both stages of the mixer write slot `s` on output
    /// `HW_PORT + s`, which the engine sends to that pair.
    pub hw_slots: [AtomicU32; HW_SLOTS],
    pub ch_meter: Box<[AtomicF32]>,
    pub master_meter: [AtomicF32; 2],
    pub aux_meter: [AtomicF32; 2],
    pub more_meters: [[AtomicF32; 2]; SENDS - 1],
}

impl MixerParams {
    pub fn new(channels: usize) -> Self {
        let each = |v: f32| (0..channels).map(|_| AtomicF32::new(v)).collect();
        let flags = || (0..channels).map(|_| AtomicBool::new(false)).collect();
        let pair = || std::array::from_fn(|_| AtomicF32::new(0.0));
        Self {
            fader: each(FADER_UNITY),
            pan: each(0.0),
            mute: flags(),
            solo: flags(),
            aux: each(0.0),
            more_sends: std::array::from_fn(|_| each(0.0)),
            pre: std::array::from_fn(|_| flags()),
            trim: each(0.0),
            phase: flags(),
            route: (0..channels).map(|_| AtomicU32::new(route::MAIN)).collect(),
            count: AtomicUsize::new(channels),
            master: AtomicF32::new(FADER_UNITY),
            master_mute: AtomicBool::new(false),
            master_mono: AtomicBool::new(false),
            aux_master: AtomicF32::new(FADER_UNITY),
            more_masters: std::array::from_fn(|_| AtomicF32::new(FADER_UNITY)),
            send_route: std::array::from_fn(|_| AtomicU32::new(route::MAIN)),
            groups: std::array::from_fn(|_| BusStrip::new()),
            returns: std::array::from_fn(|_| BusStrip::new()),
            hw_slots: std::array::from_fn(|_| AtomicU32::new(0)),
            ch_meter: each(0.0),
            master_meter: pair(),
            aux_meter: pair(),
            more_meters: std::array::from_fn(|_| pair()),
        }
    }

    /// Channels it can hold.
    pub fn channels(&self) -> usize {
        self.fader.len()
    }

    /// Channels in use.
    pub fn count(&self) -> usize {
        self.count.load(Ordering::Relaxed).clamp(1, self.channels())
    }

    pub fn set_count(&self, n: usize) {
        self.count
            .store(n.clamp(1, self.channels()), Ordering::Relaxed);
    }

    /// Send `s`'s level on each channel (0: A, the AUX send).
    pub fn send(&self, s: usize) -> &[AtomicF32] {
        if s == 0 {
            &self.aux
        } else {
            &self.more_sends[s - 1]
        }
    }

    /// Send `s`'s master level.
    pub fn send_master(&self, s: usize) -> &AtomicF32 {
        if s == 0 {
            &self.aux_master
        } else {
            &self.more_masters[s - 1]
        }
    }

    pub fn send_meter(&self, s: usize) -> &[AtomicF32; 2] {
        if s == 0 {
            &self.aux_meter
        } else {
            &self.more_meters[s - 1]
        }
    }

    /// The hardware pairs any channel, send, group or return goes to.
    pub fn hw_pairs(&self) -> Vec<usize> {
        let r = Ordering::Relaxed;
        let n = self.count();
        let mut pairs: Vec<usize> = self.route[..n]
            .iter()
            .chain(&self.send_route)
            .chain(self.groups.iter().map(|g| &g.route))
            .chain(self.returns.iter().map(|g| &g.route))
            .filter_map(|x| route::hw(x.load(r)))
            .collect();
        pairs.sort_unstable();
        pairs.dedup();
        pairs.truncate(HW_SLOTS);
        pairs
    }

    /// Gives each hardware pair in use a slot (keeping the slots of those
    /// already placed); returns `(slot, pair)` for every slot in use.
    pub fn assign_hw(&self) -> Vec<(usize, usize)> {
        let r = Ordering::Relaxed;
        let wanted = self.hw_pairs();
        let mut slots: [Option<usize>; HW_SLOTS] = std::array::from_fn(|s| {
            let v = self.hw_slots[s].load(r);
            (v > 0)
                .then(|| v as usize - 1)
                .filter(|p| wanted.contains(p))
        });
        for p in wanted {
            if !slots.contains(&Some(p))
                && let Some(free) = slots.iter().position(Option::is_none)
            {
                slots[free] = Some(p);
            }
        }
        for (slot, v) in self.hw_slots.iter().zip(&slots) {
            slot.store(v.map_or(0, |p| p as u32 + 1), r);
        }
        slots
            .iter()
            .enumerate()
            .filter_map(|(s, p)| p.map(|p| (s, p)))
            .collect()
    }

    /// The slot of hardware pair `pair`, if it has one.
    #[inline]
    pub fn hw_slot(&self, pair: usize) -> Option<usize> {
        let want = pair as u32 + 1;
        self.hw_slots
            .iter()
            .position(|s| s.load(Ordering::Relaxed) == want)
    }

    /// A new set with the same settings (duplicating a mixer).
    pub fn copy(&self) -> Self {
        let p = Self::new(self.channels());
        p.copy_from(self);
        p
    }

    /// Takes `o`'s settings (as many channels as both have).
    pub fn copy_from(&self, o: &Self) {
        let r = Ordering::Relaxed;
        for ch in 0..self.channels().min(o.channels()) {
            p_set(&self.fader[ch], &o.fader[ch]);
            p_set(&self.pan[ch], &o.pan[ch]);
            p_set(&self.trim[ch], &o.trim[ch]);
            for s in 0..SENDS {
                p_set(&self.send(s)[ch], &o.send(s)[ch]);
                self.pre[s][ch].store(o.pre[s][ch].load(r), r);
            }
            self.mute[ch].store(o.mute[ch].load(r), r);
            self.solo[ch].store(o.solo[ch].load(r), r);
            self.phase[ch].store(o.phase[ch].load(r), r);
            self.route[ch].store(o.route[ch].load(r), r);
        }
        self.set_count(o.count());
        self.master.set(o.master.get());
        self.master_mute.store(o.master_mute.load(r), r);
        self.master_mono.store(o.master_mono.load(r), r);
        for s in 0..SENDS {
            p_set(self.send_master(s), o.send_master(s));
            self.send_route[s].store(o.send_route[s].load(r), r);
        }
        for (a, b) in self.groups.iter().zip(&o.groups) {
            a.copy_from(b);
        }
        for (a, b) in self.returns.iter().zip(&o.returns) {
            a.copy_from(b);
        }
        self.assign_hw();
    }
}

fn p_set(to: &AtomicF32, from: &AtomicF32) {
    to.set(from.get());
}

// ---------------------------------------------------------------------------
// Engine-wide shared state
// ---------------------------------------------------------------------------

const SCOPE_LEN: usize = 8192; // power of two

/// Ring buffer of the final mono output, read by the monitor panel.
pub struct Scope {
    buf: Box<[AtomicF32]>,
    pos: AtomicUsize,
}

impl Scope {
    fn new() -> Self {
        Self {
            buf: (0..SCOPE_LEN).map(|_| AtomicF32::new(0.0)).collect(),
            pos: AtomicUsize::new(0),
        }
    }

    pub fn write(&self, samples: &[f32]) {
        let mut p = self.pos.load(Ordering::Relaxed);
        for &s in samples {
            self.buf[p & (SCOPE_LEN - 1)].set(s);
            p = p.wrapping_add(1);
        }
        self.pos.store(p, Ordering::Release);
    }

    /// How many samples have been written so far (wrapping): with
    /// [`Self::sample`], a reader can follow the new ones.
    pub fn written(&self) -> usize {
        self.pos.load(Ordering::Acquire)
    }

    /// The sample written at count `i` (see [`Self::written`]); only the
    /// last [`SCOPE_LEN`] are kept.
    pub fn sample(&self, i: usize) -> f32 {
        self.buf[i & (SCOPE_LEN - 1)].get()
    }

    /// Samples the scope keeps.
    pub const LEN: usize = SCOPE_LEN;

    /// Copies the most recent `len` samples (oldest first) into `out`.
    pub fn snapshot(&self, out: &mut Vec<f32>, len: usize) {
        let len = len.min(SCOPE_LEN);
        let end = self.pos.load(Ordering::Acquire);
        out.clear();
        out.extend((0..len).map(|i| {
            let idx = end.wrapping_sub(len).wrapping_add(i);
            self.buf[idx & (SCOPE_LEN - 1)].get()
        }));
    }
}

/// Tempo of a new patch, in BPM.
pub const DEFAULT_TEMPO: f32 = 90.0;
/// Slowest and fastest tempo, in beats per minute.
pub const TEMPO_RANGE: (f32, f32) = (20.0, 300.0);

pub struct EngineShared {
    /// The transport is playing: sources sound and sequencers run. Stopped,
    /// the engine keeps running, so effects and instruments ring out.
    pub running: AtomicBool,
    /// Bumped by Stop: the transport goes back to beat 0, and sequencers
    /// start over on the next Start.
    pub rewinds: AtomicU32,
    /// Transport tempo in BPM, shared by sequencers and arpeggiators.
    pub tempo: AtomicF32,
    /// Transport position in beats (wrapped), for the UI's beat light.
    pub beat: AtomicF32,
    /// DSP load: time spent rendering / time available (0..1+).
    pub load: AtomicF32,
    /// Highest load of one callback since the UI last looked.
    pub peak_load: AtomicF32,
    /// Callbacks that took longer than the audio they produced lasts: the
    /// output ran dry, an audible dropout.
    pub overloads: AtomicU32,
    /// Frames in the last callback: the device's actual buffer size.
    pub frames: AtomicU32,
    /// Deepest gain reduction of the output limiter (dB, positive) since
    /// the UI last looked.
    pub limiting: AtomicF32,
    /// The board's output level (linear), before the limiter.
    pub output: AtomicF32,
    /// When the first frame of the pass being rendered is heard
    /// (`sync::now_ns` time), for the MIDI sent out.
    pub pass_at: AtomicU64,
    pub scope: Scope,
    /// Where the output goes while the board is being recorded.
    pub tap: super::record::Tap,
    /// What the audio input captures, for the Audio In nodes.
    pub input: super::input::Capture,
    /// MIDI sync: the external clock followed, and the engine's timeline
    /// for the clock sent out.
    pub sync: super::sync::SyncShared,
    /// The song: the last cue applied and the transport's position.
    pub song: super::cue::SongShared,
    /// How the engine uses the processor's cores.
    pub cpu: CpuStats,
}

/// How the engine spreads its work over cores (see `engine::PARALLEL`),
/// for the status bar.
pub struct CpuStats {
    /// Threads the engine can render on: the audio thread and its workers.
    pub threads: AtomicU32,
    /// Most threads that ran nodes in one pass since the UI last looked.
    pub cores: AtomicU32,
    /// Time spent in nodes over the time available, all cores together,
    /// smoothed: past 1 only when several cores share it.
    pub work: AtomicF32,
    /// Passes are being spread over several cores (the patch is heavy
    /// enough, see `engine::PARALLEL_LOAD`).
    pub spreading: AtomicBool,
    /// Nodes in the last pass: running, and resting unheard.
    pub running: AtomicU32,
    pub resting: AtomicU32,
    /// Callbacks rendered so far.
    pub callbacks: AtomicU32,
}

impl Default for CpuStats {
    fn default() -> Self {
        Self {
            threads: AtomicU32::new(1),
            cores: AtomicU32::new(0),
            work: AtomicF32::new(0.0),
            spreading: AtomicBool::new(false),
            running: AtomicU32::new(0),
            resting: AtomicU32::new(0),
            callbacks: AtomicU32::new(0),
        }
    }
}

impl EngineShared {
    pub fn new() -> Self {
        Self {
            running: AtomicBool::new(true),
            rewinds: AtomicU32::new(0),
            tempo: AtomicF32::new(DEFAULT_TEMPO),
            beat: AtomicF32::new(0.0),
            load: AtomicF32::new(0.0),
            peak_load: AtomicF32::new(0.0),
            overloads: AtomicU32::new(0),
            frames: AtomicU32::new(0),
            limiting: AtomicF32::new(0.0),
            output: AtomicF32::new(1.0),
            pass_at: AtomicU64::new(0),
            scope: Scope::new(),
            tap: super::record::Tap::new(),
            input: super::input::Capture::new(),
            sync: super::sync::SyncShared::new(),
            song: Default::default(),
            cpu: CpuStats::default(),
        }
    }
}

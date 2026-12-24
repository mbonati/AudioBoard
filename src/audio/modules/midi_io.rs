//! MIDI I/O: an external MIDI device on the board, both ways.
//!
//! - **Out**: what arrives on the node's MIDI input (a sequencer, an
//!   arpeggiator, any generator) goes to the MIDI output chosen, on the
//!   channels it came on or on every channel picked.
//! - **In**: what the MIDI input chosen (or all of them) sends comes out of
//!   the node's MIDI output, from the channels picked.
//!
//! The two halves are independent and are two nodes in the engine ([`In`],
//! [`Out`]), so a keyboard can play an arpeggiator that plays the same
//! device back without closing a loop.
//!
//! Every note-off goes where its note-on went, whatever moved meanwhile
//! (channels, TRANSPOSE, the device), and unplugging the cable ends the notes
//! sounding. The clock and transport come in; they are not sent out here
//! (Settings → Sync does that).

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use super::{ModuleDef, ModuleParams};
use crate::audio::engine::{Buf, Inputs, MidiBuf, ProcessCtx, Processor};
use crate::audio::midi::MidiState;
use crate::audio::midi_ports::{self as ports, BlockClock, Event, INPUT, OUTPUT, frames_ns};
use crate::audio::params::{EngineShared, ParamSpec, Unit};

pub const IN_TRANSPOSE: usize = 0;
pub const OUT_TRANSPOSE: usize = 1;

const PARAMS: [ParamSpec; 2] = [
    ParamSpec::lin("IN TRANSP", -24.0, 24.0, 0.0, Unit::Semitones).bipolar(),
    ParamSpec::lin("OUT TRANSP", -24.0, 24.0, 0.0, Unit::Semitones).bipolar(),
];

pub mod data {
    /// The channels taken in, a bit each (0: all of them).
    pub const IN_CHANNELS: usize = 0;
    /// The channels sent on, a bit each (0: the one each message came on).
    pub const OUT_CHANNELS: usize = 1;
}

pub mod viz {
    /// Activity per channel, dying away (16 values each).
    pub const IN: usize = 0;
    pub const OUT: usize = 16;
    /// The last message each way, packed (see `packed`; 0: none yet).
    pub const IN_LAST: usize = 32;
    pub const OUT_LAST: usize = 33;
    pub const LEN: usize = 34;
}

pub static DEF: ModuleDef = ModuleDef {
    name: "MIDI I/O",
    prefix: "MIDI I/O",
    hint: "external device, in and out",
    inputs: &[],
    outputs: &[],
    params: &PARAMS,
    cv_depth: &[],
    modes: &[],
    toggle: None,
    toggle_default: false,
    map: false,
    midi_in: true,
    midi_out: true,
    data: &[0.0; 2],
    display_h: 0.0,
    controls_h: 0.0,
    viz: viz::LEN,
};

/// The channels set in `data[i]`, a bit each.
pub fn channels(p: &ModuleParams, i: usize) -> u16 {
    p.data[i].get().clamp(0.0, 65_535.0) as u16
}

/// Three bytes in an f32, exactly (24 bits).
fn packed([a, b, c]: [u8; 3]) -> f32 {
    ((a as u32) << 16 | (b as u32) << 8 | c as u32) as f32
}

/// The last message shown on `viz[i]`, if there was one.
pub fn last(p: &ModuleParams, i: usize) -> Option<[u8; 3]> {
    let v = p.viz[i].get() as u32;
    (v != 0).then_some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// The activity lights of one side.
struct Lights {
    first: usize,
    last: usize,
}

impl Lights {
    fn fade(&self, p: &ModuleParams, n: usize, sample_rate: f32) {
        let k = (-(n as f32) / (0.12 * sample_rate)).exp();
        for v in &p.viz[self.first..self.first + 16] {
            let x = v.get();
            if x > 0.0 {
                v.set(if x < 0.01 { 0.0 } else { x * k });
            }
        }
    }

    fn message(&self, p: &ModuleParams, msg: [u8; 3]) {
        p.viz[self.first + (msg[0] & 0x0F) as usize].set(1.0);
        p.viz[self.last].set(packed(msg));
        p.meter.fetch_max(0.5);
    }
}

/// Every channel's 128 keys.
const KEYS: usize = 16 * 128;

fn key(status: u8, note: u8) -> usize {
    (status & 0x0F) as usize * 128 + (note & 0x7F) as usize
}

fn transposed(note: u8, by: i32) -> u8 {
    (note as i32 + by).clamp(0, 127) as u8
}

// ---------------------------------------------------------------------------
// In
// ---------------------------------------------------------------------------

/// The device → the node's MIDI output.
pub struct In {
    params: Arc<ModuleParams>,
    midi: Arc<MidiState>,
    cursor: u32,
    out: MidiBuf,
    /// The input and channels listened to, as of the last block.
    from: (u8, u16),
    /// The note sent for each key held.
    sent: Box<[Option<u8>]>,
}

impl In {
    pub fn new(params: Arc<ModuleParams>, midi: Arc<MidiState>) -> Self {
        Self {
            from: (params.ports.id(INPUT), channels(&params, data::IN_CHANNELS)),
            params,
            cursor: midi.stream_head(),
            midi,
            out: MidiBuf::default(),
            sent: vec![None; KEYS].into_boxed_slice(),
        }
    }
}

const IN_LIGHTS: Lights = Lights { first: viz::IN, last: viz::IN_LAST };

impl Processor for In {
    fn process(&mut self, ctx: &ProcessCtx, _inputs: &Inputs, _outputs: &mut [Buf], n: usize) {
        self.out.clear();
        let p = &*self.params;
        IN_LIGHTS.fade(p, n, ctx.sample_rate);
        let from = (p.ports.id(INPUT), channels(p, data::IN_CHANNELS));
        let Self { midi, cursor, out, sent, .. } = self;
        if from != self.from {
            // Whoever held a key may not be heard letting it go.
            self.from = from;
            for (k, s) in sent.iter_mut().enumerate() {
                if let Some(note) = s.take() {
                    out.push(0, [0x80 | (k / 128) as u8, note, 0]);
                }
            }
        }
        let (port, mask) = from;
        let transpose = p.get(IN_TRANSPOSE).round() as i32;
        midi.read_stream_from(cursor, |source, [status, d1, d2]| {
            if port == ports::NONE || (port != ports::ANY && port != source) {
                return;
            }
            // The clock and transport are on no channel: they always pass.
            if status >= 0xF0 {
                out.push(0, [status, d1, d2]);
                return;
            }
            if mask != 0 && mask & (1 << (status & 0x0F)) == 0 {
                return;
            }
            let k = key(status, d1);
            let msg = match status & 0xF0 {
                0x90 if d2 > 0 => {
                    let note = transposed(d1, transpose);
                    if let Some(old) = sent[k].replace(note).filter(|&old| old != note) {
                        out.push(0, [0x80 | status & 0x0F, old, 0]);
                    }
                    [status, note, d2]
                }
                0x80 | 0x90 => match sent[k].take() {
                    Some(note) => [status, note, d2],
                    None => return,
                },
                0xA0 => match sent[k] {
                    Some(note) => [status, note, d2],
                    None => return,
                },
                _ => [status, d1, d2],
            };
            out.push(0, msg);
            IN_LIGHTS.message(p, msg);
        });
    }

    fn midi_out(&self) -> Option<&MidiBuf> {
        Some(&self.out)
    }
}

// ---------------------------------------------------------------------------
// Out
// ---------------------------------------------------------------------------

const OUT_LIGHTS: Lights = Lights { first: viz::OUT, last: viz::OUT_LAST };

/// The node's MIDI input → the device.
pub struct Out {
    params: Arc<ModuleParams>,
    shared: Arc<EngineShared>,
    out: ports::Out,
    clock: BlockClock,
    connected: bool,
    port: u8,
    panics: u32,
    /// For each key held on the cable: the note sent, and on which channels.
    sent: Box<[(u8, u16)]>,
    /// How many keys hold each note of the device (channels may merge).
    holds: Box<[u8]>,
}

impl Out {
    pub fn new(params: Arc<ModuleParams>, shared: Arc<EngineShared>, out: ports::Out) -> Self {
        Self {
            port: params.ports.id(OUTPUT),
            panics: params.ports.panics.load(Relaxed),
            params,
            shared,
            out,
            clock: BlockClock::default(),
            connected: false,
            sent: vec![(0, 0); KEYS].into_boxed_slice(),
            holds: vec![0; KEYS].into_boxed_slice(),
        }
    }

    fn send(&mut self, at: u64, data: [u8; 3]) {
        let at_ns = self.clock.in_order(at);
        self.out.send(Event { at_ns, port: self.port, data });
    }

    /// Ends what key `k` of the cable sounds, where no other key holds it.
    fn release(&mut self, k: usize, at: u64, velocity: u8) {
        let (note, mask) = std::mem::take(&mut self.sent[k]);
        for ch in (0..16u8).filter(|c| mask & (1 << c) != 0) {
            let held = &mut self.holds[key(ch, note)];
            *held = held.saturating_sub(1);
            if *held == 0 {
                self.send(at, [0x80 | ch, note, velocity]);
            }
        }
    }

    fn release_all(&mut self, at: u64) {
        for k in 0..KEYS {
            if self.sent[k].1 != 0 {
                self.release(k, at, 0);
            }
        }
    }
}

impl Processor for Out {
    fn process(&mut self, ctx: &ProcessCtx, inputs: &Inputs, _outputs: &mut [Buf], n: usize) {
        let params = self.params.clone();
        let p = &*params;
        let sr = ctx.sample_rate;
        OUT_LIGHTS.fade(p, n, sr);
        let start = self.clock.block(self.shared.pass_at.load(Relaxed), n, sr);
        let port = p.ports.id(OUTPUT);
        if port != self.port || (self.connected && !inputs.midi_connected) {
            self.release_all(start);
            self.port = port;
        }
        self.connected = inputs.midi_connected;
        let panics = p.ports.panics.load(Relaxed);
        if panics != self.panics {
            self.panics = panics;
            self.release_all(start);
            if port != ports::NONE {
                for ch in 0..16 {
                    // Sustain off, all notes off, all sound off.
                    for cc in [64, 123, 120] {
                        self.send(start, [0xB0 | ch, cc, 0]);
                    }
                }
            }
        }
        if port == ports::NONE {
            return;
        }
        let picked = channels(p, data::OUT_CHANNELS);
        let transpose = p.get(OUT_TRANSPOSE).round() as i32;
        for e in inputs.midi.events() {
            let [status, d1, d2] = e.data;
            // The clock and transport: sent by the clock output (Sync).
            if !(0x80..0xF0).contains(&status) {
                continue;
            }
            let at = start + frames_ns(e.frame as usize, sr);
            let mask = if picked == 0 { 1 << (status & 0x0F) } else { picked };
            let k = key(status, d1);
            let (kind, note, mask) = match status & 0xF0 {
                0x90 if d2 > 0 => {
                    self.release(k, at, 0);
                    let note = transposed(d1, transpose);
                    self.sent[k] = (note, mask);
                    for ch in (0..16u8).filter(|c| mask & (1 << c) != 0) {
                        let held = &mut self.holds[key(ch, note)];
                        *held = held.saturating_add(1);
                    }
                    (0x90, note, mask)
                }
                0x80 | 0x90 => {
                    self.release(k, at, d2);
                    continue;
                }
                0xA0 => (0xA0, self.sent[k].0, self.sent[k].1),
                kind => (kind, d1, mask),
            };
            for ch in (0..16u8).filter(|c| mask & (1 << c) != 0) {
                let msg = [kind | ch, note, d2];
                self.send(at, msg);
                OUT_LIGHTS.message(p, msg);
            }
        }
    }
}

impl Drop for Out {
    /// Deleted (or the project closed) with notes sounding.
    fn drop(&mut self) {
        self.release_all(0);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use egui::pos2;

    use super::*;
    use crate::audio::modules::ModuleKind;
    use crate::audio::{self, AudioHandle, engine::Engine};
    use crate::graph::{Graph, MIDI_PORT, NodeKind, PortRef};

    fn setup() -> (Graph, AudioHandle, Engine) {
        let (a, e) = audio::offline(Arc::new(EngineShared::new()), 48_000);
        (Graph::default(), a, e)
    }

    fn params(g: &Graph, id: u32) -> Arc<ModuleParams> {
        match &g.node(id).unwrap().kind {
            NodeKind::Module(m) => m.params.clone(),
            _ => panic!("not a module"),
        }
    }

    fn midi(node: u32) -> PortRef {
        PortRef { node, port: MIDI_PORT }
    }

    fn add(g: &mut Graph, a: &AudioHandle, kind: ModuleKind) -> (u32, Arc<ModuleParams>) {
        let id = g.add_module(kind, pos2(0.0, 0.0), a);
        (id, params(g, id))
    }

    fn render(e: &mut Engine, frames: usize) {
        e.render(&mut vec![0.0f32; frames * 2], 2);
    }

    fn sent(a: &AudioHandle) -> Vec<[u8; 3]> {
        a.midi_out.take().iter().map(|e| e.data).collect()
    }

    /// The keyboard (MIDI In) into a MIDI I/O sending to "test out".
    fn keyboard_out() -> (Graph, AudioHandle, Engine, u32, Arc<ModuleParams>) {
        let (mut g, a, mut e) = setup();
        let (keys, _) = add(&mut g, &a, ModuleKind::MidiIn);
        let (io, p) = add(&mut g, &a, ModuleKind::MidiIo);
        p.ports.set(OUTPUT, "test out");
        assert!(g.connect(midi(keys), midi(io), &a));
        render(&mut e, 256);
        (g, a, e, io, p)
    }

    #[test]
    fn notes_go_out_as_played_or_on_the_channels_picked() {
        let (_g, a, mut e, _, p) = keyboard_out();
        a.midi.handle(&[0x92, 60, 100]);
        a.midi.handle(&[0xB2, 1, 64]);
        a.midi.handle(&[0xF8]);
        render(&mut e, 256);
        assert_eq!(sent(&a), [[0x92, 60, 100], [0xB2, 1, 64]], "as played, without the clock");
        // Moved while the key is held: its note-off goes where it sounds.
        p.data[data::OUT_CHANNELS].set(0b1000_0001 as f32);
        p.set(OUT_TRANSPOSE, 12.0);
        a.midi.handle(&[0x82, 60, 30]);
        a.midi.handle(&[0x92, 62, 90]);
        a.midi.handle(&[0x82, 62, 0]);
        render(&mut e, 256);
        assert_eq!(
            sent(&a),
            [[0x82, 60, 30], [0x90, 74, 90], [0x97, 74, 90], [0x80, 74, 0], [0x87, 74, 0]]
        );
    }

    #[test]
    fn merged_channels_hold_a_note_until_the_last_key() {
        let (mut g, a, mut e, io, p) = keyboard_out();
        // From another node's IN, which keeps the channels apart.
        let (from, q) = add(&mut g, &a, ModuleKind::MidiIo);
        q.ports.set(INPUT, ports::ANY_NAME);
        assert!(g.connect(midi(from), midi(io), &a));
        p.data[data::OUT_CHANNELS].set(1.0);
        render(&mut e, 256);
        for m in [[0x90, 60, 100], [0x91, 60, 100], [0x80, 60, 0]] {
            a.midi.handle(&m);
        }
        render(&mut e, 256);
        assert_eq!(sent(&a), [[0x90, 60, 100], [0x90, 60, 100]]);
        a.midi.handle(&[0x81, 60, 0]);
        render(&mut e, 256);
        assert_eq!(sent(&a), [[0x80, 60, 0]]);
    }

    #[test]
    fn no_note_is_left_sounding() {
        // The cable unplugged, another device chosen, the node deleted, PANIC.
        for case in 0..4 {
            let (mut g, a, mut e, io, p) = keyboard_out();
            a.midi.handle(&[0x90, 60, 100]);
            render(&mut e, 256);
            assert_eq!(sent(&a), [[0x90, 60, 100]]);
            let old = p.ports.id(OUTPUT);
            match case {
                0 => g.disconnect(g.cables[0], &a),
                1 => p.ports.set(OUTPUT, "another"),
                2 => g.remove_node(io, &a),
                _ => _ = p.ports.panics.fetch_add(1, Relaxed),
            }
            render(&mut e, 256);
            drop(e);
            let events = a.midi_out.take();
            assert_eq!((events[0].data, events[0].port), ([0x80, 60, 0], old), "case {case}");
            assert_eq!(events.len(), if case == 3 { 1 + 48 } else { 1 });
        }
    }

    #[test]
    fn it_takes_in_one_device_and_its_channels() {
        // One node's IN into another's OUT, to see what comes in.
        let (mut g, a, mut e) = setup();
        let (from, p) = add(&mut g, &a, ModuleKind::MidiIo);
        let (to, q) = add(&mut g, &a, ModuleKind::MidiIo);
        q.ports.set(OUTPUT, "test out");
        p.ports.set(INPUT, "keys A");
        p.set(IN_TRANSPOSE, -12.0);
        assert!(g.connect(midi(from), midi(to), &a));
        render(&mut e, 256);
        let (ka, kb) = (ports::port_id("keys A"), ports::port_id("keys B"));
        a.midi.handle_from(ka, &[0x90, 60, 100]);
        a.midi.handle_from(kb, &[0x90, 70, 100]);
        a.midi.handle_from(ka, &[0x91, 61, 100]);
        render(&mut e, 256);
        assert_eq!(sent(&a), [[0x90, 48, 100], [0x91, 49, 100]]);
        // Only channel 2: what channel 1 held ends.
        p.data[data::IN_CHANNELS].set(2.0);
        render(&mut e, 256);
        assert_eq!(sent(&a), [[0x80, 48, 0], [0x81, 49, 0]]);
        a.midi.handle_from(ka, &[0x90, 60, 100]);
        a.midi.handle_from(ka, &[0x91, 61, 100]);
        render(&mut e, 256);
        assert_eq!(sent(&a), [[0x91, 49, 100]]);
        // Every input, then none.
        p.ports.set(INPUT, ports::ANY_NAME);
        a.midi.handle_from(kb, &[0x91, 70, 100]);
        render(&mut e, 256);
        assert_eq!(sent(&a), [[0x81, 49, 0], [0x91, 58, 100]]);
        p.ports.set(INPUT, "");
        render(&mut e, 256);
        sent(&a);
        a.midi.handle_from(kb, &[0x91, 71, 100]);
        render(&mut e, 256);
        assert!(sent(&a).is_empty());
    }

    #[test]
    fn a_device_plays_itself_through_an_arpeggiator() {
        let (mut g, a, mut e) = setup();
        let (io, p) = add(&mut g, &a, ModuleKind::MidiIo);
        let (arp, _) = add(&mut g, &a, ModuleKind::Arpeggiator);
        p.ports.set(INPUT, "synth");
        p.ports.set(OUTPUT, "synth");
        assert!(g.connect(midi(io), midi(arp), &a));
        assert!(g.connect(midi(arp), midi(io), &a), "its halves are apart");
        render(&mut e, 256);
        a.midi.handle_from(ports::port_id("synth"), &[0x90, 60, 100]);
        render(&mut e, 48_000);
        assert!(sent(&a).iter().any(|m| m[0] == 0x90 && m[1] == 60));
        // Whoever walks the cables gets to the end of them.
        assert_eq!(crate::ui::layout::plan(&g, None).len(), 2);
        let map = crate::tracks::TrackMap::build(&g);
        assert!(map.locate(io).is_some() && map.locate(arp).is_some());
        // Deleting it from a track joins nothing: its sides are apart.
        crate::tracks::remove(&mut g, io, &a);
        assert!(g.cables.is_empty());
    }

    #[test]
    fn notes_leave_when_they_are_heard() {
        let (mut g, a, mut e) = setup();
        let (seq, _) = add(&mut g, &a, ModuleKind::Sequencer);
        let (io, p) = add(&mut g, &a, ModuleKind::MidiIo);
        p.ports.set(OUTPUT, "test out");
        g.connect(midi(seq), midi(io), &a);
        a.shared.tempo.set(120.0);
        // One callback: its frames follow one another on one clock.
        render(&mut e, 96_000);
        let t = a.shared.sync.timeline();
        let events = a.midi_out.take();
        let on: Vec<u64> = events.iter().filter(|e| e.data[0] == 0x90).map(|e| e.at_ns).collect();
        assert!(on.len() >= 4, "{on:?}");
        for at in on {
            assert!(at >= t.at_ns + t.latency_ns);
            // On a sixteenth of the beat, to a frame or so.
            let beat = t.heard_beat(at) * 4.0;
            assert!((beat - beat.round()).abs() < 0.001, "{beat}");
        }
        assert!(events.is_sorted_by_key(|e| e.at_ns));
    }

    #[test]
    fn devices_and_channels_are_saved_and_copied() {
        let (mut g, a, _e) = setup();
        let (io, p) = add(&mut g, &a, ModuleKind::MidiIo);
        p.ports.set(INPUT, ports::ANY_NAME);
        p.ports.set(OUTPUT, "A synth");
        p.data[data::OUT_CHANNELS].set(65_535.0);
        p.set(OUT_TRANSPOSE, -5.0);
        let same = |q: &ModuleParams| {
            assert_eq!(q.ports.name(INPUT), ports::ANY_NAME);
            assert_eq!(q.ports.id(OUTPUT), ports::port_id("A synth"));
            assert_eq!(channels(q, data::OUT_CHANNELS), 65_535);
            assert_eq!(q.get(OUT_TRANSPOSE), -5.0);
        };
        let copy = g.duplicate(io, &a).unwrap();
        same(&params(&g, copy));
        let project = crate::project::snapshot(&g);
        let mut h = Graph::default();
        assert_eq!(crate::project::restore(&mut h, &project, &a), 0);
        assert_eq!(h.nodes.len(), 2);
        same(&params(&h, h.nodes[0].id));
        assert_eq!(crate::project::snapshot(&h), project);
    }

    #[test]
    fn the_panel_picks_channels() {
        let (mut g, a, _e) = setup();
        let (io, p) = add(&mut g, &a, ModuleKind::MidiIo);
        let ctx = egui::Context::default();
        let frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let painter = ui.painter().clone();
                let hits = Default::default();
                let v = crate::ui::nodes::NodeView {
                    ui,
                    painter: &painter,
                    min: egui::Pos2::ZERO,
                    z: 1.0,
                    node: io,
                    hits: &hits,
                    tempo: 90.0,
                };
                let NodeKind::Module(m) = &g.node(io).unwrap().kind else { unreachable!() };
                crate::ui::midi_io::draw(&v, io, egui::Color32::WHITE, m, (false, false));
            });
            out.textures_delta.clear();
        };
        let click = |x: f32, y: f32| {
            let pos = pos2(x, y);
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            frame(vec![egui::Event::PointerMoved(pos)]);
            frame(vec![button(true)]);
            frame(vec![button(false)]);
        };
        click(20.0, 124.0);
        click(20.0, 143.0);
        assert_eq!(channels(&p, data::OUT_CHANNELS), 1 | 1 << 8);
        click(20.0, 124.0);
        assert_eq!(channels(&p, data::OUT_CHANNELS), 1 << 8);
        click(180.0, 104.0);
        assert_eq!(channels(&p, data::OUT_CHANNELS), 0);
        click(420.0, 124.0);
        assert_eq!(channels(&p, data::IN_CHANNELS), 1 << 7);
        click(180.0, 182.0);
        assert_eq!(p.ports.panics.load(Relaxed), 1);
    }

    /// Through the system's MIDI: a virtual keyboard in, a virtual synth
    /// out, both ways in one node. `cargo test -- --ignored midi_io_end`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn midi_io_end_to_end() {
        use midir::os::unix::{VirtualInput, VirtualOutput};
        use std::sync::Mutex;
        let (mut g, mut a, mut e) = setup();
        a.midi_out = Arc::new(ports::MidiOut::start());
        let mut keys = midir::MidiOutput::new("AB test").unwrap().create_virtual("AB Test Keys").unwrap();
        let heard = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let log = heard.clone();
        let _synth = midir::MidiInput::new("AB test")
            .unwrap()
            .create_virtual("AB Test Synth", move |_, m, _| log.lock().unwrap().push(m.to_vec()), ())
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let mut inputs = crate::audio::midi::MidiInputs::new();
        inputs.rescan(&a.midi, &a.shared, || {});
        assert!(ports::system().inputs.iter().any(|n| n == "AB Test Keys"));
        assert!(crate::audio::sync::output_names().iter().any(|n| n == "AB Test Synth"));

        let (io, p) = add(&mut g, &a, ModuleKind::MidiIo);
        let (back, q) = add(&mut g, &a, ModuleKind::MidiIo);
        p.ports.set(INPUT, "AB Test Keys");
        q.ports.set(OUTPUT, "AB Test Synth");
        q.data[data::OUT_CHANNELS].set(4.0);
        assert!(g.connect(midi(io), midi(back), &a));
        a.midi_out.open(vec![(q.ports.id(OUTPUT), "AB Test Synth".into())]);
        render(&mut e, 256);
        std::thread::sleep(Duration::from_millis(200));
        for m in [&[0x90, 60, 100][..], &[0xC0, 7], &[0x80, 60, 0], &[0x90, 64, 80]] {
            keys.send(m).unwrap();
        }
        std::thread::sleep(Duration::from_millis(100));
        render(&mut e, 256);
        std::thread::sleep(Duration::from_millis(200));
        let first: Vec<Vec<u8>> = std::mem::take(&mut heard.lock().unwrap());
        assert_eq!(
            first,
            [vec![0x92, 60, 100], vec![0xC2, 7], vec![0x82, 60, 0], vec![0x92, 64, 80]]
        );
        // Quitting with a key held ends its note.
        a.midi_out.shut_down();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(*heard.lock().unwrap(), [vec![0x82, 64, 0]]);
    }
}

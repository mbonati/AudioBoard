//! MIDI In: the MIDI keyboard on a MIDI cable, so it can be patched into
//! an arpeggiator or a VST instrument. CHANNEL picks one channel (or all),
//! TRANSPOSE shifts the notes; controllers and pitch bend pass through.

use std::sync::Arc;

use super::steps::{Held, publish_notes, viz};
use super::{ModuleDef, ModuleParams};
use crate::audio::engine::{Buf, Inputs, MidiBuf, ProcessCtx, Processor};
use crate::audio::midi::MidiState;
use crate::audio::params::{ParamSpec, Unit};

pub const CHANNEL: usize = 0;
pub const TRANSPOSE: usize = 1;

const PARAMS: [ParamSpec; 2] = [
    ParamSpec::lin("CHANNEL", 0.0, 16.0, 0.0, Unit::Channel),
    ParamSpec::lin("TRANSPOSE", -24.0, 24.0, 0.0, Unit::Semitones).bipolar(),
];

pub static DEF: ModuleDef = ModuleDef {
    name: "MIDI In",
    prefix: "MIDI IN",
    hint: "keyboard → MIDI cable",
    inputs: &[],
    outputs: &[],
    params: &PARAMS,
    cv_depth: &[],
    modes: &[],
    toggle: None,
    toggle_default: false,
    map: false,
    midi_in: false,
    midi_out: true,
    data: &[],
    display_h: 42.0,
    controls_h: 0.0,
    viz: viz::LEN,
};

pub struct MidiIn {
    params: Arc<ModuleParams>,
    midi: Arc<MidiState>,
    cursor: u32,
    out: MidiBuf,
    /// The note sent for each key held, 128 per MIDI channel (the same key
    /// can be held on several), so its note-off matches even if TRANSPOSE
    /// moved meanwhile.
    sent: Box<[Option<u8>]>,
    held: Held,
}

impl MidiIn {
    pub fn new(params: Arc<ModuleParams>, midi: Arc<MidiState>) -> Self {
        Self {
            params,
            cursor: midi.stream_head(),
            midi,
            out: MidiBuf::default(),
            sent: vec![None; 16 * 128].into_boxed_slice(),
            held: Held::new(),
        }
    }
}

impl Processor for MidiIn {
    fn process(&mut self, _ctx: &ProcessCtx, _inputs: &Inputs, _outputs: &mut [Buf], _n: usize) {
        self.out.clear();
        let p = &self.params;
        let channel = p.get(CHANNEL).round() as u8;
        let transpose = p.get(TRANSPOSE).round() as i32;
        let Self {
            midi,
            cursor,
            out,
            sent,
            held,
            ..
        } = self;
        midi.read_stream(cursor, |[status, d1, d2]| {
            // The clock and transport are on no channel: they always pass.
            if channel > 0 && status < 0xF0 && status & 0x0F != channel - 1 {
                return;
            }
            let key = (status & 0x0F) as usize * 128 + (d1 as usize & 0x7F);
            match status & 0xF0 {
                0x90 if d2 > 0 => {
                    let note = (d1 as i32 + transpose).clamp(0, 127) as u8;
                    sent[key] = Some(note);
                    held.press(note);
                    out.push(0, [status, note, d2]);
                }
                0x80 | 0x90 => {
                    if let Some(note) = sent[key].take() {
                        // Lit until no channel holds it.
                        if !sent.contains(&Some(note)) {
                            held.release(note);
                        }
                        out.push(0, [status, note, d2]);
                    }
                }
                0xA0 => {
                    if let Some(note) = sent[key] {
                        out.push(0, [status, note, d2]);
                    }
                }
                _ => out.push(0, [status, d1, d2]),
            }
        });
        publish_notes(p, held.notes().last().copied(), held.notes());
    }

    fn midi_out(&self) -> Option<&MidiBuf> {
        Some(&self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::engine::BLOCK;
    use crate::audio::modules::ModuleKind;

    #[test]
    fn a_key_held_on_two_channels_ends_on_both() {
        let midi = Arc::new(MidiState::new());
        let p = Arc::new(ModuleParams::new(ModuleKind::MidiIn));
        let mut node = MidiIn::new(p.clone(), midi.clone());
        let ctx = ProcessCtx {
            sample_rate: 48_000.0,
            smooth: 1.0,
            beat: 0.0,
            beats_per_sample: 0.0,
            playing: true,
            restart: false,
        };
        let inputs = Inputs {
            bufs: [[[0.0; BLOCK]; 2]; crate::audio::engine::MAX_INPUTS],
            connected: [false; crate::audio::engine::MAX_INPUTS],
            midi: MidiBuf::default(),
            midi_connected: false,
        };
        let mut play = |msgs: &[[u8; 3]]| -> Vec<[u8; 3]> {
            for m in msgs {
                midi.handle(m);
            }
            node.process(&ctx, &inputs, &mut [], BLOCK);
            node.out.events().iter().map(|e| e.data).collect()
        };
        let shown = || p.viz[viz::COUNT].get();

        p.set(TRANSPOSE, 12.0);
        let on = play(&[[0x90, 60, 100], [0x91, 60, 90]]);
        assert_eq!(on, [[0x90, 72, 100], [0x91, 72, 90]]);
        // TRANSPOSE moved while they are held: the note-offs still match.
        p.set(TRANSPOSE, 0.0);
        assert_eq!(play(&[[0x80, 60, 0]]), [[0x80, 72, 0]]);
        assert_eq!(shown(), 1.0, "still held on channel 2");
        assert_eq!(play(&[[0x81, 60, 0]]), [[0x81, 72, 0]]);
        assert_eq!(shown(), 0.0);
        // A note-off with nothing held sends nothing.
        assert!(play(&[[0x81, 60, 0]]).is_empty());
    }
}

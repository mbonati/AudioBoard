// The "Showcase" demo: a piece written for AudioBoard and played by it.
//
//   cargo test --release --bin audioboard make_showcase -- --ignored --nocapture
//
// 1. The score: seven sections, 72 bars at 90 BPM, from D minor up to
//    E minor and home again (see `CHORDS`, `lead`).
// 2. The stems: each part played by AudioBoard's own instruments (Sibyl,
//    Quartz, Fjord, Pops 66) in the offline engine, from the score, and
//    kept as MP3 in demos/Showcase/stems: they are ours, free to ship.
// 3. The board: three Stems nodes play them, cut into scene slices, and
//    live nodes play over them (Drone, Stormo, Sibyl, Quartz, Aether,
//    Vesper, Automa, Orrery, MIDIcer, Colloid, Larsen…) through a mixer
//    with groups, sends and returns; seven scenes and a song arrange it all,
//    with a key change. Saved as demos/Showcase/Showcase.audioboard.
//
// Included into src/tests.rs (it uses the tests' helpers); the test is
// ignored, run by hand when the demo changes.

mod showcase {
    use super::*;
    use crate::audio::modules::{
        aether, fjord, midi_in, midicer, orrery, quartz, sequencer, sibyl, stems, stormo, vesper,
    };
    use crate::audio::params::{FADER_UNITY, route};
    use crate::graph::MIDI_PORT;
    use crate::song::{self, Song, Step, Then};
    use egui::Pos2;
    use std::path::{Path, PathBuf};

    pub const BPM: f32 = 90.0;
    pub const SR: u32 = 44_100;
    /// Seconds per beat.
    pub const SPB: f64 = 60.0 / BPM as f64;
    pub const BARS: u32 = 72;
    /// Rendered past the last bar, for the tails.
    const TAIL: f64 = 6.0;

    /// A section of the piece: its name, first bar, length in bars and key
    /// (a pitch class; the song's home key is D).
    pub struct Section {
        pub name: &'static str,
        pub bar: u32,
        pub bars: u32,
        pub key: u8,
        pub morph: u32,
    }

    pub const D: u8 = 2;
    pub const E: u8 = 4;

    pub const SECTIONS: [Section; 7] = [
        Section { name: "Dawn", bar: 0, bars: 8, key: D, morph: 0 },
        Section { name: "Tide", bar: 8, bars: 16, key: D, morph: 1 },
        Section { name: "Ascent", bar: 24, bars: 8, key: D, morph: 2 },
        Section { name: "Bloom", bar: 32, bars: 16, key: E, morph: 0 },
        Section { name: "Drift", bar: 48, bars: 8, key: D, morph: 1 },
        Section { name: "Homecoming", bar: 56, bars: 8, key: D, morph: 1 },
        Section { name: "Afterglow", bar: 64, bars: 8, key: D, morph: 2 },
    ];

    // Voicings, around the middle of the keyboard.
    const DM9: [u8; 5] = [50, 53, 57, 60, 64];
    const DM7: [u8; 5] = [50, 53, 57, 60, 65];
    const BBMAJ7: [u8; 5] = [46, 50, 53, 57, 62];
    const FMAJ7: [u8; 5] = [48, 53, 57, 60, 64];
    const CADD9: [u8; 5] = [48, 52, 55, 62, 64];
    const GM9: [u8; 5] = [50, 53, 57, 58, 62];
    const A7SUS: [u8; 5] = [52, 55, 57, 62, 64];
    const A7: [u8; 5] = [52, 55, 57, 61, 64];
    const C6: [u8; 5] = [48, 52, 55, 57, 64];
    const A7B9: [u8; 5] = [49, 52, 55, 58, 64];
    const EM9: [u8; 5] = [52, 55, 59, 62, 66];
    const CMAJ7: [u8; 5] = [48, 52, 55, 59, 64];
    const G: [u8; 5] = [50, 55, 59, 62, 67];
    const DADD9: [u8; 5] = [50, 54, 57, 62, 64];
    const BM7: [u8; 5] = [47, 50, 54, 57, 62];
    const DMADD9: [u8; 5] = [50, 57, 62, 64, 65];
    const BBMAJ7S11: [u8; 5] = [46, 53, 57, 62, 64];

    /// The harmony: (first bar, bars, bass note, voicing).
    pub const CHORDS: &[(f64, f64, u8, [u8; 5])] = &[
        // Dawn: i9 – VImaj7 – iv9 – V7sus4 → V7
        (0.0, 2.0, 38, DM9),
        (2.0, 2.0, 34, BBMAJ7),
        (4.0, 2.0, 31, GM9),
        (6.0, 1.0, 33, A7SUS),
        (7.0, 1.0, 33, A7),
        // Tide: i – VI – III – VII, twice
        (8.0, 2.0, 38, DM7),
        (10.0, 2.0, 34, BBMAJ7),
        (12.0, 2.0, 41, FMAJ7),
        (14.0, 2.0, 36, CADD9),
        (16.0, 2.0, 38, DM7),
        (18.0, 2.0, 34, BBMAJ7),
        (20.0, 2.0, 41, FMAJ7),
        (22.0, 2.0, 36, CADD9),
        // Ascent: iv9 – VI – VII6 – V7♭9, the lift
        (24.0, 2.0, 31, GM9),
        (26.0, 2.0, 34, BBMAJ7),
        (28.0, 2.0, 36, C6),
        (30.0, 2.0, 33, A7B9),
        // Bloom, a step up in E minor: i9 – VI – III – VII, twice
        (32.0, 2.0, 40, EM9),
        (34.0, 2.0, 36, CMAJ7),
        (36.0, 2.0, 43, G),
        (38.0, 2.0, 38, DADD9),
        (40.0, 2.0, 40, EM9),
        (42.0, 2.0, 36, CMAJ7),
        (44.0, 2.0, 43, G),
        (46.0, 2.0, 38, DADD9),
        // Drift: the bass walks down C – B – B♭ – A, back to D's dominant
        (48.0, 2.0, 36, CMAJ7),
        (50.0, 2.0, 35, BM7),
        (52.0, 2.0, 34, BBMAJ7),
        (54.0, 1.0, 33, A7SUS),
        (55.0, 1.0, 33, A7),
        // Homecoming
        (56.0, 2.0, 38, DM9),
        (58.0, 2.0, 34, BBMAJ7),
        (60.0, 2.0, 31, GM9),
        (62.0, 1.0, 33, A7SUS),
        (63.0, 1.0, 33, A7),
        // Afterglow: i(add9) – VImaj7♯11 – i(add9)
        (64.0, 2.0, 38, DMADD9),
        (66.0, 2.0, 34, BBMAJ7S11),
        (68.0, 4.0, 38, DMADD9),
    ];

    /// A note of the score, in beats.
    #[derive(Clone, Copy, Debug)]
    pub struct N {
        pub at: f64,
        pub len: f64,
        pub key: u8,
        pub vel: u8,
    }

    fn n(at: f64, len: f64, key: u8, vel: u8) -> N {
        N { at, len, key, vel }
    }

    fn beat(bar: f64) -> f64 {
        bar * 4.0
    }

    /// The section a bar is in.
    fn section(bar: f64) -> &'static str {
        SECTIONS
            .iter()
            .rev()
            .find(|s| bar >= s.bar as f64)
            .map_or("Dawn", |s| s.name)
    }

    /// A small, repeatable wobble (0…1) for velocities.
    fn wobble(i: usize) -> f32 {
        let x = (i as f32 * 12.9898).sin() * 43_758.547;
        x - x.floor()
    }

    // -------------------------------------------------------------------
    // The parts
    // -------------------------------------------------------------------

    /// Held chords, every section; softer at the ends, full in Bloom.
    pub fn pads() -> Vec<N> {
        let mut out = Vec::new();
        for &(bar, bars, _, v) in CHORDS {
            let vel = match section(bar) {
                "Dawn" | "Afterglow" => 62,
                "Bloom" => 88,
                "Drift" => 66,
                _ => 76,
            };
            for k in v {
                out.push(n(beat(bar), beat(bars) + 0.15, k, vel));
            }
        }
        out
    }

    /// Strings, the top of each voicing an octave up, in the sections that
    /// lift: Ascent (swelling), Bloom and Homecoming.
    pub fn strings() -> Vec<N> {
        let mut out = Vec::new();
        for &(bar, bars, _, v) in CHORDS {
            let vel = match section(bar) {
                "Ascent" => 60 + ((bar - 24.0) * 7.0) as u8,
                "Bloom" => 96,
                "Homecoming" => 84,
                _ => continue,
            };
            for &k in &v[2..] {
                out.push(n(beat(bar), beat(bars) + 0.1, k + 12, vel));
            }
        }
        out
    }

    /// The bass: a pulse that grows with the piece.
    pub fn bass() -> Vec<N> {
        let mut out = Vec::new();
        for &(bar, bars, root, _) in CHORDS {
            let name = section(bar);
            for b in 0..bars as usize {
                let t = beat(bar + b as f64);
                let i = (bar as usize + b) * 8;
                let v = |base: u8, k: usize| base.saturating_sub((wobble(i + k) * 10.0) as u8);
                match name {
                    "Dawn" => {
                        if bar >= 4.0 && b == 0 {
                            out.push(n(t, beat(bars) - 0.1, root, 70));
                        }
                    }
                    "Tide" if bar < 16.0 => out.push(n(t, 3.8, root, v(84, 0))),
                    "Tide" | "Homecoming" => {
                        out.push(n(t, 1.4, root, v(100, 0)));
                        out.push(n(t + 1.5, 0.4, root + 12, v(80, 1)));
                        out.push(n(t + 2.5, 0.4, root, v(88, 2)));
                        out.push(n(t + 3.0, 0.9, root + 7, v(86, 3)));
                    }
                    "Ascent" => {
                        for e in 0..8 {
                            let vel = 70 + ((bar - 24.0) * 5.0) as u8 + (e % 2 == 0) as u8 * 14;
                            out.push(n(t + e as f64 * 0.5, 0.42, root, vel));
                        }
                    }
                    "Bloom" => {
                        for e in 0..8 {
                            let k = if e % 4 == 3 { root + 12 } else { root };
                            out.push(n(t + e as f64 * 0.5, 0.4, k, v(104 - (e % 2) as u8 * 16, e)));
                        }
                    }
                    "Drift" => {
                        if b == 0 {
                            out.push(n(t, beat(bars) - 0.1, root, 76));
                        }
                    }
                    "Afterglow" => {
                        if bar == 64.0 && b == 0 {
                            out.push(n(t, 7.5, root, 72));
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }

    /// The arpeggiated pulse: the chords held for Sibyl's arpeggiator, on
    /// the board's clock.
    pub fn pulse() -> Vec<N> {
        let mut out = Vec::new();
        for &(bar, bars, _, v) in CHORDS {
            let vel = match section(bar) {
                "Tide" if bar >= 16.0 => 78,
                "Ascent" => 84,
                "Bloom" => 96,
                "Homecoming" => 88,
                _ => continue,
            };
            for &k in &v[1..] {
                out.push(n(beat(bar), beat(bars) - 0.05, k + 12, vel));
            }
        }
        out
    }

    /// Keys: a broken-chord figure in the quiet sections.
    pub fn keys() -> Vec<N> {
        let mut out = Vec::new();
        let figure = [0usize, 2, 4, 3, 1, 4, 2, 3];
        for &(bar, bars, _, v) in CHORDS {
            let (vel, every) = match section(bar) {
                "Dawn" if bar >= 2.0 => (64, 1),
                "Tide" if bar < 16.0 => (58, 2),
                "Drift" => (76, 1),
                "Afterglow" => (60, 1),
                _ => continue,
            };
            for b in 0..bars as usize {
                if b % every != 0 {
                    continue;
                }
                let t = beat(bar + b as f64);
                for (e, &d) in figure.iter().enumerate() {
                    let k = v[d] + 12;
                    let i = (bar as usize + b) * 8 + e;
                    let accent = if e == 0 { 14 } else { 0 };
                    out.push(n(t + e as f64 * 0.5, 0.9, k, vel + accent - (wobble(i) * 12.0) as u8));
                }
            }
        }
        out
    }

    /// The melody, as (beats, note; 0 a rest) from a bar on.
    fn phrase(out: &mut Vec<N>, bar: f64, notes: &[(f64, u8)], shift: i8, vel: u8) {
        let mut t = beat(bar);
        for (i, &(len, k)) in notes.iter().enumerate() {
            if k > 0 {
                let key = (k as i8 + shift) as u8;
                let accent = if (t % 4.0).abs() < 1e-6 { 8 } else { 0 };
                out.push(n(t, len * 0.96, key, vel + accent - (wobble(i + bar as usize) * 8.0) as u8));
            }
            t += len;
        }
    }

    /// The theme over i – VI – III – VII (in D minor), first and second time.
    const THEME_A: &[(f64, u8)] = &[
        (1.5, 69), (0.5, 67), (1.0, 65), (1.0, 64), (3.0, 62), (1.0, 0),
        (1.0, 65), (1.0, 69), (2.0, 74), (1.5, 72), (0.5, 69), (2.0, 65),
        (1.0, 64), (1.0, 65), (1.0, 69), (1.0, 72), (3.0, 76), (1.0, 74),
        (1.5, 72), (0.5, 74), (1.0, 76), (1.0, 67), (4.0, 74),
    ];
    const THEME_B: &[(f64, u8)] = &[
        (1.5, 74), (0.5, 72), (1.0, 69), (1.0, 65), (3.0, 69), (1.0, 0),
        (1.0, 70), (1.0, 74), (2.0, 77), (1.5, 76), (0.5, 74), (2.0, 72),
        (1.0, 72), (1.0, 69), (1.0, 72), (1.0, 77), (2.0, 76), (2.0, 72),
        (1.5, 79), (0.5, 77), (1.0, 76), (1.0, 74), (4.0, 76),
    ];
    /// Over iv9 – VI – VII6 – V7♭9: long notes climbing to the leading tone.
    const ASCENT: &[(f64, u8)] = &[
        (2.0, 70), (2.0, 74), (4.0, 77),
        (2.0, 77), (2.0, 76), (4.0, 74),
        (2.0, 76), (2.0, 79), (4.0, 81),
        (2.0, 79), (1.0, 77), (1.0, 76), (4.0, 73),
    ];
    /// Homecoming: the theme's opening, then home through iv9 and V7.
    const HOME: &[(f64, u8)] = &[
        (1.5, 69), (0.5, 67), (1.0, 65), (1.0, 64), (3.0, 62), (1.0, 0),
        (1.0, 65), (1.0, 69), (2.0, 74), (1.5, 72), (0.5, 69), (2.0, 65),
        (1.0, 70), (1.0, 69), (1.0, 67), (1.0, 65), (3.0, 74), (1.0, 0),
        (2.0, 76), (2.0, 73), (4.0, 69),
    ];
    const AFTER: &[(f64, u8)] = &[(4.0, 69), (4.0, 74), (8.0, 76), (16.0, 74)];

    pub fn lead() -> Vec<N> {
        let mut out = Vec::new();
        phrase(&mut out, 8.0, THEME_A, 0, 84);
        phrase(&mut out, 16.0, THEME_B, 0, 92);
        phrase(&mut out, 24.0, ASCENT, 0, 90);
        // Bloom: the theme a step up, in E minor, then its answer.
        phrase(&mut out, 32.0, THEME_A, 2, 100);
        phrase(&mut out, 40.0, THEME_B, 2, 106);
        phrase(&mut out, 56.0, HOME, 0, 90);
        phrase(&mut out, 64.0, AFTER, 0, 70);
        out
    }

    /// Risers into the sections that lift.
    pub fn risers() -> Vec<N> {
        vec![
            n(beat(6.0), 8.0, 50, 90),
            n(beat(30.0), 8.0, 57, 100),
            n(beat(46.0), 8.0, 52, 80),
            n(beat(54.0), 8.0, 57, 90),
        ]
    }

    /// Bells high above, a few notes of each chord, in the open sections.
    pub fn bells() -> Vec<N> {
        let mut out = Vec::new();
        for (c, &(bar, bars, _, v)) in CHORDS.iter().enumerate() {
            if !matches!(section(bar), "Dawn" | "Drift" | "Afterglow" | "Bloom") {
                continue;
            }
            let steps = (bars * 4.0) as usize;
            for s in (0..steps).step_by(3) {
                let i = c * 31 + s;
                if wobble(i) < 0.45 {
                    continue;
                }
                let k = v[(wobble(i + 7) * 5.0) as usize % 5] + 24;
                out.push(n(beat(bar) + s as f64, 2.5, k, 50 + (wobble(i + 3) * 30.0) as u8));
            }
        }
        out
    }

    /// Drums: Fjord (kick 36, snare 38, toms 50 and 47) on channel 10, Pops
    /// 66 (hats 42, tambourine 54, rim 37, cymbals 49 and 51, claves 75,
    /// conga 63) on channel 11.
    pub fn drums() -> (Vec<N>, Vec<N>) {
        let (mut fj, mut pops) = (Vec::new(), Vec::new());
        for bar in 0..BARS {
            let t = beat(bar as f64);
            let name = section(bar as f64);
            let i = bar as usize * 16;
            let w = |k: usize, span: u8| (wobble(i + k) * span as f32) as u8;
            let last = |s: &Section| bar == s.bar + s.bars - 1;
            let sec = SECTIONS.iter().find(|s| s.name == name).unwrap();
            match name {
                "Tide" => {
                    for e in 0..8 {
                        pops.push(n(t + e as f64 * 0.5, 0.2, 42, if e % 2 == 0 { 58 } else { 40 } + w(e, 8)));
                    }
                    if bar >= 12 {
                        pops.push(n(t + 2.0, 0.2, 37, 70 + w(9, 10)));
                    }
                    if bar >= 16 {
                        fj.push(n(t, 0.3, 36, 112));
                        fj.push(n(t + 1.5, 0.3, 36, 92 + w(1, 10)));
                        fj.push(n(t + 2.0, 0.3, 38, 104 + w(2, 12)));
                        if bar == 16 {
                            pops.push(n(t, 1.0, 49, 96));
                        }
                    }
                }
                "Ascent" => {
                    let rise = (bar - 24) as u8 * 6;
                    for q in 0..4 {
                        fj.push(n(t + q as f64, 0.3, 36, 96 + rise / 2));
                    }
                    for s in 0..16 {
                        pops.push(n(t + s as f64 * 0.25, 0.1, 42, 34 + rise + if s % 4 == 0 { 16 } else { 0 } + w(s, 6)));
                    }
                    if last(sec) {
                        // A snare roll swelling into Bloom.
                        for s in 0..16 {
                            fj.push(n(t + s as f64 * 0.25, 0.1, 38, 40 + s as u8 * 5));
                        }
                    } else {
                        fj.push(n(t + 2.0, 0.3, 38, 100));
                    }
                }
                "Bloom" | "Homecoming" => {
                    let full = name == "Bloom";
                    if bar == sec.bar || (full && bar == 40) {
                        pops.push(n(t, 2.0, 49, 112));
                    }
                    fj.push(n(t, 0.3, 36, 118));
                    fj.push(n(t + 1.5, 0.3, 36, 96 + w(1, 12)));
                    fj.push(n(t + 2.5, 0.3, 36, 104 + w(2, 10)));
                    if full {
                        fj.push(n(t + 1.0, 0.3, 38, 110 + w(3, 10)));
                        fj.push(n(t + 3.0, 0.3, 38, 116));
                        pops.push(n(t + 1.0, 0.3, 54, 60));
                        pops.push(n(t + 3.0, 0.3, 54, 64));
                    } else {
                        fj.push(n(t + 2.0, 0.3, 38, 112));
                    }
                    for s in 0..16 {
                        let acc = if s % 4 == 2 { 22 } else if s % 2 == 0 { 10 } else { 0 };
                        pops.push(n(t + s as f64 * 0.25, 0.1, 42, 40 + acc + w(s + 4, 8)));
                    }
                    pops.push(n(t + 0.5, 0.2, 51, 50));
                    pops.push(n(t + 2.5, 0.2, 51, 46));
                    if last(sec) || (full && bar == 39) {
                        // A tom fill over the last two beats.
                        for (s, k) in [50u8, 50, 47, 47, 50, 47, 47, 36].iter().enumerate() {
                            fj.push(n(t + 2.0 + s as f64 * 0.25, 0.2, *k, 90 + s as u8 * 4));
                        }
                    }
                }
                "Drift" => {
                    for s in 0..16 {
                        pops.push(n(t + s as f64 * 0.25, 0.1, 54, 26 + if s % 4 == 2 { 18 } else { 0 } + w(s, 10)));
                    }
                    pops.push(n(t + 2.0, 0.2, 37, 62));
                    if bar % 2 == 1 {
                        pops.push(n(t + 3.5, 0.2, 75, 54));
                    }
                }
                "Afterglow" if bar == 64 => {
                    pops.push(n(t, 4.0, 49, 84));
                    fj.push(n(t, 0.5, 36, 100));
                }
                _ => {}
            }
        }
        (fj, pops)
    }

    // -------------------------------------------------------------------
    // Rendering
    // -------------------------------------------------------------------

    /// MIDI events, (beat, message), on `channel` (0-based).
    fn events(notes: &[N], channel: u8) -> Vec<(f64, [u8; 3])> {
        let mut ev: Vec<(f64, [u8; 3])> = notes
            .iter()
            .flat_map(|x| {
                [
                    (x.at, [0x90 | channel, x.key, x.vel.clamp(1, 127)]),
                    (x.at + x.len, [0x80 | channel, x.key, 0]),
                ]
            })
            .collect();
        // Note-offs before note-ons at the same time (retriggers).
        ev.sort_by(|a, b| a.0.total_cmp(&b.0).then((a.1[0] & 0xF0 == 0x90).cmp(&(b.1[0] & 0xF0 == 0x90))));
        ev
    }

    /// Plays `parts` (notes, channel) on the board `build` makes (its
    /// audio into the given mixer) and records the main output.
    pub fn render(
        build: impl FnOnce(&mut Graph, &AudioHandle, u32),
        parts: &[(&[N], u8)],
        seconds: f64,
    ) -> (Vec<f32>, Vec<f32>) {
        render_at(BPM, build, parts, seconds)
    }

    /// [`render`] at another tempo.
    pub fn render_at(
        bpm: f32,
        build: impl FnOnce(&mut Graph, &AudioHandle, u32),
        parts: &[(&[N], u8)],
        seconds: f64,
    ) -> (Vec<f32>, Vec<f32>) {
        let spb = 60.0 / bpm as f64;
        let (a, mut e) = audio::offline(Arc::new(EngineShared::new()), SR);
        let mut g = Graph::default();
        g.tempo = bpm;
        a.shared.tempo.set(bpm);
        let mixer = g.add_mixer(pos2(900.0, 0.0), &a);
        build(&mut g, &a, mixer);
        let mut ev: Vec<(f64, [u8; 3])> = parts.iter().flat_map(|(p, ch)| events(p, *ch)).collect();
        ev.sort_by(|a, b| a.0.total_cmp(&b.0));
        // Let the nodes settle (programs, buffers) before the transport starts.
        let chunk = 32usize;
        let mut buf = vec![0.0f32; chunk * 2];
        for _ in 0..(SR as usize / 4 / chunk) {
            e.render(&mut buf, 2);
        }
        a.shared.running.store(true, Ordering::Relaxed);
        let frames = (seconds * SR as f64) as usize;
        let (mut left, mut right) = (Vec::with_capacity(frames), Vec::with_capacity(frames));
        let mut next = 0;
        let mut done = 0;
        while done < frames {
            let beat_now = done as f64 / SR as f64 / spb;
            let beat_end = (done + chunk) as f64 / SR as f64 / spb;
            while next < ev.len() && ev[next].0 < beat_end {
                let _ = beat_now;
                a.midi.handle(&ev[next].1);
                next += 1;
            }
            e.render(&mut buf, 2);
            for f in buf.chunks(2) {
                left.push(f[0]);
                right.push(f[1]);
            }
            done += chunk;
        }
        (left, right)
    }

    /// A Sibyl on `program` into channel 1.
    fn sibyl_with(program: &'static str) -> impl FnOnce(&mut Graph, &AudioHandle, u32) {
        move |g, a, mixer| {
            let s = g.add_module(ModuleKind::Sibyl, pos2(0.0, 0.0), a);
            let p = module_params(g, s);
            let k = (0..sibyl::PROGRAMS)
                .find(|&k| sibyl::bank::name(k) == program)
                .unwrap_or_else(|| panic!("no Sibyl program {program}"));
            sibyl::load_program(&p, k);
            g.connect(port(s, 0), port(mixer, 0), a);
        }
    }

    /// A Quartz on `voice` into channel 1.
    fn quartz_with(voice: &'static str) -> impl FnOnce(&mut Graph, &AudioHandle, u32) {
        move |g, a, mixer| {
            let q = g.add_module(ModuleKind::Quartz, pos2(0.0, 0.0), a);
            let p = module_params(g, q);
            let k = quartz::VOICES
                .iter()
                .position(|v| v.name == voice)
                .unwrap_or_else(|| panic!("no Quartz voice {voice}"));
            quartz::load_voice(&p, k);
            g.connect(port(q, 0), port(mixer, 0), a);
        }
    }

    /// Pops 66 plays only the notes it is sent (no preset rhythm).
    pub fn silence_pops(p: &ModuleParams) {
        use crate::audio::modules::pops;
        for i in pops::data::RHYTHM..pops::data::PATTERN {
            p.data[i].set(0.0);
        }
        p.data[pops::data::SOURCE].set(0.0);
    }

    /// Fjord and Pops 66, each behind a MIDI In listening to its channel.
    fn drum_kit(g: &mut Graph, a: &AudioHandle, mixer: u32) {
        let fj = g.add_module(ModuleKind::Fjord, pos2(0.0, 0.0), a);
        let pops = g.add_module(ModuleKind::Pops, pos2(0.0, 300.0), a);
        let pf = module_params(g, fj);
        let k = fjord::bank::FACTORY
            .iter()
            .position(|p| p.name == "Maple Studio")
            .expect("Fjord kit");
        fjord::load_program(&pf, k);
        pf.data[fjord::data::MIDI_CH].set(10.0);
        // Played from the score: not by their own sequencers.
        pf.data[fjord::data::RUN].set(0.0);
        let pp = module_params(g, pops);
        silence_pops(&pp);
        for (i, ch) in [(fj, 10.0), (pops, 11.0)] {
            let m = g.add_module(ModuleKind::MidiIn, pos2(-300.0, 0.0), a);
            module_params(g, m).set(midi_in::CHANNEL, ch);
            g.connect(port(m, MIDI_PORT), port(i, MIDI_PORT), a);
        }
        g.set_mixer_channels(mixer, 2, a);
        g.connect(port(fj, 0), port(mixer, 0), a);
        g.connect(port(pops, 0), port(mixer, 1), a);
    }

    /// Adds `b` into `a`, scaled.
    pub fn mix_into(a: &mut (Vec<f32>, Vec<f32>), b: &(Vec<f32>, Vec<f32>), gain: f32) {
        for (x, y) in a.0.iter_mut().zip(&b.0) {
            *x += y * gain;
        }
        for (x, y) in a.1.iter_mut().zip(&b.1) {
            *x += y * gain;
        }
    }

    pub fn peak(s: &(Vec<f32>, Vec<f32>)) -> f32 {
        s.0.iter().chain(&s.1).fold(0.0f32, |m, x| m.max(x.abs()))
    }

    /// Brought to a peak of −1 dBFS (−3 for the quieter layers).
    pub fn normalize(s: &mut (Vec<f32>, Vec<f32>), target_db: f32) {
        let p = peak(s);
        if p > 1e-6 {
            let g = 10f32.powf(target_db / 20.0) / p;
            s.0.iter_mut().chain(s.1.iter_mut()).for_each(|x| *x *= g);
        }
    }

    /// Writes a stereo MP3, 128 kbps.
    pub fn write_mp3(path: &Path, s: &(Vec<f32>, Vec<f32>)) {
        use mp3lame_encoder::{Bitrate, Builder, DualPcm, FlushNoGap, Quality};
        let mut enc = Builder::new()
            .unwrap()
            .with_num_channels(2)
            .unwrap()
            .with_sample_rate(SR)
            .unwrap()
            .with_brate(Bitrate::Kbps128)
            .unwrap()
            .with_quality(Quality::Best)
            .unwrap()
            .build()
            .unwrap();
        let to16 = |v: &[f32]| -> Vec<i16> {
            v.iter().map(|x| (x.clamp(-1.0, 1.0) * 32767.0).round() as i16).collect()
        };
        let (l, r) = (to16(&s.0), to16(&s.1));
        let mut out = Vec::new();
        out.reserve(mp3lame_encoder::max_required_buffer_size(l.len()));
        enc.encode_to_vec(DualPcm { left: &l, right: &r }, &mut out).unwrap();
        enc.flush_to_vec::<FlushNoGap>(&mut out).unwrap();
        std::fs::write(path, out).unwrap();
    }

    /// Frames the MP3 round trip (our encoder, Stems' decoder) delays a sound.
    pub fn mp3_delay() -> usize {
        let mut click = (vec![0.0f32; SR as usize * 3], vec![0.0f32; SR as usize * 3]);
        click.0[SR as usize] = 0.9;
        click.1[SR as usize] = 0.9;
        let path = std::env::temp_dir().join("showcase-click.mp3");
        write_mp3(&path, &click);
        let clip = stems::Clip::load(&path).unwrap();
        let at = clip
            .left
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap()
            .0;
        at.saturating_sub(SR as usize)
    }

    pub fn demo_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("demos/Showcase")
    }

    /// The lead's sounds tried: a name, and how to play the melody with it.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum LeadSound {
        /// Sibyl's Unison Lead, without glide or vibrato: a warm detuned stack.
        Unison,
        /// Quartz's Breath Flute, without its vibrato.
        Flute,
        /// Both, the flute over the stack.
        UnisonFlute,
        /// Sibyl's Soft Square Lead without its glide and steady vibrato.
        SquareStill,
        /// Soft Square Lead as it comes (the first version of the demo).
        Square,
    }

    /// The lead the demo uses.
    pub const LEAD: LeadSound = LeadSound::UnisonFlute;

    /// A Sibyl on `program` with some knobs changed.
    fn sibyl_tweaked(
        program: &'static str,
        knobs: &'static [(&'static str, f32)],
    ) -> impl FnOnce(&mut Graph, &AudioHandle, u32) {
        move |g, a, mixer| {
            sibyl_with(program)(g, a, mixer);
            let p = g
                .nodes
                .iter()
                .find_map(|n| match &n.kind {
                    NodeKind::Module(m) if m.params.kind == ModuleKind::Sibyl => Some(m.params.clone()),
                    _ => None,
                })
                .unwrap();
            for (k, v) in knobs {
                knob(&p, k, *v);
            }
        }
    }

    /// The melody played with `sound`.
    pub fn lead_stem(sound: LeadSound, seconds: f64) -> (Vec<f32>, Vec<f32>) {
        let notes = lead();
        let unison = || {
            render(
                sibyl_tweaked("Unison Lead", &[("GLIDE", 0.0), ("WHEEL LOW LIMIT", 0.0)]),
                &[(&notes, 0)],
                seconds,
            )
        };
        let flute = || {
            render(
                |g: &mut Graph, a: &AudioHandle, mixer: u32| {
                    quartz_with("Breath Flute")(g, a, mixer);
                    // No vibrato, no portamento: the notes stand still.
                    let p = g
                        .nodes
                        .iter()
                        .find_map(|n| match &n.kind {
                            NodeKind::Module(m) if m.params.kind == ModuleKind::Quartz => Some(m.params.clone()),
                            _ => None,
                        })
                        .unwrap();
                    knob(&p, "PMD", 0.0);
                    knob(&p, "PORTA TIME", 0.0);
                },
                &[(&notes, 0)],
                seconds,
            )
        };
        match sound {
            LeadSound::Unison => unison(),
            LeadSound::Flute => flute(),
            LeadSound::UnisonFlute => {
                let mut u = unison();
                normalize(&mut u, -6.0);
                let mut f = flute();
                normalize(&mut f, -4.0);
                mix_into(&mut u, &f, 1.0);
                u
            }
            LeadSound::Square => render(sibyl_with("Soft Square Lead"), &[(&notes, 0)], seconds),
            LeadSound::SquareStill => render(
                sibyl_tweaked("Soft Square Lead", &[("GLIDE", 0.0), ("WHEEL LOW LIMIT", 0.0)]),
                &[(&notes, 0)],
                seconds,
            ),
        }
    }

    /// How much a lead's pitch wanders inside its long notes: the median,
    /// over the notes, of the spread (cents) of its pitch through each.
    fn wander(s: &(Vec<f32>, Vec<f32>)) -> f32 {
        let mut spreads: Vec<f32> = lead()
            .iter()
            .filter(|x| x.len >= 1.9 && x.at < 140.0)
            .map(|x| {
                let want = hz(x.key as f32);
                let cents: Vec<f32> = (0..6)
                    .map(|i| {
                        let at = (x.at + x.len * (0.25 + 0.1 * i as f64)) * SPB;
                        let f = pitch_at(&s.0, at, want * 0.7, want * 1.4);
                        1200.0 * (f / want).log2()
                    })
                    .collect();
                let lo = cents.iter().cloned().fold(f32::MAX, f32::min);
                let hi = cents.iter().cloned().fold(f32::MIN, f32::max);
                hi - lo
            })
            .collect();
        spreads.sort_by(|a, b| a.total_cmp(b));
        spreads[spreads.len() / 2]
    }

    /// Each lead tried, measured, and heard over pads, bass and drums from
    /// the Tide to the Bloom (target/showcase-previews).
    #[test]
    #[ignore]
    fn showcase_lead_candidates() {
        let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/showcase-previews");
        std::fs::create_dir_all(&out).unwrap();
        let dir = demo_dir().join("stems");
        let bed: Vec<(stems::Clip, f32)> = [(STEMS[0].0, 0.45), (STEMS[1].0, 0.3), (STEMS[3].0, 0.5), (STEMS[4].0, 0.45)]
            .iter()
            .map(|(f, g)| (stems::Clip::load(&dir.join(f)).unwrap(), *g))
            .collect();
        let (a, b) = ((beat(8.0) * SPB * SR as f64) as usize, (beat(40.0) * SPB * SR as f64) as usize);
        let seconds = 40.0 * 4.0 * SPB + 2.0;
        for sound in [
            LeadSound::Square,
            LeadSound::SquareStill,
            LeadSound::Unison,
            LeadSound::Flute,
            LeadSound::UnisonFlute,
        ] {
            let mut s = lead_stem(sound, seconds);
            let w = wander(&s);
            normalize(&mut s, -6.0);
            let mut mix = (s.0[a..b].to_vec(), s.1[a..b].to_vec());
            for (clip, g) in &bed {
                for i in 0..mix.0.len() {
                    mix.0[i] += clip.left[a + i] * g;
                    mix.1[i] += clip.right[a + i] * g;
                }
            }
            normalize(&mut mix, -1.0);
            let path = out.join(format!("lead-{sound:?}.wav"));
            write_wav(&path, &mix);
            println!("{sound:?}: pitch wanders {w:.0} cents in a long note → {}", path.display());
        }
    }

    /// The stems: (file name, track name).
    pub const STEMS: [(&str, &str); 8] = [
        ("01 Drums.mp3", "Drums"),
        ("02 Bass.mp3", "Bass"),
        ("03 Pulse.mp3", "Pulse"),
        ("04 Pads.mp3", "Pads"),
        ("05 Strings.mp3", "Strings"),
        ("06 Keys.mp3", "Keys"),
        ("07 Lead.mp3", "Lead"),
        ("08 Air.mp3", "Air"),
    ];

    pub fn render_stems(only: Option<&str>) {
        let dir = demo_dir().join("stems");
        std::fs::create_dir_all(&dir).unwrap();
        let seconds = BARS as f64 * 4.0 * SPB + TAIL;
        let want = |name: &str| only.is_none_or(|o| name.to_lowercase().contains(&o.to_lowercase()));
        let delay = mp3_delay();
        let save = |file: &str, mut s: (Vec<f32>, Vec<f32>), db: f32| {
            // The encoder and decoder delay the sound: start it that much
            // earlier, so the stems land on the beat.
            s.0.drain(..delay);
            s.1.drain(..delay);
            let raw = peak(&s);
            normalize(&mut s, db);
            write_mp3(&dir.join(file), &s);
            println!("{file}: peak before {:.2}, {:.1} s", raw, s.0.len() as f64 / SR as f64);
        };
        if want("drums") {
            let (fj, pops) = drums();
            let s = render(drum_kit, &[(&fj, 9), (&pops, 10)], seconds);
            save(STEMS[0].0, s, -1.0);
        }
        if want("bass") {
            // Sub Bass sounds two octaves below the keys played (its
            // oscillators): played two octaves up, its lowest partial is
            // the score's note (G1–A2).
            let up: Vec<N> = bass().into_iter().map(|x| N { key: x.key + 24, ..x }).collect();
            let s = render(sibyl_with("Sub Bass"), &[(&up, 0)], seconds);
            save(STEMS[1].0, s, -1.0);
        }
        if want("pulse") {
            let s = render(sibyl_with("Night Drive"), &[(&pulse(), 0)], seconds);
            save(STEMS[2].0, s, -3.0);
        }
        if want("pads") {
            let s = render(sibyl_with("Warm Analog Pad"), &[(&pads(), 0)], seconds);
            save(STEMS[3].0, s, -2.0);
        }
        if want("strings") {
            let s = render(sibyl_with("Prophet Strings"), &[(&strings(), 0)], seconds);
            save(STEMS[4].0, s, -2.0);
        }
        if want("keys") {
            let s = render(quartz_with("Glass Piano"), &[(&keys(), 0)], seconds);
            save(STEMS[5].0, s, -3.0);
        }
        if want("lead") {
            save(STEMS[6].0, lead_stem(LEAD, seconds), -2.0);
        }
        if want("air") {
            let mut s = render(sibyl_with("Sweep Riser"), &[(&risers(), 0)], seconds);
            let bells = render(quartz_with("Bell Tower"), &[(&bells(), 0)], seconds);
            normalize(&mut s, -6.0);
            let mut b = bells;
            normalize(&mut b, -6.0);
            mix_into(&mut s, &b, 1.0);
            save(STEMS[7].0, s, -3.0);
        }
    }

    /// The pitch (Hz) of a stretch of sound (YIN: the first dip of the
    /// cumulative mean normalized difference).
    pub fn pitch_at(x: &[f32], at: f64, lo: f32, hi: f32) -> f32 {
        let start = (at * SR as f64) as usize;
        let w = &x[start..start + 8192];
        let (min_lag, max_lag) = ((SR as f32 / hi) as usize, (SR as f32 / lo) as usize);
        let n = 4096;
        let d: Vec<f32> = (0..=max_lag)
            .map(|lag| (0..n).map(|i| (w[i] - w[i + lag]).powi(2)).sum())
            .collect();
        let mut sum = 0.0;
        let cmnd: Vec<f32> = d
            .iter()
            .enumerate()
            .map(|(lag, &v)| {
                if lag == 0 {
                    return 1.0;
                }
                sum += v;
                v * lag as f32 / sum.max(1e-12)
            })
            .collect();
        let lag = (min_lag..max_lag)
            .find(|&l| cmnd[l] < 0.15 && cmnd[l] <= cmnd[l + 1])
            .unwrap_or_else(|| (min_lag..max_lag).min_by(|&a, &b| cmnd[a].total_cmp(&cmnd[b])).unwrap());
        SR as f32 / lag as f32
    }

    /// The magnitude of frequency `f` in `x`.
    pub fn goertzel(x: &[f32], f: f32) -> f32 {
        let w = 2.0 * std::f32::consts::PI * f / SR as f32;
        let c = 2.0 * w.cos();
        let (mut s1, mut s2) = (0.0f32, 0.0f32);
        for (i, &v) in x.iter().enumerate() {
            // Hann window.
            let h = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / x.len() as f32).cos();
            let s0 = v * h + c * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        (s1 * s1 + s2 * s2 - c * s1 * s2).sqrt()
    }

    /// The MP3s decode where they were (no encoder delay) and the bass
    /// plays the score's roots.
    #[test]
    #[ignore]
    fn showcase_stems_line_up() {
        // A click at 1 s, through the encoder and Stems' decoder.
        let mut click = (vec![0.0f32; SR as usize * 3], vec![0.0f32; SR as usize * 3]);
        click.0[SR as usize] = 0.9;
        click.1[SR as usize] = 0.9;
        let path = std::env::temp_dir().join("showcase-click.mp3");
        write_mp3(&path, &click);
        let clip = stems::Clip::load(&path).unwrap();
        let at = clip
            .left
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap()
            .0;
        println!("click: written at {}, decoded at {at} ({} frames late)", SR, at as i64 - SR as i64);

        let bass = stems::Clip::load(&demo_dir().join("stems").join(STEMS[1].0)).unwrap();
        for (bar, root) in [(4.5, 31u8), (8.5, 38), (12.5, 41), (32.5, 40), (50.5, 35)] {
            let hz = pitch_at(&bass.left, bar * 4.0 * SPB, 25.0, 200.0);
            let want = 440.0 * 2f32.powf((root as f32 - 69.0) / 12.0);
            let at = (bar * 4.0 * SPB * SR as f64) as usize;
            let mag = |f: f32| goertzel(&bass.left[at..at + 16384], f);
            println!(
                "bar {bar}: YIN {hz:.1} Hz; energy at root/2 {:.1}, root {:.1}, 2×root {:.1}, 3×root {:.1}",
                mag(want / 2.0),
                mag(want),
                mag(want * 2.0),
                mag(want * 3.0)
            );
        }
    }

    /// Per pitch class, the energy of its notes from C2 to C7; and the
    /// strongest single note.
    pub fn chroma(x: &[f32]) -> ([f32; 12], u8) {
        let mut c = [0.0f32; 12];
        let mut best = (0u8, 0.0f32);
        for k in 36u8..=96 {
            let f = 440.0 * 2f32.powf((k as f32 - 69.0) / 12.0);
            let m = goertzel(x, f);
            c[k as usize % 12] += m;
            if m > best.1 {
                best = (k, m);
            }
        }
        (c, best.0)
    }

    pub const NAMES: [&str; 12] = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];

    /// Every melodic stem, chord by chord: the pitch classes that sound
    /// (above a third of the strongest) must be the chord's (or, for the
    /// lead, the melody's), and the strongest note in the part's register.
    #[test]
    #[ignore]
    fn showcase_stems_in_tune() {
        let dir = demo_dir().join("stems");
        let lead_notes = lead();
        let mut bad = 0;
        for (file, range) in [
            (STEMS[2].0, 55..=89u8),
            (STEMS[3].0, 43..=70),
            (STEMS[4].0, 55..=82),
            (STEMS[5].0, 55..=82),
            (STEMS[6].0, 60..=86),
            (STEMS[7].0, 40..=96),
        ] {
            let clip = stems::Clip::load(&dir.join(file)).unwrap();
            let mono: Vec<f32> = clip.left.iter().zip(&clip.right).map(|(l, r)| 0.5 * (l + r)).collect();
            let mut report = Vec::new();
            for &(bar, bars, bass, v) in CHORDS {
                // From a beat in (past the attack) to the chord's end.
                let from = ((beat(bar) + 1.0) * SPB * SR as f64) as usize;
                let to = ((beat(bar + bars) - 0.25) * SPB * SR as f64) as usize;
                let w = &mono[from..to.min(mono.len())];
                let rms = (w.iter().map(|x| x * x).sum::<f32>() / w.len() as f32).sqrt();
                if rms < 0.01 {
                    continue;
                }
                let (c, top) = chroma(w);
                let max = c.iter().cloned().fold(0.0, f32::max);
                let mut allowed: Vec<u8> = v.iter().map(|k| k % 12).collect();
                allowed.push(bass % 12);
                if file == STEMS[6].0 {
                    // The lead: the melody's notes in the window.
                    let (a, b) = (beat(bar), beat(bar + bars));
                    allowed = lead_notes
                        .iter()
                        .filter(|x| x.at < b && x.at + x.len > a)
                        .map(|x| x.key % 12)
                        .collect();
                }
                let loud: Vec<usize> = (0..12).filter(|&i| c[i] > max / 3.0).collect();
                let wrong: Vec<&str> = loud
                    .iter()
                    .filter(|&&i| !allowed.contains(&(i as u8)))
                    .map(|&i| NAMES[i])
                    .collect();
                let out = !range.contains(&top);
                if !wrong.is_empty() || out {
                    bad += 1;
                    report.push(format!(
                        "  bar {bar}: sounding {:?}, strongest {}{}{}",
                        loud.iter().map(|&i| NAMES[i]).collect::<Vec<_>>(),
                        NAMES[top as usize % 12],
                        top / 12 - 1,
                        if out { " (out of register)" } else { "" }
                    ));
                }
            }
            println!("{file}: {} chords off", report.len());
            for r in report {
                println!("{r}");
            }
        }
        println!("{bad} chord windows off in all");
    }

    // -------------------------------------------------------------------
    // The board
    // -------------------------------------------------------------------

    /// Sets the knob called `name`.
    pub fn knob(p: &ModuleParams, name: &str, v: f32) {
        let i = p
            .kind
            .def()
            .params
            .iter()
            .position(|s| s.name == name)
            .unwrap_or_else(|| panic!("{:?} has no {name}", p.kind));
        p.set(i, v);
    }

    /// A fader position for a level in dB (None: −∞).
    pub fn db(v: Option<f32>) -> f32 {
        match v {
            Some(d) => (10f32.powf(d / 20.0) / 2.0).cbrt().min(1.0),
            None => 0.0,
        }
    }

    pub fn hz(note: f32) -> f32 {
        440.0 * 2f32.powf((note - 69.0) / 12.0)
    }

    /// The live channels: each a source chain into the mixer, made the same
    /// way on the board and, alone, to measure its level.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Live {
        Drone,
        Vesper,
        Aether,
        Stormo,
        Bells,
        Mallets,
        Glass,
        Pops,
    }

    pub const LIVE: [Live; 8] = [
        Live::Drone,
        Live::Vesper,
        Live::Aether,
        Live::Stormo,
        Live::Bells,
        Live::Mallets,
        Live::Glass,
        Live::Pops,
    ];

    /// A live chain: its MIDI source (if any) and what feeds the mixer.
    pub struct Chain {
        pub source: Option<u32>,
        pub out: u32,
    }

    pub fn add_live(g: &mut Graph, a: &AudioHandle, live: Live, at: Pos2) -> Chain {
        let add = |g: &mut Graph, kind: ModuleKind, dx: f32, title: &str| {
            let id = g.add_module(kind, at + egui::vec2(dx, 0.0), a);
            g.rename_node(id, title);
            id
        };
        let midi = |g: &mut Graph, from: u32, to: u32| {
            assert!(g.connect(port(from, MIDI_PORT), port(to, MIDI_PORT), a), "MIDI cable");
        };
        let audio = |g: &mut Graph, from: u32, to: u32| {
            assert!(g.connect(port(from, 0), port(to, 0), a), "audio cable");
        };
        match live {
            Live::Drone => {
                let d = add(g, ModuleKind::Drone, 0.0, "Low D");
                let p = module_params(g, d);
                p.set_mode(1); // 5TH
                knob(&p, "PITCH", hz(38.0));
                knob(&p, "TONE", 0.28);
                knob(&p, "DRIFT", 0.5);
                knob(&p, "SPREAD", 0.9);
                let r = add(g, ModuleKind::Resonator, 300.0, "Pipes");
                let p = module_params(g, r);
                p.set_mode(1); // PIPE
                knob(&p, "PITCH", hz(50.0));
                knob(&p, "DECAY", 5.0);
                knob(&p, "BRIGHT", 0.35);
                knob(&p, "MIX", 0.4);
                audio(g, d, r);
                Chain { source: None, out: r }
            }
            Live::Vesper => {
                let v = add(g, ModuleKind::Vesper, 0.0, "Evening");
                let p = module_params(g, v);
                let k = vesper::FACTORY.iter().position(|s| s.name == "Elegy").unwrap();
                vesper::load_factory(&p, k);
                knob(&p, "ROOT", D as f32);
                knob(&p, "MOOD", 4.0); // Elegy: natural minor
                Chain { source: None, out: v }
            }
            Live::Aether => {
                let e = add(g, ModuleKind::Aether, 0.0, "Choir of Fifths");
                let p = module_params(g, e);
                aether::load_factory(&p, 2); // Glass choir
                // An open fifth on D: at home over every chord of the piece.
                p.set_mode(0);
                knob(&p, "ROOT", 50.0);
                Chain { source: None, out: e }
            }
            Live::Stormo => {
                let q = add(g, ModuleKind::Sequencer, 0.0, "Swarm Seeds");
                let p = module_params(g, q);
                p.set_mode(1); // MIN
                knob(&p, "ROOT", D as f32);
                knob(&p, "OCTAVE", 4.0);
                knob(&p, "RATE", 0.0); // 1/4
                knob(&p, "GATE", 0.9);
                knob(&p, "CHANCE", 0.8);
                knob(&p, "VELOCITY", 90.0);
                // D, A, F, C, E… over two octaves.
                let degrees = [0, 4, 2, 7, 4, 9, 6, 4, 0, 2, 4, 7, 11, 9, 7, 4];
                for (i, d) in degrees.iter().enumerate() {
                    sequencer::set_degree(&p, i, *d);
                    sequencer::set_on(&p, i, true);
                }
                let s = add(g, ModuleKind::Stormo, 300.0, "Starlings");
                let p = module_params(g, s);
                let k = stormo::PRESETS.iter().position(|x| x.name == "Glass Rain").unwrap();
                stormo::load_preset(&p, k);
                knob(&p, "ROOT", D as f32);
                knob(&p, "SCALE", 8.0); // minor pentatonic
                knob(&p, "VOLUME", 1.0);
                knob(&p, "VOICES", 6.0);
                midi(g, q, s);
                Chain { source: Some(q), out: s }
            }
            Live::Bells => {
                let m = add(g, ModuleKind::Midicer, 0.0, "Bell Dice");
                let p = module_params(g, m);
                midicer::set_scale(&p, D as usize, 26); // Dm9
                knob(&p, "LOW", 67.0);
                knob(&p, "HIGH", 88.0);
                knob(&p, "REST", 0.45);
                knob(&p, "GATE", 0.5);
                knob(&p, "VELOCITY", 84.0);
                knob(&p, "DYNAMICS", 0.5);
                let b = add(g, ModuleKind::Quartz, 300.0, "Bells");
                let p = module_params(g, b);
                quartz::load_voice(&p, quartz::VOICES.iter().position(|v| v.name == "Bell Tower").unwrap());
                midi(g, m, b);
                Chain { source: Some(m), out: b }
            }
            Live::Mallets => {
                let t = add(g, ModuleKind::Automa, 0.0, "Growing Tree");
                let p = module_params(g, t);
                p.set_mode(2); // TREE
                knob(&p, "KEY", D as f32);
                knob(&p, "SCALE", 1.0); // natural minor
                knob(&p, "RATE", 1.0); // 1/8
                knob(&p, "DENSITY", 0.45);
                knob(&p, "OCTAVE", 4.0);
                knob(&p, "VELOCITY", 84.0);
                let q = add(g, ModuleKind::Quartz, 300.0, "Mallets");
                let p = module_params(g, q);
                quartz::load_voice(&p, quartz::VOICES.iter().position(|v| v.name == "Tine Keys").unwrap());
                midi(g, t, q);
                Chain { source: Some(t), out: q }
            }
            Live::Glass => {
                let c = add(g, ModuleKind::Colloid, 0.0, "Suspension");
                let p = module_params(g, c);
                p.set_mode(11); // SUS2: D E A, at home everywhere
                knob(&p, "ROOT", D as f32);
                knob(&p, "OCTAVE", 4.0);
                knob(&p, "ATOMS", 5.0);
                knob(&p, "QUANT", 3.0);
                knob(&p, "VELOCITY", 90.0);
                let s = add(g, ModuleKind::Sibyl, 300.0, "Glass");
                let p = module_params(g, s);
                let k = (0..sibyl::PROGRAMS).find(|&k| sibyl::bank::name(k) == "Glass Arp").unwrap();
                sibyl::load_program(&p, k);
                let d = add(g, ModuleKind::Delay, 600.0, "Dotted Echo");
                let p = module_params(g, d);
                knob(&p, "DIV", 7.0); // 1/8 dotted
                knob(&p, "FEEDBACK", 0.42);
                knob(&p, "MIX", 0.28);
                midi(g, c, s);
                audio(g, s, d);
                Chain { source: Some(c), out: d }
            }
            Live::Pops => {
                let o = add(g, ModuleKind::Orrery, 0.0, "Orbits");
                let p = module_params(g, o);
                use orrery::ring;
                // Rim, conga, claves, tambourine, bongo: five orbits.
                let rings: [(u8, usize, usize, f32, f32); 5] = [
                    (37, 16, 5, 0.0, 92.0),
                    (63, 12, 5, 1.0, 84.0),
                    (75, 16, 3, 2.0, 76.0),
                    (54, 8, 7, 0.0, 58.0),
                    (61, 13, 4, 3.0, 80.0),
                ];
                for r in 0..8 {
                    orrery::set(&p, r, ring::ON, 0.0);
                }
                for (r, &(note, steps, pulses, rot, vel)) in rings.iter().enumerate() {
                    orrery::set(&p, r, ring::ON, 1.0);
                    orrery::set_steps(&p, r, steps);
                    orrery::set_pulses(&p, r, pulses);
                    orrery::set(&p, r, ring::ROTATE, rot);
                    orrery::set(&p, r, ring::NOTE, note as f32);
                    orrery::set(&p, r, ring::VELOCITY, vel);
                }
                let k = add(g, ModuleKind::Pops, 300.0, "Pops 66");
                silence_pops(&module_params(g, k));
                midi(g, o, k);
                Chain { source: Some(o), out: k }
            }
        }
    }

    /// The level (RMS, dB) a live chain plays at, alone, over eight bars.
    fn live_level(live: Live) -> f32 {
        let s = render(
            |g, a, mixer| {
                let c = add_live(g, a, live, pos2(0.0, 0.0));
                g.connect(port(c.out, 0), port(mixer, 0), a);
            },
            &[],
            32.0 * SPB,
        );
        let from = (8.0 * SPB * SR as f64) as usize;
        let w: Vec<f32> = s.0[from..].iter().zip(&s.1[from..]).map(|(l, r)| 0.5 * (l + r)).collect();
        let rms = (w.iter().map(|x| x * x).sum::<f32>() / w.len() as f32).sqrt();
        20.0 * rms.max(1e-7).log10()
    }

    /// The mixer's channels.
    pub const CHANNELS: [&str; 11] = [
        "Foundation", "Harmony", "Melody", "Low D", "Evening", "Fifths", "Starlings", "Bells",
        "Mallets", "Glass", "Orbits",
    ];
    const FOUNDATION: usize = 0;
    const HARMONY: usize = 1;
    const MELODY: usize = 2;
    /// The live chains' channels, in `LIVE` order.
    const FIRST_LIVE: usize = 3;
    /// Each channel's group (None: the main mix).
    const GROUP_OF: [Option<u32>; 11] =
        [Some(0), Some(1), None, Some(2), Some(2), Some(2), Some(3), Some(3), Some(3), Some(3), Some(0)];
    const PANS: [f32; 11] = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -0.35, 0.4, -0.2, 0.15];
    /// Each live channel's level at 0 dB on the fader, once trimmed.
    const REFERENCE_DB: f32 = -20.0;

    /// A scene's mix: per channel its level in dB (None: muted), and its
    /// send to the hall; the Foundation's filter; Frakture's input and output.
    struct Mix {
        level: [Option<f32>; 11],
        hall: [Option<f32>; 11],
        cutoff: f32,
        shatter: f32,
    }

    const M: Option<f32> = None;
    const fn l(v: f32) -> Option<f32> {
        Some(v)
    }

    fn mix(section: usize) -> Mix {
        let hall = |v: f32, ch: &[usize]| {
            let mut h = [Some(v); 11];
            h[FOUNDATION] = Some(v - 14.0);
            for &c in ch {
                h[c] = Some(v + 4.0);
            }
            h
        };
        match section {
            // Dawn: the drone, the fifths and the evening's chords open the
            // door; keys and bells from the stems.
            0 => Mix {
                level: [l(-5.0), l(-3.0), l(-1.0), l(-6.0), l(-15.0), l(-9.0), M, l(-13.0), M, M, M],
                hall: hall(-6.0, &[7]),
                cutoff: 600.0,
                shatter: 0.0,
            },
            // Tide: the theme, the starlings far off, the tree's mallets.
            1 => Mix {
                level: [l(0.0), l(-1.0), l(0.0), l(-14.0), M, l(-15.0), l(-17.0), M, l(-15.0), M, M],
                hall: hall(-9.0, &[6]),
                cutoff: 3200.0,
                shatter: 0.0,
            },
            // Ascent: the filter opens over eight bars, everything climbs.
            2 => Mix {
                level: [l(0.0), l(0.0), l(0.0), l(-12.0), M, l(-10.0), l(-11.0), M, l(-14.0), l(-15.0), M],
                hall: hall(-8.0, &[6, 9]),
                cutoff: 18_000.0,
                shatter: 0.0,
            },
            // Bloom: in E, everything at once.
            3 => Mix {
                level: [l(1.5), l(1.0), l(1.0), l(-17.0), M, l(-13.0), l(-13.0), l(-17.0), l(-15.0), l(-13.0), l(-11.0)],
                hall: hall(-11.0, &[6]),
                cutoff: 18_000.0,
                shatter: 0.0,
            },
            // Drift: the floor drops away; the harmony shatters.
            4 => Mix {
                level: [l(-3.0), l(-1.0), l(0.0), l(-7.0), l(-14.0), l(-7.0), l(-11.0), l(-10.0), M, l(-14.0), M],
                hall: hall(-4.0, &[7, 9]),
                cutoff: 700.0,
                shatter: 1.0,
            },
            // Homecoming: the theme again, in D.
            5 => Mix {
                level: [l(0.0), l(0.0), l(0.0), l(-14.0), M, l(-15.0), l(-17.0), M, l(-15.0), l(-17.0), l(-13.0)],
                hall: hall(-9.0, &[]),
                cutoff: 18_000.0,
                shatter: 0.0,
            },
            // Afterglow: the fifths and the bells, into the hall.
            _ => Mix {
                level: [l(-4.0), l(-2.0), l(-1.0), l(-6.0), l(-12.0), l(-7.0), l(-16.0), l(-11.0), M, M, M],
                hall: hall(-3.0, &[7]),
                cutoff: 2400.0,
                shatter: 0.0,
            },
        }
    }

    /// The MIDIcer's scale in each section (key D; the song moves Bloom to
    /// E): chord tones, or in Drift A, D and E only.
    const BELL_SCALES: [usize; 7] = [26, 26, 26, 26, 18, 26, 18];

    /// What the board is made of: the ids the scenes and checks need.
    pub struct Board {
        pub graph: Graph,
        pub audio: AudioHandle,
        pub engine: crate::audio::engine::Engine,
        pub mixer: u32,
        pub master: u32,
        pub stems: [u32; 3],
        pub filter: u32,
        pub frakture: u32,
        pub stormo: u32,
        pub bells: u32,
        /// What the trims could not make up, per channel (dB, added to
        /// the faders).
        pub boost: [f32; 11],
    }

    pub fn build_board(trims: &[f32; 8]) -> Board {
        let (a, e) = audio::offline(Arc::new(EngineShared::new()), SR);
        let mut g = Graph::default();
        g.tempo = BPM;
        a.shared.tempo.set(BPM);

        // The mixer, its groups and returns.
        let mixer = g.add_mixer(pos2(1800.0, 0.0), &a);
        g.rename_node(mixer, "Showcase Mix");
        g.set_mixer_channels(mixer, CHANNELS.len(), &a);
        if let Some(n) = g.node_mut(mixer)
            && let NodeKind::Mixer(m) = &mut n.kind
        {
            m.names = CHANNELS.iter().map(|s| s.to_string()).collect();
            m.bus_names.groups = ["Rhythm", "Harmony", "Atmos", "Generative"].map(String::from);
            m.bus_names.returns = ["Hall", "Echo", "Shatter", "Clouds"].map(String::from);
            m.bus_names.sends = ["Hall", "Echo", "Shatter", "Clouds"].map(String::from);
        }
        let mp = mixer_params(&g, mixer);
        for (ch, grp) in GROUP_OF.iter().enumerate() {
            mp.route[ch].store(grp.map_or(route::MAIN, |k| route::GROUP + k), Ordering::Relaxed);
            mp.pan[ch].set(PANS[ch]);
        }

        // The stems, three players.
        let dir = demo_dir().join("stems");
        let groups: [(&str, &[usize], &[f32]); 3] = [
            ("Foundation", &[0, 1, 2], &[0.0, -7.0, -5.0]),
            ("Harmony", &[3, 4, 5], &[-3.0, -3.0, 0.0]),
            ("Melody & Air", &[6, 7], &[-1.0, -3.0]),
        ];
        let mut stems_ids = [0u32; 3];
        for (k, (title, tracks, gains)) in groups.iter().enumerate() {
            let st = g.add_module(ModuleKind::Stems, pos2(0.0, k as f32 * 400.0), &a);
            g.rename_node(st, title);
            let p = module_params(&g, st);
            let paths: Vec<String> =
                tracks.iter().map(|&t| dir.join(STEMS[t].0).to_string_lossy().into_owned()).collect();
            let (added, errors) = stems::add_files(&p, &paths);
            assert!(errors.is_empty() && added == paths.len(), "{errors:?}");
            for (t, gain) in gains.iter().enumerate() {
                p.data[stems::data::track(t, stems::data::GAIN)].set(db(Some(*gain)));
                p.data[stems::data::track(t, stems::data::COLOR)].set(((k * 3 + t) % 8) as f32);
            }
            stems_ids[k] = st;
        }
        // The foundation through a filter that opens in the Ascent.
        let filter = g.add_module(ModuleKind::Filter, pos2(400.0, 0.0), &a);
        g.rename_node(filter, "Undertow");
        knob(&module_params(&g, filter), "RESO", 0.22);
        assert!(g.connect(port(stems_ids[0], 0), port(filter, 0), &a));
        assert!(g.connect(port(filter, 0), port(mixer, FOUNDATION), &a));
        assert!(g.connect(port(stems_ids[1], 0), port(mixer, HARMONY), &a));
        assert!(g.connect(port(stems_ids[2], 0), port(mixer, MELODY), &a));

        // The live chains.
        let mut boost = [0.0f32; 11];
        let mut stormo_id = 0;
        let mut bells_id = 0;
        for (i, live) in LIVE.iter().enumerate() {
            let c = add_live(&mut g, &a, *live, pos2(0.0, 1400.0 + i as f32 * 350.0));
            let ch = FIRST_LIVE + i;
            assert!(g.connect(port(c.out, 0), port(mixer, ch), &a));
            let want = REFERENCE_DB - trims[i];
            let trim = want.clamp(-24.0, 24.0);
            mp.trim[ch].set(trim);
            boost[ch] = want - trim;
            match live {
                Live::Stormo => stormo_id = c.out,
                Live::Bells => bells_id = c.source.unwrap(),
                _ => {}
            }
        }

        // The returns: a shimmering hall, a dotted echo, Frakture's shards,
        // granular clouds an octave up.
        use crate::graph::RETURN_PORT;
        let fx = |g: &mut Graph, kind: ModuleKind, title: &str, y: f32| {
            let id = g.add_module(kind, pos2(1400.0, y), &a);
            g.rename_node(id, title);
            id
        };
        let hall = fx(&mut g, ModuleKind::Reverb, "Hall", 0.0);
        let p = module_params(&g, hall);
        knob(&p, "SIZE", 0.88);
        knob(&p, "DECAY", 9.0);
        knob(&p, "DAMP", 0.5);
        knob(&p, "SHIMMER", 0.28);
        knob(&p, "MIX", 1.0);
        let echo = fx(&mut g, ModuleKind::PingPong, "Echo", 300.0);
        let p = module_params(&g, echo);
        knob(&p, "DIV", 7.0);
        knob(&p, "FEEDBACK", 0.45);
        knob(&p, "TONE", 0.5);
        knob(&p, "MIX", 1.0);
        let frak = fx(&mut g, ModuleKind::Frakture, "Shatter", 600.0);
        let clouds = fx(&mut g, ModuleKind::Granular, "Clouds", 900.0);
        let p = module_params(&g, clouds);
        knob(&p, "PITCH", 12.0);
        knob(&p, "SIZE", 0.25);
        knob(&p, "DENSITY", 18.0);
        knob(&p, "JITTER", 0.5);
        knob(&p, "SPREAD", 1.0);
        knob(&p, "MIX", 1.0);
        for (r, id) in [hall, echo, frak, clouds].into_iter().enumerate() {
            assert!(g.connect(port(mixer, 1 + r), port(id, 0), &a));
            assert!(g.connect(port(id, 0), port(mixer, RETURN_PORT + r), &a));
        }
        // Static sends: the echo for the melody and the bells, the shards
        // for the harmony and the melody, the clouds for bells and glass.
        let bells_ch = FIRST_LIVE + 4;
        let glass_ch = FIRST_LIVE + 6;
        mp.more_sends[0][MELODY].set(db(Some(-10.0)));
        mp.more_sends[0][bells_ch].set(db(Some(-6.0)));
        mp.more_sends[1][HARMONY].set(db(Some(-2.0)));
        mp.more_sends[1][MELODY].set(db(Some(-6.0)));
        mp.more_sends[2][bells_ch].set(db(Some(-6.0)));
        mp.more_sends[2][glass_ch].set(db(Some(-8.0)));
        mp.returns[1].fader.set(db(Some(-4.0)));
        mp.returns[3].fader.set(db(Some(-6.0)));

        // The master chain: tape, EQ, and the small mixer the room hears.
        let tape = g.add_module(ModuleKind::Tape, pos2(2200.0, 0.0), &a);
        g.rename_node(tape, "Tape");
        let p = module_params(&g, tape);
        knob(&p, "SATURATION", 0.3);
        knob(&p, "WOW", 0.06);
        knob(&p, "FLUTTER", 0.06);
        let eq = g.add_module(ModuleKind::Equalizer, pos2(2500.0, 0.0), &a);
        g.rename_node(eq, "Polish");
        let p = module_params(&g, eq);
        knob(&p, "HP FREQ", 28.0);
        knob(&p, "B1 GAIN", 1.0);
        knob(&p, "B6 GAIN", 1.5);
        let master = g.add_mixer(pos2(2800.0, 0.0), &a);
        g.rename_node(master, "Master");
        g.set_mixer_channels(master, 1, &a);
        if let Some(n) = g.node_mut(master)
            && let NodeKind::Mixer(m) = &mut n.kind
        {
            m.names = vec!["Showcase".into()];
        }
        assert!(g.connect(port(mixer, 0), port(tape, 0), &a));
        assert!(g.connect(port(tape, 0), port(eq, 0), &a));
        assert!(g.connect(port(eq, 0), port(master, 0), &a));

        Board {
            graph: g,
            audio: a,
            engine: e,
            mixer,
            master,
            stems: stems_ids,
            filter,
            frakture: frak,
            stormo: stormo_id,
            bells: bells_id,
            boost,
        }
    }

    /// Sets the board as section `k` wants it.
    fn set_section(b: &Board, k: usize) {
        let g = &b.graph;
        let m = mix(k);
        let mp = mixer_params(g, b.mixer);
        for ch in 0..CHANNELS.len() {
            match m.level[ch] {
                Some(v) => {
                    mp.fader[ch].set(db(Some((v + b.boost[ch]).min(6.0))));
                    mp.mute[ch].store(false, Ordering::Relaxed);
                }
                None => {
                    mp.fader[ch].set(db(Some(-20.0)));
                    mp.mute[ch].store(true, Ordering::Relaxed);
                }
            }
            mp.aux[ch].set(db(m.hall[ch]));
        }
        knob(&module_params(g, b.filter), "CUTOFF", m.cutoff);
        let fp = module_params(g, b.frakture);
        // In and out at −24 dB each: no shards, but for Drift.
        let lvl = if m.shatter > 0.0 { 1.0 } else { 0.063_095_73 };
        knob(&fp, "IN", lvl);
        knob(&fp, "OUT", lvl);
        // Stormo quantizes to its own scale: E in Bloom.
        knob(&module_params(g, b.stormo), "ROOT", SECTIONS[k].key as f32);
        midicer::set_scale(&module_params(g, b.bells), D as usize, BELL_SCALES[k]);
    }

    /// The scenes, their slices and the song.
    pub fn arrange(b: &mut Board) {
        let mut song = Song::default();
        song.home = D;
        let colors = [5u8, 2, 1, 0, 4, 3, 6];
        let clip_end = BARS as f64 * 4.0 * SPB + TAIL;
        for (k, sec) in SECTIONS.iter().enumerate() {
            set_section(b, k);
            let id = song.add_scene(song::capture(&b.graph, &song, 0));
            let sc = song.scene_mut(id).unwrap();
            sc.name = sec.name.to_string();
            sc.color = colors[k];
            let start = beat(sec.bar as f64) * SPB;
            let last = k + 1 == SECTIONS.len();
            let end = if last { clip_end - 0.05 } else { beat((sec.bar + sec.bars) as f64) * SPB };
            for &st in &b.stems {
                stems::add_slice(&module_params(&b.graph, st), stems::Slice { start, end, scene: id })
                    .expect("a free slice");
            }
            let mut step = Step::new(id);
            step.bars = if last { sec.bars + 2 } else { sec.bars };
            step.key = (sec.key != D).then_some(sec.key);
            step.morph = match k {
                2 => 8,
                6 => 4,
                _ => sec.morph,
            };
            step.then = if last { Then::Stop } else { Then::Next };
            song.steps.push(step);
        }
        song.on = true;
        // The board as the song starts.
        set_section(b, 0);
        b.graph.song = song;
    }

    /// Plays the song from the top and records it; calls `each` at every
    /// bar with the step playing.
    pub fn play_song(b: &mut Board, seconds: f64, mut each: impl FnMut(usize, &Board)) -> (Vec<f32>, Vec<f32>) {
        use crate::audio::engine::Command;
        use crate::song::{Player, Transport};
        let a = &b.audio;
        let chunk = 256usize;
        let mut buf = vec![0.0f32; chunk * 2];
        // Settle (programs, files) before the start.
        for _ in 0..(SR as usize / chunk) {
            b.engine.render(&mut buf, 2);
        }
        let mut player = Player::default();
        a.shared.running.store(true, Ordering::Relaxed);
        let frames = (seconds * SR as f64) as usize;
        let (mut left, mut right) = (Vec::with_capacity(frames), Vec::with_capacity(frames));
        let mut bar_seen = -1i64;
        while left.len() < frames {
            let t = Transport {
                beat: a.shared.song.beat(),
                running: a.shared.running.load(Ordering::Relaxed),
                applied: a.shared.song.applied.load(Ordering::Relaxed),
            };
            let up = player.update(&b.graph, &b.graph.song, t);
            for s in up.sends {
                match s {
                    song::Send::Cue(c) => a.send(Command::Cue(Some(c))),
                    song::Send::Cancel => a.send(Command::Cue(None)),
                }
            }
            if let Some(t) = up.tempo {
                b.graph.tempo = t;
            }
            b.engine.render(&mut buf, 2);
            for f in buf.chunks(2) {
                left.push(f[0]);
                right.push(f[1]);
            }
            let bar = (a.shared.song.beat() / 4.0).floor() as i64;
            if bar != bar_seen {
                bar_seen = bar;
                if let Some(c) = player.current {
                    each(c, b);
                }
            }
        }
        (left, right)
    }

    /// Writes a 16-bit WAV (for listening to a render).
    pub fn write_wav(path: &Path, s: &(Vec<f32>, Vec<f32>)) {
        let n = s.0.len() as u32;
        let mut out = Vec::with_capacity(44 + n as usize * 4);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + n * 4).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&SR.to_le_bytes());
        out.extend_from_slice(&(SR * 4).to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(n * 4).to_le_bytes());
        for (l, r) in s.0.iter().zip(&s.1) {
            out.extend_from_slice(&((l.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
            out.extend_from_slice(&((r.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
        }
        std::fs::write(path, out).unwrap();
    }

    fn wait_for_stems(b: &Board) {
        for _ in 0..600 {
            if b.stems.iter().all(|&s| !stems::loading(&module_params(&b.graph, s))) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("the stems did not load");
    }

    /// Builds the board and the song, plays it through, sets the master so
    /// the loudest moment peaks at −1 dBFS, and saves the demo.
    #[test]
    #[ignore]
    fn make_showcase() {
        // Each live chain's level alone, to trim them all to the reference.
        let trims: [f32; 8] = std::array::from_fn(|i| {
            let l = live_level(LIVE[i]);
            println!("{:?}: {l:.1} dB alone", LIVE[i]);
            l
        });
        let mut b = build_board(&trims);
        wait_for_stems(&b);
        arrange(&mut b);
        let seconds = (BARS as f64 + 2.0) * 4.0 * SPB + 1.0;
        let mut level = vec![(0.0f32, 0usize); SECTIONS.len()];
        let mut last = String::new();
        let out = play_song(&mut b, seconds, |step, b| {
            let g = &b.graph;
            let mp = mixer_params(g, b.mixer);
            let slices: Vec<i32> = b
                .stems
                .iter()
                .map(|&s| module_params(g, s).viz[stems::viz::SLICE].get() as i32)
                .collect();
            let line = format!(
                "step {step} ({}): slices {slices:?}, cutoff {:.0}, stormo {}, bells {}",
                SECTIONS[step].name,
                module_params(g, b.filter).get(0),
                if mp.mute[FIRST_LIVE + 3].load(Ordering::Relaxed) { "muted" } else { "on" },
                midicer::scale_label(&module_params(g, b.bells)).unwrap_or_default(),
            );
            if line != last {
                println!("bar {:>3}: {line}", (b.audio.shared.song.beat() / 4.0).floor());
                last = line;
            }
        });
        // Level by section, and the peak.
        let peak = peak(&out);
        for (k, s) in SECTIONS.iter().enumerate() {
            let a = (beat(s.bar as f64) * SPB * SR as f64) as usize + SR as usize / 4;
            let z = ((beat((s.bar + s.bars) as f64) * SPB * SR as f64) as usize).min(out.0.len());
            let w = &out.0[a..z];
            let rms = (w.iter().map(|x| x * x).sum::<f32>() / w.len() as f32).sqrt();
            level[k] = (20.0 * rms.max(1e-7).log10(), 0);
            println!("{:>11}: {:.1} dB RMS", s.name, level[k].0);
        }
        println!("peak {:.2} ({:.1} dBFS)", peak, 20.0 * peak.log10());
        let tmp = std::env::temp_dir().join("showcase-render.wav");
        write_wav(&tmp, &out);
        println!("render: {}", tmp.display());

        // The master: the loudest moment at −1 dBFS (master fader of the
        // Master mixer, in every scene).
        let gain = 10f32.powf(-1.0 / 20.0) / peak.max(1e-6);
        let master = (FADER_UNITY.powi(3) * gain).cbrt().min(1.0);
        println!("master fader {master:.3} ({:+.1} dB)", 20.0 * gain.log10());
        mixer_params(&b.graph, b.master).master.set(master);
        let mid = b.master;
        for sc in b.graph.song.scenes.iter_mut() {
            if let Some(song::State::Mixer { master: m, .. }) = sc.nodes.get_mut(&mid) {
                *m = master;
            }
        }

        // Laid out left to right, as Tidy would.
        for (id, at) in crate::ui::layout::plan(&b.graph, None) {
            b.graph.node_mut(id).unwrap().pos = at;
        }
        let path = demo_dir().join("Showcase.audioboard");
        crate::project::save_project(&path, &crate::project::snapshot(&b.graph)).unwrap();
        println!("saved {}", path.display());
    }

    /// The lead, note by note: its pitch in the middle of each long note.
    #[test]
    #[ignore]
    fn showcase_lead_in_tune() {
        let clip = stems::Clip::load(&demo_dir().join("stems").join(STEMS[6].0)).unwrap();
        let (mut ok, mut off) = (0, Vec::new());
        for x in lead().iter().filter(|x| x.len >= 0.9) {
            let at = (x.at + x.len * 0.5) * SPB;
            let hz = pitch_at(&clip.left, at, 150.0, 1500.0);
            let want = 440.0 * 2f32.powf((x.key as f32 - 69.0) / 12.0);
            // Cents off, octave errors folded.
            let c = (1200.0 * (hz / want).log2()).rem_euclid(1200.0);
            let c = if c > 600.0 { c - 1200.0 } else { c };
            if c.abs() < 40.0 {
                ok += 1;
            } else {
                off.push(format!("beat {:.1}: {} → {hz:.1} Hz ({c:+.0} cents)", x.at, x.key));
            }
        }
        println!("lead: {ok} notes in tune, {} off", off.len());
        for o in off {
            println!("  {o}");
        }
    }

    /// The demo shipped with the app opens: its stems found beside it, its
    /// song in place.
    #[test]
    fn the_showcase_demo_opens_whole() {
        let demos = crate::project::demos();
        let (_, path) = demos.iter().find(|(n, _)| n == "Showcase").expect("the Showcase demo");
        let project = crate::project::load_project(path).unwrap();
        let (mut g, a, _e) = setup();
        crate::project::restore(&mut g, &project, &a);
        let players: Vec<Arc<ModuleParams>> = g
            .nodes
            .iter()
            .filter_map(|n| match &n.kind {
                NodeKind::Module(m) if m.params.kind == ModuleKind::Stems => Some(m.params.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(players.len(), 3);
        for p in &players {
            for f in stems::paths(p) {
                assert!(Path::new(&f).is_absolute() && Path::new(&f).exists(), "{f}");
            }
            assert_eq!(stems::slices(p).count(), SECTIONS.len());
        }
        let song = &g.song;
        assert!(song.on);
        assert_eq!(song.home, D);
        let names: Vec<&str> = song.steps.iter().map(|s| song.scene(s.scene).unwrap().name.as_str()).collect();
        assert_eq!(names, SECTIONS.map(|s| s.name));
        assert_eq!(song.steps[3].key, Some(E), "Bloom a step up");
        assert_eq!(song.steps.last().unwrap().then, Then::Stop);
    }

    /// The whole render, chord by chord: the pitch classes that sound
    /// strongly that are neither the chord's nor the melody's.
    #[test]
    #[ignore]
    fn showcase_mix_in_tune() {
        let path = std::env::temp_dir().join("showcase-render.wav");
        let clip = stems::Clip::load(&path).unwrap();
        let mono: Vec<f32> = clip.left.iter().zip(&clip.right).map(|(l, r)| 0.5 * (l + r)).collect();
        let lead = lead();
        let mut off = 0;
        for &(bar, bars, bass, v) in CHORDS {
            let from = ((beat(bar) + 0.5) * SPB * SR as f64) as usize;
            let to = ((beat(bar + bars) - 0.25) * SPB * SR as f64) as usize;
            let (c, _) = chroma(&mono[from..to.min(mono.len())]);
            let max = c.iter().cloned().fold(0.0, f32::max);
            let mut ok: Vec<u8> = v.iter().map(|k| k % 12).collect();
            ok.push(bass % 12);
            let (a, b) = (beat(bar), beat(bar + bars));
            ok.extend(lead.iter().filter(|x| x.at < b && x.at + x.len > a).map(|x| x.key % 12));
            let mut row: Vec<(usize, f32)> = (0..12).map(|i| (i, c[i] / max)).collect();
            row.sort_by(|a, b| b.1.total_cmp(&a.1));
            let strange: Vec<String> = row
                .iter()
                .filter(|(i, r)| *r > 0.45 && !ok.contains(&(*i as u8)))
                .map(|(i, r)| format!("{} {:.0}%", NAMES[*i], r * 100.0))
                .collect();
            if !strange.is_empty() {
                off += 1;
                println!("bar {bar:>4} {}: {}", section(bar), strange.join(", "));
            }
        }
        println!("{off} of {} chords with strong foreign notes", CHORDS.len());
    }

    /// Each stem's level (RMS, dBFS) section by section.
    #[test]
    #[ignore]
    fn showcase_stem_levels() {
        for (file, _) in STEMS {
            let clip = stems::Clip::load(&demo_dir().join("stems").join(file)).unwrap();
            let row: Vec<String> = SECTIONS
                .iter()
                .map(|s| {
                    let a = (beat(s.bar as f64) * SPB * SR as f64) as usize;
                    let b = (beat((s.bar + s.bars) as f64) * SPB * SR as f64) as usize;
                    let w = &clip.left[a..b.min(clip.left.len())];
                    let rms = (w.iter().map(|x| x * x).sum::<f32>() / w.len() as f32).sqrt();
                    format!("{} {:>4.0}", &s.name[..4], 20.0 * rms.max(1e-6).log10())
                })
                .collect();
            println!("{file:>16}: {}", row.join(" | "));
        }
    }

    /// Each instrument the stems use, one A4 (440 Hz) held: where its
    /// pitch really is.
    #[test]
    #[ignore]
    fn showcase_probe_programs() {
        let a4 = [n(0.0, 4.0, 69, 100)];
        let probes: Vec<(&str, Box<dyn FnOnce(&mut Graph, &AudioHandle, u32)>)> = vec![
            ("Sibyl Sub Bass", Box::new(sibyl_with("Sub Bass"))),
            ("Sibyl Night Drive", Box::new(sibyl_with("Night Drive"))),
            ("Sibyl Warm Analog Pad", Box::new(sibyl_with("Warm Analog Pad"))),
            ("Sibyl Prophet Strings", Box::new(sibyl_with("Prophet Strings"))),
            ("Sibyl Soft Square Lead", Box::new(sibyl_with("Soft Square Lead"))),
            ("Sibyl Sweep Riser", Box::new(sibyl_with("Sweep Riser"))),
            ("Quartz Glass Piano", Box::new(quartz_with("Glass Piano"))),
            ("Quartz Bell Tower", Box::new(quartz_with("Bell Tower"))),
        ];
        for (name, build) in probes {
            let s = render(build, &[(&a4, 0)], 4.0 * SPB);
            let x = &s.0[(0.8 * SR as f64) as usize..];
            let hz = pitch_at(x, 0.0, 50.0, 2000.0);
            let mut parts: Vec<(f32, f32)> = [55.0f32, 110.0, 220.0, 330.0, 440.0, 660.0, 880.0, 1320.0, 1760.0]
                .iter()
                .map(|&f| (f, goertzel(&x[..16384], f)))
                .collect();
            parts.sort_by(|a, b| b.1.total_cmp(&a.1));
            println!(
                "{name}: YIN {hz:.1} Hz; strongest {:?}",
                parts.iter().take(4).map(|p| p.0).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    #[ignore]
    fn make_showcase_stems() {
        render_stems(std::env::var("STEM").ok().as_deref());
    }
}

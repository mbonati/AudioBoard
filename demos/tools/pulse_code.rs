// The "Pulse Code" demo: minimal, rhythmic, almost techno; clicks, sine
// blips, sub pulses and 1-bit noise in the manner of Alva Noto, all played
// live by the board (no audio files).
//
//   cargo test --release --bin audioboard make_pulse_code -- --ignored --nocapture
//
// Six sections, 72 bars at 124 BPM on F (minor pentatonic): Init, Carrier,
// Signal, Dropout, Transmission, Decay. Nullpunkt, Fjord's sequencer and
// Orrery make the rhythm; a Step Sequencer plays pure sines on Quartz and
// seeds Stormo; MIDIcer dices data bleeps; Aether's shards and a dark drone
// hold the tone; a Resonator tunes the clicks, Frakture breaks it all in
// the Dropout. Every scene sets the patterns as well as the mix.
//
// Included into src/tests.rs after showcase.rs (it uses its helpers).

mod pulse_code {
    use super::showcase::{N, SR, db, hz, knob, normalize, peak, render_at, silence_pops, write_wav};
    use super::*;
    use crate::audio::modules::{aether, fjord, midicer, nullpunkt, orrery, quartz, sequencer, stormo};
    use crate::audio::params::{FADER_UNITY, route};
    use crate::graph::{MIDI_PORT, RETURN_PORT};
    use crate::song::{self, Song, Step, Then};
    use egui::Pos2;
    use std::path::{Path, PathBuf};

    pub const BPM: f32 = 124.0;
    pub const SPB: f64 = 60.0 / BPM as f64;
    pub const BARS: u32 = 72;
    /// F.
    pub const KEY: u8 = 5;

    pub struct Section {
        pub name: &'static str,
        pub bar: u32,
        pub bars: u32,
    }

    pub const SECTIONS: [Section; 6] = [
        Section { name: "Init", bar: 0, bars: 8 },
        Section { name: "Carrier", bar: 8, bars: 16 },
        Section { name: "Signal", bar: 24, bars: 16 },
        Section { name: "Dropout", bar: 40, bars: 8 },
        Section { name: "Transmission", bar: 48, bars: 16 },
        Section { name: "Decay", bar: 64, bars: 8 },
    ];

    pub fn demo_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("demos/Pulse Code")
    }

    // -------------------------------------------------------------------
    // The chains
    // -------------------------------------------------------------------

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Live {
        Nullpunkt,
        Kick,
        Sine,
        Ticks,
        Shards,
        Undertone,
        Data,
        Swarm,
    }

    pub const LIVE: [Live; 8] = [
        Live::Nullpunkt,
        Live::Kick,
        Live::Sine,
        Live::Ticks,
        Live::Shards,
        Live::Undertone,
        Live::Data,
        Live::Swarm,
    ];

    pub const CHANNELS: [&str; 8] =
        ["Nullpunkt", "Kick & Hats", "Sine Code", "Ticks", "Shards", "Undertone", "Data", "Swarm"];
    /// Rhythm, Tones, Texture.
    const GROUP_OF: [u32; 8] = [0, 0, 1, 0, 2, 1, 2, 2];
    const PANS: [f32; 8] = [0.0, 0.0, 0.15, -0.2, 0.0, 0.0, 0.35, -0.3];

    pub struct Chain {
        pub source: Option<u32>,
        pub out: u32,
        /// Nodes the scenes change.
        pub parts: Vec<u32>,
    }

    /// Sets voice `v`'s pattern and sound.
    fn lay(p: &ModuleParams, v: usize, hits: usize, len: usize, rot: usize, tone: f32, decay: f32, level: f32) {
        use nullpunkt::{data, knob as k, vp};
        p.set(vp(v, k::HITS), hits as f32);
        p.set(vp(v, k::LEN), len as f32);
        p.data[data::ROT + v].set(rot as f32);
        p.set(vp(v, k::TONE), tone);
        p.set(vp(v, k::DECAY), decay);
        p.set(vp(v, k::LEVEL), level);
        p.data[data::MUTE + v].set(0.0);
        nullpunkt::regenerate(p, v);
    }

    fn mute_voice(p: &ModuleParams, v: usize) {
        p.data[nullpunkt::data::MUTE + v].set(1.0);
    }

    /// A Quartz that plays one pure sine, short, with no vibrato: all four
    /// operators carriers, all on the same ratio and envelope, so they sum
    /// into one louder sine.
    fn sine_voice(p: &ModuleParams, decay: f32) {
        quartz::load_voice(p, 0);
        knob(p, "ALGORITHM", 7.0);
        knob(p, "FEEDBACK", 0.0);
        let crs = p.get(
            p.kind.def().params.iter().position(|s| s.name == "OP1 CRS").unwrap(),
        );
        for op in 1..=4 {
            let k = |name: &str| format!("OP{op} {name}");
            knob(p, &k("ON"), 1.0);
            knob(p, &k("FIX"), 0.0);
            knob(p, &k("CRS"), crs);
            knob(p, &k("FINE"), 0.0);
            knob(p, &k("DET"), 0.0);
            knob(p, &k("WAVE"), 0.0);
            knob(p, &k("OUT"), 92.0);
            knob(p, &k("AR"), 31.0);
            knob(p, &k("D1R"), decay);
            knob(p, &k("D1L"), 0.0);
            knob(p, &k("RR"), 12.0);
        }
        knob(p, "PMD", 0.0);
        knob(p, "AMD", 0.0);
        knob(p, "VOLUME", 99.0);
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
            Live::Nullpunkt => {
                let n = add(g, ModuleKind::Nullpunkt, 0.0, "Raster Engine");
                let p = module_params(g, n);
                nullpunkt::load_factory(&p, 0);
                p.data[nullpunkt::data::DIV].set(3.0); // 1/16
                pattern_nullpunkt(&p, 1);
                Chain { source: None, out: n, parts: vec![n] }
            }
            Live::Kick => {
                let f = add(g, ModuleKind::Fjord, 0.0, "Kick & Hats");
                let p = module_params(g, f);
                let k = fjord::bank::FACTORY.iter().position(|x| x.name == "Sub Boom").unwrap();
                fjord::load_program(&p, k);
                // The kick is F1 (29) already; the tom, a blip, on C3 (it
                // came on E3), the fifth.
                knob(&p, "CH3 PITCH", 48.0);
                p.data[fjord::data::RUN].set(1.0);
                p.data[fjord::data::LENGTH].set(16.0);
                p.data[fjord::data::RATE].set(3.0); // 1/16
                pattern_fjord(&p, 1);
                Chain { source: None, out: f, parts: vec![f] }
            }
            Live::Sine => {
                let s = add(g, ModuleKind::Sequencer, 0.0, "Code");
                let p = module_params(g, s);
                p.set_mode(1); // MIN
                knob(&p, "ROOT", KEY as f32);
                knob(&p, "OCTAVE", 5.0);
                knob(&p, "RATE", 3.0); // 1/16
                knob(&p, "GATE", 0.2);
                knob(&p, "VELOCITY", 100.0);
                // F minor's pentatonic degrees (F A♭ B♭ C E♭), over two octaves.
                let degrees = [0, 7, 4, 0, 9, 0, 6, 4, 0, 11, 7, 3, 0, 4, 2, 6];
                for (i, d) in degrees.iter().enumerate() {
                    sequencer::set_degree(&p, i, *d);
                }
                pattern_sequencer(&p, 2);
                let q = add(g, ModuleKind::Quartz, 300.0, "Sine");
                sine_voice(&module_params(g, q), 18.0);
                midi(g, s, q);
                Chain { source: Some(s), out: q, parts: vec![s] }
            }
            Live::Ticks => {
                let o = add(g, ModuleKind::Orrery, 0.0, "Euclid");
                let p = module_params(g, o);
                use orrery::ring;
                knob(&p, "RATE", 3.0); // 1/16
                // Hats, rim and claves on rings of 16, 13 and 7 steps: they
                // phase against the bar.
                let rings: [(u8, usize, usize, f32, f32); 3] =
                    [(42, 16, 11, 0.0, 58.0), (37, 13, 4, 1.0, 84.0), (75, 7, 3, 2.0, 74.0)];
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
                    orrery::set(&p, r, ring::GATE, 0.2);
                }
                let k = add(g, ModuleKind::Pops, 300.0, "Ticks");
                let pp = module_params(g, k);
                silence_pops(&pp);
                // Shorter, higher: ticks rather than drums.
                knob(&pp, "HH DECAY", 0.012);
                knob(&pp, "HH TUNE", 11_000.0);
                knob(&pp, "RIM DECAY", 0.007);
                knob(&pp, "RIM TUNE", 3400.0);
                knob(&pp, "CLV DECAY", 0.006);
                knob(&pp, "CLV TUNE", 4800.0);
                midi(g, o, k);
                Chain { source: Some(o), out: k, parts: vec![o] }
            }
            Live::Shards => {
                let e = add(g, ModuleKind::Aether, 0.0, "Shards");
                let p = module_params(g, e);
                aether::load_factory(&p, 5); // Shards
                p.set_mode(0); // 5TH: F and C
                knob(&p, "ROOT", 53.0);
                Chain { source: None, out: e, parts: vec![e] }
            }
            Live::Undertone => {
                let d = add(g, ModuleKind::Drone, 0.0, "F Hum");
                let p = module_params(g, d);
                p.set_mode(0); // UNI
                knob(&p, "PITCH", hz(41.0));
                knob(&p, "TONE", 0.12);
                knob(&p, "DETUNE", 4.0);
                knob(&p, "DRIFT", 0.2);
                let f = add(g, ModuleKind::Filter, 300.0, "Dark");
                let pf = module_params(g, f);
                knob(&pf, "CUTOFF", 400.0);
                knob(&pf, "RESO", 0.3);
                audio(g, d, f);
                Chain { source: None, out: f, parts: vec![f] }
            }
            Live::Data => {
                let m = add(g, ModuleKind::Midicer, 0.0, "Data Dice");
                let p = module_params(g, m);
                midicer::set_scale(&p, KEY as usize, 11); // minor pentatonic
                knob(&p, "NOTE", 6.0); // 1/16
                knob(&p, "LOW", 84.0);
                knob(&p, "HIGH", 103.0);
                knob(&p, "REST", 0.55);
                knob(&p, "GATE", 0.15);
                knob(&p, "VELOCITY", 90.0);
                let q = add(g, ModuleKind::Quartz, 300.0, "Bleeps");
                sine_voice(&module_params(g, q), 24.0);
                midi(g, m, q);
                Chain { source: Some(m), out: q, parts: vec![m] }
            }
            Live::Swarm => {
                // Fed by the Code sequencer (cabled on the board).
                let s = add(g, ModuleKind::Stormo, 0.0, "Swarm");
                let p = module_params(g, s);
                let k = stormo::PRESETS.iter().position(|x| x.name == "Comet").unwrap();
                stormo::load_preset(&p, k);
                knob(&p, "ROOT", KEY as f32);
                knob(&p, "SCALE", 8.0); // minor pentatonic
                knob(&p, "VOLUME", 1.0);
                Chain { source: None, out: s, parts: vec![s] }
            }
        }
    }

    // -------------------------------------------------------------------
    // The patterns, section by section
    // -------------------------------------------------------------------

    fn pattern_nullpunkt(p: &ModuleParams, k: usize) {
        use nullpunkt::voice::{CLICK, DATA, SINE, SUB};
        let fx = |skip: f32, cut: f32, rev: f32, warp: f32, mutate: f32, stutter: f32| {
            p.set(nullpunkt::SKIP, skip);
            p.set(nullpunkt::CUT, cut);
            p.set(nullpunkt::REVERSE, rev);
            p.set(nullpunkt::WARP, warp);
            p.set(nullpunkt::MUTATE, mutate);
            p.set(nullpunkt::STUTTER, stutter);
        };
        let sub = hz(29.0); // F1
        match k {
            // Init: a raster of clicks and a little static.
            0 => {
                lay(p, CLICK, 11, 32, 0, 6000.0, 0.002, 0.7);
                mute_voice(p, SINE);
                mute_voice(p, SUB);
                lay(p, DATA, 5, 24, 5, 9000.0, 0.006, 0.18);
                fx(0.1, 0.0, 0.0, 0.0, 0.05, 0.05);
            }
            // Carrier: the sub on the off-beats, clicks in sevens.
            1 => {
                lay(p, CLICK, 7, 16, 0, 3800.0, 0.003, 0.7);
                lay(p, SINE, 3, 13, 2, 8200.0, 0.025, 0.25);
                lay(p, SUB, 4, 16, 2, sub, 0.22, 0.85);
                lay(p, DATA, 5, 12, 3, 6000.0, 0.012, 0.2);
                fx(0.05, 0.03, 0.0, 0.0, 0.08, 0.1);
            }
            // Signal: more stutter.
            2 => {
                lay(p, CLICK, 9, 16, 1, 4200.0, 0.003, 0.7);
                lay(p, SINE, 5, 16, 1, 12_000.0, 0.04, 0.28);
                lay(p, SUB, 4, 16, 2, sub, 0.22, 0.85);
                lay(p, DATA, 7, 24, 5, 8000.0, 0.01, 0.22);
                fx(0.08, 0.05, 0.05, 0.0, 0.12, 0.22);
            }
            // Dropout: broken.
            3 => {
                lay(p, CLICK, 5, 12, 0, 5000.0, 0.004, 0.7);
                lay(p, SINE, 3, 13, 2, 9000.0, 0.06, 0.3);
                mute_voice(p, SUB);
                lay(p, DATA, 9, 16, 1, 12_000.0, 0.05, 0.3);
                fx(0.5, 0.15, 0.35, 0.35, 0.45, 0.35);
            }
            // Transmission: everything.
            4 => {
                lay(p, CLICK, 9, 16, 0, 4000.0, 0.003, 0.72);
                lay(p, SINE, 5, 16, 1, 12_000.0, 0.04, 0.3);
                lay(p, SUB, 4, 16, 2, sub, 0.24, 0.9);
                lay(p, DATA, 7, 24, 5, 9000.0, 0.012, 0.25);
                fx(0.1, 0.05, 0.05, 0.05, 0.12, 0.25);
            }
            // Decay: a few clicks and blips left.
            _ => {
                lay(p, CLICK, 3, 16, 0, 6000.0, 0.002, 0.6);
                lay(p, SINE, 2, 13, 2, 8200.0, 0.06, 0.25);
                mute_voice(p, SUB);
                mute_voice(p, DATA);
                fx(0.05, 0.0, 0.0, 0.0, 0.05, 0.05);
            }
        }
    }

    /// Fjord: kick (lane 1), the tuned tom as a blip (3), metal hats (4).
    fn pattern_fjord(p: &ModuleParams, k: usize) {
        let mut lanes = [[0u8; 16]; 4];
        let four = [3, 0, 0, 0, 3, 0, 0, 0, 3, 0, 0, 0, 3, 0, 0, 0];
        let offbeat = [0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 2, 0];
        let busy = [1, 0, 3, 1, 0, 1, 3, 0, 1, 0, 3, 1, 0, 1, 3, 1];
        match k {
            1 => {
                lanes[0] = four;
                lanes[3] = offbeat;
            }
            2 => {
                lanes[0] = four;
                lanes[2] = [0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 1, 0];
                lanes[3] = offbeat;
            }
            3 => {
                lanes[3] = offbeat;
            }
            4 => {
                lanes[0] = four;
                lanes[2] = [0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2, 0];
                lanes[3] = busy;
            }
            _ => {}
        }
        for (c, lane) in lanes.iter().enumerate() {
            for (s, v) in lane.iter().enumerate() {
                fjord::set_step(p, c, s, *v as usize);
            }
        }
    }

    fn pattern_sequencer(p: &ModuleParams, k: usize) {
        let (on, chance): (&[usize], f32) = match k {
            2 => (&[0, 3, 6, 8, 10, 13, 14], 1.0),
            3 => (&[0, 6, 10], 0.7),
            4 => (&[0, 2, 3, 5, 6, 8, 10, 11, 13, 14], 0.8),
            5 => (&[0, 8], 0.6),
            _ => (&[0, 3, 6, 8, 10, 13, 14], 1.0),
        };
        for i in 0..16 {
            sequencer::set_on(p, i, on.contains(&i));
        }
        knob(p, "CHANCE", chance);
    }

    // -------------------------------------------------------------------
    // The board
    // -------------------------------------------------------------------

    pub struct Board {
        pub graph: Graph,
        pub audio: AudioHandle,
        pub engine: crate::audio::engine::Engine,
        pub mixer: u32,
        pub master: u32,
        /// The parts the scenes change, in `LIVE` order.
        pub parts: Vec<Vec<u32>>,
        pub frakture: u32,
        pub boost: [f32; 8],
    }

    /// The level (RMS, dB) a chain plays at, alone, over eight bars (in
    /// the Transmission's patterns).
    fn live_level(live: Live) -> f32 {
        let s = render_at(
            BPM,
            |g, a, mixer| {
                let c = add_live(g, a, live, pos2(0.0, 0.0));
                if live == Live::Swarm {
                    let seq = add_live(g, a, Live::Sine, pos2(0.0, 300.0));
                    assert!(g.connect(port(seq.source.unwrap(), MIDI_PORT), port(c.out, MIDI_PORT), a));
                }
                set_parts(g, live, &c.parts, 4);
                assert!(g.connect(port(c.out, 0), port(mixer, 0), a));
            },
            &[],
            32.0 * SPB,
        );
        let from = (8.0 * SPB * SR as f64) as usize;
        let w: Vec<f32> = s.0[from..].iter().zip(&s.1[from..]).map(|(l, r)| 0.5 * (l + r)).collect();
        let rms = (w.iter().map(|x| x * x).sum::<f32>() / w.len() as f32).sqrt();
        20.0 * rms.max(1e-7).log10()
    }

    /// The patterns and sounds of a chain in section `k`.
    fn set_parts(g: &Graph, live: Live, parts: &[u32], k: usize) {
        let p = module_params(g, parts[0]);
        match live {
            Live::Nullpunkt => pattern_nullpunkt(&p, k),
            Live::Kick => pattern_fjord(&p, k),
            Live::Sine => pattern_sequencer(&p, k),
            Live::Shards => knob(&p, "GLITCH", [0.3, 0.25, 0.5, 0.85, 0.5, 0.2][k]),
            Live::Undertone => knob(&p, "CUTOFF", [300.0, 260.0, 500.0, 1600.0, 650.0, 300.0][k]),
            Live::Data => knob(&p, "REST", [0.8, 0.7, 0.6, 0.4, 0.5, 0.8][k]),
            Live::Ticks | Live::Swarm => {}
        }
    }

    pub fn build_board(trims: &[f32; 8]) -> Board {
        let (a, e) = audio::offline(Arc::new(EngineShared::new()), SR);
        let mut g = Graph::default();
        g.tempo = BPM;
        a.shared.tempo.set(BPM);

        let mixer = g.add_mixer(pos2(1400.0, 0.0), &a);
        g.rename_node(mixer, "Pulse Mix");
        g.set_mixer_channels(mixer, CHANNELS.len(), &a);
        if let Some(n) = g.node_mut(mixer)
            && let NodeKind::Mixer(m) = &mut n.kind
        {
            m.names = CHANNELS.iter().map(|s| s.to_string()).collect();
            m.bus_names.groups = ["Rhythm", "Tones", "Texture", ""].map(String::from);
            m.bus_names.returns = ["Space", "Echo", "Shatter", "Ring"].map(String::from);
            m.bus_names.sends = ["Space", "Echo", "Shatter", "Ring"].map(String::from);
        }
        let mp = mixer_params(&g, mixer);
        for ch in 0..CHANNELS.len() {
            mp.route[ch].store(route::GROUP + GROUP_OF[ch], Ordering::Relaxed);
            mp.pan[ch].set(PANS[ch]);
        }

        let mut parts = Vec::new();
        let mut boost = [0.0f32; 8];
        let mut code = 0;
        let mut swarm = 0;
        for (i, live) in LIVE.iter().enumerate() {
            let c = add_live(&mut g, &a, *live, pos2(0.0, i as f32 * 350.0));
            assert!(g.connect(port(c.out, 0), port(mixer, i), &a));
            let want = -20.0 - trims[i];
            let trim = want.clamp(-24.0, 24.0);
            mp.trim[i].set(trim);
            boost[i] = want - trim;
            match live {
                Live::Sine => code = c.source.unwrap(),
                Live::Swarm => swarm = c.out,
                _ => {}
            }
            parts.push(c.parts);
        }
        // The Code sequencer seeds the swarm as well.
        assert!(g.connect(port(code, MIDI_PORT), port(swarm, MIDI_PORT), &a));

        // Returns: a small dark room, a dotted echo, Frakture, a resonator
        // that tunes the clicks to F.
        let fx = |g: &mut Graph, kind: ModuleKind, title: &str, y: f32| {
            let id = g.add_module(kind, pos2(1000.0, y), &a);
            g.rename_node(id, title);
            id
        };
        let space = fx(&mut g, ModuleKind::Reverb, "Space", 0.0);
        let p = module_params(&g, space);
        knob(&p, "SIZE", 0.45);
        knob(&p, "DECAY", 2.2);
        knob(&p, "DAMP", 0.6);
        knob(&p, "MIX", 1.0);
        let echo = fx(&mut g, ModuleKind::PingPong, "Echo", 300.0);
        let p = module_params(&g, echo);
        knob(&p, "DIV", 4.0); // 1/16 dotted
        knob(&p, "FEEDBACK", 0.38);
        knob(&p, "TONE", 0.65);
        knob(&p, "MIX", 1.0);
        let frak = fx(&mut g, ModuleKind::Frakture, "Shatter", 600.0);
        let ring = fx(&mut g, ModuleKind::Resonator, "Ring", 900.0);
        let p = module_params(&g, ring);
        p.set_mode(3); // BELL
        knob(&p, "PITCH", hz(77.0)); // F5
        knob(&p, "DECAY", 1.4);
        knob(&p, "BRIGHT", 0.6);
        knob(&p, "MIX", 1.0);
        for (r, id) in [space, echo, frak, ring].into_iter().enumerate() {
            assert!(g.connect(port(mixer, 1 + r), port(id, 0), &a));
            assert!(g.connect(port(id, 0), port(mixer, RETURN_PORT + r), &a));
        }
        // Static sends: echo on the sines and bleeps, shards from the
        // engine and the kit, the ring from the clicks and ticks.
        mp.more_sends[0][2].set(db(Some(-8.0)));
        mp.more_sends[0][6].set(db(Some(-6.0)));
        mp.more_sends[1][0].set(db(Some(-2.0)));
        mp.more_sends[1][1].set(db(Some(-6.0)));
        mp.more_sends[1][2].set(db(Some(-4.0)));
        mp.more_sends[2][0].set(db(Some(-12.0)));
        mp.more_sends[2][3].set(db(Some(-10.0)));
        mp.returns[1].fader.set(db(Some(-5.0)));
        mp.returns[3].fader.set(db(Some(-8.0)));

        let tape = g.add_module(ModuleKind::Tape, pos2(1800.0, 0.0), &a);
        g.rename_node(tape, "Tape");
        let p = module_params(&g, tape);
        knob(&p, "SATURATION", 0.25);
        knob(&p, "WOW", 0.0);
        knob(&p, "FLUTTER", 0.0);
        let eq = g.add_module(ModuleKind::Equalizer, pos2(2100.0, 0.0), &a);
        g.rename_node(eq, "Polish");
        let p = module_params(&g, eq);
        knob(&p, "HP FREQ", 24.0);
        knob(&p, "B6 GAIN", 2.0);
        let master = g.add_mixer(pos2(2400.0, 0.0), &a);
        g.rename_node(master, "Master");
        g.set_mixer_channels(master, 1, &a);
        if let Some(n) = g.node_mut(master)
            && let NodeKind::Mixer(m) = &mut n.kind
        {
            m.names = vec!["Pulse Code".into()];
        }
        assert!(g.connect(port(mixer, 0), port(tape, 0), &a));
        assert!(g.connect(port(tape, 0), port(eq, 0), &a));
        assert!(g.connect(port(eq, 0), port(master, 0), &a));

        Board { graph: g, audio: a, engine: e, mixer, master, parts, frakture: frak, boost }
    }

    const M: Option<f32> = None;
    const fn l(v: f32) -> Option<f32> {
        Some(v)
    }

    /// Per section: each channel's level (None: muted), and its send to
    /// the space.
    fn levels(k: usize) -> ([Option<f32>; 8], f32) {
        match k {
            0 => ([l(0.0), M, M, M, l(-10.0), l(-8.0), l(-14.0), M], -8.0),
            1 => ([l(0.0), l(4.0), M, l(-6.0), l(-14.0), l(-10.0), M, M], -14.0),
            2 => ([l(0.0), l(4.0), l(-3.0), l(-4.0), l(-12.0), l(-10.0), l(-12.0), l(-14.0)], -12.0),
            3 => ([l(-2.0), l(-4.0), l(-4.0), M, l(-6.0), l(-5.0), l(-8.0), l(-10.0)], -4.0),
            4 => ([l(1.0), l(5.0), l(-2.0), l(-3.0), l(-12.0), l(-9.0), l(-9.0), l(-11.0)], -12.0),
            _ => ([l(-2.0), M, l(-6.0), M, l(-6.0), l(-6.0), M, l(-14.0)], -4.0),
        }
    }

    fn set_section(b: &Board, k: usize) {
        let g = &b.graph;
        let mp = mixer_params(g, b.mixer);
        let (lv, space) = levels(k);
        for ch in 0..CHANNELS.len() {
            match lv[ch] {
                Some(v) => {
                    mp.fader[ch].set(db(Some((v + b.boost[ch]).min(6.0))));
                    mp.mute[ch].store(false, Ordering::Relaxed);
                }
                None => {
                    mp.fader[ch].set(db(Some(-20.0)));
                    mp.mute[ch].store(true, Ordering::Relaxed);
                }
            }
            // The kit stays dry.
            mp.aux[ch].set(db(Some(if ch == 1 { space - 14.0 } else { space })));
        }
        for (i, live) in LIVE.iter().enumerate() {
            set_parts(g, *live, &b.parts[i], k);
        }
        let fp = module_params(g, b.frakture);
        let lvl = if k == 3 { 1.0 } else { 0.063_095_73 };
        knob(&fp, "IN", lvl);
        knob(&fp, "OUT", lvl);
    }

    pub fn arrange(b: &mut Board) {
        let mut song = Song::default();
        song.home = KEY;
        let colors = [6u8, 0, 2, 4, 1, 3];
        for (k, sec) in SECTIONS.iter().enumerate() {
            set_section(b, k);
            let id = song.add_scene(song::capture(&b.graph, &song, 0));
            let sc = song.scene_mut(id).unwrap();
            sc.name = sec.name.to_string();
            sc.color = colors[k];
            let last = k + 1 == SECTIONS.len();
            let mut step = Step::new(id);
            step.bars = if last { sec.bars + 2 } else { sec.bars };
            step.morph = match k {
                2 => 1,
                5 => 4,
                _ => 0,
            };
            step.then = if last { Then::Stop } else { Then::Next };
            song.steps.push(step);
        }
        song.on = true;
        set_section(b, 0);
        b.graph.song = song;
    }

    pub fn play_song(b: &mut Board, seconds: f64) -> (Vec<f32>, Vec<f32>) {
        use crate::audio::engine::Command;
        use crate::song::{Player, Transport};
        let a = &b.audio;
        let chunk = 256usize;
        let mut buf = vec![0.0f32; chunk * 2];
        for _ in 0..(SR as usize / chunk) {
            b.engine.render(&mut buf, 2);
        }
        let mut player = Player::default();
        a.shared.running.store(true, Ordering::Relaxed);
        let frames = (seconds * SR as f64) as usize;
        let (mut left, mut right) = (Vec::with_capacity(frames), Vec::with_capacity(frames));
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
            b.engine.render(&mut buf, 2);
            for f in buf.chunks(2) {
                left.push(f[0]);
                right.push(f[1]);
            }
        }
        (left, right)
    }

    /// Builds the board and the song, plays it through, sets the master so
    /// the loudest moment peaks at −1 dBFS, and saves the demo.
    #[test]
    #[ignore]
    fn make_pulse_code() {
        let trims: [f32; 8] = std::array::from_fn(|i| {
            let l = live_level(LIVE[i]);
            println!("{:?}: {l:.1} dB alone", LIVE[i]);
            l
        });
        let mut b = build_board(&trims);
        arrange(&mut b);
        let seconds = (BARS as f64 + 2.0) * 4.0 * SPB + 1.0;
        let out = play_song(&mut b, seconds);
        let pk = peak(&out);
        for s in SECTIONS.iter() {
            let a = (s.bar as f64 * 4.0 * SPB * SR as f64) as usize + SR as usize / 4;
            let z = (((s.bar + s.bars) as f64 * 4.0 * SPB * SR as f64) as usize).min(out.0.len());
            let w = &out.0[a..z];
            let rms = (w.iter().map(|x| x * x).sum::<f32>() / w.len() as f32).sqrt();
            println!("{:>13}: {:.1} dB RMS", s.name, 20.0 * rms.max(1e-7).log10());
        }
        println!("peak {pk:.2} ({:.1} dBFS)", 20.0 * pk.log10());
        let mut heard = out.clone();
        let gain = 10f32.powf(-1.0 / 20.0) / pk.max(1e-6);
        normalize(&mut heard, -1.0);
        let wav = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/showcase-previews/pulse-code.wav");
        std::fs::create_dir_all(wav.parent().unwrap()).unwrap();
        write_wav(&wav, &heard);
        println!("render: {}", wav.display());

        let master = (FADER_UNITY.powi(3) * gain).cbrt().min(1.0);
        println!("master fader {master:.3} ({:+.1} dB)", 20.0 * gain.log10());
        mixer_params(&b.graph, b.master).master.set(master);
        let mid = b.master;
        for sc in b.graph.song.scenes.iter_mut() {
            if let Some(song::State::Mixer { master: m, .. }) = sc.nodes.get_mut(&mid) {
                *m = master;
            }
        }
        for (id, at) in crate::ui::layout::plan(&b.graph, None) {
            b.graph.node_mut(id).unwrap().pos = at;
        }
        std::fs::create_dir_all(demo_dir()).unwrap();
        let path = demo_dir().join("Pulse Code.audioboard");
        crate::project::save_project(&path, &crate::project::snapshot(&b.graph)).unwrap();
        println!("saved {}", path.display());
    }

    /// The demo shipped with the app opens, its song in place.
    #[test]
    fn the_pulse_code_demo_opens_whole() {
        let demos = crate::project::demos();
        let (_, path) = demos.iter().find(|(n, _)| n == "Pulse Code").expect("the Pulse Code demo");
        let project = crate::project::load_project(path).unwrap();
        let (mut g, a, _e) = setup();
        crate::project::restore(&mut g, &project, &a);
        assert!(g.nodes.iter().any(|n| matches!(&n.kind,
            NodeKind::Module(m) if m.params.kind == ModuleKind::Nullpunkt)));
        let song = &g.song;
        assert!(song.on);
        assert_eq!(song.home, KEY);
        let names: Vec<&str> = song.steps.iter().map(|s| song.scene(s.scene).unwrap().name.as_str()).collect();
        assert_eq!(names, SECTIONS.map(|s| s.name));
        assert_eq!(g.tempo, BPM);
    }

    /// The render, section by section: the strongest pitch classes, which
    /// should be F minor pentatonic's (F A♭ B♭ C E♭).
    #[test]
    #[ignore]
    fn pulse_code_in_key() {
        use super::showcase::{NAMES, chroma};
        let wav = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/showcase-previews/pulse-code.wav");
        let clip = crate::audio::modules::stems::Clip::load(&wav).unwrap();
        let mono: Vec<f32> = clip.left.iter().zip(&clip.right).map(|(l, r)| 0.5 * (l + r)).collect();
        let ok = [5usize, 8, 10, 0, 3];
        for sec in SECTIONS.iter() {
            let a = (sec.bar as f64 * 4.0 * SPB * SR as f64) as usize;
            let z = (((sec.bar + sec.bars) as f64 * 4.0 * SPB * SR as f64) as usize).min(mono.len());
            let (c, _) = chroma(&mono[a..z]);
            let max = c.iter().cloned().fold(0.0, f32::max);
            let mut row: Vec<(usize, f32)> = (0..12).map(|i| (i, c[i] / max)).collect();
            row.sort_by(|a, b| b.1.total_cmp(&a.1));
            let top: Vec<String> = row
                .iter()
                .take(6)
                .map(|(i, r)| format!("{}{} {:.0}%", NAMES[*i], if ok.contains(i) { "" } else { "*" }, r * 100.0))
                .collect();
            println!("{:>13}: {}", sec.name, top.join(", "));
        }
    }

    /// What a pure-sine Quartz plays for an A4: its pitch and how much of
    /// it is the fundamental.
    #[test]
    #[ignore]
    fn pulse_code_sine_is_pure() {
        let a4 = [N { at: 0.0, len: 1.0, key: 69, vel: 100 }];
        let s = render_at(
            BPM,
            |g, a, mixer| {
                let q = g.add_module(ModuleKind::Quartz, pos2(0.0, 0.0), a);
                sine_voice(&module_params(g, q), 8.0);
                g.connect(port(q, 0), port(mixer, 0), a);
            },
            &[(&a4, 0)],
            2.0,
        );
        let x = &s.0[2000..2000 + 8192];
        let h: Vec<f32> = [440.0, 880.0, 1320.0, 1760.0].iter().map(|&f| super::showcase::goertzel(x, f)).collect();
        println!("harmonics of A4: {:?} (peak {:.2})", h, peak(&s));
    }
}

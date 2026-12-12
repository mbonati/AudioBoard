//! Timing benchmarks, not run by default:
//! `cargo test --release perf -- --ignored --nocapture --test-threads=1`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::pos2;

use crate::audio::engine::Engine;
use crate::audio::modules::ModuleKind;
use crate::audio::params::{EngineShared, osc};
use crate::audio::{self, AudioHandle};
use crate::graph::{Graph, NodeKind, PortRef};

const SR: u32 = 48_000;

fn setup() -> (Graph, AudioHandle, Engine) {
    let (handle, engine) = audio::offline(Arc::new(EngineShared::new()), SR);
    (Graph::default(), handle, engine)
}

fn port(node: u32, port: usize) -> PortRef {
    PortRef { node, port }
}

/// Renders `seconds` of audio in device-sized buffers (512 frames) and
/// returns the share of real time it took (the best of five runs, which
/// filters out scheduling noise).
fn load(e: &mut Engine, seconds: f32) -> f64 {
    let frames = (SR as f32 * seconds / 5.0) as usize;
    let mut buf = vec![0.0f32; 512 * 2];
    // Warm up (buffers, caches, plugin start).
    for _ in 0..40 {
        e.render(&mut buf, 2);
    }
    (0..5)
        .map(|_| {
            let start = Instant::now();
            for _ in 0..frames / 512 {
                e.render(&mut buf, 2);
            }
            start.elapsed().as_secs_f64() / (seconds as f64 / 5.0)
        })
        .fold(f64::INFINITY, f64::min)
}

/// Vesper makes its sounds on a thread of its own: this waits until they have
/// arrived, so that it's measured playing them.
fn settle(g: &Graph, node: u32, e: &mut Engine) {
    use crate::audio::modules::vesper::{SAMPLED, sound, viz};
    let Some(NodeKind::Module(m)) = g.node(node).map(|n| &n.kind) else {
        return;
    };
    if m.params.kind != ModuleKind::Vesper {
        return;
    }
    let mut buf = vec![0.0f32; 512 * 2];
    for _ in 0..1000 {
        e.render(&mut buf, 2);
        if (0..SAMPLED).all(|l| m.params.viz[viz::LOADED + l].get() == sound(&m.params, l) as f32) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn report(name: &str, share: f64) {
    eprintln!(
        "{name:<28} {:>7.3}% of real time  ({:>6.2} µs per 64-frame block)",
        share * 100.0,
        share * 64.0 / SR as f64 * 1e6
    );
}

#[test]
#[ignore]
fn perf_audio_modules() {
    // Every module fed by a saw, into the mixer.
    for kind in ModuleKind::ALL {
        let (mut g, a, mut e) = setup();
        let src = g.add_osc(pos2(0.0, 0.0), &a);
        let m = g.add_module(kind, pos2(0.0, 0.0), &a);
        let mix = g.add_mixer(pos2(0.0, 0.0), &a);
        g.connect(port(src, 0), port(m, 0), &a);
        g.connect(port(m, 0), port(mix, 0), &a);
        settle(&g, m, &mut e);
        report(kind.def().name, load(&mut e, 4.0));
    }
    let (mut g, a, mut e) = setup();
    let src = g.add_osc(pos2(0.0, 0.0), &a);
    let mix = g.add_mixer(pos2(0.0, 0.0), &a);
    g.connect(port(src, 0), port(mix, 0), &a);
    report("Oscillator + mixer", load(&mut e, 4.0));
    let (g, _a, mut e) = setup();
    drop(g);
    report("Empty engine", load(&mut e, 4.0));
}

/// A large patch: `chains` voices of osc → filter → delay → reverb, all
/// modulated by Random and summed in mixers.
fn big_patch(g: &mut Graph, a: &AudioHandle, chains: usize) {
    let mut mixers = Vec::new();
    for c in 0..chains {
        let y = c as f32 * 320.0;
        let lfo = g.add_module(ModuleKind::Random, pos2(0.0, y), a);
        let o = g.add_osc(pos2(300.0, y), a);
        let f = g.add_module(ModuleKind::Filter, pos2(600.0, y), a);
        let d = g.add_module(ModuleKind::Delay, pos2(900.0, y), a);
        let r = g.add_module(ModuleKind::Reverb, pos2(1200.0, y), a);
        if let NodeKind::Osc(p) = &g.node(o).unwrap().kind {
            p.params.set(osc::FREQ, 110.0 * (c + 1) as f32);
        }
        g.connect(port(lfo, 0), port(o, 0), a);
        g.connect(port(o, 0), port(f, 0), a);
        g.connect(port(lfo, 0), port(f, 1), a);
        g.connect(port(f, 0), port(d, 0), a);
        g.connect(port(d, 0), port(r, 0), a);
        if c % 4 == 0 {
            mixers.push(g.add_mixer(pos2(1600.0, y), a));
        }
        g.connect(port(r, 0), port(*mixers.last().unwrap(), c % 4), a);
    }
}

/// Many independent branches: every module (but Vesper, which loads its
/// sounds on a thread of its own) fed by a saw and played by a sequencer,
/// modules with only a MIDI out through a MIDI Note, `chains` voices of
/// [`big_patch`], and a voice nobody hears (it rests), all into mixers.
pub(crate) fn wide_patch(g: &mut Graph, a: &AudioHandle, chains: usize) {
    use crate::graph::MIDI_PORT;
    big_patch(g, a, chains);
    let saw = g.add_osc(pos2(0.0, -400.0), a);
    let seq = g.add_module(ModuleKind::Sequencer, pos2(300.0, -400.0), a);
    let mut mixer = 0;
    let mut channel = 0;
    let mut to_mixer = |g: &mut Graph, from: PortRef| {
        if channel % 4 == 0 {
            mixer = g.add_mixer(pos2(2000.0, channel as f32 * 80.0), a);
        }
        g.connect(from, port(mixer, channel % 4), a);
        channel += 1;
    };
    for (i, kind) in ModuleKind::ALL.into_iter().enumerate() {
        if kind == ModuleKind::Vesper {
            continue;
        }
        let m = g.add_module(kind, pos2(600.0, -800.0 - i as f32 * 300.0), a);
        let node = g.node(m).unwrap();
        let (ins, outs) = (node.input_ports(), node.output_ports());
        for p in ins {
            let from = if p == MIDI_PORT {
                port(seq, MIDI_PORT)
            } else {
                port(saw, 0)
            };
            g.connect(from, port(m, p), a);
        }
        if outs.contains(&0) {
            to_mixer(g, port(m, 0));
        } else if outs.contains(&MIDI_PORT) {
            let note = g.add_module(ModuleKind::MidiNote, pos2(900.0, -800.0 - i as f32 * 300.0), a);
            g.connect(port(m, MIDI_PORT), port(note, MIDI_PORT), a);
            to_mixer(g, port(note, 0));
        }
    }
    let lost = g.add_osc(pos2(0.0, -600.0), a);
    let verb = g.add_module(ModuleKind::Reverb, pos2(300.0, -600.0), a);
    g.connect(port(lost, 0), port(verb, 0), a);
}

#[test]
#[ignore]
fn perf_audio_patches() {
    let (mut g, a, mut e) = setup();
    crate::ui::app::demo_patch(&mut g, &a);
    report("Demo patch", load(&mut e, 4.0));
    for chains in [4, 16] {
        let (mut g, a, mut e) = setup();
        big_patch(&mut g, &a, chains);
        report(&format!("{} nodes", g.nodes.len()), load(&mut e, 2.0));
    }
}

/// Like [`load`], in device buffers of `frames`.
fn load_in(e: &mut Engine, seconds: f32, frames: usize) -> f64 {
    let total = (SR as f32 * seconds / 5.0) as usize;
    let mut buf = vec![0.0f32; frames * 2];
    for _ in 0..(20_000 / frames).max(40) {
        e.render(&mut buf, 2);
    }
    (0..5)
        .map(|_| {
            let start = Instant::now();
            for _ in 0..total / frames {
                e.render(&mut buf, 2);
            }
            start.elapsed().as_secs_f64() / (seconds as f64 / 5.0)
        })
        .fold(f64::INFINITY, f64::min)
}

/// Large patches on one core and spread over the performance cores (as the
/// app decides, past `PARALLEL_LOAD`), in small and usual device buffers.
#[test]
#[ignore]
fn perf_multicore() {
    type Build = fn(&mut Graph, &AudioHandle);
    let patches: [(&str, Build); 4] = [
        ("Demo patch", |g, a| crate::ui::app::demo_patch(g, a)),
        ("16 voices", |g, a| big_patch(g, a, 16)),
        ("32 voices", |g, a| big_patch(g, a, 32)),
        ("Every module + 16 voices", |g, a| wide_patch(g, a, 16)),
    ];
    eprintln!(
        "{} threads ({} workers)",
        crate::audio::parallel::default_threads(),
        crate::audio::parallel::default_threads() - 1
    );
    for (name, build) in patches {
        for frames in [128, 512] {
            let mut shares = [0.0; 2];
            for (parallel, share) in [false, true].into_iter().zip(&mut shares) {
                let (mut g, a, mut e) = setup();
                build(&mut g, &a);
                e.set_parallel(parallel);
                *share = load_in(&mut e, 2.0, frames);
            }
            let nodes = {
                let (mut g, a, _e) = setup();
                build(&mut g, &a);
                g.nodes.len()
            };
            eprintln!(
                "{name:<26} {nodes:>4} nodes, {frames:>4} frames: one core {:>6.2}%  several {:>6.2}%  ×{:.2}",
                shares[0] * 100.0,
                shares[1] * 100.0,
                shares[0] / shares[1]
            );
        }
    }
}

/// A VST3 plugin played from a different thread each block (as the worker
/// threads may) sounds exactly as one played from a single thread: plugins
/// don't mind which thread calls `process`, only that one call runs at a
/// time (the engine runs each node once per pass, on one thread).
#[test]
#[ignore]
fn perf_plugin_threads() {
    let name = std::env::var("PERF_PLUGIN").unwrap_or_else(|_| "Dexed".into());
    let path = std::path::Path::new("/Library/Audio/Plug-Ins/VST3").join(format!("{name}.vst3"));
    if !path.exists() {
        eprintln!("{} not installed", path.display());
        return;
    }
    let play = |hop: bool| {
        let mut host = vst3_host::Vst3Host::builder()
            .sample_rate(48_000.0)
            .block_size(512)
            .with_process_isolation(false)
            .build()
            .unwrap();
        let mut l = crate::audio::plugin::load(&mut host, &path).unwrap();
        let mut b = vst3_host::AudioBuffers::new(l.meta.inputs, l.meta.outputs, 512, 48_000.0);
        let chan = vst3_host::MidiChannel::from_index(0).unwrap();
        let mut out = Vec::new();
        for k in 0..400 {
            if k % 50 == 0 {
                for note in [48u8, 55, 64] {
                    let _ = l.plugin.send_midi_event(vst3_host::MidiEvent::NoteOn {
                        channel: chan,
                        note,
                        velocity: 100,
                    });
                }
            }
            if hop {
                std::thread::scope(|s| {
                    s.spawn(|| {
                        let _ = l.plugin.process_audio(&mut b);
                    });
                });
            } else {
                let _ = l.plugin.process_audio(&mut b);
            }
            out.extend(b.outputs.iter().flat_map(|ch| ch.iter().copied()));
        }
        out
    };
    let one = play(false);
    let hopping = play(true);
    let peak = one.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let same = one.iter().zip(&hopping).all(|(a, b)| a.to_bits() == b.to_bits());
    eprintln!("{name}: peak {peak:.3}, same samples from a new thread each block: {same}");
    assert!(peak > 1e-3, "it plays");
    assert!(same);
}

#[test]
#[ignore]
fn perf_snapshot() {
    let (mut g, a, _e) = setup();
    big_patch(&mut g, &a, 16);
    let start = Instant::now();
    for _ in 0..50 {
        std::hint::black_box(crate::project::snapshot(&g));
    }
    eprintln!(
        "snapshot, {} nodes: {:?}",
        g.nodes.len(),
        start.elapsed() / 50
    );
    let path = std::path::Path::new("/Library/Audio/Plug-Ins/VST3/Originals - Cinematic Pads.vst3");
    if path.exists() {
        g.add_plugin(path, pos2(0.0, 0.0), &a).unwrap();
        let start = Instant::now();
        for _ in 0..10 {
            std::hint::black_box(crate::project::snapshot(&g));
        }
        eprintln!(
            "snapshot with an instrument plugin: {:?}",
            start.elapsed() / 10
        );
    }
}

/// Mean CPU time of editor frames (UI + tessellation) and the vertices of
/// the last one. `zooming`: the view zooms every frame (as in auto-fit and
/// layout animations).
fn ui_frames(g: &mut Graph, a: &AudioHandle, zooming: bool) -> (Duration, Duration, usize) {
    let ctx = egui::Context::default();
    let mut editor = crate::ui::canvas::Editor::new();
    let mut run = Duration::ZERO;
    let mut tess = Duration::ZERO;
    let mut vertices = 0;
    let frames = 120;
    for f in 0..frames + 10 {
        let time = f as f64 / 60.0;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1500.0, 900.0),
            )),
            time: Some(time),
            ..Default::default()
        };
        for node in &mut g.nodes {
            node.update_meters(1.0 / 60.0);
        }
        if zooming && f >= 10 {
            // Back and forth between 40% and 160%.
            let target = 1.0 + 0.6 * ((f - 10) as f32 * 0.05).sin();
            editor.zoom_by(target / editor.zoom, time);
        }
        let t = Instant::now();
        let mut out = ctx.run_ui(input, |ui| editor.show(ui, g, a));
        let t1 = Instant::now();
        let shapes = std::mem::take(&mut out.shapes);
        let meshes = ctx.tessellate(shapes, out.pixels_per_point);
        let t2 = Instant::now();
        out.textures_delta.clear();
        if f >= 10 {
            run += t1 - t;
            tess += t2 - t1;
            vertices = meshes
                .iter()
                .map(|m| match &m.primitive {
                    egui::epaint::Primitive::Mesh(mesh) => mesh.vertices.len(),
                    _ => 0,
                })
                .sum();
        }
    }
    (run / frames, tess / frames, vertices)
}

#[test]
#[ignore]
fn perf_ui() {
    for zooming in [false, true] {
        let what = if zooming { "zooming" } else { "still" };
        let (mut g, a, mut e) = setup();
        crate::ui::app::demo_patch(&mut g, &a);
        let mut buf = vec![0.0f32; 1024];
        e.render(&mut buf, 2);
        let (run, tess, vertices) = ui_frames(&mut g, &a, zooming);
        eprintln!(
            "UI demo, {what:<8} build {run:>10.2?}  tessellate {tess:>10.2?}  {vertices:>6} vertices"
        );
        for chains in [4, 16] {
            let (mut g, a, _e) = setup();
            big_patch(&mut g, &a, chains);
            let (run, tess, vertices) = ui_frames(&mut g, &a, zooming);
            let n = g.nodes.len();
            eprintln!(
                "UI {n:>3} nodes, {what:<8} build {run:>10.2?}  tessellate {tess:>10.2?}  {vertices:>6} vertices"
            );
        }
    }
}

/// One module for a while, to profile it: `PERF_MODULE=Drone`, and
/// `PERF_SECS` of audio (default 20).
#[test]
#[ignore]
fn perf_one_module() {
    let name = std::env::var("PERF_MODULE").unwrap_or_else(|_| "Drone".into());
    let kind = ModuleKind::ALL
        .into_iter()
        .find(|k| k.def().name == name)
        .expect("module name");
    let (mut g, a, mut e) = setup();
    let src = g.add_osc(pos2(0.0, 0.0), &a);
    let m = g.add_module(kind, pos2(0.0, 0.0), &a);
    let mix = g.add_mixer(pos2(0.0, 0.0), &a);
    g.connect(port(src, 0), port(m, 0), &a);
    g.connect(port(m, 0), port(mix, 0), &a);
    let secs = std::env::var("PERF_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20.0);
    settle(&g, m, &mut e);
    report(kind.def().name, load(&mut e, secs));
}

#[test]
#[ignore]
fn perf_fastmath() {
    use crate::audio::fastmath;
    let n = 50_000_000;
    let time = |name: &str, f: &dyn Fn(f32) -> f32| {
        let start = Instant::now();
        let mut acc = 0.0f32;
        let mut x = 0.0f32;
        for _ in 0..n {
            acc += f(x);
            x += 0.000_013;
            if x > 1.0 {
                x -= 1.0;
            }
        }
        std::hint::black_box(acc);
        eprintln!(
            "{name:<12} {:.2} ns",
            start.elapsed().as_secs_f64() * 1e9 / n as f64
        );
    };
    time("empty", &|x| x);
    time("sin_turns", &|x| fastmath::sin_turns(x));
    time("std sin", &|x| (x * std::f32::consts::TAU).sin());
    time("exp2", &|x| fastmath::exp2(x));
    time("std exp2", &|x| x.exp2());
    time("tanh", &|x| fastmath::tanh(x * 3.0));
    time("std tanh", &|x| (x * 3.0).tanh());
    time("poly_blep", &|x| crate::audio::dsp::poly_blep(x, 0.01));
}

/// Which kinds of shapes the vertices come from (demo patch, one frame).
#[test]
#[ignore]
fn perf_ui_vertices() {
    use egui::epaint::{ClippedShape, Primitive, Shape};
    let (mut g, a, _e) = setup();
    crate::ui::app::demo_patch(&mut g, &a);
    let ctx = egui::Context::default();
    let mut editor = crate::ui::canvas::Editor::new();
    let mut shapes = Vec::new();
    for f in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1500.0, 900.0),
            )),
            time: Some(f as f64 / 60.0),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| editor.show(ui, &mut g, &a));
        out.textures_delta.clear();
        shapes = out.shapes;
    }
    fn kind(s: &Shape) -> &'static str {
        match s {
            Shape::Text(_) => "text",
            Shape::Path(_) => "path",
            Shape::LineSegment { .. } => "line",
            Shape::Circle(_) => "circle",
            Shape::Rect(r) if r.blur_width > 0.0 => "shadow",
            Shape::Rect(_) => "rect",
            Shape::CubicBezier(_) => "bezier",
            Shape::Mesh(_) => "mesh",
            Shape::Vec(_) => "vec",
            _ => "other",
        }
    }
    let mut totals: std::collections::BTreeMap<&str, (usize, usize)> = Default::default();
    let mut flat = Vec::new();
    for ClippedShape {
        clip_rect,
        shape,
        transform_after_tessellation,
    } in shapes
    {
        let wrap = |s| ClippedShape {
            clip_rect,
            shape: s,
            transform_after_tessellation,
        };
        match shape {
            Shape::Vec(v) => flat.extend(v.into_iter().map(wrap)),
            s => flat.push(wrap(s)),
        }
    }
    for cs in flat {
        let k = kind(&cs.shape);
        let verts: usize = ctx
            .tessellate(vec![cs], 2.0)
            .iter()
            .map(|m| match &m.primitive {
                Primitive::Mesh(mesh) => mesh.vertices.len(),
                _ => 0,
            })
            .sum();
        let e = totals.entry(k).or_default();
        e.0 += 1;
        e.1 += verts;
    }
    for (k, (n, v)) in totals {
        eprintln!("{k:<8} {n:>5} shapes {v:>7} vertices (at 2x)");
    }
}

#[test]
#[ignore]
fn perf_layout() {
    for chains in [4, 16] {
        let (mut g, a, _e) = setup();
        big_patch(&mut g, &a, chains);
        let start = Instant::now();
        for _ in 0..10 {
            std::hint::black_box(crate::ui::layout::plan(&g, None));
        }
        eprintln!("layout {} nodes: {:?}", g.nodes.len(), start.elapsed() / 10);
    }
}

/// Cost of real plugins per second of audio, processed in blocks of 64 vs 512.
#[test]
#[ignore]
fn perf_plugins_block_size() {
    let dir = std::path::Path::new("/Library/Audio/Plug-Ins/VST3");
    for name in [
        "Vital",
        "ValhallaSupermassive",
        "ValhallaFreqEcho",
        "Originals - Cinematic Pads",
    ] {
        let path = dir.join(format!("{name}.vst3"));
        if !path.exists() {
            continue;
        }
        for block in [64usize, 512] {
            let mut host = vst3_host::Vst3Host::builder()
                .sample_rate(48_000.0)
                .block_size(block)
                .with_process_isolation(false)
                .build()
                .unwrap();
            let mut l = crate::audio::plugin::load(&mut host, &path).unwrap();
            let mut b =
                vst3_host::AudioBuffers::new(l.meta.inputs, l.meta.outputs, block, 48_000.0);
            for ch in b.inputs.iter_mut() {
                for (i, s) in ch.iter_mut().enumerate() {
                    *s = ((i as f32) * 0.05).sin() * 0.3;
                }
            }
            let chan = vst3_host::MidiChannel::from_index(0).unwrap();
            let _ = l.plugin.send_midi_event(vst3_host::MidiEvent::NoteOn {
                channel: chan,
                note: 60,
                velocity: 100,
            });
            let blocks = 48_000 * 4 / block;
            for _ in 0..blocks / 4 {
                let _ = l.plugin.process_audio(&mut b);
            }
            let start = Instant::now();
            for _ in 0..blocks {
                let _ = l.plugin.process_audio(&mut b);
            }
            let share = start.elapsed().as_secs_f64() / 4.0;
            eprintln!(
                "{name:<28} block {block:>4}: {:>6.2}% of real time",
                share * 100.0
            );
        }
    }
}

/// The big patch playing, then stopped: once the tails are gone, effects
/// and sources rest.
#[test]
#[ignore]
fn perf_stopped_patch() {
    let shared = Arc::new(EngineShared::new());
    let (a, mut e) = audio::offline(shared.clone(), SR);
    let mut g = Graph::default();
    big_patch(&mut g, &a, 16);
    report("84 nodes, playing", load(&mut e, 2.0));
    shared
        .running
        .store(false, std::sync::atomic::Ordering::Relaxed);
    let mut buf = vec![0.0f32; 512 * 2];
    for _ in 0..(SR as usize * 20 / 512) {
        e.render(&mut buf, 2);
    }
    report("84 nodes, stopped (tails gone)", load(&mut e, 2.0));
}

/// One plugin's cost per process call: mean, 99th percentile and worst,
/// idle and playing notes. `PERF_PLUGIN=Triaz Player`.
#[test]
#[ignore]
fn perf_plugin_calls() {
    let name = std::env::var("PERF_PLUGIN").unwrap_or_else(|_| "Triaz Player".into());
    let path = std::path::Path::new("/Library/Audio/Plug-Ins/VST3").join(format!("{name}.vst3"));
    for block in [64usize, 512] {
        let mut host = vst3_host::Vst3Host::builder()
            .sample_rate(48_000.0)
            .block_size(block)
            .with_process_isolation(false)
            .build()
            .unwrap();
        let mut l = crate::audio::plugin::load(&mut host, &path).unwrap();
        eprintln!(
            "{name}: inputs {} outputs {} midi {}",
            l.meta.inputs, l.meta.outputs, l.meta.midi
        );
        let mut b = vst3_host::AudioBuffers::new(l.meta.inputs, l.meta.outputs, block, 48_000.0);
        let period = block as f64 / 48_000.0;
        let chan = vst3_host::MidiChannel::from_index(9).unwrap();
        for phase in ["idle", "notes"] {
            let calls = 48_000 * 6 / block;
            let mut times = Vec::with_capacity(calls);
            for k in 0..calls {
                if phase == "notes" && k % (48_000 / 8 / block).max(1) == 0 {
                    for note in [36u8, 38, 42] {
                        let _ = l.plugin.send_midi_event(vst3_host::MidiEvent::NoteOn {
                            channel: chan,
                            note,
                            velocity: 110,
                        });
                    }
                }
                let t = Instant::now();
                let _ = l.plugin.process_audio(&mut b);
                times.push(t.elapsed().as_secs_f64());
                // Real time, as a device would call it.
                let left = period - times[k];
                if left > 0.0 {
                    std::thread::sleep(Duration::from_secs_f64(left));
                }
            }
            let peak = b
                .outputs
                .iter()
                .flatten()
                .fold(0.0f32, |m, s| m.max(s.abs()));
            times.sort_by(f64::total_cmp);
            let mean = times.iter().sum::<f64>() / times.len() as f64;
            let p99 = times[times.len() * 99 / 100];
            let worst = times[times.len() - 1];
            eprintln!(
                "  block {block:>4} {phase:<5}: mean {:>5.1}% p99 {:>6.1}% worst {:>7.1}% of the block's time (out peak {peak:.3})",
                mean / period * 100.0,
                p99 / period * 100.0,
                worst / period * 100.0
            );
        }
    }
}

/// The Equalizer with everything working: six dynamic bands, HP and LP.
#[test]
#[ignore]
fn perf_equalizer_busy() {
    use crate::audio::modules::equalizer::{self, BANDS, band, bp, data};
    let (mut g, a, mut e) = setup();
    let src = g.add_osc(pos2(0.0, 0.0), &a);
    let m = g.add_module(ModuleKind::Equalizer, pos2(0.0, 0.0), &a);
    let mix = g.add_mixer(pos2(0.0, 0.0), &a);
    g.connect(port(src, 0), port(m, 0), &a);
    g.connect(port(m, 0), port(mix, 0), &a);
    if let NodeKind::Module(node) = &g.node(m).unwrap().kind {
        let p = &node.params;
        for b in 0..BANDS {
            p.set(bp(b, band::GAIN), 3.0);
            p.set(bp(b, band::RANGE), -6.0);
            p.set(bp(b, band::THRESHOLD), -30.0);
        }
        p.data[data::BAND_MODE + 2].set(equalizer::MID as f32);
        p.data[data::HP_ON].set(1.0);
        p.data[data::LP_ON].set(1.0);
        p.data[data::HP_SLOPE].set(3.0);
    }
    report("Equalizer, all bands dynamic", load(&mut e, 4.0));
}

/// Magma with everything working: four filters (48 dB, styles), two
/// XLFOs on their frequencies, then the same in High Quality.
#[test]
#[ignore]
fn perf_magma_busy() {
    use crate::audio::modules::magma::{self, FILTERS, data, filt, fp, modulation};
    for hq in [false, true] {
        let (mut g, a, mut e) = setup();
        let src = g.add_osc(pos2(0.0, 0.0), &a);
        let m = g.add_module(ModuleKind::Magma, pos2(0.0, 0.0), &a);
        let mix = g.add_mixer(pos2(0.0, 0.0), &a);
        g.connect(port(src, 0), port(m, 0), &a);
        g.connect(port(m, 0), port(mix, 0), &a);
        if let NodeKind::Module(node) = &g.node(m).unwrap().kind {
            let p = &node.params;
            for f in 0..FILTERS {
                p.data[data::FILTER_ON + f].set(1.0);
                p.data[data::SLOPE + f].set(3.0);
                p.data[data::STYLE + f].set(f as f32);
                magma::add_slot(p, modulation::SRC_XLFO + f % 2, fp(f, filt::FREQ));
            }
            p.data[data::ROUTING].set(3.0);
            p.data[data::HQ].set(if hq { 1.0 } else { 0.0 });
        }
        report(
            if hq {
                "Magma, busy, High Quality"
            } else {
                "Magma, busy"
            },
            load(&mut e, 4.0),
        );
    }
}

/// Pops 66 at its busiest: all fifteen instruments on every step at 240
/// BPM, every waveform reshaped (WAVE, BEND, DRIVE all the way up).
#[test]
#[ignore]
fn perf_pops_busy() {
    use crate::audio::modules::pops::rhythms::{MAX_LEN, Rhythm};
    use crate::audio::modules::pops::voices::COUNT;
    use crate::audio::modules::pops::{self, TEMPO, data, ip, knob};
    for shaped in [false, true] {
        let (mut g, a, mut e) = setup();
        let m = g.add_module(ModuleKind::Pops, pos2(0.0, 0.0), &a);
        let mix = g.add_mixer(pos2(0.0, 0.0), &a);
        g.connect(port(m, 0), port(mix, 0), &a);
        if let NodeKind::Module(node) = &g.node(m).unwrap().kind {
            let p = &node.params;
            let all = Rhythm {
                name: "ALL",
                per_beat: 4,
                len: 16,
                rows: [(1u32 << MAX_LEN.min(16)) - 1; COUNT],
            };
            pops::set_user(p, 0, &all);
            p.data[data::SOURCE].set(1.0);
            p.data[data::PATTERN].set(0.0);
            p.data[data::SYNC].set(0.0);
            p.data[data::RUNNING].set(1.0);
            p.set(TEMPO, 240.0);
            if shaped {
                for i in 0..COUNT {
                    p.set(ip(i, knob::WAVE), 0.8);
                    p.set(ip(i, knob::BEND), 0.5);
                    p.set(ip(i, knob::DRIVE), 0.5);
                }
            }
        }
        report(
            if shaped {
                "Pops 66, busy, reshaped"
            } else {
                "Pops 66, busy"
            },
            load(&mut e, 4.0),
        );
    }
}

/// The Console with all 24 channels playing: oscillators alone, then
/// through the Console, then with every channel sending on AUX.
#[test]
#[ignore]
fn perf_console_24() {
    use crate::graph::Console;
    for stage in 0..3 {
        let (mut g, a, mut e) = setup();
        let c = g.add_console(pos2(0.0, 0.0), &a);
        g.set_console(
            c,
            Console {
                channels: 24,
                horizontal: true,
            },
            &a,
        );
        for ch in 0..24 {
            let o = g.add_osc(pos2(0.0, 0.0), &a);
            if stage > 0 {
                g.connect(port(o, 0), port(c, ch), &a);
            }
        }
        if let NodeKind::Mixer(m) = &g.node(c).unwrap().kind
            && stage == 2
        {
            for ch in 0..24 {
                m.params.aux[ch].set(0.5);
            }
        }
        let name = [
            "24 oscillators, unpatched",
            "24 oscillators into Console",
            "  … every channel on AUX",
        ][stage];
        report(name, load(&mut e, 4.0));
    }
}

/// A saved project playing, at a 512-frame buffer: its load offline, every
/// callback's time made in real time (mean, 99th percentile, worst) and what
/// each node costs; rounds alternate every node running (as before unheard
/// nodes rested) and unheard nodes resting, so a laptop's thermal drift
/// shows in both. `PERF_PROJECT=path/to/project.audioboard` (default: the
/// Fjord project in ~/Documents/AudioBoard); `PERF_SPIN=1` waits busy
/// between callbacks instead of sleeping (the CPU's idle states left out).
#[test]
#[ignore]
fn perf_project() {
    use crate::audio::engine::profile;
    let path = std::env::var("PERF_PROJECT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default())
                .join("Documents/AudioBoard/Fjord.audioboard")
        });
    let Ok(project) = crate::project::load_project(&path) else {
        eprintln!("no project at {}", path.display());
        return;
    };
    let shared = Arc::new(EngineShared::new());
    shared
        .running
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let (a, mut e) = audio::offline(shared, SR);
    let mut g = Graph::default();
    crate::project::restore(&mut g, &project, &a);
    shared_tempo(&a, g.tempo);
    let heard = g.heard();
    eprintln!(
        "{}: {} nodes, {} heard",
        path.display(),
        g.nodes.len(),
        heard.len()
    );
    let mut buf = vec![0.0f32; 512 * 2];
    // Settle: plugins start, delay lines and reverbs fill.
    for _ in 0..(SR as usize * 4 / 512) {
        e.render(&mut buf, 2);
    }
    let spin = std::env::var("PERF_SPIN").is_ok();
    let period = 512.0 / SR as f64;
    let calls = SR as usize * 4 / 512;
    let mut last = Vec::new();
    for round in 0..3 {
        for keep_all in [true, false] {
            profile::KEEP_ALL.store(keep_all, std::sync::atomic::Ordering::Relaxed);
            // Past the time unheard nodes run on before resting.
            for _ in 0..(SR as usize * 3 / 512) {
                e.render(&mut buf, 2);
            }
            let offline = load(&mut e, 2.0);
            // Callbacks as a device would make them, in real time.
            let mut times = Vec::with_capacity(calls);
            profile::enable();
            for _ in 0..calls {
                let t = Instant::now();
                e.render(&mut buf, 2);
                let took = t.elapsed().as_secs_f64();
                times.push(took);
                if period > took {
                    if spin {
                        while t.elapsed().as_secs_f64() < period {
                            std::hint::spin_loop();
                        }
                    } else {
                        std::thread::sleep(Duration::from_secs_f64(period - took));
                    }
                }
            }
            let per_node = profile::take();
            times.sort_by(f64::total_cmp);
            let mean = times.iter().sum::<f64>() / times.len() as f64;
            eprintln!(
                "round {round} {:<16} offline {:>5.1}%   real time: mean {:>5.1}% p99 {:>5.1}% worst {:>5.1}% of the buffer",
                if keep_all {
                    "every node"
                } else {
                    "unheard resting"
                },
                offline * 100.0,
                mean / period * 100.0,
                times[times.len() * 99 / 100] / period * 100.0,
                times[times.len() - 1] / period * 100.0
            );
            if round == 2 {
                last.push((keep_all, per_node));
            }
        }
    }
    profile::KEEP_ALL.store(false, std::sync::atomic::Ordering::Relaxed);
    let (_, all) = &last[0];
    let (_, rest) = &last[1];
    let mut rows: Vec<_> = all.iter().map(|(id, s)| (*id, *s)).collect();
    rows.sort_by(|x, y| y.1.total_cmp(&x.1));
    let total = calls as f64 * period;
    eprintln!("per node, % of real time (last round): every node / unheard resting");
    for (id, s) in rows {
        let Some(n) = g.node(id) else { continue };
        let kind = match &n.kind {
            NodeKind::Module(m) => m.params.kind.def().name.to_string(),
            NodeKind::Plugin(p) => format!("plugin {}", p.meta.name),
            NodeKind::Osc(_) => "Oscillator".into(),
            NodeKind::Mixer(_) => "Mixer".into(),
        };
        eprintln!(
            "  {:>3} {:<24} {:<28} {:>5.2}% / {:>5.2}%{}",
            id,
            n.title,
            kind,
            s / total * 100.0,
            rest.get(&id).copied().unwrap_or(0.0) / total * 100.0,
            if heard.contains(&id) {
                ""
            } else {
                "  (not heard)"
            }
        );
    }
}

fn shared_tempo(a: &AudioHandle, tempo: f32) {
    a.shared.tempo.set(tempo);
}

/// Renders a saved project offline (`PERF_PROJECT`, as `perf_project`) for
/// `PERF_SECONDS` (default 30) into `PERF_RENDER_OUT` as raw interleaved
/// stereo f32: to check that an optimization leaves what is heard as it was.
#[test]
#[ignore]
fn perf_project_render() {
    let path = std::env::var("PERF_PROJECT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default())
                .join("Documents/AudioBoard/Fjord.audioboard")
        });
    let Ok(out) = std::env::var("PERF_RENDER_OUT") else {
        eprintln!("set PERF_RENDER_OUT");
        return;
    };
    let seconds: usize = std::env::var("PERF_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(30);
    let project = crate::project::load_project(&path).unwrap();
    let shared = Arc::new(EngineShared::new());
    shared
        .running
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let (a, mut e) = audio::offline(shared, SR);
    let mut g = Graph::default();
    crate::project::restore(&mut g, &project, &a);
    shared_tempo(&a, g.tempo);
    let mut buf = vec![0.0f32; 512 * 2];
    let mut bytes = Vec::with_capacity(SR as usize * seconds * 8);
    for _ in 0..(SR as usize * seconds / 512) {
        e.render(&mut buf, 2);
        for s in &buf {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
    }
    std::fs::write(&out, &bytes).unwrap();
    eprintln!("wrote {} s to {out}", seconds);
}

/// Sibyl's cost per voice and per setting: sixteen held notes for a few
/// seconds, measured on the processor alone (best of five rounds).
#[test]
#[ignore]
fn perf_sibyl() {
    use crate::audio::engine::{Inputs, MAX_INPUTS, MidiBuf, ProcessCtx, Processor};
    use crate::audio::modules::ModuleParams;
    use crate::audio::modules::sibyl::{self as sb, *};
    // As the engine runs nodes: denormals flushed to zero.
    #[cfg(target_arch = "x86_64")]
    #[allow(deprecated)]
    unsafe {
        use std::arch::x86_64::{_mm_getcsr, _mm_setcsr};
        _mm_setcsr(_mm_getcsr() | 0x8040);
    }
    let only = std::env::var("PERF_ONLY").ok();
    let run = |name: &str, setup: &dyn Fn(&ModuleParams), notes: usize| {
        if only.as_ref().is_some_and(|o| !name.contains(o.as_str())) {
            return;
        }
        let rounds = if only.is_some() { 40 } else { 5 };
        #[cfg(target_arch = "x86_64")]
        #[allow(deprecated)]
        if only.is_some() {
            eprintln!("MXCSR {:#x}", unsafe { std::arch::x86_64::_mm_getcsr() });
        }
        let p = Arc::new(ModuleParams::new(ModuleKind::Sibyl));
        setup(&p);
        let mut proc = Sibyl::new(
            p.clone(),
            Arc::new(crate::audio::midi::MidiState::new()),
            SR as f32,
        );
        let ctx = ProcessCtx {
            sample_rate: SR as f32,
            smooth: 0.01,
            beat: 0.0,
            beats_per_sample: 2.0 / SR as f64,
            playing: false,
            restart: false,
        };
        let mut inputs = Box::new(Inputs {
            bufs: [[[0.0; 64]; 2]; MAX_INPUTS],
            connected: [false; MAX_INPUTS],
            midi: MidiBuf::default(),
            midi_connected: true,
        });
        let mut out = vec![[[0.0f32; 64]; 2]; 1];
        for i in 0..notes {
            inputs.midi.push(0, [0x90, 36 + (i as u8 * 5) % 48, 100]);
        }
        proc.process(&ctx, &inputs, &mut out, 64);
        inputs.midi.clear();
        let blocks = (SR as usize * 4) / 64;
        for _ in 0..200 {
            proc.process(&ctx, &inputs, &mut out, 64);
        }
        let best = (0..rounds)
            .map(|_| {
                let start = Instant::now();
                for _ in 0..blocks {
                    proc.process(&ctx, &inputs, &mut out, 64);
                }
                start.elapsed().as_secs_f64() / 4.0
            })
            .fold(f64::INFINITY, f64::min);
        report(name, best);
    };
    let sustain = |p: &ModuleParams| {
        p.set(A_SUSTAIN, 1.0);
        p.set(A_RELEASE, 1.0);
    };
    run("Sibyl idle", &|p| sustain(p), 0);
    run("Sibyl 1 voice", &|p| sustain(p), 1);
    run("Sibyl 8 voices", &|p| sustain(p), 8);
    run("Sibyl 16 voices", &|p| sustain(p), 16);
    run(
        "Sibyl 16 v, sync + FM",
        &|p| {
            sustain(p);
            p.set(A_SYNC, 1.0);
            p.set(A_PULSE, 1.0);
            p.set(B_TRI, 1.0);
            p.set(B_PULSE, 1.0);
            p.set(PM_OSCB, 0.5);
            p.set(PM_FREQ_A, 1.0);
            p.set(PM_FILTER, 1.0);
            p.set(MIX_NOISE, 0.3);
        },
        16,
    );
    run(
        "Sibyl 16 v, distortion",
        &|p| {
            sustain(p);
            p.set(DIST_ON, 1.0);
        },
        16,
    );
    run(
        "Sibyl 16 v, matrix ×4",
        &|p| {
            sustain(p);
            for k in 0..4 {
                p.set(sp(k, slot::SOURCE), (5 + k) as f32);
                p.set(sp(k, slot::DEST), (18 + k * 3) as f32);
                p.set(sp(k, slot::DEPTH), 0.2);
                p.set(sp(k, slot::SLEW), 2.0);
            }
        },
        16,
    );
    run(
        "Sibyl 16 v, all effects",
        &|p| {
            sustain(p);
            for k in [TAPE_ON, ECHO_ON, RESEQ_ON, PLATE_ON, COND_ON] {
                p.set(k, 1.0);
            }
        },
        16,
    );
    run(
        "Sibyl 16 v, HQ",
        &|p| {
            sustain(p);
            p.set(HQ, 1.0);
        },
        16,
    );
    run(
        "Sibyl factory 'Warm Analog Pad' ×16",
        &|p| sb::load_program(p, 8),
        16,
    );
}

/// Stems with many long tracks: loading (decode, waveform, tempo), the audio
/// thread (8 stereo tracks, resampled or not, cycling a short region so it
/// crossfades all the time), how soon PLAY is heard, and the panel's frames.
/// `STEMS_FILE` adds the time to read a file of yours.
#[test]
#[ignore]
fn perf_stems() {
    use crate::audio::modules::stems::{self as st, Clip, Lane, data};

    let minutes = std::env::var("STEMS_MINUTES")
        .ok()
        .and_then(|m| m.parse().ok())
        .unwrap_or(5.0f64);
    let make = |rate: f32, seed: u32| -> Clip {
        let n = (minutes * 60.0 * rate as f64) as usize;
        let mut s = seed;
        let mut l = Vec::with_capacity(n);
        let mut r = Vec::with_capacity(n);
        for i in 0..n {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let x = ((s >> 9) as f32 / (1u32 << 23) as f32 - 0.5) * 0.3;
            let beat = ((i as f32 / rate) % 0.5 < 0.02) as u32 as f32 * 0.4;
            l.push(x + beat);
            r.push(-x + beat);
        }
        Clip::new(rate, l, r)
    };

    // Loading: waveform and tempo, on one track.
    let clip = make(44_100.0, 1);
    let (l, r) = (clip.left.clone(), clip.right.clone());
    let t = Instant::now();
    let clip = Clip::new(44_100.0, l.clone(), r.clone());
    let all = t.elapsed();
    let t = Instant::now();
    let beat = st::tempo::detect(44_100.0, &l, &r);
    eprintln!(
        "load: {minutes} min stereo 44.1 kHz, waveform + tempo: {all:?} (of which tempo {:?}: {:?})",
        t.elapsed(),
        beat.map(|b| b.bpm)
    );
    let mb = clip.frames() as f64 * 2.0 * 4.0 / 1e6;
    eprintln!("memory: {mb:.0} MB a track, {:.0} MB for 8", mb * 8.0);
    if let Ok(path) = std::env::var("STEMS_FILE") {
        let t = Instant::now();
        let lane = Lane::open(&path);
        let c = lane.clip.as_ref();
        eprintln!(
            "load {}: {:?} · {:?} s · {:?} BPM · {:?}",
            lane.name,
            t.elapsed(),
            c.map(|c| c.seconds() as f32),
            c.and_then(|c| c.beat).map(|b| (b.bpm, b.confidence)),
            lane.error
        );
    }

    for (rate, cycle) in [(48_000.0, false), (44_100.0, false), (44_100.0, true)] {
        let clips: Vec<Arc<Clip>> = (0..8u32)
            .map(|k| {
                Arc::new(if k == 0 && rate == 44_100.0 {
                    make(rate, 1)
                } else {
                    make(rate, k + 1)
                })
            })
            .collect();
        for tracks in [1usize, 4, 8] {
            let (mut g, a, mut e) = setup();
            let m = g.add_module(ModuleKind::Stems, pos2(0.0, 0.0), &a);
            let mix = g.add_mixer(pos2(0.0, 0.0), &a);
            g.connect(port(m, 0), port(mix, 0), &a);
            let Some(NodeKind::Module(node)) = g.node(m).map(|n| &n.kind) else {
                unreachable!()
            };
            let p = node.params.clone();
            let lanes: Vec<Lane> = clips[..tracks]
                .iter()
                .map(|c| Lane {
                    clip: Some(c.clone()),
                    loading: false,
                    ..Lane::pending("t")
                })
                .collect();
            p.lanes.set(Some(Arc::new(lanes)));
            if cycle {
                // Half a beat at 120: a crossfade every 0.25 s.
                p.data[data::START].set(30.0);
                p.data[data::END].set(30.25);
                p.data[data::LOOP].set(1.0);
            }
            st::request(&p, st::ask::SEEK, 30.0);
            st::request(&p, st::ask::PLAY, 0.0);
            let share = load(&mut e, 4.0);
            report(
                &format!(
                    "Stems {tracks} tracks @ {:.1} kHz{}",
                    rate / 1000.0,
                    if cycle { ", cycling 0.25 s" } else { "" }
                ),
                share,
            );
        }
    }

    // How soon PLAY is heard: frames rendered from the request until sound.
    {
        let (mut g, a, mut e) = setup();
        let m = g.add_module(ModuleKind::Stems, pos2(0.0, 0.0), &a);
        let mix = g.add_mixer(pos2(0.0, 0.0), &a);
        g.connect(port(m, 0), port(mix, 0), &a);
        let Some(NodeKind::Module(node)) = g.node(m).map(|n| &n.kind) else {
            unreachable!()
        };
        let p = node.params.clone();
        let c = Arc::new(make(48_000.0, 3));
        p.lanes.set(Some(Arc::new(vec![Lane {
            clip: Some(c),
            loading: false,
            ..Lane::pending("t")
        }])));
        p.data[data::SYNC].set(0.0);
        let mut buf = vec![0.0f32; 64 * 2];
        for _ in 0..20 {
            e.render(&mut buf, 2);
        }
        st::request(&p, st::ask::SEEK, 30.0);
        st::request(&p, st::ask::PLAY, 0.0);
        let mut frames = 0;
        let mut heard = None;
        let mut full = None;
        while frames < SR as usize {
            e.render(&mut buf, 2);
            for (k, s) in buf.chunks(2).enumerate() {
                let v = s[0].abs().max(s[1].abs());
                if heard.is_none() && v > 1e-4 {
                    heard = Some(frames + k);
                }
            }
            frames += 64;
            if heard.is_some()
                && full.is_none()
                && p.viz[st::viz::STATE].get() as usize == st::state::PLAYING
            {
                full = Some(frames);
            }
            if heard.is_some() && frames > 4096 {
                break;
            }
        }
        eprintln!(
            "PLAY heard after {:?} frames rendered (64-frame buffers; the fade-in takes 4 ms)",
            heard
        );
    }

    // The panel: 8 long tracks, the whole timeline, then zoomed in.
    for zoom in [0.0f32, 20.0] {
        let (mut g, a, _e) = setup();
        let m = g.add_module(ModuleKind::Stems, pos2(0.0, 0.0), &a);
        let Some(NodeKind::Module(node)) = g.node(m).map(|n| &n.kind) else {
            unreachable!()
        };
        let p = node.params.clone();
        let clips: Vec<Lane> = (0..8u32)
            .map(|k| Lane {
                clip: Some(Arc::new(make(44_100.0, k + 1))),
                loading: false,
                ..Lane::pending(&format!("track {k}"))
            })
            .collect();
        p.lanes.set(Some(Arc::new(clips)));
        p.data[data::ZOOM].set(zoom);
        p.data[data::SCROLL].set(60.0);
        let (run, tess, vertices) = ui_frames(&mut g, &a, false);
        eprintln!(
            "UI Stems, 8 × {minutes} min, {}: build {run:>9.2?}  tessellate {tess:>9.2?}  {vertices:>6} vertices",
            if zoom == 0.0 {
                "whole timeline"
            } else {
                "20 s shown"
            }
        );
    }
}

// Renders AudioBoard's node panels and whole patches offscreen, as the PNGs
// in website/assets/shots. Not part of the build: see website/README.md.
//
// It drives the real canvas (crate::ui::canvas::Editor) over an offline
// engine that plays, tessellates egui's last frame, rasterizes the triangles
// on the CPU into a BMP and converts it with macOS's `sips`.
mod site_snap {
    use super::*;
    use std::collections::HashMap;

    use egui::epaint::{ClippedPrimitive, Primitive};
    use egui::{Color32, Pos2, Rect, TextureId, TexturesDelta, Vec2, vec2};

    use crate::audio::modules as md;
    use crate::audio::engine::NodeId;
    use crate::graph::MIDI_PORT;
    use crate::ui::canvas::Editor;
    use crate::ui::theme;

    const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/website/assets/shots");

    struct Tex {
        w: usize,
        h: usize,
        px: Vec<[f32; 4]>,
    }

    fn rgba(c: Color32) -> [f32; 4] {
        [c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0, c.a() as f32 / 255.0]
    }

    fn apply(texs: &mut HashMap<TextureId, Tex>, delta: &TexturesDelta) {
        for (id, list) in &delta.set {
            for d in list {
                let egui::ImageData::Color(img) = &d.image;
                match d.pos {
                    None => {
                        texs.insert(*id, Tex { w: img.size[0], h: img.size[1], px: img.pixels.iter().map(|c| rgba(*c)).collect() });
                    }
                    Some([x0, y0]) => {
                        let t = texs.get_mut(id).expect("texture to patch");
                        for y in 0..img.size[1] {
                            for x in 0..img.size[0] {
                                t.px[(y0 + y) * t.w + x0 + x] = rgba(img.pixels[y * img.size[0] + x]);
                            }
                        }
                    }
                }
            }
        }
    }

    fn sample(t: &Tex, u: f32, v: f32) -> [f32; 4] {
        let x = u * t.w as f32 - 0.5;
        let y = v * t.h as f32 - 0.5;
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let at = |xi: f32, yi: f32| {
            let xi = (xi as isize).clamp(0, t.w as isize - 1) as usize;
            let yi = (yi as isize).clamp(0, t.h as isize - 1) as usize;
            t.px[yi * t.w + xi]
        };
        let (a, b, c, d) = (at(x0, y0), at(x0 + 1.0, y0), at(x0, y0 + 1.0), at(x0 + 1.0, y0 + 1.0));
        let mut out = [0.0; 4];
        for i in 0..4 {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bot = c[i] + (d[i] - c[i]) * fx;
            out[i] = top + (bot - top) * fy;
        }
        out
    }

    /// Rasterizes egui's triangles (premultiplied, blended in gamma space).
    fn raster(prims: &[ClippedPrimitive], texs: &HashMap<TextureId, Tex>, w: usize, h: usize, ppp: f32) -> Vec<[f32; 3]> {
        raster_rows(prims, texs, w, (0, h), ppp)
    }

    /// The same, for the rows `rows.0..rows.1` only (a band, so that bands
    /// can be drawn in parallel).
    fn raster_rows(prims: &[ClippedPrimitive], texs: &HashMap<TextureId, Tex>, w: usize, rows: (usize, usize), ppp: f32) -> Vec<[f32; 3]> {
        let (top, bottom) = rows;
        let h = bottom - top;
        let bg = rgba(theme::BG);
        let mut img = vec![[bg[0], bg[1], bg[2]]; w * h];
        for cp in prims {
            let Primitive::Mesh(mesh) = &cp.primitive else { continue };
            let tex = texs.get(&mesh.texture_id);
            let cx0 = (cp.clip_rect.min.x * ppp).max(0.0).floor() as i64;
            let cy0 = (cp.clip_rect.min.y * ppp).max(top as f32).floor() as i64;
            let cx1 = (cp.clip_rect.max.x * ppp).min(w as f32).ceil() as i64;
            let cy1 = (cp.clip_rect.max.y * ppp).min(bottom as f32).ceil() as i64;
            for tri in mesh.indices.chunks_exact(3) {
                let mut vs = [tri[0], tri[1], tri[2]].map(|i| &mesh.vertices[i as usize]);
                let mut p = vs.map(|v| (v.pos.x * ppp, v.pos.y * ppp));
                let mut area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[1].1 - p[0].1) * (p[2].0 - p[0].0);
                if area.abs() < 1e-9 {
                    continue;
                }
                if area < 0.0 {
                    vs.swap(1, 2);
                    p.swap(1, 2);
                    area = -area;
                }
                let minx = p[0].0.min(p[1].0).min(p[2].0);
                let maxx = p[0].0.max(p[1].0).max(p[2].0);
                let miny = p[0].1.min(p[1].1).min(p[2].1);
                let maxy = p[0].1.max(p[1].1).max(p[2].1);
                let x0 = (minx.floor() as i64).max(cx0);
                let x1 = (maxx.ceil() as i64).min(cx1);
                let y0 = (miny.floor() as i64).max(cy0);
                let y1 = (maxy.ceil() as i64).min(cy1);
                if x0 >= x1 || y0 >= y1 {
                    continue;
                }
                let cols = vs.map(|v| rgba(v.color));
                let uvs = vs.map(|v| (v.uv.x, v.uv.y));
                // Edge k is opposite vertex k; a pixel centre exactly on an
                // edge belongs to one of the two triangles sharing it.
                let edges = [(p[1], p[2]), (p[2], p[0]), (p[0], p[1])];
                let owns = edges.map(|(a, b)| {
                    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                    dy > 0.0 || (dy == 0.0 && dx > 0.0)
                });
                for y in y0..y1 {
                    let py = y as f32 + 0.5;
                    for x in x0..x1 {
                        let px = x as f32 + 0.5;
                        let mut wts = [0.0f32; 3];
                        let mut inside = true;
                        for k in 0..3 {
                            let (a, b) = edges[k];
                            let e = (a.0 - px) * (b.1 - py) - (a.1 - py) * (b.0 - px);
                            if e < 0.0 || (e == 0.0 && !owns[k]) {
                                inside = false;
                                break;
                            }
                            wts[k] = e / area;
                        }
                        if !inside {
                            continue;
                        }
                        let mut src = [0.0f32; 4];
                        for i in 0..4 {
                            src[i] = cols[0][i] * wts[0] + cols[1][i] * wts[1] + cols[2][i] * wts[2];
                        }
                        if let Some(t) = tex {
                            let u = uvs[0].0 * wts[0] + uvs[1].0 * wts[1] + uvs[2].0 * wts[2];
                            let v = uvs[0].1 * wts[0] + uvs[1].1 * wts[1] + uvs[2].1 * wts[2];
                            let s = sample(t, u, v);
                            for i in 0..4 {
                                src[i] *= s[i];
                            }
                        }
                        if src[3] <= 0.0 && src[0] <= 0.0 && src[1] <= 0.0 && src[2] <= 0.0 {
                            continue;
                        }
                        let d = &mut img[(y as usize - top) * w + x as usize];
                        let k = 1.0 - src[3].clamp(0.0, 1.0);
                        for i in 0..3 {
                            d[i] = (src[i] + d[i] * k).clamp(0.0, 1.0);
                        }
                    }
                }
            }
        }
        img
    }

    fn save(name: &str, img: &[[f32; 3]], w: usize, crop: (usize, usize, usize, usize)) {
        // SNAP_DIR: somewhere else than the site's pictures.
        let dir = std::env::var("SNAP_DIR").unwrap_or_else(|_| DIR.to_owned());
        save_in(&dir, name, img, w, crop);
    }

    fn save_in(dir: &str, name: &str, img: &[[f32; 3]], w: usize, crop: (usize, usize, usize, usize)) {
        let (cx, cy, cw, ch) = crop;
        let row = (cw * 3 + 3) & !3;
        let mut bmp = Vec::with_capacity(54 + row * ch);
        let size = (54 + row * ch) as u32;
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&size.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&(cw as i32).to_le_bytes());
        bmp.extend_from_slice(&(ch as i32).to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&24u16.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&((row * ch) as u32).to_le_bytes());
        bmp.extend_from_slice(&2835u32.to_le_bytes());
        bmp.extend_from_slice(&2835u32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        for y in (0..ch).rev() {
            let start = bmp.len();
            for x in 0..cw {
                let c = img[(cy + y) * w + cx + x];
                let b = |v: f32| (v * 255.0 + 0.5) as u8;
                bmp.extend_from_slice(&[b(c[2]), b(c[1]), b(c[0])]);
            }
            while bmp.len() - start < row {
                bmp.push(0);
            }
        }
        std::fs::create_dir_all(dir).unwrap();
        let tmp = format!("{dir}/{name}.bmp");
        let png = format!("{dir}/{name}.png");
        std::fs::write(&tmp, bmp).unwrap();
        let ok = std::process::Command::new("sips")
            .args(["-s", "format", "png", &tmp, "--out", &png])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        assert!(ok, "sips failed for {name}");
        std::fs::remove_file(&tmp).ok();
        eprintln!("wrote {png} ({cw}×{ch})");
    }

    struct Scene {
        g: Graph,
        a: AudioHandle,
        e: Engine,
    }

    fn scene(tempo: f32) -> Scene {
        let shared = Arc::new(EngineShared::new());
        shared.tempo.set(tempo);
        shared.running.store(true, Ordering::Relaxed);
        let (a, e) = audio::offline(shared, 48_000);
        let mut g = Graph::default();
        g.tempo = tempo;
        Scene { g, a, e }
    }

    /// Runs the canvas over `frames` frames of 1/60 s while the engine
    /// plays, and returns the last frame's pixels.
    fn shoot(s: &mut Scene, size: Vec2, ppp: f32, frames: usize, mut each: impl FnMut(&mut Graph, usize)) -> (Vec<[f32; 3]>, usize, usize) {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        ctx.set_pixels_per_point(ppp);
        ctx.options_mut(|o| o.warn_on_id_clash = false);
        #[cfg(debug_assertions)]
        ctx.all_styles_mut(|st| st.debug.warn_if_rect_changes_id = false);
        let mut editor = Editor::new();
        let mut texs = HashMap::new();
        let mut prims = Vec::new();
        for f in 0..frames {
            each(&mut s.g, f);
            // The canvas frames the patch on its first pass, before the 2x
            // scale applies: frame it again once it has.
            if f == 3 {
                editor.reset();
            }
            render_buf(&mut s.e, 800);
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                time: Some(f as f64 / 60.0),
                ..Default::default()
            };
            crate::ui::stems::publish_scenes(&ctx, &s.g.song, None);
            let (g, a) = (&mut s.g, &s.a);
            let mut out = ctx.run_ui(input, |ui| editor.show(ui, g, a));
            apply(&mut texs, &out.textures_delta);
            out.textures_delta.clear();
            if f + 1 == frames {
                prims = ctx.tessellate(out.shapes, out.pixels_per_point);
            }
        }
        let w = (size.x * ppp).round() as usize;
        let h = (size.y * ppp).round() as usize;
        (raster(&prims, &texs, w, h, ppp), w, h)
    }

    /// The same as `shoot`, through the track view (README, "Track view").
    fn shoot_tracks(s: &mut Scene, size: Vec2, ppp: f32, frames: usize) -> (Vec<[f32; 3]>, usize, usize) {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        ctx.set_pixels_per_point(ppp);
        ctx.options_mut(|o| o.warn_on_id_clash = false);
        #[cfg(debug_assertions)]
        ctx.all_styles_mut(|st| st.debug.warn_if_rect_changes_id = false);
        let mut view = crate::ui::tracks::TrackView::new();
        let mut texs = HashMap::new();
        let mut prims = Vec::new();
        for f in 0..frames {
            render_buf(&mut s.e, 800);
            for node in &mut s.g.nodes {
                node.update_meters(1.0 / 60.0);
            }
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                time: Some(f as f64 / 60.0),
                ..Default::default()
            };
            let (g, a) = (&mut s.g, &s.a);
            let mut out = ctx.run_ui(input, |ui| view.show(ui, g, a, &[], &[]));
            apply(&mut texs, &out.textures_delta);
            out.textures_delta.clear();
            if f + 1 == frames {
                prims = ctx.tessellate(out.shapes, out.pixels_per_point);
            }
        }
        let w = (size.x * ppp).round() as usize;
        let h = (size.y * ppp).round() as usize;
        (raster(&prims, &texs, w, h, ppp), w, h)
    }

    /// The SONG dock as it is under the board, the song's player driving the
    /// offline engine (as the app does every frame) until beat `until`.
    fn shoot_song(s: &mut Scene, size: Vec2, ppp: f32, until: f64, selected: Option<usize>, tweak: impl FnOnce(&Graph)) -> (Vec<[f32; 3]>, usize, usize) {
        use crate::audio::engine::Command;
        use crate::song::{self, Player, Send, Transport};
        let mut player = Player::default();
        let transport = |a: &AudioHandle| Transport {
            beat: a.shared.song.beat(),
            running: a.shared.running.load(Ordering::Relaxed),
            applied: a.shared.song.applied.load(Ordering::Relaxed),
        };
        let mut step = |s: &mut Scene, player: &mut Player| {
            let up = player.update(&s.g, &s.g.song, transport(&s.a));
            for send in up.sends {
                match send {
                    Send::Cue(c) => s.a.send(Command::Cue(Some(c))),
                    Send::Cancel => s.a.send(Command::Cue(None)),
                }
            }
            if let Some(t) = up.tempo {
                s.g.tempo = t;
            }
            render_buf(&mut s.e, 800);
        };
        // From the top: stopped, then Start, as in the app.
        s.a.shared.running.store(false, Ordering::Relaxed);
        step(s, &mut player);
        s.a.shared.running.store(true, Ordering::Relaxed);
        while s.a.shared.song.beat() < until {
            step(s, &mut player);
        }
        tweak(&s.g);
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        ctx.set_pixels_per_point(ppp);
        ctx.options_mut(|o| o.warn_on_id_clash = false);
        let mut panel = crate::ui::song::SongPanel::default();
        panel.selected = selected;
        let mut texs = HashMap::new();
        let mut prims = Vec::new();
        let frames = 30;
        for f in 0..frames {
            step(s, &mut player);
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                time: Some(f as f64 / 60.0),
                ..Default::default()
            };
            let loaded = player.loaded;
            let edited = loaded.is_some_and(|(id, shift)| s.g.song.scene(id).is_some_and(|sc| song::edited(&s.g, &s.g.song, sc, shift)));
            let info = crate::ui::song::Info {
                running: s.a.shared.running.load(Ordering::Relaxed),
                beat: s.a.shared.song.beat(),
                // The step coming shows lit (it blinks in the app).
                now: 0.1,
                current: player.current,
                started: player.started,
                coming: player.coming(),
                coming_scene: player.coming_scene(),
                loaded: loaded.map(|l| l.0),
                edited,
                tempo: s.g.tempo,
            };
            let g = &mut s.g;
            let mut out = ctx.run_ui(input, |ui| {
                let full = ui.max_rect();
                ui.painter().rect_filled(full, 0.0, theme::PANEL);
                ui.painter().hline(full.x_range(), full.top() + 0.5, egui::Stroke::new(1.0, theme::PANEL_BORDER));
                let mut song = std::mem::take(&mut g.song);
                ui.scope_builder(egui::UiBuilder::new().max_rect(full.shrink(8.0)), |ui| {
                    panel.show(ui, &mut song, g, &info);
                });
                g.song = song;
            });
            apply(&mut texs, &out.textures_delta);
            out.textures_delta.clear();
            if f + 1 == frames {
                prims = ctx.tessellate(out.shapes, out.pixels_per_point);
            }
        }
        let w = (size.x * ppp).round() as usize;
        let h = (size.y * ppp).round() as usize;
        (raster(&prims, &texs, w, h, ppp), w, h)
    }

    fn bounds(g: &Graph) -> Rect {
        g.nodes.iter().map(|n| Rect::from_min_size(n.pos, n.size())).reduce(|a, b| a.union(b)).unwrap()
    }

    const PPP: f32 = 2.0;

    /// One node, cropped out of a canvas that may hold the nodes feeding it.
    fn node_shot(name: &str, frames: usize, s: &mut Scene, target: NodeId) {
        node_shot_with(name, frames, s, target, |_, _| {});
    }

    fn node_shot_with(name: &str, frames: usize, s: &mut Scene, target: NodeId, each: impl FnMut(&mut Graph, usize)) {
        let b = bounds(&s.g);
        let size = b.size() + vec2(200.0, 200.0);
        let node = s.g.node(target).unwrap();
        let r = Rect::from_min_size(node.pos, node.size());
        // The canvas frames everything at 100%: bounds' centre in the middle.
        let pan = size * 0.5 - b.center().to_vec2();
        let (ml, mr, mt, mb) = (44.0, 44.0, 26.0, 30.0);
        let crop = Rect::from_min_max(r.min + pan - vec2(ml, mt), r.max + pan + vec2(mr, mb));
        let (img, w, h) = shoot(s, size, PPP, frames, each);
        let cx = (crop.min.x * PPP).round().max(0.0) as usize;
        let cy = (crop.min.y * PPP).round().max(0.0) as usize;
        let cw = ((crop.width() * PPP).round() as usize).min(w - cx);
        let ch = ((crop.height() * PPP).round() as usize).min(h - cy);
        if std::env::var("SNAP_FULL").is_ok() {
            save(&format!("{name}-full"), &img, w, (0, 0, w, h));
        }
        save(name, &img, w, (cx, cy, cw, ch));
    }

    /// A small session on the Mixer (README, "Mixer"): a pad, drums and
    /// percussion in group 1, a bass, and a click on output pair 3–4; send A
    /// into a Reverb and send B into a Delay, both back on their returns, and
    /// send D a pre-fader headphone mix on 3–4.
    fn mixer_session() -> (Scene, NodeId) {
        use crate::audio::params::{FADER_UNITY, route};
        use crate::graph::RETURN_PORT;
        let mut s = scene(110.0);
        crate::ui::mixer::set_device_channels(8);
        let id = s.g.add_mixer(pos2(0.0, 0.0), &s.a);
        s.g.set_mixer_channels(id, 5, &s.a);
        let pad = feeder(&mut s, ModuleKind::Vesper, -420.0);
        let drums = feeder(&mut s, ModuleKind::Pops, -60.0);
        let perc = feeder(&mut s, ModuleKind::Fjord, 300.0);
        let bass = feeder(&mut s, ModuleKind::Drone, 700.0);
        let click = feeder(&mut s, ModuleKind::Metronome, 1000.0);
        let verb = add(&mut s, ModuleKind::Reverb, 900.0, -300.0);
        let echo = add(&mut s, ModuleKind::Delay, 900.0, 200.0);
        for (ch, src) in [pad, drums, perc, bass, click].into_iter().enumerate() {
            link(&mut s, src, 0, id, ch);
        }
        link(&mut s, id, 1, verb, 0);
        link(&mut s, verb, 0, id, RETURN_PORT);
        link(&mut s, id, 2, echo, 0);
        link(&mut s, echo, 0, id, RETURN_PORT + 1);
        let p = mixer_params(&s.g, id);
        let set = |a: &crate::audio::params::AtomicF32, v: f32| a.set(v);
        for (ch, fader, pan, a, b) in [
            (0, 0.66, -0.25, 0.7, 0.3),
            (1, FADER_UNITY, 0.0, 0.1, 0.0),
            (2, 0.6, 0.35, 0.45, 0.55),
            (3, 0.62, 0.0, 0.0, 0.0),
            (4, 0.58, 0.0, 0.0, 0.0),
        ] {
            set(&p.fader[ch], fader);
            set(&p.pan[ch], pan);
            set(&p.send(0)[ch], a);
            set(&p.send(1)[ch], b);
        }
        // A headphone mix: drums and bass before their faders, on 3–4.
        for ch in [1, 3, 4] {
            set(&p.send(3)[ch], FADER_UNITY);
            p.pre[3][ch].store(true, Ordering::Relaxed);
        }
        p.send_route[3].store(route::HW + 1, Ordering::Relaxed);
        p.route[1].store(route::GROUP, Ordering::Relaxed);
        p.route[2].store(route::GROUP, Ordering::Relaxed);
        p.route[4].store(route::HW + 1, Ordering::Relaxed);
        p.trim[3].set(3.0);
        set(&p.returns[0].fader, 0.7);
        set(&p.returns[1].fader, 0.6);
        set(&p.returns[1].pan, 0.2);
        set(&p.groups[0].fader, 0.72);
        if let Some(NodeKind::Mixer(m)) = s.g.node_mut(id).map(|n| &mut n.kind) {
            m.names = ["Pad", "Drums", "Perc", "Bass", "Click"].map(String::from).to_vec();
        }
        s.g.resync(&s.a);
        arrange(&mut s);
        (s, id)
    }

    /// A Mixer's MixConsole window, as `AudioBoardApp::mix_consoles` draws it.
    fn shoot_mixconsole(s: &mut Scene, id: NodeId, size: Vec2, ppp: f32, frames: usize) -> (Vec<[f32; 3]>, usize, usize) {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        ctx.set_pixels_per_point(ppp);
        ctx.options_mut(|o| o.warn_on_id_clash = false);
        #[cfg(debug_assertions)]
        ctx.all_styles_mut(|st| st.debug.warn_if_rect_changes_id = false);
        let mut texs = HashMap::new();
        let mut prims = Vec::new();
        for f in 0..frames {
            render_buf(&mut s.e, 800);
            for node in &mut s.g.nodes {
                node.update_meters(1.0 / 60.0);
            }
            let node = s.g.node(id).unwrap();
            let sources: Vec<Option<(Color32, String)>> = (0..node.inputs().len())
                .map(|port| {
                    let c = s.g.cables.iter().find(|c| c.to.node == id && c.to.port == port)?;
                    let src = s.g.node(c.from.node)?;
                    Some((src.accent, src.title.clone()))
                })
                .collect();
            let (title, accent) = (node.title.clone(), node.accent);
            let learn = crate::ui::learn::View::of(&s.g);
            let Some(NodeKind::Mixer(m)) = s.g.node_mut(id).map(|n| &mut n.kind) else {
                unreachable!()
            };
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                time: Some(f as f64 / 60.0),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(theme::BG).inner_margin(egui::Margin::same(10)))
                    .show(ui, |ui| {
                        crate::ui::mixer::console(
                            ui,
                            crate::ui::mixer::ConsoleView { id, title: &title, accent, mixer: m, sources: sources.clone(), docked: false },
                            &learn,
                        );
                    });
            });
            apply(&mut texs, &out.textures_delta);
            out.textures_delta.clear();
            if f + 1 == frames {
                prims = ctx.tessellate(out.shapes, out.pixels_per_point);
            }
        }
        let w = (size.x * ppp).round() as usize;
        let h = (size.y * ppp).round() as usize;
        (raster(&prims, &texs, w, h, ppp), w, h)
    }

    fn full_shot(name: &str, frames: usize, s: &mut Scene, size: Vec2, ppp: f32) {
        let (img, w, h) = shoot(s, size, ppp, frames, |_, _| {});
        save(name, &img, w, (0, 0, w, h));
    }

    fn add(s: &mut Scene, kind: ModuleKind, x: f32, y: f32) -> NodeId {
        s.g.add_module(kind, pos2(x, y), &s.a)
    }

    fn link(s: &mut Scene, a: NodeId, ap: usize, b: NodeId, bp: usize) {
        s.g.connect(port(a, ap), port(b, bp), &s.a);
    }

    /// A feeder to the left of the node at the origin.
    fn feeder(s: &mut Scene, kind: ModuleKind, y: f32) -> NodeId {
        let w = md::ModuleParams::new(kind);
        let size = crate::ui::modules::size_of(&w);
        add(s, kind, -260.0 - size.x, y)
    }

    fn arrange(s: &mut Scene) {
        for (id, p) in crate::ui::layout::plan(&s.g, None) {
            if let Some(n) = s.g.node_mut(id) {
                n.pos = p;
            }
        }
    }

    /// A two-bar glitch loop made here (sub kicks, clicks, hiss, pings),
    /// loaded into a Splitter and cut at its transients, a few slices
    /// dressed: a ratchet, a frozen cloud, a crushed hit.
    fn splitter_sample(p: &md::ModuleParams) {
        use md::splitter::{self as sp, slice, slicing};
        let sr = 48_000.0f32;
        let n = (sr * 2.0) as usize;
        let mut l = vec![0.0f32; n];
        let mut r = vec![0.0f32; n];
        let step = (sr * 0.125) as usize;
        let mut seed = 0x1234_5678u32;
        let mut noise = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0
        };
        let pattern = "K.c.H.p.K.cHc.pHK..cH.p.KcH.c.pH";
        for (i, ch) in pattern.chars().enumerate() {
            let at = i * step / 2;
            let len = match ch {
                'K' => (sr * 0.22) as usize,
                'c' => (sr * 0.01) as usize,
                'H' => (sr * 0.04) as usize,
                'p' => (sr * 0.12) as usize,
                _ => 0,
            };
            for k in 0..len.min(n - at) {
                let t = k as f32 / sr;
                let y = match ch {
                    'K' => (std::f32::consts::TAU * (48.0 * t + 1.6 * (1.0 - (-t / 0.02).exp()))).sin() * (-t / 0.09).exp() * 0.9,
                    'c' => if k == 0 { 0.9 } else { (std::f32::consts::TAU * 3200.0 * t).sin() * (-t / 0.0015).exp() * 0.5 },
                    'H' => noise() * (-t / 0.012).exp() * 0.35,
                    _ => (std::f32::consts::TAU * 1760.0 * t).sin() * (-t / 0.03).exp() * 0.4,
                };
                let pan = if ch == 'H' { 0.3 } else if ch == 'p' { -0.3 } else { 0.0 };
                l[at + k] += y * (1.0 - pan);
                r[at + k] += y * (1.0 + pan);
            }
        }
        let sample = std::sync::Arc::new(crate::audio::sample::Sample::new("glitch-loop.wav", sr, l, r));
        p.sample.set(Some(sample.clone()));
        let regions = slicing::transients(&sample, 0.5, 16);
        slicing::apply(p, &regions, 0);
        sp::set(p, 1, slice::REPEAT, 4.0);
        sp::set(p, 1, slice::RAMP, 7.0);
        sp::set(p, 1, slice::FALL, 25.0);
        sp::set(p, 2, slice::BITS, 4.0);
        sp::set(p, 2, slice::DOWN, 6.0);
        sp::set(p, 3, slice::GRAIN, 1.0);
        sp::set(p, 3, slice::FREEZE, 1.0);
        sp::set(p, 3, slice::POS, 0.3);
        sp::set(p, 3, slice::SPRAY, 0.4);
        sp::set(p, 3, slice::JITTER, 12.0);
        sp::set(p, 3, slice::PLAY, 2.0);
        sp::set(p, 3, slice::REPEAT, 3.0);
        sp::set(p, 3, slice::REP_RATE, 2.0);
        sp::set(p, 3, slice::RAMP, 12.0);
        sp::set(p, 3, slice::FALL, 30.0);
        sp::set(p, 3, slice::BITS, 8.0);
        sp::set(p, 3, slice::DOWN, 3.0);
        sp::set(p, 3, slice::RELEASE, 120.0);
        sp::set(p, 5, slice::REVERSE, 1.0);
        p.data[sp::data::SELECTED].set(3.0);
    }

    const FRAMES: usize = 300;

    fn only() -> Option<String> {
        std::env::var("SNAP").ok()
    }

    fn want(name: &str) -> bool {
        only().is_none_or(|o| o.split(',').any(|w| name.starts_with(w)))
    }

    #[test]
    #[ignore]
    fn site_snapshots() {
        // --- The track view ----------------------------------------------
        if want("tracks") {
            use crate::tracks::{TrackKey, View};
            let mut s = scene(112.0);
            let console = s.g.add_console(pos2(1600.0, 0.0), &s.a);
            // An instrument played by a sequencer through an arpeggiator.
            let seq = add(&mut s, ModuleKind::Sequencer, 0.0, 0.0);
            let arp = add(&mut s, ModuleKind::Arpeggiator, 300.0, 0.0);
            let synth = add(&mut s, ModuleKind::Sibyl, 600.0, 0.0);
            let delay = add(&mut s, ModuleKind::Delay, 1300.0, 0.0);
            link(&mut s, seq, MIDI_PORT, arp, MIDI_PORT);
            link(&mut s, arp, MIDI_PORT, synth, MIDI_PORT);
            link(&mut s, synth, 0, delay, 0);
            link(&mut s, delay, 0, console, 0);
            // A drone through a wandering filter, split into a reverb and grains.
            let random = add(&mut s, ModuleKind::Random, 0.0, 800.0);
            let drone = add(&mut s, ModuleKind::Drone, 0.0, 1000.0);
            let filter = add(&mut s, ModuleKind::Filter, 300.0, 900.0);
            let reverb = add(&mut s, ModuleKind::Reverb, 600.0, 900.0);
            let grains = add(&mut s, ModuleKind::Granular, 600.0, 1200.0);
            link(&mut s, random, 0, filter, 1);
            link(&mut s, drone, 0, filter, 0);
            link(&mut s, filter, 0, reverb, 0);
            link(&mut s, filter, 0, grains, 0);
            link(&mut s, reverb, 0, console, 1);
            link(&mut s, grains, 0, console, 2);
            // Drums into tape, its panel open.
            let drums = add(&mut s, ModuleKind::Fjord, 0.0, 1600.0);
            let tape = add(&mut s, ModuleKind::Tape, 900.0, 1600.0);
            link(&mut s, drums, 0, tape, 0);
            link(&mut s, tape, 0, console, 3);
            if let crate::graph::NodeKind::Mixer(m) = &s.g.node(console).unwrap().kind {
                m.params.fader[2].set(0.6);
                m.params.mute[3].store(false, Ordering::Relaxed);
                m.params.solo[0].store(false, Ordering::Relaxed);
            }
            s.g.tracks.view = View::Tracks;
            s.g.tracks.set_open(tape, true);
            s.g.tracks.set_folded(TrackKey::Channel(crate::graph::PortRef { node: console, port: 2 }), false);
            let (img, w, h) = shoot_tracks(&mut s, vec2(1500.0, 900.0), PPP, FRAMES);
            save("tracks", &img, w, (0, 0, w, h));
        }

        // --- The song dock ------------------------------------------------
        if want("song") {
            use crate::song::{self, Song, Step, Then};
            let mut s = scene(84.0);
            let drone = add(&mut s, ModuleKind::Drone, 0.0, 0.0);
            let filter = add(&mut s, ModuleKind::Filter, 300.0, 0.0);
            let seq = add(&mut s, ModuleKind::Sequencer, 0.0, 300.0);
            let orrery = add(&mut s, ModuleKind::Orrery, 0.0, 600.0);
            let mixer = s.g.add_mixer(pos2(700.0, 0.0), &s.a);
            link(&mut s, drone, 0, filter, 0);
            link(&mut s, filter, 0, mixer, 0);
            let mut song = Song::default();
            song.home = 2; // D
            // Each scene a board of its own: the drone's chord and filter,
            // the sequencer and the rings in or out, the fader.
            let boards: [(&str, usize, f32, bool, bool, f32); 5] = [
                ("Intro", 0, 500.0, false, false, 0.55),
                ("Drift", 1, 900.0, false, false, 0.7),
                ("Pulse", 1, 1800.0, true, true, 0.8),
                ("Swell", 4, 3200.0, true, false, 0.85),
                ("Out", 0, 400.0, false, false, 0.5),
            ];
            for (name, mode, cutoff, seq_on, rings, fader) in boards {
                module_params(&s.g, drone).set_mode(mode);
                module_params(&s.g, filter).set(md::filter::CUTOFF, cutoff);
                module_params(&s.g, seq).set_toggle(seq_on);
                module_params(&s.g, orrery).set_toggle(rings);
                mixer_params(&s.g, mixer).fader[0].set(fader);
                let id = song.add_scene(song::capture(&s.g, &song, 0));
                song.scene_mut(id).unwrap().name = name.to_owned();
            }
            // (scene, bars, key, morph, tempo, then)
            let steps: [(usize, u32, Option<u8>, u32, Option<f32>, Then); 7] = [
                (0, 8, None, 0, None, Then::Next),
                (1, 8, None, 4, None, Then::Next),
                (2, 16, Some(7), 0, Some(92.0), Then::Next),
                (3, 8, Some(9), 2, None, Then::Loop),
                (1, 8, None, 4, None, Then::Next),
                (2, 4, Some(5), 1, None, Then::Next),
                (4, 8, None, 8, Some(84.0), Then::Stop),
            ];
            for (scene, bars, key, morph, tempo, then) in steps {
                let mut st = Step::new(song.scenes[scene].id);
                st.bars = bars;
                st.key = key;
                st.morph = morph;
                st.tempo = tempo;
                st.then = then;
                song.steps.push(st);
            }
            song.on = true;
            song.channel = 16;
            s.g.song = song;
            // Into the third step (Pulse, in G, at 92 BPM), its filter just
            // ridden by hand: SAVE lights up.
            let height = crate::ui::song::HEIGHT + 16.0;
            let (img, w, h) = shoot_song(&mut s, vec2(1400.0, height), PPP, 64.0 + 22.0, Some(2), |g| {
                module_params(g, filter).set(md::filter::CUTOFF, 2400.0);
            });
            save("song", &img, w, (0, 0, w, h));
        }

        // --- Sources -----------------------------------------------------
        if want("osc") {
            let mut s = scene(110.0);
            let id = s.g.add_osc(pos2(0.0, 0.0), &s.a);
            let p = osc_params(&s.g, id);
            p.set_waveform(Waveform::Saw);
            p.set(osc::FREQ, 110.0);
            node_shot("osc", 60, &mut s, id);
        }
        for (name, kind) in [
            ("drone", ModuleKind::Drone),
            ("aether", ModuleKind::Aether),
            ("larsen", ModuleKind::Larsen),
            ("vesper", ModuleKind::Vesper),
            ("random", ModuleKind::Random),
            ("nullpunkt", ModuleKind::Nullpunkt),
            ("audio-in", ModuleKind::AudioIn),
            ("automa", ModuleKind::Automa),
            ("colloid", ModuleKind::Colloid),
            ("midicer", ModuleKind::Midicer),
            ("sequencer", ModuleKind::Sequencer),
            ("midi-cc", ModuleKind::MidiCc),
            ("midi-note", ModuleKind::MidiNote),
            ("midi-in", ModuleKind::MidiIn),
            ("midi-io", ModuleKind::MidiIo),
        ] {
            if !want(name) {
                continue;
            }
            let mut s = scene(110.0);
            let id = add(&mut s, kind, 0.0, 0.0);
            // MIDIcer in D Dorian, diced, to show KEY, SCALE and DICE % at work.
            if kind == ModuleKind::Midicer {
                md::midicer::set_scale(&module_params(&s.g, id), 2, 5);
                md::midicer::dice_weights(&module_params(&s.g, id), 3);
            }
            // MIDI I/O between two devices, a sequence going out.
            if kind == ModuleKind::MidiIo {
                use crate::audio::midi_ports as ports;
                ports::set_inputs(vec!["Keystep 37".into()]);
                ports::set_outputs(vec!["Digitone II".into()]);
                let p = module_params(&s.g, id);
                p.ports.set(ports::INPUT, "Keystep 37");
                p.ports.set(ports::OUTPUT, "Digitone II");
                p.data[md::midi_io::data::OUT_CHANNELS].set(0b1001 as f32);
                let seq = add(&mut s, ModuleKind::Sequencer, -400.0, 0.0);
                s.g.connect(port(seq, crate::graph::MIDI_PORT), port(id, crate::graph::MIDI_PORT), &s.a);
                s.a.midi.handle_from(ports::port_id("Keystep 37"), &[0x90, 64, 96]);
            }
            // Vesper renders its sounds on a thread of its own, in real time.
            let slow = kind == ModuleKind::Vesper;
            node_shot_with(name, FRAMES, &mut s, id, |_, f| {
                if slow && f == 10 {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                }
            });
        }
        // Stems: five made-up stems of eight bars at 110 BPM, a cycle on
        // bars 3 to 5, the bass muted, the drums selected.
        if want("stems") || want("stems-split") {
            use md::stems::{self as stm, data};
            let mut s = scene(110.0);
            let id = add(&mut s, ModuleKind::Stems, 0.0, 0.0);
            let dir = std::env::temp_dir().join("audioboard-stems-shot");
            std::fs::create_dir_all(&dir).unwrap();
            let sr = 44_100usize;
            let beat = 60.0 / 110.0;
            let len = (beat * 32.0 * sr as f64) as usize;
            let mut seed = 7u32;
            let mut noise = move || {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 9) as f32 / (1u32 << 23) as f32 * 2.0 - 1.0
            };
            let write = |name: &str, ch: &[Vec<f32>]| -> String {
                let path = dir.join(name);
                let n = ch[0].len();
                let mut b = Vec::new();
                let data_len = (n * ch.len() * 2) as u32;
                b.extend_from_slice(b"RIFF");
                b.extend_from_slice(&(36 + data_len).to_le_bytes());
                b.extend_from_slice(b"WAVEfmt ");
                b.extend_from_slice(&16u32.to_le_bytes());
                b.extend_from_slice(&1u16.to_le_bytes());
                b.extend_from_slice(&(ch.len() as u16).to_le_bytes());
                b.extend_from_slice(&(sr as u32).to_le_bytes());
                b.extend_from_slice(&((sr * ch.len() * 2) as u32).to_le_bytes());
                b.extend_from_slice(&((ch.len() * 2) as u16).to_le_bytes());
                b.extend_from_slice(&16u16.to_le_bytes());
                b.extend_from_slice(b"data");
                b.extend_from_slice(&data_len.to_le_bytes());
                for i in 0..n {
                    for c in ch {
                        let v = (c[i].clamp(-1.0, 1.0) * 32767.0) as i16;
                        b.extend_from_slice(&v.to_le_bytes());
                    }
                }
                std::fs::write(&path, b).unwrap();
                path.to_string_lossy().into_owned()
            };
            let t = |i: usize| i as f32 / sr as f32;
            let since = |i: usize, every: f64| (t(i) as f64 % every) as f32;
            let tau = std::f32::consts::TAU;
            // Drums: kick on the beat, hats on the eighths, a snare on 2 and 4.
            let (mut dl, mut dr) = (vec![0.0; len], vec![0.0; len]);
            for i in 0..len {
                let k = since(i, beat);
                let kick = (tau * 50.0 * k * (1.0 + 2.0 * (-k * 30.0).exp())).sin() * (-k * 9.0).exp() * 0.9;
                let h = since(i, beat / 2.0);
                let hat = noise() * (-h * 70.0).exp() * 0.25;
                let sn = ((t(i) as f64 + beat) % (2.0 * beat)) as f32;
                let snare = noise() * (-sn * 18.0).exp() * 0.5;
                dl[i] = kick + hat * 0.6 + snare;
                dr[i] = kick + hat + snare * 0.9;
            }
            let drums = write("Drums.wav", &[dl, dr]);
            // Bass: a root walking each bar.
            let roots = [55.0, 55.0, 65.4, 49.0, 55.0, 73.4, 65.4, 49.0];
            let bass: Vec<f32> = (0..len)
                .map(|i| {
                    let bar = ((t(i) as f64 / (beat * 4.0)) as usize).min(7);
                    let e = since(i, beat / 2.0);
                    let f = roots[bar];
                    ((tau * f * t(i)).sin() + 0.4 * (tau * 2.0 * f * t(i)).sin()) * (0.35 + 0.4 * (-e * 6.0).exp())
                })
                .collect();
            let bass = write("Bass DI.wav", &[bass]);
            // Keys: stabs on the off-beats, wide.
            let (mut kl, mut kr) = (vec![0.0; len], vec![0.0; len]);
            for i in 0..len {
                let off = ((t(i) as f64 + beat / 2.0) % beat) as f32;
                let env = (-off * 7.0).exp() * 0.35;
                let c = [220.0, 277.2, 329.6].iter().map(|f| (tau * f * t(i)).sin()).sum::<f32>() / 3.0;
                kl[i] = c * env;
                kr[i] = c * env * (0.6 + 0.4 * (tau * 0.5 * t(i)).sin());
            }
            let keys = write("Keys.wav", &[kl, kr]);
            // A vocal-ish line, four bars long, from bar 3.
            let vlen = (beat * 16.0 * sr as f64) as usize;
            let vox: Vec<f32> = (0..vlen)
                .map(|i| {
                    let phrase = since(i, beat * 2.0);
                    let env = (phrase * 3.0).min(1.0) * (1.0 - phrase / (beat as f32 * 2.0)).max(0.0);
                    let f = 330.0 + 30.0 * (tau * 5.0 * t(i)).sin();
                    ((tau * f * t(i)).sin() * 0.5 + (tau * 2.0 * f * t(i)).sin() * 0.25 + noise() * 0.03) * env
                })
                .collect();
            let vox = write("Lead Vox.wav", &[vox]);
            // A pad swelling over two bars at a time.
            let (mut pl, mut pr) = (vec![0.0; len], vec![0.0; len]);
            for i in 0..len {
                let sw = since(i, beat * 8.0) / (beat as f32 * 8.0);
                let env = (sw * std::f32::consts::PI).sin() * 0.3;
                pl[i] = ((tau * 110.0 * t(i)).sin() + (tau * 164.8 * t(i)).sin()) * env;
                pr[i] = ((tau * 110.5 * t(i)).sin() + (tau * 165.6 * t(i)).sin()) * env;
            }
            let pad = write("Pad.wav", &[pl, pr]);
            let p = module_params(&s.g, id);
            let (added, errors) = stm::add_files(&p, &[drums, bass, keys, vox, pad]);
            assert_eq!(added, 5, "{errors:?}");
            // The files are read in the background.
            while stm::loading(&p) {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            stm::set(&p, 3, data::OFFSET, (beat * 8.0) as f32);
            stm::set(&p, 1, data::MUTE, 1.0);
            p.data[data::START].set((beat * 8.0) as f32);
            p.data[data::END].set((beat * 16.0) as f32);
            p.data[data::LOOP].set(1.0);
            p.data[data::SELECTED].set(0.0);
            // A song of three scenes, each with its slice; Verse plays.
            let mut song = crate::song::Song::default();
            let names = ["Intro", "Verse", "Chorus"];
            let ids: Vec<u32> = names
                .iter()
                .map(|n| {
                    let id = song.add_scene(Default::default());
                    song.scene_mut(id).unwrap().name = n.to_string();
                    id
                })
                .collect();
            s.g.song = song;
            for (k, (a, b)) in [(0.0, 8.0), (8.0, 16.0), (16.0, 24.0)].into_iter().enumerate() {
                stm::add_slice(&p, stm::Slice { start: beat * a, end: beat * b, scene: ids[k] });
            }
            for (i, v) in stm::cue_sets(ids[1], 1) {
                p.data[i].set(v);
            }
            if want("stems") {
                node_shot("stems", 150, &mut s, id);
            }
            // SPLIT's window, then a separation under way (made up: the
            // progress shows on the track and in the window).
            if want("stems-split") {
                crate::ui::stems_split::OPEN_NEXT.store(true, std::sync::atomic::Ordering::Relaxed);
                node_shot("stems-split", 60, &mut s, id);
                let options = stm::split::Options::default();
                stm::split::show_job(&p, 0, &options, 4, 0.62);
                crate::ui::stems_split::OPEN_NEXT.store(true, std::sync::atomic::Ordering::Relaxed);
                node_shot("stems-splitting", 60, &mut s, id);
                // The window closed: the progress on the track.
                node_shot("stems-splitting-track", 60, &mut s, id);
            }
        }
        // Orrery: every ring brought in, two of them turned; then CYCLE, a
        // polyrhythm of eight ring lengths under one hand, kept on a button.
        for (name, cycle) in [("orrery", false), ("orrery-cycle", true)] {
            if !want(name) {
                continue;
            }
            use md::orrery::{self as or, ring};
            let mut s = scene(104.0);
            let id = add(&mut s, ModuleKind::Orrery, 0.0, 0.0);
            let p = module_params(&s.g, id);
            for r in 0..or::RINGS {
                or::set(&p, r, ring::ON, 1.0);
            }
            if cycle {
                p.set_mode(or::CYCLE_MODE);
                p.set(or::CYCLE, 8.0);
                for (r, (n, k)) in [(16, 7), (12, 5), (10, 4), (8, 3), (7, 3), (6, 2), (5, 2), (3, 1)].into_iter().enumerate() {
                    or::set_steps(&p, r, n);
                    or::set_pulses(&p, r, k);
                    or::set_rotation(&p, r, 0.0);
                }
                p.set(or::TWIST, 0.35);
                or::select(&p, 1);
                // Kept on button 7, under a name of its own.
                or::rename_slot(&p, 6, "Eight rings");
                or::store(&p, 6);
            } else {
                or::set_rotation(&p, 5, 1.5);
                or::set_step(&p, 0, 0, or::ACCENTED);
                or::select(&p, 2);
            }
            node_shot(name, FRAMES, &mut s, id);
        }
        if want("patch-midi") {
            let mut s = scene(96.0);
            let automa = add(&mut s, ModuleKind::Automa, 0.0, 0.0);
            let aether = add(&mut s, ModuleKind::Aether, 0.0, 0.0);
            let reverb = add(&mut s, ModuleKind::Reverb, 0.0, 0.0);
            let seq = add(&mut s, ModuleKind::Sequencer, 0.0, 0.0);
            let arp = add(&mut s, ModuleKind::Arpeggiator, 0.0, 0.0);
            let larsen = add(&mut s, ModuleKind::Larsen, 0.0, 0.0);
            let pp = add(&mut s, ModuleKind::PingPong, 0.0, 0.0);
            let midicer = add(&mut s, ModuleKind::Midicer, 0.0, 0.0);
            let looper = add(&mut s, ModuleKind::Looper, 0.0, 0.0);
            let nullp = add(&mut s, ModuleKind::Nullpunkt, 0.0, 0.0);
            let delay = add(&mut s, ModuleKind::Delay, 0.0, 0.0);
            let mixer = s.g.add_mixer(pos2(0.0, 0.0), &s.a);
            link(&mut s, automa, MIDI_PORT, aether, MIDI_PORT);
            link(&mut s, aether, 0, reverb, 0);
            link(&mut s, reverb, 0, mixer, 0);
            link(&mut s, seq, MIDI_PORT, arp, MIDI_PORT);
            link(&mut s, arp, MIDI_PORT, larsen, MIDI_PORT);
            link(&mut s, larsen, 0, pp, 0);
            link(&mut s, pp, 0, mixer, 1);
            link(&mut s, midicer, MIDI_PORT, looper, MIDI_PORT);
            link(&mut s, nullp, 0, delay, 0);
            link(&mut s, delay, 0, mixer, 2);
            arrange(&mut s);
            full_shot("patch-midi", FRAMES, &mut s, vec2(2400.0, 1350.0), PPP);
        }
        if want("pops") {
            let mut s = scene(118.0);
            let id = add(&mut s, ModuleKind::Pops, 0.0, 0.0);
            module_params(&s.g, id).data[md::pops::data::DETAIL].set(2.0);
            node_shot("pops", FRAMES, &mut s, id);
        }
        if want("pops-machine") {
            let mut s = scene(118.0);
            let id = add(&mut s, ModuleKind::Pops, 0.0, 0.0);
            node_shot("pops-machine", FRAMES, &mut s, id);
        }
        for (name, tab) in [("fjord", 0.0), ("fjord-seq", 1.0)] {
            if !want(name) {
                continue;
            }
            let mut s = scene(112.0);
            let id = add(&mut s, ModuleKind::Fjord, 0.0, 0.0);
            module_params(&s.g, id).data[md::fjord::data::TAB].set(tab);
            node_shot(name, FRAMES, &mut s, id);
        }

        // Sibyl: a pad program held on its keyboard (SYNTH, KEYS), the
        // effects underneath, and the tweaks.
        for (name, view, lower, prog) in [("sibyl", 0.0, 0.0, 40usize), ("sibyl-fx", 0.0, 1.0, 40), ("sibyl-tweaks", 1.0, 0.0, 16)] {
            if !want(name) {
                continue;
            }
            let mut s = scene(112.0);
            let id = add(&mut s, ModuleKind::Sibyl, 0.0, 0.0);
            let p = module_params(&s.g, id);
            md::sibyl::load_program(&p, prog);
            p.data[md::sibyl::data::VIEW].set(view);
            p.data[md::sibyl::data::LOWER].set(lower);
            node_shot_with(name, FRAMES, &mut s, id, |_, f| {
                p.viz[md::sibyl::viz::PANEL_KEY].set(if f > 20 { 61.0 } else { 0.0 });
            });
        }

        // Quartz: a factory voice held on its keyboard; Stormo's swarm.
        for (name, voice) in [("quartz", 2usize), ("quartz-bell", 6)] {
            if !want(name) {
                continue;
            }
            let mut s = scene(112.0);
            let id = add(&mut s, ModuleKind::Quartz, 0.0, 0.0);
            let p = module_params(&s.g, id);
            md::quartz::load_voice(&p, voice);
            node_shot_with(name, FRAMES, &mut s, id, |_, f| {
                p.viz[md::quartz::viz::PANEL_KEY].set(if f > 20 { 61.0 } else { 0.0 });
            });
        }

        for (name, preset, page) in [("stormo", 1usize, 13.0), ("stormo-idle", 2, 4.0)] {
            if !want(name) {
                continue;
            }
            let mut s = scene(112.0);
            let id = add(&mut s, ModuleKind::Stormo, 0.0, 0.0);
            let p = module_params(&s.g, id);
            md::stormo::load_preset(&p, preset);
            p.data[md::stormo::data::PAGE].set(page);
            let play = name == "stormo";
            node_shot_with(name, FRAMES, &mut s, id, |_, f| {
                let key = if play && f > 20 { 61.0 } else { 0.0 };
                p.viz[md::stormo::viz::PANEL_KEY].set(key);
            });
        }

        // Splitter: a loop of its own cut at its transients (SLICE, MIDI),
        // and the built-in kit on its Euclidean rings (SEQUENCE).
        for (name, tab, mode, loaded) in [
            ("splitter", 0.0, md::splitter::PATTERN, true),
            ("splitter-seq", 1.0, md::splitter::EUCLID, false),
            ("splitter-midi", 2.0, md::splitter::PATTERN, true),
        ] {
            if !want(name) {
                continue;
            }
            let mut s = scene(118.0);
            let id = add(&mut s, ModuleKind::Splitter, 0.0, 0.0);
            let p = module_params(&s.g, id);
            p.data[md::splitter::data::TAB].set(tab);
            p.data[md::splitter::data::MODE].set(mode as f32);
            if loaded {
                splitter_sample(&p);
            }
            node_shot(name, FRAMES, &mut s, id);
        }

        // --- Texture and effects, fed by a source --------------------------
        for (name, kind, src) in [
            ("granular", ModuleKind::Granular, ModuleKind::Drone),
            ("resonator", ModuleKind::Resonator, ModuleKind::Pops),
            ("magma", ModuleKind::Magma, ModuleKind::Drone),
            ("equalizer", ModuleKind::Equalizer, ModuleKind::Pops),
            ("delay", ModuleKind::Delay, ModuleKind::Pops),
            ("pingpong", ModuleKind::PingPong, ModuleKind::Pops),
            ("reverb", ModuleKind::Reverb, ModuleKind::Drone),
        ] {
            if !want(name) {
                continue;
            }
            let mut s = scene(110.0);
            let id = add(&mut s, kind, 0.0, 0.0);
            let f = feeder(&mut s, src, 0.0);
            link(&mut s, f, 0, id, 0);
            node_shot(name, FRAMES, &mut s, id);
        }
        if want("filter") {
            let mut s = scene(110.0);
            let id = add(&mut s, ModuleKind::Filter, 0.0, 0.0);
            let f = feeder(&mut s, ModuleKind::Drone, 60.0);
            let r = feeder(&mut s, ModuleKind::Random, -200.0);
            link(&mut s, f, 0, id, 0);
            link(&mut s, r, 0, id, 1);
            node_shot("filter", FRAMES, &mut s, id);
        }
        if want("prism") {
            // A few bands of every kind: a cut, shelves, a dynamic bell on
            // the mid, a spectral one, with the dynamic bell selected.
            use md::prism::{self as pq, band, bp, data, design::*};
            let mut s = scene(110.0);
            let id = add(&mut s, ModuleKind::Prism, 0.0, 0.0);
            let p = module_params(&s.g, id);
            for (b, (sh, freq, gain, q)) in [
                (LOW_CUT, 32.0, 0.0, 0.9),
                (LOW_SHELF, 120.0, 3.0, 0.7),
                (BELL, 420.0, -4.5, 1.4),
                (BELL, 2600.0, 3.5, 0.9),
                (NOTCH, 5200.0, 0.0, 6.0),
                (HIGH_SHELF, 11_000.0, 2.5, 0.7),
            ]
            .into_iter()
            .enumerate()
            {
                pq::create_band(&p, b, sh, freq, gain, q);
            }
            p.set(bp(2, band::RANGE), -6.0);
            p.data[data::PLACE + 3].set(pq::MID as f32);
            p.set(bp(3, band::RANGE), 4.0);
            p.data[data::SPECTRAL + 3].set(1.0);
            // A bit mask: the dynamic bell, the third band.
            p.data[data::SELECTED].set((1 << 2) as f32);
            let f = feeder(&mut s, ModuleKind::Pops, 0.0);
            link(&mut s, f, 0, id, 0);
            node_shot("prism", FRAMES, &mut s, id);
        }
        if want("tape") {
            let mut s = scene(110.0);
            let id = add(&mut s, ModuleKind::Tape, 0.0, 0.0);
            module_params(&s.g, id).data[md::tape::data::DETAIL].set(1.0);
            let f = feeder(&mut s, ModuleKind::Drone, 0.0);
            link(&mut s, f, 0, id, 0);
            node_shot("tape", FRAMES, &mut s, id);
        }
        if want("cinder") {
            // A drone through the overdrive, pushed past halfway.
            use md::cinder as cn;
            let mut s = scene(110.0);
            let id = add(&mut s, ModuleKind::Cinder, 0.0, 0.0);
            let p = module_params(&s.g, id);
            p.data[cn::data::STYLE].set(cn::FUZZ as f32);
            p.set(cn::BIAS, 0.4);
            p.data[cn::data::CAB].set(1.0);
            p.set(cn::DRIVE, 0.62);
            p.set(cn::TONE, 0.15);
            p.set(cn::TIGHT, 90.0);
            let f = feeder(&mut s, ModuleKind::Drone, 0.0);
            link(&mut s, f, 0, id, 0);
            node_shot("cinder", FRAMES, &mut s, id);
        }
        for (name, page) in [("frakture", 0.0), ("frakture-effects", 1.0), ("frakture-mutate", 2.0), ("frakture-motion", 3.0)] {
            if !want(name) {
                continue;
            }
            let mut s = scene(110.0);
            let id = add(&mut s, ModuleKind::Frakture, 0.0, 0.0);
            module_params(&s.g, id).data[md::frakture::data::PAGE].set(page);
            let f = feeder(&mut s, ModuleKind::Pops, 0.0);
            link(&mut s, f, 0, id, 0);
            node_shot(name, FRAMES, &mut s, id);
        }

        // --- MIDI fed by MIDI ---------------------------------------------
        for (name, kind) in [("arpeggiator", ModuleKind::Arpeggiator), ("looper", ModuleKind::Looper)] {
            if !want(name) {
                continue;
            }
            let mut s = scene(110.0);
            let id = add(&mut s, kind, 0.0, 0.0);
            let f = feeder(&mut s, ModuleKind::Sequencer, 0.0);
            link(&mut s, f, MIDI_PORT, id, MIDI_PORT);
            node_shot(name, FRAMES, &mut s, id);
        }

        // --- Output -------------------------------------------------------
        if want("mixer") {
            let (mut s, id) = mixer_session();
            node_shot("mixer", FRAMES, &mut s, id);
        }
        if want("mixconsole") {
            let (mut s, id) = mixer_session();
            let (img, w, h) = shoot_mixconsole(&mut s, id, vec2(1880.0, 790.0), PPP, 150);
            save("mixconsole", &img, w, (0, 0, w, h));
        }
        if want("metronome") {
            let mut s = scene(110.0);
            let id = add(&mut s, ModuleKind::Metronome, 0.0, 0.0);
            module_params(&s.g, id).set(md::metronome::SUBDIV, 2.0);
            node_shot("metronome", 100, &mut s, id);
        }
        if want("console") {
            let mut s = scene(110.0);
            let id = s.g.add_console(pos2(0.0, 0.0), &s.a);
            node_shot("console", 120, &mut s, id);
        }

        // --- Iris: every scene, listening to a drone and a rhythm --------
        for (k, title) in md::iris::SCENES.iter().enumerate() {
            let name = format!("iris-{}", title.to_lowercase());
            if !want(&name) {
                continue;
            }
            let mut s = scene(118.0);
            let id = add(&mut s, ModuleKind::Iris, 0.0, 0.0);
            let p = module_params(&s.g, id);
            p.set_mode(k);
            // A palette for each scene, to show them all (SNAP_IRIS_PALETTE
            // picks one for every scene): Board, Mono, Paper, Riso, Ember,
            // Ice, Acid, Lagoon.
            const LOOKS: [f32; 19] = [0.0, 0.0, 5.0, 3.0, 4.0, 6.0, 0.0, 2.0, 2.0, 3.0, 4.0, 1.0, 5.0, 0.0, 7.0, 0.0, 5.0, 6.0, 4.0];
            let look = std::env::var("SNAP_IRIS_PALETTE").ok().and_then(|v| v.parse().ok()).unwrap_or(LOOKS[k]);
            p.data[md::iris::data::PALETTE].set(look);
            let mix = s.g.add_mixer(pos2(0.0, 520.0), &s.a);
            let drone = add(&mut s, ModuleKind::Drone, -420.0, 420.0);
            let pops = add(&mut s, ModuleKind::Pops, -420.0, 760.0);
            link(&mut s, drone, 0, mix, 0);
            link(&mut s, pops, 0, mix, 1);
            node_shot(&name, FRAMES, &mut s, id);
        }

        // Iris as a visual synth: two layers, echoes, a mirror and the matrix.
        let synth = |p: &ModuleParams| {
            use md::iris::data::{self, layer, slot};
            let l = |k: usize, j: usize, v: f32| p.data[data::LAYER + k * data::LAYER_LEN + j].set(v);
            p.set_mode(5);
            l(0, layer::ECHO, 6.0);
            l(0, layer::FEEDBACK, 1.08);
            l(0, layer::MIRROR, 2.0);
            l(1, layer::ON, 1.0);
            l(1, layer::SCENE, 14.0);
            l(1, layer::ZOOM, 0.72);
            l(1, layer::HUE, 0.12);
            l(1, layer::OPACITY, 0.55);
            // LFO 1 swells layer 2, the bass fades it in, envelope 1 turns
            // layer 1's colours.
            for (s, (src, dst, amount)) in [(1.0, 12.0, 0.3), (7.0, 11.0, 0.4), (5.0, 9.0, 0.25)].into_iter().enumerate() {
                let b = data::MATRIX + s * data::SLOT_LEN;
                p.data[b + slot::SOURCE].set(src);
                p.data[b + slot::DEST].set(dst);
                p.data[b + slot::AMOUNT].set(amount);
            }
        };
        if want("iris-layers") {
            let mut s = scene(118.0);
            let id = add(&mut s, ModuleKind::Iris, 0.0, 0.0);
            synth(&module_params(&s.g, id));
            let mix = s.g.add_mixer(pos2(0.0, 520.0), &s.a);
            let drone = add(&mut s, ModuleKind::Drone, -420.0, 420.0);
            let pops = add(&mut s, ModuleKind::Pops, -420.0, 760.0);
            link(&mut s, drone, 0, mix, 0);
            link(&mut s, pops, 0, mix, 1);
            node_shot("iris-layers", FRAMES, &mut s, id);
        }
        for (tab, name) in [(1u8, "iris-ui-layers"), (2u8, "iris-ui-mod")] {
            if !want(name) {
                continue;
            }
            let mut s = scene(118.0);
            let id = add(&mut s, ModuleKind::Iris, 0.0, 0.0);
            synth(&module_params(&s.g, id));
            let f = feeder(&mut s, ModuleKind::Drone, 0.0);
            link(&mut s, f, 0, id, 0);
            crate::ui::iris::SHOW_CONTROLS.store(true, Ordering::Relaxed);
            crate::ui::iris::SHOW_TAB.store(tab, Ordering::Relaxed);
            full_shot(name, FRAMES, &mut s, vec2(2000.0, 1010.0), PPP);
            crate::ui::iris::SHOW_TAB.store(0, Ordering::Relaxed);
            crate::ui::iris::SHOW_CONTROLS.store(false, Ordering::Relaxed);
        }

        if want("iris-frameless") {
            // No frame: the Halo on the Board palette, right on the board.
            let mut s = scene(118.0);
            let id = add(&mut s, ModuleKind::Iris, 0.0, 0.0);
            let p = module_params(&s.g, id);
            p.set_mode(14);
            p.data[md::iris::data::FRAMELESS].set(1.0);
            let mix = s.g.add_mixer(pos2(0.0, 520.0), &s.a);
            let drone = add(&mut s, ModuleKind::Drone, -420.0, 420.0);
            let pops = add(&mut s, ModuleKind::Pops, -420.0, 760.0);
            link(&mut s, drone, 0, mix, 0);
            link(&mut s, pops, 0, mix, 1);
            node_shot("iris-frameless", FRAMES, &mut s, id);
        }

        if want("iris-ui") {
            // The scene's name, the gear and the grip, with the settings open.
            let mut s = scene(118.0);
            let id = add(&mut s, ModuleKind::Iris, 0.0, 0.0);
            module_params(&s.g, id).set_mode(1);
            let f = feeder(&mut s, ModuleKind::Drone, 0.0);
            link(&mut s, f, 0, id, 0);
            crate::ui::iris::SHOW_CONTROLS.store(true, Ordering::Relaxed);
            full_shot("iris-ui", FRAMES, &mut s, vec2(2000.0, 1160.0), PPP);
            crate::ui::iris::SHOW_CONTROLS.store(false, Ordering::Relaxed);
        }

        // --- Whole patches ------------------------------------------------
        if want("patch-demo") {
            let mut s = scene(90.0);
            crate::ui::app::demo_patch(&mut s.g, &s.a);
            full_shot("patch-demo", FRAMES, &mut s, vec2(1700.0, 760.0), PPP);
        }
        if want("patch-board") {
            // The demo patch on the Blueprint background, with built-in
            // stickers and two of the example SVGs around it.
            use crate::board::{Art, STICKER_MAX_PX};
            use crate::ui::board::EXAMPLES;
            let mut s = scene(90.0);
            crate::ui::app::demo_patch(&mut s.g, &s.a);
            let b = bounds(&s.g);
            eprintln!("patch-board: nodes span {:?}", b);
            let board = &mut s.g.board;
            board.background.preset = "blueprint".to_owned();
            let vinyl = board.import_image(EXAMPLES[0].1, STICKER_MAX_PX, false).unwrap();
            let cloud = board.import_image(EXAMPLES[2].1, STICKER_MAX_PX, false).unwrap();
            let builtin = |n: &str| Art::Builtin(n.to_owned());
            for (art, x, y, w, rot) in [
                (builtin("tag-ambient"), b.min.x + 90.0, b.min.y - 70.0, 200.0, -6.0),
                (Art::Image(cloud), b.center().x + 40.0, b.min.y - 90.0, 170.0, 0.0),
                (builtin("moon"), b.max.x - 40.0, b.min.y - 80.0, 120.0, 12.0),
                (Art::Image(vinyl), b.min.x - 40.0, b.max.y + 110.0, 180.0, -10.0),
                (builtin("sparkle"), b.min.x + 140.0, b.max.y + 80.0, 70.0, 0.0),
                (builtin("cassette"), b.max.x - 60.0, b.max.y + 60.0, 170.0, 8.0),
                (builtin("tag-drone"), b.center().x - 80.0, b.max.y + 80.0, 180.0, 4.0),
            ] {
                let id = board.add(art, [x, y], w);
                board.sticker_mut(id).unwrap().rotation = rot;
            }
            full_shot("patch-board", FRAMES, &mut s, vec2(2000.0, 1000.0), PPP);
        }
        if want("patch-hero") {
            let mut s = scene(100.0);
            let colloid = add(&mut s, ModuleKind::Colloid, 0.0, 0.0);
            let aether = add(&mut s, ModuleKind::Aether, 0.0, 0.0);
            let magma = add(&mut s, ModuleKind::Magma, 0.0, 0.0);
            let reverb = add(&mut s, ModuleKind::Reverb, 0.0, 0.0);
            let fjord = add(&mut s, ModuleKind::Fjord, 0.0, 0.0);
            let tape = add(&mut s, ModuleKind::Tape, 0.0, 0.0);
            let drone = add(&mut s, ModuleKind::Drone, 0.0, 0.0);
            let random = add(&mut s, ModuleKind::Random, 0.0, 0.0);
            let filter = add(&mut s, ModuleKind::Filter, 0.0, 0.0);
            let grains = add(&mut s, ModuleKind::Granular, 0.0, 0.0);
            let delay = add(&mut s, ModuleKind::Delay, 0.0, 0.0);
            let pops = add(&mut s, ModuleKind::Pops, 0.0, 0.0);
            let frak = add(&mut s, ModuleKind::Frakture, 0.0, 0.0);
            let eq = add(&mut s, ModuleKind::Equalizer, 0.0, 0.0);
            let console = s.g.add_console(pos2(0.0, 0.0), &s.a);
            link(&mut s, colloid, MIDI_PORT, aether, MIDI_PORT);
            link(&mut s, aether, 0, magma, 0);
            link(&mut s, magma, 0, reverb, 0);
            link(&mut s, reverb, 0, console, 0);
            link(&mut s, fjord, 0, tape, 0);
            link(&mut s, tape, 0, console, 1);
            link(&mut s, random, 0, filter, 1);
            link(&mut s, drone, 0, filter, 0);
            link(&mut s, filter, 0, grains, 0);
            link(&mut s, grains, 0, delay, 0);
            link(&mut s, delay, 0, console, 2);
            link(&mut s, pops, 0, frak, 0);
            link(&mut s, frak, 0, eq, 0);
            link(&mut s, eq, 0, console, 3);
            arrange(&mut s);
            full_shot("patch-hero", FRAMES, &mut s, vec2(2400.0, 1350.0), PPP);
        }

        // --- Plugin nodes (the SDK page) ---------------------------------
        // The example plugin, built as a dylib and loaded as the app does.
        if want("plugin-") {
            use crate::audio::node_plugin as np;
            let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let target = root.join("target/node-plugin-test");
            let ok = std::process::Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
                .args(["build", "-p", "audioboard-example-nodes", "--target-dir"])
                .arg(&target)
                .current_dir(&root)
                .status()
                .is_ok_and(|s| s.success());
            assert!(ok, "the example plugin builds");
            let scan = np::scan_dirs(&[target.join("debug")]);
            assert!(scan.refused.is_empty(), "{:?}", scan.refused);
            let kind = |id: &str| ModuleKind::Ext(np::find(id).expect("example node loaded"));
            let (haze, glass, pulse) =
                (kind("dev.audioboard.example.haze"), kind("dev.audioboard.example.glass"), kind("dev.audioboard.example.pulse"));
            // Meters and traces update as in the app (Haze traces its LFO).
            let meters = |g: &mut Graph, _: usize| {
                for node in &mut g.nodes {
                    node.update_meters(1.0 / 60.0);
                }
            };
            if want("plugin-nodes") {
                let mut s = scene(120.0);
                let osc = s.g.add_osc(pos2(-300.0, 0.0), &s.a);
                let h = add(&mut s, haze, 0.0, 0.0);
                let p = add(&mut s, pulse, -300.0, 320.0);
                let gl = add(&mut s, glass, 0.0, 320.0);
                let mix = s.g.add_mixer(pos2(300.0, 100.0), &s.a);
                link(&mut s, osc, 0, h, 0);
                link(&mut s, h, 0, mix, 0);
                link(&mut s, p, MIDI_PORT, gl, MIDI_PORT);
                link(&mut s, gl, 0, mix, 1);
                arrange(&mut s);
                let size = bounds(&s.g).size() + vec2(160.0, 160.0);
                let (img, w, h) = shoot(&mut s, size, PPP, FRAMES, meters);
                save("plugin-nodes", &img, w, (0, 0, w, h));
            }
            if want("plugin-glass") {
                let mut s = scene(120.0);
                let gl = add(&mut s, glass, 0.0, 0.0);
                let p = feeder(&mut s, pulse, 0.0);
                link(&mut s, p, MIDI_PORT, gl, MIDI_PORT);
                node_shot_with("plugin-glass", FRAMES, &mut s, gl, meters);
            }
        }
    }

    include!("site_media.rs");
}

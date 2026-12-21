//! Panel of the Cinder node: the five characters in a row; the curve as it
//! stands (in its own range, input across, output up), with dots where the
//! signal's peaks reach on it (orange once past the knee);
//! a sine at the input's level before and after it; CAB and AUTO GAIN; six
//! knobs.

use egui::{Align2, Color32, Id, Pos2, Shape, Stroke, Vec2, pos2, vec2};

use super::nodes::{NodeView, segmented};
use super::theme::{self, alpha};
use super::widgets;
use crate::audio::engine::NodeId;
use crate::audio::modules::ModuleParams;
use crate::audio::modules::cinder::{
    self as cn, BIAS, DRIVE, MIX, OUTPUT, STYLES, TIGHT, TONE, data, viz,
};
use crate::graph::{ModuleNode, ParamRef};

const PAD: f32 = 12.0;
pub const SIZE: Vec2 = vec2(440.0, 278.0);
/// The display band.
const DISPLAY: [f32; 2] = [82.0, 202.0];
const KNOB_Y: f32 = 212.0;
const KNOB_R: f32 = 14.0;
/// The hot colour: where the curve is clipping hard.
const HOT: Color32 = Color32::from_rgb(255, 128, 64);

const KNOBS: [(usize, &str, &str); 6] = [
    (DRIVE, "DRIVE", "How hard into the curve: from warmth to full distortion"),
    (TONE, "TONE", "Darker or brighter after the curve (bright adds presence)"),
    (TIGHT, "TIGHT", "Cuts the lows before the curve: tighter, less mud"),
    (BIAS, "BIAS", "Shifts the curve: even harmonics; on FUZZ, up gates it into sputter"),
    (MIX, "MIX", "Dry against distorted: parallel saturation"),
    (OUTPUT, "OUTPUT", "Level after it all"),
];

pub fn readout(p: &ModuleParams) -> (String, String) {
    cn::readout(p)
}

struct Panel<'a, 'b> {
    v: &'a NodeView<'b>,
    id: NodeId,
    p: &'a ModuleParams,
    accent: Color32,
}

/// `ports`: the input and the output are patched.
pub fn draw(v: &NodeView, id: NodeId, accent: Color32, m: &ModuleNode, ports: (bool, bool)) {
    let p = &m.params;
    let s = Panel { v, id, p, accent };
    let w = SIZE.x;
    let col = |on: bool| if on { theme::TEXT_DIM } else { theme::TEXT_FAINT };
    v.text(PAD, 42.0, Align2::LEFT_CENTER, "IN", v.font(9.0), col(ports.0));
    v.text(w - PAD, 42.0, Align2::RIGHT_CENTER, "OUT", v.font(9.0), col(ports.1));
    s.toggles();
    s.styles();
    s.display();
    s.knobs();
    if p.viz[viz::IN].get() > 1e-4 {
        v.ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }
}

impl Panel<'_, '_> {
    fn z(&self) -> f32 {
        self.v.z
    }

    fn uid(&self, salt: impl std::hash::Hash + std::fmt::Debug) -> Id {
        Id::unique(("cinder", self.id)).with(salt)
    }

    /// CAB and AUTO GAIN, top right.
    fn toggles(&self) {
        let (v, p) = (self.v, self.p);
        let w = SIZE.x;
        let items = [
            (data::CAB, "CAB", "A guitar speaker's band after the curve: lows and fizz gone", w - 44.0 - 150.0, w - 44.0 - 96.0),
            (data::AUTO, "AUTO GAIN", "Keeps the level as DRIVE rises: DRIVE changes the colour, not the loudness", w - 44.0 - 88.0, w - 44.0),
        ];
        for (i, label, tip, x0, x1) in items {
            let lit = cn::on(p, i);
            let resp = widgets::toggle(v.ui, v.painter, self.uid(("toggle", i)), v.r(x0, 34.0, x1, 50.0), label, lit, self.accent, v.z)
                .on_hover_text(tip);
            if resp.clicked() {
                p.data[i].set(if lit { 0.0 } else { 1.0 });
            }
        }
    }

    /// The five characters.
    fn styles(&self) {
        let (v, p) = (self.v, self.p);
        let rect = v.r(PAD, 56.0, SIZE.x - PAD, 74.0);
        if let Some(k) = segmented(v, self.uid("style"), rect, STYLES.len(), cn::style(p), self.accent, |k, r, col| {
            v.painter.text(r.center(), Align2::CENTER_CENTER, STYLES[k].name, v.font(8.0), col);
            STYLES[k].hint
        }) {
            p.data[data::STYLE].set(k as f32);
        }
    }

    /// The curve and a sine through it.
    fn display(&self) {
        let (v, p, z) = (self.v, self.p, self.z());
        let painter = v.painter;
        let (y0, y1) = (DISPLAY[0], DISPLAY[1]);
        painter.rect_filled(v.r(PAD, y0, SIZE.x - PAD, y1), 8.0 * z, alpha(theme::INSET, 0.35));

        // How far past the knee the signal goes now (1: at it), and the
        // colour warming with it, up to 24 dB past.
        let driven = if p.viz[viz::IN].get() > 1e-4 { p.viz[viz::DRIVEN].get() } else { 0.0 };
        let colour = self.accent;
        let hot = if driven > 1.0 { HOT } else { colour };

        // The curve in its own range (±4: 1 is where it bends): input
        // across, output up, the straight line dashed.
        const U: f32 = 4.0;
        let side = y1 - y0 - 16.0;
        let c = pos2(PAD + 12.0 + side * 0.5, (y0 + y1) * 0.5);
        let half = side * 0.5;
        let at = |u: f32, y: f32| v.p(c.x + u / U * half, c.y - y.clamp(-1.2, 1.2) * half * 0.75);
        let grid = Stroke::new(1.0 * z, alpha(theme::TEXT_FAINT, 0.35));
        painter.line_segment([at(-U, 0.0), at(U, 0.0)], grid);
        painter.line_segment([at(0.0, -1.2), at(0.0, 1.2)], grid);
        painter.add(Shape::dashed_line(&[at(-1.2, -1.2), at(1.2, 1.2)], grid, 3.0 * z, 3.0 * z));
        let curve: Vec<Pos2> = (0..=96)
            .map(|k| {
                let u = U * (-1.0 + 2.0 * k as f32 / 96.0);
                at(u, cn::curve(p, u))
            })
            .collect();
        painter.add(Shape::line(curve, Stroke::new(2.0 * z, colour)));
        // Where the signal's peaks reach on it now (at the edge: further).
        if driven > 0.01 {
            let u = driven.min(U);
            for su in [u, -u] {
                painter.circle_filled(at(su, cn::curve(p, su)), 3.4 * z, hot);
            }
        }

        // A sine at the input's level (or −6 dBFS when quiet): before,
        // faint; after, in colour.
        let (x0, x1) = (c.x + half + 22.0, SIZE.x - PAD - 12.0);
        let mid = c.y;
        let amp_in = {
            let rms = p.viz[viz::IN].get();
            if rms > 1e-4 { (rms * std::f32::consts::SQRT_2).clamp(0.05, 1.0) } else { 0.5 }
        };
        let hh = half * 0.85;
        let wave = |f: &dyn Fn(f32) -> f32| -> Vec<Pos2> {
            (0..=120)
                .map(|k| {
                    let t = k as f32 / 120.0;
                    let s = (t * 2.0 * std::f32::consts::TAU).sin() * amp_in;
                    v.p(x0 + (x1 - x0) * t, mid - f(s).clamp(-1.15, 1.15) * hh)
                })
                .collect()
        };
        painter.line_segment([v.p(x0, mid), v.p(x1, mid)], grid);
        painter.add(Shape::line(wave(&|s| s), Stroke::new(1.0 * z, alpha(theme::TEXT_DIM, 0.45))));
        let out = wave(&|s| cn::transfer(p, s));
        // filled to the centre line, in strips
        for pair in out.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let base = v.p(0.0, mid).y;
            painter.add(Shape::convex_polygon(
                vec![a, b, pos2(b.x, base), pos2(a.x, base)],
                alpha(colour, 0.14),
                Stroke::NONE,
            ));
        }
        painter.add(Shape::line(out, Stroke::new(1.8 * z, colour)));

        let state = if driven <= 0.0 {
            String::new()
        } else if driven < 0.5 {
            "clean".to_owned()
        } else if driven < 1.0 {
            "at the knee".to_owned()
        } else {
            format!("driven {:+.0} dB past the knee", 20.0 * driven.log10())
        };
        let ink = if driven > 1.0 { alpha(HOT, 0.9) } else { theme::TEXT_FAINT };
        v.text(SIZE.x - PAD - 10.0, y0 + 10.0, Align2::RIGHT_CENTER, state, v.font(7.5), ink);
    }

    fn knobs(&self) {
        let (v, p, z) = (self.v, self.p, self.z());
        let w = SIZE.x;
        let cw = (w - 2.0 * PAD) / KNOBS.len() as f32;
        let r = KNOB_R;
        for (k, (i, label, tip)) in KNOBS.iter().enumerate() {
            let cx = PAD + cw * (k as f32 + 0.5);
            let spec = cn::spec(*i);
            v.text(cx, KNOB_Y, Align2::CENTER_CENTER, label, v.font(7.5), theme::TEXT_FAINT);
            let mut norm = spec.to_norm(p.get(*i));
            let resp = widgets::knob(
                v.ui,
                v.painter,
                self.uid(("knob", i)),
                v.p(cx, KNOB_Y + 8.0 + r),
                r * z,
                &mut norm,
                spec.to_norm(spec.default),
                spec.bipolar,
                self.accent,
                z,
            )
            .on_hover_text(*tip);
            v.hit(resp.rect, ParamRef::Module(*i));
            if resp.dragged() || resp.double_clicked() {
                p.set(*i, spec.denorm(norm));
            }
            let hot = resp.dragged() || resp.hovered();
            v.text(
                cx,
                KNOB_Y + 16.0 + 2.0 * r,
                Align2::CENTER_CENTER,
                cn::format(p, *i),
                v.mono(7.5),
                if hot { theme::TEXT } else { theme::TEXT_DIM },
            );
        }
    }
}

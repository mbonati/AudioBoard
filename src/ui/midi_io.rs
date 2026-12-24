//! Panel of the MIDI I/O node: two halves side by side, each next to its
//! port. Left, the MIDI cable coming in goes OUT to a device; right, what
//! comes IN from a device leaves on the MIDI cable. Each has its device, its
//! state and last message, sixteen channels that light up as messages pass,
//! and TRANSPOSE; OUT has PANIC.

use std::sync::atomic::Ordering::Relaxed;

use egui::{Align2, Color32, CursorIcon, Id, Sense, Shape, Stroke, StrokeKind, Vec2, vec2};

use super::nodes::NodeView;
use super::theme::{self, alpha};
use super::widgets;
use crate::audio::engine::NodeId;
use crate::audio::midi_ports::{self as ports, ANY_NAME, INPUT, OUTPUT, System};
use crate::audio::modules::ModuleParams;
use crate::audio::modules::midi_io::{self as io, DEF, IN_TRANSPOSE, OUT_TRANSPOSE, data, viz};
use crate::audio::params::note_label;
use crate::graph::{ModuleNode, ParamRef};

const PAD: f32 = 12.0;
pub const SIZE: Vec2 = vec2(440.0, 216.0);
/// Each half's width.
const HALF: f32 = 198.0;

/// One half: what it is, and where its settings are.
struct Side {
    side: usize,
    x: f32,
    channels: usize,
    lights: usize,
    last: usize,
    transpose: usize,
}

const OUT: Side = Side {
    side: OUTPUT,
    x: PAD,
    channels: data::OUT_CHANNELS,
    lights: viz::OUT,
    last: viz::OUT_LAST,
    transpose: OUT_TRANSPOSE,
};
const IN: Side = Side {
    side: INPUT,
    x: SIZE.x - PAD - HALF,
    channels: data::IN_CHANNELS,
    lights: viz::IN,
    last: viz::IN_LAST,
    transpose: IN_TRANSPOSE,
};

/// How a port reads: its name, or what stands for it.
fn port_label(name: &str) -> &str {
    match name {
        "" => "None",
        ANY_NAME => "All inputs",
        name => name,
    }
}

/// For the collapsed node: the devices it joins.
pub fn readout(p: &ModuleParams) -> (String, String) {
    let short = |side: usize| -> String {
        let name = p.ports.name(side);
        let label = port_label(&name);
        if label.chars().count() > 12 {
            label.chars().take(11).chain(['…']).collect()
        } else {
            label.to_owned()
        }
    };
    let main = match (p.ports.id(OUTPUT) != ports::NONE, p.ports.id(INPUT) != ports::NONE) {
        (false, false) => "No device".to_owned(),
        (true, false) => format!("▸ {}", short(OUTPUT)),
        (false, true) => format!("◂ {}", short(INPUT)),
        (true, true) if p.ports.id(OUTPUT) == p.ports.id(INPUT) => short(OUTPUT),
        (true, true) => "In + Out".to_owned(),
    };
    (main, String::new())
}

/// A message in words: "C3 · vel 100 · ch 1".
fn describe([status, d1, d2]: [u8; 3]) -> String {
    let what = match status & 0xF0 {
        0x90 if d2 > 0 => format!("{} · vel {d2}", note_label(d1 as i32)),
        0x80 | 0x90 => format!("{} off", note_label(d1 as i32)),
        0xA0 => format!("{} press {d2}", note_label(d1 as i32)),
        0xB0 => format!("CC {d1} = {d2}"),
        0xC0 => format!("program {}", d1 as u16 + 1),
        0xD0 => format!("pressure {d1}"),
        _ => format!("bend {:+}", ((d2 as i32) << 7 | d1 as i32) - 8192),
    };
    format!("{what} · ch {}", (status & 0x0F) + 1)
}

struct Panel<'a, 'b> {
    v: &'a NodeView<'b>,
    id: NodeId,
    p: &'a ModuleParams,
    accent: Color32,
    system: System,
}

/// `midi`: the MIDI input and output are patched.
pub fn draw(v: &NodeView, id: NodeId, accent: Color32, m: &ModuleNode, midi: (bool, bool)) {
    let p = &*m.params;
    let s = Panel { v, id, p, accent, system: ports::system() };
    let col = |on: bool| if on { theme::TEXT_DIM } else { theme::TEXT_FAINT };
    let w = SIZE.x;
    v.text(PAD, 42.0, Align2::LEFT_CENTER, "MIDI", v.font(9.0), col(midi.0));
    v.text(w - PAD, 42.0, Align2::RIGHT_CENTER, "MIDI", v.font(9.0), col(midi.1));
    v.text(PAD + HALF, 42.0, Align2::RIGHT_CENTER, "OUT ▸ DEVICE", v.font(9.0), accent);
    v.text(IN.x, 42.0, Align2::LEFT_CENTER, "DEVICE ▸ IN", v.font(9.0), accent);
    v.painter.add(Shape::dashed_line(
        &[v.p(w * 0.5, 38.0), v.p(w * 0.5, SIZE.y - 12.0)],
        Stroke::new(1.0 * v.z, theme::NODE_BORDER),
        3.0 * v.z,
        3.0 * v.z,
    ));
    for side in [&OUT, &IN] {
        s.device(side);
        s.state(side);
        s.channels(side);
        s.transpose(side);
    }
    s.panic();
    if p.viz[..viz::IN_LAST].iter().any(|x| x.get() > 0.0) {
        v.ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }
}

impl Panel<'_, '_> {
    fn uid(&self, salt: impl std::hash::Hash + std::fmt::Debug) -> Id {
        Id::unique(("midi_io", self.id)).with(salt)
    }

    /// `text` cut to `width` (node units).
    fn fitted(&self, text: &str, size: f32, width: f32) -> String {
        let fits = |s: &str| {
            let font = self.v.font(size);
            self.v.painter.layout_no_wrap(s.to_owned(), font, Color32::WHITE).size().x <= width * self.v.z
        };
        if fits(text) {
            return text.to_owned();
        }
        let mut chars: Vec<char> = text.chars().collect();
        while chars.pop().is_some() {
            let cut: String = chars.iter().chain(&['…']).collect();
            if fits(&cut) {
                return cut;
            }
        }
        String::new()
    }

    /// The ports there are on `side`.
    fn present(&self, side: usize) -> &[String] {
        if side == INPUT { &self.system.inputs } else { &self.system.outputs }
    }

    fn device(&self, s: &Side) {
        let (v, p) = (self.v, self.p);
        let current = p.ports.name(s.side);
        let label = if current.is_empty() { "Choose a device" } else { port_label(&current) };
        let rect = v.r(s.x, 54.0, s.x + HALF, 74.0);
        let text = format!("{} ▾", self.fitted(label, 9.0, HALF - 26.0));
        let resp = widgets::toggle(v.ui, v.painter, self.uid(("device", s.side)), rect, &text, false, self.accent, v.z)
            .on_hover_text(if s.side == INPUT {
                "The MIDI input this node listens to"
            } else {
                "The MIDI output what arrives on the cable is sent to"
            });
        let present = self.present(s.side);
        egui::Popup::menu(&resp).show(|ui| {
            ui.set_min_width(180.0);
            let entry = |ui: &mut egui::Ui, name: &str, label: &str| {
                if ui.selectable_label(current == name, label).clicked() {
                    p.ports.set(s.side, name);
                    ui.close();
                }
            };
            entry(ui, "", "None");
            if s.side == INPUT {
                entry(ui, ANY_NAME, "All inputs");
            }
            ui.separator();
            for name in present {
                entry(ui, name, name);
            }
            if !matches!(current.as_str(), "" | ANY_NAME) && !present.contains(&current) {
                entry(ui, &current, &format!("{current} (not connected)"));
            }
            if present.is_empty() {
                ui.weak(if s.side == INPUT { "No MIDI inputs found" } else { "No MIDI outputs found" });
            }
        });
    }

    /// Whether the device is there, and the last message.
    fn state(&self, s: &Side) {
        let (v, p) = (self.v, self.p);
        let name = p.ports.name(s.side);
        let failed = self.system.failed.iter().find(|(n, _)| s.side == OUTPUT && *n == name);
        let there = name == ANY_NAME || self.present(s.side).contains(&name);
        let (dot, text) = if name.is_empty() {
            (theme::TEXT_FAINT, "off".to_owned())
        } else if !there {
            (theme::METER_RED, "not connected".to_owned())
        } else if let Some((_, why)) = failed {
            (theme::METER_RED, why.clone())
        } else {
            let last = io::last(p, s.last).map_or("ready".to_owned(), describe);
            (theme::METER_GREEN, last)
        };
        let y = 86.0;
        v.painter.circle_stroke(v.p(s.x + 4.0, y), 3.0 * v.z, Stroke::new(1.4 * v.z, dot));
        let text = self.fitted(&text, 8.5, HALF - 16.0);
        v.text(s.x + 13.0, y, Align2::LEFT_CENTER, text, v.font(8.5), theme::TEXT_DIM);
    }

    /// The sixteen channels, and the button for all of them.
    fn channels(&self, s: &Side) {
        let (v, p, z) = (self.v, self.p, self.v.z);
        let mask = io::channels(p, s.channels);
        v.text(s.x, 104.0, Align2::LEFT_CENTER, "CHANNELS", v.font(8.0), theme::TEXT_FAINT);
        let (all, tip) = if s.side == INPUT {
            ("ALL", "Take in every channel")
        } else {
            ("AS PLAYED", "Send each message on the channel it comes on")
        };
        let rect = v.r(s.x + HALF - 62.0, 97.0, s.x + HALF, 111.0);
        if widgets::toggle(v.ui, v.painter, self.uid(("all", s.side)), rect, all, mask == 0, self.accent, z)
            .on_hover_text(tip)
            .clicked()
        {
            p.data[s.channels].set(0.0);
        }
        const GAP: f32 = 3.0;
        let cw = (HALF - 7.0 * GAP) / 8.0;
        for ch in 0..16usize {
            let (col, row) = ((ch % 8) as f32, (ch / 8) as f32);
            let (x, y) = (s.x + col * (cw + GAP), 116.0 + row * 19.0);
            let rect = v.r(x, y, x + cw, y + 16.0);
            let picked = mask & (1 << ch) != 0;
            let resp = v
                .ui
                .interact(rect, self.uid(("channel", s.side, ch)), Sense::CLICK)
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(match (s.side, picked) {
                    (INPUT, false) => format!("Take in channel {} (with the others lit)", ch + 1),
                    (INPUT, true) => format!("Leave channel {} out", ch + 1),
                    (_, false) => format!("Send on channel {} (and on the others lit)", ch + 1),
                    (_, true) => format!("Stop sending on channel {}", ch + 1),
                });
            if resp.clicked() {
                p.data[s.channels].set((mask ^ (1 << ch)) as f32);
            }
            let light = p.viz[s.lights + ch].get().clamp(0.0, 1.0);
            v.painter.rect_filled(rect, 3.0 * z, theme::INSET);
            v.painter.rect_filled(rect, 3.0 * z, alpha(self.accent, 0.7 * light));
            let edge = if picked {
                self.accent
            } else if resp.hovered() {
                theme::TEXT_FAINT
            } else {
                theme::NODE_BORDER
            };
            let edge = Stroke::new(if picked { 1.5 } else { 1.0 } * z, edge);
            v.painter.rect_stroke(rect, 3.0 * z, edge, StrokeKind::Inside);
            let ink = if light > 0.5 {
                theme::INSET
            } else if picked {
                self.accent
            } else if mask == 0 {
                theme::TEXT_DIM
            } else {
                theme::TEXT_FAINT
            };
            v.text(x + cw * 0.5, y + 8.0, Align2::CENTER_CENTER, (ch + 1).to_string(), v.mono(8.0), ink);
        }
    }

    fn transpose(&self, s: &Side) {
        let (v, p, z) = (self.v, self.p, self.v.z);
        let spec = &DEF.params[s.transpose];
        let mut norm = spec.to_norm(p.get(s.transpose));
        let resp = widgets::knob(
            v.ui,
            v.painter,
            self.uid(("knob", s.side)),
            v.p(s.x + 15.0, 182.0),
            13.0 * z,
            &mut norm,
            spec.to_norm(spec.default),
            spec.bipolar,
            self.accent,
            z,
        )
        .on_hover_text("Shifts the notes by semitones (double-click: none)");
        v.hit(resp.rect, ParamRef::Module(s.transpose));
        if resp.dragged() || resp.double_clicked() {
            p.set(s.transpose, spec.denorm(norm).round());
        }
        v.text(s.x + 36.0, 176.0, Align2::LEFT_CENTER, "TRANSPOSE", v.font(8.0), theme::TEXT_FAINT);
        let value = format!("{:+.0} st", p.get(s.transpose).round() + 0.0);
        v.text(s.x + 36.0, 189.0, Align2::LEFT_CENTER, value, v.mono(9.0), theme::TEXT);
    }

    fn panic(&self) {
        let v = self.v;
        let rect = v.r(OUT.x + HALF - 62.0, 173.0, OUT.x + HALF, 191.0);
        if widgets::toggle(v.ui, v.painter, self.uid("panic"), rect, "PANIC", false, self.accent, v.z)
            .on_hover_text("End every note on the device, on all channels")
            .clicked()
        {
            self.p.ports.panics.fetch_add(1, Relaxed);
        }
    }
}

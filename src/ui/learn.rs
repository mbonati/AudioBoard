//! MIDI learn: while it is on, every control MIDI can move is outlined. A
//! click arms one; the next controller moved on any MIDI input is bound to
//! it (see `Graph::bind`), and saved with the project. Bound controls show
//! their controller. Backspace forgets the armed control's controller; Esc
//! ends learning.

use egui::{Color32, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, Ui, vec2};

use super::nodes::KnobHit;
use super::theme;
use crate::graph::{Graph, MidiBinding, Target};

/// What the user asked of MIDI learn.
#[derive(Clone, Copy, Debug)]
pub enum Change {
    /// Wait for a controller for this control.
    Arm(Target),
    /// Forget this control's controller.
    Unbind(Target),
    /// Stop learning.
    Exit,
}

/// Applies a change to the graph.
pub fn apply(graph: &mut Graph, change: Change) {
    match change {
        Change::Arm(t) => graph.learn.armed = Some((t, None)),
        Change::Unbind(t) => {
            graph.unbind(t);
            graph.learn.armed = None;
        }
        Change::Exit => {
            graph.learn.on = false;
            graph.learn.armed = None;
        }
    }
}

/// What the overlay needs of the graph (a copy: a window may draw while
/// part of the graph is borrowed).
pub struct View {
    pub on: bool,
    pub armed: Option<Target>,
    pub map: Vec<MidiBinding>,
    /// The armed control's name, for the banner.
    pub armed_name: String,
}

impl View {
    pub fn of(graph: &Graph) -> Self {
        let armed = graph.learn.armed.map(|(t, _)| t);
        Self {
            on: graph.learn.on,
            armed,
            map: if graph.learn.on { graph.midi_map.clone() } else { Vec::new() },
            armed_name: armed
                .and_then(|t| {
                    let n = graph.node(t.node)?;
                    Some(format!("{} · {}", n.title, n.param_name(t.param)?))
                })
                .unwrap_or_default(),
        }
    }

    fn binding(&self, t: Target) -> Option<&MidiBinding> {
        self.map.iter().find(|b| b.target == t)
    }
}

/// "CC 7" or "CC 7 · ch 2".
pub fn label(channel: u8, cc: u8) -> String {
    if channel <= 1 {
        format!("CC {cc}")
    } else {
        format!("CC {cc} · {channel}")
    }
}

/// Draws the learn marks over `hits` (controls drawn this frame), reads
/// clicks and keys. `banner`: show the explanation at the top of the
/// painter's area (the canvas; windows have their own).
pub fn overlay(
    ui: &Ui,
    painter: &Painter,
    graph: &View,
    hits: &[KnobHit],
    pointer: Option<Pos2>,
    banner: bool,
) -> Vec<Change> {
    let mut changes = Vec::new();
    if !graph.on {
        return changes;
    }
    let armed = graph.armed;
    let time = ui.input(|i| i.time);
    let pulse = 0.55 + 0.45 * ((time * 5.0).sin() as f32);
    let target = |h: &KnobHit| Target {
        node: h.node,
        param: h.param,
    };
    for h in hits {
        let t = target(h);
        let bound = graph.binding(t);
        let rect = h.rect.expand(2.0);
        let (stroke, fill) = if armed == Some(t) {
            (
                Stroke::new(2.0, theme::ACCENT.gamma_multiply(pulse)),
                theme::ACCENT.gamma_multiply(0.18 * pulse),
            )
        } else if bound.is_some() {
            (
                Stroke::new(1.3, theme::METER_GREEN),
                theme::METER_GREEN.gamma_multiply(0.08),
            )
        } else {
            (
                Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.55)),
                Color32::TRANSPARENT,
            )
        };
        painter.rect(rect, 4.0, fill, stroke, StrokeKind::Outside);
        if let Some(b) = bound {
            badge(painter, rect, &label(b.channel, b.cc), theme::METER_GREEN);
        } else if armed == Some(t) {
            badge(painter, rect, "move a control…", theme::ACCENT);
        }
    }
    if armed.is_some() {
        ui.ctx().request_repaint();
    }

    if banner {
        let area = painter.clip_rect();
        let text = match armed {
            Some(_) => {
                let name = &graph.armed_name;
                format!("MIDI Learn  ·  move a knob, fader or pad on your controller for {name}  ·  ⌫ forgets  ·  Esc ends")
            }
            None => format!(
                "MIDI Learn  ·  click a control, then move one on your controller  ·  {} bound  ·  Esc ends",
                graph.map.len()
            ),
        };
        let galley = painter.layout_no_wrap(text, FontId::proportional(12.0), theme::TEXT);
        let rect = Rect::from_center_size(
            Pos2::new(area.center().x, area.top() + 24.0),
            galley.size() + vec2(24.0, 12.0),
        );
        painter.rect(
            rect,
            6.0,
            theme::NODE_HEADER,
            Stroke::new(1.0, theme::ACCENT),
            StrokeKind::Inside,
        );
        painter.galley(rect.center() - galley.size() * 0.5, galley, theme::TEXT);
    }

    if let Some(p) = pointer
        && ui.input(|i| i.pointer.primary_pressed())
        && let Some(h) = hits.iter().rev().find(|h| h.rect.contains(p))
    {
        changes.push(Change::Arm(target(h)));
    }
    let (forget, exit) = ui.input(|i| {
        (
            i.key_pressed(egui::Key::Backspace) || i.key_pressed(egui::Key::Delete),
            i.key_pressed(egui::Key::Escape),
        )
    });
    if forget
        && ui.memory(|m| m.focused().is_none())
        && let Some(t) = armed
    {
        changes.push(Change::Unbind(t));
    }
    if exit {
        changes.push(Change::Exit);
    }
    changes
}

/// A small pill over a control's top-right corner.
fn badge(painter: &Painter, rect: Rect, text: &str, color: Color32) {
    let galley = painter.layout_no_wrap(text.to_owned(), FontId::proportional(9.0), theme::INSET);
    let size = galley.size() + vec2(8.0, 3.0);
    let pill = Rect::from_min_size(
        Pos2::new(rect.right() - size.x * 0.6, rect.top() - size.y * 0.7),
        size,
    );
    painter.rect_filled(pill, size.y * 0.5, color);
    painter.galley(pill.center() - galley.size() * 0.5, galley, theme::INSET);
}

//! Panel of Stems: a small arrange window.
//!
//! Along the top, the transport: back to the start, PLAY / PAUSE, STOP,
//! CYCLE, then SYNC (follow the board), SNAP (edits on the beat), FOLLOW
//! (the view pages with the playhead), the position in bars and in time,
//! the selected track's tempo with → TEMPO (the board takes it) and ALIGN
//! (its first beat on bar 1), and LEVEL.
//!
//! Under it the ruler, in bars of the board's tempo, with the cycle region
//! on its upper half: drag there to draw a region, drag its edges or its
//! body to change it, click it to turn CYCLE on or off. Click or drag on the
//! lower half to move the playhead.
//!
//! Under the ruler the scene slices, one per scene of the song: drag on the
//! strip to cut a slice (it goes to the first scene without one), drag its
//! edges or body to change it, right-click it to pick its scene, cycle on it
//! or take it away. Whenever the song recalls a scene (a step, or a scene
//! clicked), its slice plays from its start on that beat, cycling; a scene
//! without a slice is silent. Click a slice to recall its scene.
//!
//! Then a row per track, each in its own colour: on the left its header
//! (name, what the file is and its tempo, M and S, the fader, pan and a
//! meter; click the swatch for the next colour, × takes the track away), on
//! the right its region with the waveform, which drags along the timeline.
//! Click an empty lane to move the playhead there. The row after the last
//! track adds files (click, or drop WAV, AIFF and MP3 files on the node).
//!
//! At the bottom the whole timeline in a strip, the part shown framed: drag
//! it to scroll; − + and FIT zoom.

use std::sync::Arc;

use egui::{
    Align2, Color32, CursorIcon, Id, Painter, Pos2, Rect, Response, Sense, Shape, Stroke,
    StrokeKind, Vec2, pos2, vec2,
};

use super::nodes::NodeView;
use super::theme::{self, alpha};
use super::widgets::{self, MeterState};
use crate::audio::engine::NodeId;
use crate::audio::modules::ModuleParams;
use crate::audio::modules::stems::tempo::UNSURE;
use crate::audio::modules::stems::{
    self as st, LEVEL, Lanes, PALETTE_SIZE, TRACKS, ask, data, state, viz,
};
use crate::graph::{ModuleNode, ParamRef};

/// A number with its tenth only when it has one ("110", "148.4").
fn bpm_text(v: f32) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{:.0}", v)
    } else {
        format!("{v:.1}")
    }
}

/// Where a panel asks the app to set the board's tempo (read in `app.rs`).
pub const TEMPO_REQUEST: &str = "stems-tempo-request";
/// Where a panel asks the app to recall a song scene (its id; read in
/// `app.rs`).
pub const SCENE_REQUEST: &str = "stems-scene-request";
/// Where the app leaves the song's scenes for the panels ([`Scenes`]).
pub const SCENES: &str = "stems-scenes";

#[derive(Clone, Debug)]
pub struct SceneInfo {
    pub id: u32,
    pub name: String,
    pub color: Color32,
}

/// The song's scenes, as the panels show them.
#[derive(Clone, Debug, Default)]
pub struct Scenes {
    pub list: Vec<SceneInfo>,
    /// The scene recalled by hand and coming (it blinks).
    pub coming: Option<u32>,
}

impl Scenes {
    pub fn get(&self, id: u32) -> Option<&SceneInfo> {
        self.list.iter().find(|s| s.id == id)
    }
}

/// Leaves `song`'s scenes for the Stems panels drawn this frame (`coming`:
/// the scene recalled by hand and not yet in).
pub fn publish_scenes(ctx: &egui::Context, song: &crate::song::Song, coming: Option<u32>) {
    let scenes = Scenes {
        list: song
            .scenes
            .iter()
            .map(|s| SceneInfo {
                id: s.id,
                name: s.name.clone(),
                color: super::song::scene_color(s.color),
            })
            .collect(),
        coming,
    };
    ctx.data_mut(|d| d.insert_temp(Id::unique(SCENES), Arc::new(scenes)));
}

pub const W: f32 = 960.0;
const PAD: f32 = 12.0;
/// The track headers' width.
const HEAD_W: f32 = 176.0;
const X0: f32 = PAD + HEAD_W;
const X1: f32 = W - PAD;
const TRANSPORT_Y: [f32; 2] = [32.0, 54.0];
const RULER_Y: [f32; 2] = [62.0, 84.0];
/// The cycle strip is the ruler's upper part.
const CYCLE_SPLIT: f32 = 71.0;
const SLICES_Y: [f32; 2] = [87.0, 105.0];
const LANES_Y: f32 = 109.0;
const LANE_H: f32 = 58.0;
const LANE_GAP: f32 = 2.0;
const OVERVIEW_H: f32 = 22.0;
/// How long a message stays.
const NOTICE: f64 = 4.0;

/// Logic-like track colours.
pub const PALETTE: [Color32; PALETTE_SIZE] = [
    Color32::from_rgb(88, 166, 255),  // blue
    Color32::from_rgb(98, 214, 112),  // green
    Color32::from_rgb(255, 204, 64),  // yellow
    Color32::from_rgb(255, 146, 48),  // orange
    Color32::from_rgb(255, 84, 76),   // red
    Color32::from_rgb(190, 110, 245), // purple
    Color32::from_rgb(80, 214, 230),  // cyan
    Color32::from_rgb(255, 96, 160),  // pink
    Color32::from_rgb(170, 220, 70),  // lime
    Color32::from_rgb(120, 130, 255), // indigo
    Color32::from_rgb(210, 160, 110), // tan
    Color32::from_rgb(160, 170, 185), // grey
];
const CYCLE: Color32 = Color32::from_rgb(240, 200, 60);
const PLAYHEAD: Color32 = Color32::from_rgb(236, 238, 242);
const RED: Color32 = Color32::from_rgb(236, 84, 70);

pub fn color(i: usize) -> Color32 {
    PALETTE[i % PALETTE_SIZE]
}

fn track_color(p: &ModuleParams, t: usize) -> Color32 {
    color(st::get(p, t, data::COLOR).max(0.0) as usize)
}

/// Rows shown: every track, and one to add more (while there is room).
fn rows(n: usize) -> usize {
    if n >= TRACKS { TRACKS } else { (n + 1).max(2) }
}

fn lanes_bottom(n: usize) -> f32 {
    LANES_Y + rows(n) as f32 * (LANE_H + LANE_GAP)
}

pub fn size(p: &ModuleParams) -> Vec2 {
    let n = p.lanes.get().map_or(0, |l| l.len());
    vec2(W, lanes_bottom(n) + 6.0 + OVERVIEW_H + 18.0)
}

/// The size of a new node (no tracks).
pub fn default_size() -> Vec2 {
    vec2(W, lanes_bottom(0) + 6.0 + OVERVIEW_H + 18.0)
}

/// Collapsed nodes' readout.
pub fn readout(p: &ModuleParams) -> (String, String) {
    let n = p.lanes.get().map_or(0, |l| l.len());
    let s = p.viz[viz::STATE].get() as usize;
    let what = match s {
        state::PLAYING => "playing",
        state::PAUSED => "paused",
        _ => "stopped",
    };
    let cycle = if st::flag(p, data::LOOP) && st::region(p).is_some() {
        " · cycle"
    } else {
        ""
    };
    (
        match n {
            0 => "no tracks".to_owned(),
            1 => "1 track".to_owned(),
            n => format!("{n} tracks"),
        },
        format!("{what} · {}{cycle}", clock(p.viz[viz::POS].get() as f64)),
    )
}

/// `m:ss.mmm`.
fn clock(t: f64) -> String {
    let t = t.max(0.0);
    let m = (t / 60.0).floor();
    let s = t - m * 60.0;
    format!("{m:.0}:{s:06.3}")
}

/// Bar, beat and sixteenth (from 1) at `t` seconds and `tempo`.
fn bars(t: f64, tempo: f32) -> String {
    let beats = t.max(0.0) * tempo.max(1.0) as f64 / 60.0;
    let bar = (beats / 4.0).floor();
    let beat = (beats - bar * 4.0).floor();
    let six = ((beats - bar * 4.0 - beat) * 4.0).floor();
    format!(
        "{:>3} . {} . {}",
        bar as i64 + 1,
        beat as i64 + 1,
        six as i64 + 1
    )
}

/// What a drag is doing.
#[derive(Clone, Copy)]
enum Drag {
    /// Drawing a region from this time.
    NewRegion(f64),
    /// Moving the region's start, end, or both (the region when it started
    /// and where the pointer was).
    Region {
        edge: u8,
        a: f64,
        b: f64,
        from: f64,
    },
    /// Moving a track (its offset when it started, where the pointer was).
    Clip {
        t: usize,
        offset: f64,
        from: f64,
    },
    Scrub,
    /// Cutting a slice from this time (`k`: once it is made).
    NewSlice {
        from: f64,
        k: Option<usize>,
    },
    /// Moving slice `k`'s start, end, or both, as [`Drag::Region`].
    Slice {
        k: usize,
        edge: u8,
        a: f64,
        b: f64,
        from: f64,
    },
    Overview {
        scroll: f64,
        from: f32,
    },
}

#[derive(Clone, Default)]
struct View {
    meters: [MeterState; TRACKS],
    drag: Option<Drag>,
    notice: Option<(String, f64, bool)>,
    /// The slice the context menu is for (none: the strip).
    menu: Option<usize>,
    /// The SPLIT window.
    split: super::stems_split::SplitUi,
}

struct Panel<'a, 'b> {
    v: &'a NodeView<'b>,
    id: NodeId,
    p: &'a Arc<ModuleParams>,
    accent: Color32,
    lanes: Arc<Lanes>,
    now: f64,
    /// The view: first second shown and seconds shown.
    scroll: f64,
    span: f64,
    /// The timeline's end (at least a few bars).
    length: f64,
    pos: f64,
    playing: bool,
    scenes: Arc<Scenes>,
}

pub fn draw(v: &NodeView, id: NodeId, accent: Color32, m: &ModuleNode, out: bool) {
    let p = &m.params;
    p.lanes.collect();
    let key = Id::unique(("stems-view", id));
    let mut view: View = v.ui.data_mut(|d| d.remove_temp(key)).unwrap_or_default();
    let (now, dt) = v.ui.input(|i| (i.time, i.stable_dt.min(0.1)));
    let lanes = st::lanes(p);
    for (t, m) in view.meters.iter_mut().enumerate() {
        m.update(p.viz[viz::PEAK + t].take(), dt);
    }

    // The view.
    let bar = 240.0 / v.tempo.max(1.0) as f64;
    let length = st::length(p, &lanes).max(8.0 * bar);
    let pos = p.viz[viz::POS].get() as f64;
    let playing = p.viz[viz::STATE].get() as usize == state::PLAYING;
    let zoom = p.data[data::ZOOM].get() as f64;
    let (mut scroll, span) = if zoom <= 0.0 {
        (0.0, length * 1.04)
    } else {
        (p.data[data::SCROLL].get().max(0.0) as f64, zoom)
    };
    if zoom > 0.0
        && playing
        && st::flag(p, data::FOLLOW)
        && view.drag.is_none()
        && (pos < scroll || pos > scroll + span)
    {
        scroll = (pos - span * 0.05).max(0.0);
        p.data[data::SCROLL].set(scroll as f32);
    }

    let scenes = v
        .ui
        .data(|d| d.get_temp::<Arc<Scenes>>(Id::unique(SCENES)))
        .unwrap_or_default();
    let blink = scenes.coming.is_some();
    let s = Panel {
        scenes,
        v,
        id,
        p,
        accent,
        lanes,
        now,
        scroll,
        span,
        length,
        pos,
        playing,
    };

    v.text(
        W - PAD,
        audioboard_ui::panel::PORT_Y,
        Align2::RIGHT_CENTER,
        "OUT",
        v.font(9.0),
        if out {
            theme::TEXT_DIM
        } else {
            theme::TEXT_FAINT
        },
    );

    s.transport(&mut view);
    s.corner(&mut view);
    s.ruler(&mut view);
    s.slices(&mut view);
    s.tracks(&mut view);
    s.drops(&mut view);
    s.overview(&mut view);
    s.playhead();
    s.footer(&view);
    s.split_window(&mut view);

    let splitting = st::split::job(p).is_some_and(|j| j.status().running());
    let busy = splitting
        || super::stems_split::normalizing()
        || playing
        || blink
        || st::loading(p)
        || view.meters.iter().any(|m| m.level > 1e-4 || m.peak > 1e-4)
        || view.notice.as_ref().is_some_and(|n| now - n.1 < NOTICE);
    if busy {
        v.ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }
    v.ui.data_mut(|d| d.insert_temp(key, view));
}

impl Panel<'_, '_> {
    fn z(&self) -> f32 {
        self.v.z
    }

    fn uid(&self, salt: impl std::hash::Hash + std::fmt::Debug) -> Id {
        Id::unique(("stems", self.id)).with(salt)
    }

    fn notify(&self, view: &mut View, text: impl Into<String>, error: bool) {
        view.notice = Some((text.into(), self.now, error));
    }

    fn n(&self) -> usize {
        self.lanes.len()
    }

    fn selected(&self) -> Option<usize> {
        let s = self.p.data[data::SELECTED].get().max(0.0) as usize;
        (s < self.n()).then_some(s)
    }

    /// Seconds a beat lasts at the board's tempo.
    fn beat(&self) -> f64 {
        60.0 / self.v.tempo.max(1.0) as f64
    }

    /// `t` on the beat grid, with SNAP (and not Shift).
    fn snap(&self, t: f64) -> f64 {
        let free = self.v.ui.input(|i| i.modifiers.shift);
        if st::flag(self.p, data::SNAP) && !free {
            let b = self.beat();
            (t / b).round() * b
        } else {
            t
        }
    }

    /// Screen x of time `t`.
    fn x_of(&self, t: f64) -> f32 {
        let (a, b) = (self.v.p(X0, 0.0).x, self.v.p(X1, 0.0).x);
        a + ((t - self.scroll) / self.span) as f32 * (b - a)
    }

    /// Time at screen x.
    fn t_of(&self, x: f32) -> f64 {
        let (a, b) = (self.v.p(X0, 0.0).x, self.v.p(X1, 0.0).x);
        self.scroll + ((x - a) / (b - a).max(1.0)) as f64 * self.span
    }

    /// The timeline's area on screen, from `y0` to `y1` (node units).
    fn area(&self, y0: f32, y1: f32) -> Rect {
        self.v.r(X0, y0, X1, y1)
    }

    fn clipped(&self, r: Rect) -> Painter {
        self.v
            .painter
            .with_clip_rect(r.intersect(self.v.painter.clip_rect()))
    }

    fn chip(
        &self,
        salt: &str,
        rect: Rect,
        label: &str,
        lit: bool,
        color: Color32,
        tip: &str,
    ) -> Response {
        widgets::toggle(
            self.v.ui,
            self.v.painter,
            self.uid(("chip", salt)),
            rect,
            label,
            lit,
            color,
            self.z(),
        )
        .on_hover_text(tip)
    }

    /// A small text chip (smaller type than [`Self::chip`]).
    fn small(
        &self,
        salt: &str,
        rect: Rect,
        label: &str,
        lit: bool,
        color: Color32,
        tip: &str,
    ) -> Response {
        let (v, z) = (self.v, self.z());
        let resp =
            v.ui.interact(rect, self.uid(("small", salt)), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(tip);
        let fill = if lit {
            color
        } else if resp.hovered() {
            theme::CONTROL_HI
        } else {
            theme::CONTROL
        };
        v.painter.rect_filled(rect, 2.5 * z, fill);
        if 7.0 * z >= audioboard_ui::view::MIN_TEXT {
            v.painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                label,
                theme::font(7.0 * z),
                if lit { theme::INSET } else { theme::TEXT_DIM },
            );
        }
        resp
    }

    /// A transport button with a drawn glyph.
    fn icon(
        &self,
        salt: &str,
        rect: Rect,
        glyph: Glyph,
        lit: bool,
        color: Color32,
        tip: &str,
    ) -> Response {
        let (v, z) = (self.v, self.z());
        let resp =
            v.ui.interact(rect, self.uid(("icon", salt)), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(tip);
        let fill = if lit {
            color
        } else if resp.hovered() {
            theme::CONTROL_HI
        } else {
            theme::CONTROL
        };
        v.painter.rect_filled(rect, 3.0 * z, fill);
        let ink = if lit { theme::INSET } else { theme::TEXT };
        let c = rect.center();
        let u = rect.height() * 0.22;
        let tri = |c: Pos2, dir: f32| {
            Shape::convex_polygon(
                vec![
                    c + vec2(-u * 0.8 * dir, -u),
                    c + vec2(u * 0.9 * dir, 0.0),
                    c + vec2(-u * 0.8 * dir, u),
                ],
                ink,
                Stroke::NONE,
            )
        };
        match glyph {
            Glyph::Play => {
                v.painter.add(tri(c + vec2(u * 0.1, 0.0), 1.0));
            }
            Glyph::Pause => {
                for dx in [-0.45, 0.45] {
                    v.painter.rect_filled(
                        Rect::from_center_size(c + vec2(dx * u, 0.0), vec2(u * 0.5, u * 2.0)),
                        0.0,
                        ink,
                    );
                }
            }
            Glyph::Stop => {
                v.painter.rect_filled(
                    Rect::from_center_size(c, vec2(u * 1.7, u * 1.7)),
                    1.0 * z,
                    ink,
                );
            }
            Glyph::Home => {
                v.painter.rect_filled(
                    Rect::from_center_size(c + vec2(-u * 0.9, 0.0), vec2(u * 0.35, u * 2.0)),
                    0.0,
                    ink,
                );
                v.painter.add(tri(c + vec2(u * 0.35, 0.0), -1.0));
            }
            Glyph::Cycle => {
                let r = u * 1.05;
                let pts = widgets::arc(c, r, 0.35, std::f32::consts::TAU - 0.35);
                let end = *pts.last().unwrap();
                v.painter.add(Shape::line(pts, Stroke::new(1.6 * z, ink)));
                v.painter.add(Shape::convex_polygon(
                    vec![
                        end + vec2(-u * 0.45, -u * 0.05),
                        end + vec2(u * 0.45, -u * 0.05),
                        end + vec2(0.0, u * 0.55),
                    ],
                    ink,
                    Stroke::NONE,
                ));
            }
        }
        resp
    }

    // -----------------------------------------------------------------------
    // Transport
    // -----------------------------------------------------------------------

    fn transport(&self, view: &mut View) {
        let (v, p, z) = (self.v, self.p, self.z());
        let [y0, y1] = TRANSPORT_Y;
        let bw = 30.0;
        let mut x = PAD;
        let mut button = |w: f32| {
            let r = v.r(x, y0, x + w, y1);
            x += w + 4.0;
            r
        };
        let state = p.viz[viz::STATE].get() as usize;
        if self
            .icon(
                "home",
                button(bw),
                Glyph::Home,
                false,
                self.accent,
                "Back to the start (to the cycle's start with CYCLE)",
            )
            .clicked()
        {
            let to = if st::flag(p, data::LOOP) {
                st::region(p).map_or(0.0, |r| r.0)
            } else {
                0.0
            };
            st::request(p, ask::SEEK, to as f32);
        }
        let play_rect = button(bw);
        if self.playing {
            if self
                .icon(
                    "pause",
                    play_rect,
                    Glyph::Pause,
                    true,
                    theme::METER_GREEN,
                    "Pause: the playhead stays where it is",
                )
                .clicked()
            {
                st::request(p, ask::PAUSE, 0.0);
            }
        } else if self
            .icon(
                "play",
                play_rect,
                Glyph::Play,
                state == state::PAUSED,
                theme::METER_YELLOW,
                "Play (with SYNC, while the board plays, at the board's position)",
            )
            .clicked()
        {
            st::request(p, ask::PLAY, 0.0);
        }
        if self
            .icon(
                "stop",
                button(bw),
                Glyph::Stop,
                false,
                self.accent,
                "Stop, back to the start (or to the cycle's start)",
            )
            .clicked()
        {
            st::request(p, ask::STOP, 0.0);
        }
        let cycle = st::flag(p, data::LOOP);
        if self
            .icon(
                "cycle",
                button(bw),
                Glyph::Cycle,
                cycle,
                CYCLE,
                "CYCLE: loop the region drawn on the ruler",
            )
            .clicked()
        {
            p.data[data::LOOP].set(if cycle { 0.0 } else { 1.0 });
        }
        x += 6.0;
        let toggles = [
            (
                "SYNC",
                data::SYNC,
                "Follow the board: its Start plays the stems from its position, its Stop stops them",
            ),
            (
                "SNAP",
                data::SNAP,
                "Edits land on the beat (hold Shift for free)",
            ),
            (
                "FOLLOW",
                data::FOLLOW,
                "The view pages along with the playhead",
            ),
        ];
        for (label, k, tip) in toggles {
            let w = if label == "FOLLOW" { 50.0 } else { 40.0 };
            let r = v.r(x, y0 + 2.0, x + w, y1 - 2.0);
            x += w + 4.0;
            let on = st::flag(p, k);
            if self.chip(label, r, label, on, self.accent, tip).clicked() {
                p.data[k].set(if on { 0.0 } else { 1.0 });
            }
        }

        // The position: an LCD.
        x += 6.0;
        let lcd = v.r(x, y0, x + 190.0, y1);
        v.painter.rect_filled(lcd, 3.0 * z, theme::INSET);
        v.painter.rect_stroke(
            lcd,
            3.0 * z,
            Stroke::new(1.0 * z, theme::CONTROL),
            StrokeKind::Inside,
        );
        let mid = (y0 + y1) * 0.5;
        v.text(
            x + 10.0,
            mid,
            Align2::LEFT_CENTER,
            bars(self.pos, v.tempo),
            v.mono(11.0),
            theme::TEXT,
        );
        v.text(
            x + 182.0,
            mid,
            Align2::RIGHT_CENTER,
            clock(self.pos),
            v.mono(9.0),
            theme::TEXT_DIM,
        );
        let label = match state {
            state::PLAYING => ("PLAY", theme::METER_GREEN),
            state::PAUSED => ("PAUSE", theme::METER_YELLOW),
            _ => ("STOP", theme::TEXT_FAINT),
        };
        x += 198.0;
        v.text(
            x,
            mid - 5.0,
            Align2::LEFT_CENTER,
            label.0,
            theme::strong(7.5 * z),
            label.1,
        );
        v.text(
            x,
            mid + 6.0,
            Align2::LEFT_CENTER,
            format!("{:.1} BPM", v.tempo),
            v.mono(7.0),
            theme::TEXT_FAINT,
        );
        x += 52.0;

        // The selected track's tempo.
        let sel = self.selected();
        let beat = sel.and_then(|t| self.lanes[t].clip.as_ref()?.beat);
        let col = sel.map_or(theme::TEXT_FAINT, |t| track_color(p, t));
        let (big, small) = match (sel, beat) {
            (Some(_), Some(b)) => (
                format!("{:.1}", b.bpm),
                if b.confidence < UNSURE {
                    "BPM · unsure".to_owned()
                } else {
                    "BPM detected".to_owned()
                },
            ),
            (Some(_), None) => ("—".to_owned(), "no steady beat".to_owned()),
            (None, _) => ("—".to_owned(), "select a track".to_owned()),
        };
        v.text(
            x,
            mid - 4.0,
            Align2::LEFT_CENTER,
            big,
            theme::strong(11.0 * z),
            col,
        );
        v.text(
            x,
            mid + 8.0,
            Align2::LEFT_CENTER,
            small,
            v.font(6.5),
            theme::TEXT_FAINT,
        );
        x += 70.0;
        let r = v.r(x, y0 + 1.0, x + 54.0, mid - 1.0);
        if self
            .small(
                "tempo",
                r,
                "→ TEMPO",
                false,
                self.accent,
                "Set the board's tempo to the selected track's",
            )
            .clicked()
        {
            match beat {
                Some(b) => {
                    let bpm = b.bpm.clamp(
                        crate::audio::params::TEMPO_RANGE.0,
                        crate::audio::params::TEMPO_RANGE.1,
                    );
                    v.ui.data_mut(|d| d.insert_temp(Id::unique(TEMPO_REQUEST), bpm));
                    self.notify(view, format!("Board tempo set to {bpm:.1} BPM"), false);
                }
                None => self.notify(view, "No tempo detected on the selected track", true),
            }
        }
        let r = v.r(x, mid + 1.0, x + 54.0, y1 - 1.0);
        if self
            .small(
                "align",
                r,
                "ALIGN",
                false,
                self.accent,
                "Move the selected track so its first beat falls on bar 1",
            )
            .clicked()
        {
            match (sel, beat) {
                (Some(t), Some(b)) => {
                    st::set(p, t, data::OFFSET, -b.first);
                    self.notify(
                        view,
                        format!("{}: first beat on bar 1", self.lanes[t].name),
                        false,
                    );
                }
                _ => self.notify(view, "No beat detected on the selected track", true),
            }
        }

        // LEVEL.
        let spec = st::spec(LEVEL);
        let cx = W - PAD - 64.0;
        let r = 9.0;
        let mut norm = spec.to_norm(p.get(LEVEL));
        let resp = widgets::knob(
            v.ui,
            v.painter,
            self.uid("level"),
            v.p(cx, mid),
            r * z,
            &mut norm,
            spec.to_norm(spec.default),
            false,
            self.accent,
            z,
        )
        .on_hover_text("The node's output level");
        v.hit(resp.rect, ParamRef::Module(LEVEL));
        if resp.dragged() || resp.double_clicked() {
            p.set(LEVEL, spec.denorm(norm));
        }
        v.text(
            cx - 14.0,
            mid,
            Align2::RIGHT_CENTER,
            "LEVEL",
            v.font(7.0),
            theme::TEXT_FAINT,
        );
    }

    /// The corner over the headers: ADD and the zoom.
    fn corner(&self, view: &mut View) {
        let (v, p) = (self.v, self.p);
        let [y0, y1] = RULER_Y;
        // SPLIT: the selected track into stems (its progress while it runs).
        let job = st::split::job(p).map(|j| j.status());
        let running = job.as_ref().filter(|s| s.running());
        let label = match running {
            Some(s) => format!("{:.0}%", s.progress() * 100.0),
            None => "SPLIT".to_owned(),
        };
        if self
            .chip(
                "split",
                v.r(PAD + 48.0, y0 + 1.0, PAD + 84.0, y1 - 1.0),
                &label,
                running.is_some(),
                self.accent,
                "Split the selected track into stems (vocals, drums, bass, guitar, keys, other), on this computer",
            )
            .clicked()
        {
            match (running, self.selected()) {
                (Some(_), _) => view.split.open = true,
                (None, Some(t)) => view.split.open_on(t, TRACKS - self.n()),
                (None, None) => self.notify(view, "Select a track to split", true),
            }
        }
        if self.n() < TRACKS
            && self
                .chip(
                    "add",
                    v.r(PAD, y0 + 1.0, PAD + 44.0, y1 - 1.0),
                    "+ ADD",
                    false,
                    self.accent,
                    "Add tracks: WAV, AIFF or MP3 files, mono or stereo",
                )
                .clicked()
        {
            self.pick_files(view);
        }
        let mut x = PAD + HEAD_W - 6.0 - 3.0 * 26.0 - 8.0;
        let zoom = |f: f64| {
            let span = (self.span * f).clamp(0.5, self.length * 1.04);
            // Keep the playhead (or the middle) where it is.
            let anchor = if self.pos >= self.scroll && self.pos <= self.scroll + self.span {
                self.pos
            } else {
                self.scroll + self.span * 0.5
            };
            let k = (anchor - self.scroll) / self.span;
            let scroll = (anchor - k * span).clamp(0.0, (self.length * 1.04 - span).max(0.0));
            p.data[data::ZOOM].set(span as f32);
            p.data[data::SCROLL].set(scroll as f32);
        };
        for (label, tip, f) in [
            ("−", "Zoom out", Some(1.5)),
            ("+", "Zoom in", Some(1.0 / 1.5)),
            ("FIT", "Show the whole timeline", None),
        ] {
            let r = v.r(x, y0 + 3.0, x + 24.0, y1 - 3.0);
            x += 26.0;
            if self
                .small(label, r, label, false, self.accent, tip)
                .clicked()
            {
                match f {
                    Some(f) => zoom(f),
                    None => {
                        p.data[data::ZOOM].set(0.0);
                        p.data[data::SCROLL].set(0.0);
                    }
                }
            }
        }
    }

    fn pick_files(&self, view: &mut View) {
        let picked = rfd::FileDialog::new()
            .set_title("Add tracks")
            .add_filter("Audio", &["wav", "wave", "aif", "aiff", "aifc", "mp3"])
            .pick_files();
        if let Some(files) = picked {
            let paths: Vec<String> = files
                .iter()
                .map(|f| f.to_string_lossy().into_owned())
                .collect();
            self.add(view, &paths);
        }
    }

    fn add(&self, view: &mut View, paths: &[String]) {
        let before = self.n();
        let (added, errors) = st::add_files(self.p, paths);
        if added > 0 {
            self.p.data[data::SELECTED].set(before as f32);
        }
        match (added, errors.first()) {
            (_, Some(e)) => self.notify(view, format!("Could not add {e}"), true),
            (1, None) => self.notify(view, "Loading 1 track…", false),
            (n, None) => self.notify(view, format!("Loading {n} tracks…"), false),
        }
    }

    /// Audio files dropped on the node become tracks.
    fn drops(&self, view: &mut View) {
        let v = self.v;
        let node = v.r(0.0, 0.0, W, lanes_bottom(self.n()));
        let (hovering, dropped, pointer) = v.ui.input(|i| {
            (
                !i.raw.hovered_files.is_empty(),
                i.raw.dropped_files.clone(),
                i.pointer.hover_pos(),
            )
        });
        let over = pointer.is_some_and(|q| node.contains(q));
        if hovering && over {
            v.painter.rect_stroke(
                node.shrink(2.0 * self.z()),
                6.0 * self.z(),
                Stroke::new(2.0 * self.z(), self.accent),
                StrokeKind::Inside,
            );
        }
        if over && !dropped.is_empty() {
            let paths: Vec<String> = dropped
                .iter()
                .map(|f| f.path())
                .filter(|p| is_audio_path(p))
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            if !paths.is_empty() {
                self.add(view, &paths);
            }
        }
    }

    // -----------------------------------------------------------------------
    // Ruler and cycle
    // -----------------------------------------------------------------------

    fn ruler(&self, view: &mut View) {
        let (v, p, z) = (self.v, self.p, self.z());
        let [y0, y1] = RULER_Y;
        let rect = self.area(y0, y1);
        v.painter.rect_filled(rect, 2.0 * z, theme::INSET);
        let paint = self.clipped(rect);
        self.grid(&paint, y0, y1, true);

        // The cycle.
        let cycle_on = st::flag(p, data::LOOP);
        let strip = self.area(y0, CYCLE_SPLIT);
        if let Some((a, b)) = st::region(p) {
            let r = Rect::from_x_y_ranges(self.x_of(a)..=self.x_of(b), strip.y_range())
                .shrink2(vec2(0.0, 1.0 * z));
            let c = if cycle_on { CYCLE } else { theme::TEXT_FAINT };
            paint.rect_filled(r, 2.0 * z, alpha(c, if cycle_on { 0.85 } else { 0.35 }));
        }

        // Pointer: the cycle strip above, the playhead below.
        let resp =
            v.ui.interact(rect, self.uid("ruler"), Sense::click_and_drag());
        let hover_t = resp.hover_pos().map(|q| (q, self.t_of(q.x)));
        let on_strip = |q: Pos2| q.y < v.p(0.0, CYCLE_SPLIT).y;
        let edge_at = |q: Pos2| -> Option<u8> {
            let (a, b) = st::region(p)?;
            let (xa, xb) = (self.x_of(a), self.x_of(b));
            let grab = 5.0 * z;
            if (q.x - xa).abs() < grab {
                Some(0)
            } else if (q.x - xb).abs() < grab {
                Some(1)
            } else if q.x > xa && q.x < xb {
                Some(2)
            } else {
                None
            }
        };
        if let Some((q, _)) = hover_t {
            let icon = if on_strip(q) {
                match edge_at(q) {
                    Some(0 | 1) => CursorIcon::ResizeHorizontal,
                    Some(_) => CursorIcon::Grab,
                    None => CursorIcon::Crosshair,
                }
            } else {
                CursorIcon::PointingHand
            };
            v.ui.ctx().set_cursor_icon(icon);
        }
        if resp.drag_started()
            && let Some(q) = resp.interact_pointer_pos()
        {
            let t = self.t_of(q.x).max(0.0);
            view.drag = Some(if on_strip(q) {
                match (edge_at(q), st::region(p)) {
                    (Some(edge), Some((a, b))) => Drag::Region {
                        edge,
                        a,
                        b,
                        from: t,
                    },
                    _ => Drag::NewRegion(self.snap(t)),
                }
            } else {
                Drag::Scrub
            });
        }
        if resp.dragged()
            && let Some(q) = resp.interact_pointer_pos()
        {
            let t = self.t_of(q.x).max(0.0);
            match view.drag {
                Some(Drag::NewRegion(a)) => {
                    let b = self.snap(t);
                    let (lo, hi) = if b < a { (b, a) } else { (a, b) };
                    p.data[data::START].set(lo as f32);
                    p.data[data::END].set(hi as f32);
                    if hi > lo + 1e-3 {
                        p.data[data::LOOP].set(1.0);
                    }
                }
                Some(Drag::Region { edge, a, b, from }) => {
                    let d = t - from;
                    let (na, nb) = match edge {
                        0 => (self.snap(a + d).min(b - 0.01), b),
                        1 => (a, self.snap(b + d).max(a + 0.01)),
                        _ => {
                            let na = self.snap(a + d).max(0.0);
                            (na, na + (b - a))
                        }
                    };
                    p.data[data::START].set(na.max(0.0) as f32);
                    p.data[data::END].set(nb as f32);
                }
                Some(Drag::Scrub) => st::request(p, ask::SEEK, t as f32),
                _ => {}
            }
        }
        if resp.drag_stopped() {
            view.drag = None;
        }
        if resp.clicked()
            && let Some(q) = resp.interact_pointer_pos()
        {
            if on_strip(q) {
                if st::region(p).is_some() {
                    p.data[data::LOOP].set(if cycle_on { 0.0 } else { 1.0 });
                }
            } else {
                st::request(p, ask::SEEK, self.t_of(q.x).max(0.0) as f32);
            }
        }
        let tip = "Upper half: drag to draw the cycle region, drag its edges or body to change it, click it for CYCLE on/off · lower half: click or drag to move the playhead";
        resp.on_hover_text(tip);
    }

    // -----------------------------------------------------------------------
    // Scene slices
    // -----------------------------------------------------------------------

    /// The first scene of the song without a slice (0: none).
    fn free_scene(&self) -> u32 {
        self.scenes
            .list
            .iter()
            .find(|s| st::slice_for(self.p, s.id).is_none())
            .map_or(0, |s| s.id)
    }

    fn slices(&self, view: &mut View) {
        let (v, p, z) = (self.v, self.p, self.z());
        let [y0, y1] = SLICES_Y;
        let ym = (y0 + y1) * 0.5;
        let rect = self.area(y0, y1);
        v.painter.rect_filled(rect, 2.0 * z, theme::INSET);
        let paint = self.clipped(rect);
        self.grid(&paint, y0, y1, false);

        // On the left: the scene followed, and FREE.
        let following = p.viz[viz::SCENE].get().max(0.0) as u32;
        let active = p.viz[viz::SLICE].get();
        let blink = (self.now * 3.0).fract() < 0.5;
        if following > 0 {
            let info = self.scenes.get(following);
            let name = info.map_or_else(|| "scene".to_owned(), |s| s.name.clone());
            let what = if active < 0.0 { " · silent" } else { "" };
            let ink = info.map_or(theme::TEXT, |s| s.color);
            v.painter.circle_filled(v.p(PAD + 3.0, ym), 3.0 * z, ink);
            v.text(
                PAD + 10.0,
                ym,
                Align2::LEFT_CENTER,
                format!("{}{what}", clip_text(&name, 14)),
                v.font(7.5),
                ink,
            );
            let r = v.r(X0 - 8.0 - 34.0, y0 + 3.0, X0 - 8.0, y1 - 3.0);
            if self
                .small(
                    "free",
                    r,
                    "FREE",
                    false,
                    self.accent,
                    "Stop following the song's scene: play the timeline as set (the next scene recalled takes the node again)",
                )
                .clicked()
            {
                st::request(p, ask::FREE, 0.0);
            }
        } else {
            v.text(
                PAD,
                ym,
                Align2::LEFT_CENTER,
                "SCENE SLICES",
                v.font(7.0),
                theme::TEXT_FAINT,
            );
        }

        // The slices, in their scene's colour.
        let list: Vec<(usize, st::Slice)> = st::slices(p).collect();
        for &(k, s) in &list {
            let info = self.scenes.get(s.scene);
            let col = info.map_or(theme::TEXT_FAINT, |i| i.color);
            let r = Rect::from_x_y_ranges(self.x_of(s.start)..=self.x_of(s.end), rect.y_range())
                .shrink2(vec2(0.5 * z, 1.5 * z));
            let on = active > 0.0 && active as usize == k + 1;
            paint.rect_filled(r, 2.5 * z, alpha(col, if on { 0.95 } else { 0.4 }));
            let coming = info.is_some_and(|i| self.scenes.coming == Some(i.id));
            if on {
                paint.rect_stroke(r, 2.5 * z, Stroke::new(1.4 * z, PLAYHEAD), StrokeKind::Inside);
            } else if coming && blink {
                paint.rect_stroke(r, 2.5 * z, Stroke::new(1.4 * z, col), StrokeKind::Inside);
            } else if info.is_none() {
                paint.rect_stroke(r, 2.5 * z, Stroke::new(1.0 * z, theme::TEXT_FAINT), StrokeKind::Inside);
            }
            if r.width() > 16.0 * z && 7.0 * z >= audioboard_ui::view::MIN_TEXT {
                let label = info.map_or("no scene", |i| i.name.as_str());
                self.clipped(r.intersect(rect)).text(
                    pos2(r.left() + 4.0 * z, r.center().y),
                    Align2::LEFT_CENTER,
                    label,
                    theme::font(7.0 * z),
                    if on { theme::INSET } else { theme::TEXT },
                );
            }
        }

        // Pointer.
        let resp =
            v.ui.interact(rect, self.uid("slices"), Sense::click_and_drag());
        let grab = 5.0 * z;
        let hit = |q: Pos2| -> Option<(usize, st::Slice, u8)> {
            list.iter().rev().find_map(|&(k, s)| {
                let (xa, xb) = (self.x_of(s.start), self.x_of(s.end));
                if (q.x - xa).abs() < grab {
                    Some((k, s, 0))
                } else if (q.x - xb).abs() < grab {
                    Some((k, s, 1))
                } else if q.x > xa && q.x < xb {
                    Some((k, s, 2))
                } else {
                    None
                }
            })
        };
        if let Some(q) = resp.hover_pos() {
            let icon = match hit(q) {
                Some((.., 0 | 1)) => CursorIcon::ResizeHorizontal,
                Some(_) => CursorIcon::Grab,
                None => CursorIcon::Crosshair,
            };
            v.ui.ctx().set_cursor_icon(icon);
        }
        if resp.drag_started()
            && let Some(q) = resp.interact_pointer_pos()
        {
            let t = self.t_of(q.x).max(0.0);
            view.drag = Some(match hit(q) {
                Some((k, s, edge)) => Drag::Slice {
                    k,
                    edge,
                    a: s.start,
                    b: s.end,
                    from: t,
                },
                None => Drag::NewSlice {
                    from: self.snap(t),
                    k: None,
                },
            });
        }
        if resp.dragged()
            && let Some(q) = resp.interact_pointer_pos()
        {
            let t = self.t_of(q.x).max(0.0);
            match view.drag {
                Some(Drag::NewSlice { from, k }) => {
                    let b = self.snap(t);
                    let (lo, hi) = if b < from { (b, from) } else { (from, b) };
                    if hi > lo + 1e-3 {
                        match k {
                            Some(k) => {
                                if let Some(s) = st::slice(p, k) {
                                    st::set_slice(p, k, st::Slice { start: lo, end: hi, ..s });
                                }
                            }
                            None => {
                                let s = st::Slice {
                                    start: lo,
                                    end: hi,
                                    scene: self.free_scene(),
                                };
                                match st::add_slice(p, s) {
                                    Some(k) => {
                                        view.drag = Some(Drag::NewSlice { from, k: Some(k) })
                                    }
                                    None => {
                                        view.drag = None;
                                        self.notify(
                                            view,
                                            format!("A node holds up to {} slices", st::SLICES),
                                            true,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                Some(Drag::Slice { k, edge, a, b, from }) => {
                    let d = t - from;
                    let (na, nb) = match edge {
                        0 => (self.snap(a + d).min(b - 0.01), b),
                        1 => (a, self.snap(b + d).max(a + 0.01)),
                        _ => {
                            let na = self.snap(a + d).max(0.0);
                            (na, na + (b - a))
                        }
                    };
                    if let Some(s) = st::slice(p, k) {
                        st::set_slice(p, k, st::Slice { start: na.max(0.0), end: nb, ..s });
                    }
                }
                _ => {}
            }
        }
        if resp.drag_stopped() {
            if let Some(Drag::NewSlice { k: Some(k), .. }) = view.drag
                && let Some(s) = st::slice(p, k)
            {
                let what = match self.scenes.get(s.scene) {
                    Some(i) => format!("New slice: it plays in scene {}", i.name),
                    None if self.scenes.list.is_empty() => {
                        "New slice: make scenes in the song (S), then right-click it to pick one".to_owned()
                    }
                    None => "New slice: right-click it to pick its scene".to_owned(),
                };
                self.notify(view, what, false);
            }
            view.drag = None;
        }
        if resp.clicked()
            && let Some(q) = resp.interact_pointer_pos()
            && let Some((_, s, _)) = hit(q)
        {
            match self.scenes.get(s.scene) {
                Some(i) => {
                    let id = i.id;
                    v.ui.data_mut(|d| d.insert_temp(Id::unique(SCENE_REQUEST), id));
                }
                None => self.notify(view, "Right-click the slice to pick its scene", false),
            }
        }
        if resp.secondary_clicked() {
            view.menu = resp
                .interact_pointer_pos()
                .and_then(&hit)
                .map(|h| h.0);
        }
        let menu = view.menu;
        egui::Popup::context_menu(&resp).show(|ui| self.slice_menu(ui, menu));
        // Del (or Backspace) deletes the slice under the pointer.
        if let Some(q) = resp.hover_pos()
            && let Some((k, ..)) = hit(q)
            && view.drag.is_none()
            && v.ui.memory(|m| m.focused().is_none())
            && v.ui.input_mut(|i| {
                i.consume_key(egui::Modifiers::NONE, egui::Key::Delete)
                    || i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)
            })
        {
            st::remove_slice(p, k);
        }
        // The pointer over the strip (also over the chips on top of it).
        let hovered = v
            .ui
            .input(|i| i.pointer.hover_pos())
            .filter(|&q| resp.contains_pointer() && rect.contains(q));
        resp.on_hover_text(
            "Scene slices: drag to cut one, drag its edges or body to change it · click a slice to recall its scene · its ▾ (or right-click): its scene, cycle, delete · × or Del deletes it",
        );

        // On each slice: its scene's ▾ (move it to another scene) and, under
        // the pointer, × (delete it). Clicks only: drags go on to the strip.
        let font = theme::font(7.0 * z);
        if font.size < audioboard_ui::view::MIN_TEXT {
            return;
        }
        for &(k, s) in &list {
            let r = Rect::from_x_y_ranges(self.x_of(s.start)..=self.x_of(s.end), rect.y_range())
                .shrink2(vec2(0.5 * z, 1.5 * z))
                .intersect(rect);
            if r.width() < 30.0 * z {
                continue;
            }
            let under = hovered.is_some_and(|q| r.contains(q));
            let close = Rect::from_center_size(
                pos2(r.right() - 6.0 * z, r.center().y),
                vec2(10.0 * z, r.height()),
            );
            if under {
                let x = v.ui.interact(close, self.uid(("slice-x", k)), Sense::click());
                let ink = if x.hovered() { theme::TEXT } else { theme::TEXT_DIM };
                let c = close.center();
                let d = 2.5 * z;
                for (a, b) in [(vec2(-d, -d), vec2(d, d)), (vec2(-d, d), vec2(d, -d))] {
                    paint.line_segment([c + a, c + b], Stroke::new(1.2 * z, ink));
                }
                if x.on_hover_text("Delete the slice (Del)").clicked() {
                    st::remove_slice(p, k);
                    continue;
                }
            }
            // The ▾ after the scene's name opens the slice's menu.
            let name = self.scenes.get(s.scene).map_or("no scene", |i| i.name.as_str());
            let w = v.ui.fonts_mut(|f| {
                f.layout_no_wrap(name.to_owned(), font.clone(), theme::TEXT).size().x
            });
            let x0 = (r.left() + 4.0 * z + w + 2.0 * z).min(r.right() - 22.0 * z);
            let chip = Rect::from_x_y_ranges(r.left()..=x0 + 9.0 * z, r.y_range());
            let on = p.viz[viz::SLICE].get() as i64 == k as i64 + 1;
            paint.text(
                pos2(x0, r.center().y),
                Align2::LEFT_CENTER,
                "▾",
                font.clone(),
                if on { theme::INSET } else { theme::TEXT_DIM },
            );
            let pick = v.ui.interact(chip, self.uid(("slice-scene", k)), Sense::click());
            egui::Popup::menu(&pick)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| self.slice_menu(ui, Some(k)));
            pick.on_hover_text("Its scene: move it to another scene, cycle on it, delete it");
        }
    }

    fn slice_menu(&self, ui: &mut egui::Ui, k: Option<usize>) {
        use super::canvas::menu_item;
        let p = self.p;
        let Some((k, s)) = k.and_then(|k| st::slice(p, k).map(|s| (k, s))) else {
            match st::region(p) {
                Some((a, b)) => {
                    if menu_item(ui, "New slice from the cycle region", "") {
                        let s = st::Slice {
                            start: a,
                            end: b,
                            scene: self.free_scene(),
                        };
                        st::add_slice(p, s);
                        ui.close();
                    }
                }
                None => {
                    ui.label(
                        egui::RichText::new("Drag on the strip to cut a slice")
                            .color(theme::TEXT_DIM)
                            .size(11.0),
                    );
                }
            }
            if p.viz[viz::SCENE].get() > 0.0 && menu_item(ui, "Stop following the scene", "FREE") {
                st::request(p, ask::FREE, 0.0);
                ui.close();
            }
            if st::slices(p).next().is_some() && menu_item(ui, "Delete all slices", "") {
                st::clear_slices(p);
                ui.close();
            }
            return;
        };
        ui.label(
            egui::RichText::new(format!("Slice {} · {} – {}", k + 1, clock(s.start), clock(s.end)))
                .size(10.5)
                .color(theme::ACCENT),
        );
        if self.scenes.list.is_empty() {
            ui.label(
                egui::RichText::new("No scenes yet: make them in the song (S)")
                    .color(theme::TEXT_DIM)
                    .size(11.0),
            );
        }
        for info in &self.scenes.list {
            let mark = if s.scene == info.id { "now" } else { "" };
            // A scene that has a slice already swaps it with this one.
            let other = st::slice_for(p, info.id).filter(|&(j, _)| j != k);
            let mark = if mark.is_empty() && other.is_some() { "swap" } else { mark };
            if menu_item(ui, &format!("Plays in {}", info.name), mark) {
                st::reassign(p, k, info.id);
                ui.close();
            }
        }
        if s.scene != 0 && menu_item(ui, "No scene", "") {
            st::reassign(p, k, 0);
            ui.close();
        }
        ui.separator();
        if menu_item(ui, "Cycle on this slice", "") {
            p.data[data::START].set(s.start as f32);
            p.data[data::END].set(s.end as f32);
            p.data[data::LOOP].set(1.0);
            ui.close();
        }
        if menu_item(ui, "Delete the slice", "Del") {
            st::remove_slice(p, k);
            ui.close();
        }
    }

    /// Bar and beat lines over `y0..y1`, with the bar numbers on the ruler.
    fn grid(&self, paint: &Painter, y0: f32, y1: f32, numbers: bool) {
        let (v, z) = (self.v, self.z());
        let beat = self.beat();
        let px_beat = (self.x_of(beat) - self.x_of(0.0)).max(1e-3);
        // Bars per label so labels sit ~40 px apart.
        let mut every = 1usize;
        while px_beat * 4.0 * every as f32 / z.max(0.1) < 34.0 && every < 4096 {
            every *= 2;
        }
        let first = (self.scroll / beat).floor().max(0.0) as i64;
        let last = ((self.scroll + self.span) / beat).ceil() as i64;
        let (ya, yb) = (v.p(0.0, y0).y, v.p(0.0, y1).y);
        for k in first..=last {
            let x = self.x_of(k as f64 * beat);
            let is_bar = k % 4 == 0;
            let bar = k / 4;
            if is_bar && (bar as usize).is_multiple_of(every) {
                paint.line_segment(
                    [
                        pos2(x, if numbers { ya + (yb - ya) * 0.45 } else { ya }),
                        pos2(x, yb),
                    ],
                    Stroke::new(
                        1.0 * z,
                        if numbers {
                            theme::TEXT_FAINT
                        } else {
                            theme::GRID_MAJOR
                        },
                    ),
                );
                if numbers && 7.5 * z >= audioboard_ui::view::MIN_TEXT {
                    paint.text(
                        pos2(x + 3.0 * z, ya + (yb - ya) * 0.72),
                        Align2::LEFT_CENTER,
                        (bar + 1).to_string(),
                        theme::mono(7.5 * z),
                        theme::TEXT_DIM,
                    );
                }
            } else if every == 1 && px_beat > 6.0 * z {
                let top = if numbers { ya + (yb - ya) * 0.8 } else { ya };
                paint.line_segment(
                    [pos2(x, top), pos2(x, yb)],
                    Stroke::new(
                        1.0 * z,
                        if numbers {
                            theme::CONTROL
                        } else {
                            theme::GRID_MINOR
                        },
                    ),
                );
            }
        }
    }

    // -----------------------------------------------------------------------
    // Tracks
    // -----------------------------------------------------------------------

    fn lane_y(&self, t: usize) -> f32 {
        LANES_Y + t as f32 * (LANE_H + LANE_GAP)
    }

    fn tracks(&self, view: &mut View) {
        let (v, p, z) = (self.v, self.p, self.z());
        let n = self.n();
        let bottom = lanes_bottom(n) - LANE_GAP;
        let all = self.area(LANES_Y, bottom);
        v.painter.rect_filled(all, 2.0 * z, theme::INSET);
        let paint = self.clipped(all);
        self.grid(&paint, LANES_Y, bottom, false);
        // The cycle, across the lanes.
        if st::flag(p, data::LOOP)
            && let Some((a, b)) = st::region(p)
        {
            let r = Rect::from_x_y_ranges(self.x_of(a)..=self.x_of(b), all.y_range());
            paint.rect_filled(r, 0.0, alpha(CYCLE, 0.05));
            for x in [r.left(), r.right()] {
                paint.line_segment(
                    [pos2(x, r.top()), pos2(x, r.bottom())],
                    Stroke::new(1.0 * z, alpha(CYCLE, 0.45)),
                );
            }
        }

        let solo = (0..n).any(|t| st::get(p, t, data::SOLO) > 0.5);
        let mut remove = None;
        for t in 0..n {
            if self.header(view, t, solo) {
                remove = Some(t);
            }
            self.lane(view, &paint, t, solo);
            self.split_overlay(view, t);
        }
        if n < TRACKS {
            self.add_lane(view, n);
        }
        if let Some(t) = remove {
            let name = self.lanes[t].name.clone();
            st::remove(p, t);
            self.notify(view, format!("{name} taken away"), false);
        }
    }

    /// Track `t`'s header; true when × was clicked.
    fn header(&self, view: &mut View, t: usize, solo: bool) -> bool {
        let (v, p, z) = (self.v, self.p, self.z());
        let lane = &self.lanes[t];
        let y = self.lane_y(t);
        let col = track_color(p, t);
        let selected = self.selected() == Some(t);
        let rect = v.r(PAD, y, PAD + HEAD_W - 6.0, y + LANE_H);
        // Click to select (under the controls).
        let resp = v.ui.interact(rect, self.uid(("head", t)), Sense::click());
        if resp.clicked() || resp.secondary_clicked() {
            p.data[data::SELECTED].set(t as f32);
        }
        egui::Popup::context_menu(&resp).show(|ui| self.track_menu(ui, view, t));
        v.painter.rect_filled(
            rect,
            3.0 * z,
            if selected {
                theme::mix(theme::NODE_BODY, col, 0.16)
            } else {
                theme::NODE_HEADER
            },
        );
        if selected {
            v.painter.rect_stroke(
                rect,
                3.0 * z,
                Stroke::new(1.0 * z, alpha(col, 0.7)),
                StrokeKind::Inside,
            );
        }
        // The swatch: click for the next colour.
        let sw = v.r(PAD, y, PAD + 7.0, y + LANE_H);
        let sresp =
            v.ui.interact(sw, self.uid(("swatch", t)), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Click for the track's next colour");
        if sresp.clicked() {
            let c = (st::get(p, t, data::COLOR) as usize + 1) % PALETTE_SIZE;
            st::set(p, t, data::COLOR, c as f32);
        }
        v.painter.rect_filled(sw, 2.0 * z, col);

        let x = PAD + 13.0;
        v.text(
            x,
            y + 10.0,
            Align2::LEFT_CENTER,
            format!("{}", t + 1),
            theme::strong(8.0 * z),
            col,
        );
        v.text(
            x + 12.0,
            y + 10.0,
            Align2::LEFT_CENTER,
            clip_text(&lane.name, 20),
            theme::strong(8.5 * z),
            if lane.clip.is_some() {
                theme::TEXT
            } else if lane.loading {
                theme::TEXT_DIM
            } else {
                RED
            },
        );
        let info = match &lane.clip {
            Some(c) => {
                let bpm = match c.beat {
                    Some(b) if b.confidence >= UNSURE => format!(" · {} BPM", bpm_text(b.bpm)),
                    Some(b) => format!(" · {}? BPM", bpm_text(b.bpm)),
                    None => String::new(),
                };
                let cut = if c.trimmed { " · cut" } else { "" };
                format!(
                    "{} · {}k · {}{bpm}{cut}",
                    if c.stereo() { "stereo" } else { "mono" },
                    bpm_text(c.rate / 1000.0),
                    clock(c.seconds())
                        .trim_end_matches(|ch: char| ch != '.')
                        .trim_end_matches('.'),
                )
            }
            None if lane.loading => "loading…".to_owned(),
            None => lane.error.clone().unwrap_or_else(|| "missing".to_owned()),
        };
        let info_rect = v.text(
            x,
            y + 22.0,
            Align2::LEFT_CENTER,
            clip_text(&info, 42),
            v.font(6.5),
            theme::TEXT_FAINT,
        );
        v.ui.interact(info_rect, self.uid(("path", t)), Sense::hover())
            .on_hover_text(&lane.path);

        // × (top right).
        let close = v.r(PAD + HEAD_W - 24.0, y + 4.0, PAD + HEAD_W - 12.0, y + 16.0);
        let closed = self
            .small(
                &format!("x{t}"),
                close,
                "×",
                false,
                theme::MUTE,
                "Take the track away",
            )
            .clicked();

        // M, S, fader, pan, meter.
        let ry = [y + 32.0, y + 48.0];
        let muted = st::get(p, t, data::MUTE) > 0.5;
        let soloed = st::get(p, t, data::SOLO) > 0.5;
        let alt = v.ui.input(|i| i.modifiers.alt);
        if self
            .small(
                &format!("m{t}"),
                v.r(x, ry[0], x + 15.0, ry[1]),
                "M",
                muted,
                theme::MUTE,
                "Mute (Alt/Option-click: every track)",
            )
            .clicked()
        {
            st::toggle_mute(p, t, alt);
        }
        if self
            .small(
                &format!("s{t}"),
                v.r(x + 18.0, ry[0], x + 33.0, ry[1]),
                "S",
                soloed,
                theme::SOLO,
                "Solo: soloed tracks are heard alone (Alt/Option-click: this one only)",
            )
            .clicked()
        {
            st::toggle_solo(p, t, alt);
        }
        let heard = !muted && (!solo || soloed);
        let mut pos = st::get(p, t, data::GAIN);
        let fr = v.r(x + 40.0, ry[0], x + 104.0, ry[1]);
        let fresp = widgets::hfader(
            v.ui,
            v.painter,
            self.uid(("fader", t)),
            fr,
            &mut pos,
            col,
            heard,
            z,
        );
        if fresp.dragged() || fresp.double_clicked() {
            st::set(p, t, data::GAIN, pos.clamp(0.0, 1.0));
        }
        let db = crate::audio::params::gain_to_db(crate::audio::params::fader_gain(pos));
        fresp.on_hover_text(format!("Level: {}", crate::audio::params::format_db(db)));
        // Pan.
        let pan = st::get(p, t, data::PAN);
        let mut norm = (pan + 1.0) * 0.5;
        let presp = widgets::knob(
            v.ui,
            v.painter,
            self.uid(("pan", t)),
            v.p(x + 120.0, (ry[0] + ry[1]) * 0.5),
            6.5 * z,
            &mut norm,
            0.5,
            true,
            col,
            z,
        );
        if presp.dragged() || presp.double_clicked() {
            st::set(p, t, data::PAN, norm * 2.0 - 1.0);
        }
        let shown = if pan.abs() < 0.02 {
            "C".to_owned()
        } else if pan < 0.0 {
            format!("L{:.0}", -pan * 100.0)
        } else {
            format!("R{:.0}", pan * 100.0)
        };
        presp.on_hover_text(format!("Pan: {shown}"));
        // Meter.
        let mr = v.r(
            PAD + HEAD_W - 13.0,
            y + 20.0,
            PAD + HEAD_W - 10.0,
            y + LANE_H - 6.0,
        );
        widgets::vmeter(v.painter, mr, &view.meters[t], z);
        closed
    }

    /// Track `t`'s lane: its region and waveform, dragged to move it.
    fn lane(&self, view: &mut View, paint: &Painter, t: usize, solo: bool) {
        let (v, p, z) = (self.v, self.p, self.z());
        let y = self.lane_y(t);
        let lane_rect = self.area(y, y + LANE_H);
        // The lane's background: click to move the playhead.
        let bg =
            v.ui.interact(lane_rect, self.uid(("lane", t)), Sense::click());
        if bg.clicked()
            && let Some(q) = bg.interact_pointer_pos()
        {
            st::request(p, ask::SEEK, self.t_of(q.x).max(0.0) as f32);
            p.data[data::SELECTED].set(t as f32);
        }
        paint.line_segment(
            [
                pos2(lane_rect.left(), lane_rect.bottom() + LANE_GAP * 0.5 * z),
                pos2(lane_rect.right(), lane_rect.bottom() + LANE_GAP * 0.5 * z),
            ],
            Stroke::new(1.0 * z, theme::NODE_BODY),
        );
        let Some(clip) = self.lanes[t].clip.clone() else {
            let (text, col) = if self.lanes[t].loading {
                ("loading…".to_owned(), track_color(p, t))
            } else {
                (
                    format!(
                        "could not read the file: {}",
                        self.lanes[t].error.as_deref().unwrap_or("missing")
                    ),
                    RED,
                )
            };
            v.text(
                X0 + 10.0,
                y + LANE_H * 0.5,
                Align2::LEFT_CENTER,
                text,
                v.font(8.0),
                col,
            );
            return;
        };
        let off = st::offset(p, t);
        let (a, b) = (off, off + clip.seconds());
        let muted = st::get(p, t, data::MUTE) > 0.5;
        let soloed = st::get(p, t, data::SOLO) > 0.5;
        let heard = !muted && (!solo || soloed);
        let col = if heard {
            track_color(p, t)
        } else {
            theme::mix(track_color(p, t), theme::TEXT_FAINT, 0.75)
        };
        let selected = self.selected() == Some(t);
        let r = Rect::from_min_max(
            pos2(self.x_of(a), lane_rect.top() + 2.0 * z),
            pos2(self.x_of(b), lane_rect.bottom() - 2.0 * z),
        );
        // Drag the region along the timeline.
        let visible = r.intersect(lane_rect);
        if visible.width() > 0.0 {
            let resp = v
                .ui
                .interact(visible, self.uid(("clip", t)), Sense::click_and_drag())
                .on_hover_cursor(CursorIcon::Grab)
                .on_hover_text("Drag to move the track along the timeline (Shift: off the beat) · click to select");
            if resp.drag_started()
                && let Some(q) = resp.interact_pointer_pos()
            {
                view.drag = Some(Drag::Clip {
                    t,
                    offset: off,
                    from: self.t_of(q.x),
                });
                p.data[data::SELECTED].set(t as f32);
            }
            if resp.dragged()
                && let (
                    Some(q),
                    Some(Drag::Clip {
                        t: dt,
                        offset,
                        from,
                    }),
                ) = (resp.interact_pointer_pos(), view.drag)
                && dt == t
            {
                let raw = offset + (self.t_of(q.x) - from);
                // Snap the start, but keep a start already off the grid
                // moving by whole beats.
                let snapped = offset + self.snap(raw - offset);
                let lo = -clip.seconds() + 0.05;
                st::set(p, t, data::OFFSET, snapped.max(lo) as f32);
                v.ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            }
            if resp.drag_stopped() {
                view.drag = None;
            }
            if resp.clicked() {
                p.data[data::SELECTED].set(t as f32);
                if let Some(q) = resp.interact_pointer_pos() {
                    st::request(p, ask::SEEK, self.t_of(q.x).max(0.0) as f32);
                }
            }
        }

        // The region: a flat tint, its name bar and outline.
        let tint = if selected { 0.30 } else { 0.20 };
        paint.rect_filled(r, 3.0 * z, alpha(col, tint));
        let name_h = 10.0 * z;
        let name_bar = Rect::from_min_max(r.min, pos2(r.right(), r.top() + name_h));
        paint.rect_filled(
            name_bar,
            3.0 * z,
            alpha(col, if selected { 0.95 } else { 0.75 }),
        );
        paint.rect_stroke(
            r,
            3.0 * z,
            Stroke::new(if selected { 1.6 } else { 1.0 } * z, col),
            StrokeKind::Inside,
        );
        if 7.0 * z >= audioboard_ui::view::MIN_TEXT {
            let at = pos2(
                r.left().max(lane_rect.left()) + 4.0 * z,
                name_bar.center().y,
            );
            paint.text(
                at,
                Align2::LEFT_CENTER,
                &self.lanes[t].name,
                theme::strong(7.0 * z),
                theme::INSET,
            );
        }
        // The waveform: two halves for stereo.
        let wave = Rect::from_min_max(
            pos2(r.left(), name_bar.bottom() + 1.0 * z),
            pos2(r.right(), r.bottom() - 1.0 * z),
        );
        let channels = if clip.stereo() { 2 } else { 1 };
        let h = wave.height() / channels as f32;
        let ink = theme::mix(col, theme::TEXT, 0.25);
        for ch in 0..channels {
            let band = Rect::from_min_max(
                pos2(wave.left(), wave.top() + h * ch as f32),
                pos2(wave.right(), wave.top() + h * (ch + 1) as f32),
            );
            self.waveform(paint, &clip, ch, off, band, lane_rect, ink);
        }
    }

    /// One channel's waveform in `band`, the clip starting at `off`.
    #[allow(clippy::too_many_arguments)]
    fn waveform(
        &self,
        paint: &Painter,
        clip: &st::Clip,
        ch: usize,
        off: f64,
        band: Rect,
        lane: Rect,
        ink: Color32,
    ) {
        let z = self.z();
        let fine = &clip.peaks[ch];
        if fine.is_empty() {
            return;
        }
        let x0 = band.left().max(lane.left()).floor();
        let x1 = band.right().min(lane.right()).ceil();
        if x1 <= x0 {
            return;
        }
        let rate = clip.rate as f64;
        let secs_px = self.span
            / (self.x_of(self.scroll + self.span) - self.x_of(self.scroll)).max(1.0) as f64;
        let frames_px = secs_px * rate;
        let (peaks, per) = if frames_px >= (st::PEAK_FRAMES * st::COARSE) as f64 {
            (&clip.coarse[ch], (st::PEAK_FRAMES * st::COARSE) as f64)
        } else {
            (fine, st::PEAK_FRAMES as f64)
        };
        let cy = band.center().y;
        let half = band.height() * 0.5 * 0.92;
        // One column a screen point (two, zoomed far out).
        let step: f32 = if frames_px < st::PEAK_FRAMES as f64 {
            2.0
        } else {
            1.0
        };
        let mut x = x0;
        let mut mesh = egui::epaint::Mesh::default();
        let line = |xa: f32, lo: f32, hi: f32, mesh: &mut egui::epaint::Mesh| {
            let (ya, yb) = (cy - hi * half, cy - lo * half);
            let r = Rect::from_min_max(
                pos2(xa, ya.min(cy - 0.5)),
                pos2(xa + step.max(1.0), yb.max(cy + 0.5)),
            );
            mesh.add_colored_rect(r, ink);
        };
        while x < x1 {
            let ta = self.t_of(x) - off;
            let tb = self.t_of(x + step) - off;
            if tb > 0.0 && ta < clip.seconds() {
                let ia = ((ta * rate / per).floor().max(0.0)) as usize;
                let ib = ((tb * rate / per).ceil() as usize)
                    .max(ia + 1)
                    .min(peaks.len());
                if ia < ib {
                    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
                    for p in &peaks[ia..ib] {
                        lo = lo.min(p[0]);
                        hi = hi.max(p[1]);
                    }
                    line(x, lo.clamp(-1.0, 1.0), hi.clamp(-1.0, 1.0), &mut mesh);
                }
            }
            x += step;
        }
        paint.add(Shape::mesh(mesh));
        let _ = z;
    }

    /// The row after the last track: click to add files.
    fn add_lane(&self, view: &mut View, n: usize) {
        let (v, z) = (self.v, self.z());
        let y = self.lane_y(n);
        let rect = v.r(PAD, y, X1, y + LANE_H);
        let resp =
            v.ui.interact(rect, self.uid("add-lane"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
        let c = if resp.hovered() {
            self.accent
        } else {
            theme::TEXT_FAINT
        };
        let r = rect.shrink(3.0 * z);
        let pts = [
            r.left_top(),
            r.right_top(),
            r.right_bottom(),
            r.left_bottom(),
            r.left_top(),
        ];
        for w in pts.windows(2) {
            v.painter.extend(Shape::dashed_line(
                w,
                Stroke::new(1.0 * z, alpha(c, 0.6)),
                5.0 * z,
                4.0 * z,
            ));
        }
        v.text(
            W * 0.5,
            y + LANE_H * 0.5,
            Align2::CENTER_CENTER,
            if n == 0 {
                "+  Click to add tracks, or drop WAV / AIFF / MP3 files on the node (mono or stereo, up to 8)"
            } else {
                "+  Add tracks (click, or drop files)"
            },
            v.font(8.5),
            c,
        );
        if resp.clicked() {
            self.pick_files(view);
        }
    }

    // -----------------------------------------------------------------------
    // Overview, playhead, footer
    // -----------------------------------------------------------------------

    fn overview(&self, view: &mut View) {
        let (v, p, z) = (self.v, self.p, self.z());
        let y0 = lanes_bottom(self.n()) + 4.0;
        let rect = v.r(X0, y0, X1, y0 + OVERVIEW_H);
        v.painter.rect_filled(rect, 2.0 * z, theme::INSET);
        let total = self.length * 1.04;
        let x_of = |t: f64| rect.left() + (t / total) as f32 * rect.width();
        let n = self.n().max(1);
        let row = (rect.height() - 4.0 * z) / n as f32;
        for (t, lane) in self.lanes.iter().enumerate() {
            let Some(c) = &lane.clip else { continue };
            let off = st::offset(p, t);
            let r = Rect::from_min_max(
                pos2(
                    x_of(off.max(0.0)),
                    rect.top() + 2.0 * z + row * t as f32 + 0.5 * z,
                ),
                pos2(
                    x_of(off + c.seconds()),
                    rect.top() + 2.0 * z + row * (t + 1) as f32 - 0.5 * z,
                ),
            );
            v.painter
                .rect_filled(r, 1.0 * z, alpha(track_color(p, t), 0.7));
        }
        if let Some((a, b)) = st::region(p)
            && st::flag(p, data::LOOP)
        {
            v.painter.rect_filled(
                Rect::from_x_y_ranges(x_of(a)..=x_of(b), rect.top()..=rect.top() + 2.0 * z),
                0.0,
                CYCLE,
            );
        }
        // The part shown.
        let shown = Rect::from_x_y_ranges(
            x_of(self.scroll).max(rect.left())..=x_of(self.scroll + self.span).min(rect.right()),
            rect.y_range(),
        );
        v.painter.rect_stroke(
            shown,
            2.0 * z,
            Stroke::new(1.2 * z, theme::TEXT_DIM),
            StrokeKind::Inside,
        );
        let px = x_of(self.pos);
        v.painter.line_segment(
            [pos2(px, rect.top()), pos2(px, rect.bottom())],
            Stroke::new(1.0 * z, PLAYHEAD),
        );

        let resp =
            v.ui.interact(rect, self.uid("overview"), Sense::click_and_drag())
                .on_hover_cursor(CursorIcon::Grab)
                .on_hover_text("The whole timeline: drag to scroll the view, click to jump there");
        let zoomed = p.data[data::ZOOM].get() > 0.0;
        if resp.drag_started()
            && let Some(q) = resp.interact_pointer_pos()
        {
            view.drag = Some(Drag::Overview {
                scroll: self.scroll,
                from: q.x,
            });
        }
        if resp.dragged()
            && zoomed
            && let (Some(q), Some(Drag::Overview { scroll, from })) =
                (resp.interact_pointer_pos(), view.drag)
        {
            let d = (q.x - from) as f64 / rect.width() as f64 * total;
            let s = (scroll + d).clamp(0.0, (total - self.span).max(0.0));
            p.data[data::SCROLL].set(s as f32);
        }
        if resp.drag_stopped() {
            view.drag = None;
        }
        if resp.clicked()
            && let Some(q) = resp.interact_pointer_pos()
        {
            let t = (q.x - rect.left()) as f64 / rect.width() as f64 * total;
            if zoomed {
                let s = (t - self.span * 0.5).clamp(0.0, (total - self.span).max(0.0));
                p.data[data::SCROLL].set(s as f32);
            } else {
                st::request(p, ask::SEEK, t as f32);
            }
        }
    }

    fn playhead(&self) {
        let (v, z) = (self.v, self.z());
        let x = self.x_of(self.pos);
        let top = v.p(0.0, RULER_Y[0]).y;
        let bottom = v.p(0.0, lanes_bottom(self.n()) - LANE_GAP).y;
        let clip = self.area(RULER_Y[0], lanes_bottom(self.n()));
        if x < clip.left() - 1.0 || x > clip.right() + 1.0 {
            return;
        }
        let paint = self.clipped(clip.expand2(vec2(6.0 * z, 0.0)));
        paint.line_segment(
            [pos2(x, top), pos2(x, bottom)],
            Stroke::new(1.2 * z, PLAYHEAD),
        );
        let u = 5.0 * z;
        paint.add(Shape::convex_polygon(
            vec![pos2(x - u, top), pos2(x + u, top), pos2(x, top + u * 1.2)],
            PLAYHEAD,
            Stroke::NONE,
        ));
    }

    /// Track `t`'s menu: split it, normalise it.
    fn track_menu(&self, ui: &mut egui::Ui, view: &mut View, t: usize) {
        use super::canvas::menu_item;
        let p = self.p;
        let Some(lane) = self.lanes.get(t) else { return };
        ui.label(
            egui::RichText::new(format!("{} · {}", t + 1, clip_text(&lane.name, 32)))
                .size(10.5)
                .color(theme::ACCENT),
        );
        let ready = lane.clip.is_some();
        let running = st::split::job(p).is_some_and(|j| j.status().running());
        if ui
            .add_enabled_ui(ready && !running, |ui| menu_item(ui, "Split into stems…", "SPLIT"))
            .inner
        {
            view.split.open_on(t, TRACKS - self.n());
            ui.close();
        }
        ui.separator();
        ui.label(
            egui::RichText::new("Normalize (writes a normalized copy)")
                .size(9.5)
                .color(theme::TEXT_FAINT),
        );
        use crate::audio::loudness::Target;
        for (label, hint, target) in [
            ("Peak −1 dBTP", "", Target::Peak(-1.0)),
            ("Peak −0.1 dBTP", "", Target::Peak(-0.1)),
            ("Loudness −14 LUFS", "streaming", Target::Loudness { lufs: -14.0, ceiling: -1.0 }),
            ("Loudness −16 LUFS", "", Target::Loudness { lufs: -16.0, ceiling: -1.0 }),
            ("Loudness −23 LUFS", "EBU R128", Target::Loudness { lufs: -23.0, ceiling: -1.0 }),
        ] {
            if ui.add_enabled_ui(ready, |ui| menu_item(ui, label, hint)).inner {
                super::stems_split::normalize(p, t, target, lane.name.clone());
                self.notify(view, format!("Normalizing {}…", lane.name), false);
                ui.close();
            }
        }
    }

    /// Over the track being split: how far the separation is (click to
    /// see it in full).
    fn split_overlay(&self, view: &mut View, t: usize) {
        let (v, z) = (self.v, self.z());
        let Some(job) = st::split::job(self.p) else { return };
        let s = job.status();
        if !s.running() || self.lanes[t].id != s.source_id {
            return;
        }
        let y = self.lane_y(t);
        let r = self.area(y, y + LANE_H);
        let paint = self.clipped(r);
        let p = s.progress();

        // Over the clip, the parts the cores separate side by side: what
        // each has done shows through, the rest stays veiled.
        let off = st::offset(self.p, t);
        let (ca, cb) = (self.x_of(off), self.x_of(off + s.seconds));
        let veil = alpha(theme::INSET, 0.72);
        if s.chunks.is_empty() {
            paint.rect_filled(r, 2.0 * z, veil);
        } else {
            let n = s.chunks.len();
            paint.rect_filled(Rect::from_min_max(r.min, pos2(ca.max(r.left()), r.bottom())), 0.0, veil);
            paint.rect_filled(Rect::from_min_max(pos2(cb.min(r.right()), r.top()), r.max), 0.0, veil);
            for (i, f) in s.chunks.iter().enumerate() {
                let x0 = ca + (cb - ca) * i as f32 / n as f32;
                let x1 = ca + (cb - ca) * (i + 1) as f32 / n as f32;
                let xh = x0 + (x1 - x0) * f;
                paint.rect_filled(
                    Rect::from_min_max(pos2(x0, r.top()), pos2(xh, r.bottom())),
                    0.0,
                    alpha(self.accent, 0.10),
                );
                paint.rect_filled(Rect::from_min_max(pos2(xh, r.top()), pos2(x1, r.bottom())), 0.0, veil);
                if i > 0 {
                    paint.line_segment(
                        [pos2(x0, r.top()), pos2(x0, r.bottom())],
                        Stroke::new(1.0, alpha(theme::TEXT, 0.2)),
                    );
                }
                if *f > 0.0 && *f < 1.0 {
                    paint.line_segment(
                        [pos2(xh, r.top() + 2.0 * z), pos2(xh, r.bottom() - 2.0 * z)],
                        Stroke::new(1.5 * z, alpha(Color32::WHITE, 0.85)),
                    );
                }
            }
        }
        let bar = Rect::from_min_max(
            pos2(r.left(), r.bottom() - 6.0 * z),
            pos2(r.left() + r.width() * p, r.bottom() - 2.0 * z),
        );
        paint.rect_filled(
            Rect::from_min_max(pos2(r.left(), bar.top()), pos2(r.right(), bar.bottom())),
            2.0 * z,
            alpha(self.accent, 0.15),
        );
        paint.rect_filled(bar, 2.0 * z, self.accent);
        // the label on a plate of its own, legible over the waveform
        paint.rect_filled(
            Rect::from_min_size(
                self.v.p(X0 + 6.0, y + LANE_H * 0.5 - 15.0),
                vec2(190.0 * z, 30.0 * z),
            ),
            3.0 * z,
            alpha(theme::INSET, 0.85),
        );
        let step = s.steps.get(s.current).map(|x| x.label.clone()).unwrap_or_default();
        let left = s
            .remaining()
            .map(|r| format!(" · {} left", super::stems_split::clock(r)))
            .unwrap_or_default();
        v.text(
            X0 + 12.0,
            y + LANE_H * 0.5 - 7.0,
            Align2::LEFT_CENTER,
            format!("Splitting into stems · {:.0}%{left}", p * 100.0),
            theme::strong(9.0 * z),
            theme::TEXT,
        );
        v.text(
            X0 + 12.0,
            y + LANE_H * 0.5 + 7.0,
            Align2::LEFT_CENTER,
            step,
            v.font(7.5),
            theme::TEXT_DIM,
        );
        let resp = v
            .ui
            .interact(r, self.uid(("split-overlay", t)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Click to see the separation's progress, or cancel it");
        if resp.clicked() {
            view.split.open = true;
        }
    }

    /// The SPLIT window, and the messages of the work done in the
    /// background.
    fn split_window(&self, view: &mut View) {
        #[cfg(test)]
        if super::stems_split::OPEN_NEXT.swap(false, std::sync::atomic::Ordering::Relaxed) {
            view.split.open_on(self.selected().unwrap_or(0), TRACKS - self.n());
        }
        for (text, err) in super::stems_split::take_messages(self.p) {
            self.notify(view, text, err);
        }
        let mut notes = Vec::new();
        super::stems_split::window(
            self.v.ui.ctx(),
            self.uid("split-window"),
            self.p,
            &mut view.split,
            &mut |t, e| notes.push((t, e)),
        );
        for (t, e) in notes {
            self.notify(view, t, e);
        }
    }

    fn footer(&self, view: &View) {
        let v = self.v;
        let y = lanes_bottom(self.n()) + 4.0 + OVERVIEW_H + 9.0;
        match &view.notice {
            Some((text, at, error)) if self.now - at < NOTICE => {
                v.text(
                    X1,
                    y,
                    Align2::RIGHT_CENTER,
                    text,
                    v.font(7.5),
                    if *error { RED } else { theme::TEXT_DIM },
                );
            }
            _ => {
                v.text(
                    X1,
                    y,
                    Align2::RIGHT_CENTER,
                    "ruler: drag the top to draw the cycle, below to move the playhead · scene strip: drag to cut a slice, its ▾ to move it to another scene, × or Del to delete it · files are read from where they are",
                    v.font(6.5),
                    theme::TEXT_FAINT,
                );
            }
        }
        let n = self.n();
        v.text(
            PAD,
            y,
            Align2::LEFT_CENTER,
            format!(
                "{n} of {TRACKS} tracks · {}",
                clock(st::length(self.p, &self.lanes))
            ),
            v.font(7.0),
            theme::TEXT_FAINT,
        );
    }
}

#[derive(Clone, Copy)]
enum Glyph {
    Play,
    Pause,
    Stop,
    Home,
    Cycle,
}

/// WAV, AIFF and MP3 files, by their extension.
pub fn is_audio_path(p: &std::path::Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "wav" | "wave" | "aif" | "aiff" | "aifc" | "mp3"
        )
    })
}

fn clip_text(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

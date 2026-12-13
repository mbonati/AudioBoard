//! The Mixer: its card on the canvas, and the MixConsole, a window with a
//! strip for every channel, FX return, group, send and the master, as in a
//! DAW's mixer.
//!
//! Each channel has input trim and polarity, four sends (pre or post fader),
//! pan, mute and solo, a fader and a destination: the main mix, one of four
//! groups, or a pair of the audio device's outputs (a direct out, e.g. a
//! click for the headphones). Sends A–D leave on their own ports (and can
//! also feed an output pair: a cue mix); effects come back on the FX
//! returns. Groups and returns end in the main mix or on an output pair.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU16, Ordering::Relaxed};

use egui::{Align2, Color32, Id, Pos2, Rect, Sense, Stroke, Vec2, vec2};

use super::nodes::{NodeView, channel_knob, main_out, master_mute, pan_label, send_label};
use super::theme;
use super::widgets::{self, hfader, hmeter, knob, toggle, vmeter};
use crate::audio::device;
use crate::audio::engine::NodeId;
use crate::audio::params::{
    BusStrip, GROUPS, MixerParams, RETURNS, SENDS, fader_gain, format_db, gain_to_db, route,
};
use crate::graph::{MixerNode, ParamRef, RETURN_PORT};
use crate::ui::widgets::MeterState;

/// Card width.
pub const W: f32 = 460.0;
const ROW_Y: f32 = 38.0;
const ROW_H: f32 = 38.0;
const FX_ROW_H: f32 = 32.0;

/// Colours of sends A–D (A as the AUX always was).
pub const SEND_COLORS: [Color32; SENDS] = [
    theme::AUX,
    Color32::from_rgb(170, 140, 230),
    Color32::from_rgb(230, 140, 180),
    Color32::from_rgb(150, 200, 110),
];
pub const SEND_NAMES: [&str; SENDS] = ["A", "B", "C", "D"];
const GROUP_COLOR: Color32 = Color32::from_rgb(222, 150, 96);

/// The audio device's output channels, for the routing menus (the app
/// sets it every frame).
static DEVICE_CHANNELS: AtomicU16 = AtomicU16::new(2);

pub fn set_device_channels(n: u16) {
    DEVICE_CHANNELS.store(n, Relaxed);
}

fn device_channels() -> u16 {
    DEVICE_CHANNELS.load(Relaxed)
}

fn buttons_y(count: usize) -> f32 {
    ROW_Y + ROW_H * count as f32 + 6.0
}

fn fx_top(count: usize) -> f32 {
    buttons_y(count) + 22.0 + 22.0
}

fn fx_y(count: usize, s: usize) -> f32 {
    fx_top(count) + FX_ROW_H * (s as f32 + 0.5)
}

fn master_y(count: usize) -> f32 {
    fx_top(count) + FX_ROW_H * SENDS as f32 + 30.0
}

pub fn size(count: usize) -> Vec2 {
    vec2(W, master_y(count) + 36.0)
}

pub fn input_offset(count: usize, port: usize) -> Vec2 {
    if port >= RETURN_PORT {
        vec2(0.0, fx_y(count, port - RETURN_PORT))
    } else {
        vec2(0.0, ROW_Y + ROW_H * (port as f32 + 0.5))
    }
}

pub fn output_offset(count: usize, port: usize) -> Vec2 {
    if port == 0 {
        vec2(W, master_y(count))
    } else {
        vec2(W, fx_y(count, port - 1))
    }
}

/// What the user changed that the graph must know of.
#[derive(Default)]
pub struct Events {
    /// The number of channels.
    pub channels: Option<usize>,
    /// A destination: the engine's routing to output pairs changes.
    pub routed: bool,
    /// Open (or close) the MixConsole.
    pub toggle_window: bool,
    /// Move the MixConsole into the dock (true) or out to a window (false).
    pub dock: Option<bool>,
    /// Show on the board the node patched into this input (a channel's or
    /// a return's source).
    pub show: Option<usize>,
}

/// Which destinations a routing menu offers.
#[derive(Clone, Copy)]
enum Offer {
    /// A channel: main, groups, outputs.
    Channel,
    /// A return: main, groups, outputs.
    Return,
    /// A group: main, outputs.
    Group,
    /// A send: its port only, or an output pair too.
    Send,
}

thread_local! {
    /// The names of the groups of the Mixer being drawn (empty: Group n),
    /// for its routing tags and menus.
    static GROUP_NAMES: RefCell<[String; GROUPS]> = RefCell::default();
}

/// Sets the group names the routing tags and menus show, for the Mixer
/// about to be drawn.
fn use_group_names(m: &MixerNode) {
    GROUP_NAMES.with(|g| g.borrow_mut().clone_from(&m.bus_names.groups));
}

/// Group `g`'s own name, if it was given one.
fn group_name(g: usize) -> Option<String> {
    GROUP_NAMES.with(|n| {
        let n = n.borrow();
        let t = n[g].trim();
        (!t.is_empty()).then(|| t.to_owned())
    })
}

/// A destination's short name.
pub fn route_label(r: u32, offer_send: bool) -> String {
    if let Some(g) = route::group(r) {
        group_name(g).map_or_else(|| format!("Grp {}", g + 1), |n| n.chars().take(9).collect())
    } else if let Some(pair) = route::hw(r) {
        format!("Out {}", pair_name(pair))
    } else if offer_send {
        "Port".to_owned()
    } else {
        "Main".to_owned()
    }
}

/// "3–4": output pair `pair`'s channels.
fn pair_name(pair: usize) -> String {
    format!("{}–{}", pair * 2 + 1, pair * 2 + 2)
}

/// The routing menu's entries.
fn choices(offer: Offer) -> Vec<(u32, String)> {
    let send = matches!(offer, Offer::Send);
    let mut v = vec![(
        route::MAIN,
        if send {
            "Port only".to_owned()
        } else {
            "Main mix".to_owned()
        },
    )];
    if matches!(offer, Offer::Channel | Offer::Return) {
        v.extend((0..GROUPS).map(|g| {
            let label = match group_name(g) {
                Some(n) => format!("Group {} · {n}", g + 1),
                None => format!("Group {}", g + 1),
            };
            (route::GROUP + g as u32, label)
        }));
    }
    let channels = device_channels();
    for (first, name) in device::pairs(channels) {
        if first + 1 < channels {
            let pair = first as usize / 2;
            let label = if send {
                format!("Port + output {name}")
            } else {
                format!("Output {name}")
            };
            v.push((route::HW + pair as u32, label));
        }
    }
    v
}

/// A destination tag at `rect` (screen); a click opens the menu. Returns
/// the new destination, if picked.
fn route_tag(
    ui: &egui::Ui,
    p: &egui::Painter,
    id: Id,
    rect: Rect,
    current: u32,
    offer: Offer,
    z: f32,
) -> Option<u32> {
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Where this goes: the main mix, a group or an output of the audio device");
    let send = matches!(offer, Offer::Send);
    let (fill, text) = if let Some(_g) = route::group(current) {
        (theme::mix(theme::CONTROL, GROUP_COLOR, 0.35), theme::TEXT)
    } else if route::hw(current).is_some() {
        (theme::mix(theme::CONTROL, theme::ACCENT, 0.4), theme::TEXT)
    } else if resp.hovered() {
        (theme::CONTROL_HI, theme::TEXT_DIM)
    } else {
        (theme::CONTROL, theme::TEXT_DIM)
    };
    p.rect_filled(rect, 3.0 * z, fill);
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        route_label(current, send),
        theme::font(8.0 * z),
        text,
    );
    let picked = egui::Popup::menu(&resp)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(150.0);
            let mut picked = None;
            for (value, label) in choices(offer) {
                if ui.selectable_label(value == current, label).clicked() {
                    picked = Some(value);
                    ui.close();
                }
            }
            if device_channels() <= 2 {
                ui.separator();
                ui.weak("The audio device has no other outputs");
            }
            picked
        });
    picked.and_then(|r| r.inner)
}

/// Sets `strip`'s destination, telling `events`.
fn set_route(a: &std::sync::atomic::AtomicU32, value: Option<u32>, events: &mut Events) {
    if let Some(v) = value
        && a.load(Relaxed) != v
    {
        a.store(v, Relaxed);
        events.routed = true;
    }
}

/// Send `s`'s master, for MIDI.
fn send_master_ref(s: usize) -> ParamRef {
    if s == 0 {
        ParamRef::AuxMaster
    } else {
        ParamRef::SendMaster(s as u8)
    }
}

fn db_of(pos: f32) -> String {
    format_db(gain_to_db(fader_gain(pos)))
}

// ---------------------------------------------------------------------------
// The card
// ---------------------------------------------------------------------------

/// A send knob (`s` of channel `ch`) centred at `c`, radius `r` (node
/// units). Send A is the AUX send MIDI can map.
#[allow(clippy::too_many_arguments)]
fn send_knob(v: &NodeView, id: NodeId, params: &MixerParams, s: usize, ch: usize, c: Pos2, r: f32) {
    if s == 0 {
        channel_knob(v, id, params, ch, true, c, r, SEND_COLORS[0]);
        return;
    }
    let level = &params.send(s)[ch];
    let mut norm = level.get();
    let resp = knob(
        v.ui,
        v.painter,
        Id::unique(("mix-send", id, s, ch)),
        v.p(c.x, c.y),
        r * v.z,
        &mut norm,
        0.0,
        false,
        SEND_COLORS[s],
        v.z,
    );
    if resp.dragged() || resp.double_clicked() {
        level.set(norm);
    }
    v.hit(resp.rect, ParamRef::Send(s as u8, ch));
    resp.on_hover_text(format!(
        "Send {} · {}{}",
        SEND_NAMES[s],
        send_label(level.get()),
        if params.pre[s][ch].load(Relaxed) {
            " · pre-fader"
        } else {
            ""
        }
    ));
}

/// The Mixer's card. `sources[ch]` is the colour and name of what is
/// plugged into input `ch`; `outs[p]`: output `p` is patched.
pub fn draw(
    v: &NodeView,
    id: NodeId,
    accent: Color32,
    m: &mut MixerNode,
    sources: &[Option<(Color32, String)>],
    outs: &[bool],
) -> Events {
    let mut events = Events::default();
    use_group_names(m);
    let z = v.z;
    let p = v.painter;
    let params = m.params.clone();
    let params = &*params;
    let count = params.count();
    let any_solo = (0..count).any(|c| params.solo[c].load(Relaxed));
    let send_x = |s: usize| 100.0 + 20.0 * s as f32;
    let (fx0, fx1) = (186.0, 306.0);

    v.text(72.0, 31.0, Align2::CENTER_CENTER, "PAN", v.font(7.0), theme::TEXT_FAINT);
    for s in 0..SENDS {
        v.text(send_x(s), 31.0, Align2::CENTER_CENTER, SEND_NAMES[s], v.font(7.0), SEND_COLORS[s]);
    }
    v.text(337.0, 31.0, Align2::CENTER_CENTER, "TO", v.font(7.0), theme::TEXT_FAINT);

    for ch in 0..count {
        let cy = ROW_Y + ROW_H * (ch as f32 + 0.5);
        let source = sources.get(ch).and_then(|s| s.as_ref());
        let src_col = source.map(|s| s.0);
        v.text(
            15.0,
            cy,
            Align2::CENTER_CENTER,
            ch + 1,
            v.mono(10.0),
            src_col.unwrap_or(theme::TEXT_FAINT),
        );
        let muted = params.mute[ch].load(Relaxed);
        let soloed = params.solo[ch].load(Relaxed);
        if toggle(v.ui, p, Id::unique(("mute", id, ch)), v.r(28.0, cy - 8.0, 42.0, cy + 8.0), "M", muted, theme::MUTE, z)
            .clicked()
        {
            params.mute[ch].store(!muted, Relaxed);
        }
        if toggle(v.ui, p, Id::unique(("solo", id, ch)), v.r(45.0, cy - 8.0, 59.0, cy + 8.0), "S", soloed, theme::SOLO, z)
            .clicked()
        {
            params.solo[ch].store(!soloed, Relaxed);
        }
        let to = params.route[ch].load(Relaxed);
        let direct = route::hw(to).is_some();
        let audible = !muted && (direct || !any_solo || soloed);

        channel_knob(v, id, params, ch, false, Pos2::new(76.0, cy - 3.0), 8.0, src_col.unwrap_or(theme::TEXT_FAINT));
        v.text(76.0, cy + 12.5, Align2::CENTER_CENTER, pan_label(params.pan[ch].get()), v.mono(7.0), theme::TEXT_FAINT);
        for s in 0..SENDS {
            let c = Pos2::new(send_x(s) + 6.0, cy - 3.0);
            send_knob(v, id, params, s, ch, c, 6.5);
            if params.pre[s][ch].load(Relaxed) {
                v.text(c.x, cy + 12.0, Align2::CENTER_CENTER, "pre", v.font(6.5), SEND_COLORS[s]);
            }
        }

        let mut pos = params.fader[ch].get();
        let fr = hfader(
            v.ui,
            p,
            Id::unique(("fader", id, ch)),
            v.r(fx0, cy - 10.0, fx1, cy + 2.0),
            &mut pos,
            src_col.unwrap_or(theme::TEXT_FAINT),
            audible,
            z,
        );
        v.hit(fr.rect, ParamRef::Fader(ch));
        if fr.dragged() || fr.double_clicked() {
            params.fader[ch].set(pos);
        }
        hmeter(p, v.r(fx0, cy + 6.0, fx1, cy + 9.0), &m.channels[ch], z);

        let picked = route_tag(
            v.ui,
            p,
            Id::unique(("mix-route", id, ch)),
            v.r(314.0, cy - 8.0, 360.0, cy + 8.0),
            to,
            Offer::Channel,
            z,
        );
        set_route(&params.route[ch], picked, &mut events);

        v.text(
            W - 10.0,
            cy - 4.0,
            Align2::RIGHT_CENTER,
            db_of(params.fader[ch].get()),
            v.mono(10.0),
            if audible { theme::TEXT } else { theme::TEXT_FAINT },
        );
        let (name, name_col) = match (m.name(ch), source) {
            (Some(n), _) => (n.to_owned(), theme::TEXT),
            (None, Some((_, n))) => (n.clone(), theme::TEXT_DIM),
            (None, None) => ("No input".to_owned(), theme::TEXT_FAINT),
        };
        let name: String = name.chars().take(14).collect();
        v.text(W - 10.0, cy + 9.0, Align2::RIGHT_CENTER, name, v.font(8.0), name_col);
    }

    // Channels: add, remove; the MixConsole.
    let by = buttons_y(count);
    let more = count < params.channels();
    if toggle(v.ui, p, Id::unique(("mix-add", id)), v.r(12.0, by, 34.0, by + 18.0), "+", false, accent, z)
        .on_hover_text("Add a channel")
        .clicked()
        && more
    {
        events.channels = Some(count + 1);
    }
    if toggle(v.ui, p, Id::unique(("mix-remove", id)), v.r(38.0, by, 60.0, by + 18.0), "−", false, accent, z)
        .on_hover_text("Remove the last channel (its cable is unplugged)")
        .clicked()
        && count > 1
    {
        events.channels = Some(count - 1);
    }
    v.text(
        68.0,
        by + 9.0,
        Align2::LEFT_CENTER,
        format!("{count} channel{}", if count == 1 { "" } else { "s" }),
        v.font(8.5),
        theme::TEXT_FAINT,
    );
    if toggle(
        v.ui,
        p,
        Id::unique(("mix-window", id)),
        v.r(W - 112.0, by, W - 12.0, by + 18.0),
        "MIXCONSOLE",
        false,
        accent,
        z,
    )
    .on_hover_text("All the strips in a window: trim, sends, groups, returns, outputs")
    .clicked()
    {
        events.toggle_window = true;
    }

    // FX loops: each send's master and return.
    let ft = fx_top(count);
    p.line_segment(
        [v.p(12.0, ft - 16.0), v.p(W - 12.0, ft - 16.0)],
        Stroke::new(1.0 * z, theme::NODE_BORDER),
    );
    v.text(12.0, ft - 6.0, Align2::LEFT_CENTER, "FX SEND", v.font(7.0), theme::TEXT_FAINT);
    v.text(150.0, ft - 6.0, Align2::CENTER_CENTER, "ALSO TO", v.font(7.0), theme::TEXT_FAINT);
    v.text(236.0, ft - 6.0, Align2::LEFT_CENTER, "RETURN", v.font(7.0), theme::TEXT_FAINT);
    for s in 0..SENDS {
        let cy = fx_y(count, s);
        let col = SEND_COLORS[s];
        v.text(15.0, cy, Align2::CENTER_CENTER, SEND_NAMES[s], theme::strong(10.0 * z), col);
        // Send master.
        let master = params.send_master(s);
        let mut pos = master.get();
        let fr = hfader(
            v.ui,
            p,
            Id::unique(("mix-send-master", id, s)),
            v.r(28.0, cy - 8.0, 124.0, cy + 2.0),
            &mut pos,
            col,
            true,
            z,
        )
        .on_hover_text(format!("Send {} · {}", SEND_NAMES[s], db_of(master.get())));
        v.hit(fr.rect, send_master_ref(s));
        if fr.dragged() || fr.double_clicked() {
            master.set(pos);
        }
        let meter = &m.sends[s];
        hmeter(p, v.r(28.0, cy + 6.0, 124.0, cy + 9.0), &louder(meter), z);
        let picked = route_tag(
            v.ui,
            p,
            Id::unique(("mix-send-route", id, s)),
            v.r(130.0, cy - 8.0, 190.0, cy + 8.0),
            params.send_route[s].load(Relaxed),
            Offer::Send,
            z,
        );
        set_route(&params.send_route[s], picked, &mut events);
        // Return.
        let ret = &params.returns[s];
        let patched_in = sources.get(RETURN_PORT + s).is_some_and(Option::is_some);
        bus_row(
            v,
            Id::unique(("mix-return", id, s)),
            ret,
            &m.returns[s],
            (236.0, cy),
            if patched_in { col } else { theme::TEXT_FAINT },
            (ParamRef::Return(s), ParamRef::ReturnPan(s)),
            Offer::Return,
            &mut events,
        );
    }

    // Master.
    let cy = master_y(count);
    p.line_segment(
        [v.p(12.0, cy - 22.0), v.p(W - 12.0, cy - 22.0)],
        Stroke::new(1.0 * z, theme::NODE_BORDER),
    );
    v.text(12.0, cy - 5.0, Align2::LEFT_CENTER, "MASTER", theme::strong(9.5 * z), theme::TEXT_DIM);
    master_mute(v, id, params, v.r(70.0, cy - 13.0, 104.0, cy + 3.0), "MUTE");
    let mono = params.master_mono.load(Relaxed);
    if toggle(v.ui, p, Id::unique(("mix-mono", id)), v.r(108.0, cy - 13.0, 142.0, cy + 3.0), "MONO", mono, accent, z)
        .on_hover_text("Sum the main output to mono")
        .clicked()
    {
        params.master_mono.store(!mono, Relaxed);
    }
    super::nodes::bus_fader(v, id, params, false, v.r(fx0, cy - 10.0, fx1, cy + 2.0), false);
    for (i, meter) in m.master.iter().enumerate() {
        let y = cy + 6.0 + i as f32 * 5.0;
        hmeter(p, v.r(fx0, y, fx1, y + 3.0), meter, z);
    }
    let muted = params.master_mute.load(Relaxed);
    v.text(
        W - 10.0,
        cy - 4.0,
        Align2::RIGHT_CENTER,
        if muted { "muted".to_owned() } else { db_of(params.master.get()) },
        v.mono(10.0),
        if muted { theme::MUTE } else { theme::TEXT },
    );
    main_out(v, 12.0, cy + 12.0, m, accent, outs.first().copied().unwrap_or(false));
    clip_light(v, m, v.r(W - 40.0, cy + 7.0, W - 12.0, cy + 19.0));
    events
}

/// The louder side of a stereo meter.
fn louder(m: &[MeterState; 2]) -> MeterState {
    if m[0].level >= m[1].level { m[0].clone() } else { m[1].clone() }
}

/// A return (or group) on one row of the card, from `x`: mute, pan, level,
/// destination.
#[allow(clippy::too_many_arguments)]
fn bus_row(
    v: &NodeView,
    id: Id,
    s: &BusStrip,
    meters: &[MeterState; 2],
    (x, cy): (f32, f32),
    col: Color32,
    (level_ref, pan_ref): (ParamRef, ParamRef),
    offer: Offer,
    events: &mut Events,
) {
    let z = v.z;
    let p = v.painter;
    let muted = s.mute.load(Relaxed);
    if toggle(v.ui, p, id.with("m"), v.r(x, cy - 8.0, x + 14.0, cy + 8.0), "M", muted, theme::MUTE, z).clicked() {
        s.mute.store(!muted, Relaxed);
    }
    let mut norm = (s.pan.get() + 1.0) * 0.5;
    let resp = knob(v.ui, p, id.with("pan"), v.p(x + 28.0, cy), 7.0 * z, &mut norm, 0.5, true, col, z);
    if resp.dragged() || resp.double_clicked() {
        s.pan.set(norm * 2.0 - 1.0);
    }
    v.hit(resp.rect, pan_ref);
    resp.on_hover_text(format!("Pan {}", pan_label(s.pan.get())));
    let mut pos = s.fader.get();
    let fr = hfader(v.ui, p, id.with("fader"), v.r(x + 42.0, cy - 8.0, x + 152.0, cy + 2.0), &mut pos, col, !muted, z)
        .on_hover_text(db_of(s.fader.get()));
    v.hit(fr.rect, level_ref);
    if fr.dragged() || fr.double_clicked() {
        s.fader.set(pos);
    }
    hmeter(p, v.r(x + 42.0, cy + 6.0, x + 152.0, cy + 9.0), &louder(meters), z);
    let picked = route_tag(v.ui, p, id.with("route"), v.r(x + 158.0, cy - 8.0, W - 10.0, cy + 8.0), s.route.load(Relaxed), offer, z);
    set_route(&s.route, picked, events);
}

fn clip_light(v: &NodeView, m: &MixerNode, rect: Rect) {
    let z = v.z;
    let peak = m.master[0].peak.max(m.master[1].peak);
    let clip = peak >= 0.999;
    v.painter.rect_filled(rect, 2.0 * z, if clip { theme::METER_RED } else { theme::CONTROL });
    v.painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        "CLIP",
        v.font(7.5),
        if clip { theme::INSET } else { theme::TEXT_FAINT },
    );
}

// ---------------------------------------------------------------------------
// The MixConsole window
// ---------------------------------------------------------------------------
//
// Laid out like a DAW's mixer (Cubase's MixConsole, Logic's Mixer), drawn
// the AudioBoard way: flat cards, the source's colour as a band on top and
// a name plate at the bottom, the I/O slot first, send slots, then pan,
// mute/solo and a long fader with its dB scale beside stereo meters.

const STRIP_W: f32 = 92.0;
const STRIP_H: f32 = 660.0;
/// Rows of every strip, so that strips line up across sections.
const ROUTE_Y: f32 = 30.0;
const SENDS_Y: f32 = 66.0;
const SEND_H: f32 = 22.0;
const INPUT_Y: f32 = 166.0;
const PAN_Y: f32 = 214.0;
const BUTTONS_Y: f32 = 248.0;
const FADER_Y: f32 = 290.0;
const FADER_BOTTOM: f32 = STRIP_H - 82.0;
const READOUT_Y: f32 = STRIP_H - 74.0;
const PLATE_Y: f32 = STRIP_H - 48.0;
/// The fader scale's marks, dB.
const SCALE: [f32; 7] = [6.0, 0.0, -6.0, -12.0, -24.0, -36.0, -60.0];

/// What the MixConsole shows of the patch, for one mixer.
pub struct ConsoleView<'a> {
    pub id: NodeId,
    pub title: &'a str,
    pub accent: Color32,
    pub mixer: &'a mut MixerNode,
    /// The colour and name of what is plugged into each input.
    pub sources: Vec<Option<(Color32, String)>>,
    /// Drawn in the dock under the board (else in a window).
    pub docked: bool,
}

/// Draws the MixConsole into `ui`.
pub fn console(ui: &mut egui::Ui, c: ConsoleView, learn: &super::learn::View) -> (Events, Vec<super::learn::Change>) {
    let mut events = Events::default();
    let ConsoleView {
        id,
        title,
        accent,
        mixer: m,
        sources,
        docked,
    } = c;
    let params = m.params.clone();
    let count = params.count();
    if m.names.len() < count {
        m.names.resize(count, String::new());
    }
    use_group_names(m);
    toolbar(ui, title, accent, &params, docked, &mut events);
    ui.add_space(if docked { 4.0 } else { 8.0 });
    let hits = RefCell::new(Vec::new());
    // Docked, the panel may be shorter than a strip: it scrolls both ways.
    egui::ScrollArea::both()
        .id_salt(("mixconsole-scroll", id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                let any_solo = (0..count).any(|ch| params.solo[ch].load(Relaxed));
                section(ui, "CHANNELS", |ui| {
                    for ch in 0..count {
                        let source = sources.get(ch).cloned().flatten();
                        let at = ui.cursor().min;
                        channel_strip(ui, id, m, ch, source, any_solo, &hits, &mut events);
                        reveal(ui, m, ch, Rect::from_min_size(at, vec2(STRIP_W, STRIP_H)));
                    }
                    add_strip(ui, id, count < params.channels(), accent, &mut events, count);
                });
                section_gap(ui);
                section(ui, "FX RETURNS", |ui| {
                    for s in 0..RETURNS {
                        let fed = sources.get(RETURN_PORT + s).cloned().flatten();
                        let col = if fed.is_some() { SEND_COLORS[s] } else { theme::TEXT_FAINT };
                        let hint = format!("RET {}", SEND_NAMES[s]);
                        let input = fed.map(|f| f.1);
                        bus_strip(ui, id, &params.returns[s], &m.returns[s], (&mut m.bus_names.returns[s], &hint), input, col, Offer::Return, (ParamRef::Return(s), ParamRef::ReturnPan(s)), ("ret", s), Some(RETURN_PORT + s), &hits, &mut events);
                    }
                });
                section_gap(ui);
                section(ui, "GROUPS", |ui| {
                    for g in 0..GROUPS {
                        let hint = format!("GROUP {}", g + 1);
                        let feeding = (0..count)
                            .filter(|&ch| route::group(params.route[ch].load(Relaxed)) == Some(g))
                            .count();
                        let input = (feeding > 0).then(|| format!("{feeding} ch"));
                        bus_strip(ui, id, &params.groups[g], &m.groups[g], (&mut m.bus_names.groups[g], &hint), input, GROUP_COLOR, Offer::Group, (ParamRef::Group(g), ParamRef::GroupPan(g)), ("grp", g), None, &hits, &mut events);
                    }
                });
                section_gap(ui);
                section(ui, "SENDS", |ui| {
                    for s in 0..SENDS {
                        send_strip(ui, id, &params, &m.sends[s], &mut m.bus_names.sends[s], s, &hits, &mut events);
                    }
                });
                section_gap(ui);
                section(ui, "MAIN", |ui| master_strip(ui, id, m, accent, &hits));
            });
        });
    // MIDI learn works here as on the canvas.
    let hits: Vec<_> = hits
        .into_inner()
        .into_iter()
        .map(|mut h| {
            h.node = id;
            h
        })
        .collect();
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let changes = super::learn::overlay(ui, ui.painter(), learn, &hits, pointer, false);
    (events, changes)
}

/// The window's top row: the mixer's name and its channels.
fn toolbar(ui: &mut egui::Ui, title: &str, accent: Color32, params: &MixerParams, docked: bool, events: &mut Events) {
    let count = params.count();
    ui.horizontal(|ui| {
        let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
        ui.painter().circle_filled(dot.center(), 4.5, accent);
        ui.label(egui::RichText::new(title).strong().size(14.0).color(theme::TEXT));
        ui.label(egui::RichText::new("MIXCONSOLE").size(10.0).color(theme::TEXT_FAINT));
        ui.separator();
        if ui
            .add_enabled(count < params.channels(), egui::Button::new("+ Channel"))
            .clicked()
        {
            events.channels = Some(count + 1);
        }
        if ui
            .add_enabled(count > 1, egui::Button::new("− Channel"))
            .on_hover_text("Removes the last channel; its cable is unplugged")
            .clicked()
        {
            events.channels = Some(count - 1);
        }
        ui.separator();
        ui.label(
            egui::RichText::new(format!(
                "{count}/{} channels   ·   audio device: {} outputs",
                params.channels(),
                device_channels()
            ))
            .size(11.0)
            .color(theme::TEXT_DIM),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (text, tip) = if docked {
                ("Undock", "Move the MixConsole out to a window of its own")
            } else {
                ("Dock", "Dock the MixConsole under the board, as a tab")
            };
            if ui.button(text).on_hover_text(tip).clicked() {
                events.dock = Some(!docked);
            }
        });
    });
}

/// A section of strips under its label.
fn section(ui: &mut egui::Ui, label: &str, strips: impl FnOnce(&mut egui::Ui)) {
    ui.vertical(|ui| {
        ui.label(egui::RichText::new(label).size(9.5).strong().color(theme::TEXT_FAINT));
        ui.add_space(2.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            strips(ui);
        });
    });
}

fn section_gap(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, STRIP_H + 18.0), Sense::hover());
    ui.painter().line_segment(
        [rect.center_top() + vec2(0.0, 18.0), rect.center_bottom()],
        Stroke::new(1.0, theme::PANEL_BORDER),
    );
}

/// A dashed card at the end of the channels: adds one.
fn add_strip(ui: &mut egui::Ui, id: NodeId, more: bool, accent: Color32, events: &mut Events, count: usize) {
    if !more {
        return;
    }
    let (rect, resp) = ui.allocate_exact_size(vec2(40.0, STRIP_H), Sense::click());
    let resp = resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Add a channel");
    let p = ui.painter();
    let col = if resp.hovered() { accent } else { theme::NODE_BORDER };
    let pts = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom(), rect.left_top()];
    for w in pts.windows(2) {
        p.extend(egui::Shape::dashed_line(w, Stroke::new(1.0, col), 5.0, 4.0));
    }
    p.text(rect.center(), Align2::CENTER_CENTER, "+", theme::font(22.0), col);
    if resp.clicked() {
        events.channels = Some(count + 1);
    }
    let _ = id;
}

/// A strip's card, its colour band on top.
fn strip_bg(painter: &egui::Painter, rect: Rect, col: Color32) {
    painter.rect(
        rect,
        5.0,
        theme::NODE_BODY,
        Stroke::new(1.0, theme::NODE_BORDER),
        egui::StrokeKind::Inside,
    );
    let band = Rect::from_min_size(rect.min, vec2(rect.width(), 5.0));
    painter.rect_filled(
        band,
        egui::CornerRadius {
            nw: 5,
            ne: 5,
            sw: 0,
            se: 0,
        },
        col,
    );
}

/// A view to draw a strip in (node units = points).
fn strip<'a>(
    ui: &'a egui::Ui,
    rect: Rect,
    painter: &'a egui::Painter,
    hits: &'a RefCell<Vec<super::nodes::KnobHit>>,
) -> NodeView<'a> {
    NodeView {
        ui,
        painter,
        min: rect.min,
        z: 1.0,
        node: 0,
        hits,
        tempo: 120.0,
    }
}

/// A small inset box with text in it.
fn inset(v: &NodeView, rect: Rect, text: impl ToString, font: egui::FontId, col: Color32) {
    v.painter.rect_filled(rect, 3.0, theme::INSET);
    v.painter.text(rect.center(), Align2::CENTER_CENTER, text, font, col);
}

/// The top of a strip: what comes in (small, faint) and the I/O slot.
#[allow(clippy::too_many_arguments)]
fn io_slot(
    v: &NodeView,
    key: Id,
    input: Option<&str>,
    route_to: &std::sync::atomic::AtomicU32,
    offer: Offer,
    width: f32,
    show: Option<usize>,
    events: &mut Events,
) {
    let text: String = input.unwrap_or("—").chars().take(13).collect();
    // A node's name: a click shows it on the board.
    let link = input.is_some() && show.is_some();
    let hovered = link && {
        let resp = v
            .ui
            .interact(v.r(4.0, ROUTE_Y - 20.0, width - 4.0, ROUTE_Y - 4.0), key.with("show"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Show it on the board (zoom to the node)");
        if resp.clicked() {
            events.show = show;
        }
        resp.hovered()
    };
    let col = match (input.is_some(), hovered) {
        (_, true) => theme::TEXT,
        (true, false) => theme::TEXT_DIM,
        _ => theme::TEXT_FAINT,
    };
    v.text(width * 0.5, ROUTE_Y - 12.0, Align2::CENTER_CENTER, text, v.font(8.5), col);
    if hovered {
        let y = ROUTE_Y - 6.5;
        v.painter.line_segment([v.p(14.0, y), v.p(width - 14.0, y)], Stroke::new(1.0, theme::TEXT_DIM));
    }
    let picked = route_tag(
        v.ui,
        v.painter,
        key.with("route"),
        v.r(6.0, ROUTE_Y, width - 6.0, ROUTE_Y + 18.0),
        route_to.load(Relaxed),
        offer,
        1.0,
    );
    set_route(route_to, picked, events);
}

/// The fader's travel for `db`.
fn fader_pos(db: f32) -> f32 {
    (10f32.powf(db / 20.0) / 2.0).cbrt()
}

/// The lower part every strip shares: a long fader with its dB scale,
/// stereo meters with peak hold and a clip light, and the level read out.
#[allow(clippy::too_many_arguments)]
fn fader_section(
    v: &NodeView,
    id: Id,
    fader: &crate::audio::params::AtomicF32,
    meters: (&MeterState, &MeterState),
    col: Color32,
    audible: bool,
    width: f32,
) -> egui::Response {
    let p = v.painter;
    let (top, bottom) = (FADER_Y, FADER_BOTTOM);
    let fx = width * 0.5 - 14.0;
    // Scale: marks and numbers to the fader's left.
    let y_of = |pos: f32| bottom + (top - bottom) * pos;
    for db in SCALE {
        let y = y_of(fader_pos(db));
        let unity = db == 0.0;
        p.line_segment(
            [v.p(fx - 12.0, y), v.p(fx - 7.0, y)],
            Stroke::new(1.0, if unity { theme::TEXT_DIM } else { theme::TEXT_FAINT }),
        );
        let label = if db > 0.0 { format!("+{db:.0}") } else { format!("{db:.0}") };
        v.text(fx - 14.0, y, Align2::RIGHT_CENTER, label, v.mono(7.5), theme::TEXT_FAINT);
    }
    v.text(fx - 14.0, bottom, Align2::RIGHT_CENTER, "∞", v.mono(8.0), theme::TEXT_FAINT);
    let mut pos = fader.get();
    let fr = widgets::vfader(v.ui, p, id.with("fader"), v.r(fx - 6.0, top, fx + 6.0, bottom), &mut pos, col, audible, 1.0);
    if fr.dragged() || fr.double_clicked() {
        fader.set(pos);
    }
    // Meters, with a clip light over them.
    let mx = fx + 14.0;
    for (i, meter) in [meters.0, meters.1].into_iter().enumerate() {
        let x = mx + 8.0 * i as f32;
        vmeter(p, v.r(x, top, x + 6.0, bottom), meter, 1.0);
        let clip = meter.peak >= 0.999;
        p.rect_filled(
            v.r(x, top - 9.0, x + 6.0, top - 4.0),
            1.0,
            if clip { theme::METER_RED } else { theme::CONTROL },
        );
    }
    // Meter scale ticks, right of the meters.
    for db in [0.0f32, -12.0, -24.0, -48.0] {
        let t = (db - widgets::METER_MIN_DB) / (widgets::METER_MAX_DB - widgets::METER_MIN_DB);
        let y = bottom + (top - bottom) * t;
        p.line_segment([v.p(mx + 15.0, y), v.p(mx + 18.0, y)], Stroke::new(1.0, theme::TEXT_FAINT));
    }
    // Level and peak, read out.
    let peak = meters.0.peak.max(meters.1.peak);
    let half = (width - 14.0) * 0.5;
    inset(
        v,
        v.r(6.0, READOUT_Y, 6.0 + half, READOUT_Y + 16.0),
        db_of(fader.get()),
        v.mono(9.0),
        if audible { theme::TEXT } else { theme::TEXT_FAINT },
    );
    let pk = if peak > 1e-4 { format!("{:.1}", gain_to_db(peak)) } else { "—".to_owned() };
    inset(
        v,
        v.r(8.0 + half, READOUT_Y, width - 6.0, READOUT_Y + 16.0),
        pk,
        v.mono(9.0),
        if peak >= 0.999 { theme::METER_RED } else { theme::TEXT_DIM },
    );
    fr
}

/// A centred pan knob with its position under it.
fn pan_knob(v: &NodeView, id: Id, pan: &crate::audio::params::AtomicF32, col: Color32, width: f32) -> egui::Response {
    let mut norm = (pan.get() + 1.0) * 0.5;
    let resp = knob(v.ui, v.painter, id.with("pan"), v.p(width * 0.5, PAN_Y), 12.0, &mut norm, 0.5, true, col, 1.0);
    if resp.dragged() || resp.double_clicked() {
        pan.set(norm * 2.0 - 1.0);
    }
    v.text(width * 0.5, PAN_Y + 20.0, Align2::CENTER_CENTER, pan_label(pan.get()), v.mono(8.0), theme::TEXT_FAINT);
    resp
}

/// A send slot (Cubase-style): its letter, a level bar and PRE.
#[allow(clippy::too_many_arguments)]
fn send_slot(
    v: &NodeView,
    key: Id,
    s: usize,
    level: &crate::audio::params::AtomicF32,
    pre: &std::sync::atomic::AtomicBool,
    y: f32,
) -> egui::Response {
    let p = v.painter;
    let col = SEND_COLORS[s];
    let on = level.get() > 0.001;
    p.rect_filled(v.r(6.0, y, STRIP_W - 6.0, y + 18.0), 3.0, theme::INSET);
    p.rect_filled(
        v.r(6.0, y, 20.0, y + 18.0),
        3.0,
        if on { col } else { theme::CONTROL },
    );
    v.text(13.0, y + 9.0, Align2::CENTER_CENTER, SEND_NAMES[s], theme::strong(9.5), if on { theme::INSET } else { theme::TEXT_DIM });
    let mut pos = level.get();
    let resp = hfader(v.ui, p, key.with(("send", s)), v.r(24.0, y + 5.0, 60.0, y + 13.0), &mut pos, col, on, 1.0)
        .on_hover_text(format!("Send {} · {}", SEND_NAMES[s], send_label(level.get())));
    if resp.dragged() || resp.double_clicked() {
        level.set(if resp.double_clicked() { 0.0 } else { pos });
    }
    let is_pre = pre.load(Relaxed);
    if toggle(v.ui, p, key.with(("pre", s)), v.r(64.0, y + 2.0, STRIP_W - 8.0, y + 16.0), "PRE", is_pre, col, 0.85)
        .on_hover_text("Taken before the fader (a cue mix), else after it")
        .clicked()
    {
        pre.store(!is_pre, Relaxed);
    }
    resp
}

/// The name plate at the bottom, in the strip's colour.
fn plate(v: &NodeView, col: Color32, width: f32) -> Rect {
    let rect = v.r(4.0, PLATE_Y, width - 4.0, STRIP_H - 6.0);
    v.painter.rect_filled(rect, 3.0, theme::mix(theme::NODE_HEADER, col, 0.35));
    rect
}

#[allow(clippy::too_many_arguments)]
fn channel_strip(
    ui: &mut egui::Ui,
    id: NodeId,
    m: &mut MixerNode,
    ch: usize,
    source: Option<(Color32, String)>,
    any_solo: bool,
    hits: &RefCell<Vec<super::nodes::KnobHit>>,
    events: &mut Events,
) {
    let params = m.params.clone();
    let (rect, _) = ui.allocate_exact_size(vec2(STRIP_W, STRIP_H), Sense::hover());
    let painter = ui.painter_at(rect);
    let col = source.as_ref().map_or(theme::TEXT_FAINT, |s| s.0);
    strip_bg(&painter, rect, col);
    let key = Id::unique(("mixconsole", id, ch));
    let v = strip(ui, rect, &painter, hits);
    // I/O.
    io_slot(&v, key, source.as_ref().map(|s| s.1.as_str()), &params.route[ch], Offer::Channel, STRIP_W, Some(ch), events);
    // Sends.
    v.text(8.0, SENDS_Y - 8.0, Align2::LEFT_CENTER, "SENDS", v.font(7.5), theme::TEXT_FAINT);
    for s in 0..SENDS {
        let resp = send_slot(&v, key, s, &params.send(s)[ch], &params.pre[s][ch], SENDS_Y + SEND_H * s as f32);
        v.hit(
            resp.rect,
            if s == 0 {
                ParamRef::Aux(ch)
            } else {
                ParamRef::Send(s as u8, ch)
            },
        );
    }
    // Input: trim and polarity.
    let trim = &params.trim[ch];
    let mut norm = (trim.get() + 24.0) / 48.0;
    let resp = knob(ui, &painter, key.with("trim"), v.p(22.0, INPUT_Y + 8.0), 9.0, &mut norm, 0.5, true, theme::TEXT_DIM, 1.0)
        .on_hover_text("Input trim, ±24 dB");
    if resp.dragged() || resp.double_clicked() {
        trim.set((norm * 48.0 - 24.0).round().clamp(-24.0, 24.0));
    }
    v.hit(resp.rect, ParamRef::Trim(ch));
    v.text(44.0, INPUT_Y + 2.0, Align2::LEFT_CENTER, "TRIM", v.font(7.0), theme::TEXT_FAINT);
    v.text(44.0, INPUT_Y + 14.0, Align2::LEFT_CENTER, format!("{:+.0}", trim.get()), v.mono(8.5), theme::TEXT_DIM);
    let inv = params.phase[ch].load(Relaxed);
    if toggle(ui, &painter, key.with("phase"), v.r(66.0, INPUT_Y, 86.0, INPUT_Y + 16.0), "Ø", inv, theme::ACCENT, 1.0)
        .on_hover_text("Invert the polarity")
        .clicked()
    {
        params.phase[ch].store(!inv, Relaxed);
    }
    // Pan, mute, solo.
    let pan = pan_knob(&v, key, &params.pan[ch], col, STRIP_W);
    v.hit(pan.rect, ParamRef::Pan(ch));
    let muted = params.mute[ch].load(Relaxed);
    let soloed = params.solo[ch].load(Relaxed);
    if toggle(ui, &painter, key.with("m"), v.r(6.0, BUTTONS_Y, 44.0, BUTTONS_Y + 18.0), "M", muted, theme::MUTE, 1.0).clicked() {
        params.mute[ch].store(!muted, Relaxed);
    }
    if toggle(ui, &painter, key.with("s"), v.r(48.0, BUTTONS_Y, STRIP_W - 6.0, BUTTONS_Y + 18.0), "S", soloed, theme::SOLO, 1.0).clicked() {
        params.solo[ch].store(!soloed, Relaxed);
    }
    let direct = route::hw(params.route[ch].load(Relaxed)).is_some();
    let audible = !muted && (direct || !any_solo || soloed);
    let meter = &m.channels[ch];
    let fr = fader_section(&v, key, &params.fader[ch], (meter, meter), if source.is_some() { col } else { theme::TEXT_DIM }, audible, STRIP_W);
    v.hit(fr.rect, ParamRef::Fader(ch));
    // Name plate: number and an editable name.
    let plate = plate(&v, col, STRIP_W);
    v.text(plate.left() - rect.left() + 10.0, PLATE_Y + 10.0, Align2::CENTER_CENTER, ch + 1, v.mono(9.0), theme::TEXT_DIM);
    let hint = source.as_ref().map_or("No input".to_owned(), |s| s.1.clone());
    ui.put(
        Rect::from_min_max(plate.min + vec2(4.0, 20.0), plate.max - vec2(4.0, 3.0)),
        egui::TextEdit::singleline(&mut m.names[ch])
            .hint_text(hint)
            .frame(egui::Frame::NONE)
            .align(Align2::CENTER_CENTER)
            .font(egui::FontId::proportional(10.5))
            .text_color(theme::TEXT),
    );
}

#[allow(clippy::too_many_arguments)]
fn bus_strip(
    ui: &mut egui::Ui,
    id: NodeId,
    s: &BusStrip,
    meters: &[MeterState; 2],
    (name, hint): (&mut String, &str),
    input: Option<String>,
    col: Color32,
    offer: Offer,
    (level_ref, pan_ref): (ParamRef, ParamRef),
    key: (&str, usize),
    show: Option<usize>,
    hits: &RefCell<Vec<super::nodes::KnobHit>>,
    events: &mut Events,
) {
    let (rect, _) = ui.allocate_exact_size(vec2(STRIP_W, STRIP_H), Sense::hover());
    let painter = ui.painter_at(rect);
    strip_bg(&painter, rect, col);
    let v = strip(ui, rect, &painter, hits);
    let key = Id::unique(("mixconsole", id, key));
    io_slot(&v, key, input.as_deref(), &s.route, offer, STRIP_W, show, events);
    let pan = pan_knob(&v, key, &s.pan, col, STRIP_W);
    v.hit(pan.rect, pan_ref);
    let muted = s.mute.load(Relaxed);
    if toggle(ui, &painter, key.with("m"), v.r(6.0, BUTTONS_Y, STRIP_W - 6.0, BUTTONS_Y + 18.0), "M", muted, theme::MUTE, 1.0).clicked() {
        s.mute.store(!muted, Relaxed);
    }
    let fr = fader_section(&v, key, &s.fader, (&meters[0], &meters[1]), col, !muted, STRIP_W);
    v.hit(fr.rect, level_ref);
    let plate = plate(&v, col, STRIP_W);
    name_field(ui, plate, name, hint);
}

/// A strip's name on its plate: click to type one; empty shows `hint`
/// (its usual name).
fn name_field(ui: &mut egui::Ui, plate: Rect, name: &mut String, hint: &str) {
    ui.put(
        Rect::from_min_max(plate.min + vec2(4.0, 12.0), plate.max - vec2(4.0, 3.0)),
        egui::TextEdit::singleline(name)
            .hint_text(egui::RichText::new(hint).color(theme::TEXT))
            .frame(egui::Frame::NONE)
            .align(Align2::CENTER_CENTER)
            .font(theme::strong(10.0))
            .text_color(theme::TEXT),
    )
    .on_hover_text("Click to name it");
}

/// Brings channel `ch`'s strip (at `rect`) into view and flashes it, if a
/// node asked for it (its MixConsole button).
fn reveal(ui: &mut egui::Ui, m: &mut MixerNode, ch: usize, rect: Rect) {
    let Some(r) = m.reveal.as_mut().filter(|r| r.ch == ch) else {
        return;
    };
    const FLASH: f64 = 1.8;
    let now = ui.input(|i| i.time);
    let since = *r.since.get_or_insert_with(|| {
        ui.scroll_to_rect(rect, Some(egui::Align::Center));
        now
    });
    let t = now - since;
    if t > FLASH {
        m.reveal = None;
        return;
    }
    let a = ((0.5 + 0.5 * (t * 9.0).cos()) * (1.0 - t / FLASH)) as f32;
    ui.painter().rect_filled(rect, 4.0, theme::ACCENT.gamma_multiply(0.18 * a));
    ui.painter().rect_stroke(rect, 4.0, Stroke::new(2.5, theme::ACCENT.gamma_multiply(a)), egui::StrokeKind::Inside);
    ui.ctx().request_repaint();
}

#[allow(clippy::too_many_arguments)]
fn send_strip(
    ui: &mut egui::Ui,
    id: NodeId,
    params: &MixerParams,
    meters: &[MeterState; 2],
    name: &mut String,
    s: usize,
    hits: &RefCell<Vec<super::nodes::KnobHit>>,
    events: &mut Events,
) {
    let (rect, _) = ui.allocate_exact_size(vec2(STRIP_W, STRIP_H), Sense::hover());
    let painter = ui.painter_at(rect);
    let col = SEND_COLORS[s];
    strip_bg(&painter, rect, col);
    let v = strip(ui, rect, &painter, hits);
    let key = Id::unique(("mixconsole-send", id, s));
    let port = format!("port {}", SEND_NAMES[s]);
    io_slot(&v, key, Some(&port), &params.send_route[s], Offer::Send, STRIP_W, None, events);
    let fr = fader_section(&v, key, params.send_master(s), (&meters[0], &meters[1]), col, true, STRIP_W);
    v.hit(fr.rect, send_master_ref(s));
    let plate = plate(&v, col, STRIP_W);
    name_field(ui, plate, name, &format!("SEND {}", SEND_NAMES[s]));
}

fn master_strip(
    ui: &mut egui::Ui,
    id: NodeId,
    m: &MixerNode,
    accent: Color32,
    hits: &RefCell<Vec<super::nodes::KnobHit>>,
) {
    let params = &m.params;
    let w = STRIP_W + 16.0;
    let (rect, _) = ui.allocate_exact_size(vec2(w, STRIP_H), Sense::hover());
    let painter = ui.painter_at(rect);
    strip_bg(&painter, rect, accent);
    let v = strip(ui, rect, &painter, hits);
    let key = Id::unique(("mixconsole-master", id));
    v.text(w * 0.5, ROUTE_Y - 12.0, Align2::CENTER_CENTER, "to the device", v.font(8.5), theme::TEXT_DIM);
    inset(&v, v.r(6.0, ROUTE_Y, w - 6.0, ROUTE_Y + 18.0), "Main out", theme::font(8.0), theme::TEXT_DIM);
    let muted = params.master_mute.load(Relaxed);
    if toggle(ui, &painter, key.with("mute"), v.r(6.0, BUTTONS_Y, w * 0.5 - 2.0, BUTTONS_Y + 18.0), "MUTE", muted, theme::MUTE, 1.0).clicked() {
        params.master_mute.store(!muted, Relaxed);
    }
    let mono = params.master_mono.load(Relaxed);
    if toggle(ui, &painter, key.with("mono"), v.r(w * 0.5 + 2.0, BUTTONS_Y, w - 6.0, BUTTONS_Y + 18.0), "MONO", mono, accent, 1.0)
        .on_hover_text("Sum the main output to mono")
        .clicked()
    {
        params.master_mono.store(!mono, Relaxed);
    }
    let fr = fader_section(&v, key, &params.master, (&m.master[0], &m.master[1]), theme::TEXT_DIM, !muted, w);
    v.hit(fr.rect, ParamRef::Master);
    plate(&v, accent, w);
    v.text(w * 0.5, PLATE_Y + 21.0, Align2::CENTER_CENTER, "MASTER", theme::strong(11.0), theme::TEXT);
}

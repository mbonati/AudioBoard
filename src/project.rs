//! Saving and loading: whole projects, and modules kept in a library for
//! reuse. Both are JSON. Parameters are stored by name, so files keep
//! working if knobs are added or reordered.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use egui::{Color32, Pos2, Rect, Vec2, pos2, vec2};
use serde::{Deserialize, Serialize};

use crate::audio::AudioHandle;
use crate::audio::engine::NodeId;
use crate::audio::modules::{ModuleKind, ModuleParams};
use crate::audio::params::{
    BusStrip, CONSOLE_CHANNELS, DEFAULT_TEMPO, FADER_UNITY, MIXER_CHANNELS, MIXER_MAX_CHANNELS,
    MixerParams, OSC_PARAMS, SENDS,
    OscParams, TEMPO_RANGE, Waveform,
};
use crate::graph::{Console, Graph, GroupId, Node, NodeKind, PortRef, Target};
use crate::tracks::{Layout, TrackKey, View};
use crate::ui::groups;
use crate::ui::nodes::HEADER_H;

const FORMAT: &str = "audioboard";
const VERSION: u32 = 1;
pub const PROJECT_EXT: &str = "audioboard";
const PRESET_EXT: &str = "abmodule";

/// A whole patch.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Project {
    format: String,
    version: u32,
    nodes: Vec<NodeData>,
    cables: Vec<CableData>,
    #[serde(default)]
    modules: Vec<ModuleData>,
    /// Beats per minute.
    #[serde(default = "default_tempo")]
    tempo: f32,
    /// Stickers and background (with their images).
    #[serde(default, skip_serializing_if = "crate::board::Board::is_default")]
    board: crate::board::Board,
    /// The view shown (nodes or tracks) and the track view's layout.
    #[serde(default, skip_serializing_if = "TracksData::is_default")]
    tracks: TracksData,
    /// The song: scenes and the steps that play them (only once used).
    #[serde(default, skip_serializing_if = "crate::song::SongData::is_default")]
    song: crate::song::SongData,
    /// Controllers bound to controls by MIDI learn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    midi_learn: Vec<MidiLearnData>,
}

/// A MIDI learn binding: CC `cc` on `channel` moves control `param` (by
/// name, as MIDI CC targets) of node `node` (id in the file).
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct MidiLearnData {
    channel: u8,
    cc: u8,
    node: u32,
    param: String,
}

/// The track view's layout, by node ids in the file (see `tracks::Layout`).
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
struct TracksData {
    #[serde(default, skip_serializing_if = "ViewData::is_nodes")]
    view: ViewData,
    /// Track order as the user left it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    order: Vec<KeyData>,
    /// Tracks shown as a thin row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    folded: Vec<KeyData>,
    /// Devices with their panel open in the track view.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    open: Vec<u32>,
}

impl TracksData {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(rename_all = "lowercase")]
enum ViewData {
    #[default]
    Nodes,
    Tracks,
}

impl ViewData {
    fn is_nodes(&self) -> bool {
        *self == ViewData::Nodes
    }
}

/// A track: the mixer channel it ends in (`[node, port]`), or the node it
/// ends at.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
enum KeyData {
    Channel([u32; 2]),
    Node(u32),
}

fn key_data(key: TrackKey, numbers: &HashMap<NodeId, u32>) -> Option<KeyData> {
    match key {
        TrackKey::Channel(p) => Some(KeyData::Channel([*numbers.get(&p.node)?, p.port as u32])),
        TrackKey::Node(n) => Some(KeyData::Node(*numbers.get(&n)?)),
        TrackKey::Loose => None,
    }
}

fn track_key(key: KeyData, ids: &HashMap<u32, NodeId>) -> Option<TrackKey> {
    match key {
        KeyData::Channel([n, port]) => Some(TrackKey::Channel(PortRef {
            node: *ids.get(&n)?,
            port: port as usize,
        })),
        KeyData::Node(n) => Some(TrackKey::Node(*ids.get(&n)?)),
    }
}

fn tracks_data(l: &Layout, numbers: &HashMap<NodeId, u32>) -> TracksData {
    let keys = |list: &[TrackKey]| list.iter().filter_map(|k| key_data(*k, numbers)).collect();
    TracksData {
        view: match l.view {
            View::Nodes => ViewData::Nodes,
            View::Tracks => ViewData::Tracks,
        },
        order: keys(&l.order),
        folded: keys(&l.folded),
        open: l.open.iter().filter_map(|n| numbers.get(n).copied()).collect(),
    }
}

fn layout(t: &TracksData, ids: &HashMap<u32, NodeId>) -> Layout {
    let keys = |list: &[KeyData]| list.iter().filter_map(|k| track_key(*k, ids)).collect();
    Layout {
        view: match t.view {
            ViewData::Nodes => View::Nodes,
            ViewData::Tracks => View::Tracks,
        },
        order: keys(&t.order),
        folded: keys(&t.folded),
        open: t.open.iter().filter_map(|n| ids.get(n).copied()).collect(),
    }
}

fn fader_unity() -> f32 {
    FADER_UNITY
}

fn is_false(b: &bool) -> bool {
    !b
}

fn default_tempo() -> f32 {
    DEFAULT_TEMPO
}

/// A module saved in the library: its nodes (positioned relative to the
/// module's corner) and the cables between them.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Preset {
    format: String,
    version: u32,
    pub name: String,
    #[serde(default)]
    collapsed: bool,
    nodes: Vec<NodeData>,
    cables: Vec<CableData>,
}

impl Preset {
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct NodeData {
    id: u32,
    title: String,
    pos: [f32; 2],
    #[serde(default)]
    collapsed: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    bypass: bool,
    color: [u8; 3],
    #[serde(flatten)]
    kind: KindData,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(tag = "type")]
enum KindData {
    Oscillator {
        waveform: String,
        params: BTreeMap<String, f32>,
    },
    Mixer {
        channels: Vec<ChannelData>,
        master: f32,
        #[serde(default, skip_serializing_if = "is_false")]
        master_mute: bool,
        /// The AUX output's level.
        #[serde(default = "fader_unity")]
        aux: f32,
        /// A Console's shape (absent: the Mixer).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        console: Option<ConsoleData>,
        /// The main output summed to mono.
        #[serde(default, skip_serializing_if = "is_false")]
        mono: bool,
        /// Sends B–D's master levels.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        send_masters: Vec<f32>,
        /// Sends A–D's hardware outputs (see `params::route`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        send_routes: Vec<u32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        groups: Vec<StripData>,
        /// The FX returns.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        returns: Vec<StripData>,
        /// Names given to sends A–D.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        send_names: Vec<String>,
    },
    Module {
        module: String,
        params: BTreeMap<String, f32>,
        #[serde(default)]
        mode: String,
        #[serde(default)]
        toggle: bool,
        /// Settings beyond the knobs (a sequencer's steps).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        data: Vec<f32>,
        /// MIDI nodes: the control they drive.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<TargetData>,
        /// The audio file the module plays (Splitter's sample), embedded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sample: Option<crate::audio::sample::Saved>,
        /// The audio files the module plays from where they are (Stems'
        /// tracks), in order.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tracks: Vec<String>,
        /// The MIDI input and output it uses, by name (MIDI I/O).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ports: Vec<String>,
    },
    /// A plugin: where it lives (a VST3 bundle, or an Audio Unit's
    /// pseudo-path) and its complete state.
    Plugin {
        path: String,
        /// The plugin's own state, base64.
        state: String,
        /// Parameter ids shown as knobs.
        pinned: Vec<u32>,
        midi: bool,
    },
}

/// A mapped control: node id in the file and control name ("CUTOFF").
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct TargetData {
    node: u32,
    param: String,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct ChannelData {
    fader: f32,
    pan: f32,
    mute: bool,
    solo: bool,
    /// The AUX send (send A).
    #[serde(default)]
    aux: f32,
    /// Sends B–D.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sends: Vec<f32>,
    /// Which of sends A–D are taken before the fader.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pre: Vec<bool>,
    /// Input trim, dB.
    #[serde(default, skip_serializing_if = "is_zero")]
    trim: f32,
    /// Polarity inverted.
    #[serde(default, skip_serializing_if = "is_false")]
    phase: bool,
    /// Where it goes (see `params::route`; 0: the main mix).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    route: u32,
    /// The name given to it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
}

/// A Mixer's group or FX return.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct StripData {
    fader: f32,
    pan: f32,
    #[serde(default, skip_serializing_if = "is_false")]
    mute: bool,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    route: u32,
    /// The name given to it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
}

impl StripData {
    fn of(s: &BusStrip, name: &str) -> Self {
        Self {
            fader: s.fader.get(),
            pan: s.pan.get(),
            mute: s.mute.load(Ordering::Relaxed),
            route: s.route.load(Ordering::Relaxed),
            name: name.trim().to_owned(),
        }
    }

    fn apply(&self, s: &BusStrip) {
        s.fader.set(self.fader.clamp(0.0, 1.0));
        s.pan.set(self.pan.clamp(-1.0, 1.0));
        s.mute.store(self.mute, Ordering::Relaxed);
        s.route.store(self.route, Ordering::Relaxed);
    }
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
struct ConsoleData {
    channels: usize,
    horizontal: bool,
}

/// `[node, port]` → `[node, port]`.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
struct CableData {
    from: [u32; 2],
    to: [u32; 2],
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct ModuleData {
    title: String,
    members: Vec<u32>,
    #[serde(default)]
    collapsed: bool,
}

// ---------------------------------------------------------------------------
// Graph → data
// ---------------------------------------------------------------------------

/// `fresh`: read plugin states now rather than reuse recent copies.
fn node_data(
    graph: &Graph,
    n: &Node,
    numbers: &HashMap<NodeId, u32>,
    origin: Vec2,
    fresh: bool,
) -> NodeData {
    let kind = match &n.kind {
        NodeKind::Osc(o) => KindData::Oscillator {
            waveform: o.params.waveform().name().to_owned(),
            params: OSC_PARAMS
                .iter()
                .enumerate()
                .map(|(i, spec)| (spec.name.to_owned(), o.params.get(i)))
                .collect(),
        },
        NodeKind::Mixer(m) => {
            let p = &m.params;
            let r = Ordering::Relaxed;
            let n = if m.console.is_some() {
                p.channels()
            } else {
                p.count()
            };
            let routed = p.send_route.iter().any(|x| x.load(r) != 0);
            KindData::Mixer {
                channels: (0..n)
                    .map(|ch| {
                        let pre: Vec<bool> = (0..SENDS).map(|s| p.pre[s][ch].load(r)).collect();
                        let sends: Vec<f32> = (1..SENDS).map(|s| p.send(s)[ch].get()).collect();
                        ChannelData {
                            fader: p.fader[ch].get(),
                            pan: p.pan[ch].get(),
                            mute: p.mute[ch].load(r),
                            solo: p.solo[ch].load(r),
                            aux: p.aux[ch].get(),
                            sends: if sends.iter().all(|&v| v == 0.0) { Vec::new() } else { sends },
                            pre: if pre.iter().any(|&b| b) { pre } else { Vec::new() },
                            trim: p.trim[ch].get(),
                            phase: p.phase[ch].load(r),
                            route: p.route[ch].load(r),
                            name: m.name(ch).unwrap_or_default().to_owned(),
                        }
                    })
                    .collect(),
                master: p.master.get(),
                master_mute: p.master_mute.load(r),
                aux: p.aux_master.get(),
                console: m.console.map(|c| ConsoleData {
                    channels: c.channels,
                    horizontal: c.horizontal,
                }),
                mono: p.master_mono.load(r),
                send_masters: (1..SENDS).map(|s| p.send_master(s).get()).collect(),
                send_routes: if routed {
                    p.send_route.iter().map(|x| x.load(r)).collect()
                } else {
                    Vec::new()
                },
                groups: p.groups.iter().zip(&m.bus_names.groups).map(|(s, n)| StripData::of(s, n)).collect(),
                returns: p.returns.iter().zip(&m.bus_names.returns).map(|(s, n)| StripData::of(s, n)).collect(),
                send_names: if m.bus_names.sends.iter().all(|n| n.trim().is_empty()) {
                    Vec::new()
                } else {
                    m.bus_names.sends.iter().map(|n| n.trim().to_owned()).collect()
                },
            }
        }
        NodeKind::Plugin(p) => KindData::Plugin {
            path: p.meta.path.to_string_lossy().into_owned(),
            state: p.state_base64(fresh).unwrap_or_default(),
            pinned: p.pinned.iter().map(|&i| p.params[i].id).collect(),
            midi: p.shared.midi_in.load(Ordering::Relaxed),
        },
        NodeKind::Module(m) => {
            let p = &m.params;
            let def = p.kind.def();
            KindData::Module {
                // Built-in modules by name, plugin nodes by their stable id.
                module: p.kind.key().to_owned(),
                params: def
                    .params
                    .iter()
                    .enumerate()
                    .map(|(i, spec)| (spec.name.to_owned(), p.get(i)))
                    .collect(),
                mode: def
                    .modes
                    .get(p.mode())
                    .copied()
                    .unwrap_or_default()
                    .to_owned(),
                toggle: p.toggled(),
                data: p.data.iter().map(|v| v.get()).collect(),
                // Kept only when the mapped node is saved too.
                target: m.target.and_then(|t| {
                    Some(TargetData {
                        node: *numbers.get(&t.node)?,
                        param: graph.node(t.node)?.param_name(t.param)?,
                    })
                }),
                sample: p.sample.get().map(|s| s.saved()),
                tracks: crate::audio::modules::stems::paths(p),
                ports: if p.kind == ModuleKind::MidiIo {
                    (0..2).map(|side| p.ports.name(side)).collect()
                } else {
                    Vec::new()
                },
            }
        }
    };
    NodeData {
        id: numbers[&n.id],
        title: n.title.clone(),
        pos: [n.pos.x - origin.x, n.pos.y - origin.y],
        collapsed: n.collapsed,
        bypass: n.bypassed(),
        color: [n.accent.r(), n.accent.g(), n.accent.b()],
        kind,
    }
}

/// Nodes (renumbered from 1, in the given order) and the cables between them.
fn capture(
    graph: &Graph,
    ids: &[NodeId],
    origin: Vec2,
    fresh: bool,
) -> (Vec<NodeData>, Vec<CableData>, HashMap<NodeId, u32>) {
    let numbers: HashMap<NodeId, u32> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, i as u32 + 1))
        .collect();
    let nodes = ids
        .iter()
        .filter_map(|id| graph.node(*id))
        .map(|n| node_data(graph, n, &numbers, origin, fresh))
        .collect();
    let cables = graph
        .cables
        .iter()
        .filter_map(|c| {
            Some(CableData {
                from: [*numbers.get(&c.from.node)?, c.from.port as u32],
                to: [*numbers.get(&c.to.node)?, c.to.port as u32],
            })
        })
        .collect();
    (nodes, cables, numbers)
}

/// The whole patch, for saving.
pub fn snapshot(graph: &Graph) -> Project {
    snapshot_with(graph, true)
}

/// The patch for telling whether it changed: cheap enough to run several
/// times a second, since plugin states are not read (see
/// `PluginNode::state_base64`; `Graph::plugins_edited` tells plugin edits).
pub fn snapshot_cached(graph: &Graph) -> Project {
    snapshot_with(graph, false)
}

fn snapshot_with(graph: &Graph, fresh: bool) -> Project {
    let ids: Vec<NodeId> = graph.nodes.iter().map(|n| n.id).collect();
    let (nodes, cables, numbers) = capture(graph, &ids, Vec2::ZERO, fresh);
    let modules = graph
        .groups
        .iter()
        .map(|g| ModuleData {
            title: g.title.clone(),
            members: g
                .members
                .iter()
                .filter_map(|m| numbers.get(m).copied())
                .collect(),
            collapsed: g.collapsed,
        })
        .collect();
    Project {
        format: FORMAT.to_owned(),
        version: VERSION,
        nodes,
        cables,
        modules,
        tempo: graph.tempo,
        board: graph.board.clone(),
        tracks: tracks_data(&graph.tracks, &numbers),
        song: crate::song::to_data(&graph.song, &numbers),
        midi_learn: graph
            .midi_map
            .iter()
            .filter_map(|b| {
                Some(MidiLearnData {
                    channel: b.channel,
                    cc: b.cc,
                    node: *numbers.get(&b.target.node)?,
                    param: graph.node(b.target.node)?.param_name(b.target.param)?,
                })
            })
            .collect(),
    }
}

/// Library entry for a module, named after it.
pub fn preset_from_group(graph: &Graph, gid: GroupId) -> Option<Preset> {
    let g = graph.group(gid)?;
    let origin = g
        .members
        .iter()
        .filter_map(|id| graph.node(*id))
        .map(|n| Rect::from_min_size(n.pos, n.size()))
        .reduce(|a, b| a.union(b))?
        .min
        .to_vec2();
    let (nodes, cables, _) = capture(graph, &g.members, origin, true);
    Some(Preset {
        format: FORMAT.to_owned(),
        version: VERSION,
        name: g.title.clone(),
        collapsed: g.collapsed,
        nodes,
        cables,
    })
}

// ---------------------------------------------------------------------------
// Data → graph
// ---------------------------------------------------------------------------

/// Adds the nodes at `origin` and wires them; returns file id → new node id.
/// Nodes of an unknown type are skipped (and so are their cables).
fn instantiate(
    graph: &mut Graph,
    nodes: &[NodeData],
    cables: &[CableData],
    origin: Vec2,
    audio: &AudioHandle,
) -> HashMap<u32, NodeId> {
    let mut ids = HashMap::new();
    for data in nodes {
        let pos = pos2(data.pos[0], data.pos[1]) + origin;
        let id = match &data.kind {
            KindData::Oscillator { waveform, params } => {
                let p = OscParams::new();
                if let Some(w) = Waveform::ALL.iter().find(|w| w.name() == waveform) {
                    p.set_waveform(*w);
                }
                for (i, spec) in OSC_PARAMS.iter().enumerate() {
                    if let Some(v) = params.get(spec.name) {
                        p.set(i, v.clamp(spec.min, spec.max));
                    }
                }
                graph.add_osc_with(pos, Arc::new(p), audio)
            }
            KindData::Mixer {
                channels,
                master,
                master_mute,
                aux,
                console,
                mono,
                send_masters,
                send_routes,
                groups,
                returns,
                send_names,
            } => {
                let r = Ordering::Relaxed;
                let console = console.map(|c| Console {
                    channels: if c.channels > 12 { 24 } else { 12 },
                    horizontal: c.horizontal,
                });
                let p = MixerParams::new(if console.is_some() {
                    CONSOLE_CHANNELS
                } else {
                    MIXER_MAX_CHANNELS
                });
                if console.is_none() {
                    p.set_count(if channels.is_empty() {
                        MIXER_CHANNELS
                    } else {
                        channels.len()
                    });
                }
                let mut names = Vec::new();
                for (ch, c) in channels.iter().take(p.channels()).enumerate() {
                    p.fader[ch].set(c.fader.clamp(0.0, 1.0));
                    p.pan[ch].set(c.pan.clamp(-1.0, 1.0));
                    p.mute[ch].store(c.mute, r);
                    p.solo[ch].store(c.solo, r);
                    p.aux[ch].set(c.aux.clamp(0.0, 1.0));
                    for (s, v) in c.sends.iter().take(SENDS - 1).enumerate() {
                        p.send(s + 1)[ch].set(v.clamp(0.0, 1.0));
                    }
                    for (s, &v) in c.pre.iter().take(SENDS).enumerate() {
                        p.pre[s][ch].store(v, r);
                    }
                    p.trim[ch].set(c.trim.clamp(-24.0, 24.0));
                    p.phase[ch].store(c.phase, r);
                    p.route[ch].store(c.route, r);
                    names.push(c.name.clone());
                }
                p.master.set(master.clamp(0.0, 1.0));
                p.master_mute.store(*master_mute, r);
                p.master_mono.store(*mono, r);
                p.aux_master.set(aux.clamp(0.0, 1.0));
                for (s, v) in send_masters.iter().take(SENDS - 1).enumerate() {
                    p.send_master(s + 1).set(v.clamp(0.0, 1.0));
                }
                for (s, &v) in send_routes.iter().take(SENDS).enumerate() {
                    p.send_route[s].store(v, r);
                }
                for (d, s) in groups.iter().zip(&p.groups) {
                    d.apply(s);
                }
                for (d, s) in returns.iter().zip(&p.returns) {
                    d.apply(s);
                }
                let id = graph.add_mixer_with(pos, Arc::new(p), console, audio);
                if let Some(NodeKind::Mixer(m)) = graph.node_mut(id).map(|n| &mut n.kind) {
                    m.names = names;
                    for (n, d) in m.bus_names.groups.iter_mut().zip(groups.iter()) {
                        n.clone_from(&d.name);
                    }
                    for (n, d) in m.bus_names.returns.iter_mut().zip(returns.iter()) {
                        n.clone_from(&d.name);
                    }
                    for (n, d) in m.bus_names.sends.iter_mut().zip(send_names.iter()) {
                        n.clone_from(d);
                    }
                }
                id
            }
            KindData::Plugin {
                path,
                state,
                pinned,
                midi,
            } => {
                let Ok(id) = graph.add_plugin(&locate_plugin(path), pos, audio) else {
                    continue;
                };
                if let Some(NodeKind::Plugin(p)) = graph.node_mut(id).map(|n| &mut n.kind) {
                    if let Some(bytes) = base64_decode(state) {
                        let _ = p.load_state(&bytes);
                    }
                    let wanted: Vec<usize> = pinned
                        .iter()
                        .filter_map(|id| p.params.iter().position(|q| q.id == *id))
                        .collect();
                    if !wanted.is_empty() {
                        p.pinned = wanted;
                    }
                    p.shared.midi_in.store(*midi, Ordering::Relaxed);
                }
                id
            }
            KindData::Module {
                module,
                params,
                mode,
                toggle,
                data: extra,
                sample,
                tracks,
                ports,
                ..
            } => {
                // Frakture was first called Fractal.
                let module = if module == "Fractal" {
                    "Frakture"
                } else {
                    module.as_str()
                };
                let Some(kind) = ModuleKind::from_key(module) else {
                    continue;
                };
                let def = kind.def();
                let p = ModuleParams::new(kind);
                for (i, spec) in def.params.iter().enumerate() {
                    if let Some(v) = params.get(spec.name) {
                        p.set(i, v.clamp(spec.min, spec.max));
                    }
                }
                p.set_mode(def.modes.iter().position(|m| m == mode).unwrap_or(0));
                p.set_toggle(*toggle);
                for (dst, v) in p.data.iter().zip(extra) {
                    dst.set(*v);
                }
                if let Some(s) = sample
                    .as_ref()
                    .and_then(crate::audio::sample::Sample::from_saved)
                {
                    p.sample.set(Some(Arc::new(s)));
                }
                for (side, name) in ports.iter().take(2).enumerate() {
                    p.ports.set(side, name);
                }
                let p = Arc::new(p);
                if !tracks.is_empty() {
                    crate::audio::modules::stems::restore(&p, tracks);
                }
                graph.add_module_with(pos, p, audio)
            }
        };
        if let Some(n) = graph.node_mut(id) {
            n.title = data.title.clone();
            n.collapsed = data.collapsed;
            n.set_bypass(data.bypass);
            n.accent = Color32::from_rgb(data.color[0], data.color[1], data.color[2]);
        }
        ids.insert(data.id, id);
    }
    for data in nodes {
        if let KindData::Module {
            target: Some(t), ..
        } = &data.kind
            && let (Some(&from), Some(&to)) = (ids.get(&data.id), ids.get(&t.node))
            && let Some(param) = graph.node(to).and_then(|n| n.param_by_name(&t.param))
        {
            graph.set_target(from, Some(Target { node: to, param }));
        }
    }
    for c in cables {
        if let (Some(&from), Some(&to)) = (ids.get(&c.from[0]), ids.get(&c.to[0])) {
            let from = PortRef {
                node: from,
                port: c.from[1] as usize,
            };
            let to = PortRef {
                node: to,
                port: c.to[1] as usize,
            };
            graph.connect(from, to, audio);
        }
    }
    ids
}

/// The modules in `project` this app can't make, each once in file order:
/// an unknown name, or a node plugin (by its id) that isn't installed.
pub fn missing_modules(project: &Project) -> Vec<String> {
    let mut missing: Vec<String> = Vec::new();
    for data in &project.nodes {
        if let KindData::Module { module, .. } = &data.kind {
            let known = module == "Fractal" || ModuleKind::from_key(module).is_some();
            if !known && !missing.contains(module) {
                missing.push(module.clone());
            }
        }
    }
    missing
}

/// Replaces the patch with the project's. Returns how many nodes could not
/// be loaded (unknown types).
pub fn restore(graph: &mut Graph, project: &Project, audio: &AudioHandle) -> usize {
    graph.clear(audio);
    graph.tempo = project.tempo.clamp(TEMPO_RANGE.0, TEMPO_RANGE.1);
    graph.board = project.board.clone();
    let ids = instantiate(graph, &project.nodes, &project.cables, Vec2::ZERO, audio);
    for m in &project.modules {
        let members: Vec<NodeId> = m
            .members
            .iter()
            .filter_map(|id| ids.get(id).copied())
            .collect();
        if let Some(gid) = graph.create_group(&members) {
            graph.rename_group(gid, &m.title);
            graph.set_group_collapsed(gid, m.collapsed);
        }
    }
    graph.tracks = layout(&project.tracks, &ids);
    graph.song = crate::song::from_data(&project.song, &ids);
    for b in &project.midi_learn {
        if let Some(&node) = ids.get(&b.node)
            && let Some(param) = graph.node(node).and_then(|n| n.param_by_name(&b.param))
        {
            graph.bind(b.channel, b.cc, Target { node, param });
        }
    }
    project.nodes.len() - ids.len()
}

/// Adds a library module with its frame's top-left corner at `at`; returns
/// its nodes.
pub fn insert_preset(
    graph: &mut Graph,
    preset: &Preset,
    at: Pos2,
    audio: &AudioHandle,
) -> Vec<NodeId> {
    let origin = at.to_vec2() + vec2(groups::PAD, groups::PAD + HEADER_H);
    let ids = instantiate(graph, &preset.nodes, &preset.cables, origin, audio);
    let members: Vec<NodeId> = preset
        .nodes
        .iter()
        .filter_map(|n| ids.get(&n.id).copied())
        .collect();
    // Arrives folded: a library module is used as one block.
    if let Some(gid) = graph.create_group(&members) {
        graph.rename_group(gid, &preset.name);
        graph.set_group_collapsed(gid, true);
    }
    members
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

pub fn save_project(path: &Path, project: &Project) -> Result<(), String> {
    // Audio files beside the project (in its folder or below) are kept by
    // a path relative to it, so the folder can move as a whole (the demos).
    let mut project = project.clone();
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        rebase_tracks(&mut project, |t| {
            Path::new(t)
                .strip_prefix(dir)
                .ok()
                .and_then(|rel| rel.to_str())
                .map(|rel| rel.replace('\\', "/"))
        });
    }
    let json = serde_json::to_string_pretty(&project).map_err(|e| e.to_string())?;
    std::fs::write(path, json).map_err(|e| e.to_string())
}

pub fn load_project(path: &Path) -> Result<Project, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut project: Project =
        serde_json::from_str(&text).map_err(|e| format!("not a valid project ({e})"))?;
    if project.format != FORMAT {
        return Err("not an AudioBoard project".to_owned());
    }
    // Relative audio file paths are beside the project.
    let dir = path.parent().unwrap_or(Path::new("."));
    rebase_tracks(&mut project, |t| {
        Path::new(t)
            .is_relative()
            .then(|| dir.join(t).to_string_lossy().into_owned())
    });
    Ok(project)
}

/// Rewrites the audio file paths of the project's Stems nodes: `f` gives
/// the new path, or None to keep it.
fn rebase_tracks(project: &mut Project, f: impl Fn(&str) -> Option<String>) {
    for node in &mut project.nodes {
        if let KindData::Module { tracks, .. } = &mut node.kind {
            for t in tracks.iter_mut() {
                if let Some(new) = f(t) {
                    *t = new;
                }
            }
        }
    }
}

/// The demo projects shipped with AudioBoard: each a folder of the demos
/// folder holding a project (and its audio files), as (name, project).
pub fn demos() -> Vec<(String, PathBuf)> {
    let Some(dir) = demos_dir() else {
        return Vec::new();
    };
    let mut list: Vec<(String, PathBuf)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let folder = e.path();
            let project = std::fs::read_dir(&folder)
                .ok()?
                .flatten()
                .map(|f| f.path())
                .find(|p| p.extension().is_some_and(|x| x == PROJECT_EXT))?;
            let name = project.file_stem()?.to_string_lossy().into_owned();
            Some((name, project))
        })
        .collect();
    list.sort();
    list
}

/// Where the demos are: in the app bundle's Resources (macOS), beside the
/// executable (Linux, Windows), or in the source tree (a development build).
pub fn demos_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    let beside = exe.as_ref().and_then(|e| e.parent()).map(Path::to_path_buf);
    [
        beside.as_ref().map(|d| d.join("../Resources/demos")),
        beside.as_ref().map(|d| d.join("demos")),
        Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("demos")),
    ]
    .into_iter()
    .flatten()
    .find(|d| d.is_dir())
}

/// Per-user application data folder.
pub fn data_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        home.map(|h| h.join("Library/Application Support/AudioBoard"))
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("AudioBoard"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| home.map(|h| h.join(".local/share")))
            .map(|p| p.join("audioboard"))
    }
}

/// Saved modules, one file each, sorted by name.
pub struct Library {
    pub dir: PathBuf,
    pub presets: Vec<Preset>,
    /// File of each preset.
    paths: Vec<PathBuf>,
}

impl Library {
    pub fn open(dir: PathBuf) -> Self {
        let mut lib = Self {
            dir,
            presets: Vec::new(),
            paths: Vec::new(),
        };
        lib.reload();
        lib
    }

    pub fn reload(&mut self) {
        let entries = std::fs::read_dir(&self.dir).into_iter().flatten().flatten();
        let mut found: Vec<(PathBuf, Preset)> = entries
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == PRESET_EXT))
            .filter_map(|p| {
                let preset: Preset =
                    serde_json::from_str(&std::fs::read_to_string(&p).ok()?).ok()?;
                (preset.format == FORMAT).then_some((p, preset))
            })
            .collect();
        found.sort_by_key(|(_, p)| p.name.to_lowercase());
        (self.paths, self.presets) = found.into_iter().unzip();
    }

    fn path_of(&self, name: &str) -> PathBuf {
        let safe: String = name
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || " -_".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.dir.join(format!("{}.{PRESET_EXT}", safe.trim()))
    }

    pub fn contains(&self, name: &str) -> bool {
        self.presets.iter().any(|p| p.name == name)
    }

    /// Writes the module, replacing any entry with the same name.
    pub fn save(&mut self, preset: &Preset) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let json = serde_json::to_string_pretty(preset).map_err(|e| e.to_string())?;
        let path = match self.presets.iter().position(|p| p.name == preset.name) {
            Some(i) => self.paths[i].clone(),
            None => self.path_of(&preset.name),
        };
        std::fs::write(path, json).map_err(|e| e.to_string())?;
        self.reload();
        Ok(())
    }

    pub fn remove(&mut self, index: usize) -> Result<(), String> {
        let path = self.paths.get(index).ok_or("no such module")?;
        std::fs::remove_file(path).map_err(|e| e.to_string())?;
        self.reload();
        Ok(())
    }
}

/// A saved plugin path, or the plugin with the same bundle name in this
/// machine's plugin folders. Audio Units are kept as they are.
fn locate_plugin(saved: &str) -> PathBuf {
    let path = PathBuf::from(saved);
    // An Audio Unit is found by its component description, wherever it is.
    if path.exists() || crate::audio::au::is_au_path(&path) {
        return path;
    }
    crate::audio::plugin::scan()
        .into_iter()
        .find(|p| p.file_name() == path.file_name())
        .unwrap_or(path)
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for k in 0..4 {
            if k <= chunk.len() {
                out.push(BASE64[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for c in text
        .bytes()
        .filter(|c| !c.is_ascii_whitespace() && *c != b'=')
    {
        let v = BASE64.iter().position(|&b| b == c)? as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

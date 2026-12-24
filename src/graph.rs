//! The patch as the UI sees it: nodes with positions, and cables.
//! Every structural change is mirrored to the audio engine.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Color32, Pos2, Vec2, vec2};

use crate::audio::AudioHandle;
use crate::audio::dsp::{self, Mixer, MixerBus, Oscillator};
use crate::audio::engine::{
    Command, MAX_INPUTS, NodeId, Slot, TopoEntry, Topology, audio_idle, wait_audio_idle,
};
use crate::audio::midi::{MidiState, note_hz};
use crate::audio::modules::{ModuleKind, ModuleParams, midi_cc, midi_note, random};
use crate::audio::params::{
    AtomicF32, CONSOLE_CHANNELS, DEFAULT_TEMPO, GROUPS, MIXER_CHANNELS, MIXER_MAX_CHANNELS,
    MixerParams, OSC_PARAMS, OscParams, ParamSpec, RETURNS, SENDS, Unit, osc,
};
use crate::audio::plugin::{
    self, Control, Format, Instance, LoadedAny, PluginMeta, PluginParam, PluginProcessor,
    PluginShared,
};
use crate::ui::nodes;
use crate::ui::theme;
use crate::ui::widgets::MeterState;

/// Port index of a node's MIDI input or output (audio ports count from 0).
pub const MIDI_PORT: usize = 64;

pub fn is_midi(port: usize) -> bool {
    port == MIDI_PORT
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct PortRef {
    pub node: NodeId,
    pub port: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cable {
    /// Output port of the source node.
    pub from: PortRef,
    /// Input port of the destination node.
    pub to: PortRef,
}

/// Everything that can be added to a patch.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NodeType {
    Osc,
    Mixer,
    /// The 12/24-channel mixer.
    Console,
    Module(ModuleKind),
    /// A VST3 plugin (added from a path, not from the menu).
    Plugin,
}

impl NodeType {
    /// The "add node" menu, in groups.
    pub const MENU: [(&'static str, &'static [NodeType]); 6] = [
        (
            "Sources",
            &[
                NodeType::Osc,
                NodeType::Module(ModuleKind::Drone),
                NodeType::Module(ModuleKind::Aether),
                NodeType::Module(ModuleKind::Larsen),
                NodeType::Module(ModuleKind::Vesper),
                NodeType::Module(ModuleKind::Random),
                NodeType::Module(ModuleKind::Pops),
                NodeType::Module(ModuleKind::Sibyl),
                NodeType::Module(ModuleKind::Quartz),
                NodeType::Module(ModuleKind::Stormo),
                NodeType::Module(ModuleKind::Fjord),
                NodeType::Module(ModuleKind::Splitter),
                NodeType::Module(ModuleKind::Stems),
                NodeType::Module(ModuleKind::Nullpunkt),
                NodeType::Module(ModuleKind::Metronome),
                NodeType::Module(ModuleKind::AudioIn),
            ],
        ),
        (
            "Texture",
            &[
                NodeType::Module(ModuleKind::Granular),
                NodeType::Module(ModuleKind::Frakture),
                NodeType::Module(ModuleKind::Resonator),
            ],
        ),
        (
            "Effects",
            &[
                NodeType::Module(ModuleKind::Filter),
                NodeType::Module(ModuleKind::Magma),
                NodeType::Module(ModuleKind::Equalizer),
                NodeType::Module(ModuleKind::Prism),
                NodeType::Module(ModuleKind::Tape),
                NodeType::Module(ModuleKind::Cinder),
                NodeType::Module(ModuleKind::Delay),
                NodeType::Module(ModuleKind::PingPong),
                NodeType::Module(ModuleKind::Reverb),
            ],
        ),
        (
            "MIDI",
            &[
                NodeType::Module(ModuleKind::Sequencer),
                NodeType::Module(ModuleKind::Midicer),
                NodeType::Module(ModuleKind::Automa),
                NodeType::Module(ModuleKind::Colloid),
                NodeType::Module(ModuleKind::Orrery),
                NodeType::Module(ModuleKind::Looper),
                NodeType::Module(ModuleKind::Arpeggiator),
                NodeType::Module(ModuleKind::MidiIn),
                NodeType::Module(ModuleKind::MidiIo),
                NodeType::Module(ModuleKind::MidiNote),
                NodeType::Module(ModuleKind::MidiCc),
            ],
        ),
        ("Output", &[NodeType::Mixer, NodeType::Console]),
        ("Visual", &[NodeType::Module(ModuleKind::Iris)]),
    ];

    pub fn name(self) -> &'static str {
        match self {
            NodeType::Osc => "Oscillator",
            NodeType::Mixer => "Mixer",
            NodeType::Console => "Console",
            NodeType::Module(k) => k.def().name,
            NodeType::Plugin => "VST3 plugin",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            NodeType::Osc => "sine · saw · pulse",
            NodeType::Mixer => "channels · sends · groups · outs",
            NodeType::Console => "12 or 24 channels · aux",
            NodeType::Module(k) => k.def().hint,
            NodeType::Plugin => "",
        }
    }

    pub fn size(self) -> Vec2 {
        nodes::type_size(self)
    }
}

pub struct OscNode {
    pub params: Arc<OscParams>,
    pub meter: MeterState,
}

pub struct MixerNode {
    pub params: Arc<MixerParams>,
    /// The engine id of the mixer's bus stage (groups, FX returns, the
    /// main mix; see `dsp::MixerBus`). The node's own id is its channel
    /// stage.
    pub bus: NodeId,
    pub channels: Vec<MeterState>,
    pub master: [MeterState; 2],
    /// Send A (the AUX output) to D.
    pub sends: [[MeterState; 2]; SENDS],
    pub groups: [[MeterState; 2]; GROUPS],
    pub returns: [[MeterState; 2]; RETURNS],
    /// Names given to the channels (empty: the source's name).
    pub names: Vec<String>,
    /// Names given to the sends, FX returns and groups (empty: SEND A,
    /// RET A, GROUP 1…).
    pub bus_names: BusNames,
    /// A channel to bring into view and flash in the MixConsole.
    pub reveal: Option<Reveal>,
    /// The MixConsole window is open.
    pub window: bool,
    /// The MixConsole sits in the dock under the board (a tab of its own)
    /// rather than in a window.
    pub docked: bool,
    /// The Console's shape (None: the Mixer).
    pub console: Option<Console>,
}

/// A MixConsole channel being pointed out.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Reveal {
    pub ch: usize,
    /// When the console first showed it (UI time); None until then.
    pub since: Option<f64>,
}

/// A Mixer's names for its sends, FX returns and groups.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct BusNames {
    pub sends: [String; SENDS],
    pub returns: [String; RETURNS],
    pub groups: [String; GROUPS],
}

impl MixerNode {
    /// Channel `ch`'s own name, if it was given one.
    pub fn name(&self, ch: usize) -> Option<&str> {
        self.names
            .get(ch)
            .map(String::as_str)
            .filter(|n| !n.trim().is_empty())
    }
}

/// The Mixer's inputs: its channels' ports come first (up to
/// [`MIXER_MAX_CHANNELS`], those in use), then the FX returns from
/// [`RETURN_PORT`].
pub const RETURN_PORT: usize = MIXER_MAX_CHANNELS;

/// The Mixer's outputs: the main mix, then sends A–D.
const MIXER_OUTPUTS: [&str; 1 + SENDS] = ["OUT", "SEND A", "SEND B", "SEND C", "SEND D"];

/// Its input names: channels, then returns.
const MIXER_INPUTS: [&str; MIXER_MAX_CHANNELS + RETURNS] = [
    "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16", "17",
    "18", "19", "20", "21", "22", "23", "24", "RET A", "RET B", "RET C", "RET D",
];

/// How a Console shows itself: 12 or 24 channels, and which way its strips
/// run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Console {
    pub channels: usize,
    /// Strips side by side, inputs on the top edge (else stacked, inputs on
    /// the left).
    pub horizontal: bool,
}

impl Default for Console {
    fn default() -> Self {
        Self {
            channels: 12,
            horizontal: true,
        }
    }
}

/// Mixer input names.
const CHANNEL_NAMES: [&str; CONSOLE_CHANNELS] = [
    "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16", "17",
    "18", "19", "20", "21", "22", "23", "24",
];

/// A knob or fader that a MIDI node can drive.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum ParamRef {
    Osc(usize),
    Module(usize),
    Fader(usize),
    Pan(usize),
    /// A mixer channel's AUX send.
    Aux(usize),
    Master,
    AuxMaster,
    /// A VST3 parameter id.
    Plugin(u32),
    /// A Mixer channel's send B–D (`send`, 1..3; A is [`ParamRef::Aux`]).
    Send(u8, usize),
    /// Send B–D's master level.
    SendMaster(u8),
    /// A Mixer channel's input trim.
    Trim(usize),
    /// An FX return's level and pan.
    Return(usize),
    ReturnPan(usize),
    /// A group's level and pan.
    Group(usize),
    GroupPan(usize),
}

/// A MIDI controller bound to a control by MIDI learn: CC `cc` on
/// `channel` (1–16, as received) moves it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MidiBinding {
    pub channel: u8,
    pub cc: u8,
    pub target: Target,
}

/// MIDI learn, while it is on.
#[derive(Default)]
pub struct Learn {
    /// Clicking a control arms it.
    pub on: bool,
    /// The control waiting for a controller to move, and the controller
    /// count when it was armed (filled in on the next MIDI poll).
    pub armed: Option<(Target, Option<u32>)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Target {
    pub node: NodeId,
    pub param: ParamRef,
}

pub struct ModuleNode {
    pub params: Arc<ModuleParams>,
    /// The engine id of the module's second half, if it has one: it takes
    /// the MIDI input (see `ModuleKind::second`).
    pub second: Option<NodeId>,
    pub meter: MeterState,
    /// Recent output values, for modulation sources' trace display.
    pub trace: VecDeque<f32>,
    /// MIDI nodes: the control they drive directly, if mapped.
    pub target: Option<Target>,
    /// MIDI nodes: the last MIDI message seen (only newer ones move the target).
    midi_seen: Option<u32>,
    /// MIDI CC while learning: the controller count when LEARN was armed.
    learn_from: Option<u32>,
}

impl ModuleNode {
    fn new(params: Arc<ModuleParams>, second: Option<NodeId>) -> Self {
        Self {
            params,
            second,
            meter: MeterState::default(),
            trace: VecDeque::with_capacity(TRACE_LEN),
            target: None,
            midi_seen: None,
            learn_from: None,
        }
    }
}

/// Knobs shown on a plugin node.
pub const PINNED_MAX: usize = 8;

pub struct PluginNode {
    pub shared: Arc<PluginShared>,
    pub meta: PluginMeta,
    pub params: Vec<PluginParam>,
    /// Last known normalized value of each parameter (UI side).
    pub values: Vec<f64>,
    /// The plugin's own text for each pinned parameter's value.
    pub texts: Vec<String>,
    /// Parameters shown as knobs (indices into `params`).
    pub pinned: Vec<usize>,
    pub control: Sender<Control>,
    pub meter: MeterState,
    /// The plugin's own editor, while open.
    pub window: Option<EditorWindow>,
    /// Why the editor didn't open, once it is known (an Audio Unit's view
    /// arrives later): the canvas shows it.
    pub editor_error: Option<String>,
    /// An Audio Unit's parameters, set from here directly (they are
    /// thread-safe) rather than through the audio thread.
    #[cfg(target_os = "macos")]
    au_params: Option<crate::audio::au::ParamHandle>,
    /// Filter for the parameter list.
    pub query: String,
    /// Until when a parameter the user just moved ignores the plugin's
    /// (not yet updated) value.
    held_until: Vec<f64>,
    /// When each parameter was last read from the plugin, and when the
    /// pinned ones were. Reading takes the plugin's lock, which the audio
    /// thread needs too, so it happens a few times a second at most.
    read_at: Vec<f64>,
    synced_at: f64,
    /// The plugin's saved state (base64) as last read, for telling whether
    /// the project changed without asking the plugin every time, and
    /// whether it may have changed since.
    state: RefCell<Option<(String, Instant)>>,
    state_stale: Cell<bool>,
}

/// How often the UI reads plugin parameters (seconds).
const PLUGIN_SYNC_EVERY: f64 = 0.1;

/// A plugin's own editor window, while open. Dropping it closes it.
pub enum EditorWindow {
    Vst3(vst3_host::PluginWindow),
    /// An Audio Unit's: the unit opens and owns the window (see `au`).
    #[cfg(target_os = "macos")]
    Au(Arc<Mutex<crate::audio::au::AudioUnit>>),
}

impl Drop for EditorWindow {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if let EditorWindow::Au(unit) = self {
            wait_audio_idle(Duration::from_millis(50));
            unit.lock()
                .unwrap_or_else(|e| e.into_inner())
                .close_editor();
        }
    }
}

impl PluginNode {
    fn new(
        meta: PluginMeta,
        params: Vec<PluginParam>,
        shared: Arc<PluginShared>,
        control: Sender<Control>,
    ) -> Self {
        let n = params.len();
        Self {
            values: params.iter().map(|p| p.default).collect(),
            texts: vec![String::new(); n],
            pinned: (0..n.min(PINNED_MAX)).collect(),
            held_until: vec![0.0; n],
            read_at: vec![f64::NEG_INFINITY; n],
            synced_at: f64::NEG_INFINITY,
            state: RefCell::new(None),
            state_stale: Cell::new(true),
            shared,
            meta,
            params,
            control,
            meter: MeterState::default(),
            window: None,
            editor_error: None,
            #[cfg(target_os = "macos")]
            au_params: None,
            query: String::new(),
        }
    }

    /// Sends a parameter value on its way: an Audio Unit takes it at once,
    /// a VST3 plugin on the audio thread.
    fn send_value(&self, id: u32, value: f64) {
        #[cfg(target_os = "macos")]
        if let Some(h) = &self.au_params {
            h.set(id, value);
            return;
        }
        let _ = self.control.send(Control::Param(id, value));
    }

    /// Sets a parameter from the UI (applied on the audio thread).
    pub fn set_param(&mut self, index: usize, value: f64, now: f64) {
        let Some(p) = self.params.get(index) else {
            return;
        };
        let value = value.clamp(0.0, 1.0);
        self.values[index] = value;
        self.held_until[index] = now + 0.3;
        self.state_stale.set(true);
        let id = p.id;
        self.send_value(id, value);
    }

    /// Sends a parameter change from a MIDI mapping.
    pub fn send_param(&self, id: u32, value: f64) {
        self.state_stale.set(true);
        self.send_value(id, value);
    }

    /// Keeps the knobs in step with the plugin (including edits made in its
    /// own editor) and services the editor window. The plugin's lock is
    /// taken for one call at a time and never waited for, so the audio
    /// thread is held up as little as possible.
    pub fn sync(&mut self, now: f64) {
        let gone = match &self.window {
            Some(EditorWindow::Vst3(w)) => w.closed_by_user() || !w.is_open(),
            // Its state is read under the plugin's lock: between callbacks.
            #[cfg(target_os = "macos")]
            Some(EditorWindow::Au(_)) if !audio_idle() => false,
            #[cfg(target_os = "macos")]
            Some(EditorWindow::Au(_)) => match self.shared.plugin.try_lock() {
                Ok(plugin::Guard::Au(unit)) => match unit.editor_state() {
                    crate::audio::au::EditorState::Closed => true,
                    crate::audio::au::EditorState::NoView => {
                        self.editor_error = Some("this Audio Unit has no editor".to_owned());
                        true
                    }
                    _ => false,
                },
                _ => false,
            },
            None => false,
        };
        if gone {
            self.window = None;
        }
        self.shared
            .editor_open
            .store(self.window.is_some(), Ordering::Relaxed);
        // Every call below takes the plugin's lock, which the audio thread
        // needs for each callback: only between callbacks.
        if !audio_idle() {
            return;
        }
        if let Some(w) = &self.window {
            if let EditorWindow::Vst3(w) = w {
                let _ = w.service_platform_events();
            }
            // Its editor can change anything, presets included.
            self.state_stale.set(true);
        }
        if now - self.synced_at < PLUGIN_SYNC_EVERY {
            return;
        }
        self.synced_at = now;
        match self.shared.plugin.try_lock() {
            Ok(mut plugin) => plugin.service_host_requests(),
            Err(_) => return,
        }
        for k in 0..self.pinned.len() {
            let i = self.pinned[k];
            let id = self.params[i].id;
            if !audio_idle() {
                return;
            }
            let Ok(plugin) = self.shared.plugin.try_lock() else {
                return;
            };
            if self.held_until[i] < now
                && let Ok(v) = plugin.get_parameter(id)
                && v != self.values[i]
            {
                self.values[i] = v;
            }
            if let Ok(text) = plugin.format_parameter(id, self.values[i]) {
                self.texts[i] = text;
            }
            self.read_at[i] = now;
        }
    }

    /// Reads the current value of any parameter (for the parameter list).
    pub fn refresh(&mut self, index: usize, now: f64) {
        if self.held_until[index] >= now
            || now - self.read_at[index] < PLUGIN_SYNC_EVERY
            || !audio_idle()
        {
            return;
        }
        self.read_at[index] = now;
        let id = self.params[index].id;
        if let Ok(plugin) = self.shared.plugin.try_lock()
            && let Ok(v) = plugin.get_parameter(id)
        {
            self.values[index] = v;
        }
    }

    /// The saved state as base64. `fresh` asks the plugin now (saving);
    /// otherwise the copy from the last save is reused and the plugin is not
    /// asked at all: some plugins take hundreds of milliseconds to save
    /// (a drum machine's kits), holding up the audio thread meanwhile.
    pub fn state_base64(&self, fresh: bool) -> Option<String> {
        let mut cache = self.state.borrow_mut();
        if fresh && let Some(bytes) = self.save_state() {
            *cache = Some((crate::project::base64_encode(&bytes), Instant::now()));
            self.state_stale.set(false);
        }
        cache.as_ref().map(|(s, _)| s.clone())
    }

    /// Changed since its state was last saved: a knob moved here or from
    /// MIDI, its editor opened, or never saved.
    pub fn edited(&self) -> bool {
        self.state_stale.get()
    }

    /// Opens or closes the plugin's own window.
    pub fn toggle_editor(&mut self) -> Result<(), String> {
        if self.window.take().is_some() {
            return Ok(());
        }
        self.editor_error = None;
        match &self.shared.plugin {
            Instance::Vst3(p) => {
                let mut window = vst3_host::PluginWindow::new(p.clone());
                wait_audio_idle(Duration::from_millis(50));
                window.open().map_err(|e| e.to_string())?;
                self.window = Some(EditorWindow::Vst3(window));
            }
            #[cfg(target_os = "macos")]
            Instance::Au(unit) => {
                wait_audio_idle(Duration::from_millis(50));
                let title = format!("{} - {}", self.meta.name, self.meta.format.label());
                unit.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .open_editor(&title);
                self.window = Some(EditorWindow::Au(unit.clone()));
            }
        }
        Ok(())
    }

    /// The plugin's complete state (its own format). Waits for a gap
    /// between audio callbacks, so as not to hold the audio thread up.
    pub fn save_state(&self) -> Option<Vec<u8>> {
        wait_audio_idle(Duration::from_millis(50));
        self.shared.plugin.lock().ok()?.save_state().ok()
    }

    pub fn load_state(&mut self, data: &[u8]) -> Result<(), String> {
        wait_audio_idle(Duration::from_millis(50));
        let mut plugin = self.shared.plugin.lock().map_err(|e| e.to_string())?;
        plugin.load_state(data).map_err(|e| e.to_string())?;
        self.state_stale.set(true);
        for (i, p) in self.params.iter().enumerate() {
            if let Ok(v) = plugin.get_parameter(p.id) {
                self.values[i] = v;
            }
        }
        Ok(())
    }
}

/// Node title prefix for a plugin: "CINEMATIC PADS" for "Originals - Cinematic Pads".
fn plugin_prefix(name: &str) -> String {
    let short = name.rsplit(" - ").next().unwrap_or(name);
    short
        .to_uppercase()
        .chars()
        .take(24)
        .collect::<String>()
        .trim()
        .to_owned()
}

pub const TRACE_LEN: usize = 180;

pub enum NodeKind {
    Osc(OscNode),
    Mixer(MixerNode),
    Module(ModuleNode),
    Plugin(Box<PluginNode>),
}

impl NodeKind {
    pub fn node_type(&self) -> NodeType {
        match self {
            NodeKind::Osc(_) => NodeType::Osc,
            NodeKind::Mixer(m) if m.console.is_some() => NodeType::Console,
            NodeKind::Mixer(_) => NodeType::Mixer,
            NodeKind::Module(m) => NodeType::Module(m.params.kind),
            NodeKind::Plugin(_) => NodeType::Plugin,
        }
    }
}

pub struct Node {
    pub id: NodeId,
    pub pos: Pos2,
    pub title: String,
    pub accent: Color32,
    /// Shown as a compact strip: title, ports and the main value only.
    pub collapsed: bool,
    /// Effects: passing their input straight through (see [`Node::is_effect`]).
    pub bypass: Arc<AtomicBool>,
    pub kind: NodeKind,
}

/// Hands a node's processor to the engine; returns its bypass switch.
fn spawn(id: NodeId, slot: Box<Slot>, audio: &AudioHandle) -> Arc<AtomicBool> {
    let bypass = slot.bypass();
    audio.send(Command::AddNode(id, slot));
    bypass
}

impl Node {
    /// Processes a signal on its IN (filters, delays, reverb, tape, the
    /// granular nodes, plugin effects): it can be bypassed.
    pub fn is_effect(&self) -> bool {
        match &self.kind {
            NodeKind::Module(m) => {
                let def = m.params.kind.def();
                // Iris only listens: its THRU is the input itself.
                def.inputs.first() == Some(&"IN")
                    && !def.outputs.is_empty()
                    && m.params.kind != ModuleKind::Iris
            }
            NodeKind::Plugin(p) => p.meta.inputs > 0,
            _ => false,
        }
    }

    pub fn bypassed(&self) -> bool {
        self.bypass.load(Ordering::Relaxed)
    }

    /// Keeps running even when nothing it makes is heard: it records what
    /// is played (the MIDI Looper's takes, from the keyboard too), can drive
    /// a mapped control (MIDI CC, MIDI Note), shows what it gets (Iris),
    /// plays an external device (MIDI I/O), or
    /// has no outputs at all. (Granular's loop is only recent sound, like a
    /// delay line's: it rests with the others and keeps what it held.)
    pub fn runs_unheard(&self) -> bool {
        let NodeKind::Module(m) = &self.kind else {
            return false;
        };
        let def = m.params.kind.def();
        def.map
            || (def.outputs.is_empty() && !def.midi_out)
            || matches!(m.params.kind, ModuleKind::Looper | ModuleKind::Iris | ModuleKind::MidiIo)
    }

    /// Bypasses an effect (other nodes ignore it).
    pub fn set_bypass(&self, on: bool) {
        self.bypass.store(on && self.is_effect(), Ordering::Relaxed);
    }

    pub fn size(&self) -> Vec2 {
        if self.collapsed {
            nodes::collapsed_size(self.input_ports().len().max(self.output_ports().len()))
        } else if let NodeKind::Module(m) = &self.kind {
            // Some panels grow and shrink with their settings.
            crate::ui::modules::size_of(&m.params)
        } else if let Some(c) = self.console() {
            crate::ui::console::size(c)
        } else if let NodeKind::Mixer(m) = &self.kind {
            nodes::mixer_size(m.params.count())
        } else {
            nodes::type_size(self.kind.node_type())
        }
    }

    pub fn inputs(&self) -> &'static [&'static str] {
        match &self.kind {
            NodeKind::Osc(_) => &["FM", "AM"],
            NodeKind::Mixer(m) => match m.console {
                Some(c) => &CHANNEL_NAMES[..c.channels],
                None => &MIXER_INPUTS,
            },
            NodeKind::Module(m) => m.params.kind.def().inputs,
            NodeKind::Plugin(p) if p.meta.inputs > 0 => &["IN"],
            NodeKind::Plugin(_) => &[],
        }
    }

    pub fn outputs(&self) -> &'static [&'static str] {
        match &self.kind {
            NodeKind::Osc(_) => &["OUT"],
            NodeKind::Mixer(m) if m.console.is_some() => &["OUT", "AUX"],
            NodeKind::Mixer(_) => &MIXER_OUTPUTS,
            NodeKind::Module(m) => m.params.kind.def().outputs,
            NodeKind::Plugin(_) => &["OUT"],
        }
    }

    /// The Console's shape (None for every other node).
    pub fn console(&self) -> Option<Console> {
        match &self.kind {
            NodeKind::Mixer(m) => m.console,
            _ => None,
        }
    }

    /// Cables arrive from above: a horizontal Console's inputs sit on its
    /// top edge.
    pub fn inputs_on_top(&self) -> bool {
        !self.collapsed && self.console().is_some_and(|c| c.horizontal)
    }

    /// Takes MIDI on a MIDI cable.
    pub fn midi_in(&self) -> bool {
        match &self.kind {
            NodeKind::Module(m) => m.params.kind.def().midi_in,
            NodeKind::Plugin(p) => p.meta.midi,
            _ => false,
        }
    }

    /// Sends MIDI on a MIDI cable.
    pub fn midi_out(&self) -> bool {
        match &self.kind {
            NodeKind::Module(m) => m.params.kind.def().midi_out,
            _ => false,
        }
    }

    /// What comes in on its MIDI input shapes its MIDI output (an
    /// arpeggiator; not MIDI I/O, whose two sides are apart).
    pub fn midi_through(&self) -> bool {
        self.midi_in()
            && self.midi_out()
            && !matches!(&self.kind, NodeKind::Module(m) if m.second.is_some())
    }

    /// Every input port: the audio ones, then MIDI ([`MIDI_PORT`]).
    pub fn input_ports(&self) -> Vec<usize> {
        if let NodeKind::Mixer(m) = &self.kind
            && m.console.is_none()
        {
            // The channels in use, then the returns.
            return (0..m.params.count())
                .chain(RETURN_PORT..RETURN_PORT + RETURNS)
                .collect();
        }
        (0..self.inputs().len())
            .chain(self.midi_in().then_some(MIDI_PORT))
            .collect()
    }

    pub fn output_ports(&self) -> Vec<usize> {
        (0..self.outputs().len())
            .chain(self.midi_out().then_some(MIDI_PORT))
            .collect()
    }

    pub fn port_label(&self, port: usize, output: bool) -> &'static str {
        let names = if output {
            self.outputs()
        } else {
            self.inputs()
        };
        if is_midi(port) {
            "MIDI"
        } else {
            names.get(port).copied().unwrap_or("?")
        }
    }

    /// Which row a port sits on: MIDI comes after the audio ports.
    fn row(&self, port: usize, output: bool) -> usize {
        match (is_midi(port), output) {
            (true, false) => self.inputs().len(),
            (true, true) => self.outputs().len(),
            (false, _) => port,
        }
    }

    pub fn input_pos(&self, port: usize) -> Pos2 {
        let row = self.row(port, false);
        self.pos
            + if self.collapsed {
                nodes::collapsed_port(row, false)
            } else if let Some(c) = self.console() {
                crate::ui::console::input_offset(c, row)
            } else if let NodeKind::Mixer(m) = &self.kind {
                nodes::mixer_input_offset(m.params.count(), row)
            } else {
                nodes::input_offset(self.kind.node_type(), row)
            }
    }

    pub fn output_pos(&self, port: usize) -> Pos2 {
        let row = self.row(port, true);
        self.pos
            + if self.collapsed {
                nodes::collapsed_port(row, true)
            } else {
                // On the right edge, wherever it is now.
                let offset = match (&self.kind, self.console()) {
                    (_, Some(c)) => crate::ui::console::output_offset(c, row),
                    (NodeKind::Mixer(m), None) => nodes::mixer_output_offset(m.params.count(), row),
                    _ => nodes::output_offset(self.kind.node_type(), row),
                };
                vec2(self.size().x, offset.y)
            }
    }

    /// Name of one of this node's controls ("CUTOFF", "FADER 2"…).
    pub fn param_name(&self, p: ParamRef) -> Option<String> {
        match (&self.kind, p) {
            (NodeKind::Osc(_), ParamRef::Osc(i)) => OSC_PARAMS.get(i).map(|s| s.name.to_owned()),
            (NodeKind::Module(m), ParamRef::Module(i)) => {
                m.params.kind.def().params.get(i).map(|s| s.name.to_owned())
            }
            (NodeKind::Mixer(m), ParamRef::Fader(ch)) if ch < m.params.channels() => {
                Some(format!("FADER {}", ch + 1))
            }
            (NodeKind::Mixer(m), ParamRef::Pan(ch)) if ch < m.params.channels() => {
                Some(format!("PAN {}", ch + 1))
            }
            (NodeKind::Mixer(m), ParamRef::Aux(ch)) if ch < m.params.channels() => {
                Some(format!("AUX {}", ch + 1))
            }
            (NodeKind::Mixer(_), ParamRef::Master) => Some("MASTER".to_owned()),
            (NodeKind::Mixer(_), ParamRef::AuxMaster) => Some("AUX".to_owned()),
            (NodeKind::Mixer(m), ParamRef::Send(s, ch))
                if (1..SENDS as u8).contains(&s) && ch < m.params.channels() =>
            {
                Some(format!("SEND {} {}", send_letter(s as usize), ch + 1))
            }
            (NodeKind::Mixer(_), ParamRef::SendMaster(s)) if (1..SENDS as u8).contains(&s) => {
                Some(format!("SEND {}", send_letter(s as usize)))
            }
            (NodeKind::Mixer(m), ParamRef::Trim(ch)) if ch < m.params.channels() => {
                Some(format!("TRIM {}", ch + 1))
            }
            (NodeKind::Mixer(_), ParamRef::Return(i)) if i < RETURNS => {
                Some(format!("RETURN {}", send_letter(i)))
            }
            (NodeKind::Mixer(_), ParamRef::ReturnPan(i)) if i < RETURNS => {
                Some(format!("RETURN {} PAN", send_letter(i)))
            }
            (NodeKind::Mixer(_), ParamRef::Group(i)) if i < GROUPS => {
                Some(format!("GROUP {}", i + 1))
            }
            (NodeKind::Mixer(_), ParamRef::GroupPan(i)) if i < GROUPS => {
                Some(format!("GROUP {} PAN", i + 1))
            }
            (NodeKind::Plugin(p), ParamRef::Plugin(id)) => {
                p.params.iter().find(|q| q.id == id).map(|q| q.name.clone())
            }
            _ => None,
        }
    }

    /// The control called `name` (see [`Self::param_name`]).
    pub fn param_by_name(&self, name: &str) -> Option<ParamRef> {
        let specs: &[ParamSpec] = match &self.kind {
            NodeKind::Osc(_) => &OSC_PARAMS,
            NodeKind::Module(m) => m.params.kind.def().params,
            NodeKind::Plugin(p) => {
                return p
                    .params
                    .iter()
                    .find(|q| q.name == name)
                    .map(|q| ParamRef::Plugin(q.id));
            }
            NodeKind::Mixer(_) => &[],
        };
        let wrap = |i| match self.kind {
            NodeKind::Osc(_) => ParamRef::Osc(i),
            _ => ParamRef::Module(i),
        };
        if let Some(i) = specs.iter().position(|s| s.name == name) {
            return Some(wrap(i));
        }
        let NodeKind::Mixer(m) = &self.kind else {
            return None;
        };
        let channel = |prefix: &str| {
            let ch: usize = name.strip_prefix(prefix)?.trim().parse().ok()?;
            (1..=m.params.channels()).contains(&ch).then_some(ch - 1)
        };
        // Sends, returns and groups go by letter or number.
        let letter = |prefix: &str| -> Option<usize> {
            let rest = name.strip_prefix(prefix)?;
            let c = rest.chars().next()?;
            ('A'..='D').contains(&c).then(|| c as usize - 'A' as usize)
        };
        if let Some(rest) = name.strip_prefix("SEND ") {
            let mut parts = rest.split(' ');
            let s = letter("SEND ").filter(|&s| s >= 1)?;
            let _ = parts.next();
            return match parts.next() {
                Some(ch) => {
                    let ch: usize = ch.parse().ok()?;
                    (1..=m.params.channels())
                        .contains(&ch)
                        .then_some(ParamRef::Send(s as u8, ch - 1))
                }
                None => Some(ParamRef::SendMaster(s as u8)),
            };
        }
        if let Some(i) = letter("RETURN ") {
            return Some(if name.ends_with(" PAN") {
                ParamRef::ReturnPan(i)
            } else {
                ParamRef::Return(i)
            });
        }
        if let Some(rest) = name.strip_prefix("GROUP ") {
            let g: usize = rest.split(' ').next()?.parse().ok()?;
            let g = (1..=GROUPS).contains(&g).then_some(g - 1)?;
            return Some(if name.ends_with(" PAN") {
                ParamRef::GroupPan(g)
            } else {
                ParamRef::Group(g)
            });
        }
        match name {
            "MASTER" => Some(ParamRef::Master),
            "AUX" => Some(ParamRef::AuxMaster),
            _ => channel("FADER ")
                .map(ParamRef::Fader)
                .or_else(|| channel("PAN ").map(ParamRef::Pan))
                .or_else(|| channel("AUX ").map(ParamRef::Aux))
                .or_else(|| channel("TRIM ").map(ParamRef::Trim)),
        }
    }

    /// Smoothed output level, used to animate cables.
    pub fn signal_level(&self) -> f32 {
        match &self.kind {
            NodeKind::Osc(o) => o.meter.level,
            NodeKind::Mixer(m) => m.master[0].level.max(m.master[1].level),
            NodeKind::Module(m) => m.meter.level,
            NodeKind::Plugin(p) => p.meter.level,
        }
    }

    /// Pulls peaks from the audio thread into the display meters.
    pub fn update_meters(&mut self, dt: f32) {
        match &mut self.kind {
            NodeKind::Plugin(p) => p.meter.update(p.shared.meter.take(), dt),
            NodeKind::Osc(o) => o.meter.update(o.params.meter.take(), dt),
            NodeKind::Mixer(m) => {
                for (state, src) in m.channels.iter_mut().zip(&m.params.ch_meter) {
                    state.update(src.take(), dt);
                }
                for (state, src) in m.master.iter_mut().zip(&m.params.master_meter) {
                    state.update(src.take(), dt);
                }
                for (s, meters) in m.sends.iter_mut().enumerate() {
                    for (state, src) in meters.iter_mut().zip(m.params.send_meter(s)) {
                        state.update(src.take(), dt);
                    }
                }
                let buses = m.groups.iter_mut().zip(&m.params.groups);
                let returns = m.returns.iter_mut().zip(&m.params.returns);
                for (meters, strip) in buses.chain(returns) {
                    for (state, src) in meters.iter_mut().zip(&strip.meter) {
                        state.update(src.take(), dt);
                    }
                }
            }
            NodeKind::Module(m) => {
                m.meter.update(m.params.meter.take(), dt);
                let traced = match m.params.kind {
                    ModuleKind::Random => Some(m.params.viz[random::VALUE].get()),
                    ModuleKind::MidiCc => Some(m.params.viz[midi_cc::VALUE].get()),
                    ModuleKind::MidiNote => Some(m.params.viz[midi_note::ENV].get() * 2.0 - 1.0),
                    ModuleKind::Ext(e) => crate::ui::node_panel::traced(e)
                        .and_then(|i| m.params.viz.get(i))
                        .map(|v| v.get()),
                    _ => None,
                };
                if let Some(v) = traced {
                    if m.trace.len() == TRACE_LEN {
                        m.trace.pop_front();
                    }
                    m.trace.push_back(v);
                }
            }
        }
    }
}

pub type GroupId = u32;

/// Nodes gathered into a module, to be moved, collapsed and duplicated
/// together. Purely visual: the audio graph does not change.
pub struct Group {
    pub id: GroupId,
    pub title: String,
    pub members: Vec<NodeId>,
    /// Shown as a single card exposing only the module's outer ports.
    pub collapsed: bool,
}

/// A MIDI value on its way to a control.
#[derive(Clone, Copy)]
enum Write {
    /// Controller position, 0..1.
    Norm(f32),
    /// MIDI note number.
    Note(f32),
}

pub struct Graph {
    pub nodes: Vec<Node>,
    pub cables: Vec<Cable>,
    pub groups: Vec<Group>,
    /// Beats per minute of the global clock (sequencers, arpeggiators,
    /// tempo-synced plugins); the app passes it to the engine.
    pub tempo: f32,
    next_id: NodeId,
    next_group: GroupId,
    /// Nodes given a colour so far; each new source/effect takes the next.
    accent_count: usize,
    /// Loads VST3 plugins; made on first use.
    plugin_host: Option<vst3_host::Vst3Host>,
    /// Removed plugins, kept until the audio thread lets go of them so they
    /// are destroyed here, never on the audio thread.
    graveyard: Vec<Arc<PluginShared>>,
    /// The board's stickers and background.
    pub board: crate::board::Board,
    /// The track view's layout: which view is shown, track order, open
    /// panels (see `tracks`).
    pub tracks: crate::tracks::Layout,
    /// The song: scenes of the board, played in order (see `song`).
    pub song: crate::song::Song,
    /// Controllers bound to controls by MIDI learn (saved with the project).
    pub midi_map: Vec<MidiBinding>,
    /// MIDI learn's state.
    pub learn: Learn,
    /// Each bound controller's message count as last seen: only new
    /// messages move a control.
    midi_map_seen: HashMap<(u8, u8), u32>,
}

/// "A"–"D".
fn send_letter(s: usize) -> char {
    (b'A' + s as u8) as char
}

impl Default for Graph {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            cables: Vec::new(),
            groups: Vec::new(),
            tempo: DEFAULT_TEMPO,
            next_id: 0,
            next_group: 0,
            accent_count: 0,
            plugin_host: None,
            graveyard: Vec::new(),
            board: crate::board::Board::default(),
            tracks: crate::tracks::Layout::default(),
            song: crate::song::Song::default(),
            midi_map: Vec::new(),
            learn: Learn::default(),
            midi_map_seen: HashMap::new(),
        }
    }
}

impl Graph {
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    /// Lets the plugin host go once no plugin is left, so the next one
    /// starts a host at the current sample rate.
    pub fn release_plugin_host(&mut self) {
        self.graveyard
            .retain(|shared| Arc::strong_count(shared) > 1);
        let plugins = self
            .nodes
            .iter()
            .any(|n| matches!(n.kind, NodeKind::Plugin(_)));
        if !plugins && self.graveyard.is_empty() {
            self.plugin_host = None;
        }
    }

    /// Removes every node, cable and module, and the board's stickers and
    /// background.
    pub fn clear(&mut self, audio: &AudioHandle) {
        let ids: Vec<NodeId> = self.nodes.iter().map(|n| n.id).collect();
        for id in ids {
            self.remove_node(id, audio);
        }
        self.groups.clear();
        self.accent_count = 0;
        self.tempo = DEFAULT_TEMPO;
        self.board = crate::board::Board::default();
        self.tracks = crate::tracks::Layout::default();
        self.song = crate::song::Song::default();
        self.midi_map.clear();
        self.learn = Learn::default();
    }

    fn alloc_id(&mut self) -> NodeId {
        self.next_id += 1;
        self.next_id
    }

    fn next_accent(&mut self) -> Color32 {
        let c = theme::OSC_ACCENTS[self.accent_count % theme::OSC_ACCENTS.len()];
        self.accent_count += 1;
        c
    }

    /// "OSC 3" etc.: one past the highest number currently in use.
    fn next_title(&self, prefix: &str) -> String {
        let n = self
            .nodes
            .iter()
            .filter_map(|n| n.title.strip_prefix(prefix)?.trim().parse::<usize>().ok())
            .max()
            .unwrap_or(0);
        format!("{prefix} {}", n + 1)
    }

    #[cfg(test)]
    pub fn rename(&mut self, id: NodeId, title: &str) {
        if let Some(n) = self.nodes.iter_mut().find(|n| n.id == id) {
            n.title = title.to_owned();
        }
    }

    pub fn add(&mut self, ty: NodeType, pos: Pos2, audio: &AudioHandle) -> NodeId {
        match ty {
            NodeType::Osc => self.add_osc(pos, audio),
            NodeType::Mixer => self.add_mixer(pos, audio),
            NodeType::Console => self.add_console(pos, audio),
            NodeType::Module(kind) => self.add_module(kind, pos, audio),
            // Plugins come from a file: see `add_plugin`. The menus never offer this.
            NodeType::Plugin => unreachable!("plugins are added with add_plugin"),
        }
    }

    pub fn add_osc(&mut self, pos: Pos2, audio: &AudioHandle) -> NodeId {
        self.add_osc_with(pos, Arc::new(OscParams::new()), audio)
    }

    pub fn add_osc_with(
        &mut self,
        pos: Pos2,
        params: Arc<OscParams>,
        audio: &AudioHandle,
    ) -> NodeId {
        let id = self.alloc_id();
        let accent = self.next_accent();
        let title = self.next_title("OSC");
        let bypass = spawn(
            id,
            Slot::new(Box::new(Oscillator::new(params.clone())), 1),
            audio,
        );
        self.nodes.push(Node {
            id,
            pos,
            title,
            accent,
            collapsed: false,
            bypass,
            kind: NodeKind::Osc(OscNode {
                params,
                meter: MeterState::default(),
            }),
        });
        self.sync(audio);
        id
    }

    pub fn add_mixer(&mut self, pos: Pos2, audio: &AudioHandle) -> NodeId {
        let params = MixerParams::new(MIXER_MAX_CHANNELS);
        params.set_count(MIXER_CHANNELS);
        self.add_mixer_with(pos, Arc::new(params), None, audio)
    }

    pub fn add_console(&mut self, pos: Pos2, audio: &AudioHandle) -> NodeId {
        self.add_mixer_with(
            pos,
            Arc::new(MixerParams::new(CONSOLE_CHANNELS)),
            Some(Console::default()),
            audio,
        )
    }

    /// A Mixer, or (`console`) a Console; `params` has room for 24
    /// channels.
    pub fn add_mixer_with(
        &mut self,
        pos: Pos2,
        params: Arc<MixerParams>,
        console: Option<Console>,
        audio: &AudioHandle,
    ) -> NodeId {
        let id = self.alloc_id();
        let title = self.next_title(if console.is_some() {
            "CONSOLE"
        } else {
            "MIXER"
        });
        if let Some(c) = console {
            params.set_count(c.channels);
        }
        params.assign_hw();
        let bypass = spawn(
            id,
            Slot::new(Box::new(Mixer::new(params.clone())), dsp::CHANNEL_OUTPUTS),
            audio,
        );
        let bus = self.alloc_id();
        spawn(
            bus,
            Slot::new(Box::new(MixerBus::new(params.clone())), dsp::BUS_OUTPUTS),
            audio,
        );
        self.nodes.push(Node {
            id,
            pos,
            title,
            accent: theme::MIXER_ACCENT,
            collapsed: false,
            bypass,
            kind: NodeKind::Mixer(MixerNode {
                channels: (0..params.channels())
                    .map(|_| MeterState::default())
                    .collect(),
                params,
                bus,
                master: Default::default(),
                sends: Default::default(),
                groups: Default::default(),
                returns: Default::default(),
                names: Vec::new(),
                bus_names: BusNames::default(),
                reveal: None,
                window: false,
                docked: false,
                console,
            }),
        });
        self.sync(audio);
        id
    }

    pub fn add_module(&mut self, kind: ModuleKind, pos: Pos2, audio: &AudioHandle) -> NodeId {
        self.add_module_with(pos, Arc::new(ModuleParams::new(kind)), audio)
    }

    pub fn add_module_with(
        &mut self,
        pos: Pos2,
        params: Arc<ModuleParams>,
        audio: &AudioHandle,
    ) -> NodeId {
        let id = self.alloc_id();
        let kind = params.kind;
        let accent = self.next_accent();
        let title = self.next_title(kind.def().prefix);
        let proc = kind.processor(params.clone(), audio);
        let bypass = spawn(id, Slot::new(proc, kind.def().outputs.len()), audio);
        let second = kind.second(params.clone(), audio).map(|proc| {
            let id = self.alloc_id();
            spawn(id, Slot::new(proc, 0), audio);
            id
        });
        self.nodes.push(Node {
            id,
            pos,
            title,
            accent,
            collapsed: false,
            bypass,
            kind: NodeKind::Module(ModuleNode::new(params, second)),
        });
        self.sync(audio);
        id
    }

    /// Loads a plugin (a VST3 bundle, or an Audio Unit by its pseudo-path)
    /// as a node. Runs plugin code (UI thread).
    pub fn add_plugin(
        &mut self,
        path: &Path,
        pos: Pos2,
        audio: &AudioHandle,
    ) -> Result<NodeId, String> {
        let loaded = match Format::of(path) {
            Format::Vst3 => {
                let host = match &mut self.plugin_host {
                    Some(h) => h,
                    None => self
                        .plugin_host
                        .insert(plugin::new_host(audio.info.sample_rate as f32)?),
                };
                plugin::load(host, path)?.into()
            }
            Format::AudioUnit { .. } => plugin::load_au(path, audio.info.sample_rate as f32)?,
        };
        Ok(self.add_plugin_loaded(loaded, pos, audio))
    }

    fn add_plugin_loaded(&mut self, loaded: LoadedAny, pos: Pos2, audio: &AudioHandle) -> NodeId {
        let LoadedAny {
            instance,
            meta,
            params,
        } = loaded;
        let id = self.alloc_id();
        let accent = self.next_accent();
        let title = self.next_title(&plugin_prefix(&meta.name));
        let instrument = meta.instrument;
        let shared = Arc::new(PluginShared {
            plugin: instance,
            meter: AtomicF32::new(0.0),
            midi_in: AtomicBool::new(instrument),
            editor_open: AtomicBool::new(false),
            missed: AtomicU32::new(0),
        });
        let (tx, rx) = mpsc::channel();
        let sample_rate = audio.info.sample_rate as f32;
        let proc = PluginProcessor::new(shared.clone(), rx, audio.midi.clone(), &meta, sample_rate);
        let bypass = spawn(id, Slot::new(Box::new(proc), 1), audio);
        #[allow(unused_mut)]
        let mut node = PluginNode::new(meta, params, shared, tx);
        #[cfg(target_os = "macos")]
        if let Instance::Au(unit) = &node.shared.plugin {
            node.au_params = unit
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .param_handle();
        }
        self.nodes.push(Node {
            id,
            pos,
            title,
            accent,
            collapsed: false,
            bypass,
            kind: NodeKind::Plugin(Box::new(node)),
        });
        self.sync(audio);
        id
    }

    /// Per frame, on the UI thread: keeps plugin nodes in step and destroys
    /// removed plugins once the audio thread has let go of them.
    /// Some plugin may have changed since the project was saved (its state
    /// is only read when saving).
    pub fn plugins_edited(&self) -> bool {
        self.nodes
            .iter()
            .any(|n| matches!(&n.kind, NodeKind::Plugin(p) if p.edited()))
    }

    pub fn service_plugins(&mut self, now: f64) {
        self.graveyard
            .retain(|shared| Arc::strong_count(shared) > 1);
        for n in &mut self.nodes {
            if let NodeKind::Plugin(p) = &mut n.kind {
                p.sync(now);
            }
        }
    }

    /// Clones a node with its current settings (not its cables).
    pub fn duplicate(&mut self, id: NodeId, audio: &AudioHandle) -> Option<NodeId> {
        let node = self.node(id)?;
        let pos = node.pos + Vec2::new(32.0, 32.0);
        let collapsed = node.collapsed;
        let bypassed = node.bypassed();
        let copy = match &node.kind {
            NodeKind::Osc(o) => {
                let p = OscParams::new();
                p.set_waveform(o.params.waveform());
                for i in 0..osc::COUNT {
                    p.set(i, o.params.get(i));
                }
                self.add_osc_with(pos, Arc::new(p), audio)
            }
            NodeKind::Mixer(m) => {
                let (console, names, bus_names) = (m.console, m.names.clone(), m.bus_names.clone());
                let copy = self.add_mixer_with(pos, Arc::new(m.params.copy()), console, audio);
                if let Some(NodeKind::Mixer(c)) = self.node_mut(copy).map(|n| &mut n.kind) {
                    c.names = names;
                    c.bus_names = bus_names;
                }
                copy
            }
            NodeKind::Plugin(p) => {
                let (path, state, pinned) = (p.meta.path.clone(), p.save_state(), p.pinned.clone());
                let midi = p.shared.midi_in.load(Ordering::Relaxed);
                let copy = self.add_plugin(&path, pos, audio).ok()?;
                if let Some(NodeKind::Plugin(q)) = self.node_mut(copy).map(|n| &mut n.kind) {
                    if let Some(state) = state {
                        let _ = q.load_state(&state);
                    }
                    q.pinned = pinned;
                    q.shared.midi_in.store(midi, Ordering::Relaxed);
                }
                copy
            }
            NodeKind::Module(m) => {
                let p = Arc::new(m.params.duplicate());
                let target = m.target;
                let copy = self.add_module_with(pos, p, audio);
                self.set_target(copy, target);
                copy
            }
        };
        self.set_collapsed(copy, collapsed);
        if let Some(n) = self.node(copy) {
            n.set_bypass(bypassed);
        }
        Some(copy)
    }

    pub fn set_collapsed(&mut self, id: NodeId, collapsed: bool) {
        if let Some(n) = self.nodes.iter_mut().find(|n| n.id == id) {
            n.collapsed = collapsed;
        }
    }

    pub fn toggle_collapsed(&mut self, id: NodeId) {
        if let Some(n) = self.nodes.iter_mut().find(|n| n.id == id) {
            n.collapsed = !n.collapsed;
        }
    }

    /// Collapses or expands every node and module.
    pub fn set_all_collapsed(&mut self, collapsed: bool) {
        for n in &mut self.nodes {
            n.collapsed = collapsed;
        }
        for g in &mut self.groups {
            g.collapsed = collapsed;
        }
    }

    pub fn remove_node(&mut self, id: NodeId, audio: &AudioHandle) {
        let second = match self.node(id).map(|n| &n.kind) {
            Some(NodeKind::Mixer(m)) => Some(m.bus),
            Some(NodeKind::Module(m)) => m.second,
            _ => None,
        };
        if let Some(i) = self.nodes.iter().position(|n| n.id == id)
            && let NodeKind::Plugin(mut p) = self.nodes.remove(i).kind
        {
            p.window = None; // closes the editor first
            self.graveyard.push(p.shared.clone());
        }
        self.cables.retain(|c| c.from.node != id && c.to.node != id);
        for g in &mut self.groups {
            g.members.retain(|m| *m != id);
        }
        self.groups.retain(|g| !g.members.is_empty());
        self.tracks.forget(id);
        self.midi_map.retain(|b| b.target.node != id);
        if self.learn.armed.is_some_and(|(t, _)| t.node == id) {
            self.learn.armed = None;
        }
        for n in &mut self.nodes {
            if let NodeKind::Module(m) = &mut n.kind
                && m.target.is_some_and(|t| t.node == id)
            {
                m.target = None;
            }
        }
        self.sync(audio);
        audio.send(Command::RemoveNode(id));
        if let Some(second) = second {
            audio.send(Command::RemoveNode(second));
        }
    }

    pub fn move_nodes(&mut self, ids: &HashSet<NodeId>, delta: Vec2) {
        for n in self.nodes.iter_mut().filter(|n| ids.contains(&n.id)) {
            n.pos += delta;
        }
    }

    /// Copies nodes with their settings and the cables between them. Modules
    /// whose members are all copied are copied too. Returns the new nodes.
    pub fn duplicate_nodes(&mut self, ids: &[NodeId], audio: &AudioHandle) -> Vec<NodeId> {
        let mut copies = HashMap::new();
        for &id in ids {
            if let Some(new) = self.duplicate(id, audio) {
                copies.insert(id, new);
            }
        }
        let inner: Vec<Cable> = self
            .cables
            .iter()
            .filter(|c| copies.contains_key(&c.from.node) && copies.contains_key(&c.to.node))
            .copied()
            .collect();
        for c in inner {
            let from = PortRef {
                node: copies[&c.from.node],
                port: c.from.port,
            };
            let to = PortRef {
                node: copies[&c.to.node],
                port: c.to.port,
            };
            self.connect(from, to, audio);
        }
        // MIDI mappings inside the copied set follow the copies.
        for &new in copies.values() {
            if let Some(t) = self.target_of(new)
                && let Some(&moved) = copies.get(&t.node)
            {
                self.set_target(
                    new,
                    Some(Target {
                        node: moved,
                        param: t.param,
                    }),
                );
            }
        }
        let groups: Vec<(Vec<NodeId>, bool)> = self
            .groups
            .iter()
            .filter(|g| g.members.iter().all(|m| copies.contains_key(m)))
            .map(|g| (g.members.iter().map(|m| copies[m]).collect(), g.collapsed))
            .collect();
        for (members, collapsed) in groups {
            if let Some(gid) = self.create_group(&members) {
                self.set_group_collapsed(gid, collapsed);
            }
        }
        ids.iter()
            .filter_map(|id| copies.get(id).copied())
            .collect()
    }

    // --- MIDI mapping ---------------------------------------------------------

    /// "FILTER 1 · CUTOFF".
    pub fn target_label(&self, t: Target) -> Option<String> {
        let n = self.node(t.node)?;
        Some(format!("{} · {}", n.title, n.param_name(t.param)?))
    }

    pub fn target_of(&self, id: NodeId) -> Option<Target> {
        match &self.node(id)?.kind {
            NodeKind::Module(m) => m.target,
            _ => None,
        }
    }

    /// Points a MIDI node at a control (or unmaps it with `None`).
    pub fn set_target(&mut self, midi_node: NodeId, target: Option<Target>) {
        if let Some(NodeKind::Module(m)) = self.node_mut(midi_node).map(|n| &mut n.kind) {
            m.target = target;
            m.midi_seen = None;
        }
    }

    /// Finishes MIDI learn and moves mapped controls. Only messages that
    /// arrive after a mapping is made move its control.
    pub fn update_midi(&mut self, midi: &MidiState) {
        let mut writes = Vec::new();
        for node in &mut self.nodes {
            let NodeKind::Module(m) = &mut node.kind else {
                continue;
            };
            let p = &m.params;
            let (seq, write) = match p.kind {
                ModuleKind::MidiCc => {
                    let (count, channel, number) = midi.last_cc();
                    if !p.toggled() {
                        m.learn_from = None;
                    } else if m.learn_from.is_none() {
                        m.learn_from = Some(count);
                    } else if m.learn_from != Some(count) {
                        p.set(midi_cc::CC, number as f32);
                        p.set(midi_cc::CHANNEL, channel as f32);
                        p.set_toggle(false);
                        m.learn_from = None;
                        m.midi_seen = None;
                    }
                    let (channel, number) = midi_cc::address(p);
                    let (value, seq) = midi.cc(channel, number);
                    (seq, Write::Norm(value))
                }
                ModuleKind::MidiNote if p.viz[midi_note::CABLE].get() > 0.5 => {
                    // Played from a MIDI cable: the processor reports the notes.
                    let seq = p.viz[midi_note::SEQ].get() as u32 | 1 << 31;
                    (seq, Write::Note(p.viz[midi_note::NOTE].get().max(0.0)))
                }
                ModuleKind::MidiNote => {
                    let key = midi.note(midi_note::channel(p));
                    (key.seq, Write::Note(midi_note::played_note(p, key.note)))
                }
                _ => continue,
            };
            if let Some(target) = m.target
                && m.midi_seen.is_some_and(|seen| seen != seq)
            {
                writes.push((target, write));
            }
            m.midi_seen = Some(seq);
        }
        // MIDI learn: the armed control takes the next controller moved.
        let (count, channel, number) = midi.last_cc();
        match self.learn.armed {
            Some((t, None)) => self.learn.armed = Some((t, Some(count))),
            Some((t, Some(since))) if since != count => {
                self.bind(channel as u8, number as u8, t);
                self.learn.armed = None;
            }
            _ => {}
        }
        for b in &self.midi_map {
            let (value, seq) = midi.cc(b.channel as usize, b.cc as usize);
            let seen = self.midi_map_seen.insert((b.channel, b.cc), seq);
            if seen.is_some_and(|s| s != seq) {
                writes.push((b.target, Write::Norm(value)));
            }
        }
        for (target, write) in writes {
            self.write_param(target, write);
        }
    }

    /// Binds CC `cc` on `channel` to `target`, replacing whatever that
    /// controller or that control had.
    pub fn bind(&mut self, channel: u8, cc: u8, target: Target) {
        self.midi_map
            .retain(|b| (b.channel, b.cc) != (channel, cc) && b.target != target);
        self.midi_map.push(MidiBinding {
            channel,
            cc,
            target,
        });
        self.midi_map_seen.remove(&(channel, cc));
    }

    /// Forgets `target`'s controller, if it has one.
    pub fn unbind(&mut self, target: Target) {
        self.midi_map.retain(|b| b.target != target);
    }

    /// The controller bound to `target`, if any.
    #[cfg(test)]
    pub fn binding(&self, target: Target) -> Option<&MidiBinding> {
        self.midi_map.iter().find(|b| b.target == target)
    }

    fn write_param(&self, t: Target, write: Write) {
        let Some(node) = self.node(t.node) else {
            return;
        };
        let norm = match write {
            Write::Norm(n) => n,
            Write::Note(note) => note / 127.0,
        };
        // A note sets pitch knobs to its frequency and semitone knobs to its
        // distance from middle C; anything else follows the key's position.
        let value = |spec: &ParamSpec| match (write, spec.unit) {
            (Write::Note(note), Unit::Hz) => note_hz(note).clamp(spec.min, spec.max),
            (Write::Note(note), Unit::Semitones) if spec.bipolar => {
                (note - 60.0).clamp(spec.min, spec.max)
            }
            _ => spec.denorm(norm),
        };
        match (&node.kind, t.param) {
            (NodeKind::Osc(o), ParamRef::Osc(i)) if i < osc::COUNT => {
                o.params.set(i, value(&OSC_PARAMS[i]))
            }
            (NodeKind::Module(m), ParamRef::Module(i)) => {
                if let Some(spec) = m.params.kind.def().params.get(i) {
                    m.params.set(i, value(spec));
                }
            }
            (NodeKind::Mixer(m), ParamRef::Fader(ch)) if ch < m.params.channels() => {
                m.params.fader[ch].set(norm)
            }
            (NodeKind::Mixer(m), ParamRef::Pan(ch)) if ch < m.params.channels() => {
                m.params.pan[ch].set(norm * 2.0 - 1.0)
            }
            (NodeKind::Mixer(m), ParamRef::Aux(ch)) if ch < m.params.channels() => {
                m.params.aux[ch].set(norm)
            }
            (NodeKind::Mixer(m), ParamRef::Master) => m.params.master.set(norm),
            (NodeKind::Mixer(m), ParamRef::AuxMaster) => m.params.aux_master.set(norm),
            (NodeKind::Mixer(m), ParamRef::Send(s, ch))
                if (1..SENDS as u8).contains(&s) && ch < m.params.channels() =>
            {
                m.params.send(s as usize)[ch].set(norm)
            }
            (NodeKind::Mixer(m), ParamRef::SendMaster(s)) if (1..SENDS as u8).contains(&s) => {
                m.params.send_master(s as usize).set(norm)
            }
            (NodeKind::Mixer(m), ParamRef::Trim(ch)) if ch < m.params.channels() => {
                m.params.trim[ch].set((norm * 48.0 - 24.0).round())
            }
            (NodeKind::Mixer(m), ParamRef::Return(i)) if i < RETURNS => {
                m.params.returns[i].fader.set(norm)
            }
            (NodeKind::Mixer(m), ParamRef::ReturnPan(i)) if i < RETURNS => {
                m.params.returns[i].pan.set(norm * 2.0 - 1.0)
            }
            (NodeKind::Mixer(m), ParamRef::Group(i)) if i < GROUPS => {
                m.params.groups[i].fader.set(norm)
            }
            (NodeKind::Mixer(m), ParamRef::GroupPan(i)) if i < GROUPS => {
                m.params.groups[i].pan.set(norm * 2.0 - 1.0)
            }
            (NodeKind::Plugin(p), ParamRef::Plugin(id)) => {
                p.send_param(id, norm as f64);
            }
            _ => {}
        }
    }

    // --- Modules (groups of nodes) ------------------------------------------

    pub fn group(&self, id: GroupId) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }

    fn group_mut(&mut self, id: GroupId) -> Option<&mut Group> {
        self.groups.iter_mut().find(|g| g.id == id)
    }

    pub fn group_of(&self, node: NodeId) -> Option<&Group> {
        self.groups.iter().find(|g| g.members.contains(&node))
    }

    /// Gathers nodes into a new module; they leave any module they were in.
    pub fn create_group(&mut self, members: &[NodeId]) -> Option<GroupId> {
        let mut list: Vec<NodeId> = Vec::new();
        for &id in members {
            if self.node(id).is_some() && !list.contains(&id) {
                list.push(id);
            }
        }
        if list.is_empty() {
            return None;
        }
        for g in &mut self.groups {
            g.members.retain(|m| !list.contains(m));
        }
        self.groups.retain(|g| !g.members.is_empty());

        let n = self
            .groups
            .iter()
            .filter_map(|g| g.title.strip_prefix("MODULE")?.trim().parse::<usize>().ok())
            .max()
            .unwrap_or(0);
        self.next_group += 1;
        let id = self.next_group;
        self.groups.push(Group {
            id,
            title: format!("MODULE {}", n + 1),
            members: list,
            collapsed: false,
        });
        Some(id)
    }

    /// Dissolves a module, keeping its nodes.
    pub fn ungroup(&mut self, id: GroupId) {
        self.groups.retain(|g| g.id != id);
    }

    /// The Mixer channel node `id` plays into, following its cables
    /// downstream (through effects): the nearest one. None for Mixers and
    /// Consoles, and for nodes only heard through an FX return.
    pub fn mixer_channel_of(&self, id: NodeId) -> Option<(NodeId, usize)> {
        if matches!(self.node(id)?.kind, NodeKind::Mixer(_)) {
            return None;
        }
        let mut seen = HashSet::new();
        let mut queue = VecDeque::from([id]);
        while let Some(n) = queue.pop_front() {
            if !seen.insert(n) {
                continue;
            }
            for c in self.cables.iter().filter(|c| c.from.node == n) {
                let Some(dst) = self.node(c.to.node) else {
                    continue;
                };
                match &dst.kind {
                    NodeKind::Mixer(m) if m.console.is_none() => {
                        if c.to.port < RETURN_PORT && c.to.port < m.params.count() {
                            return Some((dst.id, c.to.port));
                        }
                    }
                    NodeKind::Mixer(_) => {}
                    _ => queue.push_back(dst.id),
                }
            }
        }
        None
    }

    /// The nodes cabled to `id`: the ones it feeds (`downstream`) or the
    /// ones feeding it, by port, then from the top of the board down.
    pub fn neighbours(&self, id: NodeId, downstream: bool) -> Vec<NodeId> {
        let mut found: Vec<(usize, f32, NodeId)> = self
            .cables
            .iter()
            .filter_map(|c| {
                let (here, there) = if downstream { (c.from, c.to) } else { (c.to, c.from) };
                if here.node != id || there.node == id {
                    return None;
                }
                Some((here.port, self.node(there.node)?.pos.y, there.node))
            })
            .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let mut out = Vec::new();
        for (_, _, n) in found {
            if !out.contains(&n) {
                out.push(n);
            }
        }
        out
    }

    /// Opens the MixConsole of the Mixer node `id` plays into, with its
    /// channel brought into view and flashing. False if it plays into none.
    pub fn reveal_in_mixer(&mut self, id: NodeId) -> bool {
        let Some((mixer, ch)) = self.mixer_channel_of(id) else {
            return false;
        };
        if let Some(NodeKind::Mixer(m)) = self.node_mut(mixer).map(|n| &mut n.kind) {
            m.window = true;
            m.reveal = Some(Reveal { ch, since: None });
        }
        true
    }

    /// Gives node `id` a name of its own (its kind stays what it is).
    pub fn rename_node(&mut self, id: NodeId, title: &str) {
        let title = title.trim();
        if let Some(n) = self.node_mut(id)
            && !title.is_empty()
        {
            n.title = title.to_owned();
        }
    }

    pub fn rename_group(&mut self, id: GroupId, title: &str) {
        if let Some(g) = self.group_mut(id) {
            g.title = title.to_owned();
        }
    }

    pub fn set_group_collapsed(&mut self, id: GroupId, collapsed: bool) {
        if let Some(g) = self.group_mut(id) {
            g.collapsed = collapsed;
        }
    }

    /// The ports linking a module to the rest of the patch: member inputs not
    /// fed by another member, and member outputs that are unused or feed
    /// something outside. A collapsed module shows exactly these.
    pub fn exposed_ports(&self, g: &Group) -> (Vec<PortRef>, Vec<PortRef>) {
        let inside = |n: NodeId| g.members.contains(&n);
        let (mut ins, mut outs) = (Vec::new(), Vec::new());
        for node in g.members.iter().filter_map(|m| self.node(*m)) {
            for port in node.input_ports() {
                let pr = PortRef {
                    node: node.id,
                    port,
                };
                if !self
                    .cables
                    .iter()
                    .any(|c| c.to == pr && inside(c.from.node))
                {
                    ins.push(pr);
                }
            }
            for port in node.output_ports() {
                let pr = PortRef {
                    node: node.id,
                    port,
                };
                let mut uses = self.cables.iter().filter(|c| c.from == pr).peekable();
                let used = uses.peek().is_some();
                if !used || uses.any(|c| !inside(c.to.node)) {
                    outs.push(pr);
                }
            }
        }
        (ins, outs)
    }

    /// Connects an output to an input, replacing whatever fed that input.
    /// Refuses connections that would create a feedback loop.
    pub fn connect(&mut self, from: PortRef, to: PortRef, audio: &AudioHandle) -> bool {
        // MIDI only into MIDI, audio only into audio, between ports that exist.
        let exists = self
            .node(from.node)
            .is_some_and(|n| n.output_ports().contains(&from.port))
            && self
                .node(to.node)
                .is_some_and(|n| n.input_ports().contains(&to.port));
        if !exists || is_midi(from.port) != is_midi(to.port) || self.would_loop(from, to) {
            return false;
        }
        self.cables.retain(|c| c.to != to);
        self.cables.push(Cable { from, to });
        self.sync(audio);
        true
    }

    pub fn disconnect(&mut self, cable: Cable, audio: &AudioHandle) {
        self.cables.retain(|c| *c != cable);
        self.sync(audio);
    }

    /// Puts back cables taken with `cables.clone()` (an edit that could not
    /// be finished, see `tracks`).
    pub fn set_cables(&mut self, cables: Vec<Cable>, audio: &AudioHandle) {
        self.cables = cables;
        self.sync(audio);
    }

    /// Cables a Console would lose in shape `c` (its inputs past
    /// `c.channels`).
    pub fn console_losses(&self, id: NodeId, c: Console) -> usize {
        self.cables
            .iter()
            .filter(|k| k.to.node == id && !is_midi(k.to.port) && k.to.port >= c.channels)
            .count()
    }

    /// Reshapes a Console, unplugging the inputs it no longer has.
    pub fn set_console(&mut self, id: NodeId, c: Console, audio: &AudioHandle) {
        let Some(NodeKind::Mixer(m)) = self.node_mut(id).map(|n| &mut n.kind) else {
            return;
        };
        if m.console.is_none() {
            return;
        }
        m.console = Some(c);
        m.params.set_count(c.channels);
        self.cables
            .retain(|k| k.to.node != id || is_midi(k.to.port) || k.to.port < c.channels);
        self.sync(audio);
    }

    /// Does cable `c` bring back to a MIDI I/O node what it sent out on the
    /// board (a device playing itself through an arpeggiator)? Allowed, as
    /// its halves are apart, but a loop to whoever walks the cables.
    pub fn midi_return(&self, c: &Cable) -> bool {
        let halves = matches!(self.node(c.to.node).map(|n| &n.kind),
            Some(NodeKind::Module(m)) if m.second.is_some());
        if !halves {
            return false;
        }
        let mut stack = vec![c.to.node];
        let mut seen = HashSet::new();
        while let Some(n) = stack.pop() {
            if n == c.from.node {
                return true;
            }
            if seen.insert(n) {
                stack.extend(self.cables.iter().filter(|k| k.from.node == n).map(|k| k.to.node));
            }
        }
        false
    }

    /// Would a cable from `from` to `to` close a loop? Mixers and MIDI I/O
    /// count as two stages (see `dsp::Mixer`): a send may go through effects and come
    /// back on the same mixer's returns.
    pub fn would_loop(&self, from: PortRef, to: PortRef) -> bool {
        let (a, _) = self.engine_src(from);
        let (b, _) = self.engine_dst(to);
        a == b || self.engine_reaches(b, a)
    }

    /// The engine node and output that make output `p`: a mixer's OUT
    /// comes from its bus stage.
    fn engine_src(&self, p: PortRef) -> (NodeId, usize) {
        match self.node(p.node).map(|n| &n.kind) {
            Some(NodeKind::Mixer(m)) if p.port == 0 => (m.bus, 0),
            _ => (p.node, p.port),
        }
    }

    /// The engine node and input that take input `p`: a Mixer's returns go
    /// to its bus stage.
    fn engine_dst(&self, p: PortRef) -> (NodeId, usize) {
        match self.node(p.node).map(|n| &n.kind) {
            Some(NodeKind::Mixer(m))
                if m.console.is_none() && !is_midi(p.port) && p.port >= RETURN_PORT =>
            {
                (m.bus, dsp::BUS_RETURN_IN + p.port - RETURN_PORT)
            }
            Some(NodeKind::Module(m)) if is_midi(p.port) => (m.second.unwrap_or(p.node), p.port),
            _ => (p.node, p.port),
        }
    }

    /// Every connection between engine nodes: the cables, and each mixer's
    /// channel stage into its bus stage.
    fn engine_edges(&self) -> Vec<(NodeId, NodeId)> {
        self.cables
            .iter()
            .map(|c| (self.engine_src(c.from).0, self.engine_dst(c.to).0))
            .chain(self.nodes.iter().filter_map(|n| match &n.kind {
                NodeKind::Mixer(m) => Some((n.id, m.bus)),
                _ => None,
            }))
            .collect()
    }

    /// Is there a path from engine node `start` to `target`?
    fn engine_reaches(&self, start: NodeId, target: NodeId) -> bool {
        let edges = self.engine_edges();
        let mut stack = vec![start];
        let mut seen = HashSet::new();
        while let Some(n) = stack.pop() {
            if n == target {
                return true;
            }
            if seen.insert(n) {
                stack.extend(edges.iter().filter(|e| e.0 == n).map(|e| e.1));
            }
        }
        false
    }

    pub fn bring_to_front(&mut self, id: NodeId) {
        if let Some(i) = self.nodes.iter().position(|n| n.id == id) {
            let n = self.nodes.remove(i);
            self.nodes.push(n);
        }
    }

    /// The nodes whose work counts: mixers that feed the device (OUT
    /// unpatched), nodes that work for their own sake (see
    /// [`Node::runs_unheard`]), and every node with a path of cables, audio
    /// or MIDI, into one of them. The engine lets the others rest.
    pub fn heard(&self) -> HashSet<NodeId> {
        let mut stack: Vec<NodeId> = self
            .nodes
            .iter()
            .filter(|n| {
                // A mixer is heard through the device: its main output, or
                // outputs straight to hardware pairs.
                let sink = match &n.kind {
                    NodeKind::Mixer(m) => {
                        !self.cables.iter().any(|c| {
                            c.from
                                == PortRef {
                                    node: n.id,
                                    port: 0,
                                }
                        }) || !m.params.hw_pairs().is_empty()
                    }
                    _ => false,
                };
                sink || n.runs_unheard()
            })
            .map(|n| n.id)
            .collect();
        let mut seen = HashSet::with_capacity(self.nodes.len());
        while let Some(id) = stack.pop() {
            if seen.insert(id) {
                stack.extend(
                    self.cables
                        .iter()
                        .filter(|c| c.to.node == id)
                        .map(|c| c.from.node),
                );
            }
        }
        seen
    }

    /// Sends a topologically sorted processing order to the engine (Kahn).
    /// Each mixer is two engine nodes: its channel stage (the node's id),
    /// then its bus stage.
    fn sync(&self, audio: &AudioHandle) {
        let heard = self.heard();
        let mut entries: Vec<TopoEntry> = Vec::with_capacity(self.nodes.len() + 4);
        for n in &self.nodes {
            let listened = heard.contains(&n.id);
            let mut entry = TopoEntry {
                id: n.id,
                inputs: [None; MAX_INPUTS],
                midi_input: None,
                sink: false,
                hw: Vec::new(),
                heard: listened,
            };
            if let NodeKind::Mixer(m) = &n.kind {
                let slots = m.params.assign_hw();
                entry.hw = slots
                    .iter()
                    .map(|&(s, pair)| (dsp::CHANNEL_HW_PORT + s, pair))
                    .collect();
                let mut inputs = [None; MAX_INPUTS];
                inputs[0] = Some((n.id, dsp::MAIN_SUM));
                for g in 0..GROUPS {
                    inputs[dsp::BUS_GROUP_IN + g] = Some((n.id, dsp::GROUP_PORT + g));
                }
                // The main mix feeds the device unless OUT is patched.
                let sink = !self.cables.iter().any(|c| c.from == PortRef { node: n.id, port: 0 });
                entries.push(entry);
                entries.push(TopoEntry {
                    id: m.bus,
                    inputs,
                    midi_input: None,
                    sink,
                    hw: slots
                        .iter()
                        .map(|&(s, pair)| (dsp::BUS_HW_PORT + s, pair))
                        .collect(),
                    heard: listened,
                });
                continue;
            }
            entries.push(entry);
            if let NodeKind::Module(ModuleNode { second: Some(id), .. }) = n.kind {
                entries.push(TopoEntry {
                    id,
                    inputs: [None; MAX_INPUTS],
                    midi_input: None,
                    sink: false,
                    hw: Vec::new(),
                    heard: listened,
                });
            }
        }
        let place: HashMap<NodeId, usize> =
            entries.iter().enumerate().map(|(i, e)| (e.id, i)).collect();
        for c in &self.cables {
            let (src, sport) = self.engine_src(c.from);
            let (dst, dport) = self.engine_dst(c.to);
            let Some(&i) = place.get(&dst) else {
                continue;
            };
            if is_midi(c.to.port) {
                entries[i].midi_input = Some(src);
            } else if dport < MAX_INPUTS {
                entries[i].inputs[dport] = Some((src, sport));
            }
        }
        // Who feeds whom, one edge per input.
        let mut indegree = vec![0usize; entries.len()];
        let mut next: Vec<Vec<usize>> = vec![Vec::new(); entries.len()];
        for (i, e) in entries.iter().enumerate() {
            let sources = e.inputs.iter().flatten().map(|s| s.0).chain(e.midi_input);
            for src in sources {
                if let Some(&j) = place.get(&src) {
                    indegree[i] += 1;
                    next[j].push(i);
                }
            }
        }
        let mut ready: Vec<usize> = (0..entries.len())
            .filter(|&i| indegree[i] == 0)
            .rev()
            .collect();
        let mut sorted = Vec::with_capacity(entries.len());
        while let Some(i) = ready.pop() {
            sorted.push(i);
            for &j in &next[i] {
                indegree[j] -= 1;
                if indegree[j] == 0 {
                    ready.push(j);
                }
            }
        }
        let mut slots: Vec<Option<TopoEntry>> = entries.into_iter().map(Some).collect();
        let order = sorted
            .into_iter()
            .filter_map(|i| slots[i].take())
            .collect();
        audio.send(Command::SetTopology(Box::new(Topology::new(order))));
    }

    /// Sends the processing order again, after a change the engine must
    /// know of (a mixer's routing to hardware outputs).
    pub fn resync(&self, audio: &AudioHandle) {
        self.sync(audio);
    }

    /// Opens or closes a Mixer's MixConsole.
    pub fn toggle_mix_console(&mut self, id: NodeId) {
        if let Some(NodeKind::Mixer(m)) = self.node_mut(id).map(|n| &mut n.kind) {
            m.window = !m.window;
        }
    }

    /// Puts a Mixer's MixConsole in the dock under the board, or back in a
    /// window of its own; either way it is shown.
    pub fn dock_mix_console(&mut self, id: NodeId, docked: bool) {
        if let Some(NodeKind::Mixer(m)) = self.node_mut(id).map(|n| &mut n.kind) {
            m.docked = docked;
            m.window = true;
        }
    }

    /// Sets how many channels a Mixer has, unplugging those it loses.
    pub fn set_mixer_channels(&mut self, id: NodeId, n: usize, audio: &AudioHandle) {
        let Some(NodeKind::Mixer(m)) = self.node(id).map(|n| &n.kind) else {
            return;
        };
        if m.console.is_some() {
            return;
        }
        m.params.set_count(n);
        let n = m.params.count();
        self.cables.retain(|k| {
            k.to.node != id || is_midi(k.to.port) || k.to.port < n || k.to.port >= RETURN_PORT
        });
        self.sync(audio);
    }
}

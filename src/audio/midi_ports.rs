//! The system's MIDI ports, for the MIDI I/O nodes: which device a node
//! listens or sends to, and the thread that sends.
//!
//! Ports are known by name everywhere the user sees them (panels, project
//! files) and by a small number on the audio thread ([`port_id`]).
//!
//! **Sending.** Nodes push their messages, each with the time it is heard,
//! onto a bounded queue ([`MidiOut::send`]: no lock, no allocation). A thread
//! of its own holds the connections and sends each message at its time, as
//! the clock does (see `sync`), so notes sent out keep the timing they have
//! within an audio buffer and stay with the clock sent alongside. It also
//! remembers which notes are sounding on each port, to end them when the
//! port is let go or the app quits.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use super::sync::now_ns;

/// No port.
pub const NONE: u8 = 0;
/// Every input at once.
pub const ANY: u8 = 255;
/// How [`ANY`] is written in a project file.
pub const ANY_NAME: &str = "*";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Every port name met so far; a port's number is its place here plus one.
static NAMES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The number that stands for port `name` while the app runs (empty: none).
pub fn port_id(name: &str) -> u8 {
    match name {
        "" => return NONE,
        ANY_NAME => return ANY,
        _ => {}
    }
    let mut names = lock(&NAMES);
    let i = names.iter().position(|n| n == name).unwrap_or_else(|| {
        names.push(name.to_owned());
        names.len() - 1
    });
    // Past 253 different names in one session: no port.
    u8::try_from(i + 1).ok().filter(|&id| id != ANY).unwrap_or(NONE)
}

/// The ports present now, and why one could not be opened.
#[derive(Clone, Default, Debug)]
pub struct System {
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    /// Outputs that refused to open, with the reason.
    pub failed: Vec<(String, String)>,
}

static SYSTEM: Mutex<System> = Mutex::new(System {
    inputs: Vec::new(),
    outputs: Vec::new(),
    failed: Vec::new(),
});

/// What the panels show (a copy).
pub fn system() -> System {
    lock(&SYSTEM).clone()
}

pub fn set_inputs(names: Vec<String>) {
    lock(&SYSTEM).inputs = names;
}

pub fn set_outputs(names: Vec<String>) {
    lock(&SYSTEM).outputs = names;
}

/// Which port of a node: see [`Choice`].
pub const INPUT: usize = 0;
pub const OUTPUT: usize = 1;

/// The ports a MIDI I/O node uses, by name for the UI and the project and
/// by number for the audio thread (empty on every other module).
#[derive(Default)]
pub struct Choice {
    names: Mutex<[String; 2]>,
    ids: [AtomicU8; 2],
    /// Bumped by PANIC.
    pub panics: AtomicU32,
}

impl Choice {
    pub fn name(&self, side: usize) -> String {
        lock(&self.names)[side].clone()
    }

    pub fn id(&self, side: usize) -> u8 {
        self.ids[side].load(Relaxed)
    }

    pub fn set(&self, side: usize, name: &str) {
        lock(&self.names)[side] = name.to_owned();
        self.ids[side].store(port_id(name), Relaxed);
    }
}

/// A message on its way out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    /// When it is heard (see `sync::now_ns`).
    pub at_ns: u64,
    pub port: u8,
    pub data: [u8; 3],
}

/// Messages waiting for the sending thread, at most (more are dropped).
const QUEUE: usize = 8192;

enum Control {
    /// The ports to hold open: (number, name).
    Open(Vec<(u8, String)>),
    Quit,
}

/// The way out for the nodes' MIDI.
pub struct MidiOut {
    tx: SyncSender<Event>,
    control: Sender<Control>,
    thread: Mutex<Option<JoinHandle<()>>>,
    /// Without a thread, for tests and offline rendering: what was sent.
    #[cfg(test)]
    kept: Mutex<Option<Receiver<Event>>>,
}

impl MidiOut {
    pub fn start() -> Self {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let (control, commands) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("midi-out".into())
            .spawn(move || run(rx, commands))
            .ok();
        Self {
            tx,
            control,
            thread: Mutex::new(thread),
            #[cfg(test)]
            kept: Mutex::new(None),
        }
    }

    /// Sends nowhere: the messages wait to be read with [`Self::take`].
    #[cfg(test)]
    pub fn offline() -> Self {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        Self {
            tx,
            control: mpsc::channel().0,
            thread: Mutex::new(None),
            kept: Mutex::new(Some(rx)),
        }
    }

    #[cfg(test)]
    pub fn take(&self) -> Vec<Event> {
        lock(&self.kept).as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default()
    }

    /// Queues a message. Safe on the audio threads.
    pub fn send(&self, e: Event) {
        let _ = self.tx.try_send(e);
    }

    /// Holds exactly these outputs open (those present; call it again when
    /// ports come and go). A port let go has its notes ended.
    pub fn open(&self, ports: Vec<(u8, String)>) {
        let _ = self.control.send(Control::Open(ports));
    }

    /// Ends every sounding note and closes the ports.
    pub fn shut_down(&self) {
        let _ = self.control.send(Control::Quit);
        if let Some(t) = lock(&self.thread).take() {
            let _ = t.join();
        }
    }
}

impl Drop for MidiOut {
    fn drop(&mut self) {
        self.shut_down();
    }
}

/// Messages in the order they are due, and the notes sounding on each port.
#[derive(Default)]
struct Outbox {
    waiting: BinaryHeap<Reverse<(u64, u64, u8, [u8; 3])>>,
    /// Arrival order, to keep messages due together in it.
    arrived: u64,
    /// Per port and note: the channels it sounds on, a bit each.
    sounding: HashMap<u8, [u16; 128]>,
}

impl Outbox {
    fn push(&mut self, e: Event) {
        self.arrived += 1;
        self.waiting
            .push(Reverse((e.at_ns, self.arrived, e.port, e.data)));
    }

    /// The next message due by `now`.
    fn due(&mut self, now: u64) -> Option<(u8, [u8; 3])> {
        if self.waiting.peek()?.0.0 > now {
            return None;
        }
        let Reverse((_, _, port, data)) = self.waiting.pop()?;
        let notes = self.sounding.entry(port).or_insert([0; 128]);
        let bit = 1u16 << (data[0] & 0x0F);
        let note = &mut notes[data[1] as usize & 0x7F];
        match data[0] & 0xF0 {
            0x90 if data[2] > 0 => *note |= bit,
            0x80 | 0x90 => *note &= !bit,
            _ => {}
        }
        Some((port, data))
    }

    fn next(&self) -> Option<u64> {
        self.waiting.peek().map(|e| e.0.0)
    }

    /// Forgets what waits for `port`; the note-offs it still needs.
    fn silence(&mut self, port: u8) -> Vec<[u8; 3]> {
        self.waiting.retain(|e| e.0.2 != port);
        let notes = self.sounding.remove(&port).unwrap_or([0; 128]);
        let channels = |mask: u16| (0..16u8).filter(move |c| mask & (1 << c) != 0);
        notes
            .iter()
            .enumerate()
            .flat_map(|(n, &mask)| channels(mask).map(move |c| [0x80 | c, n as u8, 0]))
            .collect()
    }
}

/// A message's bytes: program change and channel pressure have only two.
pub fn bytes(data: &[u8; 3]) -> &[u8] {
    match data[0] & 0xF0 {
        0xC0 | 0xD0 => &data[..2],
        _ => data,
    }
}

type Connection = (u8, String, midir::MidiOutputConnection);

fn connect(name: &str) -> Result<midir::MidiOutputConnection, String> {
    let out = midir::MidiOutput::new("AudioBoard").map_err(|e| e.to_string())?;
    let port = out
        .ports()
        .into_iter()
        .find(|p| out.port_name(p).ok().as_deref() == Some(name))
        .ok_or("not connected")?;
    out.connect(&port, "AudioBoard out").map_err(|e| e.to_string())
}

fn run(rx: Receiver<Event>, commands: Receiver<Control>) {
    super::sync::timing_thread();
    let mut conns: Vec<Connection> = Vec::new();
    let mut box_ = Outbox::default();
    loop {
        // With no port open there is nothing to be on time for.
        let command = if conns.is_empty() {
            match commands.recv_timeout(Duration::from_millis(50)) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => Some(Control::Quit),
            }
        } else {
            match commands.try_recv() {
                Ok(c) => Some(c),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Control::Quit),
            }
        };
        if let Some(command) = command {
            let wanted = match &command {
                Control::Open(ports) => ports.as_slice(),
                Control::Quit => &[],
            };
            conns.retain_mut(|(id, _, conn)| {
                let keep = wanted.iter().any(|(w, _)| w == id);
                if !keep {
                    for off in box_.silence(*id) {
                        let _ = conn.send(&off);
                    }
                }
                keep
            });
            if matches!(command, Control::Quit) {
                return;
            }
            let mut failed = Vec::new();
            for (id, name) in wanted {
                if conns.iter().any(|c| c.0 == *id) {
                    continue;
                }
                match connect(name) {
                    Ok(conn) => conns.push((*id, name.clone(), conn)),
                    Err(e) => failed.push((name.clone(), e)),
                }
            }
            lock(&SYSTEM).failed = failed;
        }
        for e in rx.try_iter() {
            // Nobody there: dropped, not kept for later.
            if conns.iter().any(|c| c.0 == e.port) {
                box_.push(e);
            }
        }
        let now = now_ns();
        while let Some((port, data)) = box_.due(now) {
            if let Some((_, _, conn)) = conns.iter_mut().find(|c| c.0 == port) {
                let _ = conn.send(bytes(&data));
            }
        }
        if !conns.is_empty() {
            // Until the next message, looking for new ones every millisecond.
            let wait = box_.next().map_or(1_000_000, |t| t.saturating_sub(now_ns()));
            std::thread::sleep(Duration::from_nanos(wait.min(1_000_000)));
        }
    }
}

/// Where in time a node's blocks fall: each pass's start is published by
/// the engine (`EngineShared::pass_at`), its blocks follow one another.
#[derive(Default)]
pub struct BlockClock {
    pass: u64,
    frame: usize,
    last: u64,
}

impl BlockClock {
    /// When frame 0 of the block starting now is heard; moves on `n` frames.
    pub fn block(&mut self, pass_at: u64, n: usize, sample_rate: f32) -> u64 {
        if pass_at != self.pass {
            self.pass = pass_at;
            self.frame = 0;
        }
        let at = pass_at + frames_ns(self.frame, sample_rate);
        self.frame += n;
        at
    }

    /// `at`, or the last time given if that is later: messages never
    /// overtake each other when a callback comes early.
    pub fn in_order(&mut self, at: u64) -> u64 {
        self.last = self.last.max(at);
        self.last
    }
}

pub fn frames_ns(frames: usize, sample_rate: f32) -> u64 {
    (frames as f64 * 1e9 / sample_rate as f64) as u64
}

/// Shared by the processors that send.
pub type Out = Arc<MidiOut>;

#[cfg(test)]
mod tests {
    use super::*;

    fn event(at_ns: u64, port: u8, data: [u8; 3]) -> Event {
        Event { at_ns, port, data }
    }

    #[test]
    fn messages_leave_in_time_order_and_arrival_order() {
        let mut b = Outbox::default();
        b.push(event(200, 1, [0x90, 62, 100]));
        b.push(event(100, 1, [0x80, 60, 0]));
        b.push(event(100, 1, [0x90, 60, 90]));
        assert_eq!(b.due(50), None);
        assert_eq!(b.next(), Some(100));
        assert_eq!(b.due(150), Some((1, [0x80, 60, 0])));
        assert_eq!(b.due(150), Some((1, [0x90, 60, 90])));
        assert_eq!(b.due(150), None);
        assert_eq!(b.due(200), Some((1, [0x90, 62, 100])));
    }

    #[test]
    fn letting_a_port_go_ends_its_notes_only() {
        let mut b = Outbox::default();
        for e in [
            event(1, 1, [0x90, 60, 100]),
            event(1, 1, [0x93, 60, 100]),
            event(1, 1, [0x90, 64, 100]),
            event(1, 2, [0x90, 50, 100]),
            event(2, 1, [0x80, 64, 0]),
            event(99, 1, [0x90, 70, 100]),
        ] {
            b.push(e);
        }
        while b.due(10).is_some() {}
        assert_eq!(b.silence(1), [[0x80, 60, 0], [0x83, 60, 0]]);
        assert_eq!(b.next(), None, "what waited for it is forgotten");
        assert_eq!(b.silence(2), [[0x80, 50, 0]]);
    }

    #[test]
    fn port_numbers_are_stable() {
        let a = port_id("midi_ports test A");
        assert!(a != NONE && a != ANY);
        assert_ne!(a, port_id("midi_ports test B"));
        assert_eq!(a, port_id("midi_ports test A"));
        assert_eq!((port_id(""), port_id(ANY_NAME)), (NONE, ANY));
    }

    #[test]
    fn short_messages_are_two_bytes() {
        assert_eq!(bytes(&[0xC2, 5, 0]), [0xC2, 5]);
        assert_eq!(bytes(&[0xD0, 9, 0]), [0xD0, 9]);
        assert_eq!(bytes(&[0xB0, 1, 2]), [0xB0, 1, 2]);
    }
}

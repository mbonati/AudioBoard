//! Stems: a small multitrack player, in the spirit of an arrange window.
//!
//! Up to [`TRACKS`] tracks, each one audio file (WAV, AIFF or MP3, mono or
//! stereo, at any sample rate) placed on a shared timeline at its OFFSET,
//! with its own level, pan, mute, solo and colour. One playhead runs over
//! them all.
//!
//! **Transport.** The node has its own PLAY, PAUSE and STOP (the panel
//! asks for them, see [`ask`]), and with SYNC it also follows the board:
//! the board's Start plays it from the song position the board is at (beat
//! 0 after a Stop, so every Start lines the stems up with the beat), the
//! board's Stop stops it where it is. Played by hand while the board runs,
//! with SYNC it joins at the board's position, so it stays on the beat;
//! without SYNC it is free, on its own clock.
//!
//! **Cycle.** A region (START to END on the timeline): with LOOP, the
//! playhead going past its end jumps back to its start, crossfaded so the
//! loop doesn't click. Every jump (a seek, a loop, a stop, a start) is
//! crossfaded the same way: the old head fades out while the new one fades
//! in.
//!
//! The audio stays as recorded: at another tempo it is not stretched, so
//! stems recorded at the board's tempo stay on its bars. Each track's tempo
//! and first beat are detected when it loads ([`tempo`]): the panel can set
//! the board's tempo from a track, and line a track's first beat up with a
//! bar.

pub mod split;
pub mod tempo;

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::{ModuleDef, ModuleParams, soft_limit};
use crate::audio::engine::{Buf, Inputs, ProcessCtx, Processor};
use crate::audio::params::{FADER_UNITY, ParamSpec, Unit, fader_gain};

/// Tracks a node holds.
pub const TRACKS: usize = 8;
/// Scene slices a node holds.
pub const SLICES: usize = 16;
/// The longest file kept, in seconds (longer ones are cut there).
pub const MAX_SECONDS: f64 = 20.0 * 60.0;
/// Frames a fine waveform column covers, and how many of them a coarse
/// one does.
pub const PEAK_FRAMES: usize = 256;
pub const COARSE: usize = 16;

pub const LEVEL: usize = 0;

const PARAMS: [ParamSpec; 1] = [ParamSpec::lin("LEVEL", 0.0, 1.0, 0.8, Unit::Decibel)];

pub fn spec(i: usize) -> &'static ParamSpec {
    &PARAMS[i]
}

/// Settings beyond the knob, then each track's.
pub mod data {
    /// Follow the board's transport.
    pub const SYNC: usize = 0;
    /// Cycle the region.
    pub const LOOP: usize = 1;
    /// The region, in seconds on the timeline (END ≤ START: none).
    pub const START: usize = 2;
    pub const END: usize = 3;
    /// Snap edits to the board's beats.
    pub const SNAP: usize = 4;
    /// The view: seconds shown (0: everything) and the first one shown.
    pub const ZOOM: usize = 5;
    pub const SCROLL: usize = 6;
    /// The track selected in the panel.
    pub const SELECTED: usize = 7;
    /// The view pages along with the playhead.
    pub const FOLLOW: usize = 8;
    /// The scene the song last recalled (0: none), written with [`CUE`] by
    /// the song's cues (see `song::scene_cue`).
    pub const SCENE: usize = 9;
    pub const GLOBAL: usize = 10;

    /// In a track: its fader (0…1, unity at `FADER_UNITY`), pan (−1…1),
    /// mute, solo, colour (an index into the panel's palette) and where it
    /// starts on the timeline, in seconds.
    pub const GAIN: usize = 0;
    pub const PAN: usize = 1;
    pub const MUTE: usize = 2;
    pub const SOLO: usize = 3;
    pub const COLOR: usize = 4;
    pub const OFFSET: usize = 5;
    pub const TRACK_LEN: usize = 6;

    /// After the tracks, the scene slices: each a part of the timeline (in
    /// seconds; END ≤ START: none) and the song scene it plays in (0: none).
    pub const SLICE_AT: usize = GLOBAL + super::TRACKS * TRACK_LEN;
    pub const S_START: usize = 0;
    pub const S_END: usize = 1;
    pub const S_SCENE: usize = 2;
    pub const SLICE_LEN: usize = 3;
    /// Bumped (to the cue's id) by every song cue that recalls a scene.
    pub const CUE: usize = SLICE_AT + super::SLICES * SLICE_LEN;
    pub const LEN: usize = CUE + 1;

    /// Where track `t`'s setting `k` is.
    pub const fn track(t: usize, k: usize) -> usize {
        GLOBAL + t * TRACK_LEN + k
    }

    /// Where slice `i`'s setting `k` is.
    pub const fn slice(i: usize, k: usize) -> usize {
        SLICE_AT + i * SLICE_LEN + k
    }
}

const fn defaults() -> [f32; data::LEN] {
    let mut d = [0.0; data::LEN];
    d[data::SYNC] = 1.0;
    d[data::SNAP] = 1.0;
    d[data::FOLLOW] = 1.0;
    let mut t = 0;
    while t < TRACKS {
        d[data::track(t, data::GAIN)] = FADER_UNITY;
        d[data::track(t, data::COLOR)] = t as f32;
        t += 1;
    }
    d
}

static DATA: [f32; data::LEN] = defaults();

/// What the panel asks for: a counter each, bumped, and its argument.
pub mod ask {
    pub const PLAY: usize = 0;
    pub const PAUSE: usize = 1;
    /// Stop and go back (to the region's start with LOOP, else to 0).
    pub const STOP: usize = 2;
    /// Move the playhead to the argument, in seconds.
    pub const SEEK: usize = 3;
    /// Leave the song's scene: play the timeline as set again.
    pub const FREE: usize = 4;
    pub const LEN: usize = 5;
}

/// What the processor shows the panel.
pub mod viz {
    use super::{TRACKS, ask};
    /// `state::*`.
    pub const STATE: usize = 0;
    /// The playhead, in seconds.
    pub const POS: usize = 1;
    /// The panel's requests (`ask`), and their arguments.
    pub const ASK: usize = 2;
    pub const ARG: usize = ASK + ask::LEN;
    /// Each track's peak since the panel last looked.
    pub const PEAK: usize = ARG + ask::LEN;
    /// The slice playing for the song's scene, from 1 (0: none; −1: the
    /// scene has no slice, so the node is silent).
    pub const SLICE: usize = PEAK + TRACKS;
    /// The song's scene the node follows (0: none).
    pub const SCENE: usize = SLICE + 1;
    pub const END: usize = SCENE + 1;
}

pub mod state {
    pub const STOPPED: usize = 0;
    pub const PLAYING: usize = 1;
    pub const PAUSED: usize = 2;
}

pub static DEF: ModuleDef = ModuleDef {
    name: "Stems",
    prefix: "STEMS",
    hint: "multitrack player: tracks, region, loop",
    inputs: &[],
    outputs: &["OUT"],
    params: &PARAMS,
    cv_depth: &[],
    modes: &[],
    toggle: None,
    toggle_default: false,
    map: false,
    midi_in: false,
    midi_out: false,
    data: &DATA,
    display_h: 0.0,
    controls_h: 0.0,
    viz: viz::END,
};

// ---------------------------------------------------------------------------
// Tracks
// ---------------------------------------------------------------------------

/// A track's sound, decoded whole, with its waveform at two resolutions.
pub struct Clip {
    pub rate: f32,
    pub left: Vec<f32>,
    /// Empty for a mono file.
    pub right: Vec<f32>,
    /// Per channel, per [`PEAK_FRAMES`] frames, the lowest and highest
    /// sample; and the same per [`COARSE`] of those.
    pub peaks: [Vec<[f32; 2]>; 2],
    pub coarse: [Vec<[f32; 2]>; 2],
    /// Whether the file was cut at [`MAX_SECONDS`].
    pub trimmed: bool,
    /// Its tempo and first beat, if it has a steady one.
    pub beat: Option<tempo::Beat>,
}

impl Clip {
    pub fn new(rate: f32, mut left: Vec<f32>, mut right: Vec<f32>) -> Clip {
        let rate = rate.max(1.0);
        let max = (MAX_SECONDS * rate as f64) as usize;
        let trimmed = left.len() > max;
        left.truncate(max);
        right.truncate(max);
        if !right.is_empty() && right.len() != left.len() {
            right.resize(left.len(), 0.0);
        }
        let fine = |ch: &[f32]| -> Vec<[f32; 2]> {
            ch.chunks(PEAK_FRAMES)
                .map(|c| {
                    c.iter()
                        .fold([f32::MAX, f32::MIN], |[lo, hi], &x| [lo.min(x), hi.max(x)])
                })
                .collect()
        };
        let coarse = |peaks: &[[f32; 2]]| -> Vec<[f32; 2]> {
            peaks
                .chunks(COARSE)
                .map(|c| {
                    c.iter().fold([f32::MAX, f32::MIN], |[lo, hi], p| {
                        [lo.min(p[0]), hi.max(p[1])]
                    })
                })
                .collect()
        };
        let pl = fine(&left);
        let pr = if right.is_empty() {
            Vec::new()
        } else {
            fine(&right)
        };
        let cl = coarse(&pl);
        let cr = coarse(&pr);
        let beat = tempo::detect(rate, &left, &right);
        Clip {
            rate,
            left,
            right,
            peaks: [pl, pr],
            coarse: [cl, cr],
            trimmed,
            beat,
        }
    }

    /// Reads a WAV, AIFF or MP3 file.
    pub fn load(path: &Path) -> Result<Clip, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let pcm = crate::audio::sample::decode_pcm(&bytes)?;
        if pcm.left.is_empty() {
            return Err("the file holds no sound".to_owned());
        }
        Ok(Clip::new(pcm.rate, pcm.left, pcm.right))
    }

    pub fn frames(&self) -> usize {
        self.left.len()
    }

    pub fn stereo(&self) -> bool {
        !self.right.is_empty()
    }

    pub fn seconds(&self) -> f64 {
        self.frames() as f64 / self.rate as f64
    }

    /// The sound at `x` frames in (between samples: a cubic through four),
    /// left and right (the same for mono); silence outside.
    #[inline]
    pub fn at(&self, x: f64) -> (f32, f32) {
        if x < 0.0 {
            return (0.0, 0.0);
        }
        let i = x as usize;
        let n = self.left.len();
        if i >= n {
            return (0.0, 0.0);
        }
        let t = (x - i as f64) as f32;
        let l = cubic(&self.left, i, t);
        let r = if self.right.is_empty() {
            l
        } else {
            cubic(&self.right, i, t)
        };
        (l, r)
    }
}

/// Hermite cubic between `v[i]` and `v[i + 1]`, at `t`.
#[inline]
fn cubic(v: &[f32], i: usize, t: f32) -> f32 {
    let n = v.len();
    let get = |k: isize| -> f32 {
        let j = i as isize + k;
        if j < 0 || j as usize >= n {
            0.0
        } else {
            v[j as usize]
        }
    };
    let (y0, y1, y2, y3) = (get(-1), get(0), get(1), get(2));
    if t == 0.0 {
        return y1;
    }
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * t + c2) * t + c1) * t + y1
}

/// A track: the file it plays, and the sound if it could be read.
#[derive(Clone)]
pub struct Lane {
    /// Where the file is (kept in the project, which refers to it).
    pub path: String,
    /// The file's name, for the panel.
    pub name: String,
    pub clip: Option<Arc<Clip>>,
    /// Why the file could not be read.
    pub error: Option<String>,
    /// Still being read, on a thread of its own.
    pub loading: bool,
    /// Which load this lane waits for.
    pub id: u64,
}

impl Lane {
    /// The track for the file at `path`, read now (on the thread that
    /// calls: [`add_files`] and [`restore`] read on threads of their own).
    pub fn open(path: &str) -> Lane {
        let mut lane = Lane::pending(path);
        lane.loading = false;
        match Clip::load(Path::new(path)) {
            Ok(c) => lane.clip = Some(Arc::new(c)),
            Err(e) => lane.error = Some(e),
        }
        lane
    }

    /// A track for `path`, its file yet to be read.
    pub fn pending(path: &str) -> Lane {
        let name = Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_owned());
        Lane {
            path: path.to_owned(),
            name,
            clip: None,
            error: None,
            loading: true,
            id: NEXT_LOAD.fetch_add(1, Ordering::Relaxed),
        }
    }
}

static NEXT_LOAD: AtomicU64 = AtomicU64::new(1);
/// Every change to a node's tracks, on the UI thread or a loading one.
static EDIT: Mutex<()> = Mutex::new(());

/// Changes the tracks, one change at a time.
fn edit(p: &ModuleParams, f: impl FnOnce(&mut Lanes)) {
    let _one = EDIT.lock().unwrap_or_else(|e| e.into_inner());
    let mut list: Lanes = (*lanes(p)).clone();
    f(&mut list);
    p.lanes.set(Some(Arc::new(list)));
}

/// Reads the pending lanes' files, each on a thread of its own (a long file
/// takes a second or so to decode and analyse: the panel goes on), and
/// puts each sound in its lane when ready (if the lane is still there).
fn load_in_background(p: &Arc<ModuleParams>, jobs: Vec<(u64, String)>) {
    for (id, path) in jobs {
        let worker = p.clone();
        let spawned = std::thread::Builder::new()
            .name("stems-load".into())
            .spawn(move || {
                let read = Lane::open(&path);
                edit(&worker, |list| {
                    if let Some(l) = list.iter_mut().find(|l| l.id == id) {
                        l.clip = read.clip;
                        l.error = read.error;
                        l.loading = false;
                    }
                });
            });
        if let Err(e) = spawned {
            edit(p, |list| {
                if let Some(l) = list.iter_mut().find(|l| l.id == id) {
                    l.error = Some(e.to_string());
                    l.loading = false;
                }
            });
        }
    }
}

/// A node's tracks, in order.
pub type Lanes = Vec<Lane>;

/// The tracks now (UI thread).
pub fn lanes(p: &ModuleParams) -> Arc<Lanes> {
    p.lanes.get().unwrap_or_default()
}

/// Where the last track ends on the timeline, in seconds.
pub fn length(p: &ModuleParams, lanes: &Lanes) -> f64 {
    lanes
        .iter()
        .enumerate()
        .filter_map(|(t, l)| {
            let c = l.clip.as_ref()?;
            Some(offset(p, t) + c.seconds())
        })
        .fold(0.0, f64::max)
}

/// Where track `t` starts on the timeline, in seconds (below 0: its start
/// is cut off, as when its first beat is lined up with bar 1).
pub fn offset(p: &ModuleParams, t: usize) -> f64 {
    p.data[data::track(t, data::OFFSET)].get() as f64
}

pub fn flag(p: &ModuleParams, k: usize) -> bool {
    p.data[k].get() > 0.5
}

/// The region, if one is set.
pub fn region(p: &ModuleParams) -> Option<(f64, f64)> {
    let (a, b) = (
        p.data[data::START].get().max(0.0) as f64,
        p.data[data::END].get() as f64,
    );
    (b > a + 1e-3).then_some((a, b))
}

/// Asks the processor for `what` (`ask::*`), with `arg`.
pub fn request(p: &ModuleParams, what: usize, arg: f32) {
    p.viz[viz::ARG + what].set(arg);
    p.viz[viz::ASK + what].set(p.viz[viz::ASK + what].get() + 1.0);
}

/// Track `t`'s setting `k`.
pub fn get(p: &ModuleParams, t: usize, k: usize) -> f32 {
    p.data[data::track(t, k)].get()
}

pub fn set(p: &ModuleParams, t: usize, k: usize, v: f32) {
    p.data[data::track(t, k)].set(v);
}

/// Mutes track `t`, or lets it be heard again; `all`: every track the
/// same way (as Logic's Option-click).
pub fn toggle_mute(p: &ModuleParams, t: usize, all: bool) {
    let on = get(p, t, data::MUTE) < 0.5;
    let v = if on { 1.0 } else { 0.0 };
    if all {
        for k in 0..TRACKS {
            set(p, k, data::MUTE, v);
        }
    } else {
        set(p, t, data::MUTE, v);
    }
}

/// Solos track `t` (soloed tracks are heard alone), or not; `exclusive`:
/// it alone, or, when it already is, none.
pub fn toggle_solo(p: &ModuleParams, t: usize, exclusive: bool) {
    let on = get(p, t, data::SOLO) > 0.5;
    if exclusive {
        let alone = on && (0..TRACKS).all(|k| k == t || get(p, k, data::SOLO) < 0.5);
        for k in 0..TRACKS {
            let v = !alone && k == t;
            set(p, k, data::SOLO, if v { 1.0 } else { 0.0 });
        }
    } else {
        set(p, t, data::SOLO, if on { 0.0 } else { 1.0 });
    }
}

/// Adds tracks for `paths` after the ones there (as many as fit), their
/// files read in the background; returns how many were added and why the
/// others were not (UI thread).
pub fn add_files(p: &Arc<ModuleParams>, paths: &[String]) -> (usize, Vec<String>) {
    let mut errors = Vec::new();
    let mut jobs = Vec::new();
    edit(p, |list| {
        for path in paths {
            if list.len() >= TRACKS {
                errors.push(format!("{TRACKS} tracks at most"));
                break;
            }
            // A new track gets the first colour no other track has.
            let t = list.len();
            let used: Vec<usize> = (0..t).map(|k| get(p, k, data::COLOR) as usize).collect();
            let color = (0..PALETTE_SIZE).find(|c| !used.contains(c)).unwrap_or(t);
            for k in 0..data::TRACK_LEN {
                set(p, t, k, DATA[data::track(t, k)]);
            }
            set(p, t, data::COLOR, color as f32);
            let lane = Lane::pending(path);
            jobs.push((lane.id, path.clone()));
            list.push(lane);
        }
    });
    let added = jobs.len();
    load_in_background(p, jobs);
    (added, errors)
}

/// Whether a track's file is still being read.
pub fn loading(p: &ModuleParams) -> bool {
    p.lanes.get().is_some_and(|l| l.iter().any(|l| l.loading))
}

/// How many colours the panel has.
pub const PALETTE_SIZE: usize = 12;

/// Takes track `t` away; the ones after it move up (UI thread).
pub fn remove(p: &ModuleParams, t: usize) {
    let _one = EDIT.lock().unwrap_or_else(|e| e.into_inner());
    let mut list: Lanes = (*lanes(p)).clone();
    if t >= list.len() {
        return;
    }
    list.remove(t);
    for k in t..TRACKS - 1 {
        for f in 0..data::TRACK_LEN {
            set(p, k, f, get(p, k + 1, f));
        }
    }
    for f in 0..data::TRACK_LEN {
        set(p, TRACKS - 1, f, DATA[data::track(TRACKS - 1, f)]);
    }
    let sel = p.data[data::SELECTED].get() as usize;
    if sel >= list.len().max(1) {
        p.data[data::SELECTED].set(list.len().saturating_sub(1) as f32);
    }
    p.lanes.set(Some(Arc::new(list)));
}

/// Swaps the file of the track whose lane is `id` for the one at `path`,
/// read in the background; the track keeps its settings (any thread).
pub fn replace_file(p: &Arc<ModuleParams>, id: u64, path: &str) {
    let mut job = None;
    edit(p, |list| {
        if let Some(l) = list.iter_mut().find(|l| l.id == id) {
            let fresh = Lane::pending(path);
            job = Some((fresh.id, path.to_owned()));
            *l = fresh;
        }
    });
    if let Some(j) = job {
        load_in_background(p, vec![j]);
    }
}

/// Puts the tracks a project kept back, their files read in the
/// background (UI thread).
pub fn restore(p: &Arc<ModuleParams>, paths: &[String]) {
    let list: Lanes = paths
        .iter()
        .take(TRACKS)
        .map(|path| Lane::pending(path))
        .collect();
    let jobs = list.iter().map(|l| (l.id, l.path.clone())).collect();
    edit(p, |l| *l = list);
    load_in_background(p, jobs);
}

/// The files the project keeps.
pub fn paths(p: &ModuleParams) -> Vec<String> {
    p.lanes
        .get()
        .map(|l| l.iter().map(|l| l.path.clone()).collect())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Scene slices
// ---------------------------------------------------------------------------

/// A part of the timeline that plays, cycling, while the song is in a scene.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Slice {
    pub start: f64,
    pub end: f64,
    /// The song scene's id (0: none yet).
    pub scene: u32,
}

/// Slice `i`, if it is set.
pub fn slice(p: &ModuleParams, i: usize) -> Option<Slice> {
    if i >= SLICES {
        return None;
    }
    let get = |k| p.data[data::slice(i, k)].get();
    let (start, end) = (get(data::S_START).max(0.0) as f64, get(data::S_END) as f64);
    (end > start + 1e-3).then(|| Slice {
        start,
        end,
        scene: get(data::S_SCENE).max(0.0).round() as u32,
    })
}

/// The slices set, with their index.
pub fn slices(p: &ModuleParams) -> impl Iterator<Item = (usize, Slice)> + '_ {
    (0..SLICES).filter_map(move |i| slice(p, i).map(|s| (i, s)))
}

/// The slice that plays in scene `scene`.
pub fn slice_for(p: &ModuleParams, scene: u32) -> Option<(usize, Slice)> {
    if scene == 0 {
        return None;
    }
    slices(p).find(|(_, s)| s.scene == scene)
}

pub fn set_slice(p: &ModuleParams, i: usize, s: Slice) {
    if i < SLICES {
        p.data[data::slice(i, data::S_START)].set(s.start.max(0.0) as f32);
        p.data[data::slice(i, data::S_END)].set(s.end as f32);
        p.data[data::slice(i, data::S_SCENE)].set(s.scene as f32);
    }
}

/// A new slice in the first free place (none when all are taken). Another
/// slice of the same scene gives it up.
pub fn add_slice(p: &ModuleParams, s: Slice) -> Option<usize> {
    let i = (0..SLICES).find(|&i| slice(p, i).is_none())?;
    assign(p, i, s.scene);
    set_slice(p, i, s);
    Some(i)
}

/// Gives slice `i` to scene `scene`: a scene plays one slice, so the one it
/// had is left without a scene.
pub fn assign(p: &ModuleParams, i: usize, scene: u32) {
    if scene != 0 {
        for (k, _) in slices(p).filter(|(k, s)| *k != i && s.scene == scene).collect::<Vec<_>>() {
            p.data[data::slice(k, data::S_SCENE)].set(0.0);
        }
    }
    if i < SLICES {
        p.data[data::slice(i, data::S_SCENE)].set(scene as f32);
    }
}

/// Moves slice `i` to scene `scene`. A scene plays one slice, so the slice
/// that played there swaps with it: it takes the scene `i` had (or none).
pub fn reassign(p: &ModuleParams, i: usize, scene: u32) {
    let Some(s) = slice(p, i) else { return };
    if scene != 0
        && let Some((k, _)) = slice_for(p, scene).filter(|&(k, _)| k != i)
    {
        p.data[data::slice(k, data::S_SCENE)].set(s.scene as f32);
    }
    p.data[data::slice(i, data::S_SCENE)].set(scene as f32);
}

/// Deletes every slice: the node plays its timeline as set again.
pub fn clear_slices(p: &ModuleParams) {
    for i in 0..SLICES {
        remove_slice(p, i);
    }
}

pub fn remove_slice(p: &ModuleParams, i: usize) {
    if i < SLICES {
        for k in 0..data::SLICE_LEN {
            p.data[data::slice(i, k)].set(0.0);
        }
    }
}

/// What a song cue recalling scene `scene` (0: leaving the scenes) writes
/// into a Stems node's data: the scene, and the cue's id so that the node
/// sees the recall even when the scene is the same.
pub fn cue_sets(scene: u32, cue: u32) -> [(usize, f32); 2] {
    [
        (data::SCENE, scene as f32),
        // Kept exact in an f32; any change will do.
        (data::CUE, (cue % (1 << 23)) as f32 + 1.0),
    ]
}

// ---------------------------------------------------------------------------
// Processor
// ---------------------------------------------------------------------------

/// Crossfade times: a head fading in, and one fading out.
const FADE_IN: f32 = 0.004;
const FADE_OUT: f32 = 0.012;

pub struct Stems {
    params: Arc<ModuleParams>,
    sr: f32,
    lanes: Option<Arc<Lanes>>,
    version: u32,
    seen: [f32; ask::LEN],
    state: usize,
    /// The playhead, in seconds.
    pos: f64,
    /// Its gain (fading in after a start or a jump).
    amp: f32,
    /// The head let go by the last jump or stop, fading out.
    ghost: Option<(f64, f32)>,
    /// The board was playing at the last block.
    master: bool,
    /// Each track's gains now, left and right.
    gains: [[f32; 2]; TRACKS],
    /// The last song cue seen (`data::CUE`).
    cue: f32,
    /// The song's scene the node follows (none: it plays as set), and the
    /// beat it came in on.
    scene: Option<u32>,
    scene_beat: f64,
}

impl Stems {
    pub fn new(params: Arc<ModuleParams>, sample_rate: f32) -> Self {
        let seen = std::array::from_fn(|k| params.viz[viz::ASK + k].get());
        let cue = params.data[data::CUE].get();
        Self {
            params,
            sr: sample_rate.max(1.0),
            lanes: None,
            version: u32::MAX,
            seen,
            state: state::STOPPED,
            pos: 0.0,
            amp: 0.0,
            ghost: None,
            master: false,
            gains: [[0.0; 2]; TRACKS],
            cue,
            scene: None,
            scene_beat: 0.0,
        }
    }

    /// Moves the playhead to `to`, crossfading if it is heard.
    fn jump(&mut self, to: f64) {
        let to = to.max(0.0);
        if self.amp > 1e-4 {
            self.ghost = Some((self.pos, self.amp));
            self.amp = 0.0;
        }
        self.pos = to;
    }

    fn stop(&mut self, to: Option<f64>) {
        if self.amp > 1e-4 {
            self.ghost = Some((self.pos, self.amp));
        }
        self.amp = 0.0;
        self.state = state::STOPPED;
        if let Some(t) = to {
            self.pos = t.max(0.0);
        }
    }

    /// Where the board's song position falls on the timeline: its time,
    /// folded into the region when it cycles. In a scene's slice
    /// (`sliced`), the time since the scene came in, folded into the slice.
    fn chase(&self, ctx: &ProcessCtx, cycle: Option<(f64, f64)>, sliced: bool) -> f64 {
        let secs = 60.0 / ctx.tempo().max(1.0);
        if sliced && let Some((a, b)) = cycle {
            let t = (ctx.beat - self.scene_beat).max(0.0) * secs;
            return a + t.rem_euclid((b - a).max(1e-3));
        }
        let t = ctx.beat.max(0.0) * secs;
        match cycle {
            Some((a, b)) if t >= b => a + (t - a).rem_euclid(b - a),
            _ => t,
        }
    }

    fn command(
        &mut self,
        k: usize,
        arg: f32,
        ctx: &ProcessCtx,
        cycle: Option<(f64, f64)>,
        sliced: bool,
    ) {
        let p = self.params.clone();
        let end = self.end();
        match k {
            ask::PLAY => {
                if self.state == state::PLAYING {
                    return;
                }
                let at = if flag(&p, data::SYNC) && ctx.playing {
                    self.chase(ctx, cycle, sliced)
                } else if end > 0.0 && self.pos >= end - 1e-3 {
                    cycle.map_or(0.0, |c| c.0)
                } else {
                    self.pos
                };
                if (at - self.pos).abs() > 1e-6 {
                    self.jump(at);
                }
                self.state = state::PLAYING;
            }
            ask::PAUSE => {
                if self.state == state::PLAYING {
                    self.stop(None);
                    self.state = state::PAUSED;
                }
            }
            ask::STOP => {
                let home = cycle.map_or(0.0, |c| c.0);
                self.stop(Some(home));
            }
            ask::SEEK => {
                let to = arg.max(0.0) as f64;
                if self.state == state::PLAYING {
                    self.jump(to);
                } else {
                    self.pos = to;
                }
            }
            ask::FREE => self.scene = None,
            _ => {}
        }
    }

    /// Where the last track ends.
    fn end(&self) -> f64 {
        self.lanes.as_ref().map_or(0.0, |l| length(&self.params, l))
    }
}

impl Processor for Stems {
    #[allow(clippy::needless_range_loop)]
    fn process(&mut self, ctx: &ProcessCtx, _inputs: &Inputs, outputs: &mut [Buf], n: usize) {
        let p = self.params.clone();
        let mut lanes = self.lanes.take();
        p.lanes.fetch(&mut self.version, &mut lanes);
        self.lanes = lanes;

        let sync = flag(&p, data::SYNC);

        // The song's scene: its slice plays, cycling, from the cue's beat.
        let cue = p.data[data::CUE].get();
        let entered = cue != self.cue;
        if entered {
            self.cue = cue;
            let s = p.data[data::SCENE].get().max(0.0).round() as u32;
            self.scene = (s > 0).then_some(s);
            self.scene_beat = ctx.beat;
        }
        let slice = self.scene.and_then(|s| slice_for(&p, s));
        // A scene without a slice is silent, unless the node has none at all.
        let hushed = self.scene.is_some() && slice.is_none() && slices(&p).next().is_some();
        let sliced = slice.is_some();
        let cycle = match slice {
            Some((_, s)) => Some((s.start, s.end)),
            None if flag(&p, data::LOOP) => region(&p),
            None => None,
        };
        if entered && let Some((_, s)) = slice {
            if self.state == state::PLAYING {
                self.jump(s.start);
            } else {
                self.pos = s.start;
            }
        }

        // The board's transport.
        if sync {
            if ctx.playing && (!self.master || ctx.restart) {
                if sliced {
                    self.scene_beat = ctx.beat;
                }
                let at = self.chase(ctx, cycle, sliced);
                if self.state == state::PLAYING {
                    self.jump(at);
                } else {
                    self.pos = at;
                }
                self.state = state::PLAYING;
            } else if !ctx.playing && self.master && self.state == state::PLAYING {
                self.stop(None);
            }
        }
        self.master = ctx.playing;

        // The panel's requests.
        for k in 0..ask::LEN {
            let c = p.viz[viz::ASK + k].get();
            if c != self.seen[k] {
                self.seen[k] = c;
                self.command(k, p.viz[viz::ARG + k].get(), ctx, cycle, sliced);
            }
        }

        let out = &mut outputs[0];
        for ch in out.iter_mut() {
            ch[..n].fill(0.0);
        }

        p.viz[viz::SLICE].set(match slice {
            Some((i, _)) => i as f32 + 1.0,
            None if hushed => -1.0,
            None => 0.0,
        });
        p.viz[viz::SCENE].set(self.scene.unwrap_or(0) as f32);

        let Some(lanes) = self.lanes.clone() else {
            p.viz[viz::STATE].set(self.state as f32);
            p.viz[viz::POS].set(self.pos as f32);
            return;
        };
        let end = length(&p, &lanes);

        // Each track's gains, ramped over the block.
        let level = if hushed { 0.0 } else { p.get(LEVEL) };
        let solo = (0..lanes.len()).any(|t| get(&p, t, data::SOLO) > 0.5);
        let mut from = [[0.0f32; 2]; TRACKS];
        let mut step = [[0.0f32; 2]; TRACKS];
        let mut offsets = [0.0f64; TRACKS];
        for (t, lane) in lanes.iter().enumerate().take(TRACKS) {
            let heard = get(&p, t, data::MUTE) < 0.5 && (!solo || get(&p, t, data::SOLO) > 0.5);
            let g = if heard {
                fader_gain(get(&p, t, data::GAIN).clamp(0.0, 1.0)) * level
            } else {
                0.0
            };
            let pan = get(&p, t, data::PAN).clamp(-1.0, 1.0);
            let stereo = lane.clip.as_ref().is_some_and(|c| c.stereo());
            let (gl, gr) = if stereo {
                ((1.0 - pan).min(1.0), (1.0 + pan).min(1.0))
            } else {
                let (l, r) = super::pan_gains(pan);
                (l * std::f32::consts::SQRT_2, r * std::f32::consts::SQRT_2)
            };
            let target = [g * gl, g * gr];
            from[t] = self.gains[t];
            for c in 0..2 {
                step[t][c] = (target[c] - from[t][c]) / n.max(1) as f32;
            }
            self.gains[t] = target;
            offsets[t] = offset(&p, t);
        }

        let dt = 1.0 / self.sr as f64;
        let up = 1.0 / (FADE_IN * self.sr);
        let down = 1.0 / (FADE_OUT * self.sr);
        let mut peaks = [0.0f32; TRACKS];
        let silent = self.state != state::PLAYING && self.amp <= 0.0 && self.ghost.is_none();
        if !silent {
            for i in 0..n {
                let playing = self.state == state::PLAYING;
                if playing {
                    self.amp = (self.amp + up).min(1.0);
                }
                let (mut l, mut r) = (0.0f32, 0.0f32);
                for (t, lane) in lanes.iter().enumerate().take(TRACKS) {
                    let Some(clip) = &lane.clip else { continue };
                    let g = [
                        from[t][0] + step[t][0] * i as f32,
                        from[t][1] + step[t][1] * i as f32,
                    ];
                    if g[0] == 0.0 && g[1] == 0.0 {
                        continue;
                    }
                    let rate = clip.rate as f64;
                    let mut tl = 0.0;
                    let mut tr = 0.0;
                    if self.amp > 0.0 {
                        let (a, b) = clip.at((self.pos - offsets[t]) * rate);
                        tl += a * self.amp;
                        tr += b * self.amp;
                    }
                    if let Some((gp, ga)) = self.ghost {
                        let (a, b) = clip.at((gp - offsets[t]) * rate);
                        tl += a * ga;
                        tr += b * ga;
                    }
                    let (tl, tr) = (tl * g[0], tr * g[1]);
                    peaks[t] = peaks[t].max(tl.abs()).max(tr.abs());
                    l += tl;
                    r += tr;
                }
                out[0][i] = soft_limit(l);
                out[1][i] = soft_limit(r);

                if let Some((gp, ga)) = &mut self.ghost {
                    *gp += dt;
                    *ga -= down;
                    if *ga <= 0.0 {
                        self.ghost = None;
                    }
                }
                if playing {
                    let before = self.pos;
                    self.pos += dt;
                    // A slice always cycles, even when the playhead was past
                    // its end (the slice was moved under it).
                    if let Some((a, b)) = cycle
                        && (before < b || sliced)
                        && self.pos >= b
                    {
                        let to = a + (self.pos - b).rem_euclid((b - a).max(1e-3));
                        self.jump(to);
                    } else if cycle.is_none() && end > 0.0 && self.pos >= end {
                        self.stop(Some(end));
                    }
                }
            }
        }
        for (t, pk) in peaks.iter().enumerate() {
            if *pk > 0.0 {
                p.viz[viz::PEAK + t].fetch_max(*pk);
            }
        }
        p.viz[viz::STATE].set(self.state as f32);
        p.viz[viz::POS].set(self.pos as f32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::engine::{BLOCK, MAX_INPUTS, MidiBuf};
    use crate::audio::modules::ModuleKind;

    const SR: f32 = 48_000.0;

    struct Rig {
        p: Arc<ModuleParams>,
        s: Stems,
        inputs: Box<Inputs>,
        out: Vec<Buf>,
        beat: f64,
    }

    impl Rig {
        /// A node with one track: a ramp that says where it is (sample
        /// `i` is `i / len`), `seconds` long.
        fn new(seconds: f64) -> Rig {
            let p = Arc::new(ModuleParams::new(ModuleKind::Stems));
            let n = (seconds * SR as f64) as usize;
            let ramp: Vec<f32> = (0..n).map(|i| i as f32 / n as f32).collect();
            let mut lane = Lane::pending("ramp.wav");
            lane.loading = false;
            lane.clip = Some(Arc::new(Clip::new(SR, ramp, Vec::new())));
            p.lanes.set(Some(Arc::new(vec![lane])));
            // Unity gain, centre: a mono track then plays at 1 on both sides.
            p.set(LEVEL, 1.0);
            let s = Stems::new(p.clone(), SR);
            Rig {
                p,
                s,
                inputs: Box::new(Inputs {
                    bufs: [[[0.0; BLOCK]; 2]; MAX_INPUTS],
                    connected: [false; MAX_INPUTS],
                    midi: MidiBuf::default(),
                    midi_connected: false,
                }),
                out: vec![[[0.0; BLOCK]; 2]],
                beat: 0.0,
            }
        }

        /// Renders `blocks` blocks with the board `playing` (or not), at
        /// 120 BPM; `restart` on the first.
        fn run(&mut self, blocks: usize, playing: bool, restart: bool) -> f32 {
            let bps = 2.0 / SR as f64;
            for b in 0..blocks {
                let ctx = ProcessCtx {
                    sample_rate: SR,
                    smooth: 0.01,
                    beat: self.beat,
                    beats_per_sample: bps,
                    playing,
                    restart: restart && b == 0,
                };
                self.s.process(&ctx, &self.inputs, &mut self.out, BLOCK);
                if playing {
                    self.beat += bps * BLOCK as f64;
                }
            }
            self.out[0][0][BLOCK - 1]
        }

        fn pos(&self) -> f64 {
            self.p.viz[viz::POS].get() as f64
        }

        fn state(&self) -> usize {
            self.p.viz[viz::STATE].get() as usize
        }
    }

    fn blocks(seconds: f64) -> usize {
        (seconds * SR as f64 / BLOCK as f64).round() as usize
    }

    #[test]
    fn plays_pauses_and_stops_on_its_own() {
        let mut r = Rig::new(4.0);
        r.p.data[data::SYNC].set(0.0);
        r.run(4, false, false);
        assert_eq!(r.state(), state::STOPPED);
        request(&r.p, ask::PLAY, 0.0);
        r.run(blocks(1.0), false, false);
        assert_eq!(r.state(), state::PLAYING);
        assert!((r.pos() - 1.0).abs() < 0.01, "{}", r.pos());
        // The ramp at 1 s of 4: a quarter (the gains are unity).
        let heard = r.run(1, false, false);
        let expect = r.pos() as f32 / 4.0 * fader_gain(FADER_UNITY);
        assert!((heard - expect).abs() < 0.01, "{heard} vs {expect}");

        request(&r.p, ask::PAUSE, 0.0);
        r.run(blocks(0.5), false, false);
        assert_eq!(r.state(), state::PAUSED);
        let held = r.pos();
        r.run(10, false, false);
        assert_eq!(r.pos(), held);
        assert_eq!(r.run(1, false, false), 0.0, "silent when paused");

        request(&r.p, ask::PLAY, 0.0);
        r.run(blocks(0.5), false, false);
        assert!((r.pos() - held - 0.5).abs() < 0.01);

        request(&r.p, ask::STOP, 0.0);
        r.run(2, false, false);
        assert_eq!(r.state(), state::STOPPED);
        assert_eq!(r.pos(), 0.0);

        // Played to the end, it stops there; PLAY again starts over.
        request(&r.p, ask::SEEK, 3.9);
        request(&r.p, ask::PLAY, 0.0);
        r.run(blocks(0.5), false, false);
        assert_eq!(r.state(), state::STOPPED);
        request(&r.p, ask::PLAY, 0.0);
        r.run(blocks(0.25), false, false);
        assert!(r.pos() < 0.3, "{}", r.pos());
    }

    /// A song cue recalling `scene`, as `song::scene_cue` writes it.
    fn recall(p: &ModuleParams, scene: u32, cue: u32) {
        for (i, v) in cue_sets(scene, cue) {
            p.data[i].set(v);
        }
    }

    #[test]
    fn plays_the_slice_of_the_scene_recalled() {
        let mut r = Rig::new(8.0);
        add_slice(&r.p, Slice { start: 2.0, end: 3.0, scene: 1 });
        add_slice(&r.p, Slice { start: 5.0, end: 6.0, scene: 2 });
        // Without a scene the timeline plays as set.
        r.run(blocks(0.5), true, true);
        assert!((r.pos() - 0.5).abs() < 0.01, "{}", r.pos());

        // Scene 1 comes in: its slice from its start, cycling.
        recall(&r.p, 1, 1);
        r.run(blocks(0.25), true, false);
        assert!((r.pos() - 2.25).abs() < 0.01, "{}", r.pos());
        assert_eq!(r.p.viz[viz::SLICE].get(), 1.0);
        assert_eq!(r.p.viz[viz::SCENE].get(), 1.0);
        r.run(blocks(1.0), true, false);
        assert!((r.pos() - 2.25).abs() < 0.01, "cycled: {}", r.pos());
        let heard = r.run(1, true, false);
        assert!(heard > 0.2 && heard < 0.4, "the ramp around 2.25 s of 8: {heard}");

        // Scene 2: the other slice.
        recall(&r.p, 2, 2);
        r.run(blocks(0.5), true, false);
        assert!((r.pos() - 5.5).abs() < 0.01, "{}", r.pos());

        // The same scene recalled again starts its slice over.
        recall(&r.p, 2, 3);
        r.run(blocks(0.1), true, false);
        assert!((r.pos() - 5.1).abs() < 0.01, "{}", r.pos());

        // A scene without a slice is silent, the playhead running on.
        recall(&r.p, 3, 4);
        r.run(4, true, false);
        assert_eq!(r.p.viz[viz::SLICE].get(), -1.0);
        assert_eq!(r.run(1, true, false), 0.0);
        assert_eq!(r.state(), state::PLAYING);

        // The board stops and starts again: the scene's slice from its start.
        recall(&r.p, 1, 5);
        r.run(2, true, false);
        r.run(2, false, false);
        r.beat = 0.0;
        r.run(blocks(0.5), true, true);
        assert!((r.pos() - 2.5).abs() < 0.01, "{}", r.pos());

        // PAUSE and PLAY while the board plays: back where the slice is.
        request(&r.p, ask::PAUSE, 0.0);
        r.run(blocks(1.25), true, false);
        request(&r.p, ask::PLAY, 0.0);
        r.run(1, true, false);
        assert!((r.pos() - 2.75).abs() < 0.01, "1.75 s into a 1 s slice: {}", r.pos());

        // FREE: the timeline as set again, from where it is.
        request(&r.p, ask::FREE, 0.0);
        r.run(blocks(1.0), true, false);
        assert_eq!(r.p.viz[viz::SLICE].get(), 0.0);
        assert!(r.pos() > 3.5, "past the slice: {}", r.pos());

        // Leaving the scenes (scene 0) does the same.
        recall(&r.p, 2, 6);
        r.run(2, true, false);
        recall(&r.p, 0, 7);
        r.run(2, true, false);
        assert_eq!(r.p.viz[viz::SCENE].get(), 0.0);
    }

    #[test]
    fn a_scene_plays_one_slice() {
        let p = ModuleParams::new(ModuleKind::Stems);
        let a = add_slice(&p, Slice { start: 0.0, end: 1.0, scene: 4 }).unwrap();
        let b = add_slice(&p, Slice { start: 1.0, end: 2.0, scene: 4 }).unwrap();
        assert_eq!(slice(&p, a).unwrap().scene, 0, "given up to the new one");
        assert_eq!(slice_for(&p, 4).map(|s| s.0), Some(b));
        assign(&p, a, 4);
        assert_eq!(slice_for(&p, 4).map(|s| s.0), Some(a));
        assert_eq!(slice(&p, b).unwrap().scene, 0);
        remove_slice(&p, a);
        assert!(slice(&p, a).is_none() && slice_for(&p, 4).is_none());
        for _ in 0..SLICES - 1 {
            assert!(add_slice(&p, Slice { start: 0.0, end: 1.0, scene: 0 }).is_some());
        }
        assert!(add_slice(&p, Slice { start: 0.0, end: 1.0, scene: 0 }).is_none(), "full");
    }

    #[test]
    fn slices_move_between_scenes_and_go() {
        let p = ModuleParams::new(ModuleKind::Stems);
        let a = add_slice(&p, Slice { start: 0.0, end: 1.0, scene: 1 }).unwrap();
        let b = add_slice(&p, Slice { start: 1.0, end: 2.0, scene: 2 }).unwrap();
        // To a free scene: it just moves.
        reassign(&p, a, 3);
        assert_eq!(slice_for(&p, 3).map(|s| s.0), Some(a));
        assert!(slice_for(&p, 1).is_none());
        // To a scene with a slice: the two swap.
        reassign(&p, a, 2);
        assert_eq!(slice_for(&p, 2).map(|s| s.0), Some(a));
        assert_eq!(slice(&p, b).unwrap().scene, 3, "b takes a's old scene");
        assert_eq!(slice(&p, a).unwrap().start, 0.0, "the times stay");
        // To no scene.
        reassign(&p, b, 0);
        assert_eq!(slice(&p, b).unwrap().scene, 0);
        assert!(slice_for(&p, 3).is_none());
        // A slice without a scene taking one leaves the other without.
        reassign(&p, b, 2);
        assert_eq!(slice(&p, a).unwrap().scene, 0);
        clear_slices(&p);
        assert_eq!(slices(&p).count(), 0);
    }

    #[test]
    fn follows_the_board_with_sync() {
        let mut r = Rig::new(8.0);
        // The board starts: the stems play from its position.
        r.run(blocks(1.0), true, true);
        assert_eq!(r.state(), state::PLAYING);
        assert!((r.pos() - 1.0).abs() < 0.01);
        // The board stops: so do they, where they are.
        r.run(4, false, false);
        assert_eq!(r.state(), state::STOPPED);
        assert!((r.pos() - 1.0).abs() < 0.01);
        // Paused by hand while the board plays, played again: back on the
        // board's position.
        r.beat = 0.0;
        r.run(blocks(1.0), true, true);
        request(&r.p, ask::PAUSE, 0.0);
        r.run(blocks(1.0), true, false);
        assert_eq!(r.state(), state::PAUSED);
        request(&r.p, ask::PLAY, 0.0);
        r.run(1, true, false);
        let board = r.beat * 0.5;
        assert!((r.pos() - board).abs() < 0.01, "{} vs {board}", r.pos());

        // Without SYNC the board's Start does nothing.
        let mut r = Rig::new(8.0);
        r.p.data[data::SYNC].set(0.0);
        r.run(blocks(0.5), true, true);
        assert_eq!(r.state(), state::STOPPED);
    }

    #[test]
    fn cycles_the_region_without_a_click() {
        let mut r = Rig::new(8.0);
        r.p.data[data::SYNC].set(0.0);
        r.p.data[data::LOOP].set(1.0);
        r.p.data[data::START].set(1.0);
        r.p.data[data::END].set(2.0);
        request(&r.p, ask::PLAY, 0.0);
        let mut last = 0.0f32;
        let mut biggest = 0.0f32;
        for _ in 0..blocks(4.5) {
            r.run(1, false, false);
            for &x in &r.out[0][0] {
                biggest = biggest.max((x - last).abs());
                last = x;
            }
            assert!(r.pos() < 2.0 + 1e-3, "{}", r.pos());
        }
        assert!(r.pos() >= 1.0 && r.pos() < 2.0);
        // The ramp jumps from 2/8 back to 1/8 at each loop: crossfaded, no
        // step is anywhere near that large.
        assert!(biggest < 0.01, "largest step {biggest}");
        // STOP goes back to the region's start.
        request(&r.p, ask::STOP, 0.0);
        r.run(1, false, false);
        assert!((r.pos() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn mute_solo_and_offset() {
        let mut r = Rig::new(4.0);
        r.p.data[data::SYNC].set(0.0);
        set(&r.p, 0, data::OFFSET, 1.0);
        request(&r.p, ask::PLAY, 0.0);
        // Before the track starts: silence.
        assert_eq!(r.run(blocks(0.5), false, false), 0.0);
        let heard = r.run(blocks(1.0), false, false);
        assert!(heard > 0.05);
        set(&r.p, 0, data::MUTE, 1.0);
        r.run(2, false, false);
        assert_eq!(r.run(1, false, false), 0.0);
        set(&r.p, 0, data::MUTE, 0.0);
        set(&r.p, 0, data::SOLO, 1.0);
        r.run(2, false, false);
        assert!(r.run(1, false, false) > 0.05);
        assert_eq!(length(&r.p, &lanes(&r.p)), 5.0);
    }

    /// Waits (at most 20 s) until no track is loading.
    fn settle(p: &ModuleParams) {
        let t = std::time::Instant::now();
        while loading(p) && t.elapsed().as_secs() < 20 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!loading(p), "still loading");
    }

    #[test]
    fn files_load_in_the_background_and_keep_their_place() {
        let dir = std::env::temp_dir().join(format!("stems-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A second of a 440 Hz tone, 16-bit stereo at 44.1 kHz.
        let wav = dir.join("tone.wav");
        let n = 44_100usize;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + n as u32 * 4).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&44_100u32.to_le_bytes());
        b.extend_from_slice(&(44_100u32 * 4).to_le_bytes());
        b.extend_from_slice(&4u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(n as u32 * 4).to_le_bytes());
        for i in 0..n {
            let v = ((i as f32 * 440.0 / 44_100.0 * std::f32::consts::TAU).sin() * 16000.0) as i16;
            b.extend_from_slice(&v.to_le_bytes());
            b.extend_from_slice(&v.to_le_bytes());
        }
        std::fs::write(&wav, b).unwrap();
        let wav = wav.to_string_lossy().into_owned();
        let missing = dir.join("nothing.wav").to_string_lossy().into_owned();

        let p = Arc::new(ModuleParams::new(ModuleKind::Stems));
        let (added, errors) = add_files(&p, &[wav.clone(), missing.clone()]);
        assert_eq!((added, errors.len()), (2, 0));
        // Both lanes are there at once, waiting.
        assert_eq!(lanes(&p).len(), 2);
        settle(&p);
        let l = lanes(&p);
        let c = l[0].clip.as_ref().expect("the tone");
        assert!(c.stereo() && (c.seconds() - 1.0).abs() < 1e-3);
        assert!(l[1].clip.is_none() && l[1].error.is_some());
        // Different colours; the project keeps both paths, in order.
        assert_ne!(get(&p, 0, data::COLOR), get(&p, 1, data::COLOR));
        assert_eq!(paths(&p), vec![wav.clone(), missing]);

        // A track taken away while loading is not brought back.
        add_files(&p, std::slice::from_ref(&wav));
        remove(&p, 2);
        settle(&p);
        assert_eq!(lanes(&p).len(), 2);

        // Restored from a project, in the background too.
        let q = Arc::new(ModuleParams::new(ModuleKind::Stems));
        restore(&q, std::slice::from_ref(&wav));
        settle(&q);
        assert!(lanes(&q)[0].clip.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_mp3() {
        // An MP3 macOS ships with (skipped where it isn't).
        let path = "/System/Library/PrivateFrameworks/PersonalAudio.framework/Versions/A/Resources/Enrollment_1.mp3";
        if !Path::new(path).exists() {
            return;
        }
        let lane = Lane::open(path);
        let c = lane.clip.expect("decoded");
        assert!(c.seconds() > 1.0 && c.rate >= 8000.0);
        assert!(c.left.iter().any(|x| x.abs() > 0.01));
        assert!(c.left.iter().all(|x| x.is_finite() && x.abs() <= 1.0));
    }

    #[test]
    fn mute_all_and_exclusive_solo() {
        let p = ModuleParams::new(ModuleKind::Stems);
        toggle_mute(&p, 2, false);
        assert!(get(&p, 2, data::MUTE) > 0.5 && get(&p, 1, data::MUTE) < 0.5);
        // Alt on a muted track: every track heard again; on a heard one,
        // every track muted.
        toggle_mute(&p, 2, true);
        assert!((0..TRACKS).all(|k| get(&p, k, data::MUTE) < 0.5));
        toggle_mute(&p, 0, true);
        assert!((0..TRACKS).all(|k| get(&p, k, data::MUTE) > 0.5));

        toggle_solo(&p, 1, false);
        toggle_solo(&p, 3, false);
        assert!(get(&p, 1, data::SOLO) > 0.5 && get(&p, 3, data::SOLO) > 0.5);
        toggle_solo(&p, 3, true);
        assert!(get(&p, 1, data::SOLO) < 0.5 && get(&p, 3, data::SOLO) > 0.5);
        toggle_solo(&p, 3, true);
        assert!((0..TRACKS).all(|k| get(&p, k, data::SOLO) < 0.5));
    }
}

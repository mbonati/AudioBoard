//! SPLIT: separates a Stems track into stems (vocals, drums, bass, guitar,
//! keys and the rest), on this computer, with the Hybrid Transformer Demucs
//! models (see the `audioboard-demix` crate), and adds them as tracks.
//!
//! **Quality.**
//! - *Fast*: the 6-source model (`htdemucs_6s`) alone, one pass.
//! - *High*: vocals, drums and bass each from its fine-tuned specialist
//!   (`htdemucs_ft_*`, Demucs' best), guitar and keys from the 6-source
//!   model; one pass.
//! - *Best*: as High, with three passes per model at different time shifts,
//!   averaged (Demucs' "shifts": a little cleaner, three times as long).
//!
//! **The stems add up to the mix.** *Other* is what the stems chosen
//! leave: the track minus their sum. With Vocals and Other chosen, Other is
//! the instrumental; with them all, it is what is neither of the five. So
//! the stems played together null against the original.
//!
//! **Normalisation** (optional): to a true-peak level or to a loudness in
//! LUFS, each stem on its own or all by one gain (*keep the balance*: the
//! gain that brings their sum, the mix, to the target, so that the stems
//! still add up to the mix, louder or quieter).
//!
//! The stems are written as WAV files (32-bit float or 24-bit), at the
//! track's sample rate, into a folder beside its file. Separation runs on a
//! thread of its own, the chunks of the song on as many threads as the
//! processor has cores; the panel shows its progress ([`Status`]) and may
//! cancel it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use audioboard_demix::{self as demix, Source};

use super::{Clip, TRACKS, data, lanes};
use crate::audio::loudness::{self, Bits, Target};
use crate::audio::modules::ModuleParams;

/// A stem the panel offers.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Stem {
    Vocals,
    Drums,
    Bass,
    Guitar,
    Keys,
    Other,
}

pub const STEMS: [Stem; 6] = [
    Stem::Vocals,
    Stem::Drums,
    Stem::Bass,
    Stem::Guitar,
    Stem::Keys,
    Stem::Other,
];

impl Stem {
    pub fn label(self) -> &'static str {
        match self {
            Stem::Vocals => "Vocals",
            Stem::Drums => "Drums",
            Stem::Bass => "Bass",
            Stem::Guitar => "Guitar",
            Stem::Keys => "Keys",
            Stem::Other => "Other",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Stem::Vocals => "lead and backing vocals",
            Stem::Drums => "drum kit and percussion",
            Stem::Bass => "bass guitar, synth bass",
            Stem::Guitar => "electric and acoustic guitars",
            Stem::Keys => "piano, keyboards",
            Stem::Other => "everything the stems above leave: the stems add up to the mix",
        }
    }

    /// The colour (an index into the panel's palette) its track gets.
    pub fn color(self) -> usize {
        match self {
            Stem::Vocals => 7, // pink
            Stem::Drums => 2,  // yellow
            Stem::Bass => 0,   // blue
            Stem::Guitar => 3, // orange
            Stem::Keys => 5,   // purple
            Stem::Other => 11, // grey
        }
    }

    /// The model output it is; none for Other (the remainder).
    fn source(self) -> Option<Source> {
        match self {
            Stem::Vocals => Some(Source::Vocals),
            Stem::Drums => Some(Source::Drums),
            Stem::Bass => Some(Source::Bass),
            Stem::Guitar => Some(Source::Guitar),
            Stem::Keys => Some(Source::Piano),
            Stem::Other => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Quality {
    Fast,
    High,
    Best,
}

pub const QUALITIES: [Quality; 3] = [Quality::Fast, Quality::High, Quality::Best];

impl Quality {
    pub fn label(self) -> &'static str {
        match self {
            Quality::Fast => "Fast",
            Quality::High => "High",
            Quality::Best => "Best",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Quality::Fast => "the 6-source model alone, one pass",
            Quality::High => "a fine-tuned model for each of vocals, drums and bass",
            Quality::Best => "as High, three passes per model at different shifts, averaged",
        }
    }

    fn passes(self) -> usize {
        match self {
            Quality::Best => 3,
            _ => 1,
        }
    }
}

/// A weights file.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum ModelFile {
    SixSource,
    FtVocals,
    FtDrums,
    FtBass,
}

impl ModelFile {
    pub fn file_name(self) -> &'static str {
        match self {
            ModelFile::SixSource => "ggml-model-htdemucs-6s-f16.bin",
            ModelFile::FtVocals => "ggml-model-htdemucs_ft_vocals-4s-f16.bin",
            ModelFile::FtDrums => "ggml-model-htdemucs_ft_drums-4s-f16.bin",
            ModelFile::FtBass => "ggml-model-htdemucs_ft_bass-4s-f16.bin",
        }
    }

    fn label(self) -> &'static str {
        match self {
            ModelFile::SixSource => "6-source model",
            ModelFile::FtVocals => "vocals model",
            ModelFile::FtDrums => "drums model",
            ModelFile::FtBass => "bass model",
        }
    }

    /// The sources taken from it.
    fn takes(self, stems: &[Stem], quality: Quality) -> Vec<Source> {
        match self {
            ModelFile::FtVocals => vec![Source::Vocals],
            ModelFile::FtDrums => vec![Source::Drums],
            ModelFile::FtBass => vec![Source::Bass],
            ModelFile::SixSource => stems
                .iter()
                .filter(|s| {
                    quality == Quality::Fast || matches!(s, Stem::Guitar | Stem::Keys)
                })
                .filter_map(|s| s.source())
                .collect(),
        }
    }
}

/// The models a separation of `stems` at `quality` needs, in the order
/// they run.
pub fn models_for(stems: &[Stem], quality: Quality) -> Vec<ModelFile> {
    let has = |s| stems.contains(&s);
    let mut m = Vec::new();
    if quality == Quality::Fast {
        if stems.iter().any(|s| s.source().is_some()) {
            m.push(ModelFile::SixSource);
        }
        return m;
    }
    if has(Stem::Vocals) {
        m.push(ModelFile::FtVocals);
    }
    if has(Stem::Drums) {
        m.push(ModelFile::FtDrums);
    }
    if has(Stem::Bass) {
        m.push(ModelFile::FtBass);
    }
    if has(Stem::Guitar) || has(Stem::Keys) {
        m.push(ModelFile::SixSource);
    }
    m
}

/// Where the models are looked for, in order: `AUDIOBOARD_MODELS`, the
/// app's own (`Resources/models` in the macOS bundle, `models` beside the
/// program elsewhere), the user's (`…/AudioBoard/models` in the
/// application data folder), and the source tree's `models` (a build from
/// source).
pub fn model_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(d) = std::env::var_os("AUDIOBOARD_MODELS") {
        dirs.push(PathBuf::from(d));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin) = exe.parent()
    {
        dirs.push(bin.join("../Resources/models"));
        dirs.push(bin.join("models"));
    }
    if let Some(d) = crate::project::data_dir() {
        dirs.push(d.join("models"));
    }
    dirs.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("models"));
    dirs
}

/// The user's models folder (where `scripts/fetch-stem-models.sh` puts
/// them, and where the panel sends the user).
pub fn user_model_dir() -> Option<PathBuf> {
    crate::project::data_dir().map(|d| d.join("models"))
}

/// Where model `m` is, if anywhere.
pub fn find_model(m: ModelFile) -> Option<PathBuf> {
    model_dirs()
        .into_iter()
        .map(|d| d.join(m.file_name()))
        .find(|p| p.is_file())
}

/// The models present.
pub fn installed() -> Vec<ModelFile> {
    [
        ModelFile::SixSource,
        ModelFile::FtVocals,
        ModelFile::FtDrums,
        ModelFile::FtBass,
    ]
    .into_iter()
    .filter(|&m| find_model(m).is_some())
    .collect()
}

/// What the panel asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub stems: Vec<Stem>,
    pub quality: Quality,
    /// None: as separated.
    pub normalize: Option<Target>,
    /// One gain for all the stems (their sum to the target), or one each.
    pub keep_balance: bool,
    pub bits: Bits,
    /// Mute the track separated once its stems are in.
    pub mute_source: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            stems: vec![Stem::Vocals, Stem::Drums, Stem::Bass, Stem::Guitar, Stem::Keys, Stem::Other],
            quality: Quality::High,
            normalize: None,
            keep_balance: true,
            bits: Bits::Float32,
            mute_source: true,
        }
    }
}

// ---------------------------------------------------------------------------
// Progress
// ---------------------------------------------------------------------------

/// A step of the work, as the panel lists it.
#[derive(Clone, Debug)]
pub struct Step {
    pub label: String,
    /// Its share of the time, roughly.
    weight: f32,
    /// 0…1.
    pub done: f32,
}

/// Where a separation is.
#[derive(Clone, Debug)]
pub struct Status {
    /// The track separated (its name and lane) and the stems asked for.
    pub track: String,
    pub source_id: u64,
    pub stems: Vec<Stem>,
    pub quality: Quality,
    pub steps: Vec<Step>,
    /// The step running.
    pub current: usize,
    pub started: Instant,
    /// Set when it has ended.
    pub outcome: Option<Outcome>,
    /// When the progress first moved past the loading (for the estimate).
    work_from: Option<(Instant, f32)>,
    /// While a model separates: each core's share of the track (equal
    /// parts, in order) and how far through it the core is.
    pub chunks: Vec<f32>,
    /// For each of `stems`, the step after which it is known.
    pub ready_after: Vec<usize>,
    /// The track's length, and its waveform's peaks (0…1) for the window.
    pub seconds: f64,
    pub peaks: Arc<Vec<f32>>,
}

#[derive(Clone, Debug)]
pub enum Outcome {
    /// The stems written, and the folder they are in.
    Done {
        files: Vec<(Stem, PathBuf, Option<f32>)>,
        folder: PathBuf,
        seconds: f64,
        added: usize,
    },
    Cancelled,
    Failed(String),
}

impl Status {
    /// The whole job's fraction done.
    pub fn progress(&self) -> f32 {
        let total: f32 = self.steps.iter().map(|s| s.weight).sum();
        if total <= 0.0 {
            return 0.0;
        }
        self.steps.iter().map(|s| s.weight * s.done).sum::<f32>() / total
    }

    /// Seconds left, once there is enough to go on.
    pub fn remaining(&self) -> Option<f64> {
        let (t0, p0) = self.work_from?;
        let p = self.progress();
        let dt = t0.elapsed().as_secs_f64();
        if p - p0 < 0.01 || dt < 3.0 {
            return None;
        }
        Some(dt / (p - p0) as f64 * (1.0 - p) as f64)
    }

    pub fn running(&self) -> bool {
        self.outcome.is_none()
    }
}

/// A separation under way (or ended, until the panel lets it go).
pub struct Job {
    status: Mutex<Status>,
    cancel: AtomicBool,
}

impl Job {
    pub fn status(&self) -> Status {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn update(&self, f: impl FnOnce(&mut Status)) {
        f(&mut self.status.lock().unwrap_or_else(|e| e.into_inner()));
    }

    /// Step `i` is running and `done` through.
    fn at(&self, i: usize, done: f32) {
        self.update(|s| {
            if s.current != i {
                s.chunks.clear();
            }
            s.current = i;
            if let Some(st) = s.steps.get_mut(i) {
                st.done = done.clamp(0.0, 1.0);
            }
            for st in s.steps.iter_mut().take(i) {
                st.done = 1.0;
            }
            if s.work_from.is_none() && done > 0.0 && s.steps[i].weight >= 1.0 {
                let p = s.progress();
                s.work_from = Some((Instant::now(), p));
            }
        });
    }
}

impl Job {
    /// Step `i` separates on cores whose parts are `chunks` through.
    fn at_chunks(&self, i: usize, chunks: &[f32]) {
        let done = chunks.iter().sum::<f32>() / chunks.len().max(1) as f32;
        self.at(i, done);
        self.update(|s| {
            s.chunks.clear();
            s.chunks.extend(chunks.iter().map(|c| c.clamp(0.0, 1.0)));
        });
    }
}

/// The steps of separating `stems` at `quality` with `models` (normalised
/// or not), and for each stem the step after which it is known.
fn plan(options: &Options, models: &[ModelFile]) -> (Vec<Step>, Vec<usize>) {
    let passes = options.quality.passes();
    let mut steps = vec![Step {
        label: "Preparing the audio".into(),
        weight: 0.02,
        done: 0.0,
    }];
    let mut ready = vec![usize::MAX; options.stems.len()];
    for m in models {
        steps.push(Step {
            label: format!("Loading the {}", m.label()),
            weight: 0.01,
            done: 0.0,
        });
        let takes = m.takes(&options.stems, options.quality);
        let what = takes.iter().map(|s| source_label(*s)).collect::<Vec<_>>().join(", ");
        for k in 0..passes {
            steps.push(Step {
                label: if passes > 1 {
                    format!("Separating {what} · pass {} of {passes}", k + 1)
                } else {
                    format!("Separating {what}")
                },
                // The 6-source model is about as heavy as a 4-source one.
                weight: 1.0,
                done: 0.0,
            });
        }
        for (i, stem) in options.stems.iter().enumerate() {
            if stem.source().is_some_and(|src| takes.contains(&src)) {
                ready[i] = steps.len() - 1;
            }
        }
    }
    let build = steps.len();
    for (label, weight) in [
        ("Building the stems", 0.01),
        ("Normalizing", if options.normalize.is_some() { 0.02 } else { 0.0 }),
        ("Writing the files", 0.03),
    ] {
        if weight > 0.0 {
            steps.push(Step {
                label: label.into(),
                weight,
                done: 0.0,
            });
        }
    }
    for r in &mut ready {
        if *r == usize::MAX {
            *r = build; // Other, the rest of the track
        }
    }
    (steps, ready)
}

/// The peaks of `clip`'s waveform in `n` bins, 0…1 (the loudest).
fn peaks(clip: &Clip, n: usize) -> Vec<f32> {
    let len = clip.left.len();
    let right = if clip.stereo() { &clip.right } else { &clip.left };
    let mut out: Vec<f32> = (0..n)
        .map(|i| {
            let (a, b) = (i * len / n, ((i + 1) * len / n).min(len));
            (a..b)
                .step_by(((b - a) / 256).max(1))
                .map(|j| clip.left[j].abs().max(right[j].abs()))
                .fold(0.0, f32::max)
        })
        .collect();
    let top = out.iter().cloned().fold(1e-6, f32::max);
    out.iter_mut().for_each(|x| *x /= top);
    out
}

/// The separations, one per Stems node at most, by the node's parameters.
static JOBS: Mutex<Option<HashMap<usize, Arc<Job>>>> = Mutex::new(None);

fn key(p: &Arc<ModuleParams>) -> usize {
    Arc::as_ptr(p) as usize
}

/// The node's separation, running or ended.
pub fn job(p: &Arc<ModuleParams>) -> Option<Arc<Job>> {
    JOBS.lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&key(p)).cloned())
}

/// Forgets the node's ended separation (the panel has shown it).
pub fn dismiss(p: &Arc<ModuleParams>) {
    let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = jobs.as_mut()
        && m.get(&key(p)).is_some_and(|j| !j.status().running())
    {
        m.remove(&key(p));
    }
}

/// A separation that only shows (the site's pictures): `step` running,
/// `done` through it, the steps before it done. Unused unless the snapshot
/// tool is included in the tests.
#[cfg(test)]
#[allow(dead_code)]
pub fn show_job(p: &Arc<ModuleParams>, t: usize, options: &Options, step: usize, done: f32) {
    let l = lanes(p);
    let (steps, ready_after) = plan(options, &models_for(&options.stems, options.quality));
    let clip = l[t].clip.clone();
    let job = Arc::new(Job {
        status: Mutex::new(Status {
            track: l[t].name.clone(),
            source_id: l[t].id,
            stems: options.stems.clone(),
            quality: options.quality,
            steps,
            current: 0,
            started: Instant::now() - std::time::Duration::from_secs(152),
            outcome: None,
            work_from: None,
            chunks: Vec::new(),
            ready_after,
            seconds: clip.as_ref().map_or(240.0, |c| c.seconds()),
            peaks: Arc::new(clip.as_ref().map(|c| peaks(c, 400)).unwrap_or_default()),
        }),
        cancel: AtomicBool::new(false),
    });
    // the cores a little apart, as they are
    let cores = [1.04, 0.93, 1.1, 0.88, 1.0, 0.97];
    job.at_chunks(step, &cores.map(|c: f32| (done * c).min(1.0)));
    job.update(|s| s.work_from = Some((Instant::now() - std::time::Duration::from_secs(140), 0.0)));
    JOBS.lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(key(p), job);
}

/// Why `options` can't run on track `t` now, if they can't.
pub fn check(p: &ModuleParams, t: usize, options: &Options) -> Result<(), String> {
    let l = lanes(p);
    let lane = l.get(t).ok_or("select a track")?;
    if lane.clip.is_none() {
        return Err(if lane.loading {
            "the track is still loading".into()
        } else {
            "the track's file could not be read".into()
        });
    }
    if !options.stems.iter().any(|s| s.source().is_some()) {
        return Err("choose at least one stem besides Other".into());
    }
    let free = TRACKS - l.len();
    if options.stems.len() > free {
        return Err(format!(
            "{} stems need {} free tracks; the node has {free}",
            options.stems.len(),
            options.stems.len()
        ));
    }
    if !demix::cpu_supported() {
        return Err("this processor lacks AVX2/FMA, which the separation needs".into());
    }
    let missing: Vec<_> = models_for(&options.stems, options.quality)
        .into_iter()
        .filter(|&m| find_model(m).is_none())
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "missing model{}: {}",
            if missing.len() > 1 { "s" } else { "" },
            missing.iter().map(|m| m.file_name()).collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(())
}

/// Starts separating track `t` (UI thread). The stems become tracks when
/// done.
pub fn start(p: &Arc<ModuleParams>, t: usize, options: Options) -> Result<Arc<Job>, String> {
    check(p, t, &options)?;
    if job(p).is_some_and(|j| j.status().running()) {
        return Err("a separation is already running on this node".into());
    }
    let l = lanes(p);
    let lane = l[t].clone();
    let clip = lane.clip.clone().ok_or("the track has no sound")?;
    let offset = super::offset(p, t);

    let models = models_for(&options.stems, options.quality);
    let (steps, ready_after) = plan(&options, &models);
    let job = Arc::new(Job {
        status: Mutex::new(Status {
            track: lane.name.clone(),
            source_id: lane.id,
            stems: options.stems.clone(),
            quality: options.quality,
            steps,
            current: 0,
            started: Instant::now(),
            outcome: None,
            work_from: None,
            chunks: Vec::new(),
            ready_after,
            seconds: clip.seconds(),
            peaks: Arc::new(peaks(&clip, 400)),
        }),
        cancel: AtomicBool::new(false),
    });
    JOBS.lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(key(p), job.clone());

    let (worker, params) = (job.clone(), p.clone());
    let spawned = std::thread::Builder::new()
        .name("stems-split".into())
        .spawn(move || {
            let outcome = match run(&worker, &clip, &lane.path, &options, &models) {
                Ok((files, folder)) => {
                    let added = add_stems(&params, lane.id, offset, &files, options.mute_source);
                    Outcome::Done {
                        files,
                        folder,
                        seconds: worker.status().started.elapsed().as_secs_f64(),
                        added,
                    }
                }
                Err(demix::Error::Cancelled) => Outcome::Cancelled,
                Err(demix::Error::Failed(e)) => Outcome::Failed(e),
            };
            worker.update(|s| {
                if matches!(outcome, Outcome::Done { .. }) {
                    for st in &mut s.steps {
                        st.done = 1.0;
                    }
                }
                s.outcome = Some(outcome);
            });
        });
    if let Err(e) = spawned {
        job.update(|s| s.outcome = Some(Outcome::Failed(e.to_string())));
    }
    Ok(job)
}

fn source_label(s: Source) -> &'static str {
    match s {
        Source::Vocals => "vocals",
        Source::Drums => "drums",
        Source::Bass => "bass",
        Source::Guitar => "guitar",
        Source::Piano => "keys",
        Source::Other => "other",
    }
}

/// Threads to separate on: the physical cores, about (more only slows
/// Eigen's matrix products down).
fn threads() -> usize {
    let logical = std::thread::available_parallelism().map_or(4, |n| n.get());
    let physical = if logical >= 8 { logical / 2 } else { logical };
    physical.clamp(1, 8)
}

/// The time shifts (in samples at 44.1 kHz) of `passes` passes: spread
/// evenly over Demucs' half second, so that each pass sees the music
/// differently cut.
fn shifts(passes: usize) -> Vec<u32> {
    let max = demix::SAMPLE_RATE / 2;
    (0..passes)
        .map(|k| ((2 * k + 1) as u64 * max as u64 / (2 * passes as u64)) as u32)
        .collect()
}

type Stereo = [Vec<f32>; 2];

/// The separation proper (on its own thread): returns each stem's file,
/// with the gain applied to it in dB (when normalised).
#[allow(clippy::type_complexity)]
fn run(
    job: &Job,
    clip: &Clip,
    source_path: &str,
    options: &Options,
    models: &[ModelFile],
) -> Result<(Vec<(Stem, PathBuf, Option<f32>)>, PathBuf), demix::Error> {
    let fail = |e: String| demix::Error::Failed(e);
    let check = || {
        if job.cancelled() {
            Err(demix::Error::Cancelled)
        } else {
            Ok(())
        }
    };
    let rate = demix::SAMPLE_RATE as f64;
    let mut step = 0;

    // The track at 44.1 kHz, in stereo.
    job.at(step, 0.0);
    let right_src = if clip.stereo() { &clip.right } else { &clip.left };
    let mix: Stereo = [
        loudness::resample(&clip.left, clip.rate as f64, rate),
        loudness::resample(right_src, clip.rate as f64, rate),
    ];
    let n = mix[0].len();
    check()?;
    step += 1;

    // Each model in turn, its passes averaged.
    let mut found: HashMap<Source, Stereo> = HashMap::new();
    let passes = options.quality.passes();
    let threads = threads();
    for &m in models {
        job.at(step, 0.0);
        let path = find_model(m).ok_or_else(|| fail(format!("{} is missing", m.file_name())))?;
        let model = demix::Model::load(&path).map_err(fail)?;
        check()?;
        step += 1;
        let keep = m.takes(&options.stems, options.quality);
        let kept = model.kept(&keep);
        let mut sum: Vec<Stereo> = kept.iter().map(|_| [vec![0.0; n], vec![0.0; n]]).collect();
        for shift in shifts(passes) {
            job.at(step, 0.0);
            let s = step;
            let out = model.separate(&mix[0], &mix[1], threads, Some(shift), &keep, &|f| {
                job.at_chunks(s, f);
                !job.cancelled()
            })?;
            for (acc, o) in sum.iter_mut().zip(out) {
                for c in 0..2 {
                    for (a, b) in acc[c].iter_mut().zip(&o[c]) {
                        *a += b;
                    }
                }
            }
            step += 1;
        }
        let k = 1.0 / passes as f32;
        for (src, mut s) in kept.into_iter().zip(sum) {
            for c in s.iter_mut() {
                c.iter_mut().for_each(|x| *x *= k);
            }
            found.insert(src, s);
        }
    }

    // The stems, back at the track's rate and in its channels; Other is
    // the track minus their sum, at its own rate, so that they add up to it
    // exactly.
    job.at(step, 0.0);
    drop(mix);
    let out_rate = clip.rate.round().max(1.0) as u32;
    let mono = !clip.stereo();
    let frames = clip.frames();
    let back = |x: Vec<f32>| -> Vec<f32> {
        let mut y = if out_rate == demix::SAMPLE_RATE {
            x
        } else {
            loudness::resample(&x, rate, out_rate as f64)
        };
        y.resize(frames, 0.0);
        y
    };
    let mut stems: Vec<(Stem, Vec<f32>, Vec<f32>)> = Vec::new();
    for &s in &options.stems {
        if let Some(src) = s.source() {
            let [l, r] = found
                .remove(&src)
                .ok_or_else(|| fail(format!("no {} came out", s.label())))?;
            let (l, r) = if mono {
                (l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect(), Vec::new())
            } else {
                (back(l), back(r))
            };
            let l = if mono { back(l) } else { l };
            stems.push((s, l, r));
        }
    }
    if options.stems.contains(&Stem::Other) {
        let mut l = clip.left.clone();
        let mut r = if mono { Vec::new() } else { clip.right.clone() };
        for (_, sl, sr) in &stems {
            for (a, b) in l.iter_mut().zip(sl) {
                *a -= b;
            }
            for (a, b) in r.iter_mut().zip(sr) {
                *a -= b;
            }
        }
        stems.push((Stem::Other, l, r));
    }
    check()?;
    step += 1;

    // Normalising.
    let mut gains: Vec<Option<f32>> = vec![None; stems.len()];
    if let Some(target) = options.normalize {
        job.at(step, 0.0);
        let r = out_rate as f32;
        if options.keep_balance {
            let len = stems.first().map_or(0, |s| s.1.len());
            let mut sum = [vec![0.0f32; len], vec![0.0f32; if mono { 0 } else { len }]];
            for (_, l, rr) in &stems {
                for (a, b) in sum[0].iter_mut().zip(l) {
                    *a += b;
                }
                for (a, b) in sum[1].iter_mut().zip(rr) {
                    *a += b;
                }
            }
            let mut g = loudness::gain_for(&loudness::measure(r, &sum[0], &sum[1]), target);
            // No stem over 0 dBFS in a 24-bit file.
            if options.bits == Bits::Int24 {
                let top = stems
                    .iter()
                    .map(|(_, l, rr)| loudness::measure(r, l, rr).true_peak_db)
                    .fold(f32::MIN, f32::max);
                g = g.min(-0.1 - top);
            }
            gains.iter_mut().for_each(|x| *x = Some(g));
        } else {
            for (i, (_, l, rr)) in stems.iter().enumerate() {
                gains[i] = Some(loudness::gain_for(&loudness::measure(r, l, rr), target));
                job.at(step, (i + 1) as f32 / stems.len() as f32);
            }
        }
        step += 1;
    }
    check()?;

    // Writing.
    job.at(step, 0.0);
    let folder = stems_folder(Path::new(source_path));
    std::fs::create_dir_all(&folder).map_err(|e| fail(format!("{}: {e}", folder.display())))?;
    let base = Path::new(source_path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Track".into());
    let mut files = Vec::new();
    let count = stems.len();
    for (i, (s, mut l, mut r)) in stems.into_iter().enumerate() {
        check()?;
        if let Some(g) = gains[i] {
            let k = loudness::gain(g);
            l.iter_mut().for_each(|x| *x *= k);
            r.iter_mut().for_each(|x| *x *= k);
        }
        let path = unique(&folder.join(format!("{base} - {}.wav", s.label())));
        loudness::write_wav(&path, out_rate, &l, &r, options.bits)
            .map_err(|e| fail(format!("{}: {e}", path.display())))?;
        files.push((s, path, gains[i]));
        job.at(step, (i + 1) as f32 / count as f32);
    }
    Ok((files, folder))
}

/// The folder a file's stems go to: "<name> Stems" beside it, or in the
/// user's documents when that can't be written.
fn stems_folder(source: &Path) -> PathBuf {
    let name = source
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Track".into());
    let beside = source.parent().map(|d| d.join(format!("{name} Stems")));
    if let Some(d) = &beside
        && (d.is_dir() || std::fs::create_dir_all(d).is_ok())
    {
        return d.clone();
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    home.join("Documents").join("AudioBoard Stems").join(name)
}

/// `p`, or "name (2).ext", "name (3).ext"… if it is taken.
fn unique(p: &Path) -> PathBuf {
    if !p.exists() {
        return p.to_path_buf();
    }
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = p.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    (2..)
        .map(|k| p.with_file_name(format!("{stem} ({k}).{ext}")))
        .find(|q| !q.exists())
        .expect("a free name")
}

/// Puts the stems in as tracks after the others, at the separated track's
/// place on the timeline, in their colours; mutes that track if asked (and
/// if it is still there). Returns how many went in.
fn add_stems(
    p: &Arc<ModuleParams>,
    source_id: u64,
    offset: f64,
    files: &[(Stem, PathBuf, Option<f32>)],
    mute_source: bool,
) -> usize {
    let paths: Vec<String> = files.iter().map(|f| f.1.to_string_lossy().into_owned()).collect();
    let before = lanes(p).len();
    let (added, _) = super::add_files(p, &paths);
    for (k, (s, _, _)) in files.iter().enumerate().take(added) {
        let t = before + k;
        super::set(p, t, data::OFFSET, offset as f32);
        super::set(p, t, data::COLOR, s.color() as f32);
    }
    if mute_source
        && let Some(t) = lanes(p).iter().position(|l| l.id == source_id)
    {
        super::set(p, t, data::MUTE, 1.0);
    }
    added
}

// ---------------------------------------------------------------------------
// Normalising a track
// ---------------------------------------------------------------------------

/// Normalises track `t` to `target`: writes "<name> (normalized).wav"
/// (32-bit float, beside the file) and swaps the track to it, keeping its
/// settings. Runs on a thread of its own; `done` gets the result (the gain
/// in dB, or why not).
pub fn normalize_track(
    p: &Arc<ModuleParams>,
    t: usize,
    target: Target,
    done: impl FnOnce(Result<f32, String>) + Send + 'static,
) {
    let l = lanes(p);
    let Some(lane) = l.get(t).cloned() else {
        done(Err("no such track".into()));
        return;
    };
    let Some(clip) = lane.clip.clone() else {
        done(Err("the track has no sound".into()));
        return;
    };
    let params = p.clone();
    let spawned = std::thread::Builder::new()
        .name("stems-normalize".into())
        .spawn(move || {
            let r = (|| {
                let m = loudness::measure(clip.rate, &clip.left, &clip.right);
                if m.true_peak_db < -120.0 {
                    return Err("the track is silent".to_owned());
                }
                let g = loudness::gain_for(&m, target);
                let k = loudness::gain(g);
                let left: Vec<f32> = clip.left.iter().map(|x| x * k).collect();
                let right: Vec<f32> = clip.right.iter().map(|x| x * k).collect();
                let src = Path::new(&lane.path);
                let name = src
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Track".into());
                let name = name.trim_end_matches(" (normalized)").to_owned();
                let dir = src.parent().map(Path::to_path_buf).unwrap_or_else(std::env::temp_dir);
                let path = unique(&dir.join(format!("{name} (normalized).wav")));
                loudness::write_wav(&path, clip.rate.round() as u32, &left, &right, Bits::Float32)?;
                super::replace_file(&params, lane.id, &path.to_string_lossy());
                Ok(g)
            })();
            done(r);
        });
    if let Err(e) = spawned {
        eprintln!("stems: could not start normalizing: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_models_follow_the_stems_and_quality() {
        use Stem::*;
        assert_eq!(models_for(&[Vocals, Other], Quality::Fast), vec![ModelFile::SixSource]);
        assert_eq!(models_for(&[Vocals, Other], Quality::High), vec![ModelFile::FtVocals]);
        assert_eq!(
            models_for(&STEMS, Quality::Best),
            vec![ModelFile::FtVocals, ModelFile::FtDrums, ModelFile::FtBass, ModelFile::SixSource]
        );
        assert!(models_for(&[Other], Quality::High).is_empty());
        // In High the 6-source model gives only guitar and keys.
        assert_eq!(
            ModelFile::SixSource.takes(&STEMS, Quality::High),
            vec![Source::Guitar, Source::Piano]
        );
        assert_eq!(ModelFile::SixSource.takes(&[Vocals, Bass], Quality::Fast).len(), 2);
    }

    #[test]
    fn shifts_spread_over_half_a_second() {
        assert_eq!(shifts(1), vec![11_025]);
        let s = shifts(3);
        assert_eq!(s.len(), 3);
        assert!(s.windows(2).all(|w| w[1] > w[0]) && s[2] < 22_050);
    }

    #[test]
    fn names_never_overwrite() {
        let dir = std::env::temp_dir().join(format!("split-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("Song - Vocals.wav");
        assert_eq!(unique(&a), a);
        std::fs::write(&a, b"x").unwrap();
        assert_eq!(unique(&a), dir.join("Song - Vocals (2).wav"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Separates a mix of the Showcase demo's drums, bass and keys stems
    /// (30 s), and checks each stem against the part it came from (its SDR).
    /// Needs the models: `cargo test --release separates_a_real_mix --
    /// --ignored --nocapture`.
    #[test]
    #[ignore]
    fn separates_a_real_mix() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("demos/Showcase/stems");
        let read = |f: &str| Clip::load(&dir.join(f)).expect(f);
        let parts = [
            (Stem::Drums, read("01 Drums.mp3")),
            (Stem::Bass, read("02 Bass.mp3")),
            (Stem::Keys, read("06 Keys.mp3")),
        ];
        let rate = parts[0].1.rate;
        let from = (rate * 30.0) as usize;
        let n = (rate * 30.0) as usize;
        // 3 dB down: the three parts' sum goes over full scale, which the
        // app's WAV reader clips when it reads the stems back
        let cut = |c: &Clip, ch: usize| -> Vec<f32> {
            let v = if ch == 1 && c.stereo() { &c.right } else { &c.left };
            v[from..from + n].iter().map(|x| x * 0.708).collect()
        };
        let mut mix = [vec![0.0f32; n], vec![0.0f32; n]];
        for (_, c) in &parts {
            for ch in 0..2 {
                for (m, x) in mix[ch].iter_mut().zip(cut(c, ch)) {
                    *m += x;
                }
            }
        }
        let clip = Clip::new(rate, mix[0].clone(), mix[1].clone());
        let quality = match std::env::var("SPLIT_QUALITY").as_deref() {
            Ok("fast") => Quality::Fast,
            Ok("best") => Quality::Best,
            _ => Quality::High,
        };
        let options = Options {
            stems: vec![Stem::Drums, Stem::Bass, Stem::Keys, Stem::Other],
            quality,
            ..Options::default()
        };
        let models = models_for(&options.stems, quality);
        let out = std::env::temp_dir().join(format!("split-mix-{}", std::process::id()));
        std::fs::create_dir_all(&out).unwrap();
        let src = out.join("Mix.wav");
        let job = Job {
            status: Mutex::new(Status {
                track: "Mix".into(),
                source_id: 0,
                stems: options.stems.clone(),
                quality,
                steps: (0..20).map(|_| Step { label: String::new(), weight: 1.0, done: 0.0 }).collect(),
                current: 0,
                started: Instant::now(),
                outcome: None,
                work_from: None,
                chunks: Vec::new(),
                ready_after: Vec::new(),
                seconds: 30.0,
                peaks: Arc::new(Vec::new()),
            }),
            cancel: AtomicBool::new(false),
        };
        let t0 = Instant::now();
        let (files, _) = run(&job, &clip, &src.to_string_lossy(), &options, &models).expect("separated");
        println!("{:?}: 30 s separated in {:.1} s", quality, t0.elapsed().as_secs_f64());
        let mut sum = [vec![0.0f32; n], vec![0.0f32; n]];
        for (stem, path, _) in &files {
            let got = Clip::load(path).unwrap();
            assert_eq!(got.frames(), n);
            for ch in 0..2 {
                let g = if ch == 1 { &got.right } else { &got.left };
                for (s, x) in sum[ch].iter_mut().zip(g) {
                    *s += x;
                }
            }
            let rms = (got.left.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / n as f64).sqrt();
            println!("{:7} level {:6.1} dBFS rms", stem.label(), 20.0 * rms.max(1e-9).log10());
            if let Some((_, c)) = parts.iter().find(|(s, _)| s == stem) {
                let want = cut(c, 0);
                let (sig, err) = want.iter().zip(&got.left).fold((0.0f64, 0.0f64), |(s, e), (w, g)| {
                    (s + (*w as f64).powi(2), e + ((w - g) as f64).powi(2))
                });
                let sdr = 10.0 * (sig / err.max(1e-12)).log10();
                let wrms = (want.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / n as f64).sqrt();
                println!(
                    "{:7} SDR {sdr:5.1} dB (the part itself: {:.1} dBFS rms)",
                    stem.label(),
                    20.0 * wrms.max(1e-9).log10()
                );
                // The demo's "keys" are synthesizers, which the models
                // (trained on real pianos) mostly leave in Other: only drums
                // and bass are held to a score.
                if *stem != Stem::Keys {
                    assert!(sdr > 6.0, "{}: {sdr}", stem.label());
                }
            }
        }
        // The stems add up to the mix.
        let err = sum[0].iter().zip(&mix[0]).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
        assert!(err < 1e-4, "the stems don't add up to the mix: {err}");
        let _ = std::fs::remove_dir_all(&out);
    }
}

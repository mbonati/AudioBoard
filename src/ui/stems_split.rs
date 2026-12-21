//! The Stems panel's SPLIT window: which stems to separate the selected
//! track into, at what quality, normalised how; then the separation's
//! progress, step by step, and what it wrote (see
//! `audio::modules::stems::split`).

use std::sync::Arc;

use egui::{Align2, Color32, RichText, Ui, vec2};

use super::theme;
use crate::audio::loudness::{Bits, Target};
use crate::audio::modules::ModuleParams;
use crate::audio::modules::stems::split::{
    self, ModelFile, Options, Outcome, QUALITIES, Quality, STEMS, Status, Stem,
};
use crate::audio::modules::stems::{self as st, TRACKS};

/// How the window normalises.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum NormMode {
    #[default]
    Off,
    Peak,
    Loudness,
}

/// Opens the window of the next Stems panel drawn on its selected track
/// (the site's pictures).
#[cfg(test)]
pub static OPEN_NEXT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The window's state, kept with the panel's.
#[derive(Clone, Debug)]
pub struct SplitUi {
    pub open: bool,
    /// The track to separate.
    pub track: usize,
    pub options: Options,
    pub norm: NormMode,
    pub peak_db: f32,
    pub lufs: f32,
}

impl Default for SplitUi {
    fn default() -> Self {
        SplitUi {
            open: false,
            track: 0,
            options: Options::default(),
            norm: NormMode::Off,
            peak_db: -1.0,
            lufs: -16.0,
        }
    }
}

impl SplitUi {
    /// Opens the window on track `t`, with the best quality the models
    /// installed allow, and as many stems as the `free` tracks hold (all,
    /// or the four main ones, or vocals and the instrumental).
    pub fn open_on(&mut self, t: usize, free: usize) {
        self.open = true;
        self.track = t;
        if self.options.stems.len() > free {
            self.options.stems = [
                STEMS.to_vec(),
                vec![Stem::Vocals, Stem::Drums, Stem::Bass, Stem::Other],
                vec![Stem::Vocals, Stem::Other],
            ]
            .into_iter()
            .find(|s| s.len() <= free)
            .unwrap_or_else(|| vec![Stem::Vocals, Stem::Other]);
        }
        let have = split::installed();
        let full = [ModelFile::FtVocals, ModelFile::FtDrums, ModelFile::FtBass]
            .iter()
            .all(|m| have.contains(m));
        if !full && have.contains(&ModelFile::SixSource) {
            self.options.quality = Quality::Fast;
        }
    }

    fn target(&self) -> Option<Target> {
        match self.norm {
            NormMode::Off => None,
            NormMode::Peak => Some(Target::Peak(self.peak_db)),
            NormMode::Loudness => Some(Target::Loudness {
                lufs: self.lufs,
                ceiling: -1.0,
            }),
        }
    }
}

pub fn clock(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Seconds of work per second of music and per model pass, on a core
/// with all the cores busy (Demucs' overlapping segments included);
/// measured on an Intel i7-9750H (see the crate's README), for a rough
/// estimate before starting.
const WORK_PER_SECOND: f64 = 6.5;

fn estimate(seconds: f64, options: &Options) -> f64 {
    let models = split::models_for(&options.stems, options.quality).len();
    let passes = if options.quality == Quality::Best { 3 } else { 1 };
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let cores = if cores >= 8 { cores / 2 } else { cores }.clamp(1, 8) as f64;
    seconds * WORK_PER_SECOND * (models * passes) as f64 / cores + 5.0 * models as f64
}

/// Draws the window when it is open (or a separation of the node has
/// ended unseen: then it reports and lets it go). `notify` shows a line in
/// the panel's footer.
pub fn window(
    ctx: &egui::Context,
    id: egui::Id,
    p: &Arc<ModuleParams>,
    ui_state: &mut SplitUi,
    notify: &mut dyn FnMut(String, bool),
) {
    let job = split::job(p);
    let status = job.as_ref().map(|j| j.status());
    if !ui_state.open {
        // Ended while hidden: say so in the footer.
        if let Some(s) = &status
            && let Some(o) = &s.outcome
        {
            let (text, err) = summary(s, o);
            notify(text, err);
            split::dismiss(p);
        }
        return;
    }
    let lanes = st::lanes(p);
    let track_name = status
        .as_ref()
        .map(|s| s.track.clone())
        .or_else(|| lanes.get(ui_state.track).map(|l| l.name.clone()))
        .unwrap_or_default();
    let mut open = true;
    let mut close = false;
    egui::Window::new(format!("Split into stems · {track_name}"))
        .id(id)
        .collapsible(false)
        .resizable(false)
        // starts in the middle of the screen, then goes where it is dragged
        // (by its title)
        .default_pos(ctx.content_rect().center())
        .pivot(Align2::CENTER_CENTER)
        .movable(true)
        .constrain(true)
        .default_width(420.0)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.set_min_width(420.0);
            match (&job, &status) {
                (Some(job), Some(s)) if s.running() => progress(ui, s, job),
                (Some(_), Some(s)) => {
                    if done(ui, s) {
                        close = true;
                    }
                }
                _ => {
                    if setup(ui, p, ui_state) {
                        close = true;
                    }
                }
            }
        });
    if !open || close {
        ui_state.open = false;
        if status.as_ref().is_some_and(|s| !s.running()) {
            split::dismiss(p);
        }
    }
    if status.as_ref().is_some_and(|s| s.running()) {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

/// The footer's line for an ended separation.
pub fn summary(s: &Status, o: &Outcome) -> (String, bool) {
    match o {
        Outcome::Done { files, added, seconds, .. } => (
            format!(
                "{}: {} stems in {} ({added} tracks added)",
                s.track,
                files.len(),
                clock(*seconds)
            ),
            *added < files.len(),
        ),
        Outcome::Cancelled => (format!("{}: separation cancelled", s.track), false),
        Outcome::Failed(e) => (format!("{}: separation failed: {e}", s.track), true),
    }
}

fn faint(text: impl Into<String>) -> RichText {
    RichText::new(text).color(theme::TEXT_FAINT).size(11.0)
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).strong().color(theme::TEXT_DIM));
}

/// The choices; true when the window should close.
fn setup(ui: &mut Ui, p: &Arc<ModuleParams>, s: &mut SplitUi) -> bool {
    let lanes = st::lanes(p);
    let clip = lanes.get(s.track).and_then(|l| l.clip.clone());
    match &clip {
        Some(c) => {
            ui.label(faint(format!(
                "{} · {} · {:.1} kHz · {}",
                clock(c.seconds()),
                if c.stereo() { "stereo" } else { "mono" },
                c.rate / 1000.0,
                "separated on this computer, nothing goes online"
            )));
        }
        None => {
            ui.label(RichText::new("Select a track that has loaded.").color(theme::TEXT_DIM));
        }
    }

    heading(ui, "Stems");
    let free = TRACKS - lanes.len();
    for stem in STEMS {
        let mut on = s.options.stems.contains(&stem);
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(8.0, 14.0), egui::Sense::hover());
            ui.painter().rect_filled(r, 2.0, super::stems::color(stem.color()));
            if ui.checkbox(&mut on, stem.label()).changed() {
                if on {
                    s.options.stems.push(stem);
                    s.options.stems.sort_by_key(|x| STEMS.iter().position(|y| y == x));
                } else {
                    s.options.stems.retain(|x| *x != stem);
                }
            }
            ui.label(faint(stem.hint()));
        });
    }
    ui.horizontal(|ui| {
        if ui.small_button("All").clicked() {
            s.options.stems = STEMS.to_vec();
        }
        if ui.small_button("Vocals + instrumental").clicked() {
            s.options.stems = vec![Stem::Vocals, Stem::Other];
        }
        if ui.small_button("Rhythm section").clicked() {
            s.options.stems = vec![Stem::Drums, Stem::Bass, Stem::Other];
        }
        ui.label(faint(format!("{free} free tracks")));
    });

    heading(ui, "Quality");
    let have = split::installed();
    for q in QUALITIES {
        let missing: Vec<_> = split::models_for(&STEMS, q)
            .into_iter()
            .filter(|m| !have.contains(m))
            .collect();
        ui.horizontal(|ui| {
            let r = ui.add_enabled(
                missing.is_empty(),
                egui::RadioButton::new(s.options.quality == q, q.label()),
            );
            if r.clicked() {
                s.options.quality = q;
            }
            ui.label(faint(q.hint()));
        });
    }
    if let Some(c) = &clip {
        ui.label(faint(format!(
            "About {} for this track at {}",
            clock(estimate(c.seconds(), &s.options)),
            s.options.quality.label()
        )));
    }
    models_note(ui, &have);

    heading(ui, "Normalize");
    ui.horizontal(|ui| {
        ui.radio_value(&mut s.norm, NormMode::Off, "Off");
        ui.radio_value(&mut s.norm, NormMode::Peak, "Peak");
        ui.radio_value(&mut s.norm, NormMode::Loudness, "Loudness");
        match s.norm {
            NormMode::Off => {}
            NormMode::Peak => {
                ui.add(
                    egui::DragValue::new(&mut s.peak_db)
                        .range(-24.0..=0.0)
                        .speed(0.1)
                        .suffix(" dBTP"),
                );
            }
            NormMode::Loudness => {
                ui.add(
                    egui::DragValue::new(&mut s.lufs)
                        .range(-36.0..=-6.0)
                        .speed(0.1)
                        .suffix(" LUFS"),
                );
                for v in [-14.0, -16.0, -23.0] {
                    if ui.small_button(format!("{v:.0}")).clicked() {
                        s.lufs = v;
                    }
                }
            }
        }
    });
    if s.norm != NormMode::Off {
        ui.checkbox(
            &mut s.options.keep_balance,
            "Keep the balance: one gain for every stem, so they still add up to the mix",
        );
        if s.norm == NormMode::Loudness {
            ui.label(faint("Integrated loudness (EBU R128), true peak held at −1 dBTP"));
        }
    }

    heading(ui, "Files");
    ui.horizontal(|ui| {
        ui.radio_value(&mut s.options.bits, Bits::Float32, "WAV 32-bit float");
        ui.radio_value(&mut s.options.bits, Bits::Int24, "WAV 24-bit");
    });
    ui.checkbox(&mut s.options.mute_source, "Mute the original track once the stems are in");
    ui.label(faint("Written to a \"<name> Stems\" folder beside the track's file"));

    s.options.normalize = s.target();
    let why = split::check(p, s.track, &s.options).err();
    ui.add_space(10.0);
    let mut close = false;
    ui.horizontal(|ui| {
        let go = ui.add_enabled(
            why.is_none(),
            egui::Button::new(RichText::new("  Split  ").strong()).fill(theme::ACCENT.gamma_multiply(0.45)),
        );
        if go.clicked() {
            if let Err(e) = split::start(p, s.track, s.options.clone()) {
                ui.label(RichText::new(e).color(Color32::from_rgb(236, 84, 70)));
            }
        }
        if ui.button("Cancel").clicked() {
            close = true;
        }
        if let Some(w) = &why {
            ui.label(RichText::new(w).color(Color32::from_rgb(236, 140, 70)).size(11.0));
        }
    });
    close
}

/// Which models are there, and where to put the others.
fn models_note(ui: &mut Ui, have: &[ModelFile]) {
    let all = [
        ModelFile::SixSource,
        ModelFile::FtVocals,
        ModelFile::FtDrums,
        ModelFile::FtBass,
    ];
    let missing: Vec<_> = all.iter().filter(|m| !have.contains(m)).collect();
    if missing.is_empty() {
        return;
    }
    ui.add_space(4.0);
    egui::Frame::new()
        .fill(theme::INSET)
        .corner_radius(4.0)
        .inner_margin(8.0)
        .show(ui, |ui| {
            ui.label(
                RichText::new(if have.is_empty() {
                    "The separation models are not installed"
                } else {
                    "Some models are missing: the qualities that need them are off"
                })
                .color(Color32::from_rgb(236, 180, 70)),
            );
            for m in &missing {
                ui.label(faint(format!("· {}", m.file_name())));
            }
            ui.label(faint(
                "Install them once with scripts/fetch-stem-models.sh (the only step that goes online), or copy the files into the models folder.",
            ));
            if let Some(dir) = split::user_model_dir()
                && ui.button("Open the models folder").clicked()
            {
                let _ = super::app::reveal(&dir);
            }
        });
}

/// The separation under way.
fn progress(ui: &mut Ui, s: &Status, job: &split::Job) {
    let p = s.progress();
    let step = s.steps.get(s.current);
    let elapsed = s.started.elapsed().as_secs_f64();

    // The headline: how far, what now, how long.
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{:.0}%", p * 100.0)).size(30.0).strong().color(theme::TEXT));
        ui.add_space(6.0);
        ui.vertical(|ui| {
            ui.add_space(3.0);
            ui.label(
                RichText::new(step.map(|x| x.label.as_str()).unwrap_or(""))
                    .size(13.0)
                    .color(theme::TEXT),
            );
            ui.label(faint(format!(
                "Step {} of {} · {} · {} elapsed",
                (s.current + 1).min(s.steps.len()),
                s.steps.len(),
                s.quality.label(),
                clock(elapsed)
            )));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (big, small) = match s.remaining() {
                Some(r) => (clock(r), "left"),
                None => ("…".to_owned(), "estimating"),
            };
            ui.vertical(|ui| {
                ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                    ui.add_space(3.0);
                    ui.label(RichText::new(big).size(16.0).strong().color(theme::ACCENT));
                    ui.label(faint(small));
                });
            });
        });
    });
    ui.add_space(6.0);
    ui.add(
        egui::ProgressBar::new(p)
            .desired_height(6.0)
            .corner_radius(3.0)
            .fill(theme::ACCENT),
    );
    ui.add_space(10.0);

    track_map(ui, s);
    ui.add_space(10.0);

    // The stems: lit as each is known.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (i, stem) in s.stems.iter().enumerate() {
            let after = s.ready_after.get(i).copied().unwrap_or(usize::MAX);
            let ready = s.current > after || s.steps.get(after).is_some_and(|x| x.done >= 1.0);
            let working = !ready && s.current == after;
            stem_chip(ui, *stem, ready, working);
        }
    });
    ui.add_space(10.0);

    // The steps, compact.
    for (i, st) in s.steps.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (r, _) = ui.allocate_exact_size(vec2(12.0, 13.0), egui::Sense::hover());
            let c = r.center();
            let paint = ui.painter();
            if st.done >= 1.0 || i < s.current {
                paint.line(
                    vec![c + vec2(-4.0, 0.0), c + vec2(-1.3, 3.2), c + vec2(4.0, -3.2)],
                    egui::Stroke::new(1.6, theme::METER_GREEN),
                );
            } else if i == s.current {
                paint.circle_filled(c, 3.5, theme::ACCENT);
            } else {
                paint.circle_stroke(c, 3.0, egui::Stroke::new(1.0, theme::TEXT_FAINT));
            }
            let text = RichText::new(&st.label).size(11.5);
            ui.label(if i == s.current {
                text.color(theme::TEXT)
            } else if i < s.current {
                text.color(theme::TEXT_DIM)
            } else {
                text.color(theme::TEXT_FAINT)
            });
            if i == s.current && st.done > 0.0 && st.done < 1.0 {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(faint(format!("{:.0}%", st.done * 100.0)));
                });
            }
        });
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button("Cancel the separation").clicked() {
            job.cancel();
        }
        ui.label(faint("Close the window: it goes on, its progress shows on the track"));
    });
}

/// The track's waveform, cut into the parts the cores separate side by
/// side, each lit as far as its core has gone.
fn track_map(ui: &mut Ui, s: &Status) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, 58.0), egui::Sense::hover());
    let paint = ui.painter_at(rect);
    paint.rect_filled(rect, 4.0, theme::INSET);

    // While a model runs: its cores' parts. Before the first: nothing lit;
    // after the last: all of it.
    let separating = !s.chunks.is_empty();
    let first_sep = s.ready_after.iter().min().copied().unwrap_or(0);
    let all_done = !separating && s.current > first_sep && s.steps.get(s.current).is_some_and(|x| !x.label.starts_with("Loading"));
    let parts: Vec<f32> = if separating {
        s.chunks.clone()
    } else {
        vec![if all_done { 1.0 } else { 0.0 }]
    };
    let n = parts.len().max(1);

    let inner = rect.shrink2(vec2(6.0, 6.0));
    let mid = inner.center().y;
    let half = inner.height() * 0.5;
    let bars = s.peaks.len().max(1);
    let bw = inner.width() / bars as f32;
    for (k, pk) in s.peaks.iter().enumerate() {
        let x = inner.left() + (k as f32 + 0.5) * bw;
        let f = (k as f32 + 0.5) / bars as f32;
        let part = ((f * n as f32) as usize).min(n - 1);
        let within = f * n as f32 - part as f32;
        let lit = within <= parts[part];
        let h = (pk.max(0.02) * half).max(1.0);
        let color = if lit {
            theme::ACCENT
        } else {
            theme::alpha(theme::TEXT_FAINT, 0.55)
        };
        paint.line_segment(
            [egui::pos2(x, mid - h), egui::pos2(x, mid + h)],
            egui::Stroke::new((bw * 0.7).max(1.0), color),
        );
    }
    if separating {
        for (i, f) in parts.iter().enumerate() {
            let x0 = inner.left() + inner.width() * i as f32 / n as f32;
            let x1 = inner.left() + inner.width() * (i + 1) as f32 / n as f32;
            if i > 0 {
                paint.line_segment(
                    [egui::pos2(x0, rect.top() + 2.0), egui::pos2(x0, rect.bottom() - 2.0)],
                    egui::Stroke::new(1.0, theme::alpha(theme::TEXT, 0.18)),
                );
            }
            // the head: where the core is now
            if *f > 0.0 && *f < 1.0 {
                let x = x0 + (x1 - x0) * f;
                paint.line_segment(
                    [egui::pos2(x, rect.top() + 3.0), egui::pos2(x, rect.bottom() - 3.0)],
                    egui::Stroke::new(1.5, Color32::WHITE),
                );
            }
            paint.text(
                egui::pos2(x0 + 4.0, rect.top() + 2.0),
                Align2::LEFT_TOP,
                format!("{}", i + 1),
                theme::font(9.0),
                theme::alpha(theme::TEXT, 0.45),
            );
        }
    }
    paint.rect_stroke(rect, 4.0, egui::Stroke::new(1.0, theme::PANEL_BORDER), egui::StrokeKind::Inside);

    ui.horizontal(|ui| {
        ui.label(faint("0:00"));
        let note = if separating {
            format!("{n} cores, each on its own part of the song")
        } else if all_done {
            "separated".to_owned()
        } else {
            "waiting for the model".to_owned()
        };
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(faint(clock(s.seconds)));
            ui.with_layout(egui::Layout::centered_and_justified(egui::Direction::LeftToRight), |ui| {
                ui.label(faint(note));
            });
        });
    });
}

/// A stem's chip: its colour, its name; dim until it is known.
fn stem_chip(ui: &mut Ui, stem: Stem, ready: bool, working: bool) {
    let color = super::stems::color(stem.color());
    let text = stem.label();
    let galley = ui.painter().layout_no_wrap(text.to_owned(), theme::font(11.5), theme::TEXT);
    let size = vec2(galley.size().x + 34.0, 22.0);
    let (r, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let paint = ui.painter();
    let (fill, stroke, fg) = if ready {
        (theme::alpha(color, 0.22), color, theme::TEXT)
    } else if working {
        let t = ui.input(|i| i.time) as f32;
        let a = 0.45 + 0.35 * (t * 3.0).sin().abs();
        (theme::alpha(color, 0.08), theme::alpha(color, a), theme::TEXT_DIM)
    } else {
        (Color32::TRANSPARENT, theme::alpha(theme::TEXT_FAINT, 0.5), theme::TEXT_FAINT)
    };
    paint.rect(r, 11.0, fill, egui::Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
    let dot = egui::pos2(r.left() + 12.0, r.center().y);
    if ready {
        paint.line(
            vec![dot + vec2(-3.5, 0.0), dot + vec2(-1.0, 2.8), dot + vec2(3.5, -2.8)],
            egui::Stroke::new(1.6, color),
        );
    } else {
        paint.circle_filled(dot, 3.0, if working { color } else { theme::alpha(color, 0.35) });
    }
    paint.galley_with_override_text_color(
        egui::pos2(r.left() + 22.0, r.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
}

/// What it made; true when the window should close.
fn done(ui: &mut Ui, s: &Status) -> bool {
    let Some(o) = &s.outcome else { return false };
    match o {
        Outcome::Done { files, folder, seconds, added } => {
            ui.label(
                RichText::new(format!("{} stems in {}", files.len(), clock(*seconds)))
                    .color(theme::METER_GREEN),
            );
            ui.add_space(4.0);
            for (stem, path, gain) in files {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(8.0, 14.0), egui::Sense::hover());
                    ui.painter().rect_filled(r, 2.0, super::stems::color(stem.color()));
                    ui.label(
                        path.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    );
                    if let Some(g) = gain {
                        ui.label(faint(format!("{g:+.1} dB")));
                    }
                });
            }
            if *added < files.len() {
                ui.label(
                    RichText::new(format!(
                        "Only {added} of them fit as tracks; the rest are in the folder"
                    ))
                    .color(Color32::from_rgb(236, 140, 70)),
                );
            }
            ui.label(faint(folder.display().to_string()));
            ui.add_space(8.0);
            let mut close = false;
            ui.horizontal(|ui| {
                if ui.button("Show the files").clicked() {
                    let _ = super::app::reveal(folder);
                }
                close = ui.button("Close").clicked();
            });
            close
        }
        Outcome::Cancelled => {
            ui.label("The separation was cancelled.");
            ui.button("Close").clicked()
        }
        Outcome::Failed(e) => {
            ui.label(RichText::new(format!("The separation failed: {e}")).color(Color32::from_rgb(236, 84, 70)));
            ui.button("Close").clicked()
        }
    }
}

// ---------------------------------------------------------------------------
// Normalising a track from its menu
// ---------------------------------------------------------------------------

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Lines for the panels' footers, by node (its parameters' address).
static MESSAGES: Mutex<Vec<(usize, String, bool)>> = Mutex::new(Vec::new());
/// Normalisations under way.
static NORMALIZING: AtomicUsize = AtomicUsize::new(0);

/// Whether a track is being normalised (the panels keep redrawing).
pub fn normalizing() -> bool {
    NORMALIZING.load(Ordering::Relaxed) > 0
}

/// Normalises track `t` to `target` in the background; the footer says how
/// it went.
pub fn normalize(p: &Arc<ModuleParams>, t: usize, target: Target, name: String) {
    let key = Arc::as_ptr(p) as usize;
    NORMALIZING.fetch_add(1, Ordering::Relaxed);
    split::normalize_track(p, t, target, move |r| {
        let line = match r {
            Ok(g) => (format!("{name}: normalized to {} ({g:+.1} dB)", target.label()), false),
            Err(e) => (format!("{name}: could not normalize: {e}"), true),
        };
        MESSAGES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((key, line.0, line.1));
        NORMALIZING.fetch_sub(1, Ordering::Relaxed);
    });
}

/// The lines waiting for node `p`'s footer.
pub fn take_messages(p: &Arc<ModuleParams>) -> Vec<(String, bool)> {
    let key = Arc::as_ptr(p) as usize;
    let mut all = MESSAGES.lock().unwrap_or_else(|e| e.into_inner());
    let (mine, rest): (Vec<_>, Vec<_>) = all.drain(..).partition(|m| m.0 == key);
    *all = rest;
    mine.into_iter().map(|m| (m.1, m.2)).collect()
}

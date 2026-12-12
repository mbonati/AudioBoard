//! What the board takes of the machine, for the status bar: the cores the
//! audio engine works on, and a popover with every figure (the engine's
//! load, its cores and nodes, the process's CPU and memory, the UI's
//! frames) and their last half minute.

use std::collections::VecDeque;
use std::sync::atomic::Ordering;

use egui::{Color32, Pos2, RichText, Sense, Stroke, Ui, pos2, vec2};

use super::theme;
use crate::audio::params::EngineShared;

/// The figures are read this often (and the history moves on).
const PERIOD: f64 = 0.25;
/// History kept: 30 s.
const HISTORY: usize = 120;

/// One moment of the history.
#[derive(Clone, Copy)]
struct Point {
    /// The engine's load (time rendering / time available).
    dsp: f32,
    /// The process's CPU, in cores (1: one core busy).
    cpu: f32,
    /// Cores the engine ran on.
    cores: u32,
}

/// What the audio side of the popover shows besides `EngineShared`.
pub struct AudioFigures {
    /// The worst callback of the last seconds (share of its time).
    pub peak: f32,
    /// The limiter's deepest reduction lately (dB).
    pub limiting: f32,
    pub sample_rate: u32,
    /// An audio input is open (its dropouts are shown).
    pub input: bool,
}

#[derive(Default)]
pub struct Resources {
    /// When the figures are read next.
    next: f64,
    /// The process's CPU time and the callbacks counted when last read.
    last_cpu: Option<(f64, f64)>,
    last_callbacks: Option<(f64, u32)>,
    /// Most cores in one pass since the last reading, and as last read.
    cores_seen: u32,
    cores: u32,
    /// The process's CPU in cores, and its memory footprint (bytes).
    cpu: Option<f32>,
    memory: Option<u64>,
    callbacks_per_second: f32,
    /// CPU time of the UI's frames (s), smoothed.
    frame: Option<f32>,
    history: VecDeque<Point>,
    /// Shown in a window of its own, always on top, instead of the popover.
    pub detached: bool,
}

/// Where the figures are shown.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Popover,
    Window,
}

impl Place {
    /// The other place, where the header's button moves the figures.
    pub fn other(self) -> Self {
        match self {
            Place::Popover => Place::Window,
            Place::Window => Place::Popover,
        }
    }
}

impl Resources {
    /// The CPU time the UI's last frame took (eframe's figure).
    pub fn frame(&mut self, cpu: Option<f32>) {
        if let Some(t) = cpu {
            let prev = self.frame.unwrap_or(t);
            self.frame = Some(prev + (t - prev) * 0.1);
        }
    }

    /// Reads the engine's figures (every frame, for the cores' peak) and
    /// the process's (every [`PERIOD`]).
    pub fn update(&mut self, now: f64, shared: &EngineShared) {
        let cpu = &shared.cpu;
        self.cores_seen = self.cores_seen.max(cpu.cores.swap(0, Ordering::Relaxed));
        if now < self.next {
            return;
        }
        self.next = now + PERIOD;
        self.cores = std::mem::take(&mut self.cores_seen);

        let callbacks = cpu.callbacks.load(Ordering::Relaxed);
        if let Some((then, before)) = self.last_callbacks
            && now > then
        {
            self.callbacks_per_second = callbacks.wrapping_sub(before) as f32 / (now - then) as f32;
        }
        self.last_callbacks = Some((now, callbacks));

        self.cpu = None;
        if let Some(seconds) = process::cpu_seconds() {
            if let Some((then, before)) = self.last_cpu
                && now > then
            {
                self.cpu = Some(((seconds - before) / (now - then)).max(0.0) as f32);
            }
            self.last_cpu = Some((now, seconds));
        }
        self.memory = process::memory_bytes();

        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(Point {
            dsp: shared.load.get(),
            cpu: self.cpu.unwrap_or(0.0),
            cores: self.cores,
        });
    }

    /// Cores the engine ran on lately (at least one while audio runs).
    pub fn cores(&self) -> u32 {
        self.cores
    }

    /// The popover: every figure, then the last half minute.
    /// The figures under a header whose button moves them to the other
    /// place; returns that place when it is pressed.
    pub fn panel(&self, ui: &mut Ui, shared: &EngineShared, audio: &AudioFigures, place: Place) -> Option<Place> {
        let moved = ui
            .horizontal(|ui| {
                ui.label(RichText::new("Resources").size(12.0).strong().color(theme::TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let tip = match place {
                        Place::Popover => "Open in a window of its own, always on top",
                        Place::Window => "Back into the status bar's popover",
                    };
                    dock_button(ui, place).on_hover_text(tip).clicked()
                })
                .inner
            })
            .inner;
        ui.add_space(2.0);
        self.show(ui, shared, audio);
        moved.then_some(place.other())
    }

    pub fn show(&self, ui: &mut Ui, shared: &EngineShared, audio: &AudioFigures) {
        ui.set_min_width(300.0);
        ui.spacing_mut().interact_size.y = 15.0;
        let cpu = &shared.cpu;
        let threads = cpu.threads.load(Ordering::Relaxed).max(1);
        let frames = shared.frames.load(Ordering::Relaxed);
        let sr = audio.sample_rate.max(1) as f32;
        let percent = |v: f32| format!("{:.1}%", v * 100.0);

        heading(ui, "Audio engine");
        grid(ui, "resources_audio", |row| {
            row(
                "DSP load",
                percent(shared.load.get()),
                "Time spent rendering each buffer, over the time the buffer lasts\n(the audio thread's wait for its workers included)",
            );
            row(
                "Peak",
                percent(audio.peak),
                "The heaviest callback of the last seconds: near 100% the audio drops out",
            );
            row(
                "Work in nodes",
                percent(cpu.work.get()),
                "Time spent in nodes, all cores added up: past 100% only when\nseveral cores share it",
            );
            let mode = if threads == 1 {
                "one core (no others to use)".to_owned()
            } else if cpu.spreading.load(Ordering::Relaxed) {
                "spread over cores".to_owned()
            } else {
                "one core: the patch is light".to_owned()
            };
            row(
                "Cores",
                format!("{} of {threads} · {mode}", self.cores.max(1)),
                "Most cores that ran nodes in one pass lately, of the performance\ncores the engine may use. A heavy patch's independent branches\nrun side by side; a light one stays on the audio thread.",
            );
            row(
                "Nodes",
                format!(
                    "{} running · {} resting",
                    cpu.running.load(Ordering::Relaxed),
                    cpu.resting.load(Ordering::Relaxed)
                ),
                "Nodes nobody hears rest after two seconds, and cost nothing",
            );
            row(
                "Buffer",
                format!(
                    "{frames} smp · {:.1} ms · {:.1} kHz",
                    frames as f32 / sr * 1000.0,
                    sr / 1000.0
                ),
                "The device's buffer and sample rate",
            );
            row(
                "Callbacks",
                format!("{:.0} / s", self.callbacks_per_second),
                "Buffers the device asks for each second",
            );
            row(
                "Dropouts",
                shared.overloads.load(Ordering::Relaxed).to_string(),
                "Callbacks that took longer than their buffer lasts, since the start",
            );
            row(
                "Limiter",
                if audio.limiting > 0.1 {
                    format!("−{:.1} dB", audio.limiting)
                } else {
                    "idle".to_owned()
                },
                "The output limiter's deepest reduction lately",
            );
            if audio.input {
                let input = &shared.input;
                row(
                    "Input",
                    format!(
                        "{} dropouts · {} skips",
                        input.dropouts.load(Ordering::Relaxed),
                        input.skips.load(Ordering::Relaxed)
                    ),
                    "The audio input ran dry, or ran ahead and was skipped",
                );
            }
        });

        ui.add_space(8.0);
        heading(ui, "Process");
        grid(ui, "resources_process", |row| {
            row(
                "CPU",
                self.cpu
                    .map_or("—".to_owned(), |c| format!("{:.0}% of a core", c * 100.0)),
                "The whole app: interface, audio thread, workers, plugins",
            );
            row(
                "Memory",
                self.memory.map_or("—".to_owned(), |b| {
                    format!("{:.0} MB", b as f64 / (1024.0 * 1024.0))
                }),
                "The memory the app takes (its footprint, as Activity Monitor shows)",
            );
            row(
                "Interface",
                self.frame.map_or("—".to_owned(), |t| {
                    format!("{:.1} ms a frame", t * 1000.0)
                }),
                "CPU time the interface takes to draw a frame",
            );
        });

        ui.add_space(8.0);
        heading(ui, "Last 30 seconds");
        self.chart(ui, threads);
    }

    /// DSP load and the process's CPU as lines, the engine's cores as
    /// ticks along the bottom.
    fn chart(&self, ui: &mut Ui, threads: u32) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 78.0), Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_stroke(
            rect,
            2.0,
            Stroke::new(1.0, theme::PANEL_BORDER),
            egui::StrokeKind::Inside,
        );
        let plot = rect.shrink2(vec2(4.0, 6.0)).with_min_y(rect.top() + 14.0);
        let lanes = plot.with_max_y(plot.bottom() - 12.0);
        // Up to 100%, or the highest CPU seen (several cores: past it).
        let top = self
            .history
            .iter()
            .map(|p| p.cpu.max(p.dsp))
            .fold(1.0f32, f32::max)
            .ceil();
        let y = |v: f32| lanes.bottom() - (v / top).clamp(0.0, 1.0) * lanes.height();
        // One core's worth, and the top when several are drawn.
        for v in [1.0, top] {
            let gy = y(v);
            painter.add(egui::Shape::dashed_line(
                &[pos2(lanes.left(), gy), pos2(lanes.right(), gy)],
                Stroke::new(1.0, theme::CONTROL),
                3.0,
                3.0,
            ));
            painter.text(
                pos2(lanes.left() + 2.0, gy - 1.0),
                egui::Align2::LEFT_BOTTOM,
                format!("{:.0}%", v * 100.0),
                egui::FontId::monospace(8.5),
                theme::TEXT_FAINT,
            );
        }
        let step = plot.width() / (HISTORY - 1) as f32;
        let x0 = plot.right() - step * (self.history.len().max(1) - 1) as f32;
        let line = |value: fn(&Point) -> f32, color: Color32| {
            let points: Vec<Pos2> = self
                .history
                .iter()
                .enumerate()
                .map(|(i, p)| pos2(x0 + step * i as f32, y(value(p))))
                .collect();
            if points.len() > 1 {
                painter.add(egui::Shape::line(points, Stroke::new(1.5, color)));
            }
        };
        line(|p| p.cpu, theme::METER_YELLOW);
        line(|p| p.dsp, theme::ACCENT);
        // Cores: a tick per reading, as tall as the cores used.
        let lane = plot.with_min_y(plot.bottom() - 9.0);
        for (i, p) in self.history.iter().enumerate() {
            let h = lane.height() * p.cores.min(threads) as f32 / threads as f32;
            let x = x0 + step * i as f32;
            let color = if p.cores > 1 {
                theme::METER_GREEN
            } else {
                theme::TEXT_FAINT
            };
            painter.line_segment(
                [pos2(x, lane.bottom()), pos2(x, lane.bottom() - h.max(1.0))],
                Stroke::new(1.0, color),
            );
        }
        ui.horizontal(|ui| {
            for (color, name) in [
                (theme::ACCENT, "DSP load"),
                (theme::METER_YELLOW, "process CPU"),
                (theme::METER_GREEN, "cores"),
            ] {
                let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                ui.painter()
                    .line_segment([r.left_center(), r.right_center()], Stroke::new(2.0, color));
                ui.label(RichText::new(name).size(10.0).color(theme::TEXT_DIM));
            }
        });
    }
}

/// A small square with an arrow: out of it to detach (popover), into it
/// to attach again (window).
fn dock_button(ui: &mut Ui, place: Place) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(20.0, 18.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, 4.0, theme::CONTROL);
    }
    let col = if resp.hovered() { theme::TEXT } else { theme::TEXT_DIM };
    let stroke = egui::Stroke::new(1.3, col);
    let c = rect.center();
    let frame = egui::Rect::from_center_size(c + vec2(-1.5, 1.5), vec2(9.0, 9.0));
    p.rect_stroke(frame, 1.5, stroke, egui::StrokeKind::Middle);
    let (from, to) = match place {
        Place::Popover => (c + vec2(-1.0, 1.0), c + vec2(5.0, -5.0)),
        Place::Window => (c + vec2(5.0, -5.0), c + vec2(-1.0, 1.0)),
    };
    p.line_segment([from, to], stroke);
    // The head: two strokes back along the axes.
    let back = from - to;
    p.line_segment([to, to + vec2(back.x.signum() * 3.5, 0.0)], stroke);
    p.line_segment([to, to + vec2(0.0, back.y.signum() * 3.5)], stroke);
    resp
}

fn heading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(10.0).color(theme::TEXT_FAINT));
}

/// Two columns of name and value, each row with its explanation on hover.
fn grid(ui: &mut Ui, id: &str, rows: impl FnOnce(&mut dyn FnMut(&str, String, &str))) {
    egui::Grid::new(id)
        .num_columns(2)
        .min_col_width(96.0)
        .min_row_height(15.0)
        .spacing(vec2(10.0, 2.0))
        .show(ui, |ui| {
            rows(&mut |name, value, tip| {
                ui.label(RichText::new(name).size(11.0).color(theme::TEXT_DIM))
                    .on_hover_text(tip);
                ui.label(
                    RichText::new(value)
                        .size(11.0)
                        .monospace()
                        .color(theme::TEXT),
                )
                .on_hover_text(tip);
                ui.end_row();
            });
        });
}

/// The process's own figures, from the system.
mod process {
    /// CPU time the process has used (all threads), in seconds.
    #[cfg(unix)]
    pub fn cpu_seconds() -> Option<f64> {
        #[repr(C)]
        struct Timeval {
            sec: i64,
            #[cfg(target_os = "macos")]
            usec: i32,
            #[cfg(not(target_os = "macos"))]
            usec: i64,
        }
        #[repr(C)]
        struct Rusage {
            user: Timeval,
            system: Timeval,
            rest: [i64; 14],
        }
        unsafe extern "C" {
            fn getrusage(who: i32, usage: *mut Rusage) -> i32;
        }
        // SAFETY: an all-zero `Rusage` is valid, and the call fills it.
        let mut u: Rusage = unsafe { std::mem::zeroed() };
        // SAFETY: RUSAGE_SELF (0), with a buffer of the system's layout.
        if unsafe { getrusage(0, &mut u) } != 0 {
            return None;
        }
        let secs = |t: &Timeval| t.sec as f64 + t.usec as f64 * 1e-6;
        Some(secs(&u.user) + secs(&u.system))
    }

    #[cfg(not(unix))]
    pub fn cpu_seconds() -> Option<f64> {
        None
    }

    /// The memory the process takes: its footprint, as Activity Monitor
    /// shows it.
    #[cfg(target_os = "macos")]
    pub fn memory_bytes() -> Option<u64> {
        #[repr(C)]
        struct RusageInfoV0 {
            uuid: [u8; 16],
            user_time: u64,
            system_time: u64,
            pkg_idle_wakeups: u64,
            interrupt_wakeups: u64,
            pageins: u64,
            wired_size: u64,
            resident_size: u64,
            phys_footprint: u64,
            proc_start_abstime: u64,
            proc_exit_abstime: u64,
        }
        unsafe extern "C" {
            fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut RusageInfoV0) -> i32;
        }
        // SAFETY: an all-zero struct is valid; RUSAGE_INFO_V0 (0) fills
        // exactly this layout.
        let mut info: RusageInfoV0 = unsafe { std::mem::zeroed() };
        let ok = unsafe { proc_pid_rusage(std::process::id() as i32, 0, &mut info) } == 0;
        ok.then_some(info.phys_footprint)
    }

    /// The resident memory.
    #[cfg(target_os = "linux")]
    pub fn memory_bytes() -> Option<u64> {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
        let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub fn memory_bytes() -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_process_figures_come_from_the_system() {
        let before = process::cpu_seconds().expect("CPU time");
        let mut x = 0u64;
        let start = std::time::Instant::now();
        while start.elapsed().as_millis() < 30 {
            x = x.wrapping_add(std::hint::black_box(1));
        }
        assert!(x > 0);
        let after = process::cpu_seconds().unwrap();
        assert!(after > before, "CPU time grows while busy");
        let memory = process::memory_bytes().expect("memory");
        assert!(memory > 1 << 20, "at least a megabyte: {memory}");
    }

    #[test]
    fn the_cores_shown_are_the_most_used_lately() {
        let shared = EngineShared::new();
        let mut r = Resources::default();
        shared.cpu.cores.store(3, Ordering::Relaxed);
        r.update(0.0, &shared);
        assert_eq!(r.cores(), 3);
        shared.cpu.cores.store(5, Ordering::Relaxed);
        r.update(0.1, &shared);
        shared.cpu.cores.store(2, Ordering::Relaxed);
        r.update(0.2, &shared);
        assert_eq!(r.cores(), 3, "held until the next reading");
        r.update(0.3, &shared);
        assert_eq!(r.cores(), 5, "the most of the period");
        assert_eq!(r.history.len(), 2);
    }
}

//! Start-up: a splash with AudioBoard's name and version stays up while
//! the app starts (audio engine, plugins, library), and closes only once
//! the main window has appeared.
//!
//! The splash is a viewport of the main window, so the main window has to
//! keep running under it: on macOS it starts with no alpha (painted, not
//! seen); elsewhere it is hidden after its first frame.

use egui::{CentralPanel, Frame, Pos2, Ui, ViewportBuilder, ViewportCommand, ViewportId, vec2};

use super::app::AudioBoardApp;
use super::{brand, theme};

/// The splash's size, in points.
const SIZE: egui::Vec2 = vec2(560.0, 320.0);
/// The shortest time the splash is up, so it is read and not flashed.
const MIN_SPLASH: f64 = 1.2;
/// Frames the main window draws before it is shown, and the frames it
/// draws once shown before the splash closes.
const WARM_FRAMES: u32 = 2;
const SHOWN_FRAMES: u32 = 3;

pub struct Launcher {
    app: Option<AudioBoardApp>,
    #[cfg(target_os = "macos")]
    window: Option<super::macos::NativeWindow>,
    /// Frames drawn while the app starts, and since it started.
    waiting: u32,
    started: u32,
    /// When the main window was shown, and the frames since.
    shown: Option<f64>,
    shown_frames: u32,
    /// Where the splash sits: over the middle of the main window, which
    /// is where the eye goes next (and on its screen, with several).
    at: Option<Pos2>,
    splash: bool,
}

impl Launcher {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply(&cc.egui_ctx);
        brand::install(&cc.egui_ctx);
        #[cfg(target_os = "macos")]
        let window = super::macos::NativeWindow::new(cc);
        #[cfg(target_os = "macos")]
        if let Some(w) = &window {
            w.set_shown(false);
        }
        Self {
            app: None,
            #[cfg(target_os = "macos")]
            window,
            waiting: 0,
            started: 0,
            shown: None,
            shown_frames: 0,
            at: None,
            splash: true,
        }
    }

    fn show_main(&self, ctx: &egui::Context) {
        #[cfg(target_os = "macos")]
        if let Some(w) = &self.window {
            w.set_shown(true);
        }
        #[cfg(not(target_os = "macos"))]
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Visible(true));
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Focus);
    }

    fn splash(&mut self, ui: &mut Ui, status: &str) {
        let ctx = ui.ctx().clone();
        if self.at.is_none() {
            self.at = ui
                .input(|i| i.viewport().outer_rect)
                .map(|r| r.center() - SIZE * 0.5);
        }
        let mut builder = ViewportBuilder::default()
            .with_title("AudioBoard")
            .with_inner_size(SIZE)
            .with_resizable(false)
            .with_decorations(false)
            .with_always_on_top()
            .with_taskbar(false);
        if let Some(at) = self.at {
            builder = builder.with_position(at);
        }
        ctx.show_viewport_immediate(ViewportId::from_hash_of("splash"), builder, |ui, _| {
            CentralPanel::default()
                .frame(Frame::NONE.fill(theme::BG))
                .show(ui, |ui| brand::splash(ui, status));
        });
    }
}

impl eframe::App for Launcher {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let now = ui.input(|i| i.time);
        let Some(app) = &mut self.app else {
            self.splash(ui, "starting the audio engine…");
            CentralPanel::default()
                .frame(Frame::NONE.fill(theme::BG))
                .show(ui, |_| {});
            #[cfg(not(target_os = "macos"))]
            if self.waiting == 0 {
                ui.ctx().send_viewport_cmd(ViewportCommand::Visible(false));
            }
            self.waiting += 1;
            // The splash is drawn and on screen before the app starts, which
            // blocks this thread for a moment.
            if self.waiting > WARM_FRAMES {
                self.app = Some(AudioBoardApp::new(
                    #[cfg(target_os = "macos")]
                    self.window.clone(),
                ));
            }
            ui.ctx().request_repaint();
            return;
        };
        app.ui(ui, frame);
        if !self.splash {
            return;
        }
        self.started += 1;
        match self.shown {
            None if self.started > WARM_FRAMES && now >= MIN_SPLASH => {
                self.show_main(ui.ctx());
                self.shown = Some(now);
            }
            Some(_) if ui.input(|i| i.viewport().visible()) != Some(false) => {
                self.shown_frames += 1
            }
            _ => {}
        }
        if self.shown_frames >= SHOWN_FRAMES {
            // The main window is up: the splash goes (a viewport that is no
            // longer shown closes).
            self.splash = false;
        } else {
            self.splash(
                ui,
                if self.shown.is_some() {
                    "ready"
                } else {
                    "loading…"
                },
            );
            ui.ctx().request_repaint();
        }
    }
}

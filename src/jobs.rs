//! The job queue: conversions (right-click > Convert to) and compressions
//! (Compress / K). One runs at a time and the rest wait their turn, each with
//! its own panel in the top-left corner and a ✕ to cancel it. Esc cancels the
//! newest one (before it would close Yuva); K on a video that's already queued
//! or compressing cancels that one.

#[allow(unused_imports)]
use super::*;

/// Size of one job panel.
const PANEL_SIZE: Vec2 = Vec2::new(300.0, 40.0);
/// Gap between stacked panels.
const PANEL_GAP: f32 = 4.0;

impl Yuva {
    /// Put a job at the end of the queue (it starts at once if nothing else runs).
    pub(crate) fn queue_job(&mut self, ctx: &egui::Context, job: ConvertTask) {
        let waiting = !self.jobs.is_empty();
        let name = file_name(&job.source);

        self.jobs.push(job);
        self.start_next_job(ctx);

        if waiting {
            self.set_notice(format!("Queued: {name}"), NOTICE_SHORT);
        }

        ctx.request_repaint();
    }

    /// The first job in the queue starts if it hasn't yet.
    fn start_next_job(&mut self, ctx: &egui::Context) {
        let Some(job) = self.jobs.first_mut() else {
            return;
        };

        let Some(work) = job.work.take() else {
            return;
        };

        let (tx, rx) = mpsc::channel();
        let cancel = job.cancel.clone();
        let thread_ctx = ctx.clone();

        tracing::info!(path = %job.source.display(), job = %job.label, "Job started");

        std::thread::spawn(move || {
            let _ = tx.send(work(&cancel));
            thread_ctx.request_repaint();
        });

        job.rx = Some(rx);
        job.started = Instant::now();
    }

    /// Cancel a job: a waiting one just leaves the queue, the running one is
    /// stopped (ffmpeg is killed and the half-written file removed).
    pub(crate) fn cancel_job(&mut self, ctx: &egui::Context, index: usize) {
        let Some(job) = self.jobs.get(index) else {
            return;
        };

        let name = file_name(&job.source);

        if job.rx.is_some() {
            // Running: it ends with "Cancelled" and leaves the queue in poll_jobs.
            job.cancel.cancel();
        } else {
            self.jobs.remove(index);
            self.set_notice(format!("Cancelled: {name}"), NOTICE_SHORT);
        }

        ctx.request_repaint();
    }

    /// Esc with jobs in the queue: cancel the newest. True if there was one.
    pub(crate) fn cancel_last_job(&mut self, ctx: &egui::Context) -> bool {
        // A running job already told to stop doesn't count (Esc again goes on to the one before it).
        let last = self
            .jobs
            .iter()
            .rposition(|job| !(job.rx.is_some() && job.cancel.is_cancelled()));

        match last {
            Some(index) => {
                self.cancel_job(ctx, index);
                true
            }
            None => false,
        }
    }

    /// Picks up the running job's result, then starts the next one.
    pub(crate) fn poll_jobs(&mut self, ctx: &egui::Context) {
        let Some(attempt) = self.jobs.first().and_then(|job| job.rx.as_ref()).map(|rx| rx.try_recv()) else {
            return;
        };

        let outcome = match attempt {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("The job stopped unexpectedly".to_owned()),
        };

        let job = self.jobs.remove(0);
        let name = file_name(&job.source);

        match outcome {
            Ok(output) => {
                tracing::info!(output = %output.display(), "Job finished");
                self.refresh_files(ctx, false);
                self.set_notice(format!("{}: {}", job.done_word, file_name(&output)), NOTICE_SHORT);

                if job.copy_result && output.is_file() {
                    self.start_clipboard_copy(ctx, output);
                }
            }
            Err(error) if error == CANCELLED || job.cancel.is_cancelled() => {
                tracing::info!(path = %job.source.display(), "Job cancelled");
                self.set_notice(format!("Cancelled: {name}"), NOTICE_SHORT);
            }
            Err(error) => {
                tracing::error!(error = %error, "Job failed");

                if error.contains("ffmpeg not found") {
                    self.open_settings(SettingsTab::General);
                    self.set_notice("ffmpeg not found: set its path in Settings", NOTICE_ERROR);
                } else if job.compress {
                    self.set_notice(format!("Compressing failed: {name}"), NOTICE_ERROR);
                } else {
                    self.set_notice(format!("Conversion failed: {name}"), NOTICE_ERROR);
                }
            }
        }

        self.start_next_job(ctx);
        ctx.request_repaint();
    }

    /// The queue's panels, stacked down from `top_left`: name, progress (or
    /// "Waiting"), and a ✕. Returns where the stack ends.
    pub(crate) fn show_job_panels(&mut self, ui: &egui::Ui, ctx: &egui::Context, top_left: Pos2, modal: bool) -> f32 {
        let painter = ui.painter().clone();
        let white = egui::Color32::WHITE;
        let dim = egui::Color32::from_white_alpha(140);
        let accent = egui::Color32::from_rgb(110, 160, 230);
        let mut y = top_left.y;
        let mut cancel = None;

        for (index, job) in self.jobs.iter().enumerate() {
            let running = job.rx.is_some();

            // Quick conversions (stills, a single frame) don't get a panel while they run.
            if running && job.progress.is_none() {
                continue;
            }

            let panel = Rect::from_min_size(Pos2::new(top_left.x, y), PANEL_SIZE);
            y = panel.bottom() + PANEL_GAP;

            painter.rect_filled(
                panel,
                egui::CornerRadius { nw: 0, sw: 0, ne: 8, se: 8 },
                egui::Color32::from_black_alpha(150),
            );

            // ✕ at the right end.
            let close = Rect::from_center_size(Pos2::new(panel.right() - 18.0, panel.center().y), Vec2::splat(24.0));
            let hovered = if modal {
                false
            } else {
                let response = ui
                    .interact(close, egui::Id::new(("yuva-job-cancel", index)), egui::Sense::click())
                    .on_hover_text(if index + 1 == self.jobs.len() { "Cancel (Esc)" } else { "Cancel" });

                if response.clicked() {
                    cancel = Some(index);
                }

                response.hovered()
            };

            if hovered {
                painter.rect_filled(close, 4.0, egui::Color32::from_white_alpha(30));
            }

            let arm = 5.0;
            let stroke = egui::Stroke::new(1.6, if hovered { white } else { dim });
            let c = close.center();
            painter.line_segment([c + Vec2::new(-arm, -arm), c + Vec2::new(arm, arm)], stroke);
            painter.line_segment([c + Vec2::new(-arm, arm), c + Vec2::new(arm, -arm)], stroke);

            // Top line: what and which file (cut short to fit).
            let text_left = panel.left() + 12.0;
            let text_right = close.left() - 8.0;
            let title = format!("{}  {}", job.label, file_name(&job.source));
            painter.with_clip_rect(Rect::from_min_max(Pos2::new(text_left, panel.top()), Pos2::new(text_right, panel.bottom())))
                .text(Pos2::new(text_left, panel.top() + 12.0), Align2::LEFT_CENTER, title, FontId::proportional(13.0), white);

            // Bottom line: the bar and how far along, or that it's waiting.
            let line_y = panel.top() + 28.0;
            let stopping = running && job.cancel.is_cancelled();

            if !running || stopping {
                let text = if stopping { "Cancelling..." } else { "Waiting" };
                painter.text(Pos2::new(text_left, line_y), Align2::LEFT_CENTER, text, FontId::proportional(12.0), dim);
                continue;
            }

            let value = job.progress.as_ref().map(|p| p.load(Ordering::Relaxed)).unwrap_or(PROGRESS_UNKNOWN);
            let known = value != PROGRESS_UNKNOWN;

            ctx.request_repaint_after(Duration::from_millis(if known { 150 } else { 33 }));

            let track = Rect::from_min_max(Pos2::new(text_left, line_y - 3.0), Pos2::new(text_right - 44.0, line_y + 3.0));
            painter.rect_filled(track, 3.0, egui::Color32::from_white_alpha(40));

            if known {
                let fraction = value.min(1000) as f32 / 1000.0;
                painter.rect_filled(Rect::from_min_size(track.min, Vec2::new(track.width() * fraction, track.height())), 3.0, accent);
            } else {
                // No percentage known: a block sliding back and forth.
                let phase = (job.started.elapsed().as_secs_f32() * 0.8) % 2.0;
                let phase = if phase > 1.0 { 2.0 - phase } else { phase };
                let segment = track.width() * 0.3;
                let x = track.left() + (track.width() - segment) * phase;
                painter.rect_filled(Rect::from_min_size(Pos2::new(x, track.top()), Vec2::new(segment, track.height())), 3.0, accent);
            }

            let amount = if known {
                format!("{}%", value.min(1000) / 10)
            } else {
                format!("{}s", job.started.elapsed().as_secs())
            };
            painter.text(Pos2::new(text_right, line_y), Align2::RIGHT_CENTER, amount, FontId::proportional(12.0), white);
        }

        if let Some(index) = cancel {
            self.cancel_job(ctx, index);
        }

        y
    }
}

//! Video playback inside the viewer: loading, resuming and the controls.

#[allow(unused_imports)]
use super::*;

/// How long the pointer has to stay still over a playing video before it hides.
const CURSOR_HIDE_AFTER: Duration = Duration::from_millis(1500);

/// Where the pointer was last frame and since when it hasn't moved.
pub(crate) struct CursorIdle {
    last_pos: Option<Pos2>,
    still_since: Instant,
}

impl Default for CursorIdle {
    fn default() -> Self {
        Self { last_pos: None, still_since: Instant::now() }
    }
}

impl Yuva {
    pub(crate) fn ensure_video(&mut self, ctx: &egui::Context) -> bool {
        if self.video.is_some() {
            return true;
        }

        if self.video_init_failed {
            return false;
        }

        let (Some(gl), Some(proc_address)) = (self.gl.clone(), self.gl_proc.clone()) else {
            self.video_init_failed = true;
            tracing::error!("Video needs the OpenGL renderer");
            return false;
        };

        match VideoPlayer::new(gl, proc_address, ctx.clone()) {
            Ok(player) => {
                self.video = Some(player);
                true
            }
            Err(error) => {
                tracing::error!(error = %error, "Video playback is unavailable");
                self.video_init_failed = true;
                false
            }
        }
    }

    pub(crate) fn stop_video(&mut self) {
        if self.video_active {
            if let Some(video) = &mut self.video {
                video.stop();
            }

            self.video_active = false;
            self.video_scrubbing = false;
        }
    }

    pub(crate) fn start_video_wanted(&mut self, ctx: &egui::Context, path: &Path) {
        if !self.ensure_video(ctx) {
            self.wanted = None;
            self.load_error = Some("Video playback is unavailable".to_owned());
            self.set_notice("Video playback is unavailable", NOTICE_ERROR);
            ctx.request_repaint();
            return;
        }

        self.video_loaded_at = None;

        let volume = self.settings.video_volume;
        let muted = self.settings.video_muted;
        let looping = self.settings.video_loop;

        let hwdec = self.settings.video_hwdec;
        let extra = self.settings.video_extra_options.clone();

        let result = match self.video.as_mut() {
            Some(video) => {
                video.set_hardware_decoding(hwdec);
                video.apply_options(&extra);
                video.load(path, None, false, volume, muted, looping)
            }
            None => return,
        };

        if let Err(error) = result {
            tracing::error!(path = %path.display(), error = %error, "Could not load video");
            self.wanted_failed(ctx);
        }

        ctx.request_repaint();
    }

    /// mpv reported the file as open: do the same bookkeeping as for a picture.
    pub(crate) fn commit_video_wanted(&mut self, ctx: &egui::Context) {
        let Some(wanted) = self.wanted.take() else {
            return;
        };

        match wanted.index {
            Some(index) => self.current_file = index,
            None => {
                let mut files = self.take_open_scan(&wanted.path);

                if !files.contains(&wanted.path) {
                    files.push(wanted.path.clone());
                    sort_files(&mut files);
                }

                self.current_file = files
                    .iter()
                    .position(|file| file == &wanted.path)
                    .unwrap_or(0);
                self.files = files;
            }
        }

        self.title_path = Some(wanted.path.clone());

        if video::is_audio_path(&wanted.path) {
            let picture = crate::music::read_cover(&wanted.path, 1024).unwrap_or_else(audio_placeholder);
            let texture = ctx.load_texture("audio-art", picture, egui::TextureOptions::LINEAR);
            self.audio_art = Some((wanted.path.clone(), texture));
        } else {
            self.audio_art = None;
        }

        self.video_active = true;
        self.current = None;
        self.current_frame = 0;
        self.zoom_scale = None;
        self.fill = false;
        self.pan_offset = Vec2::ZERO;
        self.load_error = None;
        self.notice = wanted
            .notice
            .map(|text| (text.to_owned(), Instant::now() + NOTICE_SHORT));

        tracing::info!(
            path = %wanted.path.display(),
            index = self.current_file + 1,
            total = self.files.len(),
            "Showing video"
        );

        self.prefetch_neighbours(wanted.direction);
        ctx.request_repaint();
    }

    pub(crate) fn update_video(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let Some(video) = self.video.as_mut() else {
            return;
        };

        let events = video.tick(frame);

        let video_wanted = self
            .wanted
            .as_ref()
            .is_some_and(|wanted| video::is_video_path(&wanted.path));

        if let Some(error) = events.failed {
            tracing::error!(error = %error, "Video failed");

            if video_wanted {
                self.wanted_failed(ctx);
            } else {
                self.set_notice("Could not play video", NOTICE_ERROR);
                ctx.request_repaint();
            }
        } else if video_wanted {
            // Keep showing what was on screen until the new video's first
            // picture is ready, so nothing from the previous video flashes by.
            if events.loaded {
                self.video_loaded_at.get_or_insert_with(Instant::now);
            }

            let overdue = self
                .video_loaded_at
                .is_some_and(|since| since.elapsed() > Duration::from_millis(1500));

            if events.first_frame || overdue {
                self.video_loaded_at = None;
                self.commit_video_wanted(ctx);
            } else if self.video_loaded_at.is_some() {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
    }

    /// Let go of the current video's file, remembering where it was.
    pub(crate) fn release_video(&mut self) -> Option<VideoResume> {
        if !self.video_active {
            return None;
        }

        let path = self.files.get(self.current_file)?.clone();
        let video = self.video.as_mut()?;

        let resume = VideoResume {
            path,
            position: video.position(),
            paused: video.paused(),
        };

        video.stop();
        Some(resume)
    }

    pub(crate) fn resume_video(&mut self, ctx: &egui::Context, resume: VideoResume) {
        if !resume.path.exists() {
            return;
        }

        let volume = self.settings.video_volume;
        let muted = self.settings.video_muted;
        let looping = self.settings.video_loop;

        let hwdec = self.settings.video_hwdec;
        let extra = self.settings.video_extra_options.clone();

        if let Some(video) = self.video.as_mut() {
            video.set_hardware_decoding(hwdec);
            video.apply_options(&extra);

            if let Err(error) = video.load(
                &resume.path,
                resume.position,
                resume.paused,
                volume,
                muted,
                looping,
            ) {
                tracing::error!(error = %error, "Could not resume video");
            }
        }

        ctx.request_repaint();
    }

    pub(crate) fn apply_video_settings(&self) {
        if !self.video_active {
            return;
        }

        if let Some(video) = &self.video {
            video.set_volume(self.settings.video_volume);
            video.set_muted(self.settings.video_muted);
            video.set_looping(self.settings.video_loop);
            video.set_hardware_decoding(self.settings.video_hwdec);
        }
    }

    /// Play / pause, seek bar, time and volume in a strip along the whole bottom
    /// edge, shown while hovering the bottom of the window. While it shows, the
    /// strip takes every click, so a near miss never pans or drags the video.
    /// Over a playing video, the pointer goes away once it has been still for a
    /// moment (like mpv); any movement brings it back. Not while paused, over the
    /// seek bar, with the Editor or crop box up, a menu or dialog open, or a button held.
    pub(crate) fn hide_idle_cursor(&mut self, ctx: &egui::Context, rect: Rect, pointer: Option<Pos2>, modal: bool) {
        let now = Instant::now();
        let moved = pointer != self.cursor_idle.last_pos;
        self.cursor_idle.last_pos = pointer;

        if moved {
            self.cursor_idle.still_since = now;
        }

        let playing = self.video_active && self.video.as_ref().is_some_and(|video| !video.paused());
        let controls_zone = Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - 120.0), rect.right_bottom());
        let busy = modal
            || self.editor.open
            || self.crop_active()
            || self.video_scrubbing
            || egui::Popup::is_any_open(ctx)
            || ctx.input(|i| i.pointer.any_down());

        let Some(p) = pointer else {
            return;
        };

        if !playing || busy || !rect.contains(p) || controls_zone.contains(p) {
            return;
        }

        let still = now.duration_since(self.cursor_idle.still_since);

        if still >= CURSOR_HIDE_AFTER {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        } else {
            ctx.request_repaint_after(CURSOR_HIDE_AFTER - still);
        }
    }

    pub(crate) fn show_video_controls(&mut self, ui: &egui::Ui, rect: Rect, pointer: Option<Pos2>) {
        if !self.video_active {
            return;
        }

        let Some(video) = self.video.as_ref() else {
            return;
        };

        let position = video.position().unwrap_or(0.0);
        let duration = video.duration().unwrap_or(0.0);
        let paused = video.paused();
        let muted = video.muted();
        let volume = video.volume();

        let zone = Rect::from_min_max(
            Pos2::new(rect.left(), rect.bottom() - 120.0),
            rect.right_bottom(),
        );

        // The bar fades in near the bottom and out when the pointer leaves. With the Editor open it
        // stays up under the edit panel (its handles are the clip's start and end).
        let wanted = self.video_scrubbing || self.editor.open || pointer.is_some_and(|p| zone.contains(p));
        let opacity = ui.ctx().animate_value_with_time(
            ui.id().with("video-controls-fade"),
            wanted as u8 as f32,
            if wanted { 0.12 } else { 0.2 },
        );

        if opacity <= 0.0 {
            return;
        }

        let mut faded = ui.painter().clone();
        faded.set_opacity(opacity);
        let painter = &faded;
        let white = egui::Color32::WHITE;
        let faint = egui::Color32::from_white_alpha(60);
        let highlight = egui::Color32::from_white_alpha(30);
        let id = ui.id().with("video-controls");

        let bar = Rect::from_min_max(
            Pos2::new(rect.left(), rect.bottom() - crate::edit_panel::VIDEO_BAR_HEIGHT),
            rect.right_bottom(),
        );
        painter.rect_filled(bar, 0.0, crate::edit_panel::PANEL_FILL);
        // Registered after the picture, so it sits on top of it: clicks between the controls stop here.
        let _strip = ui.interact(bar, id.with("strip"), egui::Sense::click_and_drag());

        let mut actions: Vec<VideoAction> = Vec::new();
        let mut scrubbing = false;

        // Play / pause.
        let play = Rect::from_min_size(bar.min + Vec2::new(8.0, 4.0), Vec2::splat(32.0));
        let play_response = ui.interact(play, id.with("play"), egui::Sense::click());

        if play_response.hovered() {
            painter.rect_filled(play, 6.0, highlight);
        }

        let center = play.center();

        if paused {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(center.x - 5.0, center.y - 8.0),
                    Pos2::new(center.x - 5.0, center.y + 8.0),
                    Pos2::new(center.x + 9.0, center.y),
                ],
                white,
                egui::Stroke::NONE,
            ));
        } else {
            for offset in [-4.5_f32, 4.5] {
                painter.rect_filled(
                    Rect::from_center_size(
                        Pos2::new(center.x + offset, center.y),
                        Vec2::new(4.0, 16.0),
                    ),
                    1.0,
                    white,
                );
            }
        }

        if play_response.clicked() {
            actions.push(VideoAction::TogglePause);
        }

        // Time.
        let time_text = format!("{} / {}", format_clock(position), format_clock(duration));
        let time_rect = painter.text(
            Pos2::new(play.right() + 10.0, bar.center().y),
            Align2::LEFT_CENTER,
            time_text,
            FontId::proportional(14.0),
            white,
        );

        // Volume slider and mute button on the right.
        let volume_rect = Rect::from_min_size(
            Pos2::new(bar.right() - 104.0, bar.center().y - 8.0),
            Vec2::new(88.0, 16.0),
        );
        let mute_rect = Rect::from_min_size(
            Pos2::new(volume_rect.left() - 42.0, bar.min.y + 4.0),
            Vec2::new(32.0, 32.0),
        );

        let mute_response = ui.interact(mute_rect, id.with("mute"), egui::Sense::click());

        if mute_response.hovered() {
            painter.rect_filled(mute_rect, 6.0, highlight);
        }

        paint_speaker(painter, mute_rect.center(), muted, volume, white);
        let mute_response = mute_response.on_hover_text(if muted { "Unmute (M)" } else { "Mute (M)" });

        if mute_response.clicked() {
            actions.push(VideoAction::ToggleMute);
        }

        let volume_response =
            ui.interact(volume_rect, id.with("volume"), egui::Sense::click_and_drag());
        let volume_track =
            Rect::from_center_size(volume_rect.center(), Vec2::new(volume_rect.width(), 4.0));
        let volume_fraction = (volume / 100.0).clamp(0.0, 1.0) as f32;

        painter.rect_filled(volume_track, 2.0, faint);
        painter.rect_filled(
            Rect::from_min_max(
                volume_track.min,
                Pos2::new(
                    volume_track.min.x + volume_track.width() * volume_fraction,
                    volume_track.max.y,
                ),
            ),
            2.0,
            white,
        );
        painter.circle_filled(
            Pos2::new(
                volume_track.min.x + volume_track.width() * volume_fraction,
                volume_track.center().y,
            ),
            5.0,
            white,
        );

        if volume_response.dragged() || volume_response.clicked() {
            if let Some(point) = volume_response.interact_pointer_pos() {
                let fraction = ((point.x - volume_track.left()) / volume_track.width())
                    .clamp(0.0, 1.0);
                actions.push(VideoAction::SetVolume(fraction as f64 * 100.0));
            }
        }

        // Seek bar between the time and the volume controls.
        let seek_rect = Rect::from_min_max(
            Pos2::new(time_rect.right() + 14.0, bar.center().y - 10.0),
            Pos2::new(mute_rect.left() - 14.0, bar.center().y + 10.0),
        );

        if seek_rect.width() > 24.0 && duration > 0.0 {
            let seek_response =
                ui.interact(seek_rect, id.with("seek"), egui::Sense::click_and_drag());
            let track = Rect::from_center_size(seek_rect.center(), Vec2::new(seek_rect.width(), 6.0));
            let fraction = (position / duration).clamp(0.0, 1.0) as f32;
            let knob_x = track.min.x + track.width() * fraction;

            painter.rect_filled(track, 3.0, faint);
            painter.rect_filled(
                Rect::from_min_max(track.min, Pos2::new(knob_x, track.max.y)),
                3.0,
                white,
            );
            painter.circle_filled(
                Pos2::new(knob_x, track.center().y),
                if seek_response.hovered() || seek_response.dragged() {
                    7.0
                } else {
                    5.0
                },
                white,
            );

            // Editor: the clip's start and end as two handles on the bar.
            if self.editor.open {
                let accent = egui::Color32::from_rgb(255, 196, 61);
                let to_x = |seconds: f64| {
                    track.min.x + track.width() * (seconds / duration).clamp(0.0, 1.0) as f32
                };
                let (clip_start, clip_end) = (self.editor.start, self.editor.end);

                if let (Some(start), Some(end)) = (clip_start, clip_end) {
                    painter.rect_filled(
                        Rect::from_min_max(
                            Pos2::new(to_x(start), track.min.y - 2.0),
                            Pos2::new(to_x(end), track.max.y + 2.0),
                        ),
                        2.0,
                        accent.gamma_multiply(0.6),
                    );
                }

                for (is_start, value) in [(true, clip_start), (false, clip_end)] {
                    let Some(value) = value else {
                        continue;
                    };

                    let x = to_x(value);
                    let grab = Rect::from_center_size(
                        Pos2::new(x, track.center().y),
                        Vec2::new(14.0, 24.0),
                    );
                    let handle = ui.interact(
                        grab,
                        id.with(if is_start { "edit-start" } else { "edit-end" }),
                        egui::Sense::drag(),
                    );

                    painter.rect_filled(
                        Rect::from_center_size(
                            Pos2::new(x, track.center().y),
                            Vec2::new(4.0, 20.0),
                        ),
                        1.5,
                        accent,
                    );

                    if handle.dragged() {
                        if let Some(point) = handle.interact_pointer_pos() {
                            let seconds = ((point.x - track.left()) / track.width())
                                .clamp(0.0, 1.0) as f64
                                * duration;

                            if is_start {
                                self.editor.set_start(seconds);
                            } else {
                                self.editor.set_end(seconds);
                            }

                            actions.push(VideoAction::SeekTo(seconds));
                            scrubbing = true;
                        }
                    }
                }
            }

            if seek_response.dragged() || seek_response.clicked() {
                scrubbing = seek_response.dragged();

                if let Some(point) = seek_response.interact_pointer_pos() {
                    let fraction =
                        ((point.x - track.left()) / track.width()).clamp(0.0, 1.0) as f64;
                    actions.push(VideoAction::SeekTo(fraction * duration));
                }
            }
        }

        self.video_scrubbing = scrubbing;

        for action in actions {
            let Some(video) = self.video.as_ref() else {
                break;
            };

            match action {
                VideoAction::TogglePause => video.toggle_pause(),
                VideoAction::SeekTo(seconds) => video.seek_to(seconds),
                VideoAction::SetVolume(level) => {
                    video.set_volume(level);
                    self.settings.video_volume = level;

                    if muted && level > 0.0 {
                        video.set_muted(false);
                        self.settings.video_muted = false;
                    }
                }
                VideoAction::ToggleMute => {
                    video.toggle_mute();
                    self.settings.video_muted = video.muted();
                }
            }
        }
    }

    // ----- rotating ---------------------------------------------------------

}

/// A speaker: with sound waves by volume, or a red cross when muted.
fn paint_speaker(painter: &egui::Painter, center: Pos2, muted: bool, volume: f64, color: egui::Color32) {
    let c = center + Vec2::new(-4.0, 0.0);
    painter.add(egui::Shape::convex_polygon(
        vec![
            Pos2::new(c.x - 6.0, c.y - 3.5),
            Pos2::new(c.x - 2.0, c.y - 3.5),
            Pos2::new(c.x + 3.0, c.y - 8.0),
            Pos2::new(c.x + 3.0, c.y + 8.0),
            Pos2::new(c.x - 2.0, c.y + 3.5),
            Pos2::new(c.x - 6.0, c.y + 3.5),
        ],
        color,
        egui::Stroke::NONE,
    ));

    if muted {
        let red = egui::Color32::from_rgb(255, 110, 110);
        let x = Pos2::new(c.x + 10.0, c.y);
        let stroke = egui::Stroke::new(2.0, red);
        painter.line_segment([x + Vec2::new(-4.0, -4.0), x + Vec2::new(4.0, 4.0)], stroke);
        painter.line_segment([x + Vec2::new(-4.0, 4.0), x + Vec2::new(4.0, -4.0)], stroke);
        return;
    }

    let stroke = egui::Stroke::new(1.8, color);
    let waves = if volume <= 0.0 { 0 } else if volume < 50.0 { 1 } else { 2 };
    for wave in 0..waves {
        let radius = 6.0 + wave as f32 * 4.5;
        let points: Vec<Pos2> = (0..=8)
            .map(|step| {
                let angle = -0.8 + 1.6 * step as f32 / 8.0;
                Pos2::new(c.x + 3.0 + radius * angle.cos(), c.y + radius * angle.sin())
            })
            .collect();
        painter.add(egui::Shape::line(points, stroke));
    }
}

/// The picture for a sound file without a cover: two notes on dark grey.
fn audio_placeholder() -> egui::ColorImage {
    const SIDE: usize = 512;
    let background = [32u8, 32, 32];
    let ink = [96u8, 96, 96];
    let s = SIDE as f32;

    // Two beamed notes, like Music mode's placeholder, in a 0..1 box.
    let heads = [(0.24f32, 0.80f32), (0.80, 0.72)];
    let (rx, ry) = (0.15f32, 0.11f32);
    let stem_w = 0.022f32;
    let stem_x = |hx: f32| hx + rx * 0.82;
    let tops = [0.16f32, 0.08];
    let beam = 0.10f32;
    let tilt: f32 = -0.35;

    let inside = |x: f32, y: f32| -> bool {
        for (index, &(hx, hy)) in heads.iter().enumerate() {
            let (dx, dy) = (x - hx, y - hy);
            let (u, v) = (dx * tilt.cos() + dy * tilt.sin(), -dx * tilt.sin() + dy * tilt.cos());
            if (u / rx).powi(2) + (v / ry).powi(2) <= 1.0 {
                return true;
            }
            let sx = stem_x(hx);
            if (x - sx).abs() <= stem_w && y >= tops[index] && y <= hy {
                return true;
            }
        }
        // The beam between the stem tops.
        let (x0, x1) = (stem_x(heads[0].0) - stem_w, stem_x(heads[1].0) + stem_w);
        if x >= x0 && x <= x1 {
            let t = (x - x0) / (x1 - x0);
            let top = tops[0] + (tops[1] - tops[0]) * t;
            if y >= top && y <= top + beam {
                return true;
            }
        }
        false
    };

    let mut pixels = Vec::with_capacity(SIDE * SIDE * 4);
    for py in 0..SIDE {
        for px in 0..SIDE {
            // 2x2 samples for smooth edges; the note sits in the middle 60%.
            let mut hits = 0;
            for (ox, oy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                let x = ((px as f32 + ox) / s - 0.2) / 0.6;
                let y = ((py as f32 + oy) / s - 0.2) / 0.6;
                if inside(x, y) {
                    hits += 1;
                }
            }
            let t = hits as f32 / 4.0;
            for channel in 0..3 {
                pixels.push((background[channel] as f32 + (ink[channel] as f32 - background[channel] as f32) * t) as u8);
            }
            pixels.push(255);
        }
    }

    egui::ColorImage::from_rgba_unmultiplied([SIDE, SIDE], &pixels)
}

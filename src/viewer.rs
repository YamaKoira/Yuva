//! The main picture area: title, textures, animation and the empty state.

#[allow(unused_imports)]
use super::*;

impl Yuva {
    /// Keeps the window title in step with the image on screen and its place
    /// in the folder ("Yuva - 3 / 120 - name"). Cheap: only sends on change.
    pub(crate) fn sync_title(&mut self, ctx: &egui::Context) {
        // Music mode sets its own title (the song).
        if self.music.is_some() {
            return;
        }

        let title = if let Some(gallery) = &self.gallery {
            gallery_title(&gallery.dir)
        } else {
            let position = match self.title_path.as_deref() {
                Some(path) if self.files.len() > 1 => {
                    let index = if self
                        .files
                        .get(self.current_file)
                        .is_some_and(|file| file == path)
                    {
                        Some(self.current_file)
                    } else {
                        self.files.iter().position(|file| file == path)
                    };

                    index.map(|index| (index + 1, self.files.len()))
                }
                _ => None,
            };

            window_title(self.title_path.as_deref(), position)
        };

        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }

    // ----- convert, refresh -------------------------------------------------------

    pub(crate) fn display_texture(&self) -> Option<(egui::TextureId, Vec2)> {
        // A sound file has no picture of its own: its cover (or a note) stands in.
        if self.video_active {
            if let (Some(path), Some((art_path, art))) = (self.title_path.as_deref(), &self.audio_art) {
                if video::is_audio_path(path) && path == art_path {
                    return Some((art.id(), art.size_vec2()));
                }
            }
        }

        if self.video_active {
            if let Some(found) = self.video.as_ref().and_then(|video| video.texture()) {
                return Some(found);
            }
        }

        if let (Some(wanted), Some((path, Some(preview)))) = (&self.wanted, &self.preview) {
            if &wanted.path == path {
                return Some((preview.id(), preview.size_vec2()));
            }
        }

        self.texture
            .as_ref()
            .map(|texture| (texture.id(), texture.size_vec2()))
    }

    pub(crate) fn has_media(&self) -> bool {
        self.display_texture().is_some()
    }

    pub(crate) fn advance_animation(&mut self, ctx: &egui::Context) {
        let Some(current) = self.current.as_ref().map(Arc::clone) else {
            return;
        };

        let frames = &current.frames;
        if frames.len() < 2 {
            return;
        }

        self.current_frame = self.current_frame.min(frames.len() - 1);

        let mut changed = false;

        while self.last_frame.elapsed() >= frames[self.current_frame].delay {
            self.last_frame += frames[self.current_frame].delay;
            self.current_frame = (self.current_frame + 1) % frames.len();
            changed = true;
        }

        if changed {
            if let Some(texture) = &mut self.texture {
                texture.set(
                    Arc::clone(&frames[self.current_frame].image),
                    texture_options(self.settings.smooth_downscaling),
                );
            }
        }

        let remaining = frames[self.current_frame]
            .delay
            .saturating_sub(self.last_frame.elapsed());

        ctx.request_repaint_after(remaining);
    }

    pub(crate) fn show_empty_state(&self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let rect = ui.max_rect();
        let painter = ui.painter();

        painter.rect_filled(rect, 0.0, egui::Color32::from_gray(24));

        let hovering_file = ctx.input(|i| !i.raw.hovered_files.is_empty());

        let subtitle = if self.wanted.is_some() {
            "Loading...".to_owned()
        } else if let Some(error) = &self.load_error {
            error.clone()
        } else if hovering_file {
            "Drop image to open".to_owned()
        } else {
            "Drag an image to this window".to_owned()
        };

        painter.text(
            Pos2::new(rect.center().x, rect.center().y - 32.0),
            Align2::CENTER_CENTER,
            format!("Yuva - {VERSION}"),
            FontId::proportional(30.0),
            egui::Color32::WHITE,
        );

        painter.text(
            Pos2::new(rect.center().x, rect.center().y + 20.0),
            Align2::CENTER_CENTER,
            subtitle,
            FontId::proportional(18.0),
            egui::Color32::from_gray(190),
        );

        // No repaint request here: egui repaints on input events by itself,
        // so an idle empty window no longer burns a CPU core.
    }

    pub(crate) fn show_viewer(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // A dialog or the settings window is open: pause image interaction.
        let modal = self.confirm_delete.is_some()
            || self.settings_open
            || self.properties.is_some()
            || self.rename.is_some();
        let rect = ui.max_rect();

        let Some((texture_id, image_size)) = self.display_texture() else {
            return;
        };

        let fit_scale =
            (rect.width() / image_size.x).min(rect.height() / image_size.y);

        if !fit_scale.is_finite() || fit_scale <= 0.0 {
            // Minimised or zero-sized window.
            ui.painter().rect_filled(rect, 0.0, egui::Color32::BLACK);
            return;
        }

        // Real button events mean egui's pointer state is trustworthy again.
        if self.ignore_stale_primary
            && ctx.input(|i| {
                i.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::PointerButton {
                            button: egui::PointerButton::Primary,
                            ..
                        }
                    )
                })
            })
        {
            self.ignore_stale_primary = false;
        }

        let cover_scale = (rect.width() / image_size.x).max(rect.height() / image_size.y);

        // Fit button / F: toggle between normal and filling the whole window.
        if std::mem::take(&mut self.fill_requested) {
            self.fill = !self.fill;
            self.zoom_scale = None;
            self.pan_offset = Vec2::ZERO;
        }

        let current_scale = if self.fill {
            cover_scale
        } else {
            self.zoom_scale.unwrap_or(fit_scale).max(fit_scale)
        };
        let fully_zoomed_out = current_scale <= fit_scale * FIT_TOLERANCE;

        let sense = if modal {
            egui::Sense::hover()
        } else {
            egui::Sense::click_and_drag()
        };

        let response = ui.interact(rect, ui.id().with("image-area"), sense);

        if response.drag_started_by(egui::PointerButton::Primary) {
            tracing::debug!(
                window_focused = ctx.input(|i| i.focused),
                fully_zoomed_out,
                ignore_stale_primary = self.ignore_stale_primary,
                modal,
                "Primary drag started on image"
            );
        }

        // Double-click the image or video: same as the Fit button / F key.
        if !modal
            && !self.ignore_stale_primary
            && response.clicked_by(egui::PointerButton::Primary)
            && self.register_click(usize::MAX)
        {
            self.fill_requested = true;
            ctx.request_repaint();
        }

        // Click a video to play / pause it.
        if !modal
            && self.video_active
            && self.settings.video_click_to_pause
            && response.clicked_by(egui::PointerButton::Primary)
        {
            if let Some(video) = &self.video {
                video.toggle_pause();
            }
        }

        let media_kind = self.media_kind();
        let source_extension = self
            .files
            .get(self.current_file)
            .and_then(|path| path.extension())
            .map(|extension| normalise_extension(&extension.to_string_lossy()))
            .unwrap_or_default();

        // Context menu.
        let mut action: Option<MenuAction> = None;

        if !modal {
            response.context_menu(|ui| {
                if ui.button("Open in new instance").clicked() {
                    action = Some(MenuAction::NewInstance);
                    ui.close();
                }

                if ui.button("Copy to favorites (Insert)").clicked() {
                    action = Some(MenuAction::Favorite);
                    ui.close();
                }

                ui.separator();

                ui.menu_button("File operation", |ui| {
                    ui.menu_button("Convert to", |ui| {
                        for &(extension, label) in convert_targets(media_kind) {
                            if extension == source_extension {
                                continue;
                            }

                            if ui.button(label).clicked() {
                                action = Some(MenuAction::Convert(extension));
                                ui.close();
                            }
                        }
                    });

                    ui.menu_button("Rotate", |ui| {
                        if ui.button("Rotate left (Shift+R)").clicked() {
                            action = Some(MenuAction::RotateLeft);
                            ui.close();
                        }

                        if ui.button("Rotate right (R)").clicked() {
                            action = Some(MenuAction::RotateRight);
                            ui.close();
                        }
                    });

                    if ui.button("Crop (C)").clicked() {
                        action = Some(MenuAction::Crop);
                        ui.close();
                    }

                    // Videos open in the video editor; images (animated ones
                    // too) in the image editor.
                    if ui.button("Open in editor").clicked() {
                        action = Some(if media_kind == MediaKind::Video {
                            MenuAction::EditVideo
                        } else {
                            MenuAction::EditImage
                        });
                        ui.close();
                    }

                    ui.separator();

                    if ui.button("Rename (F2)").clicked() {
                        action = Some(MenuAction::Rename);
                        ui.close();
                    }

                    ui.separator();

                    if ui.button("Delete").clicked() {
                        action = Some(MenuAction::Delete);
                        ui.close();
                    }

                    if ui.button("Move to Trash").clicked() {
                        action = Some(MenuAction::Trash);
                        ui.close();
                    }
                });

                ui.separator();

                if ui.button("Properties (Alt+Enter)").clicked() {
                    action = Some(MenuAction::Properties);
                    ui.close();
                }

                let picture = self
                    .files
                    .get(self.current_file)
                    .filter(|path| media_kind != MediaKind::Video && wallpaper::is_picture(path));

                if cfg!(windows) && picture.is_some() {
                    ui.menu_button("Set as wallpaper…", |ui| {
                        let info = wallpaper::cached_info();

                        if ui.button("Set as wallpaper").clicked() {
                            action = Some(MenuAction::Wallpaper(None));
                            ui.close();
                        }

                        ui.menu_button("On monitor…", |ui| {
                            if info.monitors.is_empty() {
                                ui.label("No monitors found");
                            }

                            for monitor in &info.monitors {
                                if ui.button(&monitor.label).clicked() {
                                    action = Some(MenuAction::Wallpaper(Some(monitor.id.clone())));
                                    ui.close();
                                }
                            }
                        });

                        ui.menu_button("Fit…", |ui| {
                            for fit in wallpaper::Fit::ALL {
                                if ui.radio(info.fit == Some(fit), fit.label()).clicked() {
                                    action = Some(MenuAction::WallpaperFit(fit));
                                    ui.close();
                                }
                            }

                            ui.small("Windows uses one fit for every monitor.");
                        });
                    });
                }

                if ui.button("Settings (S)").clicked() {
                    action = Some(MenuAction::Settings);
                    ui.close();
                }
            });
        }

        match action {
            Some(MenuAction::Convert(extension)) => self.request_convert(&ctx, extension),
            Some(MenuAction::Rename) => self.open_rename(),
            Some(MenuAction::EditImage) => self.open_in_editor(&ctx, false),
            Some(MenuAction::EditVideo) => self.open_in_editor(&ctx, true),
            Some(MenuAction::Properties) => self.open_properties(),
            Some(MenuAction::Favorite) => self.request_favorite(&ctx),
            Some(MenuAction::Settings) => self.open_settings(SettingsTab::General),
            Some(MenuAction::RotateRight) => self.request_rotate(&ctx, true),
            Some(MenuAction::RotateLeft) => self.request_rotate(&ctx, false),
            Some(MenuAction::Crop) => self.request_crop(&ctx),
            Some(MenuAction::Wallpaper(monitor)) => self.request_wallpaper(&ctx, monitor),
            Some(MenuAction::WallpaperFit(fit)) => {
                if let Err(error) = wallpaper::set_fit(fit) {
                    self.set_notice(error, NOTICE_ERROR);
                }
            }
            Some(MenuAction::Delete) => self.request_delete(&ctx, true),
            Some(MenuAction::Trash) => self.request_delete(&ctx, false),
            Some(MenuAction::NewInstance) => self.open_in_new_instance(),
            None => {}
        }

        // Drag out to Explorer: hold Ctrl when the drag starts to copy.
        // (Windows only; see start_native_drag.)
        #[cfg(windows)]
        {
            if !modal
                && fully_zoomed_out
                && !self.ignore_stale_primary
                && !self.crop_active()
                && response.drag_started_by(egui::PointerButton::Primary)
            {
                let mode = if ctx.input(|i| i.modifiers.ctrl) {
                    drag::DragMode::Copy
                } else {
                    drag::DragMode::Move
                };

                self.start_native_drag(&ctx, frame, mode, rect.center());
            }
        }

        // The last image may just have been deleted.
        if !self.has_media() {
            ctx.request_repaint();
            return;
        }

        let (scroll_delta, pointer) =
            ctx.input(|i| (i.smooth_scroll_delta.y, i.pointer.hover_pos()));

        // Pan with the left button while zoomed in.
        if !modal
            && !fully_zoomed_out
            && !self.ignore_stale_primary
            && response.dragged_by(egui::PointerButton::Primary)
        {
            self.pan_offset += response.drag_delta();
        }

        // Zoom around the cursor.
        if !modal && scroll_delta != 0.0 {
            if let Some(pointer) = pointer.filter(|p| rect.contains(*p)) {
                let old_size = image_size * current_scale;
                let old_min = rect.center() - old_size / 2.0 + self.pan_offset;

                let image_point = (pointer - old_min) / current_scale;
                let zoom_factor = 1.1_f32.powf(scroll_delta / 100.0);

                let new_scale =
                    (current_scale * zoom_factor).clamp(fit_scale, fit_scale * MAX_ZOOM);

                let new_size = image_size * new_scale;
                let new_min = pointer - image_point * new_scale;

                self.pan_offset = new_min - (rect.center() - new_size / 2.0);
                self.zoom_scale = Some(new_scale);
                self.fill = false;

                tracing::debug!(zoom = new_scale / fit_scale, "Image zoom changed");
            }
        }

        let scale = if self.fill {
            cover_scale
        } else {
            self.zoom_scale.unwrap_or(fit_scale).max(fit_scale)
        };
        let display_size = image_size * scale;

        let max_pan_x = ((display_size.x - rect.width()) / 2.0).max(0.0);
        let max_pan_y = ((display_size.y - rect.height()) / 2.0).max(0.0);

        self.pan_offset.x = self.pan_offset.x.clamp(-max_pan_x, max_pan_x);
        self.pan_offset.y = self.pan_offset.y.clamp(-max_pan_y, max_pan_y);

        let image_rect =
            Rect::from_center_size(rect.center() + self.pan_offset, display_size);

        // Let a playing video render no larger than it is shown.
        if self.video_active {
            if let Some(video) = &self.video {
                video.set_render_hint(display_size.x * ctx.pixels_per_point());
            }
        }

        // High-quality copy at exactly this size: paint it on whole physical
        // pixels, so it maps one to one and stays crisp.
        let (paint_texture, paint_rect) = match self.hq_texture(&ctx, texture_id, display_size) {
            Some(hq) => {
                let ppp = ctx.pixels_per_point();
                let min = Pos2::new(
                    (image_rect.min.x * ppp).round() / ppp,
                    (image_rect.min.y * ppp).round() / ppp,
                );
                (hq, Rect::from_min_size(min, image_rect.size()))
            }
            None => (texture_id, image_rect),
        };

        let painter = ui.painter();

        paint_background(painter, rect, &self.settings);

        painter.image(
            paint_texture,
            paint_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            egui::Color32::WHITE,
        );

        // The crop box sits on the picture, under the video controls.
        if !modal {
            let pan = self.show_crop_overlay(ui, rect, image_rect);
            if pan != Vec2::ZERO {
                self.pan_offset += pan;
                ctx.request_repaint();
            }
        }

        let painter = ui.painter();
        let pointer = ctx.input(|i| i.pointer.hover_pos());

        // Top-left status pill: notice > rotating > converting > loading.
        if let Some(expires_at) = self.notice.as_ref().map(|(_, at)| *at) {
            let now = Instant::now();

            if now >= expires_at {
                self.notice = None;
            } else {
                ctx.request_repaint_after(expires_at - now);
            }
        }

        let loading_visible = match &self.wanted {
            Some(wanted) => {
                let elapsed = wanted.started.elapsed();

                if elapsed < LOADING_INDICATOR_DELAY {
                    ctx.request_repaint_after(LOADING_INDICATOR_DELAY - elapsed);
                    false
                } else {
                    true
                }
            }
            None => false,
        };

        let rotating_visible = match &self.rotation {
            Some(job) => {
                let elapsed = job.started.elapsed();

                if elapsed < LOADING_INDICATOR_DELAY {
                    ctx.request_repaint_after(LOADING_INDICATOR_DELAY - elapsed);
                    false
                } else {
                    true
                }
            }
            None => false,
        };

        self.show_video_controls(ui, rect, pointer);

        // Top-left corner: status pill plus the Fit, Refresh and previous /
        // next buttons, shown while hovering it. Everything you need for
        // browsing sits in one spot, so the mouse never has to cross the window.
        let label = if let Some((text, _)) = &self.notice {
            Some(text.clone())
        } else if rotating_visible {
            Some("Rotating...".to_owned())
        } else if let Some(task) = &self.convert_task {
            Some(task.label.clone())
        } else if loading_visible {
            Some("Loading...".to_owned())
        } else {
            None
        };

        // The button row never moves. Status messages ("Loading...", "First
        // image", ...) appear underneath it, so a message popping up can't shift
        // the buttons while you are clicking through a folder.
        let next_x = rect.min.x + 12.0;
        let row_height = measure_pill(painter, Pos2::ZERO, "Fit").height();
        let mut below_y = rect.min.y + 12.0 + row_height + 8.0;

        if let Some(text) = label {
            let pill = paint_pill(
                painter,
                Pos2::new(next_x, below_y),
                &text,
                egui::Color32::from_gray(64),
            );
            below_y = pill.bottom() + 8.0;
        }

        // Arrows hide in the top-left corner, Fit and Gallery in the top-right.
        let left_zone = Rect::from_min_size(rect.min, Vec2::new(130.0, 56.0));
        let right_zone = Rect::from_min_max(
            Pos2::new(rect.right() - 200.0, rect.min.y),
            Pos2::new(rect.right(), rect.min.y + 56.0),
        );
        let left_hovered = !modal && pointer.is_some_and(|p| left_zone.contains(p));
        let right_hovered = !modal && pointer.is_some_and(|p| right_zone.contains(p));

        // Progress panel for long conversions, under the status message.
        if let Some(task) = &self.convert_task {
            if let Some(progress) = &task.progress {
                let value = progress.load(Ordering::Relaxed);
                let known = value != PROGRESS_UNKNOWN;

                ctx.request_repaint_after(Duration::from_millis(if known { 150 } else { 33 }));

                let panel = Rect::from_min_size(
                    Pos2::new(next_x, below_y),
                    Vec2::new(230.0, 26.0),
                );
                painter.rect_filled(panel, 5.0, egui::Color32::from_gray(64));

                let track = Rect::from_min_max(
                    Pos2::new(panel.left() + 10.0, panel.center().y - 3.0),
                    Pos2::new(panel.right() - 56.0, panel.center().y + 3.0),
                );
                painter.rect_filled(track, 3.0, egui::Color32::from_gray(30));

                let accent = egui::Color32::from_rgb(110, 160, 230);

                if known {
                    let fraction = value.min(1000) as f32 / 1000.0;
                    let filled = Rect::from_min_size(
                        track.min,
                        Vec2::new(track.width() * fraction, track.height()),
                    );
                    painter.rect_filled(filled, 3.0, accent);
                } else {
                    // No percentage known: a block sliding back and forth.
                    let phase = (task.started.elapsed().as_secs_f32() * 0.8) % 2.0;
                    let phase = if phase > 1.0 { 2.0 - phase } else { phase };
                    let segment = track.width() * 0.3;
                    let x = track.left() + (track.width() - segment) * phase;
                    let block = Rect::from_min_size(
                        Pos2::new(x, track.top()),
                        Vec2::new(segment, track.height()),
                    );
                    painter.rect_filled(block, 3.0, accent);
                }

                let text = if known {
                    format!("{}%", value.min(1000) / 10)
                } else {
                    format!("{}s", task.started.elapsed().as_secs())
                };

                painter.text(
                    Pos2::new(panel.right() - 10.0, panel.center().y),
                    Align2::RIGHT_CENTER,
                    text,
                    FontId::proportional(14.0),
                    egui::Color32::WHITE,
                );
            }
        }

        let pill_fill =
            |hovered: bool| egui::Color32::from_gray(if hovered { 100 } else { 64 });

        // Top-left: previous / next (shown even for a single image, so
        // right-click can still jump folders). The arrow keys work as before.
        if left_hovered && !self.files.is_empty() {
            let side = row_height;
            let top = rect.min.y + 12.0;

            let previous_rect =
                Rect::from_min_size(Pos2::new(next_x, top), Vec2::splat(side));
            let next_rect = Rect::from_min_size(
                Pos2::new(previous_rect.right() + 4.0, top),
                Vec2::splat(side),
            );

            let previous_response = ui.interact(
                previous_rect,
                ui.id().with("previous-image"),
                egui::Sense::click(),
            );
            let next_response = ui.interact(
                next_rect,
                ui.id().with("next-image"),
                egui::Sense::click(),
            );

            let button_fill = |hovered: bool| if hovered { 100 } else { 64 };

            paint_arrow(
                painter,
                previous_rect,
                self.arrow_left.as_ref().map(|texture| texture.id()),
                -1.0,
                button_fill(previous_response.hovered()),
            );
            paint_arrow(
                painter,
                next_rect,
                self.arrow_right.as_ref().map(|texture| texture.id()),
                1.0,
                button_fill(next_response.hovered()),
            );

            // Left-click: previous / next image. Right-click: previous /
            // next folder (the sibling folders next to the current one).
            if previous_response.clicked() {
                self.navigate(&ctx, -1);
            } else if next_response.clicked() {
                self.navigate(&ctx, 1);
            } else if previous_response.secondary_clicked() {
                self.navigate_folder(&ctx, -1);
            } else if next_response.secondary_clicked() {
                self.navigate_folder(&ctx, 1);
            }

            previous_response.on_hover_text("Previous image (right-click: previous folder)");
            next_response.on_hover_text("Next image (right-click: next folder)");
        }

        // Top-right: Fit, then Gallery in the corner.
        if right_hovered {
            let top = rect.min.y + 12.0;

            let gallery_size = measure_pill(painter, Pos2::ZERO, "Gallery").size();
            let gallery_rect = Rect::from_min_size(
                Pos2::new(rect.right() - 12.0 - gallery_size.x, top),
                gallery_size,
            );

            let fit_size = measure_pill(painter, Pos2::ZERO, "Fit").size();
            let fit_rect = Rect::from_min_size(
                Pos2::new(gallery_rect.left() - 8.0 - fit_size.x, top),
                fit_size,
            );

            let fit_response =
                ui.interact(fit_rect, ui.id().with("fit-button"), egui::Sense::click());
            let gallery_response = ui.interact(
                gallery_rect,
                ui.id().with("gallery-button"),
                egui::Sense::click(),
            );

            paint_pill(painter, fit_rect.min, "Fit", pill_fill(fit_response.hovered()));
            paint_pill(
                painter,
                gallery_rect.min,
                "Gallery",
                pill_fill(gallery_response.hovered()),
            );

            if fit_response.clicked() {
                self.fill_requested = true;
                ctx.request_repaint();
            } else if gallery_response.clicked() {
                self.open_gallery(&ctx, false);
            }

            fit_response.on_hover_text("Fill the window (F or double-click)");
            gallery_response.on_hover_text("Folder view (G)");

            // Editor (only with Allow Yut in Settings, and only for videos).
            if self.settings.yut_enabled && self.video_active {
                let editor_size = measure_pill(painter, Pos2::ZERO, "Editor").size();
                let editor_rect = Rect::from_min_size(
                    Pos2::new(fit_rect.left() - 8.0 - editor_size.x, top),
                    editor_size,
                );
                let editor_response = ui.interact(
                    editor_rect,
                    ui.id().with("editor-button"),
                    egui::Sense::click(),
                );

                paint_pill(
                    painter,
                    editor_rect.min,
                    "Editor",
                    pill_fill(editor_response.hovered() || self.editor.open),
                );

                if editor_response.clicked() {
                    self.toggle_editor(&ctx);
                }

                editor_response.on_hover_text("Cut a clip with Yut (E)");
            }
        }

        if self.confirm_delete.is_some() {
            painter.rect_filled(rect, 0.0, egui::Color32::from_black_alpha(150));
        }
    }
}

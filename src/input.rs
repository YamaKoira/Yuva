//! Keyboard, mouse and drag-out handling.

#[allow(unused_imports)]
use super::*;

impl Yuva {
    pub(crate) fn handle_input(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};

        // Typing in a text field must not trigger shortcuts.
        if ctx.egui_wants_keyboard_input() {
            return;
        }

        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if egui::Popup::is_any_open(ctx) {
                // Escape with a right-click menu open closes just the menu (egui does that).
            } else if self.image_crop.is_some() {
                // Escape cancels a crop first.
                self.image_crop = None;
                ctx.request_repaint();
            } else if self.editor.open {
                // Escape closes the Editor window first.
                self.editor.open = false;
                ctx.request_repaint();
            } else {
                tracing::debug!("Closing via Escape");
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }

        // C: crop (images: the crop box; videos: the Editor with crop on).
        if self.gallery.is_none() && self.has_media() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::C)) {
            self.request_crop(ctx);
        }

        if self.image_crop.is_some() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            self.save_image_crop(ctx);
        }

        // Editor: E opens it, [ and ] take the start / end from the playhead.
        if self.settings.yut_enabled
            && self.video_active
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::E))
        {
            self.toggle_editor(ctx);
        }

        if self.editor.open && self.video_active {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::OpenBracket)) {
                self.editor_mark(true);
            }

            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::CloseBracket)) {
                self.editor_mark(false);
            }
        }

        if ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Middle)) {
            tracing::debug!("Closing via middle-click");
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        let dropped_file = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .find(|path| !path.as_os_str().is_empty())
        });

        if let Some(path) = dropped_file {
            let from_shown_folder = self
                .gallery
                .as_ref()
                .is_some_and(|gallery| path.parent() == Some(gallery.dir.as_path()));

            if from_shown_folder {
                tracing::debug!(path = %path.display(), "Ignored drop from the folder being shown");
            } else if supported_image(&path) {
                tracing::info!(path = %path.display(), "Image dropped onto window");
                self.open_path(ctx, &path);
            } else {
                tracing::debug!(
                    path = %path.display(),
                    "Ignored dropped file with unsupported extension"
                );
            }
        }

        // The folder view has its own keys.
        if self.gallery.is_some() {
            self.handle_gallery_keys(ctx);
            return;
        }

        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::G)) && self.has_media() {
            self.open_gallery(ctx, false);
            return;
        }

        // consume_key so no widget can swallow arrows for focus navigation.
        if self.video_active {
            // Shift+arrows are consumed before the plain arrows below.
            let (seek_back, seek_forward, space, mute) = ctx.input_mut(|i| {
                (
                    i.consume_key(Modifiers::SHIFT, Key::ArrowLeft),
                    i.consume_key(Modifiers::SHIFT, Key::ArrowRight),
                    i.consume_key(Modifiers::NONE, Key::Space),
                    i.consume_key(Modifiers::NONE, Key::M),
                )
            });

            if let Some(video) = &self.video {
                if seek_back {
                    video.seek_by(-5.0);
                }
                if seek_forward {
                    video.seek_by(5.0);
                }
                if space {
                    video.toggle_pause();
                }
                if mute {
                    video.toggle_mute();
                    self.settings.video_muted = video.muted();
                }
            }
        }

        // Shift+R is checked before plain R: egui matches shortcuts logically.
        let (rotate_left, rotate_right, left, right, up, down, home, end, shift_delete) =
            ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::SHIFT, Key::R),
                i.consume_key(Modifiers::NONE, Key::R),
                i.consume_key(Modifiers::NONE, Key::ArrowLeft),
                i.consume_key(Modifiers::NONE, Key::ArrowRight),
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::Home),
                i.consume_key(Modifiers::NONE, Key::End),
                i.consume_key(Modifiers::SHIFT, Key::Delete),
            )
        });

        let (alt_enter, insert, settings_key, controls_key, fit_key, rename_key, refresh_key) =
            ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::ALT, Key::Enter),
                i.consume_key(Modifiers::NONE, Key::Insert),
                i.consume_key(Modifiers::NONE, Key::S),
                i.consume_key(Modifiers::NONE, Key::F1),
                i.consume_key(Modifiers::NONE, Key::F),
                i.consume_key(Modifiers::NONE, Key::F2),
                i.consume_key(Modifiers::NONE, Key::F5),
            )
        });

        if alt_enter {
            self.open_properties();
        }
        if insert {
            self.request_favorite(ctx);
        }
        if settings_key {
            self.open_settings(SettingsTab::General);
        }
        if controls_key {
            self.open_settings(SettingsTab::Controls);
        }
        if rename_key {
            self.open_rename();
        }
        if refresh_key {
            self.refresh_files(ctx, true);
        }
        if fit_key && self.has_media() {
            self.fill_requested = true;
        }
        if rotate_left {
            self.request_rotate(ctx, false);
        }
        if rotate_right {
            self.request_rotate(ctx, true);
        }
        if left {
            self.navigate(ctx, -1);
        }
        if right {
            self.navigate(ctx, 1);
        }
        if up || home {
            self.jump_to_edge(ctx, false);
        }
        if down || end {
            self.jump_to_edge(ctx, true);
        }
        // On Windows, egui-winit turns Shift+Delete into a Cut event and never
        // reports the key itself, so listen for that too (but not for Ctrl+X).
        let (plain_delete, cut_delete) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::Delete),
                i.modifiers.shift
                    && !i.modifiers.command
                    && i.events.iter().any(|event| matches!(event, egui::Event::Cut)),
            )
        });

        if shift_delete || cut_delete {
            self.request_delete(ctx, true);
        } else if plain_delete {
            self.request_delete(ctx, false);
        }
    }

    /// Windows only: the `drag` crate needs a GTK window on Linux, and eframe
    /// (winit) doesn't have one.
    #[cfg(windows)]
    pub(crate) fn start_native_drag(
        &mut self,
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
        mode: drag::DragMode,
        inside_pos: Pos2,
    ) {
        let Some(path) = self.files.get(self.current_file).cloned() else {
            return;
        };

        tracing::debug!(
            path = %path.display(),
            mode = ?mode,
            "Starting native file drag"
        );

        let window_focused = ctx.input(|i| i.focused);
        let drag_began = Instant::now();

        let drop_result = Arc::new(Mutex::new(None));
        let callback_result = Arc::clone(&drop_result);

        // A playing video keeps its file open, which would stop Explorer from
        // moving it. Let go of it for the duration of the drag.
        let video_resume = self.release_video();

        drag::set_toggle_mode(self.settings.drag_toggle.drag_mode());

        // On Windows this blocks until the drop finishes or is cancelled.
        let result = drag::start_drag(
            frame,
            drag::DragItem::Files(vec![path.clone()]),
            drag::Image::Raw(TRANSPARENT_DRAG_PREVIEW.to_vec()),
            move |result, _cursor_position| {
                if let Ok(mut stored) = callback_result.lock() {
                    *stored = Some(result);
                }
            },
            drag::Options {
                mode,
                ..Default::default()
            },
        );

        tracing::debug!(
            window_focused,
            drag_duration_ms = drag_began.elapsed().as_millis() as u64,
            ok = result.is_ok(),
            "Native drag loop returned"
        );

        // The native drag loop ate the button release; tell egui about it.
        release_stuck_left_button(frame, inside_pos, ctx.pixels_per_point());
        self.ignore_stale_primary = true;

        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();

        match result {
            Ok(()) => {
                let dropped = drop_result
                    .lock()
                    .map(|result| matches!(*result, Some(drag::DragResult::Dropped)))
                    .unwrap_or(false);

                tracing::debug!(
                    path = %path.display(),
                    dropped,
                    "Native drag operation returned"
                );

                // 1 = copy, 2 = move. A copy leaves the file alone, so there is
                // nothing to wait for. Anything else: watch for the file to go.
                let effect = drag::last_drop_effect();

                tracing::debug!(effect, "Drop effect chosen by the target");

                if dropped && effect != 1 {
                    // Only a drop that really says "move" gets a long wait (a big
                    // move to another drive can take a while, and we must not
                    // reopen the file while Explorer is still working on it).
                    // Targets such as Discord report something else and just read
                    // the file, so the video must not stay frozen for long.
                    let timeout = if video_resume.is_some() && effect == 2 {
                        Duration::from_secs(30)
                    } else {
                        MOVE_CHECK_TIMEOUT
                    };

                    self.pending_moved_file = Some(PendingMove {
                        path,
                        started_at: Instant::now(),
                        timeout,
                    });

                    ctx.request_repaint_after(MOVE_CHECK_INTERVAL);
                }
            }
            Err(error) => {
                let text = path.to_string_lossy();

                tracing::error!(
                    path = %path.display(),
                    path_chars = text.chars().count(),
                    verbatim_prefix = text.starts_with(r"\\?\"),
                    error = %error,
                    "Could not start file drag"
                );

                if text.chars().count() >= 260 {
                    self.set_notice(
                        "Can't drag: the path is too long for Windows. Shorten the name",
                        NOTICE_ERROR,
                    );
                } else {
                    self.set_notice("Could not start drag", NOTICE_ERROR);
                }
            }
        }

        if let Some(resume) = video_resume {
            if self.pending_moved_file.is_some() {
                // Dropped somewhere: wait to see whether the file was moved away.
                self.video_resume = Some(resume);
            } else {
                self.resume_video(ctx, resume);
            }
        }
    }

    // ----- drawing ----------------------------------------------------------
}

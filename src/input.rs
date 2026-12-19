//! Keyboard, mouse and drag-out handling.

#[allow(unused_imports)]
use super::*;

/// Do two paths name the same file? (Case and `\\?\` forms may differ.)
fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }

    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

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
                // Escape closes the Editor first.
                self.editor.open = false;
                ctx.request_repaint();
            } else if self.cancel_last_job(ctx) {
                // Then it cancels conversions and compressions, newest first.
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
        if self.video_active
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::E))
        {
            self.toggle_editor(ctx);
        }

        // K: compress the whole video (Discord size) without the Editor.
        if self.video_active
            && self.gallery.is_none()
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::K))
        {
            self.request_compress(ctx);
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

            // Dragged out and brought back (a cancelled drag dropped onto Yuva
            // itself): it's already on screen, so let it carry on playing.
            let already_shown = self.gallery.is_none()
                && self
                    .files
                    .get(self.current_file)
                    .is_some_and(|shown| same_file(shown, &path));

            if from_shown_folder {
                tracing::debug!(path = %path.display(), "Ignored drop from the folder being shown");
            } else if already_shown {
                tracing::debug!(path = %path.display(), "Ignored drop of the file already shown");
            } else if path.is_dir() {
                // A folder: its first image (in the chosen sort order), or the
                // folder view when it has no loose files of its own.
                match first_image_in(&path) {
                    Some(first) => {
                        tracing::info!(path = %path.display(), "Folder dropped onto window: opening its first image");
                        self.open_path(ctx, &first);
                    }
                    None => {
                        tracing::info!(path = %path.display(), "Folder dropped onto window: no images, opening folder view");
                        // Through the usual folder view, so a playing video is
                        // let go of and the Image button leads back to it.
                        self.open_gallery(ctx, false);
                        if self.gallery.is_some() {
                            self.gallery_enter_dir(ctx, &path);
                        } else {
                            self.open_folder_view(ctx, &path, false);
                        }
                    }
                }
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
    #[cfg(any(windows, target_os = "linux"))]
    pub(crate) fn start_native_drag(
        &mut self,
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
        mode: drag::DragMode,
        inside_pos: Pos2,
    ) {
        // One drag at a time.
        if self.drag_in_progress() {
            return;
        }

        // While a picture is still loading, `current_file` is the one before it: the file you're
        // heading to (its thumbnail, or nothing yet, on screen) is the one you grabbed. It keeps
        // loading during the drag, and the drag carries this path whatever loads meanwhile.
        let Some(path) = self
            .wanted
            .as_ref()
            .map(|wanted| wanted.path.clone())
            .or_else(|| self.files.get(self.current_file).cloned())
        else {
            return;
        };

        if cfg!(target_os = "linux") || self.settings.keep_playing_while_dragging {
            tracing::debug!(path = %path.display(), "Starting detached file drag");

            drag::set_toggle_mode(self.settings.drag_toggle.drag_mode());

            // Wayland shows whatever picture we give it next to the cursor:
            // a thumbnail of the picture on screen. (Windows draws its own.)
            #[cfg(target_os = "linux")]
            let preview = match self.current.as_ref().and_then(|c| c.frames.first()) {
                Some(frame) if !self.video_active => drag::thumbnail(&frame.image, 96),
                _ => drag::Image::Raw(TRANSPARENT_DRAG_PREVIEW.to_vec()),
            };
            #[cfg(windows)]
            let preview = drag::Image::Raw(TRANSPARENT_DRAG_PREVIEW.to_vec());

            match drag::start_drag_detached(frame, vec![path.clone()], preview) {
                Ok(rx) => {
                    self.pending_drag = Some(PendingDrag {
                        rx,
                        kind: DragKind::Image(path),
                        inside_pos,
                        started: Instant::now(),
                    });
                    ctx.request_repaint();
                }
                Err(error) => self.drag_failed(&path, &error.to_string()),
            }

            return;
        }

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
            Err(error) => self.drag_failed(&path, &error.to_string()),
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

    #[cfg(any(windows, target_os = "linux"))]
    fn drag_failed(&mut self, path: &Path, error: &str) {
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

    /// Is a file being dragged out right now (on its own thread)?
    pub(crate) fn drag_in_progress(&self) -> bool {
        #[cfg(any(windows, target_os = "linux"))]
        {
            self.pending_drag.is_some()
        }

        #[cfg(not(any(windows, target_os = "linux")))]
        {
            false
        }
    }

    /// Each frame: has the detached drag finished? Then do what the blocking
    /// drag did once `start_drag` returned.
    #[cfg(any(windows, target_os = "linux"))]
    pub(crate) fn poll_pending_drag(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let Some(pending) = self.pending_drag.as_ref() else {
            return;
        };

        let outcome = match pending.rx.try_recv() {
            Ok(outcome) => outcome,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                // Keep checking even when nothing else asks for a frame.
                ctx.request_repaint_after(Duration::from_millis(30));
                return;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("the drag thread ended without a result".to_owned())
            }
        };

        let Some(pending) = self.pending_drag.take() else {
            return;
        };

        tracing::debug!(
            drag_duration_ms = pending.started.elapsed().as_millis() as u64,
            ok = outcome.is_ok(),
            "Detached drag finished"
        );

        // The drag ate the button release; tell egui about it.
        release_stuck_left_button(frame, pending.inside_pos, ctx.pixels_per_point());
        self.ignore_stale_primary = true;

        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();

        match (pending.kind, outcome) {
            (DragKind::Image(path), Ok(drop)) => {
                let dropped = matches!(drop.result, drag::DragResult::Dropped);

                tracing::debug!(
                    path = %path.display(),
                    dropped,
                    effect = drop.effect,
                    "Native drag operation returned"
                );

                // 1 = copy: the file stays, the video just keeps playing.
                // Anything else: watch for the file to go. The video never
                // stopped, so waiting longer for a real move costs nothing.
                if dropped && drop.effect != 1 {
                    let timeout = if drop.effect == 2 {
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
            (DragKind::Image(path), Err(error)) => self.drag_failed(&path, &error),
            (DragKind::Gallery, Ok(drop)) => {
                let dropped = matches!(drop.result, drag::DragResult::Dropped);
                self.gallery_drag_finished(dropped, drop.effect);
            }
            (DragKind::Gallery, Err(error)) => {
                tracing::error!(error = %error, "Could not start file drag from gallery");
                self.set_notice("Could not start drag", NOTICE_ERROR);
            }
        }
    }

    // ----- drawing ----------------------------------------------------------
}

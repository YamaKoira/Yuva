//! Things you do to a file: favorite, convert, rename, rotate, delete, open elsewhere.

#[allow(unused_imports)]
use super::*;

impl Yuva {
    pub(crate) fn request_favorite(&mut self, ctx: &egui::Context) {
        let Some(source) = self.files.get(self.current_file).cloned() else {
            return;
        };

        self.request_favorite_paths(ctx, vec![source]);
    }

    /// Whether the shown file is already in favorites; asked again only when the file changes.
    pub(crate) fn current_is_favorite(&mut self) -> bool {
        let Some(path) = self.files.get(self.current_file) else {
            return false;
        };
        if let Some((known, yes)) = &self.favorite_known {
            if known == path {
                return *yes;
            }
        }
        let yes = in_favorites(path, Path::new(self.settings.favorites_dir.trim()));
        self.favorite_known = Some((path.clone(), yes));
        yes
    }

    pub(crate) fn request_favorite_paths(&mut self, ctx: &egui::Context, sources: Vec<PathBuf>) {
        if self.favorite_task.is_some() || sources.is_empty() {
            return;
        }

        let directory = self.settings.favorites_dir.trim().to_owned();

        if directory.is_empty() {
            self.open_settings(SettingsTab::General);
            self.set_notice("Choose a favorites folder first", NOTICE_ERROR);
            ctx.request_repaint();
            return;
        }

        tracing::info!(
            count = sources.len(),
            favorites = %directory,
            "Copying to favorites"
        );

        let (tx, rx) = mpsc::channel();
        let thread_ctx = ctx.clone();

        std::thread::spawn(move || {
            let mut copied_any = false;
            let mut result: Result<FavoriteOutcome, String> = Ok(FavoriteOutcome::AlreadyThere);

            for source in &sources {
                match copy_to_favorites_dir(source, Path::new(&directory)) {
                    Ok(FavoriteOutcome::Copied) => copied_any = true,
                    Ok(FavoriteOutcome::AlreadyThere) => {}
                    Err(error) => {
                        result = Err(error.to_string());
                        break;
                    }
                }
            }

            if result.is_ok() && copied_any {
                result = Ok(FavoriteOutcome::Copied);
            }

            let _ = tx.send(result);
            thread_ctx.request_repaint();
        });

        self.favorite_task = Some(FavoriteTask { rx });
    }

    pub(crate) fn poll_favorite(&mut self, ctx: &egui::Context) {
        let Some(attempt) = self.favorite_task.as_ref().map(|task| task.rx.try_recv()) else {
            return;
        };

        let outcome = match attempt {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Copy thread stopped".to_owned()),
        };

        self.favorite_task = None;
        // Look again: the star turns yellow after a copy.
        self.favorite_known = None;

        match outcome {
            Ok(FavoriteOutcome::Copied) => self.set_notice("Copied to favorites", NOTICE_SHORT),
            Ok(FavoriteOutcome::AlreadyThere) => {
                self.set_notice("Already in favorites", NOTICE_SHORT)
            }
            Err(error) => {
                tracing::error!(error = %error, "Could not copy to favorites");
                self.set_notice("Could not copy to favorites", NOTICE_ERROR);
            }
        }

        ctx.request_repaint();
    }

    pub(crate) fn media_kind(&self) -> MediaKind {
        if self.video_active {
            MediaKind::Video
        } else if self
            .current
            .as_ref()
            .is_some_and(|current| current.frames.len() > 1)
        {
            MediaKind::Animated
        } else {
            MediaKind::Still
        }
    }

    pub(crate) fn request_convert(&mut self, ctx: &egui::Context, extension: &'static str) {
        if self.convert_task.is_some() {
            self.set_notice("A conversion is already running", NOTICE_ERROR);
            ctx.request_repaint();
            return;
        }

        let Some(source) = self.files.get(self.current_file).cloned() else {
            return;
        };

        let kind = self.media_kind();
        let position = self
            .video
            .as_ref()
            .filter(|_| kind == MediaKind::Video)
            .and_then(|video| video.position())
            .unwrap_or(0.0);
        let ffmpeg = find_ffmpeg(&self.settings.ffmpeg_path);

        // Only ffmpeg conversions take long enough to deserve a progress bar
        // (not stills, not grabbing a single frame).
        let wants_bar =
            needs_ffmpeg(kind, extension) && !matches!(extension, "png" | "jpg");

        let duration: Option<f64> = match kind {
            MediaKind::Video => self.video.as_ref().and_then(|video| video.duration()),
            MediaKind::Animated => self.current.as_ref().map(|current| {
                current
                    .frames
                    .iter()
                    .map(|frame| frame.delay)
                    .sum::<Duration>()
                    .as_secs_f64()
            }),
            MediaKind::Still => None,
        }
        .filter(|seconds| *seconds > 0.0);

        let progress = wants_bar.then(|| Arc::new(AtomicU32::new(PROGRESS_UNKNOWN)));
        let thread_progress = progress.clone();

        tracing::info!(
            path = %source.display(),
            extension,
            ffmpeg = needs_ffmpeg(kind, extension),
            "Converting"
        );

        let (tx, rx) = mpsc::channel();
        let thread_ctx = ctx.clone();

        std::thread::spawn(move || {
            let result = run_conversion(
                &source,
                kind,
                extension,
                position,
                &ffmpeg,
                duration,
                thread_progress.as_deref(),
            );
            let _ = tx.send(result);
            thread_ctx.request_repaint();
        });

        self.convert_task = Some(ConvertTask {
            rx,
            label: format!("Converting to {extension}..."),
            progress,
            started: Instant::now(),
            done_word: "Converted",
            copy_result: false,
        });
        ctx.request_repaint();
    }

    pub(crate) fn poll_convert(&mut self, ctx: &egui::Context) {
        let Some(attempt) = self.convert_task.as_ref().map(|task| task.rx.try_recv()) else {
            return;
        };

        let outcome = match attempt {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Conversion thread stopped".to_owned()),
        };

        let Some(task) = self.convert_task.take() else {
            return;
        };

        match outcome {
            Ok(output) => {
                tracing::info!(output = %output.display(), "Conversion finished");
                self.refresh_files(ctx, false);
                self.set_notice(format!("{}: {}", task.done_word, file_name(&output)), NOTICE_SHORT);

                if task.copy_result && output.is_file() {
                    self.start_clipboard_copy(ctx, output);
                }
            }
            Err(error) => {
                tracing::error!(error = %error, "Conversion failed");

                if error.contains("ffmpeg not found") {
                    self.open_settings(SettingsTab::General);
                    self.set_notice("ffmpeg not found: set its path in Settings", NOTICE_ERROR);
                } else {
                    self.set_notice(format!("{} failed", if task.done_word == "Compressed" { "Compressing" } else { "Conversion" }), NOTICE_ERROR);
                }
            }
        }

        ctx.request_repaint();
    }

    pub(crate) fn open_rename(&mut self) {
        if self.wanted.is_some() {
            return;
        }

        let Some(path) = self.files.get(self.current_file).cloned() else {
            return;
        };

        self.open_rename_path(path);
    }

    /// "New folder": ask for the name first; the folder is made only on Create / Enter.
    pub(crate) fn open_new_folder(&mut self, dir: &Path) {
        let suggested = crate::gallery_ops::unique_target(dir, "New folder", true);
        let stem = suggested
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "New folder".to_owned());
        self.rename = Some(RenameState {
            path: suggested,
            stem,
            extension: String::new(),
            error: None,
            focused_once: false,
            create: true,
        });
    }

    pub(crate) fn open_rename_path(&mut self, path: PathBuf) {
        // A folder's whole name is edited (no extension split: "2024.12 trip" stays whole).
        if path.is_dir() {
            let stem = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            self.rename = Some(RenameState {
                path,
                stem,
                extension: String::new(),
                error: None,
                focused_once: false,
                create: false,
            });
            return;
        }

        let stem = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        let extension = path
            .extension()
            .map(|extension| extension.to_string_lossy().into_owned())
            .unwrap_or_default();

        self.rename = Some(RenameState {
            path,
            stem,
            extension,
            error: None,
            focused_once: false,
            create: false,
        });
    }

    pub(crate) fn apply_rename(&mut self, ctx: &egui::Context, state: &RenameState) -> Result<(), String> {
        let stem = state.stem.trim();

        if stem.is_empty() {
            return Err("Enter a name".to_owned());
        }

        if stem
            .chars()
            .any(|character| character.is_control() || "\\/:*?\"<>|".contains(character))
        {
            return Err("A name can't contain  \\ / : * ? \" < > |".to_owned());
        }

        if stem.ends_with('.') {
            return Err("A name can't end with a dot".to_owned());
        }

        let new_name = if state.extension.is_empty() {
            stem.to_owned()
        } else {
            format!("{stem}.{}", state.extension)
        };

        let parent = state.path.parent().ok_or("This file has no folder")?;
        let new_path = parent.join(&new_name);

        if state.create {
            if new_path.exists() {
                return Err("Something with that name already exists".to_owned());
            }
            fs::create_dir(&new_path).map_err(|error| {
                tracing::error!(path = %new_path.display(), error = %error, "Could not create folder");
                format!("Could not create it: {error}")
            })?;
            tracing::info!(path = %new_path.display(), "Created folder");
            self.relist_gallery_select(Some(new_path));
            if let Some(gallery) = self.gallery.as_mut() {
                gallery.scroll_request = Some(crate::gallery::ScrollRequest::Visible);
            }
            ctx.request_repaint();
            return Ok(());
        }

        if new_path == state.path {
            return Ok(());
        }

        // Changing only the capitalisation points at the same file on Windows
        // (not on Linux, where a.png and A.png can both exist).
        let only_case_changed = !cfg!(target_os = "linux")
            && new_path.to_string_lossy().to_lowercase()
                == state.path.to_string_lossy().to_lowercase();

        if new_path.exists() && !only_case_changed {
            return Err("A file with that name already exists".to_owned());
        }

        let old_current = self.files.get(self.current_file).cloned();
        let was_current = old_current.as_ref() == Some(&state.path);

        // A playing video keeps its file open, which blocks the rename (in the
        // folder view it was already let go of).
        let mut video_resume = if self.gallery.is_some() {
            None
        } else {
            self.release_video()
        };

        if let Err(error) = fs::rename(&state.path, &new_path) {
            if let Some(resume) = video_resume {
                self.resume_video(ctx, resume);
            }

            tracing::error!(
                from = %state.path.display(),
                to = %new_path.display(),
                error = %error,
                "Could not rename file"
            );

            return Err(error.to_string());
        }

        tracing::info!(from = %state.path.display(), to = %new_path.display(), "Renamed file");

        self.loader.forget(&state.path);

        if let Some(slot) = self.files.iter_mut().find(|file| **file == state.path) {
            *slot = new_path.clone();
        }

        sort_files(&mut self.files);

        if was_current {
            if let Some(index) = self.files.iter().position(|file| file == &new_path) {
                self.current_file = index;
            }

            self.title_path = Some(new_path.clone());
        } else if let Some(current) = old_current {
            // Sorting may have moved the image on screen.
            if let Some(index) = self.files.iter().position(|file| file == &current) {
                self.current_file = index;
            }
        }

        if let Some(gallery) = self.gallery.as_mut() {
            if gallery.return_to.as_ref() == Some(&state.path) {
                gallery.return_to = Some(new_path.clone());
            }

            if let Some(resume) = gallery.resume.as_mut() {
                if resume.path == state.path {
                    resume.path = new_path.clone();
                }
            }
        }

        self.relist_gallery_select(Some(new_path.clone()));

        if let Some(resume) = video_resume.as_mut() {
            resume.path = new_path.clone();
        }

        if let Some(resume) = video_resume {
            self.resume_video(ctx, resume);
        }

        self.set_notice("Renamed", NOTICE_SHORT);
        ctx.request_repaint();

        Ok(())
    }

    pub(crate) fn show_rename_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut state) = self.rename.take() else {
            return;
        };

        let mut decision: Option<bool> = None;
        let mut escape = false;

        let creating = state.create;
        let closed = crate::dialog_window::show_detached(
            ctx,
            "yuva-rename",
            if creating { "New folder" } else { "Rename" },
            Vec2::new(430.0, 120.0),
            false,
            |ui| {
                escape = ui.input(|i| i.key_pressed(egui::Key::Escape));

                ui.horizontal(|ui| {
                    let output = egui::TextEdit::singleline(&mut state.stem)
                        .desired_width(280.0)
                        .show(ui);
                    let response = output.response.clone();

                    if !state.focused_once {
                        // Focus the box and highlight the whole name, so typing
                        // replaces it and Home / End jump to either end.
                        response.request_focus();

                        let length = state.stem.chars().count();
                        let mut text_state = output.state;
                        text_state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(length),
                        )));
                        text_state.store(ui.ctx(), response.id);

                        state.focused_once = true;
                    }

                    if !state.extension.is_empty() {
                        ui.label(format!(".{}", state.extension));
                    }

                    if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        decision = Some(true);
                    }
                });

                if let Some(error) = &state.error {
                    ui.colored_label(egui::Color32::LIGHT_RED, error);
                }

                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    if ui.button(if creating { "Create" } else { "Rename" }).clicked() {
                        decision = Some(true);
                    }

                    if ui.button("Cancel").clicked() {
                        decision = Some(false);
                    }
                });
            },
        );

        if escape || closed {
            decision = Some(false);
        }

        match decision {
            Some(false) => {}
            Some(true) => match self.apply_rename(ctx, &state) {
                Ok(()) => {}
                Err(message) => {
                    state.error = Some(message);
                    self.rename = Some(state);
                }
            },
            None => self.rename = Some(state),
        }

        ctx.request_repaint();
    }

    pub(crate) fn open_in_editor(&mut self, ctx: &egui::Context, video: bool) {
        let Some(path) = self.files.get(self.current_file).cloned() else {
            return;
        };

        let editor = if video {
            self.settings.video_editor.trim().to_owned()
        } else {
            self.settings.image_editor.trim().to_owned()
        };

        if editor.is_empty() {
            self.open_settings(SettingsTab::General);
            self.set_notice(
                if video {
                    "Set a video editor in Settings first"
                } else {
                    "Set an image editor in Settings first"
                },
                NOTICE_ERROR,
            );
            ctx.request_repaint();
            return;
        }

        tracing::info!(editor = %editor, path = %path.display(), "Opening in editor");

        match std::process::Command::new(&editor).arg(&path).spawn() {
            Ok(_) => self.set_notice("Opened in editor", NOTICE_SHORT),
            Err(error) => {
                tracing::error!(editor = %editor, error = %error, "Could not start the editor");
                self.set_notice("Could not start the editor", NOTICE_ERROR);
            }
        }

        ctx.request_repaint();
    }

    /// Several files at once (folder view): images go to the image editor,
    /// videos to the video editor.
    pub(crate) fn open_paths_in_editor(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let (videos, images): (Vec<PathBuf>, Vec<PathBuf>) =
            paths.into_iter().partition(|path| video::is_video_path(path));

        for (group, video) in [(images, false), (videos, true)] {
            if group.is_empty() {
                continue;
            }

            let editor = if video {
                self.settings.video_editor.trim().to_owned()
            } else {
                self.settings.image_editor.trim().to_owned()
            };

            if editor.is_empty() {
                self.open_settings(SettingsTab::General);
                self.set_notice(
                    if video {
                        "Set a video editor in Settings first"
                    } else {
                        "Set an image editor in Settings first"
                    },
                    NOTICE_ERROR,
                );
                ctx.request_repaint();
                return;
            }

            tracing::info!(editor = %editor, count = group.len(), "Opening in editor");

            match std::process::Command::new(&editor).args(&group).spawn() {
                Ok(_) => self.set_notice("Opened in editor", NOTICE_SHORT),
                Err(error) => {
                    tracing::error!(editor = %editor, error = %error, "Could not start the editor");
                    self.set_notice("Could not start the editor", NOTICE_ERROR);
                }
            }
        }

        ctx.request_repaint();
    }

    // ----- video --------------------------------------------------------------

    /// Rotate the current image by 90 degrees and save it to the file.
    pub(crate) fn request_rotate(&mut self, ctx: &egui::Context, clockwise: bool) {
        let Some(path) = self.files.get(self.current_file).cloned() else {
            return;
        };

        self.request_rotate_paths(ctx, vec![path], clockwise);
    }

    /// Rotate several files (the folder view can pick more than one).
    pub(crate) fn request_rotate_paths(
        &mut self,
        ctx: &egui::Context,
        paths: Vec<PathBuf>,
        clockwise: bool,
    ) {
        if self.rotation.is_some() {
            return;
        }

        let supported: Vec<PathBuf> = paths
            .into_iter()
            .filter(|path| {
                matches!(
                    sniff_format(path),
                    Ok(image::ImageFormat::Jpeg | image::ImageFormat::Png)
                )
            })
            .collect();

        if supported.is_empty() {
            self.set_notice("Rotation is only saved for JPEG and PNG", NOTICE_ERROR);
            ctx.request_repaint();
            return;
        }

        tracing::info!(count = supported.len(), clockwise, "Rotating images");

        let (tx, rx) = mpsc::channel();
        let thread_paths = supported.clone();
        let thread_ctx = ctx.clone();

        std::thread::spawn(move || {
            let mut result: Result<(), String> = Ok(());

            for path in &thread_paths {
                if let Err(error) = rotate_file_on_disk(path, clockwise) {
                    result = Err(error.to_string());
                }
            }

            let _ = tx.send(result);
            thread_ctx.request_repaint();
        });

        self.rotation = Some(RotationJob {
            paths: supported,
            rx,
            started: Instant::now(),
        });
        ctx.request_repaint();
    }

    pub(crate) fn poll_rotation(&mut self, ctx: &egui::Context) {
        let Some(attempt) = self.rotation.as_ref().map(|job| job.rx.try_recv()) else {
            return;
        };

        let outcome = match attempt {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Rotation thread stopped".to_owned()),
        };

        let Some(job) = self.rotation.take() else {
            return;
        };

        match outcome {
            Ok(()) => {
                tracing::info!(count = job.paths.len(), "Rotation saved");

                for path in &job.paths {
                    self.loader.forget(path);

                    // Reload from disk if it is still the image on screen.
                    let index = self.files.iter().position(|file| file == path);

                    if let Some(index) = index {
                        if index == self.current_file && self.wanted.is_none() {
                            self.go_to(ctx, index, 1, Some("Rotated"));
                        }
                    }
                }

                if self.gallery.is_some() {
                    self.set_notice("Rotated", NOTICE_SHORT);
                }
            }
            Err(error) => {
                tracing::error!(
                    count = job.paths.len(),
                    error = %error,
                    "Could not rotate image"
                );
                self.set_notice("Could not rotate image", NOTICE_ERROR);
            }
        }

        ctx.request_repaint();
    }

    // ----- removing files ---------------------------------------------------

    /// Drop a file from the list after it was deleted or moved away, and show
    /// whatever should come next.
    pub(crate) fn remove_from_list(&mut self, ctx: &egui::Context, path: &Path) {
        self.loader.forget(path);

        let Some(index) = self.files.iter().position(|file| file == path) else {
            return;
        };

        self.files.remove(index);

        if self.files.is_empty() {
            self.clear_viewer();
            self.title_path = None;

            if let Some(dir) = path.parent() {
                self.open_empty_gallery(ctx, dir);
            }

            ctx.request_repaint();
            return;
        }

        let was_current = index == self.current_file;

        if index < self.current_file {
            self.current_file -= 1;
        }

        // Indices of an in-flight navigation may have shifted; restart it.
        if was_current || self.wanted.is_some() {
            let target = if was_current {
                index.min(self.files.len() - 1)
            } else {
                self.current_file
            };

            self.wanted = None;
            self.go_to(ctx, target, 1, None);
        }

        ctx.request_repaint();
    }

    pub(crate) fn process_pending_move(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.pending_moved_file.take() else {
            return;
        };

        // A click or key press means you are back: never leave a video frozen.
        let interacted = ctx.input(|i| {
            i.pointer.any_pressed()
                || i.events
                    .iter()
                    .any(|event| matches!(event, egui::Event::Key { pressed: true, .. }))
        });

        if interacted && self.video_resume.is_some() {
            if let Some(resume) = self.video_resume.take() {
                self.resume_video(ctx, resume);
            }

            return;
        }

        if pending.path.exists() {
            if pending.started_at.elapsed() < pending.timeout {
                self.pending_moved_file = Some(pending);
                ctx.request_repaint_after(MOVE_CHECK_INTERVAL);
            } else {
                tracing::debug!(
                    path = %pending.path.display(),
                    "Source still exists after move check; leaving image list unchanged"
                );

                // It was copied, not moved: carry on playing it.
                if let Some(resume) = self.video_resume.take() {
                    self.resume_video(ctx, resume);
                }
            }

            return;
        }

        tracing::info!(
            path = %pending.path.display(),
            "Source file no longer exists after move"
        );

        self.video_resume = None;

        self.remove_from_list(ctx, &pending.path);
    }

    /// Permanent deletes ask for confirmation first; trash is recoverable.
    pub(crate) fn request_delete(&mut self, ctx: &egui::Context, permanent: bool) {
        tracing::debug!(permanent, "Delete requested");

        let Some(path) = self.files.get(self.current_file).cloned() else {
            return;
        };

        if permanent {
            self.confirm_delete = Some(vec![path]);
            ctx.request_repaint();
        } else {
            self.delete_file(ctx, path, false);
        }
    }

    pub(crate) fn delete_file(&mut self, ctx: &egui::Context, path: PathBuf, permanent: bool) {
        // Windows won't delete a file that is still open for playback.
        let video_resume = self.release_video();

        // After playback, the file can take a moment to be released.
        let attempts = if video_resume.is_some() { 15 } else { 1 };
        let mut result: Result<(), String> = Ok(());
        let use_yile_trash = self.settings.use_yile_trash;

        for attempt in 0..attempts {
            result = if permanent {
                fs::remove_file(&path).map_err(|error| error.to_string())
            } else if use_yile_trash {
                crate::yile_link::trash_file(&path)
            } else {
                trash::delete(&path).map_err(|error| error.to_string())
            };

            if result.is_ok() {
                break;
            }

            if attempt + 1 < attempts {
                std::thread::sleep(Duration::from_millis(100));
            }
        }

        if let Err(error) = result {
            tracing::error!(
                path = %path.display(),
                permanent,
                error = %error,
                "Could not delete image"
            );
            self.set_notice("Could not delete image", NOTICE_ERROR);

            if let Some(resume) = video_resume {
                self.resume_video(ctx, resume);
            }

            ctx.request_repaint();
            return;
        }

        tracing::info!(path = %path.display(), permanent, "Image deleted");

        self.remove_from_list(ctx, &path);
    }

    pub(crate) fn open_in_new_instance(&self) {
        if let Some(path) = self.files.get(self.current_file) {
            self.open_path_in_new_instance(path);
        }
    }

    pub(crate) fn open_path_in_new_instance(&self, path: &Path) {
        match std::env::current_exe() {
            Ok(exe) => {
                tracing::info!(path = %path.display(), "Starting another Yuva instance");

                let mut command = std::process::Command::new(exe);
                command.arg(path);
                // Tile-aware: snapped to one side (or maximised), the new one opens right on top of this one.
                if self.settings.tile_spawn {
                    if let Some(place) = tile::spawn_place(self.own_hwnd, false) {
                        command.args(tile::to_args(place));
                    }
                }
                if let Err(error) = command.spawn() {
                    tracing::error!(
                        path = %path.display(),
                        error = %error,
                        "Could not start new instance"
                    );
                }
            }
            Err(error) => {
                tracing::error!(error = %error, "Could not locate executable");
            }
        }
    }

    /// "Play in Yuva" / "Add to queue": start yuva.exe with the songs; it hands them to
    /// the Yuva in Music mode (or becomes it).
    pub(crate) fn send_to_music(&self, paths: &[PathBuf], queue: bool) {
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                tracing::error!(error = %error, "Could not locate executable");
                return;
            }
        };

        let mut command = std::process::Command::new(exe);
        if queue {
            command.arg("--queue");
        }
        command.args(paths);

        match command.spawn() {
            // It usually quits at once; wait for it so nothing is left behind.
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            Err(error) => tracing::error!(error = %error, "Could not start Yuva for music"),
        }
    }

    // ----- input ------------------------------------------------------------

    pub(crate) fn show_delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(paths) = self.confirm_delete.clone() else {
            return;
        };

        let mut decision: Option<bool> = None;
        let mut escape = false;

        let closed = crate::dialog_window::show_detached(
            ctx,
            "yuva-confirm-delete",
            "Are you sure?",
            Vec2::new(380.0, 140.0),
            false,
            |ui| {
                escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
                if let [only] = paths.as_slice() {
                    if only.is_dir() {
                        ui.label(format!("Permanently delete the folder \"{}\" and everything in it?", file_name(only)));
                    } else {
                        ui.label(format!("Permanently delete \"{}\"?", file_name(only)));
                    }
                } else {
                    let folders = paths.iter().filter(|path| path.is_dir()).count();
                    let what = if folders == 0 { "files" } else { "items" };
                    ui.label(format!("Permanently delete {} {what}?", paths.len()));
                }
                ui.label("This cannot be undone.");
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    if ui.button("Delete").clicked() {
                        decision = Some(true);
                    }

                    if ui.button("Cancel").clicked() {
                        decision = Some(false);
                    }
                });
            },
        );

        if escape || closed {
            decision = Some(false);
        }

        match decision {
            Some(true) => {
                self.confirm_delete = None;

                if self.gallery.is_some() {
                    self.delete_paths(ctx, paths, true);
                } else {
                    for path in paths {
                        self.delete_file(ctx, path, true);
                    }
                }
            }
            Some(false) => {
                self.confirm_delete = None;
                ctx.request_repaint();
            }
            None => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Set as wallpaper (see wallpaper.rs)
// ---------------------------------------------------------------------------

impl Yuva {
    /// Make the picture on screen the wallpaper, of every monitor or of one.
    pub(crate) fn request_wallpaper(&mut self, ctx: &egui::Context, monitor: Option<String>) {
        let Some(path) = self.files.get(self.current_file).cloned() else {
            return;
        };

        let (tx, rx) = mpsc::channel();
        let thread_ctx = ctx.clone();

        std::thread::spawn(move || {
            let result = wallpaper::set(&path, monitor.as_deref()).map(|()| file_name(&path));
            let _ = tx.send(result);
            thread_ctx.request_repaint();
        });

        self.wallpaper_task = Some(rx);
    }

    pub(crate) fn poll_wallpaper(&mut self) {
        let Some(result) = self.wallpaper_task.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return;
        };

        self.wallpaper_task = None;

        match result {
            Ok(name) => self.set_notice(format!("Wallpaper set: {name}"), NOTICE_SHORT),
            Err(error) => {
                tracing::error!(error = %error, "Could not set the wallpaper");
                self.set_notice(error, NOTICE_ERROR);
            }
        }
    }
}

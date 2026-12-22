//! Opening files, moving between images, scanning the folder and loading.

#[allow(unused_imports)]
use super::*;

impl Yuva {
    /// Registers a primary click on `target`; true when it completes a double click (and resets, so a third click
    /// starts over instead of counting again).
    pub(crate) fn register_click(&mut self, target: usize) -> bool {
        let now = Instant::now();
        let double = matches!(
            self.last_click,
            Some((previous, at)) if previous == target && now.duration_since(at) <= Duration::from_millis(450)
        );
        self.last_click = if double { None } else { Some((target, now)) };
        double
    }

    /// Open an image from outside the current list (startup / drag-and-drop).
    pub(crate) fn open_path(&mut self, ctx: &egui::Context, path: &Path) {
        let resolved = match path.canonicalize() {
            Ok(resolved) => normalize_path(resolved),
            Err(error) => {
                tracing::error!(
                    path = %path.display(),
                    error = %error,
                    "Could not resolve image path"
                );
                self.load_error = Some(format!("Could not open {}", file_name(path)));
                self.set_notice("Could not open image", NOTICE_ERROR);
                ctx.request_repaint();
                return;
            }
        };

        // List the folder in the background while the image itself is decoded.
        let scan_path = resolved.clone();
        let (scan_tx, scan_rx) = mpsc::channel();

        let scan_ctx = ctx.clone();

        std::thread::spawn(move || {
            let _ = scan_tx.send(directory_images(&scan_path));
            // Wake the UI so the folder list is picked up even if nothing else
            // triggers a repaint.
            scan_ctx.request_repaint();
        });

        self.open_scan = Some((resolved.clone(), scan_rx));

        self.video_resume = None;
        self.gallery = None;
        self.loader.bump_epoch();
        // Re-read from disk in case the file changed since it was cached.
        self.loader.forget(&resolved);

        self.wanted = Some(Wanted {
            path: resolved.clone(),
            index: None,
            direction: 1,
            skips_left: 0,
            notice: None,
            reload: false,
            started: Instant::now(),
        });

        // Videos go to mpv, everything else to the image decoder.
        if video::is_video_path(&resolved) {
            self.start_video_wanted(ctx, &resolved);
        } else {
            self.loader.request(&resolved);
        }

        ctx.request_repaint();
    }

    pub(crate) fn go_to(
        &mut self,
        ctx: &egui::Context,
        index: usize,
        direction: isize,
        notice: Option<&'static str>,
    ) {
        let Some(path) = self.files.get(index).cloned() else {
            return;
        };

        self.notice = None;
        self.video_resume = None;
        self.loader.bump_epoch();

        self.wanted = Some(Wanted {
            path,
            index: Some(index),
            direction,
            skips_left: self.files.len(),
            notice,
            reload: false,
            started: Instant::now(),
        });

        self.request_wanted(ctx);
    }

    /// Another program (an image editor, say) saved over the picture on screen: show it as it is now, with the
    /// same zoom. A file that is still being written just fails, and the next change tries again.
    fn reload_if_changed(&mut self, ctx: &egui::Context) {
        if self.wanted.is_some() || self.gallery.is_some() || self.video_active || self.image_crop.is_some() {
            return;
        }

        let (Some(path), Some(current)) = (self.files.get(self.current_file), &self.current) else {
            return;
        };

        if self.title_path.as_ref() != Some(path) {
            return;
        }

        match FileStamp::of(path) {
            Some(stamp) if current.stamp != Some(stamp) => {}
            _ => return,
        }

        let path = path.clone();
        tracing::info!(path = %path.display(), "The picture changed on disk, reloading");
        self.loader.forget(&path);
        self.wanted = Some(Wanted {
            path,
            index: Some(self.current_file),
            direction: 1,
            skips_left: 0,
            notice: None,
            reload: true,
            started: Instant::now(),
        });
        self.request_wanted(ctx);
    }

    /// While the full image decodes, show Yile's cached thumbnail of it (if Yile has made one).
    fn load_preview(&mut self, ctx: &egui::Context, path: &Path) {
        if !self.settings.use_yile_thumbnails {
            return;
        }

        if matches!(&self.preview, Some((previous, _)) if previous == path) {
            return;
        }

        let texture = crate::yile_link::cached_thumbnail(path).map(|image| {
            ctx.load_texture("yuva-preview", image, texture_options(true))
        });

        if texture.is_some() {
            // The preview is fitted to the window like a freshly opened image.
            self.zoom_scale = None;
            self.fill = false;
            self.pan_offset = Vec2::ZERO;
        }

        self.preview = Some((path.to_path_buf(), texture));
    }

    /// Follow Yile on / off (right-click menu).
    pub(crate) fn toggle_follow(&mut self, ctx: &egui::Context) {
        if self.follow.take().is_some() {
            self.follow_error = None;
            self.set_notice("Stopped following Yile", NOTICE_SHORT);
        } else {
            match crate::follow::Follower::start(ctx) {
                Ok(follower) => {
                    self.follow = Some(follower);
                    self.set_notice("Following Yile", NOTICE_SHORT);
                }
                Err(error) => {
                    tracing::error!(error = %error, "Could not start following Yile");
                    self.set_notice("Could not follow Yile", NOTICE_ERROR);
                }
            }
        }

        ctx.request_repaint();
    }

    /// Follow Yile: show the newest thing selected there. Never takes focus; something Yuva can't show keeps the
    /// last picture and says "Not media".
    pub(crate) fn poll_follow(&mut self, ctx: &egui::Context) {
        let Some(path) = self.follow.as_ref().and_then(|follower| follower.take_latest()) else {
            return;
        };

        // Gone already (moved away meanwhile): nothing to say.
        let Ok(path) = path.canonicalize().map(normalize_path) else {
            return;
        };

        // Folders are quietly ignored (Yile doesn't send them either; older Yiles did).
        if path.is_dir() {
            return;
        }

        // Already showing it (or on the way there).
        let heading = self.wanted.as_ref().map(|wanted| &wanted.path).or_else(|| self.files.get(self.current_file));
        if self.gallery.is_none() && heading == Some(&path) {
            return;
        }

        // Documents, and videos / sound files while Settings leaves them out.
        if !supported_image(&path) {
            self.follow_error = Some(Instant::now());
            ctx.request_repaint();
            return;
        }

        self.follow_error = None;

        match self.files.iter().position(|file| file == &path).filter(|_| self.gallery.is_none()) {
            // Same folder: straight there, with the neighbours already preloaded.
            Some(index) => {
                let direction = if index >= self.current_file { 1 } else { -1 };
                self.go_to(ctx, index, direction, None);
            }
            None => self.open_path(ctx, &path),
        }
    }

    pub(crate) fn request_wanted(&mut self, ctx: &egui::Context) {
        let Some(path) = self.wanted.as_ref().map(|wanted| wanted.path.clone()) else {
            return;
        };

        if video::is_video_path(&path) {
            self.start_video_wanted(ctx, &path);
            return;
        }

        match self.loader.get(&path) {
            Some(image) => self.show_wanted(ctx, image),
            None => {
                self.loader.request(&path);
                if !self.wanted.as_ref().is_some_and(|wanted| wanted.reload) {
                    self.load_preview(ctx, &path);
                }
                ctx.request_repaint();
            }
        }
    }

    /// Index navigation is relative to where the user is *heading*, so
    /// tapping Right three times quickly lands three images ahead.
    pub(crate) fn pending_index(&self) -> usize {
        self.wanted
            .as_ref()
            .and_then(|wanted| wanted.index)
            .unwrap_or(self.current_file)
            .min(self.files.len().saturating_sub(1))
    }

    pub(crate) fn navigate(&mut self, ctx: &egui::Context, direction: isize) {
        if self.files.len() < 2 {
            tracing::debug!("Navigation ignored: fewer than two images");
            return;
        }

        let count = self.files.len();
        let base = self.pending_index();
        let target = (base as isize + direction).rem_euclid(count as isize) as usize;

        let wrapped = (direction < 0 && base == 0) || (direction > 0 && base == count - 1);

        if wrapped && !self.settings.wrap_around {
            // Stop at the ends instead of wrapping around.
            let text = if direction < 0 {
                "First image"
            } else {
                "Last image"
            };
            self.set_notice(text, NOTICE_SHORT);
            ctx.request_repaint();
            return;
        }

        let notice = if wrapped {
            Some(if direction < 0 {
                "Last image"
            } else {
                "First image"
            })
        } else {
            None
        };

        self.go_to(ctx, target, direction, notice);
    }

    /// Jump to the first image of the next / previous sibling folder, e.g.
    /// `dir/stuff1` -> `dir/stuff2`. Folders without images are skipped and
    /// there is no wrap-around.
    pub(crate) fn navigate_folder(&mut self, ctx: &egui::Context, direction: isize) {
        // Based on where we're heading, so quick repeated clicks keep going.
        let Some(base) = self
            .wanted
            .as_ref()
            .map(|wanted| wanted.path.clone())
            .or_else(|| self.files.get(self.current_file).cloned())
        else {
            return;
        };

        let Some(current_dir) = base.parent().map(Path::to_path_buf) else {
            return;
        };

        let Some(folders) = sibling_directories(&current_dir) else {
            self.set_notice("No other folders", NOTICE_SHORT);
            ctx.request_repaint();
            return;
        };

        let Some(position) = folders.iter().position(|folder| folder == &current_dir) else {
            self.set_notice("No other folders", NOTICE_SHORT);
            ctx.request_repaint();
            return;
        };

        let mut index = position as isize + direction;

        while index >= 0 && (index as usize) < folders.len() {
            if let Some(first) = first_image_in(&folders[index as usize]) {
                tracing::info!(
                    from = %current_dir.display(),
                    to = %folders[index as usize].display(),
                    "Jumping to neighbouring folder"
                );
                self.open_path(ctx, &first);
                return;
            }

            index += direction;
        }

        let text = if direction < 0 {
            "First folder"
        } else {
            "Last folder"
        };
        self.set_notice(text, NOTICE_SHORT);
        ctx.request_repaint();
    }

    pub(crate) fn jump_to_edge(&mut self, ctx: &egui::Context, last: bool) {
        let count = self.files.len();
        if count < 2 {
            return;
        }

        let target = if last { count - 1 } else { 0 };
        if target == self.pending_index() {
            return;
        }

        self.go_to(ctx, target, if last { -1 } else { 1 }, None);
    }

    pub(crate) fn poll_loader(&mut self, ctx: &egui::Context) {
        for result in self.loader.poll() {
            let is_wanted = self
                .wanted
                .as_ref()
                .is_some_and(|wanted| wanted.path == result.path);

            match result.outcome {
                LoadOutcome::Loaded(image) => {
                    if is_wanted {
                        self.show_wanted(ctx, image);
                    }
                }
                LoadOutcome::Cancelled => {
                    if is_wanted {
                        self.loader.request(&result.path);
                    }
                }
                LoadOutcome::Failed(error) => {
                    tracing::error!(
                        path = %result.path.display(),
                        error = %error,
                        "Could not decode image"
                    );

                    if is_wanted {
                        self.wanted_failed(ctx);
                    }
                }
            }
        }
    }

    pub(crate) fn wanted_failed(&mut self, ctx: &egui::Context) {
        let Some(mut wanted) = self.wanted.take() else {
            return;
        };

        match wanted.index {
            Some(index) if wanted.skips_left > 1 && self.files.len() > 1 => {
                // Skip unreadable images in the direction of travel.
                let count = self.files.len() as isize;
                let next = (index as isize + wanted.direction).rem_euclid(count) as usize;

                wanted.index = Some(next);
                wanted.path = self.files[next].clone();
                wanted.skips_left -= 1;

                self.wanted = Some(wanted);
                self.request_wanted(ctx);
            }
            _ => {
                if wanted.reload {
                    // Probably still being written; the picture stays as it was.
                    tracing::debug!(path = %wanted.path.display(), "Couldn't reload it yet");
                    return;
                }

                if wanted.index.is_none() {
                    self.load_error =
                        Some(format!("Could not open {}", file_name(&wanted.path)));
                }

                self.set_notice("Could not open image", NOTICE_ERROR);
                ctx.request_repaint();
            }
        }
    }

    pub(crate) fn show_wanted(&mut self, ctx: &egui::Context, image: Arc<DecodedImage>) {
        let Some(wanted) = self.wanted.take() else {
            return;
        };

        self.stop_video();
        self.preview = None;

        let first = Arc::clone(&image.frames[0].image);

        match &mut self.texture {
            Some(texture) => texture.set(first, texture_options(self.settings.smooth_downscaling)),
            None => {
                self.texture = Some(ctx.load_texture(
                    "yuva-image",
                    first,
                    texture_options(self.settings.smooth_downscaling),
                ));
            }
        }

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

        let frame_count = image.frames.len();

        self.title_path = Some(wanted.path.clone());

        self.current = Some(image);
        self.current_frame = 0;
        self.last_frame = Instant::now();
        self.load_error = None;

        if !wanted.reload {
            self.zoom_scale = None;
            self.fill = false;
            self.pan_offset = Vec2::ZERO;
            self.notice = wanted
                .notice
                .map(|text| (text.to_owned(), Instant::now() + NOTICE_SHORT));
        }

        tracing::info!(
            path = %wanted.path.display(),
            index = self.current_file + 1,
            total = self.files.len(),
            frame_count,
            "Showing image"
        );

        self.prefetch_neighbours(wanted.direction);
        ctx.request_repaint();
    }

    /// Decode the next and previous images in the background so stepping
    /// through a folder is instant. The direction of travel goes first.
    pub(crate) fn prefetch_neighbours(&mut self, direction: isize) {
        let count = self.files.len();
        let distance = self.settings.preload_distance as usize;

        if count < 2 || distance == 0 {
            return;
        }

        // Nearest first, the direction of travel before the other side.
        let mut order: Vec<usize> = Vec::new();

        for step in 1..=distance {
            let forward = (self.current_file + step) % count;
            let backward = (self.current_file + count - (step % count)) % count;

            let pair = if direction >= 0 {
                [forward, backward]
            } else {
                [backward, forward]
            };

            for index in pair {
                if index != self.current_file && !order.contains(&index) {
                    order.push(index);
                }
            }
        }

        for index in order {
            if !video::is_video_path(&self.files[index]) {
                let path = self.files[index].clone();
                self.loader.request(&path);
            }
        }
    }

    /// The file you see: the one whose thumbnail is up while it loads, otherwise the picture on screen. What
    /// Delete and the rest act on, so they never hit the one before it.
    pub(crate) fn shown_file(&self) -> Option<PathBuf> {
        if let (Some(wanted), Some((path, Some(_)))) = (&self.wanted, &self.preview) {
            if wanted.path == *path && !self.video_active {
                return Some(wanted.path.clone());
            }
        }

        self.files.get(self.current_file).cloned()
    }

    pub(crate) fn clear_viewer(&mut self) {
        self.stop_video();
        self.video_resume = None;
        self.texture = None;
        self.current = None;
        self.wanted = None;
        self.files.clear();
        self.current_frame = 0;
        self.current_file = 0;
        self.zoom_scale = None;
        self.fill = false;
        self.pan_offset = Vec2::ZERO;
        self.notice = None;
    }

    // ----- favorites, settings ------------------------------------------------

    pub(crate) fn take_open_scan(&mut self, path: &Path) -> Vec<PathBuf> {
        match self.open_scan.take() {
            Some((scanned, rx)) if scanned == path => match rx.try_recv() {
                Ok(files) => files,
                Err(TryRecvError::Empty) => {
                    // The image itself is ready but the folder scan is not:
                    // show the image now and fill in the list from
                    // poll_open_scan when the scan finishes.
                    self.open_scan = Some((scanned, rx));
                    vec![path.to_path_buf()]
                }
                Err(TryRecvError::Disconnected) => directory_images(path),
            },
            _ => directory_images(path),
        }
    }

    /// Finish an open-time folder scan without blocking a frame.
    pub(crate) fn poll_open_scan(&mut self, ctx: &egui::Context) {
        // Keep the receiver until the pending image/video has been committed.
        if self.wanted.is_some() {
            return;
        }

        let Some((scanned, rx)) = self.open_scan.as_ref() else {
            return;
        };

        let scanned = scanned.clone();
        let result = match rx.try_recv() {
            Ok(files) => Ok(files),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(()),
        };

        self.open_scan = None;

        let Ok(mut files) = result else {
            tracing::warn!(path = %scanned.display(), "Folder scan worker disconnected");
            return;
        };

        // You may have moved on to another image while the scan ran.
        if self.title_path.as_ref() != Some(&scanned) {
            return;
        }

        if !files.contains(&scanned) {
            files.push(scanned.clone());
            sort_files(&mut files);
        }

        self.current_file = files.iter().position(|file| file == &scanned).unwrap_or(0);
        self.files = files;
        self.prefetch_neighbours(1);
        ctx.request_repaint();
    }

    /// Rescan the current folder in the background. Called by the Refresh
    /// button, F5, and when the window regains focus (e.g. after changing files
    /// in Explorer).
    pub(crate) fn refresh_files(&mut self, ctx: &egui::Context, manual: bool) -> bool {
        if self.wanted.is_some() || self.scan_task.is_some() {
            return false;
        }

        let Some(current) = self.files.get(self.current_file).cloned() else {
            return true;
        };

        self.last_refresh = Instant::now();

        let (tx, rx) = mpsc::channel();
        let thread_ctx = ctx.clone();

        std::thread::spawn(move || {
            let _ = tx.send(directory_images(&current));
            thread_ctx.request_repaint();
        });

        self.scan_task = Some(ScanTask { rx, manual });
        true
    }

    /// Keep a watch on the folder on screen (the gallery's folder, or the
    /// current image's), and rescan it when another program changes it.
    pub(crate) fn tick_dir_watch(&mut self, ctx: &egui::Context) {
        let wanted: Option<PathBuf> = match self.gallery.as_ref() {
            Some(gallery) => Some(gallery.dir.clone()),
            None => self
                .files
                .get(self.current_file)
                .and_then(|file| file.parent())
                .map(Path::to_path_buf),
        };

        let Some(wanted) = wanted.filter(|dir| !dir.as_os_str().is_empty()) else {
            self.dir_watch = None;
            return;
        };

        if self.dir_watch.as_ref().map(|watch| watch.dir()) != Some(wanted.as_path()) {
            self.dir_watch = Some(crate::dirwatch::DirWatch::new(&wanted, ctx));
            return;
        }

        let due = self
            .dir_watch
            .as_ref()
            .is_some_and(|watch| watch.take_due(ctx));
        if !due {
            return;
        }

        // Dialogs that point at a file keep the list as it is until they close.
        if self.confirm_delete.is_some() || self.rename.is_some() {
            if let Some(watch) = self.dir_watch.as_ref() {
                watch.defer();
            }
            return;
        }

        tracing::debug!(dir = %wanted.display(), "Folder changed on disk, rescanning");
        self.relist_gallery();
        self.reload_if_changed(ctx);

        if !self.refresh_files(ctx, false) {
            // A scan or a load is busy: try again shortly.
            if let Some(watch) = self.dir_watch.as_ref() {
                watch.defer();
            }
        }
    }

    pub(crate) fn poll_scan(&mut self, ctx: &egui::Context) {
        let Some(attempt) = self.scan_task.as_ref().map(|task| task.rx.try_recv()) else {
            return;
        };

        let files = match attempt {
            Ok(files) => files,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.scan_task = None;
                return;
            }
        };

        let Some(task) = self.scan_task.take() else {
            return;
        };

        self.apply_scan(ctx, files, task.manual);
    }

    pub(crate) fn apply_scan(&mut self, ctx: &egui::Context, mut files: Vec<PathBuf>, manual: bool) {
        // You may have moved on while the scan ran; leave that alone.
        if self.wanted.is_some() {
            return;
        }

        let Some(current) = self.files.get(self.current_file).cloned() else {
            return;
        };

        let current_exists = current.exists();

        if current_exists && !files.contains(&current) {
            files.push(current.clone());
            sort_files(&mut files);
        }

        if files == self.files {
            if manual {
                self.set_notice("Folder is up to date", NOTICE_SHORT);
                ctx.request_repaint();
            }
            return;
        }

        let old_count = self.files.len();

        if current_exists {
            self.current_file = files
                .iter()
                .position(|file| file == &current)
                .unwrap_or(0);
            self.files = files;
        } else {
            // The image on screen was removed outside Yuva: show a neighbour.
            let target = self.current_file.min(files.len().saturating_sub(1));
            self.files = files;

            if self.files.is_empty() {
                self.clear_viewer();
                self.title_path = None;

                if let Some(dir) = current.parent().map(Path::to_path_buf) {
                    self.open_empty_gallery(ctx, &dir);
                }

                ctx.request_repaint();
                return;
            }

            if self.gallery.is_some() {
                // The folder view is on screen: don't start loading (or playing)
                // anything behind it. Coming back reloads what is needed.
                self.current_file = target;
                ctx.request_repaint();
                return;
            }

            self.go_to(ctx, target, 1, None);
        }

        if manual || self.files.len() != old_count {
            self.set_notice(
                format!("Folder updated: {} images", self.files.len()),
                NOTICE_SHORT,
            );
        }

        ctx.request_repaint();
    }

    // ----- rename, editors -----------------------------------------------------
}

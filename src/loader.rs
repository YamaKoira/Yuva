//! Background image loading and preloading.

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// Background loader: worker pool + small LRU cache
// ---------------------------------------------------------------------------

/// Decoder threads: half the logical cores, but between 3 and 8.
pub(crate) fn loader_thread_count() -> usize {
    std::thread::available_parallelism()
        .map(|cores| cores.get())
        .unwrap_or(4)
        .div_ceil(2)
        .clamp(3, 8)
}

pub(crate) struct Job {
    pub(crate) path: PathBuf,
    pub(crate) epoch: u64,
}

pub(crate) enum LoadOutcome {
    Loaded(Arc<DecodedImage>),
    Failed(String),
    /// The job was queued for a navigation the user has since moved past.
    Cancelled,
}

pub(crate) struct LoadResult {
    pub(crate) path: PathBuf,
    pub(crate) outcome: LoadOutcome,
}

pub(crate) struct Loader {
    pub(crate) jobs: Sender<Job>,
    pub(crate) results: Receiver<LoadResult>,
    /// Bumped on every navigation; queued jobs from older epochs are skipped,
    /// so holding an arrow key doesn't decode every image you flew past.
    pub(crate) epoch: Arc<AtomicU64>,
    pub(crate) in_flight: HashSet<PathBuf>,
    /// Forgotten while being decoded: what comes back may be the file as it was before.
    outdated: HashSet<PathBuf>,
    /// How many bytes of decoded images to keep around.
    pub(crate) budget: usize,
    /// Least recently used first.
    pub(crate) cache: Vec<(PathBuf, Arc<DecodedImage>)>,
    pub(crate) cache_bytes: usize,
}

impl Loader {
    pub(crate) fn new(ctx: &egui::Context) -> Self {
        let (job_tx, job_rx) = mpsc::channel::<Job>();
        let (result_tx, result_rx) = mpsc::channel::<LoadResult>();

        let job_rx = Arc::new(Mutex::new(job_rx));
        let epoch = Arc::new(AtomicU64::new(0));

        for n in 0..loader_thread_count() {
            let job_rx = Arc::clone(&job_rx);
            let result_tx = result_tx.clone();
            let epoch = Arc::clone(&epoch);
            let ctx = ctx.clone();

            let spawned = std::thread::Builder::new()
                .name(format!("yuva-loader-{n}"))
                .spawn(move || {
                    loop {
                        let received =
                            job_rx.lock().unwrap_or_else(|e| e.into_inner()).recv();

                        let Ok(job) = received else {
                            break;
                        };

                        let outcome = if epoch.load(Ordering::Relaxed) != job.epoch {
                            LoadOutcome::Cancelled
                        } else {
                            match std::panic::catch_unwind(
                                std::panic::AssertUnwindSafe(|| decode_frames(&job.path)),
                            ) {
                                Ok(Ok(image)) => LoadOutcome::Loaded(Arc::new(image)),
                                Ok(Err(error)) => LoadOutcome::Failed(error.to_string()),
                                Err(_) => LoadOutcome::Failed("Decoder panicked".to_owned()),
                            }
                        };

                        if result_tx
                            .send(LoadResult {
                                path: job.path,
                                outcome,
                            })
                            .is_err()
                        {
                            break;
                        }

                        ctx.request_repaint();
                    }
                });

            if let Err(error) = spawned {
                tracing::error!(error = %error, "Could not start loader thread");
            }
        }

        Self {
            jobs: job_tx,
            results: result_rx,
            epoch,
            in_flight: HashSet::new(),
            outdated: HashSet::new(),
            budget: DEFAULT_CACHE_MEGABYTES as usize * 1024 * 1024,
            cache: Vec::new(),
            cache_bytes: 0,
        }
    }

    pub(crate) fn set_budget(&mut self, bytes: usize) {
        if bytes == self.budget {
            return;
        }

        self.budget = bytes;

        while self.cache_bytes > self.budget && !self.cache.is_empty() {
            let (_, old) = self.cache.remove(0);
            self.cache_bytes = self.cache_bytes.saturating_sub(old.bytes);
        }
    }

    pub(crate) fn bump_epoch(&self) {
        self.epoch.fetch_add(1, Ordering::Relaxed);
    }

    /// Returns a cached image and marks it as recently used. Not one that has been saved over since.
    pub(crate) fn get(&mut self, path: &Path) -> Option<Arc<DecodedImage>> {
        let index = self.cache.iter().position(|(cached, _)| cached == path)?;

        if self.cache[index].1.stamp != FileStamp::of(path) {
            self.forget(path);
            return None;
        }

        let entry = self.cache.remove(index);
        let image = Arc::clone(&entry.1);
        self.cache.push(entry);
        Some(image)
    }

    /// Queue a decode unless the image is cached or already being decoded.
    pub(crate) fn request(&mut self, path: &Path) {
        if self.in_flight.contains(path)
            || self.cache.iter().any(|(cached, _)| cached == path)
        {
            return;
        }

        let job = Job {
            path: path.to_path_buf(),
            epoch: self.epoch.load(Ordering::Relaxed),
        };

        if self.jobs.send(job).is_ok() {
            self.in_flight.insert(path.to_path_buf());
        }
    }

    pub(crate) fn forget(&mut self, path: &Path) {
        if self.in_flight.contains(path) {
            self.outdated.insert(path.to_path_buf());
        }

        self.uncache(path);
    }

    fn uncache(&mut self, path: &Path) {
        if let Some(index) = self.cache.iter().position(|(cached, _)| cached == path) {
            let (_, old) = self.cache.remove(index);
            self.cache_bytes = self.cache_bytes.saturating_sub(old.bytes);
        }
    }

    pub(crate) fn insert(&mut self, path: PathBuf, image: Arc<DecodedImage>) {
        if image.bytes > self.budget {
            return;
        }

        self.uncache(&path);
        self.cache_bytes += image.bytes;
        self.cache.push((path, image));

        while self.cache_bytes > self.budget && self.cache.len() > 1 {
            let (_, old) = self.cache.remove(0);
            self.cache_bytes = self.cache_bytes.saturating_sub(old.bytes);
        }
    }

    pub(crate) fn poll(&mut self) -> Vec<LoadResult> {
        let mut finished = Vec::new();

        while let Ok(mut result) = self.results.try_recv() {
            self.in_flight.remove(&result.path);

            if self.outdated.remove(&result.path) {
                // Asked for again if it's still wanted.
                result.outcome = LoadOutcome::Cancelled;
            }

            if let LoadOutcome::Loaded(image) = &result.outcome {
                self.insert(result.path.clone(), Arc::clone(image));
            }

            finished.push(result);
        }

        finished
    }
}

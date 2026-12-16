//! Watches the folder on screen so Yuva notices files appearing, disappearing
//! or being renamed by other programs, without waiting for focus or F5.
//!
//! One non-recursive watch on one folder: Windows (ReadDirectoryChangesW) and
//! Linux (inotify) push the changes to us, so nothing is polled and an idle
//! folder costs nothing. Bursts (a copy of 500 files, a download being
//! written) are gathered and turned into a single rescan once things go
//! quiet for a moment.

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// How long the folder has to stay quiet before Yuva rescans it.
pub(crate) const SETTLE: Duration = Duration::from_millis(250);
/// A folder that never goes quiet (a long copy) still gets rescanned this often.
const MAX_WAIT: Duration = Duration::from_millis(1500);

pub(crate) struct DirWatch {
    dir: PathBuf,
    /// Dropping the watcher stops the watch.
    _watcher: Option<RecommendedWatcher>,
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    pending: AtomicBool,
    /// (first change since the last rescan, latest change)
    times: Mutex<Option<(Instant, Instant)>>,
}

impl DirWatch {
    pub(crate) fn new(dir: &Path, ctx: &eframe::egui::Context) -> Self {
        let shared = Arc::new(Shared::default());
        let thread_shared = Arc::clone(&shared);
        let ctx = ctx.clone();

        let watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
            let Ok(event) = result else {
                // The watch overflowed or broke: rescan to be safe.
                thread_shared.mark();
                ctx.request_repaint_after(SETTLE);
                return;
            };

            if matches!(event.kind, EventKind::Access(_)) {
                return;
            }

            // Yile's folder icons and the shared thumbnail cache live in
            // ".ycore" folders; their churn is not a change to the folder.
            let only_cache = !event.paths.is_empty()
                && event.paths.iter().all(|path| {
                    path.components().any(|part| crate::ycore::is_store_name(part.as_os_str()))
                });
            if only_cache {
                return;
            }

            thread_shared.mark();
            // Wake the UI (even unfocused or minimised-to-background) a little
            // after the change, when the burst has probably settled.
            ctx.request_repaint_after(SETTLE + Duration::from_millis(20));
        });

        let watcher = match watcher {
            Ok(mut watcher) => match watcher.watch(dir, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    tracing::debug!(dir = %dir.display(), "Watching folder");
                    Some(watcher)
                }
                Err(error) => {
                    tracing::warn!(dir = %dir.display(), error = %error, "Could not watch folder");
                    None
                }
            },
            Err(error) => {
                tracing::warn!(error = %error, "Could not create folder watcher");
                None
            }
        };

        Self {
            dir: dir.to_path_buf(),
            _watcher: watcher,
            shared,
        }
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// True once a change has settled (or has been going on for too long) and
    /// the folder should be read again. Clears the change.
    pub(crate) fn take_due(&self, ctx: &eframe::egui::Context) -> bool {
        if !self.shared.pending.load(Ordering::Acquire) {
            return false;
        }

        let Ok(mut times) = self.shared.times.lock() else {
            return false;
        };

        let Some((first, last)) = *times else {
            self.shared.pending.store(false, Ordering::Release);
            return false;
        };

        let now = Instant::now();
        if now.duration_since(last) >= SETTLE || now.duration_since(first) >= MAX_WAIT {
            *times = None;
            self.shared.pending.store(false, Ordering::Release);
            return true;
        }

        // Not yet: come back when it should be.
        let wait = SETTLE.saturating_sub(now.duration_since(last));
        ctx.request_repaint_after(wait + Duration::from_millis(10));
        false
    }

    /// Put a change back (the rescan couldn't start this frame).
    pub(crate) fn defer(&self) {
        self.shared.mark();
    }
}

impl Shared {
    fn mark(&self) {
        let now = Instant::now();
        if let Ok(mut times) = self.times.lock() {
            *times = Some(match *times {
                Some((first, _)) => (first, now),
                None => (now, now),
            });
        }
        self.pending.store(true, Ordering::Release);
    }
}

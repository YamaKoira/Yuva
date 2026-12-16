//! Logging setup and the debug-only window watcher.

#[allow(unused_imports)]
use super::*;

/// Windows: %LOCALAPPDATA%\Yuva\logs. Linux: $XDG_STATE_HOME/yuva/logs, which
/// is ~/.local/state/yuva/logs unless the variable says otherwise.
fn log_directory() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA").map(|path| PathBuf::from(path).join("Yuva").join("logs"))
    }

    #[cfg(not(windows))]
    {
        let state = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
            })?;

        Some(state.join("yuva").join("logs"))
    }
}

pub(crate) fn init_logging(
    debug: bool,
) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let Some(log_dir) = log_directory() else {
        eprintln!("Yuva: no place for the log files was found; logging disabled.");
        return None;
    };

    if let Err(error) = fs::create_dir_all(&log_dir) {
        eprintln!(
            "Yuva: could not create log directory {}: {error}",
            log_dir.display()
        );
        return None;
    }

    prune_old_logs(&log_dir);

    // Files are named yuva.2026-11-21.log, so they end in .log and open with
    // whatever app is set as the default for .log files.
    let file_appender = match tracing_appender::rolling::RollingFileAppender::builder()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("yuva")
        .filename_suffix("log")
        .build(&log_dir)
    {
        Ok(appender) => appender,
        Err(error) => {
            eprintln!("Yuva: could not create the log file: {error}");
            return None;
        }
    };

    let (writer, guard) = tracing_appender::non_blocking(file_appender);
    // No real paths or file names in the logs (see anonlog.rs).
    let writer = AnonWriter(writer);

    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| {
            tracing_subscriber::EnvFilter::new(if debug {
                "debug"
            } else {
                "info"
            })
        });

    if let Err(error) = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(false)
        .try_init()
    {
        eprintln!("Yuva: could not initialize logging: {error}");
        return None;
    }

    let debug_mode_label = if debug { "enabled" } else { "disabled" };

    tracing::info!(
        version = VERSION,
        debug_mode = %debug_mode_label,
        log_directory = %log_dir.display(),
        "Yuva started"
    );

    // Record Rust panics before the original panic hook handles them.
    let previous_hook = std::panic::take_hook();

    std::panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| {
                info.payload()
                    .downcast_ref::<String>()
                    .map(String::as_str)
            })
            .unwrap_or("Non-string panic payload");

        if let Some(location) = info.location() {
            tracing::error!(
                panic = %message,
                file = location.file(),
                line = location.line(),
                "Yuva panicked"
            );
        } else {
            tracing::error!(
                panic = %message,
                "Yuva panicked at an unknown location"
            );
        }

        previous_hook(info);
    }));

    Some(guard)
}

/// For the log: is this window the one that has focus, and does it have the
/// styles Windows needs for Win+Arrow snapping?
#[cfg(windows)]
pub(crate) fn log_window_state(frame: &eframe::Frame) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetForegroundWindow() -> isize;
        fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
        fn IsZoomed(hwnd: isize) -> i32;
    }

    let Ok(handle) = frame.window_handle() else {
        return;
    };

    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };

    let hwnd = handle.hwnd.get();

    // SAFETY: plain Win32 queries about a window owned by this process.
    unsafe {
        let style = GetWindowLongW(hwnd, -16) as u32; // GWL_STYLE

        tracing::debug!(
            foreground = GetForegroundWindow() == hwnd,
            maximized = IsZoomed(hwnd) != 0,
            thick_frame = style & 0x0004_0000 != 0,
            maximize_box = style & 0x0001_0000 != 0,
            minimize_box = style & 0x0002_0000 != 0,
            caption = style & 0x00C0_0000 == 0x00C0_0000,
            "Window state"
        );
    }
}

/// For the log (with --debug): every top-level window this process creates in
/// its first seconds, to find out where short-lived taskbar entries at startup
/// come from. Polls from its own thread, so it also sees windows that exist for
/// only a few milliseconds.
#[cfg(windows)]
pub(crate) fn spawn_window_watcher() {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(
            callback: unsafe extern "system" fn(isize, isize) -> i32,
            lparam: isize,
        ) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn GetClassNameW(hwnd: isize, buffer: *mut u16, max: i32) -> i32;
        fn GetWindowTextW(hwnd: isize, buffer: *mut u16, max: i32) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
    }

    struct Collected {
        pid: u32,
        found: Vec<isize>,
    }

    unsafe extern "system" fn collect(hwnd: isize, lparam: isize) -> i32 {
        // SAFETY: `lparam` is the pointer to the `Collected` passed below.
        unsafe {
            let state = &mut *(lparam as *mut Collected);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);

            if pid == state.pid {
                state.found.push(hwnd);
            }
        }

        1
    }

    fn text_of(read: impl Fn(*mut u16, i32) -> i32) -> String {
        let mut buffer = [0u16; 256];
        let length = read(buffer.as_mut_ptr(), buffer.len() as i32).max(0) as usize;
        String::from_utf16_lossy(&buffer[..length.min(buffer.len())])
    }

    let started = Instant::now();

    std::thread::spawn(move || {
        let pid = std::process::id();
        let mut known: HashSet<isize> = HashSet::new();

        while started.elapsed() < Duration::from_secs(5) {
            let mut state = Collected {
                pid,
                found: Vec::new(),
            };

            // SAFETY: plain Win32 calls; `state` outlives the call.
            unsafe {
                EnumWindows(collect, &mut state as *mut Collected as isize);
            }

            for hwnd in state.found {
                if !known.insert(hwnd) {
                    continue;
                }

                // SAFETY: queries about a window handle that may vanish at any
                // moment; the calls simply fail then.
                let (class, title, visible, extended) = unsafe {
                    (
                        text_of(|buffer, max| GetClassNameW(hwnd, buffer, max)),
                        text_of(|buffer, max| GetWindowTextW(hwnd, buffer, max)),
                        IsWindowVisible(hwnd) != 0,
                        GetWindowLongW(hwnd, -20) as u32, // GWL_EXSTYLE
                    )
                };

                tracing::debug!(
                    at_ms = started.elapsed().as_millis() as u64,
                    hwnd,
                    class = %class,
                    title = %title,
                    visible,
                    app_window = extended & 0x0004_0000 != 0,
                    tool_window = extended & 0x0000_0080 != 0,
                    "Window seen"
                );
            }

            std::thread::sleep(Duration::from_millis(4));
        }
    });
}

#[cfg(not(windows))]
pub(crate) fn spawn_window_watcher() {}

#[cfg(not(windows))]
pub(crate) fn log_window_state(_frame: &eframe::Frame) {}

/// Delete log files older than two weeks, so the folder doesn't grow forever.
pub(crate) fn prune_old_logs(directory: &Path) {
    let limit = Duration::from_secs(14 * 24 * 60 * 60);

    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();

        let is_log = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.starts_with("yuva") && (name.ends_with(".log") || name.contains(".log."))
            });

        if !is_log {
            continue;
        }

        let too_old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > limit);

        if too_old {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Passes every log line through `anonlog::anonymize` on its way to the file.
/// (tracing writes each event with one call, so lines arrive whole.)
#[derive(Clone)]
struct AnonWriter<M>(M);

struct AnonLine<W>(W);

impl<'a, M: tracing_subscriber::fmt::MakeWriter<'a>> tracing_subscriber::fmt::MakeWriter<'a> for AnonWriter<M> {
    type Writer = AnonLine<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        AnonLine(self.0.make_writer())
    }
}

impl<W: std::io::Write> std::io::Write for AnonLine<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let line = crate::anonlog::anonymize(&String::from_utf8_lossy(buf));
        self.0.write_all(line.as_bytes())?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

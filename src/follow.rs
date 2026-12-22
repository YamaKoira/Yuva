//! "Follow Yile": a Yuva window switched to it (right-click menu, this window only, never on in a new Yuva) shows
//! whatever you last select in Yile, as a preview. It never takes focus.
//!
//! The window registers in a shared folder (see [`dir`]) and listens: on Windows a file named by the process id,
//! with a named pipe `\\.\pipe\Yuva-Follow-<user>-<pid>`; on Linux a Unix socket `<pid>.sock`. Yile writes the
//! selected path there (UTF-8, nothing else) when its selection changes. Keep in step with Yile's src/yuva_follow.rs.

use eframe::egui;
use std::{
    io::Read,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
};

pub(crate) struct Follower {
    rx: Receiver<PathBuf>,
    /// The file (Windows) or socket (Linux) Yile finds this window by.
    registration: PathBuf,
    stop: Arc<AtomicBool>,
}

fn user() -> String {
    let var = if cfg!(windows) { "USERNAME" } else { "USER" };
    std::env::var(var).unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

/// Where following Yuvas register.
fn dir() -> PathBuf {
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("Yama")
            .join("Yuva")
            .join("follow")
    } else {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(format!("yuva-follow-{}", user()))
    }
}

/// A message from Yile: the path, nothing else.
fn deliver(bytes: &[u8], tx: &Sender<PathBuf>, ctx: &egui::Context) {
    let text = String::from_utf8_lossy(bytes);
    // Only the line's end: a name may start or end with a space (on Linux).
    let text = text.trim_matches(['\r', '\n', '\0']);

    if !text.is_empty() && tx.send(PathBuf::from(text)).is_ok() {
        ctx.request_repaint();
    }
}

impl Follower {
    pub(crate) fn start(ctx: &egui::Context) -> std::io::Result<Self> {
        let folder = dir();
        std::fs::create_dir_all(&folder)?;
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let registration = platform::listen(&folder, std::process::id(), tx, ctx.clone(), Arc::clone(&stop))?;
        tracing::info!(registration = %registration.display(), "Following Yile");

        Ok(Self { rx, registration, stop })
    }

    /// The newest path Yile sent since the last look (quick arrowing in Yile: only the last one counts).
    pub(crate) fn take_latest(&self) -> Option<PathBuf> {
        let mut latest = None;

        while let Ok(path) = self.rx.try_recv() {
            latest = Some(path);
        }

        latest
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wake the listening thread so it sees `stop` and ends.
        platform::wake(std::process::id(), &self.registration);
        let _ = std::fs::remove_file(&self.registration);
        tracing::info!("Stopped following Yile");
    }
}

// ---------------------------------------------------------------------------
// Windows: a registration file + a named pipe
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateNamedPipeW(
            name: *const u16,
            open_mode: u32,
            pipe_mode: u32,
            max_instances: u32,
            out_buffer: u32,
            in_buffer: u32,
            default_timeout: u32,
            attributes: *const core::ffi::c_void,
        ) -> isize;
        fn ConnectNamedPipe(pipe: isize, overlapped: *mut core::ffi::c_void) -> i32;
    }

    const ERROR_PIPE_CONNECTED: i32 = 535;
    const INVALID_HANDLE_VALUE: isize = -1;
    const PIPE_ACCESS_INBOUND: u32 = 0x0000_0001;
    const PIPE_TYPE_BYTE_WAIT_REJECT_REMOTE: u32 = 0x0000_0008;
    const PIPE_UNLIMITED_INSTANCES: u32 = 255;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn pipe_name(pid: u32) -> String {
        format!(r"\\.\pipe\Yuva-Follow-{}-{pid}", user())
    }

    fn create(name: &[u16]) -> std::io::Result<isize> {
        // SAFETY: plain Win32 call with a NUL-terminated name.
        let pipe = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_INBOUND,
                PIPE_TYPE_BYTE_WAIT_REJECT_REMOTE,
                PIPE_UNLIMITED_INSTANCES,
                0,
                64 * 1024,
                0,
                std::ptr::null(),
            )
        };

        if pipe == INVALID_HANDLE_VALUE {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(pipe)
        }
    }

    pub(super) fn listen(
        folder: &Path,
        pid: u32,
        tx: Sender<PathBuf>,
        ctx: egui::Context,
        stop: Arc<AtomicBool>,
    ) -> std::io::Result<PathBuf> {
        let name = wide(&pipe_name(pid));
        // The pipe exists before Yile can find this window (Yile forgets windows whose pipe is gone).
        let first = create(&name)?;

        let _ = std::thread::Builder::new().name("follow-pipe".to_owned()).spawn(move || {
            let mut pipe = first;

            loop {
                // SAFETY: `pipe` is a valid pipe handle; blocks until Yile connects.
                let connected = unsafe { ConnectNamedPipe(pipe, std::ptr::null_mut()) } != 0
                    || std::io::Error::last_os_error().raw_os_error() == Some(ERROR_PIPE_CONNECTED);

                // SAFETY: we own `pipe`; the File closes it when dropped.
                let mut file = unsafe { std::fs::File::from_raw_handle(pipe as _) };

                if stop.load(Ordering::Relaxed) {
                    return;
                }

                // The next one is open before this one is read, so there is always a pipe to find.
                let next = create(&name);

                if connected {
                    let tx = tx.clone();
                    let ctx = ctx.clone();
                    let _ = std::thread::Builder::new().name("follow-pipe-read".to_owned()).spawn(move || {
                        let mut bytes = Vec::new();
                        let _ = file.read_to_end(&mut bytes);
                        deliver(&bytes, &tx, &ctx);
                    });
                }

                match next {
                    Ok(handle) => pipe = handle,
                    Err(error) => {
                        tracing::error!(error = %error, "Could not open the follow pipe");
                        return;
                    }
                }
            }
        });

        let registration = folder.join(pid.to_string());
        std::fs::write(&registration, b"")?;
        Ok(registration)
    }

    pub(super) fn wake(pid: u32, _registration: &Path) {
        let _ = std::fs::OpenOptions::new().write(true).open(pipe_name(pid));
    }
}

// ---------------------------------------------------------------------------
// Linux and others: a Unix socket
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;

    pub(super) fn listen(
        folder: &Path,
        pid: u32,
        tx: Sender<PathBuf>,
        ctx: egui::Context,
        stop: Arc<AtomicBool>,
    ) -> std::io::Result<PathBuf> {
        let path = folder.join(format!("{pid}.sock"));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;

        let _ = std::thread::Builder::new().name("follow-socket".to_owned()).spawn(move || {
            for stream in listener.incoming() {
                if stop.load(Ordering::Relaxed) {
                    return;
                }

                let Ok(mut stream) = stream else { continue };
                let mut bytes = Vec::new();
                let _ = stream.read_to_end(&mut bytes);
                deliver(&bytes, &tx, &ctx);
            }
        });

        Ok(path)
    }

    pub(super) fn wake(_pid: u32, registration: &Path) {
        let _ = UnixStream::connect(registration);
    }
}

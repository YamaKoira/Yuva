//! One music player: sound files go to the Yuva that is already in Music mode.
//!
//! Pictures and videos still open a new Yuva every time. A yuva.exe started
//! with sound files first looks for a running music Yuva and, if there is one,
//! hands the songs over and quits before it opens a window. Otherwise it
//! becomes the music Yuva itself and listens for the next ones.
//!
//! Windows: a named mutex says "a music Yuva exists (or is starting)", and a
//! named pipe carries the songs. Linux: a Unix socket does both.
//!
//! The message is plain text: "play" or "queue" on the first line, then one
//! full path per line.

use std::{
    io::{Read, Write},
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Message {
    /// Add to the end of the queue instead of playing now.
    pub(crate) queue: bool,
    pub(crate) paths: Vec<PathBuf>,
}

impl Message {
    fn encode(&self) -> Vec<u8> {
        let mut text = String::from(if self.queue { "queue" } else { "play" });

        for path in &self.paths {
            text.push('\n');
            text.push_str(&path.to_string_lossy());
        }

        text.into_bytes()
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let text = String::from_utf8_lossy(bytes);
        let mut lines = text.lines();
        let queue = match lines.next()?.trim() {
            "queue" => true,
            "play" => false,
            _ => return None,
        };
        let paths: Vec<PathBuf> = lines.filter(|line| !line.trim().is_empty()).map(PathBuf::from).collect();

        (!paths.is_empty()).then_some(Self { queue, paths })
    }
}

/// What happened at start-up.
pub(crate) enum Start {
    /// The songs went to the music Yuva that was already running: quit.
    Handed,
    /// This Yuva is the music one. Every set of songs (its own first) comes through the receiver.
    Music(Receiver<Message>),
}

/// Make the paths whole (a relative path means nothing to another process).
fn absolute(message: Message) -> Message {
    Message {
        queue: message.queue,
        paths: message
            .paths
            .into_iter()
            .map(|path| std::path::absolute(&path).unwrap_or(path))
            .collect(),
    }
}

/// Hand the songs to the running music Yuva, or become it.
pub(crate) fn start(message: Message) -> Start {
    let message = absolute(message);
    let (sender, receiver) = mpsc::channel();

    match platform::claim() {
        // Nobody else: this Yuva is the music one.
        Ok(listener) => {
            let _ = sender.send(message);
            platform::listen(listener, sender);
            Start::Music(receiver)
        }
        // Another one is there (or starting up): send the songs, waiting for it a little.
        Err(()) => {
            let bytes = message.encode();
            let deadline = Instant::now() + Duration::from_secs(6);

            loop {
                match platform::send(&bytes) {
                    Ok(()) => {
                        tracing::info!(songs = message.paths.len(), "Handed the songs to the music Yuva");
                        return Start::Handed;
                    }
                    Err(error) if Instant::now() < deadline => {
                        tracing::debug!(error = %error, "Music Yuva not ready yet");
                        std::thread::sleep(Duration::from_millis(50));

                        // It may have just closed: then take over.
                        if let Ok(listener) = platform::claim() {
                            let _ = sender.send(message);
                            platform::listen(listener, sender);
                            return Start::Music(receiver);
                        }
                    }
                    Err(error) => {
                        tracing::warn!(error = %error, "Could not reach the music Yuva; playing here");
                        let _ = sender.send(message);
                        return Start::Music(receiver);
                    }
                }
            }
        }
    }
}

fn deliver(bytes: &[u8], sender: &Sender<Message>) -> bool {
    match Message::decode(bytes) {
        Some(message) => sender.send(message).is_ok(),
        None => true,
    }
}

// ---------------------------------------------------------------------------
// Windows: named mutex + named pipe
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::io::FromRawHandle;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMutexW(attributes: *const core::ffi::c_void, initial_owner: i32, name: *const u16) -> isize;
        fn CloseHandle(handle: isize) -> i32;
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

    const ERROR_ALREADY_EXISTS: i32 = 183;
    const ERROR_PIPE_CONNECTED: i32 = 535;
    const INVALID_HANDLE_VALUE: isize = -1;
    const PIPE_ACCESS_INBOUND: u32 = 0x0000_0001;
    const PIPE_TYPE_BYTE_WAIT_REJECT_REMOTE: u32 = 0x0000_0008;
    const PIPE_UNLIMITED_INSTANCES: u32 = 255;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn user() -> String {
        std::env::var("USERNAME")
            .unwrap_or_default()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect()
    }

    fn pipe_name() -> String {
        format!(r"\\.\pipe\Yuva-Music-{}", user())
    }

    /// Owns the mutex for as long as this Yuva runs (the handle is never closed).
    pub(super) struct Listener;

    pub(super) fn claim() -> Result<Listener, ()> {
        let name = wide(&format!("Local\\Yuva-Music-{}", user()));

        // SAFETY: plain Win32 call with a NUL-terminated name.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        let error = std::io::Error::last_os_error().raw_os_error();

        if handle == 0 {
            // Can't tell: rather play here than lose the songs.
            return Ok(Listener);
        }

        if error == Some(ERROR_ALREADY_EXISTS) {
            // SAFETY: the handle came from CreateMutexW above.
            unsafe { CloseHandle(handle) };
            return Err(());
        }

        // Kept open on purpose: the mutex lives as long as this process.
        Ok(Listener)
    }

    pub(super) fn listen(_listener: Listener, sender: Sender<Message>) {
        let _ = std::thread::Builder::new().name("music-pipe".to_owned()).spawn(move || {
            let name = wide(&pipe_name());

            loop {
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
                    tracing::error!(error = %std::io::Error::last_os_error(), "Could not open the music pipe");
                    return;
                }

                // SAFETY: `pipe` is a valid pipe handle; blocks until a yuva.exe connects.
                let connected = unsafe { ConnectNamedPipe(pipe, std::ptr::null_mut()) } != 0
                    || std::io::Error::last_os_error().raw_os_error() == Some(ERROR_PIPE_CONNECTED);

                // SAFETY: we own `pipe`; the File closes it when dropped.
                let mut file = unsafe { std::fs::File::from_raw_handle(pipe as _) };

                if !connected {
                    continue;
                }

                // Read on another thread, so the next pipe is open again at once.
                let sender = sender.clone();
                let _ = std::thread::Builder::new().name("music-pipe-read".to_owned()).spawn(move || {
                    let mut bytes = Vec::new();
                    let _ = file.read_to_end(&mut bytes);
                    deliver(&bytes, &sender);
                });
            }
        });
    }

    pub(super) fn send(bytes: &[u8]) -> std::io::Result<()> {
        let mut pipe = std::fs::OpenOptions::new().write(true).open(pipe_name())?;
        pipe.write_all(bytes)?;
        pipe.flush()
    }
}

// ---------------------------------------------------------------------------
// Linux and others: a Unix socket
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::unix::net::{UnixListener, UnixStream};

    fn socket_path() -> PathBuf {
        let folder = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let user = std::env::var("USER").unwrap_or_default();
        folder.join(format!("yuva-music-{user}.sock"))
    }

    pub(super) type Listener = UnixListener;

    pub(super) fn claim() -> Result<Listener, ()> {
        let path = socket_path();

        match UnixListener::bind(&path) {
            Ok(listener) => Ok(listener),
            Err(_) => {
                // A socket file left by a Yuva that crashed: nobody answers it.
                if UnixStream::connect(&path).is_err() {
                    let _ = std::fs::remove_file(&path);
                    return UnixListener::bind(&path).map_err(|_| ());
                }

                Err(())
            }
        }
    }

    pub(super) fn listen(listener: Listener, sender: Sender<Message>) {
        let _ = std::thread::Builder::new().name("music-socket".to_owned()).spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut bytes = Vec::new();
                let _ = stream.read_to_end(&mut bytes);

                if !deliver(&bytes, &sender) {
                    return;
                }
            }
        });
    }

    pub(super) fn send(bytes: &[u8]) -> std::io::Result<()> {
        let mut stream = UnixStream::connect(socket_path())?;
        stream.write_all(bytes)?;
        stream.shutdown(std::net::Shutdown::Write)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_round_trip() {
        let message = Message { queue: true, paths: vec![PathBuf::from("/a/b c.mp3"), PathBuf::from("/d.flac")] };
        assert_eq!(Message::decode(&message.encode()), Some(message));
        assert_eq!(Message::decode(b"play\n"), None);
        assert_eq!(Message::decode(b"nonsense\n/x.mp3"), None);
    }
}

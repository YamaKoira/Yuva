//! The Editor window: cut a clip out of the video on screen with Yut, a
//! separate command line tool (https://github.com/YamaKoira/Yut).
//!
//! The start and end are chosen on the video seek bar (drag the two handles,
//! or press [ and ] at the playhead). The options and the progress live in a
//! floating window. Yuva does not contain Yut: it runs the `yut` program you
//! point it at in Settings (or find on PATH / next to yuva.exe).

#[allow(unused_imports)]
use super::*;

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Instant;

/// The shortest clip the handles can make, in seconds.
const MIN_CLIP: f64 = 0.05;
/// Lines of Yut output kept for the window.
const MAX_LOG_LINES: usize = 200;

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub(crate) enum EditFormat {
    #[default]
    Same,
    Mp4,
    Mov,
    Mkv,
    Webm,
    Opus,
    Flac,
    Mp3,
    M4a,
    Ogg,
    Wav,
}

impl EditFormat {
    const ALL: [EditFormat; 11] = [
        EditFormat::Same,
        EditFormat::Mp4,
        EditFormat::Mov,
        EditFormat::Mkv,
        EditFormat::Webm,
        EditFormat::Opus,
        EditFormat::Flac,
        EditFormat::Mp3,
        EditFormat::M4a,
        EditFormat::Ogg,
        EditFormat::Wav,
    ];

    /// The word Yut expects (None: keep the video's own format).
    fn arg(self) -> Option<&'static str> {
        match self {
            EditFormat::Same => None,
            EditFormat::Mp4 => Some("mp4"),
            EditFormat::Mov => Some("mov"),
            EditFormat::Mkv => Some("mkv"),
            EditFormat::Webm => Some("webm"),
            EditFormat::Opus => Some("opus"),
            EditFormat::Flac => Some("flac"),
            EditFormat::Mp3 => Some("mp3"),
            EditFormat::M4a => Some("m4a"),
            EditFormat::Ogg => Some("ogg"),
            EditFormat::Wav => Some("wav"),
        }
    }

    fn label(self) -> &'static str {
        match self {
            EditFormat::Same => "Same as the video",
            EditFormat::Mp4 => "mp4",
            EditFormat::Mov => "mov",
            EditFormat::Mkv => "mkv",
            EditFormat::Webm => "webm",
            EditFormat::Opus => "opus (audio only)",
            EditFormat::Flac => "flac (audio only)",
            EditFormat::Mp3 => "mp3 (audio only)",
            EditFormat::M4a => "m4a (audio only)",
            EditFormat::Ogg => "ogg (audio only)",
            EditFormat::Wav => "wav (audio only)",
        }
    }

    /// H.265 only works with mp4, mov and mkv.
    fn allows_h265(self) -> bool {
        matches!(
            self,
            EditFormat::Same | EditFormat::Mp4 | EditFormat::Mov | EditFormat::Mkv
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub(crate) enum EditRemove {
    #[default]
    Keep,
    Trash,
    Delete,
}

/// The Editor's options, remembered between runs (kept in Settings).
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct EditorOptions {
    pub(crate) format: EditFormat,
    pub(crate) h265: bool,
    pub(crate) dc: bool,
    pub(crate) new_folder: bool,
    pub(crate) open_when_done: bool,
    pub(crate) remove: EditRemove,
    pub(crate) preview: bool,
    /// Put the finished file on the clipboard (the Discord copy with dc).
    pub(crate) copy_result: bool,
    /// Copy the audio as it is (Yut's `ac`) instead of re-encoding it.
    pub(crate) audio_copy: bool,
}

impl Default for EditorOptions {
    fn default() -> Self {
        Self {
            format: EditFormat::Same,
            h265: false,
            dc: false,
            new_folder: false,
            open_when_done: false,
            remove: EditRemove::Keep,
            preview: false,
            copy_result: true,
            audio_copy: true,
        }
    }
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

enum JobEvent {
    /// An ordinary line of Yut output.
    Line(String),
    /// An ffmpeg progress line, with the time it has reached in seconds.
    Stats { text: String, seconds: Option<f64> },
    Finished(Result<(), String>),
}

struct EditorJob {
    rx: Receiver<JobEvent>,
    pid: Arc<AtomicU32>,
    cancelled: Arc<AtomicBool>,
    source: PathBuf,
    remove: EditRemove,
    copy: bool,
    /// Length of the clip being cut, in seconds.
    length: f64,
    /// How far ffmpeg has got in the current pass, in seconds.
    progress: f64,
    stats: String,
    log: Vec<String>,
    created: Option<PathBuf>,
    /// None while running.
    done: Option<Result<(), String>>,
    started: Instant,
}

impl EditorJob {
    fn push_log(&mut self, text: String) {
        if self.log.len() >= MAX_LOG_LINES {
            self.log.remove(0);
        }

        self.log.push(text);
    }

    fn running(&self) -> bool {
        self.done.is_none()
    }
}

pub(crate) struct EditorState {
    pub(crate) open: bool,
    /// The clip, in seconds. Both are set from the seek bar handles.
    pub(crate) start: Option<f64>,
    pub(crate) end: Option<f64>,
    /// The file the range belongs to.
    for_path: Option<PathBuf>,
    start_text: String,
    end_text: String,
    time_error: Option<String>,
    format: EditFormat,
    h265: bool,
    dc: bool,
    new_folder: bool,
    open_when_done: bool,
    remove: EditRemove,
    /// Loop the selection while the window is open.
    preview: bool,
    copy_result: bool,
    audio_copy: bool,
    /// Leave the sound out (Yut's `m`). Not remembered: muting is the odd case, so it starts unticked every
    /// time the Editor opens.
    pub(crate) mute: bool,
    /// "Crop the video": the box on the video is shown and passed to Yut.
    /// Not remembered, so every session starts without cropping.
    pub(crate) crop_enabled: bool,
    /// The crop box (made once the video's size is known).
    pub(crate) crop: Option<CropBox>,
    /// A clipboard copy in progress: (file name, result).
    copy_task: Option<(String, Receiver<Result<(), String>>)>,
    /// When the loop preview last jumped back to the start.
    last_loop_seek: Option<Instant>,
    job: Option<EditorJob>,
}

impl Default for EditorState {
    fn default() -> Self {
        Self {
            open: false,
            start: None,
            end: None,
            for_path: None,
            start_text: String::new(),
            end_text: String::new(),
            time_error: None,
            format: EditFormat::Same,
            h265: false,
            dc: false,
            new_folder: false,
            open_when_done: false,
            remove: EditRemove::Keep,
            preview: false,
            copy_result: true,
            audio_copy: true,
            mute: false,
            crop_enabled: false,
            crop: None,
            copy_task: None,
            last_loop_seek: None,
            job: None,
        }
    }
}

impl EditorState {
    /// Start with the options saved last time.
    pub(crate) fn from_options(options: &EditorOptions) -> Self {
        Self {
            format: options.format,
            h265: options.h265,
            dc: options.dc,
            new_folder: options.new_folder,
            open_when_done: options.open_when_done,
            remove: options.remove,
            preview: options.preview,
            copy_result: options.copy_result,
            audio_copy: options.audio_copy,
            ..Self::default()
        }
    }

    /// What gets saved. Deleting for good is never remembered, so a new
    /// session can't start with it switched on.
    fn options(&self) -> EditorOptions {
        EditorOptions {
            format: self.format,
            h265: self.h265,
            dc: self.dc,
            new_folder: self.new_folder,
            open_when_done: self.open_when_done,
            remove: if self.remove == EditRemove::Delete {
                EditRemove::Keep
            } else {
                self.remove
            },
            preview: self.preview,
            copy_result: self.copy_result,
            audio_copy: self.audio_copy,
        }
    }

    /// The crop that will be used, if any (off, or a box over the whole video: none).
    fn active_crop(&self) -> Option<&CropBox> {
        self.crop.as_ref().filter(|crop| self.crop_enabled && !crop.is_full())
    }

    /// Move the start; it can't pass the end.
    pub(crate) fn set_start(&mut self, seconds: f64) {
        let mut start = seconds.max(0.0);

        if let Some(end) = self.end {
            start = start.min((end - MIN_CLIP).max(0.0));
        }

        self.start = Some(start);
        self.time_error = None;
    }

    /// Move the end; it can't pass the start.
    pub(crate) fn set_end(&mut self, seconds: f64) {
        let mut end = seconds.max(0.0);

        if let Some(start) = self.start {
            end = end.max(start + MIN_CLIP);
        }

        self.end = Some(end);
        self.time_error = None;
    }

    /// The arguments for `yut`. Removing the original (d / dd) is left out on
    /// purpose: Yuva does that itself after a successful cut, because it has
    /// the video open.
    fn args(&self, input: &Path) -> Result<Vec<String>, String> {
        let (Some(start), Some(end)) = (self.start, self.end) else {
            return Err("Set a start and an end first".to_owned());
        };

        if end < start + MIN_CLIP {
            return Err("The end must come after the start".to_owned());
        }

        let mut args = vec![
            input.to_string_lossy().into_owned(),
            clip_time(start),
            clip_time(end),
        ];

        if self.dc {
            args.push("dc".to_owned());
        }

        if self.new_folder {
            args.push("n".to_owned());
        }

        if self.open_when_done {
            args.push("o".to_owned());
        }

        if let Some(format) = self.format.arg() {
            args.push(format.to_owned());
        }

        if self.h265 && self.format.allows_h265() {
            args.push("h265".to_owned());
        }

        let audio_only = matches!(
            self.format,
            EditFormat::Opus | EditFormat::Flac | EditFormat::Mp3 | EditFormat::M4a | EditFormat::Ogg | EditFormat::Wav
        );

        if let Some(crop) = self.active_crop().filter(|_| !audio_only) {
            args.push("c".to_owned());
            args.push(crop.yut_arg());
        }

        // Muting wins over copying the audio (there's none left to copy); an audio-only format can't be muted.
        if self.mute && !audio_only {
            args.push("m".to_owned());
        } else if self.audio_copy {
            args.push("ac".to_owned());
        }

        Ok(args)
    }

    /// What the command looks like, for the window.
    fn command_line(&self, input: &Path) -> String {
        match self.args(input) {
            Ok(args) => {
                let name = input
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mut text = format!("yut \"{name}\"");

                for arg in args.iter().skip(1) {
                    text.push(' ');
                    text.push_str(arg);
                }

                text
            }
            Err(_) => "yut ...".to_owned(),
        }
    }
}

// ---------------------------------------------------------------------------
// Times
// ---------------------------------------------------------------------------

/// `0:36.500`, or `1:23:45.000` for long videos (Yut reads both).
fn clip_time(seconds: f64) -> String {
    let total_ms = (seconds.max(0.0) * 1000.0).round() as u64;
    let hours = total_ms / 3_600_000;
    let minutes = (total_ms / 60_000) % 60;
    let secs = (total_ms % 60_000) as f64 / 1000.0;

    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:06.3}")
    } else {
        format!("{minutes}:{secs:06.3}")
    }
}

/// Reads times the way Yut does: `036` = 0:36, `1036` = 10:36, `12345` =
/// 1:23:45, `036.5`, `10:36`, `1:23.5`. Seconds or minutes of 60 and up are
/// microwave time.
fn parse_time(text: &str) -> Result<f64, String> {
    let text = text.trim();
    let bad = || format!("\"{text}\" is not a valid time");
    let microwave = || "Microwave time. Seconds and minutes stop at 59.".to_owned();

    if text.is_empty() {
        return Err("Type a time like 1:23.5 or 123".to_owned());
    }

    if text.contains(':') {
        let parts: Vec<&str> = text.split(':').collect();

        if parts.len() > 3 {
            return Err(bad());
        }

        let secs: f64 = parts[parts.len() - 1].parse().map_err(|_| bad())?;
        let mins: u64 = parts[parts.len() - 2].parse().map_err(|_| bad())?;
        let hours: u64 = if parts.len() == 3 {
            parts[0].parse().map_err(|_| bad())?
        } else {
            0
        };

        if !(0.0..60.0).contains(&secs) || mins >= 60 {
            return Err(microwave());
        }

        return Ok((hours * 3600 + mins * 60) as f64 + secs);
    }

    let (int_part, frac_part) = match text.split_once('.') {
        Some((int_part, frac_part)) => (int_part, Some(frac_part)),
        None => (text, None),
    };

    if int_part.is_empty() || int_part.len() > 6 || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }

    let (rest, ss) = if int_part.len() <= 2 {
        ("", int_part)
    } else {
        int_part.split_at(int_part.len() - 2)
    };

    let (hh, mm) = match rest.len() {
        0 => ("", ""),
        1 | 2 => ("", rest),
        _ => rest.split_at(rest.len() - 2),
    };

    let number = |digits: &str| -> Result<u64, String> {
        if digits.is_empty() {
            Ok(0)
        } else {
            digits.parse().map_err(|_| bad())
        }
    };

    let (ss, mm, hh) = (number(ss)?, number(mm)?, number(hh)?);

    if ss >= 60 || mm >= 60 {
        return Err(microwave());
    }

    let mut total = (hh * 3600 + mm * 60 + ss) as f64;

    if let Some(fraction) = frac_part {
        if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }

        total += format!("0.{fraction}").parse::<f64>().map_err(|_| bad())?;
    }

    Ok(total)
}

// ---------------------------------------------------------------------------
// Finding Yut
// ---------------------------------------------------------------------------

fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;

    for folder in std::env::split_paths(&paths) {
        let candidate = folder.join(name);

        if candidate.is_file() {
            return Some(candidate);
        }

        #[cfg(windows)]
        {
            if Path::new(name).extension().is_none() {
                let with_exe = folder.join(format!("{name}.exe"));

                if with_exe.is_file() {
                    return Some(with_exe);
                }
            }
        }
    }

    None
}

/// Where Yut is: the configured path, else next to yuva, else on PATH.
pub(crate) fn locate_yut(configured: &str) -> Option<PathBuf> {
    let configured = configured.trim();

    if !configured.is_empty() {
        let path = PathBuf::from(configured);

        if path.is_file() {
            return Some(path);
        }

        // A bare program name is looked up on PATH.
        if !configured.contains(['/', '\\']) {
            return find_on_path(configured);
        }

        return None;
    }

    let name = if cfg!(windows) { "yut.exe" } else { "yut" };

    if let Ok(exe) = std::env::current_exe() {
        if let Some(folder) = exe.parent() {
            let local = folder.join(name);

            if local.is_file() {
                return Some(local);
            }
        }
    }

    find_on_path(name)
}

/// The folder ffmpeg is in, if we know one (Yut finds ffmpeg on PATH, so this
/// folder is put in front of PATH for it).
fn ffmpeg_folder(configured: &str) -> Option<PathBuf> {
    let found = find_ffmpeg(configured);

    Path::new(&found)
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
}

// ---------------------------------------------------------------------------
// Running Yut
// ---------------------------------------------------------------------------

/// ffmpeg prints `time=00:00:12.34` while it works.
fn stats_time(text: &str) -> Option<f64> {
    let rest = text.split("time=").nth(1)?;
    let token = rest.split_whitespace().next()?;
    let mut total = 0.0;

    for part in token.split(':') {
        total = total * 60.0 + part.parse::<f64>().ok()?;
    }

    Some(total)
}

fn send_line(tx: &Sender<JobEvent>, text: &str) {
    let text = text.trim();

    if text.is_empty() {
        return;
    }

    let is_stats = text.contains("time=") && (text.contains("bitrate=") || text.contains("speed="));

    let event = if is_stats {
        JobEvent::Stats {
            text: text.to_owned(),
            seconds: stats_time(text),
        }
    } else {
        JobEvent::Line(text.to_owned())
    };

    let _ = tx.send(event);
}

/// Reads lines from a pipe. ffmpeg ends its progress lines with a carriage
/// return, so both \r and \n end a line.
fn read_output<R: Read>(mut reader: R, tx: Sender<JobEvent>, ctx: egui::Context) {
    let mut chunk = [0u8; 4096];
    let mut line: Vec<u8> = Vec::new();

    loop {
        let count = match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(count) => count,
        };

        for &byte in &chunk[..count] {
            if byte == b'\r' || byte == b'\n' {
                if !line.is_empty() {
                    send_line(&tx, &String::from_utf8_lossy(&line));
                    line.clear();
                }
            } else {
                line.push(byte);
            }
        }

        ctx.request_repaint();
    }

    if !line.is_empty() {
        send_line(&tx, &String::from_utf8_lossy(&line));
    }
}

fn kill_process_tree(pid: u32) {
    if pid == 0 {
        return;
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        // /T: the whole tree, so ffmpeg goes down with Yut.
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(0x0800_0000)
            .spawn();
    }

    #[cfg(unix)]
    {
        // Yut was started as its own process group, so this reaches ffmpeg too.
        let _ = Command::new("kill")
            .args(["-TERM", "--", &format!("-{pid}")])
            .spawn();
    }
}

fn run_yut(
    program: PathBuf,
    args: Vec<String>,
    ffmpeg_dir: Option<PathBuf>,
    pid: Arc<AtomicU32>,
    cancelled: Arc<AtomicBool>,
    tx: Sender<JobEvent>,
    ctx: egui::Context,
) {
    let mut command = Command::new(&program);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(folder) = ffmpeg_dir {
        let mut paths = vec![folder];

        if let Some(existing) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&existing));
        }

        if let Ok(joined) = std::env::join_paths(paths) {
            command.env("PATH", joined);
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        // CREATE_NO_WINDOW: no console window flashing up.
        command.creation_flags(0x0800_0000);
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;

        command.process_group(0);
    }

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = tx.send(JobEvent::Finished(Err(format!(
                "Could not start Yut: {error}"
            ))));
            ctx.request_repaint();
            return;
        }
    };

    pid.store(child.id(), Ordering::Relaxed);

    let mut readers = Vec::new();

    if let Some(stdout) = child.stdout.take() {
        let (tx, ctx) = (tx.clone(), ctx.clone());
        readers.push(std::thread::spawn(move || read_output(stdout, tx, ctx)));
    }

    if let Some(stderr) = child.stderr.take() {
        let (tx, ctx) = (tx.clone(), ctx.clone());
        readers.push(std::thread::spawn(move || read_output(stderr, tx, ctx)));
    }

    let status = child.wait();

    for reader in readers {
        let _ = reader.join();
    }

    pid.store(0, Ordering::Relaxed);

    let result = if cancelled.load(Ordering::Relaxed) {
        Err("Cancelled".to_owned())
    } else {
        match status {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!("Yut failed ({status})")),
            Err(error) => Err(error.to_string()),
        }
    };

    let _ = tx.send(JobEvent::Finished(result));
    ctx.request_repaint();
}

// ---------------------------------------------------------------------------
// The clipboard
// ---------------------------------------------------------------------------

/// Put the file on the clipboard like Ctrl+C in Explorer, so it can be pasted
/// into a chat or a folder.
#[cfg(windows)]
fn copy_file_to_clipboard(path: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;

    // Inside PowerShell single quotes every kind of single quote (the curly
    // ones too) is doubled.
    let mut literal = String::new();

    for character in path.to_string_lossy().chars() {
        literal.push(character);

        if matches!(character, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            literal.push(character);
        }
    }

    let status = Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("Set-Clipboard -LiteralPath '{literal}'"),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .status()
        .map_err(|error| format!("Could not run PowerShell: {error}"))?;

    if status.success() {
        Ok(())
    } else {
        Err("PowerShell could not copy the file".to_owned())
    }
}

/// Best effort on Linux: hand a file:// link to wl-copy (Wayland) or xclip.
#[cfg(not(windows))]
fn copy_file_to_clipboard(path: &Path) -> Result<(), String> {
    use std::io::Write;

    let mut uri = String::from("file://");

    for byte in path.to_string_lossy().bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~/".contains(&byte) {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }

    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let program = if wayland { "wl-copy" } else { "xclip" };
    let mut command = Command::new(program);

    if wayland {
        command.args(["--type", "text/uri-list"]);
    } else {
        command.args(["-selection", "clipboard", "-t", "text/uri-list"]);
    }

    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Could not run {program}: {error}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(format!("{uri}\r\n").as_bytes())
            .map_err(|error| error.to_string())?;
    }

    // The program keeps serving the clipboard in the background.
    std::thread::spawn(move || {
        let _ = child.wait();
    });

    Ok(())
}

// ---------------------------------------------------------------------------
// The window
// ---------------------------------------------------------------------------

/// One start / end field. Returns the parsed time when you leave the field.
fn time_field(
    ui: &mut egui::Ui,
    text: &mut String,
    value: Option<f64>,
) -> Option<Result<f64, String>> {
    let response = ui.add(
        egui::TextEdit::singleline(text)
            .desired_width(110.0)
            .font(egui::TextStyle::Monospace),
    );

    let outcome = response.lost_focus().then(|| parse_time(text));

    // Not being typed in: follow the handles and the [ ] keys.
    if !response.has_focus() {
        *text = value.map(clip_time).unwrap_or_default();
    }

    outcome
}

impl Yuva {
    /// Show or hide the Editor window (needs Allow Yut and a video).
    pub(crate) fn toggle_editor(&mut self, ctx: &egui::Context) {
        if !self.settings.yut_enabled || !self.video_active {
            return;
        }

        self.editor.open = !self.editor.open;
        ctx.request_repaint();
    }

    /// [ and ]: take the start or the end from the playhead.
    pub(crate) fn editor_mark(&mut self, start: bool) {
        let Some(position) = self
            .video
            .as_ref()
            .filter(|_| self.video_active)
            .and_then(|video| video.position())
        else {
            return;
        };

        if start {
            self.editor.set_start(position);
        } else {
            self.editor.set_end(position);
        }
    }

    /// Loops the selection while previewing.
    pub(crate) fn update_editor(&mut self) {
        if !self.editor.open || !self.editor.preview || !self.video_active {
            return;
        }

        // While a handle or the seek bar is held, the video follows the
        // mouse; looping then would fight it and flash frames.
        if self.video_scrubbing {
            return;
        }

        let (Some(start), Some(end)) = (self.editor.start, self.editor.end) else {
            return;
        };

        let Some(video) = self.video.as_ref() else {
            return;
        };

        // Only loop while playing: a paused frame stays where you put it.
        if video.paused() {
            return;
        }

        if !video.position().is_some_and(|position| position >= end) {
            return;
        }

        // A seek takes a moment to show up in the position: don't repeat it.
        if self
            .editor
            .last_loop_seek
            .is_some_and(|at| at.elapsed() < Duration::from_millis(300))
        {
            return;
        }

        video.seek_to(start);
        self.editor.last_loop_seek = Some(Instant::now());
    }

    /// Copy a file to the clipboard without holding up the window.
    fn start_clipboard_copy(&mut self, ctx: &egui::Context, path: PathBuf) {
        let name = file_name(&path);
        let (tx, rx) = mpsc::channel();
        let thread_ctx = ctx.clone();

        std::thread::spawn(move || {
            let _ = tx.send(copy_file_to_clipboard(&path));
            thread_ctx.request_repaint();
        });

        self.editor.copy_task = Some((name, rx));
    }

    fn start_editor_job(&mut self, ctx: &egui::Context) {
        if self.editor.job.as_ref().is_some_and(|job| job.running()) {
            return;
        }

        let Some(source) = self.files.get(self.current_file).cloned() else {
            return;
        };

        let Some(program) = locate_yut(&self.settings.yut_path) else {
            self.set_notice("Yut not found: set its path in Settings", NOTICE_ERROR);
            self.open_settings(SettingsTab::General);
            return;
        };

        let args = match self.editor.args(&source) {
            Ok(args) => args,
            Err(error) => {
                self.editor.time_error = Some(error);
                return;
            }
        };

        let (start, end) = (
            self.editor.start.unwrap_or(0.0),
            self.editor.end.unwrap_or(0.0),
        );
        let command_line = self.editor.command_line(&source);
        let ffmpeg_dir = ffmpeg_folder(&self.settings.ffmpeg_path);

        tracing::info!(command = %command_line, "Starting Yut");

        let (tx, rx) = mpsc::channel();
        let pid = Arc::new(AtomicU32::new(0));
        let cancelled = Arc::new(AtomicBool::new(false));

        let (thread_pid, thread_cancelled, thread_ctx) =
            (Arc::clone(&pid), Arc::clone(&cancelled), ctx.clone());

        std::thread::spawn(move || {
            run_yut(
                program,
                args,
                ffmpeg_dir,
                thread_pid,
                thread_cancelled,
                tx,
                thread_ctx,
            );
        });

        self.editor.time_error = None;
        self.editor.job = Some(EditorJob {
            rx,
            pid,
            cancelled,
            source,
            remove: self.editor.remove,
            copy: self.editor.copy_result,
            length: (end - start).max(MIN_CLIP),
            progress: 0.0,
            stats: String::new(),
            log: vec![format!("> {command_line}")],
            created: None,
            done: None,
            started: Instant::now(),
        });

        ctx.request_repaint();
    }

    /// Collect what the running Yut has printed, and finish up when it ends.
    pub(crate) fn poll_editor_job(&mut self, ctx: &egui::Context) {
        if let Some((name, rx)) = self.editor.copy_task.as_ref() {
            match rx.try_recv() {
                Ok(result) => {
                    let message = format!("Copied to clipboard: {name}");
                    self.editor.copy_task = None;

                    match result {
                        Ok(()) => self.set_notice(message, NOTICE_SHORT),
                        Err(error) => {
                            tracing::error!(error = %error, "Could not copy to the clipboard");
                            self.set_notice("Could not copy to the clipboard", NOTICE_ERROR);
                        }
                    }

                    ctx.request_repaint();
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.editor.copy_task = None,
            }
        }

        let outcome = {
            let Some(job) = self.editor.job.as_mut().filter(|job| job.running()) else {
                return;
            };

            let mut outcome = None;

            loop {
                match job.rx.try_recv() {
                    Ok(JobEvent::Line(text)) => {
                        if let Some(path) = text.strip_prefix("Created: ") {
                            job.created = Some(PathBuf::from(path.trim()));
                        }

                        job.push_log(text);
                    }
                    Ok(JobEvent::Stats { text, seconds }) => {
                        job.stats = text;

                        if let Some(seconds) = seconds {
                            job.progress = seconds.max(0.0);
                        }
                    }
                    Ok(JobEvent::Finished(result)) => {
                        outcome = Some(result);
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        outcome = Some(Err("Yut stopped unexpectedly".to_owned()));
                        break;
                    }
                }
            }

            let Some(outcome) = outcome else {
                return;
            };

            job.done = Some(outcome.clone());

            if outcome.is_ok() {
                job.progress = job.length;
            }

            let elapsed = job.started.elapsed().as_secs_f64();
            job.push_log(match &outcome {
                Ok(()) => format!("Finished in {elapsed:.1} s"),
                Err(error) => error.clone(),
            });

            (
                job.source.clone(),
                job.remove,
                job.copy,
                job.created.clone(),
                outcome,
            )
        };

        let (source, remove, copy, created, result) = outcome;

        match result {
            Ok(()) => {
                let name = created
                    .as_deref()
                    .map(file_name)
                    .unwrap_or_else(|| "clip".to_owned());

                tracing::info!(name = %name, "Yut finished");

                // The original goes only after everything worked, and through
                // Yuva's own delete so the open video is let go of first.
                if remove != EditRemove::Keep {
                    self.delete_file(ctx, source, remove == EditRemove::Delete);
                }

                self.refresh_files(ctx, false);
                self.set_notice(format!("Cut: {name}"), NOTICE_SHORT);

                // The last file Yut created is the finished one: the cut, or
                // with dc the Discord-sized copy.
                if copy {
                    if let Some(path) = created.filter(|path| path.is_file()) {
                        self.start_clipboard_copy(ctx, path);
                    }
                }
            }
            Err(error) => {
                tracing::error!(error = %error, "Yut failed");

                if error == "Cancelled" {
                    self.set_notice("Cut cancelled", NOTICE_SHORT);
                } else {
                    self.set_notice("Cut failed", NOTICE_ERROR);
                }
            }
        }

        ctx.request_repaint();
    }

    pub(crate) fn show_editor(&mut self, ctx: &egui::Context) {
        if !self.editor.open {
            // Closed (any way): Mute starts unticked next time.
            self.editor.mute = false;
            return;
        }

        if !self.settings.yut_enabled {
            self.editor.open = false;
            return;
        }

        let path = self.files.get(self.current_file).cloned();
        let video_active = self.video_active;
        let (position, duration) = self
            .video
            .as_ref()
            .filter(|_| video_active)
            .map(|video| (video.position().unwrap_or(0.0), video.duration().unwrap_or(0.0)))
            .unwrap_or((0.0, 0.0));

        // A different video: start again with the whole clip.
        if self.editor.for_path != path {
            self.editor.for_path = path.clone();
            self.editor.start = Some(0.0);
            self.editor.end = None;
            self.editor.time_error = None;
            self.editor.crop = None;
        }

        // The crop box needs the video's size (as shown, after rotation).
        let video_size = self
            .video
            .as_ref()
            .filter(|_| video_active)
            .and_then(|video| video.video_size());

        if self.editor.crop_enabled {
            match video_size {
                Some((w, h)) if self.editor.crop.as_ref().is_none_or(|crop| crop.source != [w, h]) => {
                    self.editor.crop = Some(CropBox::new([w, h], true));
                }
                _ => {}
            }
        }

        if video_active && duration > 0.0 {
            if self.editor.end.is_none() {
                self.editor.end = Some(duration);
            }

            if self.editor.start.is_none() {
                self.editor.start = Some(0.0);
            }
        }

        let yut = locate_yut(&self.settings.yut_path);
        let mut open = true;
        let mut run = false;
        let mut cancel = false;
        let mut whole = false;
        let mut mark: Option<bool> = None;
        let mut toggle_pause = false;
        let editor = &mut self.editor;

        let closed = crate::dialog_window::show_detached(
            ctx,
            "yuva-editor",
            "Editor",
            Vec2::new(500.0, 640.0),
            false,
            |ui| {
                // The Editor is its own window: its keys work from here too.
                let typing = ui.ctx().memory(|memory| memory.focused().is_some());
                if !typing {
                    use egui::{Key, Modifiers};
                    ui.ctx().input_mut(|i| {
                        if i.consume_key(Modifiers::NONE, Key::OpenBracket) {
                            mark = Some(true);
                        }
                        if i.consume_key(Modifiers::NONE, Key::CloseBracket) {
                            mark = Some(false);
                        }
                        if i.consume_key(Modifiers::NONE, Key::Space) {
                            toggle_pause = true;
                        }
                        if i.consume_key(Modifiers::NONE, Key::C) {
                            editor.crop_enabled = !editor.crop_enabled;
                        }
                        if i.consume_key(Modifiers::NONE, Key::Escape) || i.consume_key(Modifiers::NONE, Key::E) {
                            open = false;
                        }
                    });
                }

                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.set_max_width(460.0);

                let running = editor.job.as_ref().is_some_and(|job| job.running());

                let Some(path) = path.as_ref().filter(|_| video_active) else {
                    ui.label("Open a video to cut a clip out of it.");
                    return;
                };

                ui.strong(file_name(path));
                ui.small("Drag the two handles on the video's seek bar, or press [ and ] at the playhead.");
                ui.add_space(6.0);

                egui::Grid::new("editor-times")
                    .num_columns(3)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Start");

                        if let Some(result) = time_field(ui, &mut editor.start_text, editor.start) {
                            match result {
                                Ok(seconds) => editor.set_start(seconds.min(duration)),
                                Err(error) => editor.time_error = Some(error),
                            }
                        }

                        if ui.small_button("Now").clicked() {
                            mark = Some(true);
                        }

                        ui.end_row();

                        ui.label("End");

                        if let Some(result) = time_field(ui, &mut editor.end_text, editor.end) {
                            match result {
                                Ok(seconds) => editor.set_end(seconds.min(duration)),
                                Err(error) => editor.time_error = Some(error),
                            }
                        }

                        if ui.small_button("Now").clicked() {
                            mark = Some(false);
                        }

                        ui.end_row();
                    });

                if let (Some(start), Some(end)) = (editor.start, editor.end) {
                    ui.small(format!("Length: {}", clip_time((end - start).max(0.0))));
                }

                if let Some(error) = &editor.time_error {
                    ui.colored_label(egui::Color32::LIGHT_RED, error.as_str());
                }

                ui.horizontal(|ui| {
                    if ui.button("Whole video").clicked() {
                        whole = true;
                    }

                    ui.checkbox(&mut editor.preview, "Loop the selection");
                });

                ui.separator();

                ui.checkbox(&mut editor.crop_enabled, "Crop the video (C)");

                if editor.crop_enabled {
                    match editor.crop.as_mut() {
                        Some(crop) => {
                            crop.fields(ui);
                            ui.small("Drag on the video to draw a box, drag its edges to resize. Shift keeps the shape, Ctrl+drag pans. Sizes snap to even numbers.");
                        }
                        None => {
                            ui.small("Waiting for the video's size...");
                        }
                    }
                }

                ui.separator();

                ui.horizontal(|ui| {
                    ui.label("Format:");

                    egui::ComboBox::from_id_salt("editor-format")
                        .selected_text(editor.format.label())
                        .show_ui(ui, |ui| {
                            for format in EditFormat::ALL {
                                ui.selectable_value(&mut editor.format, format, format.label());
                            }
                        });
                });

                ui.add_enabled(
                    editor.format.allows_h265(),
                    egui::Checkbox::new(&mut editor.h265, "H.265 instead of H.264"),
                );
                let audio_only_format = matches!(
                    editor.format,
                    EditFormat::Opus | EditFormat::Flac | EditFormat::Mp3 | EditFormat::M4a | EditFormat::Ogg | EditFormat::Wav
                );
                ui.add_enabled(!audio_only_format, egui::Checkbox::new(&mut editor.mute, "Mute (leave the sound out)"))
                    .on_hover_text("The clip gets no sound track at all")
                    .on_disabled_hover_text("Sound-only formats can't be muted");
                ui.add_enabled(!editor.mute || audio_only_format, egui::Checkbox::new(&mut editor.audio_copy, "Copy the audio as it is (no re-encode)"))
                    .on_hover_text("If the format can't hold the original audio, Yut re-encodes it and warns");
                ui.checkbox(&mut editor.dc, "Also make a Discord-sized copy (about 19 MB)");
                ui.checkbox(&mut editor.new_folder, "Put the results in a \"cut\" folder");
                ui.checkbox(&mut editor.open_when_done, "Open the result when it is done");
                ui.checkbox(
                    &mut editor.copy_result,
                    "Copy the result to the clipboard (the Discord copy with dc)",
                );

                ui.horizontal(|ui| {
                    ui.label("Original:");
                    ui.radio_value(&mut editor.remove, EditRemove::Keep, "Keep");
                    ui.radio_value(&mut editor.remove, EditRemove::Trash, "Trash");
                    ui.radio_value(&mut editor.remove, EditRemove::Delete, "Delete");
                });

                if editor.remove != EditRemove::Keep {
                    ui.small("The original only goes after the cut worked.");
                }

                ui.separator();

                ui.label(egui::RichText::new(editor.command_line(path)).monospace().small());
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    if running {
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    } else if ui.add_enabled(yut.is_some(), egui::Button::new("Cut")).clicked() {
                        run = true;
                    }

                    if yut.is_none() {
                        ui.small("Yut not found: set its path in Settings.");
                    }
                });

                if let Some(job) = &editor.job {
                    ui.add_space(4.0);

                    match &job.done {
                        None => {
                            let fraction = (job.progress / job.length).clamp(0.0, 1.0) as f32;

                            ui.add(egui::ProgressBar::new(fraction).show_percentage());

                            if !job.stats.is_empty() {
                                ui.small(job.stats.as_str());
                            }
                        }
                        Some(Ok(())) => {
                            ui.label("Done.");
                        }
                        Some(Err(error)) => {
                            ui.colored_label(egui::Color32::LIGHT_RED, error.as_str());
                        }
                    }

                    egui::ScrollArea::vertical()
                        .max_height(110.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for line in &job.log {
                                ui.label(egui::RichText::new(line.as_str()).monospace().small());
                            }
                        });
                }
                });
            },
        );

        if closed {
            open = false;
        }

        if toggle_pause {
            if let Some(video) = self.video.as_ref().filter(|_| self.video_active) {
                video.toggle_pause();
            }
        }

        if !open {
            self.editor.open = false;
        }

        if whole && duration > 0.0 {
            self.editor.start = Some(0.0);
            self.editor.end = Some(duration);
            self.editor.time_error = None;
        }

        if let Some(start) = mark {
            if start {
                self.editor.set_start(position);
            } else {
                self.editor.set_end(position);
            }
        }

        if cancel {
            if let Some(job) = self.editor.job.as_ref() {
                job.cancelled.store(true, Ordering::Relaxed);
                kill_process_tree(job.pid.load(Ordering::Relaxed));
            }
        }

        if run {
            self.start_editor_job(ctx);
        }

        // Remember the options (Settings saves itself when it changes).
        let options = self.editor.options();

        if self.settings.yut_options != options {
            self.settings.yut_options = options;
        }
    }
}

#[cfg(test)]
mod crop_arg_tests {
    use super::*;

    #[test]
    fn crop_and_audio_copy_reach_yut() {
        let mut editor = EditorState::default();
        editor.set_start(35.0);
        editor.set_end(55.0);
        let path = Path::new("clip.mp4");

        // Audio copy is on by default; no crop yet.
        let args = editor.args(path).unwrap();
        assert_eq!(&args[3..], ["ac"]);

        let mut crop = CropBox::new([1920, 1080], true);
        crop.x = 120;
        crop.y = 40;
        crop.w = 470;
        crop.h = 450;
        editor.crop = Some(crop);
        // Crop box set but "Crop the video" off: not passed.
        assert!(!editor.args(path).unwrap().contains(&"c".to_owned()));

        // Mute replaces ac; with a sound-only format it isn't passed.
        editor.mute = true;
        let args = editor.args(path).unwrap();
        assert!(args.contains(&"m".to_owned()) && !args.contains(&"ac".to_owned()));
        editor.format = EditFormat::Mp3;
        let args = editor.args(path).unwrap();
        assert!(!args.contains(&"m".to_owned()) && args.contains(&"ac".to_owned()));
        editor.format = EditFormat::Same;
        editor.mute = false;

        editor.crop_enabled = true;
        let args = editor.args(path).unwrap();
        assert!(args.windows(2).any(|w| w[0] == "c" && w[1] == "470x450+120+40"));

        // A box over the whole video means no crop at all.
        editor.crop = Some(CropBox::new([1920, 1080], true));
        assert!(!editor.args(path).unwrap().contains(&"c".to_owned()));
    }
}

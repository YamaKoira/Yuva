//! The Editor: cut a clip out of the video on screen with Yut
//! (https://github.com/YamaKoira/Yut), which is compiled into Yuva as a
//! library. It needs ffmpeg (the one set in Settings, or on PATH).
//!
//! The start and end are chosen on the video seek bar (drag the two handles,
//! or press [ and ] at the playhead). The options and the progress live in the
//! edit panel that slides up from the bottom (edit_panel.rs).

#[allow(unused_imports)]
use super::*;

use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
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

    /// As Yut's own format (None: keep the video's format).
    fn yut(self) -> Option<yut::Format> {
        self.arg().and_then(yut::Format::from_name)
    }

    fn audio_only(self) -> bool {
        self.yut().is_some_and(yut::Format::is_audio)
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
    /// The original has to stay: why.
    KeepOriginal(String),
    /// The finished file, or what went wrong.
    Finished(Result<PathBuf, String>),
}

struct EditorJob {
    rx: Receiver<JobEvent>,
    cancel: yut::Cancel,
    source: PathBuf,
    remove: EditRemove,
    /// The original was to go, but the result isn't complete.
    kept: bool,
    copy: bool,
    open: bool,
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
    /// The open video's length, so a selection covering all of it can be
    /// sent to Yut as "the whole file" instead of a cut.
    duration: Option<f64>,
    /// A clipboard copy in progress: (file name, result).
    copy_task: Option<(String, Receiver<Result<(), String>>)>,
    /// The Yut output list is unfolded in the panel. Not remembered.
    show_log: bool,
    /// When the loop preview last jumped back to the start.
    last_loop_seek: Option<Instant>,
    /// The position seen last frame while looping, to catch mpv's own loop
    /// wrapping to 0 when the end handle sits at the very end of the video.
    last_loop_position: Option<f64>,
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
            duration: None,
            copy_task: None,
            show_log: false,
            last_loop_seek: None,
            last_loop_position: None,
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

    /// The Yut job. Removing the original (d / dd) and opening the result are
    /// left out on purpose: Yuva does those itself after a successful cut,
    /// because it has the video open.
    fn job(&self, input: &Path) -> Result<yut::Job, String> {
        let (Some(start), Some(end)) = (self.start, self.end) else {
            return Err("Set a start and an end first".to_owned());
        };

        if end < start + MIN_CLIP {
            return Err("The end must come after the start".to_owned());
        }

        // Start at 0 and end at the very end is the whole video: no cut, so
        // Yut compresses or converts straight from the original instead of
        // first re-encoding a full-length "clip".
        let whole = self.covers_whole(start, end);
        let audio_only = self.format.audio_only();
        // Muting wins over copying the audio (there's none left to copy); an audio-only format can't be muted.
        let mute = self.mute && !audio_only;
        let crop = self.active_crop().filter(|_| !audio_only).map(CropBox::yut_crop);
        let h265 = self.h265 && self.format.allows_h265();

        if whole && !self.dc && self.format.yut().is_none() && !h265 && crop.is_none() && !mute {
            return Err(
                "That's the whole video with nothing to change: pick Discord size, a format, H.265, a crop or mute"
                    .to_owned(),
            );
        }

        Ok(yut::Job {
            range: (!whole).then_some((start, end)),
            dc: self.dc,
            new_folder: self.new_folder,
            format: self.format.yut(),
            codec: h265.then_some(yut::VideoCodec::H265),
            crop,
            audio_copy: self.audio_copy && !mute,
            mute,
            ..yut::Job::new(input)
        })
    }

    /// Does start..end cover the whole video? (A few frames of slack, since
    /// the handles and mpv's duration don't always agree to the millisecond.)
    fn covers_whole(&self, start: f64, end: f64) -> bool {
        const SLACK: f64 = 0.05;

        self.duration
            .is_some_and(|duration| duration > 0.0 && start <= SLACK && end >= duration - SLACK)
    }

    /// What the same cut looks like as a `yut` command, for the window.
    fn command_line(&self, input: &Path) -> String {
        match self.job(input) {
            Ok(job) => {
                let name = input
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mut text = format!("yut \"{name}\"");

                for arg in job.args() {
                    text.push(' ');
                    text.push_str(&arg);
                }

                if self.open_when_done {
                    text.push_str(" o");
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

/// `0:36.500`, or `1:23:45.000` for long videos (Yut reads both back exactly).
fn clip_time(seconds: f64) -> String {
    yut::timecode::clock(seconds)
}

/// Reads times the way Yut does: `036` = 0:36, `1036` = 10:36, `12345` =
/// 1:23:45, `036.5`, `10:36`, `1:23.5`. Seconds or minutes of 60 and up are
/// microwave time.
fn parse_time(text: &str) -> Result<f64, String> {
    if text.trim().is_empty() {
        return Err("Type a time like 1:23.5 or 123".to_owned());
    }

    yut::timecode::parse(text).map_err(|error| {
        if error.is::<yut::timecode::Microwave>() {
            format!("{error} (seconds and minutes stop at 59)")
        } else {
            error.to_string()
        }
    })
}

// ---------------------------------------------------------------------------
// Finding ffmpeg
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

/// The ffmpeg the Editor will use (the Settings one, next to yuva, or on
/// PATH), if it is really there.
///
/// The edit panel asks every frame; walking PATH that often meant dozens of
/// disk lookups per frame during playback. The answer is kept for a few
/// seconds (and dropped at once when the setting changes).
pub(crate) fn locate_ffmpeg(configured: &str) -> Option<PathBuf> {
    use std::sync::Mutex;

    const KEEP: Duration = Duration::from_secs(5);
    static KNOWN: Mutex<Option<(String, Instant, Option<PathBuf>)>> = Mutex::new(None);

    if let Ok(known) = KNOWN.lock() {
        if let Some((setting, at, found)) = known.as_ref() {
            if setting == configured && at.elapsed() < KEEP {
                return found.clone();
            }
        }
    }

    let found = locate_ffmpeg_now(configured);

    if let Ok(mut known) = KNOWN.lock() {
        *known = Some((configured.to_owned(), Instant::now(), found.clone()));
    }

    found
}

fn locate_ffmpeg_now(configured: &str) -> Option<PathBuf> {
    let found = find_ffmpeg(configured);
    let path = PathBuf::from(&found);

    if path.is_file() {
        return Some(path);
    }

    // A bare program name is looked up on PATH.
    if !found.contains(['/', '\\']) {
        return find_on_path(&found);
    }

    None
}

// ---------------------------------------------------------------------------
// Running Yut
// ---------------------------------------------------------------------------

/// Runs the job on its own thread (Yut is built in), passing what it reports
/// on to the window. `check`: the original is to go afterwards, so look whether the
/// result has everything it should (a damaged video can end ffmpeg's work early
/// without that counting as an error).
fn run_job(
    job: yut::Job,
    tools: yut::Tools,
    cancel: yut::Cancel,
    check: bool,
    tx: Sender<JobEvent>,
    ctx: egui::Context,
) {
    let mut report = |event: yut::Event| {
        let event = match event {
            yut::Event::Info(text) | yut::Event::Ffmpeg(text) => JobEvent::Line(text),
            yut::Event::Warning(text) => JobEvent::Line(format!("Warning: {text}")),
            yut::Event::Created(path) => JobEvent::Line(format!("Created: {}", path.display())),
            yut::Event::Progress { text, seconds } => JobEvent::Stats { text, seconds },
        };

        let _ = tx.send(event);
        ctx.request_repaint();
    };

    let result = yut::run(&job, &mut yut::Env::new(&tools, &mut report).with_cancel(&cancel))
        .map_err(|error| error.to_string());
    if let (true, Ok(finished)) = (check, &result) {
        if let Err(why) = yut::is_complete(&job, &tools, finished) {
            let _ = tx.send(JobEvent::KeepOriginal(why));
        }
    }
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

/// "Start" and "End": what they set is what they say.
fn clip_button(ui: &mut egui::Ui, text: &str, hint: &str) -> egui::Response {
    ui.add(egui::Button::new(text).min_size(Vec2::new(46.0, 0.0)))
        .on_hover_text(format!("{hint}. Or drag the handles on the seek bar."))
}

/// One start / end field. Returns the parsed time when you leave the field.
fn time_field(
    ui: &mut egui::Ui,
    text: &mut String,
    value: Option<f64>,
) -> Option<Result<f64, String>> {
    let response = ui.add(
        egui::TextEdit::singleline(text)
            .desired_width(96.0)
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
    /// Show or hide the Editor (needs a video).
    pub(crate) fn toggle_editor(&mut self, ctx: &egui::Context) {
        if !self.video_active {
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
            self.editor.last_loop_position = None;
            return;
        }

        // While a handle or the seek bar is held, the video follows the
        // mouse; looping then would fight it and flash frames.
        if self.video_scrubbing {
            self.editor.last_loop_position = None;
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

        let Some(position) = video.position() else {
            return;
        };

        // With the end at the very end of the video, the position never quite
        // reaches it: mpv's own loop wraps to 0 first. A jump from near the end
        // back to before the start is that wrap.
        let wrapped = self
            .editor
            .last_loop_position
            .is_some_and(|last| last >= end - 1.0 && position + 0.5 < last && position < start);
        self.editor.last_loop_position = Some(position);

        if position < end && !wrapped {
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
        self.editor.last_loop_position = None;
    }

    /// Copy a file to the clipboard without holding up the window.
    pub(crate) fn start_clipboard_copy(&mut self, ctx: &egui::Context, path: PathBuf) {
        let name = file_name(&path);
        let (tx, rx) = mpsc::channel();
        let thread_ctx = ctx.clone();
        // On Wayland Yuva holds the clipboard itself, no other program needed.
        #[cfg(target_os = "linux")]
        if crate::wl_dnd::active() {
            let _ = tx.send(crate::gallery_ops::clipboard_set(&[path], false));
            self.editor.copy_task = Some((name, rx));
            ctx.request_repaint();
            return;
        }
        std::thread::spawn(move || {
            let _ = tx.send(copy_file_to_clipboard(&path));
            thread_ctx.request_repaint();
        });

        self.editor.copy_task = Some((name, rx));
    }

    /// Right-click > Compress (K): a Discord-sized copy of the whole video, made by Yut
    /// straight from the original, queued behind any running job, with a progress bar
    /// in the corner. Asked again for the same video (K pressed by accident), it cancels
    /// that video's compression instead. Uses the Editor's "cut folder" choice; Settings
    /// decides whether the result is copied to the clipboard.
    pub(crate) fn request_compress(&mut self, ctx: &egui::Context) {
        if self.media_kind() != MediaKind::Video {
            return;
        }

        let Some(source) = self.files.get(self.current_file).cloned() else {
            return;
        };

        if video::is_audio_path(&source) {
            return;
        }

        if let Some(index) = self.jobs.iter().position(|job| job.compress && job.source == source) {
            self.cancel_job(ctx, index);
            return;
        }

        let Some(ffmpeg) = locate_ffmpeg(&self.settings.ffmpeg_path) else {
            self.set_notice("ffmpeg not found: set its path in Settings", NOTICE_ERROR);
            self.open_settings(SettingsTab::General);
            return;
        };

        let duration = self
            .video
            .as_ref()
            .and_then(|video| video.duration())
            .filter(|seconds| *seconds > 0.0);

        let job = yut::Job {
            dc: true,
            new_folder: self.settings.yut_options.new_folder,
            ..yut::Job::new(&source)
        };
        let tools = yut::Tools::with_ffmpeg(ffmpeg);
        let progress = Arc::new(AtomicU32::new(PROGRESS_UNKNOWN));
        let thread_progress = Arc::clone(&progress);
        let repaint = ctx.clone();

        tracing::info!(path = %source.display(), "Compress queued");

        let work: JobWork = Box::new(move |cancel: &yut::Cancel| {
            // Two passes, each half the bar. A retry at a lower bitrate starts again from 0.
            let mut pass: Option<u32> = None;
            let mut report = |event: yut::Event| match event {
                yut::Event::Info(text) => {
                    if text.starts_with("Pass 1/2") {
                        pass = Some(0);
                    } else if text.starts_with("Pass 2/2") {
                        pass = Some(1);
                    }
                }
                yut::Event::Progress { seconds: Some(seconds), .. } => {
                    if let Some(duration) = duration {
                        let done = (seconds / duration).clamp(0.0, 1.0);
                        let value = match pass {
                            Some(index) => (index as f64 + done) / 2.0,
                            None => done,
                        };
                        thread_progress.store((value * 1000.0) as u32, Ordering::Relaxed);
                        repaint.request_repaint();
                    }
                }
                _ => {}
            };

            yut::run(&job, &mut yut::Env::new(&tools, &mut report).with_cancel(cancel))
                .map_err(|error| error.to_string())
        });

        self.queue_job(ctx, ConvertTask {
            source,
            rx: None,
            work: Some(work),
            cancel: yut::Cancel::new(),
            label: "Compress".to_owned(),
            progress: Some(progress),
            started: Instant::now(),
            done_word: "Compressed",
            compress: true,
            copy_result: self.settings.compress_copy,
        });
    }

    fn start_editor_job(&mut self, ctx: &egui::Context) {
        if self.editor.job.as_ref().is_some_and(|job| job.running()) {
            return;
        }

        let Some(source) = self.files.get(self.current_file).cloned() else {
            return;
        };

        let Some(ffmpeg) = locate_ffmpeg(&self.settings.ffmpeg_path) else {
            self.set_notice("ffmpeg not found: set its path in Settings", NOTICE_ERROR);
            self.open_settings(SettingsTab::General);
            return;
        };

        let job = match self.editor.job(&source) {
            Ok(job) => job,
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
        let tools = yut::Tools::with_ffmpeg(ffmpeg);

        tracing::info!(command = %command_line, ffmpeg = %tools.ffmpeg.display(), "Starting Yut");

        let (tx, rx) = mpsc::channel();
        let cancel = yut::Cancel::new();
        let (thread_cancel, thread_ctx) = (cancel.clone(), ctx.clone());

        let check = self.editor.remove != EditRemove::Keep;
        std::thread::spawn(move || run_job(job, tools, thread_cancel, check, tx, thread_ctx));

        self.editor.time_error = None;
        self.editor.job = Some(EditorJob {
            rx,
            cancel,
            source,
            remove: self.editor.remove,
            kept: false,
            copy: self.editor.copy_result,
            open: self.editor.open_when_done,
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

    /// Yuva is closing: tell a running cut to stop...
    pub(crate) fn cancel_editor_job(&mut self) {
        if let Some(job) = self.editor.job.as_ref().filter(|job| job.running()) {
            job.cancel.cancel();
        }
    }

    /// ...and wait for it to clear away its half-written file, but not for longer than `at_most`.
    pub(crate) fn wait_for_editor_job(&mut self, at_most: Duration) {
        let Some(job) = self.editor.job.as_ref().filter(|job| job.running()) else {
            return;
        };

        let until = Instant::now() + at_most;

        while let Ok(event) = job.rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            if matches!(event, JobEvent::Finished(_)) {
                return;
            }
        }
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
                    Ok(JobEvent::Line(text)) => job.push_log(text),
                    Ok(JobEvent::Stats { text, seconds }) => {
                        job.stats = text;

                        if let Some(seconds) = seconds {
                            job.progress = seconds.max(0.0);
                        }
                    }
                    Ok(JobEvent::KeepOriginal(why)) => {
                        tracing::warn!(reason = %why, "Keeping the original");
                        job.push_log(format!("Kept the original: {why}"));
                        job.remove = EditRemove::Keep;
                        job.kept = true;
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

            let outcome = outcome.map(|finished| {
                job.created = Some(finished);
            });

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
                (job.remove, job.kept),
                job.copy,
                job.open,
                job.created.clone(),
                outcome,
            )
        };

        let (source, (remove, kept), copy, open, created, result) = outcome;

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
                    let made = created
                        .as_deref()
                        .is_some_and(|path| path != source && fs::metadata(path).is_ok_and(|meta| meta.len() > 0));

                    if made {
                        self.delete_file(ctx, source, remove == EditRemove::Delete);
                    } else {
                        tracing::error!(source = %source.display(), "No finished file to be found: keeping the original");
                    }
                }

                self.refresh_files(ctx, false);
                if kept {
                    self.set_notice(format!("Cut: {name}, but it's shorter than it should be: kept the original"), NOTICE_ERROR);
                } else {
                    self.set_notice(format!("Cut: {name}"), NOTICE_SHORT);
                }

                // The finished file: the cut, or with dc the Discord-sized copy.
                if let Some(path) = created.filter(|path| path.is_file()) {
                    if open {
                        if let Err(error) = yut::open::open(&path) {
                            tracing::error!(error = %error, "Could not open the result");
                        }
                    }

                    if copy {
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

    /// Every frame: a closed Editor forgets Mute (it starts unticked next time).
    pub(crate) fn show_editor(&mut self) {
        if !self.editor.open {
            self.editor.mute = false;
        }
    }

    /// The Editor's part of the edit panel (see edit_panel.rs).
    pub(crate) fn editor_panel_ui(&mut self, ui: &mut egui::Ui) {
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

        self.editor.duration = (video_active && duration > 0.0).then_some(duration);

        if video_active && duration > 0.0 {
            if self.editor.end.is_none() {
                self.editor.end = Some(duration);
            }

            if self.editor.start.is_none() {
                self.editor.start = Some(0.0);
            }
        }

        let ffmpeg = locate_ffmpeg(&self.settings.ffmpeg_path);
        let mut close = false;
        let mut run = false;
        let mut cancel = false;
        let mut whole = false;
        let mut mark: Option<bool> = None;
        let editor = &mut self.editor;
        let running = editor.job.as_ref().is_some_and(|job| job.running());

        let Some(path) = path.as_ref().filter(|_| video_active) else {
            return;
        };

        close |= crate::edit_panel::close_button(ui);

        // Row 1: the clip.
        ui.horizontal_wrapped(|ui| {
            ui.set_max_width(ui.available_width() - crate::edit_panel::CLOSE_ROOM);
            if clip_button(ui, "Start", "The clip starts here, at the playhead ([)").clicked() {
                mark = Some(true);
            }

            if let Some(result) = time_field(ui, &mut editor.start_text, editor.start) {
                match result {
                    Ok(seconds) => editor.set_start(seconds.min(duration)),
                    Err(error) => editor.time_error = Some(error),
                }
            }


            ui.add_space(8.0);
            if clip_button(ui, "End", "The clip ends here, at the playhead (])").clicked() {
                mark = Some(false);
            }

            if let Some(result) = time_field(ui, &mut editor.end_text, editor.end) {
                match result {
                    Ok(seconds) => editor.set_end(seconds.min(duration)),
                    Err(error) => editor.time_error = Some(error),
                }
            }


            if let (Some(start), Some(end)) = (editor.start, editor.end) {
                ui.add_space(8.0);
                ui.weak(format!("Length {}", clip_time((end - start).max(0.0))));
            }

            ui.add_space(8.0);

            if ui.small_button("Whole video").clicked() {
                whole = true;
            }

            ui.checkbox(&mut editor.preview, "Loop selection");

            if let Some(error) = &editor.time_error {
                ui.colored_label(egui::Color32::LIGHT_RED, error.as_str());
            }
        });

        // Row 2: what comes out.
        let audio_only_format = editor.format.audio_only();

        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("editor-format")
                .selected_text(editor.format.label())
                .width(90.0)
                .show_ui(ui, |ui| {
                    for format in EditFormat::ALL {
                        ui.selectable_value(&mut editor.format, format, format.label());
                    }
                })
                .response
                .on_hover_text("Output format");

            ui.add_enabled(editor.format.allows_h265(), egui::Checkbox::new(&mut editor.h265, "H.265"))
                .on_hover_text("H.265 instead of H.264 (mp4, mov, mkv)");
            ui.add_enabled(!audio_only_format, egui::Checkbox::new(&mut editor.mute, "Mute"))
                .on_hover_text("The clip gets no sound track at all")
                .on_disabled_hover_text("Sound-only formats can't be muted");
            ui.add_enabled(!editor.mute || audio_only_format, egui::Checkbox::new(&mut editor.audio_copy, "Copy audio"))
                .on_hover_text("Copy the audio as it is (no re-encode). If the format can't hold it, it is re-encoded (with a warning)");
            ui.checkbox(&mut editor.dc, "Discord copy")
                .on_hover_text("Also make a Discord-sized copy (about 19 MB)");
            ui.checkbox(&mut editor.new_folder, "\"cut\" folder")
                .on_hover_text("Put the results in a \"cut\" folder next to the video");
            ui.checkbox(&mut editor.open_when_done, "Open when done");
            ui.checkbox(&mut editor.copy_result, "Copy to clipboard")
                .on_hover_text("Put the result on the clipboard (the Discord copy with dc)");
        });

        // Row 3: the original, the crop, and go.
        let command_line = editor.command_line(path);

        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("editor-original")
                .selected_text(match editor.remove {
                    EditRemove::Keep => "Keep original",
                    EditRemove::Trash => "Trash original",
                    EditRemove::Delete => "Delete original",
                })
                .width(110.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut editor.remove, EditRemove::Keep, "Keep original");
                    ui.selectable_value(&mut editor.remove, EditRemove::Trash, "Trash original");
                    ui.selectable_value(&mut editor.remove, EditRemove::Delete, "Delete original");
                })
                .response
                .on_hover_text("Done only after the cut worked");

            ui.add_space(8.0);
            ui.checkbox(&mut editor.crop_enabled, "Crop (C)").on_hover_text(
                "Drag on the video to draw a box, drag its edges to resize. Shift keeps the shape, Ctrl+drag pans. Sizes snap to even numbers.",
            );

            if editor.crop_enabled {
                match editor.crop.as_mut() {
                    Some(crop) => {
                        crop.fields(ui);
                    }
                    None => {
                        ui.weak("Waiting for the video's size...");
                    }
                }
            }

            ui.add_space(12.0);

            if running {
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            } else {
                let cut = egui::Button::new(egui::RichText::new("Cut").strong()).min_size(Vec2::new(64.0, 0.0));
                let response = ui
                    .add_enabled(ffmpeg.is_some(), cut)
                    .on_hover_text(egui::RichText::new(command_line.as_str()).monospace())
                    .on_disabled_hover_text("ffmpeg not found: set its path in Settings");

                if response.clicked() {
                    run = true;
                }
            }

            match editor.job.as_ref() {
                Some(job) => match &job.done {
                    None => {
                        let fraction = (job.progress / job.length).clamp(0.0, 1.0) as f32;
                        let bar = ui.add(egui::ProgressBar::new(fraction).show_percentage().desired_width(180.0));

                        if !job.stats.is_empty() {
                            bar.on_hover_text(egui::RichText::new(job.stats.as_str()).monospace());
                        }
                    }
                    Some(Ok(())) => {
                        ui.label("Done.");
                    }
                    Some(Err(error)) => {
                        ui.colored_label(egui::Color32::LIGHT_RED, error.as_str());
                    }
                },
                None if ffmpeg.is_none() => {
                    ui.colored_label(egui::Color32::LIGHT_RED, "ffmpeg not found");
                }
                None => {}
            }

            if editor.job.is_some() {
                let label = if editor.show_log { "Hide output" } else { "Output" };

                if ui.small_button(label).clicked() {
                    editor.show_log = !editor.show_log;
                }
            }
        });

        if editor.show_log {
            if let Some(job) = &editor.job {
                egui::ScrollArea::vertical()
                    .max_height(100.0)
                    .stick_to_bottom(true)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for line in &job.log {
                            ui.label(egui::RichText::new(line.as_str()).monospace().small());
                        }
                    });
            }
        }

        if close {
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
                job.cancel.cancel();
            }
        }

        if run {
            let ctx = ui.ctx().clone();
            self.start_editor_job(&ctx);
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
        let job = editor.job(path).unwrap();
        assert_eq!(job.range, Some((35.0, 55.0)));
        assert!(job.audio_copy && job.crop.is_none() && !job.mute);

        let mut crop = CropBox::new([1920, 1080], true);
        crop.x = 120;
        crop.y = 40;
        crop.w = 470;
        crop.h = 450;
        editor.crop = Some(crop);
        // Crop box set but "Crop the video" off: not passed.
        assert!(editor.job(path).unwrap().crop.is_none());

        // Mute replaces ac; with a sound-only format it isn't passed.
        editor.mute = true;
        let job = editor.job(path).unwrap();
        assert!(job.mute && !job.audio_copy);
        editor.format = EditFormat::Mp3;
        let job = editor.job(path).unwrap();
        assert!(!job.mute && job.audio_copy && job.format == Some(yut::Format::Mp3));
        editor.format = EditFormat::Same;
        editor.mute = false;

        editor.crop_enabled = true;
        let job = editor.job(path).unwrap();
        assert_eq!(job.crop.map(|crop| crop.arg()).as_deref(), Some("470x450+120+40"));
        assert!(editor.command_line(path).contains("c 470x450+120+40 ac"));

        // A box over the whole video means no crop at all.
        editor.crop = Some(CropBox::new([1920, 1080], true));
        assert!(editor.job(path).unwrap().crop.is_none());
    }

    #[test]
    fn whole_video_is_not_a_cut() {
        let mut editor = EditorState::default();
        editor.duration = Some(90.03);
        editor.start = Some(0.0);
        editor.end = Some(90.03);
        let path = Path::new("clip.mp4");

        // Nothing to change: refused before Yut runs.
        assert!(editor.job(path).is_err());

        // Compressing the whole video goes straight from the original.
        editor.dc = true;
        let job = editor.job(path).unwrap();
        assert!(job.range.is_none() && job.dc);
        assert!(!editor.command_line(path).contains("0:00"));

        // A real cut still is one.
        editor.end = Some(60.0);
        assert_eq!(editor.job(path).unwrap().range, Some((0.0, 60.0)));
    }

    #[test]
    fn every_format_is_known_to_yut() {
        for format in EditFormat::ALL {
            assert_eq!(format.yut().is_some(), format != EditFormat::Same);
        }
    }
}

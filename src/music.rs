//! Music mode: a player view for sound files, with a queue.
//!
//! Yuva opens in Music mode when it is started with sound files (from Yile,
//! or by double-clicking a song in Explorer). Sound files clicked in Yuva's own
//! folder view are not part of this: they play like videos.
//!
//! The playing happens on a thread of its own that owns a separate mpv (no
//! picture, sound only). It moves on to the next song by itself, so the music
//! keeps going while the window is minimised and egui draws nothing.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Align2, Color32, ColorImage, CornerRadius, FontId, Id, Pos2, Rect, Sense, Shape, Stroke, TextureHandle,
    Vec2,
};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Queue
// ---------------------------------------------------------------------------

/// Repeat: Off (stop after the last song), All (start over), One (the same song again).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum Repeat {
    #[default]
    Off,
    All,
    One,
}

impl Repeat {
    fn cycled(self) -> Self {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    /// Stays the same while the entry is moved around (the list index doesn't).
    pub(crate) id: u64,
    pub(crate) path: PathBuf,
}

/// The queue: which songs, in which order, which one is current, and what was
/// played before (for Previous). Pure bookkeeping, no playing.
pub(crate) struct Queue {
    entries: Vec<Entry>,
    current: Option<u64>,
    /// Songs played before the current one, most recent last.
    history: Vec<u64>,
    /// Shuffle: songs already played in this round.
    round: HashSet<u64>,
    next_id: u64,
    rng: u64,
}

const HISTORY_LIMIT: usize = 500;

impl Queue {
    pub(crate) fn new(seed: u64) -> Self {
        Self {
            entries: Vec::new(),
            current: None,
            history: Vec::new(),
            round: HashSet::new(),
            next_id: 1,
            rng: seed | 1,
        }
    }

    pub(crate) fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn current(&self) -> Option<u64> {
        self.current
    }

    pub(crate) fn index_of(&self, id: u64) -> Option<usize> {
        self.entries.iter().position(|entry| entry.id == id)
    }

    pub(crate) fn path_of(&self, id: u64) -> Option<&Path> {
        self.entries.iter().find(|entry| entry.id == id).map(|entry| entry.path.as_path())
    }

    fn new_entry(&mut self, path: PathBuf) -> Entry {
        let id = self.next_id;
        self.next_id += 1;
        Entry { id, path }
    }

    /// "Play": the songs go to the top of the queue (in the given order; a song
    /// already queued is moved up instead of added twice). Returns the first,
    /// which is the one to play now.
    pub(crate) fn play_now(&mut self, paths: Vec<PathBuf>) -> Option<u64> {
        let mut top = Vec::new();

        for path in paths {
            if top.iter().any(|entry: &Entry| entry.path == path) {
                continue;
            }

            let entry = match self.entries.iter().position(|entry| entry.path == path) {
                Some(index) => self.entries.remove(index),
                None => self.new_entry(path),
            };

            top.push(entry);
        }

        let first = top.first().map(|entry| entry.id);
        self.entries.splice(0..0, top);
        first
    }

    /// "Add to queue": the songs go to the end (songs already queued stay where
    /// they are). Returns the ids added.
    pub(crate) fn add(&mut self, paths: Vec<PathBuf>) -> Vec<u64> {
        let mut added = Vec::new();

        for path in paths {
            if self.entries.iter().any(|entry| entry.path == path) {
                continue;
            }

            let entry = self.new_entry(path);
            added.push(entry.id);
            self.entries.push(entry);
        }

        added
    }

    pub(crate) fn remove(&mut self, index: usize) -> Option<Entry> {
        if index >= self.entries.len() {
            return None;
        }

        let entry = self.entries.remove(index);

        if self.current == Some(entry.id) {
            self.current = None;
        }

        self.history.retain(|&id| id != entry.id);
        self.round.remove(&entry.id);
        Some(entry)
    }

    /// Move the entry at `from` so it ends up in front of what is now at `to`
    /// (`to == len` puts it last).
    pub(crate) fn move_entry(&mut self, from: usize, to: usize) {
        if from >= self.entries.len() || to > self.entries.len() || to == from || to == from + 1 {
            return;
        }

        let entry = self.entries.remove(from);
        let to = if to > from { to - 1 } else { to };
        self.entries.insert(to, entry);
    }

    /// The song `id` starts playing. `remember`: the one before it goes into the
    /// history (not when going back with Previous, or Previous would bounce).
    pub(crate) fn set_current(&mut self, id: u64, remember: bool) {
        if let Some(previous) = self.current {
            if previous != id && remember {
                self.history.push(previous);

                if self.history.len() > HISTORY_LIMIT {
                    self.history.remove(0);
                }
            }
        }

        self.current = Some(id);
        self.round.insert(id);
    }

    /// Shuffle was switched on: this round starts with the current song.
    pub(crate) fn restart_round(&mut self) {
        self.round.clear();

        if let Some(current) = self.current {
            self.round.insert(current);
        }
    }

    fn random(&mut self, below: usize) -> usize {
        // xorshift64: plenty for picking songs.
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng % below.max(1) as u64) as usize
    }

    /// The song after the current one. `natural`: the current one ended by
    /// itself (Repeat One then plays it again; the Next button skips anyway).
    pub(crate) fn next(&mut self, shuffle: bool, repeat: Repeat, natural: bool) -> Option<u64> {
        if self.entries.is_empty() {
            return None;
        }

        if natural && repeat == Repeat::One {
            if let Some(current) = self.current.filter(|&id| self.index_of(id).is_some()) {
                return Some(current);
            }
        }

        if shuffle {
            let mut left: Vec<u64> = self
                .entries
                .iter()
                .map(|entry| entry.id)
                .filter(|id| !self.round.contains(id) && Some(*id) != self.current)
                .collect();

            if left.is_empty() {
                if repeat == Repeat::Off && natural {
                    return None;
                }

                // A new round. (The Next button with Repeat Off also starts one,
                // rather than doing nothing.)
                self.round.clear();
                left = self
                    .entries
                    .iter()
                    .map(|entry| entry.id)
                    .filter(|id| Some(*id) != self.current || self.entries.len() == 1)
                    .collect();
            }

            let pick = self.random(left.len());
            return left.get(pick).copied();
        }

        let after = match self.current.and_then(|id| self.index_of(id)) {
            Some(index) => index + 1,
            // The current song was removed (or nothing played yet): the top.
            None => 0,
        };

        match self.entries.get(after) {
            Some(entry) => Some(entry.id),
            None if repeat == Repeat::All || (!natural && repeat == Repeat::One) => {
                self.entries.first().map(|entry| entry.id)
            }
            None => None,
        }
    }

    /// The song before the current one: the one played before it, or (with
    /// nothing in the history) the one above it in the queue.
    pub(crate) fn previous(&mut self, shuffle: bool, repeat: Repeat) -> Option<u64> {
        while let Some(id) = self.history.pop() {
            if Some(id) != self.current && self.index_of(id).is_some() {
                return Some(id);
            }
        }

        if shuffle {
            return None;
        }

        let index = self.current.and_then(|id| self.index_of(id))?;

        if index > 0 {
            self.entries.get(index - 1).map(|entry| entry.id)
        } else if repeat == Repeat::All {
            self.entries.last().map(|entry| entry.id)
        } else {
            None
        }
    }
}

// ---------------------------------------------------------------------------
// Tags and cover art
// ---------------------------------------------------------------------------

#[derive(Clone, Default, Debug)]
pub(crate) struct TrackInfo {
    pub(crate) title: Option<String>,
    pub(crate) artist: Option<String>,
    pub(crate) album: Option<String>,
    pub(crate) duration: Option<f64>,
}

fn clean(text: Option<std::borrow::Cow<'_, str>>) -> Option<String> {
    text.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty())
}

/// Title, artist, album and length from the file's tags (whatever is there).
pub(crate) fn read_info(path: &Path) -> TrackInfo {
    use lofty::prelude::*;

    let Ok(file) = lofty::read_from_path(path) else {
        return TrackInfo::default();
    };

    let duration = file.properties().duration().as_secs_f64();
    let mut info = TrackInfo {
        duration: (duration > 0.0).then_some(duration),
        ..TrackInfo::default()
    };

    if let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) {
        info.title = clean(tag.title());
        info.artist = clean(tag.artist());
        info.album = clean(tag.album());
    }

    info
}

/// The embedded cover picture (the front cover if marked, else the first),
/// no larger than `max_side` pixels.
pub(crate) fn read_cover(path: &Path, max_side: u32) -> Option<ColorImage> {
    use lofty::picture::PictureType;
    use lofty::prelude::*;

    let file = lofty::read_from_path(path).ok()?;
    let mut pictures = file.tags().iter().flat_map(|tag| tag.pictures().iter());
    let all: Vec<_> = pictures.by_ref().collect();
    let picture = all
        .iter()
        .find(|picture| picture.pic_type() == PictureType::CoverFront)
        .or_else(|| all.first())?;

    let image = image::load_from_memory(picture.data()).ok()?;
    let image = if image.width().max(image.height()) > max_side {
        image.thumbnail(max_side, max_side)
    } else {
        image
    };
    let rgba = image.to_rgba8();

    Some(ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    ))
}

fn file_title(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

// ---------------------------------------------------------------------------
// Player state shared with the playing thread
// ---------------------------------------------------------------------------

pub(crate) struct Shared {
    pub(crate) queue: Queue,
    pub(crate) shuffle: bool,
    pub(crate) repeat: Repeat,
    pub(crate) volume: f64,
    pub(crate) muted: bool,
    pub(crate) paused: bool,
    /// Nothing is playing (the end of the queue was reached, or nothing started yet).
    pub(crate) stopped: bool,
    pub(crate) position: f64,
    pub(crate) duration: Option<f64>,
    /// A song that couldn't be played, for a short notice.
    pub(crate) error: Option<(String, Instant)>,
    pub(crate) infos: HashMap<PathBuf, TrackInfo>,
}

enum Command {
    Play(u64, bool),
    Next,
    Previous,
    TogglePause,
    Seek(f64),
    Volume(f64),
    Mute(bool),
    Stop,
    /// The Stop media key: pause (the queue and the place in the song stay).
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    Pause,
}

/// Music mode: the player and the view's own state.
pub(crate) struct MusicMode {
    shared: Arc<Mutex<Shared>>,
    commands: Option<Sender<Command>>,
    /// Why playing isn't possible (a build without mpv, or mpv failed to start).
    unavailable: Option<String>,
    info_requests: Sender<PathBuf>,
    asked_info: HashSet<PathBuf>,
    /// The cover on screen: for which song, and the picture (`None`: it has none).
    cover: Option<(u64, Option<TextureHandle>)>,
    cover_wanted: Option<u64>,
    covers: (Sender<(u64, Option<ColorImage>)>, Receiver<(u64, Option<ColorImage>)>),
    /// Seek bar being dragged: where to (0..1).
    seeking: Option<f32>,
    /// Volume slider being dragged.
    volume_drag: bool,
    /// Queue entry being dragged to a new place: its index.
    dragging: Option<usize>,
    /// Narrow windows: the queue is shown over the player when opened.
    queue_open: bool,
    title: String,
}

fn lock(shared: &Arc<Mutex<Shared>>) -> std::sync::MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl MusicMode {
    /// `incoming`: songs handed over by other yuva.exe starts (and this one's own), see instance.rs.
    pub(crate) fn new(
        ctx: &egui::Context,
        volume: f64,
        shuffle: bool,
        repeat: Repeat,
        incoming: Receiver<crate::instance::Message>,
    ) -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|time| time.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15);

        let shared = Arc::new(Mutex::new(Shared {
            queue: Queue::new(seed),
            shuffle,
            repeat,
            volume,
            muted: false,
            paused: false,
            stopped: true,
            position: 0.0,
            duration: None,
            error: None,
            infos: HashMap::new(),
        }));

        // Tags are read on a thread of their own, a song at a time.
        let (info_requests, info_jobs) = mpsc::channel::<PathBuf>();
        {
            let shared = Arc::clone(&shared);
            let ctx = ctx.clone();
            let _ = std::thread::Builder::new().name("music-tags".to_owned()).spawn(move || {
                for path in info_jobs {
                    let info = read_info(&path);
                    lock(&shared).infos.insert(path, info);
                    ctx.request_repaint();
                }
            });
        }

        let (commands, unavailable) = match engine::spawn(Arc::clone(&shared), ctx.clone()) {
            Ok(commands) => (Some(commands), None),
            Err(error) => {
                tracing::error!(error = %error, "Music playback is unavailable");
                (None, Some(error))
            }
        };

        // Songs from outside are handled on a thread, so they start playing even
        // while the window is minimised and draws nothing.
        {
            let shared = Arc::clone(&shared);
            let commands = commands.clone();
            let ctx = ctx.clone();
            let _ = std::thread::Builder::new().name("music-incoming".to_owned()).spawn(move || {
                while let Ok(first) = incoming.recv() {
                    let batch = collect_batch(first, &incoming);
                    let several = batch.len() > 1;
                    let (mut play, mut queue): (Vec<PathBuf>, Vec<PathBuf>) = (Vec::new(), Vec::new());

                    for message in batch {
                        if message.queue {
                            queue.extend(message.paths);
                        } else {
                            play.extend(message.paths);
                        }
                    }

                    tracing::info!(play = play.len(), queue = queue.len(), "Songs handed to Music mode");

                    // Several files opened at once in Explorer arrive one by one, in
                    // any order: play them in name order, the first one now. (Songs
                    // sent together, as from Yile, keep their order.)
                    if several {
                        crate::files::sort_by_name(&mut play);
                        crate::files::sort_by_name(&mut queue);
                    }

                    // Folders (Yile's "Play in Yuva" on a folder): the songs inside them.
                    let play = expand_folders(play);
                    let queue = expand_folders(queue);

                    if !play.is_empty() {
                        play_paths(&shared, commands.as_ref(), play);
                    }
                    if !queue.is_empty() {
                        enqueue_paths(&shared, commands.as_ref(), queue);
                    }

                    ctx.request_repaint();
                }
            });
        }

        // Play / pause, next and previous keys on the keyboard.
        if let Some(commands) = &commands {
            #[cfg(target_os = "linux")]
            media_keys::spawn(commands.clone(), Arc::clone(&shared));
            #[cfg(not(target_os = "linux"))]
            media_keys::spawn(commands.clone());
        }

        Self {
            shared,
            commands,
            unavailable,
            info_requests,
            asked_info: HashSet::new(),
            cover: None,
            cover_wanted: None,
            covers: mpsc::channel(),
            seeking: None,
            volume_drag: false,
            dragging: None,
            queue_open: false,
            title: String::new(),
        }
    }

    fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }

    /// Add these songs to the end of the queue; if nothing is playing, start the first.
    pub(crate) fn enqueue(&mut self, paths: Vec<PathBuf>) {
        enqueue_paths(&self.shared, self.commands.as_ref(), paths);
    }

    pub(crate) fn shuffle_repeat_volume(&self) -> (bool, Repeat, f64) {
        let shared = lock(&self.shared);
        (shared.shuffle, shared.repeat, shared.volume)
    }
}

/// Play these songs now: they go to the top of the queue.
fn play_paths(shared: &Arc<Mutex<Shared>>, commands: Option<&Sender<Command>>, paths: Vec<PathBuf>) {
    let first = lock(shared).queue.play_now(paths);

    if let (Some(id), Some(commands)) = (first, commands) {
        let _ = commands.send(Command::Play(id, true));
    }
}

/// Add these songs to the end of the queue; if nothing is playing, start the first.
fn enqueue_paths(shared: &Arc<Mutex<Shared>>, commands: Option<&Sender<Command>>, paths: Vec<PathBuf>) {
    let (added, idle) = {
        let mut shared = lock(shared);
        let added = shared.queue.add(paths);
        (added, shared.stopped)
    };

    if let (true, Some(&id), Some(commands)) = (idle, added.first(), commands) {
        let _ = commands.send(Command::Play(id, true));
    }
}

/// How deep into folders the songs are looked for, and how many at most.
const FOLDER_DEPTH: usize = 10;
const FOLDER_SONGS: usize = 10_000;

/// Folders become the sound files in them: folder by folder in name order (a
/// folder's own songs, then its subfolders), so artists and albums keep their
/// order. Hidden folders, `.ycore` and links are skipped.
pub(crate) fn expand_folders(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut songs = Vec::new();

    for path in paths {
        if songs.len() >= FOLDER_SONGS {
            break;
        }

        if path.is_dir() {
            let before = songs.len();
            walk_folder(&path, 0, &mut songs);
            tracing::info!(folder = %path.display(), songs = songs.len() - before, "Songs from a folder");
        } else if crate::video::is_audio_path(&path) {
            songs.push(path);
        }
    }

    if songs.len() >= FOLDER_SONGS {
        tracing::warn!(limit = FOLDER_SONGS, "Stopped at the song limit");
        songs.truncate(FOLDER_SONGS);
    }

    songs
}

fn walk_folder(dir: &Path, depth: usize, songs: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };

    let mut files = Vec::new();
    let mut folders = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();

        if name.starts_with('.') {
            continue;
        }

        // From the folder listing itself: links and junctions are not followed.
        let Ok(kind) = entry.file_type() else { continue };

        if kind.is_dir() {
            folders.push(entry.path());
        } else if kind.is_file() && crate::video::is_audio_path(&entry.path()) {
            files.push(entry.path());
        }
    }

    crate::files::sort_by_name(&mut files);
    crate::files::sort_by_name(&mut folders);
    songs.extend(files);

    if depth + 1 >= FOLDER_DEPTH {
        return;
    }

    for folder in folders {
        if songs.len() >= FOLDER_SONGS {
            return;
        }

        walk_folder(&folder, depth + 1, songs);
    }
}

/// Files opened together arrive as separate messages a moment apart (Explorer
/// starts one yuva.exe per file): gather what comes in until things go quiet.
fn collect_batch(
    first: crate::instance::Message,
    incoming: &Receiver<crate::instance::Message>,
) -> Vec<crate::instance::Message> {
    const QUIET: Duration = Duration::from_millis(400);
    const LONGEST: Duration = Duration::from_secs(3);

    let started = Instant::now();
    let mut batch = vec![first];

    while started.elapsed() < LONGEST {
        match incoming.recv_timeout(QUIET) {
            Ok(message) => batch.push(message),
            Err(_) => break,
        }
    }

    batch
}

// ---------------------------------------------------------------------------
// Media keys
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod media_keys {
    use super::Command;
    use std::sync::mpsc::Sender;

    #[repr(C)]
    struct Msg {
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: [i32; 2],
        private: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterHotKey(hwnd: isize, id: i32, modifiers: u32, key: u32) -> i32;
        fn GetMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32) -> i32;
    }

    const WM_HOTKEY: u32 = 0x0312;
    const MOD_NOREPEAT: u32 = 0x4000;
    const KEYS: [(i32, u32, &str); 4] = [
        (1, 0xB3, "play / pause"),
        (2, 0xB0, "next track"),
        (3, 0xB1, "previous track"),
        (4, 0xB2, "stop"),
    ];

    /// The keyboard's media keys, wherever the focus is. A hot key belongs to the
    /// thread that registers it, so this thread registers them and waits for them.
    pub(super) fn spawn(commands: Sender<Command>) {
        let _ = std::thread::Builder::new().name("music-media-keys".to_owned()).spawn(move || {
            let mut any = false;

            for (id, key, name) in KEYS {
                // SAFETY: plain Win32 call; no window, so the key comes to this thread.
                if unsafe { RegisterHotKey(0, id, MOD_NOREPEAT, key) } != 0 {
                    any = true;
                } else {
                    tracing::warn!(key = name, error = %std::io::Error::last_os_error(), "Could not take the media key (another program has it)");
                }
            }

            if !any {
                return;
            }

            let mut msg = Msg { hwnd: 0, message: 0, wparam: 0, lparam: 0, time: 0, pt: [0, 0], private: 0 };

            // SAFETY: `msg` is a valid MSG; GetMessageW returns 0 / -1 when the loop must end.
            while unsafe { GetMessageW(&mut msg, 0, 0, 0) } > 0 {
                if msg.message != WM_HOTKEY {
                    continue;
                }

                let command = match msg.wparam {
                    1 => Command::TogglePause,
                    2 => Command::Next,
                    3 => Command::Previous,
                    4 => Command::Pause,
                    _ => continue,
                };

                if commands.send(command).is_err() {
                    return;
                }
            }
        });
    }
}

#[cfg(target_os = "linux")]
#[path = "mpris.rs"]
mod media_keys;

#[cfg(not(any(windows, target_os = "linux")))]
mod media_keys {
    use super::Command;
    use std::sync::mpsc::Sender;

    pub(super) fn spawn(_commands: Sender<Command>) {}
}

// ---------------------------------------------------------------------------
// The playing thread
// ---------------------------------------------------------------------------

#[cfg(feature = "video")]
mod engine {
    use super::*;
    use libmpv2::{Mpv, events::Event, mpv_end_file_reason};

    struct Engine {
        mpv: Mpv,
        shared: Arc<Mutex<Shared>>,
        ctx: egui::Context,
        /// A song was asked to play and hasn't finished opening.
        loading: bool,
        /// Songs that failed one after another (so a queue of broken files stops).
        failures: usize,
    }

    pub(super) fn spawn(shared: Arc<Mutex<Shared>>, ctx: egui::Context) -> Result<Sender<Command>, String> {
        let mpv = Mpv::with_initializer(|init| {
            // Sound only: no picture, not even the cover.
            for (name, value) in [
                ("vo", "null"),
                ("vid", "no"),
                ("audio-display", "no"),
                ("idle", "yes"),
                ("keep-open", "no"),
                ("ytdl", "no"),
                ("input-default-bindings", "no"),
                ("osc", "no"),
            ] {
                let _ = init.set_property(name, value);
            }
            Ok(())
        })
        .map_err(|error| format!("Could not start mpv for music: {error}"))?;

        let _ = mpv.disable_deprecated_events();

        for (id, name, format) in [
            (1, "pause", libmpv2::Format::Flag),
            (2, "time-pos", libmpv2::Format::Double),
            (3, "duration", libmpv2::Format::Double),
        ] {
            if let Err(error) = mpv.observe_property(name, format, id) {
                tracing::warn!(property = name, error = %error, "Could not observe mpv property");
            }
        }

        let (commands, inbox) = mpsc::channel::<Command>();
        let mut engine = Engine {
            mpv,
            shared,
            ctx,
            loading: false,
            failures: 0,
        };

        {
            let shared = lock(&engine.shared);
            let _ = engine.mpv.set_property("volume", shared.volume);
        }

        std::thread::Builder::new()
            .name("music-player".to_owned())
            .spawn(move || engine.run(inbox))
            .map_err(|error| format!("Could not start the music thread: {error}"))?;

        tracing::info!("Music player started");
        Ok(commands)
    }

    impl Engine {
        fn run(&mut self, inbox: Receiver<Command>) {
            loop {
                loop {
                    match inbox.try_recv() {
                        Ok(command) => self.handle(command),
                        Err(mpsc::TryRecvError::Empty) => break,
                        // Music mode is gone: stop and let mpv go.
                        Err(mpsc::TryRecvError::Disconnected) => {
                            let _ = self.mpv.command("stop", &[]);
                            return;
                        }
                    }
                }

                // Wakes up at least every 50 ms to look for commands.
                let mut changed = false;

                for _ in 0..32 {
                    let timeout = if changed { 0.0 } else { 0.05 };
                    let event = match self.mpv.wait_event(timeout) {
                        None => break,
                        Some(event) => event,
                    };
                    changed = true;

                    match event {
                        Ok(Event::PropertyChange { name, change, .. }) => {
                            use libmpv2::events::PropertyData::{Double, Flag};

                            let mut shared = lock(&self.shared);
                            match (name, change) {
                                ("pause", Flag(value)) => shared.paused = value,
                                ("time-pos", Double(value)) => shared.position = value,
                                ("duration", Double(value)) => shared.duration = Some(value),
                                _ => {}
                            }
                        }
                        Ok(Event::FileLoaded) => {
                            self.loading = false;
                            self.failures = 0;
                        }
                        Ok(Event::EndFile(reason)) if reason == mpv_end_file_reason::Eof => {
                            self.advance(true);
                        }
                        Ok(_) => {}
                        Err(error) => {
                            if self.loading {
                                self.loading = false;
                                self.failed(&error.to_string());
                            } else {
                                tracing::warn!(error = %error, "mpv reported an error (music)");
                            }
                        }
                    }
                }

                if changed {
                    self.ctx.request_repaint();
                }
            }
        }

        fn handle(&mut self, command: Command) {
            match command {
                Command::Play(id, remember) => self.start(id, remember),
                Command::Next => self.advance(false),
                Command::Previous => {
                    let target = {
                        let mut shared = lock(&self.shared);

                        // Some way into the song: back to its start, like most players.
                        if shared.position > 3.0 && !shared.stopped {
                            None
                        } else {
                            let (shuffle, repeat) = (shared.shuffle, shared.repeat);
                            shared.queue.previous(shuffle, repeat)
                        }
                    };

                    match target {
                        Some(id) => self.start(id, false),
                        None => self.restart_current(),
                    }
                }
                Command::TogglePause => {
                    let (stopped, current, first, paused) = {
                        let shared = lock(&self.shared);
                        (
                            shared.stopped,
                            shared.queue.current().filter(|&id| shared.queue.index_of(id).is_some()),
                            shared.queue.entries().first().map(|entry| entry.id),
                            shared.paused,
                        )
                    };

                    if stopped {
                        if let Some(id) = current.or(first) {
                            self.start(id, false);
                        }
                    } else {
                        lock(&self.shared).paused = !paused;
                        let _ = self.mpv.set_property("pause", !paused);
                    }
                }
                Command::Seek(seconds) => {
                    let stopped = lock(&self.shared).stopped;

                    if stopped {
                        return;
                    }

                    lock(&self.shared).position = seconds;
                    let _ = self.mpv.command("seek", &[&format!("{seconds:.3}"), "absolute"]);
                }
                Command::Volume(volume) => {
                    let _ = self.mpv.set_property("volume", volume.clamp(0.0, 100.0));
                }
                Command::Mute(muted) => {
                    let _ = self.mpv.set_property("mute", muted);
                }
                Command::Stop => self.stop(),
                Command::Pause => {
                    let stopped = lock(&self.shared).stopped;

                    if !stopped {
                        lock(&self.shared).paused = true;
                        let _ = self.mpv.set_property("pause", true);
                    }
                }
            }

            self.ctx.request_repaint();
        }

        fn start(&mut self, id: u64, remember: bool) {
            let path = {
                let mut shared = lock(&self.shared);
                let Some(path) = shared.queue.path_of(id).map(Path::to_path_buf) else {
                    return;
                };

                shared.queue.set_current(id, remember);
                shared.stopped = false;
                shared.paused = false;
                shared.position = 0.0;
                shared.duration = shared.infos.get(&path).and_then(|info| info.duration);
                path
            };

            tracing::info!(path = %path.display(), "Playing song");

            self.loading = true;
            let _ = self.mpv.set_property("pause", false);

            if let Err(error) = self.mpv.command("loadfile", &[&path.to_string_lossy(), "replace"]) {
                self.loading = false;
                self.failed(&error.to_string());
            }
        }

        fn restart_current(&mut self) {
            let (stopped, current) = {
                let shared = lock(&self.shared);
                (shared.stopped, shared.queue.current())
            };

            match (stopped, current) {
                (false, _) => {
                    lock(&self.shared).position = 0.0;
                    let _ = self.mpv.command("seek", &["0", "absolute"]);
                }
                (true, Some(id)) => self.start(id, false),
                (true, None) => {}
            }
        }

        /// To the next song: `natural` when the last one ended by itself.
        fn advance(&mut self, natural: bool) {
            let next = {
                let mut shared = lock(&self.shared);
                let (shuffle, repeat) = (shared.shuffle, shared.repeat);
                shared.queue.next(shuffle, repeat, natural)
            };

            match next {
                Some(id) => self.start(id, true),
                None if natural => self.stop(),
                // The Next button at the very end (Repeat Off): nothing after it.
                None => {}
            }
        }

        fn stop(&mut self) {
            let _ = self.mpv.command("stop", &[]);
            self.loading = false;

            let mut shared = lock(&self.shared);
            shared.stopped = true;
            shared.paused = false;
            shared.position = 0.0;
        }

        fn failed(&mut self, error: &str) {
            let (name, length) = {
                let shared = lock(&self.shared);
                let name = shared
                    .queue
                    .current()
                    .and_then(|id| shared.queue.path_of(id))
                    .map(file_title)
                    .unwrap_or_default();
                (name, shared.queue.len())
            };

            tracing::warn!(song = %name, error, "Could not play song");
            lock(&self.shared).error = Some((format!("Could not play {name}"), Instant::now()));

            self.failures += 1;

            if self.failures < length {
                self.advance(false);
            } else {
                self.failures = 0;
                self.stop();
            }
        }
    }
}

#[cfg(not(feature = "video"))]
mod engine {
    use super::*;

    pub(super) fn spawn(_shared: Arc<Mutex<Shared>>, _ctx: egui::Context) -> Result<Sender<Command>, String> {
        Err("This Yuva was built without mpv, so it can't play music.".to_owned())
    }
}

// ---------------------------------------------------------------------------
// The view
// ---------------------------------------------------------------------------

const ACCENT: Color32 = Color32::from_rgb(224, 96, 140);
const TEXT: Color32 = Color32::from_gray(230);
const DIM: Color32 = Color32::from_gray(150);
const BACKGROUND: Color32 = Color32::from_gray(14);
const PANEL: Color32 = Color32::from_gray(24);
const QUEUE_WIDTH: f32 = 330.0;
const ROW_HEIGHT: f32 = 46.0;
/// Narrower than this, the queue opens over the player instead of beside it.
const WIDE_ENOUGH: f32 = 760.0;

fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;

    if total >= 3600 {
        format!("{}:{:02}:{:02}", total / 3600, (total / 60) % 60, total % 60)
    } else {
        format!("{}:{:02}", total / 60, total % 60)
    }
}

/// What the view needs from the shared state, copied so the lock is held briefly.
struct Snapshot {
    entries: Vec<Entry>,
    current: Option<u64>,
    shuffle: bool,
    repeat: Repeat,
    volume: f64,
    muted: bool,
    paused: bool,
    stopped: bool,
    position: f64,
    duration: Option<f64>,
    error: Option<String>,
    infos: HashMap<PathBuf, TrackInfo>,
}

/// What the person did this frame.
enum Action {
    Play(u64),
    TogglePause,
    Next,
    Previous,
    Seek(f64),
    Shuffle,
    Repeat,
    Volume(f64),
    ToggleMute,
    Remove(usize),
    Move(usize, usize),
    ToggleQueue,
}

impl MusicMode {
    fn snapshot(&self) -> Snapshot {
        let shared = lock(&self.shared);
        Snapshot {
            entries: shared.queue.entries().to_vec(),
            current: shared.queue.current().filter(|&id| shared.queue.index_of(id).is_some()),
            shuffle: shared.shuffle,
            repeat: shared.repeat,
            volume: shared.volume,
            muted: shared.muted,
            paused: shared.paused,
            stopped: shared.stopped,
            position: shared.position,
            duration: shared.duration,
            error: shared
                .error
                .as_ref()
                .filter(|(_, at)| at.elapsed() < Duration::from_secs(3))
                .map(|(text, _)| text.clone()),
            infos: shared.infos.clone(),
        }
    }

    /// Read tags for new queue entries, and the cover for the current song.
    fn fetch(&mut self, ctx: &egui::Context, snap: &Snapshot) {
        for entry in &snap.entries {
            if !snap.infos.contains_key(&entry.path) && self.asked_info.insert(entry.path.clone()) {
                let _ = self.info_requests.send(entry.path.clone());
            }
        }

        while let Ok((id, picture)) = self.covers.1.try_recv() {
            if self.cover_wanted == Some(id) {
                let texture = picture.map(|picture| {
                    ctx.load_texture(format!("music-cover-{id}"), picture, egui::TextureOptions::LINEAR)
                });
                self.cover = Some((id, texture));
            }
        }

        if let Some(id) = snap.current {
            if self.cover_wanted != Some(id) {
                self.cover_wanted = Some(id);

                if let Some(entry) = snap.entries.iter().find(|entry| entry.id == id) {
                    let path = entry.path.clone();
                    let sender = self.covers.0.clone();
                    let ctx = ctx.clone();
                    let _ = std::thread::Builder::new().name("music-cover".to_owned()).spawn(move || {
                        let picture = read_cover(&path, 640);
                        let _ = sender.send((id, picture));
                        ctx.request_repaint();
                    });
                }
            }
        }
    }

    fn apply(&mut self, action: Action) {
        match action {
            Action::Play(id) => self.send(Command::Play(id, true)),
            Action::TogglePause => self.send(Command::TogglePause),
            Action::Next => self.send(Command::Next),
            Action::Previous => self.send(Command::Previous),
            Action::Seek(seconds) => self.send(Command::Seek(seconds)),
            Action::Shuffle => {
                let mut shared = lock(&self.shared);
                shared.shuffle = !shared.shuffle;

                if shared.shuffle {
                    shared.queue.restart_round();
                }
            }
            Action::Repeat => {
                let mut shared = lock(&self.shared);
                shared.repeat = shared.repeat.cycled();
            }
            Action::Volume(volume) => {
                let volume = volume.clamp(0.0, 100.0);
                let unmute = {
                    let mut shared = lock(&self.shared);
                    shared.volume = volume;
                    std::mem::take(&mut shared.muted)
                };

                if unmute {
                    self.send(Command::Mute(false));
                }
                self.send(Command::Volume(volume));
            }
            Action::ToggleMute => {
                let muted = {
                    let mut shared = lock(&self.shared);
                    shared.muted = !shared.muted;
                    shared.muted
                };
                self.send(Command::Mute(muted));
            }
            Action::Remove(index) => {
                let (was_current, next) = {
                    let mut shared = lock(&self.shared);
                    let (shuffle, repeat) = (shared.shuffle, shared.repeat);
                    let current = shared.queue.current();
                    let removing = shared.queue.entries().get(index).map(|entry| entry.id);
                    let was_current = removing.is_some() && removing == current && !shared.stopped;

                    // Removing the song that plays: go on with the one after it.
                    let next = if was_current { shared.queue.next(shuffle, repeat, false) } else { None };
                    shared.queue.remove(index);
                    (was_current, next.filter(|&id| Some(id) != removing))
                };

                if was_current {
                    match next {
                        Some(id) => self.send(Command::Play(id, false)),
                        None => self.send(Command::Stop),
                    }
                }
            }
            Action::Move(from, to) => lock(&self.shared).queue.move_entry(from, to),
            Action::ToggleQueue => self.queue_open = !self.queue_open,
        }
    }

    /// The window title: the song, or "Yuva - Music".
    pub(crate) fn window_title(&self) -> &str {
        &self.title
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, keys_free: bool) {
        let ctx = ui.ctx().clone();
        let snap = self.snapshot();
        self.fetch(&ctx, &snap);

        let mut actions = Vec::new();

        if keys_free {
            self.keys(&ctx, &snap, &mut actions);
        }

        let full = ui.max_rect();
        ui.painter().rect_filled(full, CornerRadius::ZERO, BACKGROUND);

        let wide = full.width() >= WIDE_ENOUGH;
        let player_rect = if wide {
            Rect::from_min_max(full.min, Pos2::new(full.right() - QUEUE_WIDTH, full.bottom()))
        } else {
            full
        };

        self.player(ui, player_rect, &snap, wide, &mut actions);

        if wide || self.queue_open {
            let queue_rect = Rect::from_min_max(
                Pos2::new((full.right() - QUEUE_WIDTH).max(full.left()), full.top()),
                full.max,
            );
            self.queue(ui, queue_rect, &snap, wide, &mut actions);
        }

        if let Some(error) = &snap.error {
            let at = Pos2::new(player_rect.center().x, player_rect.bottom() - 24.0);
            let galley = ui.painter().layout_no_wrap(error.clone(), FontId::proportional(14.0), TEXT);
            let back = Rect::from_center_size(at, galley.size() + Vec2::new(20.0, 10.0));
            ui.painter().rect_filled(back, CornerRadius::same(6), Color32::from_rgb(120, 40, 50));
            ui.painter().galley(back.min + Vec2::new(10.0, 5.0), galley, TEXT);
            ctx.request_repaint_after(Duration::from_millis(500));
        }

        // Things that play keep the seek bar moving (the thread also asks for repaints).
        if !snap.stopped && !snap.paused {
            ctx.request_repaint_after(Duration::from_millis(250));
        }

        // Dropped sound files go to the end of the queue (they only start if nothing plays).
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .filter(|path| crate::video::is_audio_path(path))
                .collect()
        });

        if !dropped.is_empty() {
            let mut dropped = dropped;
            crate::files::sort_by_name(&mut dropped);
            self.enqueue(dropped);
        }

        for action in actions {
            self.apply(action);
        }

        // The title follows the song.
        let current = snap.current.and_then(|id| snap.entries.iter().find(|entry| entry.id == id));
        self.title = match current {
            Some(entry) => {
                let info = snap.infos.get(&entry.path);
                let title = info.and_then(|info| info.title.clone()).unwrap_or_else(|| file_title(&entry.path));

                match info.and_then(|info| info.artist.clone()) {
                    Some(artist) => format!("{title} - {artist} - Yuva"),
                    None => format!("{title} - Yuva"),
                }
            }
            None => "Yuva - Music".to_owned(),
        };
    }

    fn keys(&mut self, ctx: &egui::Context, snap: &Snapshot, actions: &mut Vec<Action>) {
        use egui::{Key, Modifiers};

        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::Space) {
                actions.push(Action::TogglePause);
            }
            if i.consume_key(Modifiers::SHIFT, Key::ArrowLeft) {
                actions.push(Action::Seek((snap.position - 5.0).max(0.0)));
            }
            if i.consume_key(Modifiers::SHIFT, Key::ArrowRight) {
                actions.push(Action::Seek(snap.position + 5.0));
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                actions.push(Action::Previous);
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowRight) {
                actions.push(Action::Next);
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                actions.push(Action::Volume(snap.volume + 5.0));
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                actions.push(Action::Volume(snap.volume - 5.0));
            }
            if i.consume_key(Modifiers::NONE, Key::M) {
                actions.push(Action::ToggleMute);
            }
            if i.consume_key(Modifiers::NONE, Key::Q) {
                actions.push(Action::ToggleQueue);
            }
        });
    }

    fn player(&mut self, ui: &mut egui::Ui, area: Rect, snap: &Snapshot, wide: bool, actions: &mut Vec<Action>) {
        let painter = ui.painter_at(area);

        if !wide {
            let button = Rect::from_min_size(Pos2::new(area.right() - 48.0, area.top() + 10.0), Vec2::splat(36.0));
            let response = ui.interact(button, Id::new("music-queue-button"), Sense::click());
            hover_circle(&painter, &response, button);
            paint_queue_icon(&painter, button.center(), 16.0, if self.queue_open { ACCENT } else { TEXT });
            if response.on_hover_text("Queue (Q)").clicked() {
                actions.push(Action::ToggleQueue);
            }
        }

        if let Some(reason) = &self.unavailable {
            painter.text(area.center(), Align2::CENTER_CENTER, reason, FontId::proportional(16.0), DIM);
            return;
        }

        let current = snap.current.and_then(|id| snap.entries.iter().find(|entry| entry.id == id));
        let info = current.and_then(|entry| snap.infos.get(&entry.path)).cloned().unwrap_or_default();

        // Sizes: the cover takes what the text and controls leave.
        const BELOW_COVER: f32 = 24.0 + 30.0 + 22.0 + 30.0 + 26.0 + 20.0 + 64.0 + 40.0;
        let cover_side = (area.width() - 64.0).min(area.height() - BELOW_COVER - 56.0).clamp(0.0, 480.0);
        let total = cover_side + BELOW_COVER;
        let mut y = area.center().y - total / 2.0;
        let cx = area.center().x;

        // Cover (or a placeholder note).
        if cover_side >= 48.0 {
            let cover_rect = Rect::from_center_size(Pos2::new(cx, y + cover_side / 2.0), Vec2::splat(cover_side));
            let picture = self
                .cover
                .as_ref()
                .filter(|(id, _)| Some(*id) == snap.current)
                .and_then(|(_, texture)| texture.as_ref());

            match picture {
                Some(texture) => {
                    let size = texture.size_vec2();
                    let scale = (cover_side / size.x).min(cover_side / size.y);
                    let shown = Rect::from_center_size(cover_rect.center(), size * scale);
                    painter.image(
                        texture.id(),
                        shown,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                None => {
                    painter.rect_filled(cover_rect, CornerRadius::same(10), Color32::from_gray(32));
                    paint_note(&painter, cover_rect.center(), cover_side * 0.42, Color32::from_gray(90));
                }
            }

            y += cover_side + 24.0;
        } else {
            y += 24.0;
        }

        // Title, artist - album.
        let text_width = (area.width() - 48.0).max(40.0);
        let (title, subtitle) = match current {
            Some(entry) => {
                let title = info.title.clone().unwrap_or_else(|| file_title(&entry.path));
                let subtitle = match (&info.artist, &info.album) {
                    (Some(artist), Some(album)) => format!("{artist} - {album}"),
                    (Some(artist), None) => artist.clone(),
                    (None, Some(album)) => album.clone(),
                    (None, None) => String::new(),
                };
                (title, subtitle)
            }
            None if snap.entries.is_empty() => ("Nothing in the queue".to_owned(), "Drop sound files here to queue them".to_owned()),
            None => ("Not playing".to_owned(), String::new()),
        };

        let galley = crate::gallery::elided(&painter, &title, text_width, FontId::proportional(22.0), TEXT);
        painter.galley(Pos2::new(cx - galley.size().x / 2.0, y), galley, TEXT);
        y += 30.0;
        let galley = crate::gallery::elided(&painter, &subtitle, text_width, FontId::proportional(15.0), DIM);
        painter.galley(Pos2::new(cx - galley.size().x / 2.0, y), galley, DIM);
        y += 22.0 + 30.0;

        // Seek bar and times.
        let bar_width = (area.width() - 80.0).clamp(80.0, 560.0);
        let bar = Rect::from_center_size(Pos2::new(cx, y), Vec2::new(bar_width, 18.0));
        let duration = snap.duration.or(info.duration).unwrap_or(0.0);
        let response = ui.interact(bar, Id::new("music-seek"), Sense::click_and_drag());
        let pointer_fraction = response
            .interact_pointer_pos()
            .map(|pos| ((pos.x - bar.left()) / bar.width()).clamp(0.0, 1.0));

        if duration > 0.0 && !snap.stopped {
            if response.dragged() || response.drag_started() {
                self.seeking = pointer_fraction.or(self.seeking);
            }
            if response.drag_stopped() || response.clicked() {
                if let Some(fraction) = pointer_fraction.or(self.seeking) {
                    actions.push(Action::Seek(fraction as f64 * duration));
                }
                self.seeking = None;
            }
        } else {
            self.seeking = None;
        }

        let played = match self.seeking {
            Some(fraction) => fraction,
            None if duration > 0.0 => (snap.position / duration).clamp(0.0, 1.0) as f32,
            None => 0.0,
        };
        let thick = if response.hovered() || self.seeking.is_some() { 6.0 } else { 4.0 };
        let track = Rect::from_center_size(bar.center(), Vec2::new(bar.width(), thick));
        painter.rect_filled(track, CornerRadius::same(3), Color32::from_gray(60));
        let filled = Rect::from_min_max(track.min, Pos2::new(track.left() + track.width() * played, track.bottom()));
        painter.rect_filled(filled, CornerRadius::same(3), ACCENT);
        if response.hovered() || self.seeking.is_some() {
            painter.circle_filled(Pos2::new(filled.right(), track.center().y), 7.0, TEXT);
        }

        let shown_position = match self.seeking {
            Some(fraction) => fraction as f64 * duration,
            None => snap.position,
        };
        y += 18.0;
        let times = FontId::proportional(13.0);
        painter.text(Pos2::new(bar.left(), y), Align2::LEFT_TOP, clock(shown_position), times.clone(), DIM);
        if duration > 0.0 {
            painter.text(Pos2::new(bar.right(), y), Align2::RIGHT_TOP, clock(duration), times, DIM);
        }
        y += 8.0 + 20.0;

        // Shuffle, previous, play / pause, next, repeat.
        let row = y + 32.0;
        let button = |id: &str, center: Pos2, radius: f32, hover: &str| {
            let rect = Rect::from_center_size(center, Vec2::splat(radius * 2.0));
            let response = ui.interact(rect, Id::new(id), Sense::click());
            hover_circle(&painter, &response, rect);
            let clicked = response.clicked();
            response.on_hover_text(hover);
            clicked
        };

        let gap = 62.0;
        let playing = !snap.stopped && !snap.paused;

        let shuffle_at = Pos2::new(cx - gap * 2.0, row);
        if button("music-shuffle", shuffle_at, 20.0, if snap.shuffle { "Shuffle: on" } else { "Shuffle: off" }) {
            actions.push(Action::Shuffle);
        }
        paint_shuffle(&painter, shuffle_at, 18.0, if snap.shuffle { ACCENT } else { DIM });

        let previous_at = Pos2::new(cx - gap, row);
        if button("music-previous", previous_at, 22.0, "Previous (Left)") {
            actions.push(Action::Previous);
        }
        paint_skip(&painter, previous_at, 16.0, false, TEXT);

        let play_at = Pos2::new(cx, row);
        let play_rect = Rect::from_center_size(play_at, Vec2::splat(56.0));
        let play_response = ui.interact(play_rect, Id::new("music-play"), Sense::click());
        let play_fill = if play_response.hovered() { Color32::WHITE } else { TEXT };
        painter.circle_filled(play_at, 28.0, play_fill);
        if playing {
            paint_pause(&painter, play_at, 20.0, BACKGROUND);
        } else {
            paint_play(&painter, play_at, 20.0, BACKGROUND);
        }
        if play_response.on_hover_text("Play / pause (Space)").clicked() {
            actions.push(Action::TogglePause);
        }

        let next_at = Pos2::new(cx + gap, row);
        if button("music-next", next_at, 22.0, "Next (Right)") {
            actions.push(Action::Next);
        }
        paint_skip(&painter, next_at, 16.0, true, TEXT);

        let repeat_at = Pos2::new(cx + gap * 2.0, row);
        let repeat_hover = match snap.repeat {
            Repeat::Off => "Repeat: off",
            Repeat::All => "Repeat: all",
            Repeat::One => "Repeat: this song",
        };
        if button("music-repeat", repeat_at, 20.0, repeat_hover) {
            actions.push(Action::Repeat);
        }
        paint_repeat(&painter, repeat_at, 18.0, snap.repeat, if snap.repeat == Repeat::Off { DIM } else { ACCENT });

        // Volume.
        let volume_y = row + 32.0 + 28.0;
        let slider_width = 140.0;
        let speaker_at = Pos2::new(cx - slider_width / 2.0 - 20.0, volume_y);
        let speaker_rect = Rect::from_center_size(speaker_at, Vec2::splat(32.0));
        let speaker = ui.interact(speaker_rect, Id::new("music-mute"), Sense::click());
        hover_circle(&painter, &speaker, speaker_rect);
        paint_speaker(&painter, speaker_at, 14.0, snap.muted || snap.volume <= 0.0, TEXT);
        if speaker.on_hover_text("Mute (M)").clicked() {
            actions.push(Action::ToggleMute);
        }

        let slider = Rect::from_min_size(Pos2::new(cx - slider_width / 2.0 + 4.0, volume_y - 9.0), Vec2::new(slider_width, 18.0));
        let response = ui.interact(slider, Id::new("music-volume"), Sense::click_and_drag());
        if let Some(pos) = response.interact_pointer_pos() {
            if response.dragged() || response.clicked() || response.drag_started() {
                let fraction = ((pos.x - slider.left()) / slider.width()).clamp(0.0, 1.0);
                actions.push(Action::Volume((fraction * 100.0).round() as f64));
                self.volume_drag = true;
            }
        }
        if response.drag_stopped() {
            self.volume_drag = false;
        }
        let level = if snap.muted { 0.0 } else { (snap.volume / 100.0) as f32 };
        let track = Rect::from_center_size(slider.center(), Vec2::new(slider.width(), 4.0));
        painter.rect_filled(track, CornerRadius::same(2), Color32::from_gray(60));
        let filled = Rect::from_min_max(track.min, Pos2::new(track.left() + track.width() * level, track.bottom()));
        painter.rect_filled(filled, CornerRadius::same(2), TEXT);
        if response.hovered() || self.volume_drag {
            painter.circle_filled(Pos2::new(filled.right(), track.center().y), 6.0, TEXT);
        }
        response.on_hover_text(format!("Volume {}% (Up / Down)", snap.volume.round()));
    }

    fn queue(&mut self, ui: &mut egui::Ui, area: Rect, snap: &Snapshot, wide: bool, actions: &mut Vec<Action>) {
        let painter = ui.painter_at(area);
        painter.rect_filled(area, CornerRadius::ZERO, PANEL);

        // The panel takes the clicks under it when it covers the player.
        if !wide {
            ui.interact(area, Id::new("music-queue-cover"), Sense::click());
        }

        let header = Rect::from_min_size(area.min, Vec2::new(area.width(), 48.0));
        painter.text(
            Pos2::new(header.left() + 16.0, header.center().y),
            Align2::LEFT_CENTER,
            format!("Queue ({})", snap.entries.len()),
            FontId::proportional(16.0),
            TEXT,
        );

        if !wide {
            let close = Rect::from_center_size(Pos2::new(header.right() - 26.0, header.center().y), Vec2::splat(30.0));
            let response = ui.interact(close, Id::new("music-queue-close"), Sense::click());
            hover_circle(&painter, &response, close);
            paint_cross(&painter, close.center(), 7.0, TEXT);
            if response.clicked() {
                actions.push(Action::ToggleQueue);
            }
        }

        let list = Rect::from_min_max(Pos2::new(area.left(), header.bottom()), area.max);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list).id_salt("music-queue-list"));
        child.set_clip_rect(list);

        if snap.entries.is_empty() {
            child.painter().text(
                list.center_top() + Vec2::new(0.0, 40.0),
                Align2::CENTER_CENTER,
                "Drop sound files here to queue them",
                FontId::proportional(14.0),
                DIM,
            );
            return;
        }

        let pointer = ui.ctx().pointer_latest_pos();
        let released = ui.ctx().input(|i| i.pointer.any_released());
        let mut drop_at: Option<usize> = None;
        let mut row_rects = Vec::with_capacity(snap.entries.len());

        egui::ScrollArea::vertical()
            .id_salt("music-queue-scroll")
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                let width = ui.available_width();

                for (index, entry) in snap.entries.iter().enumerate() {
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ROW_HEIGHT), Sense::hover());
                    row_rects.push(rect);

                    let response = ui.interact(rect, Id::new(("music-row", entry.id)), Sense::click_and_drag());
                    let painter = ui.painter();
                    let is_current = snap.current == Some(entry.id);
                    // The pointer over the row (also over its remove button, which
                    // must stay while it is being clicked).
                    let hovered = ui.rect_contains_pointer(rect) && self.dragging.is_none();

                    if self.dragging == Some(index) {
                        painter.rect_filled(rect, CornerRadius::ZERO, Color32::from_gray(40));
                    } else if is_current {
                        painter.rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(52, 30, 40));
                    } else if hovered {
                        painter.rect_filled(rect, CornerRadius::ZERO, Color32::from_gray(34));
                    }

                    // Playing mark or number.
                    let mark = Pos2::new(rect.left() + 24.0, rect.center().y);
                    if is_current && !snap.stopped {
                        if snap.paused {
                            paint_pause(painter, mark, 10.0, ACCENT);
                        } else {
                            paint_play(painter, mark, 10.0, ACCENT);
                        }
                    } else {
                        painter.text(mark, Align2::CENTER_CENTER, (index + 1).to_string(), FontId::proportional(12.0), DIM);
                    }

                    let info = snap.infos.get(&entry.path);
                    let title = info.and_then(|info| info.title.clone()).unwrap_or_else(|| file_title(&entry.path));
                    let artist = info.and_then(|info| info.artist.clone()).unwrap_or_default();
                    let length = info.and_then(|info| info.duration).map(clock).unwrap_or_default();

                    let right_space = if hovered { 44.0 } else { 56.0 };
                    let text_left = rect.left() + 46.0;
                    let text_width = (rect.right() - right_space - text_left).max(20.0);
                    let color = if is_current { ACCENT } else { TEXT };
                    let galley = crate::gallery::elided(painter, &title, text_width, FontId::proportional(14.0), color);
                    if artist.is_empty() {
                        // No artist: the title alone, in the middle of the row.
                        painter.galley(Pos2::new(text_left, rect.center().y - galley.size().y / 2.0), galley, color);
                    } else {
                        painter.galley(Pos2::new(text_left, rect.top() + 6.0), galley, color);
                        let galley = crate::gallery::elided(painter, &artist, text_width, FontId::proportional(12.0), DIM);
                        painter.galley(Pos2::new(text_left, rect.top() + 25.0), galley, DIM);
                    }

                    if hovered {
                        // Remove button (on top of the row, so it gets the click).
                        let cross = Rect::from_center_size(Pos2::new(rect.right() - 24.0, rect.center().y), Vec2::splat(26.0));
                        let remove = ui.interact(cross, Id::new(("music-row-remove", entry.id)), Sense::click());
                        hover_circle(ui.painter(), &remove, cross);
                        paint_cross(ui.painter(), cross.center(), 5.5, TEXT);
                        if remove.on_hover_text("Remove from the queue").clicked() {
                            actions.push(Action::Remove(index));
                            continue;
                        }
                    } else {
                        painter.text(
                            Pos2::new(rect.right() - 14.0, rect.center().y),
                            Align2::RIGHT_CENTER,
                            length,
                            FontId::proportional(12.0),
                            DIM,
                        );
                    }

                    if response.drag_started() {
                        self.dragging = Some(index);
                    } else if response.clicked() {
                        actions.push(Action::Play(entry.id));
                    }
                }
            });

        // Dragging: a line where the song would go.
        if let (Some(from), Some(pointer)) = (self.dragging, pointer) {
            let mut target = row_rects.len();

            for (index, rect) in row_rects.iter().enumerate() {
                if pointer.y < rect.center().y {
                    target = index;
                    break;
                }
            }

            let line_y = match row_rects.get(target) {
                Some(rect) => rect.top(),
                None => row_rects.last().map(|rect| rect.bottom()).unwrap_or(list.top()),
            };

            if target != from && target != from + 1 {
                let line_y = line_y.clamp(list.top(), list.bottom());
                ui.painter_at(list).line_segment(
                    [Pos2::new(list.left() + 8.0, line_y), Pos2::new(list.right() - 8.0, line_y)],
                    Stroke::new(2.0, ACCENT),
                );
            }

            drop_at = Some(target);
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }

        if released {
            if let (Some(from), Some(to)) = (self.dragging.take(), drop_at) {
                actions.push(Action::Move(from, to));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Drawn icons
// ---------------------------------------------------------------------------

fn hover_circle(painter: &egui::Painter, response: &egui::Response, rect: Rect) {
    if response.hovered() {
        painter.circle_filled(rect.center(), rect.width() / 2.0, Color32::from_white_alpha(18));
    }
}

fn paint_play(painter: &egui::Painter, c: Pos2, size: f32, color: Color32) {
    let h = size / 2.0;
    painter.add(Shape::convex_polygon(
        vec![
            Pos2::new(c.x - h * 0.7, c.y - h),
            Pos2::new(c.x + h * 0.95, c.y),
            Pos2::new(c.x - h * 0.7, c.y + h),
        ],
        color,
        Stroke::NONE,
    ));
}

fn paint_pause(painter: &egui::Painter, c: Pos2, size: f32, color: Color32) {
    let h = size / 2.0;
    let w = size * 0.28;
    for x in [c.x - h * 0.55, c.x + h * 0.55] {
        painter.rect_filled(Rect::from_center_size(Pos2::new(x, c.y), Vec2::new(w, size)), CornerRadius::same(1), color);
    }
}

/// Previous (|◀) or next (▶|).
fn paint_skip(painter: &egui::Painter, c: Pos2, size: f32, forward: bool, color: Color32) {
    let h = size / 2.0;
    let s = if forward { 1.0 } else { -1.0 };
    painter.add(Shape::convex_polygon(
        vec![
            Pos2::new(c.x - s * h * 0.8, c.y - h),
            Pos2::new(c.x + s * h * 0.6, c.y),
            Pos2::new(c.x - s * h * 0.8, c.y + h),
        ],
        color,
        Stroke::NONE,
    ));
    painter.rect_filled(
        Rect::from_center_size(Pos2::new(c.x + s * h * 0.75, c.y), Vec2::new(size * 0.16, size)),
        CornerRadius::same(1),
        color,
    );
}

fn arrow_head(painter: &egui::Painter, tip: Pos2, direction: Vec2, size: f32, color: Color32) {
    let d = direction.normalized();
    let n = Vec2::new(-d.y, d.x);
    let back = tip - d * size;
    painter.add(Shape::convex_polygon(
        vec![tip, back + n * size * 0.6, back - n * size * 0.6],
        color,
        Stroke::NONE,
    ));
}

fn paint_shuffle(painter: &egui::Painter, c: Pos2, size: f32, color: Color32) {
    let h = size / 2.0;
    let stroke = Stroke::new(1.8, color);
    let left = c.x - h;
    let right = c.x + h * 0.6;
    let (top, bottom) = (c.y - h * 0.55, c.y + h * 0.55);

    for (from, to) in [(top, bottom), (bottom, top)] {
        painter.add(Shape::line(
            vec![
                Pos2::new(left, from),
                Pos2::new(left + h * 0.5, from),
                Pos2::new(right - h * 0.5, to),
                Pos2::new(right, to),
            ],
            stroke,
        ));
        arrow_head(painter, Pos2::new(c.x + h, to), Vec2::new(1.0, 0.0), h * 0.45, color);
    }
}

fn paint_repeat(painter: &egui::Painter, c: Pos2, size: f32, repeat: Repeat, color: Color32) {
    let h = size / 2.0;
    let stroke = Stroke::new(1.8, color);
    let (l, r, t, b) = (c.x - h, c.x + h, c.y - h * 0.55, c.y + h * 0.55);

    painter.add(Shape::line(vec![Pos2::new(l, c.y + h * 0.1), Pos2::new(l, t), Pos2::new(r - h * 0.35, t)], stroke));
    arrow_head(painter, Pos2::new(r, t), Vec2::new(1.0, 0.0), h * 0.45, color);
    painter.add(Shape::line(vec![Pos2::new(r, c.y - h * 0.1), Pos2::new(r, b), Pos2::new(l + h * 0.35, b)], stroke));
    arrow_head(painter, Pos2::new(l, b), Vec2::new(-1.0, 0.0), h * 0.45, color);

    if repeat == Repeat::One {
        // A small "1" badge at the top right.
        let badge = Pos2::new(r + h * 0.2, t - h * 0.35);
        painter.circle_filled(badge, h * 0.68, color);
        painter.text(badge, Align2::CENTER_CENTER, "1", FontId::proportional(h * 1.05), BACKGROUND);
    }
}

fn paint_speaker(painter: &egui::Painter, c: Pos2, size: f32, muted: bool, color: Color32) {
    let h = size / 2.0;
    let x = c.x - h * 0.5;
    painter.add(Shape::convex_polygon(
        vec![
            Pos2::new(x - h * 0.7, c.y - h * 0.35),
            Pos2::new(x - h * 0.2, c.y - h * 0.35),
            Pos2::new(x + h * 0.45, c.y - h),
            Pos2::new(x + h * 0.45, c.y + h),
            Pos2::new(x - h * 0.2, c.y + h * 0.35),
            Pos2::new(x - h * 0.7, c.y + h * 0.35),
        ],
        color,
        Stroke::NONE,
    ));

    let stroke = Stroke::new(1.6, color);
    let right = Pos2::new(c.x + h * 0.55, c.y);

    if muted {
        let d = h * 0.4;
        painter.line_segment([right + Vec2::new(-d, -d), right + Vec2::new(d, d)], stroke);
        painter.line_segment([right + Vec2::new(-d, d), right + Vec2::new(d, -d)], stroke);
    } else {
        for radius in [h * 0.45, h * 0.85] {
            let points: Vec<Pos2> = (-4..=4)
                .map(|step| {
                    let angle = step as f32 * 0.17;
                    Pos2::new(x + h * 0.45 + radius * angle.cos(), c.y + radius * angle.sin())
                })
                .collect();
            painter.add(Shape::line(points, stroke));
        }
    }
}

fn paint_queue_icon(painter: &egui::Painter, c: Pos2, size: f32, color: Color32) {
    let h = size / 2.0;
    for (index, y) in [c.y - h * 0.6, c.y, c.y + h * 0.6].into_iter().enumerate() {
        let left = if index == 0 { c.x - h } else { c.x - h * 0.5 };
        painter.line_segment([Pos2::new(left, y), Pos2::new(c.x + h, y)], Stroke::new(1.8, color));
    }
}

fn paint_cross(painter: &egui::Painter, c: Pos2, half: f32, color: Color32) {
    let stroke = Stroke::new(1.6, color);
    painter.line_segment([c + Vec2::new(-half, -half), c + Vec2::new(half, half)], stroke);
    painter.line_segment([c + Vec2::new(-half, half), c + Vec2::new(half, -half)], stroke);
}

/// Two beamed eighth notes: the placeholder when a song has no cover.
pub(crate) fn paint_note(painter: &egui::Painter, c: Pos2, size: f32, color: Color32) {
    let head_rx = size * 0.16;
    let head_ry = size * 0.12;
    let stem = Stroke::new((size * 0.045).max(1.5), color);
    let heads = [Pos2::new(c.x - size * 0.28, c.y + size * 0.3), Pos2::new(c.x + size * 0.3, c.y + size * 0.22)];
    let tops = [Pos2::new(c.x - size * 0.28 + head_rx * 0.85, c.y - size * 0.35), Pos2::new(c.x + size * 0.3 + head_rx * 0.85, c.y - size * 0.43)];

    for head in heads {
        let points: Vec<Pos2> = (0..24)
            .map(|step| {
                let angle = step as f32 / 24.0 * std::f32::consts::TAU;
                let (x, y) = (head_rx * angle.cos(), head_ry * angle.sin());
                // Tilted a little, like a printed note head.
                let tilt: f32 = -0.35;
                Pos2::new(head.x + x * tilt.cos() - y * tilt.sin(), head.y + x * tilt.sin() + y * tilt.cos())
            })
            .collect();
        painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
    }

    for (head, top) in heads.iter().zip(tops) {
        painter.line_segment([Pos2::new(top.x, head.y - head_ry * 0.3), top], stem);
    }

    let beam = size * 0.1;
    painter.add(Shape::convex_polygon(
        vec![tops[0], tops[1], tops[1] + Vec2::new(0.0, beam), tops[0] + Vec2::new(0.0, beam)],
        color,
        Stroke::NONE,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    fn names(queue: &Queue) -> Vec<String> {
        queue.entries().iter().map(|entry| entry.path.to_string_lossy().into_owned()).collect()
    }

    fn name_of(queue: &Queue, id: Option<u64>) -> Option<String> {
        id.and_then(|id| queue.path_of(id)).map(|path| path.to_string_lossy().into_owned())
    }

    #[test]
    fn play_goes_to_the_top_and_earlier_songs_stay_below() {
        let mut queue = Queue::new(7);
        let a = queue.play_now(paths(&["a"])).unwrap();
        queue.set_current(a, true);
        let b = queue.play_now(paths(&["b"])).unwrap();
        queue.set_current(b, true);
        assert_eq!(names(&queue), ["b", "a"]);

        // After b ends, a comes next; after a, nothing (Repeat Off).
        let next = queue.next(false, Repeat::Off, true);
        assert_eq!(name_of(&queue, next).as_deref(), Some("a"));
        queue.set_current(next.unwrap(), true);
        assert_eq!(queue.next(false, Repeat::Off, true), None);
        let wrapped = queue.next(false, Repeat::All, true);
        assert_eq!(name_of(&queue, wrapped).as_deref(), Some("b"));
    }

    #[test]
    fn several_at_once_keep_their_order_and_queued_songs_move_up() {
        let mut queue = Queue::new(7);
        queue.add(paths(&["x", "y"]));
        let first = queue.play_now(paths(&["a", "y", "b"]));
        assert_eq!(name_of(&queue, first).as_deref(), Some("a"));
        assert_eq!(names(&queue), ["a", "y", "b", "x"]);
        assert!(queue.add(paths(&["a", "z"])).len() == 1);
        assert_eq!(names(&queue), ["a", "y", "b", "x", "z"]);
    }

    #[test]
    fn repeat_one_and_the_next_button() {
        let mut queue = Queue::new(7);
        let ids = queue.add(paths(&["a", "b"]));
        queue.set_current(ids[0], true);
        assert_eq!(queue.next(false, Repeat::One, true), Some(ids[0]));
        // The Next button skips even with Repeat One.
        assert_eq!(queue.next(false, Repeat::One, false), Some(ids[1]));
    }

    #[test]
    fn previous_follows_history_then_the_queue() {
        let mut queue = Queue::new(7);
        let ids = queue.add(paths(&["a", "b", "c"]));
        queue.set_current(ids[0], true);
        queue.set_current(ids[2], true);
        // c was jumped to from a: Previous goes back to a, not b.
        let back = queue.previous(false, Repeat::Off).unwrap();
        assert_eq!(back, ids[0]);
        queue.set_current(back, false);
        // Nothing older: a is at the top, so nothing before it.
        assert_eq!(queue.previous(false, Repeat::Off), None);
        assert_eq!(queue.previous(false, Repeat::All), Some(ids[2]));
    }

    #[test]
    fn shuffle_plays_everything_once_per_round() {
        let mut queue = Queue::new(12345);
        let ids = queue.add(paths(&["a", "b", "c", "d", "e"]));
        queue.set_current(ids[0], true);
        queue.restart_round();

        let mut seen = vec![ids[0]];
        while let Some(id) = queue.next(true, Repeat::Off, true) {
            assert!(!seen.contains(&id), "played twice in one round");
            seen.push(id);
            queue.set_current(id, true);
        }
        assert_eq!(seen.len(), 5);
        // Repeat All starts a new round.
        assert!(queue.next(true, Repeat::All, true).is_some());
    }

    #[test]
    fn folders_become_their_songs_in_order() {
        let root = std::env::temp_dir().join(format!("yuva-music-walk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for file in [
            "B/Band Two/02 b.mp3",
            "B/Band Two/01 a.flac",
            "B/Band One/Album/01 x.ogg",
            "B/Band One/cover.jpg",
            "B/Band One/00 single.mp3",
            "B/.hidden/no.mp3",
        ] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"").unwrap();
        }

        let songs = expand_folders(vec![root.join("B")]);
        let names: Vec<String> = songs
            .iter()
            .map(|path| path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(
            names,
            ["B/Band One/00 single.mp3", "B/Band One/Album/01 x.ogg", "B/Band Two/01 a.flac", "B/Band Two/02 b.mp3"]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn moving_and_removing() {
        let mut queue = Queue::new(7);
        let ids = queue.add(paths(&["a", "b", "c", "d"]));
        queue.move_entry(0, 3);
        assert_eq!(names(&queue), ["b", "c", "a", "d"]);
        queue.move_entry(3, 0);
        assert_eq!(names(&queue), ["d", "b", "c", "a"]);
        queue.move_entry(1, 4);
        assert_eq!(names(&queue), ["d", "c", "a", "b"]);

        queue.set_current(ids[2], true); // c
        queue.remove(1);
        assert_eq!(queue.current(), None);
        // With the current song gone, Next starts from the top.
        let next = queue.next(false, Repeat::Off, false);
        assert_eq!(name_of(&queue, next).as_deref(), Some("d"));
    }
}

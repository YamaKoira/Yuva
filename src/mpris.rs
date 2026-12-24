//! Media keys on Linux: Music mode shows up as a player on the session bus (MPRIS). The desktop sends it the
//! keyboard's media keys, and shows the song in its own media controls (Plasma's panel, the lock screen).
//!
//! A child of music.rs. Uses the D-Bus library egui already brings along.

use super::{Command, Repeat, Shared, file_title, lock};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, mpsc::Sender},
    time::Duration,
};
use zbus::zvariant::{ObjectPath, Value};

const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

struct Root;

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {}
    fn quit(&self) {}

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn identity(&self) -> &str {
        "Yuva"
    }
    /// yuva.desktop: where the desktop finds the icon.
    #[zbus(property)]
    fn desktop_entry(&self) -> &str {
        "yuva"
    }
    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        Vec::new()
    }
    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        Vec::new()
    }
}

struct Player {
    commands: Sender<Command>,
    shared: Arc<Mutex<Shared>>,
}

impl Player {
    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn next(&self) {
        self.send(Command::Next);
    }
    fn previous(&self) {
        self.send(Command::Previous);
    }
    fn pause(&self) {
        self.send(Command::Pause);
    }
    fn play_pause(&self) {
        self.send(Command::TogglePause);
    }
    /// Like the Stop key on Windows: a pause, the queue and the place in the song stay.
    fn stop(&self) {
        self.send(Command::Pause);
    }
    fn play(&self) {
        if status(&lock(&self.shared)) != "Playing" {
            self.send(Command::TogglePause);
        }
    }
    /// Times are in microseconds.
    fn seek(&self, offset: i64) {
        let position = lock(&self.shared).position;
        self.send(Command::Seek((position + offset as f64 / 1e6).max(0.0)));
    }
    fn set_position(&self, track: ObjectPath<'_>, position: i64) {
        // For a song that isn't on anymore: too late.
        if track == track_path(&lock(&self.shared)) {
            self.send(Command::Seek((position as f64 / 1e6).max(0.0)));
        }
    }
    fn open_uri(&self, _uri: &str) {}

    #[zbus(property)]
    fn playback_status(&self) -> &str {
        status(&lock(&self.shared))
    }
    #[zbus(property)]
    fn loop_status(&self) -> &str {
        match lock(&self.shared).repeat {
            Repeat::Off => "None",
            Repeat::All => "Playlist",
            Repeat::One => "Track",
        }
    }
    #[zbus(property)]
    fn shuffle(&self) -> bool {
        lock(&self.shared).shuffle
    }
    #[zbus(property)]
    fn metadata(&self) -> HashMap<&'static str, Value<'static>> {
        metadata(&lock(&self.shared))
    }
    #[zbus(property)]
    fn volume(&self) -> f64 {
        lock(&self.shared).volume / 100.0
    }
    #[zbus(property)]
    fn position(&self) -> i64 {
        (lock(&self.shared).position * 1e6) as i64
    }
    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_play(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_pause(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_seek(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
}

fn status(shared: &Shared) -> &'static str {
    match (shared.stopped, shared.paused) {
        (true, _) => "Stopped",
        (false, true) => "Paused",
        (false, false) => "Playing",
    }
}

fn track_path(shared: &Shared) -> ObjectPath<'static> {
    let id = shared.queue.current().unwrap_or(0);
    ObjectPath::try_from(format!("/yuva/track/{id}")).unwrap_or_default()
}

fn metadata(shared: &Shared) -> HashMap<&'static str, Value<'static>> {
    let mut data = HashMap::new();
    data.insert("mpris:trackid", Value::from(track_path(shared)));
    let Some(path) = shared.queue.current().and_then(|id| shared.queue.path_of(id)) else {
        return data;
    };
    let info = shared.infos.get(path).cloned().unwrap_or_default();
    data.insert("xesam:title", Value::from(info.title.unwrap_or_else(|| file_title(Path::new(path)))));
    if let Some(artist) = info.artist {
        data.insert("xesam:artist", Value::from(vec![artist]));
    }
    if let Some(album) = info.album {
        data.insert("xesam:album", Value::from(album));
    }
    if let Some(seconds) = shared.duration.or(info.duration) {
        data.insert("mpris:length", Value::from((seconds * 1e6) as i64));
    }
    data
}

fn serve(commands: Sender<Command>, shared: Arc<Mutex<Shared>>) -> zbus::Result<()> {
    let player = Player { commands, shared: Arc::clone(&shared) };
    let connection = zbus::blocking::connection::Builder::session()?
        // A name of its own per process: another Yuva may have one too.
        .name(format!("org.mpris.MediaPlayer2.yuva.instance{}", std::process::id()))?
        .serve_at(PATH, Root)?
        .serve_at(PATH, player)?
        .build()?;
    tracing::debug!("Media keys through MPRIS");

    // The desktop is told when the song, or whether it's playing, changes.
    let mut told = String::new();
    loop {
        std::thread::sleep(Duration::from_millis(400));
        let (state, song) = {
            let shared = lock(&shared);
            (status(&shared), metadata(&shared))
        };
        let mut parts: Vec<String> = song.iter().map(|(key, value)| format!("{key}={value:?}")).collect();
        parts.sort();
        let now = format!("{state} {}", parts.join(" "));
        if now == told {
            continue;
        }
        told = now;
        let changed = HashMap::from([("PlaybackStatus", Value::from(state)), ("Metadata", Value::from(song))]);
        connection.emit_signal(
            None::<&str>,
            PATH,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &(PLAYER, changed, Vec::<&str>::new()),
        )?;
    }
}

pub(super) fn spawn(commands: Sender<Command>, shared: Arc<Mutex<Shared>>) {
    let _ = std::thread::Builder::new().name("music-mpris".to_owned()).spawn(move || {
        if let Err(error) = serve(commands, shared) {
            tracing::warn!(error = %error, "No media keys: the session bus isn't available");
        }
    });
}

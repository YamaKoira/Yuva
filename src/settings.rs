//! Saved settings and the small enums the settings window uses.

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum BackgroundStyle {
    #[default]
    Solid,
    Checkerboard,
}

/// How images are ordered in a folder (Settings > Sort by).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SortBy {
    #[default]
    Filename,
    FileType,
    /// Images, then animated images, then videos, then sound files (as Yile's "Media type"), each by name.
    MediaType,
    /// Whatever Yile shows the folder in (its remembered sort and grouping for it, see yile_order.rs).
    Yile,
}

/// How the folder view lays out its items (like Yile's views).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum GalleryView {
    /// One row per item, with Type / Size / Modified columns.
    #[default]
    Details,
    /// Small icon and name, several items side by side.
    List,
    /// Big icons and thumbnails in a grid.
    Icons,
}

/// Where Yuva opens its folder view when started without a file.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum StartFolder {
    /// The user's home folder.
    #[default]
    Home,
    /// The folder chosen in Settings (`start_folder_path`).
    Fixed,
    /// Wherever Yuva was last (folder view or the open file's folder).
    Last,
}

/// Where the picture window opens (Music mode keeps its own place either way).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) enum WindowStart {
    /// The size and place it had when Yuva last closed.
    #[default]
    Remember,
    /// Centred on the main screen, at the size it last had.
    Centered,
}

/// Right-click while dragging a file out toggles copy / move (Windows).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DragToggle {
    Off,
    /// Edit the drag thread's keyboard-state table.
    #[default]
    ThreadState,
    /// Hold down a real Ctrl or Shift key.
    KeyInjection,
}

impl DragToggle {
    /// The value the `drag` crate expects.
    pub(crate) fn drag_mode(self) -> u8 {
        match self {
            DragToggle::Off => 0,
            DragToggle::ThreadState => 1,
            DragToggle::KeyInjection => 2,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub(crate) struct Settings {
    pub(crate) background_style: BackgroundStyle,
    /// Solid background colour as `#RRGGBB`.
    pub(crate) background_hex: String,
    pub(crate) favorites_dir: String,
    pub(crate) wrap_around: bool,
    pub(crate) sort_by: SortBy,
    /// Right-click while dragging toggles copy / move.
    pub(crate) drag_toggle: DragToggle,
    /// Run the drag-out on its own thread, so a playing video keeps playing.
    /// Off: the old way (the video lets go of its file during the drag).
    pub(crate) keep_playing_while_dragging: bool,
    /// Leave videos out of the folder view and navigation when off.
    pub(crate) show_videos: bool,
    pub(crate) video_loop: bool,
    /// Remembers the last mute state, so "start muted" is just that.
    pub(crate) video_muted: bool,
    pub(crate) video_volume: f64,
    pub(crate) video_click_to_pause: bool,
    /// GPU decoding for videos (falls back to software when off).
    pub(crate) video_hwdec: bool,
    /// Extra mpv options, e.g. `audio-buffer=0.05`, applied when a video opens.
    pub(crate) video_extra_options: String,
    /// ffmpeg for video and animation conversions (empty: PATH, or next to yuva.exe).
    pub(crate) ffmpeg_path: String,
    /// The Editor's options, remembered between runs.
    pub(crate) yut_options: EditorOptions,
    /// Right-click > Compress puts the finished file on the clipboard.
    pub(crate) compress_copy: bool,
    /// Mipmaps for images, so large pictures look smooth when zoomed out.
    pub(crate) smooth_downscaling: bool,
    /// On top of the mipmaps: resample the picture to its exact on-screen size
    /// (Lanczos) once the view settles. Sharper, and no jaggies on fine lines.
    pub(crate) hq_downscaling: bool,
    /// Images preloaded on each side of the current one.
    /// Delete into Yile's trash (`<drive>\.ycore\trash`, restorable from Yile) instead of the Recycle Bin.
    pub(crate) use_yile_trash: bool,
    /// Show Yile's cached thumbnail right away while the full image is still loading.
    pub(crate) use_yile_thumbnails: bool,
    pub(crate) preload_distance: u32,
    /// Memory for the decoded-image cache, in megabytes.
    pub(crate) cache_megabytes: u32,
    /// Programs used by right-click > Open in editor.
    pub(crate) image_editor: String,
    pub(crate) video_editor: String,
    /// Folder view layout, remembered.
    pub(crate) gallery_view: GalleryView,
    /// Icon size in the folder view's Icons layout (Ctrl + mouse wheel changes it).
    pub(crate) gallery_icon_size: f32,
    /// Folders with files directly inside get a sheet of paper on their icon (as in Yile).
    pub(crate) loose_marker: bool,
    /// Sound files are listed in the folder view and play like videos.
    pub(crate) include_audio: bool,
    /// Music mode: volume (0-100), shuffle and repeat, remembered.
    pub(crate) music_volume: f64,
    pub(crate) music_shuffle: bool,
    pub(crate) music_repeat: crate::music::Repeat,
    /// Music mode's own window: [x, y, width, height] in points (pictures and videos keep theirs).
    pub(crate) music_window: Option<[f32; 4]>,
    /// The system titlebar instead of Yuva's own (which hides over pictures and videos).
    pub(crate) system_titlebar: bool,
    /// Yuva's titlebar stays over pictures and videos, which move down below it (Lock / L).
    pub(crate) titlebar_locked: bool,
    /// "36 / 8374" pill in the top-left corner (with the titlebar, and briefly after each change).
    pub(crate) counter_pill: bool,
    /// The counter pill is pinned (keeps showing), remembered.
    pub(crate) counter_pinned: bool,
    /// Where the picture window opens: where it last was, or centred.
    pub(crate) window_start: WindowStart,
    /// "Centered" start: largest window width / height, in percent of the screen.
    pub(crate) centered_max_w: f32,
    pub(crate) centered_max_h: f32,
    /// The picture window never opens smaller than this (making it smaller afterwards is fine).
    pub(crate) start_min_w: f32,
    pub(crate) start_min_h: f32,
    /// Open at exactly that size every time, whatever size the window last had.
    pub(crate) start_size_always: bool,
    /// Tile-aware windows: "Open in new instance" from a window snapped to one side (or
    /// maximised) opens the new one right on top of it.
    pub(crate) tile_spawn: bool,
    /// Yile snapped to one half of the screen: a new Yuva opens on the other half.
    pub(crate) tile_with_yile: bool,
    /// Started without a file: the folder view opens here.
    pub(crate) start_folder: StartFolder,
    /// The fixed start folder (StartFolder::Fixed).
    pub(crate) start_folder_path: String,
    /// The folder Yuva was last in (for StartFolder::Last; kept up to date always).
    pub(crate) last_folder: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            background_style: BackgroundStyle::Solid,
            background_hex: "#000000".to_owned(),
            favorites_dir: String::new(),
            wrap_around: true,
            sort_by: SortBy::Filename,
            drag_toggle: DragToggle::ThreadState,
            keep_playing_while_dragging: true,
            show_videos: true,
            video_loop: true,
            video_muted: false,
            video_volume: 70.0,
            video_click_to_pause: true,
            video_hwdec: true,
            video_extra_options: String::new(),
            ffmpeg_path: String::new(),
            yut_options: EditorOptions::default(),
            compress_copy: true,
            smooth_downscaling: true,
            hq_downscaling: true,
            use_yile_trash: false,
            use_yile_thumbnails: true,
            preload_distance: DEFAULT_PRELOAD_DISTANCE,
            cache_megabytes: DEFAULT_CACHE_MEGABYTES,
            image_editor: String::new(),
            video_editor: String::new(),
            gallery_view: GalleryView::Details,
            gallery_icon_size: 96.0,
            loose_marker: true,
            include_audio: false,
            music_volume: 70.0,
            music_shuffle: false,
            music_repeat: crate::music::Repeat::Off,
            music_window: None,
            system_titlebar: false,
            titlebar_locked: false,
            counter_pill: true,
            counter_pinned: false,
            window_start: WindowStart::Remember,
            centered_max_w: 80.0,
            centered_max_h: 80.0,
            start_min_w: 800.0,
            start_min_h: 600.0,
            start_size_always: false,
            tile_spawn: false,
            tile_with_yile: false,
            start_folder: StartFolder::Home,
            start_folder_path: String::new(),
            last_folder: String::new(),
        }
    }
}

/// What the Browse buttons in Settings are choosing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickTarget {
    FavoritesFolder,
    StartFolder,
    ImageEditor,
    VideoEditor,
    Ffmpeg,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsTab {
    General,
    Controls,
    About,
}

/// Accepts `#RRGGBB`, `RRGGBB`, `#RGB` and `RGB`.
pub(crate) fn parse_hex_color(text: &str) -> Option<egui::Color32> {
    let digits = text.trim().trim_start_matches('#');

    if !digits.is_ascii() {
        return None;
    }

    let byte = |range: std::ops::Range<usize>| u8::from_str_radix(&digits[range], 16).ok();

    match digits.len() {
        6 => Some(egui::Color32::from_rgb(
            byte(0..2)?,
            byte(2..4)?,
            byte(4..6)?,
        )),
        3 => {
            let nibble = |index: usize| byte(index..index + 1).map(|value| value * 17);
            Some(egui::Color32::from_rgb(nibble(0)?, nibble(1)?, nibble(2)?))
        }
        _ => None,
    }
}

impl Settings {
    /// The "Centered" size limits as shares of the screen (width, height), kept sane.
    /// With "Always this size" only the screen itself limits it.
    pub(crate) fn centered_shares(&self) -> (f32, f32) {
        if self.start_size_always {
            return (1.0, 1.0);
        }
        let share = |p: f32| if p.is_finite() { p.clamp(10.0, 100.0) / 100.0 } else { 0.8 };
        (share(self.centered_max_w), share(self.centered_max_h))
    }

    /// The smallest size the picture window opens at, kept sane.
    pub(crate) fn min_start_size(&self) -> Vec2 {
        let side = |value: f32, least: f32| if value.is_finite() { value.clamp(least, 10_000.0) } else { least };
        Vec2::new(side(self.start_min_w, MIN_WINDOW_SIZE.x), side(self.start_min_h, MIN_WINDOW_SIZE.y))
    }
}

/// Several Yuva windows are open at once, and each writes the whole settings file. So before writing, take what the
/// file says now and put only this window's own changes on top: `mine` where it differs from `base` (what this window
/// last read or wrote), everything else from `disk`. Without it, closing an old window brought its old settings back.
pub(crate) fn merge_settings(base: &Settings, mine: &Settings, disk: Settings) -> Settings {
    let fields = |settings: &Settings| match serde_json::to_value(settings) {
        Ok(serde_json::Value::Object(map)) => Some(map),
        _ => None,
    };

    let merged = || -> Option<Settings> {
        let (base, mine, mut merged) = (fields(base)?, fields(mine)?, fields(&disk)?);

        for (name, value) in mine {
            // Every window keeps its own folder (taking over each other's, two windows would write it back and
            // forth for as long as both are open).
            if base.get(&name) != Some(&value) || name == "last_folder" {
                merged.insert(name, value);
            }
        }

        serde_json::from_value(serde_json::Value::Object(merged)).ok()
    };

    merged().unwrap_or_else(|| mine.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_windows_keep_each_others_changes() {
        let base = Settings::default();
        // One window changed the background, the other (open since before that) the volume.
        let mut disk = base.clone();
        disk.background_hex = "#123456".to_owned();
        disk.sort_by = SortBy::Yile;
        let mut mine = base.clone();
        mine.video_volume = 33.5;
        mine.music_window = Some([1.0, 2.5, 900.0, 560.0]);

        let merged = merge_settings(&base, &mine, disk);
        assert_eq!(merged.background_hex, "#123456");
        assert!(merged.sort_by == SortBy::Yile);
        assert_eq!(merged.video_volume, 33.5);
        assert_eq!(merged.music_window, Some([1.0, 2.5, 900.0, 560.0]));
    }

    #[test]
    fn a_window_that_changed_nothing_writes_nothing_new() {
        let base = Settings::default();
        let mut disk = base.clone();
        disk.wrap_around = false;
        disk.favorites_dir = "D:\\Fav".to_owned();
        assert!(merge_settings(&base, &base, disk.clone()) == disk);
        // Both changed the same one: the later one counts.
        let mut mine = base.clone();
        mine.favorites_dir = "E:\\Mine".to_owned();
        assert_eq!(merge_settings(&base, &mine, disk).favorites_dir, "E:\\Mine");
    }

    #[test]
    fn hex_colours() {
        assert_eq!(parse_hex_color("#fff"), Some(egui::Color32::WHITE));
        assert_eq!(parse_hex_color("0a0B0c"), Some(egui::Color32::from_rgb(10, 11, 12)));
        assert_eq!(parse_hex_color("#12"), None);
        assert_eq!(parse_hex_color("ääö"), None);
    }
}

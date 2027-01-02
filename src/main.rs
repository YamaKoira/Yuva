#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{
    collections::HashSet,
    error::Error,
    fs::{self, File},
    io::BufReader,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    time::{Duration, Instant},
};
use eframe::egui;

use egui::{Align2, ColorImage, FontId, Pos2, Rect, TextureHandle, Vec2};
use image::metadata::Orientation;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

mod video;
mod file_actions;
mod input;
mod navigation;
mod properties_window;
mod settings_window;
mod video_ui;
mod viewer;
mod dialog_window;
mod yile_link;
mod yile_order;

mod convert;
mod jobs;
mod crop;
mod editor;
mod edit_panel;
mod side_panel;
mod blur;
mod decode;
mod hq_scale;
mod favorites;
mod fonts;
mod gallery;
mod gallery_icons;
mod files;
mod formatting;
mod loader;
mod logging;
mod paint;
mod platform;
mod properties;
mod rotate;
mod settings;
mod wallpaper;
mod music;
mod instance;
mod follow;
mod titlebar;
mod overlays;
mod dirwatch;
mod gallery_ops;
mod tile;
mod window_size;
mod ycore;
mod anonlog;
#[cfg(target_os = "linux")]
mod wl_dnd;
// Linux: the same drag-out calls as the `drag` crate's on Windows, done with wl_dnd.
#[cfg(target_os = "linux")]
#[path = "linux_drag.rs"]
mod drag;

use convert::*;
use crop::*;
use decode::*;
use editor::*;
use titlebar::*;
use overlays::*;
use hq_scale::*;
use favorites::*;
use gallery::*;
use files::*;
use formatting::*;
use loader::*;
use logging::*;
use paint::*;
use platform::*;
use properties::*;
use rotate::*;
use settings::*;
use side_panel::*;

use video::VideoPlayer;

use image::{AnimationDecoder, ImageDecoder};

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(any(windows, target_os = "linux"))]
const TRANSPARENT_DRAG_PREVIEW: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
    8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 8, 215, 99, 248, 207,
    192, 240, 31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
    96, 130,
];

const FIT_TOLERANCE: f32 = 1.001;

/// The window can't be made smaller than this (the titlebar and its buttons still fit).
const MIN_WINDOW_SIZE: Vec2 = Vec2::new(420.0, 320.0);

const MAX_ZOOM: f32 = 50.0;

const MAX_TEXTURE_DIMENSION: u32 = 8192;

const MOVE_CHECK_INTERVAL: Duration = Duration::from_millis(100);

#[cfg_attr(not(windows), allow(dead_code))]
const MOVE_CHECK_TIMEOUT: Duration = Duration::from_secs(2);

/// Default size of the decoded-image cache (adjustable in Settings).
const DEFAULT_CACHE_MEGABYTES: u32 = 768;

/// Default number of images preloaded on each side of the current one.
const DEFAULT_PRELOAD_DISTANCE: u32 = 2;

/// Only show "Loading..." if an image takes longer than this.
const LOADING_INDICATOR_DELAY: Duration = Duration::from_millis(150);

const NOTICE_SHORT: Duration = Duration::from_millis(1400);

const NOTICE_ERROR: Duration = Duration::from_millis(1800);

/// Longest file name shown in the title bar before it is cut with "...".
const MAX_TITLE_NAME_CHARS: usize = 40;

/// The window icon is compiled into the program; the file lives in the project
/// folder next to build.bat.
const WINDOW_ICON_ICO: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/yuva.ico"));

const SETTINGS_KEY: &str = "yuva-settings";

type BoxError = Box<dyn Error + Send + Sync>;

#[cfg_attr(not(windows), allow(dead_code))]
struct PendingMove {
    path: PathBuf,
    started_at: Instant,
    /// How long to wait for the source file to disappear.
    timeout: Duration,
}

/// A drag-out running on its own thread (see `start_drag_detached` in the
/// vendored drag crate), so the window keeps drawing and videos keep playing.
#[cfg(any(windows, target_os = "linux"))]
struct PendingDrag {
    rx: std::sync::mpsc::Receiver<Result<drag::DetachedDrop, String>>,
    kind: DragKind,
    /// Where egui last saw the pointer, for the fake button release.
    inside_pos: Pos2,
    started: Instant,
}

#[cfg(any(windows, target_os = "linux"))]
enum DragKind {
    /// The file on screen in the image view.
    Image(PathBuf),
    /// Selected files in the folder view.
    Gallery,
}

/// Every control, for the cheat sheet in the settings window.
const CONTROLS: &[(&str, &str)] = &[
    ("Left / Right", "Previous / next image"),
    ("Middle of the left / right side", "Click: previous / next image; right-click: previous / next folder (not while zoomed in)"),
    ("G or Gallery (top of the right-click menu)", "Folder view (G or Image button: back)"),
    ("Up button / Backspace", "Up one folder (in the folder view)"),
    ("Folder view: path bar", "Click a folder to jump there; click empty space to type or paste a path"),
    ("Folder view: click / Ctrl+click / Shift+click", "Select; double-click or Enter opens"),
    ("Folder view: Up / Down / Shift+Up / Ctrl+A", "Move / extend the selection / select all"),
    ("Folder view: drag", "Drag the selected files out (Ctrl: copy)"),
    ("Folder view: F2 / Delete / Shift+Delete / Insert", "Rename / trash / delete / copy to favorites"),
    ("Folder view: right-click", "Menu for the selected files"),
    ("Up or Home", "First image"),
    ("Down or End", "Last image"),
    ("Mouse wheel", "Zoom at the cursor"),
    ("Drag (zoomed in)", "Pan the image"),
    ("F, Fit (top of the right-click menu) or double-click", "Fill the window with the image (again: back to normal)"),
    ("Drag (fitted)", "Drag the file out (Ctrl copies, Shift moves)"),
    ("Drop a file on Yuva", "Open that image"),
    ("R / Shift+R", "Rotate right / left and save (JPEG, PNG)"),
    ("K (video)", "Compress: a Discord-sized copy of the whole video (queued; K again on it cancels)"),
    ("Esc with jobs running", "Cancel the newest conversion / compression (then Esc closes as usual)"),
    ("C", "Crop: images get a box and save name-crop; videos open the Editor with crop on"),
    ("Crop box", "Drag to draw, drag edges / inside to resize / move; Shift keeps the shape; Ctrl+drag pans"),
    ("Insert", "Copy to favorites"),
    ("F5", "Rescan the folder"),
    ("Delete", "Move to Trash"),
    ("Shift+Delete", "Delete permanently (asks first)"),
    ("F2", "Rename"),
    ("Alt+Enter", "Properties"),
    ("Right-click", "Context menu"),
    ("S", "Settings"),
    ("F1", "This controls page"),
    ("Top of the window", "Titlebar and image counter (show over the picture; double-click the bar to maximise)"),
    ("L or Lock in the titlebar", "Keep the titlebar; the picture moves down below it"),
    ("Pin on the image counter", "Keep the counter showing (until Yuva closes)"),
    ("Esc or middle-click", "Close Yuva"),
];

/// Video controls (listed with the others in Settings > Controls).
const VIDEO_CONTROLS: &[(&str, &str)] = &[
    ("Space", "Play / pause video"),
    ("Click video", "Play / pause (can be turned off in Settings)"),
    ("Shift+Left / Right", "Seek 5 seconds"),
    ("M", "Mute video"),
];

/// Music mode controls (a section of their own in Settings > Controls).
const MUSIC_CONTROLS: &[(&str, &str)] = &[
    ("Space", "Play / pause"),
    ("Left / Right", "Previous / next song"),
    ("Shift+Left / Right", "Seek 5 seconds"),
    ("Up / Down", "Volume"),
    ("M", "Mute"),
    ("Q", "Show the queue (narrow window)"),
    ("Queue: click / drag / X", "Play that song / move it / remove it"),
    ("Media keys", "Play / pause, next, previous, stop (pause)"),
    ("Drop sound files on Yuva", "Add them to the queue"),
    ("S / F1", "Settings / this page"),
];

// ---------------------------------------------------------------------------
// Application
// ---------------------------------------------------------------------------

/// The image we are waiting on from the loader.
struct Wanted {
    path: PathBuf,
    /// Index into `files`; `None` when opening from outside the list
    /// (startup argument or drag-and-drop), which triggers a folder rescan.
    index: Option<usize>,
    /// Direction to keep searching in if this image turns out unreadable.
    direction: isize,
    skips_left: usize,
    notice: Option<&'static str>,
    /// The same picture again, after another program changed it: zoom and place stay.
    reload: bool,
    started: Instant,
}

/// Where a video was when we let go of its file for a drag or delete.
struct VideoResume {
    path: PathBuf,
    position: Option<f64>,
    paused: bool,
}

enum VideoAction {
    TogglePause,
    SeekTo(f64),
    SetVolume(f64),
    ToggleMute,
}

struct RenameState {
    path: PathBuf,
    stem: String,
    extension: String,
    error: Option<String>,
    focused_once: bool,
    /// Naming a new folder (`path` is only the suggested name): nothing exists until it's confirmed, so Esc /
    /// Cancel leaves no folder behind.
    create: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MediaKind {
    Still,
    Animated,
    Video,
}

struct ScanTask {
    rx: Receiver<Vec<PathBuf>>,
    manual: bool,
}

/// Progress value meaning "running, but no percentage known".
const PROGRESS_UNKNOWN: u32 = u32::MAX;

/// The work a queued job does once its turn comes; it sends the result down the channel.
type JobWork = Box<dyn FnOnce(&yut::Cancel) -> Result<PathBuf, String> + Send>;

/// A conversion or compression. They wait in a queue and run one at a time
/// (see jobs.rs); each can be cancelled.
struct ConvertTask {
    /// The file being converted (K on the same video again cancels it).
    source: PathBuf,
    /// Set once the job has started (the queue runs the first job only).
    rx: Option<Receiver<Result<PathBuf, String>>>,
    /// Waiting for its turn: what to run.
    work: Option<JobWork>,
    cancel: yut::Cancel,
    /// "Compress", "To mp4"...
    label: String,
    /// Per-mille done (0..=1000) or `PROGRESS_UNKNOWN`. `None` for quick
    /// conversions that don't get a progress panel while they run.
    progress: Option<Arc<AtomicU32>>,
    started: Instant,
    /// What the finished notice says ("Converted", "Compressed").
    done_word: &'static str,
    /// Right-click > Compress / K (as opposed to Convert to).
    compress: bool,
    /// Put the result on the clipboard when it's done (compressing, see Settings).
    copy_result: bool,
}

struct FavoriteTask {
    rx: Receiver<Result<FavoriteOutcome, String>>,
}

struct RotationJob {
    paths: Vec<PathBuf>,
    rx: Receiver<Result<(), String>>,
    started: Instant,
}

enum MenuAction {
    Convert(&'static str),
    Rename,
    EditImage,
    EditVideo,
    Properties,
    Favorite,
    Settings,
    RotateRight,
    RotateLeft,
    Crop,
    Fit,
    Gallery,
    Editor,
    /// Discord-sized copy of the whole video, without the Editor.
    Compress,
    /// Set as wallpaper: every monitor (None) or one (Windows' monitor id).
    Wallpaper(Option<String>),
    WallpaperFit(wallpaper::Fit),
    Delete,
    Trash,
    NewInstance,
    /// Follow Yile: show what's selected in Yile (this window only).
    Follow,
}

struct Yuva {
    /// Yile's cached thumbnail of the image being loaded, shown until the full image is ready
    /// (the path it was looked up for, and the texture if the cache had one).
    preview: Option<(PathBuf, Option<TextureHandle>)>,
    /// Last primary click (target, time): own double-click detection, because egui keeps counting clicks across
    /// navigation, so the click after opening something would count as a triple click and never as a double.
    last_click: Option<(usize, Instant)>,
    texture: Option<TextureHandle>,
    current: Option<Arc<DecodedImage>>,
    current_frame: usize,
    last_frame: Instant,

    files: Vec<PathBuf>,
    current_file: usize,
    pending_moved_file: Option<PendingMove>,
    #[cfg(any(windows, target_os = "linux"))]
    pending_drag: Option<PendingDrag>,
    #[cfg(target_os = "linux")]
    wl_dnd_started: bool,
    #[cfg(target_os = "linux")]
    last_screen_size: Option<Vec2>,

    loader: Loader,
    wanted: Option<Wanted>,
    /// "Follow Yile" is on in this window (session only, see follow.rs).
    follow: Option<follow::Follower>,
    /// When Yile last sent something Yuva can't show ("Not media").
    follow_error: Option<Instant>,
    rotation: Option<RotationJob>,
    favorite_task: Option<FavoriteTask>,
    /// Whether the shown file is already in favorites (for the star), per path.
    favorite_known: Option<(PathBuf, bool)>,
    /// Our window (Windows), once known; 0 before the first frame.
    own_hwnd: isize,
    /// `--tile ...`: where this window goes on its first frame (tile-aware spawning).
    pending_tile: Option<tile::Place>,
    folder_pick: Option<(PickTarget, Receiver<Option<PathBuf>>)>,

    settings: Settings,
    /// What was last written to disk, to notice changes and save them at once.
    saved_settings: Settings,
    /// The window's last real size and place as saved (not a minimised one's, see window_size.rs).
    last_window: Option<String>,
    /// When this window last wrote them.
    settings_written: Option<Instant>,
    /// The smoothing the current texture was uploaded with.
    applied_smoothing: bool,
    settings_open: bool,
    settings_tab: SettingsTab,
    /// The folder view; `Some` while it is on screen.
    gallery: Option<Gallery>,
    /// Icons, folder pictures and thumbnails for the folder view (made when it first opens).
    gallery_icons: Option<gallery_icons::GalleryIcons>,
    /// (next re-read, stop) while files dragged out of the folder view may
    /// still be moving away.
    gallery_watch: Option<(Instant, Instant)>,
    /// Watches the folder on screen for changes made by other programs.
    dir_watch: Option<dirwatch::DirWatch>,
    /// A copy / move running in the background (folder view: paste, copy to, duplicate).
    transfer: Option<gallery_ops::TransferTask>,
    /// The running transfer is a cut-and-paste (clear the clipboard when it's done).
    transfer_cut: bool,
    /// The window was closed during a copy: it closes by itself once that's done.
    close_after_transfer: bool,
    /// "Copy / Move to folder…": the files, move?, and the folder dialog's answer.
    transfer_pick: Option<(Vec<PathBuf>, bool, Receiver<Option<PathBuf>>)>,
    /// Ctrl+V was down last frame (files on the clipboard never reach egui as a paste).
    paste_key_was_down: bool,
    properties: Option<FileProperties>,
    /// The panel Settings and Properties slide in on (see side_panel.rs).
    side_panel: SidePanel,
    rename: Option<RenameState>,
    /// Conversions and compressions: the first one runs, the rest wait (see jobs.rs).
    jobs: Vec<ConvertTask>,
    /// The Editor (cutting clips with Yut).
    editor: EditorState,
    /// Cropping the image on screen (File operation > Crop, or C).
    image_crop: Option<ImageCrop>,
    /// The panel at the bottom with the Editor's or the crop's settings.
    edit_panel: edit_panel::EditPanel,
    /// Setting the wallpaper in the background: the result (picture name, or the error).
    wallpaper_task: Option<Receiver<Result<String, String>>>,
    /// The picture resampled to its on-screen size (Settings: high-quality smoothing).
    hq: HqScale,
    /// The file the window title currently describes (the image on screen).
    title_path: Option<PathBuf>,
    /// The title last sent to the window, so it is only sent when it changes.
    last_title: String,
    /// A rescan of the folder running in the background.
    scan_task: Option<ScanTask>,
    /// The folder scan started when an image is opened from outside the list.
    open_scan: Option<(PathBuf, Receiver<Vec<PathBuf>>)>,
    refresh_requested: bool,
    last_refresh: Instant,
    started: Instant,
    window_logs: u8,
    /// Yuva's own titlebar (see titlebar.rs).
    titlebar: TitleBar,
    /// The image counter pill (see overlays.rs).
    counter: CounterPill,
    /// The file size pill (see overlays.rs).
    size_pill: SizePill,
    /// "3 / 120" for the image on screen (None in the folder view or with one file).
    position: Option<(usize, usize)>,
    /// What Yuva's titlebar shows (the window title, without the count when the pill has it).
    bar_title: String,

    gl: Option<Arc<eframe::glow::Context>>,
    gl_proc: Option<video::GlProc>,
    video: Option<VideoPlayer>,
    video_active: bool,
    video_init_failed: bool,
    video_scrubbing: bool,
    /// Hides the pointer over a playing video once it stops moving (see video_ui.rs).
    cursor_idle: video_ui::CursorIdle,
    video_resume: Option<VideoResume>,
    video_loaded_at: Option<Instant>,

    zoom_scale: Option<f32>,
    /// Fill mode: the image covers the whole window (follows window resizes).
    fill: bool,
    fill_requested: bool,
    pan_offset: Vec2,

    /// Set while the "Are you sure?" dialog for a permanent delete is open.
    confirm_delete: Option<Vec<PathBuf>>,
    /// After a native drag, egui may still think the button is held. Ignore
    /// primary-button dragging until a real button event arrives.
    ignore_stale_primary: bool,

    notice: Option<(String, Instant)>,
    load_error: Option<String>,

    /// The picture shown for a sound file in the viewer: its cover, or a drawn note.
    audio_art: Option<(PathBuf, TextureHandle)>,

    /// Music mode (Yuva was started with sound files): the player view instead of the viewer.
    music: Option<music::MusicMode>,
    /// Music mode's window size and place, put in place on the first frame ([x, y, w, h]; x, y NaN: anywhere).
    music_window_pending: Option<[f32; 4]>,
    /// When the music window got its own size (it is only remembered a moment later).
    music_window_settled: Option<Instant>,
}

impl Yuva {
    fn new(cc: &eframe::CreationContext<'_>, path: Option<&Path>, music_start: Option<MusicStart>) -> Self {
        tracing::info!(
            renderer = if cc.gl.is_some() { "glow (OpenGL)" } else { "other" },
            video_support = video::ENABLED,
            "Creating application state"
        );

        let stored_settings = cc
            .storage
            .and_then(|storage| eframe::get_value::<Settings>(storage, SETTINGS_KEY));

        tracing::info!(
            storage_available = cc.storage.is_some(),
            settings_found = stored_settings.is_some(),
            image_editor_set = stored_settings
                .as_ref()
                .is_some_and(|settings| !settings.image_editor.trim().is_empty()),
            video_editor_set = stored_settings
                .as_ref()
                .is_some_and(|settings| !settings.video_editor.trim().is_empty()),
            "Loaded settings"
        );

        let loaded_settings: Settings = stored_settings.unwrap_or_default();

        // Before the first folder scan starts.
        set_sort_mode(loaded_settings.sort_by);
        video::set_show_videos(loaded_settings.show_videos);
        video::set_include_audio(loaded_settings.include_audio);

        let mut app = Self {
            texture: None,
            current: None,
            current_frame: 0,
            last_frame: Instant::now(),
            files: Vec::new(),
            current_file: 0,
            pending_moved_file: None,
            #[cfg(any(windows, target_os = "linux"))]
            pending_drag: None,
            #[cfg(target_os = "linux")]
            wl_dnd_started: false,
            #[cfg(target_os = "linux")]
            last_screen_size: None,
            loader: Loader::new(&cc.egui_ctx),
            wanted: None,
            follow: None,
            follow_error: None,
            rotation: None,
            favorite_task: None,
            favorite_known: None,
            own_hwnd: 0,
            pending_tile: tile::from_args(),
            folder_pick: None,
            settings: loaded_settings.clone(),
            applied_smoothing: loaded_settings.smooth_downscaling,
            editor: EditorState::from_options(&loaded_settings.yut_options),
            saved_settings: loaded_settings,
            last_window: cc.storage.and_then(window_size::saved_window),
            settings_written: None,
            last_click: None,
            preview: None,
            settings_open: false,
            settings_tab: SettingsTab::General,
            gallery: None,
            gallery_icons: None,
            gallery_watch: None,
            dir_watch: None,
            transfer: None,
            transfer_cut: false,
            close_after_transfer: false,
            transfer_pick: None,
            paste_key_was_down: false,
            properties: None,
            side_panel: SidePanel::default(),
            rename: None,
            jobs: Vec::new(),
            image_crop: None,
            edit_panel: edit_panel::EditPanel::default(),
            wallpaper_task: None,
            hq: HqScale::default(),
            title_path: None,
            last_title: "Yuva".to_owned(),
            scan_task: None,
            open_scan: None,
            refresh_requested: false,
            last_refresh: Instant::now(),
            started: Instant::now(),
            window_logs: 0,
            titlebar: TitleBar::default(),
            counter: CounterPill::default(),
            size_pill: SizePill::default(),
            position: None,
            bar_title: "Yuva".to_owned(),
            gl: cc.gl.clone(),
            gl_proc: cc.get_proc_address.clone(),
            video: None,
            video_active: false,
            video_init_failed: false,
            video_scrubbing: false,
            cursor_idle: Default::default(),
            video_resume: None,
            video_loaded_at: None,
            zoom_scale: None,
            fill: false,
            fill_requested: false,
            pan_offset: Vec2::ZERO,
            confirm_delete: None,
            ignore_stale_primary: false,
            notice: None,
            load_error: None,
            audio_art: None,
            music: None,
            music_window_pending: None,
            music_window_settled: None,
        };

        fonts::install_fallback_fonts(&cc.egui_ctx);
        // Everything Yuva draws is dark; panels, menus and dialogs too when the system is in light mode
        // (black text on the dark panels otherwise).
        cc.egui_ctx.set_theme(egui::Theme::Dark);

        if let Some(start) = music_start {
            tracing::info!("Starting in Music mode");
            app.music = Some(music::MusicMode::new(
                &cc.egui_ctx,
                app.settings.music_volume,
                app.settings.music_shuffle,
                app.settings.music_repeat,
                start.incoming,
            ));
        } else if let Some(path) = path {
            tracing::info!(path = %path.display(), "Opening startup image");
            app.open_path(&cc.egui_ctx, path);
        } else if let Some(dir) = app.start_folder() {
            tracing::info!(directory = %dir.display(), "Started without a file, opening the folder view");
            app.open_folder_view(&cc.egui_ctx, &dir, false);
        }

        app
    }

    fn set_notice(&mut self, text: impl Into<String>, duration: Duration) {
        self.notice = Some((text.into(), Instant::now() + duration));
    }

    // ----- opening and navigating -------------------------------------------
}

impl eframe::App for Yuva {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Wayland: drag-and-drop and the clipboard (winit has neither).
        #[cfg(target_os = "linux")]
        if !self.wl_dnd_started {
            self.wl_dnd_started = true;
            let wake = ctx.clone();
            match wl_dnd::init(frame, move || wake.request_repaint()) {
                Ok(()) => tracing::debug!(active = wl_dnd::active(), "Wayland drag-and-drop"),
                Err(error) => tracing::warn!(error = %error, "Wayland drag-and-drop unavailable"),
            }

            // Plasma: tile next to / centre the new window (Wayland apps can't place themselves).
            let first_window = self.music.is_none() && self.music_window_pending.is_none();
            let centered = self.settings.window_start == WindowStart::Centered && tile::from_args().is_none();
            tile::kwin_arrange(
                "yuva",
                false,
                first_window && self.settings.tile_spawn,
                // (Not when it was given a place.)
                (first_window && self.settings.tile_with_yile && tile::from_args().is_none()).then_some("yile"),
                (first_window && centered).then_some(self.settings.centered_shares()),
            );
        }

        if self.own_hwnd == 0 {
            self.own_hwnd = own_hwnd(frame);
            if self.own_hwnd != 0 {
                // Started with --tile (from another Yuva), or, with tiling on, next to the topmost
                // other Yuva window whoever started this one (Explorer, Yile, the taskbar...).
                // Failing that, on the half of the screen a snapped Yile leaves free.
                let picture_window = self.music.is_none() && self.music_window_pending.is_none();
                let place = self
                    .pending_tile
                    .take()
                    .or_else(|| {
                        (self.settings.tile_spawn && picture_window)
                            .then(|| tile::sibling_place(self.own_hwnd, false))
                            .flatten()
                    })
                    .or_else(|| {
                        (self.settings.tile_with_yile && picture_window)
                            .then(|| tile::beside_app(self.own_hwnd, "yile.exe", self.settings.system_titlebar))
                            .flatten()
                    });
                if let Some(place) = place {
                    tile::apply(self.own_hwnd, place);
                } else {
                    window_size::keep_on_screen(self.own_hwnd);
                }
            }
        }

        // While a file is being dragged out, Windows owns the mouse, but keys and
        // the wheel still reach this window. Nothing may act on them (Esc, Delete,
        // arrows, zoom): the drag needs the file to stay put.
        if self.drag_in_progress() {
            ctx.input_mut(|i| {
                i.events.retain(|event| {
                    !matches!(
                        event,
                        egui::Event::Key { .. }
                            | egui::Event::Text(_)
                            | egui::Event::PointerButton { .. }
                            | egui::Event::MouseWheel { .. }
                            | egui::Event::Zoom(_)
                            | egui::Event::Copy
                            | egui::Event::Cut
                            | egui::Event::Paste(_)
                    )
                });
                i.smooth_scroll_delta = Vec2::ZERO;
            });
        }

        // Dialogs are made owned windows of this one (see dialog_window.rs).
        #[cfg(windows)]
        crate::dialog_window::remember_main_window(frame);

        // A bug in one frame must not take the whole viewer down: log it
        // (with the exact source location) and carry on.
        // Yuva's own titlebar: decide first whether it pushes the content down.
        self.finish_copy_before_closing(&ctx);
        let layout = self.titlebar_layout(&ctx, ui.max_rect());
        let content = layout.content;

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            ui.scope_builder(egui::UiBuilder::new().max_rect(content), |ui| {
                self.ui_inner(ui, frame);
            });
        }));

        if outcome.is_err() {
            tracing::error!("A panic was caught while drawing a frame; carrying on");
            ctx.request_repaint_after(Duration::from_millis(500));
        }

        // Anything that changed the shown image or the file list this frame.
        self.sync_title(&ctx);

        // Drawn last, so it sits over the picture and gets the clicks.
        self.show_titlebar(ui, &ctx, layout);
    }

    /// Don't reload old window/area state from disk; a bad saved state could
    /// otherwise survive restarts. Our own settings are saved separately.
    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        window_size::keep_real_window(storage, &mut self.last_window);
        self.store_settings(storage);
    }

    /// Yuva is closing: stop a running conversion and give it a moment to clear away its half-written file.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(job) = self.jobs.first() {
            job.cancel.cancel();
        }
        self.cancel_editor_job();

        if let Some(rx) = self.jobs.first().and_then(|job| job.rx.as_ref()) {
            let _ = rx.recv_timeout(Duration::from_secs(3));
        }
        self.wait_for_editor_job(Duration::from_secs(3));
    }

    /// Wayland: drops from other apps, and the button release the compositor
    /// kept from us after a window move or a drag out (see wl_dnd.rs).
    #[cfg(target_os = "linux")]
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        wl_dnd::raw_input_hook(raw_input, true);

        // Resized by the compositor (Meta + drag, snapping to an edge) under a
        // cursor that didn't move: where egui last saw the pointer is stale,
        // so the side arrows would stay lit. Forget it until the next move.
        let size = raw_input.screen_rect.map(|r| r.size());
        if size.is_some() && size != self.last_screen_size {
            let moved = raw_input.events.iter().any(|e| matches!(e, egui::Event::PointerMoved(_)));
            if self.last_screen_size.is_some() && !moved {
                raw_input.events.push(egui::Event::PointerGone);
            }
            self.last_screen_size = size;
        }
    }
}

impl Yuva {
    fn ui_inner(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let area = ui.max_rect();
        self.advance_side_panel(&ctx);

        if self.music.is_some() {
            self.music_frame(ui, frame);
            return;
        }

        self.poll_loader(&ctx);
        self.poll_follow(&ctx);
        self.poll_rotation(&ctx);
        // A window opened from Explorer may not get keyboard focus, so Win+Arrow
        // and other shortcuts would go to another window. Ask for focus once at
        // start, and log the window state (twice) to see what Windows thinks.
        if self.window_logs == 0 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            log_window_state(frame);
            self.window_logs = 1;
            ctx.request_repaint_after(Duration::from_millis(1600));
        } else if self.window_logs == 1 && self.started.elapsed() > Duration::from_millis(1500) {
            log_window_state(frame);
            self.window_logs = 2;
        }

        self.poll_favorite(&ctx);
        self.poll_jobs(&ctx);
        self.poll_scan(&ctx);
        self.poll_open_scan(&ctx);
        self.sync_title(&ctx);

        if std::mem::take(&mut self.refresh_requested) {
            self.refresh_files(&ctx, true);
        }

        self.tick_dir_watch(&ctx);
        self.poll_transfer(&ctx);
        #[cfg(any(windows, target_os = "linux"))]
        self.poll_pending_drag(&ctx, frame);

        // Coming back to the window (say from Explorer): pick up changes.
        let focus_gained = ctx.input(|i| {
            i.events
                .iter()
                .any(|event| matches!(event, egui::Event::WindowFocused(true)))
        });

        if focus_gained
            && self.confirm_delete.is_none()
            && self.rename.is_none()
            && self.last_refresh.elapsed() > Duration::from_secs(2)
        {
            self.relist_gallery();
            if !self.refresh_files(&ctx, false) {
                // Busy loading or scanning: the folder watch retries it shortly.
                if let Some(watch) = self.dir_watch.as_ref() {
                    watch.defer();
                }
            }
        }
        self.poll_folder_pick();
        self.process_pending_move(&ctx);
        self.update_video(&ctx, frame);
        self.poll_editor_job(&ctx);
        self.poll_wallpaper();
        self.update_editor();

        if self.confirm_delete.is_some() || self.rename.is_some() {
            // These dialogs handle their own keys.
        } else if self.settings_open {
            self.handle_settings_keys(&ctx);
        } else if self.properties.is_some() {
            self.handle_properties_keys(&ctx);
        } else {
            self.handle_input(&ctx);
        }

        self.advance_animation(&ctx);
        self.apply_sort_setting(&ctx);
        self.apply_show_videos_setting(&ctx);

        if self.gallery.is_some() {
            self.show_gallery(ui, frame);
        } else if !self.has_media() {
            self.show_empty_state(ui, &ctx);
        } else {
            self.show_viewer(ui, frame);
        }

        self.remember_last_folder();

        if self.confirm_delete.is_some() {
            self.show_delete_dialog(&ctx);
        }

        if self.rename.is_some() {
            self.show_rename_dialog(&ctx);
        }

        self.show_editor();
        self.show_image_crop(&ctx);

        self.refresh_properties();
        self.show_side_panel(&ctx, area);

        if self.settings_open {
            self.apply_video_settings();
        }

        self.loader
            .set_budget(self.settings.cache_megabytes as usize * 1024 * 1024);

        // Switching smoothing on or off applies to the picture on screen at once.
        if self.settings.smooth_downscaling != self.applied_smoothing {
            self.applied_smoothing = self.settings.smooth_downscaling;

            let options = texture_options(self.settings.smooth_downscaling);

            if let (Some(texture), Some(current)) = (self.texture.as_mut(), self.current.as_ref()) {
                let index = self.current_frame.min(current.frames.len().saturating_sub(1));
                texture.set(Arc::clone(&current.frames[index].image), options);
            }

            ctx.request_repaint();
        }

        self.save_settings_if_changed(&ctx, frame);
    }

    /// Save settings the moment they change (once the mouse button is up),
    /// instead of only at exit.
    fn save_settings_if_changed(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.settings != self.saved_settings && !ctx.input(|i| i.pointer.any_down()) {
            if let Some(storage) = frame.storage_mut() {
                self.store_settings(storage);
                storage.flush();
                tracing::debug!(
                    video_volume = self.settings.video_volume,
                    video_muted = self.settings.video_muted,
                    "Settings saved"
                );
            }

            self.saved_settings = self.settings.clone();
        }
    }

    /// Hands the settings to the settings file, with whatever other Yuva windows changed in it meanwhile.
    fn store_settings(&mut self, storage: &mut dyn eframe::Storage) {
        // Right after this window's own save the file may not be written yet (it's done in the background):
        // what it says then would bring back the values from before.
        let just_written = self.settings_written.is_some_and(|at| at.elapsed() < Duration::from_secs(2));

        if !just_written {
            if let Some(on_disk) = stored_settings() {
                self.settings = merge_settings(&self.saved_settings, &self.settings, on_disk);
            }
        }

        if self.settings != self.saved_settings {
            self.settings_written = Some(Instant::now());
        }

        eframe::set_value(storage, SETTINGS_KEY, &self.settings);
        self.saved_settings = self.settings.clone();
    }

    /// Closed in the middle of a copy or move: keep the window until it's done, then close by itself. Closing
    /// again closes at once (what had arrived stays, a half-copied file is called .yuva-part).
    fn finish_copy_before_closing(&mut self, ctx: &egui::Context) {
        let closing = ctx.input(|i| i.viewport().close_requested());

        if self.close_after_transfer {
            if self.transfer.is_none() && !closing {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        } else if closing && self.transfer.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_after_transfer = true;
            self.set_notice("Still copying: Yuva closes when it's done", Duration::from_secs(3600));
            ctx.request_repaint();
        }
    }
}

/// Started with sound files: Music mode, playing them (or only queueing them with `--queue`).
struct MusicStart {
    /// The songs (this start's own first, then any handed over by other starts).
    incoming: Receiver<instance::Message>,
}

impl Yuva {
    fn music_frame(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let area = ui.max_rect();

        if let Some([x, y, width, height]) = self.music_window_pending.take() {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(width, height)));

            if x.is_finite() && y.is_finite() {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(Pos2::new(x, y)));
            }

            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            // Don't remember the picture window's size as the music one's before the new one is in place.
            self.music_window_settled = Some(Instant::now());
            ctx.request_repaint_after(Duration::from_millis(300));
        }

        if self.window_logs == 0 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.window_logs = 2;
        }

        if self.settings_open {
            self.handle_settings_keys(&ctx);
        } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::S)) {
            self.open_settings(SettingsTab::General);
        } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F1)) {
            self.open_settings(SettingsTab::Controls);
        }

        let keys_free = !self.settings_open && !ctx.egui_wants_keyboard_input();

        if let Some(music) = self.music.as_mut() {
            music.show(ui, keys_free);

            let (shuffle, repeat, volume) = music.shuffle_repeat_volume();
            self.settings.music_shuffle = shuffle;
            self.settings.music_repeat = repeat;
            self.settings.music_volume = volume;

            let title = music.window_title().to_owned();
            if title != self.last_title {
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
                self.last_title = title;
            }
        }

        self.show_side_panel(&ctx, area);

        self.remember_music_window(&ctx);
        self.save_settings_if_changed(&ctx, frame);
    }
}

/// "Centered" start: at most the set share of the screen each way (Settings,
/// 80 % by default), so a window last snapped to half the screen (full
/// height) doesn't open from edge to edge.
///
/// eframe has already centred the window when this runs, so the screen size
/// follows from where it put it: x = (screen - width) / 2.
///
/// Never maximised: eframe also puts back the last window's maximised state,
/// so closing a maximised Yuva made the next one open maximised too.
fn fit_centered_window(builder: egui::ViewportBuilder, (share_w, share_h): (f32, f32)) -> egui::ViewportBuilder {
    let mut builder = builder.with_maximized(false).with_fullscreen(false);
    let (Some(size), Some(pos)) = (builder.inner_size, builder.position) else {
        return builder;
    };

    let screen = Vec2::new(2.0 * pos.x + size.x, 2.0 * pos.y + size.y);
    if screen.x <= 0.0 || screen.y <= 0.0 {
        return builder;
    }

    let fitted = size.min(Vec2::new(screen.x * share_w, screen.y * share_h));
    if fitted != size {
        tracing::debug!(?size, ?fitted, "Centered window shrunk to fit the screen");
        builder = builder
            .with_inner_size(fitted)
            .with_position(((screen - fitted) / 2.0).to_pos2());
    }

    builder
}

/// Music mode's window the first time (wide enough for the queue beside the player).
const MUSIC_WINDOW_SIZE: [f32; 2] = [900.0, 560.0];

/// The settings as saved, read before the window opens (eframe only hands them
/// to the app once the window exists, and the window size is needed earlier).
fn stored_settings() -> Option<Settings> {
    let text = fs::read_to_string(settings_file()?).ok()?;
    let values: std::collections::HashMap<String, String> = ron::from_str(&text).ok()?;
    ron::from_str(values.get(SETTINGS_KEY)?).ok()
}

fn settings_file() -> Option<PathBuf> {
    // The same name eframe uses for its folder (see the viewport's app id below).
    let app_id = if cfg!(target_os = "linux") { "yuva" } else { "Yuva" };
    Some(eframe::storage_dir(app_id)?.join("app.ron"))
}

/// A settings file that can't be read any more is about to be replaced by one with the defaults: keep it beside
/// it as `app.unreadable.ron`, so what was in it isn't gone for good.
fn keep_unreadable_settings() {
    let Some(file) = settings_file() else {
        return;
    };

    // Another window may be writing it this very moment: look twice.
    for _ in 0..2 {
        if !fs::metadata(&file).is_ok_and(|meta| meta.len() > 0) || stored_settings().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(60));
    }

    let copy = file.with_file_name("app.unreadable.ron");
    tracing::error!(copy = %copy.display(), "The settings can't be read; starting with the defaults");
    let _ = fs::copy(&file, copy);
}

impl Yuva {
    /// Remember where the music window is and how big (not while minimised or maximised).
    fn remember_music_window(&mut self, ctx: &egui::Context) {
        if self.music_window_settled.is_none_or(|at| at.elapsed() < Duration::from_millis(250)) {
            return;
        }

        let (inner, outer, minimized, maximized) = ctx.input(|i| {
            let viewport = i.viewport();
            (viewport.inner_rect, viewport.outer_rect, viewport.minimized, viewport.maximized)
        });

        if minimized == Some(true) || maximized == Some(true) {
            return;
        }

        let (Some(inner), Some(outer)) = (inner, outer) else {
            return;
        };

        // Windows parks minimised windows far off screen; never remember that.
        if inner.width() < 200.0 || inner.height() < 120.0 || outer.min.x < -10_000.0 || outer.min.y < -10_000.0 {
            return;
        }

        let window = [outer.min.x.round(), outer.min.y.round(), inner.width().round(), inner.height().round()];

        if self.settings.music_window != Some(window) {
            self.settings.music_window = Some(window);
        }
    }
}

/// `yuva --version`. A release build has no console window of its own, so on
/// Windows it borrows the one it was started from.
fn print_version() {
    let text = format!("Yuva {}\n", env!("CARGO_PKG_VERSION"));

    #[cfg(windows)]
    {
        use std::io::Write;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn AttachConsole(process: u32) -> i32;
        }

        // SAFETY: plain Win32 call; ATTACH_PARENT_PROCESS = whoever started us.
        unsafe {
            AttachConsole(u32::MAX);
        }

        // Works whether we just attached or already had a console (debug builds).
        if let Ok(mut console) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
            let _ = console.write_all(text.as_bytes());
        }
    }

    #[cfg(not(windows))]
    print!("{text}");
}

fn main() -> eframe::Result {
    if std::env::args().nth(1).is_some_and(|arg| arg == "--version" || arg == "-V") {
        print_version();
        return Ok(());
    }

    let mut debug = false;
    let mut no_vsync = false;
    let mut queue = false;
    let mut music = false;
    let mut paths: Vec<PathBuf> = Vec::new();

    let mut skip_next = false;
    for arg in std::env::args_os().skip(1) {
        if std::mem::take(&mut skip_next) {
            continue;
        }
        if arg == "--tile" {
            // Tile-aware spawning: the place comes next (read again by `tile::from_args`).
            skip_next = true;
        } else if arg == "--debug" {
            debug = true;
        } else if arg == "--no-vsync" {
            no_vsync = true;
        } else if arg == "--queue" {
            queue = true;
        } else if arg == "--music" {
            // Music mode whatever the paths are (folders: the songs in them).
            music = true;
        } else {
            paths.push(PathBuf::from(arg));
        }
    }

    // Sound files open Music mode (all of them); anything else opens the
    // first file in the viewer, as before.
    let music_songs: Option<Vec<PathBuf>> = if music {
        // Folders and songs; the music Yuva looks inside the folders.
        Some(paths.iter().filter(|path| path.is_dir() || video::is_audio_path(path)).cloned().collect())
    } else {
        paths
            .first()
            .is_some_and(|first| video::is_audio_path(first))
            .then(|| paths.iter().filter(|path| video::is_audio_path(path)).cloned().collect())
    };
    let path = if music_songs.is_some() { None } else { paths.first().cloned() };

    // Keep the guard alive for the entire application lifetime.
    let _log_guard = init_logging(debug);

    raise_timer_resolution();
    ensure_c_numeric_locale();

    if debug {
        spawn_window_watcher();
    }

    // Record any panic, with its exact location, in the log file.
    std::panic::set_hook(Box::new(|info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!(panic = %info, backtrace = %backtrace, "Yuva panicked");
    }));

    tracing::info!("Initializing application");
    keep_unreadable_settings();

    if paths.len() > 1 && music_songs.is_none() {
        tracing::warn!(count = paths.len() - 1, "Ignoring additional command-line arguments");
    }

    // Songs go to the Yuva already in Music mode, if there is one; then this one quits.
    let music_start = match music_songs {
        Some(songs) => match instance::start(instance::Message { queue, paths: songs }) {
            instance::Start::Handed => return Ok(()),
            instance::Start::Music(incoming) => Some(MusicStart { incoming }),
        },
        None => None,
    };

    // Music mode has a window of its own: its own size and place, remembered in the
    // settings, and it leaves the picture window's remembered size alone.
    let music_window = if music_start.is_some() {
        Some(
            stored_settings()
                .and_then(|settings| settings.music_window)
                .unwrap_or([f32::NAN, f32::NAN, MUSIC_WINDOW_SIZE[0], MUSIC_WINDOW_SIZE[1]]),
        )
    } else {
        None
    };

    let tiled = tile::from_args().is_some();
    let centered = music_window.is_none()
        && !tiled
        && stored_settings().is_some_and(|settings| settings.window_start == WindowStart::Centered);

    let options = eframe::NativeOptions {
        viewport: {
            let mut viewport = egui::ViewportBuilder::default()
                .with_title("Yuva")
                // Yuva draws its own titlebar unless the system one is chosen in Settings.
                .with_decorations(stored_settings().is_some_and(|settings| settings.system_titlebar))
                .with_inner_size([1000.0, 700.0])
                .with_min_inner_size([MIN_WINDOW_SIZE.x, MIN_WINDOW_SIZE.y]);

            // eframe puts back the picture window's last size and place whatever is
            // asked here, so the music window starts hidden and gets its own on the
            // first frame (in `music_frame`), then shows.
            if music_window.is_some() {
                viewport = viewport.with_visible(false);
            }

            if let Some(icon) = window_icon() {
                viewport = viewport.with_icon(icon);
            }

            // Lets the desktop match the window to yuva.desktop (icon, taskbar
            // grouping). Linux only: eframe also names its settings folder after
            // the app id, and on Windows that must stay "Yuva".
            #[cfg(target_os = "linux")]
            {
                viewport = viewport.with_app_id("yuva");
            }

            viewport
        },
        persist_window: music_window.is_none(),
        // "Centered" in Settings: eframe still puts back the last size (and
        // maximised state), but places the window in the middle of the main screen.
        centered,
        // Either way no smaller than the minimum in Settings (the "Centered" limit wins if they clash),
        // or exactly that size with "Always this size".
        window_builder: (music_window.is_none() && !tiled).then(|| {
            let settings = stored_settings().unwrap_or_default();
            let (size, always, shares) = (settings.min_start_size(), settings.start_size_always, settings.centered_shares());
            Box::new(move |builder| {
                let builder = window_size::apply_start_size(builder, size, always, centered);
                if centered { fit_centered_window(builder, shares) } else { builder }
            }) as eframe::WindowBuilderHook
        }),
        // `--no-vsync` is for testing whether waiting for the display refresh
        // makes the window feel laggy to drag during video.
        glow_options: eframe::egui_glow::GlowConfiguration {
            vsync: !no_vsync,
            ..Default::default()
        },
        // OpenGL instead of wgpu: required for libmpv's GPU video rendering.
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };

    // Wayland: Yuva does the clipboard itself, so eframe's own doesn't take
    // the drops (see wl_dnd.rs).
    #[cfg(target_os = "linux")]
    egui_winit::set_clipboard_hooks(wl_dnd::clipboard_hooks());

    let result = eframe::run_native(
        "Yuva",
        options,
        Box::new(move |cc| {
            tracing::debug!("Creating Yuva application");

            let mut app = Yuva::new(cc, path.as_deref(), music_start);
            app.music_window_pending = music_window;
            tracing::info!("Application initialized successfully");

            Ok(Box::new(app))
        }),
    );

    match &result {
        Ok(()) => tracing::info!("Application exited normally"),
        Err(error) => tracing::error!(
            error = %error,
            "Application exited with an error"
        ),
    }

    result
}

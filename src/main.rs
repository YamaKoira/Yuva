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
use video::VideoPlayer;
use image::{AnimationDecoder, ImageDecoder};

const VERSION: &str = env!("CARGO_PKG_VERSION");

const TRANSPARENT_DRAG_PREVIEW: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
    8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 8, 215, 99, 248, 207,
    192, 240, 31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
    96, 130,
];

const FIT_TOLERANCE: f32 = 1.001;
const MAX_ZOOM: f32 = 50.0;
const MAX_TEXTURE_DIMENSION: u32 = 8192;
const MOVE_CHECK_INTERVAL: Duration = Duration::from_millis(100);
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

/// Navigation arrows and the window icon are compiled into the program; the
/// files live in the project folder next to build.bat.
const ARROW_LEFT_PNG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/left-arrow-white-192.png"
));
const ARROW_RIGHT_PNG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/right-arrow-white-192.png"
));
const WINDOW_ICON_ICO: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/yuva.ico"));

const SETTINGS_KEY: &str = "yuva-settings";

/// Pictures shown much smaller than they are look jagged if the GPU just
/// samples pixels. With mipmaps (pre-shrunk copies it blends between) they stay
/// smooth, at the cost of about a third more graphics memory per picture.
fn texture_options(smooth_downscaling: bool) -> egui::TextureOptions {
    if smooth_downscaling {
        egui::TextureOptions {
            mipmap_mode: Some(egui::TextureFilter::Linear),
            ..egui::TextureOptions::LINEAR
        }
    } else {
        egui::TextureOptions::LINEAR
    }
}

type BoxError = Box<dyn Error + Send + Sync>;

// ---------------------------------------------------------------------------
// Decoded image data
// ---------------------------------------------------------------------------

struct AnimationFrame {
    image: Arc<ColorImage>,
    delay: Duration,
}

struct DecodedImage {
    frames: Vec<AnimationFrame>,
    bytes: usize,
}

struct PendingMove {
    path: PathBuf,
    started_at: Instant,
    /// How long to wait for the source file to disappear.
    timeout: Duration,
}

fn init_logging(
    debug: bool,
) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let local_app_data = match std::env::var_os("LOCALAPPDATA") {
        Some(path) => PathBuf::from(path),
        None => {
            eprintln!("Yuva: LOCALAPPDATA is unavailable; logging disabled.");
            return None;
        }
    };

    let log_dir = local_app_data.join("Yuva").join("logs");

    if let Err(error) = fs::create_dir_all(&log_dir) {
        eprintln!(
            "Yuva: could not create log directory {}: {error}",
            log_dir.display()
        );
        return None;
    }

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

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
enum BackgroundStyle {
    #[default]
    Solid,
    Checkerboard,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
struct Settings {
    background_style: BackgroundStyle,
    /// Solid background colour as `#RRGGBB`.
    background_hex: String,
    favorites_dir: String,
    wrap_around: bool,
    video_loop: bool,
    /// Remembers the last mute state, so "start muted" is just that.
    video_muted: bool,
    video_volume: f64,
    video_click_to_pause: bool,
    /// GPU decoding for videos (falls back to software when off).
    video_hwdec: bool,
    /// Extra mpv options, e.g. `audio-buffer=0.05`, applied when a video opens.
    video_extra_options: String,
    /// ffmpeg for video and animation conversions (empty: PATH, or next to yuva.exe).
    ffmpeg_path: String,
    /// Mipmaps for images, so large pictures look smooth when zoomed out.
    smooth_downscaling: bool,
    /// Images preloaded on each side of the current one.
    preload_distance: u32,
    /// Memory for the decoded-image cache, in megabytes.
    cache_megabytes: u32,
    /// Programs used by right-click > Open in editor.
    image_editor: String,
    video_editor: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            background_style: BackgroundStyle::Solid,
            background_hex: "#000000".to_owned(),
            favorites_dir: String::new(),
            wrap_around: true,
            video_loop: true,
            video_muted: false,
            video_volume: 70.0,
            video_click_to_pause: true,
            video_hwdec: true,
            video_extra_options: String::new(),
            ffmpeg_path: String::new(),
            smooth_downscaling: true,
            preload_distance: DEFAULT_PRELOAD_DISTANCE,
            cache_megabytes: DEFAULT_CACHE_MEGABYTES,
            image_editor: String::new(),
            video_editor: String::new(),
        }
    }
}

/// What the Browse buttons in Settings are choosing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PickTarget {
    FavoritesFolder,
    ImageEditor,
    VideoEditor,
    Ffmpeg,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    General,
    Controls,
    About,
}

/// Accepts `#RRGGBB`, `RRGGBB`, `#RGB` and `RGB`.
fn parse_hex_color(text: &str) -> Option<egui::Color32> {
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

fn paint_background(painter: &egui::Painter, rect: Rect, settings: &Settings) {
    match settings.background_style {
        BackgroundStyle::Solid => {
            let color =
                parse_hex_color(&settings.background_hex).unwrap_or(egui::Color32::BLACK);
            painter.rect_filled(rect, 0.0, color);
        }
        BackgroundStyle::Checkerboard => {
            const TILE: f32 = 16.0;

            painter.rect_filled(rect, 0.0, egui::Color32::from_gray(0xF0));

            let dark = egui::Color32::from_gray(0xCC);
            let columns = (rect.width() / TILE).ceil() as i32;
            let rows = (rect.height() / TILE).ceil() as i32;

            for row in 0..rows {
                for column in 0..columns {
                    if (row + column) % 2 == 1 {
                        let tile = Rect::from_min_size(
                            rect.min + Vec2::new(column as f32 * TILE, row as f32 * TILE),
                            Vec2::splat(TILE),
                        )
                        .intersect(rect);

                        painter.rect_filled(tile, 0.0, dark);
                    }
                }
            }
        }
    }
}

/// Every control, for the cheat sheet in the settings window.
const CONTROLS: &[(&str, &str)] = &[
    ("Left / Right", "Previous / next image"),
    ("Up or Home", "First image"),
    ("Down or End", "Last image"),
    ("Mouse wheel", "Zoom at the cursor"),
    ("Drag (zoomed in)", "Pan the image"),
    ("F or Fit button", "Fill the window with the image (again: back to normal)"),
    ("Drag (fitted)", "Drag the file out (Ctrl copies, Shift moves)"),
    ("Drop a file on Yuva", "Open that image"),
    ("R / Shift+R", "Rotate right / left and save (JPEG, PNG)"),
    ("Insert", "Copy to favorites"),
    ("F5 or Refresh button", "Rescan the folder"),
    ("Delete", "Move to Trash"),
    ("Shift+Delete", "Delete permanently (asks first)"),
    ("F2", "Rename"),
    ("Alt+Enter", "Properties"),
    ("Right-click", "Context menu"),
    ("S", "Settings"),
    ("F1", "This controls page"),
    ("Esc or middle-click", "Close Yuva"),
];

/// Extra controls, shown only in builds with video support.
const VIDEO_CONTROLS: &[(&str, &str)] = &[
    ("Space", "Play / pause video"),
    ("Click video", "Play / pause (can be turned off in Settings)"),
    ("Shift+Left / Right", "Seek 5 seconds"),
    ("M", "Mute video"),
];

// ---------------------------------------------------------------------------
// File helpers
// ---------------------------------------------------------------------------

fn supported_image(path: &Path) -> bool {
    if video::is_video_path(path) {
        return true;
    }

    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "apng" | "jpg" | "jpeg" | "jpe" | "jfif" | "gif" | "webp" | "bmp" | "tif" | "tiff"
                    | "ico" | "tga" | "qoi"
            )
        })
}

fn sort_files(files: &mut [PathBuf]) {
    let key = |path: &PathBuf| {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        (name.to_lowercase(), name)
    };

    // Worth spreading over the cores only for big folders.
    if files.len() > 3000 {
        files.par_sort_by_cached_key(key);
    } else {
        files.sort_by_cached_key(key);
    }
}

/// `canonicalize()` returns `\\?\C:\...` paths on Windows, which several drop
/// targets (including some Explorer paths) handle badly. Strip the prefix.
fn normalize_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(text) = path.to_str() {
            if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{unc}"));
            }
            if let Some(plain) = text.strip_prefix(r"\\?\") {
                return PathBuf::from(plain);
            }
        }
    }

    path
}

fn directory_images(path: &Path) -> Vec<PathBuf> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));

    let mut files = Vec::new();

    match fs::read_dir(directory) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(entry) => {
                        let candidate = entry.path();

                        // Cheap extension check first; file_type() comes from
                        // the directory listing and needs no extra stat call.
                        if !supported_image(&candidate) {
                            continue;
                        }

                        let is_file = match entry.file_type() {
                            Ok(kind) if kind.is_symlink() => candidate.is_file(),
                            Ok(kind) => kind.is_file(),
                            Err(_) => false,
                        };

                        if is_file {
                            files.push(candidate);
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            directory = %directory.display(),
                            error = %error,
                            "Could not read directory entry"
                        );
                    }
                }
            }
        }
        Err(error) => {
            tracing::error!(
                directory = %directory.display(),
                error = %error,
                "Could not read directory"
            );
        }
    }

    sort_files(&mut files);

    tracing::debug!(
        directory = %directory.display(),
        image_count = files.len(),
        "Scanned image directory"
    );

    files
}

// ---------------------------------------------------------------------------
// Decoding (runs on loader threads, never on the UI thread)
// ---------------------------------------------------------------------------

/// Opaque pixels skip the (slower) premultiplication.
fn pixel_from_rgba(channels: &[u8]) -> egui::Color32 {
    if channels[3] == 255 {
        egui::Color32::from_rgb(channels[0], channels[1], channels[2])
    } else {
        egui::Color32::from_rgba_unmultiplied(channels[0], channels[1], channels[2], channels[3])
    }
}

/// Converting millions of pixels is spread over all cores.
fn color_image_from_rgba(mut buffer: image::RgbaImage) -> ColorImage {
    let original_width = buffer.width();
    let original_height = buffer.height();

    let longest_dimension = original_width.max(original_height);
    if longest_dimension > MAX_TEXTURE_DIMENSION {
        let scale = MAX_TEXTURE_DIMENSION as f64 / longest_dimension as f64;
        let width = ((original_width as f64 * scale).round() as u32).max(1);
        let height = ((original_height as f64 * scale).round() as u32).max(1);

        tracing::warn!(
            original_width,
            original_height,
            display_width = width,
            display_height = height,
            "Downscaling image to fit GPU texture limit"
        );

        // Triangle is much faster than Lanczos3 on huge images and still
        // averages properly when downscaling.
        buffer = image::imageops::resize(
            &buffer,
            width,
            height,
            image::imageops::FilterType::Triangle,
        );
    }

    let size = [buffer.width() as usize, buffer.height() as usize];

    let pixels: Vec<egui::Color32> = buffer
        .as_raw()
        .par_chunks_exact(4)
        .map(pixel_from_rgba)
        .collect();

    ColorImage::new(size, pixels)
}

/// Photos arrive as RGB: convert straight to pixels without an RGBA detour.
fn color_image_from_picture(picture: image::DynamicImage) -> ColorImage {
    match picture {
        image::DynamicImage::ImageRgb8(rgb)
            if rgb.width().max(rgb.height()) <= MAX_TEXTURE_DIMENSION =>
        {
            let size = [rgb.width() as usize, rgb.height() as usize];

            let pixels: Vec<egui::Color32> = rgb
                .as_raw()
                .par_chunks_exact(3)
                .map(|channels| egui::Color32::from_rgb(channels[0], channels[1], channels[2]))
                .collect();

            ColorImage::new(size, pixels)
        }
        other => color_image_from_rgba(other.into_rgba8()),
    }
}

/// Work out the real format from the file's first bytes, not its extension,
/// so a PNG that happens to be named ".jpg" still opens.
fn sniff_format(path: &Path) -> Result<image::ImageFormat, BoxError> {
    image::ImageReader::open(path)?
        .with_guessed_format()?
        .format()
        .ok_or_else(|| BoxError::from("Unrecognised image format"))
}

fn animation_frames(frames: image::Frames<'_>) -> Result<Vec<AnimationFrame>, BoxError> {
    // Decoding the frames is sequential; turning them into pixels is not.
    let frames = frames.collect_frames()?;

    Ok(frames
        .into_par_iter()
        .map(|frame| {
            let delay = frame.delay().numer_denom_ms();
            let delay = Duration::from_millis((delay.0 as u64 / delay.1.max(1) as u64).max(10));

            AnimationFrame {
                image: Arc::new(color_image_from_rgba(frame.into_buffer())),
                delay,
            }
        })
        .collect())
}

fn still_frame(path: &Path) -> Result<Vec<AnimationFrame>, BoxError> {
    // Honour the EXIF orientation so phone photos show upright.
    let mut decoder = image::ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = image::DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);

    Ok(vec![AnimationFrame {
        image: Arc::new(color_image_from_picture(picture)),
        delay: Duration::from_secs(1),
    }])
}

fn decode_frames(path: &Path) -> Result<DecodedImage, BoxError> {
    tracing::debug!(path = %path.display(), "Decoding image");

    let frames = match sniff_format(path)? {
        image::ImageFormat::Gif => {
            let decoder = image::codecs::gif::GifDecoder::new(BufReader::new(File::open(path)?))?;
            animation_frames(decoder.into_frames())?
        }
        image::ImageFormat::Png => {
            let decoder = image::codecs::png::PngDecoder::new(BufReader::new(File::open(path)?))?;

            // Animated PNG (APNG) plays like a GIF; plain PNG is a still.
            if decoder.is_apng()? {
                animation_frames(decoder.apng()?.into_frames())?
            } else {
                still_frame(path)?
            }
        }
        image::ImageFormat::WebP => {
            let decoder =
                image::codecs::webp::WebPDecoder::new(BufReader::new(File::open(path)?))?;

            if decoder.has_animation() {
                animation_frames(decoder.into_frames())?
            } else {
                still_frame(path)?
            }
        }
        _ => still_frame(path)?,
    };

    if frames.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Image contains no frames",
        )
        .into());
    }

    let bytes = frames
        .iter()
        .map(|frame| frame.image.size[0] * frame.image.size[1] * 4)
        .sum();

    tracing::debug!(
        path = %path.display(),
        frame_count = frames.len(),
        "Image decoded"
    );

    Ok(DecodedImage { frames, bytes })
}

// ---------------------------------------------------------------------------
// Properties
// ---------------------------------------------------------------------------

struct FileProperties {
    path: PathBuf,
    size_bytes: Option<u64>,
    format: Option<String>,
    dimensions: Option<(u32, u32)>,
    color: Option<String>,
    orientation: Option<String>,
    animation: Option<String>,
    modified: Option<String>,
    created: Option<String>,
    read_only: bool,
    error: Option<String>,
}

fn group_digits(number: u64) -> String {
    let digits = number.to_string();
    let mut grouped = String::new();

    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            grouped.push(' ');
        }
        grouped.push(digit);
    }

    grouped
}

fn human_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }

    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];

    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;

    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    format!("{value:.2} {} ({} bytes)", UNITS[unit], group_digits(bytes))
}

fn format_time(time: std::time::SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(time)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

fn describe_format(format: image::ImageFormat, path: &Path) -> String {
    let name = match format {
        image::ImageFormat::Png => "PNG".to_owned(),
        image::ImageFormat::Jpeg => "JPEG".to_owned(),
        image::ImageFormat::Gif => "GIF".to_owned(),
        image::ImageFormat::WebP => "WebP".to_owned(),
        image::ImageFormat::Bmp => "BMP".to_owned(),
        image::ImageFormat::Tiff => "TIFF".to_owned(),
        image::ImageFormat::Ico => "ICO".to_owned(),
        image::ImageFormat::Tga => "TGA".to_owned(),
        image::ImageFormat::Qoi => "QOI".to_owned(),
        other => format!("{other:?}"),
    };

    let by_extension = path
        .extension()
        .and_then(image::ImageFormat::from_extension);

    match by_extension {
        Some(from_name) if from_name != format => {
            format!("{name} (the file extension says otherwise)")
        }
        _ => name,
    }
}

fn animation_summary(image: &DecodedImage) -> Option<String> {
    if image.frames.len() < 2 {
        return None;
    }

    let total: Duration = image.frames.iter().map(|frame| frame.delay).sum();

    Some(format!(
        "Animated, {} frames, {:.1} s per loop",
        image.frames.len(),
        total.as_secs_f64()
    ))
}

/// Reads only headers and file metadata, so it is quick even for big images.
fn read_properties(path: &Path, animation: Option<String>) -> FileProperties {
    let metadata = fs::metadata(path).ok();

    let mut properties = FileProperties {
        path: path.to_path_buf(),
        size_bytes: metadata.as_ref().map(|data| data.len()),
        format: None,
        dimensions: None,
        color: None,
        orientation: None,
        animation,
        modified: metadata
            .as_ref()
            .and_then(|data| data.modified().ok())
            .map(format_time),
        created: metadata
            .as_ref()
            .and_then(|data| data.created().ok())
            .map(format_time),
        read_only: metadata
            .as_ref()
            .is_some_and(|data| data.permissions().readonly()),
        error: None,
    };

    if video::is_video_path(path) {
        properties.format = Some("Video".to_owned());
        return properties;
    }

    match image::ImageReader::open(path).and_then(|reader| reader.with_guessed_format()) {
        Ok(reader) => {
            properties.format = reader.format().map(|format| describe_format(format, path));

            match reader.into_decoder() {
                Ok(mut decoder) => {
                    properties.dimensions = Some(decoder.dimensions());

                    let color = decoder.color_type();
                    properties.color = Some(format!(
                        "{}-bit {}{}",
                        color.bits_per_pixel(),
                        if color.has_color() { "color" } else { "grayscale" },
                        if color.has_alpha() { " with transparency" } else { "" }
                    ));

                    if let Ok(orientation) = decoder.orientation() {
                        if !matches!(orientation, Orientation::NoTransforms) {
                            properties.orientation =
                                Some(format!("EXIF orientation {}", orientation.to_exif()));
                        }
                    }
                }
                Err(error) => properties.error = Some(error.to_string()),
            }
        }
        Err(error) => properties.error = Some(error.to_string()),
    }

    properties
}

fn properties_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.strong(label);
    ui.label(value);
    ui.end_row();
}

// ---------------------------------------------------------------------------
// Converting files
// ---------------------------------------------------------------------------

const CONVERT_STILL: &[(&str, &str)] = &[
    ("png", "PNG"),
    ("jpg", "JPG"),
    ("webp", "WebP (lossless)"),
    ("bmp", "BMP"),
    ("gif", "GIF"),
    ("tiff", "TIFF"),
];

const CONVERT_ANIMATED: &[(&str, &str)] = &[
    ("gif", "GIF"),
    ("webp", "WebP (animated)"),
    ("mp4", "MP4"),
    ("webm", "WebM"),
    ("png", "PNG (first frame)"),
    ("jpg", "JPG (first frame)"),
];

const CONVERT_VIDEO: &[(&str, &str)] = &[
    ("mp4", "MP4 (H.264)"),
    ("webm", "WebM (VP9)"),
    ("mkv", "MKV (no re-encode)"),
    ("gif", "GIF"),
    ("webp", "WebP (animated)"),
    ("png", "PNG (current frame)"),
    ("jpg", "JPG (current frame)"),
];

fn convert_targets(kind: MediaKind) -> &'static [(&'static str, &'static str)] {
    match kind {
        MediaKind::Still => CONVERT_STILL,
        MediaKind::Animated => CONVERT_ANIMATED,
        MediaKind::Video => CONVERT_VIDEO,
    }
}

fn normalise_extension(extension: &str) -> String {
    match extension.to_ascii_lowercase().as_str() {
        "jpeg" | "jpe" | "jfif" => "jpg".to_owned(),
        "tif" => "tiff".to_owned(),
        other => other.to_owned(),
    }
}

/// Stills are converted by Yuva itself; anything involving moving pictures
/// needs ffmpeg.
fn needs_ffmpeg(kind: MediaKind, extension: &str) -> bool {
    match kind {
        MediaKind::Still => false,
        MediaKind::Animated => matches!(extension, "gif" | "webp" | "mp4" | "webm"),
        MediaKind::Video => true,
    }
}

fn find_ffmpeg(configured: &str) -> String {
    let configured = configured.trim();

    if !configured.is_empty() {
        return configured.to_owned();
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(folder) = exe.parent() {
            let local = folder.join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });

            if local.exists() {
                return local.to_string_lossy().into_owned();
            }
        }
    }

    "ffmpeg".to_owned()
}

/// `photo.jpg` -> `photo.png`, or `photo (2).png` if that already exists.
fn unique_output_path(source: &Path, extension: &str) -> PathBuf {
    let folder = source.parent().unwrap_or(Path::new("."));
    let stem = source
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "converted".to_owned());

    let mut candidate = folder.join(format!("{stem}.{extension}"));
    let mut counter = 2;

    while candidate.exists() {
        candidate = folder.join(format!("{stem} ({counter}).{extension}"));
        counter += 1;
    }

    candidate
}

fn load_oriented(path: &Path) -> Result<image::DynamicImage, BoxError> {
    let mut decoder = image::ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = image::DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);

    Ok(picture)
}

/// JPEG has no transparency: blend onto white instead of letting it go black.
fn flatten_on_white(picture: &image::DynamicImage) -> image::DynamicImage {
    if !picture.color().has_alpha() {
        return image::DynamicImage::ImageRgb8(picture.to_rgb8());
    }

    let rgba = picture.to_rgba8();
    let mut flat = image::RgbImage::new(rgba.width(), rgba.height());

    for (x, y, pixel) in rgba.enumerate_pixels() {
        let alpha = pixel[3] as u32;
        let blend = |channel: u8| ((channel as u32 * alpha + 255 * (255 - alpha)) / 255) as u8;

        flat.put_pixel(
            x,
            y,
            image::Rgb([blend(pixel[0]), blend(pixel[1]), blend(pixel[2])]),
        );
    }

    image::DynamicImage::ImageRgb8(flat)
}

fn convert_still_native(source: &Path, output: &Path, extension: &str) -> Result<(), BoxError> {
    let picture = load_oriented(source)?;

    match extension {
        "jpg" => {
            let flat = flatten_on_white(&picture);
            let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
                std::io::BufWriter::new(File::create(output)?),
                92,
            );
            flat.write_with_encoder(encoder)?;
        }
        "png" => picture.save_with_format(output, image::ImageFormat::Png)?,
        "tiff" => picture.save_with_format(output, image::ImageFormat::Tiff)?,
        "webp" | "bmp" | "gif" => {
            // These encoders want plain 8-bit RGBA.
            let plain = image::DynamicImage::ImageRgba8(picture.to_rgba8());
            let format = match extension {
                "webp" => image::ImageFormat::WebP,
                "bmp" => image::ImageFormat::Bmp,
                _ => image::ImageFormat::Gif,
            };
            plain.save_with_format(output, format)?;
        }
        other => return Err(format!("Cannot convert to {other}").into()),
    }

    Ok(())
}

fn run_ffmpeg(
    ffmpeg: &str,
    input: &Path,
    output: &Path,
    kind: MediaKind,
    extension: &str,
    position: f64,
    duration: Option<f64>,
    progress: Option<&AtomicU32>,
) -> Result<(), String> {
    use std::io::{BufRead, Read};
    use std::process::Stdio;

    let mut command = std::process::Command::new(ffmpeg);
    // `-progress pipe:1` makes ffmpeg report how far it has got on stdout.
    command.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-nostats",
        "-progress",
        "pipe:1",
        "-n",
    ]);

    // Grabbing a frame: jump to the playback position before opening.
    if kind == MediaKind::Video && matches!(extension, "png" | "jpg") {
        command.arg("-ss").arg(format!("{position:.3}"));
    }

    command.arg("-i").arg(input);

    let options: &[&str] = match extension {
        "mp4" => &[
            "-map", "0:v:0", "-map", "0:a?", "-c:v", "libx264", "-preset", "medium", "-crf",
            "20", "-pix_fmt", "yuv420p", "-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2", "-c:a",
            "aac", "-b:a", "160k", "-movflags", "+faststart",
        ],
        "webm" => &[
            "-map", "0:v:0", "-map", "0:a?", "-c:v", "libvpx-vp9", "-crf", "32", "-b:v", "0",
            "-c:a", "libopus", "-b:a", "128k",
        ],
        "mkv" => &["-map", "0", "-c", "copy"],
        "gif" => &[
            "-vf",
            "fps=15,scale='min(iw,640)':-1:flags=lanczos,split[s0][s1];[s0]palettegen[p];[s1][p]paletteuse",
            "-loop", "0",
        ],
        "webp" => &[
            "-vf", "fps=15,scale='min(iw,720)':-1:flags=lanczos", "-c:v", "libwebp",
            "-lossless", "0", "-q:v", "70", "-loop", "0", "-an",
        ],
        "png" => &["-frames:v", "1"],
        "jpg" => &["-frames:v", "1", "-q:v", "2"],
        other => return Err(format!("Cannot convert to {other}")),
    };

    command.args(options);
    command.arg(output);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console window flashing up.
        command.creation_flags(0x0800_0000);
    }

    command.stdin(Stdio::null());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());

    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "ffmpeg not found".to_owned()
        } else {
            error.to_string()
        }
    })?;

    // Errors are read on a side thread so a full pipe can never stall ffmpeg.
    let mut stderr_pipe = child.stderr.take();
    let stderr_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();

        if let Some(pipe) = stderr_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut bytes);
        }

        bytes
    });

    if let Some(stdout) = child.stdout.take() {
        for line in std::io::BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };

            let (Some(value), Some(total), Some(progress)) =
                (line.strip_prefix("out_time_us="), duration, progress)
            else {
                continue;
            };

            if let Ok(micros) = value.trim().parse::<i64>() {
                if micros > 0 {
                    let fraction = (micros as f64 / 1_000_000.0 / total).clamp(0.0, 1.0);
                    progress.store((fraction * 1000.0) as u32, Ordering::Relaxed);
                }
            }
        }
    }

    let status = child.wait().map_err(|error| error.to_string())?;
    let stderr_bytes = stderr_reader.join().unwrap_or_default();

    if status.success() {
        Ok(())
    } else {
        let text = String::from_utf8_lossy(&stderr_bytes);
        let tail: String = text.chars().rev().take(400).collect::<Vec<_>>().into_iter().rev().collect();
        Err(format!("ffmpeg failed: {}", tail.trim()))
    }
}

fn run_conversion(
    source: &Path,
    kind: MediaKind,
    extension: &str,
    position: f64,
    ffmpeg: &str,
    duration: Option<f64>,
    progress: Option<&AtomicU32>,
) -> Result<PathBuf, String> {
    let output = unique_output_path(source, extension);

    let result = if needs_ffmpeg(kind, extension) {
        run_ffmpeg(
            ffmpeg, source, &output, kind, extension, position, duration, progress,
        )
    } else {
        convert_still_native(source, &output, extension).map_err(|error| error.to_string())
    };

    match result {
        Ok(()) => Ok(output),
        Err(error) => {
            let _ = fs::remove_file(&output);
            Err(error)
        }
    }
}

// ---------------------------------------------------------------------------
// Favorites
// ---------------------------------------------------------------------------

enum FavoriteOutcome {
    Copied,
    AlreadyThere,
}

fn files_identical(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::io::Read;

    let length = fs::metadata(a)?.len();
    if length != fs::metadata(b)?.len() {
        return Ok(false);
    }

    let mut first = BufReader::new(File::open(a)?);
    let mut second = BufReader::new(File::open(b)?);
    let mut first_buffer = vec![0u8; 64 * 1024];
    let mut second_buffer = vec![0u8; 64 * 1024];
    let mut remaining = length;

    while remaining > 0 {
        let chunk = remaining.min(first_buffer.len() as u64) as usize;

        first.read_exact(&mut first_buffer[..chunk])?;
        second.read_exact(&mut second_buffer[..chunk])?;

        if first_buffer[..chunk] != second_buffer[..chunk] {
            return Ok(false);
        }

        remaining -= chunk as u64;
    }

    Ok(true)
}

/// Copies `source` into the favorites folder without ever overwriting: an
/// identical file already there counts as done, a different file with the
/// same name gets " (2)", " (3)", ... appended.
fn copy_to_favorites_dir(source: &Path, favorites: &Path) -> Result<FavoriteOutcome, BoxError> {
    fs::create_dir_all(favorites)?;

    let name = source.file_name().ok_or("Image has no file name")?;

    let source_dir = source.parent().and_then(|dir| dir.canonicalize().ok());
    let favorites_dir = favorites.canonicalize().ok();

    if source_dir.is_some() && source_dir == favorites_dir {
        return Ok(FavoriteOutcome::AlreadyThere);
    }

    let stem = Path::new(name)
        .file_stem()
        .unwrap_or(name)
        .to_string_lossy()
        .into_owned();
    let extension = source.extension().map(|ext| ext.to_string_lossy().into_owned());

    let mut target = favorites.join(name);
    let mut counter = 2;

    while target.exists() {
        if files_identical(source, &target)? {
            return Ok(FavoriteOutcome::AlreadyThere);
        }

        let numbered = match &extension {
            Some(extension) => format!("{stem} ({counter}).{extension}"),
            None => format!("{stem} ({counter})"),
        };

        target = favorites.join(numbered);
        counter += 1;
    }

    let mut part_name = target.clone().into_os_string();
    part_name.push(".yuva-part");
    let part = PathBuf::from(part_name);

    fs::copy(source, &part)?;

    if let Err(error) = fs::rename(&part, &target) {
        let _ = fs::remove_file(&part);
        return Err(error.into());
    }

    Ok(FavoriteOutcome::Copied)
}

// ---------------------------------------------------------------------------
// Saving rotations to disk (JPEG: EXIF tag only, PNG: lossless pixels)
// ---------------------------------------------------------------------------

/// Which EXIF orientation shows the picture turned a further 90 degrees?
/// Worked out by brute force on a tiny asymmetric test image, so it can't
/// disagree with how `image` itself applies orientations when displaying.
fn orientation_after_rotation(current: Orientation, clockwise: bool) -> Option<Orientation> {
    let mut raw = image::RgbaImage::new(2, 3);
    for (index, pixel) in raw.pixels_mut().enumerate() {
        *pixel = image::Rgba([index as u8 * 40 + 10, 0, 0, 255]);
    }
    let raw = image::DynamicImage::ImageRgba8(raw);

    let mut shown = raw.clone();
    shown.apply_orientation(current);

    let wanted = if clockwise {
        shown.rotate90()
    } else {
        shown.rotate270()
    }
    .to_rgba8();

    (1..=8u8).filter_map(Orientation::from_exif).find(|candidate| {
        let mut test = raw.clone();
        test.apply_orientation(*candidate);
        test.to_rgba8() == wanted
    })
}

fn jpeg_orientation(path: &Path) -> Orientation {
    image::ImageReader::open(path)
        .ok()
        .and_then(|reader| reader.with_guessed_format().ok())
        .and_then(|reader| reader.into_decoder().ok())
        .and_then(|mut decoder| decoder.orientation().ok())
        .unwrap_or(Orientation::NoTransforms)
}

/// Lossless: only the EXIF orientation tag changes, pixels are untouched.
fn rotate_jpeg(path: &Path, temp: &Path, clockwise: bool) -> Result<(), BoxError> {
    use little_exif::exif_tag::ExifTag;
    use little_exif::metadata::Metadata;

    let current = jpeg_orientation(path);
    let new = orientation_after_rotation(current, clockwise)
        .ok_or("Could not work out the new orientation")?;

    fs::copy(path, temp)?;

    let mut metadata = Metadata::new_from_path(temp).unwrap_or_else(|_| Metadata::new());
    metadata.set_tag(ExifTag::Orientation(vec![u16::from(new.to_exif())]));
    metadata.write_to_file(temp)?;

    Ok(())
}

/// PNG has no widely supported orientation tag, so rotate the pixels. This is
/// lossless, but extra chunks such as ICC profiles and text are not carried over.
fn rotate_png(path: &Path, temp: &Path, clockwise: bool) -> Result<(), BoxError> {
    let decoder = image::codecs::png::PngDecoder::new(BufReader::new(File::open(path)?))?;

    if decoder.is_apng()? {
        return Err("Animated PNG can't be rotated without losing the animation".into());
    }

    let picture = image::DynamicImage::from_decoder(decoder)?;
    let rotated = if clockwise {
        picture.rotate90()
    } else {
        picture.rotate270()
    };

    rotated.save_with_format(temp, image::ImageFormat::Png)?;

    Ok(())
}

/// The extension must match the real content (the EXIF writer goes by it),
/// even if the original file has a wrong one.
fn temp_path_for(path: &Path, extension: &str) -> PathBuf {
    path.with_extension(format!("yuva-tmp.{extension}"))
}

/// Writes the rotated file next to the original, then swaps it in, so a crash
/// or full disk can never leave a half-written image. The modified date is kept.
fn rotate_file_on_disk(path: &Path, clockwise: bool) -> Result<(), BoxError> {
    let format = sniff_format(path)?;
    let modified = fs::metadata(path)?.modified().ok();

    let temp_extension = match format {
        image::ImageFormat::Jpeg => "jpg",
        image::ImageFormat::Png => "png",
        _ => return Err("Rotation can only be saved for JPEG and PNG".into()),
    };

    let temp = temp_path_for(path, temp_extension);

    let written = match format {
        image::ImageFormat::Jpeg => rotate_jpeg(path, &temp, clockwise),
        image::ImageFormat::Png => rotate_png(path, &temp, clockwise),
        _ => Err("Rotation can only be saved for JPEG and PNG".into()),
    };

    if let Err(error) = written {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }

    if let Some(modified) = modified {
        if let Ok(file) = fs::OpenOptions::new().write(true).open(&temp) {
            let _ = file.set_modified(modified);
        }
    }

    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Background loader: worker pool + small LRU cache
// ---------------------------------------------------------------------------

/// Decoder threads: half the logical cores, but between 3 and 8.
fn loader_thread_count() -> usize {
    std::thread::available_parallelism()
        .map(|cores| cores.get())
        .unwrap_or(4)
        .div_ceil(2)
        .clamp(3, 8)
}

struct Job {
    path: PathBuf,
    epoch: u64,
}

enum LoadOutcome {
    Loaded(Arc<DecodedImage>),
    Failed(String),
    /// The job was queued for a navigation the user has since moved past.
    Cancelled,
}

struct LoadResult {
    path: PathBuf,
    outcome: LoadOutcome,
}

struct Loader {
    jobs: Sender<Job>,
    results: Receiver<LoadResult>,
    /// Bumped on every navigation; queued jobs from older epochs are skipped,
    /// so holding an arrow key doesn't decode every image you flew past.
    epoch: Arc<AtomicU64>,
    in_flight: HashSet<PathBuf>,
    /// How many bytes of decoded images to keep around.
    budget: usize,
    /// Least recently used first.
    cache: Vec<(PathBuf, Arc<DecodedImage>)>,
    cache_bytes: usize,
}

impl Loader {
    fn new(ctx: &egui::Context) -> Self {
        let (job_tx, job_rx) = mpsc::channel::<Job>();
        let (result_tx, result_rx) = mpsc::channel::<LoadResult>();

        let job_rx = Arc::new(Mutex::new(job_rx));
        let epoch = Arc::new(AtomicU64::new(0));

        for n in 0..loader_thread_count() {
            let job_rx = Arc::clone(&job_rx);
            let result_tx = result_tx.clone();
            let epoch = Arc::clone(&epoch);
            let ctx = ctx.clone();

            let spawned = std::thread::Builder::new()
                .name(format!("yuva-loader-{n}"))
                .spawn(move || {
                    loop {
                        let received =
                            job_rx.lock().unwrap_or_else(|e| e.into_inner()).recv();

                        let Ok(job) = received else {
                            break;
                        };

                        let outcome = if epoch.load(Ordering::Relaxed) != job.epoch {
                            LoadOutcome::Cancelled
                        } else {
                            match std::panic::catch_unwind(
                                std::panic::AssertUnwindSafe(|| decode_frames(&job.path)),
                            ) {
                                Ok(Ok(image)) => LoadOutcome::Loaded(Arc::new(image)),
                                Ok(Err(error)) => LoadOutcome::Failed(error.to_string()),
                                Err(_) => LoadOutcome::Failed("Decoder panicked".to_owned()),
                            }
                        };

                        if result_tx
                            .send(LoadResult {
                                path: job.path,
                                outcome,
                            })
                            .is_err()
                        {
                            break;
                        }

                        ctx.request_repaint();
                    }
                });

            if let Err(error) = spawned {
                tracing::error!(error = %error, "Could not start loader thread");
            }
        }

        Self {
            jobs: job_tx,
            results: result_rx,
            epoch,
            in_flight: HashSet::new(),
            budget: DEFAULT_CACHE_MEGABYTES as usize * 1024 * 1024,
            cache: Vec::new(),
            cache_bytes: 0,
        }
    }

    fn set_budget(&mut self, bytes: usize) {
        if bytes == self.budget {
            return;
        }

        self.budget = bytes;

        while self.cache_bytes > self.budget && self.cache.len() > 1 {
            let (_, old) = self.cache.remove(0);
            self.cache_bytes = self.cache_bytes.saturating_sub(old.bytes);
        }
    }

    fn bump_epoch(&self) {
        self.epoch.fetch_add(1, Ordering::Relaxed);
    }

    /// Returns a cached image and marks it as recently used.
    fn get(&mut self, path: &Path) -> Option<Arc<DecodedImage>> {
        let index = self.cache.iter().position(|(cached, _)| cached == path)?;
        let entry = self.cache.remove(index);
        let image = Arc::clone(&entry.1);
        self.cache.push(entry);
        Some(image)
    }

    /// Queue a decode unless the image is cached or already being decoded.
    fn request(&mut self, path: &Path) {
        if self.in_flight.contains(path)
            || self.cache.iter().any(|(cached, _)| cached == path)
        {
            return;
        }

        let job = Job {
            path: path.to_path_buf(),
            epoch: self.epoch.load(Ordering::Relaxed),
        };

        if self.jobs.send(job).is_ok() {
            self.in_flight.insert(path.to_path_buf());
        }
    }

    fn forget(&mut self, path: &Path) {
        if let Some(index) = self.cache.iter().position(|(cached, _)| cached == path) {
            let (_, old) = self.cache.remove(index);
            self.cache_bytes = self.cache_bytes.saturating_sub(old.bytes);
        }
    }

    fn insert(&mut self, path: PathBuf, image: Arc<DecodedImage>) {
        if image.bytes > self.budget {
            return;
        }

        self.forget(&path);
        self.cache_bytes += image.bytes;
        self.cache.push((path, image));

        while self.cache_bytes > self.budget && self.cache.len() > 1 {
            let (_, old) = self.cache.remove(0);
            self.cache_bytes = self.cache_bytes.saturating_sub(old.bytes);
        }
    }

    fn poll(&mut self) -> Vec<LoadResult> {
        let mut finished = Vec::new();

        while let Ok(result) = self.results.try_recv() {
            self.in_flight.remove(&result.path);

            if let LoadOutcome::Loaded(image) = &result.outcome {
                self.insert(result.path.clone(), Arc::clone(image));
            }

            finished.push(result);
        }

        finished
    }
}

// ---------------------------------------------------------------------------
// Windows: release the mouse button after a native drag
// ---------------------------------------------------------------------------

/// Windows runs the whole drag-and-drop inside a modal OLE loop that swallows
/// the left-button release. Neither winit nor egui ever sees it, so egui keeps
/// believing the button is held: panning sticks to the cursor, and the next
/// drag can't start until you click once.
///
/// Just posting a button-up isn't enough: when you drop onto Explorer the
/// cursor is outside our window, and egui-winit silently discards button
/// events while the pointer is outside. So first post a mouse move to a point
/// inside the window (winit then reports the pointer as entered), then the
/// button-up. Windows immediately reports the real cursor leaving again.
#[cfg(windows)]
fn release_stuck_left_button(frame: &eframe::Frame, inside_pos: Pos2, pixels_per_point: f32) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_LBUTTONUP: u32 = 0x0202;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
    }

    let Ok(handle) = frame.window_handle() else {
        return;
    };

    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };

    let x = (inside_pos.x * pixels_per_point) as i32 as i16 as u16 as u32;
    let y = (inside_pos.y * pixels_per_point) as i32 as i16 as u16 as u32;
    let lparam = ((y << 16) | x) as i32 as isize;

    // SAFETY: plain Win32 calls with a window handle owned by this process.
    unsafe {
        PostMessageW(handle.hwnd.get(), WM_MOUSEMOVE, 0, lparam);
        PostMessageW(handle.hwnd.get(), WM_LBUTTONUP, 0, lparam);
    }
}

/// For the log: is this window the one that has focus, and does it have the
/// styles Windows needs for Win+Arrow snapping?
#[cfg(windows)]
fn log_window_state(frame: &eframe::Frame) {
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
fn spawn_window_watcher() {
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
fn spawn_window_watcher() {}

#[cfg(not(windows))]
fn log_window_state(_frame: &eframe::Frame) {}

#[cfg(not(windows))]
fn release_stuck_left_button(_frame: &eframe::Frame, _inside_pos: Pos2, _pixels_per_point: f32) {}

// ---------------------------------------------------------------------------
// Painting helpers
// ---------------------------------------------------------------------------

fn load_embedded_png(ctx: &egui::Context, name: &str, bytes: &[u8]) -> Option<TextureHandle> {
    let picture = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    let size = [picture.width() as usize, picture.height() as usize];
    let color = ColorImage::from_rgba_unmultiplied(size, picture.as_raw());

    Some(ctx.load_texture(name, color, egui::TextureOptions::LINEAR))
}

fn window_icon() -> Option<egui::IconData> {
    let picture = image::load_from_memory_with_format(WINDOW_ICON_ICO, image::ImageFormat::Ico)
        .ok()?
        .into_rgba8();
    let (width, height) = picture.dimensions();

    Some(egui::IconData {
        rgba: picture.into_raw(),
        width,
        height,
    })
}

fn measure_pill(painter: &egui::Painter, top_left: Pos2, text: &str) -> Rect {
    let galley = painter.layout_no_wrap(
        text.to_owned(),
        FontId::proportional(16.0),
        egui::Color32::WHITE,
    );

    Rect::from_min_size(top_left, galley.size() + Vec2::new(24.0, 14.0))
}

fn paint_pill(painter: &egui::Painter, top_left: Pos2, text: &str, fill: egui::Color32) -> Rect {
    let galley = painter.layout_no_wrap(
        text.to_owned(),
        FontId::proportional(16.0),
        egui::Color32::WHITE,
    );

    let rect = Rect::from_min_size(top_left, galley.size() + Vec2::new(24.0, 14.0));

    painter.rect_filled(rect, 5.0, fill);
    painter.galley(
        rect.center() - galley.size() / 2.0,
        galley,
        egui::Color32::WHITE,
    );

    rect
}

fn paint_arrow(
    painter: &egui::Painter,
    rect: Rect,
    texture: Option<egui::TextureId>,
    direction: f32,
    gray: u8,
) {
    painter.rect_filled(rect, 5.0, egui::Color32::from_gray(gray));

    if let Some(texture) = texture {
        let icon = Rect::from_center_size(rect.center(), Vec2::splat(rect.width() * 0.62));

        painter.image(
            texture,
            icon,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        return;
    }

    // Fallback if the embedded image could not be decoded.
    let center = rect.center();
    let tip = Pos2::new(center.x + direction * 8.0, center.y);
    let shaft_start = Pos2::new(center.x - direction * 8.0, center.y);
    let head_upper = Pos2::new(center.x - direction * 3.0, center.y - 6.0);
    let head_lower = Pos2::new(center.x - direction * 3.0, center.y + 6.0);

    let stroke = egui::Stroke::new(2.5, egui::Color32::WHITE);

    painter.line_segment([shaft_start, tip], stroke);
    painter.line_segment([head_upper, tip], stroke);
    painter.line_segment([head_lower, tip], stroke);
}

/// "Yuva - photo.jpg", with long names shortened to "very long na...".
fn window_title(path: Option<&Path>, position: Option<(usize, usize)>) -> String {
    let Some(path) = path else {
        return "Yuva".to_owned();
    };

    let name = file_name(path);

    let shown = if name.chars().count() > MAX_TITLE_NAME_CHARS {
        let kept: String = name.chars().take(MAX_TITLE_NAME_CHARS - 3).collect();
        format!("{kept}...")
    } else {
        name
    };

    match position {
        Some((index, total)) => format!("Yuva - {index} / {total} - {shown}"),
        None => format!("Yuva - {shown}"),
    }
}

fn format_clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (hours, minutes, secs) = (total / 3600, (total / 60) % 60, total % 60);

    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}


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

struct ConvertTask {
    rx: Receiver<Result<PathBuf, String>>,
    label: String,
    /// Per-mille done (0..=1000) or `PROGRESS_UNKNOWN`. `None` for quick
    /// conversions that don't get a progress panel at all.
    progress: Option<Arc<AtomicU32>>,
    started: Instant,
}

struct FavoriteTask {
    rx: Receiver<Result<FavoriteOutcome, String>>,
}

struct RotationJob {
    path: PathBuf,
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
    Delete,
    Trash,
    NewInstance,
}

struct Yuva {
    texture: Option<TextureHandle>,
    current: Option<Arc<DecodedImage>>,
    current_frame: usize,
    last_frame: Instant,

    files: Vec<PathBuf>,
    current_file: usize,
    pending_moved_file: Option<PendingMove>,

    loader: Loader,
    wanted: Option<Wanted>,
    rotation: Option<RotationJob>,
    favorite_task: Option<FavoriteTask>,
    folder_pick: Option<(PickTarget, Receiver<Option<PathBuf>>)>,

    settings: Settings,
    /// What was last written to disk, to notice changes and save them at once.
    saved_settings: Settings,
    /// The smoothing the current texture was uploaded with.
    applied_smoothing: bool,
    settings_open: bool,
    settings_tab: SettingsTab,
    properties: Option<FileProperties>,
    rename: Option<RenameState>,
    convert_task: Option<ConvertTask>,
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
    arrow_left: Option<TextureHandle>,
    arrow_right: Option<TextureHandle>,

    gl: Option<Arc<eframe::glow::Context>>,
    gl_proc: Option<video::GlProc>,
    video: Option<VideoPlayer>,
    video_active: bool,
    /// Where the window was on the previous frame, and until when it counts as
    /// "being dragged" (see `keep_redrawing_while_window_moves`).
    last_window_pos: Option<Pos2>,
    window_moving_until: Option<Instant>,
    /// For the log: frames drawn, and the longest gap between two of them,
    /// during the current window drag.
    move_frames: u32,
    move_started: Option<Instant>,
    move_last_frame: Option<Instant>,
    move_longest_gap: Duration,
    video_init_failed: bool,
    video_scrubbing: bool,
    video_resume: Option<VideoResume>,
    video_loaded_at: Option<Instant>,

    zoom_scale: Option<f32>,
    /// Fill mode: the image covers the whole window (follows window resizes).
    fill: bool,
    fill_requested: bool,
    pan_offset: Vec2,

    /// Set while the "Are you sure?" dialog for a permanent delete is open.
    confirm_delete: Option<PathBuf>,
    /// After a native drag, egui may still think the button is held. Ignore
    /// primary-button dragging until a real button event arrives.
    ignore_stale_primary: bool,

    notice: Option<(String, Instant)>,
    load_error: Option<String>,
}

impl Yuva {
    fn new(cc: &eframe::CreationContext<'_>, path: Option<&Path>) -> Self {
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

        let mut app = Self {
            texture: None,
            current: None,
            current_frame: 0,
            last_frame: Instant::now(),
            files: Vec::new(),
            current_file: 0,
            pending_moved_file: None,
            loader: Loader::new(&cc.egui_ctx),
            wanted: None,
            rotation: None,
            favorite_task: None,
            folder_pick: None,
            settings: loaded_settings.clone(),
            applied_smoothing: loaded_settings.smooth_downscaling,
            saved_settings: loaded_settings,
            settings_open: false,
            settings_tab: SettingsTab::General,
            properties: None,
            rename: None,
            convert_task: None,
            title_path: None,
            last_title: "Yuva".to_owned(),
            scan_task: None,
            open_scan: None,
            refresh_requested: false,
            last_refresh: Instant::now(),
            started: Instant::now(),
            window_logs: 0,
            arrow_left: load_embedded_png(&cc.egui_ctx, "arrow-left", ARROW_LEFT_PNG),
            arrow_right: load_embedded_png(&cc.egui_ctx, "arrow-right", ARROW_RIGHT_PNG),
            gl: cc.gl.clone(),
            gl_proc: cc.get_proc_address.clone(),
            video: None,
            video_active: false,
            last_window_pos: None,
            window_moving_until: None,
            move_frames: 0,
            move_started: None,
            move_last_frame: None,
            move_longest_gap: Duration::ZERO,
            video_init_failed: false,
            video_scrubbing: false,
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
        };

        if let Some(path) = path {
            tracing::info!(path = %path.display(), "Opening startup image");
            app.open_path(&cc.egui_ctx, path);
        }

        app
    }

    fn set_notice(&mut self, text: impl Into<String>, duration: Duration) {
        self.notice = Some((text.into(), Instant::now() + duration));
    }

    // ----- opening and navigating -------------------------------------------

    /// Open an image from outside the current list (startup / drag-and-drop).
    fn open_path(&mut self, ctx: &egui::Context, path: &Path) {
        let resolved = match path.canonicalize() {
            Ok(resolved) => normalize_path(resolved),
            Err(error) => {
                tracing::error!(
                    path = %path.display(),
                    error = %error,
                    "Could not resolve image path"
                );
                self.load_error = Some(format!("Could not open {}", file_name(path)));
                self.set_notice("Could not open image", NOTICE_ERROR);
                ctx.request_repaint();
                return;
            }
        };

        // List the folder in the background while the image itself is decoded.
        let scan_path = resolved.clone();
        let (scan_tx, scan_rx) = mpsc::channel();

        std::thread::spawn(move || {
            let _ = scan_tx.send(directory_images(&scan_path));
        });

        self.open_scan = Some((resolved.clone(), scan_rx));

        self.video_resume = None;
        self.loader.bump_epoch();
        // Re-read from disk in case the file changed since it was cached.
        self.loader.forget(&resolved);

        self.wanted = Some(Wanted {
            path: resolved.clone(),
            index: None,
            direction: 1,
            skips_left: 0,
            notice: None,
            started: Instant::now(),
        });

        // Videos go to mpv, everything else to the image decoder.
        if video::is_video_path(&resolved) {
            self.start_video_wanted(ctx, &resolved);
        } else {
            self.loader.request(&resolved);
        }

        ctx.request_repaint();
    }

    fn go_to(
        &mut self,
        ctx: &egui::Context,
        index: usize,
        direction: isize,
        notice: Option<&'static str>,
    ) {
        let Some(path) = self.files.get(index).cloned() else {
            return;
        };

        self.notice = None;
        self.video_resume = None;
        self.loader.bump_epoch();

        self.wanted = Some(Wanted {
            path,
            index: Some(index),
            direction,
            skips_left: self.files.len(),
            notice,
            started: Instant::now(),
        });

        self.request_wanted(ctx);
    }

    fn request_wanted(&mut self, ctx: &egui::Context) {
        let Some(path) = self.wanted.as_ref().map(|wanted| wanted.path.clone()) else {
            return;
        };

        if video::is_video_path(&path) {
            self.start_video_wanted(ctx, &path);
            return;
        }

        match self.loader.get(&path) {
            Some(image) => self.show_wanted(ctx, image),
            None => {
                self.loader.request(&path);
                ctx.request_repaint();
            }
        }
    }

    /// Index navigation is relative to where the user is *heading*, so
    /// tapping Right three times quickly lands three images ahead.
    fn pending_index(&self) -> usize {
        self.wanted
            .as_ref()
            .and_then(|wanted| wanted.index)
            .unwrap_or(self.current_file)
            .min(self.files.len().saturating_sub(1))
    }

    fn navigate(&mut self, ctx: &egui::Context, direction: isize) {
        if self.files.len() < 2 {
            tracing::debug!("Navigation ignored: fewer than two images");
            return;
        }

        let count = self.files.len();
        let base = self.pending_index();
        let target = (base as isize + direction).rem_euclid(count as isize) as usize;

        let wrapped = (direction < 0 && base == 0) || (direction > 0 && base == count - 1);

        if wrapped && !self.settings.wrap_around {
            // Stop at the ends instead of wrapping around.
            let text = if direction < 0 {
                "First image"
            } else {
                "Last image"
            };
            self.set_notice(text, NOTICE_SHORT);
            ctx.request_repaint();
            return;
        }

        let notice = if wrapped {
            Some(if direction < 0 {
                "Last image"
            } else {
                "First image"
            })
        } else {
            None
        };

        self.go_to(ctx, target, direction, notice);
    }

    fn jump_to_edge(&mut self, ctx: &egui::Context, last: bool) {
        let count = self.files.len();
        if count < 2 {
            return;
        }

        let target = if last { count - 1 } else { 0 };
        if target == self.pending_index() {
            return;
        }

        self.go_to(ctx, target, if last { -1 } else { 1 }, None);
    }

    fn poll_loader(&mut self, ctx: &egui::Context) {
        for result in self.loader.poll() {
            let is_wanted = self
                .wanted
                .as_ref()
                .is_some_and(|wanted| wanted.path == result.path);

            match result.outcome {
                LoadOutcome::Loaded(image) => {
                    if is_wanted {
                        self.show_wanted(ctx, image);
                    }
                }
                LoadOutcome::Cancelled => {
                    if is_wanted {
                        self.loader.request(&result.path);
                    }
                }
                LoadOutcome::Failed(error) => {
                    tracing::error!(
                        path = %result.path.display(),
                        error = %error,
                        "Could not decode image"
                    );

                    if is_wanted {
                        self.wanted_failed(ctx);
                    }
                }
            }
        }
    }

    fn wanted_failed(&mut self, ctx: &egui::Context) {
        let Some(mut wanted) = self.wanted.take() else {
            return;
        };

        match wanted.index {
            Some(index) if wanted.skips_left > 1 && self.files.len() > 1 => {
                // Skip unreadable images in the direction of travel.
                let count = self.files.len() as isize;
                let next = (index as isize + wanted.direction).rem_euclid(count) as usize;

                wanted.index = Some(next);
                wanted.path = self.files[next].clone();
                wanted.skips_left -= 1;

                self.wanted = Some(wanted);
                self.request_wanted(ctx);
            }
            _ => {
                if wanted.index.is_none() {
                    self.load_error =
                        Some(format!("Could not open {}", file_name(&wanted.path)));
                }

                self.set_notice("Could not open image", NOTICE_ERROR);
                ctx.request_repaint();
            }
        }
    }

    fn show_wanted(&mut self, ctx: &egui::Context, image: Arc<DecodedImage>) {
        let Some(wanted) = self.wanted.take() else {
            return;
        };

        self.stop_video();

        let first = Arc::clone(&image.frames[0].image);

        match &mut self.texture {
            Some(texture) => texture.set(first, texture_options(self.settings.smooth_downscaling)),
            None => {
                self.texture = Some(ctx.load_texture(
                    "yuva-image",
                    first,
                    texture_options(self.settings.smooth_downscaling),
                ));
            }
        }

        match wanted.index {
            Some(index) => self.current_file = index,
            None => {
                let mut files = self.take_open_scan(&wanted.path);

                if !files.contains(&wanted.path) {
                    files.push(wanted.path.clone());
                    sort_files(&mut files);
                }

                self.current_file = files
                    .iter()
                    .position(|file| file == &wanted.path)
                    .unwrap_or(0);
                self.files = files;
            }
        }

        let frame_count = image.frames.len();

        self.title_path = Some(wanted.path.clone());

        self.current = Some(image);
        self.current_frame = 0;
        self.last_frame = Instant::now();
        self.zoom_scale = None;
        self.fill = false;
        self.pan_offset = Vec2::ZERO;
        self.load_error = None;
        self.notice = wanted
            .notice
            .map(|text| (text.to_owned(), Instant::now() + NOTICE_SHORT));

        tracing::info!(
            path = %wanted.path.display(),
            index = self.current_file + 1,
            total = self.files.len(),
            frame_count,
            "Showing image"
        );

        self.prefetch_neighbours(wanted.direction);
        ctx.request_repaint();
    }

    /// Decode the next and previous images in the background so stepping
    /// through a folder is instant. The direction of travel goes first.
    fn prefetch_neighbours(&mut self, direction: isize) {
        let count = self.files.len();
        let distance = self.settings.preload_distance as usize;

        if count < 2 || distance == 0 {
            return;
        }

        // Nearest first, the direction of travel before the other side.
        let mut order: Vec<usize> = Vec::new();

        for step in 1..=distance {
            let forward = (self.current_file + step) % count;
            let backward = (self.current_file + count - (step % count)) % count;

            let pair = if direction >= 0 {
                [forward, backward]
            } else {
                [backward, forward]
            };

            for index in pair {
                if index != self.current_file && !order.contains(&index) {
                    order.push(index);
                }
            }
        }

        for index in order {
            if !video::is_video_path(&self.files[index]) {
                let path = self.files[index].clone();
                self.loader.request(&path);
            }
        }
    }

    fn clear_viewer(&mut self) {
        self.stop_video();
        self.video_resume = None;
        self.texture = None;
        self.current = None;
        self.wanted = None;
        self.files.clear();
        self.current_frame = 0;
        self.current_file = 0;
        self.zoom_scale = None;
        self.fill = false;
        self.pan_offset = Vec2::ZERO;
        self.notice = None;
    }

    // ----- favorites, settings ------------------------------------------------

    fn open_properties(&mut self) {
        let Some(path) = self.files.get(self.current_file).cloned() else {
            return;
        };

        let animation = if self.video_active {
            self.video.as_ref().and_then(|video| video.describe())
        } else {
            self.current.as_deref().and_then(animation_summary)
        };

        let mut properties = read_properties(&path, animation);

        if self.video_active {
            if let Some(size) = self.video.as_ref().and_then(|video| video.video_size()) {
                properties.dimensions = Some(size);
            }
        }

        self.properties = Some(properties);
    }

    fn show_properties(&mut self, ctx: &egui::Context) {
        let mut open = true;

        if let Some(properties) = &self.properties {
            egui::Window::new("Properties")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.set_max_width(520.0);

                    egui::Grid::new("properties-grid")
                        .num_columns(2)
                        .striped(true)
                        .spacing([24.0, 6.0])
                        .show(ui, |ui| {
                            properties_row(ui, "Name", &file_name(&properties.path));

                            if let Some(folder) = properties.path.parent() {
                                properties_row(ui, "Folder", &folder.to_string_lossy());
                            }

                            if let Some(format) = &properties.format {
                                properties_row(ui, "Type", format);
                            }

                            if let Some((width, height)) = properties.dimensions {
                                let megapixels = width as f64 * height as f64 / 1_000_000.0;
                                properties_row(
                                    ui,
                                    "Dimensions",
                                    &format!("{width} x {height} px ({megapixels:.1} MP)"),
                                );
                            }

                            if let Some(color) = &properties.color {
                                properties_row(ui, "Color", color);
                            }

                            if let Some(animation) = &properties.animation {
                                let label = if properties.format.as_deref() == Some("Video") {
                                    "Video"
                                } else {
                                    "Animation"
                                };
                                properties_row(ui, label, animation);
                            }

                            if let Some(orientation) = &properties.orientation {
                                properties_row(ui, "Orientation", orientation);
                            }

                            if let Some(bytes) = properties.size_bytes {
                                properties_row(ui, "Size", &human_size(bytes));
                            }

                            if let Some(modified) = &properties.modified {
                                properties_row(ui, "Modified", modified);
                            }

                            if let Some(created) = &properties.created {
                                properties_row(ui, "Created", created);
                            }

                            if properties.read_only {
                                properties_row(ui, "Attributes", "Read-only");
                            }
                        });

                    if let Some(error) = &properties.error {
                        ui.add_space(6.0);
                        ui.colored_label(
                            egui::Color32::LIGHT_RED,
                            format!("Could not read all details: {error}"),
                        );
                    }
                });
        }

        if !open {
            self.properties = None;
        }
    }

    fn handle_properties_keys(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};

        let close = ctx.input(|i| i.key_pressed(Key::Escape))
            || ctx.input_mut(|i| i.consume_key(Modifiers::ALT, Key::Enter));

        if close {
            self.properties = None;
        }
    }

    fn open_settings(&mut self, tab: SettingsTab) {
        self.settings_open = true;
        self.settings_tab = tab;
    }

    fn request_favorite(&mut self, ctx: &egui::Context) {
        if self.favorite_task.is_some() {
            return;
        }

        let Some(source) = self.files.get(self.current_file).cloned() else {
            return;
        };

        let directory = self.settings.favorites_dir.trim().to_owned();

        if directory.is_empty() {
            self.open_settings(SettingsTab::General);
            self.set_notice("Choose a favorites folder first", NOTICE_ERROR);
            ctx.request_repaint();
            return;
        }

        tracing::info!(
            path = %source.display(),
            favorites = %directory,
            "Copying image to favorites"
        );

        let (tx, rx) = mpsc::channel();
        let thread_ctx = ctx.clone();

        std::thread::spawn(move || {
            let result = copy_to_favorites_dir(&source, Path::new(&directory))
                .map_err(|error| error.to_string());
            let _ = tx.send(result);
            thread_ctx.request_repaint();
        });

        self.favorite_task = Some(FavoriteTask { rx });
    }

    fn poll_favorite(&mut self, ctx: &egui::Context) {
        let Some(attempt) = self.favorite_task.as_ref().map(|task| task.rx.try_recv()) else {
            return;
        };

        let outcome = match attempt {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Copy thread stopped".to_owned()),
        };

        self.favorite_task = None;

        match outcome {
            Ok(FavoriteOutcome::Copied) => self.set_notice("Copied to favorites", NOTICE_SHORT),
            Ok(FavoriteOutcome::AlreadyThere) => {
                self.set_notice("Already in favorites", NOTICE_SHORT)
            }
            Err(error) => {
                tracing::error!(error = %error, "Could not copy to favorites");
                self.set_notice("Could not copy to favorites", NOTICE_ERROR);
            }
        }

        ctx.request_repaint();
    }

    fn pick_path(&mut self, ctx: &egui::Context, target: PickTarget) {
        if self.folder_pick.is_some() {
            return;
        }

        let current = match target {
            PickTarget::FavoritesFolder => self.settings.favorites_dir.clone(),
            PickTarget::ImageEditor => self.settings.image_editor.clone(),
            PickTarget::VideoEditor => self.settings.video_editor.clone(),
            PickTarget::Ffmpeg => self.settings.ffmpeg_path.clone(),
        };

        let start = PathBuf::from(current.trim());
        let (tx, rx) = mpsc::channel();
        let thread_ctx = ctx.clone();

        std::thread::spawn(move || {
            let picked = match target {
                PickTarget::FavoritesFolder => {
                    let mut dialog = rfd::FileDialog::new().set_title("Choose favorites folder");

                    if start.is_dir() {
                        dialog = dialog.set_directory(&start);
                    }

                    dialog.pick_folder()
                }
                PickTarget::ImageEditor | PickTarget::VideoEditor | PickTarget::Ffmpeg => {
                    let mut dialog = rfd::FileDialog::new().set_title("Choose the editor program");

                    if let Some(parent) = start.parent().filter(|parent| parent.is_dir()) {
                        dialog = dialog.set_directory(parent);
                    }

                    dialog.pick_file()
                }
            };

            let _ = tx.send(picked);
            thread_ctx.request_repaint();
        });

        self.folder_pick = Some((target, rx));
    }

    fn poll_folder_pick(&mut self) {
        let Some(attempt) = self
            .folder_pick
            .as_ref()
            .map(|(target, rx)| (*target, rx.try_recv()))
        else {
            return;
        };

        match attempt {
            (target, Ok(picked)) => {
                if let Some(path) = picked {
                    let text = path.to_string_lossy().into_owned();

                    match target {
                        PickTarget::FavoritesFolder => self.settings.favorites_dir = text,
                        PickTarget::ImageEditor => self.settings.image_editor = text,
                        PickTarget::VideoEditor => self.settings.video_editor = text,
                        PickTarget::Ffmpeg => self.settings.ffmpeg_path = text,
                    }
                }

                self.folder_pick = None;
            }
            (_, Err(TryRecvError::Empty)) => {}
            (_, Err(TryRecvError::Disconnected)) => self.folder_pick = None,
        }
    }

    fn show_settings(&mut self, ctx: &egui::Context) {
        let mut open = true;
        let mut browse: Option<PickTarget> = None;

        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.settings_tab, SettingsTab::General, "Settings");
                    ui.selectable_value(&mut self.settings_tab, SettingsTab::Controls, "Controls");
                    ui.selectable_value(&mut self.settings_tab, SettingsTab::About, "About");
                });

                ui.separator();

                match self.settings_tab {
                    SettingsTab::General => {
                        ui.strong("Background");

                        ui.horizontal(|ui| {
                            ui.radio_value(
                                &mut self.settings.background_style,
                                BackgroundStyle::Solid,
                                "Solid color",
                            );
                            ui.radio_value(
                                &mut self.settings.background_style,
                                BackgroundStyle::Checkerboard,
                                "Checkerboard",
                            );
                        });

                        let solid = self.settings.background_style == BackgroundStyle::Solid;

                        ui.add_enabled_ui(solid, |ui| {
                            ui.horizontal(|ui| {
                                ui.label("Hex color:");

                                ui.add(
                                    egui::TextEdit::singleline(&mut self.settings.background_hex)
                                        .desired_width(80.0)
                                        .char_limit(7)
                                        .hint_text("#000000"),
                                );

                                let parsed = parse_hex_color(&self.settings.background_hex);
                                let (swatch, _) =
                                    ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::hover());

                                ui.painter().rect_filled(
                                    swatch,
                                    3.0,
                                    parsed.unwrap_or(egui::Color32::DARK_GRAY),
                                );

                                if parsed.is_none() {
                                    ui.colored_label(egui::Color32::LIGHT_RED, "Invalid");
                                }

                                if ui.button("Reset").clicked() {
                                    self.settings.background_hex = "#000000".to_owned();
                                }
                            });
                        });

                        ui.add_space(8.0);
                        ui.strong("Images");
                        ui.checkbox(
                            &mut self.settings.smooth_downscaling,
                            "Smooth large images when zoomed out",
                        );
                        ui.add(
                            egui::Slider::new(&mut self.settings.preload_distance, 0..=6)
                                .text("Images preloaded each side"),
                        );
                        ui.add(
                            egui::Slider::new(&mut self.settings.cache_megabytes, 128..=4096)
                                .text("Image cache (MB)"),
                        );

                        ui.add_space(8.0);
                        ui.strong("Favorites folder");

                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.favorites_dir)
                                    .desired_width(260.0)
                                    .hint_text("Where \"Copy to favorites\" saves"),
                            );

                            if ui.button("Browse...").clicked() {
                                browse = Some(PickTarget::FavoritesFolder);
                            }
                        });

                        ui.add_space(8.0);
                        ui.strong("Open in editor");

                        for (label, target) in [
                            ("Image editor", PickTarget::ImageEditor),
                            ("Video editor", PickTarget::VideoEditor),
                        ] {
                            ui.horizontal(|ui| {
                                let field = if target == PickTarget::ImageEditor {
                                    &mut self.settings.image_editor
                                } else {
                                    &mut self.settings.video_editor
                                };

                                ui.label(format!("{label}:"));
                                ui.add(
                                    egui::TextEdit::singleline(field)
                                        .desired_width(240.0)
                                        .hint_text("Path to the program (.exe)"),
                                );

                                if ui.button("Browse...").clicked() {
                                    browse = Some(target);
                                }
                            });
                        }

                        ui.add_space(8.0);
                        ui.strong("Convert");

                        ui.horizontal(|ui| {
                            ui.label("ffmpeg:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.ffmpeg_path)
                                    .desired_width(240.0)
                                    .hint_text("empty = PATH or next to yuva.exe"),
                            );

                            if ui.button("Browse...").clicked() {
                                browse = Some(PickTarget::Ffmpeg);
                            }
                        });
                        ui.small("Only needed for video and animation conversions.");

                        ui.add_space(8.0);
                        ui.strong("Navigation");

                        ui.checkbox(
                            &mut self.settings.wrap_around,
                            "Wrap around at the first and last image",
                        );

                        if video::ENABLED {
                            ui.add_space(8.0);
                            ui.strong("Video");
                            ui.checkbox(&mut self.settings.video_loop, "Loop videos");
                            ui.checkbox(
                                &mut self.settings.video_click_to_pause,
                                "Click a video to play / pause",
                            );
                            ui.checkbox(
                                &mut self.settings.video_hwdec,
                                "Hardware decoding (GPU)",
                            );

                            ui.horizontal(|ui| {
                                ui.label("Extra mpv options:");
                                ui.add(
                                    egui::TextEdit::singleline(
                                        &mut self.settings.video_extra_options,
                                    )
                                    .desired_width(280.0)
                                    .hint_text("e.g. audio-buffer=0.05 hr-seek=no"),
                                );
                            });
                            ui.small("Applied the next time a video opens.");
                            ui.checkbox(&mut self.settings.video_muted, "Start muted");
                            ui.add(
                                egui::Slider::new(&mut self.settings.video_volume, 0.0..=100.0)
                                    .text("Volume"),
                            );
                        }
                    }
                    SettingsTab::Controls => {
                        egui::Grid::new("controls-grid")
                            .num_columns(2)
                            .striped(true)
                            .spacing([24.0, 6.0])
                            .show(ui, |ui| {
                                let extra: &[(&str, &str)] =
                                    if video::ENABLED { VIDEO_CONTROLS } else { &[] };

                                for (keys, action) in CONTROLS.iter().chain(extra.iter()) {
                                    ui.strong(*keys);
                                    ui.label(*action);
                                    ui.end_row();
                                }
                            });
                    }
                    SettingsTab::About => {
                        ui.heading(format!("Yuva version {VERSION}"));
                    }
                }
            });

        if let Some(target) = browse {
            self.pick_path(ctx, target);
        }

        if !open {
            self.settings_open = false;
        }
    }

    /// Keys while the settings window is open (the rest of the app is paused).
    fn handle_settings_keys(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};

        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.settings_open = false;
            return;
        }

        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F1)) {
            self.settings_tab = SettingsTab::Controls;
        }

        // Typing in a text field must not trigger shortcuts.
        if !ctx.egui_wants_keyboard_input() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::S)) {
            self.settings_open = false;
        }
    }

    /// Keeps the window title in step with the image on screen and its place
    /// in the folder ("Yuva - 3 / 120 - name"). Cheap: only sends on change.
    fn sync_title(&mut self, ctx: &egui::Context) {
        let position = match self.title_path.as_deref() {
            Some(path) if self.files.len() > 1 => {
                let index = if self
                    .files
                    .get(self.current_file)
                    .is_some_and(|file| file == path)
                {
                    Some(self.current_file)
                } else {
                    self.files.iter().position(|file| file == path)
                };

                index.map(|index| (index + 1, self.files.len()))
            }
            _ => None,
        };

        let title = window_title(self.title_path.as_deref(), position);

        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }

    // ----- convert, refresh -------------------------------------------------------

    fn media_kind(&self) -> MediaKind {
        if self.video_active {
            MediaKind::Video
        } else if self
            .current
            .as_ref()
            .is_some_and(|current| current.frames.len() > 1)
        {
            MediaKind::Animated
        } else {
            MediaKind::Still
        }
    }

    fn request_convert(&mut self, ctx: &egui::Context, extension: &'static str) {
        if self.convert_task.is_some() {
            self.set_notice("A conversion is already running", NOTICE_ERROR);
            ctx.request_repaint();
            return;
        }

        let Some(source) = self.files.get(self.current_file).cloned() else {
            return;
        };

        let kind = self.media_kind();
        let position = self
            .video
            .as_ref()
            .filter(|_| kind == MediaKind::Video)
            .and_then(|video| video.position())
            .unwrap_or(0.0);
        let ffmpeg = find_ffmpeg(&self.settings.ffmpeg_path);

        // Only ffmpeg conversions take long enough to deserve a progress bar
        // (not stills, not grabbing a single frame).
        let wants_bar =
            needs_ffmpeg(kind, extension) && !matches!(extension, "png" | "jpg");

        let duration: Option<f64> = match kind {
            MediaKind::Video => self.video.as_ref().and_then(|video| video.duration()),
            MediaKind::Animated => self.current.as_ref().map(|current| {
                current
                    .frames
                    .iter()
                    .map(|frame| frame.delay)
                    .sum::<Duration>()
                    .as_secs_f64()
            }),
            MediaKind::Still => None,
        }
        .filter(|seconds| *seconds > 0.0);

        let progress = wants_bar.then(|| Arc::new(AtomicU32::new(PROGRESS_UNKNOWN)));
        let thread_progress = progress.clone();

        tracing::info!(
            path = %source.display(),
            extension,
            ffmpeg = needs_ffmpeg(kind, extension),
            "Converting"
        );

        let (tx, rx) = mpsc::channel();
        let thread_ctx = ctx.clone();

        std::thread::spawn(move || {
            let result = run_conversion(
                &source,
                kind,
                extension,
                position,
                &ffmpeg,
                duration,
                thread_progress.as_deref(),
            );
            let _ = tx.send(result);
            thread_ctx.request_repaint();
        });

        self.convert_task = Some(ConvertTask {
            rx,
            label: format!("Converting to {extension}..."),
            progress,
            started: Instant::now(),
        });
        ctx.request_repaint();
    }

    fn poll_convert(&mut self, ctx: &egui::Context) {
        let Some(attempt) = self.convert_task.as_ref().map(|task| task.rx.try_recv()) else {
            return;
        };

        let outcome = match attempt {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Conversion thread stopped".to_owned()),
        };

        self.convert_task = None;

        match outcome {
            Ok(output) => {
                tracing::info!(output = %output.display(), "Conversion finished");
                self.refresh_files(ctx, false);
                self.set_notice(format!("Converted: {}", file_name(&output)), NOTICE_SHORT);
            }
            Err(error) => {
                tracing::error!(error = %error, "Conversion failed");

                if error.contains("ffmpeg not found") {
                    self.open_settings(SettingsTab::General);
                    self.set_notice("ffmpeg not found: set its path in Settings", NOTICE_ERROR);
                } else {
                    self.set_notice("Conversion failed", NOTICE_ERROR);
                }
            }
        }

        ctx.request_repaint();
    }

    fn take_open_scan(&mut self, path: &Path) -> Vec<PathBuf> {
        match self.open_scan.take() {
            Some((scanned, rx)) if scanned == path => rx
                .recv()
                .unwrap_or_else(|_| directory_images(path)),
            _ => directory_images(path),
        }
    }

    /// Rescan the current folder in the background. Called by the Refresh
    /// button, F5, and when the window regains focus (e.g. after changing files
    /// in Explorer).
    fn refresh_files(&mut self, ctx: &egui::Context, manual: bool) {
        if self.wanted.is_some() || self.scan_task.is_some() {
            return;
        }

        let Some(current) = self.files.get(self.current_file).cloned() else {
            return;
        };

        self.last_refresh = Instant::now();

        let (tx, rx) = mpsc::channel();
        let thread_ctx = ctx.clone();

        std::thread::spawn(move || {
            let _ = tx.send(directory_images(&current));
            thread_ctx.request_repaint();
        });

        self.scan_task = Some(ScanTask { rx, manual });
    }

    fn poll_scan(&mut self, ctx: &egui::Context) {
        let Some(attempt) = self.scan_task.as_ref().map(|task| task.rx.try_recv()) else {
            return;
        };

        let files = match attempt {
            Ok(files) => files,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.scan_task = None;
                return;
            }
        };

        let Some(task) = self.scan_task.take() else {
            return;
        };

        self.apply_scan(ctx, files, task.manual);
    }

    fn apply_scan(&mut self, ctx: &egui::Context, mut files: Vec<PathBuf>, manual: bool) {
        // You may have moved on while the scan ran; leave that alone.
        if self.wanted.is_some() {
            return;
        }

        let Some(current) = self.files.get(self.current_file).cloned() else {
            return;
        };

        let current_exists = current.exists();

        if current_exists && !files.contains(&current) {
            files.push(current.clone());
            sort_files(&mut files);
        }

        if files == self.files {
            if manual {
                self.set_notice("Folder is up to date", NOTICE_SHORT);
                ctx.request_repaint();
            }
            return;
        }

        let old_count = self.files.len();

        if current_exists {
            self.current_file = files
                .iter()
                .position(|file| file == &current)
                .unwrap_or(0);
            self.files = files;
        } else {
            // The image on screen was removed outside Yuva: show a neighbour.
            let target = self.current_file.min(files.len().saturating_sub(1));
            self.files = files;

            if self.files.is_empty() {
                self.clear_viewer();
                self.title_path = None;
                ctx.request_repaint();
                return;
            }

            self.go_to(ctx, target, 1, None);
        }

        if manual || self.files.len() != old_count {
            self.set_notice(
                format!("Folder updated: {} images", self.files.len()),
                NOTICE_SHORT,
            );
        }

        ctx.request_repaint();
    }

    // ----- rename, editors -----------------------------------------------------

    fn open_rename(&mut self) {
        if self.wanted.is_some() {
            return;
        }

        let Some(path) = self.files.get(self.current_file).cloned() else {
            return;
        };

        let stem = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        let extension = path
            .extension()
            .map(|extension| extension.to_string_lossy().into_owned())
            .unwrap_or_default();

        self.rename = Some(RenameState {
            path,
            stem,
            extension,
            error: None,
            focused_once: false,
        });
    }

    fn apply_rename(&mut self, ctx: &egui::Context, state: &RenameState) -> Result<(), String> {
        let stem = state.stem.trim();

        if stem.is_empty() {
            return Err("Enter a name".to_owned());
        }

        if stem
            .chars()
            .any(|character| character.is_control() || "\\/:*?\"<>|".contains(character))
        {
            return Err("A name can't contain  \\ / : * ? \" < > |".to_owned());
        }

        if stem.ends_with('.') {
            return Err("A name can't end with a dot".to_owned());
        }

        let new_name = if state.extension.is_empty() {
            stem.to_owned()
        } else {
            format!("{stem}.{}", state.extension)
        };

        let parent = state.path.parent().ok_or("This file has no folder")?;
        let new_path = parent.join(&new_name);

        if new_path == state.path {
            return Ok(());
        }

        // Changing only the capitalisation points at the same file on Windows.
        let only_case_changed = new_path.to_string_lossy().to_lowercase()
            == state.path.to_string_lossy().to_lowercase();

        if new_path.exists() && !only_case_changed {
            return Err("A file with that name already exists".to_owned());
        }

        // A playing video keeps its file open, which blocks the rename.
        let mut video_resume = self.release_video();

        if let Err(error) = fs::rename(&state.path, &new_path) {
            if let Some(resume) = video_resume {
                self.resume_video(ctx, resume);
            }

            tracing::error!(
                from = %state.path.display(),
                to = %new_path.display(),
                error = %error,
                "Could not rename file"
            );

            return Err(error.to_string());
        }

        tracing::info!(from = %state.path.display(), to = %new_path.display(), "Renamed file");

        self.loader.forget(&state.path);

        if let Some(slot) = self.files.iter_mut().find(|file| **file == state.path) {
            *slot = new_path.clone();
        }

        sort_files(&mut self.files);

        if let Some(index) = self.files.iter().position(|file| file == &new_path) {
            self.current_file = index;
        }

        self.title_path = Some(new_path.clone());

        if let Some(resume) = video_resume.as_mut() {
            resume.path = new_path.clone();
        }

        if let Some(resume) = video_resume {
            self.resume_video(ctx, resume);
        }

        self.set_notice("Renamed", NOTICE_SHORT);
        ctx.request_repaint();

        Ok(())
    }

    fn show_rename_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut state) = self.rename.take() else {
            return;
        };

        let mut decision: Option<bool> = None;

        egui::Window::new("Rename")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let output = egui::TextEdit::singleline(&mut state.stem)
                        .desired_width(280.0)
                        .show(ui);
                    let response = output.response.clone();

                    if !state.focused_once {
                        // Focus the box and highlight the whole name, so typing
                        // replaces it and Home / End jump to either end.
                        response.request_focus();

                        let length = state.stem.chars().count();
                        let mut text_state = output.state;
                        text_state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(length),
                        )));
                        text_state.store(ui.ctx(), response.id);

                        state.focused_once = true;
                    }

                    if !state.extension.is_empty() {
                        ui.label(format!(".{}", state.extension));
                    }

                    if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        decision = Some(true);
                    }
                });

                if let Some(error) = &state.error {
                    ui.colored_label(egui::Color32::LIGHT_RED, error);
                }

                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    if ui.button("Rename").clicked() {
                        decision = Some(true);
                    }

                    if ui.button("Cancel").clicked() {
                        decision = Some(false);
                    }
                });
            });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            decision = Some(false);
        }

        match decision {
            Some(false) => {}
            Some(true) => match self.apply_rename(ctx, &state) {
                Ok(()) => {}
                Err(message) => {
                    state.error = Some(message);
                    self.rename = Some(state);
                }
            },
            None => self.rename = Some(state),
        }

        ctx.request_repaint();
    }

    fn open_in_editor(&mut self, ctx: &egui::Context, video: bool) {
        let Some(path) = self.files.get(self.current_file).cloned() else {
            return;
        };

        let editor = if video {
            self.settings.video_editor.trim().to_owned()
        } else {
            self.settings.image_editor.trim().to_owned()
        };

        if editor.is_empty() {
            self.open_settings(SettingsTab::General);
            self.set_notice(
                if video {
                    "Set a video editor in Settings first"
                } else {
                    "Set an image editor in Settings first"
                },
                NOTICE_ERROR,
            );
            ctx.request_repaint();
            return;
        }

        tracing::info!(editor = %editor, path = %path.display(), "Opening in editor");

        match std::process::Command::new(&editor).arg(&path).spawn() {
            Ok(_) => self.set_notice("Opened in editor", NOTICE_SHORT),
            Err(error) => {
                tracing::error!(editor = %editor, error = %error, "Could not start the editor");
                self.set_notice("Could not start the editor", NOTICE_ERROR);
            }
        }

        ctx.request_repaint();
    }

    // ----- video --------------------------------------------------------------

    fn display_texture(&self) -> Option<(egui::TextureId, Vec2)> {
        if self.video_active {
            if let Some(found) = self.video.as_ref().and_then(|video| video.texture()) {
                return Some(found);
            }
        }

        self.texture
            .as_ref()
            .map(|texture| (texture.id(), texture.size_vec2()))
    }

    fn has_media(&self) -> bool {
        self.display_texture().is_some()
    }

    fn ensure_video(&mut self, ctx: &egui::Context) -> bool {
        if self.video.is_some() {
            return true;
        }

        if self.video_init_failed {
            return false;
        }

        let (Some(gl), Some(proc_address)) = (self.gl.clone(), self.gl_proc.clone()) else {
            self.video_init_failed = true;
            tracing::error!("Video needs the OpenGL renderer");
            return false;
        };

        match VideoPlayer::new(gl, proc_address, ctx.clone()) {
            Ok(player) => {
                self.video = Some(player);
                true
            }
            Err(error) => {
                tracing::error!(error = %error, "Video playback is unavailable");
                self.video_init_failed = true;
                false
            }
        }
    }

    fn stop_video(&mut self) {
        if self.video_active {
            if let Some(video) = &mut self.video {
                video.stop();
            }

            self.video_active = false;
            self.video_scrubbing = false;
        }
    }

    fn start_video_wanted(&mut self, ctx: &egui::Context, path: &Path) {
        if !self.ensure_video(ctx) {
            self.wanted = None;
            self.load_error = Some("Video playback is unavailable".to_owned());
            self.set_notice("Video playback is unavailable", NOTICE_ERROR);
            ctx.request_repaint();
            return;
        }

        self.video_loaded_at = None;

        let volume = self.settings.video_volume;
        let muted = self.settings.video_muted;
        let looping = self.settings.video_loop;

        let hwdec = self.settings.video_hwdec;
        let extra = self.settings.video_extra_options.clone();

        let result = match self.video.as_mut() {
            Some(video) => {
                video.set_hardware_decoding(hwdec);
                video.apply_options(&extra);
                video.load(path, None, false, volume, muted, looping)
            }
            None => return,
        };

        if let Err(error) = result {
            tracing::error!(path = %path.display(), error = %error, "Could not load video");
            self.wanted_failed(ctx);
        }

        ctx.request_repaint();
    }

    /// mpv reported the file as open: do the same bookkeeping as for a picture.
    fn commit_video_wanted(&mut self, ctx: &egui::Context) {
        let Some(wanted) = self.wanted.take() else {
            return;
        };

        match wanted.index {
            Some(index) => self.current_file = index,
            None => {
                let mut files = self.take_open_scan(&wanted.path);

                if !files.contains(&wanted.path) {
                    files.push(wanted.path.clone());
                    sort_files(&mut files);
                }

                self.current_file = files
                    .iter()
                    .position(|file| file == &wanted.path)
                    .unwrap_or(0);
                self.files = files;
            }
        }

        self.title_path = Some(wanted.path.clone());

        self.video_active = true;
        self.current = None;
        self.current_frame = 0;
        self.zoom_scale = None;
        self.fill = false;
        self.pan_offset = Vec2::ZERO;
        self.load_error = None;
        self.notice = wanted
            .notice
            .map(|text| (text.to_owned(), Instant::now() + NOTICE_SHORT));

        tracing::info!(
            path = %wanted.path.display(),
            index = self.current_file + 1,
            total = self.files.len(),
            "Showing video"
        );

        self.prefetch_neighbours(wanted.direction);
        ctx.request_repaint();
    }

    fn update_video(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let Some(video) = self.video.as_mut() else {
            return;
        };

        let events = video.tick(frame);

        let video_wanted = self
            .wanted
            .as_ref()
            .is_some_and(|wanted| video::is_video_path(&wanted.path));

        if let Some(error) = events.failed {
            tracing::error!(error = %error, "Video failed");

            if video_wanted {
                self.wanted_failed(ctx);
            } else {
                self.set_notice("Could not play video", NOTICE_ERROR);
                ctx.request_repaint();
            }
        } else if video_wanted {
            // Keep showing what was on screen until the new video's first
            // picture is ready, so nothing from the previous video flashes by.
            if events.loaded {
                self.video_loaded_at.get_or_insert_with(Instant::now);
            }

            let overdue = self
                .video_loaded_at
                .is_some_and(|since| since.elapsed() > Duration::from_millis(1500));

            if events.first_frame || overdue {
                self.video_loaded_at = None;
                self.commit_video_wanted(ctx);
            } else if self.video_loaded_at.is_some() {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
    }

    /// Let go of the current video's file, remembering where it was.
    fn release_video(&mut self) -> Option<VideoResume> {
        if !self.video_active {
            return None;
        }

        let path = self.files.get(self.current_file)?.clone();
        let video = self.video.as_mut()?;

        let resume = VideoResume {
            path,
            position: video.position(),
            paused: video.paused(),
        };

        video.stop();
        Some(resume)
    }

    fn resume_video(&mut self, ctx: &egui::Context, resume: VideoResume) {
        if !resume.path.exists() {
            return;
        }

        let volume = self.settings.video_volume;
        let muted = self.settings.video_muted;
        let looping = self.settings.video_loop;

        let hwdec = self.settings.video_hwdec;
        let extra = self.settings.video_extra_options.clone();

        if let Some(video) = self.video.as_mut() {
            video.set_hardware_decoding(hwdec);
            video.apply_options(&extra);

            if let Err(error) = video.load(
                &resume.path,
                resume.position,
                resume.paused,
                volume,
                muted,
                looping,
            ) {
                tracing::error!(error = %error, "Could not resume video");
            }
        }

        ctx.request_repaint();
    }

    fn apply_video_settings(&self) {
        if !self.video_active {
            return;
        }

        if let Some(video) = &self.video {
            video.set_volume(self.settings.video_volume);
            video.set_muted(self.settings.video_muted);
            video.set_looping(self.settings.video_loop);
            video.set_hardware_decoding(self.settings.video_hwdec);
        }
    }

    /// Play / pause, seek bar, time and volume, shown while hovering the
    /// bottom of the window.
    fn show_video_controls(&mut self, ui: &egui::Ui, rect: Rect, pointer: Option<Pos2>) {
        if !self.video_active {
            return;
        }

        let Some(video) = self.video.as_ref() else {
            return;
        };

        let position = video.position().unwrap_or(0.0);
        let duration = video.duration().unwrap_or(0.0);
        let paused = video.paused();
        let muted = video.muted();
        let volume = video.volume();

        let zone = Rect::from_min_max(
            Pos2::new(rect.left(), rect.bottom() - 120.0),
            rect.right_bottom(),
        );

        if !self.video_scrubbing && !pointer.is_some_and(|p| zone.contains(p)) {
            return;
        }

        let painter = ui.painter();
        let white = egui::Color32::WHITE;
        let faint = egui::Color32::from_white_alpha(60);
        let highlight = egui::Color32::from_white_alpha(30);
        let id = ui.id().with("video-controls");

        let bar = Rect::from_min_size(
            Pos2::new(rect.left() + 16.0, rect.bottom() - 56.0),
            Vec2::new((rect.width() - 32.0).max(0.0), 40.0),
        );
        painter.rect_filled(bar, 8.0, egui::Color32::from_black_alpha(170));

        let mut actions: Vec<VideoAction> = Vec::new();
        let mut scrubbing = false;

        // Play / pause.
        let play = Rect::from_min_size(bar.min + Vec2::new(4.0, 4.0), Vec2::splat(32.0));
        let play_response = ui.interact(play, id.with("play"), egui::Sense::click());

        if play_response.hovered() {
            painter.rect_filled(play, 6.0, highlight);
        }

        let center = play.center();

        if paused {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(center.x - 5.0, center.y - 8.0),
                    Pos2::new(center.x - 5.0, center.y + 8.0),
                    Pos2::new(center.x + 9.0, center.y),
                ],
                white,
                egui::Stroke::NONE,
            ));
        } else {
            for offset in [-4.5_f32, 4.5] {
                painter.rect_filled(
                    Rect::from_center_size(
                        Pos2::new(center.x + offset, center.y),
                        Vec2::new(4.0, 16.0),
                    ),
                    1.0,
                    white,
                );
            }
        }

        if play_response.clicked() {
            actions.push(VideoAction::TogglePause);
        }

        // Time.
        let time_text = format!("{} / {}", format_clock(position), format_clock(duration));
        let time_rect = painter.text(
            Pos2::new(play.right() + 10.0, bar.center().y),
            Align2::LEFT_CENTER,
            time_text,
            FontId::proportional(14.0),
            white,
        );

        // Volume slider and mute button on the right.
        let volume_rect = Rect::from_min_size(
            Pos2::new(bar.right() - 100.0, bar.center().y - 8.0),
            Vec2::new(88.0, 16.0),
        );
        let mute_rect = Rect::from_min_size(
            Pos2::new(volume_rect.left() - 60.0, bar.min.y + 4.0),
            Vec2::new(52.0, 32.0),
        );

        let mute_response = ui.interact(mute_rect, id.with("mute"), egui::Sense::click());

        if mute_response.hovered() {
            painter.rect_filled(mute_rect, 6.0, highlight);
        }

        painter.text(
            mute_rect.center(),
            Align2::CENTER_CENTER,
            if muted { "Muted" } else { "Mute" },
            FontId::proportional(14.0),
            if muted { egui::Color32::LIGHT_RED } else { white },
        );

        if mute_response.clicked() {
            actions.push(VideoAction::ToggleMute);
        }

        let volume_response =
            ui.interact(volume_rect, id.with("volume"), egui::Sense::click_and_drag());
        let volume_track =
            Rect::from_center_size(volume_rect.center(), Vec2::new(volume_rect.width(), 4.0));
        let volume_fraction = (volume / 100.0).clamp(0.0, 1.0) as f32;

        painter.rect_filled(volume_track, 2.0, faint);
        painter.rect_filled(
            Rect::from_min_max(
                volume_track.min,
                Pos2::new(
                    volume_track.min.x + volume_track.width() * volume_fraction,
                    volume_track.max.y,
                ),
            ),
            2.0,
            white,
        );
        painter.circle_filled(
            Pos2::new(
                volume_track.min.x + volume_track.width() * volume_fraction,
                volume_track.center().y,
            ),
            5.0,
            white,
        );

        if volume_response.dragged() || volume_response.clicked() {
            if let Some(point) = volume_response.interact_pointer_pos() {
                let fraction = ((point.x - volume_track.left()) / volume_track.width())
                    .clamp(0.0, 1.0);
                actions.push(VideoAction::SetVolume(fraction as f64 * 100.0));
            }
        }

        // Seek bar between the time and the volume controls.
        let seek_rect = Rect::from_min_max(
            Pos2::new(time_rect.right() + 14.0, bar.center().y - 10.0),
            Pos2::new(mute_rect.left() - 14.0, bar.center().y + 10.0),
        );

        if seek_rect.width() > 24.0 && duration > 0.0 {
            let seek_response =
                ui.interact(seek_rect, id.with("seek"), egui::Sense::click_and_drag());
            let track = Rect::from_center_size(seek_rect.center(), Vec2::new(seek_rect.width(), 6.0));
            let fraction = (position / duration).clamp(0.0, 1.0) as f32;
            let knob_x = track.min.x + track.width() * fraction;

            painter.rect_filled(track, 3.0, faint);
            painter.rect_filled(
                Rect::from_min_max(track.min, Pos2::new(knob_x, track.max.y)),
                3.0,
                white,
            );
            painter.circle_filled(
                Pos2::new(knob_x, track.center().y),
                if seek_response.hovered() || seek_response.dragged() {
                    7.0
                } else {
                    5.0
                },
                white,
            );

            if seek_response.dragged() || seek_response.clicked() {
                scrubbing = seek_response.dragged();

                if let Some(point) = seek_response.interact_pointer_pos() {
                    let fraction =
                        ((point.x - track.left()) / track.width()).clamp(0.0, 1.0) as f64;
                    actions.push(VideoAction::SeekTo(fraction * duration));
                }
            }
        }

        self.video_scrubbing = scrubbing;

        for action in actions {
            let Some(video) = self.video.as_ref() else {
                break;
            };

            match action {
                VideoAction::TogglePause => video.toggle_pause(),
                VideoAction::SeekTo(seconds) => video.seek_to(seconds),
                VideoAction::SetVolume(level) => {
                    video.set_volume(level);
                    self.settings.video_volume = level;

                    if muted && level > 0.0 {
                        video.set_muted(false);
                        self.settings.video_muted = false;
                    }
                }
                VideoAction::ToggleMute => {
                    video.toggle_mute();
                    self.settings.video_muted = video.muted();
                }
            }
        }
    }

    // ----- rotating ---------------------------------------------------------

    /// Rotate the current image by 90 degrees and save it to the file.
    fn request_rotate(&mut self, ctx: &egui::Context, clockwise: bool) {
        if self.rotation.is_some() {
            return;
        }

        let Some(path) = self.files.get(self.current_file).cloned() else {
            return;
        };

        let supported = matches!(
            sniff_format(&path),
            Ok(image::ImageFormat::Jpeg | image::ImageFormat::Png)
        );

        if !supported {
            self.set_notice("Rotation is only saved for JPEG and PNG", NOTICE_ERROR);
            ctx.request_repaint();
            return;
        }

        tracing::info!(path = %path.display(), clockwise, "Rotating image");

        let (tx, rx) = mpsc::channel();
        let thread_path = path.clone();
        let thread_ctx = ctx.clone();

        std::thread::spawn(move || {
            let result =
                rotate_file_on_disk(&thread_path, clockwise).map_err(|error| error.to_string());
            let _ = tx.send(result);
            thread_ctx.request_repaint();
        });

        self.rotation = Some(RotationJob {
            path,
            rx,
            started: Instant::now(),
        });
        ctx.request_repaint();
    }

    fn poll_rotation(&mut self, ctx: &egui::Context) {
        let Some(attempt) = self.rotation.as_ref().map(|job| job.rx.try_recv()) else {
            return;
        };

        let outcome = match attempt {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Rotation thread stopped".to_owned()),
        };

        let Some(job) = self.rotation.take() else {
            return;
        };

        match outcome {
            Ok(()) => {
                tracing::info!(path = %job.path.display(), "Rotation saved");
                self.loader.forget(&job.path);

                // Reload from disk if it is still the image on screen.
                let index = self.files.iter().position(|file| file == &job.path);

                if let Some(index) = index {
                    if index == self.current_file && self.wanted.is_none() {
                        self.go_to(ctx, index, 1, Some("Rotated"));
                    }
                }
            }
            Err(error) => {
                tracing::error!(
                    path = %job.path.display(),
                    error = %error,
                    "Could not rotate image"
                );
                self.set_notice("Could not rotate image", NOTICE_ERROR);
            }
        }

        ctx.request_repaint();
    }

    // ----- removing files ---------------------------------------------------

    /// Drop a file from the list after it was deleted or moved away, and show
    /// whatever should come next.
    fn remove_from_list(&mut self, ctx: &egui::Context, path: &Path) {
        self.loader.forget(path);

        let Some(index) = self.files.iter().position(|file| file == path) else {
            return;
        };

        self.files.remove(index);

        if self.files.is_empty() {
            self.clear_viewer();
            self.title_path = None;
            ctx.request_repaint();
            return;
        }

        let was_current = index == self.current_file;

        if index < self.current_file {
            self.current_file -= 1;
        }

        // Indices of an in-flight navigation may have shifted; restart it.
        if was_current || self.wanted.is_some() {
            let target = if was_current {
                index.min(self.files.len() - 1)
            } else {
                self.current_file
            };

            self.wanted = None;
            self.go_to(ctx, target, 1, None);
        }

        ctx.request_repaint();
    }

    fn process_pending_move(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.pending_moved_file.take() else {
            return;
        };

        // A click or key press means you are back: never leave a video frozen.
        let interacted = ctx.input(|i| {
            i.pointer.any_pressed()
                || i.events
                    .iter()
                    .any(|event| matches!(event, egui::Event::Key { pressed: true, .. }))
        });

        if interacted && self.video_resume.is_some() {
            if let Some(resume) = self.video_resume.take() {
                self.resume_video(ctx, resume);
            }

            return;
        }

        if pending.path.exists() {
            if pending.started_at.elapsed() < pending.timeout {
                self.pending_moved_file = Some(pending);
                ctx.request_repaint_after(MOVE_CHECK_INTERVAL);
            } else {
                tracing::debug!(
                    path = %pending.path.display(),
                    "Source still exists after move check; leaving image list unchanged"
                );

                // It was copied, not moved: carry on playing it.
                if let Some(resume) = self.video_resume.take() {
                    self.resume_video(ctx, resume);
                }
            }

            return;
        }

        tracing::info!(
            path = %pending.path.display(),
            "Source file no longer exists after move"
        );

        self.video_resume = None;

        self.remove_from_list(ctx, &pending.path);
    }

    /// Permanent deletes ask for confirmation first; trash is recoverable.
    fn request_delete(&mut self, ctx: &egui::Context, permanent: bool) {
        tracing::debug!(permanent, "Delete requested");

        let Some(path) = self.files.get(self.current_file).cloned() else {
            return;
        };

        if permanent {
            self.confirm_delete = Some(path);
            ctx.request_repaint();
        } else {
            self.delete_file(ctx, path, false);
        }
    }

    fn delete_file(&mut self, ctx: &egui::Context, path: PathBuf, permanent: bool) {
        // Windows won't delete a file that is still open for playback.
        let video_resume = self.release_video();

        // After playback, the file can take a moment to be released.
        let attempts = if video_resume.is_some() { 15 } else { 1 };
        let mut result: Result<(), String> = Ok(());

        for attempt in 0..attempts {
            result = if permanent {
                fs::remove_file(&path).map_err(|error| error.to_string())
            } else {
                trash::delete(&path).map_err(|error| error.to_string())
            };

            if result.is_ok() {
                break;
            }

            if attempt + 1 < attempts {
                std::thread::sleep(Duration::from_millis(100));
            }
        }

        if let Err(error) = result {
            tracing::error!(
                path = %path.display(),
                permanent,
                error = %error,
                "Could not delete image"
            );
            self.set_notice("Could not delete image", NOTICE_ERROR);

            if let Some(resume) = video_resume {
                self.resume_video(ctx, resume);
            }

            ctx.request_repaint();
            return;
        }

        tracing::info!(path = %path.display(), permanent, "Image deleted");

        self.remove_from_list(ctx, &path);
    }

    fn open_in_new_instance(&self) {
        let Some(path) = self.files.get(self.current_file) else {
            return;
        };

        match std::env::current_exe() {
            Ok(exe) => {
                tracing::info!(path = %path.display(), "Starting another Yuva instance");

                if let Err(error) = std::process::Command::new(exe).arg(path).spawn() {
                    tracing::error!(
                        path = %path.display(),
                        error = %error,
                        "Could not start new instance"
                    );
                }
            }
            Err(error) => {
                tracing::error!(error = %error, "Could not locate executable");
            }
        }
    }

    // ----- input ------------------------------------------------------------

    fn handle_input(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};

        // Typing in a text field must not trigger shortcuts.
        if ctx.egui_wants_keyboard_input() {
            return;
        }

        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            tracing::debug!("Closing via Escape");
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        if ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Middle)) {
            tracing::debug!("Closing via middle-click");
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        let dropped_file = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .find(|path| !path.as_os_str().is_empty())
        });

        if let Some(path) = dropped_file {
            if supported_image(&path) {
                tracing::info!(path = %path.display(), "Image dropped onto window");
                self.open_path(ctx, &path);
            } else {
                tracing::debug!(
                    path = %path.display(),
                    "Ignored dropped file with unsupported extension"
                );
            }
        }

        // consume_key so no widget can swallow arrows for focus navigation.
        if self.video_active {
            // Shift+arrows are consumed before the plain arrows below.
            let (seek_back, seek_forward, space, mute) = ctx.input_mut(|i| {
                (
                    i.consume_key(Modifiers::SHIFT, Key::ArrowLeft),
                    i.consume_key(Modifiers::SHIFT, Key::ArrowRight),
                    i.consume_key(Modifiers::NONE, Key::Space),
                    i.consume_key(Modifiers::NONE, Key::M),
                )
            });

            if let Some(video) = &self.video {
                if seek_back {
                    video.seek_by(-5.0);
                }
                if seek_forward {
                    video.seek_by(5.0);
                }
                if space {
                    video.toggle_pause();
                }
                if mute {
                    video.toggle_mute();
                    self.settings.video_muted = video.muted();
                }
            }
        }

        // Shift+R is checked before plain R: egui matches shortcuts logically.
        let (rotate_left, rotate_right, left, right, up, down, home, end, shift_delete) =
            ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::SHIFT, Key::R),
                i.consume_key(Modifiers::NONE, Key::R),
                i.consume_key(Modifiers::NONE, Key::ArrowLeft),
                i.consume_key(Modifiers::NONE, Key::ArrowRight),
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::Home),
                i.consume_key(Modifiers::NONE, Key::End),
                i.consume_key(Modifiers::SHIFT, Key::Delete),
            )
        });

        let (alt_enter, insert, settings_key, controls_key, fit_key, rename_key, refresh_key) =
            ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::ALT, Key::Enter),
                i.consume_key(Modifiers::NONE, Key::Insert),
                i.consume_key(Modifiers::NONE, Key::S),
                i.consume_key(Modifiers::NONE, Key::F1),
                i.consume_key(Modifiers::NONE, Key::F),
                i.consume_key(Modifiers::NONE, Key::F2),
                i.consume_key(Modifiers::NONE, Key::F5),
            )
        });

        if alt_enter {
            self.open_properties();
        }
        if insert {
            self.request_favorite(ctx);
        }
        if settings_key {
            self.open_settings(SettingsTab::General);
        }
        if controls_key {
            self.open_settings(SettingsTab::Controls);
        }
        if rename_key {
            self.open_rename();
        }
        if refresh_key {
            self.refresh_files(ctx, true);
        }
        if fit_key && self.has_media() {
            self.fill_requested = true;
        }
        if rotate_left {
            self.request_rotate(ctx, false);
        }
        if rotate_right {
            self.request_rotate(ctx, true);
        }
        if left {
            self.navigate(ctx, -1);
        }
        if right {
            self.navigate(ctx, 1);
        }
        if up || home {
            self.jump_to_edge(ctx, false);
        }
        if down || end {
            self.jump_to_edge(ctx, true);
        }
        // On Windows, egui-winit turns Shift+Delete into a Cut event and never
        // reports the key itself, so listen for that too (but not for Ctrl+X).
        let (plain_delete, cut_delete) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::Delete),
                i.modifiers.shift
                    && !i.modifiers.command
                    && i.events.iter().any(|event| matches!(event, egui::Event::Cut)),
            )
        });

        if shift_delete || cut_delete {
            self.request_delete(ctx, true);
        } else if plain_delete {
            self.request_delete(ctx, false);
        }
    }

    /// While a video plays, the window is normally redrawn only when mpv has a
    /// new picture, so dragging the window around moved it at the video's frame
    /// rate (30 fps clip = 30 updates a second). When the window position
    /// changes, keep redrawing every frame for a moment instead; the video
    /// texture is simply drawn again, which is cheap.
    fn keep_redrawing_while_window_moves(&mut self, ctx: &egui::Context) {
        let position = ctx.input(|i| i.viewport().outer_rect.map(|rect| rect.min));
        let now = Instant::now();

        if position.is_some() && position != self.last_window_pos {
            // The very first reading is not a move.
            if self.last_window_pos.is_some() {
                if self.window_moving_until.is_none_or(|until| now >= until) {
                    tracing::debug!("Window is moving: redrawing every frame");
                }

                self.window_moving_until = Some(now + Duration::from_millis(250));
            }

            self.last_window_pos = position;
        }

        let Some(until) = self.window_moving_until else {
            return;
        };

        // Count how often the window is really drawn while it is being moved.
        if self.move_started.is_none() {
            self.move_started = Some(now);
            self.move_frames = 0;
            self.move_longest_gap = Duration::ZERO;
            self.move_last_frame = None;
        }

        self.move_frames += 1;

        if let Some(last) = self.move_last_frame {
            self.move_longest_gap = self.move_longest_gap.max(now - last);
        }

        self.move_last_frame = Some(now);

        if now >= until {
            if let Some(started) = self.move_started.take() {
                let seconds = (now - started).as_secs_f64().max(0.001);

                tracing::debug!(
                    frames = self.move_frames,
                    seconds = format!("{seconds:.2}"),
                    average_fps = format!("{:.1}", self.move_frames as f64 / seconds),
                    longest_gap_ms = self.move_longest_gap.as_millis() as u64,
                    playing = self.video_active
                        && self.video.as_ref().is_some_and(|video| !video.paused()),
                    hwdec = self.settings.video_hwdec,
                    "Window drag finished"
                );
            }

            self.window_moving_until = None;
            return;
        }

        let playing = self.video_active && self.video.as_ref().is_some_and(|video| !video.paused());

        if playing {
            ctx.request_repaint();
        }
    }

    fn advance_animation(&mut self, ctx: &egui::Context) {
        let Some(current) = self.current.as_ref().map(Arc::clone) else {
            return;
        };

        let frames = &current.frames;
        if frames.len() < 2 {
            return;
        }

        self.current_frame = self.current_frame.min(frames.len() - 1);

        let mut changed = false;

        while self.last_frame.elapsed() >= frames[self.current_frame].delay {
            self.last_frame += frames[self.current_frame].delay;
            self.current_frame = (self.current_frame + 1) % frames.len();
            changed = true;
        }

        if changed {
            if let Some(texture) = &mut self.texture {
                texture.set(
                    Arc::clone(&frames[self.current_frame].image),
                    texture_options(self.settings.smooth_downscaling),
                );
            }
        }

        let remaining = frames[self.current_frame]
            .delay
            .saturating_sub(self.last_frame.elapsed());

        ctx.request_repaint_after(remaining);
    }

    fn start_native_drag(
        &mut self,
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
        mode: drag::DragMode,
        inside_pos: Pos2,
    ) {
        let Some(path) = self.files.get(self.current_file).cloned() else {
            return;
        };

        tracing::debug!(
            path = %path.display(),
            mode = ?mode,
            "Starting native file drag"
        );

        let window_focused = ctx.input(|i| i.focused);
        let drag_began = Instant::now();

        let drop_result = Arc::new(Mutex::new(None));
        let callback_result = Arc::clone(&drop_result);

        // A playing video keeps its file open, which would stop Explorer from
        // moving it. Let go of it for the duration of the drag.
        let video_resume = self.release_video();

        // On Windows this blocks until the drop finishes or is cancelled.
        let result = drag::start_drag(
            frame,
            drag::DragItem::Files(vec![path.clone()]),
            drag::Image::Raw(TRANSPARENT_DRAG_PREVIEW.to_vec()),
            move |result, _cursor_position| {
                if let Ok(mut stored) = callback_result.lock() {
                    *stored = Some(result);
                }
            },
            drag::Options {
                mode,
                ..Default::default()
            },
        );

        tracing::debug!(
            window_focused,
            drag_duration_ms = drag_began.elapsed().as_millis() as u64,
            ok = result.is_ok(),
            "Native drag loop returned"
        );

        // The native drag loop ate the button release; tell egui about it.
        release_stuck_left_button(frame, inside_pos, ctx.pixels_per_point());
        self.ignore_stale_primary = true;

        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();

        match result {
            Ok(()) => {
                let dropped = drop_result
                    .lock()
                    .map(|result| matches!(*result, Some(drag::DragResult::Dropped)))
                    .unwrap_or(false);

                tracing::debug!(
                    path = %path.display(),
                    dropped,
                    "Native drag operation returned"
                );

                // 1 = copy, 2 = move. A copy leaves the file alone, so there is
                // nothing to wait for. Anything else: watch for the file to go.
                let effect = drag::last_drop_effect();

                tracing::debug!(effect, "Drop effect chosen by the target");

                if dropped && effect != 1 {
                    // Only a drop that really says "move" gets a long wait (a big
                    // move to another drive can take a while, and we must not
                    // reopen the file while Explorer is still working on it).
                    // Targets such as Discord report something else and just read
                    // the file, so the video must not stay frozen for long.
                    let timeout = if video_resume.is_some() && effect == 2 {
                        Duration::from_secs(30)
                    } else {
                        MOVE_CHECK_TIMEOUT
                    };

                    self.pending_moved_file = Some(PendingMove {
                        path,
                        started_at: Instant::now(),
                        timeout,
                    });

                    ctx.request_repaint_after(MOVE_CHECK_INTERVAL);
                }
            }
            Err(error) => {
                let text = path.to_string_lossy();

                tracing::error!(
                    path = %path.display(),
                    path_chars = text.chars().count(),
                    verbatim_prefix = text.starts_with(r"\\?\"),
                    error = %error,
                    "Could not start file drag"
                );

                if text.chars().count() >= 260 {
                    self.set_notice(
                        "Can't drag: the path is too long for Windows. Shorten the name",
                        NOTICE_ERROR,
                    );
                } else {
                    self.set_notice("Could not start drag", NOTICE_ERROR);
                }
            }
        }

        if let Some(resume) = video_resume {
            if self.pending_moved_file.is_some() {
                // Dropped somewhere: wait to see whether the file was moved away.
                self.video_resume = Some(resume);
            } else {
                self.resume_video(ctx, resume);
            }
        }
    }

    // ----- drawing ----------------------------------------------------------

    fn show_empty_state(&self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let rect = ui.max_rect();
        let painter = ui.painter();

        painter.rect_filled(rect, 0.0, egui::Color32::from_gray(24));

        let hovering_file = ctx.input(|i| !i.raw.hovered_files.is_empty());

        let subtitle = if self.wanted.is_some() {
            "Loading...".to_owned()
        } else if let Some(error) = &self.load_error {
            error.clone()
        } else if hovering_file {
            "Drop image to open".to_owned()
        } else {
            "Drag an image to this window".to_owned()
        };

        painter.text(
            Pos2::new(rect.center().x, rect.center().y - 32.0),
            Align2::CENTER_CENTER,
            format!("Yuva - {VERSION}"),
            FontId::proportional(30.0),
            egui::Color32::WHITE,
        );

        painter.text(
            Pos2::new(rect.center().x, rect.center().y + 20.0),
            Align2::CENTER_CENTER,
            subtitle,
            FontId::proportional(18.0),
            egui::Color32::from_gray(190),
        );

        // No repaint request here: egui repaints on input events by itself,
        // so an idle empty window no longer burns a CPU core.
    }

    fn show_viewer(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // A dialog or the settings window is open: pause image interaction.
        let modal = self.confirm_delete.is_some()
            || self.settings_open
            || self.properties.is_some()
            || self.rename.is_some();
        let rect = ui.max_rect();

        let Some((texture_id, image_size)) = self.display_texture() else {
            return;
        };

        let fit_scale =
            (rect.width() / image_size.x).min(rect.height() / image_size.y);

        if !fit_scale.is_finite() || fit_scale <= 0.0 {
            // Minimised or zero-sized window.
            ui.painter().rect_filled(rect, 0.0, egui::Color32::BLACK);
            return;
        }

        // Real button events mean egui's pointer state is trustworthy again.
        if self.ignore_stale_primary
            && ctx.input(|i| {
                i.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::PointerButton {
                            button: egui::PointerButton::Primary,
                            ..
                        }
                    )
                })
            })
        {
            self.ignore_stale_primary = false;
        }

        let cover_scale = (rect.width() / image_size.x).max(rect.height() / image_size.y);

        // Fit button / F: toggle between normal and filling the whole window.
        if std::mem::take(&mut self.fill_requested) {
            self.fill = !self.fill;
            self.zoom_scale = None;
            self.pan_offset = Vec2::ZERO;
        }

        let current_scale = if self.fill {
            cover_scale
        } else {
            self.zoom_scale.unwrap_or(fit_scale).max(fit_scale)
        };
        let fully_zoomed_out = current_scale <= fit_scale * FIT_TOLERANCE;

        let sense = if modal {
            egui::Sense::hover()
        } else {
            egui::Sense::click_and_drag()
        };

        let response = ui.interact(rect, ui.id().with("image-area"), sense);

        if response.drag_started_by(egui::PointerButton::Primary) {
            tracing::debug!(
                window_focused = ctx.input(|i| i.focused),
                fully_zoomed_out,
                ignore_stale_primary = self.ignore_stale_primary,
                modal,
                "Primary drag started on image"
            );
        }

        // Click a video to play / pause it.
        if !modal
            && self.video_active
            && self.settings.video_click_to_pause
            && response.clicked_by(egui::PointerButton::Primary)
        {
            if let Some(video) = &self.video {
                video.toggle_pause();
            }
        }

        let media_kind = self.media_kind();
        let source_extension = self
            .files
            .get(self.current_file)
            .and_then(|path| path.extension())
            .map(|extension| normalise_extension(&extension.to_string_lossy()))
            .unwrap_or_default();

        // Context menu.
        let mut action: Option<MenuAction> = None;

        if !modal {
            response.context_menu(|ui| {
                if ui.button("Rotate right (R)").clicked() {
                    action = Some(MenuAction::RotateRight);
                    ui.close();
                }

                if ui.button("Rotate left (Shift+R)").clicked() {
                    action = Some(MenuAction::RotateLeft);
                    ui.close();
                }

                ui.separator();

                if ui.button("Copy to favorites (Insert)").clicked() {
                    action = Some(MenuAction::Favorite);
                    ui.close();
                }

                if ui.button("Rename (F2)").clicked() {
                    action = Some(MenuAction::Rename);
                    ui.close();
                }

                // Videos open in the video editor; images (animated ones too)
                // in the image editor.
                if ui.button("Open in editor").clicked() {
                    action = Some(if media_kind == MediaKind::Video {
                        MenuAction::EditVideo
                    } else {
                        MenuAction::EditImage
                    });
                    ui.close();
                }

                ui.menu_button("File operation", |ui| {
                    ui.menu_button("Convert to", |ui| {
                        for &(extension, label) in convert_targets(media_kind) {
                            if extension == source_extension {
                                continue;
                            }

                            if ui.button(label).clicked() {
                                action = Some(MenuAction::Convert(extension));
                                ui.close();
                            }
                        }
                    });

                    ui.separator();

                    if ui.button("Delete").clicked() {
                        action = Some(MenuAction::Delete);
                        ui.close();
                    }

                    if ui.button("Move to Trash").clicked() {
                        action = Some(MenuAction::Trash);
                        ui.close();
                    }
                });

                ui.separator();

                if ui.button("Properties (Alt+Enter)").clicked() {
                    action = Some(MenuAction::Properties);
                    ui.close();
                }

                if ui.button("Settings (S)").clicked() {
                    action = Some(MenuAction::Settings);
                    ui.close();
                }

                if ui.button("Open in new instance").clicked() {
                    action = Some(MenuAction::NewInstance);
                    ui.close();
                }
            });
        }

        match action {
            Some(MenuAction::Convert(extension)) => self.request_convert(&ctx, extension),
            Some(MenuAction::Rename) => self.open_rename(),
            Some(MenuAction::EditImage) => self.open_in_editor(&ctx, false),
            Some(MenuAction::EditVideo) => self.open_in_editor(&ctx, true),
            Some(MenuAction::Properties) => self.open_properties(),
            Some(MenuAction::Favorite) => self.request_favorite(&ctx),
            Some(MenuAction::Settings) => self.open_settings(SettingsTab::General),
            Some(MenuAction::RotateRight) => self.request_rotate(&ctx, true),
            Some(MenuAction::RotateLeft) => self.request_rotate(&ctx, false),
            Some(MenuAction::Delete) => self.request_delete(&ctx, true),
            Some(MenuAction::Trash) => self.request_delete(&ctx, false),
            Some(MenuAction::NewInstance) => self.open_in_new_instance(),
            None => {}
        }

        // Drag out to Explorer: hold Ctrl when the drag starts to copy.
        if !modal
            && fully_zoomed_out
            && !self.ignore_stale_primary
            && response.drag_started_by(egui::PointerButton::Primary)
        {
            let mode = if ctx.input(|i| i.modifiers.ctrl) {
                drag::DragMode::Copy
            } else {
                drag::DragMode::Move
            };

            self.start_native_drag(&ctx, frame, mode, rect.center());
        }

        // The last image may just have been deleted.
        if !self.has_media() {
            ctx.request_repaint();
            return;
        }

        let (scroll_delta, pointer) =
            ctx.input(|i| (i.smooth_scroll_delta.y, i.pointer.hover_pos()));

        // Pan with the left button while zoomed in.
        if !modal
            && !fully_zoomed_out
            && !self.ignore_stale_primary
            && response.dragged_by(egui::PointerButton::Primary)
        {
            self.pan_offset += response.drag_delta();
        }

        // Zoom around the cursor.
        if !modal && scroll_delta != 0.0 {
            if let Some(pointer) = pointer.filter(|p| rect.contains(*p)) {
                let old_size = image_size * current_scale;
                let old_min = rect.center() - old_size / 2.0 + self.pan_offset;

                let image_point = (pointer - old_min) / current_scale;
                let zoom_factor = 1.1_f32.powf(scroll_delta / 100.0);

                let new_scale =
                    (current_scale * zoom_factor).clamp(fit_scale, fit_scale * MAX_ZOOM);

                let new_size = image_size * new_scale;
                let new_min = pointer - image_point * new_scale;

                self.pan_offset = new_min - (rect.center() - new_size / 2.0);
                self.zoom_scale = Some(new_scale);
                self.fill = false;

                tracing::debug!(zoom = new_scale / fit_scale, "Image zoom changed");
            }
        }

        let scale = if self.fill {
            cover_scale
        } else {
            self.zoom_scale.unwrap_or(fit_scale).max(fit_scale)
        };
        let display_size = image_size * scale;

        let max_pan_x = ((display_size.x - rect.width()) / 2.0).max(0.0);
        let max_pan_y = ((display_size.y - rect.height()) / 2.0).max(0.0);

        self.pan_offset.x = self.pan_offset.x.clamp(-max_pan_x, max_pan_x);
        self.pan_offset.y = self.pan_offset.y.clamp(-max_pan_y, max_pan_y);

        let image_rect =
            Rect::from_center_size(rect.center() + self.pan_offset, display_size);

        let painter = ui.painter();

        paint_background(painter, rect, &self.settings);

        painter.image(
            texture_id,
            image_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            egui::Color32::WHITE,
        );

        let pointer = ctx.input(|i| i.pointer.hover_pos());

        // Top-left status pill: notice > rotating > converting > loading.
        if let Some(expires_at) = self.notice.as_ref().map(|(_, at)| *at) {
            let now = Instant::now();

            if now >= expires_at {
                self.notice = None;
            } else {
                ctx.request_repaint_after(expires_at - now);
            }
        }

        let loading_visible = match &self.wanted {
            Some(wanted) => {
                let elapsed = wanted.started.elapsed();

                if elapsed < LOADING_INDICATOR_DELAY {
                    ctx.request_repaint_after(LOADING_INDICATOR_DELAY - elapsed);
                    false
                } else {
                    true
                }
            }
            None => false,
        };

        let rotating_visible = match &self.rotation {
            Some(job) => {
                let elapsed = job.started.elapsed();

                if elapsed < LOADING_INDICATOR_DELAY {
                    ctx.request_repaint_after(LOADING_INDICATOR_DELAY - elapsed);
                    false
                } else {
                    true
                }
            }
            None => false,
        };

        self.show_video_controls(ui, rect, pointer);

        // Top-left corner: status pill plus the Fit, Refresh and previous /
        // next buttons, shown while hovering it. Everything you need for
        // browsing sits in one spot, so the mouse never has to cross the window.
        let label = if let Some((text, _)) = &self.notice {
            Some(text.clone())
        } else if rotating_visible {
            Some("Rotating...".to_owned())
        } else if let Some(task) = &self.convert_task {
            Some(task.label.clone())
        } else if loading_visible {
            Some("Loading...".to_owned())
        } else {
            None
        };

        // The button row never moves. Status messages ("Loading...", "First
        // image", ...) appear underneath it, so a message popping up can't shift
        // the buttons while you are clicking through a folder.
        let next_x = rect.min.x + 12.0;
        let row_height = measure_pill(painter, Pos2::ZERO, "Fit").height();
        let mut below_y = rect.min.y + 12.0 + row_height + 8.0;

        if let Some(text) = label {
            let pill = paint_pill(
                painter,
                Pos2::new(next_x, below_y),
                &text,
                egui::Color32::from_gray(64),
            );
            below_y = pill.bottom() + 8.0;
        }

        let zone = Rect::from_min_size(rect.min, Vec2::new(300.0, 56.0));
        let zone_hovered = !modal && pointer.is_some_and(|p| zone.contains(p));

        // Progress panel for long conversions, under the status message.
        if let Some(task) = &self.convert_task {
            if let Some(progress) = &task.progress {
                let value = progress.load(Ordering::Relaxed);
                let known = value != PROGRESS_UNKNOWN;

                ctx.request_repaint_after(Duration::from_millis(if known { 150 } else { 33 }));

                let panel = Rect::from_min_size(
                    Pos2::new(next_x, below_y),
                    Vec2::new(230.0, 26.0),
                );
                painter.rect_filled(panel, 5.0, egui::Color32::from_gray(64));

                let track = Rect::from_min_max(
                    Pos2::new(panel.left() + 10.0, panel.center().y - 3.0),
                    Pos2::new(panel.right() - 56.0, panel.center().y + 3.0),
                );
                painter.rect_filled(track, 3.0, egui::Color32::from_gray(30));

                let accent = egui::Color32::from_rgb(110, 160, 230);

                if known {
                    let fraction = value.min(1000) as f32 / 1000.0;
                    let filled = Rect::from_min_size(
                        track.min,
                        Vec2::new(track.width() * fraction, track.height()),
                    );
                    painter.rect_filled(filled, 3.0, accent);
                } else {
                    // No percentage known: a block sliding back and forth.
                    let phase = (task.started.elapsed().as_secs_f32() * 0.8) % 2.0;
                    let phase = if phase > 1.0 { 2.0 - phase } else { phase };
                    let segment = track.width() * 0.3;
                    let x = track.left() + (track.width() - segment) * phase;
                    let block = Rect::from_min_size(
                        Pos2::new(x, track.top()),
                        Vec2::new(segment, track.height()),
                    );
                    painter.rect_filled(block, 3.0, accent);
                }

                let text = if known {
                    format!("{}%", value.min(1000) / 10)
                } else {
                    format!("{}s", task.started.elapsed().as_secs())
                };

                painter.text(
                    Pos2::new(panel.right() - 10.0, panel.center().y),
                    Align2::RIGHT_CENTER,
                    text,
                    FontId::proportional(14.0),
                    egui::Color32::WHITE,
                );
            }
        }

        if zone_hovered {
            let fit_rect = measure_pill(painter, Pos2::new(next_x, rect.min.y + 12.0), "Fit");
            let fit_response =
                ui.interact(fit_rect, ui.id().with("fit-button"), egui::Sense::click());

            let fill = if fit_response.hovered() {
                egui::Color32::from_gray(100)
            } else {
                egui::Color32::from_gray(64)
            };

            paint_pill(painter, fit_rect.min, "Fit", fill);

            if fit_response.clicked() {
                self.fill_requested = true;
                ctx.request_repaint();
            }

            let refresh_rect = measure_pill(
                painter,
                Pos2::new(fit_rect.right() + 8.0, rect.min.y + 12.0),
                "Refresh",
            );
            let refresh_response =
                ui.interact(refresh_rect, ui.id().with("refresh-button"), egui::Sense::click());

            let refresh_fill = if refresh_response.hovered() {
                egui::Color32::from_gray(100)
            } else {
                egui::Color32::from_gray(64)
            };

            paint_pill(painter, refresh_rect.min, "Refresh", refresh_fill);

            if refresh_response.clicked() {
                self.refresh_requested = true;
                ctx.request_repaint();
            }

            // Previous / next, right beside Fit and Refresh (only with several
            // images). The arrow keys keep working as before.
            if self.files.len() > 1 {
                let side = fit_rect.height();
                let top = rect.min.y + 12.0;

                let previous_rect = Rect::from_min_size(
                    Pos2::new(refresh_rect.right() + 8.0, top),
                    Vec2::splat(side),
                );
                let next_rect = Rect::from_min_size(
                    Pos2::new(previous_rect.right() + 4.0, top),
                    Vec2::splat(side),
                );

                let previous_response = ui.interact(
                    previous_rect,
                    ui.id().with("previous-image"),
                    egui::Sense::click(),
                );
                let next_response = ui.interact(
                    next_rect,
                    ui.id().with("next-image"),
                    egui::Sense::click(),
                );

                let button_fill = |hovered: bool| if hovered { 100 } else { 64 };

                paint_arrow(
                    painter,
                    previous_rect,
                    self.arrow_left.as_ref().map(|texture| texture.id()),
                    -1.0,
                    button_fill(previous_response.hovered()),
                );
                paint_arrow(
                    painter,
                    next_rect,
                    self.arrow_right.as_ref().map(|texture| texture.id()),
                    1.0,
                    button_fill(next_response.hovered()),
                );

                if previous_response.clicked() {
                    self.navigate(&ctx, -1);
                } else if next_response.clicked() {
                    self.navigate(&ctx, 1);
                }
            }
        }

        if self.confirm_delete.is_some() {
            painter.rect_filled(rect, 0.0, egui::Color32::from_black_alpha(150));
        }
    }

    fn show_delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(path) = self.confirm_delete.clone() else {
            return;
        };

        let mut decision: Option<bool> = None;

        egui::Window::new("Are you sure?")
            .collapsible(false)
            .resizable(false)
            .default_width(320.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(format!("Permanently delete \"{}\"?", file_name(&path)));
                ui.label("This cannot be undone.");
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    if ui.button("Delete").clicked() {
                        decision = Some(true);
                    }

                    if ui.button("Cancel").clicked() {
                        decision = Some(false);
                    }
                });
            });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            decision = Some(false);
        }

        match decision {
            Some(true) => {
                self.confirm_delete = None;
                self.delete_file(ctx, path, true);
            }
            Some(false) => {
                self.confirm_delete = None;
                ctx.request_repaint();
            }
            None => {}
        }
    }
}

impl eframe::App for Yuva {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // A bug in one frame must not take the whole viewer down: log it
        // (with the exact source location) and carry on.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.ui_inner(ui, frame);
        }));

        if outcome.is_err() {
            tracing::error!("A panic was caught while drawing a frame; carrying on");
            ctx.request_repaint_after(Duration::from_millis(500));
        }

        // Anything that changed the shown image or the file list this frame.
        self.sync_title(&ctx);
    }

    /// Don't reload old window/area state from disk; a bad saved state could
    /// otherwise survive restarts. Our own settings are saved separately.
    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_KEY, &self.settings);
    }
}

impl Yuva {
    fn ui_inner(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        self.poll_loader(&ctx);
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
        self.poll_convert(&ctx);
        self.poll_scan(&ctx);
        self.sync_title(&ctx);

        if std::mem::take(&mut self.refresh_requested) {
            self.refresh_files(&ctx, true);
        }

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
            self.refresh_files(&ctx, false);
        }
        self.poll_folder_pick();
        self.process_pending_move(&ctx);
        self.update_video(&ctx, frame);
        self.keep_redrawing_while_window_moves(&ctx);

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

        if !self.has_media() {
            self.show_empty_state(ui, &ctx);
        } else {
            self.show_viewer(ui, frame);
        }

        if self.confirm_delete.is_some() {
            self.show_delete_dialog(&ctx);
        }

        if self.rename.is_some() {
            self.show_rename_dialog(&ctx);
        }

        if self.settings_open {
            self.show_settings(&ctx);
            self.apply_video_settings();
        }

        if self.properties.is_some() {
            self.show_properties(&ctx);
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

        // Save settings the moment they change (once the mouse button is up),
        // instead of only at exit.
        if self.settings != self.saved_settings && !ctx.input(|i| i.pointer.any_down()) {
            if let Some(storage) = frame.storage_mut() {
                eframe::set_value(storage, SETTINGS_KEY, &self.settings);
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
}

fn main() -> eframe::Result {
    let mut debug = false;
    let mut no_vsync = false;
    let mut path = None;

    for arg in std::env::args_os().skip(1) {
        if arg == "--debug" {
            debug = true;
        } else if arg == "--no-vsync" {
            no_vsync = true;
        } else if path.is_none() {
            path = Some(PathBuf::from(arg));
        } else {
            tracing::warn!(
                argument = ?arg,
                "Ignoring additional command-line argument"
            );
        }
    }

    // Keep the guard alive for the entire application lifetime.
    let _log_guard = init_logging(debug);

    if debug {
        spawn_window_watcher();
    }

    // Record any panic, with its exact location, in the log file.
    std::panic::set_hook(Box::new(|info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!(panic = %info, backtrace = %backtrace, "Yuva panicked");
    }));

    tracing::info!("Initializing application");

    let options = eframe::NativeOptions {
        viewport: {
            let mut viewport = egui::ViewportBuilder::default()
                .with_title("Yuva")
                .with_decorations(true)
                .with_inner_size([1000.0, 700.0])
                .with_min_inner_size([200.0, 200.0]);

            if let Some(icon) = window_icon() {
                viewport = viewport.with_icon(icon);
            }

            viewport
        },
        persist_window: true,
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

    let result = eframe::run_native(
        "Yuva",
        options,
        Box::new(move |cc| {
            tracing::debug!("Creating Yuva application");

            let app = Yuva::new(cc, path.as_deref());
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

//! Pictures for the folder view: file-type icons (the same drawings as Yile's), Yile's custom folder icons and its
//! "has loose files" marker, and thumbnails for the Icons view.
//!
//! Folder icons are only read here; Yile sets them. Where they live (same rules as Yile, so both show the same):
//! - the folder's own `.ycore\folder-icon.png` / `folder-icon-loose.png` (these win when present);
//! - otherwise the icon index: `<drive>\.ycore\icons\index.json` on non-system drives, or Yile's data folder
//!   (`%LOCALAPPDATA%\Yama\Yile\data\icons`) for the system drive;
//! - otherwise Yile's default icons (Settings > Default folder icons in Yile).
//!
//! Network folders get neither custom icons nor the loose check, like in Yile. Everything that touches the disk
//! happens on worker threads; the UI only asks "is it ready yet?".

#[allow(unused_imports)]
use super::*;

use eframe::egui::{Color32, CornerRadius, Painter, Shape, Stroke, TextureFilter, TextureOptions};
use std::collections::{HashMap, HashSet};
use std::path::Component;
use std::sync::{Condvar, mpsc::Receiver};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) const THUMB_PX: u32 = 256;
/// The arrow on the ".." folder (lives in the project folder next to the navigation arrows).
const UP_ARROW_PNG: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/up-arrow-white-192.png"));
const MAX_THUMBS: usize = 600;
/// At most this many thumbnails are made at once from one spinning disk (same as Yile).
const HDD_AT_ONCE: usize = 2;
/// A thumbnail that couldn't be made is tried again after this long (a freshly cut clip may still be being
/// written, or Yile may have made one since).
const THUMB_RETRY: Duration = Duration::from_secs(8);

/// Thumbnail threads: one per core (at least 3, at most 8; same as Yile).
fn thumb_workers() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(3, 8)
}

// ---- drawing ------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum IconKind {
    Folder,
    Image,
    Video,
    Audio,
}

fn kind_color(kind: IconKind) -> Color32 {
    match kind {
        IconKind::Folder => Color32::from_rgb(240, 184, 64),
        IconKind::Image => Color32::from_rgb(70, 168, 120),
        IconKind::Video => Color32::from_rgb(156, 90, 210),
        IconKind::Audio => Color32::from_rgb(224, 96, 140),
    }
}

/// The built-in icon: a folder (with a sheet of paper sticking out when `loose`), or a page with a coloured band
/// and the extension.
pub(crate) fn paint_icon(p: &Painter, rect: Rect, kind: IconKind, ext: &str, dim: bool, loose: bool) {
    let a = if dim { 0.45 } else { 1.0 };
    let m = |c: Color32| c.gamma_multiply(a);
    let w = rect.width();
    let h = rect.height();

    if kind == IconKind::Folder {
        let base = kind_color(kind);
        let r = rect.shrink2(Vec2::new(w * 0.04, h * 0.1));
        let round = CornerRadius::same((w * 0.09).round().clamp(0.0, 255.0) as u8);
        // The tab ends exactly where the back starts (they don't overlap), and the back's top-left corner is square,
        // so the left edge is one straight line and a dimmed (see-through) folder shows no lighter band.
        let back_top = r.top() + r.height() * 0.14;
        let tab = Rect::from_min_max(r.min, Pos2::new(r.left() + r.width() * 0.42, back_top));
        // The darker back, fully opaque: tab and back overlap, and a see-through shade showed a lighter band there.
        let back_color = Color32::from_rgb((base.r() as f32 * 0.72) as u8, (base.g() as f32 * 0.72) as u8, (base.b() as f32 * 0.72) as u8);
        let tab_round = CornerRadius { nw: round.nw, ne: round.ne, sw: 0, se: 0 };
        p.rect_filled(tab, tab_round, m(back_color));
        let back = Rect::from_min_max(Pos2::new(r.left(), back_top), r.max);
        p.rect_filled(back, CornerRadius { nw: 0, ..round }, m(back_color));

        if loose {
            let (l, rr) = (r.left() + r.width() * 0.2, r.right() - r.width() * 0.16);
            let top = r.top() + r.height() * 0.02;
            let bottom = r.top() + r.height() * 0.55;
            let tilt = r.width() * 0.035;
            p.add(Shape::convex_polygon(
                vec![Pos2::new(l, top + tilt), Pos2::new(rr, top - tilt), Pos2::new(rr, bottom), Pos2::new(l, bottom)],
                m(Color32::from_gray(245)),
                Stroke::new((w * 0.025).clamp(0.6, 1.5), m(Color32::from_gray(140))),
            ));

            if w >= 30.0 {
                for i in 0..3 {
                    let y = top + r.height() * (0.1 + 0.08 * i as f32);
                    let x2 = if i == 2 { l + (rr - l) * 0.55 } else { rr - (rr - l) * 0.15 };
                    p.line_segment(
                        [Pos2::new(l + (rr - l) * 0.15, y), Pos2::new(x2, y - tilt * 0.4)],
                        Stroke::new((w * 0.02).clamp(0.6, 1.4), m(Color32::from_gray(170))),
                    );
                }
            }
        }

        let front = Rect::from_min_max(Pos2::new(r.left(), r.top() + r.height() * 0.3), r.max);
        p.rect_filled(front, round, m(base));
        return;
    }

    let page = Rect::from_center_size(rect.center(), Vec2::new(w * 0.72, h * 0.92));
    let fold = page.width() * 0.3;
    p.add(Shape::convex_polygon(
        vec![
            page.left_top(),
            Pos2::new(page.right() - fold, page.top()),
            Pos2::new(page.right(), page.top() + fold),
            page.right_bottom(),
            page.left_bottom(),
        ],
        m(Color32::from_gray(238)),
        Stroke::new(1.0, m(Color32::from_gray(150))),
    ));
    p.add(Shape::convex_polygon(
        vec![
            Pos2::new(page.right() - fold, page.top()),
            Pos2::new(page.right() - fold, page.top() + fold),
            Pos2::new(page.right(), page.top() + fold),
        ],
        m(Color32::from_gray(200)),
        Stroke::NONE,
    ));
    let band = Rect::from_min_max(Pos2::new(page.left(), page.bottom() - page.height() * 0.34), page.right_bottom());
    p.rect_filled(band, CornerRadius { sw: 2, se: 2, nw: 0, ne: 0 }, m(kind_color(kind)));

    if w >= 36.0 && !ext.is_empty() {
        let label: String = ext.chars().take(4).collect::<String>().to_uppercase();
        p.text(
            band.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional((w * 0.17).clamp(8.0, 15.0)),
            m(Color32::WHITE),
        );
    }
}

/// The small sheet of paper in the lower right corner: "has loose files" on a custom icon with only Normal set.
fn paint_badge(p: &Painter, rect: Rect, dim: bool) {
    let a = if dim { 0.45 } else { 1.0 };
    let m = |c: Color32| c.gamma_multiply(a);
    let w = (rect.width() * 0.4).max(7.0);
    let h = w * 1.25;
    let page = Rect::from_min_size(Pos2::new(rect.right() - w, rect.bottom() - h), Vec2::new(w, h));
    let fold = w * 0.32;
    p.add(Shape::convex_polygon(
        vec![
            page.left_top(),
            Pos2::new(page.right() - fold, page.top()),
            Pos2::new(page.right(), page.top() + fold),
            page.right_bottom(),
            page.left_bottom(),
        ],
        m(Color32::from_gray(245)),
        Stroke::new((w * 0.06).clamp(0.7, 1.5), m(Color32::from_gray(110))),
    ));
    p.add(Shape::convex_polygon(
        vec![
            Pos2::new(page.right() - fold, page.top()),
            Pos2::new(page.right() - fold, page.top() + fold),
            Pos2::new(page.right(), page.top() + fold),
        ],
        m(Color32::from_gray(195)),
        Stroke::NONE,
    ));
    if w >= 12.0 {
        for i in 0..3 {
            let y = page.top() + h * (0.42 + 0.16 * i as f32);
            let x2 = if i == 2 { page.left() + w * 0.55 } else { page.right() - w * 0.2 };
            p.line_segment(
                [Pos2::new(page.left() + w * 0.2, y), Pos2::new(x2, y)],
                Stroke::new((w * 0.05).clamp(0.6, 1.3), m(Color32::from_gray(160))),
            );
        }
    }
}

/// A picture fitted into `rect` (aspect kept). Returns where it went.
pub(crate) fn paint_fitted(p: &Painter, rect: Rect, tex: &TextureHandle, dim: bool) -> Rect {
    let size = tex.size_vec2();
    let scale = (rect.width() / size.x).min(rect.height() / size.y);
    let img = Rect::from_center_size(rect.center(), size * scale);
    let tint = if dim { Color32::from_white_alpha(120) } else { Color32::WHITE };
    p.image(tex.id(), img, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), tint);
    img
}

// ---- where Yile keeps folder icons ----------------------------------------------------------------------------

const OWN_NORMAL: &str = "folder-icon.png";
const OWN_LOOSE: &str = "folder-icon-loose.png";

/// Yile's data folder for icons (Yile uses `directories`: %LOCALAPPDATA%\Yama\Yile\data, ~/.local/share/yile).
fn local_store() -> PathBuf {
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        base.join("Yama").join("Yile").join("data").join("icons")
    }
    #[cfg(not(windows))]
    {
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share")))
            .unwrap_or_else(std::env::temp_dir);
        base.join("yile").join("icons")
    }
}

fn key_part(s: &str) -> String {
    if cfg!(windows) { s.to_lowercase() } else { s.to_owned() }
}

/// Network folders: UNC paths and mapped network drives (same test as Yile).
pub(crate) fn is_network_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if s.starts_with(r"\\?\UNC\") {
            return true;
        }
        if s.starts_with(r"\\?\") || s.starts_with(r"\\.\") {
            return false;
        }
        if s.starts_with(r"\\") {
            return true;
        }
        let b = s.as_bytes();
        if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn GetDriveTypeW(root: *const u16) -> u32;
            }
            let root: Vec<u16> = format!("{}:\\", b[0] as char).encode_utf16().chain(Some(0)).collect();
            // SAFETY: `root` is a NUL-terminated wide string that outlives the call.
            return unsafe { GetDriveTypeW(root.as_ptr()) } == 4; // DRIVE_REMOTE
        }
        false
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// The icon index that would hold `dir`, and its key there (identical to Yile's `store_for`).
fn store_for(dir: &Path) -> (PathBuf, String) {
    if let Some(root) = crate::ycore::drive_root(dir) {
        let below = dir.strip_prefix(&root).unwrap_or(dir);
        let rel: Vec<String> = below
            .components()
            .filter_map(|c| if let Component::Normal(n) = c { Some(n.to_string_lossy().into_owned()) } else { None })
            .collect();
        return (root.join(crate::ycore::NAME).join("icons"), key_part(&rel.join("/")));
    }
    let parts: Vec<String> = dir
        .components()
        .filter_map(|c| match c {
            Component::Prefix(p) => Some(p.as_os_str().to_string_lossy().into_owned()),
            Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    (local_store(), key_part(&parts.join("/")))
}

#[derive(Deserialize, Default)]
struct IndexEntry {
    #[serde(default)]
    normal: Option<String>,
    #[serde(default)]
    loose: Option<String>,
}

#[derive(Deserialize, Default)]
struct Index {
    #[serde(default)]
    folders: HashMap<String, IndexEntry>,
}

/// A picture file and its (mtime, size), so a replaced picture is loaded again.
type IconRef = (PathBuf, (u64, u64));

fn stamp_of(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    let secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some((secs, meta.len()))
}

fn refs(files: [Option<PathBuf>; 2]) -> [Option<IconRef>; 2] {
    files.map(|f| f.and_then(|p| stamp_of(&p).map(|s| (p, s))))
}

/// The folder's own pictures if it has any, else its icon-index entry.
fn folder_files(dir: &Path, indexes: &mut HashMap<PathBuf, (Option<SystemTime>, Index)>) -> [Option<PathBuf>; 2] {
    let own = dir.join(crate::ycore::NAME);
    let (n, l) = (own.join(OWN_NORMAL), own.join(OWN_LOOSE));
    let (hn, hl) = (n.is_file(), l.is_file());
    if hn || hl {
        return [hn.then_some(n), hl.then_some(l)];
    }

    let (store, key) = store_for(dir);
    let index_file = store.join("index.json");
    let Some(time) = fs::metadata(&index_file).and_then(|m| m.modified()).ok() else {
        return [None, None];
    };
    let fresh = indexes.get(&store).is_some_and(|(t, _)| *t == Some(time));
    if !fresh {
        let index = fs::read_to_string(&index_file)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        indexes.insert(store.clone(), (Some(time), index));
    }
    match indexes[&store].1.folders.get(&key) {
        Some(e) => {
            let file = |name: &Option<String>| name.as_ref().map(|n| store.join(n)).filter(|p| p.is_file());
            [file(&e.normal), file(&e.loose)]
        }
        None => [None, None],
    }
}

fn default_files() -> [Option<PathBuf>; 2] {
    let dir = local_store().join("defaults");
    [OWN_NORMAL, OWN_LOOSE].map(|name| Some(dir.join(name)).filter(|p| p.is_file()))
}

/// Files that don't make a folder "loose": hidden ones, `.ycore`, desktop.ini, Thumbs.db (same as Yile).
pub(crate) fn has_loose_files(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else { return false };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if crate::ycore::is_store_name(std::ffi::OsStr::new(&name)) || name.eq_ignore_ascii_case("desktop.ini") || name.eq_ignore_ascii_case("thumbs.db") {
            continue;
        }
        let is_file = match entry.file_type() {
            Ok(t) if t.is_file() => true,
            Ok(t) if t.is_symlink() => fs::metadata(entry.path()).map(|m| m.is_file()).unwrap_or(false),
            _ => false,
        };
        if is_file && !hidden(&entry, &name) {
            return true;
        }
    }
    false
}

#[cfg(windows)]
fn hidden(entry: &fs::DirEntry, _name: &str) -> bool {
    use std::os::windows::fs::MetadataExt;
    entry.metadata().map(|m| m.file_attributes() & (0x2 | 0x4) != 0).unwrap_or(false)
}

#[cfg(not(windows))]
fn hidden(_entry: &fs::DirEntry, name: &str) -> bool {
    name.starts_with('.')
}

/// What decides a folder's look: its own pictures win; with only a "loose" picture of its own, the default Normal
/// fills in; with none of its own, the defaults are used.
fn resolve(own: &[Option<IconRef>; 2], defaults: &[Option<IconRef>; 2]) -> [Option<IconRef>; 2] {
    match own {
        [None, None] => defaults.clone(),
        [n, l] => [n.clone().or(defaults[0].clone()), l.clone()],
    }
}

// ---- the service ----------------------------------------------------------------------------------------------

struct FolderInfo {
    icons: [Option<IconRef>; 2],
    loose: bool,
    mtime: Option<SystemTime>,
}

enum FolderJob {
    Look(PathBuf),
    Defaults,
}

enum Reply {
    Folder(PathBuf, FolderInfo),
    Defaults([Option<IconRef>; 2]),
    Picture(IconRef, Option<ColorImage>),
    Thumb(PathBuf, (u64, u64), Option<ColorImage>),
}

#[derive(Default)]
struct ThumbQueue {
    /// Path -> (frame last asked for, stamp, is video).
    pending: HashMap<PathBuf, (u64, (u64, u64), bool)>,
    running: HashSet<PathBuf>,
    /// Folder -> the spinning disk it is on (None: an SSD, or the system won't say).
    disks: HashMap<PathBuf, Option<u64>>,
    /// Settings > ffmpeg (empty: next to yuva.exe or on PATH), for video thumbnails.
    ffmpeg_setting: String,
}

enum NextThumb {
    Make(PathBuf, (u64, u64), bool),
    /// First find out what kind of drive this folder is on.
    AskDisk(PathBuf),
    Wait,
}

impl ThumbQueue {
    /// Most recently asked first (what is on screen now), leaving out files on a spinning disk that is busy enough:
    /// more at once only makes its head jump between files.
    fn next(&self) -> NextThumb {
        let disk = |path: &Path| path.parent().and_then(|dir| self.disks.get(dir)).copied().flatten();
        let mut busy: HashMap<u64, usize> = HashMap::new();
        for d in self.running.iter().filter_map(|p| disk(p)) {
            *busy.entry(d).or_default() += 1;
        }
        let next = self
            .pending
            .iter()
            .filter(|(p, _)| disk(p).is_none_or(|d| busy.get(&d).copied().unwrap_or(0) < HDD_AT_ONCE))
            .max_by_key(|(_, (frame, _, _))| *frame);
        match next {
            Some((path, (_, stamp, video))) => match path.parent() {
                Some(dir) if !self.disks.contains_key(dir) => NextThumb::AskDisk(dir.to_path_buf()),
                _ => NextThumb::Make(path.clone(), *stamp, *video),
            },
            None => NextThumb::Wait,
        }
    }
}

/// What a folder row should show.
pub(crate) enum FolderLook<'a> {
    /// A custom picture, maybe with the paper badge.
    Picture(&'a TextureHandle, bool),
    /// The built-in folder (with paper when loose).
    BuiltIn(bool),
}

pub(crate) struct GalleryIcons {
    folder_tx: mpsc::Sender<FolderJob>,
    rx: Receiver<Reply>,
    asked: HashSet<PathBuf>,
    folders: HashMap<PathBuf, FolderInfo>,
    defaults: [Option<IconRef>; 2],
    pictures: HashMap<IconRef, Option<TextureHandle>>,
    thumbs: HashMap<PathBuf, ((u64, u64), Option<TextureHandle>, u64)>,
    /// Thumbnails that couldn't be made: (stamp, when), tried again after `THUMB_RETRY`.
    failed: HashMap<PathBuf, ((u64, u64), Instant)>,
    thumb_queue: Arc<(Mutex<ThumbQueue>, Condvar)>,
    frame: u64,
    up_arrow: Option<TextureHandle>,
}

fn wake(ctx: &egui::Context) -> impl Fn() + Send + Clone + 'static {
    let ctx = ctx.clone();
    move || ctx.request_repaint()
}

fn decode_icon(path: &Path) -> Option<ColorImage> {
    let img = image::load_from_memory(&fs::read(path).ok()?).ok()?.to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()))
}

/// A frame of a video, made with ffmpeg: one second in (past black intros), or the first frame of shorter clips.
fn video_thumb(ffmpeg: &str, path: &Path) -> Option<ColorImage> {
    for seek in ["1", "0"] {
        let mut command = std::process::Command::new(ffmpeg);
        command
            .args(["-v", "error", "-ss", seek, "-i"])
            .arg(path)
            .args(["-frames:v", "1", "-vf"])
            .arg(format!("scale={THUMB_PX}:{THUMB_PX}:force_original_aspect_ratio=decrease"))
            .args(["-f", "image2pipe", "-c:v", "png", "-"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW: no console window flashing up.
            command.creation_flags(0x0800_0000);
        }
        let output = command.output().ok()?;
        if output.status.success() && !output.stdout.is_empty() {
            let img = image::load_from_memory(&output.stdout).ok()?.to_rgba8();
            return Some(ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()));
        }
    }
    None
}

fn make_thumb(path: &Path, video: bool, ffmpeg_setting: &str) -> Option<ColorImage> {
    // Yile may have made one already (it also does videos).
    if let Some(cached) = crate::yile_link::cached_thumbnail(path) {
        return Some(cached);
    }
    // Sound files: the embedded cover, if there is one.
    if crate::video::is_audio_path(path) {
        return crate::music::read_cover(path, THUMB_PX);
    }
    if video {
        return video_thumb(&crate::convert::find_ffmpeg(ffmpeg_setting), path);
    }
    let picture = decode::load_oriented(path).ok()?;
    let small = picture.thumbnail(THUMB_PX, THUMB_PX).to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied([small.width() as usize, small.height() as usize], small.as_raw()))
}

impl GalleryIcons {
    pub(crate) fn new(ctx: &egui::Context) -> Self {
        let (tx, rx) = mpsc::channel::<Reply>();
        let (folder_tx, folder_rx) = mpsc::channel::<FolderJob>();

        {
            let tx = tx.clone();
            let wake = wake(ctx);
            let _ = std::thread::Builder::new().name("yuva-folder-icons".into()).spawn(move || {
                let mut indexes: HashMap<PathBuf, (Option<SystemTime>, Index)> = HashMap::new();
                let mut decoded: HashSet<IconRef> = HashSet::new();
                let send_pictures = |r: &[Option<IconRef>; 2], decoded: &mut HashSet<IconRef>| {
                    for icon in r.iter().flatten() {
                        if decoded.insert(icon.clone()) {
                            let _ = tx.send(Reply::Picture(icon.clone(), decode_icon(&icon.0)));
                        }
                    }
                };
                while let Ok(job) = folder_rx.recv() {
                    match job {
                        FolderJob::Defaults => {
                            let r = refs(default_files());
                            send_pictures(&r, &mut decoded);
                            let _ = tx.send(Reply::Defaults(r));
                        }
                        FolderJob::Look(dir) => {
                            let mtime = fs::metadata(&dir).and_then(|m| m.modified()).ok();
                            let icons = refs(folder_files(&dir, &mut indexes));
                            send_pictures(&icons, &mut decoded);
                            let loose = has_loose_files(&dir);
                            let _ = tx.send(Reply::Folder(dir, FolderInfo { icons, loose, mtime }));
                        }
                    }
                    wake();
                }
            });
        }

        let thumb_queue: Arc<(Mutex<ThumbQueue>, Condvar)> = Arc::default();
        for i in 0..thumb_workers() {
            let (queue, tx, wake) = (thumb_queue.clone(), tx.clone(), wake(ctx));
            let _ = std::thread::Builder::new().name(format!("yuva-thumb-{i}")).spawn(move || loop {
                let job = {
                    let (lock, cv) = &*queue;
                    let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        match q.next() {
                            NextThumb::Make(path, stamp, video) => {
                                q.pending.remove(&path);
                                q.running.insert(path.clone());
                                break (path, stamp, video, q.ffmpeg_setting.clone());
                            }
                            NextThumb::AskDisk(dir) => {
                                // Not while holding the queue: the window needs it every frame.
                                drop(q);
                                let disk = platform::spinning_disk(&dir);
                                q = lock.lock().unwrap_or_else(|e| e.into_inner());
                                if q.disks.len() > 4096 {
                                    q.disks.clear();
                                }
                                q.disks.insert(dir, disk);
                            }
                            NextThumb::Wait => q = cv.wait(q).unwrap_or_else(|e| e.into_inner()),
                        }
                    }
                };
                let (path, stamp, video, ffmpeg_setting) = job;
                // A decoder that trips over a damaged file must not take the worker with it (a few of those, and the
                // folder view had no thumbnails any more).
                let image = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| make_thumb(&path, video, &ffmpeg_setting)))
                    .unwrap_or(None);
                queue.0.lock().unwrap_or_else(|e| e.into_inner()).running.remove(&path);
                // A worker held back by the spinning-disk limit may go now.
                queue.1.notify_all();
                let _ = tx.send(Reply::Thumb(path, stamp, image));
                wake();
            });
        }

        let _ = folder_tx.send(FolderJob::Defaults);
        let up_arrow = image::load_from_memory(UP_ARROW_PNG).ok().map(|img| {
            let img = img.to_rgba8();
            let image = ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
            let opts = TextureOptions { mipmap_mode: Some(TextureFilter::Linear), ..TextureOptions::LINEAR };
            ctx.load_texture("gallery-up-arrow", image, opts)
        });

        GalleryIcons {
            folder_tx,
            rx,
            asked: HashSet::new(),
            folders: HashMap::new(),
            defaults: [None, None],
            pictures: HashMap::new(),
            thumbs: HashMap::new(),
            failed: HashMap::new(),
            thumb_queue,
            frame: 0,
            up_arrow,
        }
    }

    /// Takes in finished work (call once per frame, before drawing).
    pub(crate) fn poll(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        let frame = self.frame;
        {
            // Thumbnails nobody asked for in the last frames are no longer on screen.
            let mut q = self.thumb_queue.0.lock().unwrap_or_else(|e| e.into_inner());
            q.pending.retain(|_, (f, _, _)| *f + 2 >= frame);
        }
        let mut uploads = 0;
        while uploads < 12 {
            let Ok(reply) = self.rx.try_recv() else { break };
            match reply {
                Reply::Folder(dir, info) => {
                    self.asked.remove(&dir);
                    self.folders.insert(dir, info);
                }
                Reply::Defaults(r) => self.defaults = r,
                Reply::Picture(r, image) => {
                    uploads += 1;
                    let opts = TextureOptions { mipmap_mode: Some(TextureFilter::Linear), ..TextureOptions::LINEAR };
                    let tex = image.map(|img| ctx.load_texture(format!("folder-icon:{}", r.0.display()), img, opts));
                    self.pictures.insert(r, tex);
                }
                Reply::Thumb(path, stamp, image) => {
                    uploads += 1;
                    match image {
                        Some(img) => {
                            let opts = TextureOptions { mipmap_mode: Some(TextureFilter::Linear), ..TextureOptions::LINEAR };
                            let tex = ctx.load_texture(format!("thumb:{}", path.display()), img, opts);
                            self.failed.remove(&path);
                            self.thumbs.insert(path, (stamp, Some(tex), frame));
                        }
                        None => {
                            // Not for good: asked again after a while.
                            self.failed.insert(path, (stamp, Instant::now()));
                            ctx.request_repaint_after(THUMB_RETRY);
                        }
                    }
                }
            }
        }
        if uploads == 12 {
            ctx.request_repaint();
        }
        if self.thumbs.len() > MAX_THUMBS {
            // Never the ones on screen: with more than that many showing, they would be made over and over.
            let mut order: Vec<(u64, PathBuf)> =
                self.thumbs.iter().filter(|(_, (_, _, used))| *used + 2 < frame).map(|(p, (_, _, used))| (*used, p.clone())).collect();
            order.sort();
            for (_, p) in order.into_iter().take(self.thumbs.len() - MAX_THUMBS * 4 / 5) {
                self.thumbs.remove(&p);
            }
        }
    }

    /// Settings > ffmpeg, for video thumbnails.
    pub(crate) fn set_ffmpeg(&self, setting: &str) {
        let mut q = self.thumb_queue.0.lock().unwrap_or_else(|e| e.into_inner());
        if q.ffmpeg_setting != setting {
            q.ffmpeg_setting = setting.to_owned();
        }
    }

    /// F5: look everything up again (icons may have been changed in Yile).
    pub(crate) fn refresh(&mut self) {
        self.folders.clear();
        self.asked.clear();
        self.failed.clear();
        let _ = self.folder_tx.send(FolderJob::Defaults);
    }

    /// How to draw a folder. `marker`: the loose-files marker is on (Settings).
    pub(crate) fn folder(&mut self, dir: &Path, modified: Option<SystemTime>, marker: bool) -> FolderLook<'_> {
        if is_network_path(dir) {
            return FolderLook::BuiltIn(false);
        }
        let stale = self.folders.get(dir).is_none_or(|info| modified.is_some() && info.mtime != modified);
        if stale && self.asked.insert(dir.to_path_buf()) {
            let _ = self.folder_tx.send(FolderJob::Look(dir.to_path_buf()));
        }
        let Some(info) = self.folders.get(dir) else {
            return FolderLook::BuiltIn(false);
        };
        let loose = marker && info.loose;
        let icons = resolve(&info.icons, &self.defaults);
        let picture = |r: &Option<IconRef>| r.as_ref().and_then(|r| self.pictures.get(r)).and_then(|t| t.as_ref());
        if loose {
            if let Some(t) = picture(&icons[1]) {
                return FolderLook::Picture(t, false);
            }
            if let Some(t) = picture(&icons[0]) {
                return FolderLook::Picture(t, true);
            }
            return FolderLook::BuiltIn(true);
        }
        match picture(&icons[0]) {
            Some(t) => FolderLook::Picture(t, false),
            None => FolderLook::BuiltIn(false),
        }
    }

    /// The thumbnail of an image or video, if it is ready (asks for it otherwise).
    pub(crate) fn thumb(&mut self, path: &Path, size: Option<u64>, modified: Option<SystemTime>, video: bool) -> Option<&TextureHandle> {
        let secs = modified.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
        let stamp = (secs, size.unwrap_or(0));
        let frame = self.frame;
        let ready = self.thumbs.get(path).is_some_and(|(s, _, _)| *s == stamp);
        let resting = self.failed.get(path).is_some_and(|(s, at)| *s == stamp && at.elapsed() < THUMB_RETRY);
        if resting {
            return None;
        }
        if !ready {
            let (lock, cv) = &*self.thumb_queue;
            let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
            if !q.running.contains(path) {
                q.pending.insert(path.to_path_buf(), (frame, stamp, video));
                cv.notify_one();
            }
            return None;
        }
        let entry = self.thumbs.get_mut(path)?;
        entry.2 = frame;
        entry.1.as_ref()
    }

    /// The ".." entry: a dimmed folder with the up arrow on its front.
    pub(crate) fn paint_parent(&self, p: &Painter, rect: Rect) {
        paint_icon(p, rect, IconKind::Folder, "", true, false);
        if let Some(arrow) = &self.up_arrow {
            // Centred on the folder's front (its lower part).
            let side = rect.width().min(rect.height()) * 0.46;
            let center = Pos2::new(rect.center().x, rect.top() + rect.height() * 0.6);
            let at = Rect::from_center_size(center, Vec2::splat(side));
            p.image(arrow.id(), at, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::from_white_alpha(235));
        }
    }

    /// Paints a folder's icon into `rect`.
    pub(crate) fn paint_folder(&mut self, p: &Painter, rect: Rect, dir: &Path, modified: Option<SystemTime>, marker: bool, dim: bool) {
        match self.folder(dir, modified, marker) {
            FolderLook::Picture(t, badge) => {
                paint_fitted(p, rect, t, dim);
                if badge {
                    paint_badge(p, rect, dim);
                }
            }
            FolderLook::BuiltIn(loose) => paint_icon(p, rect, IconKind::Folder, "", dim, loose),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_own_icons_first_then_the_index() {
        let base = std::env::temp_dir().join(format!("yuva-gi-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let dir = base.join("Pics");
        fs::create_dir_all(dir.join(crate::ycore::NAME)).unwrap();
        let mut indexes = HashMap::new();
        assert_eq!(folder_files(&dir, &mut indexes), [None, None]);

        fs::write(dir.join(crate::ycore::NAME).join(OWN_LOOSE), b"x").unwrap();
        let got = folder_files(&dir, &mut indexes);
        assert!(got[0].is_none() && got[1].as_ref().is_some_and(|p| p.ends_with(OWN_LOOSE)));

        // The key matches what Yile writes for this folder.
        let (store, key) = store_for(&dir);
        assert!(key.ends_with("Pics") || key.ends_with("pics"));
        assert_eq!(store, local_store());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn loose_files_ignore_hidden_and_yuva() {
        let base = std::env::temp_dir().join(format!("yuva-loose-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join(crate::ycore::NAME)).unwrap();
        fs::create_dir_all(base.join("sub")).unwrap();
        fs::write(base.join("desktop.ini"), b"x").unwrap();
        assert!(!has_loose_files(&base));
        fs::write(base.join("a.jpg"), b"x").unwrap();
        assert!(has_loose_files(&base));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn video_thumbnail_through_ffmpeg() {
        let ffmpeg = crate::convert::find_ffmpeg("");
        let dir = std::env::temp_dir().join(format!("yuva-vthumb-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("clip-cut.mp4");
        let made = std::process::Command::new(&ffmpeg)
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=25", "-t", "0.5", "-pix_fmt", "yuv420p"])
            .arg(&clip)
            .status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("no ffmpeg here, skipping");
            return;
        }
        // Half a second long: the 1 s seek finds nothing, the first frame is used instead.
        let thumb = video_thumb(&ffmpeg, &clip).expect("a frame");
        assert_eq!(thumb.size, [256, 144]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_spinning_disk_gets_two_at_once() {
        let mut q = ThumbQueue::default();
        q.pending.insert("/hdd/c".into(), (9, (0, 0), false));
        assert!(matches!(q.next(), NextThumb::AskDisk(d) if d == Path::new("/hdd")));
        q.disks.insert("/hdd".into(), Some(1));
        q.disks.insert("/ssd".into(), None);
        q.running.insert("/hdd/a".into());
        assert!(matches!(q.next(), NextThumb::Make(p, ..) if p == Path::new("/hdd/c")));
        q.running.insert("/hdd/b".into());
        assert!(matches!(q.next(), NextThumb::Wait));
        // Held back, but not in the way of another drive.
        q.pending.insert("/ssd/x".into(), (1, (0, 0), false));
        assert!(matches!(q.next(), NextThumb::Make(p, ..) if p == Path::new("/ssd/x")));
    }

    #[test]
    fn own_pictures_win_over_defaults() {
        let d = Some((PathBuf::from("/d"), (1, 1)));
        let dl = Some((PathBuf::from("/dl"), (1, 1)));
        let own = Some((PathBuf::from("/own"), (1, 1)));
        let defaults = [d.clone(), dl.clone()];
        assert_eq!(resolve(&[None, None], &defaults), [d.clone(), dl]);
        assert_eq!(resolve(&[None, own.clone()], &defaults), [d, own.clone()]);
        assert_eq!(resolve(&[own.clone(), None], &defaults), [own, None]);
    }
}

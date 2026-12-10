//! Sharing with Yile, the file manager: Yuva can use Yile's own trash (instead of the Recycle Bin) and Yile's
//! thumbnail cache (as an instant preview while the full image decodes). Both live in `<drive>\.yuva\...` at the
//! root of the file's drive (system drive: a folder under %LOCALAPPDATA%\Yama\Yile), and the formats below match
//! Yile's exactly, so the two programs can use the same folders.

use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Serialize, Deserialize, Clone, Debug)]
struct TrashItem {
    stored: String,
    orig: String,
    deleted: u64,
    is_dir: bool,
}

static TRASH_LOCK: Mutex<()> = Mutex::new(());

fn local_app_dir(kind: &str) -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_DATA_HOME").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir);
    base.join("Yama").join("Yile").join(kind)
}

/// `C:\`-style root of a Windows path (None elsewhere).
fn drive_root(path: &Path) -> Option<PathBuf> {
    let mut it = path.components();
    match (it.next(), it.next()) {
        (Some(Component::Prefix(prefix)), Some(Component::RootDir)) => Some(PathBuf::from(format!(
            "{}\\",
            prefix.as_os_str().to_string_lossy()
        ))),
        _ => None,
    }
}

/// The `.yuva` folder on the file's own drive, unless that is the system drive.
fn drive_yuva_dir(path: &Path) -> Option<PathBuf> {
    let root = drive_root(path)?;
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    if root
        .to_string_lossy()
        .trim_end_matches('\\')
        .eq_ignore_ascii_case(system.trim_end_matches('\\'))
    {
        return None;
    }
    Some(root.join(".yuva"))
}

fn trash_dir_for(path: &Path) -> PathBuf {
    match drive_yuva_dir(path) {
        Some(yuva) => yuva.join("trash"),
        None => local_app_dir("data").join("trash"),
    }
}

fn hide(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("attrib")
            .arg("+h")
            .arg(path)
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .status();
    }
    #[cfg(not(windows))]
    let _ = path;
}

fn unique_path(dir: &Path, name: &str, is_dir: bool) -> PathBuf {
    let first = dir.join(name);
    if fs::symlink_metadata(&first).is_err() {
        return first;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && !is_dir => (name[..i].to_owned(), name[i..].to_owned()),
        _ => (name.to_owned(), String::new()),
    };
    let mut n = 2;
    loop {
        let candidate = dir.join(format!("{stem} ({n}){ext}"));
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
        n += 1;
    }
}

/// Moves one file into Yile's trash (a rename on the same drive, so it is instant) and records where it came from.
pub(crate) fn trash_file(path: &Path) -> Result<(), String> {
    let _guard = TRASH_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let trash = trash_dir_for(path);
    let fresh = !trash.exists();
    fs::create_dir_all(&trash)
        .map_err(|error| format!("Couldn't create the trash folder ({}): {error}", trash.display()))?;
    if fresh {
        if let Some(yuva) = trash
            .parent()
            .filter(|p| p.file_name().is_some_and(|n| n == ".yuva"))
        {
            hide(yuva);
        }
    }

    let index_path = trash.join(".index.json");
    let mut items: Vec<TrashItem> = fs::read_to_string(&index_path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();

    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or("This path has no file name.")?;
    let is_dir = path.is_dir();
    let target = unique_path(&trash, &name, is_dir);
    fs::rename(path, &target).map_err(|error| error.to_string())?;

    items.push(TrashItem {
        stored: target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        orig: path.to_string_lossy().into_owned(),
        deleted: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        is_dir,
    });

    let tmp = trash.join(".index.tmp");
    let json = serde_json::to_string_pretty(&items).map_err(|error| error.to_string())?;
    fs::write(&tmp, json).map_err(|error| error.to_string())?;
    fs::rename(&tmp, &index_path).map_err(|error| error.to_string())
}

/// Stable FNV-1a key from the drive-relative path, modification time and size (identical to Yile's).
fn cache_key(path: &Path, modified_secs: u64, size: u64) -> String {
    let rel: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy().to_lowercase()),
            _ => None,
        })
        .collect();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in rel
        .join("/")
        .bytes()
        .chain(modified_secs.to_le_bytes())
        .chain(size.to_le_bytes())
    {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Yile's cached thumbnail for this file, if it has one (read only: Yuva never writes the cache).
pub(crate) fn cached_thumbnail(path: &Path) -> Option<eframe::egui::ColorImage> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key = cache_key(path, modified, meta.len());

    let mut dirs = Vec::new();
    if let Some(yuva) = drive_yuva_dir(path) {
        dirs.push(yuva.join("thumbs"));
    }
    dirs.push(local_app_dir("cache").join("thumbs"));

    for dir in dirs {
        for ext in ["jpg", "png"] {
            let file = dir.join(&key[..2]).join(format!("{key}.{ext}"));
            if !file.is_file() {
                continue;
            }
            if let Ok(image) = image::open(&file) {
                let rgba = image.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                return Some(eframe::egui::ColorImage::from_rgba_unmultiplied(
                    size,
                    rgba.as_raw(),
                ));
            }
        }
    }
    None
}

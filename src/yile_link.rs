//! Sharing with Yile, the file manager: Yuva can use Yile's own trash (instead of the Recycle Bin) and Yile's
//! thumbnail cache (as an instant preview while the full image decodes). Both live in the `.ycore` folder of the
//! file's drive (see ycore.rs; otherwise in Yile's own data folders), and the formats below match Yile's exactly,
//! so the two programs can use the same folders.

use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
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

/// Yile's own folders (where the `directories` crate puts them for Yile): `kind` is "data" or "cache".
#[cfg(windows)]
fn local_app_dir(kind: &str) -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Yama").join("Yile").join(kind)
}

/// Yile's own folders on Linux: ~/.local/share/yile and ~/.cache/yile.
#[cfg(not(windows))]
fn local_app_dir(kind: &str) -> PathBuf {
    let home = || std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let base = if kind == "cache" {
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".cache"))
    } else {
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".local/share"))
    };
    base.join("yile")
}

fn trash_dir_for(path: &Path) -> PathBuf {
    match crate::ycore::dir_for(path) {
        Some(store) => store.join("trash"),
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
            .filter(|p| p.file_name().is_some_and(|n| n == crate::ycore::NAME))
        {
            hide(yuva);
        }
    }

    // Yile's windows and Yuva share this index: hold the same lock Yile does (`.index.lock`) while reading,
    // changing and writing it, so nobody's update is lost. The system lets go of it if Yuva closes or crashes.
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(trash.join(".index.lock"))
        .map_err(|error| format!("Couldn't open the trash's lock: {error}"))?;
    lock.lock()
        .map_err(|error| format!("Couldn't lock the trash: {error}"))?;

    let index_path = trash.join(".index.json");
    let mut items: Vec<TrashItem> = match fs::read_to_string(&index_path) {
        Ok(text) => match serde_json::from_str::<Vec<serde_json::Value>>(&text) {
            // Single entries Yuva doesn't understand are skipped, not fatal.
            Ok(values) => values
                .into_iter()
                .filter_map(|v| serde_json::from_value(v).ok())
                .collect(),
            // Damaged: never written over. Kept beside it (as Yile does), and a new list starts.
            Err(_) => {
                let secs = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let _ = fs::rename(&index_path, trash.join(format!(".index.damaged-{secs}.json")));
                Vec::new()
            }
        },
        Err(_) => Vec::new(),
    };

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

    // Per process, so Yuva and a Yile window never write the same temporary file.
    let tmp = trash.join(format!(".index.{}.tmp", std::process::id()));
    let json = serde_json::to_string_pretty(&items).map_err(|error| error.to_string())?;
    fs::write(&tmp, json).map_err(|error| error.to_string())?;
    fs::rename(&tmp, &index_path).map_err(|error| error.to_string())
}

/// Stable FNV-1a key from the drive-relative path, modification time and size (identical to Yile's).
fn cache_key(path: &Path, modified_secs: u64, size: u64) -> String {
    let rel = crate::ycore::key_parts(path);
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
    if let Some(store) = crate::ycore::dir_for(path) {
        dirs.push(store.join("thumbs"));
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

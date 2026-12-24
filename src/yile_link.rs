//! Sharing with Yile, the file manager: Yuva can use Yile's own trash (instead of the Recycle Bin) and Yile's
//! thumbnail cache (as an instant preview while the full image decodes). Both live in the `.ycore` folder of the
//! file's drive (see ycore.rs; otherwise in Yile's own data folders), and the formats below match Yile's exactly,
//! so the two programs can use the same folders.

use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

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

const INDEX: &str = ".index.json";

/// The root of the drive a trash folder is on (`H:\` for `H:\.ycore\trash`). None for the local one.
fn root_of(trash: &Path) -> Option<&Path> {
    trash.parent().filter(|p| p.file_name().is_some_and(|n| n == crate::ycore::NAME)).and_then(Path::parent)
}

/// `path` below its drive's root, with forward slashes: still right when the drive gets another letter, is mounted
/// somewhere else or is used from the other system. None on the system drive.
fn rel_of(trash: &Path, path: &Path) -> Option<String> {
    let parts: Vec<String> = path.strip_prefix(root_of(trash)?).ok()?.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// A free name in the trash: not there, not in `taken` (lowercased names given out in this round), and never one of
/// the trash's own files' (a file called ".index.json" would be overwritten by the index).
fn free_in_trash(dir: &Path, name: &str, is_dir: bool, taken: &HashSet<String>) -> String {
    let name = if name.to_lowercase().starts_with(".index.") { format!("_{name}") } else { name.to_owned() };
    let free = |name: &str| !taken.contains(&name.to_lowercase()) && fs::symlink_metadata(dir.join(name)).is_err();
    if free(&name) {
        return name;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && !is_dir => name.split_at(i),
        _ => (name.as_str(), ""),
    };
    let mut n = 2;
    loop {
        let candidate = format!("{stem} ({n}){ext}");
        if free(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The index, for changing it (the lock is held). Entries stay as they were written, so whatever a newer Yile notes
/// in them is kept. An index that is there but can't be read is never written over: it's set aside (as Yile does),
/// and a new one starts.
fn load_index(trash: &Path) -> Vec<Value> {
    let path = trash.join(INDEX);
    let items = match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str::<Vec<Value>>(&text).ok(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(Vec::new()),
        Err(_) => None,
    };
    items.unwrap_or_else(|| {
        let _ = fs::rename(&path, trash.join(format!(".index.damaged-{}.json", now())));
        Vec::new()
    })
}

fn save_index(trash: &Path, items: &[Value]) -> Result<(), String> {
    use std::io::Write;

    // Per process, so Yuva and a Yile window never write the same temporary file.
    let tmp = trash.join(format!(".index.{}.tmp", std::process::id()));
    let text = serde_json::to_string_pretty(items).map_err(|error| error.to_string())?;
    let write = || -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(text.as_bytes())?;
        // On the disk before it takes the old one's place: a power cut must not leave an empty index.
        file.sync_all()?;
        drop(file);
        crate::files::replace_file(&tmp, &trash.join(INDEX))
    };
    write().map_err(|error| {
        let _ = fs::remove_file(&tmp);
        error.to_string()
    })
}

/// One file into Yile's trash (see [`trash_files`]).
pub(crate) fn trash_file(path: &Path) -> Result<(), String> {
    trash_files(&[path.to_path_buf()]).pop().unwrap_or(Ok(()))
}

/// Moves files into Yile's trash (a rename on the same drive, so it is instant) and records where they came from.
/// One result per path, in the same order.
pub(crate) fn trash_files(paths: &[PathBuf]) -> Vec<Result<(), String>> {
    let _guard = TRASH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut results: Vec<Result<(), String>> = paths.iter().map(|_| Ok(())).collect();

    // Usually one trash folder; more when the files are on different drives.
    let mut by_trash: Vec<(PathBuf, Vec<usize>)> = Vec::new();
    for (index, path) in paths.iter().enumerate() {
        let trash = trash_dir_for(path);
        match by_trash.iter_mut().find(|(dir, _)| *dir == trash) {
            Some((_, list)) => list.push(index),
            None => by_trash.push((trash, vec![index])),
        }
    }

    for (trash, list) in by_trash {
        if let Err(error) = trash_into(&trash, paths, &list, &mut results) {
            for index in list {
                results[index] = Err(error.clone());
            }
        }
    }

    results
}

/// A rename. Linux: a place without a trash of its own (/tmp, a drive only root may write to the top of) uses the one
/// in your home folder, which can be on another drive: copied over then, and the original goes once all of it is there.
fn into_trash(from: &Path, to: &Path) -> std::io::Result<()> {
    match fs::rename(from, to) {
        Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => crate::gallery_ops::move_across(from, to),
        result => result,
    }
}

/// Err: nothing was moved into this trash folder.
fn trash_into(trash: &Path, paths: &[PathBuf], list: &[usize], results: &mut [Result<(), String>]) -> Result<(), String> {
    let fresh = !trash.exists();
    fs::create_dir_all(trash)
        .map_err(|error| format!("Couldn't create the trash folder ({}): {error}", trash.display()))?;
    if fresh {
        if let Some(store) = trash
            .parent()
            .filter(|p| p.file_name().is_some_and(|n| n == crate::ycore::NAME))
        {
            hide(store);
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
    match lock.lock() {
        Ok(()) => {}
        // A filesystem without locks: carry on without, rather than not having a trash there at all.
        Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {}
        Err(error) => return Err(format!("Couldn't lock the trash: {error}")),
    }

    let stored_as = |item: &Value, name: &str| item.get("stored").and_then(Value::as_str) == Some(name);
    let mut items = load_index(trash);
    let mut taken: HashSet<String> = HashSet::new();
    let mut plan: Vec<(usize, String)> = Vec::new();

    // First where everything comes from, then the moving: a crash or a full drive in between can't leave files in the
    // trash that nobody knows the place of any more. (An entry too many does no harm.)
    for &index in list {
        let path = &paths[index];
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            results[index] = Err("This path has no file name.".to_owned());
            continue;
        };
        let is_dir = path.is_dir();
        let stored = free_in_trash(trash, &name, is_dir, &taken);
        let mut item = json!({
            "stored": stored,
            "orig": path.to_string_lossy(),
            "deleted": now(),
            "is_dir": is_dir,
        });
        if let Some(rel) = rel_of(trash, path) {
            item["rel"] = json!(rel);
        }

        taken.insert(stored.to_lowercase());
        // An old entry with this name is of something that left the trash some other way.
        items.retain(|old| !stored_as(old, &stored));
        items.push(item);
        plan.push((index, stored));
    }

    save_index(trash, &items)
        .map_err(|error| format!("Not moved to the trash: couldn't note where it came from ({error})"))?;

    let mut failed: Vec<String> = Vec::new();
    for (index, stored) in plan {
        if let Err(error) = into_trash(&paths[index], &trash.join(&stored)) {
            results[index] = Err(error.to_string());
            // (A folder that could only be removed in part keeps its complete copy, and its place in the list.)
            if fs::symlink_metadata(trash.join(&stored)).is_err() {
                failed.push(stored);
            }
        }
    }

    if !failed.is_empty() {
        items.retain(|item| !failed.iter().any(|name| stored_as(item, name)));
        let _ = save_index(trash, &items);
    }

    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("yuva-trash-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn index(trash: &Path) -> Vec<Value> {
        serde_json::from_str(&fs::read_to_string(trash.join(INDEX)).unwrap()).unwrap()
    }

    #[test]
    fn several_files_go_in_and_newer_notes_are_kept() {
        let dir = folder("several");
        let trash = dir.join(crate::ycore::NAME).join("trash");
        fs::create_dir_all(&trash).unwrap();
        fs::write(trash.join("old.png"), b"old").unwrap();
        fs::write(trash.join(INDEX), r#"[{"stored":"old.png","orig":"X:\\old.png","deleted":1,"is_dir":false,"rel":"old.png","later":7},{"odd":true}]"#).unwrap();

        let paths: Vec<PathBuf> = ["a/x.png", "b/x.png", "gone.png", "a/.index.json"].iter().map(|p| dir.join(p)).collect();
        for path in [&paths[0], &paths[1], &paths[3]] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, path.to_string_lossy().as_bytes()).unwrap();
        }

        let mut results = vec![Ok(()), Ok(()), Ok(()), Ok(())];
        trash_into(&trash, &paths, &[0, 1, 2, 3], &mut results).unwrap();
        assert_eq!(results.iter().map(Result::is_ok).collect::<Vec<_>>(), [true, true, false, true]);

        let items = index(&trash);
        assert_eq!(items.len(), 5, "{items:?}");
        assert_eq!(items[0]["later"], 7);
        assert_eq!(items[1]["odd"], true);
        assert_eq!(items[2]["rel"], "a/x.png");
        assert_eq!(items[3]["stored"], "x (2).png");
        assert_eq!(items[4]["stored"], "_.index.json");
        assert_eq!(fs::read_to_string(trash.join("x (2).png")).unwrap(), paths[1].to_string_lossy());
        assert!(!paths[0].exists() && !paths[3].exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_index_is_set_aside() {
        let dir = folder("damaged");
        fs::write(dir.join(INDEX), b"[{\"stored\": \"a").unwrap();
        let file = dir.join("photo.jpg.src");
        fs::write(&file, b"x").unwrap();
        // Its own folder as the trash: only the index matters here.
        let mut results = vec![Ok(())];
        trash_into(&dir, &[file], &[0], &mut results).unwrap();
        assert!(results[0].is_ok());
        assert_eq!(index(&dir).len(), 1);
        assert!(fs::read_dir(&dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(".index.damaged-")));
        let _ = fs::remove_dir_all(&dir);
    }
}

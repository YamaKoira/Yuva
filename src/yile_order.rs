//! Settings > Sort by > "Same as Yile": a folder's files come in the order Yile
//! shows them. Yile remembers each folder's sort and grouping in its
//! `folder_views.json` (and a default view for folders it doesn't remember, in
//! `settings.json`); Yuva reads both and orders the files the way Yile's listing
//! does (model/sort.rs, model/group.rs and model/listing.rs in the Yile repo).
//!
//! The files are read again only when Yile has written them (their dates are
//! checked at most every couple of seconds), so this costs next to nothing.

use serde::Deserialize;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering as AtomicOrdering},
        Mutex,
    },
    time::{Duration, Instant, SystemTime},
};

// ---------------------------------------------------------------------------
// Yile's view settings (only the parts that decide the order)
// ---------------------------------------------------------------------------

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
enum SortKey {
    #[default]
    Name,
    Modified,
    Type,
    Size,
    #[serde(other)]
    Other,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
enum GroupBy {
    #[default]
    None,
    Name,
    Type,
    Size,
    Modified,
    MediaType,
    #[serde(other)]
    Other,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(default)]
struct View {
    sort: SortKey,
    ascending: bool,
    group: GroupBy,
}

impl Default for View {
    fn default() -> Self {
        Self { sort: SortKey::Name, ascending: true, group: GroupBy::None }
    }
}

#[derive(Deserialize)]
#[serde(default)]
struct YileSettings {
    remember_views: bool,
    default_view: View,
}

impl Default for YileSettings {
    fn default() -> Self {
        Self { remember_views: true, default_view: View::default() }
    }
}

// ---------------------------------------------------------------------------
// Reading Yile's files
// ---------------------------------------------------------------------------

/// Yile's config folder (the `directories` crate's, for "Yama" / "Yile").
fn config_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(|base| PathBuf::from(base).join("Yama").join("Yile").join("config"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
            .map(|base| base.join("yile"))
    }
}

struct Cache {
    settings: YileSettings,
    folders: HashMap<String, View>,
    /// The two files' dates when they were read.
    stamps: (Option<SystemTime>, Option<SystemTime>),
    checked: Instant,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

/// Bumped every time Yile's files are (re)read.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// The generation `take_change` last reported.
static SEEN: AtomicU64 = AtomicU64::new(0);

/// How often Yile's files are looked at for changes.
const CHECK_EVERY: Duration = Duration::from_secs(2);

fn stamps() -> (Option<SystemTime>, Option<SystemTime>) {
    let date = |name: &str| {
        config_dir()
            .and_then(|dir| fs::metadata(dir.join(name)).ok())
            .and_then(|meta| meta.modified().ok())
    };
    (date("settings.json"), date("folder_views.json"))
}

fn read_json<T: for<'de> Deserialize<'de>>(name: &str) -> Option<T> {
    let text = fs::read_to_string(config_dir()?.join(name)).ok()?;
    serde_json::from_str(&text).ok()
}

fn load(stamps: (Option<SystemTime>, Option<SystemTime>)) -> Cache {
    Cache {
        settings: read_json("settings.json").unwrap_or_default(),
        folders: read_json("folder_views.json").unwrap_or_default(),
        stamps,
        checked: Instant::now(),
    }
}

/// Has Yile's view of things changed since the last time this was asked?
/// (Whoever noticed the change first: a folder scan or this.)
pub(crate) fn take_change() -> bool {
    refresh();
    let now = GENERATION.load(AtomicOrdering::Relaxed);
    SEEN.swap(now, AtomicOrdering::Relaxed) != now
}

/// Reads Yile's files again if they changed. True when the order may be different now.
fn refresh() -> bool {
    let Ok(mut cache) = CACHE.lock() else {
        return false;
    };

    match cache.as_mut() {
        Some(known) if known.checked.elapsed() < CHECK_EVERY => false,
        Some(known) => {
            known.checked = Instant::now();
            let now = stamps();

            if now == known.stamps {
                return false;
            }

            *cache = Some(load(now));
            GENERATION.fetch_add(1, AtomicOrdering::Relaxed);
            true
        }
        None => {
            *cache = Some(load(stamps()));
            GENERATION.fetch_add(1, AtomicOrdering::Relaxed);
            true
        }
    }
}

/// The view Yile uses for `dir`: the remembered one, or its default.
fn view_for(dir: &Path) -> View {
    refresh();

    let Ok(cache) = CACHE.lock() else {
        return View::default();
    };

    let Some(cache) = cache.as_ref() else {
        return View::default();
    };

    // Same key as Yile's view_key().
    let key = dir.to_string_lossy().to_lowercase();

    match cache.folders.get(&key) {
        Some(view) if cache.settings.remember_views => *view,
        _ => cache.settings.default_view,
    }
}

// ---------------------------------------------------------------------------
// Ordering, as Yile's listing does it
// ---------------------------------------------------------------------------

struct Entry {
    path: PathBuf,
    name: String,
    /// Lower-cased name.
    key: String,
    ext: String,
    size: u64,
    modified: Option<SystemTime>,
}

fn by_name(a: &Entry, b: &Entry) -> Ordering {
    crate::files::natural_cmp(&a.key, &b.key).then_with(|| a.name.cmp(&b.name))
}

fn compare(a: &Entry, b: &Entry, view: &View) -> Ordering {
    let order = match view.sort {
        SortKey::Name | SortKey::Other => by_name(a, b),
        SortKey::Modified => a.modified.cmp(&b.modified).then_with(|| by_name(a, b)),
        SortKey::Size => a.size.cmp(&b.size).then_with(|| by_name(a, b)),
        SortKey::Type => a.ext.cmp(&b.ext).then_with(|| by_name(a, b)),
    };

    if view.ascending {
        order
    } else {
        order.reverse()
    }
}

/// Yile's group_key() for files (Yuva lists no folders here).
fn group_key(entry: &Entry, group: GroupBy, today: chrono::NaiveDate) -> (i64, String) {
    match group {
        GroupBy::None | GroupBy::Other => (0, String::new()),
        GroupBy::Name => name_bucket(&entry.name),
        GroupBy::Type => (1, type_name(&entry.ext)),
        GroupBy::Size => {
            let (rank, label) = size_bucket(entry.size);
            (rank, label.to_owned())
        }
        GroupBy::Modified => {
            let (rank, label) = date_bucket(entry.modified, today);
            (rank, label.to_owned())
        }
        GroupBy::MediaType => media_bucket(&entry.path),
    }
}

fn name_bucket(name: &str) -> (i64, String) {
    match name.chars().next() {
        None => (0, "#".into()),
        Some(c) if c.is_ascii_digit() => (1, "0-9".into()),
        Some(c) if c.is_alphabetic() => {
            let upper: String = c.to_uppercase().collect();
            (2 + upper.chars().next().map(|x| x as i64).unwrap_or(0), upper)
        }
        Some(_) => (0, "#".into()),
    }
}

fn size_bucket(size: u64) -> (i64, &'static str) {
    match size {
        0 => (1, "Empty"),
        1..=16_383 => (2, "Tiny"),
        16_384..=1_048_575 => (3, "Small"),
        1_048_576..=134_217_727 => (4, "Medium"),
        134_217_728..=1_073_741_823 => (5, "Large"),
        _ => (6, "Huge"),
    }
}

fn date_bucket(modified: Option<SystemTime>, today: chrono::NaiveDate) -> (i64, &'static str) {
    use chrono::{Datelike, Local};

    let Some(modified) = modified else { return (8, "Unknown") };
    let day = chrono::DateTime::<Local>::from(modified).date_naive();

    if day >= today {
        return (0, "Today");
    }
    if Some(day) == today.pred_opt() {
        return (1, "Yesterday");
    }
    let week_start = today - chrono::Duration::days(today.weekday().num_days_from_monday() as i64);
    if day >= week_start {
        return (2, "Earlier this week");
    }
    if day >= week_start - chrono::Duration::days(7) {
        return (3, "Last week");
    }
    if day.year() == today.year() && day.month() == today.month() {
        return (4, "Earlier this month");
    }
    if day.year() == today.year() {
        return (5, "Earlier this year");
    }
    if day.year() == today.year() - 1 {
        return (6, "Last year");
    }
    (7, "Older")
}

/// Yile's "Media type" groups for the files Yuva shows.
fn media_bucket(path: &Path) -> (i64, String) {
    let (rank, label) = if crate::video::is_audio_path(path) {
        (4, "Audio")
    } else if crate::video::is_video_path(path) {
        (3, "Videos")
    } else if crate::files::is_animated(path) {
        (2, "Animated images")
    } else {
        (1, "Images")
    };
    (rank, label.to_owned())
}

/// The type name Yile shows (and groups by): Windows' own name for the extension.
#[cfg(windows)]
fn type_name(ext: &str) -> String {
    use std::sync::OnceLock;

    if ext.is_empty() {
        return "File".into();
    }

    static NAMES: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    let names = NAMES.get_or_init(|| Mutex::new(HashMap::new()));

    if let Some(name) = names.lock().ok().and_then(|names| names.get(ext).cloned()) {
        return name;
    }

    #[repr(C)]
    struct ShFileInfoW {
        icon: isize,
        icon_index: i32,
        attributes: u32,
        display_name: [u16; 260],
        type_name: [u16; 80],
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetFileInfoW(path: *const u16, attributes: u32, info: *mut ShFileInfoW, size: u32, flags: u32) -> usize;
    }

    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const SHGFI_USEFILEATTRIBUTES: u32 = 0x10;
    const SHGFI_TYPENAME: u32 = 0x400;

    let dummy: Vec<u16> = format!("x.{ext}").encode_utf16().chain(std::iter::once(0)).collect();
    let mut info = ShFileInfoW { icon: 0, icon_index: 0, attributes: 0, display_name: [0; 260], type_name: [0; 80] };

    // SAFETY: a NUL-terminated path and a correctly sized struct; with
    // USEFILEATTRIBUTES the file doesn't have to exist and no icon is made.
    let result = unsafe {
        SHGetFileInfoW(
            dummy.as_ptr(),
            FILE_ATTRIBUTE_NORMAL,
            &mut info,
            std::mem::size_of::<ShFileInfoW>() as u32,
            SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES,
        )
    };

    let length = info.type_name.iter().position(|&c| c == 0).unwrap_or(0);
    let name = if result != 0 && length > 0 {
        String::from_utf16_lossy(&info.type_name[..length])
    } else {
        format!("{} File", ext.to_uppercase())
    };

    if let Ok(mut names) = names.lock() {
        names.insert(ext.to_owned(), name.clone());
    }
    name
}

#[cfg(not(windows))]
fn type_name(ext: &str) -> String {
    if ext.is_empty() {
        "File".into()
    } else {
        format!("{} file", ext.to_uppercase())
    }
}

/// Puts `files` (all in one folder) in the order Yile shows that folder in.
pub(crate) fn sort(files: &mut [PathBuf]) {
    let Some(dir) = files.first().and_then(|file| file.parent()).map(Path::to_path_buf) else {
        return;
    };

    let view = view_for(&dir);
    // Sizes and dates are only looked up when the order depends on them.
    let needs_meta = matches!(view.sort, SortKey::Modified | SortKey::Size)
        || matches!(view.group, GroupBy::Modified | GroupBy::Size);

    let make = |path: &PathBuf| {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let ext = path.extension().map(|ext| ext.to_string_lossy().to_lowercase()).unwrap_or_default();
        let meta = needs_meta.then(|| fs::metadata(path).ok()).flatten();

        Entry {
            key: name.to_lowercase(),
            name,
            ext,
            size: meta.as_ref().map(|meta| meta.len()).unwrap_or(0),
            modified: meta.and_then(|meta| meta.modified().ok()),
            path: path.clone(),
        }
    };

    let mut entries: Vec<Entry> = if files.len() > 3000 {
        use rayon::prelude::*;
        files.par_iter().map(make).collect()
    } else {
        files.iter().map(make).collect()
    };

    if entries.len() > 3000 {
        use rayon::prelude::*;
        entries.par_sort_by(|a, b| compare(a, b, &view));
    } else {
        entries.sort_by(|a, b| compare(a, b, &view));
    }

    let ordered: Vec<Entry> = if view.group == GroupBy::None || view.group == GroupBy::Other {
        entries
    } else {
        let today = chrono::Local::now().date_naive();
        let mut groups: BTreeMap<(i64, String), Vec<Entry>> = BTreeMap::new();

        for entry in entries {
            groups.entry(group_key(&entry, view.group, today)).or_default().push(entry);
        }

        let mut list: Vec<Vec<Entry>> = groups.into_values().collect();

        // Grouped by the same thing it's sorted by: the groups follow the direction too.
        let reverse = match (view.group, view.sort) {
            (GroupBy::Name, SortKey::Name) | (GroupBy::Type, SortKey::Type) | (GroupBy::Size, SortKey::Size) => {
                !view.ascending
            }
            (GroupBy::Modified, SortKey::Modified) => view.ascending,
            _ => false,
        };

        if reverse {
            list.reverse();
        }

        list.into_iter().flatten().collect()
    };

    for (slot, entry) in files.iter_mut().zip(ordered) {
        *slot = entry.path;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, size: u64) -> Entry {
        Entry {
            path: PathBuf::from(name),
            name: name.to_owned(),
            key: name.to_lowercase(),
            ext: Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default(),
            size,
            modified: None,
        }
    }

    #[test]
    fn reads_yile_view_json() {
        let text = r#"{ "h:\\home\\yama\\pics": { "mode": "Icons", "sort": "Size", "ascending": false, "group": "MediaType", "folders_first": true } }"#;
        let folders: HashMap<String, View> = serde_json::from_str(text).unwrap();
        let view = folders["h:\\home\\yama\\pics"];
        assert_eq!(view, View { sort: SortKey::Size, ascending: false, group: GroupBy::MediaType });

        // Unknown keys (Folder) don't break reading.
        let view: View = serde_json::from_str(r#"{ "sort": "Folder" }"#).unwrap();
        assert_eq!(view.sort, SortKey::Other);
        assert!(view.ascending);
    }

    #[test]
    fn size_descending() {
        let view = View { sort: SortKey::Size, ascending: false, group: GroupBy::None };
        let mut v = vec![entry("a.png", 10), entry("b.png", 30), entry("c.png", 20)];
        v.sort_by(|a, b| compare(a, b, &view));
        let names: Vec<_> = v.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["b.png", "c.png", "a.png"]);
    }
}

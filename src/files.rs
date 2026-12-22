//! Finding, sorting and normalising image files in a folder.

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// File helpers
// ---------------------------------------------------------------------------

pub(crate) fn supported_image(path: &Path) -> bool {
    // Sound files only with Settings > Video > Include audio files.
    if video::is_audio_path(path) {
        return video::ENABLED && video::include_audio();
    }

    // Videos are listed only while Settings > Video > Show videos is on.
    if video::is_video_path(path) {
        return video::show_videos();
    }

    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "apng" | "jpg" | "jpeg" | "jpe" | "jfif" | "gif" | "webp" | "bmp" | "tif" | "tiff"
                    | "ico" | "tga" | "qoi" | "svg" | "svgz"
            )
        })
}

/// Settings > Sort by, as a number (see `SortBy`). A global so the
/// background folder scans use it too.
static SORT_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn sort_mode_number(sort: SortBy) -> u8 {
    match sort {
        SortBy::Filename => 0,
        SortBy::FileType => 1,
        SortBy::MediaType => 2,
        SortBy::Yile => 3,
    }
}

pub(crate) fn set_sort_mode(sort: SortBy) {
    SORT_MODE.store(sort_mode_number(sort), Ordering::Relaxed);
}

pub(crate) fn sort_mode_is(sort: SortBy) -> bool {
    SORT_MODE.load(Ordering::Relaxed) == sort_mode_number(sort)
}

/// Media type rank, the same order as Yile's "Media type" grouping:
/// images, animated images (GIF / APNG / animated WebP), videos, sound files
/// (folders come first on their own).
fn media_rank(path: &Path) -> u8 {
    if video::is_audio_path(path) {
        3
    } else if video::is_video_path(path) {
        2
    } else if is_animated(path) {
        1
    } else {
        0
    }
}

/// Is this GIF / PNG / WebP animated? Reads the start of the file once and
/// remembers the answer (by size and date), so rescans of the folder are free.
/// Same checks as Yile's, so both put the same files in the animated group.
pub(crate) fn is_animated(path: &Path) -> bool {
    use std::{collections::HashMap, io::Read, sync::Mutex, time::SystemTime};

    type Known = HashMap<PathBuf, (u64, Option<SystemTime>, bool)>;
    static KNOWN: std::sync::OnceLock<Mutex<Known>> = std::sync::OnceLock::new();

    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "apng" => return true,
        "gif" | "png" | "webp" => {}
        _ => return false,
    }

    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    let stamp = (meta.len(), meta.modified().ok());
    let known = KNOWN.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((len, modified, animated)) = known.lock().ok().and_then(|known| known.get(path).copied()) {
        if (len, modified) == stamp {
            return animated;
        }
    }

    let mut head = Vec::with_capacity(8192);
    let animated = std::fs::File::open(path)
        .and_then(|file| file.take(8192).read_to_end(&mut head))
        .is_ok()
        && animated_header(&head);

    if let Ok(mut known) = known.lock() {
        if known.len() > 200_000 {
            known.clear();
        }
        known.insert(path.to_path_buf(), (stamp.0, stamp.1, animated));
    }
    animated
}

fn animated_header(head: &[u8]) -> bool {
    let find = |needle: &[u8]| head.windows(needle.len()).any(|window| window == needle);

    if head.starts_with(b"GIF8") {
        // Animated GIFs carry a looping block before the first frame.
        return find(b"NETSCAPE2.0") || find(b"ANIMEXTS1.0");
    }

    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        // APNG: an acTL chunk before the first IDAT.
        let mut at = 8usize;
        while at + 8 <= head.len() {
            let length = u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]) as usize;
            match &head[at + 4..at + 8] {
                b"acTL" => return true,
                b"IDAT" => return false,
                _ => at = at.saturating_add(12).saturating_add(length),
            }
        }
        return false;
    }

    // WebP with the extended header: flag bit 1 = animation.
    head.len() >= 21 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" && &head[12..16] == b"VP8X" && head[20] & 0x02 != 0
}

/// Natural ordering, the same as Yile's (model/sort.rs), so a folder lists in
/// the same order in both and Yuva's "36 / 8374" matches what Yile showed:
/// "file2" < "file10", and punctuation like "[!]" or "_old" goes first, then
/// numbers, then letters. Callers pass lower-cased names.
pub(crate) fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;

    fn char_class(c: char) -> u8 {
        if c.is_ascii_digit() {
            1
        } else if c.is_alphabetic() {
            2
        } else {
            0
        }
    }

    fn take_digits(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
        let mut digits = String::new();
        while let Some(&c) = it.peek() {
            if !c.is_ascii_digit() {
                break;
            }
            digits.push(c);
            it.next();
        }
        digits
    }

    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();

    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let na = take_digits(&mut ai);
                let nb = take_digits(&mut bi);
                let ta = na.trim_start_matches('0');
                let tb = nb.trim_start_matches('0');

                let order = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if order != Ordering::Equal {
                    return order;
                }

                let order = na.len().cmp(&nb.len());
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return char_class(x).cmp(&char_class(y)).then(x.cmp(&y));
                }
                ai.next();
                bi.next();
            }
        }
    }
}

/// Sort key for a file: media type rank, extension, then the name in natural
/// order (as Yile), with the exact name breaking ties. The rank is only used by
/// "Media type" and the extension only by "File type".
#[derive(PartialEq, Eq)]
pub(crate) struct FileKey {
    rank: u8,
    kind: String,
    lower: String,
    name: String,
}

impl FileKey {
    /// By name only (folders, and Music mode's lists).
    pub(crate) fn name(name: &str) -> Self {
        Self { rank: 0, kind: String::new(), lower: name.to_lowercase(), name: name.to_owned() }
    }
}

impl Ord for FileKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.rank
            .cmp(&other.rank)
            .then_with(|| self.kind.cmp(&other.kind))
            .then_with(|| natural_cmp(&self.lower, &other.lower))
            .then_with(|| self.name.cmp(&other.name))
    }
}

impl PartialOrd for FileKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

pub(crate) fn file_sort_key(path: &Path) -> FileKey {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();

    let rank = if sort_mode_is(SortBy::MediaType) { media_rank(path) } else { 0 };

    let kind = if sort_mode_is(SortBy::FileType) {
        path.extension()
            .map(|extension| extension.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    } else {
        String::new()
    };

    FileKey { rank, kind, lower: name.to_lowercase(), name }
}

pub(crate) fn sort_files(files: &mut [PathBuf]) {
    if sort_mode_is(SortBy::Yile) {
        crate::yile_order::sort(files);
        return;
    }

    let key = |path: &PathBuf| file_sort_key(path);

    // Worth spreading over the cores only for big folders.
    if files.len() > 3000 {
        files.par_sort_by_cached_key(key);
    } else {
        files.sort_by_cached_key(key);
    }
}

/// Folders are always ordered by name (natural order, as Yile), whatever "Sort by" says.
pub(crate) fn sort_by_name(paths: &mut [PathBuf]) {
    paths.sort_by_cached_key(|path| FileKey::name(&file_name(path)));
}

/// `canonicalize()` returns `\\?\C:\...` paths on Windows, which several drop
/// targets (including some Explorer paths) handle badly. Strip the prefix.
pub(crate) fn normalize_path(path: PathBuf) -> PathBuf {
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

/// Puts a freshly written file in the place of the old one. Windows refuses that for the moment something else (an
/// antivirus, the search indexer, Yile making a thumbnail) is looking at the old file: tried a few times.
pub(crate) fn replace_file(new: &Path, old: &Path) -> std::io::Result<()> {
    let mut tries = if cfg!(windows) { 8 } else { 1 };
    loop {
        tries -= 1;
        match fs::rename(new, old) {
            Err(error)
                if tries > 0
                    && (error.kind() == std::io::ErrorKind::PermissionDenied
                        || matches!(error.raw_os_error(), Some(32 | 33))) =>
            {
                std::thread::sleep(Duration::from_millis(25));
            }
            result => return result,
        }
    }
}

/// Something has this name already (a link that leads nowhere counts too).
pub(crate) fn name_taken(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Takes the first free name of `names` by making an empty file there, so nothing else (another Yuva, a download)
/// can get the name before the real contents are written over it.
pub(crate) fn claim_name(names: impl Iterator<Item = PathBuf>) -> std::io::Result<PathBuf> {
    for name in names {
        match fs::OpenOptions::new().write(true).create_new(true).open(&name) {
            Ok(_) => return Ok(name),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            // A folder with that name answers "access denied" on Windows.
            Err(_) if name_taken(&name) => {}
            Err(error) => return Err(error),
        }
    }

    Err(std::io::ErrorKind::AlreadyExists.into())
}

pub(crate) fn directory_images(path: &Path) -> Vec<PathBuf> {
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

/// Sibling folders of `directory` (same parent), sorted like image names.
/// Hidden (dot) folders are left out. Returns `None` if there is no parent.
pub(crate) fn sibling_directories(directory: &Path) -> Option<Vec<PathBuf>> {
    let parent = directory.parent().filter(|parent| !parent.as_os_str().is_empty())?;

    let mut folders: Vec<PathBuf> = fs::read_dir(parent)
        .ok()?
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            let hidden = entry.file_name().to_string_lossy().starts_with('.');
            let is_dir = match entry.file_type() {
                Ok(kind) if kind.is_symlink() => entry.path().is_dir(),
                Ok(kind) => kind.is_dir(),
                Err(_) => false,
            };
            is_dir && !hidden
        })
        .map(|entry| entry.path())
        .collect();

    sort_by_name(&mut folders);
    Some(folders)
}

/// First supported image or video in `directory` (in the normal sort order),
/// or `None` if the folder has none or can't be read.
pub(crate) fn first_image_in(directory: &Path) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(directory)
        .ok()?
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            let path = entry.path();
            supported_image(&path)
                && match entry.file_type() {
                    Ok(kind) if kind.is_symlink() => path.is_file(),
                    Ok(kind) => kind.is_file(),
                    Err(_) => false,
                }
        })
        .map(|entry| entry.path())
        .collect();

    sort_files(&mut files);
    files.into_iter().next()
}

#[cfg(test)]
mod sort_tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn natural_numbers_like_yile() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("a10b", "a9b"), Ordering::Greater);
        assert_eq!(natural_cmp("img001", "img01"), Ordering::Greater);
    }

    #[test]
    fn symbols_first_like_yile() {
        let mut names = vec!["4chan", "affinity", "[!]", "_misc", "(new)", "Zeta"];
        names.sort_by_cached_key(|name| FileKey::name(name));
        assert_eq!(names, ["(new)", "[!]", "_misc", "4chan", "affinity", "Zeta"]);
    }
}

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
                    | "ico" | "tga" | "qoi"
            )
        })
}

/// Settings > Sort by: false = by file name, true = by file type (extension,
/// then name). A global so the background folder scans use it too.
static SORT_BY_TYPE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn set_sort_by_type(on: bool) {
    SORT_BY_TYPE.store(on, Ordering::Relaxed);
}

pub(crate) fn sort_by_type() -> bool {
    SORT_BY_TYPE.load(Ordering::Relaxed)
}

/// Sort key for a file: (extension if sorting by type, lowercase name, name).
pub(crate) fn file_sort_key(path: &Path) -> (String, String, String) {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();

    let kind = if sort_by_type() {
        path.extension()
            .map(|extension| extension.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    } else {
        String::new()
    };

    (kind, name.to_lowercase(), name)
}

pub(crate) fn sort_files(files: &mut [PathBuf]) {
    let key = |path: &PathBuf| file_sort_key(path);

    // Worth spreading over the cores only for big folders.
    if files.len() > 3000 {
        files.par_sort_by_cached_key(key);
    } else {
        files.sort_by_cached_key(key);
    }
}

/// Folders are always ordered by name, whatever "Sort by" says.
pub(crate) fn sort_by_name(paths: &mut [PathBuf]) {
    paths.sort_by_cached_key(|path| {
        let name = file_name(path);
        (name.to_lowercase(), name)
    });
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

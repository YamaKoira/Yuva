//! Finding, sorting and normalising image files in a folder.

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// File helpers
// ---------------------------------------------------------------------------

pub(crate) fn supported_image(path: &Path) -> bool {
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

pub(crate) fn sort_files(files: &mut [PathBuf]) {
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

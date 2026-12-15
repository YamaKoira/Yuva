//! Copying files to the favorites folder.

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// Favorites
// ---------------------------------------------------------------------------

pub(crate) enum FavoriteOutcome {
    Copied,
    AlreadyThere,
}

pub(crate) fn files_identical(a: &Path, b: &Path) -> std::io::Result<bool> {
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

/// Whether `source` is already in the favorites folder: it lives there, or a file with
/// its name (or its " (2)", " (3)"... name) and the same size is there. Cheap enough to
/// ask on every image change: only file sizes are compared, never contents.
pub(crate) fn in_favorites(source: &Path, favorites: &Path) -> bool {
    let Some(name) = source.file_name() else {
        return false;
    };
    if favorites.as_os_str().is_empty() || !favorites.is_dir() {
        return false;
    }
    let source_dir = source.parent().and_then(|dir| dir.canonicalize().ok());
    if source_dir.is_some() && source_dir == favorites.canonicalize().ok() {
        return true;
    }
    let Ok(size) = fs::metadata(source).map(|m| m.len()) else {
        return false;
    };
    let stem = Path::new(name).file_stem().unwrap_or(name).to_string_lossy().into_owned();
    let extension = source.extension().map(|ext| ext.to_string_lossy().into_owned());
    let mut target = favorites.join(name);
    let mut counter = 2;
    while let Ok(meta) = fs::metadata(&target) {
        if meta.len() == size {
            return true;
        }
        target = favorites.join(match &extension {
            Some(extension) => format!("{stem} ({counter}).{extension}"),
            None => format!("{stem} ({counter})"),
        });
        counter += 1;
    }
    false
}

/// Copies `source` into the favorites folder without ever overwriting: an
/// identical file already there counts as done, a different file with the
/// same name gets " (2)", " (3)", ... appended.
pub(crate) fn copy_to_favorites_dir(source: &Path, favorites: &Path) -> Result<FavoriteOutcome, BoxError> {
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

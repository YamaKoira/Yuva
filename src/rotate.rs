//! Rotating files on disk (EXIF orientation for JPEG, pixels for PNG).

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// Saving rotations to disk (JPEG: EXIF tag only, PNG: lossless pixels)
// ---------------------------------------------------------------------------

/// Which EXIF orientation shows the picture turned a further 90 degrees?
/// Worked out by brute force on a tiny asymmetric test image, so it can't
/// disagree with how `image` itself applies orientations when displaying.
pub(crate) fn orientation_after_rotation(current: Orientation, clockwise: bool) -> Option<Orientation> {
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

pub(crate) fn jpeg_orientation(path: &Path) -> Orientation {
    image::ImageReader::open(path)
        .ok()
        .and_then(|reader| reader.with_guessed_format().ok())
        .and_then(|reader| reader.into_decoder().ok())
        .and_then(|mut decoder| decoder.orientation().ok())
        .unwrap_or(Orientation::NoTransforms)
}

/// Lossless: only the EXIF orientation tag changes, pixels are untouched.
pub(crate) fn rotate_jpeg(path: &Path, temp: &Path, clockwise: bool) -> Result<(), BoxError> {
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
pub(crate) fn rotate_png(path: &Path, temp: &Path, clockwise: bool) -> Result<(), BoxError> {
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
pub(crate) fn temp_path_for(path: &Path, extension: &str) -> PathBuf {
    path.with_extension(format!("yuva-tmp.{extension}"))
}

/// Writes the rotated file next to the original, then swaps it in, so a crash
/// or full disk can never leave a half-written image. The modified date is kept.
pub(crate) fn rotate_file_on_disk(path: &Path, clockwise: bool) -> Result<(), BoxError> {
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

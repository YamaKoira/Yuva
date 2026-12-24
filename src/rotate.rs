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

/// Where a JPEG keeps its EXIF orientation.
#[derive(Debug, PartialEq, Eq)]
enum OrientationTag {
    /// The two bytes at this place in the file.
    At { offset: u64, big_endian: bool },
    /// There are EXIF details, but no orientation (or not an ordinary one).
    Missing,
    /// No EXIF at all.
    NoExif,
}

fn find_orientation_tag(jpeg: &[u8]) -> OrientationTag {
    let be16 = |at: usize| Some(u16::from_be_bytes([*jpeg.get(at)?, *jpeg.get(at + 1)?]) as usize);
    let mut at = 2;

    // The marker segments before the picture data: FF, the kind, the length (which counts itself).
    let tiff = loop {
        let (Some(0xFF), Some(kind)) = (jpeg.get(at), jpeg.get(at + 1)) else {
            return OrientationTag::NoExif;
        };
        if *kind == 0xFF {
            at += 1; // padding
            continue;
        }
        if matches!(kind, 0xDA | 0xD9) {
            return OrientationTag::NoExif;
        }
        if *kind == 0xE1 && jpeg.get(at + 4..at + 10) == Some(b"Exif\0\0") {
            break at + 10;
        }
        match be16(at + 2) {
            Some(length) if length >= 2 => at += 2 + length,
            _ => return OrientationTag::NoExif,
        }
    };

    let big_endian = match jpeg.get(tiff..tiff + 4) {
        Some(b"MM\0*") => true,
        Some(b"II*\0") => false,
        _ => return OrientationTag::Missing,
    };
    let number = |at: usize, len: usize| -> Option<usize> {
        let bytes = jpeg.get(at..at.checked_add(len)?)?;
        let add = |sum: usize, byte: &u8| sum << 8 | *byte as usize;
        Some(if big_endian { bytes.iter().fold(0, add) } else { bytes.iter().rev().fold(0, add) })
    };

    let Some(directory) = number(tiff + 4, 4).and_then(|offset| tiff.checked_add(offset)) else {
        return OrientationTag::Missing;
    };

    for index in 0..number(directory, 2).unwrap_or(0) {
        let entry = directory + 2 + index * 12;

        // Tag 0x0112, one SHORT.
        if number(entry, 2) == Some(0x0112) {
            return match (number(entry + 2, 2), number(entry + 4, 4), number(entry + 8, 2)) {
                (Some(3), Some(1), Some(_)) => OrientationTag::At { offset: entry as u64 + 8, big_endian },
                _ => OrientationTag::Missing,
            };
        }
    }

    OrientationTag::Missing
}

/// Lossless: only the EXIF orientation tag changes, pixels are untouched.
pub(crate) fn rotate_jpeg(path: &Path, temp: &Path, clockwise: bool) -> Result<(), BoxError> {
    use little_exif::exif_tag::ExifTag;
    use little_exif::metadata::Metadata;
    use std::io::{Read, Seek, SeekFrom, Write};

    let current = jpeg_orientation(path);
    let new = orientation_after_rotation(current, clockwise)
        .ok_or("Could not work out the new orientation")?;

    fs::copy(path, temp)?;

    // EXIF comes first in the file, in segments of at most 64 KB.
    let mut start = Vec::new();
    File::open(temp)?.take(1 << 20).read_to_end(&mut start)?;
    let tag = find_orientation_tag(&start);

    if let OrientationTag::At { offset, big_endian } = tag {
        // Photos from cameras and phones have the tag: only its two bytes change, so everything
        // else in there (the camera's own notes too) stays exactly as it was.
        let value = u16::from(new.to_exif());
        let mut file = fs::OpenOptions::new().write(true).open(temp)?;
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(&if big_endian { value.to_be_bytes() } else { value.to_le_bytes() })?;
        drop(file);

        if jpeg_orientation(temp) == new {
            return Ok(());
        }
    }

    let mut metadata = match Metadata::new_from_path(temp) {
        Ok(metadata) => metadata,
        Err(_) if tag == OrientationTag::NoExif => Metadata::new(),
        // Starting afresh would throw away the date, camera and place.
        Err(error) => return Err(format!("The photo's EXIF details can't be read: {error}").into()),
    };
    metadata.set_tag(ExifTag::Orientation(vec![u16::from(new.to_exif())]));
    metadata.write_to_file(temp)?;

    if jpeg_orientation(temp) != new {
        return Err("The rotation didn't take".into());
    }

    Ok(())
}

/// PNG has no widely supported orientation tag, so rotate the pixels. This is
/// lossless; the colour profile comes along, other extras (text) do not.
pub(crate) fn rotate_png(path: &Path, temp: &Path, clockwise: bool) -> Result<(), BoxError> {
    use image::ImageEncoder;

    let mut decoder = image::codecs::png::PngDecoder::new(BufReader::new(File::open(path)?))?;

    if decoder.is_apng()? {
        return Err("Animated PNG can't be rotated without losing the animation".into());
    }

    let profile = decoder.icc_profile().ok().flatten();
    // Some PNGs do have an EXIF orientation: turn what is shown, not what is stored.
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = image::DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);
    let rotated = if clockwise {
        picture.rotate90()
    } else {
        picture.rotate270()
    };

    let mut encoder = image::codecs::png::PngEncoder::new(std::io::BufWriter::new(File::create(temp)?));
    if let Some(profile) = profile {
        let _ = encoder.set_icc_profile(profile);
    }
    rotated.write_with_encoder(encoder)?;

    // (Drives without Linux permissions refuse this, and there's nothing to keep there.)
    #[cfg(unix)]
    let _ = fs::metadata(path).and_then(|meta| fs::set_permissions(temp, meta.permissions()));

    Ok(())
}

/// The extension must match the real content (the EXIF writer goes by it),
/// even if the original file has a wrong one.
pub(crate) fn temp_path_for(path: &Path, extension: &str) -> PathBuf {
    path.with_extension(format!("yuva-tmp.{extension}"))
}

/// Writes the rotated file next to the original, then swaps it in, so a crash
/// or full disk can never leave a half-written image. The dates are kept, except
/// that the modified date moves on by two seconds: thumbnails (Yile's, Explorer's)
/// are kept by date and size, and would go on showing the picture unrotated.
pub(crate) fn rotate_file_on_disk(path: &Path, clockwise: bool) -> Result<(), BoxError> {
    // A link stays a link: the file it leads to is the one that turns.
    let path = &fs::canonicalize(path).map(normalize_path).unwrap_or_else(|_| path.to_path_buf());
    let format = sniff_format(path)?;
    let before = fs::metadata(path)?;

    if before.permissions().readonly() {
        return Err("The file is read-only".into());
    }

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

    let swap = || -> std::io::Result<()> {
        let file = fs::OpenOptions::new().write(true).open(&temp)?;
        let mut times = fs::FileTimes::new();
        if let Ok(modified) = before.modified() {
            times = times.set_modified(modified + Duration::from_secs(2));
        }
        #[cfg(windows)]
        if let Ok(created) = before.created() {
            use std::os::windows::fs::FileTimesExt;
            times = times.set_created(created);
        }
        let _ = file.set_times(times);
        // On the disk before it takes the original's place.
        file.sync_all()?;
        drop(file);
        replace_file(&temp, path)
    };

    if let Err(error) = swap() {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("yuva-rotate-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn picture() -> image::DynamicImage {
        let mut picture = image::RgbImage::new(24, 16);
        for (x, y, pixel) in picture.enumerate_pixels_mut() {
            *pixel = image::Rgb([x as u8 * 10, y as u8 * 15, 90]);
        }
        image::DynamicImage::ImageRgb8(picture)
    }

    /// The JPEG with an EXIF segment put in: orientation 6, and bytes nobody but the camera understands.
    fn with_exif(jpeg: &[u8], big_endian: bool, orientation: Option<u16>) -> Vec<u8> {
        let n16 = |v: u16| if big_endian { v.to_be_bytes() } else { v.to_le_bytes() };
        let n32 = |v: u32| if big_endian { v.to_be_bytes() } else { v.to_le_bytes() };
        let mut tiff: Vec<u8> = if big_endian { b"MM\0*".to_vec() } else { b"II*\0".to_vec() };
        tiff.extend(n32(8));
        let mut entries: Vec<(u16, u16, u32, [u8; 4])> = Vec::new();
        if let Some(orientation) = orientation {
            let mut value = [0u8; 4];
            value[..2].copy_from_slice(&n16(orientation));
            entries.push((0x0112, 3, 1, value));
        }
        entries.push((0x927C, 7, 9, n32(8 + 2 + 12 * (entries.len() as u32 + 1) + 4)));
        tiff.extend(n16(entries.len() as u16));
        for (tag, kind, count, value) in entries {
            tiff.extend(n16(tag));
            tiff.extend(n16(kind));
            tiff.extend(n32(count));
            tiff.extend(value);
        }
        tiff.extend(n32(0));
        tiff.extend(b"MakerNote");

        let mut out = jpeg[..2].to_vec();
        out.extend([0xFF, 0xE1]);
        out.extend((tiff.len() as u16 + 8).to_be_bytes());
        out.extend(b"Exif\0\0");
        out.extend(tiff);
        out.extend(&jpeg[2..]);
        out
    }

    fn jpeg_bytes() -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        picture().write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_photo_turns_by_two_bytes() {
        for big_endian in [false, true] {
            let dir = folder(if big_endian { "be" } else { "le" });
            let path = dir.join("photo.jpg");
            let before = with_exif(&jpeg_bytes(), big_endian, Some(6));
            fs::write(&path, &before).unwrap();
            assert_eq!(jpeg_orientation(&path), Orientation::Rotate90);
            let date = fs::metadata(&path).unwrap().modified().unwrap();

            rotate_file_on_disk(&path, true).unwrap();
            assert_eq!(jpeg_orientation(&path), Orientation::Rotate180);
            let after = fs::read(&path).unwrap();
            assert_eq!(after.len(), before.len());
            assert_eq!(before.iter().zip(&after).filter(|(a, b)| a != b).count(), 1);
            // Newer, so thumbnails kept by date are made again.
            assert!(fs::metadata(&path).unwrap().modified().unwrap() > date);

            rotate_file_on_disk(&path, false).unwrap();
            assert_eq!(fs::read(&path).unwrap(), before);
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "no temporary file left");
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_jpeg_without_exif_turns_too() {
        let dir = folder("plain");
        let path = dir.join("plain.jpg");
        fs::write(&path, jpeg_bytes()).unwrap();
        assert_eq!(find_orientation_tag(&jpeg_bytes()), OrientationTag::NoExif);
        rotate_file_on_disk(&path, true).unwrap();
        assert_eq!(jpeg_orientation(&path), Orientation::Rotate90);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn odd_exif_never_panics() {
        let good = with_exif(&jpeg_bytes(), true, Some(3));
        assert_eq!(find_orientation_tag(&with_exif(&jpeg_bytes(), true, None)), OrientationTag::Missing);
        for length in 0..60.min(good.len()) {
            find_orientation_tag(&good[..length]);
        }
        for at in 0..50 {
            let mut bad = good.clone();
            bad[at] = 0xFF;
            find_orientation_tag(&bad);
        }
    }

    #[test]
    fn a_png_turns_with_its_colour_profile() {
        use image::ImageEncoder;

        let dir = folder("png");
        let path = dir.join("picture.png");
        let mut encoder = image::codecs::png::PngEncoder::new(File::create(&path).unwrap());
        encoder.set_icc_profile(b"a profile".to_vec()).unwrap();
        picture().write_with_encoder(encoder).unwrap();

        rotate_file_on_disk(&path, true).unwrap();
        let mut decoder = image::codecs::png::PngDecoder::new(BufReader::new(File::open(&path).unwrap())).unwrap();
        assert_eq!(decoder.icc_profile().unwrap().as_deref(), Some(&b"a profile"[..]));
        let turned = image::DynamicImage::from_decoder(decoder).unwrap();
        assert_eq!(turned.to_rgb8(), picture().rotate90().to_rgb8());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_stays_a_link() {
        let dir = folder("link");
        fs::write(dir.join("real.jpg"), jpeg_bytes()).unwrap();
        std::os::unix::fs::symlink(dir.join("real.jpg"), dir.join("link.jpg")).unwrap();
        rotate_file_on_disk(&dir.join("link.jpg"), true).unwrap();
        assert!(fs::symlink_metadata(dir.join("link.jpg")).unwrap().file_type().is_symlink());
        assert_eq!(jpeg_orientation(&dir.join("real.jpg")), Orientation::Rotate90);
        let _ = fs::remove_dir_all(&dir);
    }
}

//! Decoding images and animations into frames egui can show.

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// Decoded image data
// ---------------------------------------------------------------------------

pub(crate) struct AnimationFrame {
    pub(crate) image: Arc<ColorImage>,
    pub(crate) delay: Duration,
}

pub(crate) struct DecodedImage {
    pub(crate) frames: Vec<AnimationFrame>,
    pub(crate) bytes: usize,
    /// The file as it was when it was read, to notice when another program has saved over it.
    pub(crate) stamp: Option<FileStamp>,
}

/// Modified date and size.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct FileStamp(std::time::SystemTime, u64);

impl FileStamp {
    pub(crate) fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        Some(Self(meta.modified().ok()?, meta.len()))
    }
}

// ---------------------------------------------------------------------------
// Decoding (runs on loader threads, never on the UI thread)
// ---------------------------------------------------------------------------

/// Opaque pixels skip the (slower) premultiplication.
pub(crate) fn pixel_from_rgba(channels: &[u8]) -> egui::Color32 {
    if channels[3] == 255 {
        egui::Color32::from_rgb(channels[0], channels[1], channels[2])
    } else {
        egui::Color32::from_rgba_unmultiplied(channels[0], channels[1], channels[2], channels[3])
    }
}

/// Pictures bigger than this aren't opened at all (checked from the header,
/// before anything is decoded): about 22000 x 22000, 2 GB while decoding.
pub(crate) const MAX_PIXELS: u64 = 500_000_000;

/// An animation stops here (its frames, unpacked): the rest of a very long GIF isn't worth all of the memory.
const MAX_ANIMATION_BYTES: u64 = 3 << 30;

/// Open a picture for decoding: refuses absurdly large ones with a clear
/// message, and lifts the image crate's 512 MB default limit (a 20000 x 20000
/// picture needs 1.2-1.6 GB) up to what the cap allows.
pub(crate) fn open_picture(
    path: &Path,
) -> Result<image::ImageReader<BufReader<File>>, BoxError> {
    let pixels = check_size(path)?;
    let mut reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(pixels * 4 + (256 << 20));
    reader.limits(limits);

    Ok(reader)
}

/// How many pixels the picture has, going by its header. Err: more than [`MAX_PIXELS`].
fn check_size(path: &Path) -> Result<u64, BoxError> {
    let (width, height) = image::ImageReader::open(path)?
        .with_guessed_format()?
        .into_dimensions()?;
    let pixels = width as u64 * height as u64;

    if pixels > MAX_PIXELS {
        return Err(format!(
            "This picture is too large to show: {width} x {height} ({} megapixels; the limit is {}).",
            pixels / 1_000_000,
            MAX_PIXELS / 1_000_000
        )
        .into());
    }

    Ok(pixels)
}

/// The size that fits the GPU texture limit (None: it already fits).
fn texture_size(width: u32, height: u32) -> Option<(u32, u32)> {
    let longest = width.max(height);

    if longest <= MAX_TEXTURE_DIMENSION {
        return None;
    }

    let scale = MAX_TEXTURE_DIMENSION as f64 / longest as f64;

    Some((
        ((width as f64 * scale).round() as u32).max(1),
        ((height as f64 * scale).round() as u32).max(1),
    ))
}

/// Shrinks raw pixels (3 or 4 bytes each) on all cores with SIMD; several
/// times faster than image's own resize on huge pictures (seconds, not minutes).
fn shrink(pixels: &[u8], width: u32, height: u32, to: (u32, u32), channels: usize) -> Option<Vec<u8>> {
    use fast_image_resize as fr;

    let kind = if channels == 3 { fr::PixelType::U8x3 } else { fr::PixelType::U8x4 };
    let source = fr::images::ImageRef::new(width, height, pixels, kind).ok()?;
    let mut target = fr::images::Image::new(to.0, to.1, kind);
    let options = fr::ResizeOptions::new()
        .resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Bilinear));

    fr::Resizer::new().resize(&source, &mut target, &options).ok()?;
    Some(target.into_vec())
}

/// Converting millions of pixels is spread over all cores.
pub(crate) fn color_image_from_rgba(mut buffer: image::RgbaImage) -> ColorImage {
    let original_width = buffer.width();
    let original_height = buffer.height();

    if let Some((width, height)) = texture_size(original_width, original_height) {
        tracing::warn!(
            original_width,
            original_height,
            display_width = width,
            display_height = height,
            "Downscaling image to fit GPU texture limit"
        );

        let shrunk = shrink(buffer.as_raw(), original_width, original_height, (width, height), 4)
            .and_then(|raw| image::RgbaImage::from_raw(width, height, raw));

        buffer = match shrunk {
            Some(small) => small,
            None => image::imageops::resize(
                &buffer,
                width,
                height,
                image::imageops::FilterType::Triangle,
            ),
        };
    }

    let size = [buffer.width() as usize, buffer.height() as usize];

    let pixels: Vec<egui::Color32> = buffer
        .as_raw()
        .par_chunks_exact(4)
        .map(pixel_from_rgba)
        .collect();

    ColorImage::new(size, pixels)
}

/// Photos arrive as RGB: convert straight to pixels without an RGBA detour.
pub(crate) fn color_image_from_picture(picture: image::DynamicImage) -> ColorImage {
    // A huge RGB photo: shrink it as RGB first (an RGBA copy of a 400 MP
    // picture alone would be another 1.6 GB).
    let picture = match picture {
        image::DynamicImage::ImageRgb8(rgb) => match texture_size(rgb.width(), rgb.height()) {
            Some((width, height)) => {
                tracing::warn!(
                    original_width = rgb.width(),
                    original_height = rgb.height(),
                    display_width = width,
                    display_height = height,
                    "Downscaling image to fit GPU texture limit"
                );

                match shrink(rgb.as_raw(), rgb.width(), rgb.height(), (width, height), 3)
                    .and_then(|raw| image::RgbImage::from_raw(width, height, raw))
                {
                    Some(small) => image::DynamicImage::ImageRgb8(small),
                    None => image::DynamicImage::ImageRgb8(rgb),
                }
            }
            None => image::DynamicImage::ImageRgb8(rgb),
        },
        other => other,
    };

    match picture {
        image::DynamicImage::ImageRgb8(rgb)
            if rgb.width().max(rgb.height()) <= MAX_TEXTURE_DIMENSION =>
        {
            let size = [rgb.width() as usize, rgb.height() as usize];

            let pixels: Vec<egui::Color32> = rgb
                .as_raw()
                .par_chunks_exact(3)
                .map(|channels| egui::Color32::from_rgb(channels[0], channels[1], channels[2]))
                .collect();

            ColorImage::new(size, pixels)
        }
        other => color_image_from_rgba(other.into_rgba8()),
    }
}

/// Work out the real format from the file's first bytes, not its extension,
/// so a PNG that happens to be named ".jpg" still opens.
pub(crate) fn sniff_format(path: &Path) -> Result<image::ImageFormat, BoxError> {
    image::ImageReader::open(path)?
        .with_guessed_format()?
        .format()
        .ok_or_else(|| BoxError::from("Unrecognised image format"))
}

pub(crate) fn animation_frames(frames: image::Frames<'_>) -> Result<Vec<AnimationFrame>, BoxError> {
    // Decoding the frames is sequential; turning them into pixels is not.
    let mut decoded = Vec::new();
    let mut bytes = 0u64;

    for frame in frames {
        let frame = match frame {
            Ok(frame) => frame,
            // Cut short (a download that broke off): show the part that is there.
            Err(error) if !decoded.is_empty() => {
                tracing::warn!(error = %error, frames = decoded.len(), "The animation breaks off");
                break;
            }
            Err(error) => return Err(error.into()),
        };

        bytes += frame.buffer().as_raw().len() as u64;
        decoded.push(frame);

        if bytes >= MAX_ANIMATION_BYTES {
            tracing::warn!(frames = decoded.len(), "Very long animation: showing its first part");
            break;
        }
    }

    Ok(decoded
        .into_par_iter()
        .map(|frame| {
            let delay = frame.delay().numer_denom_ms();
            let delay = Duration::from_millis((delay.0 as u64 / delay.1.max(1) as u64).max(10));

            AnimationFrame {
                image: Arc::new(color_image_from_rgba(frame.into_buffer())),
                delay,
            }
        })
        .collect())
}

pub(crate) fn still_frame(path: &Path) -> Result<Vec<AnimationFrame>, BoxError> {
    // Honour the EXIF orientation so phone photos show upright.
    let mut decoder = open_picture(path)?.into_decoder()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = image::DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);

    Ok(vec![AnimationFrame {
        image: Arc::new(color_image_from_picture(picture)),
        delay: Duration::from_secs(1),
    }])
}

// ---------------------------------------------------------------------------
// SVG
// ---------------------------------------------------------------------------

/// SVG and SVGZ are drawings, not pixels: they're drawn once when opened,
/// with the longest side at least this big, so zooming in stays sharp...
const SVG_MIN_SIDE: f32 = 2048.0;
/// ...and at most this big.
const SVG_MAX_SIDE: f32 = 4096.0;

pub(crate) fn is_svg(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("svg") || e.eq_ignore_ascii_case("svgz"))
}

/// The system's fonts, for text in SVGs (read once; it takes a moment).
fn svg_fonts() -> Arc<resvg::usvg::fontdb::Database> {
    static FONTS: std::sync::OnceLock<Arc<resvg::usvg::fontdb::Database>> = std::sync::OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut db = resvg::usvg::fontdb::Database::new();
            db.load_system_fonts();
            Arc::new(db)
        })
        .clone()
}

/// Draws an SVG (or gzipped SVGZ) to pixels: unpremultiplied RGBA, width, height.
pub(crate) fn render_svg(path: &Path, max_side: Option<f32>) -> Result<image::RgbaImage, BoxError> {
    let data = std::fs::read(path)?;
    let options = resvg::usvg::Options {
        resources_dir: path.parent().map(Path::to_path_buf),
        fontdb: svg_fonts(),
        ..Default::default()
    };
    let tree = resvg::usvg::Tree::from_data(&data, &options)?;
    let size = tree.size();
    let longest = size.width().max(size.height()).max(1.0);
    let target = match max_side {
        Some(max) => longest.min(max),
        None => longest.clamp(SVG_MIN_SIDE, SVG_MAX_SIDE),
    };
    let scale = target / longest;
    let width = ((size.width() * scale).round() as u32).max(1);
    let height = ((size.height() * scale).round() as u32).max(1);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height).ok_or("The SVG has no size")?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());

    // tiny-skia keeps premultiplied pixels; the image crate wants them straight.
    let mut rgba = pixmap.take();
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a > 0 && a < 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    image::RgbaImage::from_raw(width, height, rgba).ok_or_else(|| "Couldn't draw the SVG".into())
}

pub(crate) fn decode_frames(path: &Path) -> Result<DecodedImage, BoxError> {
    tracing::debug!(path = %path.display(), "Decoding image");

    // Before reading: a change during the decoding then counts as a change.
    let stamp = FileStamp::of(path);

    if is_svg(path) {
        let picture = image::DynamicImage::ImageRgba8(render_svg(path, None)?);
        let image = color_image_from_picture(picture);
        let bytes = image.size[0] * image.size[1] * 4;
        return Ok(DecodedImage {
            frames: vec![AnimationFrame { image: Arc::new(image), delay: Duration::from_secs(1) }],
            bytes,
            stamp,
        });
    }

    // A damaged header can claim any size; the animation decoders would reserve memory for it without asking.
    check_size(path)?;

    let frames = match sniff_format(path)? {
        image::ImageFormat::Gif => {
            let decoder = image::codecs::gif::GifDecoder::new(BufReader::new(File::open(path)?))?;
            animation_frames(decoder.into_frames())?
        }
        image::ImageFormat::Png => {
            let decoder = image::codecs::png::PngDecoder::new(BufReader::new(File::open(path)?))?;

            // Animated PNG (APNG) plays like a GIF; plain PNG is a still.
            if decoder.is_apng()? {
                animation_frames(decoder.apng()?.into_frames())?
            } else {
                still_frame(path)?
            }
        }
        image::ImageFormat::WebP => {
            let decoder =
                image::codecs::webp::WebPDecoder::new(BufReader::new(File::open(path)?))?;

            if decoder.has_animation() {
                animation_frames(decoder.into_frames())?
            } else {
                still_frame(path)?
            }
        }
        _ => still_frame(path)?,
    };

    if frames.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Image contains no frames",
        )
        .into());
    }

    let bytes = frames
        .iter()
        .map(|frame| frame.image.size[0] * frame.image.size[1] * 4)
        .sum();

    tracing::debug!(
        path = %path.display(),
        frame_count = frames.len(),
        "Image decoded"
    );

    Ok(DecodedImage { frames, bytes, stamp })
}

pub(crate) fn load_oriented(path: &Path) -> Result<image::DynamicImage, BoxError> {
    if is_svg(path) {
        return Ok(image::DynamicImage::ImageRgba8(render_svg(path, Some(1024.0))?));
    }
    let mut decoder = open_picture(path)?.into_decoder()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = image::DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);

    Ok(picture)
}

#[cfg(test)]
mod huge_tests {
    use super::*;

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;

        for &b in bytes {
            crc ^= b as u32;

            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }

        !crc
    }

    #[test]
    fn huge_rgb_picture_fits_the_texture_limit() {
        let dir = std::env::temp_dir().join(format!("yuva-huge-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("big.png");
        // 12000 x 6000 RGB = 72 MP, over the image crate's default limit as RGBA.
        image::RgbImage::from_pixel(12000, 6000, image::Rgb([10, 120, 220])).save(&path).unwrap();

        let frames = still_frame(&path).unwrap();
        assert_eq!(frames[0].image.size, [8192, 4096]);
        assert_eq!(frames[0].image.pixels[0], egui::Color32::from_rgb(10, 120, 220));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn absurd_picture_is_refused_with_a_clear_message() {
        let dir = std::env::temp_dir().join(format!("yuva-absurd-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R'];
        png.extend_from_slice(&30000u32.to_be_bytes());
        png.extend_from_slice(&30000u32.to_be_bytes());
        png.extend_from_slice(&[8, 2, 0, 0, 0]);
        let crc = crc32(&png[12..]);
        png.extend_from_slice(&crc.to_be_bytes());

        for name in [b"IDAT", b"IEND"] {
            png.extend_from_slice(&0u32.to_be_bytes());
            png.extend_from_slice(name);
            png.extend_from_slice(&crc32(name).to_be_bytes());
        }

        let path = dir.join("absurd.png");
        fs::write(&path, &png).unwrap();

        let error = still_frame(&path).err().unwrap().to_string();
        assert!(error.contains("too large") && error.contains("30000 x 30000"), "{error}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// `YUVA_HUGE=/path/to/huge.png cargo test time_huge -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn time_huge() {
        let path = PathBuf::from(std::env::var("YUVA_HUGE").unwrap());
        let started = Instant::now();
        let frames = still_frame(&path).unwrap();
        println!("{:?} -> {:?} in {:?}", path, frames[0].image.size, started.elapsed());
    }
}

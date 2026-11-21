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

/// Converting millions of pixels is spread over all cores.
pub(crate) fn color_image_from_rgba(mut buffer: image::RgbaImage) -> ColorImage {
    let original_width = buffer.width();
    let original_height = buffer.height();

    let longest_dimension = original_width.max(original_height);
    if longest_dimension > MAX_TEXTURE_DIMENSION {
        let scale = MAX_TEXTURE_DIMENSION as f64 / longest_dimension as f64;
        let width = ((original_width as f64 * scale).round() as u32).max(1);
        let height = ((original_height as f64 * scale).round() as u32).max(1);

        tracing::warn!(
            original_width,
            original_height,
            display_width = width,
            display_height = height,
            "Downscaling image to fit GPU texture limit"
        );

        // Triangle is much faster than Lanczos3 on huge images and still
        // averages properly when downscaling.
        buffer = image::imageops::resize(
            &buffer,
            width,
            height,
            image::imageops::FilterType::Triangle,
        );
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
    let frames = frames.collect_frames()?;

    Ok(frames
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
    let mut decoder = image::ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = image::DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);

    Ok(vec![AnimationFrame {
        image: Arc::new(color_image_from_picture(picture)),
        delay: Duration::from_secs(1),
    }])
}

pub(crate) fn decode_frames(path: &Path) -> Result<DecodedImage, BoxError> {
    tracing::debug!(path = %path.display(), "Decoding image");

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

    Ok(DecodedImage { frames, bytes })
}

pub(crate) fn load_oriented(path: &Path) -> Result<image::DynamicImage, BoxError> {
    let mut decoder = image::ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = image::DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);

    Ok(picture)
}

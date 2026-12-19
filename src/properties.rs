//! The Properties window: reading and describing a file.

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// Properties
// ---------------------------------------------------------------------------

pub(crate) struct FileProperties {
    pub(crate) path: PathBuf,
    pub(crate) size_bytes: Option<u64>,
    pub(crate) format: Option<String>,
    pub(crate) dimensions: Option<(u32, u32)>,
    pub(crate) color: Option<String>,
    pub(crate) orientation: Option<String>,
    pub(crate) animation: Option<String>,
    pub(crate) modified: Option<String>,
    pub(crate) created: Option<String>,
    pub(crate) read_only: bool,
    pub(crate) error: Option<String>,
}

pub(crate) fn describe_format(format: image::ImageFormat, path: &Path) -> String {
    let name = match format {
        image::ImageFormat::Png => "PNG".to_owned(),
        image::ImageFormat::Jpeg => "JPEG".to_owned(),
        image::ImageFormat::Gif => "GIF".to_owned(),
        image::ImageFormat::WebP => "WebP".to_owned(),
        image::ImageFormat::Bmp => "BMP".to_owned(),
        image::ImageFormat::Tiff => "TIFF".to_owned(),
        image::ImageFormat::Ico => "ICO".to_owned(),
        image::ImageFormat::Tga => "TGA".to_owned(),
        image::ImageFormat::Qoi => "QOI".to_owned(),
        other => format!("{other:?}"),
    };

    let by_extension = path
        .extension()
        .and_then(image::ImageFormat::from_extension);

    match by_extension {
        Some(from_name) if from_name != format => {
            format!("{name} (the file extension says otherwise)")
        }
        _ => name,
    }
}

pub(crate) fn animation_summary(image: &DecodedImage) -> Option<String> {
    if image.frames.len() < 2 {
        return None;
    }

    let total: Duration = image.frames.iter().map(|frame| frame.delay).sum();

    Some(format!(
        "Animated, {} frames, {:.1} s per loop",
        image.frames.len(),
        total.as_secs_f64()
    ))
}

/// Reads only headers and file metadata, so it is quick even for big images.
pub(crate) fn read_properties(path: &Path, animation: Option<String>) -> FileProperties {
    let metadata = fs::metadata(path).ok();

    let mut properties = FileProperties {
        path: path.to_path_buf(),
        size_bytes: metadata.as_ref().map(|data| data.len()),
        format: None,
        dimensions: None,
        color: None,
        orientation: None,
        animation,
        modified: metadata
            .as_ref()
            .and_then(|data| data.modified().ok())
            .map(format_time),
        created: metadata
            .as_ref()
            .and_then(|data| data.created().ok())
            .map(format_time),
        read_only: metadata
            .as_ref()
            .is_some_and(|data| data.permissions().readonly()),
        error: None,
    };

    if video::is_video_path(path) {
        properties.format = Some(format!("{} video", format_label(path)));
        return properties;
    }

    match image::ImageReader::open(path).and_then(|reader| reader.with_guessed_format()) {
        Ok(reader) => {
            properties.format = reader.format().map(|format| describe_format(format, path));

            match reader.into_decoder() {
                Ok(mut decoder) => {
                    properties.dimensions = Some(decoder.dimensions());

                    let color = decoder.color_type();
                    properties.color = Some(format!(
                        "{}-bit {}{}",
                        color.bits_per_pixel(),
                        if color.has_color() { "color" } else { "grayscale" },
                        if color.has_alpha() { " with transparency" } else { "" }
                    ));

                    if let Ok(orientation) = decoder.orientation() {
                        if !matches!(orientation, Orientation::NoTransforms) {
                            properties.orientation =
                                Some(format!("EXIF orientation {}", orientation.to_exif()));
                        }
                    }
                }
                Err(error) => properties.error = Some(error.to_string()),
            }
        }
        Err(error) => properties.error = Some(error.to_string()),
    }

    properties
}

pub(crate) fn properties_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.strong(label);
    ui.label(value);
    ui.end_row();
}

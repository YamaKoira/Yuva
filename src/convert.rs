//! Converting files (native for stills, ffmpeg for the rest).

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// Converting files
// ---------------------------------------------------------------------------

pub(crate) const CONVERT_STILL: &[(&str, &str)] = &[
    ("png", "PNG"),
    ("jpg", "JPG"),
    ("webp", "WebP (lossless)"),
    ("bmp", "BMP"),
    ("gif", "GIF"),
    ("tiff", "TIFF"),
];

pub(crate) const CONVERT_ANIMATED: &[(&str, &str)] = &[
    ("gif", "GIF"),
    ("webp", "WebP (animated)"),
    ("mp4", "MP4"),
    ("webm", "WebM"),
    ("png", "PNG (first frame)"),
    ("jpg", "JPG (first frame)"),
];

pub(crate) const CONVERT_VIDEO: &[(&str, &str)] = &[
    ("mp4", "MP4 (H.264)"),
    ("webm", "WebM (VP9)"),
    ("mkv", "MKV (no re-encode)"),
    ("gif", "GIF"),
    ("webp", "WebP (animated)"),
    ("png", "PNG (current frame)"),
    ("jpg", "JPG (current frame)"),
];

pub(crate) fn convert_targets(kind: MediaKind) -> &'static [(&'static str, &'static str)] {
    match kind {
        MediaKind::Still => CONVERT_STILL,
        MediaKind::Animated => CONVERT_ANIMATED,
        MediaKind::Video => CONVERT_VIDEO,
    }
}

pub(crate) fn normalise_extension(extension: &str) -> String {
    match extension.to_ascii_lowercase().as_str() {
        "jpeg" | "jpe" | "jfif" => "jpg".to_owned(),
        "tif" => "tiff".to_owned(),
        other => other.to_owned(),
    }
}

/// Stills are converted by Yuva itself; anything involving moving pictures
/// needs ffmpeg.
pub(crate) fn needs_ffmpeg(kind: MediaKind, extension: &str) -> bool {
    match kind {
        MediaKind::Still => false,
        MediaKind::Animated => matches!(extension, "gif" | "webp" | "mp4" | "webm"),
        MediaKind::Video => true,
    }
}

/// The error a cancelled job ends with (the same word Yut uses).
pub(crate) const CANCELLED: &str = "Cancelled";

pub(crate) fn find_ffmpeg(configured: &str) -> String {
    let configured = configured.trim();

    if !configured.is_empty() {
        return configured.to_owned();
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(folder) = exe.parent() {
            let local = folder.join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });

            if local.exists() {
                return local.to_string_lossy().into_owned();
            }
        }
    }

    "ffmpeg".to_owned()
}

/// `photo.jpg` -> `photo.png`, or `photo (2).png` if that already exists. The name is taken at once.
pub(crate) fn claim_output_path(source: &Path, extension: &str) -> std::io::Result<PathBuf> {
    let folder = source.parent().unwrap_or(Path::new("."));
    let stem = source
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "converted".to_owned());

    claim_name((1..).map(|counter| {
        folder.join(match counter {
            1 => format!("{stem}.{extension}"),
            _ => format!("{stem} ({counter}).{extension}"),
        })
    }))
}

/// The picture's colour profile, if it still fits the pixels once they are saved as RGB (a CMYK photo's
/// doesn't). Without it, photos from phones and good cameras come out duller.
pub(crate) fn rgb_profile(source: &Path) -> Option<Vec<u8>> {
    if is_svg(source) {
        return None;
    }

    let mut decoder = open_picture(source).ok()?.into_decoder().ok()?;
    if !decoder.color_type().has_color() {
        return None;
    }

    // Bytes 16-19 of a profile name the colours it is for.
    decoder.icc_profile().ok().flatten().filter(|profile| profile.get(16..20) == Some(b"RGB "))
}

/// JPEG has no transparency: blend onto white instead of letting it go black.
pub(crate) fn flatten_on_white(picture: &image::DynamicImage) -> image::DynamicImage {
    if !picture.color().has_alpha() {
        return image::DynamicImage::ImageRgb8(picture.to_rgb8());
    }

    let rgba = picture.to_rgba8();
    let mut flat = image::RgbImage::new(rgba.width(), rgba.height());

    for (x, y, pixel) in rgba.enumerate_pixels() {
        let alpha = pixel[3] as u32;
        let blend = |channel: u8| ((channel as u32 * alpha + 255 * (255 - alpha)) / 255) as u8;

        flat.put_pixel(
            x,
            y,
            image::Rgb([blend(pixel[0]), blend(pixel[1]), blend(pixel[2])]),
        );
    }

    image::DynamicImage::ImageRgb8(flat)
}

pub(crate) fn convert_still_native(source: &Path, output: &Path, extension: &str) -> Result<(), BoxError> {
    use image::ImageEncoder;

    let picture = load_oriented(source)?;

    match extension {
        "jpg" => {
            let flat = flatten_on_white(&picture);
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
                std::io::BufWriter::new(File::create(output)?),
                92,
            );
            if let Some(profile) = rgb_profile(source) {
                let _ = encoder.set_icc_profile(profile);
            }
            flat.write_with_encoder(encoder)?;
        }
        "png" => {
            let mut encoder = image::codecs::png::PngEncoder::new(std::io::BufWriter::new(File::create(output)?));
            if let Some(profile) = rgb_profile(source) {
                let _ = encoder.set_icc_profile(profile);
            }
            picture.write_with_encoder(encoder)?;
        }
        "tiff" => picture.save_with_format(output, image::ImageFormat::Tiff)?,
        "webp" | "bmp" | "gif" => {
            // These encoders want plain 8-bit RGBA.
            let plain = image::DynamicImage::ImageRgba8(picture.to_rgba8());
            let format = match extension {
                "webp" => image::ImageFormat::WebP,
                "bmp" => image::ImageFormat::Bmp,
                _ => image::ImageFormat::Gif,
            };
            plain.save_with_format(output, format)?;
        }
        other => return Err(format!("Cannot convert to {other}").into()),
    }

    Ok(())
}

pub(crate) fn run_ffmpeg(
    ffmpeg: &str,
    input: &Path,
    output: &Path,
    kind: MediaKind,
    extension: &str,
    position: f64,
    duration: Option<f64>,
    progress: Option<&AtomicU32>,
    cancel: &yut::Cancel,
) -> Result<(), String> {
    use std::io::{BufRead, Read};

    if cancel.is_cancelled() {
        return Err(CANCELLED.to_owned());
    }
    use std::process::Stdio;

    let mut command = std::process::Command::new(ffmpeg);
    // `-progress pipe:1` makes ffmpeg report how far it has got on stdout.
    command.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-nostats",
        "-progress",
        "pipe:1",
        // Over the empty file that holds the name (see claim_output_path).
        "-y",
    ]);

    // Grabbing a frame: jump to the playback position before opening.
    if kind == MediaKind::Video && matches!(extension, "png" | "jpg") {
        command.arg("-ss").arg(format!("{position:.3}"));
    }

    command.arg("-i").arg(input);

    let options: &[&str] = match extension {
        "mp4" => &[
            "-map", "0:v:0", "-map", "0:a?", "-c:v", "libx264", "-preset", "medium", "-crf",
            "20", "-pix_fmt", "yuv420p", "-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2", "-c:a",
            "aac", "-b:a", "160k", "-movflags", "+faststart",
        ],
        "webm" => &[
            "-map", "0:v:0", "-map", "0:a?", "-c:v", "libvpx-vp9", "-crf", "32", "-b:v", "0",
            "-c:a", "libopus", "-b:a", "128k",
        ],
        "mkv" => &["-map", "0", "-c", "copy"],
        "gif" => &[
            "-vf",
            "fps=15,scale='min(iw,640)':-1:flags=lanczos,split[s0][s1];[s0]palettegen[p];[s1][p]paletteuse",
            "-loop", "0",
        ],
        "webp" => &[
            "-vf", "fps=15,scale='min(iw,720)':-1:flags=lanczos", "-c:v", "libwebp",
            "-lossless", "0", "-q:v", "70", "-loop", "0", "-an",
        ],
        // `-update 1`: the name is the name, not a pattern ("100%d.png" would become "1001.png").
        "png" => &["-frames:v", "1", "-update", "1"],
        "jpg" => &["-frames:v", "1", "-update", "1", "-q:v", "2"],
        other => return Err(format!("Cannot convert to {other}")),
    };

    command.args(options);
    command.arg(output);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console window flashing up.
        command.creation_flags(0x0800_0000);
    }

    command.stdin(Stdio::null());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());

    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "ffmpeg not found".to_owned()
        } else {
            error.to_string()
        }
    })?;

    // Errors are read on a side thread so a full pipe can never stall ffmpeg.
    let mut stderr_pipe = child.stderr.take();
    let stderr_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();

        if let Some(pipe) = stderr_pipe.as_mut() {
            let _ = pipe.read_to_end(&mut bytes);
        }

        bytes
    });

    // ffmpeg reports its progress about twice a second, so a cancel is noticed
    // at the next line at the latest; killing it closes the pipe and ends the loop.
    let mut killed = false;

    if let Some(stdout) = child.stdout.take() {
        for line in std::io::BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };

            if !killed && cancel.is_cancelled() {
                killed = true;
                let _ = child.kill();
                continue;
            }

            let (Some(value), Some(total), Some(progress)) =
                (line.strip_prefix("out_time_us="), duration, progress)
            else {
                continue;
            };

            if let Ok(micros) = value.trim().parse::<i64>() {
                if micros > 0 {
                    let fraction = (micros as f64 / 1_000_000.0 / total).clamp(0.0, 1.0);
                    progress.store((fraction * 1000.0) as u32, Ordering::Relaxed);
                }
            }
        }
    }

    let status = child.wait().map_err(|error| error.to_string())?;
    let stderr_bytes = stderr_reader.join().unwrap_or_default();

    if killed || cancel.is_cancelled() {
        return Err(CANCELLED.to_owned());
    }

    if status.success() {
        Ok(())
    } else {
        let text = String::from_utf8_lossy(&stderr_bytes);
        let tail: String = text.chars().rev().take(400).collect::<Vec<_>>().into_iter().rev().collect();
        Err(format!("ffmpeg failed: {}", tail.trim()))
    }
}

pub(crate) fn run_conversion(
    source: &Path,
    kind: MediaKind,
    extension: &str,
    position: f64,
    ffmpeg: &str,
    duration: Option<f64>,
    progress: Option<&AtomicU32>,
    cancel: &yut::Cancel,
) -> Result<PathBuf, String> {
    if cancel.is_cancelled() {
        return Err(CANCELLED.to_owned());
    }

    let output = claim_output_path(source, extension).map_err(|error| error.to_string())?;

    let result = if needs_ffmpeg(kind, extension) {
        run_ffmpeg(
            ffmpeg, source, &output, kind, extension, position, duration, progress, cancel,
        )
    } else {
        convert_still_native(source, &output, extension).map_err(|error| error.to_string())
    };

    match result {
        Ok(()) => Ok(output),
        Err(error) => {
            let _ = fs::remove_file(&output);
            Err(error)
        }
    }
}

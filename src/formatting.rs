//! Small text-formatting helpers (sizes, times, file names).

#[allow(unused_imports)]
use super::*;

pub(crate) fn group_digits(number: u64) -> String {
    let digits = number.to_string();
    let mut grouped = String::new();

    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            grouped.push(' ');
        }
        grouped.push(digit);
    }

    grouped
}

pub(crate) fn human_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }

    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];

    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;

    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    format!("{value:.2} {} ({} bytes)", UNITS[unit], group_digits(bytes))
}

pub(crate) fn format_time(time: std::time::SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(time)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

/// "Yuva - photo.jpg", with long names shortened to "very long na...".
pub(crate) fn window_title(path: Option<&Path>, position: Option<(usize, usize)>) -> String {
    let Some(path) = path else {
        return "Yuva".to_owned();
    };

    let name = file_name(path);

    let shown = if name.chars().count() > MAX_TITLE_NAME_CHARS {
        let kept: String = name.chars().take(MAX_TITLE_NAME_CHARS - 3).collect();
        format!("{kept}...")
    } else {
        name
    };

    let shown = format!("{}{shown}", title_folder(path));

    match position {
        Some((index, total)) => format!("Yuva - {index} / {total} - {shown}"),
        None => format!("Yuva - {shown}"),
    }
}

/// The folder part of the title: the whole path when it is short, otherwise
/// ".../yama/Documents/GitHub/" (the last three folders). Empty when the path
/// has no folder. Ends with a separator so the file name can follow directly.
pub(crate) fn title_folder(path: &Path) -> String {
    use std::path::{Component, MAIN_SEPARATOR};

    let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) else {
        return String::new();
    };

    let names: Vec<String> = parent
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();

    if names.len() > 3 {
        let tail = names[names.len() - 3..].join(&MAIN_SEPARATOR.to_string());
        return format!("...{MAIN_SEPARATOR}{tail}{MAIN_SEPARATOR}");
    }

    let text = parent.to_string_lossy();
    let trimmed = text.trim_end_matches(['/', '\\']);

    format!("{trimmed}{MAIN_SEPARATOR}")
}

/// "Yuva - Gallery - .../yama/Documents/GitHub/"
pub(crate) fn gallery_title(dir: &Path) -> String {
    format!("Yuva - Gallery - {}", title_folder(&dir.join("_")))
}

pub(crate) fn format_clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (hours, minutes, secs) = (total / 3600, (total / 60) % 60, total % 60);

    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

pub(crate) fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Size without the exact byte count, for a quick look ("2.4 MB").
pub(crate) fn short_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// What a file really is, from its first bytes ("PNG", "WebP", "MP4"...), whatever its extension says. None: not
/// recognised.
pub(crate) fn real_format(path: &std::path::Path) -> Option<&'static str> {
    use std::io::Read;
    let mut head = [0u8; 64];
    let n = std::fs::File::open(path).and_then(|mut f| f.read(&mut head)).ok()?;
    format_of(&head[..n])
}

fn format_of(b: &[u8]) -> Option<&'static str> {
    let at = |i: usize, s: &[u8]| b.len() >= i + s.len() && &b[i..i + s.len()] == s;
    let has = |s: &[u8]| b.windows(s.len()).any(|w| w == s);
    Some(if at(0, b"\x89PNG") {
        if has(b"acTL") { "APNG" } else { "PNG" }
    } else if at(0, b"\xFF\xD8\xFF") {
        "JPEG"
    } else if at(0, b"GIF8") {
        "GIF"
    } else if at(0, b"RIFF") && at(8, b"WEBP") {
        "WebP"
    } else if at(0, b"RIFF") && at(8, b"AVI ") {
        "AVI"
    } else if at(0, b"RIFF") && at(8, b"WAVE") {
        "WAV"
    } else if at(0, b"BM") {
        "BMP"
    } else if at(0, b"II*\0") || at(0, b"MM\0*") {
        "TIFF"
    } else if at(0, b"\0\0\x01\0") {
        "ICO"
    } else if at(0, b"qoif") {
        "QOI"
    } else if at(4, b"ftyp") {
        let brand = b.get(8..12)?;
        match brand {
            b"avif" | b"avis" => "AVIF",
            b"heic" | b"heix" | b"mif1" | b"msf1" => "HEIC",
            b"qt  " => "MOV",
            b"M4A " | b"M4B " => "M4A",
            b"3gp4" | b"3gp5" | b"3g2a" => "3GP",
            _ => "MP4",
        }
    } else if at(0, b"\x1A\x45\xDF\xA3") {
        if has(b"webm") { "WebM" } else { "MKV" }
    } else if at(0, b"FLV") {
        "FLV"
    } else if at(0, b"OggS") {
        "OGG"
    } else if at(0, b"fLaC") {
        "FLAC"
    } else if at(0, b"ID3") || (b.len() > 1 && b[0] == 0xFF && b[1] & 0xE0 == 0xE0) {
        "MP3"
    } else if at(0, b"\x30\x26\xB2\x75") {
        "WMV"
    } else if at(0, b"\0\0\x01\xBA") {
        "MPEG"
    } else {
        return None;
    })
}

/// The format name for the size pill and Properties: what the file really is, with its extension added when that
/// says something else ("WebP (.png)"), so a file needing a rename or conversion stands out. Unknown: the extension.
pub(crate) fn format_label(path: &std::path::Path) -> String {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    match real_format(path) {
        Some(real) => {
            let same = match real {
                "JPEG" => matches!(ext.as_str(), "jpg" | "jpeg" | "jpe" | "jfif"),
                "TIFF" => matches!(ext.as_str(), "tif" | "tiff"),
                "APNG" => matches!(ext.as_str(), "png" | "apng"),
                "MP4" => matches!(ext.as_str(), "mp4" | "m4v"),
                "HEIC" => matches!(ext.as_str(), "heic" | "heif"),
                "MPEG" => matches!(ext.as_str(), "mpg" | "mpeg" | "ts" | "m2ts" | "mts"),
                "OGG" => matches!(ext.as_str(), "ogg" | "ogv" | "oga" | "opus"),
                "M4A" => matches!(ext.as_str(), "m4a" | "m4b"),
                other => ext == other.to_lowercase(),
            };
            if same || ext.is_empty() { real.to_owned() } else { format!("{real} (.{ext})") }
        }
        None if ext.is_empty() => "?".to_owned(),
        None => ext.to_uppercase(),
    }
}

#[cfg(test)]
mod format_tests {
    use super::*;

    #[test]
    fn sniffs() {
        assert_eq!(format_of(b"\x89PNG\r\n\x1a\n...."), Some("PNG"));
        assert_eq!(format_of(b"RIFF\0\0\0\0WEBPVP8 "), Some("WebP"));
        assert_eq!(format_of(b"\0\0\0\x20ftypisom\0\0\x02\0"), Some("MP4"));
        assert_eq!(format_of(b"\x1A\x45\xDF\xA3\x01\0\0\0\0\0\0\x1fB\x82\x84webm"), Some("WebM"));
        assert_eq!(format_of(b"hello"), None);
        assert_eq!(short_size(2_516_582), "2.4 MB");
        assert_eq!(short_size(500), "500 bytes");
    }
}

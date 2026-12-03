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

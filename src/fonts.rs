//! Fallback fonts from the system, so file names with Japanese, Chinese or
//! Korean text, fullwidth characters (Twitter saves `https：／／t.co／...`) or
//! symbols show up instead of empty boxes ("tofu"). egui's built-in font only
//! covers Latin, Greek, Cyrillic and some emoji.
//!
//! The fonts are big (tens of MB), so they are read on a background thread and
//! switched in a moment after start; startup isn't slowed down.

#[allow(unused_imports)]
use super::*;

/// (file, index in a .ttc collection). Within a group, the first one found wins.
type Candidate = (&'static str, u32);

#[cfg(windows)]
fn groups() -> Vec<Vec<Candidate>> {
    vec![
        // Japanese, and the fullwidth forms
        vec![("YuGothM.ttc", 0), ("meiryo.ttc", 0), ("msgothic.ttc", 0)],
        // Chinese
        vec![("msyh.ttc", 0), ("simsun.ttc", 0)],
        // Korean
        vec![("malgun.ttf", 0), ("gulim.ttc", 0)],
        // Symbols and arrows
        vec![("seguisym.ttf", 0)],
    ]
}

#[cfg(not(windows))]
fn groups() -> Vec<Vec<Candidate>> {
    vec![vec![
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
        ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 0),
        ("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc", 0),
        ("/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf", 0),
    ]]
}

fn font_folder() -> PathBuf {
    #[cfg(windows)]
    {
        let windows = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
        PathBuf::from(windows).join("Fonts")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/")
    }
}

/// Start loading the fallback fonts; they take effect when ready.
pub(crate) fn install_fallback_fonts(ctx: &egui::Context) {
    let ctx = ctx.clone();

    std::thread::spawn(move || {
        let started = Instant::now();
        let folder = font_folder();
        let mut fonts = egui::FontDefinitions::default();
        let mut added = Vec::new();

        for group in groups() {
            for (file, index) in group {
                let path = folder.join(file);
                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };

                let name = format!("system-{file}");
                let mut data = egui::FontData::from_owned(bytes);
                data.index = index;
                fonts.font_data.insert(name.clone(), Arc::new(data));

                // After egui's own fonts: they still draw everything they can.
                for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                    fonts.families.entry(family).or_default().push(name.clone());
                }

                added.push(file);
                break;
            }
        }

        tracing::info!(
            fonts = ?added,
            ms = started.elapsed().as_millis() as u64,
            "Fallback fonts loaded"
        );

        if !added.is_empty() {
            ctx.set_fonts(fonts);
            ctx.request_repaint();
        }
    });
}

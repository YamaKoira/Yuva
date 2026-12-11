//! Fallback fonts from the system, so file names with Japanese, Chinese or
//! Korean text, fullwidth characters (Twitter saves `https：／／t.co／...`) or
//! symbols show up instead of empty boxes ("tofu"). egui's built-in font only
//! covers Latin, Greek, Cyrillic and some emoji.
//!
//! The fonts are big (tens of MB), so they are read on a background thread and
//! switched in a moment after start; startup isn't slowed down.
//!
//! egui centres a fallback font in the line instead of putting it on the same
//! baseline, so a font shaped differently (Yu Gothic next to egui's own) sits
//! too high or too low: a fullwidth `：` floats above the text. Each fallback
//! font is moved by exactly the difference, worked out from the font files.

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

        // The font everything else is lined up with.
        let main = fonts
            .families
            .get(&egui::FontFamily::Proportional)
            .and_then(|family| family.first())
            .and_then(|name| fonts.font_data.get(name))
            .map(Arc::clone);

        for group in groups() {
            for (file, index) in group {
                let path = folder.join(file);
                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };

                let name = format!("system-{file}");
                let shift = main
                    .as_ref()
                    .and_then(|main| baseline_shift(&main.font, main.index, &bytes, index))
                    .unwrap_or(0.0);
                let mut data = egui::FontData::from_owned(bytes);
                data.index = index;
                data.tweak.y_offset_factor = shift;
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

/// A font's ascent and line height, as egui 0.36 sizes fonts (by the em).
fn shape(data: &[u8], index: u32) -> Option<(f32, f32)> {
    let face = ttf_parser::Face::parse(data, index).ok()?;
    let em = face.units_per_em() as f32;
    let (ascent, descent, gap) = (face.ascender() as f32, face.descender() as f32, face.line_gap() as f32);
    (em > 0.0).then(|| (ascent / em, (ascent - descent + gap) / em))
}

/// How far (in font sizes, down is positive) to move a fallback font so its
/// baseline sits on the main font's. egui puts a fallback glyph's baseline at
/// its own ascent plus half the difference in line heights; this undoes that.
pub(crate) fn baseline_shift(main: &[u8], main_index: u32, fallback: &[u8], index: u32) -> Option<f32> {
    let (main_ascent, main_height) = shape(main, main_index)?;
    let (ascent, height) = shape(fallback, index)?;
    Some((main_ascent - ascent) - 0.5 * (main_height - height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_font_needs_no_shift() {
        let fonts = egui::FontDefinitions::default();
        let main = fonts.font_data.values().next().unwrap();
        let shift = baseline_shift(&main.font, main.index, &main.font, main.index).unwrap();
        assert!(shift.abs() < 1e-6);
    }
}

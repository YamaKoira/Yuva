//! Drawing helpers: background, pills, arrows, icons, texture options.

#[allow(unused_imports)]
use super::*;

/// Pictures shown much smaller than they are look jagged if the GPU just
/// samples pixels. With mipmaps (pre-shrunk copies it blends between) they stay
/// smooth, at the cost of about a third more graphics memory per picture.
pub(crate) fn texture_options(smooth_downscaling: bool) -> egui::TextureOptions {
    if smooth_downscaling {
        egui::TextureOptions {
            mipmap_mode: Some(egui::TextureFilter::Linear),
            ..egui::TextureOptions::LINEAR
        }
    } else {
        egui::TextureOptions::LINEAR
    }
}

pub(crate) fn paint_background(painter: &egui::Painter, rect: Rect, settings: &Settings) {
    match settings.background_style {
        BackgroundStyle::Solid => {
            let color =
                parse_hex_color(&settings.background_hex).unwrap_or(egui::Color32::BLACK);
            painter.rect_filled(rect, 0.0, color);
        }
        BackgroundStyle::Checkerboard => {
            const TILE: f32 = 16.0;

            painter.rect_filled(rect, 0.0, egui::Color32::from_gray(0xF0));

            let dark = egui::Color32::from_gray(0xCC);
            let columns = (rect.width() / TILE).ceil() as i32;
            let rows = (rect.height() / TILE).ceil() as i32;

            for row in 0..rows {
                for column in 0..columns {
                    if (row + column) % 2 == 1 {
                        let tile = Rect::from_min_size(
                            rect.min + Vec2::new(column as f32 * TILE, row as f32 * TILE),
                            Vec2::splat(TILE),
                        )
                        .intersect(rect);

                        painter.rect_filled(tile, 0.0, dark);
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Painting helpers
// ---------------------------------------------------------------------------

pub(crate) fn window_icon() -> Option<egui::IconData> {
    let picture = image::load_from_memory_with_format(WINDOW_ICON_ICO, image::ImageFormat::Ico)
        .ok()?
        .into_rgba8();
    let (width, height) = picture.dimensions();

    Some(egui::IconData {
        rgba: picture.into_raw(),
        width,
        height,
    })
}

/// A status message in the style of the image counter and the seek strip: dark glass, flush with the window's left
/// edge, only the right-hand corners round. Long text (a long file name) wraps onto a second line and is cut with
/// "…" only after that, so the message never runs off the window.
pub(crate) fn paint_status(painter: &egui::Painter, left: f32, top: f32, max_width: f32, text: &str) -> Rect {
    paint_status_at(painter, left, top, false, max_width, text)
}

/// `paint_status` with its bottom edge at `y` (the folder view shows messages in its bottom-left corner).
pub(crate) fn paint_status_above(painter: &egui::Painter, left: f32, bottom: f32, max_width: f32, text: &str) -> Rect {
    paint_status_at(painter, left, bottom, true, max_width, text)
}

fn paint_status_at(painter: &egui::Painter, left: f32, y: f32, above: bool, max_width: f32, text: &str) -> Rect {
    let text_width = (max_width - 28.0).max(80.0);
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), FontId::proportional(15.0), egui::Color32::WHITE, text_width);
    job.wrap = egui::text::TextWrapping { max_width: text_width, max_rows: 2, break_anywhere: false, overflow_character: Some('…') };
    let galley = painter.layout_job(job);
    let height = (galley.size().y + 14.0).max(32.0);
    let top = if above { y - height } else { y };
    let rect = Rect::from_min_size(Pos2::new(left, top), Vec2::new(galley.size().x + 28.0, height));
    let corners = egui::CornerRadius { nw: 0, sw: 0, ne: 8, se: 8 };
    painter.rect_filled(rect, corners, egui::Color32::from_black_alpha(150));
    painter.galley(Pos2::new(rect.left() + 14.0, rect.center().y - galley.size().y / 2.0), galley, egui::Color32::WHITE);
    rect
}

/// A small red message (Follow Yile's "Not media") at `left`, `top`.
pub(crate) fn paint_error_pill(painter: &egui::Painter, left: f32, top: f32, text: &str) -> Rect {
    let galley = painter.layout_no_wrap(text.to_owned(), FontId::proportional(13.0), egui::Color32::WHITE);
    let rect = Rect::from_min_size(Pos2::new(left, top), Vec2::new(galley.size().x + 20.0, galley.size().y + 10.0));
    let corners = egui::CornerRadius { nw: 0, sw: 0, ne: 6, se: 6 };
    painter.rect_filled(rect, corners, egui::Color32::from_rgba_unmultiplied(175, 40, 40, 225));
    painter.galley(Pos2::new(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0), galley, egui::Color32::WHITE);
    rect
}

/// The folder view's toolbar buttons (Up, Refresh, Details / List / Icons, Image): one height and one look, the
/// same height as the path bar.
pub(crate) const TOOL_HEIGHT: f32 = 30.0;

pub(crate) fn tool_button_size(painter: &egui::Painter, text: &str) -> Vec2 {
    let galley = painter.layout_no_wrap(text.to_owned(), FontId::proportional(15.0), egui::Color32::WHITE);
    Vec2::new((galley.size().x + 24.0).max(TOOL_HEIGHT), TOOL_HEIGHT)
}

/// Paint a toolbar button in `rect`. `selected`: the active view; `enabled` false: greyed out.
pub(crate) fn paint_tool_button(ui: &egui::Ui, rect: Rect, text: &str, response: &egui::Response, selected: bool, enabled: bool) {
    let painter = ui.painter();
    let fill = if selected {
        egui::Color32::from_rgb(38, 79, 120)
    } else if enabled && (response.hovered() || response.has_focus()) {
        egui::Color32::from_gray(70)
    } else {
        egui::Color32::from_gray(48)
    };
    painter.rect_filled(rect, 5.0, fill);
    let color = if enabled { egui::Color32::WHITE } else { egui::Color32::from_gray(120) };
    painter.text(rect.center(), Align2::CENTER_CENTER, text, FontId::proportional(15.0), color);
}

/// A toolbar button placed by the layout.
pub(crate) fn tool_button(ui: &mut egui::Ui, text: &str, selected: bool, enabled: bool) -> egui::Response {
    let size = tool_button_size(ui.painter(), text);
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    paint_tool_button(ui, rect, text, &response, selected, enabled);
    response
}



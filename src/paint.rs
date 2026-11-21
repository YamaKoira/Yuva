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

pub(crate) fn load_embedded_png(ctx: &egui::Context, name: &str, bytes: &[u8]) -> Option<TextureHandle> {
    let picture = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    let size = [picture.width() as usize, picture.height() as usize];
    let color = ColorImage::from_rgba_unmultiplied(size, picture.as_raw());

    Some(ctx.load_texture(name, color, egui::TextureOptions::LINEAR))
}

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

pub(crate) fn measure_pill(painter: &egui::Painter, top_left: Pos2, text: &str) -> Rect {
    let galley = painter.layout_no_wrap(
        text.to_owned(),
        FontId::proportional(16.0),
        egui::Color32::WHITE,
    );

    Rect::from_min_size(top_left, galley.size() + Vec2::new(24.0, 14.0))
}

pub(crate) fn paint_pill(painter: &egui::Painter, top_left: Pos2, text: &str, fill: egui::Color32) -> Rect {
    let galley = painter.layout_no_wrap(
        text.to_owned(),
        FontId::proportional(16.0),
        egui::Color32::WHITE,
    );

    let rect = Rect::from_min_size(top_left, galley.size() + Vec2::new(24.0, 14.0));

    painter.rect_filled(rect, 5.0, fill);
    painter.galley(
        rect.center() - galley.size() / 2.0,
        galley,
        egui::Color32::WHITE,
    );

    rect
}

pub(crate) fn paint_arrow(
    painter: &egui::Painter,
    rect: Rect,
    texture: Option<egui::TextureId>,
    direction: f32,
    gray: u8,
) {
    painter.rect_filled(rect, 5.0, egui::Color32::from_gray(gray));

    if let Some(texture) = texture {
        let icon = Rect::from_center_size(rect.center(), Vec2::splat(rect.width() * 0.62));

        painter.image(
            texture,
            icon,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        return;
    }

    // Fallback if the embedded image could not be decoded.
    let center = rect.center();
    let tip = Pos2::new(center.x + direction * 8.0, center.y);
    let shaft_start = Pos2::new(center.x - direction * 8.0, center.y);
    let head_upper = Pos2::new(center.x - direction * 3.0, center.y - 6.0);
    let head_lower = Pos2::new(center.x - direction * 3.0, center.y + 6.0);

    let stroke = egui::Stroke::new(2.5, egui::Color32::WHITE);

    painter.line_segment([shaft_start, tip], stroke);
    painter.line_segment([head_upper, tip], stroke);
    painter.line_segment([head_lower, tip], stroke);
}

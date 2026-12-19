//! Things drawn over the picture: the image counter pill (top-left), the
//! previous / next areas on the sides, and the icon row of the right-click menu.

#[allow(unused_imports)]
use super::*;

/// Height of the counter pill (about the titlebar's).
const PILL_HEIGHT: f32 = 32.0;

/// How far past the pill's right and bottom edges the pointer still counts as on it.
const COUNTER_HOVER_MARGIN: f32 = 40.0;

/// How long the counter stays after each image change.
const COUNTER_FLASH: Duration = Duration::from_millis(1500);

/// The file size pill (bottom-left corner, shown while hovering there).
#[derive(Default)]
pub(crate) struct SizePill {
    /// The file the size was read for, and the size as shown ("12.4 MB").
    known: Option<(PathBuf, String)>,
    /// Wanted last frame (the size is read again each time it comes in).
    wanted: bool,
}

/// The image counter. Whether it's pinned lives in the settings (remembered).
#[derive(Default)]
pub(crate) struct CounterPill {
    /// Shown until then after an image change.
    flash_until: Option<Instant>,
    /// The image last counted, to notice a change.
    last_path: Option<PathBuf>,
    /// Showing last frame: the pointer on it keeps it (long enough to pin a flash).
    shown: bool,
}

impl Yuva {
    /// "36 / 8374" in the top-left corner at `top_left`. Returns where it is while it shows.
    pub(crate) fn show_counter_pill(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        top_left: Pos2,
        modal: bool,
    ) -> Option<Rect> {
        // Off, or the titlebar is locked (it shows the count itself then).
        if !self.counter_pill_active() {
            return None;
        }

        let Some((index, total)) = self.position else {
            return None;
        };

        // Flash after every image change.
        let now = Instant::now();
        if self.counter.last_path != self.title_path {
            if self.counter.last_path.is_some() {
                self.counter.flash_until = Some(now + COUNTER_FLASH);
            }
            self.counter.last_path = self.title_path.clone();
        }

        let flashing = match self.counter.flash_until {
            Some(until) if now < until => {
                ctx.request_repaint_after(until - now);
                true
            }
            _ => false,
        };

        // With Yuva's titlebar showing (over the picture, or locked in place).
        let bar_showing = !self.settings.system_titlebar
            && !ctx.input(|i| i.viewport().fullscreen == Some(true))
            && self.titlebar.revealed;

        let text = format!("{index} / {total}");
        let font = FontId::proportional(16.0);
        let painter = ui.painter().clone();
        let galley = painter.layout_no_wrap(text, font, egui::Color32::WHITE);
        let pin_width = 30.0;
        let rect = Rect::from_min_size(top_left, Vec2::new(14.0 + galley.size().x + 6.0 + pin_width, PILL_HEIGHT));

        // The pill's corner, with a generous margin: the pointer there shows it, and
        // it doesn't vanish the moment the pointer slips off its edge on the way to the pin.
        let hover_zone = Rect::from_min_max(rect.min, rect.max + Vec2::new(COUNTER_HOVER_MARGIN, COUNTER_HOVER_MARGIN));
        let hovered = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| hover_zone.contains(p));
        // Hovering the corner brings the counter in on its own (without the titlebar).
        let wanted = self.settings.counter_pinned || bar_showing || flashing || hovered;
        let time = if wanted { 0.12 } else { 0.2 };
        let opacity = ctx.animate_value_with_time(egui::Id::new("yuva-counter-pill"), wanted as u8 as f32, time);

        self.counter.shown = opacity > 0.0;

        // Claimed from the first frame it's wanted (still fully faded then), so the
        // titlebar doesn't take the pointer over the corner before the pill shows.
        if wanted || opacity > 0.0 {
            self.titlebar.pill_rect = Some(rect);
        }

        if opacity <= 0.0 {
            return None;
        }

        let mut faded = painter.clone();
        faded.set_opacity(opacity);

        // Flush with the corner (or the bar's bottom edge): only the outer corner is round.
        let corners = egui::CornerRadius { nw: 0, ne: 0, sw: 0, se: 8 };
        faded.rect_filled(rect, corners, egui::Color32::from_black_alpha(150));
        faded.galley(
            Pos2::new(rect.left() + 14.0, rect.center().y - galley.size().y / 2.0),
            galley,
            egui::Color32::WHITE,
        );

        // The pin, at the right end.
        let pin_rect = Rect::from_min_max(Pos2::new(rect.right() - pin_width, rect.top()), rect.max).shrink2(Vec2::new(2.0, 3.0));
        let pin = (!modal && opacity > 0.5)
            .then(|| ui.interact(pin_rect, egui::Id::new("yuva-counter-pin"), egui::Sense::click()));

        if pin.as_ref().is_some_and(egui::Response::hovered) {
            faded.rect_filled(pin_rect, 5.0, egui::Color32::from_white_alpha(30));
        }

        let pin_color = if self.settings.counter_pinned {
            egui::Color32::from_rgb(110, 160, 230)
        } else {
            egui::Color32::from_gray(170)
        };
        paint_pin(&faded, pin_rect.center(), pin_color, self.settings.counter_pinned);

        if let Some(pin) = pin {
            if pin.clicked() {
                self.settings.counter_pinned = !self.settings.counter_pinned;
                ctx.request_repaint();
            }

            let tip = if self.settings.counter_pinned { "Unpin: show only with the titlebar" } else { "Pin: keep showing" };
            pin.on_hover_text(tip);
        }

        Some(rect)
    }

    /// The pill is in use: on in Settings, and Yuva's titlebar isn't locked in place.
    /// The file's size in the bottom-left corner while the pointer is there, for
    /// "do I need to compress this?". `bottom_left` is above the video bar on videos.
    pub(crate) fn show_size_pill(&mut self, ui: &egui::Ui, ctx: &egui::Context, bottom_left: Pos2) {
        let Some(path) = self.title_path.clone() else {
            return;
        };

        if self.crop_active() {
            return;
        }

        let pointer = ctx.input(|i| i.pointer.hover_pos());
        // The corner itself, generously: about the same reach as the image counter's.
        let zone = Rect::from_min_max(
            Pos2::new(bottom_left.x, bottom_left.y - PILL_HEIGHT - COUNTER_HOVER_MARGIN),
            Pos2::new(bottom_left.x + 160.0 + COUNTER_HOVER_MARGIN, bottom_left.y),
        );
        let wanted = pointer.is_some_and(|p| zone.contains(p)) && !ctx.input(|i| i.pointer.any_down());

        // Read once per file, and again whenever it comes in (the file may have been rotated or cropped since).
        let stale = self.size_pill.known.as_ref().is_none_or(|(known, _)| *known != path);
        if stale || (wanted && !self.size_pill.wanted) {
            // The format first, so the eye always finds it in the same place; then the size, without the exact
            // byte count (that's in Properties).
            let size = fs::metadata(&path).map(|meta| short_size(meta.len())).unwrap_or_else(|_| "?".to_owned());
            let text = format!("{}  ·  {size}", format_label(&path));
            self.size_pill.known = Some((path.clone(), text));
        }
        self.size_pill.wanted = wanted;

        let time = if wanted { 0.12 } else { 0.2 };
        let opacity = ctx.animate_value_with_time(egui::Id::new("yuva-size-pill"), wanted as u8 as f32, time);

        if opacity <= 0.0 {
            return;
        }

        let Some((_, text)) = self.size_pill.known.as_ref() else {
            return;
        };

        let mut painter = ui.painter().clone();
        painter.set_opacity(opacity);

        let galley = painter.layout_no_wrap(text.clone(), FontId::proportional(16.0), egui::Color32::WHITE);
        let rect = Rect::from_min_max(
            Pos2::new(bottom_left.x, bottom_left.y - PILL_HEIGHT),
            Pos2::new(bottom_left.x + 14.0 + galley.size().x + 14.0, bottom_left.y),
        );

        // Flush with the corner like the counter: only the inner corner is round.
        let corners = egui::CornerRadius { nw: 0, ne: 8, sw: 0, se: 0 };
        painter.rect_filled(rect, corners, egui::Color32::from_black_alpha(150));
        painter.galley(
            Pos2::new(rect.left() + 14.0, rect.center().y - galley.size().y / 2.0),
            galley,
            egui::Color32::WHITE,
        );
    }

    pub(crate) fn counter_pill_active(&self) -> bool {
        self.settings.counter_pill && (self.settings.system_titlebar || !self.settings.titlebar_locked)
    }

    /// The previous / next areas in the middle of each side.
    pub(crate) fn show_side_arrows(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, rect: Rect) {
        let width = (rect.width() * 0.12).clamp(60.0, 140.0);
        let mut height = (rect.height() * 0.4).max(120.0);

        // Leave the video's control bar alone at the bottom.
        let bottom_limit = if self.video_active { rect.bottom() - 120.0 } else { rect.bottom() };
        let top = (rect.center().y - height / 2.0).max(rect.top());
        height = height.min(bottom_limit - top);

        if height < 40.0 || rect.width() < width * 2.0 + 40.0 {
            return;
        }

        let painter = ui.painter().clone();
        let mut go: Option<(isize, bool)> = None;

        for (direction, left) in [(-1_isize, true), (1, false)] {
            let x = if left { rect.left() } else { rect.right() - width };
            let area = Rect::from_min_size(Pos2::new(x, top), Vec2::new(width, height));
            let response = ui.interact(area, egui::Id::new(("yuva-side-arrow", direction)), egui::Sense::click());

            let shown = ctx.animate_bool_with_time(response.id.with("fade"), response.hovered(), 0.12);

            if shown > 0.0 {
                let corners = if left {
                    egui::CornerRadius { nw: 0, sw: 0, ne: 10, se: 10 }
                } else {
                    egui::CornerRadius { nw: 10, sw: 10, ne: 0, se: 0 }
                };
                painter.rect_filled(area, corners, egui::Color32::from_black_alpha((110.0 * shown) as u8));
                paint_chevron(&painter, area.center(), left, egui::Color32::from_white_alpha((200.0 * shown) as u8));
            }

            if response.clicked() {
                go = Some((direction, false));
            } else if response.secondary_clicked() {
                go = Some((direction, true));
            }

            let tip = if left { "Previous image (right-click: previous folder)" } else { "Next image (right-click: next folder)" };
            response.on_hover_text_at_pointer(tip);
        }

        match go {
            Some((direction, false)) => self.navigate(ctx, direction),
            Some((direction, true)) => self.navigate_folder(ctx, direction),
            None => {}
        }
    }
}

/// A big chevron (‹ or ›), like Honeyview's.
fn paint_chevron(painter: &egui::Painter, center: Pos2, left: bool, color: egui::Color32) {
    let dx = if left { 9.0 } else { -9.0 };
    let points = vec![
        Pos2::new(center.x + dx, center.y - 18.0),
        Pos2::new(center.x - dx, center.y),
        Pos2::new(center.x + dx, center.y + 18.0),
    ];
    painter.add(egui::Shape::line(points, egui::Stroke::new(5.0, color)));
}

/// A push pin (body, collar, needle): upright and filled when pinned, tilted and hollow when not.
fn paint_pin(painter: &egui::Painter, center: Pos2, color: egui::Color32, pinned: bool) {
    let tilt = if pinned { 0.0_f32 } else { 0.7 };
    let (sin, cos) = tilt.sin_cos();
    let at = |x: f32, y: f32| center + Vec2::new(x * cos - y * sin, x * sin + y * cos);

    let body = vec![at(-3.5, -9.0), at(3.5, -9.0), at(3.5, -2.0), at(-3.5, -2.0)];
    if pinned {
        painter.add(egui::Shape::convex_polygon(body, color, egui::Stroke::NONE));
    } else {
        painter.add(egui::Shape::closed_line(body, egui::Stroke::new(1.4, color)));
    }

    painter.line_segment([at(-6.5, -1.0), at(6.5, -1.0)], egui::Stroke::new(2.0, color));
    painter.line_segment([at(0.0, -1.0), at(0.0, 8.0)], egui::Stroke::new(1.5, color));
}

/// One icon button of the right-click menu's top row. Returns true when clicked.
pub(crate) fn menu_icon_button(ui: &mut egui::Ui, tip: &str, paint: impl Fn(&egui::Painter, Rect, egui::Color32)) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(40.0, 30.0), egui::Sense::click());
    let response = response.on_hover_text(tip);
    let painter = ui.painter();

    if response.hovered() {
        painter.rect_filled(rect, 5.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }

    paint(painter, rect.shrink2(Vec2::new(11.0, 7.0)), ui.visuals().text_color());
    response.clicked()
}

/// Fit: four corner marks.
pub(crate) fn paint_fit_icon(painter: &egui::Painter, rect: Rect, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.6, color);
    let len = 5.0;
    for (corner, dx, dy) in [
        (rect.left_top(), 1.0, 1.0),
        (rect.right_top(), -1.0, 1.0),
        (rect.left_bottom(), 1.0, -1.0),
        (rect.right_bottom(), -1.0, -1.0),
    ] {
        painter.line_segment([corner, corner + Vec2::new(dx * len, 0.0)], stroke);
        painter.line_segment([corner, corner + Vec2::new(0.0, dy * len)], stroke);
    }
}

/// Gallery: a 2 x 2 grid of small squares.
pub(crate) fn paint_gallery_icon(painter: &egui::Painter, rect: Rect, color: egui::Color32) {
    let size = Vec2::splat((rect.width().min(rect.height()) - 3.0) / 2.0);
    let origin = rect.center() - size - Vec2::splat(1.5);
    for (col, row) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
        let min = origin + Vec2::new(col * (size.x + 3.0), row * (size.y + 3.0));
        painter.rect_stroke(Rect::from_min_size(min, size), 1.5, egui::Stroke::new(1.4, color), egui::StrokeKind::Inside);
    }
}

/// Favorites: a five-pointed star, filled yellow when the file is already a favorite.
pub(crate) fn paint_star_icon(painter: &egui::Painter, rect: Rect, color: egui::Color32, filled: bool) {
    let center = rect.center() + Vec2::new(0.0, 0.5);
    let outer = rect.width().min(rect.height()) / 2.0 + 1.5;
    let inner = outer * 0.45;
    let points: Vec<Pos2> = (0..10)
        .map(|i| {
            let r = if i % 2 == 0 { outer } else { inner };
            let angle = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
            center + Vec2::new(angle.cos(), angle.sin()) * r
        })
        .collect();
    if filled {
        let yellow = egui::Color32::from_rgb(245, 200, 60);
        // Not convex, so fill it as five triangles around the middle.
        for i in 0..10 {
            painter.add(egui::Shape::convex_polygon(vec![center, points[i], points[(i + 1) % 10]], yellow, egui::Stroke::NONE));
        }
        painter.add(egui::Shape::closed_line(points, egui::Stroke::new(1.0, yellow)));
    } else {
        painter.add(egui::Shape::closed_line(points, egui::Stroke::new(1.4, color)));
    }
}

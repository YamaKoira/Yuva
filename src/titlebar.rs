//! Yuva's own titlebar (Honeyview style).
//!
//! The window has no system frame. Over a picture or video the bar stays hidden,
//! so the media reaches the top of the window; it fades in over the media when
//! the pointer touches the top edge and goes away as soon as the pointer leaves
//! it. Lock (or L) keeps it showing and moves the media down below it instead,
//! without resizing the window. The folder view, the empty window and Music
//! mode always show it. Settings > General can bring back the system titlebar.

#[allow(unused_imports)]
use super::*;

/// Height of the bar.
pub(crate) const BAR_HEIGHT: f32 = 32.0;

/// The pointer anywhere in the bar's own height brings it in.
const TRIGGER_HEIGHT: f32 = BAR_HEIGHT;
/// Over the image counter (showing without the bar), only this much of the top edge brings the bar in.
const PILL_EDGE_TRIGGER: f32 = 4.0;

/// Fade in / out (seconds). Out is quicker: it shouldn't linger.
const FADE_IN: f32 = 0.12;
const FADE_OUT: f32 = 0.08;

/// Width of the invisible resize grips along the window edges, and the corners.
pub(crate) const EDGE: f32 = 5.0;
const CORNER: f32 = 14.0;

/// Width of the minimise / maximise / close buttons.
const BUTTON_WIDTH: f32 = 46.0;

/// What this frame's bar looks like, decided before the content is drawn.
pub(crate) struct BarLayout {
    /// The window's whole area.
    full: Rect,
    /// Where the content goes (below the bar when it pushes, otherwise all of it).
    pub(crate) content: Rect,
    /// The bar hides until the pointer reaches the top (media in the viewer, not locked).
    auto_hide: bool,
}

/// Remembered between frames.
#[derive(Default)]
pub(crate) struct TitleBar {
    icon: Option<TextureHandle>,
    /// The decorations last sent to the window (to follow the setting at once).
    applied_system: Option<bool>,
    /// The bar is showing because the pointer came to the top (auto-hide mode).
    pub(crate) revealed: bool,
    /// How far the bar is faded in over the picture (0 when it isn't over the picture).
    fade: f32,
    /// The image counter pill this frame: the pointer on it neither brings the bar in nor sends it away.
    pub(crate) pill_rect: Option<Rect>,
    /// Where the pointer last was on the bar: leaving it towards the pill keeps the bar (like a submenu).
    aim_from: Option<Pos2>,
}

impl TitleBar {
    /// How far things in the picture's top-left corner move down while the bar shows over it.
    pub(crate) fn overlay_offset(&self) -> f32 {
        BAR_HEIGHT * self.fade
    }
}

impl Yuva {
    /// Decides where the bar goes and how much room is left for the content.
    pub(crate) fn titlebar_layout(&mut self, ctx: &egui::Context, full: Rect) -> BarLayout {
        // Follow the "Use the system titlebar" setting without a restart.
        if self.titlebar.applied_system != Some(self.settings.system_titlebar) {
            if self.titlebar.applied_system.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(self.settings.system_titlebar));
            }
            self.titlebar.applied_system = Some(self.settings.system_titlebar);
        }

        self.titlebar.pill_rect = None;

        if self.settings.system_titlebar || window_fullscreen(ctx) {
            self.titlebar.fade = 0.0;
            self.titlebar.revealed = false;
            return BarLayout { full, content: full, auto_hide: false };
        }

        let auto_hide = self.titlebar_auto_mode() && !self.settings.titlebar_locked;

        let content = if auto_hide {
            full
        } else {
            Rect::from_min_max(Pos2::new(full.min.x, full.min.y + BAR_HEIGHT), full.max)
        };

        BarLayout { full, content, auto_hide }
    }

    /// Picture or video on screen: the bar may hide (unless locked).
    ///
    /// A picture or video that is still loading counts too: started with a file,
    /// the first frames come before the decoder (or mpv) has anything to show,
    /// and the bar would flash in and out again.
    fn titlebar_auto_mode(&self) -> bool {
        self.music.is_none()
            && self.gallery.is_none()
            && (self.has_media() || self.wanted.is_some() || self.video_active)
    }

    /// Draws the bar (on top of the content) and the resize grips.
    pub(crate) fn show_titlebar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, layout: BarLayout) {
        if self.settings.system_titlebar || window_fullscreen(ctx) {
            return;
        }

        let maximized = ctx.input(|i| i.viewport().maximized == Some(true));
        let full = layout.full;
        let bar = Rect::from_min_size(full.min, Vec2::new(full.width(), BAR_HEIGHT));

        // L locks / unlocks the bar over pictures and videos.
        let keys_free = self.titlebar_auto_mode()
            && !self.settings_open
            && self.rename.is_none()
            && self.confirm_delete.is_none()
            && self.properties.is_none()
            && !ctx.egui_wants_keyboard_input();

        if keys_free && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::L)) {
            self.settings.titlebar_locked = !self.settings.titlebar_locked;
            self.titlebar.revealed = self.settings.titlebar_locked;
            ctx.request_repaint();
        }

        // Shown? Auto-hide: once the pointer touches the top edge, until it leaves the bar.
        let shown = if layout.auto_hide {
            let on_pill = |p: Pos2| self.titlebar.pill_rect.is_some_and(|pill| pill.contains(p));
            let (pointer, pressed_elsewhere) = ctx.input(|i| {
                let pointer = i.pointer.hover_pos();
                // Panning or dragging the picture out shouldn't bring the bar in. A press on the
                // counter pill (its pin) isn't "elsewhere": hiding the bar then slid the pill up
                // from under the pointer mid-click.
                let pressed_elsewhere = i.pointer.any_down()
                    && i.pointer.press_origin().is_some_and(|origin| !bar.contains(origin) && !on_pill(origin));
                (pointer, pressed_elsewhere)
            });

            // On the way from the bar down to the pill's pin, the bar stays: the area from
            // the bar's left end to a little past the pill, down to just under it.
            let near_pill = |p: Pos2| {
                self.titlebar.pill_rect.is_some_and(|pill| {
                    Rect::from_min_max(bar.min, Pos2::new(pill.right() + 80.0, pill.bottom() + 40.0)).contains(p)
                })
            };
            // Heading from the bar towards the pill: inside the triangle between the last
            // point on the bar and the pill's far corners, the bar stays. Anywhere else, it goes.
            let aim_from = self.titlebar.aim_from;
            let heading_to_pill = |p: Pos2| match (aim_from, self.titlebar.pill_rect) {
                (Some(a), Some(pill)) => in_triangle(
                    p,
                    a,
                    Pos2::new(pill.right() + 60.0, pill.top() - 4.0),
                    Pos2::new(pill.left(), pill.bottom() + 40.0),
                ),
                _ => false,
            };
            // While cropping, the top of the picture belongs to the crop box: the bar doesn't come in
            // at all (not even when a drag goes past the window's top edge). L still locks it in place.
            let cropping = self.crop_active();
            // The side panel hangs below the bar, so the bar stays while the panel is out.
            let side_panel = self.side_page().is_some();

            self.titlebar.revealed = match pointer {
                _ if side_panel => true,
                _ if cropping => false,
                // On the pill with the bar showing: keep it (so the pin can be clicked). With the bar
                // hidden, the pill can show on its own; the top edge still brings the bar in.
                Some(p) if on_pill(p) && self.titlebar.revealed => true,
                // Over the counter showing on its own: only the very top edge brings the bar in.
                Some(p) if on_pill(p) && !pressed_elsewhere => p.y < full.min.y + PILL_EDGE_TRIGGER,
                Some(_) if pressed_elsewhere => false,
                // Inside the window only: during a drag the pointer can be reported above it.
                Some(p) if p.y >= full.min.y && p.y < full.min.y + TRIGGER_HEIGHT && full.x_range().contains(p.x) => true,
                Some(p) if self.titlebar.revealed => bar.contains(p) || near_pill(p) || heading_to_pill(p),
                _ => false,
            };

            self.titlebar.aim_from = match pointer {
                Some(p) if self.titlebar.revealed && bar.contains(p) => Some(p),
                _ if self.titlebar.revealed => self.titlebar.aim_from,
                _ => None,
            };

            self.titlebar.revealed
        } else {
            true
        };

        let opacity = if layout.auto_hide {
            let time = if shown { FADE_IN } else { FADE_OUT };
            ctx.animate_value_with_time(egui::Id::new("yuva-titlebar-fade"), shown as u8 as f32, time)
        } else {
            1.0
        };

        self.titlebar.fade = if layout.auto_hide { opacity } else { 0.0 };

        if opacity > 0.0 {
            self.paint_titlebar(ui, ctx, bar, opacity, shown, layout.auto_hide || self.titlebar_auto_mode(), maximized);
        }

        // Without the system frame the edges need their own resize grips
        // (not while cropping: the crop box's edges come first then).
        if self.window_has_grips(ctx) {
            resize_grips(ui, ctx, full);
        }
    }

    /// Yuva's icon, as a texture (made the first time it's wanted).
    pub(crate) fn app_icon(&mut self, ctx: &egui::Context) -> Option<egui::TextureId> {
        if self.titlebar.icon.is_none() {
            self.titlebar.icon = window_icon().map(|icon| {
                let image = ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
                ctx.load_texture("yuva-titlebar-icon", image, egui::TextureOptions::LINEAR)
            });
        }

        self.titlebar.icon.as_ref().map(TextureHandle::id)
    }

    /// Yuva's own resize grips are in use along the window's edges.
    pub(crate) fn window_has_grips(&self, ctx: &egui::Context) -> bool {
        !self.settings.system_titlebar
            && !window_fullscreen(ctx)
            && !ctx.input(|i| i.viewport().maximized == Some(true))
            && !self.crop_active()
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_titlebar(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        bar: Rect,
        opacity: f32,
        interactive: bool,
        show_lock: bool,
        maximized: bool,
    ) {
        let painter = ui.painter().clone();
        let fade = |color: egui::Color32| color.gamma_multiply(opacity);
        let text_color = fade(egui::Color32::from_gray(225));

        painter.rect_filled(bar, 0.0, fade(egui::Color32::from_gray(34)));
        painter.line_segment(
            [bar.left_bottom() + Vec2::new(0.0, -0.5), bar.right_bottom() + Vec2::new(0.0, -0.5)],
            egui::Stroke::new(1.0, fade(egui::Color32::from_gray(52))),
        );

        // Buttons from the right: close, maximise / restore, minimise, then Lock.
        let mut right = bar.right();
        let mut button = |id: &str| {
            let rect = Rect::from_min_max(Pos2::new(right - BUTTON_WIDTH, bar.top()), Pos2::new(right, bar.bottom()));
            right -= BUTTON_WIDTH;
            let response = interactive.then(|| ui.interact(rect, egui::Id::new(("yuva-titlebar", id)), egui::Sense::click()));
            (rect, response)
        };

        let (close_rect, close) = button("close");
        let (max_rect, max) = button("maximize");
        let (min_rect, min) = button("minimize");

        let hovered = |response: &Option<egui::Response>| response.as_ref().is_some_and(egui::Response::hovered);

        if hovered(&close) {
            painter.rect_filled(close_rect, 0.0, fade(egui::Color32::from_rgb(196, 43, 28)));
        }
        for (rect, response) in [(max_rect, &max), (min_rect, &min)] {
            if hovered(response) {
                painter.rect_filled(rect, 0.0, fade(egui::Color32::from_gray(62)));
            }
        }

        let stroke = egui::Stroke::new(1.0, text_color);

        // Close: an X.
        let c = close_rect.center();
        painter.line_segment([c + Vec2::new(-5.0, -5.0), c + Vec2::new(5.0, 5.0)], stroke);
        painter.line_segment([c + Vec2::new(-5.0, 5.0), c + Vec2::new(5.0, -5.0)], stroke);

        // Maximise: a square; restore: two overlapping squares.
        let c = max_rect.center();
        if maximized {
            let back = Rect::from_center_size(c + Vec2::new(2.0, -2.0), Vec2::splat(8.0));
            let front = Rect::from_center_size(c + Vec2::new(-1.0, 1.0), Vec2::splat(8.0));
            painter.line_segment([back.left_top(), back.right_top()], stroke);
            painter.line_segment([back.right_top(), back.right_bottom()], stroke);
            painter.rect_filled(front, 0.0, fade(if hovered(&max) { egui::Color32::from_gray(62) } else { egui::Color32::from_gray(34) }));
            painter.rect_stroke(front, 0.0, stroke, egui::StrokeKind::Middle);
        } else {
            painter.rect_stroke(Rect::from_center_size(c, Vec2::splat(10.0)), 0.0, stroke, egui::StrokeKind::Middle);
        }

        // Minimise: a line.
        let c = min_rect.center();
        painter.line_segment([c + Vec2::new(-5.0, 0.5), c + Vec2::new(5.0, 0.5)], stroke);

        // Lock (pictures and videos only): text and a round light, like Honeyview's.
        let mut lock_response = None;
        let mut title_right = right - 8.0;

        if show_lock {
            let galley = painter.layout_no_wrap("Lock".to_owned(), FontId::proportional(14.0), text_color);
            let width = 12.0 + galley.size().x + 8.0 + 12.0 + 12.0;
            let rect = Rect::from_min_max(Pos2::new(right - width - 6.0, bar.top() + 4.0), Pos2::new(right - 6.0, bar.bottom() - 4.0));
            let response = interactive.then(|| ui.interact(rect, egui::Id::new(("yuva-titlebar", "lock")), egui::Sense::click()));

            if hovered(&response) {
                painter.rect_filled(rect, 4.0, fade(egui::Color32::from_gray(62)));
            }

            let text_pos = Pos2::new(rect.left() + 12.0, rect.center().y - galley.size().y / 2.0);
            painter.galley(text_pos, galley.clone(), text_color);

            let light = Pos2::new(rect.right() - 12.0 - 6.0, rect.center().y);
            let locked = self.settings.titlebar_locked;
            let fill = if locked { egui::Color32::from_rgb(110, 160, 230) } else { egui::Color32::from_gray(90) };
            painter.circle_filled(light, 6.0, fade(fill));

            title_right = rect.left() - 8.0;
            lock_response = response;
        }

        // Icon and title.
        let mut title_left = bar.left() + 10.0;
        if let Some(icon) = self.app_icon(ctx) {
            let rect = Rect::from_center_size(Pos2::new(title_left + 9.0, bar.center().y), Vec2::splat(18.0));
            painter.image(icon, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), fade(egui::Color32::WHITE));
            title_left += 26.0;
        }

        // The empty part of the bar moves the window; double-click maximises.
        if interactive {
            let drag_rect = Rect::from_min_max(bar.min, Pos2::new(title_right.max(bar.left()), bar.bottom()));
            let drag = ui.interact(drag_rect, egui::Id::new(("yuva-titlebar", "drag")), egui::Sense::click_and_drag());

            if drag.double_clicked() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
            } else if drag.drag_started_by(egui::PointerButton::Primary) {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
        }

        let title = if self.music.is_some() { self.last_title.clone() } else { self.bar_title.clone() };
        let space = (title_right - title_left).max(0.0);
        let mut job = egui::text::LayoutJob::simple_singleline(title, FontId::proportional(14.0), text_color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(space);
        let galley = painter.layout_job(job);
        painter.galley(Pos2::new(title_left, bar.center().y - galley.size().y / 2.0), galley, text_color);

        // Clicks.
        if close.as_ref().is_some_and(egui::Response::clicked) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if max.as_ref().is_some_and(egui::Response::clicked) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        } else if min.as_ref().is_some_and(egui::Response::clicked) {
            self.titlebar.revealed = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        } else if lock_response.as_ref().is_some_and(egui::Response::clicked) {
            self.settings.titlebar_locked = !self.settings.titlebar_locked;
            // Unlocked with the pointer on the bar: it stays until the pointer leaves.
            self.titlebar.revealed = true;
            ctx.request_repaint();
        }

        if let Some(response) = lock_response {
            response.on_hover_text("Keep the titlebar; the picture moves down below it (L)");
        }
    }
}

/// Is `p` inside the triangle a, b, c?
fn in_triangle(p: Pos2, a: Pos2, b: Pos2, c: Pos2) -> bool {
    let side = |p1: Pos2, p2: Pos2| (p.x - p2.x) * (p1.y - p2.y) - (p1.x - p2.x) * (p.y - p2.y);
    let (d1, d2, d3) = (side(a, b), side(b, c), side(c, a));
    let negative = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let positive = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(negative && positive)
}

fn window_fullscreen(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.viewport().fullscreen == Some(true))
}

/// Invisible grips along the edges and corners that resize the window.
fn resize_grips(ui: &mut egui::Ui, ctx: &egui::Context, full: Rect) {
    use egui::{CursorIcon as C, ResizeDirection as D};

    let (l, r, t, b) = (full.left(), full.right(), full.top(), full.bottom());

    let grips = [
        (Rect::from_min_max(Pos2::new(l + CORNER, t), Pos2::new(r - CORNER, t + EDGE)), D::North, C::ResizeNorth),
        (Rect::from_min_max(Pos2::new(l + CORNER, b - EDGE), Pos2::new(r - CORNER, b)), D::South, C::ResizeSouth),
        (Rect::from_min_max(Pos2::new(l, t + CORNER), Pos2::new(l + EDGE, b - CORNER)), D::West, C::ResizeWest),
        (Rect::from_min_max(Pos2::new(r - EDGE, t + CORNER), Pos2::new(r, b - CORNER)), D::East, C::ResizeEast),
        (Rect::from_min_max(Pos2::new(l, t), Pos2::new(l + CORNER, t + EDGE)), D::NorthWest, C::ResizeNorthWest),
        (Rect::from_min_max(Pos2::new(l, t), Pos2::new(l + EDGE, t + CORNER)), D::NorthWest, C::ResizeNorthWest),
        (Rect::from_min_max(Pos2::new(r - CORNER, t), Pos2::new(r, t + EDGE)), D::NorthEast, C::ResizeNorthEast),
        (Rect::from_min_max(Pos2::new(r - EDGE, t), Pos2::new(r, t + CORNER)), D::NorthEast, C::ResizeNorthEast),
        (Rect::from_min_max(Pos2::new(l, b - EDGE), Pos2::new(l + CORNER, b)), D::SouthWest, C::ResizeSouthWest),
        (Rect::from_min_max(Pos2::new(l, b - CORNER), Pos2::new(l + EDGE, b)), D::SouthWest, C::ResizeSouthWest),
        (Rect::from_min_max(Pos2::new(r - CORNER, b - EDGE), Pos2::new(r, b)), D::SouthEast, C::ResizeSouthEast),
        (Rect::from_min_max(Pos2::new(r - EDGE, b - CORNER), Pos2::new(r, b)), D::SouthEast, C::ResizeSouthEast),
    ];

    for (index, (rect, direction, cursor)) in grips.into_iter().enumerate() {
        let response = ui.interact(rect, egui::Id::new(("yuva-resize", index)), egui::Sense::drag());

        if response.hovered() || response.dragged() {
            ctx.set_cursor_icon(cursor);
        }

        if response.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
        }
    }
}

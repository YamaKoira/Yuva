//! The side panel: Settings (with Controls and About) and Properties slide in
//! from the right edge of the window instead of opening windows of their own.
//! The panel is only there for a moment, so it lies over the picture like dark
//! frosted glass (see blur.rs), and the picture stays as it is (unlike with
//! the edit panel at the bottom, which you work on the picture with). A click
//! beside it, its X or Esc slides it out.

#[allow(unused_imports)]
use super::*;

/// The panel's fill, over the blurred picture: dark enough to read long pages
/// even on a white one, and without the blur.
const PANEL_FILL: egui::Color32 = egui::Color32::from_rgba_premultiplied(12, 12, 13, 229);
/// How long sliding in or out takes, in seconds.
const SLIDE_TIME: f32 = 0.2;
/// Room between the panel's edges and what's in it.
const MARGIN: f32 = 16.0;
/// How much of the window always stays free beside the panel (to click it away).
const BESIDE: f32 = 40.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SidePage {
    Settings,
    Properties,
}

impl SidePage {
    /// How wide the page wants to be (less in a narrow window).
    fn width(self) -> f32 {
        match self {
            SidePage::Settings => 540.0,
            SidePage::Properties => 420.0,
        }
    }
}

#[derive(Default)]
pub(crate) struct SidePanel {
    /// What showed last, so it can slide out again.
    last: Option<SidePage>,
    /// How far it is out: 0 (away) to 1.
    slide: f32,
    blur: crate::blur::Blur,
    /// The details that were showing, while the panel slides out.
    leaving: Option<FileProperties>,
}

impl SidePanel {
    pub(crate) fn leaving(&self) -> Option<&FileProperties> {
        self.leaving.as_ref()
    }
}

impl Yuva {
    /// What the side panel shows now, if anything.
    pub(crate) fn side_page(&self) -> Option<SidePage> {
        if self.settings_open {
            Some(SidePage::Settings)
        } else if self.properties.is_some() {
            Some(SidePage::Properties)
        } else {
            None
        }
    }

    pub(crate) fn close_side_panel(&mut self) {
        self.settings_open = false;

        if let Some(properties) = self.properties.take() {
            self.side_panel.leaving = Some(properties);
        }
    }

    /// Moves the slide along (once per frame, before anything is drawn).
    pub(crate) fn advance_side_panel(&mut self, ctx: &egui::Context) {
        let page = self.side_page();

        if page.is_some() {
            self.side_panel.last = page;
        }

        self.side_panel.slide = ctx.animate_bool_with_time_and_easing(
            egui::Id::new("yuva-side-panel-slide"),
            page.is_some(),
            SLIDE_TIME,
            egui::emath::easing::cubic_out,
        );

        if self.side_panel.slide <= 0.0 {
            self.side_panel.last = None;
            self.side_panel.leaving = None;
        }
    }

    /// Draws the panel at the right of `area` (the window below a titlebar
    /// that keeps its own place).
    pub(crate) fn show_side_panel(&mut self, ctx: &egui::Context, area: Rect) {
        let slide = self.side_panel.slide;
        let Some(shown) = self.side_panel.last.filter(|_| slide > 0.0) else {
            return;
        };
        let page = self.side_page();

        // The titlebar over a picture stays up while the panel is out: hang below it.
        let mut area = area;
        area.min.y = (area.min.y + self.titlebar.overlay_offset()).min(area.max.y);

        // The window's resize grips keep the last few points of the edges.
        let grip = if self.window_has_grips(ctx) { EDGE } else { 0.0 };
        let width = shown.width().min(area.width() - BESIDE).max(200.0);
        let left = area.right() - width * slide;
        let live = page == Some(shown);

        if live && self.pressed_beside(ctx, area, left, grip) {
            self.close_side_panel();
            ctx.request_repaint();
        }

        let panel = Rect::from_min_size(Pos2::new(left, area.top()), Vec2::new(width, area.height()));
        let inside = Rect::from_min_max(panel.min, panel.max - Vec2::splat(grip));

        egui::Area::new(egui::Id::new("yuva-side-panel"))
            .order(egui::Order::Foreground)
            .fade_in(false)
            .fixed_pos(inside.min)
            .constrain(false)
            .show(ctx, |ui| {
                ui.set_clip_rect(area);
                self.side_panel.blur.paint(ui.painter(), panel.intersect(area));
                paint_panel(ui.painter(), panel, slide);
                // The whole panel belongs to it, empty parts included.
                ui.allocate_rect(inside, egui::Sense::click());

                let page_rect = Rect::from_min_max(
                    inside.min + Vec2::new(MARGIN, 10.0),
                    Pos2::new(panel.right() - MARGIN / 2.0, panel.bottom() - 6.0),
                );
                let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(page_rect).id_salt("yuva-side-page"));
                ui.set_clip_rect(area.intersect(panel));
                // A little brighter than egui's greys: it's read over a picture, and an empty box
                // has to stand out from a white one too.
                let widgets = &mut ui.visuals_mut().widgets;
                widgets.noninteractive.fg_stroke.color = egui::Color32::from_gray(190);
                widgets.inactive.fg_stroke.color = egui::Color32::from_gray(200);
                widgets.inactive.bg_fill = egui::Color32::from_gray(84);
                widgets.inactive.weak_bg_fill = egui::Color32::from_gray(72);

                match shown {
                    SidePage::Settings => self.settings_page(&mut ui),
                    SidePage::Properties => self.properties_page(&mut ui),
                }
            });
    }

    /// A press beside the open panel. The whole area beside it is covered
    /// meanwhile, so the click does nothing to the picture or files under it.
    fn pressed_beside(&self, ctx: &egui::Context, area: Rect, left: f32, grip: f32) -> bool {
        let beside = Rect::from_min_max(
            area.min + Vec2::new(grip, 0.0),
            Pos2::new(left, area.max.y - grip),
        );

        if !beside.is_positive() {
            return false;
        }

        egui::Area::new(egui::Id::new("yuva-side-panel-beside"))
            .order(egui::Order::Middle)
            .fixed_pos(beside.min)
            .constrain(false)
            .show(ctx, |ui| {
                let response = ui.allocate_rect(beside, egui::Sense::click_and_drag());
                // (A quick click can be down and up within one frame.)
                response.clicked() || response.contains_pointer() && ctx.input(|i| i.pointer.any_pressed())
            })
            .inner
    }
}

/// The fill, a hairline on its left edge and a soft shadow beside it.
fn paint_panel(painter: &egui::Painter, panel: Rect, slide: f32) {
    const SHADOW: f32 = 18.0;

    let dark = egui::Color32::from_black_alpha((90.0 * slide) as u8);
    let mut fade = egui::Mesh::default();
    let (from, to) = (panel.left() - SHADOW, panel.left());
    fade.colored_vertex(Pos2::new(from, panel.top()), egui::Color32::TRANSPARENT);
    fade.colored_vertex(Pos2::new(to, panel.top()), dark);
    fade.colored_vertex(Pos2::new(to, panel.bottom()), dark);
    fade.colored_vertex(Pos2::new(from, panel.bottom()), egui::Color32::TRANSPARENT);
    fade.add_triangle(0, 1, 2);
    fade.add_triangle(0, 2, 3);
    painter.add(fade);

    painter.rect_filled(panel, 0.0, PANEL_FILL);
    painter.vline(panel.left() + 0.5, panel.y_range(), egui::Stroke::new(1.0, egui::Color32::from_gray(58)));
}

/// The panel's top row: `content` (tabs, or a title) and the X at the right
/// end. True when the X was clicked.
pub(crate) fn side_panel_header(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) -> bool {
    let row = ui.available_rect_before_wrap();
    let mut closed = false;

    ui.horizontal(|ui| {
        ui.set_min_height(26.0);
        content(ui);

        let x = Rect::from_center_size(
            Pos2::new(row.right() - 13.0 - MARGIN / 2.0, ui.max_rect().center().y),
            Vec2::splat(24.0),
        );
        closed = crate::edit_panel::close_x(ui, x, egui::Id::new("yuva-side-panel-close"));
    });

    ui.add_space(4.0);
    ui.separator();
    ui.add_space(2.0);

    closed
}

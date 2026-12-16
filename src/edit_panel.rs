//! The edit panel: a see-through strip that slides up from the bottom of the
//! window with the Editor's settings (videos) or the crop's (pictures). It sits
//! right above the video's control bar, in the same dark glass, and the picture
//! shrinks to the space above it so nothing (the crop box included) is hidden.

#[allow(unused_imports)]
use super::*;

/// The dark see-through fill, the same as the video's control bar.
pub(crate) const PANEL_FILL: egui::Color32 = egui::Color32::from_black_alpha(170);
/// Height of the video's control bar (video_ui.rs); the panel stops on top of it.
pub(crate) const VIDEO_BAR_HEIGHT: f32 = 40.0;
/// How long sliding in or out takes, in seconds.
const SLIDE_TIME: f32 = 0.22;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PanelKind {
    Editor,
    Crop,
}

pub(crate) struct EditPanel {
    /// The content's height last frame (the room to make before it's drawn).
    height: f32,
    /// What showed last, so it can slide out again.
    last: Option<PanelKind>,
}

impl Default for EditPanel {
    fn default() -> Self {
        Self { height: 150.0, last: None }
    }
}

/// The panel's first row: a title, the file, a hint, and an X on the right.
/// Returns true when the X was clicked.
pub(crate) fn header(ui: &mut egui::Ui, title: &str, file: &str, hint: &str) -> bool {
    let mut close = false;

    ui.horizontal(|ui| {
        ui.strong(title);
        ui.add_space(6.0);
        ui.label(file);

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (rect, response) = ui.allocate_exact_size(Vec2::splat(22.0), egui::Sense::click());
            let color = if response.hovered() {
                ui.painter().rect_filled(rect, 5.0, egui::Color32::from_white_alpha(30));
                egui::Color32::WHITE
            } else {
                egui::Color32::from_gray(190)
            };
            let c = rect.center();
            let stroke = egui::Stroke::new(1.6, color);
            ui.painter().line_segment([c + Vec2::new(-5.0, -5.0), c + Vec2::new(5.0, 5.0)], stroke);
            ui.painter().line_segment([c + Vec2::new(-5.0, 5.0), c + Vec2::new(5.0, -5.0)], stroke);
            close = response.on_hover_text("Close (Esc)").clicked();

            ui.add_space(6.0);
            // Shortened with … when the window is narrow.
            ui.add(egui::Label::new(egui::RichText::new(hint).weak().small()).truncate());
        });
    });

    close
}

impl Yuva {
    /// What the panel shows now, if anything.
    fn edit_panel_kind(&self) -> Option<PanelKind> {
        if self.gallery.is_some() {
            None
        } else if self.video_active && self.editor.open {
            Some(PanelKind::Editor)
        } else if !self.video_active && self.image_crop.is_some() {
            Some(PanelKind::Crop)
        } else {
            None
        }
    }

    /// The video bar stays up under the panel while the Editor is open.
    fn edit_panel_bar(&self) -> f32 {
        if self.edit_panel.last == Some(PanelKind::Editor) && self.video_active {
            VIDEO_BAR_HEIGHT
        } else {
            0.0
        }
    }

    /// Moves the slide along. Returns how much room the panel (and the video
    /// bar under it) takes at the bottom right now; the picture keeps above it.
    pub(crate) fn edit_panel_reserve(&mut self, ctx: &egui::Context) -> f32 {
        let kind = self.edit_panel_kind();

        if kind.is_some() {
            self.edit_panel.last = kind;
        }

        let t = ctx.animate_bool_with_time_and_easing(
            egui::Id::new("yuva-edit-panel-slide"),
            kind.is_some(),
            SLIDE_TIME,
            egui::emath::easing::cubic_out,
        );

        if t <= 0.0 {
            self.edit_panel.last = None;
            return 0.0;
        }

        t * (self.edit_panel.height + self.edit_panel_bar())
    }

    /// Draws the panel over the bottom of `full` (the whole viewer area).
    /// `reserve` is what edit_panel_reserve returned this frame.
    pub(crate) fn show_edit_panel(&mut self, ctx: &egui::Context, full: Rect, reserve: f32, modal: bool) {
        let Some(kind) = self.edit_panel.last else {
            return;
        };

        if reserve <= 0.0 {
            return;
        }

        let bar = self.edit_panel_bar();
        let top = full.bottom() - reserve;
        // It slides out from behind the video bar, never over it.
        let clip = Rect::from_min_max(full.min, Pos2::new(full.right(), full.bottom() - bar));
        // Content only while it's really there; sliding out after it's gone, an empty panel.
        let live = self.edit_panel_kind() == Some(kind);
        let height = self.edit_panel.height;

        let shown = egui::Area::new(egui::Id::new("yuva-edit-panel"))
            .order(egui::Order::Middle)
            .fixed_pos(Pos2::new(full.left(), top))
            .constrain(false)
            .interactable(!modal && live)
            .show(ctx, |ui| {
                ui.set_clip_rect(clip);

                egui::Frame::new()
                    .fill(PANEL_FILL)
                    .inner_margin(egui::Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        let width = (full.width() - 28.0).max(100.0);
                        ui.set_min_width(width);
                        ui.set_max_width(width);
                        ui.spacing_mut().item_spacing.y = 6.0;

                        if !live {
                            ui.allocate_space(Vec2::new(width, (height - 16.0).max(0.0)));
                            return;
                        }

                        match kind {
                            PanelKind::Editor => self.editor_panel_ui(ui),
                            PanelKind::Crop => self.crop_panel_ui(ui),
                        }
                    });
            });

        if live {
            let measured = shown.response.rect.height();

            if (measured - self.edit_panel.height).abs() > 0.5 {
                self.edit_panel.height = measured;
                ctx.request_repaint();
            }
        }
    }
}

//! Dialogs as real, separate OS windows (egui "viewports") instead of panels floating inside the image window, so
//! they can be moved outside Yuva and never cover the picture.

use eframe::egui::{self, Pos2, Vec2, ViewportBuilder, ViewportClass, ViewportId};

/// Shows `content` in its own window titled `title`. Returns true when the user closed the window with its X button.
/// The window opens centered over Yuva; where the platform cannot make extra windows, it falls back to an embedded one.
pub(crate) fn show_detached(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    size: Vec2,
    resizable: bool,
    content: impl FnOnce(&mut egui::Ui),
) -> bool {
    let mut builder = ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(size)
        .with_min_inner_size(Vec2::new(240.0, 100.0))
        .with_resizable(resizable)
        .with_minimize_button(false)
        .with_maximize_button(false);

    // Center over the main window when its position is known.
    if let Some(parent) = ctx.input_for(ViewportId::ROOT, |i| i.viewport().outer_rect) {
        let center = parent.center();
        builder = builder.with_position(Pos2::new(center.x - size.x / 2.0, center.y - size.y / 2.0));
    }

    let mut content = Some(content);
    let mut closed = false;

    ctx.show_viewport_immediate(ViewportId::from_hash_of(id), builder, |ui, class| {
        if class == ViewportClass::EmbeddedWindow {
            // Fallback: no separate windows available.
            let ctx = ui.ctx().clone();
            egui::Window::new(title)
                .collapsible(false)
                .resizable(false)
                .show(&ctx, |ui| {
                    if let Some(content) = content.take() {
                        content(ui);
                    }
                });
            return;
        }

        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(content) = content.take() {
                content(ui);
            }
        });

        if ui.input(|i| i.viewport().close_requested()) {
            closed = true;
        }
    });

    closed
}

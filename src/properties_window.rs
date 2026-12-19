//! The Properties window.

#[allow(unused_imports)]
use super::*;

impl Yuva {
    /// Properties of a file chosen in the folder view (no playback details).
    pub(crate) fn open_properties_path(&mut self, path: PathBuf) {
        self.properties = Some(read_properties(&path, None));
    }

    pub(crate) fn open_properties(&mut self) {
        let Some(path) = self.files.get(self.current_file).cloned() else {
            return;
        };

        let animation = if self.video_active {
            self.video.as_ref().and_then(|video| video.describe())
        } else {
            self.current.as_deref().and_then(animation_summary)
        };

        let mut properties = read_properties(&path, animation);

        if self.video_active {
            if let Some(size) = self.video.as_ref().and_then(|video| video.video_size()) {
                properties.dimensions = Some(size);
            }
        }

        self.properties = Some(properties);
    }

    pub(crate) fn show_properties(&mut self, ctx: &egui::Context) {
        let mut open = true;

        if let Some(properties) = &self.properties {
            let closed = crate::dialog_window::show_detached(
                ctx,
                "yuva-properties",
                "Properties",
                Vec2::new(580.0, 360.0),
                true,
                |ui| {
                    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        open = false;
                    }

                    egui::Grid::new("properties-grid")
                        .num_columns(2)
                        .striped(true)
                        .spacing([24.0, 6.0])
                        .show(ui, |ui| {
                            properties_row(ui, "Name", &file_name(&properties.path));

                            if let Some(folder) = properties.path.parent() {
                                properties_row(ui, "Folder", &folder.to_string_lossy());
                            }

                            if let Some(format) = &properties.format {
                                properties_row(ui, "Type", format);
                            }

                            if let Some((width, height)) = properties.dimensions {
                                let megapixels = width as f64 * height as f64 / 1_000_000.0;
                                properties_row(
                                    ui,
                                    "Dimensions",
                                    &format!("{width} x {height} px ({megapixels:.1} MP)"),
                                );
                            }

                            if let Some(color) = &properties.color {
                                properties_row(ui, "Color", color);
                            }

                            if let Some(animation) = &properties.animation {
                                let label = if properties.format.as_deref().is_some_and(|f| f.ends_with("video")) {
                                    "Video"
                                } else {
                                    "Animation"
                                };
                                properties_row(ui, label, animation);
                            }

                            if let Some(orientation) = &properties.orientation {
                                properties_row(ui, "Orientation", orientation);
                            }

                            if let Some(bytes) = properties.size_bytes {
                                properties_row(ui, "Size", &human_size(bytes));
                            }

                            if let Some(modified) = &properties.modified {
                                properties_row(ui, "Modified", modified);
                            }

                            if let Some(created) = &properties.created {
                                properties_row(ui, "Created", created);
                            }

                            if properties.read_only {
                                properties_row(ui, "Attributes", "Read-only");
                            }
                        });

                    if let Some(error) = &properties.error {
                        ui.add_space(6.0);
                        ui.colored_label(
                            egui::Color32::LIGHT_RED,
                            format!("Could not read all details: {error}"),
                        );
                    }
                },
            );

            if closed {
                open = false;
            }
        }

        if !open {
            self.properties = None;
        }
    }

    pub(crate) fn handle_properties_keys(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};

        let close = ctx.input(|i| i.key_pressed(Key::Escape))
            || ctx.input_mut(|i| i.consume_key(Modifiers::ALT, Key::Enter));

        if close {
            self.properties = None;
        }
    }
}

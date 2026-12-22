//! The Properties page, shown in the side panel (see side_panel.rs).

#[allow(unused_imports)]
use super::*;

impl Yuva {
    /// Properties of a file chosen in the folder view (no playback details).
    pub(crate) fn open_properties_path(&mut self, path: PathBuf) {
        self.show_properties_of(read_properties(&path, None));
    }

    pub(crate) fn open_properties(&mut self) {
        let Some(path) = self.shown_file() else {
            return;
        };

        // Its picture may still be loading: then only what the file itself says.
        let loaded = self.files.get(self.current_file) == Some(&path);
        let animation = if !loaded {
            None
        } else if self.video_active {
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

        self.show_properties_of(properties);
    }

    fn show_properties_of(&mut self, properties: FileProperties) {
        self.settings_open = false;
        self.properties = Some(properties);
    }

    /// Browsing with the panel out (the arrow keys, or following Yile): the
    /// details follow the picture. A video's size comes once it plays.
    pub(crate) fn refresh_properties(&mut self) {
        let Some(properties) = &self.properties else {
            return;
        };

        if self.gallery.is_some() || self.wanted.is_some() {
            return;
        }

        let Some(current) = self.files.get(self.current_file) else {
            return;
        };

        let moved_on = *current != properties.path;
        let size_known = self.video_active
            && properties.dimensions.is_none()
            && self.video.as_ref().is_some_and(|video| video.video_size().is_some());

        if moved_on || size_known {
            self.open_properties();
        }
    }

    /// The page in the side panel.
    pub(crate) fn properties_page(&mut self, ui: &mut egui::Ui) {
        let closed = side_panel_header(ui, |ui| {
            ui.label(egui::RichText::new("Properties").strong().size(17.0));
        });

        // Still drawn while the panel slides out.
        if let Some(properties) = self.properties.as_ref().or(self.side_panel.leaving()) {
            egui::ScrollArea::vertical()
                .id_salt("yuva-properties-scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_max_width(ui.available_width() - 10.0);
                    properties_details(ui, properties);
                });
        }

        if closed {
            self.close_side_panel();
        }
    }

    pub(crate) fn handle_properties_keys(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};

        let close = ctx.input(|i| i.key_pressed(Key::Escape))
            || ctx.input_mut(|i| i.consume_key(Modifiers::ALT, Key::Enter));

        if close {
            self.close_side_panel();
            return;
        }

        // The arrows still browse, and the details follow (see refresh_properties).
        if self.gallery.is_none() {
            let (left, right) = ctx.input_mut(|i| {
                (
                    i.consume_key(Modifiers::NONE, Key::ArrowLeft),
                    i.consume_key(Modifiers::NONE, Key::ArrowRight),
                )
            });

            if left {
                self.navigate(ctx, -1);
            }
            if right {
                self.navigate(ctx, 1);
            }
        }
    }
}

/// One detail per block: what it is, small, and the value under it. Values
/// wrap (long paths too) and can be selected to copy.
fn properties_details(ui: &mut egui::Ui, properties: &FileProperties) {
    properties_row(ui, "Name", &file_name(&properties.path));

    if let Some(folder) = properties.path.parent() {
        properties_row(ui, "Folder", &folder.to_string_lossy());
    }

    if let Some(format) = &properties.format {
        properties_row(ui, "Type", format);
    }

    if let Some((width, height)) = properties.dimensions {
        let megapixels = width as f64 * height as f64 / 1_000_000.0;
        properties_row(ui, "Dimensions", &format!("{width} x {height} px ({megapixels:.1} MP)"));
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

    if let Some(error) = &properties.error {
        ui.add_space(6.0);
        ui.colored_label(egui::Color32::LIGHT_RED, format!("Could not read all details: {error}"));
    }
}

fn properties_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.label(egui::RichText::new(label).size(11.5).color(egui::Color32::from_gray(150)));
    ui.add(egui::Label::new(egui::RichText::new(value).size(14.0)).wrap());
    ui.add_space(8.0);
}

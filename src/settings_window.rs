//! The Settings page (a tab each for the settings, the controls and About), shown
//! in the side panel (see side_panel.rs), and its folder pickers.

#[allow(unused_imports)]
use super::*;

impl Yuva {
    pub(crate) fn open_settings(&mut self, tab: SettingsTab) {
        self.properties = None;
        self.settings_open = true;
        self.settings_tab = tab;
    }

    pub(crate) fn pick_path(&mut self, ctx: &egui::Context, target: PickTarget) {
        if self.folder_pick.is_some() {
            return;
        }

        let current = match target {
            PickTarget::FavoritesFolder => self.settings.favorites_dir.clone(),
            PickTarget::StartFolder => self.settings.start_folder_path.clone(),
            PickTarget::ImageEditor => self.settings.image_editor.clone(),
            PickTarget::VideoEditor => self.settings.video_editor.clone(),
            PickTarget::Ffmpeg => self.settings.ffmpeg_path.clone(),
        };

        let start = PathBuf::from(current.trim());
        let (tx, rx) = mpsc::channel();
        let thread_ctx = ctx.clone();

        std::thread::spawn(move || {
            let picked = match target {
                PickTarget::FavoritesFolder | PickTarget::StartFolder => {
                    let title = if target == PickTarget::StartFolder {
                        "Choose the start folder"
                    } else {
                        "Choose favorites folder"
                    };
                    let mut dialog = rfd::FileDialog::new().set_title(title);

                    if start.is_dir() {
                        dialog = dialog.set_directory(&start);
                    }

                    dialog.pick_folder()
                }
                PickTarget::ImageEditor
                | PickTarget::VideoEditor
                | PickTarget::Ffmpeg => {
                    let mut dialog = rfd::FileDialog::new().set_title("Choose the editor program");

                    if let Some(parent) = start.parent().filter(|parent| parent.is_dir()) {
                        dialog = dialog.set_directory(parent);
                    }

                    dialog.pick_file()
                }
            };

            let _ = tx.send(picked);
            thread_ctx.request_repaint();
        });

        self.folder_pick = Some((target, rx));
    }

    pub(crate) fn poll_folder_pick(&mut self) {
        let Some(attempt) = self
            .folder_pick
            .as_ref()
            .map(|(target, rx)| (*target, rx.try_recv()))
        else {
            return;
        };

        match attempt {
            (target, Ok(picked)) => {
                if let Some(path) = picked {
                    let text = path.to_string_lossy().into_owned();

                    match target {
                        PickTarget::FavoritesFolder => self.settings.favorites_dir = text,
                        PickTarget::StartFolder => self.settings.start_folder_path = text,
                        PickTarget::ImageEditor => self.settings.image_editor = text,
                        PickTarget::VideoEditor => self.settings.video_editor = text,
                        PickTarget::Ffmpeg => self.settings.ffmpeg_path = text,
                    }
                }

                self.folder_pick = None;
            }
            (_, Err(TryRecvError::Empty)) => {}
            (_, Err(TryRecvError::Disconnected)) => self.folder_pick = None,
        }
    }

    /// The page in the side panel. Changes apply (and are saved) at once.
    pub(crate) fn settings_page(&mut self, ui: &mut egui::Ui) {
        let mut browse: Option<PickTarget> = None;

        let closed = side_panel_header(ui, |ui| {
            for (tab, name) in [
                (SettingsTab::General, "Settings"),
                (SettingsTab::Controls, "Controls"),
                (SettingsTab::About, "About"),
            ] {
                let text = egui::RichText::new(name).size(15.0);
                ui.selectable_value(&mut self.settings_tab, tab, text);
            }
        });

        // Each tab keeps its own scroll position.
        egui::ScrollArea::vertical()
            .id_salt(("yuva-settings-scroll", self.settings_tab as u8))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Clear of the scroll bar.
                ui.set_max_width(ui.available_width() - 10.0);

                match self.settings_tab {
                    SettingsTab::General => {
                        ui.strong("Background");

                        ui.horizontal_wrapped(|ui| {
                            ui.radio_value(
                                &mut self.settings.background_style,
                                BackgroundStyle::Solid,
                                "Solid color",
                            );
                            ui.radio_value(
                                &mut self.settings.background_style,
                                BackgroundStyle::Checkerboard,
                                "Checkerboard",
                            );
                        });

                        let solid = self.settings.background_style == BackgroundStyle::Solid;

                        ui.add_enabled_ui(solid, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label("Hex color:");

                                ui.add(
                                    egui::TextEdit::singleline(&mut self.settings.background_hex)
                                        .desired_width(80.0)
                                        .char_limit(7)
                                        .hint_text("#000000"),
                                );

                                let parsed = parse_hex_color(&self.settings.background_hex);
                                let (swatch, _) =
                                    ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::hover());

                                ui.painter().rect_filled(
                                    swatch,
                                    3.0,
                                    parsed.unwrap_or(egui::Color32::DARK_GRAY),
                                );

                                if parsed.is_none() {
                                    ui.colored_label(egui::Color32::LIGHT_RED, "Invalid");
                                }

                                if ui.button("Reset").clicked() {
                                    self.settings.background_hex = "#000000".to_owned();
                                }
                            });
                        });

                        ui.add_space(8.0);
                        ui.strong("Window");
                        ui.checkbox(
                            &mut self.settings.system_titlebar,
                            "Use the system titlebar",
                        )
                        .on_hover_text(
                            "Off: Yuva's own titlebar, hidden over pictures and videos until the pointer touches the top edge (Lock or L keeps it).",
                        );
                        ui.checkbox(
                            &mut self.settings.counter_pill,
                            "Image counter in the top-left corner (36 / 8374)",
                        )
                        .on_hover_text(
                            "Shows with the titlebar and for a moment after each image change; its pin keeps it showing until Yuva closes. The titlebar then leaves the count out.",
                        );

                        ui.label("Opens:");
                        ui.horizontal_wrapped(|ui| {
                            ui.radio_value(
                                &mut self.settings.window_start,
                                WindowStart::Remember,
                                "Where it was last",
                            )
                            .on_hover_text("The size and place it had when Yuva last closed");
                            ui.radio_value(
                                &mut self.settings.window_start,
                                WindowStart::Centered,
                                "Centered",
                            )
                            .on_hover_text("In the middle of the main screen, at the size it last had. Takes effect the next time Yuva starts.");
                        });
                        ui.add_enabled_ui(self.settings.window_start == WindowStart::Centered && !self.settings.start_size_always, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label("Centered at most:");
                                ui.add(egui::DragValue::new(&mut self.settings.centered_max_w).range(10.0..=100.0).speed(1.0).suffix(" % wide"));
                                ui.add(egui::DragValue::new(&mut self.settings.centered_max_h).range(10.0..=100.0).speed(1.0).suffix(" % tall"));
                            })
                            .response
                            .on_hover_text("The largest share of the screen a centred window opens at. Takes effect the next time Yuva starts.");
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label(if self.settings.start_size_always { "Opens at:" } else { "Opens at least:" });
                            ui.add(egui::DragValue::new(&mut self.settings.start_min_w).range(MIN_WINDOW_SIZE.x..=10_000.0).speed(5.0).max_decimals(0).suffix(" px wide"));
                            ui.add(egui::DragValue::new(&mut self.settings.start_min_h).range(MIN_WINDOW_SIZE.y..=10_000.0).speed(5.0).max_decimals(0).suffix(" px tall"));

                            // Not while maximised or fullscreen (that's the screen's size), nor from the music window.
                            let (size, filled) = ui.ctx().input(|i| {
                                let viewport = i.viewport();
                                (i.viewport_rect().size(), viewport.maximized == Some(true) || viewport.fullscreen == Some(true))
                            });
                            let usable = !filled && self.music.is_none();

                            if ui
                                .add_enabled(usable, egui::Button::new("Use current"))
                                .on_hover_text("The size this window has right now: resize it to what you like, then click")
                                .on_disabled_hover_text("Needs a picture window that isn't maximised or fullscreen")
                                .clicked()
                            {
                                self.settings.start_min_w = size.x.round().max(MIN_WINDOW_SIZE.x);
                                self.settings.start_min_h = size.y.round().max(MIN_WINDOW_SIZE.y);
                            }
                        })
                        .response
                        .on_hover_text("If the window was last smaller than this, it opens at this size. You can still make it smaller afterwards. Tiled windows and Music mode keep their own size. Takes effect the next time Yuva starts.");
                        ui.checkbox(&mut self.settings.start_size_always, "Always this size")
                            .on_hover_text("Every Yuva opens at exactly the size above, whatever size the last one was closed at (and never maximised). Tiling still goes first: a tiled window takes its half of the screen.");
                        ui.checkbox(&mut self.settings.tile_spawn, "Tile new instances")
                            .on_hover_text("When Yuva is snapped to one side of the screen (or maximised), \"Open in new instance\" opens the new window right on top of it, the same size. Otherwise the setting above applies.");
                        ui.checkbox(&mut self.settings.tile_with_yile, "Tile with Yile")
                            .on_hover_text("When Yile is snapped to one half of the screen, Yuva opens on the other half. With \"Tile new instances\" on too, a snapped Yuva goes first. Yile floating or maximised: Yuva opens as usual. Not for Music mode.");

                        ui.add_space(8.0);
                        ui.strong("Started without a file");
                        ui.label("The folder view opens at:");
                        ui.horizontal_wrapped(|ui| {
                            ui.radio_value(&mut self.settings.start_folder, StartFolder::Home, "Home folder");
                            ui.radio_value(&mut self.settings.start_folder, StartFolder::Fixed, "This folder")
                                .on_hover_text("The folder below");
                            ui.radio_value(&mut self.settings.start_folder, StartFolder::Last, "The last folder")
                                .on_hover_text("Where Yuva was when it last closed");
                        });
                        ui.add_enabled_ui(self.settings.start_folder == StartFolder::Fixed, |ui| {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.settings.start_folder_path)
                                        .desired_width(field_width(ui, BROWSE_WIDTH))
                                        .hint_text("Start folder"),
                                );

                                if ui.button("Browse...").clicked() {
                                    browse = Some(PickTarget::StartFolder);
                                }
                            });
                        });

                        ui.add_space(8.0);
                        ui.strong("Images");
                        ui.checkbox(
                            &mut self.settings.smooth_downscaling,
                            "Smooth large images when zoomed out",
                        );
                        ui.add_enabled_ui(self.settings.smooth_downscaling, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.add_space(18.0);
                                ui.checkbox(
                                    &mut self.settings.hq_downscaling,
                                    "High quality: resample to the exact size on screen",
                                )
                                .on_hover_text(
                                    "Much cleaner fine lines and detail when zoomed out. Kicks in a moment after you stop zooming.",
                                );
                            });
                        });
                        ui.add_space(8.0);
                        ui.strong("Yile");
                        ui.checkbox(
                            &mut self.settings.use_yile_trash,
                            "Delete into Yile's trash instead of the Recycle Bin",
                        )
                        .on_hover_text(
                            "Instant, stays on the same drive, and can be restored from Yile.",
                        );
                        ui.checkbox(
                            &mut self.settings.use_yile_thumbnails,
                            "Show Yile's cached thumbnail while an image loads",
                        );
                        ui.checkbox(
                            &mut self.settings.loose_marker,
                            "Folder view: mark folders that have loose files",
                        )
                        .on_hover_text(
                            "Folders with files directly inside (not only subfolders) get a sheet of paper on their icon, as in Yile. Custom folder icons set in Yile are always shown.",
                        );
                        ui.add_space(8.0);
                        ui.add(
                            egui::Slider::new(&mut self.settings.preload_distance, 0..=6)
                                .text("Images preloaded each side"),
                        );
                        ui.add(
                            egui::Slider::new(&mut self.settings.cache_megabytes, 128..=4096)
                                .text("Image cache (MB)"),
                        );

                        ui.add_space(8.0);
                        ui.strong("Favorites folder");

                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.favorites_dir)
                                    .desired_width(field_width(ui, BROWSE_WIDTH))
                                    .hint_text("Where \"Copy to favorites\" saves"),
                            );

                            if ui.button("Browse...").clicked() {
                                browse = Some(PickTarget::FavoritesFolder);
                            }
                        });

                        ui.add_space(8.0);
                        ui.strong("Open in editor");

                        for (label, target) in [
                            ("Image editor", PickTarget::ImageEditor),
                            ("Video editor", PickTarget::VideoEditor),
                        ] {
                            ui.horizontal(|ui| {
                                let field = if target == PickTarget::ImageEditor {
                                    &mut self.settings.image_editor
                                } else {
                                    &mut self.settings.video_editor
                                };

                                ui.label(format!("{label}:"));
                                ui.add(
                                    egui::TextEdit::singleline(field)
                                        .desired_width(field_width(ui, BROWSE_WIDTH))
                                        .hint_text(if cfg!(windows) { "Path to the program (.exe)" } else { "Program name or path" }),
                                );

                                if ui.button("Browse...").clicked() {
                                    browse = Some(target);
                                }
                            });
                        }

                        ui.add_space(8.0);
                        ui.strong("Convert");

                        ui.horizontal(|ui| {
                            ui.label("ffmpeg:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.settings.ffmpeg_path)
                                    .desired_width(field_width(ui, BROWSE_WIDTH))
                                    .hint_text(if cfg!(windows) { "empty = PATH or next to yuva.exe" } else { "empty = PATH or next to yuva" }),
                            );

                            if ui.button("Browse...").clicked() {
                                browse = Some(PickTarget::Ffmpeg);
                            }
                        });
                        ui.small("Needed for video and animation conversions and the Editor (cutting clips).");
                        ui.checkbox(&mut self.settings.compress_copy, "Copy to clipboard after compressing")
                            .on_hover_text("Right-click > Compress (K) puts the Discord-sized copy on the clipboard, ready to paste");

                        ui.add_space(8.0);
                        ui.strong("Navigation");

                        ui.checkbox(
                            &mut self.settings.wrap_around,
                            "Wrap around at the first and last image",
                        );

                        ui.horizontal_wrapped(|ui| {
                            ui.label("Sort by:");
                            ui.radio_value(&mut self.settings.sort_by, SortBy::Filename, "Filename");
                            ui.radio_value(&mut self.settings.sort_by, SortBy::FileType, "File type");
                            ui.radio_value(&mut self.settings.sort_by, SortBy::MediaType, "Media type")
                                .on_hover_text("Images first, then animated images (GIF, APNG, animated WebP), then videos, then sound files; each by name (as in Yile)");
                            ui.radio_value(&mut self.settings.sort_by, SortBy::Yile, "Same as Yile")
                                .on_hover_text("Each folder in the order Yile shows it: its sort, direction and grouping (follows changes made in Yile)");
                        });

                        #[cfg(windows)]
                        {
                            ui.add_space(8.0);
                            ui.strong("Dragging out");
                            ui.label("Right-click while dragging toggles copy / move:");

                            ui.horizontal_wrapped(|ui| {
                                ui.radio_value(&mut self.settings.drag_toggle, DragToggle::Off, "Off");
                                ui.radio_value(
                                    &mut self.settings.drag_toggle,
                                    DragToggle::ThreadState,
                                    "Thread state",
                                );
                                ui.radio_value(
                                    &mut self.settings.drag_toggle,
                                    DragToggle::KeyInjection,
                                    "Key injection",
                                );
                            });

                            ui.small("If the toggle does nothing, try Key injection.");

                            ui.checkbox(
                                &mut self.settings.keep_playing_while_dragging,
                                "Keep video playing while dragging",
                            )
                            .on_hover_text("The window keeps drawing during a drag. Off: a video lets go of its file and pauses until the drop is over (the old way)");
                        }

                        if video::ENABLED {
                            ui.add_space(8.0);
                            ui.strong("Video");
                            ui.checkbox(
                                &mut self.settings.show_videos,
                                "Show videos (in the folder view and when browsing)",
                            );
                            ui.checkbox(
                                &mut self.settings.include_audio,
                                "Include audio files (listed and played like videos)",
                            );
                            ui.checkbox(&mut self.settings.video_loop, "Loop videos");
                            ui.checkbox(
                                &mut self.settings.video_click_to_pause,
                                "Click a video to play / pause",
                            );
                            ui.checkbox(
                                &mut self.settings.video_hwdec,
                                "Hardware decoding (GPU)",
                            );

                            ui.horizontal(|ui| {
                                ui.label("Extra mpv options:");
                                ui.add(
                                    egui::TextEdit::singleline(
                                        &mut self.settings.video_extra_options,
                                    )
                                    .desired_width(field_width(ui, 0.0))
                                    .hint_text("e.g. audio-buffer=0.05 hr-seek=no"),
                                );
                            });
                            ui.small("Applied the next time a video opens.");
                            ui.checkbox(&mut self.settings.video_muted, "Start muted");
                            ui.add(
                                egui::Slider::new(&mut self.settings.video_volume, 0.0..=100.0)
                                    .text("Volume"),
                            );
                        }
                    }
                    SettingsTab::Controls => {
                        controls_section(ui, "controls-grid", CONTROLS);

                        if video::ENABLED {
                            ui.add_space(12.0);
                            ui.label(egui::RichText::new("Videos").strong().size(15.0));
                            ui.add_space(4.0);
                            controls_section(ui, "controls-grid-video", VIDEO_CONTROLS);

                            ui.add_space(12.0);
                            ui.label(egui::RichText::new("Music mode").strong().size(15.0));
                            ui.label("(Yuva started with sound files)");
                            ui.add_space(4.0);
                            controls_section(ui, "controls-grid-music", MUSIC_CONTROLS);
                        }
                    }
                    SettingsTab::About => self.about_page(ui),
                }

                ui.add_space(12.0);
            });

        if let Some(target) = browse {
            let ctx = ui.ctx().clone();
            self.pick_path(&ctx, target);
        }

        if closed {
            self.close_side_panel();
        }
    }

    fn about_page(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);

        ui.horizontal(|ui| {
            if let Some(icon) = self.app_icon(ui.ctx()) {
                ui.add(egui::Image::new((icon, Vec2::splat(48.0))));
                ui.add_space(6.0);
            }

            ui.vertical(|ui| {
                ui.heading("Yuva");
                ui.label(format!("Version {VERSION}"));
            });
        });

        ui.add_space(10.0);
        ui.label("An image viewer that is nothing but the image.");
    }

    /// Keys while the settings are open (the rest of the app is paused).
    pub(crate) fn handle_settings_keys(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};

        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.close_side_panel();
            return;
        }

        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F1)) {
            self.settings_tab = SettingsTab::Controls;
        }

        // Typing in a text field must not trigger shortcuts.
        if !ctx.egui_wants_keyboard_input() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::S)) {
            self.close_side_panel();
        }
    }
}

/// Room kept after a path field for its Browse button.
const BROWSE_WIDTH: f32 = 84.0;

/// The rest of the row, less `keep`: as much of a long path as fits.
fn field_width(ui: &egui::Ui, keep: f32) -> f32 {
    (ui.available_width() - keep).max(100.0)
}

/// Keys and what they do, in two columns that wrap.
fn controls_section(ui: &mut egui::Ui, id: &str, controls: &[(&str, &str)]) {
    const GAP: f32 = 16.0;

    let keys_width = ((ui.available_width() - GAP) * 0.42).floor();
    let action_width = ui.available_width() - GAP - keys_width;

    egui::Grid::new(id)
        .num_columns(2)
        .striped(true)
        .min_col_width(keys_width)
        .max_col_width(action_width)
        .spacing([GAP, 6.0])
        .show(ui, |ui| {
            for (keys, action) in controls {
                // Both from the top, whichever of the two is longer.
                ui.vertical(|ui| {
                    ui.set_max_width(keys_width);
                    ui.strong(*keys);
                });
                ui.vertical(|ui| {
                    ui.set_max_width(action_width);
                    ui.label(*action);
                });
                ui.end_row();
            }
        });
}

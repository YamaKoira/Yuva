//! The folder view ("Gallery"): a list of the current folder's sub-folders and
//! images / videos, so you can change folders without leaving Yuva.

#[allow(unused_imports)]
use super::*;

const ROW_HEIGHT: f32 = 26.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryKind {
    /// The ".." row that goes up one folder.
    Parent,
    Folder,
    Image,
    Video,
}

pub(crate) struct GalleryEntry {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) kind: EntryKind,
    pub(crate) type_label: String,
    pub(crate) size: Option<u64>,
    pub(crate) modified: Option<std::time::SystemTime>,
}

#[derive(Clone, Copy)]
pub(crate) enum ScrollRequest {
    /// Put the selected row in the middle (opening a folder).
    Center,
    /// Only scroll if the selected row is out of sight (arrow keys).
    Visible,
}

pub(crate) struct Gallery {
    /// The folder being listed.
    pub(crate) dir: PathBuf,
    pub(crate) entries: Vec<GalleryEntry>,
    pub(crate) selected: Option<usize>,
    /// The image the Image button goes back to. Cleared as soon as you move to
    /// another folder inside the gallery (then Image opens that folder's first
    /// image instead).
    pub(crate) return_to: Option<PathBuf>,
    /// Where a video was when the gallery opened, so it can carry on.
    pub(crate) resume: Option<VideoResume>,
    pub(crate) scroll_request: Option<ScrollRequest>,
    pub(crate) scroll_y: f32,
    /// `Some` while the path bar is being edited (typing / pasting a folder).
    pub(crate) path_edit: Option<String>,
    /// Select all the text in the path bar once it has focus.
    pub(crate) path_select: bool,
}

pub(crate) enum GalleryAction {
    OpenDir(PathBuf),
    OpenFile(PathBuf),
    /// A path typed into the path bar.
    GoTo(String),
    Image,
    Relist,
}

fn entry_action(entry: &GalleryEntry) -> GalleryAction {
    match entry.kind {
        EntryKind::Image | EntryKind::Video => GalleryAction::OpenFile(entry.path.clone()),
        EntryKind::Parent | EntryKind::Folder => GalleryAction::OpenDir(entry.path.clone()),
    }
}

/// ".." first, then folders by name, then the media files in the chosen sort
/// order (Settings > Sort by).
pub(crate) fn list_gallery(dir: &Path) -> Vec<GalleryEntry> {
    let mut folders: Vec<GalleryEntry> = Vec::new();
    let mut files: Vec<GalleryEntry> = Vec::new();

    match fs::read_dir(dir) {
        Ok(read) => {
            for entry in read.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();

                let (is_dir, is_file) = match entry.file_type() {
                    Ok(kind) if kind.is_symlink() => (path.is_dir(), path.is_file()),
                    Ok(kind) => (kind.is_dir(), kind.is_file()),
                    Err(_) => (false, false),
                };

                if is_dir {
                    if name.starts_with('.') {
                        continue;
                    }

                    let modified = entry.metadata().ok().and_then(|data| data.modified().ok());

                    folders.push(GalleryEntry {
                        path,
                        name,
                        kind: EntryKind::Folder,
                        type_label: "Folder".to_owned(),
                        size: None,
                        modified,
                    });
                } else if is_file && supported_image(&path) {
                    let metadata = entry.metadata().ok();
                    let modified = metadata.as_ref().and_then(|data| data.modified().ok());
                    let size = metadata.as_ref().map(|data| data.len());

                    let kind = if video::is_video_path(&path) {
                        EntryKind::Video
                    } else {
                        EntryKind::Image
                    };

                    let type_label = path
                        .extension()
                        .map(|extension| extension.to_string_lossy().to_uppercase())
                        .unwrap_or_default();

                    files.push(GalleryEntry {
                        path,
                        name,
                        kind,
                        type_label,
                        size,
                        modified,
                    });
                }
            }
        }
        Err(error) => {
            tracing::error!(
                directory = %dir.display(),
                error = %error,
                "Could not read directory for the gallery"
            );
        }
    }

    folders.sort_by_cached_key(|entry| (entry.name.to_lowercase(), entry.name.clone()));
    files.sort_by_cached_key(|entry| file_sort_key(&entry.path));

    let mut entries = Vec::with_capacity(folders.len() + files.len() + 1);

    if let Some(parent) = dir.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        entries.push(GalleryEntry {
            path: parent.to_path_buf(),
            name: "..".to_owned(),
            kind: EntryKind::Parent,
            type_label: String::new(),
            size: None,
            modified: None,
        });
    }

    entries.extend(folders);
    entries.extend(files);
    entries
}

fn short_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

    let mut value = bytes as f64;
    let mut unit = 0;

    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn short_time(time: std::time::SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(time)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

/// Right edges of the Date / Size / Type columns (narrow windows drop the
/// columns they have no room for) and where the name has to stop.
struct Columns {
    date: Option<f32>,
    size: Option<f32>,
    kind: Option<f32>,
    name_right: f32,
}

fn columns(right: f32, total_width: f32) -> Columns {
    let mut edge = right - 14.0;

    let mut take = |show: bool, width: f32| -> Option<f32> {
        if show {
            let x = edge;
            edge -= width + 12.0;
            Some(x)
        } else {
            None
        }
    };

    let date = take(total_width > 620.0, 130.0);
    let size = take(total_width > 460.0, 80.0);
    let kind = take(total_width > 360.0, 70.0);

    Columns {
        date,
        size,
        kind,
        name_right: edge - 4.0,
    }
}

const PATH_BAR_HEIGHT: f32 = 28.0;
const CRUMB_SEPARATOR: f32 = 16.0;
const CRUMB_MORE: f32 = 30.0;

/// One clickable folder name in the path bar. Returns true when clicked.
fn crumb(
    ui: &egui::Ui,
    painter: &egui::Painter,
    bar: Rect,
    id: egui::Id,
    x: &mut f32,
    width: f32,
    label: &str,
) -> bool {
    let rect = Rect::from_min_size(
        Pos2::new(*x, bar.top() + 3.0),
        Vec2::new(width, bar.height() - 6.0),
    );

    let response = ui.interact(rect, id, egui::Sense::click());

    if response.hovered() {
        painter.rect_filled(rect, 3.0, egui::Color32::from_gray(66));
    }

    painter.text(
        Pos2::new(rect.left() + 7.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(15.0),
        egui::Color32::from_gray(230),
    );

    *x += width;
    response.clicked()
}

/// The path bar: the folder as clickable parts (click one to jump back that
/// far), or, after clicking empty space in it, a text box to type or paste a
/// folder into.
fn path_bar(
    ui: &mut egui::Ui,
    dir: &Path,
    edit: &mut Option<String>,
    select_pending: &mut bool,
) -> Option<GalleryAction> {
    let width = (ui.available_width() - 8.0).max(80.0);
    let mut action = None;

    if let Some(text) = edit.as_mut() {
        let output = egui::TextEdit::singleline(text)
            .desired_width(width)
            .margin(Vec2::new(8.0, 5.0))
            .show(ui);

        let response = output.response.clone();

        if *select_pending {
            *select_pending = false;
            response.request_focus();

            // Highlight everything, so typing or pasting replaces it.
            let end = text.chars().count();
            let mut state = output.state;
            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(end),
            )));
            state.store(ui.ctx(), response.id);
        }

        let escape = response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape));

        if response.lost_focus() || escape {
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));

            if enter && !escape {
                action = Some(GalleryAction::GoTo(text.clone()));
            }

            *edit = None;
        }

        return action;
    }

    let (bar, bar_response) =
        ui.allocate_exact_size(Vec2::new(width, PATH_BAR_HEIGHT), egui::Sense::click());
    let painter = ui.painter().with_clip_rect(bar);
    painter.rect_filled(bar, 4.0, egui::Color32::from_gray(36));

    let mut segments: Vec<(String, PathBuf)> = dir
        .ancestors()
        .filter(|ancestor| !ancestor.as_os_str().is_empty())
        .map(|ancestor| {
            let label = match ancestor.file_name() {
                Some(name) => name.to_string_lossy().into_owned(),
                None => ancestor.display().to_string(),
            };

            (label, ancestor.to_path_buf())
        })
        .collect();
    segments.reverse();

    let font = FontId::proportional(15.0);
    let widths: Vec<f32> = segments
        .iter()
        .map(|(label, _)| {
            painter
                .layout_no_wrap(label.clone(), font.clone(), egui::Color32::WHITE)
                .size()
                .x
                + 14.0
        })
        .collect();

    // Show as many of the last folders as fit; the rest hide behind "...".
    let room = bar.width() - 12.0;
    let mut first = segments.len();
    let mut used = 0.0;

    for index in (0..segments.len()).rev() {
        let need = widths[index]
            + if index + 1 < segments.len() {
                CRUMB_SEPARATOR
            } else {
                0.0
            };
        let reserve = if index > 0 { CRUMB_MORE } else { 0.0 };

        if first < segments.len() && used + need + reserve > room {
            break;
        }

        used += need;
        first = index;
    }

    let mut x = bar.left() + 6.0;
    let mut clicked: Option<PathBuf> = None;
    let dim = egui::Color32::from_gray(130);

    if first > 0 && first <= segments.len() {
        if crumb(ui, &painter, bar, ui.id().with("crumb-more"), &mut x, CRUMB_MORE, "...") {
            clicked = Some(segments[first - 1].1.clone());
        }
    }

    for index in first..segments.len() {
        let (label, path) = &segments[index];

        if crumb(
            ui,
            &painter,
            bar,
            ui.id().with(("crumb", index)),
            &mut x,
            widths[index],
            label,
        ) && path != dir
        {
            clicked = Some(path.clone());
        }

        if index + 1 < segments.len() {
            painter.text(
                Pos2::new(x + CRUMB_SEPARATOR / 2.0, bar.center().y),
                Align2::CENTER_CENTER,
                "\u{203A}",
                font.clone(),
                dim,
            );
            x += CRUMB_SEPARATOR;
        }
    }

    if let Some(path) = clicked {
        action = Some(GalleryAction::OpenDir(path));
    } else if bar_response.clicked() {
        *edit = Some(dir.display().to_string());
        *select_pending = true;
    }

    action
}

impl Yuva {
    /// Open the folder view. `up` starts one folder higher than the current
    /// image's folder (the Up button).
    pub(crate) fn open_gallery(&mut self, ctx: &egui::Context, up: bool) {
        if self.gallery.is_some() {
            return;
        }

        let Some(current) = self.files.get(self.current_file).cloned() else {
            return;
        };

        let Some(file_dir) = current.parent().map(Path::to_path_buf) else {
            return;
        };

        let dir = if up {
            match file_dir.parent().filter(|parent| !parent.as_os_str().is_empty()) {
                Some(parent) => parent.to_path_buf(),
                None => {
                    self.set_notice("Already at the top", NOTICE_SHORT);
                    ctx.request_repaint();
                    return;
                }
            }
        } else {
            file_dir.clone()
        };

        // A playing video lets go of its file and carries on when you come back.
        let resume = self.release_video();

        let entries = list_gallery(&dir);
        let wanted = if up { &file_dir } else { &current };
        let selected = entries.iter().position(|entry| &entry.path == wanted);

        tracing::info!(directory = %dir.display(), up, "Opening gallery");

        self.gallery = Some(Gallery {
            dir,
            entries,
            selected,
            return_to: Some(current),
            resume,
            scroll_request: Some(ScrollRequest::Center),
            scroll_y: 0.0,
            path_edit: None,
            path_select: false,
        });

        ctx.request_repaint();
    }

    /// The last image of a folder went away (moved, deleted): show the folder
    /// view instead of an empty window, so you can pick another folder.
    pub(crate) fn open_empty_gallery(&mut self, ctx: &egui::Context, dir: &Path) {
        if self.gallery.is_some() {
            self.relist_gallery();
            return;
        }

        let entries = list_gallery(dir);
        let selected = entries
            .iter()
            .position(|entry| entry.kind != EntryKind::Parent)
            .or(if entries.is_empty() { None } else { Some(0) });

        tracing::info!(directory = %dir.display(), "Folder is empty, opening gallery");

        self.gallery = Some(Gallery {
            dir: dir.to_path_buf(),
            entries,
            selected,
            return_to: None,
            resume: None,
            scroll_request: Some(ScrollRequest::Center),
            scroll_y: 0.0,
            path_edit: None,
            path_select: false,
        });

        self.set_notice("No images left in this folder", NOTICE_ERROR);
        ctx.request_repaint();
    }

    /// Show another folder inside the gallery.
    pub(crate) fn gallery_enter_dir(&mut self, ctx: &egui::Context, path: &Path) {
        let previous = self.gallery.as_ref().map(|gallery| gallery.dir.clone());
        let entries = list_gallery(path);

        // Going up: select the folder we just left. Going down: the first row
        // that isn't "..".
        let selected = previous
            .and_then(|previous| {
                entries.iter().position(|entry| {
                    entry.kind == EntryKind::Folder && previous.starts_with(&entry.path)
                })
            })
            .or_else(|| {
                entries
                    .iter()
                    .position(|entry| entry.kind != EntryKind::Parent)
            })
            .or(if entries.is_empty() { None } else { Some(0) });

        if let Some(gallery) = self.gallery.as_mut() {
            gallery.dir = path.to_path_buf();
            gallery.entries = entries;
            gallery.selected = selected;
            gallery.return_to = None;
            gallery.scroll_request = Some(ScrollRequest::Center);
        }

        ctx.request_repaint();
    }

    /// Re-read the folder being listed, keeping the selection where possible.
    pub(crate) fn relist_gallery(&mut self) {
        let Some(gallery) = self.gallery.as_mut() else {
            return;
        };

        let keep = gallery
            .selected
            .and_then(|index| gallery.entries.get(index))
            .map(|entry| entry.path.clone());

        gallery.entries = list_gallery(&gallery.dir);
        gallery.selected = keep
            .and_then(|path| gallery.entries.iter().position(|entry| entry.path == path))
            .or(if gallery.entries.is_empty() { None } else { Some(0) });
    }

    /// The Image button: back to the image you came from, or (after moving to
    /// another folder) the first image of the folder on screen.
    pub(crate) fn gallery_back_to_image(&mut self, ctx: &egui::Context) {
        let Some(gallery) = self.gallery.as_ref() else {
            return;
        };

        let return_to = gallery.return_to.clone();
        let dir = gallery.dir.clone();
        let shown = self.files.get(self.current_file).cloned();

        match return_to {
            Some(path) if path.exists() && shown.as_ref() == Some(&path) => {
                // Still on screen underneath: just uncover it.
                let resume = self.gallery.take().and_then(|gallery| gallery.resume);

                if let Some(resume) = resume {
                    self.resume_video(ctx, resume);
                }

                ctx.request_repaint();
            }
            Some(path) if path.exists() => self.open_path(ctx, &path),
            _ => match first_image_in(&dir) {
                Some(first) => self.open_path(ctx, &first),
                None => {
                    self.set_notice("No images in this folder", NOTICE_SHORT);
                    ctx.request_repaint();
                }
            },
        }
    }

    pub(crate) fn apply_gallery_action(&mut self, ctx: &egui::Context, action: GalleryAction) {
        match action {
            GalleryAction::OpenDir(path) => self.gallery_enter_dir(ctx, &path),
            GalleryAction::OpenFile(path) => {
                let is_return = self
                    .gallery
                    .as_ref()
                    .and_then(|gallery| gallery.return_to.as_ref())
                    == Some(&path);

                if is_return {
                    self.gallery_back_to_image(ctx);
                } else {
                    // open_path closes the gallery.
                    self.open_path(ctx, &path);
                }
            }
            GalleryAction::GoTo(text) => {
                // Explorer's "Copy as path" wraps the path in quotes.
                let cleaned = text.trim().trim_matches('"').trim().to_owned();

                if cleaned.is_empty() {
                    return;
                }

                let path = PathBuf::from(&cleaned);

                if path.is_dir() {
                    let path = fs::canonicalize(&path).map(normalize_path).unwrap_or(path);
                    self.gallery_enter_dir(ctx, &path);
                } else if path.is_file() {
                    if supported_image(&path) {
                        self.open_path(ctx, &path);
                    } else if let Some(parent) =
                        path.parent().filter(|parent| !parent.as_os_str().is_empty())
                    {
                        let parent = parent.to_path_buf();
                        self.gallery_enter_dir(ctx, &parent);
                    }
                } else {
                    self.set_notice("Folder not found", NOTICE_ERROR);
                    ctx.request_repaint();
                }
            }
            GalleryAction::Image => self.gallery_back_to_image(ctx),
            GalleryAction::Relist => {
                self.relist_gallery();
                ctx.request_repaint();
            }
        }
    }

    /// Keys while the folder view is open.
    pub(crate) fn handle_gallery_keys(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};

        let (up, down, page_up, page_down, home, end, enter, back, close, settings, controls, refresh) =
            ctx.input_mut(|i| {
                (
                    i.consume_key(Modifiers::NONE, Key::ArrowUp),
                    i.consume_key(Modifiers::NONE, Key::ArrowDown),
                    i.consume_key(Modifiers::NONE, Key::PageUp),
                    i.consume_key(Modifiers::NONE, Key::PageDown),
                    i.consume_key(Modifiers::NONE, Key::Home),
                    i.consume_key(Modifiers::NONE, Key::End),
                    i.consume_key(Modifiers::NONE, Key::Enter),
                    i.consume_key(Modifiers::NONE, Key::Backspace),
                    i.consume_key(Modifiers::NONE, Key::G),
                    i.consume_key(Modifiers::NONE, Key::S),
                    i.consume_key(Modifiers::NONE, Key::F1),
                    i.consume_key(Modifiers::NONE, Key::F5),
                )
            });

        if settings {
            self.open_settings(SettingsTab::General);
        }
        if controls {
            self.open_settings(SettingsTab::Controls);
        }

        let mut action: Option<GalleryAction> = None;

        if let Some(gallery) = self.gallery.as_mut() {
            let count = gallery.entries.len();

            if count > 0 {
                let current = gallery.selected.unwrap_or(0) as isize;

                let target = if up {
                    Some(current - 1)
                } else if down {
                    Some(current + 1)
                } else if page_up {
                    Some(current - 10)
                } else if page_down {
                    Some(current + 10)
                } else if home {
                    Some(0)
                } else if end {
                    Some(count as isize - 1)
                } else {
                    None
                };

                if let Some(target) = target {
                    gallery.selected = Some(target.clamp(0, count as isize - 1) as usize);
                    gallery.scroll_request = Some(ScrollRequest::Visible);
                }

                if enter {
                    if let Some(entry) = gallery.selected.and_then(|index| gallery.entries.get(index)) {
                        action = Some(entry_action(entry));
                    }
                }
            }

            if back {
                if let Some(parent) = gallery.dir.parent().filter(|parent| !parent.as_os_str().is_empty()) {
                    action = Some(GalleryAction::OpenDir(parent.to_path_buf()));
                }
            }
        }

        if close {
            action = Some(GalleryAction::Image);
        }
        if refresh {
            action = Some(GalleryAction::Relist);
        }

        if let Some(action) = action {
            self.apply_gallery_action(ctx, action);
        }

        ctx.request_repaint();
    }

    pub(crate) fn show_gallery(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();

        let Some(mut gallery) = self.gallery.take() else {
            return;
        };

        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, egui::Color32::from_gray(24));

        // Status text ("No images in this folder", ...) from navigation.
        if let Some(expires_at) = self.notice.as_ref().map(|(_, at)| *at) {
            let now = Instant::now();

            if now >= expires_at {
                self.notice = None;
            } else {
                ctx.request_repaint_after(expires_at - now);
            }
        }

        let notice = self.notice.as_ref().map(|(text, _)| text.clone());
        let mut action: Option<GalleryAction> = None;

        // Toolbar: Up, Refresh, Image, then the path bar.
        let mut path_edit = gallery.path_edit.take();
        let mut select_pending = std::mem::take(&mut gallery.path_select);

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);

            let parent = gallery
                .dir
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(Path::to_path_buf);

            if ui
                .add_enabled(parent.is_some(), egui::Button::new("Up"))
                .on_hover_text("Up one folder (Backspace)")
                .clicked()
            {
                if let Some(parent) = parent {
                    action = Some(GalleryAction::OpenDir(parent));
                }
            }

            if ui.button("Refresh").on_hover_text("Re-read the folder (F5)").clicked() {
                action = Some(GalleryAction::Relist);
            }

            if ui.button("Image").on_hover_text("Back to the image (G)").clicked() {
                action = Some(GalleryAction::Image);
            }

            if let Some(text) = &notice {
                ui.colored_label(egui::Color32::from_rgb(240, 200, 120), text);
            }

            if let Some(bar_action) =
                path_bar(ui, &gallery.dir, &mut path_edit, &mut select_pending)
            {
                action = Some(bar_action);
            }
        });

        gallery.path_edit = path_edit;
        gallery.path_select = select_pending;

        // From here on rows touch each other.
        ui.add_space(6.0);
        ui.spacing_mut().item_spacing.y = 0.0;

        // Column headings.
        let width = ui.available_width();
        let (header, _) = ui.allocate_exact_size(Vec2::new(width, 22.0), egui::Sense::hover());
        let cols = columns(header.right(), width);

        {
            let painter = ui.painter().clone();
            let heading = egui::Color32::from_gray(150);
            let font = FontId::proportional(13.0);

            painter.rect_filled(header, 0.0, egui::Color32::from_gray(34));
            painter.text(
                Pos2::new(header.left() + 36.0, header.center().y),
                Align2::LEFT_CENTER,
                "Name",
                font.clone(),
                heading,
            );

            for (edge, label) in [(cols.kind, "Type"), (cols.size, "Size"), (cols.date, "Modified")] {
                if let Some(x) = edge {
                    painter.text(
                        Pos2::new(x, header.center().y),
                        Align2::RIGHT_CENTER,
                        label,
                        font.clone(),
                        heading,
                    );
                }
            }
        }

        if gallery.entries.is_empty() {
            ui.add_space(16.0);
            ui.vertical_centered(|ui| {
                ui.label("Nothing to show in this folder");
            });
        }

        // The list. Only the visible rows are built, so huge folders stay fast.
        let mut area = egui::ScrollArea::vertical()
            .id_salt("gallery-list")
            .auto_shrink([false, false]);

        if let (Some(request), Some(selected)) = (gallery.scroll_request.take(), gallery.selected) {
            let view_height = ui.available_height();
            let top = selected as f32 * ROW_HEIGHT;
            let bottom = top + ROW_HEIGHT;

            let target = match request {
                ScrollRequest::Center => (top - view_height / 2.0 + ROW_HEIGHT / 2.0).max(0.0),
                ScrollRequest::Visible => {
                    if top < gallery.scroll_y {
                        top
                    } else if bottom > gallery.scroll_y + view_height {
                        bottom - view_height
                    } else {
                        gallery.scroll_y
                    }
                }
            };

            area = area.vertical_scroll_offset(target);
        }

        let output = area.show_rows(ui, ROW_HEIGHT, gallery.entries.len(), |ui, range| {
            for index in range {
                let Some(entry) = gallery.entries.get(index) else {
                    continue;
                };

                let (row, response) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), ROW_HEIGHT),
                    egui::Sense::click(),
                );

                let fill = if gallery.selected == Some(index) {
                    egui::Color32::from_rgb(46, 72, 120)
                } else if response.hovered() {
                    egui::Color32::from_gray(46)
                } else if index % 2 == 1 {
                    egui::Color32::from_gray(28)
                } else {
                    egui::Color32::from_gray(24)
                };

                let painter = ui.painter().clone();
                painter.rect_filled(row, 0.0, fill);

                let icon_color = match entry.kind {
                    EntryKind::Parent => egui::Color32::from_gray(150),
                    EntryKind::Folder => egui::Color32::from_rgb(224, 184, 80),
                    EntryKind::Image => egui::Color32::from_rgb(110, 160, 230),
                    EntryKind::Video => egui::Color32::from_rgb(190, 120, 220),
                };

                let icon = Rect::from_center_size(
                    Pos2::new(row.left() + 22.0, row.center().y),
                    Vec2::new(16.0, 12.0),
                );
                painter.rect_filled(icon, 2.0, icon_color);

                let name_area = Rect::from_min_max(
                    Pos2::new(row.left() + 36.0, row.top()),
                    Pos2::new(cols.name_right.max(row.left() + 40.0), row.bottom()),
                );

                painter.with_clip_rect(name_area).text(
                    Pos2::new(row.left() + 36.0, row.center().y),
                    Align2::LEFT_CENTER,
                    entry.name.as_str(),
                    FontId::proportional(15.0),
                    egui::Color32::from_gray(225),
                );

                let dim = egui::Color32::from_gray(160);
                let small = FontId::proportional(14.0);

                if let Some(x) = cols.kind {
                    painter.text(
                        Pos2::new(x, row.center().y),
                        Align2::RIGHT_CENTER,
                        entry.type_label.as_str(),
                        small.clone(),
                        dim,
                    );
                }

                if let (Some(x), Some(bytes)) = (cols.size, entry.size) {
                    painter.text(
                        Pos2::new(x, row.center().y),
                        Align2::RIGHT_CENTER,
                        short_size(bytes),
                        small.clone(),
                        dim,
                    );
                }

                if let (Some(x), Some(time)) = (cols.date, entry.modified) {
                    painter.text(
                        Pos2::new(x, row.center().y),
                        Align2::RIGHT_CENTER,
                        short_time(time),
                        small.clone(),
                        dim,
                    );
                }

                if response.clicked() {
                    action = Some(entry_action(entry));
                }
            }
        });

        gallery.scroll_y = output.state.offset.y;
        self.gallery = Some(gallery);

        if let Some(action) = action {
            self.apply_gallery_action(&ctx, action);
        }
    }

    /// Settings > Sort by changed: re-order the file list and the folder view.
    pub(crate) fn apply_sort_setting(&mut self, ctx: &egui::Context) {
        let by_type = self.settings.sort_by == SortBy::FileType;

        if by_type == sort_by_type() {
            return;
        }

        set_sort_by_type(by_type);

        let current = self.files.get(self.current_file).cloned();
        sort_files(&mut self.files);

        if let Some(current) = current {
            self.current_file = self
                .files
                .iter()
                .position(|file| file == &current)
                .unwrap_or(0);
        }

        if let Some(wanted) = self.wanted.as_mut() {
            if wanted.index.is_some() {
                wanted.index = self.files.iter().position(|file| file == &wanted.path);
            }
        }

        self.relist_gallery();
        ctx.request_repaint();
    }
}

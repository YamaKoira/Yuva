//! The folder view ("Gallery"): a list of the current folder's sub-folders and
//! images / videos, so you can change folders without leaving Yuva.

#[allow(unused_imports)]
use super::*;

use std::collections::HashSet;

const ROW_HEIGHT: f32 = 26.0;
/// Width of one item in the List layout.
const LIST_CELL: f32 = 240.0;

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
    /// The row with the keyboard cursor.
    pub(crate) selected: Option<usize>,
    /// Everything that is selected (files and folders, never "..").
    pub(crate) selection: HashSet<PathBuf>,
    /// Where Shift+click / Shift+arrows start their range.
    pub(crate) anchor: Option<usize>,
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
    /// Items per row in the List / Icons layouts (from the last frame), for the arrow keys.
    pub(crate) cols: usize,
}

impl Gallery {
    pub(crate) fn new(
        dir: PathBuf,
        entries: Vec<GalleryEntry>,
        selected: Option<usize>,
        return_to: Option<PathBuf>,
        resume: Option<VideoResume>,
    ) -> Self {
        let mut gallery = Gallery {
            dir,
            entries,
            selected: None,
            selection: HashSet::new(),
            anchor: None,
            return_to,
            resume,
            scroll_request: Some(ScrollRequest::Center),
            scroll_y: 0.0,
            path_edit: None,
            path_select: false,
            cols: 1,
        };

        if let Some(index) = selected {
            gallery.select_only(index);
        }

        gallery
    }

    pub(crate) fn select_only(&mut self, index: usize) {
        self.selection.clear();

        if let Some(entry) = self.entries.get(index) {
            if entry.kind != EntryKind::Parent {
                self.selection.insert(entry.path.clone());
            }
        }

        self.selected = Some(index);
        self.anchor = Some(index);
    }

    pub(crate) fn toggle(&mut self, index: usize) {
        if let Some(entry) = self.entries.get(index) {
            if entry.kind != EntryKind::Parent && !self.selection.remove(&entry.path) {
                self.selection.insert(entry.path.clone());
            }
        }

        self.selected = Some(index);
        self.anchor = Some(index);
    }

    /// Select from the anchor to `to`. `keep` (Ctrl+Shift) keeps what was
    /// selected before.
    pub(crate) fn select_range(&mut self, to: usize, keep: bool) {
        let from = self.anchor.unwrap_or(to);
        let (low, high) = (from.min(to), from.max(to));

        if !keep {
            self.selection.clear();
        }

        for index in low..=high {
            if let Some(entry) = self.entries.get(index) {
                if entry.kind != EntryKind::Parent {
                    self.selection.insert(entry.path.clone());
                }
            }
        }

        self.selected = Some(to);
    }

    pub(crate) fn select_all(&mut self) {
        self.selection = self
            .entries
            .iter()
            .filter(|entry| entry.kind != EntryKind::Parent)
            .map(|entry| entry.path.clone())
            .collect();

        if self.selected.is_none() && !self.entries.is_empty() {
            self.selected = Some(0);
        }
    }

    pub(crate) fn is_selected(&self, index: usize) -> bool {
        self.entries
            .get(index)
            .is_some_and(|entry| self.selection.contains(&entry.path))
    }

    /// The selected rows, in list order.
    pub(crate) fn selected_entries(&self) -> Vec<&GalleryEntry> {
        self.entries
            .iter()
            .filter(|entry| self.selection.contains(&entry.path))
            .collect()
    }

    /// Selected files and folders.
    pub(crate) fn selected_paths(&self) -> Vec<PathBuf> {
        self.selected_entries()
            .into_iter()
            .map(|entry| entry.path.clone())
            .collect()
    }

    /// Selected images and videos only.
    pub(crate) fn selected_files(&self) -> Vec<PathBuf> {
        self.selected_entries()
            .into_iter()
            .filter(|entry| matches!(entry.kind, EntryKind::Image | EntryKind::Video))
            .map(|entry| entry.path.clone())
            .collect()
    }
}

pub(crate) enum GalleryAction {
    OpenDir(PathBuf),
    OpenFile(PathBuf),
    /// A path typed into the path bar.
    GoTo(String),
    Image,
    Relist,
    NewInstance(PathBuf),
    /// Sound files to Music mode: play now (false) or add to the queue (true).
    Music(Vec<PathBuf>, bool),
    Favorite(Vec<PathBuf>),
    Rotate(Vec<PathBuf>, bool),
    Edit(Vec<PathBuf>),
    Rename(PathBuf),
    /// Files, and whether to delete for good (otherwise: to the trash).
    Delete(Vec<PathBuf>, bool),
    CopyPath(Vec<PathBuf>),
    Reveal(PathBuf),
    Properties(PathBuf),
    /// Make "New folder" here and rename it.
    NewFolder,
    /// Files and folders to the clipboard; true = cut (the paste moves them).
    Clipboard(Vec<PathBuf>, bool),
    /// Paste files from the clipboard into the folder on screen.
    Paste,
    /// Copy (false) or move (true) to a folder picked in a dialog.
    SendTo(Vec<PathBuf>, bool),
    /// Copies next to the originals ("name (2).png").
    Duplicate(Vec<PathBuf>),
    /// "Follow Yile" on / off.
    Follow,
}

/// What happened to one row this frame.
#[derive(Clone, Copy)]
enum RowEvent {
    Click { command: bool, shift: bool },
    Open,
    Secondary,
    DragStart,
}

/// What the right-click menu needs to know about the selection.
struct MenuInfo {
    /// The only selected row (or the cursor row when nothing is selected).
    single: Option<(PathBuf, EntryKind)>,
    /// Selected images and videos.
    files: Vec<PathBuf>,
    /// Selected files and folders.
    paths: Vec<PathBuf>,
}

fn menu_info(gallery: &Gallery) -> MenuInfo {
    let selected = gallery.selected_entries();

    let files: Vec<PathBuf> = selected
        .iter()
        .filter(|entry| matches!(entry.kind, EntryKind::Image | EntryKind::Video))
        .map(|entry| entry.path.clone())
        .collect();

    let paths: Vec<PathBuf> = selected.iter().map(|entry| entry.path.clone()).collect();

    let single = match selected.len() {
        1 => Some((selected[0].path.clone(), selected[0].kind)),
        0 => gallery
            .selected
            .and_then(|index| gallery.entries.get(index))
            .map(|entry| (entry.path.clone(), entry.kind)),
        _ => None,
    };

    MenuInfo {
        single,
        files,
        paths,
    }
}

fn is_file_kind(kind: EntryKind) -> bool {
    matches!(kind, EntryKind::Image | EntryKind::Video)
}

/// The right-click menu of the folder view.
fn gallery_menu(ui: &mut egui::Ui, info: &MenuInfo, action: &mut Option<GalleryAction>) {
    let count = info.files.len();
    let with_count = |label: &str| {
        if count > 1 {
            format!("{label} ({count})")
        } else {
            label.to_owned()
        }
    };

    if let Some((path, kind)) = &info.single {
        if ui.button("Open").clicked() {
            *action = Some(if is_file_kind(*kind) {
                GalleryAction::OpenFile(path.clone())
            } else {
                GalleryAction::OpenDir(path.clone())
            });
            ui.close();
        }

        if is_file_kind(*kind) && ui.button("Open in new instance").clicked() {
            *action = Some(GalleryAction::NewInstance(path.clone()));
            ui.close();
        }
    }

    // Only on sound files: hand them to Music mode (the Yuva already playing music, or a new one).
    if count > 0 && info.files.iter().all(|path| video::is_audio_path(path)) {
        if ui.button(with_count("Play in Yuva")).clicked() {
            *action = Some(GalleryAction::Music(info.files.clone(), false));
            ui.close();
        }

        if ui.button(with_count("Add to queue")).clicked() {
            *action = Some(GalleryAction::Music(info.files.clone(), true));
            ui.close();
        }
    }

    if count > 0 && ui.button(with_count("Copy to favorites")).clicked() {
        *action = Some(GalleryAction::Favorite(info.files.clone()));
        ui.close();
    }

    // Everything selected (files and folders) for the clipboard and file operations.
    let all = info.paths.len();
    let with_all = |label: &str| {
        if all > 1 {
            format!("{label} ({all})")
        } else {
            label.to_owned()
        }
    };
    let single_renamable = info
        .single
        .as_ref()
        .filter(|(_, kind)| *kind != EntryKind::Parent)
        .filter(|_| all <= 1)
        .map(|(path, _)| path.clone());

    ui.separator();

    if ui.add_enabled(all > 0, egui::Button::new(with_all("Cut")).shortcut_text("Ctrl+X")).clicked() {
        *action = Some(GalleryAction::Clipboard(info.paths.clone(), true));
        ui.close();
    }

    if ui.add_enabled(all > 0, egui::Button::new(with_all("Copy")).shortcut_text("Ctrl+C")).clicked() {
        *action = Some(GalleryAction::Clipboard(info.paths.clone(), false));
        ui.close();
    }

    if ui
        .add_enabled(crate::gallery_ops::clipboard_has_files(), egui::Button::new("Paste").shortcut_text("Ctrl+V"))
        .clicked()
    {
        *action = Some(GalleryAction::Paste);
        ui.close();
    }

    ui.separator();

    ui.menu_button("File operation", |ui| {
        if count > 0 {
            ui.menu_button("Rotate", |ui| {
                if ui.button("Rotate left").clicked() {
                    *action = Some(GalleryAction::Rotate(info.files.clone(), false));
                    ui.close();
                }

                if ui.button("Rotate right").clicked() {
                    *action = Some(GalleryAction::Rotate(info.files.clone(), true));
                    ui.close();
                }
            });

            if ui.button(with_count("Open in external editor")).clicked() {
                *action = Some(GalleryAction::Edit(info.files.clone()));
                ui.close();
            }

            ui.separator();
        }

        if let Some(path) = single_renamable.as_ref() {
            if ui.add(egui::Button::new("Rename").shortcut_text("F2")).clicked() {
                *action = Some(GalleryAction::Rename(path.clone()));
                ui.close();
            }
        }

        if all > 0 {
            if ui.button(with_all("Duplicate")).clicked() {
                *action = Some(GalleryAction::Duplicate(info.paths.clone()));
                ui.close();
            }

            if ui.button(with_all("Copy to folder…")).clicked() {
                *action = Some(GalleryAction::SendTo(info.paths.clone(), false));
                ui.close();
            }

            if ui.button(with_all("Move to folder…")).clicked() {
                *action = Some(GalleryAction::SendTo(info.paths.clone(), true));
                ui.close();
            }

            ui.separator();

            if ui.add(egui::Button::new(with_all("Delete")).shortcut_text("Shift+Del")).clicked() {
                *action = Some(GalleryAction::Delete(info.paths.clone(), true));
                ui.close();
            }

            if ui.add(egui::Button::new(with_all("Move to Trash")).shortcut_text("Del")).clicked() {
                *action = Some(GalleryAction::Delete(info.paths.clone(), false));
                ui.close();
            }
        }
    });

    if ui.add(egui::Button::new("New folder").shortcut_text("Ctrl+Shift+N")).clicked() {
        *action = Some(GalleryAction::NewFolder);
        ui.close();
    }

    if !info.paths.is_empty() {
        ui.separator();

        if ui.button("Copy path").clicked() {
            *action = Some(GalleryAction::CopyPath(info.paths.clone()));
            ui.close();
        }

        if let Some((path, kind)) = &info.single {
            if ui.button("Show in file manager").clicked() {
                *action = Some(GalleryAction::Reveal(path.clone()));
                ui.close();
            }

            if is_file_kind(*kind) && ui.button("Properties (Alt+Enter)").clicked() {
                *action = Some(GalleryAction::Properties(path.clone()));
                ui.close();
            }
        }
    }
}

/// The right-click menu of empty space in the folder view.
fn background_menu(ui: &mut egui::Ui, following: bool, action: &mut Option<GalleryAction>) {
    if ui
        .add_enabled(crate::gallery_ops::clipboard_has_files(), egui::Button::new("Paste").shortcut_text("Ctrl+V"))
        .clicked()
    {
        *action = Some(GalleryAction::Paste);
        ui.close();
    }

    if ui.add(egui::Button::new("New folder").shortcut_text("Ctrl+Shift+N")).clicked() {
        *action = Some(GalleryAction::NewFolder);
        ui.close();
    }

    ui.separator();

    if ui.add(egui::Button::new("Refresh").shortcut_text("F5")).clicked() {
        *action = Some(GalleryAction::Relist);
        ui.close();
    }

    ui.separator();

    let mut follow = following;
    if ui.checkbox(&mut follow, "Follow Yile").on_hover_text(FOLLOW_TIP).clicked() {
        *action = Some(GalleryAction::Follow);
        ui.close();
    }
}

/// What "Follow Yile" does, wherever it can be switched on.
pub(crate) const FOLLOW_TIP: &str = "Show whatever you select in Yile, in this window only";

/// The folder view's toolbar has room for "Follow Yile" from this width on (it's in the right-click menu too).
const FOLLOW_BUTTON_FROM: f32 = 640.0;

/// Yile where its install.sh puts it, or anywhere else on PATH.
#[cfg(not(windows))]
fn find_yile() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/bin"));
    home.into_iter().chain(std::env::split_paths(&path)).map(|dir| dir.join("yile")).find(|exe| exe.is_file())
}

/// Select the file in Yile when it is installed (it highlights the file), otherwise in Explorer (Windows), or the
/// desktop's own file manager (Linux; if that can't be asked, its folder is opened).
fn reveal_in_file_manager(path: &Path) {
    #[cfg(windows)]
    {
        // Where Yile's install.bat puts it.
        let yile = std::env::var_os("LOCALAPPDATA")
            .map(|dir| PathBuf::from(dir).join("Programs").join("Yile").join("yile.exe"))
            .filter(|exe| exe.is_file());
        if let Some(yile) = yile {
            if std::process::Command::new(yile).arg("--tab").arg(path).spawn().is_ok() {
                return;
            }
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        let _ = std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn();
    }

    #[cfg(not(windows))]
    {
        let path = path.to_path_buf();
        std::thread::spawn(move || {
            use std::process::{Command, Stdio};
            let run = |command: &mut Command| {
                command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|status| status.success())
            };
            if find_yile().is_some_and(|yile| run(Command::new(yile).arg("--tab").arg(&path))) {
                return;
            }
            #[cfg(target_os = "linux")]
            if run(Command::new("dbus-send")
                .args(["--session", "--print-reply", "--dest=org.freedesktop.FileManager1", "/org/freedesktop/FileManager1"])
                .arg("org.freedesktop.FileManager1.ShowItems")
                .arg(format!("array:string:{}", crate::wl_dnd::path_to_uri(&path)))
                .arg("string:"))
            {
                return;
            }
            let folder = if path.is_dir() { path.as_path() } else { path.parent().unwrap_or(&path) };
            run(Command::new("xdg-open").arg(folder));
        });
    }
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

    folders.sort_by_cached_key(|entry| FileKey::name(&entry.name));
    if sort_mode_is(SortBy::Yile) {
        let mut paths: Vec<PathBuf> = files.iter().map(|entry| entry.path.clone()).collect();
        sort_files(&mut paths);
        let rank: std::collections::HashMap<&PathBuf, usize> =
            paths.iter().enumerate().map(|(index, path)| (path, index)).collect();
        files.sort_by_cached_key(|entry| rank.get(&entry.path).copied().unwrap_or(usize::MAX));
    } else {
        files.sort_by_cached_key(|entry| file_sort_key(&entry.path));
    }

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

/// `text` on one line, cut with "…" to fit `width`.
pub(crate) fn elided(painter: &egui::Painter, text: &str, width: f32, font: FontId, color: egui::Color32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), egui::TextFormat::simple(font, color));
    job.wrap = egui::text::TextWrapping {
        max_width: width.max(10.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('\u{2026}'),
    };
    painter.layout_job(job)
}

/// A small play triangle in the corner of a video thumbnail.
fn paint_play_mark(painter: &egui::Painter, shown: Rect) {
    let r = (shown.width().min(shown.height()) * 0.16).clamp(7.0, 16.0);
    let c = Pos2::new(shown.right() - r - 4.0, shown.bottom() - r - 4.0);
    painter.circle_filled(c, r, egui::Color32::from_black_alpha(150));
    let t = r * 0.5;
    painter.add(egui::Shape::convex_polygon(
        vec![Pos2::new(c.x - t * 0.6, c.y - t), Pos2::new(c.x + t, c.y), Pos2::new(c.x - t * 0.6, c.y + t)],
        egui::Color32::WHITE,
        egui::Stroke::NONE,
    ));
}

const PATH_BAR_HEIGHT: f32 = TOOL_HEIGHT;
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
    reserve_right: f32,
) -> Option<GalleryAction> {
    let width = (ui.available_width() - 8.0 - reserve_right).max(80.0);
    let mut action = None;

    if let Some(text) = edit.as_mut() {
        let output = egui::TextEdit::singleline(text)
            .desired_width(width)
            .min_size(Vec2::new(width, PATH_BAR_HEIGHT))
            .vertical_align(egui::Align::Center)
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
    /// image's folder.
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

        self.gallery = Some(Gallery::new(dir, entries, selected, Some(current), resume));

        ctx.request_repaint();
    }

    /// The last image of a folder went away (moved, deleted): show the folder
    /// view instead of an empty window, so you can pick another folder.
    pub(crate) fn open_empty_gallery(&mut self, ctx: &egui::Context, dir: &Path) {
        self.open_folder_view(ctx, dir, true);
    }

    /// The folder view at `dir`, with nothing to go back to. `emptied`: the
    /// last image of the folder went away (says so).
    pub(crate) fn open_folder_view(&mut self, ctx: &egui::Context, dir: &Path, emptied: bool) {
        if self.gallery.is_some() {
            self.relist_gallery();
            return;
        }

        let entries = list_gallery(dir);
        let selected = entries
            .iter()
            .position(|entry| entry.kind != EntryKind::Parent)
            .or(if entries.is_empty() { None } else { Some(0) });

        tracing::info!(directory = %dir.display(), emptied, "Opening gallery without a file");

        self.gallery = Some(Gallery::new(dir.to_path_buf(), entries, selected, None, None));

        if emptied {
            self.set_notice("No images left in this folder", NOTICE_ERROR);
        }
        ctx.request_repaint();
    }

    /// Where the folder view opens when Yuva starts without a file (Settings >
    /// Started without a file). A folder that's gone falls back to its nearest
    /// existing parent, then the home folder.
    pub(crate) fn start_folder(&self) -> Option<PathBuf> {
        let chosen = match self.settings.start_folder {
            StartFolder::Home => None,
            StartFolder::Fixed => Some(self.settings.start_folder_path.trim()),
            StartFolder::Last => Some(self.settings.last_folder.trim()),
        }
        .filter(|text| !text.is_empty())
        .map(PathBuf::from);

        chosen
            .and_then(|path| path.ancestors().find(|dir| dir.is_dir()).map(Path::to_path_buf))
            .or_else(home_folder)
    }

    /// Keeps `last_folder` pointing at the folder on screen (saved with the settings).
    pub(crate) fn remember_last_folder(&mut self) {
        if self.music.is_some() {
            return;
        }

        let here = match self.gallery.as_ref() {
            Some(gallery) => Some(gallery.dir.clone()),
            None => self
                .files
                .get(self.current_file)
                .and_then(|file| file.parent().map(Path::to_path_buf)),
        };

        if let Some(dir) = here.filter(|dir| !dir.as_os_str().is_empty()) {
            let text = dir.to_string_lossy();

            if self.settings.last_folder != text {
                self.settings.last_folder = text.into_owned();
            }
        }
    }

    /// Show another folder inside the gallery.
    pub(crate) fn gallery_enter_dir(&mut self, ctx: &egui::Context, path: &Path) {
        let previous = self.gallery.as_ref().map(|gallery| gallery.dir.clone());
        let entries = list_gallery(path);

        // Going up: select the folder we just left (or the one that leads to
        // it). Going down: the first row that isn't "..".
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
            gallery.selection.clear();
            gallery.selected = None;
            gallery.anchor = None;

            if let Some(index) = selected {
                gallery.select_only(index);
            }

            gallery.return_to = None;
            gallery.scroll_request = Some(ScrollRequest::Center);
        }

        ctx.request_repaint();
    }

    /// Re-read the folder being listed, keeping the selection where possible.
    pub(crate) fn relist_gallery(&mut self) {
        self.relist_gallery_select(None);
    }

    /// Like `relist_gallery`, and selects `select` (a renamed file, say).
    pub(crate) fn relist_gallery_select(&mut self, select: Option<PathBuf>) {
        let Some(gallery) = self.gallery.as_mut() else {
            return;
        };

        let cursor = gallery
            .selected
            .and_then(|index| gallery.entries.get(index))
            .map(|entry| entry.path.clone());

        gallery.entries = list_gallery(&gallery.dir);

        let existing: HashSet<PathBuf> = gallery
            .entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect();
        gallery.selection.retain(|path| existing.contains(path));

        let cursor = match select {
            Some(path) => {
                gallery.selection.clear();
                gallery.selection.insert(path.clone());
                Some(path)
            }
            None => cursor,
        };

        gallery.selected = cursor
            .and_then(|path| gallery.entries.iter().position(|entry| entry.path == path))
            .or(if gallery.entries.is_empty() { None } else { Some(0) });
        gallery.anchor = gallery.selected;
    }

    /// While files are being moved away by a drag, keep re-reading the folder.
    fn tick_gallery_watch(&mut self, ctx: &egui::Context) {
        let Some((next, until)) = self.gallery_watch else {
            return;
        };

        let now = Instant::now();
        let step = Duration::from_millis(700);

        if now >= until {
            self.gallery_watch = None;
            self.relist_gallery();
            self.refresh_files(ctx, false);
        } else if now >= next {
            self.relist_gallery();
            self.gallery_watch = Some((now + step, until));
            ctx.request_repaint_after(step);
        } else {
            ctx.request_repaint_after(next - now);
        }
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

                // Files may have changed while the folder view was open.
                self.refresh_files(ctx, false);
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

    /// Delete or trash files chosen in the folder view.
    pub(crate) fn delete_paths(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, permanent: bool) {
        // The file of a video that was playing needs a moment to be let go of.
        let resume_path = self
            .gallery
            .as_ref()
            .and_then(|gallery| gallery.resume.as_ref())
            .map(|resume| resume.path.clone());

        let mut deleted: Vec<PathBuf> = Vec::new();
        let mut failed = 0usize;
        let use_yile_trash = self.settings.use_yile_trash;

        // Yile's trash takes them all in one go (its list is written once, not once per file).
        let mut trashed = if use_yile_trash && !permanent {
            crate::yile_link::trash_files(&paths)
        } else {
            Vec::new()
        }
        .into_iter();

        for path in paths {
            let attempts = if resume_path.as_ref() == Some(&path) { 15 } else { 1 };
            let mut result: Result<(), String> = trashed.next().unwrap_or_else(|| Err(String::new()));

            for attempt in 0..attempts {
                if result.is_ok() || (use_yile_trash && !permanent && attempts == 1) {
                    break;
                }

                result = if permanent {
                    if path.is_dir() {
                        fs::remove_dir_all(&path).map_err(|error| error.to_string())
                    } else {
                        fs::remove_file(&path).map_err(|error| error.to_string())
                    }
                } else if use_yile_trash {
                    crate::yile_link::trash_file(&path)
                } else {
                    trash::delete(&path).map_err(|error| error.to_string())
                };

                if result.is_ok() {
                    break;
                }

                if attempt + 1 < attempts {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }

            match result {
                Ok(()) => {
                    tracing::info!(path = %path.display(), permanent, "Deleted from gallery");
                    self.loader.forget(&path);
                    deleted.push(path);
                }
                Err(error) => {
                    failed += 1;
                    tracing::error!(
                        path = %path.display(),
                        permanent,
                        error = %error,
                        "Could not delete from gallery"
                    );
                }
            }
        }

        // Keep the image list of the viewer honest without loading anything
        // (or starting a video) behind the folder view.
        if !deleted.is_empty() {
            let removed: HashSet<&PathBuf> = deleted.iter().collect();
            let current = self.files.get(self.current_file).cloned();

            self.files.retain(|file| !removed.contains(file));

            self.current_file = current
                .and_then(|current| self.files.iter().position(|file| file == &current))
                .unwrap_or_else(|| self.current_file.min(self.files.len().saturating_sub(1)));

            if let Some(gallery) = self.gallery.as_mut() {
                if gallery
                    .resume
                    .as_ref()
                    .is_some_and(|resume| deleted.contains(&resume.path))
                {
                    gallery.resume = None;
                }
            }
        }

        self.relist_gallery();

        let plural = |count: usize| if count == 1 { "file" } else { "files" };

        if failed == 0 {
            let verb = if permanent { "Deleted" } else { "Moved to Trash:" };
            self.set_notice(
                format!("{verb} {} {}", deleted.len(), plural(deleted.len())),
                NOTICE_SHORT,
            );
        } else {
            self.set_notice(
                format!("Could not delete {failed} of {} files", deleted.len() + failed),
                NOTICE_ERROR,
            );
        }

        ctx.request_repaint();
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

                let path = match cleaned.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\'])) {
                    Some(rest) => home_folder().unwrap_or_default().join(rest.trim_start_matches(['/', '\\'])),
                    None => PathBuf::from(&cleaned),
                };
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
                if let Some(icons) = self.gallery_icons.as_mut() {
                    icons.refresh();
                }
                self.relist_gallery();
                ctx.request_repaint();
            }
            GalleryAction::NewInstance(path) => self.open_path_in_new_instance(&path),
            GalleryAction::Music(paths, queue) => self.send_to_music(&paths, queue),
            GalleryAction::Favorite(paths) => self.request_favorite_paths(ctx, paths),
            GalleryAction::Rotate(paths, clockwise) => {
                self.request_rotate_paths(ctx, paths, clockwise)
            }
            GalleryAction::Edit(paths) => self.open_paths_in_editor(ctx, paths),
            GalleryAction::Rename(path) => {
                self.open_rename_path(path);
                ctx.request_repaint();
            }
            GalleryAction::Delete(paths, permanent) => {
                if paths.is_empty() {
                    return;
                }

                if permanent {
                    self.confirm_delete = Some(paths);
                } else {
                    self.delete_paths(ctx, paths, false);
                }

                ctx.request_repaint();
            }
            GalleryAction::CopyPath(paths) => {
                let text = paths
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join("\n");

                ctx.copy_text(text);
                self.set_notice(
                    if paths.len() > 1 { "Paths copied" } else { "Path copied" },
                    NOTICE_SHORT,
                );
                ctx.request_repaint();
            }
            GalleryAction::Reveal(path) => reveal_in_file_manager(&path),
            GalleryAction::Properties(path) => {
                self.open_properties_path(path);
                ctx.request_repaint();
            }
            GalleryAction::NewFolder => {
                let Some(dir) = self.gallery.as_ref().map(|gallery| gallery.dir.clone()) else {
                    return;
                };
                // Name first, like Yile: nothing is made if it's cancelled.
                self.open_new_folder(&dir);
                ctx.request_repaint();
            }
            GalleryAction::Clipboard(paths, cut) => {
                if paths.is_empty() {
                    return;
                }
                match crate::gallery_ops::clipboard_set(&paths, cut) {
                    Ok(()) => {
                        let what = if paths.len() == 1 { "1 item".to_owned() } else { format!("{} items", paths.len()) };
                        self.set_notice(format!("{} {what}", if cut { "Cut" } else { "Copied" }), NOTICE_SHORT);
                    }
                    Err(error) => {
                        tracing::error!(error = %error, "Clipboard failed");
                        self.set_notice(error, NOTICE_ERROR);
                    }
                }
                ctx.request_repaint();
            }
            GalleryAction::Paste => {
                let Some(dir) = self.gallery.as_ref().map(|gallery| gallery.dir.clone()) else {
                    return;
                };
                match crate::gallery_ops::clipboard_get() {
                    Some((paths, cut)) => self.start_transfer(ctx, paths, dir, cut, cut),
                    None => {
                        self.set_notice("Nothing to paste", NOTICE_SHORT);
                        ctx.request_repaint();
                    }
                }
            }
            GalleryAction::SendTo(paths, moving) => {
                if paths.is_empty() || self.transfer_pick.is_some() {
                    return;
                }
                let start = self.gallery.as_ref().map(|gallery| gallery.dir.clone());
                let (tx, rx) = mpsc::channel();
                let thread_ctx = ctx.clone();
                std::thread::spawn(move || {
                    let mut dialog = rfd::FileDialog::new().set_title(if moving { "Move to folder" } else { "Copy to folder" });
                    if let Some(start) = start {
                        dialog = dialog.set_directory(start);
                    }
                    let _ = tx.send(dialog.pick_folder());
                    thread_ctx.request_repaint();
                });
                self.transfer_pick = Some((paths, moving, rx));
            }
            GalleryAction::Follow => self.toggle_follow(ctx),
            GalleryAction::Duplicate(paths) => {
                let Some(dir) = self.gallery.as_ref().map(|gallery| gallery.dir.clone()) else {
                    return;
                };
                self.start_transfer(ctx, paths, dir, false, false);
            }
        }
    }

    /// Copy or move files in the background (see gallery_ops.rs). `from_clipboard`: a cut-and-paste, which empties
    /// the clipboard once the files have moved.
    pub(crate) fn start_transfer(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, dest: PathBuf, moving: bool, from_clipboard: bool) {
        if paths.is_empty() {
            return;
        }
        if self.transfer.is_some() {
            self.set_notice("Still busy with the last copy", NOTICE_SHORT);
            ctx.request_repaint();
            return;
        }

        // A playing video holds its file open, which would block moving it.
        if moving {
            if let Some(gallery) = self.gallery.as_mut() {
                if gallery.resume.as_ref().is_some_and(|resume| paths.contains(&resume.path)) {
                    gallery.resume = None;
                }
            }
        }

        let count = paths.len();
        self.transfer_cut = from_clipboard && moving;
        self.transfer = Some(crate::gallery_ops::start_transfer(ctx, paths, dest, moving));
        self.set_notice(format!("{} {count} item{}…", if moving { "Moving" } else { "Copying" }, if count == 1 { "" } else { "s" }), NOTICE_SHORT);
        ctx.request_repaint();
    }

    /// The folder picked for "Copy / Move to folder…", and finished copies.
    pub(crate) fn poll_transfer(&mut self, ctx: &egui::Context) {
        if let Some((_, _, rx)) = self.transfer_pick.as_ref() {
            match rx.try_recv() {
                Ok(picked) => {
                    if let Some((paths, moving, _)) = self.transfer_pick.take() {
                        if let Some(dest) = picked {
                            self.start_transfer(ctx, paths, dest, moving, false);
                        }
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.transfer_pick = None,
            }
        }

        let Some(task) = self.transfer.as_ref() else {
            return;
        };
        let done = match task.rx.try_recv() {
            Ok(done) => done,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.transfer = None;
                return;
            }
        };
        let dest = task.dest.clone();
        self.transfer = None;

        if std::mem::take(&mut self.transfer_cut) && done.moved && done.failed == 0 {
            crate::gallery_ops::clipboard_clear_cut();
        }

        let showing_dest = self.gallery.as_ref().is_some_and(|gallery| gallery.dir == dest);
        if showing_dest {
            // Select what arrived.
            self.relist_gallery();
            if let Some(gallery) = self.gallery.as_mut() {
                if !done.created.is_empty() {
                    gallery.selection = done.created.iter().cloned().collect();
                    gallery.selected = gallery.entries.iter().position(|entry| done.created.contains(&entry.path)).or(gallery.selected);
                    gallery.anchor = gallery.selected;
                    gallery.scroll_request = Some(ScrollRequest::Visible);
                }
            }
        } else {
            self.relist_gallery();
        }
        self.refresh_files(ctx, false);

        let n = done.created.len();
        let verb = if done.moved { "Moved" } else { "Copied" };
        if done.failed > 0 {
            let reason = done.first_error.unwrap_or_default();
            self.set_notice(format!("{verb} {n}, {} failed: {reason}", done.failed), NOTICE_ERROR);
        } else if n > 0 {
            self.set_notice(format!("{verb} {n} item{}", if n == 1 { "" } else { "s" }), NOTICE_SHORT);
        }
        ctx.request_repaint();
    }

    /// Keys while the folder view is open.
    pub(crate) fn handle_gallery_keys(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};

        // Combinations with modifiers first: the plain keys would match them too.
        let grid = self.settings.gallery_view != GalleryView::Details;
        let (shift_left, shift_right, left, right) = if grid {
            ctx.input_mut(|i| {
                (
                    i.consume_key(Modifiers::SHIFT, Key::ArrowLeft),
                    i.consume_key(Modifiers::SHIFT, Key::ArrowRight),
                    i.consume_key(Modifiers::NONE, Key::ArrowLeft),
                    i.consume_key(Modifiers::NONE, Key::ArrowRight),
                )
            })
        } else {
            (false, false, false, false)
        };
        let (shift_up, shift_down, select_all, alt_enter, shift_delete) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::SHIFT, Key::ArrowUp),
                i.consume_key(Modifiers::SHIFT, Key::ArrowDown),
                i.consume_key(Modifiers::COMMAND, Key::A),
                i.consume_key(Modifiers::ALT, Key::Enter),
                i.consume_key(Modifiers::SHIFT, Key::Delete),
            )
        });

        // On Windows, egui-winit turns Shift+Delete into a Cut event.
        let cut_delete = ctx.input(|i| {
            i.modifiers.shift
                && !i.modifiers.command
                && i.events.iter().any(|event| matches!(event, egui::Event::Cut))
        });

        let (up, down, page_up, page_down, home, end, enter, back, close, settings) =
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
                )
            });

        // Clipboard and New folder (not while typing in the path bar).
        let typing = ctx.egui_wants_keyboard_input();
        let new_folder = !typing && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::N));
        let (copy_event, cut_event, paste_event) = if typing {
            (false, false, false)
        } else {
            ctx.input(|i| {
                let plain_cut = i.modifiers.command && !i.modifiers.shift;
                (
                    i.events.iter().any(|event| matches!(event, egui::Event::Copy)),
                    plain_cut && i.events.iter().any(|event| matches!(event, egui::Event::Cut)),
                    i.events.iter().any(|event| matches!(event, egui::Event::Paste(_))),
                )
            })
        };
        // Ctrl+V with files on the clipboard sends egui nothing: ask the keyboard.
        let paste_keys = crate::gallery_ops::paste_key_pressed(&mut self.paste_key_was_down);
        let paste = !typing && (paste_event || paste_keys);

        let (controls, refresh, delete, insert, rename) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::F1),
                i.consume_key(Modifiers::NONE, Key::F5),
                i.consume_key(Modifiers::NONE, Key::Delete),
                i.consume_key(Modifiers::NONE, Key::Insert),
                i.consume_key(Modifiers::NONE, Key::F2),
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

            if select_all {
                gallery.select_all();
            }

            if count > 0 {
                let current = gallery.selected.unwrap_or(0) as isize;
                // In the List / Icons layouts Up and Down go a whole row.
                let step = if grid { gallery.cols.max(1) as isize } else { 1 };

                let target = if up || shift_up {
                    Some(current - step)
                } else if down || shift_down {
                    Some(current + step)
                } else if left || shift_left {
                    Some(current - 1)
                } else if right || shift_right {
                    Some(current + 1)
                } else if home || page_up {
                    // Page Up / Page Down go all the way, like Home / End.
                    Some(0)
                } else if end || page_down {
                    Some(count as isize - 1)
                } else {
                    None
                };

                if let Some(target) = target {
                    let target = target.clamp(0, count as isize - 1) as usize;

                    if shift_up || shift_down || shift_left || shift_right {
                        gallery.select_range(target, false);
                    } else {
                        gallery.select_only(target);
                    }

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

            let files = gallery.selected_files();
            let paths = gallery.selected_paths();
            let single_file = if gallery.selection.len() == 1 && files.len() == 1 {
                files.first().cloned()
            } else {
                None
            };
            let single_path = if paths.len() == 1 { paths.first().cloned() } else { None };

            if !paths.is_empty() {
                if shift_delete || cut_delete {
                    action = Some(GalleryAction::Delete(paths.clone(), true));
                } else if delete {
                    action = Some(GalleryAction::Delete(paths.clone(), false));
                } else if copy_event {
                    action = Some(GalleryAction::Clipboard(paths.clone(), false));
                } else if cut_event {
                    action = Some(GalleryAction::Clipboard(paths.clone(), true));
                }
            }

            if !files.is_empty() && insert {
                action = Some(GalleryAction::Favorite(files.clone()));
            }

            if rename {
                if let Some(path) = single_path {
                    action = Some(GalleryAction::Rename(path));
                }
            } else if alt_enter {
                if let Some(path) = single_file {
                    action = Some(GalleryAction::Properties(path));
                }
            }
        }

        if new_folder {
            action = Some(GalleryAction::NewFolder);
        } else if paste {
            action = Some(GalleryAction::Paste);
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

    /// Drag the selected files out of the window (Windows only, like in the
    /// image view). With "Keep video playing while dragging" on, the drag runs
    /// on its own thread; otherwise this blocks until the drop is over.
    #[cfg(any(windows, target_os = "linux"))]
    fn start_gallery_drag(
        &mut self,
        ctx: &egui::Context,
        frame: &mut eframe::Frame,
        mode: drag::DragMode,
        inside_pos: Pos2,
        paths: Vec<PathBuf>,
    ) {
        // One drag at a time.
        if self.drag_in_progress() {
            return;
        }

        if cfg!(target_os = "linux") || self.settings.keep_playing_while_dragging {
            tracing::debug!(count = paths.len(), "Starting detached file drag from gallery");

            drag::set_toggle_mode(self.settings.drag_toggle.drag_mode());

            match drag::start_drag_detached(
                frame,
                paths,
                drag::Image::Raw(TRANSPARENT_DRAG_PREVIEW.to_vec()),
            ) {
                Ok(rx) => {
                    self.pending_drag = Some(PendingDrag {
                        rx,
                        kind: DragKind::Gallery,
                        inside_pos,
                        started: Instant::now(),
                    });
                    ctx.request_repaint();
                }
                Err(error) => {
                    tracing::error!(error = %error, "Could not start file drag from gallery");
                    self.set_notice("Could not start drag", NOTICE_ERROR);
                }
            }

            return;
        }

        tracing::debug!(count = paths.len(), mode = ?mode, "Starting native file drag from gallery");
        let window_focused = ctx.input(|i| i.focused);
        let drag_began = Instant::now();

        let drop_result = Arc::new(Mutex::new(None));
        let callback_result = Arc::clone(&drop_result);

        drag::set_toggle_mode(self.settings.drag_toggle.drag_mode());

        let result = drag::start_drag(
            frame,
            drag::DragItem::Files(paths.clone()),
            drag::Image::Raw(TRANSPARENT_DRAG_PREVIEW.to_vec()),
            move |result, _cursor_position| {
                if let Ok(mut stored) = callback_result.lock() {
                    *stored = Some(result);
                }
            },
            drag::Options {
                mode,
                ..Default::default()
            },
        );

        tracing::debug!(
            window_focused,
            drag_duration_ms = drag_began.elapsed().as_millis() as u64,
            ok = result.is_ok(),
            "Gallery drag loop returned"
        );

        // The native drag loop ate the button release; tell egui about it.
        release_stuck_left_button(frame, inside_pos, ctx.pixels_per_point());
        self.ignore_stale_primary = true;

        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();

        match result {
            Ok(()) => {
                let dropped = drop_result
                    .lock()
                    .map(|result| matches!(*result, Some(drag::DragResult::Dropped)))
                    .unwrap_or(false);

                self.gallery_drag_finished(dropped, drag::last_drop_effect());
            }
            Err(error) => {
                tracing::error!(error = %error, "Could not start file drag from gallery");
                self.set_notice("Could not start drag", NOTICE_ERROR);
            }
        }
    }

    /// After a drag out of the folder view (blocking or detached).
    #[cfg(any(windows, target_os = "linux"))]
    pub(crate) fn gallery_drag_finished(&mut self, dropped: bool, effect: u32) {
        tracing::debug!(dropped, effect, "Gallery drag finished");

        // 1 = copy. Anything else may have moved the files away, which can
        // take a while: keep re-reading the folder for a few seconds.
        if dropped && effect != 1 {
            let now = Instant::now();
            self.gallery_watch =
                Some((now + Duration::from_millis(500), now + Duration::from_secs(6)));
        } else {
            self.relist_gallery();
        }
    }

    pub(crate) fn show_gallery(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        self.tick_gallery_watch(&ctx);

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

        // The Image button sits in the top-right corner, exactly where the
        // Gallery button is in the image view.
        let image_size = tool_button_size(ui.painter(), "Image");
        let image_rect = Rect::from_min_size(
            Pos2::new(rect.right() - 12.0 - image_size.x, rect.min.y + 12.0),
            image_size,
        );

        // Toolbar: Up, Refresh, then the path bar.
        let mut path_edit = gallery.path_edit.take();
        let mut select_pending = std::mem::take(&mut gallery.path_select);

        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);

            let parent = gallery
                .dir
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(Path::to_path_buf);

            if tool_button(ui, "Up", false, parent.is_some())
                .on_hover_text("Up one folder (Backspace)")
                .clicked()
            {
                if let Some(parent) = parent {
                    action = Some(GalleryAction::OpenDir(parent));
                }
            }

            if tool_button(ui, "Refresh", false, true).on_hover_text("Re-read the folder (F5)").clicked() {
                action = Some(GalleryAction::Relist);
            }

            ui.add_space(6.0);
            for (view, label, tip) in [
                (GalleryView::Details, "Details", "One row each, with type, size and date"),
                (GalleryView::List, "List", "Small icons side by side"),
                (GalleryView::Icons, "Icons", "Big icons and thumbnails (Ctrl + mouse wheel: size)"),
            ] {
                if tool_button(ui, label, self.settings.gallery_view == view, true).on_hover_text(tip).clicked()
                    && self.settings.gallery_view != view
                {
                    self.settings.gallery_view = view;
                    gallery.scroll_request = Some(ScrollRequest::Center);
                }
            }

            // Without a picture on screen there is no picture menu to switch it on from.
            if rect.width() >= FOLLOW_BUTTON_FROM {
                ui.add_space(6.0);
                if tool_button(ui, "Follow Yile", self.follow.is_some(), true).on_hover_text(FOLLOW_TIP).clicked() {
                    action = Some(GalleryAction::Follow);
                }
            }

            if let Some(bar_action) = path_bar(
                ui,
                &gallery.dir,
                &mut path_edit,
                &mut select_pending,
                image_size.x + 24.0,
            ) {
                action = Some(bar_action);
            }
        });

        gallery.path_edit = path_edit;
        gallery.path_select = select_pending;

        let image_response =
            ui.interact(image_rect, ui.id().with("image-button"), egui::Sense::click());

        paint_tool_button(ui, image_rect, "Image", &image_response, false, true);

        // Messages ("Copied 3 items", "Folder not found"...) in the bottom-left corner, over the list.
        if let Some(text) = &notice {
            let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, ui.id().with("gallery-notice")));
            paint_status_above(&painter, rect.left(), rect.bottom() - 12.0, (rect.width() * 0.75).min(900.0), text);
        }

        if image_response.clicked() {
            action = Some(GalleryAction::Image);
        }

        image_response.on_hover_text("Back to the image (G)");

        // From here on rows touch each other.
        ui.add_space(6.0);
        ui.spacing_mut().item_spacing.y = 0.0;

        let view = self.settings.gallery_view;
        let marker = self.settings.loose_marker;

        // Ctrl + mouse wheel resizes the icons in the Icons layout.
        let zoom = ctx.input(|i| i.zoom_delta());
        if view == GalleryView::Icons && zoom != 1.0 {
            self.settings.gallery_icon_size = (self.settings.gallery_icon_size * zoom).clamp(48.0, 256.0);
        }
        let icon_size = self.settings.gallery_icon_size.clamp(48.0, 256.0).round();

        let mut icons = self
            .gallery_icons
            .take()
            .unwrap_or_else(|| gallery_icons::GalleryIcons::new(&ctx));
        icons.poll(&ctx);
        icons.set_ffmpeg(&self.settings.ffmpeg_path);

        let width = ui.available_width();
        let (cell_w, row_h, per_row) = match view {
            GalleryView::Details => (width, ROW_HEIGHT, 1),
            GalleryView::List => {
                let n = ((width / LIST_CELL).floor() as usize).max(1);
                (width / n as f32, ROW_HEIGHT, n)
            }
            GalleryView::Icons => {
                let n = ((width / (icon_size + 40.0)).floor() as usize).max(1);
                (width / n as f32, icon_size + 46.0, n)
            }
        };
        gallery.cols = per_row;

        // Column headings (Details only).
        let cols = columns(rect.right(), width);
        if view == GalleryView::Details {
            let (header, _) = ui.allocate_exact_size(Vec2::new(width, 22.0), egui::Sense::hover());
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
        } else {
            ui.add_space(4.0);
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
            let top = (selected / per_row) as f32 * row_h;
            let bottom = top + row_h;

            let target = match request {
                ScrollRequest::Center => (top - view_height / 2.0 + row_h / 2.0).max(0.0),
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

        // Empty space: its own right-click menu (the rows, added after, sit on top of it).
        let list_rect = ui.available_rect_before_wrap();
        let background = ui.interact(list_rect, ui.id().with("gallery-background"), egui::Sense::click());
        let following = self.follow.is_some();
        background.context_menu(|ui| background_menu(ui, following, &mut action));

        let menu = menu_info(&gallery);
        let modifiers = ctx.input(|i| i.modifiers);
        let mut row_event: Option<(usize, RowEvent)> = None;
        let rows = gallery.entries.len().div_ceil(per_row);

        let output = area.show_rows(ui, row_h, rows, |ui, range| {
            for row_index in range {
                let (band, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), egui::Sense::hover());

                for col in 0..per_row {
                    let index = row_index * per_row + col;
                    let Some(entry) = gallery.entries.get(index) else {
                        break;
                    };
                    let cell = Rect::from_min_size(
                        Pos2::new(band.left() + col as f32 * cell_w, band.top()),
                        Vec2::new(cell_w, row_h),
                    );

                    // A fixed id per item, so the right-click menu stays open.
                    let response = ui.interact(
                        cell,
                        ui.id().with(("gallery-row", index)),
                        egui::Sense::click_and_drag(),
                    );

                    let selected = gallery.selection.contains(&entry.path);
                    let cursor = gallery.selected == Some(index);

                    // Hover and selection fade in and out (briefly, as in Yile: clicks still feel immediate).
                    let fade_id = egui::Id::new(("yuva-gallery-fade", &entry.path));
                    let hover_t = ctx.animate_bool_with_time(fade_id.with("hover"), response.hovered() && !selected && !cursor, 0.10);
                    let cursor_t = ctx.animate_bool_with_time(fade_id.with("cursor"), cursor && !selected, 0.08);
                    let select_t = ctx.animate_bool_with_time(fade_id.with("select"), selected, 0.08);

                    let painter = ui.painter().clone();
                    let fill_shape = |fill: egui::Color32| {
                        if view == GalleryView::Details {
                            painter.rect_filled(cell, 0.0, fill);
                        } else {
                            painter.rect_filled(cell.shrink(2.0), 6.0, fill);
                        }
                    };

                    if view == GalleryView::Details && index % 2 == 1 {
                        fill_shape(egui::Color32::from_gray(28));
                    }
                    if hover_t > 0.0 {
                        fill_shape(egui::Color32::from_gray(46).gamma_multiply(hover_t));
                    }
                    if cursor_t > 0.0 {
                        fill_shape(egui::Color32::from_rgb(38, 50, 74).gamma_multiply(cursor_t));
                    }
                    if select_t > 0.0 {
                        fill_shape(egui::Color32::from_rgb(46, 72, 120).gamma_multiply(select_t));
                    }

                    let ext = entry
                        .path
                        .extension()
                        .map(|e| e.to_string_lossy().to_lowercase())
                        .unwrap_or_default();
                    let text_color = egui::Color32::from_gray(225);

                    // The icon: folder (custom picture, loose marker), thumbnail, or file-type drawing.
                    let paint_small = |icons: &mut gallery_icons::GalleryIcons, at: Rect| match entry.kind {
                        EntryKind::Parent => icons.paint_parent(&painter, at),
                        EntryKind::Folder => icons.paint_folder(&painter, at, &entry.path, entry.modified, marker, false),
                        EntryKind::Image => gallery_icons::paint_icon(&painter, at, gallery_icons::IconKind::Image, &ext, false, false),
                        EntryKind::Video if video::is_audio_path(&entry.path) => {
                            gallery_icons::paint_icon(&painter, at, gallery_icons::IconKind::Audio, &ext, false, false)
                        }
                        EntryKind::Video => gallery_icons::paint_icon(&painter, at, gallery_icons::IconKind::Video, &ext, false, false),
                    };

                    match view {
                        GalleryView::Details => {
                            let icon = Rect::from_center_size(Pos2::new(cell.left() + 22.0, cell.center().y), Vec2::splat(18.0));
                            paint_small(&mut icons, icon);

                            let name_area = Rect::from_min_max(
                                Pos2::new(cell.left() + 36.0, cell.top()),
                                Pos2::new(cols.name_right.max(cell.left() + 40.0), cell.bottom()),
                            );
                            painter.with_clip_rect(name_area).text(
                                Pos2::new(cell.left() + 36.0, cell.center().y),
                                Align2::LEFT_CENTER,
                                entry.name.as_str(),
                                FontId::proportional(15.0),
                                text_color,
                            );

                            let dim = egui::Color32::from_gray(160);
                            let small = FontId::proportional(14.0);

                            if let Some(x) = cols.kind {
                                painter.text(Pos2::new(x, cell.center().y), Align2::RIGHT_CENTER, entry.type_label.as_str(), small.clone(), dim);
                            }
                            if let (Some(x), Some(bytes)) = (cols.size, entry.size) {
                                painter.text(Pos2::new(x, cell.center().y), Align2::RIGHT_CENTER, short_size(bytes), small.clone(), dim);
                            }
                            if let (Some(x), Some(time)) = (cols.date, entry.modified) {
                                painter.text(Pos2::new(x, cell.center().y), Align2::RIGHT_CENTER, short_time(time), small.clone(), dim);
                            }
                        }
                        GalleryView::List => {
                            let icon = Rect::from_center_size(Pos2::new(cell.left() + 18.0, cell.center().y), Vec2::splat(18.0));
                            paint_small(&mut icons, icon);
                            let galley = elided(&painter, &entry.name, cell.width() - 40.0, FontId::proportional(15.0), text_color);
                            painter.galley(Pos2::new(cell.left() + 32.0, cell.center().y - galley.size().y / 2.0), galley, text_color);
                            if response.hovered() {
                                response.clone().on_hover_text(entry.name.as_str());
                            }
                        }
                        GalleryView::Icons => {
                            let icon = Rect::from_center_size(
                                Pos2::new(cell.center().x, cell.top() + 8.0 + icon_size / 2.0),
                                Vec2::splat(icon_size),
                            );
                            let is_file = matches!(entry.kind, EntryKind::Image | EntryKind::Video);
                            let thumb = if is_file {
                                icons.thumb(&entry.path, entry.size, entry.modified, entry.kind == EntryKind::Video).cloned()
                            } else {
                                None
                            };
                            // Thumbnails fade in as they arrive (those already there when the row scrolls in don't).
                            let thumb_t = ctx.animate_bool_with_time(fade_id.with("thumb"), thumb.is_some(), 0.15);
                            match thumb {
                                Some(tex) => {
                                    let mut faded = painter.clone();
                                    faded.set_opacity(thumb_t);
                                    let shown = gallery_icons::paint_fitted(&faded, icon, &tex, false);
                                    if entry.kind == EntryKind::Video && !video::is_audio_path(&entry.path) {
                                        paint_play_mark(&faded, shown);
                                    }
                                }
                                None => paint_small(&mut icons, icon),
                            }
                            let galley = elided(&painter, &entry.name, cell.width() - 12.0, FontId::proportional(13.0), text_color);
                            painter.galley(
                                Pos2::new(cell.center().x - galley.size().x / 2.0, icon.bottom() + 6.0),
                                galley,
                                text_color,
                            );
                            if response.hovered() {
                                response.clone().on_hover_text(entry.name.as_str());
                            }
                        }
                    }

                    if response.clicked() && self.register_click(index) {
                        row_event = Some((index, RowEvent::Open));
                    } else if response.clicked() {
                        row_event = Some((
                            index,
                            RowEvent::Click {
                                command: modifiers.command,
                                shift: modifiers.shift,
                            },
                        ));
                    } else if response.secondary_clicked() {
                        row_event = Some((index, RowEvent::Secondary));
                    } else if response.drag_started_by(egui::PointerButton::Primary) {
                        row_event = Some((index, RowEvent::DragStart));
                    }

                    response.context_menu(|ui| gallery_menu(ui, &menu, &mut action));
                }
            }
        });

        self.gallery_icons = Some(icons);
        gallery.scroll_y = output.state.offset.y;

        // Selecting: click, Ctrl+click, Shift+click. Right-clicking or dragging
        // a row that isn't selected selects just that row first, like Explorer.
        let mut start_drag_at: Option<Pos2> = None;

        if let Some((index, event)) = row_event {
            match event {
                RowEvent::Click { command, shift } => {
                    if shift {
                        gallery.select_range(index, command);
                    } else if command {
                        gallery.toggle(index);
                    } else {
                        gallery.select_only(index);
                    }
                }
                RowEvent::Open => {
                    if let Some(entry) = gallery.entries.get(index) {
                        action = Some(entry_action(entry));
                    }
                }
                RowEvent::Secondary => {
                    if !gallery.is_selected(index) {
                        gallery.select_only(index);
                    }
                }
                RowEvent::DragStart => {
                    if !gallery.is_selected(index) {
                        gallery.select_only(index);
                    }

                    start_drag_at =
                        Some(ctx.input(|i| i.pointer.hover_pos()).unwrap_or_else(|| rect.center()));
                }
            }
        }

        self.gallery = Some(gallery);

        #[cfg(any(windows, target_os = "linux"))]
        {
            if let Some(position) = start_drag_at {
                let paths = self
                    .gallery
                    .as_ref()
                    .map(|gallery| gallery.selected_paths())
                    .unwrap_or_default();

                if !paths.is_empty() {
                    let mode = if ctx.input(|i| i.modifiers.ctrl) {
                        drag::DragMode::Copy
                    } else {
                        drag::DragMode::Move
                    };

                    self.start_gallery_drag(&ctx, frame, mode, position, paths);
                }
            }
        }

        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = (&frame, start_drag_at);
        }

        if let Some(action) = action {
            self.apply_gallery_action(&ctx, action);
        }
    }

    /// Settings > Video > Show videos changed: list the folder again.
    pub(crate) fn apply_show_videos_setting(&mut self, ctx: &egui::Context) {
        if self.settings.show_videos == video::show_videos()
            && self.settings.include_audio == video::include_audio()
        {
            return;
        }

        // Wait for a running scan to end, so the new list follows the setting.
        if self.wanted.is_some() || self.scan_task.is_some() {
            ctx.request_repaint();
            return;
        }

        video::set_show_videos(self.settings.show_videos);
        video::set_include_audio(self.settings.include_audio);
        self.refresh_files(ctx, false);
        self.relist_gallery();
        ctx.request_repaint();
    }

    /// Settings > Sort by changed: re-order the file list and the folder view.
    /// With "Same as Yile", also when Yile's remembered views change (checked every couple of seconds).
    pub(crate) fn apply_sort_setting(&mut self, ctx: &egui::Context) {
        let yile_changed = self.settings.sort_by == SortBy::Yile && crate::yile_order::take_change();

        if sort_mode_is(self.settings.sort_by) && !yile_changed {
            return;
        }

        set_sort_mode(self.settings.sort_by);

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

/// The user's home folder (%USERPROFILE% on Windows, $HOME elsewhere).
pub(crate) fn home_folder() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
}

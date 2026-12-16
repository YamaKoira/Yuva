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
    // Wayland can't keep a second window above Yuva (or centre it over Yuva),
    // so a separate dialog could vanish behind the picture. Inside the window it
    // always stays on top, opens centred, and can still be moved.
    #[cfg(target_os = "linux")]
    {
        let mut open = true;
        let center = ctx.content_rect().center();
        egui::Window::new(title)
            .id(egui::Id::new(("yuva-dialog", id)))
            .collapsible(false)
            .resizable(resizable)
            .default_size(size)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(center)
            .constrain(true)
            .open(&mut open)
            .show(ctx, content);
        return !open;
    }

    #[allow(unreachable_code)]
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

    keep_on_top_of_yuva(ctx, id, title);

    closed
}

/// Make the dialog an "owned" window of Yuva (on Windows), like a normal
/// dialog: it always stays above Yuva, minimises with it, and can't get lost
/// behind it when Yuva is clicked. Done once per opening: the dialog's window
/// is new each time it opens.
fn keep_on_top_of_yuva(ctx: &egui::Context, id: &str, title: &str) {
    let key = egui::Id::new(("yuva-dialog-owned", id));
    let pass = ctx.cumulative_pass_nr();
    // (owned yet, the pass it was last shown in)
    let (owned, last_seen) = ctx.data(|data| data.get_temp::<(bool, u64)>(key)).unwrap_or((false, 0));

    // Not shown in the previous pass: it was closed, and this is a new window.
    let mut owned = owned && last_seen + 1 >= pass;

    if !owned {
        owned = owner::adopt(title);
    }

    ctx.data_mut(|data| data.insert_temp(key, (owned, pass)));
}

#[cfg(windows)]
mod owner {
    use std::sync::atomic::{AtomicIsize, Ordering};

    static MAIN: AtomicIsize = AtomicIsize::new(0);

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(callback: unsafe extern "system" fn(isize, isize) -> i32, lparam: isize) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn GetWindowTextW(hwnd: isize, buffer: *mut u16, max: i32) -> i32;
        fn GetWindow(hwnd: isize, command: u32) -> isize;
        fn SetWindowLongPtrW(hwnd: isize, index: i32, value: isize) -> isize;
    }

    const GW_OWNER: u32 = 4;
    const GWLP_HWNDPARENT: i32 = -8;

    /// Yuva's own window, once known (0 before the first frame).
    pub(crate) fn main_window() -> isize {
        MAIN.load(Ordering::Relaxed)
    }

    /// Remember Yuva's own window (called from update with the main frame).
    pub(crate) fn remember_main_window(frame: &eframe::Frame) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};

        if MAIN.load(Ordering::Relaxed) != 0 {
            return;
        }

        if let Ok(handle) = frame.window_handle() {
            if let RawWindowHandle::Win32(handle) = handle.as_raw() {
                MAIN.store(handle.hwnd.get(), Ordering::Relaxed);
            }
        }
    }

    struct Search {
        pid: u32,
        title: Vec<u16>,
        main: isize,
        found: Option<isize>,
    }

    unsafe extern "system" fn visit(hwnd: isize, lparam: isize) -> i32 {
        // SAFETY: `lparam` is the pointer to the `Search` passed by `adopt`.
        unsafe {
            let search = &mut *(lparam as *mut Search);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);

            if pid != search.pid || hwnd == search.main {
                return 1;
            }

            let mut buffer = [0u16; 128];
            let length = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32).max(0) as usize;

            if buffer[..length.min(buffer.len())] == search.title[..] {
                search.found = Some(hwnd);
                return 0; // stop
            }
        }

        1
    }

    /// Find this process's window titled `title` and make Yuva its owner.
    /// True when it is owned (now or already).
    pub(crate) fn adopt(title: &str) -> bool {
        let main = MAIN.load(Ordering::Relaxed);

        if main == 0 {
            return false;
        }

        let mut search = Search {
            pid: std::process::id(),
            title: title.encode_utf16().collect(),
            main,
            found: None,
        };

        // SAFETY: plain Win32 calls on windows of this process; `search`
        // outlives the EnumWindows call that uses the pointer to it.
        unsafe {
            EnumWindows(visit, &mut search as *mut Search as isize);

            let Some(dialog) = search.found else {
                return false;
            };

            if GetWindow(dialog, GW_OWNER) != main {
                // For a top-level window this sets the owner, not a parent.
                SetWindowLongPtrW(dialog, GWLP_HWNDPARENT, main);
                tracing::debug!(title, "Dialog now stays on top of Yuva");
            }
        }

        true
    }
}

#[cfg(not(windows))]
mod owner {
    pub(crate) fn adopt(_title: &str) -> bool {
        true
    }
}

#[cfg(windows)]
pub(crate) use owner::remember_main_window;
#[cfg(windows)]
pub(crate) use owner::main_window;

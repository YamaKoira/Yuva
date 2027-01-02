//! The size the picture window opens at: never below the minimum from Settings (or always
//! exactly that size), and never the "size" of a minimised window.

use std::sync::atomic::AtomicBool;

#[allow(unused_imports)]
use super::*;

/// Where eframe keeps the window's last size and place in the settings file.
const WINDOW_KEY: &str = "window";

/// Smaller than this isn't a size anyone left the window at.
const REAL_WINDOW: f32 = 64.0;

/// The window was resized where it last was, so it may reach past the screen's edge (see `keep_on_screen`).
static RESIZED_IN_PLACE: AtomicBool = AtomicBool::new(false);

/// Makes the window about to open at least `wanted`, or exactly that with `always`. A centred one changes
/// around its middle (so it stays centred); otherwise its top-left corner stays put.
pub(crate) fn apply_start_size(builder: egui::ViewportBuilder, wanted: Vec2, always: bool, centered: bool) -> egui::ViewportBuilder {
    // eframe also puts back the last window's maximised state.
    let builder = if always { builder.with_maximized(false).with_fullscreen(false) } else { builder };

    let Some(size) = builder.inner_size else {
        return builder;
    };

    let new = if always { wanted } else { size.max(wanted) };
    if new == size {
        return builder;
    }

    tracing::debug!(?size, ?new, always, "Window opens at the start size from Settings");

    let position = builder.position;
    let builder = builder.with_inner_size(new);

    match position {
        Some(pos) if centered => builder.with_position(pos - (new - size) / 2.0),
        _ => {
            RESIZED_IN_PLACE.store(!centered, Ordering::Relaxed);
            builder
        }
    }
}

/// The saved window size and place, if it's a real one.
pub(crate) fn saved_window(storage: &dyn eframe::Storage) -> Option<String> {
    let window: egui_winit::WindowSettings = eframe::get_value(storage, WINDOW_KEY)?;
    let size = window.inner_size_points()?;
    (size.x >= REAL_WINDOW && size.y >= REAL_WINDOW).then(|| storage.get_string(WINDOW_KEY)).flatten()
}

/// Windows says a minimised window is 0 x 0, and eframe saves that as the last size (every 30 seconds, and
/// when Yuva is closed from the taskbar), so the next Yuva opened as small as it can be. Called right after
/// eframe has written it: `last` is the last real one, and goes back in its place.
pub(crate) fn keep_real_window(storage: &mut dyn eframe::Storage, last: &mut Option<String>) {
    if let Some(window) = saved_window(storage) {
        *last = Some(window);
    } else if let Some(window) = last {
        storage.set_string(WINDOW_KEY, window.clone());
    }
}

/// A window resized where it last was: move it back inside its screen if it now reaches past the edge
/// (and make it fit, if the size from Settings is larger than the screen). Call once the window exists.
#[cfg(windows)]
pub(crate) fn keep_on_screen(hwnd: isize) {
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct WinRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    /// MONITORINFO
    #[repr(C)]
    #[derive(Default)]
    struct MonitorInfo {
        size: u32,
        monitor: WinRect,
        work: WinRect,
        flags: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetWindowRect(hwnd: isize, rect: *mut WinRect) -> i32;
        fn IsZoomed(hwnd: isize) -> i32;
        fn MonitorFromWindow(hwnd: isize, flags: u32) -> isize;
        fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
        fn SetWindowPos(hwnd: isize, after: isize, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    }

    const MONITOR_DEFAULTTONEAREST: u32 = 2;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;

    if hwnd == 0 || !RESIZED_IN_PLACE.swap(false, Ordering::Relaxed) {
        return;
    }

    let mut window = WinRect::default();
    let mut info = MonitorInfo { size: std::mem::size_of::<MonitorInfo>() as u32, ..Default::default() };

    // SAFETY: plain Win32 calls on our own window, with correctly sized out-parameters.
    unsafe {
        if IsZoomed(hwnd) != 0
            || GetWindowRect(hwnd, &mut window) == 0
            || GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) == 0
        {
            return;
        }

        let work = info.work;
        let w = (window.right - window.left).min(work.right - work.left);
        let h = (window.bottom - window.top).min(work.bottom - work.top);
        let x = window.left.min(work.right - w).max(work.left);
        let y = window.top.min(work.bottom - h).max(work.top);

        if (x, y, x + w, y + h) != (window.left, window.top, window.right, window.bottom) {
            SetWindowPos(hwnd, 0, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn keep_on_screen(_hwnd: isize) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_windows_grow_and_larger_ones_are_left_alone() {
        let min = Vec2::new(800.0, 600.0);
        let window = |w: f32, h: f32| egui::ViewportBuilder::default().with_inner_size([w, h]).with_position([100.0, 100.0]);

        let centered = apply_start_size(window(400.0, 700.0), min, false, true);
        assert_eq!(centered.inner_size, Some(Vec2::new(800.0, 700.0)));
        assert_eq!(centered.position, Some(Pos2::new(-100.0, 100.0)));

        let in_place = apply_start_size(window(400.0, 300.0), min, false, false);
        assert_eq!(in_place.inner_size, Some(min));
        assert_eq!(in_place.position, Some(Pos2::new(100.0, 100.0)));

        assert_eq!(apply_start_size(window(1000.0, 700.0), min, false, true).inner_size, Some(Vec2::new(1000.0, 700.0)));
    }

    #[test]
    fn always_this_size_shrinks_too() {
        let wanted = Vec2::new(800.0, 600.0);
        let last = egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 700.0])
            .with_position([100.0, 100.0])
            .with_maximized(true);

        let centered = apply_start_size(last.clone(), wanted, true, true);
        assert_eq!(centered.inner_size, Some(wanted));
        assert_eq!(centered.position, Some(Pos2::new(200.0, 150.0)));
        assert_eq!(centered.maximized, Some(false));

        let in_place = apply_start_size(last, wanted, true, false);
        assert_eq!(in_place.inner_size, Some(wanted));
        assert_eq!(in_place.position, Some(Pos2::new(100.0, 100.0)));
    }
}

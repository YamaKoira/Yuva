//! Small Windows-specific helpers.

#[allow(unused_imports)]
use super::*;

// ---------------------------------------------------------------------------
// Windows: release the mouse button after a native drag
// ---------------------------------------------------------------------------

/// Windows runs the whole drag-and-drop inside a modal OLE loop that swallows
/// the left-button release. Neither winit nor egui ever sees it, so egui keeps
/// believing the button is held: panning sticks to the cursor, and the next
/// drag can't start until you click once.
///
/// Just posting a button-up isn't enough: when you drop onto Explorer the
/// cursor is outside our window, and egui-winit silently discards button
/// events while the pointer is outside. So first post a mouse move to a point
/// inside the window (winit then reports the pointer as entered), then the
/// button-up. Windows immediately reports the real cursor leaving again.
#[cfg(windows)]
pub(crate) fn release_stuck_left_button(frame: &eframe::Frame, inside_pos: Pos2, pixels_per_point: f32) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_LBUTTONUP: u32 = 0x0202;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
    }

    let Ok(handle) = frame.window_handle() else {
        return;
    };

    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };

    let px = (inside_pos.x * pixels_per_point) as i32;
    let py = (inside_pos.y * pixels_per_point) as i32;
    let pack = |x: i32, y: i32| -> isize {
        let x = x as i16 as u16 as u32;
        let y = y as i16 as u16 as u32;
        ((y << 16) | x) as i32 as isize
    };
    let lparam = pack(px, py);
    // A neighbouring pixel, still inside the window.
    let nudged = pack(if px > 0 { px - 1 } else { px + 1 }, py);

    // winit only reports a mouse move when the position differs from the last
    // one it saw. The drag began where the button went down, and winit saw
    // nothing during the drag, so a single move posted to that same spot is
    // ignored: egui then has no pointer position and drops the button-up, and
    // the next drag needs a click first. That's what happened in the gallery,
    // which passes the cursor's own position. Two moves to different pixels
    // guarantee at least one gets through.
    //
    // SAFETY: plain Win32 calls with a window handle owned by this process.
    unsafe {
        PostMessageW(handle.hwnd.get(), WM_MOUSEMOVE, 0, nudged);
        PostMessageW(handle.hwnd.get(), WM_MOUSEMOVE, 0, lparam);
        PostMessageW(handle.hwnd.get(), WM_LBUTTONUP, 0, lparam);
    }
}

/// Linux: wl_dnd notices the eaten release itself and tells egui (see
/// wl_dnd::raw_input_hook).
#[cfg(target_os = "linux")]
pub(crate) fn release_stuck_left_button(_frame: &eframe::Frame, _inside_pos: Pos2, _pixels_per_point: f32) {}

// ---------------------------------------------------------------------------
// Windows: finer timer resolution
// ---------------------------------------------------------------------------

/// Windows normally wakes sleeping threads only about every 15.6 ms, so a timed
/// wake-up (like the one that switches the video loop) can land up to a frame
/// late. Ask for 1 ms instead.
#[cfg(windows)]
pub(crate) fn raise_timer_resolution() {
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn timeBeginPeriod(period: u32) -> u32;
    }

    // SAFETY: a plain Win32 call with a valid period.
    let result = unsafe { timeBeginPeriod(1) };

    tracing::debug!(result, "Asked Windows for a 1 ms timer resolution");
}

#[cfg(not(windows))]
pub(crate) fn raise_timer_resolution() {}

// ---------------------------------------------------------------------------
// Linux: numbers in the C locale (libmpv insists on it)
// ---------------------------------------------------------------------------

/// libmpv refuses to start unless LC_NUMERIC is "C". Rust never changes the
/// locale itself, but a toolkit might, so pin it before any other thread runs.
#[cfg(unix)]
pub(crate) fn ensure_c_numeric_locale() {
    use std::ffi::{c_char, c_int};

    unsafe extern "C" {
        fn setlocale(category: c_int, locale: *const c_char) -> *const c_char;
    }

    // LC_NUMERIC is 1 on glibc and musl.
    const LC_NUMERIC: c_int = 1;

    // SAFETY: called once at startup with a valid, NUL-terminated string.
    unsafe {
        setlocale(LC_NUMERIC, c"C".as_ptr());
    }
}

#[cfg(not(unix))]
pub(crate) fn ensure_c_numeric_locale() {}


// ---------------------------------------------------------------------------
// Our window handle
// ---------------------------------------------------------------------------

/// Yuva's own window (Windows HWND), or 0 where there is none.
#[cfg(windows)]
pub(crate) fn own_hwnd(frame: &eframe::Frame) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match frame.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
        _ => 0,
    }
}

#[cfg(not(windows))]
pub(crate) fn own_hwnd(_frame: &eframe::Frame) -> isize {
    0
}

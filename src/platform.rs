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

// ---------------------------------------------------------------------------
// What kind of drive a folder is on
// ---------------------------------------------------------------------------

/// The drive holding `dir` (some number for it) if that is a spinning disk. None: an SSD, or Windows won't say.
/// Same question as Yile asks (is_ssd).
#[cfg(windows)]
pub(crate) fn spinning_disk(dir: &Path) -> Option<u64> {
    use std::ffi::c_void;
    use std::path::{Component, Prefix};

    const FILE_SHARE_READ_WRITE: u32 = 0x3;
    const OPEN_EXISTING: u32 = 3;
    const INVALID_HANDLE_VALUE: isize = -1;
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const STORAGE_DEVICE_SEEK_PENALTY_PROPERTY: i32 = 7;

    /// STORAGE_PROPERTY_QUERY
    #[repr(C)]
    struct Query {
        property: i32,
        kind: i32,
        extra: [u8; 1],
    }

    /// DEVICE_SEEK_PENALTY_DESCRIPTOR
    #[repr(C)]
    #[derive(Default)]
    struct SeekPenalty {
        version: u32,
        size: u32,
        incurs: u8,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileW(name: *const u16, access: u32, share: u32, security: *const c_void, disposition: u32, flags: u32, template: isize) -> isize;
        fn DeviceIoControl(handle: isize, code: u32, input: *const c_void, input_size: u32, output: *mut c_void, output_size: u32, returned: *mut u32, overlapped: *mut c_void) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }

    let Some(Component::Prefix(prefix)) = dir.components().next() else {
        return None;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return None;
    };
    let letter = letter.to_ascii_uppercase();
    let name: Vec<u16> = format!(r"\\.\{}:", letter as char).encode_utf16().chain([0]).collect();

    let query = Query { property: STORAGE_DEVICE_SEEK_PENALTY_PROPERTY, kind: 0, extra: [0] };
    let mut answer = SeekPenalty::default();
    let mut got = 0u32;

    // SAFETY: plain Win32 calls; the buffers outlive them and their sizes are given. No access rights are asked for
    // (0), so this needs no admin.
    let ok = unsafe {
        let handle = CreateFileW(name.as_ptr(), 0, FILE_SHARE_READ_WRITE, std::ptr::null(), OPEN_EXISTING, 0, 0);
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let ok = DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&raw const query).cast(),
            std::mem::size_of::<Query>() as u32,
            (&raw mut answer).cast(),
            std::mem::size_of::<SeekPenalty>() as u32,
            &mut got,
            std::ptr::null_mut(),
        );
        CloseHandle(handle);
        ok != 0
    };

    (ok && got as usize >= std::mem::size_of::<SeekPenalty>() && answer.incurs != 0).then_some(u64::from(letter))
}

/// Linux: the kernel's `rotational` flag of the disk behind it (/sys/dev/block/MAJOR:MINOR, or its parent disk for a
/// partition). None when it can't tell (btrfs, LVM...).
#[cfg(not(windows))]
pub(crate) fn spinning_disk(dir: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;

    let dev = fs::metadata(dir).ok()?.dev();
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
    let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
    let sys = fs::canonicalize(format!("/sys/dev/block/{major}:{minor}")).ok()?;

    let flag = [sys.as_path(), sys.parent()?]
        .iter()
        .find_map(|dir| fs::read_to_string(dir.join("queue/rotational")).ok())?;

    (flag.trim() == "1").then_some(dev)
}

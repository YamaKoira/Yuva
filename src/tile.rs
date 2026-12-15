//! Tile-aware window spawning (Settings toggle). Shared by Yile and Yuva: keep both copies the same.
//!
//! When a window is snapped to the left or right half of its screen (or maximised), a new window it starts can go
//! to a matching place: the other half (Yile) or exactly on top of it (Yuva). The new window gets that place as
//! `--tile x,y,w,h` (screen pixels, the whole window rectangle) or `--tile max:x,y,w,h` (maximise on the screen
//! that rectangle is on), and moves there on its first frame. Not snapped: nothing is passed, the usual
//! remember / centered rules apply. Windows only; elsewhere these do nothing.

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// The whole window rectangle, in screen pixels.
    Rect(i32, i32, i32, i32),
    /// Maximised on the screen this rectangle is on.
    Max(i32, i32, i32, i32),
}

/// The command-line argument for `place`: push both strings.
pub fn to_args(place: Place) -> [String; 2] {
    let text = match place {
        Place::Rect(x, y, w, h) => format!("{x},{y},{w},{h}"),
        Place::Max(x, y, w, h) => format!("max:{x},{y},{w},{h}"),
    };
    ["--tile".to_owned(), text]
}

/// `--tile ...` from this process's own arguments.
pub fn from_args() -> Option<Place> {
    let args: Vec<String> = std::env::args().collect();
    let at = args.iter().position(|a| a == "--tile")?;
    parse(args.get(at + 1)?)
}

fn parse(text: &str) -> Option<Place> {
    let (max, nums) = match text.strip_prefix("max:") {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let n: Vec<i32> = nums.split(',').map(|s| s.trim().parse().ok()).collect::<Option<Vec<_>>>()?;
    let [x, y, w, h] = n[..] else { return None };
    if w < 50 || h < 50 {
        return None;
    }
    Some(if max { Place::Max(x, y, w, h) } else { Place::Rect(x, y, w, h) })
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct R {
    l: i32,
    t: i32,
    r: i32,
    b: i32,
}

/// Where a new window goes, given ours (`frame` = what the eye sees, `work` = the screen's work area).
/// `mirror`: the other half (Yile); otherwise the same place (Yuva). None = ours isn't snapped.
fn decide(frame: R, work: R, mirror: bool) -> Option<R> {
    const T: i32 = 12;
    let near = |a: i32, b: i32| (a - b).abs() <= T;
    if !(near(frame.t, work.t) && near(frame.b, work.b)) {
        return None;
    }
    let left = near(frame.l, work.l) && frame.r < work.r - T;
    let right = near(frame.r, work.r) && frame.l > work.l + T;
    match (left, right, mirror) {
        (true, _, true) => Some(R { l: frame.r, ..work }),
        (_, true, true) => Some(R { r: frame.l, ..work }),
        (true, _, false) | (_, true, false) => Some(frame),
        _ => None,
    }
}

#[cfg(windows)]
mod win {
    use super::R;
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    pub struct Rect {
        pub l: i32,
        pub t: i32,
        pub r: i32,
        pub b: i32,
    }
    #[repr(C)]
    pub struct MonitorInfo {
        pub size: u32,
        pub monitor: Rect,
        pub work: Rect,
        pub flags: u32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        pub fn GetWindowRect(hwnd: isize, rect: *mut Rect) -> i32;
        pub fn IsZoomed(hwnd: isize) -> i32;
        pub fn MonitorFromWindow(hwnd: isize, flags: u32) -> isize;
        pub fn MonitorFromRect(rect: *const Rect, flags: u32) -> isize;
        pub fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
        pub fn SetWindowPos(hwnd: isize, after: isize, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
        pub fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
    }
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        pub fn DwmGetWindowAttribute(hwnd: isize, attr: u32, value: *mut core::ffi::c_void, size: u32) -> i32;
    }
    pub fn r(x: Rect) -> R {
        R { l: x.l, t: x.t, r: x.r, b: x.b }
    }
    pub fn work_of(monitor: isize) -> Option<Rect> {
        let mut info = MonitorInfo { size: std::mem::size_of::<MonitorInfo>() as u32, monitor: Rect::default(), work: Rect::default(), flags: 0 };
        // SAFETY: `info` is sized correctly for the call.
        (monitor != 0 && unsafe { GetMonitorInfoW(monitor, &mut info) } != 0).then_some(info.work)
    }
}

/// Where a window started from ours should go. None: ours isn't snapped or maximised (use the defaults).
#[cfg(windows)]
pub fn spawn_place(hwnd: isize, mirror: bool) -> Option<Place> {
    use win::*;
    if hwnd == 0 {
        return None;
    }
    const MONITOR_DEFAULTTONEAREST: u32 = 2;
    const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
    // SAFETY: plain Win32 calls on our own window, with correctly sized out-parameters.
    unsafe {
        let work = work_of(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST))?;
        if IsZoomed(hwnd) != 0 {
            // A rectangle well inside that screen: the new window maximises there.
            let (w, h) = (work.r - work.l, work.b - work.t);
            return Some(Place::Max(work.l + w / 10, work.t + h / 10, w * 8 / 10, h * 8 / 10));
        }
        let mut outer = Rect::default();
        if GetWindowRect(hwnd, &mut outer) == 0 {
            return None;
        }
        // What you see: the window without the invisible resize borders Windows 10 adds around it.
        let mut seen = outer;
        if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, (&mut seen as *mut Rect).cast(), std::mem::size_of::<Rect>() as u32) != 0 {
            seen = outer;
        }
        let target = decide(r(seen), r(work), mirror)?;
        // Back to a whole-window rectangle: add the invisible borders again (the new window has the same ones).
        let (bl, bt, br, bb) = (seen.l - outer.l, seen.t - outer.t, outer.r - seen.r, outer.b - seen.b);
        let (l, t, rr, b) = (target.l - bl, target.t - bt, target.r + br, target.b + bb);
        Some(Place::Rect(l, t, rr - l, b - t))
    }
}

#[cfg(not(windows))]
pub fn spawn_place(_hwnd: isize, _mirror: bool) -> Option<Place> {
    None
}

/// Moves our window to `place` (call once the window exists).
#[cfg(windows)]
pub fn apply(hwnd: isize, place: Place) {
    use win::*;
    if hwnd == 0 {
        return;
    }
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SW_MAXIMIZE: i32 = 3;
    const MONITOR_DEFAULTTONEAREST: u32 = 2;
    // SAFETY: plain Win32 calls on our own window.
    unsafe {
        match place {
            Place::Rect(x, y, w, h) => {
                SetWindowPos(hwnd, 0, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            Place::Max(x, y, w, h) => {
                // Only if that screen is still there; then restore-size first, so un-maximising lands on it too.
                let rect = Rect { l: x, t: y, r: x + w, b: y + h };
                if work_of(MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST)).is_some() {
                    ShowWindow(hwnd, 9); // SW_RESTORE
                    SetWindowPos(hwnd, 0, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                }
                ShowWindow(hwnd, SW_MAXIMIZE);
            }
        }
    }
}

#[cfg(not(windows))]
pub fn apply(_hwnd: isize, _place: Place) {}

#[cfg(test)]
mod tests {
    use super::*;
    const WORK: R = R { l: 0, t: 0, r: 1920, b: 1040 };

    #[test]
    fn halves_mirror_or_stack() {
        let left = R { l: 0, t: 0, r: 960, b: 1040 };
        let right = R { l: 960, t: 0, r: 1920, b: 1040 };
        assert_eq!(decide(left, WORK, true), Some(right));
        assert_eq!(decide(right, WORK, true), Some(left));
        assert_eq!(decide(right, WORK, false), Some(right));
        // A resized snap (Windows lets you drag the middle): the other window fills the rest.
        let wide = R { l: 0, t: 0, r: 1200, b: 1040 };
        assert_eq!(decide(wide, WORK, true), Some(R { l: 1200, t: 0, r: 1920, b: 1040 }));
        // Floating windows aren't tiled.
        assert_eq!(decide(R { l: 100, t: 100, r: 900, b: 800 }, WORK, true), None);
        assert_eq!(decide(R { l: 0, t: 100, r: 900, b: 1040 }, WORK, true), None);
    }

    #[test]
    fn arguments_round_trip() {
        for p in [Place::Rect(-7, 0, 974, 1047), Place::Max(192, 104, 1536, 832)] {
            let [flag, text] = to_args(p);
            assert_eq!(flag, "--tile");
            assert_eq!(parse(&text), Some(p));
        }
        assert_eq!(parse("1,2,3"), None);
        assert_eq!(parse("max:a,b,c,d"), None);
    }
}

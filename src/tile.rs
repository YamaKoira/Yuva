//! Tile-aware window spawning (Settings toggle). Shared by Yile and Yuva: keep both copies the same.
//!
//! When a window is snapped to the left or right half of its screen (or maximised), a new window it starts can go
//! to a matching place: the other half (Yile) or exactly on top of it (Yuva). The new window gets that place as
//! `--tile x,y,w,h` (screen pixels, the whole window rectangle) or `--tile max:x,y,w,h` (maximise on the screen
//! that rectangle is on), and moves there on its first frame. Not snapped: nothing is passed, the usual
//! remember / centered rules apply.
//!
//! A window started some other way (Explorer, the taskbar, another app) looks for an open window of the same
//! program itself (`sibling_place`) and tiles against the topmost one.
//!
//! Only in Yuva's copy: `beside_app`, the free half beside a snapped window of another program (Yile).
//!
//! Linux (KDE Plasma on Wayland): apps can't place their own windows there, so a short KWin script does the same
//! thing, and "Start centered" too (`kwin_arrange`).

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
#[cfg_attr(not(windows), allow(dead_code))]
struct R {
    l: i32,
    t: i32,
    r: i32,
    b: i32,
}

/// Where a new window goes, given ours (`frame` = what the eye sees, `work` = the screen's work area).
/// `mirror`: the other half (Yile); otherwise the same place (Yuva). None = ours isn't snapped.
#[cfg_attr(not(windows), allow(dead_code))]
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
    // SAFETY: plain Win32 calls on our own window, with correctly sized out-parameters.
    unsafe {
        let work = work_of(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST))?;
        if IsZoomed(hwnd) != 0 {
            // A rectangle well inside that screen: the new window maximises there.
            let (w, h) = (work.r - work.l, work.b - work.t);
            return Some(Place::Max(work.l + w / 10, work.t + h / 10, w * 8 / 10, h * 8 / 10));
        }
    }
    // Back to a whole-window rectangle: add the invisible borders again (the new window has the same ones).
    let (target, borders) = snapped_target(hwnd, mirror)?;
    Some(with_borders(target, borders))
}

/// A rectangle as the eye sees it, plus a window's invisible borders (left, top, right, bottom).
#[cfg_attr(not(windows), allow(dead_code))]
fn with_borders(target: R, [l, t, r, b]: [i32; 4]) -> Place {
    let (x, y) = (target.l - l, target.t - t);
    Place::Rect(x, y, target.r + r - x, target.b + b - y)
}

/// Where a new window goes against `hwnd` if that's snapped (see `decide`), as the eye sees it, and the
/// invisible resize borders `hwnd` has around it (left, top, right, bottom).
#[cfg(windows)]
fn snapped_target(hwnd: isize, mirror: bool) -> Option<(R, [i32; 4])> {
    use win::*;
    const MONITOR_DEFAULTTONEAREST: u32 = 2;
    const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
    // SAFETY: plain Win32 queries, with correctly sized out-parameters.
    unsafe {
        let work = work_of(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST))?;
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
        Some((target, [seen.l - outer.l, seen.t - outer.t, outer.r - seen.r, outer.b - seen.b]))
    }
}

#[cfg(not(windows))]
pub fn spawn_place(_hwnd: isize, _mirror: bool) -> Option<Place> {
    None
}

/// Where our new window (`own_hwnd`) should go, from the topmost other visible window of this same program
/// (whoever started us). None: there is none, or it isn't snapped or maximised.
#[cfg(windows)]
pub fn sibling_place(own_hwnd: isize, mirror: bool) -> Option<Place> {
    let exe = exe_name(&std::env::current_exe().ok()?.to_string_lossy());
    spawn_place(*windows_of(own_hwnd, &exe).first()?, mirror)
}

/// The free half of the screen beside a snapped window of another program (`exe`, like "yile.exe"): the topmost
/// snapped one (its floating windows and dialogs don't count). None: there is none, or a maximised one is on top.
/// `framed`: our window has the system frame (that program's has), so it gets the same invisible borders; Yuva's
/// own titlebar has none, and the picture reaches the window's very edge.
#[cfg(windows)]
pub fn beside_app(own_hwnd: isize, exe: &str, framed: bool) -> Option<Place> {
    for hwnd in windows_of(own_hwnd, exe) {
        // SAFETY: a plain Win32 query.
        if unsafe { win::IsZoomed(hwnd) } != 0 {
            return None;
        }
        if let Some((target, borders)) = snapped_target(hwnd, true) {
            return Some(with_borders(target, if framed { borders } else { [0; 4] }));
        }
    }
    None
}

#[cfg(not(windows))]
pub fn beside_app(_own_hwnd: isize, _exe: &str, _framed: bool) -> Option<Place> {
    None
}

#[cfg(not(windows))]
pub fn sibling_place(_own_hwnd: isize, _mirror: bool) -> Option<Place> {
    None
}

/// "yuva.exe" from a whole path, in lower case.
#[cfg(windows)]
fn exe_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or_default().to_lowercase()
}

/// The visible, not minimised, top-level windows of other processes running `exe` (a lower-case file name),
/// topmost first.
#[cfg(windows)]
fn windows_of(own_hwnd: isize, exe: &str) -> Vec<isize> {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(callback: unsafe extern "system" fn(isize, isize) -> i32, lparam: isize) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn IsIconic(hwnd: isize) -> i32;
        fn GetWindow(hwnd: isize, cmd: u32) -> isize;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn QueryFullProcessImageNameW(process: isize, flags: u32, name: *mut u16, size: *mut u32) -> i32;
        fn CloseHandle(handle: isize) -> i32;
        fn GetCurrentProcessId() -> u32;
    }
    const GW_OWNER: u32 = 4;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    struct Search {
        own: isize,
        own_pid: u32,
        exe: String,
        found: Vec<isize>,
    }

    unsafe extern "system" fn each(hwnd: isize, lparam: isize) -> i32 {
        // SAFETY: `lparam` is the `Search` below, alive for the whole EnumWindows call.
        let search = unsafe { &mut *(lparam as *mut Search) };
        // SAFETY: plain Win32 queries; the buffer and its length match.
        unsafe {
            // Dialogs (Settings, Properties...) are owned windows: skip them.
            if hwnd == search.own || IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 || GetWindow(hwnd, GW_OWNER) != 0 {
                return 1;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == 0 || pid == search.own_pid {
                return 1;
            }
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process == 0 {
                return 1;
            }
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len) != 0;
            CloseHandle(process);
            if ok && exe_name(&String::from_utf16_lossy(&buf[..len as usize])) == search.exe {
                search.found.push(hwnd);
            }
        }
        1
    }

    // SAFETY: plain Win32 call.
    let own_pid = unsafe { GetCurrentProcessId() };
    let mut search = Search { own: own_hwnd, own_pid, exe: exe.to_owned(), found: Vec::new() };
    // Windows lists top-level windows from the top of the stack down.
    // SAFETY: the callback only touches `search`, which outlives the call.
    unsafe { EnumWindows(each, &mut search as *mut Search as isize) };
    search.found
}

/// Linux, KDE Plasma (KWin): places our newly opened window from a KWin script, since Wayland apps can't place
/// themselves. With `tile`, it goes where the topmost other window of the same app (`app_id`) is snapped: the
/// same place, or the other half with `mirror` (maximised: maximised on that screen). Otherwise, with `beside`
/// (another app's id), on the free half beside that app's topmost snapped window. Otherwise, with
/// `center_share`, it's centred on the active screen, at most that share of the screen in size. Elsewhere
/// (another desktop, X11) nothing happens. Runs on its own thread.
#[cfg(target_os = "linux")]
pub fn kwin_arrange(app_id: &str, mirror: bool, tile: bool, beside: Option<&str>, center_share: Option<(f32, f32)>) {
    if !(tile || beside.is_some() || center_share.is_some()) || std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return;
    }
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if !desktop.to_uppercase().contains("KDE") {
        return;
    }
    let pid = std::process::id();
    let script = KWIN_SCRIPT
        .replace("%PID%", &pid.to_string())
        .replace("%CLASS%", &app_id.replace(['"', '\\'], ""))
        .replace("%MIRROR%", if mirror { "true" } else { "false" })
        .replace("%BESIDE%", &beside.unwrap_or_default().replace(['"', '\\'], ""))
        .replace("%TILE%", if tile { "true" } else { "false" })
        .replace("%CENTER_H%", &center_share.map(|s| s.1.to_string()).unwrap_or_else(|| "0".into()))
        .replace("%CENTER%", &center_share.map(|s| s.0.to_string()).unwrap_or_else(|| "0".into()));
    let app_id = app_id.to_owned();
    let _ = std::thread::Builder::new().name("kwin-arrange".into()).spawn(move || {
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let name = format!("{app_id}-arrange-{pid}");
        let file = dir.join(format!("{name}.js"));
        if std::fs::write(&file, script).is_err() {
            return;
        }
        let dbus = |args: &[&str]| -> Option<String> {
            let out = std::process::Command::new("dbus-send")
                .args(["--session", "--print-reply", "--dest=org.kde.KWin"])
                .args(args)
                .output()
                .ok()?;
            out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
        };
        let unload = || dbus(&["/Scripting", "org.kde.kwin.Scripting.unloadScript", &format!("string:{name}")]);
        unload();
        let loaded = dbus(&[
            "/Scripting",
            "org.kde.kwin.Scripting.loadScript",
            &format!("string:{}", file.display()),
            &format!("string:{name}"),
        ]);
        // The reply ends with "int32 <id>".
        let id = loaded.and_then(|r| r.split_whitespace().last().and_then(|n| n.parse::<i32>().ok()));
        if let Some(id) = id.filter(|id| *id >= 0) {
            dbus(&[&format!("/Scripting/Script{id}"), "org.kde.kwin.Script.run"]);
            // The script waits for our window if KWin hasn't mapped it yet; give it time, then clean up.
            std::thread::sleep(std::time::Duration::from_secs(4));
            unload();
        }
        let _ = std::fs::remove_file(&file);
    });
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub fn kwin_arrange(_app_id: &str, _mirror: bool, _tile: bool, _beside: Option<&str>, _center_share: Option<(f32, f32)>) {}

/// Run inside KWin (KWin 6 scripting API).
#[cfg(target_os = "linux")]
const KWIN_SCRIPT: &str = r#"
(function () {
    const PID = %PID%, CLASS = "%CLASS%", BESIDE = "%BESIDE%", MIRROR = %MIRROR%, TILE = %TILE%, CENTER = %CENTER%, CENTER_H = %CENTER_H%;
    const T = 12;
    const near = (a, b) => Math.abs(a - b) <= T;
    const isMain = (w) => w.normalWindow && !w.transient && !w.minimized;

    function sibling() {
        const stack = workspace.stackingOrder;
        for (let i = stack.length - 1; i >= 0; i--) {
            const w = stack[i];
            if (w.pid !== PID && isMain(w) && w.resourceClass === CLASS) return w;
        }
        return null;
    }

    // Tiles on the free half beside the other app's topmost snapped window. Not if a maximised one is on top.
    function tileBeside(me) {
        const stack = workspace.stackingOrder;
        for (let i = stack.length - 1; i >= 0; i--) {
            const w = stack[i];
            if (w.pid === PID || !isMain(w) || w.resourceClass !== BESIDE) continue;
            if (w.maximizeMode === 3) return false;
            if (tileAgainst(me, w, true)) return true;
        }
        return false;
    }

    const describe = (w) => {
        const f = w.frameGeometry;
        return `${f.x},${f.y} ${f.width}x${f.height} max=${w.maximizeMode} tile=${w.tile ? "yes" : "no"}`;
    };

    function tileAgainst(me, sib, mirror) {
        const area = workspace.clientArea(KWin.MaximizeArea, sib);
        const f = sib.frameGeometry;
        const maximized = sib.maximizeMode === 3
            || (near(f.x, area.x) && near(f.y, area.y) && near(f.width, area.width) && near(f.height, area.height));
        if (maximized) {
            me.frameGeometry = { x: area.x + area.width / 10, y: area.y + area.height / 10, width: area.width * 0.8, height: area.height * 0.8 };
            me.setMaximize(true, true);
            return true;
        }
        if (!(near(f.y, area.y) && near(f.y + f.height, area.y + area.height))) return false;
        const left = near(f.x, area.x) && f.x + f.width < area.x + area.width - T;
        const right = near(f.x + f.width, area.x + area.width) && f.x > area.x + T;
        let target = null;
        if ((left || right) && !mirror) {
            target = { x: f.x, y: f.y, width: f.width, height: f.height };
        } else if (left) {
            target = { x: f.x + f.width, y: area.y, width: area.x + area.width - (f.x + f.width), height: area.height };
        } else if (right) {
            target = { x: area.x, y: area.y, width: f.x - area.x, height: area.height };
        }
        if (!target) return false;
        me.setMaximize(false, false);
        me.frameGeometry = target;
        // In the same KWin tile too, so it behaves as tiled (dragging it off gives its old size back).
        if (!mirror && sib.tile) {
            try { me.tile = sib.tile; } catch (e) {}
        }
        return true;
    }

    function center(me) {
        const area = workspace.clientArea(KWin.PlacementArea, workspace.activeScreen, workspace.currentDesktop);
        const f = me.frameGeometry;
        const w = Math.min(f.width, area.width * CENTER), h = Math.min(f.height, area.height * CENTER_H);
        me.frameGeometry = { x: Math.round(area.x + (area.width - w) / 2), y: Math.round(area.y + (area.height - h) / 2), width: w, height: h };
    }

    // The window may start maximized (it remembers how the last one was left): tiling and centring both still
    // apply. What was decided goes to the system log (journalctl --user -b | grep arrange).
    function arrange(me) {
        const sib = TILE ? sibling() : null;
        print(`${CLASS}-arrange: new ${describe(me)}; tiling against ${sib ? describe(sib) : "nothing"}`);
        if (sib && tileAgainst(me, sib, MIRROR)) {
            print(`${CLASS}-arrange: tiled to ${describe(me)}`);
            return;
        }
        if (BESIDE && tileBeside(me)) {
            print(`${CLASS}-arrange: beside ${BESIDE}, ${describe(me)}`);
            return;
        }
        if (CENTER > 0) {
            if (me.maximizeMode !== 0) me.setMaximize(false, false);
            center(me);
            print(`${CLASS}-arrange: centred to ${describe(me)}`);
        }
    }

    for (const w of workspace.windowList()) {
        if (w.pid === PID && isMain(w)) { arrange(w); return; }
    }
    // Not shown yet: wait for it.
    const added = (w) => {
        if (w.pid === PID && isMain(w)) {
            workspace.windowAdded.disconnect(added);
            arrange(w);
        }
    };
    workspace.windowAdded.connect(added);
})();
"#;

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
                // (It may have come back maximised, as the last one was closed.)
                if IsZoomed(hwnd) != 0 {
                    ShowWindow(hwnd, 9); // SW_RESTORE
                }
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
    fn borders_go_around_what_is_seen() {
        let right = R { l: 960, t: 0, r: 1920, b: 1040 };
        assert_eq!(with_borders(right, [0; 4]), Place::Rect(960, 0, 960, 1040));
        assert_eq!(with_borders(right, [7, 0, 7, 7]), Place::Rect(953, 0, 974, 1047));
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

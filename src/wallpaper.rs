//! Set as wallpaper (the same file is in Yile and Yuva).
//!
//! Windows' own wallpaper interface (IDesktopWallpaper) sets a picture on every monitor or on one, and the fit
//! (Fill, Fit, ...), which Windows applies to all monitors at once. Monitor names ("DELL U2720Q") come from the
//! display configuration. Pictures Windows can't use as they are (GIF, WebP, ...) are first saved as a still JPG in
//! %LOCALAPPDATA%\Yama\wallpaper.
//!
//! Linux: KDE Plasma does the same through its desktop scripting (over D-Bus). Other desktops don't get the menu.
//!
//! Plain Win32/COM declarations, no `windows` crate API, so the file works with whichever version an app uses.

use std::path::{Path, PathBuf};

/// How the picture fills the screen. Windows uses one fit for all monitors.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fit {
    Fill,
    Fit,
    Stretch,
    Center,
    Tile,
    Span,
}

impl Fit {
    pub const ALL: [Fit; 6] = [Fit::Fill, Fit::Fit, Fit::Stretch, Fit::Center, Fit::Tile, Fit::Span];

    /// The ones that can be chosen here (Plasma has no "across monitors").
    pub fn offered() -> impl Iterator<Item = Fit> {
        Fit::ALL.into_iter().filter(|f| cfg!(windows) || *f != Fit::Span)
    }

    pub fn label(self) -> &'static str {
        match self {
            Fit::Fill => "Fill",
            Fit::Fit => "Fit",
            Fit::Stretch => "Stretch",
            Fit::Center => "Centre",
            Fit::Tile => "Tile",
            Fit::Span => "Span across monitors",
        }
    }

    /// DESKTOP_WALLPAPER_POSITION.
    #[allow(dead_code)]
    fn code(self) -> i32 {
        match self {
            Fit::Center => 0,
            Fit::Tile => 1,
            Fit::Stretch => 2,
            Fit::Fit => 3,
            Fit::Fill => 4,
            Fit::Span => 5,
        }
    }

    #[allow(dead_code)]
    fn from_code(code: i32) -> Option<Fit> {
        Fit::ALL.into_iter().find(|f| f.code() == code)
    }
}

/// One monitor, as listed in the menu.
#[derive(Clone, Debug)]
pub struct Monitor {
    /// Windows' id for it (a device path), passed back to `set`.
    pub id: String,
    /// "1: DELL U2720Q (2560×1440)"
    pub label: String,
}

/// What the menu needs: the monitors and the current fit. Asking Windows takes a few milliseconds, so callers keep
/// this and refresh it when a menu opens.
#[derive(Clone, Debug, Default)]
pub struct Info {
    pub monitors: Vec<Monitor>,
    pub fit: Option<Fit>,
}

/// Whether the wallpaper can be set on this system at all.
pub fn available() -> bool {
    cfg!(windows) || std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.to_uppercase().contains("KDE"))
}

pub fn info() -> Info {
    imp::info().unwrap_or_default()
}

/// `info`, asked at most every two seconds (menus are drawn every frame while open).
pub fn cached_info() -> Info {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static CACHE: Mutex<Option<(Instant, Info)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap();
    match cache.as_ref() {
        Some((at, info)) if at.elapsed() < Duration::from_secs(2) => info.clone(),
        _ => {
            let fresh = info();
            *cache = Some((Instant::now(), fresh.clone()));
            fresh
        }
    }
}

/// Pictures that can be made the wallpaper (the rest of the formats are converted first).
pub fn is_picture(path: &Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "bmp" | "gif" | "webp" | "tif" | "tiff" | "ico" | "tga" | "qoi")
}

/// Make `picture` the wallpaper of one monitor, or of all of them (`monitor` None). Slow-ish: run off the UI thread.
pub fn set(picture: &Path, monitor: Option<&str>) -> Result<(), String> {
    let usable = usable_copy(picture)?;
    imp::set(&usable, monitor)
}

pub fn set_fit(fit: Fit) -> Result<(), String> {
    imp::set_fit(fit)
}

/// Windows takes JPG, PNG and BMP as they are; anything else (GIF, WebP, ...) becomes a still JPG first.
pub fn needs_conversion(picture: &Path) -> bool {
    let ext = picture.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    !matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "bmp")
}

fn conversion_folder() -> PathBuf {
    // (Not the temporary folder on Linux: it's emptied at every start, and Plasma reads the picture again then.)
    let linux = || std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).or_else(linux).unwrap_or_else(std::env::temp_dir);
    base.join("Yama").join("wallpaper")
}

/// The picture itself, or a still JPG made from it (first frame; transparency on black).
fn usable_copy(picture: &Path) -> Result<PathBuf, String> {
    if !needs_conversion(picture) {
        return Ok(picture.to_path_buf());
    }
    let image = image::open(picture).map_err(|e| format!("Couldn't read {}: {e}", picture.display()))?;
    let rgba = image.to_rgba8();
    let mut rgb = image::RgbImage::new(rgba.width(), rgba.height());
    for (x, y, p) in rgba.enumerate_pixels() {
        let a = p[3] as u32;
        rgb.put_pixel(x, y, image::Rgb([(p[0] as u32 * a / 255) as u8, (p[1] as u32 * a / 255) as u8, (p[2] as u32 * a / 255) as u8]));
    }
    let folder = conversion_folder();
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let stem = picture.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "wallpaper".into());
    // Plasma only notices a new picture by its name: two called the same from different folders get different ones.
    let out = if cfg!(windows) {
        folder.join(format!("{stem}.jpg"))
    } else {
        use std::hash::{Hash, Hasher};
        let mut h = std::hash::DefaultHasher::new();
        (picture, std::fs::metadata(picture).and_then(|m| m.modified()).ok()).hash(&mut h);
        folder.join(format!("{stem}-{:08x}.jpg", h.finish() as u32))
    };
    let file = std::fs::File::create(&out).map_err(|e| e.to_string())?;
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(file), 95);
    rgb.write_with_encoder(encoder).map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(windows)]
mod imp {
    use super::{Fit, Info, Monitor};
    use std::ffi::c_void;
    use std::path::Path;

    #[repr(C)]
    struct Guid(u32, u16, u16, [u8; 8]);

    // CLSID_DesktopWallpaper / IID_IDesktopWallpaper
    const CLSID: Guid = Guid(0xC2CF3110, 0x460E, 0x4FC1, [0xB9, 0xD0, 0x8A, 0x1C, 0x0C, 0x9C, 0xC4, 0xBD]);
    const IID: Guid = Guid(0xB92B56A9, 0x8B55, 0x4E14, [0x9A, 0x89, 0x01, 0x99, 0xBB, 0xB6, 0xF9, 0x3B]);

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    type Fn0 = usize;

    /// IDesktopWallpaper's vtable, in declaration order (shobjidl.h).
    #[repr(C)]
    struct Vtbl {
        query_interface: Fn0,
        add_ref: Fn0,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        set_wallpaper: unsafe extern "system" fn(*mut c_void, *const u16, *const u16) -> i32,
        get_wallpaper: Fn0,
        get_monitor_device_path_at: unsafe extern "system" fn(*mut c_void, u32, *mut *mut u16) -> i32,
        get_monitor_device_path_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
        get_monitor_rect: unsafe extern "system" fn(*mut c_void, *const u16, *mut Rect) -> i32,
        set_background_color: Fn0,
        get_background_color: Fn0,
        set_position: unsafe extern "system" fn(*mut c_void, i32) -> i32,
        get_position: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
        fn CoCreateInstance(clsid: *const Guid, outer: *mut c_void, context: u32, iid: *const Guid, out: *mut *mut c_void) -> i32;
        fn CoTaskMemFree(p: *mut c_void);
    }

    /// The COM object, released when dropped.
    struct Wallpaper(*mut c_void);

    impl Wallpaper {
        fn new() -> Result<Self, String> {
            const COINIT_APARTMENTTHREADED: u32 = 0x2;
            const CLSCTX_ALL: u32 = 0x17;
            let mut out = std::ptr::null_mut();
            // SAFETY: standard COM creation; a second CoInitializeEx on a thread is harmless.
            let hr = unsafe {
                CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);
                CoCreateInstance(&CLSID, std::ptr::null_mut(), CLSCTX_ALL, &IID, &mut out)
            };
            if hr < 0 || out.is_null() {
                return Err(format!("Windows' wallpaper service isn't available (0x{:08X}).", hr as u32));
            }
            Ok(Self(out))
        }

        fn vtbl(&self) -> &Vtbl {
            // SAFETY: a COM object starts with a pointer to its vtable.
            unsafe { &**(self.0 as *mut *const Vtbl) }
        }
    }

    impl Drop for Wallpaper {
        fn drop(&mut self) {
            // SAFETY: we own one reference.
            unsafe { (self.vtbl().release)(self.0) };
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn check(hr: i32, what: &str) -> Result<(), String> {
        if hr < 0 {
            Err(format!("Windows couldn't {what} (0x{:08X}).", hr as u32))
        } else {
            Ok(())
        }
    }

    /// Takes a string Windows allocated with CoTaskMemAlloc.
    unsafe fn take_string(p: *mut u16) -> String {
        if p.is_null() {
            return String::new();
        }
        // SAFETY: Windows hands back a NUL-terminated string it allocated; we free it once.
        unsafe {
            let mut len = 0;
            while *p.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
            CoTaskMemFree(p as *mut c_void);
            s
        }
    }

    pub fn set(picture: &Path, monitor: Option<&str>) -> Result<(), String> {
        let wp = Wallpaper::new()?;
        let path = wide(&picture.to_string_lossy());
        let id = monitor.map(wide);
        let id_ptr = id.as_ref().map(|v| v.as_ptr()).unwrap_or(std::ptr::null());
        // SAFETY: both strings live until the call returns; null monitor = every monitor.
        let hr = unsafe { (wp.vtbl().set_wallpaper)(wp.0, id_ptr, path.as_ptr()) };
        check(hr, "set the wallpaper")
    }

    pub fn set_fit(fit: Fit) -> Result<(), String> {
        let wp = Wallpaper::new()?;
        // SAFETY: plain COM call.
        let hr = unsafe { (wp.vtbl().set_position)(wp.0, fit.code()) };
        check(hr, "change the wallpaper fit")
    }

    pub fn info() -> Result<Info, String> {
        let wp = Wallpaper::new()?;
        let names = friendly_names();
        let mut found: Vec<(Rect, String, String)> = Vec::new();
        // SAFETY: COM calls on a live object; returned strings are freed by take_string.
        unsafe {
            let mut count = 0u32;
            check((wp.vtbl().get_monitor_device_path_count)(wp.0, &mut count), "list the monitors")?;
            for i in 0..count {
                let mut p = std::ptr::null_mut();
                if (wp.vtbl().get_monitor_device_path_at)(wp.0, i, &mut p) < 0 {
                    continue;
                }
                let id = take_string(p);
                let id_w = wide(&id);
                let mut rect = Rect::default();
                // Monitors that are attached but switched off have no rectangle: leave them out.
                if (wp.vtbl().get_monitor_rect)(wp.0, id_w.as_ptr(), &mut rect) < 0 || rect.right <= rect.left {
                    continue;
                }
                let name = names
                    .iter()
                    .find(|(path, _)| path.eq_ignore_ascii_case(&id))
                    .map(|(_, n)| n.clone())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| "Monitor".to_owned());
                found.push((rect, id, name));
            }
            let mut pos = 0i32;
            let fit = if (wp.vtbl().get_position)(wp.0, &mut pos) >= 0 { Fit::from_code(pos) } else { None };
            // Number them left to right, top to bottom.
            found.sort_by_key(|(r, _, _)| (r.left, r.top));
            let monitors = found
                .into_iter()
                .enumerate()
                .map(|(i, (r, id, name))| Monitor { id, label: format!("{}: {name} ({}×{})", i + 1, r.right - r.left, r.bottom - r.top) })
                .collect();
            Ok(Info { monitors, fit })
        }
    }

    // ---- monitor names from the display configuration ----

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Luid {
        low: u32,
        high: i32,
    }

    /// DISPLAYCONFIG_PATH_INFO: source (20) + target (48) + flags (4) = 72 bytes.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct PathInfo {
        source_adapter: Luid,
        source_id: u32,
        source_mode: u32,
        source_flags: u32,
        target_adapter: Luid,
        target_id: u32,
        target_mode: u32,
        output_technology: u32,
        rotation: u32,
        scaling: u32,
        refresh: [u32; 2],
        scan_line_ordering: u32,
        target_available: i32,
        target_flags: u32,
        flags: u32,
    }

    /// DISPLAYCONFIG_MODE_INFO (64 bytes); only its size matters here.
    #[repr(C, align(8))]
    #[derive(Clone, Copy)]
    struct ModeInfo([u8; 64]);

    /// DISPLAYCONFIG_TARGET_DEVICE_NAME (420 bytes).
    #[repr(C)]
    struct TargetName {
        kind: u32,
        size: u32,
        adapter: Luid,
        id: u32,
        flags: u32,
        output_technology: u32,
        edid_manufacture_id: u16,
        edid_product_code_id: u16,
        connector_instance: u32,
        friendly_name: [u16; 64],
        device_path: [u16; 128],
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetDisplayConfigBufferSizes(flags: u32, paths: *mut u32, modes: *mut u32) -> i32;
        fn QueryDisplayConfig(flags: u32, paths: *mut u32, path_info: *mut PathInfo, modes: *mut u32, mode_info: *mut ModeInfo, topology: *mut u32) -> i32;
        fn DisplayConfigGetDeviceInfo(header: *mut TargetName) -> i32;
    }

    const _: () = assert!(std::mem::size_of::<PathInfo>() == 72);
    const _: () = assert!(std::mem::size_of::<ModeInfo>() == 64);
    const _: () = assert!(std::mem::size_of::<TargetName>() == 420);

    /// (device path, name like "DELL U2720Q") for every active monitor.
    fn friendly_names() -> Vec<(String, String)> {
        const QDC_ONLY_ACTIVE_PATHS: u32 = 0x2;
        const GET_TARGET_NAME: u32 = 2;
        let mut out = Vec::new();
        // SAFETY: buffers are sized from GetDisplayConfigBufferSizes and the structs match the Windows layouts
        // (checked by the size asserts above).
        unsafe {
            let (mut np, mut nm) = (0u32, 0u32);
            if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != 0 {
                return out;
            }
            let mut paths: Vec<PathInfo> = vec![std::mem::zeroed(); np as usize];
            let mut modes: Vec<ModeInfo> = vec![ModeInfo([0; 64]); nm as usize];
            if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), std::ptr::null_mut()) != 0 {
                return out;
            }
            for p in paths.iter().take(np as usize) {
                let mut name: TargetName = std::mem::zeroed();
                name.kind = GET_TARGET_NAME;
                name.size = std::mem::size_of::<TargetName>() as u32;
                name.adapter = p.target_adapter;
                name.id = p.target_id;
                if DisplayConfigGetDeviceInfo(&mut name) != 0 {
                    continue;
                }
                let text = |w: &[u16]| String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())]);
                out.push((text(&name.device_path), text(&name.friendly_name)));
            }
        }
        out
    }
}

/// KDE Plasma: small scripts run by the desktop itself (org.kde.PlasmaShell.evaluateScript).
#[cfg(not(windows))]
mod imp {
    use super::{Fit, Info, Monitor};
    use std::path::Path;

    /// Plasma's numbers for how a picture fills the screen (Qt's Image.fillMode).
    fn fill_mode(fit: Fit) -> Option<i32> {
        Some(match fit {
            Fit::Stretch => 0,
            Fit::Fit => 1,
            Fit::Fill => 2,
            Fit::Tile => 3,
            Fit::Center => 6,
            Fit::Span => return None,
        })
    }

    /// Runs `script` in Plasma and gives back what it printed.
    fn run(script: &str) -> Result<String, String> {
        if !super::available() {
            return Err("Setting the wallpaper only works on KDE Plasma (and Windows).".into());
        }
        let out = std::process::Command::new("dbus-send")
            .args(["--session", "--print-reply=literal", "--reply-timeout=5000", "--dest=org.kde.plasmashell", "/PlasmaShell", "org.kde.PlasmaShell.evaluateScript"])
            .arg(format!("string:{script}"))
            .output()
            .map_err(|e| format!("Couldn't run dbus-send: {e}"))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
        } else {
            Err(format!("Plasma didn't take the wallpaper: {}", String::from_utf8_lossy(&out.stderr).trim()))
        }
    }

    /// Goes through the desktops on screen, with their wallpaper settings opened.
    fn each(what: &str) -> String {
        format!(
            "for (const d of desktops()) {{ if (d.screen < 0) continue; d.currentConfigGroup = ['Wallpaper', 'org.kde.image', 'General']; {what} }}"
        )
    }

    /// "0|1920|1080|2" per desktop: screen, width, height, fill mode.
    pub(super) fn parse(text: &str) -> Info {
        let mut monitors: Vec<(i32, Monitor)> = Vec::new();
        let mut fit = None;
        for part in text.split_whitespace() {
            let v: Vec<i32> = part.split('|').filter_map(|n| n.parse().ok()).collect();
            let [screen, w, h, mode] = v[..] else { continue };
            fit = fit.or_else(|| Fit::ALL.into_iter().find(|f| fill_mode(*f) == Some(mode)));
            if monitors.iter().all(|(s, _)| *s != screen) {
                monitors.push((screen, Monitor { id: screen.to_string(), label: format!("{}: {w}×{h}", screen + 1) }));
            }
        }
        monitors.sort_by_key(|(s, _)| *s);
        Info { monitors: monitors.into_iter().map(|(_, m)| m).collect(), fit }
    }

    pub fn info() -> Result<Info, String> {
        run(&each("const g = screenGeometry(d.screen); print([d.screen, g.width, g.height, d.readConfig('FillMode', 2)].join('|') + ' ');")).map(|t| parse(&t))
    }

    pub(super) fn uri(path: &Path) -> String {
        use std::os::unix::ffi::OsStrExt;
        // Percent-encoded, so nothing in a name can end the text in the script it goes into.
        path.as_os_str().as_bytes().iter().fold(String::from("file://"), |mut s, &b| {
            if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
                s.push(b as char);
            } else {
                s.push_str(&format!("%{b:02X}"));
            }
            s
        })
    }

    pub fn set(picture: &Path, monitor: Option<&str>) -> Result<(), String> {
        let picture = std::path::absolute(picture).map_err(|e| e.to_string())?;
        let only = match monitor.map(str::parse::<i32>) {
            Some(Ok(n)) => format!("if (d.screen !== {n}) continue; "),
            Some(Err(_)) => return Err("That monitor isn't there any more.".into()),
            None => String::new(),
        };
        run(&each(&format!("{only}d.wallpaperPlugin = 'org.kde.image'; d.writeConfig('Image', '{}');", uri(&picture)))).map(|_| ())
    }

    pub fn set_fit(fit: Fit) -> Result<(), String> {
        let mode = fill_mode(fit).ok_or("Plasma can't stretch one picture across monitors.")?;
        run(&each(&format!("d.writeConfig('FillMode', {mode});"))).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn which_pictures_get_converted() {
        assert!(!needs_conversion(Path::new("a.JPG")));
        assert!(!needs_conversion(Path::new("a.png")));
        assert!(needs_conversion(Path::new("a.gif")));
        assert!(needs_conversion(Path::new("a.webp")));
    }

    #[test]
    fn fit_codes_round_trip() {
        for f in Fit::ALL {
            assert_eq!(Fit::from_code(f.code()), Some(f));
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn plasma_answers_and_names() {
        let i = imp::parse("1|1920|1080|2 0|2560|1440|2 ");
        assert_eq!(i.monitors.iter().map(|m| (m.id.as_str(), m.label.as_str())).collect::<Vec<_>>(), [("0", "1: 2560×1440"), ("1", "2: 1920×1080")]);
        assert_eq!(i.fit, Some(Fit::Fill));
        assert_eq!(imp::uri(Path::new("/a/it's \"ä\".png")), "file:///a/it%27s%20%22%C3%A4%22.png");
    }
}

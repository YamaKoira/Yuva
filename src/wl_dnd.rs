//! Wayland drag-and-drop and clipboard, on winit's own Wayland connection.
//!
//! winit 0.30 has no drag-and-drop on Wayland at all: files can't be dragged
//! out of the window, and drops from Dolphin, browsers etc. never arrive. So
//! this module binds its own wl_seat, wl_pointer, wl_keyboard and
//! wl_data_device on the same wl_display (with its own event queue, dispatched
//! on its own thread) and does it itself:
//!
//! - drag out: wl_data_device.start_drag from our window, with the serial of
//!   the button press that started the drag (our wl_pointer sees the same
//!   presses winit's does), offering text/uri-list;
//! - drop in: text/uri-list offers on our window become file / link drops;
//! - clipboard: text, and files the way Dolphin copies and cuts them.
//!
//! KWin only sends drag-and-drop to the *first* wl_data_device of a client, so
//! eframe's own clipboard (smithay-clipboard, which makes one too) is switched
//! off through the patched egui-winit in vendor/ (see `clipboard_hooks`).
//!
//! It also notices when the compositor takes over the mouse in the middle of a
//! press (a window move from the title bar, snapping to a screen edge, a drag
//! out): winit never hears that button come up, so egui would think it is
//! still held. `raw_input_hook` tells egui it was released.
//!
//! The same file is used by Yuva and Yile; keep the two copies identical.

#![cfg(target_os = "linux")]
// Yuva and Yile each use a different part of this file.
#![allow(dead_code)]

use eframe::egui;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use std::{
    ffi::{c_char, c_int, c_uint, c_ulong},
    fs::File,
    io::{Read, Write},
    os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, MutexGuard, OnceLock,
    },
    time::{Duration, Instant},
};
use wayland_client::{
    backend::{Backend, ObjectId},
    delegate_noop, event_created_child,
    protocol::{
        wl_buffer::WlBuffer,
        wl_compositor::WlCompositor,
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{DndAction, WlDataDeviceManager},
        wl_data_offer::{self, WlDataOffer},
        wl_data_source::{self, WlDataSource},
        wl_keyboard::{self, WlKeyboard},
        wl_pointer::{self, WlPointer},
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
};

const URI_LIST: &str = "text/uri-list";
const TEXT_MIMES: [&str; 5] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "STRING", "TEXT"];
const GNOME_FILES: &str = "x-special/gnome-copied-files";
const KDE_CUT: &str = "application/x-kde-cutselection";

/// How long a paste waits for the other app to hand its data over.
const READ_TIMEOUT: Duration = Duration::from_millis(600);

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// What the drop target did with a drag out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragAction {
    None,
    Copy,
    Move,
    /// The target asks the user (Dolphin's "Move / Copy / Link here" menu).
    Ask,
}

/// How a drag out ended.
#[derive(Clone, Copy, Debug)]
pub struct DragEnd {
    /// Something accepted the drop.
    pub dropped: bool,
    pub action: DragAction,
}

/// A picture that follows the cursor during a drag out. RGBA, not premultiplied.
pub struct Icon {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Pixels per logical pixel (1 unless the screen is scaled).
    pub scale: i32,
}

/// A drag from another app over our window. Positions are logical pixels
/// from the window's top-left corner.
#[derive(Clone, Debug)]
pub enum DropEvent {
    /// Over the window. `files` / `urls` stay empty until the other app has said what it is dragging. `forced`:
    /// the user picked copy or move with Ctrl / Shift (it differs from `set_drop_preference`).
    Hover { pos: (f32, f32), files: Vec<PathBuf>, urls: Vec<String>, forced: Option<DragAction> },
    /// Left the window (or was cancelled).
    Leave,
    Drop { pos: (f32, f32), files: Vec<PathBuf>, urls: Vec<String>, forced: Option<DragAction> },
}

/// Is drag-and-drop running on Wayland? (False on X11, and before `init`.)
pub fn active() -> bool {
    CTX.get().is_some()
}

/// Call once the window exists (e.g. from the first `update`). Does nothing
/// outside Wayland. `wake` should ask for a repaint (`ctx.request_repaint()`).
pub fn init(frame: &eframe::Frame, wake: impl Fn() + Send + Sync + 'static) -> Result<(), String> {
    if CTX.get().is_some() || TRIED.swap(true, Ordering::Relaxed) {
        return Ok(());
    }
    let display = match frame.display_handle().map(|h| h.as_raw()) {
        Ok(RawDisplayHandle::Wayland(h)) => h.display,
        _ => return Ok(()),
    };
    let surface = match frame.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Wayland(h)) => h.surface,
        _ => return Ok(()),
    };
    // SAFETY: both pointers come from winit and stay valid as long as the window does.
    unsafe { start(display.as_ptr(), surface.as_ptr(), Box::new(wake)) }
}

/// The patched egui-winit's clipboard hooks. Register them in `main`, before eframe starts.
pub fn clipboard_hooks() -> egui_winit::ClipboardHooks {
    egui_winit::ClipboardHooks { get: clipboard_text, set: set_clipboard_text }
}

/// Starts dragging `paths` out of the window. Must be called while the mouse
/// button that started the drag is still held. The receiver gets the outcome.
///
/// `copy_only`: only copying is offered, so whatever the target would do on its
/// own, it copies. That's how a right-click made *before* the drag left the
/// window goes along with it. Once it has left, no compositor tells the app
/// about other buttons any more (and what's offered can't be changed): Ctrl
/// and Shift, which the compositor handles itself, are what's left there.
pub fn start_drag(paths: &[PathBuf], icon: Option<&Icon>, copy_only: bool) -> Result<mpsc::Receiver<DragEnd>, String> {
    let c = CTX.get().ok_or("Drag-and-drop isn't available (not running on Wayland?)")?;
    if paths.is_empty() {
        return Err("Nothing to drag".into());
    }
    let serial = {
        let s = c.lock();
        if s.out.is_some() {
            return Err("A drag is already running".into());
        }
        s.left_serial.ok_or("The mouse button is no longer held")?
    };
    let data = Arc::new(Payload::files(paths, false));
    let source = c.ddm.create_data_source(&c.qh, SourceKind::Drag(data));
    for mime in [URI_LIST, TEXT_MIMES[0], TEXT_MIMES[2]] {
        source.offer(mime.into());
    }
    if source.version() >= 3 {
        source.set_actions(if copy_only { DndAction::Copy } else { DndAction::Copy | DndAction::Move });
    }
    let icon_size = icon.map(|i| (i.width as i32 / i.scale.max(1), i.height as i32 / i.scale.max(1))).unwrap_or((0, 0));
    let icon = icon.and_then(|i| c.make_icon(i));
    c.device.start_drag(Some(&source), &c.window, icon.as_ref().map(|(s, _)| s), serial);
    if let Some((surface, buffer)) = &icon {
        // Up and to the left of the cursor: the target draws its own label below and to the right (Yile's "Move to
        // folder"), which a picture right under the cursor would cover.
        let (w, h) = icon_size;
        surface.attach(Some(buffer), -w - 6, -h - 6);
        surface.damage(0, 0, i32::MAX, i32::MAX);
        surface.commit();
    }
    let (tx, rx) = mpsc::channel();
    {
        let mut s = c.lock();
        s.out = Some(OutDrag { source, icon, tx, action: DragAction::None });
        // egui's own drag is over: the compositor has the pointer now.
        s.release_pending = true;
    }
    c.conn.flush().map_err(|e| format!("Couldn't start the drag: {e}"))?;
    Ok(rx)
}

/// Is a drag out running?
pub fn dragging() -> bool {
    CTX.get().is_some_and(|c| c.lock().out.is_some())
}

/// What a drop on the window would do without Ctrl / Shift (Yile: move on the same drive, copy to another). The
/// compositor is told, and a different action coming back means the user changed it (`forced` in DropEvent).
pub fn set_drop_preference(action: DragAction) {
    let Some(c) = CTX.get() else { return };
    let pref = if action == DragAction::Move { DndAction::Move } else { DndAction::Copy };
    let mut s = c.lock();
    let Some(inc) = s.incoming.as_mut().filter(|i| !i.dropped && i.preferred != pref) else { return };
    inc.preferred = pref;
    if inc.offer.version() >= 3 {
        inc.offer.set_actions(DndAction::Copy | DndAction::Move, pref);
    }
    drop(s);
    let _ = c.conn.flush();
}

/// Drops from other apps since the last call (for apps that handle them
/// themselves; see `raw_input_hook` for the egui way).
pub fn take_drop_events() -> Vec<DropEvent> {
    CTX.get().map(|c| std::mem::take(&mut c.lock().drop_events)).unwrap_or_default()
}

/// Call from `App::raw_input_hook`. Tells egui about the button release the
/// compositor kept from winit, and with `files`, turns drops into egui's
/// `hovered_files` / `dropped_files` (links are dropped as their text).
pub fn raw_input_hook(raw: &mut egui::RawInput, files: bool) {
    let Some(c) = CTX.get() else { return };
    let mut s = c.lock();
    if std::mem::take(&mut s.release_pending) {
        let pos = egui::pos2(s.pointer_pos.0 as f32, s.pointer_pos.1 as f32);
        let modifiers = egui::Modifiers::NONE;
        for button in [egui::PointerButton::Primary, egui::PointerButton::Secondary, egui::PointerButton::Middle] {
            raw.events.push(egui::Event::PointerButton { pos, button, pressed: false, modifiers });
        }
        if !s.on_window {
            raw.events.push(egui::Event::PointerGone);
        }
    }
    if !files {
        return;
    }
    for event in std::mem::take(&mut s.drop_events) {
        match event {
            DropEvent::Hover { pos, files, urls, .. } => {
                s.hovering = Some(files.into_iter().chain(urls.into_iter().map(PathBuf::from)).collect());
                raw.events.push(egui::Event::PointerMoved(egui::pos2(pos.0, pos.1)));
            }
            DropEvent::Leave => s.hovering = None,
            DropEvent::Drop { pos, files, urls, .. } => {
                s.hovering = None;
                raw.events.push(egui::Event::PointerMoved(egui::pos2(pos.0, pos.1)));
                raw.dropped_files.extend(
                    files
                        .into_iter()
                        .chain(urls.into_iter().map(PathBuf::from))
                        .map(|path| Arc::new(DroppedPath(path)) as egui::DroppedFileHandle),
                );
            }
        }
    }
    if let Some(list) = &s.hovering {
        raw.hovered_files = if list.is_empty() {
            vec![egui::HoveredFile::default()]
        } else {
            list.iter().map(|p| egui::HoveredFile { path: Some(p.clone()), ..Default::default() }).collect()
        };
    }
}

/// A file dropped on the window, as egui wants it.
#[derive(Debug)]
struct DroppedPath(PathBuf);

impl egui::DroppedFile for DroppedPath {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

/// The clipboard's text (another app's, or ours). Files without any text (what Dolphin puts there) count as their
/// paths: egui only passes Ctrl+V on when there's text to paste, so without this it did nothing at all with them.
pub fn clipboard_text() -> Option<String> {
    let c = CTX.get()?;
    let offer = {
        let s = c.lock();
        if let Some((_, data)) = &s.own_selection {
            return data.text.clone();
        }
        s.selection.clone()?
    };
    let mimes = offer_mimes(&offer);
    let Some(mime) = TEXT_MIMES.iter().find(|m| mimes.iter().any(|x| x == *m)) else {
        let (files, _) = clipboard_files()?;
        return Some(files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n"));
    };
    let bytes = c.read_offer(&offer, mime)?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Puts text on the clipboard. False when not on Wayland (nothing was done).
pub fn set_clipboard_text(text: &str) -> bool {
    match CTX.get() {
        Some(c) => {
            c.set_selection(Payload::text(text));
            true
        }
        None => false,
    }
}

/// Copies (or cuts) files to the clipboard, the way Dolphin and Nautilus do.
pub fn set_clipboard_files(paths: &[PathBuf], cut: bool) {
    if let Some(c) = CTX.get() {
        c.set_selection(Payload::files(paths, cut));
    }
}

/// Files on the clipboard, and whether they were cut.
pub fn clipboard_files() -> Option<(Vec<PathBuf>, bool)> {
    let c = CTX.get()?;
    let offer = {
        let s = c.lock();
        if let Some((_, data)) = &s.own_selection {
            return data.files.clone();
        }
        s.selection.clone()?
    };
    let mimes = offer_mimes(&offer);
    if !mimes.iter().any(|m| m == URI_LIST) {
        return None;
    }
    let (files, _) = parse_uri_list(&c.read_offer(&offer, URI_LIST)?);
    if files.is_empty() {
        return None;
    }
    let cut = if mimes.iter().any(|m| m == KDE_CUT) {
        c.read_offer(&offer, KDE_CUT).is_some_and(|b| b.first() == Some(&b'1'))
    } else if mimes.iter().any(|m| m == GNOME_FILES) {
        c.read_offer(&offer, GNOME_FILES).is_some_and(|b| b.starts_with(b"cut"))
    } else {
        false
    };
    Some((files, cut))
}

/// Does the clipboard hold files? (Cheap: doesn't ask the other app for them.)
pub fn clipboard_has_files() -> bool {
    let Some(c) = CTX.get() else { return false };
    let s = c.lock();
    if let Some((_, data)) = &s.own_selection {
        return data.files.is_some();
    }
    s.selection.as_ref().is_some_and(|o| offer_mimes(o).iter().any(|m| m == URI_LIST))
}

/// Empties the clipboard if it holds what we put there.
pub fn clear_clipboard() {
    if let Some(c) = CTX.get() {
        let serial = {
            let mut s = c.lock();
            let Some((source, _)) = s.own_selection.take() else { return };
            source.destroy();
            s.last_serial
        };
        c.device.set_selection(None, serial);
        let _ = c.conn.flush();
    }
}

/// `file://` URI for a path.
pub fn path_to_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut out = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Files and links in a text/uri-list.
pub fn parse_uri_list(bytes: &[u8]) -> (Vec<PathBuf>, Vec<String>) {
    use std::os::unix::ffi::OsStringExt;
    let text = String::from_utf8_lossy(bytes);
    let mut files = Vec::new();
    let mut urls = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if let Some(rest) = line.strip_prefix("file://") {
            // file:///path or file://host/path
            let path = &rest[rest.find('/').unwrap_or(rest.len())..];
            files.push(PathBuf::from(std::ffi::OsString::from_vec(percent_decode(path))));
        } else if line.contains("://") {
            urls.push(line.to_owned());
        } else if line.starts_with('/') {
            files.push(PathBuf::from(line));
        }
    }
    (files, urls)
}

fn percent_decode(s: &str) -> Vec<u8> {
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(hi), Some(lo)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(hi << 4 | lo);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// A drag picture for when there's no thumbnail: a file card, with a badge
/// in `accent` saying how many items there are when it's more than one, and
/// a plus sign at the top when it can only be a copy.
pub fn file_card_icon(count: usize, accent: [u8; 3], copy_only: bool) -> Icon {
    const S: usize = 72;
    let mut px = vec![[0f32; 4]; S * S];
    // Signed distance to a rounded rectangle (negative inside).
    let rrect = |x: f32, y: f32, (x0, y0, x1, y1): (f32, f32, f32, f32), r: f32| {
        let qx = (x - (x0 + x1) / 2.0).abs() - ((x1 - x0) / 2.0 - r);
        let qy = (y - (y0 + y1) / 2.0).abs() - ((y1 - y0) / 2.0 - r);
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
    };
    let blend = |p: &mut [f32; 4], c: [f32; 3], a: f32| {
        let a = a.clamp(0.0, 1.0);
        for i in 0..3 {
            p[i] = c[i] * a + p[i] * (1.0 - a);
        }
        p[3] = a + p[3] * (1.0 - a);
    };
    let badge = count > 1;
    let card = (8.0, 6.0, 50.0, 60.0);
    let accent_f = accent.map(|c| c as f32 / 255.0);
    let digits = count.min(999).to_string();
    for y in 0..S {
        for x in 0..S {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let p = &mut px[y * S + x];
            // Soft shadow, then the card with an accent stripe.
            let shadow = rrect(fx - 1.5, fy - 2.5, card, 6.0);
            blend(p, [0.0; 3], (1.0 - shadow / 4.0).clamp(0.0, 1.0) * 0.35);
            let d = rrect(fx, fy, card, 6.0);
            blend(p, [0.97, 0.97, 0.98], 0.5 - d);
            if (14.0..44.0).contains(&fx) && d < -2.0 {
                for (i, line_y) in [18.0, 26.0, 34.0, 42.0].into_iter().enumerate() {
                    let len = if i == 3 { 18.0 } else { 30.0 };
                    if (fy - line_y).abs() < 1.5 && fx < 14.0 + len {
                        blend(p, if i == 0 { accent_f } else { [0.72, 0.74, 0.78] }, 1.0);
                    }
                }
            }
            if copy_only {
                let (dx, dy) = ((fx - 50.0).abs(), (fy - 12.0).abs());
                let d = dx.hypot(dy) - 10.0;
                blend(p, [1.0; 3], 0.5 - (d - 2.0));
                blend(p, [0.18, 0.62, 0.32], 0.5 - d);
                if (dx < 1.5 && dy < 5.5) || (dy < 1.5 && dx < 5.5) {
                    blend(p, [1.0; 3], 1.0);
                }
            }
            if badge {
                let r = if digits.len() > 2 { 15.0 } else { 13.0 };
                let d = (fx - 52.0).hypot(fy - 50.0) - r;
                blend(p, [1.0; 3], 0.5 - (d - 2.0));
                blend(p, accent_f, 0.5 - d);
            }
        }
    }
    if badge {
        // 3x5 digits, drawn 2x.
        const FONT: [u16; 10] = [0x7B6F, 0x2C97, 0x73E7, 0x73CF, 0x5BC9, 0x79CF, 0x79EF, 0x7249, 0x7BEF, 0x7BCF];
        let w = digits.len() * 8 - 2;
        let (ox, oy) = (52 - w / 2, 50 - 5);
        for (i, ch) in digits.bytes().enumerate() {
            let glyph = FONT[(ch - b'0') as usize];
            for row in 0..5 {
                for col in 0..3 {
                    if glyph >> (14 - (row * 3 + col)) & 1 == 1 {
                        for dy in 0..2 {
                            for dx in 0..2 {
                                let (x, y) = (ox + i * 8 + col * 2 + dx, oy + row * 2 + dy);
                                if x < S && y < S {
                                    px[y * S + x] = [1.0, 1.0, 1.0, 1.0];
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let rgba = px
        .iter()
        .flat_map(|p| {
            // Blended premultiplied; the Icon wants straight alpha.
            let a = p[3].max(1e-4);
            let un = |c: f32| ((c / a).clamp(0.0, 1.0) * 255.0).round() as u8;
            [un(p[0]), un(p[1]), un(p[2]), (p[3] * 255.0).round() as u8]
        })
        .collect();
    Icon { width: S as u32, height: S as u32, rgba, scale: 1 }
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

static CTX: OnceLock<Ctx> = OnceLock::new();
static TRIED: AtomicBool = AtomicBool::new(false);

struct Ctx {
    conn: Connection,
    qh: QueueHandle<State>,
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    ddm: WlDataDeviceManager,
    device: WlDataDevice,
    /// winit's surface (our main window).
    window: WlSurface,
    wake: Box<dyn Fn() + Send + Sync>,
    shared: Mutex<Shared>,
}

#[derive(Default)]
struct Shared {
    // The pointer over our window.
    on_window: bool,
    buttons: u32,
    /// The press of the left button, while it's held: what a drag out starts from. (Only the left one: a right-click
    /// in the middle of a drag used to take its place, and the drag then never left the window.)
    left_serial: Option<u32>,
    pointer_pos: (f64, f64),
    release_pending: bool,
    /// Latest input serial (key or button), for setting the clipboard.
    last_serial: u32,

    out: Option<OutDrag>,

    incoming: Option<Incoming>,
    drop_events: Vec<DropEvent>,
    /// Files being dragged over the window, for egui's hovered_files.
    hovering: Option<Vec<PathBuf>>,

    /// What the clipboard holds (None: empty).
    selection: Option<WlDataOffer>,
    /// Set while the clipboard holds something we put there.
    own_selection: Option<(WlDataSource, Arc<Payload>)>,
}

struct OutDrag {
    source: WlDataSource,
    icon: Option<(WlSurface, WlBuffer)>,
    tx: mpsc::Sender<DragEnd>,
    action: DragAction,
}

struct Incoming {
    offer: WlDataOffer,
    /// The format being read: text/uri-list, or a browser's link formats.
    mime: &'static str,
    preferred: DndAction,
    pos: (f32, f32),
    files: Vec<PathBuf>,
    urls: Vec<String>,
    dropped: bool,
}

/// What we hand out: dragged or copied files, or copied text.
struct Payload {
    text: Option<String>,
    files: Option<(Vec<PathBuf>, bool)>,
}

impl Payload {
    fn text(text: &str) -> Self {
        Self { text: Some(text.to_owned()), files: None }
    }

    fn files(paths: &[PathBuf], cut: bool) -> Self {
        let text = paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n");
        Self { text: Some(text), files: Some((paths.to_vec(), cut)) }
    }

    fn mimes(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.files.is_some() {
            out.extend([URI_LIST, GNOME_FILES, KDE_CUT]);
        }
        if self.text.is_some() {
            out.extend(TEXT_MIMES);
        }
        out
    }

    fn bytes(&self, mime: &str) -> Vec<u8> {
        let uris = || {
            self.files.as_ref().map(|(p, _)| p.iter().map(|p| path_to_uri(p)).collect::<Vec<_>>()).unwrap_or_default()
        };
        let cut = self.files.as_ref().is_some_and(|(_, cut)| *cut);
        match mime {
            URI_LIST => uris().iter().map(|u| format!("{u}\r\n")).collect::<String>().into_bytes(),
            GNOME_FILES => format!("{}\n{}", if cut { "cut" } else { "copy" }, uris().join("\n")).into_bytes(),
            KDE_CUT => if cut { b"1".to_vec() } else { b"0".to_vec() },
            _ => self.text.clone().unwrap_or_default().into_bytes(),
        }
    }
}

enum SourceKind {
    Drag(Arc<Payload>),
    Clip(Arc<Payload>),
}

#[derive(Default)]
struct OfferData {
    mimes: Mutex<Vec<String>>,
    action: Mutex<Option<DndAction>>,
}

/// What can be dropped, best first: files (and links) as a URI list, then the formats browsers drag links in.
const DROP_MIMES: [&str; 6] = [URI_LIST, "text/x-moz-url", "_NETSCAPE_URL", "text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];

/// Files and links in a drop, whatever format it came in.
fn parse_drop(mime: &str, bytes: &[u8]) -> (Vec<PathBuf>, Vec<String>) {
    match mime {
        URI_LIST => parse_uri_list(bytes),
        // Firefox: UTF-16 "url\ntitle".
        "text/x-moz-url" => {
            let units: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
            let text = String::from_utf16_lossy(&units);
            parse_uri_list(text.lines().next().unwrap_or_default().as_bytes())
        }
        // "url\ntitle", or plain text that may be a link or a path.
        _ => {
            let text = String::from_utf8_lossy(bytes);
            let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
            if first.contains("://") || first.starts_with('/') {
                parse_uri_list(first.as_bytes())
            } else {
                (Vec::new(), Vec::new())
            }
        }
    }
}

fn offer_mimes(offer: &WlDataOffer) -> Vec<String> {
    offer.data::<OfferData>().map(|d| d.mimes.lock().unwrap().clone()).unwrap_or_default()
}

/// The action the compositor picked, when it isn't the one we asked for: the user held Ctrl or Shift.
fn forced(inc: &Incoming) -> Option<DragAction> {
    let action = inc.offer.data::<OfferData>().and_then(|d| *d.action.lock().unwrap())?;
    let picked = if action.contains(DndAction::Move) {
        DndAction::Move
    } else if action.contains(DndAction::Copy) {
        DndAction::Copy
    } else {
        return None;
    };
    (picked != inc.preferred).then(|| to_action(picked))
}

fn same(a: &WlSurface, b: &WlSurface) -> bool {
    a.id().protocol_id() == b.id().protocol_id()
}

fn to_action(a: DndAction) -> DragAction {
    if a.contains(DndAction::Move) {
        DragAction::Move
    } else if a.contains(DndAction::Copy) {
        DragAction::Copy
    } else if a.contains(DndAction::Ask) {
        DragAction::Ask
    } else {
        DragAction::None
    }
}

impl Ctx {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wake(&self) {
        let _ = self.conn.flush();
        (self.wake)();
    }

    fn set_selection(&self, payload: Payload) {
        let payload = Arc::new(payload);
        let source = self.ddm.create_data_source(&self.qh, SourceKind::Clip(payload.clone()));
        for mime in payload.mimes() {
            source.offer(mime.into());
        }
        let serial = {
            let mut s = self.lock();
            if let Some((old, _)) = s.own_selection.replace((source.clone(), payload)) {
                old.destroy();
            }
            s.last_serial
        };
        self.device.set_selection(Some(&source), serial);
        let _ = self.conn.flush();
    }

    /// Asks the offer's owner for `mime` and waits (a little) for it.
    fn read_offer(&self, offer: &WlDataOffer, mime: &str) -> Option<Vec<u8>> {
        let (read, write) = pipe().ok()?;
        offer.receive(mime.into(), write.as_fd());
        drop(write);
        self.conn.flush().ok()?;
        read_all(read, READ_TIMEOUT)
    }

    fn make_icon(&self, icon: &Icon) -> Option<(WlSurface, WlBuffer)> {
        let (shm, compositor) = (self.shm.as_ref()?, self.compositor.as_ref()?);
        let (w, h) = (icon.width as i32, icon.height as i32);
        if w <= 0 || h <= 0 || icon.rgba.len() < (w * h * 4) as usize {
            return None;
        }
        let size = (w * h * 4) as usize;
        let mut pixels = Vec::with_capacity(size);
        for px in icon.rgba.chunks_exact(4).take((w * h) as usize) {
            let a = px[3] as u32;
            let pm = |c: u8| ((c as u32 * a + 127) / 255) as u8;
            // ARGB8888, little-endian: B, G, R, A.
            pixels.extend([pm(px[2]), pm(px[1]), pm(px[0]), px[3]]);
        }
        let mut file = memfd()?;
        file.write_all(&pixels).ok()?;
        let pool = shm.create_pool(file.as_fd(), size as i32, &self.qh, ());
        let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &self.qh, ());
        pool.destroy();
        let surface = compositor.create_surface(&self.qh, ());
        if icon.scale > 1 && surface.version() >= 3 {
            surface.set_buffer_scale(icon.scale);
        }
        Some((surface, buffer))
    }

    fn end_drag(&self, finished: bool) {
        let Some(out) = self.lock().out.take() else { return };
        let _ = out.tx.send(DragEnd { dropped: finished, action: if finished { out.action } else { DragAction::None } });
        out.source.destroy();
        if let Some((surface, buffer)) = out.icon {
            surface.destroy();
            buffer.destroy();
        }
        self.lock().release_pending = true;
        self.wake();
    }

    // ----- drops coming in -----

    fn drag_enter(&'static self, serial: u32, surface: &WlSurface, x: f64, y: f64, offer: Option<WlDataOffer>) {
        self.forget_incoming();
        let Some(offer) = offer else { return };
        let mimes = offer_mimes(&offer);
        let mime = DROP_MIMES.into_iter().find(|m| mimes.iter().any(|x| x == m));
        let Some(mime) = mime.filter(|_| same(surface, &self.window)) else {
            // A dialog window, or something that isn't files or links.
            offer.accept(serial, None);
            offer.destroy();
            self.wake();
            return;
        };
        offer.accept(serial, Some(mime.into()));
        if offer.version() >= 3 {
            offer.set_actions(DndAction::Copy | DndAction::Move, DndAction::Copy);
        }
        let pos = (x as f32, y as f32);
        {
            let mut s = self.lock();
            s.incoming = Some(Incoming { offer: offer.clone(), mime, preferred: DndAction::Copy, pos, files: Vec::new(), urls: Vec::new(), dropped: false });
            s.drop_events.push(DropEvent::Hover { pos, files: Vec::new(), urls: Vec::new(), forced: None });
        }
        self.wake();
        // Ask what is being dragged, for the hover feedback (on another
        // thread: the sender may be ourselves, and this thread must answer).
        std::thread::spawn(move || {
            let Some(bytes) = self.read_offer(&offer, mime) else { return };
            let (files, urls) = parse_drop(mime, &bytes);
            let mut s = self.lock();
            let Some(inc) = s.incoming.as_mut().filter(|i| i.offer == offer && !i.dropped) else { return };
            inc.files = files.clone();
            inc.urls = urls.clone();
            let (pos, forced) = (inc.pos, forced(inc));
            s.drop_events.push(DropEvent::Hover { pos, files, urls, forced });
            drop(s);
            (self.wake)();
        });
    }

    fn drag_motion(&self, x: f64, y: f64) {
        let mut s = self.lock();
        let Some(inc) = s.incoming.as_mut().filter(|i| !i.dropped) else { return };
        inc.pos = (x as f32, y as f32);
        let event = DropEvent::Hover { pos: inc.pos, files: inc.files.clone(), urls: inc.urls.clone(), forced: forced(inc) };
        // One hover per frame is plenty.
        if matches!(s.drop_events.last(), Some(DropEvent::Hover { .. })) {
            s.drop_events.pop();
        }
        s.drop_events.push(event);
        drop(s);
        (self.wake)();
    }

    fn forget_incoming(&self) {
        let mut s = self.lock();
        if let Some(inc) = s.incoming.take() {
            if !inc.dropped {
                inc.offer.destroy();
                s.drop_events.push(DropEvent::Leave);
            } else {
                // The drop is still being read; it cleans up after itself.
                s.incoming = Some(inc);
            }
        }
    }

    fn drag_leave(&self) {
        let dropped = self.lock().incoming.as_ref().is_some_and(|i| i.dropped);
        if !dropped {
            self.forget_incoming();
            self.wake();
        }
    }

    fn drag_drop(&'static self) {
        let (offer, pos, mime, forced) = {
            let mut s = self.lock();
            let Some(inc) = s.incoming.as_mut() else { return };
            inc.dropped = true;
            (inc.offer.clone(), inc.pos, inc.mime, forced(inc))
        };
        std::thread::spawn(move || {
            let (files, urls) = self.read_offer(&offer, mime).map(|b| parse_drop(mime, &b)).unwrap_or_default();
            let action = offer.data::<OfferData>().and_then(|d| *d.action.lock().unwrap());
            if offer.version() >= 3 && action.is_some_and(|a| a.intersects(DndAction::Copy | DndAction::Move)) {
                offer.finish();
            }
            offer.destroy();
            {
                let mut s = self.lock();
                if s.incoming.as_ref().is_some_and(|i| i.offer == offer) {
                    s.incoming = None;
                }
                if files.is_empty() && urls.is_empty() {
                    s.drop_events.push(DropEvent::Leave);
                } else {
                    s.drop_events.push(DropEvent::Drop { pos, files, urls, forced });
                }
            }
            self.wake();
        });
    }
}

// ---------------------------------------------------------------------------
// Setup and the event thread
// ---------------------------------------------------------------------------

#[derive(Default)]
struct State {
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    ddm: Option<WlDataDeviceManager>,
    seat: Option<WlSeat>,
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
}

unsafe fn start(
    display: *mut std::ffi::c_void,
    surface: *mut std::ffi::c_void,
    wake: Box<dyn Fn() + Send + Sync>,
) -> Result<(), String> {
    // SAFETY: winit's live wl_display; a foreign display is never closed by us.
    let backend = unsafe { Backend::from_foreign_display(display.cast()) };
    let conn = Connection::from_backend(backend);
    let mut queue: EventQueue<State> = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    let mut state = State::default();
    queue.roundtrip(&mut state).map_err(|e| format!("Wayland roundtrip failed: {e}"))?;
    let ddm = state.ddm.clone().ok_or("The compositor has no wl_data_device_manager")?;
    let seat = state.seat.clone().ok_or("The compositor has no wl_seat")?;
    // SAFETY: winit's live wl_surface for our window.
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.cast()) }.map_err(|_| "Bad window surface")?;
    let window = WlSurface::from_id(&conn, id).map_err(|_| "Bad window surface")?;
    let device = ddm.get_data_device(&seat, &qh, ());
    let ctx = Ctx {
        conn: conn.clone(),
        qh,
        compositor: state.compositor.clone(),
        shm: state.shm.clone(),
        ddm,
        device,
        window,
        wake,
        shared: Mutex::new(Shared::default()),
    };
    if CTX.set(ctx).is_err() {
        return Ok(());
    }
    // Seat capabilities: the pointer and keyboard.
    queue.roundtrip(&mut state).map_err(|e| format!("Wayland roundtrip failed: {e}"))?;
    std::thread::Builder::new()
        .name("wl-dnd".into())
        .spawn(move || {
            while queue.blocking_dispatch(&mut state).is_ok() {}
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(state: &mut Self, registry: &WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(registry.bind(name, version.min(4), qh, ())),
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "wl_data_device_manager" => state.ddm = Some(registry.bind(name, version.min(3), qh, ())),
                "wl_seat" if state.seat.is_none() => state.seat = Some(registry.bind(name, version.min(5), qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(state: &mut Self, seat: &WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(caps) } = event {
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
            if caps.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        }
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(_: &mut Self, _: &WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let Some(c) = CTX.get() else { return };
        let mut s = c.lock();
        match event {
            wl_pointer::Event::Enter { serial, surface, surface_x, surface_y } => {
                s.on_window = same(&surface, &c.window);
                s.last_serial = serial;
                if s.on_window {
                    s.pointer_pos = (surface_x, surface_y);
                    s.buttons = 0;
                    s.left_serial = None;
                }
            }
            wl_pointer::Event::Leave { surface, .. } => {
                if same(&surface, &c.window) {
                    // Left while a button was down: the compositor took the
                    // pointer (window move, edge snapping, a drag). winit
                    // won't hear that button come up.
                    if s.buttons > 0 {
                        s.release_pending = true;
                        drop(s);
                        (c.wake)();
                        s = c.lock();
                    }
                    s.on_window = false;
                    s.buttons = 0;
                    s.left_serial = None;
                }
            }
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => {
                if s.on_window {
                    s.pointer_pos = (surface_x, surface_y);
                }
            }
            wl_pointer::Event::Button { serial, state, button, .. } => {
                const BTN_LEFT: u32 = 0x110;
                s.last_serial = serial;
                if s.on_window {
                    let pressed = state == WEnum::Value(wl_pointer::ButtonState::Pressed);
                    s.buttons = if pressed { s.buttons + 1 } else { s.buttons.saturating_sub(1) };
                    if button == BTN_LEFT {
                        s.left_serial = pressed.then_some(serial);
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlKeyboard, ()> for State {
    fn event(_: &mut Self, _: &WlKeyboard, event: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let Some(c) = CTX.get() else { return };
        match event {
            wl_keyboard::Event::Enter { serial, .. } | wl_keyboard::Event::Key { serial, .. } => c.lock().last_serial = serial,
            // The keymap's fd closes when dropped.
            _ => {}
        }
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(_: &mut Self, _: &WlDataDevice, event: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let Some(c) = CTX.get() else { return };
        match event {
            wl_data_device::Event::Enter { serial, surface, x, y, id } => c.drag_enter(serial, &surface, x, y, id),
            wl_data_device::Event::Motion { x, y, .. } => c.drag_motion(x, y),
            wl_data_device::Event::Leave => c.drag_leave(),
            wl_data_device::Event::Drop => c.drag_drop(),
            wl_data_device::Event::Selection { id } => {
                let mut s = c.lock();
                if let Some(old) = std::mem::replace(&mut s.selection, id) {
                    old.destroy();
                }
            }
            _ => {}
        }
    }

    event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, OfferData::default()),
    ]);
}

impl Dispatch<WlDataOffer, OfferData> for State {
    fn event(_: &mut Self, _: &WlDataOffer, event: wl_data_offer::Event, data: &OfferData, _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_offer::Event::Offer { mime_type } => data.mimes.lock().unwrap().push(mime_type),
            wl_data_offer::Event::Action { dnd_action: WEnum::Value(a) } => {
                *data.action.lock().unwrap() = Some(a);
                // A new hover so the drop label follows Ctrl / Shift right away.
                if let Some(c) = CTX.get() {
                    let mut s = c.lock();
                    if let Some(inc) = s.incoming.as_ref().filter(|i| !i.dropped) {
                        let event = DropEvent::Hover { pos: inc.pos, files: inc.files.clone(), urls: inc.urls.clone(), forced: forced(inc) };
                        s.drop_events.push(event);
                        drop(s);
                        (c.wake)();
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlDataSource, SourceKind> for State {
    fn event(_: &mut Self, source: &WlDataSource, event: wl_data_source::Event, kind: &SourceKind, _: &Connection, _: &QueueHandle<Self>) {
        let Some(c) = CTX.get() else { return };
        match event {
            wl_data_source::Event::Send { mime_type, fd } => {
                let payload = match kind {
                    SourceKind::Drag(p) | SourceKind::Clip(p) => p.clone(),
                };
                // Written on its own thread: the reader may be ourselves.
                std::thread::spawn(move || {
                    let _ = File::from(fd).write_all(&payload.bytes(&mime_type));
                });
            }
            wl_data_source::Event::Action { dnd_action: WEnum::Value(a) } => {
                if let Some(out) = c.lock().out.as_mut() {
                    out.action = to_action(a);
                }
            }
            wl_data_source::Event::DndFinished => c.end_drag(true),
            wl_data_source::Event::Cancelled => match kind {
                SourceKind::Drag(_) => c.end_drag(false),
                SourceKind::Clip(_) => {
                    let mut s = c.lock();
                    if s.own_selection.as_ref().is_some_and(|(own, _)| own == source) {
                        s.own_selection = None;
                    }
                    drop(s);
                    source.destroy();
                }
            },
            _ => {}
        }
    }
}

delegate_noop!(State: ignore WlCompositor);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore WlShmPool);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ignore WlDataDeviceManager);

// ---------------------------------------------------------------------------
// A little libc
// ---------------------------------------------------------------------------

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn pipe2(fds: *mut c_int, flags: c_int) -> c_int;
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    fn memfd_create(name: *const c_char, flags: c_uint) -> c_int;
}

const O_CLOEXEC: c_int = 0o2000000;

fn pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as c_int; 2];
    // SAFETY: a two-int buffer, as pipe2 wants.
    if unsafe { pipe2(fds.as_mut_ptr(), O_CLOEXEC) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: pipe2 just gave us both descriptors.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

fn memfd() -> Option<File> {
    // SAFETY: a NUL-terminated name; MFD_CLOEXEC.
    let fd = unsafe { memfd_create(c"wl-dnd-icon".as_ptr(), 1) };
    // SAFETY: a fresh descriptor we own.
    (fd >= 0).then(|| unsafe { File::from_raw_fd(fd) })
}

/// Reads until the writer closes, or gives up after `timeout`.
fn read_all(fd: OwnedFd, timeout: Duration) -> Option<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    let mut file = File::from(fd);
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        let mut pfd = PollFd { fd: file.as_raw_fd(), events: 1, revents: 0 };
        // SAFETY: one valid pollfd.
        let ready = unsafe { poll(&mut pfd, 1, left.as_millis().max(1) as c_int) };
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return None;
        }
        if ready == 0 {
            return None;
        }
        match file.read(&mut buf) {
            Ok(0) => return Some(out),
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return Some(out),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_round_trip() {
        let p = PathBuf::from("/run/media/yama/Data/kuvat/ä ö #1%.png");
        let uri = path_to_uri(&p);
        assert!(uri.starts_with("file:///run/media/yama/Data/kuvat/"));
        let (files, urls) = parse_uri_list(format!("{uri}\r\nhttps://example.com/a\r\n# comment\r\n").as_bytes());
        assert_eq!(files, vec![p]);
        assert_eq!(urls, vec!["https://example.com/a".to_string()]);
        let (files, _) = parse_uri_list(b"file://localhost/tmp/a%20b");
        assert_eq!(files, vec![PathBuf::from("/tmp/a b")]);
    }

    #[test]
    fn browser_links() {
        let moz: Vec<u8> = "https://example.com/page\nA page".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(parse_drop("text/x-moz-url", &moz).1, vec!["https://example.com/page".to_string()]);
        assert_eq!(parse_drop("_NETSCAPE_URL", b"https://a.b/c\nTitle").1, vec!["https://a.b/c".to_string()]);
        assert_eq!(parse_drop("text/plain", b"  https://a.b/c  ").1, vec!["https://a.b/c".to_string()]);
        let (f, u) = parse_drop("text/plain", b"just some words");
        assert!(f.is_empty() && u.is_empty());
    }
}

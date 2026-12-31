// YUVA PATCH: ends a drag whose button release Windows' drag loop never saw.
//
// DoDragDrop learns about the release from mouse messages and from the thread's
// input state. Both can miss it: when the loop loses the mouse capture mid-drag,
// the release goes to whatever window is under the cursor. The loop then either
// keeps believing the button is held, or sleeps because no message arrives. The
// copy/move cursor stays and clicks go nowhere.
//
// So a small thread asks the hardware instead while a drag runs. Once the button
// has been up for GRACE and the loop still goes on, it wakes the loop with a
// message, and QueryContinueDrag (through `Shared::verdict`) ends the drag.

use std::sync::{
    atomic::{AtomicBool, AtomicI32, Ordering::SeqCst},
    Arc,
};
use std::time::{Duration, Instant};

use windows::{
    core::HRESULT,
    Win32::{
        Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, HWND, LPARAM, POINT, WPARAM},
        Graphics::Gdi::ScreenToClient,
        UI::WindowsAndMessaging::{
            GetCursorPos, GetGUIThreadInfo, GetWindowThreadProcessId, PostMessageW,
            PostThreadMessageW, GUITHREADINFO, WM_LBUTTONUP, WM_MOUSEMOVE,
        },
    },
};

/// How often the button is looked at.
const POLL: Duration = Duration::from_millis(15);
/// A normal release ends the drag well within this; only then step in.
const GRACE: Duration = Duration::from_millis(300);
/// Time between two attempts to wake the loop.
const NUDGE_EVERY: Duration = Duration::from_millis(100);
/// Still not over this long after the release: say so in the log, once.
const REPORT_AFTER: Duration = Duration::from_secs(5);
/// A missed release still counts as a drop if the cursor is this close (pixels)
/// to where the button came up. Further away it's a cancel: better to drag
/// again than to have the file land in whatever folder is there now.
const DROP_RADIUS: i32 = 16;

#[derive(Default)]
pub(super) struct Shared {
    /// The button has been up for GRACE, yet the loop goes on.
    missed_release: AtomicBool,
    release_x: AtomicI32,
    release_y: AtomicI32,
    /// QueryContinueDrag has ended the drag; the target may still be busy with the drop.
    ended: AtomicBool,
    /// DoDragDrop has returned.
    done: AtomicBool,
}

impl Shared {
    /// For QueryContinueDrag: how to end a drag whose release got lost. None while all is well.
    pub(super) fn verdict(&self) -> Option<HRESULT> {
        if !self.missed_release.load(SeqCst) {
            return None;
        }

        let near = cursor().is_some_and(|at| {
            (at.x - self.release_x.load(SeqCst)).abs() <= DROP_RADIUS
                && (at.y - self.release_y.load(SeqCst)).abs() <= DROP_RADIUS
        });

        log::warn!(
            "Drag out: Windows missed the button release; ended the drag as a {}",
            if near { "drop" } else { "cancel" }
        );

        Some(if near { DRAGDROP_S_DROP } else { DRAGDROP_S_CANCEL })
    }

    pub(super) fn ended(&self) {
        self.ended.store(true, SeqCst);
    }
}

/// Runs for as long as it lives. Start it on the thread that calls DoDragDrop.
pub(super) struct Watchdog(Arc<Shared>);

impl Watchdog {
    pub(super) fn start() -> Self {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThreadId() -> u32;
        }

        let shared = Arc::new(Shared::default());
        let watched = Arc::clone(&shared);
        // SAFETY: plain Win32 call.
        let drag_thread = unsafe { GetCurrentThreadId() };

        // Without the thread, drags simply work the way they did before.
        if let Err(error) = std::thread::Builder::new()
            .name("drag-watchdog".into())
            .spawn(move || watch(&watched, drag_thread))
        {
            log::warn!("Drag out: no watchdog for this drag: {error}");
        }

        Self(shared)
    }

    pub(super) fn shared(&self) -> Arc<Shared> {
        Arc::clone(&self.0)
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.0.done.store(true, SeqCst);
    }
}

fn watch(shared: &Shared, drag_thread: u32) {
    let mut ole_window = None;
    let mut up_since: Option<Instant> = None;
    let mut last_nudge: Option<Instant> = None;
    let mut reported = false;

    while !shared.done.load(SeqCst) {
        if ole_window.is_none() {
            ole_window = capture_window(drag_thread);
        }

        let button_down = super::left_button_physically_down();
        let already_missed = shared.missed_release.load(SeqCst);

        // Once missed, it stays missed: clicking around in a stuck drag must not
        // look like a new release (and drop the files where that click was).
        if button_down && !already_missed {
            up_since = None;
        } else if up_since.is_none() {
            up_since = Some(Instant::now());
            if let Some(at) = cursor() {
                shared.release_x.store(at.x, SeqCst);
                shared.release_y.store(at.y, SeqCst);
            }
        }

        let up_for = up_since.map_or(Duration::ZERO, |since| since.elapsed());
        let ended = shared.ended.load(SeqCst);
        let missed = up_for >= GRACE && !ended;

        if missed && !already_missed {
            shared.missed_release.store(true, SeqCst);
        }

        // Esc must work too when the loop is asleep.
        if (missed || (!ended && super::escape_physically_down()))
            && last_nudge.map_or(true, |last| last.elapsed() >= NUDGE_EVERY)
        {
            last_nudge = Some(Instant::now());
            nudge(ole_window, drag_thread, button_down);
        }

        if up_for >= REPORT_AFTER && !reported {
            reported = true;
            if ended {
                log::warn!("Drag out: still waiting for the program the files were dropped on");
            } else {
                log::warn!("Drag out: the button is up, but Windows' drag loop does not react");
            }
        }

        std::thread::sleep(POLL);
    }
}

fn cursor() -> Option<POINT> {
    let mut at = POINT::default();
    // SAFETY: the pointer is valid for the call.
    unsafe { GetCursorPos(&mut at) }.ok().map(|()| at)
}

/// The hidden window of the drag loop: the one of the drag's own thread that has the mouse capture.
fn capture_window(drag_thread: u32) -> Option<HWND> {
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };

    // SAFETY: `info` is valid and its size is set. The threads share their input
    // state, so the capture can also be the main window's: check whose it is.
    unsafe {
        GetGUIThreadInfo(drag_thread, &mut info).ok()?;
        (info.hwndCapture.0 != 0
            && GetWindowThreadProcessId(info.hwndCapture, None) == drag_thread)
            .then_some(info.hwndCapture)
    }
}

/// Wakes the drag loop with a mouse message, so that it asks QueryContinueDrag again.
fn nudge(ole_window: Option<HWND>, drag_thread: u32, button_down: bool) {
    const MK_LBUTTON: usize = 1;

    let screen = cursor().unwrap_or_default();
    let pack = |at: POINT| LPARAM((((at.y as u16 as u32) << 16) | at.x as u16 as u32) as i32 as isize);
    let keys = WPARAM(if button_down { MK_LBUTTON } else { 0 });

    // SAFETY: plain Win32 calls; a window or thread that is gone just makes them fail.
    unsafe {
        if let Some(window) = ole_window {
            let mut client = screen;
            let _ = ScreenToClient(window, &mut client);
            let _ = PostMessageW(window, WM_MOUSEMOVE, keys, pack(client));
            if !button_down {
                let _ = PostMessageW(window, WM_LBUTTONUP, keys, pack(client));
            }
        }
        let _ = PostThreadMessageW(drag_thread, WM_MOUSEMOVE, keys, pack(screen));
    }
}

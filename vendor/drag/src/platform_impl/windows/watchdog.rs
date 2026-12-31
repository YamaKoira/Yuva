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
//
// A program that is slow to answer holds up the loop as well. That isn't a missed
// release: Windows' own message about it is still in the queue, and once the loop
// gets to it, it's a normal drop.

use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering::SeqCst},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

use windows::{
    core::HRESULT,
    Win32::{
        Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, HWND, LPARAM, POINT, S_OK, WPARAM},
        Graphics::Gdi::ScreenToClient,
        UI::WindowsAndMessaging::{
            GetCursorPos, GetGUIThreadInfo, GetMessageTime, GetWindowThreadProcessId, PostMessageW,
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

#[derive(Default)]
pub(super) struct Shared {
    /// The button has been up for GRACE, yet the loop goes on.
    missed_release: AtomicBool,
    /// When the button came up, on the clock of Windows' messages.
    released_at: AtomicU32,
    /// When the loop first asked after `missed_release`.
    awake_since: Mutex<Option<Instant>>,
    /// QueryContinueDrag has ended the drag; the target may still be busy with the drop.
    ended: AtomicBool,
    /// DoDragDrop has returned.
    done: AtomicBool,
}

impl Shared {
    /// For QueryContinueDrag: how to end a drag whose release got lost. None while all is well.
    /// Always a cancel: the cursor may be over another folder by now, and dragging again beats
    /// having the files land there.
    pub(super) fn verdict(&self, ole_says_up: bool) -> Option<HRESULT> {
        if !self.missed_release.load(SeqCst) {
            return None;
        }

        // The real release, just late. (The time tells it from the nudges, which come later.)
        // SAFETY: plain Win32 call.
        let message = unsafe { GetMessageTime() } as u32;
        let since_release = message.wrapping_sub(self.released_at.load(SeqCst)) as i32;
        if ole_says_up && (-100..=100).contains(&since_release) {
            return Some(DRAGDROP_S_DROP);
        }

        // The loop may only just have come back from a slow program: let it get to its queue.
        let mut awake = self.awake_since.lock().unwrap_or_else(|e| e.into_inner());
        if awake.get_or_insert_with(Instant::now).elapsed() < GRACE {
            return Some(S_OK);
        }

        log::warn!("Drag out: Windows missed the button release; cancelled the drag");
        Some(DRAGDROP_S_CANCEL)
    }

    pub(super) fn ended(&self) {
        self.ended.store(true, SeqCst);
    }
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetTickCount() -> u32;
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
        // look like a drag that is still going on.
        if button_down && !already_missed {
            up_since = None;
        } else if up_since.is_none() {
            up_since = Some(Instant::now());
            // SAFETY: plain Win32 call.
            shared.released_at.store(unsafe { GetTickCount() }, SeqCst);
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

    let mut screen = POINT::default();
    // SAFETY: the pointer is valid for the call.
    let _ = unsafe { GetCursorPos(&mut screen) };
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

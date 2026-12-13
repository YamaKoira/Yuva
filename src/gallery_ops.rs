//! File operations of the folder view: new folder, copy / cut / paste (through
//! the system clipboard on Windows, so files go back and forth with Explorer and
//! Yile), copy or move to another folder, and duplicate.
//!
//! Copies and moves run on a worker thread; the result comes back through a
//! channel that the UI polls (`poll_transfer`).

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
};

/// What a finished copy / move did.
pub(crate) struct TransferDone {
    /// Where the items ended up.
    pub(crate) created: Vec<PathBuf>,
    pub(crate) moved: bool,
    pub(crate) failed: usize,
    pub(crate) first_error: Option<String>,
}

pub(crate) struct TransferTask {
    pub(crate) rx: Receiver<TransferDone>,
    pub(crate) dest: PathBuf,
}

/// Copy (or move) `sources` into `dest` in the background. Names that are
/// taken get " (2)", " (3)"… like Explorer; copying into the same folder makes
/// a duplicate, moving into the same folder does nothing.
pub(crate) fn start_transfer(
    ctx: &eframe::egui::Context,
    sources: Vec<PathBuf>,
    dest: PathBuf,
    moving: bool,
) -> TransferTask {
    let (tx, rx) = mpsc::channel();
    let thread_ctx = ctx.clone();
    let thread_dest = dest.clone();

    std::thread::spawn(move || {
        let mut done = TransferDone {
            created: Vec::new(),
            moved: moving,
            failed: 0,
            first_error: None,
        };

        for source in sources {
            match transfer_one(&source, &thread_dest, moving) {
                Ok(Some(target)) => {
                    tracing::info!(from = %source.display(), to = %target.display(), moving, "Transferred");
                    done.created.push(target);
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::error!(from = %source.display(), to = %thread_dest.display(), moving, error = %error, "Transfer failed");
                    done.failed += 1;
                    done.first_error.get_or_insert(error);
                }
            }
        }

        let _ = tx.send(done);
        thread_ctx.request_repaint();
    });

    TransferTask { rx, dest }
}

fn transfer_one(source: &Path, dest: &Path, moving: bool) -> Result<Option<PathBuf>, String> {
    let Some(name) = source.file_name() else {
        return Err("Can't copy a drive".to_owned());
    };

    if !source.exists() {
        return Err(format!("{} no longer exists", source.display()));
    }

    let same_folder = source.parent().is_some_and(|parent| same_path(parent, dest));
    if moving && same_folder {
        return Ok(None);
    }

    // A folder into itself (or one of its own subfolders) would never end.
    if source.is_dir() && is_inside(dest, source) {
        return Err(format!("Can't put \"{}\" inside itself", name.to_string_lossy()));
    }

    let target = unique_target(dest, &name.to_string_lossy(), source.is_dir());

    if moving {
        move_path(source, &target).map_err(|error| error.to_string())?;
    } else if source.is_dir() {
        copy_dir(source, &target).map_err(|error| error.to_string())?;
    } else {
        fs::copy(source, &target).map_err(|error| error.to_string())?;
    }

    Ok(Some(target))
}

/// `name` in `dir`, or "name (2).ext", "name (3).ext"… if it's taken.
pub(crate) fn unique_target(dir: &Path, name: &str, is_dir: bool) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }

    let (stem, extension) = match (is_dir, name.rfind('.')) {
        (false, Some(dot)) if dot > 0 => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    };

    // "photo (2).png" copied again becomes "photo (3).png", not "photo (2) (2).png".
    let stem = match stem.rfind(" (") {
        Some(at) if stem.ends_with(')') && stem[at + 2..stem.len() - 1].parse::<u32>().is_ok() => &stem[..at],
        _ => stem,
    };

    (2..)
        .map(|n| dir.join(format!("{stem} ({n}){extension}")))
        .find(|candidate| !candidate.exists())
        .unwrap_or(first)
}

fn move_path(source: &Path, target: &Path) -> io::Result<()> {
    match fs::rename(source, target) {
        Ok(()) => Ok(()),
        // Another drive: copy, then remove the original.
        Err(_) => {
            if source.is_dir() {
                copy_dir(source, target)?;
                fs::remove_dir_all(source)
            } else {
                fs::copy(source, target)?;
                fs::remove_file(source)
            }
        }
    }
}

fn copy_dir(source: &Path, target: &Path) -> io::Result<()> {
    fs::create_dir(target)?;

    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let from = entry.path();
        let to = target.join(entry.file_name());

        if entry.file_type()?.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }

    Ok(())
}

fn normalized(path: &Path) -> String {
    let text = fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned();
    if cfg!(windows) { text.to_lowercase() } else { text }
}

fn same_path(a: &Path, b: &Path) -> bool {
    normalized(a) == normalized(b)
}

fn is_inside(path: &Path, folder: &Path) -> bool {
    let (path, folder) = (normalized(path), normalized(folder));
    path == folder || path.starts_with(&(folder.trim_end_matches(['\\', '/']).to_owned() + std::path::MAIN_SEPARATOR_STR))
}

/// Make "New folder" (or "New folder (2)"…) in `dir`.
pub(crate) fn create_new_folder(dir: &Path) -> io::Result<PathBuf> {
    let path = unique_target(dir, "New folder", true);
    fs::create_dir(&path)?;
    Ok(path)
}

// ---------------------------------------------------------------------------
// The clipboard
// ---------------------------------------------------------------------------

/// Put files on the clipboard. `cut`: the paste moves them.
pub(crate) fn clipboard_set(paths: &[PathBuf], cut: bool) -> Result<(), String> {
    imp::set(paths, cut)
}

/// Files on the clipboard, and whether they were cut.
pub(crate) fn clipboard_get() -> Option<(Vec<PathBuf>, bool)> {
    imp::get()
}

/// Are there files on the clipboard to paste? (Cheap: no data is read.)
pub(crate) fn clipboard_has_files() -> bool {
    imp::has_files()
}

/// After a cut-and-paste the files are gone from where they were cut: clear it.
pub(crate) fn clipboard_clear_cut() {
    imp::clear_cut();
}

/// Ctrl+V while files (not text) are on the clipboard never reaches egui, so
/// the folder view asks the keyboard itself. True once per press.
pub(crate) fn paste_key_pressed(previous: &mut bool) -> bool {
    let down = imp::paste_keys_down();
    let pressed = down && !*previous;
    *previous = down;
    pressed
}

#[cfg(windows)]
mod imp {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt, path::PathBuf};

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd: isize) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, memory: isize) -> isize;
        fn GetClipboardData(format: u32) -> isize;
        fn IsClipboardFormatAvailable(format: u32) -> i32;
        fn RegisterClipboardFormatW(name: *const u16) -> u32;
        fn GetAsyncKeyState(key: i32) -> i16;
        fn GetForegroundWindow() -> isize;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> isize;
        fn GlobalLock(memory: isize) -> *mut c_void;
        fn GlobalUnlock(memory: isize) -> i32;
        fn GlobalFree(memory: isize) -> isize;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn DragQueryFileW(drop: isize, index: u32, buffer: *mut u16, length: u32) -> u32;
    }

    const CF_HDROP: u32 = 15;
    const GHND: u32 = 0x0042; // GMEM_MOVEABLE | GMEM_ZEROINIT
    const DROPEFFECT_COPY: u32 = 1;
    const DROPEFFECT_MOVE: u32 = 2;

    fn drop_effect_format() -> u32 {
        let name: Vec<u16> = "Preferred DropEffect".encode_utf16().chain(Some(0)).collect();
        // SAFETY: a NUL-terminated string.
        unsafe { RegisterClipboardFormatW(name.as_ptr()) }
    }

    /// The clipboard can be busy for a moment (another app reading it).
    fn open() -> bool {
        let owner = crate::dialog_window::main_window();
        for _ in 0..10 {
            // SAFETY: plain Win32 call.
            if unsafe { OpenClipboard(owner) } != 0 {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        false
    }

    pub(super) fn set(paths: &[PathBuf], cut: bool) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }

        // DROPFILES (20 bytes), then the paths as wide strings, each NUL-ended, and a final NUL.
        let mut list: Vec<u16> = Vec::new();
        for path in paths {
            list.extend(path.as_os_str().encode_wide());
            list.push(0);
        }
        list.push(0);

        let header = 20usize;
        let bytes = header + list.len() * 2;

        // SAFETY: the memory is allocated, filled within its size, and handed to the clipboard (which owns it
        // after a successful SetClipboardData).
        unsafe {
            let files = GlobalAlloc(GHND, bytes);
            if files == 0 {
                return Err("Out of memory".to_owned());
            }
            let pointer = GlobalLock(files) as *mut u8;
            if pointer.is_null() {
                GlobalFree(files);
                return Err("Out of memory".to_owned());
            }
            // pFiles = offset of the list; pt = 0,0; fNC = 0; fWide = 1.
            (pointer as *mut u32).write_unaligned(header as u32);
            (pointer.add(16) as *mut u32).write_unaligned(1);
            std::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, pointer.add(header), list.len() * 2);
            GlobalUnlock(files);

            let effect = GlobalAlloc(GHND, 4);
            if effect != 0 {
                let pointer = GlobalLock(effect) as *mut u32;
                if !pointer.is_null() {
                    pointer.write_unaligned(if cut { DROPEFFECT_MOVE } else { DROPEFFECT_COPY | 4 });
                }
                GlobalUnlock(effect);
            }

            if !open() {
                GlobalFree(files);
                if effect != 0 {
                    GlobalFree(effect);
                }
                return Err("The clipboard is busy".to_owned());
            }

            EmptyClipboard();
            let ok = SetClipboardData(CF_HDROP, files) != 0;
            if !ok {
                GlobalFree(files);
            }
            if effect != 0 && SetClipboardData(drop_effect_format(), effect) == 0 {
                GlobalFree(effect);
            }
            CloseClipboard();

            if ok { Ok(()) } else { Err("Could not use the clipboard".to_owned()) }
        }
    }

    pub(super) fn get() -> Option<(Vec<PathBuf>, bool)> {
        // SAFETY: the clipboard's memory is only read while it is open and locked.
        unsafe {
            if IsClipboardFormatAvailable(CF_HDROP) == 0 || !open() {
                return None;
            }

            let mut paths = Vec::new();
            let drop = GetClipboardData(CF_HDROP);
            if drop != 0 {
                let count = DragQueryFileW(drop, u32::MAX, std::ptr::null_mut(), 0);
                for index in 0..count {
                    let length = DragQueryFileW(drop, index, std::ptr::null_mut(), 0);
                    let mut buffer = vec![0u16; length as usize + 1];
                    let written = DragQueryFileW(drop, index, buffer.as_mut_ptr(), buffer.len() as u32);
                    buffer.truncate(written as usize);
                    paths.push(PathBuf::from(String::from_utf16_lossy(&buffer)));
                }
            }

            let mut cut = false;
            let effect = GetClipboardData(drop_effect_format());
            if effect != 0 {
                let pointer = GlobalLock(effect) as *const u32;
                if !pointer.is_null() {
                    cut = pointer.read_unaligned() & DROPEFFECT_MOVE != 0 && pointer.read_unaligned() & DROPEFFECT_COPY == 0;
                }
                GlobalUnlock(effect);
            }

            CloseClipboard();
            (!paths.is_empty()).then_some((paths, cut))
        }
    }

    pub(super) fn has_files() -> bool {
        // SAFETY: plain Win32 call.
        unsafe { IsClipboardFormatAvailable(CF_HDROP) != 0 }
    }

    pub(super) fn clear_cut() {
        // SAFETY: plain Win32 calls.
        unsafe {
            if open() {
                EmptyClipboard();
                CloseClipboard();
            }
        }
    }

    pub(super) fn paste_keys_down() -> bool {
        // SAFETY: plain Win32 calls.
        unsafe {
            let main = crate::dialog_window::main_window();
            if main == 0 || GetForegroundWindow() != main {
                return false;
            }
            let down = |key: i32| (GetAsyncKeyState(key) as u16 & 0x8000) != 0;
            // Ctrl+V or Shift+Insert.
            (down(0x11) && down(0x56)) || (down(0x10) && down(0x2D))
        }
    }
}

#[cfg(not(windows))]
mod imp {
    //! Elsewhere Yuva keeps its own clipboard (files copied in Yuva paste in Yuva).
    use std::{path::PathBuf, sync::Mutex};

    static CLIP: Mutex<Option<(Vec<PathBuf>, bool)>> = Mutex::new(None);

    pub(super) fn set(paths: &[PathBuf], cut: bool) -> Result<(), String> {
        if let Ok(mut clip) = CLIP.lock() {
            *clip = Some((paths.to_vec(), cut));
        }
        Ok(())
    }

    pub(super) fn get() -> Option<(Vec<PathBuf>, bool)> {
        CLIP.lock().ok().and_then(|clip| clip.clone())
    }

    pub(super) fn has_files() -> bool {
        CLIP.lock().is_ok_and(|clip| clip.is_some())
    }

    pub(super) fn clear_cut() {
        if let Ok(mut clip) = CLIP.lock() {
            *clip = None;
        }
    }

    pub(super) fn paste_keys_down() -> bool {
        false
    }
}

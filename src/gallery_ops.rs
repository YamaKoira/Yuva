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

    // A link to a folder counts as the link it is, not as a folder.
    let Ok(meta) = fs::symlink_metadata(source) else {
        return Err(format!("{} no longer exists", source.display()));
    };
    let is_dir = meta.is_dir();

    let same_folder = source.parent().is_some_and(|parent| same_path(parent, dest));
    if moving && same_folder {
        return Ok(None);
    }

    // A folder into itself (or one of its own subfolders) would never end.
    if is_dir && is_inside(dest, source) {
        return Err(format!("Can't put \"{}\" inside itself", name.to_string_lossy()));
    }

    let target = unique_target(dest, &name.to_string_lossy(), is_dir);

    if moving {
        match fs::rename(source, &target) {
            Ok(()) => return Ok(Some(target)),
            // Another drive: copied below, and the original goes once all of it has arrived.
            Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {}
            // In use, no permission...: copying it would only leave it in both places.
            Err(error) => return Err(error.to_string()),
        }
    }

    let mut copy = TreeCopy { moving, ..TreeCopy::default() };
    copy.item(source, &target);

    if let Some(error) = copy.first_error {
        // One file that can't be read doesn't stop the rest, but then nothing is removed.
        return Err(match copy.failed {
            1 => error,
            failed => format!("{failed} items couldn't be copied: {error}"),
        });
    }

    if moving {
        copy.remove_originals()
            .map_err(|error| format!("Copied, but the original couldn't be removed: {error}"))?;
    }

    Ok(Some(target))
}

/// A move to another drive, all or nothing: copied completely before the original goes.
pub(crate) fn move_across(from: &Path, to: &Path) -> io::Result<()> {
    let mut copy = TreeCopy { moving: true, ..TreeCopy::default() };
    copy.item(from, to);

    if let Some(error) = copy.first_error {
        let _ = if to.is_dir() { fs::remove_dir_all(to) } else { fs::remove_file(to) };
        return Err(io::Error::other(error));
    }

    copy.remove_originals()
}

/// Copies a file or a whole folder, remembering what arrived.
#[derive(Default)]
struct TreeCopy {
    moving: bool,
    failed: usize,
    first_error: Option<String>,
    /// The originals, in the order they were copied (a folder after what's in it).
    done: Vec<(PathBuf, bool)>,
}

impl TreeCopy {
    fn item(&mut self, from: &Path, to: &Path) {
        if let Err(error) = self.try_item(from, to) {
            self.failed += 1;
            self.first_error.get_or_insert_with(|| format!("{}: {error}", from.display()));
        }
    }

    fn try_item(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        let kind = fs::symlink_metadata(from)?.file_type();

        if kind.is_symlink() {
            copy_link(from, to)?;
            self.done.push((from.to_path_buf(), false));
        } else if kind.is_dir() {
            fs::create_dir(to)?;

            for entry in fs::read_dir(from)? {
                let entry = entry?;
                self.item(&entry.path(), &to.join(entry.file_name()));
            }

            self.done.push((from.to_path_buf(), true));
        } else if !kind.is_file() {
            // Linux: a pipe, socket or device holds no data, and just opening a pipe waits forever.
            return Err(io::Error::other("it isn't a normal file"));
        } else {
            copy_file(from, to, self.moving)?;
            self.done.push((from.to_path_buf(), false));
        }

        Ok(())
    }

    /// After a move: only what was copied goes. A file that turned up meanwhile stays, with its folder.
    fn remove_originals(&self) -> io::Result<()> {
        for (path, is_dir) in &self.done {
            if *is_dir {
                fs::remove_dir(path)?;
            } else {
                remove_file_or_link(path)?;
            }
        }

        Ok(())
    }
}

/// Copies one file under a temporary name first, so a full drive or closing Yuva in the middle can't leave a half
/// file that looks finished. The modified date is kept. `settle`: on the disk before returning (the original is
/// about to be removed).
pub(crate) fn copy_file(from: &Path, to: &Path, settle: bool) -> io::Result<()> {
    let mut part = to.as_os_str().to_os_string();
    part.push(".yuva-part");
    let part = PathBuf::from(part);

    let copy = || -> io::Result<()> {
        fs::copy(from, &part)?;

        // Windows keeps the date by itself (and a read-only copy couldn't be opened for this).
        if !cfg!(windows) || settle {
            match fs::OpenOptions::new().write(true).open(&part) {
                Ok(file) => {
                    if let Ok(modified) = fs::metadata(from).and_then(|meta| meta.modified()) {
                        let _ = file.set_modified(modified);
                    }
                    if settle {
                        file.sync_all()?;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
                Err(error) => return Err(error),
            }
        }

        crate::files::replace_file(&part, to)
    };

    copy().inspect_err(|_| {
        let _ = fs::remove_file(&part);
    })
}

/// A link is copied as a link, never followed (it could lead back into the folder being copied).
fn copy_link(from: &Path, to: &Path) -> io::Result<()> {
    let leads_to = fs::read_link(from)?;

    #[cfg(windows)]
    {
        use std::os::windows::fs::{symlink_dir, symlink_file};
        if from.is_dir() { symlink_dir(leads_to, to) } else { symlink_file(leads_to, to) }
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(leads_to, to)
}

fn remove_file_or_link(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        // On Windows a link to a folder is removed like a folder.
        Err(_) if cfg!(windows) && path.is_dir() => fs::remove_dir(path),
        result => result,
    }
}

/// `name` in `dir`, or "name (2).ext", "name (3).ext"… if it's taken.
pub(crate) fn unique_target(dir: &Path, name: &str, is_dir: bool) -> PathBuf {
    let first = dir.join(name);
    if !crate::files::name_taken(&first) {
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
        .find(|candidate| !crate::files::name_taken(candidate))
        .unwrap_or(first)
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
    //! Linux on Wayland: the system's clipboard (wl_dnd.rs), shared with Dolphin and the rest. Without Wayland Yuva
    //! keeps its own (files copied in Yuva paste in Yuva).
    #[cfg(target_os = "linux")]
    use crate::wl_dnd;
    use std::{path::PathBuf, sync::Mutex};

    static CLIP: Mutex<Option<(Vec<PathBuf>, bool)>> = Mutex::new(None);

    pub(super) fn set(paths: &[PathBuf], cut: bool) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        if wl_dnd::active() {
            wl_dnd::set_clipboard_files(paths, cut);
            return Ok(());
        }
        if let Ok(mut clip) = CLIP.lock() {
            *clip = Some((paths.to_vec(), cut));
        }
        Ok(())
    }

    pub(super) fn get() -> Option<(Vec<PathBuf>, bool)> {
        #[cfg(target_os = "linux")]
        if wl_dnd::active() {
            return wl_dnd::clipboard_files();
        }
        CLIP.lock().ok().and_then(|clip| clip.clone())
    }

    pub(super) fn has_files() -> bool {
        #[cfg(target_os = "linux")]
        if wl_dnd::active() {
            return wl_dnd::clipboard_has_files();
        }
        CLIP.lock().is_ok_and(|clip| clip.is_some())
    }

    pub(super) fn clear_cut() {
        #[cfg(target_os = "linux")]
        if wl_dnd::active() {
            return wl_dnd::clear_clipboard();
        }
        if let Ok(mut clip) = CLIP.lock() {
            *clip = None;
        }
    }

    pub(super) fn paste_keys_down() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("yuva-ops-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn copies_a_folder_and_numbers_duplicates() {
        let dir = folder("copy");
        let (from, to) = (dir.join("Trip"), dir.join("to"));
        fs::create_dir_all(from.join("sub/empty")).unwrap();
        fs::create_dir_all(&to).unwrap();
        fs::write(from.join("a.txt"), b"a").unwrap();
        fs::write(from.join("sub/b.txt"), b"bb").unwrap();
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        fs::OpenOptions::new().write(true).open(from.join("a.txt")).unwrap().set_modified(old).unwrap();

        assert_eq!(transfer_one(&from, &to, false).unwrap(), Some(to.join("Trip")));
        assert_eq!(transfer_one(&from, &to, false).unwrap(), Some(to.join("Trip (2)")));
        assert_eq!(fs::read(to.join("Trip/sub/b.txt")).unwrap(), b"bb");
        assert!(to.join("Trip/sub/empty").is_dir());
        assert_eq!(fs::metadata(to.join("Trip/a.txt")).unwrap().modified().unwrap(), old);
        assert!(from.join("a.txt").exists());

        // Into itself, or moved to where it already is.
        assert!(transfer_one(&from, &from.join("sub"), false).is_err());
        assert_eq!(transfer_one(&from, &dir, true).unwrap(), None);
        // Copied next to itself: a duplicate.
        assert_eq!(transfer_one(&to.join("Trip (2)"), &to, false).unwrap(), Some(to.join("Trip (3)")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_move_across_drives_removes_only_what_arrived() {
        let dir = folder("move");
        let (from, to) = (dir.join("from"), dir.join("to"));
        fs::create_dir_all(from.join("sub")).unwrap();
        fs::write(from.join("a.txt"), b"a").unwrap();
        fs::write(from.join("sub/b.txt"), b"b").unwrap();

        let mut copy = TreeCopy { moving: true, ..TreeCopy::default() };
        copy.item(&from, &to);
        assert_eq!(copy.failed, 0);
        // Saved into the folder while it was being copied.
        fs::write(from.join("sub/new.txt"), b"new").unwrap();
        assert!(copy.remove_originals().is_err());
        assert!(from.join("sub/new.txt").exists());
        assert_eq!(fs::read(to.join("sub/b.txt")).unwrap(), b"b");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn links_are_copied_as_links() {
        let dir = folder("links");
        let from = dir.join("from");
        fs::create_dir_all(&from).unwrap();
        std::os::unix::fs::symlink(&from, from.join("loop")).unwrap();
        std::os::unix::fs::symlink("nowhere", from.join("dangling")).unwrap();
        let to = dir.join("to");
        fs::create_dir_all(&to).unwrap();
        std::os::unix::fs::symlink("nowhere", to.join("from")).unwrap();

        assert_eq!(transfer_one(&from, &to, false).unwrap(), Some(to.join("from (2)")));
        assert_eq!(fs::read_link(to.join("from (2)/loop")).unwrap(), from);
        assert!(fs::symlink_metadata(to.join("from (2)/dangling")).unwrap().file_type().is_symlink());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_copy_leaves_nothing_behind() {
        let dir = folder("failed");
        assert!(copy_file(&dir.join("missing"), &dir.join("target"), false).is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&dir);
    }
}

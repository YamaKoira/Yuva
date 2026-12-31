// Copyright 2023-2023 CrabNebula Ltd.
// SPDX-License-Identifier: Apache-2.0
// SPDX-License-Identifier: MIT

use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::{CursorPosition, DragItem, DragResult, Image, Options};

use std::{
    ffi::c_void,
    iter::once,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::Once,
};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::Gdi::{GetObjectW, BITMAP},
        Storage::FileSystem::GetShortPathNameW,
        System::Com::*,
        System::Memory::*,
        System::Ole::{DoDragDrop, OleInitialize, OleUninitialize},
        System::Ole::{
            IDropSource, IDropSource_Impl, CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE,
        },
        System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS},
        UI::{
            Shell::{
                BHID_DataObject, CLSID_DragDropHelper, Common, IDragSourceHelper, IShellItemArray,
                SHCreateDataObject, SHCreateShellItemArrayFromIDLists, DROPFILES, SHDRAGIMAGE,
            },
            WindowsAndMessaging::GetCursorPos,
        },
    },
};

mod image;
mod watchdog;

static mut OLE_RESULT: Result<()> = Ok(());
static OLE_UNINITIALIZE: Once = Once::new();
fn init_ole() {
    OLE_UNINITIALIZE.call_once(|| {
        unsafe {
            OLE_RESULT = OleInitialize(Some(std::ptr::null_mut()));
        }
        // I guess we never deinitialize for now?
        // OleUninitialize
    });
}

#[implement(IDataObject)]
struct DataObject {
    files: Vec<PathBuf>,
    inner_shell_obj: IDataObject,
}

#[implement(IDropSource)]
struct DropSource(std::sync::Arc<watchdog::Shared>);

/// YUVA PATCH: is the (primary) mouse button really held right now?
fn left_button_physically_down() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetAsyncKeyState(key: i32) -> i16;
        fn GetSystemMetrics(index: i32) -> i32;
    }
    const VK_LBUTTON: i32 = 0x01;
    const VK_RBUTTON: i32 = 0x02;
    const SM_SWAPBUTTON: i32 = 23;
    // SAFETY: plain Win32 calls without pointers.
    unsafe {
        let key = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON };
        (GetAsyncKeyState(key) as u16 & 0x8000) != 0
    }
}

/// YUVA PATCH: is Esc held right now?
fn escape_physically_down() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetAsyncKeyState(key: i32) -> i16;
    }
    const VK_ESCAPE: i32 = 0x1B;
    // SAFETY: plain Win32 call without pointers.
    unsafe { (GetAsyncKeyState(VK_ESCAPE) as u16 & 0x8000) != 0 }
}

#[implement(IDropSource)]
struct DummyDropSource(());

impl DropSource {
    fn new(watch: std::sync::Arc<watchdog::Shared>) -> Self {
        Self(watch)
    }
}

#[allow(non_snake_case)]
impl IDropSource_Impl for DropSource {
    fn QueryContinueDrag(&self, fescapepressed: BOOL, grfkeystate: MODIFIERKEYS_FLAGS) -> HRESULT {
        // YUVA PATCH: right-click toggles copy/move (see the toggle module).
        toggle::query(grfkeystate.0);

        let verdict = if fescapepressed.as_bool() || escape_physically_down() {
            // YUVA PATCH: a drag running on its own thread may not see the Esc key
            // message if Windows doesn't share the input state; ask the hardware too.
            DRAGDROP_S_CANCEL
        } else if let Some(verdict) = self.0.verdict(grfkeystate.0 & MK_LBUTTON.0 == 0) {
            // YUVA PATCH: the button came up a while ago and the loop missed it
            // (see the watchdog module).
            verdict
        } else if (grfkeystate & MK_LBUTTON) == MODIFIERKEYS_FLAGS(0) && !left_button_physically_down() {
            // YUVA PATCH: OLE's key state comes from the thread's input state, which can still
            // say "up" when the window was only just brought back (a window above it minimised,
            // or right after another drag). The drag then dropped on the spot and the first try
            // did nothing. Ask the hardware state before calling it a drop.
            DRAGDROP_S_DROP
        } else {
            S_OK
        };

        if verdict != S_OK {
            self.0.ended();
        }

        verdict
    }

    fn GiveFeedback(&self, dweffect: DROPEFFECT) -> HRESULT {
        // YUVA PATCH: remember what the target would do on its own.
        toggle::feedback(dweffect.0);
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

impl DummyDropSource {
    fn new() -> Self {
        Self(())
    }
}

#[allow(non_snake_case)]
impl IDropSource_Impl for DummyDropSource {
    fn QueryContinueDrag(&self, fescapepressed: BOOL, grfkeystate: MODIFIERKEYS_FLAGS) -> HRESULT {
        if fescapepressed.as_bool() || (grfkeystate & MK_LBUTTON) == MODIFIERKEYS_FLAGS(0) {
            DRAGDROP_S_CANCEL
        } else {
            S_OK
        }
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

impl DataObject {
    // This will be used for sharing text between applications
    #[allow(dead_code)]
    fn new(files: Vec<PathBuf>) -> Self {
        unsafe {
            Self {
                files,
                inner_shell_obj: SHCreateDataObject(None, None, None).unwrap(),
            }
        }
    }

    fn is_supported_format(pformatetc: *const FORMATETC) -> bool {
        if let Some(format_etc) = unsafe { pformatetc.as_ref() } {
            !(format_etc.tymed as i32 != TYMED_HGLOBAL.0
                || format_etc.cfFormat != CF_HDROP.0
                || format_etc.dwAspect != DVASPECT_CONTENT.0)
        } else {
            false
        }
    }

    fn clone_drop_hglobal(&self) -> Result<HGLOBAL> {
        let mut buffer = Vec::new();
        for path in &self.files {
            let wide_path: Vec<u16> = path.as_os_str().encode_wide().chain(once(0)).collect();
            buffer.extend(wide_path);
        }
        buffer.push(0);
        let size = std::mem::size_of::<DROPFILES>() + buffer.len() * 2;
        let handle = get_hglobal(size, buffer)?;
        Ok(handle)
    }
}

#[allow(non_snake_case)]
impl IDataObject_Impl for DataObject {
    fn GetData(&self, pformatetc: *const FORMATETC) -> Result<STGMEDIUM> {
        unsafe {
            if Self::is_supported_format(pformatetc) {
                Ok(STGMEDIUM {
                    tymed: TYMED_HGLOBAL.0 as u32,
                    u: STGMEDIUM_0 {
                        hGlobal: self.clone_drop_hglobal()?,
                    },
                    pUnkForRelease: std::mem::ManuallyDrop::new(None),
                })
            } else {
                self.inner_shell_obj.GetData(pformatetc)
            }
        }
    }

    fn GetDataHere(&self, _pformatetc: *const FORMATETC, _pmedium: *mut STGMEDIUM) -> Result<()> {
        Err(Error::new(DV_E_FORMATETC, HSTRING::new()))
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        unsafe {
            if Self::is_supported_format(pformatetc) {
                S_OK
            } else {
                self.inner_shell_obj.QueryGetData(pformatetc)
            }
        }
    }

    fn GetCanonicalFormatEtc(
        &self,
        _pformatectin: *const FORMATETC,
        pformatetcout: *mut FORMATETC,
    ) -> HRESULT {
        unsafe { (*pformatetcout).ptd = std::ptr::null_mut() };
        E_NOTIMPL
    }

    fn SetData(
        &self,
        pformatetc: *const FORMATETC,
        pmedium: *const STGMEDIUM,
        frelease: BOOL,
    ) -> Result<()> {
        unsafe { self.inner_shell_obj.SetData(pformatetc, pmedium, frelease) }
    }

    fn EnumFormatEtc(&self, _dwdirection: u32) -> Result<IEnumFORMATETC> {
        Err(Error::new(E_NOTIMPL, HSTRING::new()))
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: Option<&IAdviseSink>,
    ) -> Result<u32> {
        Err(Error::new(OLE_E_ADVISENOTSUPPORTED, HSTRING::new()))
    }

    fn DUnadvise(&self, _dwconnection: u32) -> Result<()> {
        Err(Error::new(OLE_E_ADVISENOTSUPPORTED, HSTRING::new()))
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(Error::new(OLE_E_ADVISENOTSUPPORTED, HSTRING::new()))
    }
}

pub fn start_drag<W: HasWindowHandle, F: Fn(DragResult, CursorPosition) + Send + 'static>(
    handle: &W,
    item: DragItem,
    image: Image,
    on_drop_callback: F,
    options: Options,
) -> crate::Result<()> {
    if let Ok(RawWindowHandle::Win32(_w)) = handle.window_handle().map(|h| h.as_raw()) {
        match item {
            DragItem::Files(files) => {
                init_ole();
                unsafe {
                    #[allow(static_mut_refs)]
                    if let Err(e) = &OLE_RESULT {
                        return Err(e.clone().into());
                    }
                }

                let mut paths = Vec::new();
                for f in files {
                    paths.push(dunce::canonicalize(f)?);
                }

                // YUVA PATCH: a path the shell cannot parse (too long, odd name) used
                // to panic here; report it as a failed drag instead.
                let data_object: IDataObject =
                    get_file_data_object(&paths).ok_or(crate::Error::FailedToStartDrag)?;
                let watch = watchdog::Watchdog::start();
                let drop_source: IDropSource = DropSource::new(watch.shared()).into();

                // YUVA PATCH: reset the toggle; the guard undoes any key tweak.
                toggle::begin();
                let _toggle_guard = toggle::Guard;

                unsafe {
                    if let Some(drag_image) = get_drag_image(image) {
                        if let Ok(helper) =
                            create_instance::<IDragSourceHelper>(&CLSID_DragDropHelper)
                        {
                            let _ = helper.InitializeFromBitmap(&drag_image, &data_object);
                        }
                    }

                    let mut out_dropeffect = DROPEFFECT::default();
                    // YUVA PATCH: allow both effects so Explorer's normal
                    // Ctrl (copy) / Shift (move) behaviour works mid-drag,
                    // instead of locking the drag to one effect up front.
                    let _ = options.mode;
                    let effect = DROPEFFECT_COPY | DROPEFFECT_MOVE;

                    let drop_result =
                        DoDragDrop(&data_object, &drop_source, effect, &mut out_dropeffect);
                    crate::set_last_drop_effect(out_dropeffect.0 as u32);
                    let mut pt = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt)?;
                    if drop_result == DRAGDROP_S_DROP {
                        on_drop_callback(DragResult::Dropped, CursorPosition { x: pt.x, y: pt.y });
                    } else {
                        // DRAGDROP_S_CANCEL
                        on_drop_callback(DragResult::Cancel, CursorPosition { x: pt.x, y: pt.y });
                    }
                }
            }
            DragItem::Data { .. } => {
                init_ole();
                unsafe {
                    #[allow(static_mut_refs)]
                    if let Err(e) = &OLE_RESULT {
                        return Err(e.clone().into());
                    }
                }

                let paths = vec![dunce::canonicalize("./")?];

                // YUVA PATCH: a path the shell cannot parse (too long, odd name) used
                // to panic here; report it as a failed drag instead.
                let data_object: IDataObject =
                    get_file_data_object(&paths).ok_or(crate::Error::FailedToStartDrag)?;
                let drop_source: IDropSource = DummyDropSource::new().into();

                unsafe {
                    if let Some(drag_image) = get_drag_image(image) {
                        if let Ok(helper) =
                            create_instance::<IDragSourceHelper>(&CLSID_DragDropHelper)
                        {
                            let _ = helper.InitializeFromBitmap(&drag_image, &data_object);
                        }
                    }

                    let mut out_dropeffect = DROPEFFECT::default();
                    let drop_result = DoDragDrop(
                        &data_object,
                        &drop_source,
                        DROPEFFECT_COPY,
                        &mut out_dropeffect,
                    );
                    let mut pt = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt)?;
                    if drop_result == DRAGDROP_S_DROP {
                        on_drop_callback(DragResult::Dropped, CursorPosition { x: pt.x, y: pt.y });
                    } else {
                        // DRAGDROP_S_CANCEL
                        on_drop_callback(DragResult::Cancel, CursorPosition { x: pt.x, y: pt.y });
                    }
                }
            }
        }
        Ok(())
    } else {
        Err(crate::Error::UnsupportedWindowHandle)
    }
}

/// YUVA PATCH: how a drag started with [`start_drag_detached`] ended.
#[derive(Debug, Clone, Copy)]
pub struct DetachedDrop {
    pub result: DragResult,
    /// DROPEFFECT bits the target reported: 0 = none, 1 = copy, 2 = move.
    pub effect: u32,
}

/// YUVA PATCH: drag files out without blocking the calling (UI) thread.
///
/// Windows' drag loop (`DoDragDrop`) only returns once the drop is over, so on
/// the UI thread nothing gets drawn meanwhile and a playing video freezes. This
/// runs the loop on a thread of its own instead. That thread shares the input
/// state with the window's thread (`AttachThreadInput`), so mouse capture, Esc,
/// Ctrl/Shift and the right-click toggle behave as if the drag ran on the UI
/// thread. The result arrives on the returned channel when the drop is over.
///
/// Must be called on the thread that owns the window, while the left button is
/// held (like [`start_drag`]).
pub fn start_drag_detached<W: HasWindowHandle>(
    handle: &W,
    files: Vec<PathBuf>,
    image: Image,
) -> crate::Result<std::sync::mpsc::Receiver<std::result::Result<DetachedDrop, String>>> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
    }

    let Ok(RawWindowHandle::Win32(_)) = handle.window_handle().map(|h| h.as_raw()) else {
        return Err(crate::Error::UnsupportedWindowHandle);
    };

    // Problems with the paths show up right away, as with start_drag.
    let mut paths = Vec::new();
    for f in files {
        paths.push(dunce::canonicalize(f)?);
    }

    // SAFETY: plain Win32 call.
    let ui_thread = unsafe { GetCurrentThreadId() };
    let (tx, rx) = std::sync::mpsc::channel();

    std::thread::Builder::new()
        .name("drag-out".into())
        .spawn(move || {
            let outcome = run_detached(ui_thread, &paths, image);
            let _ = tx.send(outcome);
        })
        .map_err(crate::Error::Io)?;

    Ok(rx)
}

fn run_detached(
    ui_thread: u32,
    paths: &[PathBuf],
    image: Image,
) -> std::result::Result<DetachedDrop, String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn AttachThreadInput(attach: u32, attach_to: u32, on: i32) -> i32;
    }

    // SAFETY: every drag thread needs OLE of its own; undone below.
    if let Err(error) = unsafe { OleInitialize(Some(std::ptr::null_mut())) } {
        return Err(format!("OleInitialize failed: {error}"));
    }

    // SAFETY: plain Win32 calls with thread ids of this process.
    let me = unsafe { GetCurrentThreadId() };
    let attached = unsafe { AttachThreadInput(me, ui_thread, 1) } != 0;
    if !attached {
        log::warn!("Drag out: could not share the window's mouse and keyboard state");
    }

    // All COM objects live (and are released) inside this call, before OLE
    // is shut down for the thread.
    let outcome = detached_drag_loop(paths, image);

    // SAFETY: undoing the calls above.
    unsafe {
        if attached {
            AttachThreadInput(me, ui_thread, 0);
        }
        OleUninitialize();
    }

    outcome
}

fn detached_drag_loop(paths: &[PathBuf], image: Image) -> std::result::Result<DetachedDrop, String> {
    let data_object: IDataObject =
        get_file_data_object(paths).ok_or_else(|| "failed to start drag".to_string())?;
    let watch = watchdog::Watchdog::start();
    let drop_source: IDropSource = DropSource::new(watch.shared()).into();

    // Right-click copy/move toggle: reset, and undo any key tweak at the end
    // (while this thread still shares the input state).
    toggle::begin();
    let _toggle_guard = toggle::Guard;

    unsafe {
        if let Some(drag_image) = get_drag_image(image) {
            if let Ok(helper) = create_instance::<IDragSourceHelper>(&CLSID_DragDropHelper) {
                let _ = helper.InitializeFromBitmap(&drag_image, &data_object);
            }
        }

        let mut out_dropeffect = DROPEFFECT::default();
        // Both effects, so Ctrl (copy) / Shift (move) work mid-drag.
        let effect = DROPEFFECT_COPY | DROPEFFECT_MOVE;
        let drop_result = DoDragDrop(&data_object, &drop_source, effect, &mut out_dropeffect);
        crate::set_last_drop_effect(out_dropeffect.0 as u32);

        Ok(DetachedDrop {
            result: if drop_result == DRAGDROP_S_DROP {
                DragResult::Dropped
            } else {
                DragResult::Cancel
            },
            effect: out_dropeffect.0 as u32,
        })
    }
}

fn get_drag_image(image: Image) -> Option<SHDRAGIMAGE> {
    let hbitmap = match image {
        Image::Raw(bytes) => image::read_bytes_to_hbitmap(&bytes).ok(),
        Image::File(path) => image::read_path_to_hbitmap(&path).ok(),
    };
    hbitmap.map(|hbitmap| unsafe {
        // get image size
        let mut bitmap: BITMAP = BITMAP::default();
        let (width, height) = if 0
            == GetObjectW(
                hbitmap,
                std::mem::size_of::<BITMAP>() as i32,
                Some(&mut bitmap as *mut BITMAP as *mut c_void),
            ) {
            (128, 128)
        } else {
            (bitmap.bmWidth, bitmap.bmHeight)
        };

        SHDRAGIMAGE {
            sizeDragImage: SIZE {
                cx: width,
                cy: height,
            },
            ptOffset: POINT { x: 0, y: 0 },
            hbmpDragImage: hbitmap,
            crColorKey: COLORREF(0x00000000),
        }
    })
}

fn get_hglobal(size: usize, buffer: Vec<u16>) -> Result<HGLOBAL> {
    let handle = unsafe { GlobalAlloc(GMEM_FIXED, size).unwrap() };
    let ptr = unsafe { GlobalLock(handle) };

    let header = ptr as *mut DROPFILES;
    unsafe {
        (*header).pFiles = std::mem::size_of::<DROPFILES>() as u32;
        (*header).fWide = BOOL(1);
        std::ptr::copy(
            buffer.as_ptr() as *const c_void,
            ptr.add(std::mem::size_of::<DROPFILES>()),
            buffer.len() * 2,
        );
        GlobalUnlock(handle)
    }?;
    Ok(handle)
}

pub fn create_instance<T: Interface + ComInterface>(clsid: &GUID) -> Result<T> {
    unsafe { CoCreateInstance(clsid, None, CLSCTX_ALL) }
}

fn get_file_data_object(paths: &[PathBuf]) -> Option<IDataObject> {
    unsafe {
        let shell_item_array = get_shell_item_array(paths)?;
        shell_item_array.BindToHandler(None, &BHID_DataObject).ok()
    }
}

fn get_shell_item_array(paths: &[PathBuf]) -> Option<IShellItemArray> {
    unsafe {
        let list: Vec<*const Common::ITEMIDLIST> = paths
            .iter()
            .map(|path| {
                let mut id = get_file_item_id(path);

                // YUVA PATCH: the shell cannot parse paths over MAX_PATH. If
                // the file has a short (8.3) name, that path is short enough.
                if id.is_null() {
                    if let Some(short) = get_short_path(path) {
                        id = get_file_item_id(&short);
                    }
                }

                id.cast_const()
            })
            .collect();

        if list.iter().any(|id| id.is_null()) {
            return None;
        }

        SHCreateShellItemArrayFromIDLists(&list).ok()
    }
}

/// The 8.3 form of a path, if the volume keeps short names. Returns the
/// path unchanged when the file has none.
fn get_short_path(path: &Path) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;

    // The `\\?\` form lets this call see paths longer than MAX_PATH.
    let wide: Vec<u16> = r"\\?\"
        .encode_utf16()
        .chain(path.as_os_str().encode_wide())
        .chain(once(0))
        .collect();

    let mut buffer = vec![0u16; 1024];
    let length =
        unsafe { GetShortPathNameW(PCWSTR::from_raw(wide.as_ptr()), Some(&mut buffer[..])) }
            as usize;

    if length == 0 || length >= buffer.len() {
        return None;
    }

    let mut short = &buffer[..length];

    // Drop the `\\?\` prefix again; the shell wants the plain form.
    if short.starts_with(&[92, 92, 63, 92]) {
        short = &short[4..];
    }

    Some(PathBuf::from(std::ffi::OsString::from_wide(short)))
}

fn get_file_item_id(path: &Path) -> *mut Common::ITEMIDLIST {
    unsafe {
        let wide_path: Vec<u16> = path.as_os_str().encode_wide().chain(once(0)).collect();
        windows::Win32::UI::Shell::ILCreateFromPathW(PCWSTR::from_raw(wide_path.as_ptr()))
    }
}

// YUVA PATCH: right-click copy/move toggle while dragging.
//
// The drop source cannot choose the effect itself: Explorer picks it from the
// Ctrl/Shift state it is handed (Ctrl = copy, Shift = move). So a right-click
// "flips" what Explorer would do by faking the opposite modifier:
//   natural copy        -> forced move (Shift)
//   natural move/unknown -> forced copy (Ctrl)
// A second right-click returns to Explorer's own choice.
// Mode 1 edits this thread's keyboard-state table; mode 2 injects a real key.
mod toggle {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        keybd_event, GetAsyncKeyState, GetKeyboardState, SetKeyboardState, KEYBD_EVENT_FLAGS,
        KEYEVENTF_KEYUP,
    };

    const MK_RBUTTON_BIT: u32 = 0x0002;
    const EFFECT_COPY: u32 = 1;

    const VK_SHIFT: u8 = 0x10;
    const VK_CONTROL: u8 = 0x11;
    const SHIFT_KEYS: [u8; 3] = [0x10, 0xA0, 0xA1];
    const CTRL_KEYS: [u8; 3] = [0x11, 0xA2, 0xA3];

    static RBUTTON_WAS_DOWN: AtomicBool = AtomicBool::new(false);
    static LAST_EFFECT: AtomicU32 = AtomicU32::new(0);
    // 0 = none, 1 = force copy (Ctrl), 2 = force move (Shift).
    static FORCE: AtomicU32 = AtomicU32::new(0);
    // Which key mode 2 is holding down: 0 = none, 1 = Ctrl, 2 = Shift.
    static INJECTED: AtomicU32 = AtomicU32::new(0);
    static EDITED: AtomicBool = AtomicBool::new(false);

    pub(super) struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            end();
        }
    }

    pub(super) fn begin() {
        RBUTTON_WAS_DOWN.store(false, Relaxed);
        LAST_EFFECT.store(0, Relaxed);
        FORCE.store(0, Relaxed);
        INJECTED.store(0, Relaxed);
        EDITED.store(false, Relaxed);
    }

    fn end() {
        FORCE.store(0, Relaxed);
        RBUTTON_WAS_DOWN.store(false, Relaxed);
        release();
    }

    /// What the target chose on its own (only while we are not forcing).
    pub(super) fn feedback(effect: u32) {
        if FORCE.load(Relaxed) == 0 {
            LAST_EFFECT.store(effect & 3, Relaxed);
        }
    }

    /// Called on every QueryContinueDrag with the current button state.
    pub(super) fn query(keys: u32) {
        let mode = crate::toggle_mode();

        if mode == 0 {
            return;
        }

        let down = keys & MK_RBUTTON_BIT != 0;
        let was_down = RBUTTON_WAS_DOWN.swap(down, Relaxed);

        if down && !was_down {
            let next = if FORCE.load(Relaxed) != 0 {
                0
            } else if LAST_EFFECT.load(Relaxed) == EFFECT_COPY {
                2
            } else {
                1
            };

            FORCE.store(next, Relaxed);
        }

        match FORCE.load(Relaxed) {
            1 => apply(mode, true, false),
            2 => apply(mode, false, true),
            _ => release(),
        }
    }

    fn async_down(vk: u8) -> bool {
        unsafe { GetAsyncKeyState(vk as i32) < 0 }
    }

    fn set_bits(state: &mut [u8; 256], keys: &[u8; 3], on: bool) {
        for &vk in keys {
            if on {
                state[vk as usize] |= 0x80;
            } else {
                state[vk as usize] &= !0x80;
            }
        }
    }

    /// The table holds the mouse buttons too, and it is shared with the window's
    /// thread: writing back a copy read a moment ago could turn a button that was
    /// just released into "held" again. Use what the hardware says.
    fn refresh_left_button(state: &mut [u8; 256]) {
        const VK_LBUTTON: usize = 0x01;
        if super::left_button_physically_down() {
            state[VK_LBUTTON] |= 0x80;
        } else {
            state[VK_LBUTTON] &= !0x80;
        }
    }

    fn apply(mode: u8, want_ctrl: bool, want_shift: bool) {
        if mode == 1 {
            // Mode 1: edit this thread's keyboard-state table.
            unsafe {
                let mut state = [0u8; 256];

                if GetKeyboardState(&mut state).is_ok() {
                    let before = state;
                    set_bits(&mut state, &CTRL_KEYS, want_ctrl);
                    set_bits(&mut state, &SHIFT_KEYS, want_shift);
                    if state != before {
                        refresh_left_button(&mut state);
                        let _ = SetKeyboardState(&state);
                    }
                    EDITED.store(true, Relaxed);
                }
            }

            return;
        }

        // Mode 2: hold down a real Ctrl or Shift key.
        let (code, vk, other) = if want_ctrl {
            (1, VK_CONTROL, VK_SHIFT)
        } else {
            (2, VK_SHIFT, VK_CONTROL)
        };

        if INJECTED.load(Relaxed) == code {
            return;
        }

        // Let go of the other key if we were holding it.
        release_injected();

        // Never fight a key you are physically holding (Ctrl+Shift would make
        // Explorer create a shortcut).
        if async_down(other) || async_down(vk) {
            return;
        }

        unsafe {
            keybd_event(vk, 0, KEYBD_EVENT_FLAGS(0), 0);
        }

        INJECTED.store(code, Relaxed);
    }

    fn release_injected() {
        let vk = match INJECTED.swap(0, Relaxed) {
            1 => VK_CONTROL,
            2 => VK_SHIFT,
            _ => return,
        };

        unsafe {
            keybd_event(vk, 0, KEYEVENTF_KEYUP, 0);
        }
    }

    /// Undo whatever we did to the keyboard state.
    fn release() {
        release_injected();

        if EDITED.swap(false, Relaxed) {
            unsafe {
                let mut state = [0u8; 256];

                if GetKeyboardState(&mut state).is_ok() {
                    set_bits(&mut state, &CTRL_KEYS, false);
                    set_bits(&mut state, &SHIFT_KEYS, false);

                    // Put back what is really held down.
                    for keys in [&CTRL_KEYS, &SHIFT_KEYS] {
                        for &vk in keys.iter() {
                            if async_down(vk) {
                                state[vk as usize] |= 0x80;
                            }
                        }
                    }

                    refresh_left_button(&mut state);
                    let _ = SetKeyboardState(&state);
                }
            }
        }
    }
}

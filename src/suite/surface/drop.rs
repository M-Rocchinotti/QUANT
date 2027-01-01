// OLE drag and drop: what the windows accept, and dragging Pocket files out.
use super::Zone;
use std::rc::Rc;
use windows::{
    Win32::{
        Foundation::{HWND, POINTL},
        System::{
            Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, TYMED_HGLOBAL},
            Ole::{
                CF_HDROP, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE,
                IDropTarget, IDropTarget_Impl, OleInitialize, OleUninitialize, ReleaseStgMedium,
            },
            SystemServices::MODIFIERKEYS_FLAGS,
        },
        UI::Shell::{
            BHID_DataObject, Common::ITEMIDLIST, DragQueryFileW, HDROP, ILCreateFromPathW, ILFree,
            IShellItemArray, SHCreateShellItemArrayFromIDLists, SHDoDragDrop,
        },
    },
    core::{HRESULT, PCWSTR, Ref, Result, implement},
};
use windows_sys::Win32::{
    Graphics::Gdi::ScreenToClient,
    System::Memory::{GlobalLock, GlobalSize, GlobalUnlock},
};

fn format(id: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: id,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

/// Data from a drag source, released on drop.
struct Medium(STGMEDIUM);
impl Medium {
    fn get(data: &IDataObject, id: u16) -> Option<Self> {
        unsafe { data.GetData(&format(id)) }.ok().map(Self)
    }
    fn global(&self) -> *mut std::ffi::c_void {
        // Only TYMED_HGLOBAL was asked for.
        unsafe { self.0.u.hGlobal.0 }
    }
}
impl Drop for Medium {
    fn drop(&mut self) {
        unsafe { ReleaseStgMedium(&mut self.0) };
    }
}

/// The dropped file names after the action name, and how many files there were.
fn dropped_files(mut event: Vec<u16>, medium: &Medium) -> (Vec<u16>, u32) {
    let drop = HDROP(medium.global());
    let count = unsafe { DragQueryFileW(drop, u32::MAX, None) };
    for i in 0..count.min(1000) {
        let len = unsafe { DragQueryFileW(drop, i, None) };
        let mut name = vec![0; len as usize + 1];
        if unsafe { DragQueryFileW(drop, i, Some(&mut name)) } != 0 {
            event.push(10); // '\n'
            event.extend(name.iter().take_while(|&&c| c != 0));
        }
    }
    (event, count)
}

/// Dropped text after "text\n", at most 16000 units.
fn dropped_text(medium: &Medium) -> Option<Vec<u16>> {
    let global = medium.global();
    let start = unsafe { GlobalLock(global) }.cast::<u16>();
    if start.is_null() {
        return None;
    }
    let limit = (unsafe { GlobalSize(global) } / 2).min(16000);
    // The locked block holds at least `limit` units.
    let all = unsafe { std::slice::from_raw_parts(start, limit) };
    let mut event: Vec<u16> = "text\n".encode_utf16().collect();
    event.extend(all.iter().take_while(|&&c| c != 0));
    unsafe { GlobalUnlock(global) };
    Some(event)
}

impl Zone {
    pub(super) fn drag_enter(
        &self,
        data: Option<&IDataObject>,
        point: POINTL,
        effect: &mut DROPEFFECT,
    ) {
        let has = |id| data.is_some_and(|d| unsafe { d.QueryGetData(&format(id)) } == HRESULT(0));
        self.redraw.set(true);
        self.dragging
            .set(has(CF_HDROP.0) || (self.kind != 2 && has(CF_UNICODETEXT.0)));
        self.drag_over(point, effect);
    }

    pub(super) fn drag_over(&self, point: POINTL, effect: &mut DROPEFFECT) {
        *effect = if self.dragging.get() {
            DROPEFFECT(effect.0 & DROPEFFECT_COPY.0)
        } else {
            DROPEFFECT_NONE
        };
        let mut p = windows_sys::Win32::Foundation::POINT {
            x: point.x,
            y: point.y,
        };
        unsafe { ScreenToClient(self.hwnd.get(), &mut p) };
        let hover = self.hit(p.x, p.y);
        if hover != self.hover.get() {
            self.hover.set(hover);
            self.redraw.set(true);
        }
    }

    pub(super) fn drag_leave(&self) {
        self.dragging.set(false);
        self.hover.set(-1);
        self.redraw.set(true);
    }

    /// Takes the dropped files or text and queues what to do with them.
    pub(super) fn dropped(
        &self,
        data: Option<&IDataObject>,
        point: POINTL,
        effect: &mut DROPEFFECT,
    ) {
        self.drag_over(point, effect);
        if *effect != DROPEFFECT_NONE
            && let Some(data) = data
        {
            *effect = DROPEFFECT_NONE;
            if let Some(medium) = Medium::get(data, CF_HDROP.0) {
                let action = match (self.kind, self.hover.get()) {
                    (1, _) | (0, 1) => "portal",
                    (0, 2) => "zip",
                    (0, 3) => "convert",
                    _ => "pocket",
                };
                let (event, count) = dropped_files(action.encode_utf16().collect(), &medium);
                if count != 0 && count <= 1000 {
                    self.state.push(event);
                    *effect = DROPEFFECT_COPY;
                }
            } else if self.kind != 2
                && let Some(medium) = Medium::get(data, CF_UNICODETEXT.0)
                && let Some(event) = dropped_text(&medium)
            {
                self.state.push(event);
                *effect = DROPEFFECT_COPY;
            }
        }
        self.drag_leave();
    }
}

// Not agile: OLE must call back on the thread that owns the window.
#[implement(IDropTarget, Agile = false)]
pub(super) struct Target(pub Rc<Zone>);

// Nothing here may panic: OLE calls it.
impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        _keys: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        // OLE passes a valid effect pointer, or none at all.
        if let Some(effect) = unsafe { effect.as_mut() } {
            self.0.drag_enter(data.as_ref(), *point, effect);
        }
        Ok(())
    }
    fn DragOver(
        &self,
        _keys: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        if let Some(effect) = unsafe { effect.as_mut() } {
            self.0.drag_over(*point, effect);
        }
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        self.0.drag_leave();
        Ok(())
    }
    fn Drop(
        &self,
        data: Ref<IDataObject>,
        _keys: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        if let Some(effect) = unsafe { effect.as_mut() } {
            self.0.dropped(data.as_ref(), *point, effect);
        }
        Ok(())
    }
}

/// A shell item id, freed on drop.
pub(super) struct Pidl(*mut ITEMIDLIST);
impl Pidl {
    /// `path` is NUL terminated.
    pub(super) fn new(path: &[u16]) -> Option<Self> {
        let id = unsafe { ILCreateFromPathW(PCWSTR(path.as_ptr())) };
        (!id.is_null()).then_some(Self(id))
    }
}
impl Drop for Pidl {
    fn drop(&mut self) {
        unsafe { ILFree(Some(self.0)) };
    }
}

/// The shell's data object for some files.
pub(super) fn data_object(ids: &[Pidl]) -> Result<IDataObject> {
    let ids: Vec<*const ITEMIDLIST> = ids.iter().map(|id| id.0.cast_const()).collect();
    unsafe {
        let items: IShellItemArray = SHCreateShellItemArrayFromIDLists(&ids)?;
        items.BindToHandler(None, &BHID_DataObject)
    }
}

// Shell owns the native copy drag. The source never requests a move or deletion.
/// Drags the files of a NUL-separated list, which an empty name ends, until dropped.
pub fn drag(list: &[u16]) {
    if unsafe { OleInitialize(None) }.is_err() {
        return;
    }
    // Any path the shell does not know cancels the whole drag.
    let ids: Option<Vec<Pidl>> = list
        .split(|&c| c == 0)
        .take_while(|name| !name.is_empty())
        .map(|name| Pidl::new(&[name, &[0]].concat()))
        .collect();
    if let Some(ids) = ids
        && !ids.is_empty()
        && let Ok(data) = data_object(&ids)
    {
        let _ = unsafe { SHDoDragDrop(None::<HWND>, &data, None, DROPEFFECT_COPY) };
    }
    unsafe { OleUninitialize() };
}

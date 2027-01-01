// The floating Island, Portal and Pocket windows: layered, always on top and never
// activated. One Surface lives on one thread, which calls `tick` in a loop.
mod draw;
mod drop;
mod media;

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ptr::null_mut,
    rc::Rc,
};
use windows::Win32::System::Ole::{
    IDropTarget, OleInitialize, OleUninitialize, RegisterDragDrop, RevokeDragDrop,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetTickCount64},
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub use drop::drag;
pub use media::title;

const HOTKEY: i32 = 91;

/// What the windows and the thread loop share. Window messages and drag calls
/// arrive while `tick` runs, so everything is in cells with short borrows.
struct State {
    events: RefCell<VecDeque<Vec<u16>>>,
    // NUL terminated.
    status: RefCell<Vec<u16>>,
    stats: RefCell<Vec<u16>>,
    track: RefCell<Vec<u16>>,
    // Pocket files, NUL separated, ending with an empty name.
    files: RefCell<Rc<[u16]>>,
    count: Cell<i32>,
    flags: Cell<i32>,
    pocket_until: Cell<u64>,
}
impl State {
    fn new() -> Self {
        Self {
            events: Default::default(),
            status: RefCell::new(vec![0]),
            stats: RefCell::new(vec![0]),
            track: RefCell::new(vec![0]),
            files: RefCell::new(Rc::from([0u16, 0])),
            count: Cell::new(0),
            flags: Cell::new(0),
            pocket_until: Cell::new(0),
        }
    }
    fn push(&self, event: Vec<u16>) {
        if let Ok(mut events) = self.events.try_borrow_mut() {
            events.push_back(event);
        }
    }
    fn emit(&self, event: &str) {
        self.push(event.encode_utf16().collect());
    }
    fn en(&self) -> bool {
        self.flags.get() & 16 != 0
    }
}

/// One window: 0 Island, 1 Portal, 2 Pocket.
struct Zone {
    state: Rc<State>,
    hwnd: Cell<HWND>,
    kind: i32,
    width: Cell<i32>,
    height: Cell<i32>,
    hover: Cell<i32>,
    scale: Cell<f32>,
    visible: Cell<bool>,
    dragging: Cell<bool>,
    redraw: Cell<bool>,
}
impl Zone {
    fn new(state: &Rc<State>, kind: i32) -> Rc<Self> {
        let zone = Rc::new(Self {
            state: state.clone(),
            hwnd: Cell::new(null_mut()),
            kind,
            width: Cell::new(0),
            height: Cell::new(0),
            hover: Cell::new(-1),
            scale: Cell::new(1.),
            visible: Cell::new(false),
            dragging: Cell::new(false),
            redraw: Cell::new(true),
        });
        let class = draw::text("QUANT.Surface");
        let title = draw::text("QUANT");
        let h = unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            // Fails harmlessly once the class exists.
            RegisterClassW(&WNDCLASSW {
                hInstance: instance,
                lpfnWndProc: Some(window_proc),
                lpszClassName: class.as_ptr(),
                hCursor: LoadCursorW(null_mut(), IDC_HAND),
                ..std::mem::zeroed()
            });
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                instance,
                std::ptr::null(),
            )
        };
        if h.is_null() {
            return zone;
        }
        zone.hwnd.set(h);
        unsafe {
            // The pointer stays valid until `close`, which Surface calls before letting go.
            SetWindowLongPtrW(h, GWLP_USERDATA, Rc::as_ptr(&zone) as isize);
            SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
        }
        let target: IDropTarget = drop::Target(zone.clone()).into();
        if unsafe { RegisterDragDrop(com_window(h), &target) }.is_err() {
            state.emit("dropError");
        }
        zone
    }

    /// Ends drag and drop and destroys the window.
    fn close(&self) {
        let h = self.hwnd.replace(null_mut());
        if !h.is_null() {
            unsafe {
                let _ = RevokeDragDrop(com_window(h));
                SetWindowLongPtrW(h, GWLP_USERDATA, 0);
                DestroyWindow(h);
            }
        }
    }

    /// Draws into a fresh bitmap and hands it to the layered window.
    fn paint(&self) -> bool {
        let (width, height) = (self.width.get(), self.height.get());
        let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
        let head = &mut info.bmiHeader;
        head.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        head.biWidth = width;
        head.biHeight = -height;
        head.biPlanes = 1;
        head.biBitCount = 32;
        let mut ok = false;
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if !bitmap.is_null() {
                let old = SelectObject(dc, bitmap);
                // The section has exactly width * height pixels of four bytes.
                let pixels = std::slice::from_raw_parts_mut(
                    bits.cast::<u8>(),
                    width as usize * height as usize * 4,
                );
                draw::render(
                    pixels,
                    width,
                    height,
                    self.scale.get(),
                    &draw::View {
                        kind: self.kind,
                        hover: self.hover.get(),
                        drag: self.dragging.get(),
                        en: self.state.en(),
                        status: &self.state.status.borrow(),
                        stats: &self.state.stats.borrow(),
                        track: &self.state.track.borrow(),
                        count: self.state.count.get(),
                    },
                );
                let size = SIZE {
                    cx: width,
                    cy: height,
                };
                let origin = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                ok = UpdateLayeredWindow(
                    self.hwnd.get(),
                    null_mut(),
                    std::ptr::null(),
                    &size,
                    dc,
                    &origin,
                    0,
                    &blend,
                    ULW_ALPHA,
                ) != 0;
                SelectObject(dc, old);
                DeleteObject(bitmap);
            }
            DeleteDC(dc);
        }
        ok
    }

    /// Shows, moves and repaints the window as needed, or hides it.
    fn show(&self, on: bool, x: i32, y: i32, width: i32, height: i32, dirty: bool) {
        let h = self.hwnd.get();
        if h.is_null() {
            return;
        }
        if !on {
            if self.visible.get() {
                unsafe { ShowWindow(h, SW_HIDE) };
            }
            self.visible.set(false);
            return;
        }
        let r = window_rect(h);
        let resized = width != self.width.get() || height != self.height.get();
        self.width.set(width);
        self.height.set(height);
        if !self.visible.get() || resized || r.left != x || r.top != y {
            unsafe {
                SetWindowPos(
                    h,
                    HWND_TOPMOST,
                    x,
                    y,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                )
            };
        }
        if dirty || resized || !self.visible.get() || self.redraw.get() {
            self.redraw.set(!self.paint());
        }
        self.visible.set(true);
    }

    /// The control at a client position.
    fn hit(&self, x: i32, y: i32) -> i32 {
        let scale = self.scale.get();
        let (x, y) = ((x as f32 / scale) as i32, (y as f32 / scale) as i32);
        let width = self.width.get() as f32 / scale;
        if self.kind == 2 {
            return if x as f32 > width - 43. { 5 } else { 0 };
        }
        if self.kind == 1 {
            return 1;
        }
        if (self.height.get() as f32 / scale) < 120. || !(81..=125).contains(&y) {
            return -1;
        }
        if self.dragging.get() {
            return ((((x - 14) * 4) as f32 / (width - 28.)) as i32).clamp(0, 3);
        }
        if x >= 193 {
            3
        } else {
            ((x - 20) / 54).clamp(0, 2)
        }
    }

    /// A click on the control `n`.
    fn action(&self, n: i32) {
        if self.kind == 1 {
            return;
        }
        let state = &self.state;
        if self.kind == 2 {
            if n == 5 {
                state.pocket_until.set(0);
                state.flags.set(state.flags.get() & !4);
                state.emit("closePocket");
            } else {
                state.emit("openPocket");
            }
            return;
        }
        if n < 0 {
            return state.emit("openIsland");
        }
        if n == 3 {
            return state.emit("openPocket");
        }
        let key = match n {
            0 => VK_MEDIA_PREV_TRACK,
            1 => VK_MEDIA_PLAY_PAUSE,
            _ => VK_MEDIA_NEXT_TRACK,
        };
        let press = |flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: key,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let keys = [press(0), press(KEYEVENTF_KEYUP)];
        unsafe { SendInput(2, keys.as_ptr(), size_of::<INPUT>() as i32) };
    }

    /// A press at a client position: a click, or the start of dragging Pocket files out.
    fn pressed(&self, x: i32, y: i32) {
        let n = self.hit(x, y);
        if self.kind == 2 && n == 0 && self.state.count.get() != 0 {
            let mut p = POINT { x: 0, y: 0 };
            unsafe { GetCursorPos(&mut p) };
            if unsafe { DragDetect(self.hwnd.get(), p) } != 0 {
                // A copy: the drag runs its own message loop.
                let files = self.state.files.borrow().clone();
                drag(&files);
                return;
            }
        }
        self.action(n);
    }
}

fn com_window(h: HWND) -> windows::Win32::Foundation::HWND {
    windows::Win32::Foundation::HWND(h)
}

fn window_rect(h: HWND) -> RECT {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe { GetWindowRect(h, &mut r) };
    r
}

// Nothing here may panic: Windows calls it.
unsafe extern "system" fn window_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let pointer = unsafe { GetWindowLongPtrW(h, GWLP_USERDATA) } as *const Zone;
    if !pointer.is_null() {
        // Set by Zone::new and cleared by Zone::close; Surface holds the Zone meanwhile.
        let zone = unsafe { &*pointer };
        match m {
            WM_PAINT => {
                unsafe { ValidateRect(h, std::ptr::null()) };
                return 0;
            }
            WM_ERASEBKGND => return 1,
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_CLOSE => return 0,
            WM_LBUTTONDOWN => {
                zone.pressed((l & 0xffff) as i32, ((l >> 16) & 0xffff) as i32);
                return 0;
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(h, m, w, l) }
}

/// Whether the foreground window covers its whole monitor.
fn fullscreen() -> bool {
    unsafe {
        let h = GetForegroundWindow();
        if h.is_null() || h == GetShellWindow() || h == GetDesktopWindow() || IsIconic(h) != 0 {
            return false;
        }
        let mut r = window_rect(h);
        let mut info = monitor_info();
        if GetWindowRect(h, &mut r) == 0
            || GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut info) == 0
        {
            return false;
        }
        let m = info.rcMonitor;
        (r.left - m.left).abs() < 3
            && (r.right - m.right).abs() < 3
            && (r.top - m.top).abs() < 3
            && (r.bottom - m.bottom).abs() < 3
    }
}

fn monitor_info() -> MONITORINFO {
    // Plain data; only cbSize has to be filled in.
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<MONITORINFO>() as u32;
    info
}

/// The three windows and the state of their animation and gestures.
pub struct Surface {
    state: Rc<State>,
    island: Rc<Zone>,
    portal: Rc<Zone>,
    pocket: Rc<Zone>,
    registered: bool,
    // Shaking the mouse while dragging opens Pocket.
    prev_x: i32,
    dir: i32,
    turns: i32,
    shake: u64,
    edge: i32,
    expanded_until: u64,
    portal_y: i32,
    pocket_pos: POINT,
    open: f32,
}
impl Surface {
    /// Creates the hidden windows on this thread; None if OLE cannot start.
    pub fn new() -> Option<Self> {
        unsafe { OleInitialize(None) }.ok()?;
        let state = Rc::new(State::new());
        Some(Self {
            island: Zone::new(&state, 0),
            portal: Zone::new(&state, 1),
            pocket: Zone::new(&state, 2),
            state,
            registered: false,
            prev_x: 0,
            dir: 0,
            turns: 0,
            shake: 0,
            edge: 1,
            expanded_until: 0,
            portal_y: 0,
            pocket_pos: POINT { x: 0, y: 0 },
            open: 0.,
        })
    }

    /// The next thing the windows ask the app to do.
    pub fn next_event(&self) -> Option<String> {
        let event = self.state.events.borrow_mut().pop_front()?;
        let end = event.iter().position(|&c| c == 0).unwrap_or(event.len());
        Some(String::from_utf16(&event[..end]).unwrap_or_default())
    }

    /// Handles messages and updates the windows. `files` is a new newline-separated,
    /// NUL-terminated list, or None to keep it. Returns the milliseconds to wait.
    pub fn tick(
        &mut self,
        flags: i32,
        status: &str,
        stats: &str,
        track: &str,
        files: Option<&[u16]>,
        count: i32,
    ) -> u64 {
        self.update(
            flags,
            draw::text(status),
            draw::text(stats),
            draw::text(track),
            files,
            count,
        );
        if self.open > 0. && self.open < 1. {
            18
        } else if flags & 71 != 0 {
            42
        } else {
            160
        }
    }

    fn update(
        &mut self,
        flags: i32,
        status: Vec<u16>,
        stats: Vec<u16>,
        track: Vec<u16>,
        files: Option<&[u16]>,
        count: i32,
    ) {
        let state = self.state.clone();
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_HOTKEY && msg.wParam == HOTKEY as usize {
                    state.emit("snapshot");
                } else {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        let mut dirty = state.flags.get() != flags
            || *state.status.borrow() != status
            || *state.stats.borrow() != stats
            || *state.track.borrow() != track
            || count != state.count.get();
        if (state.flags.get() ^ flags) & 8 != 0 {
            if flags & 8 != 0 {
                let modifiers = MOD_ALT | MOD_SHIFT | MOD_NOREPEAT;
                self.registered =
                    unsafe { RegisterHotKey(null_mut(), HOTKEY, modifiers, VK_F10 as u32) } != 0;
                if !self.registered {
                    state.emit("keyError");
                }
            } else if self.registered {
                unsafe { UnregisterHotKey(null_mut(), HOTKEY) };
                self.registered = false;
            }
        }
        state.flags.set(flags);
        *state.status.borrow_mut() = status;
        *state.stats.borrow_mut() = stats;
        *state.track.borrow_mut() = track;
        state.count.set(count);
        if let Some(files) = files {
            let list: Vec<u16> = files
                .iter()
                .take_while(|&&c| c != 0)
                .map(|&c| if c == 10 { 0 } else { c })
                .chain([0, 0])
                .collect();
            *state.files.borrow_mut() = list.into();
        }
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p) };
        let now = unsafe { GetTickCount64() };
        let held = unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } as u16 & 0x8000 != 0;
        let hide = state.flags.get() & 32 != 0 && fullscreen();
        let r = window_rect(self.island.hwnd.get());
        let center = unsafe { GetSystemMetrics(SM_CXSCREEN) } / 2;
        let inside = |p: POINT| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
        if (self.island.visible.get() && inside(p))
            || ((p.x - center).abs() < 96 && p.y >= 0 && p.y < 38)
        {
            self.expanded_until = now + 320;
        }
        let expand = now < self.expanded_until || self.island.dragging.get();
        self.open = (self.open + if expand { 0.125 } else { -0.125 }).clamp(0., 1.);
        let eased = self.open * self.open * (3. - 2. * self.open);
        let scale = unsafe { GetDpiForSystem() } as f32 / 96.;
        self.island.scale.set(scale);
        self.portal.scale.set(scale);
        self.pocket.scale.set(scale);
        let px = |v: f32| (v * scale).round() as i32;
        let width = px(230. + eased * 140.);
        let mut hovered = self.island.hit(p.x - r.left, p.y - r.top);
        if !inside(p) {
            hovered = -1;
        }
        if self.island.hover.get() != hovered {
            dirty = true;
            self.island.hover.set(hovered);
        }
        // Reads the flags again: a click handled above may have changed them.
        let on = |bit| state.flags.get() & bit != 0;
        self.island.show(
            on(1) && !hide,
            center - width / 2,
            0,
            width,
            px(50. + eased * 86.),
            dirty,
        );
        let mut info = monitor_info();
        unsafe { GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &mut info) };
        let m = info.rcMonitor;
        if held && on(2) && !hide {
            if p.x < m.left + 20 {
                self.edge = -1;
            }
            if p.x >= m.right - 20 {
                self.edge = 1;
            }
        }
        let reach = if self.portal.visible.get() {
            px(112.)
        } else {
            20
        };
        let near_edge = if self.edge == 1 {
            p.x >= m.right - reach
        } else {
            p.x < m.left + reach
        };
        if !self.portal.visible.get() {
            self.portal_y = (p.y - px(62.))
                .max(m.top)
                .min(m.top.max(m.bottom - px(124.)));
        }
        self.portal.show(
            on(2) && !hide && held && near_edge,
            if self.edge == 1 {
                m.right - px(104.) + px(6.)
            } else {
                m.left - px(6.)
            },
            self.portal_y,
            px(104.),
            px(124.),
            dirty,
        );
        if held && on(64) && !hide {
            if now - self.shake > 700 {
                self.turns = 0;
                self.dir = 0;
                self.prev_x = p.x;
                self.shake = now;
            }
            if (p.x - self.prev_x).abs() > 42 {
                let d = if p.x > self.prev_x { 1 } else { -1 };
                if self.dir != 0 && d != self.dir {
                    self.turns += 1;
                }
                self.prev_x = p.x;
                self.dir = d;
                if self.turns >= 3 {
                    state.pocket_until.set(now + 6500);
                    self.turns = 0;
                }
            }
        } else {
            self.turns = 0;
            self.dir = 0;
            self.prev_x = p.x;
            self.shake = now;
        }
        let until = state.pocket_until.get();
        if !self.pocket.visible.get() || (on(4) && now > until) {
            self.pocket_pos.x = (p.x - px(116.))
                .max(m.left)
                .min(m.left.max(m.right - px(232.)));
            self.pocket_pos.y = (p.y - px(37.))
                .max(m.top)
                .min(m.top.max(m.bottom - px(76.)));
        }
        if on(4) && now >= until {
            self.pocket_pos.x = unsafe { GetSystemMetrics(SM_CXSCREEN) } - px(248.);
            self.pocket_pos.y = unsafe { GetSystemMetrics(SM_CYSCREEN) } / 2 + 80;
        }
        let at = self.pocket_pos;
        let close_hover = if p.x > at.x + px(189.)
            && p.x < at.x + px(228.)
            && (p.y - at.y - px(37.)).abs() < px(18.)
        {
            5
        } else {
            -1
        };
        if close_hover != self.pocket.hover.get() {
            self.pocket.hover.set(close_hover);
            self.pocket.redraw.set(true);
        }
        self.pocket.show(
            (on(4) || now < until) && !hide,
            at.x,
            at.y,
            px(232.),
            px(76.),
            dirty,
        );
    }

    /// Offscreen check of the same shell data object and OLE drop format as a real drop.
    #[cfg(test)]
    pub(super) fn test_drop(&self, path: &std::path::Path) -> bool {
        use windows::Win32::{Foundation::POINTL, System::Ole::DROPEFFECT_COPY};
        for (zone, width, height) in [
            (&self.island, 370, 136),
            (&self.portal, 104, 124),
            (&self.pocket, 232, 76),
        ] {
            zone.width.set(width);
            zone.height.set(height);
            if !zone.paint() {
                return false;
            }
        }
        let Some(id) = drop::Pidl::new(&draw::text(&path.to_string_lossy())) else {
            return false;
        };
        let Ok(data) = drop::data_object(&[id]) else {
            return false;
        };
        let mut effect = DROPEFFECT_COPY;
        let point = POINTL { x: 0, y: 0 };
        self.pocket.drag_enter(Some(&data), point, &mut effect);
        self.pocket.dropped(Some(&data), point, &mut effect);
        effect == DROPEFFECT_COPY
    }
}
impl Drop for Surface {
    fn drop(&mut self) {
        if self.registered {
            unsafe { UnregisterHotKey(null_mut(), HOTKEY) };
        }
        self.pocket.close();
        self.portal.close();
        self.island.close();
        unsafe { OleUninitialize() };
    }
}

/// Renders a window at scale 2 as it looks in the app, for the in-app artwork.
#[allow(clippy::too_many_arguments)]
pub fn preview(
    pixels: &mut [u8],
    width: i32,
    height: i32,
    kind: i32,
    en: bool,
    drag: bool,
    title: &str,
    stats: &str,
    count: i32,
) {
    draw::render(
        pixels,
        width,
        height,
        2.,
        &draw::View {
            kind,
            hover: if drag { 1 } else { -1 },
            drag,
            en,
            status: &draw::text(title),
            stats: &draw::text(stats),
            track: &[0],
            count,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn controls_under_the_mouse() {
        let zone = |kind, width, height| Zone {
            state: Rc::new(State::new()),
            hwnd: Cell::new(null_mut()),
            kind,
            width: Cell::new(width),
            height: Cell::new(height),
            hover: Cell::new(-1),
            scale: Cell::new(2.),
            visible: Cell::new(false),
            dragging: Cell::new(false),
            redraw: Cell::new(true),
        };
        let island = zone(0, 740, 272);
        let at = |x, y| island.hit(x * 2, y * 2);
        assert_eq!([at(0, 80), at(0, 126)], [-1, -1]);
        assert_eq!(
            [at(47, 100), at(101, 100), at(155, 100), at(193, 100)],
            [0, 1, 2, 3]
        );
        island.dragging.set(true);
        assert_eq!(
            [at(0, 100), at(100, 100), at(200, 100), at(999, 100)],
            [0, 1, 2, 3]
        );
        island.height.set(100);
        assert_eq!(at(47, 100), -1);
        assert_eq!(zone(1, 208, 248).hit(5, 5), 1);
        let pocket = zone(2, 464, 152);
        assert_eq!([pocket.hit(378, 10), pocket.hit(380, 10)], [0, 5]);
    }
}

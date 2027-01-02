//! Screen ruler: the desktop is frozen, then a drag over it measures width and
//! height in real pixels, also across screens with different scaling.
use super::{
    AppHandle, controls,
    layout::{self, MUTED, TEXT, green, tr},
    shot::{self, Frozen},
};
use eframe::egui::*;
use std::{
    ptr::{null, null_mut},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

/// A shorter move of the mouse is a click, not a drag.
const DRAG: i32 = 3;
const SHIFT: usize = 0x4;

/// Width and height of the last measurement.
static LAST: Mutex<Option<(i32, i32)>> = Mutex::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);

/// With Shift the line stays level or upright, whichever is nearer.
fn straight(from: POINT, to: POINT, shift: bool) -> POINT {
    if !shift {
        to
    } else if (to.x - from.x).abs() >= (to.y - from.y).abs() {
        POINT { x: to.x, y: from.y }
    } else {
        POINT { x: from.x, y: to.y }
    }
}
/// Both end pixels count.
fn size(a: POINT, b: POINT) -> (i32, i32) {
    ((b.x - a.x).abs() + 1, (b.y - a.y).abs() + 1)
}
fn dragged(a: POINT, b: POINT) -> bool {
    (b.x - a.x).abs().max((b.y - a.y).abs()) >= DRAG
}
fn words((w, h): (i32, i32)) -> String {
    format!("{w} × {h}")
}
/// Top left corner of a label next to the pointer that stays on its screen.
fn beside(at: POINT, (w, h): (i32, i32), gap: i32, screen: RECT) -> (i32, i32) {
    let x = if at.x + gap + w > screen.right { at.x - gap - w } else { at.x + gap };
    let y = if at.y + gap + h > screen.bottom { at.y - gap - h } else { at.y + gap };
    (x.max(screen.left), y.max(screen.top))
}

struct Overlay {
    frozen: Frozen,
    // The desktop and the frame being composed.
    layers: [(HDC, HBITMAP); 2],
    at: POINT,
    /// Where the mouse button went down, while it is held.
    from: Option<POINT>,
    /// The two ends of the measurement on the screen.
    line: Option<(POINT, POINT)>,
    copied: bool,
    accent: u32,
    en: bool,
    done: bool,
}
impl Overlay {
    fn new(frozen: Frozen, at: POINT, accent: Color32, en: bool) -> Result<Self, String> {
        unsafe {
            let (w, h) = (frozen.area.right - frozen.area.left, frozen.area.bottom - frozen.area.top);
            let screen = GetDC(null_mut());
            let layer = |pixels: Option<&[u8]>| {
                let dc = CreateCompatibleDC(screen);
                let mut bits = null_mut();
                let bitmap = shot::dib(dc, w, h, &mut bits);
                if !bitmap.is_null() {
                    SelectObject(dc, bitmap);
                    if let Some(pixels) = pixels {
                        std::slice::from_raw_parts_mut(bits.cast::<u8>(), pixels.len()).copy_from_slice(pixels);
                    }
                }
                (dc, bitmap)
            };
            let layers = [layer(Some(&frozen.pixels)), layer(None)];
            ReleaseDC(null_mut(), screen);
            let [r, g, b, _] = accent.to_array();
            let accent = u32::from_le_bytes([r, g, b, 0]);
            let overlay = Self { frozen, layers, at, from: None, line: None, copied: false, accent, en, done: false };
            if layers.iter().any(|(_, bitmap)| bitmap.is_null()) {
                return Err("timeout".into());
            }
            Ok(overlay)
        }
    }
    fn press(&mut self, p: POINT) {
        (self.at, self.from) = (p, Some(p));
    }
    fn moved(&mut self, p: POINT, shift: bool) {
        self.at = p;
        if let Some(from) = self.from
            && dragged(from, p)
        {
            self.line = Some((from, straight(from, p, shift)));
            self.copied = false;
        }
    }
    /// True after a click without a drag: the last size is to be copied.
    fn release(&mut self, p: POINT, shift: bool) -> bool {
        self.moved(p, shift);
        match self.from.take() {
            Some(from) if dragged(from, p) => {
                if let Some((a, b)) = self.line {
                    *LAST.lock().unwrap() = Some(size(a, b));
                }
                false
            }
            from => from.is_some(),
        }
    }
    /// Text in a dark box. `place` turns the box size into its corner.
    unsafe fn label(&self, text: &str, scale: f32, accent: bool, place: impl FnOnce(i32, i32) -> (i32, i32)) {
        unsafe {
            let (out, _) = self.layers[1];
            let px = |n: f32| (n * scale).round() as i32;
            let font = CreateFontW(
                -px(14.), 0, 0, 0, FW_SEMIBOLD as _, 0, 0, 0, DEFAULT_CHARSET as _, 0, 0,
                CLEARTYPE_QUALITY as _, 0, windows_sys::w!("Segoe UI"),
            );
            let old = SelectObject(out, font);
            let text: Vec<u16> = text.encode_utf16().collect();
            let mut r = RECT::default();
            DrawTextW(out, text.as_ptr(), text.len() as _, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
            let (w, h) = (r.right + px(20.), r.bottom + px(10.));
            let (x, y) = place(w, h);
            let mut card = RECT { left: x, top: y, right: x + w, bottom: y + h };
            let back = CreateSolidBrush(0x161313);
            FillRect(out, &card, back);
            DeleteObject(back);
            SetBkMode(out, TRANSPARENT as _);
            SetTextColor(out, if accent { self.accent } else { 0xfaf7f7 });
            DrawTextW(out, text.as_ptr(), text.len() as _, &mut card, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            SelectObject(out, old);
            DeleteObject(font);
        }
    }
    unsafe fn paint(&self, target: HDC, screen: RECT, scale: f32) {
        let a = self.frozen.area;
        let (w, h) = (a.right - a.left, a.bottom - a.top);
        let [(desktop, _), (out, _)] = self.layers;
        unsafe {
            BitBlt(out, 0, 0, w, h, desktop, 0, 0, SRCCOPY);
            let brush = CreateSolidBrush(self.accent);
            let fill = |left: i32, top: i32, right: i32, bottom: i32| {
                let r = RECT { left: left - a.left, top: top - a.top, right: right - a.left, bottom: bottom - a.top };
                FillRect(out, &r, brush);
            };
            let thin = (scale.round() as i32).max(1);
            if self.from.is_none() {
                // Grey guides help to start on the right pixel and differ from the measurement.
                let grey = CreateSolidBrush(0x9a9a9a);
                let across = RECT { left: 0, top: self.at.y - a.top, right: w, bottom: self.at.y - a.top + 1 };
                let down = RECT { left: self.at.x - a.left, top: 0, right: self.at.x - a.left + 1, bottom: h };
                FillRect(out, &across, grey);
                FillRect(out, &down, grey);
                DeleteObject(grey);
            }
            if let Some((p, q)) = self.line {
                let (left, top) = (p.x.min(q.x), p.y.min(q.y));
                let (right, bottom) = (p.x.max(q.x) + 1, p.y.max(q.y) + 1);
                // The edges lie on the outermost measured pixels.
                fill(left, top, right, top + 1);
                fill(left, bottom - 1, right, bottom);
                fill(left, top, left + 1, bottom);
                fill(right - 1, top, right, bottom);
                // Marks at the ends show a thin line too.
                let mark = 6 * thin;
                if bottom - top == 1 {
                    fill(left, top - mark, left + 1, top + mark + 1);
                    fill(right - 1, top - mark, right, top + mark + 1);
                } else if right - left == 1 {
                    fill(left - mark, top, left + mark + 1, top + 1);
                    fill(left - mark, bottom - 1, left + mark + 1, bottom);
                }
            }
            DeleteObject(brush);
            let local = |(x, y): (i32, i32)| (x - a.left, y - a.top);
            if let Some((p, q)) = self.line {
                let mut text = format!("{} px", words(size(p, q)));
                if self.copied {
                    text += tr(self.en, "  ·  Zkopírováno", "  ·  Copied");
                }
                let gap = (14. * scale) as i32;
                self.label(&text, scale, true, |w, h| local(beside(self.at, (w, h), gap, screen)));
            }
            let help = tr(
                self.en,
                "Táhni pro měření  ·  Shift rovně  ·  Klik zkopíruje  ·  Esc zavře",
                "Drag to measure  ·  Shift straight  ·  Click copies  ·  Esc closes",
            );
            // The help moves out of the way of the pointer.
            let top = screen.top + (24. * scale) as i32;
            let low = self.at.y < top + (80. * scale) as i32;
            self.label(help, scale, false, |w, h| {
                let y = if low { screen.bottom - h - (80. * scale) as i32 } else { top };
                local(((screen.left + screen.right - w) / 2, y))
            });
            BitBlt(target, 0, 0, w, h, out, 0, 0, SRCCOPY);
        }
    }
}
impl Drop for Overlay {
    fn drop(&mut self) {
        for (dc, bitmap) in self.layers {
            unsafe {
                DeleteDC(dc);
                DeleteObject(bitmap);
            }
        }
    }
}
/// Scaling of the screen under the point, 1 for 100 %.
fn scale_at(p: POINT) -> f32 {
    let (mut x, mut y) = (96, 96);
    unsafe { GetDpiForMonitor(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), MDT_EFFECTIVE_DPI, &mut x, &mut y) };
    x.max(96) as f32 / 96.
}
fn copy(size: (i32, i32)) -> bool {
    arboard::Clipboard::new().and_then(|mut b| b.set_text(words(size))).is_ok()
}
unsafe extern "system" fn overlay_proc(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    unsafe {
        let state = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Overlay;
        if state.is_null() {
            return DefWindowProcW(h, msg, w, l);
        }
        let state = &mut *state;
        match msg {
            WM_ERASEBKGND => return 1,
            WM_SETCURSOR => {
                SetCursor(LoadCursorW(null_mut(), IDC_CROSS));
                return 1;
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                state.paint(dc, shot::monitor_at(state.at), scale_at(state.at));
                EndPaint(h, &ps);
                return 0;
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
                // Signed, because a drag can leave the window on the left.
                let p = POINT {
                    x: state.frozen.area.left + i32::from(l as u16 as i16),
                    y: state.frozen.area.top + i32::from((l >> 16) as u16 as i16),
                };
                let shift = w & SHIFT != 0;
                match msg {
                    WM_LBUTTONDOWN => {
                        state.press(p);
                        SetCapture(h);
                    }
                    WM_LBUTTONUP => {
                        if state.release(p, shift)
                            && let Some(size) = *LAST.lock().unwrap()
                        {
                            state.copied = copy(size);
                        }
                        ReleaseCapture();
                    }
                    _ => state.moved(p, shift),
                }
                InvalidateRect(h, null(), 0);
                return 0;
            }
            WM_RBUTTONUP | WM_CLOSE => {
                state.done = true;
                return 0;
            }
            WM_KEYDOWN | WM_KEYUP => {
                if w as u16 == VK_ESCAPE && msg == WM_KEYDOWN {
                    state.done = true;
                } else if w as u16 == VK_SHIFT && state.from.is_some() {
                    // The line changes at once, also while the mouse rests.
                    state.moved(state.at, msg == WM_KEYDOWN);
                    InvalidateRect(h, null(), 0);
                }
                return 0;
            }
            // Windows may refuse focus to a background app. Escape still works.
            WM_TIMER => {
                if GetForegroundWindow() != h && GetAsyncKeyState(VK_ESCAPE as _) < 0 {
                    state.done = true;
                }
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(h, msg, w, l)
    }
}
/// Blocks its own thread until the ruler is closed.
fn measure(accent: Color32, en: bool) -> Result<(), String> {
    unsafe {
        // Real pixels on every screen, also when the caller did not ask for them.
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let frozen = shot::freeze().map_err(|e| e.to_string())?;
        let a = frozen.area;
        let mut at = POINT::default();
        GetCursorPos(&mut at);
        let mut state = Box::new(Overlay::new(frozen, at, accent, en)?);
        let class = WNDCLASSW {
            lpfnWndProc: Some(overlay_proc),
            hInstance: GetModuleHandleW(null()),
            lpszClassName: windows_sys::w!("QUANTRuler"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.lpszClassName,
            null(),
            WS_POPUP,
            a.left,
            a.top,
            a.right - a.left,
            a.bottom - a.top,
            null_mut(),
            null_mut(),
            class.hInstance,
            null(),
        );
        if window.is_null() {
            return Err("timeout".into());
        }
        SetWindowLongPtrW(window, GWLP_USERDATA, &mut *state as *mut Overlay as isize);
        ShowWindow(window, SW_SHOW);
        SetForegroundWindow(window);
        SetFocus(window);
        SetTimer(window, 1, 40, None);
        let mut msg = MSG::default();
        while !state.done && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(window, GWLP_USERDATA, 0);
        DestroyWindow(window);
        Ok(())
    }
}
/// Hides QUANT, measures and brings it back.
fn start(app: &AppHandle, en: bool) {
    if app.hwnd == 0 || BUSY.swap(true, SeqCst) {
        return;
    }
    let (app, accent) = (app.clone(), green());
    std::thread::spawn(move || {
        app.visible(false);
        std::thread::sleep(Duration::from_millis(220));
        let result = measure(accent, en);
        BUSY.store(false, SeqCst);
        app.visible(true);
        if let Err(e) = result {
            let _ = app.emit("capture-warning", e);
        }
    });
}

#[derive(Default)]
pub struct Panel {
    copied: Option<(i32, i32)>,
}
impl Panel {
    pub fn ui(&mut self, ui: &mut Ui, en: bool, app: &AppHandle) {
        let t = |a, b| tr(en, a, b);
        if layout::primary(ui, t("Měřit na obrazovce", "Measure on the screen")) {
            self.copied = None;
            start(app, en);
        }
        controls::hint(
            ui,
            t(
                "Táhni a uvidíš šířku × výšku v pixelech. Shift drží čáru rovně, kliknutí zkopíruje poslední rozměr, Esc nebo pravé tlačítko pravítko zavře.",
                "Drag to see width × height in pixels. Shift keeps the line straight, a click copies the last size, Esc or right click closes the ruler.",
            ),
        );
        let Some(last) = *LAST.lock().unwrap() else { return };
        let area = ui.allocate_space(vec2(ui.available_width(), 44.)).1;
        ui.painter().text(
            area.left_center(),
            Align2::LEFT_CENTER,
            format!("{} px", words(last)),
            controls::font(if controls::compact(ui) { 20. } else { 26. }, true),
            TEXT,
        );
        if layout::action_cell(ui, t("Zkopírovat", "Copy"), false) && copy(last) {
            self.copied = Some(last);
        }
        if self.copied == Some(last) {
            ui.colored_label(MUTED, t("Zkopírováno", "Copied"));
        }
    }
}
#[cfg(test)]
impl Panel {
    pub fn demo(&mut self) {
        *LAST.lock().unwrap() = Some((1280, 720));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const fn at(x: i32, y: i32) -> POINT {
        POINT { x, y }
    }
    fn pair(p: POINT) -> (i32, i32) {
        (p.x, p.y)
    }
    #[test]
    fn sizes_and_straight_lines() {
        assert_eq!(size(at(10, 10), at(10, 10)), (1, 1));
        assert_eq!(size(at(-1920, 5), at(-1, 1084)), (1920, 1080));
        assert_eq!(size(at(5, 9), at(2, 1)), (4, 9));
        assert_eq!(pair(straight(at(0, 0), at(30, 40), false)), (30, 40));
        assert_eq!(pair(straight(at(0, 0), at(40, -30), true)), (40, 0));
        assert_eq!(pair(straight(at(0, 0), at(-30, 40), true)), (0, 40));
        assert_eq!(pair(straight(at(0, 0), at(30, 30), true)), (30, 0));
        assert!(!dragged(at(0, 0), at(2, 2)) && dragged(at(0, 0), at(0, -3)));
        assert_eq!(words((320, 180)), "320 × 180");
        // A label stays on the screen of the pointer, also left of the main one.
        let screen = RECT { left: -1920, top: 0, right: 0, bottom: 1080 };
        assert_eq!(beside(at(-1000, 500), (100, 30), 14, screen), (-986, 514));
        assert_eq!(beside(at(-5, 1078), (100, 30), 14, screen), (-119, 1034));
        assert_eq!(beside(at(-1919, 0), (3000, 30), 14, screen), (-1920, 14));
    }
    /// A made-up desktop that starts left of the main screen.
    fn desktop(w: i32, h: i32) -> Overlay {
        let area = RECT { left: -200, top: 0, right: w - 200, bottom: h };
        let pixels = (0..h)
            .flat_map(|y| (0..w).flat_map(move |x| [(90 + x % 60) as u8, (60 + y % 50) as u8, 50, 0]))
            .collect();
        Overlay::new(Frozen { area, pixels }, at(0, 0), layout::DEFAULT_ACCENT, true).unwrap()
    }
    #[test]
    fn closing_the_ruler_leaves_no_handles_behind() {
        use windows_sys::Win32::System::Threading::{GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources};
        let round = || unsafe {
            let mut o = desktop(64, 48);
            o.press(at(-190, 5));
            o.moved(at(-150, 30), false);
            // Painted into memory, so nothing appears on the screen.
            let target = CreateCompatibleDC(null_mut());
            o.paint(target, o.frozen.area, 1.);
            DeleteDC(target);
        };
        let count = || unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
        round();
        let before = count();
        for _ in 0..500 {
            round();
        }
        // Other tests of this process draw at the same time.
        assert!(count() < before + 250, "{before} {}", count());
    }
    /// One pixel of the composed frame, in desktop coordinates.
    fn pixel(o: &Overlay, p: POINT) -> u32 {
        unsafe { GetPixel(o.layers[1].0, p.x - o.frozen.area.left, p.y - o.frozen.area.top) }
    }
    #[test]
    fn a_drag_measures_and_a_click_keeps_it() {
        let mut o = desktop(900, 500);
        o.press(at(-100, 100));
        o.moved(at(219, 279), false);
        assert!(!o.release(at(219, 279), false));
        assert_eq!(*LAST.lock().unwrap(), Some((320, 180)));
        o.press(at(5, 5));
        assert!(o.release(at(6, 5), false), "a click asks for a copy");
        assert!(o.line.is_some_and(|(a, b)| size(a, b) == (320, 180)));
        unsafe { o.paint(o.layers[1].0, o.frozen.area, 1.) };
        let ink = o.accent;
        // The edges lie on the first and last measured pixel, nothing outside.
        for p in [at(-100, 100), at(219, 100), at(-100, 279), at(219, 279)] {
            assert_eq!(pixel(&o, p), ink, "{} {}", p.x, p.y);
        }
        assert_ne!(pixel(&o, at(-101, 140)), ink);
        assert_ne!(pixel(&o, at(220, 140)), ink);
        // Shift gives a level line.
        o.press(at(0, 300));
        assert!(!o.release(at(199, 330), true));
        assert_eq!(*LAST.lock().unwrap(), Some((200, 1)));
        if let Ok(path) = std::env::var("QUANT_TEST_RULER") {
            o.press(at(-100, 100));
            o.release(at(219, 279), false);
            o.copied = true;
            unsafe { o.paint(o.layers[1].0, o.frozen.area, 1.) };
            let (dc, _) = o.layers[1];
            image::RgbImage::from_fn(900, 500, |x, y| {
                let c = unsafe { GetPixel(dc, x as i32, y as i32) }.to_le_bytes();
                image::Rgb([c[0], c[1], c[2]])
            })
            .save(path)
            .unwrap();
        }
    }
    /// Opens the real ruler for a moment and drags over it with messages.
    #[test]
    #[ignore = "Covers the real screen for a moment"]
    fn the_overlay_answers_the_mouse() {
        let answer = std::thread::spawn(|| {
            for _ in 0..200 {
                std::thread::sleep(Duration::from_millis(10));
                let window = unsafe { FindWindowW(windows_sys::w!("QUANTRuler"), null()) };
                if !window.is_null() {
                    std::thread::sleep(Duration::from_millis(60));
                    let point = |x: isize, y: isize| y << 16 | x;
                    unsafe {
                        PostMessageW(window, WM_LBUTTONDOWN, 1, point(100, 100));
                        PostMessageW(window, WM_MOUSEMOVE, 1, point(420, 280));
                        PostMessageW(window, WM_LBUTTONUP, 0, point(420, 280));
                        PostMessageW(window, WM_RBUTTONUP, 0, point(420, 280));
                    }
                    return true;
                }
            }
            false
        });
        measure(layout::DEFAULT_ACCENT, true).unwrap();
        assert!(answer.join().unwrap());
        assert_eq!(*LAST.lock().unwrap(), Some((321, 181)));
    }
}

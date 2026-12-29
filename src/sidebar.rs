//! The side bar: a small handle on the edge of the screen. A click or a shortcut
//! opens a list of chosen tools above all windows, also while QUANT is in the tray.
use super::*;
use desktop::{TILE, paint, tile, wide};
use layout::tr;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::HWND,
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        HiDpi::GetDpiForSystem,
        Input::KeyboardAndMouse::{GetAsyncKeyState, ReleaseCapture, SetCapture, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON},
    },
};

/// Asks the thread of the bar to open or close the list.
const TOGGLE: u32 = WM_APP + 1;
const SETTINGS: &str = "sidebar";
/// The last tile. It opens QUANT to pick more tools.
const MORE: &str = "tools";
/// Handle size, and the space around and between tiles, at 100 % scale.
const HANDLE: (i32, i32) = (18, 76);
const GAP: i32 = 6;

/// The bar keeps its own file, as the main window does nothing while it is hidden.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
struct Settings {
    on: bool,
    tools: Vec<String>,
    /// Middle of the handle on the screen. The nearer side edge counts.
    at: Option<[i32; 2]>,
}
impl Default for Settings {
    fn default() -> Self {
        let tools = ["screenshot", "capture", "clipping", "watch", "mixer"];
        Self { on: false, tools: tools.map(str::to_owned).to_vec(), at: None }
    }
}
struct Shared {
    settings: Option<Settings>,
    en: bool,
    thread: u32,
    started: bool,
}
static SHARED: Mutex<Shared> = Mutex::new(Shared { settings: None, en: false, thread: 0, started: false });
impl Shared {
    fn settings(&mut self) -> &mut Settings {
        self.settings.get_or_insert_with(|| {
            let file = fs::read(dir().join(format!("{SETTINGS}.json")));
            file.ok().and_then(|data| serde_json::from_slice(&data).ok()).unwrap_or_default()
        })
    }
}
/// Changes the settings, saves them and shows the result.
fn change(app: &AppHandle, work: impl FnOnce(&mut Settings)) -> Result<()> {
    let mut shared = SHARED.lock().unwrap();
    let settings = shared.settings();
    work(settings);
    let saved = if app.hwnd == 0 { Ok(()) } else { write(SETTINGS, settings) };
    wake(app, &mut shared, false);
    saved
}
fn wake(app: &AppHandle, shared: &mut Shared, toggle: bool) {
    if app.hwnd == 0 {
        return;
    }
    if shared.thread != 0 {
        unsafe { PostThreadMessageW(shared.thread, if toggle { TOGGLE } else { WM_NULL }, 0, 0) };
    } else if (toggle || shared.settings().on) && !shared.started {
        shared.started = true;
        let app = app.clone();
        std::thread::spawn(move || run(app, toggle));
    }
}
pub fn configure(app: &AppHandle, en: bool) {
    let mut shared = SHARED.lock().unwrap();
    shared.en = en;
    wake(app, &mut shared, false);
}
/// The shortcut. It also works while the handle is switched off.
pub fn toggle(app: &AppHandle) {
    wake(app, &mut SHARED.lock().unwrap(), true);
}
pub fn has(id: &str) -> bool {
    SHARED.lock().unwrap().settings().tools.iter().any(|t| t == id)
}
/// Adds or removes a tool. The first added tool also shows the handle.
pub fn set(app: &AppHandle, id: &str, add: bool) -> Result<()> {
    change(app, |s| {
        s.tools.retain(|t| t != id);
        if add {
            s.tools.push(id.into());
            s.on = true;
        }
    })
}
pub fn switch_ui(ui: &mut Ui, app: &AppHandle, en: bool) -> Result<()> {
    let mut on = SHARED.lock().unwrap().settings().on;
    let hint = tr(
        en,
        "Úchyt na kraji obrazovky s tvými nástroji. Přetáhni ho, kam chceš. Nástroj přidáš pravým tlačítkem.",
        "A handle on the edge of the screen with your tools. Drag it anywhere. Right-click a tool to add it.",
    );
    if controls::setting(ui, &mut on, tr(en, "Postranní lišta", "Side bar"), hint, false) {
        return change(app, |s| s.on = on);
    }
    Ok(())
}

/// Display and side for a handle at this point.
fn edge(at: Option<[i32; 2]>, screens: &[RECT]) -> (RECT, bool, i32) {
    let main = screens.iter().find(|r| r.left == 0 && r.top == 0).or(screens.first()).copied().unwrap_or_default();
    let Some([x, y]) = at else { return (main, false, (main.top + main.bottom) / 2) };
    let on = screens.iter().find(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom);
    let r = on.copied().unwrap_or(main);
    (r, x < (r.left + r.right) / 2, y)
}
/// Rows that fit on the display and the columns needed for all tiles.
fn grid(count: usize, height: i32, scale: f32) -> (usize, usize) {
    let step = ((TILE.1 + GAP) as f32 * scale) as i32;
    let rows = ((height * 9 / 10) / step.max(1)).max(1) as usize;
    (count.div_ceil(rows), rows.min(count))
}

/// Draws SVG shapes as premultiplied BGRA pixels.
fn render(shapes: String, (w, h): (i32, i32), scale: f32) -> Option<Vec<u8>> {
    let (width, height) = (w as f32 / scale, h as f32 / scale);
    let xml = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">{shapes}</svg>"#);
    let tree = resvg::usvg::Tree::from_str(&xml, &Default::default()).ok()?;
    let mut map = resvg::tiny_skia::Pixmap::new(w as u32, h as u32)?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut map.as_mut());
    Some(map.data().chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect())
}
struct Bar {
    window: HWND,
    app: AppHandle,
    en: bool,
    settings: Settings,
    scale: f32,
    open: bool,
    hover: Option<usize>,
    /// Mouse and window position when the button went down on the handle.
    from: Option<(POINT, POINT)>,
    moved: bool,
    /// Shape of the list: columns and rows.
    shape: (usize, usize),
}
impl Bar {
    fn create(app: &AppHandle, settings: Settings, en: bool) -> Option<Box<Self>> {
        unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(bar_proc),
                hInstance: GetModuleHandleW(null()),
                hCursor: LoadCursorW(null_mut(), IDC_HAND),
                lpszClassName: windows_sys::w!("QUANTSideBar"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_NOACTIVATE,
                class.lpszClassName, null(), WS_POPUP, 0, 0, 0, 0,
                null_mut(), null_mut(), class.hInstance, null(),
            );
            if window.is_null() {
                return None;
            }
            if !cfg!(test) {
                SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE);
            }
            let mut bar = Box::new(Self {
                window, app: app.clone(), en, settings, scale: GetDpiForSystem() as f32 / 96.,
                open: false, hover: None, from: None, moved: false, shape: (1, 1),
            });
            SetWindowLongPtrW(window, GWLP_USERDATA, &mut *bar as *mut Self as isize);
            Some(bar)
        }
    }
    fn px(&self, n: i32) -> i32 {
        (n as f32 * self.scale) as i32
    }
    fn ids(&self) -> impl Iterator<Item = &str> {
        self.settings.tools.iter().map(String::as_str).chain([MORE])
    }
    fn draw(&mut self) {
        let (screen, left, middle) = edge(self.settings.at, &monitors());
        let image = if self.open { self.list(screen.bottom - screen.top) } else { self.handle(left) };
        let Some((w, h, pixels)) = image else { return };
        let gap = if self.open { self.px(GAP) } else { 0 };
        let x = if left { screen.left + gap } else { screen.right - w - gap };
        let y = (middle - h / 2).clamp(screen.top, (screen.bottom - h).max(screen.top));
        paint(self.window, w, h, &pixels, Some(POINT { x, y }));
        unsafe { ShowWindow(self.window, if self.open || self.settings.on { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
    }
    fn handle(&self, left: bool) -> Option<(i32, i32, Vec<u8>)> {
        let (w, h) = (self.px(HANDLE.0), self.px(HANDLE.1));
        let (from, tip) = if left { (7., 11.) } else { (11., 7.) };
        // The outer half of the pill lies outside the window.
        let start = if left { -9.5 } else { 0.5 };
        let opacity = if self.hover.is_some() { 0.97 } else { 0.7 };
        let shape = format!(
            r##"<rect x="{start}" y=".5" width="27" height="75" rx="9" fill="#151518" fill-opacity="{opacity}" stroke="#fff" stroke-opacity=".2"/><path d="M{from} 32 {tip} 38 {from} 44" fill="none" stroke="#62ebac" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"##
        );
        Some((w, h, render(shape, (w, h), self.scale)?))
    }
    fn list(&mut self, height: i32) -> Option<(i32, i32, Vec<u8>)> {
        let ids: Vec<_> = self.ids().map(str::to_owned).collect();
        self.shape = grid(ids.len(), height, self.scale);
        let (columns, rows) = self.shape;
        let (gap, tw, th) = (self.px(GAP), self.px(TILE.0), self.px(TILE.1));
        let (w, h) = (gap + columns as i32 * (tw + gap), gap + rows as i32 * (th + gap));
        let items = catalog(self.en);
        // One backdrop, so the gaps catch the mouse as well.
        let mut out = render(
            r##"<rect x=".5" y=".5" width="{w}" height="{h}" rx="24" fill="#0b0b0e" fill-opacity=".93" stroke="#fff" stroke-opacity=".14"/>"##
                .replace("{w}", &(w as f32 / self.scale - 1.).to_string())
                .replace("{h}", &(h as f32 / self.scale - 1.).to_string()),
            (w, h),
            self.scale,
        )?;
        for (i, id) in ids.iter().enumerate() {
            let title = match items.iter().find(|v| v["id"] == id.as_str()).and_then(|v| v["title"].as_str()) {
                _ if id == MORE => tr(self.en, "Další…", "More…"),
                Some(title) => title,
                None => continue,
            };
            // The first nine also have a number key.
            let title = if i < 9 { format!("{} · {title}", i + 1) } else { title.into() };
            let Some((_, _, pixels)) = tile(id, &title, self.scale, if self.hover == Some(i) { 1. } else { 0.35 }) else { continue };
            let (x, y) = (gap + (i / rows) as i32 * (tw + gap), gap + (i % rows) as i32 * (th + gap));
            for (row, line) in pixels.chunks_exact(tw as usize * 4).enumerate() {
                let start = (((y + row as i32) * w + x) * 4) as usize;
                for (under, over) in out[start..start + line.len()].chunks_exact_mut(4).zip(line.chunks_exact(4)) {
                    for (u, o) in under.iter_mut().zip(over) {
                        *u = (u32::from(*o) + u32::from(*u) * (255 - u32::from(over[3])) / 255).min(255) as u8;
                    }
                }
            }
        }
        Some((w, h, out))
    }
    /// The tile under a point inside the list.
    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        let (gap, tw, th) = (self.px(GAP), self.px(TILE.0), self.px(TILE.1));
        let along = |n: i32, size: i32, most: usize| {
            let i = usize::try_from((n - gap).div_euclid(size + gap)).ok()?;
            (i < most && (n - gap).rem_euclid(size + gap) < size).then_some(i)
        };
        let i = along(x, tw, self.shape.0)? * self.shape.1 + along(y, th, self.shape.1)?;
        (i <= self.settings.tools.len()).then_some(i)
    }
    fn show(&mut self, open: bool) {
        if self.open == open {
            return;
        }
        (self.open, self.hover) = (open, None);
        unsafe {
            if open {
                // With the focus the number keys work, and a game lets the mouse go.
                SetForegroundWindow(self.window);
                SetTimer(self.window, 1, 40, None);
            } else {
                KillTimer(self.window, 1);
            }
        }
        self.draw();
    }
    fn choose(&mut self, i: usize) {
        let Some(id) = self.ids().nth(i).map(str::to_owned) else { return };
        self.show(false);
        if id == MORE {
            self.app.visible(true);
        } else {
            desktop::act(&self.app, &id);
        }
    }
    fn menu(&mut self, i: usize) {
        let Some(id) = self.settings.tools.get(i).cloned() else { return };
        let label = wide(tr(self.en, "Odebrat z lišty", "Remove from side bar"));
        if desktop::popup_menu(self.window, &[&label]) == 1 {
            self.save(|s| s.tools.retain(|t| *t != id));
        }
    }
    fn save(&self, work: impl FnOnce(&mut Settings)) {
        if let Err(e) = change(&self.app, work) {
            let _ = self.app.emit("capture-warning", e);
        }
    }
}
unsafe extern "system" fn bar_proc(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    unsafe {
        let data = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Bar;
        if data.is_null() {
            return DefWindowProcW(h, msg, w, l);
        }
        let bar = &mut *data;
        let (x, y) = (i32::from(l as i16), i32::from((l >> 16) as i16));
        let mut at = POINT::default();
        GetCursorPos(&mut at);
        match msg {
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as isize,
            WM_KEYDOWN if bar.open => {
                match w as u16 {
                    VK_ESCAPE => bar.show(false),
                    // The number row and the number pad.
                    key @ (0x31..=0x39 | 0x61..=0x69) => bar.choose(usize::from(key & 0x0f) - 1),
                    _ => {}
                }
                return 0;
            }
            WM_TIMER => {
                let mut r = RECT::default();
                GetWindowRect(h, &mut r);
                let inside = at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom;
                let pressed = [VK_LBUTTON, VK_RBUTTON].iter().any(|k| GetAsyncKeyState(i32::from(*k)) < 0);
                if bar.open && !inside && pressed {
                    bar.show(false);
                } else if !inside && bar.hover.take().is_some() {
                    bar.draw();
                }
                if !bar.open && bar.hover.is_none() && bar.from.is_none() {
                    KillTimer(h, 1);
                }
                return 0;
            }
            WM_MOUSEMOVE => {
                if let Some((from, start)) = bar.from {
                    bar.moved |= (at.x - from.x).abs().max((at.y - from.y).abs()) > 4;
                    if bar.moved {
                        SetWindowPos(h, null_mut(), start.x + at.x - from.x, start.y + at.y - from.y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                    return 0;
                }
                let hover = if bar.open { bar.hit(x, y) } else { Some(0) };
                if bar.hover != hover {
                    bar.hover = hover;
                    bar.draw();
                    SetTimer(h, 1, 40, None);
                }
                return 0;
            }
            WM_LBUTTONDOWN if !bar.open => {
                let mut r = RECT::default();
                GetWindowRect(h, &mut r);
                bar.from = Some((at, POINT { x: r.left, y: r.top }));
                bar.moved = false;
                SetCapture(h);
                return 0;
            }
            WM_LBUTTONUP if bar.open => {
                if let Some(i) = bar.hit(x, y) {
                    bar.choose(i);
                }
                return 0;
            }
            WM_LBUTTONUP if bar.from.take().is_some() => {
                ReleaseCapture();
                if bar.moved {
                    bar.settings.at = Some([at.x, at.y]);
                    bar.save(|s| s.at = Some([at.x, at.y]));
                    bar.draw();
                } else {
                    bar.show(true);
                }
                return 0;
            }
            WM_CAPTURECHANGED => bar.from = None,
            WM_RBUTTONUP => {
                if let Some(i) = bar.open.then(|| bar.hit(x, y)).flatten() {
                    bar.menu(i);
                }
                return 0;
            }
            WM_DISPLAYCHANGE => bar.draw(),
            _ => {}
        }
        DefWindowProcW(h, msg, w, l)
    }
}
fn run(app: AppHandle, open: bool) {
    unsafe {
        // Makes the message queue, then other threads may wake this one.
        let mut msg = MSG::default();
        PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
        SetTimer(null_mut(), 0, 3000, None);
        let (settings, en) = {
            let mut shared = SHARED.lock().unwrap();
            shared.thread = GetCurrentThreadId();
            (shared.settings().clone(), shared.en)
        };
        let Some(mut bar) = Bar::create(&app, settings, en) else { return };
        bar.draw();
        bar.show(open);
        while !app.quit.load(SeqCst) && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.hwnd.is_null() && msg.message == TOGGLE {
                let open = !bar.open;
                bar.show(open);
            }
            DispatchMessageW(&msg);
            let (settings, en) = {
                let mut shared = SHARED.lock().unwrap();
                (shared.settings().clone(), shared.en)
            };
            if bar.settings != settings || bar.en != en {
                (bar.settings, bar.en) = (settings, en);
                bar.draw();
            }
        }
        SetWindowLongPtrW(bar.window, GWLP_USERDATA, 0);
        DestroyWindow(bar.window);
    }
}

#[test]
fn the_nearer_edge_is_used() {
    let r = |left, right| RECT { left, top: 0, right, bottom: 1000 };
    let screens = [r(1000, 3000), r(0, 1000)];
    let at = |p| {
        let (screen, left, y) = edge(p, &screens);
        (screen.left, left, y)
    };
    assert_eq!(at(None), (0, false, 500));
    assert_eq!(at(Some([10, 90])), (0, true, 90));
    assert_eq!(at(Some([2900, 90])), (1000, false, 90));
    // The display with the handle is gone.
    assert_eq!(at(Some([9000, 90])), (0, false, 90));
}
#[test]
fn many_tools_use_more_columns() {
    assert_eq!(grid(6, 1080, 1.), (1, 6));
    assert_eq!(grid(12, 1080, 1.), (2, 9));
    assert_eq!(grid(3, 80, 2.), (3, 1));
}
/// Opens the real bar with the shortcut path and picks with a click and a key:
/// `cargo test -- --ignored side_bar_on_screen`.
#[test]
#[ignore = "Shows the side bar on the screen for a moment"]
fn side_bar_on_screen() {
    let (tx, rx) = mpsc::channel();
    let app = AppHandle { tx, ..headless::mock().a };
    let settings = Settings { on: true, tools: ["ocr", "watch", "mixer"].map(str::to_owned).to_vec(), at: None };
    SHARED.lock().unwrap().settings = Some(settings.clone());
    let mut bar = Bar::create(&app, settings, true).unwrap();
    let wait = |ms| {
        let until = Instant::now() + Duration::from_millis(ms);
        let mut msg = MSG::default();
        while Instant::now() < until {
            while unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) } != 0 {
                unsafe { DispatchMessageW(&msg) };
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let opened = || rx.try_iter().filter(|(id, _)| *id == "open-tool").map(|(_, v)| v).collect::<Vec<_>>();
    bar.draw();
    wait(900);
    bar.show(true);
    wait(1100);
    let (x, y) = (bar.px(GAP + 40), bar.px(GAP * 2 + TILE.1 + 40));
    unsafe { SendMessageW(bar.window, WM_LBUTTONUP, 0, ((y << 16) | x) as isize) };
    assert!(!bar.open);
    assert_eq!(opened(), [json!("watch")]);
    bar.show(true);
    unsafe { SendMessageW(bar.window, WM_KEYDOWN, 0x33, 0) };
    assert_eq!(opened(), [json!("mixer")]);
    bar.show(true);
    unsafe { SendMessageW(bar.window, WM_KEYDOWN, VK_ESCAPE as usize, 0) };
    assert!(!bar.open && opened().is_empty());
    unsafe { SetWindowLongPtrW(bar.window, GWLP_USERDATA, 0) };
    unsafe { DestroyWindow(bar.window) };
}

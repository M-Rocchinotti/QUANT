//! Tools on the Windows desktop: shortcut icons and small widgets.
//!
//! An icon is a normal shortcut that starts `QUANT.exe --tool <id>`. A widget is
//! a window of QUANT that belongs to the desktop, below all other windows.
use super::*;
use layout::tr;
use std::{
    collections::BTreeMap,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, SIZE},
    Graphics::Gdi::*,
    System::{
        DataExchange::COPYDATASTRUCT,
        LibraryLoader::GetModuleHandleW,
        Threading::GetCurrentThreadId,
    },
    UI::{
        HiDpi::GetDpiForSystem,
        Input::KeyboardAndMouse::{GetAsyncKeyState, ReleaseCapture, SetCapture, VK_LBUTTON},
    },
};

/// Tells our own message from messages of other programs.
const OPEN: usize = 0x5155_414e;
/// Size of a widget and its icon at 100 % scale.
const TILE: (i32, i32) = (96, 94);

/// A tool that a second launch asked for.
static ASKED: Mutex<Option<String>> = Mutex::new(None);
/// Position of each widget on the screen, in pixels.
pub type Places = BTreeMap<String, [i32; 2]>;
struct Wanted {
    places: Places,
    en: bool,
    /// Thread of the widgets, 0 before the first one.
    thread: u32,
}
static WANTED: Mutex<Wanted> = Mutex::new(Wanted { places: BTreeMap::new(), en: false, thread: 0 });

/// The tool after `--tool` on the command line.
pub fn requested() -> Option<String> {
    let mut args = std::env::args();
    args.find(|a| a == "--tool")?;
    args.next()
}
/// Passes the tool to the QUANT that already runs.
pub fn hand_over(window: HWND, id: &str) {
    let data = COPYDATASTRUCT { dwData: OPEN, cbData: id.len() as u32, lpData: id.as_ptr() as _ };
    unsafe {
        SendMessageTimeoutW(window, WM_COPYDATA, 0, &data as *const _ as LPARAM, SMTO_ABORTIFHUNG, 2000, null_mut());
    }
}
/// Reads the message from `hand_over`. False for messages of other programs.
///
/// # Safety
/// `l` must be the parameter of a WM_COPYDATA message.
pub unsafe fn received(l: LPARAM) -> bool {
    let data = unsafe { &*(l as *const COPYDATASTRUCT) };
    if data.dwData != OPEN || data.lpData.is_null() || data.cbData > 64 {
        return false;
    }
    let bytes = unsafe { std::slice::from_raw_parts(data.lpData.cast::<u8>(), data.cbData as usize) };
    *ASKED.lock().unwrap() = std::str::from_utf8(bytes).ok().map(str::to_owned);
    true
}

fn drawing(id: &str) -> Option<String> {
    static ICONS: std::sync::OnceLock<HashMap<String, String>> = std::sync::OnceLock::new();
    ICONS
        .get_or_init(|| serde_json::from_str(include_str!("../ui/icons.json")).unwrap())
        .get(id)
        .cloned()
}
/// The dark rounded tile with the drawing of a tool. `inner` is the space for the drawing.
fn picture(id: &str, (w, h): (u32, u32), scale: f32, inner: (f32, f32, f32), opacity: f32) -> Option<resvg::tiny_skia::Pixmap> {
    let (width, height) = (w as f32 / scale, h as f32 / scale);
    let (x, y, size) = inner;
    let radius = width * 0.2;
    let xml = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><rect x=".5" y=".5" width="{}" height="{}" rx="{radius}" fill="#151518" fill-opacity="{opacity}" stroke="#fff" stroke-opacity=".12"/><g transform="translate({x} {y}) scale({})" color="#62ebac" fill="none" stroke="#fff" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">{}</g></svg>"##,
        width - 1.,
        height - 1.,
        size / 24.,
        drawing(id)?.replace("currentColor", "#fff"),
    );
    let tree = resvg::usvg::Tree::from_str(&xml, &Default::default()).ok()?;
    let mut map = resvg::tiny_skia::Pixmap::new(w, h)?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut map.as_mut());
    Some(map)
}
/// A Windows icon with all common sizes, each stored as PNG.
fn icon(id: &str) -> Option<Vec<u8>> {
    let sizes = [16u32, 24, 32, 48, 64, 256];
    let mut head = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut body = Vec::new();
    for size in sizes {
        let map = picture(id, (size, size), size as f32 / 48., (10., 10., 28.), 1.)?;
        let pixels = map.pixels().iter().flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        });
        let image = image::RgbaImage::from_raw(size, size, pixels.collect())?;
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).ok()?;
        let png = png.into_inner();
        let start = 6 + 16 * sizes.len() + body.len();
        // 0 stands for 256.
        head.extend([size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
        head.extend((png.len() as u32).to_le_bytes());
        head.extend((start as u32).to_le_bytes());
        body.extend(png);
    }
    head.extend(body);
    Some(head)
}
fn file_name(title: &str) -> String {
    let clean: String = title.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) { '-' } else { c }).collect();
    format!("{}.lnk", clean.trim())
}
/// Puts a shortcut for the tool into the folder and returns the file.
fn shortcut(folder: &Path, icons: &Path, id: &str, title: &str) -> Result<PathBuf> {
    use windows::{
        Win32::{System::Com::*, UI::Shell::*},
        core::{HSTRING, Interface},
    };
    fs::create_dir_all(icons).map_err(err)?;
    let picture = icons.join(format!("{id}.ico"));
    fs::write(&picture, icon(id).ok_or("icon")?).map_err(err)?;
    let link = folder.join(file_name(title));
    let (exe, id, title, target) = (std::env::current_exe().map_err(err)?, id.to_owned(), title.to_owned(), link.clone());
    // The shell wants its own thread, like in system.rs.
    std::thread::spawn(move || unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = (|| -> windows::core::Result<()> {
            let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            shell.SetPath(&HSTRING::from(exe.as_path()))?;
            shell.SetArguments(&HSTRING::from(format!("--tool {id}")))?;
            if let Some(folder) = exe.parent() {
                shell.SetWorkingDirectory(&HSTRING::from(folder))?;
            }
            shell.SetDescription(&HSTRING::from(format!("QUANT · {title}")))?;
            shell.SetIconLocation(&HSTRING::from(picture.as_path()), 0)?;
            shell.cast::<IPersistFile>()?.Save(&HSTRING::from(target.as_path()), true)
        })();
        CoUninitialize();
        result
    })
    .join()
    .map_err(|_| "shell")?
    .map_err(err)?;
    Ok(link)
}

/// Draws a widget: the tile, the icon and the name. Colours are premultiplied BGRA.
fn tile(id: &str, title: &str, scale: f32, opacity: f32) -> Option<(i32, i32, Vec<u8>)> {
    let (w, h) = ((TILE.0 as f32 * scale) as i32, (TILE.1 as f32 * scale) as i32);
    let map = picture(id, (w as u32, h as u32), scale, (33., 12., 30.), opacity)?;
    let mut out: Vec<u8> = map.data().chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
    unsafe {
        // GDI has no transparency. White text on black gives the coverage instead.
        let dc = CreateCompatibleDC(null_mut());
        let mut bits = null_mut();
        let bitmap = shot::dib(dc, w, h, &mut bits);
        if bitmap.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bitmap);
        let font = CreateFontW(
            -(11. * scale) as i32, 0, 0, 0, FW_SEMIBOLD as _, 0, 0, 0,
            DEFAULT_CHARSET as _, 0, 0, ANTIALIASED_QUALITY as _, 0, windows_sys::w!("Segoe UI"),
        );
        let plain = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as _);
        SetTextColor(dc, 0xffffff);
        let side = (5. * scale) as i32;
        let top = (48. * scale) as i32;
        let mut area = RECT { left: side, top, right: w - side, bottom: h - side };
        let mut text = wide(title);
        let flags = DT_CENTER | DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS;
        let mut needed = area;
        let height = DrawTextW(dc, text.as_mut_ptr(), -1, &mut needed, flags | DT_CALCRECT);
        area.top += ((area.bottom - top - height) / 2).max(0);
        DrawTextW(dc, text.as_mut_ptr(), -1, &mut area, flags);
        GdiFlush();
        let mask = std::slice::from_raw_parts(bits.cast::<u8>(), out.len());
        for (p, m) in out.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
            let cover = u32::from(m[1]);
            for v in p {
                *v = (cover + u32::from(*v) * (255 - cover) / 255) as u8;
            }
        }
        SelectObject(dc, plain);
        SelectObject(dc, old);
        DeleteObject(font);
        DeleteObject(bitmap);
        DeleteDC(dc);
    }
    Some((w, h, out))
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
/// The last window behind everything. Its children survive "Show desktop".
fn program_manager() -> HWND {
    unsafe { FindWindowW(windows_sys::w!("Progman"), null()) }
}

struct Widget {
    window: HWND,
    id: String,
    app: AppHandle,
    en: bool,
    /// Mouse and window position when the button went down.
    from: Option<(POINT, POINT)>,
    moved: bool,
    hover: bool,
}
impl Widget {
    fn create(app: &AppHandle, id: &str, at: [i32; 2], en: bool) -> Option<Box<Self>> {
        unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(widget_proc),
                hInstance: GetModuleHandleW(null()),
                hCursor: LoadCursorW(null_mut(), IDC_HAND),
                lpszClassName: windows_sys::w!("QUANTWidget"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE,
                class.lpszClassName, null(), WS_POPUP, at[0], at[1], 0, 0,
                program_manager(), null_mut(), class.hInstance, null(),
            );
            if window.is_null() {
                return None;
            }
            let mut widget = Box::new(Self {
                window, id: id.into(), app: app.clone(), en, from: None, moved: false, hover: false,
            });
            widget.draw();
            SetWindowLongPtrW(window, GWLP_USERDATA, &mut *widget as *mut Self as isize);
            ShowWindow(window, SW_SHOWNOACTIVATE);
            Some(widget)
        }
    }
    fn draw(&self) {
        let scale = unsafe { GetDpiForSystem() } as f32 / 96.;
        let items = catalog(self.en);
        let title = items.iter().find(|v| v["id"] == self.id.as_str()).and_then(|v| v["title"].as_str());
        let Some((w, h, pixels)) = tile(&self.id, title.unwrap_or_default(), scale, if self.hover { 0.97 } else { 0.78 }) else {
            return;
        };
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let mut bits = null_mut();
            let bitmap = shot::dib(dc, w, h, &mut bits);
            if !bitmap.is_null() {
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast(), pixels.len());
                let old = SelectObject(dc, bitmap);
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let (size, start) = (SIZE { cx: w, cy: h }, POINT { x: 0, y: 0 });
                UpdateLayeredWindow(self.window, null_mut(), null(), &size, dc, &start, 0, &blend, ULW_ALPHA);
                SelectObject(dc, old);
                DeleteObject(bitmap);
            }
            DeleteDC(dc);
        }
    }
    fn place(&self) -> POINT {
        let mut r = RECT::default();
        unsafe { GetWindowRect(self.window, &mut r) };
        POINT { x: r.left, y: r.top }
    }
    /// Recording, clips and screenshots act at once. Other tools open.
    fn act(&self) {
        let action = match self.id.as_str() {
            "capture" => "record",
            "clipping" => "clip",
            "screenshot" => return shot::start(&self.app, shot::Mode::Pick, false),
            _ => return self.open(),
        };
        let app = self.app.clone();
        std::thread::spawn(move || {
            if let Err(e) = capture::dispatch(&app, action) {
                let _ = app.emit("capture-warning", e);
                app.visible(true);
            }
        });
    }
    fn open(&self) {
        let _ = self.app.emit("open-tool", &self.id);
        self.app.visible(true);
    }
    fn menu(&self) {
        unsafe {
            let menu = CreatePopupMenu();
            for (key, label) in [(1, tr(self.en, "Otevřít", "Open")), (2, tr(self.en, "Odebrat z plochy", "Remove from desktop"))] {
                AppendMenuW(menu, MF_STRING, key, wide(label).as_ptr());
            }
            let mut at = POINT::default();
            GetCursorPos(&mut at);
            // Without this the menu stays open after a click elsewhere.
            SetForegroundWindow(self.window);
            let key = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, 0, self.window, null());
            DestroyMenu(menu);
            match key {
                1 => self.open(),
                2 => {
                    let _ = self.app.emit("widget", json!([self.id, null]));
                }
                _ => {}
            }
        }
    }
}
unsafe extern "system" fn widget_proc(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    unsafe {
        let data = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Widget;
        if data.is_null() {
            return DefWindowProcW(h, msg, w, l);
        }
        let widget = &mut *data;
        match msg {
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as isize,
            // Clicks and other windows never lift a widget above programs.
            WM_WINDOWPOSCHANGING => (*(l as *mut WINDOWPOS)).hwndInsertAfter = HWND_BOTTOM,
            WM_LBUTTONDOWN => {
                let mut at = POINT::default();
                GetCursorPos(&mut at);
                widget.from = Some((at, widget.place()));
                widget.moved = false;
                SetCapture(h);
                return 0;
            }
            WM_MOUSEMOVE => {
                if !widget.hover {
                    widget.hover = true;
                    widget.draw();
                    SetTimer(h, 1, 120, None);
                }
                if let Some((from, start)) = widget.from {
                    let mut at = POINT::default();
                    GetCursorPos(&mut at);
                    let (x, y) = (at.x - from.x, at.y - from.y);
                    widget.moved |= x.abs().max(y.abs()) > 4;
                    if widget.moved {
                        SetWindowPos(h, null_mut(), start.x + x, start.y + y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
                    }
                }
                return 0;
            }
            // The mouse left when it is over another window.
            WM_TIMER => {
                let mut at = POINT::default();
                GetCursorPos(&mut at);
                if widget.from.is_none() && WindowFromPoint(at) != h {
                    KillTimer(h, 1);
                    widget.hover = false;
                    widget.draw();
                }
                return 0;
            }
            WM_LBUTTONUP if widget.from.take().is_some() => {
                ReleaseCapture();
                if widget.moved {
                    let at = widget.place();
                    let _ = widget.app.emit("widget", json!([widget.id, [at.x, at.y]]));
                } else {
                    widget.act();
                }
                return 0;
            }
            WM_CAPTURECHANGED => widget.from = None,
            WM_RBUTTONUP => {
                widget.menu();
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(h, msg, w, l)
    }
}
/// Keeps the widgets on the screen the same as in the settings.
fn run(app: AppHandle) {
    unsafe {
        // Makes the message queue, then other threads may wake this one.
        let mut msg = MSG::default();
        PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
        WANTED.lock().unwrap().thread = GetCurrentThreadId();
        // Explorer destroys the widgets when it restarts. This brings them back.
        SetTimer(null_mut(), 0, 3000, None);
        let mut list: Vec<Box<Widget>> = Vec::new();
        while !app.quit.load(SeqCst) {
            let (places, en) = {
                let wanted = WANTED.lock().unwrap();
                (wanted.places.clone(), wanted.en)
            };
            list.retain(|w| {
                let keep = places.contains_key(&w.id) && w.en == en && IsWindow(w.window) != 0;
                if !keep {
                    SetWindowLongPtrW(w.window, GWLP_USERDATA, 0);
                    DestroyWindow(w.window);
                }
                keep
            });
            for (id, at) in &places {
                if !list.iter().any(|w| w.id == *id) {
                    list.extend(Widget::create(&app, id, visible(*at), en));
                }
            }
            if GetMessageW(&mut msg, null_mut(), 0, 0) <= 0 {
                break;
            }
            DispatchMessageW(&msg);
        }
        for w in list {
            SetWindowLongPtrW(w.window, GWLP_USERDATA, 0);
            DestroyWindow(w.window);
        }
    }
}
/// A position on a display that is gone moves to the first one.
fn visible(at: [i32; 2]) -> [i32; 2] {
    let screens = monitors();
    let on = |r: &RECT| at[0] + 40 > r.left && at[0] + 40 < r.right && at[1] + 40 > r.top && at[1] + 40 < r.bottom;
    match screens.first() {
        Some(first) if !screens.iter().any(on) => [first.left + 40, first.top + 40],
        _ => at,
    }
}
pub fn configure(app: &AppHandle, places: &Places, en: bool) {
    if app.hwnd == 0 {
        return;
    }
    let mut wanted = WANTED.lock().unwrap();
    let first = wanted.places.is_empty() && wanted.thread == 0;
    if wanted.places == *places && wanted.en == en {
        return;
    }
    (wanted.places, wanted.en) = (places.clone(), en);
    if wanted.thread != 0 {
        unsafe { PostThreadMessageW(wanted.thread, WM_NULL, 0, 0) };
    } else if first && !places.is_empty() {
        let app = app.clone();
        std::thread::spawn(move || run(app));
    }
}

/// A tool card that is being dragged out of the window.
#[derive(Default)]
pub struct Drag(Option<usize>);
impl App {
    pub fn open_requested(&mut self) {
        let asked = ASKED.lock().unwrap().take();
        if let Some(id) = asked {
            self.open_id(&id);
        }
    }
    pub fn open_id(&mut self, id: &str) {
        if let Some(i) = self.items.iter().position(|v| v["id"] == id) {
            self.open_tool(i);
        }
    }
    /// `[id, position]` from a widget. No position removes it.
    pub fn widget_event(&mut self, v: V) {
        let id = v[0].as_str().unwrap_or_default().to_owned();
        match serde_json::from_value::<[i32; 2]>(v[1].clone()) {
            Ok(at) => self.p.widgets.insert(id, at),
            Err(_) => self.p.widgets.remove(&id),
        };
        self.persist();
    }
    fn title(&self, i: usize) -> String {
        self.items[i]["title"].as_str().unwrap_or_default().into()
    }
    fn add_icon(&mut self, i: usize) {
        let id = self.items[i]["id"].as_str().unwrap_or_default();
        match shortcut(&user_folder(true), &dir().join("icons"), id, &self.title(i)) {
            Ok(_) => self.success(tr(self.p.en, "Ikona je na ploše", "Icon added to the desktop")),
            Err(e) => self.notice = record::message(self.p.en, &e),
        }
    }
    fn add_widget(&mut self, i: usize, at: Option<POINT>) {
        let id = self.items[i]["id"].as_str().unwrap_or_default().to_owned();
        let at = at.map_or_else(
            || {
                // One below the other along the right edge.
                let r = monitors().first().copied().unwrap_or_default();
                let row = self.p.widgets.len() as i32 % 7;
                [r.right - 140, r.top + 40 + row * 130]
            },
            |p| [p.x - TILE.0 / 2, p.y - TILE.1 / 2],
        );
        self.p.widgets.insert(id, at);
        // Without QUANT there is no widget after a restart.
        if !self.auto && self.a.hwnd != 0 {
            self.auto = true;
            self.save_startup();
            if self.notice.is_empty() {
                self.notice = tr(
                    self.p.en,
                    "QUANT se teď spouští s Windows, aby widget zůstal i po restartu. Změníš to v Nastavení.",
                    "QUANT now starts with Windows, so the widget is there after a restart. Change it in Settings.",
                )
                .into();
            }
        }
    }
    pub fn desktop_menu(&mut self, ui: &mut Ui, i: usize) {
        let en = self.p.en;
        let id = self.items[i]["id"].as_str().unwrap_or_default().to_owned();
        if ui.button(tr(en, "Ikona na plochu", "Add desktop icon")).clicked() {
            self.add_icon(i);
            ui.close_menu();
        }
        let shown = self.p.widgets.contains_key(&id);
        let label = if shown {
            tr(en, "Odebrat widget z plochy", "Remove desktop widget")
        } else {
            tr(en, "Widget na plochu", "Add desktop widget")
        };
        if ui.button(label).clicked() {
            if shown {
                self.p.widgets.remove(&id);
            } else {
                self.add_widget(i, None);
            }
            ui.close_menu();
        }
    }
    /// Remembers a pressed card. The mouse may leave the window with it.
    pub fn hold_card(&mut self, i: usize) {
        self.drag = Drag(Some(i));
    }
    /// A card that is released over the desktop becomes a widget there.
    pub fn drop_card(&mut self, ctx: &Context) {
        let Some(i) = self.drag.0 else { return };
        ctx.request_repaint_after(Duration::from_millis(30));
        if self.a.hwnd == 0 || unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } < 0 {
            return;
        }
        self.drag = Drag(None);
        let mut at = POINT::default();
        let mut name = [0u16; 64];
        unsafe {
            GetCursorPos(&mut at);
            GetClassNameW(WindowFromPoint(at), name.as_mut_ptr(), 64);
        }
        if on_desktop(&String::from_utf16_lossy(&name)) {
            self.add_widget(i, Some(at));
        }
    }
}
fn on_desktop(class: &str) -> bool {
    matches!(class.trim_end_matches('\0'), "Progman" | "WorkerW" | "SHELLDLL_DefView" | "SysListView32")
}

#[test]
fn shortcut_opens_the_tool() {
    use windows::{Win32::{System::Com::*, UI::Shell::*}, core::{HSTRING, Interface}};
    let dir = tempfile::tempdir().unwrap();
    let link = shortcut(dir.path(), &dir.path().join("icons"), "screenshot", "Audio/Video: č?").unwrap();
    assert_eq!(link.file_name().unwrap(), "Audio-Video- č-.lnk");
    let picture = fs::read(dir.path().join("icons/screenshot.ico")).unwrap();
    assert_eq!(&picture[..6], [0, 0, 1, 0, 6, 0]);
    std::thread::spawn(move || unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).unwrap();
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
        shell.cast::<IPersistFile>().unwrap().Load(&HSTRING::from(link.as_path()), STGM_READ).unwrap();
        let mut text = [0u16; 260];
        shell.GetArguments(&mut text).unwrap();
        assert!(String::from_utf16_lossy(&text).starts_with("--tool screenshot\0"));
    })
    .join()
    .unwrap();
}
#[test]
fn every_tool_has_a_picture() {
    for item in catalog(true) {
        let id = item["id"].as_str().unwrap();
        let (w, h, mut pixels) = tile(id, item["title"].as_str().unwrap(), 1.5, 0.8).expect(id);
        if let Some(folder) = std::env::var_os("QUANT_TILES") {
            pixels.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
            let image = image::RgbaImage::from_raw(w as u32, h as u32, pixels).unwrap();
            image.save(PathBuf::from(folder).join(format!("{id}.png"))).unwrap();
        }
    }
}
#[test]
fn only_our_messages_open_tools() {
    let id = "ocr";
    let mut data = COPYDATASTRUCT { dwData: 1, cbData: 3, lpData: id.as_ptr() as _ };
    assert!(!unsafe { received(&data as *const _ as LPARAM) });
    data.dwData = OPEN;
    assert!(unsafe { received(&data as *const _ as LPARAM) });
    assert_eq!(ASKED.lock().unwrap().take().as_deref(), Some("ocr"));
}
/// Shows widgets on the real desktop: `QUANT_WIDGETS=5 cargo test -- --ignored widgets_on_desktop`.
#[test]
#[ignore]
fn widgets_on_desktop() {
    let Some(seconds) = std::env::var("QUANT_WIDGETS").ok().and_then(|v| v.parse().ok()) else { return };
    let app = headless::mock().a;
    let mut list: Vec<_> = ["capture", "clipping", "ytvideo", "convert", "screenshot"].iter().enumerate()
        .map(|(i, id)| Widget::create(&app, id, [60 + 104 * i as i32, 60], true).unwrap()).collect();
    list[1].hover = true;
    list[1].draw();
    let since = Instant::now();
    let mut msg = MSG::default();
    while since.elapsed() < Duration::from_secs(seconds) {
        while unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) } != 0 {
            unsafe { DispatchMessageW(&msg) };
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    for w in &list {
        // Owned by the desktop, so always behind programs but above the wallpaper.
        assert_eq!(unsafe { GetWindow(w.window, GW_OWNER) }, program_manager());
        unsafe { SetWindowLongPtrW(w.window, GWLP_USERDATA, 0) };
        unsafe { DestroyWindow(w.window) };
    }
}

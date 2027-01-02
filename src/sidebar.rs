//! The side bar: a small handle on the edge of the screen. A click or a shortcut
//! opens a small grid of chosen tools above all windows, also while QUANT is in the tray.
//! On request the tools stay visible all the time, as a strip or in the middle as a grid.
use super::*;
use design::{Design, Tiles};
use desktop::{drawing, main_display, paint, scale_at, write_on};
use layout::tr;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Gdi::{DT_SINGLELINE, DT_WORDBREAK, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, ReleaseCapture, SetCapture, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON},
    },
};

pub mod design;

/// Asks the thread of the bar to open or close the list.
const TOGGLE: u32 = WM_APP + 1;
const SETTINGS: &str = "sidebar";
/// The last tile. It opens QUANT to pick more tools.
const MORE: &str = "tools";
/// Handle size at 100 % scale.
const HANDLE: (i32, i32) = (14, 84);
/// Space between the open bar and the edge of the screen.
const MARGIN: i32 = 6;
/// A drop this close to an edge sticks to it.
const SNAP: i32 = 60;

/// Edge of the screen that holds the bar.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Side {
    Left,
    Right,
    Top,
    Bottom,
}
/// The fixed places in the settings. They also fit after a change of the resolution.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
enum Spot {
    TopLeft,
    Top,
    TopRight,
    Left,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}
impl Spot {
    const ALL: [(Self, &str, &str); 8] = [
        (Self::TopLeft, "Nahoře vlevo", "Top left"),
        (Self::Top, "Nahoře uprostřed", "Top middle"),
        (Self::TopRight, "Nahoře vpravo", "Top right"),
        (Self::Left, "Vlevo", "Left"),
        (Self::Right, "Vpravo", "Right"),
        (Self::BottomLeft, "Dole vlevo", "Bottom left"),
        (Self::Bottom, "Dole uprostřed", "Bottom middle"),
        (Self::BottomRight, "Dole vpravo", "Bottom right"),
    ];
    fn side(self) -> Side {
        match self {
            Self::Left => Side::Left,
            Self::Right => Side::Right,
            Self::TopLeft | Self::Top | Self::TopRight => Side::Top,
            _ => Side::Bottom,
        }
    }
    fn point(self, r: RECT) -> [i32; 2] {
        let x = match self {
            Self::TopLeft | Self::Left | Self::BottomLeft => r.left,
            Self::Top | Self::Bottom => (r.left + r.right) / 2,
            _ => r.right,
        };
        let y = match self.side() {
            Side::Top => r.top,
            Side::Bottom => r.bottom,
            _ => (r.top + r.bottom) / 2,
        };
        [x, y]
    }
}

/// How the squares are arranged, in the open list and when they are always visible.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
enum Form {
    /// One line along the edge of the screen.
    Line,
    Row,
    Column,
    Grid,
}
impl Form {
    const ALL: [(Self, &str, &str); 4] = [
        (Self::Line, "V řadě podél kraje", "In a line along the edge"),
        (Self::Row, "Vedle sebe", "Side by side"),
        (Self::Column, "Pod sebou", "Below each other"),
        (Self::Grid, "Mřížka", "Grid"),
    ];
}

/// The bar keeps its own file, as the main window does nothing while it is hidden.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
struct Settings {
    on: bool,
    tools: Vec<String>,
    /// Where the mouse dropped the bar. With a fixed place only its display counts.
    at: Option<[i32; 2]>,
    spot: Option<Spot>,
    /// The tools stay visible, without a handle.
    always: bool,
    form: Form,
    /// Squares next to each other in the grid. A very long list gets more.
    columns: usize,
    design: Design,
    /// The last design with own values.
    own: Option<Design>,
}
impl Default for Settings {
    fn default() -> Self {
        let tools = [
            "screenshot", "capture", "clipping", "ocr", "translate", "finder", "mixer", "microphone", "watch",
            "clicker", "clipboard",
        ];
        Self { on: false, tools: tools.map(str::to_owned).to_vec(), at: None, spot: None, always: false, form: Form::Line, columns: 3, design: Design::default(), own: None }
    }
}
struct Shared {
    settings: Option<Settings>,
    en: bool,
    thread: u32,
    started: bool,
    /// The file is older than the settings, as the mouse still moves a slider.
    unsaved: bool,
    /// Shown instead of the saved design while the user picks a colour.
    preview: Option<Design>,
}
static SHARED: Mutex<Shared> = Mutex::new(Shared { settings: None, en: false, thread: 0, started: false, unsaved: false, preview: None });
impl Shared {
    fn settings(&mut self) -> &mut Settings {
        self.settings.get_or_insert_with(|| {
            let mut settings = load(&dir());
            settings.design = settings.design.safe();
            settings.own = settings.own.map(Design::safe);
            settings
        })
    }
}
fn load(folder: &Path) -> Settings {
    // From main.rs: keeps every value that still reads and a copy of a damaged file.
    super::read_file(&folder.join(format!("{SETTINGS}.json")))
}
/// Changes the settings, saves them and shows the result.
fn change(app: &AppHandle, work: impl FnOnce(&mut Settings)) -> Result<()> {
    let mut shared = SHARED.lock().unwrap();
    let settings = shared.settings();
    work(settings);
    let saved = if app.hwnd == 0 { Ok(()) } else { write(SETTINGS, settings) };
    shared.unsaved = false;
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
pub fn redraw(app: &AppHandle) {
    wake(app, &mut SHARED.lock().unwrap(), false);
}
/// The shortcut. It also works while the handle is switched off. Tools that are
/// always visible hide with it and come back.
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
    let now = SHARED.lock().unwrap().settings().clone();
    let mut on = now.on;
    let hint = tr(
        en,
        "Úchyt na kraji obrazovky s tvými nástroji. Přetáhni ho, kam chceš. Nástroj přidáš pravým tlačítkem.",
        "A handle on the edge of the screen with your tools. Drag it anywhere. Right-click a tool to add it.",
    );
    if controls::setting(ui, &mut on, tr(en, "Postranní lišta", "Side bar"), hint, false) {
        return change(app, |s| s.on = on);
    }
    if !on {
        return Ok(());
    }
    let mut always = now.always;
    let hint = tr(
        en,
        "Nástroje zůstanou na obrazovce a nesbalí se do úchytu. Zkratka lišty je schová a zase ukáže.",
        "The tools stay on the screen and do not fold into the handle. The shortcut of the bar hides and shows them.",
    );
    if controls::setting(ui, &mut always, tr(en, "Vždy viditelná", "Always visible"), hint, false) {
        return change(app, |s| s.always = always);
    }
    let name = |s: Spot| format!("{s:?}");
    let mut choices: Vec<_> = Spot::ALL.map(|(s, cs, english)| (name(s), tr(en, cs, english).to_owned())).to_vec();
    // Without a choice the bar is on the right.
    let mut picked = match (now.spot, now.at) {
        (Some(spot), _) => name(spot),
        (None, None) => name(Spot::Right),
        _ => {
            choices.push((String::new(), tr(en, "Vlastní (přetažená)", "Custom (dragged)").into()));
            String::new()
        }
    };
    let before = picked.clone();
    controls::dropdown(ui, "side-bar-place", tr(en, "Umístění lišty", "Place of the bar"), &mut picked, &choices);
    if picked != before {
        let spot = Spot::ALL.iter().map(|s| s.0).find(|s| name(*s) == picked);
        return change(app, |s| s.spot = spot);
    }
    let mut picked = format!("{:?}", now.form);
    let choices = Form::ALL.map(|(f, cs, english)| (format!("{f:?}"), tr(en, cs, english).to_owned()));
    controls::dropdown(ui, "side-bar-form", tr(en, "Uspořádání nástrojů", "Arrangement of the tools"), &mut picked, &choices);
    let form = Form::ALL.iter().map(|f| f.0).find(|f| format!("{f:?}") == picked).unwrap_or(now.form);
    if form != now.form {
        return change(app, |s| s.form = form);
    }
    let mut columns = now.columns;
    if form == Form::Grid {
        controls::number(ui, tr(en, "Nástrojů vedle sebe", "Tools next to each other"), &mut columns, 2, 12);
    }
    let (mut design, mut own) = (now.design.clone(), now.own.clone());
    if let Some(shown) = design::settings_ui(ui, en, &mut design, &mut own) {
        let mut shared = SHARED.lock().unwrap();
        if shared.preview.as_ref() != Some(&shown) {
            shared.preview = Some(shown);
            wake(app, &mut shared, false);
        }
    }
    if (&design, &own, columns) != (&now.design, &now.own, now.columns) {
        // The bar follows at once. The file waits until the mouse lets a slider go.
        let mut shared = SHARED.lock().unwrap();
        let settings = shared.settings();
        (settings.design, settings.own, settings.columns) = (design, own, columns);
        shared.unsaved = true;
        wake(app, &mut shared, false);
    }
    let waiting = SHARED.lock().unwrap().unsaved;
    if waiting && !ui.input(|i| i.pointer.any_down()) {
        return change(app, |_| {});
    }
    Ok(())
}

/// The bar has its saved design again when no colour is being picked.
pub fn end_preview(app: &AppHandle) {
    let mut shared = SHARED.lock().unwrap();
    if shared.preview.take().is_some() {
        wake(app, &mut shared, false);
    }
}

/// The display with this point, or the main one.
fn display(at: Option<[i32; 2]>, screens: &[RECT]) -> RECT {
    let on = |r: &&RECT| at.is_some_and(|[x, y]| x >= r.left && x < r.right && y >= r.top && y < r.bottom);
    screens.iter().find(on).copied().unwrap_or(main_display(screens))
}
/// A display without its taskbar.
fn work_area(r: RECT) -> RECT {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let middle = POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 };
    let known = unsafe { GetMonitorInfoW(MonitorFromPoint(middle, MONITOR_DEFAULTTONEAREST), &mut info) } != 0;
    if known { info.rcWork } else { r }
}
/// The nearest edge and how far away it is.
fn nearest([x, y]: [i32; 2], r: RECT) -> (Side, i32) {
    let all = [(Side::Left, x - r.left), (Side::Right, r.right - x), (Side::Top, y - r.top), (Side::Bottom, r.bottom - y)];
    all.into_iter().min_by_key(|s| s.1).unwrap()
}
/// Edge and middle of the bar in an area. Without an edge it floats in the open.
fn home(s: &Settings, area: RECT, snap: i32) -> (Option<Side>, [i32; 2]) {
    if let Some(spot) = s.spot {
        return (Some(spot.side()), spot.point(area));
    }
    let Some(at) = s.at else { return (Some(Side::Right), Spot::Right.point(area)) };
    let (side, distance) = nearest(at, area);
    let side = if distance <= snap {
        Some(side)
    } else if s.on && s.always {
        None
    } else {
        // A handle never floats. Older settings also meant the nearer one of these two.
        Some(if at[0] < (area.left + area.right) / 2 { Side::Left } else { Side::Right })
    };
    (side, at)
}
/// Top left corner of a window on its edge and inside the area.
fn corner(side: Option<Side>, [x, y]: [i32; 2], r: RECT, (w, h): (i32, i32), gap: i32) -> POINT {
    let inside = |middle: i32, size: i32, from: i32, to: i32| (middle - size / 2).min(to - size - gap).max(from + gap);
    let (left, top) = (r.left + gap, r.top + gap);
    let (right, bottom) = (r.right - w - gap, r.bottom - h - gap);
    POINT {
        x: match side {
            Some(Side::Left) => left,
            Some(Side::Right) => right,
            _ => inside(x, w, r.left, r.right),
        },
        y: match side {
            Some(Side::Top) => top,
            Some(Side::Bottom) => bottom,
            _ => inside(y, h, r.top, r.bottom),
        },
    }
}
/// Columns and rows of the squares on an edge, or in the open without one. A line
/// wraps when it is longer than the display.
fn arrange(count: usize, side: Option<Side>, area: RECT, scale: f32, s: &Settings) -> (usize, usize) {
    let design = &s.design;
    let fit = |length: i32, extra: i32, step: i32| {
        ((length * 9 / 10 - (extra as f32 * scale) as i32) / ((step as f32 * scale) as i32).max(1)).max(1) as usize
    };
    let high = fit(area.bottom - area.top, design.pad + design.foot(), design.tall + design.down);
    let wide = fit(area.right - area.left, 2 * design.pad, design.wide + design.across);
    let column = match s.form {
        Form::Line => matches!(side, Some(Side::Left | Side::Right)),
        form => form == Form::Column,
    };
    let columns = if s.form == Form::Grid {
        count.div_ceil(high).max(s.columns.clamp(1, wide).min(count))
    } else if column {
        count.div_ceil(high)
    } else {
        count.div_ceil(count.div_ceil(wide))
    };
    (columns, count.div_ceil(columns))
}
/// Draws SVG shapes as premultiplied BGRA pixels.
fn render(shapes: String, (w, h): (i32, i32), scale: f32) -> Option<Vec<u8>> {
    let (width, height) = (w as f32 / scale, h as f32 / scale);
    let xml = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">{shapes}</svg>"#);
    let tree = resvg::usvg::Tree::from_str(&xml, &Default::default()).ok()?;
    let mut map = resvg::tiny_skia::Pixmap::new(w as u32, h as u32)?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut map.as_mut());
    Some(bgra(&map))
}
fn bgra(map: &resvg::tiny_skia::Pixmap) -> Vec<u8> {
    map.data().chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect()
}
/// Whether a mouse button is down anywhere on the screen.
fn mouse_down() -> bool {
    [VK_LBUTTON, VK_RBUTTON].iter().any(|k| unsafe { GetAsyncKeyState(i32::from(*k)) } < 0)
}
/// Whether a button went down since the last look. Also notes when it is up again.
fn new_click(held: &mut bool, down: bool) -> bool {
    !std::mem::replace(held, down) && down
}
/// Lays premultiplied pixels over others.
fn over(out: &mut [u8], top: &[u8]) {
    for (under, over) in out.chunks_exact_mut(4).zip(top.chunks_exact(4)) {
        for (u, o) in under.iter_mut().zip(over) {
            *u = (u32::from(*o) + u32::from(*u) * (255 - u32::from(over[3])) / 255).min(255) as u8;
        }
    }
}
struct Bar {
    window: HWND,
    app: AppHandle,
    en: bool,
    settings: Settings,
    scale: f32,
    open: bool,
    /// The shortcut put the tools away that are always visible.
    hidden: bool,
    /// Version of the own pictures in `plain`.
    pictures: u32,
    hover: Option<usize>,
    /// Mouse and window position when the button went down on the bar.
    from: Option<(POINT, POINT)>,
    moved: bool,
    /// Shape of the list: columns and rows.
    shape: (usize, usize),
    /// The open list without a marked tile, so a moving mouse redraws only one tile.
    plain: Option<(i32, i32, Vec<u8>)>,
    /// The tile under the mouse when the button went down.
    pressed: Option<usize>,
    /// A mouse button was down at the last look, so it is no new click.
    held: bool,
    /// The window that had the focus before the list opened.
    before: HWND,
}
/// Measures of the open list in pixels.
#[derive(Clone, Copy)]
struct Sizes {
    pad: i32,
    wide: i32,
    tall: i32,
    across: i32,
    down: i32,
}
impl Sizes {
    /// Top left corner of the tile in this column and row.
    fn at(self, column: usize, row: usize) -> (i32, i32) {
        (self.pad + column as i32 * (self.wide + self.across), self.pad + row as i32 * (self.tall + self.down))
    }
}
impl Bar {
    fn create(app: &AppHandle, settings: Settings, en: bool) -> Option<Box<Self>> {
        unsafe {
            let class = WNDCLASSW {
                // The second press of a double click on the handle must not pick a tool.
                style: CS_DBLCLKS,
                lpfnWndProc: Some(bar_proc),
                hInstance: GetModuleHandleW(null()),
                hCursor: LoadCursorW(null_mut(), IDC_HAND),
                lpszClassName: windows_sys::w!("QUANTSideBar"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class.lpszClassName, null(), WS_POPUP, 0, 0, 0, 0,
                null_mut(), null_mut(), class.hInstance, null(),
            );
            if window.is_null() {
                return None;
            }
            desktop::hide_and_layer(window);
            let mut bar = Box::new(Self {
                window, app: app.clone(), en, settings, scale: 1.,
                open: false, hidden: false, pictures: own_pictures::version(), hover: None, from: None, moved: false, shape: (1, 1),
                plain: None, pressed: None, held: false, before: null_mut(),
            });
            SetWindowLongPtrW(window, GWLP_USERDATA, &mut *bar as *mut Self as isize);
            Some(bar)
        }
    }
    fn px(&self, n: i32) -> i32 {
        (n as f32 * self.scale) as i32
    }
    /// Tiles and the spaces between them, in pixels.
    fn sizes(&self) -> Sizes {
        let design = &self.settings.design;
        let px = |n| self.px(n);
        Sizes { pad: px(design.pad), wide: px(design.wide), tall: px(design.tall), across: px(design.across), down: px(design.down) }
    }
    fn ids(&self) -> impl Iterator<Item = &str> {
        self.settings.tools.iter().map(String::as_str).chain([MORE])
    }
    /// The tools are always visible instead of a handle.
    fn pinned(&self) -> bool {
        self.settings.on && self.settings.always
    }
    /// The window shows the tools now, and not the handle.
    fn listed(&self) -> bool {
        self.open || self.pinned()
    }
    fn draw(&mut self) {
        // The mouse holds the bar. It gets its place when it is released.
        if self.from.is_some() && self.moved {
            return;
        }
        let area = work_area(display(self.settings.at, &monitors()));
        let scale = scale_at(POINT { x: (area.left + area.right) / 2, y: (area.top + area.bottom) / 2 });
        if self.scale != scale {
            (self.scale, self.plain) = (scale, None);
        }
        let (side, at) = home(&self.settings, area, self.px(SNAP));
        let image = if self.listed() { self.list(side, area) } else { self.handle(side.unwrap_or(Side::Right)) };
        let Some((w, h, pixels)) = image else { return };
        let gap = if self.listed() { self.px(MARGIN) } else { 0 };
        paint(self.window, w, h, &pixels, Some(corner(side, at, area, (w, h), gap)));
        let shown = self.open || self.settings.on && !(self.settings.always && self.hidden);
        unsafe { ShowWindow(self.window, if shown { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
    }
    fn handle(&self, side: Side) -> Option<(i32, i32, Vec<u8>)> {
        let first = matches!(side, Side::Left | Side::Top);
        let flat = matches!(side, Side::Top | Side::Bottom);
        let (w, h) = (self.px(HANDLE.0), self.px(HANDLE.1));
        let shape = self.settings.design.handle(first, self.hover.is_some());
        if flat {
            // The same pill on its side.
            let turned = format!(r#"<g transform="matrix(0 1 1 0 0 0)">{shape}</g>"#);
            return Some((h, w, render(turned, (h, w), self.scale)?));
        }
        Some((w, h, render(shape, (w, h), self.scale)?))
    }
    fn list(&mut self, side: Option<Side>, area: RECT) -> Option<(i32, i32, Vec<u8>)> {
        let (w, h, mut out) = match &self.plain {
            Some(plain) => plain.clone(),
            None => {
                let plain = self.plain_list(side, area)?;
                self.plain.insert(plain).clone()
            }
        };
        if let Some(i) = self.hover {
            self.add_square(&mut out, w, i, true);
        }
        if !self.settings.design.names {
            return Some((w, h, out));
        }
        let name = self.name(self.hover);
        // A single column has room for two short lines.
        let narrow = self.shape.0 == 1;
        let (margin, size, lines) = if narrow { (3, 10.5, DT_WORDBREAK) } else { (self.settings.design.pad, 12., DT_SINGLELINE) };
        let area = RECT { left: self.px(margin), top: h - self.px(self.settings.design.foot()), right: w - self.px(margin), bottom: h };
        write_on(&mut out, (w, h), area, &name, size * self.scale, lines, self.settings.design.ink())?;
        Some((w, h, out))
    }
    /// The line below the squares. The first nine tools also have a number key.
    fn name(&self, i: Option<usize>) -> String {
        let Some((i, id)) = i.and_then(|i| Some((i, self.ids().nth(i)?))) else { return "QUANT".into() };
        let items = catalog(self.en);
        let title = match items.iter().find(|v| v["id"] == id).and_then(|v| v["title"].as_str()) {
            Some(title) => title,
            None => tr(self.en, "Všechny nástroje", "All tools"),
        };
        // The keys need the focus, which tools that are always visible never take.
        if i >= 9 || !self.open {
            return title.into();
        }
        // The dot would stand alone at the end of a short line.
        let dot = if self.shape.0 == 1 { ". " } else { "  ·  " };
        format!("{}{dot}{title}", i + 1)
    }
    fn plain_list(&mut self, side: Option<Side>, area: RECT) -> Option<(i32, i32, Vec<u8>)> {
        let count = self.ids().count();
        self.shape = arrange(count, side, area, self.scale, &self.settings);
        let (columns, rows) = self.shape;
        let s = self.sizes();
        let w = 2 * s.pad + columns as i32 * (s.wide + s.across) - s.across;
        let h = s.pad + rows as i32 * (s.tall + s.down) - s.down + self.px(self.settings.design.foot());
        // One backdrop, so the gaps catch the mouse as well.
        let shape = self.settings.design.backdrop(w as f32 / self.scale, h as f32 / self.scale);
        let mut out = render(shape, (w, h), self.scale)?;
        (0..count).for_each(|i| self.add_square(&mut out, w, i, false));
        Some((w, h, out))
    }
    /// Draws one tile over the picture of the list, which is `w` pixels wide.
    fn add_square(&self, out: &mut [u8], w: i32, i: usize, lit: bool) {
        let Some(id) = self.ids().nth(i) else { return };
        let Some(mut shapes) = drawing(id) else { return };
        let design = &self.settings.design;
        let own = own_pictures::get(id);
        if own.is_some() {
            shapes.clear();
        }
        let s = self.sizes();
        // A colourful tile grows into the space around it instead of a mark.
        let edge = if lit && design.tiles == Tiles::Colour { s.across.min(s.down).min(2 * s.pad).min(self.px(10)) / 2 } else { 0 };
        let (wide, tall) = (s.wide + 2 * edge, s.tall + 2 * edge);
        let picture = design.tile(i, id, &shapes, lit, (wide as f32 / self.scale, tall as f32 / self.scale));
        let Some(mut pixels) = render(picture, (wide, tall), self.scale) else { return };
        if let Some(own) = own {
            // The mark around an own picture is a frame.
            let frame = if lit && design.tiles != Tiles::Colour { self.px(3) as f32 } else { 0. };
            let Some(mut map) = resvg::tiny_skia::Pixmap::new(wide as u32, tall as u32) else { return };
            // The picture stays square in the middle of a long tile.
            let side = wide.min(tall) as f32;
            let at = ((wide as f32 - side) / 2. + frame, (tall as f32 - side) / 2. + frame);
            let round = side * design.round as f32 / 100.;
            let _ = own_pictures::draw(&mut map, &own, at, side - 2. * frame, (round - frame).max(0.));
            over(&mut pixels, &bgra(&map));
        }
        let (x, y) = s.at(i % self.shape.0, i / self.shape.0);
        let (x, y) = (x - edge, y - edge);
        for (row, line) in pixels.chunks_exact(wide as usize * 4).enumerate() {
            let start = (((y + row as i32) * w + x) * 4) as usize;
            over(&mut out[start..start + line.len()], line);
        }
    }
    /// The tile under a point inside the list.
    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        let s = self.sizes();
        let along = |n: i32, most: usize, size: i32, gap: i32| {
            let i = usize::try_from((n - s.pad).div_euclid(size + gap)).ok()?;
            (i < most && (n - s.pad).rem_euclid(size + gap) < size).then_some(i)
        };
        let i = along(x, self.shape.0, s.wide, s.across)? + along(y, self.shape.1, s.tall, s.down)? * self.shape.0;
        (i <= self.settings.tools.len()).then_some(i)
    }
    fn show(&mut self, open: bool) {
        if self.open == open {
            return;
        }
        (self.open, self.hover, self.pressed, self.plain) = (open, None, None, None);
        unsafe {
            // The shortcut also works while the handle is being dragged.
            if self.from.take().is_some() {
                ReleaseCapture();
            }
            if open {
                (self.held, self.before) = (mouse_down(), GetForegroundWindow());
                self.draw();
                // A game may have moved itself above the handle since.
                SetWindowPos(self.window, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                // With the focus the number keys work, and a game lets the mouse go.
                SetForegroundWindow(self.window);
                SetTimer(self.window, 1, 40, None);
            } else {
                KillTimer(self.window, 1);
                // The game or program from before goes on, and a recording of the active window finds it.
                if !self.before.is_null() && GetForegroundWindow() == self.window {
                    SetForegroundWindow(self.before);
                }
                self.draw();
            }
        }
    }
    /// The shortcut: opens the list, or puts the visible tools away and back.
    fn toggle(&mut self) {
        if !self.pinned() {
            return self.show(!self.open);
        }
        if self.from.take().is_some() {
            unsafe { ReleaseCapture() };
        }
        self.hidden = !self.hidden;
        self.draw();
    }
    /// Takes new settings. An open list turns into tools that are always visible.
    fn adopt(&mut self, settings: Settings, en: bool) {
        let always = self.settings.always;
        (self.settings, self.en, self.plain, self.pictures) = (settings, en, None, own_pictures::version());
        if always != self.settings.always {
            self.hidden = false;
        }
        if self.pinned() {
            self.show(false);
        }
        self.draw();
    }
    fn choose(&mut self, i: usize) {
        let Some(id) = self.ids().nth(i).map(str::to_owned) else { return };
        if self.open && !matches!(id.as_str(), "capture" | "clipping" | "screenshot") {
            // QUANT itself comes to the front.
            self.before = null_mut();
        }
        self.show(false);
        if id == MORE {
            self.app.visible(true);
        } else {
            desktop::act(&self.app, &id);
        }
    }
    /// The place to remember after a drag: on the edge near the mouse, or the
    /// middle of tools that float in the open.
    fn dropped(&self, mouse: [i32; 2], r: RECT) -> [i32; 2] {
        let area = work_area(display(Some(mouse), &monitors()));
        let (side, distance) = nearest(mouse, area);
        if self.pinned() && distance > self.px(SNAP) {
            return [(r.left + r.right) / 2, (r.top + r.bottom) / 2];
        }
        let [x, y] = mouse;
        match side {
            Side::Left => [area.left, y],
            Side::Right => [area.right - 1, y],
            Side::Top => [x, area.top],
            Side::Bottom => [x, area.bottom - 1],
        }
    }
    fn save(&self, work: impl FnOnce(&mut Settings)) {
        if let Err(e) = change(&self.app, work) {
            let _ = self.app.emit("capture-warning", e);
        }
    }
}
/// A line of the menu on the right mouse button.
#[derive(Clone, Copy)]
enum Line {
    Picture,
    Original,
    Remove,
    Always(bool),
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
            // A quick click elsewhere or Alt+Tab. The other window keeps the focus.
            WM_ACTIVATE if w & 0xffff == WA_INACTIVE as usize && bar.open => {
                bar.before = null_mut();
                bar.show(false);
            }
            WM_TIMER => {
                let mut r = RECT::default();
                GetWindowRect(h, &mut r);
                let inside = at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom;
                if bar.from.is_some() {
                    return 0;
                }
                let click = new_click(&mut bar.held, mouse_down());
                // Windows may refuse the focus to a background app. Escape still works.
                let escape = GetForegroundWindow() != h && GetAsyncKeyState(i32::from(VK_ESCAPE)) < 0;
                if bar.open && (!inside && click || escape) {
                    bar.show(false);
                } else if !inside && bar.hover.take().is_some() {
                    bar.draw();
                }
                if !bar.open && bar.hover.is_none() {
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
                let hover = if bar.listed() { bar.hit(x, y) } else { Some(0) };
                if bar.hover != hover {
                    bar.hover = hover;
                    bar.draw();
                    SetTimer(h, 1, 40, None);
                }
                return 0;
            }
            WM_LBUTTONDOWN if bar.open => {
                bar.pressed = bar.hit(x, y);
                return 0;
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK if !bar.open => {
                if bar.pinned() {
                    bar.pressed = bar.hit(x, y);
                }
                let mut r = RECT::default();
                GetWindowRect(h, &mut r);
                bar.from = Some((at, POINT { x: r.left, y: r.top }));
                bar.moved = false;
                SetCapture(h);
                return 0;
            }
            WM_LBUTTONUP if bar.open => {
                let pressed = bar.pressed.take();
                if let Some(i) = bar.hit(x, y).filter(|i| pressed == Some(*i)) {
                    bar.choose(i);
                }
                return 0;
            }
            WM_LBUTTONUP if bar.from.take().is_some() => {
                ReleaseCapture();
                let pressed = bar.pressed.take();
                if bar.moved {
                    let mut r = RECT::default();
                    GetWindowRect(h, &mut r);
                    let place = bar.dropped([at.x, at.y], r);
                    (bar.settings.at, bar.settings.spot, bar.plain) = (Some(place), None, None);
                    bar.save(|s| (s.at, s.spot) = (Some(place), None));
                    bar.draw();
                } else if bar.pinned() {
                    if let Some(i) = bar.hit(x, y).filter(|i| pressed == Some(*i)) {
                        bar.choose(i);
                    }
                } else {
                    bar.show(true);
                }
                return 0;
            }
            // Another window took the mouse during a drag: back to the edge.
            WM_CAPTURECHANGED => {
                if bar.from.take().is_some() && bar.moved {
                    bar.draw();
                }
            }
            WM_RBUTTONUP => {
                // Not in the middle of a drag.
                if bar.from.is_some() {
                    return 0;
                }
                let en = bar.en;
                let id = bar.listed().then(|| bar.hit(x, y)).flatten().and_then(|i| bar.settings.tools.get(i).cloned());
                let mut lines = Vec::new();
                if let Some(id) = &id {
                    lines.push((Line::Picture, tr(en, "Vlastní obrázek…", "Own picture…")));
                    if own_pictures::get(id).is_some() {
                        lines.push((Line::Original, tr(en, "Původní ikona", "Original icon")));
                    }
                    lines.push((Line::Remove, tr(en, "Odebrat z lišty", "Remove from side bar")));
                }
                lines.push(if bar.pinned() {
                    (Line::Always(false), tr(en, "Sbalit do úchytu", "Fold into the handle"))
                } else {
                    (Line::Always(true), tr(en, "Vždy viditelná", "Always visible"))
                });
                // The menu reaches over the edge of the list. A click there is not one elsewhere.
                KillTimer(h, 1);
                // It also handles other messages of this window, so nothing is borrowed meanwhile.
                let before = GetForegroundWindow();
                let chosen = desktop::popup_menu(h, &lines.iter().map(|l| l.1).collect::<Vec<_>>());
                let bar = &mut *data;
                let line = usize::try_from(chosen - 1).ok().and_then(|i| lines.get(i));
                match (line.map(|l| l.0), id) {
                    (Some(Line::Picture), Some(id)) => own_pictures::choose(&bar.app, &id, en),
                    (Some(Line::Original), Some(id)) => own_pictures::reset(&bar.app, &id),
                    (Some(Line::Remove), Some(id)) => bar.save(|s| s.tools.retain(|t| *t != id)),
                    // Also for a list that the shortcut opened while the bar was off.
                    (Some(Line::Always(always)), _) => bar.save(|s| (s.always, s.on) = (always, true)),
                    _ => {}
                }
                // The menu took the focus from the program below.
                if !bar.open && !before.is_null() && GetForegroundWindow() == h {
                    SetForegroundWindow(before);
                }
                if bar.open || bar.hover.is_some() {
                    bar.held = mouse_down();
                    SetTimer(h, 1, 40, None);
                }
                return 0;
            }
            WM_DISPLAYCHANGE => {
                bar.plain = None;
                bar.draw();
            }
            // The taskbar moved or changed its size.
            WM_SETTINGCHANGE if w == SPI_SETWORKAREA as usize => {
                bar.plain = None;
                bar.draw();
            }
            // `draw` already knows the new scale when it moves the bar itself.
            WM_DPICHANGED => {
                if (w & 0xffff) as f32 / 96. != bar.scale {
                    bar.draw();
                }
                return 0;
            }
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
        let Some(mut bar) = Bar::create(&app, settings, en) else {
            // The next shortcut tries again.
            let mut shared = SHARED.lock().unwrap();
            (shared.thread, shared.started) = (0, false);
            return;
        };
        bar.draw();
        // The first shortcut opens the list. Tools that are always visible are there already.
        bar.show(open && !bar.pinned());
        while !app.quit.load(SeqCst) && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.hwnd.is_null() && msg.message == TOGGLE {
                bar.toggle();
            }
            DispatchMessageW(&msg);
            // Changes arrive as messages without a window. Mouse moves need no look.
            if !msg.hwnd.is_null() {
                continue;
            }
            let (settings, en) = {
                let mut shared = SHARED.lock().unwrap();
                let mut settings = shared.settings().clone();
                if let Some(design) = &shared.preview {
                    settings.design = design.clone();
                }
                (settings, shared.en)
            };
            if bar.settings != settings || bar.en != en || bar.pictures != own_pictures::version() {
                bar.adopt(settings, en);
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
    let place = |at, always| {
        let screen = display(at, &screens);
        let (side, [_, y]) = home(&Settings { on: true, at, always, ..Default::default() }, screen, SNAP);
        (screen.left, side, y)
    };
    let at = |p| place(p, false);
    assert_eq!(at(None), (0, Some(Side::Right), 500));
    assert_eq!(at(Some([10, 90])), (0, Some(Side::Left), 90));
    assert_eq!(at(Some([2900, 90])), (1000, Some(Side::Right), 90));
    assert_eq!(at(Some([500, 5])), (0, Some(Side::Top), 5));
    assert_eq!(at(Some([500, 990])), (0, Some(Side::Bottom), 990));
    // A handle in the open goes to the side, visible tools stay there.
    assert_eq!(at(Some([300, 400])), (0, Some(Side::Left), 400));
    assert_eq!(place(Some([300, 400]), true), (0, None, 400));
    // The display with the handle is gone.
    assert_eq!(at(Some([9000, 90])), (0, Some(Side::Right), 90));
}
#[test]
fn every_place_is_inside_the_screen() {
    let area = RECT { left: 100, top: 50, right: 2020, bottom: 1090 };
    let find = |spot: Spot, size| {
        let (side, at) = home(&Settings { spot: Some(spot), ..Default::default() }, area, SNAP);
        let p = corner(side, at, area, size, 6);
        (p.x, p.y)
    };
    let all = Spot::ALL.map(|s| find(s.0, (400, 100)));
    let (left, middle, right, top, bottom) = (106, 860, 1614, 56, 984);
    assert_eq!(all, [(left, top), (middle, top), (right, top), (left, 520), (right, 520), (left, bottom), (middle, bottom), (right, bottom)]);
    // A strip follows its edge and wraps when it is too long.
}
/// Settings of an older QUANT keep their tools and their place.
#[test]
fn older_settings_still_work() {
    let old: Settings = serde_json::from_str(r#"{"on":true,"tools":["ocr"],"at":[5,300]}"#).unwrap();
    assert_eq!(old, Settings { on: true, tools: vec!["ocr".into()], at: Some([5, 300]), spot: None, always: false, ..Default::default() });
}
#[test]
fn every_press_is_a_new_click() {
    let mut held = true;
    // The press that opened the list, its release, then two more clicks.
    let seen = [true, false, true, true, false, true].map(|down| new_click(&mut held, down));
    assert_eq!(seen, [false, false, true, false, false, true]);
}
/// The open list and the tools that are always visible have the same arrangement.
#[test]
fn the_tools_are_arranged_as_chosen() {
    let of = |form, columns, count, side, scale| {
        let now = Settings { form, columns, ..Default::default() };
        let shape = arrange(count, side, FULL, scale, &now);
        assert_eq!(shape, arrange(count, side, FULL, scale, &Settings { on: true, always: true, ..now }));
        shape
    };
    let (top, right) = (Some(Side::Top), Some(Side::Right));
    assert_eq!(of(Form::Line, 3, 12, top, 1.), (12, 1));
    assert_eq!(of(Form::Line, 3, 12, right, 1.), (1, 12));
    assert_eq!(of(Form::Line, 3, 12, None, 1.), (12, 1));
    assert_eq!(of(Form::Row, 3, 12, right, 1.), (12, 1));
    assert_eq!(of(Form::Column, 3, 12, top, 1.), (1, 12));
    // Longer than the display.
    assert_eq!(of(Form::Line, 3, 12, right, 1.5), (2, 6));
    assert_eq!(of(Form::Line, 3, 60, top, 1.), (20, 3));
    assert_eq!(of(Form::Grid, 3, 12, right, 1.), (3, 4));
    assert_eq!(of(Form::Grid, 5, 12, top, 1.), (5, 3));
    assert_eq!(of(Form::Grid, 3, 1, right, 1.), (1, 1));
    assert_eq!(of(Form::Grid, 3, 100, right, 1.), (7, 15));
    assert_eq!(of(Form::Grid, 99, 100, right, 1.), (29, 4));
}
#[cfg(test)]
const FULL: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
/// Every square is drawn and found again at its place. `QUANT_TILES` saves the picture.
#[test]
fn squares_are_where_the_mouse_finds_them() {
    let app = headless::mock().a;
    let mut bar = Bar::create(&app, Settings { form: Form::Grid, ..Default::default() }, true).unwrap();
    for scale in [1., 1.5] {
        (bar.scale, bar.plain, bar.hover) = (scale, None, None);
        let (w, h, plain) = bar.list(None, FULL).unwrap();
        let count = bar.ids().count();
        assert_eq!((count, bar.shape), (12, (3, 4)));
        for i in 0..count {
            let (x, y) = bar.sizes().at(i % 3, i / 3);
            let (x, y) = (x + 10, y + 10);
            assert_eq!(bar.hit(x, y), Some(i));
            bar.hover = Some(i);
            let lit = bar.list(None, FULL).unwrap().2;
            let pixel = ((y * w + x) * 4) as usize;
            assert!(plain[pixel] < 60 && lit[pixel] > 200, "{i}");
        }
        assert_eq!(bar.hit(1, 1), None);
        assert_eq!(bar.hit(w / 2, h - 3), None);
        if let Some(folder) = std::env::var_os("QUANT_TILES") {
            bar.hover = Some(4);
            let (w, h, mut pixels) = bar.list(None, FULL).unwrap();
            pixels.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
            image::RgbaImage::from_raw(w as u32, h as u32, pixels).unwrap().save(Path::new(&folder).join(format!("bar-{scale}.png"))).unwrap();
        }
    }
    unsafe { SetWindowLongPtrW(bar.window, GWLP_USERDATA, 0) };
    unsafe { DestroyWindow(bar.window) };
}
/// The bar is made again and again, its window stays hidden.
#[test]
fn drawing_the_bar_and_its_names_leaves_no_handles_behind() {
    use windows_sys::Win32::System::Threading::{GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources};
    let app = headless::mock().a;
    let round = || {
        let mut bar = Bar::create(&app, Settings::default(), true).unwrap();
        (bar.open, bar.hover, bar.scale) = (true, Some(0), 1.);
        // The name below the tools is written with GDI.
        bar.list(Some(Side::Right), FULL).unwrap();
        unsafe { SetWindowLongPtrW(bar.window, GWLP_USERDATA, 0) };
        unsafe { DestroyWindow(bar.window) };
    };
    let count = |kind| unsafe { GetGuiResources(GetCurrentProcess(), kind) };
    round();
    // Other tests of this process draw at the same time. A leak grows in every attempt.
    let clean = (0..5).any(|_| {
        let before = (count(GR_GDIOBJECTS), count(GR_USEROBJECTS));
        for _ in 0..60 {
            round();
        }
        count(GR_GDIOBJECTS) < before.0 + 40 && count(GR_USEROBJECTS) < before.1 + 40
    });
    assert!(clean);
}
/// The open column has room for the number key and the name.
/// `QUANT_TILES` saves the names below each other.
#[test]
fn names_fit_below_one_column() {
    let app = headless::mock().a;
    let mut bar = Bar::create(&app, Settings::default(), true).unwrap();
    (bar.open, bar.scale) = (true, 1.);
    let mut names = vec![];
    let mut width = 0;
    for i in 0..bar.ids().count() {
        bar.hover = Some(i);
        let (w, h, pixels) = bar.list(Some(Side::Right), FULL).unwrap();
        assert_eq!(bar.shape, (1, 12));
        width = w;
        names.extend_from_slice(&pixels[((h - bar.px(30)) * w * 4) as usize..]);
    }
    if let Some(folder) = std::env::var_os("QUANT_TILES") {
        let high = names.len() as u32 / 4 / width as u32;
        image::RgbaImage::from_raw(width as u32, high, names).unwrap().save(Path::new(&folder).join("names.png")).unwrap();
    }
    unsafe { SetWindowLongPtrW(bar.window, GWLP_USERDATA, 0) };
    unsafe { DestroyWindow(bar.window) };
}
/// Every ready design finds its squares again and keeps the number of them.
/// `QUANT_TILES` saves the pictures over a light and a dark ground.
#[test]
fn every_design_is_drawn_and_hit() {
    let app = headless::mock().a;
    let mut bar = Bar::create(&app, Settings { on: true, always: true, ..Default::default() }, true).unwrap();
    // Long tiles, high tiles and far apart in one direction only.
    let own = [
        Design { wide: 130, tall: 36, across: 2, down: 20, round: 50, ..Default::default() },
        Design { wide: 36, tall: 110, across: 30, down: 0, pad: 0, tiles: Tiles::Colour, ..Default::default() },
    ];
    let own = own.map(|d| (d, "", "own"));
    for (n, (design, _, name)) in Design::ready().into_iter().chain(own).enumerate() {
        for (scale, side) in [(1., Some(Side::Bottom)), (1.5, Some(Side::Right)), (2., None)] {
            (bar.settings.design, bar.scale, bar.plain, bar.hover) = (design.clone(), scale, None, None);
            let (w, h, plain) = bar.list(side, FULL).unwrap();
            assert!(w <= FULL.right && h <= FULL.bottom && plain.len() == (w * h * 4) as usize);
            // Colours are premultiplied, so none is brighter than its opacity.
            assert!(plain.chunks_exact(4).all(|p| p[0].max(p[1]).max(p[2]) <= p[3]), "{name}");
            let s = bar.sizes();
            for i in 0..bar.ids().count() {
                let (x, y) = s.at(i % bar.shape.0, i / bar.shape.0);
                assert_eq!(bar.hit(x + s.wide / 2, y + s.tall / 2), Some(i), "{name}");
                bar.hover = Some(i);
                assert_ne!(bar.list(side, FULL).unwrap().2, plain, "{name} {i}");
            }
            if let Some(folder) = std::env::var_os("QUANT_TILES") {
                bar.hover = Some(4);
                let (_, _, mut pixels) = bar.list(side, FULL).unwrap();
                for p in pixels.chunks_exact_mut(4) {
                    p.swap(0, 2);
                    let alpha = u32::from(p[3]).max(1);
                    p[..3].iter_mut().for_each(|v| *v = (u32::from(*v) * 255 / alpha).min(255) as u8);
                }
                let name = format!("design-{n}-{}.png", scale * 10.);
                image::RgbaImage::from_raw(w as u32, h as u32, pixels).unwrap().save(Path::new(&folder).join(name)).unwrap();
            }
        }
    }
    unsafe { SetWindowLongPtrW(bar.window, GWLP_USERDATA, 0) };
    unsafe { DestroyWindow(bar.window) };
}
/// Opens the real bar with the shortcut path and picks with a click and a key:
/// `cargo test -- --ignored side_bar_on_screen`.
#[test]
#[ignore = "Shows the side bar on the screen for a moment"]
fn side_bar_on_screen() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetCapture;
    let (tx, rx) = mpsc::channel();
    let app = AppHandle { tx, ..headless::mock().a };
    let settings = Settings { on: true, tools: ["ocr", "watch", "mixer"].map(str::to_owned).to_vec(), ..Default::default() };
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
    let (x, y) = (bar.px(12 + 20), bar.px(12 + 52 + 6 + 20));
    let place = ((y << 16) | x) as isize;
    let send = |bar: &Bar, msg, w| unsafe { SendMessageW(bar.window, msg, w, place) };
    // The second half of a double click on the handle picks nothing.
    send(&bar, WM_LBUTTONDBLCLK, 0);
    send(&bar, WM_LBUTTONUP, 0);
    assert!(bar.open && opened().is_empty());
    send(&bar, WM_LBUTTONDOWN, 0);
    send(&bar, WM_LBUTTONUP, 0);
    assert!(!bar.open);
    assert_eq!(opened(), [json!("watch")]);
    bar.show(true);
    unsafe { SendMessageW(bar.window, WM_KEYDOWN, 0x33, 0) };
    assert_eq!(opened(), [json!("mixer")]);
    bar.show(true);
    unsafe { SendMessageW(bar.window, WM_KEYDOWN, VK_ESCAPE as usize, 0) };
    assert!(!bar.open && opened().is_empty());
    // Escape gives the focus back.
    let own = unsafe { CreateWindowExW(0, windows_sys::w!("STATIC"), null(), WS_POPUP | WS_VISIBLE, 0, 0, 9, 9, null_mut(), null_mut(), null_mut(), null()) };
    unsafe { SetForegroundWindow(own) };
    if unsafe { GetForegroundWindow() } == own {
        bar.show(true);
        assert_eq!(unsafe { GetForegroundWindow() }, bar.window);
        send(&bar, WM_KEYDOWN, VK_ESCAPE as usize);
        assert_eq!(unsafe { GetForegroundWindow() }, own);
        // Another window coming to the front closes the list and stays there.
        bar.show(true);
        unsafe { SetForegroundWindow(own) };
        assert!(!bar.open);
        assert_eq!(unsafe { GetForegroundWindow() }, own);
    } else {
        println!("Windows refused the focus, that part was skipped");
    }
    unsafe { DestroyWindow(own) };
    // The shortcut during a drag opens the list at the edge and lets the mouse go.
    unsafe { SetCapture(bar.window) };
    (bar.from, bar.moved) = (Some(Default::default()), true);
    bar.show(true);
    assert!(bar.from.is_none() && unsafe { GetCapture() }.is_null());
    bar.show(false);
    // A drag that is cut short leaves no handle in the middle of the screen.
    let place = |bar: &Bar| {
        let mut r = RECT::default();
        unsafe { GetWindowRect(bar.window, &mut r) };
        (r.left, r.top)
    };
    let home = place(&bar);
    unsafe { SetCapture(bar.window) };
    (bar.from, bar.moved) = (Some(Default::default()), true);
    unsafe { SetWindowPos(bar.window, null_mut(), 400, 400, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
    bar.draw();
    assert_eq!(place(&bar), (400, 400));
    unsafe { ReleaseCapture() };
    assert_eq!(place(&bar), home);
    unsafe { SetWindowLongPtrW(bar.window, GWLP_USERDATA, 0) };
    unsafe { DestroyWindow(bar.window) };
}
/// Prints the time to redraw the open list and checks that this keeps no GDI
/// objects: `cargo test -- --ignored --nocapture side_bar_cost`.
#[test]
#[ignore = "Shows the side bar on the screen for a moment"]
fn side_bar_cost() {
    use windows_sys::Win32::System::Threading::{GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources};
    let app = headless::mock().a;
    let objects = || unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
    for count in [5, 40] {
        let tools = catalog(true).iter().take(count).map(|v| v["id"].as_str().unwrap().to_owned()).collect();
        let mut bar = Bar::create(&app, Settings { on: true, tools, ..Default::default() }, true).unwrap();
        bar.open = true;
        bar.draw();
        let (before, start) = (objects(), Instant::now());
        for i in 0..40 {
            bar.hover = Some(i % count);
            bar.draw();
        }
        println!("{count} tools: {:.2} ms per hover", start.elapsed().as_secs_f64() * 1000. / 40.);
        assert_eq!(objects(), before);
        unsafe { SetWindowLongPtrW(bar.window, GWLP_USERDATA, 0) };
        unsafe { DestroyWindow(bar.window) };
    }
}
/// Runs the real thread of the bar and prints its processor time while nothing
/// happens: `cargo test -- --ignored --nocapture side_bar_idle`.
#[test]
#[ignore = "Shows the side bar on the screen for some seconds"]
fn side_bar_idle() {
    use windows_sys::Win32::{Foundation::FILETIME, System::Threading::{GetCurrentThread, GetThreadTimes}};
    let app = headless::mock().a;
    let quit = app.quit.clone();
    SHARED.lock().unwrap().settings = Some(Settings { on: true, ..Default::default() });
    let bar = std::thread::spawn(move || {
        run(app, false);
        let mut t = [FILETIME::default(); 4];
        let [a, b, kernel, user] = &mut t;
        unsafe { GetThreadTimes(GetCurrentThread(), a, b, kernel, user) };
        (t[2].dwLowDateTime + t[3].dwLowDateTime) as f64 / 10_000.
    });
    std::thread::sleep(Duration::from_millis(500));
    let thread = SHARED.lock().unwrap().thread;
    let window = unsafe { FindWindowW(windows_sys::w!("QUANTSideBar"), null()) };
    let width = || {
        let mut r = RECT::default();
        unsafe { GetWindowRect(window, &mut r) };
        r.right - r.left
    };
    let handle = width();
    for open in [true, false] {
        unsafe { PostThreadMessageW(thread, TOGGLE, 0, 0) };
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(width() > handle, open);
    }
    std::thread::sleep(Duration::from_secs(9));
    quit.store(true, SeqCst);
    unsafe { PostThreadMessageW(thread, WM_NULL, 0, 0) };
    println!("{} ms of processor time in 11 seconds, with opening once", bar.join().unwrap());
}
/// Tools that are always visible: every place, a click, a drag, the shortcut and an
/// own picture on the real screen. `QUANT_TILES` saves the pictures.
#[test]
#[ignore = "Shows the side bar on the screen for a moment"]
fn visible_tools_on_screen() {
    let (tx, rx) = mpsc::channel();
    let app = AppHandle { tx, ..headless::mock().a };
    let settings = Settings { on: true, always: true, ..Default::default() };
    SHARED.lock().unwrap().settings = Some(settings.clone());
    let colours = image::RgbaImage::from_fn(256, 256, |x, y| image::Rgba([x as u8, y as u8, 160, 255]));
    own_pictures::keep("ocr", Some(colours));
    let mut bar = Bar::create(&app, settings.clone(), true).unwrap();
    let place = |bar: &Bar| {
        let mut r = RECT::default();
        unsafe { GetWindowRect(bar.window, &mut r) };
        r
    };
    let shown = |bar: &Bar| unsafe { IsWindowVisible(bar.window) } != 0;
    let opened = || rx.try_iter().filter(|(id, _)| *id == "open-tool").map(|(_, v)| v).collect::<Vec<_>>();
    let area = work_area(main_display(&monitors()));
    for (spot, ..) in Spot::ALL {
        for always in [true, false] {
            bar.adopt(Settings { spot: Some(spot), always, ..settings.clone() }, true);
            let r = place(&bar);
            assert!(shown(&bar) && r.left >= area.left && r.top >= area.top && r.right <= area.right && r.bottom <= area.bottom, "{spot:?}");
            let flat = r.right - r.left > r.bottom - r.top;
            assert_eq!(flat, matches!(spot.side(), Side::Top | Side::Bottom), "{spot:?}");
            if let Some(folder) = std::env::var_os("QUANT_TILES") {
                bar.hover = always.then_some(3);
                let image = if always { bar.list(Some(spot.side()), area) } else { bar.handle(spot.side()) };
                let (w, h, mut pixels) = image.unwrap();
                pixels.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
                let name = format!("{spot:?}-{always}.png");
                image::RgbaImage::from_raw(w as u32, h as u32, pixels).unwrap().save(Path::new(&folder).join(name)).unwrap();
                bar.hover = None;
            }
        }
    }
    bar.adopt(Settings { spot: Some(Spot::Top), ..settings.clone() }, true);
    let step = bar.sizes().at(1, 0).0 - bar.sizes().pad;
    let point = ((bar.px(12 + 20) << 16) | (bar.px(12 + 20) + 3 * step)) as isize;
    let send = |bar: &Bar, msg| unsafe { SendMessageW(bar.window, msg, 0, point) };
    send(&bar, WM_LBUTTONDOWN);
    send(&bar, WM_LBUTTONUP);
    // The tool opens and the tools stay.
    assert_eq!(opened(), [json!("ocr")]);
    assert!(shown(&bar) && !bar.open);
    bar.toggle();
    assert!(!shown(&bar));
    bar.toggle();
    assert!(shown(&bar));
    // A drag opens nothing, forgets the fixed place and stays inside the screen.
    send(&bar, WM_LBUTTONDOWN);
    bar.moved = true;
    send(&bar, WM_LBUTTONUP);
    assert!(opened().is_empty() && bar.settings.spot.is_none() && bar.settings.at.is_some());
    // Dropped in the open: the place of the window counts, and it becomes a row.
    let middle = [(area.left + area.right) / 2, (area.top + area.bottom) / 2];
    let r = RECT { left: middle[0] - 50, top: middle[1] - 50, right: middle[0] + 50, bottom: middle[1] + 50 };
    assert_eq!(bar.dropped(middle, r), middle);
    bar.adopt(Settings { at: Some(middle), ..settings }, true);
    let r = place(&bar);
    assert!(((r.left + r.right) / 2 - middle[0]).abs() < 2 && ((r.top + r.bottom) / 2 - middle[1]).abs() < 2);
    assert_eq!(bar.shape, (12, 1));
    // At the edge it sticks to the edge.
    assert_eq!(bar.dropped([middle[0], area.top + 9], r), [middle[0], area.top]);
    own_pictures::keep("ocr", None);
    unsafe { SetWindowLongPtrW(bar.window, GWLP_USERDATA, 0) };
    unsafe { DestroyWindow(bar.window) };
}
#[test]
fn one_unreadable_value_keeps_the_rest_of_the_bar() {
    let folder = tempfile::tempdir().unwrap();
    // A form that only a newer version knows, saved again by an editor with a byte order mark.
    let text = "\u{feff}{\"on\":true,\"tools\":[\"ocr\"],\"form\":\"Circle\",\"columns\":5}";
    fs::write(folder.path().join("sidebar.json"), text).unwrap();
    let s = load(folder.path());
    assert_eq!((s.on, s.tools, s.columns, s.form), (true, vec!["ocr".to_owned()], 5, Form::Line));
    assert_eq!(fs::read_to_string(folder.path().join("sidebar.broken.json")).unwrap(), text);
}

mod accounts;
mod assistant;
mod awake;
mod dictation;
mod capture;
mod clicker;
mod connect;
mod cover;
mod controls;
mod cues;
mod deck;
mod display;
mod firewall;
mod flow;
mod glass;
mod layout;
mod look;
mod limiter;
mod media;
mod mixer;
mod narration;
mod overlay;
mod phone;
mod pieces;
mod point_hud;
mod popup;
mod quick;
mod record;
mod rescue;
mod resize;
mod share;
mod shot;
mod sorter;
mod sound;
mod isolate;
mod inuse;
mod ontop;
mod rename;
mod ruler;
mod setup;
mod vpn;
mod storage;
mod suite;
mod tabs;
mod stopwatch;
mod desktop;
mod sidebar;
mod own_pictures;
mod symbols;
mod favorites;
mod tools;
mod updates;
mod upscale;
mod vision;
mod voice;
mod welcome;
use eframe::egui::*;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, hotkey::HotKey};
use quant::{
    engine::{self, Result, err},
    system,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc,
    },
    time::{Duration, Instant},
};
use tray_icon::{
    MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};
use windows_sys::Win32::{
    Foundation::{POINT, RECT}, Graphics::Gdi::EnumDisplayMonitors, UI::WindowsAndMessaging::*,
};
fn monitors() -> Vec<RECT> {
    unsafe extern "system" fn add(
        _: *mut std::ffi::c_void,
        _: *mut std::ffi::c_void,
        r: *mut RECT,
        p: isize,
    ) -> i32 {
        unsafe { (*(p as *mut Vec<RECT>)).push(*r) };
        1
    }
    let mut ms = Vec::<RECT>::new();
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(add),
            &mut ms as *mut _ as isize,
        )
    };
    ms
}
type Event = (&'static str, V);
#[derive(Clone)]
struct AppHandle {
    ctx: Context,
    hwnd: isize,
    hub: capture::Hub,
    tx: mpsc::Sender<Event>,
    quit: Arc<AtomicBool>,
    folder: Arc<Mutex<PathBuf>>,
    intent: Arc<Mutex<[bool; 2]>>,
}
impl AppHandle {
    fn emit(&self, id: &'static str, v: impl Serialize) -> Result<()> {
        self.tx.send((id, json!(v))).map_err(err)?;
        self.ctx.request_repaint();
        Ok(())
    }
    fn visible(&self, on: bool) {
        unsafe {
            let h = self.hwnd as _;
            ShowWindowAsync(h, if on { SW_RESTORE } else { SW_HIDE });
            if on {
                SetForegroundWindow(h);
            }
        }
        self.ctx.request_repaint()
    }
}
fn folder(app: AppHandle) -> Result<PathBuf> {
    Ok(app.folder.lock().unwrap().clone())
}
fn save_intent(app: &AppHandle, action: &str, on: bool) {
    let mut flags = app.intent.lock().unwrap();
    let slot = usize::from(action != "record");
    if flags[slot] == on {
        return;
    }
    flags[slot] = on;
    let _ = write("intent", &*flags);
}
fn user_folder(desktop: bool) -> PathBuf {
    use windows::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_Desktop, FOLDERID_Downloads, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
    };
    let id = if desktop {
        FOLDERID_Desktop
    } else {
        FOLDERID_Downloads
    };
    unsafe {
        if let Ok(p) = SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None) {
            let path = p.to_string().ok();
            CoTaskMemFree(Some(p.0.cast()));
            if let Some(path) = path {
                return PathBuf::from(path);
            }
        }
    }
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join(if desktop {
        "Desktop"
    } else {
        "Downloads"
    })
}
fn dir() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("QUANT")
}
fn write(name: &str, value: &impl Serialize) -> Result<()> {
    write_to(&dir(), name, value)
}
fn write_to(d: &Path, name: &str, value: &impl Serialize) -> Result<()> {
    let target = d.join(format!("{name}.json"));
    if let Some((_, why)) = UNREAD.lock().unwrap().iter().find(|(path, _)| *path == target) {
        return Err(format!("{}: {why}", target.display()));
    }
    fs::create_dir_all(d).map_err(err)?;
    let data = serde_json::to_vec_pretty(value).map_err(err)?;
    // A name of its own, so two savers never write into one file.
    static SAVES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let tmp = d.join(format!("{name}.{}-{}.new", std::process::id(), SAVES.fetch_add(1, SeqCst)));
    let save = || {
        let mut file = fs::File::create(&tmp)?;
        std::io::Write::write_all(&mut file, &data)?;
        // Without this a power cut can leave an empty file under the final name.
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, &target)
    };
    save().map_err(|e| {
        let _ = fs::remove_file(&tmp);
        err(e)
    })
}
// One-time import for existing installations. Never overwrite an existing profile.
fn import_legacy() {
    let root = dir();
    let old = root.with_file_name("Quiver");
    if root.join("preferences.json").exists() || !old.join("preferences.json").is_file() {
        return;
    }
    if fs::create_dir_all(&root).is_err() {
        return;
    }
    for name in [
        "sorter-history.json",
        "intent.json",
        "mobile-cert.pem",
        "mobile-key.pem",
        "preferences.json",
    ] {
        let target = root.join(name);
        if !target.exists() && old.join(name).is_file() {
            let _ = fs::copy(old.join(name), target);
        }
    }
}
fn read<T: serde::de::DeserializeOwned + Serialize + Default>(name: &str) -> T {
    let path = dir().join(format!("{name}.json"));
    let path = if path.exists() {
        path
    } else {
        dir()
            .with_file_name("cz.vectra.native")
            .join(format!("{name}.json"))
    };
    read_file(&path)
}
/// Settings files that are there but could not be read, with the reason. The app runs
/// with the defaults then, and saving them would replace what the user had.
static UNREAD: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());
/// A backup or an antivirus program may hold a file for a moment.
fn read_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    for _ in 0..10 {
        match fs::read(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(50)),
            result => return result,
        }
    }
    fs::read(path)
}
/// A damaged file keeps everything that still reads, and a copy of it stays
/// beside it, because the next change overwrites the file.
fn read_file<T: serde::de::DeserializeOwned + Serialize + Default>(path: &Path) -> T {
    let bytes = read_bytes(path);
    let mut unread = UNREAD.lock().unwrap();
    unread.retain(|(known, _)| known != path);
    let bytes = match bytes {
        Ok(bytes) => bytes,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                unread.push((path.to_owned(), err(e)));
            }
            return T::default();
        }
    };
    drop(unread);
    // Notepad and PowerShell put a byte order mark in front of the text.
    let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    if let Ok(value) = serde_json::from_slice(text) {
        return value;
    }
    let _ = fs::copy(path, path.with_extension("broken.json"));
    let Ok(mut good) = serde_json::to_value(T::default()) else {
        return T::default();
    };
    if let Ok(file) = serde_json::from_slice::<V>(text) {
        salvage(&mut good, "", file, &|v| T::deserialize(v).is_ok());
    }
    serde_json::from_value(good).unwrap_or_default()
}
/// Moves one value of the file into `good` if the whole still reads with it.
/// Objects and lists that do not are taken apart.
fn salvage(good: &mut V, at: &str, value: V, reads: &dyn Fn(&V) -> bool) {
    let Some(slot) = good.pointer_mut(at) else {
        return;
    };
    let old = std::mem::replace(slot, value.clone());
    if reads(good) {
        return;
    }
    let Some(slot) = good.pointer_mut(at) else {
        return;
    };
    *slot = old;
    let child = |key: &str| format!("{at}/{}", key.replace('~', "~0").replace('/', "~1"));
    match value {
        V::Object(map) => {
            for (key, value) in map {
                if let Some(V::Object(slot)) = good.pointer_mut(at) {
                    let added = !slot.contains_key(&key);
                    if added {
                        slot.insert(key.clone(), V::Null);
                    }
                    salvage(good, &child(&key), value, reads);
                    // A new map entry that did not read leaves no empty one.
                    if added
                        && let Some(V::Object(slot)) = good.pointer_mut(at)
                        && slot.get(&key) == Some(&V::Null)
                    {
                        slot.remove(&key);
                    }
                }
            }
        }
        V::Array(list) => {
            let Some(V::Array(slot)) = good.pointer_mut(at) else {
                return;
            };
            let defaults = std::mem::take(slot);
            if reads(good) {
                // A list of any length: keep the entries that read.
                for value in list {
                    let Some(V::Array(slot)) = good.pointer_mut(at) else {
                        return;
                    };
                    slot.push(value);
                    if !reads(good)
                        && let Some(V::Array(slot)) = good.pointer_mut(at)
                    {
                        slot.pop();
                    }
                }
            } else if let Some(V::Array(slot)) = good.pointer_mut(at) {
                // A fixed number of entries: replace them one by one.
                *slot = defaults;
                for (i, value) in list.into_iter().enumerate() {
                    salvage(good, &child(&i.to_string()), value, reads);
                }
            }
        }
        _ => {}
    }
}
struct Keys;
thread_local! {static REG:std::cell::RefCell<(Option<GlobalHotKeyManager>,Vec<HotKey>)>=std::cell::RefCell::new((GlobalHotKeyManager::new().ok(),vec![]));}
impl Keys {
    fn register(&self, k: HotKey) -> Result<()> {
        REG.with(|r| {
            let (m, keys) = &mut *r.borrow_mut();
            m.as_ref().ok_or("Hotkey")?.register(k).map_err(err)?;
            keys.push(k);
            Ok(())
        })
    }
    fn unregister_all(&self) -> Result<()> {
        REG.with(|r| {
            let (m, keys) = &mut *r.borrow_mut();
            if let Some(m) = m {
                for k in keys.drain(..) {
                    let _ = m.unregister(k);
                }
            }
            Ok(())
        })
    }
}
fn tray_menu(en: bool) -> Result<Menu> {
    let labels = if en {
        [
            "Open",
            "Save clip",
            "Screenshot",
            "Switch size",
            "Output",
            "Anti screen share",
            "Quit",
        ]
    } else {
        [
            "Otevřít",
            "Uložit klip",
            "Snímek obrazovky",
            "Přepnout velikost",
            "Výsledky",
            "Krytí obrazovky",
            "Ukončit",
        ]
    };
    let menu = Menu::new();
    for (key, label) in ["show", "clip", "shot", "mode", "folder", "cover", "quit"]
        .into_iter()
        .zip(labels)
    {
        menu.append(&MenuItem::with_id(key, label, true, None))
            .map_err(err)?;
    }
    Ok(menu)
}
fn tray(a: &AppHandle, en: bool) -> Result<tray_icon::TrayIcon> {
    let menu = tray_menu(en)?;
    let app = a.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| match e.id.0.as_str() {
        "cover" => {
            if cover::active() {
                cover::hide();
            } else if let Err(e) = cover::show() {
                let _ = app.emit("capture-warning", e);
                app.visible(true);
            }
        }
        "clip" => {
            if let Err(e) = capture::dispatch(&app, "clip") {
                let _ = app.emit("capture-warning", e);
                app.visible(true);
            }
        }
        "shot" => shot::start(&app, shot::Mode::Pick, false),
        "folder" => {
            if let Ok(p) = folder(app.clone()) {
                if let Err(e) = system::explore(&p, false) {
                    let _ = app.emit("capture-warning", e);
                    app.visible(true)
                }
            }
        }
        "quit" => {
            app.quit.store(true, SeqCst);
            app.visible(true);
            app.ctx.send_viewport_cmd(ViewportCommand::Close)
        }
        "mode" => {
            app.visible(true);
            let _ = app.emit("mode", true);
        }
        _ => app.visible(true),
    })));
    let app = a.clone();
    TrayIconEvent::set_event_handler(Some(move |e| {
        if matches!(
            e,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
        ) {
            app.visible(true)
        }
    }));
    let icon = logo();
    TrayIconBuilder::new()
        .with_tooltip("QUANT")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_icon(tray_icon::Icon::from_rgba(icon.rgba, icon.width, icon.height).map_err(err)?)
        .build()
        .map_err(err)
}
fn logo() -> IconData {
    let img = image::load_from_memory(include_bytes!("../tray.png"))
        .unwrap()
        .into_rgba8();
    IconData {
        width: img.width(),
        height: img.height(),
        rgba: img.into_raw(),
    }
}
#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
struct Prefs {
    en: bool,
    compact: bool,
    /// The window has any size and no Compact button.
    free_size: bool,
    pinned: bool,
    toured: bool,
    greeting: bool,
    check_updates: bool,
    show_record: bool,
    show_clips: bool,
    /// The stopwatch on the screen, above other windows.
    watch: stopwatch::Look,
    quit_on_close: bool,
    /// YouTube downloads use the sign-in from Firefox.
    firefox: bool,
    favs: HashSet<String>,
    favorite_folders: std::collections::BTreeSet<String>,
    favorite_locations: HashMap<String, String>,
    notes: HashMap<String, String>,
    options: HashMap<String, String>,
    folder: PathBuf,
    record: capture::Options,
    resume: [bool; 2],
    reveal_result: bool,
    positions: [Option<[f32; 2]>; 2],
    size: [f32; 2],
    compact_size: [f32; 2],
    plan: clicker::Plan,
    category: usize,
    group: usize,
    display: display::Settings,
    sorter: sorter::Config,
    mobile: connect::Settings,
    suite: suite::Settings,
    mic_trim: HashMap<String, mixer::Trim>,
    mic_extra: HashMap<String, f32>,
    narration: narration::Settings,
    limit: limiter::Settings,
    look: look::Settings,
    shot: shot::Settings,
    /// Sound lines from apps and microphones to outputs.
    lines: Vec<mixer::router::Line>,
    assistant: assistant::Settings,
    /// The version that last ran, to say once that QUANT was updated.
    seen: String,
}
impl Default for Prefs {
    fn default() -> Self {
        let original = dir()
            .parent()
            .unwrap()
            .join("cz.vectra.desktop/folder.json");
        let folder = fs::read(original)
            .ok()
            .and_then(|b| serde_json::from_slice::<PathBuf>(&b).ok())
            .filter(|p| p.is_absolute() && p.is_dir())
            .unwrap_or_else(|| user_folder(false).join("QUANT"));
        Self {
            en: false,
            compact: true,
            free_size: true,
            check_updates: true,
            pinned: false,
            toured: true,
            greeting: true,
            show_record: true,
            show_clips: false,
            watch: Default::default(),
            folder,
            quit_on_close: false,
            firefox: false,
            favs: Default::default(),
            favorite_folders: Default::default(),
            favorite_locations: Default::default(),
            notes: Default::default(),
            options: Default::default(),
            record: Default::default(),
            resume: [false, true],
            reveal_result: false,
            positions: [None, None],
            size: [980., 660.],
            compact_size: [476., 300.],
            plan: clicker::Plan {
                points: vec![],
                button: "left".into(),
                interval: 100,
                cycles: 0,
                countdown: 3,
                double: false,
                stop: clicker::default_stop(),
                key: clicker::default_key(),
                text: String::new(),
                enter: false,
            },
            category: 0,
            group: 0,
            display: Default::default(),
            sorter: Default::default(),
            mobile: Default::default(),
            suite: Default::default(),
            mic_trim: Default::default(),
            mic_extra: Default::default(),
            narration: Default::default(),
            limit: Default::default(),
            look: Default::default(),
            shot: Default::default(),
            lines: Default::default(),
            assistant: Default::default(),
            seen: String::new(),
        }
    }
}
fn catalog(en: bool) -> Vec<V> {
    serde_json::from_str::<Vec<V>>(if en {
        include_str!("../ui/en.json")
    } else {
        include_str!("../ui/cs.json")
    })
    .unwrap()
    .into_iter()
    .filter(|item| item["disabled"] != true)
    .collect()
}
struct App {
    a: AppHandle,
    rx: mpsc::Receiver<Event>,
    tray: Option<tray_icon::TrayIcon>,
    p: Prefs,
    last: Prefs,
    /// The settings that could not be saved, and when.
    unsaved: Option<(Prefs, Instant)>,
    page: String,
    selected: usize,
    search: String,
    searching: bool,
    /// The language and the words of every tool.
    finder: Option<(bool, quant::search::Index)>,
    items: Vec<V>,
    icons: HashMap<String, TextureHandle>,
    deps: std::collections::BTreeMap<&'static str, Vec<&'static str>>,
    notice: String,
    tool: tools::Form,
    tabs: tabs::Tabs,
    rescue: rescue::Files,
    limiter: limiter::Panel,
    netcheck: quant::netcheck::Test,
    busy: bool,
    cancel: Arc<AtomicBool>,
    paths: Vec<PathBuf>,
    record: record::Panel,
    preview: Option<media::Preview>,
    lib: Vec<engine::Entry>,
    delete: Option<usize>,
    files: media::FileUI,
    auto: bool,
    updates: updates::Panel,
    guide: welcome::Guide,
    hello: bool,
    first: bool,
    sync_visible: bool,
    countdown: tools::Clock,
    drag: desktop::Drag,
    display: display::Panel,
    click_session: clicker::Session,
    mixer: mixer::Panel,
    phone: phone::Panel,
    suite: suite::Panel,
    vision: vision::Panel,
    isolate: isolate::Panel,
    upscale: upscale::Panel,
    ontop: ontop::Panel,
    awake: awake::Panel,
    rename: rename::Panel,
    inuse: inuse::Panel,
    ruler: ruler::Panel,
    setup: setup::Panel,
    vpn: vpn::Panel,
    storage: storage::Panel,
    indicators: Arc<Mutex<overlay::Badge>>,
    voice: voice::Panel,
    narration: narration::Panel,
    connect: connect::Panel,
    sorter: sorter::Panel,
    share: share::Panel,
    shot: shot::Panel,
    /// Switch between the two layouts after this frame.
    flip: bool,
    symbols: symbols::Panel,
    assistant: assistant::Panel,
    cover: cover::Panel,
    /// Mode and scale of the size limits that Windows currently enforces.
    limits: Option<(bool, bool, f32)>,
}
impl App {
    fn new(cc: &eframe::CreationContext, p: Prefs) -> Self {
        let hwnd = match cc.window_handle().unwrap().as_raw() {
            RawWindowHandle::Win32(h) => h.hwnd.get(),
            _ => unreachable!(),
        };
        let (tx, rx) = mpsc::channel();
        use eframe::glow::{HasContext, VENDOR};
        let vendor = cc.gl.as_ref().map(|gl| unsafe { gl.get_parameter_string(VENDOR) });
        let bare = resize::draws_below_caption(&vendor.unwrap_or_default());
        resize::attach(hwnd, &cc.egui_ctx, bare);
        // Unsupported DWM preferences are ignored on older Windows versions.
        unsafe {
            use windows_sys::Win32::Graphics::Dwm::*;
            for (attr, value) in [
                (DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND),
                (DWMWA_BORDER_COLOR, 0x302b2b),
            ] {
                let _ = DwmSetWindowAttribute(
                    hwnd as _,
                    attr as _,
                    std::ptr::addr_of!(value).cast(),
                    std::mem::size_of_val(&value) as u32,
                );
            }
            // winit subscribes to raw mouse input, which wakes the UI thread at
            // the mouse polling rate. Window messages still carry the cursor.
            use windows_sys::Win32::UI::Input::*;
            let mouse = RAWINPUTDEVICE {
                usUsagePage: 1,
                usUsage: 2,
                dwFlags: RIDEV_REMOVE,
                hwndTarget: std::ptr::null_mut(),
            };
            RegisterRawInputDevices(&mouse, 1, size_of::<RAWINPUTDEVICE>() as u32);
        }
        let a = AppHandle {
            ctx: cc.egui_ctx.clone(),
            hwnd,
            tx,
            hub: Default::default(),
            folder: Arc::new(Mutex::new(p.folder.clone())),
            quit: Default::default(),
            intent: Arc::new(Mutex::new(read("intent"))),
        };
        let icons = if autostart_launch() {
            HashMap::new()
        } else {
            layout::theme(&a.ctx)
        };
        look::apply(&a.ctx, &p.look, hwnd);
        let tray = tray(&a, p.en).ok();
        let h = a.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |ev| capture::shortcut(&h, ev)));
        capture::finish_on_session_end(hwnd, &a.hub);
        let folder = p.folder.clone();
        std::thread::spawn(move || engine::tidy(&folder));
        let mut app = Self {
            items: catalog(p.en),
            last: p.clone(),
            unsaved: None,
            p,
            rx,
            a,
            tray,
            icons,
            selected: 0,
            page: String::new(),
            search: String::new(),
            searching: false,
            finder: None,
            notice: String::new(),
            tool: Default::default(),
            tabs: Default::default(),
            rescue: Default::default(),
            limiter: Default::default(),
            netcheck: Default::default(),
            busy: false,
            cancel: Default::default(),
            paths: vec![],
            preview: None,
            lib: vec![],
            delete: None,
            files: Default::default(),
            updates: Default::default(),
            guide: Default::default(),
            hello: false,
            auto: claim_autostart(),
            record: Default::default(),
            deps: engine::dependencies(),
            first: true,
            sync_visible: autostart_launch(),
            countdown: Default::default(),
            display: Default::default(),
            click_session: Default::default(),
            mixer: Default::default(),
            phone: Default::default(),
            suite: Default::default(),
            vision: Default::default(),
            isolate: Default::default(),
            upscale: Default::default(),
            ontop: Default::default(),
            awake: Default::default(),
            rename: Default::default(),
            inuse: Default::default(),
            ruler: Default::default(),
            setup: Default::default(),
            vpn: Default::default(),
            storage: Default::default(),
            indicators: Default::default(),
            voice: Default::default(),
            narration: Default::default(),
            connect: Default::default(),
            sorter: Default::default(),
            share: Default::default(),
            shot: Default::default(),
            flip: false,
            symbols: Default::default(),
            assistant: Default::default(),
            cover: Default::default(),
            limits: None,
            drag: Default::default(),
        };
        app.page = "tools".into();
        if app.p.look.start != "tools" && ["favorites", "library", "clipping", "capture"].contains(&app.p.look.start.as_str()) {
            let start = app.p.look.start.clone();
            app.go(&start);
        }
        if let Some(id) = desktop::requested() {
            app.open_id(&id);
        }
        app.a.hub.set_mic_extra(&app.p.mic_extra);
        app.suite.init(&app.p.suite);
        app.suite.sync(&app.a, &mut app.p, String::new(), None);
        app.setup();
        display::start(&app.p.display);
        if !app.p.toured {
            app.guide.start();
        }
        app.hello = hello_launch(&app.p) && !app.guide.open;
        let version = env!("CARGO_PKG_VERSION");
        if app.p.toured && !app.guide.open && app.p.seen != version {
            app.updates.updated = true;
        }
        app.p.seen = version.into();
        app.configure_indicators();
        app.vpn.resume(&app.a.ctx, app.p.en);
        overlay::watch(app.a.clone(), app.indicators.clone());
        if app.tray.is_none() {
            app.notice = layout::tr(
                app.p.en,
                "Ikona v liště není dostupná. Křížek aplikaci ukončí.",
                "Tray unavailable. Closing the window quits the app.",
            )
            .into()
        }
        if autostart_launch() && !app.notice.is_empty() {
            app.a.visible(true)
        }
        app
    }
    fn events(&mut self) {
        self.open_requested();
        while let Ok((id, v)) = self.rx.try_recv() {
            match id {
                "open-tool" => self.open_id(v.as_str().unwrap_or_default()),
                "mode" if self.preview.is_none() => self.toggle(),
                "suite" => self.suite_event(v.as_str().unwrap_or_default()),
                "suite-error" => self.notice = v.as_str().unwrap_or_default().into(),
                "shot" => self.shot_event(v),
                "deck-pulse" => self.suite.snapshot(),
                "click-point" => self.p.plan.points.push(clicker::Point {
                    x: v[0].as_i64().unwrap() as _,
                    y: v[1].as_i64().unwrap() as _,
                    delay: self.p.plan.interval,
                    button: None,
                }),
                "click-count" => self.click_session.countdown = v.as_u64().unwrap_or(0),
                "click-progress" => self.click_session.done = v.as_u64().unwrap_or(0),
                "click-end" => {
                    let s = &mut self.click_session;
                    let en = self.p.en;
                    s.status = if s.picking {
                        format!(
                            "{} · {}/100",
                            layout::tr(en, "Výběr dokončen", "Selection finished"),
                            self.p.plan.points.len()
                        )
                    } else {
                        format!(
                            "{} · {}",
                            layout::tr(en, "Hotové kroky", "Steps completed"),
                            s.done
                        )
                    };
                    s.running = false;
                    s.picking = false;
                    s.countdown = 0;
                    if let Some(msg) = v.as_str().filter(|s| !s.is_empty()) {
                        self.notice = record::message(en, msg);
                    }
                }
                "capture-warning" => {
                    self.notice = record::message(self.p.en, v.as_str().unwrap_or(""))
                }
                "capture-saved" => {
                    if self.delete.is_none()
                        && self.files.rename.is_none()
                        && self.notice.is_empty()
                    {
                        self.success(layout::tr(
                            self.p.en,
                            "Uloženo do knihovny",
                            "Saved to library",
                        ));
                    }
                    self.files.dirty = true;
                }
                "trash-done" => {
                    self.files.pending = false;
                    self.files.dirty = true;
                    let (total, failed, msg): (usize, usize, String) =
                        serde_json::from_value(v).unwrap_or_default();
                    self.trashed(total, failed, &msg)
                }
                "result" => {
                    let paths: Vec<PathBuf> = serde_json::from_value(v[1].clone()).unwrap_or_default();
                    let notice = record::message(self.p.en, v[2].as_str().unwrap_or(""));
                    self.files.dirty = true;
                    if v[0] != self.tabs.current() {
                        self.tabs.finish(v[0].as_u64().unwrap_or(0), paths, notice);
                        continue;
                    }
                    self.busy = false;
                    self.paths = paths;
                    self.notice = notice;
                    if self.notice.is_empty() && !self.paths.is_empty() {
                        self.success(layout::tr(self.p.en, "Hotovo", "Done"))
                    }
                    if self.p.reveal_result
                        && let Some(file) = self.paths.last()
                        && let Err(e) = system::explore(file, true)
                    {
                        self.notice = record::message(self.p.en, &e);
                    }
                }
                "sources" => self.record.sources = serde_json::from_value(v).ok(),
                "bind-side" => self.side(v),
                _ => {}
            }
        }
    }
    fn configure_indicators(&self) {
        *self.indicators.lock().unwrap() = (
            self.p.show_record,
            self.p.show_clips,
            self.p.en,
            self.p.record.monitor,
            self.p.look.corner,
            self.p.look.badge_alpha(),
        );
        stopwatch::configure(self.p.watch, self.p.en);
        desktop::configure(&self.a, self.p.en);
        sidebar::configure(&self.a, self.p.en);
        shot::configure(&self.p.shot, self.p.record.sounds, self.p.en);
        ontop::configure(self.p.en);
        mixer::router::configure(&self.a, &self.p.lines);
    }
    fn persist(&mut self) {
        // The size changes with every step of a drag. Save it once, at the end.
        if resize::ACTIVE.load(SeqCst) && !self.a.quit.load(SeqCst) {
            return;
        }
        self.suite.persist_paths(&mut self.p.suite);
        if self.p != self.last && !self.waiting() {
            self.configure_indicators();
            if self.p.en != self.last.en
                && let Some(tray) = &self.tray
                && let Ok(menu) = tray_menu(self.p.en)
            {
                tray.set_menu(Some(Box::new(menu)));
            }
            // A dragged slider changes the value in every frame. Save it once, at the end.
            if self.a.ctx.input(|i| i.pointer.any_down()) && !self.a.quit.load(SeqCst) {
                return;
            }
            self.save(|p| write("preferences", p));
        }
    }
    /// A failed save of these settings was a moment ago.
    fn waiting(&self) -> bool {
        !self.a.quit.load(SeqCst) && self.unsaved.as_ref().is_some_and(|(p, at)| *p == self.p && at.elapsed() < Duration::from_secs(5))
    }
    /// A file that cannot be written, such as a read-only one, is not tried in every frame.
    fn save(&mut self, write: impl FnOnce(&Prefs) -> Result<()>) {
        if self.waiting() {
            return;
        }
        match write(&self.p) {
            Ok(_) => (self.last, self.unsaved) = (self.p.clone(), None),
            Err(e) => (self.unsaved, self.notice) = (Some((self.p.clone(), Instant::now())), e),
        }
    }
}
impl eframe::App for App {
    fn clear_color(&self, _: &eframe::egui::Visuals) -> [f32; 4] {
        if layout::glass() { [0.; 4] } else { layout::BG.to_normalized_gamma_f32() }
    }
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        eframe::SMOOTH.store(false, SeqCst);
        self.events();
        self.share.poll(ctx);
        self.sorter.poll(ctx);
        self.storage.poll(self.p.en);
        self.phone.expire(self.p.en);
        if !self.connect.active() && self.suite.portal.sharing() {
            self.suite.portal.stop();
        }
        let activity = if self.suite.portal.sharing() {
            self.suite.portal.activity(self.p.en)
        } else if self.phone.sharing() {
            self.phone.activity(self.p.en)
        } else if self.busy || self.tabs.busy() || self.suite.working() {
            layout::tr(self.p.en, "Zpracovávám…", "Processing…").into()
        } else {
            String::new()
        };
        let progress = self
            .suite
            .portal
            .progress()
            .or_else(|| self.phone.progress());
        self.suite.sync(&self.a, &mut self.p, activity, progress);
        self.mixer
            .receive(&mut self.p.mic_trim, &mut self.p.mic_extra, &self.a.hub);
        if ctx.input(|i| i.viewport().close_requested()) {
            self.limiter.leave();
            self.netcheck.stop();
            self.phone.stop();
            self.voice.stop();
            self.connect.stop();
            self.vision.pause();
            self.mixer.stop_listening();
            self.close_preview();
            self.cancel_bind();
            if self.tray.is_some() && !self.p.quit_on_close && !self.a.quit.load(SeqCst) {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.a.visible(false)
            } else {
                return;
            }
        }
        if (!self.first || autostart_launch())
            && !self.a.quit.load(SeqCst)
            && unsafe { IsWindowVisible(self.a.hwnd as _) == 0 || IsIconic(self.a.hwnd as _) != 0 }
        {
            self.first = false;
            self.mixer.stop_listening();
            if self.phone.sharing() {
                if unsafe { IsWindowVisible(self.a.hwnd as _) == 0 } {
                    self.phone.stop();
                } else {
                    self.phone.leave();
                }
            }
            capture::typing(false);
            self.narration.idle();
            self.assistant.idle();
            self.persist();
            return;
        }
        if self.icons.is_empty() {
            self.icons = layout::theme(ctx);
            look::apply(ctx, &self.p.look, self.a.hwnd);
            ctx.request_repaint();
            return;
        }
        // A second launch may have restored this HWND outside winit.
        if self.sync_visible && !self.a.quit.load(SeqCst) {
            self.sync_visible = false;
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        }
        self.draw(ctx);
        if !self.guide.open && !self.hello {
            let capture = self.a.hub.view();
            let busy = self.busy
                || self.tabs.busy()
                || capture.recording
                || capture.saving > 0
                || self.share.active()
                || self.phone.sharing()
                || self.suite.working()
                || self.storage.scanning()
                || self.storage.recycling()
                || self.connect.active()
                || self.narration.recording()
                || self.sorter.working()
                // An update would unpin windows and let the PC sleep.
                || ontop::active()
                || awake::active();
            self.updates
                .tick(ctx, self.p.en, self.p.check_updates, busy);
            if self.updates.installing {
                self.a.quit.store(true, SeqCst);
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
        capture::typing(ctx.wants_keyboard_input() && ctx.input(|i| i.focused));
        self.narration.idle();
        self.assistant.idle();
        self.persist();
        self.first = false;
    }
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.voice.stop();
        self.narration.stop();
        self.upscale.stop();
        self.connect.stop();
        self.setup.stop();
        self.vpn.stop();
        self.phone.stop();
        self.mixer.stop_listening();
        self.a.quit.store(true, SeqCst);
        clicker::click_stop();
        cover::hide();
        ontop::release();
        awake::stop();
        self.cancel.store(true, SeqCst);
        self.tabs.cancel();
        capture::shutdown(&self.a.hub);
        let _ = Keys.unregister_all();
        self.persist()
    }
}
fn autostart_launch() -> bool {
    std::env::args_os().any(|a| a == "--autostart")
}
// Windows starts QUANT with a visible welcome window unless it was turned off.
fn hello_launch(p: &Prefs) -> bool {
    autostart_launch() && p.greeting && !std::env::args_os().any(|a| a == "--updated")
}
// An older copy, such as a portable or build folder, may own the startup
// entry. The installed QUANT takes it over so Windows starts the current version.
fn claim_autostart() -> bool {
    let Some(command) = system::autostart("QUANT") else {
        return false;
    };
    let (Ok(exe), Some(local)) = (std::env::current_exe(), std::env::var_os("LOCALAPPDATA")) else {
        return true;
    };
    let installed = PathBuf::from(local).join(r"Programs\QUANT\QUANT.exe");
    let own = exe.to_string_lossy().to_lowercase();
    if own == installed.to_string_lossy().to_lowercase() && !command.to_lowercase().contains(&own) {
        let _ = system::set_autostart("QUANT", Some(&format!(r#""{}" --autostart"#, exe.display())));
    }
    true
}
// A non-interactive package check for copied releases. Run before the
// single-instance check and preference loading, without starting capture.
fn check_bundle() -> bool {
    let tools = engine::tools();
    if !tools.is_dir()
        || !tools.join("u2netp.onnx").is_file()
        || catalog(true).len() != catalog(false).len()
    {
        return false;
    }
    for (name, args) in [
        ("ffmpeg.exe", &["-version"][..]),
        ("ffprobe.exe", &["-version"][..]),
        ("node.exe", &["--version"][..]),
        ("yt-dlp.exe", &["--ignore-config", "--version"][..]),
    ] {
        let mut cmd = engine::hidden(std::process::Command::new(tools.join(name)));
        if !cmd
            .args(args)
            .output()
            .is_ok_and(|out| out.status.success())
        {
            return false;
        }
    }
    use std::os::windows::ffi::OsStrExt;
    let dll = tools.join("onnxruntime.dll");
    let wide: Vec<_> = dll.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        use windows_sys::Win32::System::LibraryLoader::{
            LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LoadLibraryExW,
        };
        let lib = LoadLibraryExW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_DEFAULT_DIRS | LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        );
        if lib.is_null() {
            return false;
        }
        windows_sys::Win32::Foundation::FreeLibrary(lib);
    }
    true
}
/// The window of a QUANT that already runs. The class name comes from winit. Without
/// it a File Explorer window that shows a folder named QUANT counts as well.
fn running_window() -> windows_sys::Win32::Foundation::HWND {
    unsafe { FindWindowW(windows_sys::w!("Window Class"), windows_sys::w!("QUANT")) }
}
#[test]
fn other_windows_named_quant_are_not_quant() {
    let null = std::ptr::null_mut();
    unsafe {
        let other = CreateWindowExW(
            0, windows_sys::w!("STATIC"), windows_sys::w!("QUANT"), WS_POPUP, 0, 0, 0, 0,
            null, null, null, std::ptr::null(),
        );
        assert!(!other.is_null());
        assert_ne!(running_window(), other);
        DestroyWindow(other);
    }
}
#[test]
fn one_unreadable_setting_does_not_reset_the_others() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("preferences.json");
    let json = r#"{"en":true,"compact":"yes","favs":["mixer",7,"clicker"],
        "notes":{"mixer":"loud","ocr":null},"look":{"order":"newer","corner":2},
        "positions":[[10.0,20.0],[null,null]],"resume":[true,false]}"#;
    let text = ["\u{feff}", json].concat();
    fs::write(&path, &text).unwrap();
    let p: Prefs = read_file(&path);
    assert!(p.en && p.compact);
    assert_eq!(p.favs, HashSet::from(["mixer".into(), "clicker".into()]));
    assert_eq!(p.notes, HashMap::from([("mixer".into(), "loud".into())]));
    assert_eq!((p.look.corner, p.positions, p.resume), (2, [Some([10., 20.]), None], [true, false]));
    assert_eq!(fs::read_to_string(folder.path().join("preferences.broken.json")).unwrap(), text);
}
#[test]
fn settings_that_could_not_be_read_are_not_overwritten() {
    use std::os::windows::fs::OpenOptionsExt;
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("intent.json");
    fs::write(&path, b"[true,true]").unwrap();
    // Another program, such as a backup, holds the file while QUANT starts.
    let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
    assert_eq!(read_file::<[bool; 2]>(&path), [false, false]);
    drop(lock);
    assert!(write_to(folder.path(), "intent", &[false, true]).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"[true,true]");
    // After the next read that works, saving works again.
    assert_eq!(read_file::<[bool; 2]>(&path), [true, true]);
    write_to(folder.path(), "intent", &[false, true]).unwrap();
}
#[test]
fn a_file_that_is_held_for_a_moment_is_still_read() {
    use std::os::windows::fs::OpenOptionsExt;
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("intent.json");
    fs::write(&path, b"[true,true]").unwrap();
    let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        drop(lock);
    });
    assert_eq!(read_file::<[bool; 2]>(&path), [true, true]);
    release.join().unwrap();
}
#[test]
fn a_byte_order_mark_or_a_cut_file_is_handled() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("intent.json");
    fs::write(&path, b"\xef\xbb\xbf[true,false]").unwrap();
    assert_eq!(read_file::<[bool; 2]>(&path), [true, false]);
    assert!(!folder.path().join("intent.broken.json").exists());
    fs::write(&path, b"[tr").unwrap();
    assert_eq!(read_file::<[bool; 2]>(&path), [false, false]);
    assert_eq!(fs::read(folder.path().join("intent.broken.json")).unwrap(), b"[tr");
}
fn main() -> eframe::Result {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--limiter")) {
        std::process::exit(limiter::worker());
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(firewall::ARGUMENT)) {
        std::process::exit(firewall::allow());
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(isolate::ARGUMENT)) {
        std::process::exit(isolate::command());
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(setup::helper::ARGUMENT)) {
        std::process::exit(setup::helper::command());
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(vpn::guard::ARGUMENT)) {
        std::process::exit(vpn::guard::command());
    }
    if std::env::args_os().any(|a| a == "--check-package") {
        std::process::exit(if check_bundle() { 0 } else { 2 });
    }
    let title = "QUANT";
    unsafe {
        let mut h = running_window();
        // The installer starts the new version with --updated. A copy that
        // still runs from before the update is closed, so the new one opens.
        if !h.is_null() && std::env::args_os().any(|a| a == "--updated") {
            use windows_sys::Win32::{Foundation::CloseHandle, System::Threading::*};
            let mut pid = 0;
            GetWindowThreadProcessId(h, &mut pid);
            let old = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
            if !old.is_null() {
                TerminateProcess(old, 0);
                WaitForSingleObject(old, 5000);
                CloseHandle(old);
            }
            h = running_window();
        }
        if !h.is_null() {
            if autostart_launch() {
                return Ok(());
            }
            if let Some(id) = desktop::requested() {
                desktop::hand_over(h, &id);
            }
            ShowWindowAsync(h, SW_RESTORE);
            SetForegroundWindow(h);
            return Ok(());
        }
    }
    import_legacy();
    updates::clear_staged();
    rename::recover(&dir()); // from rename.rs: takes back a rename that a crash cut off
    let mut p: Prefs = read("preferences");
    if !dir().join("preferences.json").exists() || std::env::args_os().any(|a| a == "--first-run") {
        p.toured = false;
    }
    p.folder = system::shell_path(&p.folder);
    let (min, max) = resize::limits(p.compact, p.free_size);
    glass::READY.store(p.look.glass, SeqCst);
    let mut viewport = ViewportBuilder::default()
        .with_title(title)
        .with_visible(!autostart_launch() || hello_launch(&p))
        .with_icon(logo())
        .with_transparent(p.look.glass)
        .with_decorations(false)
        .with_resizable(true)
        .with_maximize_button(!p.compact || p.free_size)
        .with_min_inner_size(min)
        .with_inner_size(resize::fit(p.compact, p.free_size, if p.compact { p.compact_size } else { p.size }));
    if p.compact && !p.free_size {
        viewport = viewport.with_max_inner_size(max);
    }
    if p.pinned {
        viewport = viewport.with_always_on_top()
    }
    if let Some(pos) = p.positions[p.compact as usize] {
        let displays = monitors();
        if displays.iter().any(|d| {
            pos[0] + 120.0 > d.left as f32
                && pos[0] < d.right as f32 - 36.0
                && pos[1] >= d.top as f32 - 8.0
                && pos[1] < d.bottom as f32 - 36.0
        }) {
            viewport = viewport.with_position(pos)
        }
    }
    let en = p.en;
    let result = eframe::run_native(
        title,
        eframe::NativeOptions {
            viewport,
            multisampling: 0,
            ..Default::default()
        },
        Box::new(move |cc| Ok(Box::new(App::new(cc, p)))),
    );
    // Nobody wants this message at every start of Windows.
    if let Err(error) = &result && !autostart_launch() {
        say_why_it_does_not_start(en, &error.to_string());
    }
    result
}
/// Without a graphics driver there is no window that could explain the problem.
fn say_why_it_does_not_start(en: bool, error: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW};
    let text = layout::tr(
        en,
        "QUANT nemohl otevřít svoje okno. Potřebuje ovladač grafické karty s OpenGL 2 nebo novějším. Nainstaluj nebo aktualizuj ho ze stránek výrobce karty nebo přes Windows Update a spusť QUANT znovu.",
        "QUANT could not open its window. It needs a graphics driver with OpenGL 2 or newer. Install or update it from the website of the card's maker or with Windows Update, then start QUANT again.",
    );
    let text = system::wide(&format!("{text}\n\n{error}"));
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), system::wide("QUANT").as_ptr(), MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST) };
}

#[cfg(test)]
mod headless;
#[test]
fn two_savers_never_leave_half_a_file() {
    let folder = tempfile::tempdir().unwrap();
    let d = folder.path();
    write_to(d, "s", &vec![1u32]).unwrap();
    std::thread::scope(|scope| {
        let writers = [10, 20000].map(|n| scope.spawn(move || (0..200).filter(|_| write_to(d, "s", &vec![7u32; n]).is_err()).count()));
        let mut half = 0;
        while !writers.iter().all(|w| w.is_finished()) {
            if let Ok(bytes) = fs::read(d.join("s.json")) {
                half += serde_json::from_slice::<Vec<u32>>(&bytes).is_err() as usize;
            }
        }
        assert_eq!((half, writers.map(|w| w.join().unwrap())), (0, [0, 0]));
    });
    // Nothing is left behind, not even after a save that failed.
    let path = d.join("s.json");
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions.clone()).unwrap();
    assert!(write_to(d, "s", &vec![3u32]).is_err());
    assert_eq!(fs::read_dir(d).unwrap().count(), 1);
    permissions.set_readonly(false);
    fs::set_permissions(&path, permissions).unwrap();
}
#[test]
fn a_save_that_fails_is_not_repeated_in_every_frame() {
    let mut app = headless::mock();
    app.p.en = !app.p.en;
    let mut writes = 0;
    let mut frames = |app: &mut App| {
        for _ in 0..100 {
            app.save(|_| {
                writes += 1;
                Err("denied".into())
            });
        }
        writes
    };
    assert_eq!(frames(&mut app), 1);
    // Another change is tried at once.
    app.p.en = !app.p.en;
    assert_eq!(frames(&mut app), 2);
}

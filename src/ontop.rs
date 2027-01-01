//! Always on top: keeps a chosen window above the others, from a list or with a
//! shortcut for the active window. QUANT unpins its windows when it quits.
use super::{
    AppHandle, capture, controls,
    layout::{MUTED, RED, tr},
    overlay, shot,
};
use eframe::egui::*;
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ACCESS_DENIED, GetLastError, POINT, RECT},
    Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
    UI::WindowsAndMessaging::*,
};

/// Windows that QUANT pinned, with their process to notice a handle used again.
static PINNED: Mutex<Vec<(usize, u32)>> = Mutex::new(Vec::new());
/// The shortcut answers while the main window is hidden and its UI is asleep.
static ENGLISH: AtomicBool = AtomicBool::new(false);
pub fn configure(en: bool) {
    ENGLISH.store(en, SeqCst);
}

#[derive(Debug, PartialEq)]
pub enum Refused {
    Gone,
    Hung,
    /// A program with administrator rights does not take orders from QUANT.
    Denied,
}
impl Refused {
    fn text(&self, en: bool) -> &'static str {
        match self {
            Self::Gone => tr(en, "Okno už neexistuje.", "The window no longer exists."),
            Self::Hung => tr(en, "Okno neodpovídá.", "The window does not respond."),
            Self::Denied => tr(
                en,
                "Okno to odmítlo. Nejspíš běží jako správce.",
                "The window refused. It probably runs as administrator.",
            ),
        }
    }
}

fn process_of(window: usize) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window as _, &mut pid) };
    pid
}
fn on_top(window: usize) -> bool {
    unsafe { GetWindowLongW(window as _, GWL_EXSTYLE) & WS_EX_TOPMOST as i32 != 0 }
}
/// Moves a window to the topmost ones or back and checks that it went.
fn place(window: usize, on: bool) -> Result<(), Refused> {
    let order = |on: bool| {
        let level = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
        if unsafe { SetWindowPos(window as _, level, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) } != 0 {
            return Ok(());
        }
        Err(match unsafe { GetLastError() } {
            ERROR_ACCESS_DENIED => Refused::Denied,
            _ => Refused::Gone,
        })
    };
    order(on)?;
    // Now and then Windows drops the change without a word. The way back and
    // there again gets it through.
    for _ in 0..10 {
        if on_top(window) == on {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(15));
        order(!on)?;
        order(on)?;
    }
    if on_top(window) == on { Ok(()) } else { Err(Refused::Denied) }
}
/// Puts a window above the others, or back among them.
pub fn set(window: usize, on: bool) -> Result<(), Refused> {
    let pid = process_of(window);
    if pid == 0 {
        return Err(Refused::Gone);
    }
    // Moving a window waits for its program.
    if unsafe { IsHungAppWindow(window as _) } != 0 {
        return Err(Refused::Hung);
    }
    let mut pinned = PINNED.lock().unwrap();
    // A window that was on top already is not ours to put back later.
    if on && on_top(window) {
        return Ok(());
    }
    place(window, on)?;
    pinned.retain(|p| p.0 != window);
    if on {
        pinned.push((window, pid));
    }
    Ok(())
}
/// True while QUANT keeps a window on top.
pub fn active() -> bool {
    PINNED.lock().unwrap().iter().any(|&(window, pid)| process_of(window) == pid)
}
/// Unpins everything that QUANT pinned.
pub fn release() {
    for (window, pid) in PINNED.lock().unwrap().drain(..) {
        if process_of(window) == pid && unsafe { IsHungAppWindow(window as _) } == 0 {
            let _ = place(window, false);
        }
    }
}

fn title(window: usize) -> String {
    let mut text = [0u16; 256];
    let n = unsafe { GetWindowTextW(window as _, text.as_mut_ptr(), text.len() as i32) };
    String::from_utf16_lossy(&text[..n.max(0) as usize])
}
/// The desktop, the taskbar and QUANT itself stay as they are.
fn fixed(window: usize) -> bool {
    let mut class = [0u16; 64];
    let n = unsafe { GetClassNameW(window as _, class.as_mut_ptr(), class.len() as i32) };
    let class = String::from_utf16_lossy(&class[..n.max(0) as usize]);
    window == 0
        || process_of(window) == std::process::id()
        || ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&class.as_str())
}
/// Pins or unpins the window in front and says so at the top of its screen.
pub fn toggle_active(app: &AppHandle) {
    let window = unsafe { GetAncestor(GetForegroundWindow(), GA_ROOT) } as usize;
    let ctx = app.ctx.clone();
    std::thread::spawn(move || {
        let en = ENGLISH.load(SeqCst);
        let on = !on_top(window);
        let label = if fixed(window) {
            tr(en, "Tohle okno připnout nejde", "This window cannot be pinned").to_owned()
        } else {
            match set(window, on) {
                Ok(()) if on => format!("{}: {}", tr(en, "Navrchu", "On top"), title(window)),
                Ok(()) => format!("{}: {}", tr(en, "Už není navrchu", "No longer on top"), title(window)),
                Err(e) => e.text(en).to_owned(),
            }
        };
        ctx.request_repaint();
        let mut r = RECT::default();
        unsafe { GetWindowRect(window as _, &mut r) };
        let centre = POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 };
        let mut note = overlay::Banner::new();
        note.show(&label, 3, shot::monitor_at(centre), true);
        std::thread::sleep(Duration::from_millis(1600));
    });
}

/// Open windows that can be seen or restored, the front one first.
fn windows() -> Vec<(usize, String, bool)> {
    capture::open_windows()
        .into_iter()
        .filter(|&(window, _)| unsafe {
            let mut cloaked = 0u32;
            DwmGetWindowAttribute(window as _, DWMWA_CLOAKED as _, (&mut cloaked as *mut u32).cast(), 4);
            // Overlays of games and drivers let clicks through.
            cloaked == 0 && GetWindowLongW(window as _, GWL_EXSTYLE) & WS_EX_TRANSPARENT as i32 == 0
        })
        .map(|(window, name)| (window, name, on_top(window)))
        .collect()
}
/// The title in one line, cut with … when it is wider than `width`.
fn fit(ui: &Ui, text: &str, width: f32) -> String {
    let line = controls::single_line(ui, text, controls::font(14., false), MUTED, width);
    line.rows.first().map(|r| r.glyphs.iter().map(|g| g.chr).collect()).unwrap_or_default()
}

#[derive(Default)]
pub struct Panel {
    list: Vec<(usize, String, bool)>,
    read: Option<Instant>,
    message: &'static str,
}
impl Panel {
    /// `live` is false without a real window, then the list is not read.
    pub fn ui(&mut self, ui: &mut Ui, en: bool, live: bool) {
        let t = |a, b| tr(en, a, b);
        if live {
            if self.read.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
                self.list = windows();
                self.read = Some(Instant::now());
            }
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        controls::hint(
            ui,
            t(
                "Zapnuté okno zůstane nad ostatními. Zkratka přepne právě aktivní okno. Po ukončení QUANTu se okna zase odepnou.",
                "A window that is switched on stays above the others. The shortcut switches the active window. Quitting QUANT unpins them.",
            ),
        );
        if !self.message.is_empty() {
            ui.colored_label(RED, self.message);
        }
        if self.list.is_empty() {
            ui.colored_label(MUTED, t("Žádná otevřená okna.", "No open windows."));
        }
        let width = ui.available_width() - 56.;
        for (window, name, on) in &mut self.list {
            let label = fit(ui, name, width);
            let changed = ui.push_id(*window, |ui| controls::switch(ui, on, &label)).inner;
            if changed {
                match set(*window, *on) {
                    Ok(()) => self.message = "",
                    Err(e) => {
                        self.message = e.text(en);
                        *on = !*on;
                    }
                }
            }
        }
    }
}
#[cfg(test)]
impl Panel {
    /// Example windows for the preview, without a look at this PC.
    pub fn demo(&mut self) {
        let window = |n: usize, name: &str, on| (n, name.to_owned(), on);
        self.list = vec![
            window(1, "Calculator", true),
            window(2, "Notes.txt - Notepad", false),
            window(3, "A very long title of a browser tab that does not fit into one line of this window at all - Browser", false),
            window(4, "Music", false),
        ];
    }
}
/// A window of this process, far outside every screen. Windows ignores the order
/// of a hidden window while another program is in front, so it counts as shown.
#[cfg(test)]
fn test_window() -> usize {
    unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, windows_sys::w!("STATIC"), windows_sys::w!("QUANT test"),
            WS_POPUP | WS_VISIBLE, -9000, -9000, 9, 9,
            std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null(),
        ) as usize
    }
}
#[test]
fn a_window_goes_on_top_and_back() {
    let (mine, other) = (test_window(), test_window());
    assert!(mine != 0 && other != 0 && !on_top(mine) && !active());
    set(mine, true).unwrap();
    assert!(on_top(mine) && active());
    set(mine, false).unwrap();
    assert!(!on_top(mine) && !active());
    // Quitting puts back only what QUANT pinned.
    place(other, true).unwrap();
    set(other, true).unwrap();
    set(mine, true).unwrap();
    release();
    assert!(!on_top(mine) && on_top(other) && !active());
    unsafe {
        DestroyWindow(mine as _);
        DestroyWindow(other as _);
    }
    assert_eq!(set(mine, true), Err(Refused::Gone));
    // QUANT's own windows and nothing at all are never taken by the shortcut.
    assert!(fixed(0));
}
/// The real case: the window belongs to another program, here a second copy of the test.
#[test]
fn a_window_of_another_program_goes_on_top() {
    use std::io::{BufRead, Read, Write};
    use std::process::{Command, Stdio};
    if std::env::var_os("QUANT_TEST_WINDOW").is_some() {
        println!("\nWINDOW {}", test_window());
        std::io::stdout().flush().unwrap();
        // Keeps answering until the first copy is done.
        std::thread::spawn(|| {
            let _ = std::io::stdin().read(&mut [0]);
            std::process::exit(0);
        });
        unsafe {
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                DispatchMessageW(&msg);
            }
        }
        return;
    }
    let mut child = quant::engine::hidden(Command::new(std::env::current_exe().unwrap()))
        .args(["a_window_of_another_program_goes_on_top", "--nocapture"])
        .env("QUANT_TEST_WINDOW", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let window: usize = lines.find_map(|l| l.unwrap().strip_prefix("WINDOW ").map(|n| n.parse().unwrap())).unwrap();
    assert_ne!(process_of(window), std::process::id());
    // Not through `set`, so the list of pinned windows stays with the test above.
    let pinned = (place(window, true), on_top(window));
    let released = (place(window, false), on_top(window));
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!((pinned, released), ((Ok(()), true), (Ok(()), false)));
}

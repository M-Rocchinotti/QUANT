//! Keep awake: holds off sleep, and optionally the screen saver and display off,
//! without changing the power plan. Windows forgets it when QUANT quits.
use super::{
    controls,
    layout::{self, MUTED, green, tr},
};
use eframe::egui::*;
use std::{
    sync::{
        Condvar, Mutex, Once,
        atomic::{AtomicU32, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};

/// Minutes of each choice. Zero lasts until it is turned off.
const CHOICES: [u64; 5] = [0, 30, 60, 120, 240];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Session {
    /// None: until it is turned off.
    pub until: Option<Instant>,
    pub display: bool,
}
impl Session {
    fn new(minutes: u64, display: bool, now: Instant) -> Self {
        let until = (minutes > 0).then(|| now + Duration::from_secs(minutes * 60));
        Self { until, display }
    }
    fn over(&self, now: Instant) -> bool {
        self.until.is_some_and(|end| now >= end)
    }
    /// Time left as 1:05:09 or 05:09, rounded up so it never shows zero early.
    fn left(&self, now: Instant) -> Option<String> {
        let left = self.until?.saturating_duration_since(now);
        let s = left.as_secs() + u64::from(left.subsec_nanos() > 0);
        Some(match s / 3600 {
            0 => format!("{:02}:{:02}", s / 60, s % 60),
            h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
        })
    }
}
/// What Windows is told for a session, or to forget the earlier one.
fn flags(session: Option<Session>) -> u32 {
    match session {
        None => ES_CONTINUOUS,
        Some(s) => ES_CONTINUOUS | ES_SYSTEM_REQUIRED | if s.display { ES_DISPLAY_REQUIRED } else { 0 },
    }
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static CHANGED: Condvar = Condvar::new();
static APPLIED: AtomicU32 = AtomicU32::new(0);
/// The request belongs to its thread, so one thread stays for the whole run.
fn keeper() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        std::thread::spawn(|| {
            let mut session = SESSION.lock().unwrap();
            loop {
                if session.is_some_and(|s| s.over(Instant::now())) {
                    *session = None;
                }
                let wanted = flags(*session);
                if APPLIED.load(SeqCst) != wanted && unsafe { SetThreadExecutionState(wanted) } != 0 {
                    APPLIED.store(wanted, SeqCst);
                }
                session = CHANGED.wait_timeout(session, Duration::from_millis(500)).unwrap().0;
            }
        });
    });
}
fn change(session: Option<Session>) {
    keeper();
    *SESSION.lock().unwrap() = session;
    CHANGED.notify_all();
}
pub fn start(minutes: u64, display: bool) {
    change(Some(Session::new(minutes, display, Instant::now())));
}
pub fn stop() {
    if current().is_some() {
        change(None);
    }
}
fn current() -> Option<Session> {
    SESSION.lock().unwrap().filter(|s| !s.over(Instant::now()))
}
pub fn active() -> bool {
    current().is_some()
}

#[derive(Default)]
pub struct Panel {
    choice: usize,
    display: bool,
}
impl Panel {
    pub fn ui(&mut self, ui: &mut Ui, en: bool) {
        let t = |a, b| tr(en, a, b);
        controls::hint(
            ui,
            t(
                "Počítač sám neusne a plán napájení se nemění. Uspání z nabídky a zavření víka fungují dál. Po ukončení QUANTu to skončí.",
                "The PC does not fall asleep by itself and the power plan stays. Sleep from the menu and closing the lid still work. Quitting QUANT ends it.",
            ),
        );
        let session = current();
        let now = Instant::now();
        let status = match session {
            None => t("Vypnuto", "Off").to_owned(),
            Some(s) => s.left(now).unwrap_or_else(|| t("Zapnuto", "On").to_owned()),
        };
        let area = ui.allocate_space(vec2(ui.available_width(), if controls::compact(ui) { 34. } else { 64. })).1;
        ui.painter().text(
            area.center(),
            Align2::CENTER_CENTER,
            status,
            controls::font(if controls::compact(ui) { 24. } else { 40. }, true),
            if session.is_some() { green() } else { MUTED },
        );
        let chosen = controls::tabs(
            ui,
            "awake",
            &mut self.choice,
            &[t("Bez limitu", "No limit"), "30 min", "1 h", "2 h", "4 h"],
        );
        let screen = controls::switch(ui, &mut self.display, t("Nechat zapnutou i obrazovku", "Keep the screen on too"));
        let minutes = CHOICES[self.choice.min(CHOICES.len() - 1)];
        if let Some(running) = session {
            // A new time counts from now. The screen switch leaves the end alone.
            if chosen {
                start(minutes, self.display);
            } else if screen {
                change(Some(Session { display: self.display, ..running }));
            }
            if layout::action_cell(ui, t("Vypnout", "Turn off"), false) {
                stop();
            }
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        } else if layout::primary(ui, t("Zapnout", "Turn on")) {
            start(minutes, self.display);
            ui.ctx().request_repaint();
        }
    }
}
#[test]
fn a_session_ends_on_time() {
    let now = Instant::now();
    let forever = Session::new(0, false, now);
    assert!(!forever.over(now + Duration::from_secs(1_000_000)) && forever.left(now).is_none());
    let half = Session::new(30, true, now);
    assert_eq!(half.left(now).unwrap(), "30:00");
    assert_eq!(half.left(now + Duration::from_millis(1)).unwrap(), "30:00");
    assert_eq!(half.left(now + Duration::from_secs(1741)).unwrap(), "00:59");
    assert!(!half.over(now + Duration::from_secs(1799)));
    assert!(half.over(now + Duration::from_secs(1800)));
    assert_eq!(half.left(now + Duration::from_secs(9999)).unwrap(), "00:00");
    assert_eq!(Session::new(240, false, now).left(now + Duration::from_secs(5)).unwrap(), "3:59:55");
    assert_eq!(flags(None), ES_CONTINUOUS);
    assert_eq!(flags(Some(forever)), ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
    assert_eq!(flags(Some(half)), ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
}
#[test]
fn the_keeper_thread_follows_start_and_stop() {
    let wait = |wanted: u32| {
        for _ in 0..300 {
            if APPLIED.load(SeqCst) == wanted {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    };
    // Without the display, so a test run never keeps a screen lit.
    start(30, false);
    assert!(active() && wait(ES_CONTINUOUS | ES_SYSTEM_REQUIRED));
    stop();
    assert!(!active() && wait(ES_CONTINUOUS));
    // A time that has passed turns itself off.
    start(30, false);
    assert!(wait(ES_CONTINUOUS | ES_SYSTEM_REQUIRED));
    change(Some(Session { until: Some(Instant::now()), display: false }));
    assert!(!active() && wait(ES_CONTINUOUS));
}

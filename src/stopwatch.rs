//! The stopwatch. It lives outside the window, so its shortcuts and the time on
//! the screen also work inside a game while QUANT is closed to the tray.
use super::*;
use layout::tr;

#[derive(Default, Clone)]
pub struct Watch {
    since: Option<Instant>,
    before: Duration,
    /// The total time at the end of each lap.
    laps: Vec<Duration>,
}
impl Watch {
    pub fn running(&self) -> bool {
        self.since.is_some()
    }
    pub fn at(&self, now: Instant) -> Duration {
        self.before + self.since.map_or(Duration::ZERO, |s| now.saturating_duration_since(s))
    }
    fn press(&mut self, key: Key, now: Instant) {
        let time = self.at(now);
        match key {
            Key::Toggle => match self.since {
                Some(_) => (self.since, self.before) = (None, time),
                None => self.since = Some(now),
            },
            Key::Lap if !time.is_zero() => self.laps.push(time),
            Key::Lap => {}
            Key::Reset => *self = Self::default(),
        }
    }
    /// Length of each lap and the total time at its end.
    pub fn laps(&self) -> Vec<(Duration, Duration)> {
        let starts = std::iter::once(&Duration::ZERO).chain(&self.laps);
        self.laps.iter().zip(starts).map(|(end, start)| (*end - *start, *end)).collect()
    }
}
#[derive(Clone, Copy)]
pub enum Key {
    Toggle,
    Lap,
    Reset,
}
struct Shared {
    watch: Watch,
    /// Time on the screen, English and the display.
    settings: (bool, bool, u32),
    /// Keeps a fresh zero visible for a moment.
    pressed: Option<Instant>,
    drawing: bool,
}
static SHARED: Mutex<Shared> = Mutex::new(Shared {
    watch: Watch { since: None, before: Duration::ZERO, laps: Vec::new() },
    settings: (false, false, 0),
    pressed: None,
    drawing: false,
});

pub fn now() -> Watch {
    SHARED.lock().unwrap().watch.clone()
}
pub fn configure(overlay: bool, en: bool, monitor: u32) {
    let mut shared = SHARED.lock().unwrap();
    shared.settings = (overlay, en, monitor);
    draw(&mut shared);
}
pub fn press(key: Key) {
    let now = Instant::now();
    let mut shared = SHARED.lock().unwrap();
    shared.watch.press(key, now);
    shared.pressed = Some(now);
    draw(&mut shared);
}
pub fn text(d: Duration) -> String {
    let s = d.as_secs();
    let hours = if s >= 3600 { format!("{}:", s / 3600) } else { String::new() };
    format!("{hours}{:02}:{:02}.{:02}", s / 60 % 60, s % 60, d.subsec_millis() / 10)
}
/// The time and the last three laps. None when there is nothing to show.
fn label(shared: &Shared, now: Instant) -> Option<String> {
    let (overlay, en, _) = shared.settings;
    let time = shared.watch.at(now);
    let fresh = shared.pressed.is_some_and(|p| now.saturating_duration_since(p) < Duration::from_secs(5));
    if !overlay || time.is_zero() && !fresh {
        return None;
    }
    let mut out = text(time);
    for (i, (lap, _)) in shared.watch.laps().iter().enumerate().rev().take(3) {
        out += &format!("\n{} {}   {}", tr(en, "Kolo", "Lap"), i + 1, text(*lap));
    }
    Some(out)
}
fn draw(shared: &mut Shared) {
    if shared.drawing || cfg!(test) || label(shared, Instant::now()).is_none() {
        return;
    }
    shared.drawing = true;
    std::thread::spawn(|| {
        let mut banner = overlay::Banner::new();
        loop {
            let (label, monitor, running) = {
                let mut shared = SHARED.lock().unwrap();
                let Some(label) = label(&shared, Instant::now()) else {
                    shared.drawing = false;
                    return;
                };
                (label, shared.settings.2, shared.watch.running())
            };
            let screens = monitors();
            if let Some(&screen) = screens.get(monitor as usize).or_else(|| screens.first()) {
                banner.show(&label, overlay::TIME, screen, true);
            }
            std::thread::sleep(Duration::from_millis(if running { 33 } else { 100 }));
        }
    });
}

#[test]
fn laps_pause_and_reset() {
    let start = Instant::now();
    let at = |s| start + Duration::from_secs(s);
    let mut w = Watch::default();
    w.press(Key::Lap, start);
    assert!(w.laps().is_empty());
    w.press(Key::Toggle, start);
    w.press(Key::Lap, at(10));
    w.press(Key::Toggle, at(12));
    // The pause does not count.
    w.press(Key::Toggle, at(100));
    w.press(Key::Lap, at(105));
    let s = Duration::from_secs;
    assert_eq!(w.laps(), [(s(10), s(10)), (s(7), s(17))]);
    let mut shared = Shared { watch: w, settings: (true, true, 0), pressed: None, drawing: false };
    assert_eq!(label(&shared, at(106)).unwrap(), "00:18.00\nLap 2   00:07.00\nLap 1   00:10.00");
    shared.watch.press(Key::Reset, at(107));
    assert!(!shared.watch.running() && shared.watch.laps().is_empty());
    assert_eq!(label(&shared, at(107)), None);
    // Right after a press the zero stays visible, but only with the switch on.
    shared.pressed = Some(at(107));
    assert_eq!(label(&shared, at(108)).unwrap(), "00:00.00");
    shared.settings.0 = false;
    assert_eq!(label(&shared, at(108)), None);
}
#[test]
fn hours_only_when_needed() {
    assert_eq!(text(Duration::from_millis(61_230)), "01:01.23");
    assert_eq!(text(Duration::from_secs(3600 * 11 + 5)), "11:00:05.00");
}
/// Shows the real window for a moment: `cargo test -- --ignored stopwatch_on_screen`.
#[test]
#[ignore]
fn stopwatch_on_screen() {
    let mut banner = overlay::Banner::new();
    let mut shared = Shared { watch: Watch::default(), settings: (true, true, 0), pressed: None, drawing: false };
    // Usually hidden from recordings. Here a picture of it helps.
    unsafe { SetWindowDisplayAffinity(FindWindowW(windows_sys::w!("QUANTBanner"), std::ptr::null()), WDA_NONE) };
    let start = Instant::now();
    shared.watch.press(Key::Toggle, start);
    while start.elapsed() < Duration::from_secs(4) {
        if shared.watch.laps.len() < start.elapsed().as_secs() as usize {
            shared.watch.press(Key::Lap, Instant::now());
        }
        banner.show(&label(&shared, Instant::now()).unwrap_or_default(), overlay::TIME, monitors()[0], true);
        std::thread::sleep(Duration::from_millis(33));
    }
}

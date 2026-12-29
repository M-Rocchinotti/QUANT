//! Sends the sound of an app or a microphone to more outputs, like cables on a
//! mixing desk. An app keeps its normal output and every line adds a copy, so
//! two apps can go to a virtual cable and still be heard in the headphones.
//! Virtual cables are drivers such as VB-CABLE. QUANT only uses installed ones.
use super::*;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Line {
    /// `app:<name>` or `mic:<device>`. Empty while the user still picks.
    pub from: String,
    /// The output device.
    pub to: String,
    pub level: u32,
    pub on: bool,
}
impl Default for Line {
    fn default() -> Self {
        Self { from: String::new(), to: String::new(), level: 100, on: true }
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Status {
    Playing,
    /// The app does not run or plays nothing yet.
    Waiting,
    /// The app already plays on that output. A copy would only be an echo.
    Same,
    Failed,
}
#[derive(Clone, Default, PartialEq)]
pub struct Choices {
    pub sources: Vec<(String, String)>,
    pub outputs: Vec<(String, String)>,
}
#[derive(Default)]
struct Shared {
    lines: Vec<Line>,
    status: Vec<((String, String), Status)>,
    choices: Choices,
    /// The page is open and needs fresh lists.
    seen: Option<Instant>,
    running: bool,
}
static SHARED: Mutex<Option<Shared>> = Mutex::new(None);
fn shared<T>(work: impl FnOnce(&mut Shared) -> T) -> T {
    work(SHARED.lock().unwrap().get_or_insert_default())
}
/// Lines that can work: both ends are picked and each pair counts once.
fn usable(lines: &[Line]) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    for line in lines {
        let twice = out.iter().any(|l| l.from == line.from && l.to == line.to);
        if line.on && !line.from.is_empty() && !line.to.is_empty() && !twice {
            out.push(line.clone());
        }
    }
    out
}
pub fn configure(app: &AppHandle, lines: &[Line]) {
    if app.hwnd == 0 {
        return;
    }
    let start = shared(|s| {
        s.lines = usable(lines);
        let start = !s.running && (!s.lines.is_empty() || open(s));
        s.running |= start;
        start
    });
    if start {
        let quit = app.quit.clone();
        thread::spawn(move || {
            let ended = run(&quit);
            shared(|s| {
                if ended.is_err() {
                    s.running = false;
                    s.status = s.lines.iter().map(|l| ((l.from.clone(), l.to.clone()), Status::Failed)).collect();
                }
            });
        });
    }
}
fn open(s: &Shared) -> bool {
    s.seen.is_some_and(|t| t.elapsed() < Duration::from_secs(3))
}

struct Cable {
    line: Line,
    /// The app process this cable listens to.
    pid: Option<u32>,
    live: Arc<AtomicBool>,
    level: Arc<AtomicU32>,
    worker: thread::JoinHandle<bool>,
}
impl Drop for Cable {
    fn drop(&mut self) {
        self.live.store(false, SeqCst)
    }
}
impl Cable {
    fn plug(line: &Line, pid: Option<u32>) -> Self {
        let live = Arc::new(AtomicBool::new(true));
        let level = Arc::new(AtomicU32::new(line.level));
        let (active, gain, line_) = (live.clone(), level.clone(), line.clone());
        let worker = thread::spawn(move || {
            let peak = AtomicU32::new(0);
            let source = Source::Microphone(&active, &gain, &peak, sound::MicGain::new(0.));
            match pid {
                Some(pid) => copy_app(pid, &line_.to, source).is_ok(),
                None => listen(line_.from.trim_start_matches("mic:"), &line_.to, source).is_ok(),
            }
        });
        Self { line: line.clone(), pid, live, level, worker }
    }
}
fn copy_app(pid: u32, output: &str, source: Source) -> Res<()> {
    let _com = Apartment::open()?;
    let output = DeviceEnumerator::new()?.get_device(output)?;
    relay(wasapi::AudioClient::new_application_loopback_client(pid, true)?, &output, source)
}

/// The first process of an app. Browsers play from a child of it.
fn root(all: &HashMap<u32, (String, u32)>, mut pid: u32) -> Option<u32> {
    let name = &all.get(&pid)?.0;
    for _ in 0..64 {
        match all.get(&pid).and_then(|(_, parent)| Some((*parent, all.get(parent)?))) {
            Some((parent, (other, _))) if other == name && parent != pid => pid = parent,
            _ => break,
        }
    }
    Some(pid)
}
struct Playing {
    name: String,
    pid: u32,
    output: String,
}
fn devices(api: &DeviceEnumerator, direction: Direction) -> Res<Vec<Device>> {
    let list = api.get_device_collection(direction)?;
    Ok((0..list.get_nbr_devices()?).filter_map(|i| list.get_device_at_index(i).ok()).collect())
}
fn playing(outputs: &[Device]) -> Vec<Playing> {
    let all = processes();
    let mut found = Vec::new();
    for device in outputs {
        let Ok(output) = device.get_id() else { continue };
        for session in sessions(device).unwrap_or_default() {
            // 0 stands for the Windows system sounds.
            if session.pid != 0 && let Some(pid) = root(&all, session.pid) {
                found.push(Playing { name: all[&pid].0.clone(), pid, output: output.clone() });
            }
        }
    }
    found
}
/// What to do with an app line: the process to copy, or why there is none.
fn pick(name: &str, to: &str, apps: &[Playing]) -> std::result::Result<u32, Status> {
    let mut own = apps.iter().filter(|a| a.name.eq_ignore_ascii_case(name)).peekable();
    let first = own.peek().ok_or(Status::Waiting)?.pid;
    if own.any(|a| a.output == to) { Err(Status::Same) } else { Ok(first) }
}
fn choices(outputs: &[Device], mics: &[Device], apps: &[Playing]) -> Choices {
    let named = |list: &[Device], prefix: &str| -> Vec<_> {
        list.iter().filter_map(|d| Some((format!("{prefix}{}", d.get_id().ok()?), d.get_friendlyname().ok()?))).collect()
    };
    let mut sources: Vec<_> = apps.iter().map(|a| (format!("app:{}", a.name), a.name.clone())).collect();
    sources.sort_by_key(|(_, name)| name.to_lowercase());
    sources.dedup();
    sources.extend(named(mics, "mic:"));
    Choices { sources, outputs: named(outputs, "") }
}
fn run(quit: &AtomicBool) -> Res<()> {
    let _com = Apartment::open()?;
    let api = DeviceEnumerator::new()?;
    let mut cables: Vec<Cable> = Vec::new();
    let mut failed: HashMap<(String, String), Instant> = HashMap::new();
    while !quit.load(SeqCst) {
        // Ends together with the last line, so the next one starts a new thread.
        let work = shared(|s| {
            s.running = !s.lines.is_empty() || open(s);
            s.running.then(|| (s.lines.clone(), open(s)))
        });
        let Some((lines, page)) = work else { break };
        let outputs = devices(&api, Direction::Render)?;
        let apps = playing(&outputs);
        cables.retain(|c| {
            let line = lines.iter().find(|l| l.from == c.line.from && l.to == c.line.to);
            if let Some(line) = line {
                c.level.store(line.level.min(100), SeqCst);
            }
            // The same app after a restart has a new process.
            line.is_some() && c.pid.is_none_or(|pid| apps.iter().any(|a| a.pid == pid))
        });
        let mut status = Vec::new();
        for line in &lines {
            let key = (line.from.clone(), line.to.clone());
            let target = match line.from.strip_prefix("app:") {
                Some(name) => pick(name, &line.to, &apps).map(Some),
                None => Ok(None),
            };
            let at = cables.iter().position(|c| c.line.from == line.from && c.line.to == line.to);
            let now = match (target, at) {
                (Err(why), _) => {
                    if let Some(at) = at {
                        cables.swap_remove(at);
                    }
                    why
                }
                (Ok(_), Some(at)) if !cables[at].worker.is_finished() => Status::Playing,
                (Ok(pid), at) => {
                    if let Some(at) = at {
                        cables.swap_remove(at);
                        failed.insert(key.clone(), Instant::now());
                    }
                    // An unplugged device is tried again, but not all the time.
                    if failed.get(&key).is_none_or(|t| t.elapsed() > Duration::from_secs(4)) {
                        cables.push(Cable::plug(line, pid));
                        if failed.contains_key(&key) { Status::Failed } else { Status::Playing }
                    } else {
                        Status::Failed
                    }
                }
            };
            if now == Status::Playing {
                failed.remove(&key);
            }
            status.push((key, now));
        }
        let mics = if page { devices(&api, Direction::Capture)? } else { vec![] };
        shared(|s| {
            s.status = status;
            if page {
                s.choices = choices(&outputs, &mics, &apps);
            }
        });
        thread::sleep(Duration::from_millis(if page { 500 } else { 1500 }));
    }
    Ok(())
}

/// What is available now. Keeps the lists fresh while a page asks for them.
pub fn look(app: &AppHandle, lines: &[Line]) -> Choices {
    let choices = shared(|s| {
        s.seen = Some(Instant::now());
        s.choices.clone()
    });
    configure(app, lines);
    choices
}
pub fn ui(ui: &mut Ui, en: bool, app: &AppHandle, lines: &mut Vec<Line>) {
    let t = |a, b| tr(en, a, b);
    let small = controls::compact(ui);
    let choices = look(app, lines);
    let status = shared(|s| s.status.clone());
    if app.hwnd != 0 {
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }
    controls::hint(
        ui,
        t(
            "Každá linka přidá kopii zvuku na další výstup. Aplikace hraje dál i tam, kde hrála.",
            "Each line adds a copy of the sound to another output. The app also keeps playing where it did.",
        ),
    );
    let mut remove = None;
    for (i, line) in lines.iter_mut().enumerate() {
        ui.push_id(i, |ui| {
            let r = ui.allocate_space(vec2(ui.available_width(), if small { 32. } else { 40. })).1;
            let cross = r.with_min_x(r.right() - 28.);
            let half = (cross.left() - r.left() - 34.) / 2.;
            let from = r.with_max_x(r.left() + half);
            let to = Rect::from_min_size(pos2(from.right() + 26., r.top()), vec2(half, r.height()));
            // A saved app or device stays readable while it is away.
            let list = |known: &[(String, String)], value: &str| {
                let mut list = known.to_vec();
                if !value.is_empty() && !list.iter().any(|(id, _)| id == value) {
                    let name = value.strip_prefix("app:").unwrap_or(t("Odpojené zařízení", "Disconnected device"));
                    list.push((value.into(), name.into()));
                }
                if value.is_empty() {
                    list.insert(0, (String::new(), t("Vybrat…", "Choose…").into()));
                }
                list
            };
            let sources = list(&choices.sources, &line.from);
            let outputs = list(&choices.outputs, &line.to);
            controls::combo(ui, from, "from", t("Odkud", "From"), &mut line.from, &sources);
            controls::combo(ui, to, "to", t("Kam", "To"), &mut line.to, &outputs);
            ui.painter().text(pos2(from.right() + 13., r.center().y), Align2::CENTER_CENTER, "→", font(15., false), MUTED);
            if controls::choice(ui, cross, "×", false).on_hover_text(t("Odebrat linku", "Remove line")).clicked() {
                remove = Some(i);
            }
            controls::number(ui, t("Hlasitost (%)", "Volume (%)"), &mut line.level, 0, 100);
            let now = status.iter().find(|(key, _)| key.0 == line.from && key.1 == line.to).map(|s| s.1);
            let text = match now {
                _ if line.from.is_empty() || line.to.is_empty() => t("Vyber zdroj a výstup.", "Choose a source and an output."),
                _ if !line.on => t("Vypnuto", "Off"),
                Some(Status::Playing) => t("Propojeno", "Connected"),
                Some(Status::Same) => t("Aplikace už na tomto výstupu hraje.", "The app already plays on this output."),
                Some(Status::Failed) => t("Zařízení není dostupné. Zkouším to znovu.", "Device unavailable. Trying again."),
                _ => t("Čeká na zvuk z aplikace.", "Waiting for sound from the app."),
            };
            controls::setting(ui, &mut line.on, t("Zapnuto", "On"), text, false);
            ui.add_space(if small { 4. } else { 10. });
        });
    }
    if let Some(i) = remove {
        lines.remove(i);
    }
    if layout::action_cell(ui, t("+ Přidat linku", "+ Add line"), lines.is_empty()) && lines.len() < 16 {
        lines.push(Line::default());
    }
    let cable = |name: &str| ["cable", "voicemeeter", "virtual"].iter().any(|v| name.to_lowercase().contains(v));
    if !choices.outputs.is_empty() && !choices.outputs.iter().any(|(_, name)| cable(name)) {
        controls::hint(
            ui,
            t(
                "Pro Discord nebo OBS je potřeba virtuální kabel, třeba zdarma VB-CABLE.",
                "To reach Discord or OBS you need a virtual cable, such as the free VB-CABLE.",
            ),
        );
        ui.hyperlink_to("vb-audio.com/Cable", "https://vb-audio.com/Cable/");
    }
}
#[cfg(test)]
pub fn demo() -> Vec<Line> {
    shared(|s| {
        s.choices = Choices {
            sources: vec![("app:Spotify".into(), "Spotify".into()), ("mic:m".into(), "Microphone (Shure MV7)".into())],
            outputs: vec![("h".into(), "Headphones".into()), ("c".into(), "CABLE Input (VB-Audio)".into())],
        };
        s.status = vec![(("app:Spotify".into(), "c".into()), Status::Playing)];
    });
    vec![
        Line { from: "app:Spotify".into(), to: "c".into(), level: 60, on: true },
        Line { from: "mic:m".into(), to: "c".into(), ..Default::default() },
    ]
}

#[test]
fn only_complete_lines_run() {
    let line = |from: &str, to: &str, on| Line { from: from.into(), to: to.into(), on, level: 50 };
    let lines = [line("app:a", "x", true), line("app:a", "x", true), line("app:a", "", true), line("mic:m", "x", false), line("mic:m", "y", true)];
    assert_eq!(usable(&lines), [lines[0].clone(), lines[4].clone()]);
}
#[test]
fn finds_the_app_behind_a_child_process() {
    let all = HashMap::from([
        (1, ("explorer".to_owned(), 0)),
        (10, ("chrome".to_owned(), 1)),
        (11, ("chrome".to_owned(), 10)),
        (12, ("chrome".to_owned(), 11)),
        (20, ("odd".to_owned(), 20)),
    ]);
    assert_eq!((root(&all, 12), root(&all, 20), root(&all, 99)), (Some(10), Some(20), None));
    let apps = [Playing { name: "chrome".into(), pid: 10, output: "phones".into() }];
    assert_eq!(pick("Chrome", "cable", &apps), Ok(10));
    assert_eq!(pick("chrome", "phones", &apps), Err(Status::Same));
    assert_eq!(pick("spotify", "cable", &apps), Err(Status::Waiting));
}
/// Needs a microphone and an output. Stays silent: the volume is 0.
#[test]
#[ignore]
fn live_line() {
    let (mic, out) = {
        let _com = Apartment::open().unwrap();
        let api = DeviceEnumerator::new().unwrap();
        let id = |d| api.get_default_device(d).unwrap().get_id().unwrap();
        (id(Direction::Capture), id(Direction::Render))
    };
    let quit = Arc::new(AtomicBool::new(false));
    let lines = vec![
        Line { from: format!("mic:{mic}"), to: out.clone(), level: 0, on: true },
        Line { from: format!("mic:{mic}"), to: "gone".into(), level: 0, on: true },
        Line { from: "app:no such app".into(), to: out, level: 0, on: true },
    ];
    shared(|s| (s.lines, s.seen) = (lines, Some(Instant::now())));
    let stop = quit.clone();
    let worker = thread::spawn(move || run(&stop).is_ok());
    thread::sleep(Duration::from_millis(2600));
    let (status, choices) = shared(|s| (s.status.iter().map(|s| s.1).collect::<Vec<_>>(), s.choices.clone()));
    println!("{status:?} {:?}", choices.sources.iter().map(|s| &s.1).collect::<Vec<_>>());
    quit.store(true, SeqCst);
    assert!(worker.join().unwrap());
    assert_eq!(status, [Status::Playing, Status::Failed, Status::Waiting]);
}

//! Sets up a new PC: choose what it is for, then QUANT installs the programs and
//! drivers and changes the Windows settings. The page is here, the work is in `setup/`.
use super::{
    controls,
    layout::{self, MUTED, RED, TEXT, green, tr},
};
use eframe::egui::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    thread,
};

pub mod apps;
pub mod helper;
mod tiles;
mod tweaks;
use apps::{App, Card, GROUPS, Outcome, PRESETS};
use tiles::Tile;
use tweaks::Tweak;

/// App Installer in the Microsoft Store. It brings winget.
const STORE: &str = "ms-windows-store://pdp/?ProductId=9NBLGGH4NNS1";

/// One step. It also travels to the copy with administrator rights, as a short code.
enum Action {
    Install(&'static App),
    Drivers,
    Set(&'static Tweak),
    Restore(&'static Tweak, serde_json::Value),
    #[cfg(test)]
    Wait(u64),
}
impl Action {
    fn code(&self) -> String {
        match self {
            Self::Install(app) => format!("app:{}", app.key),
            Self::Drivers => "drivers".into(),
            Self::Set(tweak) => format!("set:{}", tweak.key),
            // Only numbers and null, so there are no spaces or quotes inside.
            Self::Restore(tweak, old) => format!("back:{}:{old}", tweak.key),
            #[cfg(test)]
            Self::Wait(ms) => format!("wait:{ms}"),
        }
    }
    fn parse(code: &str) -> Option<Self> {
        let mut parts = code.splitn(3, ':');
        match (parts.next()?, parts.next(), parts.next()) {
            ("drivers", None, None) => Some(Self::Drivers),
            ("app", Some(key), None) => apps::find(key).map(Self::Install),
            ("set", Some(key), None) => tweaks::find(key).map(Self::Set),
            ("back", Some(key), Some(old)) => Some(Self::Restore(tweaks::find(key)?, serde_json::from_str(old).ok()?)),
            _ => None,
        }
    }
    fn picture(&self) -> &'static str {
        match self {
            Self::Install(app) => app.key,
            Self::Drivers => "refresh",
            Self::Set(tweak) | Self::Restore(tweak, _) => tweak.picture,
            #[cfg(test)]
            Self::Wait(_) => "settings",
        }
    }
    fn admin(&self) -> bool {
        match self {
            Self::Install(app) => app.admin,
            Self::Drivers => true,
            Self::Set(tweak) | Self::Restore(tweak, _) => tweak.admin,
            #[cfg(test)]
            Self::Wait(_) => false,
        }
    }
    fn title(&self, en: bool) -> String {
        match self {
            Self::Install(app) => app.name.into(),
            Self::Drivers => tr(en, "Ovladače z Windows Update", "Drivers from Windows Update").into(),
            Self::Set(tweak) | Self::Restore(tweak, _) => tr(en, tweak.title.0, tweak.title.1).into(),
            #[cfg(test)]
            Self::Wait(_) => String::new(),
        }
    }
    fn perform(&self) -> Outcome {
        let changed = |tweak: &Tweak, result: Result<(), String>| match result {
            Ok(()) if tweak.restart => Outcome::Restart,
            Ok(()) => Outcome::Done,
            Err(e) => Outcome::Failed(e),
        };
        match self {
            Self::Install(app) => apps::install(app),
            Self::Drivers => apps::drivers(),
            Self::Set(tweak) if tweak.on() => Outcome::Already,
            Self::Set(tweak) => changed(tweak, tweak.apply()),
            Self::Restore(tweak, old) => changed(tweak, tweak.restore(old)),
            #[cfg(test)]
            Self::Wait(ms) => {
                thread::sleep(std::time::Duration::from_millis(*ms));
                Outcome::Done
            }
        }
    }
}
/// Installs one program for another page. Windows asks at once and not in the middle
/// of the installation, when its question would hide in the taskbar.
pub fn install(app: &'static App, en: bool) -> Result<(), String> {
    let mut result = Err("QUANT".into());
    helper::run(&[Action::Install(app).code()], &AtomicBool::new(false), en, |_, outcome| match outcome {
        Some(Outcome::Failed(e)) => result = Err(e),
        Some(_) => result = Ok(()),
        None => {}
    })?;
    result
}
/// Helps to find a question for administrator rights that did not come to the front.
pub fn shield_hint(en: bool) -> &'static str {
    tr(en, "Nic se neukázalo? Klikni na blikající štít na hlavním panelu.", "Nothing appeared? Click the blinking shield in the taskbar.")
}
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct Settings {
    /// Windows settings from before the first change, for the way back.
    before: BTreeMap<String, serde_json::Value>,
}
#[derive(Clone, PartialEq)]
enum Status {
    Waiting,
    Running,
    Ended(Outcome),
    /// The user stopped before its turn.
    Skipped,
}
struct Step {
    picture: &'static str,
    title: String,
    status: Status,
}
#[derive(Default)]
struct State {
    /// What is on this PC. Nothing before the first look ended.
    looked: bool,
    winget: bool,
    installed: HashSet<String>,
    on: HashSet<&'static str>,
    card: Option<Card>,
    /// Its name, as soon as it has a driver.
    card_name: String,
    battery: bool,
    running: bool,
    steps: Vec<Step>,
    settings: Settings,
    error: String,
}
#[derive(Default)]
struct Shared(Mutex<State>);
impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}
#[derive(Default)]
pub struct Panel {
    shared: Arc<Shared>,
    opened: bool,
    preset: usize,
    /// Keys of the chosen programs and settings, "drivers" and "card".
    chosen: BTreeSet<&'static str>,
    /// The first choice waits for the look at this PC.
    filled: bool,
    stop: Arc<AtomicBool>,
}

/// Looks at this PC again, without changing anything.
fn look(shared: &Shared) {
    let winget = apps::winget_ready();
    let installed = if winget { apps::installed() } else { Default::default() };
    let on = tweaks::all().filter(|t| t.on()).map(|t| t.key).collect();
    let (card, card_name) = Card::find().unzip();
    let battery = tweaks::has_battery();
    let mut state = shared.lock();
    (state.winget, state.installed, state.on, state.card, state.battery) = (winget, installed, on, card, battery);
    state.card_name = card_name.unwrap_or_default();
    state.looked = true;
}
/// Works through the steps: first those with administrator rights, then the others.
fn work(shared: &Shared, mut actions: Vec<Action>, stop: &AtomicBool, ctx: &Context, en: bool) {
    // A stable order, so that Windows asks at the start and not after an hour.
    actions.sort_by_key(|a| !a.admin());
    let steps = actions.iter().map(|a| Step { picture: a.picture(), title: a.title(en), status: Status::Waiting }).collect();
    shared.lock().steps = steps;
    ctx.request_repaint();
    let tell = |i: usize, outcome: Option<Outcome>| {
        if let Some(step) = shared.lock().steps.get_mut(i) {
            step.status = outcome.map_or(Status::Running, Status::Ended);
        }
        ctx.request_repaint();
    };
    let admin = actions.iter().take_while(|a| a.admin()).count();
    if admin > 0 {
        let codes: Vec<_> = actions[..admin].iter().map(Action::code).collect();
        let result = helper::run(&codes, stop, en, tell);
        // Without the rights or after a crash the rest of these steps did not happen.
        let reason = match result {
            Err(e) => Some(e),
            Ok(()) if !stop.load(SeqCst) => Some(tr(en, "Skončilo předčasně.", "It ended too early.").to_owned()),
            Ok(()) => None,
        };
        for step in &mut shared.lock().steps[..admin] {
            if matches!(step.status, Status::Waiting | Status::Running) {
                step.status = reason.clone().map_or(Status::Skipped, |e| Status::Ended(Outcome::Failed(e)));
            }
        }
    }
    for (i, action) in actions.iter().enumerate().skip(admin) {
        if stop.load(SeqCst) {
            shared.lock().steps[i].status = Status::Skipped;
            continue;
        }
        tell(i, None);
        tell(i, Some(action.perform()));
    }
}
/// The codes of a choice, without what is there already.
fn plan(state: &State, chosen: &BTreeSet<&'static str>) -> Vec<Action> {
    let mut plan: Vec<Action> = tweaks::all().filter(|t| chosen.contains(t.key) && !state.on.contains(t.key)).map(Action::Set).collect();
    if chosen.contains("drivers") {
        plan.push(Action::Drivers);
    }
    let card = state.card.and_then(Card::app).filter(|_| chosen.contains("card"));
    let all = GROUPS.iter().flat_map(|g| g.apps).filter(|a| chosen.contains(a.key));
    plan.extend(card.into_iter().chain(all).filter(|a| !state.installed.contains(a.package)).map(Action::Install));
    plan
}
impl Panel {
    /// Between two steps when QUANT ends.
    pub fn stop(&self) {
        self.stop.store(true, SeqCst);
    }
    fn choose(&mut self, preset: usize) {
        let state = self.shared.lock();
        let p = &PRESETS[preset];
        self.chosen = p.apps.iter().chain(p.tweaks).copied().collect();
        if p.drivers {
            self.chosen.extend(["drivers", "card"]);
        }
        // On battery this costs more than it helps. It can still be chosen.
        if state.battery {
            self.chosen.remove("power");
        }
    }
    fn start(&mut self, actions: Vec<Action>, ctx: &Context, en: bool) {
        {
            let mut state = self.shared.lock();
            if state.running || actions.is_empty() {
                return;
            }
            state.error.clear();
            for action in &actions {
                if let Action::Set(tweak) = action {
                    // The oldest value counts when a setting is changed again.
                    state.settings.before.entry(tweak.key.into()).or_insert_with(|| tweak.read());
                }
            }
            // Without a saved way back nothing is changed.
            if let Err(e) = save(&state.settings) {
                state.error = e;
                return;
            }
            state.running = true;
        }
        self.stop = Default::default();
        let (shared, stop, ctx) = (self.shared.clone(), self.stop.clone(), ctx.clone());
        thread::spawn(move || {
            let back: Vec<_> = actions.iter().filter_map(|a| if let Action::Restore(t, _) = a { Some((t.key, a.title(en))) } else { None }).collect();
            work(&shared, actions, &stop, &ctx, en);
            {
                let mut state = shared.lock();
                for (key, title) in back {
                    let done = |s: &Step| s.title == title && matches!(s.status, Status::Ended(Outcome::Done | Outcome::Restart));
                    if state.steps.iter().any(done) {
                        state.settings.before.remove(key);
                    }
                }
                if let Err(e) = save(&state.settings) {
                    state.error = e;
                }
            }
            look(&shared);
            shared.lock().running = false;
            ctx.request_repaint();
        });
    }
    /// Every step with its result. Returns whether to close the list.
    fn progress(&self, ui: &mut Ui, en: bool) -> bool {
        let t = |a, b| tr(en, a, b);
        let state = self.shared.lock();
        let ended = state.steps.iter().filter(|s| !matches!(s.status, Status::Waiting | Status::Running)).count();
        let failed = state.steps.iter().filter(|s| matches!(s.status, Status::Ended(Outcome::Failed(_)))).count();
        let title = match (state.running, failed) {
            (true, _) => format!("{} {ended} / {}", t("Nastavuji…", "Setting up…"), state.steps.len()),
            (_, 0) => t("Hotovo", "Done").into(),
            (_, n) => format!("{} {n}", t("Hotovo. Nepovedlo se:", "Done. Failed:")),
        };
        ui.label(RichText::new(title).strong().size(if controls::compact(ui) { 14. } else { 17. }));
        ui.add(ProgressBar::new(ended as f32 / state.steps.len().max(1) as f32).desired_height(6.).fill(green()));
        if state.steps.iter().any(|s| s.status == Status::Ended(Outcome::Restart)) {
            ui.add(Label::new(RichText::new(t("Některé změny začnou platit po restartu Windows.", "Some changes need a restart of Windows.")).color(MUTED)).wrap());
        }
        let mut close = false;
        let label = if state.running { t("Zastavit po tomto kroku", "Stop after this step") } else { t("Zpět k výběru", "Back to the choice") };
        let stopping = state.running && self.stop.load(SeqCst);
        ui.add_enabled_ui(!stopping, |ui| {
            if layout::action_cell(ui, label, !state.running) {
                if state.running { self.stop.store(true, SeqCst) } else { close = true }
            }
        });
        if state.running {
            controls::hint(ui, t(
                "Velké programy trvají několik minut. Instalátor se může ještě zeptat.",
                "Big programs take some minutes. An installer may still ask you something.",
            ));
            controls::hint(ui, shield_hint(en));
        }
        for step in &state.steps {
            let (mark, tint, note) = match &step.status {
                Status::Waiting => ("·", MUTED, String::new()),
                Status::Running => ("›", TEXT, t("probíhá…", "working…").into()),
                Status::Skipped => ("·", MUTED, t("vynecháno", "skipped").into()),
                Status::Ended(Outcome::Done) => ("✔", green(), String::new()),
                Status::Ended(Outcome::Already) => ("✔", green(), t("už bylo", "was there already").into()),
                Status::Ended(Outcome::Restart) => ("✔", green(), t("po restartu", "after a restart").into()),
                Status::Ended(Outcome::Failed(e)) => ("×", RED, e.clone()),
            };
            let error = tint == RED;
            ui.horizontal(|ui| {
                ui.colored_label(tint, mark);
                let side = if controls::compact(ui) { 16. } else { 20. };
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
                tiles::picture(ui, step.picture, rect, Color32::WHITE);
                ui.label(&step.title);
                ui.colored_label(MUTED, if error { "" } else { &note });
            });
            if error {
                ui.indent(&step.title, |ui| ui.add(Label::new(RichText::new(note).color(RED)).wrap()));
            }
        }
        close
    }
    fn choice(&mut self, ui: &mut Ui, en: bool) {
        let t = |a, b| tr(en, a, b);
        let small = controls::compact(ui);
        controls::hint(ui, t(
            "Pro nový nebo přeinstalovaný Windows. Vyber, k čemu PC je, a uprav seznam podle sebe.",
            "For a new or freshly installed Windows. Choose what the PC is for and change the list as you like.",
        ));
        let names = PRESETS.each_ref().map(|p| tr(en, p.cs, p.en));
        let before = self.preset;
        controls::tabs(ui, "setup", &mut self.preset, &names);
        if before != self.preset || !self.filled {
            self.filled = true;
            self.choose(self.preset);
        }
        ui.add_space(if small { 3. } else { 8. });
        let shared = self.shared.clone();
        let state = shared.lock();
        let actions = plan(&state, &self.chosen);
        let amd = state.card == Some(Card::Amd) && self.chosen.contains("card");
        if !state.winget {
            ui.add(Label::new(RichText::new(t(
                "Chybí Instalátor aplikací od Microsoftu, který programy stahuje.",
                "App Installer from Microsoft is missing. It downloads the programs.",
            )).color(RED)).wrap());
            if layout::action_cell(ui, t("Získat v Microsoft Store", "Get it in the Microsoft Store"), true) {
                ui.ctx().open_url(OpenUrl::new_tab(STORE));
            }
            if layout::action_cell(ui, t("Zkontrolovat znovu", "Check again"), false) {
                self.opened = false;
            }
            return;
        }
        let count = actions.len();
        let mut go = false;
        ui.add_enabled_ui(count > 0 || amd, |ui| {
            let label = if count > 0 { format!("{} ({count})", t("Nastavit PC", "Set up this PC")) } else { t("Vše je hotové", "Everything is ready").into() };
            go = layout::action_cell(ui, &label, true);
        });
        controls::hint(ui, t(
            "Programy pocházejí z oficiálního katalogu Microsoftu (winget). Spuštěním přijímáš jejich licence. Windows se jednou zeptá na práva správce.",
            "The programs come from Microsoft's official catalog (winget). By starting you accept their licences. Windows asks once for administrator rights.",
        ));
        let heading = |ui: &mut Ui, text: &str| {
            ui.add_space(if small { 4. } else { 10. });
            ui.label(RichText::new(text).strong());
        };
        let mut tile = |ui: &mut Ui, key: &'static str, tile: Tile| {
            let mut on = self.chosen.contains(key);
            if tile.ui(ui, &mut on) {
                if on { self.chosen.insert(key) } else { self.chosen.remove(key) };
            }
        };
        heading(ui, t("Ovladače", "Drivers"));
        let here = t("nainstalováno", "installed");
        if let Some(card) = state.card {
            let (label, hint) = match card {
                Card::Nvidia => ("NVIDIA App", t("Ovladač grafické karty pak stáhneš v aplikaci pod Ovladače.", "Then get the graphics driver in the app under Drivers.")),
                Card::Amd => ("AMD Software", t("AMD není v katalogu. QUANT otevře oficiální stránku ke stažení.", "AMD is not in the catalog. QUANT opens the official download page.")),
                Card::Intel => ("Intel Driver & Support Assistant", t("Najde ovladače grafiky, Wi-Fi a dalších dílů Intel.", "Finds the drivers for Intel graphics, Wi-Fi and other parts.")),
            };
            let ready = card.app().is_some_and(|a| state.installed.contains(a.package)).then_some(here);
            // So it is clear why this maker is offered.
            let note = match state.card_name.as_str() {
                "" => hint.to_owned(),
                name => format!("{} {name}. {hint}", t("Nalezeno:", "Found:")),
            };
            tile(ui, "card", Tile { picture: card.key(), title: label, note: &note, about: "", ready });
        }
        let note = t(
            "Síť, zvuk, čipová sada a připojená zařízení. Bez firmwaru. Nedá se vrátit zpět.",
            "Network, sound, chipset and connected devices. Without firmware. This cannot be undone here.",
        );
        let title = t("Ostatní ovladače z Windows Update", "Other drivers from Windows Update");
        tile(ui, "drivers", Tile { picture: "refresh", title, note, about: "", ready: None });
        heading(ui, t("Nastavení Windows", "Windows settings"));
        for tweak in tweaks::all() {
            let ready = state.on.contains(tweak.key).then_some(t("zapnuto", "on"));
            let (title, note) = (tr(en, tweak.title.0, tweak.title.1), tr(en, tweak.hint.0, tweak.hint.1));
            tile(ui, tweak.key, Tile { picture: tweak.picture, title, note, about: "", ready });
        }
        let back: Vec<_> = state.settings.before.iter().filter_map(|(key, old)| Some(Action::Restore(tweaks::find(key)?, old.clone()))).collect();
        let undo = !back.is_empty() && layout::action_cell(ui, t("Vrátit původní nastavení Windows", "Restore the old Windows settings"), false);
        for group in &GROUPS {
            heading(ui, tr(en, group.cs, group.en));
            let columns = if small { 2 } else { 3 };
            ui.columns(columns, |ui| {
                for (i, app) in group.apps.iter().enumerate() {
                    let ready = state.installed.contains(app.package).then_some(here);
                    let about = tr(en, app.about.0, app.about.1);
                    tile(&mut ui[i % columns], app.key, Tile { picture: app.key, title: app.name, note: "", about, ready });
                }
            });
        }
        drop(state);
        if go {
            if amd {
                ui.ctx().open_url(OpenUrl::new_tab(apps::AMD_PAGE));
            }
            self.start(actions, &ui.ctx().clone(), en);
        } else if undo {
            self.start(back, &ui.ctx().clone(), en);
        }
    }
    pub fn ui(&mut self, ui: &mut Ui, en: bool) {
        if !self.opened {
            self.opened = true;
            self.shared.lock().looked = false;
            let (shared, ctx) = (self.shared.clone(), ui.ctx().clone());
            thread::spawn(move || {
                let settings = super::read("setup");
                shared.lock().settings = settings;
                look(&shared);
                ctx.request_repaint();
            });
        }
        let (looked, steps, error) = {
            let state = self.shared.lock();
            (state.looked, !state.steps.is_empty() || state.running, state.error.clone())
        };
        if !error.is_empty() {
            ui.add(Label::new(RichText::new(error).color(RED)).wrap());
        }
        if steps {
            if self.progress(ui, en) {
                self.shared.lock().steps.clear();
            }
        } else if looked {
            self.choice(ui, en);
        } else {
            ui.colored_label(MUTED, tr(en, "Zjišťuji, co už na PC je…", "Looking at what this PC already has…"));
        }
    }
}
fn save(settings: &Settings) -> Result<(), String> {
    if cfg!(test) { Ok(()) } else { super::write("setup", settings) }
}

#[cfg(test)]
impl Panel {
    /// Example data for the preview, without a look at this PC.
    pub fn demo(&mut self, tab: usize) {
        *self = Self { opened: true, ..Default::default() };
        let mut state = self.shared.lock();
        (state.looked, state.winget, state.card) = (true, tab != 2, Some(if tab == 3 { Card::Amd } else { Card::Nvidia }));
        state.card_name = if tab == 3 { "AMD Radeon RX 9070 XT" } else { "NVIDIA GeForce RTX 5080" }.into();
        state.installed = ["7zip.7zip", "Mozilla.Firefox"].map(str::to_owned).into();
        state.on = ["gamemode"].into();
        state.settings.before.insert("mouse".into(), serde_json::json!([6, 10, 1]));
        if tab == 1 {
            state.running = true;
            let step = |picture, title: &str, status| Step { picture, title: title.into(), status };
            state.steps = vec![
                step("hwinfo", "Hardware GPU scheduling", Status::Ended(Outcome::Restart)),
                step("refresh", "Drivers from Windows Update", Status::Ended(Outcome::Done)),
                step("7zip", "7-Zip", Status::Ended(Outcome::Already)),
                step("vc64", "Visual C++ x64", Status::Ended(Outcome::Failed("An error text from Windows that is long enough to need a second line here (0x8A150001)".into()))),
                step("steam", "Steam", Status::Running),
                step("discord", "Discord", Status::Waiting),
            ];
        }
    }
}
#[test]
fn steps_travel_as_codes() {
    for code in ["app:steam", "app:nvidia", "drivers", "set:hags", "back:hags:[2]", "back:hags:[null]"] {
        let action = Action::parse(code).unwrap();
        assert_eq!(action.code(), code);
        assert!(!code.contains([' ', '"']));
    }
    // The copy with administrator rights runs nothing else.
    for code in ["app:calc.exe", "app", "set:x", "back:hags", "back:hags:x", "drivers:1", "", "run:cmd"] {
        assert!(Action::parse(code).is_none(), "{code}");
    }
    for tweak in tweaks::all().filter(|t| t.admin) {
        assert!(!Action::Restore(tweak, tweak.read()).code().contains([' ', '"']), "{}", tweak.key);
    }
}
#[test]
fn only_missing_things_are_planned() {
    let mut panel = Panel::default();
    {
        let mut state = panel.shared.lock();
        state.card = Some(Card::Nvidia);
        state.installed = ["Valve.Steam".to_owned()].into();
        state.on = ["mouse"].into();
    }
    panel.choose(0);
    let codes = |panel: &Panel| plan(&panel.shared.lock(), &panel.chosen).iter().map(Action::code).collect::<Vec<_>>();
    let gaming = codes(&panel);
    for code in ["set:power", "set:hags", "drivers", "app:nvidia", "app:discord", "app:vc64"] {
        assert!(gaming.iter().any(|c| c == code), "{code}");
    }
    assert!(!gaming.iter().any(|c| c == "app:steam" || c == "set:mouse"));
    // A laptop keeps its power plan unless the user wants it.
    panel.shared.lock().battery = true;
    panel.choose(0);
    assert!(!codes(&panel).contains(&"set:power".to_owned()));
    panel.choose(4);
    assert!(codes(&panel).is_empty());
}
#[test]
fn steps_end_with_a_result_or_are_skipped() {
    let (shared, ctx) = (Shared::default(), Context::default());
    for stopped in [false, true] {
        work(&shared, vec![Action::Wait(1), Action::Wait(1)], &AtomicBool::new(stopped), &ctx, true);
        let wanted = if stopped { Status::Skipped } else { Status::Ended(Outcome::Done) };
        assert!(shared.lock().steps.iter().all(|s| s.status == wanted));
    }
}

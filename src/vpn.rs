//! VPN and proxy: free servers of VPN Gate by country, own VPNs, the VPNs of
//! Windows and a proxy. Only one of them is on at a time. Tailscale has its own
//! switch. The page is here, the work is in `vpn/`.
use super::{
    controls,
    layout::{self, MUTED, RED, TEXT, green, tr},
};
use eframe::egui::*;
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub mod guard;
mod proxy;
mod ras;
mod servers;
pub mod tailscale;
use proxy::{Proxy, Setting};
use ras::Kind;
use servers::{Place, Server};

type Result<T> = std::result::Result<T, String>;
/// Servers of a country that are tried one after the other.
const TRIES: usize = 5;

/// A VPN that the user added.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
struct Own {
    name: String,
    l2tp: bool,
    server: String,
    user: String,
    /// Password and shared key, encrypted for this Windows user.
    password: String,
    key: String,
}
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
struct Settings {
    /// The user knows who runs the free servers.
    agreed: bool,
    country: String,
    /// Block IPv6 while a VPN carries only IPv4.
    block: bool,
    own: Vec<Own>,
    proxies: Vec<Proxy>,
    /// The Windows setting from before a proxy was turned on.
    before: Option<Setting>,
    /// The proxy that is on. It counts also after it is deleted from the list.
    used: Option<Proxy>,
}
impl Default for Settings {
    fn default() -> Self {
        Self { agreed: false, country: String::new(), block: true, own: vec![], proxies: vec![], before: None, used: None }
    }
}
impl Settings {
    /// Remembers what Windows had before this proxy.
    fn turning_on(&mut self, now: Setting, proxy: &Proxy) {
        // Still our last proxy: the setting from before it is the one to keep.
        let ours = self.used.as_ref().is_some_and(|p| p.setting() == now);
        if !ours || self.before.is_none() {
            self.before = Some(now);
        }
        self.used = Some(proxy.clone());
    }
    /// What to put back when QUANT ended while a proxy was on.
    fn left_behind(&self, now: &Setting) -> Option<Setting> {
        let ours = self.proxies.iter().chain(&self.used).any(|p| p.setting() == *now);
        self.before.clone().filter(|_| ours)
    }
    fn save(&self) -> Result<()> {
        if cfg!(test) { Ok(()) } else { super::write("vpn", self) }
    }
}
/// What to turn on.
#[derive(Clone)]
enum Job {
    Country(String),
    Own(Own),
    /// A VPN from the Windows settings.
    Saved(String),
    Proxy(Proxy),
    /// QUANT ended before, but its connection is still open.
    Resume,
}
#[derive(Clone, Default, PartialEq)]
enum Phase {
    #[default]
    Off,
    Starting,
    On,
    Stopping,
}
#[derive(Default)]
struct State {
    phase: Phase,
    /// What is on, such as "Japan · public-vpn-90".
    name: String,
    /// What websites see.
    place: Option<Place>,
    proxy: bool,
    /// IPv6 goes past the VPN.
    leaks: bool,
    error: String,
    servers: Vec<Server>,
    loading: bool,
    saved: Vec<String>,
    settings: Settings,
}
#[derive(Default)]
struct Shared(Mutex<State>);
impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}
struct Worker {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}
impl Worker {
    fn end(self) {
        self.stop.store(true, SeqCst);
        let _ = self.thread.join();
    }
}

#[derive(Default)]
pub struct Panel {
    shared: Arc<Shared>,
    worker: Option<Worker>,
    opened: bool,
    tab: usize,
    /// The own VPN in the form, and its place in the list if it is not new.
    form: Option<(Own, Option<usize>)>,
    address: String,
    socks: bool,
    /// A wrong entry in a form.
    wrong: String,
    tailscale: tailscale::Panel,
}

fn seal(text: &str) -> Option<String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    if text.is_empty() { Some(String::new()) } else { super::accounts::protect(text.as_bytes(), true).map(|b| STANDARD.encode(b)) }
}
fn unseal(text: &str) -> Option<String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    if text.is_empty() {
        return Some(String::new());
    }
    String::from_utf8(super::accounts::protect(&STANDARD.decode(text).ok()?, false)?).ok()
}
/// The connection of a job, if it is still there.
fn link(name: &str) -> Option<ras::Link> {
    ras::open().into_iter().find(|l| l.name == name)
}

/// Opens the VPN and returns its name in Windows and the name for the user.
fn connect(shared: &Shared, job: &Job, stop: &AtomicBool, en: bool) -> Result<(String, String)> {
    let t = |a: &'static str, b: &'static str| tr(en, a, b);
    let book = super::dir().join("vpn.pbk");
    std::fs::create_dir_all(super::dir()).map_err(|e| e.to_string())?;
    let entry = ras::ENTRY.to_owned();
    match job {
        Job::Country(code) => {
            let (servers, country) = {
                let state = shared.lock();
                let country = state.servers.iter().find(|s| s.code == *code).map(|s| s.country.clone());
                (state.servers.clone(), country.unwrap_or_else(|| code.clone()))
            };
            let mut error = String::new();
            for address in servers::reachable(&servers, code).iter().take(TRIES) {
                let name = format!("{country} · {}", address.split('.').next().unwrap_or_default());
                shared.lock().name = name.clone();
                let target = ras::Target { kind: Kind::Sstp, server: address, user: "vpn", password: "vpn", key: "" };
                match ras::connect(&book, &target, None, stop) {
                    Ok(()) => return Ok((entry, name)),
                    Err(e) => error = e,
                }
                if stop.load(SeqCst) {
                    return Err(String::new());
                }
            }
            let sorry = t("V této zemi teď žádný server neodpovídá. Zkus to znovu nebo vyber jinou.", "No server in this country answers right now. Try again or choose another one.");
            Err(if error.is_empty() { sorry.into() } else { format!("{sorry} {error}") })
        }
        Job::Own(own) => {
            shared.lock().name = own.name.clone();
            if !own.l2tp {
                let address = if own.server.contains(':') { own.server.clone() } else { format!("{}:443", own.server) };
                if !servers::answers(&address) {
                    return Err(format!("{} {}", t("Neodpovídá", "No answer from"), own.server));
                }
            }
            let lost = || t("Heslo se nepodařilo přečíst. Zadej ho znovu.", "The password could not be read. Enter it again.").to_owned();
            let (password, key) = (unseal(&own.password).ok_or_else(lost)?, unseal(&own.key).ok_or_else(lost)?);
            let kind = if own.l2tp { Kind::L2tp } else { Kind::Sstp };
            ras::connect(&book, &ras::Target { kind, server: &own.server, user: &own.user, password: &password, key: &key }, None, stop)?;
            Ok((entry, own.name.clone()))
        }
        Job::Saved(name) => {
            shared.lock().name = name.clone();
            ras::connect_saved(name, stop)?;
            Ok((name.clone(), name.clone()))
        }
        Job::Resume => link(&entry).map(|_| (entry, "VPN".into())).ok_or_else(String::new),
        Job::Proxy(_) => Err(String::new()),
    }
}
/// Waits until the user turns it off or `gone` says that it ended by itself.
fn wait(stop: &AtomicBool, mut gone: impl FnMut() -> bool) -> bool {
    let mut round = 0;
    while !stop.load(SeqCst) {
        round += 1;
        if round % 10 == 0 && gone() {
            return false;
        }
        thread::sleep(Duration::from_millis(100));
    }
    true
}
fn run_vpn(shared: &Arc<Shared>, job: &Job, stop: &Arc<AtomicBool>, ctx: &Context, en: bool) -> Result<()> {
    let (entry, name) = connect(shared, job, stop, en)?;
    // Only QUANT's own entry is changed. A VPN from Windows keeps its rules.
    let ours = entry == ras::ENTRY;
    let block = shared.lock().settings.block;
    let guard = (ours && block && guard::leaks()).then(guard::Guard::start).and_then(|g| g.ok());
    let leaks = ours && guard::leaks();
    {
        let mut state = shared.lock();
        (state.phase, state.name, state.leaks) = (Phase::On, name, leaks);
    }
    ctx.request_repaint();
    if !stop.load(SeqCst) {
        // On its own, so a slow answer never delays turning the VPN off.
        let (shared, ctx, stop) = (shared.clone(), ctx.clone(), stop.clone());
        thread::spawn(move || {
            let place = servers::place(None).ok();
            let mut state = shared.lock();
            if state.phase == Phase::On && !stop.load(SeqCst) {
                state.place = place;
                ctx.request_repaint();
            }
        });
    }
    let wanted = wait(stop, || link(&entry).is_none());
    shared.lock().phase = Phase::Stopping;
    ctx.request_repaint();
    if let Some(link) = link(&entry) {
        link.close();
    }
    drop(guard);
    if wanted {
        Ok(())
    } else {
        Err(tr(en, "Spojení VPN skončilo. Weby teď zase vidí tvoji adresu.", "The VPN connection ended. Websites see your own address again.").into())
    }
}
fn run_proxy(shared: &Shared, proxy: &Proxy, stop: &AtomicBool, ctx: &Context, en: bool) -> Result<()> {
    shared.lock().name = proxy.address.clone();
    // A proxy that does not work would cut every browser off.
    let place = servers::place(Some(&proxy.url())).map_err(|e| format!("{} {e}", tr(en, "Proxy nefunguje, nic se nezměnilo.", "The proxy does not work, nothing was changed.")))?;
    if stop.load(SeqCst) {
        return Ok(());
    }
    let before = Setting::read()?;
    {
        // Saved first, so the old setting comes back even after a crash.
        let mut state = shared.lock();
        state.settings.turning_on(before.clone(), proxy);
        state.settings.save()?;
    }
    let done = proxy.setting().write().and_then(|_| Setting::read());
    if let Ok(ours) = &done {
        {
            let mut state = shared.lock();
            (state.phase, state.place, state.proxy) = (Phase::On, Some(place), true);
        }
        ctx.request_repaint();
        // Another program or the user changed the setting: it is not ours any more.
        if !wait(stop, || Setting::read().is_ok_and(|now| now != *ours)) {
            forget(shared);
            return Err(tr(en, "Nastavení proxy ve Windows změnil někdo jiný.", "The proxy setting of Windows was changed elsewhere.").into());
        }
    }
    before.write()?;
    forget(shared);
    done.map(|_| ())
}
fn forget(shared: &Shared) {
    let mut state = shared.lock();
    (state.settings.before, state.settings.used) = (None, None);
    let _ = state.settings.save();
}

impl Panel {
    /// Reads the settings and cleans up after a QUANT that ended without warning.
    pub fn resume(&mut self, ctx: &Context, en: bool) {
        let settings: Settings = super::read("vpn");
        if let Some(before) = Setting::read().ok().and_then(|now| settings.left_behind(&now)) {
            let _ = before.write();
        }
        let left = settings.before.is_some();
        self.shared.lock().settings = settings;
        if left {
            forget(&self.shared);
        }
        self.start(Job::Resume, ctx, en);
    }
    /// Turns off what is on when QUANT ends. Windows gets a few seconds for it.
    pub fn stop(&mut self) {
        self.tailscale.quit();
        let Some(worker) = self.worker.take() else { return };
        worker.stop.store(true, SeqCst);
        let begun = Instant::now();
        while !worker.thread.is_finished() && begun.elapsed() < Duration::from_secs(6) {
            thread::sleep(Duration::from_millis(20));
        }
    }
    fn start(&mut self, job: Job, ctx: &Context, en: bool) {
        let old = self.worker.take();
        if let Some(old) = &old {
            old.stop.store(true, SeqCst);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, halt, ctx) = (self.shared.clone(), stop.clone(), ctx.clone());
        let thread = thread::spawn(move || {
            if let Some(old) = old {
                old.end();
            }
            if !matches!(job, Job::Resume) {
                let mut state = shared.lock();
                (state.phase, state.place, state.proxy, state.leaks) = (Phase::Starting, None, false, false);
                state.name.clear();
                state.error.clear();
            }
            let result = match &job {
                Job::Proxy(proxy) => run_proxy(&shared, proxy, &halt, &ctx, en),
                job => run_vpn(&shared, job, &halt, &ctx, en),
            };
            let mut state = shared.lock();
            state.phase = Phase::Off;
            if let Err(e) = result && !halt.load(SeqCst) {
                state.error = e;
            }
            drop(state);
            ctx.request_repaint();
        });
        self.worker = Some(Worker { stop, thread });
    }
    /// Reads the free servers and the VPNs of Windows.
    fn load(&self, ctx: &Context) {
        let (shared, ctx) = (self.shared.clone(), ctx.clone());
        shared.lock().loading = true;
        thread::spawn(move || {
            let saved = ras::saved();
            shared.lock().saved = saved;
            let servers = servers::load();
            let mut state = shared.lock();
            state.loading = false;
            match servers {
                Ok(list) => {
                    if !list.iter().any(|s| s.code == state.settings.country) {
                        state.settings.country = list[0].code.clone();
                    }
                    state.servers = list;
                }
                Err(e) => state.error = format!("VPN Gate: {e}"),
            }
            drop(state);
            ctx.request_repaint();
        });
    }
    fn change(&mut self, change: impl FnOnce(&mut Settings)) {
        let mut state = self.shared.lock();
        change(&mut state.settings);
        if let Err(e) = state.settings.save() {
            state.error = e;
        }
    }
    /// Shows what is on. Returns whether to turn it off.
    fn status(&self, ui: &mut Ui, en: bool) -> bool {
        let t = |a, b| tr(en, a, b);
        let state = self.shared.lock();
        let (title, tint) = match state.phase {
            Phase::Off => (t("Vypnuto", "Off").to_owned(), MUTED),
            Phase::Starting => (t("Připojuji…", "Connecting…").to_owned(), TEXT),
            Phase::Stopping => (t("Odpojuji…", "Disconnecting…").to_owned(), TEXT),
            Phase::On if state.proxy => (t("Proxy zapnutá", "Proxy on").to_owned(), green()),
            Phase::On => (t("VPN zapnutá", "VPN on").to_owned(), green()),
        };
        let detail = match (&state.phase, &state.place) {
            (Phase::Off, _) => t("Weby vidí tvoji adresu.", "Websites see your own address.").to_owned(),
            (Phase::On, Some(place)) => {
                let known = state.servers.iter().find(|s| s.code == place.code).map(|s| s.country.as_str());
                format!("{} {} · {} · {}", t("Weby vidí:", "Websites see:"), known.unwrap_or(&place.code), place.ip, state.name)
            }
            _ => state.name.clone(),
        };
        let button = match state.phase {
            Phase::Off => None,
            Phase::Starting => Some(t("Zrušit", "Cancel")),
            _ => Some(t("Vypnout", "Turn off")),
        };
        ui.add_enabled_ui(state.phase != Phase::Stopping, |ui| banner(ui, &title, &detail, tint, button)).inner
    }
    fn countries(&mut self, ui: &mut Ui, en: bool) -> Option<Job> {
        let t = |a, b| tr(en, a, b);
        let (agreed, mut country, mut block, loading, list) = {
            let state = self.shared.lock();
            (state.settings.agreed, state.settings.country.clone(), state.settings.block, state.loading, servers::countries(&state.servers))
        };
        controls::hint(ui, t(
            "Servery VPN Gate jsou zdarma a bez účtu. Provozují je dobrovolníci pro výzkum Univerzity Cukuba, proto se seznam zemí mění.",
            "The VPN Gate servers are free and need no account. Volunteers run them for a research project of the University of Tsukuba, so the countries change.",
        ));
        if !agreed {
            ui.label(RichText::new(t("Než začneš", "Before you start")).strong());
            for line in [
                t("• Servery ukládají, kdy a odkud se připojíš a na které adresy jdeš. Úřadům to mohou vydat.", "• The servers log when and from where you connect and which addresses you visit. Authorities can get these logs."),
                t("• Server patří cizímu člověku. Nepoužívej ho pro banku ani důležitá hesla.", "• The server belongs to a stranger. Do not use it for banking or important passwords."),
                t("• Hodí se pro obsah z jiné země, ne pro anonymitu.", "• It is good for content from another country, not for staying anonymous."),
            ] {
                ui.add(Label::new(RichText::new(line).color(MUTED)).wrap());
            }
            if layout::action_cell(ui, t("Rozumím, pokračovat", "I understand, continue"), true) {
                self.change(|s| s.agreed = true);
                self.load(ui.ctx());
            }
            return None;
        }
        let mut job = None;
        if list.is_empty() {
            if loading {
                ui.colored_label(MUTED, t("Hledám servery…", "Looking for servers…"));
            } else if layout::action_cell(ui, t("Načíst servery znovu", "Load the servers again"), true) {
                self.shared.lock().error.clear();
                self.load(ui.ctx());
            }
        } else {
            let options: Vec<_> = list.iter().map(|(code, name, count)| (code.clone(), format!("{name} · {count}"))).collect();
            let old = country.clone();
            controls::dropdown(ui, "vpn-country", t("Země · počet serverů", "Country · servers"), &mut country, &options);
            if old != country {
                self.change(|s| s.country = country.clone());
            }
            if layout::action_cell(ui, t("Připojit", "Connect"), true) {
                job = Some(Job::Country(country));
            }
        }
        if controls::setting(ui, &mut block, t("Blokovat IPv6", "Block IPv6"), t(
            "VPN přenáší jen IPv4. Bez blokování mnoho webů dál uvidí tvoji zemi. Windows se může zeptat na práva správce. Platí od dalšího připojení.",
            "The VPN carries only IPv4. Without this, many websites still see your country. Windows may ask for administrator rights. Applies to the next connection.",
        ), false) {
            self.change(|s| s.block = block);
        }
        job
    }
    fn own(&mut self, ui: &mut Ui, en: bool) -> Option<Job> {
        let t = |a, b| tr(en, a, b);
        if let Some((mut own, place)) = self.form.take() {
            let mut kind = usize::from(own.l2tp);
            controls::tabs(ui, "vpn-kind", &mut kind, &["SSTP", "L2TP/IPsec"]);
            own.l2tp = kind == 1;
            layout::field(ui, t("Název", "Name"), &mut own.name);
            layout::field(ui, "Server", &mut own.server);
            layout::field(ui, t("Uživatel", "User name"), &mut own.user);
            let mut secret = |label: &str, value: &mut String| {
                ui.label(label);
                ui.add(TextEdit::singleline(value).password(true).char_limit(250).margin(Margin::symmetric(8, 6)).desired_width(f32::INFINITY));
            };
            secret(t("Heslo", "Password"), &mut own.password);
            if own.l2tp {
                secret(t("Sdílený klíč", "Shared key"), &mut own.key);
            }
            ui.colored_label(MUTED, t("Heslo zůstane zašifrované na tomto počítači.", "The password stays encrypted on this PC."));
            let width = ui.available_width();
            let row = ui.allocate_space(vec2(width, 34.)).1;
            let count = if place.is_some() { 3. } else { 2. };
            let cell = |i: f32| Rect::from_min_size(row.min + vec2(i * (width + 5.) / count, 0.), vec2((width + 5.) / count - 5., 34.));
            if controls::button(ui, cell(0.), t("Uložit", "Save"), true, true).clicked() {
                match ready(&own) {
                    Some(own) => {
                        self.change(|s| match place.and_then(|i| s.own.get_mut(i)) {
                            Some(old) => *old = own,
                            None => s.own.push(own),
                        });
                        self.wrong.clear();
                        return None;
                    }
                    None => self.wrong = t("Vyplň server, uživatele a u L2TP i klíč.", "Fill in the server, the user name and for L2TP also the key.").into(),
                }
            }
            let cancel = controls::choice(ui, cell(1.), t("Zrušit", "Cancel"), false).clicked();
            let delete = place.is_some() && controls::choice(ui, cell(2.), t("Smazat", "Delete"), false).clicked();
            if delete && let Some(i) = place {
                self.change(|s| {
                    if i < s.own.len() {
                        s.own.remove(i);
                    }
                });
            }
            if cancel || delete {
                self.wrong.clear();
            } else {
                self.form = Some((own, place));
            }
            return None;
        }
        controls::hint(ui, t(
            "Přidej VPN z práce, školy nebo od poskytovatele. VPN nastavené ve Windows se tu ukážou samy.",
            "Add a VPN from work, school or your provider. VPNs that are set up in Windows show up here on their own.",
        ));
        let (own, saved) = {
            let state = self.shared.lock();
            (state.settings.own.clone(), state.saved.clone())
        };
        let mut job = None;
        for (i, vpn) in own.into_iter().enumerate() {
            let kind = if vpn.l2tp { "L2TP" } else { "SSTP" };
            match entry(ui, &vpn.name, &format!("{kind} · {}", vpn.server), Some(t("Upravit", "Edit")), t("Připojit", "Connect")) {
                [true, _] => {
                    let text = |s: &str| unseal(s).unwrap_or_default();
                    self.form = Some((Own { password: text(&vpn.password), key: text(&vpn.key), ..vpn }, Some(i)));
                }
                [_, true] => job = Some(Job::Own(vpn)),
                _ => {}
            }
        }
        for name in saved {
            if entry(ui, &name, "Windows", None, t("Připojit", "Connect"))[1] {
                job = Some(Job::Saved(name));
            }
        }
        if layout::action_cell(ui, t("+ Přidat VPN", "+ Add VPN"), false) {
            self.form = Some(Default::default());
        }
        job
    }
    fn proxies(&mut self, ui: &mut Ui, en: bool) -> Option<Job> {
        let t = |a, b| tr(en, a, b);
        controls::hint(ui, t(
            "Proxy platí pro prohlížeče a programy, které používají nastavení Windows. Hry většinou ne. Po vypnutí se vrátí původní nastavení.",
            "A proxy works for browsers and programs that follow the Windows setting, most games do not. Turning it off restores the old setting.",
        ));
        let list = self.shared.lock().settings.proxies.clone();
        let mut job = None;
        for (i, proxy) in list.into_iter().enumerate() {
            let kind = if proxy.socks { "SOCKS4" } else { "HTTP" };
            match entry(ui, &proxy.address, kind, Some(t("Smazat", "Delete")), t("Zapnout", "Turn on")) {
                [true, _] => self.change(|s| {
                    if i < s.proxies.len() {
                        s.proxies.remove(i);
                    }
                }),
                [_, true] => job = Some(Job::Proxy(proxy)),
                _ => {}
            }
        }
        let mut kind = usize::from(self.socks);
        controls::tabs(ui, "proxy-kind", &mut kind, &["HTTP", "SOCKS4"]);
        self.socks = kind == 1;
        let row = ui.allocate_space(vec2(ui.available_width(), 34.)).1;
        let button = row.with_min_x(row.right() - if controls::compact(ui) { 74. } else { 104. });
        let edit = TextEdit::singleline(&mut self.address).char_limit(260).margin(Margin::symmetric(10, 7)).hint_text("proxy.example.com:8080");
        let edit = controls::place(ui, row.with_max_x(button.left() - 5.), edit);
        if edit.changed() {
            self.wrong.clear();
        }
        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if controls::button(ui, button, t("Přidat", "Add"), true, true).clicked() || enter {
            match Proxy::parse(&self.address, self.socks) {
                Some(proxy) => {
                    self.change(|s| {
                        if !s.proxies.contains(&proxy) {
                            s.proxies.push(proxy);
                        }
                    });
                    self.address.clear();
                    self.wrong.clear();
                }
                None => {
                    self.wrong = t("Zadej server a port, například proxy.example.com:8080. SOCKS5 a proxy s heslem Windows neumí.", "Enter a server and port, for example proxy.example.com:8080. Windows cannot use SOCKS5 or a proxy with a password.").into();
                }
            }
        }
        job
    }
    pub fn ui(&mut self, ui: &mut Ui, en: bool) {
        let t = |a, b| tr(en, a, b);
        if !self.opened {
            self.opened = true;
            // Nothing goes to VPN Gate before the user agrees.
            if self.shared.lock().settings.agreed {
                self.load(ui.ctx());
            } else {
                let (shared, ctx) = (self.shared.clone(), ui.ctx().clone());
                thread::spawn(move || {
                    let saved = ras::saved();
                    shared.lock().saved = saved;
                    ctx.request_repaint();
                });
            }
        }
        if self.tab == 3 {
            self.tailscale.head(ui, en);
        } else if self.status(ui, en) && let Some(worker) = &self.worker {
            worker.stop.store(true, SeqCst);
        }
        let (error, leaks) = {
            let state = self.shared.lock();
            (state.error.clone(), state.leaks && state.phase == Phase::On)
        };
        if leaks {
            ui.add(Label::new(RichText::new(t(
                "IPv6 jde mimo VPN. Některé weby dál vidí tvoji skutečnou adresu.",
                "IPv6 goes past the VPN. Some websites still see your real address.",
            )).color(RED)).wrap());
        }
        if controls::tabs(ui, "vpn", &mut self.tab, &[t("Země", "Countries"), t("Moje VPN", "My VPNs"), "Proxy", "Tailscale"]) {
            self.wrong.clear();
        }
        ui.add_space(if controls::compact(ui) { 3. } else { 8. });
        let job = match self.tab {
            0 => self.countries(ui, en),
            1 => self.own(ui, en),
            2 => self.proxies(ui, en),
            _ => {
                self.tailscale.body(ui, en);
                None
            }
        };
        for text in [&error, &self.wrong] {
            if !text.is_empty() {
                ui.add(Label::new(RichText::new(text).color(RED)).wrap());
            }
        }
        if let Some(job) = job {
            self.start(job, &ui.ctx().clone(), en);
        }
    }
}
/// Checks the form and encrypts its secrets.
fn ready(own: &Own) -> Option<Own> {
    let server = own.server.trim().trim_start_matches("https://").trim_end_matches('/');
    let safe = !server.is_empty() && server.len() < 128 && server.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b));
    if !safe || own.user.trim().is_empty() || own.l2tp && own.key.is_empty() {
        return None;
    }
    let name = if own.name.trim().is_empty() { server } else { own.name.trim() };
    let key = if own.l2tp { seal(&own.key)? } else { String::new() };
    Some(Own { name: name.into(), l2tp: own.l2tp, server: server.into(), user: own.user.trim().into(), password: seal(&own.password)?, key })
}
/// What is on, with one button. Returns whether it was clicked.
pub fn banner(ui: &mut Ui, title: &str, detail: &str, tint: Color32, button: Option<&str>) -> bool {
    let small = controls::compact(ui);
    let rect = ui.allocate_space(vec2(ui.available_width(), if small { 46. } else { 58. })).1;
    ui.painter().rect_filled(rect, 12, Color32::WHITE.gamma_multiply(0.05));
    ui.painter().circle_filled(rect.left_center() + vec2(18., 0.), 5., tint);
    let area = Rect::from_center_size(rect.right_center() - vec2(if small { 50. } else { 59. }, 0.), vec2(if small { 84. } else { 100. }, 32.));
    let width = if button.is_some() { area.left() } else { rect.right() } - rect.left() - 42.;
    let lines = [(title, controls::font(if small { 13. } else { 15. }, true), TEXT, -0.95), (detail, controls::font(if small { 11. } else { 12.5 }, false), MUTED, 0.05)];
    for (text, font, color, at) in lines {
        let line = controls::single_line(ui, text, font, color, width);
        ui.painter().galley(pos2(rect.left() + 34., rect.center().y + at * 17.), line, color);
    }
    button.is_some_and(|label| controls::choice(ui, area, label, false).clicked())
}
/// One saved VPN or proxy with a small and a main button. Returns their clicks.
pub fn entry(ui: &mut Ui, name: &str, detail: &str, second: Option<&str>, main: &str) -> [bool; 2] {
    let small = controls::compact(ui);
    let rect = ui.allocate_space(vec2(ui.available_width(), 42.)).1;
    ui.painter().rect_filled(rect, 9, Color32::WHITE.gamma_multiply(0.04));
    let width = if small { 78. } else { 88. };
    let first = Rect::from_min_size(pos2(rect.right() - width - 5., rect.top() + 5.), vec2(width, 32.));
    let other = first.translate(vec2(-width - 5., 0.));
    let left = if second.is_some() { other.left() } else { first.left() };
    for (text, size, color, y) in [(name, 13.5, TEXT, 5.), (detail, 11., MUTED, 23.)] {
        let line = controls::single_line(ui, text, controls::font(size, false), color, left - rect.left() - 18.);
        ui.painter().galley(rect.min + vec2(10., y), line, color);
    }
    let clicks = ui.push_id((name, detail), |ui| {
        let second = second.is_some_and(|label| controls::choice(ui, other, label, false).clicked());
        [second, controls::button(ui, first, main, true, false).clicked()]
    });
    // The buttons lie in the row above and need no space of their own.
    ui.add_space(-ui.spacing().item_spacing.y);
    clicks.inner
}

#[cfg(test)]
impl Panel {
    /// Example data for the preview, without a look at this PC or the internet.
    pub fn demo(&mut self, tab: usize) {
        *self = Self { opened: true, tab, ..Default::default() };
        let mut state = self.shared.lock();
        let server = |code: &str, country: &str| servers::parse_demo(code, country);
        state.servers = [("JP", "Japan"), ("JP", "Japan"), ("KR", "South Korea"), ("US", "United States")].map(|(a, b)| server(a, b)).into();
        state.settings.agreed = tab != 3;
        state.settings.country = "JP".into();
        state.settings.own = vec![Own { name: "Work".into(), l2tp: true, server: "vpn.example.com".into(), ..Default::default() }];
        state.settings.proxies = vec![Proxy::parse("proxy.example.com:8080", false).unwrap()];
        state.saved = vec!["A VPN from Windows with a long name that does not fit".into()];
        if tab == 0 {
            (state.phase, state.name) = (Phase::On, "Japan · public-vpn-90".into());
            state.place = Some(Place { ip: "192.0.2.90".into(), code: "JP".into() });
        }
        drop(state);
        if tab == 3 {
            self.tab = 0;
        }
        if tab >= 5 {
            self.tab = 3;
            // The installation is shown while QUANT still looks for the program.
            self.tailscale.demo([tailscale::Phase::On, tailscale::Phase::Missing, tailscale::Phase::Looking][tab - 5]);
        }
        if tab == 4 {
            (self.tab, self.form) = (1, Some((Own { l2tp: true, ..Default::default() }, None)));
        }
    }
}
#[test]
fn own_vpns_are_checked_and_encrypted() {
    let own = Own { name: " ".into(), l2tp: true, server: " https://vpn.example.com/ ".into(), user: "me".into(), password: "secret ž".into(), key: "key".into() };
    let saved = ready(&own).unwrap();
    assert_eq!((saved.name.as_str(), saved.server.as_str()), ("vpn.example.com", "vpn.example.com"));
    assert!(!serde_json::to_string(&saved).unwrap().contains("secret"));
    assert_eq!((unseal(&saved.password).as_deref(), unseal(&saved.key).as_deref()), (Some("secret ž"), Some("key")));
    assert!(ready(&Own { key: String::new(), ..own.clone() }).is_none());
    assert!(ready(&Own { server: "a b".into(), ..own.clone() }).is_none());
    assert!(ready(&Own { l2tp: false, key: String::new(), ..own }).is_some_and(|o| o.key.is_empty()));
}
/// Runs a small proxy on this PC, turns it on in Windows and off again.
#[test]
#[ignore = "Changes the proxy setting of Windows for a moment"]
fn a_proxy_is_checked_used_and_taken_back() {
    use std::{io::{Read, Write, copy}, net::{TcpListener, TcpStream}};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    thread::spawn(move || {
        for client in listener.incoming().flatten() {
            thread::spawn(move || {
                let (mut client, mut head) = (client, vec![]);
                while !head.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    client.read_exact(&mut byte).unwrap();
                    head.push(byte[0]);
                }
                let head = String::from_utf8(head).unwrap();
                let mut server = TcpStream::connect(head.split(' ').nth(1).unwrap()).unwrap();
                client.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
                let (mut from, mut to) = (client.try_clone().unwrap(), server.try_clone().unwrap());
                thread::spawn(move || copy(&mut from, &mut to));
                let _ = copy(&mut server, &mut client);
            });
        }
    });
    let before = Setting::read().unwrap();
    let mut panel = Panel::default();
    let ctx = Context::default();
    let until = |panel: &Panel, phase: Phase| {
        let begun = Instant::now();
        while panel.shared.lock().phase != phase {
            assert!(begun.elapsed() < Duration::from_secs(15), "{}", panel.shared.lock().error);
            thread::sleep(Duration::from_millis(10));
        }
    };
    let proxy = Proxy::parse(&address, false).unwrap();
    panel.start(Job::Proxy(proxy.clone()), &ctx, true);
    until(&panel, Phase::On);
    let during = Setting::read().unwrap();
    let saved = panel.shared.lock().settings.before.clone();
    panel.stop();
    assert_eq!(Setting::read().unwrap(), before);
    assert_eq!((during, saved), (proxy.setting(), Some(before.clone())));
    assert!(panel.shared.lock().settings.before.is_none());
    // Nothing listens there, so Windows must stay as it is.
    panel.start(Job::Proxy(Proxy::parse("127.0.0.1:9", false).unwrap()), &ctx, true);
    let begun = Instant::now();
    while panel.shared.lock().error.is_empty() && begun.elapsed() < Duration::from_secs(15) {
        assert_eq!(Setting::read().unwrap(), before);
        thread::sleep(Duration::from_millis(20));
    }
    assert!(panel.shared.lock().error.starts_with("The proxy does not work"));
}
/// The whole way of a user: choose a country, connect, look and turn it off.
#[test]
#[ignore = "Sends all traffic of this PC through a public VPN server for a moment"]
fn a_country_changes_what_websites_see() {
    let mut panel = Panel::default();
    let ctx = Context::default();
    let home = servers::place(None).unwrap();
    let six = guard::leaks();
    let list = servers::load().unwrap();
    let code = list.iter().find(|s| s.address.starts_with("public-vpn-")).unwrap().code.clone();
    panel.shared.lock().servers = list;
    let begun = Instant::now();
    panel.start(Job::Country(code.clone()), &ctx, true);
    while panel.shared.lock().place.is_none() && begun.elapsed() < Duration::from_secs(40) {
        thread::sleep(Duration::from_millis(20));
    }
    let (place, leaks, now, error) = {
        let state = panel.shared.lock();
        (state.place.clone(), state.leaks, begun.elapsed(), state.error.clone())
    };
    let open = guard::leaks();
    let begun = Instant::now();
    panel.stop();
    println!("on after {now:?}, off after {:?}, IPv6 before {six}, during {open} {error}", begun.elapsed());
    assert_eq!(place.map(|p| p.code), Some(code));
    assert!(!leaks && !open);
    assert!(link(ras::ENTRY).is_none());
    assert_eq!((servers::place(None).unwrap().code, guard::leaks()), (home.code, six));
}
#[test]
fn a_deleted_proxy_is_still_turned_off_after_a_crash() {
    let (old, proxy) = (Setting::default(), Proxy::parse("proxy.example.com:8080", false).unwrap());
    let mut settings = Settings { proxies: vec![proxy.clone()], ..Default::default() };
    settings.turning_on(old.clone(), &proxy);
    // Deleted from the list while it is on, then QUANT ends without warning.
    settings.proxies.clear();
    assert_eq!(settings.left_behind(&proxy.setting()), Some(old.clone()));
    // A setting that somebody else made stays.
    assert_eq!(settings.left_behind(&Proxy::parse("other:1", false).unwrap().setting()), None);
}
#[test]
fn the_setting_from_before_survives_a_restore_that_failed() {
    let old = Setting::default();
    let [first, second] = ["first:1", "second:2"].map(|a| Proxy::parse(a, false).unwrap());
    let mut settings = Settings::default();
    settings.turning_on(old.clone(), &first);
    // Windows refused to take the old setting back, so the first proxy is still there.
    settings.turning_on(first.setting(), &second);
    assert_eq!(settings.before, Some(old));
}

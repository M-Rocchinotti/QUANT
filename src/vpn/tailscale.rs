//! Tailscale, the private network between the user's own devices. QUANT only drives
//! the program of Tailscale and reads its JSON status. Names of other devices come
//! from the network: they are shown as text and never become an argument.
use super::{Result, banner, entry};
use crate::{
    controls, engine,
    layout::{self, MUTED, RED, TEXT, green, tr},
    system,
};
use eframe::egui::*;
use std::{
    io::{BufRead, BufReader, Read},
    net::{IpAddr, Ipv4Addr},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const DOWNLOAD: &str = "https://tailscale.com/download/windows";
/// The only pages that a sign-in may open.
const SIGN_IN: &str = "https://login.tailscale.com/";
const SHORT: Duration = Duration::from_secs(20);
const LONG: Duration = Duration::from_secs(600);
const EVERY: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub enum Phase {
    #[default]
    Looking,
    Missing,
    /// Installed, but its service does not answer.
    Silent,
    /// Another Windows user has it.
    Taken,
    SignedOut,
    /// An administrator of the network has to allow this PC.
    Approval,
    Off,
    Starting,
    On,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Device {
    pub name: String,
    pub address: IpAddr,
    pub system: String,
    pub online: bool,
    /// Offers to carry the internet traffic of others.
    offers_exit: bool,
    exit: bool,
}
impl Device {
    fn read(value: &serde_json::Value) -> Option<Self> {
        let addresses = || value["TailscaleIPs"].as_array().into_iter().flatten().filter_map(|a| a.as_str()?.parse().ok());
        let address = addresses().find(IpAddr::is_ipv4).or_else(|| addresses().next())?;
        // Phones call themselves "localhost", so the name in the network counts first.
        let label = value["DNSName"].as_str().and_then(|n| n.split('.').next()).filter(|n| !n.is_empty());
        let name = plain(label.or(value["HostName"].as_str()).unwrap_or_default(), 60);
        Some(Self {
            name: if name.is_empty() { address.to_string() } else { name },
            address,
            system: plain(value["OS"].as_str().unwrap_or_default(), 20),
            online: value["Online"] == true,
            offers_exit: value["ExitNodeOption"] == true,
            exit: value["ExitNode"] == true,
        })
    }
    pub fn detail(&self, en: bool) -> String {
        let online = if self.online { tr(en, "online", "online") } else { tr(en, "offline", "offline") };
        let system = match self.system.as_str() {
            "windows" => "Windows",
            "linux" => "Linux",
            "macOS" | "darwin" => "macOS",
            "android" => "Android",
            other => other,
        };
        [self.address.to_string().as_str(), system, online].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
    }
}
/// What `tailscale status --json` says.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Status {
    pub phase: Phase,
    pub me: Option<Device>,
    pub devices: Vec<Device>,
}
impl Status {
    fn parse(json: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(json).ok()?;
        let phase = match value["BackendState"].as_str()? {
            "Running" => Phase::On,
            "Starting" => Phase::Starting,
            "Stopped" => Phase::Off,
            "NeedsLogin" => Phase::SignedOut,
            "NeedsMachineAuth" => Phase::Approval,
            "InUseOtherUser" => Phase::Taken,
            _ => Phase::Silent,
        };
        if phase != Phase::On {
            return Some(Self { phase, ..Default::default() });
        }
        let mut devices: Vec<_> = value["Peer"].as_object().into_iter().flat_map(|p| p.values()).filter_map(Device::read).collect();
        devices.sort_by_cached_key(|d| (!d.online, d.name.to_lowercase(), d.address));
        Some(Self { phase, me: Device::read(&value["Self"]), devices })
    }
}
/// A text from the network without control or direction characters.
fn plain(text: &str, limit: usize) -> String {
    let hidden = |c: &char| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    text.chars().filter(|c| !hidden(c)).take(limit).collect::<String>().trim().into()
}
/// Addresses that Tailscale gives to its devices.
pub fn is_address(ip: Ipv4Addr) -> bool {
    ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64
}

/// The installed program, always with its full path.
fn program() -> Option<PathBuf> {
    // The service knows the folder also when it is not the usual one.
    let service = system::machine_text(r"SYSTEM\CurrentControlSet\Services\Tailscale", "ImagePath");
    let service = service.as_deref().and_then(program_folder);
    let usual = std::env::var_os("ProgramFiles").map(|p| PathBuf::from(p).join("Tailscale"));
    service.into_iter().chain(usual).map(|folder| folder.join("tailscale.exe")).find(|p| p.is_absolute() && p.is_file())
}
fn program_folder(command: &str) -> Option<PathBuf> {
    let path = match command.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next()?,
        None => command,
    };
    Some(Path::new(path).parent()?.to_owned())
}
/// The package manager of Windows. It is a link that only its full path names safely.
fn winget() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Microsoft\WindowsApps\winget.exe");
    path.symlink_metadata().is_ok().then_some(path)
}

/// Runs a program to its end and shows each line while it works.
fn run(program: &Path, args: &[&str], limit: Duration, stop: &AtomicBool, mut seen: impl FnMut(&str)) -> Result<String> {
    let mut child = engine::hidden(Command::new(program)).args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let (send, lines) = mpsc::channel();
    let outputs: [(bool, Option<Box<dyn Read + Send>>); 2] = [(false, child.stdout.take().map(|o| Box::new(o) as _)), (true, child.stderr.take().map(|o| Box::new(o) as _))];
    for (wrong, output) in outputs {
        let (send, mut output) = (send.clone(), BufReader::new(output.ok_or("output")?.take(16 << 20)));
        thread::spawn(move || {
            let mut line = vec![];
            while output.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                let _ = send.send((wrong, String::from_utf8_lossy(&line).into_owned()));
                line.clear();
            }
        });
    }
    drop(send);
    let (begun, mut ended) = (Instant::now(), None);
    let (mut text, mut problem) = (String::new(), String::new());
    loop {
        match lines.recv_timeout(Duration::from_millis(50)) {
            Ok((wrong, line)) => {
                seen(&line);
                if wrong { &mut problem } else { &mut text }.push_str(&line);
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => thread::sleep(Duration::from_millis(20)),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        // An installer can leave a program behind that keeps the output open.
        if let Some(status) = ended {
            return if std::process::ExitStatus::success(&status) { Ok(text) } else { Err(reason(&problem).or(reason(&text)).unwrap_or_else(|| status.to_string())) };
        }
        ended = child.try_wait().map_err(|e| e.to_string())?;
        if ended.is_none() && (stop.load(SeqCst) || begun.elapsed() > limit) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("timeout".into());
        }
    }
}
/// The last line that says something, without progress bars.
fn reason(text: &str) -> Option<String> {
    let line = text.split(['\r', '\n']).rfind(|l| l.trim().len() > 3 && !l.contains(['█', '▒']))?;
    Some(plain(line, 200))
}
/// The sign-in page in a line of Tailscale. Any other address is refused.
fn sign_in_link(line: &str) -> Option<&str> {
    let link = line.split_whitespace().find(|w| w.starts_with(SIGN_IN))?;
    let safe = link.len() < 300 && link.bytes().all(|b| b.is_ascii_alphanumeric() || b"/:.-_~?=&%".contains(&b));
    safe.then_some(link)
}
fn status(program: &Path) -> Status {
    let text = run(program, &["status", "--json"], SHORT, &AtomicBool::new(false), |_| {});
    text.ok().and_then(|t| Status::parse(&t)).unwrap_or(Status { phase: Phase::Silent, ..Default::default() })
}
fn look() -> Status {
    program().map_or(Status { phase: Phase::Missing, ..Default::default() }, |p| status(&p))
}

#[derive(Clone, PartialEq, Debug)]
enum Job {
    Install,
    /// Also signs in when that is needed.
    On,
    Off,
    /// The device that carries the internet traffic, or none.
    Exit(Option<IpAddr>),
}
impl Job {
    fn run(&self, program: &Path, stop: &AtomicBool, en: bool, open: impl Fn(&str)) -> Result<()> {
        let mut elsewhere = false;
        let mut opened = false;
        match self {
            Self::Install => {
                let args = ["install", "--id", "Tailscale.Tailscale", "-e", "--source", "winget", "--silent", "--accept-package-agreements", "--accept-source-agreements", "--disable-interactivity"];
                // Runs to its end even when QUANT closes, a half installation helps nobody.
                run(program, &args, LONG, &AtomicBool::new(false), |_| {})?;
            }
            Self::On => {
                let done = run(program, &["up"], LONG, stop, |line| match sign_in_link(line) {
                    Some(link) if !opened => {
                        opened = true;
                        open(link);
                    }
                    Some(_) => {}
                    None => {
                        // A link alone in its line. Notes of Tailscale have links too.
                        elsewhere |= line.trim().starts_with("https://");
                        if elsewhere && !opened {
                            stop.store(true, SeqCst);
                        }
                    }
                });
                if elsewhere && !opened {
                    return Err(tr(en, "Tenhle počítač používá vlastní přihlašovací server. Přihlas se v aplikaci Tailscale.", "This PC uses its own sign-in server. Sign in with the Tailscale app.").into());
                }
                done?;
            }
            Self::Off => drop(run(program, &["down"], SHORT, stop, |_| {})?),
            // One argument with a checked address, so a device can never add an option.
            Self::Exit(node) => {
                let node = node.map(|ip| ip.to_string()).unwrap_or_default();
                run(program, &["set", &format!("--exit-node={node}")], SHORT, stop, |_| {})?;
            }
        }
        Ok(())
    }
}
#[derive(Default)]
struct Shared {
    status: Status,
    job: Option<Job>,
    /// Counts the jobs, so an older answer never replaces a newer one.
    turn: u64,
    reading: bool,
    error: String,
}
/// Follows Tailscale while a page shows it.
#[derive(Default)]
pub struct Panel {
    shared: Arc<Mutex<Shared>>,
    asked: Option<Instant>,
    stop: Arc<AtomicBool>,
    copied: Option<(String, Instant)>,
}
fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

impl Panel {
    /// The newest status. Asks again in the background every few seconds.
    pub fn status(&mut self, ctx: &Context) -> Status {
        let mut state = lock(&self.shared);
        if !state.reading && state.job.is_none() && self.asked.is_none_or(|a| a.elapsed() > EVERY) {
            self.asked = Some(Instant::now());
            state.reading = true;
            let (shared, ctx, turn) = (self.shared.clone(), ctx.clone(), state.turn);
            thread::spawn(move || {
                let status = look();
                let mut state = lock(&shared);
                state.reading = false;
                if state.turn == turn {
                    state.status = status;
                }
                drop(state);
                ctx.request_repaint();
            });
        }
        ctx.request_repaint_after(EVERY);
        state.status.clone()
    }
    /// Ends a waiting sign-in. Tailscale itself stays as it is.
    fn stop(&self) {
        self.stop.store(true, SeqCst);
    }
    /// Like `stop`, and waits until the waiting program is gone.
    pub fn quit(&self) {
        self.stop();
        let begun = Instant::now();
        while lock(&self.shared).job == Some(Job::On) && begun.elapsed() < Duration::from_millis(500) {
            thread::sleep(Duration::from_millis(20));
        }
    }
    fn start(&mut self, job: Job, ctx: &Context, en: bool) {
        let mut state = lock(&self.shared);
        if state.job.is_some() {
            return;
        }
        state.job = Some(job.clone());
        state.turn += 1;
        state.error.clear();
        self.stop = Default::default();
        let (shared, stop, ctx) = (self.shared.clone(), self.stop.clone(), ctx.clone());
        thread::spawn(move || {
            let program = if job == Job::Install { winget() } else { program() };
            let result = match program {
                Some(program) => job.run(&program, &stop, en, |link| ctx.open_url(OpenUrl::new_tab(link))),
                None => Err(tr(en, "Program nebyl nalezen.", "The program was not found.").into()),
            };
            let status = look();
            let mut state = lock(&shared);
            (state.status, state.job) = (status, None);
            if let Err(e) = result && (!stop.load(SeqCst) || e != "timeout") {
                state.error = if e == "timeout" { tr(en, "Tailscale neodpověděl včas.", "Tailscale did not answer in time.").into() } else { e };
            }
            drop(state);
            ctx.request_repaint();
        });
    }
    /// What is on, with the switch.
    pub(super) fn head(&mut self, ui: &mut Ui, en: bool) {
        let t = |a, b| tr(en, a, b);
        let status = self.status(ui.ctx());
        let job = lock(&self.shared).job.clone();
        let on = || status.me.as_ref().map(|d| format!("{} · {}", d.name, d.address)).unwrap_or_default();
        let (title, detail, tint, button) = match (&job, status.phase) {
            (Some(Job::Install), _) => (t("Instaluji…", "Installing…"), t("Windows se může zeptat na práva správce.", "Windows may ask for administrator rights.").into(), TEXT, None),
            (Some(Job::On), Phase::SignedOut) => (t("Přihlašuji…", "Signing in…"), t("Dokonči přihlášení v prohlížeči.", "Finish the sign-in in your browser.").into(), TEXT, Some(t("Zrušit", "Cancel"))),
            (Some(Job::On), _) => (t("Zapínám…", "Turning on…"), String::new(), TEXT, Some(t("Zrušit", "Cancel"))),
            (Some(Job::Off), _) => (t("Vypínám…", "Turning off…"), String::new(), TEXT, None),
            (_, Phase::On) => (t("Tailscale zapnutý", "Tailscale on"), on(), green(), Some(t("Vypnout", "Turn off"))),
            (_, Phase::Off) => (t("Tailscale vypnutý", "Tailscale off"), t("Tvoje zařízení tenhle počítač nevidí.", "Your devices cannot see this PC.").into(), MUTED, Some(t("Zapnout", "Turn on"))),
            (_, Phase::Starting) => (t("Připojuji…", "Connecting…"), String::new(), TEXT, None),
            (_, Phase::SignedOut) => (t("Nepřihlášeno", "Signed out"), t("Přihlas se ke svému účtu Tailscale.", "Sign in to your Tailscale account.").into(), MUTED, Some(t("Přihlásit", "Sign in"))),
            (_, Phase::Approval) => (t("Čeká na schválení", "Waiting for approval"), t("Správce sítě musí tenhle počítač povolit.", "The admin of the network has to allow this PC.").into(), TEXT, None),
            (_, Phase::Taken) => (t("Používá ho jiný uživatel", "Used by somebody else"), t("Tailscale je zapnutý u jiného uživatele Windows.", "Another Windows user has Tailscale on.").into(), MUTED, None),
            (_, Phase::Silent) => (t("Tailscale neodpovídá", "Tailscale does not answer"), t("Jeho služba nebo aplikace neběží.", "Its service or app is not running.").into(), RED, None),
            (_, Phase::Missing) => (t("Tailscale tu není", "Tailscale is not installed"), t("Je zdarma pro osobní použití.", "It is free for personal use.").into(), MUTED, None),
            (_, Phase::Looking) => (t("Hledám Tailscale…", "Looking for Tailscale…"), String::new(), MUTED, None),
        };
        if banner(ui, title, &detail, tint, button) {
            match (job, status.phase) {
                (Some(_), _) => self.stop(),
                (None, Phase::On) => self.start(Job::Off, &ui.ctx().clone(), en),
                _ => self.start(Job::On, &ui.ctx().clone(), en),
            }
        }
    }
    pub(super) fn body(&mut self, ui: &mut Ui, en: bool) {
        let t = |a, b| tr(en, a, b);
        let (status, busy, error) = {
            let state = lock(&self.shared);
            (state.status.clone(), state.job.is_some(), state.error.clone())
        };
        if !error.is_empty() {
            ui.add(Label::new(RichText::new(error).color(RED)).wrap());
        }
        controls::hint(ui, match status.phase {
            Phase::Silent => t(
                "Spusť aplikaci Tailscale. Když to nepomůže, restartuj počítač nebo Tailscale znovu nainstaluj.",
                "Start the Tailscale app. If that does not help, restart the PC or install Tailscale again.",
            ),
            Phase::On => t(
                "Tvoje zařízení se vidí odkudkoli, šifrovaně a bez otevírání portů na routeru.",
                "Your devices see each other from anywhere, encrypted and without open ports on your router.",
            ),
            _ => t(
                "Tailscale spojí tvoje počítače a telefony do soukromé sítě, i když je každý jinde. Hodí se pro vzdálenou plochu. Na každém zařízení se přihlas stejným účtem. Tvoji adresu na webu nezmění.",
                "Tailscale joins your PCs and phones into a private network, also when each is somewhere else. It is good for remote desktop. Sign in with the same account on every device. It does not change the address that websites see.",
            ),
        });
        match status.phase {
            Phase::Missing => {
                let label = t("Nainstalovat Tailscale", "Install Tailscale");
                if winget().is_some() && ui.add_enabled_ui(!busy, |ui| layout::action_cell(ui, label, true)).inner {
                    self.start(Job::Install, &ui.ctx().clone(), en);
                }
                if layout::action_cell(ui, t("Otevřít stránku ke stažení", "Open the download page"), false) {
                    ui.ctx().open_url(OpenUrl::new_tab(DOWNLOAD));
                }
                ui.add(Label::new(RichText::new(t("Instalací přijímáš podmínky Tailscale.", "By installing you accept the terms of Tailscale.")).color(MUTED)).wrap());
            }
            Phase::Silent => {
                if layout::action_cell(ui, t("Otevřít aplikaci Tailscale", "Open the Tailscale app"), true) {
                    let app = program().map(|p| p.with_file_name("tailscale-ipn.exe"));
                    if let Err(e) = app.ok_or(String::new()).and_then(|p| Command::new(p).spawn().map_err(|e| e.to_string())) {
                        lock(&self.shared).error = e;
                    }
                }
            }
            Phase::On => self.devices(ui, &status, busy, en),
            _ => {}
        }
    }
    fn devices(&mut self, ui: &mut Ui, status: &Status, busy: bool, en: bool) {
        let t = |a, b| tr(en, a, b);
        let current = status.devices.iter().find(|d| d.exit).map(|d| d.address.to_string()).unwrap_or_default();
        let mut exits = vec![(String::new(), t("Žádný", "None").to_owned())];
        exits.extend(status.devices.iter().filter(|d| d.offers_exit && d.online || d.exit).map(|d| (d.address.to_string(), d.name.clone())));
        if exits.len() > 1 {
            let mut choice = current.clone();
            ui.add_enabled_ui(!busy, |ui| controls::dropdown(ui, "tailscale-exit", t("Internet přes zařízení", "Internet through a device"), &mut choice, &exits));
            if choice != current {
                self.start(Job::Exit(choice.parse().ok()), &ui.ctx().clone(), en);
            }
            if !current.is_empty() {
                ui.add(Label::new(RichText::new(t("Weby vidí adresu tohohle zařízení. Nepoužívej to spolu s VPN z ostatních karet.", "Websites see the address of that device. Do not combine it with a VPN from the other tabs.")).color(MUTED)).wrap());
            }
        }
        ui.label(RichText::new(t("Tenhle počítač", "This PC")).strong());
        if let Some(me) = &status.me {
            self.row(ui, me, en);
        }
        ui.label(RichText::new(t("Zařízení", "Devices")).strong());
        if status.devices.is_empty() {
            ui.add(Label::new(RichText::new(t("Zatím žádné. Nainstaluj Tailscale i na druhém zařízení a přihlas se stejným účtem.", "None yet. Install Tailscale on the other device too and sign in with the same account.")).color(MUTED)).wrap());
        }
        for device in &status.devices {
            self.row(ui, device, en);
        }
    }
    fn row(&mut self, ui: &mut Ui, device: &Device, en: bool) {
        let address = device.address.to_string();
        let copied = self.copied.as_ref().is_some_and(|(a, at)| *a == address && at.elapsed() < Duration::from_secs(2));
        let label = if copied { tr(en, "Hotovo", "Copied") } else { tr(en, "Kopírovat", "Copy") };
        if entry(ui, &device.name, &device.detail(en), None, label)[1] {
            ui.ctx().copy_text(address.clone());
            self.copied = Some((address, Instant::now()));
            ui.ctx().request_repaint_after(Duration::from_secs(2));
        }
    }
}

#[cfg(test)]
const EXAMPLE: &str = r#"{
  "BackendState": "Running", "AuthURL": "",
  "Self": {"HostName": "GAMING-PC", "DNSName": "gaming-pc.example.ts.net.", "OS": "windows", "TailscaleIPs": ["fd7a:115c:a1e0::1", "100.64.0.10"], "Online": true},
  "Peer": {
    "a": {"HostName": "localhost", "DNSName": "pixel.example.ts.net.", "OS": "android", "TailscaleIPs": ["100.64.0.12"], "Online": false},
    "b": {"HostName": "WORK", "DNSName": "work-pc.example.ts.net.", "OS": "windows", "TailscaleIPs": ["100.64.0.11"], "Online": true},
    "c": {"HostName": "nas", "DNSName": "home-server.example.ts.net.", "OS": "linux", "TailscaleIPs": ["100.64.0.13"], "Online": true, "ExitNodeOption": true},
    "d": {"HostName": "--exit-node=evil\u202e\n\u0007", "DNSName": "", "OS": "linux", "TailscaleIPs": ["100.64.0.14"], "Online": false},
    "e": {"HostName": "broken", "TailscaleIPs": ["--force"]}
  }
}"#;
#[cfg(test)]
impl Panel {
    /// Example devices for the previews. It never asks the real Tailscale.
    pub fn demo(&mut self, phase: Phase) {
        *self = Self { asked: Some(Instant::now() + Duration::from_secs(3600)), ..Default::default() };
        let mut status = Status { phase, ..Default::default() };
        if phase == Phase::On {
            status = Status::parse(EXAMPLE).unwrap();
            status.devices.retain(|d| !d.name.contains("evil"));
        }
        lock(&self.shared).status = status;
    }
}
#[test]
fn the_status_is_understood_and_names_stay_text() {
    let status = Status::parse(EXAMPLE).unwrap();
    assert_eq!(status.phase, Phase::On);
    let me = status.me.unwrap();
    assert_eq!((me.name.as_str(), me.address.to_string().as_str()), ("gaming-pc", "100.64.0.10"));
    // Online first, then by name. Without a real address a device is left out.
    let names: Vec<_> = status.devices.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["home-server", "work-pc", "--exit-node=evil", "pixel"]);
    assert!(status.devices[0].offers_exit && !status.devices[1].offers_exit);
    for (state, phase) in [("Stopped", Phase::Off), ("NeedsLogin", Phase::SignedOut), ("NeedsMachineAuth", Phase::Approval), ("NoState", Phase::Silent)] {
        assert_eq!(Status::parse(&format!(r#"{{"BackendState":"{state}","Self":null,"Peer":null}}"#)).unwrap().phase, phase);
    }
    assert!(Status::parse("failed to connect").is_none() && Status::parse("{}").is_none());
}
#[test]
fn only_the_sign_in_page_of_tailscale_opens() {
    assert_eq!(sign_in_link("\thttps://login.tailscale.com/a/0123abc\r\n"), Some("https://login.tailscale.com/a/0123abc"));
    for line in ["https://login.tailscale.com.evil.example/a", "http://login.tailscale.com/a", "https://login.tailscale.com@evil.example/", "https://login.tailscale.com/a\"&calc", "To authenticate, visit:"] {
        assert_eq!(sign_in_link(line), None, "{line}");
    }
}
#[test]
fn addresses_and_folders_of_tailscale() {
    for (ip, ours) in [([100, 64, 0, 1], true), ([100, 127, 255, 254], true), ([100, 63, 0, 1], false), ([100, 128, 0, 1], false), ([192, 168, 1, 2], false)] {
        assert_eq!(is_address(ip.into()), ours, "{ip:?}");
    }
    let folder = Some(PathBuf::from(r"C:\Program Files\Tailscale"));
    assert_eq!(program_folder(r#""C:\Program Files\Tailscale\tailscaled.exe" --x"#), folder);
    assert_eq!(program_folder(r"C:\Program Files\Tailscale\tailscaled.exe"), folder);
}
/// A small script plays Tailscale and writes down how it was called.
#[test]
fn a_fake_tailscale_gets_the_right_commands() {
    let folder = tempfile::tempdir().unwrap();
    let fake = folder.path().join("tailscale.cmd");
    let calls = || std::fs::read_to_string(folder.path().join("calls.txt")).unwrap_or_default().lines().map(|l| l.trim().replace('"', "")).collect::<Vec<_>>();
    std::fs::write(folder.path().join("status.json"), EXAMPLE).unwrap();
    std::fs::write(&fake, concat!(
        "@echo off\r\n>>\"%~dp0calls.txt\" echo %*\r\n",
        "if \"%1\"==\"status\" type \"%~dp0status.json\" & exit /b 0\r\n",
        "if \"%1\"==\"up\" goto up\r\n",
        "if \"%1\"==\"down\" echo the service said no 1>&2 & exit /b 1\r\n",
        "exit /b 0\r\n:up\r\n",
        "if exist \"%~dp0other.txt\" (echo https://own.example/register 1>&2) else (echo https://login.tailscale.com/a/123 1>&2)\r\n",
        "if exist \"%~dp0wait.txt\" ping -n 3 127.0.0.1 >nul\r\nexit /b 0\r\n",
    )).unwrap();
    assert_eq!(status(&fake).devices.len(), 4);
    let links = Mutex::new(vec![]);
    let act = |job: Job, stop: &AtomicBool| job.run(&fake, stop, true, |l| links.lock().unwrap().push(l.to_owned()));
    let go = AtomicBool::new(false);
    assert_eq!(act(Job::On, &go), Ok(()));
    assert_eq!(*links.lock().unwrap(), ["https://login.tailscale.com/a/123"]);
    assert_eq!(act(Job::Exit(Some([100, 64, 0, 13].into())), &go), Ok(()));
    assert_eq!(act(Job::Exit(None), &go), Ok(()));
    assert_eq!(act(Job::Off, &go), Err("the service said no".into()));
    assert_eq!(calls(), ["status --json", "up", "set --exit-node=100.64.0.13", "set --exit-node=", "down"]);
    // Cancel ends a sign-in that still waits.
    std::fs::write(folder.path().join("wait.txt"), "").unwrap();
    let (begun, stop) = (Instant::now(), AtomicBool::new(true));
    assert_eq!(act(Job::On, &stop), Err("timeout".into()));
    assert!(begun.elapsed() < Duration::from_millis(1500));
    // A page of another server is never opened.
    std::fs::write(folder.path().join("other.txt"), "").unwrap();
    links.lock().unwrap().clear();
    assert!(act(Job::On, &AtomicBool::new(false)).is_err_and(|e| e.contains("own sign-in server")));
    assert!(links.lock().unwrap().is_empty());
}
/// Only reads, and shows nothing about the devices.
#[test]
#[ignore = "Needs Tailscale and winget on this PC"]
fn the_real_programs_answer() {
    let status = look();
    assert!(!matches!(status.phase, Phase::Looking | Phase::Missing | Phase::Silent), "{:?}", status.phase);
    // The phone tools find the same address at the adapter of Tailscale.
    let found = status.me.is_some_and(|d| matches!(d.address, IpAddr::V4(ip) if crate::phone::may_listen(ip)));
    assert!(status.phase != Phase::On || found);
    assert!(run(&winget().unwrap(), &["--version"], SHORT, &AtomicBool::new(false), |_| {}).unwrap().starts_with('v'));
}

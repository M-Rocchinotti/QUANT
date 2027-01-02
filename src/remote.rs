//! Remote desktop: controls another PC with the client that is part of Windows and
//! shows what this PC needs to be controlled. QUANT never asks for a password and
//! never changes the setting of Windows.
use super::{
    controls,
    layout::{self, MUTED, RED, TEXT, green, tr},
    system,
    vpn::{banner, entry, tailscale},
};
use eframe::egui::*;
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    net::{IpAddr, Ipv6Addr},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const RECENT: usize = 8;
const PORT: u32 = 3389;
/// Window sizes next to full screen and all monitors.
const SIZES: [(u32, u32); 4] = [(1920, 1080), (1600, 900), (1280, 720), (1024, 768)];

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
struct Settings {
    recent: Vec<String>,
    /// "full", "all" or a size such as "1600x900".
    view: String,
    clipboard: bool,
    drives: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self { recent: vec![], view: "full".into(), clipboard: true, drives: false }
    }
}
impl Settings {
    fn used(&mut self, address: &str) {
        self.recent.retain(|a| a != address);
        self.recent.insert(0, address.into());
        self.recent.truncate(RECENT);
    }
    /// The file that tells the client of Windows what to do. `address` is checked.
    fn file(&self, address: &str) -> String {
        let size = SIZES.into_iter().find(|(w, h)| self.view == format!("{w}x{h}"));
        let (width, height) = size.unwrap_or(SIZES[0]);
        let on = u8::from;
        [
            format!("full address:s:{address}"),
            format!("screen mode id:i:{}", if size.is_some() { 1 } else { 2 }),
            format!("use multimon:i:{}", on(self.view == "all")),
            format!("desktopwidth:i:{width}"),
            format!("desktopheight:i:{height}"),
            // The picture follows when the window changes its size.
            "dynamic resolution:i:1".into(),
            format!("redirectclipboard:i:{}", on(self.clipboard)),
            format!("drivestoredirect:s:{}", if self.drives { "*" } else { "" }),
            // Everything else of this PC stays here unless Windows is told otherwise.
            "redirectprinters:i:0".into(),
            "redirectcomports:i:0".into(),
            "redirectsmartcards:i:0".into(),
            "redirectwebauthn:i:0".into(),
            "redirectposdevices:i:0".into(),
            "devicestoredirect:s:".into(),
            "camerastoredirect:s:".into(),
            "audiocapturemode:i:0".into(),
            "audiomode:i:0".into(),
            // Warn when the other PC cannot prove who it is, and sign in before its desktop opens.
            "authentication level:i:2".into(),
            "enablecredsspsupport:i:1".into(),
            "autoreconnection enabled:i:1\r\n".into(),
        ]
        .join("\r\n")
    }
}
/// A PC name or address with an optional port. Nothing else may reach the file.
fn address(text: &str) -> Option<String> {
    let text = text.trim();
    if let Ok(ip) = text.parse::<Ipv6Addr>() {
        return Some(format!("[{ip}]"));
    }
    let port = |p: &str| p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|p| p > 0);
    if let Some(rest) = text.strip_prefix('[') {
        let (ip, end) = rest.split_once(']')?;
        ip.parse::<Ipv6Addr>().ok()?;
        return (end.is_empty() || end.strip_prefix(':').is_some_and(port)).then(|| text.into());
    }
    let (host, number) = text.split_once(':').map_or((text, None), |(h, p)| (h, Some(p)));
    let part = |p: &str| !p.is_empty() && p.len() < 64 && !p.starts_with('-') && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
    (host.len() < 254 && host.split('.').all(part) && number.is_none_or(port)).then(|| text.into())
}
fn system32(file: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or(r"C:\Windows".into())).join("System32").join(file)
}
/// Starts the client. The file lies in an own folder that goes when the client ends.
fn launch(client: &Path, text: &str) -> std::io::Result<JoinHandle<()>> {
    let folder = tempfile::Builder::new().prefix("quant-remote-").tempdir()?;
    let path = folder.path().join("QUANT.rdp");
    std::fs::File::create_new(&path)?.write_all(text.as_bytes())?;
    let mut child = Command::new(client).arg(&path).spawn()?;
    Ok(thread::spawn(move || {
        let _ = child.wait();
        drop(folder);
    }))
}
/// Opens one of the two fixed pages of the Windows settings.
fn open_settings(page: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let none = std::ptr::null();
    unsafe { ShellExecuteW(std::ptr::null_mut(), none, system::wide(page).as_ptr(), none, none, 1) };
}

/// What Windows says about this PC as the one that is controlled.
#[derive(Clone, Default, PartialEq, Debug)]
struct Host {
    /// Windows Home has no host for remote desktop.
    home: bool,
    on: bool,
    /// A company decides about it.
    managed: bool,
    port: u32,
    name: String,
    /// Address and where it works.
    addresses: Vec<(String, bool)>,
}
impl Host {
    fn read() -> Self {
        const VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        const SERVER: &str = r"SYSTEM\CurrentControlSet\Control\Terminal Server";
        let policy = system::machine_number(r"SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services", "fDenyTSConnections");
        let denied = policy.or_else(|| system::machine_number(SERVER, "fDenyTSConnections"));
        let mut addresses: Vec<_> = if_addrs::get_if_addrs()
            .unwrap_or_default()
            .into_iter()
            .filter(|nic| nic.is_oper_up())
            .filter_map(|nic| match nic.ip() {
                IpAddr::V4(ip) if super::phone::is_tailscale(&nic) => Some((ip.to_string(), true)),
                IpAddr::V4(ip) if ip.is_private() => Some((ip.to_string(), false)),
                _ => None,
            })
            .collect();
        addresses.sort_by_key(|(ip, far)| (*far, !ip.starts_with("192.168."), ip.clone()));
        Self {
            home: system::machine_text(VERSION, "EditionID").is_some_and(|e| is_home(&e)),
            on: denied == Some(0),
            managed: policy.is_some(),
            port: system::machine_number(&format!(r"{SERVER}\WinStations\RDP-Tcp"), "PortNumber").unwrap_or(PORT),
            name: std::env::var("COMPUTERNAME").unwrap_or_default(),
            addresses,
        }
    }
}
fn is_home(edition: &str) -> bool {
    // Core, CoreN, CoreSingleLanguage and CoreCountrySpecific.
    edition.starts_with("Core")
}

#[derive(Default)]
pub struct Panel {
    settings: Option<Settings>,
    tab: usize,
    address: String,
    error: String,
    tailscale: tailscale::Panel,
    host: Arc<Mutex<Option<Host>>>,
    asked: Option<Instant>,
    copied: Option<(String, Instant)>,
}
impl Panel {
    fn save(&mut self, change: impl FnOnce(&mut Settings)) {
        let settings = self.settings.get_or_insert_default();
        change(settings);
        // Tests must not write into the settings of the user.
        if !cfg!(test) && let Err(e) = super::write("remote", settings) {
            self.error = e.to_string();
        }
    }
    fn connect(&mut self, text: &str, en: bool) {
        let Some(target) = address(text) else {
            self.error = tr(en, "Zadej název počítače nebo adresu, například office-pc nebo 192.168.1.20.", "Enter a PC name or an address, for example office-pc or 192.168.1.20.").into();
            return;
        };
        self.error.clear();
        self.save(|s| s.used(&target));
        let file = self.settings.get_or_insert_default().file(&target);
        if let Err(e) = launch(&system32("mstsc.exe"), &file) {
            self.error = format!("{} {e}", tr(en, "Vzdálenou plochu nejde spustit.", "Remote Desktop could not be started."));
        }
    }
    fn control(&mut self, ui: &mut Ui, en: bool) {
        let t = |a, b| tr(en, a, b);
        controls::hint(ui, t(
            "Otevře Připojení ke vzdálené ploše z Windows. Heslo zadáš až ve Windows, QUANT ho nevidí. Windows se může nejdřív zeptat, jestli připojení věříš: zkontroluj adresu a co se sdílí.",
            "Opens Remote Desktop Connection of Windows. You enter the password in Windows, QUANT never sees it. Windows may first ask whether you trust the connection: check the address and what is shared.",
        ));
        let row = ui.allocate_space(vec2(ui.available_width(), 34.)).1;
        let button = row.with_min_x(row.right() - if controls::compact(ui) { 74. } else { 104. });
        let edit = TextEdit::singleline(&mut self.address).char_limit(260).margin(Margin::symmetric(10, 7)).hint_text(t("Název nebo adresa počítače", "Name or address of the PC"));
        let edit = controls::place(ui, row.with_max_x(button.left() - 5.), edit);
        if edit.changed() {
            self.error.clear();
        }
        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let mut target = (controls::button(ui, button, t("Připojit", "Connect"), true, true).clicked() || enter).then(|| self.address.clone());
        if !self.error.is_empty() {
            ui.add(Label::new(RichText::new(&self.error).color(RED)).wrap());
        }
        let status = self.tailscale.status(ui.ctx());
        let settings = self.settings.get_or_insert_default().clone();
        if !settings.recent.is_empty() {
            ui.label(RichText::new(t("Naposledy", "Recent")).strong());
        }
        for recent in &settings.recent {
            let known = status.devices.iter().find(|d| d.address.to_string() == *recent);
            let detail = known.map_or(t("Počítač", "PC").to_owned(), |d| d.detail(en));
            match entry(ui, known.map_or(recent, |d| &d.name), &detail, Some(t("Odebrat", "Remove")), t("Připojit", "Connect")) {
                [true, _] => self.save(|s| s.recent.retain(|a| a != recent)),
                [_, true] => target = Some(recent.clone()),
                _ => {}
            }
        }
        // Only Windows has the host that the client of Windows understands.
        let devices: Vec<_> = status.devices.iter().filter(|d| d.system == "windows" && !settings.recent.contains(&d.address.to_string())).collect();
        if !devices.is_empty() {
            ui.label(RichText::new("Tailscale").strong());
        }
        for device in devices {
            if entry(ui, &device.name, &device.detail(en), None, t("Připojit", "Connect"))[1] {
                target = Some(device.address.to_string());
            }
        }
        if status.phase != tailscale::Phase::On && status.phase != tailscale::Phase::Looking {
            ui.add(Label::new(RichText::new(t(
                "Počítač mimo domácí síť? Zapni Tailscale v nástroji VPN a proxy na obou počítačích a objeví se tady.",
                "Is the PC outside your home network? Turn on Tailscale in the VPN & proxy tool on both PCs and it shows up here.",
            )).color(MUTED)).wrap());
        }
        let mut new = settings.clone();
        let mut views = vec![("full".to_owned(), t("Celá obrazovka", "Full screen").to_owned()), ("all".into(), t("Všechny monitory", "All monitors").into())];
        views.extend(SIZES.map(|(w, h)| (format!("{w}x{h}"), format!("{} {w} × {h}", t("Okno", "Window")))));
        controls::dropdown(ui, "remote-view", t("Obraz", "Picture"), &mut new.view, &views);
        controls::setting(ui, &mut new.clipboard, t("Společná schránka", "Share the clipboard"), t("Kopírování funguje mezi oběma počítači.", "Copy and paste works between both PCs."), false);
        controls::setting(ui, &mut new.drives, t("Sdílet moje disky", "Share my drives"), t("Druhý počítač uvidí všechny tvoje soubory. Zapni to jen u počítače, kterému věříš.", "The other PC sees all your files. Turn it on only for a PC you trust."), false);
        if new != settings {
            self.save(|s| *s = Settings { recent: std::mem::take(&mut s.recent), ..new });
        }
        if let Some(target) = target {
            self.connect(&target, en);
        }
    }
    fn host(&mut self, ui: &mut Ui, en: bool) {
        let t = |a, b| tr(en, a, b);
        if self.asked.is_none_or(|a| a.elapsed() > Duration::from_secs(3)) {
            self.asked = Some(Instant::now());
            let (host, ctx) = (self.host.clone(), ui.ctx().clone());
            thread::spawn(move || {
                *host.lock().unwrap() = Some(Host::read());
                ctx.request_repaint();
            });
        }
        ui.ctx().request_repaint_after(Duration::from_secs(3));
        let Some(host) = self.host.lock().unwrap().clone() else { return };
        let (title, detail, tint) = if host.home {
            (t("Windows Home to neumí", "Windows Home cannot do this"), t("Je potřeba Windows Pro, Enterprise nebo Education.", "It needs Windows Pro, Enterprise or Education."), MUTED)
        } else if host.on {
            (t("Vzdálená plocha je zapnutá", "Remote desktop is on"), t("Tenhle počítač jde ovládat na dálku.", "This PC can be controlled from elsewhere."), green())
        } else if host.managed {
            (t("Vzdálená plocha je vypnutá", "Remote desktop is off"), t("Rozhoduje o tom správce počítače.", "The administrator of this PC decides about it."), MUTED)
        } else {
            (t("Vzdálená plocha je vypnutá", "Remote desktop is off"), t("Zapni ji v nastavení Windows.", "Turn it on in the Windows settings."), TEXT)
        };
        let open = (!host.home).then_some(t("Nastavení", "Settings"));
        if banner(ui, title, detail, tint, open) {
            open_settings("ms-settings:remotedesktop");
        }
        if host.home {
            controls::hint(ui, t(
                "Z tohohle počítače můžeš ovládat jiné. Aby někdo ovládal tenhle, musel bys přejít na Windows Pro nebo použít jiný program.",
                "You can control other PCs from here. To let others control this one, you would need Windows Pro or another program.",
            ));
            return;
        }
        ui.label(RichText::new(t("Kam se připojit", "Where to connect")).strong());
        let port = if host.port == PORT { String::new() } else { format!(":{}", host.port) };
        self.copy_row(ui, format!("{}{port}", host.name), t("Název počítače, ve stejné síti", "PC name, in the same network"), en);
        for (ip, far) in &host.addresses {
            let place = if *far { t("Tailscale, odkudkoli", "Tailscale, from anywhere") } else { t("Ve stejné síti", "In the same network") };
            self.copy_row(ui, format!("{ip}{port}"), place, en);
        }
        ui.label(RichText::new(t("Co potřebuje druhá strana", "What the other side needs")).strong());
        for line in [
            t("• Windows: tenhle nástroj nebo Připojení ke vzdálené ploše, stačí i Home. Mac, iPhone, iPad a Android: aplikaci Windows App od Microsoftu.", "• Windows: this tool or Remote Desktop Connection, Home is enough. Mac, iPhone, iPad and Android: the Windows App by Microsoft."),
            t("• Jméno a heslo účtu na tomhle počítači, u účtu Microsoft e-mail a jeho heslo. PIN nestačí a účet musí mít heslo.", "• The name and password of an account on this PC, for a Microsoft account its e-mail and password. A PIN is not enough and the account must have a password."),
            t("• Účet správce, nebo uživatele přidaného v nastavení vzdálené plochy.", "• An administrator account, or a user who was added in the remote desktop settings."),
            t("• Mimo domácí síť Tailscale na obou stranách. Neotevírej vzdálenou plochu na routeru do internetu.", "• Outside your home network, Tailscale on both sides. Do not open remote desktop on your router to the internet."),
        ] {
            ui.add(Label::new(RichText::new(line).color(MUTED)).wrap());
        }
        ui.label(RichText::new(t("Počítač musí být vzhůru", "The PC has to be awake")).strong());
        ui.add(Label::new(RichText::new(t(
            "Uspaný nebo vypnutý počítač se připojit nedá. Nastav uspání na Nikdy, když ho budeš potřebovat. Obrazovka se vypnout může.",
            "Nobody can connect to a PC that sleeps or is off. Set sleep to Never while you need it. The screen may turn off.",
        )).color(MUTED)).wrap());
        if layout::action_cell(ui, t("Nastavení uspání", "Sleep settings"), false) {
            open_settings("ms-settings:powersleep");
        }
    }
    fn copy_row(&mut self, ui: &mut Ui, text: String, detail: &str, en: bool) {
        let copied = self.copied.as_ref().is_some_and(|(c, at)| *c == text && at.elapsed() < Duration::from_secs(2));
        if entry(ui, &text, detail, None, if copied { tr(en, "Hotovo", "Copied") } else { tr(en, "Kopírovat", "Copy") })[1] {
            ui.ctx().copy_text(text.clone());
            self.copied = Some((text, Instant::now()));
        }
    }
    pub fn ui(&mut self, ui: &mut Ui, en: bool) {
        if self.settings.is_none() {
            self.settings = Some(if cfg!(test) { Default::default() } else { super::read("remote") });
        }
        if controls::tabs(ui, "remote", &mut self.tab, &[tr(en, "Ovládat jiný počítač", "Control another PC"), tr(en, "Ovládat tenhle počítač", "Let others control this PC")]) {
            self.error.clear();
        }
        ui.add_space(if controls::compact(ui) { 3. } else { 8. });
        match self.tab {
            0 => self.control(ui, en),
            _ => self.host(ui, en),
        }
    }
}

#[cfg(test)]
impl Panel {
    /// Example data for the previews, without a look at this PC.
    pub fn demo(&mut self, page: usize) {
        *self = Self { tab: page.min(1), asked: Some(Instant::now() + Duration::from_secs(3600)), ..Default::default() };
        self.settings = Some(Settings { recent: vec!["office-pc".into(), "100.64.0.11".into()], ..Default::default() });
        self.tailscale.demo(tailscale::Phase::On);
        let addresses = vec![("192.168.1.20".into(), false), ("100.64.0.10".into(), true)];
        *self.host.lock().unwrap() = Some(Host { home: page == 2, on: true, managed: false, port: PORT, name: "GAMING-PC".into(), addresses });
    }
}
#[test]
fn only_names_and_addresses_reach_the_file() {
    for good in ["office-pc", "192.168.1.20", "pc.example.com:3390", "[fd7a::1]:3389", "PC_1"] {
        assert_eq!(address(&format!(" {good} ")).as_deref(), Some(good));
    }
    assert_eq!(address("fd7a::1").as_deref(), Some("[fd7a::1]"));
    for bad in ["", "-v", "a b", "pc\r\ndrivestoredirect:s:*", "pc:0", "pc:99999", "pc:+1", "pc:", "a..b", "pc/admin", "\\\\pc\\share", "[pc]", "[::1]x", "počítač", "pc:1:2"] {
        assert_eq!(address(bad), None, "{bad:?}");
    }
}
#[test]
fn the_file_shares_only_what_the_user_wants() {
    let lines = |s: &Settings| s.file("office-pc").lines().map(str::to_owned).collect::<Vec<_>>();
    let has = |s: &Settings, line: &str| assert!(lines(s).iter().any(|l| l == line), "{line}");
    let normal = Settings::default();
    for line in ["full address:s:office-pc", "screen mode id:i:2", "use multimon:i:0", "redirectclipboard:i:1", "drivestoredirect:s:", "authentication level:i:2", "audiocapturemode:i:0"] {
        has(&normal, line);
    }
    let other = Settings { view: "1600x900".into(), clipboard: false, drives: true, ..normal.clone() };
    for line in ["screen mode id:i:1", "desktopwidth:i:1600", "desktopheight:i:900", "redirectclipboard:i:0", "drivestoredirect:s:*"] {
        has(&other, line);
    }
    has(&Settings { view: "all".into(), ..normal.clone() }, "use multimon:i:1");
    // Every line has the form of Windows, and no password or user name is in it.
    for line in lines(&normal) {
        let parts: Vec<_> = line.splitn(3, ':').collect();
        assert!(parts.len() == 3 && ["i", "s"].contains(&parts[1]), "{line}");
        assert!(!line.contains("password") && !line.contains("username"), "{line}");
    }
}
#[test]
fn recent_addresses_stay_short_and_unique() {
    let mut settings = Settings::default();
    for i in 0..12 {
        settings.used(&format!("pc{i}"));
    }
    settings.used("pc8");
    assert_eq!(settings.recent, ["pc8", "pc11", "pc10", "pc9", "pc7", "pc6", "pc5", "pc4"]);
}
/// A small script plays the client of Windows and keeps what it was given.
#[test]
fn the_client_gets_a_file_that_is_deleted_after_it() {
    let folder = tempfile::tempdir().unwrap();
    let fake = folder.path().join("client.cmd");
    std::fs::write(&fake, "@copy /y %1 \"%~dp0copy.rdp\" >nul\r\n@echo %~1>\"%~dp0path.txt\"\r\n").unwrap();
    let text = Settings::default().file("office-pc");
    launch(&fake, &text).unwrap().join().unwrap();
    assert_eq!(std::fs::read_to_string(folder.path().join("copy.rdp")).unwrap(), text);
    let path = PathBuf::from(std::fs::read_to_string(folder.path().join("path.txt")).unwrap().trim());
    assert!(path.is_absolute() && !path.exists() && !path.parent().unwrap().exists());
    assert!(launch(&folder.path().join("missing.exe"), &text).is_err());
}
#[test]
fn windows_editions_and_client() {
    for (edition, home) in [("Core", true), ("CoreSingleLanguage", true), ("Professional", false), ("Enterprise", false), ("Education", false), ("ServerStandard", false)] {
        assert_eq!(is_home(edition), home, "{edition}");
    }
    let client = system32("mstsc.exe");
    assert!(client.is_absolute() && client.ends_with(r"System32\mstsc.exe"));
    // Reads the registry only.
    let host = Host::read();
    assert!(!host.name.is_empty() && host.port > 0);
}

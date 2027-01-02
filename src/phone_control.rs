//! Phone on the PC: shows and controls an Android phone with scrcpy, a separate
//! program that QUANT downloads into its own folder. The page is here, the work
//! is in `phone_control/`.
use super::{
    controls,
    layout::{self, MUTED, RED, TEXT, green, tr},
    process_group::{Stop, ask},
};
use eframe::egui::*;
use quant::{engine::Result, system};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::SeqCst},
        mpsc::Receiver,
    },
    time::{Duration, Instant},
};

mod adb;
mod session;
#[cfg(test)]
mod tests;
mod usb;
mod watch;
use adb::{Adb, Device, State};
use session::{Options, Session};
use watch::{Found, Hub};

#[derive(Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    options: Options,
    /// Phones reached over Wi-Fi before, the latest first.
    addresses: Vec<String>,
}
impl Settings {
    fn remember(&mut self, address: String) {
        self.addresses.retain(|known| *known != address);
        self.addresses.insert(0, address);
        self.addresses.truncate(5);
    }
}
fn folder() -> PathBuf {
    super::dir().join(adb::FOLDER)
}
/// What an action on the side says in the end.
struct Answer {
    said: Result<String>,
    /// An address which worked and is worth keeping.
    address: Option<String>,
}
impl From<Result<String>> for Answer {
    fn from(said: Result<String>) -> Self {
        Self { said, address: None }
    }
}
/// True once the phone answers, not only when adb has an entry for it.
fn answers(hub: &Hub, serial: &str) -> bool {
    for _ in 0..10 {
        match hub.adb(&["-s", serial, "get-state"], None) {
            Ok(state) if state.trim() == "device" => return true,
            _ => std::thread::sleep(Duration::from_millis(300)),
        }
    }
    false
}
fn connect(hub: &Hub, address: &str, en: bool) -> Answer {
    let mut output = hub.adb(&["connect", address], None);
    // adb says "already connected" for a phone which is long gone. Start over.
    if output.as_deref().is_ok_and(adb::connected) && !answers(hub, address) {
        let _ = hub.adb(&["disconnect", address], None);
        output = hub.adb(&["connect", address], None);
    }
    match output {
        Ok(output) if adb::connected(&output) && answers(hub, address) => Answer { said: Ok(tr(en, "Telefon je připojený přes Wi-Fi.", "The phone is connected over Wi-Fi.").into()), address: Some(address.into()) },
        Ok(output) => {
            let _ = hub.adb(&["disconnect", address], None);
            Err(format!("{} {} ({})", tr(en, "Připojení se nepovedlo.", "Could not connect."), tr(en, "Zkontroluj Bezdrátové ladění v telefonu, po každém zapnutí má jiný port.", "Check Wireless debugging on the phone, it has another port every time it is turned on."), output.trim())).into()
        }
        Err(e) => Err(e).into(),
    }
}
fn pair(hub: &Hub, address: &str, code: &str, en: bool) -> Answer {
    // The code is typed to adb: it is neither in its arguments nor in a message.
    match hub.adb(&["pair", address], Some(&format!("{code}\n"))) {
        Ok(output) if output.contains("Successfully paired") => {
            Ok(tr(en, "Spárováno. Teď zadej adresu z obrazovky Bezdrátové ladění a připoj se.", "Paired. Now enter the address from the Wireless debugging screen and connect.").to_owned()).into()
        }
        Ok(_) => Err(tr(en, "Párování se nepovedlo. Zkontroluj adresu a kód, kód platí jen chvíli.", "Pairing failed. Check the address and the code, the code is only valid for a moment.").to_owned()).into(),
        Err(e) => Err(e).into(),
    }
}
/// Lets a phone on USB listen in its network, then connects to it there.
fn switch_to_wifi(hub: &Hub, serial: &str, en: bool) -> Answer {
    let ip = match hub.adb(&["-s", serial, "shell", "ip", "-f", "inet", "addr", "show", "wlan0"], None) {
        Ok(output) => adb::wlan_ip(&output),
        Err(e) => return Err(e).into(),
    };
    let Some(ip) = ip else {
        return Err(tr(en, "Telefon není připojený k Wi-Fi.", "The phone is not connected to Wi-Fi.").to_owned()).into();
    };
    if let Err(e) = hub.adb(&["-s", serial, "tcpip", "5555"], None) {
        return Err(e).into();
    }
    // The phone starts its side anew.
    std::thread::sleep(Duration::from_secs(2));
    connect(hub, &format!("{ip}:5555"), en)
}
/// The phone stops listening in its network. Wireless debugging is a switch of
/// its own, which `adb usb` leaves on, so both are turned off.
fn wifi_off(hub: &Hub, serial: &str, wifi: bool, en: bool) -> Answer {
    let wireless = hub.adb(&["-s", serial, "shell", "settings", "put", "global", "adb_wifi_enabled", "0"], None);
    // Through Wireless debugging the first command already ends the connection.
    let usb = hub.adb(&["-s", serial, "usb"], None);
    if wifi {
        let _ = hub.adb(&["disconnect", serial], None);
    }
    let off = usb.is_ok_and(|said| said.contains("restarting in USB mode")) || (wifi && wireless.is_ok_and(|said| said.trim().is_empty()));
    if off {
        Ok(tr(en, "Ovládání přes Wi-Fi je vypnuté.", "Wi-Fi control is off.").to_owned()).into()
    } else {
        Err(tr(en, "Nepovedlo se to vypnout. Vypni Bezdrátové ladění přímo v telefonu.", "Could not turn it off. Turn Wireless debugging off on the phone.").to_owned()).into()
    }
}
fn field(ui: &mut Ui, text: &mut String, hint: &str, width: f32) {
    ui.add(TextEdit::singleline(text).hint_text(hint).desired_width(width).margin(vec2(9., 6.)));
}
/// A download of scrcpy that runs now.
struct Install {
    stop: Arc<Stop>,
    percent: Arc<AtomicU64>,
    rx: Receiver<Option<String>>,
    thread: std::thread::JoinHandle<()>,
}
#[derive(Default)]
pub struct Panel {
    /// None before the first look at the folder.
    installed: Option<bool>,
    install: Option<Install>,
    hub: Option<Arc<Hub>>,
    /// Running windows by serial.
    sessions: BTreeMap<String, Session>,
    action: Option<Receiver<Answer>>,
    pair_address: String,
    code: String,
    address: String,
    message: String,
    failed: bool,
    /// The list of the preview, without a phone.
    demo: Option<Found>,
}
impl Panel {
    /// Closes every window, ends our adb and stops a download.
    pub fn stop(&mut self) {
        if let Some(task) = self.install.take() {
            task.stop.cancel();
            let _ = task.thread.join();
        }
        self.sessions.values_mut().for_each(Session::close);
        let until = Instant::now() + Duration::from_secs(5);
        while !self.sessions.is_empty() && Instant::now() < until {
            self.sessions.retain(|_, s| s.ended().is_none());
            std::thread::sleep(Duration::from_millis(30));
        }
        self.sessions.clear();
        if let Some(hub) = self.hub.take() {
            hub.end();
        }
    }
    fn say(&mut self, said: Result<String>) {
        self.failed = said.is_err();
        self.message = said.unwrap_or_else(|e| e);
    }
    fn install(&mut self, ctx: &Context, en: bool) {
        let stop = match Stop::new() {
            Ok(stop) => Arc::new(stop),
            Err(e) => return self.say(Err(e)),
        };
        let percent = Arc::new(AtomicU64::new(0));
        let (inner, load, folder) = (stop.clone(), percent.clone(), folder());
        let (rx, thread) = ask(ctx, move || crate::download::install(&inner, &adb::RELEASE, &folder, &load, en).err());
        self.message.clear();
        self.install = Some(Install { stop, percent, rx, thread });
    }
    /// Takes in what finished since the last frame.
    fn receive(&mut self, ui: &Ui, en: bool, settings: &mut Settings) {
        if let Some(task) = &self.install {
            match task.rx.try_recv() {
                Ok(error) => {
                    let cancelled = task.stop.cancelled();
                    (self.install, self.installed) = (None, None);
                    if cancelled {
                        self.say(Ok(tr(en, "Zrušeno.", "Cancelled.").into()));
                    } else if let Some(error) = error {
                        self.say(Err(error));
                    }
                }
                Err(_) => ui.ctx().request_repaint_after(Duration::from_millis(200)),
            }
        }
        if let Some(rx) = &self.action
            && let Ok(answer) = rx.try_recv()
        {
            self.action = None;
            if let Some(address) = answer.address {
                settings.remember(address);
            }
            self.say(answer.said);
        }
        let mut ended = Vec::new();
        self.sessions.retain(|_, session| match session.ended() {
            Some(end) => {
                ended.push((end.text(en), session.record.clone()));
                false
            }
            None => true,
        });
        for (error, record) in ended {
            match error {
                Some(error) => self.say(Err(error)),
                None => {
                    if let Some(file) = record.filter(|file| file.is_file()) {
                        let name = file.file_name().unwrap_or_default().to_string_lossy();
                        self.say(Ok(format!("{} {name}", tr(en, "Video je uložené:", "Video saved:"))));
                    }
                }
            }
        }
        if !self.sessions.is_empty() {
            ui.ctx().request_repaint_after(Duration::from_millis(300));
        }
    }
    fn hub(&mut self, ctx: &Context) -> Option<Arc<Hub>> {
        if self.hub.is_none() && self.demo.is_none() {
            match Hub::new(Adb { folder: folder(), port: adb::PORT }) {
                Ok(hub) => {
                    hub.watch(ctx);
                    self.hub = Some(hub);
                }
                Err(e) => self.say(Err(e)),
            }
        }
        self.hub.clone()
    }
    fn act(&mut self, ctx: &Context, work: impl FnOnce(&Hub) -> Answer + Send + 'static) {
        if self.action.is_some() {
            return;
        }
        let Some(hub) = self.hub(ctx) else { return };
        self.message.clear();
        self.action = Some(ask(ctx, move || work(&hub)).0);
    }
    fn start(&mut self, ctx: &Context, device: &Device, options: &Options, output: &Path, en: bool) {
        let Some(hub) = self.hub(ctx) else { return };
        let record = options.record.then(|| {
            // Two phones started in one second still get two files.
            let number = self.sessions.len() + 1;
            output.join("Videos").join(format!("QUANT Phone {} {number}.mkv", super::capture::stamp()))
        });
        self.message.clear();
        let title = format!("QUANT · {}", device.name);
        // Without our server scrcpy would start one of its own. The watcher starts it.
        if !hub.serving() {
            return self.say(Err(tr(en, "adb se spouští, zkus to za chvíli znovu.", "adb is starting, try again in a moment.").into()));
        }
        match Session::start(&hub.adb, &device.serial, &title, options, record, &[]) {
            Ok(session) => {
                self.sessions.insert(device.serial.clone(), session);
            }
            Err(e) => self.say(Err(format!("{} {e}", tr(en, "Ovládání se nepodařilo spustit.", "Phone control stopped with an error.")))),
        }
    }
    fn install_ui(&mut self, ui: &mut Ui, en: bool) {
        controls::hint(ui, tr(
            en,
            "Obraz a ovládání zajišťuje bezplatný program scrcpy. QUANT ho stáhne do vlastní složky, do telefonu se nic neinstaluje.",
            "The free program scrcpy shows and controls the phone. QUANT downloads it into its own folder, nothing is installed on the phone.",
        ));
        if let Some(task) = &self.install {
            let percent = task.percent.load(SeqCst);
            ui.label(if percent < 100 {
                format!("{} {percent} %", tr(en, "Stahuji…", "Downloading…"))
            } else {
                tr(en, "Kontroluji a rozbaluji…", "Checking and unpacking…").to_owned()
            });
            if layout::action_cell(ui, tr(en, "Zrušit", "Cancel"), false) {
                task.stop.cancel();
            }
        } else if layout::primary(ui, if self.failed { tr(en, "Zkusit znovu", "Try again") } else { tr(en, "Nainstalovat scrcpy (11 MB)", "Install scrcpy (11 MB)") }) {
            self.install(ui.ctx(), en);
        }
    }
    /// One line with a name, its state and up to two buttons. The clicked one.
    fn row(ui: &mut Ui, name: &str, state: &str, colour: Color32, buttons: &[&str]) -> Option<usize> {
        let row = ui.allocate_space(vec2(ui.available_width(), 42.)).1;
        ui.painter().rect_filled(row, 9, Color32::WHITE.gamma_multiply(0.04));
        let mut right = row.right() - 5.;
        let clicked = ui.push_id(name, |ui| {
            let mut clicked = None;
            for (i, label) in buttons.iter().enumerate() {
                let width = ui.painter().layout_no_wrap((*label).into(), controls::font(13., true), TEXT).size().x + 24.;
                let place = Rect::from_min_size(pos2(right - width, row.top() + 5.), vec2(width, 32.));
                if controls::choice(ui, place, label, false).clicked() {
                    clicked = Some(i);
                }
                right -= width + 5.;
            }
            clicked
        });
        // The buttons lie in the row above and need no space of their own.
        ui.add_space(-ui.spacing().item_spacing.y);
        for (text, size, colour, y) in [(name, 13.5, TEXT, 5.), (state, 11., colour, 23.)] {
            let line = controls::single_line(ui, text, controls::font(size, false), colour, right - row.left() - 18.);
            ui.painter().galley(row.min + vec2(10., y), line, colour);
        }
        clicked.inner
    }
    fn phones_ui(&mut self, ui: &mut Ui, en: bool, settings: &Settings, output: &Path) {
        let t = |c, e| tr(en, c, e);
        let found = match (&self.demo, &self.hub) {
            (Some(demo), _) => demo.clone(),
            (None, Some(hub)) => hub.found.lock().unwrap().clone(),
            _ => Found::default(),
        };
        ui.label(RichText::new(t("Telefony", "Phones")).strong());
        if let Some(error) = &found.error {
            ui.colored_label(RED, error);
        }
        if !found.looked {
            ui.colored_label(MUTED, t("Hledám…", "Looking…"));
        } else if found.devices.is_empty() && !found.no_driver {
            ui.colored_label(MUTED, t("Žádný telefon. Připoj ho kabelem USB, nebo použij Wi-Fi níže.", "No phone found. Plug it in with a USB cable, or use Wi-Fi below."));
        }
        if found.no_driver {
            ui.add(Label::new(RichText::new(t(
                "Telefon je připojený, ale Windows k němu nemá ovladač. Nainstaluj ovladač USB od výrobce telefonu.",
                "A phone is plugged in, but Windows has no driver for it. Install the USB driver of the phone maker.",
            )).color(RED)).wrap());
        }
        for device in &found.devices {
            let running = self.sessions.get(&device.serial).map(Session::closing);
            let (state, colour, mut buttons) = match (device.state, running) {
                (_, Some(false)) => (t("Běží", "Running"), green(), vec![t("Zastavit", "Stop")]),
                (_, Some(true)) => (t("Zavírám…", "Closing…"), MUTED, vec![]),
                (State::Ready, None) => (t("Připravený", "Ready"), green(), vec!["Start"]),
                (State::Unauthorized, _) => (t("Potvrď na telefonu tento počítač", "Confirm this computer on the phone"), RED, vec![]),
                (State::Offline, _) if device.wifi => (t("Neodpovídá. Odpoj ho a připoj znovu přes Wi-Fi.", "Offline. Disconnect and connect it again."), RED, vec![]),
                (State::Offline, _) => (t("Neodpovídá. Odpoj ho a připoj znovu.", "Offline. Unplug it and plug it in again."), RED, vec![]),
                (State::Busy, _) => (t("Telefon se ještě připravuje.", "The phone is not ready yet."), MUTED, vec![]),
            };
            if device.wifi {
                buttons.push(t("Odpojit", "Disconnect"));
            } else if device.state == State::Ready && !device.serial.starts_with("emulator-") {
                buttons.push(t("Na Wi-Fi", "To Wi-Fi"));
            }
            let Some(clicked) = Self::row(ui, &device.name, state, colour, &buttons) else { continue };
            let serial = device.serial.clone();
            match buttons[clicked] {
                "Start" => self.start(ui.ctx(), device, &settings.options, output, en),
                label if label == t("Zastavit", "Stop") => {
                    if let Some(session) = self.sessions.get_mut(&serial) {
                        session.close();
                    }
                }
                label if label == t("Odpojit", "Disconnect") => self.act(ui.ctx(), move |hub| {
                    hub.adb(&["disconnect", &serial], None).map(|_| tr(en, "Odpojeno.", "Disconnected.").to_owned()).into()
                }),
                _ => self.act(ui.ctx(), move |hub| switch_to_wifi(hub, &serial, en)),
            }
        }
    }
    fn wifi_ui(&mut self, ui: &mut Ui, en: bool, settings: &mut Settings) {
        let t = |c, e| tr(en, c, e);
        ui.add(Label::new(RichText::new(t(
            "Pozor: ovládání přes Wi-Fi otevírá telefon v síti. Používej ho jen v síti, které věříš, a potom ho vypni.",
            "Wi-Fi control opens the phone to the network. Use it only in a network you trust, and turn it off afterwards.",
        )).color(MUTED)).wrap());
        let wide = (ui.available_width() - 110.).max(120.);
        ui.label(t("1. Spárovat (Android 11 a novější): adresa a kód z okna Spárovat pomocí kódu", "1. Pair (Android 11 and newer): address and code from Pair device with pairing code"));
        field(ui, &mut self.pair_address, "192.168.1.20:37099", wide);
        ui.horizontal(|ui| {
            field(ui, &mut self.code, t("Kód (6 číslic)", "Code (6 digits)"), wide);
            let ready = adb::address(&self.pair_address, None).zip(adb::code(&self.code));
            if ui.add_enabled(ready.is_some() && self.action.is_none(), Button::new(t("Spárovat", "Pair"))).clicked()
                && let Some((address, code)) = ready
            {
                self.code.clear();
                self.act(ui.ctx(), move |hub| pair(hub, &address.to_string(), &code, en));
            }
        });
        ui.label(t("2. Připojit: adresa z obrazovky Bezdrátové ladění", "2. Connect: the address on the Wireless debugging screen"));
        ui.horizontal(|ui| {
            field(ui, &mut self.address, "192.168.1.20:5555", wide);
            let address = adb::address(&self.address, Some(5555));
            if ui.add_enabled(address.is_some() && self.action.is_none(), Button::new(t("Připojit", "Connect"))).clicked()
                && let Some(address) = address
            {
                self.act(ui.ctx(), move |hub| connect(hub, &address.to_string(), en));
            }
        });
        let mut forget = None;
        for known in &settings.addresses {
            // The file can be edited, so the address is checked again.
            let Some(address) = adb::address(known, Some(5555)) else { continue };
            match Self::row(ui, known, t("Použitá dřív", "Used before"), MUTED, &[t("Zapomenout", "Forget"), t("Připojit", "Connect")]) {
                Some(0) => forget = Some(known.clone()),
                Some(_) => self.act(ui.ctx(), move |hub| connect(hub, &address.to_string(), en)),
                None => {}
            }
        }
        if let Some(forget) = forget {
            settings.addresses.retain(|known| *known != forget);
        }
        let phones = self.hub.as_ref().map_or_else(Vec::new, |hub| hub.found.lock().unwrap().devices.clone());
        for device in phones.into_iter().filter(|d| d.state == State::Ready && !d.serial.starts_with("emulator-")) {
            let label = format!("{}: {}", t("Vypnout ovládání přes Wi-Fi", "Turn Wi-Fi control off"), device.name);
            if ui.add_enabled(self.action.is_none(), Button::new(label)).clicked() {
                let (serial, wifi) = (device.serial, device.wifi);
                self.act(ui.ctx(), move |hub| wifi_off(hub, &serial, wifi, en));
            }
        }
        controls::hint(ui, t("Bezdrátové ladění v telefonu po skončení také vypni.", "Also turn Wireless debugging off on the phone when you are done."));
    }
    fn options_ui(ui: &mut Ui, en: bool, options: &mut Options) {
        let t = |c, e| tr(en, c, e);
        options.quality = options.quality.min(2);
        controls::tabs(ui, "phone-quality", &mut options.quality, &[t("Úsporná", "Saving"), t("Vyvážená", "Balanced"), t("Ostrá", "Sharp")]);
        controls::switch(ui, &mut options.sound, t("Zvuk telefonu hraje z počítače", "Play the sound of the phone on the PC"));
        controls::switch(ui, &mut options.view_only, t("Jen se dívat, neovládat", "View only, without control"));
        ui.add_enabled_ui(!options.view_only, |ui| {
            controls::switch(ui, &mut options.screen_off, t("Zhasnout displej telefonu při ovládání", "Turn the phone screen off while controlling"));
            controls::switch(ui, &mut options.stay_awake, t("Neuspávat telefon na kabelu", "Keep the phone awake while plugged in"));
        });
        controls::switch(ui, &mut options.on_top, t("Okno vždy navrchu", "Keep the window on top"));
        controls::switch(ui, &mut options.record, t("Nahrávat do složky QUANT", "Record into the QUANT folder"));
    }
    fn footer_ui(&mut self, ui: &mut Ui, en: bool) {
        let clicked = Self::row(ui, "scrcpy 5.2", "Apache-2.0", MUTED, &[tr(en, "Odebrat", "Remove"), tr(en, "Otevřít složku", "Open folder")]);
        match clicked {
            Some(0) => {
                // Its programs must end before their files can go.
                self.stop();
                let mut removed = std::fs::remove_dir_all(folder());
                // Windows lets the files go a moment after the programs.
                for _ in 0..20 {
                    if removed.is_ok() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                    removed = std::fs::remove_dir_all(folder());
                }
                let removed = removed.map(|_| String::new());
                self.say(removed.map_err(quant::engine::err));
                self.installed = None;
            }
            Some(_) => {
                if let Err(e) = system::explore(&folder(), false) {
                    self.say(Err(e));
                }
            }
            None => {}
        }
    }
    /// `output` is the folder of QUANT for results.
    pub fn ui(&mut self, ui: &mut Ui, en: bool, settings: &mut Settings, output: &Path) {
        let installed = *self.installed.get_or_insert_with(|| adb::installed(&folder()));
        self.receive(ui, en, settings);
        if installed && let Some(hub) = self.hub(ui.ctx()) {
            hub.seen();
        }
        ScrollArea::vertical().id_salt("phonecontrol").auto_shrink([false, true]).show(ui, |ui| {
            if !self.message.is_empty() {
                ui.add(Label::new(RichText::new(&self.message).color(if self.failed { RED } else { green() })).wrap());
            }
            if !installed {
                self.install_ui(ui, en);
                return;
            }
            self.phones_ui(ui, en, settings, output);
            if self.action.is_some() {
                ui.colored_label(MUTED, tr(en, "Pracuji…", "Working…"));
            }
            ui.add_space(6.);
            CollapsingHeader::new(tr(en, "Jak zapnout ladění přes USB", "How to turn USB debugging on")).id_salt("phone-usb").show(ui, |ui| {
                for step in [
                    tr(en, "1. V telefonu otevři Nastavení > O telefonu a sedmkrát klepni na Číslo sestavení.", "1. On the phone open Settings > About phone and tap Build number seven times."),
                    tr(en, "2. V Nastavení > Systém > Pro vývojáře zapni Ladění USB.", "2. In Settings > System > Developer options turn on USB debugging."),
                    tr(en, "3. Připoj telefon kabelem a na telefonu povol tento počítač.", "3. Plug the phone in and allow this computer on the phone."),
                ] {
                    ui.add(Label::new(step).wrap());
                }
            });
            CollapsingHeader::new(tr(en, "Přes Wi-Fi", "Over Wi-Fi")).id_salt("phone-wifi").show(ui, |ui| self.wifi_ui(ui, en, settings));
            CollapsingHeader::new(tr(en, "Možnosti", "Options")).id_salt("phone-options").default_open(true).show(ui, |ui| Self::options_ui(ui, en, &mut settings.options));
            ui.add_space(6.);
            self.footer_ui(ui, en);
        });
    }
}
impl Drop for Panel {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
impl Panel {
    /// Example states for the preview, without a look at this PC.
    pub fn demo(&mut self, name: &str) {
        let installed = name == "phonecontrol";
        self.stop();
        (self.installed, self.install) = (Some(installed), None);
        let device = |serial: &str, state, name: &str, wifi| Device { serial: serial.into(), state, name: name.into(), wifi };
        if name == "phonecontrolget" {
            // A sender that stays keeps the download running for its picture.
            let (tx, rx) = std::sync::mpsc::channel();
            std::mem::forget(tx);
            let percent = Arc::new(AtomicU64::new(42));
            self.install = Some(Install { stop: Arc::new(Stop::new().unwrap()), percent, rx, thread: std::thread::spawn(|| {}) });
        }
        self.demo = Some(Found {
            devices: vec![
                device("R58M12ABC", State::Ready, "Pixel 8", false),
                device("192.168.1.20:5555", State::Ready, "Galaxy S23", true),
                device("0a1b2c", State::Unauthorized, "0a1b2c", false),
            ],
            no_driver: true,
            error: None,
            looked: true,
        });
    }
}

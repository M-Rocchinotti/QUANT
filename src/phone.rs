use super::*;
use controls::{button, choice, font};
use layout::{green, MUTED, RED, TEXT, tr};
use std::net::Ipv4Addr;

mod server;
pub use server::{Progress, is_tailscale, is_tailscale_address, may_listen, networks, paint_code};
use server::{Share, TTL};

/// Says what the phone needs when Tailscale is chosen.
pub(super) fn tailscale_hint(ui: &mut Ui, ip: &str, en: bool) {
    if ip.parse().is_ok_and(is_tailscale_address) {
        controls::hint(ui, tr(en, "Funguje odkudkoli, když má telefon zapnutý Tailscale ve stejné síti.", "Works from anywhere while the phone has Tailscale on in the same network."));
    }
}

#[derive(Default)]
pub struct Panel {
    pub(super) devices: Vec<(String, String)>,
    pub(super) ip: String,
    pub(super) scanned: bool,
    files: Vec<PathBuf>,
    share: Option<Share>,
    background: bool,
    draft: String,
    published: String,
    message: String,
}
impl Panel {
    pub fn progress(&self) -> Option<Progress> {
        self.share.as_ref().map(|s| s.state.progress.clone())
    }
    pub fn sharing(&self) -> bool {
        self.share.is_some()
    }
    pub fn stop(&mut self) {
        *self = Default::default();
    }
    pub fn leave(&mut self) {
        if !self.background || !self.sharing() {
            self.stop();
        }
    }
    pub fn expire(&mut self, en: bool) {
        if self.share.as_ref().is_some_and(|s| !s.state.running()) {
            self.stop();
            self.message = tr(en, "Přenos skončil.", "Session ended.").into();
        }
    }
    pub fn banner(&mut self, ui: &mut Ui, en: bool) -> bool {
        let Some(share) = &self.share else {
            return false;
        };
        let secs = share.state.seconds();
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        let r = line(ui, ui.available_width(), 31.);
        let title = format!(
            "{} · {}:{:02}",
            tr(en, "Přenos souborů", "File transfer"),
            secs / 60,
            secs % 60
        );
        let open = choice(ui, r.with_max_x(r.right() - 80.), &title, true).clicked();
        if choice(
            ui,
            r.with_min_x(r.right() - 74.),
            tr(en, "Ukončit", "Stop"),
            false,
        )
        .clicked()
        {
            self.stop();
        }
        open
    }
    pub fn portal_start(&mut self, folder: PathBuf) -> Result<String> {
        let s = Share::start(Ipv4Addr::LOCALHOST, 0, folder, self.files.clone()).map_err(err)?;
        *s.state.expires.lock().unwrap() = Instant::now() + Duration::from_secs(7200);
        s.state.text.lock().unwrap().0 = self.published.clone();
        let url = s.url.clone();
        self.share = Some(s);
        Ok(url)
    }
    pub fn portal_text(&mut self, s: &str) {
        self.draft = s.chars().take(16000).collect();
        self.published = self.draft.clone();
        if let Some(share) = &self.share {
            share
                .state
                .text
                .lock()
                .unwrap()
                .0
                .clone_from(&self.published);
        }
    }
    pub fn activity(&self, en: bool) -> String {
        let Some(s) = &self.share else {
            return String::new();
        };
        let a = s.state.activity.lock().unwrap();
        format!(
            "{}  ↓ {}  ↑ {}{}",
            tr(en, "Přenos", "Transfer"),
            a.received,
            a.sent,
            if a.pending > 0 { "  …" } else { "" }
        )
    }
    pub fn portal_ui(&mut self, ui: &mut Ui, en: bool, edge: &mut bool) {
        let t = |a, b| tr(en, a, b);
        suite::toggle(
            ui,
            edge,
            t(
                "Zóna při tažení k okraji monitoru",
                "Drop zone at screen edges",
            ),
        );
        if let Some(s) = &self.share {
            ui.colored_label(green(), self.activity(en));
            if suite::button(
                ui,
                t("Otevřít přijaté soubory", "Open received files"),
                false,
            ) {
                let _ = system::explore(&s.state.folder, false);
            }
            let incoming = s.state.text.lock().unwrap().1.clone();
            if !incoming.is_empty() {
                ui.label(t("Z telefonu", "From phone"));
                ui.add(Label::new(&incoming).wrap().selectable(true));
                if suite::button(ui, t("Kopírovat text", "Copy text"), false) {
                    ui.ctx().copy_text(incoming);
                }
            }
        }
        self.add_ui(ui, en, 34.);
        ui.add(
            TextEdit::singleline(&mut self.draft)
                .hint_text(t("Text nebo odkaz", "Text or link"))
                .char_limit(16000)
                .desired_width(f32::INFINITY),
        );
        if suite::button(
            ui,
            t("Sdílet text s telefonem", "Share text with phone"),
            false,
        ) {
            self.portal_text(&self.draft.clone());
        }
        if !self.published.is_empty() {
            ui.add(Label::new(&self.published).truncate());
            if ui.button(t("Odebrat text", "Remove text")).clicked() {
                self.portal_text("");
            }
        }
        self.list_ui(ui, en, 31.);
    }
    fn sync_files(&self) {
        if let Some(share) = &self.share {
            share.state.catalog.lock().unwrap().replace(&self.files);
        }
    }
    fn add_ui(&mut self, ui: &mut Ui, en: bool, h: f32) {
        let mut files = ui.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect::<Vec<_>>()
        });
        // Much room for the first files, only a button for more of them.
        let pick = if h > 45. && self.files.is_empty() {
            pieces::drop_zone(
                ui,
                h,
                tr(en, "Vybrat nebo přetáhnout soubory", "Select or drop files"),
                tr(en, "Z tohoto PC do telefonu", "From this PC to your phone"),
            )
            .clicked()
        } else {
            let area = line(ui, ui.available_width(), h.min(40.));
            choice(ui, area, tr(en, "+ Přidat soubory z PC", "+ Add files from PC"), false).clicked()
        };
        if pick {
            files.extend(rfd::FileDialog::new().pick_files().unwrap_or_default());
        }
        self.extend(files);
    }
    pub fn extend(&mut self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        let mut seen: HashSet<_> = self.files.iter().cloned().collect();
        let before = self.files.len();
        self.files.extend(
            files
                .into_iter()
                .filter(|f| seen.insert(f.clone()) && f.is_file()),
        );
        if self.files.len() != before {
            self.sync_files();
            self.message.clear();
        }
    }
    fn list_ui(&mut self, ui: &mut Ui, en: bool, h: f32) {
        if self.files.is_empty() {
            return;
        }
        let width = ui.available_width();
        let row = line(ui, width, h);
        label(
            ui,
            row.with_max_x(row.right() - 103.),
            &format!(
                "{} · {}",
                tr(en, "Pro telefon", "For phone"),
                self.files.len()
            ),
            green(),
            true,
        );
        let clear = choice(
            ui,
            row.with_min_x(row.right() - 100.),
            tr(en, "Odebrat vše", "Remove all"),
            false,
        )
        .clicked();
        let mut remove = None;
        for (i, f) in self.files.iter().enumerate() {
            let r = line(ui, width, h);
            if !ui.is_rect_visible(r) {
                continue;
            }
            let name = f.file_name().unwrap_or_default().to_string_lossy();
            let text = r.with_max_x(r.right() - h - 6.);
            label(ui, text, &name, TEXT, false);
            controls::tooltip(
                &ui.interact(text, ui.id().with(("file", i)), Sense::hover()),
                &f.display().to_string(),
            );
            if choice(ui, r.with_min_x(r.right() - h), "×", false).clicked() {
                remove = Some(i);
            }
        }
        if clear {
            self.files.clear();
        } else if let Some(i) = remove {
            self.files.remove(i);
        } else {
            return;
        }
        self.sync_files();
    }
    pub(super) fn scan(&mut self, preferred: &str) {
        self.scanned = true;
        self.devices = networks();
        let known = self.devices.iter().find(|d| d.0 == preferred);
        // Tailscale reaches further than the home, so only the user chooses it.
        let home = || self.devices.iter().find(|d| d.0.parse().is_ok_and(|ip: Ipv4Addr| ip.is_private()));
        self.ip = known.or_else(home).map(|d| d.0.clone()).unwrap_or_default();
    }
    #[cfg(test)]
    pub fn demo(&mut self, active: bool) {
        self.stop();
        self.scanned = true;
        self.ip = "192.168.1.40".into();
        self.devices
            .push((self.ip.clone(), format!("{} · Ethernet", self.ip)));
        if active {
            self.share = Some(Share::prepare(
                format!("{}:54321", self.ip),
                PathBuf::new(),
                vec![],
            ));
        }
    }
}

fn line(ui: &mut Ui, w: f32, h: f32) -> Rect {
    ui.allocate_space(vec2(w, h)).1
}
fn label(ui: &Ui, r: Rect, value: &str, ink: Color32, bold: bool) {
    let g = controls::single_line(
        ui,
        value,
        font(if controls::compact(ui) { 13. } else { 15. }, bold),
        ink,
        r.width(),
    );
    ui.painter()
        .galley(pos2(r.left(), r.center().y - g.size().y / 2.), g, ink);
}

impl App {
    pub fn phone_ui(&mut self, ui: &mut Ui) {
        let en = self.p.en;
        let t = |a, b| tr(en, a, b);
        let p = &mut self.phone;
        let small = ui.available_width() < 440. || ui.ctx().screen_rect().height() < 430.;
        let h = if small { 32. } else { 40. };
        let width = ui.available_width();
        let folder = self.p.folder.join("Phone");
        ui.spacing_mut().item_spacing.y = if small { 6. } else { 10. };
        if let Some(share) = &p.share {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
            let state = &share.state;
            let secs = state.seconds();
            firewall::hint(ui, en, firewall::Listener::Transfer);
            let size = if small {
                (width * 0.49).min(160.)
            } else {
                (width * 0.48).min(255.)
            };
            let area = line(ui, width, size.max(4. * h + 15.));
            let qr = Rect::from_min_size(area.min, Vec2::splat(size));
            paint_code(ui, qr, &share.qr);
            let right = area.with_min_x(qr.right() + if small { 9. } else { 22. });
            let row = |i: f32| {
                Rect::from_min_size(right.min + vec2(0., (h + 5.) * i), vec2(right.width(), h))
            };
            label(
                ui,
                row(0.),
                &format!(
                    "{}  ·  {:02}:{:02}",
                    t("Sdílení", "Sharing"),
                    secs / 60,
                    secs % 60
                ),
                green(),
                true,
            );
            if choice(ui, row(1.), t("Kopírovat odkaz", "Copy link"), false).clicked() {
                ui.ctx().copy_text(share.url.clone());
                p.message = t("Odkaz zkopírován", "Link copied").into();
            }
            if choice(ui, row(2.), t("Přijaté soubory", "Received files"), false).clicked()
                && let Err(e) = system::explore(&state.folder, false)
            {
                self.notice = e;
            }
            let stop = button(ui, row(3.), t("Ukončit", "Stop sharing"), true, false).clicked();
            let a = state.activity.lock().unwrap();
            let stats = format!(
                "{} {}   ·   {} {}",
                t("Přijato", "Received"),
                a.received,
                t("Odesláno", "Sent"),
                a.sent
            );
            ui.colored_label(TEXT, stats);
            if !a.last.is_empty() {
                let r = line(ui, width, 20.);
                label(
                    ui,
                    r,
                    &format!(
                        "{}  {}",
                        if a.failed {
                            t("Chyba", "Failed")
                        } else {
                            "✓"
                        },
                        a.last
                    ),
                    if a.failed { RED } else { green() },
                    false,
                );
            }
            drop(a);
            if stop {
                p.stop();
                return;
            }
            p.add_ui(ui, en, h);
            controls::checkbox(
                ui,
                &mut p.background,
                t(
                    "Přenášet i při přepnutí nebo minimalizaci",
                    "Keep sharing when switching tools or minimizing",
                ),
            );
            controls::hint(
                ui,
                t(
                    "Načti QR na telefonu. Výběr se aktualizuje sám. Odebrání zablokuje nová stažení.",
                    "Scan the QR on your phone. The list updates automatically. Removing a file blocks new downloads.",
                ),
            );
            p.list_ui(ui, en, h);
            let r = line(ui, width, h);
            if choice(
                ui,
                r,
                t("Obnovit čas na 15 minut", "Reset timer to 15 minutes"),
                false,
            )
            .clicked()
                && let Some(s) = &p.share
                && s.state.open()
            {
                *s.state.expires.lock().unwrap() = Instant::now() + TTL;
            }
        } else {
            if !p.scanned && self.a.hwnd != 0 {
                p.scan(&self.p.mobile.ip);
            }
            let top = line(ui, width, h);
            let refresh = top.with_min_x(top.right() - if small { 77. } else { 95. });
            if choice(ui, refresh, t("Obnovit", "Refresh"), false).clicked() {
                p.scan(&self.p.mobile.ip);
                p.message.clear();
            }
            if p.devices.is_empty() {
                label(
                    ui,
                    top.with_max_x(refresh.left() - 6.),
                    t("Chybí místní síť", "No local network"),
                    RED,
                    true,
                );
            } else {
                let before = p.ip.clone();
                controls::combo(
                    ui,
                    top.with_max_x(refresh.left() - 6.),
                    "lan",
                    t("Síť", "LAN"),
                    &mut p.ip,
                    &p.devices,
                );
                if before != p.ip {
                    self.p.mobile.ip = p.ip.clone();
                }
            }
            tailscale_hint(ui, &p.ip, en);
            p.add_ui(ui, en, if small { 60. } else { 150. });
            if p.files.is_empty() {
                controls::hint(
                    ui,
                    t(
                        "Pro příjem z telefonu stačí spustit sdílení.",
                        "To receive from your phone, just start sharing.",
                    ),
                );
            }
            let start = ui
                .add_enabled_ui(!p.ip.is_empty(), |ui| {
                    let r = line(ui, width, h + 3.);
                    button(
                        ui,
                        r,
                        t("Spustit sdílení · 15 min", "Start sharing · 15 min"),
                        true,
                        true,
                    )
                    .clicked()
                })
                .inner;
            if start && let Ok(ip) = p.ip.parse() {
                match Share::start(ip, 0, folder.clone(), p.files.clone()) {
                    Ok(s) => {
                        self.p.mobile.ip = p.ip.clone();
                        p.share = Some(s);
                        p.message.clear();
                        ui.ctx().request_repaint();
                    }
                    Err(e) => {
                        self.notice = format!(
                            "{}  {e}",
                            t("Sdílení nelze spustit.", "Could not start sharing.")
                        )
                    }
                }
            }
            controls::hint(
                ui,
                t(
                    "Telefon i PC připoj ke stejné důvěryhodné síti. Přenos je nešifrovaný. Kdo má odkaz, může posílat soubory a stahovat výběr.",
                    "Use the same trusted network. Transfers are unencrypted. Anyone with the link can upload and download selected files.",
                ),
            );
            p.list_ui(ui, en, h);
            if folder.is_dir() {
                let r = line(ui, width, h);
                if choice(
                    ui,
                    r,
                    t("Otevřít přijaté soubory", "Open received files"),
                    false,
                )
                .clicked()
                    && let Err(e) = system::explore(&folder, false)
                {
                    self.notice = e;
                }
            }
            if !small {
                let r = line(ui, width, 22.);
                label(ui, r, &folder.display().to_string(), MUTED, false);
                controls::tooltip(
                    &ui.interact(r, ui.id().with("folder"), Sense::hover()),
                    &folder.display().to_string(),
                );
            }
        }
        if !p.message.is_empty() {
            ui.colored_label(green(), &p.message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use server::tests::{content, exchange, request};
    use std::{io::{Read, Write}, net::TcpStream, thread};
    #[test]
    fn a_running_upload_outlives_the_session() {
        let root = tempfile::tempdir().unwrap();
        let mut panel = Panel::default();
        panel.share = Some(Share::start(Ipv4Addr::LOCALHOST, 0, root.path().into(), vec![]).unwrap());
        let s = panel.share.as_ref().unwrap().state.clone();
        let mut c = TcpStream::connect(&s.host).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let head = format!(
            "POST {}upload/big.bin HTTP/1.1\r\nHost: {}\r\nX-QUANT: 1\r\nContent-Length: 6\r\n\r\none",
            s.prefix, s.host
        );
        c.write_all(head.as_bytes()).unwrap();
        while s.activity.lock().unwrap().pending == 0 {
            thread::sleep(Duration::from_millis(5));
        }
        *s.expires.lock().unwrap() = Instant::now();
        thread::sleep(Duration::from_millis(150));
        panel.expire(true);
        assert!(panel.sharing());
        // Nothing new may start.
        assert!(request(&s, "GET", "files", &[]).starts_with(b"HTTP/1.1 403"));
        assert!(request(&s, "POST", "upload/new.bin", b"x").starts_with(b"HTTP/1.1 403"));
        c.write_all(b"two").unwrap();
        let mut reply = Vec::new();
        c.read_to_end(&mut reply).unwrap();
        assert!(reply.starts_with(b"HTTP/1.1 201"), "{}", String::from_utf8_lossy(&reply));
        assert_eq!(fs::read(root.path().join("big.bin")).unwrap(), b"onetwo");
        while s.running() {
            thread::sleep(Duration::from_millis(5));
        }
        panel.expire(true);
        assert!(!panel.sharing());
    }
    #[test]
    fn live_selection_never_reuses_download_links() {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("first.txt");
        let b = root.path().join("second.txt");
        fs::write(&a, b"one").unwrap();
        fs::write(&b, b"two").unwrap();
        let mut panel = Panel::default();
        panel.share = Some(Share::start(Ipv4Addr::LOCALHOST, 0, root.path().into(), vec![]).unwrap());
        let s = panel.share.as_ref().unwrap().state.clone();
        let list =
            || serde_json::from_slice::<V>(content(&request(&s, "GET", "files", &[]))).unwrap();
        assert_eq!(list()["files"], json!([]));
        panel.files = vec![a.clone(), b.clone()];
        panel.sync_files();
        let both = list();
        assert_eq!(both["files"].as_array().unwrap().len(), 2);
        let same = exchange(
            &s.host,
            &format!(
                "GET {}files HTTP/1.1\r\nHost: {}\r\nX-Revision: {}\r\n\r\n",
                s.prefix, s.host, both["revision"]
            ),
            &[],
        );
        assert!(serde_json::from_slice::<V>(content(&same)).unwrap()["files"].is_null());
        panel.files.remove(0);
        panel.sync_files();
        assert_ne!(list()["revision"], both["revision"]);
        assert!(request(&s, "GET", "file/0", &[]).starts_with(b"HTTP/1.1 404"));
        assert_eq!(content(&request(&s, "GET", "file/1", &[])), b"two");
        panel.files.push(a);
        panel.sync_files();
        assert_eq!(content(&request(&s, "GET", "file/2", &[])), b"one");
        panel.files.clear();
        panel.sync_files();
        assert!(request(&s, "GET", "file/1", &[]).starts_with(b"HTTP/1.1 404"));
        panel.background = true;
        panel.leave();
        assert!(s.open());
        panel.stop();
        assert!(!s.open());
        assert!(!panel.background);
    }
}

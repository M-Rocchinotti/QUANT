//! Phone transfer: LAN HTTP file sharing with QR pairing and live file list.
use super::{ACCENT, FIELD, LINE, MUTED, RED, TEXT, tr};
use eframe::egui::{self, Button, ComboBox, RichText, ScrollArea, Sense, Ui, vec2};
use quant::system;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

// The same server as on Windows; only the page around it differs.
#[allow(dead_code)]
#[path = "../phone/server.rs"]
mod server;
pub(super) use server::paint_code;
use server::{Share, TTL};

/// Fixed TCP port for the LAN sharing server. Kept below the Linux ephemeral
/// range (32768-60999) and unassigned in the IANA registry so it does not
/// collide with outgoing connections or registered services.
pub const PORT: u16 = 27843;

/// The local networks and the preferred one among them.
pub(super) fn lan_devices(preferred: &str) -> (Vec<(String, String)>, String) {
    let devices = server::networks();
    let ip = devices
        .iter()
        .find(|d| d.0 == preferred)
        .or(devices.first())
        .map(|d| d.0.clone())
        .unwrap_or_default();
    (devices, ip)
}

fn reset_timer_clicked(
    ui: &mut Ui,
    width: f32,
    t: &impl Fn(&'static str, &'static str) -> &'static str,
) -> bool {
    ui.add_space(4.);
    ui.horizontal(|ui| ui.add(
        Button::new(t("Obnovit čas na 15 minut", "Reset timer to 15 minutes"))
            .min_size(vec2(width, 34.)),
    )).inner
    .clicked()
}

#[derive(Default)]
pub struct Panel {
    devices: Vec<(String, String)>,
    ip: String,
    scanned: bool,
    files: Vec<PathBuf>,
    share: Option<Share>,
    background: bool,
    message: String,
    shown: bool,
}

impl Panel {
    pub fn sharing(&self) -> bool {
        self.share.is_some()
    }

    pub fn expire(&mut self, en: bool) {
        if self.share.as_ref().is_some_and(|s| !s.state.running()) {
            self.share = None;
            self.message = tr(en, "Přenos skončil.", "Session ended.").into();
        }
    }

    /// Called when another tool is open: keep sharing only when the user asked.
    pub fn idle(&mut self) {
        if !self.shown && self.sharing() && !self.background {
            self.share = None;
        }
        self.shown = false;
    }

    fn scan(&mut self, preferred: &str) {
        let (devices, ip) = lan_devices(preferred);
        self.devices = devices;
        self.ip = ip;
        self.scanned = true;
    }

    fn sync_files(&self) {
        if let Some(share) = &self.share {
            share.state.catalog.lock().unwrap().replace(&self.files);
        }
    }

    fn extend(&mut self, files: Vec<PathBuf>) {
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

    fn add_ui(&mut self, ui: &mut Ui, en: bool) {
        let mut files: Vec<PathBuf> = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        let clicked = ui.horizontal(|ui| ui
            .add(
                Button::new(tr(en, "+ Přidat soubory z PC", "+ Add files from PC"))
                    .min_size(vec2(ui.available_width(), 34.)),
            )).inner
            .clicked();
        if clicked {
            files.extend(rfd::FileDialog::new().pick_files().unwrap_or_default());
        }
        self.extend(files);
    }

    fn list_ui(&mut self, ui: &mut Ui, en: bool) {
        if self.files.is_empty() {
            return;
        }
        let width = ui.available_width();
        ui.horizontal(|ui| {
            ui.colored_label(
                ACCENT,
                format!(
                    "{} · {}",
                    tr(en, "Pro telefon", "For phone"),
                    self.files.len()
                ),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(tr(en, "Odebrat vše", "Remove all")).clicked() {
                    self.files.clear();
                    self.sync_files();
                }
            });
        });
        let mut remove = None;
        ScrollArea::vertical()
            .id_salt("phone-files")
            .max_height(180.)
            .show(ui, |ui| {
                for (i, f) in self.files.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let name = f.file_name().unwrap_or_default().to_string_lossy();
                        ui.add(egui::Label::new(RichText::new(name).color(TEXT)).truncate())
                            .on_hover_text(f.display().to_string());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("×").clicked() {
                                remove = Some(i);
                            }
                        });
                    });
                }
            });
        if let Some(i) = remove {
            self.files.remove(i);
            self.sync_files();
        }
        let _ = width;
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui,
        en: bool,
        folder: &Path,
        preferred_ip: &mut String,
        notice: &mut String,
    ) {
        let t = |cs: &'static str, e: &'static str| tr(en, cs, e);
        self.shown = true;
        let width = ui.available_width();
        if self.share.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
            let mut stop = false;
            let mut copied_link = false;
            let mut open_folder = false;
            {
                let share = self.share.as_ref().unwrap();
                let state = share.state.clone();
                let url = share.url.clone();
                let secs = state.seconds();
                let size = (width * 0.42).clamp(150., 235.);
                let activity = state.activity.lock().unwrap();
                let received = activity.received;
                let sent = activity.sent;
                let last = activity.last.clone();
                let failed = activity.failed;
                let pending = activity.pending;
                let folder = state.folder.clone();
                drop(activity);
                ui.horizontal_top(|ui| {
                    let (qr_rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
                    paint_code(ui, qr_rect, &share.qr);
                    ui.add_space(10.);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "{}  ·  {:02}:{:02}{}",
                                t("Sdílení", "Sharing"),
                                secs / 60,
                                secs % 60,
                                if pending > 0 { "  …" } else { "" }
                            ))
                            .color(ACCENT)
                            .strong(),
                        );
                        if ui.button(t("Kopírovat odkaz", "Copy link")).clicked() {
                            copied_link = true;
                        }
                        if ui.button(t("Přijaté soubory", "Received files")).clicked() {
                            open_folder = true;
                        }
                        if ui.horizontal(|ui| ui
                            .add(Button::new(
                                RichText::new(t("Ukončit", "Stop sharing")).color(super::BG).family(super::bold_family()),
                            ).fill(super::ACCENT))).inner
                            .clicked()
                        {
                            stop = true;
                        }
                        ui.label(format!(
                            "{} {}   ·   {} {}",
                            t("Přijato", "Received"),
                            received,
                            t("Odesláno", "Sent"),
                            sent
                        ));
                        if !last.is_empty() {
                            ui.colored_label(
                                if failed { RED } else { ACCENT },
                                format!(
                                    "{}  {}",
                                    if failed { t("Chyba", "Failed") } else { "✓" },
                                    last
                                ),
                            );
                        }
                    });
                });
                if reset_timer_clicked(ui, width, &t) && state.open() {
                    *state.expires.lock().unwrap() = Instant::now() + TTL;
                }
                if copied_link {
                    ui.ctx().copy_text(url);
                    self.message = t("Odkaz zkopírován", "Link copied").into();
                }
                if open_folder && let Err(e) = system::explore(&folder, false) {
                    *notice = e;
                }
            }
            if stop {
                self.share = None;
                return;
            }
            if !self.message.is_empty() {
                ui.colored_label(ACCENT, &self.message);
            }
            self.add_ui(ui, en);
            ui.checkbox(
                &mut self.background,
                t(
                    "Přenášet i při přepnutí nebo minimalizaci",
                    "Keep sharing when switching tools or minimizing",
                ),
            );
            self.list_ui(ui, en);
            ui.add_space(4.);
            ui.label(
                RichText::new(t(
                    "Načti QR na telefonu. Výběr se aktualizuje sám. Odebrání zablokuje nová stažení.",
                    "Scan the QR on your phone. The list updates automatically. Removing a file blocks new downloads.",
                ))
                .size(12.)
                .color(MUTED),
            );
            return;
        }
        if !self.scanned {
            self.scan(preferred_ip);
        }
        ui.horizontal(|ui| {
            if self.devices.is_empty() {
                ui.colored_label(RED, t("Chybí místní síť", "No local network"));
            } else {
                let before = self.ip.clone();
                let selected = self
                    .devices
                    .iter()
                    .find(|(id, _)| id == &self.ip)
                    .map(|(_, name)| name.clone())
                    .unwrap_or_else(|| self.ip.clone());
                ComboBox::from_id_salt("phone-lan")
                    .width(ui.available_width() - 110.)
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        for (id, name) in &self.devices {
                            ui.selectable_value(&mut self.ip, id.clone(), name);
                        }
                    });
                if before != self.ip {
                    *preferred_ip = self.ip.clone();
                }
            }
            if ui.button(t("Obnovit", "Refresh")).clicked() {
                self.scanned = false;
                self.message.clear();
            }
        });
        ui.add_space(6.);
        self.add_ui(ui, en);
        if self.files.is_empty() {
            ui.label(
                RichText::new(t(
                    "Pro příjem z telefonu stačí spustit sdílení.",
                    "To receive from your phone, just start sharing.",
                ))
                .size(12.)
                .color(MUTED),
            );
        }
        ui.add_space(6.);
        if ui.horizontal(|ui| ui
            .add_enabled(
                !self.devices.is_empty(),
                Button::new(
                    RichText::new(t("Spustit sdílení · 15 min", "Start sharing · 15 min")).color(super::BG).family(super::bold_family()),
                ).fill(super::ACCENT)
                .min_size(vec2(width, 38.)),
            )).inner
            .clicked()
            && let Ok(ip) = self.ip.parse()
        {
            match Share::start(ip, PORT, folder.to_path_buf(), self.files.clone()) {
                Ok(s) => {
                    *preferred_ip = self.ip.clone();
                    self.share = Some(s);
                    self.message.clear();
                    ui.ctx().request_repaint();
                }
                Err(e) => {
                    *notice = format!(
                        "{}  {e}",
                        t("Sdílení nelze spustit.", "Could not start sharing.")
                    )
                }
            }
        }
        let hint = t(
            "Telefon i PC připoj ke stejné důvěryhodné síti. Přenos je nešifrovaný. Kdo má odkaz, může posílat soubory a stahovat výběr. Port {port} musí být povolený v bráně firewall.",
            "Use the same trusted network. Transfers are unencrypted. Anyone with the link can upload and download selected files. Port {port} must be open in your firewall.",
        )
        .replace("{port}", &PORT.to_string());
        ui.label(RichText::new(hint).size(12.).color(MUTED));
        ui.add_space(4.);
        self.list_ui(ui, en);
        if folder.is_dir()
            && ui
                .add(Button::new(t(
                    "Otevřít přijaté soubory",
                    "Open received files",
                )))
                .clicked()
            && let Err(e) = system::explore(folder, false)
        {
            *notice = e;
        }
        if folder.is_dir() {
            ui.label(
                RichText::new(folder.display().to_string())
                    .size(12.)
                    .color(MUTED),
            );
        }
        if !self.message.is_empty() {
            ui.colored_label(ACCENT, &self.message);
        }
        let _ = (FIELD, LINE);
    }
}

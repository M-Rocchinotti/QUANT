//! Upscaler: makes pictures and videos larger with Video2X, a separate program
//! that QUANT downloads into its own folder. The page is here, the work is in
//! `upscale/`.
use super::{
    controls,
    layout::{self, FIELD, LINE, MUTED, RED, TEXT, green, tr},
};
use eframe::egui::*;
use quant::system;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::SeqCst},
        mpsc::{Receiver, channel},
    },
    thread::JoinHandle,
    time::Instant,
};

mod install;
mod picture;
mod probe;
mod process;
#[cfg(test)]
mod tests;
mod tool;
mod video;
mod work;
use process::Stop;
use tool::Kind;
use work::{Job, Progress};

type Result<T> = std::result::Result<T, String>;

/// Where Video2X lives.
fn folder() -> PathBuf {
    super::dir().join(install::FOLDER)
}
/// Size of the picture or video and whether it is a video.
fn measure(path: &Path, en: bool) -> Result<(u32, u32, bool)> {
    if !work::is_picture(path) {
        return probe::read(path, en).map(|v| (v.width, v.height, true));
    }
    use image::{ImageDecoder, ImageReader, metadata::Orientation::*};
    let translate = |_| tr(en, "Tento formát obrázku nelze otevřít.", "This picture format can't be opened.").to_owned();
    let mut decoder = ImageReader::open(path)
        .and_then(|r| r.with_guessed_format())
        .map_err(|e| translate(e.to_string()))?
        .into_decoder()
        .map_err(|e| translate(e.to_string()))?;
    let (w, h) = decoder.dimensions();
    let turned = matches!(decoder.orientation(), Ok(Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH));
    Ok(if turned { (h, w, false) } else { (w, h, false) })
}
/// Runs `work` on its own thread and wakes the window with the answer.
fn ask<T: Send + 'static>(ctx: &Context, work: impl FnOnce() -> T + Send + 'static) -> (Receiver<T>, JoinHandle<()>) {
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    let thread = std::thread::spawn(move || {
        let _ = tx.send(work());
        ctx.request_repaint();
    });
    (rx, thread)
}
/// A finished job: the new files and what went wrong.
type Outcome = (Vec<PathBuf>, Option<String>);
/// The download or the enlarging that runs now.
struct Task {
    stop: Arc<Stop>,
    rx: Receiver<Outcome>,
    thread: JoinHandle<()>,
    /// Percent of the download.
    percent: Arc<AtomicU64>,
    progress: Arc<Progress>,
    files: usize,
    install: bool,
    started: Instant,
}
impl Task {
    /// How much of all files is done, from 0 to 1.
    fn done(&self) -> f32 {
        let (done, total) = (self.progress.done.load(SeqCst), self.progress.total.load(SeqCst));
        let file = if total > 0 { (done as f32 / total as f32).min(0.99) } else { 0. };
        (self.progress.file.load(SeqCst) as f32 + file) / self.files.max(1) as f32
    }
}
#[derive(Default)]
pub struct Panel {
    /// None before the first look at the folder.
    installed: Option<bool>,
    card: Option<bool>,
    card_check: Option<Receiver<Result<bool>>>,
    files: Vec<PathBuf>,
    /// Size of the first file.
    size: Option<Result<(u32, u32, bool)>>,
    size_check: Option<Receiver<Result<(u32, u32, bool)>>>,
    /// Index of 2x, 3x or 4x.
    scale: usize,
    /// Index into `Kind::ALL`.
    kind: usize,
    task: Option<Task>,
    /// The output folder of QUANT.
    output: PathBuf,
    results: Vec<PathBuf>,
    message: String,
    failed: bool,
}
impl Panel {
    /// Stops everything and waits, so no temporary file stays behind.
    pub fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.stop.cancel();
            let _ = task.thread.join();
        }
    }
    fn say(&mut self, failed: bool, message: impl Into<String>) {
        (self.failed, self.message) = (failed, message.into());
    }
    fn choose(&mut self, ctx: &Context, files: Vec<PathBuf>, en: bool) {
        let Some(first) = files.first().cloned() else { return };
        self.files = files;
        self.results.clear();
        self.message.clear();
        self.size = None;
        self.size_check = Some(ask(ctx, move || measure(&first, en)).0);
    }
    fn begin(&mut self, ctx: &Context, install: bool, files: usize, work: impl FnOnce(&Stop, &AtomicU64, &Progress) -> Outcome + Send + 'static) {
        let stop = match Stop::new() {
            Ok(stop) => Arc::new(stop),
            Err(e) => return self.say(true, e),
        };
        let (percent, progress) = (Arc::new(AtomicU64::new(0)), Arc::new(Progress::default()));
        let (inner, load, frames) = (stop.clone(), percent.clone(), progress.clone());
        let (rx, thread) = ask(ctx, move || work(&inner, &load, &frames));
        self.message.clear();
        self.results.clear();
        self.task = Some(Task { stop, rx, thread, percent, progress, files, install, started: Instant::now() });
    }
    fn install(&mut self, ctx: &Context, en: bool) {
        let folder = folder();
        self.begin(ctx, true, 1, move |stop, percent, _| {
            (Vec::new(), install::install(stop, &install::RELEASE, &folder, percent, en).err())
        });
    }
    fn start(&mut self, ctx: &Context, en: bool) {
        let job = Job {
            program: install::program(&folder()),
            kind: Kind::ALL[self.kind],
            scale: self.scale as u32 + 2,
            output: self.output.clone(),
            piece_seconds: 10.,
            en,
        };
        let files = self.files.clone();
        self.begin(ctx, false, files.len(), move |stop, _, progress| {
            let (mut done, mut error) = (Vec::new(), None);
            for (i, file) in files.iter().enumerate() {
                progress.file.store(i as u64, SeqCst);
                progress.done.store(0, SeqCst);
                progress.total.store(0, SeqCst);
                match work::enlarge(stop, &job, file, progress) {
                    Ok(result) => done.push(result),
                    // The other files still have their turn.
                    Err(e) if !stop.cancelled() => {
                        let name = file.file_name().unwrap_or_default().to_string_lossy();
                        error = Some(format!("{name}: {e}"));
                    }
                    Err(_) => break,
                }
            }
            (done, error)
        });
    }
    fn receive(&mut self, ui: &Ui, en: bool) {
        if let Some(rx) = &self.card_check
            && let Ok(card) = rx.try_recv()
        {
            self.card_check = None;
            match card {
                Ok(card) => self.card = Some(card),
                Err(e) => self.say(true, e),
            }
        }
        if let Some(rx) = &self.size_check
            && let Ok(size) = rx.try_recv()
        {
            (self.size, self.size_check) = (Some(size), None);
        }
        let Some(task) = &self.task else { return };
        let Ok((results, error)) = task.rx.try_recv() else {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
            return;
        };
        let (cancelled, installed) = (task.stop.cancelled(), task.install);
        self.task = None;
        self.results = results;
        if installed {
            self.installed = None;
        }
        if cancelled {
            self.say(false, tr(en, "Zrušeno.", "Cancelled."));
        } else if let Some(error) = error {
            self.say(true, error);
        }
    }
    /// Looks at the folder and asks for the graphics card, once.
    fn look(&mut self, ctx: &Context) {
        if self.installed.is_some() {
            return;
        }
        let folder = folder();
        self.installed = Some(install::installed(&folder));
        if self.installed == Some(true) {
            self.card = None;
            self.card_check = Some(ask(ctx, move || tool::find_card(&install::program(&folder))).0);
        }
    }
    /// A bar with its text and a button to cancel.
    fn progress_ui(&mut self, ui: &mut Ui, en: bool, done: f32, text: String) {
        let row = ui.allocate_space(vec2(ui.available_width(), 20.)).1;
        let galley = controls::single_line(ui, &text, controls::font(13., false), TEXT, row.width());
        ui.painter().galley(row.left_center() - vec2(0., galley.size().y / 2.), galley, TEXT);
        let bar = ui.allocate_space(vec2(ui.available_width(), 6.)).1;
        ui.painter().rect_filled(bar, 3, LINE);
        ui.painter().rect_filled(bar.with_max_x(bar.left() + bar.width() * done.clamp(0., 1.)), 3, green());
        if layout::action_cell(ui, tr(en, "Zrušit", "Cancel"), false)
            && let Some(task) = &self.task
        {
            task.stop.cancel();
        }
    }
    fn install_ui(&mut self, ui: &mut Ui, en: bool) {
        controls::hint(ui, tr(
            en,
            "Zvětšení dělá bezplatný program Video2X. QUANT ho stáhne do vlastní složky, nic dalšího instalovat nemusíš.",
            "The free program Video2X does the enlarging. QUANT downloads it into its own folder, there is nothing else to install.",
        ));
        if let Some(task) = &self.task {
            let percent = task.percent.load(SeqCst);
            let text = if percent < 100 {
                format!("{} {percent} %", tr(en, "Stahuji…", "Downloading…"))
            } else {
                tr(en, "Kontroluji a rozbaluji…", "Checking and unpacking…").to_owned()
            };
            self.progress_ui(ui, en, percent as f32 / 100., text);
            return;
        }
        let label = if self.failed {
            tr(en, "Zkusit znovu", "Try again")
        } else {
            tr(en, "Nainstalovat upscaler (197 MB)", "Install the upscaler (197 MB)")
        };
        if layout::primary(ui, label) {
            self.install(ui.ctx(), en);
        }
    }
    fn files_ui(&mut self, ui: &mut Ui, en: bool) {
        let t = |c, e| tr(en, c, e);
        let small = controls::compact(ui);
        let mut files = ui.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect::<Vec<_>>());
        files.retain(|f| f.is_file());
        let pick;
        if let Some(first) = self.files.first().cloned() {
            let row = ui.allocate_space(vec2(ui.available_width(), if small { 30. } else { 40. })).1;
            let clear = row.with_min_x(row.right() - row.height());
            let change = Rect::from_min_max(pos2(clear.left() - if small { 93. } else { 118. }, row.top()), pos2(clear.left() - 6., row.bottom()));
            let mut name = first.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if self.files.len() > 1 {
                name = format!("{}  ·  {name}", self.files.len());
            }
            let galley = controls::single_line(ui, &name, controls::font(if small { 13. } else { 15. }, true), TEXT, change.left() - row.left() - 8.);
            ui.painter().galley(row.left_center() - vec2(0., galley.size().y / 2.), galley, TEXT);
            pick = controls::choice(ui, change, t("Vyměnit", "Replace"), false).clicked();
            if controls::choice(ui, clear, "×", false).clicked() {
                self.files.clear();
                (self.size, self.size_check) = (None, None);
                self.results.clear();
                self.message.clear();
            }
        } else {
            let (zone, response) = ui.allocate_exact_size(vec2(ui.available_width(), if small { 70. } else { 150. }), Sense::click());
            let over = response.hovered() || ui.input(|i| !i.raw.hovered_files.is_empty());
            let glow = controls::hover(ui.ctx(), response.id.with("over"), over);
            ui.painter().rect(zone, 11, FIELD.lerp_to_gamma(LINE, glow), Stroke::new(1.0_f32, LINE.lerp_to_gamma(green(), glow)), StrokeKind::Inside);
            for (i, (text, colour)) in [
                (t("Vybrat nebo přetáhnout obrázky a videa", "Select or drop pictures and videos"), TEXT),
                ("PNG, JPG, WebP, BMP · MP4, MKV, MOV, WebM…", MUTED),
            ]
            .into_iter()
            .enumerate()
            {
                let size = if small { 13. - i as f32 } else { 16. - 2. * i as f32 };
                let galley = controls::single_line(ui, text, controls::font(size, i == 0), colour, zone.width() - 20.);
                let at = zone.center() + vec2(-galley.size().x / 2., if i == 0 { -11. } else { 11. } - galley.size().y / 2.);
                ui.painter().galley(at, galley, colour);
            }
            pick = response.on_hover_cursor(CursorIcon::PointingHand).clicked();
        }
        if pick {
            let kinds = ["png", "jpg", "jpeg", "webp", "bmp", "mp4", "mkv", "mov", "webm", "avi", "m4v", "wmv", "ts", "mts", "m2ts", "flv", "mpg", "mpeg", "3gp"];
            files = rfd::FileDialog::new()
                .add_filter(t("Obrázky a videa", "Pictures and videos"), &kinds)
                .add_filter(t("Všechny soubory", "All files"), &["*"])
                .pick_files()
                .unwrap_or_default();
        }
        self.choose(ui.ctx(), files, en);
    }
    /// The size before and after.
    fn size_ui(&self, ui: &mut Ui, en: bool) {
        let scale = self.scale as u32 + 2;
        let (text, colour) = match &self.size {
            Some(Ok((w, h, video))) => {
                let (nw, nh) = work::result_size(*w, *h, scale, *video);
                let first = if self.files.len() > 1 { tr(en, "První soubor: ", "First file: ") } else { "" };
                (format!("{first}{w} × {h}  →  {nw} × {nh}"), TEXT)
            }
            Some(Err(e)) => (e.clone(), RED),
            None if self.size_check.is_some() => (tr(en, "Čtu soubor…", "Reading the file…").into(), MUTED),
            None => return,
        };
        ui.add(Label::new(RichText::new(text).color(colour).size(13.)).wrap());
    }
    fn options_ui(&mut self, ui: &mut Ui, en: bool) {
        let t = |c, e| tr(en, c, e);
        controls::tabs(ui, "upscale-scale", &mut self.scale, &["2×", "3×", "4×"]);
        ui.add_space(6.);
        controls::tabs(ui, "upscale-kind", &mut self.kind, &[t("Rychlé", "Fast"), t("Detailní", "Detailed"), t("Kresby a anime", "Drawings and anime")]);
        controls::hint(ui, match Kind::ALL[self.kind] {
            Kind::Fast => t("Nejrychlejší, vhodné hlavně pro videa.", "The quickest, a good choice for videos."),
            Kind::Detailed => t("Nejvíc detailů pro fotky. U videa je velmi pomalé.", "The most detail for photos. Very slow for videos."),
            Kind::Drawings => t("Pro kresby, komiksy a anime.", "For drawings, comics and anime."),
        });
    }
    fn action_ui(&mut self, ui: &mut Ui, en: bool) {
        let t = |c, e| tr(en, c, e);
        if let Some(task) = &self.task {
            let done = task.done();
            let mut text = format!("{} {} %", t("Zvětšuji…", "Enlarging…"), (done * 100.) as u32);
            if task.files > 1 {
                text += &format!("  ·  {} {} / {}", t("soubor", "file"), task.progress.file.load(SeqCst) + 1, task.files);
            }
            let spent = task.started.elapsed().as_secs_f32();
            if done > 0.02 && spent > 3. {
                let left = (spent * (1. - done) / done) as u64;
                let left = if left < 90 { format!("{left} s") } else { format!("{} min", left.div_ceil(60)) };
                text += &if en { format!("  ·  about {left} left") } else { format!("  ·  zbývá asi {left}") };
            }
            self.progress_ui(ui, en, done, text);
            return;
        }
        if self.card == Some(false) {
            ui.colored_label(RED, t("Tenhle počítač nemá grafickou kartu s Vulkanem, upscaler na něm nepoběží.", "This PC has no graphics card with Vulkan, so the upscaler can't run here."));
        }
        let ready = self.card == Some(true) && matches!(self.size, Some(Ok(_)));
        let clicked = ui.add_enabled_ui(ready, |ui| layout::primary(ui, t("Zvětšit", "Enlarge"))).inner;
        if clicked {
            self.start(ui.ctx(), en);
        }
    }
    fn results_ui(&mut self, ui: &mut Ui, en: bool) {
        if !self.message.is_empty() {
            ui.add(Label::new(RichText::new(&self.message).color(if self.failed { RED } else { MUTED })).wrap());
        }
        if self.results.is_empty() {
            return;
        }
        ui.colored_label(green(), tr(en, "Hotovo · kliknutím zobrazíš ve složce", "Done · click to show in folder"));
        for path in &self.results {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if layout::action_cell(ui, &name, false)
                && let Err(e) = system::explore(path, true)
            {
                (self.failed, self.message) = (true, e);
            }
        }
    }
    fn footer_ui(&mut self, ui: &mut Ui, en: bool) {
        ui.add_space(4.);
        let row = ui.allocate_space(vec2(ui.available_width(), 26.)).1;
        let width = if controls::compact(ui) { 100. } else { 130. };
        let remove = row.with_min_x(row.right() - width);
        let open = remove.translate(vec2(-width - 6., 0.));
        let name = controls::single_line(ui, "Video2X 6.4.0", controls::font(12., false), MUTED, open.left() - row.left() - 8.);
        ui.painter().galley(row.left_center() - vec2(0., name.size().y / 2.), name, MUTED);
        if controls::choice(ui, open, tr(en, "Otevřít složku", "Open folder"), false).clicked()
            && let Err(e) = system::explore(&folder(), false)
        {
            self.say(true, e);
        }
        let busy = self.task.is_some();
        if ui.add_enabled_ui(!busy, |ui| controls::choice(ui, remove, tr(en, "Odebrat", "Remove"), false).clicked()).inner {
            match std::fs::remove_dir_all(folder()) {
                Ok(()) => self.message.clear(),
                Err(e) => self.say(true, e.to_string()),
            }
            self.installed = None;
        }
    }
    /// `output` is the folder of QUANT for results.
    pub fn ui(&mut self, ui: &mut Ui, en: bool, output: &Path) {
        if self.output != output {
            self.output = output.to_owned();
        }
        self.look(ui.ctx());
        self.receive(ui, en);
        ScrollArea::vertical().id_salt("upscale").auto_shrink([false, true]).show(ui, |ui| {
            if !std::arch::is_x86_feature_detected!("avx2") {
                ui.colored_label(RED, tr(en, "Procesor nemá AVX2, upscaler na něm nepoběží.", "This processor has no AVX2, so the upscaler can't run here."));
                return;
            }
            if self.installed != Some(true) {
                self.install_ui(ui, en);
                self.results_ui(ui, en);
                return;
            }
            let busy = self.task.is_some();
            ui.add_enabled_ui(!busy, |ui| {
                self.files_ui(ui, en);
                self.size_ui(ui, en);
                self.options_ui(ui, en);
            });
            self.action_ui(ui, en);
            self.results_ui(ui, en);
            self.footer_ui(ui, en);
        });
    }
}

#[cfg(test)]
impl Panel {
    /// Example states for the preview, without a look at this PC.
    pub fn demo(&mut self, name: &str) {
        let installed = matches!(name, "upscale" | "upscalerun");
        *self = Self { installed: Some(installed), card: Some(true), ..Default::default() };
        if installed {
            self.files = vec![r"C:\Videos\Summer holiday at the lake, the long version.mp4".into(), r"C:\Videos\b.mp4".into()];
            self.size = Some(Ok((1280, 720, true)));
        }
        if name == "upscale" {
            self.results = vec![r"C:\QUANT\Videos\Summer holiday at the lake 2x.mp4".into()];
        }
        if matches!(name, "upscaleget" | "upscalerun") {
            let stop = Arc::new(Stop::new().unwrap());
            // A sender that stays keeps the task running for its picture.
            let (tx, rx) = channel();
            std::mem::forget(tx);
            let thread = std::thread::spawn(|| {});
            let progress = Progress::default();
            progress.done.store(130, SeqCst);
            progress.total.store(300, SeqCst);
            let percent = Arc::new(AtomicU64::new(42));
            let started = Instant::now() - std::time::Duration::from_secs(20);
            self.task = Some(Task { stop, rx, thread, percent, progress: Arc::new(progress), files: 2, install: name == "upscaleget", started });
        }
    }
}

//! Bulk rename: new names for many files at once, with a preview. Nothing is ever
//! overwritten, a failed run is rolled back and the last run can be undone.
use super::{
    controls, dir,
    layout::{FIELD, MUTED, RED, TEXT, green, tr},
};
use eframe::egui::*;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Write},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use windows_sys::Win32::Storage::FileSystem::MoveFileW;

#[derive(Clone, PartialEq, Debug)]
pub struct Options {
    pub search: String,
    pub replace: String,
    /// 0 as is, 1 lower, 2 upper, 3 every word with a capital.
    pub case: usize,
    /// 0 none, 1 before the name, 2 after it.
    pub number: usize,
    pub start: u32,
    pub digits: u32,
    /// Change only the name, never the extension.
    pub keep_extension: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self { search: String::new(), replace: String::new(), case: 0, number: 0, start: 1, digits: 3, keep_extension: true }
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Problem {
    Invalid,
    Reserved,
    Duplicate,
    Exists,
    Missing,
}
impl Problem {
    fn text(self, en: bool) -> &'static str {
        match self {
            Self::Invalid => tr(en, "neplatný název", "invalid name"),
            Self::Reserved => tr(en, "název vyhrazený Windows", "reserved by Windows"),
            Self::Duplicate => tr(en, "stejný název dvakrát", "same name twice"),
            Self::Exists => tr(en, "soubor už existuje", "file already exists"),
            Self::Missing => tr(en, "soubor zmizel", "file is gone"),
        }
    }
}
#[derive(Debug)]
pub struct Item {
    from: PathBuf,
    old: String,
    new: String,
    problem: Option<Problem>,
}
impl Item {
    fn to(&self) -> PathBuf {
        self.from.with_file_name(&self.new)
    }
}

/// Name and extension with its dot. A name like `.gitignore` has no extension.
fn split(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}
fn title_case(text: &str) -> String {
    let mut start = true;
    let mut out = String::new();
    for c in text.chars() {
        if start {
            out.extend(c.to_uppercase());
        } else {
            out.extend(c.to_lowercase());
        }
        // Both apostrophes belong to the word, as in don't and don’t.
        start = !c.is_alphanumeric() && c != '\'' && c != '’';
    }
    out
}
/// The new name of the file at `index` of the list.
fn new_name(name: &str, o: &Options, index: usize) -> String {
    let (stem, extension) = split(name);
    let (part, rest) = if o.keep_extension { (stem, extension) } else { (name, "") };
    let mut part = part.to_owned();
    if !o.search.is_empty() {
        part = part.replace(&o.search, &o.replace);
    }
    part = match o.case {
        1 => part.to_lowercase(),
        2 => part.to_uppercase(),
        3 => title_case(&part),
        _ => part,
    };
    let full = part + rest;
    if o.number == 0 {
        return full;
    }
    let number = format!("{:0width$}", u64::from(o.start) + index as u64, width = o.digits as usize);
    // A name emptied by the search must not turn its extension into the name.
    let (stem, extension) = if o.keep_extension { full.split_at(full.len() - rest.len()) } else { split(&full) };
    match (stem.is_empty(), o.number) {
        (true, _) => format!("{number}{extension}"),
        (false, 1) => format!("{number} {stem}{extension}"),
        _ => format!("{stem} {number}{extension}"),
    }
}
/// Names that Windows refuses or that mean a device.
fn name_problem(name: &str) -> Option<Problem> {
    let bad = |c: char| c < ' ' || "<>:\"/\\|?*".contains(c);
    if name.is_empty() || name.ends_with(['.', ' ']) || name.contains(bad) || name.encode_utf16().count() > 255 {
        return Some(Problem::Invalid);
    }
    let device = name.split('.').next().unwrap_or("").trim_end().to_uppercase();
    let numbered = ["COM", "LPT"].iter().any(|port| {
        device.strip_prefix(port).is_some_and(|n| n.chars().count() == 1 && "123456789¹²³".contains(n))
    });
    (numbered || ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&device.as_str()))
        .then_some(Problem::Reserved)
}
/// Windows ignores case in paths.
fn key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}
fn there(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}
/// New names of all files with everything that stands in the way.
pub fn plan(files: &[PathBuf], o: &Options) -> Vec<Item> {
    let mut items: Vec<Item> = files
        .iter()
        .enumerate()
        .map(|(i, from)| {
            let old = from.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let new = new_name(&old, o, i);
            Item { from: from.clone(), old, new, problem: None }
        })
        .collect();
    // A file that is renamed away frees its name.
    let leaving: HashSet<String> = items.iter().filter(|i| i.new != i.old).map(|i| key(&i.from)).collect();
    let mut targets: HashMap<String, usize> = HashMap::new();
    for item in &items {
        *targets.entry(key(&item.to())).or_default() += 1;
    }
    for item in &mut items {
        let to = item.to();
        item.problem = if !there(&item.from) {
            Some(Problem::Missing)
        } else if item.new == item.old {
            (targets[&key(&to)] > 1).then_some(Problem::Duplicate)
        } else if let Some(problem) = name_problem(&item.new) {
            Some(problem)
        } else if targets[&key(&to)] > 1 {
            Some(Problem::Duplicate)
        } else {
            (there(&to) && !leaving.contains(&key(&to))).then_some(Problem::Exists)
        };
    }
    items
}
/// The files to move, or nothing when any name is in the way.
fn moves(items: &[Item]) -> Vec<(PathBuf, PathBuf)> {
    if items.iter().any(|i| i.problem.is_some()) {
        return vec![];
    }
    items.iter().filter(|i| i.new != i.old).map(|i| (i.from.clone(), i.to())).collect()
}

/// Renames a file and fails when the new name is taken, unlike `fs::rename`.
pub(super) fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    // The long form also takes paths over 260 characters.
    let wide = |path: &Path| -> io::Result<Vec<u16>> {
        let full = std::path::absolute(path)?.into_os_string();
        let text = full.to_string_lossy();
        let long = match text.strip_prefix(r"\\") {
            _ if text.starts_with(r"\\?\") => full.clone(),
            Some(share) => format!(r"\\?\UNC\{share}").into(),
            None => {
                let mut long = std::ffi::OsString::from(r"\\?\");
                long.push(&full);
                long
            }
        };
        Ok(long.encode_wide().chain([0]).collect())
    };
    let (from, to) = (wide(from)?, wide(to)?);
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
#[derive(Debug)]
pub struct Failed {
    /// The file that could not be renamed and why.
    reason: String,
    /// Files that could not be put back: where they are now and where they were.
    stuck: Vec<(PathBuf, PathBuf)>,
}
/// Renames all files or none. They pass through temporary names, so names can be
/// swapped, and every step is taken back when one fails.
pub fn execute(
    moves: &[(PathBuf, PathBuf)],
    mut mover: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<(), Failed> {
    let temporary: Vec<PathBuf> = moves
        .iter()
        .map(|(from, _)| from.with_file_name(format!(".quant-{}.tmp", uuid::Uuid::new_v4().simple())))
        .collect();
    let aside = moves.iter().zip(&temporary).map(|((from, _), tmp)| (from, tmp, from));
    let into_place = moves.iter().zip(&temporary).map(|((_, to), tmp)| (tmp, to, to));
    let mut done: Vec<(&PathBuf, &PathBuf)> = vec![];
    for (from, to, named) in aside.chain(into_place) {
        if let Err(e) = mover(from, to) {
            let mut stuck = vec![];
            for (was, is) in done.into_iter().rev() {
                if mover(is, was).is_err() && there(is) {
                    stuck.push((is.clone(), was.clone()));
                }
            }
            let name = named.file_name().unwrap_or_default().to_string_lossy();
            return Err(Failed { reason: format!("{name}: {e}"), stuck });
        }
        done.push((from, to));
    }
    Ok(())
}
/// The steps of the running rename. It is only there after QUANT ended in the middle.
const JOURNAL: &str = "rename-unfinished.jsonl";
/// `execute`, with every step written down before it is made. The steps of an earlier
/// rename whose drive is not connected stay above them, see `recover`.
fn noted(folder: &Path, moves: &[(PathBuf, PathBuf)], mut mover: impl FnMut(&Path, &Path) -> io::Result<()>) -> Result<(), Failed> {
    let path = folder.join(JOURNAL);
    let open = || {
        fs::create_dir_all(folder)?;
        let mut journal = fs::OpenOptions::new().write(true).create(true).truncate(false).open(&path)?;
        let waiting = io::Seek::seek(&mut journal, io::SeekFrom::End(0))?;
        if waiting > 0 {
            writeln!(journal)?;
        }
        Ok((journal, waiting))
    };
    let (mut journal, waiting) = open().map_err(|e: io::Error| Failed { reason: e.to_string(), stuck: vec![] })?;
    let result = execute(moves, |from, to| {
        // Only for the case of a crash. It must not stop the way back of a failure.
        let _ = writeln!(journal, "{}", serde_json::to_string(&(from, to))?);
        mover(from, to)
    });
    // Files that could not be put back are named to the user instead.
    let _ = journal.set_len(waiting);
    drop(journal);
    if waiting == 0 {
        let _ = fs::remove_file(path);
    }
    result
}
/// Takes back a rename that QUANT did not finish, so no file keeps a temporary name.
/// Nothing is replaced. What cannot be moved now stays written down for the next start.
pub fn recover(folder: &Path) {
    let path = folder.join(JOURNAL);
    let Ok(text) = fs::read_to_string(&path) else { return };
    let mut steps: Vec<&str> = text.lines().collect();
    while let Some(line) = steps.last() {
        // The last line may be cut, its step was then never made.
        if let Ok((from, to)) = serde_json::from_str::<(PathBuf, PathBuf)>(line) {
            let made = there(&to) && !there(&from);
            // A drive that is not connected waits.
            if (made && move_file(&to, &from).is_err()) || !from.parent().is_some_and(Path::is_dir) {
                return;
            }
        }
        steps.pop();
        // A step that was taken back must not be taken back twice.
        if fs::write(&path, steps.join("\n")).is_err() {
            return;
        }
    }
    let _ = fs::remove_file(path);
}
fn failure(f: &Failed, en: bool) -> String {
    if f.stuck.is_empty() {
        return format!("{} {}", tr(en, "Nic se nezměnilo.", "Nothing was changed."), f.reason);
    }
    let left: Vec<String> = f.stuck.iter().map(|(is, was)| format!("{} → {}", was.display(), is.display())).collect();
    format!(
        "{} {}\n{}",
        tr(en, "Některé soubory zůstaly pod jiným názvem.", "Some files were left under another name."),
        f.reason,
        left.join("\n")
    )
}

#[derive(Default)]
pub struct Panel {
    files: Vec<PathBuf>,
    options: Options,
    items: Vec<Item>,
    planned: Option<(Vec<PathBuf>, Options, Instant)>,
    /// The moves of the last run.
    last: Vec<(PathBuf, PathBuf)>,
    message: String,
    failed: bool,
}
impl Panel {
    /// Folders are left out, only files are renamed.
    fn add(&mut self, mut paths: Vec<PathBuf>) {
        paths.sort_by_key(|p| key(p));
        let mut known: HashSet<String> = self.files.iter().map(|p| key(p)).collect();
        for path in paths {
            if path.is_file() && known.insert(key(&path)) {
                self.files.push(path);
                self.message.clear();
            }
        }
    }
    /// The disk may change at any time, so the plan is also made again now and then.
    fn refresh(&mut self) {
        let fresh = self.planned.as_ref().is_some_and(|(files, options, at)| {
            *files == self.files && *options == self.options && at.elapsed() < Duration::from_secs(2)
        });
        if !fresh {
            self.items = plan(&self.files, &self.options);
            self.planned = Some((self.files.clone(), self.options.clone(), Instant::now()));
        }
    }
    /// Shows the files under their names after `moves`.
    fn follow(&mut self, moves: &[(PathBuf, PathBuf)]) {
        let to: HashMap<&PathBuf, &PathBuf> = moves.iter().map(|(a, b)| (a, b)).collect();
        for file in &mut self.files {
            if let Some(new) = to.get(file) {
                *file = (*new).clone();
            }
        }
        self.planned = None;
    }
    fn run(&mut self, en: bool) {
        // The preview may be a moment old.
        self.planned = None;
        self.refresh();
        let moves = moves(&self.items);
        if moves.is_empty() {
            return;
        }
        match noted(&dir(), &moves, move_file) {
            Ok(()) => {
                self.follow(&moves);
                self.message = format!("{} {}", tr(en, "Přejmenováno:", "Renamed"), moves.len());
                self.failed = false;
                self.last = moves;
                // The same rules again would change the new names once more.
                self.options = Options { keep_extension: self.options.keep_extension, ..Default::default() };
            }
            Err(e) => (self.message, self.failed) = (failure(&e, en), true),
        }
    }
    fn undo(&mut self, en: bool) {
        let back: Vec<_> = self.last.iter().map(|(from, to)| (to.clone(), from.clone())).collect();
        match noted(&dir(), &back, move_file) {
            Ok(()) => {
                self.follow(&back);
                self.message = format!("{} {}", tr(en, "Vráceno zpět:", "Undone:"), back.len());
                self.failed = false;
                self.last.clear();
                self.options = Options { keep_extension: self.options.keep_extension, ..Default::default() };
            }
            Err(e) => (self.message, self.failed) = (failure(&e, en), true),
        }
    }
    fn rows_ui(&mut self, ui: &mut Ui, en: bool) {
        let small = controls::compact(ui);
        let height = if small { 38. } else { 46. };
        let size = if small { 12. } else { 13.5 };
        let mut remove = None;
        for (i, item) in self.items.iter().enumerate() {
            let (rect, row) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
            if !ui.is_rect_visible(rect) {
                continue;
            }
            ui.painter().rect_filled(rect, 8, FIELD);
            // Long names are cut, the whole ones stay within reach.
            controls::tooltip(&row, &format!("{}\n→ {}", item.old, item.new));
            let text = rect.shrink2(vec2(10., 0.)).with_max_x(rect.right() - 36.);
            let line = |ui: &Ui, value: &str, color, width: f32, y: f32, x: f32| {
                let g = controls::single_line(ui, value, controls::font(size, false), color, width);
                ui.painter().galley(pos2(x, y - g.size().y / 2.), g, color);
            };
            let (top, bottom) = (rect.top() + height * 0.29, rect.top() + height * 0.72);
            line(ui, &item.old, MUTED, text.width(), top, text.left());
            let mut room = text.width();
            if let Some(problem) = item.problem {
                let note = controls::single_line(ui, problem.text(en), controls::font(12., false), RED, room * 0.55);
                room -= note.size().x + 10.;
                ui.painter().galley(pos2(text.right() - note.size().x, bottom - note.size().y / 2.), note, RED);
            }
            let color = match item.problem {
                Some(_) => RED,
                None if item.new != item.old => green(),
                None => TEXT,
            };
            line(ui, &format!("→ {}", item.new), color, room, bottom, text.left());
            let close = Rect::from_center_size(rect.right_center() - vec2(19., 0.), Vec2::splat(26.));
            if controls::place(ui, close, Button::new("×")).on_hover_text(tr(en, "Odebrat", "Remove")).clicked() {
                remove = Some(i);
            }
        }
        if let Some(i) = remove {
            self.files.remove(i);
        }
    }
    pub fn ui(&mut self, ui: &mut Ui, en: bool) {
        let t = |a, b| tr(en, a, b);
        let dropped: Vec<PathBuf> = ui.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        self.add(dropped);
        // Nothing to set before there is a file. An earlier rename can still be undone.
        if self.files.is_empty() && self.last.is_empty() {
            let height = if controls::compact(ui) { 74. } else { 166. };
            let title = t("Vybrat nebo přetáhnout soubory", "Select or drop files");
            let note = t("Nic se nepřepíše a přejmenování jde vrátit", "Nothing is overwritten and you can undo it");
            if crate::pieces::drop_zone(ui, height, title, note).clicked()
                && let Some(paths) = rfd::FileDialog::new().pick_files()
            {
                self.add(paths);
            }
            return;
        }
        let width = ui.available_width();
        let row = ui.allocate_space(vec2(width, 32.)).1;
        let half = (width - 5.) / 2.;
        let (left, right) = (row.with_max_x(row.left() + half), row.with_min_x(row.right() - half));
        if controls::button(ui, left, t("Přidat soubory", "Add files"), self.files.is_empty(), true).clicked()
            && let Some(paths) = rfd::FileDialog::new().pick_files()
        {
            self.add(paths);
        }
        ui.add_enabled_ui(!self.files.is_empty(), |ui| {
            if controls::choice(ui, right, t("Vyprázdnit seznam", "Clear list"), false).clicked() {
                self.files.clear();
                self.message.clear();
            }
        });
        let row = ui.allocate_space(vec2(width, 32.)).1;
        for (rect, value, hint) in [
            (row.with_max_x(row.left() + half), &mut self.options.search, t("Hledat", "Search for")),
            (row.with_min_x(row.right() - half), &mut self.options.replace, t("Nahradit za", "Replace with")),
        ] {
            controls::place(ui, rect, TextEdit::singleline(value).hint_text(hint).margin(Margin::symmetric(10, 6)));
        }
        let o = &mut self.options;
        controls::tabs(
            ui,
            "rename-case",
            &mut o.case,
            &[t("Beze změny", "Same case"), t("malá", "lower"), t("VELKÁ", "UPPER"), t("Každé Slovo", "Each Word")],
        );
        ui.add_space(4.);
        crate::pieces::modes(
            ui,
            "rename-number",
            &mut o.number,
            &[t("Bez čísla", "No number"), t("Číslo před", "Number first"), t("Číslo za", "Number last")],
        );
        if o.number > 0 {
            controls::number(ui, t("Začít od", "Start at"), &mut o.start, 0, 9999);
            controls::number(ui, t("Počet číslic", "Digits"), &mut o.digits, 1, 6);
        }
        controls::switch(ui, &mut o.keep_extension, t("Neměnit příponu", "Keep the extension"));
        self.refresh();
        let problems = self.items.iter().filter(|i| i.problem.is_some()).count();
        let changes = self.items.iter().filter(|i| i.new != i.old).count();
        if problems > 0 {
            ui.colored_label(RED, format!("{} {problems}", t("Nejdřív oprav problémy:", "Fix the problems first:")));
        } else if !self.files.is_empty() {
            ui.colored_label(MUTED, format!("{} {changes} / {}", t("Změní se:", "Will change:"), self.items.len()));
        }
        if !self.message.is_empty() {
            ui.colored_label(if self.failed { RED } else { green() }, &self.message);
        }
        let row = ui.allocate_space(vec2(width, 34.)).1;
        ui.add_enabled_ui(problems == 0 && changes > 0, |ui| {
            let left = row.with_max_x(row.left() + half);
            if controls::button(ui, left, t("Přejmenovat", "Rename"), true, true).clicked() {
                self.run(en);
            }
        });
        ui.add_enabled_ui(!self.last.is_empty(), |ui| {
            if controls::choice(ui, row.with_min_x(row.right() - half), t("Vrátit zpět", "Undo"), false).clicked() {
                self.undo(en);
            }
        });
        // A click above may have changed the list.
        self.refresh();
        self.rows_ui(ui, en);
    }
}

#[cfg(test)]
impl Panel {
    /// Example files for the preview. They do not exist, so no disk is read.
    pub fn demo(&mut self) {
        self.options = Options { search: "IMG".into(), replace: "Holiday".into(), number: 2, ..Default::default() };
        let item = |old: &str, new: &str, problem| Item { from: old.into(), old: old.into(), new: new.into(), problem };
        self.files = vec!["IMG_2041.jpg".into(), "IMG_2042.jpg".into(), "notes.txt".into()];
        self.items = vec![
            item("IMG_2041.jpg", "Holiday_2041 001.jpg", None),
            item("IMG_2042.jpg", "Holiday_2042 002.jpg", Some(Problem::Exists)),
            item("notes with a very long name that does not fit into one line of the window.txt", "notes with a very long name that does not fit into one line of the window 003.txt", Some(Problem::Duplicate)),
        ];
        self.planned = Some((self.files.clone(), self.options.clone(), Instant::now() + Duration::from_secs(3600)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A temporary folder with files that contain their own first name.
    fn folder(names: &[&str]) -> (tempfile::TempDir, Vec<PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        let files = names
            .iter()
            .map(|name| {
                let path = dir.path().join(name);
                fs::write(&path, name).unwrap();
                path
            })
            .collect();
        (dir, files)
    }
    /// Names and contents of the folder.
    fn content(dir: &Path) -> Vec<(String, String)> {
        let mut out: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                (e.file_name().to_string_lossy().into_owned(), fs::read_to_string(e.path()).unwrap_or_default())
            })
            .collect();
        out.sort();
        out
    }
    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }
    fn options(change: impl FnOnce(&mut Options)) -> Options {
        let mut o = Options::default();
        change(&mut o);
        o
    }
    #[test]
    fn a_rename_that_was_cut_off_is_taken_back() {
        // A swap and a chain, cut after every possible number of steps.
        for cut in 0..8 {
            let (dir, files) = folder(&["a", "b", "c", "d"]);
            let journal = dir.path().join("appdata");
            let to = |name: &str| dir.path().join(name);
            let moves = [(files[0].clone(), to("b")), (files[1].clone(), to("a")), (files[2].clone(), to("d")), (files[3].clone(), to("e"))];
            let mut step = 0;
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                noted(&journal, &moves, |from, to| {
                    assert!(step < cut, "the power of QUANT ends here");
                    step += 1;
                    move_file(from, to)
                })
            }));
            recover(&journal);
            fs::remove_dir_all(&journal).unwrap();
            assert_eq!(content(dir.path()), pairs(&[("a", "a"), ("b", "b"), ("c", "c"), ("d", "d")]), "cut after {cut}");
        }
    }
    #[test]
    fn a_finished_rename_is_not_taken_back() {
        let (dir, files) = folder(&["a"]);
        let journal = dir.path().join("appdata");
        noted(&journal, &[(files[0].clone(), dir.path().join("b"))], move_file).unwrap();
        recover(&journal);
        assert_eq!(fs::read_to_string(dir.path().join("b")).unwrap(), "a");
    }
    #[test]
    fn a_rename_which_waits_for_its_drive_survives_the_next_one() {
        let (dir, files) = folder(&["a", "b"]);
        let journal = dir.path().join("appdata");
        let drive = dir.path().join("drive");
        fs::create_dir(&drive).unwrap();
        let photo = drive.join("photo");
        fs::write(&photo, "photo").unwrap();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut step = 0;
            noted(&journal, &[(photo.clone(), drive.join("new"))], |from, to| {
                step += 1;
                assert!(step < 2, "the power of QUANT ends here");
                move_file(from, to)
            })
        }));
        assert!(!photo.exists());
        // The drive is away while QUANT starts and renames something else.
        let away = dir.path().join("away");
        fs::rename(&drive, &away).unwrap();
        recover(&journal);
        noted(&journal, &[(files[0].clone(), dir.path().join("c"))], move_file).unwrap();
        fs::rename(&away, &drive).unwrap();
        recover(&journal);
        assert_eq!(fs::read_to_string(&photo).unwrap(), "photo");
        assert_eq!(fs::read_to_string(dir.path().join("c")).unwrap(), "a");
        assert!(!journal.join(JOURNAL).exists());
    }
    #[test]
    fn names_follow_the_options() {
        let o = options(|o| (o.search, o.replace) = ("img".into(), "photo".into()));
        assert_eq!(new_name("img_1.img", &o, 0), "photo_1.img");
        assert_eq!(new_name("IMG_1.jpg", &o, 0), "IMG_1.jpg");
        let both = Options { keep_extension: false, ..o };
        assert_eq!(new_name("img_1.img", &both, 0), "photo_1.photo");
        assert_eq!(new_name("My FILE.TXT", &options(|o| o.case = 1), 0), "my file.TXT");
        assert_eq!(new_name("My File.txt", &options(|o| o.case = 2), 0), "MY FILE.txt");
        assert_eq!(new_name("the czech-čáp's DAY.Txt", &options(|o| o.case = 3), 0), "The Czech-Čáp's Day.Txt");
        let o = options(|o| (o.number, o.start, o.digits) = (2, 9, 3));
        assert_eq!(new_name("a.b.txt", &o, 1), "a.b 010.txt");
        assert_eq!(new_name(".gitignore", &o, 0), ".gitignore 009");
        assert_eq!(new_name("a.txt", &Options { number: 1, digits: 1, ..o.clone() }, 1), "10 a.txt");
        // The typographic apostrophe is one too.
        assert_eq!(new_name("don\u{2019}t stop.mp3", &options(|o| o.case = 3), 0), "Don\u{2019}t Stop.mp3");
        // Only the number stays when the whole name is replaced away.
        let empty = Options { search: "a".into(), ..o };
        assert_eq!(new_name("a.txt", &empty, 0), "009.txt");
    }
    #[test]
    fn windows_names_are_checked() {
        for name in ["", "a.", "a ", "a?b", "a:b", r"a\b", "a/b", "a\tb", &"x".repeat(256)] {
            assert_eq!(name_problem(name), Some(Problem::Invalid), "{name:?}");
        }
        for name in ["con", "NUL.txt", "Com1.log", "lpt¹", "aux .txt", "conin$"] {
            assert_eq!(name_problem(name), Some(Problem::Reserved), "{name:?}");
        }
        for name in ["a.txt", ".env", "console", "com0", "com10", "lpt", "čáp ☺.png", &"x".repeat(255)] {
            assert_eq!(name_problem(name), None, "{name:?}");
        }
    }
    #[test]
    fn conflicts_and_duplicates_block_the_run() {
        let (dir, files) = folder(&["a1.txt", "a2.txt", "b.txt"]);
        let found = |o: &Options, files: &[PathBuf]| plan(files, o).iter().map(|i| i.problem).collect::<Vec<_>>();
        // Both would become x.txt.
        let o = options(|o| (o.search, o.replace) = ("a1".into(), "a2".into()));
        assert_eq!(found(&o, &files[..2]), [Some(Problem::Duplicate), Some(Problem::Duplicate)]);
        assert!(moves(&plan(&files[..2], &o)).is_empty());
        // A file outside the list has the name, also with other capitals.
        let o = options(|o| (o.search, o.replace) = ("a1".into(), "B".into()));
        assert_eq!(found(&o, &files[..1]), [Some(Problem::Exists)]);
        // One problem stops all files.
        assert!(moves(&plan(&files[..2], &o)).is_empty());
        let o = options(|o| (o.search, o.replace) = ("b".into(), "nul".into()));
        assert_eq!(found(&o, &files), [None, None, Some(Problem::Reserved)]);
        fs::remove_file(&files[2]).unwrap();
        assert_eq!(found(&Options::default(), &files), [None, None, Some(Problem::Missing)]);
        drop(dir);
    }
    #[test]
    fn swaps_and_chains_keep_every_file() {
        let (dir, f) = folder(&["a", "b", "c"]);
        let swap = [(f[0].clone(), f[1].clone()), (f[1].clone(), f[0].clone())];
        execute(&swap, move_file).unwrap();
        assert_eq!(content(dir.path()), pairs(&[("a", "b"), ("b", "a"), ("c", "c")]));
        let circle = [(f[0].clone(), f[1].clone()), (f[1].clone(), f[2].clone()), (f[2].clone(), f[0].clone())];
        execute(&circle, move_file).unwrap();
        assert_eq!(content(dir.path()), pairs(&[("a", "c"), ("b", "b"), ("c", "a")]));
        // Only the capitals change.
        execute(&[(f[0].clone(), dir.path().join("A"))], move_file).unwrap();
        assert_eq!(content(dir.path())[0].0, "A");
    }
    #[test]
    fn a_taken_name_is_never_overwritten() {
        let (dir, f) = folder(&["a", "b", "keep"]);
        assert_eq!(move_file(&f[0], &f[2]).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        // The name was taken after the preview.
        let late = [(f[0].clone(), dir.path().join("new")), (f[1].clone(), f[2].clone())];
        let failed = execute(&late, move_file).unwrap_err();
        assert!(failed.stuck.is_empty() && failed.reason.starts_with("keep: "), "{failed:?}");
        assert_eq!(content(dir.path()), pairs(&[("a", "a"), ("b", "b"), ("keep", "keep")]));
    }
    #[test]
    fn a_failure_midway_rolls_back() {
        use std::os::windows::fs::OpenOptionsExt;
        let (dir, f) = folder(&["a", "b", "c"]);
        let before = content(dir.path());
        let all: Vec<_> = f.iter().map(|p| (p.clone(), p.with_extension("new"))).collect();
        // Another program holds the last file and does not allow renaming.
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(&f[2]).unwrap();
        let failed = execute(&all, move_file).unwrap_err();
        drop(held);
        assert!(failed.stuck.is_empty() && failed.reason.starts_with("c: "), "{failed:?}");
        assert_eq!(content(dir.path()), before);
        // Every single step fails once, also while the files get their new names.
        for broken in 0..all.len() * 2 {
            let mut step = 0;
            let failed = execute(&all, |from, to| {
                step += 1;
                if step == broken + 1 { Err(io::Error::other("test")) } else { move_file(from, to) }
            })
            .unwrap_err();
            assert!(failed.stuck.is_empty());
            assert_eq!(content(dir.path()), before, "step {broken}");
        }
        // When even the way back fails, the report says where the file is.
        let mut step = 0;
        let failed = execute(&all, |from, to| {
            step += 1;
            if step >= 2 { Err(io::Error::other("test")) } else { move_file(from, to) }
        })
        .unwrap_err();
        assert_eq!(failed.stuck.len(), 1);
        let (now, was) = &failed.stuck[0];
        assert_eq!(was, &f[0]);
        assert_eq!(fs::read_to_string(now).unwrap(), "a");
        assert!(failure(&failed, true).contains(&now.display().to_string()));
    }
    #[test]
    fn the_last_run_can_be_undone() {
        let (dir, files) = folder(&["one.txt", "two.txt"]);
        let before = content(dir.path());
        let mut panel = Panel::default();
        panel.add(files.clone());
        // Added twice, listed once. Folders stay out.
        panel.add(vec![files[0].clone(), dir.path().into()]);
        assert_eq!(panel.files.len(), 2);
        panel.options = options(|o| (o.number, o.case) = (1, 2));
        panel.run(true);
        assert!(!panel.failed, "{}", panel.message);
        assert_eq!(content(dir.path()), pairs(&[("001 ONE.txt", "one.txt"), ("002 TWO.txt", "two.txt")]));
        assert_eq!(panel.options, Options::default());
        panel.undo(true);
        assert!(!panel.failed, "{}", panel.message);
        assert_eq!(content(dir.path()), before);
        assert!(panel.last.is_empty() && panel.files == files);
        // Undo refuses to overwrite a file that took an old name in the meantime.
        panel.options = options(|o| o.number = 1);
        panel.run(true);
        fs::write(&files[1], "other").unwrap();
        panel.undo(true);
        assert!(panel.failed);
        assert_eq!(fs::read_to_string(&files[1]).unwrap(), "other");
        assert_eq!(content(dir.path()).len(), 3);
        assert!(!panel.last.is_empty());
    }
}

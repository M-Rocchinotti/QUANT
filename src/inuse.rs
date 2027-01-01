//! File in use: lists the programs that hold a file, or files of a folder, open
//! and can end them. The Restart Manager of Windows finds them.
use super::{
    controls,
    layout::{FIELD, MUTED, RED, TEXT, green, tr},
};
use eframe::egui::*;
use std::{
    collections::VecDeque,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, channel},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_MORE_DATA, ERROR_SUCCESS, FILETIME, HANDLE, WAIT_OBJECT_0},
    System::{RestartManager::*, Threading::*},
};

/// Files of one folder that are checked.
const LIMIT: usize = 2000;
/// Folders that are opened while looking for those files.
const FOLDERS: usize = 10_000;
/// The Restart Manager takes no path of this length. One would fail the whole search.
const LONG: usize = 260;
/// Programs of Windows that must keep running.
const SYSTEM: [&str; 12] = [
    "csrss.exe", "wininit.exe", "winlogon.exe", "services.exe", "lsass.exe", "smss.exe",
    "svchost.exe", "dwm.exe", "explorer.exe", "fontdrvhost.exe", "sihost.exe", "system",
];

/// Why a program is not offered to be ended.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Keep {
    Quant,
    System,
    /// Running with rights that QUANT does not have.
    Rights,
}
impl Keep {
    fn text(self, en: bool) -> &'static str {
        match self {
            Self::Quant => "QUANT",
            Self::System => tr(en, "součást Windows", "part of Windows"),
            Self::Rights => tr(en, "běží jako správce", "runs as administrator"),
        }
    }
}
#[derive(Clone, Debug)]
pub struct User {
    pid: u32,
    /// Start time of the process, so a number used again is not ended.
    started: u64,
    name: String,
    exe: String,
    keep: Option<Keep>,
}
#[derive(Default, Debug)]
pub struct Found {
    users: Vec<User>,
    /// The folder has more files than were checked.
    limited: bool,
    /// Files whose path is too long to be checked.
    long: usize,
}

/// Files below `folder`, the nearest ones first. Links are not followed.
fn files(folder: &Path, limit: usize) -> (Vec<PathBuf>, bool) {
    let mut out = vec![];
    let mut folders = VecDeque::from([folder.to_owned()]);
    let mut opened = 0;
    while let Some(next) = folders.pop_front() {
        opened += 1;
        if opened > FOLDERS {
            return (out, true);
        }
        let Ok(entries) = std::fs::read_dir(next) else { continue };
        for entry in entries.flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => folders.push_back(entry.path()),
                Ok(kind) if kind.is_file() => {
                    if out.len() == limit {
                        return (out, true);
                    }
                    out.push(entry.path());
                }
                _ => {}
            }
        }
    }
    (out, false)
}
fn text(wide: &[u16]) -> String {
    String::from_utf16_lossy(&wide[..wide.iter().position(|&c| c == 0).unwrap_or(wide.len())])
}
/// Process numbers, start times and names from the Restart Manager.
fn holders(files: &[PathBuf]) -> Result<Vec<RM_PROCESS_INFO>, u32> {
    let wide: Vec<Vec<u16>> = files.iter().map(|f| f.as_os_str().encode_wide().chain([0]).collect()).collect();
    let names: Vec<*const u16> = wide.iter().map(|w| w.as_ptr()).collect();
    let mut session = 0;
    let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
    let mut result = unsafe { RmStartSession(&mut session, 0, key.as_mut_ptr()) };
    if result != ERROR_SUCCESS {
        return Err(result);
    }
    result = unsafe {
        RmRegisterResources(session, names.len() as u32, names.as_ptr(), 0, std::ptr::null(), 0, std::ptr::null())
    };
    let mut list: Vec<RM_PROCESS_INFO> = vec![];
    if result == ERROR_SUCCESS {
        // The list may grow between asking for its size and reading it.
        for _ in 0..8 {
            let (mut needed, mut count, mut reboot) = (0, list.len() as u32, 0);
            result = unsafe { RmGetList(session, &mut needed, &mut count, list.as_mut_ptr(), &mut reboot) };
            if result != ERROR_MORE_DATA {
                list.truncate(if result == ERROR_SUCCESS { count as usize } else { 0 });
                break;
            }
            list.resize(needed as usize + 2, unsafe { std::mem::zeroed() });
        }
    }
    unsafe { RmEndSession(session) };
    if result == ERROR_SUCCESS { Ok(list) } else { Err(result) }
}
struct Process(HANDLE);
impl Process {
    fn open(pid: u32, access: u32) -> Option<Self> {
        let handle = unsafe { OpenProcess(access, 0, pid) };
        (!handle.is_null()).then_some(Self(handle))
    }
    fn exe(&self) -> Option<PathBuf> {
        let mut path = [0u16; 1024];
        let mut length = path.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(self.0, PROCESS_NAME_WIN32, path.as_mut_ptr(), &mut length) };
        (ok != 0).then(|| text(&path[..length as usize]).into())
    }
    fn started(&self) -> u64 {
        let mut times = [FILETIME::default(); 4];
        let [created, exited, kernel, user] = &mut times;
        unsafe { GetProcessTimes(self.0, created, exited, kernel, user) };
        (u64::from(times[0].dwHighDateTime) << 32) | u64::from(times[0].dwLowDateTime)
    }
    fn critical(&self) -> bool {
        let mut critical = 0;
        unsafe { IsProcessCritical(self.0, &mut critical) != 0 && critical != 0 }
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}
/// Decides whether a program may be ended. `exe` is empty when it cannot be read.
fn kept(pid: u32, kind: i32, session: u32, exe: Option<&Path>) -> Option<Keep> {
    let own = std::env::current_exe().ok();
    let lower = |p: &Path| p.to_string_lossy().to_lowercase();
    if pid == std::process::id() || exe.zip(own.as_deref()).is_some_and(|(a, b)| lower(a) == lower(b)) {
        return Some(Keep::Quant);
    }
    let name = exe.and_then(Path::file_name).map(|n| n.to_string_lossy().to_lowercase());
    // Services and Explorer carry a lot more than the one file.
    let system = pid <= 4
        || session == 0
        || [RmCritical, RmService, RmExplorer].contains(&kind)
        || name.is_some_and(|n| SYSTEM.contains(&n.as_str()));
    system.then_some(Keep::System)
}
fn user(info: &RM_PROCESS_INFO) -> User {
    let pid = info.Process.dwProcessId;
    let started = (u64::from(info.Process.ProcessStartTime.dwHighDateTime) << 32)
        | u64::from(info.Process.ProcessStartTime.dwLowDateTime);
    let process = Process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION);
    let exe = process.as_ref().and_then(Process::exe);
    let mut keep = kept(pid, info.ApplicationType, info.TSSessionId, exe.as_deref());
    if keep.is_none() && process.as_ref().is_some_and(Process::critical) {
        keep = Some(Keep::System);
    }
    if keep.is_none() && (exe.is_none() || Process::open(pid, PROCESS_TERMINATE).is_none()) {
        keep = Some(Keep::Rights);
    }
    let exe = exe.and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
    let name = Some(text(&info.strAppName)).filter(|n| !n.is_empty()).unwrap_or_else(|| exe.clone());
    User { pid, started, name, exe, keep }
}
/// Programs that use a file, or any of the first files of a folder.
pub fn find(path: &Path) -> Result<Found, String> {
    let (mut files, limited) = if path.is_dir() {
        files(path, LIMIT)
    } else if path.is_file() {
        (vec![path.to_owned()], false)
    } else {
        return Err("gone".into());
    };
    let all = files.len();
    files.retain(|f| f.as_os_str().encode_wide().count() < LONG);
    let long = all - files.len();
    if long > 0 && path.is_file() {
        return Err("long".into());
    }
    if files.is_empty() {
        return Ok(Found { users: vec![], limited, long });
    }
    let list = holders(&files).map_err(|code| std::io::Error::from_raw_os_error(code as i32).to_string())?;
    Ok(Found { users: list.iter().map(user).collect(), limited, long })
}
/// Ends one program, after checking again that it is still the same and may be ended.
fn end(user: &User) -> Result<(), String> {
    let access = PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
    let process = Process::open(user.pid, access).ok_or_else(|| std::io::Error::last_os_error().to_string())?;
    if user.keep.is_some() || process.started() != user.started || process.critical() {
        return Err("changed".into());
    }
    if unsafe { TerminateProcess(process.0, 1) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    if unsafe { WaitForSingleObject(process.0, 5000) } != WAIT_OBJECT_0 {
        return Err("running".into());
    }
    Ok(())
}
fn reason(error: &str, en: bool) -> String {
    match error {
        "gone" => tr(en, "Soubor ani složka už neexistuje.", "The file or folder no longer exists.").into(),
        "long" => tr(en, "Cesta k souboru je moc dlouhá, Windows ho takhle zkontrolovat neumí.", "The path of the file is too long for Windows to check it.").into(),
        "changed" => tr(en, "Program se mezitím změnil. Seznam je obnovený.", "The program changed in the meantime. The list is refreshed.").into(),
        "running" => tr(en, "Program ještě neskončil.", "The program has not ended yet.").into(),
        other => other.into(),
    }
}

enum News {
    Found(Result<Found, String>),
    Ended(Result<String, String>),
}
#[derive(Default)]
pub struct Panel {
    path: Option<PathBuf>,
    news: Option<Receiver<News>>,
    found: Option<Found>,
    /// The program that waits for a confirmation.
    ask: Option<u32>,
    message: String,
    failed: bool,
}
impl Panel {
    fn later(&mut self, ctx: &Context, work: impl FnOnce() -> News + Send + 'static) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
        self.news = Some(rx);
    }
    fn search(&mut self, ctx: &Context) {
        if let Some(path) = self.path.clone() {
            (self.found, self.ask) = (None, None);
            self.later(ctx, move || News::Found(find(&path)));
        }
    }
    fn choose(&mut self, ctx: &Context, path: PathBuf) {
        self.path = Some(path);
        self.message.clear();
        self.search(ctx);
    }
    fn receive(&mut self, ctx: &Context, en: bool) {
        let Some(Ok(news)) = self.news.as_ref().map(Receiver::try_recv) else { return };
        self.news = None;
        match news {
            News::Found(Ok(found)) => self.found = Some(found),
            News::Found(Err(e)) => (self.message, self.failed) = (reason(&e, en), true),
            News::Ended(result) => {
                self.failed = result.is_err();
                self.message = match result {
                    Ok(name) => format!("{} {name}", tr(en, "Ukončeno:", "Ended")),
                    Err(e) => reason(&e, en),
                };
                self.search(ctx);
            }
        }
    }
    fn users_ui(&mut self, ui: &mut Ui, en: bool) {
        let t = |a, b| tr(en, a, b);
        let Some(found) = &self.found else { return };
        if found.limited {
            controls::hint(
                ui,
                &format!(
                    "{} {LIMIT}. {}",
                    t("Složka je velká, zkontrolováno bylo nejvýš souborů:", "The folder is large, files checked at most:"),
                    t("Vyber menší složku nebo soubor.", "Choose a smaller folder or one file."),
                ),
            );
        }
        if found.long > 0 {
            let note = t("Soubory s moc dlouhou cestou zkontrolovat nejde:", "Files with a path too long to check:");
            controls::hint(ui, &format!("{note} {}", found.long));
        }
        if found.users.is_empty() {
            ui.colored_label(green(), t("Žádný program ho nepoužívá.", "No program is using it."));
            return;
        }
        let small = controls::compact(ui);
        let height = if small { 40. } else { 52. };
        let button = if small { 120. } else { 136. };
        let mut sure = None;
        for user in &found.users {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
            ui.painter().rect_filled(rect, 8, FIELD);
            let width = rect.width() - button - 28.;
            let name = controls::single_line(ui, &user.name, controls::font(if small { 13. } else { 14. }, true), TEXT, width);
            ui.painter().galley(pos2(rect.left() + 10., rect.top() + height * 0.3 - name.size().y / 2.), name, TEXT);
            let detail = format!("{}  ·  PID {}", user.exe, user.pid);
            let detail = controls::single_line(ui, detail.trim_start_matches([' ', '·']), controls::font(12., false), MUTED, width);
            ui.painter().galley(pos2(rect.left() + 10., rect.top() + height * 0.72 - detail.size().y / 2.), detail, MUTED);
            let side = Rect::from_min_size(pos2(rect.right() - button - 6., rect.center().y - 15.), vec2(button, 30.));
            if let Some(keep) = user.keep {
                let note = controls::single_line(ui, keep.text(en), controls::font(12., false), MUTED, button);
                ui.painter().galley(side.center() - note.size() / 2., note, MUTED);
                continue;
            }
            let asked = self.ask == Some(user.pid);
            if controls::choice(ui, side, t("Ukončit program", "End program"), asked).clicked() {
                self.ask = (!asked).then_some(user.pid);
            }
            if asked {
                ui.colored_label(RED, format!("{} {}? {}", t("Opravdu ukončit", "Really end"), user.name, t("Neuložená práce se ztratí.", "Unsaved work is lost.")));
                let width = ui.available_width();
                let row = ui.allocate_space(vec2(width, 32.)).1;
                let half = (width - 5.) / 2.;
                if controls::choice(ui, row.with_max_x(row.left() + half), t("Ano, ukončit", "Yes, end it"), false).clicked() {
                    sure = Some(user.clone());
                }
                if controls::choice(ui, row.with_min_x(row.right() - half), t("Zrušit", "Cancel"), false).clicked() {
                    self.ask = None;
                }
            }
        }
        if let Some(user) = sure {
            (self.ask, self.found) = (None, None);
            self.message.clear();
            self.later(ui.ctx(), move || News::Ended(end(&user).map(|()| user.name)));
        }
    }
    pub fn ui(&mut self, ui: &mut Ui, en: bool) {
        let t = |a, b| tr(en, a, b);
        let ctx = ui.ctx().clone();
        self.receive(&ctx, en);
        if let Some(path) = ui.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone())) {
            self.choose(&ctx, path);
        }
        let width = ui.available_width();
        let idle = self.news.is_none();
        let small = controls::compact(ui);
        ui.add_enabled_ui(idle, |ui| {
            let (file, folder) = if self.path.is_none() {
                let title = t("Vybrat nebo přetáhnout soubor", "Select or drop a file");
                let note = t("Uvidíš, které programy ho mají otevřený", "Shows which programs have it open");
                let file = crate::pieces::drop_zone(ui, if small { 74. } else { 166. }, title, note).clicked();
                let row = ui.allocate_space(vec2(width, 32.)).1;
                (file, controls::choice(ui, row, t("Vybrat složku", "Choose folder"), false).clicked())
            } else {
                let row = ui.allocate_space(vec2(width, 32.)).1;
                let half = (width - 5.) / 2.;
                let file = row.with_max_x(row.left() + half);
                let folder = row.with_min_x(row.right() - half);
                (
                    controls::choice(ui, file, t("Vybrat soubor", "Choose file"), false).clicked(),
                    controls::choice(ui, folder, t("Vybrat složku", "Choose folder"), false).clicked(),
                )
            };
            let picked = match (file, folder) {
                (true, _) => rfd::FileDialog::new().pick_file(),
                (_, true) => rfd::FileDialog::new().pick_folder(),
                _ => None,
            };
            if let Some(path) = picked {
                self.choose(&ctx, path);
            }
        });
        if self.path.is_none() {
            controls::hint(
                ui,
                t(
                    "Program, který má otevřenou jen samotnou složku, v seznamu není.",
                    "A program that only has the folder itself open is not listed.",
                ),
            );
        }
        if let Some(path) = self.path.clone() {
            let row = ui.allocate_space(vec2(width, 32.)).1;
            let again = row.with_min_x(row.right() - if controls::compact(ui) { 76. } else { 96. });
            let name = path.file_name().map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy());
            let line = controls::single_line(ui, &name, controls::font(14., true), TEXT, again.left() - row.left() - 8.);
            let resp = ui.interact(row.with_max_x(again.left() - 8.), ui.id().with("inuse-path"), Sense::hover());
            controls::tooltip(&resp, &path.to_string_lossy());
            ui.painter().galley(pos2(row.left(), row.center().y - line.size().y / 2.), line, TEXT);
            ui.add_enabled_ui(idle, |ui| {
                if controls::choice(ui, again, t("Obnovit", "Refresh"), false).clicked() {
                    self.message.clear();
                    self.search(&ctx);
                }
            });
        }
        if !self.message.is_empty() {
            ui.colored_label(if self.failed { RED } else { green() }, &self.message);
        }
        if self.news.is_some() {
            ui.colored_label(MUTED, t("Hledám…", "Looking…"));
        }
        self.users_ui(ui, en);
    }
}

#[cfg(test)]
impl Panel {
    /// Example programs for the preview, without a look at this PC.
    pub fn demo(&mut self) {
        let user = |pid, name: &str, exe: &str, keep| User { pid, started: 0, name: name.into(), exe: exe.into(), keep };
        *self = Self {
            path: Some(r"C:\Users\Example\Documents\Report.docx".into()),
            found: Some(Found {
                users: vec![
                    user(4120, "Editor", "editor.exe", None),
                    user(988, "A program with a very long name that does not fit next to the button", "long.exe", None),
                    user(1204, "Windows Explorer", "explorer.exe", Some(Keep::System)),
                    user(77, "Service tool", "tool.exe", Some(Keep::Rights)),
                ],
                limited: false,
                long: 0,
            }),
            ask: Some(4120),
            ..Default::default()
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Stdio};
    #[test]
    fn a_file_held_by_this_process_is_found() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("deep")).unwrap();
        let path = dir.path().join("deep").join("held.txt");
        let held = fs::File::create(&path).unwrap();
        // The file itself and its folder give the same program.
        for target in [path.as_path(), dir.path()] {
            let found = find(target).unwrap();
            let own = found.users.iter().find(|u| u.pid == std::process::id()).expect("not listed");
            // QUANT is never offered to be ended.
            assert_eq!(own.keep, Some(Keep::Quant));
            assert!(!found.limited);
            assert!(end(own).is_err());
        }
        drop(held);
        assert!(find(&path).unwrap().users.is_empty());
        assert_eq!(find(&dir.path().join("none")).unwrap_err(), "gone");
    }
    #[test]
    fn one_long_path_does_not_stop_the_folder_search() {
        let dir = tempfile::tempdir().unwrap();
        let near = dir.path().join("held.txt");
        let far = dir.path().join("l".repeat(150)).join("m".repeat(150));
        fs::create_dir(far.parent().unwrap()).unwrap();
        fs::write(&far, "x").unwrap();
        let _held = fs::File::create(&near).unwrap();
        let found = find(dir.path()).unwrap();
        assert!(found.users.iter().any(|u| u.pid == std::process::id()));
        assert_eq!(find(&far).unwrap_err(), "long");
    }
    #[test]
    fn a_program_of_the_test_can_be_ended() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log.txt");
        let log = fs::File::create(&path).unwrap();
        // Only pings this PC and writes into the file that it was given.
        let mut child = quant::engine::hidden(std::process::Command::new("ping"))
            .args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::from(log))
            .spawn()
            .unwrap();
        let found = (0..50).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(100));
            find(&path).unwrap().users.into_iter().find(|u| u.pid == child.id())
        });
        let result = found.as_ref().map(|user| {
            // A stale entry does not end the process that has the number now.
            let stale = User { started: user.started + 1, ..user.clone() };
            (user.keep, end(&stale), end(user))
        });
        let _ = child.kill();
        let _ = child.wait();
        let (keep, stale, ended) = result.expect("ping was not listed");
        assert_eq!(keep, None);
        assert_eq!(stale, Err("changed".into()));
        assert_eq!(ended, Ok(()));
    }
    #[test]
    fn large_folders_are_cut_at_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        for name in ["a", "b", "sub/c", "sub/d"] {
            fs::write(dir.path().join(name), "").unwrap();
        }
        let (all, limited) = files(dir.path(), 4);
        assert!(all.len() == 4 && !limited);
        let (some, limited) = files(dir.path(), 2);
        // The nearest files come first.
        assert!(limited && some.iter().all(|f| f.parent() == Some(dir.path())), "{some:?}");
    }
    #[test]
    fn system_programs_are_never_offered() {
        let app = Path::new(r"C:\Apps\app.exe");
        assert_eq!(kept(1000, RmMainWindow, 1, Some(app)), None);
        assert_eq!(kept(std::process::id(), RmConsole, 1, Some(app)), Some(Keep::Quant));
        assert_eq!(kept(1000, RmConsole, 1, std::env::current_exe().ok().as_deref()), Some(Keep::Quant));
        for kind in [RmCritical, RmService, RmExplorer] {
            assert_eq!(kept(1000, kind, 1, Some(app)), Some(Keep::System));
        }
        assert_eq!(kept(4, RmUnknownApp, 1, None), Some(Keep::System));
        assert_eq!(kept(1000, RmUnknownApp, 0, Some(app)), Some(Keep::System));
        let lsass = Path::new(r"C:\Windows\System32\LSASS.exe");
        assert_eq!(kept(1000, RmUnknownApp, 1, Some(lsass)), Some(Keep::System));
    }
}

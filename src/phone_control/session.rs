//! One running scrcpy window: its options, its end and why it ended.
use super::adb::{Adb, valid_serial};
use crate::{
    layout::tr,
    process_group::{Proc, Stop, log_file, tail},
};
use quant::engine::{Result, err};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE},
};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    /// Index of the three presets: saving, balanced, sharp.
    pub quality: usize,
    pub sound: bool,
    pub screen_off: bool,
    pub stay_awake: bool,
    pub on_top: bool,
    pub view_only: bool,
    pub record: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self { quality: 1, sound: true, screen_off: false, stay_awake: true, on_top: false, view_only: false, record: false }
    }
}
/// The arguments of scrcpy. Every value is joined to its name, so none of them
/// can be read as another option.
pub fn arguments(serial: &str, title: &str, options: &Options, record: Option<&Path>) -> Vec<OsString> {
    let quality: &[&str] = match options.quality {
        0 => &["--max-size=1024", "--max-fps=30", "--video-bit-rate=4M"],
        1 => &["--max-size=1600", "--max-fps=60", "--video-bit-rate=8M"],
        _ => &["--max-fps=60", "--video-bit-rate=16M"],
    };
    let mut args = vec![OsString::from(format!("--serial={serial}")), format!("--window-title={title}").into()];
    args.extend(quality.iter().map(Into::into));
    let flags = [
        (!options.sound, "--no-audio"),
        (options.on_top, "--always-on-top"),
        (options.view_only, "--no-control"),
        // Both need control over the phone.
        (options.screen_off && !options.view_only, "--turn-screen-off"),
        (options.stay_awake && !options.view_only, "--stay-awake"),
    ];
    args.extend(flags.into_iter().filter(|f| f.0).map(|f| f.1.into()));
    if let Some(path) = record {
        let mut arg = OsString::from("--record=");
        arg.push(path);
        args.push(arg);
    }
    args
}
/// Why a window closed.
#[derive(Debug, PartialEq)]
pub enum End {
    Closed,
    Disconnected,
    Failed(String),
}
impl End {
    pub fn text(&self, en: bool) -> Option<String> {
        match self {
            End::Closed => None,
            End::Disconnected => Some(tr(en, "Telefon se odpojil.", "The phone was disconnected.").into()),
            End::Failed(why) => Some(format!("{} {why}", tr(en, "Ovládání se nepodařilo spustit.", "Phone control stopped with an error."))),
        }
    }
}
/// The lines of the log which say what went wrong.
fn reason(log: &str) -> String {
    let errors: Vec<_> = log.lines().filter_map(|l| l.split_once("ERROR: ").map(|e| e.1.trim())).collect();
    match errors.first() {
        Some(first) => (*first).to_owned(),
        None => log.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default().trim().to_owned(),
    }
}
pub struct Session {
    stop: Stop,
    child: Proc,
    log: tempfile::TempPath,
    /// The video file, when this window is recorded.
    pub record: Option<PathBuf>,
    /// Set when the user asked to stop: the window is killed after this moment.
    kill_at: Option<Instant>,
}
impl Session {
    /// `extra` are arguments of tests, such as no window.
    pub fn start(adb: &Adb, serial: &str, title: &str, options: &Options, record: Option<PathBuf>, extra: &[&str]) -> Result<Self> {
        if !valid_serial(serial) {
            return Err("Invalid serial".into());
        }
        if let Some(folder) = record.as_deref().and_then(Path::parent) {
            std::fs::create_dir_all(folder).map_err(err)?;
        }
        let stop = Stop::new()?;
        let log = tempfile::Builder::new().prefix("quant-scrcpy-").suffix(".log").tempfile().map_err(err)?.into_temp_path();
        let out = log_file(&log)?;
        let mut cmd = adb.program("scrcpy.exe");
        cmd.args(arguments(serial, title, options, record.as_deref())).args(extra);
        cmd.stdout(out.try_clone().map_err(err)?).stderr(out);
        let child = stop.spawn(cmd)?;
        Ok(Self { stop, child, log, record, kill_at: None })
    }
    /// Asks the window to close, so a recording is finished properly.
    pub fn close(&mut self) {
        if self.kill_at.is_none() {
            close_windows(self.child.0.id());
            self.kill_at = Some(Instant::now() + Duration::from_secs(4));
        }
    }
    pub fn closing(&self) -> bool {
        self.kill_at.is_some()
    }
    /// None while it runs.
    pub fn ended(&mut self) -> Option<End> {
        let Ok(status) = self.child.0.try_wait() else { return Some(End::Closed) };
        let Some(status) = status else {
            match self.kill_at {
                Some(at) if Instant::now() > at => self.stop.cancel(),
                // Stopped right after the start, the window was not there yet.
                Some(_) => close_windows(self.child.0.id()),
                // scrcpy can stay after giving up, for example while it records.
                None if tail(&self.log, 4000).contains("ERROR: Server connection failed") => self.stop.cancel(),
                None => {}
            }
            return None;
        };
        Some(match status.code() {
            _ if self.closing() => End::Closed,
            Some(0) => End::Closed,
            // The code of scrcpy for a device that went away.
            Some(2) => End::Disconnected,
            _ => End::Failed(reason(&tail(&self.log, 4000))),
        })
    }
}
/// Sends "close" to every window of a program, as its close button does.
fn close_windows(process: u32) {
    unsafe extern "system" fn close(window: HWND, process: LPARAM) -> i32 {
        let mut owner = 0;
        unsafe {
            GetWindowThreadProcessId(window, &mut owner);
            if owner == process as u32 {
                PostMessageW(window, WM_CLOSE, 0, 0);
            }
        }
        1
    }
    unsafe { EnumWindows(Some(close), process as LPARAM) };
}

#[test]
fn options_become_arguments_of_scrcpy() {
    let text = |o: &Options| arguments("abc", "QUANT", o, None).iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>();
    let usual = text(&Options::default());
    assert_eq!(usual, ["--serial=abc", "--window-title=QUANT", "--max-size=1600", "--max-fps=60", "--video-bit-rate=8M", "--stay-awake"]);
    let all = Options { quality: 0, sound: false, screen_off: true, stay_awake: true, on_top: true, view_only: true, record: true };
    // Watching only never changes the phone.
    assert_eq!(text(&all)[2..], ["--max-size=1024", "--max-fps=30", "--video-bit-rate=4M", "--no-audio", "--always-on-top", "--no-control"]);
    let record = arguments("abc", "QUANT", &Options { quality: 2, ..Default::default() }, Some(Path::new(r"C:\a b\x.mkv")));
    assert_eq!(record.last().unwrap(), r"--record=C:\a b\x.mkv");
}
#[test]
fn the_first_error_of_the_log_is_the_reason() {
    assert_eq!(reason("INFO: x\r\nERROR: Could not find any ADB device\r\nERROR: Server connection failed\r\n"), "Could not find any ADB device");
    assert_eq!(reason("first\nlast line\n\n"), "last line");
    assert_eq!(reason(""), "");
}

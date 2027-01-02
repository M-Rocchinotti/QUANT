//! One copy of QUANT with administrator rights does everything that needs them, so
//! Windows asks only once. It takes a fixed list of steps as arguments and reports
//! back over a local connection. It ends after the running step when QUANT is gone.
use super::{Action, Outcome, tr};
use std::{
    io::{BufRead, BufReader, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE, HWND, WAIT_TIMEOUT},
    System::Threading::WaitForSingleObject,
    UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
    UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
};

/// First argument of the copy, followed by the port and the steps.
pub const ARGUMENT: &str = "--setup-helper";

/// What the copy says about a step: its number, then a letter and for an error the text.
fn write(number: usize, outcome: Option<&Outcome>) -> String {
    let result = match outcome {
        None => "start".into(),
        Some(Outcome::Done) => "done".into(),
        Some(Outcome::Already) => "already".into(),
        Some(Outcome::Restart) => "restart".into(),
        Some(Outcome::Failed(e)) => format!("failed {}", e.replace(['\r', '\n'], " ")),
    };
    format!("{number} {result}\n")
}
fn read(line: &str) -> Option<(usize, Option<Outcome>)> {
    let (number, result) = line.trim_end().split_once(' ')?;
    let outcome = match result.split_once(' ').unwrap_or((result, "")) {
        ("start", _) => None,
        ("done", _) => Some(Outcome::Done),
        ("already", _) => Some(Outcome::Already),
        ("restart", _) => Some(Outcome::Restart),
        ("failed", e) => Some(Outcome::Failed(e.into())),
        _ => return None,
    };
    Some((number.parse().ok()?, outcome))
}
/// The window of QUANT when the user is in it. Windows shows its question in front
/// of this window. Without one the question can stay a blinking button in the taskbar.
pub fn window() -> HWND {
    let mut owner = 0;
    unsafe {
        let window = GetForegroundWindow();
        GetWindowThreadProcessId(window, &mut owner);
        if owner == std::process::id() { window } else { std::ptr::null_mut() }
    }
}
struct Process(HANDLE);
impl Process {
    /// Windows asks the user first.
    fn start(args: &str, en: bool) -> Result<Self, String> {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let (verb, file, args) = (wide("runas"), wide(&exe.to_string_lossy()), wide(args));
        unsafe {
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
            info.hwnd = window();
            (info.lpVerb, info.lpFile, info.lpParameters) = (verb.as_ptr(), file.as_ptr(), args.as_ptr());
            if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
                let error = std::io::Error::last_os_error();
                return Err(if error.raw_os_error() == Some(ERROR_CANCELLED as i32) {
                    tr(en, "Bez práv správce to nejde.", "This needs administrator rights.").into()
                } else {
                    error.to_string()
                });
            }
            Ok(Self(info.hProcess))
        }
    }
    fn running(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_TIMEOUT }
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}
/// Starts the copy and passes on what it says. Dropping the connection ends it.
pub fn run(codes: &[String], stop: &AtomicBool, en: bool, told: impl FnMut(usize, Option<Outcome>)) -> Result<(), String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let process = Process::start(&format!("{ARGUMENT} {port} {}", codes.join(" ")), en)?;
    follow(&listener, || process.running(), stop, told)
}
fn follow(listener: &TcpListener, running: impl Fn() -> bool, stop: &AtomicBool, mut told: impl FnMut(usize, Option<Outcome>)) -> Result<(), String> {
    let fail = |e: std::io::Error| e.to_string();
    listener.set_nonblocking(true).map_err(fail)?;
    let begun = Instant::now();
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(_) if running() && begun.elapsed() < Duration::from_secs(20) => thread::sleep(Duration::from_millis(30)),
            Err(e) => return Err(fail(e)),
        }
    };
    stream.set_nonblocking(false).map_err(fail)?;
    stream.set_read_timeout(Some(Duration::from_millis(200))).map_err(fail)?;
    let mut other = stream.try_clone().map_err(fail)?;
    let (mut reader, mut line) = (BufReader::new(stream), String::new());
    let mut asked = false;
    loop {
        if stop.load(SeqCst) && !asked {
            asked = true;
            let _ = other.write_all(b"stop\n");
        }
        // A timeout in the middle of a line keeps what has arrived.
        match reader.read_line(&mut line) {
            Ok(0) => return Ok(()),
            Ok(_) => {
                if let Some((number, outcome)) = read(&line) {
                    told(number, outcome);
                }
                line.clear();
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => return Err(fail(e)),
        }
    }
}
/// The copy itself. Only steps that QUANT knows are possible.
pub fn command() -> i32 {
    let mut args = std::env::args().skip(2);
    let Some(port) = args.next().and_then(|p| p.parse::<u16>().ok()) else { return 2 };
    let Some(actions) = args.map(|code| Action::parse(&code)).collect::<Option<Vec<_>>>() else { return 2 };
    if work(port, &actions).is_some() { 0 } else { 3 }
}
fn work(port: u16, actions: &[Action]) -> Option<()> {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).ok()?;
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let (mut input, ended) = (stream.try_clone().ok()?, stop.clone());
    // Any word, and also the end of QUANT, means to stop.
    thread::spawn(move || {
        let _ = std::io::Read::read(&mut input, &mut [0; 8]);
        ended.store(true, SeqCst);
    });
    for (i, action) in actions.iter().enumerate() {
        if stop.load(SeqCst) {
            break;
        }
        stream.write_all(write(i, None).as_bytes()).ok()?;
        let outcome = action.perform();
        stream.write_all(write(i, Some(&outcome)).as_bytes()).ok()?;
    }
    let _ = stream.shutdown(std::net::Shutdown::Both);
    Some(())
}

#[test]
fn reports_survive_the_way_back() {
    for outcome in [None, Some(Outcome::Done), Some(Outcome::Already), Some(Outcome::Restart), Some(Outcome::Failed("No disk space (0x1)".into()))] {
        assert_eq!(read(&write(12, outcome.as_ref())), Some((12, outcome)));
    }
    assert_eq!(read(&write(1, Some(&Outcome::Failed("a\r\nb".into())))), Some((1, Some(Outcome::Failed("a  b".into())))));
    assert_eq!(read("x done"), None);
    assert_eq!(read("1 dance"), None);
}
/// Both ends of the connection, here without administrator rights.
#[test]
fn steps_are_reported_and_can_be_stopped() {
    let wait = |ms| Action::Wait(ms);
    for stopped in [false, true] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let copy = thread::spawn(move || work(port, &[wait(400), wait(10), wait(10)]));
        let (stop, mut seen) = (AtomicBool::new(false), vec![]);
        follow(&listener, || true, &stop, |i, outcome| {
            stop.store(stopped, SeqCst);
            seen.push((i, outcome));
        }).unwrap();
        copy.join().unwrap();
        // The running step always ends properly.
        let all = [(0, None), (0, Some(Outcome::Done)), (1, None), (1, Some(Outcome::Done)), (2, None), (2, Some(Outcome::Done))];
        assert_eq!(seen, all[..if stopped { 2 } else { 6 }]);
    }
}

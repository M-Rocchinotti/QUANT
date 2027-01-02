//! The page without a phone.
use super::*;

#[test]
fn remembered_addresses_are_short_and_new_first() {
    let mut s = Settings::default();
    for a in ["1.1.1.1:1", "2.2.2.2:2", "3.3.3.3:3", "4.4.4.4:4", "5.5.5.5:5", "6.6.6.6:6", "3.3.3.3:3"] {
        s.remember(a.into());
    }
    assert_eq!(s.addresses, ["3.3.3.3:3", "6.6.6.6:6", "5.5.5.5:5", "4.4.4.4:4", "2.2.2.2:2"]);
    // A file with another shape of the options keeps the rest.
    let old: Settings = serde_json::from_str(r#"{"addresses":["1.2.3.4:5555"]}"#).unwrap();
    assert!(old.options == Options::default() && old.addresses.len() == 1);
}

/// A fresh copy from the release archive in `QUANT_PHONE_DIR` and a server on a
/// port of the tests. `QUANT_PHONE_ZIP` is the archive, `QUANT_PHONE_ADDRESS` a
/// phone or virtual phone reached over the network.
fn real() -> (Arc<Hub>, String) {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name}"));
    let folder = PathBuf::from(var("QUANT_PHONE_DIR")).join(adb::FOLDER);
    if !adb::installed(&folder) {
        let url = format!("file:///{}", var("QUANT_PHONE_ZIP").replace('\\', "/"));
        let source = crate::download::Source { url: &url, ..adb::RELEASE };
        crate::download::install(&Stop::new().unwrap(), &source, &folder, &AtomicU64::new(0), true).unwrap();
    }
    assert!(adb::installed(&folder));
    let hub = Hub::new(Adb { folder, port: 47038 }).unwrap();
    let address = var("QUANT_PHONE_ADDRESS");
    let answer = connect(&hub, &address, true);
    assert!(answer.said.is_ok(), "{:?}", answer.said);
    (hub, address)
}
fn wait(session: &mut Session, seconds: u64) -> Option<session::End> {
    let until = Instant::now() + Duration::from_secs(seconds);
    loop {
        if let Some(end) = session.ended() {
            return Some(end);
        }
        if Instant::now() > until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
fn record(hub: &Hub, serial: &str, file: &Path, extra: &[&str]) -> Session {
    let options = Options { quality: 0, sound: false, stay_awake: false, record: true, ..Default::default() };
    Session::start(&hub.adb, serial, "QUANT test", &options, Some(file.into()), extra).unwrap()
}
/// The window of a session appears once the phone has sent its first picture.
fn shown_window() {
    let title: Vec<u16> = "QUANT test\0".encode_utf16().collect();
    let until = Instant::now() + Duration::from_secs(30);
    while unsafe { windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW(std::ptr::null(), title.as_ptr()) }.is_null() {
        assert!(Instant::now() < until, "no window");
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_secs(2));
}
fn size(file: &Path) -> u64 {
    std::fs::metadata(file).map_or(0, |m| m.len())
}
#[test]
#[ignore = "Needs the release archive and a phone"]
fn a_real_phone_shows_stops_and_vanishes() {
    let (hub, address) = real();
    let found = hub.look();
    println!("{:?} {:?}", found.devices, found.error);
    let phone = found.devices.iter().find(|d| d.serial == address).unwrap();
    assert!(phone.state == State::Ready && phone.wifi);
    let out = PathBuf::from(std::env::var("QUANT_PHONE_DIR").unwrap()).join("out č");
    let _ = std::fs::remove_dir_all(&out);

    // Two windows at once, without a window and with one.
    let files = [out.join("a.mkv"), out.join("b.mkv")];
    let mut hidden = record(&hub, &address, &files[0], &["--no-window"]);
    // Two servers started on one phone at the same moment disturb each other.
    assert_eq!(wait(&mut hidden, 4), None);
    let mut shown = record(&hub, &address, &files[1], &[]);
    shown_window();
    assert_eq!(wait(&mut hidden, 1), None);
    assert_eq!(wait(&mut shown, 1), None);
    // Closing the window ends scrcpy by itself, long before it would be killed.
    let asked = Instant::now();
    shown.close();
    assert_eq!(wait(&mut shown, 8), Some(session::End::Closed));
    println!("window closed in {:?}", asked.elapsed());
    assert!(asked.elapsed() < Duration::from_millis(3500));
    // Without a window it is killed after the grace time.
    hidden.close();
    assert_eq!(wait(&mut hidden, 8), Some(session::End::Closed));
    // A killed recording is lost, a closed window has its video.
    println!("killed: {} bytes, closed: {} bytes", size(&files[0]), size(&files[1]));
    assert!(size(&files[1]) > 1000);

    // QUANT closing ends the windows and finishes their videos.
    let last = out.join("e.mkv");
    let mut panel = Panel::default();
    panel.sessions.insert(address.clone(), record(&hub, &address, &last, &[]));
    shown_window();
    panel.stop();
    println!("closed by QUANT: {} bytes", size(&last));
    assert!(panel.sessions.is_empty() && size(&last) > 1000);

    // The phone goes away while it runs.
    let mut gone = record(&hub, &address, &out.join("c.mkv"), &["--no-window"]);
    assert_eq!(wait(&mut gone, 4), None);
    hub.adb(&["disconnect", &address], None).unwrap();
    let end = wait(&mut gone, 15);
    println!("after disconnect: {end:?}");
    assert_eq!(end, Some(session::End::Disconnected));

    // A phone that is not there ends with the words of scrcpy.
    let mut missing = record(&hub, "not-there", &out.join("d.mkv"), &["--no-window"]);
    let end = wait(&mut missing, 15);
    println!("missing phone: {end:?}");
    assert!(matches!(end, Some(session::End::Failed(ref why)) if !why.is_empty()));
    hub.end();
    assert!(!hub.serving());
    // Nothing holds the programs any more, so they can be removed.
    let folder = hub.adb.folder.clone();
    std::thread::sleep(Duration::from_millis(500));
    std::fs::remove_dir_all(&folder).unwrap();
}
/// Run as a child of the test below, which kills it.
#[test]
#[ignore = "Part of nothing_stays_after_a_kill"]
fn holds_a_session() {
    if std::env::var_os("QUANT_PHONE_HOLD").is_none() {
        return;
    }
    let (hub, address) = real();
    let out = PathBuf::from(std::env::var("QUANT_PHONE_DIR").unwrap()).join("held.mkv");
    let _ = std::fs::remove_file(&out);
    let _session = record(&hub, &address, &out, &["--no-window"]);
    std::thread::sleep(Duration::from_secs(60));
}
#[test]
#[ignore = "Needs the release archive and a phone"]
fn nothing_stays_after_a_kill() {
    let folder = PathBuf::from(std::env::var("QUANT_PHONE_DIR").unwrap()).join(adb::FOLDER);
    // Programs of this copy only, never one of anybody else.
    let running = || {
        let script = format!("Get-Process scrcpy,adb -ErrorAction SilentlyContinue | Where-Object {{ $_.Path -like '{}\\*' }} | ForEach-Object {{ $_.ProcessName }}", folder.display());
        let out = std::process::Command::new("powershell").args(["-NoProfile", "-Command", &script]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).split_whitespace().map(str::to_owned).collect::<Vec<_>>()
    };
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "phone_control::tests::holds_a_session"])
        .env("QUANT_PHONE_HOLD", "1")
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(8));
    let before = running();
    println!("while it runs: {before:?}");
    assert!(before.iter().any(|p| p == "scrcpy") && before.iter().any(|p| p == "adb"));
    child.kill().unwrap();
    child.wait().unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let after = running();
    println!("after the kill: {after:?}");
    assert!(after.is_empty());
}

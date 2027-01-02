//! The scrcpy release, its adb run by full path on a server of QUANT's own, and
//! what adb says.
use crate::{
    download::Source,
    process_group::{Stop, command},
};
use quant::engine::{Result, err};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddrV4},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub const RELEASE: Source = Source {
    name: "scrcpy",
    url: "https://github.com/Genymobile/scrcpy/releases/download/v5.2/scrcpy-win64-v5.2.zip",
    size: 11_573_683,
    sha256: "f5f70ed1f7fa09577f1b6d79743623bfd52f325c5e4d3c37eec6771d8234e0fa",
    // Without the folder of the archive around the files.
    take: &["--strip-components=1"],
    complete: installed,
};
pub const FOLDER: &str = "scrcpy-5.2";
/// Android Studio and other tools use 5037, which stays theirs.
pub const PORT: u16 = 47037;

pub fn installed(folder: &Path) -> bool {
    ["scrcpy.exe", "adb.exe", "scrcpy-server"].iter().all(|name| folder.join(name).is_file())
}

/// Where the programs are and which server they talk to.
#[derive(Clone)]
pub struct Adb {
    pub folder: PathBuf,
    pub port: u16,
}
impl Adb {
    /// A program of the folder, which talks to our own server only.
    pub fn program(&self, name: &str) -> Command {
        let mut cmd = command(&self.folder.join(name));
        cmd.env("ANDROID_ADB_SERVER_PORT", self.port.to_string())
            .env("ADB", self.folder.join("adb.exe"))
            .env_remove("ADB_SERVER_SOCKET")
            .env_remove("ANDROID_SERIAL")
            .env_remove("SCRCPY_SERVER_PATH");
        cmd
    }
    /// One adb command and everything it printed. `input` is typed to it, so a
    /// secret stays out of the command line.
    pub fn run(&self, stop: &Stop, args: &[&str], input: Option<&str>) -> Result<String> {
        let mut cmd = self.program("adb.exe");
        cmd.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = stop.spawn(cmd)?;
        if let Some(mut pipe) = child.0.stdin.take() {
            let _ = pipe.write_all(input.unwrap_or_default().as_bytes());
        }
        let read = |mut pipe: Box<dyn Read + Send>| {
            std::thread::spawn(move || {
                let mut text = Vec::new();
                let _ = pipe.read_to_end(&mut text);
                String::from_utf8_lossy(&text).into_owned()
            })
        };
        let out = read(Box::new(child.0.stdout.take().ok_or("adb")?));
        let errors = read(Box::new(child.0.stderr.take().ok_or("adb")?));
        // A phone that stopped answering must not hold a thread forever.
        let until = Instant::now() + Duration::from_secs(20);
        while child.0.try_wait().map_err(err)?.is_none() {
            if Instant::now() > until {
                return Err("adb timed out".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(format!("{}{}", out.join().unwrap_or_default(), errors.join().unwrap_or_default()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Ready,
    /// The phone asks its owner to allow this PC.
    Unauthorized,
    Offline,
    /// Starting, in recovery or in another state without a screen to show.
    Busy,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub serial: String,
    pub state: State,
    /// Model name, or the serial when the phone does not tell.
    pub name: String,
    /// Connected over the network.
    pub wifi: bool,
}
/// A serial comes from the device. It must never read as an option.
pub fn valid_serial(serial: &str) -> bool {
    !serial.is_empty() && serial.len() <= 200 && !serial.starts_with('-') && !serial.chars().any(char::is_control)
}
/// The lines of `adb devices -l`. A serial found over mDNS may contain spaces,
/// so it ends where the state begins.
pub fn devices(output: &str) -> Vec<Device> {
    let list = output.lines().skip_while(|line| !line.starts_with("List of devices")).skip(1);
    list.filter_map(|line| {
        let states = [" device", " unauthorized", " offline", " authorizing", " connecting", " recovery", " sideload", " rescue", " bootloader", " host", " no permissions"];
        let (at, state) = states
            .iter()
            .filter_map(|word| {
                let at = line.match_indices(word).find(|(at, _)| line[at + word.len()..].chars().next().is_none_or(char::is_whitespace))?.0;
                Some((at, *word))
            })
            .min_by_key(|(at, _)| *at)?;
        let serial = line[..at].trim_end();
        if !valid_serial(serial) {
            return None;
        }
        let model = line[at..].split_whitespace().find_map(|part| part.strip_prefix("model:"));
        Some(Device {
            serial: serial.to_owned(),
            state: match state.trim() {
                "device" => State::Ready,
                "unauthorized" => State::Unauthorized,
                "offline" => State::Offline,
                _ => State::Busy,
            },
            name: model.map_or_else(|| serial.to_owned(), |m| m.replace('_', " ")),
            wifi: serial.parse::<SocketAddrV4>().is_ok() || serial.contains("._adb-tls-"),
        })
    })
    .collect()
}
/// A typed address. The port may be left out when there is a usual one.
pub fn address(text: &str, port: Option<u16>) -> Option<SocketAddrV4> {
    let text = text.trim();
    let address = text.parse().ok().or_else(|| Some(SocketAddrV4::new(text.parse().ok()?, port?)))?;
    (address.port() != 0 && !address.ip().is_unspecified()).then_some(address)
}
/// The six digits the phone shows for pairing.
pub fn code(text: &str) -> Option<String> {
    let digits: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
}
/// True when `adb connect` reached the phone. It exits with success either way.
pub fn connected(output: &str) -> bool {
    output.lines().any(|line| line.starts_with("connected to ") || line.starts_with("already connected to "))
}
/// The address of the phone in its network, from `ip -f inet addr show wlan0`.
pub fn wlan_ip(output: &str) -> Option<Ipv4Addr> {
    let mut words = output.split_whitespace();
    words.find(|word| *word == "inet")?;
    let ip: Ipv4Addr = words.next()?.split('/').next()?.parse().ok()?;
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

#[test]
fn the_list_of_phones_is_read() {
    let text = "* daemon started successfully\r\nList of devices attached\r\n\
        emulator-5580          device product:sdk model:sdk_gphone64_x86_64 device:emu transport_id:1\r\n\
        R58M12ABC              unauthorized usb:1-2 transport_id:2\r\n\
        192.168.1.20:5555      offline transport_id:3\r\n\
        adb-R58M-x (2)._adb-tls-connect._tcp device model:Pixel_8 transport_id:4\r\n\
        -e                     device\r\n\
        0123                   recovery\r\n\r\n";
    let found = devices(text);
    let short: Vec<_> = found.iter().map(|d| (d.serial.as_str(), d.state, d.name.as_str(), d.wifi)).collect();
    assert_eq!(short, [
        ("emulator-5580", State::Ready, "sdk gphone64 x86 64", false),
        ("R58M12ABC", State::Unauthorized, "R58M12ABC", false),
        ("192.168.1.20:5555", State::Offline, "192.168.1.20:5555", true),
        ("adb-R58M-x (2)._adb-tls-connect._tcp", State::Ready, "Pixel 8", true),
        ("0123", State::Busy, "0123", false),
    ]);
    assert!(devices("adb: error").is_empty());
}
#[test]
fn only_real_addresses_codes_and_serials_pass() {
    assert_eq!(address(" 192.168.1.20 ", Some(5555)).unwrap().to_string(), "192.168.1.20:5555");
    assert_eq!(address("10.0.0.2:37099", None).unwrap().port(), 37099);
    for bad in ["", "192.168.1.20", "phone:5555", "-s:1", "1.2.3.4:0", "0.0.0.0:5555", "1.2.3.4:70000", "1.2.3.4:5555 x"] {
        assert!(address(bad, None).is_none(), "{bad}");
    }
    assert_eq!(code("123 456").unwrap(), "123456");
    assert!(["12345", "1234567", "12345a", "-12345", ""].iter().all(|bad| code(bad).is_none()));
    assert!(!valid_serial("-d") && !valid_serial("a\nb") && !valid_serial("") && valid_serial("emulator-5580"));
}
#[test]
fn answers_of_adb_are_read() {
    assert!(connected("connected to 1.2.3.4:5555\r\n") && connected("already connected to 1.2.3.4:5555"));
    assert!(!connected("failed to connect to 1.2.3.4:5555") && !connected("cannot connect to 1.2.3.4:5555: refused"));
    let ip = "30: wlan0: <UP> mtu 1500\n    inet 192.168.1.20/24 brd 192.168.1.255 scope global wlan0\n";
    assert_eq!(wlan_ip(ip), Some(Ipv4Addr::new(192, 168, 1, 20)));
    assert_eq!(wlan_ip("Device \"wlan0\" does not exist."), None);
}

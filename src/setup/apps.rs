//! The programs of the setup page, its ready-made choices, and winget, the package
//! manager of Windows that downloads and installs them.
use std::{
    collections::HashSet,
    io::Read,
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::Graphics::Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW};

/// A slow connection may need long for a big program.
const LIMIT: Duration = Duration::from_secs(45 * 60);

pub struct App {
    pub key: &'static str,
    pub name: &'static str,
    /// Package in winget. Packages of the Microsoft Store have no dot.
    pub package: &'static str,
    /// Installs for all users, so it needs administrator rights.
    pub admin: bool,
}
const fn app(key: &'static str, name: &'static str, package: &'static str, admin: bool) -> App {
    App { key, name, package, admin }
}
pub struct Group {
    pub cs: &'static str,
    pub en: &'static str,
    pub apps: &'static [App],
}
pub static GROUPS: [Group; 7] = [
    Group { cs: "Hry", en: "Games", apps: &[
        app("steam", "Steam", "Valve.Steam", true),
        app("epic", "Epic Games Store", "XP99VR1BPSBQJ2", false),
        app("ea", "EA app", "ElectronicArts.EADesktop", true),
        app("ubisoft", "Ubisoft Connect", "Ubisoft.Connect", true),
        app("gog", "GOG GALAXY", "GOG.Galaxy", true),
        app("minecraft", "Minecraft Launcher", "Mojang.MinecraftLauncher", true),
    ] },
    Group { cs: "Součásti, které hry potřebují", en: "Parts that games need", apps: &[
        app("vc64", "Visual C++ x64", "Microsoft.VCRedist.2015+.x64", true),
        app("vc86", "Visual C++ x86", "Microsoft.VCRedist.2015+.x86", true),
        app("directx", "DirectX 9–11", "Microsoft.DirectX", true),
        app("dotnet", ".NET Desktop 8", "Microsoft.DotNet.DesktopRuntime.8", true),
    ] },
    Group { cs: "Chat", en: "Chat", apps: &[
        app("discord", "Discord", "Discord.Discord", false),
        app("whatsapp", "WhatsApp", "9NKSQGP7F2NH", false),
        app("telegram", "Telegram", "Telegram.TelegramDesktop", false),
        app("teams", "Microsoft Teams", "Microsoft.Teams", false),
        app("zoom", "Zoom", "Zoom.Zoom", true),
    ] },
    Group { cs: "Web a média", en: "Web & media", apps: &[
        app("firefox", "Firefox", "Mozilla.Firefox", true),
        app("chrome", "Chrome", "Google.Chrome", true),
        app("brave", "Brave", "Brave.Brave", false),
        app("vlc", "VLC", "VideoLAN.VLC", true),
        app("spotify", "Spotify", "Spotify.Spotify", false),
    ] },
    Group { cs: "Nástroje a kancelář", en: "Utilities & office", apps: &[
        app("7zip", "7-Zip", "7zip.7zip", true),
        app("everything", "Everything", "voidtools.Everything", true),
        app("afterburner", "MSI Afterburner", "Guru3D.Afterburner", true),
        app("hwinfo", "HWiNFO", "REALiX.HWiNFO", true),
        app("bitwarden", "Bitwarden", "Bitwarden.Bitwarden", false),
        app("libreoffice", "LibreOffice", "TheDocumentFoundation.LibreOffice", true),
        app("thunderbird", "Thunderbird", "Mozilla.Thunderbird", true),
        app("reader", "Acrobat Reader", "Adobe.Acrobat.Reader.64-bit", true),
    ] },
    Group { cs: "Video, zvuk a grafika", en: "Video, audio & graphics", apps: &[
        app("obs", "OBS Studio", "OBSProject.OBSStudio", true),
        app("kdenlive", "Kdenlive", "KDE.Kdenlive", true),
        app("handbrake", "HandBrake", "HandBrake.HandBrake", true),
        app("audacity", "Audacity", "Audacity.Audacity", true),
        app("gimp", "GIMP", "GIMP.GIMP.3", true),
        app("inkscape", "Inkscape", "Inkscape.Inkscape", true),
        app("blender", "Blender", "BlenderFoundation.Blender", true),
    ] },
    Group { cs: "Programování", en: "Programming", apps: &[
        app("git", "Git", "Git.Git", true),
        app("vscode", "Visual Studio Code", "Microsoft.VisualStudioCode", false),
        app("terminal", "Windows Terminal", "Microsoft.WindowsTerminal", false),
        app("python", "Python 3.13", "Python.Python.3.13", false),
        app("node", "Node.js LTS", "OpenJS.NodeJS.LTS", true),
        app("github", "GitHub Desktop", "GitHub.GitHubDesktop", false),
    ] },
];
/// The driver programs of the graphics card makers. AMD offers none in winget.
static NVIDIA: App = app("nvidia", "NVIDIA App", "XP8CLZL93F5Z4P", false);
static INTEL: App = app("intel", "Intel Driver & Support Assistant", "Intel.IntelDriverAndSupportAssistant", true);

pub fn find(key: &str) -> Option<&'static App> {
    GROUPS.iter().flat_map(|g| g.apps).chain([&NVIDIA, &INTEL]).find(|a| a.key == key)
}

/// A ready-made choice: names, programs and settings.
pub struct Preset {
    pub cs: &'static str,
    pub en: &'static str,
    pub apps: &'static [&'static str],
    pub tweaks: &'static [&'static str],
    pub drivers: bool,
}
pub static PRESETS: [Preset; 5] = [
    Preset {
        cs: "Hraní", en: "Gaming", drivers: true,
        apps: &["steam", "discord", "vc64", "vc86", "directx", "dotnet", "7zip"],
        tweaks: &["power", "gamemode", "recording", "refresh", "mouse", "hags", "windowed"],
    },
    Preset {
        cs: "Běžné", en: "Everyday", drivers: true,
        apps: &["firefox", "vlc", "7zip", "libreoffice", "whatsapp"],
        tweaks: &["refresh", "extensions"],
    },
    Preset {
        cs: "Tvorba", en: "Creative", drivers: true,
        apps: &["obs", "kdenlive", "handbrake", "audacity", "gimp", "vlc", "7zip"],
        tweaks: &["power", "refresh", "extensions"],
    },
    Preset {
        cs: "Vývoj", en: "Developer", drivers: true,
        apps: &["git", "vscode", "terminal", "python", "node", "7zip"],
        tweaks: &["refresh", "extensions", "dark"],
    },
    Preset { cs: "Prázdné", en: "Empty", drivers: false, apps: &[], tweaks: &[] },
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Card {
    Nvidia,
    Amd,
    Intel,
}
impl Card {
    /// Also right before any driver is there. A separate card counts before a built-in one.
    pub fn find() -> Option<Self> {
        let mut ids = Vec::new();
        let mut device = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..unsafe { std::mem::zeroed() } };
        while unsafe { EnumDisplayDevicesW(std::ptr::null(), ids.len() as u32, &mut device, 0) } != 0 {
            ids.push(String::from_utf16_lossy(&device.DeviceID).to_uppercase());
        }
        Self::of(&ids)
    }
    fn of(ids: &[String]) -> Option<Self> {
        let makers = [("VEN_10DE", Self::Nvidia), ("VEN_1002", Self::Amd), ("VEN_8086", Self::Intel)];
        makers.into_iter().find(|(maker, _)| ids.iter().any(|id| id.contains(maker))).map(|m| m.1)
    }
    pub fn app(self) -> Option<&'static App> {
        match self {
            Self::Nvidia => Some(&NVIDIA),
            Self::Intel => Some(&INTEL),
            Self::Amd => None,
        }
    }
}
pub const AMD_PAGE: &str = "https://www.amd.com/en/support/download/drivers.html";

/// Runs a program without a window. Returns its exit code and what it printed.
pub fn run(program: &str, args: &[&str]) -> Result<(u32, String), String> {
    let mut child = Command::new(program)
        .args(args)
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut out = child.stdout.take().ok_or("stdout")?;
    let reader = thread::spawn(move || {
        let mut text = Vec::new();
        let _ = out.read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    });
    let begun = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            // An installer may leave a program running that keeps the output open.
            let wait = Instant::now();
            while !reader.is_finished() && wait.elapsed() < Duration::from_secs(2) {
                thread::sleep(Duration::from_millis(20));
            }
            let text = if reader.is_finished() { reader.join().unwrap_or_default() } else { String::new() };
            return Ok((status.code().unwrap_or(-1) as u32, text));
        }
        if begun.elapsed() > LIMIT {
            let _ = child.kill();
            return Err("timeout".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}
pub fn winget_ready() -> bool {
    run("winget", &["--version"]).is_ok_and(|(code, _)| code == 0)
}
/// Packages on this PC that winget knows.
pub fn installed() -> HashSet<String> {
    let file = std::env::temp_dir().join(format!("quant-setup-{}.json", std::process::id()));
    let path = file.to_string_lossy();
    let _ = run("winget", &["export", "-o", &path, "--accept-source-agreements", "--disable-interactivity"]);
    let list = std::fs::read(&file).ok().and_then(|data| serde_json::from_slice(&data).ok()).unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    packages(&list)
}
fn packages(list: &serde_json::Value) -> HashSet<String> {
    let sources = list["Sources"].as_array().into_iter().flatten();
    let all = sources.flat_map(|s| s["Packages"].as_array().into_iter().flatten());
    all.filter_map(|p| p["PackageIdentifier"].as_str().map(str::to_owned)).collect()
}
#[derive(Clone, PartialEq, Debug)]
pub enum Outcome {
    Done,
    /// It was there before.
    Already,
    /// Done, but Windows has to restart first.
    Restart,
    Failed(String),
}
pub fn install(app: &App) -> Outcome {
    let source = if app.package.contains('.') { "winget" } else { "msstore" };
    let result = run("winget", &[
        "install", "--id", app.package, "-e", "--source", source, "--silent", "--no-upgrade",
        "--accept-package-agreements", "--accept-source-agreements", "--disable-interactivity",
    ]);
    match result {
        Ok((code, text)) => outcome(code, &text),
        Err(e) => Outcome::Failed(e),
    }
}
fn outcome(code: u32, text: &str) -> Outcome {
    match code {
        0 => Outcome::Done,
        // Already installed, no newer version, or another version is there.
        0x8A15_0061 | 0x8A15_002B | 0x8A15_010D => Outcome::Already,
        0x8A15_0109 | 0x8A15_010B => Outcome::Restart,
        code => {
            // The last line says why, in the language of Windows. Progress bars are no text.
            let line = text.split(['\r', '\n']).map(str::trim).rfind(|l| l.len() > 3 && !l.contains(['█', '▒']));
            Outcome::Failed(format!("{} (0x{code:08X})", line.unwrap_or_default()).trim().into())
        }
    }
}
/// Installs every device driver that Windows Update offers, without firmware.
pub fn drivers() -> Outcome {
    // Prints one line for the result. Exit codes: 0 done, 10 restart, 11 nothing to do, 1 failed.
    let script = r#"
$ErrorActionPreference='Stop'
try {
  $s=New-Object -ComObject Microsoft.Update.Session
  $found=$s.CreateUpdateSearcher().Search("IsInstalled=0 and Type='Driver' and IsHidden=0").Updates
  $list=New-Object -ComObject Microsoft.Update.UpdateColl
  foreach($u in $found){ if($u.DriverClass -ne 'Firmware'){ if(-not $u.EulaAccepted){$u.AcceptEula()}; [void]$list.Add($u) } }
  if($list.Count -eq 0){ exit 11 }
  $d=$s.CreateUpdateDownloader(); $d.Updates=$list; [void]$d.Download()
  $i=$s.CreateUpdateInstaller(); $i.Updates=$list; $r=$i.Install()
  if($r.ResultCode -ne 2){ "Windows Update: result $($r.ResultCode)"; exit 1 }
  if($r.RebootRequired){ exit 10 }
  exit 0
} catch { $_.Exception.Message; exit 1 }
"#;
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let shell = format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe");
    match run(&shell, &["-NoProfile", "-NonInteractive", "-Command", script]) {
        Ok((0, _)) => Outcome::Done,
        Ok((10, _)) => Outcome::Restart,
        Ok((11, _)) => Outcome::Already,
        Ok((_, text)) => Outcome::Failed(text.trim().into()),
        Err(e) => Outcome::Failed(e),
    }
}

#[test]
fn presets_use_known_programs() {
    let mut keys = HashSet::new();
    for app in GROUPS.iter().flat_map(|g| g.apps) {
        assert!(keys.insert(app.key), "{} twice", app.key);
        // Both become arguments of a command.
        let plain = |s: &str| s.bytes().all(|b| b.is_ascii_alphanumeric() || b".+-".contains(&b));
        assert!(plain(app.key) && plain(app.package), "{}", app.key);
    }
    for preset in &PRESETS {
        assert!(preset.apps.iter().all(|k| keys.contains(k)), "{}", preset.en);
        assert!(preset.tweaks.iter().all(|k| super::tweaks::find(k).is_some()), "{}", preset.en);
    }
}
#[test]
fn a_separate_card_counts_first() {
    let ids = |list: &[&str]| list.iter().map(|s| format!(r"PCI\{s}&DEV_1")).collect::<Vec<_>>();
    assert_eq!(Card::of(&ids(&["VEN_8086", "VEN_10DE"])), Some(Card::Nvidia));
    assert_eq!(Card::of(&ids(&["VEN_8086", "VEN_1002"])), Some(Card::Amd));
    assert_eq!(Card::of(&ids(&["VEN_8086"])), Some(Card::Intel));
    assert_eq!(Card::of(&ids(&["VEN_1AF4"])), None);
}
#[test]
fn results_of_winget_are_understood() {
    assert_eq!(outcome(0, ""), Outcome::Done);
    assert_eq!(outcome(0x8A15_0061, "x"), Outcome::Already);
    assert_eq!(outcome(0x8A15_0109, "x"), Outcome::Restart);
    let text = "Found Steam\r\n  ██▒▒ 1 MB\r  ███ 2 MB\r\nNo network.\r\n   - \r\n";
    assert_eq!(outcome(0x8A15_0001, text), Outcome::Failed("No network. (0x8A150001)".into()));
    let list = serde_json::json!({ "Sources": [{ "Packages": [{ "PackageIdentifier": "A.B" }] }, { "Packages": [{ "PackageIdentifier": "9N" }] }] });
    assert_eq!(packages(&list), HashSet::from(["A.B".to_owned(), "9N".to_owned()]));
}
/// Asks winget for every program of the list. Downloads nothing.
#[test]
#[ignore = "Needs the internet"]
fn winget_knows_every_program() {
    let all: Vec<_> = GROUPS.iter().flat_map(|g| g.apps).chain([&NVIDIA, &INTEL]).collect();
    thread::scope(|s| {
        for part in all.chunks(all.len().div_ceil(8)) {
            s.spawn(move || for app in part {
                let source = if app.package.contains('.') { "winget" } else { "msstore" };
                let args = ["show", "--id", app.package, "-e", "--source", source, "--accept-source-agreements", "--disable-interactivity"];
                let (code, text) = run("winget", &args).unwrap();
                assert!(code == 0 && text.contains(app.package), "{}: {code:x}", app.name);
            });
        }
    });
}
/// Installs something that is already there, so nothing is downloaded or changed.
#[test]
#[ignore = "Needs winget and one program of the list on this PC"]
fn installed_programs_are_left_alone() {
    let here = installed();
    println!("{} packages on this PC", here.len());
    let app = GROUPS.iter().flat_map(|g| g.apps).find(|a| here.contains(a.package)).expect("no program of the list is installed");
    assert_eq!(install(app), Outcome::Already, "{}", app.name);
}

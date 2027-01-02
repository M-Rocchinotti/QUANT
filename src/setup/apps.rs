//! The programs of the setup page, its ready-made choices, and winget, the package
//! manager of Windows that downloads and installs them.
use std::{
    collections::HashSet,
    ffi::OsStr,
    io::Read,
    os::windows::process::CommandExt,
    path::Path,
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
    /// What the program is for, in Czech and English.
    pub about: (&'static str, &'static str),
}
const fn app(key: &'static str, name: &'static str, package: &'static str, admin: bool, about: (&'static str, &'static str)) -> App {
    App { key, name, package, admin, about }
}
pub struct Group {
    pub cs: &'static str,
    pub en: &'static str,
    pub apps: &'static [App],
}
pub static GROUPS: [Group; 7] = [
    Group { cs: "Hry", en: "Games", apps: &[
        app("steam", "Steam", "Valve.Steam", true,
            ("Největší obchod s hrami pro PC s knihovnou, přáteli a mody.", "The biggest store for PC games, with your library, friends and mods.")),
        app("epic", "Epic Games Store", "XP99VR1BPSBQJ2", false,
            ("Obchod s hrami. Fortnite a každý týden hra zdarma.", "Game store with Fortnite and a free game every week.")),
        app("ea", "EA app", "ElectronicArts.EADesktop", true,
            ("Hry od EA, například EA SPORTS FC, Battlefield a The Sims.", "Games from EA, such as EA SPORTS FC, Battlefield and The Sims.")),
        app("ubisoft", "Ubisoft Connect", "Ubisoft.Connect", true,
            ("Hry od Ubisoftu, například Assassin's Creed a Rainbow Six.", "Games from Ubisoft, such as Assassin's Creed and Rainbow Six.")),
        app("gog", "GOG GALAXY", "GOG.Galaxy", true,
            ("Obchod s hrami bez ochrany proti kopírování, i se starou klasikou.", "Store for games without copy protection, including old classics.")),
        app("minecraft", "Minecraft Launcher", "Mojang.MinecraftLauncher", true,
            ("Spouští Minecraft v edicích Java i Bedrock.", "Starts Minecraft in the Java and Bedrock editions.")),
    ] },
    Group { cs: "Součásti, které hry potřebují", en: "Parts that games need", apps: &[
        app("vc64", "Visual C++ x64", "Microsoft.VCRedist.2015+.x64", true,
            ("Součást od Microsoftu, bez které se mnoho 64bitových her a programů nespustí.", "Part from Microsoft that many 64-bit games and programs need to start.")),
        app("vc86", "Visual C++ x86", "Microsoft.VCRedist.2015+.x86", true,
            ("Stejná součást pro starší 32bitové hry a programy.", "The same part for older 32-bit games and programs.")),
        app("directx", "DirectX 9–11", "Microsoft.DirectX", true,
            ("Starší grafické knihovny pro hry s DirectX 9, 10 a 11.", "Older graphics libraries for games with DirectX 9, 10 and 11.")),
        app("dotnet", ".NET Desktop 8", "Microsoft.DotNet.DesktopRuntime.8", true,
            ("Součást od Microsoftu pro programy napsané v .NET.", "Part from Microsoft for programs written in .NET.")),
    ] },
    Group { cs: "Chat", en: "Chat", apps: &[
        app("discord", "Discord", "Discord.Discord", false,
            ("Hlasový a textový chat pro hráče, přátele a komunity.", "Voice and text chat for gamers, friends and communities.")),
        app("whatsapp", "WhatsApp", "9NKSQGP7F2NH", false,
            ("Zprávy a hovory z telefonu také na PC.", "The messages and calls from your phone, also on the PC.")),
        app("telegram", "Telegram", "Telegram.TelegramDesktop", false,
            ("Rychlé zprávy, skupiny a velké soubory.", "Fast messages, groups and big files.")),
        app("teams", "Microsoft Teams", "Microsoft.Teams", false,
            ("Chat, schůzky a hovory do práce a školy.", "Chat, meetings and calls for work and school.")),
        app("zoom", "Zoom", "Zoom.Zoom", true,
            ("Videohovory a schůzky.", "Video calls and meetings.")),
    ] },
    Group { cs: "Web a média", en: "Web & media", apps: &[
        app("firefox", "Firefox", "Mozilla.Firefox", true,
            ("Webový prohlížeč od neziskové Mozilly.", "Web browser from the non-profit Mozilla.")),
        app("chrome", "Chrome", "Google.Chrome", true,
            ("Webový prohlížeč od Googlu.", "Web browser from Google.")),
        app("brave", "Brave", "Brave.Brave", false,
            ("Webový prohlížeč, který sám blokuje reklamy.", "Web browser that blocks ads by itself.")),
        app("vlc", "VLC", "VideoLAN.VLC", true,
            ("Přehraje skoro každé video a hudbu.", "Plays almost every video and music file.")),
        app("spotify", "Spotify", "Spotify.Spotify", false,
            ("Streamování hudby a podcastů.", "Streams music and podcasts.")),
    ] },
    Group { cs: "Nástroje a kancelář", en: "Utilities & office", apps: &[
        app("7zip", "7-Zip", "7zip.7zip", true,
            ("Balí a rozbaluje ZIP, RAR, 7z a další archivy.", "Packs and unpacks ZIP, RAR, 7z and other archives.")),
        app("everything", "Everything", "voidtools.Everything", true,
            ("Najde soubory na PC okamžitě podle názvu.", "Finds files on the PC by name at once.")),
        app("afterburner", "MSI Afterburner", "Guru3D.Afterburner", true,
            ("Ukazuje FPS a teploty ve hře a přetaktuje grafickou kartu.", "Shows FPS and temperatures in games and overclocks the graphics card.")),
        app("hwinfo", "HWiNFO", "REALiX.HWiNFO", true,
            ("Ukáže, co je v PC, a všechny teploty a senzory.", "Shows what is inside the PC, with all temperatures and sensors.")),
        app("bitwarden", "Bitwarden", "Bitwarden.Bitwarden", false,
            ("Správce hesel. Uloží je zašifrovaně pro všechna zařízení.", "Password manager. Keeps them encrypted for all your devices.")),
        app("libreoffice", "LibreOffice", "TheDocumentFoundation.LibreOffice", true,
            ("Kancelářský balík zdarma. Otevře soubory Word, Excel a PowerPoint.", "Free office suite. Opens Word, Excel and PowerPoint files.")),
        app("thunderbird", "Thunderbird", "Mozilla.Thunderbird", true,
            ("E-mail a kalendář od Mozilly.", "Email and calendar from Mozilla.")),
        app("reader", "Acrobat Reader", "Adobe.Acrobat.Reader.64-bit", true,
            ("Čte, vyplňuje a podepisuje PDF.", "Reads, fills in and signs PDF files.")),
    ] },
    Group { cs: "Video, zvuk a grafika", en: "Video, audio & graphics", apps: &[
        app("obs", "OBS Studio", "OBSProject.OBSStudio", true,
            ("Nahrává obrazovku a vysílá živě, třeba na Twitch.", "Records the screen and streams live, for example to Twitch.")),
        app("kdenlive", "Kdenlive", "KDE.Kdenlive", true,
            ("Střih videa s více stopami.", "Video editor with several tracks.")),
        app("handbrake", "HandBrake", "HandBrake.HandBrake", true,
            ("Převádí a zmenšuje videa.", "Converts videos and makes them smaller.")),
        app("audacity", "Audacity", "Audacity.Audacity", true,
            ("Nahrává a stříhá zvuk.", "Records and edits sound.")),
        app("gimp", "GIMP", "GIMP.GIMP.3", true,
            ("Úprava fotek a obrázků, podobně jako Photoshop.", "Edits photos and pictures, similar to Photoshop.")),
        app("inkscape", "Inkscape", "Inkscape.Inkscape", true,
            ("Kreslí loga a vektorovou grafiku, podobně jako Illustrator.", "Draws logos and vector graphics, similar to Illustrator.")),
        app("blender", "Blender", "BlenderFoundation.Blender", true,
            ("3D modely, animace a render.", "3D models, animation and rendering.")),
    ] },
    Group { cs: "Programování", en: "Programming", apps: &[
        app("git", "Git", "Git.Git", true,
            ("Ukládá verze kódu. Potřebuje ho většina vývojářských nástrojů.", "Keeps versions of code. Most developer tools need it.")),
        app("vscode", "Visual Studio Code", "Microsoft.VisualStudioCode", false,
            ("Editor kódu od Microsoftu s rozšířeními pro každý jazyk.", "Code editor from Microsoft with extensions for every language.")),
        app("terminal", "Windows Terminal", "Microsoft.WindowsTerminal", false,
            ("Moderní okno pro PowerShell a příkazový řádek, s kartami.", "Modern window for PowerShell and the command line, with tabs.")),
        app("python", "Python 3.13", "Python.Python.3.13", false,
            ("Programovací jazyk pro skripty, data a AI.", "Programming language for scripts, data and AI.")),
        app("node", "Node.js LTS", "OpenJS.NodeJS.LTS", true,
            ("Spouští JavaScript mimo prohlížeč.", "Runs JavaScript outside the browser.")),
        app("github", "GitHub Desktop", "GitHub.GitHubDesktop", false,
            ("Git s okny místo příkazů, pro projekty na GitHubu.", "Git with windows instead of commands, for projects on GitHub.")),
    ] },
];
/// The driver programs of the graphics card makers. AMD offers none in winget.
static NVIDIA: App = app("nvidia", "NVIDIA App", "XP8CLZL93F5Z4P", false, ("", ""));
static INTEL: App = app("intel", "Intel Driver & Support Assistant", "Intel.IntelDriverAndSupportAssistant", true, ("", ""));
/// Installed from the page of Tailscale, not from the list.
pub static TAILSCALE: App = app("tailscale", "Tailscale", "Tailscale.Tailscale", true, ("", ""));

pub fn find(key: &str) -> Option<&'static App> {
    GROUPS.iter().flat_map(|g| g.apps).chain([&NVIDIA, &INTEL, &TAILSCALE]).find(|a| a.key == key)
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
    /// Returns its name too.
    pub fn find() -> Option<(Self, String)> {
        let mut names = Vec::new();
        let mut ids = Vec::new();
        let mut device = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..unsafe { std::mem::zeroed() } };
        while unsafe { EnumDisplayDevicesW(std::ptr::null(), ids.len() as u32, &mut device, 0) } != 0 {
            ids.push(String::from_utf16_lossy(&device.DeviceID).to_uppercase());
            let text = &device.DeviceString;
            names.push(String::from_utf16_lossy(&text[..text.iter().position(|c| *c == 0).unwrap_or(text.len())]));
        }
        let card = Self::of(&ids)?;
        let name = ids.iter().position(|id| id.contains(card.maker())).map(|i| names.swap_remove(i));
        // Without its driver Windows calls every card the same.
        Some((card, name.filter(|n| !n.starts_with("Microsoft")).unwrap_or_default()))
    }
    fn of(ids: &[String]) -> Option<Self> {
        [Self::Nvidia, Self::Amd, Self::Intel].into_iter().find(|card| ids.iter().any(|id| id.contains(card.maker())))
    }
    /// The number of the maker in the address of a device.
    fn maker(self) -> &'static str {
        match self {
            Self::Nvidia => "VEN_10DE",
            Self::Amd => "VEN_1002",
            Self::Intel => "VEN_8086",
        }
    }
    /// Its picture.
    pub fn key(self) -> &'static str {
        match self {
            Self::Nvidia => "nvidia",
            Self::Amd => "amd",
            Self::Intel => "intel",
        }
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
pub fn run(program: impl AsRef<OsStr>, args: &[&str]) -> Result<(u32, String), String> {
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
/// By its full path: by name alone, Windows takes a winget.exe in the folder of
/// QUANT first, and the helper would start it as administrator.
fn winget(args: &[&str]) -> Result<(u32, String), String> {
    let folder = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA")?;
    run(Path::new(&folder).join(r"Microsoft\WindowsApps\winget.exe"), args)
}
pub fn winget_ready() -> bool {
    winget(&["--version"]).is_ok_and(|(code, _)| code == 0)
}
/// Packages on this PC that winget knows.
pub fn installed() -> HashSet<String> {
    let file = std::env::temp_dir().join(format!("quant-setup-{}.json", std::process::id()));
    let path = file.to_string_lossy();
    let _ = winget(&["export", "-o", &path, "--accept-source-agreements", "--disable-interactivity"]);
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
    let result = winget(&[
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
#[test]
fn a_winget_next_to_quant_is_not_started() {
    // This test program with another name. It lists its tests.
    let own = std::env::current_exe().unwrap();
    let planted = own.with_file_name("winget.exe");
    std::fs::hard_link(own, &planted).unwrap();
    let result = winget(&["--list"]);
    std::fs::remove_file(planted).unwrap();
    assert!(!result.is_ok_and(|(_, text)| text.contains("a_winget_next_to_quant")));
}
/// Asks winget for every program of the list. Downloads nothing.
#[test]
#[ignore = "Needs the internet"]
fn winget_knows_every_program() {
    let all: Vec<_> = GROUPS.iter().flat_map(|g| g.apps).chain([&NVIDIA, &INTEL, &TAILSCALE]).collect();
    thread::scope(|s| {
        for part in all.chunks(all.len().div_ceil(8)) {
            s.spawn(move || for app in part {
                let source = if app.package.contains('.') { "winget" } else { "msstore" };
                let args = ["show", "--id", app.package, "-e", "--source", source, "--accept-source-agreements", "--disable-interactivity"];
                let (code, text) = winget(&args).unwrap();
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
#[test]
fn tailscale_is_installed_with_rights_asked_at_the_start() {
    assert!(find("tailscale").is_some_and(|a| std::ptr::eq(a, &TAILSCALE) && a.admin));
    // It has its own page, so the list does not show it a second time.
    assert!(GROUPS.iter().flat_map(|g| g.apps).all(|a| a.key != TAILSCALE.key));
}

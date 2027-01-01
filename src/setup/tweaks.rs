//! The Windows settings of the setup page. Each one can say whether it is on, turn
//! itself on and go back to a remembered value.
use serde_json::{Value as V, json};
use std::ptr::{null, null_mut};
use windows_sys::{
    Win32::{
        Foundation::LocalFree,
        Graphics::Gdi::*,
        System::{Power::*, Registry::*},
        UI::{
            Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify},
            WindowsAndMessaging::*,
        },
    },
    core::GUID,
};

type Result<T> = std::result::Result<T, String>;
/// "High performance", the same on every Windows.
const FAST: GUID = GUID::from_u128(0x8c5e7fda_e8bf_4a96_9a85_a6e23a8c635c);
/// The first Windows 11.
const ELEVEN: u32 = 22000;

/// A number in the registry and the value that turns the setting on.
struct Entry(HKEY, &'static str, &'static str, u32);
// HKEY constants are fixed numbers and no pointers.
unsafe impl Sync for Entry {}
enum Kind {
    Numbers(&'static [Entry]),
    Power,
    Mouse,
    Refresh,
    /// "Optimizations for windowed games", one part of a longer text.
    Windowed,
}
pub struct Tweak {
    pub key: &'static str,
    /// Drawing of a QUANT tool.
    pub picture: &'static str,
    pub title: (&'static str, &'static str),
    pub hint: (&'static str, &'static str),
    pub admin: bool,
    pub restart: bool,
    kind: Kind,
}
const ADVANCED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
const COLOURS: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const DIRECTX: (&str, &str) = (r"Software\Microsoft\DirectX\UserGpuPreferences", "DirectXUserGlobalSettings");
static ALL: [Tweak; 9] = [
    Tweak {
        key: "power", picture: "speed", admin: false, restart: false, kind: Kind::Power,
        title: ("Maximální výkon", "Maximum performance"),
        hint: ("Plán napájení Vysoký výkon místo úsporného. Notebook na baterii vydrží kratší dobu.", "The power plan High performance instead of saving energy. A laptop runs shorter on battery."),
    },
    Tweak {
        key: "gamemode", picture: "deck", admin: false, restart: false,
        kind: Kind::Numbers(&[
            Entry(HKEY_CURRENT_USER, r"Software\Microsoft\GameBar", "AutoGameModeEnabled", 1),
        ]),
        title: ("Herní režim", "Game Mode"),
        hint: ("Windows při hraní odloží aktualizace a práci na pozadí.", "Windows holds back updates and background work while you play."),
    },
    Tweak {
        key: "recording", picture: "capture", admin: false, restart: false,
        kind: Kind::Numbers(&[
            Entry(HKEY_CURRENT_USER, r"System\GameConfigStore", "GameDVR_Enabled", 0),
            Entry(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\GameDVR", "AppCaptureEnabled", 0),
        ]),
        title: ("Vypnout nahrávání Xbox", "Turn off Xbox recording"),
        hint: ("Xbox Game Bar přestane nahrávat na pozadí. Nahrávání v QUANTu funguje dál.", "The Xbox Game Bar stops recording in the background. Recording in QUANT still works."),
    },
    Tweak {
        key: "refresh", picture: "display", admin: false, restart: false, kind: Kind::Refresh,
        title: ("Nejvyšší frekvence monitoru", "Highest refresh rate"),
        hint: ("Nový Windows často nechá i rychlý monitor na 60 Hz.", "A new Windows often leaves even a fast monitor at 60 Hz."),
    },
    Tweak {
        key: "mouse", picture: "clicker", admin: false, restart: false, kind: Kind::Mouse,
        title: ("Vypnout zrychlení myši", "Turn off mouse acceleration"),
        hint: ("Stejný pohyb ruky vždy posune kurzor stejně daleko.", "The same hand movement always moves the pointer equally far."),
    },
    Tweak {
        key: "hags", picture: "hwinfo", admin: true, restart: true,
        kind: Kind::Numbers(&[Entry(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers", "HwSchMode", 2)]),
        title: ("Plánování GPU hardwarem", "Hardware GPU scheduling"),
        hint: ("Grafická karta si práci řadí sama. Potřebuje to i generování snímků DLSS.", "The graphics card plans its own work. DLSS frame generation needs it."),
    },
    Tweak {
        key: "windowed", picture: "compact", admin: false, restart: false, kind: Kind::Windowed,
        title: ("Rychlejší hry v okně", "Faster games in a window"),
        hint: ("Menší odezva u her v okně bez okrajů.", "Less delay for games in a borderless window."),
    },
    Tweak {
        key: "extensions", picture: "folder", admin: false, restart: false,
        kind: Kind::Numbers(&[Entry(HKEY_CURRENT_USER, ADVANCED, "HideFileExt", 0)]),
        title: ("Zobrazit přípony souborů", "Show file extensions"),
        hint: ("Poznáš obrázek.jpg od obrázek.jpg.exe.", "Tells picture.jpg apart from picture.jpg.exe."),
    },
    Tweak {
        key: "dark", picture: "dark", admin: false, restart: false,
        kind: Kind::Numbers(&[
            Entry(HKEY_CURRENT_USER, COLOURS, "AppsUseLightTheme", 0),
            Entry(HKEY_CURRENT_USER, COLOURS, "SystemUsesLightTheme", 0),
        ]),
        title: ("Tmavý režim", "Dark mode"),
        hint: ("Pro Windows i aplikace.", "For Windows and apps."),
    },
];
/// The settings that this Windows has.
pub fn all() -> impl Iterator<Item = &'static Tweak> {
    let build = build();
    ALL.iter().filter(move |t| !matches!(t.kind, Kind::Windowed) || build >= ELEVEN)
}
pub fn find(key: &str) -> Option<&'static Tweak> {
    ALL.iter().find(|t| t.key == key)
}
pub fn has_battery() -> bool {
    let mut state = SYSTEM_POWER_STATUS::default();
    // 128: no battery, 255: unknown.
    unsafe { GetSystemPowerStatus(&mut state) != 0 && state.BatteryFlag & 128 == 0 }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
fn check(code: u32) -> Result<()> {
    if code == 0 { Ok(()) } else { Err(std::io::Error::from_raw_os_error(code as i32).to_string()) }
}
fn number(Entry(root, path, name, _): &Entry) -> Option<u32> {
    let (mut value, mut size) = (0u32, 4u32);
    let code = unsafe {
        RegGetValueW(*root, wide(path).as_ptr(), wide(name).as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&raw mut value).cast(), &mut size)
    };
    (code == 0).then_some(value)
}
fn put(Entry(root, path, name, _): &Entry, value: Option<u32>) -> Result<()> {
    let (path, name) = (wide(path), wide(name));
    unsafe {
        match value {
            Some(value) => check(RegSetKeyValueW(*root, path.as_ptr(), name.as_ptr(), REG_DWORD, (&raw const value).cast(), 4)),
            None => match RegDeleteKeyValueW(*root, path.as_ptr(), name.as_ptr()) {
                // It is not there, which is what was asked for.
                2 => Ok(()),
                code => check(code),
            },
        }
    }
}
fn text((path, name): (&str, &str), root: HKEY) -> String {
    let mut value = vec![0u16; 2048];
    let mut size = value.len() as u32 * 2;
    let code = unsafe {
        RegGetValueW(root, wide(path).as_ptr(), wide(name).as_ptr(), RRF_RT_REG_SZ, null_mut(), value.as_mut_ptr().cast(), &mut size)
    };
    let end = value.iter().position(|c| *c == 0).unwrap_or(0);
    if code == 0 { String::from_utf16_lossy(&value[..end]) } else { String::new() }
}
fn put_text((path, name): (&str, &str), value: &str) -> Result<()> {
    let value = wide(value);
    check(unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, wide(path).as_ptr(), wide(name).as_ptr(), REG_SZ, value.as_ptr().cast(), value.len() as u32 * 2)
    })
}
fn build() -> u32 {
    text((r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuildNumber"), HKEY_LOCAL_MACHINE).parse().unwrap_or(0)
}
/// Sets one part of a text such as "A=1;B=0;" and keeps the others.
fn with_part(all: &str, name: &str, value: &str) -> String {
    let others = all.split(';').filter(|p| !p.is_empty() && p.split('=').next() != Some(name));
    others.map(str::to_owned).chain([format!("{name}={value}")]).map(|p| p + ";").collect()
}

fn plan() -> Option<GUID> {
    unsafe {
        let mut plan = null_mut();
        if PowerGetActiveScheme(null_mut(), &mut plan) != 0 || plan.is_null() {
            return None;
        }
        let found = *plan;
        LocalFree(plan.cast());
        Some(found)
    }
}
fn name(g: GUID) -> String {
    let number = (u128::from(g.data1) << 96) | (u128::from(g.data2) << 80) | (u128::from(g.data3) << 64) | u128::from(u64::from_be_bytes(g.data4));
    format!("{number:032x}")
}
fn set_plan(plan: GUID) -> Result<()> {
    check(unsafe { PowerSetActiveScheme(null_mut(), &plan) })
}
/// Newer laptops hide this plan, so a missing one is made from the template of Windows.
fn fast_plan() -> Result<()> {
    if set_plan(FAST).is_ok() {
        return Ok(());
    }
    unsafe {
        let mut made = null_mut();
        check(PowerDuplicateScheme(null_mut(), &FAST, &mut made))?;
        if made.is_null() {
            return Err("power plan".into());
        }
        let plan = *made;
        LocalFree(made.cast());
        set_plan(plan)
    }
}
/// Whether the plan is the fast one or a copy of it.
fn is_fast(plan: GUID) -> bool {
    let mut kind = 0;
    // The type says what the plan is for, also for copies and plans of PC makers. 1: high performance.
    let code = unsafe { PowerReadACValueIndex(null_mut(), &plan, &GUID_NO_SUBGROUP, &PERSONALITY, &mut kind) };
    name(plan) == name(FAST) || code == 0 && kind == 1
}
const GUID_NO_SUBGROUP: GUID = GUID::from_u128(0xfea3413e_7e05_4911_9a71_700331f1c294);
const PERSONALITY: GUID = GUID::from_u128(0x245d8541_3943_4422_b025_13a784f679b7);

/// Threshold 1, threshold 2 and acceleration.
fn mouse() -> Option<[i32; 3]> {
    let mut now = [0i32; 3];
    (unsafe { SystemParametersInfoW(SPI_GETMOUSE, 0, now.as_mut_ptr().cast(), 0) } != 0).then_some(now)
}
fn set_mouse(mut value: [i32; 3]) -> Result<()> {
    let done = unsafe { SystemParametersInfoW(SPI_SETMOUSE, 0, value.as_mut_ptr().cast(), SPIF_UPDATEINIFILE | SPIF_SENDCHANGE) };
    if done != 0 { Ok(()) } else { Err(std::io::Error::last_os_error().to_string()) }
}

fn mode(screen: &[u16], number: u32) -> Option<DEVMODEW> {
    let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..unsafe { std::mem::zeroed() } };
    (unsafe { EnumDisplaySettingsW(screen.as_ptr(), number, &mut mode) } != 0).then_some(mode)
}
/// Every screen with its mode now and the fastest one of the same size.
fn screens() -> Vec<(String, DEVMODEW, DEVMODEW)> {
    let mut found = Vec::new();
    let mut device = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..unsafe { std::mem::zeroed() } };
    let mut i = 0;
    while unsafe { EnumDisplayDevicesW(null(), i, &mut device, 0) } != 0 {
        i += 1;
        if device.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP == 0 {
            continue;
        }
        let Some(now) = mode(&device.DeviceName, ENUM_CURRENT_SETTINGS) else { continue };
        let same = |m: &DEVMODEW| {
            let shape = |m: &DEVMODEW| (m.dmPelsWidth, m.dmPelsHeight, m.dmBitsPerPel, unsafe { m.Anonymous2.dmDisplayFlags } & DM_INTERLACED);
            shape(m) == shape(&now)
        };
        let all = (0..).map_while(|n| mode(&device.DeviceName, n));
        let best = all.filter(same).max_by_key(|m| m.dmDisplayFrequency).unwrap_or(now);
        let end = device.DeviceName.iter().position(|c| *c == 0).unwrap_or(32);
        found.push((String::from_utf16_lossy(&device.DeviceName[..end]), now, best));
    }
    found
}
fn set_rate(screen: &str, mut mode: DEVMODEW, rate: u32) -> Result<()> {
    mode.dmDisplayFrequency = rate;
    mode.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_BITSPERPEL | DM_DISPLAYFREQUENCY;
    let screen = wide(screen);
    // The driver first says whether the screen can show it.
    for flags in [CDS_TEST, CDS_UPDATEREGISTRY] {
        let code = unsafe { ChangeDisplaySettingsExW(screen.as_ptr(), &mode, null_mut(), flags, null()) };
        if code != DISP_CHANGE_SUCCESSFUL {
            return Err(format!("{rate} Hz ({code})"));
        }
    }
    Ok(())
}

impl Tweak {
    /// The value now, to go back to it later.
    pub fn read(&self) -> V {
        match &self.kind {
            Kind::Numbers(list) => list.iter().map(|e| number(e).map_or(V::Null, V::from)).collect(),
            Kind::Power => plan().map_or(V::Null, |p| name(p).into()),
            Kind::Mouse => mouse().map_or(V::Null, |m| json!(m)),
            Kind::Refresh => screens().into_iter().map(|(name, now, _)| (name, V::from(now.dmDisplayFrequency))).collect::<serde_json::Map<_, _>>().into(),
            Kind::Windowed => text(DIRECTX, HKEY_CURRENT_USER).into(),
        }
    }
    pub fn on(&self) -> bool {
        match &self.kind {
            // A missing value means the default of Windows, which may change.
            Kind::Numbers(list) => list.iter().all(|e| number(e) == Some(e.3)),
            Kind::Power => plan().is_some_and(is_fast),
            Kind::Mouse => mouse().is_some_and(|m| m[2] == 0),
            Kind::Refresh => screens().iter().all(|(_, now, best)| now.dmDisplayFrequency >= best.dmDisplayFrequency),
            Kind::Windowed => text(DIRECTX, HKEY_CURRENT_USER).contains("SwapEffectUpgradeEnable=1;"),
        }
    }
    pub fn apply(&self) -> Result<()> {
        match &self.kind {
            Kind::Numbers(list) => list.iter().try_for_each(|e| put(e, Some(e.3)))?,
            Kind::Power => fast_plan()?,
            Kind::Mouse => set_mouse([0; 3])?,
            Kind::Refresh => {
                let slow = screens().into_iter().filter(|(_, now, best)| now.dmDisplayFrequency < best.dmDisplayFrequency);
                slow.map(|(name, now, best)| set_rate(&name, now, best.dmDisplayFrequency)).collect::<Result<()>>()?;
            }
            Kind::Windowed => put_text(DIRECTX, &with_part(&text(DIRECTX, HKEY_CURRENT_USER), "SwapEffectUpgradeEnable", "1"))?,
        }
        self.tell();
        Ok(())
    }
    pub fn restore(&self, old: &V) -> Result<()> {
        let bad = || "setup.json".to_owned();
        match &self.kind {
            Kind::Numbers(list) => {
                let old = old.as_array().filter(|o| o.len() == list.len()).ok_or_else(bad)?;
                list.iter().zip(old).try_for_each(|(e, v)| put(e, v.as_u64().map(|v| v as u32)))?;
            }
            Kind::Power => {
                let plan = old.as_str().and_then(|s| u128::from_str_radix(s, 16).ok()).ok_or_else(bad)?;
                set_plan(GUID::from_u128(plan))?;
            }
            Kind::Mouse => set_mouse(serde_json::from_value(old.clone()).map_err(|_| bad())?)?,
            Kind::Refresh => {
                // A screen that is gone needs nothing.
                for (name, now, _) in screens() {
                    if let Some(rate) = old[&name].as_u64().filter(|r| *r != u64::from(now.dmDisplayFrequency)) {
                        set_rate(&name, now, rate as u32)?;
                    }
                }
            }
            Kind::Windowed => put_text(DIRECTX, old.as_str().ok_or_else(bad)?)?,
        }
        self.tell();
        Ok(())
    }
    /// Open windows take the new look at once.
    fn tell(&self) {
        unsafe {
            match self.key {
                "extensions" => SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null()),
                "dark" => {
                    SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, wide("ImmersiveColorSet").as_ptr() as isize, SMTO_ABORTIFHUNG, 500, null_mut());
                }
                _ => {}
            }
        }
    }
}

#[test]
fn values_come_back_exactly() {
    const KEY: &str = r"Software\QUANT setup test";
    const LIST: &[Entry] = &[Entry(HKEY_CURRENT_USER, KEY, "there", 1), Entry(HKEY_CURRENT_USER, KEY, "missing", 0)];
    let tweak = Tweak { key: "test", picture: "settings", title: ("", ""), hint: ("", ""), admin: false, restart: false, kind: Kind::Numbers(LIST) };
    put(&LIST[0], Some(7)).unwrap();
    let before = tweak.read();
    assert_eq!((before.clone(), tweak.on()), (json!([7, null]), false));
    tweak.apply().unwrap();
    assert_eq!((tweak.read(), tweak.on()), (json!([1, 0]), true));
    tweak.restore(&before).unwrap();
    assert_eq!(tweak.read(), before);
    assert!(tweak.restore(&json!([1])).is_err());
    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(KEY).as_ptr()) };
}
#[test]
fn other_parts_of_a_text_stay() {
    assert_eq!(with_part("A=1;B=0;", "B", "1"), "A=1;B=1;");
    assert_eq!(with_part("", "B", "1"), "B=1;");
    assert_eq!(with_part("AB=3;", "B", "1"), "AB=3;B=1;");
}
#[test]
fn every_setting_can_be_read() {
    for tweak in all() {
        println!("{}: {} {}", tweak.key, tweak.on(), tweak.read());
        assert!(!tweak.read().is_null(), "{}", tweak.key);
    }
    assert_eq!(name(FAST), "8c5e7fdae8bf4a969a85a6e23a8c635c");
    assert_eq!(name(GUID::from_u128(u128::from_str_radix(&name(FAST), 16).unwrap())), name(FAST));
}
/// Writes every value that needs no administrator again, exactly as it is.
#[test]
#[ignore = "Writes the present Windows settings again"]
fn the_present_settings_can_be_written() {
    for tweak in all().filter(|t| !t.admin) {
        let now = tweak.read();
        tweak.restore(&now).unwrap_or_else(|e| panic!("{}: {e}", tweak.key));
        assert_eq!(tweak.read(), now, "{}", tweak.key);
    }
}

//! The VPN client that is part of Windows. QUANT keeps its own phonebook file, so
//! the VPN list in the Windows settings stays as it is.
use super::Result;
use std::{
    path::Path,
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::SeqCst},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::NetworkManagement::Rras::*;

/// Name of the only entry in the phonebook of QUANT.
pub const ENTRY: &str = "QUANT VPN";
const LIMIT: Duration = Duration::from_secs(20);
const TOO_SMALL: u32 = 603;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Sstp,
    L2tp,
}
/// Everything needed to open one connection.
pub struct Target<'a> {
    pub kind: Kind,
    pub server: &'a str,
    pub user: &'a str,
    pub password: &'a str,
    /// Shared key of L2TP. Empty for SSTP.
    pub key: &'a str,
}
/// An open VPN connection of Windows.
pub struct Link {
    handle: usize,
    pub name: String,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
fn text(buffer: &[u16]) -> String {
    String::from_utf16_lossy(&buffer[..buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len())])
}
/// Copies a text with its end mark. Too long is an error, never a cut password.
fn put<const N: usize>(value: &str) -> Result<[u16; N]> {
    let mut out = [0; N];
    let value: Vec<u16> = value.encode_utf16().collect();
    if value.len() >= N || value.contains(&0) {
        return Err(format!("Text over {} characters", N - 1));
    }
    out[..value.len()].copy_from_slice(&value);
    Ok(out)
}
/// The explanation of Windows for an error number.
fn message(code: u32) -> String {
    let mut buffer = [0u16; 512];
    let found = unsafe { RasGetErrorStringW(code, buffer.as_mut_ptr(), buffer.len() as u32) } == 0;
    if found { format!("{} ({code})", text(&buffer).trim()) } else { std::io::Error::from_raw_os_error(code as i32).to_string() }
}
fn check(code: u32) -> Result<()> {
    if code == 0 { Ok(()) } else { Err(message(code)) }
}
/// Writes the entry of QUANT, which sends all traffic through the VPN. A test
/// gives it a high metric, so the traffic of this PC keeps its normal way.
fn save(book: &Path, target: &Target, metric: Option<u32>) -> Result<()> {
    let l2tp = target.kind == Kind::L2tp;
    let (book, name) = (wide(&book.to_string_lossy()), wide(ENTRY));
    let mut entry: RASENTRYW = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<RASENTRYW>() as u32;
    entry.dwfOptions = RASEO_RequireEncryptedPw | RASEO_RequireMsEncryptedPw | RASEO_RequireMsCHAP2 | RASEO_RequireDataEncryption | RASEO_ModemLights | RASEO_RemoteDefaultGateway;
    // Other people on the VPN server must not reach shared files of this PC.
    entry.dwfOptions2 = RASEO2_SecureFileAndPrint | RASEO2_SecureClientForMSNet | RASEO2_DisableNbtOverIP | RASEO2_DontNegotiateMultilink | RASEO2_DontUseRasCredentials | RASEO2_Internet;
    if l2tp {
        entry.dwfOptions2 |= RASEO2_UsePreSharedKey;
    }
    if let Some(metric) = metric {
        entry.dwfOptions2 |= RASEO2_IPv4ExplicitMetric;
        entry.dwIPv4InterfaceMetric = metric;
    }
    entry.szLocalPhoneNumber = put(target.server)?;
    entry.dwfNetProtocols = RASNP_Ip;
    entry.dwFramingProtocol = RASFP_Ppp;
    entry.szDeviceType = put("vpn")?;
    entry.szDeviceName = put(if l2tp { "WAN Miniport (L2TP)" } else { "WAN Miniport (SSTP)" })?;
    entry.dwType = RASET_Vpn;
    entry.dwEncryptionType = ET_Require;
    entry.dwVpnStrategy = if l2tp { VS_L2tpOnly } else { VS_SstpOnly };
    unsafe {
        check(RasSetEntryPropertiesW(book.as_ptr(), name.as_ptr(), &entry, entry.dwSize, null(), 0))?;
        if l2tp {
            let mut key: RASCREDENTIALSW = std::mem::zeroed();
            key.dwSize = size_of::<RASCREDENTIALSW>() as u32;
            key.dwMask = RASCM_PreSharedKey;
            key.szPassword = put(target.key)?;
            check(RasSetCredentialsW(book.as_ptr(), name.as_ptr(), &key, 0))?;
        }
    }
    Ok(())
}
/// State and error of the running attempt. Windows tells them only to a callback,
/// its status query knows nothing about an attempt that just began or failed.
static STATE: AtomicI32 = AtomicI32::new(0);
static FAILED: AtomicU32 = AtomicU32::new(0);
unsafe extern "system" fn news(_: u32, state: RASCONNSTATE, error: u32) {
    FAILED.store(error, SeqCst);
    STATE.store(state, SeqCst);
}
/// Opens a connection and waits until it works, fails, takes too long or is cancelled.
fn dial(book: Option<&str>, params: &RASDIALPARAMSW, cancel: &AtomicBool) -> Result<()> {
    let book = book.map(wide);
    let mut handle: HRASCONN = null_mut();
    FAILED.store(0, SeqCst);
    STATE.store(0, SeqCst);
    // With a callback the call returns at once, so a slow server can be cancelled.
    let started = unsafe { RasDialW(null(), book.as_ref().map_or(null(), |b| b.as_ptr()), params, 0, news as *const _, &mut handle) };
    let begun = Instant::now();
    let result = check(started).and_then(|_| {
        loop {
            let state = STATE.load(SeqCst);
            check(FAILED.load(SeqCst))?;
            match state {
                _ if state == RASCS_Connected => return Ok(()),
                _ if state == RASCS_Disconnected => return Err(message(628)),
                _ if cancel.load(SeqCst) => return Err(String::new()),
                _ if begun.elapsed() > LIMIT => return Err(message(718)),
                _ => thread::sleep(Duration::from_millis(80)),
            }
        }
    });
    if result.is_err() && !handle.is_null() {
        hang_up(handle);
    }
    result
}
/// Connects to a server with the entry of QUANT.
pub fn connect(book: &Path, target: &Target, metric: Option<u32>, cancel: &AtomicBool) -> Result<()> {
    save(book, target, metric)?;
    let mut params: RASDIALPARAMSW = unsafe { std::mem::zeroed() };
    params.dwSize = size_of::<RASDIALPARAMSW>() as u32;
    params.szEntryName = put(ENTRY)?;
    params.szUserName = put(target.user)?;
    params.szPassword = put(target.password)?;
    dial(Some(&book.to_string_lossy()), &params, cancel)
}
/// Connects a VPN from the Windows settings with the login that Windows saved.
pub fn connect_saved(name: &str, cancel: &AtomicBool) -> Result<()> {
    let mut params: RASDIALPARAMSW = unsafe { std::mem::zeroed() };
    params.dwSize = size_of::<RASDIALPARAMSW>() as u32;
    params.szEntryName = put(name)?;
    let mut found = 0;
    check(unsafe { RasGetEntryDialParamsW(null(), &mut params, &mut found) })?;
    dial(None, &params, cancel)
}
/// Names of the VPNs that were set up in Windows.
pub fn saved() -> Vec<String> {
    let blank = || -> RASENTRYNAMEW { unsafe { std::mem::zeroed() } };
    let mut list = vec![blank()];
    for _ in 0..3 {
        list[0].dwSize = size_of::<RASENTRYNAMEW>() as u32;
        let (mut bytes, mut count) = (size_of_val(&list[..]) as u32, 0);
        match unsafe { RasEnumEntriesW(null(), null(), list.as_mut_ptr(), &mut bytes, &mut count) } {
            0 => return list.iter().take(count as usize).map(|e| text(&{ e.szEntryName })).collect(),
            TOO_SMALL => list.resize_with(bytes as usize / size_of::<RASENTRYNAMEW>() + 1, blank),
            _ => break,
        }
    }
    vec![]
}
/// All open connections of Windows.
pub fn open() -> Vec<Link> {
    let blank = || -> RASCONNW { unsafe { std::mem::zeroed() } };
    let mut list = vec![blank()];
    for _ in 0..3 {
        list[0].dwSize = size_of::<RASCONNW>() as u32;
        let (mut bytes, mut count) = (size_of_val(&list[..]) as u32, 0);
        match unsafe { RasEnumConnectionsW(list.as_mut_ptr(), &mut bytes, &mut count) } {
            0 => {
                let link = |c: &RASCONNW| Link { handle: c.hrasconn as usize, name: text(&{ c.szEntryName }) };
                return list.iter().take(count as usize).map(link).filter(Link::connected).collect();
            }
            TOO_SMALL => list.resize_with(bytes as usize / size_of::<RASCONNW>() + 1, blank),
            _ => break,
        }
    }
    vec![]
}
impl Link {
    fn connected(&self) -> bool {
        let mut status: RASCONNSTATUSW = unsafe { std::mem::zeroed() };
        status.dwSize = size_of::<RASCONNSTATUSW>() as u32;
        unsafe { RasGetConnectStatusW(self.handle as _, &mut status) == 0 && status.rasconnstate == RASCS_Connected }
    }
    pub fn close(&self) {
        hang_up(self.handle as _);
    }
}
/// Ends a connection. Windows needs a moment before the device is free again.
fn hang_up(handle: HRASCONN) {
    unsafe { RasHangUpW(handle) };
    for _ in 0..60 {
        let mut status: RASCONNSTATUSW = unsafe { std::mem::zeroed() };
        status.dwSize = size_of::<RASCONNSTATUSW>() as u32;
        if unsafe { RasGetConnectStatusW(handle, &mut status) } != 0 {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// Opens a real connection. Only the curl of this test goes through it.
#[test]
#[ignore = "Connects to a public VPN server"]
fn a_public_server_carries_traffic() {
    let servers = super::servers::load().unwrap();
    let public = servers.iter().find(|s| s.address.starts_with("public-vpn-")).unwrap();
    let host = public.address.split(':').next().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let book = folder.path().join("test.pbk");
    for (kind, server, key) in [(Kind::Sstp, public.address.as_str(), ""), (Kind::L2tp, host, "vpn")] {
        let begun = Instant::now();
        connect(&book, &Target { kind, server, user: "vpn", password: "vpn", key }, Some(9000), &AtomicBool::new(false)).unwrap();
        let ready = begun.elapsed();
        let link = open().into_iter().find(|l| l.name == ENTRY).unwrap();
        let address = if_addrs::get_if_addrs().unwrap().into_iter().find(|i| i.name == ENTRY).map(|i| i.ip().to_string());
        let answer = address.map(|a| super::servers::curl(&["-4", "--noproxy", "*", "-m", "15", "--connect-timeout", "10", "--interface", &a, "https://1.1.1.1/cdn-cgi/trace"]));
        link.close();
        assert!(!open().iter().any(|l| l.name == ENTRY));
        let answer = answer.expect("no address").unwrap();
        println!("{kind:?}: {ready:?}, {}", answer.lines().find(|l| l.starts_with("loc=")).unwrap());
        assert!(answer.contains(&format!("loc={}", public.code)));
    }
    let wrong = connect(&book, &Target { kind: Kind::Sstp, server: &public.address, user: "nobody", password: "wrong", key: "" }, Some(9000), &AtomicBool::new(false));
    println!("{wrong:?}");
    assert!(wrong.is_err() && !open().iter().any(|l| l.name == ENTRY));
}

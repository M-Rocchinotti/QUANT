//! Many VPNs carry only IPv4. Without this, websites that also have IPv6 would
//! still see the real address. The block lives in this process only: Windows
//! removes it when QUANT ends, also after a crash.
use super::Result;
use std::{
    net::{SocketAddr, TcpStream},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT},
    NetworkManagement::WindowsFilteringPlatform::*,
    System::Threading::*,
    UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
};

/// First argument of the copy with administrator rights, followed by the process it helps.
pub const ARGUMENT: &str = "--vpn-guard";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
/// Whether programs can reach the internet with IPv6. Opens a connection to the
/// DNS service of Cloudflare, because Windows drops blocked packets in silence.
pub fn leaks() -> bool {
    let address = SocketAddr::from(([0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111], 443));
    TcpStream::connect_timeout(&address, Duration::from_secs(2)).is_ok()
}
/// Blocks new and open IPv6 connections to the internet. The home network stays.
struct Block(HANDLE);
impl Block {
    fn new() -> std::result::Result<Self, u32> {
        let mut title = wide("QUANT VPN");
        unsafe {
            let mut session: FWPM_SESSION0 = std::mem::zeroed();
            session.displayData.name = title.as_mut_ptr();
            session.flags = FWPM_SESSION_FLAG_DYNAMIC;
            let mut engine = null_mut();
            // 10: RPC_C_AUTHN_WINNT
            let code = FwpmEngineOpen0(null(), 10, null(), &session, &mut engine);
            if code != 0 {
                return Err(code);
            }
            let block = Self(engine);
            // 2000::/3 holds every public IPv6 address.
            let mut public = FWP_V6_ADDR_AND_MASK { addr: [0; 16], prefixLength: 3 };
            public.addr[0] = 0x20;
            let mut condition: FWPM_FILTER_CONDITION0 = std::mem::zeroed();
            condition.fieldKey = FWPM_CONDITION_IP_REMOTE_ADDRESS;
            condition.matchType = FWP_MATCH_EQUAL;
            condition.conditionValue.r#type = FWP_V6_ADDR_MASK;
            condition.conditionValue.Anonymous.v6AddrMask = &mut public;
            let mut filter: FWPM_FILTER0 = std::mem::zeroed();
            filter.displayData.name = title.as_mut_ptr();
            filter.layerKey = FWPM_LAYER_ALE_AUTH_CONNECT_V6;
            filter.numFilterConditions = 1;
            filter.filterCondition = &mut condition;
            filter.action.r#type = FWP_ACTION_BLOCK;
            match FwpmFilterAdd0(engine, &filter, null_mut(), null_mut()) {
                0 => Ok(block),
                code => Err(code),
            }
        }
    }
}
impl Drop for Block {
    fn drop(&mut self) {
        unsafe { FwpmEngineClose0(self.0) };
    }
}
/// Ends the copy with administrator rights when it is dropped.
struct Copy {
    event: HANDLE,
    process: HANDLE,
}
impl Drop for Copy {
    fn drop(&mut self) {
        unsafe {
            SetEvent(self.event);
            CloseHandle(self.event);
            CloseHandle(self.process);
        }
    }
}
fn event_name(process: u32) -> Vec<u16> {
    wide(&format!("Local\\QUANT-vpn-guard-{process}"))
}
impl Copy {
    /// Windows asks the user first.
    fn start() -> Result<Self> {
        let own = std::process::id();
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let (verb, file, args) = (wide("runas"), wide(&exe.to_string_lossy()), wide(&format!("{ARGUMENT} {own}")));
        unsafe {
            let event = CreateEventW(null(), 1, 0, event_name(own).as_ptr());
            if event.is_null() {
                return Err(std::io::Error::last_os_error().to_string());
            }
            ResetEvent(event);
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
            // from setup/helper.rs: the question comes up in front of QUANT
            info.hwnd = super::super::setup::helper::window();
            (info.lpVerb, info.lpFile, info.lpParameters) = (verb.as_ptr(), file.as_ptr(), args.as_ptr());
            if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
                let error = std::io::Error::last_os_error().to_string();
                CloseHandle(event);
                return Err(error);
            }
            Ok(Self { event, process: info.hProcess })
        }
    }
    fn running(&self) -> bool {
        unsafe { WaitForSingleObject(self.process, 0) == WAIT_TIMEOUT }
    }
}
/// Holds the block until it is dropped.
pub struct Guard {
    _block: Option<Block>,
    _copy: Option<Copy>,
}
// The handles are only closed, which any thread may do.
unsafe impl Send for Guard {}
impl Guard {
    pub fn start() -> Result<Self> {
        match Block::new() {
            Ok(block) => Ok(Self { _block: Some(block), _copy: None }),
            Err(_) => {
                let copy = Copy::start()?;
                let begun = Instant::now();
                while leaks() {
                    if !copy.running() || begun.elapsed() > Duration::from_secs(10) {
                        return Err("IPv6".into());
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                Ok(Self { _block: None, _copy: Some(copy) })
            }
        }
    }
}
/// Runs in the copy with administrator rights until QUANT disconnects or ends.
pub fn command() -> i32 {
    let Some(parent) = std::env::args().nth(2).and_then(|id| id.parse::<u32>().ok()) else { return 2 };
    unsafe {
        let handles = [OpenProcess(PROCESS_SYNCHRONIZE, 0, parent), OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, event_name(parent).as_ptr())];
        if handles.iter().any(|h| h.is_null()) {
            return 3;
        }
        let Ok(_block) = Block::new() else { return 4 };
        WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE);
    }
    0
}

/// Blocks IPv6 on this PC for a moment.
#[test]
#[ignore = "Needs administrator rights and IPv6"]
fn the_block_ends_with_the_guard() {
    assert!(leaks(), "This PC has no IPv6");
    let block = Block::new().map_err(|e| e.to_string()).unwrap();
    assert!(!leaks());
    drop(block);
    assert!(leaks());
}

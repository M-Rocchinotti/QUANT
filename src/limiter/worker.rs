// Optional WinDivert 2.2 bandwidth shaper, run by the elevated worker process.
// Only inbound TCP/UDP data is paced. No packet contents leave the receive
// buffer, and packets are sent unchanged.
use super::{
    meter,
    shared::{self, Shared, View, wide},
};
use std::{
    collections::BTreeSet,
    ffi::{CString, c_char, c_void},
    os::windows::io::OwnedHandle,
    path::Path,
    sync::LazyLock,
    sync::atomic::{
        AtomicBool,
        Ordering::{Relaxed, SeqCst},
    },
    thread::ScopedJoinHandle,
};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_INSUFFICIENT_BUFFER, FreeLibrary, HANDLE, HMODULE, INVALID_HANDLE_VALUE,
        },
        NetworkManagement::IpHelper::*,
        Networking::WinSock::{AF_INET, AF_INET6},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            LibraryLoader::{
                GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
                LoadLibraryExW,
            },
            Memory::{FILE_MAP_ALL_ACCESS, OpenFileMappingW},
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            SystemInformation::GetTickCount,
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, Sleep},
        },
    },
    core::BOOL,
};

// Not in the imported modules: the right to wait for a process.
const SYNCHRONIZE: u32 = 0x0010_0000;

/// The WinDivert functions, from the verified copy of its DLL.
struct Api {
    open: unsafe extern "system" fn(*const c_char, i32, i16, u64) -> HANDLE,
    receive: unsafe extern "system" fn(HANDLE, *mut c_void, u32, *mut u32, *mut c_void) -> BOOL,
    send: unsafe extern "system" fn(HANDLE, *const c_void, u32, *mut u32, *const c_void) -> BOOL,
    shutdown: unsafe extern "system" fn(HANDLE, i32) -> BOOL,
    close: unsafe extern "system" fn(HANDLE) -> BOOL,
    // Keeps the functions above loaded.
    _library: Library,
}
struct Library(HMODULE);
// A module handle is valid on every thread.
unsafe impl Send for Library {}
unsafe impl Sync for Library {}
impl Drop for Library {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}
impl Api {
    /// Loads the DLL, searching only System32 and its own folder for dependencies.
    fn load(path: &Path) -> Option<Self> {
        let path = wide(&path.to_string_lossy());
        let module = unsafe {
            LoadLibraryExW(
                path.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
            )
        };
        if module.is_null() {
            return None;
        }
        let library = Library(module);
        // Each transmute gives an export its signature from windivert.h.
        macro_rules! export {
            ($name:literal) => {
                unsafe {
                    std::mem::transmute(GetProcAddress(module, concat!($name, "\0").as_ptr())?)
                }
            };
        }
        Some(Self {
            open: export!("WinDivertOpen"),
            receive: export!("WinDivertRecv"),
            send: export!("WinDivertSend"),
            shutdown: export!("WinDivertShutdown"),
            close: export!("WinDivertClose"),
            _library: library,
        })
    }
}

/// Case-insensitive comparison of ASCII letters, as the C runtime does by default.
fn same_image(a: &[u16], b: &[u16]) -> bool {
    let lower = |c: &u16| if (65..=90).contains(c) { c + 32 } else { *c };
    a.iter().map(lower).eq(b.iter().map(lower))
}

// Snapshot owning PIDs, including multiple browser processes with the same executable.
fn owners(image: &[u16]) -> BTreeSet<u32> {
    let mut ids = BTreeSet::new();
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    let Some(snapshot) = shared::owned(snapshot) else {
        return ids;
    };
    let h = std::os::windows::io::AsRawHandle::as_raw_handle(&snapshot);
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    let mut more = unsafe { Process32FirstW(h, &mut entry) };
    while more != 0 {
        let name = entry
            .szExeFile
            .split(|&c| c == 0)
            .next()
            .unwrap_or_default();
        if same_image(name, image) {
            ids.insert(entry.th32ProcessID);
        }
        more = unsafe { Process32NextW(h, &mut entry) };
    }
    ids
}

/// Local ports, split by whether one of the chosen processes owns them.
#[derive(Default)]
struct Ports {
    chosen: BTreeSet<u16>,
    others: BTreeSet<u16>,
}
impl Ports {
    /// Sorts one table row; the port arrives in network byte order.
    fn add(&mut self, ids: &BTreeSet<u32>, pid: u32, local_port: u32) {
        if pid == 0 {
            return;
        }
        let set = if ids.contains(&pid) {
            &mut self.chosen
        } else {
            &mut self.others
        };
        set.insert(u16::from_be(local_port as u16));
    }

    // Do not accidentally rate-limit another process on a shared local port.
    fn exclusive(mut self) -> BTreeSet<u16> {
        for port in &self.others {
            self.chosen.remove(port);
        }
        self.chosen
    }
}

/// Reads one of the IP Helper owner tables and visits its rows.
fn rows<Table, Row>(
    read: impl Fn(*mut c_void, &mut u32) -> u32,
    first: impl Fn(*const Table) -> (u32, *const Row),
    mut visit: impl FnMut(&Row),
) {
    let mut size = 0;
    if read(std::ptr::null_mut(), &mut size) != ERROR_INSUFFICIENT_BUFFER {
        return;
    }
    // u32 storage keeps the rows aligned.
    let mut buffer = vec![0u32; (size as usize).div_ceil(4).max(1)];
    if read(buffer.as_mut_ptr().cast(), &mut size) != 0 {
        return;
    }
    let (count, start) = first(buffer.as_ptr().cast());
    let header = start as usize - buffer.as_ptr() as usize;
    let fits = (buffer.len() * 4).saturating_sub(header) / size_of::<Row>();
    // The table holds `count` rows after its header, all inside the buffer.
    for row in unsafe { std::slice::from_raw_parts(start, (count as usize).min(fits)) } {
        visit(row);
    }
}

/// The TCP and UDP ports that only the chosen processes use.
fn ports(ids: &BTreeSet<u32>) -> (BTreeSet<u16>, BTreeSet<u16>) {
    let (mut tcp, mut udp) = (Ports::default(), Ports::default());
    macro_rules! table {
        ($get:ident, $family:expr, $class:expr, $table:ty, $row:ty, $into:ident) => {
            rows(
                |data, size| unsafe { $get(data, size, 0, $family.into(), $class, 0) },
                |t: *const $table| unsafe { ((*t).dwNumEntries, (&raw const (*t).table).cast()) },
                |row: &$row| $into.add(ids, row.dwOwningPid, row.dwLocalPort),
            )
        };
    }
    table!(
        GetExtendedTcpTable,
        AF_INET,
        TCP_TABLE_OWNER_PID_CONNECTIONS,
        MIB_TCPTABLE_OWNER_PID,
        MIB_TCPROW_OWNER_PID,
        tcp
    );
    table!(
        GetExtendedTcpTable,
        AF_INET6,
        TCP_TABLE_OWNER_PID_CONNECTIONS,
        MIB_TCP6TABLE_OWNER_PID,
        MIB_TCP6ROW_OWNER_PID,
        tcp
    );
    table!(
        GetExtendedUdpTable,
        AF_INET,
        UDP_TABLE_OWNER_PID,
        MIB_UDPTABLE_OWNER_PID,
        MIB_UDPROW_OWNER_PID,
        udp
    );
    table!(
        GetExtendedUdpTable,
        AF_INET6,
        UDP_TABLE_OWNER_PID,
        MIB_UDP6TABLE_OWNER_PID,
        MIB_UDP6ROW_OWNER_PID,
        udp
    );
    (tcp.exclusive(), udp.exclusive())
}

const BASE: &str = "inbound and !loopback and ";

/// The WinDivert filter for these ports; empty if there are none.
fn port_filter(tcp: &BTreeSet<u16>, udp: &BTreeSet<u16>) -> String {
    let rules: Vec<String> = [("tcp", tcp), ("udp", udp)]
        .into_iter()
        .filter(|(_, list)| !list.is_empty())
        .map(|(proto, list)| {
            let ports: Vec<String> = list
                .iter()
                .map(|port| format!("{proto}.DstPort == {port}"))
                .collect();
            format!("({proto}.PayloadLength > 0 and ({}))", ports.join(" or "))
        })
        .collect();
    if rules.is_empty() {
        String::new()
    } else {
        format!("{BASE}({})", rules.join(" or "))
    }
}

/// What to capture now: everything, or the ports of one process or of one program.
fn filter(image: &[u16], target: u32) -> String {
    if image.is_empty() && target == 0 {
        return format!("{BASE}(tcp.PayloadLength > 0 or udp.PayloadLength > 0)");
    }
    let ids = if target != 0 {
        BTreeSet::from([target])
    } else {
        owners(image)
    };
    if ids.is_empty() {
        return String::new();
    }
    let (tcp, udp) = ports(&ids);
    port_filter(&tcp, &udp)
}

/// Nanoseconds of the monotonic clock. `Instant` costs noticeably more per packet.
fn now_ns() -> i64 {
    static FREQUENCY: LazyLock<i64> = LazyLock::new(|| {
        let mut frequency = 0;
        unsafe { QueryPerformanceFrequency(&mut frequency) };
        frequency.max(1)
    });
    let frequency = *FREQUENCY;
    let mut count = 0;
    unsafe { QueryPerformanceCounter(&mut count) };
    // 10 MHz is what current Windows reports.
    if frequency == 10_000_000 {
        count * 100
    } else {
        count / frequency * 1_000_000_000 + count % frequency * 1_000_000_000 / frequency
    }
}

// Carry fractional transmission time across packets. Catch up after timer jitter,
// but never bank unused bandwidth during long idle periods.
struct Pacer {
    due: i64,
}
impl Pacer {
    fn new() -> Self {
        Self { due: now_ns() }
    }

    /// Moves the deadline on by the time `bytes` take at `rate` bytes per second.
    fn schedule(&mut self, now: i64, bytes: u32, rate: i64) {
        self.due = self.due.max(now - 15_000_000);
        self.due += 1_000_000_000 * i64::from(bytes) / rate.clamp(12500, 1_250_000_000);
    }

    /// Sleeps until the packet may go, checking `stopped` at least every 20 ms.
    fn wait(&mut self, bytes: u32, rate: i64, stopped: impl Fn() -> bool) {
        self.schedule(now_ns(), bytes, rate);
        while !stopped() {
            let left = self.due - now_ns();
            if left < 1_000_000 {
                break;
            }
            // Plain Sleep: std's high resolution timer would change the packet timing.
            unsafe { Sleep((left / 1_000_000).min(20) as u32) };
        }
    }
}

/// A WinDivert handle, which the packet thread uses while it runs.
#[derive(Clone, Copy)]
struct Capture(HANDLE);
// WinDivert handles may be used from any thread.
unsafe impl Send for Capture {}
impl Capture {
    fn handle(self) -> HANDLE {
        self.0
    }
}

/// What the packet thread and the control loop share.
struct Flow<'a> {
    api: &'a Api,
    data: &'a Shared,
    drain: AtomicBool,
    failed: AtomicBool,
}
impl Flow<'_> {
    /// Receives, delays and sends packets until the handle is shut down and empty.
    fn pump(&self, capture: Capture, mut pace: Pacer) -> Pacer {
        #[repr(align(8))]
        struct Address([u8; 80]);
        let handle = capture.handle();
        let mut address = Address([0; 80]);
        let mut packet = [0u8; 65575];
        let mut len = 0;
        // WinDivert writes at most the given packet size and one address.
        while unsafe {
            (self.api.receive)(
                handle,
                packet.as_mut_ptr().cast(),
                packet.len() as u32,
                &mut len,
                address.0.as_mut_ptr().cast(),
            )
        } != 0
        {
            if !self.drain.load(SeqCst) {
                pace.wait(len, self.data.rate.load(Relaxed), || {
                    self.drain.load(SeqCst) || self.data.rate.load(Relaxed) == 0
                });
            }
            let sent = unsafe {
                (self.api.send)(
                    handle,
                    packet.as_ptr().cast(),
                    len,
                    std::ptr::null_mut(),
                    address.0.as_ptr().cast(),
                )
            };
            if sent != 0 {
                self.data.total.fetch_add(len.into(), SeqCst);
            } else {
                self.failed.store(true, SeqCst);
                break;
            }
        }
        if !self.drain.load(SeqCst) {
            self.failed.store(true, SeqCst);
        }
        pace
    }
}

/// One open capture and its packet thread. Dropping it stops receiving, lets the
/// thread send every packet still queued, and closes the handle.
struct Divert<'scope, 'a> {
    flow: &'a Flow<'a>,
    handle: Capture,
    pump: Option<ScopedJoinHandle<'scope, Pacer>>,
}
impl Divert<'_, '_> {
    /// Returns the pacer, so its deadline carries over to the next capture.
    fn release(mut self) -> Option<Pacer> {
        self.stop()
    }
    fn stop(&mut self) -> Option<Pacer> {
        let pump = self.pump.take()?;
        self.flow.drain.store(true, SeqCst);
        // 1 is WINDIVERT_SHUTDOWN_RECV.
        unsafe { (self.flow.api.shutdown)(self.handle.0, 1) };
        let pace = pump.join().ok();
        unsafe { (self.flow.api.close)(self.handle.0) };
        pace
    }
}
impl Drop for Divert<'_, '_> {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Limits until the rate is cleared or QUANT or the chosen process exits. Returns the exit code.
fn shape(
    api: &Api,
    data: &Shared,
    parent: &OwnedHandle,
    image: &[u16],
    target: Option<&OwnedHandle>,
    pid: u32,
) -> i32 {
    let alive = || {
        data.rate.load(SeqCst) > 0
            && shared::running(parent, 0)
            && target.is_none_or(|t| shared::running(t, 0))
    };
    let flow = Flow {
        api,
        data,
        drain: AtomicBool::new(false),
        failed: AtomicBool::new(false),
    };
    std::thread::scope(|scope| {
        let flow = &flow;
        let mut current = String::new();
        let mut divert: Option<Divert> = None;
        // Held here while no packet thread has it.
        let mut pace = Some(Pacer::new());
        while alive() {
            let next = filter(image, pid);
            if next != current {
                if let Some(open) = divert.take() {
                    pace = open.release();
                }
                current = next;
                if !current.is_empty() {
                    let Ok(text) = CString::new(current.as_str()) else {
                        return 10;
                    };
                    let handle = Capture(unsafe { (api.open)(text.as_ptr(), 0, 0, 0) });
                    if handle.0 == INVALID_HANDLE_VALUE {
                        return 10;
                    }
                    flow.drain.store(false, SeqCst);
                    let start = pace.take().unwrap_or_else(Pacer::new);
                    divert = Some(Divert {
                        flow,
                        handle,
                        pump: Some(scope.spawn(move || flow.pump(handle, start))),
                    });
                }
            }
            data.status
                .store(if current.is_empty() { 2 } else { 1 }, SeqCst);
            for _ in 0..10 {
                if !alive() || flow.failed.load(SeqCst) {
                    break;
                }
                unsafe { Sleep(40) };
            }
            if flow.failed.load(SeqCst) {
                break;
            }
        }
        drop(divert);
        if flow.failed.load(SeqCst) { 11 } else { 0 }
    })
}

/// The elevated process: connects to the shared block of `key` and limits with the
/// WinDivert DLL at `dll`, or only measures traffic without one. Returns the exit code.
pub fn run(key: &str, dll: Option<&Path>) -> i32 {
    let name = shared::channel(key);
    let mapping = unsafe { OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, name.as_ptr()) };
    let Some(mapping) = shared::owned(mapping) else {
        return 2;
    };
    let view = View::map(&mapping);
    drop(mapping);
    let Some(data) = view else {
        return 3;
    };
    let image: Vec<u16> = data
        .image
        .iter()
        .map(|c| c.load(SeqCst))
        .take_while(|&c| c != 0)
        .collect();
    let owner = data.owner.load(SeqCst);
    let Some(parent) = shared::owned(unsafe { OpenProcess(SYNCHRONIZE, 0, owner) }) else {
        return 4;
    };
    let Some(dll) = dll else {
        data.meter
            .heartbeat
            .store(unsafe { GetTickCount() } as i32, SeqCst);
        return meter::measure(&data, &parent, key);
    };
    let pid = data.target.load(SeqCst);
    let target = (pid != 0)
        .then(|| {
            shared::owned(unsafe {
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid)
            })
        })
        .flatten();
    // A chosen process must still be the same instance the user picked.
    let created = data.created.load(SeqCst);
    let valid = pid == 0
        || target
            .as_ref()
            .is_some_and(|t| created != 0 && shared::created_at(t) == created);
    match Api::load(dll) {
        Some(api) if valid => shape(&api, &data, &parent, &image, target.as_ref(), pid),
        _ => 4,
    }
}

/// Paces `bytes` in packet sized steps without a driver.
#[cfg(test)]
pub fn test_wait(bytes: u32, rate: i64) {
    let mut pace = Pacer::new();
    for n in (0..bytes).step_by(1250) {
        pace.wait((bytes - n).min(1250), rate, || false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters() {
        assert_eq!(
            filter(&[], 0),
            "inbound and !loopback and (tcp.PayloadLength > 0 or udp.PayloadLength > 0)"
        );
        let ids = BTreeSet::from([7]);
        let mut ports = Ports::default();
        for (pid, port) in [(7, 443), (7, 80), (7, 53), (8, 53), (0, 80)] {
            ports.add(&ids, pid, u32::from(u16::to_be(port)));
        }
        let tcp = ports.exclusive();
        assert_eq!(
            port_filter(&tcp, &BTreeSet::from([5000])),
            "inbound and !loopback and ((tcp.PayloadLength > 0 and (tcp.DstPort == 80 or \
             tcp.DstPort == 443)) or (udp.PayloadLength > 0 and (udp.DstPort == 5000)))"
        );
        assert_eq!(port_filter(&BTreeSet::new(), &BTreeSet::new()), "");
        assert!(same_image(&[65, 98, 0x17d], &[97, 66, 0x17d]));
        assert!(!same_image(&[0x17d], &[0x17e]));
    }
    #[test]
    fn pacing_arithmetic() {
        let start = 60_000_000_000;
        let mut pace = Pacer { due: start };
        pace.schedule(start, 1500, 1000);
        assert_eq!(pace.due - start, 120_000_000);
        pace.due = start;
        pace.schedule(start, 65575, i64::MAX);
        assert_eq!(pace.due - start, 52460);
        // Idle time is not saved up beyond 15 ms.
        pace.due = start;
        let later = start + 1_000_000_000;
        pace.schedule(later, 12500, 12500);
        assert_eq!(pace.due - later, 985_000_000);
    }
    #[test]
    fn refuses_before_any_driver() {
        let key = uuid::Uuid::new_v4().to_string();
        assert_eq!(run(&key, None), 2);
    }
}

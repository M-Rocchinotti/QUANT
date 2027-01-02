// Network metering: real-time ETW receive events per process in the elevated
// worker, and plain adapter counters for the graph of the normal process.
use super::shared::{MAX_SAMPLES, Meter, Shared, wide};
use std::{
    collections::HashMap,
    os::windows::io::{AsRawHandle, OwnedHandle},
    sync::{
        Mutex,
        atomic::{
            AtomicBool,
            Ordering::{Relaxed, SeqCst},
        },
    },
};
use windows_sys::{
    Win32::{
        Foundation::WAIT_TIMEOUT,
        NetworkManagement::{
            IpHelper::{
                FreeMibTable, GetIfTable2, IF_TYPE_SOFTWARE_LOOPBACK, MIB_IF_ROW2, MIB_IF_TABLE2,
            },
            Ndis::IfOperStatusUp,
        },
        System::{
            Diagnostics::Etw::*,
            SystemInformation::{GetTickCount, GetTickCount64},
            Threading::WaitForSingleObject,
        },
    },
    core::GUID,
};

// Real-time Windows network events. Only PID and received byte counts are
// shared with the UI. No trace file is created.
const NETWORK_PROVIDER: GUID = GUID {
    data1: 0x7dd42a49,
    data2: 0x5329,
    data3: 0x4832,
    data4: [0x8d, 0xfd, 0x43, 0xd9, 0x79, 0x15, 0x3a, 0x88],
};

/// Bytes received per process since the last publication.
type Traffic = Mutex<HashMap<u32, u64>>;

/// The process and byte count of a receive event worth counting.
fn received_bytes(id: u16, version: u8, data: &[u8]) -> Option<(u32, u32)> {
    // Microsoft-Windows-Kernel-Network v0: PID, size, destination, source.
    if version != 0 || !matches!(id, 11 | 27 | 43 | 59) {
        return None;
    }
    let v6 = id == 27 || id == 59;
    if data.len() < if v6 { 40 } else { 16 } {
        return None;
    }
    if !v6 && data[8] == 127 {
        return None;
    }
    const LOOP: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    if v6 && data[8..24] == LOOP {
        return None;
    }
    let pid = u32::from_le_bytes(data[0..4].try_into().ok()?);
    let size = u32::from_le_bytes(data[4..8].try_into().ok()?);
    (pid != 0 && size != 0).then_some((pid, size))
}

/// Adds one event to the totals. Nothing here may panic: ETW calls it.
fn count(traffic: &Traffic, id: u16, version: u8, data: &[u8]) {
    let Some((pid, size)) = received_bytes(id, version, data) else {
        return;
    };
    let mut pending = traffic.lock().unwrap_or_else(|e| e.into_inner());
    let total = pending.entry(pid).or_default();
    *total = total.wrapping_add(size.into());
}

unsafe extern "system" fn received(event: *mut EVENT_RECORD) {
    // ETW passes a valid record whose context is the Traffic of `measure`.
    let event = unsafe { &*event };
    let header = &event.EventHeader;
    // windows-sys GUIDs cannot be compared directly.
    let parts = |g: &GUID| (g.data1, g.data2, g.data3, g.data4);
    if parts(&header.ProviderId) != parts(&NETWORK_PROVIDER) || event.UserData.is_null() {
        return;
    }
    let data = unsafe {
        std::slice::from_raw_parts(event.UserData.cast::<u8>(), event.UserDataLength.into())
    };
    let traffic = unsafe { &*event.UserContext.cast::<Traffic>() };
    count(
        traffic,
        header.EventDescriptor.Id,
        header.EventDescriptor.Version,
        data,
    );
}

/// Writes the rates of the elapsed period to the shared block, busiest first.
fn publish(traffic: &Traffic, meter: &Meter, elapsed: u64) {
    let counts = std::mem::take(&mut *traffic.lock().unwrap_or_else(|e| e.into_inner()));
    let mut samples: Vec<(u32, u64)> = counts
        .into_iter()
        .map(|(pid, bytes)| (pid, bytes.wrapping_mul(1000) / elapsed.max(1)))
        .collect();
    samples.sort_unstable_by_key(|&(_, bytes)| std::cmp::Reverse(bytes));
    meter.generation.fetch_add(1, SeqCst);
    let count = samples.len().min(MAX_SAMPLES);
    meter.count.store(count as u32, Relaxed);
    for (to, (pid, bytes)) in meter.samples.iter().zip(samples) {
        to.pid.store(pid, Relaxed);
        to.reserved.store(0, Relaxed);
        to.bytes.store(bytes, Relaxed);
    }
    meter.generation.fetch_add(1, SeqCst);
}

#[repr(C)]
struct Properties {
    props: EVENT_TRACE_PROPERTIES,
    logger: [u16; 128],
}

/// A started ETW session, stopped on drop.
struct Trace {
    session: CONTROLTRACE_HANDLE,
    // Boxed with its name buffer, which Windows writes to on start and stop.
    properties: Box<Properties>,
}
impl Trace {
    fn start(name: &[u16]) -> Option<Self> {
        // Plain data, for which all zeros is the documented initial state.
        let mut properties: Box<Properties> = Box::new(unsafe { std::mem::zeroed() });
        let p = &mut properties.props;
        p.Wnode.BufferSize = size_of::<Properties>() as u32;
        p.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        p.Wnode.ClientContext = 1;
        p.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        p.FlushTimer = 1;
        p.LoggerNameOffset = std::mem::offset_of!(Properties, logger) as u32;
        let mut session = CONTROLTRACE_HANDLE { Value: 0 };
        let all = (&raw mut *properties).cast();
        if unsafe { StartTraceW(&mut session, name.as_ptr(), all) } != 0 {
            return None;
        }
        Some(Self {
            session,
            properties,
        })
    }
}
impl Drop for Trace {
    fn drop(&mut self) {
        let all = (&raw mut *self.properties).cast();
        unsafe {
            ControlTraceW(
                self.session,
                std::ptr::null(),
                all,
                EVENT_TRACE_CONTROL_STOP,
            )
        };
    }
}

/// Runs the meter until QUANT exits, asks to stop or stops reading. Returns the exit code.
pub fn measure(data: &Shared, parent: &OwnedHandle, key: &str) -> i32 {
    let mut name = wide(&format!("QUANT-Downloads-{key}"));
    let Some(trace) = Trace::start(&name) else {
        return 20;
    };
    if unsafe {
        EnableTraceEx2(
            trace.session,
            &NETWORK_PROVIDER,
            EVENT_CONTROL_CODE_ENABLE_PROVIDER,
            TRACE_LEVEL_INFORMATION as u8,
            0,
            0,
            0,
            std::ptr::null(),
        )
    } != 0
    {
        return 21;
    }
    let traffic = Traffic::default();
    let mut log: EVENT_TRACE_LOGFILEW = unsafe { std::mem::zeroed() };
    log.LoggerName = name.as_mut_ptr();
    log.Anonymous1.ProcessTraceMode =
        PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    log.Anonymous2.EventRecordCallback = Some(received);
    log.Context = (&raw const traffic).cast_mut().cast();
    let handle = unsafe { OpenTraceW(&mut log) };
    if handle.Value == u64::MAX {
        return 22;
    }
    let done = AtomicBool::new(false);
    // The scope keeps `traffic` alive until the consumer has returned.
    std::thread::scope(|scope| {
        scope.spawn(|| {
            unsafe { ProcessTrace(&handle, 1, std::ptr::null(), std::ptr::null()) };
            done.store(true, SeqCst);
        });
        let mut previous = unsafe { GetTickCount64() };
        data.status.store(1, SeqCst);
        while !done.load(SeqCst)
            && data.rate.load(SeqCst) != 0
            && unsafe { WaitForSingleObject(parent.as_raw_handle(), 100) } == WAIT_TIMEOUT
        {
            let heartbeat = data.meter.heartbeat.load(SeqCst) as u32;
            if unsafe { GetTickCount() }.wrapping_sub(heartbeat) > 15000 {
                break;
            }
            let now = unsafe { GetTickCount64() };
            if now - previous >= 1000 {
                publish(&traffic, &data.meter, now - previous);
                previous = now;
            }
        }
        // Stopping and closing make ProcessTrace return, so the scope can end.
        drop(trace);
        unsafe { CloseTrace(handle) };
    });
    0
}

/// Received bytes of one interface.
#[derive(Clone, Copy, Default)]
pub struct Counter {
    pub id: u64,
    pub bytes: u64,
}

/// Picks the interfaces that are up; hardware ones only, unless there is none.
fn select(rows: &[MIB_IF_ROW2], capacity: usize) -> Vec<Counter> {
    let mut out = Vec::new();
    for hardware in [true, false] {
        for row in rows {
            if out.len() >= capacity {
                break;
            }
            // Bit 0 is HardwareInterface, bit 1 FilterInterface.
            let flags = row.InterfaceAndOperStatusFlags._bitfield;
            if row.OperStatus != IfOperStatusUp
                || row.Type == IF_TYPE_SOFTWARE_LOOPBACK
                || flags & 2 != 0
                || (hardware && flags & 1 == 0)
            {
                continue;
            }
            out.push(Counter {
                // The LUID is a plain 64-bit value.
                id: unsafe { row.InterfaceLuid.Value },
                bytes: row.InOctets,
            });
        }
        if !out.is_empty() {
            break;
        }
    }
    out
}

// Read interface counters without starting WinDivert or an elevated trace.
// Prefer hardware adapters so a VPN and its transport are not counted twice.
/// At most `capacity` counters, or None if Windows cannot list the interfaces.
pub fn adapters(capacity: usize) -> Option<Vec<Counter>> {
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    if unsafe { GetIfTable2(&mut table) } != 0 {
        return None;
    }
    // Windows allocated NumEntries rows after the header; freed below.
    let out = unsafe {
        let rows = (&raw const (*table).Table).cast::<MIB_IF_ROW2>();
        select(
            std::slice::from_raw_parts(rows, (*table).NumEntries as usize),
            capacity,
        )
    };
    unsafe { FreeMibTable(table.cast()) };
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn record(pid: u32, size: u32, address: &[u8], len: usize) -> Vec<u8> {
        let mut data = [&pid.to_le_bytes()[..], &size.to_le_bytes(), address].concat();
        data.resize(len, 9);
        data
    }
    #[test]
    fn receive_events() {
        let v4 = record(7, 100, &[10, 0, 0, 1], 16);
        for id in [11, 43] {
            assert_eq!(received_bytes(id, 0, &v4), Some((7, 100)));
        }
        assert_eq!(received_bytes(10, 0, &v4), None);
        assert_eq!(received_bytes(11, 1, &v4), None);
        assert_eq!(received_bytes(11, 0, &v4[..15]), None);
        assert_eq!(received_bytes(27, 0, &v4), None);
        assert_eq!(
            received_bytes(11, 0, &record(7, 100, &[127, 0, 0, 1], 16)),
            None
        );
        assert_eq!(received_bytes(11, 0, &record(0, 100, &[10], 16)), None);
        assert_eq!(received_bytes(11, 0, &record(7, 0, &[10], 16)), None);
        let mut local = [0; 16];
        local[15] = 1;
        assert_eq!(received_bytes(27, 0, &record(7, 100, &local, 40)), None);
        assert_eq!(
            received_bytes(59, 0, &record(7, 100, &[9; 16], 40)),
            Some((7, 100))
        );
        assert_eq!(received_bytes(59, 0, &record(7, 100, &[9; 16], 39)), None);
    }
    #[test]
    fn publication_is_sorted_and_capped() {
        let traffic = Traffic::default();
        for pid in 1..=2000u32 {
            let data = record(pid, pid, &[10], 16);
            count(&traffic, 11, 0, &data);
            count(&traffic, 11, 0, &data);
        }
        let meter: Box<Meter> = unsafe { Box::new(std::mem::zeroed()) };
        publish(&traffic, &meter, 500);
        assert_eq!(meter.generation.load(SeqCst), 2);
        assert_eq!(meter.count.load(SeqCst), 1024);
        assert_eq!(meter.samples[0].pid.load(SeqCst), 2000);
        assert_eq!(meter.samples[0].bytes.load(SeqCst), 8000);
        assert_eq!(meter.samples[1023].pid.load(SeqCst), 977);
        publish(&traffic, &meter, 0);
        assert_eq!(meter.count.load(SeqCst), 0);
        assert_eq!(meter.generation.load(SeqCst), 4);
    }
    #[test]
    fn hardware_adapters_first() {
        let row = |up: bool, kind, flags, bytes| {
            let mut row: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
            row.OperStatus = if up { IfOperStatusUp } else { 2 };
            row.Type = kind;
            row.InterfaceAndOperStatusFlags._bitfield = flags;
            row.InOctets = bytes;
            row
        };
        let rows = [
            row(true, 6, 0, 1),
            row(true, 6, 1, 2),
            row(false, 6, 1, 3),
            row(true, 6, 3, 4),
            row(true, IF_TYPE_SOFTWARE_LOOPBACK, 1, 5),
        ];
        let bytes = |v: Vec<Counter>| v.iter().map(|c| c.bytes).collect::<Vec<_>>();
        assert_eq!(bytes(select(&rows, 128)), [2]);
        assert_eq!(bytes(select(&rows[..1], 128)), [1]);
        assert!(select(&rows, 0).is_empty());
    }
}

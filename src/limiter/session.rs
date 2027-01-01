// The normal-privilege side of the limiter: creates the shared block, starts the
// elevated worker and reads what it reports. Dropping a session stops the worker.
use super::shared::{self, MAX_SAMPLES, Shared, View, wide};
use std::{
    os::windows::io::OwnedHandle,
    sync::atomic::Ordering::{Acquire, Relaxed, SeqCst},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError, INVALID_HANDLE_VALUE, MAX_PATH},
    System::{
        LibraryLoader::GetModuleFileNameW,
        Memory::{CreateFileMappingW, PAGE_READWRITE},
        SystemInformation::GetTickCount,
        Threading::GetCurrentProcessId,
    },
    UI::{
        Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
        WindowsAndMessaging::SW_HIDE,
    },
};

/// The shared block of one session. Setting the rate to zero on drop tells the worker to end.
struct Block {
    data: View,
    _mapping: OwnedHandle,
}
impl Block {
    /// Creates the block under a new name and describes the request in it.
    fn create(key: &str, image: &str, rate: i64, pid: u32, created: u64) -> Option<Self> {
        let name = shared::channel(key);
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                size_of::<Shared>() as u32,
                name.as_ptr(),
            )
        };
        // Read at once: someone else's mapping of this name must not be used.
        let error = unsafe { GetLastError() };
        let mapping = shared::owned(handle)?;
        if error == ERROR_ALREADY_EXISTS {
            return None;
        }
        let block = Self {
            data: View::map(&mapping)?,
            _mapping: mapping,
        };
        let data = &block.data;
        data.owner.store(unsafe { GetCurrentProcessId() }, SeqCst);
        data.rate.store(rate, SeqCst);
        data.target.store(pid, SeqCst);
        data.created.store(created, SeqCst);
        let name: Vec<u16> = image.encode_utf16().take_while(|&c| c != 0).collect();
        if name.len() >= MAX_PATH as usize {
            return None;
        }
        for (to, from) in data.image.iter().zip(name.into_iter().chain([0])) {
            to.store(from, SeqCst);
        }
        Some(block)
    }
}
impl Drop for Block {
    fn drop(&mut self) {
        self.data.rate.store(0, SeqCst);
    }
}

/// Starts this executable again as administrator, hidden, as the limiter worker.
fn elevate(key: &str, rate: i64) -> Option<OwnedHandle> {
    let mut exe = vec![0u16; 32768];
    if unsafe { GetModuleFileNameW(std::ptr::null_mut(), exe.as_mut_ptr(), 32768) } == 0 {
        return None;
    }
    let mut args = format!("--limiter {key}");
    if rate < 0 {
        args += " monitor";
    }
    let args = wide(&args);
    let verb = wide("runas");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: verb.as_ptr(),
        lpFile: exe.as_ptr(),
        lpParameters: args.as_ptr(),
        nShow: SW_HIDE,
        ..Default::default()
    };
    // The strings above outlive the call, which SEE_MASK_NOASYNC completes before returning.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return None;
    }
    shared::owned(info.hProcess)
}

/// A running worker. A negative rate asks it to measure traffic instead of limiting it.
pub struct Session {
    // Declared first so the worker sees rate zero before the process handle closes.
    block: Block,
    process: OwnedHandle,
}
impl Session {
    /// Asks for administrator approval; None if the worker did not start.
    pub fn start(key: &str, image: &str, rate: i64, pid: u32, created: u64) -> Option<Self> {
        let block = Block::create(key, image, rate, pid, created)?;
        let process = elevate(key, rate)?;
        Some(Self { block, process })
    }

    /// Passes the current rate on and returns the worker's status, or -1 once it has ended.
    pub fn poll(&self, rate: i64, bytes: &mut i64) -> i32 {
        if !shared::running(&self.process, 0) {
            return -1;
        }
        self.block.data.rate.store(rate, SeqCst);
        *bytes = self.block.data.total.load(SeqCst);
        self.block.data.status.load(SeqCst)
    }

    /// Fills `out` with (pid, bytes per second) and returns how many, -1 once the
    /// worker has ended, or -2 while there is no complete reading.
    pub fn rates(&self, out: &mut [(u32, u64)]) -> i32 {
        if !shared::running(&self.process, 0) {
            return -1;
        }
        read_rates(&self.block.data, out)
    }
}

/// Copies one consistent reading and marks that someone still wants readings.
fn read_rates(data: &Shared, out: &mut [(u32, u64)]) -> i32 {
    let meter = &data.meter;
    meter
        .heartbeat
        .store(unsafe { GetTickCount() } as i32, SeqCst);
    let before = meter.generation.load(SeqCst);
    if before == 0 || before % 2 != 0 {
        return -2;
    }
    let n = (meter.count.load(Relaxed) as usize)
        .min(out.len())
        .min(MAX_SAMPLES);
    for (to, from) in out.iter_mut().zip(&meter.samples[..n]) {
        *to = (from.pid.load(Relaxed), from.bytes.load(Relaxed));
    }
    std::sync::atomic::fence(Acquire);
    if before == meter.generation.load(SeqCst) {
        n as i32
    } else {
        -2
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn block_is_exclusive_and_readable() {
        let key = uuid::Uuid::new_v4().to_string();
        let block = Block::create(&key, "chrome.exe", 5000, 7, 9).unwrap();
        assert!(Block::create(&key, "other.exe", 1, 0, 0).is_none());
        assert_eq!(block.data.owner.load(SeqCst), std::process::id());
        assert_eq!(block.data.rate.load(SeqCst), 5000);
        let mut out = [(0, 0); 4];
        assert_eq!(read_rates(&block.data, &mut out), -2);
        assert_ne!(block.data.meter.heartbeat.load(SeqCst), 0);
        block.data.meter.count.store(9, SeqCst);
        block.data.meter.samples[3].pid.store(42, SeqCst);
        block.data.meter.generation.store(3, SeqCst);
        assert_eq!(read_rates(&block.data, &mut out), -2);
        block.data.meter.generation.store(4, SeqCst);
        assert_eq!(read_rates(&block.data, &mut out), 4);
        assert_eq!(out[3], (42, 0));
        drop(block);
        // The name is free again once the block is gone.
        assert!(Block::create(&key, &"x".repeat(260), 1, 0, 0).is_none());
        assert!(Block::create(&key, &"x".repeat(259), 1, 0, 0).is_some());
    }
}

// The block of memory shared by QUANT and its elevated limiter worker, and what identifies a process.
// The layout, name and access rights are the contract between the two processes.
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::atomic::{AtomicI32, AtomicI64, AtomicU16, AtomicU32, AtomicU64},
};
use windows_sys::Win32::{
    Foundation::{FILETIME, HANDLE, MAX_PATH, WAIT_TIMEOUT},
    System::{
        Memory::{FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, UnmapViewOfFile},
        Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
        },
    },
};

pub const MAX_SAMPLES: usize = 1024;

/// Received bytes per second of one process.
#[repr(C)]
pub struct Sample {
    pub pid: AtomicU32,
    pub reserved: AtomicU32,
    pub bytes: AtomicU64,
}
/// The measurements, guarded by `generation`: odd while the worker writes them.
#[repr(C)]
pub struct Meter {
    pub generation: AtomicI32,
    pub heartbeat: AtomicI32,
    pub count: AtomicU32,
    pub samples: [Sample; MAX_SAMPLES],
}
/// Everything the two processes tell each other. All fields are atomic because
/// the other process changes them at any time.
#[repr(C)]
pub struct Shared {
    pub rate: AtomicI64,
    pub total: AtomicI64,
    pub status: AtomicI32,
    pub owner: AtomicU32,
    pub image: [AtomicU16; MAX_PATH as usize],
    pub target: AtomicU32,
    pub created: AtomicU64,
    pub meter: Meter,
}

/// The name of the mapping for one session key.
pub fn channel(key: &str) -> Vec<u16> {
    wide(&format!(r"Local\QuantLimiter-{key}"))
}
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
/// Takes ownership of a handle, if the call that made it succeeded.
pub fn owned(handle: HANDLE) -> Option<OwnedHandle> {
    (!handle.is_null() && handle as isize != -1)
        .then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
}
/// Whether a process is still running; needs a handle with the right to wait.
pub fn running(process: &OwnedHandle, wait_ms: u32) -> bool {
    unsafe { WaitForSingleObject(process.as_raw_handle(), wait_ms) == WAIT_TIMEOUT }
}

/// A mapped view of the shared block, unmapped on drop.
pub struct View(MEMORY_MAPPED_VIEW_ADDRESS);
impl View {
    /// Maps the whole block of an open mapping.
    pub fn map(mapping: &OwnedHandle) -> Option<Self> {
        let view = unsafe {
            MapViewOfFile(
                mapping.as_raw_handle(),
                FILE_MAP_ALL_ACCESS,
                0,
                0,
                size_of::<Shared>(),
            )
        };
        (!view.Value.is_null()).then_some(Self(view))
    }
}
impl std::ops::Deref for View {
    type Target = Shared;
    fn deref(&self) -> &Shared {
        // The view is page aligned, has the size of Shared and lives as long as self.
        unsafe { &*self.0.Value.cast::<Shared>() }
    }
}
impl Drop for View {
    fn drop(&mut self) {
        unsafe { UnmapViewOfFile(self.0) };
    }
}

/// The creation time of a process, which together with its id names one instance. 0 if unknown.
pub fn created_at(process: &OwnedHandle) -> u64 {
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    let ok = unsafe {
        GetProcessTimes(
            process.as_raw_handle(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return 0;
    }
    (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime)
}
/// The creation time of the process with this id, or 0.
pub fn birth(pid: u32) -> u64 {
    owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })
        .map_or(0, |process| created_at(&process))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;
    #[test]
    fn layout_is_fixed() {
        assert_eq!(size_of::<Sample>(), 16);
        assert_eq!(size_of::<Meter>(), 16400);
        assert_eq!(offset_of!(Meter, samples), 16);
        assert_eq!(size_of::<Shared>(), 16960);
        assert_eq!(
            [
                offset_of!(Shared, rate),
                offset_of!(Shared, total),
                offset_of!(Shared, status),
                offset_of!(Shared, owner),
                offset_of!(Shared, image),
                offset_of!(Shared, target),
                offset_of!(Shared, created),
                offset_of!(Shared, meter),
            ],
            [0, 8, 16, 20, 24, 544, 552, 560]
        );
    }
    #[test]
    fn process_instances() {
        let own = birth(std::process::id());
        assert_ne!(own, 0);
        assert_eq!(birth(std::process::id()), own);
        assert_eq!(birth(0), 0);
    }
}

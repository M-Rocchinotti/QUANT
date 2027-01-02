//! Programs which end together, also when QUANT crashes or is closed. Otherwise
//! FFmpeg would go on with a video that nobody waits for.
use super::{Result, err};
use std::{os::windows::io::AsRawHandle, process::Child};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::JobObjects::*,
};

/// A job object of Windows. Programs started by its members belong to it, too.
pub struct Group(isize);
impl Group {
    pub fn new() -> Result<Self> {
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(err(std::io::Error::last_os_error()));
            }
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = size_of_val(&limits) as u32;
            SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size);
            Ok(Self(job as isize))
        }
    }
    pub fn add(&self, child: &Child) {
        unsafe { AssignProcessToJobObject(self.0 as HANDLE, child.as_raw_handle()) };
    }
    /// Ends every program of the group.
    pub fn end(&self) {
        unsafe { TerminateJobObject(self.0 as HANDLE, 1) };
    }
    /// Programs of the group that still run.
    pub fn running(&self) -> u32 {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let size = size_of_val(&info) as u32;
        let info_at = (&raw mut info).cast();
        unsafe { QueryInformationJobObject(self.0 as HANDLE, JobObjectBasicAccountingInformation, info_at, size, std::ptr::null_mut()) };
        info.ActiveProcesses
    }
}
impl Drop for Group {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0 as HANDLE) };
    }
}

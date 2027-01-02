//! Starts the helper programs of one job and stops all of them at once.
//! A Windows job object holds them, so none stays behind when QUANT ends.
use quant::engine::Result;
use quant::engine::{err, hidden};
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    os::windows::io::AsRawHandle,
    path::Path,
    process::{Child, Command},
    sync::atomic::{AtomicBool, Ordering::SeqCst},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::JobObjects::*,
};

/// The cancel switch of one job and the group of its programs.
pub struct Stop {
    cancelled: AtomicBool,
    group: isize,
}
impl Stop {
    pub fn new() -> Result<Self> {
        unsafe {
            let group = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if group.is_null() {
                return Err(err(std::io::Error::last_os_error()));
            }
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = size_of_val(&limits) as u32;
            SetInformationJobObject(group, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size);
            Ok(Self { cancelled: AtomicBool::new(false), group: group as isize })
        }
    }
    /// Kills every program of the job. Blocked pipes then end by themselves.
    pub fn cancel(&self) {
        self.cancelled.store(true, SeqCst);
        unsafe { TerminateJobObject(self.group as HANDLE, 1) };
    }
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(SeqCst)
    }
    /// Programs of the job that still run.
    #[cfg(test)]
    pub fn running(&self) -> u32 {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let size = size_of_val(&info) as u32;
        unsafe { QueryInformationJobObject(self.group as HANDLE, JobObjectBasicAccountingInformation, (&raw mut info).cast(), size, std::ptr::null_mut()) };
        info.ActiveProcesses
    }
    pub fn check(&self) -> Result<()> {
        if self.cancelled() { Err("Cancelled".into()) } else { Ok(()) }
    }
    /// Starts a program inside the group.
    pub fn spawn(&self, mut cmd: Command) -> Result<Proc> {
        self.check()?;
        let child = cmd.spawn().map_err(|e| format!("{}: {e}", cmd.get_program().to_string_lossy()))?;
        unsafe { AssignProcessToJobObject(self.group as HANDLE, child.as_raw_handle()) };
        let child = Proc(child);
        // A cancel may have come between the check and the assignment.
        self.check()?;
        Ok(child)
    }
}
impl Drop for Stop {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.group as HANDLE) };
    }
}

/// A running program. It is never left behind.
pub struct Proc(pub Child);
impl Proc {
    /// Waits for the end and says whether the program reported success.
    pub fn wait(&mut self) -> Result<bool> {
        Ok(self.0.wait().map_err(err)?.success())
    }
}
impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A command without a window and without input.
pub fn command(program: &Path) -> Command {
    hidden(Command::new(program))
}
/// A file for the messages of a program, so no pipe can fill up and stall it.
pub fn log_file(path: &Path) -> Result<fs::File> {
    fs::File::create(path).map_err(err)
}
/// The last `most` bytes of a log as text.
pub fn tail(path: &Path, most: u64) -> String {
    let mut data = Vec::new();
    if let Ok(mut file) = fs::File::open(path) {
        let length = file.metadata().map_or(0, |m| m.len());
        let _ = file.seek(SeekFrom::Start(length.saturating_sub(most)));
        let _ = file.read_to_end(&mut data);
    }
    String::from_utf8_lossy(&data).into_owned()
}
/// Runs `work` on its own thread and wakes the window with the answer.
pub fn ask<T: Send + 'static>(
    ctx: &eframe::egui::Context,
    work: impl FnOnce() -> T + Send + 'static,
) -> (std::sync::mpsc::Receiver<T>, std::thread::JoinHandle<()>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let ctx = ctx.clone();
    let thread = std::thread::spawn(move || {
        let _ = tx.send(work());
        ctx.request_repaint();
    });
    (rx, thread)
}

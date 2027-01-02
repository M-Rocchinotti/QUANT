//! Starts the helper programs of one job and stops all of them at once.
//! A Windows job object holds them, so none stays behind when QUANT ends.
use quant::engine::Result;
use quant::engine::{err, group::Group, hidden};
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::Path,
    process::{Child, Command},
    sync::atomic::{AtomicBool, Ordering::SeqCst},
};

/// The cancel switch of one job and the group of its programs.
pub struct Stop {
    cancelled: AtomicBool,
    group: Group,
}
impl Stop {
    pub fn new() -> Result<Self> {
        Ok(Self { cancelled: AtomicBool::new(false), group: Group::new()? })
    }
    /// Kills every program of the job. Blocked pipes then end by themselves.
    pub fn cancel(&self) {
        self.cancelled.store(true, SeqCst);
        self.group.end();
    }
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(SeqCst)
    }
    /// Programs of the job that still run.
    #[cfg(test)]
    pub fn running(&self) -> u32 {
        self.group.running()
    }
    pub fn check(&self) -> Result<()> {
        if self.cancelled() { Err("Cancelled".into()) } else { Ok(()) }
    }
    /// Starts a program inside the group.
    pub fn spawn(&self, mut cmd: Command) -> Result<Proc> {
        self.check()?;
        let child = cmd.spawn().map_err(|e| format!("{}: {e}", cmd.get_program().to_string_lossy()))?;
        self.group.add(&child);
        let child = Proc(child);
        // A cancel may have come between the check and the assignment.
        self.check()?;
        Ok(child)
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

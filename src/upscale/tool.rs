//! Video2X itself: its command line, what its messages mean and how it runs.
use super::{
    Result,
    process::{Stop, command, log_file, tail},
};
use quant::engine::err;
use std::{path::Path, time::Duration};
use windows_sys::Win32::System::Diagnostics::Debug::{
    GetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Fast,
    Detailed,
    Drawings,
}
impl Kind {
    pub const ALL: [Self; 3] = [Self::Fast, Self::Detailed, Self::Drawings];
    /// How much the model enlarges. The detailed one only knows 4x and is
    /// scaled down afterwards.
    pub fn factor(self, scale: u32) -> u32 {
        if self == Self::Detailed { 4 } else { scale }
    }
}

/// Arguments for one run. Videos come out as lossless-looking RGB and pictures
/// as PNG, because Video2X shifts the colours when it handles YUV.
pub fn arguments(kind: Kind, scale: u32, input: &str, output: &str, picture: bool) -> Vec<String> {
    let scale = kind.factor(scale).to_string();
    let model: &[&str] = match kind {
        Kind::Fast => &["-p", "realesrgan", "--realesrgan-model", "realesr-animevideov3"],
        Kind::Detailed => &["-p", "realesrgan", "--realesrgan-model", "realesrgan-plus"],
        Kind::Drawings => &["-p", "realcugan", "-n", "0", "--realcugan-model", "models-se"],
    };
    let format: &[&str] = if picture {
        &["-c", "png", "--pix-fmt", "rgb24"]
    } else {
        &["-c", "libx264rgb", "--pix-fmt", "bgr0", "-e", "crf=8", "-e", "preset=veryfast"]
    };
    let mut args = vec!["-i", input, "-o", output, "-s", &scale];
    args.extend(model.iter().chain(format));
    args.into_iter().map(String::from).collect()
}
/// Video2X crashes when it exits after a good run, so its exit code says
/// nothing. This line does, together with a check of the output.
pub fn succeeded(log: &str) -> bool {
    log.contains("Output written to")
}
/// The line of a log that says most about a failure.
pub fn reason(log: &str) -> String {
    let lines = || log.split(['\r', '\n']).map(str::trim).filter(|l| !l.is_empty() && !l.contains("frame="));
    let line = lines()
        .find(|l| l.contains("[error]") || l.contains("[critical]"))
        .or_else(|| lines().next_back())
        .unwrap_or("Video2X");
    // The time in front of a message helps nobody.
    let line = line.find("] [").map_or(line, |at| &line[at + 2..]);
    line.chars().take(300).collect()
}
/// The number of finished frames in the newest progress line.
pub fn progress(log: &str) -> Option<u64> {
    let (_, rest) = log.rsplit_once("frame=")?;
    rest.split_once('/')?.0.parse().ok()
}
/// True when the list of `--list-devices` has a real graphics card.
pub fn has_card(list: &str) -> bool {
    list.contains("Type: Discrete GPU") || list.contains("Type: Integrated GPU") || list.contains("Type: Virtual GPU")
}
/// Windows would report the crash at the end of Video2X. Programs started by
/// QUANT inherit this setting.
pub fn quiet_crashes() {
    unsafe { SetErrorMode(GetErrorMode() | SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
}
/// Asks Video2X whether this PC has a graphics card with Vulkan.
pub fn find_card(program: &Path) -> Result<bool> {
    quiet_crashes();
    let output = command(program).arg("--list-devices").output().map_err(err)?;
    Ok(has_card(&String::from_utf8_lossy(&output.stdout)))
}
/// Runs Video2X in `dir` and reports finished frames. Returns its messages.
pub fn run(stop: &Stop, program: &Path, dir: &Path, args: &[String], mut frames: impl FnMut(u64)) -> Result<String> {
    quiet_crashes();
    let path = dir.join("video2x.log");
    let log = log_file(&path)?;
    let mut cmd = command(program);
    cmd.current_dir(dir).args(args).stdout(log.try_clone().map_err(err)?).stderr(log);
    let mut child = stop.spawn(cmd)?;
    while child.0.try_wait().map_err(err)?.is_none() {
        if let Some(done) = progress(&tail(&path, 400)) {
            frames(done);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    stop.check()?;
    Ok(tail(&path, 64_000))
}
#[test]
fn command_lines() {
    let line = |kind, scale, picture| arguments(kind, scale, "a.mkv", "b.mp4", picture).join(" ");
    assert_eq!(line(Kind::Fast, 3, false), "-i a.mkv -o b.mp4 -s 3 -p realesrgan --realesrgan-model realesr-animevideov3 -c libx264rgb --pix-fmt bgr0 -e crf=8 -e preset=veryfast");
    assert_eq!(line(Kind::Detailed, 2, true), "-i a.mkv -o b.mp4 -s 4 -p realesrgan --realesrgan-model realesrgan-plus -c png --pix-fmt rgb24");
    assert_eq!(line(Kind::Drawings, 2, true), "-i a.mkv -o b.mp4 -s 2 -p realcugan -n 0 --realcugan-model models-se -c png --pix-fmt rgb24");
}
#[test]
fn messages_of_video2x() {
    let good = "[2027-01-01 21:37:25] [info] Processing file: in.mkv\r\n\r\u{1b}[Kframe=7/60 (11.67%); fps=1\r\u{1b}[Kframe=19/60 (31.67%)\r\nOutput written to: out.mkv\r\n";
    assert!(succeeded(good));
    assert_eq!(progress(good), Some(19));
    let bad = "[2027-01-01 21:37:25] [info] Processing file: in.mkv\n[2027-01-01 21:37:26] [critical] Failed to open input file\n[2027-01-01 21:37:26] [info] bye\n";
    assert!(!succeeded(bad));
    assert_eq!(reason(bad), "[critical] Failed to open input file");
    assert_eq!(progress(bad), None);
    assert_eq!(reason(""), "Video2X");
    assert!(has_card("0. NVIDIA GeForce RTX 5080\n\tType: Discrete GPU\n"));
    assert!(!has_card("0. llvmpipe\n\tType: CPU\n"));
}

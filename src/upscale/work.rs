//! One file from start to result, and the sizes shared by pictures and videos.
use super::{Result, picture, probe, process::Stop, tool::Kind, video};
use quant::engine::err;
use std::{
    path::{Path, PathBuf},
    sync::atomic::AtomicU64,
};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

/// What the user chose.
pub struct Job {
    pub program: PathBuf,
    pub kind: Kind,
    pub scale: u32,
    /// The output folder of QUANT.
    pub output: PathBuf,
    /// Length of one piece of a video.
    pub piece_seconds: f64,
    pub en: bool,
}
/// Finished and expected frames of the current file, and the number of the file.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub file: AtomicU64,
}
pub fn is_picture(path: &Path) -> bool {
    let ext = path.extension().unwrap_or_default().to_ascii_lowercase();
    matches!(ext.to_str(), Some("png" | "jpg" | "jpeg" | "webp" | "bmp"))
}
/// Video2X is only exact for sizes that are a multiple of 8.
pub fn padded(n: u32) -> u32 {
    n.div_ceil(8) * 8
}
/// The size of the result. A video needs even numbers.
pub fn result_size(width: u32, height: u32, scale: u32, video: bool) -> (u32, u32) {
    let side = |n: u32| {
        let n = n.saturating_mul(scale);
        if video { n.saturating_add(n % 2) } else { n }
    };
    (side(width), side(height))
}
/// Copies a frame into a larger one and repeats its right and bottom edge.
pub fn pad(frame: &[u8], width: usize, channels: usize, out: &mut [u8], out_width: usize) {
    let (from, to) = (width * channels, out_width * channels);
    let height = frame.len() / from;
    for (y, row) in out.chunks_exact_mut(to).enumerate() {
        let source = &frame[y.min(height - 1) * from..][..from];
        row[..from].copy_from_slice(source);
        for pixel in row[from..].chunks_exact_mut(channels) {
            pixel.copy_from_slice(&source[from - channels..]);
        }
    }
}
/// The name of the result, without the folder.
pub fn result_name(source: &Path, scale: u32, ext: &str) -> String {
    let stem: String = source.file_stem().unwrap_or_default().to_string_lossy().chars().take(80).collect();
    format!("{stem} {scale}x.{ext}")
}
/// A hidden folder next to the result for everything temporary.
pub fn workdir(dir: &Path) -> Result<tempfile::TempDir> {
    std::fs::create_dir_all(dir).map_err(err)?;
    tempfile::Builder::new().prefix(".quant-").tempdir_in(dir).map_err(err)
}
/// Refuses to start when the drive can't take the result.
pub fn needs_space(dir: &Path, bytes: u64, en: bool) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    let known = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) } != 0;
    if known && free < bytes {
        let text = crate::layout::tr(en, "Na disku není dost místa. Potřeba je asi", "Not enough disk space. It needs about");
        return Err(format!("{text} {} MB.", bytes / 1_000_000 + 1));
    }
    Ok(())
}
/// Enlarges one file and returns the new one. The original stays as it is.
pub fn enlarge(stop: &Stop, job: &Job, source: &Path, progress: &Progress) -> Result<PathBuf> {
    if is_picture(source) {
        return picture::enlarge(stop, job, source);
    }
    let info = probe::read(source, job.en)?;
    video::enlarge(stop, job, source, &info, progress)
}
#[test]
fn sizes() {
    assert_eq!((padded(321), padded(320), padded(1)), (328, 320, 8));
    assert_eq!(result_size(321, 201, 3, true), (964, 604));
    assert_eq!(result_size(321, 201, 3, false), (963, 603));
    assert_eq!(result_size(320, 180, 2, true), (640, 360));
}
#[test]
fn padding_repeats_the_edge() {
    // Two by two pixels of two channels become four by three.
    let mut out = [0; 24];
    pad(&[1, 2, 3, 4, 5, 6, 7, 8], 2, 2, &mut out, 4);
    assert_eq!(out, [1, 2, 3, 4, 3, 4, 3, 4, 5, 6, 7, 8, 7, 8, 7, 8, 5, 6, 7, 8, 7, 8, 7, 8]);
}
#[test]
fn names_and_kinds_of_files() {
    assert!(is_picture(Path::new("a.JPG")) && !is_picture(Path::new("a.mp4")) && !is_picture(Path::new("png")));
    assert_eq!(result_name(Path::new(r"C:\x\Léto 夏.mov"), 2, "mp4"), "Léto 夏 2x.mp4");
}

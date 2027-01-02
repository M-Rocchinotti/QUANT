//! Downloads Video2X into the data folder of QUANT, checks it and unpacks it.
use super::{
    Result,
    process::{Stop, command, log_file, tail},
};
use quant::engine::err;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering::SeqCst},
    time::Duration,
};

/// One release archive.
pub struct Source<'a> {
    pub url: &'a str,
    pub size: u64,
    pub sha256: &'a str,
}
pub const RELEASE: Source = Source {
    url: "https://github.com/k4yt3x/video2x/releases/download/6.4.0/video2x-windows-amd64.zip",
    size: 196_989_277,
    sha256: "0337B6DCAE2BAD2FD13E43FBDB73EF728D2F6289F37CC3617E87AC3A1A5CF793",
};
pub const FOLDER: &str = "Video2X-6.4.0";

pub fn program(folder: &Path) -> PathBuf {
    folder.join("video2x.exe")
}
/// The folder gets its name only when everything is in it.
pub fn installed(folder: &Path) -> bool {
    program(folder).is_file() && folder.join("models").is_dir()
}
fn system32(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default()).join("System32").join(name)
}
/// True when the file has this SHA-256. It is read piece by piece.
pub fn matches(file: &Path, sha256: &str) -> Result<bool> {
    let mut hash = Sha256::new();
    std::io::copy(&mut fs::File::open(file).map_err(err)?, &mut hash).map_err(err)?;
    Ok(format!("{:X}", hash.finalize()) == sha256)
}
/// Takes only what Video2X needs to run, without headers and import libraries.
/// The archive is `video2x.zip` in `dir`, the files go into `dir/app`.
///
/// curl and tar get plain names and run in `dir`: they can't read every
/// character of a Windows user name from their arguments.
pub fn unpack(stop: &Stop, dir: &Path) -> Result<()> {
    fs::create_dir_all(dir.join("app")).map_err(err)?;
    let log = dir.join("tar.log");
    let mut cmd = command(&system32("tar.exe"));
    cmd.current_dir(dir).args(["-xf", "video2x.zip", "-C", "app", "*.dll", "video2x.exe", "models"]).stderr(log_file(&log)?);
    if !stop.spawn(cmd)?.wait()? {
        stop.check()?;
        return Err(tail(&log, 300));
    }
    Ok(())
}
/// Downloads, verifies and unpacks. `percent` follows the download.
pub fn install(stop: &Stop, source: &Source, folder: &Path, percent: &AtomicU64, en: bool) -> Result<()> {
    let t = |c, e| crate::layout::tr(en, c, e);
    let parent = folder.parent().ok_or("Folder")?;
    fs::create_dir_all(parent).map_err(err)?;
    // A download which was cut off.
    quant::engine::sweep(parent, Duration::from_secs(3600));
    let temp = tempfile::Builder::new().prefix(".quant-").tempdir_in(parent).map_err(err)?;
    let (archive, log) = (temp.path().join("video2x.zip"), temp.path().join("curl.log"));
    let mut get = command(&system32("curl.exe"));
    get.args(["-q", "--fail", "--silent", "--show-error", "--location", "--retry", "2", "--connect-timeout", "30"])
        // Give up on a dead line, but not on a slow one.
        .args(["--speed-limit", "1000", "--speed-time", "60"])
        .args(["--proto", if cfg!(test) { "=https,file" } else { "=https" }])
        .args(["-o", "video2x.zip", source.url])
        .current_dir(temp.path())
        .stderr(log_file(&log)?);
    let mut child = stop.spawn(get)?;
    let status = loop {
        if let Some(status) = child.0.try_wait().map_err(err)? {
            break status;
        }
        let got = fs::metadata(&archive).map_or(0, |m| m.len());
        percent.store((got * 100 / source.size.max(1)).min(99), SeqCst);
        std::thread::sleep(Duration::from_millis(150));
    };
    stop.check()?;
    if !status.success() {
        return Err(format!("{} {}", t("Stažení se nepovedlo.", "The download failed."), tail(&log, 300).trim()));
    }
    percent.store(100, SeqCst);
    if !matches(&archive, source.sha256)? {
        return Err(t("Stažený soubor je poškozený (SHA-256). Zkus to znovu.", "The downloaded file is damaged (SHA-256). Try again.").into());
    }
    unpack(stop, temp.path())?;
    let app = temp.path().join("app");
    if !installed(&app) {
        return Err(t("V archivu chybí Video2X.", "Video2X is missing in the archive.").into());
    }
    stop.check()?;
    if folder.exists() {
        fs::remove_dir_all(folder).map_err(err)?;
    }
    fs::rename(app, folder).map_err(err)
}
#[test]
fn only_the_exact_file_is_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a");
    fs::write(&file, "abc").unwrap();
    assert!(matches(&file, "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD").unwrap());
    assert!(!matches(&file, RELEASE.sha256).unwrap());
}
#[test]
fn only_the_needed_files_are_unpacked() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("složka č 夏");
    fs::create_dir(&work).unwrap();
    let source = dir.path().join("in");
    let files = ["video2x.exe", "ncnn.dll", "ncnn.lib", "include/a.h", "cmake/b.cmake", "models/m/x.bin"];
    for name in files {
        let path = source.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, name).unwrap();
    }
    let archive = dir.path().join("a.zip");
    let mut pack = command(&system32("tar.exe"));
    pack.current_dir(&source).args(["-a", "-cf"]).arg(&archive).args(["video2x.exe", "ncnn.dll", "ncnn.lib", "include", "cmake", "models"]);
    assert!(pack.status().unwrap().success());
    fs::rename(archive, work.join("video2x.zip")).unwrap();
    unpack(&Stop::new().unwrap(), &work).unwrap();
    let out = work.join("app");
    let kept: Vec<_> = files.into_iter().filter(|name| out.join(name).is_file()).collect();
    assert_eq!(kept, ["video2x.exe", "ncnn.dll", "models/m/x.bin"]);
    assert!(installed(&out));
}

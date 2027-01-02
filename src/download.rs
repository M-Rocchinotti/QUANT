//! Downloads a program release into the data folder of QUANT, checks its
//! SHA-256 and unpacks it. The upscaler and the phone tool share it.
use crate::process_group::{Stop, command, log_file, tail};
use quant::engine::{Result, err};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering::SeqCst},
    time::Duration,
};

/// One release archive and what is taken out of it.
pub struct Source<'a> {
    pub name: &'a str,
    pub url: &'a str,
    pub size: u64,
    pub sha256: &'a str,
    /// Arguments of tar after the archive, which choose the files.
    pub take: &'a [&'a str],
    /// True when a folder holds the whole program.
    pub complete: fn(&Path) -> bool,
}
fn system32(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default()).join("System32").join(name)
}
/// True when the file has this SHA-256. It is read piece by piece.
pub fn matches(file: &Path, sha256: &str) -> Result<bool> {
    let mut hash = Sha256::new();
    std::io::copy(&mut fs::File::open(file).map_err(err)?, &mut hash).map_err(err)?;
    Ok(format!("{:X}", hash.finalize()).eq_ignore_ascii_case(sha256))
}
/// The archive is `release.zip` in `dir`, the files go into `dir/app`.
///
/// curl and tar get plain names and run in `dir`: they can't read every
/// character of a Windows user name from their arguments.
pub fn unpack(stop: &Stop, dir: &Path, take: &[&str]) -> Result<()> {
    fs::create_dir_all(dir.join("app")).map_err(err)?;
    let log = dir.join("tar.log");
    let mut cmd = command(&system32("tar.exe"));
    cmd.current_dir(dir).args(["-xf", "release.zip", "-C", "app"]).args(take).stderr(log_file(&log)?);
    if !stop.spawn(cmd)?.wait()? {
        stop.check()?;
        return Err(tail(&log, 300));
    }
    Ok(())
}
/// Downloads, verifies and unpacks. `percent` follows the download. The folder
/// gets its name only when everything is in it.
pub fn install(stop: &Stop, source: &Source, folder: &Path, percent: &AtomicU64, en: bool) -> Result<()> {
    let t = |c, e| crate::layout::tr(en, c, e);
    let parent = folder.parent().ok_or("Folder")?;
    fs::create_dir_all(parent).map_err(err)?;
    // A download which was cut off.
    quant::engine::sweep(parent, Duration::from_secs(3600));
    let temp = tempfile::Builder::new().prefix(".quant-").tempdir_in(parent).map_err(err)?;
    let (archive, log) = (temp.path().join("release.zip"), temp.path().join("curl.log"));
    let mut get = command(&system32("curl.exe"));
    get.args(["-q", "--fail", "--silent", "--show-error", "--location", "--retry", "2", "--connect-timeout", "30"])
        // Give up on a dead line, but not on a slow one.
        .args(["--speed-limit", "1000", "--speed-time", "60"])
        .args(["--proto", if cfg!(test) { "=https,file" } else { "=https" }])
        .args(["-o", "release.zip", source.url])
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
    unpack(stop, temp.path(), source.take)?;
    let app = temp.path().join("app");
    if !(source.complete)(&app) {
        return Err(format!("{} {}.", t("V archivu chybí", "The archive is missing"), source.name));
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
    assert!(matches(&file, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad").unwrap());
    assert!(!matches(&file, "00").unwrap());
}

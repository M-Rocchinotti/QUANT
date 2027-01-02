//! The Video2X release which QUANT downloads into its own folder.
use std::path::{Path, PathBuf};
pub use crate::download::{Source, install};

pub const RELEASE: Source = Source {
    name: "Video2X",
    url: "https://github.com/k4yt3x/video2x/releases/download/6.4.0/video2x-windows-amd64.zip",
    size: 196_989_277,
    sha256: "0337B6DCAE2BAD2FD13E43FBDB73EF728D2F6289F37CC3617E87AC3A1A5CF793",
    // Only what Video2X needs to run, without headers and import libraries.
    take: &["*.dll", "video2x.exe", "models"],
    complete: installed,
};
pub const FOLDER: &str = "Video2X-6.4.0";

pub fn program(folder: &Path) -> PathBuf {
    folder.join("video2x.exe")
}
pub fn installed(folder: &Path) -> bool {
    program(folder).is_file() && folder.join("models").is_dir()
}
#[test]
fn only_the_needed_files_are_unpacked() {
    use crate::{download::unpack, process_group::{Stop, command}};
    use std::fs;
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
    let mut pack = command(Path::new("tar.exe"));
    pack.current_dir(&source).args(["-a", "-cf"]).arg(&archive).args(["video2x.exe", "ncnn.dll", "ncnn.lib", "include", "cmake", "models"]);
    assert!(pack.status().unwrap().success());
    fs::rename(archive, work.join("release.zip")).unwrap();
    unpack(&Stop::new().unwrap(), &work, RELEASE.take).unwrap();
    let out = work.join("app");
    let kept: Vec<_> = files.into_iter().filter(|name| out.join(name).is_file()).collect();
    assert_eq!(kept, ["video2x.exe", "ncnn.dll", "models/m/x.bin"]);
    assert!(installed(&out));
}

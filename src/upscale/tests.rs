//! Real runs with Video2X on the graphics card of this PC. `QUANT_TEST_VIDEO2X`
//! names the folder of an unpacked Video2X, `QUANT_TEST_VIDEO2X_ZIP` the release
//! archive. Run with `--ignored --test-threads=1`.
use super::{
    Result, install,
    process::{Stop, command},
    tool::Kind,
    work::{self, Job, Progress},
};
use quant::engine::tool;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

fn video2x() -> PathBuf {
    install::program(Path::new(&std::env::var_os("QUANT_TEST_VIDEO2X").expect("QUANT_TEST_VIDEO2X")))
}
fn job(dir: &Path, kind: Kind, scale: u32) -> Job {
    Job { program: video2x(), kind, scale, output: dir.into(), piece_seconds: 0.7, en: true }
}
fn run(job: &Job, source: &Path) -> Result<PathBuf> {
    let started = Instant::now();
    let result = work::enlarge(&Stop::new().unwrap(), job, source, &Progress::default());
    println!("{:?} {}x {}: {:.1} s {result:?}", job.kind, job.scale, source.display(), started.elapsed().as_secs_f32());
    result
}
fn ffmpeg(args: &[&str], out: &Path) {
    let done = command(&tool("ffmpeg.exe")).args(["-v", "error", "-y"]).args(args).arg(out).status().unwrap();
    assert!(done.success(), "{args:?}");
}
fn probe(file: &Path, entries: &str) -> String {
    let out = command(&tool("ffprobe.exe")).args(["-v", "error", "-count_frames", "-show_entries", entries, "-of", "csv=p=0"]).arg(file).output().unwrap();
    String::from_utf8_lossy(&out.stdout).split_whitespace().collect::<Vec<_>>().join(" ")
}
/// Every frame as RGB at the given size.
fn frames(file: &Path, width: u32, height: u32) -> Vec<Vec<u8>> {
    let filter = format!("scale={width}:{height}:in_color_matrix=bt709:flags=area+accurate_rnd+full_chroma_int,format=rgb24");
    let out = command(&tool("ffmpeg.exe"))
        .args(["-v", "error", "-i"]).arg(file)
        .args(["-map", "0:V:0", "-vf", &filter, "-fps_mode", "passthrough", "-f", "rawvideo", "-"])
        .output()
        .unwrap();
    out.stdout.chunks_exact((width * height * 3) as usize).map(<[u8]>::to_vec).collect()
}
fn difference(a: &[u8], b: &[u8]) -> f64 {
    a.iter().zip(b).map(|(a, b)| f64::from(a.abs_diff(*b))).sum::<f64>() / a.len() as f64
}
/// Each result frame must look most like its own source frame.
fn same_frames(source: &Path, result: &Path, width: u32, height: u32) {
    let (a, b) = (frames(source, width, height), frames(result, width, height));
    assert_eq!(a.len(), b.len());
    let mut worst: f64 = 0.;
    for (i, frame) in b.iter().enumerate() {
        let own = difference(frame, &a[i]);
        worst = worst.max(own);
        for other in [i.wrapping_sub(1), i + 1] {
            assert!(a.get(other).is_none_or(|o| difference(frame, o) > own), "frame {i} looks like {other}");
        }
    }
    println!("{} frames in order, largest mean difference {worst:.1} of 255", b.len());
}
const H264: &[&str] = &["-c:v", "libx264", "-pix_fmt", "yuv420p", "-bf", "3", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709"];
fn lavfi(source: &str, extra: &[&str], out: &Path) {
    let mut args = vec!["-f", "lavfi", "-i", source];
    args.extend(extra);
    ffmpeg(&args, out);
}

#[test]
#[ignore = "Needs Video2X and a graphics card"]
fn video_keeps_frames_sound_and_colours() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("Zvětšení ü 夏 %d.mp4");
    let mut extra = vec!["-f", "lavfi", "-i", "sine=f=440:d=2", "-c:a", "aac", "-shortest"];
    extra.extend(H264);
    lavfi("testsrc2=s=320x180:r=30:d=2", &extra, &source);
    assert!(probe(&source, "stream=has_b_frames").starts_with('2'));
    let original = fs::read(&source).unwrap();
    let out = run(&job(dir.path(), Kind::Fast, 2), &source).unwrap();
    assert_eq!(out, dir.path().join("Videos").join("Zvětšení ü 夏 %d 2x.mp4"));
    assert_eq!(probe(&out, "stream=codec_name,width,height,nb_read_frames"), "h264,640,360,60 aac,87");
    let seconds = |file| probe(file, "format=duration").parse::<f64>().unwrap();
    assert!((seconds(&out) - seconds(&source)).abs() < 0.05);
    same_frames(&source, &out, 320, 180);
    assert_eq!(fs::read(&source).unwrap(), original);
    // A second run never replaces the first result.
    let second = run(&job(dir.path(), Kind::Fast, 2), &source).unwrap();
    assert_ne!(second, out);
    assert_eq!(fs::read_dir(dir.path().join("Videos")).unwrap().count(), 2);

    let bars = dir.path().join("bars.mp4");
    lavfi("smptehdbars=s=640x360:r=10:d=1", H264, &bars);
    for (kind, scale) in [(Kind::Fast, 2), (Kind::Drawings, 2), (Kind::Detailed, 2)] {
        let out = run(&job(dir.path(), kind, scale), &bars).unwrap();
        let (a, b) = (frames(&bars, 640, 360), frames(&out, 640, 360));
        assert_eq!((a.len(), b.len()), (10, 10));
        // The same frame as a PNG shows what the model itself does.
        let still = dir.path().join("still.png");
        image::save_buffer(&still, &a[5], 640, 360, image::ColorType::Rgb8).unwrap();
        let model = run(&job(dir.path(), kind, scale), &still).unwrap();
        let model = frames(&model, 640, 360).remove(0);
        // The middle of each large bar, away from the edges.
        let worst = |with: &[u8]| {
            (0..7)
                .flat_map(|bar| {
                    let at = (100 * 640 + 80 + bar * 69 + 34) * 3;
                    (0..3).map(move |c| at + c)
                })
                .map(|at| with[at].abs_diff(b[5][at]))
                .max()
                .unwrap()
        };
        println!("{kind:?}: largest colour difference {} to the source, {} to the model", worst(&a[5]), worst(&model));
        // The detailed model shifts strong colours by itself.
        assert!(worst(&a[5]) <= if kind == Kind::Detailed { 25 } else { 10 });
        assert!(worst(&model) <= 6);
    }
}
#[test]
#[ignore = "Needs Video2X and a graphics card"]
fn odd_and_rotated_videos() {
    let dir = tempfile::tempdir().unwrap();
    let odd = dir.path().join("odd.mkv");
    lavfi("testsrc=s=321x201:r=24:d=1", &["-c:v", "libx264", "-pix_fmt", "yuv444p", "-colorspace", "bt709"], &odd);
    let out = run(&job(dir.path(), Kind::Fast, 3), &odd).unwrap();
    assert_eq!(probe(&out, "stream=width,height,nb_read_frames"), "964,604,24");

    let flat = dir.path().join("flat.mp4");
    lavfi("testsrc2=s=320x180:r=30:d=1", H264, &flat);
    let turned = dir.path().join("turned.mp4");
    ffmpeg(&["-display_rotation", "90", "-i", flat.to_str().unwrap(), "-c", "copy"], &turned);
    let out = run(&job(dir.path(), Kind::Fast, 2), &turned).unwrap();
    assert_eq!(probe(&out, "stream=width,height,nb_read_frames"), "360,640,30");
    assert!(!probe(&out, "stream_side_data=rotation").contains("90"));
    same_frames(&turned, &out, 180, 320);

    let hdr = dir.path().join("hdr.mp4");
    lavfi("testsrc2=s=64x64:r=5:d=1", &["-vf", "format=yuv420p10le,setparams=color_trc=smpte2084", "-c:v", "libx264"], &hdr);
    assert!(run(&job(dir.path(), Kind::Fast, 2), &hdr).unwrap_err().contains("HDR"));
}
#[test]
#[ignore = "Needs Video2X and a graphics card"]
fn pictures_keep_size_and_transparency() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("průhledný 猫.png");
    // A red disc on nothing.
    let img = image::RgbaImage::from_fn(321, 201, |x, y| {
        let inside = (x as f32 - 160.).hypot(y as f32 - 100.) < 70.;
        image::Rgba(if inside { [220, 40, 40, 255] } else { [0, 0, 0, 0] })
    });
    img.save(&source).unwrap();
    for (kind, scale) in [(Kind::Fast, 2), (Kind::Detailed, 2), (Kind::Detailed, 3), (Kind::Drawings, 3)] {
        let out = run(&job(dir.path(), kind, scale), &source).unwrap();
        let big = image::open(&out).unwrap().into_rgba8();
        assert_eq!(big.dimensions(), (321 * scale, 201 * scale));
        assert_eq!(big.get_pixel(2, 2)[3], 0);
        let centre = big.get_pixel(160 * scale, 100 * scale).0;
        println!("{kind:?} {scale}x: centre {centre:?}");
        assert!(centre[3] == 255 && centre[0].abs_diff(220) <= 10 && centre[1].abs_diff(40) <= 10);
        // Just inside the edge there is no dark rim.
        assert!(big.get_pixel(160 * scale - 68 * scale, 100 * scale)[0] > 180);
    }
    // A photo without transparency stays opaque RGB.
    let photo = dir.path().join("photo.jpg");
    lavfi("testsrc2=s=200x120:d=1", &["-frames:v", "1"], &photo);
    let out = run(&job(dir.path(), Kind::Drawings, 4), &photo).unwrap();
    let big = image::open(out).unwrap();
    assert_eq!((big.width(), big.height(), big.color()), (800, 480, image::ColorType::Rgb8));
}
#[test]
#[ignore = "Needs Video2X and a graphics card"]
fn cancel_and_broken_files_leave_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("long.mp4");
    lavfi("testsrc2=s=640x360:r=30:d=2", H264, &source);
    let job = Job { piece_seconds: 10., ..job(dir.path(), Kind::Detailed, 2) };
    let stop = Arc::new(Stop::new().unwrap());
    let progress = Progress::default();
    let (result, took) = std::thread::scope(|scope| {
        let canceller = scope.spawn(|| {
            while progress.done.load(SeqCst) == 0 {
                std::thread::sleep(Duration::from_millis(50));
            }
            assert!(stop.running() > 0);
            let at = Instant::now();
            stop.cancel();
            at
        });
        let result = work::enlarge(&stop, &job, &source, &progress);
        (result, canceller.join().unwrap().elapsed())
    });
    println!("cancelled after {} of {} frames, done in {took:?}", progress.done.load(SeqCst), progress.total.load(SeqCst));
    assert!(result.is_err() && stop.cancelled());
    assert!(took < Duration::from_secs(5));
    assert_eq!(stop.running(), 0);
    assert_eq!(fs::read_dir(dir.path().join("Videos")).unwrap().count(), 0);

    for name in ["broken.mp4", "broken.png"] {
        let broken = dir.path().join(name);
        fs::write(&broken, b"this is no picture and no video").unwrap();
        let error = run(&job, &broken).unwrap_err();
        assert!(error.contains("can't be opened") || error.contains("format"), "{error}");
    }
    // Video2X failing is shown with its own message.
    let missing = Job { program: dir.path().join("video2x.exe"), ..job };
    assert!(run(&missing, &source).unwrap_err().contains("video2x"));
    assert_eq!(fs::read_dir(dir.path().join("Videos")).unwrap().count(), 0);
}
#[test]
#[ignore = "Needs the release archive and a graphics card"]
fn installs_from_the_release_archive() {
    let zip = std::env::var("QUANT_TEST_VIDEO2X_ZIP").expect("QUANT_TEST_VIDEO2X_ZIP");
    let url = format!("file:///{}", zip.replace('\\', "/"));
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("data č").join(install::FOLDER);
    let percent = AtomicU64::new(0);
    let wrong = install::Source { url: &url, sha256: "00", ..install::RELEASE };
    let error = install::install(&Stop::new().unwrap(), &wrong, &folder, &percent, true).unwrap_err();
    assert!(error.contains("SHA-256") && !folder.exists(), "{error}");
    let started = Instant::now();
    let source = install::Source { url: &url, ..install::RELEASE };
    install::install(&Stop::new().unwrap(), &source, &folder, &percent, true).unwrap();
    println!("installed in {:.1} s", started.elapsed().as_secs_f32());
    assert!(install::installed(&folder) && percent.load(SeqCst) == 100);
    assert!(!folder.join("include").exists() && !folder.join("libvideo2x.lib").exists());
    // Nothing but the finished folder stays behind.
    assert_eq!(fs::read_dir(folder.parent().unwrap()).unwrap().count(), 1);
    // The installed copy works on its own.
    assert!(super::tool::find_card(&install::program(&folder)).unwrap());
    let picture = dir.path().join("a.png");
    image::RgbImage::from_pixel(40, 24, image::Rgb([10, 120, 200])).save(&picture).unwrap();
    let job = Job { program: install::program(&folder), kind: Kind::Fast, scale: 2, output: dir.path().into(), piece_seconds: 10., en: true };
    run(&job, &picture).unwrap();
}

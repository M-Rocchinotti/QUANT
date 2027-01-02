//! One video, piece by piece, so the temporary files stay small.
//!
//! One FFmpeg decodes the whole input into a pipe. A few seconds of frames go
//! into a lossless piece, Video2X enlarges it, and the frames of the result go
//! into one encoder that runs from start to end and takes the sound from the
//! original. Every piece is counted, so no frame gets lost on the way.
use super::{
    Result,
    probe::Video,
    process::{Proc, Stop, command, log_file, tail},
    tool::{self, arguments},
    work::{Job, Progress, needs_space, pad, padded, result_name, result_size, workdir},
};
use quant::engine::{self, err, media_input_options, tool as bundled};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::Ordering::SeqCst,
};

/// The largest result a normal player and this encoder handle.
const MOST_SIDE: u32 = 8192;
const MOST_PIXELS: u64 = 8192 * 4320;
/// Uncompressed size of one enlarged piece. It is much smaller on the disk.
const PIECE_BYTES: u64 = 4_000_000_000;

fn ffmpeg() -> Command {
    let mut cmd = command(&bundled("ffmpeg.exe"));
    cmd.args(["-hide_banner", "-v", "error", "-y"]);
    cmd
}
fn raw_input(cmd: &mut Command, width: u32, height: u32, rate: &str) {
    cmd.args(["-f", "rawvideo", "-pix_fmt", "bgr0", "-s", &format!("{width}x{height}"), "-r", rate, "-i", "pipe:0"])
        .stdin(Stdio::piped());
}
/// Frames in one piece: some seconds, or less for large pictures.
pub fn piece_frames(fps: f64, seconds: f64, width: u32, height: u32) -> u64 {
    let frame = u64::from(width) * u64::from(height) * 4;
    (PIECE_BYTES / frame.max(1)).clamp(8, ((fps * seconds).round() as u64).max(8))
}
/// Decodes the whole input at a constant rate into plain RGB, upright.
fn decoder(source: &Path, info: &Video) -> Command {
    let mut cmd = ffmpeg();
    cmd.args(media_input_options(source)).arg("-i").arg(source).args(["-map", "0:V:0", "-vf"]);
    // Starting at zero keeps a late video in step with its sound.
    cmd.arg(format!(
        "fps=fps={}:start_time=0,scale=in_color_matrix={}:flags=accurate_rnd+full_chroma_int,format=bgr0",
        info.rate, info.matrix
    ));
    cmd.args(["-fps_mode", "passthrough", "-f", "rawvideo", "pipe:1"]).stdout(Stdio::piped());
    cmd
}
/// Encodes all results into one MP4 with the sound and subtitles of the original.
fn encoder(source: &Path, info: &Video, size: (u32, u32), out: &Path) -> Command {
    let mut cmd = ffmpeg();
    raw_input(&mut cmd, size.0, size.1, &info.rate);
    cmd.args(media_input_options(source)).arg("-i").arg(source).args(["-map", "0:v:0"]);
    for (i, codec) in info.audio.iter().enumerate() {
        cmd.args(["-map", &format!("1:a:{i}")]);
        if matches!(codec.as_str(), "aac" | "mp3" | "ac3" | "eac3" | "alac") {
            cmd.args([&format!("-c:a:{i}"), "copy"]);
        } else {
            cmd.args([&format!("-c:a:{i}"), "aac", &format!("-b:a:{i}"), "192k"]);
        }
    }
    for index in &info.subtitles {
        cmd.args(["-map", &format!("1:{index}")]);
    }
    let mut filter = "scale=in_range=pc:out_range=tv:out_color_matrix=bt709:flags=accurate_rnd+full_chroma_int,format=yuv420p".to_owned();
    if let Some((a, b)) = info.pixel_shape {
        filter += &format!(",setsar={a}/{b}");
    }
    cmd.args(["-vf", &filter, "-c:v", "libx264", "-preset", "veryfast", "-crf", "17", "-c:s", "mov_text"])
        .args(["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv"])
        .args(["-map_metadata", "-1", "-map_chapters", "-1"])
        .args(["-movflags", "+faststart"])
        .arg(out);
    cmd
}
/// Reads one whole frame. False at the end of the stream.
fn next_frame(from: &mut impl Read, frame: &mut [u8]) -> std::io::Result<bool> {
    let mut filled = 0;
    while filled < frame.len() {
        match from.read(&mut frame[filled..])? {
            0 => return Ok(false),
            n => filled += n,
        }
    }
    Ok(true)
}
/// Why an FFmpeg stopped, from its messages.
fn failed(log: &Path, en: bool) -> String {
    let text = crate::layout::tr(en, "Video se nepodařilo zpracovat.", "The video couldn't be processed.");
    format!("{text} {}", tail(log, 2000).lines().next().unwrap_or_default().chars().take(250).collect::<String>())
}
/// The programs and pipes that live from the first to the last piece.
struct Pipeline<'a> {
    stop: &'a Stop,
    job: &'a Job,
    info: &'a Video,
    dir: &'a Path,
    frame: Vec<u8>,
    wide: Vec<u8>,
}
impl Pipeline<'_> {
    /// Writes up to `most` frames into a lossless file. Returns their number.
    fn write_piece(&mut self, from: &mut impl Read, most: u64, decode_log: &Path) -> Result<u64> {
        let (width, pw, ph) = (self.info.width, padded(self.info.width), padded(self.info.height));
        let log = self.dir.join("piece.log");
        let mut writer: Option<Proc> = None;
        let mut count = 0;
        while count < most && next_frame(from, &mut self.frame).map_err(|_| failed(decode_log, self.job.en))? {
            if writer.is_none() {
                let mut cmd = ffmpeg();
                raw_input(&mut cmd, pw, ph, &self.info.rate);
                cmd.args(["-c:v", "libx264rgb", "-preset", "ultrafast", "-qp", "0", "-pix_fmt", "bgr0"])
                    .arg(self.dir.join("piece.mkv"))
                    .stderr(log_file(&log)?);
                writer = Some(self.stop.spawn(cmd)?);
            }
            pad(&self.frame, width as usize, 4, &mut self.wide, pw as usize);
            let pipe = writer.as_mut().and_then(|w| w.0.stdin.as_mut()).ok_or("Pipe")?;
            pipe.write_all(&self.wide).map_err(|_| failed(&log, self.job.en))?;
            count += 1;
        }
        if let Some(mut writer) = writer {
            drop(writer.0.stdin.take());
            if !writer.wait()? {
                return Err(failed(&log, self.job.en));
            }
        }
        Ok(count)
    }
    /// Enlarges the piece and moves its frames into the encoder.
    fn enlarge_piece(&mut self, count: u64, before: u64, to: &mut impl Write, progress: &Progress, encode_log: &Path) -> Result<()> {
        let (job, info) = (self.job, self.info);
        let args = arguments(job.kind, job.scale, "piece.mkv", "big.mp4", false);
        let log = tool::run(self.stop, &job.program, self.dir, &args, |done| progress.done.store(before + done.min(count), SeqCst))?;
        let big = self.dir.join("big.mp4");
        if !tool::succeeded(&log) || !big.is_file() {
            return Err(tool::reason(&log));
        }
        let factor = job.kind.factor(job.scale);
        let (pw, ph) = (padded(info.width), padded(info.height));
        let found = super::probe::read(&big, job.en)?;
        if (found.width, found.height) != (pw * factor, ph * factor) {
            return Err(format!("Video2X: {} × {}", found.width, found.height));
        }
        let (w, h) = result_size(info.width, info.height, job.scale, true);
        let mut filter = String::new();
        if factor != job.scale {
            filter = format!("scale={}:{}:flags=lanczos,", pw * job.scale, ph * job.scale);
        }
        let log = self.dir.join("big.log");
        let mut cmd = ffmpeg();
        cmd.arg("-i").arg(&big).args(["-map", "0:v:0", "-vf", &format!("{filter}format=bgr0,crop={w}:{h}:0:0")]);
        cmd.args(["-fps_mode", "passthrough", "-f", "rawvideo", "pipe:1"]).stdout(Stdio::piped()).stderr(log_file(&log)?);
        let mut reader = self.stop.spawn(cmd)?;
        let mut from = reader.0.stdout.take().ok_or("Pipe")?;
        let mut block = vec![0; 1 << 20];
        let mut bytes = 0;
        loop {
            let n = from.read(&mut block).map_err(|_| failed(&log, job.en))?;
            if n == 0 {
                break;
            }
            to.write_all(&block[..n]).map_err(|_| failed(encode_log, job.en))?;
            bytes += n as u64;
        }
        if !reader.wait()? {
            return Err(failed(&log, job.en));
        }
        let frame = u64::from(w) * u64::from(h) * 4;
        if bytes != count * frame {
            let text = crate::layout::tr(job.en, "Video2X ztratil snímky", "Video2X lost frames");
            return Err(format!("{text}: {} / {count}", bytes / frame));
        }
        std::fs::remove_file(big).map_err(err)?;
        std::fs::remove_file(self.dir.join("piece.mkv")).map_err(err)
    }
}
pub fn enlarge(stop: &Stop, job: &Job, source: &Path, info: &Video, progress: &Progress) -> Result<PathBuf> {
    let t = |c, e| crate::layout::tr(job.en, c, e);
    if info.hdr {
        return Err(t("HDR video zatím nejde zvětšit. Nejdřív ho převeď do SDR.", "HDR video is not supported. Convert it to SDR first.").into());
    }
    let (w, h) = result_size(info.width, info.height, job.scale, true);
    let factor = job.kind.factor(job.scale);
    let (pw, ph) = (padded(info.width), padded(info.height));
    let inside = (u64::from(pw) * u64::from(factor)).max(u64::from(ph) * u64::from(factor));
    if w.max(h) > MOST_SIDE || u64::from(w) * u64::from(h) > MOST_PIXELS || inside > 16_384 {
        let text = t("Výsledek by byl moc velký. Zvol menší zvětšení.", "The result would be too large. Choose a smaller size.");
        return Err(format!("{w} × {h}: {text}"));
    }
    let piece = piece_frames(info.fps, job.piece_seconds, pw * factor, ph * factor);
    let dest = job.output.join(engine::subfolder("a.mp4"));
    let temp = workdir(&dest)?;
    let dir = temp.path();
    let enlarged = u64::from(pw * factor) * u64::from(ph * factor) * 4;
    let original = std::fs::metadata(source).map_err(err)?.len();
    // A piece, its result and the finished video, all estimated generously.
    let space = piece * (enlarged / 4 + u64::from(pw) * u64::from(ph) * 2) + original * u64::from(job.scale * job.scale) + 200_000_000;
    needs_space(&dest, space, job.en)?;
    progress.total.store(info.frames, SeqCst);

    let (decode_log, encode_log) = (dir.join("decode.log"), dir.join("encode.log"));
    let mut cmd = decoder(source, info);
    cmd.stderr(log_file(&decode_log)?);
    let mut input = stop.spawn(cmd)?;
    let mut frames = input.0.stdout.take().ok_or("Pipe")?;
    let file = dir.join(result_name(source, job.scale, "mp4"));
    let mut cmd = encoder(source, info, (w, h), &file);
    cmd.stderr(log_file(&encode_log)?);
    let mut output = stop.spawn(cmd)?;
    let mut sink = output.0.stdin.take().ok_or("Pipe")?;

    let size = |w: u32, h: u32| w as usize * h as usize * 4;
    let mut pipeline = Pipeline { stop, job, info, dir, frame: vec![0; size(info.width, info.height)], wide: vec![0; size(pw, ph)] };
    let mut done = 0;
    loop {
        stop.check()?;
        let count = pipeline.write_piece(&mut frames, piece, &decode_log)?;
        if count == 0 {
            break;
        }
        pipeline.enlarge_piece(count, done, &mut sink, progress, &encode_log)?;
        done += count;
        progress.done.store(done, SeqCst);
        if count < piece {
            break;
        }
    }
    if !input.wait()? || done == 0 {
        return Err(failed(&decode_log, job.en));
    }
    drop(sink);
    if !output.wait()? {
        return Err(failed(&encode_log, job.en));
    }
    stop.check()?;
    engine::publish(&file, &dest)
}
#[test]
fn pieces_stay_small() {
    assert_eq!(piece_frames(30., 10., 640, 360), 300);
    assert_eq!(piece_frames(30., 10., 7680, 4320), 30);
    assert_eq!(piece_frames(1., 10., 16384, 16384), 8);
}

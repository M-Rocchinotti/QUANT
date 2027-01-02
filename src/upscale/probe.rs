//! What is in a video file: size as shown, frame rate, colours and tracks.
use super::{Result, process::command};
use quant::engine::{err, media_input_options, tool};
use serde_json::Value as V;
use std::path::Path;

#[derive(Debug, PartialEq, Default)]
pub struct Video {
    /// Size as a player shows it, after the rotation.
    pub width: u32,
    pub height: u32,
    /// Average frame rate as a fraction, and as a number.
    pub rate: String,
    pub fps: f64,
    /// Expected number of frames, for the progress.
    pub frames: u64,
    /// Colour matrix of the input.
    pub matrix: &'static str,
    /// Shape of a pixel when it is not square.
    pub pixel_shape: Option<(u32, u32)>,
    /// Codec of each audio track.
    pub audio: Vec<String>,
    /// Text subtitles, the only kind an MP4 can take.
    pub subtitles: Vec<u64>,
    pub hdr: bool,
}
fn fraction(text: &str, by: char) -> Option<(u32, u32)> {
    let (a, b) = text.split_once(by)?;
    let (a, b): (u32, u32) = (a.parse().ok()?, b.parse().ok()?);
    (a > 0 && b > 0).then_some((a, b))
}
/// Reads the JSON of ffprobe. None when there is no picture.
pub fn parse(info: &V) -> Option<Video> {
    let streams = info["streams"].as_array()?;
    let video = streams.iter().find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1)?;
    let (mut width, mut height) = (u32::try_from(video["width"].as_u64()?).ok()?, u32::try_from(video["height"].as_u64()?).ok()?);
    let mut shape = video["sample_aspect_ratio"].as_str().and_then(|s| fraction(s, ':')).filter(|(a, b)| a != b);
    let turned = video["side_data_list"].as_array().into_iter().flatten().find_map(|d| d["rotation"].as_f64());
    if turned.is_some_and(|r| (r.abs() % 180. - 90.).abs() < 1.) {
        std::mem::swap(&mut width, &mut height);
        shape = shape.map(|(a, b)| (b, a));
    }
    let (rate, fps) = ["avg_frame_rate", "r_frame_rate"]
        .iter()
        .find_map(|key| {
            let text = video[*key].as_str()?;
            let (a, b) = fraction(text, '/')?;
            let fps = f64::from(a) / f64::from(b);
            (1.0..=240.).contains(&fps).then(|| (text.to_owned(), fps))
        })
        .unwrap_or_else(|| ("30".into(), 30.));
    let seconds = [&video["duration"], &info["format"]["duration"]]
        .into_iter()
        .find_map(|d| d.as_str()?.parse::<f64>().ok())
        .unwrap_or(0.);
    let matrix = match video["color_space"].as_str() {
        Some("bt709") => "bt709",
        Some("smpte170m" | "bt470bg") => "bt601",
        Some("bt2020nc" | "bt2020c") => "bt2020",
        // Untagged files follow the habit of players.
        _ if height >= 720 => "bt709",
        _ => "bt601",
    };
    let of = |kind: &'static str| streams.iter().filter(move |s| s["codec_type"] == kind);
    Some(Video {
        width,
        height,
        frames: (seconds * fps).round() as u64,
        rate,
        fps,
        matrix,
        pixel_shape: shape,
        audio: of("audio").map(|s| s["codec_name"].as_str().unwrap_or_default().to_owned()).collect(),
        subtitles: of("subtitle")
            .filter(|s| matches!(s["codec_name"].as_str(), Some("subrip" | "ass" | "ssa" | "mov_text" | "webvtt" | "text")))
            .filter_map(|s| s["index"].as_u64())
            .collect(),
        hdr: matches!(video["color_transfer"].as_str(), Some("smpte2084" | "arib-std-b67")),
    })
}
/// Asks ffprobe about a file.
pub fn read(path: &Path, en: bool) -> Result<Video> {
    let out = command(&tool("ffprobe.exe"))
        .args(["-v", "error", "-of", "json", "-show_streams", "-show_format"])
        .args(media_input_options(path))
        .arg(path)
        .output()
        .map_err(err)?;
    serde_json::from_slice(&out.stdout)
        .ok()
        .and_then(|info| parse(&info))
        .filter(|v| v.width > 0 && v.height > 0)
        .ok_or_else(|| crate::layout::tr(en, "Soubor nejde otevřít jako obrázek ani video.", "This file can't be opened as a picture or a video.").into())
}
#[test]
fn rotation_rate_and_tracks() {
    let info = serde_json::json!({
        "streams": [
            {"codec_type": "video", "disposition": {"attached_pic": 1}, "width": 9, "height": 9},
            {"codec_type": "video", "width": 1920, "height": 1080, "avg_frame_rate": "30000/1001", "sample_aspect_ratio": "4:3",
             "side_data_list": [{"rotation": -90}], "color_transfer": "arib-std-b67"},
            {"codec_type": "audio", "codec_name": "aac"},
            {"codec_type": "subtitle", "codec_name": "hdmv_pgs_subtitle", "index": 3},
            {"codec_type": "subtitle", "codec_name": "subrip", "index": 4},
        ],
        "format": {"duration": "10.01"},
    });
    let v = parse(&info).unwrap();
    assert_eq!((v.width, v.height, v.rate.as_str(), v.frames), (1080, 1920, "30000/1001", 300));
    assert_eq!((v.matrix, v.pixel_shape, v.hdr), ("bt709", Some((3, 4)), true));
    assert_eq!((v.audio, v.subtitles), (vec!["aac".to_owned()], vec![4]));
    assert_eq!(parse(&serde_json::json!({"streams": [{"codec_type": "audio"}]})), None);
}
#[test]
fn a_playlist_disguised_as_a_clip_opens_no_other_file() {
    let dir = tempfile::tempdir().unwrap();
    let made = command(&tool("ffmpeg.exe"))
        .current_dir(&dir)
        .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=64x64:r=10:d=2", "-c:v", "libx264"])
        .args(["-movflags", "+frag_keyframe+empty_moov+default_base_moof", "private.mp4"])
        .status()
        .unwrap();
    assert!(made.success());
    assert!(read(&dir.path().join("private.mp4"), true).is_ok());
    let clip = dir.path().join("clip.mp4");
    std::fs::write(&clip, r#"<?xml version="1.0"?><MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT2S" profiles="urn:mpeg:dash:profile:isoff-on-demand:2011"><Period><AdaptationSet mimeType="video/mp4"><Representation id="1" bandwidth="1000"><BaseURL>private.mp4</BaseURL></Representation></AdaptationSet></Period></MPD>"#).unwrap();
    assert!(read(&clip, true).is_err());
}

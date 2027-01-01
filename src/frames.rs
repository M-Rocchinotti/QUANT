//! Render decoded frames in the same surface as the timeline. MFPlay owns
//! the playback clock and audio. No video window is put above the canvas.
use super::*;
use windows::Win32::System::Com::COINIT_MULTITHREADED;
use windows::core::{GUID, Interface};
const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

struct Decoder {
    source: IMFSourceReader,
    native: Option<u64>,
    /// How far clockwise a phone video has to be turned to stand upright.
    turn: u32,
    /// Width of a shown pixel to its height. Camcorders and DVDs use wide ones.
    stretch: f32,
    last: i64,
    until: i64,
    eof: bool,
}
impl Decoder {
    fn new(path: &Path) -> Result<Self> {
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1).map_err(err)?;
            let attrs = attrs.unwrap();
            attrs
                .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
                .map_err(err)?;
            let source = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), &attrs)
                .map_err(err)?;
            source
                .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
                .map_err(err)?;
            source.SetStreamSelection(VIDEO, true).map_err(err)?;
            let stored = source.GetNativeMediaType(VIDEO, 0).ok();
            let native = stored.as_ref().and_then(|m| m.GetUINT64(&MF_MT_FRAME_SIZE).ok());
            // The reader hands out frames as they are stored, not turned.
            let turn = stored.as_ref().and_then(|m| m.GetUINT32(&MF_MT_VIDEO_ROTATION).ok()).unwrap_or(0);
            let shape = stored.as_ref().and_then(|m| m.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO).ok()).unwrap_or(0);
            let (wide, tall) = ((shape >> 32) as u32, shape as u32);
            let mut stretch = if wide > 0 && tall > 0 { wide as f32 / tall as f32 } else { 1. };
            if matches!(turn, 90 | 270) {
                stretch = stretch.recip();
            }
            let mt = MFCreateMediaType().map_err(err)?;
            mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(err)?;
            mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(err)?;
            source.SetCurrentMediaType(VIDEO, None, &mt).map_err(err)?;
            Ok(Self {
                source,
                native,
                turn,
                stretch,
                last: -1,
                until: 0,
                eof: false,
            })
        }
    }
    fn read(&mut self, at: i64) -> Result<Option<ColorImage>> {
        unsafe {
            if at < self.last - 10000 || at > self.until + 10_000_000 {
                self.source
                    .SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(at))
                    .map_err(err)?;
                self.last = -1;
                self.until = 0;
                self.eof = false;
            }
            if self.eof || at < self.until {
                return Ok(None);
            }
            let mut candidate = None;
            for _ in 0..600 {
                let (mut flags, mut time, mut sample) = (0, 0, None);
                self.source
                    .ReadSample(
                        VIDEO,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut time),
                        Some(&mut sample),
                    )
                    .map_err(err)?;
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    self.eof = true;
                    break;
                }
                if let Some(frame) = sample {
                    let span = frame.GetSampleDuration().unwrap_or(333333).max(1);
                    self.last = time;
                    self.until = time + span;
                    candidate = Some(frame);
                    if self.until > at {
                        break;
                    }
                }
            }
            let Some(frame) = candidate else {
                return if self.last < 0 {
                    Err("No video frames".into())
                } else {
                    Ok(None)
                };
            };
            let mt = self.source.GetCurrentMediaType(VIDEO).map_err(err)?;
            let dims = mt.GetUINT64(&MF_MT_FRAME_SIZE).map_err(err)?;
            let (w, h) = ((dims >> 32) as usize, dims as u32 as usize);
            if w == 0 || h == 0 || w > 8192 || h > 8192 || w * h > 33554432 {
                return Err("Video dimensions".into());
            }
            let buf = frame.ConvertToContiguousBuffer().map_err(err)?;
            // H.264 frames may be padded to a macroblock boundary. Respect
            // the display aperture while retaining the decoder's row pitch.
            let (mut width, mut height) = self
                .native
                .map(|n| ((n >> 32) as usize, n as u32 as usize))
                .filter(|&(x, y)| x > 0 && y > 0 && x <= w && y <= h && w - x < 32 && h - y < 32)
                .unwrap_or((w, h));
            let (mut left, mut top) = (0, 0);
            for attr in [MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_GEOMETRIC_APERTURE] {
                let mut raw = [0_u8; 16];
                let mut len = 0;
                if mt.GetBlob(&attr, &mut raw, Some(&mut len)).is_ok() && len == 16 {
                    let x = u16::from_le_bytes([raw[2], raw[3]]) as usize;
                    let y = u16::from_le_bytes([raw[6], raw[7]]) as usize;
                    let dx = u32::from_le_bytes(raw[8..12].try_into().unwrap()) as usize;
                    let dy = u32::from_le_bytes(raw[12..].try_into().unwrap()) as usize;
                    if dx > 0 && dy > 0 && x + dx <= w && y + dy <= h && (dx < w || dy < h) {
                        (left, top, width, height) = (x, y, dx, dy);
                        break;
                    }
                }
            }
            let mut pixels = vec![Color32::BLACK; width * height];
            let mut copy = |ptr: *const u8, stride: i32| {
                for (y, row) in pixels.chunks_exact_mut(width).enumerate() {
                    let line = std::slice::from_raw_parts(
                        ptr.offset((y + top) as isize * stride as isize)
                            .add(left * 4),
                        width * 4,
                    );
                    for (dst, src) in row.iter_mut().zip(line.chunks_exact(4)) {
                        *dst = Color32::from_rgb(src[2], src[1], src[0]);
                    }
                }
            };
            let mut ptr = std::ptr::null_mut();
            if let Ok(two) = buf.cast::<IMF2DBuffer>() {
                let mut pitch = 0;
                two.Lock2D(&mut ptr, &mut pitch).map_err(err)?;
                if ptr.is_null() || (pitch.unsigned_abs() as usize) < w * 4 {
                    let _ = two.Unlock2D();
                    return Err("Invalid frame stride".into());
                }
                copy(ptr, pitch);
                two.Unlock2D().map_err(err)?;
            } else {
                let stride = mt
                    .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                    .unwrap_or((w * 4) as u32) as i32;
                let pitch = stride.unsigned_abs() as usize;
                let mut len = 0;
                buf.Lock(&mut ptr, None, Some(&mut len)).map_err(err)?;
                if ptr.is_null() || pitch < w * 4 || pitch * h > len as usize {
                    let _ = buf.Unlock();
                    return Err("Invalid video buffer".into());
                }
                if stride < 0 {
                    ptr = ptr.add((h - 1) * pitch);
                }
                copy(ptr, stride);
                buf.Unlock().map_err(err)?;
            }
            let frame = ColorImage {
                size: [width, height],
                pixels,
            };
            Ok(Some(turned(frame, self.turn)))
        }
    }
}
/// The picture turned clockwise by 90, 180 or 270 degrees.
fn turned(img: ColorImage, degrees: u32) -> ColorImage {
    if !matches!(degrees, 90 | 180 | 270) {
        return img;
    }
    let [w, h] = img.size;
    let size = if degrees == 180 { [w, h] } else { [h, w] };
    let pixels = (0..w * h)
        .map(|i| {
            let (x, y) = (i % size[0], i / size[0]);
            let (x, y) = match degrees {
                90 => (y, h - 1 - x),
                180 => (w - 1 - x, h - 1 - y),
                _ => (w - 1 - y, x),
            };
            img.pixels[y * w + x]
        })
        .collect();
    ColorImage { size, pixels }
}
pub(super) struct Frames {
    request: Option<mpsc::Sender<i64>>,
    /// Each frame comes with the shape of its pixels.
    output: mpsc::Receiver<Result<(ColorImage, f32)>>,
    worker: Option<std::thread::JoinHandle<()>>,
    texture: Option<TextureHandle>,
    last: i64,
    failed: bool,
    stretch: f32,
}
impl Drop for Frames {
    fn drop(&mut self) {
        self.request.take();
        self.output = mpsc::channel().1;
        if let Some(t) = self.worker.take() {
            let _ = t.join();
        }
    }
}
impl Frames {
    pub(super) fn start(path: PathBuf, ctx: Context) -> Self {
        let (request, input) = mpsc::channel::<i64>();
        let (tx, output) = mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || unsafe {
            let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let run = || -> Result<()> {
                let mut decoder = Decoder::new(&path)?;
                while let Ok(mut at) = input.recv() {
                    while let Ok(newest) = input.try_recv() {
                        at = newest;
                    }
                    if let Some(frame) = decoder.read(at)? {
                        if tx.send(Ok((frame, decoder.stretch))).is_ok() {
                            ctx.request_repaint();
                        }
                    }
                }
                Ok(())
            };
            if let Err(e) = run() {
                let _ = tx.send(Err(e));
                ctx.request_repaint();
            }
            if com {
                CoUninitialize()
            }
        });
        Self {
            request: Some(request),
            output,
            worker: Some(worker),
            texture: None,
            last: -1,
            failed: false,
            stretch: 1.,
        }
    }
    pub(super) fn paint(&mut self, ui: &mut Ui, r: Rect, seconds: f64) -> bool {
        let at = (seconds * 1e7) as i64;
        if self.last != at {
            self.last = at;
            let _ = self.request.as_ref().unwrap().send(at);
        }
        match self.output.try_recv() {
            Ok(Ok((img, stretch))) => {
                self.stretch = stretch;
                if let Some(tex) = &mut self.texture {
                    tex.set(img, TextureOptions::LINEAR)
                } else {
                    self.texture =
                        Some(ui.ctx().load_texture("movie", img, TextureOptions::LINEAR));
                }
            }
            Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => self.failed = true,
            _ => {}
        }
        if self.failed {
            return false;
        }
        if let Some(tex) = &self.texture {
            let d = tex.size_vec2() * vec2(self.stretch, 1.);
            let size = d * (r.width() / d.x).min(r.height() / d.y);
            ui.painter().image(
                tex.id(),
                Rect::from_center_size(r.center(), size),
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                Color32::WHITE,
            );
        } else {
            controls::place(
                ui,
                Rect::from_center_size(r.center(), Vec2::splat(22.)),
                Spinner::new(),
            );
        }
        true
    }
}

#[cfg(test)]
pub(super) fn check_clip(path: &Path) {
    let mut decoder = Decoder::new(path).unwrap();
    let first = decoder.read(0).unwrap().unwrap();
    assert_eq!(first.size, [640, 360]);
    let second = decoder.read(24_000_000).unwrap().unwrap();
    assert!(first.pixels[0].g() > 70 && second.pixels[0].g() > 70);
    assert_ne!(first.pixels[0], second.pixels[0]);
}

#[test]
fn turned_phone_videos_stand_upright() {
    let dir = tempfile::tempdir().unwrap();
    let ffmpeg = |args: &[&str], name: &str| {
        let file = dir.path().join(name);
        let made = quant::engine::hidden(std::process::Command::new(quant::engine::tool("ffmpeg.exe")))
            .current_dir(dir.path())
            .args(["-v", "error", "-y"])
            .args(args)
            .arg(&file)
            .status()
            .unwrap();
        assert!(made.success());
        file
    };
    // A different colour in each corner tells which way is up.
    let corners = "drawbox=w=160:h=120:c=red:t=fill,drawbox=x=160:w=160:h=120:c=green:t=fill,drawbox=y=120:w=160:h=120:c=white:t=fill";
    ffmpeg(&["-f", "lavfi", "-i", "color=blue:s=320x240:r=5:d=1", "-vf", corners, "-c:v", "libx264", "-pix_fmt", "yuv420p"], "flat.mp4");
    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        MFStartup(MF_VERSION, 0).unwrap();
        for angle in ["90", "180", "270"] {
            let video = ffmpeg(&["-display_rotation", angle, "-i", "flat.mp4", "-c", "copy"], "turned.mp4");
            // FFmpeg turns the frame the way players show it.
            let shown = image::open(ffmpeg(&["-i", "turned.mp4", "-frames:v", "1"], "shown.png")).unwrap().to_rgb8();
            let mut decoder = Decoder::new(&video).unwrap();
            let frame = decoder.read(0).unwrap().unwrap();
            assert_eq!(frame.size, [shown.width() as usize, shown.height() as usize], "{angle}");
            let [w, h] = frame.size;
            for (x, y) in [(w / 4, h / 4), (w * 3 / 4, h / 4), (w / 4, h * 3 / 4), (w * 3 / 4, h * 3 / 4)] {
                let ours = frame.pixels[y * w + x].to_array();
                let wanted = shown.get_pixel(x as u32, y as u32).0;
                let close = (0..3).all(|i| ours[i].abs_diff(wanted[i]) < 60);
                assert!(close, "{angle} at {x},{y}: {ours:?} {wanted:?}");
            }
        }
        MFShutdown().unwrap();
        if com {
            CoUninitialize()
        }
    }
}

#[test]
fn wide_pixels_are_shown_wide() {
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("camcorder.mp4");
    let made = quant::engine::hidden(std::process::Command::new(quant::engine::tool("ffmpeg.exe")))
        .args(["-v", "error", "-f", "lavfi", "-i", "color=red:s=480x360:r=5:d=1", "-vf", "setsar=4/3", "-c:v", "libx264", "-pix_fmt", "yuv420p"])
        .arg(&video)
        .status()
        .unwrap();
    assert!(made.success());
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
    unsafe { MFStartup(MF_VERSION, 0).unwrap() };
    let ctx = Context::default();
    let mut frames = Frames::start(video, ctx.clone());
    let area = Rect::from_min_size(Pos2::ZERO, vec2(800., 800.));
    let start = std::time::Instant::now();
    loop {
        let out = ctx.run(Default::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| assert!(frames.paint(ui, area, 0.)));
        });
        // The picture is a textured mesh of four points.
        let picture = out.shapes.iter().find_map(|s| match &s.shape {
            eframe::egui::Shape::Mesh(mesh) if mesh.vertices.len() == 4 => Some(mesh.calc_bounds()),
            _ => None,
        });
        if frames.texture.is_some() && let Some(picture) = picture {
            let shape = picture.width() / picture.height();
            assert!((shape - 16. / 9.).abs() < 0.01, "{shape}");
            break;
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    drop(frames);
    unsafe {
        MFShutdown().unwrap();
        if com {
            CoUninitialize()
        }
    }
}

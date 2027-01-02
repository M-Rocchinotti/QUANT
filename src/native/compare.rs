// Gives the C++ and the Rust capture the same pictures and compares the results.
// Only generated pictures and a small window made here are captured.
use super::encoder::{Encoder, WITHOUT_DUPLICATION};
use super::{Frame, Options, old};
use quant::engine::{Result, tool};
use std::{
    cell::RefCell,
    collections::VecDeque,
    process::Command,
    rc::Rc,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Direct3D11::*,
            Dxgi::{Common::*, *},
            Gdi::*,
        },
        UI::WindowsAndMessaging::*,
    },
    core::{BOOL, GUID, IUnknown, Interface, OutRef, Ref, implement, w},
};

/// One at a time: they share the GPU and the made-up monitor of the C++ side.
static TURN: Mutex<()> = Mutex::new(());

trait Capture {
    fn size(&self) -> (u32, u32, bool);
    fn step(&mut self, key: bool, repeat: bool, ms: u64) -> Result<bool>;
    fn next(&mut self) -> Option<Frame>;
}
macro_rules! capture {
    ($kind:ty) => {
        impl Capture for $kind {
            fn size(&self) -> (u32, u32, bool) {
                (self.w, self.h, self.hevc)
            }
            fn step(&mut self, key: bool, repeat: bool, ms: u64) -> Result<bool> {
                self.frame(key, repeat, ms)
            }
            fn next(&mut self) -> Option<Frame> {
                self.packet()
            }
        }
    };
}
capture!(Encoder);
capture!(old::Encoder);
type Boxed = Box<dyn Capture>;

fn open(new: bool, cfg: &Options, test: u32, hdr: bool) -> Result<Boxed> {
    Ok(if new {
        Box::new(Encoder::open_as(cfg, test, hdr)?)
    } else {
        Box::new(old::Encoder::open_as(cfg, test, hdr)?)
    })
}
fn options(encoder: &str, preset: &str, full: bool) -> Options {
    Options {
        encoder: encoder.into(),
        preset: preset.into(),
        full_color: full,
        bitrate: 8,
        cursor: true,
        ..Default::default()
    }
}
#[derive(Default)]
struct Run {
    size: (u32, u32, bool),
    answers: Vec<Result<bool>>,
    frames: Vec<Frame>,
}
impl Run {
    fn step(&mut self, it: &mut dyn Capture, key: bool, repeat: bool, ms: u64) {
        self.answers.push(it.step(key, repeat, ms));
        self.frames.extend(std::iter::from_fn(|| it.next()));
    }
}
/// The pictures of a stream as RGB, decoded by FFmpeg.
fn decode(run: &Run) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("stream.bin");
    let data: Vec<u8> = run
        .frames
        .iter()
        .flat_map(|f| f.data.iter().copied())
        .collect();
    std::fs::write(&file, data).unwrap();
    let out = quant::engine::hidden(Command::new(tool("ffmpeg.exe")))
        .args([
            "-v",
            "error",
            "-xerror",
            "-f",
            if run.size.2 { "hevc" } else { "h264" },
            "-i",
        ])
        .arg(&file)
        .args([
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "rgb24",
            "-f",
            "rawvideo",
            "-",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}
/// `live` pictures reach both encoders at other moments. Their rate control can then
/// choose another quality, so only the mean difference counts.
fn compare(what: &str, old: &Run, new: &Run, live: bool) {
    assert_eq!(old.size, new.size, "{what}");
    assert_eq!(old.answers, new.answers, "{what}");
    let list = |r: &Run| r.frames.iter().map(|f| (f.ms, f.key)).collect::<Vec<_>>();
    assert_eq!(list(old), list(new), "{what}");
    let same = old
        .frames
        .iter()
        .zip(&new.frames)
        .filter(|(a, b)| a.data == b.data)
        .count();
    if same == old.frames.len() {
        // Equal bytes are equal pictures. Decoding only small ones saves gigabytes.
        if old.size.0 <= 1280 {
            let frame = (old.size.0 * old.size.1 * 3) as usize;
            assert_eq!(decode(new).len() / frame, same, "{what}");
        }
        println!(
            "{what}: {:?}, {same} frames, all with equal bytes",
            old.size
        );
        return;
    }
    let (a, b) = (decode(old), decode(new));
    assert_eq!(a.len(), b.len(), "{what}");
    let frame = (old.size.0 * old.size.1 * 3) as usize;
    assert_eq!(a.len() / frame, old.frames.len(), "{what}");
    let worst = a
        .iter()
        .zip(&b)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    println!(
        "{what}: {:?}, {} frames, {same} with equal bytes, largest pixel difference {worst}",
        old.size,
        old.frames.len()
    );
    let mean = a
        .iter()
        .zip(&b)
        .map(|(a, b)| a.abs_diff(*b) as f64)
        .sum::<f64>()
        / a.len() as f64;
    println!("{what}: mean difference {mean:.3}");
    assert!(if live { mean < 1.5 } else { worst == 0 }, "{what}");
}

#[test]
#[ignore = "Uses generated pictures and every encoder of this PC"]
fn generated_pictures_match() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let mut cases = vec![];
    for encoder in ["auto", "nvenc", "hevc", "amf", "cpu"] {
        for preset in ["fast", "balanced", "quality"] {
            for full in [false, true] {
                cases.push((encoder, preset, full, 640, 0, false));
            }
        }
        for (width, height, hdr) in [
            (1920, 720, false),
            (640, 1440, false),
            (640, 180, true),
            (128, 0, false),
            (4608, 0, false),
            (100, 0, false),
        ] {
            cases.push((encoder, "quality", false, width, height, hdr));
            cases.push((encoder, "balanced", true, width, height, hdr));
        }
    }
    for (encoder, preset, full, width, height, hdr) in cases {
        let what = format!("{encoder} {preset} full {full} {width} -> {height} hdr {hdr}");
        let cfg = Options {
            height,
            ..options(encoder, preset, full)
        };
        let runs = [false, true].map(|new| -> Result<Run> {
            let mut it = open(new, &cfg, width, hdr)?;
            let mut run = Run {
                size: it.size(),
                ..Default::default()
            };
            for i in 0..40u64 {
                run.step(&mut *it, i % 15 == 0, i % 3 == 0, i * 16);
            }
            // Let an asynchronous encoder hand out the last ones.
            thread::sleep(Duration::from_millis(50));
            run.step(&mut *it, false, false, 640);
            Ok(run)
        });
        match runs {
            [Ok(old), Ok(new)] => {
                // How many frames are still inside an asynchronous encoder depends on time.
                let n = old.frames.len().min(new.frames.len());
                let cut = |r: Run| Run {
                    frames: r.frames[..n].to_vec(),
                    ..r
                };
                assert!(n >= 30, "{what} {n}");
                compare(&what, &cut(old), &cut(new), false);
            }
            [Err(old), Err(new)] => {
                println!("{what}: both {old}");
                assert_eq!(old, new, "{what}");
            }
            [old, new] => panic!("{what}: {:?} {:?}", old.err(), new.err()),
        }
    }
}

/// What the made-up monitor does next.
#[derive(Clone, Debug)]
enum Step {
    Picture(u32),
    /// Only the pointer moved.
    Pointer,
    Timeout,
    Fail(windows::core::HRESULT),
    /// The same failure, found when the last picture is given back.
    FailRelease(windows::core::HRESULT),
    /// A picture of another size.
    Resized,
    /// Opening it again fails that often with access denied.
    Busy(u32),
    /// The mode has another size when it is opened again.
    NewMode,
}
struct Script {
    steps: VecDeque<Step>,
    busy: u32,
    size: (u32, u32),
    held: bool,
    opened: u32,
}
#[implement(
    IDXGIOutput5,
    IDXGIOutput4,
    IDXGIOutput3,
    IDXGIOutput2,
    IDXGIOutput1,
    IDXGIOutput
)]
struct Monitor {
    script: Rc<RefCell<Script>>,
    hdr: bool,
}
#[implement(IDXGIOutputDuplication)]
struct Duplication {
    script: Rc<RefCell<Script>>,
    size: (u32, u32),
    device: ID3D11Device,
    hdr: bool,
}
type Win<T> = windows::core::Result<T>;
fn no<T>() -> Win<T> {
    Err(E_NOTIMPL.into())
}
macro_rules! object {
    ($kind:ty) => {
        impl IDXGIObject_Impl for $kind {
            fn SetPrivateData(
                &self,
                _: *const GUID,
                _: u32,
                _: *const std::ffi::c_void,
            ) -> Win<()> {
                no()
            }
            fn SetPrivateDataInterface(&self, _: *const GUID, _: Ref<IUnknown>) -> Win<()> {
                no()
            }
            fn GetPrivateData(
                &self,
                _: *const GUID,
                _: *mut u32,
                _: *mut std::ffi::c_void,
            ) -> Win<()> {
                no()
            }
            fn GetParent(&self, _: *const GUID, _: *mut *mut std::ffi::c_void) -> Win<()> {
                no()
            }
        }
    };
}
object!(Monitor_Impl);
object!(Duplication_Impl);
impl IDXGIOutput_Impl for Monitor_Impl {
    fn GetDesc(&self) -> Win<DXGI_OUTPUT_DESC> {
        Ok(DXGI_OUTPUT_DESC {
            // The place of a real one, its picture is never read.
            Monitor: unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) },
            DesktopCoordinates: RECT {
                left: 0,
                top: 0,
                right: 640,
                bottom: 360,
            },
            AttachedToDesktop: true.into(),
            Rotation: DXGI_MODE_ROTATION_IDENTITY,
            ..Default::default()
        })
    }
    fn GetDisplayModeList(
        &self,
        _: DXGI_FORMAT,
        _: DXGI_ENUM_MODES,
        _: *mut u32,
        _: *mut DXGI_MODE_DESC,
    ) -> Win<()> {
        no()
    }
    fn FindClosestMatchingMode(
        &self,
        _: *const DXGI_MODE_DESC,
        _: *mut DXGI_MODE_DESC,
        _: Ref<IUnknown>,
    ) -> Win<()> {
        no()
    }
    fn WaitForVBlank(&self) -> Win<()> {
        no()
    }
    fn TakeOwnership(&self, _: Ref<IUnknown>, _: BOOL) -> Win<()> {
        no()
    }
    fn ReleaseOwnership(&self) {}
    fn GetGammaControlCapabilities(&self, _: *mut DXGI_GAMMA_CONTROL_CAPABILITIES) -> Win<()> {
        no()
    }
    fn SetGammaControl(&self, _: *const DXGI_GAMMA_CONTROL) -> Win<()> {
        no()
    }
    fn GetGammaControl(&self, _: *mut DXGI_GAMMA_CONTROL) -> Win<()> {
        no()
    }
    fn SetDisplaySurface(&self, _: Ref<IDXGISurface>) -> Win<()> {
        no()
    }
    fn GetDisplaySurfaceData(&self, _: Ref<IDXGISurface>) -> Win<()> {
        no()
    }
    fn GetFrameStatistics(&self, _: *mut DXGI_FRAME_STATISTICS) -> Win<()> {
        no()
    }
}
impl IDXGIOutput1_Impl for Monitor_Impl {
    fn GetDisplayModeList1(
        &self,
        _: DXGI_FORMAT,
        _: DXGI_ENUM_MODES,
        _: *mut u32,
        _: *mut DXGI_MODE_DESC1,
    ) -> Win<()> {
        no()
    }
    fn FindClosestMatchingMode1(
        &self,
        _: *const DXGI_MODE_DESC1,
        _: *mut DXGI_MODE_DESC1,
        _: Ref<IUnknown>,
    ) -> Win<()> {
        no()
    }
    fn GetDisplaySurfaceData1(&self, _: Ref<IDXGIResource>) -> Win<()> {
        no()
    }
    fn DuplicateOutput(&self, device: Ref<IUnknown>) -> Win<IDXGIOutputDuplication> {
        self.open(device, false)
    }
}
impl Monitor_Impl {
    fn open(&self, device: Ref<IUnknown>, hdr: bool) -> Win<IDXGIOutputDuplication> {
        let mut s = self.script.borrow_mut();
        // Only one duplication may exist, each holds the script.
        if Rc::strong_count(&self.script) > 2 {
            return Err(E_INVALIDARG.into());
        }
        if s.busy > 0 {
            s.busy -= 1;
            return Err(E_ACCESSDENIED.into());
        }
        s.opened += 1;
        Ok(Duplication {
            script: self.script.clone(),
            size: s.size,
            device: device.ok()?.cast()?,
            hdr,
        }
        .into())
    }
}
impl IDXGIOutput2_Impl for Monitor_Impl {
    fn SupportsOverlays(&self) -> BOOL {
        false.into()
    }
}
impl IDXGIOutput3_Impl for Monitor_Impl {
    fn CheckOverlaySupport(&self, _: DXGI_FORMAT, _: Ref<IUnknown>) -> Win<u32> {
        no()
    }
}
impl IDXGIOutput4_Impl for Monitor_Impl {
    fn CheckOverlayColorSpaceSupport(
        &self,
        _: DXGI_FORMAT,
        _: DXGI_COLOR_SPACE_TYPE,
        _: Ref<IUnknown>,
    ) -> Win<u32> {
        no()
    }
}
impl IDXGIOutput5_Impl for Monitor_Impl {
    fn DuplicateOutput1(
        &self,
        device: Ref<IUnknown>,
        _: u32,
        count: u32,
        formats: *const DXGI_FORMAT,
    ) -> Win<IDXGIOutputDuplication> {
        // The forced test asks for HDR only, a real HDR monitor for both.
        assert_eq!(
            (count, unsafe { *formats }),
            (1, DXGI_FORMAT_R16G16B16A16_FLOAT)
        );
        if self.hdr {
            self.open(device, true)
        } else {
            no()
        }
    }
}
impl IDXGIOutputDuplication_Impl for Duplication_Impl {
    fn GetDesc(&self, desc: *mut DXGI_OUTDUPL_DESC) {
        let desc = unsafe { &mut *desc };
        *desc = Default::default();
        (desc.ModeDesc.Width, desc.ModeDesc.Height) = self.size;
        desc.Rotation = DXGI_MODE_ROTATION_IDENTITY;
    }
    fn AcquireNextFrame(
        &self,
        wait: u32,
        info: *mut DXGI_OUTDUPL_FRAME_INFO,
        out: OutRef<IDXGIResource>,
    ) -> Win<()> {
        let mut s = self.script.borrow_mut();
        assert!(!s.held, "the last frame was not given back");
        // Both sides have to wait in the same places.
        assert!(wait == 0 || wait == 50);
        let info = unsafe { &mut *info };
        *info = Default::default();
        let step = s.steps.pop_front().unwrap_or(Step::Timeout);
        let (size, seed) = match step {
            Step::Picture(seed) => {
                info.LastPresentTime = 1;
                (self.size, seed)
            }
            Step::Pointer => {
                info.LastMouseUpdateTime = 1;
                (self.size, 0)
            }
            Step::Resized => {
                info.LastPresentTime = 1;
                ((800, 600), 0)
            }
            Step::Timeout | Step::Busy(_) | Step::NewMode => {
                return Err(DXGI_ERROR_WAIT_TIMEOUT.into());
            }
            Step::Fail(code) | Step::FailRelease(code) => {
                match s.steps.front() {
                    Some(&Step::Busy(n)) => s.busy = n,
                    Some(Step::NewMode) => s.size = (1280, 720),
                    _ => return Err(code.into()),
                }
                s.steps.pop_front();
                return Err(code.into());
            }
        };
        out.write(Some(texture(&self.device, size, seed, self.hdr)?.cast()?))?;
        s.held = true;
        Ok(())
    }
    fn GetFrameDirtyRects(&self, _: u32, _: *mut RECT, _: *mut u32) -> Win<()> {
        no()
    }
    fn GetFrameMoveRects(&self, _: u32, _: *mut DXGI_OUTDUPL_MOVE_RECT, _: *mut u32) -> Win<()> {
        no()
    }
    fn GetFramePointerShape(
        &self,
        _: u32,
        _: *mut std::ffi::c_void,
        _: *mut u32,
        _: *mut DXGI_OUTDUPL_POINTER_SHAPE_INFO,
    ) -> Win<()> {
        no()
    }
    fn MapDesktopSurface(&self) -> Win<DXGI_MAPPED_RECT> {
        no()
    }
    fn UnMapDesktopSurface(&self) -> Win<()> {
        no()
    }
    fn ReleaseFrame(&self) -> Win<()> {
        let mut s = self.script.borrow_mut();
        assert!(s.held);
        s.held = false;
        if let Some(Step::FailRelease(code)) = s.steps.front() {
            let code = *code;
            s.steps.pop_front();
            return Err(code.into());
        }
        Ok(())
    }
}
/// Colours, edges and noise of `seed`, a little like a real screen.
fn pixels((width, height): (u32, u32), seed: u32) -> Vec<[u8; 4]> {
    let mut noise = seed.wrapping_mul(2654435761) | 1;
    (0..width * height)
        .map(|i| {
            let (x, y) = (i % width, i / width);
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            if (x / 40 + y / 40 + seed) % 5 == 0 {
                [noise as u8, (noise >> 8) as u8, (noise >> 16) as u8, 255]
            } else {
                [(x + seed * 7) as u8, (y * 2) as u8, (x / 3 + y) as u8, 255]
            }
        })
        .collect()
}
fn texture(device: &ID3D11Device, size: (u32, u32), seed: u32, hdr: bool) -> Win<ID3D11Texture2D> {
    let sdr = pixels(size, seed);
    // Half floats of values up to 4, as bits: exponent and mantissa from the byte.
    let float: Vec<[u16; 4]> = sdr
        .iter()
        .map(|p| [p[2], p[1], p[0], 120].map(|v| 0x3000 + v as u16 * 0x24))
        .collect();
    let desc = D3D11_TEXTURE2D_DESC {
        Width: size.0,
        Height: size.1,
        MipLevels: 1,
        ArraySize: 1,
        Format: if hdr {
            DXGI_FORMAT_R16G16B16A16_FLOAT
        } else {
            DXGI_FORMAT_B8G8R8A8_UNORM
        },
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
        ..Default::default()
    };
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: if hdr {
            float.as_ptr().cast()
        } else {
            sdr.as_ptr().cast()
        },
        SysMemPitch: size.0 * if hdr { 8 } else { 4 },
        ..Default::default()
    };
    let mut made = None;
    unsafe { device.CreateTexture2D(&desc, Some(&data), Some(&mut made))? };
    Ok(made.unwrap())
}

#[test]
#[ignore = "Uses a made-up monitor with generated pictures, requires NVIDIA"]
fn a_made_up_monitor_matches() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let lost = DXGI_ERROR_ACCESS_LOST;
    let calm = || {
        let mut steps = vec![
            Step::Timeout,
            Step::Picture(1),
            Step::Timeout,
            Step::Pointer,
        ];
        steps.extend((2..20).map(Step::Picture));
        steps.extend([
            Step::Pointer,
            Step::Pointer,
            Step::Timeout,
            Step::Picture(20),
        ]);
        steps
    };
    let after = |extra: &[Step]| {
        let mut steps = calm();
        steps.extend_from_slice(extra);
        steps.extend([
            Step::Timeout,
            Step::Pointer,
            Step::Picture(21),
            Step::Timeout,
            Step::Picture(22),
        ]);
        steps
    };
    let scripts = [
        ("calm", calm()),
        ("lost", after(&[Step::Fail(lost)])),
        ("lost at release", after(&[Step::FailRelease(lost)])),
        ("lost and busy", after(&[Step::Fail(lost), Step::Busy(3)])),
        (
            "lost and too busy",
            after(&[Step::Fail(lost), Step::Busy(9)]),
        ),
        (
            "lost to another mode",
            after(&[Step::Fail(lost), Step::NewMode]),
        ),
        (
            "lost three times",
            after(&[
                Step::Fail(lost),
                Step::Picture(5),
                Step::Fail(lost),
                Step::Fail(lost),
            ]),
        ),
        ("lost too often", after(&vec![Step::Fail(lost); 4])),
        ("resized", after(&[Step::Resized])),
        (
            "device removed",
            after(&[Step::Fail(DXGI_ERROR_DEVICE_REMOVED)]),
        ),
        ("locked", after(&[Step::Fail(E_ACCESSDENIED)])),
        (
            "session gone",
            after(&[Step::Fail(DXGI_ERROR_SESSION_DISCONNECTED)]),
        ),
    ];
    for (name, steps) in scripts {
        for (encoder, full, hdr, height, cursor) in [
            ("nvenc", false, false, 0, false),
            ("nvenc", true, false, 0, false),
            ("nvenc", true, true, 0, false),
            ("nvenc", false, true, 180, false),
            ("nvenc", false, false, 0, true),
            ("cpu", false, false, 0, false),
        ] {
            let what =
                format!("{name}: {encoder} full {full} hdr {hdr} -> {height} cursor {cursor}");
            let cfg = Options {
                cursor,
                height,
                ..options(encoder, "balanced", full)
            };
            let [old, new] = [false, true].map(|new| {
                let script = Rc::new(RefCell::new(Script {
                    steps: steps.clone().into(),
                    busy: 0,
                    size: (640, 360),
                    held: false,
                    opened: 0,
                }));
                let output: IDXGIOutput = Monitor {
                    script: script.clone(),
                    hdr,
                }
                .into();
                let mut it: Boxed = if new {
                    Box::new(Encoder::open_output(&cfg, hdr, output).unwrap())
                } else {
                    unsafe { old::vx_fake(output.as_raw()) };
                    let it = old::Encoder::open_as(&cfg, 0, hdr);
                    unsafe { old::vx_fake(std::ptr::null_mut()) };
                    Box::new(it.unwrap())
                };
                let mut run = Run {
                    size: it.size(),
                    ..Default::default()
                };
                for i in 0..40u64 {
                    run.step(&mut *it, i % 15 == 0, i % 4 == 0, i * 16);
                    if run.answers.last().unwrap().is_err() {
                        break;
                    }
                }
                let s = script.borrow();
                (run, s.steps.len(), s.opened)
            });
            assert_eq!((old.1, old.2), (new.1, new.2), "{what}");
            println!(
                "opened {} times, last answer {:?}",
                old.2,
                old.0.answers.last()
            );
            if cursor {
                // The real pointer may move between the two runs.
                assert_eq!(old.0.answers, new.0.answers, "{what}");
            } else {
                compare(&what, &old.0, &new.0, false);
            }
        }
    }
}

/// A small window with a generated picture, moved by its own thread.
struct Shown {
    window: isize,
    thread: Option<thread::JoinHandle<()>>,
}
impl Shown {
    fn new(extra: WINDOW_EX_STYLE) -> Self {
        unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            unsafe {
                match m {
                    WM_PAINT => {
                        let mut paint = PAINTSTRUCT::default();
                        let dc = BeginPaint(h, &mut paint);
                        let mut r = RECT::default();
                        let _ = GetClientRect(h, &mut r);
                        let picture = pixels((r.right as u32, r.bottom as u32), 3);
                        let info = BITMAPINFO {
                            bmiHeader: BITMAPINFOHEADER {
                                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                                biWidth: r.right,
                                biHeight: -r.bottom,
                                biPlanes: 1,
                                biBitCount: 32,
                                ..Default::default()
                            },
                            ..Default::default()
                        };
                        StretchDIBits(
                            dc,
                            0,
                            0,
                            r.right,
                            r.bottom,
                            0,
                            0,
                            r.right,
                            r.bottom,
                            Some(picture.as_ptr().cast()),
                            &info,
                            DIB_RGB_COLORS,
                            SRCCOPY,
                        );
                        let _ = EndPaint(h, &paint);
                        LRESULT(0)
                    }
                    WM_CLOSE => {
                        let _ = DestroyWindow(h);
                        PostQuitMessage(0);
                        LRESULT(0)
                    }
                    _ => DefWindowProcW(h, m, w, l),
                }
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = thread::spawn(move || unsafe {
            let class = w!("QUANT.CaptureTest");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(proc),
                lpszClassName: class,
                style: CS_HREDRAW | CS_VREDRAW,
                ..Default::default()
            });
            let style = extra | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
            let h = CreateWindowExW(
                style,
                class,
                w!("QUANT capture test"),
                WS_POPUP,
                20,
                20,
                480,
                300,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            tx.send(h.0 as isize).unwrap();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
        });
        Self {
            window: rx.recv().unwrap(),
            thread: Some(thread),
        }
    }
    fn hwnd(&self) -> HWND {
        HWND(self.window as _)
    }
    fn resize(&self, width: i32, height: i32) {
        let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
        unsafe { SetWindowPos(self.hwnd(), None, 0, 0, width, height, flags) }.unwrap();
        // Repainted before the next look at it.
        unsafe {
            let _ = UpdateWindow(self.hwnd());
        }
    }
    fn close(&mut self) {
        if let Some(thread) = self.thread.take() {
            unsafe { PostMessageW(Some(self.hwnd()), WM_CLOSE, WPARAM(0), LPARAM(0)) }.unwrap();
            thread.join().unwrap();
        }
    }
}
impl Drop for Shown {
    fn drop(&mut self) {
        self.close();
    }
}

#[test]
#[ignore = "Shows a small window for a few seconds and captures it, requires NVIDIA"]
fn a_window_matches() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    // Windows refuses to capture a tool window.
    let tool = Shown::new(WS_EX_TOOLWINDOW);
    let cfg = Options {
        window: tool.window as usize,
        ..options("auto", "balanced", false)
    };
    let [old, new] = [false, true].map(|new| open(new, &cfg, 0, false).err());
    println!("tool window: {old:?}");
    assert!(old.is_some());
    assert_eq!(old, new);
    drop(tool);
    for (encoder, full, hdr, height) in [
        ("nvenc", false, false, 0),
        ("nvenc", true, false, 0),
        ("nvenc", false, true, 0),
        ("hevc", false, false, 1440),
        ("cpu", false, false, 0),
    ] {
        let what = format!("window {encoder} full {full} hdr {hdr} -> {height}");
        let mut shown = Shown::new(WS_EX_APPWINDOW);
        thread::sleep(Duration::from_millis(300));
        let cfg = Options {
            cursor: false,
            window: shown.window as usize,
            height,
            ..options(encoder, "balanced", full)
        };
        let [mut old, mut new] = [false, true].map(|new| open(new, &cfg, 0, hdr).unwrap());
        let mut ms = 0;
        for (width, height) in [(480, 300), (700, 260), (200, 340), (480, 300)] {
            shown.resize(width, height);
            // Until the last picture of this size has come, then one keyframe of it.
            let until = Instant::now() + Duration::from_millis(500);
            while Instant::now() < until {
                for it in [&mut old, &mut new] {
                    it.step(false, false, ms).unwrap();
                    while it.next().is_some() {}
                }
                ms += 16;
                thread::sleep(Duration::from_millis(8));
            }
            let runs = [&mut old, &mut new].map(|it| {
                let mut run = Run {
                    size: it.size(),
                    ..Default::default()
                };
                run.step(&mut **it, true, true, ms);
                run
            });
            ms += 16;
            compare(
                &format!("{what} {width}x{height}"),
                &runs[0],
                &runs[1],
                true,
            );
            // The picture of the window, not two equal black ones.
            let shown = decode(&runs[1]);
            let bright = shown.iter().filter(|&&v| v > 128).count();
            assert!(bright > shown.len() / 20, "{what} {bright}");
        }
        shown.close();
        let gone = [old.step(true, true, ms), new.step(true, true, ms)];
        assert_eq!(gone, [Err("windowGone".into()), Err("windowGone".into())]);
        assert_eq!(open(true, &cfg, 0, hdr).err(), Some("windowGone".into()));
    }
}

/// Handles, private memory and video memory of this process.
fn used() -> [i64; 4] {
    use windows_sys::Win32::System::Threading::*;
    unsafe {
        let me = GetCurrentProcess();
        let mut handles = 0;
        GetProcessHandleCount(me, &mut handles);
        let gui = GetGuiResources(me, GR_GDIOBJECTS) + GetGuiResources(me, GR_USEROBJECTS);
        let mut memory: windows_sys::Win32::System::ProcessStatus::PROCESS_MEMORY_COUNTERS_EX =
            std::mem::zeroed();
        memory.cb = size_of_val(&memory) as u32;
        windows_sys::Win32::System::ProcessStatus::K32GetProcessMemoryInfo(
            me,
            (&raw mut memory).cast(),
            memory.cb,
        );
        let factory: IDXGIFactory1 = CreateDXGIFactory1().unwrap();
        let adapter: IDXGIAdapter3 = factory.EnumAdapters1(0).unwrap().cast().unwrap();
        let mut video = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        adapter
            .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut video)
            .unwrap();
        [
            handles as i64,
            gui as i64,
            memory.PrivateUsage as i64 / 1024,
            video.CurrentUsage as i64 / 1024,
        ]
    }
}
#[test]
#[ignore = "Opens and closes every encoder many times with generated pictures"]
fn nothing_leaks() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let mut shown = Shown::new(WS_EX_APPWINDOW);
    let window = shown.window as usize;
    for (encoder, full, hdr, window) in [
        ("nvenc", false, false, 0),
        ("nvenc", true, true, 0),
        ("cpu", false, false, 0),
        ("nvenc", false, false, window),
        // Every one fails to open.
        ("nvenc", false, false, 1),
    ] {
        let [old, new] = [false, true].map(|new| {
            let cfg = Options { window, ..options(encoder, "balanced", full) };
            let round = |n: u64| {
                let Ok(mut it) = open(new, &cfg, if window == 0 { 640 } else { 0 }, hdr) else {
                    assert_eq!(window, 1);
                    return;
                };
                // Closed with pictures still inside, and sometimes without any.
                for i in 0..n % 5 {
                    it.step(i == 0, true, i * 16).unwrap();
                }
            };
            (0..15).for_each(round);
            // A leak climbs in every block, the memory of a driver goes up and down.
            let blocks: Vec<_> = (0..5)
                .map(|_| {
                    let before = used();
                    (0..20).for_each(round);
                    std::array::from_fn(|i| used()[i] - before[i])
                })
                .collect();
            println!("{encoder} full {full} hdr {hdr} window {} new {new}: handles, gui, KB, video KB {blocks:?}", window != 0);
            blocks.into_iter().reduce(|a: [i64; 4], b| std::array::from_fn(|i| a[i].min(b[i]))).unwrap()
        });
        // Windows and the NVIDIA driver keep some handles of their own, with both versions.
        assert!(
            new[0] <= old[0].max(0) + 5 && new[1] < 5 && new[2] < 5_000 && new[3] < 5_000,
            "{old:?} {new:?}"
        );
    }
    shown.close();
}

/// For an empty virtual machine: both versions on its real monitor.
#[test]
#[ignore = "Captures the real desktop"]
fn a_real_monitor_matches() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    for (test, height) in [(0, 0), (0, 480), (WITHOUT_DUPLICATION, 0)] {
        let cfg = Options {
            cursor: false,
            height,
            ..options("auto", "balanced", false)
        };
        // One after the other, a still screen gives both the same picture.
        let [old, new] = [false, true].map(|new| {
            let mut it = open(new, &cfg, test, false).unwrap();
            let mut run = Run {
                size: it.size(),
                ..Default::default()
            };
            for i in 0..30u64 {
                it.step(false, true, i * 16).unwrap();
                while it.next().is_some() {}
                thread::sleep(Duration::from_millis(16));
            }
            for i in 30..34u64 {
                run.step(&mut *it, true, true, i * 16);
            }
            run
        });
        println!("monitor {test} {height}: {:?} {:?}", old.size, new.size);
        compare(&format!("monitor {test} {height}"), &old, &new, true);
    }
}

/// NVIDIA's Media Foundation encoder crashed the process when it was released
/// while a thread of its own was still at work.
#[test]
#[ignore = "Opens and closes the hardware encoder of Media Foundation many times"]
fn the_hardware_encoder_closes() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    for new in [false, true] {
        for n in 0..150u64 {
            let mut it = open(new, &options("amf", "balanced", false), 640, false).unwrap();
            for i in 0..n % 5 {
                it.step(i == 0, true, i * 16).unwrap();
            }
        }
    }
}

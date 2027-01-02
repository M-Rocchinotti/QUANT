// Capture and encode for clips and recordings. The GPU video processor converts
// and scales a captured picture to NV12, then NVENC or a Media Foundation H.264
// encoder compresses it. All resources stay on the capture thread.
use super::{
    Frame, MfScope, Options, codec_id,
    convert::Converter,
    failure,
    hdr::{self, ToneMap},
    mft::Mft,
    nvenc::Nvenc,
    picture::Picture,
    source::{Duplication, Generated, Look, Source, Target, Window, find_output},
};
use std::{collections::VecDeque, sync::Once};
use windows::{
    Win32::{
        Foundation::{HMODULE, HWND, LUID},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN},
            Direct3D11::*,
            Dxgi::{Common::DXGI_MODE_ROTATION_IDENTITY, *},
            Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromWindow},
        },
        System::Com::CoIncrementMTAUsage,
        UI::WindowsAndMessaging::IsWindow,
    },
    core::{HRESULT, Interface},
};

/// A Windows error code, or a number of our own that `failure` knows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Code(pub i32);
impl From<HRESULT> for Code {
    fn from(code: HRESULT) -> Self {
        Self(code.0)
    }
}
impl From<windows::core::Error> for Code {
    fn from(e: windows::core::Error) -> Self {
        e.code().into()
    }
}
/// Runs a Direct3D call that returns its object through a pointer.
pub fn resource<T>(
    create: impl FnOnce(Option<*mut Option<T>>) -> windows::core::Result<()>,
) -> Result<T, Code> {
    let mut made = None;
    create(Some(&mut made))?;
    made.ok_or(Code(-1))
}

#[derive(Clone, Copy, PartialEq)]
pub enum Quality {
    Fast,
    Balanced,
    Best,
}
/// What an encoder is opened with.
#[derive(Clone, Copy)]
pub struct Setup {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub mbps: u32,
    pub quality: Quality,
}
pub trait Codec {
    /// Encodes one picture. Finished ones are added to `out` in decode order.
    fn encode(
        &mut self,
        picture: &ID3D11Texture2D,
        ms: u64,
        key: bool,
        out: &mut VecDeque<Frame>,
    ) -> Result<(), Code>;
}

pub struct Encoder {
    pub w: u32,
    pub h: u32,
    pub hevc: bool,
    codec: Box<dyn Codec>,
    source: Source,
    cursor: bool,
    /// A picture was taken, an unchanged source can be encoded again.
    have: bool,
    picture: Picture,
    /// None when the encoder reads the picture itself.
    converter: Option<Converter>,
    done: VecDeque<Frame>,
    _mf: MfScope,
}
/// Captures the monitor as if Windows refused duplication, for tests.
pub const WITHOUT_DUPLICATION: u32 = u32::MAX;
impl Encoder {
    /// `test` > 0 encodes generated frames of that width instead of a display.
    pub fn open(cfg: &Options, test: u32) -> super::Result<Self> {
        Self::open_as(cfg, test, false)
    }
    /// `forced` takes the HDR path, so tests can run it on an SDR monitor.
    pub fn open_as(cfg: &Options, test: u32, forced: bool) -> super::Result<Self> {
        Self::start(cfg, test, forced).map_err(|e| failure(e.0))
    }
    fn start(cfg: &Options, test: u32, forced: bool) -> Result<Self, Code> {
        // windows-rs keeps capture factories for the whole process. Without this the
        // last CoUninitialize unloads them and the next window capture crashes.
        static KEEP: Once = Once::new();
        KEEP.call_once(|| {
            let _ = unsafe { CoIncrementMTAUsage() };
        });
        let scope = MfScope::new()?;
        // Duplication works only on the GPU that drives the monitor.
        let (adapter, output) = if is_generated(test) || cfg.window != 0 {
            (None, None)
        } else {
            let (adapter, output) = find_output(cfg.monitor)?;
            (Some(adapter), Some(output))
        };
        Self::build(cfg, test, forced, adapter, output, scope)
    }
    fn build(
        cfg: &Options,
        test: u32,
        forced: bool,
        adapter: Option<IDXGIAdapter1>,
        output: Option<IDXGIOutput>,
        scope: MfScope,
    ) -> Result<Self, Code> {
        let (device, context, luid) = open_device(adapter.as_ref())?;
        // Tests force the HDR path: a picture 2.5 times brighter, or an SDR desktop read as scRGB.
        let white = |monitor| match forced {
            true => Some(if test > 0 { 2.5 } else { 1. }),
            false => hdr::white(monitor),
        };
        let (source, size, white) = if let Some(output) = output {
            open_monitor(
                &device,
                output,
                white,
                test == WITHOUT_DUPLICATION,
                forced,
                cfg.cursor,
            )?
        } else if is_generated(test) {
            let size = (test & !1, test * 9 / 16 & !1);
            (
                Source::Generated(Generated::default()),
                size,
                forced.then_some(2.5),
            )
        } else {
            let window = HWND(cfg.window as _);
            if !unsafe { IsWindow(Some(window)) }.as_bool() {
                return Err(Code(-8));
            }
            let white = white(unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) });
            let it = Window::open(&device, Target::Window(window), white.is_some(), cfg.cursor)?;
            let size = it.size();
            (Source::Window(it), size, white)
        };
        let (width, height) = output_size(size, cfg.height);
        if [width, height].iter().any(|n| !(64..=8192).contains(n)) {
            return Err(Code(-3));
        }
        let setup = Setup {
            width,
            height,
            fps: cfg.fps,
            mbps: cfg.bitrate,
            quality: match cfg.preset.as_str() {
                "fast" => Quality::Fast,
                "quality" => Quality::Best,
                _ => Quality::Balanced,
            },
        };
        let tone = white
            .map(|white| ToneMap::new(&device, white))
            .transpose()?;
        let picture = Picture::new(&device, &context, size, tone)?;
        let resizes = matches!(source, Source::Window(_));
        let (codec, converter, hevc) = open_codec(&picture, resizes, &setup, luid, cfg)?;
        Ok(Self {
            w: width,
            h: height,
            hevc,
            codec,
            source,
            cursor: cfg.cursor,
            have: false,
            picture,
            converter,
            done: VecDeque::new(),
            _mf: scope,
        })
    }
    /// Captures and submits a frame. False when the source did not change.
    /// `repeat` submits an unchanged source again for a constant frame rate.
    pub fn frame(&mut self, key: bool, repeat: bool, ms: u64) -> super::Result<bool> {
        self.submit(key, repeat, ms).map_err(|e| failure(e.0))
    }
    fn submit(&mut self, key: bool, repeat: bool, ms: u64) -> Result<bool, Code> {
        let before = (self.picture.width, self.picture.height);
        match self.source.look(&mut self.picture, self.cursor)? {
            Look::New => {
                if let Some(converter) = &mut self.converter {
                    if (self.picture.width, self.picture.height) != before {
                        converter.follow(&self.picture)?;
                    }
                    converter.run()?;
                }
                self.have = true;
            }
            Look::Same if self.have && (key || repeat) => {}
            Look::Same => return Ok(false),
            Look::Reopened => {
                super::super::note("display reopened");
                return Ok(false);
            }
        }
        let picture = self
            .converter
            .as_ref()
            .map_or(&self.picture.texture, |c| c.result());
        self.codec.encode(picture, ms, key, &mut self.done)?;
        Ok(true)
    }
    /// The next finished frame in decode order.
    pub fn packet(&mut self) -> Option<Frame> {
        self.done.pop_front()
    }
    /// Captures a monitor that the test made up.
    #[cfg(test)]
    pub fn open_output(cfg: &Options, forced: bool, output: IDXGIOutput) -> super::Result<Self> {
        let scope = MfScope::new().map_err(super::err)?;
        Self::build(cfg, 0, forced, None, Some(output), scope).map_err(|e| failure(e.0))
    }
    #[cfg(test)]
    pub fn lose(&mut self) {
        if let Source::Monitor(it) = &mut self.source {
            it.lose();
        }
    }
}

/// Whether `test` asks for generated pictures of that width.
fn is_generated(test: u32) -> bool {
    test > 0 && test != WITHOUT_DUPLICATION
}
fn open_device(
    adapter: Option<&IDXGIAdapter1>,
) -> Result<(ID3D11Device, ID3D11DeviceContext, LUID), Code> {
    let adapter = adapter.map(|a| a.cast::<IDXGIAdapter>()).transpose()?;
    let kind = if adapter.is_some() {
        D3D_DRIVER_TYPE_UNKNOWN
    } else {
        D3D_DRIVER_TYPE_HARDWARE
    };
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    let mut context = None;
    unsafe {
        let device: ID3D11Device = resource(|p| {
            let none = HMODULE::default();
            let context = Some(&raw mut context);
            D3D11CreateDevice(
                adapter.as_ref(),
                kind,
                none,
                flags,
                None,
                D3D11_SDK_VERSION,
                p,
                None,
                context,
            )
        })?;
        let context: ID3D11DeviceContext = context.ok_or(Code(-1))?;
        if let Ok(guard) = context.cast::<ID3D11Multithread>() {
            let _ = guard.SetMultithreadProtected(true);
        }
        let luid = device
            .cast::<IDXGIDevice>()?
            .GetAdapter()?
            .GetDesc()?
            .AdapterLuid;
        Ok((device, context, luid))
    }
}
/// The source for a monitor, its size and its SDR white when it is in HDR.
fn open_monitor(
    device: &ID3D11Device,
    output: IDXGIOutput,
    white: impl Fn(HMONITOR) -> Option<f32>,
    refuse: bool,
    forced: bool,
    cursor: bool,
) -> Result<(Source, (u32, u32), Option<f32>), Code> {
    let desc = unsafe { output.GetDesc()? };
    if !desc.AttachedToDesktop.as_bool() || desc.Rotation != DXGI_MODE_ROTATION_IDENTITY {
        return Err(Code(-2));
    }
    let white = white(desc.Monitor);
    let opened = if refuse {
        Err(DXGI_ERROR_UNSUPPORTED.into())
    } else {
        Duplication::open(device, output, white, forced)
    };
    let (source, size) = match opened {
        Ok(it) => {
            let size = it.size();
            (Source::Monitor(it), size)
        }
        // Hybrid graphics may refuse for as long as a fullscreen game runs, and
        // other programs may hold all duplications. Trying again would not help.
        Err(Code(code))
            if [
                DXGI_ERROR_UNSUPPORTED.0,
                DXGI_ERROR_NOT_CURRENTLY_AVAILABLE.0,
            ]
            .contains(&code) =>
        {
            let it = Window::open(
                device,
                Target::Monitor(desc.Monitor),
                white.is_some(),
                cursor,
            )?;
            let size = it.size();
            (Source::Window(it), size)
        }
        Err(e) => return Err(e),
    };
    if [size.0, size.1]
        .iter()
        .any(|n| *n == 0 || n % 2 != 0 || *n > 8192)
    {
        return Err(Code(-3));
    }
    Ok((source, size, white))
}
/// Up to 1080p the chosen height is a limit. 1440p and 4K are exact and scale up
/// on the GPU: YouTube gives those uploads a better codec and bitrate.
fn output_size((width, height): (u32, u32), wanted: u32) -> (u32, u32) {
    if wanted == 0 || (wanted >= height && wanted < 1440) {
        return (width, height);
    }
    let wanted = wanted & !1;
    (
        (width as f64 * wanted as f64 / height as f64 + 0.5) as u32 & !1,
        wanted,
    )
}
type Opened = (Box<dyn Codec>, Option<Converter>, bool);
/// Opens the chosen encoder, for "auto" the first one that works: NVENC, the
/// encoder of the graphics card, the software encoder of Windows.
fn open_codec(
    picture: &Picture,
    resizes: bool,
    setup: &Setup,
    luid: LUID,
    cfg: &Options,
) -> Result<Opened, Code> {
    let id = codec_id(&cfg.encoder);
    if cfg.full_color && id <= 2 {
        let full = || -> Result<Opened, Code> {
            // A fixed-size monitor already supplies the RGB texture NVENC needs.
            // Window capture can resize, so it always uses stable output slots.
            let same = !resizes && (setup.width, setup.height) == (picture.width, picture.height);
            let converter = if same {
                None
            } else {
                Some(Converter::new(picture, setup, true, 1)?)
            };
            // HEVC: Windows decodes HEVC 4:4:4 with the HEVC extension, H.264 4:4:4 not at all.
            let codec = Nvenc::new(&picture.device, setup, true, true)?;
            Ok((Box::new(codec), converter, true))
        };
        if let Ok(opened) = full() {
            return Ok(opened);
        }
    }
    let open = |id| -> Result<Opened, Code> {
        // NVENC and the software encoder are done with a picture before they
        // return. An asynchronous one may keep a few.
        let converter = Converter::new(picture, setup, false, if id == 3 { 4 } else { 1 })?;
        let codec: Box<dyn Codec> = match id {
            1 | 2 => Box::new(Nvenc::new(&picture.device, setup, id == 2, false)?),
            _ => Box::new(Mft::new(&picture.device, (id == 3).then_some(luid), setup)?),
        };
        Ok((codec, Some(converter), id == 2))
    };
    match id {
        0 => open(1).or_else(|_| open(3)).or_else(|_| open(4)),
        id => open(id),
    }
}

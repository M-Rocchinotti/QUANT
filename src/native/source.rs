// Where the pictures come from: a monitor through DXGI desktop duplication, a
// window through Windows.Graphics.Capture, or generated ones for tests.
use super::{
    encoder::{Code, resource},
    hdr,
    picture::Picture,
};
use std::{
    thread,
    time::{Duration, Instant},
};
use windows::{
    Graphics::{
        Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession},
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::{E_ACCESSDENIED, HWND, LPARAM, POINT, RECT},
        Graphics::{
            Direct3D11::*,
            Dxgi::{Common::*, *},
            Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, PtInRect},
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
        },
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
            WindowsAndMessaging::{
                CURSOR_SHOWING, CURSORINFO, GetCursorInfo, IDC_ARROW, IsWindow, LoadCursorW,
            },
        },
    },
    core::{BOOL, Interface, Result, factory},
};

/// What a look at the source brought.
#[derive(PartialEq)]
pub enum Look {
    New,
    Same,
    /// The monitor had to be opened again, its picture comes with the next look.
    Reopened,
}
pub enum Source {
    Monitor(Duplication),
    Window(Window),
    Generated(Generated),
}
impl Source {
    /// Brings the picture up to date. `cursor` draws the mouse pointer into it.
    pub fn look(&mut self, picture: &mut Picture, cursor: bool) -> std::result::Result<Look, Code> {
        match self {
            Source::Monitor(it) => it.look(picture, cursor),
            Source::Window(it) => it.look(picture),
            Source::Generated(it) => it.look(picture, cursor),
        }
    }
}

/// The output of a monitor and the GPU that drives it, which may not be the
/// default GPU. `index` counts like EnumDisplayMonitors, the list the app shows.
pub fn find_output(index: u32) -> std::result::Result<(IDXGIAdapter1, IDXGIOutput), Code> {
    unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        unsafe { (*(list.0 as *mut Vec<HMONITOR>)).push(monitor) };
        true.into()
    }
    let mut monitors = Vec::<HMONITOR>::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&raw mut monitors as isize));
        // A new factory also knows about changes since the last capture.
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        // Not there during a display change. The capture tries again.
        let wanted = *monitors.get(index as usize).ok_or(DXGI_ERROR_NOT_FOUND)?;
        hdr::outputs(&factory)
            .find(|(_, output)| output.GetDesc().is_ok_and(|d| d.Monitor == wanted))
            .ok_or(DXGI_ERROR_NOT_FOUND.into())
    }
}
fn place(monitor: HMONITOR) -> Option<RECT> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetMonitorInfoW(monitor, &mut info) }
        .as_bool()
        .then_some(info.rcMonitor)
}
/// Distinguish temporary desktop access loss (lock screen, session switch)
/// from an encoder or window capture permission failure.
fn desktop(e: windows::core::Error) -> Code {
    match e.code() {
        E_ACCESSDENIED | DXGI_ERROR_ACCESS_DENIED | DXGI_ERROR_SESSION_DISCONNECTED => Code(-10001),
        code => code.into(),
    }
}

pub struct Duplication {
    output: IDXGIOutput,
    device: ID3D11Device,
    /// None only while it is opened again: just one duplication may exist.
    dup: Option<IDXGIOutputDuplication>,
    /// What the duplication was opened with, to open only that again.
    place: Option<RECT>,
    white: Option<f32>,
    /// Tests read an SDR desktop as if it were HDR.
    forced: bool,
    /// The corner of the monitor on the desktop, for the pointer.
    bounds: RECT,
    size: (u32, u32),
    /// The next picture is taken even when nothing moves.
    due: bool,
    /// How the last frame was given back.
    released: Result<()>,
    /// Recent reopens.
    since: Option<Instant>,
    reopens: u32,
}
impl Duplication {
    pub fn open(
        device: &ID3D11Device,
        output: IDXGIOutput,
        white: Option<f32>,
        forced: bool,
    ) -> std::result::Result<Self, Code> {
        let desc = unsafe { output.GetDesc()? };
        let dup = duplicate(device, &output, white.is_some(), forced).map_err(desktop)?;
        // Real pixels. The desktop coordinates can be scaled or already outdated.
        let mode = unsafe { dup.GetDesc() }.ModeDesc;
        Ok(Self {
            place: place(desc.Monitor),
            bounds: desc.DesktopCoordinates,
            output,
            device: device.clone(),
            dup: Some(dup),
            white,
            forced,
            size: (mode.Width, mode.Height),
            due: true,
            released: Ok(()),
            since: None,
            reopens: 0,
        })
    }
    pub fn size(&self) -> (u32, u32) {
        self.size
    }
    /// Windows ends a duplication whenever a game enters or leaves fullscreen or
    /// the driver changes how it shows the desktop. If the monitor is still the
    /// same, a new duplication is enough: a full restart also builds a new GPU
    /// device and encoder, which can be felt on the whole PC and empties the clip
    /// buffer. False leaves it to that restart, also when it happens again and again.
    fn reopen(&mut self) -> bool {
        if self
            .since
            .is_none_or(|t| t.elapsed() > Duration::from_secs(5))
        {
            (self.since, self.reopens) = (Some(Instant::now()), 0);
        }
        self.reopens += 1;
        if self.reopens > 3 {
            return false;
        }
        let Ok(desc) = (unsafe { self.output.GetDesc() }) else {
            return false;
        };
        let here = place(desc.Monitor);
        if here.is_none() || here != self.place {
            return false;
        }
        if !self.forced && hdr::white(desc.Monitor) != self.white {
            return false;
        }
        self.dup = None;
        let again = || {
            duplicate(
                &self.device,
                &self.output,
                self.white.is_some(),
                self.forced,
            )
        };
        let mut dup = again();
        // Windows refuses for a moment while it is still switching.
        for _ in 0..4 {
            if !dup.as_ref().is_err_and(|e| e.code() == E_ACCESSDENIED) {
                break;
            }
            thread::sleep(Duration::from_millis(50));
            dup = again();
        }
        let Ok(dup) = dup else {
            return false;
        };
        let desc = unsafe { dup.GetDesc() };
        if (desc.ModeDesc.Width, desc.ModeDesc.Height) != self.size
            || !matches!(
                desc.Rotation,
                DXGI_MODE_ROTATION_IDENTITY | DXGI_MODE_ROTATION_UNSPECIFIED
            )
        {
            return false;
        }
        (self.dup, self.released, self.due) = (Some(dup), Ok(()), true);
        true
    }
    fn look(&mut self, picture: &mut Picture, cursor: bool) -> std::result::Result<Look, Code> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut frame = None;
        let wait = if self.due { 50 } else { 0 };
        let dup = self.dup.clone().ok_or(DXGI_ERROR_ACCESS_LOST)?;
        // A display change may already show when the last frame was returned.
        let result = std::mem::replace(&mut self.released, Ok(()))
            .and_then(|()| unsafe { dup.AcquireNextFrame(wait, &mut info, &mut frame) });
        match result {
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(Look::Same),
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                drop(dup);
                return if self.reopen() {
                    Ok(Look::Reopened)
                } else {
                    Err(desktop(e))
                };
            }
            result => result.map_err(desktop)?,
        }
        let look = self.take(picture, &info, frame, cursor);
        // Give the frame back as soon as it is copied. Windows collects new frames
        // only meanwhile, so releasing at the next tick lost every second one.
        self.released = unsafe { dup.ReleaseFrame() };
        look
    }
    fn take(
        &mut self,
        picture: &mut Picture,
        info: &DXGI_OUTDUPL_FRAME_INFO,
        frame: Option<IDXGIResource>,
        cursor: bool,
    ) -> std::result::Result<Look, Code> {
        if !self.due && info.LastPresentTime == 0 {
            if !cursor || info.LastMouseUpdateTime == 0 {
                return Ok(Look::Same);
            }
            picture.remove_pointer();
        } else {
            let texture: ID3D11Texture2D = frame.ok_or(Code(-1))?.cast()?;
            let mut desc = Default::default();
            unsafe { texture.GetDesc(&mut desc) };
            // The game changed the resolution after this capture was opened.
            if (desc.Width, desc.Height) != self.size
                || (desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM && picture.tone.is_none())
            {
                return Err(DXGI_ERROR_ACCESS_LOST.into());
            }
            picture.take(&texture)?;
            self.due = false;
        }
        if cursor {
            let mut ci = CURSORINFO {
                cbSize: size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            let at = unsafe { GetCursorInfo(&mut ci) }.map(|()| ci.ptScreenPos);
            if let Ok(at) = at
                && ci.flags == CURSOR_SHOWING
                && unsafe { PtInRect(&self.bounds, at) }.as_bool()
            {
                let at = POINT {
                    x: at.x - self.bounds.left,
                    y: at.y - self.bounds.top,
                };
                picture.draw_pointer(ci.hCursor, at)?;
            }
        }
        Ok(Look::New)
    }
    /// Tests act as if Windows had just ended the duplication.
    #[cfg(test)]
    pub fn lose(&mut self) {
        self.released = Err(DXGI_ERROR_ACCESS_LOST.into());
    }
}
fn duplicate(
    device: &ID3D11Device,
    output: &IDXGIOutput,
    hdr: bool,
    forced: bool,
) -> Result<IDXGIOutputDuplication> {
    if hdr && let Ok(output) = output.cast::<IDXGIOutput5>() {
        let wanted = [DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM];
        let wanted = if forced { &wanted[..1] } else { &wanted };
        unsafe {
            // Windows hands out the HDR picture only to a per-monitor aware thread.
            let before = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let dup = output.DuplicateOutput1(device, 0, wanted);
            if !before.0.is_null() {
                SetThreadDpiAwarenessContext(before);
            }
            if dup.is_ok() {
                return dup;
            }
        }
    }
    unsafe { output.cast::<IDXGIOutput1>()?.DuplicateOutput(device) }
}

/// What Windows.Graphics.Capture shows.
#[derive(Clone, Copy)]
pub enum Target {
    Window(HWND),
    /// A monitor that refuses duplication.
    Monitor(HMONITOR),
}
pub struct Window {
    target: Target,
    device: IDirect3DDevice,
    format: DirectXPixelFormat,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    size: SizeInt32,
}
impl Window {
    pub fn open(
        device: &ID3D11Device,
        target: Target,
        hdr: bool,
        cursor: bool,
    ) -> std::result::Result<Self, Code> {
        unsafe {
            let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem = match target {
                Target::Window(window) => interop.CreateForWindow(window)?,
                Target::Monitor(monitor) => interop.CreateForMonitor(monitor)?,
            };
            let device = CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?;
            let device: IDirect3DDevice = device.cast()?;
            let size = item.Size()?;
            if size.Width < 2 || size.Height < 2 {
                return Err(Code(-8));
            }
            let format = if hdr {
                DirectXPixelFormat::R16G16B16A16Float
            } else {
                DirectXPixelFormat::B8G8R8A8UIntNormalized
            };
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, format, 2, size)?;
            let session = pool.CreateCaptureSession(&item)?;
            // Older versions of Windows do not know these.
            let _ = session.SetIsCursorCaptureEnabled(cursor);
            let _ = session.SetIsBorderRequired(false);
            let it = Self {
                target,
                device,
                format,
                pool,
                session,
                size,
            };
            it.session.StartCapture()?;
            Ok(it)
        }
    }
    pub fn size(&self) -> (u32, u32) {
        (self.size.Width as u32 & !1, self.size.Height as u32 & !1)
    }
    fn look(&mut self, picture: &mut Picture) -> std::result::Result<Look, Code> {
        if let Target::Window(window) = self.target
            && !unsafe { IsWindow(Some(window)) }.as_bool()
        {
            return Err(Code(-8));
        }
        let frame = match self.pool.TryGetNextFrame() {
            // No picture is a null pointer, not an error.
            Err(e) if e.code().is_ok() => {
                // An unplugged monitor only stops sending pictures.
                if let Target::Monitor(monitor) = self.target
                    && place(monitor).is_none()
                {
                    return Err(DXGI_ERROR_ACCESS_LOST.into());
                }
                return Ok(Look::Same);
            }
            frame => frame?,
        };
        let size = frame.ContentSize()?;
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
        let mut desc = Default::default();
        unsafe { texture.GetDesc(&mut desc) };
        if size != self.size {
            self.size = size;
            self.pool.Recreate(&self.device, self.format, 2, size)?;
        }
        let width = (size.Width.max(2) as u32).min(desc.Width) & !1;
        let height = (size.Height.max(2) as u32).min(desc.Height) & !1;
        if (width, height) != (picture.width, picture.height) {
            picture.resize((width, height))?;
        }
        picture.take(&texture)?;
        frame.Close()?;
        Ok(Look::New)
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

/// A plain colour whose blue part moves, and the pointer walking along the bottom.
#[derive(Default)]
pub struct Generated {
    index: u32,
}
impl Generated {
    fn look(&mut self, picture: &mut Picture, cursor: bool) -> std::result::Result<Look, Code> {
        let color = [0.2, 0.5, (self.index % 30) as f32 / 30., 1.];
        let fill = |texture: &ID3D11Texture2D, color| -> std::result::Result<(), Code> {
            unsafe {
                let view = resource(|p| picture.device.CreateRenderTargetView(texture, None, p))?;
                picture.context.ClearRenderTargetView(&view, color);
            }
            Ok(())
        };
        if picture.tone.is_some() {
            let mut desc = Default::default();
            unsafe { picture.texture.GetDesc(&mut desc) };
            desc.Format = DXGI_FORMAT_R16G16B16A16_FLOAT;
            let bright = resource(|p| unsafe { picture.device.CreateTexture2D(&desc, None, p) })?;
            let linear = |c: f32| {
                2.5 * if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            fill(
                &bright,
                &[linear(color[0]), linear(color[1]), linear(color[2]), 1.],
            )?;
            picture.take(&bright)?;
        } else {
            fill(&picture.texture, &color)?;
        }
        if cursor && let Ok(arrow) = unsafe { LoadCursorW(None, IDC_ARROW) } {
            let at = POINT {
                x: (self.index % picture.width) as i32,
                y: picture.height as i32 - 10,
            };
            picture.draw_pointer(arrow, at)?;
        }
        self.index += 1;
        Ok(Look::New)
    }
}

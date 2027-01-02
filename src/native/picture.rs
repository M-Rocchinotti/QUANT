// The captured picture on the GPU and the mouse pointer drawn into it.
use super::{
    encoder::{Code, resource},
    hdr::ToneMap,
};
use windows::{
    Win32::{
        Foundation::POINT,
        Graphics::{
            Direct3D11::*,
            Dxgi::{Common::*, IDXGISurface1},
            Gdi::{BITMAP, DeleteObject, GetObjectW},
        },
        UI::WindowsAndMessaging::{DI_NORMAL, DrawIconEx, GetIconInfo, HCURSOR, ICONINFO},
    },
    core::Interface,
};

pub struct Picture {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub texture: ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
    /// Set while the source is an HDR monitor.
    pub tone: Option<ToneMap>,
    pointer: Option<Pointer>,
    /// The box of the picture that the pointer covers.
    covered: Option<(u32, u32, D3D11_BOX)>,
}
/// Only the small rectangle of the pointer needs a texture that GDI can draw to.
/// `under` keeps the pixels it covers, so a pointer move restores a small box
/// instead of the whole picture.
struct Pointer {
    size: (u32, u32),
    patch: ID3D11Texture2D,
    surface: IDXGISurface1,
    under: ID3D11Texture2D,
}

/// The format of the picture, also of its parts below the pointer.
fn texture(width: u32, height: u32) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
        ..Default::default()
    }
}
fn area(left: u32, top: u32, right: u32, bottom: u32) -> D3D11_BOX {
    D3D11_BOX {
        left,
        top,
        front: 0,
        right,
        bottom,
        back: 1,
    }
}
impl Picture {
    pub fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        (width, height): (u32, u32),
        tone: Option<ToneMap>,
    ) -> Result<Self, Code> {
        let desc = texture(width, height);
        Ok(Self {
            device: device.clone(),
            context: context.clone(),
            texture: resource(|p| unsafe { device.CreateTexture2D(&desc, None, p) })?,
            width,
            height,
            tone,
            pointer: None,
            covered: None,
        })
    }
    pub fn resize(&mut self, (width, height): (u32, u32)) -> Result<(), Code> {
        let desc = texture(width, height);
        self.texture = resource(|p| unsafe { self.device.CreateTexture2D(&desc, None, p) })?;
        (self.width, self.height) = (width, height);
        self.covered = None;
        Ok(())
    }
    fn copy(
        &self,
        to: &ID3D11Texture2D,
        (x, y): (u32, u32),
        from: &ID3D11Texture2D,
        part: &D3D11_BOX,
    ) {
        unsafe {
            self.context
                .CopySubresourceRegion(to, 0, x, y, 0, from, 0, Some(part))
        };
    }
    /// Takes over a captured picture, HDR or not.
    pub fn take(&mut self, from: &ID3D11Texture2D) -> Result<(), Code> {
        self.covered = None;
        let mut desc = Default::default();
        unsafe { from.GetDesc(&mut desc) };
        match (desc.Format, &self.tone) {
            (DXGI_FORMAT_R16G16B16A16_FLOAT, Some(tone)) => {
                let size = (self.width, self.height);
                tone.draw(&self.device, &self.context, from, &self.texture, size)
            }
            (DXGI_FORMAT_B8G8R8A8_UNORM, _) => {
                self.copy(
                    &self.texture,
                    (0, 0),
                    from,
                    &area(0, 0, self.width, self.height),
                );
                Ok(())
            }
            _ => Err(Code(-6)),
        }
    }
    /// Draws the pointer with its hot spot at `at`.
    pub fn draw_pointer(&mut self, cursor: HCURSOR, at: POINT) -> Result<(), Code> {
        let Some((width, height, hot_x, hot_y)) = pointer_size(cursor) else {
            return Ok(());
        };
        let (x, y) = (at.x - hot_x, at.y - hot_y);
        let (left, top) = (x.max(0), y.max(0));
        let right = (x + width).min(self.width as i32);
        let bottom = (y + height).min(self.height as i32);
        if left >= right || top >= bottom {
            return Ok(());
        }
        let part = area(left as u32, top as u32, right as u32, bottom as u32);
        let size = (width as u32, height as u32);
        if self.pointer.as_ref().is_none_or(|p| p.size != size) {
            self.pointer = Some(Pointer::new(&self.device, size)?);
        }
        let pointer = self.pointer.as_ref().unwrap();
        self.copy(&pointer.under, (0, 0), &self.texture, &part);
        self.copy(&pointer.patch, (0, 0), &self.texture, &part);
        unsafe {
            let dc = pointer.surface.GetDC(false)?;
            let _ = DrawIconEx(
                dc,
                x - left,
                y - top,
                cursor.into(),
                width,
                height,
                0,
                None,
                DI_NORMAL,
            );
            pointer.surface.ReleaseDC(None)?;
        }
        let whole = area(0, 0, part.right - part.left, part.bottom - part.top);
        self.copy(&self.texture, (part.left, part.top), &pointer.patch, &whole);
        self.covered = Some((part.left, part.top, whole));
        Ok(())
    }
    /// Puts back what the pointer covered.
    pub fn remove_pointer(&mut self) {
        if let (Some((x, y, part)), Some(pointer)) = (self.covered.take(), &self.pointer) {
            self.copy(&self.texture, (x, y), &pointer.under, &part);
        }
    }
}
impl Pointer {
    fn new(device: &ID3D11Device, size: (u32, u32)) -> Result<Self, Code> {
        let mut desc = texture(size.0, size.1);
        let under = resource(|p| unsafe { device.CreateTexture2D(&desc, None, p) })?;
        desc.MiscFlags = D3D11_RESOURCE_MISC_GDI_COMPATIBLE.0 as u32;
        let patch = resource(|p| unsafe { device.CreateTexture2D(&desc, None, p) })?;
        Ok(Self {
            size,
            surface: patch.cast()?,
            patch,
            under,
        })
    }
}
/// Width, height and hot spot.
fn pointer_size(cursor: HCURSOR) -> Option<(i32, i32, i32, i32)> {
    let mut icon = ICONINFO::default();
    let mut bitmap = BITMAP::default();
    unsafe {
        GetIconInfo(cursor.into(), &mut icon).ok()?;
        let coloured = !icon.hbmColor.is_invalid();
        let picture = if coloured {
            icon.hbmColor
        } else {
            icon.hbmMask
        };
        let size = size_of_val(&bitmap) as i32;
        let known = GetObjectW(picture.into(), size, Some((&raw mut bitmap).cast())) != 0;
        let _ = DeleteObject(icon.hbmMask.into());
        if coloured {
            let _ = DeleteObject(icon.hbmColor.into());
        }
        // Without colours the mask holds two pictures, one above the other.
        let height = bitmap.bmHeight / if coloured { 1 } else { 2 };
        known.then_some((
            bitmap.bmWidth,
            height,
            icon.xHotspot as i32,
            icon.yHotspot as i32,
        ))
    }
}

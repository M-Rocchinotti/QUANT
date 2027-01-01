// The artwork of the floating windows, drawn with the GDI+ flat API into a
// premultiplied 32-bit buffer. Objects are freed when their wrapper drops.
use std::{ptr::null_mut, sync::OnceLock};
use windows_sys::Win32::Graphics::GdiPlus::*;

// GDI+ constants that are plain numbers here.
const PIXEL_FORMAT_32BPP_PARGB: i32 = 0x000E_200B;

/// Starts GDI+ once for the whole process; it ends with the process.
fn started() -> bool {
    static TOKEN: OnceLock<usize> = OnceLock::new();
    *TOKEN.get_or_init(|| {
        let mut token = 0;
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        unsafe { GdiplusStartup(&mut token, &input, null_mut()) };
        token
    }) != 0
}

/// Declares an owned GDI+ object and how to free it.
macro_rules! owned {
    ($name:ident, $object:ty, $delete:ident) => {
        struct $name(*mut $object);
        impl Drop for $name {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe { $delete(self.0.cast()) };
                }
            }
        }
    };
}
owned!(Image, GpImage, GdipDisposeImage);
owned!(Graphics, GpGraphics, GdipDeleteGraphics);
owned!(Path, GpPath, GdipDeletePath);
owned!(Brush, GpSolidFill, GdipDeleteBrush);
owned!(Pen, GpPen, GdipDeletePen);
owned!(Family, GpFontFamily, GdipDeleteFontFamily);
owned!(Font, GpFont, GdipDeleteFont);
owned!(Format, GpStringFormat, GdipDeleteStringFormat);

fn brush(color: u32) -> Brush {
    let mut brush = Brush(null_mut());
    unsafe { GdipCreateSolidFill(color, &mut brush.0) };
    brush
}

/// Segoe UI at a size in pixels, or the generic sans serif if it is missing.
fn font(size: f32, bold: bool) -> Font {
    let name: [u16; 9] = [83, 101, 103, 111, 101, 32, 85, 73, 0]; // "Segoe UI"
    let style = if bold {
        FontStyleBold
    } else {
        FontStyleRegular
    };
    let mut font = Font(null_mut());
    let mut family = Family(null_mut());
    unsafe {
        let found = GdipCreateFontFamilyFromName(name.as_ptr(), null_mut(), &mut family.0) == Ok;
        if !found || GdipCreateFont(family.0, size, style, UnitPixel, &mut font.0) != Ok {
            // The generic family is shared by GDI+ and must not be deleted.
            let mut generic = null_mut();
            if GdipGetGenericFontFamilySansSerif(&mut generic) == Ok {
                GdipCreateFont(generic, size, style, UnitPixel, &mut font.0);
            }
        }
    }
    font
}

/// The drawing surface and the shapes the windows are made of.
struct Canvas {
    // Dropped before the image it draws on.
    graphics: Graphics,
    _image: Image,
}
impl Canvas {
    fn fill_path(&self, path: &Path, color: u32) {
        let brush = brush(color);
        unsafe { GdipFillPath(self.graphics.0, brush.0.cast(), path.0) };
    }

    /// A filled rounded rectangle.
    fn rounded(&self, x: f32, y: f32, a: f32, b: f32, radius: f32, color: u32) {
        let d = (radius * 2.).min(a.min(b));
        let mut path = Path(null_mut());
        unsafe {
            GdipCreatePath(FillModeAlternate, &mut path.0);
            GdipAddPathArc(path.0, x, y, d, d, 180., 90.);
            GdipAddPathArc(path.0, x + a - d, y, d, d, 270., 90.);
            GdipAddPathArc(path.0, x + a - d, y + b - d, d, d, 0., 90.);
            GdipAddPathArc(path.0, x, y + b - d, d, d, 90., 90.);
            GdipClosePathFigure(path.0);
        }
        self.fill_path(&path, color);
    }

    /// One line of NUL-terminated text in a box, cut with an ellipsis.
    #[allow(clippy::too_many_arguments)]
    fn label(
        &self,
        x: f32,
        y: f32,
        a: f32,
        b: f32,
        text: &[u16],
        size: f32,
        color: u32,
        center: bool,
        bold: bool,
    ) {
        let font = font(size, bold);
        let mut format = Format(null_mut());
        let ink = brush(color);
        let layout = RectF {
            X: x,
            Y: y,
            Width: a,
            Height: b,
        };
        let align = if center {
            StringAlignmentCenter
        } else {
            StringAlignmentNear
        };
        unsafe {
            GdipCreateStringFormat(0, 0, &mut format.0);
            GdipSetStringFormatFlags(format.0, StringFormatFlagsNoWrap);
            GdipSetStringFormatAlign(format.0, align);
            GdipSetStringFormatLineAlign(format.0, StringAlignmentCenter);
            GdipSetStringFormatTrimming(format.0, StringTrimmingEllipsisCharacter);
            GdipDrawString(
                self.graphics.0,
                text.as_ptr(),
                -1,
                font.0,
                &layout,
                format.0,
                ink.0.cast(),
            );
        }
    }

    fn line(&self, x: f32, y: f32, a: f32, b: f32, color: u32) {
        let mut pen = Pen(null_mut());
        unsafe {
            GdipCreatePen1(color, 1.7, UnitWorld, &mut pen.0);
            GdipSetPenLineCap197819(pen.0, LineCapRound, LineCapRound, DashCapRound);
            GdipDrawLine(self.graphics.0, pen.0, x, y, a, b);
        }
    }

    fn triangle(&self, corners: [(f32, f32); 3], color: u32) {
        let points = corners.map(|(x, y)| PointF { X: x, Y: y });
        let brush = brush(color);
        unsafe {
            GdipFillPolygon(
                self.graphics.0,
                brush.0.cast(),
                points.as_ptr(),
                3,
                FillModeAlternate,
            )
        };
    }

    /// The five bars of the sound mark.
    fn wave(&self, x: f32, y: f32, color: u32) {
        let heights = [6, 13, 20, 10, 15];
        for (i, &height) in heights.iter().enumerate() {
            let height = height as f32;
            self.rounded(
                x + (i * 4) as f32,
                y - height * 0.5,
                2.6,
                height,
                1.3,
                color,
            );
        }
    }
}

/// NUL-terminated UTF-16, ending at the first NUL of the input.
pub fn text(s: &str) -> Vec<u16> {
    s.encode_utf16()
        .take_while(|&c| c != 0)
        .chain([0])
        .collect()
}

/// What one window shows. The texts are NUL terminated.
pub struct View<'a> {
    /// 0 Island, 1 Portal, 2 Pocket.
    pub kind: i32,
    pub hover: i32,
    pub drag: bool,
    pub en: bool,
    pub status: &'a [u16],
    pub stats: &'a [u16],
    pub track: &'a [u16],
    pub count: i32,
}

/// Draws a window into `pixels`, `w` by `h` premultiplied BGRA, at a display scale.
pub fn render(pixels: &mut [u8], w: i32, h: i32, scale: f32, view: &View) {
    if !started() || w <= 0 || h <= 0 || pixels.len() < w as usize * h as usize * 4 {
        return;
    }
    let mut image = null_mut();
    let mut graphics = Graphics(null_mut());
    // The buffer has h rows of w pixels and outlives the canvas.
    unsafe {
        GdipCreateBitmapFromScan0(
            w,
            h,
            4 * w,
            PIXEL_FORMAT_32BPP_PARGB,
            pixels.as_mut_ptr(),
            &mut image,
        );
    }
    let image = Image(image.cast());
    unsafe {
        GdipGetImageGraphicsContext(image.0, &mut graphics.0);
        GdipGraphicsClear(graphics.0, 0);
        GdipSetSmoothingMode(graphics.0, SmoothingModeAntiAlias);
        GdipSetTextRenderingHint(graphics.0, TextRenderingHintAntiAliasGridFit);
        GdipScaleWorldTransform(graphics.0, scale, scale, MatrixOrderPrepend);
    }
    let canvas = Canvas {
        graphics,
        _image: image,
    };
    draw(&canvas, w as f32 / scale, h as f32 / scale, view);
}

const MINT: u32 = 0xff75edbd;
const WHITE: u32 = 0xfff6f7fa;
const MUTED: u32 = 0xffaaafbe;
const PANEL: u32 = 0xff13151c;

fn draw(c: &Canvas, w: f32, h: f32, view: &View) {
    let View {
        kind,
        hover,
        drag,
        en,
        ..
    } = *view;
    let pick = |english: &str, czech: &str| text(if en { english } else { czech });
    let r: f32 = match kind {
        1 => 23.,
        2 => 19.,
        _ => 21.,
    };
    // A soft shadow, then the border and the panel.
    for i in (1..=5).rev() {
        let grow = (2 * i) as f32;
        c.rounded(
            6. - i as f32,
            7. - i as f32,
            w - 12. + grow,
            h - 14. + grow,
            r + i as f32,
            0x10000000,
        );
    }
    c.rounded(
        5.,
        5.,
        w - 10.,
        h - 12.,
        r,
        if drag { MINT } else { 0xff434652 },
    );
    c.rounded(
        6.,
        6.,
        w - 12.,
        h - 14.,
        r - 1.,
        if drag { 0xff12322c } else { PANEL },
    );
    if kind == 0 {
        let rec = view.status.starts_with(&[82, 69, 67]); // "REC"
        let accent = if rec { 0xffff717e } else { MINT };
        c.wave(21., 24., accent);
        c.label(49., 6., w - 91., 36., view.status, 13., WHITE, false, true);
        c.rounded(w - 35., 21., 16., 6., 3., 0xff444854);
        if h < 120. {
            return;
        }
        if drag {
            let title = pick("Drop on an action", "Pusť na vybranou akci");
            c.label(15., 45., w - 30., 29., &title, 14., MINT, true, true);
            let names = [
                text("Pocket"),
                text("Portal"),
                text("ZIP"),
                pick("Convert", "Převést"),
            ];
            for (i, name) in names.iter().enumerate() {
                let a = (w - 28.) / 4.;
                let x = 14. + i as f32 * a;
                let chosen = hover == i as i32;
                c.rounded(
                    x + 2.,
                    83.,
                    a - 4.,
                    38.,
                    12.,
                    if chosen { MINT } else { 0xff27423f },
                );
                let ink = if chosen { PANEL } else { WHITE };
                c.label(x + 2., 83., a - 4., 38., name, 13., ink, true, true);
            }
            return;
        }
        let media = pick("Media controls", "Ovládání médií");
        let song = if view.track == view.status || view.track == [0] {
            &media[..]
        } else {
            view.track
        };
        c.label(18., 39., w - 36., 20., song, 12., MUTED, false, false);
        c.label(18., 58., w - 36., 20., view.stats, 12., MINT, false, true);
        for i in 0..3 {
            let x = 47. + (i * 54) as f32;
            let ink = if i == 1 { PANEL } else { WHITE };
            let fill = if i == 1 {
                if hover == 1 { WHITE } else { MINT }
            } else if hover == i {
                0xff434753
            } else {
                0xff262933
            };
            c.rounded(x - 19., 85., 38., 36., 18., fill);
            let dir: f32 = if i == 0 { -1. } else { 1. };
            c.triangle(
                [
                    (x - 4. * dir, 96.),
                    (x + 6. * dir, 103.),
                    (x - 4. * dir, 110.),
                ],
                ink,
            );
            if i != 1 {
                c.line(x + 6. * dir, 97., x + 6. * dir, 109., ink);
            }
        }
        let fill = if hover == 3 { 0xff434753 } else { 0xff262933 };
        c.rounded(199., 85., w - 218., 36., 16., fill);
        let pocket = text(&format!("Pocket   ·   {}", view.count));
        c.label(199., 85., w - 218., 36., &pocket, 13., WHITE, true, true);
    } else if kind == 1 {
        let x = w / 2.;
        c.rounded(
            x - 22.,
            19.,
            44.,
            44.,
            16.,
            if drag { MINT } else { 0xff213d37 },
        );
        let ink = if drag { PANEL } else { MINT };
        c.rounded(x - 6., 29., 15., 24., 4., ink);
        c.rounded(
            x - 4.,
            31.,
            11.,
            20.,
            2.,
            if drag { MINT } else { 0xff213d37 },
        );
        c.line(x - 14., 41., x + 2., 41., ink);
        c.line(x - 2., 37., x + 2., 41., ink);
        c.line(x - 2., 45., x + 2., 41., ink);
        c.label(
            7.,
            68.,
            w - 14.,
            20.,
            &text("Portal"),
            15.,
            WHITE,
            true,
            true,
        );
        let here = pick("Drop here", "Pusť sem");
        c.label(7., 90., w - 14., 18., &here, 12., MINT, true, false);
    } else {
        c.rounded(
            17.,
            17.,
            40.,
            40.,
            13.,
            if drag { MINT } else { 0xff263c37 },
        );
        let ink = if drag { PANEL } else { MINT };
        for i in 0..3 {
            let y = 27. + (4 * i) as f32;
            let i = i as f32;
            c.rounded(29. - i * 2., y, 16. + 4. * i, 13., 3., ink);
            c.rounded(
                31. - i * 2.,
                y + 2.,
                12. + 4. * i,
                9.,
                2.,
                if drag { MINT } else { 0xff263c37 },
            );
        }
        c.label(66., 15., 69., 22., &text("Pocket"), 15., WHITE, false, true);
        c.rounded(128., 17., 37., 19., 9., 0xff263c37);
        let count = text(&view.count.to_string());
        c.label(128., 17., 37., 19., &count, 12., MINT, true, true);
        let hint = if drag {
            pick("Add files", "Přidat soubory")
        } else if view.count != 0 {
            pick("Drag out or open", "Přetáhni nebo otevři")
        } else {
            pick("Drop files here", "Přetáhni sem soubory")
        };
        c.label(66., 37., w - 108., 19., &hint, 12., MUTED, false, false);
        let x = w - 27.;
        c.rounded(
            x - 12.,
            25.,
            24.,
            24.,
            12.,
            if hover == 5 { 0xff52414b } else { 0xff272932 },
        );
        let cross = if hover == 5 { WHITE } else { MUTED };
        c.line(x - 4., 33., x + 4., 41., cross);
        c.line(x + 4., 33., x - 4., 41., cross);
    }
}

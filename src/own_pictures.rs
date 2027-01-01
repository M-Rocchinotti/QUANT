//! Own pictures for tools, in place of the built-in drawing in the side bar and in
//! the widgets. Each is kept as a small copy, so the original file may go away.
use super::*;
use image::{DynamicImage, GenericImageView, ImageDecoder, Rgba, RgbaImage, imageops};
use resvg::tiny_skia::{FillRule, FilterQuality, Paint, PathBuilder, Pattern, Pixmap, SpreadMode, Transform};
use std::sync::{Arc, atomic::AtomicU32};

/// Side of a stored picture. Enough for the largest tile at 400 % scale.
const SIZE: u32 = 256;
/// Changes with every new or removed picture, so the windows know when to draw again.
static VERSION: AtomicU32 = AtomicU32::new(0);
/// Pictures that were read already, and tools that have none.
static READ: Mutex<Option<HashMap<String, Option<Arc<RgbaImage>>>>> = Mutex::new(None);

fn file(id: &str) -> PathBuf {
    dir().join("pictures").join(format!("{id}.png"))
}
pub fn version() -> u32 {
    VERSION.load(SeqCst)
}
pub fn get(id: &str) -> Option<Arc<RgbaImage>> {
    let mut read = READ.lock().unwrap();
    let list = read.get_or_insert_default();
    list.entry(id.into()).or_insert_with(|| Some(Arc::new(image::open(file(id)).ok()?.into_rgba8()))).clone()
}
/// Uses this picture from now on, or the built-in drawing again.
pub fn keep(id: &str, picture: Option<RgbaImage>) {
    READ.lock().unwrap().get_or_insert_default().insert(id.into(), picture.map(Arc::new));
    VERSION.fetch_add(1, SeqCst);
}
/// Asks for a file without blocking the window that wants the picture.
pub fn choose(app: &AppHandle, id: &str, en: bool) {
    let (app, id) = (app.clone(), id.to_owned());
    std::thread::spawn(move || {
        let name = layout::tr(en, "Obrázky", "Pictures");
        let types = ["png", "jpg", "jpeg", "webp", "bmp", "gif"];
        let Some(path) = rfd::FileDialog::new().add_filter(name, &types).pick_file() else { return };
        match load(&path).and_then(|picture| store(&id, &picture).map(|()| picture)) {
            Ok(picture) => {
                keep(&id, Some(picture));
                refresh(&app);
            }
            Err(e) => report(&app, e),
        }
    });
}
pub fn reset(app: &AppHandle, id: &str) {
    match fs::remove_file(file(id)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => report(app, err(e)),
        _ => {
            keep(id, None);
            refresh(app);
        }
    }
}
fn refresh(app: &AppHandle) {
    sidebar::redraw(app); // from sidebar.rs: wakes the bar
    desktop::redraw(app); // from desktop.rs: wakes the widgets
}
fn report(app: &AppHandle, e: String) {
    let _ = app.emit("capture-warning", e);
    app.visible(true);
}
fn store(id: &str, picture: &RgbaImage) -> Result<()> {
    let path = file(id);
    fs::create_dir_all(path.parent().unwrap()).map_err(err)?;
    let new = path.with_extension("new");
    picture.save_with_format(&new, image::ImageFormat::Png).map_err(err)?;
    fs::rename(new, path).map_err(err)
}
/// Reads a picture the right way up and makes it a small square.
fn load(path: &Path) -> Result<RgbaImage> {
    let reader = image::ImageReader::open(path).map_err(err)?.with_guessed_format().map_err(err)?;
    let mut decoder = reader.into_decoder().map_err(err)?;
    let turned = decoder.orientation().map_err(err)?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(err)?;
    picture.apply_orientation(turned);
    Ok(square(&picture))
}
/// A photo fills the square. A logo with transparency stays whole, with a small margin.
fn square(picture: &DynamicImage) -> RgbaImage {
    let logo = picture.color().has_alpha() && picture.pixels().any(|(_, _, p)| p[3] < 250);
    if !logo {
        return picture.resize_to_fill(SIZE, SIZE, imageops::Lanczos3).into_rgba8();
    }
    let inner = SIZE * 3 / 4;
    let small = picture.resize(inner, inner, imageops::Lanczos3).into_rgba8();
    let mut out = RgbaImage::from_pixel(SIZE, SIZE, Rgba([0; 4]));
    let (x, y) = ((SIZE - small.width()) / 2, (SIZE - small.height()) / 2);
    imageops::replace(&mut out, &small, x.into(), y.into());
    out
}
/// Draws a picture with round corners over a tile. Everything is in pixels.
pub fn draw(map: &mut Pixmap, picture: &RgbaImage, (x, y): (f32, f32), size: f32, radius: f32) -> Option<()> {
    let side = (size.round() as u32).max(1);
    let mut small = imageops::resize(picture, side, side, imageops::Triangle);
    for p in small.pixels_mut() {
        let alpha = u32::from(p[3]);
        (0..3).for_each(|i| p[i] = (u32::from(p[i]) * alpha / 255) as u8);
    }
    let size = resvg::tiny_skia::IntSize::from_wh(side, side)?;
    let small = Pixmap::from_vec(small.into_raw(), size)?;
    let (x, y, side) = (x.round(), y.round(), side as f32);
    // Round corners from four curves. 0.45 of the radius is left to the corner.
    let (right, bottom, c) = (x + side, y + side, radius * 0.45);
    let mut path = PathBuilder::new();
    path.move_to(x + radius, y);
    path.line_to(right - radius, y);
    path.cubic_to(right - c, y, right, y + c, right, y + radius);
    path.line_to(right, bottom - radius);
    path.cubic_to(right, bottom - c, right - c, bottom, right - radius, bottom);
    path.line_to(x + radius, bottom);
    path.cubic_to(x + c, bottom, x, bottom - c, x, bottom - radius);
    path.line_to(x, y + radius);
    path.cubic_to(x, y + c, x + c, y, x + radius, y);
    path.close();
    let paint = Paint {
        shader: Pattern::new(small.as_ref(), SpreadMode::Pad, FilterQuality::Nearest, 1., Transform::from_translate(x, y)),
        anti_alias: true,
        ..Default::default()
    };
    map.fill_path(&path.finish()?, &paint, FillRule::Winding, Transform::identity(), None);
    Some(())
}

#[test]
fn photos_fill_the_tile_and_logos_stay_whole() {
    let folder = tempfile::tempdir().unwrap();
    let save = |name: &str, picture: RgbaImage| {
        let path = folder.path().join(name);
        picture.save(&path).unwrap();
        load(&path).unwrap()
    };
    let (red, clear) = (Rgba([200, 20, 20, 255]), Rgba([0; 4]));
    let photo = save("photo.png", RgbaImage::from_pixel(900, 300, red));
    assert_eq!(photo.dimensions(), (SIZE, SIZE));
    assert!(photo.pixels().all(|p| *p == red));
    let logo = save("logo.png", RgbaImage::from_fn(400, 200, |x, _| if x < 4 { clear } else { red }));
    assert_eq!(logo.dimensions(), (SIZE, SIZE));
    assert_eq!((logo[(128, 128)], logo[(128, 20)][3], logo[(10, 128)][3]), (red, 0, 0));
    // A file that is no picture is an error and never a crash.
    let text = folder.path().join("text.png");
    fs::write(&text, "no picture").unwrap();
    assert!(load(&text).is_err());

    let mut map = Pixmap::new(60, 60).unwrap();
    draw(&mut map, &photo, (4., 4.), 52., 11.).unwrap();
    let alpha = |x, y| map.pixel(x, y).unwrap().alpha();
    assert_eq!([alpha(4, 4), alpha(30, 30), alpha(4, 30), alpha(55, 30), alpha(57, 30)], [0, 255, 255, 255, 0]);
}

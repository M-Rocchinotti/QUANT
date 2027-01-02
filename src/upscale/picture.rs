//! One picture: read it upright, enlarge the colours with Video2X and the
//! transparency with Lanczos, save a PNG.
use super::{
    Result,
    process::Stop,
    tool::{self, arguments},
    work::{Job, needs_space, pad, padded, result_name, result_size, workdir},
};
use image::{DynamicImage, GrayImage, RgbImage, RgbaImage, imageops::FilterType};
use quant::{
    engine::{self, err},
    pictures,
};
use std::path::{Path, PathBuf};

/// More would take minutes and gigabytes of memory.
const MOST_RESULT: u64 = 150_000_000;
/// The detailed model makes 4x first, whatever was chosen.
const MOST_INSIDE: u64 = 300_000_000;

/// Gives invisible pixels the colour of their neighbours. Without it the edge
/// of a cut-out picks up a dark rim.
fn bleed(rgba: &mut RgbaImage) {
    let (w, h) = rgba.dimensions();
    let mut seen: Vec<bool> = rgba.pixels().map(|p| p[3] > 0).collect();
    for _ in 0..4 {
        let mut found = Vec::new();
        for (i, _) in seen.iter().enumerate().filter(|(_, seen)| !**seen) {
            let (x, y) = (i as u32 % w, i as u32 / w);
            let near = [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)];
            if let Some(&(x, y)) = near.iter().find(|&&(x, y)| x < w && y < h && seen[(y * w + x) as usize]) {
                found.push((i, *rgba.get_pixel(x, y)));
            }
        }
        for (i, colour) in found {
            let pixel = rgba.get_pixel_mut(i as u32 % w, i as u32 / w);
            pixel.0[..3].copy_from_slice(&colour.0[..3]);
            seen[i] = true;
        }
    }
}
fn check_size(width: u32, height: u32, job: &Job) -> Result<()> {
    let (w, h) = result_size(width, height, job.scale, false);
    let factor = u64::from(job.kind.factor(job.scale));
    let inside = u64::from(padded(width)) * u64::from(padded(height)) * factor * factor;
    if u64::from(w) * u64::from(h) > MOST_RESULT || inside > MOST_INSIDE || w.max(h) > 30_000 {
        let text = crate::layout::tr(job.en, "Výsledek by byl moc velký. Zvol menší zvětšení nebo menší obrázek.", "The result would be too large. Choose a smaller size or a smaller picture.");
        return Err(format!("{w} × {h}: {text}"));
    }
    Ok(())
}
pub fn enlarge(stop: &Stop, job: &Job, source: &Path) -> Result<PathBuf> {
    let translate = |e: String| if job.en { engine::english(&e) } else { e };
    let img = pictures::read(source, |size, _, _| 3. * size).map_err(translate)?;
    let (width, height) = (img.width(), img.height());
    check_size(width, height, job)?;
    let dest = job.output.join(engine::subfolder("a.png"));
    let temp = workdir(&dest)?;
    let (pw, ph) = (padded(width), padded(height));
    let (w, h) = result_size(width, height, job.scale, false);
    let factor = job.kind.factor(job.scale);
    needs_space(&dest, u64::from(pw * factor) * u64::from(ph * factor) * 3, job.en)?;

    let mut rgba = img.into_rgba8();
    let alpha = rgba.pixels().any(|p| p[3] < 255).then(|| GrayImage::from_fn(width, height, |x, y| image::Luma([rgba.get_pixel(x, y)[3]])));
    if alpha.is_some() {
        bleed(&mut rgba);
    }
    let rgb = DynamicImage::ImageRgba8(rgba).into_rgb8();
    let mut wide = RgbImage::new(pw, ph);
    pad(rgb.as_raw(), width as usize, 3, &mut wide, pw as usize);
    // Plain names: Video2X runs inside the temporary folder.
    wide.save(temp.path().join("in.png")).map_err(err)?;
    stop.check()?;
    let log = tool::run(stop, &job.program, temp.path(), &arguments(job.kind, job.scale, "in.png", "out.png", true), |_| {})?;
    let out = temp.path().join("out.png");
    if !tool::succeeded(&log) || !out.is_file() {
        return Err(tool::reason(&log));
    }
    let mut big = pictures::read(&out, |size, _, _| 2. * size).map_err(translate)?.into_rgb8();
    if big.dimensions() != (pw * factor, ph * factor) {
        return Err(format!("Video2X: {} × {}", big.width(), big.height()));
    }
    if factor != job.scale {
        big = image::imageops::resize(&big, pw * job.scale, ph * job.scale, FilterType::Lanczos3);
    }
    let big = image::imageops::crop_imm(&big, 0, 0, w, h).to_image();
    let result = match alpha {
        Some(alpha) => {
            let alpha = image::imageops::resize(&alpha, w, h, FilterType::Lanczos3);
            let mut rgba = DynamicImage::ImageRgb8(big).into_rgba8();
            for (pixel, a) in rgba.pixels_mut().zip(alpha.pixels()) {
                pixel[3] = a[0];
            }
            DynamicImage::ImageRgba8(rgba)
        }
        None => DynamicImage::ImageRgb8(big),
    };
    stop.check()?;
    let file = temp.path().join(result_name(source, job.scale, "png"));
    pictures::save(result, &file, "png")?;
    engine::publish(&file, &dest)
}
#[test]
fn colour_spreads_into_invisible_pixels() {
    let mut img = RgbaImage::new(3, 1);
    img.put_pixel(0, 0, image::Rgba([200, 10, 10, 255]));
    bleed(&mut img);
    assert_eq!(img.get_pixel(2, 0).0, [200, 10, 10, 0]);
}

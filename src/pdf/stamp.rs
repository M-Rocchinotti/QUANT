//! Writes page numbers and watermarks. The letters are drawn as shapes from a
//! Windows font, so Czech letters work and no font has to go into the file.
use super::{dictionary, open, page_ids, pages::rotation, resolve, save};
use crate::engine::{Result, check, err};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, content::Content};
use std::{fmt::Write, path::Path, sync::atomic::AtomicBool};
use ttf_parser::{Face, OutlineBuilder};

/// Page content which is checked for unfinished drawing states.
const MAX_CONTENT: usize = 16 * 1024 * 1024;

/// The bytes of a font which every Windows has.
fn font() -> Result<Vec<u8>> {
    let folder = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    let folder = Path::new(&folder).join("Fonts");
    let found = ["arial.ttf", "segoeui.ttf"].iter().find_map(|name| std::fs::read(folder.join(name)).ok());
    found.ok_or_else(|| "paper-letters".into())
}

/// Shapes of letters as PDF drawing commands, in units of 1000 to the font size.
struct Pen {
    path: String,
    scale: f32,
    x: f32,
    at: (f32, f32),
}
impl Pen {
    fn point(&self, x: f32, y: f32) -> (f32, f32) {
        (self.x + x * self.scale, y * self.scale)
    }
    fn curve(&mut self, a: (f32, f32), b: (f32, f32), to: (f32, f32)) {
        let _ = writeln!(self.path, "{:.1} {:.1} {:.1} {:.1} {:.1} {:.1} c", a.0, a.1, b.0, b.1, to.0, to.1);
        self.at = to;
    }
}
impl OutlineBuilder for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.at = self.point(x, y);
        let _ = writeln!(self.path, "{:.1} {:.1} m", self.at.0, self.at.1);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.at = self.point(x, y);
        let _ = writeln!(self.path, "{:.1} {:.1} l", self.at.0, self.at.1);
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        // PDF only has curves with two control points.
        let (control, to, from) = (self.point(cx, cy), self.point(x, y), self.at);
        let toward = |end: (f32, f32)| (end.0 + (control.0 - end.0) * 2. / 3., end.1 + (control.1 - end.1) * 2. / 3.);
        self.curve(toward(from), toward(to), to);
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        let (a, b, to) = (self.point(ax, ay), self.point(bx, by), self.point(x, y));
        self.curve(a, b, to);
    }
    fn close(&mut self) {
        self.path.push_str("h\n");
    }
}

/// The shapes of `text` and its width, both in units of 1000 to the font size.
fn letters(face: &Face, text: &str) -> Result<(String, f32)> {
    let scale = 1000. / f32::from(face.units_per_em());
    let mut pen = Pen { path: String::new(), scale, x: 0., at: (0., 0.) };
    for c in text.chars() {
        let glyph = face.glyph_index(c).filter(|g| g.0 != 0).ok_or("paper-letters")?;
        face.outline_glyph(glyph, &mut pen);
        pen.x += f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) * scale;
    }
    Ok((pen.path, pen.x))
}

/// The part of a page which is seen: its width and height as shown on screen, and
/// the matrix which leads from there into the page's own coordinates.
fn seen(doc: &Document, page: &Dictionary) -> (f32, f32, [f32; 6]) {
    let area = |key: &[u8]| {
        let list = page.get(key).ok().and_then(|o| resolve(doc, o))?.as_array().ok()?;
        let n: Vec<f32> = list.iter().filter_map(|o| resolve(doc, o)?.as_float().ok()).filter(|n| n.is_finite()).collect();
        let [a, b, c, d] = n[..] else { return None };
        Some([a.min(c), b.min(d), a.max(c), b.max(d)])
    };
    let paper = area(b"MediaBox").filter(|a| a[2] > a[0] && a[3] > a[1]).unwrap_or([0., 0., 612., 792.]);
    // Only what is inside both boxes is seen.
    let crop = area(b"CropBox").map(|c| {
        [c[0].max(paper[0]), c[1].max(paper[1]), c[2].min(paper[2]), c[3].min(paper[3])]
    });
    let [x0, y0, x1, y1] = crop.filter(|a| a[2] > a[0] && a[3] > a[1]).unwrap_or(paper);
    let (w, h) = (x1 - x0, y1 - y0);
    match rotation(doc, page) {
        90 => (h, w, [0., 1., -1., 0., x1, y0]),
        180 => (w, h, [-1., 0., 0., -1., x1, y1]),
        270 => (h, w, [0., -1., 1., 0., x0, y1]),
        _ => (w, h, [1., 0., 0., 1., x0, y0]),
    }
}

/// `a b c d e f cm`
fn matrix(m: [f32; 6]) -> String {
    let [a, b, c, d, e, f] = m;
    format!("{a:.5} {b:.5} {c:.5} {d:.5} {e:.3} {f:.3} cm\n")
}

/// How many drawing states the content of a page closes too early, and how many it leaves open.
fn states(doc: &Document, page: ObjectId) -> (usize, usize) {
    let content = doc.get_page_content_with_limit(page, MAX_CONTENT);
    let Some(content) = content.ok().and_then(|c| Content::decode(&c).ok()) else {
        return (0, 0);
    };
    let (mut open, mut early) = (0usize, 0usize);
    for operation in content.operations {
        match operation.operator.as_str() {
            "q" => open += 1,
            "Q" if open == 0 => early += 1,
            "Q" => open -= 1,
            _ => {}
        }
    }
    (early.min(64), open.min(64))
}

/// Draws `commands` over the page, which keeps its own drawing apart from them.
fn draw(doc: &mut Document, page: ObjectId, commands: &str) -> Result<()> {
    let (early, open) = states(doc, page);
    let dict = doc.get_dictionary(page).map_err(|_| "paper-open")?;
    let old = match dict.get(b"Contents") {
        Ok(Object::Reference(id)) => match doc.get_object(*id) {
            Ok(Object::Array(list)) => list.clone(),
            _ => vec![Object::Reference(*id)],
        },
        Ok(Object::Array(list)) => list.clone(),
        _ => vec![],
    };
    let before = "q\n".repeat(early + 1);
    let after = format!("\n{}q\n{commands}Q\n", "Q\n".repeat(open + 1));
    let mut add = |text: String| {
        let mut stream = Stream::new(Dictionary::new(), text.into_bytes());
        stream.compress().map_err(err)?;
        Ok::<_, String>(Object::Reference(doc.add_object(stream)))
    };
    let mut contents = vec![add(before)?];
    contents.extend(old);
    contents.push(add(after)?);
    doc.get_dictionary_mut(page).map_err(|_| "paper-open")?.set("Contents", contents);
    Ok(())
}

/// Puts "3", or "3 / 12" with `total`, at the bottom of every page.
pub fn numbers(src: &Path, dest: &Path, total: bool, cancel: &AtomicBool) -> Result<()> {
    let font = font()?;
    let face = Face::parse(&font, 0).map_err(|_| "paper-letters")?;
    let mut doc = open(src)?;
    let pages = page_ids(&mut doc)?;
    let mut done = std::collections::HashSet::new();
    for (i, id) in pages.iter().enumerate() {
        check(cancel)?;
        // One page object listed twice gets one number.
        if !done.insert(*id) {
            continue;
        }
        let text = if total { format!("{} / {}", i + 1, pages.len()) } else { (i + 1).to_string() };
        let (path, width) = letters(&face, &text)?;
        let (w, h, place) = seen(&doc, doc.get_dictionary(*id).map_err(|_| "paper-open")?);
        // About 11 points on A4.
        let size = w.min(h) / 55.;
        let scale = size / 1000.;
        let x = (w - width * scale) / 2.;
        let commands = format!("{}{}0 g\n{path}f\n", matrix(place), matrix([scale, 0., 0., scale, x, size * 1.8]));
        draw(&mut doc, *id, &commands)?;
    }
    check(cancel)?;
    save(&mut doc, dest, pages.len(), None)
}

/// A name which is not taken in `list` yet.
fn free_name(list: &Dictionary, name: &str) -> String {
    let mut free = name.to_string();
    let mut n = 0;
    while list.has(free.as_bytes()) {
        n += 1;
        free = format!("{name}{n}");
    }
    free
}

/// Writes one line of grey, half transparent text across every page.
pub fn watermark(src: &Path, dest: &Path, text: &str, cancel: &AtomicBool) -> Result<()> {
    let font = font()?;
    let face = Face::parse(&font, 0).map_err(|_| "paper-letters")?;
    let text = text.trim();
    if text.is_empty() || text.chars().count() > 100 {
        return Err("paper-wrong".into());
    }
    let (path, width) = letters(&face, text)?;
    let mut doc = open(src)?;
    let pages = page_ids(&mut doc)?;
    // The text is stored once and every page shows it.
    let mut form = Dictionary::new();
    form.set("Type", "XObject");
    form.set("Subtype", "Form");
    form.set("BBox", vec![(-500).into(), (-500).into(), Object::Integer(width as i64 + 500), 1500.into()]);
    let mut form = Stream::new(form, format!("0.5 g\n{path}f\n").into_bytes());
    form.compress().map_err(err)?;
    let form = doc.add_object(form);
    let mut alpha = Dictionary::new();
    alpha.set("ca", Object::Real(0.35));
    let alpha = doc.add_object(alpha);
    let mut done = std::collections::HashSet::new();
    for id in &pages {
        check(cancel)?;
        if !done.insert(*id) {
            continue;
        }
        let page = doc.get_dictionary(*id).map_err(|_| "paper-open")?;
        let (w, h, place) = seen(&doc, page);
        // The page gets its own list of what it uses, others may share the old one.
        let mut resources = dictionary(&doc, page, b"Resources");
        let mut shapes = dictionary(&doc, &resources, b"XObject");
        let mut looks = dictionary(&doc, &resources, b"ExtGState");
        let (shape, look) = (free_name(&shapes, "QuantMark"), free_name(&looks, "QuantFaint"));
        shapes.set(shape.as_str(), form);
        looks.set(look.as_str(), alpha);
        resources.set("XObject", shapes);
        resources.set("ExtGState", looks);
        doc.get_dictionary_mut(*id).map_err(|_| "paper-open")?.set("Resources", resources);

        // From the lower left corner to the upper right one.
        let (sin, cos) = (h.atan2(w)).sin_cos();
        let size = (w.hypot(h) * 0.7 * 1000. / width.max(1.)).min(w.min(h) * 0.25);
        let scale = size / 1000.;
        let commands = format!(
            "/{look} gs\n{}{}{}/{shape} Do\n",
            matrix(place),
            matrix([cos, sin, -sin, cos, w / 2., h / 2.]),
            // 0.36 of the size is about the middle of a capital letter.
            matrix([scale, 0., 0., scale, -width * scale / 2., -0.36 * size]),
        );
        draw(&mut doc, *id, &commands)?;
    }
    check(cancel)?;
    save(&mut doc, dest, pages.len(), None)
}

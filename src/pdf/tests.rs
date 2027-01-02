//! The results are drawn by the PDF renderer of Windows, which shares no code with the writer.
use super::*;
use lopdf::{Stream, StringFormat};
use std::{path::PathBuf, sync::atomic::AtomicBool};
use windows::{
    Data::Pdf::PdfDocument,
    Storage::{StorageFile, Streams::{DataReader, InMemoryRandomAccessStream}},
    core::HSTRING,
};

const GO: AtomicBool = AtomicBool::new(false);
const COLORS: [[u8; 3]; 6] = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0], [255, 0, 255], [0, 255, 255]];

/// Every page of a file as Windows draws it, one pixel to a 96th of an inch.
fn render(path: &Path, password: Option<&str>) -> windows::core::Result<Vec<image::RgbaImage>> {
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str()))?.join()?;
    let pdf = match password {
        Some(p) => PdfDocument::LoadFromFileWithPasswordAsync(&file, &HSTRING::from(p))?.join()?,
        None => PdfDocument::LoadFromFileAsync(&file)?.join()?,
    };
    (0..pdf.PageCount()?)
        .map(|i| {
            let stream = InMemoryRandomAccessStream::new()?;
            pdf.GetPage(i)?.RenderToStreamAsync(&stream)?.join()?;
            let mut data = vec![0; stream.Size()? as usize];
            let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
            reader.LoadAsync(data.len() as u32)?.join()?;
            reader.ReadBytes(&mut data)?;
            Ok(image::load_from_memory(&data).unwrap().to_rgba8())
        })
        .collect()
}

fn near(image: &image::RgbaImage, x: f32, y: f32, color: [u8; 3]) -> bool {
    let p = image.get_pixel((x * (image.width() - 1) as f32) as u32, (y * (image.height() - 1) as f32) as u32);
    (0..3).all(|i| p[i].abs_diff(color[i]) < 40)
}

/// The colour in the middle of a page, as its place in `COLORS`.
fn color(image: &image::RgbaImage) -> usize {
    COLORS.iter().position(|c| near(image, 0.5, 0.5, *c)).unwrap_or_else(|| panic!("{:?}", image.get_pixel(image.width() / 2, image.height() / 2)))
}

/// The corner of the drawn page with the black square: 0 lower left, then clockwise.
fn marked(image: &image::RgbaImage) -> usize {
    let corners = [(0.05, 0.95), (0.05, 0.05), (0.95, 0.05), (0.95, 0.95)];
    let black: Vec<_> = (0..4).filter(|i| near(image, corners[*i].0, corners[*i].1, [0, 0, 0])).collect();
    assert_eq!(black.len(), 1, "{black:?}");
    black[0]
}

fn rect(a: [i64; 4]) -> Object {
    Object::Array(a.iter().map(|n| (*n).into()).collect())
}

fn dict(pairs: Vec<(&str, Object)>) -> Dictionary {
    let mut d = Dictionary::new();
    for (key, value) in pairs {
        d.set(key, value);
    }
    d
}

/// A page to build: its visible area, own rotation and colour (none leaves it white).
#[derive(Clone, Copy)]
struct Sample {
    area: [i64; 4],
    turned: i64,
    color: Option<usize>,
}
fn plain(color: usize) -> Sample {
    Sample { area: [0, 0, 300, 400], turned: 0, color: Some(color) }
}

/// A PDF whose page tree hands its resources and size down to the pages. The visible
/// area is a crop box inside a larger sheet, which is painted black around it.
fn build(pages: &[Sample]) -> Document {
    let mut doc = Document::with_version("1.5");
    let (root, middle) = (doc.new_object_id(), doc.new_object_id());
    let paint = doc.add_object(dict(vec![("ca", Object::Real(1.0))]));
    let mut kids = Vec::new();
    for page in pages {
        let [x0, y0, x1, y1] = page.area;
        let mut draw = String::from("/P gs\n");
        if let Some(c) = page.color {
            let [r, g, b] = COLORS[c].map(|v| v / 255);
            draw += &format!("0 0 0 rg {} {} {} {} re f\n", x0 - 50, y0 - 50, x1 - x0 + 100, y1 - y0 + 100);
            draw += &format!("{r} {g} {b} rg {x0} {y0} {} {} re f\n", x1 - x0, y1 - y0);
            // The square in the page's own lower left corner.
            draw += &format!("0 0 0 rg {x0} {y0} {} {} re f\n", (x1 - x0) / 8, (y1 - y0) / 8);
        }
        // A state which is left changed and open, as careless programs do.
        draw += "q 0.1 0 0 0.1 500 500 cm\n";
        let content = doc.add_object(Stream::new(Dictionary::new(), draw.into_bytes()));
        let mut d = dict(vec![("Type", "Page".into()), ("Parent", middle.into()), ("Contents", content.into())]);
        d.set("CropBox", rect(page.area));
        d.set("MediaBox", rect([x0 - 50, y0 - 50, x1 + 50, y1 + 50]));
        if page.turned != 0 {
            d.set("Rotate", page.turned);
        }
        kids.push(Object::Reference(doc.add_object(d)));
    }
    let count = kids.len() as i64;
    let middle_node = dict(vec![("Type", "Pages".into()), ("Parent", root.into()), ("Count", count.into()), ("Kids", kids.into())]);
    doc.objects.insert(middle, middle_node.into());
    let resources = dict(vec![("ExtGState", dict(vec![("P", paint.into())]).into())]);
    let top = dict(vec![("Type", "Pages".into()), ("Count", count.into()), ("Kids", vec![middle.into()].into()), ("Resources", resources.into())]);
    doc.objects.insert(root, top.into());
    let catalog = doc.add_object(dict(vec![("Type", "Catalog".into()), ("Pages", root.into())]));
    doc.trailer.set("Root", catalog);
    doc
}

/// Writes it with compressed object streams.
fn write(mut doc: Document, path: &Path) {
    let mut data = Vec::new();
    doc.save_modern(&mut data).unwrap();
    fs::write(path, data).unwrap();
}
fn sample(dir: &Path, name: &str, pages: &[Sample]) -> PathBuf {
    let path = dir.join(name);
    write(build(pages), &path);
    path
}
fn change(without: bool, angle: i64, order: &str, turn: &str) -> Change {
    Change { without, angle, order: order.into(), turn: turn.into() }
}
fn keep_file(name: &str, path: &Path) {
    if let Some(folder) = std::env::var_os("QUANT_PDF_PICTURES") {
        fs::copy(path, Path::new(&folder).join(format!("{name}.pdf"))).unwrap();
    }
}
/// Keeps pictures for a person to look at.
fn keep(name: &str, pages: &[image::RgbaImage]) {
    if let Some(folder) = std::env::var_os("QUANT_PDF_PICTURES") {
        for (i, page) in pages.iter().enumerate() {
            page.save(Path::new(&folder).join(format!("{name}-{}.png", i + 1))).unwrap();
        }
    }
}

#[test]
fn page_ranges_keep_the_written_order() {
    assert_eq!(page_ranges("3, 1, 5-7,10-8", 10), Some(vec![(3, 3), (1, 1), (5, 7), (10, 8)]));
    for text in ["", "0", "11", "1-", "-3", "1,,2", "1,", "a", "1;2", "1-2-3", "1:2"] {
        assert_eq!(page_ranges(text, 10), None, "{text:?}");
    }
}

#[test]
fn orders_removes_and_turns_pages() {
    let d = tempfile::tempdir().unwrap();
    let mut pages: Vec<_> = (0..6).map(plain).collect();
    pages[2] = Sample { area: [100, -200, 500, 100], turned: 0, color: Some(2) };
    pages[4].turned = -270;
    let src = sample(d.path(), "a.pdf", &pages);
    let before = fs::read(&src).unwrap();
    let source = render(&src, None).unwrap();
    assert_eq!(source.iter().map(color).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5]);
    assert_eq!(source.iter().map(marked).collect::<Vec<_>>(), [0, 0, 0, 0, 1, 0]);

    let out = d.path().join("ordered.pdf");
    rewrite(&src, &out, &change(false, 0, "3, 1, 6-4, 1", ""), &GO).unwrap();
    let made = render(&out, None).unwrap();
    keep("ordered", &made);
    assert_eq!(made.iter().map(color).collect::<Vec<_>>(), [2, 0, 5, 4, 3, 0]);
    for (page, from) in made.iter().zip([2, 0, 5, 4, 3, 0]) {
        assert_eq!(page.dimensions(), source[from].dimensions());
    }

    let out = d.path().join("without.pdf");
    rewrite(&src, &out, &change(true, 0, "2-3, 6", ""), &GO).unwrap();
    assert_eq!(render(&out, None).unwrap().iter().map(color).collect::<Vec<_>>(), [0, 3, 4]);

    // Added to how each page is turned already.
    for (angle, corner) in [(90, 1), (180, 2), (270, 3)] {
        let out = d.path().join(format!("turned{angle}.pdf"));
        rewrite(&src, &out, &change(false, angle, "", ""), &GO).unwrap();
        let made = render(&out, None).unwrap();
        assert_eq!(made.iter().map(marked).collect::<Vec<_>>(), [corner, corner, corner, corner, (corner + 1) % 4, corner]);
        let (w, h) = source[0].dimensions();
        assert_eq!(made[0].dimensions(), if angle == 180 { (w, h) } else { (h, w) });
    }

    let out = d.path().join("one.pdf");
    rewrite(&src, &out, &change(false, 90, "2,1,2", "2"), &GO).unwrap();
    let made = render(&out, None).unwrap();
    assert_eq!(made.iter().map(marked).collect::<Vec<_>>(), [1, 0, 1]);

    let never = d.path().join("never.pdf");
    for bad in [change(false, 0, "7", ""), change(true, 0, "1-6", ""), change(false, 90, "", "9"), change(false, 0, "1-6,1-6,x", "")] {
        assert_eq!(rewrite(&src, &never, &bad, &GO).unwrap_err(), "paper-range");
    }
    assert!(rewrite(&src, &never, &change(false, 0, "1", ""), &AtomicBool::new(true)).is_err());
    assert!(!never.exists());
    assert!(fs::read(&src).unwrap() == before, "the input changed");
}

#[test]
fn removed_pages_leave_nothing_behind() {
    let d = tempfile::tempdir().unwrap();
    let mut doc = build(&vec![plain(0); 500]);
    let ids: Vec<_> = doc.get_pages().into_values().collect();
    let mut random = 1u32;
    for id in &ids {
        // Noise which does not compress, as a picture of each page.
        let noise: Vec<u8> = (0..4096)
            .map(|_| {
                random ^= random << 13;
                random ^= random >> 17;
                random ^= random << 5;
                random as u8
            })
            .collect();
        let noise = doc.add_object(Stream::new(Dictionary::new(), noise));
        doc.get_dictionary_mut(*id).unwrap().set("PieceInfo", noise);
    }
    // A link and a bookmark to a page which goes away must not keep it.
    let link = doc.add_object(dict(vec![("Subtype", "Link".into()), ("Rect", rect([0, 0, 9, 9])), ("Dest", vec![ids[9].into(), "Fit".into()].into())]));
    doc.get_dictionary_mut(ids[0]).unwrap().set("Annots", vec![link.into()]);
    // Nor must a filled form field on such a page.
    let value = doc.add_object(Stream::new(Dictionary::new(), vec![0x5a; 50_000]));
    let field = doc.add_object(dict(vec![("FT", "Tx".into()), ("Subtype", "Widget".into()), ("V", value.into())]));
    doc.get_dictionary_mut(ids[3]).unwrap().set("Annots", vec![field.into()]);
    let form = dict(vec![("Fields", vec![field.into()].into())]);
    doc.catalog_mut().unwrap().set("AcroForm", form);
    let outline = doc.add_object(dict(vec![("Type", "Outlines".into()), ("First", ids[5].into())]));
    doc.catalog_mut().unwrap().set("Outlines", outline);
    let src = d.path().join("many.pdf");
    write(doc, &src);
    let out = d.path().join("one.pdf");
    rewrite(&src, &out, &change(false, 0, "1", ""), &GO).unwrap();
    assert!(fs::metadata(&src).unwrap().len() > 2_000_000);
    assert!(fs::metadata(&out).unwrap().len() < 12_000, "{}", fs::metadata(&out).unwrap().len());
    assert_eq!(render(&out, None).unwrap().len(), 1);
}

#[test]
fn joins_files() {
    let d = tempfile::tempdir().unwrap();
    // A form field with the same name in both files and a link to a named place.
    let form = |pages: &[Sample]| {
        let mut doc = build(pages);
        let ids: Vec<_> = doc.get_pages().into_values().collect();
        let field = doc.add_object(dict(vec![("FT", "Tx".into()), ("T", Object::string_literal("name")), ("Subtype", "Widget".into()), ("Rect", rect([20, 20, 60, 40]))]));
        let link = doc.add_object(dict(vec![("Subtype", "Link".into()), ("Rect", rect([0, 0, 9, 9])), ("Dest", Object::string_literal("end"))]));
        doc.get_dictionary_mut(ids[0]).unwrap().set("Annots", vec![field.into(), link.into()]);
        let target = Object::Array(vec![ids[ids.len() - 1].into(), "Fit".into()]);
        let tree = dict(vec![("Names", vec![Object::string_literal("end"), target].into())]);
        let catalog = doc.catalog_mut().unwrap();
        catalog.set("Names", dict(vec![("Dests", tree.into())]));
        catalog.set("AcroForm", dict(vec![("Fields", vec![field.into()].into())]));
        doc
    };
    let (first, second) = (d.path().join("first.pdf"), d.path().join("second.pdf"));
    write(form(&[plain(0), plain(1)]), &first);
    // A reference to an object which is not there must not end up in the other file.
    let mut doc = form(&[Sample { area: [10, 10, 610, 210], turned: 90, color: Some(2) }, plain(3)]);
    doc.trailer.set("Info", (999, 0));
    write(doc, &second);
    let out = d.path().join("joined.pdf");
    merge(&[second.clone(), first.clone()], &out, &GO).unwrap();
    let made = render(&out, None).unwrap();
    keep("joined", &made);
    assert_eq!(made.iter().map(color).collect::<Vec<_>>(), [2, 3, 0, 1]);
    assert_eq!(made[0].dimensions(), render(&second, None).unwrap()[0].dimensions());

    let mut joined = Document::load(&out).unwrap();
    let pages: Vec<_> = joined.get_pages().into_values().collect();
    for (first_page, last_page) in [(pages[0], pages[1]), (pages[2], pages[3])] {
        let links = joined.get_dictionary(first_page).unwrap().get(b"Annots").unwrap().as_array().unwrap();
        let link = joined.get_dictionary(links[1].as_reference().unwrap()).unwrap();
        let to = link.get(b"Dest").unwrap().as_array().unwrap()[0].as_reference().unwrap();
        assert_eq!(to, last_page);
    }
    let form = joined.catalog_mut().unwrap().get(b"AcroForm").unwrap().as_reference().unwrap();
    let fields = joined.get_dictionary(form).unwrap().get(b"Fields").unwrap().as_array().unwrap().clone();
    let names: Vec<_> = fields.iter().map(|f| joined.get_dictionary(f.as_reference().unwrap()).unwrap().get(b"T").unwrap().as_str().unwrap().to_vec()).collect();
    assert_eq!(names, [b"name".to_vec(), b"name (2)".to_vec()]);

    let broken = d.path().join("broken.pdf");
    fs::write(&broken, "not a PDF").unwrap();
    let never = d.path().join("never.pdf");
    let (name, error) = merge(&[first.clone(), broken], &never, &GO).unwrap_err();
    assert_eq!((name.as_deref(), error.as_str()), (Some("broken.pdf"), "paper-open"));
    assert!(merge(&[first, second], &never, &AtomicBool::new(true)).is_err());
    assert!(!never.exists());
}

#[test]
fn passwords() {
    let d = tempfile::tempdir().unwrap();
    let src = sample(d.path(), "a.pdf", &[plain(0), plain(1)]);
    let secret = |s: &str| Secret::new(s.into());
    for (i, password) in ["heslo123", "Žluťoučký kůň (1) \\ 2"].iter().enumerate() {
        let locked = d.path().join(format!("locked{i}.pdf"));
        lock(&src, &locked, &secret(password), &GO).unwrap();
        keep_file(&format!("locked{i}"), &locked);
        // Windows 10 can't open this newest kind of lock at all, even with the password,
        // so only its refusal is checked here and the content after unlocking below.
        assert!(render(&locked, None).is_err(), "opens without a password");
        assert_eq!(load(&locked, Some("wrong")).unwrap_err(), "paper-password");
        assert!(load(&locked, None).unwrap().get_pages().is_empty(), "readable without the password");
        let text = fs::read(&locked).unwrap();
        let has = |what: &[u8]| text.windows(what.len()).any(|w| w == what);
        assert!(has(b"/AESV3") && has(b"/R 6") && !has(password.as_bytes()));

        let never = d.path().join("never.pdf");
        assert_eq!(unlock(&locked, &never, &secret("wrong"), &GO).unwrap_err(), "paper-password");
        assert_eq!(unlock(&locked, &never, &secret(""), &GO).unwrap_err(), "paper-password");
        assert_eq!(lock(&locked, &never, &secret("x"), &GO).unwrap_err(), "paper-haspassword");
        assert_eq!(rewrite(&locked, &never, &change(false, 90, "", ""), &GO).unwrap_err(), "paper-locked");
        assert_eq!(numbers(&locked, &never, true, &GO).unwrap_err(), "paper-locked");
        assert_eq!(watermark(&locked, &never, "x", &GO).unwrap_err(), "paper-locked");
        assert_eq!(merge(&[src.clone(), locked.clone()], &never, &GO).unwrap_err().1, "paper-locked");
        assert!(!never.exists());

        let open = d.path().join(format!("open{i}.pdf"));
        unlock(&locked, &open, &secret(password), &GO).unwrap();
        assert_eq!(render(&open, None).unwrap().iter().map(color).collect::<Vec<_>>(), [0, 1]);
        assert_eq!(unlock(&open, &never, &secret(password), &GO).unwrap_err(), "paper-nopassword");
    }
}

/// Older kinds of locks, also one which only restricts and opens for everyone.
#[test]
fn older_locks() {
    use lopdf::{EncryptionState, EncryptionVersion, Permissions};
    let d = tempfile::tempdir().unwrap();
    for (name, user) in [("user", "open sesame"), ("restricted", "")] {
        let mut doc = build(&[plain(3)]);
        let id = Object::String(vec![7; 16], StringFormat::Hexadecimal);
        doc.trailer.set("ID", vec![id.clone(), id]);
        let state = EncryptionState::try_from(EncryptionVersion::V2 {
            document: &doc,
            owner_password: "owner",
            user_password: user,
            key_length: 128,
            permissions: Permissions::PRINTABLE,
        })
        .unwrap();
        doc.encrypt(&state).unwrap();
        let src = d.path().join(format!("{name}.pdf"));
        doc.save(&src).unwrap();
        let never = d.path().join("never.pdf");
        assert_eq!(rewrite(&src, &never, &change(false, 90, "", ""), &GO).unwrap_err(), "paper-locked");
        for wrong in ["", "nope"] {
            assert_eq!(unlock(&src, &never, &Secret::new(wrong.into()), &GO).unwrap_err(), "paper-password", "{name}");
        }
        for (i, right) in ["owner", user].iter().filter(|p| !p.is_empty()).enumerate() {
            let out = d.path().join(format!("{name}{i}.pdf"));
            unlock(&src, &out, &Secret::new((*right).into()), &GO).unwrap();
            assert_eq!(color(&render(&out, None).unwrap()[0]), 3);
        }
    }
}

/// Dark pixels as fractions of the page: left, top, right, bottom.
fn ink(image: &image::RgbaImage, dark: u8) -> Option<[f32; 4]> {
    let mut area: Option<[u32; 4]> = None;
    for (x, y, p) in image.enumerate_pixels() {
        if p[0] < dark {
            let a = area.get_or_insert([x, y, x, y]);
            *a = [a[0].min(x), a[1].min(y), a[2].max(x), a[3].max(y)];
        }
    }
    let (w, h) = (image.width() as f32, image.height() as f32);
    area.map(|[a, b, c, d]| [a as f32 / w, b as f32 / h, c as f32 / w, d as f32 / h])
}

/// White pages of every kind of turn, size and origin.
fn white() -> Vec<Sample> {
    [([0, 0, 595, 842], 0), ([0, 0, 595, 842], 90), ([100, 200, 500, 800], 180), ([-300, -400, 300, 0], 270), ([20, 30, 820, 430], 0)]
        .map(|(area, turned)| Sample { area, turned, color: None })
        .to_vec()
}

#[test]
fn numbers_pages_at_the_bottom() {
    let d = tempfile::tempdir().unwrap();
    let src = sample(d.path(), "a.pdf", &white());
    for total in [false, true] {
        let out = d.path().join(format!("numbered{total}.pdf"));
        numbers(&src, &out, total, &GO).unwrap();
        let made = render(&out, None).unwrap();
        assert_eq!(made.len(), 5);
        keep(if total { "total" } else { "numbers" }, &made);
        for page in &made {
            let [left, top, right, bottom] = ink(page, 120).unwrap();
            assert!((left + right - 1.).abs() < 0.02, "not in the middle: {left} {right}");
            assert!(top > 0.9 && bottom < 0.98, "not at the bottom: {top} {bottom}");
            assert_eq!(right - left > 0.012, total, "{left} {right}");
        }
    }
}

#[test]
fn writes_a_faint_watermark() {
    let d = tempfile::tempdir().unwrap();
    let src = sample(d.path(), "a.pdf", &white());
    let out = d.path().join("marked.pdf");
    watermark(&src, &out, "Příliš žluťoučký ěščřžýáíé", &GO).unwrap();
    let made = render(&out, None).unwrap();
    keep("watermark", &made);
    for page in &made {
        // Light grey, so nothing is dark, and it goes across the middle.
        assert_eq!(ink(page, 150), None);
        let [left, top, right, bottom] = ink(page, 245).unwrap();
        assert!((left + right - 1.).abs() < 0.08 && (top + bottom - 1.).abs() < 0.08, "{left} {top} {right} {bottom}");
        assert!(left > 0.02 && right < 0.98 && right - left > 0.5 && bottom - top > 0.4, "{left} {top} {right} {bottom}");
        // It rises to the right.
        let half = |x0: u32, x1: u32| {
            let rows: Vec<u32> = page.enumerate_pixels().filter(|(x, _, p)| *x >= x0 && *x < x1 && p[0] < 245).map(|p| p.1).collect();
            rows.iter().map(|y| u64::from(*y)).sum::<u64>() / rows.len() as u64
        };
        assert!(half(0, page.width() / 2) > half(page.width() / 2, page.width()));
    }
    // It lies over the page and lets it through.
    let colored = sample(d.path(), "b.pdf", &[plain(0)]);
    let out = d.path().join("over.pdf");
    watermark(&colored, &out, "MMMMMM", &GO).unwrap();
    let over = render(&out, None).unwrap();
    keep("over", &over);
    assert!(over[0].pixels().any(|p| (200..240).contains(&p[0]) && (20..80).contains(&p[1])));
    assert_eq!(watermark(&src, &d.path().join("never.pdf"), "日本", &GO).unwrap_err(), "paper-letters");
}

#[test]
fn refuses_files_which_are_not_in_order() {
    let d = tempfile::tempdir().unwrap();
    let out = d.path().join("never.pdf");
    let refused = |name: &str, path: &Path| {
        let error = rewrite(path, &out, &change(false, 90, "", ""), &GO).unwrap_err();
        assert!(crate::document::explain(true, &error).is_some(), "{name}: {error}");
        assert!(numbers(path, &out, false, &GO).is_err(), "{name}");
        assert!(!out.exists(), "{name}");
        error
    };
    let path = d.path().join("x.pdf");
    let good = fs::read(sample(d.path(), "a.pdf", &[plain(0)])).unwrap();
    for (name, data) in [("empty", &b""[..]), ("text", b"hello"), ("header", b"%PDF-1.7\n"), ("cut", &good[..good.len() / 3])] {
        fs::write(&path, data).unwrap();
        refused(name, &path);
    }

    write(build(&[]), &path);
    assert_eq!(refused("no pages", &path), "paper-empty");

    // The tree leads back to its own root.
    let mut doc = build(&[plain(0)]);
    let root = doc.catalog().unwrap().get(b"Pages").unwrap().as_reference().unwrap();
    let middle = doc.get_dictionary(root).unwrap().get(b"Kids").unwrap().as_array().unwrap()[0].as_reference().unwrap();
    doc.get_dictionary_mut(middle).unwrap().set("Kids", vec![root.into()]);
    write(doc, &path);
    assert_eq!(refused("loop", &path), "paper-open");

    let mut doc = build(&[plain(0)]);
    let root = doc.catalog().unwrap().get(b"Pages").unwrap().as_reference().unwrap();
    let mut top = root;
    for _ in 0..5000 {
        top = doc.add_object(dict(vec![("Type", "Pages".into()), ("Kids", vec![top.into()].into())]));
    }
    doc.catalog_mut().unwrap().set("Pages", top);
    write(doc, &path);
    assert_eq!(refused("deep", &path), "paper-open");

    let nested = format!("%PDF-1.7\n1 0 obj\n{}{}\nendobj\ntrailer<</Root 1 0 R>>\n%%EOF", "[".repeat(100_000), "]".repeat(100_000));
    fs::write(&path, nested).unwrap();
    refused("nested", &path);

    fs::File::create(&path).unwrap().set_len(MAX_FILE + 1).unwrap();
    assert_eq!(refused("huge", &path), "paper-big");
}

/// `QUANT_PDF_REAL` names a folder whose PDFs are only read. Each is rewritten,
/// numbered, marked and locked, and Windows has to draw the same count of pages.
#[test]
#[ignore]
fn real_files() {
    let Ok(folders) = std::env::var("QUANT_PDF_REAL") else { return };
    let d = tempfile::tempdir().unwrap();
    for (i, file) in folders.split(';').enumerate() {
        let src = Path::new(file);
        let Ok(source) = render(src, None) else {
            println!("{i} Windows can't open {file}");
            continue;
        };
        let count = source.len();
        let started = std::time::Instant::now();
        let steps: [(&str, Box<dyn Fn(&Path) -> Result<()>>); 5] = [
            ("reverse", Box::new(|out| rewrite(src, out, &change(false, 0, &format!("{count}-1"), ""), &GO))),
            ("numbers", Box::new(|out| numbers(src, out, true, &GO))),
            ("mark", Box::new(|out| watermark(src, out, "KOPIE ěščř", &GO))),
            ("merge", Box::new(|out| merge(&[src.into(), src.into()], out, &GO).map_err(|e| e.1))),
            ("lock and unlock", Box::new(|out| {
                let locked = out.with_extension("locked");
                lock(src, &locked, &Secret::new("a".into()), &GO)?;
                unlock(&locked, out, &Secret::new("a".into()), &GO)
            })),
        ];
        print!("{i} {file}: {count} pages, {} KB;", fs::metadata(src).unwrap().len() / 1024);
        for (name, step) in steps {
            let out = d.path().join(format!("{i}-{name}.pdf"));
            match step(&out) {
                Ok(()) => {
                    let made = render(&out, None).unwrap();
                    assert_eq!(made.len(), if name == "merge" { count * 2 } else { count }, "{file} {name}");
                    if name == "numbers" || name == "mark" {
                        keep(&format!("real{i}-{name}"), &made[..1]);
                        keep(&format!("real{i}-source"), &source[..1]);
                    }
                    // The same content as before, only in another order.
                    if name == "reverse" {
                        assert!(made.iter().rev().zip(&source).all(|(a, b)| a == b), "{file}: pages differ");
                    }
                    print!(" {name} {} KB", fs::metadata(&out).unwrap().len() / 1024);
                }
                Err(e) => print!(" {name}: {e}"),
            }
        }
        println!(" [{:?}]", started.elapsed());
    }
}

/// Run with --release: 500 pages and a file of 100 MB.
#[test]
#[ignore]
fn speed() {
    let d = tempfile::tempdir().unwrap();
    let pages: Vec<_> = (0..500).map(|i| plain(i % 6)).collect();
    let src = sample(d.path(), "500.pdf", &pages);
    let mut doc = build(&pages);
    let ids: Vec<_> = doc.get_pages().into_values().collect();
    for id in &ids {
        let big = doc.add_object(Stream::new(Dictionary::new(), vec![0x5a; 200 * 1024]));
        doc.get_dictionary_mut(*id).unwrap().set("PieceInfo", big);
    }
    let big = d.path().join("big.pdf");
    write(doc, &big);
    for src in [&src, &big] {
        println!("{} MB", fs::metadata(src).unwrap().len() as f64 / 1048576.);
        let timed = |name: &str, run: &dyn Fn(&Path)| {
            let out = d.path().join("out.pdf");
            let started = std::time::Instant::now();
            run(&out);
            println!("  {name}: {:?}", started.elapsed());
        };
        timed("reverse", &|out| rewrite(src, out, &change(false, 90, "500-1", ""), &GO).unwrap());
        timed("one page", &|out| rewrite(src, out, &change(false, 0, "250", ""), &GO).unwrap());
        timed("merge twice", &|out| merge(&[src.clone(), src.clone()], out, &GO).unwrap());
        timed("numbers", &|out| numbers(src, out, true, &GO).unwrap());
        timed("watermark", &|out| watermark(src, out, "KOPIE", &GO).unwrap());
        timed("lock", &|out| lock(src, out, &Secret::new("a".into()), &GO).unwrap());
        let locked = d.path().join("locked.pdf");
        lock(src, &locked, &Secret::new("a".into()), &GO).unwrap();
        timed("unlock", &|out| unlock(&locked, out, &Secret::new("a".into()), &GO).unwrap());
    }
}

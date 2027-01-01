//! The tiles of the setup page: a picture, a name and a mark when it is chosen.
use super::*;
use controls::{check_mark, compact, font, hover, single_line, tooltip};

/// The logo of a program from `ui/apps.json`, or the drawing of a QUANT tool.
fn svg(key: &str) -> Option<String> {
    static LOGOS: std::sync::OnceLock<BTreeMap<String, String>> = std::sync::OnceLock::new();
    let logos = LOGOS.get_or_init(|| serde_json::from_str(include_str!("../../ui/apps.json")).unwrap());
    // Both runtimes of Visual C++ have the same logo.
    let logo = logos.get(if matches!(key, "vc64" | "vc86") { "cplusplus" } else { key });
    logo.cloned().or_else(|| {
        let shapes = crate::desktop::drawing(key)?.replace("currentColor", "#fff");
        Some(format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-8 -8 40 40"><rect x="-8" y="-8" width="40" height="40" rx="9" fill="#2a2a31"/><g fill="none" stroke="#fff" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">{shapes}</g></svg>"##
        ))
    })
}
/// Draws a picture into a square, in its middle and with its own proportions.
fn render(key: &str, side: u32) -> Option<ColorImage> {
    let tree = resvg::usvg::Tree::from_str(&svg(key)?, &Default::default()).ok()?;
    let size = tree.size();
    let scale = side as f32 / size.width().max(size.height());
    let (x, y) = ((side as f32 - size.width() * scale) / 2., (side as f32 - size.height() * scale) / 2.);
    let mut map = resvg::tiny_skia::Pixmap::new(side, side)?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_row(scale, 0., 0., scale, x, y), &mut map.as_mut());
    Some(ColorImage::from_rgba_premultiplied([side as usize; 2], map.data()))
}
/// Paints the picture. It is drawn once for each size.
pub fn picture(ui: &Ui, key: &'static str, rect: Rect, tint: Color32) {
    let side = (rect.width() * ui.ctx().pixels_per_point()).round().max(1.) as u32;
    let id = Id::new(("setup-picture", key, side));
    let texture = ui.data(|d| d.get_temp::<TextureHandle>(id)).or_else(|| {
        let texture = ui.ctx().load_texture(format!("setup-{key}"), render(key, side)?, Default::default());
        ui.data_mut(|d| d.insert_temp(id, texture.clone()));
        Some(texture)
    });
    if let Some(texture) = texture {
        ui.painter().image(texture.id(), rect, Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)), tint);
    }
}

pub struct Tile<'a> {
    pub picture: &'static str,
    pub title: &'a str,
    /// Below the title.
    pub note: &'a str,
    /// Shown when the mouse rests on the tile.
    pub about: &'a str,
    /// Why there is nothing to do, such as "installed".
    pub ready: Option<&'a str>,
}
impl Tile<'_> {
    /// Returns whether a click changed `on`.
    pub fn ui(&self, ui: &mut Ui, on: &mut bool) -> bool {
        let small = compact(ui);
        let (side, pad, mark) = if small { (22., 7., 18.) } else { (30., 10., 20.) };
        let width = ui.available_width();
        let left = pad * 2. + side;
        let space = (width - left - if self.ready.is_none() { mark + pad * 2. } else { pad }).max(1.);
        let colour = if self.ready.is_some() { MUTED } else { TEXT };
        let title = single_line(ui, self.title, font(if small { 12.5 } else { 14. }, true), colour, space);
        let (note, tint) = match self.ready {
            Some(ready) if self.note.is_empty() => (ready.to_owned(), green()),
            Some(ready) => (format!("{} · {ready}", self.note), MUTED),
            None => (self.note.to_owned(), MUTED),
        };
        let note = (!note.is_empty()).then(|| ui.painter().layout(note, font(if small { 11. } else { 12.5 }, false), tint, space));
        let text = title.size().y + note.as_ref().map_or(0., |n| n.size().y + 1.);
        // Tiles next to each other are equally high, with and without a note.
        let height = (text + pad * 1.4).max(if small { 42. } else { 50. });
        let sense = if self.ready.is_none() { Sense::click() } else { Sense::hover() };
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
        let over = hover(ui.ctx(), response.id.with("tile"), response.hovered() && self.ready.is_none());
        let chosen = hover(ui.ctx(), response.id.with("chosen"), *on && self.ready.is_none());
        let fill = layout::FIELD.lerp_to_gamma(layout::LINE, over * 0.6);
        let border = layout::LINE.lerp_to_gamma(green(), chosen * 0.6);
        ui.painter().rect(rect, 10, fill, Stroke::new(1_f32, border), StrokeKind::Inside);
        let image = Rect::from_center_size(pos2(rect.left() + pad + side / 2., rect.center().y), Vec2::splat(side));
        picture(ui, self.picture, image, if self.ready.is_some() { Color32::from_white_alpha(130) } else { Color32::WHITE });
        let mut at = pos2(rect.left() + left, rect.center().y - text / 2.);
        ui.painter().galley(at, title.clone(), colour);
        if let Some(note) = note {
            at.y += title.size().y + 1.;
            ui.painter().galley(at, note, tint);
        }
        let about = if self.about.is_empty() { String::new() } else { format!("{}\n{}", self.title, self.about) };
        let changed = if self.ready.is_none() {
            let center = pos2(rect.right() - pad - mark / 2., rect.center().y);
            let response = check_mark(ui, response.clone(), center, on, self.title);
            response.changed()
        } else {
            false
        };
        if !about.is_empty() {
            tooltip(&response, &about);
        }
        changed
    }
}

#[test]
fn everything_has_a_picture_and_programs_a_description() {
    let apps = GROUPS.iter().flat_map(|g| g.apps).map(|a| (a.key, a.about));
    let cards = [Card::Nvidia, Card::Amd, Card::Intel].map(|c| (c.key(), ("-", "-")));
    let tweaks = tweaks::all().map(|t| (t.picture, ("-", "-")));
    for (key, about) in apps.chain(cards).chain(tweaks).chain([("refresh", ("-", "-"))]) {
        let image = render(key, 60).unwrap_or_else(|| panic!("{key} has no picture"));
        let seen = image.pixels.iter().filter(|p| p.a() > 100).count();
        assert!(seen > 500, "{key}: only {seen} pixels");
        assert!(!about.0.is_empty() && !about.1.is_empty(), "{key}");
    }
}

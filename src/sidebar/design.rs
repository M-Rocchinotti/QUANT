//! How the side bar looks: ready designs, their drawing and the settings for an own one.
//! All sizes are for a display at 100 %.
use super::*;
use controls::{dropdown, number, row, setting, switch};

/// What lies below an icon.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub enum Tiles {
    /// A square that is a little lighter or darker than the bar.
    Plain,
    /// Every tool has its own colour, like apps on a phone.
    Colour,
    Glass,
    /// Only the icon.
    None,
}
impl Tiles {
    const ALL: [(Self, &str, &str); 4] = [
        (Self::Plain, "Jednoduché", "Plain"),
        (Self::Colour, "Barevné", "Colourful"),
        (Self::Glass, "Skleněné", "Glass"),
        (Self::None, "Žádné", "None"),
    ];
}
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Design {
    pub back: [u8; 3],
    /// Percent.
    pub opacity: u8,
    /// Icons and the name. Without a choice they fit the background.
    pub icons: Option<[u8; 3]>,
    /// Small details in the icons and the line on the handle.
    pub accent: [u8; 3],
    /// The tool under the mouse.
    pub mark: [u8; 3],
    pub tiles: Tiles,
    /// Size of a tile.
    pub wide: i32,
    pub tall: i32,
    /// Space between two tiles, side by side and below each other.
    pub across: i32,
    pub down: i32,
    /// Space between the tiles and the edge of the bar.
    pub pad: i32,
    /// Radius of the bar.
    pub corner: i32,
    /// Radius of a tile in percent of its shorter side. 50 is a circle or a pill.
    pub round: i32,
    /// The line with the name of the tool.
    pub names: bool,
    pub rim: bool,
    /// Light from above on the bar.
    pub shine: bool,
}
impl Default for Design {
    fn default() -> Self {
        Self {
            back: [11, 11, 14], opacity: 97, icons: None, accent: [98, 235, 172], mark: [236, 235, 241], tiles: Tiles::Plain,
            wide: 52, tall: 52, across: 6, down: 6, pad: 12, corner: 18, round: 21, names: true, rim: true, shine: false,
        }
    }
}
const WHITE: [u8; 3] = [255; 3];
const BLUE: [u8; 3] = [0, 122, 255];
/// Top and bottom colour of the colourful squares, in an order where neighbours differ.
const COLOURS: [(&str, &str); 9] = [
    ("#56b9ff", "#0a72f5"), ("#ff7a6e", "#e2342b"), ("#ffb64a", "#f58200"), ("#5bdc6c", "#1fa53d"), ("#c68bff", "#8a3fdc"),
    ("#4fd6ce", "#0f9a98"), ("#ff85b8", "#ea2f70"), ("#8f8cff", "#4f4bd6"), ("#f9c93c", "#dd9500"),
];
const GREY: (&str, &str) = ("#a3a3ab", "#62626a");

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}
/// Whether dark ink reads better on this colour.
fn bright([r, g, b]: [u8; 3]) -> bool {
    0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b) > 150.
}
impl Design {
    /// The ready designs with their Czech and English name.
    pub fn ready() -> [(Self, &'static str, &'static str); 9] {
        let base = Self::default();
        let light = Self { back: [250, 250, 252], accent: BLUE, mark: BLUE, ..base.clone() };
        [
            (base.clone(), "QUANT", "QUANT"),
            (
                Self {
                    back: [30, 32, 40], opacity: 78, accent: [100, 210, 255], tiles: Tiles::Glass, corner: 24, round: 28, shine: true,
                    ..base.clone()
                },
                "Tmavé sklo", "Dark glass",
            ),
            (Self { opacity: 76, tiles: Tiles::Glass, corner: 24, round: 28, shine: true, ..light.clone() }, "Světlé sklo", "Light glass"),
            (
                Self {
                    back: [226, 228, 236], opacity: 62, tiles: Tiles::Colour, mark: WHITE, wide: 54, tall: 54, across: 8, down: 8, pad: 14, corner: 22, round: 24, names: false, shine: true,
                    ..light.clone()
                },
                "Dok", "Dock",
            ),
            (Self { back: [22, 22, 25], opacity: 95, tiles: Tiles::Colour, across: 8, down: 8, pad: 14, corner: 24, round: 24, ..base.clone() }, "Barevný", "Colourful"),
            (Self { opacity: 98, ..light }, "Světlý", "Light"),
            (Self { back: [32, 32, 32], opacity: 97, accent: [96, 205, 255], tiles: Tiles::None, wide: 46, tall: 46, across: 4, down: 4, pad: 10, corner: 8, round: 10, ..base.clone() }, "Windows", "Windows"),
            (Self { back: [14, 21, 46], opacity: 96, accent: [138, 170, 255], corner: 20, round: 50, ..base.clone() }, "Půlnoc", "Midnight"),
            (Self { opacity: 74, accent: WHITE, tiles: Tiles::None, wide: 42, tall: 42, across: 2, down: 2, pad: 8, corner: 14, round: 30, names: false, rim: false, ..base }, "Minimální", "Minimal"),
        ]
    }
    /// Keeps values from a file that was edited by hand usable.
    pub fn safe(mut self) -> Self {
        self.opacity = self.opacity.clamp(30, 100);
        self.wide = self.wide.clamp(32, 160);
        self.tall = self.tall.clamp(32, 120);
        self.across = self.across.clamp(0, 40);
        self.down = self.down.clamp(0, 40);
        self.pad = self.pad.clamp(0, 40);
        self.corner = self.corner.clamp(0, 40);
        self.round = self.round.clamp(0, 50);
        self
    }
    /// Height below the squares: the name, or only the same space as above.
    pub fn foot(&self) -> i32 {
        if self.names { 30 } else { self.pad }
    }
    /// Text on the bar.
    pub fn ink(&self) -> [u8; 3] {
        self.icons.unwrap_or(if bright(self.back) { [22, 22, 26] } else { WHITE })
    }
    /// Lines of the icons. Without a choice they are a little softer than the text.
    fn lines(&self) -> [u8; 3] {
        self.icons.unwrap_or(if bright(self.back) { [34, 34, 40] } else { [220, 220, 227] })
    }
    /// The bar without tools, `w` wide and `h` high.
    pub fn backdrop(&self, w: f32, h: f32) -> String {
        let (w, h) = (w - 1., h - 1.);
        let corner = (self.corner as f32).min(w / 2.).min(h / 2.);
        let shape = |more: String| format!(r#"<rect x=".5" y=".5" width="{w}" height="{h}" rx="{corner}" {more}/>"#);
        let mut out = shape(format!(r#"fill="{}" fill-opacity="{}""#, hex(self.back), f32::from(self.opacity) / 100.));
        if self.shine {
            out += r##"<defs><linearGradient id="shine" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity=".2"/><stop offset=".45" stop-color="#fff" stop-opacity=".03"/><stop offset="1" stop-color="#fff" stop-opacity=".08"/></linearGradient><linearGradient id="rim" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity=".6"/><stop offset=".5" stop-color="#fff" stop-opacity=".16"/><stop offset="1" stop-color="#fff" stop-opacity=".3"/></linearGradient></defs>"##;
            out += &shape(r#"fill="url(#shine)""#.into());
        }
        if self.rim {
            // Light glass over a white window needs the dark line.
            if !self.shine || bright(self.back) {
                out += &shape(format!(r#"fill="none" stroke="{}" stroke-opacity=".12""#, hex(self.ink())));
            }
            if self.shine && !bright(self.back) {
                out += &shape(r#"fill="none" stroke="url(#rim)""#.into());
            }
        }
        out
    }
    /// Tile number `i` at 0, 0 with the drawing of its tool. `lit` is the one under the mouse.
    pub fn tile(&self, i: usize, id: &str, shapes: &str, lit: bool, (wide, tall): (f32, f32)) -> String {
        let light = bright(self.back);
        let ink = hex(self.lines());
        let accent = hex(self.accent);
        let side = wide.min(tall);
        let shape = |more: &str| {
            format!(r#"<rect x=".5" y=".5" width="{}" height="{}" rx="{}" {more}/>"#, wide - 1., tall - 1., (side - 1.) * self.round as f32 / 100.)
        };
        let over = if light { "#000" } else { "#fff" };
        let (below, ink, accent) = match self.tiles {
            Tiles::Colour => {
                let (top, bottom) = if id == MORE { GREY } else { COLOURS[i % COLOURS.len()] };
                // Names of colours in one picture must differ.
                let below = format!(
                    r##"<defs><linearGradient id="c-{i}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="{top}"/><stop offset="1" stop-color="{bottom}"/></linearGradient></defs>{}{}"##,
                    shape(&format!(r#"fill="url(#c-{i})""#)),
                    if lit { shape(&format!(r##"fill="#fff" fill-opacity=".16" stroke="{}" stroke-width="2""##, hex(self.mark))) } else { String::new() },
                );
                let ink = hex(self.icons.unwrap_or(WHITE));
                (below, ink.clone(), ink)
            }
            _ if lit => {
                let ink = if bright(self.mark) { "#0b0b0e" } else { "#fff" };
                (shape(&format!(r#"fill="{}""#, hex(self.mark))), ink.into(), ink.into())
            }
            Tiles::Plain => (shape(&format!(r#"fill="{over}" fill-opacity=".05" stroke="{over}" stroke-opacity=".08""#)), ink, accent),
            Tiles::Glass => {
                let opacity = if light { 0.5 } else { 0.11 };
                (shape(&format!(r##"fill="#fff" fill-opacity="{opacity}" stroke="#fff" stroke-opacity="{}""##, opacity + 0.1)), ink, accent)
            }
            Tiles::None => (String::new(), ink, accent),
        };
        let size = side / 52.;
        let (x, y) = (wide / 2. - 12. * size, tall / 2. - 12. * size);
        format!(
            r#"{below}<g transform="translate({x} {y}) scale({size})" color="{accent}" fill="none" stroke="{ink}" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">{shapes}</g>"#
        )
    }
    /// The slim pill on the left or right edge.
    pub fn handle(&self, first: bool, lit: bool) -> String {
        // It grows a little under the mouse.
        let (wide, opacity) = if lit { (14., 0.98) } else { (9., 0.8) };
        // The outer half of the pill lies outside the window.
        let start = if first { -12.5 } else { 14.5 - wide };
        let line = if first { wide / 2. - 1.5 } else { 14. - wide / 2. - 1.5 };
        let (ink, back) = (self.ink(), self.back);
        // A little nearer to the ink, so the edge shows over a window of the same colour.
        let fill: [u8; 3] = std::array::from_fn(|i| ((u32::from(back[i]) * 24 + u32::from(ink[i])) / 25) as u8);
        let (fill, ink, accent) = (hex(fill), hex(ink), hex(self.accent));
        format!(
            r#"<rect x="{start}" y=".5" width="{}" height="83" rx="8" fill="{fill}" fill-opacity="{opacity}" stroke="{ink}" stroke-opacity=".18"/><rect x="{line}" y="26" width="3" height="32" rx="1.5" fill="{accent}"/>"#,
            wide + 12.,
        )
    }
    /// A small picture of the design over a wallpaper.
    fn sample(&self, (w, h): (i32, i32), scale: f32) -> Option<ColorImage> {
        let (width, height) = (w as f32 / scale, h as f32 / scale);
        let (pad, step) = (self.pad as f32, (self.wide + self.across) as f32);
        let bar = (2. * pad + 4. * step - self.across as f32, 2. * pad + self.tall as f32);
        let size = ((width - 14.) / bar.0).min((height - 14.) / bar.1).min(0.62);
        let mut shapes = format!(
            r##"<defs><linearGradient id="wall" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#3d6fd8"/><stop offset=".5" stop-color="#9a5fc9"/><stop offset="1" stop-color="#f0946a"/></linearGradient></defs><rect width="{width}" height="{height}" rx="9" fill="url(#wall)"/><g transform="translate({} {}) scale({size})">{}"##,
            (width - bar.0 * size) / 2.,
            (height - bar.1 * size) / 2.,
            self.backdrop(bar.0, bar.1),
        );
        for (i, id) in ["screenshot", "capture", "translate", "mixer"].into_iter().enumerate() {
            let tile = self.tile(i, id, &drawing(id)?, false, (self.wide as f32, self.tall as f32));
            shapes += &format!(r#"<g transform="translate({} {pad})">{tile}</g>"#, pad + i as f32 * step);
        }
        let mut pixels = render(shapes + "</g>", (w, h), scale)?;
        pixels.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
        Some(ColorImage::from_rgba_premultiplied([w as usize, h as usize], &pixels))
    }
}

/// The settings: pictures of the ready designs and the values of the current one.
/// `own` is the last changed design, so that trying a ready one does not lose it.
/// Returns the design to show while a colour is still being picked.
pub fn settings_ui(ui: &mut Ui, en: bool, now: &mut Design, own: &mut Option<Design>) -> Option<Design> {
    let t = |a, b| tr(en, a, b);
    let small = controls::compact(ui);
    controls::hint(ui, t("Vzhled lišty", "Look of the bar"));
    ui.add_space(6.);
    let mut cards: Vec<_> = Design::ready().map(|(d, cs, english)| (d, t(cs, english))).to_vec();
    if let Some(own) = own {
        cards.push((own.clone(), t("Vlastní", "My design")));
    }
    let (columns, gap) = (if small { 3 } else { 5 }, 8.);
    let width = ((ui.available_width() - gap * (columns - 1) as f32) / columns as f32).floor();
    let (picture, height) = (if small { 46. } else { 62. }, if small { 66. } else { 86. });
    let rows = cards.len().div_ceil(columns);
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), rows as f32 * (height + gap) - gap), Sense::hover());
    // Only the first match is marked, as an own design may equal a ready one.
    let marked = cards.iter().position(|(d, _)| d == now);
    for (i, (design, name)) in cards.iter().enumerate() {
        let corner = area.min + vec2((i % columns) as f32 * (width + gap), (i / columns) as f32 * (height + gap));
        let card = Rect::from_min_size(corner, vec2(width, height));
        let res = ui.interact(card, ui.id().with(("bar-design", i)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        res.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, true, marked == Some(i), *name));
        if res.clicked() {
            *now = design.clone();
        }
        if !ui.is_rect_visible(card) {
            continue;
        }
        let image = Rect::from_min_size(corner, vec2(width, picture));
        let scale = ui.ctx().pixels_per_point();
        let size = ((width * scale) as i32, (picture * scale) as i32);
        let key = ui.id().with(("bar-design-picture", i));
        let kept = ui.data(|d| d.get_temp::<(Design, (i32, i32), TextureHandle)>(key));
        let texture = match kept {
            Some((d, s, texture)) if d == *design && s == size => Some(texture),
            _ => design.sample(size, scale).map(|sample| {
                let texture = ui.ctx().load_texture(format!("bar-design-{i}"), sample, Default::default());
                ui.data_mut(|d| d.insert_temp(key, (design.clone(), size, texture.clone())));
                texture
            }),
        };
        if let Some(texture) = texture {
            ui.painter().image(texture.id(), image, Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)), Color32::WHITE);
        }
        let over = controls::hover(ui.ctx(), res.id, res.hovered() || res.has_focus());
        let ring = if marked == Some(i) { layout::green() } else { layout::TEXT.gamma_multiply(0.5 * over) };
        ui.painter().rect_stroke(image, 9, Stroke::new(2_f32, ring), StrokeKind::Inside);
        let colour = if marked == Some(i) { layout::TEXT } else { layout::MUTED };
        let text = controls::single_line(ui, name, controls::font(if small { 11.5 } else { 12.5 }, marked == Some(i)), colour, width);
        ui.painter().galley(pos2(card.center().x - text.size().x / 2., image.bottom() + 4.), text, colour);
    }
    ui.add_space(6.);
    let key = ui.id().with("bar-design-open");
    let mut open = ui.data(|d| d.get_temp(key).unwrap_or(false));
    let hint = t("Barvy, velikost, tvar a dlaždice.", "Colours, size, shape and tiles.");
    if setting(ui, &mut open, t("Upravit vzhled", "Customise the look"), hint, false) {
        ui.data_mut(|d| d.insert_temp(key, open));
    }
    if !open {
        return None;
    }
    let before = now.clone();
    let mut shown = None;
    let colours: [(&str, &str, fn(&mut Design, [u8; 3]), [u8; 3]); 4] = [
        (t("Pozadí", "Background"), "", |d, c| d.back = c, now.back),
        (t("Ikony a název", "Icons and name"), "", |d, c| d.icons = Some(c), now.icons.unwrap_or(now.lines())),
        (
            t("Nástroj pod myší", "Tool under the mouse"),
            t("Zvýraznění, když na nástroj najedeš.", "The highlight when you point at a tool."),
            |d, c| d.mark = c,
            now.mark,
        ),
        (
            t("Doplňková barva", "Accent colour"),
            t("Malé detaily v ikonách a proužek na úchytu.", "Small details in the icons and the line on the handle."),
            |d, c| d.accent = c,
            now.accent,
        ),
    ];
    for (label, hint, set, mut value) in colours {
        let (_, area) = row(ui, label, hint, 44., false);
        let cell = Rect::from_center_size(area.center(), vec2(44., 24.));
        let mut picker = ui.new_child(UiBuilder::new().id_salt(label).max_rect(cell).layout(Layout::centered_and_justified(Direction::TopDown)));
        picker.spacing_mut().interact_size = cell.size();
        // from popup.rs: the window closes every picker that is not its own
        if popup::color_button(&mut picker, label, &mut value) {
            set(now, value);
        } else if let Some(value) = popup::picked(&picker, label) {
            let mut design = now.clone();
            set(&mut design, value);
            shown = Some(design);
        }
    }
    number(ui, t("Krytí (%)", "Opacity (%)"), &mut now.opacity, 30, 100);
    let mut tiles = format!("{:?}", now.tiles);
    let choices = Tiles::ALL.map(|(s, cs, english)| (format!("{s:?}"), t(cs, english).to_owned()));
    dropdown(ui, "side-bar-tiles", t("Dlaždice", "Tiles"), &mut tiles, &choices);
    now.tiles = Tiles::ALL.iter().map(|s| s.0).find(|s| format!("{s:?}") == tiles).unwrap_or(now.tiles);
    number(ui, t("Šířka dlaždic", "Width of the tiles"), &mut now.wide, 32, 160);
    number(ui, t("Výška dlaždic", "Height of the tiles"), &mut now.tall, 32, 120);
    number(ui, t("Zaoblení dlaždic (%)", "Roundness of the tiles (%)"), &mut now.round, 0, 50);
    number(ui, t("Mezery vodorovně", "Space side to side"), &mut now.across, 0, 40);
    number(ui, t("Mezery svisle", "Space up and down"), &mut now.down, 0, 40);
    number(ui, t("Mezera od kraje lišty", "Space to the edge of the bar"), &mut now.pad, 0, 40);
    number(ui, t("Zaoblení lišty", "Roundness of the bar"), &mut now.corner, 0, 40);
    switch(ui, &mut now.names, t("Název nástroje", "Name of the tool"));
    switch(ui, &mut now.rim, t("Obrys", "Outline"));
    switch(ui, &mut now.shine, t("Skleněný lesk", "Glass shine"));
    if *now != before {
        *own = Some(now.clone());
    }
    shown
}

/// The settings for a preview: the pictures, or the values below them.
#[cfg(test)]
pub fn demo(ui: &mut Ui, en: bool, values: bool) {
    let mut now = Design::ready()[if values { 2 } else { 1 }].0.clone();
    let mut own = Some(Design { tiles: Tiles::Colour, back: [60, 20, 60], ..Design::default() });
    ui.data_mut(|d| d.insert_temp(ui.id().with("bar-design-open"), values));
    let height = if !values { 0. } else if controls::compact(ui) { 330. } else { 215. };
    ScrollArea::vertical().vertical_scroll_offset(height).show(ui, |ui| {
        ui.data_mut(|d| d.insert_temp(ui.id().with("bar-design-open"), values));
        let shown = settings_ui(ui, en, &mut now, &mut own);
        ui.data_mut(|d| d.insert_temp(Id::new("shown-design"), shown.is_some()));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The name on the bar and the icons stay readable over a white and a black window.
    #[test]
    fn ready_designs_are_readable_everywhere() {
        let light = |c: f32| if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        let luminance = |c: [f32; 3]| 0.2126 * light(c[0]) + 0.7152 * light(c[1]) + 0.0722 * light(c[2]);
        for (design, _, name) in Design::ready() {
            assert_eq!(design.clone().safe(), design, "{name}");
            if !design.names && design.tiles == Tiles::Colour {
                continue;
            }
            for wall in [0., 1.] {
                let part = f32::from(design.opacity) / 100.;
                let back = luminance(design.back.map(|c| f32::from(c) / 255. * part + wall * (1. - part)));
                let ink = luminance(design.ink().map(|c| f32::from(c) / 255.));
                let contrast = (ink.max(back) + 0.05) / (ink.min(back) + 0.05);
                assert!(contrast > 4.5, "{name} over {wall}: {contrast}");
            }
        }
    }
    /// Damaged or missing values never make a bar that cannot be seen or used.
    #[test]
    fn strange_values_are_corrected() {
        let read = |text| serde_json::from_str::<Design>(text).unwrap().safe();
        assert_eq!(read("{}"), Design::default());
        let odd = read(r#"{"opacity":0,"wide":9000,"across":-5,"round":99,"corner":-1}"#);
        assert_eq!((odd.opacity, odd.wide, odd.across, odd.round, odd.corner), (30, 160, 0, 50, 0));
    }
}

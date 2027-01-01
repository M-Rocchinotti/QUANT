//! The dropdown next to Favorites in the navigation: jump straight to a favorite tool.
use super::*;
use controls::{font, hover, single_line};
use layout::{MUTED, TEXT, tr};

/// Painted over the row, so it follows the color of the label.
pub fn chevron(p: &Painter, at: Pos2, color: Color32) {
    let points = vec![at + vec2(-4., -2.), at + vec2(0., 2.), at + vec2(4., -2.)];
    p.add(Shape::line(points, Stroke::new(1.6_f32, color)));
}

impl App {
    /// Favorite tools in the order of the catalog, first the ones without a folder.
    fn favorite_groups(&self) -> Vec<(&str, Vec<usize>)> {
        let id = |i: usize| self.items[i]["id"].as_str().unwrap_or_default();
        let folder = |i: usize| {
            let name = self.p.favorite_locations.get(id(i)).map_or("", String::as_str);
            if self.p.favorite_folders.contains(name) { name } else { "" }
        };
        let starred: Vec<usize> = (0..self.items.len()).filter(|&i| self.p.favs.contains(id(i))).collect();
        std::iter::once("")
            .chain(self.p.favorite_folders.iter().map(String::as_str))
            .map(|name| (name, starred.iter().copied().filter(|&i| folder(i) == name).collect::<Vec<_>>()))
            .filter(|(_, tools)| !tools.is_empty())
            .collect()
    }
    pub(super) fn has_favorites(&self) -> bool {
        !self.favorite_groups().is_empty()
    }

    /// Handles the button at the end of the row and shows the list below it.
    pub(super) fn favorites_menu(&mut self, ui: &mut Ui, row: Rect, small: bool) {
        let en = self.p.en;
        let menu = Id::new("favorites-menu");
        let button = ui
            .interact(row.with_min_x(row.right() - if small { 26. } else { 32. }), menu.with("button"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let name = tr(en, "Rychlý výběr oblíbených", "Jump to a favorite");
        controls::tooltip(&button, name);
        button.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, name));
        if button.clicked() {
            ui.memory_mut(|m| m.open_popup(menu));
        }
        if !ui.memory(|m| m.is_popup_open(menu)) {
            return;
        }
        let groups = self.favorite_groups();
        let (h, heading) = if small { (28., 20.) } else { (36., 24.) };
        let titles = groups.iter().filter(|(name, _)| !name.is_empty()).count() as f32;
        let tools = groups.iter().map(|(_, tools)| tools.len()).sum::<usize>() as f32;
        let at = row.left_bottom() + vec2(0., 4.);
        let room = ui.ctx().screen_rect().bottom() - at.y - 24.;
        let height = (tools * h + titles * heading).min(room).max(h);
        let mut chosen = None;
        popup::below(ui.ctx(), menu, at, if small { 226. } else { 280. }, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ScrollArea::vertical().max_height(height).min_scrolled_height(height).show(ui, |ui| {
                for (folder, tools) in &groups {
                    if !folder.is_empty() {
                        let r = ui.allocate_space(vec2(ui.available_width(), heading)).1;
                        let text = single_line(ui, folder, font(11.5, true), MUTED, r.width() - 20.);
                        ui.painter().galley(r.left_center() + vec2(10., -text.size().y / 2.), text, MUTED);
                    }
                    for &i in tools {
                        if self.favorite_row(ui, i, h, small).clicked() {
                            chosen = Some(i);
                        }
                    }
                }
            });
            chosen.is_some()
        });
        if let Some(i) = chosen {
            self.open_tool(i);
        }
    }
    fn favorite_row(&self, ui: &mut Ui, i: usize, h: f32, small: bool) -> Response {
        let (id, title) = (self.items[i]["id"].as_str().unwrap_or_default(), self.items[i]["title"].as_str().unwrap_or_default());
        let r = ui.allocate_space(vec2(ui.available_width(), h)).1;
        let row = ui.interact(r, ui.id().with(("favorite", id)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        row.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, title));
        let over = if row.has_focus() { 1. } else { hover(ui.ctx(), row.id, row.hovered()) };
        ui.painter().rect_filled(r, 7, Color32::from_rgb(52, 54, 64).gamma_multiply(over));
        let icon = match (self.items[i]["category"].as_str(), self.items[i]["group"].as_str()) {
            (Some("online"), Some("audio")) => "ytaudio",
            (Some("online"), _) => "ytvideo",
            _ => id,
        };
        let x = if small { 17. } else { 20. };
        self.icon(ui.painter(), icon, r.left_center() + vec2(x, 0.), if small { 16. } else { 19. }, TEXT);
        let text = single_line(ui, title, font(if small { 12.7 } else { 14. }, true), TEXT, r.width() - 2. * x - 8.);
        if text.elided {
            controls::tooltip(&row, title);
        }
        ui.painter().galley(r.left_center() + vec2(2. * x, -text.size().y / 2.), text, TEXT);
        row
    }
}

//! The parts that tool pages are made of: number fields, results to copy,
//! text panes and the last row with the main action.
use super::*;
use controls::{compact, font, single_line};
use layout::*;

/// How long a place says that it was copied.
const COPIED: Duration = Duration::from_millis(1300);

/// Copies a text. The place with this `id` then says so for a moment.
pub fn copy(ui: &Ui, id: Id, text: &str) {
    ui.ctx().copy_text(text.to_owned());
    ui.data_mut(|d| d.insert_temp(id, Instant::now()));
    ui.ctx().request_repaint_after(COPIED);
}
pub fn was_copied(ui: &Ui, id: Id) -> bool {
    ui.data(|d| d.get_temp::<Instant>(id)).is_some_and(|at| at.elapsed() < COPIED)
}
/// The word at the right end of something that a click copies.
fn copy_mark(ui: &Ui, area: Rect, id: Id, hovered: bool, en: bool) {
    let over = controls::hover(ui.ctx(), id.with("over"), hovered);
    let (label, color) = if was_copied(ui, id) {
        (tr(en, "Zkopírováno", "Copied"), green())
    } else {
        (tr(en, "Kopírovat", "Copy"), FAINT.lerp_to_gamma(TEXT, over))
    };
    let size = if compact(ui) { 11.5 } else { 12.5 };
    ui.painter().text(area.right_center(), Align2::RIGHT_CENTER, label, font(size, true), color);
}
/// Results with their names, one per row. A click copies the value of a row.
pub fn value_rows(ui: &mut Ui, en: bool, rows: &[(&str, String)]) {
    let small = compact(ui);
    let height = if small { 29. } else { 42. };
    let space = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.;
    let block = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), height * rows.len() as f32));
    ui.painter().rect_filled(block, 10, FIELD);
    for (name, value) in rows {
        let (row, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        let id = ui.id().with(("value", *name));
        let over = controls::hover(ui.ctx(), id, response.hovered());
        ui.painter().rect_filled(row, 10, LINE.gamma_multiply(over));
        let inside = row.shrink2(vec2(if small { 10. } else { 16. }, 0.));
        let (names, mark) = if small { (inside.width() * 0.29, 56.) } else { ((inside.width() * 0.36).min(210.), 90.) };
        let label = single_line(ui, name, font(if small { 12. } else { 13.5 }, false), MUTED, names - 10.);
        ui.painter().galley(inside.left_center() - vec2(0., label.size().y / 2.), label, MUTED);
        let text = single_line(ui, value, font(if small { 13. } else { 15. }, true), TEXT, inside.width() - names - mark);
        if text.elided {
            controls::tooltip(&response, value);
        }
        ui.painter().galley(inside.left_center() + vec2(names, -text.size().y / 2.), text, TEXT);
        copy_mark(ui, inside, id.with("copied"), response.hovered(), en);
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("{name}: {value}")));
        if response.clicked() {
            copy(ui, id.with("copied"), value);
        }
    }
    ui.spacing_mut().item_spacing.y = space;
}
/// The one answer a page is there for, in large type. A click copies it.
pub fn big_value(ui: &mut Ui, en: bool, caption: &str, value: &str) {
    let small = compact(ui);
    let size = vec2(ui.available_width(), if small { 62. } else { 112. });
    let (area, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let id = ui.id().with("big-value");
    let over = controls::hover(ui.ctx(), id, response.hovered());
    ui.painter().rect_filled(area, 12, FIELD.lerp_to_gamma(LINE, over));
    let inside = area.shrink2(vec2(if small { 12. } else { 20. }, if small { 8. } else { 16. }));
    let name = single_line(ui, caption, font(if small { 12. } else { 13.5 }, false), MUTED, inside.width() - 90.);
    ui.painter().galley(inside.min, name, MUTED);
    let largest = if small { 26. } else { 42. };
    let natural = ui.painter().layout_no_wrap(value.into(), font(largest, true), TEXT).size().x;
    let fitting = (largest * (inside.width() / natural.max(1.)).min(1.)).max(13.);
    let text = single_line(ui, value, font(fitting, true), TEXT, inside.width());
    ui.painter().galley(inside.left_bottom() - vec2(0., text.size().y), text, TEXT);
    copy_mark(ui, inside.with_max_y(inside.top() + 16.), id.with("copied"), response.hovered(), en);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("{caption} {value}")));
    if response.clicked() {
        copy(ui, id.with("copied"), value);
    }
}
/// Counts next to each other, each with its name below.
pub fn tiles(ui: &mut Ui, counts: &[(&str, String)]) {
    let small = compact(ui);
    let gap = if small { 6. } else { 10. };
    let size = vec2(ui.available_width(), if small { 50. } else { 84. });
    let area = ui.allocate_space(size).1;
    let width = (area.width() + gap) / counts.len() as f32;
    for (i, (name, count)) in counts.iter().enumerate() {
        let at = area.min + vec2(i as f32 * width, 0.);
        let tile = Rect::from_min_size(at, vec2(width - gap, area.height()));
        ui.painter().rect_filled(tile, 10, FIELD);
        let middle = tile.center();
        let (up, down) = if small { (8., 13.) } else { (11., 21.) };
        let big = font(if small { 18. } else { 28. }, true);
        ui.painter().text(middle - vec2(0., up), Align2::CENTER_CENTER, count, big, TEXT);
        let label = single_line(ui, name, font(if small { 11. } else { 13. }, false), MUTED, tile.width() - 8.);
        ui.painter().galley(middle + vec2(-label.size().x / 2., down - label.size().y / 2.), label, MUTED);
    }
}
/// A short number inside a sentence, such as the 15 in "15 % of 200".
pub fn number_in_sentence(ui: &mut Ui, text: &mut String) -> Response {
    let small = compact(ui);
    let (width, size) = if small { (74., 15.) } else { (130., 20.) };
    ui.add_sized(
        vec2(width, if small { 30. } else { 46. }),
        TextEdit::singleline(text)
            .font(font(size, true))
            .horizontal_align(Align::Center)
            .vertical_align(Align::Center)
            .hint_text("0"),
    )
}
/// The words between the numbers of a sentence.
pub fn words(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(if compact(ui) { 13.5 } else { 18. }).color(MUTED));
}
/// A field for one line, as high as the buttons next to it.
pub fn line_field(ui: &mut Ui, text: &mut String, hint: &str, width: f32) -> Response {
    let small = compact(ui);
    ui.add_sized(
        vec2(width, if small { 31. } else { 42. }),
        TextEdit::singleline(text)
            .hint_text(hint)
            .font(font(if small { 13. } else { 15. }, false))
            .vertical_align(Align::Center)
            .margin(Margin::symmetric(if small { 8 } else { 12 }, 4)),
    )
}
/// Draws into a place that is already reserved, greyed out unless `enabled`.
fn within<R>(ui: &mut Ui, enabled: bool, draw: impl FnOnce(&mut Ui) -> R) -> R {
    let mut child = ui.new_child(UiBuilder::new());
    if !enabled {
        child.disable();
    }
    draw(&mut child)
}
/// Tabs that change what the page below them does, with room under them.
pub fn modes(ui: &mut Ui, key: &str, selected: &mut usize, labels: &[&str]) {
    controls::tabs(ui, key, selected, labels);
    ui.add_space(ui.spacing().item_spacing.y);
}
/// The name of a pane with a small button at its right end. True when it was clicked.
pub fn pane_head(ui: &mut Ui, title: &str, button: &str, enabled: bool) -> bool {
    let small = compact(ui);
    let row = ui.allocate_space(vec2(ui.available_width(), if small { 24. } else { 30. })).1;
    let size = if small { 12.5 } else { 14. };
    ui.painter().text(row.left_center(), Align2::LEFT_CENTER, title, font(size, true), TEXT);
    let width = ui.painter().layout_no_wrap(button.into(), font(size, true), TEXT).size().x + 24.;
    let place = row.with_min_x(row.right() - width);
    within(ui, enabled, |ui| controls::choice(ui, place, button, false).clicked())
}
/// The place where files are dropped. A click on it opens the file dialog.
pub fn drop_zone(ui: &mut Ui, height: f32, title: &str, detail: &str) -> Response {
    let small = compact(ui);
    let (zone, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    let over = response.hovered() || ui.input(|i| !i.raw.hovered_files.is_empty());
    let glow = controls::hover(ui.ctx(), response.id.with("over"), over);
    let border = Color32::from_rgb(62, 63, 72).lerp_to_gamma(green(), glow);
    ui.painter().rect(zone, 11, FIELD.lerp_to_gamma(LINE, glow), Stroke::new(1_f32, border), StrokeKind::Inside);
    // A low zone has the arrow on the left, a tall one has it above the text.
    let tall = height > 99.;
    let room = zone.width() - if tall { 20. } else { 54. };
    let name = single_line(ui, title, font(if small { 13. } else { 17. }, true), TEXT, room);
    let note = single_line(ui, detail, font(if small { 12. } else { 14. }, false), MUTED, room);
    let gap = if small { 3. } else { 6. };
    let arrow = if !tall { 17. } else if small { 22. } else { 28. };
    let text = name.size().y + gap + note.size().y;
    let (icon, top) = if tall {
        let top = zone.center().y - (arrow + 14. + text) / 2.;
        (pos2(zone.center().x, top + arrow / 2.), top + arrow + 14.)
    } else {
        (zone.left_center() + vec2(25., 0.), zone.center().y - text / 2.)
    };
    upload_arrow(ui.painter(), icon, arrow);
    let left = |width: f32| if tall { zone.center().x - width / 2. } else { zone.left() + 46. };
    let below = top + name.size().y + gap;
    ui.painter().galley(pos2(left(name.size().x), top), name, TEXT);
    ui.painter().galley(pos2(left(note.size().x), below), note, MUTED);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, title));
    response.on_hover_cursor(CursorIcon::PointingHand)
}
/// An arrow that points up, out of a tray.
fn upload_arrow(painter: &Painter, center: Pos2, size: f32) {
    let stroke = Stroke::new(size / 14., TEXT);
    let at = |x: f32, y: f32| center + vec2(x, y) * size;
    painter.line_segment([at(0., 0.2), at(0., -0.45)], stroke);
    painter.line(vec![at(-0.25, -0.2), at(0., -0.45), at(0.25, -0.2)], stroke);
    painter.line(vec![at(-0.45, 0.15), at(-0.45, 0.42), at(0.45, 0.42), at(0.45, 0.15)], stroke);
}
/// One step of an instruction: its number, what to do, and the details next to it.
pub fn step(ui: &mut Ui, number: &str, heading: &str, text: &str) {
    let small = compact(ui);
    let names = if small { 96. } else { 130. };
    let width = ui.available_width();
    let note = ui.painter().layout(text.into(), font(if small { 12. } else { 13.5 }, false), MUTED, width - names);
    let row = ui.allocate_space(vec2(width, note.size().y.max(20.) + 4.)).1;
    let head = ui.painter().layout_no_wrap(heading.into(), head_font(small), TEXT);
    ui.painter().text(row.left_top(), Align2::LEFT_TOP, number, head_font(small), MUTED);
    ui.painter().galley(row.left_top() + vec2(20., 0.), head, TEXT);
    ui.painter().galley(row.left_top() + vec2(names, 0.), note, MUTED);
}
fn head_font(small: bool) -> FontId {
    font(if small { 12.5 } else { 14. }, true)
}
/// The end of a form: what happens on the left, the main action on the right.
/// The small window has the action over the whole width, at the bottom.
pub fn finish(ui: &mut Ui, hint: &str, label: &str, enabled: bool) -> bool {
    if compact(ui) {
        if !hint.is_empty() {
            ui.label(RichText::new(hint).color(MUTED).size(12.));
        }
        let spare = ui.available_height() - 44.;
        if spare > 0. {
            ui.add_space(spare);
        }
        return ui.add_enabled_ui(enabled, |ui| primary(ui, label)).inner;
    }
    let text = ui.painter().layout_no_wrap(label.into(), font(14., true), TEXT).size().x;
    let width = (text + 56.).clamp(190., ui.available_width());
    let side = (ui.available_width() - width - 28.).max(1.);
    let note = ui.painter().layout(hint.into(), font(13., false), MUTED, side);
    let row = ui.allocate_space(vec2(ui.available_width(), note.size().y.max(44.))).1;
    ui.painter().galley(row.left_center() - vec2(0., note.size().y / 2.), note, MUTED);
    let button = Rect::from_center_size(
        pos2(row.right() - width / 2., row.center().y),
        vec2(width, 44.),
    );
    within(ui, enabled, |ui| controls::button(ui, button, label, true, true).clicked())
}

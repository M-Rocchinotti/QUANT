//! Video cutter: pick a start and an end, then save the part between them.
use super::*;

/// The shortest clip, so the two handles never meet.
const SHORTEST: f64 = 0.1;

/// Seconds as 1:02:03.45, without hours for short videos.
fn clock(at: f64) -> String {
    let n = (at * 100.).round() as u64;
    let (h, m, s, c) = (n / 360_000, n / 6000 % 60, n / 100 % 60, n % 100);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{c:02}")
    } else {
        format!("{m:02}:{s:02}.{c:02}")
    }
}
/// Reads 75.5, 1:15.5 or 0:01:15,5.
fn seconds(text: &str) -> Option<f64> {
    let text = text.trim().replace(',', ".");
    let parts: Vec<_> = text.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    parts.iter().try_fold(0., |sum, part| {
        let n = part.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.)?;
        Some(sum * 60. + n)
    })
}
/// Moves one end of the clip and keeps it inside the video and off the other end.
fn moved([from, to]: [f64; 2], end: bool, at: f64, length: f64) -> [f64; 2] {
    let shortest = SHORTEST.min(length);
    if end {
        [from, at.clamp((from + shortest).min(length), length)]
    } else {
        [at.clamp(0., (to - shortest).max(0.)), to]
    }
}
/// Formats that can be cut without encoding: the clip keeps the container.
fn copies(ext: &str) -> bool {
    matches!(ext, "mp4" | "mov" | "mkv" | "webm" | "m4v")
}

/// Preview, timeline and output choices. Returns the job option when it can start.
pub(super) fn ui(
    ui: &mut Ui,
    preview: &mut FramePreview,
    path: &Path,
    format: &mut String,
    quality: &mut String,
    height: &mut String,
    en: bool,
) -> Option<String> {
    let ext = extension(path);
    if formats(&ext) != formats("mp4") {
        ui.colored_label(RED, tr(en, "Vyber soubor s videem.", "Choose a video file."));
        return None;
    }
    preview.receive(ui);
    let small = controls::compact(ui);
    let picture = ui
        .allocate_space(vec2(
            ui.available_width(),
            if small { 92. } else { (ui.available_height() - 250.).clamp(135., 360.) },
        ))
        .1;
    let ready = preview.length.is_some();
    let length = preview.length.unwrap_or(SHORTEST);
    let mut range = preview.range.unwrap_or([0., length]);

    // The part that stays is green, with a handle on each side.
    let row = ui.allocate_space(vec2(ui.available_width(), if small { 24. } else { 32. })).1;
    let rail = Rect::from_center_size(row.center(), vec2(row.width() - 16., 6.));
    let resp = ui
        .interact(row, ui.id().with("cut"), Sense::click_and_drag())
        .on_hover_cursor(CursorIcon::ResizeHorizontal);
    let x = |at: f64| rail.left() + rail.width() * (at / length) as f32;
    if ready && let Some(p) = resp.interact_pointer_pos() {
        if resp.drag_started() || resp.clicked() {
            let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(p).x;
            let (a, b) = ((origin - x(range[0])).abs(), (origin - x(range[1])).abs());
            // On top of each other, the direction decides.
            preview.end = if a == b { p.x > origin } else { b < a };
        }
        let at = length * ((p.x - rail.left()) / rail.width()).clamp(0., 1.) as f64;
        range = moved(range, preview.end, at, length);
    }
    let times = ui.allocate_space(vec2(ui.available_width(), if small { 26. } else { 34. })).1;
    let field = vec2(if small { 108. } else { 138. }, times.height());
    for (end, rect, prefix) in [
        (false, Rect::from_min_size(times.min, field), tr(en, "Od ", "From ")),
        (true, Rect::from_min_max(times.max - field, times.max), tr(en, "Do ", "To ")),
    ] {
        let mut at = range[usize::from(end)];
        let edit = ui
            .add_enabled_ui(ready, |ui| {
                controls::place(
                    ui,
                    rect,
                    DragValue::new(&mut at)
                        .range(0.0..=length)
                        .speed(0.02)
                        .prefix(prefix)
                        .custom_formatter(|n, _| clock(n))
                        .custom_parser(seconds),
                )
            })
            .inner;
        if edit.changed() {
            preview.end = end;
            range = moved(range, end, at, length);
        } else if edit.gained_focus() {
            preview.end = end;
        }
    }
    let ink = if ready { green() } else { LINE };
    ui.painter().rect_filled(rail, 3, LINE);
    ui.painter().rect_filled(rail.with_min_x(x(range[0])).with_max_x(x(range[1])), 3, ink);
    for (end, at) in range.into_iter().enumerate() {
        let on = ready && preview.end == (end == 1);
        let handle = Rect::from_center_size(pos2(x(at), rail.center().y), vec2(8., row.height() - 6.));
        ui.painter().rect_filled(handle, 4, if on { TEXT } else { ink });
    }
    if ready {
        preview.range = Some(range);
        ui.painter().text(
            times.center(),
            Align2::CENTER_CENTER,
            format!("{} {}", tr(en, "Délka", "Length"), clock(range[1] - range[0])),
            controls::font(if small { 12. } else { 13. }, false),
            MUTED,
        );
    }
    // The picture at the very end does not exist, so show the one before it.
    let at = if preview.end { (range[1] - 0.05).max(range[0]) } else { range[0] };
    preview.show(ui, path, picture, (at * 100.).round() as u64, en);

    let mut list = Vec::new();
    if copies(&ext) {
        list.push(("copy".to_owned(), tr(en, "Původní, bez převodu", "Original, no conversion").to_owned()));
    }
    list.extend(quant::mega::VIDEO_FORMATS.iter().map(|f| (f.to_string(), f.to_uppercase())));
    if !list.iter().any(|(key, _)| key == format) {
        *format = "mp4".into();
    }
    if format == "copy" {
        choose(ui, "cut-format", tr(en, "Formát", "Format"), format, &list);
        controls::hint(
            ui,
            tr(
                en,
                "Hotovo hned a beze ztráty kvality. Začátek se může posunout až o pár sekund dřív.",
                "Done at once with no quality loss. The start can move up to a few seconds earlier.",
            ),
        );
    } else {
        if height.is_empty() {
            *height = "0".into();
        }
        if quality.is_empty() {
            *quality = "normal".into();
        }
        let sizes: Vec<_> = std::iter::once(("0".into(), tr(en, "Původní", "Original").into()))
            .chain(quant::mega::HEIGHTS.iter().map(|h| (h.to_string(), format!("{h}p"))))
            .collect();
        let levels = [
            ("normal".into(), tr(en, "Běžná", "Normal").into()),
            ("small".into(), tr(en, "Malý soubor", "Small file").into()),
            ("high".into(), tr(en, "Vysoká", "High").into()),
        ];
        // A GIF gets its size from the quality.
        let sized = format != "gif";
        ui.columns(if sized { 3 } else { 2 }, |cell| {
            choose(&mut cell[0], "cut-format", tr(en, "Formát", "Format"), format, &list);
            if sized {
                choose(&mut cell[1], "cut-height", tr(en, "Rozlišení", "Resolution"), height, &sizes);
            }
            let last = cell.len() - 1;
            choose(&mut cell[last], "cut-quality", tr(en, "Kvalita", "Quality"), quality, &levels);
        });
    }
    let size = if matches!(format.as_str(), "copy" | "gif") { "0" } else { height.as_str() };
    ready.then(|| format!("{format}:{quality}:{:.2}:{:.2}:{size}", range[0], range[1]))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn times_read_back_as_shown() {
        for at in [0., 1.5, 62.25, 3723.45] {
            assert_eq!(seconds(&clock(at)), Some(at));
        }
        assert_eq!(seconds("1:15,5"), Some(75.5));
        for wrong in ["", "a", "1:-2", "1:2:3:4", "inf"] {
            assert_eq!(seconds(wrong), None, "{wrong}");
        }
    }
    #[test]
    fn handles_stay_inside_and_never_cross() {
        assert_eq!(moved([2., 8.], false, 20., 10.), [8. - SHORTEST, 8.]);
        assert_eq!(moved([2., 8.], true, 0., 10.), [2., 2. + SHORTEST]);
        assert_eq!(moved([2., 8.], true, 99., 10.), [2., 10.]);
        assert_eq!(moved([2., 8.], false, -1., 10.), [0., 8.]);
        assert_eq!(moved([0., 0.04], true, 9., 0.04), [0., 0.04]);
    }
}

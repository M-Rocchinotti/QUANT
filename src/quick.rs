//! The calculators, text tools and generators. They answer while the user types,
//! so there is no button for the result, only one to copy it.
use super::{tools::Form, *};
use controls::{choice, compact, font};
use layout::*;
use tools::{hex, rgb, transform};

/// Rounds away binary noise, so 4.1 GB is 4100000000 B and not 4099999999.9999995 B.
fn tidy(n: f64) -> f64 {
    format!("{n:.12e}").parse().unwrap_or(n)
}
/// A number as people write it: groups of three and the decimal sign of the language.
fn pretty(n: f64, en: bool) -> String {
    let n = tidy(n);
    let plain = if n == 0. { "0".to_owned() } else { n.to_string() };
    let (whole, rest) = plain.split_once('.').unwrap_or((&plain, ""));
    let (sign, digits) = whole.strip_prefix('-').map_or(("", whole), |d| ("−", d));
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(if en { ',' } else { '\u{a0}' });
        }
        out.push(digit);
    }
    let point = if en { "." } else { "," };
    if rest.is_empty() { format!("{sign}{out}") } else { format!("{sign}{out}{point}{rest}") }
}
/// Reads a typed number, also one which this page wrote itself. Spaces and
/// apostrophes group digits. A comma or a point starts the decimals, except for
/// the comma in an English 1,000.
fn number(text: &str, en: bool) -> Option<f64> {
    let text: String = text.chars().filter(|c| !c.is_whitespace()).map(|c| if c == '−' { '-' } else { c }).collect();
    let text = if text.contains(|c: char| c.is_ascii_digit()) { text.replace(['\'', '’'], "") } else { text };
    // With both marks in the text, the first one groups the thousands.
    let group = match (text.rfind(','), text.rfind('.')) {
        (Some(comma), Some(point)) => Some(if comma < point { ',' } else { '.' }),
        (Some(_), None) if en && grouped(&text, ',') => Some(','),
        _ => None,
    };
    let text = match group {
        Some(mark) if grouped(text.rsplit_once(if mark == ',' { '.' } else { ',' }).map_or(&text[..], |t| t.0), mark) => text.replace(mark, ""),
        Some(_) => return None,
        None => text,
    };
    text.replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite())
}
/// Groups of three digits after a first group that does not start with zero.
fn grouped(text: &str, mark: char) -> bool {
    let mut groups = text.trim_start_matches(['-', '+']).split(mark);
    let first = groups.next().unwrap_or("");
    (1..4).contains(&first.len())
        && !first.starts_with('0')
        && std::iter::once(first).chain(groups.clone()).all(|g| g.bytes().all(|b| b.is_ascii_digit()))
        && groups.all(|g| g.len() == 3)
}
/// The answer of a percent question and up to two related values.
/// `question`: 0 is a share of a number, 1 how large a share is, 2 a change.
fn percent(question: usize, first: f64, second: f64, en: bool) -> Option<(String, Vec<(String, String)>)> {
    let show = |n| pretty(n, en);
    Some(match question {
        0 => {
            let part = first * second / 100.;
            if !(second + part).is_finite() || !(second - part).is_finite() {
                return None;
            }
            let share = show(first);
            let rows = vec![
                (format!("{} + {share} %", show(second)), show(second + part)),
                (format!("{} − {share} %", show(second)), show(second - part)),
            ];
            (show(part), rows)
        }
        1 => {
            let share = first / second * 100.;
            if !share.is_finite() {
                return None;
            }
            let left = tr(en, "Zbývá do 100 %", "Left to 100 %").to_owned();
            (format!("{} %", show(share)), vec![(left, format!("{} %", show(100. - share)))])
        }
        _ => {
            let change = (second - first) / first.abs() * 100.;
            if !change.is_finite() {
                return None;
            }
            let sign = |n: f64| if n > 0. { "+" } else { "" };
            let rows = vec![(
                tr(en, "Rozdíl", "Difference").to_owned(),
                format!("{}{}", sign(second - first), show(second - first)),
            )];
            (format!("{}{} %", sign(change), show(change)), rows)
        }
    })
}
fn percent_ui(ui: &mut Ui, f: &mut Form, en: bool) {
    let mut question = f.mode.parse().unwrap_or(0);
    let names = [
        tr(en, "Procenta z čísla", "Percent of a number"),
        tr(en, "Podíl v %", "Share in %"),
        tr(en, "Změna v %", "Change in %"),
    ];
    pieces::modes(ui, "percent", &mut question, &names);
    f.mode = question.to_string();
    // Two numbers and the words around them fit in one line of a narrow window too.
    let width = if compact(ui) { 74. } else { ((ui.available_width() - 165.) / 2.).clamp(74., 130.) };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = if compact(ui) { 7. } else { 12. };
        let (before, between, after) = match question {
            0 => ("", tr(en, "% z", "% of"), "= ?"),
            1 => ("", tr(en, "z", "of"), "= ? %"),
            _ => (tr(en, "Z", "From"), tr(en, "na", "to"), "= ? %"),
        };
        if !before.is_empty() {
            pieces::words(ui, before);
        }
        let first = pieces::number_in_sentence(ui, &mut f.input, width);
        pieces::words(ui, between);
        pieces::number_in_sentence(ui, &mut f.second, width);
        pieces::words(ui, after);
        if !f.started {
            f.started = true;
            first.request_focus();
        }
    });
    ui.add_space(if compact(ui) { 2. } else { 8. });
    let values = number(&f.input, en).zip(number(&f.second, en));
    match values.and_then(|(a, b)| percent(question, a, b, en)) {
        Some((answer, rows)) => {
            pieces::big_value(ui, en, tr(en, "Výsledek", "Result"), &answer);
            let rows: Vec<_> = rows.iter().map(|(name, value)| (name.as_str(), value.clone())).collect();
            pieces::value_rows(ui, en, &rows);
        }
        None if f.input.trim().is_empty() || f.second.trim().is_empty() => {
            controls::hint(ui, tr(en, "Zadej obě čísla.", "Enter both numbers."));
        }
        None if values.is_some() && question == 0 => wrong(ui, tr(en, "Výsledek je moc velký.", "The result is too large.")),
        None if values.is_some() => wrong(ui, tr(en, "S nulou to nejde spočítat.", "This cannot be calculated with zero.")),
        None => wrong(ui, tr(en, "Zadej jen čísla.", "Enter numbers only.")),
    }
}
fn wrong(ui: &mut Ui, text: &str) {
    ui.colored_label(RED, text);
}
const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
/// A data size in every unit, then as Windows shows it, which counts in steps of 1024.
fn sizes(n: f64, unit: usize, en: bool) -> Vec<(&'static str, String)> {
    let bytes = n * 1000_f64.powi(unit as i32);
    let names = [
        tr(en, "Bajty", "Bytes"),
        tr(en, "Kilobajty", "Kilobytes"),
        tr(en, "Megabajty", "Megabytes"),
        tr(en, "Gigabajty", "Gigabytes"),
        tr(en, "Terabajty", "Terabytes"),
    ];
    let mut rows: Vec<_> = (0..5)
        .map(|i| (names[i], format!("{} {}", pretty(bytes / 1000_f64.powi(i as i32), en), UNITS[i])))
        .collect();
    let step = (1..5).rev().find(|i| bytes >= 1024_f64.powi(*i)).unwrap_or(0);
    let shown = (bytes / 1024_f64.powi(step) * 100.).round() / 100.;
    rows.push((tr(en, "Ve Windows", "In Windows"), format!("{} {}", pretty(shown, en), UNITS[step as usize])));
    rows
}
fn units_ui(ui: &mut Ui, f: &mut Form, en: bool) {
    let small = compact(ui);
    let mut unit = f.mode.parse().unwrap_or(3);
    let focus = !f.started;
    f.started = true;
    let (size, tabs) = if small { (110., 30.) } else { (220., 40.) };
    ui.horizontal(|ui| {
        let field = pieces::line_field(ui, &mut f.input, tr(en, "Velikost", "Size"), size);
        if focus {
            field.request_focus();
        }
        ui.allocate_ui(vec2(ui.available_width(), tabs), |ui| controls::tabs(ui, "unit", &mut unit, &UNITS));
    });
    f.mode = unit.to_string();
    match number(&f.input, en).filter(|n| *n >= 0.) {
        Some(n) => {
            pieces::value_rows(ui, en, &sizes(n, unit, en));
            controls::hint(ui, tr(
                en,
                "Výrobci disků počítají po 1000, Windows po 1024. Proto disk ve Windows vypadá menší.",
                "Drive makers count in steps of 1000, Windows in steps of 1024. That is why a drive looks smaller in Windows.",
            ));
        }
        None if f.input.trim().is_empty() => {}
        None => wrong(ui, tr(en, "Zkontroluj číselnou hodnotu.", "Check the number.")),
    }
}
/// Hue in degrees, saturation and lightness in percent.
fn hsl(color: [u8; 3]) -> [u32; 3] {
    let [r, g, b] = color.map(|c| f64::from(c) / 255.);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (light, range) = ((max + min) / 2., max - min);
    if range == 0. {
        return [0, 0, (light * 100.).round() as _];
    }
    let hue = if max == r {
        ((g - b) / range).rem_euclid(6.)
    } else if max == g {
        (b - r) / range + 2.
    } else {
        (r - g) / range + 4.
    };
    let saturation = range / (1. - (2. * light - 1.).abs());
    [(hue * 60.).round() as u32 % 360, (saturation * 100.).round() as _, (light * 100.).round() as _]
}
fn color_ui(ui: &mut Ui, f: &mut Form, en: bool) {
    let small = compact(ui);
    let mut color = rgb(&f.input);
    let before = ui.spacing().interact_size;
    ui.spacing_mut().interact_size = vec2(ui.available_width(), if small { 50. } else { 120. });
    let mut picked = color.unwrap_or_default();
    if popup::color_button(ui, "color", &mut picked) {
        f.input = hex(picked);
        color = Some(picked);
    }
    ui.spacing_mut().interact_size = before;
    let width = ui.available_width();
    pieces::line_field(ui, &mut f.input, "#88CCFF / rgb(136, 204, 255)", width);
    match color {
        Some(color) => {
            let ([r, g, b], [h, s, l]) = (color, hsl(color));
            pieces::value_rows(ui, en, &[
                ("HEX", hex(color)),
                ("RGB", format!("rgb({r}, {g}, {b})")),
                ("HSL", format!("hsl({h}, {s}%, {l}%)")),
            ]);
            controls::hint(ui, tr(en, "Klikni na plochu a vyber barvu.", "Click the area to pick a colour."));
        }
        None => wrong(ui, tr(en, "Zadej HEX nebo RGB.", "Enter HEX or RGB.")),
    }
}
/// Reads Unix time in seconds or milliseconds, or a date in ISO 8601.
fn moment(text: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let text = text.trim();
    if let Ok(n) = text.parse::<i64>() {
        let millis = if text.trim_start_matches('-').len() > 10 { n } else { n * 1000 };
        chrono::DateTime::from_timestamp_millis(millis)
    } else {
        Some(chrono::DateTime::parse_from_rfc3339(text).ok()?.to_utc())
    }
}
fn epoch_ui(ui: &mut Ui, f: &mut Form, en: bool) {
    let small = compact(ui);
    ui.horizontal(|ui| {
        let now = if small { 64. } else { 100. };
        let width = ui.available_width() - now - ui.spacing().item_spacing.x;
        let hint = tr(en, "Unixový čas nebo ISO 8601", "Unix timestamp or ISO 8601");
        pieces::line_field(ui, &mut f.input, hint, width);
        let at = ui.allocate_space(vec2(now, if small { 31. } else { 42. })).1;
        if choice(ui, at, tr(en, "Teď", "Now"), false).clicked() {
            f.input = chrono::Utc::now().timestamp().to_string();
        }
    });
    match moment(&f.input) {
        Some(time) => pieces::value_rows(ui, en, &[
            (tr(en, "Tvůj čas", "Your time"), time.with_timezone(&chrono::Local).format("%d.%m.%Y %T").to_string()),
            ("UTC", time.format("%d.%m.%Y %T").to_string()),
            (tr(en, "Unixový čas", "Unix time"), time.timestamp().to_string()),
            ("ISO 8601", time.to_rfc3339()),
        ]),
        None if f.input.trim().is_empty() => {}
        None => wrong(ui, tr(en, "Zkontroluj vstup.", "Check the input.")),
    }
}
/// A scrolling text field that fills `height`.
fn text_area(ui: &mut Ui, key: &str, text: &mut dyn TextBuffer, hint: &str, height: f32) -> Response {
    let line = ui.text_style_height(&TextStyle::Body);
    let rows = ((height - 16.) / line).floor().max(2.) as usize;
    ScrollArea::vertical()
        .id_salt(key)
        .max_height(height)
        .show(ui, |ui| {
            ui.add(
                TextEdit::multiline(text)
                    .hint_text(hint)
                    .margin(Margin::symmetric(10, 8))
                    .desired_rows(rows)
                    .desired_width(f32::INFINITY),
            )
        })
        .inner
}
/// The pane for the user's text.
fn input_pane(ui: &mut Ui, f: &mut Form, title: &str, hint: &str, height: f32, en: bool) {
    if pieces::pane_head(ui, title, tr(en, "Vymazat", "Clear"), !f.input.is_empty()) {
        f.input.clear();
    }
    let field = text_area(ui, "input-scroll", &mut f.input, hint, height);
    if !f.started {
        f.started = true;
        field.request_focus();
    }
}
fn count_ui(ui: &mut Ui, f: &mut Form, en: bool) {
    let small = compact(ui);
    let text = &f.input;
    let lines = if text.is_empty() { 0 } else { 1 + text.matches('\n').count() };
    pieces::tiles(ui, &[
        (tr(en, "Slova", "Words"), text.split_whitespace().count().to_string()),
        (tr(en, "Znaky", "Characters"), text.chars().count().to_string()),
        (tr(en, "Bez mezer", "Without spaces"), text.chars().filter(|c| !c.is_whitespace()).count().to_string()),
        (tr(en, "Řádky", "Lines"), lines.to_string()),
    ]);
    input_pane(ui, f, tr(en, "Tvůj text", "Your text"), tr(en, "Sem vlož text…", "Paste text here…"), if small { 110. } else { 260. }, en);
}
fn hash_ui(ui: &mut Ui, f: &mut Form, en: bool) {
    let small = compact(ui);
    input_pane(ui, f, tr(en, "Tvůj text", "Your text"), tr(en, "Sem vlož text…", "Paste text here…"), if small { 66. } else { 150. }, en);
    if !f.input.is_empty() {
        let all = ["SHA-256", "SHA-512", "SHA-1", "MD5"];
        let rows: Vec<_> = all.iter().map(|kind| (*kind, quant::workshop::hash(&f.input, kind))).collect();
        pieces::value_rows(ui, en, &rows);
    }
}
/// Text on one side, the changed text on the other. Small windows have them below each other.
fn text_ui(ui: &mut Ui, id: &str, f: &mut Form, en: bool) {
    let small = compact(ui);
    let options: &[(&str, &str)] = match id {
        "case" => &[
            ("ABC", tr(en, "VELKÁ PÍSMENA", "UPPER CASE")),
            ("abc", tr(en, "malá písmena", "lower case")),
            ("Abc", tr(en, "Každé Slovo", "Each Word")),
        ],
        "json" => &[
            ("Pretty", tr(en, "Čitelně", "Easy to read")),
            ("Minify", tr(en, "Co nejkratší", "As short as possible")),
        ],
        "lines" => &[
            ("Unique", tr(en, "Bez duplicit", "No duplicates")),
            ("Trim", tr(en, "Bez prázdných řádků", "No empty lines")),
            ("Sort", tr(en, "Seřadit A–Z", "Sort A–Z")),
        ],
        _ => &[
            ("Encode", tr(en, "Zakódovat", "Encode")),
            ("Decode", tr(en, "Dekódovat", "Decode")),
        ],
    };
    let mut selected = options.iter().position(|(key, _)| *key == f.mode).unwrap_or(0);
    let names: Vec<_> = options.iter().map(|(_, name)| *name).collect();
    pieces::modes(ui, id, &mut selected, &names);
    f.mode = options[selected].0.into();
    let hint = if id == "json" {
        tr(en, "Vlož JSON…", "Paste JSON…")
    } else {
        tr(en, "Sem vlož text…", "Paste text here…")
    };
    let height = if small { 66. } else { (ui.available_height() - 62.).clamp(180., 360.) };
    let result = (!f.input.trim().is_empty()).then(|| transform(id, &f.input, &f.mode, 0., en));
    let output = |ui: &mut Ui| {
        let copied = ui.id().with("output");
        let text = result.clone().flatten().unwrap_or_default();
        let just = pieces::was_copied(ui, copied);
        let label = if just { tr(en, "Zkopírováno", "Copied") } else { tr(en, "Kopírovat", "Copy") };
        if pieces::pane_head(ui, tr(en, "Výsledek", "Result"), label, !text.is_empty()) {
            pieces::copy(ui, copied, &text);
        }
        let hint = match (&result, id) {
            (Some(None), "json") => tr(en, "Neplatný JSON. Zkontroluj uvozovky a čárky.", "Invalid JSON. Check quotes and commas."),
            (Some(None), _) => tr(en, "Tento text nejde dekódovat.", "This text cannot be decoded."),
            _ => tr(en, "Výsledek se ukáže tady.", "The result appears here."),
        };
        text_area(ui, "output-scroll", &mut text.as_str(), hint, height);
    };
    if small {
        input_pane(ui, f, tr(en, "Tvůj text", "Your text"), hint, height, en);
        output(ui);
    } else {
        ui.columns(2, |sides| {
            input_pane(&mut sides[0], f, tr(en, "Tvůj text", "Your text"), hint, height, en);
            output(&mut sides[1]);
        });
    }
}
/// Copy as the main action and another result next to it. True for another one.
fn copy_or_again(ui: &mut Ui, text: &str, again: &str, en: bool) -> bool {
    let id = ui.id().with("generated");
    let just = pieces::was_copied(ui, id);
    ui.columns(2, |sides| {
        let label = if just { tr(en, "Zkopírováno", "Copied") } else { tr(en, "Kopírovat", "Copy") };
        if primary(&mut sides[0], label) {
            pieces::copy(&sides[0], id, text);
        }
        action_cell(&mut sides[1], again, false)
    })
}
/// Random results in their own panel, in letters that are easy to tell apart.
fn generated(ui: &mut Ui, text: &str, size: f32, height: f32) {
    Frame::new().fill(FIELD).corner_radius(12).inner_margin(Margin::symmetric(16, 12)).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ScrollArea::vertical().id_salt("generated").max_height(height).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.add(Label::new(RichText::new(text).monospace().size(size)).wrap().selectable(true));
        });
    });
}
/// How hard a random password is to guess, from the number of possible ones.
fn strength(length: f64, symbols: bool, en: bool) -> (&'static str, Color32) {
    let bits = length * if symbols { 70_f64 } else { 56. }.log2();
    if bits < 60. {
        (tr(en, "Slabé. Raději delší.", "Weak. Better make it longer."), RED)
    } else if bits < 90. {
        (tr(en, "Silné", "Strong"), green())
    } else {
        (tr(en, "Velmi silné", "Very strong"), green())
    }
}
fn password_ui(ui: &mut Ui, f: &mut Form, en: bool) {
    let small = compact(ui);
    let mut length = if f.started { f.n as i32 } else { 20 };
    let mut symbols = f.mode != "ABC123";
    let make = |f: &mut Form| f.output = transform("password", "", &f.mode, f.n, en).unwrap_or_default();
    if !f.started {
        (f.started, f.n) = (true, f64::from(length));
        make(f);
    }
    generated(ui, &f.output, if small { 15. } else { 22. }, if small { 60. } else { 120. });
    let (text, color) = strength(f.n, symbols, en);
    ui.label(RichText::new(text).font(font(if small { 12. } else { 13.5 }, true)).color(color));
    controls::number(ui, tr(en, "Délka", "Length"), &mut length, 8, 64);
    controls::switch(ui, &mut symbols, tr(en, "Použít symboly, například ! @ #", "Use symbols such as ! @ #"));
    let mode = if symbols { "" } else { "ABC123" };
    if f.n != f64::from(length) || f.mode != mode {
        (f.n, f.mode) = (f64::from(length), mode.into());
        make(f);
    }
    ui.add_space(6.);
    if copy_or_again(ui, &f.output, tr(en, "Nové heslo", "New password"), en) {
        make(f);
    }
}
fn uuid_ui(ui: &mut Ui, f: &mut Form, en: bool) {
    let small = compact(ui);
    let mut count = if f.started { f.n as i32 } else { 1 };
    let fresh = !f.started;
    f.started = true;
    if !fresh {
        generated(ui, &f.output, if small { 12.5 } else { 16. }, if small { 70. } else { 220. });
    }
    controls::number(ui, tr(en, "Počet", "Count"), &mut count, 1, 100);
    ui.add_space(6.);
    let again = copy_or_again(ui, &f.output, tr(en, "Nové", "New ones"), en);
    if fresh || again || f.n != f64::from(count) {
        f.n = f64::from(count);
        f.output = transform("uuid", "", "", f.n, en).unwrap_or_default();
        ui.ctx().request_repaint();
    }
}
fn draw_ui(ui: &mut Ui, f: &mut Form, en: bool) {
    let small = compact(ui);
    if !f.output.is_empty() {
        let winners = f.output.replace('\n', "  ·  ");
        pieces::big_value(ui, en, tr(en, "Vylosováno", "Picked"), &winners);
    }
    let choices = f.input.lines().filter(|line| !line.trim().is_empty()).count();
    let before = f.input.clone();
    let hint = tr(en, "Každou možnost dej na nový řádek", "Enter one choice per line");
    input_pane(ui, f, tr(en, "Možnosti", "Choices"), hint, if small { 66. } else { 190. }, en);
    if before != f.input {
        f.output.clear();
    }
    let mut count = f.n.max(1.) as i32;
    if choices > 2 {
        let most = choices.min(100) as i32;
        count = count.min(most);
        controls::number(ui, tr(en, "Kolik vybrat", "How many to pick"), &mut count, 1, most);
    } else {
        count = 1;
    }
    f.n = f64::from(count);
    let note = match choices {
        0 | 1 => tr(en, "Napiš aspoň dvě možnosti.", "Write at least two choices.").to_owned(),
        n => format!("{n} {}", tr(en, if n < 5 { "možnosti" } else { "možností" }, "choices")),
    };
    if pieces::finish(ui, &note, tr(en, "Vylosovat", "Pick"), choices > 1) {
        f.output = transform("draw", &f.input, "", f.n, en).unwrap_or_default();
    }
}
/// Example values, so a page shows what it does before anything is typed.
fn prepare(id: &str, f: &mut Form) {
    if f.started || !f.input.is_empty() {
        return;
    }
    f.input = match id {
        "epoch" => chrono::Utc::now().timestamp().to_string(),
        "percent" => "15".into(),
        "color" => "#88CCFF".into(),
        "units" => "500".into(),
        _ => return,
    };
    f.second = "200".into();
}
pub fn ui(ui: &mut Ui, id: &str, f: &mut Form, en: bool) {
    prepare(id, f);
    match id {
        "percent" => percent_ui(ui, f, en),
        "units" => units_ui(ui, f, en),
        "color" => color_ui(ui, f, en),
        "epoch" => epoch_ui(ui, f, en),
        "count" => count_ui(ui, f, en),
        "hash" => hash_ui(ui, f, en),
        "password" => password_ui(ui, f, en),
        "uuid" => uuid_ui(ui, f, en),
        "draw" => draw_ui(ui, f, en),
        _ => text_ui(ui, id, f, en),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn percent_answers_three_questions() {
        let (answer, rows) = percent(0, 15., 200., true).unwrap();
        assert_eq!((answer.as_str(), rows[0].1.as_str(), rows[1].1.as_str()), ("30", "230", "170"));
        assert_eq!(rows[0].0, "200 + 15 %");
        assert_eq!(percent(1, 30., 200., true).unwrap().0, "15 %");
        assert_eq!(percent(2, 200., 230., true).unwrap().0, "+15 %");
        assert_eq!(percent(2, 200., 150., false).unwrap().0, "−25 %");
        // From a debt of 100 to 50 is an increase.
        assert_eq!(percent(2, -100., 50., true).unwrap().0, "+150 %");
        assert!(percent(1, 5., 0., true).is_none() && percent(2, 0., 5., true).is_none());
        assert_eq!(percent(0, 0.1, 3., true).unwrap().0, "0.003");
    }
    #[test]
    fn numbers_are_written_for_people() {
        assert_eq!(pretty(1234567.5, true), "1,234,567.5");
        assert_eq!(pretty(-1234567.5, false), "−1\u{a0}234\u{a0}567,5");
        assert_eq!((pretty(999., true), pretty(0., true)), ("999".into(), "0".into()));
        assert_eq!(number(" 1 234,5 ", false), Some(1234.5));
        assert!(number("x", false).is_none() && number("inf", false).is_none() && number("", false).is_none());
    }
    #[test]
    fn sizes_have_every_unit_and_the_one_of_windows() {
        let values: Vec<_> = sizes(4.1, 3, true).into_iter().map(|(_, value)| value).collect();
        assert_eq!(values, ["4,100,000,000 B", "4,100,000 KB", "4,100 MB", "4.1 GB", "0.0041 TB", "3.82 GB"]);
        assert_eq!(sizes(0., 0, true)[5].1, "0 B");
    }
    #[test]
    fn colours_and_moments() {
        assert_eq!(hsl([136, 204, 255]), [206, 100, 77]);
        assert_eq!((hsl([255, 0, 0]), hsl([128, 128, 128])), ([0, 100, 50], [0, 0, 50]));
        assert_eq!(moment("0").unwrap().timestamp(), 0);
        assert_eq!(moment(" 1700000000\n"), moment("1700000000000"));
        assert_eq!(moment("2023-11-14T22:13:20Z"), moment("1700000000"));
        assert!(moment("yesterday").is_none());
    }
    #[test]
    fn numbers_read_the_way_they_are_written() {
        // What the page shows can be typed or pasted back.
        for n in [1000., 1234567.5, -2.5, -4000., 0.125, 999999.] {
            for en in [false, true] {
                assert_eq!(number(&pretty(n, en), en), Some(n), "{n} {en}");
            }
        }
        // Both marks together: the last one starts the decimals.
        assert_eq!((number("1,000.50", false), number("1.000,50", true)), (Some(1000.5), Some(1000.5)));
        assert_eq!((number("1'000", true), number("1’000,5", false)), (Some(1000.), Some(1000.5)));
        // One comma is a decimal comma, unless English text groups thousands with it.
        assert_eq!((number("1,5", true), number("0,125", true), number("1,000", false)), (Some(1.5), Some(0.125), Some(1.)));
        for text in ["1,00,000.", "1.2.3", "1,2,3", "--1", "1e", "'", "12,34.5", "NaN", "-", ","] {
            assert!(number(text, true).is_none(), "{text}");
        }
        // A result beyond every number is no answer.
        assert!(percent(0, 1e308, 1e308, true).is_none() && percent(0, 50., 1e300, true).is_some());
    }
}
#[test]
fn czech_counts_of_choices_take_the_right_form() {
    let ctx = Context::default();
    theme(&ctx);
    for (input, note) in [("a\nb", "2 možnosti"), ("a\nb\nc\nd", "4 možnosti"), ("a\nb\nc\nd\ne", "5 možností")] {
        let mut f = Form::default();
        (f.input, f.started) = (input.into(), true);
        let out = ctx.run(Default::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| draw_ui(ui, &mut f, false));
        });
        assert!(out.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == note)), "{note}");
    }
}

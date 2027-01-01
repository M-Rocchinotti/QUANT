//! Makes a new PDF from chosen pages of one, turns pages, and joins several PDFs.
use super::{MAX_PAGES, dictionary, open, page_ids, resolve, save, set_pages};
use crate::engine::{Result, check};
use lopdf::{Dictionary, Document, Object, ObjectId, decode_text_string, text_string};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

/// All input files of one merge together.
const MAX_MERGE: u64 = 1024 * 1024 * 1024;

/// Pages written as "3, 1, 5-7, 10-8", as ranges in the written order.
pub fn page_ranges(text: &str, count: u32) -> Option<Vec<(u32, u32)>> {
    let page = |s: &str| s.trim().parse().ok().filter(|n| (1..=count).contains(n));
    text.split(',')
        .map(|part| {
            let (from, to) = part.split_once('-').unwrap_or((part, part));
            Some((page(from)?, page(to)?))
        })
        .collect()
}

/// Every page of the written ranges. A range may go backwards.
fn listed(text: &str, count: u32) -> Option<Vec<u32>> {
    let mut list = Vec::new();
    for (from, to) in page_ranges(text, count)? {
        if list.len() + from.abs_diff(to) as usize >= MAX_PAGES {
            return None;
        }
        if from <= to {
            list.extend(from..=to);
        } else {
            list.extend((to..=from).rev());
        }
    }
    Some(list)
}

/// What to do with the pages of one file.
#[derive(Default)]
pub struct Change {
    /// Leave the written pages out instead of keeping them.
    pub without: bool,
    /// Degrees to the right, added to how the page is already turned.
    pub angle: i64,
    /// The written pages. Empty means all in their order.
    pub order: String,
    /// The pages to turn, by their old numbers. Empty means all.
    pub turn: String,
}

/// Writes the pages of `src` which `change` asks for, in its order, to `dest`.
pub fn rewrite(src: &Path, dest: &Path, change: &Change, cancel: &AtomicBool) -> Result<()> {
    let mut doc = open(src)?;
    let ids = page_ids(&mut doc)?;
    let count = ids.len() as u32;
    let list = |text: &str| {
        if text.trim().is_empty() { Ok(Vec::new()) } else { listed(text, count).ok_or("paper-range") }
    };
    let order = list(&change.order)?;
    let wanted: Vec<u32> = if change.without {
        let left_out: HashSet<u32> = order.into_iter().collect();
        (1..=count).filter(|n| !left_out.contains(n)).collect()
    } else if order.is_empty() {
        (1..=count).collect()
    } else {
        order
    };
    if wanted.is_empty() {
        return Err("paper-range".into());
    }
    let mut turn = list(&change.turn)?;
    if turn.is_empty() {
        turn = (1..=count).collect();
    }
    turn.sort();
    turn.dedup();
    check(cancel)?;
    if change.angle != 0 {
        // One page object may be listed twice in the file, and it is turned once.
        let turned: HashSet<ObjectId> = turn.into_iter().map(|n| ids[n as usize - 1]).collect();
        for id in turned {
            let old = rotation(&doc, doc.get_dictionary(id).map_err(|_| "paper-open")?);
            let new = (old + change.angle).rem_euclid(360);
            doc.get_dictionary_mut(id).map_err(|_| "paper-open")?.set("Rotate", new);
        }
    }
    let mut used = HashSet::new();
    let mut pages = Vec::with_capacity(wanted.len());
    for n in &wanted {
        let mut id = ids[*n as usize - 1];
        // A page which is asked for again needs its own object.
        if !used.insert(id) {
            let copy = doc.get_object(id).map_err(|_| "paper-open")?.clone();
            id = doc.add_object(copy);
        }
        pages.push(id);
    }
    let same_order = wanted.iter().copied().eq(1..=count);
    let removed: Vec<_> = ids.iter().filter(|id| !used.contains(id)).copied().collect();
    let catalog = doc.catalog_mut().map_err(|_| "paper-open")?;
    if !same_order {
        // Numbers of pages which are given by their place in the file.
        catalog.remove(b"PageLabels");
    }
    if !removed.is_empty() {
        // These point all over the file and would keep the removed pages alive.
        for key in [&b"Outlines"[..], b"StructTreeRoot", b"MarkInfo", b"OpenAction"] {
            catalog.remove(key);
        }
        // Links may still lead to a removed page. Nothing is left there, and also
        // nothing of its notes and form fields, which the form would keep alive.
        let kept: HashSet<ObjectId> = pages.iter().flat_map(|id| annotations(&doc, *id)).collect();
        let mut gone: Vec<ObjectId> = removed.iter().flat_map(|id| annotations(&doc, *id)).collect();
        gone.retain(|id| !kept.contains(id));
        for id in removed.into_iter().chain(gone) {
            doc.objects.insert(id, Object::Null);
        }
    }
    set_pages(&mut doc, &pages)?;
    check(cancel)?;
    save(&mut doc, dest, pages.len(), None)
}

/// The notes, links and form fields which lie on a page.
fn annotations(doc: &Document, page: ObjectId) -> Vec<ObjectId> {
    let list = doc.get_dictionary(page).ok().and_then(|p| p.get(b"Annots").ok());
    let list = list.and_then(|o| resolve(doc, o)).and_then(|o| o.as_array().ok());
    list.into_iter().flatten().filter_map(|a| a.as_reference().ok()).collect()
}

/// How far the page is turned already: 0, 90, 180 or 270.
pub(super) fn rotation(doc: &Document, page: &Dictionary) -> i64 {
    let value = page.get(b"Rotate").ok().and_then(|o| resolve(doc, o));
    let degrees = value.and_then(|o| o.as_float().ok()).unwrap_or(0.) as i64;
    degrees.rem_euclid(360) / 90 * 90
}

/// The form fields of the files which are joined.
#[derive(Default)]
struct Form {
    fields: Vec<Object>,
    names: HashSet<String>,
    settings: Dictionary,
}

/// Joins PDFs into one, in the given order. An error says which file it is about.
pub fn merge(
    sources: &[PathBuf],
    dest: &Path,
    cancel: &AtomicBool,
) -> std::result::Result<(), (Option<String>, String)> {
    let all = |e: String| (None, e);
    let size: u64 = sources.iter().filter_map(|p| p.metadata().ok()).map(|m| m.len()).sum();
    if size > MAX_MERGE {
        return Err(all("paper-big".into()));
    }
    let mut joined = Document::with_version("1.7");
    let mut pages = Vec::new();
    let mut form = Form::default();
    let mut info = None;
    for source in sources {
        check(cancel).map_err(all)?;
        let file = |e: String| (source.file_name().map(|n| n.to_string_lossy().into_owned()), e);
        let mut doc = open(source).map_err(file)?;
        let ids = page_ids(&mut doc).map_err(file)?;
        if pages.len() + ids.len() > MAX_PAGES {
            return Err(all("paper-big".into()));
        }
        explicit_links(&mut doc, &ids);
        pages.extend(append(&mut joined, doc, &ids, &mut form, &mut info));
    }
    let mut catalog = Dictionary::new();
    catalog.set("Type", "Catalog");
    if !form.fields.is_empty() {
        form.settings.set("Fields", form.fields);
        catalog.set("AcroForm", joined.add_object(form.settings));
    }
    let root = joined.add_object(catalog);
    joined.trailer.set("Root", root);
    if let Some(info) = info {
        joined.trailer.set("Info", info);
    }
    set_pages(&mut joined, &pages).map_err(all)?;
    check(cancel).map_err(all)?;
    save(&mut joined, dest, pages.len(), None).map_err(all)
}

/// Moves all objects of `doc` into `joined` under new numbers, and returns the new numbers of its pages.
fn append(
    joined: &mut Document,
    mut doc: Document,
    pages: &[ObjectId],
    form: &mut Form,
    info: &mut Option<Object>,
) -> Vec<ObjectId> {
    let mut last = joined.max_id;
    let numbers: HashMap<ObjectId, ObjectId> = doc
        .objects
        .keys()
        .map(|old| {
            last += 1;
            (*old, (last, 0))
        })
        .collect();
    let mut settings = doc.catalog().map(|c| dictionary(&doc, c, b"AcroForm")).unwrap_or_default();
    let fields = settings.get(b"Fields").ok().and_then(|o| resolve(&doc, o));
    let mut fields = fields.and_then(|o| o.as_array().ok()).cloned().unwrap_or_default();
    let resources = dictionary(&doc, &settings, b"DR");
    let mut fonts = dictionary(&doc, &resources, b"Font");
    let mut own_info = doc.trailer.get(b"Info").ok().cloned().unwrap_or(Object::Null);
    for object in doc.objects.values_mut() {
        renumber(object, &numbers);
    }
    for object in fields.iter_mut().chain([&mut own_info]) {
        renumber(object, &numbers);
    }
    for dict in [&mut settings, &mut fonts] {
        for (_, value) in dict.iter_mut() {
            renumber(value, &numbers);
        }
    }
    joined.objects.extend(std::mem::take(&mut doc.objects).into_iter().map(|(old, object)| (numbers[&old], object)));
    joined.max_id = last;
    if info.is_none() && own_info != Object::Null {
        *info = Some(own_info);
    }
    for field in &fields {
        keep_apart(joined, field, &mut form.names);
    }
    if !fields.is_empty() {
        // The first file with a setting wins, fonts of all of them are collected.
        let mut kept = dictionary(joined, &form.settings, b"DR");
        let mut all = dictionary(joined, &kept, b"Font");
        for (name, font) in fonts.iter() {
            if !all.has(name) {
                all.set(name.clone(), font.clone());
            }
        }
        if !all.is_empty() {
            kept.set("Font", all);
            form.settings.set("DR", kept);
        }
        for key in [&b"DA"[..], b"NeedAppearances", b"Q"] {
            if !form.settings.has(key)
                && let Ok(value) = settings.get(key)
            {
                form.settings.set(key, value.clone());
            }
        }
        form.fields.extend(fields);
    }
    pages.iter().map(|id| numbers[id]).collect()
}

/// A reference to an object which is not there becomes empty, or it would point into another file.
fn renumber(object: &mut Object, numbers: &HashMap<ObjectId, ObjectId>) {
    // The reader limits how deep objects are nested.
    match object {
        Object::Reference(id) => match numbers.get(id) {
            Some(new) => *id = *new,
            None => *object = Object::Null,
        },
        Object::Array(list) => list.iter_mut().for_each(|o| renumber(o, numbers)),
        Object::Dictionary(dict) => dict.iter_mut().for_each(|(_, o)| renumber(o, numbers)),
        Object::Stream(stream) => stream.dict.iter_mut().for_each(|(_, o)| renumber(o, numbers)),
        _ => {}
    }
}

/// Fields with the same name share one value, so a later one gets a number added.
fn keep_apart(doc: &mut Document, field: &Object, names: &mut HashSet<String>) {
    let Ok(id) = field.as_reference() else { return };
    let Ok(dict) = doc.get_dictionary_mut(id) else { return };
    let Some(name) = dict.get(b"T").ok().and_then(|t| decode_text_string(t).ok()) else { return };
    let mut unique = name.clone();
    let mut n = 1;
    while !names.insert(unique.clone()) {
        n += 1;
        unique = format!("{name} ({n})");
    }
    if n > 1 {
        dict.set("T", text_string(&unique));
    }
}

/// Links can name their target in a list of the whole file, which a joined file
/// does not keep. They get the target written into them instead.
fn explicit_links(doc: &mut Document, pages: &[ObjectId]) {
    let targets = named_targets(doc);
    if targets.is_empty() {
        return;
    }
    let mut links = Vec::new();
    for page in pages {
        links.extend(annotations(doc, *page));
    }
    let target = |value: &Object| match value {
        Object::Name(name) => targets.get(name).cloned(),
        Object::String(name, _) => targets.get(name).cloned(),
        _ => None,
    };
    for id in links {
        let Ok(link) = doc.get_dictionary(id) else { continue };
        let direct = link.get(b"Dest").ok().and_then(target);
        let mut action = dictionary(doc, link, b"A");
        let jump = action.get(b"D").ok().and_then(target);
        let Ok(link) = doc.get_dictionary_mut(id) else { continue };
        if let Some(to) = direct {
            link.set("Dest", to);
        }
        if let Some(to) = jump {
            action.set("D", to);
            link.set("A", action);
        }
    }
}

/// The named link targets of a file, from both places where it can keep them.
fn named_targets(doc: &Document) -> HashMap<Vec<u8>, Object> {
    let mut found = HashMap::new();
    let Ok(catalog) = doc.catalog() else { return found };
    // A target is the array itself or a dictionary which holds it under D.
    let array = |value: &Object| {
        let value = resolve(doc, value)?;
        let value = match value.as_dict() {
            Ok(dict) => resolve(doc, dict.get(b"D").ok()?)?,
            Err(_) => value,
        };
        value.as_array().ok().map(|a| Object::Array(a.clone()))
    };
    for (name, value) in dictionary(doc, catalog, b"Dests").iter() {
        found.extend(array(value).map(|a| (name.clone(), a)));
    }
    let mut waiting = vec![dictionary(doc, &dictionary(doc, catalog, b"Names"), b"Dests")];
    let mut seen = HashSet::new();
    while let Some(node) = waiting.pop() {
        let list = |key: &[u8]| {
            let value = node.get(key).ok().and_then(|o| resolve(doc, o));
            value.and_then(|o| o.as_array().ok()).map_or(&[][..], Vec::as_slice)
        };
        for pair in list(b"Names").chunks_exact(2) {
            if let Ok(name) = pair[0].as_str() {
                found.extend(array(&pair[1]).map(|a| (name.to_vec(), a)));
            }
        }
        for kid in list(b"Kids") {
            if let Ok(id) = kid.as_reference()
                && seen.insert(id)
                && let Ok(node) = doc.get_dictionary(id)
            {
                waiting.push(node.clone());
            }
        }
    }
    found
}

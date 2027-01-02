//! PDF changes which need no other program: pages, merging, passwords, page numbers and watermarks.
//! PDFs come from anywhere, so the size of a file and the depth of its page tree are limited.
mod lock; // src/pdf/lock.rs: adds and removes passwords
mod pages; // src/pdf/pages.rs: reorders, turns and merges pages
mod stamp; // src/pdf/stamp.rs: writes page numbers and watermarks
#[cfg(test)]
mod tests;

pub use lock::{Secret, lock, unlock};
pub use pages::{Change, merge, page_ranges, rewrite};
pub use stamp::{numbers, watermark};

use crate::engine::{Result, err};
use lopdf::{Dictionary, Document, LoadOptions, Object, ObjectId};
use std::{collections::HashSet, fs, io::Write, path::Path};

const MAX_FILE: u64 = 512 * 1024 * 1024;
const MAX_PAGES: usize = 20_000;
const MAX_DEPTH: usize = 64;
/// The largest size of one packed stream after unpacking.
const MAX_UNPACKED: usize = 64 * 1024 * 1024;
/// A page may take these from the page tree above it.
const INHERITED: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];

/// Refuses an input file which is too large to hold in memory.
fn check_size(path: &Path) -> Result<()> {
    if fs::metadata(path).map_err(err)?.len() > MAX_FILE {
        return Err("paper-big".into());
    }
    Ok(())
}

/// Reads a file. A locked file without its password comes back with its content still locked.
fn load(path: &Path, password: Option<&str>) -> Result<Document> {
    let data = fs::read(path).map_err(err)?;
    let options = LoadOptions {
        password: password.map(str::to_owned),
        max_decompressed_size: Some(MAX_UNPACKED),
        ..Default::default()
    };
    // A damaged file must not take the program down.
    let read = std::panic::catch_unwind(|| Document::load_mem_with_options(&data, options));
    let mut doc = match read {
        Ok(Ok(doc)) => doc,
        Ok(Err(lopdf::Error::InvalidPassword)) => return Err("paper-password".into()),
        _ => return Err("paper-open".into()),
    };
    // New objects are numbered after the last one, which a file may claim to be huge.
    doc.max_id = doc.objects.keys().next_back().map_or(0, |id| id.0);
    if doc.max_id > u32::MAX / 2 {
        return Err("paper-open".into());
    }
    Ok(doc)
}

/// Whether the file has a password or restrictions of any kind.
fn locked(doc: &Document) -> bool {
    doc.trailer.has(b"Encrypt") || doc.was_encrypted()
}

/// A file without a password, ready to be changed.
fn open(path: &Path) -> Result<Document> {
    check_size(path)?;
    let doc = load(path, None)?;
    if locked(&doc) {
        return Err("paper-locked".into());
    }
    Ok(doc)
}

/// The object itself, also when it is written as a reference.
fn resolve<'a>(doc: &'a Document, object: &'a Object) -> Option<&'a Object> {
    doc.dereference(object).ok().map(|(_, object)| object)
}

/// The dictionary under `key`, copied, or an empty one.
fn dictionary(doc: &Document, parent: &Dictionary, key: &[u8]) -> Dictionary {
    let found = parent.get(key).ok().and_then(|o| resolve(doc, o));
    found.and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default()
}

/// The pages in their order. Each one gets what it inherits from the page tree,
/// so it stays the same when it moves.
fn page_ids(doc: &mut Document) -> Result<Vec<ObjectId>> {
    let root = doc.catalog().and_then(|c| c.get(b"Pages")).and_then(Object::as_reference);
    let mut waiting = vec![(root.map_err(|_| "paper-open")?, Dictionary::new(), 0)];
    let mut seen = HashSet::new();
    let mut pages = Vec::new();
    while let Some((id, mut inherited, depth)) = waiting.pop() {
        let node = doc.get_dictionary(id).map_err(|_| "paper-open")?;
        let kids = node.get(b"Kids").ok().and_then(|o| resolve(doc, o)).and_then(|o| o.as_array().ok());
        let Some(kids) = kids.filter(|_| !node.has_type(b"Page")) else {
            let page = doc.get_dictionary_mut(id).map_err(|_| "paper-open")?;
            for (key, value) in inherited.iter() {
                if !page.has(key) {
                    page.set(key.clone(), value.clone());
                }
            }
            pages.push(id);
            if pages.len() > MAX_PAGES {
                return Err("paper-big".into());
            }
            continue;
        };
        // A node seen before means a loop in the tree.
        if depth >= MAX_DEPTH || !seen.insert(id) || kids.len() > MAX_PAGES || waiting.len() > MAX_PAGES {
            return Err("paper-open".into());
        }
        let kids: Vec<ObjectId> = kids.iter().map(Object::as_reference).collect::<lopdf::Result<_>>().map_err(|_| "paper-open")?;
        let own: Vec<_> = INHERITED.iter().filter_map(|key| Some((*key, node.get(key).ok()?.clone()))).collect();
        for (key, mut value) in own {
            // Shared by reference, so the pages do not each get a copy.
            if matches!(value, Object::Dictionary(_)) {
                value = Object::Reference(doc.add_object(value));
            }
            inherited.set(key, value);
        }
        waiting.extend(kids.into_iter().rev().map(|kid| (kid, inherited.clone(), depth + 1)));
    }
    if pages.is_empty() {
        return Err("paper-empty".into());
    }
    Ok(pages)
}

/// Replaces the page tree with one flat list of `pages`.
fn set_pages(doc: &mut Document, pages: &[ObjectId]) -> Result<()> {
    let root = doc.new_object_id();
    for id in pages {
        doc.get_dictionary_mut(*id).map_err(|_| "paper-open")?.set("Parent", root);
    }
    let mut tree = Dictionary::new();
    tree.set("Type", "Pages");
    tree.set("Count", pages.len() as i64);
    tree.set("Kids", pages.iter().map(|id| Object::Reference(*id)).collect::<Vec<_>>());
    doc.objects.insert(root, tree.into());
    doc.catalog_mut().map_err(|_| "paper-open")?.set("Pages", root);
    Ok(())
}

/// Writes the file without unused objects and reads it back: all `pages` have to be there.
fn save(doc: &mut Document, dest: &Path, pages: usize, password: Option<&str>) -> Result<()> {
    // Only these entries of the old trailer belong to the new file.
    let mut trailer = Dictionary::new();
    for key in [&b"Root"[..], b"Info", b"ID", b"Encrypt"] {
        if let Ok(value) = doc.trailer.get(key) {
            trailer.set(key, value.clone());
        }
    }
    doc.trailer = trailer;
    doc.prune_objects();
    let mut file = std::io::BufWriter::new(fs::File::create(dest).map_err(err)?);
    doc.save_modern(&mut file).map_err(err)?;
    file.flush().map_err(err)?;
    drop(file);
    let mut made = load(dest, password)?;
    if page_ids(&mut made)?.len() != pages {
        return Err("paper-open".into());
    }
    Ok(())
}

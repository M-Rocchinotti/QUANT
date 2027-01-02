//! Settings files: read what still reads, never replace what could not be read.
use crate::engine::{Result, err};
use serde::Serialize;
use serde_json::Value as V;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, atomic::Ordering::SeqCst},
    time::Duration,
};

/// Writes `name`.json whole, unless reading that file failed before.
pub fn write_to(d: &Path, name: &str, value: &impl Serialize) -> Result<()> {
    let target = d.join(format!("{name}.json"));
    if let Some((_, why)) = UNREAD.lock().unwrap().iter().find(|(path, _)| *path == target) {
        return Err(format!("{}: {why}", target.display()));
    }
    fs::create_dir_all(d).map_err(err)?;
    let data = serde_json::to_vec_pretty(value).map_err(err)?;
    // A name of its own, so two savers never write into one file.
    static SAVES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let tmp = d.join(format!("{name}.{}-{}.new", std::process::id(), SAVES.fetch_add(1, SeqCst)));
    let save = || {
        let mut file = fs::File::create(&tmp)?;
        std::io::Write::write_all(&mut file, &data)?;
        // Without this a power cut can leave an empty file under the final name.
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, &target)
    };
    save().map_err(|e| {
        let _ = fs::remove_file(&tmp);
        err(e)
    })
}
/// Settings files that are there but could not be read, with the reason. The app runs
/// with the defaults then, and saving them would replace what the user had.
static UNREAD: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());
/// A backup or an antivirus program may hold a file for a moment.
fn read_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    for _ in 0..10 {
        match fs::read(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(50)),
            result => return result,
        }
    }
    fs::read(path)
}
/// A damaged file keeps everything that still reads, and a copy of it stays
/// beside it, because the next change overwrites the file.
pub fn read_file<T: serde::de::DeserializeOwned + Serialize + Default>(path: &Path) -> T {
    let bytes = read_bytes(path);
    let mut unread = UNREAD.lock().unwrap();
    unread.retain(|(known, _)| known != path);
    let bytes = match bytes {
        Ok(bytes) => bytes,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                unread.push((path.to_owned(), err(e)));
            }
            return T::default();
        }
    };
    drop(unread);
    // Notepad and PowerShell put a byte order mark in front of the text.
    let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    if let Ok(value) = serde_json::from_slice(text) {
        return value;
    }
    let _ = fs::copy(path, path.with_extension("broken.json"));
    let Ok(mut good) = serde_json::to_value(T::default()) else {
        return T::default();
    };
    if let Ok(file) = serde_json::from_slice::<V>(text) {
        salvage(&mut good, "", file, &|v| T::deserialize(v).is_ok());
    }
    serde_json::from_value(good).unwrap_or_default()
}
/// Moves one value of the file into `good` if the whole still reads with it.
/// Objects and lists that do not are taken apart.
fn salvage(good: &mut V, at: &str, value: V, reads: &dyn Fn(&V) -> bool) {
    let Some(slot) = good.pointer_mut(at) else {
        return;
    };
    let old = std::mem::replace(slot, value.clone());
    if reads(good) {
        return;
    }
    let Some(slot) = good.pointer_mut(at) else {
        return;
    };
    *slot = old;
    let child = |key: &str| format!("{at}/{}", key.replace('~', "~0").replace('/', "~1"));
    match value {
        V::Object(map) => {
            for (key, value) in map {
                if let Some(V::Object(slot)) = good.pointer_mut(at) {
                    let added = !slot.contains_key(&key);
                    if added {
                        slot.insert(key.clone(), V::Null);
                    }
                    salvage(good, &child(&key), value, reads);
                    // A new map entry that did not read leaves no empty one.
                    if added
                        && let Some(V::Object(slot)) = good.pointer_mut(at)
                        && slot.get(&key) == Some(&V::Null)
                    {
                        slot.remove(&key);
                    }
                }
            }
        }
        V::Array(list) => {
            let Some(V::Array(slot)) = good.pointer_mut(at) else {
                return;
            };
            let defaults = std::mem::take(slot);
            if reads(good) {
                // A list of any length: keep the entries that read.
                for value in list {
                    let Some(V::Array(slot)) = good.pointer_mut(at) else {
                        return;
                    };
                    slot.push(value);
                    if !reads(good)
                        && let Some(V::Array(slot)) = good.pointer_mut(at)
                    {
                        slot.pop();
                    }
                }
            } else if let Some(V::Array(slot)) = good.pointer_mut(at) {
                // A fixed number of entries: replace them one by one.
                *slot = defaults;
                for (i, value) in list.into_iter().enumerate() {
                    salvage(good, &child(&i.to_string()), value, reads);
                }
            }
        }
        _ => {}
    }
}

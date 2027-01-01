//! Adds a password to a PDF (AES-256) and removes it again for someone who knows it.
use super::{check_size, load, locked, open, page_ids, save};
use crate::engine::{Result, check, err};
use lopdf::{
    Document, EncryptionState, EncryptionVersion, Object, Permissions, StringFormat,
    encryption::crypt_filters::{Aes256CryptFilter, CryptFilter},
};
use rand::{RngCore, rngs::OsRng};
use std::{collections::BTreeMap, path::Path, sync::Arc, sync::atomic::AtomicBool};

/// A password. It cannot be printed and is wiped from memory when it is dropped.
pub struct Secret(String);
impl Secret {
    pub fn new(text: String) -> Self {
        Self(text)
    }
}
impl Drop for Secret {
    fn drop(&mut self) {
        // SAFETY: zeros are valid UTF-8.
        unsafe { self.0.as_bytes_mut() }.fill(0);
        std::hint::black_box(&self.0);
    }
}

/// Writes a copy of `src` which only opens with the password.
pub fn lock(src: &Path, dest: &Path, password: &Secret, cancel: &AtomicBool) -> Result<()> {
    let mut doc = match open(src) {
        Err(e) if e == "paper-locked" => return Err("paper-haspassword".into()),
        other => other?,
    };
    let pages = page_ids(&mut doc)?.len();
    check(cancel)?;
    // Some readers ask for an identifier of a locked file.
    if !doc.trailer.has(b"ID") {
        let mut id = [0; 16];
        OsRng.fill_bytes(&mut id);
        let id = Object::String(id.to_vec(), StringFormat::Hexadecimal);
        doc.trailer.set("ID", vec![id.clone(), id]);
    }
    doc.prune_objects();
    let mut key = [0; 32];
    OsRng.fill_bytes(&mut key);
    let filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
    let state = EncryptionState::try_from(EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), filter)]),
        file_encryption_key: &key,
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: &password.0,
        user_password: &password.0,
        permissions: Permissions::all(),
    })
    .map_err(|_| "paper-secret")?;
    key.fill(0);
    doc.encrypt(&state).map_err(err)?;
    check(cancel)?;
    save(&mut doc, dest, pages, Some(&password.0))
}

/// Writes a copy of `src` without its password and restrictions.
pub fn unlock(src: &Path, dest: &Path, password: &Secret, cancel: &AtomicBool) -> Result<()> {
    check_size(src)?;
    let mut doc = load(src, Some(&password.0))?;
    if !locked(&doc) {
        return Err("paper-nopassword".into());
    }
    // Still locked, or opened without any password although one was typed.
    // An empty one opens such a file too, so it does not count as knowing it.
    if password.0.is_empty() || doc.trailer.has(b"Encrypt") || !knows(&mut doc, &password.0) {
        return Err("paper-password".into());
    }
    doc.encryption_state = None;
    let pages = page_ids(&mut doc)?.len();
    check(cancel)?;
    save(&mut doc, dest, pages, None)
}

/// A file with restrictions only opens without a password, and the reader does so by
/// itself. So the typed password is checked once more against the file's lock.
fn knows(doc: &mut Document, password: &str) -> bool {
    let Some(Ok(lock)) = doc.encryption_state.as_ref().map(EncryptionState::encode) else {
        return false;
    };
    let id = doc.add_object(lock);
    doc.trailer.set("Encrypt", id);
    let right = doc.authenticate_password(password).is_ok();
    doc.trailer.remove(b"Encrypt");
    doc.objects.remove(&id);
    right
}

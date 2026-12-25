// SPDX-License-Identifier: GPL-3.0-only
//! Encryption at rest for what can be fetched again (SealedCache.kt, SealedFile.kt): the offline copies
//! (Overview, storage, datasets, protection, sharing), and the background checks' notes. Sealed with AES-256-GCM under
//! the data key from the keyring (no user authentication, so background checks work while locked).
//! Reads accept sealed and ordinary files; writes seal when the keyring works; a sealed file that
//! can't be opened is a cache miss and is deleted.

use std::path::PathBuf;

use crate::data::{keys, prefs};

const MARKER: &[u8] = b"TRUECTRL-REST1\n";

fn path(kind: &str, server_id: &str) -> PathBuf {
    prefs::data_dir().join(kind).join(format!("{}.json", sanitize(server_id)))
}

fn sanitize(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect()
}

/// What [bytes] of a file hold. Err: whether they can go (sealed and it will never open), or have to stay (the
/// keyring can't be asked now, so [key] isn't known).
fn text_of(bytes: Vec<u8>, key: impl FnOnce() -> Result<Option<[u8; 32]>, ()>) -> Result<String, bool> {
    let Some(rest) = bytes.strip_prefix(MARKER) else { return String::from_utf8(bytes).map_err(|_| false) };
    let key = key().map_err(|()| false)?;
    let plain = key.and_then(|k| keys::open(&k, rest)).ok_or(true)?;
    String::from_utf8(plain).map_err(|_| false)
}

/// What to put in the file that holds [old] now. Without a key that is an ordinary text, but None in place of a
/// sealed one.
fn bytes_for(text: &str, key: Option<[u8; 32]>, old: Option<&[u8]>) -> Option<Vec<u8>> {
    match key {
        Some(k) => Some([MARKER, &keys::seal(&k, text.as_bytes())].concat()),
        None if old.is_some_and(|o| o.starts_with(MARKER)) => None,
        None => Some(text.as_bytes().to_vec()),
    }
}

/// The text stored under `kind` (see [KINDS]) for a server, or None.
/// Any thread (the keyring is asked on first use).
pub fn read(kind: &str, server_id: &str) -> Option<String> {
    let p = path(kind, server_id);
    match text_of(std::fs::read(&p).ok()?, || keys::find(keys::DATA, false)) {
        Ok(t) => Some(t),
        Err(gone) => {
            if gone {
                let _ = std::fs::remove_file(&p);
            }
            None
        }
    }
}

/// Stores `text` sealed. Without a keyring it is an ordinary file, but never in place of a sealed one.
pub fn write(kind: &str, server_id: &str, text: &str) {
    let p = path(kind, server_id);
    let Some(bytes) = bytes_for(text, keys::get(keys::DATA, true), std::fs::read(&p).ok().as_deref()) else { return };
    let _ = crate::data::guard::write_private(&p, &bytes);
}

/// Typed helpers.
pub fn read_json<T: serde::de::DeserializeOwned>(kind: &str, server_id: &str) -> Option<T> {
    read(kind, server_id).and_then(|s| serde_json::from_str(&s).ok())
}

pub fn write_json<T: serde::Serialize>(kind: &str, server_id: &str, value: &T) {
    if let Ok(s) = serde_json::to_string(value) {
        write(kind, server_id, &s);
    }
}

/// Every kind kept per server.
pub const KINDS: [&str; 7] = ["overview", "storage", "datasets", "protection", "sharing", "notify", "disk-health"];

pub fn forget_server(server_id: &str) {
    for kind in KINDS {
        let _ = std::fs::remove_file(path(kind, server_id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_keyring_costs_nothing() {
        let k = [7; 32];
        let sealed = bytes_for("old", Some(k), None).unwrap();
        assert!(sealed.starts_with(MARKER));
        // Silent while reading and while saving: the sealed file stays as it is.
        assert_eq!(text_of(sealed.clone(), || Err(())), Err(false));
        assert_eq!(bytes_for("new", None, Some(&sealed)), None);
        // It answers: the old text is there, and the new one is sealed.
        assert_eq!(text_of(sealed.clone(), || Ok(Some(k))), Ok("old".into()));
        let next = bytes_for("new", Some(k), Some(&sealed)).unwrap();
        assert_eq!(text_of(next, || Ok(Some(k))), Ok("new".into()));
        // The first text without a keyring is an ordinary file, sealed with the next save.
        let plain = bytes_for("first", None, None).unwrap();
        assert_eq!(plain, b"first");
        assert_eq!(bytes_for("second", None, Some(&plain)).unwrap(), b"second");
        assert!(bytes_for("third", Some(k), Some(&plain)).unwrap().starts_with(MARKER));
        assert_eq!(text_of(plain, || panic!("no key needed")), Ok("first".into()));
        // Only what will never open goes.
        assert_eq!(text_of(sealed.clone(), || Ok(None)), Err(true));
        assert_eq!(text_of(sealed, || Ok(Some([8; 32]))), Err(true));
    }
}

// SPDX-License-Identifier: GPL-3.0-only
//! Encryption at rest for what can be fetched again (SealedCache.kt, SealedFile.kt): the offline copies
//! (Overview, storage, datasets, protection, sharing), and the background checks' notes. Sealed with AES-256-GCM under
//! the data key from the keyring (no user authentication, so background checks work while locked).
//! Reads accept sealed and ordinary files; writes always seal, and wait for the keyring when it doesn't answer; a
//! sealed file that will never open is a cache miss and is deleted.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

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

/// What to put in the file: [text] sealed, or nothing without a key. It can all be fetched or made again, so it's
/// never an ordinary file. (One from an earlier version is still read, until the next save seals it.)
fn bytes_for(text: &str, key: Option<[u8; 32]>) -> Option<Vec<u8>> {
    Some([MARKER, &keys::seal(&key?, text.as_bytes())].concat())
}

/// The text stored under `kind` (see [KINDS]) for a server, or None.
/// Any thread (the keyring is asked on first use).
fn read(kind: &str, server_id: &str) -> Option<String> {
    debug_assert!(!NOTE_KINDS.contains(&kind), "{kind}: note()");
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

/// Stores `text` sealed. Without the keyring nothing is written.
fn write(kind: &str, server_id: &str, text: &str) {
    debug_assert!(!NOTE_KINDS.contains(&kind), "{kind}: keep_note()");
    let Some(bytes) = bytes_for(text, keys::get(keys::DATA, true)) else { return };
    let _ = crate::data::guard::write_private(&path(kind, server_id), &bytes);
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

/// The kinds that only go through [note] and [keep_note].
const NOTE_KINDS: [&str; 2] = ["notify", "disk-health"];

/// Every kind kept per server.
pub const KINDS: [&str; 7] = ["overview", "storage", "datasets", "protection", "sharing", "notify", "disk-health"];

// ---------------------------------------------------------------- the background checks' notes

/// What a check already told ("notify", "disk-health"), by kind and server: the last text, and whether it's on the
/// disk. Without it the same alert would come again at every check while the keyring is silent.
#[derive(Default)]
pub struct Notes(Mutex<BTreeMap<(&'static str, String), (String, bool)>>);

static NOTES: Notes = Notes(Mutex::new(BTreeMap::new()));

/// The keyring can't be asked now, so it isn't known what was told already. (That isn't "nothing".)
#[derive(Debug, PartialEq)]
pub struct Unknown;

impl Notes {
    pub fn get(&self, dir: &Path, kind: &'static str, id: &str, key: impl FnOnce() -> Result<Option<[u8; 32]>, ()>) -> Result<Option<String>, Unknown> {
        if let Some((text, _)) = self.0.lock().unwrap().get(&(kind, id.to_string())) {
            return Ok(Some(text.clone()));
        }
        let p = dir.join(kind).join(format!("{}.json", sanitize(id)));
        let bytes = match std::fs::read(&p) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Unknown),
        };
        let sealed = bytes.starts_with(MARKER);
        match text_of(bytes, key) {
            Ok(t) => Ok(Some(t)),
            Err(false) if sealed => Err(Unknown),
            Err(gone) => {
                if gone {
                    let _ = std::fs::remove_file(&p);
                }
                Ok(None)
            }
        }
    }

    pub fn set(&self, kind: &'static str, id: &str, text: String) {
        self.0.lock().unwrap().insert((kind, id.to_string()), (text, false));
    }

    /// Writes what isn't on the disk yet. False: something still isn't.
    pub fn save(&self, dir: &Path, key: Option<[u8; 32]>) -> bool {
        // (Held while writing: forget() can't come in between and have its file written again.)
        let mut all = self.0.lock().unwrap();
        for ((kind, id), (text, saved)) in all.iter_mut().filter(|(_, (_, saved))| !saved) {
            let Some(bytes) = bytes_for(text, key) else { return false };
            *saved = crate::data::guard::write_private(&dir.join(kind).join(format!("{}.json", sanitize(id))), &bytes).is_ok();
        }
        all.values().all(|(_, saved)| *saved)
    }

    pub fn forget(&self, id: &str) {
        self.0.lock().unwrap().retain(|(_, i), _| i != id);
    }
}

/// The note of `kind` about a server; the default when there is none yet. Any thread; may ask the keyring.
pub fn note<T: serde::de::DeserializeOwned + Default>(kind: &'static str, server_id: &str) -> Result<T, Unknown> {
    debug_assert!(NOTE_KINDS.contains(&kind), "{kind}: read_json()");
    let text = NOTES.get(&prefs::data_dir(), kind, server_id, || keys::find(keys::DATA, false))?;
    Ok(text.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
}

/// Keeps the note, on the disk as soon as the keyring answers. Any thread but the main one.
pub fn keep_note<T: serde::Serialize>(kind: &'static str, server_id: &str, value: &T) {
    debug_assert!(NOTE_KINDS.contains(&kind), "{kind}: write_json()");
    static WAITING: AtomicBool = AtomicBool::new(false);
    let Ok(s) = serde_json::to_string(value) else { return };
    NOTES.set(kind, server_id, s);
    let save = || NOTES.save(&prefs::data_dir(), keys::get(keys::DATA, true));
    if save() || WAITING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let mut wait = 20;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(wait));
            if save() {
                break;
            }
            wait = (wait * 2).min(600);
        }
        WAITING.store(false, Ordering::SeqCst);
    });
}

pub fn forget_server(server_id: &str) {
    NOTES.forget(server_id);
    for kind in KINDS {
        let _ = std::fs::remove_file(path(kind, server_id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (The check is only in a build with debug assertions.)
    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "keep_note")]
    fn a_note_is_not_a_copy() {
        write_json("disk-health", "one", &1);
    }

    #[test]
    fn a_silent_keyring_costs_nothing() {
        let k = [7; 32];
        let sealed = bytes_for("old", Some(k)).unwrap();
        assert!(sealed.starts_with(MARKER));
        // Silent while reading and while saving: what is there stays as it is, and nothing is written in the open.
        assert_eq!(text_of(sealed.clone(), || Err(())), Err(false));
        assert_eq!(bytes_for("new", None), None);
        // It answers: the old text is there, and the new one is sealed.
        assert_eq!(text_of(sealed.clone(), || Ok(Some(k))), Ok("old".into()));
        assert_eq!(text_of(bytes_for("new", Some(k)).unwrap(), || Ok(Some(k))), Ok("new".into()));
        // An ordinary file from before is still read.
        assert_eq!(text_of(b"first".to_vec(), || panic!("no key needed")), Ok("first".into()));
        // Only what will never open goes.
        assert_eq!(text_of(sealed.clone(), || Ok(None)), Err(true));
        assert_eq!(text_of(sealed, || Ok(Some([8; 32]))), Err(true));
    }
}

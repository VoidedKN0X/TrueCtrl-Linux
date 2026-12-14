// SPDX-License-Identifier: GPL-3.0-only
//! Keys kept in the keyring (gnome-keyring through org.freedesktop.secrets), the Linux stand-in for
//! the Android Keystore: the credentials key that encrypts saved API keys and passwords
//! (ServerStore.kt's `truectrl_secrets`), the data key for the offline copies and the background
//! checks' notes (DataKeyStore.kt), and the app lock's pepper and fingerprint keys (LockVault.kt).
//! Each is 32 random bytes, made the first time and never replaced.
//!
//! A new key is only made when the keyring answered and has none; when the keyring can't be reached
//! (or is locked), there is no key for now and nothing is overwritten. Look-ups are serialised (the
//! lock is held across the fetch and the creation), so two screens loading at once can never make
//! two different keys.

use std::collections::HashMap;
use std::sync::Mutex;

use aes_gcm::aead::{Aead, KeyInit};
use base64::Engine;
use rand::RngCore;

static CACHE: Mutex<Option<HashMap<&'static str, [u8; 32]>>> = Mutex::new(None);
/// One look-up (and at most one new key) at a time, held across fetch and create.
static GETTING: Mutex<()> = Mutex::new(());

pub const CREDENTIALS: &str = "credentials-key";
pub const DATA: &str = "data-key";
pub const LOCK_PEPPER: &str = "lock-pepper";
pub const LOCK_BIOMETRIC: &str = "lock-biometric";

fn attrs(kind: &str) -> HashMap<&str, &str> {
    HashMap::from([("application", crate::app_id()), ("kind", kind)])
}

fn label(kind: &str) -> String {
    format!("TrueCtrl {kind}")
}

async fn keyring() -> Option<oo7::Keyring> {
    let kr = oo7::Keyring::new().await.ok()?;
    let _ = kr.unlock().await;
    Some(kr)
}

/// Runs `fut` to completion from any thread (the GTK main thread or a Tokio worker), always on a
/// private current-thread runtime: the shared runtime may have every worker waiting on the keyring.
fn block<T: Send + 'static>(fut: impl std::future::Future<Output = T> + Send + 'static) -> T {
    let run = move || tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime").block_on(fut);
    if tokio::runtime::Handle::try_current().is_ok() {
        // block_on can't nest inside a runtime: a thread of its own.
        std::thread::spawn(run).join().expect("keyring thread")
    } else {
        run()
    }
}

enum Found {
    Key([u8; 32]),
    None,
    Error,
}

async fn fetch(kind: &'static str) -> Found {
    let Some(kr) = keyring().await else { return Found::Error };
    let Ok(items) = kr.search_items(&attrs(kind)).await else { return Found::Error };
    let Some(item) = items.first() else { return Found::None };
    match item.secret().await {
        Ok(s) => match base64::engine::general_purpose::STANDARD.decode(s.as_bytes()) {
            Ok(b) if b.len() == 32 => {
                let mut k = [0u8; 32];
                k.copy_from_slice(&b);
                Found::Key(k)
            }
            _ => Found::Error,
        },
        Err(_) => Found::Error,
    }
}

async fn store(kind: &'static str, key: [u8; 32]) -> bool {
    let Some(kr) = keyring().await else { return false };
    let v = base64::engine::general_purpose::STANDARD.encode(key);
    kr.create_item(&label(kind), &attrs(kind), v.into_bytes(), true).await.is_ok()
}

fn cached(kind: &str) -> Option<[u8; 32]> {
    CACHE.lock().ok().and_then(|c| c.as_ref().and_then(|m| m.get(kind).copied()))
}

/// The key `kind`, made (and stored) the first time when `create`. None when the keyring can't be used.
pub fn get(kind: &'static str, create: bool) -> Option<[u8; 32]> {
    if std::env::var_os("TRUECTRL_NO_KEYRING").is_some() {
        return None;
    }
    if let Some(k) = cached(kind) {
        return Some(k);
    }
    if crate::test_mode() {
        // A test instance never touches the keyring: its keys are fixed test keys, so its synthetic test
        // data (in temporary folders) can be read again by the next test run.
        use sha2::Digest;
        let k: [u8; 32] = sha2::Sha256::digest(format!("truectrl-test-key/{kind}").as_bytes()).into();
        if let Ok(mut c) = CACHE.lock() {
            c.get_or_insert_with(HashMap::new).insert(kind, k);
        }
        return Some(k);
    }
    let _one_at_a_time = GETTING.lock().unwrap_or_else(|e| e.into_inner());
    // Someone else may have fetched (or made) it while this one waited.
    if let Some(k) = cached(kind) {
        return Some(k);
    }
    crate::debug(&format!("keys: asking the keyring for {kind}"));
    let key = match block(fetch(kind)) {
        Found::Key(k) => Some(k),
        Found::None if create => {
            let mut k = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut k);
            // Only used once it's safely in the keyring and reads back the same.
            if block(store(kind, k)) && matches!(block(fetch(kind)), Found::Key(x) if x == k) { Some(k) } else { None }
        }
        _ => None,
    }?;
    if let Ok(mut c) = CACHE.lock() {
        c.get_or_insert_with(HashMap::new).insert(kind, key);
    }
    Some(key)
}

/// Deletes the key `kind` (turning the app lock off, fingerprint unlock off).
pub fn delete(kind: &'static str) {
    let _one_at_a_time = GETTING.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(mut c) = CACHE.lock() {
        if let Some(m) = c.as_mut() {
            m.remove(kind);
        }
    }
    if crate::test_mode() {
        return;
    }
    block(async move {
        if let Some(kr) = keyring().await {
            let _ = kr.delete(&attrs(kind)).await;
        }
    });
}

/// AES-256-GCM with a random 12-byte nonce in front.
pub fn seal(key: &[u8; 32], plain: &[u8]) -> Vec<u8> {
    let cipher = aes_gcm::Aes256Gcm::new_from_slice(key).expect("key length");
    let mut iv = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut iv);
    let mut out = iv.to_vec();
    out.extend(cipher.encrypt(aes_gcm::Nonce::from_slice(&iv), plain).expect("encrypt"));
    out
}

pub fn open(key: &[u8; 32], data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 12 + 16 {
        return None;
    }
    let cipher = aes_gcm::Aes256Gcm::new_from_slice(key).ok()?;
    cipher.decrypt(aes_gcm::Nonce::from_slice(&data[..12]), &data[12..]).ok()
}

pub fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

pub fn unb64(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(s).ok()
}

/// A saved secret, encrypted with the credentials key ("" stays "").
pub fn encrypt_secret(plain: &str) -> anyhow::Result<String> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    let key = get(CREDENTIALS, true).ok_or_else(|| anyhow::anyhow!("{}", crate::i18n::t("Couldn't open the keyring to keep your sign-ins safe.")))?;
    Ok(b64(&seal(&key, plain.as_bytes())))
}

/// The saved secret; "" when it can't be decrypted.
pub fn decrypt_secret(enc: &str) -> String {
    if enc.is_empty() {
        return String::new();
    }
    let Some(key) = get(CREDENTIALS, false) else { return String::new() };
    unb64(enc).and_then(|d| open(&key, &d)).and_then(|p| String::from_utf8(p).ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_open() {
        let k = [7u8; 32];
        let s = seal(&k, b"hello");
        assert_eq!(open(&k, &s).unwrap(), b"hello");
        assert!(open(&[8u8; 32], &s).is_none());
        let mut bad = s.clone();
        let n = bad.len() - 1;
        bad[n] ^= 1;
        assert!(open(&k, &bad).is_none());
    }
}

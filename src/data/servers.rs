// SPDX-License-Identifier: GPL-3.0-only
//! Saved TrueNAS servers (Server.kt, ServerStore.kt). The list is a JSON file in ~/.config/truectrl.
//! Server settings are plain; every secret (API key, password, the ntfy access token) is AES-GCM
//! encrypted with the credentials key from the keyring, and with the app lock on (and no background
//! checks, push or disk health) also sealed with the lock's vault key first. While locked, sealed
//! secrets read as empty.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use serde::{Deserialize, Serialize};

use crate::intact::{self, State};
use crate::data::{keys, lock, prefs};
use crate::i18n::t;

/// How TrueCtrl signs in to a TrueNAS server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AuthMethod {
    #[default]
    #[serde(rename = "API_KEY")]
    ApiKey,
    #[serde(rename = "PASSWORD")]
    Password,
}

/// A saved TrueNAS server. Secrets are never part of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Server {
    pub id: String,
    /// What the user calls it; defaults to the TrueNAS hostname.
    pub name: String,
    /// Base address without a path, e.g. https://192.168.0.10 (or http://… after the HTTP warning).
    pub url: String,
    pub auth: AuthMethod,
    /// The TrueNAS user the API key belongs to, or the user that signs in with a password.
    pub username: String,
    /// SHA-256 (hex, lower case) of the pinned self-signed certificate; "" when trusted normally.
    pub cert_pin: String,
    /// Hide and refuse every action that changes something on this server.
    pub read_only: bool,
    /// The account needs a one-time password (2FA) to sign in, so the app can't reconnect on its own.
    pub uses_otp: bool,
    /// Last seen TrueNAS version, e.g. 25.10.1.
    pub tn_version: String,
    /// The Proxmox VM this TrueNAS runs in, to open it in ProxCtrl.
    pub proxmox_vm_id: Option<i64>,
    /// The user accepted the "Use an unencrypted connection?" warning for this http:// address.
    pub http_accepted: bool,
}

impl Server {
    pub fn host(&self) -> String {
        url::Url::parse(&self.url).ok().and_then(|u| u.host_str().map(|h| h.trim_matches(|c| c == '[' || c == ']').to_string())).unwrap_or_else(|| self.url.clone())
    }
    /// The address is plain http:// (not encrypted).
    pub fn is_plain_http(&self) -> bool {
        address::is_plain_http(&self.url)
    }
    /// First letter shown in the profile picture.
    pub fn initial(&self) -> String {
        self.display_name().chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()
    }
    pub fn display_name(&self) -> String {
        if self.name.trim().is_empty() { self.host() } else { self.name.clone() }
    }
}

/// Secrets for one server, held in memory only while needed.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secrets {
    pub api_key: String,
    /// Only kept for password sign-ins without a one-time password, so the app can reconnect.
    pub password: String,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secrets(redacted)")
    }
}

pub mod address {
    /// What the user typed → a base URL (ServerAddress.normalize). Without a scheme it's always HTTPS
    /// on the standard port ("192.168.0.10" → https://192.168.0.10); never a silent fallback to HTTP.
    /// Only an address typed with http:// is plain HTTP. A typed port is kept. Paths are dropped.
    /// None for anything that isn't a usable http(s) address.
    pub fn normalize(input: &str) -> Option<String> {
        let text = input.trim().trim_end_matches('/');
        if text.is_empty() {
            return None;
        }
        let lower = text.to_lowercase();
        let http = lower.starts_with("http://");
        let has_scheme = http || lower.starts_with("https://");
        if !has_scheme && text.contains("://") {
            return None;
        }
        let with_scheme = if has_scheme { text.to_string() } else { format!("https://{text}") };
        let parsed = url::Url::parse(&with_scheme).ok()?;
        let host = parsed.host_str()?.to_string();
        if host.is_empty() {
            return None;
        }
        let scheme = if http { "http" } else { "https" };
        let port_part = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
        Some(format!("{scheme}://{host}{port_part}"))
    }

    pub fn is_plain_http(input: &str) -> bool {
        input.trim().to_lowercase().starts_with("http://")
    }
}

// ---------------------------------------------------------------- storage

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default, rename_all = "camelCase")]
struct StoredSecrets {
    api_key: String,
    password: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default, rename_all = "camelCase")]
struct File {
    servers: Vec<Server>,
    secrets: BTreeMap<String, StoredSecrets>,
    /// The access token for posting disk-health warnings to the user's ntfy server.
    ntfy_token: String,
}

static FILE_LOCK: Mutex<()> = Mutex::new(());
/// Servers in read-only mode right now, for the connection on any thread.
static READ_ONLY: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn path() -> std::path::PathBuf {
    prefs::dir().join("servers.json")
}

fn read_file() -> File {
    let (mut f, state) = intact::load_checked::<File>(&path());
    if state.suspect() {
        // What can't be read may have said "read-only": so that is what they are now. One without its address is
        // of no use.
        f.servers.retain(|x| !x.id.is_empty() && !x.url.is_empty());
        for x in &mut f.servers {
            x.read_only = true;
            x.http_accepted = false;
        }
    }
    if state == State::Damaged {
        // (A copy of the file as it was is kept, intact.rs.)
        crate::saved::tell(write_file(&f));
    }
    f
}

fn write_file(f: &File) -> anyhow::Result<()> {
    intact::write(&path(), &serde_json::to_vec_pretty(f)?)?;
    sync_read_only(&f.servers);
    Ok(())
}

fn sync_read_only(list: &[Server]) {
    if let Ok(mut r) = READ_ONLY.lock() {
        *r = Some(list.iter().filter(|s| s.read_only).map(|s| s.id.clone()).collect());
    }
}

/// Whether `id` is in read-only mode now (any thread). Read on every call, so switching read-only
/// on also stops connections a screen is still holding. True when the server is gone (fails closed).
pub fn is_read_only(id: &str) -> bool {
    {
        if let Ok(r) = READ_ONLY.lock() {
            if let Some(set) = r.as_ref() {
                return set.contains(id);
            }
        }
    }
    let f = read_file();
    sync_read_only(&f.servers);
    f.servers.iter().find(|s| s.id == id).map(|s| s.read_only).unwrap_or(true)
}

/// Whether secrets are sealed with the app lock when saved: lock on, and nothing signs in in the
/// background (checks, push, disk health).
pub fn seal_policy() -> bool {
    lock::enabled() && !prefs::read().needs_background_sign_in()
}

/// The app lock is being turned off: nothing may be sealed with it any more, as its key goes in a moment.
static LEAVING: AtomicBool = AtomicBool::new(false);

/// [LEAVING] for as long as this lives.
struct Leaving;

impl Leaving {
    fn new() -> Leaving {
        LEAVING.store(true, SeqCst);
        Leaving
    }
}

impl Drop for Leaving {
    fn drop(&mut self) {
        LEAVING.store(false, SeqCst);
    }
}

/// Whether secrets written now are sealed. Asked under [FILE_LOCK], or it can be out of date when they are written.
fn seal_now() -> bool {
    !LEAVING.load(SeqCst) && seal_policy()
}

fn enc(plain: &str, seal: bool) -> anyhow::Result<String> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    let inner = if seal { lock::seal(plain).ok_or_else(|| anyhow::Error::new(Locked))? } else { plain.to_string() };
    keys::encrypt_secret(&inner)
}

fn dec(stored: &str) -> String {
    let inner = keys::decrypt_secret(stored);
    if lock::is_sealed(&inner) { lock::open(&inner).unwrap_or_default() } else { inner }
}

fn all_stored(f: &File) -> Vec<&String> {
    let mut v: Vec<&String> = f.secrets.values().flat_map(|s| [&s.api_key, &s.password]).collect();
    v.push(&f.ntfy_token);
    v.into_iter().filter(|e| !e.is_empty()).collect()
}

fn has_sealed(f: &File) -> bool {
    all_stored(f).iter().any(|e| lock::is_sealed(&keys::decrypt_secret(e)))
}

/// Saving was refused because the sign-ins are sealed and TrueCtrl is locked.
#[derive(Debug)]
pub struct Locked;
impl std::fmt::Display for Locked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(t("TrueCtrl is locked. Unlock it and try again."))
    }
}
impl std::error::Error for Locked {}

thread_local! {
    static LIST: RefCell<Option<Vec<Server>>> = const { RefCell::new(None) };
    static WATCHERS: RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
}

/// Reads the stored list directly (any thread).
pub fn current() -> Vec<Server> {
    let f = read_file();
    sync_read_only(&f.servers);
    f.servers
}

/// Every saved server, in the order they were added (main thread, cached).
pub fn all() -> Vec<Server> {
    if let Some(l) = LIST.try_with(|l| l.borrow().clone()).ok().flatten() {
        return l;
    }
    let l = current();
    let _ = LIST.try_with(|c| c.replace(Some(l.clone())));
    l
}

pub fn by_id(id: &str) -> Option<Server> {
    all().into_iter().find(|s| s.id == id)
}

/// Something is saved, but it can't be read. (That is never the same as nothing: an empty key or password isn't sent
/// in its place, as it counts as a wrong one on the server.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    /// The keyring doesn't answer.
    Silent,
    /// Sealed, and TrueCtrl is locked or was in between.
    Locked,
    Damaged,
}

fn read(stored: &str) -> Result<String, Unread> {
    if stored.is_empty() {
        return Ok(String::new());
    }
    keys::find(keys::CREDENTIALS, false).map_err(|()| Unread::Silent)?;
    let inner = keys::decrypt_secret(stored);
    if inner.is_empty() {
        return Err(Unread::Damaged);
    }
    if !lock::is_sealed(&inner) {
        return Ok(inner);
    }
    unsealed(&inner)
}

fn unsealed(inner: &str) -> Result<String, Unread> {
    let (at, open) = (lock::locks(), lock::is_open());
    match lock::open(inner) {
        Some(p) => Ok(p),
        None if !open || !lock::is_open() || lock::locks() != at => Err(Unread::Locked),
        None => Err(Unread::Damaged),
    }
}

/// The saved sign-in of `id` as it is in the file: another text after every new sign-in.
pub fn stored(id: &str, auth: AuthMethod) -> String {
    let f = read_file();
    let s = f.secrets.get(id);
    s.map(|s| if auth == AuthMethod::ApiKey { s.api_key.clone() } else { s.password.clone() }).unwrap_or_default()
}

/// What to sign in to `id` with. Empty only when none is saved.
pub fn sign_in(id: &str, auth: AuthMethod) -> Result<String, Unread> {
    let f = read_file();
    let Some(s) = f.secrets.get(id) else { return Ok(String::new()) };
    read(match auth {
        AuthMethod::ApiKey => &s.api_key,
        AuthMethod::Password => &s.password,
    })
}

/// The decrypted secrets of `id` (any thread). Empty fields while sealed and locked.
pub fn secrets(id: &str) -> Secrets {
    let f = read_file();
    let Some(s) = f.secrets.get(id) else { return Secrets::default() };
    Secrets { api_key: dec(&s.api_key), password: dec(&s.password) }
}

/// Whether a usable API key is saved for `id`.
pub fn has_api_key(id: &str) -> bool {
    !secrets(id).api_key.trim().is_empty()
}

/// The ntfy access token for disk-health posts; "" when none is saved.
pub fn ntfy_token() -> Result<String, Unread> {
    read(&read_file().ntfy_token)
}

pub fn save_ntfy_token(token: &str) -> anyhow::Result<()> {
    let _g = FILE_LOCK.lock();
    let mut f = read_file();
    let seal = seal_now();
    if seal && !lock::is_open() {
        return Err(Locked.into());
    }
    f.ntfy_token = enc(token.trim(), seal)?;
    write_file(&f)
}

/// Whether any saved secret is sealed with the app lock (so it can't be read while locked).
pub fn any_sealed() -> bool {
    has_sealed(&read_file())
}

/// Reads the servers again and tells every screen.
pub fn reload() {
    let l = current();
    let _ = LIST.try_with(|c| c.replace(Some(l)));
    notify();
}

fn notify() {
    let list: Vec<_> = WATCHERS
        .try_with(|w| {
            let mut w = w.borrow_mut();
            w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
            w.iter().filter_map(|(_, f)| f.upgrade()).collect()
        })
        .unwrap_or_default();
    for f in list {
        f();
    }
}

/// Calls `f` whenever the server list changes, while `owner` is alive.
pub fn watch(owner: &impl gtk::prelude::IsA<gtk::Widget>, f: impl Fn() + 'static) {
    use gtk::prelude::*;
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, Rc::new(f)))));
}

fn after_change() {
    if gtk::glib::MainContext::default().is_owner() {
        reload();
    }
}

/// Adds `server` (a new id when empty) or replaces the one with the same id, with its secrets. Returns it.
pub fn add(mut server: Server, secrets: &Secrets) -> anyhow::Result<Server> {
    if server.id.is_empty() {
        server.id = uuid::Uuid::new_v4().to_string();
    }
    // The key before the lock: the window may need the lock while the keyring's question is up.
    super::guard::ask_again();
    keys::find(keys::CREDENTIALS, true).map_err(|()| crate::ui::util::Message(t("Couldn't open the keyring to keep your sign-ins safe.").into()))?;
    {
        let _g = FILE_LOCK.lock();
        let mut f = read_file();
        let seal = seal_now();
        if seal && !lock::is_open() {
            return Err(Locked.into());
        }
        f.secrets.insert(server.id.clone(), StoredSecrets { api_key: enc(&secrets.api_key, seal)?, password: enc(&secrets.password, seal)? });
        match f.servers.iter().position(|s| s.id == server.id) {
            Some(i) => f.servers[i] = server.clone(),
            None => f.servers.push(server.clone()),
        }
        write_file(&f)?;
    }
    after_change();
    Ok(server)
}

/// Changes one server's settings (not its secrets).
pub fn update(id: &str, change: impl FnOnce(&mut Server)) -> anyhow::Result<()> {
    {
        let _g = FILE_LOCK.lock();
        let mut f = read_file();
        let Some(s) = f.servers.iter_mut().find(|s| s.id == id) else { return Ok(()) };
        let before = s.clone();
        change(s);
        if *s == before {
            return Ok(());
        }
        write_file(&f)?;
    }
    after_change();
    Ok(())
}

pub fn remove(id: &str) -> anyhow::Result<()> {
    {
        let _g = FILE_LOCK.lock();
        let mut f = read_file();
        f.servers.retain(|s| s.id != id);
        f.secrets.remove(id);
        write_file(&f)?;
    }
    crate::data::cache::forget_server(id);
    crate::api::conn::forget_refused(id);
    prefs::update(|p| {
        if p.active_server == id {
            p.active_server.clear();
        }
    });
    after_change();
    Ok(())
}

/// Stores every secret again, sealed with the app lock or not, as [seal_policy] says. Only while
/// unlocked (or nothing is sealed), so every secret can be read first.
pub fn reseal_all() -> anyhow::Result<()> {
    reseal(seal_now)
}

/// Turns the app lock off with `off` (true: it is off), after storing every secret without it. Whoever writes a secret
/// meanwhile, on any thread, does it without the lock too. Still on: they are sealed again, as before.
pub fn without_lock(off: impl FnOnce() -> bool) -> anyhow::Result<bool> {
    let leaving = Leaving::new();
    reseal(|| false)?;
    let off = off();
    drop(leaving);
    if !off {
        let _ = reseal_all();
    }
    Ok(off)
}

/// `seal`: asked once it is this one's turn, so the last change of the settings counts.
fn reseal(seal: fn() -> bool) -> anyhow::Result<()> {
    // What the keyring can't open now reads as empty: never written back like that, nor taken for unsealed.
    // (Asked before the file's turn is taken: nobody else waits for the keyring's question then.)
    if keys::find(keys::CREDENTIALS, false).is_err() {
        return Err(crate::ui::util::Message(t("Couldn't open the keyring to keep your sign-ins safe.").into()).into());
    }
    let _g = FILE_LOCK.lock();
    let seal = seal();
    let mut f = read_file();
    if lock::enabled() && !lock::is_open() && has_sealed(&f) {
        return Err(Locked.into());
    }
    let mut changed = false;
    let mut redo = |e: &mut String| -> anyhow::Result<()> {
        if e.is_empty() || lock::is_sealed(&keys::decrypt_secret(e)) == seal {
            return Ok(());
        }
        let plain = dec(e);
        if plain.is_empty() {
            // (Locked in between: not a damaged one, so the lock's key is still needed.)
            anyhow::ensure!(!lock::is_sealed(&keys::decrypt_secret(e)) || lock::is_open(), Locked);
            return Ok(());
        }
        *e = enc(&plain, seal)?;
        changed = true;
        Ok(())
    };
    for s in f.secrets.values_mut() {
        redo(&mut s.api_key)?;
        redo(&mut s.password)?;
    }
    redo(&mut f.ntfy_token)?;
    if changed {
        write_file(&f)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::address::normalize;

    /// Turning the lock off: whoever writes a login meanwhile leaves none behind that only the lock's key can open.
    #[test]
    fn a_login_saved_while_the_lock_goes_off_stays_readable() {
        use super::*;
        let _one = lock::ONE.lock().unwrap_or_else(|e| e.into_inner());
        keys::remember(keys::CREDENTIALS, [3; 32]);
        let save = |key: &str| {
            add(Server { id: "1".into(), url: "https://nas.example.org".into(), ..Default::default() }, &Secrets { api_key: key.into(), password: String::new() })?;
            save_ntfy_token(key)
        };
        let sealed = || {
            let f = read_file();
            f.secrets.values().map(|s| &s.api_key).chain([&f.ntfy_token]).filter(|e| lock::is_sealed(&keys::decrypt_secret(e))).count()
        };
        let saved = || {
            let f = read_file();
            assert_eq!(dec(&f.ntfy_token), dec(&f.secrets["1"].api_key));
            dec(&f.ntfy_token)
        };
        lock::on_with([5; 32]);
        save("first").unwrap();
        assert_eq!(sealed(), 2);

        // It stays on: sealed again, with what came meanwhile.
        let r = without_lock(|| {
            assert_eq!(sealed(), 0);
            save("second").unwrap();
            reseal_all().unwrap();
            // Only what is written goes by it: a locked app doesn't use the logins meanwhile.
            assert!(sealed() == 0 && seal_policy());
            false
        });
        assert!(!r.unwrap() && sealed() == 2 && saved() == "second");

        // It breaks off: the next change of the settings (or unlock) seals them.
        let _ = std::panic::catch_unwind(|| without_lock(|| panic!("a test's own")));
        assert!(sealed() == 0 && seal_now());
        reseal_all().unwrap();
        assert_eq!(sealed(), 2);

        // It goes off, while another thread saves one login after the other.
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(SeqCst) {
                    let _ = save("third");
                }
            });
            std::thread::sleep(std::time::Duration::from_millis(50));
            let r = without_lock(|| {
                std::thread::sleep(std::time::Duration::from_millis(100));
                lock::off_now()
            });
            std::thread::sleep(std::time::Duration::from_millis(50));
            stop.store(true, SeqCst);
            assert!(r.unwrap());
        });
        assert!(sealed() == 0 && saved() == "third");
        save_ntfy_token("").unwrap();
        remove("1").unwrap();
    }

    #[test]
    fn addresses() {
        assert_eq!(normalize("192.168.0.10").as_deref(), Some("https://192.168.0.10"));
        assert_eq!(normalize("nas.lan:8443").as_deref(), Some("https://nas.lan:8443"));
        assert_eq!(normalize("https://nas.example.com/").as_deref(), Some("https://nas.example.com"));
        assert_eq!(normalize("https://nas.example.com:444/ui").as_deref(), Some("https://nas.example.com:444"));
        assert_eq!(normalize("http://nas.lan").as_deref(), Some("http://nas.lan"));
        assert_eq!(normalize("http://nas.lan:8080").as_deref(), Some("http://nas.lan:8080"));
        assert_eq!(normalize("[fd00::1]").as_deref(), Some("https://[fd00::1]"));
        assert_eq!(normalize("ftp://x"), None);
        assert_eq!(normalize(""), None);
    }

    #[test]
    fn what_cannot_be_read_is_not_nothing() {
        use super::{Unread, unsealed};
        use crate::data::{keys, lock};
        // (No key: as while it's locked; another test turns the lock on for a moment.)
        let _one = lock::ONE.lock().unwrap_or_else(|e| e.into_inner());
        let whole = format!("{}{}", lock::SEALED_PREFIX, keys::b64(&keys::seal(&[7; 32], b"1-mockkey")));
        assert_eq!(unsealed(&whole), Err(Unread::Locked));
        assert_eq!(unsealed(&whole[..whole.len() - 6]), Err(Unread::Locked));
        assert!(matches!(crate::api::TnError::from(Unread::Locked), crate::api::TnError::Locked));
        assert!(crate::api::TnError::from(Unread::Damaged).needs_user());
        assert!(!crate::api::TnError::from(Unread::Silent).needs_user());
    }
}

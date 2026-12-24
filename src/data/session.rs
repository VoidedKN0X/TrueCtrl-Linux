// SPDX-License-Identifier: GPL-3.0-only
//! The active server, its live connection and what it's allowed to do (Sessions.kt). The connection
//! is open only while the window is on screen and the app is unlocked. Switching servers, or changing
//! a server's address, sign-in or certificate, replaces the connection; settings like read-only mode
//! don't. Screens watch [watch_active] and [watch_access] to reload.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::api::{Access, Capabilities, Connection, TnError};
use crate::data::servers::{self, Server};
use crate::data::{lock, prefs};

/// While the app lock is locked, nothing connects (the sign-in may be sealed anyway).
static LOCKED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static ACTIVE: RefCell<Option<(String, Connection)>> = const { RefCell::new(None) };
    static ACCESS: RefCell<Access> = RefCell::new(Access::default());
    static FOREGROUND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ACTIVE_WATCHERS: RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
    static ACCESS_WATCHERS: RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>> = const { RefCell::new(Vec::new()) };
}

/// The server that's open (the saved choice, or the first one).
pub fn active() -> Option<Server> {
    let list = servers::all();
    let id = prefs::load().active_server;
    list.iter().find(|s| s.id == id).cloned().or_else(|| list.first().cloned())
}

/// Whether the app is locked right now (no connection, nothing sent).
pub fn locked() -> bool {
    LOCKED.load(Ordering::SeqCst)
}

/// What the connection depends on: a change in any of these replaces it.
fn key(s: &Server) -> String {
    format!("{}|{}|{}|{:?}|{}|{}|{}", s.id, s.url, s.http_accepted, s.auth, s.username, s.cert_pin, s.uses_otp)
}

/// The connection of the active server (made when needed), or None when there's no server.
pub fn conn() -> Option<Connection> {
    let server = active()?;
    let k = key(&server);
    if let Some(c) = ACTIVE.with(|a| a.borrow().as_ref().filter(|(key, _)| *key == k).map(|(_, c)| c.clone())) {
        return Some(c);
    }
    let c = Connection::new(server, || !LOCKED.load(Ordering::SeqCst));
    let old = ACTIVE.with(|a| a.borrow_mut().replace((k, c.clone())));
    if let Some((_, o)) = old {
        o.stop();
    }
    follow(&c);
    if FOREGROUND.with(|f| f.get()) && !locked() {
        c.start();
    }
    Some(c)
}

/// The active server's connection, or an error to show.
pub fn require() -> anyhow::Result<Connection> {
    if locked() {
        return Err(anyhow::Error::new(TnError::Locked));
    }
    conn().ok_or_else(|| anyhow::Error::new(TnError::Unreachable("no server".into())))
}

/// Mirrors the connection's access onto the main loop and tells the screens.
fn follow(c: &Connection) {
    let mut rx = c.watch();
    let me = c.clone();
    let server_id = c.server().id.clone();
    crate::rt::spawn_local(async move {
        loop {
            let a = rx.borrow_and_update().clone();
            // Only while it's still the active connection.
            let current = ACTIVE.with(|x| x.borrow().as_ref().is_some_and(|(_, c)| c.same(&me)));
            if !current {
                return;
            }
            // Remember the exact version, for the server list.
            if let Some(v) = a.caps.as_ref().and_then(|c| c.version.as_ref()) {
                if servers::by_id(&server_id).is_some_and(|s| s.tn_version != v.label) {
                    let label = v.label.clone();
                    let _ = servers::update(&server_id, move |s| s.tn_version = label);
                }
            }
            ACCESS.with(|x| x.replace(a));
            call(&ACCESS_WATCHERS);
            if rx.changed().await.is_err() {
                return;
            }
        }
    });
}

pub fn access() -> Access {
    ACCESS.with(|a| a.borrow().clone())
}

pub fn caps() -> Option<Arc<Capabilities>> {
    ACCESS.with(|a| a.borrow().caps.clone())
}

/// Whether this user may call `method` on this TrueNAS version (false until connected).
pub fn has(method: &str) -> bool {
    caps().is_some_and(|c| c.has(method))
}

/// True when the active server isn't in read-only mode and the user has every one of `roles`.
pub fn can_write(roles: &[&str]) -> bool {
    let Some(s) = active() else { return false };
    !s.read_only && caps().is_some_and(|c| c.has_all_roles(roles))
}


pub fn read_only() -> bool {
    active().is_none_or(|s| s.read_only)
}

fn call(list: &'static std::thread::LocalKey<RefCell<Vec<(gtk::glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>>>) {
    let fs: Vec<_> = list.with(|w| {
        let mut w = w.borrow_mut();
        w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
        w.iter().filter_map(|(_, f)| f.upgrade()).collect()
    });
    for f in fs {
        f();
    }
}

/// Calls `f` when the active server changes (switched, edited, unlocked), while `owner` is alive.
pub fn watch_active(owner: &impl gtk::prelude::IsA<gtk::Widget>, f: impl Fn() + 'static) {
    use gtk::prelude::*;
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    ACTIVE_WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, Rc::new(f)))));
}

/// Calls `f` when the connection state, permissions or version change, while `owner` is alive.
pub fn watch_access(owner: &impl gtk::prelude::IsA<gtk::Widget>, f: impl Fn() + 'static) {
    use gtk::prelude::*;
    let weak = owner.upcast_ref::<gtk::Widget>().downgrade();
    ACCESS_WATCHERS.with(|w| w.borrow_mut().push((weak, crate::ui::release::tie(owner, Rc::new(f)))));
}

/// Calls `f` once each time a new signed-in connection is up (after a reconnect, too), while `owner`
/// is alive: the moment to load again.
pub fn on_connected(owner: &impl gtk::prelude::IsA<gtk::Widget>, f: impl Fn() + 'static) {
    let last = std::cell::Cell::new(access().generation);
    watch_access(owner, move || {
        let a = access();
        if !a.connected {
            // A new connection (after unlocking) counts from 1 again: the same number can be another one.
            last.set(u64::MAX);
        } else if a.generation != last.get() {
            last.set(a.generation);
            f();
        }
    });
}

/// Opens server `id`.
pub fn switch_to(id: &str) {
    prefs::update(|p| p.active_server = id.to_string());
    changed();
}

/// The server list or the active server changed (or the app unlocked): replace the connection when
/// needed and tell the screens.
pub fn changed() {
    let before = ACTIVE.with(|a| a.borrow().as_ref().map(|(k, _)| k.clone()));
    let now = active().map(|s| key(&s));
    if before != now {
        if now.is_none() {
            if let Some((_, c)) = ACTIVE.with(|a| a.borrow_mut().take()) {
                c.stop();
            }
            ACCESS.with(|a| a.replace(Access { loading: false, ..Access::default() }));
        } else {
            ACCESS.with(|a| a.replace(Access::default()));
            let _ = conn();
        }
        call(&ACCESS_WATCHERS);
    }
    call(&ACTIVE_WATCHERS);
}

/// The window came on screen (open the connection) or went away (close it).
pub fn set_foreground(value: bool) {
    FOREGROUND.with(|f| f.set(value));
    if value {
        if !locked() {
            if let Some(c) = conn() {
                c.start();
            }
        }
    } else if let Some((_, c)) = ACTIVE.with(|a| a.borrow().clone()) {
        c.stop();
    }
}

/// The app locked (close the connection) or unlocked (connect again, with the sign-in that can be
/// read again now). The server list stays, so no sign-in screen shows.
pub fn set_locked(value: bool) {
    if LOCKED.swap(value, Ordering::SeqCst) == value {
        return;
    }
    if value {
        if let Some((_, c)) = ACTIVE.with(|a| a.borrow_mut().take()) {
            c.stop();
        }
        ACCESS.with(|a| a.replace(Access { loading: false, ..Access::default() }));
        call(&ACCESS_WATCHERS);
    } else {
        ACCESS.with(|a| a.replace(Access::default()));
        // A connection made while locked (a screen asked for it behind the lock screen at app start)
        // was never started: start it now. Starting one that runs already does nothing.
        if let Some(c) = conn() {
            if FOREGROUND.with(|f| f.get()) {
                c.start();
            }
        }
        changed();
    }
}

/// Starts at app start: locked when the app lock is on.
pub fn init() {
    LOCKED.store(lock::enabled() && !lock::is_open(), Ordering::SeqCst);
}

/// Connects again now (the Retry button).
pub fn reconnect() {
    if let Some(c) = conn() {
        c.restart();
    }
}

/// The connection was replaced because the secrets changed (signing in again): drop the old one.
pub fn renew() {
    if let Some((_, c)) = ACTIVE.with(|a| a.borrow_mut().take()) {
        c.stop();
    }
    ACCESS.with(|a| a.replace(Access::default()));
    let _ = conn();
    call(&ACCESS_WATCHERS);
    call(&ACTIVE_WATCHERS);
}

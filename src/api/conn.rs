// SPDX-License-Identifier: GPL-3.0-only
//! The live connection to one server (Connection.kt): a single WebSocket, signed in, kept open while
//! the app is on screen ([Connection::start]) and closed in the background ([Connection::stop]).
//! Dropped connections are retried with backoff (1 s up to 1 min); errors only the user can fix stop
//! the retries. Every server call goes through [Connection::call], which is where read-only mode and
//! the app lock are enforced.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};

use super::auth::{self, LoginResult};
use super::caps::{Capabilities, TnVersion};
use super::rpc::Socket;
use super::{J, TnError};
use crate::data::servers::{self, AuthMethod, Server};

pub use super::rpc::Event as RpcEvent;

const MIN_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// How long a call waits for the connection to open first.
const WAIT_CONNECTED: Duration = Duration::from_secs(15);
/// How long a call waits for its answer.
const CALL_TIMEOUT: Duration = Duration::from_secs(60);

/// What the signed-in user may do, and the server's state, for one connection.
#[derive(Clone, Debug)]
pub struct Access {
    pub caps: Option<Arc<Capabilities>>,
    /// system.info as TrueNAS sent it.
    pub info: Option<Value>,
    /// A signed-in connection is open right now.
    pub connected: bool,
    /// Connecting or signing in.
    pub loading: bool,
    /// Why the last attempt failed; cleared when connected.
    pub error: Option<TnError>,
    /// Goes up with every new signed-in socket, so subscriptions know to subscribe again.
    pub generation: u64,
}

impl Default for Access {
    fn default() -> Self {
        Self { caps: None, info: None, connected: false, loading: true, error: None, generation: 0 }
    }
}

struct Inner {
    server: Server,
    /// A short-lived connection for a background check: always read-only.
    background: bool,
    /// False while the app lock is locked: nothing connects or is sent until it's unlocked.
    allowed: Box<dyn Fn() -> bool + Send + Sync>,
    access: watch::Sender<Access>,
    events: broadcast::Sender<RpcEvent>,
    socket: Mutex<Option<Arc<Socket>>>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// The newest API version /api/versions listed, once signed in successfully: reconnects skip that
    /// request. Any failure to open the socket clears it and runs the check again.
    probed: Mutex<Option<TnVersion>>,
}

/// The connection to one server. Cheap to clone; every clone is the same connection.
#[derive(Clone)]
pub struct Connection(Arc<Inner>);

/// The saved sign-ins a server refused, by server id, as they were saved: sent once more only after a new sign-in,
/// a tap on Retry or a new start. (Servers block an account or an address after a few tries.)
static REFUSED: Mutex<Vec<(String, String, TnError)>> = Mutex::new(Vec::new());

fn refused(id: &str, stored: &str, method: AuthMethod) -> Option<TnError> {
    let list = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((.., e)) = list.iter().find(|(i, s, _)| i == id && s == stored) {
        return Some(e.clone());
    }
    // (Refused in an earlier process: which of the reasons it was isn't kept.)
    crate::refused::is(id, stored).then_some(if method == AuthMethod::ApiKey { TnError::BadApiKey } else { TnError::BadPassword })
}

/// A window opens: every saved sign-in may go out once more.
pub fn ask_refused_again() {
    REFUSED.lock().unwrap_or_else(|e| e.into_inner()).clear();
    crate::refused::start_anew();
}

fn remember_refused(id: &str, stored: String, e: TnError) {
    // (A code is wanted: the server didn't refuse the password. The next process finds that out itself.)
    if !matches!(e, TnError::NeedsSignIn) {
        crate::refused::remember(id, &stored);
    }
    REFUSED.lock().unwrap_or_else(|e| e.into_inner()).retain(|(i, ..)| i != id);
    REFUSED.lock().unwrap_or_else(|e| e.into_inner()).push((id.to_string(), stored, e));
}

pub fn forget_refused(id: &str) {
    crate::refused::forget(id);
    REFUSED.lock().unwrap_or_else(|e| e.into_inner()).retain(|(i, ..)| i != id);
}

impl Connection {
    /// The connection of the app's active server. `allowed` says whether the app is unlocked.
    pub fn new(server: Server, allowed: impl Fn() -> bool + Send + Sync + 'static) -> Connection {
        Self::make(server, false, Box::new(allowed))
    }

    /// A separate, short-lived connection for a background check of `server`. It never changes
    /// anything (read-only whatever the setting says); stop it when done.
    pub fn background(server: Server) -> Connection {
        Self::make(server, true, Box::new(|| true))
    }

    fn make(server: Server, background: bool, allowed: Box<dyn Fn() -> bool + Send + Sync>) -> Connection {
        let (events, _) = broadcast::channel(256);
        let (access, _) = watch::channel(Access::default());
        Connection(Arc::new(Inner { server, background, allowed, access, events, socket: Mutex::new(None), task: Mutex::new(None), probed: Mutex::new(None) }))
    }

    pub fn server(&self) -> &Server {
        &self.0.server
    }

    /// Whether `other` is this very connection (not just one to the same server).
    pub fn same(&self, other: &Connection) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn access(&self) -> Access {
        self.0.access.borrow().clone()
    }

    /// Changes of [Connection::access].
    pub fn watch(&self) -> watch::Receiver<Access> {
        self.0.access.subscribe()
    }

    pub fn caps(&self) -> Option<Arc<Capabilities>> {
        self.0.access.borrow().caps.clone()
    }

    /// Whether this user may call `method` on this TrueNAS version (false until connected).
    pub fn has(&self, method: &str) -> bool {
        self.caps().is_some_and(|c| c.has(method))
    }

    fn read_only(&self) -> bool {
        self.0.background || servers::is_read_only(&self.0.server.id)
    }

    fn set_access(&self, f: impl FnOnce(&mut Access)) {
        self.0.access.send_modify(f);
    }

    /// Opens the connection (if it isn't already) and keeps it open.
    pub fn start(&self) {
        if !(self.0.allowed)() {
            return;
        }
        let mut task = self.0.task.lock().unwrap_or_else(|e| e.into_inner());
        if task.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        let me = self.clone();
        *task = Some(crate::rt::rt().spawn(async move { me.run().await }));
    }

    /// Closes the connection; the last known access is kept, marked not connected.
    pub fn stop(&self) {
        if let Some(t) = self.0.task.lock().unwrap_or_else(|e| e.into_inner()).take() {
            t.abort();
        }
        if let Some(s) = self.0.socket.lock().unwrap_or_else(|e| e.into_inner()).take() {
            s.close();
        }
        self.set_access(|a| {
            a.connected = false;
            a.loading = false;
        });
    }

    /// Drops the current attempt and connects again right away (the Retry button): the address and
    /// what this user may do are read again from scratch.
    pub fn restart(&self) {
        self.stop();
        *self.0.probed.lock().unwrap_or_else(|e| e.into_inner()) = None;
        auth::forget_methods(&self.0.server.id);
        forget_refused(&self.0.server.id);
        self.start();
    }

    async fn run(&self) {
        let mut backoff = MIN_BACKOFF;
        loop {
            self.set_access(|a| {
                a.loading = true;
                a.connected = false;
            });
            match self.open().await {
                Ok(s) => {
                    backoff = MIN_BACKOFF;
                    let reason = s.closed().await;
                    *self.0.socket.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    crate::debug(&format!("connection closed: {reason}"));
                    self.set_access(|a| {
                        a.connected = false;
                        a.loading = false;
                        a.error = Some(reason);
                    });
                }
                Err(e) => {
                    crate::debug(&format!("connect failed: {e}"));
                    let stop = e.needs_user();
                    let locked = matches!(e, TnError::Locked);
                    self.set_access(|a| {
                        a.connected = false;
                        a.loading = false;
                        a.error = Some(e);
                    });
                    if stop {
                        return;
                    }
                    // Its sign-in is read again soon after the unlock.
                    while locked && !(self.0.allowed)() {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                    if locked {
                        backoff = MIN_BACKOFF;
                    }
                }
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(MAX_BACKOFF);
        }
    }

    /// Checks the server, opens the socket, signs in and reads what the user may do.
    async fn open(&self) -> Result<Arc<Socket>, TnError> {
        let server = &self.0.server;
        // Refused before: not sent again by itself.
        let stored = {
            let (id, method) = (server.id.clone(), server.auth);
            tokio::task::spawn_blocking(move || servers::stored(&id, method)).await.unwrap_or_default()
        };
        if let Some(e) = refused(&server.id, &stored, server.auth) {
            return Err(e);
        }
        // TrueNAS revokes an API key that arrives over plain HTTP: refuse before anything is sent.
        if server.is_plain_http() && server.auth == AuthMethod::ApiKey {
            return Err(TnError::ApiKeyOverHttp);
        }
        let known = self.0.probed.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let newest = match &known {
            Some(v) => v.clone(),
            None => auth::require_supported(&auth::probe(&server.url, &server.cert_pin, server.http_accepted).await?)?,
        };
        let url = auth::socket_url(&server.url, server.http_accepted)?;
        let s = match Socket::open(&url, &server.cert_pin, self.0.events.clone()).await {
            Ok(s) => s,
            Err(e) => {
                if known.is_some() {
                    // The address check was skipped and the socket didn't open. Unless the server simply
                    // can't be reached, run the check now: it names the reason exactly.
                    *self.0.probed.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    if !matches!(e, TnError::Unreachable(_)) {
                        auth::require_supported(&auth::probe(&server.url, &server.cert_pin, server.http_accepted).await?)?;
                    }
                }
                return Err(e);
            }
        };
        let result = async {
            let (id, method) = (server.id.clone(), server.auth);
            let secret = tokio::task::spawn_blocking(move || servers::sign_in(&id, method)).await.unwrap_or(Err(servers::Unread::Silent))?;
            if secret.is_empty() {
                return Err(TnError::NeedsSignIn);
            }
            let r = match server.auth {
                AuthMethod::ApiKey => auth::login_api_key(&s, &server.username, &secret).await?,
                AuthMethod::Password => {
                    if server.uses_otp {
                        return Err(TnError::NeedsSignIn);
                    }
                    auth::login_password(&s, &server.username, &secret).await?
                }
            };
            if r == LoginResult::OtpRequired {
                return Err(TnError::NeedsSignIn);
            }
            let caps = auth::capabilities(&s, Some(newest.clone()), Some(&server.id)).await;
            let info = auth::system_info(&s).await;
            Ok((caps, info))
        }
        .await;
        match result {
            Ok((caps, info)) => {
                forget_refused(&server.id);
                *self.0.probed.lock().unwrap_or_else(|e| e.into_inner()) = Some(newest);
                *self.0.socket.lock().unwrap_or_else(|e| e.into_inner()) = Some(s.clone());
                self.set_access(|a| {
                    *a = Access { caps: Some(Arc::new(caps)), info, connected: true, loading: false, error: None, generation: a.generation + 1 };
                });
                Ok(s)
            }
            Err(e) => {
                s.close();
                if matches!(e, TnError::BadApiKey | TnError::BadPassword | TnError::KeyExpired | TnError::Denied(_) | TnError::NeedsSignIn) {
                    remember_refused(&server.id, stored, e.clone());
                }
                Err(e)
            }
        }
    }

    fn open_socket(&self) -> Option<Arc<Socket>> {
        self.0.socket.lock().unwrap_or_else(|e| e.into_inner()).clone().filter(|s| s.is_open())
    }

    /// Waits up to `wait` for the connection to be open (starting it when needed).
    async fn ready(&self, wait: Duration) -> Result<Arc<Socket>, TnError> {
        if let Some(s) = self.open_socket() {
            return Ok(s);
        }
        self.start();
        let mut rx = self.watch();
        let waited = tokio::time::timeout(wait, async {
            loop {
                {
                    let a = rx.borrow_and_update();
                    if a.connected || a.error.as_ref().is_some_and(|e| e.needs_user()) {
                        return;
                    }
                }
                if rx.changed().await.is_err() {
                    return;
                }
            }
        })
        .await;
        if waited.is_err() {
            return Err(TnError::Unreachable("timeout".into()));
        }
        self.open_socket().ok_or_else(|| self.access().error.unwrap_or(TnError::Unreachable("closed".into())))
    }

    /// Calls `method` with positional `params` (a JSON array; a single value is wrapped) and returns
    /// its result. In read-only mode, anything that isn't a known read is refused before it's sent;
    /// while the app is locked nothing is sent at all.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, TnError> {
        self.call_timeout(method, params, CALL_TIMEOUT).await
    }

    /// Like [Connection::call] with its own answer timeout (long jobs, slow queries).
    pub async fn call_timeout(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, TnError> {
        if self.read_only() && !super::read_only_allows(method) {
            return Err(TnError::ReadOnly(method.to_string()));
        }
        if !(self.0.allowed)() {
            return Err(TnError::Locked);
        }
        let s = self.ready(WAIT_CONNECTED).await?;
        s.call(method, params, timeout).await
    }

    /// Live updates for `event` (e.g. `alert.list` or `reporting.realtime:{"interval":2}`) while the
    /// returned subscription lives. Subscribes again after every reconnect and unsubscribes when
    /// dropped. Nothing arrives while disconnected; an event this user may not see ends quietly.
    /// Call from a Tokio context (inside [crate::rt::forward]'s stream maker, for example).
    pub fn subscribe(&self, event: &str) -> Subscription {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let me = self.clone();
        let event = event.to_string();
        let current: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let cur2 = current.clone();
        let task = crate::rt::rt().spawn(async move {
            let short = event.split(':').next().unwrap_or("").to_string();
            let mut access = me.watch();
            loop {
                // Wait for a signed-in socket.
                let generation = loop {
                    let g = {
                        let a = access.borrow_and_update();
                        if a.connected { Some(a.generation) } else { None }
                    };
                    if let Some(g) = g {
                        break g;
                    }
                    if access.changed().await.is_err() {
                        return;
                    }
                };
                // Listen first, so nothing sent right after subscribing is missed.
                let mut events = me.0.events.subscribe();
                let id = me.call("core.subscribe", json!([event])).await.ok().map(|v| v.st()).filter(|s| !s.is_empty());
                let Some(id) = id else {
                    // Not allowed (or not on this version): wait for the next connection.
                    loop {
                        if access.changed().await.is_err() {
                            return;
                        }
                        if access.borrow().generation != generation {
                            break;
                        }
                    }
                    continue;
                };
                *cur2.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
                loop {
                    tokio::select! {
                        e = events.recv() => match e {
                            Ok(e) => {
                                if e.collection.split(':').next().unwrap_or("") == short && tx.send(e).is_err() {
                                    return;
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => {}
                            Err(_) => break,
                        },
                        c = access.changed() => {
                            if c.is_err() { return; }
                            if access.borrow().generation != generation || !access.borrow().connected { break; }
                        }
                        _ = tx.closed() => return,
                    }
                }
                *cur2.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
        });
        Subscription { rx, task, conn: self.clone(), current }
    }

    /// Opens a separate WebSocket to `path` on this server (e.g. `/websocket/shell`), with the same
    /// pinned certificate and the same plain-HTTP rules as the API connection.
    pub async fn open_ws(&self, path: &str) -> Result<(super::ws::Reader, super::ws::Sender), TnError> {
        if !(self.0.allowed)() {
            return Err(TnError::Locked);
        }
        let s = &self.0.server;
        let url = auth::socket_path(&s.url, s.http_accepted, path)?;
        super::ws::connect(&url, &s.cert_pin, 16 * 1024 * 1024).await
    }

    /// GETs `path` (the one-time address core.download returned, starting with "/") from this server,
    /// with the same pinned certificate as the API connection.
    pub async fn download(&self, path: &str) -> Result<Vec<u8>, TnError> {
        if !(self.0.allowed)() {
            return Err(TnError::Locked);
        }
        let s = &self.0.server;
        let base = url::Url::parse(&s.url).map_err(|_| TnError::InsecureAddress)?;
        if !(base.scheme() == "https" || (base.scheme() == "http" && s.http_accepted)) {
            return Err(TnError::InsecureAddress);
        }
        let url = format!("{}{}", s.url.trim_end_matches('/'), path);
        let client = super::http_client(&s.cert_pin, Some(120));
        let r = client.get(url).send().await.map_err(|e| TnError::from_reqwest(&e))?;
        if !r.status().is_success() {
            return Err(TnError::Call { errname: None, detail: Some(format!("HTTP {}", r.status().as_u16())) });
        }
        r.bytes().await.map(|b| b.to_vec()).map_err(|e| TnError::from_reqwest(&e))
    }
}

/// A live subscription ([Connection::subscribe]): a stream of events; unsubscribes when dropped.
pub struct Subscription {
    rx: tokio::sync::mpsc::UnboundedReceiver<RpcEvent>,
    task: tokio::task::JoinHandle<()>,
    conn: Connection,
    current: Arc<Mutex<Option<String>>>,
}

impl futures_util::Stream for Subscription {
    type Item = RpcEvent;
    fn poll_next(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<RpcEvent>> {
        self.rx.poll_recv(cx)
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.task.abort();
        if let Some(id) = self.current.lock().unwrap_or_else(|e| e.into_inner()).take() {
            if let Some(s) = self.conn.open_socket() {
                crate::rt::rt().spawn(async move {
                    let _ = s.call("core.unsubscribe", json!([id]), Duration::from_secs(10)).await;
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_sign_in_waits_for_a_new_one() {
        let refused = |id: &str, stored: &str| super::refused(id, stored, AuthMethod::ApiKey);
        assert!(refused("t-1", "old").is_none());
        remember_refused("t-1", "old".into(), TnError::KeyExpired);
        assert!(matches!(refused("t-1", "old"), Some(TnError::KeyExpired)));
        assert!(refused("t-1", "new").is_none() && refused("t-2", "old").is_none());
        // Known from an earlier process only.
        REFUSED.lock().unwrap().clear();
        assert!(matches!(refused("t-1", "old"), Some(TnError::BadApiKey)));
        forget_refused("t-1");
        assert!(refused("t-1", "old").is_none());
        // A code is wanted: only this process keeps quiet.
        remember_refused("t-3", "old".into(), TnError::NeedsSignIn);
        assert!(matches!(refused("t-3", "old"), Some(TnError::NeedsSignIn)));
        REFUSED.lock().unwrap().clear();
        assert!(refused("t-3", "old").is_none());
    }
}

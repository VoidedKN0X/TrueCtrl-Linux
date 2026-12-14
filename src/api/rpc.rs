// SPDX-License-Identifier: GPL-3.0-only
//! One JSON-RPC 2.0 WebSocket connection to TrueNAS (RpcSocket.kt). Calls can run concurrently; each
//! waits for the response with its id. Subscription updates (`collection_update`, `notify_unsubscribed`)
//! go out on a broadcast channel. Nothing is logged: requests carry API keys and passwords.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot};

use super::ws::{self, Message};
use super::{J, TnError};

/// The largest message accepted. Big query results are a few MB at most.
const MAX_MESSAGE: usize = 32 * 1024 * 1024;
const METHOD_NOT_FOUND: i64 = -32601;

/// A change pushed by TrueNAS for a subscription, or the end of one (`msg` = "unsubscribed").
#[derive(Clone, Debug)]
pub struct Event {
    pub collection: String,
    /// "added", "changed", "removed" or "unsubscribed".
    pub msg: String,
    #[allow(dead_code)]
    pub id: Value,
    pub fields: Value,
}

type Pending = Arc<Mutex<HashMap<String, (String, oneshot::Sender<Result<Value, TnError>>)>>>;

pub struct Socket {
    tx: ws::Sender,
    next_id: AtomicU64,
    pending: Pending,
    closed: Arc<AtomicBool>,
    ended: tokio::sync::watch::Receiver<Option<TnError>>,
    pub secure: bool,
}

impl Socket {
    /// Opens `url` (wss://…/api/current) and starts reading. `events` receives subscription updates.
    pub async fn open(url: &str, pin: &str, events: broadcast::Sender<Event>) -> Result<Arc<Socket>, TnError> {
        let (mut reader, tx) = ws::connect(url, pin, MAX_MESSAGE).await?;
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let (end_tx, end_rx) = tokio::sync::watch::channel(None);
        let (p2, c2, tx2) = (pending.clone(), closed.clone(), tx.clone());
        tokio::spawn(async move {
            // A ping every 30 s, so a dead connection (Wi-Fi gone, TrueNAS rebooting) is noticed.
            let mut ping = tokio::time::interval(Duration::from_secs(30));
            ping.tick().await;
            let mut missed = 0u32;
            loop {
                tokio::select! {
                    m = reader.next() => match m {
                        Message::Text(t) => { missed = 0; handle(&t, &p2, &events) }
                        Message::Binary(b) => { missed = 0; handle(&String::from_utf8_lossy(&b), &p2, &events) }
                        Message::Pong => missed = 0,
                        Message::Close => break,
                    },
                    _ = ping.tick() => {
                        missed += 1;
                        // Three pings (90 s) without any answer: the connection is gone.
                        if missed > 3 || !tx2.ping() { break; }
                    }
                }
            }
            c2.store(true, Ordering::SeqCst);
            tx2.close();
            let waiting: Vec<_> = p2.lock().map(|mut p| p.drain().collect()).unwrap_or_default();
            for (_, (_, w)) in waiting {
                let _ = w.send(Err(TnError::Unreachable("closed".into())));
            }
            let _ = end_tx.send(Some(TnError::Unreachable("closed".into())));
        });
        Ok(Arc::new(Socket { tx, next_id: AtomicU64::new(1), pending, closed, ended: end_rx, secure: url.starts_with("wss://") }))
    }

    pub fn is_open(&self) -> bool {
        !self.closed.load(Ordering::SeqCst)
    }

    /// Waits until the connection ends and returns why.
    pub async fn closed(&self) -> TnError {
        let mut rx = self.ended.clone();
        loop {
            if let Some(e) = rx.borrow().clone() {
                return e;
            }
            if rx.changed().await.is_err() {
                return TnError::Unreachable("closed".into());
            }
        }
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.tx.close();
    }

    /// Calls `method` with positional `params` (a JSON array) and returns its `result`.
    pub async fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, TnError> {
        if !self.is_open() {
            return Err(TnError::Unreachable("closed".into()));
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst).to_string();
        let (tx, rx) = oneshot::channel();
        if let Ok(mut p) = self.pending.lock() {
            p.insert(id.clone(), (method.to_string(), tx));
        }
        let params = if params.is_array() { params } else if params.is_null() { json!([]) } else { json!([params]) };
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if !self.tx.text(msg.to_string()) {
            self.forget(&id);
            return Err(TnError::Unreachable("closed".into()));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(TnError::Unreachable("closed".into())),
            Err(_) => {
                self.forget(&id);
                Err(TnError::Unreachable("timeout".into()))
            }
        }
    }

    fn forget(&self, id: &str) {
        if let Ok(mut p) = self.pending.lock() {
            p.remove(id);
        }
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.tx.close();
    }
}

fn handle(text: &str, pending: &Pending, events: &broadcast::Sender<Event>) {
    let Ok(root) = serde_json::from_str::<Value>(text) else { return };
    let id = match root.g("id") {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    };
    if let Some(id) = id {
        let Some((method, waiter)) = pending.lock().ok().and_then(|mut p| p.remove(&id)) else { return };
        let error = root.g("error");
        let _ = waiter.send(if error.is_object() { Err(error_from(error, &method)) } else { Ok(root.g("result").clone()) });
        return;
    }
    let params = root.g("params");
    match root.g("method").s() {
        Some("collection_update") => {
            let _ = events.send(Event { collection: params.g("collection").st(), msg: params.g("msg").st(), id: params.g("id").clone(), fields: params.g("fields").clone() });
        }
        Some("notify_unsubscribed") => {
            let _ = events.send(Event { collection: params.g("collection").st(), msg: "unsubscribed".into(), id: Value::Null, fields: Value::Null });
        }
        _ => {}
    }
}

/// Turns a JSON-RPC error into a [TnError]. TrueNAS puts its own error in `data`:
/// `{error: errno, errname: "EACCES", reason: "...", extra: [...]}`.
pub fn error_from(error: &Value, method: &str) -> TnError {
    let code = error.g("code").i();
    let data = error.g("data");
    let errname = data.g("errname").s().map(str::to_string);
    let reason = data.g("reason").s().map(|r| r.trim().to_string()).filter(|r| !r.is_empty()).or_else(|| error.g("message").s().map(str::to_string));
    if code == Some(METHOD_NOT_FOUND) {
        return TnError::MethodMissing(method.to_string());
    }
    match errname.as_deref() {
        Some("EACCES") | Some("EPERM") => TnError::Forbidden(reason),
        Some("ENOTAUTHENTICATED") => TnError::NotAuthenticated,
        _ => TnError::Call { errname, detail: reason },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors() {
        let e = error_from(&json!({"code": -32601, "message": "Method not found"}), "x.y");
        assert!(matches!(e, TnError::MethodMissing(m) if m == "x.y"));
        let e = error_from(&json!({"code": -32001, "message": "x", "data": {"errname": "EACCES", "reason": "Not allowed"}}), "a");
        assert!(matches!(e, TnError::Forbidden(Some(r)) if r == "Not allowed"));
        let e = error_from(&json!({"code": -32001, "message": "boom", "data": {"errname": "EINVAL", "reason": " "}}), "a");
        assert!(matches!(e, TnError::Call { errname: Some(n), detail: Some(d) } if n == "EINVAL" && d == "boom"));
    }
}

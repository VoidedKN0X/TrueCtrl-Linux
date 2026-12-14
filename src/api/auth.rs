// SPDX-License-Identifier: GPL-3.0-only
//! Finding and signing in to a TrueNAS server (TnAuth.kt): the version check (no login needed),
//! auth.login_ex with an API key or a password (plus a one-time password), and what the user may do
//! afterwards. Only the JSON-RPC WebSocket API is used; the REST API is never called with credentials.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Value, json};

use super::caps::{Capabilities, NAMESPACES, TnVersion};
use super::rpc::Socket;
use super::{J, TnError};

const CALL: Duration = Duration::from_secs(60);
/// Never read more than this of whatever the address answers to the version check.
const MAX_PROBE_BYTES: usize = 64 * 1024;

/// The answer to a sign-in: done, or TrueNAS wants a one-time password next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginResult {
    Success,
    OtpRequired,
}

/// `base` parsed: https://, or http:// only when the user accepted plain HTTP for it.
fn checked_base(base: &str, allow_http: bool) -> Result<url::Url, TnError> {
    let u = url::Url::parse(base).map_err(|_| TnError::InsecureAddress)?;
    match u.scheme() {
        "https" => Ok(u),
        "http" if allow_http => Ok(u),
        _ => Err(TnError::InsecureAddress),
    }
}

/// GET /api/versions lists the API versions the server offers and needs no login. It shows the
/// address is a TrueNAS with the JSON-RPC API, and whether its certificate is trusted, before anything
/// secret is sent. Redirects are never followed.
pub async fn probe(base: &str, pin: &str, allow_http: bool) -> Result<Vec<String>, TnError> {
    let mut u = checked_base(base, allow_http)?;
    u.set_path("/api/versions");
    let https = u.scheme() == "https";
    let client = super::http_client(pin, Some(20));
    let resp = client.get(u).send().await.map_err(|e| TnError::from_reqwest(&e))?;
    let code = resp.status().as_u16();
    let location = resp.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let mut body = Vec::new();
    let mut resp = resp;
    while let Ok(Some(chunk)) = resp.chunk().await {
        body.extend_from_slice(&chunk);
        if body.len() >= MAX_PROBE_BYTES {
            body.truncate(MAX_PROBE_BYTES);
            break;
        }
    }
    let text = String::from_utf8_lossy(&body).to_string();
    match code {
        200..=299 => {
            let v: Value = serde_json::from_str(&text).map_err(|_| TnError::NotTrueNas(Some(format!("HTTP {code}, {}", describe(&ctype, &text)))))?;
            if !v.is_array() {
                return Err(TnError::NotTrueNas(Some(format!("HTTP {code}, {}", describe(&ctype, &text)))));
            }
            Ok(v.arr().iter().filter_map(|x| x.s().map(str::to_string)).collect())
        }
        300..=399 => {
            // TrueNAS with "Web Interface HTTP -> HTTPS Redirect" answers every plain HTTP request with
            // a redirect to https://. Not followed: the user switches the address to https:// themselves.
            if !https && location.to_lowercase().starts_with("https://") {
                return Err(TnError::RedirectsToHttps);
            }
            // TrueNAS 24.10 and older have no /api route: their web server redirects to the web UI.
            if location.contains("/ui") {
                return Err(TnError::RestOnly);
            }
            Err(TnError::NotTrueNas(Some(format!("HTTP {code} → {}", if location.is_empty() { "?" } else { &location }))))
        }
        // A reverse proxy answers 502/503/504 while TrueNAS itself is down or rebooting.
        500..=599 => Err(TnError::Unreachable(format!("HTTP {code}"))),
        // No /api/versions: an older TrueNAS that only has the REST API, or not TrueNAS at all.
        404 => Err(TnError::RestOnly),
        _ => Err(TnError::NotTrueNas(Some(format!("HTTP {code}")))),
    }
}

/// A short, safe description of an unexpected answer, shown in the error to help find the cause.
fn describe(content_type: &str, text: &str) -> String {
    let t = content_type.split(';').next().unwrap_or("").trim();
    let t = if t.is_empty() { "no content type" } else { t };
    let start: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(40).collect();
    if start.is_empty() { format!("{t}, empty") } else { format!("{t}: {start}…") }
}

/// The newest API version the server offers.
pub fn newest(versions: &[String]) -> Option<TnVersion> {
    versions.iter().filter_map(|v| TnVersion::parse(v)).fold(None, |best: Option<TnVersion>, v| match best {
        Some(b) if b >= v => Some(b),
        _ => Some(v),
    })
}

/// Fails with [TnError::Unsupported] when the server is older than TrueCtrl supports.
pub fn require_supported(versions: &[String]) -> Result<TnVersion, TnError> {
    let n = newest(versions).ok_or_else(|| TnError::NotTrueNas(Some(format!("versions: {}", if versions.is_empty() { "none".to_string() } else { versions.join(", ") }))))?;
    if n < TnVersion::minimum() {
        return Err(TnError::Unsupported(n.label));
    }
    Ok(n)
}

/// The WebSocket address for `base`: always the server's current API version. wss:// for https://;
/// ws:// only for an http:// address the user accepted, never as a fallback.
pub fn socket_url(base: &str, allow_http: bool) -> Result<String, TnError> {
    socket_path(base, allow_http, "/api/current")
}

/// ws(s)://<host><path> for `base`, with the same rules as [socket_url].
pub fn socket_path(base: &str, allow_http: bool, path: &str) -> Result<String, TnError> {
    let u = checked_base(base, allow_http)?;
    let scheme = if u.scheme() == "https" { "wss" } else { "ws" };
    let host = u.host_str().unwrap_or("");
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    Ok(format!("{scheme}://{host}{port}{path}"))
}

/// Signs in with an API key, only on an encrypted socket: TrueNAS revokes an API key used over an
/// insecure transport, so on ws:// the key is never sent.
pub async fn login_api_key(s: &Socket, username: &str, api_key: &str) -> Result<LoginResult, TnError> {
    if !s.secure {
        return Err(TnError::ApiKeyOverHttp);
    }
    let r = s.call("auth.login_ex", json!([{"mechanism": "API_KEY_PLAIN", "username": username, "api_key": api_key}]), CALL).await?;
    interpret(&r, true)
}

pub async fn login_password(s: &Socket, username: &str, password: &str) -> Result<LoginResult, TnError> {
    let r = s.call("auth.login_ex", json!([{"mechanism": "PASSWORD_PLAIN", "username": username, "password": password}]), CALL).await?;
    interpret(&r, false)
}

/// Answers OTP_REQUIRED with the 6-digit code from the user's authenticator app.
pub async fn continue_otp(s: &Socket, code: &str) -> Result<LoginResult, TnError> {
    let digits: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
    let r = s.call("auth.login_ex_continue", json!([{"mechanism": "OTP_TOKEN", "otp_token": digits}]), CALL).await?;
    match interpret(&r, false) {
        Err(TnError::BadPassword) => Err(TnError::BadOtp),
        other => other,
    }
}

fn interpret(r: &Value, api_key: bool) -> Result<LoginResult, TnError> {
    match r.g("response_type").s() {
        Some("SUCCESS") => Ok(LoginResult::Success),
        Some("OTP_REQUIRED") => Ok(LoginResult::OtpRequired),
        Some("AUTH_ERR") => Err(if api_key { TnError::BadApiKey } else { TnError::BadPassword }),
        Some("EXPIRED") => Err(if api_key { TnError::KeyExpired } else { TnError::Denied(None) }),
        Some("DENIED") => Err(TnError::Denied(None)),
        // HA systems may redirect to the other controller; TrueCtrl doesn't follow redirects.
        Some("REDIRECT") => Err(TnError::Denied(Some(r.g("urls").arr().iter().filter_map(|u| u.s()).collect::<Vec<_>>().join(", ")))),
        other => Err(TnError::Call { errname: None, detail: other.map(str::to_string) }),
    }
}

struct Remembered {
    fingerprint: String,
    methods: HashSet<String>,
}

/// Method lists by saved server id, in memory only: reused on the next connect while the server
/// reports exactly the same version and this user the same roles.
static METHODS: Mutex<Option<HashMap<String, Remembered>>> = Mutex::new(None);

/// Forgets the remembered method list of a server, so the next connect reads it again (Retry).
pub fn forget_methods(cache_key: &str) {
    if let Ok(mut m) = METHODS.lock() {
        if let Some(map) = m.as_mut() {
            map.remove(cache_key);
        }
    }
}

/// After signing in: the user's roles (auth.me), the methods it may call in the namespaces the app
/// uses (core.get_methods), and the exact version (system.version).
pub async fn capabilities(s: &Socket, api_version: Option<TnVersion>, cache_key: Option<&str>) -> Capabilities {
    let me = s.call("auth.me", json!([]), CALL);
    let version = s.call("system.version", json!([]), CALL);
    let (me, version) = tokio::join!(me, version);
    let me = me.unwrap_or(Value::Null);
    let version_text = version.ok().map(|v| v.st()).unwrap_or_default();
    let privilege = me.g("privilege");
    let roles: HashSet<String> = privilege.g("roles").arr().iter().filter_map(|r| r.s().map(str::to_string)).collect();
    let web_shell = privilege.g("web_shell").b().unwrap_or(false);
    let fingerprint = if version_text.is_empty() || roles.is_empty() {
        None
    } else {
        let mut r: Vec<_> = roles.iter().cloned().collect();
        r.sort();
        Some(format!("{version_text}|{}|{web_shell}", r.join(",")))
    };
    let remembered = cache_key.and_then(|k| {
        METHODS.lock().ok().and_then(|m| m.as_ref().and_then(|map| map.get(k).filter(|r| Some(&r.fingerprint) == fingerprint.as_ref()).map(|r| r.methods.clone())))
    });
    let methods = match remembered {
        Some(m) => m,
        None => {
            let (methods, complete) = read_methods(s).await;
            if let Some(k) = cache_key {
                if let Ok(mut m) = METHODS.lock() {
                    let map = m.get_or_insert_with(HashMap::new);
                    // Only a complete list is remembered: one cut short by a dropped connection is read again.
                    match &fingerprint {
                        Some(fp) if complete && !methods.is_empty() => {
                            map.insert(k.to_string(), Remembered { fingerprint: fp.clone(), methods: methods.clone() });
                        }
                        _ => {
                            map.remove(k);
                        }
                    }
                }
            }
            methods
        }
    };
    Capabilities { version: TnVersion::parse(&version_text).or(api_version), methods, roles, web_shell }
}

/// core.get_methods for every namespace the app uses. The flag is false when a namespace couldn't be
/// read because the connection dropped or timed out (the list is then incomplete).
async fn read_methods(s: &Socket) -> (HashSet<String>, bool) {
    let calls = NAMESPACES.iter().map(|ns| s.call("core.get_methods", json!([ns]), CALL));
    let answers = futures_util::future::join_all(calls).await;
    let mut out = HashSet::new();
    let mut complete = true;
    for a in answers {
        match a {
            Ok(v) => {
                if let Some(o) = v.as_object() {
                    out.extend(o.keys().cloned());
                }
            }
            Err(TnError::Unreachable(_)) => complete = false,
            Err(_) => {}
        }
    }
    (out, complete)
}

/// system.info, or None when this user can't read it.
pub async fn system_info(s: &Socket) -> Option<Value> {
    s.call("system.info", json!([]), CALL).await.ok().filter(|v| v.is_object())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_urls() {
        let v = vec!["v25.04.0".to_string(), "v25.10.1".to_string()];
        assert_eq!(newest(&v).unwrap().label, "25.10.1");
        assert!(matches!(require_supported(&["v24.10".to_string()]), Err(TnError::Unsupported(_))));
        assert!(matches!(require_supported(&[]), Err(TnError::NotTrueNas(_))));
        assert_eq!(socket_url("https://nas.lan", false).unwrap(), "wss://nas.lan/api/current");
        assert_eq!(socket_url("https://nas.lan:8443", false).unwrap(), "wss://nas.lan:8443/api/current");
        assert!(matches!(socket_url("http://nas.lan", false), Err(TnError::InsecureAddress)));
        assert_eq!(socket_url("http://nas.lan", true).unwrap(), "ws://nas.lan/api/current");
    }
}

/// Against the mock server (truenas-mock on 127.0.0.1:18080): cargo test -- --ignored mock
#[cfg(test)]
mod mock {
    use super::*;

    #[test]
    #[ignore]
    fn mock_sign_in() {
        crate::rt::rt().block_on(async {
            let v = probe("http://127.0.0.1:18080", "", true).await.expect("probe");
            let newest = require_supported(&v).expect("supported");
            assert_eq!(newest.label, "25.10.1");
            let (tx, mut rx) = tokio::sync::broadcast::channel(16);
            let s = Socket::open(&socket_url("http://127.0.0.1:18080", true).unwrap(), "", tx).await.expect("socket");
            assert!(matches!(login_api_key(&s, "x", "1-mockkey").await, Err(TnError::ApiKeyOverHttp)));
            assert!(matches!(login_password(&s, "truectrl", "nope").await, Err(TnError::BadPassword)));
            assert_eq!(login_password(&s, "truectrl", "secret").await.unwrap(), LoginResult::Success);
            let (tx3, _) = tokio::sync::broadcast::channel(16);
            let s3 = Socket::open(&socket_url("http://127.0.0.1:18080", true).unwrap(), "", tx3).await.expect("socket");
            assert_eq!(login_password(&s3, "otp", "secret").await.unwrap(), LoginResult::OtpRequired);
            assert!(matches!(continue_otp(&s3, "111111").await, Err(TnError::BadOtp)));
            assert_eq!(continue_otp(&s3, "123 456").await.unwrap(), LoginResult::Success);
            let caps = capabilities(&s, Some(newest), Some("t")).await;
            assert!(caps.is_full_admin());
            assert!(caps.has("system.info"));
            let info = system_info(&s).await.expect("info");
            assert_eq!(info.g("hostname").st(), "truenas");
            let id = s.call("core.subscribe", json!(["reporting.realtime:{\"interval\":2}"]), CALL).await.unwrap();
            assert!(id.is_string());
            let e = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap();
            assert!(e.collection.starts_with("reporting.realtime"));
            assert!(e.fields.at("cpu.cpu.usage").f().is_some());
            // TLS: the self-signed certificate is refused until pinned.
            let r = probe("https://127.0.0.1:18443", "", false).await;
            assert!(matches!(r, Err(TnError::UntrustedCertificate)), "{r:?}");
            let cert = crate::api::tls::fetch_cert("https://127.0.0.1:18443").expect("cert");
            assert!(probe("https://127.0.0.1:18443", &cert.sha256, false).await.is_ok());
            let (tx2, _) = tokio::sync::broadcast::channel(16);
            let s2 = Socket::open(&socket_url("https://127.0.0.1:18443", false).unwrap(), &cert.sha256, tx2).await.expect("tls socket");
            assert_eq!(login_api_key(&s2, "x", "1-mockkey").await.unwrap(), LoginResult::Success);
        });
    }
}

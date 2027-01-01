// SPDX-License-Identifier: GPL-3.0-only
//! TrueNAS through its versioned JSON-RPC 2.0 WebSocket API only (wss://<host>/api/current), never the
//! REST API (deprecated since 25.04, gone in 26). One signed-in socket per active server ([conn]),
//! errors sorted into what the user can act on ([TnError]), lenient JSON readers ([J]), and the
//! compatibility layer ([Capabilities]) that picks the method names this TrueNAS version uses.
//!
//! Every call goes through [conn::Connection::call]: read-only mode refuses anything that isn't a known
//! read ([read_only_allows]) before it's sent, and nothing is sent while the app is locked. Redirects
//! are never followed, and plain HTTP is only used for a server whose http:// address was accepted
//! after a warning, and never with an API key (TrueNAS revokes a key that arrives unencrypted).

pub mod accounts;
pub mod admin;
pub mod apps;
pub mod auth;
pub mod caps;
pub mod conn;
pub mod dial;
pub mod jobs;
pub mod overview;
pub mod protection;
pub mod rpc;
pub mod sharing;
pub mod storage;
pub mod system;
pub mod tls;
pub mod ws;

use std::time::Duration;

use serde_json::Value;

pub use caps::{Capabilities, TnVersion, UpdateApi};
pub use conn::{Access, Connection, RpcEvent};

pub const USER_AGENT: &str = concat!("TrueCtrl/", env!("CARGO_PKG_VERSION"), " (Linux)");

/// Everything that can go wrong talking to TrueNAS, sorted into what the user can act on (TnError.kt).
/// The UI turns these into messages ([crate::ui::util::error_message]); `detail` is TrueNAS's own
/// wording when it gave one.
#[derive(Debug, Clone)]
pub enum TnError {
    /// No route, DNS failure, refused, timed out, or the connection dropped.
    Unreachable(String),
    /// The certificate isn't trusted by the phone and hasn't been pinned.
    UntrustedCertificate,
    /// The server now presents a different certificate from the pinned one.
    PinMismatch,
    /// The address answered, but not like a TrueNAS server (e.g. a reverse proxy page).
    NotTrueNas(Option<String>),
    /// No JSON-RPC API: an older TrueNAS that only has the REST API, or not TrueNAS.
    RestOnly,
    /// A TrueNAS version older than TrueCtrl supports.
    Unsupported(String),
    /// TrueNAS rejected the API key (wrong, revoked, or for another user).
    BadApiKey,
    /// The API key has expired.
    KeyExpired,
    /// Wrong username or password.
    BadPassword,
    /// The one-time password wasn't accepted.
    BadOtp,
    /// The account exists but may not sign in (disabled, no web UI access, or locked out).
    Denied(Option<String>),
    /// A password session with a one-time password ended; the user has to sign in again.
    NeedsSignIn,
    /// The phone's keyring doesn't answer, so the saved sign-in can't be read now. (That isn't a session that ended.)
    KeyringSilent,
    /// The saved sign-in is damaged: nothing was sent.
    SignInDamaged,
    /// The connection isn't signed in (any more).
    NotAuthenticated,
    /// Signed in, but this user lacks the role for this call.
    Forbidden(Option<String>),
    /// The method doesn't exist on this TrueNAS version.
    MethodMissing(String),
    /// Any other error from TrueNAS (`errname` like EINVAL or ENOENT).
    Call { errname: Option<String>, detail: Option<String> },
    /// Read-only mode is on and `method` could change something, so it was never sent.
    ReadOnly(String),
    /// The address is plain http:// and the user hasn't accepted the HTTP warning: nothing is sent.
    InsecureAddress,
    /// An API key would be sent over plain HTTP; never done.
    ApiKeyOverHttp,
    /// The http:// address answered with a redirect to HTTPS. Never followed.
    RedirectsToHttps,
    /// TrueCtrl is locked: nothing is sent until it's unlocked.
    Locked,
}

impl From<crate::data::servers::Unread> for TnError {
    fn from(u: crate::data::servers::Unread) -> Self {
        use crate::data::servers::Unread;
        match u {
            Unread::Silent => TnError::KeyringSilent,
            Unread::Locked => TnError::Locked,
            Unread::Damaged => TnError::SignInDamaged,
        }
    }
}

impl std::fmt::Display for TnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Plain words for logs and debugging; screens show crate::ui::util::error_message instead.
        match self {
            TnError::Unreachable(d) => write!(f, "unreachable: {d}"),
            TnError::UntrustedCertificate => f.write_str("untrusted certificate"),
            TnError::PinMismatch => f.write_str("certificate changed"),
            TnError::NotTrueNas(d) => write!(f, "not TrueNAS {}", d.clone().unwrap_or_default()),
            TnError::RestOnly => f.write_str("REST API only"),
            TnError::Unsupported(v) => write!(f, "unsupported version {v}"),
            TnError::BadApiKey => f.write_str("API key rejected"),
            TnError::KeyExpired => f.write_str("API key expired"),
            TnError::BadPassword => f.write_str("wrong password"),
            TnError::BadOtp => f.write_str("wrong one-time password"),
            TnError::Denied(d) => write!(f, "denied {}", d.clone().unwrap_or_default()),
            TnError::NeedsSignIn => f.write_str("needs sign-in"),
            TnError::SignInDamaged => f.write_str("the saved sign-in is damaged"),
            TnError::KeyringSilent => f.write_str("the keyring doesn't answer"),
            TnError::NotAuthenticated => f.write_str("not authenticated"),
            TnError::Forbidden(d) => write!(f, "forbidden {}", d.clone().unwrap_or_default()),
            TnError::MethodMissing(m) => write!(f, "no method {m}"),
            TnError::Call { errname, detail } => write!(f, "{} {}", errname.clone().unwrap_or_default(), detail.clone().unwrap_or_default()),
            TnError::ReadOnly(m) => write!(f, "read-only: {m}"),
            TnError::InsecureAddress => f.write_str("insecure address"),
            TnError::ApiKeyOverHttp => f.write_str("API key over HTTP"),
            TnError::RedirectsToHttps => f.write_str("redirects to HTTPS"),
            TnError::Locked => f.write_str("locked"),
        }
    }
}
impl std::error::Error for TnError {}

impl TnError {
    /// Errors that retrying on its own can't fix: the user has to change something first.
    pub fn needs_user(&self) -> bool {
        matches!(
            self,
            TnError::UntrustedCertificate
                | TnError::PinMismatch
                | TnError::NotTrueNas(_)
                | TnError::RestOnly
                | TnError::Unsupported(_)
                | TnError::BadApiKey
                | TnError::KeyExpired
                | TnError::BadPassword
                | TnError::BadOtp
                | TnError::Denied(_)
                | TnError::NeedsSignIn
                | TnError::SignInDamaged
                | TnError::InsecureAddress
                | TnError::ApiKeyOverHttp
                | TnError::RedirectsToHttps
        )
    }

    /// A TrueNAS error with its own text (for jobs that failed).
    pub fn call(detail: impl Into<String>) -> TnError {
        TnError::Call { errname: None, detail: Some(detail.into()) }
    }

    /// Sorts a network-level failure from reqwest.
    pub fn from_reqwest(e: &reqwest::Error) -> TnError {
        if let Some(t) = tls_problem(e) {
            return t;
        }
        TnError::Unreachable(if e.is_timeout() { "timeout".into() } else if e.is_connect() { "connect".into() } else { "io".into() })
    }

    /// Sorts an I/O failure (the WebSocket).
    pub fn from_io(e: &std::io::Error) -> TnError {
        if let Some(inner) = e.get_ref() {
            if let Some(t) = tls_problem(inner) {
                return t;
            }
        }
        TnError::Unreachable(e.kind().to_string())
    }
}

/// A certificate problem somewhere in `e`'s causes.
pub fn tls_problem(e: &(dyn std::error::Error + 'static)) -> Option<TnError> {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(c) = cur {
        let text = c.to_string();
        if text.contains(tls::PIN_MISMATCH) {
            return Some(TnError::PinMismatch);
        }
        if let Some(r) = c.downcast_ref::<rustls::Error>() {
            return Some(match r {
                rustls::Error::General(g) if g.contains(tls::PIN_MISMATCH) => TnError::PinMismatch,
                rustls::Error::InvalidCertificate(_) => TnError::UntrustedCertificate,
                _ => TnError::Unreachable("tls".into()),
            });
        }
        if text.contains("invalid peer certificate") || text.contains("UnknownIssuer") {
            return Some(TnError::UntrustedCertificate);
        }
        cur = c.source();
    }
    None
}

/// An HTTP client for one server: the system's trusted certificates plus its pinned one, no redirects.
pub fn http_client(pin: &str, read_timeout: Option<u64>) -> reqwest::Client {
    let mut b = reqwest::Client::builder()
        // (No Referer: after a redirect it would give the full address here to the other server.)
        .referer(false)
        .use_preconfigured_tls(tls::client_config(if pin.is_empty() { None } else { Some(pin.to_string()) }))
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none());
    if let Some(t) = read_timeout {
        b = b.read_timeout(Duration::from_secs(t));
    }
    b.build().expect("http client")
}

// ---------------------------------------------------------------- read-only gate

/// Reads whose names don't follow the patterns in [read_only_allows] (ReadOnlyGate.kt).
const READ_METHODS: &[&str] = &[
    "auth.me",
    "core.get_methods",
    "core.ping",
    // Subscribing only asks TrueNAS to push changes; it changes nothing on the server.
    "core.subscribe",
    "core.unsubscribe",
    // 25.04's update check: asks the update server, changes nothing.
    "update.check_available",
    "alert.list",
    // Sends a test alert through an alert service; changes nothing.
    "alertservice.test",
    // What deleting a dataset would affect (shown before asking).
    "pool.dataset.snapshot_count",
    "pool.dataset.attachments",
    "pool.dataset.processes",
    // The app catalog.
    "app.available",
    "app.categories",
    "app.used_ports",
    "catalog.get_app_details",
    "sharing.smb.presets",
    "pool.is_upgraded",
    "iscsi.global.sessions",
    "core.get_jobs",
    "disk.temperatures",
    "disk.temperature_agg",
    "reporting.get_data",
    "reporting.graphs",
    "reporting.netdata_get_data",
    "reporting.netdata_graphs",
    "smart.test.results",
    "disk.smart_attributes",
];

/// Last name segments that only read: `<namespace>.query`, `.get_instance`, `.config` and so on.
const READ_SUFFIXES: &[&str] = &["query", "get_instance", "config", "info", "version", "status", "details", "summary"];

/// The central read-only check. It fails closed: only methods known to just read are let through.
pub fn read_only_allows(method: &str) -> bool {
    READ_METHODS.contains(&method) || READ_SUFFIXES.contains(&method.rsplit('.').next().unwrap_or(""))
}

// ---------------------------------------------------------------- lenient JSON

static NULL: Value = Value::Null;

/// Lenient readers (TnJson.kt): a missing, null or differently typed field gives None or a default
/// instead of an error, so a new or changed TrueNAS field never breaks a screen.
pub trait J {
    /// The field `k` of an object (Null when missing or not an object).
    fn g(&self, k: &str) -> &Value;
    /// Follows dotted keys: `v.at("status.state")`.
    fn at(&self, path: &str) -> &Value;
    fn s(&self) -> Option<&str>;
    /// The text, or "" (numbers and booleans are shown as text).
    fn st(&self) -> String;
    fn i(&self) -> Option<i64>;
    fn f(&self) -> Option<f64>;
    fn b(&self) -> Option<bool>;
    /// The items of an array (empty when not an array).
    fn arr(&self) -> &[Value];
    /// A TrueNAS dataset or pool property: `{"parsed": …, "rawvalue": …, "value": …}` → its parsed value
    /// (or the value itself when it's not such an object).
    #[allow(dead_code)]
    fn parsed(&self) -> &Value;
    /// A time as Unix milliseconds: `{"$date": ms}`, seconds or milliseconds, or an ISO-8601 text.
    fn epoch_ms(&self) -> Option<i64>;
}

impl J for Value {
    fn g(&self, k: &str) -> &Value {
        self.as_object().and_then(|o| o.get(k)).unwrap_or(&NULL)
    }
    fn at(&self, path: &str) -> &Value {
        path.split('.').fold(self, |v, k| v.g(k))
    }
    fn s(&self) -> Option<&str> {
        self.as_str()
    }
    fn st(&self) -> String {
        match self {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => String::new(),
        }
    }
    fn i(&self) -> Option<i64> {
        match self {
            Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
            _ => None,
        }
    }
    fn f(&self) -> Option<f64> {
        match self {
            Value::Number(n) => n.as_f64(),
            _ => None,
        }
    }
    fn b(&self) -> Option<bool> {
        self.as_bool()
    }
    fn arr(&self) -> &[Value] {
        self.as_array().map(|a| a.as_slice()).unwrap_or(&[])
    }
    fn parsed(&self) -> &Value {
        match self.as_object() {
            Some(o) if o.contains_key("parsed") || o.contains_key("rawvalue") || o.contains_key("value") => {
                o.get("parsed").filter(|v| !v.is_null()).or_else(|| o.get("value")).unwrap_or(&NULL)
            }
            _ => self,
        }
    }
    fn epoch_ms(&self) -> Option<i64> {
        if let Some(d) = self.g("$date").i() {
            return Some(d);
        }
        match self {
            Value::Number(_) => self.i().map(|n| if n < 100_000_000_000 { n * 1000 } else { n }),
            Value::String(s) => iso_ms(s),
            _ => None,
        }
    }
}

/// "2025-04-01T12:30:00Z", "2025-04-01T12:30:00.123+02:00" or "2025-04-01 12:30:00" (UTC) → Unix ms.
pub fn iso_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !(b[10] == b'T' || b[10] == b' ') {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r).and_then(|x| x.parse::<i64>().ok());
    let (y, mo, d, h, mi, se) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    let mut rest = &s[19..];
    let mut ms = 0i64;
    if let Some(frac) = rest.strip_prefix('.') {
        let digits: String = frac.chars().take_while(|c| c.is_ascii_digit()).collect();
        rest = &frac[digits.len()..];
        let mut d3 = digits.chars().take(3).collect::<String>();
        while d3.len() < 3 {
            d3.push('0');
        }
        ms = d3.parse().unwrap_or(0);
    }
    let offset_min = match rest {
        "" | "Z" | "z" => 0,
        r if r.len() >= 6 && (r.starts_with('+') || r.starts_with('-')) => {
            let sign = if r.starts_with('-') { -1 } else { 1 };
            sign * (r[1..3].parse::<i64>().ok()? * 60 + r[4..6].parse::<i64>().ok()?)
        }
        _ => return None,
    };
    // Days from the civil date (Howard Hinnant's algorithm).
    let (yy, mm) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = if yy >= 0 { yy } else { yy - 399 } / 400;
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(((days * 86400 + h * 3600 + mi * 60 + se) - offset_min * 60) * 1000 + ms)
}


#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lenient() {
        let v = json!({"a": {"b": 3, "c": "x", "d": 2.5}, "p": {"parsed": 7, "rawvalue": "7"}});
        assert_eq!(v.at("a.b").i(), Some(3));
        assert_eq!(v.at("a.d").i(), Some(2));
        assert_eq!(v.at("a.c").st(), "x");
        assert_eq!(v.at("a.zz").st(), "");
        assert!(v.g("nope").arr().is_empty());
        assert_eq!(v.g("p").parsed().i(), Some(7));
        assert_eq!(v.at("a.b").parsed().i(), Some(3));
        assert_eq!(json!({"$date": 1700000000000i64}).epoch_ms(), Some(1700000000000));
        assert_eq!(json!(1700000000).epoch_ms(), Some(1700000000000));
        assert_eq!(json!("1970-01-02T00:00:00Z").epoch_ms(), Some(86400000));
        assert_eq!(json!("2024-03-01T01:00:00.5+01:00").epoch_ms(), Some(1709251200500));
    }

    #[test]
    fn gate() {
        assert!(read_only_allows("pool.query"));
        assert!(read_only_allows("pool.dataset.get_instance"));
        assert!(read_only_allows("system.general.config"));
        assert!(read_only_allows("alert.list"));
        assert!(!read_only_allows("pool.scrub.scrub"));
        assert!(!read_only_allows("alert.dismiss"));
        assert!(!read_only_allows("pool.dataset.delete"));
        assert!(!read_only_allows("system.reboot"));
    }
}

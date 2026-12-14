// SPDX-License-Identifier: GPL-3.0-only
//! Errors in plain words, the same everywhere (Errors.kt).

use crate::api::{TnError, TnVersion};
use crate::data::servers::Locked;
use crate::data::session;
use crate::i18n::{f, t};

/// A message for `e` the user can act on. `host` names the server in the message.
pub fn error_message(e: &TnError, host: &str) -> String {
    let min = TnVersion::minimum().label;
    let base = match e {
        TnError::Unreachable(_) => f("Can't reach {a0}. Check the address and that your phone is on a network that can reach it.", &[("a0", &host)]),
        TnError::UntrustedCertificate => f("The certificate of {a0} isn't trusted.", &[("a0", &host)]),
        TnError::PinMismatch => f("{a0} presents a different certificate from the one you trusted. TrueCtrl stopped connecting to protect your sign-in.", &[("a0", &host)]),
        TnError::NotTrueNas(_) => f("{a0} answered, but not like a TrueNAS server. Check the address and port.", &[("a0", &host)]),
        TnError::RestOnly => f(
            "{a0} doesn't have the TrueNAS API that TrueCtrl uses. This usually means TrueNAS 24.10 or older, which only has the old REST API: TrueCtrl needs TrueNAS {a1} or newer. You can see your version on the TrueNAS dashboard.",
            &[("a0", &host), ("a1", &min)],
        ),
        TnError::Unsupported(v) => f("This server runs TrueNAS {a0}. TrueCtrl needs TrueNAS {a1} or newer.", &[("a0", v), ("a1", &min)]),
        TnError::BadApiKey => t("TrueNAS rejected the API key. Check the username and key, and that the key hasn't been revoked.").into(),
        TnError::KeyExpired => t("This API key has expired. Create a new one in TrueNAS under Credentials › Users.").into(),
        TnError::BadPassword => t("Wrong username or password.").into(),
        TnError::BadOtp => t("That code wasn't accepted. Wait for a new code and try again.").into(),
        TnError::Denied(_) => t("TrueNAS doesn't let this account sign in. Check that the user is enabled and has a privilege that allows API access.").into(),
        TnError::NeedsSignIn | TnError::NotAuthenticated => f("Your session on {a0} ended. Sign in again.", &[("a0", &host)]),
        TnError::Forbidden(_) => t("Your user isn't allowed to do this.").into(),
        TnError::MethodMissing(_) => t("Your TrueNAS version doesn't support this.").into(),
        TnError::Call { .. } => t("TrueNAS returned an error.").into(),
        TnError::ReadOnly(_) => t("Read-only mode is on for this server, so TrueCtrl didn't send this change. Turn read-only mode off in Servers to make changes.").into(),
        TnError::InsecureAddress => f(
            "The saved address of {a0} is plain HTTP and the unencrypted connection hasn't been accepted for it, so TrueCtrl didn't send anything. Edit the server and connect again to accept it, or use https://.",
            &[("a0", &host)],
        ),
        TnError::ApiKeyOverHttp => f(
            "TrueCtrl didn't connect to {a0}: its address is plain HTTP, and TrueNAS revokes an API key as soon as it's used over an unencrypted connection. Your key wasn't sent. Edit the server and use https://, or sign in with a password instead.",
            &[("a0", &host)],
        ),
        TnError::RedirectsToHttps => f("{a0} only answers over HTTPS (its HTTP to HTTPS redirect is on). Edit the server and use https:// instead.", &[("a0", &host)]),
        TnError::Locked => t("TrueCtrl is locked. Unlock it and try again.").into(),
    };
    // TrueNAS's own wording helps for permission and server errors; network errors' detail is noise.
    let detail = match e {
        TnError::Forbidden(d) | TnError::Denied(d) | TnError::NotTrueNas(d) => d.clone(),
        TnError::Call { detail, .. } => detail.clone(),
        TnError::MethodMissing(m) => Some(m.clone()),
        _ => None,
    };
    match detail.filter(|d| !d.trim().is_empty()) {
        Some(d) => format!("{base}\n\n{d}"),
        None => base,
    }
}

/// The failure `err` in plain words, for the active server. Never shows a raw network error.
pub fn humanize(err: &anyhow::Error) -> String {
    if err.downcast_ref::<Locked>().is_some() {
        return t("TrueCtrl is locked. Unlock it and try again.").into();
    }
    if let Some(m) = err.downcast_ref::<Message>() {
        return m.0.clone();
    }
    if let Some(e) = err.downcast_ref::<TnError>() {
        return error_message(e, &session::active().map(|s| s.host()).unwrap_or_default());
    }
    t("Something went wrong.").into()
}

/// An error whose text is already meant for people (shown as is).
#[derive(Debug)]
pub struct Message(pub String);
impl std::fmt::Display for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Message {}


thread_local! {
    static FEEDBACK: std::cell::RefCell<Option<gtk::gio::DBusProxy>> = const { std::cell::RefCell::new(None) };
}

/// A light haptic tick through feedbackd (Android's haptic feedback): "button-pressed" when a switch
/// turns on or a tab changes, "button-released" when a switch turns off.
pub fn haptic(event: &'static str) {
    use gtk::gio;
    use gtk::prelude::*;
    let send = move |p: &gio::DBusProxy| {
        let hints = gtk::glib::VariantDict::new(None).end();
        p.call("TriggerFeedback", Some(&(crate::app_id(), event, hints, -1i32).to_variant()), gio::DBusCallFlags::NONE, 1000, gio::Cancellable::NONE, |_| {});
    };
    match FEEDBACK.with(|f| f.borrow().clone()) {
        Some(p) => send(&p),
        None => {
            gio::DBusProxy::for_bus(gio::BusType::Session, gio::DBusProxyFlags::DO_NOT_LOAD_PROPERTIES | gio::DBusProxyFlags::DO_NOT_CONNECT_SIGNALS, None, "org.sigxcpu.Feedback", "/org/sigxcpu/Feedback", "org.sigxcpu.Feedback", gio::Cancellable::NONE, move |r| {
                if let Ok(p) = r {
                    send(&p);
                    FEEDBACK.with(|f| f.replace(Some(p)));
                }
            });
        }
    }
}

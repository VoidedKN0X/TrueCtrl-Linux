// SPDX-License-Identifier: GPL-3.0-only
//! Adds a TrueNAS server, or changes the address or sign-in of a saved one (SetupScreen.kt,
//! SecurityDialogs.kt, AccessSummary.kt).
//!
//! 1. The address is checked with GET /api/versions, which needs no login: that shows whether it is
//!    a TrueNAS with the JSON-RPC API, which version, and whether its certificate is trusted. An
//!    untrusted certificate is shown by its SHA-256 fingerprint to confirm and pin (nothing has been
//!    sent to the server at that point).
//! 2. Then it opens the WebSocket and signs in with auth.login_ex: an API key, or a username and
//!    password (plus a one-time password when the account uses two-factor authentication).
//! 3. The version and the user's roles are read and shown, and the server is saved on Continue.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;

use crate::api::auth::{self, LoginResult};
use crate::api::rpc::Socket;
use crate::api::{Capabilities, J, TnError, TnVersion, tls};
use crate::data::servers::{self, AuthMethod, Secrets, Server, address};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::util::error_message;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

/// The first start (or every server removed): setup fills the screen, no tabs.
pub fn first_page(win: &Window) -> adw::NavigationPage {
    let content = form(win, None, true);
    let tv = adw::ToolbarView::new();
    let h = adw::HeaderBar::new();
    h.set_show_title(false);
    tv.add_top_bar(&h);
    tv.set_content(Some(&content));
    adw::NavigationPage::builder().title("TrueCtrl").tag("home").child(&tv).build()
}

pub fn open_add(win: &Window) {
    let (p, _) = widgets::page(t("Add server"), &form(win, None, false));
    win.push(&p);
}

pub fn open_edit(win: &Window, id: &str) {
    let Some(s) = servers::by_id(id) else { return };
    let (p, _) = widgets::page(t("Server and sign-in"), &form(win, Some(s), false));
    win.push(&p);
}

/// Testing hooks: "add-server", "edit-server/<id>" (or the active server).
pub fn open_target(win: &Window, parts: &[&str]) -> bool {
    match parts[0] {
        "add-server" => open_add(win),
        "edit-server" => {
            let id = parts.get(1).map(|s| s.to_string()).or_else(|| session::active().map(|s| s.id));
            if let Some(id) = id {
                open_edit(win, &id);
            }
        }
        _ => return false,
    }
    true
}

/// Everything learned from a successful connection, shown before the server is saved.
struct Connected {
    server: Server,
    secrets: Secrets,
    caps: Capabilities,
}

struct State {
    /// The host a certificate was trusted for in this session (or the saved one), and its pin.
    pinned_host: String,
    pin: String,
    /// The http:// address the user accepted the "Use an unencrypted connection?" warning for.
    http_ok: String,
    method: AuthMethod,
    busy: bool,
    /// Only whether a key is saved for this server; the key itself is read when it's used.
    kept_key: bool,
}

/// What the app can do and the TrueNAS roles it needs (all of them), and how they're shown.
fn capability_list() -> Vec<(&'static str, Vec<&'static str>, String)> {
    let c = |label: &'static str, roles: &[&'static str]| (label, roles.to_vec(), roles.join(" + "));
    vec![
        c(t("See pools, datasets, disks, tasks, shares, apps and alerts"), &["READONLY_ADMIN"]),
        c(t("Create and edit datasets, lock and unlock"), &["DATASET_WRITE"]),
        c(t("Delete datasets"), &["DATASET_DELETE"]),
        c(t("Take, roll back and clone snapshots"), &["SNAPSHOT_WRITE"]),
        c(t("Delete snapshots"), &["SNAPSHOT_DELETE"]),
        c(t("Start and stop scrubs"), &["POOL_WRITE"]),
        c(t("Run replication"), &["REPLICATION_TASK_WRITE"]),
        c(t("Run cloud sync"), &["CLOUD_SYNC_WRITE"]),
        c(t("Turn SMB and NFS shares on and off"), &["SHARING_SMB_WRITE", "SHARING_NFS_WRITE"]),
        c(t("Start, stop and restart services"), &["SERVICE_READ", "SERVICE_WRITE"]),
        c(t("Start, stop and upgrade apps"), &["APPS_WRITE"]),
        c(t("Dismiss alerts"), &["ALERT_LIST_WRITE"]),
        c(t("Install TrueNAS updates"), &["SYSTEM_UPDATE_WRITE"]),
        (t("Reboot and shut down"), vec![crate::api::caps::FULL_ADMIN], "Full Admin".into()),
    ]
}

fn access_row(title: &str, needs: &str, ok: bool) -> adw::ActionRow {
    let r = widgets::row(title, Some(&format!("{}  ·  {}", if ok { t("Allowed") } else { t("Not allowed") }, needs)), None);
    let icon = gtk::Image::from_icon_name(if ok { "object-select-symbolic" } else { "action-unavailable-symbolic" });
    icon.add_css_class(if ok { "accent-text" } else { "dim-label" });
    r.add_suffix(&icon);
    if !ok {
        r.add_css_class("dim-label");
    }
    r
}

/// Lists what the signed-in user is allowed to do, with the roles behind each item (AccessSummary).
pub fn access_summary(caps: &Capabilities) -> gtk::Box {
    let footer = if caps.is_empty() {
        t("This user can't see anything yet. Add it to the Read-only Administrator group or give it a privilege (see the README), then check again.")
    } else {
        t("Anything not allowed is greyed out in the app. Give the user more roles in TrueNAS to allow more; see the README.")
    };
    let g = Group::new(Some(t("What this sign-in can do"))).with_footer(footer);
    for (label, roles, shown) in capability_list() {
        g.add(&access_row(label, &shown, caps.has_all_roles(&roles)));
    }
    g.add(&access_row(t("Shell"), t("Web shell access in the user's privilege"), caps.web_shell || caps.is_full_admin()));
    g.root
}

fn pin_for(st: &State, base: &str) -> String {
    let host = host_of(base);
    // A certificate pin only means something over HTTPS; an http:// address never keeps one.
    if base.starts_with("https://") && !st.pinned_host.is_empty() && host.eq_ignore_ascii_case(&st.pinned_host) { st.pin.clone() } else { String::new() }
}

fn host_of(base: &str) -> String {
    url::Url::parse(base).ok().and_then(|u| u.host_str().map(|h| h.trim_matches(|c| c == '[' || c == ']').to_string())).unwrap_or_default()
}

struct Ctx {
    win: Window,
    st: Rc<RefCell<State>>,
    existing: Option<Server>,
    name: adw::EntryRow,
    username: adw::EntryRow,
    api_key: adw::PasswordEntryRow,
    password: adw::PasswordEntryRow,
    show_error: Rc<dyn Fn(Option<String>)>,
    set_busy: Rc<dyn Fn(bool)>,
    show_result: Rc<dyn Fn(Connected)>,
    connect: RefCell<Option<Rc<dyn Fn()>>>,
}

impl Ctx {
    fn reconnect(&self) {
        if let Some(c) = self.connect.borrow().clone() {
            c();
        }
    }
}

fn form(win: &Window, existing: Option<Server>, first: bool) -> gtk::ScrolledWindow {
    let body = widgets::column();
    let st = Rc::new(RefCell::new(State {
        pinned_host: existing.as_ref().map(|s| s.host()).unwrap_or_default(),
        pin: existing.as_ref().map(|s| s.cert_pin.clone()).unwrap_or_default(),
        http_ok: existing.as_ref().filter(|s| s.is_plain_http() && s.http_accepted).map(|s| s.url.clone()).unwrap_or_default(),
        method: existing.as_ref().map(|s| s.auth).unwrap_or(AuthMethod::ApiKey),
        busy: false,
        kept_key: false,
    }));

    let intro = gtk::Box::new(gtk::Orientation::Vertical, 10);
    if first {
        intro.set_margin_start(22);
        intro.set_margin_end(22);
        intro.set_margin_top(12);
        let icon = gtk::Image::builder().icon_name("drive-multidisk-symbolic").pixel_size(30).css_classes(["hero"]).halign(gtk::Align::Start).build();
        icon.set_size_request(72, 72);
        intro.append(&icon);
        intro.append(&gtk::Label::builder().label(t("Add your TrueNAS server")).xalign(0.0).wrap(true).css_classes(["title-1"]).build());
        intro.append(&widgets::text(t("TrueCtrl talks to the TrueNAS API over a secure WebSocket (HTTPS). An API key for a user that can only do what you need is the safest way in."), &["dim-label"]));
        body.append(&intro);
    }

    // The form, swapped for the result once connected.
    let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).vhomogeneous(false).build();
    {
        let intro = intro.clone();
        stack.connect_visible_child_name_notify(move |s| intro.set_visible(s.visible_child_name().as_deref() != Some("result")));
    }
    let form_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    stack.add_named(&form_box, Some("form"));
    body.append(&stack);

    let fields = Group::new(None);
    let addr_text = existing.as_ref().map(|s| s.url.trim_start_matches("https://").to_string()).unwrap_or_default();
    let addr = adw::EntryRow::builder().title(t("Address")).text(&addr_text).build();
    crate::ui::hint::fits(&addr);
    addr.set_input_purpose(gtk::InputPurpose::Url);
    fields.add(&addr);
    form_box.append(&fields.root);
    let name_group = Group::new(None).with_footer(t("Defaults to your TrueNAS hostname"));
    let name = adw::EntryRow::builder().title(t("Name (optional)")).text(existing.as_ref().map(|s| s.name.as_str()).unwrap_or("")).build();
    crate::ui::hint::fits(&name);
    name_group.add(&name);
    form_box.append(&name_group.root);

    let method_label = widgets::label(t("Sign in with"));
    method_label.add_css_class("group-title");
    form_box.append(&method_label);
    let seg = gtk::Box::builder().css_classes(["linked"]).homogeneous(true).margin_start(20).margin_end(20).build();
    let key_b = gtk::ToggleButton::with_label(t("API key"));
    let pw_b = gtk::ToggleButton::with_label(t("Password"));
    pw_b.set_group(Some(&key_b));
    crate::ui::widgets::wrap_name(&key_b);
    crate::ui::widgets::wrap_name(&pw_b);
    seg.append(&key_b);
    seg.append(&pw_b);
    form_box.append(&seg);
    let note = widgets::text("", &["dim-label", "caption"]);
    note.set_margin_start(22);
    note.set_margin_end(22);
    note.set_margin_top(6);
    form_box.append(&note);

    let cred = Group::new(None);
    let username = adw::EntryRow::builder().title(t("Username")).text(existing.as_ref().map(|s| s.username.as_str()).unwrap_or("")).build();
    crate::ui::hint::fits(&username);
    username.set_input_hints(gtk::InputHints::NO_SPELLCHECK | gtk::InputHints::LOWERCASE);
    let api_key = adw::PasswordEntryRow::builder().title(t("API key")).build();
    crate::ui::hint::fits(&api_key);
    let password = adw::PasswordEntryRow::builder().title(t("Password")).build();
    crate::ui::hint::fits(&password);
    cred.add(&username);
    cred.add(&api_key);
    cred.add(&password);
    form_box.append(&cred.root);
    // Signing in as a full administrator works, but a limited user is safer: one line of advice.
    let admin_note = widgets::text(t("This is a full administrator. A separate TrueNAS user for TrueCtrl, with only the roles it needs, is safer: the README shows how."), &["dim-label", "caption"]);
    admin_note.set_margin_start(22);
    admin_note.set_margin_end(22);
    admin_note.set_margin_top(6);
    admin_note.set_visible(is_admin_name(&username.text()));
    form_box.append(&admin_note);
    {
        let n = admin_note.clone();
        username.connect_changed(move |u| n.set_visible(is_admin_name(&u.text())));
    }

    let error = widgets::text("", &["error-text"]);
    error.set_margin_start(22);
    error.set_margin_end(22);
    error.set_margin_top(10);
    error.set_visible(false);
    form_box.append(&error);
    let connect = gtk::Button::builder().label(t("Connect")).css_classes(["cta"]).margin_start(20).margin_end(20).margin_top(16).build();
    form_box.append(&connect);
    let spinner = adw::Spinner::builder().width_request(24).height_request(24).margin_top(10).visible(false).build();
    form_box.append(&spinner);

    let result_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    stack.add_named(&result_box, Some("result"));

    // --- live checks
    let refresh: Rc<dyn Fn()> = {
        let (st, addr, fields, note, cred, username, api_key, password, connect) =
            (st.clone(), addr.clone(), fields.clone(), note.clone(), cred.clone(), username.clone(), api_key.clone(), password.clone(), connect.clone());
        Rc::new(move || {
            let text = addr.text().to_string();
            let resolved = address::normalize(&text);
            let s = st.borrow();
            let key = s.method == AuthMethod::ApiKey;
            let plain = resolved.as_deref().is_some_and(address::is_plain_http);
            // TrueNAS revokes an API key that's used over plain HTTP, so an API key is never sent there.
            let key_over_http = plain && key;
            if text.trim().is_empty() {
                fields.set_footer(Some(t("192.168.0.10 or https://nas.example.com")));
                addr.remove_css_class("error");
            } else if resolved.is_none() {
                fields.set_footer(Some(t("Enter the address of your TrueNAS, like 192.168.0.10 or https://nas.example.com")));
                addr.add_css_class("error");
            } else if key_over_http {
                fields.set_footer(Some(t("API keys can't be used over HTTP: TrueNAS revokes an API key as soon as it's used over an unencrypted connection. Choose Password, or use https:// (or leave the scheme out).")));
                addr.add_css_class("error");
            } else {
                let u = resolved.clone().unwrap_or_default();
                let mut m = f("Connects to {a0}", &[("a0", &u)]);
                if plain {
                    m.push('\n');
                    m.push_str(t("Not encrypted (HTTP). Your password and everything TrueCtrl shows are sent in the clear. Fine on your home network or a VPN, risky anywhere else."));
                }
                fields.set_footer(Some(&m));
                addr.remove_css_class("error");
            }
            note.set_label(if key {
                t("Recommended. Create the key under Credentials › Users for a user with only the roles TrueCtrl needs; see the README.")
            } else {
                t("Signs in with your TrueNAS login. Two-factor codes are supported, but then you'll need a new code each time TrueCtrl reconnects, so an API key is easier.")
            });
            api_key.set_visible(key);
            password.set_visible(!key);
            cred.set_footer(if key { Some(t("The TrueNAS user the API key belongs to")) } else { None });
            api_key.set_title(&if s.kept_key && api_key.text().is_empty() { format!("{}  ••••••••", t("API key")) } else { t("API key").to_string() });
            let ok = !s.busy
                && resolved.is_some()
                && !key_over_http
                && !username.text().trim().is_empty()
                && if key { !api_key.text().trim().is_empty() || s.kept_key } else { !password.text().is_empty() };
            connect.set_sensitive(ok);
            connect.set_label(if s.busy { t("Connecting…") } else { t("Connect") });
        })
    };
    key_b.set_active(st.borrow().method == AuthMethod::ApiKey);
    pw_b.set_active(st.borrow().method == AuthMethod::Password);
    for (b, m) in [(&key_b, AuthMethod::ApiKey), (&pw_b, AuthMethod::Password)] {
        let (st, r, e) = (st.clone(), refresh.clone(), error.clone());
        b.connect_toggled(move |b| {
            if b.is_active() {
                st.borrow_mut().method = m;
                e.set_visible(false);
                r();
            }
        });
    }
    for e in [&addr, &username] {
        let r = refresh.clone();
        e.connect_changed(move |_| r());
    }
    for e in [&api_key, &password] {
        let r = refresh.clone();
        e.connect_changed(move |_| r());
    }
    refresh();
    // Whether a key is saved: read off the main thread (the keyring), the field shows empty until then.
    if let Some(e) = existing.as_ref().filter(|e| e.auth == AuthMethod::ApiKey) {
        let (id, st, refresh) = (e.id.clone(), st.clone(), refresh.clone());
        rt::spawn_local(async move {
            let has = rt::run(async move { tokio::task::spawn_blocking(move || servers::has_api_key(&id)).await.unwrap_or(false) }).await;
            st.borrow_mut().kept_key = has;
            refresh();
        });
    }

    // --- connecting
    let show_error: Rc<dyn Fn(Option<String>)> = {
        let error = error.clone();
        Rc::new(move |m: Option<String>| {
            error.set_label(m.as_deref().unwrap_or(""));
            error.set_visible(m.is_some());
        })
    };
    let set_busy: Rc<dyn Fn(bool)> = {
        let (st, spinner, refresh) = (st.clone(), spinner.clone(), refresh.clone());
        Rc::new(move |b: bool| {
            st.borrow_mut().busy = b;
            spinner.set_visible(b);
            refresh();
        })
    };
    let show_result: Rc<dyn Fn(Connected)> = {
        let (win, result_box, stack, existing) = (win.clone(), result_box.clone(), stack.clone(), existing.clone());
        Rc::new(move |c: Connected| show_connected(&win, &result_box, &stack, existing.clone(), c))
    };
    let ctx = Rc::new(Ctx {
        win: win.clone(),
        st: st.clone(),
        existing: existing.clone(),
        name: name.clone(),
        username: username.clone(),
        api_key: api_key.clone(),
        password: password.clone(),
        show_error,
        set_busy,
        show_result,
        connect: RefCell::new(None),
    });
    {
        let (c2, addr2) = (ctx.clone(), addr.clone());
        let f: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(base) = address::normalize(&addr2.text()) {
                connect_now(&c2, base);
            }
        });
        ctx.connect.replace(Some(f.clone()));
        connect.connect_clicked(move |_| f());
        // For testing on a device: TRUECTRL_TEST_SETUP="<address>|apikey|<user>|<key>" (or "|password|…")
        // fills the form and connects.
        if let Ok(v) = crate::hook!("TRUECTRL_TEST_SETUP") {
            let p: Vec<&str> = v.split('|').collect();
            if p.len() == 4 {
                addr.set_text(p[0]);
                let key = p[1].eq_ignore_ascii_case("apikey");
                if key { key_b.set_active(true) } else { pw_b.set_active(true) }
                username.set_text(p[2]);
                if key { api_key.set_text(p[3]) } else { password.set_text(p[3]) }
                let c = connect.clone();
                gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || c.emit_clicked());
            }
        }
        for e in [&ctx.api_key, &ctx.password] {
            let c3 = connect.clone();
            e.connect_entry_activated(move |_| {
                if c3.is_sensitive() {
                    c3.emit_clicked();
                }
            });
        }
    }
    widgets::scroll(&body)
}

fn connect_now(ctx: &Rc<Ctx>, base: String) {
    let host = host_of(&base);
    let method = ctx.st.borrow().method;
    let plain = address::is_plain_http(&base);
    // Never an API key over HTTP (TrueNAS would revoke it), and nothing at all to an http:// address
    // until the user has accepted the warning for it.
    if plain && method == AuthMethod::ApiKey {
        (ctx.show_error)(Some(error_message(&TnError::ApiKeyOverHttp, &host)));
        return;
    }
    if plain && ctx.st.borrow().http_ok != base {
        // A new server over plain HTTP only on your own network or VPN (a saved one stays).
        if crate::nethost::public_plain_http(&base) {
            (ctx.show_error)(Some(t(crate::nethost::REFUSED).to_string()));
            return;
        }
        (ctx.show_error)(None);
        let (c2, b2) = (ctx.clone(), base.clone());
        let d = adw::AlertDialog::new(
            Some(t("Use an unencrypted connection?")),
            Some(&f(
                "{a0} is a plain HTTP address. Your TrueNAS password, one-time codes and everything TrueCtrl reads or changes are then sent unencrypted, and anyone on the network can read them. That's fine on your home network or over a VPN like Tailscale, but risky anywhere else. API keys are never sent over HTTP, because TrueNAS revokes a key that's used without encryption.",
                &[("a0", &base)],
            )),
        );
        d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Use HTTP"))]);
        d.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
        d.set_close_response("cancel");
        d.connect_response(None, move |_, r| {
            if r == "ok" {
                c2.st.borrow_mut().http_ok = b2.clone();
                c2.reconnect();
            }
        });
        d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
        d.present(Some(ctx.win.widget()));
        if crate::hook!("TRUECTRL_TEST_TRUST").as_deref() == Ok("1") {
            gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
                d.emit_by_name::<()>("response", &[&"ok"]);
                d.close();
            });
        }
        return;
    }
    let pin = pin_for(&ctx.st.borrow(), &base);
    let user = ctx.username.text().trim().to_string();
    let typed_key = ctx.api_key.text().trim().to_string();
    let password = ctx.password.text().to_string();
    let kept_id = ctx.existing.as_ref().filter(|_| ctx.st.borrow().kept_key && typed_key.is_empty()).map(|e| e.id.clone());
    (ctx.show_error)(None);
    (ctx.set_busy)(true);
    let ctx = ctx.clone();
    rt::spawn_local(async move {
        // 1. Reachable, a supported TrueNAS, and a trusted certificate? Nothing secret is sent yet.
        let (b2, p2) = (base.clone(), pin.clone());
        let probed = rt::run(async move { auth::require_supported(&auth::probe(&b2, &p2, plain).await?) }).await;
        let newest = match probed {
            Ok(v) => v,
            Err(e @ (TnError::UntrustedCertificate | TnError::PinMismatch)) => {
                (ctx.set_busy)(false);
                let changed = matches!(e, TnError::PinMismatch);
                let b3 = base.clone();
                let cert = rt::run(async move { tokio::task::spawn_blocking(move || tls::fetch_cert(&b3)).await.map_err(|e| anyhow::anyhow!("{e}")).and_then(|r| r) }).await;
                match cert {
                    Ok(info) => {
                        let c2 = ctx.clone();
                        trust_dialog(&ctx.win, &info.clone(), changed, move || {
                            {
                                let mut s = c2.st.borrow_mut();
                                s.pinned_host = info.host.clone();
                                s.pin = info.sha256.clone();
                            }
                            c2.reconnect();
                        });
                    }
                    Err(e) => {
                        // A plain connection problem reads like the connection test; anything else means the
                        // certificate itself couldn't be read.
                        let unreachable = e.downcast_ref::<std::io::Error>().is_some();
                        (ctx.show_error)(Some(if unreachable {
                            error_message(&TnError::Unreachable(String::new()), &host)
                        } else {
                            f("Couldn't read the certificate {a0} presents, so it can't be checked. Try again, or check the address.", &[("a0", &host)])
                        }));
                    }
                }
                return;
            }
            Err(e) => {
                (ctx.set_busy)(false);
                (ctx.show_error)(Some(error_message(&e, &host)));
                return;
            }
        };
        // 2. Open the WebSocket and sign in.
        let (b4, p4, u4, n4) = (base.clone(), pin.clone(), user.clone(), newest.clone());
        let r = rt::run(async move {
            let (tx, _) = tokio::sync::broadcast::channel(16);
            let s = Socket::open(&auth::socket_url(&b4, plain)?, &p4, tx).await?;
            let result = match method {
                AuthMethod::ApiKey => {
                    let key = match kept_id {
                        Some(id) => tokio::task::spawn_blocking(move || servers::sign_in(&id, AuthMethod::ApiKey)).await.unwrap_or(Err(servers::Unread::Silent))?,
                        None => typed_key.clone(),
                    };
                    auth::login_api_key(&s, &u4, &key).await.map(|r| (r, key))
                }
                AuthMethod::Password => auth::login_password(&s, &u4, &password).await.map(|r| (r, password.clone())),
            };
            match result {
                Ok((LoginResult::OtpRequired, secret)) => Ok((s, None, secret)),
                Ok((LoginResult::Success, secret)) => {
                    let caps = auth::capabilities(&s, Some(n4), None).await;
                    let info = auth::system_info(&s).await;
                    s.close();
                    Ok((s, Some((caps, info)), secret))
                }
                Err(e) => {
                    s.close();
                    Err(e)
                }
            }
        })
        .await;
        (ctx.set_busy)(false);
        match r {
            Ok((_, Some((caps, info)), secret)) => (ctx.show_result)(connected(&ctx, &base, &pin, method, &user, secret, false, caps, info)),
            Ok((socket, None, _)) => ask_otp(&ctx, socket, base, pin, newest, user),
            Err(e) => (ctx.show_error)(Some(error_message(&e, &host))),
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn connected(ctx: &Ctx, base: &str, pin: &str, method: AuthMethod, user: &str, secret: String, uses_otp: bool, caps: Capabilities, info: Option<serde_json::Value>) -> Connected {
    let hostname = info.as_ref().map(|i| i.g("hostname").st()).filter(|h| !h.is_empty());
    let name = ctx.name.text().trim().to_string();
    let server = Server {
        id: ctx.existing.as_ref().map(|e| e.id.clone()).unwrap_or_default(),
        name: if name.is_empty() { hostname.unwrap_or_else(|| host_of(base)) } else { name },
        url: base.to_string(),
        auth: method,
        username: user.to_string(),
        // There's no certificate on plain HTTP; it's only reached here once the warning was accepted.
        cert_pin: if base.starts_with("https://") { pin.to_string() } else { String::new() },
        http_accepted: base.starts_with("http://"),
        uses_otp,
        tn_version: caps.version.as_ref().map(|v| v.label.clone()).unwrap_or_default(),
        read_only: ctx.existing.as_ref().map(|e| e.read_only).unwrap_or(false),
        proxmox_vm_id: ctx.existing.as_ref().and_then(|e| e.proxmox_vm_id),
    };
    // The password is only kept when it can sign in again on its own (no one-time password).
    let secrets = match method {
        AuthMethod::ApiKey => Secrets { api_key: secret, ..Default::default() },
        AuthMethod::Password => Secrets { password: if uses_otp { String::new() } else { secret }, ..Default::default() },
    };
    Connected { server, secrets, caps }
}

/// Two-factor: the code from the authenticator app, on the socket that's still open.
fn ask_otp(ctx: &Rc<Ctx>, socket: Arc<Socket>, base: String, pin: String, newest: TnVersion, user: String) {
    let d = adw::Dialog::builder().title(t("Two-factor code")).content_width(420).build();
    let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
    b.set_margin_start(16);
    b.set_margin_end(16);
    b.set_margin_bottom(18);
    b.append(&widgets::text(t("Enter the 6-digit code from your authenticator app."), &[]));
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let entry = adw::PasswordEntryRow::builder().title(t("Code")).build();
    crate::ui::hint::fits(&entry);
    entry.set_input_purpose(gtk::InputPurpose::Pin);
    list.append(&entry);
    b.append(&list);
    let err = widgets::text("", &["error-text", "caption"]);
    err.set_visible(false);
    b.append(&err);
    let verify = gtk::Button::builder().label(t("Verify")).css_classes(["cta"]).sensitive(false).build();
    b.append(&verify);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    tv.set_content(Some(&b));
    d.set_child(Some(&tv));
    let busy = Rc::new(Cell::new(false));
    let valid = {
        let entry = entry.clone();
        move || entry.text().chars().filter(|c| c.is_ascii_digit()).count() == 6
    };
    {
        let (v2, verify, busy) = (valid.clone(), verify.clone(), busy.clone());
        entry.connect_changed(move |_| verify.set_sensitive(!busy.get() && v2()));
    }
    // The socket left open for this step is closed when the dialog goes without signing in.
    let done = Rc::new(Cell::new(false));
    {
        let (s2, done) = (socket.clone(), done.clone());
        d.connect_closed(move |_| {
            if !done.get() {
                s2.close();
            }
        });
    }
    let host = host_of(&base);
    let submit = {
        let (ctx, entry, err, verify, busy, d2, socket, done) = (ctx.clone(), entry.clone(), err.clone(), verify.clone(), busy.clone(), d.clone(), socket.clone(), done.clone());
        Rc::new(move || {
            if busy.get() || !valid() {
                return;
            }
            busy.set(true);
            verify.set_sensitive(false);
            err.set_visible(false);
            let code = entry.text().to_string();
            let (ctx, err, verify, busy, d2, socket, done, base, pin, newest, user, host) =
                (ctx.clone(), err.clone(), verify.clone(), busy.clone(), d2.clone(), socket.clone(), done.clone(), base.clone(), pin.clone(), newest.clone(), user.clone(), host.clone());
            rt::spawn_local(async move {
                let s2 = socket.clone();
                let r = rt::run(async move {
                    match auth::continue_otp(&s2, &code).await? {
                        LoginResult::Success => {
                            let caps = auth::capabilities(&s2, Some(newest), None).await;
                            let info = auth::system_info(&s2).await;
                            Ok(Some((caps, info)))
                        }
                        LoginResult::OtpRequired => Ok(None),
                    }
                })
                .await;
                busy.set(false);
                match r {
                    Ok(Some((caps, info))) => {
                        done.set(true);
                        socket.close();
                        d2.force_close();
                        (ctx.show_result)(connected(&ctx, &base, &pin, AuthMethod::Password, &user, String::new(), true, caps, info));
                    }
                    Ok(None) | Err(TnError::BadOtp) => {
                        err.set_label(t("That code wasn't accepted. Wait for a new code and try again."));
                        err.set_visible(true);
                        verify.set_sensitive(true);
                    }
                    Err(e) => {
                        d2.force_close();
                        (ctx.show_error)(Some(error_message(&e, &host)));
                    }
                }
            });
        })
    };
    let s2 = submit.clone();
    verify.connect_clicked(move |_| s2());
    entry.connect_entry_activated(move |_| submit());
    crate::ui::panel::scrolls(&d, ctx.win.widget());
    d.present(Some(ctx.win.widget()));
    entry.grab_focus();
}

fn show_connected(win: &Window, result_box: &gtk::Box, stack: &gtk::Stack, existing: Option<Server>, c: Connected) {
    while let Some(ch) = result_box.first_child() {
        result_box.remove(&ch);
        crate::ui::release::removed(&ch);
    }
    let head = gtk::Box::new(gtk::Orientation::Vertical, 6);
    head.set_margin_start(22);
    head.set_margin_end(22);
    head.set_margin_top(20);
    let icon = gtk::Image::builder().icon_name("drive-multidisk-symbolic").pixel_size(30).css_classes(["hero"]).halign(gtk::Align::Start).build();
    icon.set_size_request(72, 72);
    head.append(&icon);
    head.append(&gtk::Label::builder().label(f("Connected to {a0}", &[("a0", &c.server.name)])).xalign(0.0).wrap(true).css_classes(["title-1"]).build());
    let v = if c.server.tn_version.is_empty() { "?".to_string() } else { c.server.tn_version.clone() };
    head.append(&widgets::text(&format!("{}  ·  {}", f("TrueNAS {a0}", &[("a0", &v)]), f("Signed in as {a0}", &[("a0", &c.server.username)])), &["dim-label"]));
    result_box.append(&head);
    // Keep the read-only choice when editing; a user that can't change anything starts read-only.
    let ro = Rc::new(Cell::new(existing.as_ref().map(|e| e.read_only).unwrap_or_else(|| c.caps.is_read_only())));
    let g = Group::new(None);
    let suggest = c.caps.is_read_only();
    let footer = move |on: bool| if suggest && on { Some(t("This user can only look, not change anything, so read-only mode is turned on.")) } else { None };
    let (gg, ro2) = (g.clone(), ro.clone());
    g.add(&widgets::switch_row(t("Read-only mode"), Some(t("Hide every action that changes something on this server")), None, ro.get(), move |on| {
        ro2.set(on);
        gg.set_footer(footer(on));
    }));
    g.set_footer(footer(ro.get()));
    result_box.append(&g.root);
    result_box.append(&access_summary(&c.caps));
    let editing = existing.is_some();
    let save = gtk::Button::builder().label(if editing { t("Save") } else { t("Continue") }).css_classes(["cta"]).margin_start(20).margin_end(20).margin_top(16).build();
    let (win, c) = (win.clone(), Rc::new(c));
    save.connect_clicked(move |b| {
        let mut s = c.server.clone();
        s.read_only = ro.get();
        b.set_sensitive(false);
        let (win, secrets, b) = (win.clone(), c.secrets.clone(), b.clone());
        rt::spawn_local(async move {
            // Encrypting the sign-in asks the keyring: off the main thread.
            let r = rt::run(async move { tokio::task::spawn_blocking(move || servers::add(s, &secrets)).await.map_err(|e| anyhow::anyhow!("{e}")).and_then(|r| r) }).await;
            match r {
                Ok(saved) => {
                    servers::reload();
                    session::switch_to(&saved.id);
                    // Signed in again: the connection is made again with the new sign-in.
                    session::renew();
                    if editing {
                        win.pop();
                    } else {
                        win.nav().pop_to_tag("home");
                    }
                }
                Err(e) => {
                    b.set_sensitive(true);
                    win.toast(&crate::ui::util::humanize(&e));
                }
            }
        });
    });
    result_box.append(&save);
    stack.set_visible_child_name("result");
    // Testing hook: TRUECTRL_TEST_CONTINUE=1 taps Continue after a moment.
    if crate::hook!("TRUECTRL_TEST_CONTINUE").as_deref() == Ok("1") {
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || save.emit_clicked());
    }
}

/// Asks the user to confirm a self-signed certificate by its SHA-256 fingerprint (trust on first use).
pub fn trust_dialog(win: &Window, cert: &tls::CertInfo, changed: bool, on_trust: impl Fn() + 'static) {
    let d = adw::AlertDialog::new(Some(if changed { t("Certificate changed") } else { t("Trust this certificate?") }), None);
    let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let intro = if changed {
        f("{a0} now presents a different certificate from the one you trusted. Only continue if you replaced or renewed it yourself.", &[("a0", &cert.host)])
    } else {
        f("{a0} uses a certificate your phone doesn't know, like the self-signed certificate TrueNAS creates on install.", &[("a0", &cert.host)])
    };
    b.append(&widgets::text(&intro, if changed { &["error-text"] } else { &[] }));
    b.append(&widgets::text(
        t("Check that this SHA-256 fingerprint matches your TrueNAS certificate (open TrueNAS in a browser and view the certificate, or run in the TrueNAS shell: openssl x509 -noout -fingerprint -sha256 -in /etc/certificates/truenas_default.crt):"),
        &[],
    ));
    b.append(&gtk::Label::builder().label(tls::pretty(&cert.sha256)).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).selectable(true).xalign(0.0).css_classes(["code", "ctrl-card", "caption"]).build());
    if !cert.subject.is_empty() {
        b.append(&widgets::text(&f("Issued to: {a0}", &[("a0", &cert.subject)]), &["dim-label", "caption"]));
    }
    b.append(&widgets::text(t("From now on TrueCtrl only accepts this exact certificate from this server."), &["dim-label", "caption"]));
    d.set_extra_child(Some(&b));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Trust"))]);
    d.set_response_appearance("ok", if changed { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
    d.set_close_response("cancel");
    d.connect_response(None, move |_, r| {
        if r == "ok" {
            on_trust();
        }
    });
    d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
    d.present(Some(win.widget()));
    // Testing hook (with TRUECTRL_TEST_SETUP): TRUECTRL_TEST_TRUST=1 answers Trust after a moment.
    if crate::hook!("TRUECTRL_TEST_TRUST").as_deref() == Ok("1") {
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || { d.emit_by_name::<()>("response", &[&"ok"]); d.close(); });
    }
}

/// The built-in full administrators of TrueNAS: signing in as one of them gets a line of advice.
fn is_admin_name(name: &str) -> bool {
    matches!(name.trim().to_ascii_lowercase().as_str(), "root" | "admin" | "truenas_admin")
}

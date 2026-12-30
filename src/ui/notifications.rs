// SPDX-License-Identifier: GPL-3.0-only
//! Settings › Notifications (NotificationsScreen.kt, DiskHealthSettings.kt): background checks, push
//! from TrueNAS through your own ntfy server, the disk-health check (with posting to an ntfy topic),
//! and what to notify about.
//!
//! On Linux there's no ntfy app to hand out a push address: TrueCtrl itself listens on a random topic
//! on the ntfy server you enter, and the push address is that topic's URL.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::api::overview::Severity;
use crate::data::{prefs, servers, session};
use crate::i18n::{f, p, t};
use crate::notify::{self, NtfyError, NtfyProblem, PushState};
use crate::rt;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

fn update(change: impl FnOnce(&mut prefs::Prefs)) {
    let before = prefs::load().needs_background_sign_in();
    let after = prefs::update(change).needs_background_sign_in();
    notify::apply();
    // Background work signs in while locked: seal or unseal the saved sign-ins to match.
    if before != after {
        rt::spawn_local(async move {
            let _ = rt::run(async { tokio::task::spawn_blocking(servers::reseal_all).await }).await;
        });
    }
}

/// Testing hooks: "notifications".
pub fn open_target(win: &Window, parts: &[&str]) -> bool {
    if parts[0] == "notifications" {
        open(win);
        return true;
    }
    false
}

/// "ntfy.example.com" → "https://ntfy.example.com"; None when it isn't an http(s) address.
fn normalize_server(raw: &str) -> Option<String> {
    let s = raw.trim().trim_end_matches('/');
    if s.is_empty() {
        return None;
    }
    let s = if s.contains("://") { s.to_string() } else { format!("https://{s}") };
    let u = url::Url::parse(&s).ok()?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none_or(|h| h.is_empty()) {
        return None;
    }
    Some(s.trim_end_matches('/').to_string())
}

fn note_row(text: &str, css: &[&str]) -> gtk::ListBoxRow {
    let l = widgets::text(text, css);
    l.set_margin_start(14);
    l.set_margin_end(14);
    l.set_margin_top(10);
    l.set_margin_bottom(10);
    gtk::ListBoxRow::builder().child(&l).activatable(false).build()
}

fn interval_label(m: u32) -> String {
    if m < 60 { p("{n} minute", "{n} minutes", m as i64, &[]) } else { p("{n} hour", "{n} hours", (m / 60) as i64, &[]) }
}

fn fill(win: &Window, body: &gtk::Box, rebuild: &Rc<dyn Fn()>, token: &Rc<RefCell<Option<String>>>) {
    while let Some(c) = body.first_child() {
        body.remove(&c);
        crate::ui::release::removed(&c);
    }
    let s = prefs::load();
    let intro = widgets::text(
        t("TrueCtrl can check your TrueNAS in the background and tell you when something needs attention. Push through your own ntfy server adds instant notifications for every TrueNAS alert, with the background check as a fallback."),
        &["muted"],
    );
    intro.set_margin_start(18);
    intro.set_margin_end(18);
    intro.set_margin_top(8);
    body.append(&intro);

    // --- Background checks ---
    let g = Group::new(Some(t("Background checks"))).with_footer(t(
        "TrueCtrl checks while it runs, and with notifications on it keeps running in the background and starts when you log in. Each check opens its own short, read-only connection. Server unreachable and pool usage above your warning level can only come from these checks, so keep them on even with push.",
    ));
    {
        let r = rebuild.clone();
        g.add(&widgets::switch_row(t("Check in the background"), Some(t("Looks at every saved server and notifies about new problems")), Some("alarm-symbolic"), s.notify_polling, move |on| {
            update(|p| p.notify_polling = on);
            r();
        }));
    }
    {
        let r = rebuild.clone();
        g.add(&widgets::switch_row(t("Run in the background"), Some(t("Keeps TrueCtrl running after you close it, and starts it when you log in. Off: no checks or push notifications while it's closed.")), Some("system-run-symbolic"), s.run_in_background, move |on| {
            update(|p| p.run_in_background = on);
            r();
        }));
    }
    if s.notify_polling {
        let options = prefs::INTERVALS.iter().map(|m| (*m, interval_label(*m))).collect();
        g.add(&widgets::choice_row(win, t("Check every"), Some("appointment-soon-symbolic"), options, s.notify_interval, |m| update(|p| p.notify_interval = m)));
    }
    for server in servers::all() {
        let st = notify::last_check(&server.id);
        let sub = if st.last_check_at == 0 {
            t("Not checked yet").to_string()
        } else if st.last_result == "ok" {
            f("Last check {a0}", &[("a0", &crate::fmt::relative_ms(st.last_check_at))])
        } else {
            f("Last check {a0} couldn't reach the server", &[("a0", &crate::fmt::relative_ms(st.last_check_at))])
        };
        g.add(&widgets::row(&server.display_name(), Some(&sub), Some("drive-multidisk-symbolic")));
    }
    {
        let w = win.clone();
        g.add(&widgets::button_row(t("Check now"), None, Some("view-refresh-symbolic"), move || {
            notify::check_now();
            w.toast(t("Checking your servers…"));
        }));
    }
    body.append(&g.root);

    // --- Push ---
    let push = Group::new(Some(t("Push from TrueNAS")));
    if s.notify_push {
        push.set_footer(Some(t("While push is on, TrueNAS alerts arrive by push, so the background check doesn't notify about them twice. Treat the push address like a password: anyone who has it can send you notifications.")));
    }
    {
        let r = rebuild.clone();
        push.add(&widgets::switch_row(t("Receive TrueNAS alerts instantly"), Some(t("Through your own ntfy server")), Some("network-transmit-receive-symbolic"), s.notify_push, move |on| {
            update(|p| {
                p.notify_push = on;
                // A fresh topic each time, so an old address can't reach the phone any more.
                if on && p.push_topic.is_empty() {
                    p.push_topic = notify::new_topic();
                }
                if !on {
                    p.push_topic.clear();
                }
            });
            r();
        }));
    }
    if s.notify_push {
        let entry = widgets::entry_row(t("ntfy server"), &s.push_server);
        entry.set_show_apply_button(true);
        entry.set_input_purpose(gtk::InputPurpose::Url);
        {
            let (r, w) = (rebuild.clone(), win.clone());
            entry.connect_apply(move |e| match normalize_server(&e.text()) {
                Some(srv) => {
                    update(|p| {
                        p.push_server = srv;
                        if p.push_topic.is_empty() {
                            p.push_topic = notify::new_topic();
                        }
                    });
                    r();
                }
                None if e.text().trim().is_empty() => {
                    update(|p| p.push_server.clear());
                    r();
                }
                None => w.toast(t("Enter the address of your ntfy server, like https://ntfy.example.com")),
            });
        }
        push.add(&entry);
        let note = match notify::push_state() {
            PushState::NoServer | PushState::Off => Some(t("Enter your ntfy server above. TrueCtrl listens on its own topic there, so nothing goes through any other service.")),
            PushState::Unavailable => Some(t("ntfy temporarily unavailable: it can't reach your ntfy server right now. The push address stays the same, and alerts arrive again once the server is back.")),
            PushState::Connecting => Some(t("Waiting for ntfy…")),
            PushState::Connected => None,
        };
        if let Some(n) = note {
            push.add(&note_row(n, &["muted"]));
        }
        if let Some(endpoint) = s.push_endpoint() {
            let (w, e) = (win.clone(), endpoint.clone());
            let r = widgets::button_row(t("Push address"), Some(&endpoint), Some("preferences-system-notifications-symbolic"), move || widgets::copy(&w, &e));
            r.add_suffix(&gtk::Image::from_icon_name("edit-copy-symbolic"));
            push.add(&r);
            push_server_rows(win, &push, &endpoint, &s);
        }
    }
    body.append(&push.root);

    // --- Disk health ---
    disk_health(win, body, &s, rebuild, token);

    // --- What to notify ---
    let ev = Group::new(Some(t("What to notify about")));
    let levels = [Severity::Critical, Severity::Warning, Severity::Info].iter().map(|l| (l.name().to_string(), notify::level_label(*l).to_string())).collect();
    ev.add(&widgets::choice_row(win, t("Alert level"), Some("preferences-other-symbolic"), levels, s.notify_min_level.clone(), |v| update(|p| p.notify_min_level = v)));
    for e in prefs::EVENTS {
        let (label, summary) = notify::event_label(e);
        let by_push = s.notify_push && (e == notify::EV_ALERT || e == notify::EV_SMART);
        let by_disk = s.disk_health && (e == notify::EV_SMART || e == notify::EV_POOL);
        let sub = if by_disk {
            format!("{summary}\n{}", t("Handled by the Disk health check while it's on."))
        } else if by_push {
            format!("{summary}\n{}", t("Sent by TrueNAS while push is on"))
        } else {
            summary.to_string()
        };
        ev.add(&widgets::switch_row(label, Some(&sub), None, s.event_on(e), move |on| {
            update(|p| {
                if on {
                    p.notify_disabled.remove(e);
                } else {
                    p.notify_disabled.insert(e.to_string());
                }
            })
        }));
    }
    body.append(&ev.root);
}

/// Whether the active server sends its alerts here, and setting it up there (or the manual steps).
fn push_server_rows(win: &Window, push: &Group, endpoint: &str, s: &prefs::Prefs) {
    let Some(server) = session::active() else { return };
    let status = widgets::text(&f("Connect to {a0} to check whether it sends alerts to this phone.", &[("a0", &server.name)]), &["muted", "caption"]);
    status.set_margin_start(14);
    status.set_margin_end(14);
    status.set_margin_top(6);
    status.set_margin_bottom(6);
    push.add(&gtk::ListBoxRow::builder().child(&status).activatable(false).build());
    let access = session::access();
    if let (Some(c), true, true) = (session::conn(), access.connected, session::has("alertservice.query")) {
        let (st, e, name) = (status.clone(), endpoint.to_string(), server.name.clone());
        rt::spawn_local(async move {
            let r = rt::run(async move { notify::is_set_up(&c, &e).await }).await;
            match r {
                Some(true) => st.set_label(&f("{a0} sends its alerts to this phone.", &[("a0", &name)])),
                Some(false) => st.set_label(&f("{a0} isn't sending alerts to this phone yet.", &[("a0", &name)])),
                None => {}
            }
        });
    }
    let can_set_up = access.connected && session::has("alertservice.create") && session::can_write(&["ALERT_WRITE"]);
    if can_set_up {
        let level = Severity::parse(&s.notify_min_level).unwrap_or(Severity::Warning);
        let version = access.caps.as_ref().and_then(|c| c.version.clone());
        let (w, e, v, st, name) = (win.clone(), endpoint.to_string(), version.clone(), status.clone(), server.name.clone());
        push.add(&widgets::button_row(&f("Set up on {a0}", &[("a0", &server.name)]), Some(t("Adds a \"TrueCtrl\" alert service on TrueNAS that sends alerts of your chosen level to this push address")), Some("send-to-symbolic"), move || {
            let Ok(c) = session::require() else { return };
            let (e, v, st, name) = (e.clone(), v.clone(), st.clone(), name.clone());
            widgets::spawn(&w, async move { notify::set_up_on_server(&c, &e, level, v).await.map_err(anyhow::Error::new) }, {
                let w = w.clone();
                move |_| {
                    w.toast(t("Alert service saved on TrueNAS"));
                    st.set_label(&f("{a0} sends its alerts to this phone.", &[("a0", &name)]));
                }
            });
        }));
        let (w, e) = (win.clone(), endpoint.to_string());
        push.add(&widgets::button_row(t("Send a test alert"), None, Some("mail-send-symbolic"), move || {
            let Ok(c) = session::require() else { return };
            let (e, v) = (e.clone(), version.clone());
            let w2 = w.clone();
            widgets::spawn(&w, async move { notify::test_on_server(&c, &e, level, v).await.map_err(anyhow::Error::new) }, move |_| w2.toast(t("TrueNAS sent a test alert")));
        }));
    } else {
        let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
        b.set_margin_start(14);
        b.set_margin_end(14);
        b.set_margin_top(10);
        b.set_margin_bottom(10);
        b.append(&gtk::Label::builder().label(t("Set it up in TrueNAS yourself")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["heading"]).build());
        b.append(&gtk::Label::builder()
            .label(t("TrueCtrl can do this for you when your user has the Alert Write role. Otherwise, in the TrueNAS web UI:\n1. Open System › Alert Settings and add an alert service.\n2. Name: TrueCtrl. Type: Slack. Webhook URL: the push address above (tap it to copy).\n3. Level: Warning, then Send Test Alert and Save.\nTrueNAS has no ntfy type, but its Slack type sends each alert as a small JSON message that TrueCtrl understands."))
            .wrap(true)
            .xalign(0.0)
            .selectable(true)
            .css_classes(["caption", "push-commands"])
            .build());
        push.add(&gtk::ListBoxRow::builder().child(&b).activatable(false).build());
    }
}

/// The disk-health group (DiskHealthSettings.kt).
fn disk_health(win: &Window, body: &gtk::Box, s: &prefs::Prefs, rebuild: &Rc<dyn Fn()>, token: &Rc<RefCell<Option<String>>>) {
    let g = Group::new(Some(t("Disk health"))).with_footer(t(
        "A separate check of your pools, the disks in them (state and read, write and checksum errors), SMART self-test results (TrueNAS 25.04) and TrueNAS's disk alerts (SMART, disk temperature, pool status). Each new problem is notified once, including problems already there when you turn it on, and its notification goes away when it's fixed. It reads only; nothing changes on your server.",
    ));
    {
        let r = rebuild.clone();
        g.add(&widgets::switch_row(t("Check disk health"), Some(t("In the background, on every saved server")), Some("drive-harddisk-symbolic"), s.disk_health, move |on| {
            update(|p| p.disk_health = on);
            if on {
                notify::disk_check_now();
            }
            r();
        }));
    }
    if s.disk_health {
        let options = prefs::DISK_INTERVALS.iter().map(|m| (*m, interval_label(*m))).collect();
        g.add(&widgets::choice_row(win, t("Check every"), Some("appointment-soon-symbolic"), options, s.disk_health_minutes, |m| update(|p| p.disk_health_minutes = m)));
        for server in servers::all() {
            let st = notify::disk_last(&server.id);
            let when = crate::fmt::relative_ms(st.last_check_at);
            let sub = if st.last_check_at == 0 {
                t("Not checked yet").to_string()
            } else if st.last_result != "ok" {
                f("Last check {a0} couldn't reach the server", &[("a0", &when)])
            } else if st.active.is_empty() {
                f("Last check {a0}: all disks fine", &[("a0", &when)])
            } else {
                p("Last check {a0}: {n} problem", "Last check {a0}: {n} problems", st.active.len() as i64, &[("a0", &when)])
            };
            g.add(&widgets::row(&server.display_name(), Some(&sub), Some("drive-multidisk-symbolic")));
        }
        let w = win.clone();
        g.add(&widgets::button_row(t("Check disks now"), None, Some("view-refresh-symbolic"), move || {
            notify::disk_check_now();
            w.toast(t("Checking your servers…"));
        }));
        let r = rebuild.clone();
        g.add(&widgets::switch_row(t("Also post to ntfy"), Some(t("Send new disk warnings to a topic on your own ntfy server too, for your other devices")), Some("mail-send-symbolic"), s.ntfy_post, move |on| {
            update(|p| p.ntfy_post = on);
            r();
        }));
    }
    body.append(&g.root);
    if !(s.disk_health && s.ntfy_post) {
        return;
    }
    let g = Group::new(Some(t("ntfy topic for disk warnings"))).with_footer(t(
        "TrueCtrl posts each check's new warnings to this topic (server name, pool and disk names, and what's wrong) and contacts nothing else. Redirects are never followed. The access token is optional, stored encrypted, and only sent over HTTPS. If the server has a self-signed certificate, you're asked to trust its fingerprint once.",
    ));
    let server = widgets::entry_row(t("ntfy server"), &s.ntfy_server);
    server.set_input_purpose(gtk::InputPurpose::Url);
    let topic = widgets::entry_row(t("Topic"), &s.ntfy_topic);
    let tok = adw::PasswordEntryRow::builder().title(t("Access token (optional)")).build();
    crate::ui::hint::fits(&tok);
    g.add(&server);
    g.add(&topic);
    g.add(&tok);
    // The saved token is read off the main thread (the keyring); until then saving waits, so an empty
    // field can't wipe it.
    match token.borrow().clone() {
        Some(saved) => tok.set_text(&saved),
        None => {
            let (token, tok) = (token.clone(), tok.clone());
            rt::spawn_local(async move {
                let saved = loop {
                    match rt::run(async { tokio::task::spawn_blocking(servers::ntfy_token).await.unwrap_or(Err(servers::Unread::Silent)) }).await {
                        Ok(s) => break s,
                        Err(servers::Unread::Damaged) => break String::new(),
                        // Not known yet: asked again while the page is there, and saving waits as well.
                        Err(_) => gtk::glib::timeout_future_seconds(2).await,
                    }
                    if tok.root().is_none() {
                        return;
                    }
                };
                if tok.text().is_empty() {
                    tok.set_text(&saved);
                }
                token.replace(Some(saved));
            });
        }
    }
    let msg = widgets::text("", &["caption"]);
    let msg_row = gtk::ListBoxRow::builder().child(&msg).activatable(false).build();
    msg.set_margin_start(14);
    msg.set_margin_end(14);
    msg.set_margin_top(8);
    msg.set_margin_bottom(8);
    g.add(&msg_row);
    let pin = s.ntfy_cert_pin.clone();
    let check: Rc<dyn Fn()> = {
        let (server, topic, tok, msg, msg_row, pin) = (server.clone(), topic.clone(), tok.clone(), msg.clone(), msg_row.clone(), pin.clone());
        Rc::new(move || {
            let r = notify::ntfy_target(&server.text(), &topic.text(), &tok.text(), &pin);
            let (text, error) = match r {
                Err(NtfyProblem::BadServer) => (Some(t("That isn't a valid server address. Use the ntfy server's address only, like https://ntfy.example.com.")), true),
                Err(NtfyProblem::BadTopic) => (Some(t("Topics can only use letters, numbers, - and _, up to 64 characters.")), true),
                Err(NtfyProblem::TokenOverHttp) => (Some(t("An access token is only sent over HTTPS. Use https://, or leave the token empty.")), true),
                _ if server.text().trim().to_lowercase().starts_with("http://") => (Some(t("Plain HTTP: the warnings cross the network unencrypted. Only use it on your own network or VPN.")), false),
                _ => (None, false),
            };
            msg.set_label(text.unwrap_or(""));
            msg_row.set_visible(text.is_some());
            if error { msg.add_css_class("error-text") } else { msg.remove_css_class("error-text") }
        })
    };
    check();
    for e in [&server, &topic] {
        let c = check.clone();
        e.connect_changed(move |_| c());
    }
    {
        let c = check.clone();
        tok.connect_changed(move |_| c());
    }
    if !s.ntfy_cert_pin.is_empty() {
        let r = rebuild.clone();
        let row = widgets::button_row(t("Trusted certificate"), Some(&crate::api::tls::pretty(&s.ntfy_cert_pin)), Some("security-high-symbolic"), move || {
            update(|p| p.ntfy_cert_pin.clear());
            r();
        });
        row.add_suffix(&gtk::Label::builder().label(t("Forget")).css_classes(["accent-text"]).build());
        g.add(&row);
    }
    let (w, r, token2) = (win.clone(), rebuild.clone(), token.clone());
    g.add(&widgets::button_row(t("Save and send a test"), Some(t("Saves the server, topic and token, and posts a test message")), Some("network-server-symbolic"), move || {
        if token2.borrow().is_none() {
            return;
        }
        let target = match notify::ntfy_target(&server.text(), &topic.text(), &tok.text(), &prefs::load().ntfy_cert_pin) {
            Ok(x) => x,
            Err(p0) => {
                w.toast(if matches!(p0, NtfyProblem::NoServer | NtfyProblem::NoTopic) { t("Enter the ntfy server and the topic first.") } else { t("Fix the server, topic or token first.") });
                return;
            }
        };
        update(|p| {
            p.ntfy_server = target.server.clone();
            p.ntfy_topic = target.topic.clone();
        });
        token2.replace(Some(target.token.clone()));
        let (w, r) = (w.clone(), r.clone());
        rt::spawn_local(async move {
            let t2 = target.clone();
            let saved = rt::run(async move { tokio::task::spawn_blocking(move || servers::save_ntfy_token(&t2.token)).await.map_err(|e| anyhow::anyhow!("{e}")).and_then(|x| x) }).await;
            if let Err(e) = saved {
                w.toast(&crate::ui::util::humanize(&e));
                return;
            }
            send_test(&w, target, r);
        });
    }));
    body.append(&g.root);
}

/// Posts the test message; a self-signed (or changed) certificate is shown to trust first.
fn send_test(win: &Window, target: notify::NtfyTarget, rebuild: Rc<dyn Fn()>) {
    let w = win.clone();
    rt::spawn_local(async move {
        let t2 = target.clone();
        let r = rt::run(async move { notify::ntfy_publish(&t2, t("TrueCtrl test"), t("Disk-health warnings from TrueCtrl will arrive in this topic."), Severity::Info).await }).await;
        let host = url::Url::parse(&target.server).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
        match r {
            Ok(()) => w.toast(t("Test message sent")),
            Err(NtfyError::Http(code)) => w.toast(&if code == 401 || code == 403 {
                f("The ntfy server refused (HTTP {a0}). Check the access token and who may publish to this topic.", &[("a0", &code)])
            } else {
                f("The ntfy server answered with an error (HTTP {a0}). Check the address.", &[("a0", &code)])
            }),
            Err(NtfyError::Net(e @ (crate::api::TnError::UntrustedCertificate | crate::api::TnError::PinMismatch))) => {
                let changed = matches!(e, crate::api::TnError::PinMismatch);
                let srv = target.server.clone();
                let cert = rt::run(async move { tokio::task::spawn_blocking(move || crate::api::tls::fetch_cert(&srv)).await.map_err(|e| anyhow::anyhow!("{e}")).and_then(|r| r) }).await;
                match cert {
                    Ok(info) => {
                        let (w2, target, rebuild) = (w.clone(), target.clone(), rebuild.clone());
                        crate::ui::setup::trust_dialog(&w, &info.clone(), changed, move || {
                            update(|p| p.ntfy_cert_pin = info.sha256.clone());
                            rebuild();
                            let mut t3 = target.clone();
                            t3.cert_pin = info.sha256.clone();
                            send_test(&w2, t3, rebuild.clone());
                        });
                    }
                    Err(_) => w.toast(&crate::ui::util::error_message(&e, &host)),
                }
            }
            Err(NtfyError::Net(e)) => w.toast(&crate::ui::util::error_message(&e, &host)),
        }
    });
}

/// Opens Settings › Notifications.
pub fn open(win: &Window) {
    let body = widgets::column();
    let holder: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let token: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let rebuild: Rc<dyn Fn()> = {
        let (w, b, h, tk) = (win.clone(), body.clone(), holder.clone(), token.clone());
        Rc::new(move || {
            let (w, b, h, tk) = (w.clone(), b.clone(), h.clone(), tk.clone());
            // After the switch that asked for it has finished its own signal.
            gtk::glib::idle_add_local_once(move || {
                if let Some(r) = h.borrow().clone() {
                    fill(&w, &b, &r, &tk);
                }
            });
        })
    };
    holder.replace(Some(rebuild.clone()));
    fill(win, &body, &rebuild, &token);
    // A finished check or a change in the push connection updates the page.
    {
        let r = rebuild.clone();
        let last = std::cell::Cell::new((notify::push_state(), notify::checking_now(), notify::disk_checking_now()));
        notify::watch(&body, move || {
            let (was_push, was_checking, was_disk) = last.get();
            let now = (notify::push_state(), notify::checking_now(), notify::disk_checking_now());
            last.set(now);
            if was_push != now.0 || (was_checking && !now.1) || (was_disk && !now.2) {
                r();
            }
        });
    }
    let (page, _) = widgets::page(t("Notifications"), &widgets::scroll(&body));
    // The holder keeps a reference cycle only while the page lives.
    page.connect_hidden(move |_| {
        holder.replace(None);
    });
    win.push(&page);
}

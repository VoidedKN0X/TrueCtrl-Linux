// SPDX-License-Identifier: GPL-3.0-only
//! Sharing (SharingScreen.kt, SharingRepository.kt): SMB and NFS shares (turn them on and off, open
//! one to edit or delete it, create new ones), who's connected over SMB, and the services behind
//! them (start, stop, restart, start on boot). The last state is kept offline per server (cache
//! kind "sharing").
//!
//! Targets for [open_target]:
//! - `services` — the Sharing tab on its Services section
//! - `share/smb/new`, `share/nfs/new` — a new SMB or NFS share
//! - `share/smb/<id>`, `share/nfs/<id>` — edit one share

mod edit;

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::sharing::{self as api, ServiceInfo, ServiceVerb, ShareInfo, ShareKind, SharingCache, SharingSnapshot, service_label};
use crate::api::{Connection, TnError};
use crate::data::{cache, session};
use crate::i18n::{f, p, t};
use crate::rt;
use crate::ui::widgets::{self, BOTTOM_CLEARANCE, Group};
use crate::ui::window::Window;

const POLL_S: u32 = 20;

#[derive(Default)]
struct State {
    server_id: Option<String>,
    snapshot: SharingSnapshot,
    /// Unix ms; 0 until something was read or found in the offline copy.
    updated_at: i64,
    error: Option<TnError>,
    loading: bool,
}

type Watchers = Vec<(glib::WeakRef<gtk::Widget>, std::rc::Weak<dyn Fn()>)>;

/// The Sharing state, shared by the tab and the share editor.
#[derive(Clone)]
struct Store {
    state: Rc<RefCell<State>>,
    watchers: Rc<RefCell<Watchers>>,
    busy: Rc<Cell<bool>>,
    again: Rc<Cell<bool>>,
}

thread_local! {
    static STORE: Store = Store {
        state: Rc::default(),
        watchers: Rc::default(),
        busy: Rc::default(),
        again: Rc::default(),
    };
    /// Shows the Services section (set by the `services` target).
    static SECTION: RefCell<Option<Rc<dyn Fn(u32)>>> = const { RefCell::new(None) };
}

fn store() -> Store {
    STORE.with(|s| s.clone())
}

impl Store {
    /// Calls `f` after every change, while `owner` is alive.
    fn watch(&self, owner: &impl IsA<gtk::Widget>, f: impl Fn() + 'static) {
        self.watchers.borrow_mut().push((owner.upcast_ref::<gtk::Widget>().downgrade(), crate::ui::release::tie(owner, Rc::new(f))));
    }

    fn changed(&self) {
        let fs: Vec<Rc<dyn Fn()>> = {
            let mut w = self.watchers.borrow_mut();
            w.retain(|(r, f)| r.upgrade().is_some() && f.strong_count() > 0);
            w.iter().filter_map(|(_, f)| f.upgrade()).collect()
        };
        for f in fs {
            f();
        }
    }

    fn snapshot(&self) -> SharingSnapshot {
        self.state.borrow().snapshot.clone()
    }

    async fn switch_to_active(&self) {
        let Some(server) = session::active() else {
            *self.state.borrow_mut() = State::default();
            self.changed();
            return;
        };
        if self.state.borrow().server_id.as_deref() == Some(server.id.as_str()) {
            return;
        }
        *self.state.borrow_mut() = State { server_id: Some(server.id.clone()), ..State::default() };
        self.changed();
        let id = server.id.clone();
        let cached: Option<SharingCache> = rt::run(async move { cache::read_json(api::CACHE_KIND, &id) }).await;
        if let Some(c) = cached {
            let mut s = self.state.borrow_mut();
            if s.server_id.as_deref() == Some(server.id.as_str()) && s.updated_at == 0 {
                s.snapshot = c.snapshot;
                s.updated_at = c.updated_at;
            }
        }
        self.changed();
    }

    /// Reads everything again. True when it worked (for the polling back-off).
    async fn refresh(&self) -> bool {
        if self.busy.get() {
            self.again.set(true);
            // Wait for the running refresh, so callers see the new state.
            while self.busy.get() {
                glib::timeout_future(std::time::Duration::from_millis(100)).await;
            }
            return self.state.borrow().error.is_none();
        }
        self.busy.set(true);
        let mut ok;
        loop {
            ok = self.refresh_once().await;
            if !self.again.replace(false) {
                break;
            }
        }
        self.busy.set(false);
        ok
    }

    async fn refresh_once(&self) -> bool {
        self.switch_to_active().await;
        let Some(server) = session::active() else { return true };
        let Some(caps) = session::caps() else {
            let mut s = self.state.borrow_mut();
            s.error = session::access().error;
            s.loading = false;
            drop(s);
            self.changed();
            return false;
        };
        let Some(conn) = session::conn() else { return false };
        self.state.borrow_mut().loading = true;
        let id = server.id.clone();
        let r = rt::run(async move {
            let snapshot = api::read(&conn, caps).await?;
            let now = crate::fmt::now_ms();
            cache::write_json(api::CACHE_KIND, &id, &SharingCache { updated_at: now, snapshot: snapshot.clone() });
            Ok::<_, TnError>((snapshot, now))
        })
        .await;
        let ok = r.is_ok();
        {
            let mut s = self.state.borrow_mut();
            if s.server_id.as_deref() == Some(server.id.as_str()) {
                match r {
                    Ok((snapshot, now)) => {
                        s.snapshot = snapshot;
                        s.updated_at = now;
                        s.error = None;
                    }
                    Err(e) => s.error = Some(e),
                }
                s.loading = false;
            }
        }
        self.changed();
        ok
    }

    fn refresh_soon(&self) {
        let s = self.clone();
        rt::spawn_local(async move {
            s.refresh().await;
        });
    }
}

/// Runs `make(connection)` on Tokio, says `done` or what went wrong, then refreshes.
fn act<F, Fut>(win: &Window, done: String, make: F)
where
    F: FnOnce(Connection) -> Fut + Send + 'static,
    Fut: Future<Output = Result<(), TnError>> + Send + 'static,
{
    let conn = session::conn();
    let win = win.clone();
    rt::spawn_local(async move {
        let r = rt::run(async move {
            let c = conn.ok_or_else(|| TnError::Unreachable("no server".into()))?;
            make(c).await
        })
        .await;
        match r {
            Ok(()) => win.toast(&done),
            Err(e) => win.toast(&crate::ui::util::humanize(&anyhow::Error::new(e))),
        }
        store().refresh().await;
    });
}

/// Asks before doing something; `on` gets whether it was confirmed.
pub(crate) fn ask(win: &Window, title: &str, body: &str, confirm_label: &str, destructive: bool, on: impl Fn(bool) + 'static) {
    let d = adw::AlertDialog::new(Some(title), Some(body));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", confirm_label)]);
    d.set_response_appearance("ok", if destructive { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    d.connect_response(None, move |_, r| on(r == "ok"));
    d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
    d.present(Some(win.widget()));
}

/// The Sharing tab's content, under its header.
pub fn tab(win: &Window, header: &adw::HeaderBar) -> gtk::Widget {
    let store = store();
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(&widgets::tab_title(t("Sharing")));
    let section = Rc::new(Cell::new(0u32));
    let toggles = adw::ToggleGroup::builder().css_classes(["round", "share-sections"]).homogeneous(true).build();
    toggles.set_margin_start(14);
    toggles.set_margin_end(14);
    toggles.set_margin_bottom(4);
    toggles.add(adw::Toggle::builder().label(t("Shares")).name("shares").build());
    toggles.add(adw::Toggle::builder().label(t("Services")).name("services").build());
    toggles.set_active(0);
    outer.append(&toggles);
    outer.append(&crate::ui::parts::connection_banner(win));
    let stale = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(&stale);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_margin_bottom(BOTTOM_CLEARANCE);
    outer.append(&widgets::scroll(&body));

    let render: Rc<dyn Fn()> = {
        let (win, body, stale, section) = (win.clone(), body.clone(), stale.clone(), section.clone());
        Rc::new(move || render(&win, &body, &stale, section.get()))
    };
    {
        let (r, section) = (render.clone(), section.clone());
        toggles.connect_active_notify(move |g| {
            section.set(g.active());
            r();
        });
    }
    {
        let tg = toggles.clone();
        SECTION.with(|s| s.replace(Some(Rc::new(move |i| tg.set_active(i)))));
    }
    // Pull to refresh on Android: a refresh button here.
    let s = store.clone();
    header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Refresh"), move |_| {
        if !session::access().connected {
            session::reconnect();
        }
        s.refresh_soon();
    }));
    let r = render.clone();
    store.watch(&body, move || r());
    let r = render.clone();
    session::watch_access(&body, move || r());
    let s = store.clone();
    session::watch_active(&body, move || s.refresh_soon());
    let s = store.clone();
    session::on_connected(&body, move || s.refresh_soon());
    let s = store.clone();
    crate::ui::parts::poll(&body, POLL_S, 300, move || {
        let s = s.clone();
        async move { s.refresh().await }
    });
    let s = store.clone();
    rt::spawn_local(async move { s.switch_to_active().await });
    render();
    outer.upcast()
}

fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
        crate::ui::release::removed(&c);
    }
}

fn row_switch(active: bool, on: impl Fn(bool) + 'static) -> gtk::Switch {
    let s = gtk::Switch::builder().active(active).valign(gtk::Align::Center).build();
    s.connect_state_set(move |_, v| {
        on(v);
        glib::Propagation::Proceed
    });
    s
}

/// "Running  ·  Starts on boot".
fn service_state(s: &ServiceInfo) -> String {
    format!("{}  ·  {}", if s.running() { t("Running") } else { t("Stopped") }, if s.enable { t("Starts on boot") } else { t("Doesn't start on boot") })
}

fn render(win: &Window, body: &gtk::Box, stale: &gtk::Box, section: u32) {
    clear(body);
    clear(stale);
    let store = store();
    let st = store.state.borrow();
    let access = session::access();
    if access.connected || access.error.is_none() {
        if let (Some(err), true) = (&st.error, st.updated_at > 0) {
            let s = store.clone();
            stale.append(&crate::ui::parts::stale_banner(st.updated_at / 1000, &anyhow::Error::new(err.clone()), move || s.refresh_soon()));
        }
    }
    if st.updated_at == 0 {
        let title = if access.loading || st.loading { t("Loading…") } else { t("Not loaded yet") };
        body.append(&widgets::empty("folder-remote-symbolic", title, Some(t("SMB and NFS shares and the services behind them."))));
        return;
    }
    let caps = session::caps();
    let has = |m: &str| caps.as_ref().is_some_and(|c| c.has(m));
    let can_smb = has("sharing.smb.update") && session::can_write(&["SHARING_SMB_WRITE"]);
    let can_nfs = has("sharing.nfs.update") && session::can_write(&["SHARING_NFS_WRITE"]);
    let can_smb_create = has("sharing.smb.create") && session::can_write(&["SHARING_SMB_WRITE"]);
    let can_nfs_create = has("sharing.nfs.create") && session::can_write(&["SHARING_NFS_WRITE"]);
    let can_service_update = has("service.update") && session::can_write(&["SERVICE_WRITE"]);
    let can_control = (has("service.control") || has("service.start")) && session::can_write(&["SERVICE_WRITE"]);
    let snap = &st.snapshot;

    if section == 0 {
        for kind in [ShareKind::Smb, ShareKind::Nfs] {
            let (shares, can_edit, can_create) = match kind {
                ShareKind::Smb => (&snap.smb, can_smb, can_smb_create),
                ShareKind::Nfs => (&snap.nfs, can_nfs, can_nfs_create),
            };
            let g = Group::new(Some(if kind == ShareKind::Smb { t("SMB shares") } else { t("NFS shares") }));
            let service = snap.service_for(kind);
            if shares.is_empty() && !can_create {
                g.set_footer(Some(t("None set up on this server.")));
            } else if service.is_some_and(|s| !s.running()) {
                g.set_footer(Some(&f("The {a0} service isn't running, so these shares can't be reached. Start it under Services.", &[("a0", &kind.label())])));
            }
            for s in shares {
                g.add(&share_row(win, s, can_edit));
            }
            if can_create {
                let w = win.clone();
                let title = if kind == ShareKind::Smb { t("New SMB share") } else { t("New NFS share") };
                g.add(&widgets::nav_row(title, None, Some("list-add-symbolic"), move || edit::open(&w, kind, None)));
            }
            body.append(&g.root);
            // Who's connected, between the SMB and NFS shares.
            if let (ShareKind::Smb, Some(sessions)) = (kind, &snap.smb_sessions) {
                let n = sessions.len() as i64;
                let g = Group::new(Some(&p("{n} SMB connection", "{n} SMB connections", n, &[])));
                if sessions.is_empty() {
                    g.set_footer(Some(t("Nobody is connected right now.")));
                }
                for s in sessions {
                    g.add(&widgets::row(&s.user, Some(&s.machine), None));
                }
                body.append(&g.root);
            }
        }
    } else {
        let g = Group::new(None);
        g.set_footer(Some(if can_control || can_service_update {
            t("The switch sets whether a service starts on boot. Tap a service to start, stop or restart it.")
        } else {
            t("Services can't be changed with this user or in read-only mode.")
        }));
        for s in &snap.services {
            let label = service_label(&s.service);
            let r = widgets::row(&label, Some(&service_state(s)), None);
            if s.enable && !s.running() {
                r.add_css_class("share-warning");
            }
            if can_control {
                r.set_activatable(true);
                let (w, s) = (win.clone(), s.clone());
                r.connect_activated(move |_| service_menu(&w, &s));
            }
            if can_service_update {
                let (w, s) = (win.clone(), s.clone());
                r.add_suffix(&row_switch(s.enable, move |on| {
                    let label = service_label(&s.service);
                    let done = if on { f("{a0} starts on boot", &[("a0", &label)]) } else { f("{a0} no longer starts on boot", &[("a0", &label)]) };
                    let s = s.clone();
                    act(&w, done, move |c| async move { api::set_service_enabled(&c, &s, on).await });
                }));
            }
            g.add(&r);
        }
        body.append(&g.root);
    }
}

fn verb_label(v: ServiceVerb) -> &'static str {
    match v {
        ServiceVerb::Start => t("Start"),
        ServiceVerb::Stop => t("Stop"),
        ServiceVerb::Restart => t("Restart"),
    }
}

fn service_menu(win: &Window, s: &ServiceInfo) {
    let verbs = if s.running() { vec![ServiceVerb::Restart, ServiceVerb::Stop] } else { vec![ServiceVerb::Start] };
    let label = service_label(&s.service);
    let (w, s) = (win.clone(), s.clone());
    widgets::choose(win, &label, None, verbs.iter().map(|v| (*v, verb_label(*v).to_string())).collect(), None, move |verb| {
        let label = service_label(&s.service);
        let control = session::caps().is_some_and(|c| c.has_service_control());
        if verb == ServiceVerb::Start {
            let s = s.clone();
            act(&w, f("{a0} started", &[("a0", &label)]), move |c| async move { api::control(&c, &s, verb, control).await });
            return;
        }
        let stop = verb == ServiceVerb::Stop;
        let (title, body) = if stop {
            (
                f("Stop {a0}?", &[("a0", &label)]),
                t("Everything using this service is disconnected until it's started again. If it's set to start on boot, it starts again after the next reboot."),
            )
        } else {
            (f("Restart {a0}?", &[("a0", &label)]), t("Connected clients are disconnected for a moment while the service restarts."))
        };
        let (w2, s2) = (w.clone(), s.clone());
        widgets::confirm(&w, &title, Some(body), verb_label(verb), stop, move || {
            let label = service_label(&s2.service);
            let done = if stop { f("{a0} stopped", &[("a0", &label)]) } else { f("{a0} restarted", &[("a0", &label)]) };
            let s = s2.clone();
            act(&w2, done, move |c| async move { api::control(&c, &s, verb, control).await });
        });
    });
}

/// TrueNAS share purposes in words; unknown ones are shown as TrueNAS names them.
fn purpose_label(p: &str) -> String {
    match p {
        "TIMEMACHINE_SHARE" | "ENHANCED_TIMEMACHINE" => t("Time Machine").into(),
        "MULTIPROTOCOL_SHARE" | "MULTI_PROTOCOL_NFS" => t("Multiprotocol (SMB and NFS)").into(),
        "TIME_LOCKED_SHARE" | "TIME_LOCKED" => t("Time-locked").into(),
        "PRIVATE_DATASETS_SHARE" | "PRIVATE_DATASETS" => t("Private datasets").into(),
        "EXTERNAL_SHARE" => t("External share").into(),
        "VEEAM_REPOSITORY_SHARE" => t("Veeam repository").into(),
        "FCP_SHARE" => t("Final Cut Pro").into(),
        "READ_ONLY" => t("Read-only").into(),
        _ => {
            let lower = p.to_lowercase().replace('_', " ");
            let mut c = lower.chars();
            c.next().map(|x| x.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

fn share_row(win: &Window, s: &ShareInfo, can_edit: bool) -> adw::ActionRow {
    let mut details: Vec<String> = vec![];
    if s.kind == ShareKind::Smb && !s.path.trim().is_empty() {
        details.push(s.path.clone());
    }
    if !s.comment.trim().is_empty() {
        details.push(s.comment.clone());
    }
    if !s.extra.trim().is_empty() && s.extra != "DEFAULT_SHARE" && s.extra != "LEGACY_SHARE" {
        details.push(purpose_label(&s.extra));
    }
    if s.readonly {
        details.push(t("Read-only").into());
    }
    if s.locked {
        details.push(t("Dataset locked, not available").into());
    }
    if !s.enabled {
        details.push(t("Turned off").into());
    }
    let r = widgets::row(s.title(), Some(&details.join("\n")), None);
    r.set_subtitle_lines(8);
    if s.locked {
        r.add_css_class("share-warning");
    } else if !s.enabled {
        r.add_css_class("share-muted");
    }
    if can_edit {
        let (w, share) = (win.clone(), s.clone());
        let sw = gtk::Switch::builder().active(s.enabled).valign(gtk::Align::Center).build();
        sw.connect_state_set(move |_, on| {
            toggle(&w, &share, on);
            glib::Propagation::Proceed
        });
        r.add_suffix(&sw);
    }
    // Opens the share's settings (read-only without the role; delete is there too).
    r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    r.set_activatable(true);
    let (w, kind, id) = (win.clone(), s.kind, s.id);
    r.connect_activated(move |_| edit::open(&w, kind, Some(id)));
    r
}

fn toggle(win: &Window, share: &ShareInfo, on: bool) {
    let name = share.title().to_string();
    let (kind, id) = (share.kind, share.id);
    if on {
        act(win, f("{a0} turned on", &[("a0", &name)]), move |c| async move { api::set_share_enabled(&c, kind, id, true).await });
        return;
    }
    let w = win.clone();
    ask(
        win,
        &f("Turn off {a0}?", &[("a0", &name)]),
        t("Clients lose access to this share until it's turned on again. Its settings and data stay as they are."),
        t("Turn off"),
        true,
        move |ok| {
            if ok {
                act(&w, f("{a0} turned off", &[("a0", &name)]), move |c| async move { api::set_share_enabled(&c, kind, id, false).await });
            } else {
                // Puts the switch back.
                store().changed();
            }
        },
    );
}

/// Opens one of this area's screens from a target (see the module comment); false when it isn't one.
pub fn open_target(win: &Window, parts: &[&str]) -> bool {
    match parts {
        ["services"] => {
            win.select_tab("sharing");
            if let Some(f) = SECTION.with(|s| s.borrow().clone()) {
                f(1);
            }
            true
        }
        ["share", kind, which] => {
            let Some(kind) = ShareKind::parse(kind) else { return false };
            match *which {
                "new" => edit::open(win, kind, None),
                id => match id.parse::<i64>() {
                    Ok(id) => edit::open(win, kind, Some(id)),
                    Err(_) => return false,
                },
            }
            true
        }
        _ => false,
    }
}

/// Creates (`id` None) or edits an SMB or NFS share; `kind` is "SMB" or "NFS" (ShareEditScreen.kt).
/// Called from other areas (Storage).
#[allow(dead_code)]
pub fn open_share_edit(win: &Window, kind: &str, id: Option<i64>) {
    if let Some(k) = ShareKind::parse(kind) {
        edit::open(win, k, id);
    }
}

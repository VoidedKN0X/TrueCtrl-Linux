// SPDX-License-Identifier: GPL-3.0-only
//! Creates or edits an SMB or NFS share (ShareEditScreen.kt). Shows whether the service behind the
//! share is running and offers to start it, and deletes an existing share after asking.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use crate::api::protection::DatasetLite;
use crate::api::sharing::{self as api, NfsForm, ServiceInfo, ShareKind, SmbForm, service_label, share_path, shareable};
use crate::api::{Connection, TnError};
use crate::data::session;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

use super::{ask, service_state, store};

#[derive(Default)]
struct Form {
    smb: SmbForm,
    nfs: NfsForm,
    name_touched: bool,
}

#[derive(Clone)]
struct Editor {
    win: Window,
    kind: ShareKind,
    id: Option<i64>,
    page: adw::NavigationPage,
    body: gtk::Box,
    form: Rc<RefCell<Form>>,
    loaded: Rc<Cell<bool>>,
    busy: Rc<Cell<bool>>,
    purposes: Rc<RefCell<Vec<(String, String)>>>,
    datasets: Rc<RefCell<Option<Vec<DatasetLite>>>>,
    /// Redraws the parts that depend on the form (validity, errors, title).
    validate: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
    /// Redraws the service group.
    service_box: gtk::Box,
    /// Redraws the purpose row when the purposes arrive.
    purpose_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
}

pub fn open(win: &Window, kind: ShareKind, id: Option<i64>) {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(&crate::ui::parts::connection_banner(win));
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_vexpand(true);
    outer.append(&body);
    let title = match (id, kind) {
        (None, ShareKind::Smb) => t("New SMB share"),
        (None, ShareKind::Nfs) => t("New NFS share"),
        _ => t("Share"),
    };
    let (page, _header) = widgets::page(title, &outer);
    let ed = Editor {
        win: win.clone(),
        kind,
        id,
        page: page.clone(),
        body,
        form: Rc::new(RefCell::new(Form { name_touched: id.is_some(), ..Form::default() })),
        loaded: Rc::new(Cell::new(id.is_none())),
        busy: Rc::default(),
        purposes: Rc::default(),
        datasets: Rc::default(),
        validate: Rc::default(),
        service_box: gtk::Box::new(gtk::Orientation::Vertical, 0),
        purpose_slot: Rc::default(),
    };
    if id.is_none() {
        ed.build();
    } else {
        ed.body.append(&widgets::empty("folder-remote-symbolic", t("Loading…"), None));
    }
    let e = ed.clone();
    store().watch(&ed.service_box, move || e.render_service());
    let e = ed.clone();
    session::on_connected(&ed.body, move || e.load());
    if session::access().connected {
        ed.load();
    }
    win.push(&page);
}

fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
        crate::ui::release::removed(&c);
    }
}

impl Editor {
    fn can_save(&self) -> bool {
        let m = format!("{}.{}", self.kind.ns(), if self.id.is_none() { "create" } else { "update" });
        session::has(&m) && session::can_write(&[self.kind.role()])
    }

    fn can_delete(&self) -> bool {
        self.id.is_some() && session::has(&format!("{}.delete", self.kind.ns())) && session::can_write(&[self.kind.role()])
    }

    fn can_start() -> bool {
        (session::has("service.control") || session::has("service.start")) && session::has("service.update") && session::can_write(&["SERVICE_WRITE"])
    }

    fn new_api() -> bool {
        api::smb_new_api(session::caps().as_deref())
    }

    fn service(&self) -> Option<ServiceInfo> {
        store().snapshot().service_for(self.kind).cloned()
    }

    /// Refreshes the services, loads the datasets, the SMB purposes and the share itself.
    fn load(&self) {
        store().refresh_soon();
        let Some(conn) = session::conn() else { return };
        let Some(caps) = session::caps() else { return };
        if self.datasets.borrow().is_none() && caps.has("pool.dataset.query") {
            let (e, c) = (self.clone(), conn.clone());
            rt::spawn_local(async move {
                if let Ok(list) = rt::run(async move { crate::api::protection::datasets(&c).await }).await {
                    e.datasets.replace(Some(list));
                }
            });
        }
        if self.kind == ShareKind::Smb {
            let (e, c, caps2) = (self.clone(), conn.clone(), caps.clone());
            let new_api = Self::new_api();
            rt::spawn_local(async move {
                let list = rt::run(async move { api::smb_purposes(&c, caps2, new_api).await }).await;
                e.purposes.replace(list);
                let slot = e.purpose_slot.borrow().clone();
                if let Some(f) = slot {
                    f();
                }
            });
        }
        if let (Some(id), false) = (self.id, self.loaded.get()) {
            let (e, kind) = (self.clone(), self.kind);
            rt::spawn_local(async move {
                let r = rt::run(async move { api::share_raw(&conn, kind, id).await }).await;
                if e.loaded.get() {
                    return;
                }
                match r {
                    Ok(Some(raw)) => {
                        {
                            let mut form = e.form.borrow_mut();
                            match kind {
                                ShareKind::Smb => form.smb = SmbForm::from(&raw),
                                ShareKind::Nfs => form.nfs = NfsForm::from(&raw),
                            }
                        }
                        e.loaded.set(true);
                        e.build();
                    }
                    Ok(None) => e.load_failed(TnError::Call { errname: Some("ENOENT".into()), detail: None }),
                    Err(err) => e.load_failed(err),
                }
            });
        }
    }

    fn load_failed(&self, err: TnError) {
        clear(&self.body);
        let msg = crate::ui::util::humanize(&anyhow::Error::new(err));
        self.body.append(&widgets::empty("folder-remote-symbolic", t("Couldn't load this share"), Some(&msg)));
    }

    fn title(&self) -> String {
        let form = self.form.borrow();
        match (self.id, self.kind) {
            (None, ShareKind::Smb) => t("New SMB share").into(),
            (None, ShareKind::Nfs) => t("New NFS share").into(),
            (_, ShareKind::Smb) => Some(form.smb.name.clone()).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| t("Share").into()),
            (_, ShareKind::Nfs) => form.nfs.path.rsplit('/').next().filter(|n| !n.trim().is_empty()).map(str::to_string).unwrap_or_else(|| t("Share").into()),
        }
    }

    fn path(&self) -> String {
        let form = self.form.borrow();
        if self.kind == ShareKind::Smb { form.smb.path.clone() } else { form.nfs.path.clone() }
    }

    fn path_ok(&self) -> bool {
        let p = self.path();
        let p = p.trim();
        p.starts_with("/mnt/") && p.len() > 5
    }

    fn valid(&self) -> bool {
        let form = self.form.borrow();
        let name_ok = self.kind == ShareKind::Nfs || SmbForm::name_valid(&form.smb.name);
        let nfs_ok = self.kind == ShareKind::Smb
            || (!form.nfs.mapping_conflict() && form.nfs.network_list().len() <= NfsForm::MAX_ENTRIES && form.nfs.host_list().len() <= NfsForm::MAX_ENTRIES);
        drop(form);
        self.path_ok() && name_ok && nfs_ok
    }

    fn revalidate(&self) {
        let v = self.validate.borrow().clone();
        if let Some(v) = v {
            v();
        }
    }

    /// The service group: whether it runs and starts on boot, with a button to fix it.
    fn render_service(&self) {
        clear(&self.service_box);
        let Some(service) = self.service() else { return };
        let label = self.kind.label();
        let ok = service.running() && service.enable;
        let g = Group::new(Some(t("Service")));
        if !ok {
            g.set_footer(Some(&f("Shares only work while the {a0} service is running. Set it to start on boot so they keep working after a restart.", &[("a0", &label)])));
        }
        let r = widgets::row(&f("{a0} service", &[("a0", &label)]), Some(&service_state(&service)), None);
        if !ok {
            r.add_css_class("share-warning");
        }
        g.add(&r);
        if !ok && Self::can_start() && !self.busy.get() {
            let title = if service.running() { t("Start on boot") } else { t("Start and start on boot") };
            let e = self.clone();
            g.add(&widgets::button_row(title, None, Some("media-playback-start-symbolic"), move || e.start_service(&service, false)));
        }
        self.service_box.append(&g.root);
    }

    /// Starts the service and sets it to start on boot. `then_close`: from the offer after saving.
    fn start_service(&self, service: &ServiceInfo, then_close: bool) {
        self.busy.set(true);
        self.render_service();
        self.revalidate();
        let conn = session::conn();
        let control = session::caps().is_some_and(|c| c.has_service_control());
        let (e, svc) = (self.clone(), service.clone());
        rt::spawn_local(async move {
            let s2 = svc.clone();
            let r = rt::run(async move {
                let c: Connection = conn.ok_or_else(|| TnError::Unreachable("no server".into()))?;
                api::start_and_enable(&c, &s2, control).await
            })
            .await;
            store().refresh().await;
            e.busy.set(false);
            e.render_service();
            e.revalidate();
            let msg = match r {
                Ok(()) => f("{a0} started", &[("a0", &service_label(&svc.service))]),
                Err(err) => crate::ui::util::humanize(&anyhow::Error::new(err)),
            };
            if then_close {
                e.finish(&msg);
            } else {
                e.win.toast(&msg);
            }
        });
    }

    fn finish(&self, message: &str) {
        self.win.toast(message);
        self.win.nav().pop_to_page(&self.page);
        self.win.pop();
    }

    fn build(&self) {
        clear(&self.body);
        let can_save = self.can_save();
        let col = widgets::column();
        if let Some(parent) = self.service_box.parent().and_downcast::<gtk::Box>() {
            parent.remove(&self.service_box);
        }
        self.render_service();
        col.append(&self.service_box);

        // Path
        let g_path = Group::new(Some(t("Path")));
        let path = widgets::entry_row(t("Path"), &self.path());
        path.set_sensitive(can_save);
        path.set_input_purpose(gtk::InputPurpose::Url);
        g_path.add(&path);
        if can_save {
            let pick = widgets::icon_button("folder-symbolic", t("Pick a dataset"), |_| {});
            pick.set_valign(gtk::Align::Center);
            path.add_suffix(&pick);
            let e = self.clone();
            pick.connect_clicked(move |_| e.pick_dataset());
            let e = self.clone();
            g_path.add(&widgets::nav_row(t("Pick a dataset"), None, Some("folder-symbolic"), move || e.pick_dataset()));
        }
        col.append(&g_path.root);

        // Kind-specific fields
        let name_entry: Option<adw::EntryRow>;
        let mut share_group: Option<Group> = None;
        let mut mapping: Option<(Group, Vec<(adw::EntryRow, u8)>)> = None;
        let mut client_fields: Vec<(gtk::TextView, bool)> = vec![];
        match self.kind {
            ShareKind::Smb => {
                let (g, name) = self.smb_fields(&col, can_save);
                share_group = Some(g);
                name_entry = Some(name);
            }
            ShareKind::Nfs => {
                name_entry = None;
                let (m, clients) = self.nfs_fields(&col, can_save);
                mapping = Some(m);
                client_fields = clients;
            }
        }

        // Path entry: fills in the name of a new SMB share until it's typed.
        {
            let (e, name_entry) = (self.clone(), name_entry.clone());
            path.connect_changed(move |p| {
                let v = p.text().to_string();
                let mut set_name = None;
                {
                    let mut form = e.form.borrow_mut();
                    match e.kind {
                        ShareKind::Smb => {
                            form.smb.path = v.clone();
                            if !form.name_touched {
                                let n = v.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
                                form.smb.name = n.clone();
                                set_name = Some(n);
                            }
                        }
                        ShareKind::Nfs => form.nfs.path = v.clone(),
                    }
                }
                if let (Some(n), Some(ne)) = (set_name, &name_entry) {
                    ne.set_text(&n);
                    // Setting the text isn't the user typing.
                    e.form.borrow_mut().name_touched = false;
                }
                e.revalidate();
            });
        }

        // Save
        let save_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        save_box.set_margin_start(16);
        save_box.set_margin_end(16);
        save_box.set_margin_top(12);
        save_box.set_margin_bottom(12);
        let save = widgets::cta(if self.id.is_none() { t("Create share") } else { t("Save") }, None, |_| {});
        if can_save {
            save_box.append(&save);
            let e = self.clone();
            save.connect_clicked(move |_| e.save());
        } else {
            let read_only = session::active().is_some_and(|s| s.read_only);
            let text = if read_only {
                t("Read-only mode is on for this server, so changes are hidden. Turn it off in Servers to make changes.").to_string()
            } else {
                f("Changing shares needs the {a0} role.", &[("a0", &self.kind.role())])
            };
            save_box.append(&widgets::text(&text, &["dim-label", "caption"]));
        }
        let spinner = adw::Spinner::builder().halign(gtk::Align::Start).visible(false).build();
        spinner.set_size_request(24, 24);
        save_box.append(&spinner);
        col.append(&save_box);

        if self.can_delete() {
            let g = Group::new(None);
            let e = self.clone();
            let r = widgets::button_row(t("Delete share"), Some(t("Only the share; the dataset and its files stay")), Some("user-trash-symbolic"), move || e.confirm_delete());
            r.add_css_class("share-critical");
            g.add(&r);
            col.append(&g.root);
        }

        // What follows the form: errors, the Save button, the title.
        let validate: Rc<dyn Fn()> = {
            let e = self.clone();
            Rc::new(move || {
                let path_text = e.path();
                let bad_path = !path_text.is_empty() && !e.path_ok();
                if bad_path { path.add_css_class("error") } else { path.remove_css_class("error") }
                g_path.set_footer(Some(if bad_path { t("Use a path under /mnt/, like /mnt/tank/media.") } else { t("The folder to share, inside a pool under /mnt/. Pick a dataset to use its mount point.") }));
                let form = e.form.borrow();
                if let (Some(ne), Some(g)) = (&name_entry, &share_group) {
                    let bad = !form.smb.name.is_empty() && !SmbForm::name_valid(&form.smb.name);
                    if bad { ne.add_css_class("error") } else { ne.remove_css_class("error") }
                    g.set_footer(if bad { Some(t("Up to 80 characters, without \\ / [ ] : | < > + = ; , * ? \" or %. Not global, printers or homes.")) } else { None });
                }
                if let Some((g, entries)) = &mapping {
                    let conflict = form.nfs.mapping_conflict();
                    g.set_footer(Some(if conflict {
                        t("Use either map root or map all, not both.")
                    } else {
                        t("Optional. A TrueNAS user or group name. Map root: the client's root acts as this user. Map all: every client user does.")
                    }));
                    for (en, _) in entries {
                        if conflict && !en.text().trim().is_empty() { en.add_css_class("error") } else { en.remove_css_class("error") }
                    }
                }
                for (tv, hosts) in &client_fields {
                    let n = if *hosts { form.nfs.host_list().len() } else { form.nfs.network_list().len() };
                    if n > NfsForm::MAX_ENTRIES { tv.add_css_class("error") } else { tv.remove_css_class("error") }
                }
                drop(form);
                let busy = e.busy.get();
                save.set_sensitive(e.valid() && !busy && session::access().connected);
                spinner.set_visible(busy);
                e.page.set_title(&e.title());
            })
        };
        self.validate.replace(Some(validate.clone()));
        validate();
        let v = validate.clone();
        session::watch_access(&col, move || v());
        self.body.append(&widgets::scroll(&col));
    }

    fn switch_row(&self, g: &Group, title: &str, subtitle: &str, value: bool, enabled: bool, set: impl Fn(&mut Form, bool) + 'static) -> Option<adw::SwitchRow> {
        if enabled {
            let e = self.clone();
            let r = widgets::switch_row(title, Some(subtitle), None, value, move |v| {
                set(&mut e.form.borrow_mut(), v);
                e.revalidate();
            });
            g.add(&r);
            Some(r)
        } else {
            g.add(&widgets::row(title, Some(&format!("{subtitle}\n{}", if value { t("On") } else { t("Off") })), None));
            None
        }
    }

    fn text_entry(&self, g: &Group, title: &str, value: &str, enabled: bool, set: impl Fn(&mut Form, String) + 'static) -> adw::EntryRow {
        let r = widgets::entry_row(title, value);
        r.set_sensitive(enabled);
        let e = self.clone();
        r.connect_changed(move |r| {
            set(&mut e.form.borrow_mut(), r.text().to_string());
            e.revalidate();
        });
        g.add(&r);
        r
    }

    /// A field whose name is long: the name stands above it and may wrap (in the field it would end in "…").
    fn long_entry(&self, g: &Group, title: &str, value: &str, enabled: bool, set: impl Fn(&mut Form, String) + 'static) -> adw::EntryRow {
        let l = widgets::text(title, &["caption", "dim-label"]);
        l.set_margin_start(12);
        l.set_margin_end(12);
        l.set_margin_top(10);
        g.add(&gtk::ListBoxRow::builder().child(&l).activatable(false).selectable(false).focusable(false).css_classes(["field-name"]).build());
        let r = self.text_entry(g, "", value, enabled, set);
        widgets::named_by(&r, &l);
        r
    }

    fn smb_fields(&self, col: &gtk::Box, enabled: bool) -> (Group, adw::EntryRow) {
        let new_api = Self::new_api();
        let f0 = self.form.borrow().smb.clone();
        let g = Group::new(Some(t("Share")));
        let name = self.text_entry(&g, t("Name"), &f0.name, enabled, |f, v| {
            f.smb.name = v;
            f.name_touched = true;
        });
        self.long_entry(&g, t("Description (optional)"), &f0.comment, enabled, |f, v| f.smb.comment = v);
        // The purpose row, redrawn when the purposes arrive.
        let slot: Rc<RefCell<Option<adw::ActionRow>>> = Rc::default();
        col.append(&g.root);

        let access = Group::new(Some(t("Access")));
        let footer = {
            let access = access.clone();
            move |purpose: &str| {
                let mut text = String::new();
                if !new_api && purpose != "NO_PRESET" {
                    text.push_str(t("On TrueNAS 25.04 the purpose sets some of these options itself (for example read-only and showing in the share list). Choose No presets to set them all yourself."));
                    text.push_str("\n\n");
                }
                text.push_str(t("Who may read and write is set by the dataset's permissions (its ACL), not here. Change them in the TrueNAS web UI under Datasets, Permissions, or with the Dataset preset SMB when you create a dataset."));
                access.set_footer(Some(&text));
            }
        };
        footer(&f0.purpose);
        self.switch_row(&access, t("Enabled"), t("Clients can connect to this share"), f0.enabled, enabled, |f, v| f.smb.enabled = v);
        self.switch_row(&access, t("Read-only"), t("SMB clients can't create or change files (TrueNAS itself still can)"), f0.readonly, enabled, |f, v| f.smb.readonly = v);
        self.switch_row(&access, t("Show in the share list"), t("Visible when a computer browses the server; off hides it but it still opens by name"), f0.browsable, enabled, |f, v| f.smb.browsable = v);
        self.switch_row(&access, t("Access based share enumeration"), t("Only list the share to users its share ACL lets in"), f0.abe, enabled, |f, v| f.smb.abe = v);
        let guest_title = t("Allow guest access");
        let guest = self.switch_row(&access, guest_title, t("Anyone can connect without an account. Not recommended; clients may need lowered security settings too"), f0.guest_ok, enabled, |f, v| f.smb.guest_ok = v);
        let guest_off = widgets::row(guest_title, Some(t("On TrueNAS 25.10 and newer, guest access is only available for the Legacy share purpose")), None);
        access.add(&guest_off);
        let show_guest = {
            let (guest, guest_off) = (guest.clone(), guest_off.clone());
            let e = self.clone();
            move || {
                let avail = e.form.borrow().smb.guest_available(new_api);
                if let Some(g) = &guest {
                    g.set_visible(avail);
                    guest_off.set_visible(!avail);
                } else {
                    guest_off.set_visible(!avail);
                }
            }
        };
        show_guest();
        if guest.is_none() {
            // Without the role the guest row shows its value either way.
            guest_off.set_visible(!f0.guest_available(new_api));
        }
        col.append(&access.root);

        let fill_purpose: Rc<dyn Fn()> = {
            let (e, slot, list) = (self.clone(), slot.clone(), g.list.clone());
            let footer = Rc::new(footer);
            let show_guest = Rc::new(show_guest);
            Rc::new(move || {
                let current = e.form.borrow().smb.purpose.clone();
                let mut options: Vec<(String, String)> = vec![];
                for (k, v) in e.purposes.borrow().iter() {
                    if SmbForm::HIDDEN_PURPOSES.contains(&k.as_str()) && *k != current {
                        continue;
                    }
                    options.push((k.clone(), purpose_name(k, v)));
                }
                if !options.iter().any(|(k, _)| *k == current) {
                    options.push((current.clone(), purpose_name(&current, &current)));
                }
                let mut seen = std::collections::HashSet::new();
                options.retain(|(_, l)| seen.insert(l.clone()));
                let row: adw::ActionRow = if enabled && options.len() > 1 {
                    let (e2, footer, show_guest) = (e.clone(), footer.clone(), show_guest.clone());
                    widgets::choice_row(&e.win, t("Purpose"), None, options, current.clone(), move |k: String| {
                        e2.form.borrow_mut().smb.purpose = k.clone();
                        footer(&k);
                        show_guest();
                        e2.revalidate();
                    })
                } else {
                    let label = options.iter().find(|(k, _)| *k == current).map(|(_, l)| l.clone()).unwrap_or(current.clone());
                    widgets::row(t("Purpose"), Some(&label), None)
                };
                match slot.replace(Some(row.clone())) {
                    Some(old) => {
                        let at = old.index();
                        list.remove(&old);
                        list.insert(&row, at);
                    }
                    None => list.append(&row),
                }
            })
        };
        fill_purpose();
        self.purpose_slot.replace(Some(fill_purpose));
        (g, name)
    }

    /// A multi-line field in a group row: a label above a text view.
    fn text_area(&self, g: &Group, title: &str, placeholder: &str, value: &str, enabled: bool, set: impl Fn(&mut Form, String) + 'static) -> gtk::TextView {
        let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
        b.set_margin_start(12);
        b.set_margin_end(12);
        b.set_margin_top(8);
        b.set_margin_bottom(10);
        b.append(&widgets::text(title, &["dim-label", "caption"]));
        let tv = gtk::TextView::builder().wrap_mode(gtk::WrapMode::WordChar).accepts_tab(false).editable(enabled).sensitive(enabled).build();
        tv.add_css_class("share-textarea");
        tv.set_input_purpose(gtk::InputPurpose::Url);
        tv.set_input_hints(gtk::InputHints::NO_SPELLCHECK | gtk::InputHints::LOWERCASE);
        tv.buffer().set_text(value);
        tv.set_size_request(-1, 52);
        b.append(&tv);
        widgets::follows_width(&tv);
        widgets::follows_cursor(&tv);
        let ph = widgets::text(&format!("{}: {placeholder}", t("Example")), &["dim-label", "caption"]);
        b.append(&ph);
        let row = gtk::ListBoxRow::builder().activatable(false).selectable(false).child(&b).build();
        g.add(&row);
        let e = self.clone();
        // The buffer isn't a widget (release.rs doesn't drop its handlers): drop them with the view.
        crate::ui::release::on_close(&tv, { let b: gtk::glib::Object = tv.buffer().upcast(); move || unsafe { gtk::glib::gobject_ffi::g_signal_handlers_destroy(b.as_ptr()) } });
        tv.buffer().connect_changed(move |buf| {
            let text = buf.text(&buf.start_iter(), &buf.end_iter(), false).to_string();
            set(&mut e.form.borrow_mut(), text);
            e.revalidate();
        });
        tv
    }

    #[allow(clippy::type_complexity)]
    fn nfs_fields(&self, col: &gtk::Box, enabled: bool) -> ((Group, Vec<(adw::EntryRow, u8)>), Vec<(gtk::TextView, bool)>) {
        let f0 = self.form.borrow().nfs.clone();
        let g = Group::new(Some(t("Share")));
        self.long_entry(&g, t("Description (optional)"), &f0.comment, enabled, |f, v| f.nfs.comment = v);
        self.switch_row(&g, t("Enabled"), t("Clients can connect to this share"), f0.enabled, enabled, |f, v| f.nfs.enabled = v);
        self.switch_row(&g, t("Read-only"), t("Exported read-only to every client"), f0.readonly, enabled, |f, v| f.nfs.readonly = v);
        col.append(&g.root);

        let clients = Group::new(Some(t("Allowed clients")));
        clients.set_footer(Some(&f(
            "Networks in CIDR form (192.168.0.0/24) and hostnames or IP addresses, up to {a0} of each. Leave both empty to allow every client.",
            &[("a0", &NfsForm::MAX_ENTRIES)],
        )));
        let nets = self.text_area(&clients, t("Networks (one per line)"), "192.168.0.0/24", &f0.networks, enabled, |f, v| f.nfs.networks = v);
        let hosts = self.text_area(&clients, t("Hosts or IP addresses (one per line)"), "192.168.0.20", &f0.hosts, enabled, |f, v| f.nfs.hosts = v);
        col.append(&clients.root);

        let mapping = Group::new(Some(t("User mapping")));
        let mut entries = vec![];
        let fields: [(&'static str, String, u8); 4] = [
            ("Map root to user", f0.maproot_user.clone(), 0),
            ("Map root to group", f0.maproot_group.clone(), 1),
            ("Map all users to user", f0.mapall_user.clone(), 2),
            ("Map all groups to group", f0.mapall_group.clone(), 3),
        ];
        for (label, value, which) in fields {
            let r = self.long_entry(&mapping, t(label), &value, enabled, move |f, v| {
                let v = v.trim().to_string();
                match which {
                    0 => f.nfs.maproot_user = v,
                    1 => f.nfs.maproot_group = v,
                    2 => f.nfs.mapall_user = v,
                    _ => f.nfs.mapall_group = v,
                }
            });
            entries.push((r, which));
        }
        col.append(&mapping.root);

        let sec = Group::new(Some(t("Security")));
        sec.set_footer(Some(t("Leave all off for TrueNAS's default (SYS). The Kerberos types need Kerberos set up on TrueNAS.")));
        let chips = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        chips.add_css_class("filter-chips");
        chips.set_margin_start(12);
        chips.set_margin_end(12);
        chips.set_margin_top(10);
        chips.set_margin_bottom(10);
        for s in NfsForm::SECURITY {
            let tb = gtk::ToggleButton::builder().label(s).active(f0.security.iter().any(|x| x == s)).sensitive(enabled).build();
            let e = self.clone();
            tb.connect_toggled(move |tb| {
                let mut form = e.form.borrow_mut();
                form.nfs.security.retain(|x| x != s);
                if tb.is_active() {
                    form.nfs.security.push(s.to_string());
                }
            });
            chips.append(&tb);
        }
        let sc = gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).child(&chips).build();
        sec.add(&gtk::ListBoxRow::builder().activatable(false).selectable(false).child(&sc).build());
        col.append(&sec.root);
        ((mapping, entries), vec![(nets, false), (hosts, true)])
    }

    /// Picks a dataset; its mountpoint becomes the path.
    fn pick_dataset(&self) {
        let list = shareable(self.datasets.borrow().clone().unwrap_or_default());
        let d = adw::Dialog::builder().title(t("Pick a dataset")).content_width(420).build();
        let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
        b.set_margin_start(12);
        b.set_margin_end(12);
        b.set_margin_bottom(18);
        if list.is_empty() {
            b.append(&widgets::text(t("No unlocked datasets to share. Create one in Storage first."), &["dim-label"]));
        } else {
            let lb = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
            for ds in list {
                let r = widgets::row(ds.name(), Some(&share_path(&ds)), None);
                r.set_subtitle_lines(4);
                // Indent by depth, like the dataset tree.
                let pad = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                pad.set_size_request(12 * ds.depth().min(6) as i32, -1);
                r.add_prefix(&pad);
                r.set_activatable(true);
                let (e, dd) = (self.clone(), d.clone());
                r.connect_activated(move |_| {
                    dd.close();
                    e.use_dataset(&ds);
                });
                lb.append(&r);
            }
            b.append(&lb);
        }
        let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(560).child(&b).build();
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&adw::HeaderBar::new());
        tv.set_content(Some(&sc));
        d.set_child(Some(&tv));
        d.present(Some(self.win.widget()));
    }

    fn use_dataset(&self, ds: &DatasetLite) {
        let p = share_path(ds);
        let touched = self.form.borrow().name_touched;
        // Redraw the form with the new path (and name).
        {
            let mut form = self.form.borrow_mut();
            match self.kind {
                ShareKind::Smb => {
                    form.smb.path = p.clone();
                    if !touched {
                        form.smb.name = ds.name().to_string();
                    }
                }
                ShareKind::Nfs => form.nfs.path = p.clone(),
            }
        }
        self.build();
    }

    fn save(&self) {
        if !self.valid() || self.busy.get() {
            return;
        }
        self.busy.set(true);
        self.revalidate();
        let (kind, id) = (self.kind, self.id);
        let (smb, nfs) = {
            let f = self.form.borrow();
            (f.smb.clone(), f.nfs.clone())
        };
        let share_name = if kind == ShareKind::Smb { smb.name.trim().to_string() } else { nfs.path.trim().to_string() };
        let enabled = if kind == ShareKind::Smb { smb.enabled } else { nfs.enabled };
        let new_api = Self::new_api();
        let conn = session::conn();
        let e = self.clone();
        rt::spawn_local(async move {
            let r = rt::run(async move {
                let c = conn.ok_or_else(|| TnError::Unreachable("no server".into()))?;
                match kind {
                    ShareKind::Smb => api::save_smb(&c, id, &smb, new_api).await,
                    ShareKind::Nfs => api::save_nfs(&c, id, &nfs).await,
                }
            })
            .await;
            if let Err(err) = r {
                e.busy.set(false);
                e.revalidate();
                e.win.toast(&crate::ui::util::humanize(&anyhow::Error::new(err)));
                return;
            }
            store().refresh().await;
            e.busy.set(false);
            e.revalidate();
            let done = if id.is_none() { f("{a0} created", &[("a0", &share_name)]) } else { f("{a0} saved", &[("a0", &share_name)]) };
            match e.service().filter(|s| enabled && Self::can_start() && (!s.running() || !s.enable)) {
                Some(svc) => {
                    e.win.toast(&done);
                    e.offer_start(svc);
                }
                None => e.finish(&done),
            }
        });
    }

    /// After saving: the service isn't running or doesn't start on boot. Offers to fix it.
    fn offer_start(&self, svc: ServiceInfo) {
        let label = self.kind.label();
        let body = if !svc.running() && !svc.enable {
            f("The {a0} service is stopped and doesn't start on boot, so nobody can reach this share yet. Start it now and every time TrueNAS starts?", &[("a0", &label)])
        } else if !svc.running() {
            f("The {a0} service is stopped, so nobody can reach this share yet. Start it now? It already starts on boot.", &[("a0", &label)])
        } else {
            f("The {a0} service is running but doesn't start on boot, so the share stops working after TrueNAS restarts. Start it on boot?", &[("a0", &label)])
        };
        let confirm = if svc.running() { t("Start on boot") } else { t("Start and start on boot") };
        let e = self.clone();
        ask(&self.win, &f("Start the {a0} service?", &[("a0", &label)]), &body, confirm, false, move |ok| {
            if ok {
                e.start_service(&svc, true);
            } else {
                e.win.nav().pop_to_page(&e.page);
                e.win.pop();
            }
        });
    }

    fn confirm_delete(&self) {
        let Some(id) = self.id else { return };
        let name = {
            let f = self.form.borrow();
            if self.kind == ShareKind::Smb { f.smb.name.clone() } else { f.nfs.path.clone() }
        };
        let body = if self.kind == ShareKind::Smb {
            t("The share is removed and everyone connected to it is disconnected. The dataset and its files aren't touched.")
        } else {
            t("The export is removed and clients that mounted it lose access. The dataset and its files aren't touched.")
        };
        let (e, kind) = (self.clone(), self.kind);
        widgets::confirm(&self.win, &f("Delete {a0}?", &[("a0", &name)]), Some(body), t("Delete"), true, move || {
            e.busy.set(true);
            e.revalidate();
            let conn = session::conn();
            let (e, name) = (e.clone(), name.clone());
            rt::spawn_local(async move {
                let r = rt::run(async move {
                    let c = conn.ok_or_else(|| TnError::Unreachable("no server".into()))?;
                    api::delete_share(&c, kind, id).await
                })
                .await;
                e.busy.set(false);
                match r {
                    Ok(()) => {
                        store().refresh_soon();
                        e.finish(&f("{a0} deleted", &[("a0", &name)]));
                    }
                    Err(err) => {
                        e.revalidate();
                        e.win.toast(&crate::ui::util::humanize(&anyhow::Error::new(err)));
                    }
                }
            });
        });
    }
}

/// TrueNAS's purpose names in words, falling back to its own description.
fn purpose_name(key: &str, verbose: &str) -> String {
    match key {
        "DEFAULT_SHARE" => t("Default share").into(),
        "LEGACY_SHARE" => t("Legacy share (older settings, guest access)").into(),
        "NO_PRESET" => t("No presets").into(),
        "TIMEMACHINE_SHARE" | "TIMEMACHINE" => t("Time Machine").into(),
        "ENHANCED_TIMEMACHINE" => t("Multi-user Time Machine").into(),
        "MULTIPROTOCOL_SHARE" | "MULTI_PROTOCOL_NFS" => t("Multiprotocol (SMB and NFS)").into(),
        "TIME_LOCKED_SHARE" | "WORM_DROPBOX" => t("Time-locked").into(),
        "PRIVATE_DATASETS_SHARE" | "PRIVATE_DATASETS" => t("Private datasets").into(),
        "EXTERNAL_SHARE" => t("External share").into(),
        "VEEAM_REPOSITORY_SHARE" => t("Veeam repository").into(),
        "FCP_SHARE" => t("Final Cut Pro").into(),
        _ if verbose.trim().is_empty() => key.into(),
        _ => verbose.into(),
    }
}

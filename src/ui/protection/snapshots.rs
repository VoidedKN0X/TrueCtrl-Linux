// SPDX-License-Identifier: GPL-3.0-only
//! Snapshots of one dataset, newest first: take one, delete one or several, roll back, clone
//! (SnapshotsScreen.kt). Without a dataset it first asks which one.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::protection::{self as api, DatasetLite, SnapshotAction, SnapshotInfo, can_snapshot};
use crate::api::{Connection, TnError};
use crate::data::session;
use crate::i18n::{f, p, t};
use crate::rt;
use crate::ui::widgets::{self, Group};
use crate::ui::window::Window;

#[derive(Default)]
struct State {
    dataset: Option<String>,
    snaps: Option<Vec<SnapshotInfo>>,
    load_error: Option<TnError>,
    selected: BTreeSet<String>,
    busy: bool,
    datasets: Option<Vec<DatasetLite>>,
    datasets_loading: bool,
}

/// One snapshot row and the parts that change with the selection.
struct RowParts {
    id: String,
    holds: bool,
    check: gtk::CheckButton,
    chevron: gtk::Image,
}

#[derive(Clone)]
struct Screen {
    win: Window,
    page: adw::NavigationPage,
    state: Rc<RefCell<State>>,
    body: gtk::Box,
    rows: Rc<RefCell<Vec<RowParts>>>,
    add: gtk::Button,
    delete: gtk::Button,
    cancel: gtk::Button,
}

pub fn open(win: &Window, dataset: Option<&str>) {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(&crate::ui::parts::connection_banner(win));
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.set_vexpand(true);
    outer.append(&body);
    let (page, header) = widgets::page(dataset.unwrap_or(t("Snapshots")), &outer);
    let add = widgets::icon_button("list-add-symbolic", t("Take snapshot"), |_| {});
    let delete = widgets::icon_button("user-trash-symbolic", t("Delete"), |_| {});
    let cancel = widgets::icon_button("window-close-symbolic", t("Cancel"), |_| {});
    let refresh = widgets::icon_button("view-refresh-symbolic", t("Refresh"), |_| {});
    header.pack_end(&cancel);
    header.pack_end(&delete);
    header.pack_end(&add);
    header.pack_end(&refresh);
    let screen = Screen {
        win: win.clone(),
        page: page.clone(),
        state: Rc::new(RefCell::new(State { dataset: dataset.map(str::to_string), ..State::default() })),
        body,
        rows: Rc::default(),
        add: add.clone(),
        delete: delete.clone(),
        cancel: cancel.clone(),
    };
    let s = screen.clone();
    add.connect_clicked(move |_| s.create_dialog());
    let s = screen.clone();
    delete.connect_clicked(move |_| {
        let ids: Vec<String> = s.state.borrow().selected.iter().cloned().collect();
        s.confirm_delete(ids);
    });
    let s = screen.clone();
    cancel.connect_clicked(move |_| {
        s.state.borrow_mut().selected.clear();
        s.sync_selection();
    });
    let s = screen.clone();
    refresh.connect_clicked(move |_| s.reload());
    let s = screen.clone();
    session::on_connected(&screen.body, move || s.reload());
    let s = screen.clone();
    session::watch_active(&screen.body, move || s.reload());
    let s = screen.clone();
    session::watch_access(&screen.body, move || s.render());
    screen.render();
    screen.reload();
    win.push(&page);
}

impl Screen {
    fn ns() -> Option<&'static str> {
        session::caps().and_then(|c| c.snapshot_namespace())
    }

    /// Loads the snapshots (or the datasets for the picker) again.
    fn reload(&self) {
        let dataset = self.state.borrow().dataset.clone();
        match dataset {
            None => self.load_datasets(),
            Some(d) => self.load(d),
        }
    }

    fn load_datasets(&self) {
        if !session::has("pool.dataset.query") {
            self.render();
            return;
        }
        let Some(conn) = session::conn() else { return };
        self.state.borrow_mut().datasets_loading = true;
        self.render();
        let s = self.clone();
        rt::spawn_local(async move {
            let r = rt::run(async move { api::datasets(&conn).await }).await;
            {
                let mut st = s.state.borrow_mut();
                st.datasets_loading = false;
                if let Ok(list) = r {
                    st.datasets = Some(list);
                }
            }
            if s.state.borrow().dataset.is_none() {
                s.render();
            }
        });
    }

    fn load(&self, dataset: String) {
        let (Some(ns), Some(conn)) = (Self::ns(), session::conn()) else {
            self.render();
            return;
        };
        if !session::access().connected {
            return;
        }
        let s = self.clone();
        rt::spawn_local(async move {
            let ds = dataset.clone();
            let r = rt::run(async move { api::snapshots(&conn, ns, &ds).await }).await;
            {
                let mut st = s.state.borrow_mut();
                if st.dataset.as_deref() != Some(dataset.as_str()) {
                    return;
                }
                match r {
                    Ok(list) => {
                        let ids: BTreeSet<String> = list.iter().map(|x| x.id.clone()).collect();
                        st.selected.retain(|i| ids.contains(i));
                        st.snaps = Some(list);
                        st.load_error = None;
                    }
                    Err(e) => st.load_error = Some(e),
                }
            }
            s.render();
        });
    }

    fn render(&self) {
        crate::ui::protection::clear(&self.body);
        self.rows.borrow_mut().clear();
        let st = self.state.borrow();
        let caps = session::caps();
        let ns = caps.as_ref().and_then(|c| c.snapshot_namespace());
        let icon = "camera-photo-symbolic";
        let content: gtk::Widget = if ns.is_none() && caps.is_some() {
            widgets::empty(icon, t("Snapshots aren't available"), Some(t("This user can't see snapshots on this server."))).upcast()
        } else if let Some(d) = st.dataset.clone() {
            match &st.snaps {
                None if st.load_error.is_some() => {
                    let e = anyhow::Error::new(st.load_error.clone().unwrap());
                    widgets::empty(icon, t("Couldn't load snapshots"), Some(&crate::ui::util::humanize(&e))).upcast()
                }
                None => widgets::empty(icon, t("Loading…"), Some(&d)).upcast(),
                Some(list) if list.is_empty() => widgets::empty(icon, t("No snapshots"), Some(&f("{a0} has no snapshots yet.", &[("a0", &d)]))).upcast(),
                Some(list) => self.snapshot_list(list),
            }
        } else {
            match st.datasets.as_ref().filter(|l| !l.is_empty()) {
                None => widgets::empty(icon, if st.datasets_loading { t("Loading…") } else { t("No datasets") }, Some(t("Snapshots are listed per dataset."))).upcast(),
                Some(list) => self.dataset_list(list),
            }
        };
        content.set_vexpand(true);
        self.body.append(&content);
        drop(st);
        self.sync_selection();
    }

    fn dataset_list(&self, list: &[DatasetLite]) -> gtk::Widget {
        let col = widgets::column();
        let head = widgets::text(t("Pick a dataset"), &["dim-label", "heading"]);
        head.set_margin_start(22);
        head.set_margin_top(12);
        head.set_margin_bottom(6);
        col.append(&head);
        let g = Group::new(None);
        g.root.set_margin_top(0);
        for d in list {
            let r = widgets::row(d.name(), Some(&dataset_summary(d)), None);
            let (icon, warn) = if d.locked {
                ("channel-secure-symbolic", true)
            } else if d.is_root() {
                ("drive-harddisk-symbolic", false)
            } else if d.is_zvol() {
                ("drive-removable-media-symbolic", false)
            } else {
                ("folder-symbolic", false)
            };
            let img = gtk::Image::from_icon_name(icon);
            img.add_css_class(if warn { "warning-text" } else { "accent-text" });
            img.set_margin_start(16 * d.depth().min(6) as i32);
            r.add_prefix(&img);
            r.set_subtitle_lines(4);
            if d.encrypted && !d.locked {
                let i = gtk::Image::from_icon_name("changes-allow-symbolic");
                i.set_tooltip_text(Some(t("Encrypted, unlocked")));
                i.add_css_class("dim-label");
                r.add_suffix(&i);
            }
            r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            r.set_activatable(true);
            let (s, id) = (self.clone(), d.id.clone());
            r.connect_activated(move |_| {
                {
                    let mut st = s.state.borrow_mut();
                    st.dataset = Some(id.clone());
                    st.snaps = None;
                    st.load_error = None;
                }
                s.render();
                s.load(id.clone());
            });
            g.add(&r);
        }
        col.append(&g.root);
        widgets::scroll(&col).upcast()
    }

    fn snapshot_list(&self, list: &[SnapshotInfo]) -> gtk::Widget {
        let can_delete = can_snapshot(SnapshotAction::Delete);
        let col = widgets::column();
        let mut count = p("{n} snapshot", "{n} snapshots", list.len() as i64, &[]);
        if can_delete {
            count = format!("{count}  ·  {}", t("Touch and hold to select several"));
        }
        let head = widgets::text(&count, &["dim-label", "caption"]);
        head.set_margin_start(22);
        head.set_margin_end(22);
        head.set_margin_top(10);
        head.set_margin_bottom(6);
        col.append(&head);
        let g = Group::new(None);
        g.root.set_margin_top(0);
        let mut rows = self.rows.borrow_mut();
        for snap in list {
            let mut parts: Vec<String> = vec![];
            if let Some(c) = snap.created_ms {
                parts.push(crate::fmt::relative_ms(c));
            }
            if let Some(u) = snap.used {
                parts.push(f("{a0} used", &[("a0", &crate::fmt::bytes(u))]));
            }
            if let Some(r) = snap.referenced {
                parts.push(f("{a0} referenced", &[("a0", &crate::fmt::bytes(r))]));
            }
            let r = widgets::row(&snap.name, Some(&parts.join("  ·  ")), None);
            r.add_css_class("snapshot-row");
            r.set_title_lines(2);
            let check = gtk::CheckButton::builder().can_target(false).sensitive(!snap.holds).visible(false).valign(gtk::Align::Center).build();
            r.add_prefix(&check);
            if snap.holds {
                let i = gtk::Image::from_icon_name("changes-prevent-symbolic");
                i.set_tooltip_text(Some(t("Held, can't be deleted")));
                i.add_css_class("dim-label");
                r.add_suffix(&i);
            }
            let chevron = gtk::Image::from_icon_name("go-next-symbolic");
            chevron.set_visible(!snap.holds);
            r.add_suffix(&chevron);
            r.set_activatable(true);
            let (s, sn) = (self.clone(), snap.clone());
            r.connect_activated(move |_| {
                let selecting = !s.state.borrow().selected.is_empty();
                if selecting {
                    if !sn.holds {
                        s.toggle(&sn.id);
                    }
                } else {
                    s.sheet(&sn);
                }
            });
            if can_delete && !snap.holds {
                let lp = gtk::GestureLongPress::new();
                let (s, id) = (self.clone(), snap.id.clone());
                lp.connect_pressed(move |g, _, _| {
                    crate::haptic::haptic(crate::app_id(), crate::haptic::FIRM);
                    g.set_state(gtk::EventSequenceState::Claimed);
                    s.state.borrow_mut().selected.insert(id.clone());
                    s.sync_selection();
                });
                r.add_controller(lp);
            }
            rows.push(RowParts { id: snap.id.clone(), holds: snap.holds, check, chevron });
            g.add(&r);
        }
        col.append(&g.root);
        widgets::scroll(&col).upcast()
    }

    fn toggle(&self, id: &str) {
        {
            let mut st = self.state.borrow_mut();
            if !st.selected.remove(id) {
                st.selected.insert(id.to_string());
            }
        }
        self.sync_selection();
    }

    /// Updates the check boxes and the header for the selection.
    fn sync_selection(&self) {
        let st = self.state.borrow();
        let selecting = !st.selected.is_empty();
        for r in self.rows.borrow().iter() {
            r.check.set_visible(selecting);
            r.check.set_active(st.selected.contains(&r.id));
            r.chevron.set_visible(!selecting && !r.holds);
        }
        let title = if selecting {
            p("{n} selected", "{n} selected", st.selected.len() as i64, &[])
        } else {
            st.dataset.clone().unwrap_or_else(|| t("Snapshots").to_string())
        };
        self.page.set_title(&title);
        self.add.set_visible(!selecting && st.dataset.is_some() && can_snapshot(SnapshotAction::Create));
        self.add.set_sensitive(!st.busy);
        self.delete.set_visible(selecting);
        self.delete.set_sensitive(!st.busy);
        self.cancel.set_visible(selecting);
    }

    /// Runs `make(connection)`, then clears the selection, reloads and says `done` (or the error).
    fn act<F, Fut>(&self, done: String, make: F)
    where
        F: FnOnce(Connection, &'static str) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<(), TnError>> + Send + 'static,
    {
        let (Some(ns), conn) = (Self::ns(), session::conn()) else {
            self.win.toast(&crate::ui::util::error_message(&TnError::Forbidden(None), ""));
            return;
        };
        self.state.borrow_mut().busy = true;
        self.sync_selection();
        let s = self.clone();
        rt::spawn_local(async move {
            let r = rt::run(async move {
                let c = conn.ok_or_else(|| TnError::Unreachable("no server".into()))?;
                make(c, ns).await
            })
            .await;
            s.state.borrow_mut().busy = false;
            match r {
                Ok(()) => {
                    s.state.borrow_mut().selected.clear();
                    s.reload();
                    s.win.toast(&done);
                }
                Err(e) => {
                    s.sync_selection();
                    s.win.toast(&crate::ui::util::humanize(&anyhow::Error::new(e)));
                }
            }
        });
    }

    /// What can be done with one snapshot (the bottom sheet).
    fn sheet(&self, snap: &SnapshotInfo) {
        let busy = self.state.borrow().busy;
        let newer = self.state.borrow().snaps.as_ref().map(|l| l.iter().filter(|x| x.created_ms.unwrap_or(0) > snap.created_ms.unwrap_or(0)).count()).unwrap_or(0);
        let can_rollback = can_snapshot(SnapshotAction::Rollback);
        let can_clone = can_snapshot(SnapshotAction::Clone);
        let can_delete = can_snapshot(SnapshotAction::Delete);
        let d = adw::Dialog::builder().content_width(420).build();
        let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
        b.set_margin_start(12);
        b.set_margin_end(12);
        b.set_margin_bottom(18);
        let name = gtk::Label::builder().label(&snap.name).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["title-4", "code"]).build();
        name.set_margin_start(12);
        b.append(&name);
        let mut sub: Vec<String> = vec![];
        if let Some(c) = snap.created_ms {
            sub.push(crate::fmt::date_time(c / 1000));
        }
        if snap.holds {
            sub.push(t("Held, can't be deleted").into());
        }
        let sl = widgets::text(&sub.join("  ·  "), &["dim-label", "caption"]);
        sl.set_margin_start(12);
        sl.set_margin_bottom(8);
        b.append(&sl);
        let action = |icon: &str, label: &str, enabled: bool, destructive: bool| {
            let content = adw::ButtonContent::builder().icon_name(icon).label(label).halign(gtk::Align::Start).build();
            let btn = gtk::Button::builder().child(&content).css_classes(["flat", "sheet-action"]).sensitive(enabled).build();
            if destructive {
                btn.add_css_class("destructive-text");
            }
            b.append(&btn);
            btn
        };
        let copy = action("edit-copy-symbolic", t("Copy name"), true, false);
        let (w, id, dd) = (self.win.clone(), snap.id.clone(), d.clone());
        copy.connect_clicked(move |_| {
            dd.close();
            widgets::copy(&w, &id);
        });
        let rb = action("edit-undo-symbolic", t("Roll back"), can_rollback && !busy, false);
        let (s, sn, dd) = (self.clone(), snap.clone(), d.clone());
        rb.connect_clicked(move |_| {
            dd.close();
            s.confirm_rollback(&sn, newer);
        });
        let cl = action("edit-paste-symbolic", t("Clone"), can_clone && !busy, false);
        let (s, sn, dd) = (self.clone(), snap.clone(), d.clone());
        cl.connect_clicked(move |_| {
            dd.close();
            s.clone_dialog(&sn);
        });
        let del = action("user-trash-symbolic", t("Delete"), can_delete && !snap.holds && !busy, true);
        let (s, id, dd) = (self.clone(), snap.id.clone(), d.clone());
        del.connect_clicked(move |_| {
            dd.close();
            s.confirm_delete(vec![id.clone()]);
        });
        if !can_rollback || !can_clone || !can_delete {
            let read_only = session::active().is_some_and(|s| s.read_only);
            let hint = widgets::text(
                if read_only {
                    t("Read-only mode is on for this server, so changes are hidden. Turn it off in Servers to make changes.")
                } else {
                    t("Some actions are hidden because this user doesn't have the role for them.")
                },
                &["dim-label", "caption"],
            );
            hint.set_margin_start(12);
            hint.set_margin_top(8);
            b.append(&hint);
        }
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
        tv.set_content(Some(&b));
        d.set_child(Some(&tv));
        crate::ui::panel::scrolls(&d, self.win.widget());
        d.present(Some(self.win.widget()));
    }

    fn confirm_rollback(&self, snap: &SnapshotInfo, newer: usize) {
        let mut body = f("Everything written to {a0} since this snapshot is lost. Apps and shares using it may need a restart.", &[("a0", &snap.dataset)]);
        if newer > 0 {
            body.push_str("\n\n");
            body.push_str(&p("{n} newer snapshot is destroyed too.", "{n} newer snapshots are destroyed too.", newer as i64, &[]));
        }
        let (s, id) = (self.clone(), snap.id.clone());
        crate::ui::parts::typed_confirm(&self.win, &f("Roll back to {a0}?", &[("a0", &snap.name)]), &body, &snap.dataset, t("Roll back"), vec![], move |_| {
            let id = id.clone();
            s.act(t("Rolled back").into(), move |c, ns| async move { api::rollback(&c, ns, &id, newer > 0).await });
        });
    }

    fn confirm_delete(&self, ids: Vec<String>) {
        if ids.is_empty() {
            return;
        }
        let dataset = self.state.borrow().dataset.clone().unwrap_or_default();
        let n = ids.len() as i64;
        let title = p("Delete snapshot?", "Delete {n} snapshots?", n, &[]);
        let body = if ids.len() == 1 {
            f("{a0} is deleted for good. Its data can't be recovered from it afterwards.", &[("a0", &ids[0])])
        } else {
            p("{n} snapshot of {a1} is deleted for good.", "{n} snapshots of {a1} are deleted for good.", n, &[("a1", &dataset)])
        };
        let done = p("Snapshot deleted", "{n} snapshots deleted", n, &[]);
        let s = self.clone();
        let run = move || {
            let ids = ids.clone();
            s.act(done.clone(), move |c, ns| async move { api::delete_snapshots(&c, ns, &ids).await });
        };
        // Many at once is easy to get wrong: type the dataset's name.
        if n >= 5 {
            crate::ui::parts::typed_confirm(&self.win, &title, &body, &dataset, t("Delete"), vec![], move |_| run());
        } else {
            widgets::confirm(&self.win, &title, Some(&body), t("Delete"), true, run);
        }
    }

    fn create_dialog(&self) {
        let Some(dataset) = self.state.borrow().dataset.clone() else { return };
        let default = glib::DateTime::now_local().ok().and_then(|d| d.format("%Y-%m-%d_%H-%M").ok()).map(|s| format!("manual-{s}")).unwrap_or_else(|| "manual".into());
        let d = adw::AlertDialog::new(Some(t("Take a snapshot")), Some(&f("A snapshot of {a0} as it is now.", &[("a0", &dataset)])));
        let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let entry = adw::EntryRow::builder().title(t("Name")).text(&default).activates_default(true).build();
        crate::ui::hint::fits(&entry);
        let entry2 = entry.clone();
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        list.append(&entry);
        b.append(&list);
        let err = widgets::text(t("Use letters, digits, - _ . and : only."), &["error-text", "caption"]);
        err.set_visible(false);
        b.append(&err);
        let rec = gtk::CheckButton::builder().label(t("Also snapshot child datasets")).build();
        if let Some(l) = rec.last_child().and_downcast::<gtk::Label>() {
            l.set_wrap(true);
            l.set_xalign(0.0);
        }
        b.append(&rec);
        d.set_extra_child(Some(&b));
        d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Take snapshot"))]);
        d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("ok"));
        d.set_close_response("cancel");
        let d2 = d.clone();
        entry.connect_changed(move |e| {
            let ok = api::snap_name_valid(e.text().trim());
            d2.set_response_enabled("ok", ok);
            err.set_visible(!ok);
            if ok { e.remove_css_class("error") } else { e.add_css_class("error") }
        });
        let s = self.clone();
        d.connect_response(None, move |_, r| {
            if r != "ok" {
                return;
            }
            let name = entry.text().trim().to_string();
            if !api::snap_name_valid(&name) {
                return;
            }
            let (ds, recursive) = (dataset.clone(), rec.is_active());
            s.act(t("Snapshot taken").into(), move |c, ns| async move { api::create_snapshot(&c, ns, &ds, &name, recursive).await });
        });
        d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
        d.present(Some(self.win.widget()));
        entry2.grab_focus();
    }

    fn clone_dialog(&self, snap: &SnapshotInfo) {
        let d = adw::AlertDialog::new(Some(&f("Clone {a0}", &[("a0", &snap.name)])), Some(t("Creates a new dataset from this snapshot. The snapshot can't be deleted while the clone exists.")));
        let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let entry = adw::EntryRow::builder().title(t("New dataset")).text(format!("{}-clone", snap.dataset)).input_purpose(gtk::InputPurpose::Url).activates_default(true).build();
        crate::ui::hint::fits(&entry);
        let entry2 = entry.clone();
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        list.append(&entry);
        b.append(&list);
        let err = widgets::text(t("A new path in the same pool, like tank/restore"), &["error-text", "caption"]);
        let source = snap.dataset.clone();
        err.set_visible(!api::clone_target_valid(&entry.text(), &source));
        b.append(&err);
        d.set_extra_child(Some(&b));
        d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Clone"))]);
        d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("ok"));
        d.set_close_response("cancel");
        let d2 = d.clone();
        let src = source.clone();
        entry.connect_changed(move |e| {
            let ok = api::clone_target_valid(e.text().trim(), &src);
            d2.set_response_enabled("ok", ok);
            err.set_visible(!ok);
            if ok { e.remove_css_class("error") } else { e.add_css_class("error") }
        });
        let (s, id) = (self.clone(), snap.id.clone());
        d.connect_response(None, move |_, r| {
            if r != "ok" {
                return;
            }
            let target = entry.text().trim().to_string();
            if !api::clone_target_valid(&target, &source) {
                return;
            }
            let id = id.clone();
            let done = f("Cloned to {a0}", &[("a0", &target)]);
            s.act(done, move |c, ns| async move { api::clone(&c, ns, &id, &target).await });
        });
        d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
        d.present(Some(self.win.widget()));
        entry2.grab_focus();
    }
}

/// "12.3 GiB used · 1.2 TiB free · quota 500 GiB", or "Locked" (DatasetTree.kt datasetSummary).
fn dataset_summary(d: &DatasetLite) -> String {
    if d.locked {
        return t("Locked").into();
    }
    let mut parts: Vec<String> = vec![];
    if d.is_zvol() {
        if let Some(v) = d.volsize {
            parts.push(f("zvol {a0}", &[("a0", &crate::fmt::bytes(v))]));
        }
    }
    if let Some(u) = d.used {
        parts.push(f("{a0} used", &[("a0", &crate::fmt::bytes(u))]));
    }
    if let Some(a) = d.available {
        parts.push(f("{a0} free", &[("a0", &crate::fmt::bytes(a))]));
    }
    if d.quota > 0 {
        parts.push(f("quota {a0}", &[("a0", &crate::fmt::bytes(d.quota))]));
    }
    parts.join("  ·  ")
}

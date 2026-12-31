// SPDX-License-Identifier: GPL-3.0-only
//! One dataset or zvol (DatasetScreen.kt): details, children, snapshots, and editing its quota and
//! comments, adding a child dataset with the TrueNAS presets, locking and unlocking it (the
//! passphrase is never saved), and deleting it after a preview of everything that goes with it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::common::{self, Page, SEP, Which, box_row, caption};
use super::store;
use crate::api::storage::datasets::{self, DatasetInfo, DatasetPreset, DeletePreview};
use crate::data::session;
use crate::i18n::{f, t};
use crate::ui::window::Window;
use crate::ui::{parts, widgets};

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// What this user may do with datasets.
#[derive(Clone, Copy, PartialEq)]
struct Can {
    edit: bool,
    create: bool,
    delete: bool,
    lock: bool,
    unlock: bool,
    snapshots: bool,
}

impl Can {
    fn now() -> Can {
        let w = session::can_write(&["DATASET_WRITE"]);
        Can {
            edit: session::has("pool.dataset.update") && w,
            create: session::has("pool.dataset.create") && w,
            delete: session::has("pool.dataset.delete") && session::can_write(&["DATASET_DELETE"]),
            lock: session::has("pool.dataset.lock") && w,
            unlock: session::has("pool.dataset.unlock") && w,
            snapshots: session::caps().is_some_and(|c| c.snapshot_namespace().is_some()),
        }
    }
}

struct State {
    win: Window,
    id: String,
    page: Page,
    busy: Rc<Cell<bool>>,
    shown: RefCell<Option<(Option<DatasetInfo>, Vec<DatasetInfo>, bool, bool, bool)>>,
}

pub fn open(win: &Window, id: &str, action: Option<&str>) {
    let ds = store::datasets();
    let title = ds.data.iter().find(|d| d.id == id).map(|d| d.name().to_string()).unwrap_or_else(|| id.rsplit('/').next().unwrap_or(id).to_string());
    let page = Page::new(win, &title, || store::refresh_datasets_soon());
    let me = Rc::new(State { win: win.clone(), id: id.to_string(), page, busy: Rc::new(Cell::new(false)), shown: RefCell::new(None) });
    {
        let w = Rc::downgrade(&me);
        store::watch_datasets(&me.page.page, move || {
            if let Some(me) = w.upgrade() {
                render(&me, false);
            }
        });
    }
    {
        let w = Rc::downgrade(&me);
        session::watch_access(&me.page.page, move || {
            if let Some(me) = w.upgrade() {
                render(&me, false);
            }
        });
    }
    session::on_connected(&me.page.page, || store::refresh_datasets_soon());
    unsafe { me.page.page.set_data("storage-dataset-state", me.clone()) };
    render(&me, true);
    if session::access().connected {
        store::refresh_datasets_soon();
    }
    win.push(&me.page.page);

    if let Some(a) = action {
        let (me, a) = (me.clone(), a.to_string());
        rerun_when_loaded(move || {
            let Some(d) = store::datasets().data.into_iter().find(|d| d.id == me.id) else { return false };
            match a.as_str() {
                "edit" => edit_dialog(&me, &d),
                "create" => create_dialog(&me, &d),
                "lock" => ask_lock(&me, &d),
                "unlock" => unlock_dialog(&me, &d),
                "delete" => ask_delete(&me, &d),
                _ => {}
            }
            true
        });
    }
}

/// Tries `f` every half second for a few seconds until it says it could run (the list is loaded).
fn rerun_when_loaded(f: impl Fn() -> bool + 'static) {
    let left = Cell::new(12);
    glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
        left.set(left.get() - 1);
        if f() || left.get() == 0 { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
    });
}

fn rerender(me: &Rc<State>) -> Rc<dyn Fn()> {
    let w = Rc::downgrade(me);
    Rc::new(move || {
        if let Some(me) = w.upgrade() {
            render(&me, true);
        }
    })
}

fn render(me: &Rc<State>, force: bool) {
    let ds = store::datasets();
    let d = ds.data.iter().find(|d| d.id == me.id).cloned();
    let children: Vec<DatasetInfo> = ds.data.iter().filter(|c| c.parent() == Some(me.id.as_str())).cloned().collect();
    let key = (d.clone(), children.clone(), me.busy.get(), session::access().connected, d.is_none() && ds.loading);
    if !force && me.shown.borrow().as_ref() == Some(&key) {
        return;
    }
    me.shown.replace(Some(key));
    let Some(d) = d else {
        me.page.show_empty(
            "folder-symbolic",
            if ds.loading { t("Loading…") } else { t("Dataset not found") },
            &f("{a0} isn't on this server any more.", &[("a0", &me.id)]),
        );
        return;
    };
    me.page.page.set_title(d.name());
    let body = me.page.show_body();
    body.append(&details(&d));
    if !children.is_empty() {
        let g = widgets::Group::new(Some(t("Child datasets")));
        for ch in &children {
            let (w, id) = (me.win.clone(), ch.id.clone());
            g.add(&common::dataset_row(ch, 0, move || super::open_dataset(&w, &id)));
        }
        body.append(&g.root);
    }
    body.append(&actions(me, &d));
}

fn details(d: &DatasetInfo) -> gtk::Box {
    let g = widgets::Group::new(Some(t("Details")));
    let row = |title: &str, value: &str| widgets::row(title, Some(value), None);
    g.add(&row(t("Path"), &d.id));
    g.add(&row(t("Type"), if d.is_zvol() { t("Zvol (block device)") } else { t("Filesystem") }));
    if d.locked {
        let r = row(t("Encryption"), t("Locked"));
        common::title_class(&r, "warning-text");
        g.add(&r);
    } else {
        if let Some(u) = d.used {
            g.add(&row(t("Used"), &crate::fmt::bytes(u)));
        }
        if let Some(a) = d.available {
            g.add(&row(t("Available"), &crate::fmt::bytes(a)));
        }
        if d.is_zvol() {
            if let Some(v) = d.volsize {
                g.add(&row(t("Size"), &crate::fmt::bytes(v)));
            }
        }
        g.add(&row(t("Quota"), &if d.quota > 0 { crate::fmt::bytes(d.quota) } else { t("None").to_string() }));
        if d.reservation > 0 {
            g.add(&row(t("Reservation"), &crate::fmt::bytes(d.reservation)));
        }
        if let Some(comp) = &d.compression {
            let mut v = vec![comp.clone()];
            if let Some(r) = &d.compress_ratio {
                v.push(crate::fmt::decimal(&format!("{r}×").replace("x×", "×")));
            }
            g.add(&row(t("Compression"), &v.join(SEP)));
        }
        if let Some(rs) = d.recordsize.as_ref().filter(|_| !d.is_zvol()) {
            g.add(&row(t("Record size"), rs));
        }
        if let Some(m) = d.mountpoint.as_ref().filter(|m| !m.trim().is_empty()) {
            g.add(&row(t("Mount point"), m));
        }
        if d.encrypted {
            let v = if d.is_encryption_root() {
                t("Encrypted (encryption root)").to_string()
            } else {
                f("Encrypted, key from {a0}", &[("a0", &d.encryption_root.clone().unwrap_or_default())])
            };
            g.add(&row(t("Encryption"), &v));
        }
        if d.readonly {
            g.add(&row(t("Read-only"), t("Yes")));
        }
    }
    if !d.comments.trim().is_empty() {
        g.add(&row(t("Comments"), &d.comments));
    }
    g.root
}

fn actions(me: &Rc<State>, d: &DatasetInfo) -> gtk::Box {
    let can = Can::now();
    let g = widgets::Group::new(Some(t("Actions")));
    if can.snapshots && !d.locked {
        let (w, id) = (me.win.clone(), d.id.clone());
        g.add(&widgets::nav_row(t("Snapshots"), Some(t("See, take and roll back snapshots")), Some("camera-photo-symbolic"), move || {
            crate::ui::protection::open_snapshots(&w, Some(&id))
        }));
    }
    if can.edit && !d.locked {
        let (me2, d2) = (me.clone(), d.clone());
        g.add(&widgets::button_row(t("Edit quota and comments"), Some(t("Limit how much space this dataset and its children can use")), Some("document-edit-symbolic"), move || {
            edit_dialog(&me2, &d2)
        }));
    }
    if can.create && !d.is_zvol() && !d.locked {
        let (me2, d2) = (me.clone(), d.clone());
        g.add(&widgets::button_row(t("Add dataset"), Some(t("Create a child dataset")), Some("list-add-symbolic"), move || create_dialog(&me2, &d2)));
    }
    if d.is_encryption_root() && !d.locked && can.lock && !d.is_root() {
        let (me2, d2) = (me.clone(), d.clone());
        g.add(&widgets::button_row(t("Lock"), Some(t("Unmount and lock this encrypted dataset")), Some("changes-prevent-symbolic"), move || ask_lock(&me2, &d2)));
    }
    if d.locked && can.unlock {
        let passphrase = d.key_format.as_deref().is_some_and(|k| k.eq_ignore_ascii_case("PASSPHRASE"));
        if passphrase {
            let (me2, d2) = (me.clone(), d.clone());
            g.add(&widgets::button_row(t("Unlock"), Some(t("Enter the passphrase to unlock")), Some("changes-allow-symbolic"), move || unlock_dialog(&me2, &d2)));
        } else {
            g.add(&widgets::row(t("Unlock"), Some(t("This dataset uses a key file. Unlock it in the TrueNAS web UI.")), Some("changes-allow-symbolic")));
        }
    }
    if can.delete && !d.is_root() {
        let (me2, d2) = (me.clone(), d.clone());
        let r = widgets::button_row(t("Delete dataset"), Some(t("Delete it with all its data, children and snapshots")), Some("user-trash-symbolic"), move || {
            if !me2.busy.get() {
                ask_delete(&me2, &d2);
            }
        });
        common::title_class(&r, "error-text");
        if let Some(img) = find_image(r.upcast_ref()) {
            img.add_css_class("error-text");
        }
        if me.busy.get() {
            let sp = adw::Spinner::new();
            sp.set_size_request(20, 20);
            r.add_suffix(&sp);
        }
        g.add(&r);
    }
    if !can.edit && !can.delete && !can.create {
        let read_only = session::active().is_some_and(|s| s.read_only);
        let l = caption(if read_only {
            t("Read-only mode is on for this server, so changes are hidden. Turn it off in Servers to make changes.")
        } else {
            t("Changes are hidden because this user doesn't have the dataset roles for them.")
        });
        l.set_margin_start(16);
        l.set_margin_end(16);
        l.set_margin_top(10);
        l.set_margin_bottom(10);
        g.add(&box_row(&l));
    }
    g.root
}

/// The first image inside a widget (a row's prefix icon).
fn find_image(w: &gtk::Widget) -> Option<gtk::Image> {
    if let Some(i) = w.downcast_ref::<gtk::Image>() {
        return Some(i.clone());
    }
    let mut c = w.first_child();
    while let Some(ch) = c {
        if let Some(i) = find_image(&ch) {
            return Some(i);
        }
        c = ch.next_sibling();
    }
    None
}

fn conn() -> Option<crate::api::Connection> {
    session::require().ok()
}

/// A dialog with a form inside (CtrlDialog with fields).
fn form_dialog(title: &str, body: Option<&str>, ok: &str, destructive: bool) -> (adw::AlertDialog, gtk::Box) {
    let d = adw::AlertDialog::new(Some(title), body);
    let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
    d.set_extra_child(Some(&b));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", ok)]);
    d.set_response_appearance("ok", if destructive { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");
    d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
    (d, b)
}

fn boxed() -> gtk::ListBox {
    gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build()
}

/// 12 → "12", 1.5 → "1.50".
fn trim_number(v: f64) -> String {
    if v == v.round() { format!("{}", v.round() as i64) } else { format!("{v:.2}") }
}

/// The quota in GiB as typed: None for blank, Some(None) when it isn't a number.
fn parse_gib(s: &str) -> Option<Option<f64>> {
    let s = s.trim();
    // (Rust also reads "inf", "nan" and "1e5" as numbers.)
    let plain = s.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ',');
    if s.is_empty() { None } else { Some(s.replace(',', ".").parse::<f64>().ok().filter(|g| plain && *g <= 1e9)) }
}

fn quota_ok(s: &str) -> bool {
    match parse_gib(s) {
        None => true,
        Some(Some(g)) => g == 0.0 || g >= 1.0,
        Some(None) => false,
    }
}

fn edit_dialog(me: &Rc<State>, d: &DatasetInfo) {
    let (dlg, b) = form_dialog(t("Edit quota and comments"), None, t("Save"), false);
    let start_quota = if d.quota > 0 { trim_number(d.quota as f64 / GIB) } else { String::new() };
    let list = boxed();
    let quota = adw::EntryRow::builder().title(t("Quota in GiB")).text(&start_quota).input_purpose(gtk::InputPurpose::Number).build();
    crate::ui::hint::fits(&quota);
    let hint = caption(t("Empty or 0 for no quota"));
    hint.set_margin_start(12);
    if !d.is_zvol() {
        list.append(&quota);
    }
    let comments = adw::EntryRow::builder().title(t("Comments")).text(&d.comments).build();
    crate::ui::hint::fits(&comments);
    if !d.is_zvol() {
        b.append(&list);
        b.append(&hint);
        let l2 = boxed();
        l2.append(&comments);
        b.append(&l2);
    } else {
        list.append(&comments);
        b.append(&list);
    }
    {
        let (dlg, hint) = (dlg.clone(), hint.clone());
        quota.connect_changed(move |e| {
            let ok = quota_ok(&e.text());
            dlg.set_response_enabled("ok", ok);
            hint.set_label(if ok { t("Empty or 0 for no quota") } else { t("At least 1 GiB, or 0 for no quota") });
            if ok {
                e.remove_css_class("error");
                hint.remove_css_class("error-text");
            } else {
                e.add_css_class("error");
                hint.add_css_class("error-text");
            }
        });
    }
    let (me2, d2) = (me.clone(), d.clone());
    dlg.connect_response(Some("ok"), move |_, _| {
        let q = quota.text().trim().to_string();
        let new_quota = if d2.is_zvol() || q == start_quota {
            None
        } else {
            match parse_gib(&q) {
                None => Some(0),
                Some(Some(g)) => Some((g * GIB).round() as i64),
                Some(None) => return,
            }
        };
        let cm = comments.text().to_string();
        let cm = (cm != d2.comments).then_some(cm);
        let Some(c) = conn() else { return };
        let id = d2.id.clone();
        common::change(&me2.win, &me2.busy, rerender(&me2), Which::Datasets, t("Saved").into(), async move { datasets::update(&c, &id, new_quota, cm).await }, || {});
    });
    dlg.present(Some(me.win.widget()));
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "_.:-".contains(c))
}

fn preset_label(p: DatasetPreset) -> &'static str {
    match p {
        DatasetPreset::Generic => t("Generic"),
        DatasetPreset::Smb => t("SMB"),
        DatasetPreset::Nfs => t("NFS"),
        DatasetPreset::Multiprotocol => t("Multiprotocol"),
        DatasetPreset::Apps => t("Apps"),
    }
}

fn preset_hint(p: DatasetPreset) -> &'static str {
    match p {
        DatasetPreset::Generic => t("Plain dataset with default settings."),
        DatasetPreset::Smb => t("Tuned for Windows and macOS file sharing (case-insensitive names, SMB permissions)."),
        DatasetPreset::Nfs => t("Tuned for NFS shares to Linux and other Unix clients."),
        DatasetPreset::Multiprotocol => t("For data shared over both SMB and NFS."),
        DatasetPreset::Apps => t("Permissions suited to TrueNAS apps."),
    }
}

fn create_dialog(me: &Rc<State>, parent: &DatasetInfo) {
    let existing: Vec<String> = store::datasets().data.iter().filter(|c| c.parent() == Some(parent.id.as_str())).map(|c| c.name().to_string()).collect();
    let (dlg, b) = form_dialog(t("Add dataset"), Some(&f("The new dataset goes in {a0}.", &[("a0", &parent.id)])), t("Create"), false);
    dlg.set_response_enabled("ok", false);
    let list = boxed();
    let name = adw::EntryRow::builder().title(t("Name")).input_hints(gtk::InputHints::NO_SPELLCHECK).build();
    crate::ui::hint::fits(&name);
    list.append(&name);
    b.append(&list);
    let err = caption("");
    err.set_margin_start(12);
    err.remove_css_class("dim-label");
    err.add_css_class("error-text");
    err.set_visible(false);
    b.append(&err);
    b.append(&gtk::Label::builder().label(t("Preset")).xalign(0.0).css_classes(["heading"]).margin_top(4).build());
    let preset = Rc::new(Cell::new(DatasetPreset::Generic));
    let hint = caption(preset_hint(DatasetPreset::Generic));
    let chips = {
        let (preset, hint) = (preset.clone(), hint.clone());
        widgets::chips(DatasetPreset::ALL.iter().map(|p| (*p, preset_label(*p).to_string())).collect(), Some(DatasetPreset::Generic), move |p| {
            preset.set(p);
            hint.set_label(preset_hint(p));
        })
    };
    if let Some(inner) = chips.child().and_then(|c| c.first_child().or(Some(c))) {
        inner.set_margin_start(0);
        inner.set_margin_end(0);
    }
    b.append(&chips);
    b.append(&hint);
    let l2 = boxed();
    let comments = adw::EntryRow::builder().title(t("Comments")).build();
    crate::ui::hint::fits(&comments);
    l2.append(&comments);
    b.append(&l2);
    {
        let (dlg, err) = (dlg.clone(), err.clone());
        name.connect_changed(move |e| {
            let n = e.text().trim().to_string();
            let taken = existing.contains(&n);
            let valid = valid_name(&n) && !taken;
            dlg.set_response_enabled("ok", valid);
            let show = !n.is_empty() && !valid;
            err.set_visible(show);
            err.set_label(if taken { t("A dataset with this name already exists here.") } else { t("Use letters, digits, - _ . and : only.") });
            if show { e.add_css_class("error") } else { e.remove_css_class("error") }
        });
    }
    let (me2, parent_id, name2) = (me.clone(), parent.id.clone(), name.clone());
    dlg.connect_response(Some("ok"), move |_, _| {
        let n = name2.text().trim().to_string();
        let cm = comments.text().to_string();
        let p = preset.get();
        let Some(c) = conn() else { return };
        let path = format!("{parent_id}/{n}");
        common::change(&me2.win, &me2.busy, rerender(&me2), Which::Datasets, f("{a0} created", &[("a0", &n)]), async move { datasets::create(&c, &path, p, &cm, None).await }, || {});
    });
    dlg.present(Some(me.win.widget()));
    name.grab_focus();
}

fn ask_lock(me: &Rc<State>, d: &DatasetInfo) {
    let (me2, id) = (me.clone(), d.id.clone());
    parts::typed_confirm(
        &me.win,
        &f("Lock {a0}?", &[("a0", &d.id)]),
        t("The dataset and the children sharing its key are unmounted. Shares, apps and VMs using it stop working until it's unlocked again with the passphrase."),
        &d.id,
        t("Lock"),
        vec![],
        move |_| {
            let Some(c) = conn() else { return };
            let id = id.clone();
            common::change(&me2.win, &me2.busy, rerender(&me2), Which::Datasets, t("Dataset locked").into(), async move { datasets::lock(&c, &id).await }, || {});
        },
    );
}

/// Asks for the passphrase. It's only held in the entry while the dialog is open, is cleared as
/// soon as it's sent or the dialog closes, and is never saved.
fn unlock_dialog(me: &Rc<State>, d: &DatasetInfo) {
    let (dlg, b) = form_dialog(&f("Unlock {a0}", &[("a0", &d.id)]), Some(t("The passphrase is sent to TrueNAS once and never saved by TrueCtrl.")), t("Unlock"), false);
    dlg.set_response_enabled("ok", false);
    let list = boxed();
    let pass = adw::PasswordEntryRow::builder().title(t("Passphrase")).activates_default(true).build();
    crate::ui::hint::fits(&pass);
    list.append(&pass);
    b.append(&list);
    {
        let dlg = dlg.clone();
        pass.connect_changed(move |e| dlg.set_response_enabled("ok", !e.text().is_empty()));
    }
    let (me2, id) = (me.clone(), d.id.clone());
    dlg.connect_response(None, move |_, r| {
        let text = pass.text().to_string();
        pass.set_text("");
        if r != "ok" || text.is_empty() {
            return;
        }
        let Some(c) = conn() else { return };
        let id = id.clone();
        common::change(&me2.win, &me2.busy, rerender(&me2), Which::Datasets, t("Dataset unlocked").into(), async move { datasets::unlock(&c, &id, text).await }, || {});
    });
    dlg.present(Some(me.win.widget()));
}

fn delete_body(d: &DatasetInfo, p: &DeletePreview) -> String {
    let mut lines = vec![f("All data in {a0} is deleted for good. This can't be undone.", &[("a0", &d.id)])];
    if !p.children.is_empty() {
        lines.push(f("Also deletes {a0} child datasets: {a1}", &[("a0", &p.children.len()), ("a1", &p.children.iter().take(5).cloned().collect::<Vec<_>>().join(", "))]));
    }
    if let Some(n) = p.snapshots.filter(|n| *n > 0) {
        lines.push(f("Also deletes {a0} snapshots.", &[("a0", &n)]));
    }
    if !p.attachments.is_empty() {
        lines.push(f("In use by: {a0}", &[("a0", &p.attachments.join(", "))]));
    }
    if !p.processes.is_empty() {
        lines.push(f("Files open by: {a0}", &[("a0", &p.processes.join(", "))]));
    }
    lines.join("\n\n")
}

/// Loads what deleting would take with it, then asks with the dataset's path typed to confirm.
fn ask_delete(me: &Rc<State>, d: &DatasetInfo) {
    let Some(c) = conn() else { return };
    me.busy.set(true);
    render(me, true);
    let (me2, d2) = (me.clone(), d.clone());
    let all = store::datasets().data;
    crate::rt::spawn_local(async move {
        let dd = d2.clone();
        let preview = crate::rt::run(async move { datasets::delete_preview(&c, &dd, &all).await }).await;
        me2.busy.set(false);
        render(&me2, true);
        let me3 = me2.clone();
        let id = d2.id.clone();
        parts::typed_confirm(&me2.win, &f("Delete {a0}?", &[("a0", &d2.name())]), &delete_body(&d2, &preview), &d2.id, t("Delete"), vec![], move |_| {
            let Some(c) = conn() else { return };
            let id2 = id.clone();
            let w = me3.win.clone();
            common::change(&me3.win, &me3.busy, rerender(&me3), Which::Datasets, f("{a0} deleted", &[("a0", &id)]), async move { datasets::delete(&c, &id2).await }, move || w.pop());
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_and_names() {
        assert!(quota_ok(""));
        assert!(quota_ok("0"));
        assert!(quota_ok("1,5"));
        assert!(!quota_ok("0.5"));
        assert!(!quota_ok("abc"));
        for wrong in ["inf", "nan", "1e5", "-2", "1.5.2", "9999999999"] {
            assert!(!quota_ok(wrong), "{wrong}");
        }
        assert_eq!(trim_number(500.0), "500");
        assert_eq!(trim_number(1.5), "1.50");
        assert!(valid_name("media.2024:x-y_z"));
        assert!(!valid_name("bad name"));
        assert!(!valid_name("a/b"));
    }
}

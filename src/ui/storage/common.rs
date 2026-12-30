// SPDX-License-Identifier: GPL-3.0-only
//! Small pieces shared by the Storage screens (StorageUi.kt, DatasetTree.kt): ZFS state colours,
//! temperatures, disk summaries, vdev group names and the dataset tree row.

use adw::prelude::*;
use gtk::glib;

use crate::api::storage::DiskInfo;
use crate::api::storage::datasets::DatasetInfo;
use crate::i18n::{f, t};
use crate::ui::widgets;

/// ZFS states as a dot kind: ONLINE is fine, DEGRADED needs a look, anything else is critical.
pub fn zfs_kind(status: &str) -> &'static str {
    match status.to_uppercase().as_str() {
        "ONLINE" => "on",
        "DEGRADED" => "warning",
        "" => "",
        _ => "error",
    }
}

/// A status dot; `big` for the 12px one in pool headers.
pub fn zfs_dot(kind: &str, big: bool) -> gtk::Box {
    let d = widgets::dot(kind);
    if big {
        d.add_css_class("big-dot");
    }
    d
}

/// Disk temperatures: warm from 50 °C, critical from 60 °C (TrueNAS's own default thresholds are similar).
pub fn temp_class(c: Option<f64>) -> &'static str {
    match c {
        Some(c) if c >= 60.0 => "error-text",
        Some(c) if c >= 50.0 => "warning-text",
        _ => "",
    }
}

pub fn format_temp(c: f64) -> String {
    format!("{c:.0} °C")
}

/// "HDD, 7200 rpm, 3.6 TiB" style summary.
pub fn disk_kind(d: &DiskInfo) -> String {
    let mut parts: Vec<String> = vec![];
    if !d.kind.trim().is_empty() {
        parts.push(d.kind.clone());
    }
    if let Some(r) = d.rotation_rate {
        parts.push(f("{a0} rpm", &[("a0", &r)]));
    }
    if d.size > 0 {
        parts.push(crate::fmt::bytes(d.size));
    }
    parts.join(", ")
}

/// A serial number shortened to its last characters until it's tapped.
pub fn short_serial(serial: &str) -> String {
    let n = serial.chars().count();
    if n <= 6 { serial.to_string() } else { format!("…{}", serial.chars().skip(n - 4).collect::<String>()) }
}

/// Vdev group names as TrueNAS shows them.
pub fn group_label(group: &str) -> &'static str {
    match group {
        "log" => t("Log"),
        "cache" => t("Cache"),
        "spare" => t("Spares"),
        "special" => t("Metadata (special)"),
        "dedup" => t("Dedup"),
        _ => t("Data"),
    }
}

/// "  ·  " between facts, like the Android app.
pub const SEP: &str = "  ·  ";

/// Colours only an action row's title (not its subtitle) like a CSS colour class ("error-text" …).
pub fn title_class(row: &adw::ActionRow, class: &str) {
    match class {
        "error-text" => row.add_css_class("st-title-error"),
        "warning-text" => row.add_css_class("st-title-warning"),
        "accent-text" => row.add_css_class("st-title-accent"),
        _ => {}
    }
}

/// Indentation per level in the dataset tree; deep trees stop indenting so names stay readable.
const MAX_INDENT_LEVELS: usize = 6;

/// "12.3 GiB used · 1.2 TiB free · quota 500 GiB", or "Locked".
pub fn dataset_summary(d: &DatasetInfo) -> String {
    if d.locked {
        return t("Locked").to_string();
    }
    let mut parts = vec![];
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
    parts.join(SEP)
}

/// One dataset in the tree: indented by `level`, with its icon, space used and lock state.
pub fn dataset_row(d: &DatasetInfo, level: usize, on: impl Fn() + 'static) -> adw::ActionRow {
    let r = adw::ActionRow::builder().title(glib::markup_escape_text(d.name())).subtitle(glib::markup_escape_text(&dataset_summary(d))).activatable(true).build();
    r.set_title_lines(3);
    r.set_subtitle_lines(2);
    let (icon, class) = if d.locked {
        ("changes-prevent-symbolic", "warning-text")
    } else if d.is_root() {
        ("drive-multidisk-symbolic", "accent-text")
    } else if d.is_zvol() {
        ("drive-harddisk-symbolic", "accent-text")
    } else {
        ("folder-symbolic", "accent-text")
    };
    let img = gtk::Image::from_icon_name(icon);
    img.add_css_class(class);
    img.set_margin_start((level.min(MAX_INDENT_LEVELS) * 16) as i32);
    r.add_prefix(&img);
    if d.encrypted && !d.locked {
        let open = gtk::Image::from_icon_name("changes-allow-symbolic");
        open.add_css_class("dim-label");
        open.set_tooltip_text(Some(t("Encrypted, unlocked")));
        r.add_suffix(&open);
    }
    r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    r.connect_activated(move |_| on());
    r
}

/// A boxed list (one card of rows).
pub fn card_list() -> gtk::ListBox {
    let l = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    l.add_css_class("storage-list");
    l
}

/// A small muted text line.
pub fn caption(text: &str) -> gtk::Label {
    widgets::text(text, &["caption", "dim-label"])
}

/// Removes every child of a box.
pub fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
        crate::ui::release::removed(&c);
    }
}

/// A pill button with an icon and label (CtrlOutlinedButton).
pub fn outlined(label: &str, icon: Option<&str>, on: impl Fn() + 'static) -> gtk::Button {
    let b = gtk::Button::builder().css_classes(["pill", "storage-outlined"]).build();
    let content = adw::ButtonContent::builder().label(label).build();
    if let Some(i) = icon {
        content.set_icon_name(i);
    } else {
        b.set_label(label);
    }
    if icon.is_some() {
        b.set_child(Some(&content));
    }
    b.connect_clicked(move |_| on());
    b
}

/// A bottom sheet with a title, an optional line under it, and a list of actions (CtrlSheet).
pub struct Sheet {
    pub dialog: adw::Dialog,
    pub body: gtk::Box,
    scroller: gtk::ScrolledWindow,
}

impl Sheet {
    pub fn new(title: &str, subtitle: Option<&str>) -> Sheet {
        let dialog = adw::Dialog::builder().content_width(420).build();
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.set_margin_bottom(16);
        let head = gtk::Box::new(gtk::Orientation::Vertical, 2);
        head.set_margin_start(24);
        head.set_margin_end(24);
        head.set_margin_bottom(8);
        head.append(&gtk::Label::builder().label(title).xalign(0.0).wrap(true).css_classes(["title-3"]).build());
        if let Some(s) = subtitle {
            head.append(&caption(s));
        }
        body.append(&head);
        let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(560).child(&body).build();
        let tv = adw::ToolbarView::new();
        let hb = adw::HeaderBar::new();
        hb.set_show_title(false);
        tv.add_top_bar(&hb);
        tv.set_content(Some(&sc));
        dialog.set_child(Some(&tv));
        Sheet { dialog, body, scroller: sc }
    }

    /// One action: what it does, and a line on what that means. Closes the sheet first.
    pub fn action(&self, title: &str, subtitle: &str, on: impl Fn() + 'static) {
        let b = gtk::Button::builder().css_classes(["flat", "sheet-action"]).build();
        let col = gtk::Box::new(gtk::Orientation::Vertical, 2);
        col.append(&gtk::Label::builder().label(title).xalign(0.0).wrap(true).build());
        col.append(&caption(subtitle));
        b.set_child(Some(&col));
        let d = self.dialog.clone();
        b.connect_clicked(move |_| {
            d.close();
            on();
        });
        self.body.append(&b);
    }

    /// A note line in the sheet (loading, nothing to pick, an error).
    pub fn note(&self, text: &str) -> gtk::Label {
        let l = widgets::text(text, &["dim-label"]);
        l.set_margin_start(24);
        l.set_margin_end(24);
        l.set_margin_top(12);
        l.set_margin_bottom(12);
        self.body.append(&l);
        l
    }

    /// Keeps room for a list that arrives after the sheet opened.
    pub fn min_height(&self, h: i32) {
        self.scroller.set_min_content_height(h);
    }

    pub fn present(&self, win: &crate::ui::window::Window) {
        self.dialog.present(Some(win.widget()));
    }
}

/// Which store a change refreshes once it's done.
#[derive(Clone, Copy)]
pub enum Which {
    Storage,
    Datasets,
}

/// Runs a change on Tokio with `busy` set (the page hides its actions meanwhile), refreshes the
/// store like the Android repositories do, then says it worked (`done`) or why it didn't. `after`
/// runs only when it worked.
pub fn change<F>(win: &crate::ui::window::Window, busy: &std::rc::Rc<std::cell::Cell<bool>>, rerender: std::rc::Rc<dyn Fn()>, which: Which, done: String, fut: F, after: impl FnOnce() + 'static)
where
    F: std::future::Future<Output = Result<(), crate::api::TnError>> + Send + 'static,
{
    busy.set(true);
    rerender();
    let (win, busy) = (win.clone(), busy.clone());
    crate::rt::spawn_local(async move {
        let r = crate::rt::run(fut).await;
        if r.is_ok() {
            match which {
                Which::Storage => super::store::refresh_storage().await,
                Which::Datasets => super::store::refresh_datasets().await,
            };
        }
        busy.set(false);
        rerender();
        match r {
            Ok(()) => {
                win.toast(&done);
                after();
            }
            Err(e) => win.toast(&crate::ui::util::humanize(&anyhow::Error::new(e))),
        }
    });
}

/// A pushed page with a refresh button, the connection banner and a scrolled body.
pub struct Page {
    pub page: adw::NavigationPage,
    pub body: gtk::Box,
    /// Holds an empty state instead of the scrolled body.
    pub empty: gtk::Box,
    pub stack: gtk::Stack,
}

impl Page {
    pub fn new(win: &crate::ui::window::Window, title: &str, refresh: impl Fn() + 'static) -> Page {
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        outer.append(&crate::ui::parts::connection_banner(win));
        let body = widgets::column();
        let scroller = widgets::scroll(&body);
        let empty = gtk::Box::new(gtk::Orientation::Vertical, 0);
        empty.set_vexpand(true);
        let stack = gtk::Stack::builder().vexpand(true).build();
        stack.add_named(&scroller, Some("body"));
        stack.add_named(&widgets::scroll(&empty), Some("empty"));
        outer.append(&stack);
        let (page, header) = widgets::page(title, &outer);
        // For checking long pages on a device: TRUECTRL_SCROLL=end shows their end.
        if crate::hook!("TRUECTRL_SCROLL").as_deref() == Ok("end") {
            let sc = scroller.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(2500), move || {
                let a = sc.vadjustment();
                a.set_value(a.upper());
            });
        }
        header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Refresh"), move |_| refresh()));
        Page { page, body, empty, stack }
    }

    /// Shows an empty state instead of the body.
    pub fn show_empty(&self, icon: &str, title: &str, text: &str) {
        clear(&self.empty);
        let e = widgets::empty(icon, title, Some(text));
        e.set_vexpand(true);
        self.empty.append(&e);
        self.stack.set_visible_child_name("empty");
    }

    /// Empties the body and shows it.
    pub fn show_body(&self) -> &gtk::Box {
        clear(&self.body);
        self.stack.set_visible_child_name("body");
        &self.body
    }
}

/// A group row holding any widget (for cards inside a group).
pub fn box_row(child: &impl IsA<gtk::Widget>) -> gtk::ListBoxRow {
    gtk::ListBoxRow::builder().activatable(false).selectable(false).child(child).build()
}

/// A padded vertical box for a group row's content.
pub fn padded(spacing: i32) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, spacing);
    b.set_margin_start(16);
    b.set_margin_end(16);
    b.set_margin_top(14);
    b.set_margin_bottom(14);
    b
}

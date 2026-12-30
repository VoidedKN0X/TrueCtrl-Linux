// SPDX-License-Identifier: GPL-3.0-only
//! The install form's fields (QuestionField in AppInstallScreen.kt), drawn by each question's type:
//! text, numbers, switches, choices, paths and host paths (with a dataset picker), groups of fields,
//! lists of items, and anything unusual as text or JSON. The values live in one JSON object; a field
//! writes its value at its path, and show_if is applied by showing and hiding fields as values change.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use serde_json::{Map, Value};

use crate::api::apps::catalog::PathDataset;
use crate::api::apps::form::{self as af, AppGroup, AppQuestion, FieldKind, Problem};
use crate::i18n::{f, t};
use crate::ui::widgets;
use crate::ui::window::Window;

/// Deepest nesting the form draws; anything deeper is edited as JSON.
const MAX_DEPTH: usize = 6;

#[derive(Clone, Debug, PartialEq)]
enum Seg {
    Key(String),
    Idx(usize),
}

type Path = Vec<Seg>;

fn path_text(p: &[Seg]) -> String {
    let mut s = String::new();
    for seg in p {
        match seg {
            Seg::Key(k) => {
                if !s.is_empty() {
                    s.push('.');
                }
                s.push_str(k);
            }
            Seg::Idx(i) => s.push_str(&format!("[{i}]")),
        }
    }
    s
}

fn get<'a>(v: &'a Value, p: &[Seg]) -> &'a Value {
    static NULL: Value = Value::Null;
    p.iter().fold(v, |v, seg| match seg {
        Seg::Key(k) => v.get(k).unwrap_or(&NULL),
        Seg::Idx(i) => v.get(*i).unwrap_or(&NULL),
    })
}

fn set(v: &mut Value, p: &[Seg], nv: Value) {
    let Some((first, rest)) = p.split_first() else {
        *v = nv;
        return;
    };
    match first {
        Seg::Key(k) => {
            if !v.is_object() {
                *v = Value::Object(Map::new());
            }
            let o = v.as_object_mut().expect("object");
            let child = o.entry(k.clone()).or_insert(Value::Null);
            set(child, rest, nv);
        }
        Seg::Idx(i) => {
            if let Some(child) = v.as_array_mut().and_then(|a| a.get_mut(*i)) {
                set(child, rest, nv);
            }
        }
    }
}

fn child(p: &[Seg], seg: Seg) -> Path {
    let mut c = p.to_vec();
    c.push(seg);
    c
}

/// A field or group shown only while `check` holds for the current values.
struct Vis {
    widget: glib::WeakRef<gtk::Widget>,
    prefix: String,
    check: Box<dyn Fn(&Value) -> bool>,
}

/// The form being edited.
pub struct Form {
    win: Window,
    pub values: RefCell<Value>,
    vis: RefCell<Vec<Vis>>,
    /// Raw fields whose text isn't valid JSON, by path.
    pub raw_errors: RefCell<HashMap<String, bool>>,
    on_change: Box<dyn Fn()>,
    datasets: Rc<dyn Fn(Box<dyn Fn(Vec<PathDataset>)>)>,
}

impl Form {
    /// `on_change` runs after every change; `datasets` hands the datasets for the host path picker to
    /// its callback (loading them first when needed).
    pub fn new(win: &Window, values: Value, on_change: impl Fn() + 'static, datasets: Rc<dyn Fn(Box<dyn Fn(Vec<PathDataset>)>)>) -> Rc<Form> {
        Rc::new(Form { win: win.clone(), values: RefCell::new(values), vis: RefCell::new(vec![]), raw_errors: RefCell::new(HashMap::new()), on_change: Box::new(on_change), datasets })
    }

    pub fn has_raw_errors(&self) -> bool {
        self.raw_errors.borrow().values().any(|b| *b)
    }

    fn value(&self, p: &[Seg]) -> Value {
        get(&self.values.borrow(), p).clone()
    }

    fn write(&self, p: &[Seg], v: Value) {
        set(&mut self.values.borrow_mut(), p, v);
        self.changed();
    }

    fn changed(&self) {
        let values = self.values.borrow().clone();
        self.vis.borrow_mut().retain(|e| match e.widget.upgrade() {
            Some(w) => {
                w.set_visible((e.check)(&values));
                true
            }
            None => false,
        });
        (self.on_change)();
    }

    fn register(&self, w: &impl IsA<gtk::Widget>, prefix: &[Seg], check: impl Fn(&Value) -> bool + 'static) {
        let values = self.values.borrow().clone();
        w.set_visible(check(&values));
        self.vis.borrow_mut().push(Vis { widget: w.upcast_ref::<gtk::Widget>().downgrade(), prefix: path_text(prefix), check: Box::new(check) });
    }

    /// Forgets the fields under `p` (a list's items, before they're drawn again).
    fn forget(&self, p: &[Seg]) {
        let pre = path_text(p);
        self.vis.borrow_mut().retain(|e| !(e.prefix == pre || e.prefix.starts_with(&format!("{pre}[")) || e.prefix.starts_with(&format!("{pre}."))));
        self.raw_errors.borrow_mut().retain(|k, _| !(k.starts_with(&format!("{pre}[")) || k.starts_with(&format!("{pre}."))));
    }

    /// One group of the form, hidden while none of its questions is shown.
    pub fn group(self: &Rc<Self>, g: &AppGroup) -> gtk::Widget {
        let group = widgets::Group::new(if g.name.trim().is_empty() { None } else { Some(&g.name) });
        if let Some(d) = &g.description {
            group.set_footer(Some(d));
        }
        for q in &g.questions {
            self.add_field(&group.list, q, &[], 0);
        }
        let qs = g.questions.clone();
        self.register(&group.root, &[], move |v| qs.iter().any(|q| !q.hidden() && af::visible(q, v)));
        group.root.upcast()
    }

    /// Adds question `q` (a child of the object at `parent`) to `list`, shown by its show_if.
    fn add_field(self: &Rc<Self>, list: &gtk::ListBox, q: &AppQuestion, parent: &[Seg], depth: usize) {
        if q.hidden() {
            return;
        }
        let path = child(parent, Seg::Key(q.variable.clone()));
        let w = self.field(q, &path, depth);
        let row: gtk::Widget = if w.is::<gtk::ListBoxRow>() { w } else { gtk::ListBoxRow::builder().activatable(false).focusable(false).child(&w).build().upcast() };
        list.append(&row);
        let (q2, par) = (q.clone(), parent.to_vec());
        let kind = q.kind();
        self.register(&row, parent, move |v| {
            let siblings = get(v, &par);
            if !af::visible(&q2, siblings) {
                return false;
            }
            // A group of fields with nothing to show is hidden too.
            if kind == FieldKind::Dict && depth < MAX_DEPTH {
                let obj = get(siblings, &[Seg::Key(q2.variable.clone())]);
                return q2.attrs().iter().any(|c| !c.hidden() && af::visible(c, obj));
            }
            true
        });
    }

    fn field(self: &Rc<Self>, q: &AppQuestion, path: &[Seg], depth: usize) -> gtk::Widget {
        let mut kind = q.kind();
        if depth >= MAX_DEPTH && matches!(kind, FieldKind::Dict | FieldKind::List) {
            kind = FieldKind::Raw;
        }
        match kind {
            FieldKind::Boolean => self.boolean(q, path),
            FieldKind::Enum => self.choice(q, path),
            FieldKind::Int | FieldKind::Text | FieldKind::Path | FieldKind::HostPath => self.entry(q, path, kind),
            FieldKind::Dict => self.dict(q, path, depth),
            FieldKind::List => self.list(q, path, depth),
            FieldKind::Raw => self.raw(q, path),
        }
    }

    fn boolean(self: &Rc<Self>, q: &AppQuestion, path: &[Seg]) -> gtk::Widget {
        let on = self.value(path).as_bool().unwrap_or(false) || self.value(path).as_str() == Some("true");
        let me = self.clone();
        let p = path.to_vec();
        let r = widgets::switch_row(&q.label, q.description.as_deref(), None, on, move |v| me.write(&p, Value::Bool(v)));
        r.set_sensitive(q.editable());
        r.upcast()
    }

    fn choice(self: &Rc<Self>, q: &AppQuestion, path: &[Seg]) -> gtk::Widget {
        let options = q.choices().unwrap_or_default();
        let subtitle = {
            let (options, desc) = (options.clone(), q.description.clone());
            move |v: &Value| {
                let current = options.iter().find(|(o, _)| o == v).map(|(_, l)| l.clone()).unwrap_or_else(|| {
                    let r = af::raw_text(v);
                    if r.trim().is_empty() { "—".into() } else { r }
                });
                [Some(current), desc.clone()].into_iter().flatten().collect::<Vec<_>>().join("\n")
            }
        };
        let r = widgets::row(&q.label, Some(&subtitle(&self.value(path))), None);
        if !q.editable() {
            return r.upcast();
        }
        r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        r.set_activatable(true);
        let (me, p, title) = (self.clone(), path.to_vec(), q.label.clone());
        r.connect_activated(move |row| {
            // Labels must tell the options apart: repeated ones get their value added.
            let labelled: Vec<(usize, String)> = options
                .iter()
                .enumerate()
                .map(|(i, (v, l))| if options.iter().filter(|(_, x)| x == l).count() > 1 { (i, format!("{l} ({})", af::raw_text(v))) } else { (i, l.clone()) })
                .collect();
            let current = me.value(&p);
            let sel = options.iter().position(|(v, _)| *v == current);
            let (me2, p2, options2, row2, sub2) = (me.clone(), p.clone(), options.clone(), row.clone(), subtitle.clone());
            widgets::choose(&me.win, &title, None, labelled, sel, move |i| {
                let v = options2[i].0.clone();
                row2.set_subtitle(&glib::markup_escape_text(&sub2(&v)));
                me2.write(&p2, v);
            });
        });
        r.upcast()
    }

    /// A labelled box with a help line under it, as a list row.
    fn boxed(label: &str) -> (gtk::Box, gtk::Label) {
        let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
        b.add_css_class("form-field");
        b.append(&gtk::Label::builder().label(label).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["caption-heading"]).build());
        let help = gtk::Label::builder().xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["caption", "dim-label"]).build();
        (b, help)
    }

    fn help_text(q: &AppQuestion, extra: Option<&str>) -> String {
        let mut parts: Vec<String> = vec![];
        if let Some(d) = &q.description {
            parts.push(d.clone());
        }
        if q.required() {
            parts.push(t("(required)").into());
        }
        if let Some(e) = extra {
            parts.push(e.to_string());
        }
        parts.retain(|p| !p.trim().is_empty());
        parts.join("  ")
    }

    fn entry(self: &Rc<Self>, q: &AppQuestion, path: &[Seg], kind: FieldKind) -> gtk::Widget {
        let (b, help) = Self::boxed(&q.label);
        let hint = if kind == FieldKind::HostPath { Some(t("A folder on TrueNAS, like /mnt/tank/apps/config.")) } else { None };
        let help_base = Self::help_text(q, hint);
        let text = af::raw_text(&self.value(path));
        let enabled = q.editable();
        let (q2, p2, me) = (q.clone(), path.to_vec(), self.clone());
        let update_help = {
            let (help, help_base, q, me, p) = (help.clone(), help_base.clone(), q.clone(), self.clone(), path.to_vec());
            move |input: &gtk::Widget| {
                let v = me.value(&p);
                let pr = af::problem(&q, &v);
                set_help(&help, &help_base, pr, &q);
                if pr.is_some() { input.add_css_class("error") } else { input.remove_css_class("error") }
            }
        };
        let to_value = move |s: &str| -> Value {
            if kind == FieldKind::Int {
                let tr = s.trim();
                if tr.is_empty() {
                    Value::Null
                } else if let Ok(n) = tr.parse::<i64>() {
                    Value::from(n)
                } else {
                    Value::String(tr.to_string())
                }
            } else if s.is_empty() && q2.nullable() {
                Value::Null
            } else {
                Value::String(s.to_string())
            }
        };
        let input: gtk::Widget = if q.kind_type() == "text" && kind == FieldKind::Text && !q.secret() {
            // Multi-line text: at least three lines.
            let buf = gtk::TextBuffer::new(None);
            buf.set_text(&text);
            let tv = gtk::TextView::builder().buffer(&buf).wrap_mode(gtk::WrapMode::WordChar).accepts_tab(false).css_classes(["form-text"]).height_request(72).sensitive(enabled).build();
            let (uh, tv2) = (update_help.clone(), tv.clone());
            buf.connect_changed(move |bf| {
                let s = bf.text(&bf.start_iter(), &bf.end_iter(), false).to_string();
                me.write(&p2, to_value(&s));
                uh(tv2.upcast_ref());
            });
            widgets::follows_width(&tv);
            widgets::follows_cursor(&tv);
            tv.upcast()
        } else if q.secret() {
            // Passwords and keys: typed masked, with an eye to show them.
            let e = gtk::PasswordEntry::builder().show_peek_icon(true).text(&text).sensitive(enabled).build();
            let uh = update_help.clone();
            e.connect_changed(move |e| {
                me.write(&p2, to_value(&e.text()));
                uh(e.upcast_ref());
            });
            e.upcast()
        } else {
            let e = gtk::Entry::builder().text(&text).sensitive(enabled).build();
            e.set_input_hints(gtk::InputHints::NO_SPELLCHECK);
            e.set_input_purpose(match kind {
                FieldKind::Int => gtk::InputPurpose::Number,
                FieldKind::Text => gtk::InputPurpose::FreeForm,
                _ => gtk::InputPurpose::Url,
            });
            let uh = update_help.clone();
            e.connect_changed(move |e| {
                me.write(&p2, to_value(&e.text()));
                uh(e.upcast_ref());
            });
            if kind == FieldKind::HostPath && enabled {
                let me = self.clone();
                let e2 = e.clone();
                e.set_secondary_icon_name(Some("folder-symbolic"));
                e.set_secondary_icon_tooltip_text(Some(t("Pick a dataset")));
                e.connect_icon_release(move |_, pos| {
                    if pos == gtk::EntryIconPosition::Secondary {
                        let e3 = e2.clone();
                        me.pick_dataset(Box::new(move |path| e3.set_text(&path)));
                    }
                });
            }
            e.upcast()
        };
        // The name above the field, for the screen reader.
        input.update_property(&[gtk::accessible::Property::Label(&q.label)]);
        b.append(&input);
        b.append(&help);
        update_help(&input);
        b.upcast()
    }

    fn pick_dataset(self: &Rc<Self>, on: Box<dyn Fn(String)>) {
        let win = self.win.clone();
        let on = Rc::new(on);
        (self.datasets)(Box::new(move |list| {
            let d = adw::Dialog::builder().title(t("Pick a dataset")).content_width(420).build();
            let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
            body.set_margin_start(12);
            body.set_margin_end(12);
            body.set_margin_bottom(18);
            if list.is_empty() {
                body.append(&widgets::text(t("No unlocked datasets to share. Create one in Storage first."), &["dim-label"]));
            } else {
                let lb = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
                for ds in &list {
                    let path = ds.path();
                    let (d2, on2, p2) = (d.clone(), on.clone(), path.clone());
                    let r = widgets::button_row(ds.name(), Some(&path), None, move || {
                        d2.close();
                        on2(p2.clone());
                    });
                    r.set_margin_start((12 * ds.depth().min(6)) as i32);
                    lb.append(&r);
                }
                body.append(&lb);
            }
            let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(560).child(&body).build();
            let tv = adw::ToolbarView::new();
            tv.add_top_bar(&adw::HeaderBar::new());
            tv.set_content(Some(&sc));
            d.set_child(Some(&tv));
            d.present(Some(win.widget()));
        }));
    }

    fn heading(q: &AppQuestion, depth: usize) -> gtk::Box {
        let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
        b.add_css_class("form-nested");
        if depth > 0 {
            b.set_margin_start(12);
        }
        let l = widgets::label(&q.label);
        l.set_margin_start(16);
        l.set_margin_end(16);
        l.set_margin_top(14);
        l.set_margin_bottom(2);
        b.append(&l);
        if let Some(d) = &q.description {
            let dl = widgets::text(d, &["caption", "dim-label"]);
            dl.set_margin_start(16);
            dl.set_margin_end(16);
            b.append(&dl);
        }
        b
    }

    fn dict(self: &Rc<Self>, q: &AppQuestion, path: &[Seg], depth: usize) -> gtk::Widget {
        if !self.value(path).is_object() {
            let init = q.initial_value();
            set(&mut self.values.borrow_mut(), path, if init.is_object() { init } else { Value::Object(Map::new()) });
        }
        let b = Self::heading(q, depth);
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list", "form-sublist"]).build();
        for c in q.attrs() {
            self.add_field(&list, &c, path, depth + 1);
        }
        b.append(&list);
        b.upcast()
    }

    fn list(self: &Rc<Self>, q: &AppQuestion, path: &[Seg], depth: usize) -> gtk::Widget {
        if !self.value(path).is_array() {
            set(&mut self.values.borrow_mut(), path, Value::Array(vec![]));
        }
        let item = q.item().expect("list item");
        let b = Self::heading(q, depth);
        let items = gtk::Box::new(gtk::Orientation::Vertical, 0);
        b.append(&items);
        let add = gtk::Button::builder().css_classes(["form-add"]).halign(gtk::Align::Start).build();
        add.set_child(Some(&adw::ButtonContent::builder().icon_name("list-add-symbolic").label(f("Add {a0}", &[("a0", &item.label)])).build()));
        crate::ui::fit::button(&add);
        b.append(&add);
        let fill: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let enabled = q.editable();
        let max = q.max();
        let fill_fn: Rc<dyn Fn()> = {
            let (me, p, items, item, add, fill) = (Rc::downgrade(self), path.to_vec(), items.clone(), item.clone(), add.clone(), fill.clone());
            Rc::new(move || {
                let Some(me) = me.upgrade() else { return };
                me.forget(&p);
                while let Some(c) = items.first_child() {
                    items.remove(&c);
                    crate::ui::release::removed(&c);
                }
                let n = me.value(&p).as_array().map(|a| a.len()).unwrap_or(0);
                for i in 0..n {
                    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
                    card.add_css_class("form-list-item");
                    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                    let title = gtk::Label::builder().label(f("{a0} {a1}", &[("a0", &item.label), ("a1", &(i + 1))])).xalign(0.0).hexpand(true).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["heading"]).build();
                    head.append(&title);
                    if enabled {
                        let del = gtk::Button::builder().icon_name("edit-delete-symbolic").tooltip_text(t("Remove")).css_classes(["flat", "error-text"]).build();
                        let (me2, p2, fill2) = (me.clone(), p.clone(), fill.clone());
                        del.connect_clicked(move |_| {
                            {
                                let mut vals = me2.values.borrow_mut();
                                let mut arr = get(&vals, &p2).as_array().cloned().unwrap_or_default();
                                if i < arr.len() {
                                    arr.remove(i);
                                }
                                set(&mut vals, &p2, Value::Array(arr));
                            }
                            if let Some(f) = fill2.borrow().clone() {
                                f();
                            }
                            me2.changed();
                        });
                        head.append(&del);
                    }
                    card.append(&head);
                    let lb = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["form-item-body"]).build();
                    let ip = child(&p, Seg::Idx(i));
                    let w = me.field(&item, &ip, depth + 1);
                    let row: gtk::Widget = if w.is::<gtk::ListBoxRow>() { w } else { gtk::ListBoxRow::builder().activatable(false).focusable(false).child(&w).build().upcast() };
                    lb.append(&row);
                    card.append(&lb);
                    items.append(&card);
                }
                add.set_visible(enabled && max.is_none_or(|m| (n as i64) < m));
            })
        };
        fill.replace(Some(fill_fn.clone()));
        fill_fn();
        let (me, p, fill2) = (self.clone(), path.to_vec(), fill_fn.clone());
        add.connect_clicked(move |_| {
            {
                let mut vals = me.values.borrow_mut();
                let mut arr = get(&vals, &p).as_array().cloned().unwrap_or_default();
                arr.push(item.initial_value());
                set(&mut vals, &p, Value::Array(arr));
            }
            fill2();
            me.changed();
        });
        // The list's own closure is kept by its widget.
        let keep = Cell::new(Some(fill));
        b.connect_destroy(move |_| {
            if let Some(f) = keep.take() {
                f.replace(None);
            }
        });
        b.upcast()
    }

    fn raw(self: &Rc<Self>, q: &AppQuestion, path: &[Seg]) -> gtk::Widget {
        let (b, help) = Self::boxed(&q.label);
        let buf = gtk::TextBuffer::new(None);
        buf.set_text(&af::raw_text(&self.value(path)));
        let tv = gtk::TextView::builder().buffer(&buf).monospace(true).wrap_mode(gtk::WrapMode::WordChar).accepts_tab(false).css_classes(["form-text"]).height_request(52).sensitive(q.editable()).build();
        tv.update_property(&[gtk::accessible::Property::Label(&q.label)]);
        tv.set_input_hints(gtk::InputHints::NO_SPELLCHECK);
        let base = Self::help_text(q, None);
        let hint_ok = [f("Type {a0}: entered as text or JSON.", &[("a0", &q.kind_type())]), base.clone()].into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("  ");
        let hint_bad = [t("Not valid JSON").to_string(), base].into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("  ");
        help.set_label(&hint_ok);
        let (me, p, ty, help2, tv2) = (self.clone(), path.to_vec(), q.kind_type(), help.clone(), tv.clone());
        buf.connect_changed(move |bf| {
            let s = bf.text(&bf.start_iter(), &bf.end_iter(), false).to_string();
            let parsed = af::parse_raw(&s, &ty);
            let bad = parsed.is_none();
            me.raw_errors.borrow_mut().insert(path_text(&p), bad);
            help2.set_label(if bad { &hint_bad } else { &hint_ok });
            if bad {
                help2.add_css_class("error-text");
                tv2.add_css_class("error");
            } else {
                help2.remove_css_class("error-text");
                tv2.remove_css_class("error");
            }
            match parsed {
                Some(v) => me.write(&p, v),
                None => me.changed(),
            }
        });
        b.append(&tv);
        widgets::follows_width(&tv);
        widgets::follows_cursor(&tv);
        b.append(&help);
        b.upcast()
    }
}

/// What a problem means, in words.
pub fn problem_text(p: Problem) -> &'static str {
    match p {
        Problem::Required => t("Required"),
        Problem::Number => t("Enter a whole number"),
        Problem::Range => t("Out of range"),
        Problem::Length => t("Wrong length"),
        Problem::Chars => t("Contains characters that aren't allowed"),
        Problem::Json => t("Not valid JSON"),
    }
}

/// A field's help line: its problem (with the allowed range) and its own help.
fn set_help(help: &gtk::Label, base: &str, problem: Option<Problem>, q: &AppQuestion) {
    let range = match problem {
        Some(Problem::Range) if q.kind() == FieldKind::Int => {
            Some(format!("{}–{}", q.min().map(|m| m.to_string()).unwrap_or_else(|| "…".into()), q.max().map(|m| m.to_string()).unwrap_or_else(|| "…".into())))
        }
        Some(Problem::Length) => Some(format!("{}–{}", q.min_length().map(|m| m.to_string()).unwrap_or_else(|| "0".into()), q.max_length().map(|m| m.to_string()).unwrap_or_else(|| "…".into()))),
        _ => None,
    };
    let p = problem.map(|p| match &range {
        Some(r) => format!("{} ({r})", problem_text(p)),
        None => problem_text(p).to_string(),
    });
    // ("Required" says it already: not "(required)" as well.)
    let base = base.split("  ").filter(|b| !matches!(problem, Some(Problem::Required)) || *b != t("(required)")).collect::<Vec<_>>().join("  ");
    let text = [p, Some(base).filter(|b| !b.trim().is_empty())].into_iter().flatten().collect::<Vec<_>>().join("  ");
    help.set_label(&text);
    help.set_visible(!text.is_empty());
    if problem.is_some() {
        help.add_css_class("error-text");
    } else {
        help.remove_css_class("error-text");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paths() {
        let mut v = json!({"a": {"b": [{"c": 1}]}});
        let p = vec![Seg::Key("a".into()), Seg::Key("b".into()), Seg::Idx(0), Seg::Key("c".into())];
        assert_eq!(get(&v, &p), &json!(1));
        set(&mut v, &p, json!(2));
        assert_eq!(v["a"]["b"][0]["c"], 2);
        set(&mut v, &[Seg::Key("x".into()), Seg::Key("y".into())], json!(true));
        assert_eq!(v["x"]["y"], true);
        assert_eq!(path_text(&p), "a.b[0].c");
        assert_eq!(get(&v, &[Seg::Key("zz".into()), Seg::Idx(3)]), &Value::Null);
    }
}

// SPDX-License-Identifier: GPL-3.0-only
//! What the System screens share (LoadScreen.kt): a pushed screen that reads one thing from TrueNAS
//! when it opens (and every so often while it's on screen), with the connection banner, a refresh
//! button for pull to refresh, the loading and failed states, and changes that report back in a toast.
//! Also bottom sheets with actions (SheetAction) or facts (SheetFact), and rows whose icon has a
//! health colour (GroupRow's iconTint).

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::data::session;
use crate::i18n::t;
use crate::rt;
use crate::ui::{parts, widgets, window::Window};

/// A row with a title, optional subtitle and an icon in a health colour: `tint` is "accent", "ok",
/// "warning", "error", "idle" or "" (muted). Tappable when `on` is given; `chevron` adds the arrow.
pub fn tint_row(title: &str, subtitle: Option<&str>, icon: Option<&str>, tint: &str, chevron: bool, on: Option<impl Fn() + 'static>) -> adw::ActionRow {
    let r = widgets::row(title, subtitle, None);
    if let Some(i) = icon {
        let img = gtk::Image::from_icon_name(i);
        img.add_css_class("sys-icon");
        if !tint.is_empty() {
            img.add_css_class(tint);
        }
        r.add_prefix(&img);
    }
    if chevron {
        r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    }
    if let Some(on) = on {
        r.set_activatable(true);
        r.connect_activated(move |_| on());
    }
    r
}

/// One action in a bottom sheet: what it does and, when given, a line on what that means.
pub struct SheetAction {
    pub title: String,
    pub subtitle: Option<String>,
    pub destructive: bool,
    pub on: Box<dyn Fn()>,
}

impl SheetAction {
    pub fn new(title: &str, subtitle: Option<&str>, on: impl Fn() + 'static) -> Self {
        Self { title: title.to_string(), subtitle: subtitle.map(str::to_string), destructive: false, on: Box::new(on) }
    }
    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }
}

fn sheet_dialog(title: &str, subtitle: Option<&str>, body: &gtk::Box) -> adw::Dialog {
    let d = adw::Dialog::builder().title(title).content_width(440).build();
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 10);
    outer.set_margin_start(12);
    outer.set_margin_end(12);
    outer.set_margin_bottom(18);
    if let Some(s) = subtitle.filter(|s| !s.is_empty()) {
        outer.append(&gtk::Label::builder().label(s).wrap(true).xalign(0.0).margin_start(6).css_classes(["sys-sheet-sub"]).build());
    }
    outer.append(body);
    let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(620).child(&outer).build();
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    tv.set_content(Some(&sc));
    d.set_child(Some(&tv));
    d
}

/// A bottom sheet titled `title` with `actions`; picking one closes the sheet first.
pub fn sheet(win: &Window, title: &str, actions: Vec<SheetAction>) {
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&list);
    let d = sheet_dialog(title, None, &body);
    for a in actions {
        let r = widgets::row(&a.title, a.subtitle.as_deref(), None);
        if a.destructive {
            r.add_css_class("sys-destructive");
        }
        r.set_activatable(true);
        let (d, on) = (d.clone(), a.on);
        r.connect_activated(move |_| {
            d.close();
            on();
        });
        list.append(&r);
    }
    d.present(Some(win.widget()));
}

/// A labelled value in a detail sheet (SheetFact).
pub type Fact = (String, String);

/// A detail sheet: a title (and subtitle), facts as label over value, and optional `extra` below.
pub fn facts_sheet(win: &Window, title: &str, subtitle: Option<&str>, facts: Vec<Fact>, extra: Option<gtk::Widget>) {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    for (label, value) in facts {
        let r = adw::ActionRow::builder().title(glib::markup_escape_text(&label)).subtitle(glib::markup_escape_text(&value)).subtitle_selectable(true).css_classes(["property"]).build();
        r.set_subtitle_lines(0);
        list.append(&r);
    }
    body.append(&list);
    if let Some(e) = extra {
        body.append(&e);
    }
    sheet_dialog(title, subtitle, &body).present(Some(win.widget()));
}

type LoadFn<T> = Rc<dyn Fn() -> Pin<Box<dyn Future<Output = anyhow::Result<T>> + Send>>>;
type ShowFn<T> = Rc<dyn Fn(&Rc<Load<T>>, &gtk::Box, T)>;

/// A pushed screen that loads one value (LoadScreen). `show` fills the content box from it; the box is
/// emptied first, and the scroll position is kept when it's filled again.
pub struct Load<T: Send + 'static> {
    pub win: Window,
    /// Stays above the content while loading and after a failure (filters, for example).
    pub top: gtk::Box,
    stack: gtk::Stack,
    content: gtk::Box,
    icon: &'static str,
    failed_title: &'static str,
    load: RefCell<LoadFn<T>>,
    show: ShowFn<T>,
    busy: Cell<bool>,
    shown: Cell<bool>,
    generation: Cell<u64>,
}

impl<T: Send + 'static> Load<T> {
    /// Builds and pushes the screen. `poll_s` is how often it reads again while on screen.
    pub fn open<F, Fut, S>(win: &Window, title: &str, icon: &'static str, failed_title: &'static str, poll_s: u32, load: F, show: S) -> (Rc<Self>, adw::HeaderBar)
    where
        F: Fn() -> Fut + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
        S: Fn(&Rc<Load<T>>, &gtk::Box, T) + 'static,
    {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&parts::connection_banner(win));
        let top = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&top);
        let stack = gtk::Stack::builder().vexpand(true).transition_type(gtk::StackTransitionType::Crossfade).build();
        stack.add_named(&widgets::empty(icon, t("Loading…"), None), Some("loading"));
        let content = widgets::column();
        stack.add_named(&widgets::scroll(&content), Some("content"));
        root.append(&stack);
        let (page, header) = widgets::page(title, &root);
        let me = Rc::new(Self {
            win: win.clone(),
            top,
            stack,
            content,
            icon,
            failed_title,
            load: RefCell::new(Rc::new(move || Box::pin(load()))),
            show: Rc::new(show),
            busy: Cell::new(false),
            shown: Cell::new(false),
            generation: Cell::new(0),
        });
        let weak = Rc::downgrade(&me);
        header.pack_end(&widgets::icon_button("view-refresh-symbolic", t("Refresh"), move |b| {
            let Some(me) = weak.upgrade() else { return };
            if !session::access().connected {
                session::reconnect();
            }
            let b = b.clone();
            b.set_sensitive(false);
            rt::spawn_local(async move {
                me.reload().await;
                b.set_sensitive(true);
            });
        }));
        // Read while on screen; the page keeps the screen alive.
        {
            let keep = me.clone();
            let weak = Rc::downgrade(&me);
            parts::poll(&me.stack, poll_s, poll_s.max(300), move || {
                let weak = weak.clone();
                async move {
                    let Some(me) = weak.upgrade() else { return false };
                    if !session::access().connected {
                        return false;
                    }
                    me.reload().await
                }
            });
            unsafe { page.set_data("load", keep) };
        }
        {
            let weak = Rc::downgrade(&me);
            session::on_connected(&me.stack, move || {
                if let Some(me) = weak.upgrade() {
                    me.refresh();
                }
            });
        }
        {
            let weak = Rc::downgrade(&me);
            session::watch_active(&me.stack, move || {
                if let Some(me) = weak.upgrade() {
                    me.reset();
                }
            });
        }
        // Leaving the screen drops its rows (whose callbacks hold the screen), so nothing stays behind.
        {
            let weak = Rc::downgrade(&me);
            let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::new(RefCell::new(None));
            let (h2, nav, page2) = (handler.clone(), win.nav().clone(), page.clone());
            let id = win.nav().connect_popped(move |_, p| {
                if p != &page2 {
                    return;
                }
                if let Some(me) = weak.upgrade() {
                    me.generation.set(me.generation.get() + 1);
                    for b in [&me.content, &me.top] {
                        while let Some(c) = b.first_child() {
                            b.remove(&c);
                            crate::ui::release::removed(&c);
                        }
                    }
                }
                if let Some(id) = h2.borrow_mut().take() {
                    nav.disconnect(id);
                }
            });
            handler.replace(Some(id));
        }
        win.push(&page);
        (me, header)
    }

    /// Reads again; true when that worked. The content stays on screen while it loads.
    pub fn reload(self: &Rc<Self>) -> impl Future<Output = bool> + 'static {
        let fut = (self.load.borrow())();
        let generation = self.generation.get();
        let me = self.clone();
        async move {
            let r = rt::run(fut).await;
            if me.generation.get() != generation {
                return false;
            }
            match r {
                Ok(v) => {
                    let pos = crate::ui::system::scroll_value(&me.content);
                    while let Some(c) = me.content.first_child() {
                        me.content.remove(&c);
                        crate::ui::release::removed(&c);
                    }
                    (me.show.clone())(&me, &me.content, v);
                    me.stack.set_visible_child_name("content");
                    me.shown.set(true);
                    crate::ui::system::restore(&me.content, pos);
                    true
                }
                Err(e) => {
                    if !me.shown.get() {
                        if let Some(old) = me.stack.child_by_name("error") {
                            me.stack.remove(&old);
                        }
                        let weak = Rc::downgrade(&me);
                        let v = widgets::empty_with_button(me.icon, me.failed_title, Some(&crate::ui::util::humanize(&e)), t("Retry"), move || {
                            if let Some(m) = weak.upgrade() {
                                m.refresh();
                            }
                        });
                        me.stack.add_named(&v, Some("error"));
                        me.stack.set_visible_child_name("error");
                    }
                    false
                }
            }
        }
    }

    /// Reads again in the background.
    pub fn refresh(self: &Rc<Self>) {
        let f = self.reload();
        rt::spawn_local(async move {
            f.await;
        });
    }

    /// Starts over with a new `load` (a changed filter, for example).
    pub fn set_load<F, Fut>(self: &Rc<Self>, load: F)
    where
        F: Fn() -> Fut + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        self.load.replace(Rc::new(move || Box::pin(load())));
        self.reset();
    }

    /// Forgets what's shown and loads from scratch.
    pub fn reset(self: &Rc<Self>) {
        self.generation.set(self.generation.get() + 1);
        self.shown.set(false);
        self.stack.set_visible_child_name("loading");
        if session::access().connected {
            self.refresh();
        }
    }

    /// A change is being sent: buttons should wait.
    pub fn busy(&self) -> bool {
        self.busy.get()
    }

    /// Runs `action`, reads the screen again, then says `done` or why it didn't work.
    pub fn change(self: &Rc<Self>, done: String, action: impl Future<Output = anyhow::Result<()>> + Send + 'static) {
        if self.busy.get() {
            return;
        }
        self.busy.set(true);
        let me = self.clone();
        rt::spawn_local(async move {
            let r = rt::run(action).await;
            match r {
                Ok(()) => {
                    me.reload().await;
                    me.win.toast(&done);
                }
                Err(e) => me.win.toast(&crate::ui::util::humanize(&e)),
            }
            me.busy.set(false);
        });
    }
}

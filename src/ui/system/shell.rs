// SPDX-License-Identifier: GPL-3.0-only
//! The TrueNAS shell, full screen (ShellScreen.kt, ShellSession.kt). The Android app draws xterm.js in
//! a web view; here it's a native VTE terminal fed straight from the shell's WebSocket
//! ([crate::api::system::open_shell]): typing goes out as binary frames, the size is set with
//! core.resize_shell. An extra-keys bar has what a phone keyboard lacks (Esc, Tab, sticky Ctrl and
//! Alt, arrows, …), and the header has font size buttons. It needs the web shell privilege on the
//! TrueNAS user and is never offered in read-only mode. The page stays dark in light mode too.
//!
//! Builds without the `vte` feature (host checks) show a note instead of the terminal.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::api::{Connection, system, ws};
use crate::data::{lock, servers, session};
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::window::Window;

/// Typing is ignored while the app lock covers the app.
fn input_blocked() -> bool {
    lock::enabled() && !lock::is_open()
}

#[cfg(feature = "vte")]
type Term = vte4::Terminal;
#[cfg(not(feature = "vte"))]
type Term = gtk::Label;

struct Shell {
    win: Window,
    stack: gtk::Stack,
    message: gtk::Label,
    term: Term,
    out: RefCell<Option<ws::Sender>>,
    conn: RefCell<Option<Connection>>,
    shell_id: RefCell<String>,
    guards: RefCell<Vec<rt::TaskGuard>>,
    generation: Cell<u64>,
    connected: Cell<bool>,
    ctrl: gtk::ToggleButton,
    alt: gtk::ToggleButton,
    /// Paste goes through the terminal without Ctrl/Alt applied.
    #[cfg_attr(not(feature = "vte"), allow(dead_code))]
    pasting: Cell<bool>,
    font_size: Cell<i32>,
    last_size: Cell<(i64, i64)>,
}

pub fn open(win: &Window) {
    let server_name = session::active().map(|s| s.display_name()).unwrap_or_default();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.add_css_class("console-bg");
    let (page, header) = crate::ui::widgets::page(&f("Shell · {a0}", &[("a0", &server_name)]), &body);
    page.add_css_class("console-page");

    let term = make_terminal();
    let stack = gtk::Stack::builder().vexpand(true).hexpand(true).build();
    let spinner = adw::Spinner::builder().width_request(40).height_request(40).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
    stack.add_named(&spinner, Some("connecting"));
    stack.add_named(&term, Some("view"));
    let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).halign(gtk::Align::Center).valign(gtk::Align::Center).css_classes(["console-card"]).build();
    let message = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).max_width_chars(36).build();
    let reconnect = gtk::Button::builder().label(t("Connect again")).css_classes(["pill"]).halign(gtk::Align::Center).build();
    card.append(&message);
    card.append(&reconnect);
    stack.add_named(&card, Some("message"));
    body.append(&stack);

    let s = Rc::new(Shell {
        win: win.clone(),
        stack,
        message,
        term,
        out: RefCell::new(None),
        conn: RefCell::new(None),
        shell_id: RefCell::new(String::new()),
        guards: RefCell::new(vec![]),
        generation: Cell::new(0),
        connected: Cell::new(false),
        ctrl: gtk::ToggleButton::builder().label(t("Ctrl")).focusable(false).build(),
        alt: gtk::ToggleButton::builder().label(t("Alt")).focusable(false).build(),
        pasting: Cell::new(false),
        font_size: Cell::new(13),
        last_size: Cell::new((0, 0)),
    });
    body.append(&s.extra_keys());

    for (icon, tip, delta) in [("zoom-in-symbolic", t("Bigger text"), 1), ("zoom-out-symbolic", t("Smaller text"), -1)] {
        let weak = Rc::downgrade(&s);
        let b = gtk::Button::builder().icon_name(icon).tooltip_text(tip).css_classes(["flat"]).build();
        b.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.set_font(s.font_size.get() + delta);
            }
        });
        header.pack_end(&b);
    }
    {
        let weak = Rc::downgrade(&s);
        reconnect.connect_clicked(move |_| {
            if let Some(s) = weak.upgrade() {
                s.connect();
            }
        });
    }
    s.wire_input();

    // Closing the page ends the session. The page keeps the shell alive until then.
    {
        let keep: Rc<RefCell<Option<Rc<Shell>>>> = Rc::new(RefCell::new(Some(s.clone())));
        let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::new(RefCell::new(None));
        let (h2, nav, page2) = (handler.clone(), win.nav().clone(), page.clone());
        let id = win.nav().connect_popped(move |_, p| {
            if p == &page2 {
                if let Some(s) = keep.borrow_mut().take() {
                    s.close();
                }
                if let Some(id) = h2.borrow_mut().take() {
                    nav.disconnect(id);
                }
            }
        });
        handler.replace(Some(id));
    }
    // Read-only mode switched on while the shell is open: close it.
    {
        let weak = Rc::downgrade(&s);
        servers::watch(&s.stack, move || {
            if let Some(s) = weak.upgrade() {
                if session::read_only() && s.out.borrow().is_some() {
                    s.close();
                    s.fail(t("Read-only mode is on for this server, so TrueCtrl didn't send this change. Turn read-only mode off in Servers to make changes."));
                }
            }
        });
    }
    // The app locked while the shell is open: close the shell's own socket (the API connection is
    // closed by the lock), so nothing can be typed into it until it's unlocked and connected again.
    {
        let weak = Rc::downgrade(&s);
        session::watch_access(&s.stack, move || {
            if let Some(s) = weak.upgrade() {
                if session::locked() && s.out.borrow().is_some() {
                    s.close();
                    s.fail(t("The shell was closed."));
                }
            }
        });
    }
    // The terminal's size.
    {
        let weak = Rc::downgrade(&s);
        glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
            let Some(s) = weak.upgrade() else { return glib::ControlFlow::Break };
            if s.connected.get() {
                s.send_size(false);
            }
            glib::ControlFlow::Continue
        });
    }
    win.push(&page);
    s.connect();
}

#[cfg(feature = "vte")]
fn make_terminal() -> vte4::Terminal {
    use vte4::prelude::*;
    let term = vte4::Terminal::builder().hexpand(true).vexpand(true).focusable(true).build();
    term.set_scrollback_lines(5000);
    term.set_input_enabled(true);
    term.set_cursor_blink_mode(vte4::CursorBlinkMode::On);
    let rgba = |s: &str| gtk::gdk::RGBA::parse(s).unwrap_or(gtk::gdk::RGBA::BLACK);
    term.set_color_background(&rgba("#000000"));
    term.set_color_foreground(&rgba("#eceef2"));
    term.set_color_cursor(Some(&rgba("#A78BFA")));
    term.set_color_highlight(Some(&rgba("#3b2f5c")));
    term.set_font(Some(&gtk::pango::FontDescription::from_string("monospace 10")));
    term
}

#[cfg(not(feature = "vte"))]
fn make_terminal() -> gtk::Label {
    gtk::Label::builder().label("This build has no terminal (built without VTE).").wrap(true).build()
}

/// Ctrl and Alt from the extra-keys bar applied to a typed character.
fn apply_mods(data: &str, ctrl: bool, alt: bool) -> String {
    let mut out = data.to_string();
    if ctrl && data.chars().count() == 1 {
        let ch = data.chars().next().unwrap_or(' ');
        let up = ch.to_ascii_uppercase() as u32;
        if (64..=95).contains(&up) {
            out = char::from_u32(up - 64).map(String::from).unwrap_or(out);
        } else if ch == ' ' {
            out = "\u{0}".into();
        }
    }
    if alt {
        out = format!("\u{1b}{out}");
    }
    out
}

impl Shell {
    /// Typing goes as binary frames: TrueNAS writes them straight to the terminal. Never while locked.
    fn send_input(&self, data: &str) {
        if data.is_empty() || !self.connected.get() || input_blocked() {
            return;
        }
        let o = self.out.borrow().clone();
        if let Some(o) = &o {
            o.binary(data.as_bytes().to_vec());
        }
    }

    /// Typed text with the sticky modifiers applied to its first character.
    fn type_text(&self, text: &str) {
        let (ctrl, alt) = (self.ctrl.is_active(), self.alt.is_active());
        if !(ctrl || alt) {
            self.send_input(text);
            return;
        }
        let mut chars = text.chars();
        let first: String = chars.next().map(String::from).unwrap_or_default();
        self.send_input(&apply_mods(&first, ctrl, alt));
        self.send_input(chars.as_str());
        for b in [&self.ctrl, &self.alt] {
            if b.is_active() {
                b.set_active(false);
            }
        }
    }

    fn send_size(&self, force: bool) {
        #[cfg(feature = "vte")]
        {
            use vte4::prelude::*;
            let size = (self.term.column_count(), self.term.row_count());
            if size.0 > 0 && size.1 > 0 && (force || size != self.last_size.get()) {
                self.last_size.set(size);
                let (Some(c), id) = (self.conn.borrow().clone(), self.shell_id.borrow().clone()) else { return };
                rt::rt().spawn(async move { system::resize_shell(&c, &id, size.0, size.1).await });
            }
        }
        let _ = force;
    }

    fn set_font(&self, size: i32) {
        let size = size.clamp(8, 28);
        self.font_size.set(size);
        #[cfg(feature = "vte")]
        {
            use vte4::prelude::*;
            // The Android sizes are pixels; Pango takes points.
            self.term.set_font(Some(&gtk::pango::FontDescription::from_string(&format!("monospace {}", (size as f64 * 0.75).round()))));
        }
    }

    fn fail(&self, text: &str) {
        self.connected.set(false);
        self.message.set_label(text);
        self.stack.set_visible_child_name("message");
    }

    fn close(&self) {
        self.generation.set(self.generation.get() + 1);
        self.connected.set(false);
        if let Some(o) = self.out.borrow_mut().take() {
            o.close();
        }
        // Give the writer a moment to send the close frame before the tasks stop.
        let guards: Vec<rt::TaskGuard> = self.guards.borrow_mut().drain(..).collect();
        glib::timeout_add_local_once(std::time::Duration::from_millis(500), move || drop(guards));
    }

    fn connect(self: &Rc<Self>) {
        self.close();
        let generation = self.generation.get();
        self.stack.set_visible_child_name("connecting");
        if session::read_only() {
            self.fail(t("Read-only mode is on for this server, so TrueCtrl didn't send this change. Turn read-only mode off in Servers to make changes."));
            return;
        }
        let c = match session::require() {
            Ok(c) => c,
            Err(e) => {
                self.fail(&crate::ui::util::humanize(&e));
                return;
            }
        };
        self.conn.replace(Some(c.clone()));
        let me = self.clone();
        rt::spawn_local(async move {
            let r = rt::run(async move { system::open_shell(&c).await }).await;
            if me.generation.get() != generation {
                // Closed (Connect again, leaving the screen) while it was opening: don't keep a shell nothing shows.
                if let Ok((_, s, _)) = r {
                    s.close();
                }
                return;
            }
            match r {
                Err(e) => me.fail(&crate::ui::util::humanize(&anyhow::Error::new(e))),
                Ok((reader, sender, id)) => me.start(reader, sender, id, generation),
            }
        });
    }

    fn start(self: &Rc<Self>, mut reader: ws::Reader, sender: ws::Sender, id: String, generation: u64) {
        self.out.replace(Some(sender.clone()));
        self.shell_id.replace(id);
        let (in_tx, in_rx) = async_channel::unbounded::<Option<Vec<u8>>>();
        let h = rt::rt().spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(25));
            tick.tick().await;
            loop {
                tokio::select! {
                    m = reader.next() => {
                        let m = match m {
                            ws::Message::Binary(b) => Some(b),
                            ws::Message::Text(s) => Some(s.into_bytes()),
                            ws::Message::Pong => continue,
                            ws::Message::Close => None,
                        };
                        let end = m.is_none();
                        if in_tx.send(m).await.is_err() || end {
                            break;
                        }
                    }
                    _ = tick.tick() => if !sender.ping() { break },
                }
            }
        });
        self.guards.borrow_mut().push(rt::TaskGuard::from_handle(h));
        self.connected.set(true);
        self.reset_terminal();
        self.stack.set_visible_child_name("view");
        self.last_size.set((0, 0));
        self.send_size(true);
        // Terminals are for typing: bring the keyboard up as soon as one is connected.
        self.term.grab_focus();
        let me = self.clone();
        rt::spawn_local(async move {
            while let Ok(m) = in_rx.recv().await {
                if me.generation.get() != generation {
                    return;
                }
                let Some(bytes) = m else { break };
                me.feed(&bytes);
            }
            if me.generation.get() == generation {
                me.close();
                me.fail(t("The shell was closed."));
            }
        });
    }

    fn feed(&self, bytes: &[u8]) {
        #[cfg(feature = "vte")]
        {
            use vte4::prelude::*;
            self.term.feed(bytes);
        }
        let _ = bytes;
    }

    fn reset_terminal(&self) {
        #[cfg(feature = "vte")]
        {
            use vte4::prelude::*;
            self.term.reset(true, true);
        }
    }

    /// The phone keyboard and hardware keys.
    fn wire_input(self: &Rc<Self>) {
        #[cfg(feature = "vte")]
        {
            use vte4::prelude::*;
            let weak = Rc::downgrade(self);
            self.term.connect_commit(move |_, text, _| {
                let Some(s) = weak.upgrade() else { return };
                if s.pasting.get() {
                    s.send_input(text);
                } else {
                    s.type_text(text);
                }
            });
        }
    }

    fn paste(self: &Rc<Self>) {
        let w = self.win.clone();
        let weak = Rc::downgrade(self);
        self.win.widget().clipboard().read_text_async(gtk::gio::Cancellable::NONE, move |r| {
            let text = r.ok().flatten().map(|s| s.to_string()).unwrap_or_default();
            if text.is_empty() {
                w.toast(t("Nothing to paste"));
                return;
            }
            let Some(s) = weak.upgrade() else { return };
            #[cfg(feature = "vte")]
            {
                use vte4::prelude::*;
                // VTE adds bracketed paste when the shell asked for it; the text comes back through commit.
                s.pasting.set(true);
                s.term.paste_text(&text);
                s.pasting.set(false);
            }
            #[cfg(not(feature = "vte"))]
            s.send_input(&text.replace("\r\n", "\r").replace('\n', "\r"));
        });
    }

    /// Keys a phone keyboard doesn't have. Ctrl and Alt stay pressed until the next key.
    fn extra_keys(self: &Rc<Self>) -> gtk::ScrolledWindow {
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        bar.add_css_class("extra-keys");
        let keyboard = gtk::Button::builder().icon_name("input-keyboard-symbolic").tooltip_text(t("Keyboard")).focusable(false).build();
        {
            let weak = Rc::downgrade(self);
            keyboard.connect_clicked(move |_| {
                let Some(s) = weak.upgrade() else { return };
                if s.term.has_focus() {
                    gtk::prelude::GtkWindowExt::set_focus(s.win.widget(), None::<&gtk::Widget>);
                } else {
                    s.term.grab_focus();
                }
            });
        }
        bar.append(&keyboard);
        let key = |label: &str, seq: &'static str| {
            let b = gtk::Button::builder().label(label).focusable(false).build();
            let weak = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.type_text(seq);
                }
            });
            b
        };
        bar.append(&key(t("Esc"), "\u{1b}"));
        bar.append(&key(t("Tab"), "\t"));
        bar.append(&self.ctrl);
        bar.append(&self.alt);
        for (l, seq) in [("←", "\u{1b}[D"), ("↑", "\u{1b}[A"), ("↓", "\u{1b}[B"), ("→", "\u{1b}[C"), ("/", "/"), ("-", "-"), ("|", "|"), ("~", "~")] {
            bar.append(&key(l, seq));
        }
        for (l, seq) in [(t("Home"), "\u{1b}[H"), (t("End"), "\u{1b}[F"), (t("PgUp"), "\u{1b}[5~"), (t("PgDn"), "\u{1b}[6~"), (t("Del"), "\u{1b}[3~")] {
            bar.append(&key(l, seq));
        }
        let paste = gtk::Button::builder().icon_name("edit-paste-symbolic").tooltip_text(t("Paste")).focusable(false).build();
        {
            let weak = Rc::downgrade(self);
            paste.connect_clicked(move |_| {
                if let Some(s) = weak.upgrade() {
                    s.paste();
                }
            });
        }
        bar.append(&paste);
        gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).child(&bar).build()
    }
}

#[cfg(test)]
mod tests {
    use super::apply_mods;

    #[test]
    fn mods() {
        assert_eq!(apply_mods("c", true, false), "\u{3}");
        assert_eq!(apply_mods(" ", true, false), "\u{0}");
        assert_eq!(apply_mods("x", false, true), "\u{1b}x");
        assert_eq!(apply_mods("ab", true, false), "ab");
    }
}

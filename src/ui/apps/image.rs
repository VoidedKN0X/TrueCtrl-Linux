// SPDX-License-Identifier: GPL-3.0-only
//! An image from the internet (RemoteImage.kt): a spinner while it loads, a fallback icon when it
//! can't be shown. Only used after the user asked for images. Images shown before stay in memory
//! (at most 8 MiB of pixels, the least recently used dropped first; nothing is written to disk).

use std::cell::RefCell;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::api::apps::catalog;
use crate::rt;

const CACHE_BYTES: usize = 8 * 1024 * 1024;

thread_local! {
    /// Most recently used last.
    static CACHE: RefCell<Vec<(String, gdk::Texture, usize)>> = const { RefCell::new(Vec::new()) };
}

fn cached(url: &str) -> Option<gdk::Texture> {
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let i = c.iter().position(|(u, _, _)| u == url)?;
        let item = c.remove(i);
        let t = item.1.clone();
        c.push(item);
        Some(t)
    })
}

fn remember(url: &str, t: &gdk::Texture) {
    let size = (t.width().max(0) as usize) * (t.height().max(0) as usize) * 4;
    // Big pictures (full-size screenshots) are shown but not kept.
    if size > CACHE_BYTES / 4 {
        return;
    }
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        c.retain(|(u, _, _)| u != url);
        c.push((url.to_string(), t.clone(), size));
        while c.iter().map(|x| x.2).sum::<usize>() > CACHE_BYTES && !c.is_empty() {
            c.remove(0);
        }
    });
}

/// The picture in these bytes, or None for one that could keep the phone busy without end: far too large, damaged JPEG XL, and drawings
/// (SVG) that aren't simple. Not on the main thread: a drawing takes a moment.
fn decoded(b: Vec<u8>) -> Option<gdk::Texture> {
    if !crate::picsize::sent_opens(&b) && !crate::plain_svg::plain(&b) {
        return None;
    }
    // (Large ones one after another.)
    let _turn = crate::picsize::turn_for(&b);
    gdk::Texture::from_bytes(&glib::Bytes::from_owned(b)).ok()
}

/// The image at `url` (https only) in a `width`×`height` box; `cover` crops it to fill the box.
pub fn remote_image(url: &str, width: i32, height: i32, cover: bool, fallback_icon: &str, alt: Option<&str>) -> gtk::Widget {
    let stack = gtk::Stack::builder().width_request(width).height_request(height).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
    stack.set_overflow(gtk::Overflow::Hidden);
    let spinner = adw::Spinner::new();
    spinner.set_size_request(24, 24);
    spinner.set_halign(gtk::Align::Center);
    spinner.set_valign(gtk::Align::Center);
    let loading = gtk::Box::builder().css_classes(["remote-image-loading"]).build();
    spinner.set_hexpand(true);
    loading.append(&spinner);
    stack.add_named(&loading, Some("loading"));
    let fallback = gtk::Image::from_icon_name(fallback_icon);
    fallback.add_css_class("dim-label");
    stack.add_named(&fallback, Some("failed"));
    let show = {
        let (stack, alt) = (stack.clone(), alt.map(str::to_string));
        move |t: &gdk::Texture| {
            let pic = gtk::Picture::for_paintable(t);
            pic.set_content_fit(if cover { gtk::ContentFit::Cover } else { gtk::ContentFit::Contain });
            pic.set_can_shrink(true);
            if let Some(a) = &alt {
                pic.set_alternative_text(Some(a));
            }
            stack.add_named(&pic, Some("image"));
            stack.set_visible_child_name("image");
        }
    };
    if let Some(t) = cached(url) {
        show(&t);
        return stack.upcast();
    }
    if !url.to_lowercase().starts_with("https://") {
        stack.set_visible_child_name("failed");
        return stack.upcast();
    }
    stack.set_visible_child_name("loading");
    let (u, weak) = (url.to_string(), stack.downgrade());
    rt::spawn_local(async move {
        let u2 = u.clone();
        let bytes = rt::run(async move { catalog::download_image(&u2).await }).await;
        let Some(stack) = weak.upgrade() else { return };
        let tex = match bytes {
            Some(b) => gio::spawn_blocking(move || decoded(b)).await.ok().flatten(),
            None => None,
        };
        match tex {
            Some(t) => {
                remember(&u, &t);
                show(&t);
            }
            None => stack.set_visible_child_name("failed"),
        }
    });
    stack.upcast()
}

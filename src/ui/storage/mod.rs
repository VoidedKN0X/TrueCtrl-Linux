// SPDX-License-Identifier: GPL-3.0-only
//! Storage (placeholder until the screens are ported).

use crate::ui::window::Window;

/// The Storage tab's content, under its header.
pub fn tab(_win: &Window, _header: &adw::HeaderBar) -> gtk::Widget {
    crate::ui::widgets::empty("view-grid-symbolic", "Storage", None).into()
}

/// Opens one of this area's screens from a target like "pool/1"; false when it isn't one of them.
pub fn open_target(_win: &Window, _parts: &[&str]) -> bool {
    false
}

/// The pool page (PoolScreen.kt).
pub fn open_pool(_win: &Window, _id: i64) {}

/// The disk page (DiskScreen.kt).
pub fn open_disk(_win: &Window, _name: &str) {}

/// The dataset page (DatasetScreen.kt), by dataset id ("tank/media").
pub fn open_dataset(_win: &Window, _id: &str) {}

// SPDX-License-Identifier: GPL-3.0-only
//! Protection (placeholder until the screens are ported).

use crate::ui::window::Window;

/// The Protection tab's content, under its header.
pub fn tab(_win: &Window, _header: &adw::HeaderBar) -> gtk::Widget {
    crate::ui::widgets::empty("view-grid-symbolic", "Protection", None).into()
}

/// Opens one of this area's screens from a target like "pool/1"; false when it isn't one of them.
pub fn open_target(_win: &Window, _parts: &[&str]) -> bool {
    false
}

/// Snapshots of `dataset`, or a dataset picker when None (SnapshotsScreen.kt).
pub fn open_snapshots(_win: &Window, _dataset: Option<&str>) {}

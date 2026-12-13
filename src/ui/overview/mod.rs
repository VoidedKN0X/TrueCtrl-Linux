// SPDX-License-Identifier: GPL-3.0-only
//! Overview (placeholder until the screens are ported).

use crate::ui::window::Window;

/// The Overview tab's content, under its header.
pub fn tab(_win: &Window, _header: &adw::HeaderBar) -> gtk::Widget {
    crate::ui::widgets::empty("view-grid-symbolic", "Overview", None).into()
}

/// Opens one of this area's screens from a target like "pool/1"; false when it isn't one of them.
pub fn open_target(_win: &Window, _parts: &[&str]) -> bool {
    false
}

/// The alerts screen (AlertsScreen.kt).
pub fn open_alerts(_win: &Window) {}

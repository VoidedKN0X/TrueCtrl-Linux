// SPDX-License-Identifier: GPL-3.0-only
//! Sharing (placeholder until the screens are ported).

use crate::ui::window::Window;

/// The Sharing tab's content, under its header.
pub fn tab(_win: &Window, _header: &adw::HeaderBar) -> gtk::Widget {
    crate::ui::widgets::empty("view-grid-symbolic", "Sharing", None).into()
}

/// Opens one of this area's screens from a target like "pool/1"; false when it isn't one of them.
pub fn open_target(_win: &Window, _parts: &[&str]) -> bool {
    false
}

/// Creates (`id` None) or edits an SMB or NFS share; `kind` is "SMB" or "NFS" (ShareEditScreen.kt).
pub fn open_share_edit(_win: &Window, _kind: &str, _id: Option<i64>) {}

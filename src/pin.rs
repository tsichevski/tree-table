//! Runtime guard that locks the primary column permanently to index `0`.
//!
//! # Why a Runtime Guard Is Necessary in GTK 4
//!
//! `gtk::ColumnView` exposes only a view-wide `reorderable` boolean—there is no
//! per-column `locked` or `pinned` property. When `reorderable` is `true`, a
//! user can drag column `0` to the right or drop another header to the left of
//! column `0`. Code elsewhere could also call `view.remove_column(&col)` or
//! `col.set_visible(false)`.
//!
//! [`PinnedColumn`] enforces three invariants:
//!
//! 1. **Position invariant (`items-changed` on `view.columns()`)**: Whenever the
//!    column list changes and slot `0` is no longer `pinned`, we schedule
//!    `view.insert_column(0, &pinned)` on the GLib main loop via
//!    [`glib::idle_add_local_once`]. Deferring to idle lets GTK finish its
//!    internal drag-and-drop teardown before we mutate the column list again.
//! 2. **Re-entrancy guard (`Rc<Cell<bool>>`)**: Calling `insert_column` itself
//!    emits `items-changed`. The `fixing` flag prevents recursive scheduling
//!    while a repair callback is already queued.
//! 3. **Visibility lock (`notify::visible`)**: Any call to `set_visible(false)`
//!    on the pinned column immediately restores `visible` back to `true`.
//!
//! # Weak References & Memory Safety
//!
//! Signal closures attached to GTK objects live as long as those objects. Using
//! `view.downgrade()` and `column.downgrade()` prevents reference cycles so
//! dropping the window frees both the `ColumnView` and its columns cleanly.
//!
//! # Rust 2024 Syntax Note
//!
//! `let ... && let ...` chains are supported in `if` and `while` conditions,
//! not directly inside `let ... else`. Upgrading both weak handles via tuple
//! destructuring (`let (Some(view), Some(pinned)) = (...) else`) keeps the
//! early return concise and readable.

use std::cell::Cell;
use std::rc::Rc;

use gtk::{glib, prelude::*};

/// Handle representing the fixed primary column at index `0`.
pub struct PinnedColumn {
    id: String,
    column: gtk::ColumnViewColumn,
}

impl PinnedColumn {
    /// Installs position, removal, and visibility guards on `column` inside
    /// `view`, returning a [`PinnedColumn`] handle for layout checks.
    pub fn install(
        view: &gtk::ColumnView,
        id: impl Into<String>,
        column: gtk::ColumnViewColumn,
    ) -> Self {
        column.set_visible(true);

        let columns = view.columns();
        let fixing = Rc::new(Cell::new(false));
        let view_weak = view.downgrade();
        let col_weak = column.downgrade();
        let fixing_cb = Rc::clone(&fixing);

        columns.connect_items_changed(move |list, _, _, _| {
            if fixing_cb.get() {
                return;
            }
            let (Some(view), Some(pinned)) = (view_weak.upgrade(), col_weak.upgrade()) else {
                return;
            };

            let at_zero = list
                .item(0)
                .and_downcast::<gtk::ColumnViewColumn>()
                .is_some_and(|first| first == pinned);

            if at_zero {
                return;
            }

            fixing_cb.set(true);
            let fixing_idle = Rc::clone(&fixing_cb);
            glib::idle_add_local_once(move || {
                view.insert_column(0, &pinned);
                fixing_idle.set(false);
            });
        });

        column.connect_notify_local(Some("visible"), |col, _| {
            if !col.is_visible() {
                col.set_visible(true);
            }
        });

        Self {
            id: id.into(),
            column,
        }
    }

    /// Returns the stable column ID of the pinned primary column.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Returns the pinned `gtk::ColumnViewColumn` widget handle.
    pub fn column(&self) -> &gtk::ColumnViewColumn {
        &self.column
    }

    /// Returns `true` when `id` matches the pinned primary column.
    pub fn is_pinned_id(&self, id: &str) -> bool {
        self.id == id
    }

    /// Clamps any target slot requested for a secondary column to `>= 1` so it
    /// can never claim slot `0`.
    pub fn clamp_target_index(&self, target: u32) -> u32 {
        target.max(1)
    }
}

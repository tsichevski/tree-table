//! Index-`0` lock used in `TableMode::Tree` and `TableMode::LazyTree` to keep the tree column fixed.
//!
//! `gtk::ColumnView` exposes only a view-wide `reorderable` property and no
//! per-column lock flag. [`PinnedColumn`] enforces three invariants:
//!
//! 1. **Order & removal guard**: Listens to `items-changed` on `view.columns()`.
//!    If the pinned column is no longer at position `0` (whether dragged right,
//!    displaced by another column dropped before it, or removed), an idle
//!    callback (`glib::idle_add_local_once`) moves it back to index `0` after
//!    GTK finishes its internal drag teardown. An `Rc<Cell<bool>>` flag stops
//!    our own `insert_column(0, ...)` from re-triggering the handler.
//! 2. **Visibility lock**: Listens to `notify::visible` on the pinned column
//!    and immediately resets `visible` back to `true` if cleared.
//! 3. **Index clamping**: [`PinnedColumn::clamp_target_index`] clamps target
//!    positions for secondary columns to `>= 1`.
//!
//! Both signal closures capture weak references (`downgrade()`), avoiding
//! reference cycles between the column view, column object, and closures.

use std::cell::Cell;
use std::rc::Rc;

use gtk::{glib, prelude::*};

use crate::spec::ColumnId;

/// Handle keeping the primary tree column visible and fixed at slot `0`.
#[derive(Clone, Debug)]
pub struct PinnedColumn<Id: ColumnId = String> {
    id: Id,
    column: gtk::ColumnViewColumn,
}

impl<Id: ColumnId> PinnedColumn<Id> {
    /// Installs `items-changed` and `notify::visible` guards locking `column`
    /// at slot `0` of `view`.
    pub fn install(view: &gtk::ColumnView, id: Id, column: &gtk::ColumnViewColumn) -> Self {
        let columns = view.columns();
        let fixing = Rc::new(Cell::new(false));

        let view_weak = view.downgrade();
        let col_weak = column.downgrade();
        let fixing_for_signal = Rc::clone(&fixing);

        columns.connect_items_changed(move |list, _, _, _| {
            if fixing_for_signal.get() {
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

            fixing_for_signal.set(true);
            let fixing_for_idle = Rc::clone(&fixing_for_signal);
            glib::idle_add_local_once(move || {
                view.insert_column(0, &pinned);
                fixing_for_idle.set(false);
            });
        });

        column.connect_notify_local(Some("visible"), |col, _| {
            if !col.is_visible() {
                col.set_visible(true);
            }
        });

        Self {
            id,
            column: column.clone(),
        }
    }

    /// Returns the caller-assigned identifier of the pinned column.
    pub fn id(&self) -> &Id {
        &self.id
    }

    /// Returns the pinned `gtk::ColumnViewColumn`.
    pub fn column(&self) -> &gtk::ColumnViewColumn {
        &self.column
    }

    /// Clamps programmatic target positions for secondary columns to `>= 1`.
    pub fn clamp_target_index(target: usize) -> usize {
        target.max(1)
    }
}

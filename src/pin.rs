use std::cell::Cell;
use std::rc::Rc;

use gtk::{glib, prelude::*};

pub struct PinnedColumn {
    id: String,
    column: gtk::ColumnViewColumn,
}

impl PinnedColumn {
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
            let Some(view) = view_weak.upgrade()
                && let Some(pinned) = col_weak.upgrade()
            else {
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

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn column(&self) -> &gtk::ColumnViewColumn {
        &self.column
    }

    pub fn is_pinned_id(&self, id: &str) -> bool {
        self.id == id
    }

    pub fn clamp_target_index(&self, target: u32) -> u32 {
        target.max(1)
    }
}

//! List-model, sorter, and selection pipeline wiring for `gtk::ColumnView`.
//!
//! # Why `extract_row` Exists
//!
//! In [`TableMode::Flat`], rows flowing out of `gtk::SortListModel` are
//! already instances of the caller's GObject type `T`. In [`TableMode::Tree`],
//! `gtk::TreeListModel` (with `passthrough = false`) wraps every visible item
//! in a `gtk::TreeListRow` so GTK can track depth, expansion state, and child
//! models. [`extract_row`] and [`extract_item`] hide that difference so cell
//! binders and selection helpers always work with `T`.
//!
//! # Unified `gtk::SelectionModel`
//!
//! Both `gtk::SingleSelection` and `gtk::MultiSelection` implement the
//! `gtk::SelectionModel` interface (which extends `gio::ListModel`). Returning
//! the upcast [`gtk::SelectionModel`] lets [`crate::TreeTable`] expose a single
//! `selection-changed` signal and bitset-based row lookup regardless of mode.

use gtk::{gio, glib, prelude::*};

use crate::spec::{SelectionMode, TableMode};

/// Extracts an optional `gtk::TreeListRow` wrapper alongside the underlying
/// domain object `T` from a row item exposed by the view model.
pub fn extract_row<T: glib::object::IsA<glib::Object>>(
    obj: &glib::Object,
) -> (Option<gtk::TreeListRow>, Option<T>) {
    if let Some(row) = obj.downcast_ref::<gtk::TreeListRow>() {
        let inner = row.item().and_downcast::<T>();
        (Some(row.clone()), inner)
    } else {
        (None, obj.clone().downcast::<T>().ok())
    }
}

/// Unwraps the domain object `T` from either a `gtk::TreeListRow` or a direct
/// `T` item.
pub fn extract_item<T: glib::object::IsA<glib::Object>>(obj: &glib::Object) -> Option<T> {
    extract_row::<T>(obj).1
}

/// Wires `root` through optional tree expansion, sorting, and selection layers
/// and attaches the resulting [`gtk::SelectionModel`] to `view`.
///
/// Call this *after* appending all columns and sorters to `view` so
/// `view.sorter()` already aggregates every column's sorter.
pub fn bind_model<T: glib::object::IsA<glib::Object>>(
    view: &gtk::ColumnView,
    root: gio::ListStore,
    mode: TableMode<T>,
    selection_mode: SelectionMode,
) -> gtk::SelectionModel {
    let sort_model = match mode {
        TableMode::Flat => gtk::SortListModel::new(Some(root), view.sorter()),
        TableMode::Tree { children } => {
            let tree_model = gtk::TreeListModel::new(root, false, false, move |obj| {
                obj.downcast_ref::<T>().and_then(|node| children(node))
            });
            let row_sorter = gtk::TreeListRowSorter::new(view.sorter());
            gtk::SortListModel::new(Some(tree_model), Some(row_sorter))
        }
    };

    let selection: gtk::SelectionModel = match selection_mode {
        SelectionMode::Single => gtk::SingleSelection::new(Some(sort_model)).upcast(),
        SelectionMode::Multi => gtk::MultiSelection::new(Some(sort_model)).upcast(),
    };

    view.set_model(Some(&selection));
    selection
}

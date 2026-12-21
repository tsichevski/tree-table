use gtk::{gio, glib, prelude::*};

use crate::spec::TableMode;

pub fn extract_row<T: IsA<glib::Object>>(obj: &glib::Object) -> (Option<gtk::TreeListRow>, Option<T>) {
    if let Some(row) = obj.downcast_ref::<gtk::TreeListRow>() {
        let item = row.item().and_downcast::<T>();
        (Some(row.clone()), item)
    } else {
        (None, obj.clone().downcast::<T>().ok())
    }
}

pub fn extract_item<T: IsA<glib::Object>>(obj: &glib::Object) -> Option<T> {
    extract_row::<T>(obj).1
}

pub fn bind_model<T: IsA<glib::Object>>(
    view: &gtk::ColumnView,
    root: gio::ListStore,
    mode: TableMode<T>,
) -> gtk::SingleSelection {
    let sort_model = match mode {
        TableMode::Flat => gtk::SortListModel::new(Some(root), view.sorter()),
        TableMode::Tree { children } => {
            let tree_model = gtk::TreeListModel::new(root, false, false, move |obj| {
                obj.downcast_ref::<T>().and_then(|item| children(item))
            });
            let row_sorter = gtk::TreeListRowSorter::new(view.sorter());
            gtk::SortListModel::new(Some(tree_model), Some(row_sorter))
        }
    };

    let selection = gtk::SingleSelection::new(Some(sort_model));
    view.set_model(Some(&selection));
    selection
}

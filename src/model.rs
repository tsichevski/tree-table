//! List-model, sorter, filter, and selection pipeline wiring for `gtk::ColumnView`.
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
//!
//! # Search Filtering Pipeline
//!
//! The model chain inserts a `gtk::CustomFilter` + `gtk::FilterListModel`
//! before sorting (`root -> filter -> [tree] -> sort -> selection`). In tree
//! mode the same `subtree_matches` predicate also wraps every lazily created
//! child model, keeping ancestors whose descendants match while hiding branches
//! with no matches.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gtk::{gio, glib, prelude::*};

// Re-exported for `crate::widget` (kept as the historical import path).
pub(crate) use crate::search::{CellRefreshFn, ChildrenCallback, SearchExtractor, SearchState};
use crate::spec::{SelectionMode, TableMode};
use crate::virtual_model::VirtualListModel;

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

/// Row -> backing store pairs for branches (recorded per branch).
type BranchStores = Rc<RefCell<Vec<(glib::WeakRef<gtk::TreeListRow>, gio::ListStore)>>>;

/// Internal callback/state bundle for [`TableMode::LazyTree`].
///
/// `has_children` decides (in O(1)) whether a branch row is expandable;
/// `load_children` materializes the children of an expanded branch. The
/// backing `gio::ListStore` created for every branch is recorded in
/// `loaded_stores` as a weak reference for the search traversal of
/// already-loaded branches; collapsed branches' stores are dropped by the
/// tree model's own refcount cascade. `branch_stores` pairs rows with their
/// backing stores once rows exist; it stays empty (the lifecycle resolves
/// stores through `gtk::TreeListRow::children()` instead).
pub(crate) struct LazyTreeHooks<T: glib::object::IsA<glib::Object>> {
    pub has_children: Rc<crate::spec::HasChildrenFn<T>>,
    /// Cloned for the `TreeTable` expansion lifecycle; the struct field
    /// itself is never read back.
    #[allow(dead_code)]
    pub load_children: Rc<crate::spec::ChildrenFn<T>>,
    /// Reserved for pairing rows with their backing stores.
    #[allow(dead_code)]
    pub branch_stores: BranchStores,
    /// Item pointer address -> backing store for every branch created so far.
    ///
    /// Weak references: a collapsed branch's store is disposed by the tree
    /// model's own refcount cascade, which is what actually drops the child
    /// `GObject`s. A live branch is always reachable through its row, so an
    /// `upgrade()` succeeds exactly while the branch is loaded; if the
    /// item's memory address is reused later, the stale weak entry simply
    /// fails to upgrade instead of aliasing a live store.
    pub loaded_stores: Rc<RefCell<HashMap<usize, glib::WeakRef<gio::ListStore>>>>,
}

/// Builds the selection model for `model`.
///
/// `GtkSingleSelection` seeds itself with row 0 by default and refuses to
/// clear the selection unless `autoselect` is off and `can_unselect` is on.
/// Both are required so programmatic selection (memento restore, row-ID
/// helpers, empty mementos) is authoritative instead of the widget's default.
pub(crate) fn make_selection_model(
    model: gio::ListModel,
    selection_mode: SelectionMode,
) -> gtk::SelectionModel {
    match selection_mode {
        SelectionMode::Single => {
            let selection = gtk::SingleSelection::new(None::<gio::ListModel>);
            selection.set_autoselect(false);
            selection.set_can_unselect(true);
            selection.set_model(Some(&model));
            selection.upcast()
        }
        SelectionMode::Multi => gtk::MultiSelection::new(Some(model)).upcast(),
    }
}

/// Internal model pipeline constructor used by [`crate::TreeTable`] with a
/// shared search state.
pub(crate) fn bind_model_with_search(
    view: &gtk::ColumnView,
    root: gio::ListStore,
    children: Option<ChildrenCallback>,
    selection_mode: SelectionMode,
    state: Rc<SearchState>,
) -> gtk::SelectionModel {
    let is_tree = children.is_some();
    state.attach_root(&root);

    let root_filter = gtk::CustomFilter::new({
        let state = Rc::clone(&state);
        move |obj| state.filter_accepts(obj, is_tree)
    });
    state.register_filter(&root_filter);
    let filtered_root = gtk::FilterListModel::new(Some(root), Some(root_filter.clone()));

    let sort_model = if let Some(children) = children {
        let filter_state = Rc::clone(&state);
        let tree_model = gtk::TreeListModel::new(filtered_root, false, false, move |obj| {
            let child_model = children(obj)?;
            filter_state.watch_model(&child_model);
            let child_filter = gtk::CustomFilter::new({
                let state = Rc::clone(&filter_state);
                move |child_obj| state.filter_accepts(child_obj, true)
            });
            filter_state.register_filter(&child_filter);
            Some(gtk::FilterListModel::new(Some(child_model), Some(child_filter.clone())).upcast())
        });
        let row_sorter = gtk::TreeListRowSorter::new(view.sorter());
        gtk::SortListModel::new(Some(tree_model), Some(row_sorter))
    } else {
        gtk::SortListModel::new(Some(filtered_root), view.sorter())
    };

    let selection = make_selection_model(sort_model.upcast(), selection_mode);

    view.set_model(Some(&selection));
    selection
}

/// Wires `root` through the lazy tree pipeline: each branch gets an empty
/// backing `gio::ListStore` at creation time (recording it in
/// [`LazyTreeHooks::loaded_stores`]), child models are wrapped in a search
/// filter, and the whole pipeline is sorted and selected. Loading the actual
/// child items is deferred to the `TreeTable` expansion lifecycle (Stage 4).
///
/// Used for [`TableMode::LazyTree`]. `state` must already carry the search
/// children callback for traversing unexpanded branches.
pub(crate) fn bind_lazy_tree_with_search<T: glib::object::IsA<glib::Object>>(
    view: &gtk::ColumnView,
    root: gio::ListStore,
    hooks: LazyTreeHooks<T>,
    selection_mode: SelectionMode,
    state: Rc<SearchState>,
) -> gtk::SelectionModel {
    let LazyTreeHooks {
        has_children,
        loaded_stores,
        ..
    } = hooks;
    state.attach_root(&root);

    let root_filter = gtk::CustomFilter::new({
        let state = Rc::clone(&state);
        move |obj| state.filter_accepts(obj, true)
    });
    state.register_filter(&root_filter);
    let filtered_root = gtk::FilterListModel::new(Some(root), Some(root_filter.clone()));

    let tree_model = gtk::TreeListModel::new(filtered_root, false, false, {
        let has_children = Rc::clone(&has_children);
        let loaded_stores = Rc::clone(&loaded_stores);
        let filter_state = Rc::clone(&state);
        move |obj| {
            let item = obj.clone().downcast::<T>().ok()?;
            if !(has_children)(&item) {
                return None;
            }
            let store = gio::ListStore::new::<T>();
            // Record the backing store so search (and the `TreeTable`
            // expansion lifecycle) can find it without the row handle.
            // Weak on purpose: see the field docs. Prune dead entries while
            // we are here so the map stays bounded by the live branch count.
            {
                let mut loaded = loaded_stores.borrow_mut();
                loaded.retain(|_, weak| weak.upgrade().is_some());
                loaded.insert(item.as_ptr() as usize, store.downgrade());
            }
            let child_filter = gtk::CustomFilter::new({
                let filter_state = Rc::clone(&filter_state);
                move |child_obj| filter_state.filter_accepts(child_obj, true)
            });
            filter_state.register_filter(&child_filter);
            Some(gtk::FilterListModel::new(Some(store), Some(child_filter)).upcast())
        }
    });
    let row_sorter = gtk::TreeListRowSorter::new(view.sorter());
    let sort_model = gtk::SortListModel::new(Some(tree_model), Some(row_sorter));

    let selection = make_selection_model(sort_model.upcast(), selection_mode);

    view.set_model(Some(&selection));
    selection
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
    match mode {
        // Virtual pages are backend-driven: search matching is a no-op and
        // sorting/filtering would iterate every virtual row, so neither is
        // wired. The `VirtualListModel` is used as the base list model.
        TableMode::LazyFlat {
            total_items,
            chunk_size,
            max_cached_chunks,
            load_chunk,
        } => {
            let model =
                VirtualListModel::new(total_items, chunk_size, max_cached_chunks, load_chunk);
            let list_model: gio::ListModel = model.upcast();
            let selection = make_selection_model(list_model, selection_mode);
            view.set_model(Some(&selection));
            selection
        }
        // Child items are materialized on demand: `has_children` decides
        // whether a row is expandable, and the backing store stays empty until
        // the `TreeTable` expansion lifecycle loads it (Stage 4). Search
        // traverses unexpanded branches via `search_children` when provided;
        // otherwise only root and already-loaded rows are matched.
        TableMode::LazyTree {
            has_children,
            load_children,
            search_children,
        } => {
            let hooks = LazyTreeHooks {
                has_children: Rc::new(has_children),
                load_children: Rc::new(load_children),
                branch_stores: Rc::new(RefCell::new(Vec::new())),
                loaded_stores: Rc::new(RefCell::new(HashMap::new())),
            };
            let search_children = Rc::new(search_children);
            let children_cb: ChildrenCallback = {
                let loaded_stores = Rc::clone(&hooks.loaded_stores);
                Rc::new(move |obj: &glib::Object| {
                    let item = obj.downcast_ref::<T>()?;
                    if let Some(sc) = search_children.as_deref() {
                        return sc(item);
                    }
                    loaded_stores
                        .borrow()
                        .get(&(item.as_ptr() as usize))
                        .and_then(|weak| weak.upgrade())
                        .map(|store| store.upcast())
                })
            };
            let state = Rc::new(SearchState::new(Vec::new(), Some(children_cb)));
            bind_lazy_tree_with_search(view, root, hooks, selection_mode, state)
        }
        TableMode::Flat => {
            let state = Rc::new(SearchState::new(Vec::new(), None));
            bind_model_with_search(view, root, None, selection_mode, state)
        }
        TableMode::Tree { children } => {
            let children: ChildrenCallback =
                Rc::new(move |obj: &glib::Object| obj.downcast_ref::<T>().and_then(&children));
            let state = Rc::new(SearchState::new(Vec::new(), Some(Rc::clone(&children))));
            bind_model_with_search(view, root, Some(children), selection_mode, state)
        }
    }
}

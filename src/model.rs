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

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk::{gio, glib, prelude::*};

use crate::search::{SearchQuery, matches};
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

/// One searchable column's extractor adapted to untyped `glib::Object` rows.
pub(crate) type SearchExtractor = Box<dyn Fn(&glib::Object) -> String + 'static>;

/// Tree-mode children callback operating on untyped `glib::Object` rows.
pub(crate) type ChildrenCallback = Rc<dyn Fn(&glib::Object) -> Option<gio::ListModel> + 'static>;

/// Refresh callback stored for a live bound cell.
pub(crate) type CellRefreshFn = Rc<dyn Fn(&gtk::ColumnViewCell, &SearchQuery) + 'static>;

struct CachedSubtree {
    object: glib::WeakRef<glib::Object>,
    result: bool,
}

struct RegisteredCell {
    key: usize,
    cell: glib::WeakRef<gtk::ColumnViewCell>,
    refresh: CellRefreshFn,
}

/// Shared transient search state captured by filters, cell binders, and
/// [`crate::TreeTable`].
pub(crate) struct SearchState {
    query: RefCell<SearchQuery>,
    extractors: Vec<SearchExtractor>,
    children: Option<ChildrenCallback>,
    subtree_cache: RefCell<HashMap<usize, CachedSubtree>>,
    filters: RefCell<Vec<glib::WeakRef<gtk::CustomFilter>>>,
    cells: RefCell<Vec<RegisteredCell>>,
    watched_models: RefCell<HashMap<usize, glib::WeakRef<gio::ListModel>>>,
    root: RefCell<Option<gio::ListStore>>,
    match_count: Cell<usize>,
}

impl SearchState {
    pub(crate) fn new(
        extractors: Vec<SearchExtractor>,
        children: Option<ChildrenCallback>,
    ) -> Self {
        Self {
            query: RefCell::new(SearchQuery::default()),
            extractors,
            children,
            subtree_cache: RefCell::new(HashMap::new()),
            filters: RefCell::new(Vec::new()),
            cells: RefCell::new(Vec::new()),
            watched_models: RefCell::new(HashMap::new()),
            root: RefCell::new(None),
            match_count: Cell::new(0),
        }
    }

    /// Retains `root` for match counting and live mutation updates.
    pub(crate) fn attach_root(self: &Rc<Self>, root: &gio::ListStore) {
        *self.root.borrow_mut() = Some(root.clone());
        let weak_state = Rc::downgrade(self);
        root.connect_items_changed(move |_, _, _, _| {
            if let Some(state) = weak_state.upgrade() {
                state.subtree_cache.borrow_mut().clear();
                state.update_match_count();
            }
        });
    }

    pub(crate) fn query(&self) -> SearchQuery {
        self.query.borrow().clone()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.query.borrow().is_empty()
    }

    /// Replaces the active query and invalidates all cached subtree matches.
    pub(crate) fn replace_query(&self, query: SearchQuery) {
        *self.query.borrow_mut() = query;
        self.subtree_cache.borrow_mut().clear();
    }

    pub(crate) fn match_count(&self) -> usize {
        self.match_count.get()
    }

    pub(crate) fn set_match_count(&self, count: usize) {
        self.match_count.set(count);
    }

    /// Registers a filter so future query changes notify it. Dead weak
    /// references are pruned whenever filters are notified or added.
    pub(crate) fn register_filter(&self, filter: &gtk::CustomFilter) {
        let mut filters = self.filters.borrow_mut();
        filters.retain(|weak| weak.upgrade().is_some());
        filters.push(filter.downgrade());
    }

    /// Notifies every live filter that the search predicate may have changed.
    pub(crate) fn notify_filters(&self) {
        let live: Vec<gtk::CustomFilter> = {
            let mut filters = self.filters.borrow_mut();
            let mut live = Vec::with_capacity(filters.len());
            filters.retain(|weak| match weak.upgrade() {
                Some(filter) => {
                    live.push(filter);
                    true
                }
                None => false,
            });
            live
        };
        for filter in live {
            filter.changed(gtk::FilterChange::Different);
        }
    }

    pub(crate) fn register_cell(&self, cell: &gtk::ColumnViewCell, refresh: CellRefreshFn) {
        let key = cell.as_ptr() as usize;
        let weak = cell.downgrade();
        let mut cells = self.cells.borrow_mut();
        if let Some(existing) = cells.iter_mut().find(|entry| entry.key == key) {
            existing.cell = weak;
            existing.refresh = refresh;
        } else {
            cells.push(RegisteredCell {
                key,
                cell: weak,
                refresh,
            });
        }
    }

    pub(crate) fn unregister_cell(&self, cell: &gtk::ColumnViewCell) {
        let key = cell.as_ptr() as usize;
        self.cells.borrow_mut().retain(|entry| entry.key != key);
    }

    /// Re-binds/highlights every live registered cell for the current query.
    pub(crate) fn refresh_cells(&self) {
        let query = self.query();
        let entries: Vec<(glib::WeakRef<gtk::ColumnViewCell>, CellRefreshFn)> = {
            let mut cells = self.cells.borrow_mut();
            cells.retain(|entry| entry.cell.upgrade().is_some());
            cells
                .iter()
                .map(|entry| (entry.cell.clone(), Rc::clone(&entry.refresh)))
                .collect()
        };
        for (weak, refresh) in entries {
            if let Some(cell) = weak.upgrade() {
                refresh(&cell, &query);
            }
        }
    }

    fn row_matches(&self, obj: &glib::Object, query: &SearchQuery) -> bool {
        if query.is_empty() {
            return false;
        }
        self.extractors
            .iter()
            .any(|extractor| matches(&extractor(obj), query))
    }

    fn subtree_matches(self: &Rc<Self>, obj: &glib::Object, query: &SearchQuery) -> bool {
        if query.is_empty() {
            return true;
        }
        let key = obj.as_ptr() as usize;
        if let Some(cached) = self.subtree_cache.borrow().get(&key)
            && let Some(upgraded) = cached.object.upgrade()
            && upgraded.as_ptr() as usize == key
        {
            return cached.result;
        }

        let result = if self.row_matches(obj, query) {
            true
        } else if let Some(children) = &self.children {
            if let Some(model) = children(obj) {
                self.watch_model(&model);
                let n = gio::prelude::ListModelExt::n_items(&model);
                let mut any = false;
                for pos in 0..n {
                    if let Some(child) = gio::prelude::ListModelExt::item(&model, pos)
                        && self.subtree_matches(&child, query)
                    {
                        any = true;
                        break;
                    }
                }
                any
            } else {
                false
            }
        } else {
            false
        };

        self.subtree_cache.borrow_mut().insert(
            key,
            CachedSubtree {
                object: obj.downgrade(),
                result,
            },
        );
        result
    }

    fn filter_accepts(self: &Rc<Self>, obj: &glib::Object, subtree: bool) -> bool {
        let query = self.query.borrow().clone();
        if query.is_empty() {
            return true;
        }
        if subtree {
            self.subtree_matches(obj, &query)
        } else {
            self.row_matches(obj, &query)
        }
    }

    /// Returns `true` when `obj` has at least one child whose subtree matches
    /// the active query. Used to expand only ancestors that actually reveal
    /// matching descendants.
    pub(crate) fn has_matching_child(self: &Rc<Self>, obj: &glib::Object) -> bool {
        let query = self.query.borrow().clone();
        if query.is_empty() {
            return false;
        }
        let Some(children) = &self.children else {
            return false;
        };
        let Some(model) = children(obj) else {
            return false;
        };
        self.watch_model(&model);
        let n = gio::prelude::ListModelExt::n_items(&model);
        for pos in 0..n {
            if let Some(child) = gio::prelude::ListModelExt::item(&model, pos)
                && self.subtree_matches(&child, &query)
            {
                return true;
            }
        }
        false
    }

    /// Recomputes [`Self::match_count`] from the retained root model.
    pub(crate) fn update_match_count(self: &Rc<Self>) {
        let query = self.query.borrow().clone();
        let count = if query.is_empty() {
            0
        } else if let Some(root) = self.root.borrow().clone() {
            self.count_in_model(root.upcast_ref::<gio::ListModel>(), &query)
        } else {
            0
        };
        self.match_count.set(count);
    }

    fn count_in_model(self: &Rc<Self>, model: &gio::ListModel, query: &SearchQuery) -> usize {
        let n = gio::prelude::ListModelExt::n_items(model);
        let mut count = 0;
        for pos in 0..n {
            let Some(obj) = gio::prelude::ListModelExt::item(model, pos) else {
                continue;
            };
            if self.row_matches(&obj, query) {
                count += 1;
            }
            if let Some(children) = &self.children
                && let Some(child_model) = children(&obj)
            {
                count += self.count_in_model(&child_model, query);
            }
        }
        count
    }

    /// Watches a lazily created child model for mutations so cached subtree
    /// results and ancestor visibility are re-evaluated.
    fn watch_model(self: &Rc<Self>, model: &gio::ListModel) {
        let key = model.as_ptr() as usize;
        {
            let mut watched = self.watched_models.borrow_mut();
            if let Some(weak) = watched.get(&key)
                && let Some(existing) = weak.upgrade()
                && existing.as_ptr() as usize == key
            {
                return;
            }
            watched.retain(|_, weak| weak.upgrade().is_some());
            watched.insert(key, model.downgrade());
        }

        let weak_state = Rc::downgrade(self);
        model.connect_items_changed(move |_, _, _, _| {
            if let Some(state) = weak_state.upgrade()
                && !state.is_empty()
            {
                state.subtree_cache.borrow_mut().clear();
                state.update_match_count();
                state.notify_filters();
            }
        });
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

    let selection: gtk::SelectionModel = match selection_mode {
        SelectionMode::Single => gtk::SingleSelection::new(Some(sort_model)).upcast(),
        SelectionMode::Multi => gtk::MultiSelection::new(Some(sort_model)).upcast(),
    };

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
    let children: Option<ChildrenCallback> = match mode {
        TableMode::Flat => None,
        TableMode::Tree { children } => Some(Rc::new(move |obj: &glib::Object| {
            obj.downcast_ref::<T>().and_then(&children)
        })),
        // Placeholder until Stage 3 wires the lazy pipeline.
        TableMode::LazyFlat { .. } => None,
        TableMode::LazyTree { .. } => todo!("Stage 3 wires TableMode::LazyTree"),
    };
    let state = Rc::new(SearchState::new(Vec::new(), children.clone()));
    bind_model_with_search(view, root, children, selection_mode, state)
}

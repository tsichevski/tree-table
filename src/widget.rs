//! High-level [`TreeTable`] controller wrapping `gtk::ColumnView`.
//!
//! # Architecture Overview
//!
//! [`TreeTable<T>`] coordinates four GTK 4 mechanisms behind a single typed
//! Rust API:
//!
//! 1. **Cell factories (`gtk::SignalListItemFactory`)**:
//!    - Column `0` mounts a `gtk::TreeExpander` wrapping the caller's widget in
//!      [`TableMode::Tree`], and mounts the caller's widget directly in
//!      [`TableMode::Flat`].
//!    - Secondary columns (`1..`) always mount the caller's widget directly.
//!    - Both use [`extract_row`] / [`extract_item`] so `ColumnSpec::bind_cell`
//!      always receives `&T`, regardless of whether the view model yields `T`
//!      directly or wraps it inside a `gtk::TreeListRow`.
//!    - In `connect_unbind`, `TreeExpander::set_list_row(None)` clears recycled
//!      cells so fast scrolling never displays stale expansion state.
//! 2. **Mode-scoped index-`0` invariant (`Option<PinnedColumn>`)**:
//!    - In [`TableMode::Tree`], [`PinnedColumn`] is installed on the first
//!      column passed to [`TreeTable::new`]: it re-pins column `0` on
//!      `view.columns()` `items-changed`, locks its `visible` property to
//!      `true`, and clamps moves of other columns to `>= 1`.
//!    - In [`TableMode::Flat`], `pin` is `None`: every column (including index
//!      `0`) can be freely reordered, hidden, shown, and restored from
//!      [`TableConfig`].
//! 3. **Single & Multi row selection (`gtk::SelectionModel`)**:
//!    - [`TreeTable::new`] defaults to [`SelectionMode::Single`]; use
//!      [`TreeTable::with_selection`] to pick [`SelectionMode::Multi`].
//!    - [`TreeTable::selected_items`] reads selected row indices via
//!      `gtk::BitsetIter::init_first` and looks up objects through
//!      `gio::prelude::ListModelExt::item(list, pos)`, avoiding ambiguity with
//!      other `item` methods and unwrapping `gtk::TreeListRow` automatically in
//!      `Tree` mode.
//! 4. **Cheap cloning (`Clone` via `Rc` + `PhantomData<fn() -> T>`)**:
//!    - Cloning [`TreeTable<T>`] increments reference counts to the underlying
//!      `gtk::ColumnView`, `gtk::SelectionModel`, and column registry, making
//!      it safe to capture inside signal handlers and [`crate::picker`].
//!    - Using `PhantomData<fn() -> T>` instead of `PhantomData<T>` avoids
//!      requiring `T: Clone` when cloning `TreeTable<T>` and expresses that `T`
//!      is produced rather than stored by value inside `TreeTableInner`.

use std::collections::{HashMap, HashSet};
use std::marker::PhantomData;
use std::rc::Rc;

use gtk::{gio, glib, prelude::*};

use crate::model::{bind_model, extract_item, extract_row};
use crate::pin::PinnedColumn;
use crate::spec::{ColumnId, ColumnSpec, SelectionMode, TableConfig, TableMode};

/// Lightweight snapshot of a single column's UI metadata for pickers or debug
/// views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnEntry<Id: ColumnId = String> {
    /// Stable caller-assigned identifier from [`ColumnSpec::id`].
    pub id: Id,
    /// Header label displayed in the column and column chooser.
    pub title: String,
    /// Current visibility state (`true` unconditionally when `pinned` is `true`).
    pub visible: bool,
    /// Whether this column is locked at index `0` (`true` only for the primary
    /// column in [`TableMode::Tree`]).
    pub pinned: bool,
}

/// Sanitized layout plan produced by [`normalize_layout`] before touching any
/// GTK widgets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedLayout {
    /// Complete column ID order with zero duplicates or unknown IDs. When a
    /// column is pinned (`Tree` mode), it is guaranteed to sit at index `0`.
    pub column_order: Vec<String>,
    /// Subset of column IDs that should be hidden. Never contains the pinned
    /// column ID when `pinned_id` is `Some`.
    pub hidden_columns: HashSet<String>,
    /// Validated sort column ID, or `None` if unsorted or unknown.
    pub sort_column: Option<String>,
    /// Sort direction when `sort_column` is `Some`.
    pub sort_ascending: bool,
}

/// Reconciles a persisted or untrusted [`TableConfig`] against the crate's
/// known column definitions and optional pinned column (`Some(id)` in `Tree`
/// mode, `None` in `Flat` mode).
pub fn normalize_layout(
    pinned_id: Option<&str>,
    known_ids: &[String],
    cfg: &TableConfig,
) -> NormalizedLayout {
    let known_set: HashSet<&str> = known_ids.iter().map(String::as_str).collect();
    let mut seen: HashSet<String> = HashSet::with_capacity(known_ids.len());
    let mut column_order: Vec<String> = Vec::with_capacity(known_ids.len());

    // 1. In Tree mode, the pinned column unconditionally occupies slot 0.
    if let Some(pin) = pinned_id {
        seen.insert(pin.to_owned());
        column_order.push(pin.to_owned());
    }

    // 2. Preserve relative order of known, non-duplicate columns.
    for id in &cfg.column_order {
        if known_set.contains(id.as_str()) && seen.insert(id.clone()) {
            column_order.push(id.clone());
        }
    }

    // 3. Append any newly introduced columns not mentioned in the saved config.
    for id in known_ids {
        if seen.insert(id.clone()) {
            column_order.push(id.clone());
        }
    }

    // 4. Filter hidden columns to known IDs, excluding the pinned column if any.
    let hidden_columns: HashSet<String> = cfg
        .hidden_columns
        .iter()
        .filter(|id| Some(id.as_str()) != pinned_id && known_set.contains(id.as_str()))
        .cloned()
        .collect();

    // 5. Keep sort column only if it still exists.
    let sort_column = cfg
        .sort_column
        .as_ref()
        .filter(|id| known_set.contains(id.as_str()))
        .cloned();

    NormalizedLayout {
        column_order,
        hidden_columns,
        sort_column,
        sort_ascending: cfg.sort_ascending,
    }
}

struct RegisteredColumn {
    id: String,
    title: String,
    column: gtk::ColumnViewColumn,
}

struct TreeTableInner {
    view: gtk::ColumnView,
    selection: gtk::SelectionModel,
    pin: Option<PinnedColumn>,
    known_ids: Vec<String>,
    by_id: HashMap<String, RegisteredColumn>,
}

/// Configurable table and tree-table controller built around `gtk::ColumnView`.
///
/// In [`TableMode::Tree`], the first [`ColumnSpec`] passed to
/// [`TreeTable::new`] or [`TreeTable::with_selection`] hosts `gtk::TreeExpander`
/// and is permanently pinned at index `0` (cannot be hidden, removed, or
/// displaced). In [`TableMode::Flat`], no column is pinned and all
/// columns—including index `0`—can be reordered and hidden freely.
pub struct TreeTable<T: glib::object::IsA<glib::Object>> {
    inner: Rc<TreeTableInner>,
    _marker: PhantomData<fn() -> T>,
}

impl<T: glib::object::IsA<glib::Object>> Clone for TreeTable<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Rc::clone(&self.inner),
            _marker: PhantomData,
        }
    }
}

impl<T: glib::object::IsA<glib::Object>> TreeTable<T> {
    /// Creates a new `TreeTable<T>` using [`SelectionMode::Single`].
    ///
    /// # Panics
    ///
    /// Panics if `columns` is empty.
    pub fn new(root: gio::ListStore, mode: TableMode<T>, columns: Vec<ColumnSpec<T>>) -> Self {
        Self::with_selection(root, mode, SelectionMode::Single, columns)
    }

    /// Creates a new `TreeTable<T>` with an explicit [`SelectionMode`]
    /// (`Single` or `Multi`).
    ///
    /// # Panics
    ///
    /// Panics if `columns` is empty.
    pub fn with_selection(
        root: gio::ListStore,
        mode: TableMode<T>,
        selection_mode: SelectionMode,
        columns: Vec<ColumnSpec<T>>,
    ) -> Self {
        assert!(
            !columns.is_empty(),
            "TreeTable requires at least one ColumnSpec"
        );

        let is_tree = matches!(mode, TableMode::Tree { .. });
        let view: gtk::ColumnView = gtk::ColumnView::builder()
            .reorderable(true)
            .show_row_separators(true)
            .show_column_separators(true)
            .build();
        let mut known_ids = Vec::with_capacity(columns.len());
        let mut by_id = HashMap::with_capacity(columns.len());
        let mut primary_spec: Option<(String, gtk::ColumnViewColumn)> = None;

        for (index, spec) in columns.into_iter().enumerate() {
            let is_tree_primary = is_tree && index == 0;
            let factory =
                build_column_factory::<T>(is_tree_primary, spec.make_cell, spec.bind_cell);

            let mut builder = gtk::ColumnViewColumn::builder()
                .title(&spec.title)
                .factory(&factory)
                .resizable(spec.resizable)
                .expand(spec.expand)
                // Only force column 0 visible in Tree mode; in Flat mode respect default_visible.
                .visible(is_tree_primary || spec.default_visible);

            if let Some(ref sorter) = spec.sorter {
                builder = builder.sorter(sorter);
            }

            let col = builder.build();
            view.append_column(&col);

            if is_tree_primary {
                primary_spec = Some((spec.id.clone(), col.clone()));
            }

            known_ids.push(spec.id.clone());
            by_id.insert(
                spec.id.clone(),
                RegisteredColumn {
                    id: spec.id,
                    title: spec.title,
                    column: col,
                },
            );
        }

        let pin = primary_spec.map(|(id, col)| PinnedColumn::install(&view, id, col));

        // Attach the model *after* appending all columns and sorters so
        // `view.sorter()` already knows about every column's sorter.
        let selection = bind_model::<T>(&view, root, mode, selection_mode);

        Self {
            inner: Rc::new(TreeTableInner {
                view,
                selection,
                pin,
                known_ids,
                by_id,
            }),
            _marker: PhantomData,
        }
    }

    /// Returns the underlying `gtk::ColumnView` widget for packing into layouts
    /// (typically inside a `gtk::ScrolledWindow`).
    pub fn widget(&self) -> &gtk::ColumnView {
        &self.inner.view
    }

    /// Returns the underlying `gtk::SelectionModel` (`SingleSelection` or
    /// `MultiSelection`). Connect to `connect_selection_changed` to observe
    /// updates in both modes.
    pub fn selection(&self) -> &gtk::SelectionModel {
        &self.inner.selection
    }

    /// Returns `true` when this table has a pinned primary column (`Tree` mode).
    pub fn has_pinned_column(&self) -> bool {
        self.inner.pin.is_some()
    }

    /// Returns all currently selected domain items `T` in ascending row order,
    /// unwrapping `gtk::TreeListRow` automatically when in [`TableMode::Tree`].
    pub fn selected_items(&self) -> Vec<T> {
        let bitset = self.inner.selection.selection();
        let Some((mut iter, first_pos)) = gtk::BitsetIter::init_first(&bitset) else {
            return Vec::new();
        };

        let list = self.inner.selection.upcast_ref::<gio::ListModel>();
        let mut items = Vec::with_capacity(bitset.size() as usize);

        if let Some(obj) = gio::prelude::ListModelExt::item(list, first_pos)
            && let Some(item) = extract_item::<T>(&obj)
        {
            items.push(item);
        }

        while let Some(pos) = iter.next() {
            if let Some(obj) = gio::prelude::ListModelExt::item(list, pos)
                && let Some(item) = extract_item::<T>(&obj)
            {
                items.push(item);
            }
        }

        items
    }

    /// Returns the first selected domain item `T`, if any. Works in both
    /// [`SelectionMode::Single`] and [`SelectionMode::Multi`].
    pub fn selected_item(&self) -> Option<T> {
        let bitset = self.inner.selection.selection();
        let (_, first_pos) = gtk::BitsetIter::init_first(&bitset)?;
        let list = self.inner.selection.upcast_ref::<gio::ListModel>();
        let obj = gio::prelude::ListModelExt::item(list, first_pos)?;
        extract_item::<T>(&obj)
    }

    /// Returns all registered columns in their current visual order (`0..n`).
    pub fn column_entries(&self) -> Vec<ColumnEntry> {
        let list = self.inner.view.columns();
        let n = list.n_items();
        let mut entries = Vec::with_capacity(n as usize);

        for i in 0..n {
            let Some(col) = list.item(i).and_downcast::<gtk::ColumnViewColumn>() else {
                continue;
            };
            if let Some(reg) = self.find_by_column(&col) {
                let pinned = self
                    .inner
                    .pin
                    .as_ref()
                    .is_some_and(|pin| pin.is_pinned_id(&reg.id));
                entries.push(ColumnEntry {
                    id: reg.id.clone(),
                    title: reg.title.clone(),
                    visible: reg.column.is_visible(),
                    pinned,
                });
            }
        }

        entries
    }

    /// Toggles visibility for `id`. In [`TableMode::Tree`], requests targeting
    /// the pinned index-`0` column are ignored; in [`TableMode::Flat`], every
    /// column can be hidden or shown.
    pub fn set_column_visible(&self, id: &str, visible: bool) {
        if self
            .inner
            .pin
            .as_ref()
            .is_some_and(|pin| pin.is_pinned_id(id))
        {
            return;
        }
        if let Some(reg) = self.inner.by_id.get(id) {
            reg.column.set_visible(visible);
        }
    }

    /// Moves column `id` to `target_index`. In [`TableMode::Tree`], moves of the
    /// pinned column are ignored and secondary column targets are clamped to
    /// `>= 1`. In [`TableMode::Flat`], any column can move to any index (`0..`).
    pub fn move_column(&self, id: &str, target_index: u32) {
        if let Some(ref pin) = self.inner.pin
            && pin.is_pinned_id(id)
        {
            return;
        }
        if let Some(reg) = self.inner.by_id.get(id) {
            let resolved = match self.inner.pin {
                Some(ref pin) => pin.clamp_target_index(target_index),
                None => target_index,
            };
            self.inner.view.insert_column(resolved, &reg.column);
        }
    }

    /// Captures the current column order, hidden columns, and active sort state
    /// into a serializable [`TableConfig`].
    pub fn snapshot_config(&self) -> TableConfig {
        let entries = self.column_entries();
        let column_order = entries.iter().map(|e| e.id.clone()).collect();
        let hidden_columns = entries
            .iter()
            .filter(|e| !e.pinned && !e.visible)
            .map(|e| e.id.clone())
            .collect();

        let (sort_column, sort_ascending) = self.active_sort();

        TableConfig {
            column_order,
            hidden_columns,
            sort_column,
            sort_ascending,
        }
    }

    /// Applies a saved [`TableConfig`] after sanitizing it with
    /// [`normalize_layout`]. Column `0` stays pinned and visible only in
    /// [`TableMode::Tree`].
    pub fn apply_config(&self, cfg: &TableConfig) {
        let pinned_id = self.inner.pin.as_ref().map(PinnedColumn::id);
        let plan = normalize_layout(pinned_id, &self.inner.known_ids, cfg);

        for (slot, id) in plan.column_order.iter().enumerate() {
            if let Some(reg) = self.inner.by_id.get(id) {
                self.inner.view.insert_column(slot as u32, &reg.column);
                let force_visible = pinned_id == Some(id.as_str());
                reg.column
                    .set_visible(force_visible || !plan.hidden_columns.contains(id));
            }
        }

        match plan
            .sort_column
            .as_deref()
            .and_then(|id| self.inner.by_id.get(id))
        {
            Some(reg) => {
                let order = if plan.sort_ascending {
                    gtk::SortType::Ascending
                } else {
                    gtk::SortType::Descending
                };
                self.inner.view.sort_by_column(Some(&reg.column), order);
            }
            None => {
                self.inner
                    .view
                    .sort_by_column(None::<&gtk::ColumnViewColumn>, gtk::SortType::Ascending);
            }
        }
    }

    fn find_by_column(&self, col: &gtk::ColumnViewColumn) -> Option<&RegisteredColumn> {
        self.inner.by_id.values().find(|reg| &reg.column == col)
    }

    fn active_sort(&self) -> (Option<String>, bool) {
        let Some(cv_sorter) = self
            .inner
            .view
            .sorter()
            .and_downcast::<gtk::ColumnViewSorter>()
        else {
            return (None, true);
        };

        let ascending = cv_sorter.primary_sort_order() != gtk::SortType::Descending;

        if let Some(primary_col) = cv_sorter.primary_sort_column()
            && let Some(reg) = self.find_by_column(&primary_col)
        {
            return (Some(reg.id.clone()), ascending);
        }

        (None, true)
    }
}

/// Builds a `gtk::SignalListItemFactory` for a single column.
///
/// Cell lifecycle in GTK 4 list views:
/// 1. `connect_setup`: Runs once when GTK creates a new visible cell widget
///    slot. When `use_expander` is `true` (column `0` in [`TableMode::Tree`]),
///    we wrap the widget returned by `make_cell` inside a `gtk::TreeExpander`.
/// 2. `connect_bind`: Runs every time the cell is assigned a row (on initial
///    display and as the user scrolls). We unwrap `gtk::TreeListRow` if needed,
///    attach the `TreeListRow` to the expander, and invoke `bind_cell`.
/// 3. `connect_unbind`: Runs before GTK detaches the cell from a row so it can
///    be recycled. Clearing `expander.set_list_row(None)` prevents stale row
///    references from leaking across recycled cells.
fn build_column_factory<T: glib::object::IsA<glib::Object>>(
    use_expander: bool,
    make_cell: crate::spec::MakeCellFn,
    bind_cell: crate::spec::BindCellFn<T>,
) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();

    factory.connect_setup(move |_, obj| {
        let cell = obj
            .downcast_ref::<gtk::ColumnViewCell>()
            .expect("ColumnView factory item must be a ColumnViewCell");
        let inner = make_cell();

        if use_expander {
            let expander = gtk::TreeExpander::builder().child(&inner).build();
            cell.set_child(Some(&expander));
        } else {
            cell.set_child(Some(&inner));
        }
    });

    factory.connect_bind(move |_, obj| {
        let Some(cell) = obj.downcast_ref::<gtk::ColumnViewCell>() else {
            return;
        };
        let Some(raw_item) = cell.item() else {
            return;
        };

        let (tree_row, Some(domain_item)) = extract_row::<T>(&raw_item) else {
            return;
        };

        if use_expander {
            if let Some(expander) = cell.child().and_downcast::<gtk::TreeExpander>() {
                expander.set_list_row(tree_row.as_ref());
                if let Some(inner) = expander.child() {
                    bind_cell(&inner, &domain_item);
                }
            }
        } else if let Some(inner) = cell.child() {
            bind_cell(&inner, &domain_item);
        }
    });

    if use_expander {
        factory.connect_unbind(|_, obj| {
            if let Some(cell) = obj.downcast_ref::<gtk::ColumnViewCell>()
                && let Some(expander) = cell.child().and_downcast::<gtk::TreeExpander>()
            {
                // Detach the TreeListRow before GTK recycles this cell widget.
                expander.set_list_row(None);
            }
        });
    }

    factory
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(slice: &[&str]) -> Vec<String> {
        slice.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn tree_mode_repairs_tampered_order_and_hidden_pin() {
        let known = ids(&["name", "kind", "size", "modified"]);
        let cfg = TableConfig {
            column_order: ids(&["size", "unknown", "name", "size", "kind"]),
            hidden_columns: ids(&["name", "kind", "ghost"]),
            sort_column: Some("size".to_owned()),
            sort_ascending: false,
        };

        let plan = normalize_layout(Some("name"), &known, &cfg);

        assert_eq!(
            plan.column_order,
            ids(&["name", "size", "kind", "modified"])
        );
        assert_eq!(plan.hidden_columns, HashSet::from(["kind".to_owned()]));
        assert_eq!(plan.sort_column.as_deref(), Some("size"));
        assert!(!plan.sort_ascending);
    }

    #[test]
    fn flat_mode_allows_reordering_and_hiding_column_zero() {
        let known = ids(&["name", "kind", "size"]);
        let cfg = TableConfig {
            column_order: ids(&["size", "kind", "name"]),
            hidden_columns: ids(&["name"]),
            sort_column: Some("kind".to_owned()),
            sort_ascending: true,
        };

        let plan = normalize_layout(None, &known, &cfg);

        assert_eq!(plan.column_order, ids(&["size", "kind", "name"]));
        assert_eq!(plan.hidden_columns, HashSet::from(["name".to_owned()]));
        assert_eq!(plan.sort_column.as_deref(), Some("kind"));
        assert!(plan.sort_ascending);
    }

    #[test]
    fn normalize_drops_removed_sort_column() {
        let known = ids(&["name", "kind"]);
        let cfg = TableConfig {
            column_order: ids(&[]),
            hidden_columns: ids(&[]),
            sort_column: Some("deleted_col".to_owned()),
            sort_ascending: true,
        };

        let plan = normalize_layout(Some("name"), &known, &cfg);

        assert_eq!(plan.column_order, ids(&["name", "kind"]));
        assert!(plan.hidden_columns.is_empty());
        assert_eq!(plan.sort_column, None);
    }
}

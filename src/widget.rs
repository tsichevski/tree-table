//! High-level [`TreeTable`] controller wrapping `gtk::ColumnView`.
//!
//! # Architecture Overview
//!
//! [`TreeTable<T>`] coordinates four GTK 4 mechanisms behind a single typed
//! Rust API:
//!
//! 1. **Cell factories (`gtk::SignalListItemFactory`)**:
//!    - Column `0` (the fixed primary column) mounts a `gtk::TreeExpander`
//!      wrapping the caller's widget in [`TableMode::Tree`], and mounts the
//!      caller's widget directly in [`TableMode::Flat`].
//!    - Secondary columns (`1..`) always mount the caller's widget directly.
//!    - Both use [`extract_row`] / [`extract_item`] so `ColumnSpec::bind_cell`
//!      always receives `&T`, regardless of whether the view model yields `T`
//!      directly or wraps it inside a `gtk::TreeListRow`.
//!    - In `connect_unbind`, `TreeExpander::set_list_row(None)` clears recycled
//!      cells so fast scrolling never displays stale expansion state.
//! 2. **Pinned index-`0` invariant ([`PinnedColumn`])**:
//!    - Installed on the first column passed to [`TreeTable::new`].
//!    - Re-pins column `0` on `view.columns()` `items-changed`, locks its
//!      `visible` property to `true`, and clamps programmatic moves to `>= 1`.
//! 3. **Pure layout normalization ([`normalize_layout`])**:
//!    - Separated from GTK widgets so config reconciliation (missing pinned ID,
//!      tampered order, duplicate IDs, removed columns, newly added columns) can
//!      be verified directly in fast headless unit tests.
//! 4. **Cheap cloning (`#[derive(Clone)]` via `Rc`)**:
//!    - Cloning [`TreeTable<T>`] increments reference counts to the underlying
//!      `gtk::ColumnView`, `gtk::SingleSelection`, and column registry, making
//!      it safe to capture inside signal handlers and [`crate::picker`].

use std::collections::{HashMap, HashSet};
use std::marker::PhantomData;
use std::rc::Rc;

use gtk::{gio, glib, prelude::*};

use crate::model::{bind_model, extract_item, extract_row};
use crate::pin::PinnedColumn;
use crate::spec::{ColumnSpec, TableConfig, TableMode};

/// Lightweight snapshot of a single column's UI metadata for pickers or debug
/// views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnEntry {
    /// Stable caller-assigned identifier from [`ColumnSpec::id`].
    pub id: String,
    /// Header label displayed in the column and column chooser.
    pub title: String,
    /// Current visibility state (`true` unconditionally when `pinned` is `true`).
    pub visible: bool,
    /// Whether this column is the permanently fixed index-`0` column.
    pub pinned: bool,
}

/// Sanitized layout plan produced by [`normalize_layout`] before touching any
/// GTK widgets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedLayout {
    /// Complete column ID order with the pinned column guaranteed at index `0`
    /// and zero duplicates or unknown IDs.
    pub column_order: Vec<String>,
    /// Subset of secondary column IDs (`1..`) that should be hidden.
    /// Never contains the pinned column ID.
    pub hidden_columns: HashSet<String>,
    /// Validated sort column ID, or `None` if unsorted or unknown.
    pub sort_column: Option<String>,
    /// Sort direction when `sort_column` is `Some`.
    pub sort_ascending: bool,
}

/// Reconciles a persisted or untrusted [`TableConfig`] against the crate's
/// known column definitions and pinned primary column.
///
/// Guarantees enforced regardless of input contents:
/// - `pinned_id` is always placed at `column_order[0]` and never duplicated.
/// - Unknown column IDs (for example from older app versions) are dropped.
/// - Valid secondary IDs from `cfg.column_order` keep their saved relative
///   order in `1..`.
/// - Known columns omitted from `cfg.column_order` (newly added columns) are
///   appended at the end in declaration order (`known_ids`).
/// - `pinned_id` is stripped from `hidden_columns` even if listed in `cfg`.
/// - `sort_column` is preserved only when it names a known column.
pub fn normalize_layout(
    pinned_id: &str,
    known_ids: &[String],
    cfg: &TableConfig,
) -> NormalizedLayout {
    let known_set: HashSet<&str> = known_ids.iter().map(String::as_str).collect();
    let mut seen: HashSet<String> = HashSet::with_capacity(known_ids.len());
    let mut column_order: Vec<String> = Vec::with_capacity(known_ids.len());

    // 1. Pinned column unconditionally occupies slot 0.
    seen.insert(pinned_id.to_owned());
    column_order.push(pinned_id.to_owned());

    // 2. Preserve relative order of known, non-duplicate secondary columns.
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

    // 4. Filter hidden columns to known non-pinned IDs.
    let hidden_columns: HashSet<String> = cfg
        .hidden_columns
        .iter()
        .filter(|id| id.as_str() != pinned_id && known_set.contains(id.as_str()))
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
    sorter: Option<gtk::Sorter>,
}

struct TreeTableInner {
    view: gtk::ColumnView,
    selection: gtk::SingleSelection,
    pin: PinnedColumn,
    known_ids: Vec<String>,
    by_id: HashMap<String, RegisteredColumn>,
}

/// Configurable table and tree-table controller built around `gtk::ColumnView`.
///
/// The first [`ColumnSpec`] passed to [`TreeTable::new`] becomes the fixed
/// index-`0` column. In [`TableMode::Tree`] it hosts `gtk::TreeExpander`; in
/// both modes it cannot be hidden, removed, or displaced from position `0`.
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
    /// Creates a new `TreeTable<T>` bound to `root`.
    ///
    /// # Panics
    ///
    /// Panics if `columns` is empty, because at least one column is required
    /// to serve as the fixed index-`0` primary column.
    pub fn new(root: gio::ListStore, mode: TableMode<T>, columns: Vec<ColumnSpec<T>>) -> Self {
        assert!(
            !columns.is_empty(),
            "TreeTable::new requires at least one ColumnSpec for pinned column 0"
        );

        let is_tree = matches!(mode, TableMode::Tree { .. });
        let view = gtk::ColumnView::builder()
            .reorderable(true)
            .show_row_separators(true)
            .show_column_separators(true)
            .build();

        let mut known_ids = Vec::with_capacity(columns.len());
        let mut by_id = HashMap::with_capacity(columns.len());
        let mut pinned_spec: Option<(String, gtk::ColumnViewColumn)> = None;

        for (index, spec) in columns.into_iter().enumerate() {
            let is_primary = index == 0;
            let factory = build_column_factory::<T>(is_primary && is_tree, spec.make_cell, spec.bind_cell);

            let mut builder = gtk::ColumnViewColumn::builder()
                .title(&spec.title)
                .factory(&factory)
                .resizable(spec.resizable)
                .expand(spec.expand)
                // Primary column 0 is always visible regardless of default_visible.
                .visible(is_primary || spec.default_visible);

            if let Some(ref sorter) = spec.sorter {
                builder = builder.sorter(sorter);
            }

            let col = builder.build();
            view.append_column(&col);

            if is_primary {
                pinned_spec = Some((spec.id.clone(), col.clone()));
            }

            known_ids.push(spec.id.clone());
            by_id.insert(
                spec.id.clone(),
                RegisteredColumn {
                    id: spec.id,
                    title: spec.title,
                    column: col,
                    sorter: spec.sorter,
                },
            );
        }

        let (pinned_id, pinned_col) = pinned_spec.expect("non-empty columns ensured above");
        let pin = PinnedColumn::install(&view, pinned_id, pinned_col);

        // Attach the model *after* appending all columns and sorters so
        // `view.sorter()` already knows about every column's sorter.
        let selection = bind_model::<T>(&view, root, mode);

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

    /// Returns the underlying `gtk::SingleSelection` model.
    pub fn selection(&self) -> &gtk::SingleSelection {
        &self.inner.selection
    }

    /// Returns the currently selected domain item `T`, unwrapping
    /// `gtk::TreeListRow` automatically when in [`TableMode::Tree`].
    pub fn selected_item(&self) -> Option<T> {
        let obj = self.inner.selection.selected_item()?;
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
                entries.push(ColumnEntry {
                    id: reg.id.clone(),
                    title: reg.title.clone(),
                    visible: reg.column.is_visible(),
                    pinned: self.inner.pin.is_pinned_id(&reg.id),
                });
            }
        }

        entries
    }

    /// Toggles visibility for a secondary column (`1..`). Requests to hide the
    /// pinned index-`0` column are ignored.
    pub fn set_column_visible(&self, id: &str, visible: bool) {
        if self.inner.pin.is_pinned_id(id) {
            return;
        }
        if let Some(reg) = self.inner.by_id.get(id) {
            reg.column.set_visible(visible);
        }
    }

    /// Moves a secondary column to `target_index`, clamping `target_index` to
    /// `>= 1` so column `0` is never displaced. Requests targeting the pinned
    /// column ID are ignored.
    pub fn move_column(&self, id: &str, target_index: u32) {
        if self.inner.pin.is_pinned_id(id) {
            return;
        }
        if let Some(reg) = self.inner.by_id.get(id) {
            let clamped = self.inner.pin.clamp_target_index(target_index);
            self.inner.view.insert_column(clamped, &reg.column);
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
    /// [`normalize_layout`]. Column `0` always remains pinned and visible.
    pub fn apply_config(&self, cfg: &TableConfig) {
        let plan = normalize_layout(self.inner.pin.id(), &self.inner.known_ids, cfg);

        self.inner
            .view
            .insert_column(0, self.inner.pin.column());
        self.inner.pin.column().set_visible(true);

        for (slot, id) in plan.column_order.iter().enumerate().skip(1) {
            if let Some(reg) = self.inner.by_id.get(id) {
                self.inner.view.insert_column(slot as u32, &reg.column);
                reg.column.set_visible(!plan.hidden_columns.contains(id));
            }
        }

        match plan.sort_column.as_deref().and_then(|id| self.inner.by_id.get(id)) {
            Some(reg) => {
                let order = if plan.sort_ascending {
                    gtk::SortType::Ascending
                } else {
                    gtk::SortType::Descending
                };
                self.inner
                    .view
                    .sort_by_column(Some(&reg.column), order);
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

        // Fallback when sorting was applied programmatically by sorter instance.
        if let Some(primary_sorter) = cv_sorter.primary_sort_sorter()
            && let Some(reg) = self
                .inner
                .by_id
                .values()
                .find(|reg| reg.sorter.as_ref() == Some(&primary_sorter))
        {
            return (Some(reg.id.clone()), ascending);
        }

        (None, true)
    }
}

/// Builds a `gtk::SignalListItemFactory` for a single column.
///
/// When `use_expander` is `true` (column `0` in [`TableMode::Tree`]), each
/// cell's top widget is a `gtk::TreeExpander` wrapping the widget returned by
/// `make_cell`. Otherwise the widget returned by `make_cell` is mounted directly
/// on the `gtk::ColumnViewCell`.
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
        let Some(cell) = obj.downcast_ref::<gtk::ColumnViewCell>()
            && let Some(raw_item) = cell.item()
        else {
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
    fn normalize_repairs_tampered_order_and_hidden_pin() {
        let known = ids(&["name", "kind", "size", "modified"]);
        let cfg = TableConfig {
            column_order: ids(&["size", "unknown", "name", "size", "kind"]),
            hidden_columns: ids(&["name", "kind", "ghost"]),
            sort_column: Some("size".to_owned()),
            sort_ascending: false,
        };

        let plan = normalize_layout("name", &known, &cfg);

        assert_eq!(plan.column_order, ids(&["name", "size", "kind", "modified"]));
        assert_eq!(plan.hidden_columns, HashSet::from(["kind".to_owned()]));
        assert_eq!(plan.sort_column.as_deref(), Some("size"));
        assert!(!plan.sort_ascending);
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

        let plan = normalize_layout("name", &known, &cfg);

        assert_eq!(plan.column_order, ids(&["name", "kind"]));
        assert!(plan.hidden_columns.is_empty());
        assert_eq!(plan.sort_column, None);
    }
}

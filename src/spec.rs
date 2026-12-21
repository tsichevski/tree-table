//! Declarative configuration types for [`crate::TreeTable`].
//!
//! # Why Separate Specs from GTK Widgets?
//!
//! Building a `gtk::ColumnView` directly requires creating a separate
//! `gtk::SignalListItemFactory`, `gtk::ColumnViewColumn`, and sorter wiring
//! for every column—and then duplicating or branching that setup depending on
//! whether rows are flat objects (`T`) or wrapped in `gtk::TreeListRow`.
//!
//! This module lets callers describe *what* each column displays once, using
//! plain Rust closures and builder methods:
//!
//! - [`TableMode<T>`] selects flat list behavior or hierarchical expansion.
//! - [`SelectionMode`] chooses `gtk::SingleSelection` or `gtk::MultiSelection`.
//! - [`ColumnSpec<T>`] describes one column's metadata, sorter, cell widget
//!   constructor, and row-binding callback.
//! - [`TableConfig`] captures user-adjustable layout state (`column_order`,
//!   `hidden_columns`, `sort_column`, `sort_ascending`) in a plain data struct
//!   that optionally derives `serde::Serialize` and `serde::Deserialize` when
//!   the `serde` Cargo feature is enabled.
//!
//! # Trait Import Note (`gtk::prelude::*`)
//!
//! In `gtk4-rs`, casting methods such as `Cast::upcast` live on extension
//! traits re-exported by `gtk::prelude::*`. Keeping `prelude::*` imported in
//! this module lets [`ColumnSpec::sorter`] accept any concrete sorter type
//! (`gtk::StringSorter`, `gtk::NumericSorter`, `gtk::CustomSorter`, and so on)
//! and convert it to the base [`gtk::Sorter`] type automatically.

use gtk::{gio, glib, prelude::*};
use std::fmt::Debug;
use std::hash::Hash;

/// Trait alias for column identifiers (`String`, `i32`, `u32`, or a `#[derive(...)]` enum).
pub trait ColumnId: Clone + Eq + Hash + Debug + 'static {}
impl<T: Clone + Eq + Hash + Debug + 'static> ColumnId for T {}

/// Closure returning the child `gio::ListModel` for a branch node in
/// [`TableMode::Tree`], or `None` for leaf nodes.
///
/// The `'static` bound is required because GTK stores this closure inside the
/// `gtk::TreeListModel` signal callback for the lifetime of the model.
pub type ChildrenFn<T> = Box<dyn Fn(&T) -> Option<gio::ListModel> + 'static>;

/// Closure invoked once per recycled cell widget during
/// `SignalListItemFactory::connect_setup`.
///
/// Create lightweight widget trees here (for example a `gtk::Label` or a
/// horizontal `gtk::Box` containing an icon and label). Do *not* populate row
/// data in `MakeCellFn`; GTK reuses the returned widget across many rows as the
/// user scrolls.
pub type MakeCellFn = Box<dyn Fn() -> gtk::Widget + 'static>;

/// Closure invoked whenever GTK binds a recycled cell widget to a visible row
/// during `SignalListItemFactory::connect_bind`.
///
/// The first argument is always the widget originally returned by
/// [`MakeCellFn`] (even on column `0` in tree mode, where `TreeTable` unwraps
/// the outer `gtk::TreeExpander` before calling this closure).
///
/// # Type Inference Tip
///
/// When calling [`ColumnSpec::new`] inside a `vec![...]`, annotate the second
/// closure parameter explicitly (`|w, item: &MyItem| { ... }`) so `rustc`
/// knows the concrete type `T` before checking method calls on `item`.
pub type BindCellFn<T> = Box<dyn Fn(&gtk::Widget, &T) + 'static>;

/// Controls whether the view allows selecting a single row or multiple rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SelectionMode {
    /// Wraps the sorted model in `gtk::SingleSelection`.
    #[default]
    Single,
    /// Wraps the sorted model in `gtk::MultiSelection`.
    Multi,
}

/// Selects whether rows come from a flat list or a parent-child hierarchy.
pub enum TableMode<T: glib::object::IsA<glib::Object>> {
    /// Single-level table backed directly by `gio::ListStore` ->
    /// `gtk::SortListModel`.
    Flat,
    /// Hierarchical tree-table backed by `gio::ListStore` ->
    /// `gtk::TreeListModel` -> `gtk::SortListModel` (with
    /// `gtk::TreeListRowSorter` sorting siblings per tree level).
    Tree {
        /// Maps a domain node `T` to its child model, or `None` if `T` is a
        /// leaf. Returning a live `gio::ListStore` upcast to `gio::ListModel`
        /// lets GTK track later insertions and removals automatically.
        children: ChildrenFn<T>,
    },
}

/// Declarative specification for a single column in [`crate::TreeTable`].
///
/// In [`TableMode::Tree`], the first `ColumnSpec` passed to
/// [`crate::TreeTable::new`] (`index 0`) becomes the permanently pinned primary
/// column. In [`TableMode::Flat`], all columns (including index `0`) can be
/// reordered, resized, sorted, and hidden by the user.
pub struct ColumnSpec<T: glib::object::IsA<glib::Object>> {
    /// Stable identifier used in [`TableConfig`],
    /// [`crate::TreeTable::set_column_visible`], and
    /// [`crate::TreeTable::move_column`]. Unlike [`Self::title`], this ID
    /// should not change when UI labels are translated.
    pub id: String,
    /// Human-readable column header text shown in `gtk::ColumnView` and in
    /// [`crate::build_column_picker`].
    pub title: String,
    /// Initial visibility. Ignored for column `0` in [`TableMode::Tree`], which
    /// is always forced visible; honored for all columns in [`TableMode::Flat`].
    pub default_visible: bool,
    /// Whether the user may drag the column's right border to resize it.
    pub resizable: bool,
    /// Whether this column absorbs extra horizontal width in the view.
    pub expand: bool,
    /// Optional sorter attached to the `gtk::ColumnViewColumn` so clicking the
    /// column header sorts rows. Its expression should target `T` directly
    /// (not `gtk::TreeListRow`), because `gtk::TreeListRowSorter` unwraps rows
    /// before delegating to the column sorter.
    pub sorter: Option<gtk::Sorter>,
    /// Factory callback creating one reusable cell widget instance.
    pub make_cell: MakeCellFn,
    /// Binding callback updating a cell widget from domain object `&T`.
    pub bind_cell: BindCellFn<T>,
}

impl<T: glib::object::IsA<glib::Object>> ColumnSpec<T> {
    /// Creates a visible, resizable, non-expanding column with no sorter.
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        make_cell: impl Fn() -> gtk::Widget + 'static,
        bind_cell: impl Fn(&gtk::Widget, &T) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            default_visible: true,
            resizable: true,
            expand: false,
            sorter: None,
            make_cell: Box::new(make_cell),
            bind_cell: Box::new(bind_cell),
        }
    }

    /// Sets initial visibility (forced `true` for column `0` in `Tree` mode).
    pub fn default_visible(mut self, visible: bool) -> Self {
        self.default_visible = visible;
        self
    }

    /// Controls whether the user can drag-resize this column header.
    pub fn resizable(mut self, resizable: bool) -> Self {
        self.resizable = resizable;
        self
    }

    /// Controls whether this column expands to fill spare horizontal space.
    pub fn expand(mut self, expand: bool) -> Self {
        self.expand = expand;
        self
    }

    /// Attaches a GTK sorter to this column, upcasting any `IsA<gtk::Sorter>`
    /// subtype (`StringSorter`, `NumericSorter`, `CustomSorter`, etc.).
    pub fn sorter(mut self, sorter: impl glib::object::IsA<gtk::Sorter>) -> Self {
        self.sorter = Some(sorter.upcast());
        self
    }
}

/// Serializable snapshot of user-configurable table layout state.
///
/// Produced by [`crate::TreeTable::snapshot_config`] and restored via
/// [`crate::TreeTable::apply_config`]. Because saved configs may come from an
/// older app version or be edited manually, `apply_config` always sanitizes
/// them through [`crate::normalize_layout`] before mutating GTK widgets.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableConfig<Id: ColumnId = String> {
    /// Visual order of column IDs from left (`0`) to right.
    pub column_order: Vec<Id>,
    /// IDs of columns currently hidden by the user.
    pub hidden_columns: Vec<Id>,
    /// Active sort column ID, or `None` when unsorted.
    pub sort_column: Option<Id>,
    /// `true` for ascending sort, `false` for descending sort.
    pub sort_ascending: bool,
}

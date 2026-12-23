//! Declarative configuration types for [`crate::TreeTable`].
//!
//! Callers describe columns once with [`ColumnSpec<T, Id>`], choose a
//! hierarchy mode ([`TableMode`]) and selection mode ([`SelectionMode`]), and
//! persist user customizations with [`TableMemento<Id, R>`] and [`TableStyle`].
//!
//! # Generic Column Identifiers (`Id: ColumnId = String`)
//!
//! By default `Id` is `String`, so `ColumnSpec<MyItem>`, `TableConfig`, and
//! `TreeTable<MyItem>` require no extra type argument. Callers who prefer
//! integer IDs (`i32`, `u32`) or a strongly typed `enum` can pass any type
//! implementing [`ColumnId`]. The id's [`Display`] text is the GTK column id
//! and the cell widget name.
//!
//! # Note on `gtk::prelude::*`
//!
//! [`ColumnSpec::sorter`] accepts any `impl IsA<gtk::Sorter>` (such as
//! `gtk::StringSorter` or `gtk::NumericSorter`) and calls `.upcast()`. In
//! `gtk4-rs`, `.upcast()` lives on `glib::object::Cast`, which is brought into
//! scope by importing `gtk::prelude::*`.

use gtk::{gio, glib, prelude::*};
use serde::{Deserialize, Serialize};
use std::fmt::{Debug, Display};
use std::hash::Hash;

/// Trait implemented automatically for valid column identifier types.
///
/// Any `Clone + Eq + Hash + Debug + Display + 'static` type—including `String`,
/// `i32`, or `u32`—can be used as a column ID. A custom enum must implement
/// [`Display`]: that string is the GTK column id and the cell widget name.
pub trait ColumnId: Clone + Eq + Hash + Debug + Display + 'static {}

impl<T: Clone + Eq + Hash + Debug + Display + 'static> ColumnId for T {}

/// Trait implemented automatically for valid domain row identifier types.
///
/// Any `Clone + Eq + Hash + Debug + 'static` type—such as `u64`, `u32`, `i64`,
/// `String`, or a newtype wrapper—can be used with [`crate::TreeTable::with_row_id`].
pub trait RowId: Clone + Eq + Hash + Debug + 'static {}

impl<T: Clone + Eq + Hash + Debug + 'static> RowId for T {}

/// Closure returning the child list model for a branch node in `TableMode::Tree`.
///
/// Return `Some(child_model)` for branch nodes and `None` for leaf nodes.
pub type ChildrenFn<T> = Box<dyn Fn(&T) -> Option<gio::ListModel> + 'static>;

/// Closure allocating an unbound cell widget once per recycled row slot.
pub type MakeCellFn = Box<dyn Fn() -> gtk::Widget + 'static>;

/// Closure binding a typed domain item `&T` onto a recycled cell widget.
///
/// When writing inline closures passed to [`ColumnSpec::new`], annotate the
/// second parameter (`|widget, item: &MyItem| { ... }`) so `rustc` knows `T`
/// before type-checking method calls inside the closure body.
pub type BindCellFn<T> = Box<dyn Fn(&gtk::Widget, &T) + 'static>;

/// Closure extracting a domain row identifier `R` from a row item `&T`.
pub type RowIdFn<T, R> = Box<dyn Fn(&T) -> R + 'static>;

/// Selects whether rows are displayed flat or as an expandable hierarchy.
pub enum TableMode<T: glib::object::IsA<glib::Object>> {
    /// Single-level table where every column (including index `0`) can be
    /// reordered and hidden freely.
    Flat,
    /// Hierarchical tree table where column `0` hosts `gtk::TreeExpander` and
    /// stays pinned at index `0`.
    Tree {
        /// Callback returning children for branch nodes (`None` for leaves).
        children: ChildrenFn<T>,
    },
}

/// Row selection policy wired onto `gtk::ColumnView` via `gtk::SelectionModel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SelectionMode {
    /// At most one row selected at a time (`gtk::SingleSelection`).
    #[default]
    Single,
    /// Zero, one, or multiple rows selected simultaneously (`gtk::MultiSelection`).
    Multi,
}

/// Declarative specification for a single column in [`crate::TreeTable`].
pub struct ColumnSpec<T: glib::object::IsA<glib::Object>, Id: ColumnId = String> {
    /// Stable caller-assigned identifier used in [`TableMemento`] and lookups.
    pub id: Id,
    /// Header title text shown in the column header bar.
    pub title: String,
    /// Initial visibility when no saved [`TableMemento`] overrides it.
    pub default_visible: bool,
    /// Whether users can drag the right header border to resize the column.
    pub resizable: bool,
    /// Whether leftover horizontal space is distributed into this column.
    pub expand: bool,
    /// Tooltip callback: given a reference to the row item, it returns the
    /// full text to display in a tooltip when the user hovers the cell.
    /// Set to `None` for no tooltip.
    pub tooltip_text: Option<Box<dyn Fn(&T) -> String + 'static>>,
    /// Optional per-column sorter combined into `gtk::ColumnView::sorter()`.
    pub sorter: Option<gtk::Sorter>,
    /// Factory callback allocating an unbound widget for a cell slot.
    pub make_cell: MakeCellFn,
    /// Factory callback populating a cell widget from a bound `&T` item.
    pub bind_cell: BindCellFn<T>,
}

impl<T: glib::object::IsA<glib::Object>, Id: ColumnId> ColumnSpec<T, Id> {
    /// Creates a visible, resizable, non-expanding column specification.
    pub fn new(
        id: impl Into<Id>,
        title: impl Into<String>,
        make_cell: impl Fn() -> gtk::Widget + 'static,
        bind_cell: impl Fn(&gtk::Widget, &T) + 'static,
        tooltip_text: Option<Box<dyn Fn(&T) -> String + 'static>>,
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
            tooltip_text,
        }
    }

    /// Overrides the initial visibility of this column.
    pub fn default_visible(mut self, visible: bool) -> Self {
        self.default_visible = visible;
        self
    }

    /// Sets whether users can drag the column border to resize it.
    pub fn resizable(mut self, resizable: bool) -> Self {
        self.resizable = resizable;
        self
    }

    /// Sets whether leftover horizontal space is distributed into this column.
    pub fn expand(mut self, expand: bool) -> Self {
        self.expand = expand;
        self
    }

    /// Attaches any `gtk::Sorter` subclass (such as `StringSorter` or `NumericSorter`).
    pub fn sorter(mut self, sorter: impl glib::object::IsA<gtk::Sorter>) -> Self {
        self.sorter = Some(sorter.upcast());
        self
    }
}

/// Visual font and row-height overrides applied per [`crate::TreeTable`] instance.
///
/// Any `None` field leaves the active GTK theme value unchanged.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TableStyle {
    /// Font size in points (`pt`), e.g. `Some(11.0)`.
    pub font_size_pt: Option<f64>,
    /// Minimum row height in pixels (`px`), e.g. `Some(26)`.
    pub row_min_height: Option<i32>,
    /// Vertical top and bottom cell padding in pixels (`px`), e.g. `Some(2)`.
    pub cell_vertical_padding: Option<i32>,
}

/// Complete serializable view memento: column layout, explicit column widths,
/// sort state, expanded branches, selected domain row IDs, and scroll offsets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TableMemento<Id: ColumnId = String, R: RowId = ()> {
    /// Column IDs ordered left-to-right.
    pub column_order: Vec<Id>,
    /// Column IDs currently hidden from display.
    pub hidden_columns: Vec<Id>,
    /// Explicit pixel widths (`fixed-width > 0`) for user-resized columns.
    #[serde(default)]
    pub column_widths: Vec<(Id, i32)>,
    /// Active sort column ID, if any.
    pub sort_column: Option<Id>,
    /// `true` for ascending order, `false` for descending order.
    pub sort_ascending: bool,
    /// Domain IDs of expanded tree branch rows (top-down pre-order).
    #[serde(default)]
    pub expanded_rows: Vec<R>,
    /// Domain IDs of currently selected rows.
    #[serde(default)]
    pub selected_rows: Vec<R>,
    /// Horizontal scroll offset (`GtkScrollable:hadjustment` value).
    #[serde(default)]
    pub hadjustment: f64,
    /// Vertical scroll offset (`GtkScrollable:vadjustment` value).
    #[serde(default)]
    pub vadjustment: f64,
}

/// Backward-compatible alias for layout-only mementos without domain row IDs.
pub type TableConfig<Id = String> = TableMemento<Id, ()>;

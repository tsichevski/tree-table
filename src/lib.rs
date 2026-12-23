//! Unified configurable `Flat` and `Tree` table widget built on `gtk4`.
//!
//! # Why This Crate Exists
//!
//! GTK 4 deprecated the legacy `GtkTreeStore` / `GtkTreeView` API in GTK 4.10
//! in favor of list-model-based widgets (`gio::ListModel` + `gtk::ColumnView`).
//! Building a reusable table that works in both flat and hierarchical modes
//! requires wiring `gio::ListStore`, `gtk::TreeListModel`, `gtk::SortListModel`,
//! `gtk::TreeListRowSorter`, `gtk::SingleSelection` / `gtk::MultiSelection`,
//! `gtk::SignalListItemFactory`, and `gtk::TreeExpander` together in a strict
//! order.
//!
//! `tree-table` encapsulates that pipeline behind a small declarative API:
//!
//! - [`spec`]: [`TableMode`], [`SelectionMode`], [`ColumnId`], [`RowId`],
//!   [`ColumnSpec`], [`TableStyle`], [`TableMemento`], and [`TableConfig`].
//! - [`model`]: Unified `Flat` and `Tree` model/sorter pipeline (`bind_model`)
//!   plus row-unwrapping helpers (`extract_item`, `extract_row`).
//! - [`pin`]: Index-`0` lock ([`PinnedColumn`]) installed in `TableMode::Tree`
//!   so the tree expander column cannot be moved, removed, or hidden.
//! - [`picker`]: Ready-made column chooser popover ([`build_column_picker`]).
//! - [`widget`]: High-level [`TreeTable`] controller wrapping `gtk::ColumnView`
//!   along with pure layout normalization ([`normalize_layout`]).

pub use gtk::{gio, glib};

pub mod model;
pub mod picker;
pub mod pin;
pub mod spec;
pub mod widget;

pub use model::{bind_model, extract_item, extract_row};
pub use picker::build_column_picker;
pub use pin::PinnedColumn;
pub use spec::{
    BindCellFn, ChildrenFn, ColumnId, ColumnSpec, MakeCellFn, RowId, RowIdFn, SelectionMode,
    TableConfig, TableMemento, TableMode, TableStyle, TableWidth,
};
pub use widget::{ColumnEntry, NormalizedLayout, TreeTable, normalize_layout, render_table_css};

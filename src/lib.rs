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
//! `gtk4-tree-table` encapsulates that pipeline behind a small declarative API:
//!
//! - [`spec`]: [`TableMode`], [`SelectionMode`], [`ColumnId`], [`RowId`],
//!   [`ColumnSpec`], [`TableStyle`], [`TableMemento`], and [`TableConfig`].
//! - [`model`]: Unified `Flat` and `Tree` model/sorter pipeline (`bind_model`)
//!   plus row-unwrapping helpers (`extract_item`, `extract_row`).
//! - [`pin`]: Index-`0` lock ([`PinnedColumn`]) installed in `TableMode::Tree`
//!   and `TableMode::LazyTree`
//!   so the tree expander column cannot be moved, removed, or hidden.
//! - [`picker`]: Ready-made column chooser popover ([`build_column_picker`]).
//! - [`widget`]: High-level [`TreeTable`] controller wrapping `gtk::ColumnView`
//!   along with pure layout normalization ([`normalize_layout`]).
//! - [`search`]: Pure, GTK-independent query normalization, Unicode-aware
//!   case-insensitive matching, and highlight range calculation.

pub use gtk::{gio, glib};

pub mod model;
pub mod picker;
pub mod pin;
pub mod search;
pub mod spec;
pub(crate) mod virtual_model;
pub mod widget;

pub use model::{bind_model, extract_item, extract_row};
pub use picker::build_column_picker;
pub use pin::PinnedColumn;
pub use search::{SearchQuery, highlight_ranges, matches};
pub use spec::{
    BindCellFn, ChildrenFn, ColumnId, ColumnSpec, ContextMenu, ContextMenuTarget, HasChildrenFn,
    LoadChunkFn, MakeCellFn, RowId, RowIdFn, SearchTextFn, SelectionMode, TableConfig,
    TableMemento, TableMode, TableStyle, TableWidth, ignore_search_highlight,
};
pub use widget::{
    ColumnEntry, NormalizedLayout, TreeTable, WeakTreeTable, normalize_layout, render_table_css,
};

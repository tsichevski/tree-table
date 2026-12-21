//! Unified, configurable table and tree-table widget built on `gtk::ColumnView`.
//!
//! # Why This Crate Exists
//!
//! GTK 4 deprecated the legacy `GtkTreeStore` / `GtkTreeView` API in favor of
//! composable `gio::ListModel` views (`gtk::ListView`, `gtk::GridView`, and
//! `gtk::ColumnView`). `gtk::ColumnView` already handles column resizing,
//! header-driven sorting, visibility toggling, and column drag-and-drop, but
//! wiring those pieces together consistently across both flat tables and
//! hierarchical trees requires repetitive boilerplate:
//!
//! - Wrapping `gio::ListStore` in `gtk::TreeListModel` only in tree mode.
//! - Wrapping `view.sorter()` in `gtk::TreeListRowSorter` so header clicks
//!   sort siblings within each parent branch rather than flattening the tree.
//! - Unwrapping `gtk::TreeListRow` inside every column's cell factory while
//!   keeping cell binders agnostic to `Flat` vs `Tree` mode.
//! - Keeping the primary column (`index 0`) permanently pinned in `Tree` mode
//!   against header dragging, programmatic removal, hiding, and tampered saved
//!   configs while leaving all columns unlocked in `Flat` mode.
//! - Supporting both `Single` and `Multi` row selection behind a uniform
//!   `gtk::SelectionModel` handle.
//!
//! # Module Map
//!
//! - [`spec`]: Declarative inputs ([`TableMode`], [`SelectionMode`],
//!   [`ColumnSpec`]) and the serializable layout snapshot ([`TableConfig`]).
//! - [`model`]: List-model and sorter pipeline wiring plus row unwrapping
//!   ([`extract_row`], [`extract_item`], [`bind_model`]).
//! - [`pin`]: Runtime invariant keeping column `0` visible and at index `0`
//!   in `Tree` mode ([`PinnedColumn`]).
//! - [`picker`]: Popover UI ([`build_column_picker`]) for toggling visibility
//!   and moving unlocked columns.
//! - [`widget`]: High-level [`TreeTable`] controller and pure layout
//!   normalization helpers ([`NormalizedLayout`], [`normalize_layout`]).
//!
//! # Re-exports
//!
//! [`gio`] and [`glib`] are re-exported directly from `gtk4` so downstream
//! callers always use the exact `gtk-rs` crate generation linked by this crate.

pub use gtk::{gio, glib};

pub mod model;
pub mod picker;
pub mod pin;
pub mod spec;
pub mod widget;

pub use picker::build_column_picker;
pub use pin::PinnedColumn;
pub use spec::{
    BindCellFn, ChildrenFn, ColumnSpec, MakeCellFn, SelectionMode, TableConfig, TableMode,
};
pub use widget::{NormalizedLayout, TreeTable, normalize_layout};

# tree-table

A configurable table and tree-table wrapper around `gtk::ColumnView` for Rust and GTK 4 (`gtk4 = "0.11"`).

## Why This Exists (GTK 4 Beginner Primer)

If you have used GTK 3 or other desktop toolkits, you might look for a `TreeView` or `TreeTable` widget where you insert rows directly into the widget. In GTK 4, the older `GtkTreeStore` and `GtkTreeView` APIs are deprecated. Instead, GTK 4 separates **data models**, **sorting/filtering layers**, **selection tracking**, and **recycled cell widgets**:

- **Data lives in `gio::ListModel` implementations**: Usually a `gio::ListStore` holding GObject subclasses (such as `DemoItem` in `examples/demo.rs`), because GTK sorters and property expressions read fields via GObject properties.
- **Views recycle a small pool of widgets**: Even if a table has thousands of rows, `gtk::ColumnView` only creates enough cell widgets to fill the visible viewport. A `gtk::SignalListItemFactory` splits each cell's life into three callbacks:
  1. `connect_setup`: Runs once to create an empty widget (for example, a `gtk::Label`).
  2. `connect_bind`: Runs every time that widget is assigned to a visible row during startup or scrolling.
  3. `connect_unbind`: Runs before GTK detaches the widget from a row so it can be reused (for example, clearing `TreeExpander::set_list_row(None)` so old expand/collapse state does not leak onto another row).
- **Trees wrap rows in `gtk::TreeListRow`**: When `gtk::TreeListModel` wraps a root `gio::ListStore` with `passthrough = false`, each visible item exposed to the view is a `gtk::TreeListRow` wrapper rather than your raw item `T`. Calling `row.item()` retrieves your underlying `T`.
- **Selection models wrap the list model**: GTK 4 supports both `gtk::SingleSelection` and `gtk::MultiSelection`. Both implement the `gtk::SelectionModel` interface (which itself extends `gio::ListModel`) and emit `selection-changed` when the selected row set changes.

`tree-table` hides that plumbing behind declarative `ColumnSpec<T>` definitions so you can use the same column setup for both flat tables and hierarchical trees.

## Features

- **Unified `Flat` and `Tree` modes**: Share the same `ColumnSpec<T>` definitions across flat lists and hierarchical trees.
- **Fixed primary column (`index 0`) in `Tree` mode only**: In `Tree` mode, column `0` hosts `gtk::TreeExpander` and is locked against reordering, removal, and hiding. In `Flat` mode, no column is locked—column `0` can be reordered and hidden like any other column.
- **Single and multi-row selection**: `TreeTable::new` defaults to `SelectionMode::Single` (`gtk::SingleSelection`); `TreeTable::with_selection` accepts `SelectionMode::Multi` (`gtk::MultiSelection`). Both expose `selected_item() -> Option<T>` and `selected_items() -> Vec<T>`.
- **Configurable columns**: Users can reorder, resize, sort, and toggle visibility through the column headers or the built-in column-chooser popover (`build_column_picker`).
- **Per-level tree sorting**: Uses `gtk::TreeListRowSorter` wrapping `view.sorter()` so clicking a column header sorts siblings inside each parent branch without flattening the tree.
- **Optional config persistence**: Gate `TableConfig` serialization (`column_order`, `hidden_columns`, `sort_column`, `sort_ascending`) behind the `serde` Cargo feature.

## Requirements

- **Rust**: `1.100` or newer (`edition = "2024"`)
- **GTK 4 runtime**: `libgtk-4` `4.12` or newer (matching the enabled `gtk4` version feature)

## Cargo Setup

```toml
[package]
name = "tree-table"
version = "0.1.0"
edition = "2024"
rust-version = "1.100"

[features]
default = []
serde = ["dep:serde"]

[dependencies]
gtk = { package = "gtk4", version = "0.11", features = ["v4_12"] }
serde = { version = "1", features = ["derive"], optional = true }

[[test]]
name = "gtk_widget"
harness = false
```

`v4_12` is the minimum version flag needed for `gtk::ColumnViewCell`. Enable a newer flag (such as `v4_16`, `v4_18`, `v4_20`, or `v4_22`) only when your target machine has a matching or newer `libgtk-4` installed. You do not need separate `glib` or `gio` dependencies because `src/lib.rs` re-exports them directly from `gtk4` (`pub use gtk::{gio, glib};`), guaranteeing matching crate versions.

## Project Layout

```text
tree-table/
├── Cargo.toml
├── README.md
├── src/
│   ├── lib.rs         # Public exports and re-exported gio/glib modules
│   ├── spec.rs        # TableMode, SelectionMode, ColumnSpec, TableConfig
│   ├── model.rs       # Flat vs Tree model, sorter, and selection pipeline
│   ├── pin.rs         # Index-0 lock used in Tree mode (order, removal, visibility)
│   ├── picker.rs      # Column chooser popover (locks column 0 only in Tree mode)
│   └── widget.rs      # TreeTable<T> controller and pure layout normalization
├── tests/
│   └── gtk_widget.rs  # Headless main-thread GTK integration tests (xvfb-run)
└── examples/
    └── demo.rs        # Interactive window switching between Flat and Tree data
```

## How the Pieces Fit Together

### 1. GObject Row Items & `ColumnSpec<T>`

To let GTK's built-in `gtk::StringSorter` and `gtk::NumericSorter` sort columns automatically, each row item subclasses `glib::Object` (using `mod imp` + `glib::wrapper!`) and stores mutable fields in `RefCell` / `Cell` because GTK runs UI work on a single main thread.

When defining columns inside `vec![...]`, annotate the second closure parameter explicitly (`|w, item: &MyItem| { ... }`) so `rustc` knows the concrete type `T` before checking method calls on `item`.

### 2. Model, Sorter, and Selection Pipeline (`src/model.rs`)

Columns and their sorters are appended to `gtk::ColumnView` *before* attaching the model so `view.sorter()` (a `gtk::ColumnViewSorter`) already knows every column's sorter:

- **Flat mode**: `gio::ListStore` -> `gtk::SortListModel` (`view.sorter()`) -> `gtk::SelectionModel`
- **Tree mode**: `gio::ListStore` -> `gtk::TreeListModel` (`passthrough = false`) -> `gtk::SortListModel` (`gtk::TreeListRowSorter` wrapping `view.sorter()`) -> `gtk::SelectionModel`

The final `gtk::SelectionModel` wraps either `gtk::SingleSelection` (`SelectionMode::Single`, the default in `TreeTable::new`) or `gtk::MultiSelection` (`SelectionMode::Multi`, passed via `TreeTable::with_selection`).

- Listen to `table.selection().connect_selection_changed(...)` to react to selection updates in both modes.
- Read selected rows with `table.selected_items()` (`Vec<T>` in ascending row order, extracted via `gtk::BitsetIter::init_first` and `gio::ListModel::object`) or `table.selected_item()` (`Option<T>` for the first selected row). Both unwrap `gtk::TreeListRow` automatically in `Tree` mode.

### 3. Pinned Column `0` Invariant in `Tree` Mode (`src/pin.rs`)

`gtk::ColumnView` only has a view-wide `reorderable` boolean, not a per-column lock property. In `Tree` mode, `PinnedColumn` keeps column `0` fixed in three ways (while `Flat` mode skips installing `PinnedColumn` altogether):

- **Position and removal guard**: Listens to `items-changed` on `view.columns()`. If slot `0` is no longer the pinned column, it schedules `view.insert_column(0, &pinned_col)` on the main loop via `glib::idle_add_local_once` so GTK finishes drag-and-drop teardown first. An `Rc<Cell<bool>>` flag prevents recursive re-entry when `insert_column` emits `items-changed`, and weak references (`downgrade()`) avoid reference cycles.
- **Visibility lock**: Listens to `notify::visible` on column `0` and resets visibility back to `true` if anything calls `set_visible(false)`.
- **API clamping**: Public layout methods (`set_column_visible`, `move_column`, `apply_config`) ignore hide requests for column `0` and clamp target indices for secondary columns to `>= 1` only when `PinnedColumn` is active (`Tree` mode).

### 4. Configuration Snapshot & Restore (`src/widget.rs`)

- `snapshot_config(&self) -> TableConfig` reads the current visual column order, hidden columns, and active sort column/direction from `gtk::ColumnViewSorter::primary_sort_column()` and `primary_sort_order()`.
- `apply_config(&self, cfg: &TableConfig)` passes `cfg` through the pure `normalize_layout(pinned_id: Option<&str>, ...)` function first. In `Tree` mode (`Some(id)`), column `0` is always placed first and visible even if tampered with; in `Flat` mode (`None`), column `0` can be freely reordered and hidden.

## Running, Testing, and Reading the Docs

Run the interactive demo with `G_DEBUG=fatal-criticals` so any GTK cast warning or signal mistake fails immediately:

```bash
G_DEBUG=fatal-criticals cargo run --example demo
```

Run pure-Rust unit tests (layout normalization, no display server needed):

```bash
cargo test --lib
```

Run headless GTK integration tests on the main thread under a virtual display (`harness = false` is required because GTK 4 cannot initialize across parallel test threads):

```bash
G_DEBUG=fatal-criticals xvfb-run -a cargo test --test gtk_widget
```

Check optional `serde` feature compilation and browse the inline learning rustdoc comments:

```bash
cargo check --all-targets --features serde
cargo doc --no-deps --examples --open
```

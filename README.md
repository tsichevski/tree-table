# tree-table

A configurable table and tree-table wrapper around `gtk::ColumnView` for Rust and GTK 4 (`gtk4 = "0.11"`).

## Overview

GTK 4 replaces the deprecated `GtkTreeStore` / `GtkTreeView` API with list-model widgets. `tree-table` wraps `gtk::ColumnView` into a single component supporting both flat tables and hierarchical tree tables while keeping the primary column permanently pinned at index `0`.

## Features

- **Unified `Flat` and `Tree` modes**: Share the same `ColumnSpec<T>` definitions across flat lists and hierarchical trees.
- **Fixed primary column (`index 0`)**: Holds `gtk::TreeExpander` in `Tree` mode and is locked against reordering, removal, and hiding.
- **Configurable secondary columns (`1..`)**: Users can reorder, resize, sort, and toggle visibility through the header or a column-chooser popover.
- **Per-level tree sorting**: Uses `gtk::TreeListRowSorter` wrapping `view.sorter()` so header clicks sort siblings within each parent node without flattening the hierarchy.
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
```

Enable a newer GTK feature flag (such as `v4_16`, `v4_18`, `v4_20`, or `v4_22`) only when your target environment provides a matching or newer `libgtk-4` runtime.

## Project Layout

```text
tree-table/
├── Cargo.toml
├── README.md
├── src/
│   ├── lib.rs         # Public exports and re-exported gio/glib modules
│   ├── spec.rs        # TableMode, ColumnSpec, TableConfig
│   ├── model.rs       # Flat vs Tree model & sorter pipeline
│   ├── pin.rs         # Index-0 lock (order, removal, visibility)
│   ├── picker.rs      # Column chooser popover (visibility + optional reorder)
│   └── widget.rs      # TreeTable<T> controller wrapping gtk::ColumnView
└── examples/
    └── demo.rs        # Demo window switching between Flat and Tree data
```

## Architecture

### Model Pipeline

- **Flat mode**: `gio::ListStore` -> `gtk::SortListModel` (`view.sorter()`) -> selection model (`gtk::SingleSelection` or `gtk::MultiSelection`)
- **Tree mode**: `gio::ListStore` -> `gtk::TreeListModel` (`passthrough = false`) -> `gtk::SortListModel` (`gtk::TreeListRowSorter` wrapping `view.sorter()`) -> selection model

A shared `extract_item<T>` helper unwraps `gtk::TreeListRow` in `Tree` mode or downcasts directly to `T` in `Flat` mode, so column cell binders always receive `&T`.

### Pinned Column `0` Invariant

- `items-changed` on `view.columns()` schedules `view.insert_column(0, &pinned_col)` via `glib::idle_add_local_once` with an `Rc<Cell<bool>>` re-entrancy guard whenever index `0` changes or the primary column is removed.
- `notify::visible` on the primary column resets visibility back to `true` if anything attempts to hide it.
- Public layout methods (`set_column_visible`, `move_column`, `apply_config`) ignore hide requests for column `0` and clamp target indices for secondary columns to `>= 1`.
- For strict drag prevention on headers, set `view.set_reorderable(false)` and reorder columns `1..` via the column-chooser popover or custom drag handlers on non-pinned headers.

### Configuration Snapshot & Restore

- `snapshot_config(&self) -> TableConfig` records current column IDs, hidden column IDs, active sort column, and sort direction.
- `apply_config(&self, cfg: &TableConfig)` always keeps the pinned column at index `0`, places known remaining columns in `1..`, appends newly added columns at the end, applies visibility only to `1..`, and restores sorting via `view.sort_by_column(...)`.

## Development Milestones

1. **Skeleton & Flat table**: Render 3-4 columns over a GObject item model in `Flat` mode with header sorting.
2. **Tree mode**: Supply child `gio::ListStore` models, verify expand/collapse, and confirm per-level sorting.
3. **Pin enforcement**: Verify column `0` survives drag reordering, `remove_column`, and `set_visible(false)` without re-entrancy warnings.
4. **Picker & config round-trip**: Toggle visibility, reorder `1..`, serialize and restore `TableConfig` (including configs that omit or relocate column `0`).
5. **Edge cases**: Test empty root stores, branches transitioning between empty and non-empty child stores, fast-scroll cell recycling, and selection lookup.

## Running the Demo

```bash
cargo run --example demo
```

To verify optional serialization support:

```bash
cargo check --all-targets --features serde
```

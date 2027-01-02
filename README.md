# `gtk4-tree-table`

A unified, configurable table and tree-table widget for Rust and GTK 4 (`gtk4 = "0.11"`, `v4_12+`, Rust `edition = "2024"`).

![TreeTable demo in Tree Mode](https://raw.githubusercontent.com/tsichevski/tree-table/main/docs/images/demo-tree.png)

*Demo in Tree Mode: expandable rows, sorted headers, hyperlink cells, selection, and live incremental search.*

![TreeTable demo in Flat Mode](https://raw.githubusercontent.com/tsichevski/tree-table/main/docs/images/demo-flat.png)

*Demo in Flat Mode: the same column definitions render the hierarchy as a flat, sortable list.*

![Column picker popover](https://raw.githubusercontent.com/tsichevski/tree-table/main/docs/images/demo-picker.png)

*Built-in column chooser (`build_column_picker`) in Flat Mode: toggle column visibility and reorder columns with the arrow buttons.*

## Why This Crate Exists

GTK 4 deprecated `GtkTreeView` and `GtkTreeStore` in version 4.10 in favor of list-model-based widgets (`gio::ListModel` + `gtk::ColumnView`). Building a reusable table that supports both flat lists and expandable hierarchies requires wiring several GTK objects in a strict sequence:

1. **`gio::ListStore`**: Holds your root `glib::Object` items.
2. **`gtk::TreeListModel`** *(tree mode only)*: Wraps each visible node in a `gtk::TreeListRow` (`passthrough = false`) to track depth, expansion state, and child stores.
3. **`gtk::SortListModel` + `gtk::TreeListRowSorter`**: Wraps `ColumnView::sorter()` in `TreeListRowSorter` in tree mode so clicking a column header sorts siblings within each parent level without flattening the tree.
4. **`gtk::SelectionModel`**: Wraps the sorted model in either `gtk::SingleSelection` or `gtk::MultiSelection`.
5. **`gtk::SignalListItemFactory` + `gtk::TreeExpander`**: Recycles row widgets (`setup` -> `bind` -> `unbind`), mounting `gtk::TreeExpander` only on column `0` in `Tree` mode.

`gtk4-tree-table` encapsulates that pipeline behind a single declarative API so callers write column definitions once and switch between flat and tree modes cleanly.

## Features

- **Unified `Flat` and `Tree` modes**: Share identical `ColumnSpec<T, Id>` definitions across `TableMode::Flat` and `TableMode::Tree`.
- **Lazy tree & paged flat data**: `TableMode::LazyTree` materializes branch children on expand and drops them on collapse; `TableMode::LazyFlat` pages through large virtual datasets with an LRU chunk cache and bounded memory.
- **Generic column IDs (`Id: ColumnId = String`)**: Use `String` by default, or pass `u32`, `i32`, or a custom `Display` `enum`.
- **Mode-scoped primary column (`index 0`)**:
  - In `TableMode::Tree`, column `0` hosts `gtk::TreeExpander` and is locked against reordering, removal, and hiding (`PinnedColumn`).
  - In `TableMode::Flat`, column `0` is unlocked and can be moved or hidden like any other column.
- **Per-cell tooltips**: Optional `tooltip_text` callback on `ColumnSpec` sets dynamic hover text whenever a cell binds a row.
- **Live search/filtering**: Per-column `search_text` extractors narrow both flat and tree tables, retain and reveal tree ancestors, and highlight matched text in labels.
- **Single and multi-row selection**: Choose `SelectionMode::Single` or `SelectionMode::Multi` via `TreeTable::with_selection` or `TreeTable::with_row_id`.
- **Domain row-ID selection & branch expansion**: Configure a row-ID extractor (`with_row_id`) to query and restore selection (`selected_row_ids`, `select_row_id`, `select_row_ids`) and tree expansion (`expanded_row_ids`, `set_expanded_row_ids`) by stable domain IDs rather than volatile row indices.
- **Full `serde` `TableMemento`**: Capture and restore column order, hidden columns, primary sort column/direction, expanded branches, selected domain row IDs, and horizontal/vertical scroll offsets (`snapshot_memento` / `apply_memento`).
- **Per-instance runtime CSS styling (`TableStyle`)**: Adjust font size (`pt`), minimum row height (`px`), and vertical cell padding (`px`) per `TreeTable` instance without affecting other `ColumnView` widgets.
- **Built-in column chooser (`build_column_picker`)**: Ready-made `gtk::Popover` for toggling column visibility and moving columns left/right.
- **Row & cell context menus (`connect_context_menu`)**: Right-click or `Menu` / `Shift+F10` presents a `gtk::PopoverMenu` for the row (and column) under the pointer, in both `Flat` and `Tree` modes.

## Searching and Filtering

Declare one or more searchable columns with `ColumnSpec::search_text`. The
closure returns the plain text to match for a row; columns without
`search_text` are neither matched nor highlighted. A row matches when **any**
searchable column contains the query as a **case-insensitive substring** (OR
across columns). Searchability belongs to the column spec, so a column hidden
with `default_visible(false)` still participates in matching.

```rust
use gtk::prelude::*;
use gtk4_tree_table::{ColumnSpec, TreeTable};

let columns = vec![
    ColumnSpec::new(
        "name",
        "Name",
        || gtk::Label::new(None).upcast(),
        |w, item: &NodeItem| {
            if let Some(label) = w.downcast_ref::<gtk::Label>() {
                label.set_label(&item.name());
            }
        },
        None,
    )
    .search_text(|item: &NodeItem| item.name()),
    // ...more columns
];

let table = TreeTable::new(root, mode, columns);

table.set_search("report");       // whitespace is trimmed
assert_eq!(table.search_query(), "report");
println!("matches: {}", table.search_match_count());
table.clear_search();             // or table.set_search("   ");
```

`TableMode::Flat` and `TableMode::LazyFlat` keep only matching rows; in
lazy flat mode the virtual dataset is scanned so unmatched virtual rows are
filtered out as well. In `TableMode::Tree`, a matching descendant keeps its
ancestor rows visible,
branches with no matching rows disappear, and ancestors are automatically
expanded to reveal matches. Clearing search restores the rows and the
expansion state that existed before search started (branches opened only for
search collapse again; branches expanded by the user stay expanded).
`search_match_count()` reports directly matching rows before ancestor
retention.

Matched ranges are highlighted inside bound cell `gtk::Label` widgets (including
the inner label of `ColumnSpec::link`) with a bold Pango weight. A searchable
column should therefore contain a label showing the matched text; cells
without labels are still filtered correctly, just not visually highlighted.
Composite cells can exclude a label or whole subtree from highlighting with
`ignore_search_highlight(&widget)` (for example, count or SKU-prefix labels):

```rust
use gtk4_tree_table::ignore_search_highlight;

let badge = gtk::Label::new(Some("x2"));
ignore_search_highlight(badge.upcast_ref());
```

Search is transient view state: it is not stored in `TableMemento` and starts
empty whenever a view is rebuilt. `apply_memento` keeps working while search is
active and clearing search reveals the full model again.

## Lazy Loading

For large datasets, use one of the lazy modes instead of materializing every row up front.

### Lazy Tree

`TableMode::LazyTree` loads child rows only when a branch is expanded and drops them when it is collapsed:

```rust
use gtk::prelude::*;
use gtk4_tree_table::{SelectionMode, TableMode, TreeTable};

let mode = TableMode::LazyTree {
    // O(1) predicate deciding whether a row shows an expander.
    has_children: Box::new(|item: &NodeItem| item.has_children()),
    // Called when the user expands a branch; returns its children model.
    load_children: Box::new(|item: &NodeItem| item.load_children()),
    // Optional traversal for live search over collapsed branches.
    // `None` limits search to currently loaded rows.
    search_children: None,
};

let table = TreeTable::with_row_id(
    root,
    mode,
    SelectionMode::Single,
    columns(),
    |item: &NodeItem| item.id(),
);
```

Pair lazy tree mode with `TreeTable::with_row_id`. Expansion state is remembered by domain row ID across collapse/re-expand cycles: `expanded_row_ids()` returns the remembered IDs (nested IDs stay remembered even while their parent branch is collapsed), and re-expanding a branch cascades into any nested branches that were previously expanded. `snapshot_memento()` / `apply_memento()` round-trip this state.

Supply `search_children` when live search should traverse collapsed branches to match and reveal them; without it, search scans only root and already loaded rows.

### Lazy Flat

`TableMode::LazyFlat` reports a virtual row count and loads fixed-size chunks on demand:

```rust
use gtk::prelude::*;
use gtk4_tree_table::{TableMode, TreeTable};

let table = TreeTable::new(
    gio::ListStore::new::<NodeItem>(), // unused by LazyFlat
    TableMode::LazyFlat {
        total_items: 50_000,
        chunk_size: 128,
        max_cached_chunks: 6,
        // Called with (offset, limit), returns up to `limit` rows from `offset`.
        load_chunk: Box::new(|offset, limit| fetch_rows(offset, limit)),
    },
    columns(),
);
```

At most `max_cached_chunks` chunks are retained; loading another chunk evicts the least-recently-used chunk and drops its GObjects. `set_virtual_len(new_total)` updates the reported row count and clears cached pages; `invalidate_virtual_cache()` drops all cached pages and notifies the view. Both are no-ops outside `LazyFlat`, and both re-apply an active search query. Incremental search filters virtual rows the same way as `TableMode::Flat`, highlighting matches and hiding unmatched rows. Client-side sorting is bypassed on virtual pages, so handle sorting in the loader/backend and refresh via these methods.

## Context Menus

Register a handler with `TreeTable::connect_context_menu`. It receives a
`ContextMenuTarget` describing the row item under the pointer (or the focused
/ selected row for keyboard triggers) and the column ID under the pointer,
and returns `Some(ContextMenu)` to present a menu or `None` to show none.
Right-clicking a row selects it (exclusively in `Single` mode); clicking
empty space reports `(None, None)`.

```rust
use gtk::prelude::*;
use gtk4_tree_table::{ContextMenu, ContextMenuTarget};

table.connect_context_menu(|target: ContextMenuTarget<'_, Node, String>| {
    let Some(item) = target.item else { return None };
    // `target.column_id` is `Some` for pointer triggers, `None` for keyboard.
    let actions = gio::SimpleActionGroup::new();
    actions.add_action_full(&gio::Action::new("inspect", None::<&str>));
    let menu = gio::Menu::new();
    menu.append_item(&gio::MenuItem::new(Some("Inspect"), Some("ctx.inspect")));
    Some(ContextMenu::with_actions(menu.upcast(), actions.upcast()))
});
```

The menu is rendered by a `gtk::PopoverMenu` anchored at the pointer (or the
focused row for keyboard triggers). When the returned menu carries an action
group, it is inserted on the view under the `"ctx"` prefix (so item targets
use `"ctx.<name>"`) and removed again when the popover closes.

## Project Layout

```text
gtk4-tree-table/
├── Cargo.toml
├── README.md
├── docs/
│   ├── images/        # README and manual screenshots
│   └── tree-table-manual.rst
├── src/
│   ├── lib.rs         # Public exports and architecture overview
│   ├── spec.rs        # TableMode, SelectionMode, ColumnSpec, TableStyle, TableMemento
│   ├── model.rs       # Flat vs Tree model/sorter/selection pipeline
│   ├── pin.rs         # Index-0 lock in Tree mode (order, removal, visibility)
│   ├── picker.rs      # Column chooser popover
│   ├── search.rs      # GTK-independent query normalization, matching, highlight ranges
│   └── widget.rs      # TreeTable<T, Id, R> controller and layout normalization
├── examples/
│   └── demo.rs        # Interactive Flat/Tree demo with mementos, tooltips, and style controls
└── tests/
    └── gtk_widget.rs  # Headless GTK 4 integration tests (self-wraps under xvfb-run, X11 backend)

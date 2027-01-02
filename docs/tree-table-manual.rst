==========================
gtk4-tree-table User Guide
==========================

``gtk4-tree-table`` provides a unified, configurable table and tree-table widget for
``gtk4-rs`` (``gtk4 = "0.11"``, feature ``v4_12`` or newer, Rust 2024 edition).
It wraps ``gtk::ColumnView`` so the same column definitions can render a flat
table (``TableMode::Flat``), an expandable hierarchy (``TableMode::Tree``), or
lazily materialized variants (``TableMode::LazyFlat`` and
``TableMode::LazyTree``).

.. image:: images/demo-tree.png
   :alt: Demo application in Tree Mode with an expanded row, sorted headers, and hyperlink cells
   :width: 100%

.. image:: images/demo-flat.png
   :alt: Demo application in Flat Mode showing the same rows as a flat sortable list
   :width: 100%

.. image:: images/demo-picker.png
   :alt: Built-in column chooser popover in Flat Mode showing visibility toggles and enabled column ordering buttons
   :width: 100%

Dependencies & Setup
--------------------

Add ``gtk4`` (with at least ``v4_12`` for ``gtk::ColumnViewCell``) and
``serde`` to ``Cargo.toml``:

.. code-block:: toml

   [dependencies]
   gtk4 = { version = "0.11", features = ["v4_12"] }
   serde = { version = "1", features = ["derive"] }

Defining a GObject Row Model
----------------------------

``gio::ListStore`` and ``gtk::PropertyExpression`` operate on ``glib::Object``
subclasses. Define your domain row type with ``mod imp`` + ``glib::wrapper!``,
exposing sortable fields as GObject properties and storing optional child
``gio::ListStore`` instances in a ``RefCell``:

.. code-block:: rust

   use std::cell::{Cell, RefCell};
   use std::sync::OnceLock;
   use gtk4 as gtk;
   use gtk::{gio, glib, prelude::*, subclass::prelude::*};

   mod imp {
       use super::*;

       #[derive(Default)]
       pub struct NodeItem {
           pub id: Cell<u64>,
           pub name: RefCell<String>,
           pub modified: Cell<i64>,
           pub children: RefCell<Option<gio::ListStore>>,
       }

       #[glib::object_subclass]
       impl ObjectSubclass for NodeItem {
           const NAME: &'static str = "MyAppNodeItem";
           type Type = super::NodeItem;
       }

       impl ObjectImpl for NodeItem {
           fn properties() -> &'static [glib::ParamSpec] {
               static PROPS: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
               PROPS.get_or_init(|| {
                   vec![
                       glib::ParamSpecUInt64::builder("id").build(),
                       glib::ParamSpecString::builder("name").build(),
                       glib::ParamSpecInt64::builder("modified").build(),
                   ]
               })
           }

           fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
               match pspec.name() {
                   "id" => self.id.get().to_value(),
                   "name" => self.name.borrow().to_value(),
                   "modified" => self.modified.get().to_value(),
                   other => unimplemented!("unknown property: {other}"),
               }
           }

           fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
               match pspec.name() {
                   "id" => self.id.set(value.get().unwrap()),
                   "name" => *self.name.borrow_mut() = value.get().unwrap(),
                   "modified" => self.modified.set(value.get().unwrap()),
                   other => unimplemented!("unknown property: {other}"),
               }
           }
       }
   }

   glib::wrapper! {
       pub struct NodeItem(ObjectSubclass<imp::NodeItem>);
   }

Declaring Columns & Tooltips
----------------------------

Describe columns with ``ColumnSpec<T, Id>``. By default ``Id`` is ``String``,
but any ``Clone + Eq + Hash + Debug + Display + 'static`` type (such as ``u32``
or an ``enum`` implementing ``Display``) can be used.

Each ``ColumnSpec::new`` call takes:

1. ``id``: Stable identifier used in ``TableMemento`` and column lookup methods.
2. ``title``: Text displayed in the column header button.
3. ``make_cell``: Closure allocating an unbound ``gtk::Widget`` once per cell slot.
4. ``bind_cell``: Closure updating the widget when bound to ``&T``.
5. ``tooltip_text``: ``Option<Box<dyn Fn(&T) -> String + 'static>>`` setting a
   dynamic hover tooltip on ``gtk::Label`` cells when bound (pass ``None`` to
   disable tooltips for that column).

.. code-block:: rust

   use gtk4 as gtk;
   use gtk::prelude::*;
   use gtk4_tree_table::ColumnSpec;

   fn make_label(xalign: f32, width_chars: i32) -> gtk::Widget {
       let clamped = width_chars.clamp(4, 8);
       gtk::Label::builder()
           .xalign(xalign)
           .width_chars(clamped)
           .max_width_chars(clamped)
           .ellipsize(gtk::pango::EllipsizeMode::End)
           .build()
           .upcast()
   }

   fn columns() -> Vec<ColumnSpec<NodeItem>> {
       let name_expr = gtk::PropertyExpression::new(
           NodeItem::static_type(),
           gtk::Expression::NONE,
           "name",
       );

       vec![
           ColumnSpec::new(
               "name",
               "Name",
               || make_label(0.0, 20),
               |w, item: &NodeItem| {
                   if let Some(label) = w.downcast_ref::<gtk::Label>() {
                       label.set_label(&item.property::<String>("name"));
                   }
               },
               Some(Box::new(|item: &NodeItem| {
                   format!("Full name: {}", item.property::<String>("name"))
               })),
           )
           .sorter(gtk::StringSorter::new(Some(name_expr))),
           ColumnSpec::new(
               "modified",
               "Modified",
               || make_label(0.0, 17),
               |w, item: &NodeItem| {
                   if let Some(label) = w.downcast_ref::<gtk::Label>() {
                       let ts = item.property::<i64>("modified");
                       let text = gtk::glib::DateTime::from_unix_local(ts)
                           .and_then(|dt| dt.format("%Y-%m-%d %H:%M"))
                           .map(|s| s.to_string())
                           .unwrap_or_else(|_| "—".to_owned());
                       label.set_label(&text);
                   }
               },
               None,
           )
           .default_visible(false),
       ]
   }

.. note::

   Give every column an ``.initial_width(px)`` baseline and mark exactly one
   column ``.expand(true)`` (the last column, by convention) if you want
   predictable interactive resizing: dragging a header border then changes
   only the column to the left of the border, while the expanding column
   absorbs the difference. See *Interactive Column Resizing* below.

Constructing ``TreeTable``
--------------------------

Three constructors cover progressively richer setups:

- ``TreeTable::new(root, mode, columns)``: Uses ``SelectionMode::Single`` and
  no domain row-ID extractor (``R = ()``).
- ``TreeTable::with_selection(root, mode, selection_mode, columns)``: Chooses
  ``SelectionMode::Single`` or ``SelectionMode::Multi``.
- ``TreeTable::with_row_id(root, mode, selection_mode, columns, row_id_fn)``:
  Attaches a domain row-ID extractor ``Fn(&T) -> R`` so selection and tree
  expansion can be saved and restored by stable domain IDs.

.. code-block:: rust

   use gtk4 as gtk;
   use gtk::{gio, prelude::*};
   use gtk4_tree_table::{SelectionMode, TableMode, TreeTable};

   let table: TreeTable<NodeItem, String, u64> = TreeTable::with_row_id(
       root_store,
       TableMode::Tree {
           children: Box::new(|item: &NodeItem| {
               item.imp().children.borrow().clone().map(|s| s.upcast())
           }),
       },
       SelectionMode::Multi,
       columns(),
       |item: &NodeItem| item.property::<u64>("id"),
   );

   // Embed `table.widget()` inside a `gtk::ScrolledWindow`.
   let scroller = gtk::ScrolledWindow::builder()
       .hexpand(true)
       .vexpand(true)
       .child(table.widget())
       .build();

In ``TableMode::Tree``, column ``0`` automatically hosts ``gtk::TreeExpander``
and is pinned against reordering, removal, and hiding. In ``TableMode::Flat``,
column ``0`` is unlocked.

Selection & Branch Expansion by Domain ID
-----------------------------------------

When constructed with ``TreeTable::with_row_id``, rows can be queried and
controlled by domain ID ``R`` regardless of active sort order or branch depth:

- ``selected_row_ids(&self) -> Vec<R>``: Returns domain IDs of all selected rows.
- ``select_row_id(&self, id: &R) -> bool``: Selects a single visible row
  matching ``id`` (clearing any prior selection) and returns ``true`` if found.
- ``select_row_ids(&self, ids: &[R]) -> usize``: Atomically replaces the
  selection with all visible rows matching ``ids`` and returns the match count.
- ``expanded_row_ids(&self) -> Vec<R>``: Returns domain IDs of all expanded
  branches in top-down pre-order.
- ``set_expanded_row_ids(&self, ids: &[R])``: Collapses branches omitted from
  ``ids`` and expands matching branches top-down in a single forward pass.

For direct GObject access without row IDs, use ``selected_item(&self) -> Option<T>``
and ``selected_items(&self) -> Vec<T>``.

Lazy Loading: ``LazyTree`` and ``LazyFlat``
-------------------------------------------

Two lazy modes avoid materializing every row up front. ``TableMode::LazyFlat``
pages through a large flat dataset with a bounded LRU cache, while
``TableMode::LazyTree`` materializes a branch's children only when the branch is
expanded and drops them again when it collapses.

Lazy Tree
^^^^^^^^^

``TableMode::LazyTree`` has three callbacks:

- ``has_children: HasChildrenFn<T>``: fast ``Fn(&T) -> bool`` predicate deciding
  whether a row is an expandable branch (and gets an expander in column ``0``).
- ``load_children: ChildrenFn<T>``: ``Fn(&T) -> Option<gio::ListModel>`` called
  when the user expands a branch; return the children model, or ``None`` for a
  leaf. The materialized children are dropped when the branch collapses.
- ``search_children: Option<ChildrenFn<T>>``: optional child traversal used
  *only* while live search is active so collapsed branches can be matched and
  revealed. When ``None``, live search scans only the root and currently loaded
  rows.

.. code-block:: rust

   use gtk4 as gtk;
   use gtk::prelude::*;
   use gtk4_tree_table::{SelectionMode, TableMode, TreeTable};

   let table = TreeTable::with_row_id(
       root,
       TableMode::LazyTree {
           has_children: Box::new(|item: &NodeItem| item.has_children()),
           load_children: Box::new(|item: &NodeItem| item.load_children()),
           search_children: None,
       },
       SelectionMode::Single,
       columns(),
       |item: &NodeItem| item.id(),
   );

Pair ``LazyTree`` with ``TreeTable::with_row_id`` so expansion state can be
remembered by domain row ID. Nested branch IDs persist across collapse and
re-expand cycles: ``expanded_row_ids()`` returns the remembered IDs (nested IDs
remain remembered even while an ancestor is collapsed, and may not be in
visible-row order), and re-expanding an ancestor reloads the branch and cascades
into any remembered nested branches. ``set_expanded_row_ids(&ids)`` replaces
the remembered expansion state, and ``TableMemento`` snapshots restore it via
``apply_memento``.

Lazy Flat
^^^^^^^^^

``TableMode::LazyFlat`` reports a virtual row count up front and loads
fixed-size pages on demand:

- ``total_items: u32``: number of virtual rows reported to GTK.
- ``chunk_size: u32``: rows loaded per page.
- ``max_cached_chunks: usize``: maximum number of pages retained in memory;
  loading another page evicts the least-recently-used page and drops its
  ``GObject``s.
- ``load_chunk: LoadChunkFn<T>``: ``Fn(u32, u32) -> Vec<T>`` called with
  ``(offset, limit)`` to fetch up to ``limit`` rows starting at ``offset``.

.. code-block:: rust

   use gtk4 as gtk;
   use gtk::{gio, prelude::*};
   use gtk4_tree_table::{TableMode, TreeTable};

   let table = TreeTable::new(
       gio::ListStore::new::<NodeItem>(), // unused by LazyFlat
       TableMode::LazyFlat {
           total_items: 50_000,
           chunk_size: 128,
           max_cached_chunks: 6,
           load_chunk: Box::new(|offset, limit| fetch_rows(offset, limit)),
       },
       columns(),
   );

Two methods keep the virtual model in sync with backend changes (both are
no-ops outside ``LazyFlat``):

- ``set_virtual_len(total_items)``: updates the reported row count, drops all
  cached pages, and notifies observers. ``selection().n_items()`` reflects the
  new count.
- ``invalidate_virtual_cache()``: drops all cached pages and emits a
  whole-range change so the view reloads visible rows on demand.

Incremental search scans the virtual dataset, hides unmatched rows, and
highlights matched text just like ``TableMode::Flat``. Both
``set_virtual_len()`` and ``invalidate_virtual_cache()`` re-apply an active
query. Client-side sorting is bypassed on virtual pages; perform sorting in
the backend/loader and refresh the table via these methods.

Row & Cell Context Menus
------------------------

Register a handler with ``TreeTable::connect_context_menu``. It is invoked
for a secondary (right) mouse click or for the ``Menu`` / ``Shift+F10``
keys, and receives a ``ContextMenuTarget<'a, T, Id>``:

- ``item`` — the row under the pointer, unwrapped from ``gtk::TreeListRow``
  in ``TableMode::Tree``; for keyboard triggers, the focused (or first
  selected) row. ``None`` on empty space below the last row.
- ``column_id`` — the identifier of the column under the pointer, if
  resolvable; ``None`` for keyboard triggers or empty space.

Return ``Some(ContextMenu)`` to present a menu or ``None`` to show none.
A ``ContextMenu`` wraps a ``gio::MenuModel`` plus an optional
``gio::ActionGroup`` (``ContextMenu::new`` / ``ContextMenu::with_actions``,
with ``From`` implementations for ``gio::MenuModel``, ``gio::Menu``, and
``(M, A)`` pairs). When an action group is present it is inserted on the
underlying ``gtk::ColumnView`` under the ``"ctx"`` prefix, so menu item
targets use ``"ctx.<name>"``; the group and the popover are removed again
when the popover closes. The popover is anchored at the pointer (or at the
focused row's bounds for keyboard triggers), behaves identically in
``TableMode::Flat`` and ``TableMode::Tree`` (including while live search
filtering is active), and works with both selection modes. Right-clicking
an unselected row selects it first; in ``SelectionMode::Single`` that
selection is exclusive.

.. code-block:: rust

   table.connect_context_menu(|target: ContextMenuTarget<'_, Item, String>| {
       let Some(item) = target.item else { return None };
       let actions = gio::SimpleActionGroup::new();
       actions.add_action_full(&gio::Action::new("inspect", None::<&str>));
       let menu = gio::Menu::new();
       menu.append_item(&gio::MenuItem::new(Some("Inspect"), Some("ctx.inspect")));
       Some(ContextMenu::with_actions(menu.upcast(), actions.upcast()))
   });

.. note::

   Avoid capturing the ``TreeTable`` handle itself in the handler. The
   handler is stored in the table's own state, so a strong capture forms an
   ``Rc`` reference cycle (handler → table → inner state → handler) and the
   table — including its per-instance CSS provider — is never dropped. Call
   ``table.downgrade()`` and upgrade the returned ``WeakTreeTable`` inside
   the callback instead. The same rule applies to handlers you connect to
   ``table.selection()`` or ``table.widget()`` yourself, and to action
   groups registered through ``ContextMenu::with_actions``.

Persisting View State with ``TableMemento``
-------------------------------------------

``TableMemento<Id, R>`` derives ``serde::Serialize`` and ``serde::Deserialize``
and captures the complete user view state:

- ``column_order: Vec<Id>``
- ``hidden_columns: Vec<Id>``
- ``column_widths: Vec<(Id, i32)>`` (explicit ``fixed-width`` pixels for resized columns)
- ``sort_column: Option<Id>`` and ``sort_ascending: bool``
- ``expanded_rows: Vec<R>``
- ``selected_rows: Vec<R>``
- ``hadjustment: f64`` and ``vadjustment: f64``

.. code-block:: rust

   // Capture current layout, column widths, sort, expansion, selection, and scroll offsets:
   let memento = table.snapshot_memento();
   let json = serde_json::to_string_pretty(&memento)?;

   // Later, restore into a freshly populated table:
   let restored: gtk4_tree_table::TableMemento<String, u64> = serde_json::from_str(&json)?;
   table.apply_memento(&restored);

``apply_memento`` reconciles unknown or missing column IDs safely via
``normalize_layout``, enforces column-``0`` pinning in ``Tree`` mode, restores
``fixed-width`` from ``column_widths`` (falling back to each column's
``initial_width`` when the memento carries no width for it), re-applies the
active ``TableWidth`` policy so the sole-expander rule holds after restore,
expands saved branches top-down before selecting ``selected_rows``, and
restores ``hadjustment`` / ``vadjustment`` only once GTK has allocated the
view, updated the adjustments for the restored expansion state, and each
adjustment reports a real ``page_size``. Scroll restoration polls with a
short ``timeout_add_local_once`` until each axis reports the same
``(upper, page_size)`` on consecutive polls and the restored value sticks
(bounded retries, so a never-realized view does not poll forever), because
an early tick can fire before allocation or before a tree expansion/collapse
updates the vertical extent, causing the clamp to use a stale upper bound.

Table Width: ``TableWidth`` and ``set_table_width``
----------------------------------------------------

``TreeTable::set_table_width`` configures only the underlying
``gtk::ColumnView`` and its columns; it never touches a parent
``gtk::ScrolledWindow``. The caller owns the scroller and must size it to
match, otherwise the viewport keeps the ``ColumnView``'s natural width and
stretches across the pane.

- ``TableWidth::Expand`` (default): ``hexpand = true``, ``halign = Fill``,
  ``width_request = -1`` on the view, and the sole-expander rule is applied
  to the columns (see *Interactive Column Resizing* below). The table fills
  the pane through that one absorbing column; the other columns keep their
  widths and shrink (ellipsizing cell text) instead of overflowing.
- ``TableWidth::Fixed(px)``: ``hexpand = false``, ``halign = Start``,
  ``width_request = px`` on the view, and the same sole-expander rule is
  applied, so the view scrolls horizontally inside its fixed box instead
  of stretching the pane.

Cell ``gtk::Label`` minimums matter: ``width_chars`` floors a column's
width, so keep it small (``4..=8``; ``ColumnSpec::link`` clamps to this
range) or the sum of column minimums exceeds the window and forces
horizontal scrolling even in ``Expand`` mode. For ordinary cell labels, leave ``max_width_chars`` unset (as
``ColumnSpec::link`` does): the natural width then follows the cell text,
and an ``initial_width`` baseline plus the expander column's surplus
distribution keeps the table in the pane. Capping ``max_width_chars`` to the
same clamped value as ``width_chars`` instead allocates the label only that
capped natural width regardless of the column's width, so longer text —
typically the file names revealed in expanded rows, while their parents'
short names fit the cap — is ellipsized even in a wide column.

.. code-block:: rust

   // Caller-owned scroller: cap the viewport with min/max_content_width.
   // width_request alone only sets a minimum, so without max_content_width
   // the scroller still grows to the ColumnView's natural width.
   fn apply_width_policy(table: &TreeTable<...>, scroller: &gtk::ScrolledWindow, width: TableWidth) {
       table.set_table_width(width);
       scroller.set_propagate_natural_width(false);
       match width {
           TableWidth::Expand => {
               scroller.set_hexpand(true);
               scroller.set_halign(gtk::Align::Fill);
               scroller.set_min_content_width(-1);
               scroller.set_max_content_width(-1);
               scroller.set_width_request(-1);
           }
           TableWidth::Fixed(px) => {
               let px = px.max(1);
               scroller.set_hexpand(false);
               scroller.set_halign(gtk::Align::Start);
               scroller.set_min_content_width(px);
               scroller.set_max_content_width(px);
               scroller.set_width_request(px);
           }
       }
   }

Interactive Column Resizing
---------------------------

Interactive resizing is provided by GTK: dragging a column header's right
border sets that column's ``fixed_width``. What happens to the *other*
columns depends entirely on how the columns were configured, so
``gtk4-tree-table`` uses a single predictable model:

1. **Every column gets an ``initial_width`` baseline.** ``ColumnSpec::initial_width(px)``
   applies ``fixed_width = px`` at construction. A baseline is not a lock:
   it is the width the column returns to when no saved memento overrides it,
   and the starting point from which drags move it.
2. **Exactly one column expands.** ``set_table_width`` honours the
   ``ColumnSpec::expand`` flags, but if none is set it expands the last
   registered column. Leftover horizontal space therefore has exactly one
   destination instead of being split proportionally across every column.
3. **Dragging a border moves only the left column.** The column to the left
   of the border takes the new ``fixed_width``; columns to the right keep
   their widths and simply shift. The expanding column absorbs the delta:
   dragging a border left widens it, dragging right narrows it. When the
   expanding column reaches its minimum width, the viewport scrolls
   horizontally instead of squeezing further.

.. code-block:: rust

   // Baselines for every column; only the last column expands.
   ColumnSpec::new("name", "Name", make_cell, bind_cell)
       .initial_width(180),
   ColumnSpec::new("kind", "Type", make_cell, bind_cell)
       .initial_width(100),
   // ...
   ColumnSpec::new("last_accessed", "Last Accessed", make_cell, bind_cell)
       .initial_width(130)
       .expand(true),

Without ``initial_width`` values, columns with no ``fixed_width`` are
auto-sized from content and GTK distributes slack across all expanding
columns on every allocation pass, so a drag appears to resize several
columns at once. Setting a baseline on every column is what makes a drag
meaningful, and it is also what makes memento restore work: ``snapshot_memento``
records every column's current ``fixed_width``, and ``apply_memento``
restores those widths (falling back to ``initial_width``) and re-applies the
sole-expander rule, so the layout after restore behaves exactly like the
layout before it was saved.

The demo follows this model: its ``INITIAL_WIDTHS`` table gives all nine
columns baselines summing to ~960 px against the 980 px window, so the
table fills the pane on first show, and only ``last_accessed`` expands.

Searching and Filtering
-----------------------

Add live filtering by declaring one or more searchable columns with
``ColumnSpec::search_text``. The closure returns the plain searchable text of a
row for that column; the column may still display a different label.

.. code-block:: rust

   use gtk4_tree_table::ColumnSpec;

   let name_column = ColumnSpec::new(
       "name",
       "Name",
       make_cell,
       |w, item: &NodeItem| {
           if let Some(label) = w.downcast_ref::<gtk::Label>() {
               label.set_label(&item.property::<String>("name"));
           }
       },
       None,
   )
   .search_text(|item: &NodeItem| item.property::<String>("name"));

   let notes_column = ColumnSpec::new(
       "notes",
       "Notes",
       make_cell,
       bind_notes,
       None,
   )
   .search_text(|item: &NodeItem| item.property::<String>("notes"))
   .default_visible(false);

Columns without ``search_text`` are neither matched nor highlighted.
Multiple searchable columns are OR-ed: a row matches when any searchable
column contains the query as a **case-insensitive substring**. There is no
multi-term, field, regex, or fuzzy syntax. Searchability is attached to the
column spec, so hidden columns remain searchable.

Control the query on ``TreeTable``:

.. code-block:: rust

   table.set_search("report"); // surrounding whitespace is trimmed
   assert_eq!(table.search_query(), "report");
   let matched = table.search_match_count();
   table.clear_search();       // equivalent to set_search("") / whitespace-only

- ``set_search(query)`` replaces the active query. Empty or whitespace-only
  input clears search.
- ``clear_search()`` clears the query and restores the unfiltered model.
- ``search_query()`` returns the normalized (trimmed) active query, or ``""``
  when search is inactive.
- ``search_match_count()`` returns the number of rows that directly matched
  before ancestor retention in tree mode (``0`` when search is inactive).

``TableMode::Flat`` and ``TableMode::LazyFlat`` keep only matching rows (for
lazy flat tables the virtual dataset is scanned). In ``TableMode::Tree``, a
matching descendant retains its ancestor rows, branches with no matching rows
are hidden, and ancestors are automatically expanded so matches under
collapsed branches become visible. Clearing search restores the rows and the
pre-search expansion state: branches expanded by the user stay expanded, while
branches opened only for search collapse again. Selection follows GTK's
filtered model: visible selected rows keep their selection; rows hidden by the
query are not specially preserved.

Matched ranges are highlighted in bound cell ``gtk::Label`` widgets (including
the inner label of ``ColumnSpec::link``) using a bold Pango attribute. The
highlight is recomputed on query changes and cleared when search ends, and
recycled cell widgets do not retain stale highlights. A searchable cell should
contain a label showing the matched text for visual highlighting; cells
without labels are still filtered correctly. To exclude a label or an entire
subtree in a composite cell, for example a count badge or SKU prefix, mark it
with ``ignore_search_highlight``:

.. code-block:: rust

   use gtk4_tree_table::ignore_search_highlight;

   ignore_search_highlight(prefix_label.upcast_ref());
   // Or mark a container to exclude every descendant label:
   ignore_search_highlight(badge_box.upcast_ref());

Search state is transient: it is not stored in ``TableMemento`` and starts
empty whenever a view is rebuilt. ``snapshot_memento`` / ``apply_memento``
continue to work while a search is active, and clearing search reveals the
full model again.

Per-Instance Styling with ``TableStyle``
----------------------------------------

``TableStyle`` applies scoped CSS rules (``columnview.tree-table-<n>``) to a
single ``TreeTable`` instance via ``gtk::CssProvider`` and removes the
provider automatically when the ``TreeTable`` is dropped:

.. code-block:: rust

   use gtk4_tree_table::TableStyle;

   table.set_style(&TableStyle {
       font_size_pt: Some(11.0),
       row_min_height: Some(28),
       cell_vertical_padding: Some(2),
   });

   // Reset back to the active GTK theme defaults:
   table.set_style(&TableStyle::default());

Column Chooser Popover
----------------------

Attach ``build_column_picker(&table)`` to a ``gtk::MenuButton`` to let users
toggle visibility and reorder columns interactively:

.. code-block:: rust

   let columns_button = gtk::MenuButton::builder()
       .label("Columns")
       .popover(&gtk4_tree_table::build_column_picker(&table))
       .build();

Testing
-------

.. code-block:: bash

   # Pure-Rust unit tests (layout normalization, CSS rendering, search helpers)
   cargo test --lib

   # Headless GTK 4 integration tests. The test binary re-executes itself
   # under ``xvfb-run -a`` when available, forcing the X11 backend and
   # dropping ``WAYLAND_DISPLAY`` so it really runs in the virtual display
   # (even on Wayland hosts); only when Xvfb is unavailable does it fall
   # back to an existing ``DISPLAY`` or ``WAYLAND_DISPLAY``.
   cargo test --test gtk_widget

   # Or force the virtual-display wrapper explicitly:
   G_DEBUG=fatal-criticals xvfb-run -a cargo test --test gtk_widget

=====================
tree-table User Guide
=====================

``tree-table`` provides a unified, configurable table and tree-table widget for
``gtk4-rs`` (``gtk4 = "0.11"``, feature ``v4_12`` or newer, Rust 2024 edition).
It wraps ``gtk::ColumnView`` so the same column definitions can render either a
flat table (``TableMode::Flat``) or an expandable hierarchy
(``TableMode::Tree``).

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
   use tree_table::ColumnSpec;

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

   Avoid setting ``.expand(true)`` on a single column if you want users to
   resize that column interactively: GTK distributes all remaining horizontal
   slack across expanding columns on every allocation pass.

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
   use tree_table::{SelectionMode, TableMode, TreeTable};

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
   let restored: tree_table::TableMemento<String, u64> = serde_json::from_str(&json)?;
   table.apply_memento(&restored);

``apply_memento`` reconciles unknown or missing column IDs safely via
``normalize_layout``, enforces column-``0`` pinning in ``Tree`` mode, restores
``fixed-width`` on resized columns (resetting unresized columns to ``-1``),
expands saved branches top-down before selecting ``selected_rows``, and defers
``hadjustment`` / ``vadjustment`` restoration by one main-loop idle tick so
``gtk::ListView`` finishes measuring rows before clamping scroll bounds.

Table Width: ``TableWidth`` and ``set_table_width``
----------------------------------------------------

``TreeTable::set_table_width`` configures only the underlying
``gtk::ColumnView`` and its columns; it never touches a parent
``gtk::ScrolledWindow``. The caller owns the scroller and must size it to
match, otherwise the viewport keeps the ``ColumnView``'s natural width and
stretches across the pane.

- ``TableWidth::Expand`` (default): ``hexpand = true``, ``halign = Fill``,
  ``width_request = -1`` on the view, and ``expand = true`` on every column
  without an explicit user-resized ``fixed_width``. Columns share the pane
  width and shrink (ellipsizing cell text) instead of overflowing.
- ``TableWidth::Fixed(px)``: ``hexpand = false``, ``halign = Start``,
  ``width_request = px`` on the view, and each column's configured
  ``ColumnSpec::expand`` flag is restored.

Cell ``gtk::Label`` minimums matter: ``width_chars`` floors a column's
width, so keep it small (``4..=8``; ``ColumnSpec::link`` clamps to this
range) or the sum of column minimums exceeds the window and forces
horizontal scrolling even in ``Expand`` mode. ``width_chars`` alone is not
enough — a column's natural width still follows the longest cell text, and
``expand`` only distributes surplus space. Set ``max_width_chars`` to the
same clamped value so the label's natural width is capped and columns can
shrink to fit the pane (overflowing text ellipsizes instead).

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

Per-Instance Styling with ``TableStyle``
----------------------------------------

``TableStyle`` applies scoped CSS rules (``columnview.tree-table-<n>``) to a
single ``TreeTable`` instance via ``gtk::CssProvider`` and removes the
provider automatically when the ``TreeTable`` is dropped:

.. code-block:: rust

   use tree_table::TableStyle;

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
       .popover(&tree_table::build_column_picker(&table))
       .build();

Testing
-------

.. code-block:: bash

   # Pure-Rust unit tests (layout normalization & CSS rendering)
   cargo test --lib

   # Headless GTK 4 integration tests
   G_DEBUG=fatal-criticals xvfb-run -a cargo test --test gtk_widget

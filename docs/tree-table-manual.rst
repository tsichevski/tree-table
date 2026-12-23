=======================
tree-table User Manual
=======================

``tree-table`` provides a unified configurable table widget built on
``gtk::ColumnView`` (``gtk4 = "0.11"``, feature ``v4_12``) for Rust
``edition = "2024"``. It supports both flat single-level tables
(``TableMode::Flat``) and hierarchical tree tables (``TableMode::Tree``)
using a single column definition list.

Setup and Dependencies
----------------------

Add ``tree-table`` (or copy its modules) alongside ``gtk4`` with at least
the ``v4_12`` feature enabled for ``gtk::ColumnViewCell``:

.. code-block:: toml

   [package]
   name = "my-app"
   version = "0.1.0"
   edition = "2024"
   rust-version = "1.100"

   [dependencies]
   gtk = { package = "gtk4", version = "0.11", features = ["v4_12"] }
   tree-table = { path = "../tree-table", features = ["serde"] }

Enable the optional ``serde`` feature when persisting ``TableConfig``
values to JSON, TOML, or another serde-supported format.

Defining a GObject Row Model
----------------------------

GTK 4 list models (``gio::ListStore``, ``gtk::TreeListModel``,
``gtk::SortListModel``) operate on ``glib::Object`` subclasses and read
sortable fields through ``gtk::PropertyExpression``. Store mutable fields
in ``RefCell`` or ``Cell`` inside ``mod imp`` and expose an optional child
``gio::ListStore`` for branch rows in ``TableMode::Tree``:

.. code-block:: rust

   use std::cell::{Cell, RefCell};
   use std::sync::OnceLock;

   use gtk4 as gtk;
   use gtk::{gio, glib, prelude::*, subclass::prelude::*};

   mod imp {
       use super::*;

       #[derive(Default)]
       pub struct NodeItem {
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
                       glib::ParamSpecString::builder("name").build(),
                       glib::ParamSpecInt64::builder("modified").build(),
                   ]
               })
           }

           fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
               match pspec.name() {
                   "name" => self.name.borrow().to_value(),
                   "modified" => self.modified.get().to_value(),
                   other => unimplemented!("unknown property: {other}"),
               }
           }

           fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
               match pspec.name() {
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

   impl NodeItem {
       pub fn new(name: &str, modified: i64, children: Option<gio::ListStore>) -> Self {
           let obj: Self = glib::Object::builder()
               .property("name", name)
               .property("modified", modified)
               .build();
           *obj.imp().children.borrow_mut() = children;
           obj
       }

       pub fn name(&self) -> String {
           self.property("name")
       }

       pub fn modified(&self) -> i64 {
           self.property("modified")
       }

       pub fn children(&self) -> Option<gio::ListStore> {
           self.imp().children.borrow().clone()
       }
   }

Choosing Column Identifiers
---------------------------

``ColumnSpec<T, Id>``, ``TableConfig<Id>``, ``ColumnEntry<Id>``,
``PinnedColumn<Id>``, and ``TreeTable<T, Id>`` default ``Id`` to
``String``. Any type implementing ``ColumnId``
(``Clone + Eq + Hash + Debug + 'static``) works without changing the GTK
layer:

.. list-table::
   :header-rows: 1

   * - Identifier Type
     - Strengths
     - Trade-Offs
   * - ``String`` (default)
     - Human-readable in serialized configs; tolerant of schema additions
     - Heap allocation per identifier copy
   * - ``u32`` or ``i32``
     - ``Copy`` and compact in memory
     - Saved configs break if numeric IDs are renumbered later
   * - Custom ``enum``
     - Exhaustive compile-time checking; ``Copy`` and self-documenting
     - Requires deriving ``Serialize`` / ``Deserialize`` when persisting



Choosing Row Identifiers
------------------------

TreeTable<T, Id, R> defaults R to () (no row ID extraction).
Any type implementing RowId (Clone + Eq + Hash + Debug + 'static)
works without changing the GTK layer; the type is used to identify rows
by stable ID, enabling selected_row_ids(), select_row_id(), and
select_row_ids().

.. list-table::
  :header-rows: 1

  * - Identifier Type
    - Strengths
    - Trade-Offs
  * - () (default)
    - No row ID extraction; selection is by position only
    - Simpler code when row-level selection isn't needed
  * - u32 or i32
    - Compact in memory; fast comparison
    - Saved configs break if numeric IDs are renumbered later
  * - Custom ``enum``
    - Exhaustive compile-time checking; ``Copy`` and self-documenting
    - Requires deriving Serialize / Deserialize when persisting

Declaring Columns and Sorters
-----------------------------

Describe each column once with ``ColumnSpec::new``. Annotate the second
closure parameter (``item: &NodeItem``) so ``rustc`` knows ``T`` before
resolving method calls inside the binder closure. Avoid setting
``.expand(true)`` solely on column ``0`` if users need to drag-resize
column ``0`` freely.

For date or timestamp columns, store Unix epoch seconds as an ``i64``
property, attach ``gtk::NumericSorter`` for chronological sorting, and
format the timestamp for display inside ``bind_cell``:

.. code-block:: rust

   use gtk4 as gtk;
   use gtk::prelude::*;
   use tree_table::ColumnSpec;

   #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
   enum ColId {
       Name,
       Modified,
   }

   fn make_label(width_chars: i32) -> gtk::Widget {
       gtk::Label::builder()
           .xalign(0.0)
           .width_chars(width_chars)
           .ellipsize(gtk::pango::EllipsizeMode::End)
           .build()
           .upcast()
   }

   fn build_columns() -> Vec<ColumnSpec<NodeItem, ColId>> {
       let name_expr = gtk::PropertyExpression::new(
           NodeItem::static_type(),
           gtk::Expression::NONE,
           "name",
       );
       let modified_expr = gtk::PropertyExpression::new(
           NodeItem::static_type(),
           gtk::Expression::NONE,
           "modified",
       );

       vec![
           ColumnSpec::new(
               ColId::Name,
               "Name",
               || make_label(20),
               |w, item: &NodeItem| {
                   if let Some(label) = w.downcast_ref::<gtk::Label>() {
                       label.set_label(&item.name());
                   }
               },
           )
           .sorter(gtk::StringSorter::new(Some(name_expr))),
           ColumnSpec::new(
               ColId::Modified,
               "Modified",
               || make_label(17),
               |w, item: &NodeItem| {
                   if let Some(label) = w.downcast_ref::<gtk::Label>() {
                       let formatted = gtk::glib::DateTime::from_unix_local(item.modified())
                           .and_then(|dt| dt.format("%Y-%m-%d %H:%M"))
                           .map(|s| s.to_string())
                           .unwrap_or_else(|_| "-".to_owned());
                       label.set_label(&formatted);
                   }
               },
           )
           .sorter(gtk::NumericSorter::new(Some(modified_expr))),
       ]
   }

Constructing Tree and Flat Tables
---------------------------------

Pass ``TableMode::Tree`` for hierarchical data or ``TableMode::Flat`` for a
plain table. Use ``TreeTable::new`` for ``SelectionMode::Single``, or
``TreeTable::with_selection`` to choose ``SelectionMode::Multi``:

.. code-block:: rust

   use tree_table::{SelectionMode, TableMode, TreeTable, build_column_picker};

   let tree_table: TreeTable<NodeItem, ColId> = TreeTable::with_selection(
       root_store,
       TableMode::Tree {
           children: Box::new(|node: &NodeItem| node.children().map(|s| s.upcast())),
       },
       SelectionMode::Multi,
       build_columns(),
   );

   let scroller = gtk::ScrolledWindow::builder()
       .hexpand(true)
       .vexpand(true)
       .child(tree_table.widget())
       .build();

   let menu_button = gtk::MenuButton::builder()
       .label("Columns")
       .popover(&build_column_picker(&tree_table))
       .build();

Mode differences for column ``0``:

* In ``TableMode::Tree``, column ``0`` wraps its cell widget inside
  ``gtk::TreeExpander`` and installs ``PinnedColumn``. Column ``0`` stays
  visible at position ``0``, cannot be removed or hidden, and appears
  checked and insensitive inside ``build_column_picker``.
* In ``TableMode::Flat``, no expander or pin is installed. Every column,
  including column ``0``, can be reordered across ``0..`` and hidden.

Reading Selection State
-----------------------

Connect to ``selection-changed`` on ``table.selection()``, which works in
both ``Single`` and ``Multi`` selection modes. ``selected_item()`` and
``selected_items()`` unwrap ``gtk::TreeListRow`` automatically in tree
mode:

.. code-block:: rust

   let table_ref = tree_table.clone();
   tree_table
       .selection()
       .connect_selection_changed(move |_, _, _| {
           let names: Vec<String> = table_ref
               .selected_items()
               .into_iter()
               .map(|item| item.name())
               .collect();
           println!("Selected: {names:?}");
       });

Persisting and Restoring Layout Configuration
---------------------------------------------

Capture the user's column order, hidden columns, and primary sort column
with ``snapshot_config()``, and restore it later with ``apply_config()``:

.. code-block:: rust

   use tree_table::TableConfig;

   let saved: TableConfig<ColId> = tree_table.snapshot_config();
   tree_table.apply_config(&saved);

``apply_config()`` normalizes the configuration through
``normalize_layout()`` before touching GTK widgets:

* Drops unknown column IDs and duplicate entries.
* Appends newly added columns not listed in ``saved.column_order``.
* In ``TableMode::Tree``, forces the pinned column ID back to index ``0``
  and removes it from ``hidden_columns``.
* In ``TableMode::Flat``, honors the requested order and visibility for
  all columns including index ``0``.

Running Tests and Diagnostics
-----------------------------

Run pure-Rust layout normalization unit tests without a display server:

.. code-block:: bash

   cargo test --lib
   cargo check --all-targets --features serde

Run headless GTK integration tests and the interactive demo with
``G_DEBUG=fatal-criticals`` so any GLib warning or critical fails fast:

.. code-block:: bash

   G_DEBUG=fatal-criticals xvfb-run -a cargo test --test gtk_widget
   G_DEBUG=fatal-criticals cargo run --example demo

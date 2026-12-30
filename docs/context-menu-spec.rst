=========================================================
Task Specification: Row & Cell Context Menus (``v0.2.0``)
=========================================================

:Crate: ``gtk4-tree-table``
:Target Version: ``0.2.0``
:Status: Implemented

.. contents:: Table of Contents
   :depth: 2
   :local:

Goal & Scope
============

Add first-class support for contextual menus on ``TreeTable<T, Id, R>`` triggered
by mouse secondary-click (right-click) or keyboard context-menu keys (``Menu``
or ``Shift+F10``).

The implementation must satisfy the following constraints:

* Follow ``gtk4-tree-table``'s existing zero-``unsafe``, declarative GObject
  patterns.
* Work identically in ``TableMode::Flat`` and ``TableMode::Tree`` (including
  while live search filtering is active).
* Support both ``SelectionMode::Single`` and ``SelectionMode::Multi``.
* Clean up popover parents and action groups deterministically so running under
  ``G_DEBUG=fatal-criticals`` emits zero GTK warnings or criticals.

Public API Design
=================

Context Target Descriptor (``src/spec.rs``)
-------------------------------------------

Define a lightweight descriptor struct representing what the user invoked the
context menu on:

.. code-block:: rust

   /// Target context passed to a [`crate::TreeTable`] context-menu handler.
   #[derive(Debug, Clone, PartialEq, Eq)]
   pub struct ContextMenuTarget<'a, T, Id> {
       /// The row item under the pointer (or the focused/selected row when
       /// triggered via keyboard), unwrapped from `gtk::TreeListRow` in
       /// [`crate::TableMode::Tree`].
       ///
       /// `None` when the user clicks on empty space below the last row.
       pub item: Option<&'a T>,

       /// The identifier of the column under the pointer, if resolvable;
       /// `None` when triggered via keyboard or on empty space.
       pub column_id: Option<&'a Id>,
   }

Menu Specification Return Type (``src/spec.rs``)
------------------------------------------------

Support standard GIO ``MenuModel`` menus—the idiomatic GTK 4 mechanism for
``gtk::PopoverMenu`` paired with ``gio::SimpleActionGroup``:

.. code-block:: rust

   /// Menu specification returned by a context-menu callback.
   pub struct ContextMenu {
       /// Declarative GIO menu model rendered by `gtk::PopoverMenu`.
       pub model: gio::MenuModel,

       /// Optional action group inserted on the popover/view under the `"ctx"`
       /// action prefix.
       pub actions: Option<gio::ActionGroup>,
   }

Provide ``From`` implementations for ``gio::MenuModel`` (and concrete
``gio::Menu``) as well as ``(gio::MenuModel, gio::SimpleActionGroup)`` so simple
callers can return a menu directly without boilerplate.

``TreeTable`` Registration Method (``src/widget.rs``)
-----------------------------------------------------

Add the callback registration method on
``impl<T: glib::object::IsA<glib::Object>, Id: ColumnId, R: RowId> TreeTable<T, Id, R>``:

.. code-block:: rust

   /// Registers a callback invoked when the user requests a context menu via
   /// secondary mouse click (right-click) or keyboard (`Menu` / `Shift+F10`).
   ///
   /// If the callback returns `Some(menu)`, a `gtk::PopoverMenu` is anchored at
   /// the pointer coordinates (or focused row bounds for keyboard triggers) and
   /// presented. Returning `None` suppresses the popover.
   pub fn connect_context_menu<F, M>(&self, f: F)
   where
       F: Fn(ContextMenuTarget<'_, T, Id>) -> Option<M> + 'static,
       M: Into<ContextMenu>,

Behavioral & Interaction Requirements
=====================================

Pointer Trigger (``gtk::GestureClick``)
---------------------------------------

* Attach a ``gtk::GestureClick`` configured with
  ``button = gtk::gdk::BUTTON_SECONDARY`` (button ``3``) in
  ``gtk::PropagationPhase::Capture`` on ``self.inner.view``
  (``gtk::ColumnView``).
* On ``pressed(n_press == 1, x, y)``:

  1. Resolve the widget under ``(x, y)`` via
     ``view.pick(x, y, gtk::PickFlags::DEFAULT)`` and walk ancestor widgets up
     to ``view``.
  2. **Header exclusion**: Ignore clicks whose picked widget chain belongs to
     the ``ColumnView`` column header row so header clicks are not treated as
     empty-area row clicks.
  3. **Row resolution**: Locate the row widget and its bound ``T`` item
     (unwrapping ``gtk::TreeListRow`` in ``TableMode::Tree``).
  4. **Selection synchronization**:

     * If the right-clicked row is **not** currently selected, select it
       exclusively (``selection.select_item(pos, true)``), matching standard
       desktop table and file-manager behavior.
     * If the right-clicked row **is already** part of a multi-selection
       (``SelectionMode::Multi``), preserve the existing multi-selection so
       bulk actions (e.g., operating on all selected rows) remain intact.
     * If ``(x, y)`` is below all rows (``item == None``), leave the current
       selection unchanged.

  5. **Column resolution**: Match the picked cell's ancestor column widget
     against ``self.inner.columns`` to resolve ``Option<&Id>``.
  6. Anchor the ``gtk::PopoverMenu`` at
     ``gdk::Rectangle::new(x as i32, y as i32, 1, 1)`` on ``view``.

Keyboard Trigger (``gtk::EventControllerKey``)
----------------------------------------------

* Handle ``gdk::Key::Menu`` or ``gdk::Key::F10`` with
  ``gdk::ModifierType::SHIFT_MASK``.
* Resolve the currently focused row widget (via ``view.focus_child()``) or fall
  back to the primary selected row position (``SingleSelection::selected()`` or
  the first selected index in ``MultiSelection``).
* Set ``column_id = None`` (or the focused cell's column if a cell widget holds
  keyboard focus).
* Anchor the ``gtk::PopoverMenu`` on the resolved row widget bounds (or near the
  top-left of ``view`` if no row is focused or selected).
* Return ``glib::Propagation::Stop`` when a popover is presented.

Popover Lifecycle & Cleanup
---------------------------

* Parent the ``gtk::PopoverMenu`` to ``self.inner.view`` via
  ``popover.set_parent(&self.inner.view)``.
* Store the active ``Option<gtk::PopoverMenu>`` inside ``TreeTableInner``:

  * Opening a new context menu closes and unparents any previously active
    popover first.
  * In ``popover.connect_closed(...)``, unparent the popover and clear any
    inserted ``"ctx"`` action group
    (``view.insert_action_group("ctx", gio::ActionGroup::NONE)``) so GTK never
    emits ``GtkPopover ... still has a parent`` warnings on widget teardown.

* Implement ``Drop`` on ``TreeTableInner`` to unparent any open popover before
  ``gtk::ColumnView`` is finalized.

Compatibility with Existing Features
------------------------------------

* **Tree Mode & Live Search**: Unwrap ``gtk::TreeListRow::item()`` identically
  to ``connect_row_activated`` so ``ContextMenuTarget.item`` is always
  ``Option<&T>`` even when ``set_search(...)`` is active.
* **Column Reordering & Hiding**: Resolve ``column_id`` against the live
  ``self.inner.columns`` entries so reported ``Id`` values remain accurate
  after column drag-and-drop or ``build_column_picker`` changes.

Implementation Plan
===================

.. list-table::
   :header-rows: 1
   :widths: 28 72

   * - File
     - Planned Changes
   * - ``src/spec.rs``
     - Add ``ContextMenuTarget<'a, T, Id>``, ``ContextMenu``, and ``From``
       implementations for ``gio::MenuModel`` and
       ``(gio::MenuModel, gio::SimpleActionGroup)``.
   * - ``src/lib.rs``
     - Re-export ``ContextMenu`` and ``ContextMenuTarget`` at the crate root.
   * - ``src/widget.rs``
     - Add ``active_popover: RefCell<Option<gtk::PopoverMenu>>`` and the
       context-menu callback slot to ``TreeTableInner``; attach
       ``GestureClick`` (secondary button) and ``EventControllerKey``
       (``Menu`` / ``Shift+F10``) in ``build_internal``; implement
       ``connect_context_menu`` and ``Drop`` cleanup.
   * - ``examples/demo.rs``
     - Add a ``"ctx"`` ``SimpleActionGroup`` and ``gio::Menu`` demonstrating
       row-specific actions (*Inspect Item*, *Copy Name*, *Expand/Collapse
       Branch* in Tree mode) and multi-select batch count reporting in the
       status bar.
   * - ``tests/gtk_widget.rs``
     - Add headless ``xvfb-run`` tests covering:

       1. Right-clicking an unselected row selects it and passes
          ``(Some(&T), Some(&Id))``.
       2. Right-clicking an already-selected row in ``Multi`` mode preserves
          multi-selection.
       3. Right-clicking empty space passes ``(None, None)``.
       4. ``Shift+F10`` / ``Menu`` key opens the popover for the focused row.
       5. Widget teardown with an open popover emits zero
          ``G_DEBUG=fatal-criticals`` warnings.
   * - ``docs/tree-table-manual.rst`` & ``README.md``
     - Document ``connect_context_menu``, ``ContextMenuTarget``, and
       ``"ctx.*"`` action wiring.

Acceptance Criteria
===================

* ``cargo fmt --check`` passes with no formatting diffs.
* ``cargo clippy --all-targets -- -D warnings`` passes with zero warnings.
* ``G_DEBUG=fatal-criticals xvfb-run -a cargo test`` passes all existing and
  new context-menu tests without any GTK warnings or criticals.
* Running ``cargo run --example demo`` interactively presents contextual
  actions on right-click and ``Menu`` / ``Shift+F10`` in both Flat and Tree
  modes.

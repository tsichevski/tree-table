==========================================================================
Specification: Keyboard Tree Actions & Context-Menu Expand/Collapse Wiring
==========================================================================

:Crate: ``gtk4-tree-table``
:Target Version: ``0.2.0``
:Status: Planned

.. contents:: Table of Contents
   :depth: 2
   :local:

Overview
========

In ``TableMode::Tree``, users expect both keyboard shortcuts and context-menu
items to expand and collapse branch rows consistently. Rather than duplicating
branch-toggling logic across key handlers and popup menus, ``TreeTable`` exposes
a unified programmatic expansion API and binds standard keyboard navigation
directly to it.

Public API Additions (``src/widget.rs``)
========================================

Add the following helper methods on
``impl<T: glib::object::IsA<glib::Object>, Id: ColumnId, R: RowId> TreeTable<T, Id, R>``:

.. code-block:: rust

   /// Expands the branch at visible row index `pos` in [`TableMode::Tree`].
   ///
   /// Returns `true` if `pos` refers to an expandable [`gtk::TreeListRow`]
   /// whose state changed from collapsed to expanded; returns `false` in
   /// [`TableMode::Flat`], for leaf rows, or if already expanded.
   pub fn expand_row(&self, pos: u32) -> bool

   /// Collapses the branch at visible row index `pos` in [`TableMode::Tree`].
   ///
   /// Returns `true` if `pos` refers to an expanded [`gtk::TreeListRow`]
   /// whose state changed to collapsed; returns `false` otherwise.
   pub fn collapse_row(&self, pos: u32) -> bool

   /// Toggles the expansion state of the branch at visible row index `pos`
   /// in [`TableMode::Tree`].
   ///
   /// Returns `Some(true)` if the row is now expanded, `Some(false)` if it is
   /// now collapsed, or `None` if `pos` is not an expandable branch row (or if
   /// the table is in [`TableMode::Flat`]).
   pub fn toggle_row_expanded(&self, pos: u32) -> Option<bool>

   /// Domain-ID convenience wrapper around [`Self::toggle_row_expanded`].
   ///
   /// Requires a row-ID extractor configured via [`Self::with_row_id`].
   /// Returns `Some(new_expanded_state)` when the row was found and is
   /// expandable, or `None` otherwise.
   pub fn toggle_row_id_expanded(&self, id: &R) -> Option<bool>

   /// Returns `true` if the branch with domain ID `id` is currently expanded
   /// in [`TableMode::Tree`].
   pub fn is_row_id_expanded(&self, id: &R) -> bool

Implementation Notes for Row Expansion
--------------------------------------

* Look up ``pos`` on ``self.inner.selection`` (which implements
  ``gio::ListModel``) and downcast the item to ``gtk::TreeListRow``.
* Check ``row.is_expandable()`` before calling ``row.set_expanded(...)`` so
  leaf nodes are never marked expanded.
* Note that GTK 4's ``gtk::ColumnView`` already binds ``Expand`` / ``Collapse``
  actions internally on ``gtk::TreeExpander``, so updating
  ``TreeListRow::set_expanded`` keeps the expander arrow, visible child rows,
  and ``TreeTable::expanded_row_ids()`` synchronized automatically.

Keyboard Navigation & Actions (``src/widget.rs``)
=================================================

Attach a ``gtk::EventControllerKey`` to ``self.inner.view`` inside
``build_internal`` (sharing or chaining cleanly with the context-menu
``Menu`` / ``Shift+F10`` key handler):

Supported Key Bindings
----------------------

.. list-table::
   :header-rows: 1
   :widths: 24 22 54

   * - Key / Shortcut
     - Mode
     - Behavior
   * - ``Right`` (``gdk::Key::Right``)
     - ``TableMode::Tree``
     - Resolve the focused/selected row ``pos`` and its ``gtk::TreeListRow``.

       * If ``row.is_expandable() && !row.is_expanded()``, call
         ``row.set_expanded(true)`` and return ``glib::Propagation::Stop``.
       * Otherwise, return ``glib::Propagation::Proceed`` so ``ColumnView``
         moves horizontal focus between cells as usual.
   * - ``Left`` (``gdk::Key::Left``)
     - ``TableMode::Tree``
     - Resolve the focused/selected row ``pos`` and its ``gtk::TreeListRow``.

       * If ``row.is_expandable() && row.is_expanded()``, call
         ``row.set_expanded(false)`` and return ``glib::Propagation::Stop``.
       * Else if ``row.parent()`` is ``Some(parent_row)``, locate
         ``parent_row`` in the selection model, select/focus it, and return
         ``glib::Propagation::Stop``.
       * Otherwise, return ``glib::Propagation::Proceed``.
   * - ``Escape`` (``gdk::Key::Escape``)
     - ``Flat`` & ``Tree``
     - If ``!self.search_query().is_empty()``, call ``self.clear_search()``
       and return ``glib::Propagation::Stop``; otherwise
       ``glib::Propagation::Proceed``.
   * - ``Menu`` / ``Shift+F10``
     - ``Flat`` & ``Tree``
     - Trigger the registered ``connect_context_menu`` callback for the
       focused/selected row and return ``glib::Propagation::Stop`` if a menu
       was presented.

Resolving the Focused Row Position
----------------------------------

1. Inspect ``view.focus_child()`` (or walk ancestors from
   ``view.root().and_then(|r| r.focus())``) to find the row widget and its
   ``GtkListItem`` / position if available.
2. Fall back to the primary selected index:

   * ``SingleSelection::selected()`` (when ``!= gtk::INVALID_LIST_POSITION``).
   * The lowest set bit in ``MultiSelection::selection()``.

Wiring the Context Menu Item to Expand/Collapse
===============================================

With ``is_row_id_expanded`` and ``toggle_row_id_expanded`` (or
``toggle_row_expanded``) available on ``TreeTable``, a context-menu builder
can label, enable/disable, and execute the branch toggle cleanly:

.. code-block:: rust

   use gtk4_tree_table::{ContextMenu, TableMode, TreeTable};

   let table_for_ctx = table.clone();
   table.connect_context_menu(move |target| {
       let item = target.item?;
       let item_id = item.id();
       let is_tree = matches!(table_for_ctx.mode(), TableMode::Tree { .. });
       let is_branch = is_tree && item.children().is_some();
       let is_expanded = is_branch && table_for_ctx.is_row_id_expanded(&item_id);

       let label = if is_expanded {
           "Collapse"
       } else {
           "Expand"
       };

       let table_toggle = table_for_ctx.clone();
       let menu = ContextMenu::new()
           .item("toggle_expand", label, is_branch, move || {
               table_toggle.toggle_row_id_expanded(&item_id);
           });

       Some(menu)
   });

Using GTK Widget Actions (Optional Alternative)
-----------------------------------------------

If your application prefers declarative ``gio::Menu`` items bound to a GTK
widget action name rather than per-item Rust closures:

1. Register a stateful or stateless action ``"table.toggle-expand"`` on a
   ``gio::SimpleActionGroup`` inserted on ``table.widget()`` under the
   ``"table"`` prefix:

   .. code-block:: rust

      let group = gio::SimpleActionGroup::new();
      let toggle_action = gio::SimpleAction::new("toggle-expand", None);
      let table_clone = table.clone();
      toggle_action.connect_activate(move |_, _| {
          if let Some(id) = table_clone.selected_row_ids().into_iter().next() {
              table_clone.toggle_row_id_expanded(&id);
          }
      });
      group.add_action(&toggle_action);
      table.widget().insert_action_group("table", Some(&group));

2. Inside ``connect_context_menu``, update ``toggle_action.set_enabled(is_branch)``
   and append ``menu.append(Some(label), Some("table.toggle-expand"))`` to your
   ``gio::Menu``.

Testing Checklist (``tests/gtk_widget.rs``)
===========================================

Add headless ``xvfb-run`` tests verifying:

1. Calling ``toggle_row_id_expanded(&branch_id)`` expands a collapsed branch
   (``is_row_id_expanded(&branch_id) == true``) and calling it a second time
   collapses it back to ``false``.
2. Calling ``toggle_row_id_expanded(&leaf_id)`` returns ``None`` and leaves
   expansion state unchanged.
3. Calling ``toggle_row_id_expanded`` in ``TableMode::Flat`` returns ``None``.
4. Simulating ``gdk::Key::Right`` on a collapsed branch expands it; simulating
   ``gdk::Key::Left`` on an expanded branch collapses it; simulating
   ``gdk::Key::Left`` on a collapsed child row moves selection/focus to its
   parent row.
5. Activating the context-menu ``"toggle_expand"`` action updates
   ``expanded_row_ids()`` identically to clicking the row's ``GtkTreeExpander``.

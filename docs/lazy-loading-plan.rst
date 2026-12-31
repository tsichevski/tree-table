================================================================================
Staged Implementation Plan: On-Demand Lazy Loading (``LazyTree`` & ``LazyFlat``)
================================================================================

:Crate: ``gtk4-tree-table``
:Target Version: ``0.2.0`` / ``0.3.0``
:Audience: Small-context local coding agent (execute strictly one stage per turn)

.. contents:: Table of Contents
   :depth: 2
   :local:

Execution Rules for Small-Context Agents
========================================

1. **Execute strictly ONE stage per session/turn.** Do not read unrelated files
   or combine multiple stages.
2. **File scope per stage:** Only open and edit the exact files listed under
   *Target Files* for that stage.
3. **Mandatory verification gate:** Run the exact verification commands at the
   end of each stage before moving to the next stage. Never proceed if
   ``cargo clippy`` or ``cargo test`` reports warnings or errors.
4. **Zero ``unsafe``:** Never introduce ``unsafe`` blocks. Use standard
   ``glib::ObjectSubclass``, ``Rc``, ``RefCell``, and ``Cell``.
5. **GTK 4 version:** Target ``gtk4 = "0.11"`` (GTK >= 4.12) and Rust
   ``edition = "2024"``.

Architecture Overview
=====================

``TreeTable<T, Id, R>`` gains two lazy variants in ``TableMode<T>`` alongside the
existing eager ``Flat`` and ``Tree`` variants:

* ``TableMode::LazyTree``:

  * Wraps root items in ``gtk::TreeListModel::new(root, false, false, create_func)``.
  * ``create_func(&item)`` evaluates ``has_children(&item) -> bool``:
    returns ``None`` for leaves, or an **empty** ``gio::ListStore::new::<T>()``
    for branches (so GTK draws the expander arrow with zero child ``GObject``
    allocations).
  * Connects to ``TreeListRow::connect_expanded_notify``:

    * On ``false -> true``: calls ``load_children(&item)``, splices the
      returned items into the branch's backing ``gio::ListStore``, records
      ``row_id(&item)`` in ``remembered_expanded_ids``, and recursively expands
      any newly loaded child whose domain ID is already in
      ``remembered_expanded_ids``.
    * On ``true -> false``: calls ``store.remove_all()`` on the branch's
      backing ``gio::ListStore`` (dropping all child ``GObject``s immediately
      while keeping the empty ``ListStore`` attached so the expander arrow
      remains visible). Removes ``row_id(&item)`` from
      ``remembered_expanded_ids`` **only** on direct user/programmatic collapse
      (not when child rows are disposed because an ancestor collapsed).

* ``TableMode::LazyFlat``:

  * Uses a custom ``VirtualListModel`` (implementing ``gio::ListModel``) that
    reports ``total_items`` from ``n_items()`` in :math:`O(1)` time and loads
    pages of ``chunk_size`` items via ``load_chunk(offset, limit)`` on demand
    into a bounded LRU cache of ``max_cached_chunks`` pages.
  * When the user scrolls beyond ``max_cached_chunks`` pages, the least-recently
    used page is evicted, dropping its ``GObject``s.
  * Because materializing 100k+ virtual items in memory would defeat paging,
    ``LazyFlat`` bypasses in-memory ``GtkSortListModel`` / ``GtkFilterListModel``
    scanning and delegates sorting/filtering to optional backend callbacks or
    cache invalidation (``invalidate_virtual_cache()`` / ``set_virtual_len()``).

--------------------------------------------------------------------------------

Stage 1: Add Public Types to ``src/spec.rs`` and Re-export in ``src/lib.rs``
============================================================================

:Target Files: ``src/spec.rs``, ``src/lib.rs``
:Context Budget: Read only ``src/spec.rs`` and ``src/lib.rs``.

Instructions
------------

1. In ``src/spec.rs``, add type aliases right next to ``ChildrenFn<T>``:

   .. code-block:: rust

      /// Fast predicate indicating whether `item` can have child rows.
      pub type HasChildrenFn<T> = Box<dyn Fn(&T) -> bool>;

      /// Chunk loader for [`TableMode::LazyFlat`]: given `(offset, limit)`,
      /// returns up to `limit` items starting at `offset`.
      pub type LoadChunkFn<T> = Box<dyn Fn(u32, u32) -> Vec<T>>;

2. Extend ``pub enum TableMode<T: glib::object::IsA<glib::Object>>`` in
   ``src/spec.rs`` with ``LazyFlat`` and ``LazyTree``:

   .. code-block:: rust

      pub enum TableMode<T: glib::object::IsA<glib::Object>> {
          /// Eager flat table backed by a standard `gio::ListModel`.
          Flat,

          /// Virtual/paged flat table: reports `total_items` upfront and loads
          /// chunks of `chunk_size` on demand as the user scrolls, retaining at
          /// most `max_cached_chunks` pages in memory.
          LazyFlat {
              total_items: u32,
              chunk_size: u32,
              max_cached_chunks: usize,
              load_chunk: LoadChunkFn<T>,
          },

          /// Eagerly traversed tree where `children` supplies child models
          /// directly.
          Tree {
              children: ChildrenFn<T>,
          },

          /// On-demand tree: child items are materialized only when a branch is
          /// expanded and dropped when the branch collapses.
          ///
          /// Pair with [`crate::TreeTable::with_row_id`] so nested branch
          /// expansion state is preserved across collapse and re-expand cycles.
          LazyTree {
              /// Fast predicate indicating whether `item` can be expanded.
              has_children: HasChildrenFn<T>,
              /// Materializes child items when the user expands `item`.
              load_children: ChildrenFn<T>,
              /// Optional child traversal used *only* while live search is
              /// active so collapsed branches can be matched and revealed.
              /// When `None`, live search scans only currently loaded nodes.
              search_children: Option<ChildrenFn<T>>,
          },
      }

3. Update any exhaustive ``match`` on ``TableMode`` inside ``src/spec.rs`` (if
   any) so ``LazyFlat`` is treated as non-tree and ``LazyTree`` is treated as
   tree.
4. In ``src/lib.rs``, re-export ``HasChildrenFn`` and ``LoadChunkFn`` alongside
   ``ChildrenFn``.

Stage 1 Verification
--------------------

.. code-block:: bash

   cargo check --all-targets

*(Note: Exhaustive matches in ``src/model.rs`` and ``src/widget.rs`` will fail
until Stages 2–4 are completed; verify ``src/spec.rs`` and ``src/lib.rs`` have
zero syntax or type errors.)*

--------------------------------------------------------------------------------

Stage 2: Implement ``VirtualListModel`` in ``src/virtual_model.rs``
===================================================================

:Target Files: ``src/virtual_model.rs`` (new file), ``src/lib.rs``
:Context Budget: Create ``src/virtual_model.rs`` standalone; declare ``mod virtual_model;`` in ``src/lib.rs``.

Instructions
------------

1. Create ``src/virtual_model.rs`` implementing a GObject subclass
   ``VirtualListModel`` (``#[glib::object_subclass]`` with
   ``type Interfaces = (gio::ListModel,);``).
2. Store inside ``imp::VirtualListModel``:

   * ``item_type: Cell<glib::Type>`` (default ``glib::Object::static_type()``).
   * ``total_items: Cell<u32>``
   * ``chunk_size: Cell<u32>`` (clamped to ``.max(1)``)
   * ``max_cached_chunks: Cell<usize>`` (clamped to ``.max(1)``)
   * ``load_chunk: RefCell<Option<Box<dyn Fn(u32, u32) -> Vec<glib::Object>>>>``
   * ``cache: RefCell<Vec<(u32, Vec<glib::Object>)>>`` — ordered from
     least-recently used (index ``0``) to most-recently used (back).

3. Implement ``ListModelImpl`` for ``imp::VirtualListModel``:

   * ``item_type(&self) -> glib::Type``: return ``self.item_type.get()``.
   * ``n_items(&self) -> u32``: return ``self.total_items.get()``.
   * ``item(&self, position: u32) -> Option<glib::Object>``:

     1. If ``position >= self.total_items.get()``, return ``None``.
     2. Compute ``chunk_idx = position / chunk_size`` and
        ``in_chunk = (position % chunk_size) as usize``.
     3. Search ``self.cache.borrow_mut()`` for ``chunk_idx``:

        * **Cache hit**: move ``(chunk_idx, items)`` to the back (MRU) and
          return ``items.get(in_chunk).cloned()``.
        * **Cache miss**: compute ``offset = chunk_idx * chunk_size`` and
          ``limit = chunk_size.min(total - offset)``. Release any borrow on
          ``self.cache`` before invoking ``load_chunk(offset, limit)`` (to
          prevent re-entrant ``BorrowMutError``). Insert ``(chunk_idx, loaded)``
          at the back of ``self.cache``; if ``cache.len() > max_cached_chunks``,
          call ``cache.remove(0)`` (evicting the LRU chunk and dropping its
          ``GObject``s). Return ``loaded.get(in_chunk).cloned()``.

4. Provide safe methods on ``pub(crate) struct VirtualListModel``:

   * ``pub fn new<T: glib::object::IsA<glib::Object>>(total_items: u32, chunk_size: u32, max_cached_chunks: usize, load_chunk: LoadChunkFn<T>) -> Self``
   * ``pub fn invalidate_cache(&self)``: clears ``self.cache`` and emits
     ``self.items_changed(0, total, total)`` when ``total > 0``.
   * ``pub fn set_total_items(&self, new_total: u32)``: clears ``self.cache``,
     updates ``total_items``, and emits ``self.items_changed(0, old_total, new_total)``.

5. Declare ``pub(crate) mod virtual_model;`` in ``src/lib.rs``.

Stage 2 Verification
--------------------

Add a focused unit test at the bottom of ``src/virtual_model.rs`` (running
without display since ``VirtualListModel`` only uses ``gio::ListModel``) that:

* Creates a ``VirtualListModel`` with ``total_items = 1_000``,
  ``chunk_size = 10``, ``max_cached_chunks = 2``, and an ``Rc<Cell<u32>>``
  load counter.
* Reads index ``0`` and index ``5`` -> verifies ``load_calls == 1``.
* Reads index ``10`` -> verifies ``load_calls == 2``.
* Reads index ``20`` -> evicts chunk ``0``, verifies ``load_calls == 3``.
* Reads index ``0`` again -> verifies ``load_calls == 4`` (chunk ``0`` was
  evicted and reloaded).

Run:

.. code-block:: bash

   cargo test --lib virtual_model

--------------------------------------------------------------------------------

Stage 3: Wire ``LazyTree`` & ``LazyFlat`` in ``src/model.rs`` and ``src/search.rs``
===================================================================================

:Target Files: ``src/model.rs``, ``src/search.rs``
:Context Budget: Read only ``src/model.rs`` and ``src/search.rs``.

Instructions
------------

1. In ``src/model.rs``, introduce an internal callback/state bundle returned by
   ``build_model_pipeline`` (for example, ``LazyTreeHooks<T>``) containing:

   * ``has_children: Rc<HasChildrenFn<T>>``
   * ``load_children: Rc<ChildrenFn<T>>``
   * ``branch_stores: Rc<RefCell<Vec<(glib::WeakRef<gtk::TreeListRow>, gio::ListStore)>>>``
     (or attach the backing ``gio::ListStore`` directly via GObject data / a
     keyed map from ``TreeListRow`` pointer address ``row.as_ptr() as usize``
     to ``gio::ListStore``).

2. In ``src/model.rs``:

   * For ``TableMode::LazyTree { has_children, load_children, .. }``:

     * Build ``gtk::TreeListModel::new(root, false, false, move |obj| { ... })``.
     * Inside the closure, downcast ``obj`` to ``T``: if ``(has_children)(&item)``
       is ``true``, allocate an empty ``gio::ListStore::new::<T>()``, record it
       so ``widget.rs`` can populate/clear it on ``TreeListRow`` expansion, and
       return ``Some(store.upcast())``; otherwise return ``None``.

   * For ``TableMode::LazyFlat { total_items, chunk_size, max_cached_chunks, load_chunk }``:

     * Construct ``VirtualListModel::new(total_items, chunk_size, max_cached_chunks, load_chunk)``.
     * Use it as the base ``gio::ListModel`` (skipping ``GtkTreeListModel`` and
       skipping in-memory ``GtkSortListModel`` / ``GtkFilterListModel`` so GTK
       never iterates all ``total_items``).

3. In ``src/search.rs``:

   * Update mode checks so ``TableMode::LazyTree { search_children, .. }`` uses
     ``search_children.as_deref()`` when traversing unexpanded children during
     search (if ``None``, only root and currently loaded rows are matched).
   * In ``TableMode::LazyFlat``, search matching is a no-op on the in-memory
     filter model (since virtual pages are backend-driven).

Stage 3 Verification
--------------------

.. code-block:: bash

   cargo check --lib

--------------------------------------------------------------------------------

Stage 4: Implement Lifecycle, Cascade Expansion & Public Controls in ``src/widget.rs``
======================================================================================

:Target Files: ``src/widget.rs``
:Context Budget: Read only ``src/widget.rs``.

Instructions
------------

1. **Treat ``LazyTree`` as hierarchical everywhere:**

   * Update ``has_pinned_column`` and all ``matches!(mode, TableMode::Tree { .. })``
     checks in ``src/widget.rs`` to match
     ``TableMode::Tree { .. } | TableMode::LazyTree { .. }``.

2. **Add ``remembered_expanded_ids: RefCell<Vec<R>>`` to ``TreeTableInner``:**

   * Initialize to ``RefCell::new(Vec::new())`` in ``build_internal``.
   * Add a ``suppress_collapse_forget: Cell<bool>`` flag on ``TreeTableInner``
     used when an ancestor collapses or during teardown so descendant IDs are
     **not** erased from ``remembered_expanded_ids``.

3. **Bind ``TreeListRow::connect_expanded_notify`` in ``LazyTree`` mode:**

   * Whenever a ``gtk::TreeListRow`` is bound (or created in ``TreeListModel``),
     connect once (guard with a GObject data key e.g. ``"tree-table-lazy-wired"``)
     to ``row.connect_expanded_notify``:

     * **When ``row.is_expanded() == true``:**

       1. Extract ``item: T`` from ``row.item()``.
       2. If ``row_id_fn`` is configured, compute ``id = row_id_fn(&item)`` and
          push ``id`` to ``remembered_expanded_ids`` if not already present.
       3. Retrieve the branch's backing ``gio::ListStore``, call
          ``(load_children)(&item)``, collect its ``glib::Object`` items, and
          call ``store.splice(0, store.n_items(), &items)``.
       4. **Cascade re-expansion:** Iterate over the newly loaded child rows
          in ``tree_model`` whose parent is ``row``: if ``row_id_fn`` produces a
          child ID present in ``remembered_expanded_ids`` and
          ``child_row.is_expandable()``, call ``child_row.set_expanded(true)``
          (which recursively loads and expands deeper descendants).

     * **When ``row.is_expanded() == false``:**

       1. Set ``suppress_collapse_forget = true`` while clearing children so
          disposed child ``TreeListRow``s do not remove their own IDs from
          ``remembered_expanded_ids``.
       2. Call ``store.remove_all()`` on the branch's backing ``gio::ListStore``,
          dropping all child ``GObject`` references immediately.
       3. Restore ``suppress_collapse_forget = false``.
       4. If ``!suppress_collapse_forget.get()`` and ``row_id_fn`` is
          configured, remove ``row_id_fn(&item)`` from
          ``remembered_expanded_ids``.

4. **Update ``expanded_row_ids()`` and ``set_expanded_row_ids(&[R])``:**

   * In ``TableMode::LazyTree``, ``expanded_row_ids(&self) -> Vec<R>`` returns
     ``self.inner.remembered_expanded_ids.borrow().clone()``.
   * ``set_expanded_row_ids(&self, ids: &[R])`` replaces
     ``*self.inner.remembered_expanded_ids.borrow_mut() = ids.to_vec()`` and
     walks visible root/loaded ``TreeListRow``s, expanding any branch whose ID
     is in ``ids`` (triggering cascade loading for nested IDs) and collapsing
     any open branch whose ID is not in ``ids``.

5. **Expose ``LazyFlat`` cache control helpers on ``TreeTable``:**

   * ``pub fn invalidate_virtual_cache(&self)``: calls
     ``virtual_model.invalidate_cache()`` if in ``TableMode::LazyFlat`` (no-op
     otherwise).
   * ``pub fn set_virtual_len(&self, total_items: u32)``: calls
     ``virtual_model.set_total_items(total_items)`` if in ``TableMode::LazyFlat``
     (no-op otherwise).

Stage 4 Verification
--------------------

.. code-block:: bash

   cargo fmt --check
   cargo clippy --all-targets -- -D warnings
   G_DEBUG=fatal-criticals cargo test

--------------------------------------------------------------------------------

Stage 5: Add Headless Integration Tests in ``tests/gtk_widget.rs``
==================================================================

:Target Files: ``tests/gtk_widget.rs``
:Context Budget: Read only the end of ``tests/gtk_widget.rs`` to see existing test helpers and ``fn main()``.

Instructions
------------

Add the following headless ``xvfb-run`` tests to ``tests/gtk_widget.rs`` and
call them from ``fn main()``:

1. ``test_lazy_tree_load_on_expand_and_drop_on_collapse``:

   * Create a 2-level ``LazyTree`` where ``load_children`` increments an
     ``Rc<Cell<usize>>`` counter and stores ``glib::WeakRef`` handles to the
     created child ``GObject``s.
   * Assert ``load_count == 0`` immediately after constructing ``TreeTable``.
   * Expand the root branch -> assert ``load_count == 1`` and all child
     ``WeakRef::upgrade().is_some()``.
   * Collapse the root branch -> spin the GLib main context
     (``while glib::MainContext::default().iteration(false) {}``) and assert all
     child ``WeakRef::upgrade().is_none()`` (every child ``GObject`` was
     dropped).

2. ``test_lazy_tree_remembers_nested_expansion_ids``:

   * Create a 3-level ``LazyTree`` (``root id=1 -> child id=10 -> grandchild id=100``)
     using ``TreeTable::with_row_id``.
   * Expand ``1``, then expand ``10`` -> verify ``100`` is visible and
     ``table.expanded_row_ids()`` contains ``1`` and ``10``.
   * Collapse ``1`` -> verify ``10`` and ``100`` are dropped from memory, while
     ``table.expanded_row_ids()`` still remembers ``10``.
   * Re-expand ``1`` -> verify ``10`` is automatically reloaded and
     re-expanded, making ``100`` visible again without manual intervention.
   * Snapshot a ``TableMemento``, reset expansion, apply the memento, and
     verify ``1`` and ``10`` are both expanded again.

3. ``test_lazy_flat_chunk_paging_and_eviction``:

   * Create a ``TableMode::LazyFlat`` table with ``total_items = 500``,
     ``chunk_size = 16``, ``max_cached_chunks = 2``.
   * Query items across pages ``0``, ``1``, and ``2`` and verify ``WeakRef``s to
     page ``0`` items drop once page ``2`` evicts page ``0``.
   * Call ``set_virtual_len(750)`` and ``invalidate_virtual_cache()`` and
     verify ``selection().n_items() == 750``.

Stage 5 Verification
--------------------

.. code-block:: bash

   cargo fmt --check
   cargo clippy --all-targets -- -D warnings
   G_DEBUG=fatal-criticals cargo test

--------------------------------------------------------------------------------

Stage 6: Update ``examples/demo.rs`` and Documentation
======================================================

:Target Files: ``examples/demo.rs``, ``README.md``, ``docs/tree-table-manual.rst``
:Context Budget: Update one file at a time (``examples/demo.rs`` first, then docs).

Instructions
------------

1. **In ``examples/demo.rs``:**

   * Track live ``DemoItem`` instances with a global ``AtomicUsize`` incremented
     in ``ObjectImpl::constructed`` and decremented in ``ObjectImpl::dispose``.
   * Add a **Lazy Loading** toggle switch (alongside the existing **Tree / Flat**
     switch) supporting all four modes:

     * **Flat (Eager)** vs. **Lazy Flat** (e.g. ``50,000`` procedural rows,
       ``chunk_size = 128``, ``max_cached_chunks = 6``).
     * **Tree (Eager)** vs. **Lazy Tree** (e.g. ``20 Regions -> 25 Projects -> 20 Modules -> 5 Files = 50,000``
       procedural nodes with deterministic domain IDs).

   * Display ``Live DemoItems: <count> | Build time: <ms>`` in the status bar so
     the user immediately observes memory dropping when collapsing branches in
     ``LazyTree`` or scrolling in ``LazyFlat``.

2. **In ``README.md`` and ``docs/tree-table-manual.rst``:**

   * Document ``TableMode::LazyTree`` (including ``has_children``,
     ``load_children``, ``search_children``, and nested ``expanded_row_ids()``
     persistence) and ``TableMode::LazyFlat`` (including ``chunk_size``,
     ``max_cached_chunks``, ``invalidate_virtual_cache()``, and
     ``set_virtual_len()``).

Stage 6 Verification
--------------------

.. code-block:: bash

   cargo fmt --check
   cargo clippy --all-targets -- -D warnings
   G_DEBUG=fatal-criticals cargo test
   cargo doc --no-deps

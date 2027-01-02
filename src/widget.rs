//! High-level [`TreeTable<T, Id, R>`] controller wrapping `gtk::ColumnView`.
//!
//! # Key Design Details
//!
//! - **`PhantomData<fn() -> T>`**: Using a function-pointer marker tells the
//!   compiler `TreeTable<T, Id, R>` relates to `T` without requiring `T: Clone`.
//! - **Ordering of setup**: All columns and per-column sorters are appended
//!   before calling [`bind_model`], because `gtk::ColumnView::sorter()` tracks
//!   the sorters attached to its columns.
//! - **Cell recycling (`SignalListItemFactory`)**:
//!   1. `connect_setup` allocates the cell widget (wrapped in `gtk::TreeExpander`
//!      only for column `0` in `TableMode::Tree` and `TableMode::LazyTree`).
//!   2. `connect_bind` unwraps `(Option<gtk::TreeListRow>, Option<T>)` via
//!      [`extract_row`] and populates the widget.
//!   3. `connect_unbind` clears `TreeExpander::set_list_row(None)` so recycled
//!      widgets never retain stale row handles.
//! - **Mode-scoped slot-`0` lock**: [`PinnedColumn`] is installed only in
//!   `TableMode::Tree` and `TableMode::LazyTree`. In `TableMode::Flat` and
//!   `TableMode::LazyFlat`, column `0` can be moved and hidden freely.
//! - **Instance-scoped CSS styling**: Each `TreeTable` attaches a unique
//!   `.tree-table-<n>` CSS class and `gtk::CssProvider` so [`TreeTable::set_style`]
//!   can adjust font size, row height, and cell padding without affecting
//!   other `ColumnView` widgets in the application.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gtk::{gio, glib, prelude::*};

/// Callback invoked when a context menu is requested for a row.
pub(crate) type ContextMenuHandler<T, Id> =
    Box<dyn for<'a> Fn(ContextMenuTarget<'a, T, Id>) -> Option<ContextMenu> + 'static>;
/// Maps a cell-content widget pointer to the weak cell/item pair recorded at bind time.
type CellBindings = std::rc::Rc<
    std::cell::RefCell<
        std::collections::HashMap<usize, (glib::WeakRef<gtk::Widget>, glib::WeakRef<glib::Object>)>,
    >,
>;

use crate::model::{
    CellRefreshFn, ChildrenCallback, LazyTreeHooks, SearchExtractor, SearchState,
    bind_lazy_tree_with_search, bind_model_with_search, extract_item, extract_row,
};
use crate::pin::PinnedColumn;
use crate::search::{SearchQuery, highlight_ranges};
use crate::spec::{
    BindCellFn, ChildrenFn, ColumnId, ColumnSpec, ContextMenu, ContextMenuTarget, MakeCellFn,
    RowId, RowIdFn, SelectionMode, TableMemento, TableMode, TableStyle, TableWidth, TooltipFn,
    is_search_highlight_ignored,
};
use crate::virtual_model::VirtualListModel;

static NEXT_STYLE_ID: AtomicUsize = AtomicUsize::new(1);

/// Runtime metadata for one column registered in a [`TreeTable`].
#[derive(Clone, Debug)]
pub struct ColumnEntry<Id: ColumnId = String> {
    /// Stable caller-assigned identifier from [`ColumnSpec::id`].
    pub id: Id,
    /// Display title shown in the column header and picker.
    pub title: String,
    /// Underlying GTK column object.
    pub column: gtk::ColumnViewColumn,
}

/// Pure, display-server-free result of normalizing a [`TableMemento`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedLayout<Id: ColumnId = String> {
    /// Deduplicated column order across all known columns.
    pub column_order: Vec<Id>,
    /// Hidden column IDs restricted to known columns and excluding `pinned_id`.
    pub hidden_columns: HashSet<Id>,
    /// Active sort column ID if still present among known columns.
    pub sort_column: Option<Id>,
    /// Sort direction (`true` = ascending, `false` = descending).
    pub sort_ascending: bool,
}

/// Reconciles an arbitrary or outdated [`TableMemento`] against `known_ids`.
///
/// When `pinned_id` is `Some(pin)` (`TableMode::Tree` and
/// `TableMode::LazyTree`), `pin` is always placed at index `0` and removed
/// from `hidden_columns`. When `pinned_id` is `None` (`TableMode::Flat` and
/// `TableMode::LazyFlat`), all known columns—including the initial column
/// `0`—can be reordered and hidden freely.
pub fn normalize_layout<Id: ColumnId, R: RowId>(
    pinned_id: Option<&Id>,
    known_ids: &[Id],
    cfg: &TableMemento<Id, R>,
) -> NormalizedLayout<Id> {
    let known_set: HashSet<&Id> = known_ids.iter().collect();
    let mut seen: HashSet<Id> = HashSet::with_capacity(known_ids.len());
    let mut column_order: Vec<Id> = Vec::with_capacity(known_ids.len());

    if let Some(pin) = pinned_id
        && known_set.contains(pin)
    {
        seen.insert(pin.clone());
        column_order.push(pin.clone());
    }

    for id in &cfg.column_order {
        if known_set.contains(id) && seen.insert(id.clone()) {
            column_order.push(id.clone());
        }
    }

    for id in known_ids {
        if seen.insert(id.clone()) {
            column_order.push(id.clone());
        }
    }

    let hidden_columns: HashSet<Id> = cfg
        .hidden_columns
        .iter()
        .filter(|id| known_set.contains(id) && pinned_id != Some(*id))
        .cloned()
        .collect();

    let sort_column = cfg
        .sort_column
        .as_ref()
        .filter(|id| known_set.contains(id))
        .cloned();

    NormalizedLayout {
        column_order,
        hidden_columns,
        sort_column,
        sort_ascending: cfg.sort_ascending,
    }
}

/// Renders GTK CSS rules for `style` scoped to `columnview.<class_name>`.
pub fn render_table_css(class_name: &str, style: &TableStyle) -> String {
    let mut css = String::new();

    if let Some(pt) = style.font_size_pt
        && pt.is_finite()
        && pt > 0.0
    {
        let _ = writeln!(css, "columnview.{class_name} {{ font-size: {pt}pt; }}");
    }

    if let Some(min_h) = style.row_min_height {
        let min_h = min_h.max(0);
        let _ = writeln!(
            css,
            "columnview.{class_name} > listview > row {{ min-height: {min_h}px; }}"
        );
    }

    if let Some(pad_y) = style.cell_vertical_padding {
        let pad_y = pad_y.max(0);
        let _ = writeln!(
            css,
            "columnview.{class_name} > listview > row > cell {{ padding-top: {pad_y}px; padding-bottom: {pad_y}px; }}"
        );
    }

    css
}

fn install_style_provider(view: &gtk::ColumnView) -> (String, gtk::CssProvider) {
    let class_name = format!(
        "tree-table-{}",
        NEXT_STYLE_ID.fetch_add(1, Ordering::Relaxed)
    );
    view.add_css_class(&class_name);

    let provider = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(
        &view.display(),
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    (class_name, provider)
}

struct RegisteredColumn<Id: ColumnId> {
    id: Id,
    title: String,
    column: gtk::ColumnViewColumn,
    /// [`ColumnSpec::expand`] as configured by the caller. Restored by
    /// [`TreeTable::set_table_width`] when switching to [`TableWidth::Fixed`].
    default_expand: bool,
    /// [`ColumnSpec::initial_width`] as configured by the caller. Applied as
    /// the column's `fixed_width` at construction time.
    initial_width: i32,
}

enum ExpansionSnapshot<R> {
    RowIds(Vec<R>),
    Objects(Vec<glib::Object>),
}

/// Model construction descriptor built from `mode` before the view exists.
enum Pipeline<T: glib::object::IsA<glib::Object>> {
    Flat,
    Tree(ChildrenCallback),
    LazyTree {
        hooks: LazyTreeHooks<T>,
        search_cb: ChildrenCallback,
        load_children: Rc<ChildrenFn<T>>,
    },
    LazyFlat(VirtualListModel),
}

/// Lazy-tree runtime kept on [`TreeTableInner`] once the pipeline is bound.
///
/// `load_children` materializes the children of an expanded branch;
/// `wired` tracks the `gtk::TreeListRow`s that already carry an
/// `expanded-notify` connection so the lifecycle never double-connects.
struct LazyTreeRuntime<T: glib::object::IsA<glib::Object>> {
    load_children: Rc<ChildrenFn<T>>,
    wired: RefCell<Vec<glib::WeakRef<gtk::TreeListRow>>>,
}

struct TreeTableInner<T: glib::object::IsA<glib::Object>, Id: ColumnId, R: RowId> {
    view: gtk::ColumnView,
    selection: gtk::SelectionModel,
    pin: Option<PinnedColumn<Id>>,
    registered: Vec<RegisteredColumn<Id>>,
    row_id: Option<RowIdFn<T, R>>,
    is_tree: bool,
    search: Rc<SearchState>,
    search_snapshot: RefCell<Option<ExpansionSnapshot<R>>>,
    style_class: String,
    css_provider: gtk::CssProvider,
    style: RefCell<TableStyle>,
    table_width: RefCell<TableWidth>,
    /// Callback registered via [`TreeTable::connect_context_menu`], if any.
    context_menu_handler: RefCell<Option<ContextMenuHandler<T, Id>>>,
    /// Cell-widget pointer -> (weak cell widget, weak bound item).
    ///
    /// `gtk::ColumnViewCell` is a `GObject`, not a widget, so a `pick`
    /// chain never contains the cell itself. The bound item is instead
    /// recovered from the cell's content widget, recorded at bind time.
    cell_bindings: CellBindings,
    /// The currently presented context-menu popover, if one is open.
    active_popover: RefCell<Option<gtk::PopoverMenu>>,
    /// Domain IDs of branches remembered as expanded for
    /// [`TableMode::LazyTree`]. Persists across collapse and re-expand
    /// cycles so nested expansion state can be restored.
    remembered_expanded_ids: RefCell<Vec<R>>,
    /// Suppresses removal from `remembered_expanded_ids` while a branch's
    /// children are dropped (e.g. when an ancestor collapses or during
    /// teardown), so descendant IDs stay remembered.
    suppress_collapse_forget: Cell<bool>,
    /// Lazy-tree expansion lifecycle; `None` outside [`TableMode::LazyTree`].
    lazy_tree: Option<LazyTreeRuntime<T>>,
    /// Paged virtual model backing [`TableMode::LazyFlat`], kept for the
    /// `invalidate_virtual_cache` / `set_virtual_len` controls.
    virtual_model: Option<VirtualListModel>,
}

impl<T: glib::object::IsA<glib::Object>, Id: ColumnId, R: RowId> Drop for TreeTableInner<T, Id, R> {
    fn drop(&mut self) {
        // Teardown must not erase remembered branch IDs either.
        self.suppress_collapse_forget.set(true);
        self.dismiss_active_popover();
        gtk::style_context_remove_provider_for_display(&self.view.display(), &self.css_provider);
    }
}

impl<T: glib::object::IsA<glib::Object>, Id: ColumnId, R: RowId> TreeTableInner<T, Id, R> {
    /// Closes and unparents the open context-menu popover, if any, and
    /// clears its `"ctx"` action group.
    fn dismiss_active_popover(&self) {
        if let Some(popover) = self.active_popover.borrow_mut().take() {
            popover.popdown();
            popover.unparent();
            self.view
                .insert_action_group("ctx", None::<&gio::ActionGroup>);
        }
    }

    /// Presents `menu` in a `gtk::PopoverMenu` anchored at `rect` on the
    /// view, replacing any previously presented context menu.
    fn present_context_menu(
        &self,
        menu: ContextMenu,
        rect: gtk::gdk::Rectangle,
        weak: std::rc::Weak<TreeTableInner<T, Id, R>>,
    ) {
        self.dismiss_active_popover();
        let popover = gtk::PopoverMenu::from_model(Some(&menu.model));
        match menu.actions {
            Some(actions) => {
                // Register the group on both the view and the popover:
                // `GtkPopoverMenu` activates detailed actions against
                // itself, so a group installed only on the view may not
                // be found at all.
                self.view.insert_action_group("ctx", Some(&actions));
                popover.insert_action_group("ctx", Some(&actions));
            }
            // A menu without actions replaces any previous one; do not
            // leave the previous menu's actions reachable under "ctx".
            None => self
                .view
                .insert_action_group("ctx", None::<&gio::ActionGroup>),
        }
        popover.set_parent(&self.view);
        popover.set_pointing_to(Some(&rect));
        popover.connect_closed(move |popover| {
            // Do NOT unparent here: unparenting severs the widget's
            // action-muxer chain, so a click on a ModelButton whose
            // `closed` already fired (focus-out) would find no action.
            // The popover is unparented when replaced or dismissed.
            if let Some(inner) = weak.upgrade() {
                let mut slot = inner.active_popover.borrow_mut();
                if slot.as_ref() == Some(popover) {
                    *slot = None;
                }
                // Do NOT clear the "ctx" group here: `closed` can fire
                // (via popdown) before the chosen item's detailed action
                // is activated, and clearing the group synchronously made
                // every menu click a silent no-op. Defer the cleanup
                // until after any pending activation has run, and skip
                // it if a replacement menu has since been presented.
                drop(slot);
                let weak = weak.clone();
                glib::idle_add_local_once(move || {
                    if let Some(inner) = weak.upgrade()
                        && inner.active_popover.borrow().is_none()
                    {
                        inner
                            .view
                            .insert_action_group("ctx", None::<&gio::ActionGroup>);
                    }
                });
            }
        });
        *self.active_popover.borrow_mut() = Some(popover.clone());
        popover.popup();
    }

    /// Invokes the registered context-menu handler for `item` (borrowed from
    /// `obj`) and, if it returns a menu, presents it at `rect`.
    fn invoke_context_menu(
        &self,
        obj: &glib::Object,
        column_id: Option<Id>,
        rect: gtk::gdk::Rectangle,
        weak: std::rc::Weak<TreeTableInner<T, Id, R>>,
    ) {
        let item = extract_item::<T>(obj);
        let guard = self.context_menu_handler.borrow();
        let menu = match guard.as_ref() {
            Some(handler) => handler(ContextMenuTarget {
                item: item.as_ref(),
                column_id: column_id.as_ref(),
            }),
            None => return,
        };
        drop(guard);
        if let Some(menu) = menu {
            self.present_context_menu(menu, rect, weak);
        }
    }

    /// The item currently bound to `widget`, if it is a live cell content
    /// widget recorded at bind time.
    fn bound_item_for_widget(&self, widget: &gtk::Widget) -> Option<glib::Object> {
        let mut bindings = self.cell_bindings.borrow_mut();
        let key = widget.as_ptr() as usize;
        let (weak_widget, weak_item) = bindings.get(&key)?.clone();
        let Some(upgraded) = weak_widget.upgrade() else {
            bindings.remove(&key);
            return None;
        };
        if upgraded.as_ptr() != widget.as_ptr() {
            bindings.remove(&key);
            return None;
        }
        weak_item.upgrade()
    }

    /// Walks `start` and its ancestors up to the view, returning the first
    /// bound item found along the way. Each ancestor's subtree is also
    /// searched, since a `pick` may land on a cell widget itself rather
    /// than on the bound content widget inside it.
    fn bound_item_in_chain(&self, start: &gtk::Widget) -> Option<glib::Object> {
        let mut current = Some(start.clone());
        while let Some(widget) = current {
            if let Some(item) = self.bound_item_for_widget(&widget) {
                return Some(item);
            }
            if let Some(item) = self.bound_item_in_subtree(&widget) {
                return Some(item);
            }
            if widget == self.view {
                break;
            }
            current = widget.parent();
        }
        None
    }

    /// Depth-first search of `widget`'s descendants for a bound item,
    /// limited to two levels: a picked cell widget holds its content
    /// widget directly, and a picked row widget holds cell widgets.
    /// Deeper searches would wrongly descend from the list view into
    /// rows that are not under the pointer.
    fn bound_item_in_subtree(&self, widget: &gtk::Widget) -> Option<glib::Object> {
        self.bound_item_in_subtree_depth(widget, 2)
    }

    fn bound_item_in_subtree_depth(
        &self,
        widget: &gtk::Widget,
        depth: usize,
    ) -> Option<glib::Object> {
        if depth == 0 {
            return None;
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(item) = self.bound_item_for_widget(&current) {
                return Some(item);
            }
            if let Some(item) = self.bound_item_in_subtree_depth(&current, depth - 1) {
                return Some(item);
            }
            child = current.next_sibling();
        }
        None
    }

    /// Position of `item` in the selection model, by object identity.
    fn position_of_item(&self, item: &glib::Object) -> Option<u32> {
        let model = self.selection.upcast_ref::<gio::ListModel>();
        for pos in 0..gio::prelude::ListModelExt::n_items(model) {
            if let Some(candidate) = gio::prelude::ListModelExt::item(model, pos)
                && candidate.as_ptr() == item.as_ptr()
            {
                return Some(pos);
            }
        }
        None
    }

    /// Column id stamped on any widget in `chain`, if resolvable.
    fn column_id_in_chain(&self, chain: &[gtk::Widget]) -> Option<Id> {
        chain
            .iter()
            .find_map(|widget| self.column_id_in_subtree(widget))
    }

    /// Id stamped on `widget` or any descendant, if resolvable.
    fn column_id_in_subtree(&self, widget: &gtk::Widget) -> Option<Id> {
        self.column_id_in_subtree_depth(widget, 2)
    }

    fn column_id_in_subtree_depth(&self, widget: &gtk::Widget, depth: usize) -> Option<Id> {
        if let Some(id) = self
            .registered
            .iter()
            .find(|r| r.id.to_string() == widget.widget_name())
            .map(|r| r.id.clone())
        {
            return Some(id);
        }
        if depth == 0 {
            return None;
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(id) = self.column_id_in_subtree_depth(&current, depth - 1) {
                return Some(id);
            }
            child = current.next_sibling();
        }
        None
    }

    /// Handles a secondary (right) mouse click at view-relative `(x, y)`.
    fn on_secondary_pressed(&self, x: f64, y: f64, weak: std::rc::Weak<TreeTableInner<T, Id, R>>) {
        let Some(picked) = self.view.pick(x, y, gtk::PickFlags::DEFAULT) else {
            return;
        };
        // Walk the ancestor chain from the picked widget up to the view.
        let mut chain = Vec::new();
        let mut current = Some(picked.clone());
        while let Some(widget) = current {
            chain.push(widget.clone());
            if widget == self.view {
                break;
            }
            current = widget.parent();
        }
        // Header clicks are not row clicks.
        if let Some(header) = header_widget(&self.view)
            && chain.iter().any(|widget| widget == &header)
        {
            return;
        }
        // Resolve the bound item and column from the chain. The cell
        // itself is a `GObject`, so the item comes from the cell's content
        // widget via the bind-time registry.
        let item_obj = self.bound_item_in_chain(&picked);
        let column_id = self.column_id_in_chain(&chain);
        let cell_position = item_obj
            .as_ref()
            .and_then(|item| self.position_of_item(item));
        // Selection synchronisation.
        if let Some(pos) = cell_position
            && !self.selection.is_selected(pos)
        {
            self.selection.select_item(pos, true);
        }
        let Some(obj) = item_obj else {
            // Empty space below all rows: pass (None, None) and leave the
            // selection unchanged.
            let guard = self.context_menu_handler.borrow();
            let menu = guard.as_ref().and_then(|handler| {
                handler(ContextMenuTarget {
                    item: None,
                    column_id: None,
                })
            });
            drop(guard);
            if let Some(menu) = menu {
                self.present_context_menu(
                    menu,
                    gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1),
                    weak,
                );
            }
            return;
        };
        let rect = gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1);
        self.invoke_context_menu(&obj, column_id, rect, weak);
    }

    /// Position of the focused row, falling back to the first selected
    /// position (lowest set bit of the selection bitset).
    fn focused_or_selected_position(&self) -> Option<u32> {
        if let Some(focus) = self.view.focus_child()
            && let Some(item) = self.bound_item_in_chain(&focus)
            && let Some(pos) = self.position_of_item(&item)
        {
            return Some(pos);
        }
        gtk::BitsetIter::init_first(&self.selection.selection()).map(|(_, pos)| pos)
    }

    /// `gtk::TreeListRow` at `pos` in the selection model, if any.
    fn tree_list_row_at(&self, pos: u32) -> Option<gtk::TreeListRow> {
        let obj =
            gio::prelude::ListModelExt::item(self.selection.upcast_ref::<gio::ListModel>(), pos)?;
        obj.downcast::<gtk::TreeListRow>().ok()
    }

    /// Inner equivalent of [`TreeTable::clear_search`], restoring the
    /// pre-search expansion snapshot for tree mode.
    fn clear_search_inner(&self) {
        if self.search.is_empty() {
            return;
        }
        self.search.replace_query(SearchQuery::default());
        self.search.set_match_count(0);
        if let Some(model) = self.virtual_model.as_ref() {
            model.clear_filter();
        }
        self.search.notify_filters();
        if self.is_tree
            && let Some(snapshot) = self.search_snapshot.borrow_mut().take()
        {
            self.restore_expansion_inner(snapshot);
        }
        self.search.refresh_cells();
    }

    fn restore_expansion_inner(&self, snapshot: ExpansionSnapshot<R>) {
        let list = self.selection.upcast_ref::<gio::ListModel>();
        let n = gio::prelude::ListModelExt::n_items(list);
        let wanted_row = |row: &gtk::TreeListRow| -> bool {
            match &snapshot {
                ExpansionSnapshot::RowIds(ids) => {
                    let Some(extract_id) = self.row_id.as_ref() else {
                        return false;
                    };
                    row.item()
                        .and_downcast::<T>()
                        .is_some_and(|item| ids.iter().any(|id| *id == extract_id(&item)))
                }
                ExpansionSnapshot::Objects(items) => row
                    .item()
                    .is_some_and(|item| items.iter().any(|i| i.as_ptr() == item.as_ptr())),
            }
        };
        // Collapse unwanted expansions backwards so parent collapses do
        // not shift earlier indices.
        let mut pos = n;
        while pos > 0 {
            pos -= 1;
            if let Some(row) = self.tree_list_row_at(pos)
                && row.is_expanded()
                && !wanted_row(&row)
            {
                row.set_expanded(false);
            }
        }
        // Expand wanted branches top-down so nested subtrees open cleanly.
        let mut idx = 0;
        while idx < gio::prelude::ListModelExt::n_items(list) {
            if let Some(row) = self.tree_list_row_at(idx)
                && row.is_expandable()
                && !row.is_expanded()
                && wanted_row(&row)
            {
                row.set_expanded(true);
            }
            idx += 1;
        }
    }

    /// Handles a `Menu` / `Shift+F10` key press (presenting a context menu
    /// for the focused or selected row), tree navigation keys in tree mode
    /// (`Right`/`Left`), and `Escape` (clearing an active search). Returns
    /// `glib::Propagation::Stop` when the key was consumed.
    #[allow(deprecated)]
    fn on_context_key(
        &self,
        key: gtk::gdk::Key,
        state: gtk::gdk::ModifierType,
        weak: std::rc::Weak<TreeTableInner<T, Id, R>>,
    ) -> glib::Propagation {
        if key == gtk::gdk::Key::Right || key == gtk::gdk::Key::Left {
            if !self.is_tree {
                return glib::Propagation::Proceed;
            }
            let Some(pos) = self.focused_or_selected_position() else {
                return glib::Propagation::Proceed;
            };
            let Some(row) = self.tree_list_row_at(pos) else {
                return glib::Propagation::Proceed;
            };
            if key == gtk::gdk::Key::Right {
                if row.is_expandable() && !row.is_expanded() {
                    row.set_expanded(true);
                    return glib::Propagation::Stop;
                }
            } else if row.is_expandable() && row.is_expanded() {
                row.set_expanded(false);
                return glib::Propagation::Stop;
            } else if let Some(parent) = row.parent()
                && let Some(parent_item) = parent.item()
                && let Some(parent_pos) = (0..gio::prelude::ListModelExt::n_items(
                    self.selection.upcast_ref::<gio::ListModel>(),
                ))
                    .find(|&pos| {
                        self.tree_list_row_at(pos)
                            .and_then(|candidate| candidate.item())
                            .is_some_and(|item| item.as_ptr() == parent_item.as_ptr())
                    })
            {
                self.selection.select_item(parent_pos, true);
                return glib::Propagation::Stop;
            }
            return glib::Propagation::Proceed;
        }
        if key == gtk::gdk::Key::Escape && !self.search.is_empty() {
            self.clear_search_inner();
            return glib::Propagation::Stop;
        }
        let is_context_key = key == gtk::gdk::Key::Menu
            || (key == gtk::gdk::Key::F10 && state.contains(gtk::gdk::ModifierType::SHIFT_MASK));
        if !is_context_key {
            return glib::Propagation::Proceed;
        }
        // Prefer the focused row's cell, falling back to the first
        // selected position.
        let mut item_obj: Option<glib::Object> = None;
        let mut rect = gtk::gdk::Rectangle::new(0, 0, 1, 1);
        let mut column_id: Option<Id> = None;
        if let Some(focus) = self.view.focus_child() {
            let mut chain = Vec::new();
            let mut current = Some(focus.clone());
            while let Some(widget) = current {
                chain.push(widget.clone());
                if widget == self.view {
                    break;
                }
                current = widget.parent();
            }
            column_id = self.column_id_in_chain(&chain);
            item_obj = self.bound_item_in_chain(&focus);
            if item_obj.is_some()
                && let Some((fx, fy)) = focus.translate_coordinates(&self.view, 0.0, 0.0)
            {
                rect = gtk::gdk::Rectangle::new(
                    fx as i32,
                    fy as i32,
                    focus.allocated_width().max(1),
                    focus.allocated_height().max(1),
                );
            }
        }
        if item_obj.is_none()
            && let Some((_, pos)) = gtk::BitsetIter::init_first(&self.selection.selection())
            && let Some(obj) =
                gio::prelude::ListModelExt::item(self.selection.upcast_ref::<gio::ListModel>(), pos)
        {
            item_obj = Some(obj);
        }
        let Some(obj) = item_obj else {
            return glib::Propagation::Proceed;
        };
        if self.context_menu_handler.borrow().is_none() {
            return glib::Propagation::Proceed;
        }
        self.invoke_context_menu(&obj, column_id, rect, weak);
        glib::Propagation::Stop
    }
}

/// The persistent backing store of `row`'s children, if any.
///
/// `gtk::TreeListRow::children()` returns the child model produced by the
/// `create_func` (the `gtk::FilterListModel` wrapping the branch's
/// `gio::ListStore`), so nested branches are always found through live
/// object references rather than pointer-keyed maps.
fn lazy_branch_store(row: &gtk::TreeListRow) -> Option<gio::ListStore> {
    let child_model = row.children()?;
    let filtered = child_model.downcast::<gtk::FilterListModel>().ok()?;
    filtered.model()?.downcast::<gio::ListStore>().ok()
}

/// Connects `expanded-notify` on every `gtk::TreeListRow` in the flattened
/// selection model that does not carry one yet. Rows created afterwards
/// (e.g. by re-expanding a collapsed branch) are wired by the splice path
/// in [`on_lazy_expanded_notify`].
fn wire_lazy_tree_rows<T: glib::object::IsA<glib::Object>, Id: ColumnId, R: RowId>(
    inner: &Rc<TreeTableInner<T, Id, R>>,
) {
    let Some(rt) = inner.lazy_tree.as_ref() else {
        return;
    };
    // Drop weak references to rows that are gone so the guard list does
    // not grow without bound.
    rt.wired
        .borrow_mut()
        .retain(|weak| weak.upgrade().is_some());

    let list = inner.selection.upcast_ref::<gio::ListModel>();
    for pos in 0..gio::prelude::ListModelExt::n_items(list) {
        let Some(obj) = gio::prelude::ListModelExt::item(list, pos) else {
            continue;
        };
        let Ok(row) = obj.downcast::<gtk::TreeListRow>() else {
            continue;
        };
        let already_wired = rt
            .wired
            .borrow()
            .iter()
            .any(|weak| weak.upgrade().is_some_and(|wired| wired == row));
        if already_wired {
            continue;
        }
        rt.wired.borrow_mut().push(row.downgrade());
        let weak = Rc::downgrade(inner);
        row.connect_expanded_notify(move |row| {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            on_lazy_expanded_notify(&inner, row);
        });
    }
}

/// `expanded-notify` handler driving the [`TableMode::LazyTree`] lifecycle.
///
/// On expand: remembers the branch's domain ID (so nested expansion state
/// survives collapse/re-expand cycles), materializes the children via
/// `load_children` into the branch's backing store, wires any newly
/// appeared rows, and cascades expansion into loaded child branches whose
/// IDs are remembered. On collapse: drops the children (dropping their
/// `GObject`s immediately) without erasing remembered descendant IDs; only
/// the directly collapsed branch's own ID is forgotten, and only for
/// user/programmatic collapses, not for descendants disposed alongside an
/// ancestor.
fn on_lazy_expanded_notify<T: glib::object::IsA<glib::Object>, Id: ColumnId, R: RowId>(
    inner: &Rc<TreeTableInner<T, Id, R>>,
    row: &gtk::TreeListRow,
) {
    let Some(rt) = inner.lazy_tree.as_ref() else {
        return;
    };
    if row.is_expanded() {
        let Some(item) = row.item().and_downcast::<T>() else {
            return;
        };
        if let Some(extract_id) = inner.row_id.as_ref() {
            let id = extract_id(&item);
            let mut remembered = inner.remembered_expanded_ids.borrow_mut();
            if !remembered.contains(&id) {
                remembered.push(id);
            }
        }
        if let Some(store) = lazy_branch_store(row)
            && let Some(children) = (rt.load_children)(&item)
        {
            let n = gio::prelude::ListModelExt::n_items(&children);
            let mut objects = Vec::with_capacity(n as usize);
            for pos in 0..n {
                if let Some(obj) = gio::prelude::ListModelExt::item(&children, pos) {
                    objects.push(obj);
                }
            }
            store.splice(0, store.n_items(), &objects);
        }
        // Wire the rows that just appeared so their `expanded-notify`
        // handlers fire on (re)expansion before the cascade below expands them.
        wire_lazy_tree_rows(inner);
        // Cascade re-expansion: expand newly loaded child branches whose
        // domain IDs are remembered (recursively through the notify handler).
        if let Some(extract_id) = inner.row_id.as_ref() {
            let remembered = inner.remembered_expanded_ids.borrow().clone();
            let list = inner.selection.upcast_ref::<gio::ListModel>();
            let n = gio::prelude::ListModelExt::n_items(list);
            let mut targets = Vec::new();
            for pos in 0..n {
                let Some(obj) = gio::prelude::ListModelExt::item(list, pos) else {
                    continue;
                };
                let Ok(candidate) = obj.downcast::<gtk::TreeListRow>() else {
                    continue;
                };
                if !candidate.is_expandable() || candidate.is_expanded() {
                    continue;
                }
                if candidate.parent().as_ref() != Some(row) {
                    continue;
                }
                let Some(child_item) = candidate.item().and_downcast::<T>() else {
                    continue;
                };
                if remembered.iter().any(|id| *id == extract_id(&child_item)) {
                    targets.push(candidate);
                }
            }
            for candidate in targets {
                candidate.set_expanded(true);
            }
        }
    } else {
        // Child branches are disposed by the tree model's own refcount
        // cascade (the branch stores are held weakly in `loaded_stores`),
        // which also destroys the descendant rows; each destroyed row fires
        // `expanded-notify` with `is_expanded() == false`. Rows that were
        // destroyed report `is_expandable() == false` and must not be
        // touched (their `item` is gone); live collapsed branches always
        // report expandable and only they forget their own ID. Child rows of
        // a collapsing ancestor therefore keep their remembered IDs unless
        // suppression (ancestor collapse of a remembered subtree or teardown)
        // says otherwise.
        if inner.suppress_collapse_forget.get() || !row.is_expandable() {
            return;
        }
        if let (Some(extract_id), Some(item)) =
            (inner.row_id.as_ref(), row.item().and_downcast::<T>())
        {
            let id = extract_id(&item);
            inner
                .remembered_expanded_ids
                .borrow_mut()
                .retain(|x| *x != id);
        }
    }
}

/// Unified `Flat` / `Tree` table controller over `gtk::ColumnView`.
pub struct TreeTable<T: glib::object::IsA<glib::Object>, Id: ColumnId = String, R: RowId = ()> {
    inner: Rc<TreeTableInner<T, Id, R>>,
    _marker: PhantomData<fn() -> T>,
}

impl<T: glib::object::IsA<glib::Object>, Id: ColumnId, R: RowId> Clone for TreeTable<T, Id, R> {
    fn clone(&self) -> Self {
        Self {
            inner: Rc::clone(&self.inner),
            _marker: PhantomData,
        }
    }
}

/// A weak reference to a [`TreeTable`], obtained via [`TreeTable::downgrade`].
///
/// # Why This Exists: Breaking Callback Reference Cycles
///
/// Callbacks registered on the table — [`TreeTable::connect_context_menu`],
/// and handlers you connect to [`TreeTable::selection`] or
/// [`TreeTable::widget`] yourself — are stored by GTK objects that the
/// table's inner state owns (directly or through the `gtk::ColumnView`).
/// Capturing a strong [`TreeTable`] handle in such a callback closes an
/// `Rc` reference cycle:
///
/// ```text
/// TreeTable ──▶ TreeTableInner ──▶ GObject (selection / view / handler slot)
///    ▲                                    │
///    └────────── callback closure ◀───────┘
/// ```
///
/// Neither side is ever dropped: the table, its model items, and its
/// per-instance display-wide `gtk::CssProvider` all leak (and
/// [`TreeTable`]'s `Drop` cleanup never runs).
///
/// Capture a `WeakTreeTable` instead. It upgrades successfully exactly
/// while at least one strong handle is alive and cannot keep the table
/// alive by itself.
pub struct WeakTreeTable<T: glib::object::IsA<glib::Object>, Id: ColumnId = String, R: RowId = ()> {
    inner: std::rc::Weak<TreeTableInner<T, Id, R>>,
    _marker: PhantomData<fn() -> T>,
}

impl<T: glib::object::IsA<glib::Object>, Id: ColumnId, R: RowId> Clone for WeakTreeTable<T, Id, R> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            _marker: PhantomData,
        }
    }
}

impl<T: glib::object::IsA<glib::Object>, Id: ColumnId, R: RowId> WeakTreeTable<T, Id, R> {
    /// Reconstructs a strong [`TreeTable`] handle when at least one still
    /// exists, or returns `None` once every strong handle has been dropped.
    pub fn upgrade(&self) -> Option<TreeTable<T, Id, R>> {
        let inner = self.inner.upgrade()?;
        Some(TreeTable {
            inner,
            _marker: PhantomData,
        })
    }

    /// Returns the number of strong [`TreeTable`] handles currently alive.
    pub fn strong_count(&self) -> usize {
        self.inner.strong_count()
    }

    /// Returns `true` while at least one strong [`TreeTable`] handle is alive.
    pub fn is_alive(&self) -> bool {
        self.inner.strong_count() > 0
    }
}

impl<T: glib::object::IsA<glib::Object>, Id: ColumnId> TreeTable<T, Id, ()> {
    /// Creates a new table with [`SelectionMode::Single`] and no domain row-ID extractor.
    pub fn new(root: gio::ListStore, mode: TableMode<T>, columns: Vec<ColumnSpec<T, Id>>) -> Self {
        Self::with_selection(root, mode, SelectionMode::Single, columns)
    }

    /// Creates a new table with an explicit [`SelectionMode`] and no domain row-ID extractor.
    ///
    /// Panics if `columns` is empty.
    pub fn with_selection(
        root: gio::ListStore,
        mode: TableMode<T>,
        selection_mode: SelectionMode,
        columns: Vec<ColumnSpec<T, Id>>,
    ) -> Self {
        Self::build_internal(root, mode, selection_mode, columns, None)
    }
}

impl<T: glib::object::IsA<glib::Object>, Id: ColumnId, R: RowId> TreeTable<T, Id, R> {
    /// Creates a new table with a domain row-ID extractor callback so rows can
    /// be queried and selected via [`Self::selected_row_ids`], [`Self::select_row_id`],
    /// [`Self::select_row_ids`], and [`Self::snapshot_memento`] / [`Self::apply_memento`].
    ///
    /// Panics if `columns` is empty.
    pub fn with_row_id(
        root: gio::ListStore,
        mode: TableMode<T>,
        selection_mode: SelectionMode,
        columns: Vec<ColumnSpec<T, Id>>,
        row_id: impl Fn(&T) -> R + 'static,
    ) -> Self {
        Self::build_internal(root, mode, selection_mode, columns, Some(Box::new(row_id)))
    }

    /// Sets whether the table expands to fill its parent pane or is restricted
    /// to a fixed pixel width.
    ///
    /// This only configures the underlying `gtk::ColumnView` and its columns;
    /// it never touches a parent `gtk::ScrolledWindow`. Callers embedding
    /// `table.widget()` in a `gtk::ScrolledWindow` must configure that scroller
    /// themselves (see the `apply_width_policy` helper in `examples/demo.rs`):
    /// for [`TableWidth::Fixed(px)`] cap it with
    /// `set_min_content_width(px)` / `set_max_content_width(px)` and
    /// `set_propagate_natural_width(false)`, otherwise the scroller keeps the
    /// `ColumnView`'s natural width and the viewport stretches across the pane.
    ///
    /// * [`TableWidth::Expand`]: `hexpand = true`, `halign = Fill`,
    ///   `width_request = -1`, and each column's configured
    ///   [`ColumnSpec::expand`](crate::ColumnSpec::expand) flag is restored
    ///   (falling back to the last column if none is configured), so the
    ///   table fills the pane through a single absorbing column.
    /// * [`TableWidth::Fixed`]: `hexpand = false`, `halign = Start`,
    ///   `width_request = px`, and each column's configured
    ///   [`ColumnSpec::expand`](crate::ColumnSpec::expand) flag is restored
    ///   (same last-column fallback).
    ///
    /// Initial [`ColumnSpec::initial_width`] values are baselines, not
    /// locks: the absorbing column grows/shrinks on top of its baseline,
    /// while every other column keeps its width when a border is dragged.
    pub fn set_table_width(&self, width: TableWidth) {
        // Sole-expander rule: honour the caller's `expand` flags, but if
        // none is set, expand the last column so leftover space has
        // exactly one destination instead of being split proportionally.
        let any_default_expand = self.inner.registered.iter().any(|e| e.default_expand);
        let last_index = self.inner.registered.len().saturating_sub(1);
        for (idx, entry) in self.inner.registered.iter().enumerate() {
            let should_expand = if any_default_expand {
                entry.default_expand
            } else {
                idx == last_index
            };
            entry.column.set_expand(should_expand);
        }
        match width {
            TableWidth::Expand => {
                self.inner.view.set_hexpand(true);
                self.inner.view.set_halign(gtk::Align::Fill);
                self.inner.view.set_width_request(-1);
            }
            TableWidth::Fixed(px) => {
                let px = px.max(1);
                self.inner.view.set_hexpand(false);
                self.inner.view.set_halign(gtk::Align::Start);
                self.inner.view.set_width_request(px);
            }
        }
        *self.inner.table_width.borrow_mut() = width;
    }

    /// Returns the currently active [`TableWidth`] policy.
    pub fn table_width(&self) -> TableWidth {
        *self.inner.table_width.borrow()
    }

    /// Drops every cached page of a `TableMode::LazyFlat` table and notifies
    /// observers that the whole range changed. No-op in other modes.
    pub fn invalidate_virtual_cache(&self) {
        if let Some(model) = self.inner.virtual_model.as_ref() {
            model.invalidate_cache();
            if !self.inner.search.is_empty() {
                self.refresh_virtual_search();
                self.inner.search.refresh_cells();
            }
        }
    }

    /// Updates the reported item count of a `TableMode::LazyFlat` table,
    /// dropping all cached pages. No-op in other modes.
    pub fn set_virtual_len(&self, total_items: u32) {
        if let Some(model) = self.inner.virtual_model.as_ref() {
            model.set_total_items(total_items);
            if !self.inner.search.is_empty() {
                self.refresh_virtual_search();
                self.inner.search.refresh_cells();
            }
        }
    }

    fn build_internal(
        root: gio::ListStore,
        mode: TableMode<T>,
        selection_mode: SelectionMode,
        columns: Vec<ColumnSpec<T, Id>>,
        row_id: Option<RowIdFn<T, R>>,
    ) -> Self {
        assert!(
            !columns.is_empty(),
            "TreeTable requires at least one column"
        );

        let is_tree = matches!(&mode, TableMode::Tree { .. } | TableMode::LazyTree { .. });

        let pipeline: Pipeline<T> = match mode {
            TableMode::Flat => Pipeline::Flat,
            TableMode::Tree { children } => Pipeline::Tree(Rc::new(move |obj: &glib::Object| {
                obj.downcast_ref::<T>().and_then(&children)
            })),
            TableMode::LazyFlat {
                total_items,
                chunk_size,
                max_cached_chunks,
                load_chunk,
            } => Pipeline::LazyFlat(VirtualListModel::new(
                total_items,
                chunk_size,
                max_cached_chunks,
                load_chunk,
            )),
            TableMode::LazyTree {
                has_children,
                load_children,
                search_children,
            } => {
                let hooks = LazyTreeHooks {
                    has_children: Rc::new(has_children),
                    load_children: Rc::new(load_children),
                    branch_stores: Rc::new(RefCell::new(Vec::new())),
                    loaded_stores: Rc::new(RefCell::new(HashMap::new())),
                };
                let search_children = Rc::new(search_children);
                let loaded_stores = Rc::clone(&hooks.loaded_stores);
                let load_children = Rc::clone(&hooks.load_children);
                let search_cb: ChildrenCallback = Rc::new(move |obj: &glib::Object| {
                    let item = obj.downcast_ref::<T>()?;
                    if let Some(sc) = search_children.as_deref() {
                        return sc(item);
                    }
                    loaded_stores
                        .borrow()
                        .get(&(item.as_ptr() as usize))
                        .and_then(|weak| weak.upgrade())
                        .map(|store| store.upcast())
                });
                Pipeline::LazyTree {
                    hooks,
                    search_cb,
                    load_children,
                }
            }
        };
        let children_cb: Option<ChildrenCallback> = match &pipeline {
            Pipeline::Flat | Pipeline::LazyFlat(_) => None,
            Pipeline::Tree(cb) => Some(cb.clone()),
            Pipeline::LazyTree { search_cb, .. } => Some(search_cb.clone()),
        };
        let view = gtk::ColumnView::builder()
            .reorderable(true)
            .show_row_separators(true)
            .show_column_separators(true)
            .build();

        let (style_class, css_provider) = install_style_provider(&view);

        let mut search_extractors: Vec<SearchExtractor> = Vec::new();
        let columns: Vec<(ColumnSpec<T, Id>, bool)> = columns
            .into_iter()
            .map(|mut spec| {
                let searchable = spec.search_text.is_some();
                if let Some(search_text) = spec.search_text.take() {
                    search_extractors.push(Box::new(move |obj: &glib::Object| {
                        obj.downcast_ref::<T>()
                            .map(&search_text)
                            .unwrap_or_default()
                    }));
                }
                (spec, searchable)
            })
            .collect();
        let search = Rc::new(SearchState::new(search_extractors, children_cb.clone()));

        let cell_bindings: CellBindings = Rc::new(RefCell::new(HashMap::new()));
        let mut registered: Vec<RegisteredColumn<Id>> = Vec::with_capacity(columns.len());
        let mut pinned_spec: Option<(Id, gtk::ColumnViewColumn)> = None;

        for (idx, (spec, searchable)) in columns.into_iter().enumerate() {
            let use_expander = is_tree && idx == 0;
            let column_name = spec.id.to_string();
            let factory = build_column_factory::<T>(
                use_expander,
                column_name.clone(),
                spec.make_cell,
                spec.bind_cell,
                spec.tooltip_text,
                searchable,
                Rc::clone(&search),
                Rc::clone(&cell_bindings),
            );

            let initial_visible = if use_expander {
                true
            } else {
                spec.default_visible
            };

            let mut builder = gtk::ColumnViewColumn::builder()
                .title(&spec.title)
                .id(&column_name)
                .factory(&factory)
                .resizable(spec.resizable)
                .expand(spec.expand)
                .visible(initial_visible);

            if spec.initial_width > 0 {
                builder = builder.fixed_width(spec.initial_width);
            }

            if let Some(ref sorter) = spec.sorter {
                builder = builder.sorter(sorter);
            }

            let column = builder.build();
            view.append_column(&column);
            name_column_header(&view, idx, &format!("{column_name}-header"));

            if use_expander {
                pinned_spec = Some((spec.id.clone(), column.clone()));
            }

            registered.push(RegisteredColumn {
                id: spec.id,
                title: spec.title,
                column,
                default_expand: spec.expand,
                initial_width: spec.initial_width,
            });
        }

        let pin =
            pinned_spec.map(|(pin_id, pin_col)| PinnedColumn::install(&view, pin_id, &pin_col));

        let (selection, virtual_model, lazy_tree) = match pipeline {
            Pipeline::Flat => (
                bind_model_with_search(
                    &view,
                    root.clone(),
                    None,
                    selection_mode,
                    Rc::clone(&search),
                ),
                None,
                None,
            ),
            Pipeline::Tree(cb) => (
                bind_model_with_search(
                    &view,
                    root.clone(),
                    Some(cb),
                    selection_mode,
                    Rc::clone(&search),
                ),
                None,
                None,
            ),
            Pipeline::LazyTree {
                hooks,
                load_children,
                ..
            } => (
                bind_lazy_tree_with_search(
                    &view,
                    root.clone(),
                    hooks,
                    selection_mode,
                    Rc::clone(&search),
                ),
                None,
                Some(LazyTreeRuntime {
                    load_children,
                    wired: RefCell::new(Vec::new()),
                }),
            ),
            Pipeline::LazyFlat(model) => {
                let list_model: gio::ListModel = model.clone().upcast();
                let selection = crate::model::make_selection_model(list_model, selection_mode);
                view.set_model(Some(&selection));
                (selection, Some(model), None)
            }
        };

        let table = Self {
            inner: Rc::new(TreeTableInner {
                view,
                selection,
                pin,
                registered,
                row_id,
                is_tree,
                search,
                search_snapshot: RefCell::new(None),
                style_class,
                css_provider,
                style: RefCell::new(TableStyle::default()),
                table_width: RefCell::new(TableWidth::default()),
                context_menu_handler: RefCell::new(None),
                active_popover: RefCell::new(None),
                cell_bindings,
                remembered_expanded_ids: RefCell::new(Vec::new()),
                suppress_collapse_forget: Cell::new(false),
                lazy_tree,
                virtual_model,
            }),
            _marker: PhantomData,
        };
        table.attach_context_controllers();
        if table.inner.lazy_tree.is_some() {
            // Wire the root branch rows created while the model was bound,
            // and keep wiring on every model change (appended roots,
            // re-inserted rows, etc.) so no `gtk::TreeListRow` is ever
            // left without its `expanded-notify` handler.
            wire_lazy_tree_rows(&table.inner);
            let weak = Rc::downgrade(&table.inner);
            table.selection().connect_items_changed(move |_, _, _, _| {
                if let Some(inner) = weak.upgrade() {
                    wire_lazy_tree_rows(&inner);
                }
            });
        }
        // Apply the default policy so a freshly built table already expands
        // (and its auto-sized columns share the pane) before the caller
        // optionally calls `set_table_width`.
        table.set_table_width(TableWidth::default());
        table
    }

    /// Returns the underlying `gtk::ColumnView`.
    pub fn widget(&self) -> &gtk::ColumnView {
        &self.inner.view
    }

    /// Creates a [`WeakTreeTable`] handle that does not keep this table alive.
    ///
    /// Use it inside callbacks the table itself stores — notably
    /// [`Self::connect_context_menu`] — to avoid the `Rc` reference cycle
    /// that a strong handle capture would create. See [`WeakTreeTable`] for
    /// the details.
    pub fn downgrade(&self) -> WeakTreeTable<T, Id, R> {
        WeakTreeTable {
            inner: Rc::downgrade(&self.inner),
            _marker: PhantomData,
        }
    }

    /// Returns the currently presented context-menu popover, if one is open.
    pub fn active_context_popover(&self) -> Option<gtk::PopoverMenu> {
        self.inner.active_popover.borrow().clone()
    }

    /// Returns the active `gtk::SelectionModel` (`SingleSelection` or `MultiSelection`).
    ///
    /// Handlers connected to the returned model are stored on a GObject the
    /// table's inner state owns, so capturing a strong [`TreeTable`] handle
    /// in one creates the same kind of `Rc` cycle as
    /// [`TreeTable::connect_context_menu`]; capture a
    /// [`TreeTable::downgrade`] handle ([`WeakTreeTable`]) instead.
    pub fn selection(&self) -> &gtk::SelectionModel {
        &self.inner.selection
    }

    /// Replaces the active search query. Empty or whitespace-only input clears
    /// search and restores the unfiltered model.
    ///
    /// Matching is a case-insensitive substring search OR-ed across all columns
    /// declared with [`ColumnSpec::search_text`]. In flat and lazy-flat modes
    /// only matching rows remain visible (lazy-flat scans its virtual items).
    /// In tree mode ancestor rows of matching descendants are retained and
    /// automatically expanded while search is active; clearing restores the
    /// pre-search expansion state.
    pub fn set_search(&self, query: &str) {
        let normalized = SearchQuery::new(query);
        if normalized.is_empty() {
            self.clear_search();
            return;
        }

        let was_active = !self.inner.search.is_empty();
        if !was_active && self.inner.is_tree {
            *self.inner.search_snapshot.borrow_mut() = Some(self.snapshot_expansion());
        }

        self.inner.search.replace_query(normalized);
        if self.inner.virtual_model.is_some() {
            self.refresh_virtual_search();
        } else {
            self.inner.search.update_match_count();
        }
        self.inner.search.notify_filters();
        if self.inner.is_tree {
            self.expand_search_ancestors();
        }
        self.inner.search.refresh_cells();
    }

    /// Clears the active search query and restores the unfiltered model.
    pub fn clear_search(&self) {
        if self.inner.search.is_empty() {
            return;
        }

        self.inner.search.replace_query(SearchQuery::default());
        self.inner.search.set_match_count(0);
        if let Some(model) = self.inner.virtual_model.as_ref() {
            model.clear_filter();
        }
        self.inner.search.notify_filters();
        if self.inner.is_tree {
            let snapshot = self.inner.search_snapshot.borrow_mut().take();
            if let Some(snapshot) = snapshot {
                self.restore_expansion(snapshot);
            }
        }
        self.inner.search.refresh_cells();
    }

    /// Returns the normalized active query (trimmed), or an empty string when
    /// search is not active.
    pub fn search_query(&self) -> String {
        self.inner.search.query().as_str().to_owned()
    }

    /// Number of rows that directly matched the active query before ancestor
    /// retention in tree mode. Returns `0` when no query is active.
    pub fn search_match_count(&self) -> usize {
        self.inner.search.match_count()
    }

    /// Recomputes the filtered mapping of a `LazyFlat` virtual model from the
    /// current query and updates the match count. No-op in other modes.
    fn refresh_virtual_search(&self) {
        let Some(model) = self.inner.virtual_model.as_ref() else {
            return;
        };
        if self.inner.search.is_empty() {
            model.clear_filter();
            self.inner.search.set_match_count(0);
            return;
        }
        let query = self.inner.search.query();
        let positions = model.matching_positions(|obj| self.inner.search.row_matches(obj, &query));
        let count = model.apply_filter(positions);
        self.inner.search.set_match_count(count);
    }

    fn snapshot_expansion(&self) -> ExpansionSnapshot<R> {
        if self.inner.row_id.is_some() {
            ExpansionSnapshot::RowIds(self.expanded_row_ids())
        } else {
            let list = self.inner.selection.upcast_ref::<gio::ListModel>();
            let n = gio::prelude::ListModelExt::n_items(list);
            let mut items = Vec::new();
            for pos in 0..n {
                let Some(obj) = gio::prelude::ListModelExt::item(list, pos) else {
                    continue;
                };
                let (Some(row), _) = extract_row::<T>(&obj) else {
                    continue;
                };
                if row.is_expanded()
                    && let Some(item) = row.item()
                {
                    items.push(item);
                }
            }
            ExpansionSnapshot::Objects(items)
        }
    }

    fn restore_expansion(&self, snapshot: ExpansionSnapshot<R>) {
        match snapshot {
            ExpansionSnapshot::RowIds(ids) => self.set_expanded_row_ids(&ids),
            ExpansionSnapshot::Objects(items) => self.set_expanded_items(&items),
        }
    }

    fn set_expanded_items(&self, wanted: &[glib::Object]) {
        let is_wanted = |obj: &glib::Object| {
            let ptr = obj.as_ptr();
            wanted.iter().any(|item| item.as_ptr() == ptr)
        };
        let list = self.inner.selection.upcast_ref::<gio::ListModel>();

        let mut pos = gio::prelude::ListModelExt::n_items(list);
        while pos > 0 {
            pos -= 1;
            let Some(obj) = gio::prelude::ListModelExt::item(list, pos) else {
                continue;
            };
            let (Some(row), _) = extract_row::<T>(&obj) else {
                continue;
            };
            if row.is_expanded() && !row.item().is_some_and(|item| is_wanted(&item)) {
                row.set_expanded(false);
            }
        }

        if wanted.is_empty() {
            return;
        }

        let mut idx = 0;
        while idx < gio::prelude::ListModelExt::n_items(list) {
            if let Some(obj) = gio::prelude::ListModelExt::item(list, idx)
                && let (Some(row), _) = extract_row::<T>(&obj)
                && row.is_expandable()
                && !row.is_expanded()
                && row.item().is_some_and(|item| is_wanted(&item))
            {
                row.set_expanded(true);
            }
            idx += 1;
        }
    }

    fn expand_search_ancestors(&self) {
        let list = self.inner.selection.upcast_ref::<gio::ListModel>();
        loop {
            let n = gio::prelude::ListModelExt::n_items(list);
            let mut changed = false;
            for pos in 0..n {
                let Some(obj) = gio::prelude::ListModelExt::item(list, pos) else {
                    continue;
                };
                let (Some(row), _) = extract_row::<T>(&obj) else {
                    continue;
                };
                if !row.is_expanded()
                    && row.is_expandable()
                    && (row
                        .children()
                        .is_some_and(|model| gio::prelude::ListModelExt::n_items(&model) > 0)
                        || row
                            .item()
                            .is_some_and(|item| self.inner.search.has_matching_child(&item)))
                {
                    row.set_expanded(true);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// Connects a callback invoked when the user double-clicks a row or
    /// presses `Enter` / `Space` on the focused row.
    ///
    /// Automatically unwraps `gtk::TreeListRow` in `TableMode::Tree` and
    /// `TableMode::LazyTree` so the handler always receives `&T`. Returns the
    /// `glib::SignalHandlerId` so callers can disconnect it if needed.
    pub fn connect_row_activated<F>(&self, f: F) -> glib::SignalHandlerId
    where
        F: Fn(&T) + 'static,
    {
        let inner = &self.inner;
        let selection = inner.selection.clone();
        inner.view.connect_activate(move |_, pos| {
            let list = selection.upcast_ref::<gio::ListModel>();
            if let Some(obj) = gio::prelude::ListModelExt::item(list, pos)
                && let Some(item) = extract_item::<T>(&obj)
            {
                f(&item);
            }
        })
    }

    /// Registers the callback invoked when the user requests a context
    /// menu via secondary (right) mouse click or the `Menu` / `Shift+F10`
    /// keyboard shortcut.
    ///
    /// If the callback returns `Some(menu)`, a `gtk::PopoverMenu` is
    /// anchored at the pointer coordinates (or the focused row bounds for
    /// keyboard triggers) and presented. Returning `None` suppresses the
    /// popover. Re-registering replaces any previously registered
    /// callback.
    ///
    /// Pointer-triggered invocations first apply the standard
    /// right-click selection behaviour: a right-clicked row that is not
    /// already selected is selected exclusively, while an already
    /// selected row (including one in a multi-selection) keeps the
    /// existing selection, and clicks on empty space leave the
    /// selection untouched.
    ///
    /// # Reference cycles
    ///
    /// The callback is stored inside the table's own state, so capturing a
    /// strong [`TreeTable`] handle in it creates an `Rc` cycle
    /// (callback → table → inner state → callback) that prevents the table
    /// — and its per-instance CSS provider — from ever being dropped.
    /// Capture a [`TreeTable::downgrade`] handle ([`WeakTreeTable`]) instead
    /// and upgrade it inside the callback; see [`WeakTreeTable`] for the
    /// full explanation.
    pub fn connect_context_menu<F, M>(&self, f: F)
    where
        F: Fn(ContextMenuTarget<'_, T, Id>) -> Option<M> + 'static,
        M: Into<ContextMenu>,
    {
        let handler: ContextMenuHandler<T, Id> = Box::new(move |target| f(target).map(Into::into));
        *self.inner.context_menu_handler.borrow_mut() = Some(handler);
    }

    /// Attaches the secondary-button gesture and the context-menu key
    /// controller to the underlying `gtk::ColumnView`. Uses weak
    /// references so the controllers cannot keep the table alive.
    fn attach_context_controllers(&self) {
        let weak = Rc::downgrade(&self.inner);

        let gesture_weak = weak.clone();
        let gesture = gtk::GestureClick::new();
        gesture.set_button(gtk::gdk::BUTTON_SECONDARY);
        gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
        gesture.connect_pressed(move |_, n_press, x, y| {
            if n_press != 1 {
                return;
            }
            if let Some(inner) = gesture_weak.upgrade() {
                inner.on_secondary_pressed(x, y, gesture_weak.clone());
            }
        });
        self.inner.view.add_controller(gesture);

        let key = gtk::EventControllerKey::new();
        key.set_propagation_phase(gtk::PropagationPhase::Capture);
        key.connect_key_pressed(move |_, key, _, state| {
            if let Some(inner) = weak.upgrade() {
                inner.on_context_key(key, state, weak.clone())
            } else {
                glib::Propagation::Proceed
            }
        });
        self.inner.view.add_controller(key);
    }

    /// Returns `true` when column `0` is pinned (`TableMode::Tree` and
    /// `TableMode::LazyTree`).
    pub fn has_pinned_column(&self) -> bool {
        self.inner.pin.is_some()
    }

    /// Updates font size, minimum row height, and vertical cell padding at runtime.
    pub fn set_style(&self, style: &TableStyle) {
        let css = render_table_css(&self.inner.style_class, style);
        self.inner.css_provider.load_from_string(&css);
        *self.inner.style.borrow_mut() = style.clone();
    }

    /// Returns a copy of the currently active [`TableStyle`].
    pub fn style(&self) -> TableStyle {
        self.inner.style.borrow().clone()
    }

    /// Returns all registered columns in current left-to-right display order.
    pub fn columns(&self) -> Vec<ColumnEntry<Id>> {
        let model = self.inner.view.columns();
        let count = gio::prelude::ListModelExt::n_items(&model);
        let mut out = Vec::with_capacity(count as usize);

        for pos in 0..count {
            if let Some(col) = gio::prelude::ListModelExt::item(&model, pos)
                .and_downcast::<gtk::ColumnViewColumn>()
                && let Some(reg) = self.inner.registered.iter().find(|r| r.column == col)
            {
                out.push(ColumnEntry {
                    id: reg.id.clone(),
                    title: reg.title.clone(),
                    column: col,
                });
            }
        }

        out
    }

    /// Shows or hides column `id` (ignores hiding the pinned column in `Tree` mode).
    pub fn set_column_visible(&self, id: &Id, visible: bool) {
        if let Some(ref pin) = self.inner.pin
            && pin.id() == id
            && !visible
        {
            return;
        }
        if let Some(reg) = self.inner.registered.iter().find(|r| &r.id == id) {
            reg.column.set_visible(visible);
        }
    }

    /// Moves column `id` to `target_index` (clamped to `>= 1` in `Tree` mode).
    pub fn move_column(&self, id: &Id, target_index: usize) {
        if let Some(ref pin) = self.inner.pin
            && pin.id() == id
        {
            return;
        }
        let Some(reg) = self.inner.registered.iter().find(|r| &r.id == id) else {
            return;
        };
        let max_index = self.inner.registered.len().saturating_sub(1);
        let clamped = if self.inner.pin.is_some() {
            PinnedColumn::<Id>::clamp_target_index(target_index).min(max_index)
        } else {
            target_index.min(max_index)
        };
        self.inner.view.insert_column(clamped as u32, &reg.column);
    }

    /// Returns all currently selected typed items.
    pub fn selected_items(&self) -> Vec<T> {
        let bitset = self.inner.selection.selection();
        let list = self.inner.selection.upcast_ref::<gio::ListModel>();
        let mut out = Vec::new();

        if let Some((iter, first_pos)) = gtk::BitsetIter::init_first(&bitset) {
            if let Some(obj) = gio::prelude::ListModelExt::item(list, first_pos)
                && let Some(item) = extract_item::<T>(&obj)
            {
                out.push(item);
            }
            for pos in iter {
                if let Some(obj) = gio::prelude::ListModelExt::item(list, pos)
                    && let Some(item) = extract_item::<T>(&obj)
                {
                    out.push(item);
                }
            }
        }

        out
    }

    /// Returns the first currently selected typed item, if any.
    pub fn selected_item(&self) -> Option<T> {
        let bitset = self.inner.selection.selection();
        let (_, first_pos) = gtk::BitsetIter::init_first(&bitset)?;
        let obj = gio::prelude::ListModelExt::item(
            self.inner.selection.upcast_ref::<gio::ListModel>(),
            first_pos,
        )?;
        extract_item::<T>(&obj)
    }

    /// Returns the domain row IDs of all currently selected rows.
    ///
    /// Returns an empty `Vec` if no `row_id` extractor was configured via
    /// [`Self::with_row_id`].
    pub fn selected_row_ids(&self) -> Vec<R> {
        let Some(extract_id) = self.inner.row_id.as_ref() else {
            return Vec::new();
        };
        self.selected_items().iter().map(&extract_id).collect()
    }

    /// Selects a single visible row matching `target_id`, clearing any existing selection.
    ///
    /// Returns `true` if a matching row was found and selected; otherwise clears
    /// the selection and returns `false`.
    pub fn select_row_id(&self, target_id: &R) -> bool {
        let Some(extract_id) = self.inner.row_id.as_ref() else {
            return false;
        };
        let list = self.inner.selection.upcast_ref::<gio::ListModel>();
        for pos in 0..gio::prelude::ListModelExt::n_items(list) {
            let Some(obj) = gio::prelude::ListModelExt::item(list, pos) else {
                continue;
            };
            if let Some(item) = extract_item::<T>(&obj)
                && &extract_id(&item) == target_id
            {
                return self.inner.selection.select_item(pos, true);
            }
        }
        self.inner.selection.unselect_all();
        false
    }

    /// Atomically replaces the selection with all visible rows matching `target_ids`.
    ///
    /// Returns the count of matched rows.
    pub fn select_row_ids(&self, target_ids: &[R]) -> usize {
        let Some(extract_id) = self.inner.row_id.as_ref() else {
            return 0;
        };
        let list = self.inner.selection.upcast_ref::<gio::ListModel>();
        let n = gio::prelude::ListModelExt::n_items(list);

        let wanted: HashSet<&R> = target_ids.iter().collect();
        let selected = gtk::Bitset::new_empty();
        let mask = gtk::Bitset::new_empty();
        if n > 0 {
            mask.add_range(0, n);
        }

        let mut matched_positions = Vec::new();
        if !wanted.is_empty() {
            for pos in 0..n {
                let Some(obj) = gio::prelude::ListModelExt::item(list, pos) else {
                    continue;
                };
                if let Some(item) = extract_item::<T>(&obj)
                    && wanted.contains(&extract_id(&item))
                {
                    selected.add(pos);
                    matched_positions.push(pos);
                }
            }
        }

        if !self.inner.selection.set_selection(&selected, &mask) {
            // `GtkSingleSelection` does not implement `set_selection`; drive
            // it through `select_item` (keeping the first visible match) or
            // clear it when nothing matched.
            match matched_positions.first().copied() {
                Some(pos) => {
                    self.inner.selection.select_item(pos, true);
                }
                None => {
                    self.inner.selection.unselect_all();
                }
            }
        }
        matched_positions.len()
    }

    /// Returns the domain row IDs of all currently expanded tree branch rows
    /// in top-down pre-order.
    ///
    /// Returns an empty `Vec` in `Flat` mode or when no `row_id` extractor was
    /// configured via [`Self::with_row_id`].
    /// Expands the branch at visible row index `pos` in tree mode.
    ///
    /// Returns `true` only when `pos` referred to an expandable
    /// [`gtk::TreeListRow`] that was collapsed and is now expanded.
    /// Returns `false` in flat mode, for leaf rows, out-of-range indices,
    /// or when the row was already expanded.
    pub fn expand_row(&self, pos: u32) -> bool {
        if !self.inner.is_tree {
            return false;
        }
        let Some(row) = self.inner.tree_list_row_at(pos) else {
            return false;
        };
        if row.is_expandable() && !row.is_expanded() {
            row.set_expanded(true);
            true
        } else {
            false
        }
    }

    /// Collapses the branch at visible row index `pos` in tree mode.
    ///
    /// Returns `true` only when `pos` referred to an expanded
    /// [`gtk::TreeListRow`] that is now collapsed; `false` otherwise
    /// (flat mode, leaf rows, already collapsed, out of range).
    pub fn collapse_row(&self, pos: u32) -> bool {
        if !self.inner.is_tree {
            return false;
        }
        let Some(row) = self.inner.tree_list_row_at(pos) else {
            return false;
        };
        if row.is_expandable() && row.is_expanded() {
            row.set_expanded(false);
            true
        } else {
            false
        }
    }

    /// Toggles the expansion state of the branch at visible row index
    /// `pos` in tree mode.
    ///
    /// Returns `Some(true)` if the row is now expanded, `Some(false)` if it
    /// is now collapsed, or `None` if `pos` is not an expandable branch
    /// row (or the table is in flat mode).
    pub fn toggle_row_expanded(&self, pos: u32) -> Option<bool> {
        if !self.inner.is_tree {
            return None;
        }
        let row = self.inner.tree_list_row_at(pos)?;
        if !row.is_expandable() {
            return None;
        }
        let expanded = !row.is_expanded();
        row.set_expanded(expanded);
        Some(expanded)
    }

    /// Toggles the expansion state of the branch whose domain ID is `id`.
    ///
    /// Requires a row-ID extractor configured via [`Self::with_row_id`].
    /// Returns `Some(new_expanded_state)` when the row was found and is
    /// expandable, or `None` otherwise.
    pub fn toggle_row_id_expanded(&self, id: &R) -> Option<bool> {
        let extract_id = self.inner.row_id.as_ref()?;
        let list = self.inner.selection.upcast_ref::<gio::ListModel>();
        for pos in 0..gio::prelude::ListModelExt::n_items(list) {
            let Some(obj) = gio::prelude::ListModelExt::item(list, pos) else {
                continue;
            };
            let (Some(_row), Some(item)) = extract_row::<T>(&obj) else {
                continue;
            };
            if &extract_id(&item) == id {
                return self.toggle_row_expanded(pos);
            }
        }
        None
    }

    /// Returns `true` if the branch with domain ID `id` is currently
    /// expanded in tree mode.
    pub fn is_row_id_expanded(&self, id: &R) -> bool {
        let Some(extract_id) = self.inner.row_id.as_ref() else {
            return false;
        };
        let list = self.inner.selection.upcast_ref::<gio::ListModel>();
        for pos in 0..gio::prelude::ListModelExt::n_items(list) {
            let Some(obj) = gio::prelude::ListModelExt::item(list, pos) else {
                continue;
            };
            let (Some(row), Some(item)) = extract_row::<T>(&obj) else {
                continue;
            };
            if &extract_id(&item) == id {
                return row.is_expandable() && row.is_expanded();
            }
        }
        false
    }

    /// Returns the domain row IDs of all currently expanded branches.
    ///
    /// Returns an empty `Vec` if no `row_id` extractor was configured via
    /// [`Self::with_row_id`]. In `TableMode::LazyTree` the remembered
    /// expansion state is returned, so nested branch IDs stay visible even
    /// while their parent is collapsed.
    pub fn expanded_row_ids(&self) -> Vec<R> {
        if self.inner.lazy_tree.is_some() {
            return self.inner.remembered_expanded_ids.borrow().clone();
        }
        let Some(extract_id) = self.inner.row_id.as_ref() else {
            return Vec::new();
        };
        let list = self.inner.selection.upcast_ref::<gio::ListModel>();
        let n = gio::prelude::ListModelExt::n_items(list);
        let mut expanded = Vec::new();

        for pos in 0..n {
            let Some(obj) = gio::prelude::ListModelExt::item(list, pos) else {
                continue;
            };
            let (Some(list_row), Some(item)) = extract_row::<T>(&obj) else {
                continue;
            };
            if list_row.is_expanded() {
                expanded.push(extract_id(&item));
            }
        }

        expanded
    }

    /// Collapses any branches not in `target_ids` and expands matching branches
    /// top-down so nested subtrees open cleanly in a single pass.
    ///
    /// In `TableMode::LazyTree` this also replaces the remembered expansion
    /// state, so nested branch IDs are (re)loaded through cascade expansion.
    pub fn set_expanded_row_ids(&self, target_ids: &[R]) {
        if self.inner.lazy_tree.is_some() {
            *self.inner.remembered_expanded_ids.borrow_mut() = target_ids.to_vec();
        }
        let Some(extract_id) = self.inner.row_id.as_ref() else {
            return;
        };
        let wanted: HashSet<&R> = target_ids.iter().collect();
        let list = self.inner.selection.upcast_ref::<gio::ListModel>();

        // Collapse branches that should no longer be expanded (walk backwards so
        // collapsing a parent does not shift earlier indices).
        let mut pos = gio::prelude::ListModelExt::n_items(list);
        while pos > 0 {
            pos -= 1;
            let Some(obj) = gio::prelude::ListModelExt::item(list, pos) else {
                continue;
            };
            let (Some(list_row), Some(item)) = extract_row::<T>(&obj) else {
                continue;
            };
            if list_row.is_expanded() && !wanted.contains(&extract_id(&item)) {
                list_row.set_expanded(false);
            }
        }

        if wanted.is_empty() {
            return;
        }

        // Expand matching branches top-down: expanding a parent inserts its children
        // immediately after `pos`, so the forward loop visits nested children too.
        let mut idx = 0;
        while idx < gio::prelude::ListModelExt::n_items(list) {
            if let Some(obj) = gio::prelude::ListModelExt::item(list, idx)
                && let (Some(list_row), Some(item)) = extract_row::<T>(&obj)
                && list_row.is_expandable()
                && !list_row.is_expanded()
                && wanted.contains(&extract_id(&item))
            {
                list_row.set_expanded(true);
            }
            idx += 1;
        }
    }

    /// Captures the complete serializable view memento: column order, hidden
    /// columns, explicit column widths, primary sort state, expanded tree
    /// branches, selected domain row IDs, and horizontal/vertical scroll offsets.
    pub fn snapshot_memento(&self) -> TableMemento<Id, R> {
        let ordered = self.columns();
        let column_order = ordered.iter().map(|entry| entry.id.clone()).collect();
        let hidden_columns = ordered
            .iter()
            .filter(|entry| !entry.column.is_visible())
            .map(|entry| entry.id.clone())
            .collect();
        let column_widths = ordered
            .iter()
            .filter_map(|entry| {
                let w = entry.column.fixed_width();
                (w > 0).then(|| (entry.id.clone(), w))
            })
            .collect();

        let (sort_column, sort_ascending) = self.active_sort_state();
        let expanded_rows = self.expanded_row_ids();
        let selected_rows = self.selected_row_ids();
        let hadjustment = self.inner.view.hadjustment().map_or(0.0, |adj| adj.value());
        let vadjustment = self.inner.view.vadjustment().map_or(0.0, |adj| adj.value());

        TableMemento {
            column_order,
            hidden_columns,
            column_widths,
            sort_column,
            sort_ascending,
            expanded_rows,
            selected_rows,
            hadjustment,
            vadjustment,
        }
    }

    /// Restores column layout, column widths, sorting, branch expansion, row
    /// selection, and scroll offsets from `memento`.
    pub fn apply_memento(&self, memento: &TableMemento<Id, R>) {
        let known_ids: Vec<Id> = self.inner.registered.iter().map(|r| r.id.clone()).collect();
        let pinned_id = self.inner.pin.as_ref().map(PinnedColumn::id);
        let plan = normalize_layout(pinned_id, &known_ids, memento);

        let width_map: HashMap<&Id, i32> = memento
            .column_widths
            .iter()
            .filter(|(_, w)| *w > 0)
            .map(|(id, w)| (id, *w))
            .collect();

        for (pos, id) in plan.column_order.iter().enumerate() {
            if let Some(reg) = self.inner.registered.iter().find(|r| &r.id == id) {
                self.inner.view.insert_column(pos as u32, &reg.column);
                let visible = pinned_id == Some(id) || !plan.hidden_columns.contains(id);
                reg.column.set_visible(visible);
                // Fall back to the column's initial width when the
                // memento carries no explicit width for it.
                let fixed_w = width_map
                    .get(id)
                    .copied()
                    .unwrap_or(if reg.initial_width > 0 {
                        reg.initial_width
                    } else {
                        -1
                    });
                reg.column.set_fixed_width(fixed_w);
                // `expand` is re-applied below via `set_table_width` so the
                // sole-expander rule holds after restore, even for columns
                // with an explicit `fixed_width` (which acts as a baseline).
                reg.column.set_expand(false);
            }
        }

        match plan.sort_column {
            Some(ref sort_id) => {
                if let Some(reg) = self.inner.registered.iter().find(|r| &r.id == sort_id) {
                    let dir = if plan.sort_ascending {
                        gtk::SortType::Ascending
                    } else {
                        gtk::SortType::Descending
                    };
                    self.inner.view.sort_by_column(Some(&reg.column), dir);
                }
            }
            None => {
                self.inner
                    .view
                    .sort_by_column(None::<&gtk::ColumnViewColumn>, gtk::SortType::Ascending);
            }
        }

        if self.inner.row_id.is_some() {
            self.set_expanded_row_ids(&memento.expanded_rows);
            self.select_row_ids(&memento.selected_rows);
        }

        // Re-apply the active width policy so the sole-expander rule
        // (and the view's hexpand/halign/width_request) holds after
        // restore, regardless of the widths just restored above.
        let current = *self.inner.table_width.borrow();
        self.set_table_width(current);

        // Restore scroll offsets only once GTK has allocated the view and
        // updated the adjustments for any expansion/collapse done above.
        // A timeout that fires before layout can still observe a stale
        // `upper` (notably in `Tree` mode, where expanding or collapsing a
        // branch changes the content height on the next layout pass). Keep
        // re-applying the target until each axis has reported the same
        // `(upper, page_size)` on consecutive polls and the value stuck, with
        // bounded retries so a never-realized view does not poll forever.
        fn axis_config(adj: &gtk::Adjustment) -> (f64, f64) {
            (adj.upper(), adj.page_size())
        }

        fn config_close(a: (f64, f64), b: (f64, f64)) -> bool {
            (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5
        }

        fn restore_axis(
            adj: Option<gtk::Adjustment>,
            target: f64,
            last_config: &mut Option<(f64, f64)>,
        ) -> bool {
            let Some(adj) = adj else {
                *last_config = None;
                return false;
            };
            if adj.page_size() <= 0.0 {
                *last_config = None;
                return false;
            }
            let cfg = axis_config(&adj);
            let max = (cfg.0 - cfg.1).max(adj.lower());
            let desired = target.clamp(adj.lower(), max);
            adj.set_value(desired);
            let settled = last_config.is_some_and(|prev| config_close(prev, cfg))
                && (adj.value() - desired).abs() < 0.5;
            *last_config = Some(cfg);
            settled
        }

        fn restore_scroll(
            view_weak: &glib::WeakRef<gtk::ColumnView>,
            target_h: f64,
            target_v: f64,
            mut last_h: Option<(f64, f64)>,
            mut last_v: Option<(f64, f64)>,
            remaining: u32,
        ) {
            let Some(view) = view_weak.upgrade() else {
                return;
            };
            let done_h = restore_axis(view.hadjustment(), target_h, &mut last_h);
            let done_v = restore_axis(view.vadjustment(), target_v, &mut last_v);
            if done_h && done_v {
                return;
            }
            if remaining == 0 {
                return;
            }
            let view_weak = view_weak.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(50), move || {
                restore_scroll(
                    &view_weak,
                    target_h,
                    target_v,
                    last_h,
                    last_v,
                    remaining - 1,
                );
            });
        }

        let view_weak = self.inner.view.downgrade();
        let target_h = memento.hadjustment;
        let target_v = memento.vadjustment;
        glib::timeout_add_local_once(std::time::Duration::from_millis(50), move || {
            restore_scroll(&view_weak, target_h, target_v, None, None, 40);
        });
    }

    /// Backward-compatible alias for [`Self::snapshot_memento`].
    pub fn snapshot_config(&self) -> TableMemento<Id, R> {
        self.snapshot_memento()
    }

    /// Backward-compatible alias for [`Self::apply_memento`].
    pub fn apply_config(&self, cfg: &TableMemento<Id, R>) {
        self.apply_memento(cfg);
    }

    fn active_sort_state(&self) -> (Option<Id>, bool) {
        let Some(cv_sorter) = self
            .inner
            .view
            .sorter()
            .and_downcast::<gtk::ColumnViewSorter>()
        else {
            return (None, true);
        };

        let ascending = cv_sorter.primary_sort_order() == gtk::SortType::Ascending;
        let sort_col = cv_sorter.primary_sort_column().and_then(|col| {
            self.inner
                .registered
                .iter()
                .find(|r| r.column == col)
                .map(|r| r.id.clone())
        });

        (sort_col, ascending)
    }
}

const HIGHLIGHT_BASE_KEY: &str = "tree-table-search-highlight-base";

struct StoredHighlightBase(Option<gtk::pango::AttrList>);

fn content_widget(cell: &gtk::ColumnViewCell, use_expander: bool) -> Option<gtk::Widget> {
    if use_expander {
        cell.child()
            .and_downcast::<gtk::TreeExpander>()
            .and_then(|expander| expander.child())
    } else {
        cell.child()
    }
}

fn for_each_highlightable_widget(widget: &gtk::Widget, f: &mut impl FnMut(&gtk::Widget)) {
    if is_search_highlight_ignored(widget) {
        return;
    }
    f(widget);
    let mut child = widget.first_child();
    while let Some(current) = child {
        for_each_highlightable_widget(&current, f);
        child = current.next_sibling();
    }
}

fn ensure_label_base(label: &gtk::Label) -> Option<gtk::pango::AttrList> {
    let obj: &glib::Object = label.upcast_ref();
    let stored = unsafe {
        obj.data::<StoredHighlightBase>(HIGHLIGHT_BASE_KEY)
            .map(|ptr| (*ptr.as_ptr()).0.clone())
    };
    if let Some(base) = stored {
        return base;
    }
    let base = label.attributes();
    unsafe {
        obj.set_data(HIGHLIGHT_BASE_KEY, StoredHighlightBase(base.clone()));
    }
    base
}

fn restore_label_base(label: &gtk::Label) {
    let obj: &glib::Object = label.upcast_ref();
    let stored = unsafe { obj.steal_data::<StoredHighlightBase>(HIGHLIGHT_BASE_KEY) };
    if let Some(StoredHighlightBase(base)) = stored {
        label.set_attributes(base.as_ref());
    }
}

fn clear_search_highlight(widget: &gtk::Widget) {
    for_each_highlightable_widget(widget, &mut |widget| {
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            restore_label_base(label);
        }
    });
}

fn apply_search_highlight(widget: &gtk::Widget, query: &SearchQuery) {
    if query.is_empty() {
        clear_search_highlight(widget);
        return;
    }
    for_each_highlightable_widget(widget, &mut |widget| {
        let Some(label) = widget.downcast_ref::<gtk::Label>() else {
            return;
        };
        let text = label.label();
        let ranges = highlight_ranges(&text, query);
        if ranges.is_empty() {
            restore_label_base(label);
            return;
        }
        let base = ensure_label_base(label);
        let attrs = base.unwrap_or_default();
        let text_len = text.len();
        for range in ranges {
            if range.start >= range.end || range.end > text_len {
                continue;
            }
            let mut attr = gtk::pango::AttrInt::new_weight(gtk::pango::Weight::Bold);
            attr.set_start_index(range.start as u32);
            attr.set_end_index(range.end as u32);
            attrs.insert(attr);
        }
        label.set_attributes(Some(&attrs));
    });
}

fn rebind_cell<T: glib::object::IsA<glib::Object>>(
    cell: &gtk::ColumnViewCell,
    use_expander: bool,
    bind_cell: &BindCellFn<T>,
    tooltip_text: Option<&TooltipFn<T>>,
    searchable: bool,
    query: &SearchQuery,
) {
    let content = content_widget(cell, use_expander);
    if let Some(content) = &content {
        clear_search_highlight(content);
    }

    let Some(raw_item) = cell.item() else {
        return;
    };
    let (list_row, maybe_item) = extract_row::<T>(&raw_item);
    let Some(item) = maybe_item else {
        return;
    };

    if use_expander && let Some(expander) = cell.child().and_downcast::<gtk::TreeExpander>() {
        expander.set_list_row(list_row.as_ref());
    }

    let Some(content) = content else {
        return;
    };
    bind_cell(&content, &item);
    if let Some(tooltip_fn) = tooltip_text {
        let text = tooltip_fn(&item);
        content.set_tooltip_text(Some(&text));
    }
    if searchable && !query.is_empty() {
        apply_search_highlight(&content, query);
    }
}

#[allow(clippy::too_many_arguments)]
fn build_column_factory<T: glib::object::IsA<glib::Object>>(
    use_expander: bool,
    cell_name: String,
    make_cell: MakeCellFn,
    bind_cell: BindCellFn<T>,
    tooltip_text: Option<TooltipFn<T>>,
    searchable: bool,
    search_state: Rc<SearchState>,
    cell_bindings: CellBindings,
) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let bind_cell: Rc<BindCellFn<T>> = Rc::new(bind_cell);
    let tooltip_text: Option<Rc<TooltipFn<T>>> = tooltip_text.map(Rc::new);

    factory.connect_setup(move |_, obj| {
        let Some(cell) = obj.downcast_ref::<gtk::ColumnViewCell>() else {
            return;
        };
        let content = make_cell();
        stamp_cell_name(&content, &cell_name);
        if use_expander {
            let expander = gtk::TreeExpander::builder().child(&content).build();
            cell.set_child(Some(&expander));
        } else {
            cell.set_child(Some(&content));
        }
    });

    let refresh: CellRefreshFn = {
        let bind_cell = Rc::clone(&bind_cell);
        let tooltip_text = tooltip_text.clone();
        let cell_bindings = Rc::clone(&cell_bindings);
        Rc::new(move |cell: &gtk::ColumnViewCell, query: &SearchQuery| {
            rebind_cell(
                cell,
                use_expander,
                bind_cell.as_ref(),
                tooltip_text.as_deref(),
                searchable,
                query,
            );
            if let (Some(content), Some(item)) = (
                content_widget(cell, use_expander),
                cell.item().and_then(|raw| extract_item::<T>(&raw)),
            ) {
                cell_bindings.borrow_mut().insert(
                    content.as_ptr() as usize,
                    (
                        content.downgrade(),
                        item.upcast::<glib::Object>().downgrade(),
                    ),
                );
            }
        })
    };

    factory.connect_bind({
        let refresh = Rc::clone(&refresh);
        let search_state = Rc::clone(&search_state);
        move |_, obj| {
            let Some(cell) = obj.downcast_ref::<gtk::ColumnViewCell>() else {
                return;
            };
            let query = search_state.query();
            refresh(cell, &query);
            search_state.register_cell(cell, Rc::clone(&refresh));
        }
    });

    factory.connect_unbind({
        let cell_bindings = Rc::clone(&cell_bindings);
        move |_, obj| {
            let Some(cell) = obj.downcast_ref::<gtk::ColumnViewCell>() else {
                return;
            };
            if let Some(content) = content_widget(cell, use_expander) {
                cell_bindings
                    .borrow_mut()
                    .remove(&(content.as_ptr() as usize));
            }
            search_state.unregister_cell(cell);
            if let Some(content) = content_widget(cell, use_expander) {
                clear_search_highlight(&content);
            }
            if use_expander {
                if let Some(expander) = cell.child().and_downcast::<gtk::TreeExpander>() {
                    if let Some(link) = expander.child().and_downcast::<crate::spec::LinkCell>() {
                        link.set_bound_item(None);
                    }
                    expander.set_list_row(None);
                }
            } else if let Some(link) = cell.child().and_downcast::<crate::spec::LinkCell>() {
                link.set_bound_item(None);
            }
        }
    });

    factory
}

/// GTK reports an unset widget name as the type name (`GtkLabel`), not `""`.
fn explicit_name(widget: &gtk::Widget) -> bool {
    widget.widget_name().as_str() != widget.type_().name()
}

/// Name `widget` with `name` when neither it nor a descendant already has one.
fn stamp_cell_name(widget: &gtk::Widget, name: &str) {
    if explicit_name(widget) || descendant_has_explicit_name(widget) {
        return;
    }
    widget.set_widget_name(name);
}

fn descendant_has_explicit_name(widget: &gtk::Widget) -> bool {
    let mut child = widget.first_child();
    while let Some(current) = child {
        if explicit_name(&current) || descendant_has_explicit_name(&current) {
            return true;
        }
        child = current.next_sibling();
    }
    false
}

/// Widget name of the header button GTK created for column `index`.
fn name_column_header(view: &gtk::ColumnView, index: usize, name: &str) {
    let Some(header) = header_widget(view) else {
        return;
    };
    let mut child = header.first_child();
    let mut at = 0;
    while let Some(widget) = child {
        if at == index {
            if !explicit_name(&widget) {
                widget.set_widget_name(name);
            }
            return;
        }
        at += 1;
        child = widget.next_sibling();
    }
}

fn header_widget(view: &gtk::ColumnView) -> Option<gtk::Widget> {
    let mut child = view.first_child();
    while let Some(widget) = child {
        if widget.css_name() == "header" {
            return Some(widget);
        }
        child = widget.next_sibling();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::TableConfig;

    #[test]
    fn tampered_tree_config_keeps_pinned_column_first_and_visible() {
        let known = vec!["name".to_owned(), "kind".to_owned(), "size".to_owned()];
        let tampered = TableConfig {
            column_order: vec![
                "size".to_owned(),
                "ghost".to_owned(),
                "name".to_owned(),
                "size".to_owned(),
            ],
            hidden_columns: vec!["name".to_owned(), "size".to_owned(), "ghost".to_owned()],
            sort_column: Some("size".to_owned()),
            sort_ascending: false,
            ..Default::default()
        };

        let plan = normalize_layout(Some(&"name".to_owned()), &known, &tampered);
        assert_eq!(plan.column_order, vec!["name", "size", "kind"]);
        assert_eq!(plan.hidden_columns, HashSet::from(["size".to_owned()]));
        assert_eq!(plan.sort_column.as_deref(), Some("size"));
        assert!(!plan.sort_ascending);
    }

    #[test]
    fn flat_mode_allows_moving_and_hiding_column_zero() {
        let known = vec!["name".to_owned(), "kind".to_owned(), "size".to_owned()];
        let cfg = TableConfig {
            column_order: vec!["size".to_owned(), "kind".to_owned(), "name".to_owned()],
            hidden_columns: vec!["name".to_owned()],
            sort_column: Some("kind".to_owned()),
            sort_ascending: true,
            ..Default::default()
        };

        let plan = normalize_layout(None, &known, &cfg);
        assert_eq!(plan.column_order, vec!["size", "kind", "name"]);
        assert_eq!(plan.hidden_columns, HashSet::from(["name".to_owned()]));
        assert_eq!(plan.sort_column.as_deref(), Some("kind"));
        assert!(plan.sort_ascending);
    }

    #[test]
    fn integer_column_ids_work_in_normalize_layout() {
        let known: Vec<u32> = vec![10, 20, 30];
        let cfg = TableConfig {
            column_order: vec![30, 10],
            hidden_columns: vec![10, 30],
            sort_column: Some(30),
            sort_ascending: false,
            ..Default::default()
        };

        let plan = normalize_layout(Some(&10), &known, &cfg);
        assert_eq!(plan.column_order, vec![10, 30, 20]);
        assert_eq!(plan.hidden_columns, HashSet::from([30]));
        assert_eq!(plan.sort_column, Some(30));
        assert!(!plan.sort_ascending);
    }

    #[test]
    fn render_table_css_generates_scoped_rules() {
        let css = render_table_css(
            "tree-table-7",
            &TableStyle {
                font_size_pt: Some(10.5),
                row_min_height: Some(24),
                cell_vertical_padding: Some(1),
            },
        );
        assert!(css.contains("columnview.tree-table-7 { font-size: 10.5pt; }"));
        assert!(css.contains("columnview.tree-table-7 > listview > row { min-height: 24px; }"));
        assert!(css.contains(
            "columnview.tree-table-7 > listview > row > cell { padding-top: 1px; padding-bottom: 1px; }"
        ));
        assert_eq!(render_table_css("tree-table-7", &TableStyle::default()), "");
    }
}

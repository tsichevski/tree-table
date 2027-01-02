//! Declarative configuration types for [`crate::TreeTable`].
//!
//! Callers describe columns once with [`ColumnSpec<T, Id>`], choose a
//! hierarchy mode ([`TableMode`]) and selection mode ([`SelectionMode`]), and
//! persist user customizations with [`TableMemento<Id, R>`] and [`TableStyle`].
//!
//! # Generic Column Identifiers (`Id: ColumnId = String`)
//!
//! By default `Id` is `String`, so `ColumnSpec<MyItem>`, `TableConfig`, and
//! `TreeTable<MyItem>` require no extra type argument. Callers who prefer
//! integer IDs (`i32`, `u32`) or a strongly typed `enum` can pass any type
//! implementing [`ColumnId`]. The id's [`Display`] text is the GTK column id
//! and the cell widget name.
//!
//! # Note on `gtk::prelude::*`
//!
//! [`ColumnSpec::sorter`] accepts any `impl IsA<gtk::Sorter>` (such as
//! `gtk::StringSorter` or `gtk::NumericSorter`) and calls `.upcast()`. In
//! `gtk4-rs`, `.upcast()` lives on `glib::object::Cast`, which is brought into
//! scope by importing `gtk::prelude::*`.

use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::fmt::{Debug, Display};
use std::hash::Hash;
use std::rc::Rc;

/// Trait implemented automatically for valid column identifier types.
///
/// Any `Clone + Eq + Hash + Debug + Display + 'static` type—including `String`,
/// `i32`, or `u32`—can be used as a column ID. A custom enum must implement
/// [`Display`]: that string is the GTK column id and the cell widget name.
pub trait ColumnId: Clone + Eq + Hash + Debug + Display + 'static {}

impl<T: Clone + Eq + Hash + Debug + Display + 'static> ColumnId for T {}

/// Trait implemented automatically for valid domain row identifier types.
///
/// Any `Clone + Eq + Hash + Debug + 'static` type—such as `u64`, `u32`, `i64`,
/// `String`, or a newtype wrapper—can be used with [`crate::TreeTable::with_row_id`].
pub trait RowId: Clone + Eq + Hash + Debug + 'static {}

impl<T: Clone + Eq + Hash + Debug + 'static> RowId for T {}

/// Closure returning the child list model for a branch node in `TableMode::Tree` and `TableMode::LazyTree`.
///
/// Return `Some(child_model)` for branch nodes and `None` for leaf nodes.
pub type ChildrenFn<T> = Box<dyn Fn(&T) -> Option<gio::ListModel> + 'static>;

/// Fast predicate indicating whether `item` can have child rows.
pub type HasChildrenFn<T> = Box<dyn Fn(&T) -> bool>;

/// Chunk loader for [`TableMode::LazyFlat`]: given `(offset, limit)`,
/// returns up to `limit` items starting at `offset`.
pub type LoadChunkFn<T> = Box<dyn Fn(u32, u32) -> Vec<T>>;

/// Closure allocating an unbound cell widget once per recycled row slot.
pub type MakeCellFn = Box<dyn Fn() -> gtk::Widget + 'static>;

/// Closure binding a typed domain item `&T` onto a recycled cell widget.
///
/// When writing inline closures passed to [`ColumnSpec::new`], annotate the
/// second parameter (`|widget, item: &MyItem| { ... }`) so `rustc` knows `T`
/// before type-checking method calls inside the closure body.
pub type BindCellFn<T> = Box<dyn Fn(&gtk::Widget, &T) + 'static>;

/// Closure extracting a domain row identifier `R` from a row item `&T`.
pub type RowIdFn<T, R> = Box<dyn Fn(&T) -> R + 'static>;

/// Selects whether rows are displayed flat or as an expandable hierarchy.
pub enum TableMode<T: glib::object::IsA<glib::Object>> {
    /// Eager flat table backed by a standard `gio::ListModel`.
    Flat,
    /// Virtual/paged flat table: reports `total_items` upfront and loads
    /// chunks of `chunk_size` on demand as the user scrolls, retaining at
    /// most `max_cached_chunks` pages in memory.
    LazyFlat {
        /// Total number of virtual rows reported to GTK.
        total_items: u32,
        /// Number of rows loaded per page when paging on demand.
        chunk_size: u32,
        /// Maximum number of pages retained in the in-memory cache.
        max_cached_chunks: usize,
        /// Loader invoked with `(offset, limit)` to fetch a page of rows.
        load_chunk: LoadChunkFn<T>,
    },
    /// Eagerly traversed tree where `children` supplies child models
    /// directly.
    Tree {
        /// Callback returning children for branch nodes (`None` for leaves).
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

/// Row selection policy wired onto `gtk::ColumnView` via `gtk::SelectionModel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SelectionMode {
    /// At most one row selected at a time (`gtk::SingleSelection`).
    #[default]
    Single,
    /// Zero, one, or multiple rows selected simultaneously (`gtk::MultiSelection`).
    Multi,
}

/// Controls the horizontal sizing policy of the [`crate::TreeTable`] widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TableWidth {
    /// Expands horizontally to fill the available window or pane width (`hexpand = true`, `width-request = -1`).
    #[default]
    Expand,
    /// Restricts the table widget to a fixed width in pixels (`hexpand = false`, `halign = Start`, `width-request = px`).
    Fixed(i32),
}

mod link_cell_imp {
    use super::*;

    #[derive(Default)]
    pub struct LinkCell {
        pub bound_item: RefCell<Option<glib::Object>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LinkCell {
        const NAME: &'static str = "TreeTableLinkCell";
        type Type = super::LinkCell;
        type ParentType = gtk::Button;
    }

    impl ObjectImpl for LinkCell {}
    impl WidgetImpl for LinkCell {}
    impl ButtonImpl for LinkCell {}
}

glib::wrapper! {
    /// Frameless `.link`-styled `gtk::Button` holding the currently bound row object.
    pub struct LinkCell(ObjectSubclass<link_cell_imp::LinkCell>)
        @extends gtk::Button, gtk::Widget,
        @implements gtk::Accessible, gtk::Actionable, gtk::Buildable, gtk::ConstraintTarget;
}

impl LinkCell {
    fn new(xalign: f32, width_chars: i32) -> Self {
        // `width_chars` floors the label's minimum width so a narrow column
        // can still shrink instead of forcing horizontal scrolling under
        // `TableWidth::Expand`. Leave `max_width_chars` unset: the natural
        // width follows the current text, so widening the column reveals the
        // full link text while a too-narrow column ellipsizes it.
        let clamped = width_chars.clamp(4, 8);
        let label = gtk::Label::builder()
            .xalign(xalign)
            .width_chars(clamped)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let btn: Self = glib::Object::builder()
            .property("child", &label)
            .property("has-frame", false)
            .property("halign", gtk::Align::Start)
            .build();
        btn.add_css_class("link");
        btn
    }

    pub(crate) fn set_bound_item(&self, item: Option<glib::Object>) {
        *self.imp().bound_item.borrow_mut() = item;
    }

    fn bound_item(&self) -> Option<glib::Object> {
        self.imp().bound_item.borrow().clone()
    }

    fn set_link_label(&self, text: &str) {
        if let Some(label) = self.child().and_downcast::<gtk::Label>() {
            label.set_label(text);
        }
    }
}

/// Closure returning dynamic hover tooltip text for a row item `&T`.
pub type TooltipFn<T> = Box<dyn Fn(&T) -> String + 'static>;

/// Closure returning the searchable plain text of a row item `&T` for one
/// column.
///
/// The returned text is matched case-insensitively as a substring and, for a
/// column with a bound label, the matched ranges are highlighted in labels
/// inside that column's bound cell. The text does not need to be identical to
/// the displayed text, but for visible highlighting it should appear in a
/// label (or descendant label) updated by [`ColumnSpec::bind_cell`].
pub type SearchTextFn<T> = Box<dyn Fn(&T) -> String + 'static>;

/// Widget CSS class used as a private marker for labels/subtrees excluded from
/// automatic search highlighting.
const IGNORE_SEARCH_HIGHLIGHT_CLASS: &str = "tree-table-ignore-search-highlight";

/// Excludes a label (or subtree) in a composite cell from automatic search
/// highlighting, for example count or SKU-prefix labels next to a category
/// name.
///
/// Calling this on a container excludes its descendant labels as well. The
/// column's text still participates in filtering as usual.
pub fn ignore_search_highlight(widget: &gtk::Widget) {
    widget.add_css_class(IGNORE_SEARCH_HIGHLIGHT_CLASS);
}

/// Returns whether `widget` is marked with [`ignore_search_highlight`].
pub(crate) fn is_search_highlight_ignored(widget: &gtk::Widget) -> bool {
    widget.has_css_class(IGNORE_SEARCH_HIGHLIGHT_CLASS)
}

/// Declarative specification for a single column in [`crate::TreeTable`].
pub struct ColumnSpec<T: glib::object::IsA<glib::Object>, Id: ColumnId = String> {
    /// Stable caller-assigned identifier used in [`TableMemento`] and lookups.
    pub id: Id,
    /// Header title text shown in the column header bar.
    pub title: String,
    /// Initial visibility when no saved [`TableMemento`] overrides it.
    pub default_visible: bool,
    /// Whether users can drag the right header border to resize the column.
    pub resizable: bool,
    /// Whether leftover horizontal space is distributed into this column.
    pub expand: bool,
    /// Initial pixel width applied as `fixed_width` at construction.
    /// `-1` (the default) means unset: the column auto-sizes from content.
    pub initial_width: i32,
    /// Tooltip callback: given a reference to the row item, it returns the
    /// full text to display in a tooltip when the user hovers the cell.
    /// Set to `None` for no tooltip.
    pub tooltip_text: Option<TooltipFn<T>>,
    /// Optional per-column sorter combined into `gtk::ColumnView::sorter()`.
    pub sorter: Option<gtk::Sorter>,
    /// Optional closure returning the plain searchable text for a row.
    ///
    /// `None` means this column is neither matched nor highlighted. Searchable
    /// columns are OR-ed together: a row matches when any searchable column's
    /// text contains the active query. Searchability is attached to the column
    /// spec, so hidden columns remain searchable.
    ///
    /// For visual highlighting, the column cell should contain a `gtk::Label`
    /// (or descendant label, including inside `ColumnSpec::link`) whose text
    /// contains the matched text. Cells without labels are still filtered
    /// correctly, just without visible highlighting.
    pub search_text: Option<SearchTextFn<T>>,
    /// Factory callback allocating an unbound widget for a cell slot.
    pub make_cell: MakeCellFn,
    /// Factory callback populating a cell widget from a bound `&T` item.
    ///
    /// Prefer `gtk::Label::set_text` / `set_markup` over direct attribute
    /// manipulation: while search highlighting is in use, the crate
    /// snapshots a label's attribute list the first time it highlights and
    /// restores from that snapshot when the highlight clears, so caller
    /// mutations made through `gtk::Label::set_attributes` after the first
    /// highlight can be clobbered.
    pub bind_cell: BindCellFn<T>,
}

impl<T: glib::object::IsA<glib::Object>, Id: ColumnId> ColumnSpec<T, Id> {
    /// Creates a visible, resizable, non-expanding column specification.
    pub fn new(
        id: impl Into<Id>,
        title: impl Into<String>,
        make_cell: impl Fn() -> gtk::Widget + 'static,
        bind_cell: impl Fn(&gtk::Widget, &T) + 'static,
        tooltip_text: Option<TooltipFn<T>>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            default_visible: true,
            resizable: true,
            expand: false,
            initial_width: -1,
            sorter: None,
            search_text: None,
            make_cell: Box::new(make_cell),
            bind_cell: Box::new(bind_cell),
            tooltip_text,
        }
    }

    /// Creates a single-click hyperlink column rendered with a frameless
    /// `.link`-styled button wrapping an ellipsized `gtk::Label`.
    ///
    /// Clicking the link text invokes `on_click(&item)` immediately without
    /// requiring a double-click, while clicking elsewhere in the row selects
    /// the row normally.
    ///
    /// `width_chars` is the label's *minimum* width and is clamped to
    /// `4..=8` so the link can shrink in a narrow pane under
    /// [`TableWidth::Expand`]. The label's natural width follows the current
    /// text, so widening the column shows the full link text and narrowing it
    /// ellipsizes the overflow.
    pub fn link(
        id: impl Into<Id>,
        title: impl Into<String>,
        xalign: f32,
        width_chars: i32,
        label_fn: impl Fn(&T) -> String + 'static,
        on_click: impl Fn(&T) + 'static,
        tooltip_text: Option<TooltipFn<T>>,
    ) -> Self {
        let on_click = Rc::new(on_click);
        let label_fn = Rc::new(label_fn);

        let make_cell = move || {
            let link_btn = LinkCell::new(xalign, width_chars);
            let on_click = Rc::clone(&on_click);
            link_btn.connect_clicked(move |btn| {
                if let Some(obj) = btn.bound_item()
                    && let Some(item) = obj.downcast_ref::<T>()
                {
                    on_click(item);
                }
            });
            link_btn.upcast()
        };

        let bind_cell = move |widget: &gtk::Widget, item: &T| {
            if let Some(link_btn) = widget.downcast_ref::<LinkCell>() {
                link_btn.set_link_label(&label_fn(item));
                link_btn.set_bound_item(Some(item.clone().upcast()));
            }
        };

        Self::new(id, title, make_cell, bind_cell, tooltip_text)
    }

    /// Overrides the initial visibility of this column.
    pub fn default_visible(mut self, visible: bool) -> Self {
        self.default_visible = visible;
        self
    }

    /// Sets whether users can drag the column border to resize it.
    pub fn resizable(mut self, resizable: bool) -> Self {
        self.resizable = resizable;
        self
    }

    /// Sets whether leftover horizontal space is distributed into this column.
    pub fn expand(mut self, expand: bool) -> Self {
        self.expand = expand;
        self
    }

    /// Sets the column's initial width in pixels, applied as `fixed_width`
    /// when the table is built. Values `<= 0` leave the column auto-sized.
    /// An initial width is a *baseline*: a column with `expand` set still
    /// absorbs leftover space on top of it.
    pub fn initial_width(mut self, px: i32) -> Self {
        self.initial_width = px;
        self
    }

    /// Attaches any `gtk::Sorter` subclass (such as `StringSorter` or `NumericSorter`).
    pub fn sorter(mut self, sorter: impl glib::object::IsA<gtk::Sorter>) -> Self {
        self.sorter = Some(sorter.upcast());
        self
    }

    /// Marks this column as searchable and returns the plain text matched for
    /// a row. May be called once per searchable column.
    ///
    /// The matched text is highlighted in `gtk::Label` widgets inside this
    /// column's bound cell. Labels can opt out of highlighting with
    /// [`ignore_search_highlight`]. Cells without labels are still filtered
    /// correctly, just not visually highlighted.
    pub fn search_text(mut self, f: impl Fn(&T) -> String + 'static) -> Self {
        self.search_text = Some(Box::new(f));
        self
    }
}

/// Visual font and row-height overrides applied per [`crate::TreeTable`] instance.
///
/// Any `None` field leaves the active GTK theme value unchanged.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TableStyle {
    /// Font size in points (`pt`), e.g. `Some(11.0)`.
    pub font_size_pt: Option<f64>,
    /// Minimum row height in pixels (`px`), e.g. `Some(26)`.
    pub row_min_height: Option<i32>,
    /// Vertical top and bottom cell padding in pixels (`px`), e.g. `Some(2)`.
    pub cell_vertical_padding: Option<i32>,
}

/// Complete serializable view memento: column layout, explicit column widths,
/// sort state, expanded branches, selected domain row IDs, and scroll offsets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableMemento<Id: ColumnId = String, R: RowId = ()> {
    /// Column IDs ordered left-to-right.
    pub column_order: Vec<Id>,
    /// Column IDs currently hidden from display.
    pub hidden_columns: Vec<Id>,
    /// Explicit pixel widths (`fixed-width > 0`) for user-resized columns.
    #[serde(default)]
    pub column_widths: Vec<(Id, i32)>,
    /// Active sort column ID, if any.
    pub sort_column: Option<Id>,
    /// `true` for ascending order, `false` for descending order.
    pub sort_ascending: bool,
    /// Domain IDs of expanded tree branch rows (top-down pre-order).
    #[serde(default)]
    pub expanded_rows: Vec<R>,
    /// Domain IDs of currently selected rows.
    #[serde(default)]
    pub selected_rows: Vec<R>,
    /// Horizontal scroll offset (`GtkScrollable:hadjustment` value).
    #[serde(default)]
    pub hadjustment: f64,
    /// Vertical scroll offset (`GtkScrollable:vadjustment` value).
    #[serde(default)]
    pub vadjustment: f64,
}

impl<Id: ColumnId, R: RowId> Default for TableMemento<Id, R> {
    fn default() -> Self {
        Self {
            column_order: Vec::new(),
            hidden_columns: Vec::new(),
            column_widths: Vec::new(),
            sort_column: None,
            // `true` matches the ascending convention used everywhere else
            // (e.g. an unsorted `ColumnView` reports ascending), so a
            // hand-built memento that sets `sort_column` but leaves the
            // direction unset sorts ascending instead of descending.
            sort_ascending: true,
            expanded_rows: Vec::new(),
            selected_rows: Vec::new(),
            hadjustment: 0.0,
            vadjustment: 0.0,
        }
    }
}

/// Backward-compatible alias for layout-only mementos without domain row IDs.
pub type TableConfig<Id = String> = TableMemento<Id, ()>;

/// Describes what a context menu was invoked on.
///
/// Passed to the callback registered with
/// [`crate::TreeTable::connect_context_menu`]. Both fields are borrowed from
/// state owned by the widget for the duration of the callback only; handlers
/// that need the values later must clone them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenuTarget<'a, T, Id> {
    /// The row item under the pointer (or the focused / selected row when
    /// triggered via keyboard), unwrapped from `gtk::TreeListRow` in
    /// [`crate::spec::TableMode::Tree`].
    ///
    /// `None` when the user clicks on empty space below the last row.
    pub item: Option<&'a T>,
    /// The identifier of the column under the pointer, if resolvable.
    /// `None` when triggered via keyboard or on empty space.
    pub column_id: Option<&'a Id>,
}

/// Menu specification returned by a context-menu callback.
///
/// Rendered by a `gtk::PopoverMenu` anchored at the pointer (or focused row
/// bounds for keyboard triggers). `actions`, when present, is inserted on the
/// `gtk::ColumnView` under the `"ctx"` action prefix while the popover is
/// open, and removed again when it closes.
pub struct ContextMenu {
    /// Declarative GIO menu model rendered by `gtk::PopoverMenu`.
    pub model: gio::MenuModel,
    /// Optional action group inserted under the `"ctx"` prefix.
    pub actions: Option<gio::ActionGroup>,
}

impl ContextMenu {
    /// Creates a context menu from a menu model, with no action group.
    pub fn new(model: gio::MenuModel) -> Self {
        Self {
            model,
            actions: None,
        }
    }

    /// Creates a context menu from a menu model and an action group.
    pub fn with_actions(model: gio::MenuModel, actions: gio::ActionGroup) -> Self {
        Self {
            model,
            actions: Some(actions),
        }
    }
}

impl From<gio::MenuModel> for ContextMenu {
    fn from(model: gio::MenuModel) -> Self {
        Self {
            model,
            actions: None,
        }
    }
}

impl From<gio::Menu> for ContextMenu {
    fn from(model: gio::Menu) -> Self {
        Self {
            model: model.upcast(),
            actions: None,
        }
    }
}

impl<M: glib::object::IsA<gio::MenuModel>, A: glib::object::IsA<gio::ActionGroup>> From<(M, A)>
    for ContextMenu
{
    fn from((model, actions): (M, A)) -> Self {
        Self {
            model: model.upcast(),
            actions: Some(actions.upcast()),
        }
    }
}

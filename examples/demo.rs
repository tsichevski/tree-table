//! Interactive GTK 4 demo application showcasing `gtk4-tree-table`.
//!
//! Run with:
//! ```bash
//! G_DEBUG=fatal-criticals cargo run --example demo
//! ```

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;

use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use gtk4_tree_table::{
    ColumnSpec, ContextMenu, ContextMenuTarget, SelectionMode, TableMemento, TableMode, TableStyle,
    TableWidth, TreeTable, build_column_picker,
};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct DemoItem {
        pub id: Cell<u64>,
        pub name: RefCell<String>,
        pub kind: RefCell<String>,
        pub size: Cell<u64>,
        pub modified: Cell<i64>,
        pub notes: RefCell<String>,
        pub author: RefCell<String>,
        pub priority: RefCell<String>,
        pub status: RefCell<String>,
        pub last_accessed: Cell<i64>,
        pub children: RefCell<Option<gio::ListStore>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DemoItem {
        const NAME: &'static str = "TreeTableDemoItem";
        type Type = super::DemoItem;
    }

    impl ObjectImpl for DemoItem {
        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
            PROPERTIES.get_or_init(|| {
                vec![
                    glib::ParamSpecUInt64::builder("id").build(),
                    glib::ParamSpecString::builder("name").build(),
                    glib::ParamSpecString::builder("kind").build(),
                    glib::ParamSpecUInt64::builder("size").build(),
                    glib::ParamSpecInt64::builder("modified").build(),
                    glib::ParamSpecString::builder("notes").build(),
                    glib::ParamSpecString::builder("author").build(),
                    glib::ParamSpecString::builder("priority").build(),
                    glib::ParamSpecString::builder("status").build(),
                    glib::ParamSpecInt64::builder("last-accessed").build(),
                ]
            })
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            match pspec.name() {
                "id" => self.id.get().to_value(),
                "name" => self.name.borrow().to_value(),
                "kind" => self.kind.borrow().to_value(),
                "size" => self.size.get().to_value(),
                "modified" => self.modified.get().to_value(),
                "notes" => self.notes.borrow().to_value(),
                "author" => self.author.borrow().to_value(),
                "priority" => self.priority.borrow().to_value(),
                "status" => self.status.borrow().to_value(),
                "last-accessed" => self.last_accessed.get().to_value(),
                other => unimplemented!("unknown property: {other}"),
            }
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            match pspec.name() {
                "id" => self.id.set(value.get().expect("id must be u64")),
                "name" => *self.name.borrow_mut() = value.get().expect("name must be String"),
                "kind" => *self.kind.borrow_mut() = value.get().expect("kind must be String"),
                "size" => self.size.set(value.get().expect("size must be u64")),
                "modified" => {
                    self.modified
                        .set(value.get().expect("modified must be i64"));
                }
                "notes" => *self.notes.borrow_mut() = value.get().expect("notes must be String"),
                "author" => *self.author.borrow_mut() = value.get().expect("author must be String"),
                "priority" => {
                    *self.priority.borrow_mut() = value.get().expect("priority must be String");
                }
                "status" => *self.status.borrow_mut() = value.get().expect("status must be String"),
                "last-accessed" => {
                    self.last_accessed
                        .set(value.get().expect("last-accessed must be i64"));
                }
                other => unimplemented!("unknown property: {other}"),
            }
        }
    }
}

glib::wrapper! {
    pub struct DemoItem(ObjectSubclass<imp::DemoItem>);
}

impl DemoItem {
    #[allow(clippy::too_many_arguments)]
    fn new(
        id: u64,
        name: &str,
        kind: &str,
        size: u64,
        modified: i64,
        notes: &str,
        author: &str,
        priority: &str,
        status: &str,
        last_accessed: i64,
        children: Option<gio::ListStore>,
    ) -> Self {
        let obj: Self = glib::Object::builder()
            .property("id", id)
            .property("name", name)
            .property("kind", kind)
            .property("size", size)
            .property("modified", modified)
            .property("notes", notes)
            .property("author", author)
            .property("priority", priority)
            .property("status", status)
            .property("last-accessed", last_accessed)
            .build();
        *obj.imp().children.borrow_mut() = children;
        obj
    }

    fn id(&self) -> u64 {
        self.property("id")
    }

    fn name(&self) -> String {
        self.property("name")
    }

    fn kind(&self) -> String {
        self.property("kind")
    }

    fn size(&self) -> u64 {
        self.property("size")
    }

    fn modified(&self) -> i64 {
        self.property("modified")
    }

    fn notes(&self) -> String {
        self.property("notes")
    }

    fn author(&self) -> String {
        self.property("author")
    }

    fn priority(&self) -> String {
        self.property("priority")
    }

    fn status(&self) -> String {
        self.property("status")
    }

    fn last_accessed(&self) -> i64 {
        self.property("last-accessed")
    }

    fn children(&self) -> Option<gio::ListStore> {
        self.imp().children.borrow().clone()
    }
}

fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * KIB;
    if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

fn format_timestamp(unix_secs: i64) -> String {
    glib::DateTime::from_unix_local(unix_secs)
        .and_then(|dt| dt.format("%Y-%m-%d %H:%M"))
        .map(|s| s.to_string())
        .unwrap_or_else(|_| "—".to_owned())
}

/// Cell label with a *small* `width_chars` (4–6 at the call sites).
/// `width_chars` floors the column width, so large values (14–26) make the
/// sum of column minimums exceed the window and force horizontal scrolling
/// even in `TableWidth::Expand`. Do *not* cap `max_width_chars` to the same
/// value: the label is then allocated only that capped natural width
/// regardless of the column's `initial_width`, so any longer cell text —
/// e.g. a file name in an expanded row, while its parent's short name fits
/// the cap — is ellipsized even in a wide column. Leaving it unset lets
/// the natural width follow the text and the `initial_width` baseline (with
/// `expand` distributing surplus space) keep the table in the pane.
fn make_label(xalign: f32, width_chars: i32) -> gtk::Widget {
    let clamped = width_chars.clamp(4, 8);
    gtk::Label::builder()
        .xalign(xalign)
        .width_chars(clamped)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build()
        .upcast()
}

fn string_sorter(prop: &str) -> gtk::StringSorter {
    let expr = gtk::PropertyExpression::new(DemoItem::static_type(), gtk::Expression::NONE, prop);
    gtk::StringSorter::new(Some(expr))
}

fn numeric_sorter(prop: &str) -> gtk::NumericSorter {
    let expr = gtk::PropertyExpression::new(DemoItem::static_type(), gtk::Expression::NONE, prop);
    gtk::NumericSorter::new(Some(expr))
}

fn set_status_text(status: &gtk::Label, text: &str) {
    status.set_label(text);
    status.set_tooltip_text(Some(text));
}

const SEARCH_HINT: &str =
    "Incremental search: try \"pipeline\" (hidden Notes), \"rs\", or \"alice\"";

fn update_search_summary(search_status: &gtk::Label, table: &TreeTable<DemoItem, String, u64>) {
    let query = table.search_query();
    if query.is_empty() {
        set_status_text(search_status, SEARCH_HINT);
        return;
    }
    let count = table.search_match_count();
    let noun = if count == 1 { "match" } else { "matches" };
    set_status_text(
        search_status,
        &format!(
            "{count} direct {noun} for \"{query}\" — matches highlighted, tree ancestors retained"
        ),
    );
}

/// Initial column widths in pixels, shared by `demo_columns` and
/// `default_memento` so the Reset button restores exactly the layout the
/// table is built with. Visible columns sum to ~960 px, close to the
/// window's `default_width` (980 px), so the table fills the pane on
/// first show; the hidden `notes` column keeps its width for when it
/// is shown again.
const INITIAL_WIDTHS: &[(&str, i32)] = &[
    ("name", 180),
    ("kind", 100),
    ("size", 80),
    ("modified", 150),
    ("notes", 180),
    ("author", 120),
    ("priority", 100),
    ("status", 100),
    ("last_accessed", 130),
];

fn initial_width(id: &str) -> i32 {
    INITIAL_WIDTHS
        .iter()
        .find(|(name, _)| *name == id)
        .map(|(_, width)| *width)
        .unwrap_or(-1)
}

fn demo_columns(status: &gtk::Label) -> Vec<ColumnSpec<DemoItem>> {
    let status_for_author = status.clone();
    vec![
        ColumnSpec::new(
            "name",
            "Name",
            || make_label(0.0, 6),
            |w, item: &DemoItem| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&item.name());
                }
            },
            Some(Box::new(|item: &DemoItem| {
                format!("{} (id={}, kind={})", item.name(), item.id(), item.kind())
            })),
        )
        .initial_width(initial_width("name"))
        .sorter(string_sorter("name"))
        .search_text(|item: &DemoItem| item.name()),
        ColumnSpec::new(
            "kind",
            "Type",
            || make_label(0.0, 4),
            |w, item: &DemoItem| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&item.kind());
                }
            },
            None,
        )
        .initial_width(initial_width("kind"))
        .sorter(string_sorter("kind"))
        .search_text(|item: &DemoItem| item.kind()),
        ColumnSpec::new(
            "size",
            "Size",
            || make_label(1.0, 5),
            |w, item: &DemoItem| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&format_bytes(item.size()));
                }
            },
            None,
        )
        .initial_width(initial_width("size"))
        .sorter(numeric_sorter("size")),
        ColumnSpec::new(
            "modified",
            "Modified",
            || make_label(0.0, 6),
            |w, item: &DemoItem| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&format_timestamp(item.modified()));
                }
            },
            None,
        )
        .initial_width(initial_width("modified"))
        .sorter(numeric_sorter("modified")),
        ColumnSpec::new(
            "notes",
            "Notes",
            || make_label(0.0, 6),
            |w, item: &DemoItem| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&item.notes());
                }
            },
            Some(Box::new(|item: &DemoItem| item.notes())),
        )
        .default_visible(false)
        .initial_width(initial_width("notes"))
        .sorter(string_sorter("notes"))
        .search_text(|item: &DemoItem| item.notes()),
        ColumnSpec::link(
            "author",
            "Author",
            0.0,
            5,
            |item: &DemoItem| item.author(),
            move |item: &DemoItem| {
                set_status_text(
                    &status_for_author,
                    &format!(
                        "Clicked author link: {} (row id={}, item={})",
                        item.author(),
                        item.id(),
                        item.name(),
                    ),
                );
            },
            Some(Box::new(|item: &DemoItem| {
                format!("Open author profile: {}", item.author())
            })),
        )
        .initial_width(initial_width("author"))
        .sorter(string_sorter("author"))
        .search_text(|item: &DemoItem| item.author()),
        ColumnSpec::new(
            "priority",
            "Priority",
            || make_label(0.0, 4),
            |w, item: &DemoItem| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&item.priority());
                }
            },
            None,
        )
        .initial_width(initial_width("priority"))
        .sorter(string_sorter("priority"))
        .search_text(|item: &DemoItem| item.priority()),
        ColumnSpec::new(
            "status",
            "Status",
            || make_label(0.0, 5),
            |w, item: &DemoItem| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&item.status());
                }
            },
            None,
        )
        .initial_width(initial_width("status"))
        .sorter(string_sorter("status"))
        .search_text(|item: &DemoItem| item.status()),
        ColumnSpec::new(
            "last_accessed",
            "Last Accessed",
            || make_label(0.0, 6),
            |w, item: &DemoItem| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&format_timestamp(item.last_accessed()));
                }
            },
            None,
        )
        .initial_width(initial_width("last_accessed"))
        .expand(true)
        .sorter(numeric_sorter("last-accessed")),
    ]
}

fn build_demo_store() -> gio::ListStore {
    let root = gio::ListStore::new::<DemoItem>();

    let src_children = gio::ListStore::new::<DemoItem>();
    src_children.append(&DemoItem::new(
        101,
        "lib.rs",
        "Rust Source",
        3_240,
        1_736_100_000,
        "Public crate exports & docs",
        "Alice",
        "High",
        "Active",
        1_736_150_000,
        None,
    ));
    src_children.append(&DemoItem::new(
        102,
        "model.rs",
        "Rust Source",
        5_610,
        1_736_110_000,
        "Flat & Tree ListModel pipeline",
        "Bob",
        "High",
        "Review",
        1_736_155_000,
        None,
    ));
    src_children.append(&DemoItem::new(
        103,
        "pin.rs",
        "Rust Source",
        4_120,
        1_736_120_000,
        "Slot-0 column pin enforcement",
        "Carol",
        "Medium",
        "Done",
        1_736_160_000,
        None,
    ));
    src_children.append(&DemoItem::new(
        104,
        "picker.rs",
        "Rust Source",
        4_890,
        1_736_130_000,
        "Column visibility & ordering popover",
        "Alice",
        "Low",
        "Active",
        1_736_165_000,
        None,
    ));
    src_children.append(&DemoItem::new(
        105,
        "widget.rs",
        "Rust Source",
        12_450,
        1_736_140_000,
        "TreeTable controller, mementos & CSS",
        "Dave",
        "High",
        "Active",
        1_736_170_000,
        None,
    ));

    let docs_children = gio::ListStore::new::<DemoItem>();
    docs_children.append(&DemoItem::new(
        201,
        "tree-table-manual.rst",
        "reStructuredText",
        14_200,
        1_736_090_000,
        "User guide & integration recipes",
        "Eve",
        "Medium",
        "Done",
        1_736_145_000,
        None,
    ));
    docs_children.append(&DemoItem::new(
        202,
        "README.md",
        "Markdown",
        6_180,
        1_736_095_000,
        "Quick start & GTK 4 notes",
        "Bob",
        "Low",
        "Done",
        1_736_148_000,
        None,
    ));

    root.append(&DemoItem::new(
        1,
        "src",
        "Folder",
        30_310,
        1_736_140_000,
        "Library implementation modules",
        "Alice",
        "High",
        "Active",
        1_736_170_000,
        Some(src_children),
    ));
    root.append(&DemoItem::new(
        2,
        "docs",
        "Folder",
        20_380,
        1_736_095_000,
        "Reference manuals & README",
        "Eve",
        "Medium",
        "Done",
        1_736_148_000,
        Some(docs_children),
    ));
    root.append(&DemoItem::new(
        3,
        "Cargo.toml",
        "TOML Manifest",
        1_120,
        1_736_080_000,
        "Dependencies (gtk4 v4_12, serde)",
        "Dave",
        "High",
        "Done",
        1_736_135_000,
        None,
    ));
    root.append(&DemoItem::new(
        4,
        "CHANGELOG.md",
        "Markdown",
        2_840,
        1_736_070_000,
        "Release notes",
        "Carol",
        "Low",
        "Draft",
        1_736_125_000,
        None,
    ));

    root
}

/// Collects every node from `root` and all nested `children` stores in pre-order
/// so `TableMode::Flat` displays the entire tree dataset.
fn flatten_store(root: &gio::ListStore) -> gio::ListStore {
    fn visit(source: &gio::ListStore, out: &gio::ListStore) {
        for pos in 0..gio::prelude::ListModelExt::n_items(source) {
            let Some(obj) = gio::prelude::ListModelExt::item(source, pos) else {
                continue;
            };
            let Some(item) = obj.downcast_ref::<DemoItem>() else {
                continue;
            };
            out.append(item);
            if let Some(children) = item.children() {
                visit(&children, out);
            }
        }
    }

    let flat = gio::ListStore::new::<DemoItem>();
    visit(root, &flat);
    flat
}

/// Baseline layout applied when clicking the `Reset` button.
fn default_memento() -> TableMemento<String, u64> {
    TableMemento {
        column_order: vec![
            "name".to_owned(),
            "kind".to_owned(),
            "size".to_owned(),
            "modified".to_owned(),
            "notes".to_owned(),
            "author".to_owned(),
            "priority".to_owned(),
            "status".to_owned(),
            "last_accessed".to_owned(),
        ],
        hidden_columns: vec!["notes".to_owned()],
        column_widths: INITIAL_WIDTHS
            .iter()
            .map(|(id, width)| ((*id).to_owned(), *width))
            .collect(),
        sort_column: None,
        sort_ascending: true,
        expanded_rows: Vec::new(),
        selected_rows: Vec::new(),
        hadjustment: 0.0,
        vadjustment: 0.0,
    }
}

/// Applies a [`TableWidth`] policy. `TreeTable::set_table_width` only
/// configures the `gtk::ColumnView` and its columns; the demo owns its
/// `gtk::ScrolledWindow`, so the viewport sizing lives here.
///
/// `width_request` alone only sets a *minimum*: a `ScrolledWindow` still
/// grows to the `ColumnView`'s natural width. `max_content_width` is what
/// actually caps the viewport, letting the wider `ColumnView` scroll
/// horizontally inside the fixed box.
fn apply_width_policy(
    table: &TreeTable<DemoItem, String, u64>,
    scroller: &gtk::ScrolledWindow,
    width: TableWidth,
) {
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
            // Set max before min: GTK requires min <= max (or -1), so
            // raising the width from a smaller Fixed value would assert
            // if min were set while the old, smaller max was still in place.
            scroller.set_max_content_width(px);
            scroller.set_min_content_width(px);
            scroller.set_width_request(px);
        }
    }
}

fn build_demo_table(
    is_tree: bool,
    selection_mode: SelectionMode,
    style: &TableStyle,
    width: TableWidth,
    status: &gtk::Label,
) -> TreeTable<DemoItem, String, u64> {
    let tree_root = build_demo_store();
    let (store, mode) = if is_tree {
        (
            tree_root,
            TableMode::Tree {
                children: Box::new(|item: &DemoItem| item.children().map(|s| s.upcast())),
            },
        )
    } else {
        (flatten_store(&tree_root), TableMode::Flat)
    };

    let table = TreeTable::with_row_id(
        store,
        mode,
        selection_mode,
        demo_columns(status),
        |item: &DemoItem| item.id(),
    );
    table.set_style(style);
    table.set_table_width(width);
    table
}

fn build_ui(app: &gtk::Application) {
    let saved_memento: Rc<RefCell<Option<TableMemento<String, u64>>>> = Rc::new(RefCell::new(None));
    let current_style: Rc<RefCell<TableStyle>> = Rc::new(RefCell::new(TableStyle::default()));
    let current_width: Rc<Cell<TableWidth>> = Rc::new(Cell::new(TableWidth::Expand));

    let status = gtk::Label::builder()
        .label("Ready — double-click any row (or press Enter) or click an Author link")
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .margin_start(8)
        .margin_end(8)
        .margin_top(4)
        .margin_bottom(6)
        .build();

    let search_entry = gtk::SearchEntry::builder()
        .placeholder_text("Incremental search (try: pipeline, rs, alice)")
        .search_delay(0)
        .hexpand(true)
        .build();
    search_entry.set_tooltip_text(Some(concat!(
        "Live case-insensitive substring search across Name, Type, hidden Notes, Author, ",
        "Priority, and Status. Matching text is highlighted; tree mode keeps and ",
        "auto-expands ancestors.",
    )));
    let search_status = gtk::Label::builder()
        .label(SEARCH_HINT)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(58)
        .build();
    let clear_search_btn = gtk::Button::with_label("Clear Search");

    let active_table = Rc::new(RefCell::new(build_demo_table(
        true,
        SelectionMode::Single,
        &current_style.borrow(),
        current_width.get(),
        &status,
    )));

    let scroller = gtk::ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .child(active_table.borrow().widget())
        .build();
    // Configure the viewport for the initial policy (Expand by default).
    apply_width_policy(&active_table.borrow(), &scroller, current_width.get());

    let mode_switch = gtk::Switch::builder()
        .active(true)
        .valign(gtk::Align::Center)
        .build();
    let mode_label = gtk::Label::new(Some("Tree Mode"));

    let multi_switch = gtk::Switch::builder()
        .active(false)
        .valign(gtk::Align::Center)
        .build();
    let multi_label = gtk::Label::new(Some("Multi-Select"));

    let columns_btn = gtk::MenuButton::builder()
        .label("Columns")
        .popover(&build_column_picker(&active_table.borrow()))
        .build();

    let save_btn = gtk::Button::with_label("Save Memento");
    let restore_btn = gtk::Button::with_label("Restore Memento");
    let reset_btn = gtk::Button::with_label("Reset");

    let font_spin = gtk::SpinButton::with_range(0.0, 28.0, 0.5);
    font_spin.set_digits(1);
    font_spin.set_value(0.0);
    font_spin.set_tooltip_text(Some("Font size in pt (0 = theme default)"));

    let row_h_spin = gtk::SpinButton::with_range(0.0, 72.0, 2.0);
    row_h_spin.set_value(0.0);
    row_h_spin.set_tooltip_text(Some("Minimum row height in px (0 = theme default)"));

    let pad_y_spin = gtk::SpinButton::with_range(-1.0, 20.0, 1.0);
    pad_y_spin.set_value(-1.0);
    pad_y_spin.set_tooltip_text(Some("Cell vertical padding in px (-1 = theme default)"));

    let fixed_width_check = gtk::CheckButton::with_label("Fixed Width (px):");
    fixed_width_check.set_active(false);

    let width_spin = gtk::SpinButton::with_range(240.0, 2400.0, 20.0);
    width_spin.set_value(560.0);
    width_spin.set_sensitive(false);
    width_spin.set_tooltip_text(Some("Fixed table width in pixels when checked"));

    let wire_table_signals = {
        let status = status.clone();
        move |table: &TreeTable<DemoItem, String, u64>, sel_mode: SelectionMode, is_tree: bool| {
            let table_for_sel = table.clone();
            let status_for_sel = status.clone();
            table.selection().connect_selection_changed(move |_, _, _| {
                let ids = table_for_sel.selected_row_ids();
                let text = match sel_mode {
                    SelectionMode::Single => match table_for_sel.selected_item() {
                        Some(item) => format!("Selected (Single): {} (id={ids:?})", item.name()),
                        None => "Selected (Single): none".to_owned(),
                    },
                    SelectionMode::Multi => {
                        let names: Vec<String> = table_for_sel
                            .selected_items()
                            .into_iter()
                            .map(|item| item.name())
                            .collect();
                        if names.is_empty() {
                            "Selected (Multi): none".to_owned()
                        } else {
                            format!(
                                "Selected (Multi, {}): {} (ids={ids:?})",
                                names.len(),
                                names.join(", ")
                            )
                        }
                    }
                };
                set_status_text(&status_for_sel, &text);
            });

            let status_for_ctx = status.clone();
            // The handler must outlive this call, so capture an owned
            // handle (TreeTable is an Rc-backed handle) rather than `table`.
            let table_for_ctx = table.clone();
            table.connect_context_menu(move |target: ContextMenuTarget<'_, DemoItem, String>| {
                let Some(item) = target.item else {
                    let menu = gio::Menu::new();
                    menu.append(Some("No row under pointer"), None::<&str>);
                    return Some(ContextMenu::new(menu.upcast()));
                };
                let name = item.name();
                let id = item.id();
                let column = target.column_id.cloned().unwrap_or_else(|| "?".to_owned());
                let actions = gio::SimpleActionGroup::new();
                // Expand/Collapse only applies to branches in tree mode;
                // flat-mode rows retain children() but cannot be expanded.
                let is_branch = is_tree && item.children().is_some();
                let expanded = is_branch && table_for_ctx.is_row_id_expanded(&id);
                let toggle_expand =
                    gio::SimpleAction::new("toggle_expand", None::<&glib::VariantTy>);
                toggle_expand.set_enabled(is_branch);
                {
                    let table_for_toggle = table_for_ctx.clone();
                    toggle_expand.connect_activate(move |_, _| {
                        table_for_toggle.toggle_row_id_expanded(&id);
                    });
                }
                actions.add_action(&toggle_expand);
                let inspect = gio::SimpleAction::new("inspect", None::<&glib::VariantTy>);
                {
                    let status = status_for_ctx.clone();
                    let name = name.clone();
                    inspect.connect_activate(move |_, _| {
                        set_status_text(&status, &format!("Context action Inspect Item: {name}"));
                    });
                }
                actions.add_action(&inspect);
                let copy_name = gio::SimpleAction::new("copy-name", None::<&glib::VariantTy>);
                {
                    let status = status_for_ctx.clone();
                    let name = name.clone();
                    copy_name.connect_activate(move |_, _| {
                        set_status_text(&status, &format!("Context action Copy Name: {name}"));
                    });
                }
                actions.add_action(&copy_name);
                let menu = gio::Menu::new();
                menu.append_item(&gio::MenuItem::new(
                    Some(&format!("Inspect Item: {name} (id={id}, column={column})")),
                    Some("ctx.inspect"),
                ));
                menu.append_item(&gio::MenuItem::new(
                    Some(&format!("Copy Name: {name}")),
                    Some("ctx.copy-name"),
                ));
                menu.append_item(&gio::MenuItem::new(
                    Some(if expanded {
                        "Collapse Branch"
                    } else {
                        "Expand Branch"
                    }),
                    Some("ctx.toggle_expand"),
                ));
                Some(ContextMenu::with_actions(menu.upcast(), actions.upcast()))
            });

            let status_for_act = status.clone();
            table.connect_row_activated(move |item: &DemoItem| {
                set_status_text(
                    &status_for_act,
                    &format!(
                        "Activated row (double-click / Enter): {} (id={}, kind={})",
                        item.name(),
                        item.id(),
                        item.kind(),
                    ),
                );
            });
        }
    };

    wire_table_signals(&active_table.borrow(), SelectionMode::Single, true);

    let apply_search = {
        let active_table = Rc::clone(&active_table);
        let search_entry = search_entry.clone();
        let search_status = search_status.clone();
        Rc::new(move || {
            let query = search_entry.text();
            let table = active_table.borrow();
            table.set_search(&query);
            update_search_summary(&search_status, &table);
        })
    };

    {
        let apply_search = Rc::clone(&apply_search);
        search_entry.connect_search_changed(move |_| apply_search());
    }

    {
        let search_entry = search_entry.clone();
        let apply_search = Rc::clone(&apply_search);
        clear_search_btn.connect_clicked(move |_| {
            search_entry.set_text("");
            apply_search();
        });
    }

    let rebuild_table = {
        let active_table = Rc::clone(&active_table);
        let current_style = Rc::clone(&current_style);
        let current_width = Rc::clone(&current_width);
        let scroller = scroller.clone();
        let columns_btn = columns_btn.clone();
        let mode_switch = mode_switch.clone();
        let multi_switch = multi_switch.clone();
        let status = status.clone();
        let wire_table_signals = wire_table_signals.clone();
        let search_entry = search_entry.clone();
        let search_status = search_status.clone();
        move || {
            let memento = active_table.borrow().snapshot_memento();
            let is_tree = mode_switch.is_active();
            let sel_mode = if multi_switch.is_active() {
                SelectionMode::Multi
            } else {
                SelectionMode::Single
            };

            let new_table = build_demo_table(
                is_tree,
                sel_mode,
                &current_style.borrow(),
                current_width.get(),
                &status,
            );
            new_table.apply_memento(&memento);
            // Search is transient view state rather than part of TableMemento,
            // so re-apply the current entry text to the rebuilt table.
            new_table.set_search(&search_entry.text());
            update_search_summary(&search_status, &new_table);
            apply_width_policy(&new_table, &scroller, current_width.get());
            wire_table_signals(&new_table, sel_mode, is_tree);

            columns_btn.set_popover(Some(&build_column_picker(&new_table)));
            scroller.set_child(Some(new_table.widget()));
            *active_table.borrow_mut() = new_table;

            set_status_text(
                &status,
                &format!(
                    "Mode: {} | Selection: {:?} | Pinned column 0: {}",
                    if is_tree { "Tree" } else { "Flat" },
                    sel_mode,
                    active_table.borrow().has_pinned_column()
                ),
            );
        }
    };

    {
        let rebuild = rebuild_table.clone();
        mode_switch.connect_state_set(move |_, _| {
            rebuild();
            glib::Propagation::Proceed
        });
    }

    {
        let rebuild = rebuild_table.clone();
        multi_switch.connect_state_set(move |_, _| {
            rebuild();
            glib::Propagation::Proceed
        });
    }

    {
        let active_table = Rc::clone(&active_table);
        let saved_memento = Rc::clone(&saved_memento);
        let status = status.clone();
        save_btn.connect_clicked(move |_| {
            let memento = active_table.borrow().snapshot_memento();
            set_status_text(
                &status,
                &format!(
                    "Saved memento: order={:?}, hidden={:?}, widths={:?}, sort={:?} ({}), expanded={:?}, selected={:?}, scroll=({:.0}, {:.0})",
                    memento.column_order,
                    memento.hidden_columns,
                    memento.column_widths,
                    memento.sort_column,
                    if memento.sort_ascending { "asc" } else { "desc" },
                    memento.expanded_rows,
                    memento.selected_rows,
                    memento.hadjustment,
                    memento.vadjustment,
                ),
            );
            *saved_memento.borrow_mut() = Some(memento);
        });
    }

    {
        let active_table = Rc::clone(&active_table);
        let saved_memento = Rc::clone(&saved_memento);
        let status = status.clone();
        restore_btn.connect_clicked(move |_| {
            let table = active_table.borrow();
            if let Some(memento) = saved_memento.borrow().as_ref() {
                table.apply_memento(memento);
                set_status_text(
                    &status,
                    &format!(
                        "Restored memento (widths={:?}, expanded={:?}, selected={:?}, scroll=({:.0}, {:.0}))",
                        memento.column_widths,
                        memento.expanded_rows,
                        memento.selected_rows,
                        memento.hadjustment,
                        memento.vadjustment,
                    ),
                );
            } else {
                // Deliberately moves and hides `"name"` to verify pin enforcement in Tree mode,
                // resizes `"name"` to 220px, expands `"src"` (`id=1`), and selects `[101, 3]`.
                let tampered = TableMemento {
                    column_order: vec![
                        "size".to_owned(),
                        "modified".to_owned(),
                        "notes".to_owned(),
                        "name".to_owned(),
                    ],
                    hidden_columns: vec!["name".to_owned()],
                    column_widths: vec![("name".to_owned(), 220)],
                    sort_column: Some("modified".to_owned()),
                    sort_ascending: false,
                    expanded_rows: vec![1],
                    selected_rows: vec![101, 3],
                    hadjustment: 0.0,
                    vadjustment: 40.0,
                };
                table.apply_memento(&tampered);
                set_status_text(
                    &status,
                    "Applied tampered memento (widths=[name:220], expanded=[1], selected=[101, 3])",
                );
            }
        });
    }

    {
        let active_table = Rc::clone(&active_table);
        let status = status.clone();
        reset_btn.connect_clicked(move |_| {
            active_table.borrow().apply_memento(&default_memento());
            set_status_text(
                &status,
                "Reset table layout, column widths, sort, expansion & selection to defaults",
            );
        });
    }

    let apply_style_from_controls = {
        let active_table = Rc::clone(&active_table);
        let current_style = Rc::clone(&current_style);
        let font_spin = font_spin.clone();
        let row_h_spin = row_h_spin.clone();
        let pad_y_spin = pad_y_spin.clone();
        move || {
            let pt = font_spin.value();
            let row_h = row_h_spin.value() as i32;
            let pad_y = pad_y_spin.value() as i32;

            let style = TableStyle {
                font_size_pt: (pt > 0.0).then_some(pt),
                row_min_height: (row_h > 0).then_some(row_h),
                cell_vertical_padding: (pad_y >= 0).then_some(pad_y),
            };
            active_table.borrow().set_style(&style);
            *current_style.borrow_mut() = style;
        }
    };

    {
        let apply_style = apply_style_from_controls.clone();
        font_spin.connect_value_changed(move |_| apply_style());
    }
    {
        let apply_style = apply_style_from_controls.clone();
        row_h_spin.connect_value_changed(move |_| apply_style());
    }
    {
        let apply_style = apply_style_from_controls.clone();
        pad_y_spin.connect_value_changed(move |_| apply_style());
    }

    let apply_width_from_controls = {
        let active_table = Rc::clone(&active_table);
        let current_width = Rc::clone(&current_width);
        let scroller = scroller.clone();
        let fixed_width_check = fixed_width_check.clone();
        let width_spin = width_spin.clone();
        let status = status.clone();
        move || {
            let is_fixed = fixed_width_check.is_active();
            width_spin.set_sensitive(is_fixed);
            let policy = if is_fixed {
                TableWidth::Fixed(width_spin.value() as i32)
            } else {
                TableWidth::Expand
            };
            current_width.set(policy);
            apply_width_policy(&active_table.borrow(), &scroller, policy);
            set_status_text(&status, &format!("Table width policy: {policy:?}"));
        }
    };

    {
        let apply_w = apply_width_from_controls.clone();
        fixed_width_check.connect_toggled(move |_| apply_w());
    }
    {
        let apply_w = apply_width_from_controls.clone();
        width_spin.connect_value_changed(move |_| apply_w());
    }

    let search_bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .margin_start(8)
        .margin_end(8)
        .margin_top(2)
        .margin_bottom(2)
        .build();
    search_bar.append(&gtk::Label::new(Some("Search:")));
    search_bar.append(&search_entry);
    search_bar.append(&clear_search_btn);
    search_bar.append(&search_status);

    let primary_bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .margin_start(8)
        .margin_end(8)
        .margin_top(6)
        .margin_bottom(2)
        .build();

    primary_bar.append(&mode_label);
    primary_bar.append(&mode_switch);
    primary_bar.append(&multi_label);
    primary_bar.append(&multi_switch);
    primary_bar.append(&columns_btn);
    primary_bar.append(&save_btn);
    primary_bar.append(&restore_btn);
    primary_bar.append(&reset_btn);

    let style_bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .margin_start(8)
        .margin_end(8)
        .margin_top(2)
        .margin_bottom(6)
        .build();

    style_bar.append(&gtk::Label::new(Some("Font (pt):")));
    style_bar.append(&font_spin);
    style_bar.append(&gtk::Label::new(Some("Row Height (px):")));
    style_bar.append(&row_h_spin);
    style_bar.append(&gtk::Label::new(Some("Cell Pad Y (px):")));
    style_bar.append(&pad_y_spin);
    style_bar.append(&fixed_width_check);
    style_bar.append(&width_spin);

    let root_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    root_box.append(&primary_bar);
    root_box.append(&search_bar);
    root_box.append(&style_bar);
    root_box.append(&scroller);
    root_box.append(&status);

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("gtk4-tree-table — GTK 4 Demo")
        .default_width(980)
        .default_height(560)
        .child(&root_box)
        .build();

    window.present();
}

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.example.TreeTableDemo")
        .build();

    app.connect_activate(build_ui);
    app.run()
}

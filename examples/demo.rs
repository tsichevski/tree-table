//! Interactive GTK 4 demo application showcasing `gtk4-tree-table`.
//!
//! The demo exercises all four table modes (eager `Tree`/`Flat` and lazy
//! `LazyTree`/`LazyFlat`), live incremental search with highlighting,
//! domain row-ID selection and branch expansion, memento save/restore,
//! per-instance styling, width policies, context menus, and a status bar
//! showing the live `DemoItem` count plus table build time.
//!
//! Run with:
//! ```bash
//! G_DEBUG=fatal-criticals cargo run --example demo
//! ```

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use gtk4_tree_table::{
    ColumnSpec, ContextMenu, ContextMenuTarget, SelectionMode, TableMemento, TableMode, TableStyle,
    TableWidth, TreeTable, build_column_picker,
};

/// Number of live `DemoItem` GObjects across the whole process. Incremented in
/// `constructed` and decremented in `dispose` so the status bar can show lazy
/// tree collapse / virtual paging dropping materialized items in real time.
static LIVE_DEMO_ITEMS: AtomicUsize = AtomicUsize::new(0);

/// GObject subclass storage for the demo's row item type.
mod imp {
    use super::*;

    /// Interior-mutable fields backing a [`super::DemoItem`].
    #[derive(Default)]
    pub struct DemoItem {
        /// Stable domain row ID used by selection and expansion APIs.
        pub id: Cell<u64>,
        /// Display name shown in the Name column.
        pub name: RefCell<String>,
        /// Row type/category shown in the Type column.
        pub kind: RefCell<String>,
        /// Byte size rendered in the Size column.
        pub size: Cell<u64>,
        /// Last-modified Unix timestamp in seconds.
        pub modified: Cell<i64>,
        /// Longer notes text, hidden by default but searchable.
        pub notes: RefCell<String>,
        /// Author name shown as a link column.
        pub author: RefCell<String>,
        /// Priority label (`High`, `Medium`, `Low`).
        pub priority: RefCell<String>,
        /// Workflow status label (`Active`, `Review`, `Done`, ...).
        pub status: RefCell<String>,
        /// Last-accessed Unix timestamp in seconds.
        pub last_accessed: Cell<i64>,
        /// Eager child rows for `TableMode::Tree`; `None` for leaves and lazy
        /// rows whose children are supplied by load callbacks.
        pub children: RefCell<Option<gio::ListStore>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DemoItem {
        const NAME: &'static str = "TreeTableDemoItem";
        type Type = super::DemoItem;
    }

    impl ObjectImpl for DemoItem {
        fn constructed(&self) {
            self.parent_constructed();
            LIVE_DEMO_ITEMS.fetch_add(1, Ordering::Relaxed);
        }

        fn dispose(&self) {
            LIVE_DEMO_ITEMS.fetch_sub(1, Ordering::Relaxed);
        }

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
    /// Row item displayed by the demo table.
    ///
    /// Exposes every displayed column as a GObject property so column sorters
    /// can use `gtk::PropertyExpression`, and can optionally carry an eager
    /// child `gio::ListStore` for `TableMode::Tree`.
    pub struct DemoItem(ObjectSubclass<imp::DemoItem>);
}

impl DemoItem {
    /// Builds a row item with all displayed fields and optional eager children.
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

    /// Returns the stable domain row ID.
    fn id(&self) -> u64 {
        self.property("id")
    }

    /// Returns the display name.
    fn name(&self) -> String {
        self.property("name")
    }

    /// Returns the row type/category.
    fn kind(&self) -> String {
        self.property("kind")
    }

    /// Returns the row size in bytes.
    fn size(&self) -> u64 {
        self.property("size")
    }

    /// Returns the last-modified Unix timestamp in seconds.
    fn modified(&self) -> i64 {
        self.property("modified")
    }

    /// Returns the longer notes text.
    fn notes(&self) -> String {
        self.property("notes")
    }

    /// Returns the author name.
    fn author(&self) -> String {
        self.property("author")
    }

    /// Returns the priority label.
    fn priority(&self) -> String {
        self.property("priority")
    }

    /// Returns the workflow status label.
    fn status(&self) -> String {
        self.property("status")
    }

    /// Returns the last-accessed Unix timestamp in seconds.
    fn last_accessed(&self) -> i64 {
        self.property("last-accessed")
    }

    /// Returns the eager child store, if this row is a branch in eager tree mode.
    fn children(&self) -> Option<gio::ListStore> {
        self.imp().children.borrow().clone()
    }
}

/// Formats a byte count as `B`, `KiB`, or `MiB` (one decimal for binary units).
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

/// Formats a Unix timestamp as local `YYYY-MM-DD HH:MM`, or an em dash when
/// the timestamp cannot be converted.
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

/// Creates an ascending string sorter over the `DemoItem` property `prop`.
fn string_sorter(prop: &str) -> gtk::StringSorter {
    let expr = gtk::PropertyExpression::new(DemoItem::static_type(), gtk::Expression::NONE, prop);
    gtk::StringSorter::new(Some(expr))
}

/// Creates an ascending numeric sorter over the `DemoItem` property `prop`.
fn numeric_sorter(prop: &str) -> gtk::NumericSorter {
    let expr = gtk::PropertyExpression::new(DemoItem::static_type(), gtk::Expression::NONE, prop);
    gtk::NumericSorter::new(Some(expr))
}

/// Sets a status label's text and mirrors it into its tooltip so truncated
/// messages remain readable on hover.
fn set_status_text(status: &gtk::Label, text: &str) {
    status.set_label(text);
    status.set_tooltip_text(Some(text));
}

/// Placeholder summary shown in the search bar while no query is active.
const SEARCH_HINT: &str =
    "Incremental search: try \"pipeline\" (hidden Notes), \"rs\", or \"alice\"";

/// Updates the search summary label with the active query and direct match
/// count, or restores [`SEARCH_HINT`] when search is cleared.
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

/// Looks up the initial pixel width for column `id`, or `-1` (auto-size)
/// when the column has no baseline.
fn initial_width(id: &str) -> i32 {
    INITIAL_WIDTHS
        .iter()
        .find(|(name, _)| *name == id)
        .map(|(_, width)| *width)
        .unwrap_or(-1)
}

/// Builds the demo's column specifications with sorters, tooltips, search
/// extractors, initial widths, and the author link that reports clicks to
/// `status`.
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

/// Builds the small eager sample tree (`src`/`docs` folders and files) used by
/// `TableMode::Tree` and `TableMode::Flat`.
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
    /// Depth-first helper appending every item under `source` to `out`.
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

// --- Lazy procedural dataset ----------------------------------------------

/// Number of virtual rows reported by the demo's `LazyFlat` table.
const LAZY_FLAT_TOTAL_ITEMS: u32 = 50_000;
/// Rows fetched per page by the demo's `LazyFlat` loader.
const LAZY_FLAT_CHUNK_SIZE: u32 = 128;
/// Maximum number of `LazyFlat` pages retained in the LRU cache.
const LAZY_FLAT_MAX_CACHED_CHUNKS: usize = 6;

/// Number of top-level regions in the `LazyTree` dataset.
const LAZY_REGION_COUNT: u64 = 20;
/// Projects loaded under each lazy region.
const LAZY_PROJECTS_PER_REGION: u64 = 25;
/// Modules loaded under each lazy project.
const LAZY_MODULES_PER_PROJECT: u64 = 20;
/// Files loaded under each lazy module.
const LAZY_FILES_PER_MODULE: u64 = 5;

/// Base domain ID for project rows (`1_000..1_500`).
///
/// Deterministic ID bases keep every lazy-tree depth in a disjoint range so
/// ids are stable across reloads and can be decoded back into path indices:
/// regions `1..=20`, projects `1_000..1_500`, modules `100_000..110_000`,
/// files `1_000_000..1_050_000`.
const PROJECT_ID_BASE: u64 = 1_000;
/// Base domain ID for module rows (`100_000..110_000`).
const MODULE_ID_BASE: u64 = 100_000;
/// Base domain ID for file rows (`1_000_000..1_050_000`).
const FILE_ID_BASE: u64 = 1_000_000;
/// Base domain ID for procedurally generated `LazyFlat` rows
/// (`10_000_000 + row_index`).
const LAZY_FLAT_ID_BASE: u64 = 10_000_000;

/// Depth level of a procedurally generated `LazyTree` row.
#[derive(Clone, Copy)]
enum LazyTreeLevel {
    /// Top-level region with child projects.
    Region,
    /// Project under a region with child modules.
    Project,
    /// Module under a project with child files.
    Module,
    /// Leaf file under a module.
    File,
}

/// Creates a procedurally generated row with deterministic field values
/// derived from `id`.
fn make_procedural_item(id: u64, name: &str, kind: &str) -> DemoItem {
    const AUTHORS: [&str; 5] = ["Alice", "Bob", "Carol", "Dave", "Eve"];
    const PRIORITIES: [&str; 3] = ["High", "Medium", "Low"];
    const STATUSES: [&str; 3] = ["Active", "Review", "Done"];

    let idx = id as usize;
    let size = 512 + (id % 4_096) * 17;
    let modified = 1_736_000_000 + (id as i64 % 1_000_000) * 60;
    DemoItem::new(
        id,
        name,
        kind,
        size,
        modified,
        &format!("Generated {kind} row {id}"),
        AUTHORS[idx % AUTHORS.len()],
        PRIORITIES[idx % PRIORITIES.len()],
        STATUSES[idx % STATUSES.len()],
        modified,
        None,
    )
}

/// Creates the lazy-tree region row for `region` (zero-based index).
fn lazy_region_item(region: u64) -> DemoItem {
    make_procedural_item(region + 1, &format!("Region {:02}", region + 1), "Region")
}

/// Creates the lazy-tree project row at `(region, project)` (zero-based).
fn lazy_project_item(region: u64, project: u64) -> DemoItem {
    let id = PROJECT_ID_BASE + region * LAZY_PROJECTS_PER_REGION + project;
    make_procedural_item(
        id,
        &format!("Project {:02}-{:02}", region + 1, project + 1),
        "Project",
    )
}

/// Creates the lazy-tree module row at `(region, project, module)` (zero-based).
fn lazy_module_item(region: u64, project: u64, module: u64) -> DemoItem {
    let id = MODULE_ID_BASE
        + (region * LAZY_PROJECTS_PER_REGION + project) * LAZY_MODULES_PER_PROJECT
        + module;
    make_procedural_item(
        id,
        &format!(
            "Module {:02}-{:02}-{:02}",
            region + 1,
            project + 1,
            module + 1
        ),
        "Module",
    )
}

/// Creates the lazy-tree file leaf at `(region, project, module, file)`
/// (zero-based).
fn lazy_file_item(region: u64, project: u64, module: u64, file: u64) -> DemoItem {
    let module_idx =
        (region * LAZY_PROJECTS_PER_REGION + project) * LAZY_MODULES_PER_PROJECT + module;
    let id = FILE_ID_BASE + module_idx * LAZY_FILES_PER_MODULE + file;
    make_procedural_item(
        id,
        &format!(
            "File {:02}-{:02}-{:02}-{:02}.dat",
            region + 1,
            project + 1,
            module + 1,
            file + 1
        ),
        "File",
    )
}

/// Maps a row's `kind` to its lazy-tree depth, or `None` for eager rows.
fn lazy_tree_level(item: &DemoItem) -> Option<LazyTreeLevel> {
    match item.kind().as_str() {
        "Region" => Some(LazyTreeLevel::Region),
        "Project" => Some(LazyTreeLevel::Project),
        "Module" => Some(LazyTreeLevel::Module),
        "File" => Some(LazyTreeLevel::File),
        _ => None,
    }
}

/// `has_children` predicate for `LazyTree`: regions, projects, and modules are
/// expandable; files are leaves.
fn lazy_tree_has_children(item: &DemoItem) -> bool {
    matches!(
        lazy_tree_level(item),
        Some(LazyTreeLevel::Region | LazyTreeLevel::Project | LazyTreeLevel::Module)
    )
}

/// Decodes a module row's domain ID back into `(region, project, module)`
/// indices, returning `None` for ids outside the dataset.
fn lazy_tree_path_from_module(item: &DemoItem) -> Option<(u64, u64, u64)> {
    let idx = item.id().checked_sub(MODULE_ID_BASE)?;
    let project_idx = idx / LAZY_MODULES_PER_PROJECT;
    let module = idx % LAZY_MODULES_PER_PROJECT;
    let region = project_idx / LAZY_PROJECTS_PER_REGION;
    let project = project_idx % LAZY_PROJECTS_PER_REGION;
    (region < LAZY_REGION_COUNT && project < LAZY_PROJECTS_PER_REGION)
        .then_some((region, project, module))
}

/// Materializes the immediate children of a lazy-tree row when it is expanded:
/// regions yield projects, projects yield modules, modules yield files, and
/// files yield `None`.
fn load_lazy_tree_children(item: &DemoItem) -> Option<gio::ListStore> {
    let store = gio::ListStore::new::<DemoItem>();
    match lazy_tree_level(item)? {
        LazyTreeLevel::Region => {
            let region = item.id().checked_sub(1)?;
            if region >= LAZY_REGION_COUNT {
                return None;
            }
            for project in 0..LAZY_PROJECTS_PER_REGION {
                store.append(&lazy_project_item(region, project));
            }
        }
        LazyTreeLevel::Project => {
            let idx = item.id().checked_sub(PROJECT_ID_BASE)?;
            let region = idx / LAZY_PROJECTS_PER_REGION;
            let project = idx % LAZY_PROJECTS_PER_REGION;
            if region >= LAZY_REGION_COUNT {
                return None;
            }
            for module in 0..LAZY_MODULES_PER_PROJECT {
                store.append(&lazy_module_item(region, project, module));
            }
        }
        LazyTreeLevel::Module => {
            let (region, project, module) = lazy_tree_path_from_module(item)?;
            for file in 0..LAZY_FILES_PER_MODULE {
                store.append(&lazy_file_item(region, project, module, file));
            }
        }
        LazyTreeLevel::File => return None,
    }
    Some(store)
}

/// Builds the root store containing the 20 top-level regions; deeper levels are
/// loaded on demand by [`load_lazy_tree_children`].
fn build_lazy_tree_root() -> gio::ListStore {
    let root = gio::ListStore::new::<DemoItem>();
    for region in 0..LAZY_REGION_COUNT {
        root.append(&lazy_region_item(region));
    }
    root
}

/// Generates up to `limit` virtual rows starting at `offset` for `LazyFlat`,
/// clamped to [`LAZY_FLAT_TOTAL_ITEMS`].
fn load_lazy_flat_chunk(offset: u32, limit: u32) -> Vec<DemoItem> {
    let end = offset.saturating_add(limit).min(LAZY_FLAT_TOTAL_ITEMS);
    (offset..end)
        .map(|i| {
            make_procedural_item(
                LAZY_FLAT_ID_BASE + i as u64,
                &format!("Row {i:05}"),
                "Lazy Row",
            )
        })
        .collect()
}

/// Builds a demo table for the selected mode combination.
///
/// `is_tree` chooses Tree vs Flat and `is_lazy` chooses lazy vs eager, covering
/// all four [`TableMode`] variants.
fn build_demo_table(
    is_tree: bool,
    is_lazy: bool,
    selection_mode: SelectionMode,
    style: &TableStyle,
    width: TableWidth,
    status: &gtk::Label,
) -> TreeTable<DemoItem, String, u64> {
    let (store, mode) = match (is_tree, is_lazy) {
        (true, false) => {
            let tree_root = build_demo_store();
            (
                tree_root,
                TableMode::Tree {
                    children: Box::new(|item: &DemoItem| item.children().map(|s| s.upcast())),
                },
            )
        }
        (false, false) => {
            let tree_root = build_demo_store();
            (flatten_store(&tree_root), TableMode::Flat)
        }
        (true, true) => (
            build_lazy_tree_root(),
            TableMode::LazyTree {
                has_children: Box::new(lazy_tree_has_children),
                load_children: Box::new(|item: &DemoItem| {
                    load_lazy_tree_children(item).map(|s| s.upcast())
                }),
                // Search across loaded nodes only: generating collapsed
                // subtrees on every keystroke would materialize all 50,000
                // leaf files. Supply `Some(...)` here to search them too.
                search_children: None,
            },
        ),
        (false, true) => (
            gio::ListStore::new::<DemoItem>(),
            TableMode::LazyFlat {
                total_items: LAZY_FLAT_TOTAL_ITEMS,
                chunk_size: LAZY_FLAT_CHUNK_SIZE,
                max_cached_chunks: LAZY_FLAT_MAX_CACHED_CHUNKS,
                load_chunk: Box::new(load_lazy_flat_chunk),
            },
        ),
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

/// Builds the demo window and wires its mode switches, search bar, style and
/// width controls, memento buttons, table signals, and live status counters.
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

    let build_ms: Rc<Cell<f64>> = Rc::new(Cell::new(0.0));
    let stats_label = gtk::Label::builder()
        .label("Live DemoItems: 0 | Build time: 0.00 ms")
        .xalign(1.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .margin_start(8)
        .margin_end(8)
        .margin_top(4)
        .margin_bottom(6)
        .build();
    let update_stats = {
        let stats_label = stats_label.clone();
        let build_ms = Rc::clone(&build_ms);
        Rc::new(move || {
            let live = LIVE_DEMO_ITEMS.load(Ordering::Relaxed);
            let ms = build_ms.get();
            set_status_text(
                &stats_label,
                &format!("Live DemoItems: {live} | Build time: {ms:.2} ms"),
            );
        })
    };

    let search_entry = gtk::SearchEntry::builder()
        .placeholder_text("Incremental search (try: pipeline, rs, alice)")
        // Debounce keystrokes: a `LazyFlat` query scans all 50,000 virtual
        // rows through the chunk loader, so firing on every keystroke would
        // thrash the LRU page cache and stutter. 150 ms keeps it responsive.
        .search_delay(150)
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

    let started = Instant::now();
    let initial_table = build_demo_table(
        true,
        false,
        SelectionMode::Single,
        &current_style.borrow(),
        current_width.get(),
        &status,
    );
    build_ms.set(started.elapsed().as_secs_f64() * 1000.0);
    let active_table = Rc::new(RefCell::new(initial_table));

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

    let lazy_switch = gtk::Switch::builder()
        .active(false)
        .valign(gtk::Align::Center)
        .build();
    lazy_switch.set_tooltip_text(Some(
        "Lazy Loading: virtualize rows / materialize tree branches only when expanded",
    ));
    let lazy_label = gtk::Label::new(Some("Lazy Loading"));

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
        let search_status = search_status.clone();
        move |table: &TreeTable<DemoItem, String, u64>, sel_mode: SelectionMode, is_tree: bool| {
            // The handler lives on the selection model, which the table's
            // inner state owns, so capturing a strong `TreeTable` handle
            // here would form an Rc cycle (handler -> table -> inner ->
            // handler) and leak the table on every rebuild. A weak handle
            // upgrades exactly while the table is alive.
            let table_for_sel = table.downgrade();
            let status_for_sel = status.clone();
            table.selection().connect_selection_changed(move |_, _, _| {
                let Some(table_for_sel) = table_for_sel.upgrade() else {
                    return;
                };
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

            // Expanding or collapsing a tree branch changes the flattened
            // selection model. In LazyTree mode that also loads/drops rows
            // that can match the active query, so refresh the search summary.
            // Defer to an idle: the model's items-changed fires during the
            // expansion splice, before the table finishes recounting matches.
            // Capture a weak handle to avoid an Rc cycle with the model.
            let table_for_items = table.downgrade();
            let search_status_for_items = search_status.clone();
            let refresh_pending = Rc::new(Cell::new(false));
            table.selection().connect_items_changed(move |_, _, _, _| {
                if refresh_pending.replace(true) {
                    return;
                }
                let table_for_items = table_for_items.clone();
                let search_status = search_status_for_items.clone();
                let refresh_pending = Rc::clone(&refresh_pending);
                glib::idle_add_local_once(move || {
                    refresh_pending.set(false);
                    if let Some(table) = table_for_items.upgrade() {
                        update_search_summary(&search_status, &table);
                    }
                });
            });

            let status_for_ctx = status.clone();
            // The handler is stored inside the table's own state, and its
            // action group is inserted on the table's `gtk::ColumnView`,
            // so capturing a strong `TreeTable` handle anywhere in these
            // closures would form an Rc cycle and leak the table on every
            // rebuild. Capture weak handles instead.
            let table_for_ctx = table.downgrade();
            table.connect_context_menu(move |target: ContextMenuTarget<'_, DemoItem, String>| {
                let table_for_ctx = table_for_ctx.upgrade()?;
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
                // flat-mode rows retain children() but cannot be expanded;
                // lazy-tree branches are recognized by their procedural kind
                // since their children are not embedded in the item.
                let is_branch =
                    is_tree && (item.children().is_some() || lazy_tree_has_children(item));
                let expanded = is_branch && table_for_ctx.is_row_id_expanded(&id);
                let toggle_expand =
                    gio::SimpleAction::new("toggle_expand", None::<&glib::VariantTy>);
                toggle_expand.set_enabled(is_branch);
                {
                    let table_for_toggle = table_for_ctx.downgrade();
                    toggle_expand.connect_activate(move |_, _| {
                        if let Some(table) = table_for_toggle.upgrade() {
                            table.toggle_row_id_expanded(&id);
                        }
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
        let lazy_switch = lazy_switch.clone();
        let multi_switch = multi_switch.clone();
        let status = status.clone();
        let build_ms = Rc::clone(&build_ms);
        let update_stats = Rc::clone(&update_stats);
        let wire_table_signals = wire_table_signals.clone();
        let search_entry = search_entry.clone();
        let search_status = search_status.clone();
        move || {
            let memento = active_table.borrow().snapshot_memento();
            let is_tree = mode_switch.is_active();
            let is_lazy = lazy_switch.is_active();
            let sel_mode = if multi_switch.is_active() {
                SelectionMode::Multi
            } else {
                SelectionMode::Single
            };

            let started = Instant::now();
            let new_table = build_demo_table(
                is_tree,
                is_lazy,
                sel_mode,
                &current_style.borrow(),
                current_width.get(),
                &status,
            );
            build_ms.set(started.elapsed().as_secs_f64() * 1000.0);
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

            let mode_name = match (is_tree, is_lazy) {
                (true, true) => "Lazy Tree",
                (false, true) => "Lazy Flat",
                (true, false) => "Tree",
                (false, false) => "Flat",
            };
            set_status_text(
                &status,
                &format!(
                    "Mode: {mode_name} | Selection: {sel_mode:?} | Pinned column 0: {}",
                    active_table.borrow().has_pinned_column()
                ),
            );
            update_stats();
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
        let rebuild = rebuild_table.clone();
        lazy_switch.connect_state_set(move |_, _| {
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
    primary_bar.append(&lazy_label);
    primary_bar.append(&lazy_switch);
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

    let status_bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .build();
    status_bar.append(&status);
    status_bar.append(&stats_label);

    let root_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    root_box.append(&primary_bar);
    root_box.append(&search_bar);
    root_box.append(&style_bar);
    root_box.append(&scroller);
    root_box.append(&status_bar);

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("gtk4-tree-table — GTK 4 Demo")
        .default_width(980)
        .default_height(560)
        .child(&root_box)
        .build();

    window.present();
    update_stats();
    {
        let update_stats = Rc::clone(&update_stats);
        glib::timeout_add_local(Duration::from_millis(250), move || {
            update_stats();
            glib::ControlFlow::Continue
        });
    }
}

/// Runs the GTK application.
fn main() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.example.TreeTableDemo")
        .build();

    app.connect_activate(build_ui);
    app.run()
}

//! Interactive demo application for `tree-table`.
//!
//! Run with:
//! ```bash
//! G_DEBUG=fatal-criticals cargo run --example demo
//! ```
//!
//! Setting `G_DEBUG=fatal-criticals` turns any GLib/GTK warning or critical
//! (such as an invalid GObject cast or re-entrant signal mutation) into an
//! immediate abort during interactive testing.
//!
//! # Learning Walkthrough
//!
//! 1. **GObject row model ([`DemoItem`])**: `gio::ListStore`,
//!    `gtk::PropertyExpression`, `gtk::StringSorter`, and `gtk::NumericSorter`
//!    all operate on `glib::Object` properties. Subclassing `glib::Object` via
//!    `mod imp` + `glib::wrapper!` exposes `id`, `name`, `kind`, `size`, `modified`
//!    (Unix epoch seconds as `i64`), and `notes` to GTK sorters while storing
//!    an optional child `gio::ListStore` directly in Rust interior mutability
//!    (`RefCell`).
//! 2. **Date columns (`modified`)**: Store the raw timestamp as `i64` epoch
//!    seconds so `gtk::NumericSorter` sorts chronologically, and format it
//!    for display with `glib::DateTime::from_unix_local` inside `bind_cell`.
//! 3. **Shared [`ColumnSpec`] definitions ([`demo_columns`])**: The exact same
//!    columns drive both `TableMode::Tree` and `TableMode::Flat`. None of the
//!    columns sets `.expand(true)`, and each label specifies an initial
//!    `width_chars`, so dragging column `0` keeps its dragged `fixed-width`
//!    and dropping headers onto sibling columns works cleanly.
//! 4. **Mode & selection switching (`build_ui`)**: Toggling between Tree and
//!    Flat modes or between `SelectionMode::Single` and `SelectionMode::Multi`
//!    rebuilds `TreeTable<DemoItem, String, u64>`, replaces the child inside
//!    `gtk::ScrolledWindow`, attaches a fresh [`build_column_picker`] popover
//!    to the toolbar `gtk::MenuButton`, and wires `connect_selection_changed`.
//! 5. **Full [`TableMemento`] snapshot & tampered restore**: Clicking `Snapshot`
//!    captures column order, hidden columns, sort column/direction, expanded
//!    tree branches, selected domain row IDs, and horizontal/vertical scroll
//!    offsets into a single `TableMemento<String, u64>` via `snapshot_memento()`.
//!    Clicking `Restore` before saving a snapshot applies a tampered memento
//!    that tries to hide `"name"`, expands `"src"` (`id=1`), selects rows `[101, 3]`,
//!    and scrolls down.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use tree_table::{
    ColumnSpec, SelectionMode, TableMemento, TableMode, TreeTable, build_column_picker,
    spec::TableStyle,
};

/// Private GObject implementation module (`glib::object_subclass` convention).
mod imp {
    use super::*;
    use std::cell::Cell;
    use std::sync::OnceLock;

    /// Backing storage for [`super::DemoItem`].
    ///
    /// GObject instances are reference-counted and handed out via shared `&self`
    /// references across signals and closures, so mutable fields use `RefCell`
    /// (for heap values like `String`/`Option`) and `Cell` (for `Copy` scalars).
    #[derive(Default)]
    pub struct DemoItem {
        /// Unique domain row identifier used with `TreeTable::with_row_id`.
        pub id: Cell<u64>,
        /// Display name shown in primary column `0`.
        pub name: RefCell<String>,
        /// Category string shown in the `Kind` column.
        pub kind: RefCell<String>,
        /// Numeric byte size sorted with `gtk::NumericSorter`.
        pub size: Cell<u64>,
        /// Modification timestamp (Unix epoch seconds) sorted numerically.
        pub modified: Cell<i64>,
        /// Optional description shown when the `Notes` column is enabled.
        pub notes: RefCell<String>,
        /// Child store for branch rows in tree mode (`None` for leaf rows).
        pub children: RefCell<Option<gio::ListStore>>,
        /// Author string shown in the new `Author` column.
        pub author: RefCell<String>,
        /// Priority value shown in the new `Priority` column.
        pub priority: Cell<u32>,
        /// Status string shown in the new `Status` column.
        pub status: RefCell<String>,
        /// Last access timestamp (Unix epoch seconds) shown in the new `Last Accessed` column.
        pub last_accessed: Cell<i64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DemoItem {
        // Must be globally unique within the process's GType registry.
        const NAME: &'static str = "TreeTableDemoItem";
        type Type = super::DemoItem;
    }

    impl ObjectImpl for DemoItem {
        /// Declares GObject properties once so `gtk::PropertyExpression` can
        /// look them up by name when sorting columns.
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
                    glib::ParamSpecUInt::builder("priority").build(),
                    glib::ParamSpecString::builder("status").build(),
                    glib::ParamSpecInt64::builder("lastaccessed").build(),
                ]
            })
        }

        /// Reads a property into a dynamically typed `glib::Value`.
        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            match pspec.name() {
                "id" => self.id.get().to_value(),
                "name" => self.name.borrow().to_value(),
                "kind" => self.kind.borrow().to_value(),
                "size" => self.size.get().to_value(),
                "modified" => self.modified.get().to_value(),
                "notes" => self.notes.borrow().to_value(),
                "author" => self.author.borrow().to_value(),
                "priority" => self.priority.get().to_value(),
                "status" => self.status.borrow().to_value(),
                "lastaccessed" => self.last_accessed.get().to_value(),
                other => unimplemented!("unknown property: {other}"),
            }
        }

        /// Writes a `glib::Value` into backing storage (used by `Object::builder()`).
        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            match pspec.name() {
                "id" => {
                    self.id.set(value.get().expect("id must be a u64"));
                }
                "name" => {
                    *self.name.borrow_mut() = value.get().expect("name must be a String");
                }
                "kind" => {
                    *self.kind.borrow_mut() = value.get().expect("kind must be a String");
                }
                "size" => {
                    self.size.set(value.get().expect("size must be a u64"));
                }
                "modified" => {
                    self.modified
                        .set(value.get().expect("modified must be an i64"));
                }
                "notes" => {
                    *self.notes.borrow_mut() = value.get().expect("notes must be a String");
                }
                "author" => {
                    *self.author.borrow_mut() = value.get().expect("author must be a String");
                }
                "priority" => {
                    self.priority
                        .set(value.get().expect("priority must be a u32"));
                }
                "status" => {
                    *self.status.borrow_mut() = value.get().expect("status must be a String");
                }
                "lastaccessed" => {
                    self.last_accessed
                        .set(value.get().expect("lastaccessed must be an i64"));
                }
                other => unimplemented!("unknown property: {other}"),
            }
        }
    }
}

glib::wrapper! {
    /// GObject row model shared by both the `Flat` and `Tree` demo views.
    pub struct DemoItem(ObjectSubclass<imp::DemoItem>);
}

impl DemoItem {
    /// Constructs a `DemoItem` via GObject property builder and attaches an
    /// optional child `gio::ListStore`.
    fn new(
        id: u64,
        name: &str,
        kind: &str,
        size: u64,
        modified: i64,
        notes: &str,
        author: &str,
        priority: u32,
        status: &str,
        last_accessed: i64,
        children: Option<gio::ListStore>,
    ) -> Self {
        let item: Self = glib::Object::builder()
            .property("id", id)
            .property("name", name)
            .property("kind", kind)
            .property("size", size)
            .property("modified", modified)
            .property("notes", notes)
            .property("author", author)
            .property("priority", priority)
            .property("status", status)
            .property("lastaccessed", last_accessed)
            .build();
        // `children` holds a `gio::ListStore` directly in Rust rather than as a GObject property.
        *item.imp().children.borrow_mut() = children;
        item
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

    fn priority(&self) -> u32 {
        self.property("priority")
    }

    fn status(&self) -> String {
        self.property("status")
    }

    fn last_accessed(&self) -> i64 {
        self.property("lastaccessed")
    }

    /// Clones the reference-counted `gio::ListStore` handle (cheap pointer bump).
    fn children(&self) -> Option<gio::ListStore> {
        self.imp().children.borrow().clone()
    }
}

/// Formats Unix epoch seconds into `YYYY-MM-DD HH:MM` in the local timezone
/// using GLib's built-in `DateTime` (no extra date crate required).
fn format_unix_timestamp(epoch_secs: i64) -> String {
    glib::DateTime::from_unix_local(epoch_secs)
        .and_then(|dt| dt.format("%Y-%m-%d %H:%M"))
        .map(|s| s.to_string())
        .unwrap_or_else(|_| "—".to_owned())
}

/// Builds a two-level directory tree for `TableMode::Tree`.
fn build_tree_store() -> gio::ListStore {
    let src_children = gio::ListStore::new::<DemoItem>();
    // Double the original source items
    src_children.append(&DemoItem::new(
        101,
        "widget.rs",
        "Rust source",
        11_420,
        1_766_314_800,
        "TreeTable controller",
        "Alice",
        3,
        "Active",
        1_766_314_800,
        None,
    ));
    src_children.append(&DemoItem::new(
        102,
        "pin.rs",
        "Rust source",
        1_980,
        1_766_142_000,
        "Index-0 lock guard",
        "Bob",
        1,
        "Pending",
        1_766_142_000,
        None,
    ));
    src_children.append(&DemoItem::new(
        103,
        "model.rs",
        "Rust source",
        1_120,
        1_765_969_200,
        "Flat/Tree pipeline",
        "Charlie",
        5,
        "Review",
        1_765_969_200,
        None,
    ));
    src_children.append(&DemoItem::new(
        104,
        "picker.rs",
        "Rust source",
        4_310,
        1_766_228_400,
        "Column chooser popover",
        "Diana",
        2,
        "Done",
        1_766_228_400,
        None,
    ));
    src_children.append(&DemoItem::new(
        106,
        "theme.json",
        "JSON config",
        2_560,
        1_766_100_000,
        "UI themes",
        "Eve",
        4,
        "Active",
        1_766_050_000,
        None,
    ));
    // Additional source items
    src_children.append(&DemoItem::new(
        107,
        "main.rs",
        "Rust source",
        8_200,
        1_766_400_000,
        "Entry point",
        "Frank",
        2,
        "Active",
        1_766_300_000,
        None,
    ));
    src_children.append(&DemoItem::new(
        108,
        "lib.rs",
        "Rust source",
        5_500,
        1_766_250_000,
        "Library code",
        "Grace",
        3,
        "Review",
        1_766_200_000,
        None,
    ));
    src_children.append(&DemoItem::new(
        109,
        "utils.rs",
        "Rust source",
        2_800,
        1_766_150_000,
        "Utility functions",
        "Hank",
        1,
        "Done",
        1_766_100_000,
        None,
    ));

    let docs_children = gio::ListStore::new::<DemoItem>();
    docs_children.append(&DemoItem::new(
        201,
        "README.md",
        "Markdown",
        3_640,
        1_766_318_400,
        "Project overview",
        "Ivy",
        1,
        "Published",
        1_766_318_400,
        None,
    ));
    docs_children.append(&DemoItem::new(
        202,
        "CHANGELOG.md",
        "Markdown",
        1_280,
        1_766_200_000,
        "Recent changes",
        "Jack",
        3,
        "Draft",
        1_766_180_000,
        None,
    ));
    docs_children.append(&DemoItem::new(
        203,
        "API.md",
        "Markdown",
        8_000,
        1_766_000_000,
        "API reference",
        "Kate",
        2,
        "Review",
        1_766_000_000,
        None,
    ));
    // Additional docs items
    docs_children.append(&DemoItem::new(
        204,
        "CONTRIBUTING.md",
        "Markdown",
        1_500,
        1_766_300_000,
        "Contribution guide",
        "Leo",
        1,
        "Pending",
        1_766_290_000,
        None,
    ));
    docs_children.append(&DemoItem::new(
        205,
        "LICENSE",
        "Text",
        500,
        1_766_100_000,
        "Software license",
        "Mia",
        2,
        "Approved",
        1_766_080_000,
        None,
    ));

    let root = gio::ListStore::new::<DemoItem>();
    root.append(&DemoItem::new(
        1,
        "src",
        "Directory",
        18_830,
        1_766_314_800,
        "Library modules",
        "Nick",
        2,
        "Active",
        1_766_310_000,
        Some(src_children),
    ));
    root.append(&DemoItem::new(
        2,
        "docs",
        "Directory",
        3_640,
        1_766_318_400,
        "Documentation",
        "Olivia",
        4,
        "Published",
        1_766_315_000,
        Some(docs_children),
    ));
    root.append(&DemoItem::new(
        3,
        "Cargo.toml",
        "TOML manifest",
        420,
        1_765_796_400,
        "Crate metadata",
        "Paul",
        1,
        "Pending",
        1_765_790_000,
        None,
    ));
    root.append(&DemoItem::new(
        4,
        "README.md",
        "Markdown",
        10_000,
        1_766_500_000,
        "Project readme",
        "Quinn",
        3,
        "Published",
        1_766_400_000,
        None,
    ));
    root
}

/// Builds a single-level store for `TableMode::Flat`.
fn build_flat_store() -> gio::ListStore {
    let root = gio::ListStore::new::<DemoItem>();
    root.append(&DemoItem::new(
        101,
        "widget.rs",
        "Rust source",
        11_420,
        1_766_314_800,
        "TreeTable controller",
        "Alice",
        3,
        "Active",
        1_766_314_800,
        None,
    ));
    root.append(&DemoItem::new(
        102,
        "pin.rs",
        "Rust source",
        1_980,
        1_766_142_000,
        "Index-0 lock guard",
        "Bob",
        1,
        "Pending",
        1_766_142_000,
        None,
    ));
    root.append(&DemoItem::new(
        103,
        "model.rs",
        "Rust source",
        1_120,
        1_765_969_200,
        "Flat/Tree pipeline",
        "Charlie",
        5,
        "Review",
        1_765_969_200,
        None,
    ));
    root.append(&DemoItem::new(
        104,
        "picker.rs",
        "Rust source",
        4_310,
        1_766_228_400,
        "Column chooser popover",
        "Diana",
        2,
        "Done",
        1_766_228_400,
        None,
    ));
    root.append(&DemoItem::new(
        105,
        "spec.rs",
        "Rust source",
        1_650,
        1_766_055_600,
        "ColumnSpec & TableConfig",
        "Eve",
        2,
        "Active",
        1_766_050_000,
        None,
    ));
    root.append(&DemoItem::new(
        106,
        "theme.json",
        "JSON config",
        2_560,
        1_766_100_000,
        "UI themes",
        "Frank",
        4,
        "Pending",
        1_766_100_000,
        None,
    ));
    root.append(&DemoItem::new(
        202,
        "CHANGELOG.md",
        "Markdown",
        1_280,
        1_766_200_000,
        "Recent changes",
        "Grace",
        3,
        "Draft",
        1_766_180_000,
        None,
    ));
    root.append(&DemoItem::new(
        203,
        "API.md",
        "Markdown",
        8_000,
        1_766_000_000,
        "API reference",
        "Hank",
        1,
        "Review",
        1_766_000_000,
        None,
    ));
    root.append(&DemoItem::new(
        107,
        "main.rs",
        "Rust source",
        8_200,
        1_766_400_000,
        "Entry point",
        "Ivy",
        2,
        "Active",
        1_766_300_000,
        None,
    ));
    root.append(&DemoItem::new(
        108,
        "lib.rs",
        "Rust source",
        5_500,
        1_766_250_000,
        "Library code",
        "Jack",
        3,
        "Review",
        1_766_200_000,
        None,
    ));
    root.append(&DemoItem::new(
        109,
        "utils.rs",
        "Rust source",
        2_800,
        1_766_150_000,
        "Utility functions",
        "Kate",
        1,
        "Done",
        1_766_100_000,
        None,
    ));
    root.append(&DemoItem::new(
        204,
        "CONTRIBUTING.md",
        "Markdown",
        1_500,
        1_766_300_000,
        "Contribution guide",
        "Leo",
        1,
        "Pending",
        1_766_290_000,
        None,
    ));
    root.append(&DemoItem::new(
        205,
        "LICENSE",
        "Text",
        500,
        1_766_100_000,
        "Software license",
        "Mia",
        2,
        "Approved",
        1_766_080_000,
        None,
    ));
    root.append(&DemoItem::new(
        4,
        "README.md",
        "Markdown",
        10_000,
        1_766_500_000,
        "Project readme",
        "Nick",
        3,
        "Published",
        1_766_400_000,
        None,
    ));
    root
}

/// Creates a `gtk::StringSorter` reading string property `prop` from `DemoItem`.
fn string_sorter(prop: &str) -> gtk::StringSorter {
    let expr = gtk::PropertyExpression::new(DemoItem::static_type(), gtk::Expression::NONE, prop);
    gtk::StringSorter::new(Some(expr))
}

/// Creates a `gtk::NumericSorter` reading numeric (`u64` or `i64`) property
/// `prop` from `DemoItem`.
fn numeric_sorter(prop: &str) -> gtk::NumericSorter {
    let expr = gtk::PropertyExpression::new(DemoItem::static_type(), gtk::Expression::NONE, prop);
    gtk::NumericSorter::new(Some(expr))
}

/// Creates an ellipsized label cell widget with an explicit natural width in
/// characters so columns start with comfortable spacing and stay resizable.
fn make_label(xalign: f32, width_chars: i32) -> gtk::Widget {
    gtk::Label::builder()
        .xalign(xalign)
        .width_chars(width_chars)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build()
        .upcast()
}

/// Returns identical column definitions for both `Tree` and `Flat` modes.
fn demo_columns() -> Vec<ColumnSpec<DemoItem>> {
    vec![
        // Explicit `item: &DemoItem` lets rustc infer `T` before checking method calls.
        ColumnSpec::new(
            "name",
            "Name",
            || make_label(0.0, 20),
            |w, item: &DemoItem| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&item.name());
                }
            },
            Some(Box::new(move |item: &DemoItem| {
                format!("Name: {}", item.name())
            })),
        )
        .sorter(string_sorter("name")),
        ColumnSpec::new(
            "kind",
            "Kind",
            || make_label(0.0, 14),
            |w, item: &DemoItem| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&item.kind());
                }
            },
            Some(Box::new(move |item: &DemoItem| {
                format!("Kind: {}", item.kind())
            })),
        )
        .sorter(string_sorter("kind")),
        ColumnSpec::new(
            "size",
            "Size (B)",
            // Right-align (`xalign = 1.0`) numeric values for easier column scanning.
            || make_label(1.0, 10),
            |w, item: &DemoItem| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&item.size().to_string());
                }
            },
            Some(Box::new(move |item: &DemoItem| {
                format!("Size: {}", item.size())
            })),
        )
        .sorter(numeric_sorter("size")),
        ColumnSpec::new(
            "modified",
            "Modified",
            || make_label(0.0, 17),
            |w, item: &DemoItem| {
                // Format for display while sorting on the raw `i64` epoch property.
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&format_unix_timestamp(item.modified()));
                }
            },
            Some(Box::new(move |item: &DemoItem| {
                format!("Modified: {}", format_unix_timestamp(item.modified()))
            })),
        )
        .sorter(numeric_sorter("modified")),
        ColumnSpec::new(
            "notes",
            "Notes",
            || make_label(0.0, 24),
            |w, item: &DemoItem| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&item.notes());
                }
            },
            Some(Box::new(move |item: &DemoItem| {
                format!("Notes: {}", item.notes())
            })),
        )
        .default_visible(false)
        .sorter(string_sorter("notes")),
        // New columns for scrolling demo
        ColumnSpec::new(
            "author",
            "Author",
            || make_label(0.0, 14),
            |w, item: &DemoItem| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&item.author());
                }
            },
            Some(Box::new(move |item: &DemoItem| {
                format!("Author: {}", item.author())
            })),
        )
        .sorter(string_sorter("author")),
        ColumnSpec::new(
            "priority",
            "Priority",
            || make_label(0.5, 10),
            |w, item: &DemoItem| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&item.priority().to_string());
                }
            },
            Some(Box::new(move |item: &DemoItem| {
                format!("Priority: {}", item.priority())
            })),
        )
        .sorter(gtk::NumericSorter::new(Some(gtk::PropertyExpression::new(
            DemoItem::static_type(),
            gtk::Expression::NONE,
            "priority",
        )))),
        ColumnSpec::new(
            "status",
            "Status",
            || make_label(0.0, 14),
            |w, item: &DemoItem| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&item.status());
                }
            },
            Some(Box::new(move |item: &DemoItem| {
                format!("Status: {}", item.status())
            })),
        )
        .sorter(string_sorter("status")),
        ColumnSpec::new(
            "last_accessed",
            "Last Accessed",
            || make_label(0.0, 18),
            |w, item: &DemoItem| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&format_unix_timestamp(item.last_accessed()));
                }
            },
            Some(Box::new(move |item: &DemoItem| {
                format!(
                    "Last Accessed: {}",
                    format_unix_timestamp(item.last_accessed())
                )
            })),
        )
        .sorter(numeric_sorter("lastaccessed")),
    ]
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
        column_widths: Vec::new(),
        sort_column: None,
        sort_ascending: true,
        expanded_rows: Vec::new(),
        selected_rows: Vec::new(),
        hadjustment: 0.0,
        vadjustment: 0.0,
    }
}

/// Constructs a `TreeTable<DemoItem, String, u64>` for the selected hierarchy and selection modes.
fn create_table(
    tree_mode: bool,
    selection_mode: SelectionMode,
) -> TreeTable<DemoItem, String, u64> {
    if tree_mode {
        let mode = TableMode::Tree {
            // Upcast `Option<gio::ListStore>` to `Option<gio::ListModel>` for `TreeListModel`.
            children: Box::new(|item: &DemoItem| item.children().map(|store| store.upcast())),
        };
        TreeTable::with_row_id(
            build_tree_store(),
            mode,
            selection_mode,
            demo_columns(),
            |item: &DemoItem| item.id(),
        )
    } else {
        TreeTable::with_row_id(
            build_flat_store(),
            TableMode::Flat,
            selection_mode,
            demo_columns(),
            |item: &DemoItem| item.id(),
        )
    }
}

/// Human-readable label for the status bar.
fn selection_mode_label(mode: SelectionMode) -> &'static str {
    match mode {
        SelectionMode::Single => "Single",
        SelectionMode::Multi => "Multi",
    }
}

/// Builds the main application window, toolbar controls, scroll container, and status bar.
fn build_ui(app: &gtk::Application) {
    // GTK runs all widget signals on the main thread, so `Rc<RefCell<_>>` provides
    // shared mutable ownership across UI callbacks without locking overhead.
    let active_table: Rc<RefCell<TreeTable<DemoItem, String, u64>>> =
        Rc::new(RefCell::new(create_table(true, SelectionMode::Multi)));
    let saved_memento: Rc<RefCell<Option<TableMemento<String, u64>>>> = Rc::new(RefCell::new(None));

    let scroller = gtk::ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .child(active_table.borrow().widget())
        .build();

    let status = gtk::Label::builder()
        .xalign(0.0)
        .margin_start(8)
        .margin_end(8)
        .margin_top(4)
        .margin_bottom(4)
        .label("Ready (Tree mode, Multi selection)")
        .build();

    let columns_btn = gtk::MenuButton::builder()
        .label("Columns")
        .popover(&build_column_picker(&active_table.borrow()))
        .build();

    let mode_toggle = gtk::ToggleButton::builder().label("Flat Mode").build();
    let selection_dropdown = gtk::DropDown::from_strings(&["Multi Selection", "Single Selection"]);
    let snapshot_btn = gtk::Button::builder().label("Snapshot").build();
    let reset_btn = gtk::Button::builder().label("Reset").build();
    let restore_btn = gtk::Button::builder().label("Restore").build();

    let font_spin = gtk::SpinButton::with_range(0.0, 32.0, 0.5);
    font_spin.set_value(0.0);
    font_spin.set_tooltip_text(Some("Font size in pt (0 = theme default)"));

    let row_height_spin = gtk::SpinButton::with_range(0.0, 96.0, 2.0);
    row_height_spin.set_value(0.0);
    row_height_spin.set_tooltip_text(Some("Minimum row height in px (0 = default)"));

    let cell_pad_spin = gtk::SpinButton::with_range(-1.0, 24.0, 1.0);
    cell_pad_spin.set_value(-1.0);
    cell_pad_spin.set_tooltip_text(Some("Cell top/bottom padding in px (-1 = default)"));

    let current_style = {
        let font_spin = font_spin.clone();
        let row_height_spin = row_height_spin.clone();
        let cell_pad_spin = cell_pad_spin.clone();
        move || {
            let font_val = font_spin.value();
            let row_val = row_height_spin.value() as i32;
            let pad_val = cell_pad_spin.value() as i32;
            TableStyle {
                font_size_pt: (font_val > 0.0).then_some(font_val),
                row_min_height: (row_val > 0).then_some(row_val),
                cell_vertical_padding: (pad_val >= 0).then_some(pad_val),
            }
        }
    };

    // Reads the active entry from `selection_dropdown` (index 0 = Multi, index 1 = Single).
    let current_selection_mode = {
        let selection_dropdown = selection_dropdown.clone();
        move || {
            if selection_dropdown.selected() == 1 {
                SelectionMode::Single
            } else {
                SelectionMode::Multi
            }
        }
    };

    // Connects `selection-changed` on `gtk::SelectionModel`, which works uniformly
    // across both `SingleSelection` and `MultiSelection`.
    let wire_selection = {
        let status = status.clone();
        move |table: &TreeTable<DemoItem, String, u64>, sel_mode: SelectionMode| {
            let table_clone = table.clone();
            let status_clone = status.clone();
            table.selection().connect_selection_changed(move |_, _, _| {
                let ids = table_clone.selected_row_ids();
                let text = match sel_mode {
                    SelectionMode::Single => match table_clone.selected_item() {
                        Some(item) => format!("Selected (Single): {} (id={ids:?})", item.name()),
                        None => "Selected (Single): none".to_owned(),
                    },
                    SelectionMode::Multi => {
                        let names: Vec<String> = table_clone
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
                status_clone.set_label(&text);
            });
        }
    };
    wire_selection(&active_table.borrow(), SelectionMode::Multi);

    // Replaces the mounted `TreeTable`, rebuilds its column chooser popover, and
    // re-binds selection updates whenever mode or selection policy changes.
    let rebuild_table = {
        let active_table = Rc::clone(&active_table);
        let scroller = scroller.clone();
        let columns_btn = columns_btn.clone();
        let status = status.clone();
        let mode_toggle = mode_toggle.clone();
        let current_selection_mode = current_selection_mode.clone();
        let current_style = current_style.clone();
        let wire_selection = wire_selection.clone();
        move || {
            let use_flat = mode_toggle.is_active();
            let sel_mode = current_selection_mode();
            let next = create_table(!use_flat, sel_mode);
            next.set_style(&current_style());
            scroller.set_child(Some(next.widget()));
            columns_btn.set_popover(Some(&build_column_picker(&next)));
            wire_selection(&next, sel_mode);
            *active_table.borrow_mut() = next;
            status.set_label(&format!(
                "{} mode ({}), {} selection",
                if use_flat { "Flat" } else { "Tree" },
                if use_flat {
                    "column 0 unlocked"
                } else {
                    "column 0 pinned"
                },
                selection_mode_label(sel_mode),
            ));
        }
    };

    {
        let rebuild_table = rebuild_table.clone();
        mode_toggle.connect_toggled(move |_| {
            rebuild_table();
        });
    }

    {
        let rebuild_table = rebuild_table.clone();
        selection_dropdown.connect_selected_notify(move |_| {
            rebuild_table();
        });
    }

    {
        let active_table = Rc::clone(&active_table);
        let current_style = current_style.clone();
        let apply_style_now = move || {
            active_table.borrow().set_style(&current_style());
        };
        let apply_font = apply_style_now.clone();
        font_spin.connect_value_changed(move |_| apply_font());
        let apply_row = apply_style_now.clone();
        row_height_spin.connect_value_changed(move |_| apply_row());
        cell_pad_spin.connect_value_changed(move |_| apply_style_now());
    }

    {
        let active_table = Rc::clone(&active_table);
        let saved_memento = Rc::clone(&saved_memento);
        let status = status.clone();
        snapshot_btn.connect_clicked(move |_| {
            let memento = active_table.borrow().snapshot_memento();
            status.set_label(&format!(
                "Saved memento: expanded={:?}, selected={:?}, scroll=({:.0}, {:.0})",
                memento.expanded_rows,
                memento.selected_rows,
                memento.hadjustment,
                memento.vadjustment,
            ));
            *saved_memento.borrow_mut() = Some(memento);
        });
    }

    {
        let active_table = Rc::clone(&active_table);
        let status = status.clone();
        reset_btn.connect_clicked(move |_| {
            active_table.borrow().apply_memento(&default_memento());
            status.set_label("Reset columns, expansion, selection, and scroll");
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
                status.set_label(&format!(
                    "Restored memento (widths={:?}, expanded={:?}, selected={:?}, scroll=({:.0}, {:.0}))",
                    memento.column_widths,
                    memento.expanded_rows,
                    memento.selected_rows,
                    memento.hadjustment,
                    memento.vadjustment,
                ));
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
                status.set_label("Applied tampered memento (widths=[name:220], expanded=[1], selected=[101, 3])");
            }
        });
    }

    let toolbar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(8)
        .margin_end(8)
        .build();
    toolbar.append(&mode_toggle);
    toolbar.append(&selection_dropdown);
    toolbar.append(&columns_btn);
    toolbar.append(&snapshot_btn);
    toolbar.append(&reset_btn);
    toolbar.append(&restore_btn);

    let style_bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .margin_bottom(6)
        .margin_start(8)
        .margin_end(8)
        .build();
    style_bar.append(&gtk::Label::new(Some("Font (pt):")));
    style_bar.append(&font_spin);
    style_bar.append(&gtk::Label::new(Some("Row height (px):")));
    style_bar.append(&row_height_spin);
    style_bar.append(&gtk::Label::new(Some("Cell pad (px):")));
    style_bar.append(&cell_pad_spin);

    let root_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    root_box.append(&toolbar);
    root_box.append(&style_bar);
    root_box.append(&scroller);
    root_box.append(&status);

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("tree-table demo")
        .default_width(860)
        .default_height(460)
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

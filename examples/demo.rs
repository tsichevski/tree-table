//! Interactive demo application for `tree-table`.
//!
//! Run with:
//! ```bash
//! G_DEBUG=fatal-criticals cargo run --example demo
//! ```
//!
//! What this demo exercises:
//! - Switching live between `TableMode::Tree` (hierarchical sample nodes) and
//!   `TableMode::Flat` (single-level table rows) using identical `ColumnSpec`
//!   definitions.
//! - Opening the column-chooser popover via a toolbar `gtk::MenuButton` wired
//!   to [`tree_table::build_column_picker`].
//! - Capturing and restoring [`TableConfig`] snapshots (`Snapshot`, `Reset`,
//!   and `Restore`) including testing a tampered config that attempts to move
//!   and hide pinned column `0`.
//! - Inspecting the currently selected item via `TreeTable::selected_item`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use tree_table::{ColumnSpec, TableConfig, TableMode, TreeTable, build_column_picker};

mod imp {
    use super::*;
    use std::cell::Cell;
    use std::sync::OnceLock;

    #[derive(Default)]
    pub struct DemoItem {
        pub name: RefCell<String>,
        pub kind: RefCell<String>,
        pub size: Cell<u64>,
        pub notes: RefCell<String>,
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
                    glib::ParamSpecString::builder("name").build(),
                    glib::ParamSpecString::builder("kind").build(),
                    glib::ParamSpecUInt64::builder("size").build(),
                    glib::ParamSpecString::builder("notes").build(),
                ]
            })
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            match pspec.name() {
                "name" => self.name.borrow().to_value(),
                "kind" => self.kind.borrow().to_value(),
                "size" => self.size.get().to_value(),
                "notes" => self.notes.borrow().to_value(),
                other => unimplemented!("unknown property: {other}"),
            }
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            match pspec.name() {
                "name" => {
                    *self.name.borrow_mut() = value.get().expect("name must be a String");
                }
                "kind" => {
                    *self.kind.borrow_mut() = value.get().expect("kind must be a String");
                }
                "size" => {
                    self.size.set(value.get().expect("size must be a u64"));
                }
                "notes" => {
                    *self.notes.borrow_mut() = value.get().expect("notes must be a String");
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
    fn new(
        name: &str,
        kind: &str,
        size: u64,
        notes: &str,
        children: Option<gio::ListStore>,
    ) -> Self {
        let item: Self = glib::Object::builder()
            .property("name", name)
            .property("kind", kind)
            .property("size", size)
            .property("notes", notes)
            .build();
        *item.imp().children.borrow_mut() = children;
        item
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

    fn notes(&self) -> String {
        self.property("notes")
    }

    fn children(&self) -> Option<gio::ListStore> {
        self.imp().children.borrow().clone()
    }
}

fn build_tree_store() -> gio::ListStore {
    let src_children = gio::ListStore::new::<DemoItem>();
    src_children.append(&DemoItem::new("widget.rs", "Rust source", 11_420, "TreeTable controller", None));
    src_children.append(&DemoItem::new("pin.rs", "Rust source", 1_980, "Index-0 lock guard", None));
    src_children.append(&DemoItem::new("model.rs", "Rust source", 1_120, "Flat/Tree pipeline", None));
    src_children.append(&DemoItem::new("picker.rs", "Rust source", 4_310, "Column chooser popover", None));

    let docs_children = gio::ListStore::new::<DemoItem>();
    docs_children.append(&DemoItem::new("README.md", "Markdown", 3_640, "Project overview", None));

    let root = gio::ListStore::new::<DemoItem>();
    root.append(&DemoItem::new("src", "Directory", 18_830, "Library modules", Some(src_children)));
    root.append(&DemoItem::new("docs", "Directory", 3_640, "Documentation", Some(docs_children)));
    root.append(&DemoItem::new("Cargo.toml", "TOML manifest", 420, "Crate metadata", None));
    root
}

fn build_flat_store() -> gio::ListStore {
    let root = gio::ListStore::new::<DemoItem>();
    root.append(&DemoItem::new("widget.rs", "Rust source", 11_420, "TreeTable controller", None));
    root.append(&DemoItem::new("pin.rs", "Rust source", 1_980, "Index-0 lock guard", None));
    root.append(&DemoItem::new("model.rs", "Rust source", 1_120, "Flat/Tree pipeline", None));
    root.append(&DemoItem::new("picker.rs", "Rust source", 4_310, "Column chooser popover", None));
    root.append(&DemoItem::new("spec.rs", "Rust source", 1_650, "ColumnSpec & TableConfig", None));
    root.append(&DemoItem::new("Cargo.toml", "TOML manifest", 420, "Crate metadata", None));
    root
}

fn string_sorter(prop: &str) -> gtk::StringSorter {
    let expr = gtk::PropertyExpression::new(DemoItem::static_type(), gtk::Expression::NONE, prop);
    gtk::StringSorter::new(Some(expr))
}

fn u64_sorter(prop: &str) -> gtk::NumericSorter {
    let expr = gtk::PropertyExpression::new(DemoItem::static_type(), gtk::Expression::NONE, prop);
    gtk::NumericSorter::new(Some(expr))
}

fn make_label(xalign: f32) -> gtk::Widget {
    gtk::Label::builder()
        .xalign(xalign)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build()
        .upcast()
}

/// Returns identical column definitions for both `Tree` and `Flat` modes.
/// Index `0` (`"name"`) becomes the fixed primary column.
fn demo_columns() -> Vec<ColumnSpec<DemoItem>> {
    vec![
        ColumnSpec::new(
            "name",
            "Name",
            || make_label(0.0),
            |w, item| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&item.name());
                }
            },
        )
        .expand(true)
        .sorter(string_sorter("name")),
        ColumnSpec::new(
            "kind",
            "Kind",
            || make_label(0.0),
            |w, item| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&item.kind());
                }
            },
        )
        .sorter(string_sorter("kind")),
        ColumnSpec::new(
            "size",
            "Size (B)",
            || make_label(1.0),
            |w, item| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&item.size().to_string());
                }
            },
        )
        .sorter(u64_sorter("size")),
        ColumnSpec::new(
            "notes",
            "Notes",
            || make_label(0.0),
            |w, item| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&item.notes());
                }
            },
        )
        .default_visible(false)
        .sorter(string_sorter("notes")),
    ]
}

fn default_config() -> TableConfig {
    TableConfig {
        column_order: vec![
            "name".to_owned(),
            "kind".to_owned(),
            "size".to_owned(),
            "notes".to_owned(),
        ],
        hidden_columns: vec!["notes".to_owned()],
        sort_column: None,
        sort_ascending: true,
    }
}

fn create_table(tree_mode: bool) -> TreeTable<DemoItem> {
    if tree_mode {
        let mode = TableMode::Tree {
            children: Box::new(|item: &DemoItem| item.children().map(|store| store.upcast())),
        };
        TreeTable::new(build_tree_store(), mode, demo_columns())
    } else {
        TreeTable::new(build_flat_store(), TableMode::Flat, demo_columns())
    }
}

fn build_ui(app: &gtk::Application) {
    let active_table: Rc<RefCell<TreeTable<DemoItem>>> = Rc::new(RefCell::new(create_table(true)));
    let saved_config: Rc<RefCell<Option<TableConfig>>> = Rc::new(RefCell::new(None));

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
        .label("Ready (Tree mode)")
        .build();

    let columns_btn = gtk::MenuButton::builder()
        .label("Columns")
        .popover(&build_column_picker(&active_table.borrow()))
        .build();

    let mode_toggle = gtk::ToggleButton::builder()
        .label("Flat Mode")
        .build();

    let snapshot_btn = gtk::Button::builder().label("Snapshot").build();
    let reset_btn = gtk::Button::builder().label("Reset").build();
    let restore_btn = gtk::Button::builder().label("Restore").build();

    let wire_selection = {
        let status = status.clone();
        move |table: &TreeTable<DemoItem>| {
            let table_clone = table.clone();
            let status_clone = status.clone();
            table.selection().connect_selected_item_notify(move |_| {
                let text = match table_clone.selected_item() {
                    Some(item) => format!("Selected: {} ({}, {} B)", item.name(), item.kind(), item.size()),
                    None => "Selected: none".to_owned(),
                };
                status_clone.set_label(&text);
            });
        }
    };
    wire_selection(&active_table.borrow());

    {
        let active_table = Rc::clone(&active_table);
        let scroller = scroller.clone();
        let columns_btn = columns_btn.clone();
        let status = status.clone();
        mode_toggle.connect_toggled(move |btn| {
            let use_flat = btn.is_active();
            let next = create_table(!use_flat);
            scroller.set_child(Some(next.widget()));
            columns_btn.set_popover(Some(&build_column_picker(&next)));
            wire_selection(&next);
            *active_table.borrow_mut() = next;
            status.set_label(if use_flat {
                "Switched to Flat mode"
            } else {
                "Switched to Tree mode"
            });
        });
    }

    {
        let active_table = Rc::clone(&active_table);
        let saved_config = Rc::clone(&saved_config);
        let status = status.clone();
        snapshot_btn.connect_clicked(move |_| {
            let cfg = active_table.borrow().snapshot_config();
            status.set_label(&format!("Saved snapshot: {cfg:?}"));
            *saved_config.borrow_mut() = Some(cfg);
        });
    }

    {
        let active_table = Rc::clone(&active_table);
        let status = status.clone();
        reset_btn.connect_clicked(move |_| {
            active_table.borrow().apply_config(&default_config());
            status.set_label("Reset columns to default layout");
        });
    }

    {
        let active_table = Rc::clone(&active_table);
        let saved_config = Rc::clone(&saved_config);
        let status = status.clone();
        restore_btn.connect_clicked(move |_| {
            if let Some(cfg) = saved_config.borrow().as_ref() {
                active_table.borrow().apply_config(cfg);
                status.set_label("Restored saved snapshot");
            } else {
                // Demonstrate index-0 protection against a tampered config.
                let tampered = TableConfig {
                    column_order: vec!["size".to_owned(), "notes".to_owned(), "name".to_owned()],
                    hidden_columns: vec!["name".to_owned()],
                    sort_column: Some("size".to_owned()),
                    sort_ascending: false,
                };
                active_table.borrow().apply_config(&tampered);
                status.set_label("Applied tampered config (column 0 stayed pinned and visible)");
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
    toolbar.append(&columns_btn);
    toolbar.append(&snapshot_btn);
    toolbar.append(&reset_btn);
    toolbar.append(&restore_btn);

    let root_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    root_box.append(&toolbar);
    root_box.append(&scroller);
    root_box.append(&status);

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("tree-table demo")
        .default_width(760)
        .default_height(420)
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

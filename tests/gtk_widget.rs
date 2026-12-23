//! Headless GTK integration tests for `tree-table`.
//!
//! GTK 4 requires main-thread initialization (`gtk::init()`) and rejects
//! initializing GTK on multiple parallel test threads. Put GTK widget tests in
//! a dedicated integration test binary with `harness = false` (in `Cargo.toml`)
//! or pass `--test-threads=1` so everything executes on the main thread, and
//! drain pending `glib::idle_add_local_once` callbacks using
//! `glib::MainContext::default().iteration(false)`:
//!
//! ```toml
//! [[test]]
//! name = "gtk_widget"
//! harness = false
//! ```
//!
//! ```bash
//! G_DEBUG=fatal-criticals xvfb-run -a cargo test --test gtk_widget
//! ```

use std::cell::{Cell, RefCell};
use std::sync::OnceLock;

use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use tree_table::model::{bind_model, extract_item};
use tree_table::pin::PinnedColumn;
use tree_table::{ColumnSpec, SelectionMode, TableConfig, TableMemento, TableMode, TreeTable};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct TestNode {
        pub id: Cell<u64>,
        pub name: RefCell<String>,
        pub children: RefCell<Option<gio::ListStore>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TestNode {
        const NAME: &'static str = "TreeTableTestNode";
        type Type = super::TestNode;
    }

    impl ObjectImpl for TestNode {
        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
            PROPERTIES.get_or_init(|| {
                vec![
                    glib::ParamSpecUInt64::builder("id").build(),
                    glib::ParamSpecString::builder("name").build(),
                ]
            })
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            match pspec.name() {
                "id" => self.id.get().to_value(),
                "name" => self.name.borrow().to_value(),
                other => unimplemented!("unknown property: {other}"),
            }
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            match pspec.name() {
                "id" => {
                    self.id.set(value.get().expect("id must be a u64"));
                }
                "name" => {
                    *self.name.borrow_mut() = value.get().expect("name must be a String");
                }
                other => unimplemented!("unknown property: {other}"),
            }
        }
    }
}

glib::wrapper! {
    pub struct TestNode(ObjectSubclass<imp::TestNode>);
}

impl TestNode {
    fn new(name: &str, children: Option<gio::ListStore>) -> Self {
        Self::with_id(0, name, children)
    }

    fn with_id(id: u64, name: &str, children: Option<gio::ListStore>) -> Self {
        let obj: Self = glib::Object::builder()
            .property("id", id)
            .property("name", name)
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

    fn children(&self) -> Option<gio::ListStore> {
        self.imp().children.borrow().clone()
    }
}

fn drain_idle() {
    let ctx = glib::MainContext::default();
    while ctx.iteration(false) {}
}

fn model_item(model: &impl IsA<gio::ListModel>, pos: u32) -> Option<glib::Object> {
    gio::prelude::ListModelExt::item(model.as_ref(), pos)
}

fn make_name_column() -> gtk::ColumnViewColumn {
    let expr = gtk::PropertyExpression::new(TestNode::static_type(), gtk::Expression::NONE, "name");
    let sorter = gtk::StringSorter::new(Some(expr));
    gtk::ColumnViewColumn::builder()
        .title("Name")
        .sorter(&sorter)
        .build()
}

fn make_specs() -> Vec<ColumnSpec<TestNode>> {
    let name_expr =
        gtk::PropertyExpression::new(TestNode::static_type(), gtk::Expression::NONE, "name");
    vec![
        ColumnSpec::new(
            "name",
            "Name",
            || gtk::Label::new(None).upcast(),
            |w, node: &TestNode| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&node.name());
                }
            },
            Some(Box::new(move |_item: &TestNode| "name".to_owned())),
        )
        .sorter(gtk::StringSorter::new(Some(name_expr))),
        ColumnSpec::new(
            "extra",
            "Extra",
            || gtk::Label::new(None).upcast(),
            |_, _: &TestNode| {},
            Some(Box::new(move |_item: &TestNode| "extra".to_owned())),
        ),
    ]
}

fn test_flat_vs_tree_extraction() {
    let flat_root = gio::ListStore::new::<TestNode>();
    flat_root.append(&TestNode::new("alpha", None));
    let flat_view = gtk::ColumnView::new(None::<gtk::SelectionModel>);
    let flat_sel = bind_model::<TestNode>(
        &flat_view,
        flat_root,
        TableMode::Flat,
        SelectionMode::Single,
    );
    let raw_flat = model_item(&flat_sel, 0).expect("flat item 0");
    assert_eq!(extract_item::<TestNode>(&raw_flat).unwrap().name(), "alpha");

    let tree_root = gio::ListStore::new::<TestNode>();
    tree_root.append(&TestNode::new("root", None));
    let tree_view = gtk::ColumnView::new(None::<gtk::SelectionModel>);
    let tree_sel = bind_model::<TestNode>(
        &tree_view,
        tree_root,
        TableMode::Tree {
            children: Box::new(|node| node.children().map(|s| s.upcast())),
        },
        SelectionMode::Single,
    );
    let raw_tree = model_item(&tree_sel, 0).expect("tree item 0");
    assert!(raw_tree.is::<gtk::TreeListRow>());
    assert_eq!(extract_item::<TestNode>(&raw_tree).unwrap().name(), "root");
}

fn test_per_level_tree_sorting() {
    let b_children = gio::ListStore::new::<TestNode>();
    b_children.append(&TestNode::new("z_child", None));
    b_children.append(&TestNode::new("a_child", None));

    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::new("zeta", None));
    root.append(&TestNode::new("beta", Some(b_children)));

    let view = gtk::ColumnView::new(None::<gtk::SelectionModel>);
    let name_col = make_name_column();
    view.append_column(&name_col);

    let selection = bind_model::<TestNode>(
        &view,
        root,
        TableMode::Tree {
            children: Box::new(|node| node.children().map(|s| s.upcast())),
        },
        SelectionMode::Single,
    );

    view.sort_by_column(Some(&name_col), gtk::SortType::Ascending);
    drain_idle();

    let first_row = model_item(&selection, 0)
        .and_downcast::<gtk::TreeListRow>()
        .expect("row 0");
    assert_eq!(
        extract_item::<TestNode>(first_row.upcast_ref::<glib::Object>())
            .unwrap()
            .name(),
        "beta"
    );

    first_row.set_expanded(true);
    drain_idle();

    let first_child = model_item(&selection, 1).expect("expanded child 0");
    let second_child = model_item(&selection, 2).expect("expanded child 1");
    assert_eq!(
        extract_item::<TestNode>(&first_child).unwrap().name(),
        "a_child"
    );
    assert_eq!(
        extract_item::<TestNode>(&second_child).unwrap().name(),
        "z_child"
    );
}

fn test_index_zero_pin_enforcement() {
    let view = gtk::ColumnView::builder().reorderable(true).build();
    let pinned_col = gtk::ColumnViewColumn::builder().title("Pinned").build();
    let col_a = gtk::ColumnViewColumn::builder().title("A").build();
    let col_b = gtk::ColumnViewColumn::builder().title("B").build();

    view.append_column(&pinned_col);
    view.append_column(&col_a);
    view.append_column(&col_b);

    let _ = PinnedColumn::install(&view, "pinned", &pinned_col.clone());
    assert_eq!(PinnedColumn::<&str>::clamp_target_index(0), 1);
    assert_eq!(PinnedColumn::<&str>::clamp_target_index(2), 2);

    view.insert_column(2, &pinned_col);
    drain_idle();
    assert_eq!(
        view.columns()
            .item(0)
            .and_downcast::<gtk::ColumnViewColumn>(),
        Some(pinned_col.clone())
    );

    view.insert_column(0, &col_b);
    drain_idle();
    assert_eq!(
        view.columns()
            .item(0)
            .and_downcast::<gtk::ColumnViewColumn>(),
        Some(pinned_col.clone())
    );

    view.remove_column(&pinned_col);
    drain_idle();
    assert_eq!(
        view.columns()
            .item(0)
            .and_downcast::<gtk::ColumnViewColumn>(),
        Some(pinned_col.clone())
    );

    pinned_col.set_visible(false);
    assert!(pinned_col.is_visible());
}

fn test_flat_column_zero_unlocked_and_multi_selection() {
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::new("one", None));
    root.append(&TestNode::new("two", None));
    root.append(&TestNode::new("three", None));

    let table =
        TreeTable::with_selection(root, TableMode::Flat, SelectionMode::Multi, make_specs());
    assert!(!table.has_pinned_column());

    table.apply_config(&TableConfig {
        column_order: vec!["extra".to_owned(), "name".to_owned()],
        hidden_columns: vec!["name".to_owned()],
        sort_column: None,
        sort_ascending: true,
        ..Default::default()
    });
    let entries = table.columns();
    assert_eq!(entries[0].id, "extra");
    assert_eq!(entries[1].id, "name");
    assert!(!entries[1].column.is_visible());

    table.selection().select_item(0, false);
    table.selection().select_item(2, false);
    let selected_names: Vec<String> = table
        .selected_items()
        .into_iter()
        .map(|node| node.name())
        .collect();
    assert_eq!(selected_names, vec!["one", "three"]);
    assert_eq!(table.selected_item().unwrap().name(), "one");
}

fn test_live_store_mutations_and_empty_branches() {
    let children = gio::ListStore::new::<TestNode>();
    let branch = TestNode::new("branch", Some(children.clone()));
    let root = gio::ListStore::new::<TestNode>();
    root.append(&branch);

    let view = gtk::ColumnView::new(None::<gtk::SelectionModel>);
    let selection = bind_model::<TestNode>(
        &view,
        root.clone(),
        TableMode::Tree {
            children: Box::new(|node| node.children().map(|s| s.upcast())),
        },
        SelectionMode::Single,
    );

    let row = model_item(&selection, 0)
        .and_downcast::<gtk::TreeListRow>()
        .expect("branch row");
    row.set_expanded(true);
    drain_idle();
    assert_eq!(selection.n_items(), 1);

    children.append(&TestNode::new("c1", None));
    children.append(&TestNode::new("c2", None));
    drain_idle();
    assert_eq!(selection.n_items(), 3);

    children.remove_all();
    drain_idle();
    assert_eq!(selection.n_items(), 1);

    root.remove_all();
    drain_idle();
    assert_eq!(selection.n_items(), 0);
}

fn test_row_id_selection_and_memento_roundtrip() {
    // Two-level tree:
    //   1: "root_a"
    //     10: "sub_a1"
    //       100: "leaf_a1_x"
    //   2: "root_b"
    //     20: "leaf_b1"
    let sub_a1_children = gio::ListStore::new::<TestNode>();
    sub_a1_children.append(&TestNode::with_id(100, "leaf_a1_x", None));

    let root_a_children = gio::ListStore::new::<TestNode>();
    root_a_children.append(&TestNode::with_id(10, "sub_a1", Some(sub_a1_children)));

    let root_b_children = gio::ListStore::new::<TestNode>();
    root_b_children.append(&TestNode::with_id(20, "leaf_b1", None));

    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::with_id(1, "root_a", Some(root_a_children)));
    root.append(&TestNode::with_id(2, "root_b", Some(root_b_children)));

    let make_tree = || {
        TreeTable::with_row_id(
            root.clone(),
            TableMode::Tree {
                children: Box::new(|node: &TestNode| node.children().map(|s| s.upcast())),
            },
            SelectionMode::Multi,
            make_specs(),
            |node: &TestNode| node.id(),
        )
    };

    let source = make_tree();

    // Expand nested path 1 -> 10, resize column 0, hide secondary column, and select rows.
    source.set_expanded_row_ids(&[1, 10]);
    assert_eq!(source.expanded_row_ids(), vec![1, 10]);

    source.columns()[0].column.set_fixed_width(185);
    source.set_column_visible(&"extra".to_owned(), false);

    let matched = source.select_row_ids(&[100, 2]);
    assert_eq!(matched, 2);
    assert_eq!(source.selected_row_ids(), vec![100, 2]);

    // Single-row ID selection replaces prior selection and returns false when missing.
    assert!(source.select_row_id(&10));
    assert_eq!(source.selected_row_ids(), vec![10]);
    assert!(!source.select_row_id(&999_999));
    assert!(source.selected_row_ids().is_empty());

    // Restore multi-selection and capture the full memento.
    assert_eq!(source.select_row_ids(&[100, 2]), 2);
    let mut memento: TableMemento<String, u64> = source.snapshot_memento();
    assert_eq!(memento.column_order, vec!["name", "extra"]);
    assert_eq!(memento.hidden_columns, vec!["extra"]);
    assert_eq!(memento.column_widths, vec![("name".to_owned(), 185)]);
    assert_eq!(memento.expanded_rows, vec![1, 10]);
    assert_eq!(memento.selected_rows, vec![100, 2]);

    // Tamper with column order & hidden columns to verify pin enforcement on restore.
    memento.column_order = vec!["extra".to_owned(), "name".to_owned()];
    memento.hidden_columns.push("name".to_owned());
    memento.hadjustment = 12.0;
    memento.vadjustment = 24.0;

    let restored = make_tree();
    assert!(restored.expanded_row_ids().is_empty());
    assert!(restored.selected_row_ids().is_empty());
    assert_eq!(restored.columns()[0].column.fixed_width(), -1);

    restored.apply_memento(&memento);
    drain_idle();

    let entries = restored.columns();
    assert_eq!(entries[0].id, "name");
    assert!(entries[0].column.is_visible());
    assert_eq!(entries[0].column.fixed_width(), 185);
    assert_eq!(entries[1].id, "extra");
    assert!(!entries[1].column.is_visible());
    assert_eq!(entries[1].column.fixed_width(), -1);

    assert_eq!(restored.expanded_row_ids(), vec![1, 10]);
    assert_eq!(restored.selected_row_ids(), vec![100, 2]);

    if let Some(hadj) = restored.widget().hadjustment() {
        assert_eq!(hadj.value(), 0.0);
    }
    if let Some(vadj) = restored.widget().vadjustment() {
        assert_eq!(vadj.value(), 0.0);
    }
}

fn main() {
    gtk::init().expect("GTK initialization failed (run under xvfb-run)");
    test_flat_vs_tree_extraction();
    test_per_level_tree_sorting();
    test_index_zero_pin_enforcement();
    test_flat_column_zero_unlocked_and_multi_selection();
    test_live_store_mutations_and_empty_branches();
    test_row_id_selection_and_memento_roundtrip();
    println!("gtk_widget integration tests passed");
}

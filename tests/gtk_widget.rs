//! Headless GTK Integration Tests (`tests/` + `xvfb-run`).
//!
//! GTK 4 requires main-thread initialization (`gtk::init()`) and rejects
//! initializing GTK on multiple parallel test threads. Configure this
//! integration test binary with `harness = false` in `Cargo.toml` so
//! everything executes on the main thread, and drain pending
//! `glib::idle_add_local_once` callbacks using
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
//!
//! Covered widget invariants:
//! - `Flat` vs `Tree` model pipeline and `extract_item` unwrapping.
//! - Per-level sorting in `Tree` mode via `gtk::TreeListRowSorter`.
//! - Index-`0` pin enforcement across reordering, removal, and visibility.
//! - Live store mutations, empty branches (`0 -> 2 -> 0`), and empty roots.

use std::cell::RefCell;

use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use tree_table::{
    model::{bind_model, extract_item},
    pin::PinnedColumn,
    spec::TableMode,
};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct TestNode {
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
            use std::sync::OnceLock;
            static PROPERTIES: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
            PROPERTIES.get_or_init(|| vec![glib::ParamSpecString::builder("name").build()])
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            match pspec.name() {
                "name" => self.name.borrow().to_value(),
                other => unimplemented!("unknown property: {other}"),
            }
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            match pspec.name() {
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
        let node: Self = glib::Object::builder().property("name", name).build();
        *node.imp().children.borrow_mut() = children;
        node
    }

    fn name(&self) -> String {
        self.property("name")
    }

    fn children(&self) -> Option<gio::ListStore> {
        self.imp().children.borrow().clone()
    }
}

fn drain_main_context() {
    let ctx = glib::MainContext::default();
    while ctx.iteration(false) {}
}

fn make_name_sorter() -> gtk::StringSorter {
    let expr = gtk::PropertyExpression::new(TestNode::static_type(), gtk::Expression::NONE, "name");
    gtk::StringSorter::new(Some(expr))
}

fn make_test_view() -> (gtk::ColumnView, gtk::ColumnViewColumn, gtk::ColumnViewColumn, PinnedColumn) {
    let view = gtk::ColumnView::builder().reorderable(true).build();
    let pinned_col = gtk::ColumnViewColumn::builder()
        .title("Name")
        .sorter(&make_name_sorter())
        .build();
    let second_col = gtk::ColumnViewColumn::builder().title("Kind").build();
    let third_col = gtk::ColumnViewColumn::builder().title("Extra").build();

    view.append_column(&pinned_col);
    view.append_column(&second_col);
    view.append_column(&third_col);

    let pin = PinnedColumn::install(&view, "name", pinned_col.clone());
    (view, pinned_col, second_col, pin)
}

fn test_flat_and_tree_extract_item() {
    let (flat_view, _, _, _) = make_test_view();
    let flat_root = gio::ListStore::new::<TestNode>();
    flat_root.append(&TestNode::new("Alpha", None));
    let flat_sel = bind_model::<TestNode>(&flat_view, flat_root, TableMode::Flat);
    let flat_obj = flat_sel.item(0).expect("flat row 0 must exist");
    assert_eq!(extract_item::<TestNode>(&flat_obj).map(|n| n.name()).as_deref(), Some("Alpha"));

    let (tree_view, _, _, _) = make_test_view();
    let tree_root = gio::ListStore::new::<TestNode>();
    tree_root.append(&TestNode::new("Root", None));
    let tree_sel = bind_model::<TestNode>(
        &tree_view,
        tree_root,
        TableMode::Tree {
            children: Box::new(|node| node.children().map(|s| s.upcast())),
        },
    );
    let tree_obj = tree_sel.item(0).expect("tree row 0 must exist");
    assert!(tree_obj.is::<gtk::TreeListRow>());
    assert_eq!(extract_item::<TestNode>(&tree_obj).map(|n| n.name()).as_deref(), Some("Root"));
}

fn test_tree_per_level_sorting() {
    let (view, pinned_col, _, _) = make_test_view();
    let children_b = gio::ListStore::new::<TestNode>();
    children_b.append(&TestNode::new("z-leaf", None));
    children_b.append(&TestNode::new("a-leaf", None));

    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::new("B-parent", Some(children_b)));
    root.append(&TestNode::new("A-parent", None));

    let selection = bind_model::<TestNode>(
        &view,
        root,
        TableMode::Tree {
            children: Box::new(|node| node.children().map(|s| s.upcast())),
        },
    );

    view.sort_by_column(Some(&pinned_col), gtk::SortType::Ascending);
    drain_main_context();

    let first_root = selection
        .item(0)
        .and_then(|o| extract_item::<TestNode>(&o))
        .expect("first root must exist");
    let second_row = selection
        .item(1)
        .and_downcast::<gtk::TreeListRow>()
        .expect("second root row must exist");
    assert_eq!(first_root.name(), "A-parent");
    assert_eq!(
        second_row.item().and_downcast::<TestNode>().map(|n| n.name()).as_deref(),
        Some("B-parent")
    );

    second_row.set_expanded(true);
    drain_main_context();

    let first_child = selection
        .item(2)
        .and_then(|o| extract_item::<TestNode>(&o))
        .expect("first child must exist");
    let second_child = selection
        .item(3)
        .and_then(|o| extract_item::<TestNode>(&o))
        .expect("second child must exist");
    assert_eq!(first_child.name(), "a-leaf");
    assert_eq!(second_child.name(), "z-leaf");
}

fn test_index_zero_pin_enforcement() {
    let (view, pinned_col, second_col, pin) = make_test_view();
    let cols = view.columns();

    // Move pinned column right.
    view.insert_column(2, &pinned_col);
    drain_main_context();
    assert_eq!(cols.item(0).and_downcast::<gtk::ColumnViewColumn>(), Some(pinned_col.clone()));

    // Move secondary column ahead of index 0.
    view.insert_column(0, &second_col);
    drain_main_context();
    assert_eq!(cols.item(0).and_downcast::<gtk::ColumnViewColumn>(), Some(pinned_col.clone()));

    // Remove pinned column and ensure it is re-inserted at index 0.
    view.remove_column(&pinned_col);
    drain_main_context();
    assert_eq!(cols.item(0).and_downcast::<gtk::ColumnViewColumn>(), Some(pinned_col.clone()));

    // Attempt to hide pinned column.
    pinned_col.set_visible(false);
    assert!(pinned_col.is_visible());
    assert_eq!(pin.clamp_target_index(0), 1);
}

fn test_live_store_mutations_and_empty_branches() {
    let (view, _, _, _) = make_test_view();
    let branch_store = gio::ListStore::new::<TestNode>();
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::new("Branch", Some(branch_store.clone())));

    let selection = bind_model::<TestNode>(
        &view,
        root.clone(),
        TableMode::Tree {
            children: Box::new(|node| node.children().map(|s| s.upcast())),
        },
    );

    let branch_row = selection
        .item(0)
        .and_downcast::<gtk::TreeListRow>()
        .expect("branch row must exist");
    branch_row.set_expanded(true);
    drain_main_context();
    assert_eq!(selection.n_items(), 1);

    // Transition 0 -> 2 -> 0 children.
    branch_store.append(&TestNode::new("Child 1", None));
    branch_store.append(&TestNode::new("Child 2", None));
    drain_main_context();
    assert_eq!(selection.n_items(), 3);

    branch_store.remove_all();
    drain_main_context();
    assert_eq!(selection.n_items(), 1);

    // Clear root store completely.
    root.remove_all();
    drain_main_context();
    assert_eq!(selection.n_items(), 0);
}

fn main() {
    gtk::init().expect("failed to initialize GTK 4 (run under xvfb-run)");

    test_flat_and_tree_extract_item();
    test_tree_per_level_sorting();
    test_index_zero_pin_enforcement();
    test_live_store_mutations_and_empty_branches();
}

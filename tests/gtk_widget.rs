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

/// Iterate the main context until `pred` holds or `timeout` elapses.
/// Needed for the `timeout_add_local_once` scroll-restore polling, which
/// `drain_idle` (non-blocking iterations only) cannot drive.
fn wait_until<F: FnMut() -> bool>(mut pred: F, timeout: std::time::Duration) -> bool {
    let ctx = glib::MainContext::default();
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if pred() {
            return true;
        }
        ctx.iteration(true);
    }
    pred()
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

fn make_col(id: &str, title: &str, expand: bool) -> ColumnSpec<TestNode> {
    ColumnSpec::new(
        id,
        title,
        || gtk::Label::new(None).upcast(),
        |w, node: &TestNode| {
            if let Some(label) = w.downcast_ref::<gtk::Label>() {
                label.set_label(&node.name());
            }
        },
        None,
    )
    .expand(expand)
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
    root_b_children.append(&TestNode::with_id(21, "leaf_b2", None));
    root_b_children.append(&TestNode::with_id(22, "leaf_b3", None));
    root_b_children.append(&TestNode::with_id(23, "leaf_b4", None));
    root_b_children.append(&TestNode::with_id(24, "leaf_b5", None));
    root_b_children.append(&TestNode::with_id(25, "leaf_b6", None));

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

    // Present the restored view in a small window so GTK allocates it and
    // reports a real `page_size` (and the content overflows, so the saved
    // offsets are reachable); the scroll restore polls until then.
    let scroller = gtk::ScrolledWindow::builder()
        .min_content_width(120)
        .max_content_width(120)
        .min_content_height(120)
        .max_content_height(120)
        .child(restored.widget())
        .build();
    scroller.set_propagate_natural_width(false);
    scroller.set_propagate_natural_height(false);
    let holder = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    holder.append(&scroller);
    let win = gtk::Window::builder()
        .default_width(120)
        .default_height(120)
        .resizable(false)
        .child(&holder)
        .build();
    win.present();
    // The restored column 0 is fixed at 185px, wider than the 120px window,
    // so `upper - page_size` exceeds the saved 12.0 and the restore is
    // reachable. Wait for that overflow before polling the value.
    wait_until(
        || {
            restored.widget().hadjustment().is_some_and(|adj| {
                adj.page_size() > 0.0 && adj.upper() - adj.page_size() > 12.0
            })
        },
        std::time::Duration::from_secs(3),
    );
    let restored_h = wait_until(
        || {
            restored
                .widget()
                .hadjustment()
                .is_some_and(|adj| adj.value() == 12.0)
        },
        std::time::Duration::from_secs(3),
    );
    let restored_v = wait_until(
        || {
            restored
                .widget()
                .vadjustment()
                .is_some_and(|adj| adj.value() == 24.0)
        },
        std::time::Duration::from_secs(3),
    );
    win.close();

    let entries = restored.columns();
    assert_eq!(entries[0].id, "name");
    assert!(entries[0].column.is_visible());
    assert_eq!(entries[0].column.fixed_width(), 185);
    assert_eq!(entries[1].id, "extra");
    assert!(!entries[1].column.is_visible());
    assert_eq!(entries[1].column.fixed_width(), -1);

    assert_eq!(restored.expanded_row_ids(), vec![1, 10]);
    assert_eq!(restored.selected_row_ids(), vec![100, 2]);

    assert!(restored_h, "hadjustment should restore to 12.0");
    assert!(restored_v, "vadjustment should restore to 24.0");
}

fn test_scroll_restore_clamps_to_allocated_page() {
    // Regression: restoring a large `hadjustment` before allocation used to
    // set the value to the full content width (1575.0) because `page_size`
    // was still 0. After allocation in a narrow window the value must be
    // clamped to `upper - page_size`.
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::new("alpha", None));
    let table = TreeTable::with_selection(
        root,
        TableMode::Flat,
        SelectionMode::Single,
        vec![
            make_col("name", "Name", false).initial_width(900),
            make_col("extra", "Extra", true).initial_width(675),
        ],
    );
    let mut memento = table.snapshot_memento();
    memento.hadjustment = 1575.0;
    memento.vadjustment = 0.0;

    table.apply_memento(&memento);

    let win = gtk::Window::builder()
        .default_width(200)
        .default_height(200)
        .child(table.widget())
        .build();
    win.present();
    let clamped = wait_until(
        || {
            table.widget().hadjustment().is_some_and(|adj| {
                adj.page_size() > 0.0 && adj.value() <= (adj.upper() - adj.page_size()) + 0.5
            })
        },
        std::time::Duration::from_secs(3),
    );
    win.close();
    assert!(clamped, "hadjustment should clamp to upper - page_size");
    let hadj = table.widget().hadjustment().expect("hadjustment");
    assert!(hadj.value() < 1575.0, "value must not stay at raw target");
    assert!(hadj.value() <= (hadj.upper() - hadj.page_size()) + 0.5);
}

fn test_expand_no_horizontal_overflow_with_capped_labels() {
    // `width_chars` alone is a *floor*: a column's natural width follows the
    // longest cell text, and `expand` only distributes surplus space. Capping
    // `max_width_chars` is what lets columns shrink to fit the pane.
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::new(
        "a_very_long_item_name_that_would_overflow_the_window",
        None,
    ));
    root.append(&TestNode::new(
        "another_extremely_long_item_name_for_overflow_testing",
        None,
    ));

    fn capped_label() -> gtk::Widget {
        gtk::Label::builder()
            .width_chars(6)
            .max_width_chars(6)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build()
            .upcast()
    }
    let specs: Vec<ColumnSpec<TestNode>> = vec![
        ColumnSpec::new(
            "name",
            "Name",
            capped_label,
            |w, node: &TestNode| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&node.name());
                }
            },
            None,
        ),
        ColumnSpec::new(
            "extra",
            "Extra",
            capped_label,
            |w, node: &TestNode| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&format!("extra-{}", node.name()));
                }
            },
            None,
        ),
    ];
    let table = TreeTable::with_selection(
        root,
        TableMode::Flat,
        SelectionMode::Single,
        specs,
    );
    let win = gtk::Window::builder()
        .default_width(980)
        .default_height(560)
        .child(table.widget())
        .build();
    win.present();
    drain_idle();

    let view = table.widget();
    println!(
        "expand probe: allocated={} hadj upper={:?} page_size={:?}",
        view.width(),
        view.hadjustment().map(|a| a.upper()),
        view.hadjustment().map(|a| a.page_size()),
    );
    assert!(view.width() <= 980, "view allocated wider than window");
    if let Some(hadj) = view.hadjustment() {
        assert!(
            hadj.upper() <= hadj.page_size() + 0.5,
            "horizontal overflow in Expand: upper={} page_size={}",
            hadj.upper(),
            hadj.page_size()
        );
    }
    win.close();
}

fn test_link_cell_grows_with_column_and_ellipsizes_when_narrow() {
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::with_id(7, "target_item_with_a_long_name", None));
    let specs: Vec<ColumnSpec<TestNode>> = vec![
        ColumnSpec::link(
            "link",
            "Link",
            0.0,
            12,
            |node: &TestNode| node.name(),
            |_| {},
            None,
        )
        .initial_width(40),
        make_col("extra", "Extra", true).initial_width(400),
    ];
    let table = TreeTable::with_row_id(
        root,
        TableMode::Flat,
        SelectionMode::Single,
        specs,
        |node: &TestNode| node.id(),
    );
    let win = gtk::Window::builder()
        .default_width(600)
        .default_height(200)
        .child(table.widget())
        .build();
    win.present();
    drain_idle();

    fn find_button(w: &gtk::Widget) -> Option<gtk::Button> {
        if let Some(btn) = w.downcast_ref::<gtk::Button>()
            && btn.has_css_class("link")
        {
            return Some(btn.clone());
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            if let Some(found) = find_button(&c) {
                return Some(found);
            }
            child = c.next_sibling();
        }
        None
    }
    let link_btn = find_button(table.widget().upcast_ref()).expect("bound LinkCell button");
    let label = link_btn
        .child()
        .and_downcast::<gtk::Label>()
        .expect("LinkCell child label");
    // Input 12 must be clamped to the 4..=8 minimum-width range, but natural
    // width must not be capped there or a wide column could never show the
    // full text.
    assert_eq!(label.width_chars(), 8);
    assert_eq!(label.max_width_chars(), -1);
    assert!(
        label.layout().is_ellipsized(),
        "narrow column should ellipsize long link text"
    );

    table.columns()[0].column.set_fixed_width(400);
    assert!(
        wait_until(
            || !label.layout().is_ellipsized(),
            std::time::Duration::from_secs(2)
        ),
        "widening the column should reveal the full link text"
    );
    win.close();
}

fn test_table_width_expand_and_fixed() {
    use tree_table::TableWidth;

    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::new("alpha", None));
    let table = TreeTable::with_selection(
        root,
        TableMode::Flat,
        SelectionMode::Single,
        vec![make_col("name", "Name", false), make_col("extra", "Extra", true)],
    );

    // Fresh tables start in Expand: only the spec-flagged column expands,
    // the view fills the pane, and no column is force-expanded.
    assert_eq!(table.table_width(), TableWidth::Expand);
    assert!(table.widget().hexpands());
    assert_eq!(table.widget().halign(), gtk::Align::Fill);
    let cols = table.columns();
    assert!(!cols[0].column.expands(), "spec expand (false) is honoured");
    assert!(cols[1].column.expands(), "spec expand (true) is honoured");

    // A user-resized (fixed_width) column must not be force-expanded.
    cols[0].column.set_fixed_width(185);
    table.set_table_width(TableWidth::Fixed(560));
    assert_eq!(table.table_width(), TableWidth::Fixed(560));
    assert!(!table.widget().hexpands());
    assert_eq!(table.widget().halign(), gtk::Align::Start);
    assert_eq!(table.widget().width_request(), 560);
    let cols = table.columns();
    assert!(!cols[0].column.expands(), "Fixed restores spec expand (false)");
    assert!(cols[1].column.expands(), "Fixed restores spec expand (true)");

    table.set_table_width(TableWidth::Expand);
    let cols = table.columns();
    assert!(!cols[0].column.expands(), "fixed_width column stays non-expanding");
    assert!(cols[1].column.expands());
}

fn test_initial_widths_and_memento_roundtrip() {
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::new("alpha", None));
    let table = TreeTable::with_selection(
        root,
        TableMode::Flat,
        SelectionMode::Single,
        vec![
            make_col("name", "Name", false).initial_width(180),
            make_col("extra", "Extra", true).initial_width(120),
        ],
    );

    // Initial widths are applied as fixed_width baselines at construction.
    let cols = table.columns();
    assert_eq!(cols[0].column.fixed_width(), 180);
    assert_eq!(cols[1].column.fixed_width(), 120);
    // Sole-expander rule: only the spec-flagged column expands.
    assert!(!cols[0].column.expands());
    assert!(cols[1].column.expands());

    // Snapshot -> apply on a fresh table round-trips widths and expander.
    let memento = table.snapshot_memento();
    let root2 = gio::ListStore::new::<TestNode>();
    root2.append(&TestNode::new("beta", None));
    let table2 = TreeTable::with_selection(
        root2,
        TableMode::Flat,
        SelectionMode::Single,
        vec![make_col("name", "Name", false), make_col("extra", "Extra", true)],
    );
    table2.apply_memento(&memento);
    let cols = table2.columns();
    assert_eq!(cols[0].column.fixed_width(), 180);
    assert_eq!(cols[1].column.fixed_width(), 120);
    assert!(!cols[0].column.expands());
    assert!(cols[1].column.expands(), "sole expander survives restore");
}

fn test_row_activation_and_link_column() {
    use std::rc::Rc;

    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::with_id(42, "target_item", None));

    let activated_id = Rc::new(Cell::new(0_u64));
    let link_clicked_id = Rc::new(Cell::new(0_u64));

    let link_clicked_clone = Rc::clone(&link_clicked_id);
    let specs = vec![
        make_col("name", "Name", false),
        ColumnSpec::link(
            "link",
            "Link",
            0.0,
            12,
            |node: &TestNode| node.name(),
            move |node: &TestNode| {
                link_clicked_clone.set(node.id());
            },
            None,
        ),
    ];

    let table = TreeTable::with_row_id(
        root,
        TableMode::Flat,
        SelectionMode::Single,
        specs,
        |node: &TestNode| node.id(),
    );

    let activated_clone = Rc::clone(&activated_id);
    table.connect_row_activated(move |node: &TestNode| {
        activated_clone.set(node.id());
    });

    // Simulate row activation (`activate` signal emitted on row double-click / Enter).
    table.widget().emit_by_name::<()>("activate", &[&0_u32]);
    assert_eq!(activated_id.get(), 42);

    // Mount in a window briefly so GTK realizes row 0 and binds the LinkCell button.
    let win = gtk::Window::builder().child(table.widget()).build();
    win.present();
    drain_idle();

    fn find_button(w: &gtk::Widget) -> Option<gtk::Button> {
        if let Some(btn) = w.downcast_ref::<gtk::Button>()
            && btn.has_css_class("link")
        {
            return Some(btn.clone());
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            if let Some(found) = find_button(&c) {
                return Some(found);
            }
            child = c.next_sibling();
        }
        None
    }

    let link_btn = find_button(table.widget().upcast_ref()).expect("bound LinkCell button");
    link_btn.emit_clicked();
    assert_eq!(link_clicked_id.get(), 42);
    win.close();
}

fn main() {
    gtk::init().expect("GTK initialization failed (run under xvfb-run)");
    test_flat_vs_tree_extraction();
    test_per_level_tree_sorting();
    test_index_zero_pin_enforcement();
    test_flat_column_zero_unlocked_and_multi_selection();
    test_live_store_mutations_and_empty_branches();
    test_row_id_selection_and_memento_roundtrip();
    test_scroll_restore_clamps_to_allocated_page();
    test_row_activation_and_link_column();
    test_table_width_expand_and_fixed();
    test_initial_widths_and_memento_roundtrip();
    test_expand_no_horizontal_overflow_with_capped_labels();
    test_link_cell_grows_with_column_and_ellipsizes_when_narrow();
    println!("gtk_widget integration tests passed");
}

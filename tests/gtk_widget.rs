//! Headless GTK integration tests for `gtk4-tree-table`.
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
//! The test binary re-executes itself under ``xvfb-run -a`` when Xvfb is
//! available, so plain ``cargo test --test gtk_widget`` runs headlessly on a
//! virtual display. If ``xvfb-run`` is unavailable, it falls back to the current
//! ``DISPLAY``; explicit wrapping still works too:
//!
//! ```bash
//! G_DEBUG=fatal-criticals xvfb-run -a cargo test --test gtk_widget
//! ```

// Test-only FFI helpers emit and look up GObject signals directly.
#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use gtk4_tree_table::model::{bind_model, extract_item};
use gtk4_tree_table::pin::PinnedColumn;
use gtk4_tree_table::{
    ColumnSpec, ContextMenu, ContextMenuTarget, RowId, SelectionMode, TableConfig, TableMemento,
    TableMode, TreeTable, ignore_search_highlight,
};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct TestNode {
        pub id: Cell<u64>,
        pub name: RefCell<String>,
        pub kind: RefCell<String>,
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
                    glib::ParamSpecString::builder("kind").build(),
                ]
            })
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            match pspec.name() {
                "id" => self.id.get().to_value(),
                "name" => self.name.borrow().to_value(),
                "kind" => self.kind.borrow().to_value(),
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
                "kind" => {
                    *self.kind.borrow_mut() = value.get().expect("kind must be a String");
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
        Self::with_kind(id, name, "", children)
    }

    fn with_kind(id: u64, name: &str, kind: &str, children: Option<gio::ListStore>) -> Self {
        let obj: Self = glib::Object::builder()
            .property("id", id)
            .property("name", name)
            .property("kind", kind)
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
        .sorter(gtk::StringSorter::new(Some(name_expr)))
        .search_text(|node: &TestNode| node.name()),
        ColumnSpec::new(
            "extra",
            "Extra",
            || gtk::Label::new(None).upcast(),
            |w, node: &TestNode| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&node.kind());
                }
            },
            Some(Box::new(move |_item: &TestNode| "extra".to_owned())),
        )
        .search_text(|node: &TestNode| node.kind()),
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

fn visible_names<R: RowId>(table: &TreeTable<TestNode, String, R>) -> Vec<String> {
    let list = table.selection().upcast_ref::<gio::ListModel>();
    let n = gio::prelude::ListModelExt::n_items(list);
    let mut names = Vec::new();
    for pos in 0..n {
        let Some(obj) = model_item(list, pos) else {
            continue;
        };
        if let Some(item) = extract_item::<TestNode>(&obj) {
            names.push(item.name());
        }
    }
    names
}

fn collect_labels(widget: &gtk::Widget, out: &mut Vec<gtk::Label>) {
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        out.push(label.clone());
    }
    let mut child = widget.first_child();
    while let Some(current) = child {
        collect_labels(&current, out);
        child = current.next_sibling();
    }
}

fn labels_in(widget: &gtk::Widget) -> Vec<gtk::Label> {
    let mut labels = Vec::new();
    collect_labels(widget, &mut labels);
    labels
}

fn bold_ranges(label: &gtk::Label) -> Vec<(u32, u32)> {
    let Some(attrs) = label.attributes() else {
        return Vec::new();
    };
    let mut ranges = Vec::new();
    let mut iter = attrs.iterator();
    loop {
        for attr in iter.attrs() {
            if let Some(weight) = attr.downcast_ref::<gtk::pango::AttrInt>()
                && weight.type_() == gtk::pango::AttrType::Weight
                && weight.value() == 700
            {
                ranges.push((attr.start_index(), attr.end_index()));
            }
        }
        if !iter.next_style_change() {
            break;
        }
    }
    ranges.sort();
    ranges.dedup();
    ranges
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
            restored
                .widget()
                .hadjustment()
                .is_some_and(|adj| adj.page_size() > 0.0 && adj.upper() - adj.page_size() > 12.0)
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

fn test_single_selection_tree_memento_restore_and_clear() {
    let children = gio::ListStore::new::<TestNode>();
    children.append(&TestNode::with_id(10, "child_a", None));
    children.append(&TestNode::with_id(11, "child_b", None));
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::with_id(1, "branch", Some(children)));
    root.append(&TestNode::with_id(2, "leaf", None));

    let make_tree = || {
        TreeTable::with_row_id(
            root.clone(),
            TableMode::Tree {
                children: Box::new(|node: &TestNode| node.children().map(|s| s.upcast())),
            },
            SelectionMode::Single,
            make_specs(),
            |node: &TestNode| node.id(),
        )
    };

    let source = make_tree();
    assert!(
        source.selected_row_ids().is_empty(),
        "single selection should start empty"
    );
    source.set_expanded_row_ids(&[1]);
    assert!(source.select_row_id(&11));
    assert_eq!(source.selected_row_ids(), vec![11]);

    // `select_row_ids` must drive SingleSelection through `select_item`:
    // GtkSingleSelection does not implement `set_selection`.
    assert_eq!(source.select_row_ids(&[10]), 1);
    assert_eq!(source.selected_row_ids(), vec![10]);

    let memento = source.snapshot_memento();
    assert_eq!(memento.expanded_rows, vec![1]);
    assert_eq!(memento.selected_rows, vec![10]);

    let restored = make_tree();
    restored.apply_memento(&memento);
    assert_eq!(restored.expanded_row_ids(), vec![1]);
    assert_eq!(restored.selected_row_ids(), vec![10]);

    // An empty selection in a memento clears a SingleSelection.
    let mut empty = memento.clone();
    empty.selected_rows.clear();
    restored.apply_memento(&empty);
    assert!(restored.selected_row_ids().is_empty());

    // Missing IDs clear as documented.
    assert!(restored.select_row_id(&10));
    assert!(!restored.select_row_id(&999));
    assert!(restored.selected_row_ids().is_empty());
}

fn test_tree_vertical_scroll_restore_after_expansion() {
    let children = gio::ListStore::new::<TestNode>();
    for i in 0..40_u64 {
        children.append(&TestNode::with_id(100 + i, &format!("child-{i}"), None));
    }
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::with_id(1, "branch", Some(children)));

    let table = TreeTable::with_row_id(
        root,
        TableMode::Tree {
            children: Box::new(|node: &TestNode| node.children().map(|s| s.upcast())),
        },
        SelectionMode::Single,
        make_specs(),
        |node: &TestNode| node.id(),
    );

    let scroller = gtk::ScrolledWindow::builder()
        .min_content_width(200)
        .max_content_width(200)
        .min_content_height(160)
        .max_content_height(160)
        .child(table.widget())
        .build();
    scroller.set_propagate_natural_width(false);
    scroller.set_propagate_natural_height(false);
    let win = gtk::Window::builder()
        .default_width(200)
        .default_height(160)
        .resizable(false)
        .child(&scroller)
        .build();
    win.present();
    drain_idle();

    table.set_expanded_row_ids(&[1]);
    drain_idle();
    let vadj = table.widget().vadjustment().expect("vadjustment");
    wait_until(
        || vadj.page_size() > 0.0 && vadj.upper() - vadj.page_size() > 200.0,
        std::time::Duration::from_secs(3),
    );
    vadj.set_value(120.0);
    drain_idle();
    let target = vadj.value();
    assert!(
        (target - 120.0).abs() < 1.0,
        "target should be well down the tree: {target}"
    );
    let memento = table.snapshot_memento();
    assert_eq!(memento.expanded_rows, vec![1]);

    // Restore into the same realized table after collapsing its only branch.
    // When `apply_memento` expands the branch the view's adjustment still
    // reports the collapsed upper until layout runs, so restoration must not
    // clamp against that stale upper and stop.
    table.set_expanded_row_ids(&[]);
    table.widget().vadjustment().unwrap().set_value(0.0);
    assert!(
        wait_until(
            || vadj.upper() - vadj.page_size() < 1.0,
            std::time::Duration::from_secs(3),
        ),
        "collapsed tree should shrink its vertical extent before restore"
    );
    table.apply_memento(&memento);

    let restored = wait_until(
        || {
            table
                .widget()
                .vadjustment()
                .is_some_and(|adj| (adj.value() - target).abs() < 1.0)
        },
        std::time::Duration::from_secs(3),
    );
    if !restored {
        let adj = table.widget().vadjustment().expect("vadjustment");
        eprintln!(
            "tree scroll restore failed: target={target} value={} upper={} page={}",
            adj.value(),
            adj.upper(),
            adj.page_size()
        );
    }
    assert!(restored, "tree vertical scroll should restore to {target}");
    win.close();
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
    let table = TreeTable::with_selection(root, TableMode::Flat, SelectionMode::Single, specs);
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

fn test_expanded_child_labels_not_ellipsized() {
    // Regression: capping `max_width_chars` to the same small value as
    // `width_chars` allocated expanded-row labels only that capped width,
    // so long child names were ellipsized even in a wide column while their
    // parents' short names fit. Leave `max_width_chars` unset and give the
    // column an `initial_width` baseline instead.
    let children = gio::ListStore::new::<TestNode>();
    children.append(&TestNode::with_id(
        2,
        "a_very_long_child_item_name_that_exceeds_the_cap",
        None,
    ));
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::with_id(1, "short_parent", Some(children)));

    let specs: Vec<ColumnSpec<TestNode>> = vec![
        ColumnSpec::new(
            "name",
            "Name",
            || {
                gtk::Label::builder()
                    .width_chars(6)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .build()
                    .upcast()
            },
            |w, node: &TestNode| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&node.name());
                }
            },
            None,
        )
        .initial_width(180),
    ];
    let table = TreeTable::with_row_id(
        root,
        TableMode::Tree {
            children: Box::new(|node: &TestNode| node.children().map(|s| s.upcast())),
        },
        SelectionMode::Single,
        specs,
        |node: &TestNode| node.id(),
    );
    let window = gtk::Window::builder()
        .default_width(980)
        .default_height(400)
        .child(table.widget())
        .build();
    window.present();
    drain_idle();

    // Expand the parent branch, then wait for the child cell to realize.
    let selection = table.selection().upcast_ref::<gio::ListModel>();
    let first = model_item(selection, 0)
        .and_downcast::<gtk::TreeListRow>()
        .expect("row 0");
    first.set_expanded(true);
    assert!(
        wait_until(
            || labels_in(table.widget().upcast_ref::<gtk::Widget>())
                .iter()
                .any(|l| {
                    l.label() == "a_very_long_child_item_name_that_exceeds_the_cap" && l.width() > 0
                }),
            std::time::Duration::from_secs(2),
        ),
        "expanded child label should be realized with an allocation"
    );

    let labels = labels_in(table.widget().upcast_ref::<gtk::Widget>());
    let child = labels
        .iter()
        .find(|l| l.label() == "a_very_long_child_item_name_that_exceeds_the_cap")
        .expect("child label present");
    assert!(
        !child.layout().is_ellipsized(),
        "expanded child label should show its full text, not ellipsized"
    );
    window.close();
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
    use gtk4_tree_table::TableWidth;

    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::new("alpha", None));
    let table = TreeTable::with_selection(
        root,
        TableMode::Flat,
        SelectionMode::Single,
        vec![
            make_col("name", "Name", false),
            make_col("extra", "Extra", true),
        ],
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
    assert!(
        !cols[0].column.expands(),
        "Fixed restores spec expand (false)"
    );
    assert!(
        cols[1].column.expands(),
        "Fixed restores spec expand (true)"
    );

    table.set_table_width(TableWidth::Expand);
    let cols = table.columns();
    assert!(
        !cols[0].column.expands(),
        "fixed_width column stays non-expanding"
    );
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
        vec![
            make_col("name", "Name", false),
            make_col("extra", "Extra", true),
        ],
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

fn test_flat_search_and_hidden_searchable_column() {
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::with_kind(1, "alpha", "fruit", None));
    root.append(&TestNode::with_kind(2, "beta", "vegetable", None));
    root.append(&TestNode::with_kind(3, "gamma", "fruit", None));

    let specs = make_specs().into_iter().map(|spec| {
        if spec.id == "extra" {
            spec.default_visible(false)
        } else {
            spec
        }
    });
    let table = TreeTable::with_selection(
        root,
        TableMode::Flat,
        SelectionMode::Single,
        specs.collect(),
    );

    assert_eq!(visible_names(&table), vec!["alpha", "beta", "gamma"]);
    assert_eq!(table.search_query(), "");
    assert_eq!(table.search_match_count(), 0);

    // Searchable hidden column still matches.
    table.set_search("  VEG  ");
    assert_eq!(table.search_query(), "VEG");
    assert_eq!(table.search_match_count(), 1);
    assert_eq!(visible_names(&table), vec!["beta"]);

    // Case-insensitive OR across columns.
    table.set_search("ALPHA");
    assert_eq!(visible_names(&table), vec!["alpha"]);
    table.set_search("fruit");
    assert_eq!(table.search_match_count(), 2);
    assert_eq!(visible_names(&table), vec!["alpha", "gamma"]);
    table.set_search("missing");
    assert_eq!(table.search_match_count(), 0);
    assert!(visible_names(&table).is_empty());

    // Empty/whitespace clears and restores every row.
    table.set_search("   ");
    assert_eq!(table.search_query(), "");
    assert_eq!(table.search_match_count(), 0);
    assert_eq!(visible_names(&table), vec!["alpha", "beta", "gamma"]);

    table.set_search("beta");
    assert_eq!(visible_names(&table), vec!["beta"]);
    table.clear_search();
    assert_eq!(visible_names(&table), vec!["alpha", "beta", "gamma"]);
}

fn test_tree_search_ancestors_expansion_and_restore() {
    let sub_a_children = gio::ListStore::new::<TestNode>();
    sub_a_children.append(&TestNode::with_id(100, "Target_Leaf", None));
    let root_a_children = gio::ListStore::new::<TestNode>();
    root_a_children.append(&TestNode::with_id(10, "sub_a", Some(sub_a_children)));
    let root_b_children = gio::ListStore::new::<TestNode>();
    root_b_children.append(&TestNode::with_id(20, "other", None));

    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::with_id(1, "root_a", Some(root_a_children)));
    root.append(&TestNode::with_id(2, "root_b", Some(root_b_children)));

    let table = TreeTable::with_row_id(
        root,
        TableMode::Tree {
            children: Box::new(|node: &TestNode| node.children().map(|s| s.upcast())),
        },
        SelectionMode::Single,
        make_specs(),
        |node: &TestNode| node.id(),
    );

    // User expanded both roots, but not sub_a.
    table.set_expanded_row_ids(&[1, 2]);
    assert_eq!(table.expanded_row_ids(), vec![1, 2]);
    assert_eq!(
        visible_names(&table),
        vec!["root_a", "sub_a", "root_b", "other"]
    );

    table.set_search("target");
    drain_idle();
    assert_eq!(table.search_query(), "target");
    assert_eq!(table.search_match_count(), 1);
    assert_eq!(
        visible_names(&table),
        vec!["root_a", "sub_a", "Target_Leaf"]
    );
    assert!(table.expanded_row_ids().contains(&10));

    table.clear_search();
    assert_eq!(table.search_query(), "");
    assert_eq!(table.search_match_count(), 0);
    assert_eq!(
        visible_names(&table),
        vec!["root_a", "sub_a", "root_b", "other"]
    );
    // root_a was expanded by the user before search; sub_a was opened only for
    // search and must collapse again. root_b was also preserved.
    assert_eq!(table.expanded_row_ids(), vec![1, 2]);

    // Now start with root_a collapsed: search must auto-expand it, and clearing
    // must return it to collapsed while keeping root_b expanded.
    table.set_expanded_row_ids(&[2]);
    assert_eq!(table.expanded_row_ids(), vec![2]);
    table.set_search("Target_Leaf");
    assert_eq!(
        visible_names(&table),
        vec!["root_a", "sub_a", "Target_Leaf"]
    );
    table.clear_search();
    assert_eq!(visible_names(&table), vec!["root_a", "root_b", "other"]);
    assert_eq!(table.expanded_row_ids(), vec![2]);
}

fn test_tree_search_without_row_id_restores_expansion() {
    let sub_children = gio::ListStore::new::<TestNode>();
    sub_children.append(&TestNode::new("needle_leaf", None));
    let branch_children = gio::ListStore::new::<TestNode>();
    branch_children.append(&TestNode::new("sub", Some(sub_children)));
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::new("branch", Some(branch_children)));
    root.append(&TestNode::new("unrelated", None));

    let table = TreeTable::new(
        root,
        TableMode::Tree {
            children: Box::new(|node: &TestNode| node.children().map(|s| s.upcast())),
        },
        make_specs(),
    );
    // Expand only the root branch, leave `sub` collapsed.
    let list = table.selection().upcast_ref::<gio::ListModel>();
    model_item(list, 0)
        .and_downcast::<gtk::TreeListRow>()
        .expect("branch row")
        .set_expanded(true);
    drain_idle();
    assert_eq!(visible_names(&table), vec!["branch", "sub", "unrelated"]);

    table.set_search("needle");
    assert_eq!(visible_names(&table), vec!["branch", "sub", "needle_leaf"]);
    table.clear_search();
    assert_eq!(visible_names(&table), vec!["branch", "sub", "unrelated"]);
}

fn test_live_mutations_while_search_is_active() {
    // Flat root append/remove.
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::new("alpha", None));
    root.append(&TestNode::new("beta", None));
    let flat = TreeTable::with_selection(
        root.clone(),
        TableMode::Flat,
        SelectionMode::Single,
        make_specs(),
    );
    flat.set_search("al");
    assert_eq!(visible_names(&flat), vec!["alpha"]);
    root.append(&TestNode::new("zal", None));
    drain_idle();
    assert_eq!(visible_names(&flat), vec!["alpha", "zal"]);
    assert_eq!(flat.search_match_count(), 2);
    root.remove(0);
    drain_idle();
    assert_eq!(visible_names(&flat), vec!["zal"]);
    assert_eq!(flat.search_match_count(), 1);
    flat.clear_search();
    assert_eq!(visible_names(&flat), vec!["beta", "zal"]);

    // Tree child append/remove re-evaluates ancestor visibility and lazily
    // created child filters.
    let branch_children = gio::ListStore::new::<TestNode>();
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::with_id(
        1,
        "container",
        Some(branch_children.clone()),
    ));
    root.append(&TestNode::with_id(2, "unrelated", None));

    let tree = TreeTable::with_row_id(
        root,
        TableMode::Tree {
            children: Box::new(|node: &TestNode| node.children().map(|s| s.upcast())),
        },
        SelectionMode::Single,
        make_specs(),
        |node: &TestNode| node.id(),
    );

    tree.set_search("needle");
    assert!(visible_names(&tree).is_empty());

    branch_children.append(&TestNode::with_id(10, "needle_one", None));
    drain_idle();
    assert_eq!(visible_names(&tree), vec!["container"]);
    assert_eq!(tree.search_match_count(), 1);

    // Expand the revealed ancestor so the lazily created filtered child model
    // becomes active, then append another matching child live.
    let list = tree.selection().upcast_ref::<gio::ListModel>();
    model_item(list, 0)
        .and_downcast::<gtk::TreeListRow>()
        .expect("container row")
        .set_expanded(true);
    drain_idle();
    assert_eq!(visible_names(&tree), vec!["container", "needle_one"]);
    branch_children.append(&TestNode::with_id(11, "needle_two", None));
    branch_children.append(&TestNode::with_id(12, "skip_me", None));
    drain_idle();
    assert_eq!(
        visible_names(&tree),
        vec!["container", "needle_one", "needle_two"]
    );

    branch_children.remove_all();
    drain_idle();
    assert!(visible_names(&tree).is_empty());
    assert_eq!(tree.search_match_count(), 0);
    tree.clear_search();
    assert_eq!(visible_names(&tree), vec!["container", "unrelated"]);
}

fn test_search_highlights_labels_and_ignores_marked_subtrees() {
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::new("alpha", None));
    root.append(&TestNode::new("beta", None));

    let specs: Vec<ColumnSpec<TestNode>> = vec![
        ColumnSpec::new(
            "name",
            "Name",
            || gtk::Label::new(None).upcast(),
            |w, node: &TestNode| {
                if let Some(label) = w.downcast_ref::<gtk::Label>() {
                    label.set_label(&node.name());
                }
            },
            None,
        )
        .search_text(|node: &TestNode| node.name()),
    ];
    let table = TreeTable::with_selection(root, TableMode::Flat, SelectionMode::Single, specs);
    let win = gtk::Window::builder()
        .default_width(400)
        .default_height(300)
        .child(table.widget())
        .build();
    win.present();
    drain_idle();

    table.set_search("AL");
    drain_idle();
    let labels = labels_in(table.widget().upcast_ref());
    let alpha = labels
        .iter()
        .find(|label| label.label() == "alpha")
        .expect("alpha label");
    assert_eq!(bold_ranges(alpha), vec![(0, 2)]);
    assert!(
        labels
            .iter()
            .all(|label| label.label() != "beta" || bold_ranges(label).is_empty())
    );

    // Query change updates ranges without accumulating old styles.
    table.set_search("ha");
    drain_idle();
    let labels = labels_in(table.widget().upcast_ref());
    let alpha = labels
        .iter()
        .find(|label| label.label() == "alpha")
        .expect("alpha label after query change");
    assert_eq!(bold_ranges(alpha), vec![(3, 5)]);

    // Repeated matches highlight each range.
    table.set_search("a");
    drain_idle();
    let labels = labels_in(table.widget().upcast_ref());
    let alpha = labels
        .iter()
        .find(|label| label.label() == "alpha")
        .expect("alpha label for repeated matches");
    assert_eq!(bold_ranges(alpha), vec![(0, 1), (4, 5)]);

    // Recycled cell now bound to beta must clear stale alpha highlighting.
    table.set_search("beta");
    drain_idle();
    for label in labels_in(table.widget().upcast_ref()) {
        match label.label().as_str() {
            "beta" => assert_eq!(bold_ranges(&label), vec![(0, 4)]),
            "alpha" => assert!(bold_ranges(&label).is_empty()),
            _ => {}
        }
    }

    table.clear_search();
    drain_idle();
    for label in labels_in(table.widget().upcast_ref()) {
        assert!(
            bold_ranges(&label).is_empty(),
            "clearing search must remove highlights from {}",
            label.label()
        );
    }
    win.close();

    // Composite cell: an ignored label/subtree is never highlighted.
    let root2 = gio::ListStore::new::<TestNode>();
    root2.append(&TestNode::new("composite alpha", None));
    let specs2: Vec<ColumnSpec<TestNode>> = vec![
        ColumnSpec::new(
            "composite",
            "Composite",
            || {
                let container = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                let primary = gtk::Label::new(None);
                primary.set_widget_name("primary-label");
                let ignored_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                let ignored = gtk::Label::new(None);
                ignored.set_widget_name("ignored-label");
                ignored_box.append(&ignored);
                ignore_search_highlight(ignored_box.upcast_ref());
                container.append(&primary);
                container.append(&ignored_box);
                container.upcast()
            },
            |w, node: &TestNode| {
                let Some(container) = w.downcast_ref::<gtk::Box>() else {
                    return;
                };
                let primary = container
                    .first_child()
                    .and_downcast::<gtk::Label>()
                    .expect("primary label");
                let ignored_box = container
                    .first_child()
                    .and_then(|c| c.next_sibling())
                    .and_downcast::<gtk::Box>()
                    .expect("ignored box");
                let ignored = ignored_box
                    .first_child()
                    .and_downcast::<gtk::Label>()
                    .expect("ignored label");
                primary.set_label(&node.name());
                ignored.set_label(&node.name());
            },
            None,
        )
        .search_text(|node: &TestNode| node.name()),
    ];
    let table2 = TreeTable::with_selection(root2, TableMode::Flat, SelectionMode::Single, specs2);
    let win2 = gtk::Window::builder()
        .default_width(400)
        .default_height(200)
        .child(table2.widget())
        .build();
    win2.present();
    drain_idle();
    table2.set_search("alpha");
    drain_idle();
    let labels = labels_in(table2.widget().upcast_ref());
    let primary = labels
        .iter()
        .find(|label| label.widget_name() == "primary-label")
        .expect("primary label");
    let ignored = labels
        .iter()
        .find(|label| label.widget_name() == "ignored-label")
        .expect("ignored label");
    assert_eq!(bold_ranges(primary), vec![(10, 15)]);
    assert!(bold_ranges(ignored).is_empty());
    win2.close();
}

fn test_search_sorting_activation_selection_and_link_highlight() {
    // Tree sorting within levels while search is active, plus activation.
    let child_store = gio::ListStore::new::<TestNode>();
    child_store.append(&TestNode::with_id(10, "needle_z", None));
    child_store.append(&TestNode::with_id(11, "needle_a", None));
    child_store.append(&TestNode::with_id(12, "skip_me", None));
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::with_id(1, "branch", Some(child_store)));

    let tree = TreeTable::with_row_id(
        root,
        TableMode::Tree {
            children: Box::new(|node: &TestNode| node.children().map(|s| s.upcast())),
        },
        SelectionMode::Multi,
        make_specs(),
        |node: &TestNode| node.id(),
    );

    // Pre-expand the branch so node expansion is part of the pre-search state.
    let tree_list = tree.selection().upcast_ref::<gio::ListModel>();
    model_item(tree_list, 0)
        .and_downcast::<gtk::TreeListRow>()
        .expect("branch row")
        .set_expanded(true);
    drain_idle();

    let activated = std::rc::Rc::new(Cell::new(0_u64));
    let activated_clone = std::rc::Rc::clone(&activated);
    tree.connect_row_activated(move |node: &TestNode| {
        activated_clone.set(node.id());
    });

    tree.set_search("needle");
    drain_idle();
    assert_eq!(visible_names(&tree), vec!["branch", "needle_z", "needle_a"]);
    let name_col = tree.columns()[0].column.clone();
    tree.widget()
        .sort_by_column(Some(&name_col), gtk::SortType::Ascending);
    drain_idle();
    assert_eq!(visible_names(&tree), vec!["branch", "needle_a", "needle_z"]);
    tree.widget()
        .sort_by_column(Some(&name_col), gtk::SortType::Descending);
    drain_idle();
    assert_eq!(visible_names(&tree), vec!["branch", "needle_z", "needle_a"]);

    // Activation uses the filtered positions.
    tree.widget().emit_by_name::<()>("activate", &[&1_u32]);
    assert_eq!(activated.get(), 10);

    // Selecting a visible row by ID works on the filtered model.
    assert_eq!(tree.select_row_ids(&[10]), 1);
    assert_eq!(tree.selected_row_ids(), vec![10]);
    tree.clear_search();
    drain_idle();
    assert_eq!(
        visible_names(&tree),
        vec!["branch", "skip_me", "needle_z", "needle_a"]
    );
    assert_eq!(tree.selected_row_ids(), vec![10]);

    // Flat selection of a row that remains visible survives search/clear.
    let flat_root = gio::ListStore::new::<TestNode>();
    flat_root.append(&TestNode::with_id(1, "alpha", None));
    flat_root.append(&TestNode::with_id(2, "beta", None));
    flat_root.append(&TestNode::with_id(3, "gamma", None));
    let flat = TreeTable::with_row_id(
        flat_root,
        TableMode::Flat,
        SelectionMode::Multi,
        make_specs(),
        |node: &TestNode| node.id(),
    );
    assert_eq!(flat.select_row_ids(&[2]), 1);
    assert_eq!(flat.selected_row_ids(), vec![2]);
    flat.set_search("beta");
    drain_idle();
    assert_eq!(flat.selected_row_ids(), vec![2]);
    flat.clear_search();
    drain_idle();
    assert_eq!(flat.selected_row_ids(), vec![2]);

    // Single selection of a row that remains visible also survives filtering.
    let single_root = gio::ListStore::new::<TestNode>();
    single_root.append(&TestNode::with_id(1, "alpha", None));
    single_root.append(&TestNode::with_id(2, "beta", None));
    let single = TreeTable::with_row_id(
        single_root,
        TableMode::Flat,
        SelectionMode::Single,
        make_specs(),
        |node: &TestNode| node.id(),
    );
    assert!(single.select_row_id(&2));
    single.set_search("beta");
    drain_idle();
    assert_eq!(single.selected_row_ids(), vec![2]);
    single.clear_search();
    drain_idle();
    assert_eq!(single.selected_row_ids(), vec![2]);

    // Searchable link column highlights through its inner label and stays clickable.
    let link_root = gio::ListStore::new::<TestNode>();
    link_root.append(&TestNode::with_id(7, "beta_link", None));
    let clicked = std::rc::Rc::new(Cell::new(0_u64));
    let clicked_clone = std::rc::Rc::clone(&clicked);
    let link_specs: Vec<ColumnSpec<TestNode>> = vec![
        ColumnSpec::link(
            "link",
            "Link",
            0.0,
            12,
            |node: &TestNode| node.name(),
            move |node: &TestNode| {
                clicked_clone.set(node.id());
            },
            None,
        )
        .search_text(|node: &TestNode| node.name()),
    ];
    let link_table = TreeTable::with_row_id(
        link_root,
        TableMode::Flat,
        SelectionMode::Single,
        link_specs,
        |node: &TestNode| node.id(),
    );
    let win = gtk::Window::builder()
        .default_width(400)
        .default_height(200)
        .child(link_table.widget())
        .build();
    win.present();
    drain_idle();
    link_table.set_search("BET");
    drain_idle();

    fn find_link_label(widget: &gtk::Widget) -> Option<gtk::Label> {
        if let Some(button) = widget.downcast_ref::<gtk::Button>()
            && button.has_css_class("link")
        {
            return button.child().and_downcast::<gtk::Label>();
        }
        let mut child = widget.first_child();
        while let Some(current) = child {
            if let Some(found) = find_link_label(&current) {
                return Some(found);
            }
            child = current.next_sibling();
        }
        None
    }
    let label = find_link_label(link_table.widget().upcast_ref()).expect("link label");
    assert_eq!(label.label(), "beta_link");
    assert_eq!(bold_ranges(&label), vec![(0, 3)]);
    let button = label
        .parent()
        .and_then(|p| p.downcast::<gtk::Button>().ok())
        .expect("link button");
    button.emit_clicked();
    assert_eq!(clicked.get(), 7);
    win.close();
}

fn test_search_with_memento_apply_and_snapshot() {
    let sub_children = gio::ListStore::new::<TestNode>();
    sub_children.append(&TestNode::with_id(100, "leaf", None));
    let root_a_children = gio::ListStore::new::<TestNode>();
    root_a_children.append(&TestNode::with_id(10, "sub", Some(sub_children)));
    let root_b_children = gio::ListStore::new::<TestNode>();
    root_b_children.append(&TestNode::with_id(20, "other", None));
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::with_id(1, "root_a", Some(root_a_children)));
    root.append(&TestNode::with_id(2, "root_b", Some(root_b_children)));

    let table = TreeTable::with_row_id(
        root,
        TableMode::Tree {
            children: Box::new(|node: &TestNode| node.children().map(|s| s.upcast())),
        },
        SelectionMode::Multi,
        make_specs(),
        |node: &TestNode| node.id(),
    );
    table.set_expanded_row_ids(&[2]);
    table.set_column_visible(&"extra".to_owned(), false);

    table.set_search("leaf");
    drain_idle();
    assert_eq!(visible_names(&table), vec!["root_a", "sub", "leaf"]);

    // Snapshotting while filtered must not panic or encode search state.
    let _ = table.snapshot_memento();

    let memento: TableMemento<String, u64> = TableMemento {
        column_order: vec!["extra".to_owned(), "name".to_owned()],
        hidden_columns: vec!["extra".to_owned()],
        column_widths: vec![("name".to_owned(), 170)],
        sort_column: None,
        sort_ascending: true,
        expanded_rows: vec![2],
        selected_rows: vec![20],
        hadjustment: 0.0,
        vadjustment: 0.0,
    };
    table.apply_memento(&memento);
    drain_idle();

    let entries = table.columns();
    assert_eq!(entries[0].id, "name");
    assert_eq!(entries[0].column.fixed_width(), 170);
    assert_eq!(entries[1].id, "extra");
    assert!(!entries[1].column.is_visible());

    // Clearing search restores the full dataset (not just the filtered rows).
    table.clear_search();
    drain_idle();
    assert_eq!(visible_names(&table), vec!["root_a", "root_b", "other"]);
    assert_eq!(table.search_query(), "");
}

unsafe extern "C" {
    fn g_signal_emit_by_name(
        instance: *mut std::ffi::c_void,
        detailed_signal: *const std::ffi::c_char,
        ...
    );
    fn g_signal_lookup(
        detailed_signal: *const std::ffi::c_char,
        itype: gtk::glib::ffi::GType,
    ) -> u32;
    fn g_signal_emitv(
        instance_and_params: *const gtk::glib::gobject_ffi::GValue,
        signal_id: u32,
        detail: u32,
        return_value: *mut gtk::glib::gobject_ffi::GValue,
    );
}

fn emit_secondary_press(view: &gtk::ColumnView, x: f64, y: f64) {
    let controllers = view.observe_controllers();
    for i in 0..controllers.n_items() {
        if let Some(gesture) = controllers
            .item(i)
            .and_then(|o| o.downcast::<gtk::GestureClick>().ok())
            .filter(|g| g.button() == gtk::gdk::BUTTON_SECONDARY)
        {
            unsafe {
                g_signal_emit_by_name(
                    gesture.as_ptr() as *mut std::ffi::c_void,
                    c"pressed".as_ptr(),
                    1_i32,
                    x,
                    y,
                );
            }
            return;
        }
    }
    panic!("secondary-click gesture not attached to view");
}

fn emit_key_pressed(view: &gtk::ColumnView, key: gtk::gdk::Key, state: gtk::gdk::ModifierType) {
    let controllers = view.observe_controllers();
    // The table's context-menu key controller is the Capture-phase one;
    // ColumnView's own key controllers use the Bubble phase.
    let mut target = None;
    for i in 0..controllers.n_items() {
        if let Some(key_ctrl) = controllers
            .item(i)
            .and_then(|o| o.downcast::<gtk::EventControllerKey>().ok())
            .filter(|c| c.propagation_phase() == gtk::PropagationPhase::Capture)
        {
            target = Some(key_ctrl);
        }
    }
    let key_ctrl = target.expect("key controller not attached to view");
    // `g_signal_emit_by_name` segfaults for this signal (its varargs
    // marshalling mishandles the boolean return), so emit via GValues.
    unsafe {
        let sig_id = g_signal_lookup(
            c"key-pressed".as_ptr(),
            gtk::glib::gobject_ffi::g_type_from_name(c"GtkEventControllerKey".as_ptr()),
        );
        let vals = [
            gtk::glib::Value::from(key_ctrl.clone()),
            gtk::glib::Value::from(key.to_value().get::<u32>().unwrap()),
            gtk::glib::Value::from(0_u32),
            gtk::glib::Value::from(state.bits()),
        ];
        let ret = gtk::glib::Value::from(false);
        g_signal_emitv(
            vals.as_ptr() as *const gtk::glib::gobject_ffi::GValue,
            sig_id,
            0,
            ret.as_ptr(),
        );
    }
}

fn make_ctx_table(
    names: &[&str],
    sel_mode: SelectionMode,
) -> (gio::ListStore, TreeTable<TestNode, String, u64>) {
    let root = gio::ListStore::new::<TestNode>();
    for (i, name) in names.iter().enumerate() {
        root.append(&TestNode::with_id((i + 1) as u64, name, None));
    }
    let specs = vec![
        make_col("name", "Name", false),
        make_col("extra", "Extra", false),
    ];
    let table = TreeTable::with_row_id(
        root.clone(),
        TableMode::Flat,
        sel_mode,
        specs,
        |node: &TestNode| node.id(),
    );
    (root, table)
}

fn test_context_menu_right_click_selects_and_reports_target() {
    let (_root, table) = make_ctx_table(&["alpha", "beta", "gamma"], SelectionMode::Single);
    #[allow(clippy::type_complexity)]
    let seen: Rc<RefCell<Vec<(Option<String>, Option<String>)>>> =
        Rc::new(RefCell::new(Vec::new()));
    let seen2 = Rc::clone(&seen);
    table.connect_context_menu(move |target: ContextMenuTarget<'_, TestNode, String>| {
        seen2
            .borrow_mut()
            .push((target.item.map(|n| n.name()), target.column_id.cloned()));
        let menu = gio::Menu::new();
        menu.append_item(&gio::MenuItem::new(Some("Action"), None::<&str>));
        Some(ContextMenu::new(menu.upcast()))
    });

    // Mount so rows are realized, then right-click the second row.
    let win = gtk::Window::builder().child(table.widget()).build();
    win.present();
    drain_idle();
    let y = table.widget().height().min(200) as f64 * 0.5;
    emit_secondary_press(table.widget(), 10.0, y);
    drain_idle();

    assert_eq!(
        seen.borrow().len(),
        1,
        "context menu handler should run once"
    );
    assert!(
        seen.borrow()[0].0.is_some(),
        "right-click on a row reports its item"
    );
    assert!(
        seen.borrow()[0].1.is_some(),
        "right-click on a row reports its column"
    );
    assert_eq!(
        table.selection().selection().size(),
        1,
        "right-clicking an unselected row selects it exclusively"
    );
    win.close();
}

fn test_context_menu_right_click_empty_space_reports_none() {
    let (_root, table) = make_ctx_table(&["only"], SelectionMode::Single);
    let seen: Rc<RefCell<Vec<(bool, bool)>>> = Rc::new(RefCell::new(Vec::new()));
    let seen2 = Rc::clone(&seen);
    table.connect_context_menu(move |target: ContextMenuTarget<'_, TestNode, String>| {
        seen2
            .borrow_mut()
            .push((target.item.is_some(), target.column_id.is_some()));
        let menu = gio::Menu::new();
        menu.append_item(&gio::MenuItem::new(Some("Action"), None::<&str>));
        Some(ContextMenu::new(menu.upcast()))
    });
    let win = gtk::Window::builder()
        .default_width(400)
        .default_height(400)
        .child(table.widget())
        .build();
    win.present();
    drain_idle();
    // Click far below the single row, on empty space.
    emit_secondary_press(table.widget(), 10.0, table.widget().height() as f64 - 5.0);
    drain_idle();
    assert_eq!(
        seen.borrow().as_slice(),
        &[(false, false)],
        "clicking empty space reports (None, None)"
    );
    win.close();
}

fn test_context_menu_shift_f10_targets_focused_row() {
    let (_root, table) = make_ctx_table(&["one", "two"], SelectionMode::Single);
    let seen: Rc<RefCell<Vec<Option<String>>>> = Rc::new(RefCell::new(Vec::new()));
    let seen2 = Rc::clone(&seen);
    table.connect_context_menu(move |target: ContextMenuTarget<'_, TestNode, String>| {
        seen2.borrow_mut().push(target.item.map(|n| n.name()));
        let menu = gio::Menu::new();
        menu.append_item(&gio::MenuItem::new(Some("Action"), None::<&str>));
        Some(ContextMenu::new(menu.upcast()))
    });
    let win = gtk::Window::builder().child(table.widget()).build();
    win.present();
    drain_idle();
    // Select the second row, then ask for its context menu via Shift+F10.
    table.selection().select_item(1, true);
    drain_idle();
    emit_key_pressed(
        table.widget(),
        gtk::gdk::Key::F10,
        gtk::gdk::ModifierType::SHIFT_MASK,
    );
    drain_idle();
    assert_eq!(
        seen.borrow().as_slice(),
        &[Some("two".to_owned())],
        "Shift+F10 presents a context menu for the selected row"
    );
    win.close();
}

fn make_tree_table() -> (gio::ListStore, TreeTable<TestNode, String, u64>) {
    let children = gio::ListStore::new::<TestNode>();
    children.append(&TestNode::with_id(10, "child_a", None));
    children.append(&TestNode::with_id(11, "child_b", None));
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::with_id(1, "branch", Some(children)));
    root.append(&TestNode::with_id(2, "leaf_root", None));
    let specs = vec![make_col("name", "Name", false)];
    let table = TreeTable::with_row_id(
        root.clone(),
        TableMode::Tree {
            children: Box::new(|node: &TestNode| node.children().map(|store| store.upcast())),
        },
        SelectionMode::Single,
        specs,
        |node: &TestNode| node.id(),
    );
    (root, table)
}

fn test_toggle_row_id_expanded_branch_and_leaf() {
    let (_root, table) = make_tree_table();
    assert!(!table.is_row_id_expanded(&1));
    assert_eq!(table.toggle_row_id_expanded(&1), Some(true));
    assert!(table.is_row_id_expanded(&1));
    assert_eq!(table.expanded_row_ids(), vec![1]);
    assert_eq!(table.toggle_row_id_expanded(&1), Some(false));
    assert!(!table.is_row_id_expanded(&1));
    assert!(table.expanded_row_ids().is_empty());
    // Leaves are not expandable: no state change, `None` reported.
    assert_eq!(table.toggle_row_id_expanded(&2), None);
    assert!(!table.is_row_id_expanded(&2));
    assert_eq!(table.toggle_row_id_expanded(&999), None);
}

fn test_toggle_row_id_expanded_flat_returns_none() {
    let (_root, table) = make_ctx_table(&["alpha", "beta"], SelectionMode::Single);
    assert_eq!(table.toggle_row_id_expanded(&1), None);
    assert!(!table.is_row_id_expanded(&1));
}

fn test_keyboard_right_left_tree_navigation() {
    let (_root, table) = make_tree_table();
    let win = gtk::Window::builder().child(table.widget()).build();
    win.present();
    drain_idle();
    // Right on a collapsed branch expands it.
    table.selection().select_item(0, true);
    drain_idle();
    emit_key_pressed(
        table.widget(),
        gtk::gdk::Key::Right,
        gtk::gdk::ModifierType::empty(),
    );
    drain_idle();
    assert!(
        table.is_row_id_expanded(&1),
        "Right should expand a collapsed branch"
    );
    // Left on a collapsed child row moves selection to its parent.
    table.selection().select_item(1, true);
    drain_idle();
    emit_key_pressed(
        table.widget(),
        gtk::gdk::Key::Left,
        gtk::gdk::ModifierType::empty(),
    );
    drain_idle();
    assert_eq!(
        table.selected_row_ids(),
        vec![1],
        "Left on a child should select its parent"
    );
    // Left on an expanded branch collapses it.
    emit_key_pressed(
        table.widget(),
        gtk::gdk::Key::Left,
        gtk::gdk::ModifierType::empty(),
    );
    drain_idle();
    assert!(
        !table.is_row_id_expanded(&1),
        "Left should collapse an expanded branch"
    );
    win.close();
}

fn test_keyboard_escape_clears_search() {
    let (_root, table) = make_ctx_table(&["alpha", "beta"], SelectionMode::Single);
    let win = gtk::Window::builder().child(table.widget()).build();
    win.present();
    drain_idle();
    table.set_search("alpha");
    drain_idle();
    assert_eq!(table.search_query(), "alpha");
    emit_key_pressed(
        table.widget(),
        gtk::gdk::Key::Escape,
        gtk::gdk::ModifierType::empty(),
    );
    drain_idle();
    assert_eq!(table.search_query(), "", "Escape should clear the search");
    win.close();
}

fn test_context_menu_toggle_expand_action() {
    let (_root, table) = make_tree_table();
    let table_for_ctx = table.clone();
    table.connect_context_menu(move |target: ContextMenuTarget<'_, TestNode, String>| {
        let id = target.item.map(|node| node.id());
        let menu = gio::Menu::new();
        menu.append_item(&gio::MenuItem::new(
            Some("Expand/Collapse"),
            Some("ctx.toggle_expand"),
        ));
        let action = gio::SimpleAction::new("toggle_expand", None::<&glib::VariantTy>);
        let table_action = table_for_ctx.clone();
        action.connect_activate(move |_, _| {
            if let Some(id) = id {
                table_action.toggle_row_id_expanded(&id);
            }
        });
        let group = gio::SimpleActionGroup::new();
        group.add_action(&action);
        Some(ContextMenu::with_actions(menu.upcast(), group.upcast()))
    });
    let win = gtk::Window::builder().child(table.widget()).build();
    win.present();
    drain_idle();
    table.selection().select_item(0, true);
    drain_idle();
    emit_key_pressed(
        table.widget(),
        gtk::gdk::Key::F10,
        gtk::gdk::ModifierType::SHIFT_MASK,
    );
    drain_idle();
    assert!(
        table
            .widget()
            .activate_action("ctx.toggle_expand", None::<&glib::Variant>)
            .is_ok()
    );
    drain_idle();
    assert!(
        table.is_row_id_expanded(&1),
        "context-menu action should expand the branch"
    );
    assert_eq!(table.expanded_row_ids(), vec![1]);
    assert!(
        table
            .widget()
            .activate_action("ctx.toggle_expand", None::<&glib::Variant>)
            .is_ok()
    );
    drain_idle();
    assert!(
        !table.is_row_id_expanded(&1),
        "second activation should collapse the branch"
    );
    win.close();
}

fn find_model_buttons(widget: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
    // GtkModelButton is not exposed by gtk-rs; match by GType name.
    if widget.type_().name() == "GtkModelButton" {
        out.push(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        find_model_buttons(&c, out);
        child = c.next_sibling();
    }
}

fn test_context_menu_toggle_expand_via_model_button() {
    // Click the popover's internal GtkModelButton, as a real mouse click does
    // (not activate_action on the view/popover).
    let (_root, table) = make_tree_table();
    let table_for_ctx = table.clone();
    table.connect_context_menu(move |target: ContextMenuTarget<'_, TestNode, String>| {
        let id = target.item.map(|node| node.id());
        let menu = gio::Menu::new();
        menu.append_item(&gio::MenuItem::new(
            Some("Expand/Collapse"),
            Some("ctx.toggle_expand"),
        ));
        let action = gio::SimpleAction::new("toggle_expand", None::<&glib::VariantTy>);
        let table_action = table_for_ctx.clone();
        action.connect_activate(move |_, _| {
            if let Some(id) = id {
                table_action.toggle_row_id_expanded(&id);
            }
        });
        let group = gio::SimpleActionGroup::new();
        group.add_action(&action);
        Some(ContextMenu::with_actions(menu.upcast(), group.upcast()))
    });
    let win = gtk::Window::builder().child(table.widget()).build();
    win.present();
    drain_idle();
    table.selection().select_item(0, true);
    drain_idle();
    emit_key_pressed(
        table.widget(),
        gtk::gdk::Key::F10,
        gtk::gdk::ModifierType::SHIFT_MASK,
    );
    drain_idle();
    let popover = table
        .active_context_popover()
        .expect("Shift+F10 should present a context popover");
    let mut buttons = Vec::new();
    find_model_buttons(popover.upcast_ref(), &mut buttons);
    assert_eq!(buttons.len(), 1, "popover should contain one ModelButton");
    let _: () = buttons[0].emit_by_name("clicked", &[]);
    drain_idle();
    assert!(
        table.is_row_id_expanded(&1),
        "clicking the ModelButton should expand the branch"
    );
    assert_eq!(table.expanded_row_ids(), vec![1]);
    win.close();
}

fn test_context_menu_toggle_expand_via_popover() {
    // Activating through the PopoverMenu itself, as a real menu click does,
    // rather than directly on the ColumnView.
    let (_root, table) = make_tree_table();
    let table_for_ctx = table.clone();
    table.connect_context_menu(move |target: ContextMenuTarget<'_, TestNode, String>| {
        let id = target.item.map(|node| node.id());
        let menu = gio::Menu::new();
        menu.append_item(&gio::MenuItem::new(
            Some("Expand/Collapse"),
            Some("ctx.toggle_expand"),
        ));
        let action = gio::SimpleAction::new("toggle_expand", None::<&glib::VariantTy>);
        let table_action = table_for_ctx.clone();
        action.connect_activate(move |_, _| {
            if let Some(id) = id {
                table_action.toggle_row_id_expanded(&id);
            }
        });
        let group = gio::SimpleActionGroup::new();
        group.add_action(&action);
        Some(ContextMenu::with_actions(menu.upcast(), group.upcast()))
    });
    let win = gtk::Window::builder().child(table.widget()).build();
    win.present();
    drain_idle();
    table.selection().select_item(0, true);
    drain_idle();
    emit_key_pressed(
        table.widget(),
        gtk::gdk::Key::F10,
        gtk::gdk::ModifierType::SHIFT_MASK,
    );
    drain_idle();
    let popover = table
        .active_context_popover()
        .expect("Shift+F10 should present a context popover");
    assert!(
        popover
            .activate_action("ctx.toggle_expand", None::<&glib::Variant>)
            .is_ok(),
        "activating the menu action through the popover should succeed"
    );
    drain_idle();
    assert!(
        table.is_row_id_expanded(&1),
        "menu click through the popover should expand the branch"
    );
    assert_eq!(table.expanded_row_ids(), vec![1]);
    win.close();
}

fn test_duplicate_column_ids_rejected_at_construction() {
    // Duplicate column IDs would silently corrupt memento normalization,
    // column lookups, and picker widget names, so construction must reject
    // them. `harness = false` has no `#[should_panic]`, so catch the panic.
    let root = gio::ListStore::new::<TestNode>();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let specs = vec![
            make_col("dup", "Dup", false),
            make_col("dup", "Dup Again", false),
        ];
        TreeTable::with_selection(root, TableMode::Flat, SelectionMode::Single, specs)
    }));
    assert!(
        result.is_err(),
        "duplicate column ids must be rejected at construction"
    );
}

fn test_context_menu_weak_handle_lets_table_drop() {
    // Regression (Rc cycle): a context-menu handler capturing a strong
    // `TreeTable` handle kept the table alive forever (handler -> table ->
    // inner state -> handler), leaking the table and its display-wide CSS
    // provider. The weak handle from `TreeTable::downgrade` must not keep
    // the table alive: once the last strong handle drops, the inner state —
    // and the handler stored inside it — is gone.
    let (_root, table) = make_ctx_table(&["alpha", "beta"], SelectionMode::Single);
    let weak = table.downgrade();
    let weak_for_handler = weak.clone();
    table.connect_context_menu(move |_target: ContextMenuTarget<'_, TestNode, String>| {
        let _table = weak_for_handler.upgrade()?;
        let menu = gio::Menu::new();
        menu.append_item(&gio::MenuItem::new(Some("Action"), None::<&str>));
        Some(ContextMenu::new(menu.upcast()))
    });

    // While the table is alive, the weak handle upgrades.
    assert_eq!(weak.strong_count(), 1);
    assert!(
        weak.upgrade().is_some(),
        "weak handle upgrades while the table is alive"
    );

    drop(table);
    drain_idle();
    assert_eq!(weak.strong_count(), 0);
    assert!(
        weak.upgrade().is_none(),
        "table must drop once the last strong handle goes away, even with a context-menu handler registered"
    );
}

// --- Lazy loading (Stage 5) -----------------------------------------------

fn test_lazy_tree_load_on_expand_and_drop_on_collapse() {
    let load_calls = Rc::new(Cell::new(0usize));
    let child_refs = Rc::new(RefCell::new(Vec::<glib::WeakRef<TestNode>>::new()));
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::with_id(1, "branch", None));
    root.append(&TestNode::with_id(2, "leaf", None));
    let specs = vec![make_col("name", "Name", false)];
    let table = TreeTable::with_row_id(
        root.clone(),
        TableMode::LazyTree {
            has_children: Box::new(|node: &TestNode| node.id() == 1),
            load_children: Box::new({
                let load_calls = Rc::clone(&load_calls);
                let child_refs = Rc::clone(&child_refs);
                move |_node: &TestNode| {
                    load_calls.set(load_calls.get() + 1);
                    let store = gio::ListStore::new::<TestNode>();
                    for (i, name) in [(10, "child_a"), (11, "child_b"), (12, "child_c")] {
                        let child = TestNode::with_id(i, name, None);
                        child_refs.borrow_mut().push(child.downgrade());
                        store.append(&child);
                    }
                    Some(store.upcast())
                }
            }),
            search_children: None,
        },
        SelectionMode::Single,
        specs,
        |node: &TestNode| node.id(),
    );

    assert_eq!(load_calls.get(), 0, "children must not be loaded eagerly");

    assert_eq!(table.toggle_row_id_expanded(&1), Some(true));
    assert_eq!(load_calls.get(), 1, "expansion materializes children once");
    assert!(
        child_refs.borrow().iter().all(|r| r.upgrade().is_some()),
        "expanded branch holds its children"
    );

    assert_eq!(table.toggle_row_id_expanded(&1), Some(false));
    // Spin the GLib main context so disposed rows reach zero references.
    drain_idle();
    assert!(
        child_refs.borrow().iter().all(|r| r.upgrade().is_none()),
        "collapsing must drop every child GObject"
    );
}

fn test_lazy_tree_search_count_tracks_expansion() {
    let root = gio::ListStore::new::<TestNode>();
    root.append(&TestNode::with_id(1, "needle_branch", None));
    root.append(&TestNode::with_id(2, "other", None));
    let table = TreeTable::with_row_id(
        root,
        TableMode::LazyTree {
            has_children: Box::new(|node: &TestNode| node.id() == 1),
            load_children: Box::new(|_node: &TestNode| {
                let store = gio::ListStore::new::<TestNode>();
                store.append(&TestNode::with_id(10, "needle", None));
                store.append(&TestNode::with_id(11, "haystack", None));
                Some(store.upcast())
            }),
            search_children: None,
        },
        SelectionMode::Single,
        make_specs(),
        |node: &TestNode| node.id(),
    );
    table.set_search("needle");
    drain_idle();
    assert_eq!(table.search_match_count(), 1);
    assert_eq!(table.toggle_row_id_expanded(&1), Some(true));
    drain_idle();
    assert_eq!(table.search_match_count(), 2);
    assert_eq!(table.toggle_row_id_expanded(&1), Some(false));
    drain_idle();
    assert_eq!(table.search_match_count(), 1);
}

fn test_lazy_tree_remembers_nested_expansion_ids() {
    let load_calls = Rc::new(Cell::new(0usize));
    let child_refs = Rc::new(RefCell::new(Vec::<glib::WeakRef<TestNode>>::new()));
    let root = gio::ListStore::new::<TestNode>();
    // root id=1 -> child id=10 -> grandchild id=100
    root.append(&TestNode::with_id(1, "root_branch", None));
    let specs = vec![make_col("name", "Name", false)];
    let table = TreeTable::with_row_id(
        root.clone(),
        TableMode::LazyTree {
            has_children: Box::new(|node: &TestNode| matches!(node.id(), 1 | 10)),
            load_children: Box::new({
                let load_calls = Rc::clone(&load_calls);
                let child_refs = Rc::clone(&child_refs);
                move |node: &TestNode| {
                    load_calls.set(load_calls.get() + 1);
                    let store = gio::ListStore::new::<TestNode>();
                    let children: Vec<TestNode> = match node.id() {
                        1 => vec![
                            TestNode::with_id(10, "child_ten", None),
                            TestNode::with_id(11, "child_eleven", None),
                        ],
                        10 => vec![TestNode::with_id(100, "grandchild_hundred", None)],
                        _ => Vec::new(),
                    };
                    for child in children {
                        child_refs.borrow_mut().push(child.downgrade());
                        store.append(&child);
                    }
                    Some(store.upcast())
                }
            }),
            search_children: None,
        },
        SelectionMode::Single,
        specs,
        |node: &TestNode| node.id(),
    );

    assert_eq!(table.toggle_row_id_expanded(&1), Some(true));
    assert_eq!(table.toggle_row_id_expanded(&10), Some(true));
    assert_eq!(load_calls.get(), 2);
    let names = visible_names(&table);
    assert!(
        names.contains(&"grandchild_hundred".to_owned()),
        "grandchild must be visible: {names:?}"
    );
    let mut expanded = table.expanded_row_ids();
    expanded.sort_unstable();
    assert_eq!(expanded, vec![1, 10]);

    // Collapse the ancestor: everything is dropped from memory, the nested
    // expansion ID stays remembered.
    assert_eq!(table.toggle_row_id_expanded(&1), Some(false));
    drain_idle();
    assert!(
        child_refs.borrow().iter().all(|r| r.upgrade().is_none()),
        "nested children must be dropped on collapse"
    );
    assert_eq!(
        table.expanded_row_ids(),
        vec![10],
        "nested id stays remembered, ancestor id forgotten"
    );

    // Re-expanding reloads the branch and cascades into the remembered nested branch.
    assert_eq!(table.toggle_row_id_expanded(&1), Some(true));
    drain_idle();
    assert_eq!(
        load_calls.get(),
        4,
        "re-expand reloads branch 1 and cascades into 10"
    );
    let names = visible_names(&table);
    assert!(
        names.contains(&"grandchild_hundred".to_owned()),
        "cascade re-expands the nested branch: {names:?}"
    );
    let mut expanded = table.expanded_row_ids();
    expanded.sort_unstable();
    assert_eq!(expanded, vec![1, 10]);

    // Memento round-trip: snapshot, reset expansion, apply.
    let memento = table.snapshot_memento();
    table.set_expanded_row_ids(&[]);
    drain_idle();
    assert!(!table.is_row_id_expanded(&1));
    assert!(!table.is_row_id_expanded(&10));
    assert!(table.expanded_row_ids().is_empty());
    table.apply_memento(&memento);
    drain_idle();
    assert!(
        table.is_row_id_expanded(&1),
        "memento restores the root branch"
    );
    assert!(
        table.is_row_id_expanded(&10),
        "memento restores the nested branch"
    );
    let mut expanded = table.expanded_row_ids();
    expanded.sort_unstable();
    assert_eq!(expanded, vec![1, 10]);
}

fn test_lazy_flat_chunk_paging_and_eviction() {
    let load_calls = Rc::new(Cell::new(0usize));
    let page_refs = Rc::new(RefCell::new(HashMap::<u32, glib::WeakRef<TestNode>>::new()));
    let flat = gio::ListStore::new::<TestNode>(); // unused by `LazyFlat`
    let mode = TableMode::LazyFlat {
        total_items: 500,
        chunk_size: 16,
        max_cached_chunks: 2,
        load_chunk: Box::new({
            let load_calls = Rc::clone(&load_calls);
            let page_refs = Rc::clone(&page_refs);
            move |offset, limit| {
                load_calls.set(load_calls.get() + 1);
                (offset..offset + limit)
                    .map(|i| {
                        let node = TestNode::with_id(i as u64, &format!("item_{i}"), None);
                        page_refs.borrow_mut().insert(i, node.downgrade());
                        node
                    })
                    .collect()
            }
        }),
    };
    let specs = vec![make_col("name", "Name", false)];
    let table = TreeTable::new(flat, mode, specs);
    let list = table.selection().upcast_ref::<gio::ListModel>();
    assert_eq!(gio::prelude::ListModelExt::n_items(list), 500);

    // `GtkColumnView` eagerly materializes the rows in its tracked range when
    // the model is attached, so measure paging relative to that baseline.
    let baseline = load_calls.get();

    // Touch one item in each of pages 0 and 1; both stay cached.
    let _ = model_item(list, 0).expect("item in page 0");
    assert_eq!(load_calls.get() - baseline, 1, "page 0 loaded on demand");
    let _ = model_item(list, 16).expect("item in page 1");
    assert_eq!(load_calls.get() - baseline, 2, "page 1 loaded on demand");
    {
        let refs = page_refs.borrow();
        for i in 0..32 {
            assert!(
                refs[&i].upgrade().is_some(),
                "page {} item must be cached",
                i / 16
            );
        }
    }

    // Touching page 2 evicts the least-recently-used page 0.
    let _ = model_item(list, 32).expect("item in page 2");
    assert_eq!(load_calls.get() - baseline, 3, "page 2 loaded on demand");
    {
        let refs = page_refs.borrow();
        for i in 0..16 {
            assert!(
                refs[&i].upgrade().is_none(),
                "page 0 item {i} must be evicted"
            );
        }
        for i in 16..48 {
            assert!(
                refs[&i].upgrade().is_some(),
                "page {} item must stay cached",
                i / 16
            );
        }
    }

    // Resizing the virtual table and invalidating cached pages both keep the
    // selection model in sync with the reported length.
    table.set_virtual_len(750);
    assert_eq!(gio::prelude::ListModelExt::n_items(list), 750);
    table.invalidate_virtual_cache();
    assert_eq!(gio::prelude::ListModelExt::n_items(list), 750);
}

fn test_lazy_flat_search_filters_virtual_rows() {
    const TOTAL: u32 = 30;
    let flat = gio::ListStore::new::<TestNode>(); // unused by `LazyFlat`
    let mode = TableMode::LazyFlat {
        total_items: TOTAL,
        chunk_size: 4,
        max_cached_chunks: 2,
        load_chunk: Box::new(|offset, limit| {
            let end = offset.saturating_add(limit).min(TOTAL);
            (offset..end)
                .map(|i| {
                    let kind = if i % 3 == 0 { "fruit" } else { "veg" };
                    TestNode::with_kind(i as u64, &format!("item_{i}"), kind, None)
                })
                .collect()
        }),
    };
    let table = TreeTable::with_row_id(
        flat,
        mode,
        SelectionMode::Single,
        make_specs(),
        |node: &TestNode| node.id(),
    );

    assert_eq!(
        gio::prelude::ListModelExt::n_items(table.selection().upcast_ref::<gio::ListModel>()),
        TOTAL
    );
    assert_eq!(table.search_match_count(), 0);

    table.set_search("FRUIT");
    assert_eq!(table.search_match_count(), 10);
    assert_eq!(
        visible_names(&table),
        (0..TOTAL)
            .filter(|i| i % 3 == 0)
            .map(|i| format!("item_{i}"))
            .collect::<Vec<_>>()
    );

    table.set_search("item_29");
    assert_eq!(table.search_match_count(), 1);
    assert_eq!(visible_names(&table), vec!["item_29"]);

    table.set_search("missing");
    assert_eq!(table.search_match_count(), 0);
    assert!(visible_names(&table).is_empty());

    // Filtering tracks virtual length changes while a query is active.
    table.set_search("veg");
    assert_eq!(table.search_match_count(), 20);
    table.set_virtual_len(10);
    assert_eq!(table.search_match_count(), 6);
    assert_eq!(
        visible_names(&table),
        vec!["item_1", "item_2", "item_4", "item_5", "item_7", "item_8"]
    );

    table.clear_search();
    assert_eq!(table.search_query(), "");
    assert_eq!(table.search_match_count(), 0);
    assert_eq!(
        visible_names(&table),
        (0..10).map(|i| format!("item_{i}")).collect::<Vec<_>>()
    );
}

/// Re-executes this test binary under a fresh Xvfb server when `xvfb-run` is
/// available. The environment marker prevents infinite recursion. The child
/// is forced onto the X11 backend (`GDK_BACKEND=x11`, `WAYLAND_DISPLAY`
/// removed) so it really runs in the virtual display even on Wayland hosts;
/// if Xvfb is not installed but a real `DISPLAY` or `WAYLAND_DISPLAY` exists,
/// tests continue on that display.
fn run_on_virtual_display() {
    const WRAPPED_ENV: &str = "TREE_TABLE_TEST_IN_XVFB";
    if std::env::var_os(WRAPPED_ENV).is_some() {
        return;
    }

    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let result = std::process::Command::new("xvfb-run")
        .arg("-a")
        .arg("--")
        .arg(exe)
        .args(std::env::args_os().skip(1))
        .env(WRAPPED_ENV, "1")
        .env("GDK_BACKEND", "x11")
        .env_remove("WAYLAND_DISPLAY")
        .status();

    match result {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(err) => {
            if std::env::var_os("DISPLAY").is_none()
                && std::env::var_os("WAYLAND_DISPLAY").is_none()
            {
                panic!(
                    "GTK integration tests need a virtual display, but xvfb-run could not be started ({err}); install Xvfb or set DISPLAY"
                );
            }
            eprintln!("warning: xvfb-run could not be started ({err}); using existing display");
        }
    }
}

fn main() {
    run_on_virtual_display();
    gtk::init().expect("GTK initialization failed (run under xvfb-run)");
    test_flat_vs_tree_extraction();
    test_per_level_tree_sorting();
    test_index_zero_pin_enforcement();
    test_flat_column_zero_unlocked_and_multi_selection();
    test_live_store_mutations_and_empty_branches();
    test_row_id_selection_and_memento_roundtrip();
    test_single_selection_tree_memento_restore_and_clear();
    test_tree_vertical_scroll_restore_after_expansion();
    test_scroll_restore_clamps_to_allocated_page();
    test_row_activation_and_link_column();
    test_table_width_expand_and_fixed();
    test_initial_widths_and_memento_roundtrip();
    test_expand_no_horizontal_overflow_with_capped_labels();
    test_expanded_child_labels_not_ellipsized();
    test_link_cell_grows_with_column_and_ellipsizes_when_narrow();
    test_flat_search_and_hidden_searchable_column();
    test_tree_search_ancestors_expansion_and_restore();
    test_tree_search_without_row_id_restores_expansion();
    test_live_mutations_while_search_is_active();
    test_search_highlights_labels_and_ignores_marked_subtrees();
    test_search_sorting_activation_selection_and_link_highlight();
    test_search_with_memento_apply_and_snapshot();
    test_context_menu_right_click_selects_and_reports_target();
    test_context_menu_right_click_empty_space_reports_none();
    test_context_menu_shift_f10_targets_focused_row();
    test_toggle_row_id_expanded_branch_and_leaf();
    test_toggle_row_id_expanded_flat_returns_none();
    test_keyboard_right_left_tree_navigation();
    test_keyboard_escape_clears_search();
    test_context_menu_toggle_expand_action();
    test_context_menu_toggle_expand_via_popover();
    test_context_menu_toggle_expand_via_model_button();
    test_context_menu_weak_handle_lets_table_drop();
    test_duplicate_column_ids_rejected_at_construction();
    test_lazy_tree_load_on_expand_and_drop_on_collapse();
    test_lazy_tree_search_count_tracks_expansion();
    test_lazy_tree_remembers_nested_expansion_ids();
    test_lazy_flat_chunk_paging_and_eviction();
    test_lazy_flat_search_filters_virtual_rows();
    println!("gtk_widget integration tests passed");
}

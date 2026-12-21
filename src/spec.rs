use gtk::{gio, glib};

pub type ChildrenFn<T> = Box<dyn Fn(&T) -> Option<gio::ListModel> + 'static>;
pub type MakeCellFn = Box<dyn Fn() -> gtk::Widget + 'static>;
pub type BindCellFn<T> = Box<dyn Fn(&gtk::Widget, &T) + 'static>;

pub enum TableMode<T: glib::object::IsA<glib::Object>> {
    Flat,
    Tree { children: ChildrenFn<T> },
}

pub struct ColumnSpec<T: glib::object::IsA<glib::Object>> {
    pub id: String,
    pub title: String,
    pub default_visible: bool,
    pub resizable: bool,
    pub expand: bool,
    pub sorter: Option<gtk::Sorter>,
    pub make_cell: MakeCellFn,
    pub bind_cell: BindCellFn<T>,
}

impl<T: glib::object::IsA<glib::Object>> ColumnSpec<T> {
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        make_cell: impl Fn() -> gtk::Widget + 'static,
        bind_cell: impl Fn(&gtk::Widget, &T) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            default_visible: true,
            resizable: true,
            expand: false,
            sorter: None,
            make_cell: Box::new(make_cell),
            bind_cell: Box::new(bind_cell),
        }
    }

    pub fn default_visible(mut self, visible: bool) -> Self {
        self.default_visible = visible;
        self
    }

    pub fn resizable(mut self, resizable: bool) -> Self {
        self.resizable = resizable;
        self
    }

    pub fn expand(mut self, expand: bool) -> Self {
        self.expand = expand;
        self
    }

    pub fn sorter(mut self, sorter: impl glib::object::IsA<gtk::Sorter>) -> Self {
        self.sorter = Some(sorter.upcast());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TableConfig {
    pub column_order: Vec<String>,
    pub hidden_columns: Vec<String>,
    pub sort_column: Option<String>,
    pub sort_ascending: bool,
}

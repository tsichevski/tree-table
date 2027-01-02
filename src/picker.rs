//! Column chooser `gtk::Popover` for toggling visibility and reordering.
//!
//! Whenever the popover maps on screen (`connect_map`), it refreshes its rows
//! from the live column order of [`TreeTable`]. When
//! [`TreeTable::has_pinned_column`] is `true` (`TableMode::Tree` and
//! `TableMode::LazyTree`), index `0` is
//! rendered checked and insensitive and secondary columns move within
//! `1..total`. In `TableMode::Flat`, all columns (including index `0`) have
//! active visibility toggles and move buttons across `0..total`.

use gtk::prelude::*;

use crate::spec::{ColumnId, RowId};
use crate::widget::TreeTable;

/// Builds a `gtk::Popover` allowing users to show, hide, and reorder columns.
pub fn build_column_picker<T, Id, R>(table: &TreeTable<T, Id, R>) -> gtk::Popover
where
    T: gtk::glib::object::IsA<gtk::glib::Object>,
    Id: ColumnId,
    R: RowId,
{
    let list_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(8)
        .margin_end(8)
        .build();

    let popover = gtk::Popover::builder().child(&list_box).build();

    let table_for_map = table.clone();
    popover.connect_map(move |_| {
        populate_picker_rows(&list_box, &table_for_map);
    });

    popover
}

fn populate_picker_rows<T, Id, R>(container: &gtk::Box, table: &TreeTable<T, Id, R>)
where
    T: gtk::glib::object::IsA<gtk::glib::Object>,
    Id: ColumnId,
    R: RowId,
{
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }

    let entries = table.columns();
    let total = entries.len();
    let min_index = usize::from(table.has_pinned_column());

    for (idx, entry) in entries.into_iter().enumerate() {
        let is_locked = idx < min_index;
        let id_name = entry.id.to_string();
        let row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .build();

        let check = gtk::CheckButton::builder()
            .label(&entry.title)
            .name(format!("column-picker-{id_name}"))
            .active(if is_locked {
                true
            } else {
                entry.column.is_visible()
            })
            .hexpand(true)
            .sensitive(!is_locked)
            .build();

        if !is_locked {
            let table_toggle = table.clone();
            let col_id = entry.id.clone();
            check.connect_toggled(move |btn| {
                table_toggle.set_column_visible(&col_id, btn.is_active());
            });
        }
        row.append(&check);

        if !is_locked {
            let up_btn = gtk::Button::builder()
                .icon_name("go-up-symbolic")
                .name(format!("column-picker-up-{id_name}"))
                .tooltip_text("Move column left")
                .sensitive(idx > min_index)
                .build();
            {
                let table_up = table.clone();
                let container_up = container.clone();
                let col_id = entry.id.clone();
                up_btn.connect_clicked(move |_| {
                    // Resolve the current position from the live column order
                    // rather than relying on the `idx` captured at build time.
                    let min_index = usize::from(table_up.has_pinned_column());
                    if let Some(pos) = table_up
                        .columns()
                        .iter()
                        .position(|entry| entry.id == col_id)
                        && pos > min_index
                    {
                        table_up.move_column(&col_id, pos - 1);
                    }
                    populate_picker_rows(&container_up, &table_up);
                });
            }
            row.append(&up_btn);

            let down_btn = gtk::Button::builder()
                .icon_name("go-down-symbolic")
                .name(format!("column-picker-down-{id_name}"))
                .tooltip_text("Move column right")
                .sensitive(idx + 1 < total)
                .build();
            {
                let table_down = table.clone();
                let container_down = container.clone();
                let col_id = entry.id;
                down_btn.connect_clicked(move |_| {
                    // Resolve the current position from the live column order
                    // rather than relying on the `idx` captured at build time.
                    let entries = table_down.columns();
                    if let Some(pos) = entries.iter().position(|entry| entry.id == col_id)
                        && pos + 1 < entries.len()
                    {
                        table_down.move_column(&col_id, pos + 1);
                    }
                    populate_picker_rows(&container_down, &table_down);
                });
            }
            row.append(&down_btn);
        }

        container.append(&row);
    }
}

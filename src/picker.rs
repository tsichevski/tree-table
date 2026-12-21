//! Column-chooser popover for visibility toggles and secondary column ordering.
//!
//! # Design Notes
//!
//! A `gtk::Popover` works well attached either to a toolbar `gtk::MenuButton`
//! (via `menu_button.set_popover(Some(&popover))`) or opened on demand from a
//! header context menu:
//!
//! - **Pinned column (`index 0`)**: Rendered checked and insensitive
//!   (`set_sensitive(false)`) so the user can see that the primary column
//!   exists and is intentionally locked rather than missing.
//! - **Secondary columns (`1..`)**: Each row pairs a `gtk::CheckButton`
//!   (bound to [`TreeTable::set_column_visible`]) with `Up` / `Down` buttons
//!   calling [`TreeTable::move_column`], where targets are always clamped to
//!   `>= 1`.
//! - **Live rebuild on `map`**: Populating the popover inside `connect_map`
//!   ensures the list always reflects the current visual column order even if
//!   the user previously reordered columns by dragging headers or called
//!   [`TreeTable::apply_config`].
//! - **Avoiding reference cycles**: Closures attached to popover child widgets
//!   clone [`TreeTable`] (which holds cheap GObject/Rc handles) and rebuild
//!   the box contents cleanly without leaking stale rows across openings.

use gtk::{glib, prelude::*};

use crate::widget::TreeTable;

/// Builds a `gtk::Popover` that lets users toggle visibility and reorder
/// secondary columns (`1..`) on `table`.
///
/// The popover refreshes its rows every time it is mapped (opened), so it stays
/// synchronized with header drag-and-drop and programmatic
/// [`TreeTable::apply_config`] calls.
///
/// # Example Usage
///
/// Attach the returned popover directly to a `gtk::MenuButton`:
/// `button.set_popover(Some(&build_column_picker(&table)));`
pub fn build_column_picker<T: glib::object::IsA<glib::Object>>(
    table: &TreeTable<T>,
) -> gtk::Popover {
    let list_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(8)
        .margin_end(8)
        .build();

    let popover = gtk::Popover::builder().child(&list_box).build();

    let table_for_map = table.clone();
    let container_for_map = list_box.clone();
    popover.connect_map(move |_| {
        populate_picker_rows(&container_for_map, &table_for_map);
    });

    popover
}

/// Clears `container` and appends one control row per column in current visual
/// order (`0..n`).
fn populate_picker_rows<T: glib::object::IsA<glib::Object>>(
    container: &gtk::Box,
    table: &TreeTable<T>,
) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }

    let entries = table.column_entries();
    let total = entries.len();

    for (idx, entry) in entries.into_iter().enumerate() {
        let row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .build();

        let toggle = gtk::CheckButton::builder()
            .label(&entry.title)
            .active(entry.visible)
            .hexpand(true)
            .build();

        if entry.pinned {
            // Keep the primary column visible in the picker so users understand
            // why it cannot be hidden or moved below secondary columns.
            toggle.set_active(true);
            toggle.set_sensitive(false);
            row.append(&toggle);
            container.append(&row);
            continue;
        }

        let table_for_toggle = table.clone();
        let col_id = entry.id.clone();
        toggle.connect_toggled(move |btn| {
            table_for_toggle.set_column_visible(&col_id, btn.is_active());
        });
        row.append(&toggle);

        // Secondary columns occupy indices `1..total`, so index `1` cannot move
        // further up (index `0` belongs to the pinned column) and `total - 1`
        // cannot move further down.
        let up_btn = gtk::Button::builder()
            .icon_name("go-up-symbolic")
            .tooltip_text("Move column left")
            .sensitive(idx > 1)
            .build();
        let down_btn = gtk::Button::builder()
            .icon_name("go-down-symbolic")
            .tooltip_text("Move column right")
            .sensitive(idx + 1 < total)
            .build();

        let table_up = table.clone();
        let container_up = container.clone();
        let id_up = entry.id.clone();
        up_btn.connect_clicked(move |_| {
            let target = (idx as u32).saturating_sub(1).max(1);
            table_up.move_column(&id_up, target);
            populate_picker_rows(&container_up, &table_up);
        });

        let table_down = table.clone();
        let container_down = container.clone();
        let id_down = entry.id.clone();
        down_btn.connect_clicked(move |_| {
            let target = (idx as u32).saturating_add(1);
            table_down.move_column(&id_down, target);
            populate_picker_rows(&container_down, &table_down);
        });

        row.append(&up_btn);
        row.append(&down_btn);
        container.append(&row);
    }
}

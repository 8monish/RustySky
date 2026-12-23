//! Native window commands for the frameless Windows views. Only the title
//! region participates in dragging. Keep the surrounding controls clickable.
use super::{glass, icons::Icon};
use eframe::egui::{
    CursorIcon, PointerButton, Rect, ResizeDirection, Sense, Ui, ViewportCommand, pos2,
};

fn maximized(ui: &Ui) -> bool {
    ui.input(|i| i.viewport().maximized.unwrap_or(false))
}

/// Called in right-to-left layout. The caller decides whether minimizing
/// also transfers the active draft to the floating editor.
pub fn controls(ui: &mut Ui) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let zoomed = maximized(ui);
    if glass::icon(ui, Icon::Close).clicked() {
        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
    }
    let icon = if zoomed {
        Icon::Restore
    } else {
        Icon::Maximize
    };
    if glass::icon(ui, icon).clicked() {
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::Maximized(!zoomed));
    }
    glass::icon(ui, Icon::Minimize).clicked()
}

pub fn drag(ui: &mut Ui, rect: Rect) {
    if !cfg!(windows) || !rect.is_positive() {
        return;
    }
    let title = ui.interact(
        rect,
        ui.scope_id().with("title-drag"),
        Sense::click_and_drag(),
    );
    if title.double_clicked() {
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::Maximized(!maximized(ui)));
    } else if title.drag_started_by(PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
}

/// Keep the edge hit targets inside the outer padding. Start the native
/// resize on press so Windows retains capture beyond the window bounds.
pub fn resize(ui: &mut Ui) {
    use ResizeDirection::*;
    if !cfg!(windows) || maximized(ui) || !ui.is_enabled() {
        return;
    }
    let r = ui.ctx().viewport_rect();
    let pad = r.shrink(5.);
    let corners = r.shrink(10.);
    let x = [
        r.left(),
        pad.left(),
        corners.left(),
        corners.right(),
        pad.right(),
        r.right(),
    ];
    let y = [
        r.top(),
        pad.top(),
        corners.top(),
        corners.bottom(),
        pad.bottom(),
        r.bottom(),
    ];
    for (index, (a, b, c, d, direction, cursor)) in [
        (0, 0, 2, 2, NorthWest, CursorIcon::ResizeNwSe),
        (3, 0, 5, 2, NorthEast, CursorIcon::ResizeNeSw),
        (0, 3, 2, 5, SouthWest, CursorIcon::ResizeNeSw),
        (3, 3, 5, 5, SouthEast, CursorIcon::ResizeNwSe),
        (2, 0, 3, 1, North, CursorIcon::ResizeVertical),
        (2, 4, 3, 5, South, CursorIcon::ResizeVertical),
        (0, 2, 1, 3, West, CursorIcon::ResizeHorizontal),
        (4, 2, 5, 3, East, CursorIcon::ResizeHorizontal),
    ]
    .into_iter()
    .enumerate()
    {
        let rect = Rect::from_min_max(pos2(x[a], y[b]), pos2(x[c], y[d]));
        let id = ui.scope_id().with(("frame-edge", index));
        let grip = ui.interact(rect, id, Sense::drag()).on_hover_cursor(cursor);
        if grip.drag_started_by(PointerButton::Primary) {
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::BeginResize(direction));
        }
    }
}

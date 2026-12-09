//! Split window (`View › Window › Split`, Ctrl+Alt+S): two stacked views of the same live
//! document inside one window, each with its own scroll position, separated by a draggable
//! horizontal divider (`craft::ui::canvas::SplitViews`).

use std::sync::Arc;

use craft::pages::ui::PageViewState;
use craft::ui::canvas::{PanePress, SplitAt, SplitLayout, SplitViews};
use craft::ui::contract::Bind;
use egui::{PointerButton, Rect, Ui, pos2};
use serde_json::json;
use wordcraft_layout::DocLayout;

use super::ShownPages;
use crate::WordApp;

/// Half-thickness (screen points) of the hit band around the split divider used for double-click
/// removal and to avoid treating divider drags as pane clicks.
const DIVIDER_HALF_BAND: f32 = 5.0;

/// Which pane of a split window owns keyboard focus, caret following, rulers, balloons, mini
/// toolbar, context menu and status-bar page number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ActivePane {
    #[default]
    Top,
    Bottom,
}

impl ActivePane {
    pub(crate) fn index(self) -> usize {
        match self {
            Self::Top => 0,
            Self::Bottom => 1,
        }
    }

    pub(crate) fn from_index(index: usize) -> Self {
        if index == 1 { Self::Bottom } else { Self::Top }
    }
}

/// Per-window split state kept on [`super::CanvasState`].
pub(crate) struct SplitState {
    /// Bottom pane's page view state (independent scroll offset, current page, zoom/fit).
    pub(crate) bottom_view: PageViewState,
    /// Top pane's last shown pages (rect, placed pages, laid rects, canvas id).
    pub(crate) top_shown: ShownPages,
    /// Bottom pane's last shown pages.
    pub(crate) bottom_shown: ShownPages,
    /// Divider placement (`SplitAt::rows[0]`, default 0.5).
    pub(crate) at: SplitAt,
    /// Which pane is currently active.
    pub(crate) active: ActivePane,
    /// Whether split was open on the previous frame (for enter/exit transitions).
    pub(crate) open: bool,
    /// Full canvas rect last frame while split was open.
    pub(crate) full_rect: Rect,
    /// Exact horizontal divider hit band recorded from `SplitViews`'s two pane rects.
    pub(crate) divider_rect: Rect,
}

impl Default for SplitState {
    fn default() -> Self {
        SplitState {
            bottom_view: PageViewState::default(),
            top_shown: ShownPages::default(),
            bottom_shown: ShownPages::default(),
            at: SplitAt::default(),
            active: ActivePane::Top,
            open: false,
            full_rect: Rect::NOTHING,
            divider_rect: Rect::NOTHING,
        }
    }
}

/// Handles enter/exit transitions for split mode so entering initializes the bottom pane from the
/// current view and leaving preserves the active pane's scroll position.
pub(super) fn sync_transition(app: &mut WordApp, is_split: bool) {
    if is_split && !app.canvas.split.open {
        let mut bottom = app.canvas.view.clone();
        bottom.go_to = None;
        bottom.turn = None;
        app.canvas.split.bottom_view = bottom;
        app.canvas.split.at = SplitAt::default();
        app.canvas.split.active = ActivePane::Top;
        app.canvas.split.top_shown = app.canvas.shown.clone();
        app.canvas.split.bottom_shown = ShownPages::default();
        app.canvas.split.full_rect = Rect::NOTHING;
        app.canvas.split.divider_rect = Rect::NOTHING;
        app.canvas.split.open = true;
        app.canvas.focus_pending = true;
    } else if !is_split && app.canvas.split.open {
        if app.canvas.split.active == ActivePane::Bottom {
            app.canvas.view = std::mem::take(&mut app.canvas.split.bottom_view);
            app.canvas.shown = std::mem::take(&mut app.canvas.split.bottom_shown);
            app.canvas.split.top_shown = ShownPages::default();
        } else {
            app.canvas.shown = std::mem::take(&mut app.canvas.split.top_shown);
            app.canvas.split.bottom_view = PageViewState::default();
            app.canvas.split.bottom_shown = ShownPages::default();
        }
        app.canvas.split.active = ActivePane::Top;
        app.canvas.split.full_rect = Rect::NOTHING;
        app.canvas.split.divider_rect = Rect::NOTHING;
        app.canvas.split.open = false;
        app.canvas.focus_pending = true;
    }
}

/// Screen band around the horizontal divider line from the last split pass.
fn divider_band(split: &SplitState, full: Rect) -> Rect {
    if split.divider_rect != Rect::NOTHING {
        return split.divider_rect;
    }
    let area = if split.full_rect != Rect::NOTHING { split.full_rect } else { full };
    let frac = split.at.rows.first().copied().unwrap_or(0.5).clamp(0.0, 1.0);
    let y = area.top() + area.height() * frac;
    Rect::from_min_max(pos2(area.left(), y - DIVIDER_HALF_BAND), pos2(area.right(), y + DIVIDER_HALF_BAND))
}

/// Switches keyboard focus and active editing to `pane` without scrolling it to the caret.
pub(super) fn activate_pane(app: &mut WordApp, ctx: &egui::Context, pane: ActivePane) {
    app.canvas.split.active = pane;
    let shown = match pane {
        ActivePane::Top => app.canvas.split.top_shown.clone(),
        ActivePane::Bottom => app.canvas.split.bottom_shown.clone(),
    };
    if shown.canvas.is_some() {
        app.canvas.shown = shown;
    }
    app.canvas.focus_page(ctx);
}

/// Whether `pos` hits the base canvas layer rather than an overlay (popup, menu, mini toolbar,
/// floating pane, dropped ribbon, or dialog).
fn pointer_on_canvas_layer(ctx: &egui::Context, pos: egui::Pos2) -> bool {
    ctx.layer_id_at(pos).is_none_or(|l| l.order == egui::Order::Background)
}

/// Checks pre-pass pointer interactions for split mode:
/// - Double-clicking the divider removes the split (Word parity), returning `false` so this frame
///   falls straight through to the single-pane canvas.
/// - Clicking inside the inactive pane activates it before drawing so the very first click places
///   the caret and starts any drag without requiring an extra activation click.
pub(super) fn handle_pre_pass(app: &mut WordApp, ctx: &egui::Context, full: Rect) -> bool {
    if app.modal_open() || app.canvas.context_menu_open || egui::Popup::is_any_open(ctx) {
        return true;
    }
    let div_band = divider_band(&app.canvas.split, full);
    let double_click_pos = ctx.input(|i| {
        i.pointer.button_double_clicked(PointerButton::Primary).then(|| i.pointer.interact_pos().or_else(|| i.pointer.latest_pos())).flatten()
    });
    if let Some(pos) = double_click_pos
        && div_band.contains(pos)
        && pointer_on_canvas_layer(ctx, pos)
    {
        let _ = app.run("view.split", json!({"value": false}));
        sync_transition(app, app.session.view.split);
        ctx.request_repaint();
        return false;
    }
    let press_pos = ctx.input(|i| {
        if i.pointer.button_pressed(PointerButton::Primary) || i.pointer.button_pressed(PointerButton::Secondary) {
            i.pointer.press_origin().or_else(|| i.pointer.interact_pos())
        } else {
            None
        }
    });
    if let Some(pos) = press_pos
        && !div_band.contains(pos)
        && pointer_on_canvas_layer(ctx, pos)
    {
        let target = if app.canvas.split.top_shown.rect.contains(pos) {
            Some(ActivePane::Top)
        } else if app.canvas.split.bottom_shown.rect.contains(pos) {
            Some(ActivePane::Bottom)
        } else {
            None
        };
        if let Some(pane) = target
            && pane != app.canvas.split.active
        {
            activate_pane(app, ctx, pane);
        }
    }
    true
}

/// Renders both stacked document panes inside `SplitViews` with a draggable horizontal divider.
pub(super) fn show_split(app: &mut WordApp, ui: &mut Ui, layout: &Arc<DocLayout>, full: Rect) {
    let active_idx = app.canvas.split.active.index();
    let mut at = app.canvas.split.at.clone();
    let mut top_bottom = None;
    let mut bottom_top = None;
    let views = SplitViews::new(tl!("Document views"), SplitLayout::TwoUpHorizontal, Bind::bound(&mut at))
        .active(active_idx)
        .pane_press(PanePress::Interact)
        .show_panes(ui, |ui, _cx, pane| {
            let which = ActivePane::from_index(pane.index);
            match which {
                ActivePane::Top => top_bottom = Some(pane.rect.bottom()),
                ActivePane::Bottom => bottom_top = Some(pane.rect.top()),
            }
            ui.push_id(("wordcraft.split.pane", pane.index), |ui| {
                super::show_page_pane(app, ui, layout, pane.rect, Some(which));
            });
        });
    app.canvas.split.at = at;
    app.canvas.split.full_rect = full;
    if let (Some(tb), Some(bt)) = (top_bottom, bottom_top) {
        app.canvas.split.divider_rect =
            Rect::from_min_max(pos2(full.left(), tb.min(bt) - DIVIDER_HALF_BAND), pos2(full.right(), tb.max(bt) + DIVIDER_HALF_BAND));
    }
    if let Some(idx) = views.output.activated {
        let next = ActivePane::from_index(idx);
        if next != app.canvas.split.active {
            activate_pane(app, ui.ctx(), next);
            ui.ctx().request_repaint();
        }
    }
}

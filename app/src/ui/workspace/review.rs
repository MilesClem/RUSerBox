use std::{sync::Arc, time::Instant};

use android_activity::AndroidApp;
use egui::{
    Button, Color32, CornerRadius, Event, Pos2, Rect, Sense, Stroke, TextEdit, Ui, Vec2, pos2, vec2,
};
use ruserbox_terminal::{GridPoint, SearchResults, TextRange};
use tokio::{runtime::Handle, sync::oneshot};

use crate::{
    graphics::terminal::TerminalViewport,
    platform::ime::android::copy_clipboard,
    services::{
        terminal::{InteractionError, Review, Snapshot, TerminalControl},
        workspace::TabId,
    },
    theme::{Palette, Rgb},
};

use super::Field;

const LONG_PRESS_SECS: f64 = 0.35;
const LONG_PRESS_MAX_MOVE: f32 = 12.0;
const DOUBLE_TAP_SECS: f64 = 0.35;
const DOUBLE_TAP_MAX_DIST: f32 = 28.0;
const HANDLE_HIT_SIZE: f32 = 36.0;
const HANDLE_RADIUS: f32 = 7.0;
const FLING_MIN_VELOCITY: f32 = 2.0;
const FLING_STOP_VELOCITY: f32 = 0.7;
const FLING_DAMPING: f32 = 5.5;
const EDGE_AUTOSCROLL_MARGIN: f32 = 28.0;

#[derive(Clone, Copy)]
pub(super) enum OpenAction {
    Browse,
    Search,
    ScrollRows(isize),
    SelectWord { row_from_top: usize, column: usize },
    SelectLine { row_from_top: usize },
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum DragMode {
    #[default]
    None,
    Scroll,
    Select(GridPoint),
    HandleStart,
    HandleEnd,
}

#[derive(Default)]
pub(super) struct Inspector {
    owner: Option<TabId>,
    review: Option<Arc<Review>>,
    job: Option<oneshot::Receiver<Update>>,
    frame: Option<Arc<Snapshot>>,
    first_row: Option<usize>,
    pub query: String,
    pub selection: Option<TextRange>,
    drag_mode: DragMode,
    search: Option<Matches>,
    search_open: bool,
    focus_search: bool,
    pending_open: Option<OpenAction>,
    close_after_copy: bool,
    clipboard: Option<String>,
    error: Option<&'static str>,
    // Touch long-press / multi-tap tracking
    press_start_time: Option<f64>,
    press_origin: Option<Pos2>,
    last_tap_time: f64,
    last_tap_pos: Option<Pos2>,
    tap_count: u8,
    // Smooth 1:1 scroll & exponential kinetic fling state
    scroll_accum_px: f32,
    scroll_velocity: f32,
    last_frame_time: Option<Instant>,
    edge_scroll_accum: f32,
}

struct Matches {
    query: String,
    found: SearchResults,
    current: usize,
}

enum Update {
    Open(Result<Arc<Review>, InteractionError>),
    Copy(Result<String, InteractionError>),
    Search(String, Result<SearchResults, InteractionError>),
}

impl Inspector {
    pub fn active(&self) -> bool {
        self.owner.is_some()
    }

    pub fn ready(&self) -> bool {
        self.review.is_some()
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    pub fn sync_owner(&mut self, focused: Option<TabId>) {
        if self.owner.is_some() && self.owner != focused {
            self.close();
        }
    }

    pub fn close(&mut self) {
        // Keep a running job's reply slot until completion to bound work even
        // when users dismiss and reopen the panel rapidly.
        *self = Self {
            job: self.job.take(),
            ..Self::default()
        };
    }

    pub fn open(
        &mut self,
        runtime: &Handle,
        app: &AndroidApp,
        tab: TabId,
        control: Arc<TerminalControl>,
        action: OpenAction,
    ) {
        if self.active() || self.busy() {
            return;
        }
        self.owner = Some(tab);
        self.search_open = matches!(action, OpenAction::Search);
        self.focus_search = matches!(action, OpenAction::Search);
        self.pending_open = Some(action);
        let (reply, receiver) = oneshot::channel();
        self.job = Some(receiver);
        let waker = app.create_waker();
        runtime.spawn(async move {
            let result = control.review().await;
            if reply.send(Update::Open(result)).is_ok() {
                waker.wake();
            }
        });
    }

    pub fn poll(&mut self) -> bool {
        let Some(job) = &mut self.job else {
            return false;
        };
        let update = match job.try_recv() {
            Ok(update) => Some(update),
            Err(oneshot::error::TryRecvError::Empty) => return false,
            Err(oneshot::error::TryRecvError::Closed) => None,
        };
        self.job = None;
        if !self.active() {
            return true;
        }
        match update {
            Some(Update::Open(Ok(review))) => {
                self.review = Some(review);
            }
            Some(Update::Copy(Ok(text))) if text.is_empty() => {
                self.close_after_copy = false;
                self.error = Some("Selection contains no text");
            }
            Some(Update::Copy(Ok(text))) => self.clipboard = Some(text),
            Some(Update::Search(query, Ok(found))) if query == self.query => {
                self.search = Some(Matches {
                    query,
                    found,
                    current: 0,
                });
                self.reveal_match();
            }
            Some(Update::Search(query, _)) if query != self.query => {}
            Some(
                Update::Open(Err(error)) | Update::Copy(Err(error)) | Update::Search(_, Err(error)),
            ) => {
                self.close_after_copy = false;
                self.error = Some(match error {
                    InteractionError::Busy | InteractionError::StaleView => {
                        "Terminal is updating. Close history and try again."
                    }
                    InteractionError::TextTooLarge => {
                        "Selection or search text exceeds the size limit"
                    }
                    _ => "Terminal text is unavailable",
                });
            }
            None => {
                self.close_after_copy = false;
                self.error = Some("Terminal text operation did not finish");
            }
            Some(Update::Search(_, Ok(_))) => unreachable!("handled both query states"),
        }
        true
    }

    pub fn controls(&mut self, ui: &mut Ui, app: &AndroidApp, runtime: &Handle) {
        if let Some(text) = self.clipboard.take() {
            if copy_clipboard(app, &text).is_err() {
                self.close_after_copy = false;
                self.error = Some("Clipboard is unavailable");
            } else if std::mem::take(&mut self.close_after_copy) {
                self.close();
                return;
            }
        }
        let Some(review) = self.review.as_ref().cloned() else {
            if let Some(error) = self.error {
                ui.label(error);
            } else if self.busy() {
                ui.label("Reading terminal history…");
            }
            return;
        };
        if std::mem::take(&mut self.focus_search) {
            ui.memory_mut(|memory| memory.request_focus(Field::Search.id()));
        }
        let rows = self
            .frame
            .as_ref()
            .map_or(1, |frame| frame.dimensions.rows());
        let last = review.last_page(rows);
        let first = self.first_row.unwrap_or(last).min(last);

        egui::ScrollArea::horizontal()
            .id_salt("terminal_review_actions")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let field_focused = ui.memory(|m| m.has_focus(Field::Search.id()));
                    let shortcut = !field_focused
                        && ui.input(|input| {
                            input
                                .events
                                .iter()
                                .any(|event| matches!(event, Event::Copy))
                        });
                    if let Some(selection) = self.selection {
                        if ui.add_enabled(!self.busy(), Button::new("Copy")).clicked()
                            || (!self.busy() && shortcut)
                        {
                            self.close_after_copy = true;
                            let review = review.clone();
                            self.run(runtime, app, move || {
                                Update::Copy(review.selected_text(selection))
                            });
                        }
                        if ui.button("Line").clicked()
                            && let Some(frame) = &self.frame
                        {
                            let norm = normalize(selection);
                            self.selection = Some(select_line(frame, norm.start.row));
                        }
                        if ui.button("Clear").clicked() {
                            self.selection = None;
                        }
                    }
                    if ui.selectable_label(self.search_open, "Find").clicked() {
                        self.search_open = !self.search_open;
                        if self.search_open {
                            self.focus_search = true;
                        } else {
                            ui.memory_mut(|m| m.surrender_focus(Field::Search.id()));
                        }
                    }
                    if first > 0 && ui.button("Top").clicked() {
                        self.seek(0);
                    }
                    if first < last && ui.button("Bottom").clicked() {
                        self.seek(last);
                    }
                    if last > 0 {
                        ui.label(format!("{}/{}", last.saturating_sub(first), last));
                    }
                    if ui.button("Live").clicked() {
                        ui.memory_mut(|m| m.surrender_focus(Field::Search.id()));
                        self.close();
                    }
                });
            });

        if self.search_open {
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.query)
                        .id(Field::Search.id())
                        .char_limit(Field::Search.limit())
                        .desired_width(150.0)
                        .hint_text("Find in terminal"),
                );
                if ui
                    .add_enabled(!self.busy() && !self.query.is_empty(), Button::new("Find"))
                    .clicked()
                {
                    let query = self.query.clone();
                    self.run(runtime, app, move || {
                        let found = review.find_text(&query);
                        Update::Search(query, found)
                    });
                }
                if let Some(matches) = self
                    .search
                    .as_mut()
                    .filter(|matches| matches.query == self.query)
                {
                    let count = matches.found.matches.len();
                    if count == 0 {
                        ui.label("0");
                    } else {
                        let previous = ui.button("Prev").clicked();
                        let next = ui.button("Next").clicked();
                        if previous || next {
                            matches.current = if previous {
                                (matches.current + count - 1) % count
                            } else {
                                (matches.current + 1) % count
                            };
                        }
                        ui.label(format!(
                            "{}/{}{}",
                            matches.current + 1,
                            count,
                            if matches.found.truncated { "+" } else { "" }
                        ));
                        if previous || next {
                            self.reveal_match();
                        }
                    }
                }
            });
        }
        if let Some(error) = self.error {
            ui.label(error);
        }
    }

    fn run(
        &mut self,
        runtime: &Handle,
        app: &AndroidApp,
        operation: impl FnOnce() -> Update + Send + 'static,
    ) {
        let (reply, receiver) = oneshot::channel();
        self.job = Some(receiver);
        self.error = None;
        let waker = app.create_waker();
        runtime.spawn_blocking(move || {
            if !reply.is_closed() && reply.send(operation()).is_ok() {
                waker.wake();
            }
        });
    }

    fn seek(&mut self, first: usize) {
        self.first_row = Some(first);
        self.scroll_velocity = 0.0;
        self.scroll_accum_px = 0.0;
    }

    fn reveal_match(&mut self) {
        if let Some(found) = self.highlight() {
            self.selection = None;
            let rows = self
                .frame
                .as_ref()
                .map_or(1, |frame| frame.dimensions.rows());
            self.seek(found.start.row.saturating_sub(rows / 3));
        }
    }

    pub fn highlight(&self) -> Option<TextRange> {
        let matches = self
            .search
            .as_ref()
            .filter(|matches| matches.query == self.query)?;
        matches.found.matches.get(matches.current).copied()
    }

    pub fn frame(&mut self, viewport: TerminalViewport) -> Option<Arc<Snapshot>> {
        let review = self.review.as_ref()?;
        let capacity = viewport.dimensions()?.rows();
        let last = review.last_page(capacity);
        if let Some(action) = self.pending_open.take() {
            match action {
                OpenAction::Browse | OpenAction::Search => {
                    self.first_row = Some(last);
                }
                OpenAction::ScrollRows(delta) => {
                    self.first_row = Some(last.saturating_add_signed(delta).min(last));
                }
                OpenAction::SelectWord {
                    row_from_top,
                    column,
                } => {
                    self.first_row = Some(last);
                    let snap = review.page(last, capacity);
                    let row =
                        snap.first_row + row_from_top.min(snap.dimensions.rows().saturating_sub(1));
                    let col = column.min(snap.dimensions.columns().saturating_sub(1));
                    self.selection = Some(select_word(&snap, GridPoint { row, column: col }));
                    self.frame = Some(Arc::new(snap));
                    return self.frame.clone();
                }
                OpenAction::SelectLine { row_from_top } => {
                    self.first_row = Some(last);
                    let snap = review.page(last, capacity);
                    let row =
                        snap.first_row + row_from_top.min(snap.dimensions.rows().saturating_sub(1));
                    self.selection = Some(select_line(&snap, row));
                    self.frame = Some(Arc::new(snap));
                    return self.frame.clone();
                }
            }
        }
        let first = self.first_row.unwrap_or(last).min(last);
        if self.frame.as_ref().is_none_or(|frame| {
            frame.first_row != first || frame.dimensions.rows() != capacity.min(review.rows())
        }) {
            self.frame = Some(Arc::new(review.page(first, capacity)));
        }
        self.frame.clone()
    }

    pub fn interact(
        &mut self,
        ui: &Ui,
        viewport: TerminalViewport,
        frame: &Snapshot,
        palette: Palette,
    ) {
        let now = Instant::now();
        let dt = self
            .last_frame_time
            .replace(now)
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
            .unwrap_or(0.016)
            .clamp(0.001, 0.05);

        let area = GridArea::new(ui, viewport, frame);
        let rows = frame.dimensions.rows();
        let last = self
            .review
            .as_ref()
            .expect("review frame has an owner")
            .last_page(rows);
        let mut current_first = frame.first_row;

        // 1. Draggable Termux-style start/end selection handles (flat Gruvbox accent)
        let mut handle_active = false;
        if let Some(range) = self.selection {
            let norm = normalize(range);
            let accent = color(palette.surfaces.accent);
            let on_accent = color(palette.surfaces.on_accent);

            if let Some(start_anchor) = area.start_handle_anchor(norm.start) {
                let hit = handle_hit_rect(start_anchor);
                let resp = ui.interact(hit, ui.scope_id().with("sel-handle-start"), Sense::drag());
                paint_handle(ui, start_anchor, accent, on_accent, true);
                if resp.drag_started() {
                    self.drag_mode = DragMode::HandleStart;
                    self.scroll_velocity = 0.0;
                }
                if self.drag_mode == DragMode::HandleStart {
                    handle_active = true;
                    if let Some(pos) = resp.interact_pointer_pos() {
                        current_first =
                            self.edge_autoscroll(ui, &area, pos, current_first, last, dt);
                        let target_pos = pos2(pos.x, pos.y - area.cell_h * 0.65);
                        let pt = area.cell(target_pos);
                        let updated = TextRange {
                            start: pt,
                            end: norm.end,
                        };
                        self.selection = Some(non_empty_range(updated, pt));
                    }
                    if resp.drag_stopped() {
                        self.drag_mode = DragMode::None;
                    }
                }
            }

            if let Some(end_anchor) = area.end_handle_anchor(norm.end) {
                let hit = handle_hit_rect(end_anchor);
                let resp = ui.interact(hit, ui.scope_id().with("sel-handle-end"), Sense::drag());
                paint_handle(ui, end_anchor, accent, on_accent, false);
                if resp.drag_started() {
                    self.drag_mode = DragMode::HandleEnd;
                    self.scroll_velocity = 0.0;
                }
                if self.drag_mode == DragMode::HandleEnd {
                    handle_active = true;
                    if let Some(pos) = resp.interact_pointer_pos() {
                        current_first =
                            self.edge_autoscroll(ui, &area, pos, current_first, last, dt);
                        let target_pos = pos2(pos.x, pos.y - area.cell_h * 0.65);
                        let pt = area.cell(target_pos);
                        let end = point_after_cell(frame, pt);
                        let updated = TextRange {
                            start: norm.start,
                            end,
                        };
                        self.selection = Some(non_empty_range(updated, pt));
                    }
                    if resp.drag_stopped() {
                        self.drag_mode = DragMode::None;
                    }
                }
            }
        }

        // 2. Main terminal grid interaction: smooth scroll, kinetic fling, long-press / double-tap / triple-tap selection
        let input = ui.interact(
            area.rect,
            ui.scope_id().with("terminal-selection"),
            Sense::click_and_drag(),
        );
        let (input_time, pointer_down, pointer_pos, focused) = ui.input(|i| {
            (
                i.time,
                i.pointer.primary_down(),
                i.pointer.interact_pos(),
                i.focused,
            )
        });

        if !handle_active {
            if input.is_pointer_button_down_on() {
                // Any touch stops ongoing fling immediately.
                self.scroll_velocity = 0.0;
                if self.press_start_time.is_none() {
                    self.press_start_time = Some(input_time);
                    self.press_origin = pointer_pos;
                } else if self.drag_mode == DragMode::None
                    && let (Some(started), Some(origin), Some(pos)) =
                        (self.press_start_time, self.press_origin, pointer_pos)
                {
                    let held = input_time - started;
                    if pos.distance(origin) <= LONG_PRESS_MAX_MOVE {
                        if held >= LONG_PRESS_SECS {
                            let pt = area.cell(pos);
                            self.selection = Some(select_word(frame, pt));
                            self.drag_mode = DragMode::Select(pt);
                            self.press_start_time = None;
                        } else {
                            // Wake once when the long-press threshold is reached.
                            let remaining = (LONG_PRESS_SECS - held).max(0.01);
                            ui.ctx().request_repaint_after_secs(remaining as f32);
                        }
                    }
                }
            } else if !pointer_down {
                self.press_start_time = None;
                self.press_origin = None;
            }

            if input.drag_started() && self.drag_mode == DragMode::None {
                self.drag_mode = DragMode::Scroll;
                self.scroll_accum_px = 0.0;
                self.scroll_velocity = 0.0;
            }

            match self.drag_mode {
                DragMode::Scroll => {
                    let dy = input.drag_delta().y;
                    if dy.abs() > 0.0 {
                        // Finger dragging down pulls older rows into view (decreasing first_row).
                        self.scroll_accum_px -= dy;
                        let step_rows = (self.scroll_accum_px / area.cell_h).trunc();
                        if step_rows != 0.0 {
                            self.scroll_accum_px -= step_rows * area.cell_h;
                            current_first = current_first
                                .saturating_add_signed(step_rows as isize)
                                .min(last);
                            self.first_row = Some(current_first);
                        }
                        let inst_vel = (-dy / area.cell_h) / dt;
                        self.scroll_velocity = self.scroll_velocity * 0.65 + inst_vel * 0.35;
                    }
                    if input.drag_stopped() {
                        if self.scroll_velocity.abs() < FLING_MIN_VELOCITY {
                            self.scroll_velocity = 0.0;
                        } else {
                            self.scroll_velocity = self.scroll_velocity.clamp(-140.0, 140.0);
                        }
                        self.drag_mode = DragMode::None;
                    }
                }
                DragMode::Select(anchor) => {
                    if let Some(pos) = input.interact_pointer_pos() {
                        current_first =
                            self.edge_autoscroll(ui, &area, pos, current_first, last, dt);
                        let end = area.cell(pos);
                        let lo = anchor.min(end);
                        let hi = anchor.max(end);
                        self.selection = Some(TextRange {
                            start: lo,
                            end: point_after_cell(frame, hi),
                        });
                    }
                    if input.drag_stopped() || !pointer_down {
                        self.drag_mode = DragMode::None;
                    }
                }
                DragMode::None | DragMode::HandleStart | DragMode::HandleEnd => {}
            }

            // Double-tap selects word, triple-tap selects full logical line (foot/Termux).
            if input.clicked()
                && let Some(pos) = input.interact_pointer_pos()
            {
                let close = self
                    .last_tap_pos
                    .is_some_and(|prev| prev.distance(pos) <= DOUBLE_TAP_MAX_DIST)
                    && (input_time - self.last_tap_time) <= DOUBLE_TAP_SECS;
                self.tap_count = if close {
                    self.tap_count.saturating_add(1)
                } else {
                    1
                };
                self.last_tap_time = input_time;
                self.last_tap_pos = Some(pos);
                let pt = area.cell(pos);
                match self.tap_count {
                    2 => self.selection = Some(select_word(frame, pt)),
                    3 => {
                        self.selection = Some(select_line(frame, pt.row));
                        self.tap_count = 0;
                    }
                    _ => {}
                }
            }
        }

        if !focused {
            self.drag_mode = DragMode::None;
            self.scroll_velocity = 0.0;
            self.press_start_time = None;
        }

        // 3. Smooth exponential kinetic fling coasting
        if self.drag_mode == DragMode::None && self.scroll_velocity.abs() >= FLING_STOP_VELOCITY {
            let delta_rows = self.scroll_velocity * dt;
            self.scroll_accum_px += delta_rows * area.cell_h;
            let step = (self.scroll_accum_px / area.cell_h).trunc();
            if step != 0.0 {
                self.scroll_accum_px -= step * area.cell_h;
                let next = current_first.saturating_add_signed(step as isize).min(last);
                if next == current_first {
                    self.scroll_velocity = 0.0;
                } else {
                    current_first = next;
                    self.first_row = Some(current_first);
                }
            }
            self.scroll_velocity *= (-FLING_DAMPING * dt).exp();
            if self.scroll_velocity.abs() >= FLING_STOP_VELOCITY {
                ui.ctx().request_repaint();
            } else {
                self.scroll_velocity = 0.0;
                self.scroll_accum_px = 0.0;
            }
        }

        // 4. Hardware mouse wheel & PageUp/PageDown keys
        let search_focused = ui.memory(|m| m.has_focus(Field::Search.id()));
        let scroll = ui.input(|i| {
            let mut by = 0isize;
            if input.hovered() {
                for event in &i.events {
                    if let Event::MouseWheel { delta, .. } = event {
                        by -= (delta.y * 3.0).round().clamp(-18.0, 18.0) as isize;
                    }
                }
            }
            if !search_focused {
                if i.key_pressed(egui::Key::PageUp) {
                    by -= rows as isize;
                }
                if i.key_pressed(egui::Key::PageDown) {
                    by += rows as isize;
                }
            }
            by
        });
        if scroll != 0 {
            self.seek(current_first.saturating_add_signed(scroll).min(last));
        }
    }

    fn edge_autoscroll(
        &mut self,
        ui: &Ui,
        area: &GridArea,
        pos: Pos2,
        current_first: usize,
        last: usize,
        dt: f32,
    ) -> usize {
        let dir = if pos.y < area.rect.min.y + EDGE_AUTOSCROLL_MARGIN {
            -1.0f32
        } else if pos.y > area.rect.max.y - EDGE_AUTOSCROLL_MARGIN {
            1.0f32
        } else {
            self.edge_scroll_accum = 0.0;
            return current_first;
        };
        self.edge_scroll_accum += dir * 14.0 * dt;
        let step = self.edge_scroll_accum.trunc();
        if step != 0.0 {
            self.edge_scroll_accum -= step;
            let next = current_first.saturating_add_signed(step as isize).min(last);
            self.first_row = Some(next);
            ui.ctx().request_repaint();
            next
        } else {
            ui.ctx().request_repaint();
            current_first
        }
    }
}

pub(super) struct GridArea {
    pub rect: Rect,
    pub cell_w: f32,
    pub cell_h: f32,
    first_row: usize,
    columns: usize,
    rows: usize,
}

impl GridArea {
    pub fn new(ui: &Ui, viewport: TerminalViewport, frame: &Snapshot) -> Self {
        let [x, y] = viewport.origin.map(|n| n as f32 / ui.pixels_per_point());
        let visible = viewport.dimensions().expect("valid viewport");
        let grid = frame.dimensions;
        let rows = visible.rows().min(grid.rows());
        let columns = visible.columns().min(grid.columns());
        let [cw, ch] = viewport.cell.map(|n| n as f32 / ui.pixels_per_point());
        let rect =
            Rect::from_min_size(pos2(x, y), Vec2::new(columns as f32 * cw, rows as f32 * ch));
        Self {
            rect,
            cell_w: cw.max(1.0),
            cell_h: ch.max(1.0),
            first_row: frame.first_row,
            rows,
            columns,
        }
    }

    pub fn cell(&self, pos: Pos2) -> GridPoint {
        let fraction = (pos - self.rect.min) / self.rect.size();
        let row_offset = (fraction.y.clamp(0.0, 1.0) * self.rows as f32) as usize;
        let col = (fraction.x.clamp(0.0, 1.0) * self.columns as f32) as usize;
        GridPoint {
            row: self.first_row + row_offset.min(self.rows.saturating_sub(1)),
            column: col.min(self.columns.saturating_sub(1)),
        }
    }

    fn start_handle_anchor(&self, start: GridPoint) -> Option<Pos2> {
        let rel_row = start.row.checked_sub(self.first_row)?;
        if rel_row >= self.rows {
            return None;
        }
        let col = start.column.min(self.columns);
        Some(pos2(
            self.rect.min.x + col as f32 * self.cell_w,
            self.rect.min.y + (rel_row + 1) as f32 * self.cell_h,
        ))
    }

    fn end_handle_anchor(&self, end: GridPoint) -> Option<Pos2> {
        let (row, col) = if end.column == 0 && end.row > self.first_row {
            (end.row - 1, self.columns)
        } else {
            (end.row, end.column.min(self.columns))
        };
        let rel_row = row.checked_sub(self.first_row)?;
        if rel_row >= self.rows {
            return None;
        }
        Some(pos2(
            self.rect.min.x + col as f32 * self.cell_w,
            self.rect.min.y + (rel_row + 1) as f32 * self.cell_h,
        ))
    }
}

fn handle_hit_rect(anchor: Pos2) -> Rect {
    Rect::from_center_size(
        pos2(anchor.x, anchor.y + HANDLE_RADIUS + 4.0),
        vec2(HANDLE_HIT_SIZE, HANDLE_HIT_SIZE),
    )
}

fn paint_handle(ui: &Ui, anchor: Pos2, accent: Color32, on_accent: Color32, is_start: bool) {
    let painter = ui.painter();
    let offset_x = if is_start {
        -HANDLE_RADIUS * 0.65
    } else {
        HANDLE_RADIUS * 0.65
    };
    let center = pos2(anchor.x + offset_x, anchor.y + HANDLE_RADIUS + 3.0);
    // Flat vertical stem connecting selection edge to finger grab pill (no shadows).
    painter.line_segment([anchor, pos2(anchor.x, center.y)], Stroke::new(2.0, accent));
    painter.rect_filled(
        Rect::from_center_size(center, vec2(HANDLE_RADIUS * 2.1, HANDLE_RADIUS * 2.1)),
        CornerRadius::same(HANDLE_RADIUS as u8),
        accent,
    );
    painter.circle_filled(center, 2.0, on_accent);
}

fn normalize(range: TextRange) -> TextRange {
    TextRange {
        start: range.start.min(range.end),
        end: range.start.max(range.end),
    }
}

fn non_empty_range(range: TextRange, fallback: GridPoint) -> TextRange {
    let norm = normalize(range);
    if norm.start < norm.end {
        norm
    } else {
        TextRange {
            start: fallback,
            end: GridPoint {
                row: fallback.row,
                column: fallback.column + 1,
            },
        }
    }
}

fn point_after_cell(frame: &Snapshot, point: GridPoint) -> GridPoint {
    let (_, end_col) = cell_span(frame, point.row, point.column);
    GridPoint {
        row: point.row,
        column: end_col,
    }
}

fn cell_span(frame: &Snapshot, row: usize, col: usize) -> (usize, usize) {
    let stride = frame.dimensions.columns();
    let Some(rel_row) = row.checked_sub(frame.first_row) else {
        return (col, col + 1);
    };
    if rel_row >= frame.dimensions.rows() || stride == 0 {
        return (col, col + 1);
    }
    let mut start = col.min(stride - 1);
    let base = rel_row * stride;
    if frame.cells[base + start].width() == 0 && start > 0 {
        start -= 1;
    }
    let width = usize::from(frame.cells[base + start].width()).max(1);
    (start, (start + width).min(stride))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WordClass {
    Whitespace,
    Word,
    Cjk,
    Delimiter,
}

fn classify_cell(text: &str) -> WordClass {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return WordClass::Whitespace;
    }
    let Some(ch) = trimmed.chars().next() else {
        return WordClass::Whitespace;
    };
    if matches!(
        ch as u32,
        0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x323AF
    ) {
        return WordClass::Cjk;
    }
    // Foot / Termux word characters: keep paths, URLs, flags, identifiers intact.
    if ch.is_alphanumeric()
        || matches!(
            ch,
            '_' | '-' | '.' | '/' | ':' | '~' | '@' | '+' | '%' | '=' | '?' | '#'
        )
    {
        WordClass::Word
    } else {
        WordClass::Delimiter
    }
}

pub(super) fn select_word(frame: &Snapshot, point: GridPoint) -> TextRange {
    let stride = frame.dimensions.columns();
    let Some(rel_row) = point.row.checked_sub(frame.first_row) else {
        return TextRange {
            start: point,
            end: GridPoint {
                row: point.row,
                column: point.column + 1,
            },
        };
    };
    if rel_row >= frame.dimensions.rows() || stride == 0 {
        return TextRange {
            start: point,
            end: GridPoint {
                row: point.row,
                column: point.column + 1,
            },
        };
    }
    let base = rel_row * stride;
    let (mut start, mut end) = cell_span(frame, point.row, point.column);
    let class = classify_cell(frame.cells[base + start].text());
    if class == WordClass::Delimiter {
        return TextRange {
            start: GridPoint {
                row: point.row,
                column: start,
            },
            end: GridPoint {
                row: point.row,
                column: end,
            },
        };
    }
    while start > 0 {
        let (prev_start, _) = cell_span(frame, point.row, start - 1);
        if classify_cell(frame.cells[base + prev_start].text()) == class {
            start = prev_start;
        } else {
            break;
        }
    }
    while end < stride {
        let (next_start, next_end) = cell_span(frame, point.row, end);
        if classify_cell(frame.cells[base + next_start].text()) == class {
            end = next_end;
        } else {
            break;
        }
    }
    TextRange {
        start: GridPoint {
            row: point.row,
            column: start,
        },
        end: GridPoint {
            row: point.row,
            column: end,
        },
    }
}

pub(super) fn select_line(frame: &Snapshot, row: usize) -> TextRange {
    let stride = frame.dimensions.columns();
    let Some(rel_row) = row.checked_sub(frame.first_row) else {
        return TextRange {
            start: GridPoint { row, column: 0 },
            end: GridPoint {
                row,
                column: stride.max(1),
            },
        };
    };
    if rel_row >= frame.dimensions.rows() || stride == 0 {
        return TextRange {
            start: GridPoint { row, column: 0 },
            end: GridPoint {
                row,
                column: stride.max(1),
            },
        };
    }
    let base = rel_row * stride;
    let mut last_end = 0usize;
    let mut col = 0usize;
    while col < stride {
        let cell = &frame.cells[base + col];
        let width = usize::from(cell.width()).max(1);
        if !cell.text().trim().is_empty() {
            last_end = (col + width).min(stride);
        }
        col += width;
    }
    TextRange {
        start: GridPoint { row, column: 0 },
        end: GridPoint {
            row,
            column: if last_end > 0 { last_end } else { stride },
        },
    }
}

fn color([r, g, b]: Rgb) -> Color32 {
    Color32::from_rgb(r, g, b)
}

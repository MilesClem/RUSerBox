use android_activity::AndroidApp;
use egui::text::{CCursor, CCursorRange};
use egui::{Button, Color32, Context, Event, Frame, Id, Sense, TextEdit, Ui, Vec2};
use ruserbox_ssh::PtySize;
use ruserbox_terminal::{
    Key, Modifiers, MouseAction, MouseButton, MouseEvent, MouseTracking, WheelDirection,
};
use zeroize::Zeroizing;

use crate::{
    graphics::terminal::{TerminalView, TerminalViewport},
    platform::{
        foreground::Status as BackgroundStatus,
        ime::android::{Event as EditEvent, read_clipboard},
    },
    services::workspace::TabId,
    services::{
        client::{Client, TerminalInput},
        hosts::{SavedHost, address_label},
        terminal::{
            Phase,
            android_input::{Level, Modifier},
            font::FontProfile,
        },
        workspace::{OpenError, TabState},
    },
    theme::{Palette, Rgb},
};

mod forwarding;
mod machine_edit;
mod machines;
mod navigation;
mod remote_zellij;
mod review;
mod server_admin;

use review::{GridArea, Inspector, OpenAction};

const LIVE_LONG_PRESS_SECS: f64 = 0.35;
const LIVE_LONG_PRESS_MAX_MOVE: f32 = 12.0;
const LIVE_DOUBLE_TAP_SECS: f64 = 0.35;
const LIVE_DOUBLE_TAP_MAX_DIST: f32 = 28.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    Machines,
    Workspace,
    Settings,
}

pub(super) struct WorkspaceUi {
    pub client: Client,
    pub page: Page,
    form: HostForm,
    selected_host: Option<SavedHost>,
    use_remembered_password: bool,
    forget_host: Option<SavedHost>,
    delete_host: Option<SavedHost>,
    remote_sessions: Option<(String, Vec<String>)>,
    terminate_session: Option<(SavedHost, String)>,
    server: server_admin::ServerView,
    service_action: Option<server_admin::PendingAction>,
    viewport: Option<TerminalViewport>,
    keyboard_open: bool,
    pub preedit: String,
    review: Inspector,
    live_drag_px: f32,
    live_press_time: Option<f64>,
    live_press_origin: Option<egui::Pos2>,
    live_last_tap_time: f64,
    live_last_tap_pos: Option<egui::Pos2>,
    live_tap_count: u8,
}

struct HostForm {
    name: String,
    tags: String,
    filter: String,
    /// The saved machine whose reviewed revision this form edits.
    editing: Option<SavedHost>,
    edit_auth: machine_edit::EditAuth,
    forward: forwarding::ForwardForm,
    remember: bool,
    host: String,
    port: String,
    user: String,
    password: Zeroizing<String>,
    jumps: Vec<(String, String)>,
    launch: TerminalLaunch,
    session: String,
    executable: String,
    working_directory: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TerminalLaunch {
    Shell,
    AttachZellij,
    CreateZellij,
}

impl WorkspaceUi {
    pub fn new(app: &AndroidApp) -> std::io::Result<Self> {
        Ok(Self {
            client: Client::new(app)?,
            page: Page::Machines,
            form: HostForm {
                name: String::new(),
                tags: String::new(),
                filter: String::new(),
                editing: None,
                edit_auth: machine_edit::EditAuth::Keep,
                forward: forwarding::ForwardForm::default(),
                remember: false,
                host: String::new(),
                port: "22".into(),
                user: String::new(),
                password: Zeroizing::new(String::new()),
                jumps: Vec::new(),
                launch: TerminalLaunch::Shell,
                session: String::new(),
                executable: "/usr/bin/zellij".into(),
                working_directory: String::new(),
            },
            selected_host: None,
            use_remembered_password: true,
            forget_host: None,
            delete_host: None,
            remote_sessions: None,
            terminate_session: None,
            server: server_admin::ServerView::default(),
            service_action: None,
            viewport: None,
            keyboard_open: false,
            preedit: String::new(),
            review: Inspector::default(),
            live_drag_px: 0.0,
            live_press_time: None,
            live_press_origin: None,
            live_last_tap_time: 0.0,
            live_last_tap_pos: None,
            live_tap_count: 0,
        })
    }

    pub fn refresh(&mut self, visible: bool) -> bool {
        self.client.observe(visible && self.page == Page::Workspace);
        let updated = self.client.refresh();
        self.review.sync_owner(self.client.focused());
        if !visible || !self.keys_target_terminal() {
            self.clear_modifiers();
        }
        self.review.poll() || updated
    }

    pub fn clear_password(&mut self, ctx: &Context) {
        drop(self.form.take_password(ctx));
    }

    pub fn clear_modifiers(&self) {
        self.client.key_modifiers.clear();
    }

    pub fn keys_target_terminal(&self) -> bool {
        self.page == Page::Workspace && !self.review.active() && self.client.accepts_input()
    }

    pub fn key(&mut self, key: Key, physical: Modifiers) {
        self.client.send(TerminalInput::Key(key, physical));
    }

    pub fn toolbar(&mut self, ui: &mut Ui) {
        let prior = self.page;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.page, Page::Machines, "Machines");
            ui.selectable_value(&mut self.page, Page::Workspace, "Workspace");
            ui.selectable_value(&mut self.page, Page::Settings, "Settings");
        });
        if self.page != prior {
            self.review.close();
            self.clear_password(ui.ctx());
            self.clear_modifiers();
            self.client.observe(self.page == Page::Workspace);
            self.keyboard_open = false;
        }
    }

    /// Lays out the chrome while leaving the terminal viewport transparent.
    pub fn terminal(&mut self, ui: &mut Ui, app: &AndroidApp, palette: Palette) {
        let mut focus = None;
        let mut close = None;
        let mut disconnect = None;
        let mut history = false;
        egui::Panel::top("sessions")
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(color(palette.surfaces.panel))
                    .inner_margin(6),
            )
            .show(ui, |ui| {
                if self.client.preparing_connection() {
                    ui.label("Preparing SSH connection…");
                }
                let selected = self.client.focused();
                egui::ScrollArea::horizontal()
                    .id_salt("session_tabs")
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            for (id, host) in self.client.tabs() {
                                if ui.selectable_label(selected == Some(id), host).clicked() {
                                    focus = Some(id);
                                }
                            }
                        });
                    });
                if let Some(selected) = selected {
                    egui::ScrollArea::horizontal()
                        .id_salt("session_actions")
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(self.status());
                                let background = self.client.background_terminal_status(selected);
                                if background == Some(BackgroundStatus::Running) {
                                    ui.label("Background SSH");
                                } else if self.client.accepts_input()
                                    && background != Some(BackgroundStatus::Starting)
                                    && ui.button("Background").clicked()
                                    && let Err(error) =
                                        self.client.start_background_terminal(app, selected)
                                {
                                    self.client.error = Some(error.to_string());
                                }
                                if let Some(message) =
                                    background.and_then(BackgroundStatus::message)
                                {
                                    ui.label(message);
                                }
                                if self.live_connection() && ui.button("Disconnect").clicked() {
                                    disconnect = Some(selected);
                                }
                                if ui.button("Close").clicked() {
                                    close = Some(selected);
                                }
                                let label = if self.review.active() {
                                    "Live"
                                } else {
                                    "Select / History"
                                };
                                let available = matches!(
                                    self.client.focused_state(),
                                    Some(TabState::Terminal(_))
                                );
                                history = ui
                                    .add_enabled(
                                        self.review.active() || available && !self.review.busy(),
                                        Button::new(label),
                                    )
                                    .clicked();
                            });
                        });
                } else if !self.client.preparing_connection() {
                    ui.label("Open a host from Machines.");
                }
            });
        if let Some(id) = focus {
            self.client.focus(id);
            self.clear_modifiers();
        }
        if let Some(id) = disconnect {
            self.client.disconnect(id);
            self.clear_modifiers();
        }
        if let Some(id) = close {
            self.client.close(id);
            self.clear_modifiers();
        }
        self.review.sync_owner(self.client.focused());
        if history {
            if self.review.active() {
                self.review.close();
                ui.memory_mut(|m| m.surrender_focus(Field::Search.id()));
            } else {
                self.open_history(app, false);
            }
        }
        if self.review.active() {
            egui::Panel::top("terminal_history")
                .resizable(false)
                .frame(
                    Frame::new()
                        .fill(color(palette.surfaces.panel))
                        .inner_margin(6),
                )
                .show(ui, |ui| {
                    self.review.controls(ui, app, self.client.runtime())
                });
        } else if self.keys_target_terminal() {
            egui::Panel::bottom("terminal_keys")
                .resizable(false)
                .frame(
                    Frame::new()
                        .fill(color(palette.surfaces.panel))
                        .inner_margin(6),
                )
                .show(ui, |ui| {
                    if !self.preedit.is_empty() {
                        ui.label(&self.preedit);
                    }
                    self.keybar(ui, app);
                });
        }
        let bounds = ui.available_rect_before_wrap();
        let scale = ui.pixels_per_point();
        let a = (bounds.min.to_vec2() * scale).ceil();
        let b = (bounds.max.to_vec2() * scale).floor();
        self.viewport = (self.client.focused().is_some() && (b - a).min_elem() > 1.0).then(|| {
            let profile = self
                .client
                .persisted_font
                .as_ref()
                .and_then(|stored| stored.as_ref().ok())
                .copied()
                .unwrap_or_default();
            viewport(a, b, scale, profile)
        });
        if let Some(viewport) = self.viewport.filter(|view| view.dimensions().is_some()) {
            if let Some(frame) = self.review.frame(viewport) {
                self.review.interact(ui, viewport, &frame, palette);
            } else if self.keys_target_terminal()
                && let Some(frame) = self.client.snapshot()
            {
                self.interact_live(ui, app, viewport, &frame);
            }
        }
    }

    pub(super) fn render_terminal(&mut self, palette: Palette) -> Option<TerminalView> {
        let viewport = self
            .viewport
            .take()
            .filter(|view| view.dimensions().is_some());
        if self.page != Page::Workspace {
            return None;
        }
        if !self.review.active() {
            self.client.set_viewport(viewport.and_then(|view| {
                let grid = view.dimensions()?;
                Some(PtySize {
                    columns: grid.columns() as u32,
                    rows: grid.rows() as u32,
                    pixel_width: view.extent[0],
                    pixel_height: view.extent[1],
                })
            }));
        }
        let viewport = viewport?;
        let frame = self.review.frame(viewport);
        let reviewed = frame.is_some();
        Some(TerminalView {
            grid: frame.or_else(|| self.client.snapshot())?,
            viewport,
            palette,
            selection: self.review.selection.filter(|_| reviewed),
            search: self.review.highlight().filter(|_| reviewed),
        })
    }

    fn interact_live(
        &mut self,
        ui: &Ui,
        app: &AndroidApp,
        viewport: TerminalViewport,
        frame: &crate::services::terminal::Snapshot,
    ) {
        let grid = GridArea::new(ui, viewport, frame);
        let target = ui.interact(
            grid.rect,
            ui.scope_id().with("terminal-live"),
            Sense::click_and_drag(),
        );
        let (input_time, pointer_down, pointer_pos, modifiers) = ui.input(|input| {
            (
                input.time,
                input.pointer.primary_down(),
                input.pointer.interact_pos(),
                Modifiers {
                    ctrl: input.modifiers.ctrl,
                    alt: input.modifiers.alt,
                    shift: input.modifiers.shift,
                    meta: input.modifiers.mac_cmd,
                },
            )
        });
        let make_mouse = |pos, action| {
            let point = grid.cell(pos);
            MouseEvent {
                row: point.row - frame.first_row,
                column: point.column,
                action,
                modifiers,
            }
        };

        // Long-press on live terminal enters Termux/foot word selection directly.
        if target.is_pointer_button_down_on() {
            if self.live_press_time.is_none() {
                self.live_press_time = Some(input_time);
                self.live_press_origin = pointer_pos;
            } else if let (Some(started), Some(origin), Some(pos)) =
                (self.live_press_time, self.live_press_origin, pointer_pos)
            {
                let held = input_time - started;
                if pos.distance(origin) <= LIVE_LONG_PRESS_MAX_MOVE {
                    if held >= LIVE_LONG_PRESS_SECS {
                        self.live_press_time = None;
                        self.live_press_origin = None;
                        self.live_drag_px = 0.0;
                        let pt = grid.cell(pos);
                        self.open_history_with(
                            app,
                            OpenAction::SelectWord {
                                row_from_top: pt.row - frame.first_row,
                                column: pt.column,
                            },
                        );
                        return;
                    } else {
                        let remaining = (LIVE_LONG_PRESS_SECS - held).max(0.01);
                        ui.ctx().request_repaint_after_secs(remaining as f32);
                    }
                }
            }
        } else if !pointer_down {
            self.live_press_time = None;
            self.live_press_origin = None;
        }

        // Smooth 1:1 vertical touch drag:
        // - When remote app requests mouse tracking (vim/tmux/htop/less), translate into mouse wheel rows.
        // - Otherwise, pulling downward seamlessly enters scrollback history at the dragged offset.
        if target.drag_started() {
            self.live_drag_px = 0.0;
        }
        let drag_y = target.drag_delta().y;
        if drag_y.abs() > 0.0 {
            self.live_drag_px += drag_y;
            if frame.modes.mouse_tracking != MouseTracking::Off {
                let rows = (self.live_drag_px / grid.cell_h).trunc();
                if rows != 0.0
                    && let Some(pos) = target.interact_pointer_pos().or(pointer_pos)
                {
                    self.live_drag_px -= rows * grid.cell_h;
                    let wheel = if rows > 0.0 {
                        WheelDirection::Up
                    } else {
                        WheelDirection::Down
                    };
                    for _ in 0..rows.abs().min(8.0) as usize {
                        if !self.client.send(TerminalInput::Mouse(make_mouse(
                            pos,
                            MouseAction::Scroll(wheel),
                        ))) {
                            break;
                        }
                    }
                }
            } else if self.live_drag_px >= grid.cell_h * 0.6 && frame.scrollback_rows > 0 {
                let rows = (self.live_drag_px / grid.cell_h).round().max(1.0) as isize;
                self.live_drag_px = 0.0;
                self.live_press_time = None;
                self.open_history_with(app, OpenAction::ScrollRows(-rows));
                return;
            }
        }
        if target.drag_stopped() {
            self.live_drag_px = 0.0;
        }

        if frame.modes.mouse_tracking == MouseTracking::Off {
            // Double-tap selects word; triple-tap selects full line (foot/Termux).
            if target.clicked()
                && let Some(pos) = target.interact_pointer_pos()
            {
                let close = self
                    .live_last_tap_pos
                    .is_some_and(|prev| prev.distance(pos) <= LIVE_DOUBLE_TAP_MAX_DIST)
                    && (input_time - self.live_last_tap_time) <= LIVE_DOUBLE_TAP_SECS;
                self.live_tap_count = if close {
                    self.live_tap_count.saturating_add(1)
                } else {
                    1
                };
                self.live_last_tap_time = input_time;
                self.live_last_tap_pos = Some(pos);
                let pt = grid.cell(pos);
                match self.live_tap_count {
                    2 => {
                        self.open_history_with(
                            app,
                            OpenAction::SelectWord {
                                row_from_top: pt.row - frame.first_row,
                                column: pt.column,
                            },
                        );
                    }
                    3 => {
                        self.live_tap_count = 0;
                        self.open_history_with(
                            app,
                            OpenAction::SelectLine {
                                row_from_top: pt.row - frame.first_row,
                            },
                        );
                    }
                    _ => {}
                }
            }
            return;
        }

        if let Some(pos) = target.interact_pointer_pos() {
            for (pointer, button) in [
                (egui::PointerButton::Primary, MouseButton::Left),
                (egui::PointerButton::Secondary, MouseButton::Right),
                (egui::PointerButton::Middle, MouseButton::Middle),
            ] {
                if target.clicked_by(pointer) {
                    self.client.send(TerminalInput::MouseClick(make_mouse(
                        pos,
                        MouseAction::Press(button),
                    )));
                }
            }
        }
        if target.hovered() {
            let (position, delta) = ui.input(|input| {
                let delta = input
                    .events
                    .iter()
                    .filter_map(|event| match event {
                        Event::MouseWheel { delta, .. } => Some(*delta),
                        _ => None,
                    })
                    .fold(Vec2::ZERO, |sum, delta| sum + delta);
                (input.pointer.hover_pos(), delta)
            });
            if let Some(pos) = position {
                for (delta, positive, negative) in [
                    (delta.y, WheelDirection::Up, WheelDirection::Down),
                    (delta.x, WheelDirection::Left, WheelDirection::Right),
                ] {
                    let wheel = if delta > 0.0 { positive } else { negative };
                    for _ in 0..delta.abs().ceil().clamp(0.0, 8.0) as usize {
                        if !self.client.send(TerminalInput::Mouse(make_mouse(
                            pos,
                            MouseAction::Scroll(wheel),
                        ))) {
                            return;
                        }
                    }
                }
            }
        }
    }

    fn live_connection(&self) -> bool {
        matches!(self.client.focused_state(), Some(TabState::Opening))
            || matches!(self.client.focused_state(), Some(TabState::Terminal(control))
                if control.subscribe().borrow().phase == Phase::Connected)
    }

    fn status(&self) -> String {
        match self.client.focused_state() {
            Some(TabState::Opening) => {
                use ruserbox_ssh::Phase::*;
                match self.client.connection_phase() {
                    Some(VerifyingHostKey) => "Checking host key".into(),
                    Some(Authenticating) => "Authenticating".into(),
                    Some(OpeningChannel) => "Opening remote terminal".into(),
                    Some(Failed(error)) => error.to_string(),
                    _ => "Connecting…".into(),
                }
            }
            Some(TabState::Failed(OpenError::Ssh(ruserbox_ssh::Error::HostKeyMismatch))) => {
                "The host key differs from its pin. Do not continue unless the administrator \
                 confirms the change; then use Review pinned host keys on Machines."
                    .into()
            }
            Some(TabState::Failed(OpenError::Ssh(error))) => error.to_string(),
            Some(TabState::Failed(OpenError::Zellij(error))) => format!("Zellij: {error:?}"),
            Some(TabState::Cancelled) => "Cancelled".into(),
            Some(TabState::Terminal(control)) => match control.subscribe().borrow().phase {
                Phase::Connected => "Connected".into(),
                Phase::Finished(_) => "Disconnected".into(),
                Phase::Failed(error) => format!("Terminal: {error:?}"),
            },
            None => String::new(),
        }
    }

    pub fn open_history(&mut self, app: &AndroidApp, search: bool) {
        self.open_history_with(
            app,
            if search {
                OpenAction::Search
            } else {
                OpenAction::Browse
            },
        );
    }

    fn open_history_with(&mut self, app: &AndroidApp, action: OpenAction) {
        if let (Some(tab), Some(TabState::Terminal(control))) =
            (self.client.focused(), self.client.focused_state())
        {
            self.close_keyboard();
            self.review
                .open(self.client.runtime(), app, tab, control, action);
        }
    }

    pub fn paste_clipboard(&mut self, app: &AndroidApp) {
        match read_clipboard(app) {
            Ok(Some(text)) => {
                self.client.send(TerminalInput::Paste(text));
            }
            Ok(None) => {}
            Err(_) => self.client.error = Some("Clipboard is unavailable".into()),
        }
    }

    fn keybar(&mut self, ui: &mut Ui, app: &AndroidApp) {
        egui::ScrollArea::horizontal()
            .id_salt("terminal_keybar")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .button(if self.keyboard_open { "Hide KB" } else { "KB" })
                        .clicked()
                    {
                        if self.keyboard_open {
                            self.close_keyboard();
                        } else {
                            self.keyboard_open = true;
                        }
                    }
                    if ui.button("Paste").clicked() {
                        self.paste_clipboard(app);
                    }
                    for (label, modifier) in [
                        ("Ctrl", Modifier::Ctrl),
                        ("Alt", Modifier::Alt),
                        ("Shift", Modifier::Shift),
                    ] {
                        let level = self.client.key_modifiers.level(modifier);
                        let text = match level {
                            Level::Off => label.into(),
                            Level::Once => format!("{label}·1"),
                            Level::Locked => format!("{label}·L"),
                        };
                        if ui.selectable_label(level != Level::Off, text).clicked() {
                            self.client.key_modifiers.cycle(modifier);
                        }
                    }
                    for (label, key) in [
                        ("Esc", Key::Escape),
                        ("Tab", Key::Tab),
                        ("←", Key::Left),
                        ("↓", Key::Down),
                        ("↑", Key::Up),
                        ("→", Key::Right),
                        ("Home", Key::Home),
                        ("End", Key::End),
                        ("PgUp", Key::PageUp),
                        ("PgDn", Key::PageDown),
                        ("⌫", Key::Backspace),
                        ("Enter", Key::Enter),
                        ("Ins", Key::Insert),
                        ("Del", Key::Delete),
                    ] {
                        if ui.button(label).clicked() {
                            self.key(key, Modifiers::default());
                        }
                    }
                    for key in 1..=12 {
                        if ui.button(format!("F{key}")).clicked() {
                            self.key(Key::Function(key), Modifiers::default());
                        }
                    }
                });
            });
    }

    pub fn editor_target(&self, ctx: &Context) -> Option<Target> {
        if self.client.prompt.is_some()
            || self.forget_host.is_some()
            || self.delete_host.is_some()
            || self.terminate_session.is_some()
            || self.service_action.is_some()
            || self.client.trust_review.is_some()
        {
            return None;
        }
        match self.page {
            Page::Machines => {
                let id = ctx.memory(|memory| memory.focused())?;
                Field::ALL
                    .into_iter()
                    .find(|field| field.id() == id && self.form.has_field(*field))
                    .map(Target::Field)
            }
            Page::Workspace if self.review.active() && self.review.ready() => ctx
                .memory(|memory| memory.has_focus(Field::Search.id()))
                .then_some(Target::Field(Field::Search)),
            Page::Workspace if self.keyboard_open && self.keys_target_terminal() => {
                self.client.focused().map(Target::Terminal)
            }
            _ => None,
        }
    }

    pub fn editor_content(&self, ctx: &Context, field: Field) -> (&str, [usize; 2]) {
        let text = if field == Field::Search {
            &self.review.query
        } else {
            self.form.text(field)
        };
        let selection = TextEdit::load_state(ctx, field.id())
            .and_then(|state| state.cursor.char_range())
            .map_or([text.chars().count(); 2], |range| {
                [range.secondary.index.into(), range.primary.index.into()]
            });
        (
            text,
            selection.map(|index| text.chars().take(index).map(char::len_utf16).sum()),
        )
    }

    pub fn apply_editor(&mut self, ctx: &Context, target: Target, event: EditEvent) -> bool {
        match (target, event) {
            (
                Target::Field(field),
                EditEvent::Edit {
                    mut text,
                    selection: [a, c],
                    composition,
                },
            ) => {
                if field == Field::Search && (self.page != Page::Workspace || !self.review.ready())
                {
                    return false;
                }
                let mut state = TextEdit::load_state(ctx, field.id()).unwrap_or_default();
                state
                    .cursor
                    .set_char_range(Some(CCursorRange::two(CCursor::new(a), CCursor::new(c))));
                if field == Field::Password {
                    state.clear_undoer();
                }
                TextEdit::store_state(ctx, field.id(), state);
                if field == Field::Search {
                    self.review.query = std::mem::take(&mut *text);
                } else {
                    self.form.set(field, std::mem::take(&mut *text));
                }
                composition.is_some()
            }
            (Target::Terminal(id), EditEvent::Preedit(text))
                if self.client.focused() == Some(id) =>
            {
                self.preedit = text;
                false
            }
            _ => false,
        }
    }

    pub fn close_keyboard(&mut self) {
        self.keyboard_open = false;
        self.preedit.clear();
        self.clear_modifiers();
    }

    pub fn host_key_dialog(&mut self, ui: &mut Ui) {
        if let Some(prompt) = &self.client.prompt {
            let host = &prompt.scope.host;
            let endpoint = address_label(host);
            let fingerprint = prompt.fingerprint().to_owned();
            let algorithm = prompt.scope.algorithm.clone();
            let mut decision = None;
            egui::Modal::new(egui::Id::unique("host_key")).show(ui.ctx(), |ui| {
                ui.heading("Verify host key");
                if let Some(name) = self.client.host_name(host) {
                    ui.label(name);
                }
                ui.label(endpoint);
                ui.label(algorithm);
                ui.label(fingerprint);
                ui.label("Confirm this fingerprint against the server administrator’s record.");
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Confirm fingerprint").clicked() {
                        decision = Some(true);
                    }
                    if ui.button("Reject").clicked() {
                        decision = Some(false);
                    }
                });
            });
            if let Some(accept) = decision {
                self.client.decide(accept);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    Field(Field),
    Terminal(TabId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Field {
    Name,
    Host,
    Port,
    User,
    Password,
    Session,
    Executable,
    WorkingDirectory,
    Tags,
    Filter,
    ForwardName,
    ForwardLocal,
    ForwardHost,
    ForwardPort,
    Search,
}

impl Field {
    const ALL: [Self; 14] = [
        Self::Name,
        Self::Tags,
        Self::Filter,
        Self::ForwardName,
        Self::ForwardLocal,
        Self::ForwardHost,
        Self::ForwardPort,
        Self::Host,
        Self::Port,
        Self::User,
        Self::Password,
        Self::Session,
        Self::Executable,
        Self::WorkingDirectory,
    ];

    fn id(self) -> Id {
        Id::unique(("host-field", self))
    }

    pub fn mode(self) -> i32 {
        match self {
            Self::Port | Self::ForwardLocal | Self::ForwardPort => 1,
            Self::Password => 2,
            _ => 0,
        }
    }

    pub fn limit(self) -> usize {
        match self {
            Self::Host => 253,
            Self::Port | Self::ForwardLocal | Self::ForwardPort => 5,
            Self::ForwardHost => 253,
            Self::ForwardName => 128,
            Self::Name | Self::User | Self::Session | Self::Filter => 128,
            Self::Tags => 2048,
            Self::Password => 2048,
            Self::Executable | Self::WorkingDirectory => 1024,
            Self::Search => ruserbox_terminal::MAX_SEARCH_BYTES / 4,
        }
    }
}

impl HostForm {
    fn has_field(&self, field: Field) -> bool {
        match field {
            Field::Session | Field::Executable => self.launch != TerminalLaunch::Shell,
            Field::Tags => true,
            Field::WorkingDirectory => self.launch == TerminalLaunch::CreateZellij,
            _ => true,
        }
    }

    fn text(&self, field: Field) -> &str {
        match field {
            Field::Name => &self.name,
            Field::Tags => &self.tags,
            Field::ForwardName => &self.forward.name,
            Field::ForwardLocal => &self.forward.local_port,
            Field::ForwardHost => &self.forward.destination,
            Field::ForwardPort => &self.forward.destination_port,
            Field::Filter => &self.filter,
            Field::Host => &self.host,
            Field::Port => &self.port,
            Field::User => &self.user,
            Field::Password => &self.password,
            Field::Session => &self.session,
            Field::Executable => &self.executable,
            Field::WorkingDirectory => &self.working_directory,
            Field::Search => unreachable!("search belongs to the terminal review"),
        }
    }

    fn set(&mut self, field: Field, text: String) {
        match field {
            Field::Name => self.name = text,
            Field::Tags => self.tags = text,
            Field::ForwardName => self.forward.name = text,
            Field::ForwardLocal => self.forward.local_port = text,
            Field::ForwardHost => self.forward.destination = text,
            Field::ForwardPort => self.forward.destination_port = text,
            Field::Filter => self.filter = text,
            Field::Host => self.host = text,
            Field::Port => self.port = text,
            Field::User => self.user = text,
            Field::Password => self.password = Zeroizing::new(text),
            Field::Session => self.session = text,
            Field::Executable => self.executable = text,
            Field::WorkingDirectory => self.working_directory = text,
            Field::Search => unreachable!("search belongs to the terminal review"),
        }
    }
}

fn viewport(min: Vec2, max: Vec2, scale: f32, profile: FontProfile) -> TerminalViewport {
    TerminalViewport::new(
        [min.x as u32, min.y as u32],
        [(max.x - min.x) as u32, (max.y - min.y) as u32],
        scale,
        profile,
    )
}

fn color([r, g, b]: Rgb) -> Color32 {
    Color32::from_rgb(r, g, b)
}

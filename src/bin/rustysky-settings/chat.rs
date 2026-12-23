//! Resizable companion to the Sky bar. All model and desktop operations stay
//! in the resident owner. The UI thread never blocks on a pipe or a provider.
use super::*;
use glass::Surface;
use icons::Icon;
use rustysky::{
    config::sessions::{Change, MAX_PROMPT_BYTES, SessionInfo, SessionView, now_ms},
    control::SessionState,
    daemon::server::chat::{
        Action, After, Countdown, Frame as Snapshot, MAX_MINUTES, MAX_PACKET, Request, RunOptions,
        Running, outcome_label,
    },
};
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    sync::{Arc, mpsc},
};
use uuid::Uuid;

fn amber() -> Color32 {
    if appearance::dark() {
        Color32::from_rgb(228, 194, 151)
    } else {
        Color32::from_rgb(123, 62, 20)
    }
}
const PAGE_SIZE: usize = 32;

#[cfg(test)]
mod tests;

pub(super) fn run() -> ExitCode {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("RustySky · Sessions")
        .with_decorations(!cfg!(windows))
        .with_inner_size([1030., 750.])
        .with_min_inner_size([410., 420.])
        .with_resizable(true);
    if let Some(icon) = icon(64) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let result = eframe::run_native(
        "rustysky-sessions",
        options,
        Box::new(|cc| {
            let ctx = cc.egui_ctx.clone();
            let (send, requests) = mpsc::channel();
            let (replies, receive) = mpsc::channel();
            let app = Chats::new(&ctx, send, receive);
            std::thread::Builder::new()
                .name("sessions-window".into())
                .spawn(move || {
                    let _ = exchange(requests, replies, &ctx);
                    ctx.request_repaint();
                })?;
            Ok(Box::new(app))
        }),
    );
    if result.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn exchange(
    requests: Receiver<(Action, usize)>,
    replies: Sender<Snapshot>,
    ctx: &egui::Context,
) -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut revision = 0;
    let mut limit = PAGE_SIZE;
    let mut delay = Duration::ZERO;
    loop {
        let action = match requests.recv_timeout(delay) {
            Ok((action, count)) => {
                limit = count;
                action
            }
            Err(mpsc::RecvTimeoutError::Timeout) => Action::Refresh,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        };
        let bytes = rmp_serde::to_vec_named(&Request {
            action,
            revision,
            limit,
        })
        .map_err(io::Error::other)?;
        output.write_all(&(bytes.len() as u32).to_be_bytes())?;
        output.write_all(&bytes)?;
        output.flush()?;
        let mut size = [0u8; 4];
        input.read_exact(&mut size)?;
        let n = u32::from_be_bytes(size) as usize;
        if n > MAX_PACKET {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut response = vec![0; n];
        input.read_exact(&mut response)?;
        let frame: Snapshot = rmp_serde::from_slice(&response).map_err(io::Error::other)?;
        if let Some(view) = &frame.view {
            revision = view.revision;
        }
        delay = if frame.running.active || frame.countdown.is_some() {
            Duration::from_millis(250)
        } else {
            Duration::from_millis(650)
        };
        replies.send(frame).map_err(|_| io::ErrorKind::BrokenPipe)?;
        ctx.request_repaint();
    }
}

#[derive(Default)]
enum Display {
    #[default]
    Full,
    Folding(f64),
    Sent {
        id: Uuid,
        text: String,
        close: bool,
    },
    Docked {
        minimized: bool,
    },
    Restoring,
}

struct Chats {
    display: Display,
    expanding: Option<f64>,
    resuming: bool,
    tx: Sender<(Action, usize)>,
    rx: Receiver<Snapshot>,
    logo: egui::TextureHandle,
    view: Option<Arc<SessionView>>,
    drafts: HashMap<Uuid, String>,
    search: String,
    drawer: bool,
    wide: bool,
    page: usize,
    rename: Option<String>,
    delete: bool,
    mode: ExecutionMode,
    state: SessionState,
    active_route: Option<String>,
    running: Running,
    notice: Option<String>,
    error: Option<String>,
    disconnected: bool,
    pending: bool,
    submitted: Option<(Uuid, usize, String)>,
    lowered: bool,
    focus: bool,
    composing: bool,
    persistent_available: bool,
    persistent: bool,
    duration: u64,
    after: After,
    options: Option<RunOptions>,
    countdown: Option<Countdown>,
    acknowledged: Option<Uuid>,
}

impl Chats {
    fn new(ctx: &egui::Context, tx: Sender<(Action, usize)>, rx: Receiver<Snapshot>) -> Self {
        style(ctx);
        ctx.all_styles_mut(|style| {
            style.spacing.combo_width = 92.;
            style.spacing.button_padding = vec2(10., 5.);
            style.spacing.item_spacing = vec2(7., 6.);
        });
        let art = icon(192).unwrap();
        let logo = ctx.load_texture(
            "sky",
            egui::ColorImage::from_rgba_unmultiplied(
                [art.width as usize, art.height as usize],
                &art.rgba,
            ),
            egui::TextureOptions::LINEAR,
        );
        Self {
            tx,
            rx,
            display: Display::Full,
            expanding: None,
            resuming: false,
            logo,
            view: None,
            drafts: Default::default(),
            search: String::new(),
            drawer: true,
            wide: true,
            page: PAGE_SIZE,
            rename: None,
            delete: false,
            mode: ExecutionMode::Standard,
            state: SessionState::Ready,
            active_route: None,
            running: Default::default(),
            notice: None,
            error: None,
            disconnected: false,
            pending: false,
            submitted: None,
            lowered: false,
            focus: true,
            composing: false,
            persistent_available: false,
            persistent: false,
            duration: 60,
            after: After::Nothing,
            options: None,
            countdown: None,
            acknowledged: None,
        }
    }

    fn post(&mut self, action: Action) {
        self.error = None;
        if self.tx.send((action, self.page)).is_err() {
            self.disconnected = true;
        }
    }

    fn fold(&mut self, ctx: &egui::Context) {
        if !matches!(self.display, Display::Full)
            || self.composing
            || self.options.is_some()
            || self.pending
            || self.lowered
            || self.countdown.is_some()
        {
            return;
        }
        self.expanding = None;
        self.display = Display::Folding(ctx.input(|i| i.time));
        ctx.request_repaint();
    }

    fn transfer(&mut self, ctx: &egui::Context, edit: bool, close: bool) {
        let Some(view) = &self.view else { return };
        let id = view.current;
        let text = self.drafts.get(&id).cloned().unwrap_or_default();
        if text.len() > MAX_PROMPT_BYTES {
            self.display = Display::Full;
            self.error = Some("Draft exceeds 128 KiB. Kept it in Sessions.".into());
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            return;
        }
        #[cfg(windows)]
        if edit
            && let Ok(owner) = std::env::var("RUSTYSKY_UI_OWNER")
            && let Ok(pid) = owner.parse::<u32>()
            && pid != u32::MAX
            && pid != 0
        {
            // Only the spawning bar may inherit focus on a deliberate collapse.
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid);
            }
        }
        if !close {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        self.display = Display::Sent {
            id,
            text: text.clone(),
            close,
        };
        self.post(Action::Compact { id, text, edit });
    }

    fn window_events(&mut self, ctx: &egui::Context) {
        use egui::ViewportCommand as Window;
        let (minimized, close, now) = ctx.input(|i| {
            (
                i.viewport().minimized.unwrap_or(false),
                i.viewport().close_requested(),
                i.time,
            )
        });
        if self.disconnected || self.view.is_none() || self.lowered || self.pending {
            return;
        }
        if close && matches!(self.display, Display::Full | Display::Folding(_)) && !self.busy() {
            ctx.send_viewport_cmd(Window::CancelClose);
            self.transfer(ctx, false, true);
            return;
        }
        let idle = !self.busy();
        match &mut self.display {
            Display::Folding(start) if now - *start >= 0.21 => self.transfer(ctx, true, false),
            Display::Docked { minimized: seen } if minimized => *seen = true,
            Display::Docked { minimized: true } if !minimized => {
                self.display = Display::Restoring;
                self.post(Action::Expand);
            }
            Display::Full
                if minimized && idle && self.countdown.is_none() && self.expanding.is_none() =>
            {
                self.transfer(ctx, false, false)
            }
            _ => {}
        }
    }

    fn receive(&mut self, ctx: &egui::Context) {
        use egui::ViewportCommand as Window;
        loop {
            let frame = match self.rx.try_recv() {
                Ok(frame) => frame,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if !self.disconnected {
                        self.disconnected = true;
                        self.lowered = false;
                        ctx.send_viewport_cmd(Window::Minimized(false));
                    }
                    break;
                }
            };
            let previously_running = self.running.active;
            if let Some(view) = frame.view {
                let changed = self
                    .view
                    .as_ref()
                    .is_none_or(|old| old.current != view.current);
                if changed {
                    self.rename = None;
                    self.delete = false;
                    self.after = After::Nothing;
                    self.options = None;
                    self.focus = true;
                    self.page = PAGE_SIZE;
                    self.composing = false;
                    self.drafts
                        .retain(|id, _| view.sessions.iter().any(|s| s.id == *id));
                }
                self.view = Some(Arc::new(view));
            }
            self.state = frame.state;
            self.mode = frame.mode;
            self.active_route = frame.route;
            self.running = frame.running;
            self.notice = frame.notice;
            self.persistent_available = frame.persistent_available;
            self.countdown = frame.countdown;
            if frame.resumed {
                self.resuming = false;
            }
            if frame.collapse {
                self.fold(ctx);
            }
            if frame.compacted
                && let Display::Sent { id, text, close } = &self.display
            {
                if self.drafts.get(id) == Some(text) {
                    self.drafts.remove(id);
                }
                if *close {
                    ctx.send_viewport_cmd(Window::Close);
                }
                self.display = Display::Docked {
                    minimized: ctx.input(|i| i.viewport().minimized.unwrap_or(false)),
                };
            }
            if frame.accepted {
                self.pending = false;
                self.after = After::Nothing;
                if let Some((id, _, _)) = &self.submitted {
                    self.drafts.remove(id);
                }
            }
            if let Some(error) = frame.error {
                if matches!(self.display, Display::Sent { .. } | Display::Restoring) {
                    self.display = Display::Full;
                    ctx.send_viewport_cmd(Window::Minimized(false));
                }
                self.pending = false;
                self.error = Some(error);
            }
            if let Some(text) = frame.draft
                && let Some(view) = &self.view
            {
                self.drafts.insert(view.current, text);
            }
            if self.lowered
                && !self.resuming
                && !self.pending
                && !self.running.active
                && !matches!(self.state, SessionState::Running | SessionState::Reviewing)
            {
                self.lowered = false;
                self.expanding = Some(ctx.input(|i| i.time));
                if let Some((id, count, text)) = self.submitted.take()
                    && let Some(view) = &self.view
                    && view.current == id
                    && view.sessions[0].count == count
                    && !self.disconnected
                {
                    self.drafts.entry(id).or_insert(text);
                }
                ctx.send_viewport_cmd(Window::Minimized(false));
                if !matches!(self.state, SessionState::Paused | SessionState::Editing) {
                    ctx.send_viewport_cmd(Window::Focus);
                }
                self.focus = true;
            }
            if frame.focus || (previously_running && self.countdown.is_some()) {
                self.display = Display::Full;
                self.expanding = Some(ctx.input(|i| i.time));
                ctx.send_viewport_cmd(Window::Minimized(false));
                ctx.send_viewport_cmd(Window::Focus);
                self.focus = true;
            }
        }
    }

    fn busy(&self) -> bool {
        self.pending
            || self.resuming
            || self.running.active
            || matches!(
                self.state,
                SessionState::Running | SessionState::Reviewing | SessionState::Editing
            )
    }

    fn ready(&self) -> bool {
        !self.disconnected
            && !self.busy()
            && self.countdown.is_none()
            && matches!(self.state, SessionState::Ready | SessionState::Listening)
    }

    fn edit(&mut self, id: Uuid, change: Change) {
        if matches!(
            change,
            Change::Select(_) | Change::New { .. } | Change::Delete(_)
        ) {
            self.page = PAGE_SIZE;
            self.drawer = self.wide;
            self.search.clear();
        }
        self.post(Action::Edit { id, change });
    }

    fn send(&mut self, ctx: &egui::Context, view: &SessionView) {
        if !self.ready() || self.composing || self.options.is_some() {
            return;
        }
        let text = self.drafts.get(&view.current).cloned().unwrap_or_default();
        if text.trim().is_empty() || text.len() > MAX_PROMPT_BYTES {
            return;
        }
        let options = RunOptions {
            minutes: self.persistent.then_some(self.duration),
            after: if self.persistent {
                self.after
            } else {
                After::Nothing
            },
        };
        self.pending = true;
        self.lowered = true;
        self.submitted = Some((view.current, view.sessions[0].count, text.clone()));
        // Hide the chat before capture, leaving Sky's stop control on the desktop.
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        self.post(Action::Send {
            id: view.current,
            text,
            options,
        });
    }

    fn sidebar(&mut self, ui: &mut Ui, view: &SessionView) {
        ui.horizontal(|ui| {
            let title = ui.horizontal(|ui| {
                ui.add(egui::Image::new(&self.logo).fit_to_exact_size(vec2(30., 30.)));
                ui.label(RichText::new("RustySky").strong().size(18.));
            });
            chrome::drag(ui, title.response.rect);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.wide && chrome::controls(ui) {
                    self.fold(ui.ctx());
                }
                if glass::icon(ui, Icon::Sidebar).clicked() {
                    self.drawer = false;
                }
            });
        });
        ui.add_space(9.);
        ui.add_enabled_ui(self.ready(), |ui| {
            ui.horizontal(|ui| {
                let width = (ui.available_width() - ui.spacing().item_spacing.x) * 0.5;
                for (glyph, temporary) in [(Icon::NewChat, false), (Icon::Temporary, true)] {
                    if glass::icon_button(
                        ui,
                        glyph,
                        glyph.label(),
                        vec2(width, 36.),
                        (!temporary).then_some(BLUE),
                    )
                    .clicked()
                    {
                        self.edit(view.current, Change::New { temporary });
                    }
                }
            });
        });
        ui.add_space(6.);
        ui.add(
            TextEdit::singleline(&mut self.search)
                .hint_text("Search sessions")
                .desired_width(f32::INFINITY)
                .margin(Margin::symmetric(10, 7)),
        );
        ui.add_space(5.);
        ui.label(small("SESSIONS"));
        let filter = self.search.trim().to_lowercase();
        let room = (ui.available_height() - 52.).max(50.);
        egui::ScrollArea::vertical()
            .id_salt("session-list")
            .max_height(room)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut found = false;
                for s in &view.sessions {
                    let title = title(s);
                    if !title.to_lowercase().contains(&filter) {
                        continue;
                    }
                    found = true;
                    let current = s.id == view.current;
                    let response = ui
                        .push_id(s.id, |ui| {
                            let rect = ui.available_rect_before_wrap();
                            let rect = egui::Rect::from_min_size(rect.min, vec2(rect.width(), 57.));
                            let res =
                                ui.interact(rect, ui.scope_id().with("pick"), egui::Sense::click());
                            let hover = glass::spring(
                                ui,
                                res.id,
                                u8::from(res.hovered()) as f32,
                                rustysky::overlay::rust_glass::Tuning::PRESS,
                            );
                            let color = if current {
                                Color32::from_white_alpha(if appearance::dark() { 33 } else { 128 })
                            } else {
                                Color32::from_white_alpha(
                                    (if appearance::dark() {
                                        22. * hover
                                    } else {
                                        88. * hover
                                    }) as u8,
                                )
                            };
                            Frame::new()
                                .fill(color)
                                .corner_radius(16.)
                                .inner_margin(Margin::symmetric(10, 7))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.set_min_height(43.);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(title).strong().color(if current {
                                                accent()
                                            } else {
                                                ink()
                                            }),
                                        )
                                        .truncate()
                                        .selectable(false)
                                        .sense(egui::Sense::hover()),
                                    );
                                    let prefix = if s.temporary {
                                        "Temporary"
                                    } else {
                                        &age(s.updated)
                                    };
                                    ui.label(small(format!(
                                        "{prefix}  ·  {} {}",
                                        s.count,
                                        if s.count == 1 { "turn" } else { "turns" }
                                    )));
                                });
                            res.on_hover_cursor(egui::CursorIcon::PointingHand)
                        })
                        .inner;
                    if response.on_hover_text(title).clicked() && self.ready() && !current {
                        self.edit(view.current, Change::Select(s.id));
                    }
                }
                if !found {
                    ui.label(small("No matching sessions"));
                }
            });
        ui.add_space(6.);
        ui.horizontal(|ui| {
            if glass::icon(ui, Icon::Settings).clicked() {
                self.post(Action::Settings);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), glass::theme_button);
        });
    }

    fn header(&mut self, ui: &mut Ui, view: &SessionView) {
        let session = &view.sessions[0];
        ui.horizontal(|ui| {
            if !self.drawer && glass::icon(ui, Icon::Sidebar).clicked() {
                self.drawer = true;
            }
            let buttons = if cfg!(windows) { 112. } else { 37. };
            let content = (ui.available_width() - buttons - ui.spacing().item_spacing.x).max(108.);
            ui.allocate_ui_with_layout(
                vec2(content, 36.),
                Layout::left_to_right(Align::Center),
                |ui| {
                    if let Some(name) = &mut self.rename {
                        let field = ui.add(
                            TextEdit::singleline(name)
                                .desired_width((content - 94.).max(40.))
                                .char_limit(100),
                        );
                        if glass::icon(ui, Icon::Check).clicked()
                            || (field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                        {
                            let new_name = name.clone();
                            self.rename = None;
                            self.edit(view.current, Change::Rename(new_name));
                        } else if glass::icon(ui, Icon::Cancel).clicked() {
                            self.rename = None;
                        }
                    } else if self.delete {
                        ui.label(RichText::new("Delete chat?").color(amber()));
                        if glass::icon(ui, Icon::Trash).clicked() {
                            self.edit(view.current, Change::Delete(view.current));
                            self.delete = false;
                        }
                        if glass::icon(ui, Icon::Cancel).clicked() {
                            self.delete = false;
                        }
                    } else {
                        let name = ui.allocate_ui_with_layout(
                            vec2((content - 42.).max(50.), 36.),
                            Layout::top_down(Align::Min),
                            |ui| {
                                // The empty glass between the title and controls is draggable too.
                                ui.set_min_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 1.;
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(title(session)).strong().size(16.),
                                    )
                                    .truncate(),
                                );
                                let status = if session.temporary {
                                    "Temporary chat".into()
                                } else if view.saving {
                                    "Saving locally…".into()
                                } else if view.warning.is_some() {
                                    "Storage needs attention".into()
                                } else if view.compacted > 0 {
                                    format!("{} earlier turns compacted", view.compacted)
                                } else {
                                    "Local history".into()
                                };
                                ui.add(egui::Label::new(small(status)).truncate());
                            },
                        );
                        chrome::drag(ui, name.response.rect);
                        ui.add_enabled_ui(self.ready(), |ui| {
                            let manage = glass::icon(ui, Icon::More);
                            glass::popup(&manage, 176., |ui| {
                                if glass::plain(ui, "Rename").clicked() {
                                    self.rename = Some(title(session).into());
                                    ui.close();
                                }
                                if ui
                                    .add(glass::Button::new("Delete session").color(danger()))
                                    .clicked()
                                {
                                    self.delete = true;
                                    ui.close();
                                }
                            });
                        });
                    }
                },
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if chrome::controls(ui) || (!cfg!(windows) && glass::icon(ui, Icon::Bar).clicked())
                {
                    self.fold(ui.ctx());
                }
            });
        });
    }

    fn message(
        &mut self,
        ui: &mut Ui,
        role: &str,
        message: &str,
        user: bool,
        model: Option<&str>,
        status: Option<&str>,
    ) {
        let width = ui.available_width();
        let inset = if width > 520. {
            (width * 0.13).min(130.)
        } else {
            4.
        };
        ui.horizontal(|ui| {
            if user {
                ui.add_space(inset);
            }
            let space = (ui.available_width() - if user { 0. } else { inset }).max(120.);
            ui.allocate_ui_with_layout(vec2(space, 0.), Layout::top_down(Align::LEFT), |ui| {
                glass::panel(
                    ui,
                    Surface::Message(user),
                    Margin::symmetric(16, 12),
                    |ui| {
                        ui.set_width((space - 32.).max(80.));
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(role).size(13.).strong().color(accent()));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if glass::icon_button(ui, Icon::Copy, "Copy", vec2(25., 25.), None)
                                    .clicked()
                                {
                                    ui.ctx().copy_text(message.to_owned());
                                }
                                if user
                                    && glass::icon_button(
                                        ui,
                                        Icon::Reuse,
                                        "Reuse in draft",
                                        vec2(25., 25.),
                                        None,
                                    )
                                    .clicked()
                                    && let Some(view) = &self.view
                                {
                                    let draft = self.drafts.entry(view.current).or_default();
                                    if !draft.is_empty() {
                                        draft.push('\n');
                                    }
                                    draft.push_str(message);
                                    self.focus = true;
                                }
                                if let Some(model) = model {
                                    ui.add(egui::Label::new(small(model)).truncate())
                                        .on_hover_text(model);
                                }
                            });
                        });
                        if !message.is_empty() {
                            ui.add(
                                egui::Label::new(RichText::new(message).size(15.).color(ink()))
                                    .wrap()
                                    .selectable(true),
                            );
                        }
                        if let Some(status) = status {
                            ui.label(RichText::new(status).small().color(amber()));
                        }
                    },
                );
            });
        });
        ui.add_space(5.);
    }

    fn transcript(&mut self, ui: &mut Ui, view: &SessionView) {
        egui::ScrollArea::vertical()
            .id_salt(("history", view.current))
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if view.earlier > 0
                    && glass::plain(
                        ui,
                        &format!("Load older messages  ·  {} earlier", view.earlier),
                    )
                    .clicked()
                {
                    self.page += PAGE_SIZE;
                    self.post(Action::Refresh);
                }
                if view.turns.is_empty() && !self.busy() {
                    ui.add_space(((ui.available_height() - 259.) * 0.5).clamp(6., 118.));
                    ui.vertical_centered(|ui| {
                        glass::panel(ui, Surface::Welcome, Margin::symmetric(26, 20), |ui| {
                            ui.set_width(322_f32.min(ui.available_width()));
                            ui.vertical_centered(|ui| {
                                ui.add(
                                    egui::Image::new(&self.logo).fit_to_exact_size(vec2(68., 68.)),
                                );
                                ui.add_space(6.);
                                ui.label(RichText::new("What can I help with?").size(23.).strong());
                                ui.label(
                                    RichText::new("Ask about your screen or give Sky a task.")
                                        .color(muted()),
                                );
                                ui.add_space(13.);
                                for prompt in
                                    ["Explain what's on my screen", "Show me where to click next"]
                                {
                                    if glass::button(ui, prompt, vec2(240., 33.), false).clicked() {
                                        let draft = self.drafts.entry(view.current).or_default();
                                        if !draft.is_empty() {
                                            draft.push('\n');
                                        }
                                        draft.push_str(prompt);
                                        self.focus = true;
                                    }
                                }
                            });
                        })
                    });
                }
                for (i, turn) in view.turns.iter().enumerate() {
                    ui.push_id((view.current, i + view.earlier), |ui| {
                        if turn.checkpoint {
                            ui.collapsing(
                                RichText::new(format!("Persistent mode  ·  {}", turn.user))
                                    .color(accent()),
                                |ui| {
                                    self.message(
                                        ui,
                                        "Sky",
                                        &turn.answer,
                                        false,
                                        turn.model.as_deref(),
                                        Some(outcome_label(turn.outcome)),
                                    );
                                },
                            );
                        } else {
                            self.message(ui, "You", &turn.user, true, None, None);
                            let status = (turn.outcome
                                != rustysky::control::CommandOutcome::Completed
                                || turn.answer.is_empty())
                            .then(|| outcome_label(turn.outcome));
                            self.message(
                                ui,
                                "Sky",
                                &turn.answer,
                                false,
                                turn.model.as_deref(),
                                status,
                            );
                        }
                    });
                }
                if self.running.active {
                    ui.horizontal_wrapped(|ui| {
                        ui.spinner();
                        ui.label(RichText::new(&self.running.phase).color(accent()));
                        if let Some(until) = self.running.until_ms {
                            ui.label(small(format!(
                                "{} checks  ·  {} left",
                                self.running.checks,
                                remaining(until)
                            )));
                        }
                    });
                    if let Some(progress) = &view.progress {
                        ui.label(small(progress));
                    }
                }
            });
    }

    fn toolbar(&mut self, ui: &mut Ui, view: &SessionView) {
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(self.ready(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    let shown = view.pinned.as_deref().map(short_model).unwrap_or_else(|| if view.models.len() > 1 {
                        "Auto model".into()
                    } else { self.active_route.as_deref().map(short_model).unwrap_or_else(|| "Model".into()) });
                    glass::menu(ui,&shown,124.,|ui| {
                        ui.set_max_width(320.);
                        if ui.selectable_label(view.pinned.is_none(),"Auto · switch on limits").clicked() {
                            self.edit(view.current, Change::Pin(None));
                        }
                        ui.separator();
                        for name in &view.models {
                            if ui.selectable_label(Some(name) == view.pinned.as_ref(), name).clicked() {
                                self.edit(view.current, Change::Pin(Some(name.clone())));
                            }
                        }
                        if glass::plain(ui,"Configure models…").clicked() { self.post(Action::Settings); }
                    }).on_hover_text("Auto tries your configured models in order. Choose one model to pin it to this session.");
                    glass::menu(ui,mode_name(self.mode),119.,|ui| {
                        for mode in [ExecutionMode::Automatic, ExecutionMode::Standard, ExecutionMode::StepConfirm, ExecutionMode::Guide, ExecutionMode::DryRun] {
                            if ui.selectable_label(self.mode == mode, mode_name(mode)).on_hover_text(mode_help(mode)).clicked() && self.mode != mode {
                                self.post(Action::Mode(mode));
                            }
                        }
                    }).on_hover_text(mode_help(self.mode));
                    let toggle=ui.add_enabled_ui(self.persistent_available,|ui|{
                        if self.persistent {
                            glass::plain(ui,&format!("{}h {:02}m",self.duration/60,self.duration%60)).on_hover_text("Persistent mode")
                        }else{
                            glass::icon_button(ui,Icon::Timer,"Persistent mode",vec2(34.,32.),None)
                        }
                    }).inner;
                    if toggle
                        .on_disabled_hover_text("Configure a compatible vision model to enable persistent tasks.").clicked() {
                        self.options = Some(RunOptions { minutes:self.persistent.then_some(self.duration), after:self.after });
                    }
                });
            });
        });
    }

    fn composer(&mut self, ui: &mut Ui, view: &SessionView, height: f32) {
        if self.disconnected {
            ui.label(
                RichText::new(
                    "RustySky disconnected. Copy your draft and reopen Sessions from Sky.",
                )
                .color(danger()),
            );
        }
        if let Some(warning) = &view.warning {
            ui.label(RichText::new(warning).small().color(amber()));
        }
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).small().color(danger()));
        } else if let Some(note) = &self.notice {
            ui.add(egui::Label::new(RichText::new(note).small().color(muted())).truncate())
                .on_hover_text(note);
        }
        if let Some(timer) = self.countdown {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{} in {} seconds",
                        power_label(timer.action),
                        timer.remaining
                    ))
                    .strong()
                    .color(amber()),
                );
                if primary(ui, "Cancel").clicked() {
                    self.post(Action::CancelPower);
                } else if self.acknowledged != Some(timer.nonce)
                    && ui.input(|i| !i.viewport().minimized.unwrap_or(false))
                {
                    self.acknowledged = Some(timer.nonce);
                    self.post(Action::Acknowledge(timer.nonce));
                }
            });
        }
        self.toolbar(ui, view);
        let mut send = false;
        let ready = self.ready();
        let busy = self.busy();
        let mut stop = false;
        let mut resume = false;
        let mut valid = false;
        let input_id = egui::Id::unique(("prompt", view.current));
        let focused = ui.memory(|m| m.has_focus(input_id));
        let draft = self.drafts.entry(view.current).or_default();
        let mut committed = false;
        if focused {
            ui.input(|i| {
                for event in &i.events {
                    if let egui::Event::Ime(event) = event {
                        match event {
                            egui::ImeEvent::Preedit { text, .. } => {
                                self.composing = !text.is_empty()
                            }
                            _ => {
                                self.composing = false;
                                committed = true;
                            }
                        }
                    }
                }
            });
        }
        // consume_key intentionally ignores extra Shift/Alt modifiers. Inspect
        // each individual event so Shift+Enter always reaches TextEdit.
        let enter = focused
            && self.options.is_none()
            && !self.composing
            && !committed
            && ui.input_mut(|i| {
                let mut send = false;
                i.events.retain(|event| {
                    if let egui::Event::Key {
                        key: egui::Key::Enter,
                        pressed: true,
                        repeat,
                        modifiers,
                        ..
                    } = event
                        && !modifiers.shift
                        && !modifiers.alt
                    {
                        send |= !repeat;
                        return false;
                    }
                    true
                });
                send
            });
        glass::panel(
            ui,
            Surface::Prompt(focused),
            Margin::symmetric(16, 11),
            |ui| {
                ui.set_width(ui.available_width());
                // Measure against the new viewport immediately. The bottom panel's
                // previous size may be one line tall after a paste or a resize.
                let max_height = (height * 0.31).min(height - 318.).clamp(52., 350.);
                egui::ScrollArea::vertical()
                    .id_salt(("draft", view.current))
                    .stick_to_bottom(true)
                    .auto_shrink([false, true])
                    .min_scrolled_height(max_height)
                    .max_height(max_height)
                    .show(ui, |ui| {
                        let field = ui.add(
                            TextEdit::multiline(draft)
                                .font(FontId::proportional(16.))
                                .id(input_id)
                                .desired_rows(if height < 520. { 2 } else { 3 })
                                .return_key(egui::KeyboardShortcut::new(
                                    egui::Modifiers::SHIFT,
                                    egui::Key::Enter,
                                ))
                                .hint_text("Describe a task or ask a follow-up…")
                                .desired_width(f32::INFINITY)
                                .frame(Frame::NONE),
                        );
                        if self.focus && self.options.is_none() && self.rename.is_none() {
                            field.request_focus();
                            self.focus = false;
                        }
                    });
                valid = !draft.trim().is_empty() && draft.len() <= MAX_PROMPT_BYTES;
                ui.horizontal(|ui| {
                    if draft.len() > MAX_PROMPT_BYTES {
                        ui.label(
                            RichText::new("Over the 128 KiB limit")
                                .small()
                                .color(danger()),
                        );
                    } else if self.persistent && self.after != After::Nothing {
                        ui.label(
                            RichText::new(format!(
                                "{} after verification",
                                power_label(self.after)
                            ))
                            .small()
                            .color(amber()),
                        );
                    } else if draft.len() > 500 {
                        ui.label(small(format!("{} characters", draft.chars().count())));
                    } else {
                        ui.label(small("Shift+Enter for a new line"));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if busy {
                            stop = glass::icon_button(
                                ui,
                                Icon::Stop,
                                "Stop",
                                vec2(35., 35.),
                                Some(Color32::from_rgb(140, 54, 49)),
                            )
                            .clicked();
                        } else if matches!(
                            self.state,
                            SessionState::Terminated | SessionState::Paused
                        ) {
                            resume = glass::icon_button(
                                ui,
                                Icon::Play,
                                "Resume",
                                vec2(35., 35.),
                                Some(BLUE),
                            )
                            .clicked();
                        } else {
                            let text = if self.persistent {
                                "Start task"
                            } else {
                                "Send"
                            };
                            send = ui
                                .add_enabled_ui(valid && ready, |ui| {
                                    glass::icon_button(
                                        ui,
                                        if self.persistent {
                                            Icon::Play
                                        } else {
                                            Icon::Send
                                        },
                                        text,
                                        vec2(35., 35.),
                                        Some(BLUE),
                                    )
                                })
                                .inner
                                .clicked();
                        }
                    });
                });
            },
        );
        if enter
            && valid
            && self.state == SessionState::Paused
            && rustysky::config::sessions::resume_phrase(draft)
        {
            draft.clear();
            resume = true;
        } else if (send || enter) && valid {
            self.send(ui.ctx(), view);
        }
        if stop {
            self.post(Action::Stop);
        }
        if resume {
            if self.state == SessionState::Paused {
                self.lowered = true;
                self.resuming = true;
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
            self.post(Action::Resume);
        }
    }

    fn settings(&mut self, ctx: &egui::Context, view: &SessionView) {
        let Some(mut options) = self.options else {
            return;
        };
        let mut apply = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::unique("persistent-dialog"))
            .backdrop_color(Color32::from_black_alpha(112)).frame(Frame::NONE)
            .show(ctx,|ui| glass::panel(ui,Surface::Settings,Margin::same(21),|ui|{
                ui.set_width(332_f32.min(ctx.content_rect().width()-64.));
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Persistent mode").size(20.).strong());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if switch(ui, options.minutes.is_some(), "Persistent mode") {
                            if options.minutes.is_some() {
                                options.minutes = None;
                                options.after = After::Nothing;
                            } else { options.minutes = Some(self.duration); }
                        }
                    });
                });
                ui.label("Sky checks the result after each pass and continues unfinished work until the time limit.");
                ui.add_space(4.);
                ui.add_enabled_ui(options.minutes.is_some(), |ui| {
                    ui.horizontal(|ui| {
                        let duration = options.minutes.unwrap_or(self.duration);
                        let mut hours = duration / 60;
                        let mut mins = duration % 60;
                        ui.label("Time limit");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add(egui::DragValue::new(&mut mins).range(0..=59).suffix(" min"));
                            ui.add(egui::DragValue::new(&mut hours).range(0..=MAX_MINUTES/60).suffix(" h"));
                        });
                        if options.minutes.is_some() { options.minutes = Some((hours * 60 + mins).clamp(1,MAX_MINUTES)); }
                    });
                    ui.horizontal(|ui| {
                        ui.label("When verified");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            glass::menu(ui,power_label(options.after),144.,|ui| for a in [After::Nothing, After::Sleep, After::Shutdown] {
                                    ui.selectable_value(&mut options.after,a,power_label(a));
                                });
                        });
                    });
                    if options.after != After::Nothing {
                        ui.label(RichText::new("Applies to the next task only. A 30-second countdown allows cancellation. Unsaved work may be lost.").small().color(amber()));
                    }
                    if view.pinned.is_some() {
                        ui.label(RichText::new("A pinned model waits on limits. Auto model can switch providers.").small().color(amber()));
                    }
                });
                ui.add_space(4.);
                ui.label(small("Sessions minimizes during work. Closing it, taking over or pressing Stop ends the run."));
                ui.add_space(4.);
                ui.horizontal(|ui| {
                    cancel = glass::button(ui,"Cancel",vec2(76.,33.),false).clicked();
                    ui.with_layout(Layout::right_to_left(Align::Center),|ui| {
                        apply = primary(ui,"Apply").clicked();
                    });
                });
            }));
        if apply {
            self.persistent = options.minutes.is_some();
            self.duration = options.minutes.unwrap_or(self.duration);
            self.after = options.after;
        }
        self.options = if apply || cancel || modal.should_close() {
            self.focus = true;
            None
        } else {
            Some(options)
        };
    }

    fn draw(&mut self, ui: &mut Ui) {
        chrome::resize(ui);
        glass::wallpaper(ui);
        let Some(view) = self.view.clone() else {
            ui.horizontal(|ui| {
                let start = ui.available_rect_before_wrap();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if chrome::controls(ui) {
                        ui.ctx()
                            .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                    }
                });
                chrome::drag(
                    ui,
                    egui::Rect::from_min_size(start.min, vec2(start.width() - 120., 36.)),
                );
            });
            ui.centered_and_justified(|ui| {
                if self.disconnected {
                    ui.label("Start RustySky and open Sessions from the Sky bar.");
                } else {
                    ui.spinner();
                }
            });
            return;
        };
        let size = ui.available_size();
        let wide = size.x >= 780.;
        if wide != self.wide {
            self.drawer = wide;
            self.wide = wide;
        }
        if self.drawer || wide {
            let mut expanded = self.drawer;
            let before = self.drawer;
            let frame = Frame::new().inner_margin(Margin::symmetric(12, 12));
            let sidebar = |ui: &mut Ui| {
                glass::panel(ui, Surface::Sidebar, Margin::symmetric(14, 14), |ui| {
                    ui.set_min_size(ui.available_size());
                    self.sidebar(ui, &view);
                });
            };
            if wide {
                egui::Panel::left("sessions")
                    .resizable(true)
                    .default_size(260.)
                    .show_separator_line(false)
                    .size_range(226. ..=(size.x * 0.38).min(370.))
                    .frame(frame)
                    .show_collapsible(ui, &mut expanded, sidebar);
                if expanded != before {
                    self.drawer = expanded;
                }
            } else {
                egui::CentralPanel::default().frame(frame).show(ui, sidebar);
                return;
            }
        }
        let pad = if ui.available_width() < 520. { 12 } else { 18 };
        let surface = Frame::new().inner_margin(Margin::symmetric(pad, 12));
        egui::Panel::top("title")
            .frame(surface)
            .show_separator_line(false)
            .show(ui, |ui| {
                glass::panel(ui, Surface::Header, Margin::symmetric(14, 8), |ui| {
                    ui.set_width(ui.available_width());
                    self.header(ui, &view);
                });
            });
        let bottom = ui.available_rect_before_wrap().bottom();
        let footer = egui::Panel::bottom("message")
            .frame(surface)
            .show_separator_line(false)
            .show(ui, |ui| {
                self.composer(ui, &view, size.y);
            });
        if (footer.response.rect.bottom() - bottom).abs() > 1. {
            ui.ctx()
                .request_discard("Reflow the draft after a resize or paste");
        }
        egui::CentralPanel::default()
            .frame(Frame::new().inner_margin(Margin::symmetric(pad, 0)))
            .show(ui, |ui| self.transcript(ui, &view));
        self.settings(ui.ctx(), &view);
    }
}

impl eframe::App for Chats {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.receive(ctx);
        self.window_events(ctx);
    }
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let now = ui.input(|i| i.time);
        let fold = match self.display {
            Display::Folding(start) => Some(((now - start) / 0.21).clamp(0., 1.) as f32),
            _ => self
                .expanding
                .map(|start| (1. - (now - start) / 0.29).clamp(0., 1.) as f32),
        };
        if matches!(self.display, Display::Folding(_) | Display::Sent { .. }) {
            ui.disable();
        }
        self.draw(ui);
        if let Some(t) = fold {
            let t = t * t * (3. - 2. * t);
            let scale = 1. - 0.64 * t;
            let rect = ui.ctx().content_rect();
            let pivot = rect.center_bottom();
            let translate = pivot.to_vec2() * (1. - scale);
            ui.ctx().transform_layer_shapes(
                ui.layer_id(),
                egui::emath::TSTransform::new(translate, scale),
            );
            if t <= 0. {
                self.expanding = None;
            }
            ui.ctx().request_repaint();
        }
    }
}

fn small(text: impl Into<String>) -> RichText {
    RichText::new(text).size(12.).color(muted())
}

fn title(s: &SessionInfo) -> &str {
    if s.title.is_empty() {
        if s.temporary {
            "Temporary chat"
        } else {
            "New session"
        }
    } else {
        &s.title
    }
}

fn short_model(model: &str) -> String {
    let name = model.rsplit('/').next().unwrap_or(model);
    if name.chars().count() <= 17 {
        name.into()
    } else {
        format!("{}…", name.chars().take(15).collect::<String>())
    }
}

fn age(at: u64) -> String {
    let mins = now_ms().saturating_sub(at) / 60_000;
    match mins {
        0 => "Just now".into(),
        1..60 => format!("{mins}m ago"),
        60..1440 => format!("{}h ago", mins / 60),
        _ => format!("{}d ago", mins / 1440),
    }
}

fn remaining(until: u64) -> String {
    let seconds = until.saturating_sub(now_ms()).div_ceil(1000);
    format!(
        "{}h {:02}m {:02}s",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

fn mode_name(mode: ExecutionMode) -> &'static str {
    match mode {
        ExecutionMode::Automatic => "Automatic",
        ExecutionMode::Standard => "Review risks",
        ExecutionMode::StepConfirm => "Ask every step",
        ExecutionMode::DryRun => "Plan only",
        ExecutionMode::Guide => "Guide only",
    }
}

fn mode_help(mode: ExecutionMode) -> &'static str {
    match mode {
        ExecutionMode::Automatic => {
            "Typed desktop tasks can act without step approvals. Use only on a trusted desktop."
        }
        ExecutionMode::Standard => "Ask before risky actions.",
        ExecutionMode::StepConfirm => "Ask before each desktop action.",
        ExecutionMode::DryRun => "Plan steps without applying them.",
        ExecutionMode::Guide => "Explain or highlight targets without controlling your desktop.",
    }
}

fn power_label(after: After) -> &'static str {
    match after {
        After::Nothing => "Do nothing",
        After::Sleep => "Sleep",
        After::Shutdown => "Shut down",
    }
}

//! The settings window. It is a separate process, so the agent itself never
//! loads a widget toolkit.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod chat;
mod chrome;
mod glass;
mod icons;
mod intro;
mod model;
mod silk;
mod sound;
mod worker;

use std::{
    path::PathBuf,
    process::ExitCode,
    sync::mpsc::{Receiver, Sender},
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontFamily, FontId, Frame, Layout, Margin, RichText,
    Stroke, TextEdit, TextStyle, Ui, vec2,
};
use rustysky::{
    config::{
        AppConfig, Engine, HudAnchor, HudStyle, MemoryConfig, MemorySnapshot, MemoryStore,
        ProviderConfig, appearance, persist::PreferencesPatch,
    },
    control::{ActionPacing, ExecutionMode},
    daemon::RuntimeSettingsPatch,
};

use icons::Icon;
use intro::Intro;
use model::{Choice, KeyStatus, Role, Speed};
use worker::{Done, HOSTS, Job};

const TITLE: &str = "RustySky Settings";
const SIZE: egui::Vec2 = vec2(640., 780.);
const BLUE: Color32 = Color32::from_rgb(55, 100, 89);

fn ink() -> Color32 {
    if appearance::dark() {
        Color32::from_rgb(236, 239, 236)
    } else {
        Color32::from_rgb(25, 32, 31)
    }
}
fn muted() -> Color32 {
    if appearance::dark() {
        Color32::from_rgb(185, 195, 192)
    } else {
        Color32::from_rgb(60, 72, 69)
    }
}
fn accent() -> Color32 {
    if appearance::dark() {
        Color32::from_rgb(169, 211, 197)
    } else {
        Color32::from_rgb(30, 85, 73)
    }
}
fn danger() -> Color32 {
    if appearance::dark() {
        Color32::from_rgb(242, 169, 158)
    } else {
        Color32::from_rgb(141, 44, 43)
    }
}
fn line_color() -> Color32 {
    if appearance::dark() {
        Color32::from_white_alpha(34)
    } else {
        Color32::from_black_alpha(35)
    }
}
fn field() -> Color32 {
    if appearance::dark() {
        Color32::from_black_alpha(66)
    } else {
        Color32::from_white_alpha(116)
    }
}

const SHORTCUTS: [&str; 6] = [
    "Ctrl+Space",
    "Ctrl+Shift+Space",
    "Ctrl+Alt+Space",
    "Alt+Space",
    "F9",
    "off",
];
const ENGINES: [(Engine, &str); 3] = [
    (Engine::Freefall, "Adaptive"),
    (Engine::Script, "Script"),
    (Engine::Tools, "Tools"),
];
const PACING: [(ActionPacing, &str); 3] = [
    (ActionPacing::Fast, "Fast"),
    (ActionPacing::Standard, "Standard"),
    (ActionPacing::Calm, "Calm"),
];
const MODES: [(ExecutionMode, &str); 5] = [
    (ExecutionMode::Automatic, "Automatic for typed tasks"),
    (ExecutionMode::Standard, "Risky actions"),
    (ExecutionMode::StepConfirm, "Every action"),
    (ExecutionMode::Guide, "Never act, only show me"),
    (ExecutionMode::DryRun, "Never act, only plan"),
];
const STYLES: [(HudStyle, &str); 4] = [
    (HudStyle::Sky, "Sky"),
    (HudStyle::Pill, "Pill"),
    (HudStyle::Companion, "Companion"),
    (HudStyle::TrayOnly, "Tray only"),
];
const ANCHORS: [(HudAnchor, &str); 6] = [
    (HudAnchor::TopLeft, "Top left"),
    (HudAnchor::TopRight, "Top right"),
    (HudAnchor::MiddleLeft, "Middle left"),
    (HudAnchor::MiddleRight, "Middle right"),
    (HudAnchor::BottomLeft, "Bottom left"),
    (HudAnchor::BottomRight, "Bottom right"),
];

/// The provider form of one role.
struct Editor {
    role: Role,
    choices: Vec<Choice>,
    selected: usize,
    provider: Option<(String, ProviderConfig)>,
    key: String,
    status: Option<KeyStatus>,
    found: Vec<String>,
    dirty: bool,
}

impl Editor {
    fn new(role: Role) -> Self {
        Self {
            role,
            choices: Vec::new(),
            selected: 0,
            provider: None,
            key: String::new(),
            status: None,
            found: Vec::new(),
            dirty: false,
        }
    }

    fn load(&mut self, app: &AppConfig) {
        self.choices = model::choices(app, self.role);
        // Saving one form must not discard what was typed into the other.
        if !self.dirty {
            self.select(model::selected(app, self.role, &self.choices));
            if let rustysky::config::RoleRoute::WithModel { model, .. } = self.role.route(app)
                && let Some((_, provider)) = &mut self.provider
            {
                provider.model = Some(model.clone());
            }
            self.dirty = false;
        }
    }

    fn select(&mut self, index: usize) {
        self.selected = index;
        self.provider = self.choices[index].provider.clone();
        self.key.clear();
        self.found.clear();
        self.status = None;
        self.dirty = true;
    }
}

struct App {
    jobs: Sender<Job>,
    done: Receiver<Done>,
    busy: usize,
    config: Option<AppConfig>,
    brain: Editor,
    voice: Editor,
    hosts: [bool; HOSTS.len()],
    running: bool,
    needs_restart: bool,
    notice: Option<(String, bool, Instant)>,
    instructions: Option<String>,
    memory_draft: Option<MemorySnapshot>,
    confirm_reset: bool,
    logo: egui::TextureHandle,
    intro: Option<Intro>,
    finished_intro: Option<Intro>,
}

impl App {
    fn new(
        cc: &eframe::CreationContext<'_>,
        path: PathBuf,
        explicit: bool,
        first_run: bool,
    ) -> Result<Self, String> {
        style(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        let (jobs, done) = worker::spawn(path, explicit, move || ctx.request_repaint())?;
        let icon = icon(384).ok_or("Cannot draw the logo")?;
        let logo = cc.egui_ctx.load_texture(
            "logo",
            egui::ColorImage::from_rgba_unmultiplied(
                [icon.width as usize, icon.height as usize],
                &icon.rgba,
            ),
            // It is drawn both very large and very small.
            egui::TextureOptions {
                mipmap_mode: Some(egui::TextureFilter::Linear),
                ..egui::TextureOptions::LINEAR
            },
        );
        let mut app = Self {
            jobs,
            done,
            busy: 0,
            config: None,
            brain: Editor::new(Role::Brain),
            voice: Editor::new(Role::Voice),
            hosts: [false; HOSTS.len()],
            running: false,
            needs_restart: false,
            notice: None,
            instructions: None,
            memory_draft: None,
            confirm_reset: false,
            logo,
            intro: None,
            finished_intro: None,
        };
        if first_run {
            app.intro = Some(Intro::new(cc.gl.as_ref(), default_shortcut()));
        }
        app.send(Job::Refresh);
        Ok(app)
    }

    fn send(&mut self, job: Job) {
        if self.jobs.send(job).is_ok() {
            self.busy += 1;
        }
    }

    fn editor(&mut self, role: Role) -> &mut Editor {
        match role {
            Role::Brain => &mut self.brain,
            Role::Voice => &mut self.voice,
        }
    }

    fn receive(&mut self) {
        while let Ok(done) = self.done.try_recv() {
            match done {
                Done::Config(config) => {
                    self.brain.load(&config);
                    self.voice.load(&config);
                    self.config = Some(*config);
                    self.check_key(Role::Brain);
                    self.check_key(Role::Voice);
                }
                Done::Running(running) => {
                    self.running = running;
                    self.needs_restart = false;
                }
                Done::Hosts(hosts) => self.hosts = hosts,
                Done::Key(role, status) => self.editor(role).status = Some(status),
                Done::Models(role, names) => self.editor(role).found = names,
                Done::Memory(draft) => {
                    self.memory_draft = draft;
                    self.confirm_reset = false;
                }
                Done::Notice(text) => self.notice = Some((text, false, Instant::now())),
                Done::Failed(text) => self.notice = Some((text, true, Instant::now())),
                Done::NeedsRestart => {
                    self.running = true;
                    self.needs_restart = true;
                }
                Done::Idle => self.busy = self.busy.saturating_sub(1),
            }
        }
    }

    fn check_key(&mut self, role: Role) {
        if let Some((_, provider)) = self.editor(role).provider.clone() {
            self.send(Job::KeyStatus(role, provider));
        }
    }

    fn general(&mut self, ui: &mut Ui, config: &AppConfig) {
        let shortcut = config.ui.hotkey.clone().unwrap_or(SHORTCUTS[0].into());
        let mut options: Vec<(String, String)> = SHORTCUTS
            .iter()
            .map(|s| (s.to_string(), shortcut_label(s)))
            .collect();
        if !SHORTCUTS.iter().any(|s| s.eq_ignore_ascii_case(&shortcut)) {
            options.push((shortcut.clone(), shortcut.clone()));
        }
        row(ui, "Open RustySky", "", |ui| {
            if let Some(hotkey) = menu(ui, "shortcut", &shortcut, &options) {
                self.preferences(PreferencesPatch {
                    hotkey: Some(hotkey),
                    ..Default::default()
                });
            }
        });
        line(ui);
        self.custom_instructions(ui, config);
        line(ui);
        row(
            ui,
            "Desktop engine",
            "Restart after changing the desktop engine.",
            |ui| {
                if let Some(engine) = menu(ui, "engine", &config.control.engine, &labels(&ENGINES))
                {
                    self.preferences(PreferencesPatch {
                        engine: Some(engine),
                        ..Default::default()
                    });
                }
            },
        );
        line(ui);
        row(
            ui,
            "Mouse speed",
            "How quickly the pointer moves and clicks",
            |ui| {
                if let Some(v) = menu(ui, "pacing", &config.control.pacing, &labels(&PACING)) {
                    self.live(RuntimeSettingsPatch {
                        pacing: Some(v),
                        ..Default::default()
                    });
                }
            },
        );
        line(ui);
        row(
            ui,
            "Desktop permissions",
            "Automatic runs typed tasks without step approvals.",
            |ui| {
                let now = config.control.execution_mode;
                if let Some(v) = menu(ui, "mode", &now, &labels(&MODES)) {
                    self.live(RuntimeSettingsPatch {
                        mode: Some(v),
                        ..Default::default()
                    });
                }
            },
        );
        line(ui);
        row(ui, "Appearance", "", |ui| {
            if let Some(v) = menu(ui, "style", &config.ui.hud_style, &labels(&STYLES)) {
                self.live(RuntimeSettingsPatch {
                    hud_style: Some(v),
                    ..Default::default()
                });
            }
        });
        if config.ui.hud_style != HudStyle::Sky {
            line(ui);
            row(ui, "Position", "", |ui| {
                if let Some(v) = menu(ui, "anchor", &config.ui.hud_anchor, &labels(&ANCHORS)) {
                    self.live(RuntimeSettingsPatch {
                        hud_anchor: Some(v),
                        ..Default::default()
                    });
                }
            });
        }
        line(ui);
        row(
            ui,
            "Memory",
            "Save facts across sessions with “remember …”",
            |ui| {
                let on = config.memory.enabled;
                if switch(ui, on, "Memory") {
                    self.preferences(PreferencesPatch {
                        memory_enabled: Some(!on),
                        ..Default::default()
                    });
                }
                if self.memory_draft.is_none()
                    && ui
                        .add_enabled_ui(self.busy == 0, |ui| {
                            glass::icon_button(
                                ui,
                                Icon::Edit,
                                "Manage memory",
                                vec2(30., 30.),
                                None,
                            )
                        })
                        .inner
                        .clicked()
                {
                    self.send(Job::ReadMemory);
                }
            },
        );
        line(ui);
        if self.memory_draft.is_some() {
            self.edit_memory(ui);
            return;
        }
        row(ui, "Reset RustySky's memory", "", |ui| {
            let label = if self.confirm_reset {
                "Delete everything"
            } else {
                "Reset"
            };
            if ui.add(glass::Button::new(label).color(danger())).clicked() {
                if self.confirm_reset {
                    self.send(Job::ResetMemory);
                }
                self.confirm_reset = !self.confirm_reset;
            }
            if self.confirm_reset && glass::plain(ui, "Keep").clicked() {
                self.confirm_reset = false;
            }
        });
    }

    fn edit_memory(&mut self, ui: &mut Ui) {
        note(
            ui,
            "Keep one fact per line. Edit or remove lines here. When memory is on, your models can read these notes. Keep passwords and keys out.",
        );
        let Some(draft) = &mut self.memory_draft else {
            return;
        };
        let mut save = None;
        let mut cancel = false;
        ui.add_enabled_ui(self.busy == 0, |ui| {
            ui.add(
                TextEdit::multiline(&mut draft.text)
                    .desired_rows(5)
                    .desired_width(f32::INFINITY)
                    .char_limit(MemoryStore::MAX_CHARS)
                    .hint_text("My project uses Firefox for browser testing."),
            );
            ui.add_space(8.);
            ui.horizontal(|ui| {
                if primary(ui, "Save memory").clicked() {
                    save = Some(draft.clone());
                }
                cancel = glass::plain(ui, "Cancel").clicked();
                ui.label(
                    RichText::new(format!(
                        "{} / {}",
                        draft.text.chars().count(),
                        MemoryStore::MAX_CHARS
                    ))
                    .color(muted()),
                );
            });
        });
        ui.add_space(10.);
        if let Some(draft) = save {
            self.send(Job::SaveMemory(draft));
        } else if cancel {
            self.memory_draft = None;
        }
    }

    fn custom_instructions(&mut self, ui: &mut Ui, config: &AppConfig) {
        let saved = config.memory.instructions.clone().unwrap_or_default();
        row(
            ui,
            "Custom instructions",
            "RustySky follows these in every session",
            |ui| {
                if self.instructions.is_none()
                    && glass::icon_button(
                        ui,
                        Icon::Edit,
                        "Edit custom instructions",
                        vec2(30., 30.),
                        None,
                    )
                    .clicked()
                {
                    self.instructions = Some(saved);
                }
            },
        );
        let Some(text) = &mut self.instructions else {
            return;
        };
        ui.add(
            TextEdit::multiline(text)
                .desired_rows(5)
                .desired_width(f32::INFINITY)
                .char_limit(MemoryConfig::MAX_INSTRUCTION_CHARS)
                .hint_text(
                    "For example: use Firefox for links, and never send mail without asking",
                ),
        );
        ui.add_space(8.);
        let text = text.clone();
        ui.horizontal(|ui| {
            if primary(ui, "Save").clicked() {
                self.preferences(PreferencesPatch {
                    instructions: Some(text),
                    ..Default::default()
                });
                self.instructions = None;
            } else if glass::plain(ui, "Cancel").clicked() {
                self.instructions = None;
            }
        });
        ui.add_space(10.);
    }

    fn provider(&mut self, ui: &mut Ui, role: Role) {
        let busy = self.busy > 0;
        let allow_fallback = role == Role::Brain
            && self
                .config
                .as_ref()
                .is_some_and(|app| app.control.engine == Engine::Freefall);
        let mut job = None;
        let mut check = false;
        let editor = self.editor(role);
        let options: Vec<_> = editor
            .choices
            .iter()
            .enumerate()
            .map(|(i, c)| (i, c.label.clone()))
            .collect();
        row(ui, "Provider", "", |ui| {
            if let Some(index) = menu(ui, role.name(), &editor.selected, &options) {
                editor.select(index);
                check = true;
            }
        });
        if let Some((name, provider)) = &mut editor.provider {
            let custom = provider.endpoint.is_some() || name == "custom";
            if custom {
                line(ui);
                let endpoint = provider.endpoint.get_or_insert_default();
                row(ui, "Address", "", |ui| {
                    let field = TextEdit::singleline(endpoint)
                        .hint_text("http://127.0.0.1:8000/v1")
                        .desired_width((ui.available_width() - 18.).clamp(64., 300.));
                    editor.dirty |= ui.add(field).changed();
                });
            }
            line(ui);
            let need_new_key = editor.key.trim().is_empty()
                && editor.status != Some(KeyStatus::NotNeeded)
                && editor
                    .choices
                    .get(editor.selected)
                    .and_then(|c| c.provider.as_ref())
                    .is_none_or(|(_, original)| model::changed_address(provider, original));
            row(ui, "Model", "", |ui| {
                let model = provider.model.get_or_insert_default();
                if !editor.found.is_empty() {
                    let list: Vec<_> = editor
                        .found
                        .iter()
                        .map(|m| (m.clone(), m.clone()))
                        .collect();
                    if let Some(name) = menu(ui, (role.name(), "found"), model, &list) {
                        *model = name;
                        editor.dirty = true;
                    }
                } else {
                    if ui
                        .add_enabled_ui(!busy && !need_new_key, |ui| {
                            glass::icon_button(
                                ui,
                                Icon::Search,
                                "Find models",
                                vec2(30., 30.),
                                None,
                            )
                        })
                        .inner
                        .on_disabled_hover_text("Enter a new key for the changed address")
                        .clicked()
                    {
                        job = Some(Job::FindModels(role, trimmed(provider), editor.key.clone()));
                    }
                    let model = provider.model.get_or_insert_default();
                    let field = TextEdit::singleline(model)
                        .hint_text("Model name")
                        .desired_width((ui.available_width() - 18.).clamp(64., 230.));
                    editor.dirty |= ui.add(field).changed();
                }
            });
            if editor.status != Some(KeyStatus::NotNeeded) || custom {
                line(ui);
                let note = match &editor.status {
                    _ if need_new_key => "Enter a new key for this address",
                    Some(KeyStatus::Saved) => "Saved for your Windows account only",
                    Some(KeyStatus::Environment) => "Using your environment variable",
                    Some(KeyStatus::Unreadable) => "The saved key cannot be read",
                    Some(KeyStatus::NotNeeded) => "Only if the server asks for one",
                    _ => "",
                };
                row(ui, "API key", note, |ui| {
                    let hint = if editor.status == Some(KeyStatus::Saved) {
                        "••••••••"
                    } else {
                        "Paste your key"
                    };
                    let field = TextEdit::singleline(&mut editor.key)
                        .password(true)
                        .hint_text(hint)
                        .desired_width((ui.available_width() - 18.).clamp(64., 300.));
                    editor.dirty |= ui.add(field).changed();
                });
            }
            if role == Role::Brain && Speed::adjustable(provider) {
                line(ui);
                row(ui, "Model speed", "", |ui| {
                    let now = Speed::of(provider);
                    let options = Speed::ALL.map(|s| (Some(s), s.label().to_owned()));
                    if let Some(Some(speed)) = menu(ui, "speed", &now, &options) {
                        speed.apply(provider);
                        editor.dirty = true;
                    }
                });
            }
            if role == Role::Brain && model::hears(provider) {
                line(ui);
                note(ui, "This model listens and speaks by itself.");
            }
        } else if role == Role::Brain {
            line(ui);
            note(
                ui,
                "Choose a model to start. Models on this computer are private and need no key.",
            );
        }
        if editor.dirty {
            line(ui);
            ui.add_space(10.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled_ui(!busy, |ui| primary(ui, "Save"))
                    .inner
                    .clicked()
                {
                    job = Some(Job::SaveModel(
                        role,
                        editor.provider.clone(),
                        std::mem::take(&mut editor.key),
                    ));
                    editor.dirty = false;
                }
                if allow_fallback
                    && let Some((name, provider)) = &editor.provider
                    && !model::hears(provider)
                    && ui.add_enabled(!busy, glass::Button::new("Save as fallback"))
                        .on_hover_text("Keep the current model. A new key is saved separately for this account.")
                        .clicked()
                {
                    job = Some(Job::SaveFallback(name.clone(), trimmed(provider), std::mem::take(&mut editor.key)));
                    editor.dirty = false;
                }
            });
            ui.add_space(10.);
        }
        if check {
            self.check_key(role);
        }
        if let Some(job) = job {
            self.send(job);
        }
    }

    fn fallbacks(&mut self, ui: &mut Ui, config: &AppConfig) {
        note(
            ui,
            "Choose a vision model above and use Save as fallback. If a limit is reached, these providers receive the task and screenshots in order.",
        );
        let routes = &config.control.freefall_fallbacks;
        for (index, route) in routes.iter().enumerate() {
            let provider = config.active_provider("brain", route).ok().flatten();
            let model = provider
                .as_ref()
                .and_then(rustysky::config::effective_model_id)
                .unwrap_or("Default model");
            line(ui);
            ui.push_id(index, |ui| {
                row(
                    ui,
                    &format!("{}. {}", index + 1, route.provider()),
                    model,
                    |ui| {
                        let mut next = routes.clone();
                        if ui
                            .add_enabled_ui(self.busy == 0, |ui| {
                                glass::icon_button(
                                    ui,
                                    Icon::Trash,
                                    "Remove from fallbacks and keep the saved key",
                                    vec2(30., 30.),
                                    None,
                                )
                            })
                            .inner
                            .clicked()
                        {
                            next.remove(index);
                        } else if ui
                            .add_enabled_ui(self.busy == 0 && index > 0, |ui| {
                                glass::icon(ui, Icon::Up)
                            })
                            .inner
                            .clicked()
                        {
                            next.swap(index - 1, index);
                        } else {
                            return;
                        }
                        self.preferences(PreferencesPatch {
                            freefall_fallbacks: Some(next),
                            ..Default::default()
                        });
                    },
                );
            });
        }
    }

    fn connections(&mut self, ui: &mut Ui) {
        for (i, (_, _, label)) in HOSTS.iter().enumerate() {
            if i > 0 {
                line(ui);
            }
            row(ui, label, "", |ui| {
                let on = self.hosts[i];
                if switch(ui, on, label) {
                    self.send(Job::Connect(i, !on));
                }
            });
        }
        line(ui);
        row(
            ui,
            "Any other MCP client",
            "Add this as a local (stdio) server",
            |ui| {
                if glass::icon_button(ui, Icon::Copy, "Copy setup", vec2(30., 30.), None).clicked()
                    && let Ok(exe) = std::env::current_exe()
                {
                    let exe =
                        exe.with_file_name(format!("rustysky{}", std::env::consts::EXE_SUFFIX));
                    let entry = serde_json::json!({
                        "mcpServers": {"rustysky": {"command": exe, "args": ["mcp"]}}
                    });
                    ui.ctx().copy_text(format!("{entry:#}"));
                    self.notice = Some(("Copied".into(), false, Instant::now()));
                }
            },
        );
    }

    fn preferences(&mut self, patch: PreferencesPatch) {
        self.send(Job::Preferences(patch));
    }

    fn live(&mut self, patch: RuntimeSettingsPatch) {
        self.send(Job::Live(patch));
    }

    /// Keep the window controls reachable when the settings scroll.
    fn header(&self, ui: &mut Ui) -> bool {
        let mut play = false;
        egui::Panel::top("settings-header")
            .frame(Frame::new().inner_margin(Margin::symmetric(18, 12)))
            .show_separator_line(false)
            .show(ui, |ui| {
                glass::panel(ui, glass::Surface::Header, Margin::symmetric(12, 8), |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let start = ui.next_widget_position();
                        ui.add(egui::Image::new(&self.logo).fit_to_exact_size(vec2(34., 34.)));
                        ui.label(RichText::new("RustySky").size(20.).strong());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if chrome::controls(ui) {
                                ui.ctx()
                                    .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                            }
                            if cfg!(windows) {
                                ui.add_space(9.);
                            }
                            glass::theme_button(ui);
                            play = glass::icon_button(
                                ui,
                                Icon::Play,
                                "Play introduction",
                                vec2(30., 30.),
                                None,
                            )
                            .clicked();
                            let end = ui.available_rect_before_wrap();
                            chrome::drag(
                                ui,
                                egui::Rect::from_min_max(
                                    egui::pos2(start.x, end.top()),
                                    end.right_bottom(),
                                ),
                            );
                        });
                    });
                });
            });
        play
    }

    fn footer(&mut self, ui: &mut Ui) {
        const SHOWN: Duration = Duration::from_secs(5);
        if let Some((_, false, since)) = &self.notice {
            match SHOWN.checked_sub(since.elapsed()) {
                Some(left) => ui.ctx().request_repaint_after(left),
                None => self.notice = None,
            }
        }
        ui.horizontal(|ui| {
            ui.set_min_height(34.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if !self.running {
                    Some("Start RustySky")
                } else if self.needs_restart {
                    Some("Restart to apply")
                } else {
                    None
                };
                if let Some(label) = label
                    && self.config.is_some()
                    && ui
                        .add_enabled_ui(self.busy == 0, |ui| primary(ui, label))
                        .inner
                        .clicked()
                {
                    self.send(Job::Restart);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let (text, color) = match &self.notice {
                        Some((text, failed, _)) => {
                            (text.as_str(), if *failed { danger() } else { ink() })
                        }
                        None if self.busy > 0 => ("Working…", muted()),
                        None if self.running => ("RustySky is running", muted()),
                        None => ("RustySky is not running", muted()),
                    };
                    ui.add(egui::Label::new(RichText::new(text).color(color)).truncate());
                });
            });
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        self.receive();
        chrome::resize(ui);
        if let (Some(intro), Some(gl)) = (self.finished_intro.take(), frame.gl()) {
            intro.destroy(gl);
        }
        if let Some(intro) = &mut self.intro {
            let done = egui::CentralPanel::default()
                .frame(Frame::new().fill(Color32::from_rgb(232, 235, 232)))
                .show(ui, |ui| intro.show(ui, &self.logo))
                .inner;
            // Sound and Skip use the upper right of the intro canvas.
            if cfg!(windows) {
                egui::Area::new(egui::Id::unique("intro-window-controls"))
                    .anchor(egui::Align2::LEFT_TOP, vec2(14., 14.))
                    .movable(false)
                    .show(ui.ctx(), |ui| {
                        ui.set_width(132.);
                        glass::panel(ui, glass::Surface::Header, Margin::symmetric(8, 5), |ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if chrome::controls(ui) {
                                    ui.ctx()
                                        .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                                }
                            });
                        });
                    });
            }
            if done {
                // The frame that still uses it is drawn after this returns.
                self.finished_intro = self.intro.take();
                resize(ui.ctx(), SIZE, true);
            }
            return;
        }
        glass::wallpaper(ui);
        if self.header(ui) {
            let shortcut = match &self.config {
                Some(config) => shown_shortcut(config),
                None => default_shortcut(),
            };
            self.intro = Some(Intro::new(frame.gl(), shortcut));
            resize(ui.ctx(), intro::SIZE, false);
        }
        let page = Frame::NONE;
        egui::Panel::bottom("footer")
            .frame(
                page.fill(if appearance::dark() {
                    Color32::from_black_alpha(132)
                } else {
                    Color32::from_white_alpha(144)
                })
                .inner_margin(Margin::symmetric(24, 12)),
            )
            .show_separator_line(false)
            .show(ui, |ui| self.footer(ui));
        egui::CentralPanel::default().frame(page).show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| {
                    Frame::new()
                        .inner_margin(Margin {
                            left: 24,
                            right: 24,
                            top: 2,
                            bottom: 20,
                        })
                        .show(ui, |ui| {
                            let Some(config) = self.config.clone() else {
                                return;
                            };
                            card(ui, "", |ui| self.general(ui, &config));
                            card(ui, "Model", |ui| self.provider(ui, Role::Brain));
                            if config.control.engine == Engine::Freefall {
                                card(ui, "Automatic fallbacks", |ui| self.fallbacks(ui, &config));
                            }
                            card(ui, "Voice", |ui| {
                                if config.routing.speech.provider() == "passthrough" {
                                    note(ui, "Your model listens to the microphone by itself.");
                                } else {
                                    self.provider(ui, Role::Voice);
                                }
                            });
                            card(ui, "Let other AI apps use this computer", |ui| {
                                self.connections(ui);
                            });
                        });
                });
        });
    }
}

/// Switch scenes without disturbing a maximized or full-screen window.
fn resize(ctx: &egui::Context, size: egui::Vec2, decorated: bool) {
    use egui::ViewportCommand::{Decorations, InnerSize, OuterPosition};
    let old = ctx.input(|i| i.viewport().outer_rect);
    if !cfg!(windows) {
        ctx.send_viewport_cmd(Decorations(decorated));
    }
    if ctx.input(|i| i.viewport().maximized == Some(true) || i.viewport().fullscreen == Some(true))
    {
        return;
    }
    ctx.send_viewport_cmd(InnerSize(size));
    // Wayland does not report a position, and its compositor decides anyway.
    if let Some(old) = old {
        let corner = old.center() - size / 2.;
        ctx.send_viewport_cmd(OuterPosition(corner.max(egui::Pos2::ZERO)));
    }
}

/// The global shortcut exists on Windows only.
fn default_shortcut() -> Option<String> {
    cfg!(windows).then(|| SHORTCUTS[0].to_owned())
}

fn shown_shortcut(config: &AppConfig) -> Option<String> {
    match &config.ui.hotkey {
        Some(shortcut) if cfg!(windows) => (shortcut != "off").then(|| shortcut.clone()),
        _ => default_shortcut(),
    }
}

/// Whether this is the first start. It counts as shown from here on, even if
/// the person closes it early.
fn first_run() -> bool {
    let Some(marker) = rustysky::config::intro_marker() else {
        return false;
    };
    if marker.exists() {
        return false;
    }
    let made = marker
        .parent()
        .is_some_and(|dir| std::fs::create_dir_all(dir).is_ok());
    // If it cannot be remembered, do not play it on every start.
    made && std::fs::write(marker, "").is_ok()
}

fn trimmed(provider: &ProviderConfig) -> ProviderConfig {
    let mut provider = provider.clone();
    provider.endpoint = provider
        .endpoint
        .map(|e| e.trim().to_owned())
        .filter(|e| !e.is_empty());
    provider
}

fn shortcut_label(shortcut: &str) -> String {
    match shortcut {
        "off" => "No shortcut".into(),
        other => other.replace('+', " + "),
    }
}

fn labels<T: Copy>(list: &[(T, &str)]) -> Vec<(T, String)> {
    list.iter().map(|(v, s)| (*v, (*s).to_owned())).collect()
}

fn card(ui: &mut Ui, title: &str, body: impl FnOnce(&mut Ui)) {
    if !title.is_empty() {
        ui.label(RichText::new(title).size(15.).strong());
        ui.add_space(6.);
    }
    glass::panel(
        ui,
        glass::Surface::Settings,
        Margin::symmetric(18, 4),
        |ui| {
            ui.set_width(ui.available_width());
            body(ui);
        },
    );
    ui.add_space(22.);
}

fn row(ui: &mut Ui, title: &str, detail: &str, control: impl FnOnce(&mut Ui)) {
    ui.add_space(10.);
    ui.horizontal(|ui| {
        ui.set_min_height(32.);
        let label_width = (ui.available_width() - 225.).max(120.);
        ui.vertical(|ui| {
            ui.set_max_width(label_width);
            ui.spacing_mut().item_spacing.y = 2.;
            if detail.is_empty() {
                ui.add_space(6.);
            }
            ui.label(title);
            if !detail.is_empty() {
                ui.label(RichText::new(detail).size(12.).color(muted()));
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), control);
    });
    ui.add_space(10.);
}

fn note(ui: &mut Ui, text: &str) {
    ui.add_space(12.);
    ui.label(RichText::new(text).color(muted()));
    ui.add_space(12.);
}

fn line(ui: &mut Ui) {
    let rect = ui.available_rect_before_wrap();
    ui.painter()
        .hline(rect.x_range(), rect.top(), Stroke::new(1., line_color()));
}

/// Returns a newly chosen value only.
fn menu<T: PartialEq + Clone>(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    current: &T,
    options: &[(T, String)],
) -> Option<T> {
    let shown = options
        .iter()
        .find(|(value, _)| value == current)
        .map_or("Choose…", |(_, label)| label);
    let mut chosen = None;
    ui.push_id(id, |ui| {
        glass::menu(ui, shown, ui.available_width().min(206.), |ui| {
            for (value, label) in options {
                if ui.selectable_label(value == current, label).clicked() && value != current {
                    chosen = Some(value.clone());
                }
            }
        })
    });
    chosen
}

fn primary(ui: &mut Ui, label: &str) -> egui::Response {
    glass::button(ui, label, vec2(72., 32.), true)
}

fn switch(ui: &mut Ui, on: bool, label: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(42., 24.), egui::Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, ui.is_enabled(), on, label));
    let at = glass::spring(
        ui,
        response.id.with("toggle"),
        u8::from(on) as f32,
        rustysky::overlay::rust_glass::Tuning::BOUNCY,
    );
    let pressed = glass::spring(
        ui,
        response.id.with("hold"),
        u8::from(response.is_pointer_button_down_on()) as f32,
        rustysky::overlay::rust_glass::Tuning::PRESS,
    );
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        12.,
        if appearance::dark() {
            Color32::from_rgb(79, 84, 84)
        } else {
            Color32::from_rgb(148, 156, 152)
        }
        .lerp_to_gamma(Color32::from_rgb(68, 123, 106), at.clamp(0., 1.)),
    );
    if response.has_focus() {
        painter.rect_stroke(
            rect.expand(2.),
            14.,
            Stroke::new(1.5, accent()),
            egui::StrokeKind::Outside,
        );
    }
    let x = egui::lerp(rect.left() + 12. ..=rect.right() - 12., at);
    let knob = egui::Rect::from_center_size(
        egui::pos2(x, rect.center().y),
        vec2(19. + pressed * 5., 19. + pressed * 1.5),
    );
    painter.rect_filled(
        knob.translate(vec2(0., 1.3)),
        10.,
        Color32::from_black_alpha(30),
    );
    painter.rect_filled(knob, 10., Color32::WHITE);
    response.clicked()
}

fn style(ctx: &egui::Context) {
    // The system font covers more scripts than the bundled one.
    #[cfg_attr(not(windows), expect(unused_mut))]
    let mut fonts = egui::FontDefinitions::default();
    #[cfg(windows)]
    if let Some(dir) = std::env::var_os("SystemRoot")
        && let Ok(data) = std::fs::read(PathBuf::from(dir).join("Fonts").join("segoeui.ttf"))
    {
        let data = egui::FontData::from_owned(data);
        fonts.font_data.insert("system".into(), data.into());
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "system".into());
    }
    ctx.set_fonts(fonts);
    appearance::refresh();
    colors(ctx);
}

fn colors(ctx: &egui::Context) {
    let dark = appearance::dark();
    ctx.set_theme(if dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    let card = if dark {
        Color32::from_rgb(38, 43, 42)
    } else {
        Color32::from_rgb(229, 233, 228)
    };
    let hover = if dark {
        Color32::from_white_alpha(38)
    } else {
        Color32::from_white_alpha(182)
    };
    ctx.all_styles_mut(|style| {
        for (text, size) in [
            (TextStyle::Body, 14.),
            (TextStyle::Button, 14.),
            (TextStyle::Small, 12.),
        ] {
            style
                .text_styles
                .insert(text, FontId::new(size, FontFamily::Proportional));
        }
        style.spacing.button_padding = vec2(12., 6.);
        style.spacing.interact_size.y = 32.;
        style.spacing.item_spacing.x = 8.;
        let v = &mut style.visuals;
        *v = if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        v.override_text_color = None;
        v.panel_fill = card;
        v.window_fill = card;
        v.window_stroke = Stroke::new(1., line_color());
        v.window_corner_radius = CornerRadius::same(21);
        v.menu_corner_radius = CornerRadius::same(15);
        v.text_edit_bg_color = Some(field());
        v.selection.bg_fill = if dark {
            Color32::from_rgb(69, 97, 90)
        } else {
            Color32::from_rgb(166, 198, 187)
        };
        v.selection.stroke = Stroke::new(1., ink());
        for (widget, fill) in [
            (&mut v.widgets.noninteractive, card),
            (&mut v.widgets.inactive, field()),
            (&mut v.widgets.hovered, hover),
            (&mut v.widgets.active, hover),
            (&mut v.widgets.open, hover),
        ] {
            widget.bg_fill = fill;
            widget.weak_bg_fill = fill;
            widget.bg_stroke = Stroke::new(1., line_color());
            widget.fg_stroke = Stroke::new(1., ink());
            widget.corner_radius = CornerRadius::same(15);
            widget.expansion = 0.;
        }
        v.widgets.noninteractive.bg_stroke = Stroke::new(1., line_color());
        v.widgets.hovered.expansion = 1.;
        v.widgets.active.expansion = 1.5;
    });
}

fn icon(size: u32) -> Option<egui::IconData> {
    let logo = rustysky::overlay::logo(size)?;
    let rgba = logo
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    Some(egui::IconData {
        rgba,
        width: size,
        height: size,
    })
}

/// Bring an open settings window forward instead of adding another.
#[cfg(windows)]
fn focus_existing() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    let title: Vec<u16> = TITLE.encode_utf16().chain([0]).collect();
    unsafe {
        let window = FindWindowW(std::ptr::null(), title.as_ptr());
        if window.is_null() {
            return false;
        }
        ShowWindow(window, SW_RESTORE);
        SetForegroundWindow(window);
    }
    true
}

#[cfg(not(windows))]
fn focus_existing() -> bool {
    false
}

fn main() -> ExitCode {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--sessions")
    {
        return chat::run();
    }
    let mut args = std::env::args_os().skip(1);
    let explicit = match (args.next(), args.next()) {
        (Some(flag), Some(path)) if flag == "--config" => {
            Some(worker::absolute(&PathBuf::from(path)))
        }
        _ => None,
    };
    if focus_existing() {
        return ExitCode::SUCCESS;
    }
    let default = worker::default_path();
    let Some(path) = explicit.clone().or_else(|| default.clone()) else {
        eprintln!("Home directory unavailable");
        return ExitCode::FAILURE;
    };
    let explicit = explicit.is_some() && explicit != default;
    let first_run = first_run();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_decorations(!cfg!(windows) && !first_run)
        .with_inner_size(if first_run { intro::SIZE } else { SIZE })
        .with_min_inner_size([540., 420.]);
    if let Some(icon) = icon(64) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        centered: true,
        ..Default::default()
    };
    let config = path.clone();
    let run = eframe::run_native(
        "rustysky-settings",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, path, explicit, first_run)?))),
    );
    if let Err(error) = run {
        eprintln!("{error}");
        // Virtual machines and remote sessions can lack the graphics support
        // that a window needs.
        let console = std::env::current_exe().is_ok_and(|exe| {
            let main = exe.with_file_name(format!("rustysky{}", std::env::consts::EXE_SUFFIX));
            rustysky::daemon::spawn_console(&main, &config)
        });
        if !console {
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

use super::*;
use egui::{Event, Key, Modifiers, Pos2, Rect};
use rustysky::{config::sessions::Exchange, control::CommandOutcome};

struct Window {
    ctx: egui::Context,
    app: Chats,
    rx: Receiver<(Action, usize)>,
    tx: Sender<Snapshot>,
    id: Uuid,
    step: usize,
}

impl Window {
    fn new() -> Self {
        let ctx = egui::Context::default();
        let (send, rx) = mpsc::channel();
        let (tx, receive) = mpsc::channel();
        let mut app = Chats::new(&ctx, send, receive);
        let id = Uuid::new_v4();
        app.persistent_available = true;
        app.view = Some(Arc::new(example(id)));
        Self {
            ctx,
            app,
            rx,
            tx,
            id,
            step: 0,
        }
    }

    fn draw(&mut self, w: f32, h: f32, events: Vec<Event>) -> egui::FullOutput {
        let mut output = self.render(w, h, events);
        output.textures_delta.clear();
        output
    }

    fn render(&mut self, w: f32, h: f32, events: Vec<Event>) -> egui::FullOutput {
        self.step += 1;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w, h))),
            time: Some(self.step as f64 / 20.),
            events,
            focused: true,
            ..Default::default()
        };
        self.app.receive(&self.ctx);
        self.ctx.run_ui(input, |ui| self.app.draw(ui))
    }
}

fn example(id: Uuid) -> SessionView {
    let sessions = [
        "Review the checkout screen",
        "Keyboard shortcuts",
        "Outline the release notes",
        "Organize these files",
    ]
    .iter()
    .enumerate()
    .map(|(i, title)| SessionInfo {
        id: if i == 0 { id } else { Uuid::new_v4() },
        title: title.to_string(),
        count: i + 2,
        updated: now_ms().saturating_sub(i as u64 * 6_400_000),
        temporary: false,
    })
    .collect();
    let mut turns = vec![];
    for (user, answer) in [
        (
            "Where do I change the delivery address?",
            "Choose Edit beside the delivery address at the top of the order. You can change the postcode and city there.",
        ),
        (
            "Will that update my billing address too?",
            "Billing has its own section. Leave the checkbox below the delivery address clear to keep them separate.",
        ),
    ] {
        turns.push(Exchange {
            at: now_ms(),
            user: user.into(),
            answer: answer.into(),
            outcome: CommandOutcome::Completed,
            model: Some("second/vision".into()),
            checkpoint: false,
        });
    }
    SessionView {
        revision: 3,
        current: id,
        sessions,
        turns,
        earlier: 0,
        compacted: 0,
        models: vec!["primary/gemini".into(), "second/vision".into()],
        pinned: None,
        warning: None,
        saving: false,
        progress: None,
    }
}

fn key(modifiers: Modifiers) -> Event {
    Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn target(w: &Window, output: &egui::FullOutput, label: &str) -> Rect {
    let name = match label {
        "Sessions" => Icon::Sidebar.label(),
        "Bar" if cfg!(windows) => Icon::Minimize.label(),
        "Bar" => Icon::Bar.label(),
        "Persistent" => Icon::Timer.label(),
        _ => label,
    };
    w.ctx
        .data(|d| d.get_temp(egui::Id::unique(("icon-hit", name))))
        .unwrap_or_else(|| text_rect(output, label))
}

fn text_rect(output: &egui::FullOutput, label: &str) -> Rect {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.job.text == label => Some(t.visual_bounding_rect()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("Missing label {label}"))
}

#[test]
fn long_prompt_shift_enter_and_single_submission_survive_a_resize() {
    let mut w = Window::new();
    w.draw(1030., 750., vec![]);
    let body = "A line with Unicode 🦀 and some words to wrap.\n".repeat(110);
    w.draw(1030., 750., vec![Event::Paste(body.clone())]);
    assert_eq!(w.app.drafts[&w.id], body);
    let out = w.draw(410., 420., vec![key(Modifiers::SHIFT)]);
    assert_eq!(w.app.drafts[&w.id].len(), body.len() + 1);
    assert!(w.rx.try_recv().is_err());
    let send = target(&w, &out, "Send");
    assert!(send.right() <= 410. && send.bottom() <= 420., "{send:?}");
    // A second key-down with no intervening release is autorepeat in egui.
    let mut release = key(Modifiers::SHIFT);
    if let Event::Key { pressed, .. } = &mut release {
        *pressed = false;
    }
    w.draw(
        825.,
        645.,
        vec![release, Event::Text("final thought".into())],
    );
    assert!(w.app.drafts[&w.id].ends_with("final thought"), "input lost");
    assert!(w.app.ready());
    assert!(
        w.ctx
            .memory(|m| m.has_focus(egui::Id::unique(("prompt", w.id)))),
        "focus lost"
    );
    w.draw(825., 645., vec![key(Modifiers::NONE)]);
    assert!(w.app.pending, "Send missed");
    w.draw(825., 645., vec![key(Modifiers::NONE)]);
    let (Action::Send { id, text, options }, _) = w.rx.try_recv().unwrap() else {
        panic!("Wrong action")
    };
    assert_eq!(id, w.id);
    assert!(text == format!("{body}\nfinal thought"));
    assert!(options.minutes.is_none() && options.after == After::Nothing);
    assert!(w.rx.try_recv().is_err());
}

#[test]
fn narrow_drawer_reopens_sessions_and_preserves_each_draft() {
    let mut w = Window::new();
    w.draw(430., 550., vec![]);
    w.draw(430., 550., vec![Event::Text("pending".into())]);
    assert!(!w.app.drawer);
    let out = w.draw(430., 550., vec![]);
    let point = target(&w, &out, "Sessions").center();
    let pointer = |pos, pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    w.draw(
        430.,
        550.,
        vec![Event::PointerMoved(point), pointer(point, true)],
    );
    w.draw(430., 550., vec![pointer(point, false)]);
    assert!(w.app.drawer);
    let out = w.draw(430., 550., vec![]);
    let other = text_rect(&out, "Keyboard shortcuts").center();
    w.draw(
        430.,
        550.,
        vec![Event::PointerMoved(other), pointer(other, true)],
    );
    w.draw(430., 550., vec![pointer(other, false)]);
    let (
        Action::Edit {
            change: Change::Select(next),
            ..
        },
        _,
    ) = w.rx.try_recv().unwrap()
    else {
        panic!("Missing selection")
    };
    let mut view = example(next);
    view.sessions[1].id = w.id;
    w.tx.send(Snapshot {
        view: Some(view),
        state: SessionState::Ready,
        mode: ExecutionMode::Standard,
        route: None,
        draft: Some("new draft".into()),
        focus: true,
        accepted: false,
        collapse: false,
        compacted: false,
        resumed: false,
        error: None,
        notice: None,
        running: Running::default(),
        countdown: None,
        persistent_available: true,
    })
    .unwrap();
    w.draw(430., 550., vec![]);
    assert_eq!(w.app.drafts[&w.id], "pending");
    assert_eq!(w.app.drafts[&next], "new draft");
    assert!(!w.app.drawer);
}

#[test]
fn oversized_drafts_are_kept_and_never_sent_as_truncated_commands() {
    let mut w = Window::new();
    let view = w.app.view.clone().unwrap();
    w.app.drafts.insert(w.id, "x".repeat(MAX_PROMPT_BYTES + 1));
    w.app.send(&w.ctx, &view);
    assert!(w.rx.try_recv().is_err());
    assert_eq!(w.app.drafts[&w.id].len(), MAX_PROMPT_BYTES + 1);
}

fn click_label(window: &mut Window, width: f32, height: f32, label: &str) {
    let mut out = window.draw(width, height, vec![]);
    for _ in 0..3 {
        out = window.draw(width, height, vec![]);
    }
    let point = target(window, &out, label).center();
    assert!(
        point.x >= 0. && point.x < width && point.y >= 0. && point.y < height,
        "{label} offscreen at {point:?}"
    );
    let press = |pressed| Event::PointerButton {
        pos: point,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    window.draw(width, height, vec![Event::PointerMoved(point), press(true)]);
    window.draw(width, height, vec![press(false)]);
}

#[test]
fn canceled_persistence_changes_are_discarded_and_apply_is_explicit() {
    let mut w = Window::new();
    let id = w.id;
    w.app.drafts.insert(id, "Finish writing the notes".into());
    click_label(&mut w, 410., 420., "Persistent");
    let opts = w.app.options.as_mut().unwrap();
    opts.minutes = Some(321);
    opts.after = After::Shutdown;
    click_label(&mut w, 410., 420., "Cancel");
    assert!(w.app.options.is_none() && !w.app.persistent && w.app.after == After::Nothing);
    click_label(&mut w, 410., 420., "Persistent");
    w.app.options = Some(RunOptions {
        minutes: Some(321),
        after: After::Sleep,
    });
    click_label(&mut w, 410., 420., "Apply");
    assert!(w.app.persistent && w.app.after == After::Sleep && w.app.duration == 321);
    click_label(&mut w, 410., 420., "Start task");
    let (Action::Send { options, .. }, _) = w.rx.try_recv().unwrap() else {
        panic!("Wrong action")
    };
    assert!(options.minutes == Some(321) && options.after == After::Sleep);
    w.tx.send(Snapshot {
        view: None,
        state: SessionState::Running,
        mode: ExecutionMode::Automatic,
        route: None,
        draft: None,
        focus: false,
        accepted: true,
        collapse: false,
        compacted: false,
        resumed: false,
        error: None,
        notice: None,
        running: Running {
            active: true,
            ..Running::default()
        },
        countdown: None,
        persistent_available: true,
    })
    .unwrap();
    w.draw(410., 420., vec![]);
    assert!(w.app.after == After::Nothing && w.app.drafts.get(&id).is_none_or(String::is_empty));
    click_label(&mut w, 410., 420., "Stop");
    assert!(matches!(w.rx.try_recv(), Ok((Action::Stop, _))));
}

#[test]
fn model_and_approval_menus_post_user_choices_without_local_escalation() {
    let mut w = Window::new();
    click_label(&mut w, 855., 620., "Auto model");
    click_label(&mut w, 855., 620., "primary/gemini");
    let (
        Action::Edit {
            id,
            change: Change::Pin(Some(name)),
        },
        _,
    ) = w.rx.try_recv().unwrap()
    else {
        panic!("No model request")
    };
    assert_eq!(name, "primary/gemini");
    assert_eq!(id, w.id);
    assert!(w.app.view.as_ref().unwrap().pinned.is_none());
    click_label(&mut w, 855., 620., "Review risks");
    click_label(&mut w, 855., 620., "Automatic");
    assert!(matches!(
        w.rx.try_recv(),
        Ok((Action::Mode(ExecutionMode::Automatic), _))
    ));
    assert_eq!(w.app.mode, ExecutionMode::Standard);
}

#[test]
fn narrow_window_keeps_actions_visible_with_a_long_prompt_and_model_label() {
    let mut w = Window::new();
    w.app
        .drafts
        .insert(w.id, "Multiple lines of text here.\n".repeat(120));
    w.app.mode = ExecutionMode::StepConfirm;
    w.app.persistent = true;
    w.app.duration = MAX_MINUTES;
    w.app.after = After::Shutdown;
    let view = Arc::get_mut(w.app.view.as_mut().unwrap()).unwrap();
    view.pinned = Some("another-provider/long-long-model-name-for-this-test".into());
    view.warning =
        Some("History changed outside this app. New messages are in memory only.".into());
    for (x, y) in [(410., 420.), (784., 450.), (1050., 760.), (450., 530.)] {
        let out = w.draw(x, y, vec![]);
        let rect = target(&w, &out, "Start task");
        assert!(
            rect.right() <= x && rect.bottom() <= y && rect.top() > 20.,
            "{x} x {y} {rect:?}"
        );
    }
}

#[test]
fn compacting_transfers_one_draft_only_after_ack_and_restores_same_session() {
    let mut w = Window::new();
    let id = w.id;
    let text = "line 1\nline 2 🌿";
    w.app.drafts.insert(id, text.into());
    click_label(&mut w, 900., 660., "Bar");
    assert!(matches!(w.app.display, Display::Folding(_)));
    for _ in 0..6 {
        w.draw(900., 660., vec![]);
        w.app.window_events(&w.ctx);
    }
    let (
        Action::Compact {
            id: from,
            text: transferred,
            edit,
        },
        _,
    ) = w.rx.try_recv().unwrap()
    else {
        panic!("expected compact")
    };
    assert!(edit && from == id && transferred == text);
    assert_eq!(w.app.drafts[&id], text);
    let update = |compacted: bool, draft| Snapshot {
        view: None,
        state: SessionState::Ready,
        mode: ExecutionMode::Standard,
        route: None,
        draft,
        focus: !compacted,
        accepted: false,
        collapse: false,
        compacted,
        resumed: false,
        error: None,
        notice: None,
        running: Running::default(),
        countdown: None,
        persistent_available: true,
    };
    w.tx.send(update(true, None)).unwrap();
    w.app.receive(&w.ctx);
    assert!(!w.app.drafts.contains_key(&id));
    w.tx.send(update(false, Some(format!("{text} edited"))))
        .unwrap();
    w.app.receive(&w.ctx);
    assert_eq!(w.app.view.as_ref().unwrap().current, id);
    assert_eq!(w.app.drafts[&id], format!("{text} edited"));
    assert!(w.rx.try_recv().is_err());
}

#[test]
fn resume_button_does_not_consume_the_draft_or_create_another_chat() {
    let mut w = Window::new();
    w.app.state = SessionState::Paused;
    w.app.drafts.insert(w.id, "Unsent follow-up".into());
    click_label(&mut w, 860., 640., "Resume");
    assert!(matches!(w.rx.try_recv(), Ok((Action::Resume, _))));
    assert!(w.rx.try_recv().is_err() && w.app.lowered);
    assert_eq!(w.app.drafts[&w.id], "Unsent follow-up");
}

#[test]
fn paused_continue_is_a_resume_instead_of_a_new_submission() {
    let mut w = Window::new();
    w.app.state = SessionState::Paused;
    w.draw(860., 640., vec![]);
    w.draw(860., 640., vec![Event::Text("Continue".into())]);
    w.draw(860., 640., vec![key(Modifiers::NONE)]);
    assert!(matches!(w.rx.try_recv(), Ok((Action::Resume, _))));
    assert!(w.rx.try_recv().is_err());
}

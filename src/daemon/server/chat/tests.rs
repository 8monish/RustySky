use super::*;
use crate::{
    config::{EnvFileStore, sessions::SessionBook},
    control::{ControlConfig, ControlRuntime},
    desktop::FakeDesktop,
    models::routing::build_models_for_app,
    overlay::NoopOverlay,
};
use std::sync::Mutex as StdMutex;
use tokio::io::{AsyncBufReadExt, BufReader};

#[test]
fn deadline_and_power_are_never_inferred_from_an_ordinary_answer() {
    let mut p = Passes::default();
    assert!(p.advance(Signal::Complete("looks good".into())).is_err());
    assert!(p.advance(Signal::Working).is_err());
    assert!(p.advance(Signal::Verify).unwrap().is_none());
    assert!(p.verify);
    let ok = p
        .advance(Signal::Complete("verified the requested change".into()))
        .unwrap();
    assert!(ok.is_some());
    let start = Instant::now();
    let mut power = PendingPower::new(After::Shutdown, "id".into(), 1);
    power.acknowledge(Uuid::new_v4(), start);
    assert!(!power.tick(start + Duration::from_secs(120)));
    power.acknowledge(power.countdown.nonce, start);
    assert!(!power.tick(start + Duration::from_secs(29)));
    assert_eq!(power.countdown.remaining, 1);
    assert!(power.tick(start + Duration::from_secs(30)));
}

#[test]
fn persistent_calls_verify_again_after_rate_limit_and_stop_when_stuck() {
    let mut passes = Passes::default();
    passes
        .advance(Signal::Retry(Duration::from_secs(12)))
        .unwrap();
    assert!(passes.cooldown && !passes.verify);
    assert_eq!(passes.prompt("initial question"), "initial question");
    assert!(
        passes
            .advance(Signal::Cooling(Duration::from_secs(45)))
            .unwrap()
            .is_none()
    );
    assert!(passes.verify && passes.cooldown);
    for _ in 0..2 {
        assert!(
            passes
                .advance(Signal::Continue("save the result".into()))
                .unwrap()
                .is_none()
        );
        assert!(!passes.verify);
        assert!(passes.prompt("write report").contains("save the result"));
        passes.advance(Signal::Verify).unwrap();
    }
    assert!(
        passes
            .advance(Signal::Continue("Save  the result".into()))
            .is_err()
    );
    assert!(passes.advance(Signal::Blocked("unclear".into())).is_err());
}

struct Peer {
    url: String,
    received: Arc<StdMutex<Vec<serde_json::Value>>>,
}

impl Peer {
    // A loopback provider for the real Freefall engine. No personal profile,
    // desktop image or provider key leaves the synthetic fixture.
    async fn start(lines: &[&str]) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let received = Arc::new(StdMutex::new(vec![]));
        let requests = received.clone();
        let lines: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
        tokio::spawn(async move {
            for line in lines {
                let mut stream = BufReader::new(listener.accept().await.unwrap().0);
                let mut header = String::new();
                while !header.ends_with("\r\n\r\n") {
                    if stream.read_line(&mut header).await.unwrap() == 0 {
                        return;
                    }
                }
                let n = header
                    .lines()
                    .find_map(|h| h.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                let mut body = vec![0; n];
                stream.read_exact(&mut body).await.unwrap();
                requests
                    .lock()
                    .unwrap()
                    .push(serde_json::from_slice(&body).unwrap());
                if line == "waiting" {
                    sleep(Duration::from_secs(50)).await;
                    return;
                }
                if line == "hold" {
                    tokio::spawn(async move {
                        sleep(Duration::from_secs(30)).await;
                        drop(stream);
                    });
                    continue;
                }
                let (status, mime, body) = match line.as_str() {
                    "429" => ("429 Too Many Requests", "application/json", "{}".to_owned()),
                    "delay" => (
                        "429 Too Many Requests\r\nRetry-After: 9",
                        "application/json",
                        "{}".to_owned(),
                    ),
                    "length" | "partial" => {
                        let prefix = if line == "partial" {
                            let msg = serde_json::json!({"choices":[{"index":0,"delta":{"content":"say \"unfinished"},"finish_reason":null}]});
                            format!("data: {msg}\n\n")
                        } else {
                            String::new()
                        };
                        let end = serde_json::json!({"choices":[{"index":0,"delta":{},"finish_reason":"length"}]});
                        (
                            "200 OK",
                            "text/event-stream",
                            format!("{prefix}data: {end}\n\ndata: [DONE]\n\n"),
                        )
                    }
                    "context" => (
                        "400 Bad Request",
                        "application/json",
                        r#"{"error":{"code":"context_length_exceeded"}}"#.to_owned(),
                    ),
                    _ => {
                        let msg = serde_json::json!({"choices":[{"index":0,"delta":{"content":format!("{line}\n")},"finish_reason":null}]});
                        let end = serde_json::json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]});
                        (
                            "200 OK",
                            "text/event-stream",
                            format!("data: {msg}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
                        )
                    }
                };
                let bytes = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(bytes.as_bytes()).await.unwrap();
            }
        });
        Self { url, received }
    }
}

async fn fixture(
    dir: &std::path::Path,
    primary: &Peer,
    backup: &Peer,
) -> (DaemonServer, SessionBook) {
    let app = AppConfig::from_toml_str(&format!(
        r#"
        version = 1
        [routing]
        brain = "main"
        [providers.main]
        kind = "openai-compat"
        endpoint = "{}"
        model = "first"
        api_key_env = "CARGO_PKG_NAME"
        [providers.backup]
        kind = "openai-compat"
        endpoint = "{}"
        model = "second"
        api_key_env = "CARGO_PKG_NAME"
        [control]
        engine = "freefall"
        freefall_fallbacks = ["backup"]
        execution_mode = "automatic"
    "#,
        primary.url, backup.url
    ))
    .unwrap();
    let models = build_models_for_app(&app, &EnvFileStore::new(dir.join("env"))).unwrap();
    let book = SessionBook::open(dir, &Default::default(), models.brain.chat_models());
    assert_eq!(book.models(), ["main/first", "backup/second"]);
    let overlay = Arc::new(NoopOverlay::new());
    let control = ControlHandle::start_with_runtime(
        ControlConfig {
            execution_mode: ExecutionMode::Automatic,
            ..Default::default()
        },
        Arc::new(FakeDesktop::new()),
        overlay.clone(),
        None,
        models,
        ControlRuntime {
            chats: Some(book.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let daemon = DaemonServer::new(
        control,
        overlay,
        dir.join("app.toml"),
        &app,
        JsonlLedger::new(dir.join("ledger")).unwrap(),
    )
    .unwrap();
    (daemon, book)
}

#[tokio::test]
#[ignore = "requires engine/freefall/setup.py"]
async fn freefall_persistent_rechecks_continues_and_schedules_only_after_evidence() {
    let root = tempfile::tempdir().unwrap();
    let primary = Peer::start(&["429"]).await;
    let backup = Peer::start(&[
        r#"say "The first item is red.""#,
        r#"say "CONTINUE Find the second item.""#,
        r#"say "The second item is blue.""#,
        r#"say "COMPLETE Both requested colors are in the answer.""#,
    ])
    .await;
    let (server, book) = fixture(root.path(), &primary, &backup).await;
    let progress = watch::channel(Running::default()).0;
    let result = tokio::time::timeout(
        Duration::from_secs(40),
        timed_run(
            &server,
            book.active(),
            "What are the two colors?".into(),
            RunOptions {
                minutes: Some(1),
                after: After::Sleep,
            },
            &progress,
            server.0.cancel.child_token(),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(result.summary.contains("Both requested colors"));
    let mut power = result.power.unwrap();
    assert!(!power.tick(Instant::now() + Duration::from_secs(60)));
    assert_eq!(primary.received.lock().unwrap().len(), 1);
    let requests = backup.received.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert!(requests[1].to_string().contains("first item is red"));
    assert!(requests[2].to_string().contains("Find the second item"));
    let view = book.view(10);
    assert_eq!(view.turns.len(), 4);
    assert!(view.turns[1..].iter().all(|t| t.checkpoint));
    assert!(
        view.turns
            .iter()
            .all(|t| t.model.as_deref() == Some("backup/second"))
    );
}

#[tokio::test]
#[ignore = "requires engine/freefall/setup.py"]
async fn freefall_session_switches_restore_replies_and_pin_without_crossing_chats() {
    let root = tempfile::tempdir().unwrap();
    let primary = Peer::start(&["context", r#"say "Other topic""#]).await;
    let backup = Peer::start(&[r#"say "Project Cobalt""#, r#"say "Cobalt again""#]).await;
    let (server, book) = fixture(root.path(), &primary, &backup).await;
    let first = book.active();
    let control = server.control();
    let send = |id, msg: &str| {
        let msg = msg.to_owned();
        let server = server.clone();
        async move {
            let grant = server.acquire_grant(GrantOwner::Tui).await.unwrap();
            server.control().chat_command(grant.id, id, msg, None).await
        }
    };
    assert_eq!(
        send(first, "What project am I in?").await.unwrap(),
        CommandOutcome::Completed
    );
    control
        .change_chat(first, Change::New { temporary: false })
        .await
        .unwrap();
    let second = book.active();
    assert!(send(first, "stale").await.is_err());
    assert_eq!(
        send(second, "New subject?").await.unwrap(),
        CommandOutcome::Completed
    );
    control
        .change_chat(second, Change::Select(first))
        .await
        .unwrap();
    control
        .change_chat(first, Change::Pin(Some("backup/second".into())))
        .await
        .unwrap();
    assert_eq!(
        send(first, "What did you say?").await.unwrap(),
        CommandOutcome::Completed
    );
    let p = primary.received.lock().unwrap();
    assert_eq!(p.len(), 2);
    assert!(!p[1].to_string().contains("Cobalt"));
    let b = backup.received.lock().unwrap();
    assert_eq!(b.len(), 2);
    let prompt = b[1].to_string();
    assert!(prompt.contains("Project Cobalt") && !prompt.contains("Other topic"));
}

fn request(action: Action) -> Request {
    Request {
        action,
        revision: 0,
        limit: 32,
    }
}

#[test]
fn resume_shortcuts_do_not_swallow_other_prompts() {
    use crate::config::sessions::resume_phrase;
    assert!(resume_phrase("  Continue! "));
    assert!(resume_phrase("RESUME TASK."));
    assert!(!resume_phrase("Continue from slide two"));
    assert!(!resume_phrase("Please edit my resume"));
}

#[tokio::test]
async fn only_local_resume_can_wake_the_exact_parked_task() {
    let root = tempfile::tempdir().unwrap();
    let primary = Peer::start(&[]).await;
    let (server, book) = fixture(root.path(), &primary, &primary).await;
    let control = server.control();
    let id = book.active();
    let session = control.status().await.unwrap().session_id;
    for local in [true, false] {
        let grant = server.acquire_grant(GrantOwner::Tui).await.unwrap();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        book.register_resume(grant.id, sender);
        control.pause().await.unwrap();
        drop(grant);
        assert_eq!(control.status().await.unwrap().state, SessionState::Paused);
        if local {
            control.resume_local().await.unwrap();
            let (old, generation) = tokio::time::timeout(Duration::from_secs(2), receiver)
                .await
                .unwrap()
                .unwrap();
            let status = control.status().await.unwrap();
            assert_eq!(session, old);
            assert_eq!(generation, status.generation_id);
        } else {
            control.resume().await.unwrap();
            assert!(
                tokio::time::timeout(Duration::from_secs(2), receiver)
                    .await
                    .unwrap()
                    .is_err()
            );
        }
        assert_eq!(book.active(), id);
        assert_eq!(control.status().await.unwrap().session_id, session);
    }
}

#[tokio::test]
async fn stop_drops_a_parked_task_even_if_the_operator_later_resumes() {
    let root = tempfile::tempdir().unwrap();
    let primary = Peer::start(&[]).await;
    let (server, book) = fixture(root.path(), &primary, &primary).await;
    let control = server.control();
    let id = book.active();
    let grant = server.acquire_grant(GrantOwner::Tui).await.unwrap();
    let (sender, receiver) = tokio::sync::oneshot::channel();
    book.register_resume(grant.id, sender);
    control.pause().await.unwrap();
    drop(grant);
    control.stop().await.unwrap();
    control.resume_local().await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(2), receiver)
            .await
            .unwrap()
            .is_err()
    );
    assert_eq!(book.active(), id);
    assert!(book.view(10).turns.is_empty());
}

#[tokio::test]
#[ignore = "requires engine/freefall/setup.py"]
async fn freefall_bar_resume_recaptures_the_original_question() {
    let root = tempfile::tempdir().unwrap();
    let primary = Peer::start(&["hold", r#"say "It is green.""#]).await;
    let (server, book) = fixture(root.path(), &primary, &primary).await;
    let id = book.active();
    let control = server.control();
    tokio::time::timeout(Duration::from_secs(25), async {
        control
            .command("What color is the top badge?".into())
            .await
            .unwrap();
        while primary.received.lock().unwrap().is_empty() {
            sleep(Duration::from_millis(25)).await;
        }
        control.pause().await.unwrap();
        control.resume_local().await.unwrap();
        while !matches!(
            control.status().await.unwrap().state,
            SessionState::Ready | SessionState::Listening
        ) {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let view = book.view(10);
    assert_eq!(view.current, id);
    assert_eq!(view.sessions.len(), 1);
    assert_eq!(view.turns.last().unwrap().answer, "It is green.");
    let requests = primary.received.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].to_string().contains("top badge"));
}

#[tokio::test]
#[ignore = "requires engine/freefall/setup.py"]
async fn freefall_resume_rechecks_the_original_goal_in_the_same_chat() {
    let root = tempfile::tempdir().unwrap();
    let primary = Peer::start(&["hold", r#"say "COMPLETE The title already reads Cobalt.""#]).await;
    let (server, book) = fixture(root.path(), &primary, &primary).await;
    let id = book.active();
    let session = server.control().status().await.unwrap().session_id;
    let mut driver = Driver::default();
    let frame = driver
        .handle(
            &server,
            request(Action::Send {
                id,
                text: "Set the title to Cobalt.".into(),
                options: RunOptions {
                    minutes: Some(1),
                    after: After::Shutdown,
                },
            }),
        )
        .await
        .unwrap();
    assert!(frame.accepted);
    tokio::time::timeout(Duration::from_secs(12), async {
        while primary.received.lock().unwrap().is_empty() {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    server.control().pause().await.unwrap();
    let paused = driver
        .handle(&server, request(Action::Refresh))
        .await
        .unwrap();
    assert_eq!(paused.state, SessionState::Paused);
    assert!(!paused.running.active);
    let resumed = driver
        .handle(&server, request(Action::Resume))
        .await
        .unwrap();
    assert!(resumed.running.active && resumed.error.is_none());
    assert_eq!(resumed.running.until_ms, frame.running.until_ms);
    let done = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let frame = driver
                .handle(&server, request(Action::Refresh))
                .await
                .unwrap();
            if !frame.running.active {
                break frame;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(done.countdown.is_none());
    assert!(done.notice.unwrap().contains("Cobalt"));
    assert_eq!(book.active(), id);
    assert_eq!(book.view(10).sessions.len(), 1);
    assert_eq!(server.control().status().await.unwrap().session_id, session);
    let requests = primary.received.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let last = requests[1].to_string();
    assert!(last.contains("read-only verification pass") && last.contains("Cobalt"));
}

#[tokio::test]
async fn invalid_time_and_power_options_and_stale_sessions_never_start() {
    let root = tempfile::tempdir().unwrap();
    let primary = Peer::start(&[]).await;
    let (server, book) = fixture(root.path(), &primary, &primary).await;
    let mut driver = Driver::default();
    for (id, minutes, after) in [
        (book.active(), Some(0), After::Nothing),
        (book.active(), Some(MAX_MINUTES + 1), After::Sleep),
        (book.active(), None, After::Shutdown),
        (Uuid::new_v4(), Some(2), After::Sleep),
    ] {
        let frame = driver
            .handle(
                &server,
                request(Action::Send {
                    id,
                    text: "What is open?".into(),
                    options: RunOptions { minutes, after },
                }),
            )
            .await
            .unwrap();
        assert!(frame.error.is_some() && !frame.accepted && !frame.running.active);
        assert!(driver.task.is_none() && driver.power.is_none());
    }
    assert!(primary.received.lock().unwrap().is_empty());
}

#[tokio::test]
async fn old_window_cannot_submit_with_a_later_grant_or_cancel_power_by_acknowledging() {
    let root = tempfile::tempdir().unwrap();
    let primary = Peer::start(&[]).await;
    let (server, book) = fixture(root.path(), &primary, &primary).await;
    let old = server.acquire_grant(GrantOwner::Tui).await.unwrap().id;
    let grant = server.acquire_grant(GrantOwner::Tui).await.unwrap();
    server.control().cancel_chat(old).await.unwrap();
    assert!(
        server
            .control()
            .chat_command(old, book.active(), "stale".into(), None)
            .await
            .is_err()
    );
    let status = server.control().status().await.unwrap();
    assert_eq!(status.grant_owner, Some(GrantOwner::Tui));
    drop(grant);
    let mut driver = Driver {
        power: Some(PendingPower::new(
            After::Sleep,
            status.session_id,
            status.generation_id,
        )),
        ..Default::default()
    };
    let frame = driver
        .handle(&server, request(Action::Acknowledge(Uuid::new_v4())))
        .await
        .unwrap();
    assert!(driver.power.as_ref().unwrap().armed.is_none());
    let id = frame.countdown.unwrap().nonce;
    driver
        .handle(&server, request(Action::Acknowledge(id)))
        .await
        .unwrap();
    assert!(driver.power.as_ref().unwrap().armed.is_some());
    driver
        .handle(&server, request(Action::CancelPower))
        .await
        .unwrap();
    assert!(driver.power.is_none());
}

#[tokio::test]
#[ignore = "requires engine/freefall/setup.py"]
async fn freefall_cut_before_and_after_a_delta_checks_fresh_state_on_backup() {
    for stop in ["length", "partial"] {
        let root = tempfile::tempdir().unwrap();
        let primary = Peer::start(&[stop]).await;
        let backup = Peer::start(&[
            r#"say "It is orange.""#,
            r#"say "COMPLETE The orange item is identified.""#,
        ])
        .await;
        let (server, book) = fixture(root.path(), &primary, &backup).await;
        let progress = watch::channel(Running::default()).0;
        let result = tokio::time::timeout(
            Duration::from_secs(24),
            timed_run(
                &server,
                book.active(),
                "What color is the item?".into(),
                RunOptions {
                    minutes: Some(1),
                    after: After::Nothing,
                },
                &progress,
                server.0.cancel.child_token(),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(result.summary.contains("orange") && result.power.is_none());
        assert_eq!(primary.received.lock().unwrap().len(), 1);
        let b = backup.received.lock().unwrap();
        assert_eq!(b.len(), 2);
        if stop == "partial" {
            assert!(b[0].to_string().contains("cut"));
        }
        let view = book.view(10);
        assert_eq!(view.turns[0].answer, "It is orange.");
        assert_eq!(view.turns.len(), 2);
    }
}

#[tokio::test]
#[ignore = "requires engine/freefall/setup.py"]
async fn freefall_cooldown_retries_the_original_unanswered_prompt() {
    let root = tempfile::tempdir().unwrap();
    let primary = Peer::start(&[
        "delay",
        r#"say "The label is Star.""#,
        r#"say "COMPLETE The label Star was read.""#,
    ])
    .await;
    let backup = Peer::start(&["429"]).await;
    let (server, book) = fixture(root.path(), &primary, &backup).await;
    let progress = watch::channel(Running::default()).0;
    let result = tokio::time::timeout(
        Duration::from_secs(35),
        timed_run(
            &server,
            book.active(),
            "What label is on screen?".into(),
            RunOptions {
                minutes: Some(1),
                after: After::Nothing,
            },
            &progress,
            server.0.cancel.child_token(),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(result.summary.contains("Star"));
    let requests = primary.received.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        !requests[1]
            .to_string()
            .contains("read-only verification pass")
    );
    assert!(
        requests[2]
            .to_string()
            .contains("read-only verification pass")
    );
    assert_eq!(book.view(10).turns.len(), 2);
}

#[tokio::test]
#[ignore = "requires engine/freefall/setup.py"]
async fn freefall_closing_the_window_cancels_in_flight_work_before_releasing_the_grant() {
    let root = tempfile::tempdir().unwrap();
    let primary = Peer::start(&["waiting"]).await;
    let (server, book) = fixture(root.path(), &primary, &primary).await;
    let mut driver = Driver::default();
    let frame = driver
        .handle(
            &server,
            request(Action::Send {
                id: book.active(),
                text: "What is open?".into(),
                options: RunOptions {
                    minutes: Some(20),
                    after: After::Shutdown,
                },
            }),
        )
        .await
        .unwrap();
    assert!(frame.accepted && frame.running.active);
    tokio::time::timeout(Duration::from_secs(10), async {
        while primary.received.lock().unwrap().is_empty() {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(4), driver.cancel())
        .await
        .unwrap();
    assert!(driver.power.is_none() && !driver.progress.borrow().active);
    let status = server.control().status().await.unwrap();
    assert!(status.grant_owner.is_none());
    assert_eq!(status.state, SessionState::Terminated);
}

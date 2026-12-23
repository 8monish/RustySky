//! Whole jobs through the script engine: a stand-in model server, the real
//! session owner and an in-memory desktop.
use std::{
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};

#[path = "control_support.rs"]
pub mod support;

#[cfg(windows)]
#[path = "freefall/windows.rs"]
mod button_fixture;

use image::{Rgba, RgbaImage};
use rustysky::{
    config::{AppConfig, EnvFileStore},
    control::{ControlConfig, ControlHandle, ExecutionMode, PauseCause, SessionState},
    desktop::{Observation, Primitive, Rect},
    models::{BrainEvent, routing::build_models_for_app},
    overlay::OverlayShape,
};
use serde_json::{Value, json};
use support::{Harness, config};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::{Instant, sleep, timeout},
};

#[derive(Clone)]
struct Reply {
    status: &'static str,
    headers: &'static str,
    mime: &'static str,
    /// Parts are sent one after another. A cut reply never reaches its end.
    parts: Vec<String>,
    pause: Duration,
    cut: bool,
}

fn raw(status: &'static str, mime: &'static str, body: &str) -> Reply {
    Reply {
        status,
        headers: "",
        mime,
        parts: vec![body.into()],
        pause: Duration::ZERO,
        cut: false,
    }
}

fn chat(chunks: &[&str]) -> Reply {
    let mut parts: Vec<_> = chunks
        .iter()
        .map(|text| {
            let chunk =
                json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":null}]});
            format!("data: {chunk}\n\n")
        })
        .collect();
    let end = json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]});
    parts.push(format!("data: {end}\n\ndata: [DONE]\n\n"));
    Reply {
        parts,
        ..raw("200 OK", "text/event-stream", "")
    }
}

fn gemini(chunks: &[&str]) -> Reply {
    let mut parts: Vec<_> = chunks
        .iter()
        .map(|text| {
            let chunk =
                json!({"candidates":[{"content":{"role":"model","parts":[{"text":text}]}}]});
            format!("data: {chunk}\r\n\r\n")
        })
        .collect();
    let end = json!({
        "candidates":[{"content":{"role":"model","parts":[{"text":""}]},"finishReason":"STOP"}],
        "usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":3}
    });
    parts.push(format!("data: {end}\r\n\r\n"));
    Reply {
        parts,
        ..raw("200 OK", "text/event-stream", "")
    }
}

/// Answers requests in order and keeps what was asked.
struct Server {
    url: String,
    requests: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Server {
    async fn start(replies: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(vec![]));
        let seen = requests.clone();
        tokio::spawn(async move {
            for reply in replies {
                let mut stream = BufReader::new(listener.accept().await.unwrap().0);
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") {
                    assert_ne!(stream.read_line(&mut head).await.unwrap(), 0);
                }
                let size = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                let mut body = vec![0; size];
                stream.read_exact(&mut body).await.unwrap();
                seen.lock().unwrap().push((
                    head.lines().next().unwrap().to_owned(),
                    serde_json::from_slice(&body).unwrap(),
                ));
                let mut stream = stream.into_inner();
                let size: usize = reply.parts.iter().map(String::len).sum();
                let size = size + usize::from(reply.cut);
                let head = format!(
                    "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {size}\r\n{}Connection: close\r\n\r\n",
                    reply.status, reply.mime, reply.headers
                );
                stream.write_all(head.as_bytes()).await.unwrap();
                for part in reply.parts {
                    // The client may have heard enough already.
                    let _ = stream.write_all(part.as_bytes()).await;
                    let _ = stream.flush().await;
                    sleep(reply.pause).await;
                }
            }
        });
        Self { url, requests }
    }

    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    /// The facts the model was given in one request.
    fn context(&self, index: usize) -> String {
        let requests = self.requests.lock().unwrap();
        let body = &requests[index].1;
        let parts = body["contents"][0]["parts"]
            .as_array()
            .or_else(|| body["messages"].as_array().unwrap().last().unwrap()["content"].as_array());
        parts.unwrap()[0]["text"].as_str().unwrap().to_owned()
    }
}

struct Job {
    desk: Arc<Harness>,
    control: ControlHandle,
}

impl Job {
    async fn start(server: &Server, kind: &str, model: &str, options: &str) -> Self {
        Self::with_mode(server, kind, model, options, ExecutionMode::Standard).await
    }

    async fn with_mode(
        server: &Server,
        kind: &str,
        model: &str,
        options: &str,
        mode: ExecutionMode,
    ) -> Self {
        let app = AppConfig::from_toml_str(&format!(
            r#"
            version = 1
            [routing]
            brain = "peer"
            [providers.peer]
            kind = "{kind}"
            endpoint = "{}"
            model = "{model}"
            api_key_env = "CARGO_PKG_NAME"
            {options}
            "#,
            server.url
        ))
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let models =
            build_models_for_app(&app, &EnvFileStore::new(dir.path().join("env"))).unwrap();
        let desk = Arc::new(Harness::default());
        desk.responsive.store(true, Ordering::Relaxed);
        // A blank screen makes every click ask for confirmation.
        desk.pixel.store(200, Ordering::Relaxed);
        let config = ControlConfig {
            execution_mode: mode,
            memory: app.memory.clone(),
            ..config()
        };
        let control =
            rustysky::control::start_control(config, desk.clone(), desk.clone(), None, models)
                .await
                .unwrap();
        Self { desk, control }
    }

    async fn give(&self, task: &str) {
        self.control.command(task.into()).await.unwrap();
    }

    async fn state(&self) -> SessionState {
        self.control.status().await.unwrap().state
    }

    /// Wait until the job is over, whichever way it ends.
    async fn end(&self) -> SessionState {
        timeout(Duration::from_secs(20), async {
            loop {
                let state = self.state().await;
                if state != SessionState::Running {
                    return state;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the job never ended")
    }

    async fn confirm(&self) {
        assert_eq!(self.end().await, SessionState::Reviewing);
        let status = self.control.status().await.unwrap();
        self.desk.confirm(status.review_id.unwrap());
        while self.state().await == SessionState::Reviewing {
            sleep(Duration::from_millis(5)).await;
        }
    }

    async fn finish(&self) {
        let state = self.end().await;
        let status = self.control.status().await.unwrap();
        assert_eq!(
            state,
            SessionState::Ready,
            "{:?}: {:?}",
            status.pause_cause,
            status.failure
        );
    }

    fn inputs(&self) -> Vec<Primitive> {
        let applied = self.desk.applied.lock().unwrap();
        applied.iter().map(|(_, input)| input.clone()).collect()
    }

    fn typed(&self) -> Vec<String> {
        self.inputs()
            .into_iter()
            .filter_map(|input| match input {
                Primitive::Text(text) => Some(text),
                _ => None,
            })
            .collect()
    }

    fn replies(&self) -> Vec<String> {
        self.desk.replies.lock().unwrap().clone()
    }
}

const OPENAI: &str = "openai-compat";

#[tokio::test]
async fn a_job_runs_line_by_line_over_several_turns_until_it_is_done() {
    let server = Server::start(vec![
        chat(&["click 32 24\ntype \"hel", "lo\"\npress ret", "urn\n"]),
        chat(&["say \"Almost there\"\nscroll 10 10 0 300\n"]),
        chat(&["done \"Wrote hello\""]),
    ])
    .await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.give("write hello").await;
    // Enter can send a message or submit a form, so it asks first.
    job.confirm().await;
    job.finish().await;
    assert_eq!(server.count(), 3);
    let inputs = job.inputs();
    assert!(
        matches!(&inputs[..], [
            Primitive::Click { .. },
            Primitive::Text(text),
            Primitive::Key { chord },
            Primitive::Scroll { delta: -3, .. },
        ] if text == "hello" && chord == &["enter"]),
        "{inputs:?}"
    );
    let first = server.context(0);
    assert!(first.starts_with("Task: write hello\n"), "{first}");
    assert!(first.contains("Screenshot: 64x48 px"), "{first}");
    assert!(first.contains("Confirmed commands: none"), "{first}");
    let second = server.context(1);
    assert!(
        second.contains("click 32 24; type \"hello\"; press return"),
        "{second}"
    );
    // No tools, one system message, one user message with one picture.
    let requests = server.requests.lock().unwrap();
    for (_, body) in requests.iter() {
        assert!(body.get("tools").is_none());
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], "system");
        assert!(
            messages[0]["content"]
                .as_str()
                .unwrap()
                .contains("RustySky")
        );
        assert_eq!(messages[1]["content"].as_array().unwrap().len(), 2);
    }
    drop(requests);
    assert_eq!(job.replies(), ["Almost there", "Wrote hello"]);
    let chat = job.desk.chat.lock().unwrap().clone().unwrap();
    assert_eq!(chat.asked.as_deref(), Some("write hello"));
    assert_eq!(chat.said.as_deref(), Some("Wrote hello"));
    assert_eq!(chat.problem, None);
}

#[tokio::test]
async fn a_line_runs_while_the_rest_of_the_reply_is_still_arriving() {
    let mut slow = chat(&["type \"first\"\n", "type \"second\"\n", "done \"ok\"\n"]);
    slow.pause = Duration::from_millis(600);
    let server = Server::start(vec![slow]).await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    let started = Instant::now();
    job.give("type").await;
    while job.typed().is_empty() {
        sleep(Duration::from_millis(5)).await;
        assert!(started.elapsed() < Duration::from_secs(5));
    }
    assert_eq!(job.typed(), ["first"]);
    job.finish().await;
    assert_eq!(job.typed(), ["first", "second"]);
}

#[tokio::test]
async fn an_overloaded_provider_is_waited_out() {
    let busy = |status| {
        raw(
            status,
            "application/json",
            r#"{"error":{"code":503,"message":"The model is overloaded","status":"UNAVAILABLE"}}"#,
        )
    };
    let server = Server::start(vec![
        busy("503 Service Unavailable"),
        busy("500 Internal Server Error"),
        Reply {
            headers: "Retry-After: 1\r\n",
            ..busy("429 Too Many Requests")
        },
        gemini(&["type \"x\"\ndone \"Typed\"\n"]),
    ])
    .await;
    let job = Job::start(&server, "gemini-http", "gemini-3.5-flash", "").await;
    job.give("type x").await;
    job.finish().await;
    assert_eq!(server.count(), 4);
    assert_eq!(job.typed(), ["x"]);
    assert_eq!(job.replies(), ["Typed"]);
}

#[tokio::test]
async fn a_rejected_key_pauses_with_the_reason_instead_of_retrying() {
    let server = Server::start(vec![raw(
        "403 Forbidden",
        "application/json",
        r#"{"error":{"code":403,"message":"denied","status":"PERMISSION_DENIED"}}"#,
    )])
    .await;
    let job = Job::start(&server, "gemini-http", "gemini-3.5-flash", "").await;
    job.give("type x").await;
    assert_eq!(job.end().await, SessionState::Paused);
    let status = job.control.status().await.unwrap();
    assert_eq!(status.pause_cause, Some(PauseCause::ModelFailed));
    assert!(status.failure.is_some());
    assert_eq!(server.count(), 1);
}

#[tokio::test]
async fn gemini_streams_on_the_grid_and_drops_a_refused_thinking_setting() {
    let server = Server::start(vec![
        raw(
            "400 Bad Request",
            "application/json",
            r#"{"error":{"code":400,"message":"Unknown name thinkingLevel","status":"INVALID_ARGUMENT"}}"#,
        ),
        gemini(&["click 500 ", "500\nty", "pe \"x\"\ndone \"Clicked\"\n"]),
    ])
    .await;
    let job = Job::start(&server, "gemini-http", "gemini-3.5-flash", "").await;
    job.give("click the middle").await;
    job.finish().await;
    let Primitive::Click { point, .. } = &job.inputs()[0] else {
        panic!("expected a click")
    };
    assert!((point.x - 0.5).abs() < 0.02 && (point.y - 0.5).abs() < 0.02);
    assert!(server.context(0).contains("0-1000 grid"));
    assert_eq!(job.typed(), ["x"]);
    let requests = server.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    for (line, body) in requests.iter() {
        assert!(
            line.contains(":streamGenerateContent?alt=sse "),
            "unexpected request {line}"
        );
        assert!(body.get("tools").is_none());
        assert_eq!(body["contents"][0]["parts"].as_array().unwrap().len(), 2);
        assert!(body["systemInstruction"]["parts"][0]["text"].is_string());
    }
    let thinking = |i: usize| &requests[i].1["generationConfig"]["thinkingConfig"];
    assert_eq!(thinking(0), &json!({"thinkingLevel":"minimal"}));
    assert!(thinking(1).is_null());
}

#[tokio::test]
async fn a_broken_stream_keeps_its_complete_lines_and_never_runs_half_a_line() {
    let mut broken = chat(&["type \"kept\"\ntype \"ha"]);
    broken.parts.pop();
    broken.cut = true;
    let server = Server::start(vec![broken, chat(&["done \"ok\"\n"])]).await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.give("type").await;
    job.finish().await;
    assert_eq!(job.typed(), ["kept"]);
    let next = server.context(1);
    assert!(next.contains("cut off"), "{next}");
}

#[tokio::test]
async fn a_gemini_stream_without_its_end_counts_as_cut_off() {
    let mut broken = gemini(&["type \"kept\"\n", "type \"half"]);
    broken.parts.pop();
    let server = Server::start(vec![broken, gemini(&["done \"ok\"\n"])]).await;
    let job = Job::start(&server, "gemini-http", "gemini-3.5-flash", "").await;
    job.give("type").await;
    job.finish().await;
    assert_eq!(job.typed(), ["kept"]);
    assert!(server.context(1).contains("cut off"));
}

#[tokio::test]
async fn a_bad_line_stops_the_rest_and_the_model_hears_why() {
    let server = Server::start(vec![
        chat(&["type \"a\"\nclick 9000 9000\ntype \"never\"\n"]),
        chat(&["scroll 5 5 300 0\ntype \"never\"\n"]),
        chat(&["done \"ok\"\n"]),
    ])
    .await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.give("type a").await;
    job.finish().await;
    assert_eq!(job.typed(), ["a"]);
    assert!(server.context(1).contains("Not run: click 9000 9000"));
    let last = server.context(2);
    assert!(last.contains("only vertical scrolling"), "{last}");
    // Advice covers the last reply only.
    assert!(!last.contains("9000"), "{last}");
}

#[tokio::test]
async fn a_question_is_answered_in_the_bar_without_touching_the_desktop() {
    let server = Server::start(vec![
        chat(&["say \"It is a text editor.\"\ndone \"It is a text editor.\"\n"]),
        chat(&["The window shows a draft."]),
    ])
    .await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.give("what is this").await;
    job.finish().await;
    job.give("and what does it show").await;
    job.finish().await;
    assert_eq!(server.count(), 2);
    assert!(job.inputs().is_empty());
    assert_eq!(
        job.replies(),
        ["It is a text editor.", "The window shows a draft."]
    );
    let follow_up = server.context(1);
    assert!(
        follow_up.contains("what is this") && follow_up.contains("It is a text editor."),
        "{follow_up}"
    );
    let chat = job.desk.chat.lock().unwrap().clone().unwrap();
    assert_eq!(chat.asked.as_deref(), Some("and what does it show"));
    assert_eq!(chat.said.as_deref(), Some("The window shows a draft."));
}

#[tokio::test]
async fn marking_a_target_does_not_require_a_click_or_another_turn() {
    let server = Server::start(vec![
        chat(&["It is at the top left.\nbox 4 4 20 10 \"Save\"\n"]),
        chat(&["click 10 10\ndone \"Clicked Save.\"\n"]),
    ])
    .await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.give("where is Save?").await;
    job.finish().await;
    assert_eq!(server.count(), 1);
    assert!(job.inputs().is_empty());
    assert_eq!(job.replies(), ["It is at the top left."]);
    assert!(
        job.desk
            .scenes
            .lock()
            .unwrap()
            .iter()
            .any(|scene| !scene.shapes.is_empty())
    );
    job.give("click it now").await;
    job.finish().await;
    assert_eq!(server.count(), 2);
    assert!(server.context(1).contains("where is Save?"));
    assert!(matches!(job.inputs()[..], [Primitive::Click { .. }]));
    assert_eq!(job.replies().last().unwrap(), "Clicked Save.");
}

#[tokio::test]
async fn useless_replies_end_the_job_with_a_reason() {
    let server = Server::start(vec![chat(&["click 9000 1\n"]); 4]).await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.give("click").await;
    assert_eq!(job.end().await, SessionState::Paused);
    let failure = job.control.status().await.unwrap().failure.unwrap();
    assert!(failure.contains("no usable command"), "{failure}");
    let chat = job.desk.chat.lock().unwrap().clone().unwrap();
    assert_eq!(chat.asked.as_deref(), Some("click"));
    assert_eq!(chat.problem.as_deref(), Some(failure.as_str()));
    assert_eq!(server.count(), 4);
}

#[tokio::test]
async fn a_long_job_outlives_the_time_limit_of_one_request() {
    let turn = |text: &str| {
        let mut reply = chat(&[text]);
        reply.pause = Duration::from_millis(300);
        reply
    };
    let server = Server::start(vec![
        turn("type \"a\"\nwait 500\n"),
        turn("type \"b\"\nwait 500\n"),
        turn("done \"ok\"\n"),
    ])
    .await;
    let job = Job::start(&server, OPENAI, "vision", "timeout_secs = 1").await;
    let started = Instant::now();
    job.give("type").await;
    job.finish().await;
    assert!(started.elapsed() > Duration::from_secs(1));
    assert_eq!(job.typed(), ["a", "b"]);
}

#[tokio::test]
async fn drawings_share_one_update_and_leave_the_next_line_valid() {
    let server = Server::start(vec![chat(&[
        "box 4 4 20 10 \"Save\"\narrow 1 1 9 9\nclick 32 24\ndone \"Here\"\n",
    ])])
    .await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.give("show me, then click").await;
    job.finish().await;
    assert_eq!(server.count(), 1);
    assert!(matches!(job.inputs()[..], [Primitive::Click { .. }]));
    let scenes = job.desk.scenes.lock().unwrap();
    let shapes = scenes.iter().map(|s| &s.shapes).find(|s| !s.is_empty());
    assert!(matches!(
        shapes.unwrap()[..],
        [
            OverlayShape::Box { .. },
            OverlayShape::Label { .. },
            OverlayShape::Arrow { .. }
        ]
    ));
}

#[tokio::test]
async fn guide_mode_explains_and_draws_but_never_acts() {
    let server = Server::start(vec![
        chat(&["answer \"Use File, then Save.\"\npoint 10 10 \"File\"\n"]),
        chat(&["click 10 10\n"]),
        chat(&["answer \"Click File yourself.\"\n"]),
    ])
    .await;
    let job = Job::with_mode(&server, OPENAI, "vision", "", ExecutionMode::Guide).await;
    job.give("how do I save").await;
    job.finish().await;
    assert_eq!(server.count(), 1);
    job.give("click it for me").await;
    job.finish().await;
    assert_eq!(server.count(), 3);
    assert!(job.inputs().is_empty());
    assert!(server.context(0).starts_with("User asks: how do I save"));
    assert!(server.context(2).contains("Not run: click 10 10"));
}

#[tokio::test]
async fn dry_run_plans_every_line_without_input() {
    let server = Server::start(vec![chat(&["click 32 24\ntype \"x\"\ndone \"Planned\"\n"])]).await;
    let job = Job::with_mode(&server, OPENAI, "vision", "", ExecutionMode::DryRun).await;
    job.give("type x").await;
    job.finish().await;
    assert_eq!(server.count(), 1);
    assert!(job.inputs().is_empty());
}

fn picture(shade: u8) -> Observation {
    Observation {
        observation_id: 0,
        captured_at: Instant::now(),
        bounds: Rect {
            x: 0,
            y: 0,
            width: 200,
            height: 200,
        },
        // Only the right half ever differs between two shades.
        frame: Arc::new(RgbaImage::from_fn(200, 200, |x, _| {
            Rgba([if x < 100 { 9 } else { shade }, 0, 0, 255])
        })),
        monitors: vec![],
        active_window: None,
        pointer: None,
    }
}

#[tokio::test]
async fn a_position_is_used_only_where_the_screen_still_looks_the_same() {
    let server = Server::start(vec![
        chat(&["click 20 20\nclick 40 40\nclick 160 40\ntype \"never\"\n"]),
        chat(&["done \"ok\"\n"]),
    ])
    .await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    // The model sees the dark picture. The first click brightens the right half.
    let mut frames = vec![picture(0)];
    frames.extend((0..12).map(|_| picture(200)));
    job.desk.observations.lock().unwrap().extend(frames);
    job.give("click around").await;
    job.finish().await;
    let clicks: Vec<_> = job
        .inputs()
        .into_iter()
        .map(|input| match input {
            Primitive::Click { point, .. } => (point.x * 200.) as i32,
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(clicks, [20, 40]);
    let next = server.context(1);
    assert!(
        next.contains("Not run: click 160 40 (the screen changed there"),
        "{next}"
    );
}

#[tokio::test]
async fn inspect_sends_an_enlarged_second_picture() {
    let server = Server::start(vec![
        chat(&["inspect 0 0 32 24\n"]),
        chat(&["done \"Read it\"\n"]),
    ])
    .await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.give("read it").await;
    job.finish().await;
    let requests = server.requests.lock().unwrap();
    let content = requests[1].1["messages"][1]["content"].as_array().unwrap();
    assert_eq!(content.len(), 3);
    drop(requests);
    assert!(server.context(1).contains("second picture"));
}

#[tokio::test]
async fn clicks_that_change_the_page_elsewhere_do_not_pause_the_job() {
    let line = |n: u32| format!("click {} 20\n", 10 + n * 8);
    let script: String = (0..6).map(line).collect::<String>() + "done \"ok\"\n";
    let server = Server::start(vec![chat(&[&script])]).await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.give("click six things").await;
    job.finish().await;
    assert_eq!(job.inputs().len(), 6);
}

#[tokio::test]
async fn the_tools_setting_brings_function_calling_back() {
    let server = Server::start(vec![chat(&["Hello"])]).await;
    let app = AppConfig::from_toml_str(&format!(
        "version = 1\n[routing]\nbrain = \"peer\"\n[control]\nengine = \"tools\"\n\
        [providers.peer]\nkind = \"{OPENAI}\"\nendpoint = \"{}\"\nmodel = \"vision\"\n\
        api_key_env = \"CARGO_PKG_NAME\"",
        server.url
    ))
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let models = build_models_for_app(&app, &EnvFileStore::new(dir.path().join("env"))).unwrap();
    assert!(!models.brain.paces_steps());
    let desk = Arc::new(Harness::default());
    let control =
        rustysky::control::start_control(config(), desk.clone(), desk.clone(), None, models)
            .await
            .unwrap();
    let job = Job { desk, control };
    job.give("hi").await;
    job.finish().await;
    assert!(server.requests.lock().unwrap()[0].1["tools"].is_array());
    assert_eq!(job.replies(), ["Hello"]);
}

#[tokio::test(start_paused = true)]
async fn every_step_of_a_paced_brain_gets_a_fresh_time_limit() {
    let desk = Arc::new(Harness::default());
    desk.paced.store(true, Ordering::Relaxed);
    let control = desk.start().await;
    control.command("long job".into()).await.unwrap();
    while desk.brains.lock().unwrap().is_empty() {
        sleep(Duration::from_millis(5)).await;
    }
    // One request may take 30 s here, and a step 90 s.
    for step in 0..5 {
        sleep(Duration::from_secs(60)).await;
        assert_eq!(
            control.status().await.unwrap().state,
            SessionState::Running,
            "step {step}"
        );
        let brains = desk.brains.lock().unwrap();
        let event = BrainEvent::TextDelta(format!("step {step}"));
        brains[0].1.unbounded_send(event).unwrap();
    }
    sleep(Duration::from_secs(120)).await;
    let status = control.status().await.unwrap();
    assert_eq!(status.state, SessionState::Paused);
    assert_eq!(status.pause_cause, Some(PauseCause::ModelFailed));
}

#[tokio::test(start_paused = true)]
async fn a_reply_leaves_the_bar_after_a_reading_pause() {
    let desk = Arc::new(Harness::default());
    let control = desk.start().await;
    control.command("hi".into()).await.unwrap();
    while desk.brains.lock().unwrap().is_empty() {
        sleep(Duration::from_millis(5)).await;
    }
    {
        let brains = desk.brains.lock().unwrap();
        for event in [BrainEvent::TextDelta("Hello".into()), BrainEvent::Finished] {
            brains[0].1.unbounded_send(event).unwrap();
        }
    }
    sleep(Duration::from_secs(1)).await;
    assert_eq!(*desk.replies.lock().unwrap(), ["Hello"]);
    let presented = desk.scenes.lock().unwrap().len();
    sleep(Duration::from_secs(10)).await;
    // One more presentation, without the card.
    assert_eq!(desk.scenes.lock().unwrap().len(), presented + 1);
    assert_eq!(*desk.chat.lock().unwrap(), None);
}

#[tokio::test(start_paused = true)]
async fn the_words_of_a_paused_job_do_not_come_back_after_resume() {
    let desk = Arc::new(Harness::default());
    desk.paced.store(true, Ordering::Relaxed);
    let control = desk.start().await;
    control.command("hi".into()).await.unwrap();
    while desk.brains.lock().unwrap().is_empty() {
        sleep(Duration::from_millis(5)).await;
    }
    desk.brains.lock().unwrap()[0]
        .1
        .unbounded_send(BrainEvent::TextDelta("Working on it".into()))
        .unwrap();
    sleep(Duration::from_secs(1)).await;
    control.pause().await.unwrap();
    assert_eq!(*desk.replies.lock().unwrap(), ["Working on it"]);
    assert_eq!(*desk.chat.lock().unwrap(), None);
    desk.replies.lock().unwrap().clear();
    control.resume().await.unwrap();
    sleep(Duration::from_secs(1)).await;
    assert!(desk.replies.lock().unwrap().is_empty());
}

#[tokio::test]
async fn plain_answers_without_a_screen_preserve_queued_follow_ups() {
    use futures::{StreamExt, TryStreamExt};
    use rustysky::models::{BrainInput, Ctx};
    let server = Server::start(vec![chat(&["I am ", "ready."]), chat(&["Yes."])]).await;
    let app = AppConfig::from_toml_str(&format!(
        "version = 1\n[routing]\nbrain = \"peer\"\n[providers.peer]\nkind = \"{OPENAI}\"\n\
        endpoint = \"{}\"\nmodel = \"chat\"\napi_key_env = \"CARGO_PKG_NAME\"",
        server.url
    ))
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let models = build_models_for_app(&app, &EnvFileStore::new(dir.path().join("env"))).unwrap();
    let ctx = Ctx {
        budget: None,
        execution_mode: Default::default(),
        command_origin: None,
        memory: Default::default(),
        session_id: "text".into(),
        generation_id: 1,
        deadline: Instant::now() + Duration::from_secs(5),
        cancellation_token: Default::default(),
    };
    let input = futures::stream::iter([
        BrainInput::Text("hello".into()),
        BrainInput::Text("Are you sure?".into()),
    ])
    .boxed();
    let events: Vec<_> = models.brain.open(ctx, input).try_collect().await.unwrap();
    let words: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            BrainEvent::TextDelta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(words, ["I am ready.", "Yes."]);
    assert_eq!(events.last(), Some(&BrainEvent::Finished));
    assert_eq!(server.count(), 2);
    let requests = server.requests.lock().unwrap();
    let follow_up = requests[1].1["messages"][1]["content"].to_string();
    assert!(follow_up.contains("Task: Are you sure?"), "{follow_up}");
    let asked = requests[0].1["messages"][1]["content"].to_string();
    assert!(asked.contains("Task: hello"), "{asked}");
}

#[tokio::test]
async fn gemini_retries_an_unavailable_stream_with_the_same_request_in_one_response() {
    let result = json!({
        "candidates": [{
            "content": {"parts": [{"text": "say \"The editor is open.\""}]},
            "finishReason": "STOP"
        }]
    });
    let server = Server::start(vec![
        raw("503 Service Unavailable", "application/json", "{}"),
        raw("200 OK", "application/json", &result.to_string()),
    ])
    .await;
    let job = Job::start(&server, "gemini-http", "gemini-3.5-flash", "").await;
    job.give("What is on screen?").await;
    job.finish().await;
    assert_eq!(job.replies(), ["The editor is open."]);
    assert!(job.inputs().is_empty());
    let requests = server.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0]
            .0
            .contains("gemini-3.5-flash:streamGenerateContent?alt=sse ")
    );
    assert!(requests[1].0.contains("gemini-3.5-flash:generateContent "));
    assert_eq!(requests[0].1, requests[1].1);
}

#[tokio::test]
async fn a_long_retry_after_reports_the_wait_without_resending_the_screen() {
    let server = Server::start(vec![Reply {
        headers: "Retry-After: 20\r\n",
        ..raw(
            "429 Too Many Requests",
            "application/json",
            r#"{"error":{"code":429,"message":"sensitive information"}}"#,
        )
    }])
    .await;
    let job = Job::start(&server, "gemini-http", "gemini-3.5-flash", "").await;
    job.give("What is on screen?").await;
    assert_eq!(job.end().await, SessionState::Paused);
    let failure = job.control.status().await.unwrap().failure.unwrap();
    assert!(
        failure.contains("429") && failure.contains("20 seconds"),
        "{failure}"
    );
    assert!(!failure.contains("sensitive"));
    assert_eq!(server.count(), 1);
    assert!(job.inputs().is_empty());
}

#[tokio::test]
async fn repeated_provider_outages_stop_after_three_retries_and_report_the_cause() {
    let server = Server::start(vec![
        raw("503 Service Unavailable", "application/json", "{}");
        5
    ])
    .await;
    let job = Job::start(&server, "gemini-http", "gemini-3.5-flash", "").await;
    job.give("What is on screen?").await;
    assert_eq!(job.end().await, SessionState::Paused);
    let failure = job.control.status().await.unwrap().failure.unwrap();
    assert!(
        failure.contains("HTTP 503") && failure.contains("Settings"),
        "{failure}"
    );
    assert_eq!(server.count(), 4);
    assert!(job.inputs().is_empty());
}

#[tokio::test]
async fn editing_a_running_job_supplies_context_only_to_the_replacement() {
    use rustysky::overlay::OverlayEvent;

    let server = Server::start(vec![
        chat(&["wait 5000\ntype \"obsolete\"\n"]),
        chat(&["say \"Blue would work.\"\n"]),
        chat(&["say \"Yes.\"\n"]),
    ])
    .await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.give("Draft a red heading.\nUse uppercase.").await;
    timeout(Duration::from_secs(5), async {
        while server.count() == 0 {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    job.control.begin_edit().await.unwrap();
    job.desk.hud.push(OverlayEvent::SubmitCommand(
        "What about blue instead?".into(),
    ));
    timeout(Duration::from_secs(5), async {
        while job.state().await == SessionState::Editing {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    job.finish().await;
    let replacement = server.context(1);
    assert!(
        replacement.starts_with("Task: What about blue instead?\n"),
        "{replacement}"
    );
    assert!(
        replacement
            .lines()
            .any(|line| line.starts_with("Earlier in this session:")
                && line.contains("history only")
                && line.contains("Draft a red heading. Use uppercase.")),
        "{replacement}"
    );
    assert!(!replacement.contains("obsolete"));
    job.give("Is that legible?").await;
    job.finish().await;
    let later = server.context(2);
    assert!(later.contains("What about blue instead?"), "{later}");
    assert!(!later.contains("red heading"), "{later}");
    assert!(job.inputs().is_empty());
}

/// Optional live probe. Only synthetic pixels and these questions leave the
/// process. No controller is installed, so proposed input cannot be dispatched.
#[tokio::test]
#[ignore = "uses the configured Gemini API credential and quota"]
async fn live_gemini_answers_then_targets_the_same_button() {
    use futures::{StreamExt, TryStreamExt};
    use rustysky::control::{Action, Update};
    use rustysky::models::{BrainInput, Ctx, Target};
    let root = rustysky::config::default_config_dir().unwrap();
    let app = AppConfig::from_toml_str(
        r#"
        version = 1
        [control]
        engine = "freefall"
        freefall_fallbacks = [
            {provider="gemini", model="gemini-3.5-flash-lite"},
            {provider="gemini", model="gemini-3.1-flash-lite"},
        ]
        [routing]
        brain = "gemini"
        [providers.gemini]
        kind = "gemini-http"
        model = "gemini-3.5-flash"
        timeout_secs = 25
    "#,
    )
    .unwrap();
    let models = build_models_for_app(&app, &EnvFileStore::new(root.join("env"))).unwrap();
    let mut screen = picture(0);
    screen.observation_id = 1;
    screen.frame = Arc::new(RgbaImage::from_fn(200, 200, |x, y| {
        if (115..185).contains(&x) && (25..75).contains(&y) {
            Rgba([23, 95, 239, 255])
        } else if (15..85).contains(&x) && (125..175).contains(&y) {
            Rgba([233, 20, 32, 255])
        } else {
            Rgba([249, 249, 249, 255])
        }
    }));
    let ctx = Ctx {
        budget: None,
        execution_mode: Default::default(),
        command_origin: None,
        memory: Default::default(),
        session_id: "synthetic".into(),
        generation_id: 1,
        deadline: Instant::now() + Duration::from_secs(95),
        cancellation_token: Default::default(),
    };
    let frame = BrainInput::Observation {
        observation: screen,
        scene_revision: 0,
    };
    let input = futures::stream::iter([
        BrainInput::Text(
            "What color is the button at the upper right? Reply with just its color, no drawings."
                .into(),
        ),
        frame.clone(),
        BrainInput::Text("Click that button now.".into()),
        frame,
    ])
    .chain(futures::stream::pending())
    .boxed();
    let mut stream = models.brain.open(ctx, input);
    let mut finished = false;
    let mut answer = String::new();
    while let Some(event) = stream.try_next().await.unwrap() {
        match event {
            BrainEvent::Progress(status) => eprintln!("{status}"),
            BrainEvent::TextDelta(text) if !finished => answer.push_str(&text),
            BrainEvent::Finished if !finished => {
                assert!(answer.to_ascii_lowercase().contains("blue"), "{answer}");
                eprintln!("Correct color.");
                finished = true;
            }
            BrainEvent::Update {
                update:
                    Update::Ready(Action::Click {
                        target: Target::Point(at),
                        ..
                    }),
                ..
            } if finished => {
                eprintln!("Proposed click at {at:?}");
                assert!((0.575..0.925).contains(&at.x) && (0.125..0.375).contains(&at.y));
                return;
            }
            BrainEvent::Update { .. } | BrainEvent::Finished => panic!("unexpected model response"),
            _ => {}
        }
    }
    panic!("no click proposed");
}

const FREEFALL: &str = "[control]\nengine = \"freefall\"";

#[tokio::test]
#[ignore = "requires engine/freefall/setup.py"]
async fn freefall_refreshes_profile_notes_and_selects_skills_after_failover() {
    const CHILD: &str = "RUSTYSKY_SKILL_TEST_HOME";
    let Some(home) = std::env::var_os(CHILD) else {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            std::process::Command::new(std::env::current_exe().unwrap())
                .env("HOME", dir.path())
                .env("USERPROFILE", dir.path())
                .env(CHILD, dir.path())
                .args([
                    "--exact",
                    "freefall_refreshes_profile_notes_and_selects_skills_after_failover",
                    "--ignored"
                ])
                .status()
                .unwrap()
                .success()
        );
        return;
    };
    assert_eq!(std::env::home_dir().unwrap().as_os_str(), home);
    let store = rustysky::config::MemoryStore::new(
        rustysky::config::default_config_dir().unwrap(),
        &Default::default(),
    )
    .unwrap();
    let saved = store
        .replace(store.load().unwrap().revision, "Project color is violet.")
        .unwrap();
    let primary = Server::start(vec![raw("429 Too Many Requests", "application/json", "{}")]).await;
    let fallback = Server::start(vec![
        chat(&["say \"Above the text.\"\n"]),
        chat(&["say \"Service busy.\"\n"]),
    ])
    .await;
    let options = format!(
        r#"
        [providers.backup]
        kind = "openai-compat"
        endpoint = "{}"
        model = "vision"
        api_key_env = "CARGO_PKG_VERSION"
        [memory]
        enabled = true
        [control]
        engine = "freefall"
        freefall_fallbacks = ["backup"]
    "#,
        fallback.url
    );
    let job = Job::start(&primary, OPENAI, "vision", &options).await;
    job.give("Where is the Save button?").await;
    job.finish().await;
    store
        .replace(saved.revision, "Project color is teal.")
        .unwrap();
    job.control.reload_memory().await.unwrap();
    job.give("Why is this failing?").await;
    job.finish().await;
    assert_eq!(primary.count(), 1);
    assert_eq!(fallback.count(), 2);
    assert!(job.inputs().is_empty());
    let requests = fallback.requests.lock().unwrap();
    for (index, skill, note, absent) in [
        (0, "Locate a control", "violet", "teal"),
        (1, "Diagnose a visible error", "teal", "violet"),
    ] {
        let messages = &requests[index].1["messages"];
        let system = messages[0]["content"].as_str().unwrap();
        let reference = messages[1]["content"].as_str().unwrap();
        assert!(system.contains(skill));
        assert!(!system.contains("Project color"));
        assert!(reference.contains("non-authoritative") && reference.contains(note));
        assert!(!reference.contains(absent));
    }
}

#[tokio::test]
#[ignore = "requires engine/freefall/setup.py"]
async fn freefall_switches_models_and_providers_without_replaying() {
    let limited = raw(
        "429 Too Many Requests",
        "application/json",
        r#"{"error":{
        "code":429,"message":"secret provider message","details":[
        {"violations":[{"quotaId":"GenerateRequestsPerDayPerProjectPerModel-FreeTier"}]},
        {"retryDelay":"12519.2s"}]}}"#,
    );
    let primary = Server::start(vec![limited.clone(), limited.clone()]).await;
    let other = Server::start(vec![
        chat(&["say \"The blue button.\"\n"]),
        chat(&["click 500 500\ndone \"Selected.\"\n"]),
    ])
    .await;
    let options = format!(
        r#"
        [providers.backup]
        kind = "openai-compat"
        endpoint = "{}"
        model = "vision"
        api_key_env = "CARGO_PKG_VERSION"
        [control]
        engine = "freefall"
        freefall_fallbacks = [
            {{provider="peer", model="gemini-3.5-flash"}},
            {{provider="peer", model="gemini-3.5-flash-lite"}},
            "backup"
        ]"#,
        other.url
    );
    let job = Job::start(&primary, "gemini-http", "gemini-3.5-flash", &options).await;
    job.give("What color is the button?").await;
    job.finish().await;
    assert_eq!(job.replies(), ["The blue button."]);
    assert!(job.inputs().is_empty());
    job.give("Click it now.").await;
    job.finish().await;
    assert_eq!(job.replies(), ["The blue button.", "Selected."]);
    assert!(matches!(job.inputs()[..], [Primitive::Click { .. }]));
    assert_eq!(primary.count(), 2);
    assert_eq!(other.count(), 2);
    assert!(other.context(1).contains("blue button"));
    {
        let requests = primary.requests.lock().unwrap();
        assert!(requests[0].0.contains("/gemini-3.5-flash:"));
        assert!(requests[1].0.contains("/gemini-3.5-flash-lite:"));
        assert_eq!(requests[0].1["contents"], requests[1].1["contents"]);
        let backup = other.requests.lock().unwrap();
        assert!(backup[0].0.contains("/chat/completions"));
        assert!(backup[0].1["messages"][1]["content"][1]["image_url"]["url"].is_string());
    }
    let exhausted = Server::start(vec![limited.clone(), limited]).await;
    let job = Job::start(
        &exhausted,
        "gemini-http",
        "gemini-3.5-flash",
        &format!(
            "{FREEFALL}\nfreefall_fallbacks = [{{provider='peer', model='gemini-3.1-flash-lite'}}]"
        ),
    )
    .await;
    job.give("Which button is red?").await;
    assert_eq!(job.end().await, SessionState::Paused);
    let failure = job.control.status().await.unwrap().failure.unwrap();
    assert!(
        failure.contains("429") && failure.contains("Daily quota") && failure.contains("12520"),
        "{failure}"
    );
    assert!(!failure.contains("secret provider message"));
    assert_eq!(exhausted.count(), 2);
    assert!(job.inputs().is_empty());
}

#[tokio::test]
#[ignore = "requires engine/freefall/setup.py"]
async fn freefall_handles_credit_and_project_limits_but_stops_on_permission_errors() {
    let primary = Server::start(vec![raw(
        "403 Forbidden", "application/json",
        r#"{"error":{"code":403,"message":"The Gemini API free tier is not available for this project."}}"#,
    )]).await;
    let secondary = Server::start(vec![
        raw(
            "402 Payment Required",
            "application/json",
            r#"{"error":{"code":402}}"#,
        ),
        raw("503 Service Unavailable", "application/json", "{}"),
        chat(&["say \"Ready.\"\n"]),
    ])
    .await;
    let options = format!(
        r#"
        [providers.backup]
        kind = "openai-compat"
        endpoint = "{}"
        model = "paid"
        api_key_env = "CARGO_PKG_VERSION"
        [control]
        engine = "freefall"
        freefall_fallbacks = [
            {{provider="peer", model="sibling"}},
            "backup",
            {{provider="backup", model="busy"}},
            {{provider="backup", model="free"}}
        ]"#,
        secondary.url
    );
    let job = Job::start(&primary, "gemini-http", "gemini-3.5-flash", &options).await;
    job.give("Are you there?").await;
    job.finish().await;
    assert_eq!(job.replies(), ["Ready."]);
    assert_eq!(primary.count(), 1);
    assert_eq!(secondary.count(), 3);
    assert_eq!(secondary.requests.lock().unwrap()[2].1["model"], "free");
    job.control.stop().await.unwrap();

    for status in ["401 Unauthorized", "403 Forbidden"] {
        let refused = Server::start(vec![raw(
            status,
            "application/json",
            r#"{"error":{"message":"refused"}}"#,
        )])
        .await;
        let job = Job::start(&refused, "gemini-http", "gemini-3.5-flash", &options).await;
        job.give("What is visible?").await;
        assert_eq!(job.end().await, SessionState::Paused);
        assert!(
            job.control
                .status()
                .await
                .unwrap()
                .failure
                .unwrap()
                .contains(&status[..3])
        );
        assert_eq!(refused.count(), 1);
        assert!(job.inputs().is_empty());
        job.control.stop().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires engine/freefall/setup.py"]
async fn freefall_switches_before_the_first_delta_but_never_replays_a_click() {
    let limit = raw(
        "200 OK",
        "text/event-stream",
        "data: {\"error\":{\"code\":429,\"type\":\"rate_limit_exceeded\"}}\n\n",
    );
    let mut cut = chat(&["click 32 24\n"]);
    cut.parts.pop();
    cut.parts.extend(limit.parts.clone());
    let primary = Server::start(vec![cut, chat(&["done \"Clicked once.\"\n"])]).await;
    let backup = Server::start(vec![chat(&["say \"Backup answered.\"\n"])]).await;
    let options = format!(
        r#"
        [providers.backup]
        kind = "openai-compat"
        endpoint = "{}"
        model = "backup"
        api_key_env = "CARGO_PKG_VERSION"
        [control]
        engine = "freefall"
        freefall_fallbacks = ["backup"]
        "#,
        backup.url
    );
    let job = Job::start(&primary, OPENAI, "vision", &options).await;
    job.give("Click the center once.").await;
    job.end().await;
    assert!(matches!(job.inputs()[..], [Primitive::Click { .. }]));
    assert_eq!(backup.count(), 0);
    job.control.stop().await.unwrap();

    let unavailable = Server::start(vec![limit]).await;
    let job = Job::start(&unavailable, OPENAI, "vision", &options).await;
    job.give("Who is answering?").await;
    job.finish().await;
    assert_eq!(unavailable.count(), 1);
    assert_eq!(backup.count(), 1);
    assert_eq!(job.replies(), ["Backup answered."]);
}

#[tokio::test]
#[ignore = "requires engine/freefall/setup.py"]
async fn freefall_returns_to_the_primary_after_retry_after_expires() {
    let primary = Server::start(vec![
        Reply {
            headers: "Retry-After: 1\r\n",
            ..raw("429 Too Many Requests", "application/json", "{}")
        },
        chat(&["say \"Primary is back.\"\n"]),
    ])
    .await;
    let backup = Server::start(vec![chat(&["say \"The button is blue.\"\n"])]).await;
    let options = format!(
        r#"
        [providers.second]
        kind = "openai-compat"
        model = "vision"
        endpoint = "{}"
        api_key_env = "CARGO_PKG_VERSION"
        [control]
        engine = "freefall"
        freefall_fallbacks = ["second"]
        "#,
        backup.url
    );
    let job = Job::start(&primary, OPENAI, "vision", &options).await;
    job.give("What color is the button?").await;
    job.finish().await;
    assert_eq!(job.replies(), ["The button is blue."]);
    sleep(Duration::from_millis(1100)).await;
    job.give("What did you say?").await;
    job.finish().await;
    assert_eq!(job.replies(), ["The button is blue.", "Primary is back."]);
    assert_eq!(backup.count(), 1);
    assert_eq!(primary.count(), 2);
    assert!(primary.context(1).contains("button is blue"));
    assert!(job.inputs().is_empty());
}

#[tokio::test]
#[ignore = "requires engine/freefall/setup.py"]
async fn freefall_waits_once_if_the_only_model_has_a_short_cooldown() {
    let server = Server::start(vec![
        raw(
            "429 Too Many Requests",
            "application/json",
            r#"[{"error":{"code":429,"details":[{"retryDelay":"0.4s"}]}}]"#,
        ),
        gemini(&["say \"Ready again.\"\n"]),
    ])
    .await;
    let job = Job::start(&server, "gemini-http", "gemini-3.5-flash", FREEFALL).await;
    let started = Instant::now();
    job.give("What is the status?").await;
    job.finish().await;
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert_eq!(server.count(), 2);
    assert_eq!(job.replies(), ["Ready again."]);
}

#[tokio::test]
#[ignore = "requires engine/freefall/setup.py"]
async fn freefall_automatic_redirects_a_handoff_and_clicks_once() {
    let server = Server::start(vec![
        gemini(&["say \"Shall I click it?\"\n"]),
        gemini(&["click 500 500\ndone \"Clicked Save.\"\n"]),
    ])
    .await;
    let job = Job::with_mode(
        &server,
        "gemini-http",
        "gemini-3.5-flash",
        FREEFALL,
        ExecutionMode::Automatic,
    )
    .await;
    job.give("Click the Save button.").await;
    job.finish().await;
    assert_eq!(job.replies(), ["Clicked Save."]);
    assert!(matches!(job.inputs()[..], [Primitive::Click { .. }]));
    assert_eq!(server.count(), 2);
    for (_, body) in server.requests.lock().unwrap().iter() {
        let prompt = body["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .unwrap();
        assert!(prompt.contains("Automatic desktop work"));
        assert!(prompt.contains("Resolve a follow-up"));
    }
}

/// The actual upstream planner owns an exclusive acting lock for a live job.
/// Keep these scenarios sequential. Only the model and desktop are simulated.
#[tokio::test]
#[ignore = "requires engine/freefall/setup.py"]
async fn freefall_plans_replies_drawings_and_confirmed_actions() {
    let server = Server::start(vec![
        gemini(&["box 250 250 200 100 \"Save\"\nsay \"Use Save.\"\n"]),
        gemini(&["click 50", "0 500\n", "done \"Clicked Save.\"\n"]),
    ])
    .await;
    let job = Job::start(&server, "gemini-http", "gemini-3.5-flash", FREEFALL).await;
    job.give("Where is Save?").await;
    job.finish().await;
    assert_eq!(job.replies(), ["Use Save."]);
    assert!(job.inputs().is_empty());
    assert!(
        job.desk
            .scenes
            .lock()
            .unwrap()
            .iter()
            .any(|s| !s.shapes.is_empty())
    );
    job.give("Click it now.").await;
    job.finish().await;
    assert_eq!(job.replies(), ["Use Save.", "Clicked Save."]);
    assert!(matches!(&job.inputs()[..], [Primitive::Click{point,..}]
        if (point.x-0.5).abs()<0.02 && (point.y-0.5).abs()<0.02));
    assert_eq!(server.count(), 2);
    assert!(server.context(1).contains("Save"), "{}", server.context(1));
    for (_, body) in server.requests.lock().unwrap().iter() {
        let system = body["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .unwrap();
        assert!(system.starts_with("You are RustySky"));
        assert!(!system.contains("Freefall"));
        assert_eq!(body["contents"][0]["parts"].as_array().unwrap().len(), 2);
    }

    let server = Server::start(vec![chat(&["type \"hello\"\ndone \"Typed.\"\n"])]).await;
    let job = Job::with_mode(
        &server,
        OPENAI,
        "vision",
        FREEFALL,
        ExecutionMode::StepConfirm,
    )
    .await;
    job.give("Type hello").await;
    assert_eq!(job.end().await, SessionState::Reviewing);
    assert!(job.inputs().is_empty());
    job.confirm().await;
    job.finish().await;
    assert_eq!(job.typed(), ["hello"]);
    assert_eq!(job.replies(), ["Typed."]);

    // A rejection must cancel the rest of the stream and release Freefall's
    // acting lock so that a new job can run in the same session.
    let server = Server::start(vec![
        chat(&["press ctrl+w\ntype \"wrong window\"\ndone \"Closed.\"\n"]),
        chat(&["type \"new job\"\ndone \"New job.\"\n"]),
    ])
    .await;
    let job = Job::start(&server, OPENAI, "vision", FREEFALL).await;
    job.give("Close the window containing the report.").await;
    assert_eq!(job.end().await, SessionState::Reviewing);
    let id = job.control.status().await.unwrap().review_id.unwrap();
    job.control.cancel_review(id).await.unwrap();
    assert_eq!(job.state().await, SessionState::Paused);
    job.control.resume().await.unwrap();
    assert!(job.inputs().is_empty());
    job.give("Type new job").await;
    // The fake desktop has no evidence of which field holds focus.
    job.confirm().await;
    job.finish().await;
    assert_eq!(job.typed(), ["new job"]);
    assert_eq!(server.count(), 2);

    let server = Server::start(vec![
        chat(&["click 22 10\n"]),
        chat(&["say \"Click the button near the top.\"\n"]),
    ])
    .await;
    let job = Job::with_mode(&server, OPENAI, "vision", FREEFALL, ExecutionMode::Guide).await;
    job.give("Click the button for me").await;
    job.finish().await;
    assert!(job.inputs().is_empty());
    assert_eq!(job.replies(), ["Click the button near the top."]);

    let server = Server::start(vec![chat(&["click 32 24\ntype \"x\"\ndone \"Planned\"\n"])]).await;
    let job = Job::with_mode(&server, OPENAI, "vision", FREEFALL, ExecutionMode::DryRun).await;
    job.give("Type x").await;
    job.finish().await;
    assert!(job.inputs().is_empty());
    assert_eq!(server.count(), 1);
}

#[tokio::test]
async fn annotation_and_prose_do_not_complete_a_click_request() {
    let server = Server::start(vec![
        chat(&["I will do that."]),
        chat(&["box 4 4 20 10 \"Save\"\ndone \"Clicked it.\"\n"]),
        chat(&["click 10 10\ndone \"Selected Save.\"\n"]),
    ])
    .await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.give("Could you click Save?").await;
    job.finish().await;
    assert_eq!(server.count(), 3);
    assert!(server.context(2).contains("No desktop action ran"));
    assert!(matches!(job.inputs()[..], [Primitive::Click { .. }]));
    assert_eq!(job.replies(), ["Selected Save."]);
}

#[tokio::test]
async fn clarification_waits_for_the_user_without_more_requests() {
    let server = Server::start(vec![chat(&["say \"Which file should I open?\"\n"])]).await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.give("Open the file").await;
    job.finish().await;
    assert_eq!(server.count(), 1);
    assert!(job.inputs().is_empty());
    assert_eq!(job.replies(), ["Which file should I open?"]);
}

#[tokio::test]
async fn a_request_for_directions_rejects_an_unrequested_click() {
    let server = Server::start(vec![
        chat(&["click 10 10\ntype \"never\"\n"]),
        chat(&["say \"At the top left.\"\nbox 4 4 20 10 \"Save\"\n"]),
    ])
    .await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.give("Where is Save?").await;
    job.finish().await;
    assert!(job.inputs().is_empty());
    assert!(server.context(1).contains("without operating the app"));
    assert_eq!(job.replies(), ["At the top left."]);
}

#[tokio::test]
async fn an_unchanged_click_needs_a_second_look_before_claiming_success() {
    let server = Server::start(vec![
        chat(&["click 12 12\ndone \"Opened the panel.\"\n"]),
        chat(&["say \"The panel did not open. Is this the right window?\"\n"]),
    ])
    .await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.desk.responsive.store(false, Ordering::Relaxed);
    job.give("click to open the panel").await;
    job.finish().await;
    assert!(
        server
            .context(1)
            .contains("no visible effect after settling")
    );
    assert_eq!(job.inputs().len(), 1);
    assert_eq!(
        job.replies(),
        ["The panel did not open. Is this the right window?"]
    );
}

#[tokio::test]
async fn repeated_text_is_not_appended_twice_across_turns() {
    let server = Server::start(vec![
        chat(&["type \"draft\"\n"]),
        chat(&["type \"draft\"\ndone \"Duplicated\"\n"]),
        chat(&["done \"The draft is there.\"\n"]),
    ])
    .await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.give("type draft").await;
    job.finish().await;
    assert!(server.context(2).contains("already typed"));
    assert_eq!(job.typed(), ["draft"]);
    assert_eq!(job.replies(), ["The draft is there."]);
}

#[tokio::test]
async fn provider_progress_is_temporary_and_not_part_of_the_answer() {
    let server = Server::start(vec![
        raw("503 Service Unavailable", "application/json", "{}"),
        chat(&["say \"Hello!\"\n"]),
    ])
    .await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.give("hi").await;
    timeout(Duration::from_secs(4), async {
        loop {
            let chat = job.desk.chat.lock().unwrap().clone();
            if chat.is_some_and(|c| {
                c.progress
                    .as_deref()
                    .is_some_and(|s| s.contains("Retrying"))
            }) {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    job.finish().await;
    assert_eq!(job.replies(), ["Hello!"]);
    assert!(
        job.desk
            .chat
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .progress
            .is_none()
    );
}

#[tokio::test]
async fn third_identical_click_on_an_unchanged_screen_is_not_posted() {
    let server = Server::start(vec![
        chat(&["click 16 16\n"]),
        chat(&["click 16 16\n"]),
        chat(&["click 16 16\ndone \"Finished\"\n"]),
        chat(&["say \"The app is not responding. What should I try next?\"\n"]),
    ])
    .await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.desk.responsive.store(false, Ordering::Relaxed);
    job.give("click the menu").await;
    job.finish().await;
    assert_eq!(job.inputs().len(), 2);
    assert!(
        server
            .context(3)
            .contains("twice left the screen unchanged")
    );
    assert_eq!(
        job.replies(),
        ["The app is not responding. What should I try next?"]
    );
}

#[tokio::test]
async fn local_shortcut_reports_the_result_without_a_model_request() {
    let server = Server::start(vec![]).await;
    let job = Job::start(&server, OPENAI, "vision", "").await;
    job.give("scroll down half a page").await;
    job.finish().await;
    assert_eq!(server.count(), 0);
    assert!(matches!(
        job.inputs()[..],
        [Primitive::Scroll { delta: -4, .. }]
    ));
    let chat = job.desk.chat.lock().unwrap().clone().unwrap();
    assert_eq!(chat.asked.as_deref(), Some("scroll down half a page"));
    assert!(chat.said.is_some());
}

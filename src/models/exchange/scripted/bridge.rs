//! A single upstream Freefall Brain.run per desktop request. Only this host
//! can call the configured model, publish HUD events or submit desktop input.
use super::*;
use futures::future::BoxFuture;
use serde::Deserialize;
use serde_json::json;
use std::{env, path::Path, process::Stdio};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
};

const IDLE: Duration = Duration::from_secs(20);
const MAX_PACKET: usize = 32 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Message {
    Plan {
        system: String,
        context: String,
        extra: Vec<String>,
    },
    Action {
        line: String,
        review: bool,
    },
    Say {
        text: String,
    },
    Finish {
        status: String,
        summary: String,
        error: String,
    },
}

fn missing() -> ModelError {
    ModelError::Config(
        "Freefall is unavailable. Run engine/freefall/setup.py beside RustySky.".into(),
    )
}

fn disconnected() -> ModelError {
    ModelError::Protocol("Lost contact with the local Freefall planner.".into())
}

fn spawn() -> Result<Child, ModelError> {
    let exe = env::current_exe().map_err(|_| missing())?;
    let mut dir = exe.parent().ok_or_else(missing)?.join("engine/freefall");
    // Never search the working directory or PATH for an executable. Developer
    // builds can use the environment installed in their own source tree.
    let source = Path::new(env!("CARGO_MANIFEST_DIR"));
    if !dir.exists() && exe.starts_with(source.join("target")) {
        dir = source.join("engine/freefall");
    }
    let python = dir.join(if cfg!(windows) {
        ".venv/Scripts/python.exe"
    } else {
        ".venv/bin/python"
    });
    let bridge = dir.join("bridge.py");
    if !bridge.is_file() || !dir.join("upstream.zip").is_file() {
        return Err(missing());
    }
    let mut command = Command::new(python);
    command.env_clear();
    for key in ["SystemRoot", "USERPROFILE", "HOME", "TMP", "TEMP", "TMPDIR"] {
        if let Some(v) = env::var_os(key) {
            command.env(key, v);
        }
    }
    #[cfg(windows)]
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    command
        .args(["-I", "-u"])
        .arg(bridge)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| missing())
}

async fn send(pipe: &mut ChildStdin, message: Value) -> Result<(), ModelError> {
    let mut bytes = serde_json::to_vec(&message).map_err(|_| disconnected())?;
    bytes.push(b'\n');
    if bytes.len() > MAX_PACKET {
        return Err(ModelError::Protocol(
            "Freefall packet exceeds 32 MiB".into(),
        ));
    }
    timeout(IDLE, pipe.write_all(&bytes))
        .await
        .map_err(|_| disconnected())?
        .map_err(|_| disconnected())
}

/// Keep one JPEG shared by the bridge and the provider. The planner emits
/// only additional zoom crops and coordinates in this image's pixel space.
struct Picture {
    screen: Screen,
    cursor: Option<(u32, u32)>,
    jpeg: String,
    seq: u64,
    changed: bool,
}

impl Picture {
    fn packet(&self) -> Value {
        json!({"seq":self.seq,"width":self.screen.size.0,"height":self.screen.size.1,
               "cursor":self.cursor,"jpeg":self.jpeg,"changed":self.changed})
    }
}

fn decode(line: &str, screen: Screen, mode: ExecutionMode) -> Result<Step, String> {
    if line.contains(['\r', '\n']) {
        return Err("Expected one command".into());
    }
    let (w, h) = screen.size;
    match rustysky_lines::commands::parse_line(
        line,
        Some(w.into()),
        Some(h.into()),
        0,
        None,
        !cfg!(target_os = "macos"),
    ) {
        Some(Parsed::Command(command)) => script::step(&command, Some(screen), mode),
        Some(Parsed::Rejected(rejected)) => Err(rejected.reason),
        None => Err("Unsupported Freefall command".into()),
    }
}

impl<'a, C: Codec> Job<'a, C> {
    async fn picture(&mut self, seq: u64, changed: bool) -> Result<Picture, ModelError> {
        let (obs, _) = self.desk.latest.as_ref().ok_or_else(|| {
            ModelError::Protocol("Freefall needs a new screenshot before continuing.".into())
        })?;
        let limit = self.client.config.vision.vision_max_edge;
        let (width, height) = media::encoded_size(&obs.frame, limit);
        let cursor = obs.pointer.map(|p| {
            (
                (p.point.x * width as f64) as u32,
                (p.point.y * height as f64) as u32,
            )
        });
        let screen = Screen {
            size: (width, height),
            bounds: obs.bounds,
        };
        let jpeg = media::jpeg(obs.frame.clone(), limit).await?;
        Ok(Picture {
            screen,
            cursor,
            jpeg,
            seq,
            changed,
        })
    }

    async fn freefall_action(
        &mut self,
        line: &str,
        review: bool,
        picture: &mut Picture,
        shapes: &mut Vec<OverlayShape>,
    ) -> Result<Value, ModelError> {
        let screen = self.seen.as_ref().ok_or_else(disconnected)?.screen;
        let update = match decode(line, screen, self.mode) {
            Ok(Step::Act(update)) => update,
            Ok(Step::Draw(more)) if shapes.len() + more.len() <= MAX_SHAPES => {
                shapes.extend(more);
                Update::SceneDelta {
                    base_revision: 0,
                    changes: shapes.clone(),
                }
            }
            Err(error) => return Ok(json!({"type":"result","ok":false,"error":error})),
            _ => {
                return Ok(
                    json!({"type":"result","ok":false,"error":"Unsupported action or too many drawings"}),
                );
            }
        };
        if matches!(update, Update::Ready(Action::Clear)) {
            shapes.clear();
        }
        let mut turn = Turn::default();
        self.feedback.clear();
        let before = self.desk.latest.as_ref().map(|(obs, _)| obs.clone());
        self.act(&mut turn, update, line, review).await?;
        if turn.stopped {
            // A refused or unverified host action must never release the
            // remaining commands in the batch or be replayed automatically.
            return Err(ModelError::Protocol(
                "Freefall stopped because RustySky could not safely complete the step.".into(),
            ));
        }
        let mut frame = Value::Null;
        if turn.acted && self.mode != ExecutionMode::DryRun {
            self.settle(&turn).await?;
            let changed = self.changed_since(before.as_ref());
            self.repeats.record(turn.actions, changed);
            *picture = self.picture(picture.seq + 1, changed).await?;
            frame = picture.packet();
        }
        Ok(json!({"type":"result","ok":true,"error":"","frame":frame}))
    }

    pub(super) async fn run_freefall(mut self) -> Result<String, ModelError> {
        let mut child = spawn()?;
        let mut pipe = child.stdin.take().ok_or_else(disconnected)?;
        let mut output = BufReader::new(child.stdout.take().ok_or_else(disconnected)?).lines();
        let mut picture = self.picture(1, true).await?;
        let intent = match self.request {
            Request::Act => "act",
            Request::Explain => "explain",
            Request::Other => "other",
        };
        let client = self.client;
        let events = self.events;
        let ctx = self.ctx;
        send(
            &mut pipe,
            json!({"type":"start","task":self.task,"mode":self.mode,
            "space":self.space,"platform":env::consts::OS,"intent":intent,
            "history":self.earlier,"model":client.config.model.as_deref().unwrap_or("default"),
            "frame":picture.packet()}),
        )
        .await?;

        let mut turns = 0;
        let mut shapes = vec![];
        let mut pending: Option<BoxFuture<'_, Result<Reading, ModelError>>> = None;
        let (_, mut deltas) = mpsc::unbounded_channel::<String>();
        // Freefall can dispatch a complete command before the HTTP stream
        // ends. Poll both pipes and the provider in the same cancellable job.
        loop {
            let line = tokio::select! {
                result = async { pending.as_mut().unwrap().await }, if pending.is_some() => {
                    pending = None;
                    let reading = result?;
                    while let Ok(text) = deltas.try_recv() {
                        send(&mut pipe,json!({"type":"delta","text":text})).await?;
                    }
                    send(&mut pipe,json!({"type":"end","cut":reading.cut})).await?;
                    continue;
                }
                Some(text) = deltas.recv(), if pending.is_some() => {
                    send(&mut pipe,json!({"type":"delta","text":text})).await?;
                    continue;
                }
                line = output.next_line() => line.map_err(|_|disconnected())?.ok_or_else(disconnected)?,
                _ = sleep(IDLE), if pending.is_none() => return Err(disconnected()),
            };
            if line.len() > MAX_PACKET {
                return Err(disconnected());
            }
            let message = serde_json::from_str::<Message>(&line).map_err(|_| disconnected())?;
            self.history.epoch.accepted(events).await?;
            match message {
                Message::Plan {
                    mut system,
                    mut context,
                    extra,
                } => {
                    if pending.is_some() || turns >= MAX_TURNS || extra.len() > 16 {
                        return Err(disconnected());
                    }
                    turns += 1;
                    skills::append(&mut system, self.task, self.request, self.mode);
                    shapes.clear();
                    events
                        .emit(BrainEvent::Progress(
                            if turns == 1 {
                                "Freefall is reading the screen…"
                            } else {
                                "Freefall is checking the result…"
                            }
                            .into(),
                        ))
                        .await?;
                    let (observation, revision) =
                        self.desk.latest.clone().ok_or_else(disconnected)?;
                    self.history
                        .epoch
                        .offer(&observation, revision, &mut Scene::default());
                    self.seen = Some(Seen {
                        observation,
                        revision,
                        screen: picture.screen,
                    });
                    for text in &self.said {
                        context.push_str(&format!(
                            "\nUser follow-up: {}",
                            Value::String(text.clone())
                        ));
                    }
                    let images: Vec<_> =
                        std::iter::once(picture.jpeg.clone()).chain(extra).collect();
                    let reference = self.history.epoch.prefix.clone();
                    let (tx, rx) = mpsc::unbounded_channel();
                    deltas = rx;
                    pending = Some(Box::pin(async move {
                        client
                            .plan(failover::Plan {
                                ctx,
                                events,
                                prompt: Prompt {
                                    script: &system,
                                    reference: &reference,
                                    ..Prompt::default()
                                },
                                context: &context,
                                images: &images,
                                tx,
                            })
                            .await
                    }));
                }
                Message::Say { text } => self.tell(&text).await?,
                Message::Action { line, review } => {
                    let result = self
                        .freefall_action(&line, review, &mut picture, &mut shapes)
                        .await?;
                    send(&mut pipe, result).await?;
                }
                Message::Finish {
                    status,
                    summary,
                    error,
                } => {
                    if !matches!(status.as_str(), "done" | "asked") {
                        return Err(ModelError::Protocol(if error.is_empty() {
                            "Freefall stopped.".into()
                        } else {
                            error
                        }));
                    }
                    self.tell(&summary).await?;
                    return Ok(self.replied);
                }
            }
        }
    }
}

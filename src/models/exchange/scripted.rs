//! The script engine. Every turn is one independent request: fixed
//! instructions, the facts of the job so far and the latest screenshot. The
//! model answers with command lines, and each line runs as soon as it is
//! complete while the rest of the reply is still arriving.
use std::{pin::pin, sync::Arc, time::Duration};

use futures::StreamExt;
use rustysky_lines::{LineParser, Parsed};
use serde_json::Value;
use tokio::{
    sync::mpsc,
    time::{Instant, sleep, timeout},
};

use super::bounded::{BoundedWire, Client, Codec, Prompt, Reports, Transcript};
mod bridge;
pub(super) mod failover;
mod freefall;
mod skills;
use crate::{
    control::{Action, ExecutionMode, ResultMsg, Update},
    desktop::{NormPoint, Observation},
    models::{
        BrainEvent, BrainInput, Ctx, Input, ModelError, Output, Target, Verdict,
        brain::{
            media,
            script::{self, Area, Context, Screen, Step},
            tools::Scene,
            transport::{AttemptError, Events, Retry, output},
        },
    },
    overlay::OverlayShape,
};
use freefall::Request;

/// Requests one job may take before it stops and says so.
const MAX_TURNS: usize = 40;
/// Consecutive replies that moved nothing forward.
const MAX_FRUITLESS: usize = 4;
/// All retry backoffs and requests after a transient failure share this time.
const RECOVERY_WINDOW: Duration = Duration::from_secs(15);
/// An app needs a moment to draw what the last command caused.
const SETTLE: Duration = Duration::from_millis(350);
const SETTLE_OPEN: Duration = Duration::from_millis(900);
/// A frame is queued together with its result, so it is there or it never comes.
const FRAME_WAIT: Duration = Duration::from_millis(200);
/// Usage counters may trail the last command. Do not hold up the job for them.
const TRAILING: Duration = Duration::from_millis(800);
const MAX_SHAPES: usize = 16;

pub(super) fn open<C: Codec>(
    client: Client<C>,
    ctx: Ctx,
    input: Input<BrainInput>,
) -> Output<BrainEvent> {
    let chats = crate::control::DESKTOP_CHAT
        .try_with(Clone::clone)
        .ok()
        .flatten();
    let mut interrupted = crate::control::INTERRUPTED_REQUEST
        .try_with(Clone::clone)
        .ok()
        .flatten();
    output(ctx.clone(), move |events| async move {
        let session = client
            .sessions
            .lock()
            .await
            .entry(ctx.session_id.clone())
            .or_default()
            .clone();
        let mut ctx = ctx;
        let mut desk = Desk {
            input: input.peekable(),
            latest: None,
        };
        while let Some(item) = desk.input.next().await {
            tokio::task::consume_budget().await;
            let mut history = session.lock().await;
            history.enter(ctx.generation_id)?;
            if history
                .epoch
                .prepare(&ctx, &item, true, &client.config.usage, &events)
                .await?
            {
                history.notes.clear();
            }
            ctx.memory.snapshot = None;
            match item {
                BrainInput::Observation {
                    observation,
                    scene_revision,
                } => desk.latest = Some((observation, scene_revision)),
                BrainInput::Text(ref task) => {
                    // The screen belongs to the job. A later one brings its own.
                    desk.frame().await;
                    let mut job = Job::new(&client, &ctx, &events, &mut desk, &mut history, task);
                    if let Some(book) = chats.as_ref()
                        && let Some(chat) = book.context()
                    {
                        // Never forward old action or tool transcripts across a
                        // session switch. The compact reference is text only.
                        if !chat.reference.is_empty() {
                            job.earlier.clear();
                        }
                        if let Some(pass) = &chat.assignment {
                            if pass.review {
                                job.mode = ExecutionMode::Guide;
                                job.request = Request::Explain;
                            } else {
                                // A "Continue…" wrapper must never turn a
                                // read-only original request into an action.
                                job.request = freefall::request(&pass.goal);
                            }
                        }
                        job.chat = chat;
                        job.book = Some(book.clone());
                    }
                    // This edit may refer to the interrupted task. Never commit the
                    // cancelled request or its unfinished actions to session history.
                    if let Some(previous) = interrupted.take() {
                        job.earlier.push(format!(
                            "Interrupted request (history only, follow only the latest user request and do not replay old actions): {}",
                            Value::String(brief(&previous))
                        ));
                    }
                    let reply = if client.config.engine == crate::config::Engine::Freefall
                        && job.desk.latest.is_some()
                    {
                        job.run_freefall().await?
                    } else {
                        // Headless text requests have no display for Freefall to plan on.
                        job.run().await?
                    };
                    desk.latest = None;
                    history.epoch.stage(&item, &reply);
                    history.epoch.commit_staged();
                    history.epoch.finished(&events).await?;
                }
                BrainInput::Audio(_) => {
                    return Err(ModelError::Config(
                        "Transcribe audio before sending it to a chat model".into(),
                    ));
                }
                BrainInput::ToolResult { .. } => {
                    return Err(ModelError::Protocol("Unexpected tool result".into()));
                }
                BrainInput::FlushEpoch { .. }
                | BrainInput::RotateEpoch(_)
                | BrainInput::Pointing { .. } => {}
            }
        }
        Ok(())
    })
}

/// What the session sends back: results and the frames that follow them.
struct Desk {
    input: futures::stream::Peekable<Input<BrainInput>>,
    latest: Option<(Observation, u64)>,
}

impl Desk {
    /// Take the frame that accompanies the item just read, if there is one.
    async fn frame(&mut self) -> bool {
        // A follow-up or memory update can arrive instead. Leave it queued.
        let next = std::pin::Pin::new(&mut self.input)
            .next_if(|item| matches!(item, BrainInput::Observation { .. }));
        let Ok(Some(BrainInput::Observation {
            observation,
            scene_revision,
        })) = timeout(FRAME_WAIT, next).await
        else {
            return false;
        };
        self.latest = Some((observation, scene_revision));
        true
    }
}

/// The picture a reply refers to.
struct Seen {
    observation: Observation,
    revision: u64,
    screen: Screen,
}

/// What one reply led to.
#[derive(Default)]
struct Turn {
    commands: usize,
    actions: Vec<Update>,
    /// Frame immediately before the last action that should visibly change the app.
    before: Option<Observation>,
    /// Something ran that can change the screen.
    acted: bool,
    drew: bool,
    /// How long the last command needs before its effect is visible.
    settle: Duration,
    /// A line could not run, so the lines after it were dropped.
    stopped: bool,
    last_spoken: Option<String>,
    done: Option<String>,
    shapes: Vec<OverlayShape>,
    drawn: Vec<String>,
}

#[derive(Default)]
struct Reading {
    prose: Vec<String>,
    /// The reply ended early. Its complete lines are still good.
    cut: bool,
    /// No delta crossed the engine boundary. Safe to try the same plan elsewhere.
    empty: bool,
}

/// The native engine consumes parsed commands. Freefall owns its own parser
/// and must see the original provider deltas, including all line boundaries.
enum Sink {
    Lines(mpsc::UnboundedSender<Parsed>),
    Deltas {
        tx: mpsc::UnboundedSender<String>,
        has_backups: bool,
    },
}

struct Job<'a, C> {
    chat: crate::config::sessions::Context,
    book: Option<crate::config::sessions::SessionBook>,
    client: &'a Client<C>,
    ctx: &'a Ctx,
    events: &'a Events<BrainEvent>,
    desk: &'a mut Desk,
    history: &'a mut Transcript,
    task: &'a str,
    request: Request,
    repeats: freefall::Repeats,
    earlier: Vec<String>,
    mode: ExecutionMode,
    space: &'static str,
    said: Vec<String>,
    confirmed: Vec<String>,
    feedback: Vec<String>,
    zoom: Option<Area>,
    seen: Option<Seen>,
    replied: String,
}

impl<'a, C: Codec> Job<'a, C> {
    fn new(
        client: &'a Client<C>,
        ctx: &'a Ctx,
        events: &'a Events<BrainEvent>,
        desk: &'a mut Desk,
        history: &'a mut Transcript,
        task: &'a str,
    ) -> Self {
        let mode = history.epoch.mode();
        Self {
            chat: Default::default(),
            book: None,
            client,
            ctx,
            events,
            desk,
            earlier: history.epoch.recent().to_vec(),
            history,
            task,
            request: freefall::request(task),
            repeats: Default::default(),
            mode,
            space: script::space(client.config.model.as_deref()),
            said: vec![],
            confirmed: vec![],
            feedback: vec![],
            zoom: None,
            seen: None,
            replied: String::new(),
        }
    }

    fn reference(&self) -> String {
        let mut prefix = self.history.epoch.prefix.clone();
        if !self.chat.reference.is_empty() {
            if !prefix.is_empty() {
                prefix.push('\n');
            }
            prefix.push_str(&self.chat.reference);
        }
        prefix
    }

    /// Returns everything the user was told.
    async fn run(mut self) -> Result<String, ModelError> {
        let mut system = script::instructions(self.space, self.mode);
        if self.desk.latest.is_some() || self.mode == ExecutionMode::Automatic {
            skills::append(&mut system, self.task, self.request, self.mode);
        }
        let guide = self.mode == ExecutionMode::Guide;
        let mut fruitless = 0;
        let mut acted = false;
        for number in 1..=MAX_TURNS {
            if self.desk.latest.is_some() {
                let message = if number == 1 {
                    "Reading the screen…"
                } else if acted {
                    "Checking the result…"
                } else {
                    "Looking again…"
                };
                self.events
                    .emit(BrainEvent::Progress(message.into()))
                    .await?;
            }
            let request = self.compose(number).await?;
            let (mut turn, reading) = self.turn(&system, &request).await?;
            let prose = reading.prose.join("\n");
            let spoken = turn.last_spoken.as_deref().map(str::trim);
            let has_action = !turn.actions.is_empty();
            acted |= has_action;
            // A done on the same line batch as a click can precede the app's
            // response. Check its effect once before reporting success.
            let check = turn.before.is_some() && turn.done.is_some();
            if check {
                self.settle(&turn).await?;
                if !self.changed_since(turn.before.as_ref()) {
                    turn.done = None;
                    turn.stopped = true;
                    self.feedback.push("The last action had no visible effect after settling. Check the new screenshot. Do not repeat a submission. If already complete, explain why. Otherwise try a different approach or state the obstacle.".into());
                }
            }
            // An annotation or a promise alone does not fulfill an explicit
            // desktop request. Give the model a chance to correct the response.
            let answer = spoken.or(turn.done.as_deref()).unwrap_or(&prose);
            if !guide
                && self.seen.is_some()
                && self.request == Request::Act
                && !acted
                && !turn.stopped
                && !reading.cut
                && self.zoom.is_none()
                && (turn.drew || !answer.trim().is_empty() || turn.done.is_some())
                && !freefall::asks_or_blocked(answer)
            {
                turn.done = None;
                turn.stopped = true;
                self.feedback.push("No desktop action ran. Drawings and descriptions do not operate the app. Perform the requested action if safe, or report the specific obstacle with say and stop.".into());
            }
            if let Some(summary) = turn.done.as_deref().map(str::trim) {
                if summary.is_empty() && spoken.is_none() && !reading.cut && !turn.acted {
                    self.tell(&prose).await?;
                } else if spoken != Some(summary) {
                    self.tell(summary).await?;
                }
                return Ok(self.replied);
            }
            if turn.commands == 0 && !turn.stopped {
                // A complete plain answer needs no second request or desktop input.
                if !prose.trim().is_empty() && !reading.cut {
                    self.tell(prose.trim()).await?;
                    return Ok(self.replied);
                }
                self.feedback.push(if reading.cut {
                    "Your last reply was cut off before a full command line.".into()
                } else {
                    "Your last reply had no valid command lines. Reply with commands only.".into()
                });
            } else if reading.cut && !turn.stopped {
                self.feedback
                    .push("Your last reply was cut off. Continue from the screenshot.".into());
            } else if !turn.stopped
                && self.zoom.is_none()
                && !turn.acted
                && (turn.drew || spoken.is_some())
            {
                // It answered or asked something. The next move is the user's.
                if spoken.is_none() {
                    self.tell(&prose).await?;
                }
                return Ok(self.replied);
            }
            if has_action
                || (!turn.stopped && (turn.drew || spoken.is_some() || self.zoom.is_some()))
            {
                fruitless = 0;
            } else {
                fruitless += 1;
                if fruitless == MAX_FRUITLESS {
                    let reason = self.feedback.last().cloned().unwrap_or_default();
                    return Err(ModelError::Protocol(format!(
                        "The model gave no usable command. {reason}"
                    )));
                }
            }
            if !guide && !check {
                self.settle(&turn).await?;
            }
            if has_action && self.mode != ExecutionMode::DryRun {
                let changed = self.changed_since(self.seen.as_ref().map(|s| &s.observation));
                self.repeats.record(turn.actions, changed);
            }
        }
        Err(ModelError::Protocol(format!(
            "The job was not finished after {MAX_TURNS} steps"
        )))
    }

    fn changed_since(&self, before: Option<&Observation>) -> bool {
        before
            .zip(self.desk.latest.as_ref())
            .is_some_and(|(before, (after, _))| {
                before.observation_id != after.observation_id
                    && crate::control::progressed(before, after)
            })
    }

    /// Build the only message of this turn from what is known now.
    async fn compose(&mut self, number: usize) -> Result<Vec<Value>, ModelError> {
        let vision = self.client.config.vision.clone();
        let mut images = vec![];
        self.seen = None;
        if let Some((observation, revision)) = self.desk.latest.clone() {
            let mut scene = Scene::default();
            self.history.epoch.offer(&observation, revision, &mut scene);
            images.push(media::jpeg(observation.frame.clone(), vision.vision_max_edge).await?);
            if let Some(area) = self.zoom.take() {
                images.push(enlarge(&observation, area, vision.vision_max_edge).await?);
            }
            self.seen = Some(Seen {
                screen: Screen {
                    size: media::encoded_size(&observation.frame, vision.vision_max_edge),
                    bounds: observation.bounds,
                },
                observation,
                revision,
            });
        }
        self.zoom = None;
        let screen = self.seen.as_ref().map(|seen| seen.screen);
        let pointer = self.seen.as_ref().and_then(|seen| {
            let at = seen.observation.pointer?.point;
            let (width, height) = seen.screen.size;
            Some((
                (at.x * f64::from(width)) as u32,
                (at.y * f64::from(height)) as u32,
            ))
        });
        let text = Context {
            task: self.task,
            said: &self.said,
            notes: &self.history.notes,
            earlier: &self.earlier,
            screen,
            pointer,
            space: self.space,
            confirmed: &self.confirmed,
            feedback: &self.feedback,
            zoomed: images.len() > 1,
            mode: self.mode,
            turn: number,
            max_turns: MAX_TURNS,
        }
        .render();
        let codec = &self.client.codec;
        let mut request = vec![codec.user(&text)];
        for image in images {
            codec.attach_image(&mut request, image, &vision.image_detail)?;
        }
        Ok(request)
    }

    async fn turn(
        &mut self,
        system: &str,
        request: &[Value],
    ) -> Result<(Turn, Reading), ModelError> {
        // Old advice would keep steering the model after it was followed.
        self.feedback.clear();
        let (lines, mut heard) = mpsc::unbounded_channel();
        let client = self.client;
        let reference = self.reference();
        let reader = client.read(
            self.ctx,
            Prompt {
                script: system,
                reference: &reference,
                ..Prompt::default()
            },
            request,
            self.seen.as_ref().map(|seen| (seen.screen, self.space)),
            self.history.epoch.sending_image(),
            (Sink::Lines(lines), self.events),
        );
        let mut reader = pin!(reader);
        let mut reading = None;
        let turn = {
            let mut runner = pin!(self.run_lines(&mut heard));
            loop {
                tokio::select! {
                    result = &mut reader, if reading.is_none() => reading = Some(result.map_err(AttemptError::script_failure)?),
                    turn = &mut runner => break turn?,
                }
            }
        };
        let reading = match reading {
            Some(reading) => reading,
            // The rest of the reply no longer matters.
            None => match timeout(TRAILING, reader).await {
                Ok(result) => result.map_err(AttemptError::script_failure)?,
                Err(_) => Reading::default(),
            },
        };
        Ok((turn, reading))
    }

    async fn run_lines(
        &mut self,
        heard: &mut mpsc::UnboundedReceiver<Parsed>,
    ) -> Result<Turn, ModelError> {
        let mut turn = Turn::default();
        // A slow provider can spend most of its deadline before the first line.
        // Report the wait once without resetting the provider's own deadline.
        loop {
            let line = if turn.commands == 0 {
                match timeout(Duration::from_secs(8), heard.recv()).await {
                    Ok(line) => line,
                    Err(_) => {
                        self.events
                            .emit(BrainEvent::Progress("Still waiting for the model…".into()))
                            .await?;
                        heard.recv().await
                    }
                }
            } else {
                heard.recv().await
            };
            let Some(line) = line else { break };
            // The model has answered this frame, so its lines may refer to it.
            self.history.epoch.accepted(self.events).await?;
            let command = match line {
                Parsed::Command(command) => command,
                Parsed::Rejected(rejected) => {
                    self.draw(&mut turn).await?;
                    self.refuse(&mut turn, &rejected.raw, &rejected.reason);
                    break;
                }
            };
            let written = command.as_written().trim();
            let screen = self.seen.as_ref().map(|seen| seen.screen);
            let step = match script::step(&command, screen, self.mode) {
                Ok(step) => step,
                Err(reason) => {
                    self.draw(&mut turn).await?;
                    self.refuse(&mut turn, written, &reason);
                    break;
                }
            };
            if let Step::Draw(shapes) = step {
                turn.commands += 1;
                if turn.shapes.len() + shapes.len() <= MAX_SHAPES {
                    turn.shapes.extend(shapes);
                    turn.drawn.push(brief(written));
                }
                continue;
            }
            if !matches!(step, Step::Say(_) | Step::Note(_)) {
                self.draw(&mut turn).await?;
                if turn.stopped {
                    break;
                }
            }
            turn.commands += 1;
            match step {
                Step::Draw(_) => unreachable!("handled above"),
                Step::Say(text) => {
                    if text.trim().is_empty() {
                        continue;
                    }
                    self.tell(&text).await?;
                    self.confirmed.push(brief(written));
                    turn.last_spoken = Some(text);
                }
                Step::Note(text) => {
                    self.history.notes.push(brief(&text));
                    let extra = self.history.notes.len().saturating_sub(5);
                    self.history.notes.drain(..extra);
                }
                Step::Zoom(area) => {
                    self.zoom = Some(area);
                    break;
                }
                Step::Done(summary) => {
                    turn.done = Some(summary);
                    break;
                }
                Step::Act(update) => {
                    self.act(&mut turn, update, written, false).await?;
                    if turn.stopped {
                        break;
                    }
                }
            }
        }
        // An accepted reply without a single command still used the frame.
        self.history.epoch.accepted(self.events).await?;
        if !turn.stopped {
            self.draw(&mut turn).await?;
        }
        Ok(turn)
    }

    fn refuse(&mut self, turn: &mut Turn, line: &str, reason: &str) {
        self.feedback
            .push(format!("Not run: {} ({})", brief(line), brief(reason)));
        turn.stopped = true;
    }

    async fn tell(&mut self, text: &str) -> Result<(), ModelError> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(());
        }
        let line = if self.replied.is_empty() {
            text.to_owned()
        } else {
            format!("\n{text}")
        };
        self.replied.push_str(&line);
        self.events.emit(BrainEvent::TextDelta(line)).await
    }

    /// Put the collected drawings on screen in one update.
    async fn draw(&mut self, turn: &mut Turn) -> Result<(), ModelError> {
        if turn.shapes.is_empty() {
            return Ok(());
        }
        let update = Update::SceneDelta {
            base_revision: 0,
            changes: std::mem::take(&mut turn.shapes),
        };
        let drawn = std::mem::take(&mut turn.drawn).join("; ");
        self.act(turn, update, &drawn, false).await
    }

    async fn act(
        &mut self,
        turn: &mut Turn,
        update: Update,
        written: &str,
        review: bool,
    ) -> Result<(), ModelError> {
        let points = points(&update);
        let places = points.is_some();
        if let Some(points) = points
            && !self.still_valid(&points).await?
        {
            self.refuse(
                turn,
                written,
                "the screen changed there; look at the new screenshot",
            );
            return Ok(());
        }
        let draws = matches!(
            update,
            Update::SceneDelta { .. } | Update::Ready(Action::Clear)
        );
        let action = !draws && !matches!(update, Update::Ready(Action::Wait(_)));
        if action {
            if self.request == Request::Explain {
                self.refuse(turn, written, "The user asked for an explanation. Answer with say and mark the target without operating the app.");
                return Ok(());
            }
            if let Some(reason) = self.repeats.refuse(&turn.actions, &update) {
                self.refuse(turn, written, reason);
                return Ok(());
            }
        }
        let settle = match &update {
            Update::Ready(Action::Wait(_) | Action::Clear) | Update::SceneDelta { .. } => {
                Duration::ZERO
            }
            Update::SemanticAction { .. } => SETTLE_OPEN,
            _ => SETTLE,
        };
        let line = brief(written);
        let before = if self.mode != ExecutionMode::DryRun && freefall::check_effect(&update) {
            self.desk.latest.as_ref().map(|(frame, _)| frame.clone())
        } else {
            None
        };
        let outcome = self.perform(update.clone(), places, review).await?;
        let note = match outcome {
            ResultMsg::Executed { .. } | ResultMsg::Planned { .. } => None,
            ResultMsg::Verified(evidence) => match evidence.verdict {
                Verdict::Confirmed { .. } => None,
                Verdict::Uncertain { reason } => reason
                    .starts_with("No visible change")
                    .then_some("no visible change yet"),
                Verdict::Contradicted { reason } => {
                    // The input went out, so the job did move.
                    self.feedback
                        .push(format!("{line} had no visible effect: {}", brief(&reason)));
                    turn.stopped = true;
                    None
                }
            },
            ResultMsg::AppliedUnverified { reason, .. } => {
                self.feedback.push(format!("{line}: {}", brief(&reason)));
                turn.stopped = true;
                None
            }
            ResultMsg::Failed(reason) | ResultMsg::Nack { reason, .. } => {
                self.refuse(turn, &line, &reason);
                return Ok(());
            }
            ResultMsg::StillExported { .. } | ResultMsg::Block(_) => {
                return Err(ModelError::Protocol("Unexpected tool result".into()));
            }
        };
        if action {
            turn.actions.push(update);
            turn.before = before;
        }
        if !draws {
            turn.settle = settle;
        }
        turn.drew |= draws;
        turn.acted |= !draws;
        self.confirmed.push(match note {
            Some(note) => format!("{line} ({note})"),
            None => line,
        });
        Ok(())
    }

    /// Send one update and wait for its result and the frame after it.
    async fn perform(
        &mut self,
        update: Update,
        places: bool,
        review: bool,
    ) -> Result<ResultMsg, ModelError> {
        let prefix = if review {
            crate::control::FREEFALL_REVIEW
        } else {
            "line-"
        };
        let id = format!("{prefix}{}", self.history.seq + 1);
        let seen = self.seen.as_ref();
        let scene = Scene {
            observation_id: seen
                .filter(|_| places)
                .map(|s| s.observation.observation_id),
            revision: self
                .desk
                .latest
                .as_ref()
                .map(|(_, revision)| *revision)
                .or(seen.map(|s| s.revision))
                .unwrap_or(self.history.scene.revision),
        };
        self.events
            .emit(scene.event(self.ctx, &mut self.history.seq, id.clone(), update))
            .await?;
        loop {
            let item = self.desk.input.next().await.ok_or(ModelError::Cancelled)?;
            match item {
                BrainInput::ToolResult { command_id, result } if command_id == id => {
                    if let ResultMsg::Nack {
                        current_revision, ..
                    } = &result
                    {
                        self.history.scene.revision = *current_revision;
                    }
                    if !self.desk.frame().await {
                        // The step used up its frame. Look again before the next turn.
                        self.desk.latest = None;
                    }
                    return Ok(result);
                }
                BrainInput::Observation {
                    observation,
                    scene_revision,
                } => self.desk.latest = Some((observation, scene_revision)),
                BrainInput::Text(text) => self.said.push(brief(&text)),
                item @ BrainInput::FlushEpoch { .. } => {
                    self.history
                        .epoch
                        .prepare(
                            self.ctx,
                            &item,
                            false,
                            &self.client.config.usage,
                            self.events,
                        )
                        .await?;
                }
                BrainInput::ToolResult { .. } => {
                    return Err(ModelError::Protocol("Unexpected tool result".into()));
                }
                BrainInput::RotateEpoch(_) | BrainInput::Pointing { .. } | BrainInput::Audio(_) => {
                }
            }
        }
    }

    /// Coordinates come from the frame the model saw. After an earlier line
    /// moved things, they hold only where the picture is still the same.
    async fn still_valid(&mut self, points: &[NormPoint]) -> Result<bool, ModelError> {
        let (Some(seen), Some((now, revision))) = (&mut self.seen, &self.desk.latest) else {
            return Ok(false);
        };
        let (was, is) = (seen.observation.observation_id, now.observation_id);
        let epoch = &self.history.epoch;
        if was == is {
            if seen.revision != *revision {
                // Only our own drawings changed, and captures leave those out.
                epoch.resent(is, self.events).await?;
                seen.revision = *revision;
            }
            return Ok(true);
        }
        if seen.revision != *revision || !same_there(&seen.observation, now, points) {
            return Ok(false);
        }
        epoch.carry(is, was, self.events).await?;
        Ok(true)
    }

    /// Start the next turn from a frame that shows what the last line did.
    async fn settle(&mut self, turn: &Turn) -> Result<(), ModelError> {
        let current = self.desk.latest.is_some();
        if self.mode == ExecutionMode::DryRun || (current && (!turn.acted || turn.settle.is_zero()))
        {
            return Ok(());
        }
        if current {
            sleep(turn.settle).await;
        }
        let look = Update::Ready(Action::Inspect { target: None });
        if let ResultMsg::Failed(reason) | ResultMsg::Nack { reason, .. } =
            self.perform(look, false, false).await?
        {
            tracing::debug!(reason, "No fresh frame for the next turn");
        }
        Ok(())
    }
}

impl<C: Codec> Client<C> {
    /// Stream one reply into complete lines. A request that fails before any
    /// line arrived is repeated, because nothing has happened yet.
    async fn read(
        &self,
        ctx: &Ctx,
        mut prompt: Prompt<'_>,
        request: &[Value],
        picture: Option<(Screen, &'static str)>,
        sends_image: bool,
        (sink, events): (Sink, &Events<BrainEvent>),
    ) -> Result<Reading, AttemptError> {
        let usage = &self.config.usage;
        let mut attempt = 0;
        let mut recovery: Option<(Instant, AttemptError)> = None;
        loop {
            let (width, height, space) = match picture {
                Some((screen, space)) => (screen.size.0, screen.size.1, space),
                // Only lines without a position can work. Those with one are
                // refused later, with a reason the model can act on.
                None => (1000, 1000, rustysky_lines::PIXELS),
            };
            let mut parser = LineParser::new(
                Some(i64::from(width)),
                Some(i64::from(height)),
                space,
                None,
                !cfg!(target_os = "macos"),
            )
            .map_err(ModelError::Protocol)?;
            let mut count = 0;
            let started = || {
                if attempt > 0 {
                    usage.record_retry();
                }
                if sends_image {
                    usage.record_image();
                }
            };
            let stream = self.stream(ctx, prompt, request, started, |text| match &sink {
                Sink::Lines(lines) => {
                    for parsed in parser.feed(text) {
                        count += 1;
                        let _ = lines.send(parsed);
                    }
                }
                Sink::Deltas { tx, .. } => {
                    count += 1;
                    let _ = tx.send(text.to_owned());
                }
            });
            let result = match recovery.take() {
                Some((until, previous)) => match tokio::time::timeout_at(until, stream).await {
                    Ok(result) => {
                        recovery = Some((until, previous));
                        result
                    }
                    // The provider went silent on retry. Keep the original cause.
                    Err(_) => Err(previous.non_retryable()),
                },
                None => stream.await,
            };
            let error = match result {
                Ok(cut) => {
                    if !cut && let Sink::Lines(lines) = &sink {
                        for parsed in parser.flush() {
                            let _ = lines.send(parsed);
                        }
                    }
                    return Ok(Reading {
                        prose: parser.prose,
                        cut,
                        empty: count == 0,
                    });
                }
                Err(error) if count > 0 => {
                    tracing::warn!("A reply broke off after {count} items. {}", error.error);
                    return Ok(Reading {
                        prose: vec![],
                        cut: true,
                        empty: false,
                    });
                }
                Err(error) => error,
            };
            attempt += 1;
            // A Freefall stream forwards even partial text. Once any was
            // delivered the cut-off branch above precludes failover or replay.
            if let Sink::Deltas { has_backups, .. } = &sink
                && (error.retry == Retry::Limited
                    || error.context_full
                    || (*has_backups
                        && (matches!(error.retry, Retry::Unreachable | Retry::Unavailable)
                            || matches!(error.error, ModelError::DeadlineExceeded))))
            {
                return Err(error);
            }
            if C::RELAXES && !prompt.relaxed && error.status == Some(400) {
                prompt.relaxed = true;
                events
                    .emit(BrainEvent::Progress(
                        "Retrying with simpler model settings…".into(),
                    ))
                    .await?;
                continue;
            }
            let local = self.config.transport.local();
            let delay = match (&error.error, error.retry) {
                // Nothing listens on this port, and waiting will not start it.
                (_, Retry::Unreachable) if local => None,
                // A silent provider often answers the second time.
                (ModelError::DeadlineExceeded, _) if attempt == 1 && !local => Some(Duration::ZERO),
                (_, retry) => retry.patient_delay(attempt),
            };
            let Some(delay) = delay else {
                return Err(error);
            };
            let delay = delay.max(error.retry_after.unwrap_or_default());
            let now = Instant::now();
            let until = recovery
                .as_ref()
                .map_or(now + RECOVERY_WINDOW, |(until, _)| *until);
            if delay >= until.saturating_duration_since(now) {
                return Err(error);
            }
            tracing::warn!(
                attempt,
                "Model request failed. Trying again. {}",
                error.error
            );
            if error.retry == Retry::Unavailable
                || matches!(error.error, ModelError::DeadlineExceeded)
            {
                prompt.buffered = true;
            }
            let message = match error.retry {
                Retry::Limited => "Provider rate limit reached. Retrying…",
                Retry::Unavailable => "Provider unavailable. Retrying…",
                Retry::Unreachable => "Reconnecting to the provider…",
                Retry::Never => "Model timed out. Retrying…",
            };
            events.emit(BrainEvent::Progress(message.into())).await?;
            sleep(delay).await;
            if Instant::now() >= until {
                return Err(error);
            }
            recovery = Some((until, error));
        }
    }

    /// Returns whether the reply was cut short.
    async fn stream(
        &self,
        ctx: &Ctx,
        prompt: Prompt<'_>,
        request: &[Value],
        started: impl Fn(),
        mut delta: impl FnMut(&str),
    ) -> Result<bool, AttemptError> {
        let config = &self.config;
        let begun = Instant::now();
        let mut wire = BoundedWire::start(
            ctx,
            &config.billing,
            config.timeout_secs,
            Reports::Cumulative(Some(&config.usage)),
            || {
                started();
                self.codec.request(config, vec![], prompt, &[], request)
            },
        )
        .await?;
        let mut reply = C::Reply::default();
        let mut completed = false;
        let mut exhausted = false;
        let mut read = 0;
        while let Some(record) = wire.next().await? {
            if completed {
                continue;
            }
            // An output cap can arrive before any visible text (for example
            // when reasoning exhausted the budget). Keep draining usage, but
            // never forward a partial command from the final record.
            if output_limit(&record) {
                exhausted = true;
                completed = true;
                if !self.codec.drain_usage() {
                    break;
                }
                continue;
            }
            let absorbed = self.codec.absorb(&mut reply, record)?;
            completed = C::ended(&reply, absorbed);
            let text = C::text(&reply);
            if let Some(from) = after_thoughts(text) {
                let from = from.max(read);
                if from < text.len() {
                    if read == 0 {
                        tracing::debug!(
                            first_text_ms = begun.elapsed().as_millis(),
                            "First model text"
                        );
                    }
                    delta(&text[from..]);
                }
                read = text.len();
            }
            if completed && !self.codec.drain_usage() {
                break;
            }
        }
        if exhausted {
            return Ok(true);
        }
        let answered = !C::text(&reply).trim().is_empty();
        match self.codec.finish(reply, completed, wire.records.done) {
            Ok(_) => Ok(false),
            // The last line may be half a line. Never run it.
            Err(_) if answered => Ok(true),
            Err(_) if completed => Ok(false),
            Err(ModelError::Protocol(_)) => {
                Err(AttemptError::interrupted("The reply ended before it began"))
            }
            Err(error) => Err(error.into()),
        }
    }
}

/// Stop before a terminal record can emit an incomplete command line.
fn output_limit(record: &Value) -> bool {
    record["choices"][0]["finish_reason"] == "length"
        || record["candidates"][0]["finishReason"] == "MAX_TOKENS"
        || record["done_reason"] == "length"
        || (record["type"] == "message_delta" && record["delta"]["stop_reason"] == "max_tokens")
        || (record["type"] == "response.incomplete"
            && record["response"]["incomplete_details"]["reason"] == "max_output_tokens")
}

/// Local reasoning models may think aloud first. None of that is a command.
fn after_thoughts(text: &str) -> Option<usize> {
    const OPEN: &str = "<think>";
    const CLOSE: &str = "</think>";
    let body = text.trim_start();
    if body.starts_with(OPEN) {
        text.find(CLOSE).map(|at| at + CLOSE.len())
    } else if OPEN.starts_with(body) {
        None
    } else {
        Some(0)
    }
}

/// One line of history. Long typed text would crowd out everything else.
fn brief(text: &str) -> String {
    const LIMIT: usize = 240;
    let line = text.trim().replace(['\r', '\n'], " ");
    match line.char_indices().nth(LIMIT) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// Where an update relies on the picture. None for one that does not.
fn points(update: &Update) -> Option<Vec<NormPoint>> {
    let at = |targets: &[&Target]| {
        Some(
            targets
                .iter()
                .filter_map(|target| match target {
                    Target::Point(point) => Some(*point),
                    Target::Query(_) => None,
                })
                .collect(),
        )
    };
    match update {
        Update::Ready(
            Action::Move { target } | Action::Click { target, .. } | Action::Scroll { target, .. },
        ) => at(&[target]),
        Update::Ready(Action::Drag { from, to }) => at(&[from, to]),
        // A mark is harmless, and the user can see what it is about.
        Update::SceneDelta { .. } => Some(vec![]),
        _ => None,
    }
}

fn same_there(before: &Observation, now: &Observation, points: &[NormPoint]) -> bool {
    const RADIUS: i64 = 24;
    if before.bounds != now.bounds || before.frame.dimensions() != now.frame.dimensions() {
        return false;
    }
    let (width, height) = now.frame.dimensions();
    points.iter().all(|point| {
        let range = |at: f64, size: u32| {
            let middle = (at * f64::from(size)) as i64;
            let last = i64::from(size);
            ((middle - RADIUS).clamp(0, last) as u32)..((middle + RADIUS).clamp(0, last) as u32)
        };
        let (mut total, mut changed) = (0u32, 0u32);
        for y in range(point.y, height) {
            for x in range(point.x, width) {
                let (a, b) = (before.frame.get_pixel(x, y), now.frame.get_pixel(x, y));
                total += 1;
                changed += u32::from((0..3).any(|i| a[i].abs_diff(b[i]) > 24));
            }
        }
        // A blinking caret or a hover tint edge is not a different place.
        changed * 20 <= total
    })
}

async fn enlarge(frame: &Observation, area: Area, limit: u32) -> Result<String, ModelError> {
    let (width, height) = frame.frame.dimensions();
    let part = |at: f64, size: u32| ((at * f64::from(size)) as u32).min(size.saturating_sub(1));
    let (x, y) = (part(area.x, width), part(area.y, height));
    let extent = |span: f64, size: u32, from: u32| {
        ((span * f64::from(size)).ceil() as u32).clamp(1, (size - from).max(1))
    };
    let (w, h) = (extent(area.width, width, x), extent(area.height, height, y));
    let source = Arc::clone(&frame.frame);
    let crop = tokio::task::spawn_blocking(move || {
        let crop = image::imageops::crop_imm(source.as_ref(), x, y, w, h).to_image();
        // Small text reads better at twice the size.
        if w.max(h) * 2 <= limit {
            image::imageops::resize(&crop, w * 2, h * 2, image::imageops::FilterType::Triangle)
        } else {
            crop
        }
    })
    .await
    .map_err(|_| ModelError::Unavailable("Image encoder".into()))?;
    media::jpeg(Arc::new(crop), limit).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thoughts_are_never_read_as_commands() {
        assert_eq!(after_thoughts("click 1 2\n"), Some(0));
        assert_eq!(after_thoughts(""), None);
        assert_eq!(after_thoughts("<thi"), None);
        assert_eq!(after_thoughts("<think>\nclick 1 2\n"), None);
        let text = "<think>click 1 2</think>\ndone \"x\"";
        assert_eq!(&text[after_thoughts(text).unwrap()..], "\ndone \"x\"");
    }

    #[test]
    fn long_lines_are_shortened_on_a_character_boundary() {
        assert_eq!(brief(" a\nb "), "a b");
        assert_eq!(brief(&"é".repeat(300)).chars().count(), 241);
    }
}

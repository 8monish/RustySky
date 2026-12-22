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

/// Requests one job may take before it stops and says so.
const MAX_TURNS: usize = 40;
/// Consecutive replies that moved nothing forward.
const MAX_FRUITLESS: usize = 4;
/// Longest server-requested pause that is worth waiting out.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);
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
            input,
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
                    let reply = Job::new(&client, &ctx, &events, &mut desk, &mut history, task)
                        .run()
                        .await?;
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
    input: Input<BrainInput>,
    latest: Option<(Observation, u64)>,
}

impl Desk {
    /// Take the frame that accompanies the item just read, if there is one.
    async fn frame(&mut self) -> bool {
        match timeout(FRAME_WAIT, self.input.next()).await {
            Ok(Some(BrainInput::Observation {
                observation,
                scene_revision,
            })) => {
                self.latest = Some((observation, scene_revision));
                true
            }
            _ => false,
        }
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
    /// Something ran that can change the screen.
    acted: bool,
    drew: bool,
    /// How long the last command needs before its effect is visible.
    settle: Duration,
    /// A line could not run, so the lines after it were dropped.
    stopped: bool,
    spoken: Vec<String>,
    done: Option<String>,
    shapes: Vec<OverlayShape>,
    drawn: Vec<String>,
}

#[derive(Default)]
struct Reading {
    prose: Vec<String>,
    /// The reply ended early. Its complete lines are still good.
    cut: bool,
}

struct Job<'a, C> {
    client: &'a Client<C>,
    ctx: &'a Ctx,
    events: &'a Events<BrainEvent>,
    desk: &'a mut Desk,
    history: &'a mut Transcript,
    task: &'a str,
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
            client,
            ctx,
            events,
            desk,
            history,
            task,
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

    /// Returns everything the user was told.
    async fn run(mut self) -> Result<String, ModelError> {
        let system = script::instructions(self.space, self.mode);
        let guide = self.mode == ExecutionMode::Guide;
        let mut fruitless = 0;
        for number in 1..=MAX_TURNS {
            let request = self.compose(number).await?;
            let (turn, reading) = self.turn(&system, &request).await?;
            if let Some(summary) = &turn.done {
                self.tell(summary).await?;
                return Ok(self.replied);
            }
            let prose = reading.prose.join("\n");
            if turn.commands == 0 && !turn.stopped {
                // Some models just answer. Accept it once they have been told how.
                if !prose.trim().is_empty() && !reading.cut && (guide || fruitless > 0) {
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
                && (guide || !turn.spoken.is_empty())
            {
                // It answered or asked something. The next move is the user's.
                return Ok(self.replied);
            }
            if turn.acted || turn.drew || !turn.spoken.is_empty() || self.zoom.is_some() {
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
            if !guide {
                self.settle(&turn).await?;
            }
        }
        Err(ModelError::Protocol(format!(
            "The job was not finished after {MAX_TURNS} steps"
        )))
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
            earlier: self.history.epoch.recent(),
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
        let reference = self.history.epoch.prefix.clone();
        let reader = client.read(
            self.ctx,
            Prompt {
                script: system,
                reference: &reference,
                relaxed: false,
            },
            request,
            self.seen.as_ref().map(|seen| (seen.screen, self.space)),
            self.history.epoch.sending_image(),
            lines,
        );
        let mut reader = pin!(reader);
        let mut reading = None;
        let turn = {
            let mut runner = pin!(self.run_lines(&mut heard));
            loop {
                tokio::select! {
                    result = &mut reader, if reading.is_none() => reading = Some(result?),
                    turn = &mut runner => break turn?,
                }
            }
        };
        let reading = match reading {
            Some(reading) => reading,
            // The rest of the reply no longer matters.
            None => match timeout(TRAILING, reader).await {
                Ok(result) => result?,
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
        while let Some(line) = heard.recv().await {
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
                    self.tell(&text).await?;
                    self.confirmed.push(brief(written));
                    turn.spoken.push(text);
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
                    self.act(&mut turn, update, written).await?;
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
        self.act(turn, update, &drawn).await
    }

    async fn act(
        &mut self,
        turn: &mut Turn,
        update: Update,
        written: &str,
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
        let settle = match &update {
            Update::Ready(Action::Wait(_) | Action::Clear) | Update::SceneDelta { .. } => {
                Duration::ZERO
            }
            Update::SemanticAction { .. } => SETTLE_OPEN,
            _ => SETTLE,
        };
        let line = brief(written);
        let outcome = self.perform(update, places).await?;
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
        turn.settle = settle;
        turn.drew |= draws;
        turn.acted |= !draws;
        self.confirmed.push(match note {
            Some(note) => format!("{line} ({note})"),
            None => line,
        });
        Ok(())
    }

    /// Send one update and wait for its result and the frame after it.
    async fn perform(&mut self, update: Update, places: bool) -> Result<ResultMsg, ModelError> {
        let id = format!("line-{}", self.history.seq + 1);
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
            self.perform(look, false).await?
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
        lines: mpsc::UnboundedSender<Parsed>,
    ) -> Result<Reading, ModelError> {
        let usage = &self.config.usage;
        let mut attempt = 0;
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
            let result = self
                .stream(ctx, prompt, request, &mut parser, started, |line| {
                    count += 1;
                    let _ = lines.send(line);
                })
                .await;
            let error = match result {
                Ok(cut) => {
                    return Ok(Reading {
                        prose: parser.prose,
                        cut,
                    });
                }
                Err(error) if count > 0 => {
                    tracing::warn!("A reply broke off after {count} lines. {}", error.error);
                    return Ok(Reading {
                        prose: vec![],
                        cut: true,
                    });
                }
                Err(error) => error,
            };
            attempt += 1;
            if C::RELAXES && !prompt.relaxed && error.status == Some(400) {
                prompt.relaxed = true;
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
                return Err(error.error);
            };
            let delay = delay.max(error.retry_after.unwrap_or_default());
            if delay > MAX_RETRY_AFTER {
                return Err(error.error);
            }
            tracing::warn!(
                attempt,
                "Model request failed. Trying again. {}",
                error.error
            );
            sleep(delay).await;
        }
    }

    /// Returns whether the reply was cut short.
    async fn stream(
        &self,
        ctx: &Ctx,
        prompt: Prompt<'_>,
        request: &[Value],
        parser: &mut LineParser,
        started: impl Fn(),
        mut line: impl FnMut(Parsed),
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
        let mut read = 0;
        let mut lines = 0;
        while let Some(record) = wire.next().await? {
            if completed {
                continue;
            }
            let absorbed = self.codec.absorb(&mut reply, record)?;
            completed = C::ended(&reply, absorbed);
            let text = C::text(&reply);
            if let Some(from) = after_thoughts(text) {
                let from = from.max(read);
                for parsed in parser.feed(&text[from..]) {
                    if lines == 0 {
                        tracing::debug!(
                            first_line_ms = begun.elapsed().as_millis(),
                            "First command line"
                        );
                    }
                    lines += 1;
                    line(parsed);
                }
                read = text.len();
            }
            if completed && !self.codec.drain_usage() {
                break;
            }
        }
        let answered = !C::text(&reply).trim().is_empty();
        match self.codec.finish(reply, completed, wire.records.done) {
            Ok(_) => {
                for parsed in parser.flush() {
                    line(parsed);
                }
                Ok(false)
            }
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

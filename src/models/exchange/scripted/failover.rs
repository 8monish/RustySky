//! Freefall owns one job. Only an unanswered model request can change routes.
//! No interpreter, transcript, capture or controller is restarted on failover.
use super::*;
use crate::models::brain::{chat::Chat, gemini_http::GeminiHttp, responses::Responses};
use crate::models::exchange::bounded::Settings;
use std::sync::Mutex;

pub(in crate::models) enum Alternative {
    Chat(Chat),
    Gemini(GeminiHttp),
    Responses(Responses),
}

impl Alternative {
    fn settings(&mut self) -> &mut Settings {
        match self {
            Self::Chat(c) => &mut c.config,
            Self::Gemini(c) => &mut c.config,
            Self::Responses(c) => &mut c.config,
        }
    }
}

struct Route {
    name: String,
    label: String,
    provider: Option<Alternative>,
    cooldown: Mutex<Option<(Instant, Reason)>>,
}

#[derive(Clone, Copy)]
enum Reason {
    Billing,
    Daily,
    Rate,
    Unavailable,
    OutputLimit,
    ContextLimit,
}

impl Reason {
    fn label(self) -> &'static str {
        match self {
            Self::Billing => "Credit or billing limit reached",
            Self::Daily => "HTTP 429. Daily quota reached",
            Self::Rate => "HTTP 429. Rate limited",
            Self::Unavailable => "Provider unavailable",
            Self::OutputLimit => "Output stopped early",
            Self::ContextLimit => "Context limit reached",
        }
    }
}

pub(in crate::models::exchange) struct Pool(Vec<Route>);

impl Pool {
    pub(in crate::models::exchange) fn labels(&self) -> Vec<String> {
        self.0.iter().map(|r| r.label.clone()).collect()
    }
}

impl Route {
    fn new(cfg: &Settings) -> Self {
        let name = cfg
            .billing
            .route()
            .map_or("provider", |route| route.provider_name.as_str());
        let model = cfg.model.as_deref().unwrap_or("default");
        Self {
            name: name.to_owned(),
            label: format!("{name}/{model}"),
            provider: None,
            cooldown: Mutex::new(None),
        }
    }

    fn defer(&self, wait: Duration, reason: Reason) -> Instant {
        let until = Instant::now() + wait.min(Duration::from_secs(604800));
        let mut cooldown = self.cooldown.lock().unwrap();
        if cooldown.is_none_or(|(end, _)| end < until) {
            *cooldown = Some((until, reason));
        }
        cooldown.unwrap().0
    }
}

pub(super) struct Plan<'a> {
    pub book: Option<&'a crate::config::sessions::SessionBook>,
    pub chat: &'a crate::config::sessions::Context,
    pub ctx: &'a Ctx,
    pub events: &'a Events<BrainEvent>,
    pub prompt: Prompt<'a>,
    pub context: &'a str,
    pub images: &'a [String],
    pub tx: mpsc::UnboundedSender<String>,
}

impl<C: Codec> Client<C> {
    pub(in crate::models) fn with_fallbacks(mut self, alternatives: Vec<Alternative>) -> Self {
        if self.config.engine != crate::config::Engine::Freefall {
            return self;
        }
        let mut routes = vec![Route::new(&self.config)];
        for mut provider in alternatives {
            let cfg = provider.settings();
            cfg.usage = self.config.usage.clone();
            let mut route = Route::new(cfg);
            route.provider = Some(provider);
            routes.push(route);
        }
        self.pool = Some(Arc::new(Pool(routes)));
        self
    }

    async fn send_plan(&self, plan: &Plan<'_>, has_backups: bool) -> Result<Reading, AttemptError> {
        // Re-encode the exact same plan with the destination's own codec,
        // credential, endpoint and spending meter. Coordinates stay in the
        // space Freefall specified in its prompt for this job.
        let mut request = vec![self.codec.user(plan.context)];
        for image in plan.images {
            self.codec.attach_image(
                &mut request,
                image.clone(),
                &self.config.vision.image_detail,
            )?;
        }
        self.read(
            plan.ctx,
            plan.prompt,
            &request,
            None,
            true,
            (
                Sink::Deltas {
                    tx: plan.tx.clone(),
                    has_backups,
                },
                plan.events,
            ),
        )
        .await
    }

    pub(super) async fn plan(&self, plan: Plan<'_>) -> Result<Reading, ModelError> {
        let Some(pool) = &self.pool else {
            return self
                .send_plan(&plan, false)
                .await
                .map_err(AttemptError::script_failure);
        };
        let pinned = plan.chat.pinned.as_deref();
        if pinned.is_some_and(|id| !pool.0.iter().any(|r| r.label == id)) {
            return Err(ModelError::Config(
                "Pinned model unavailable. Choose Auto or another model.".into(),
            ));
        }
        let has_backups = pinned.is_none() && pool.0.len() > 1;
        let mut reason = Reason::Unavailable;
        let mut tried = false;
        // One short automatic wait is safe before any model text or
        // action. Never keep a stale screenshot pending for a daily reset.
        let mut waited = false;
        loop {
            let mut earliest: Option<Instant> = None;
            let mut too_large = false;
            for route in &pool.0 {
                if pinned.is_some_and(|id| id != route.label) {
                    continue;
                }
                if let Some((until, cause)) = *route.cooldown.lock().unwrap()
                    && until > Instant::now()
                {
                    reason = cause;
                    earliest = Some(earliest.map_or(until, |t| t.min(until)));
                    continue;
                }
                if route.provider.is_some() && pinned.is_none() {
                    plan.events
                        .emit(BrainEvent::Progress(format!(
                            "{} · {}",
                            reason.label(),
                            route.label
                        )))
                        .await?;
                }
                if tried {
                    self.config.usage.record_retry();
                }
                tried = true;
                if let Some(book) = plan.book {
                    book.routed(&route.label);
                }
                let result = match &route.provider {
                    None => self.send_plan(&plan, has_backups).await,
                    Some(Alternative::Gemini(c)) => c.send_plan(&plan, has_backups).await,
                    Some(Alternative::Chat(c)) => c.send_plan(&plan, has_backups).await,
                    Some(Alternative::Responses(c)) => c.send_plan(&plan, has_backups).await,
                };
                let error = match result {
                    Ok(reading) => {
                        // An incomplete stream may already have executed valid
                        // lines. Let Freefall re-plan from the resulting frame
                        // on the next model. Never replay this response.
                        if reading.cut
                            && has_backups
                            && (reading.empty || plan.chat.assignment.is_some())
                        {
                            reason = Reason::OutputLimit;
                            let until = route.defer(Duration::from_secs(30), reason);
                            if reading.empty {
                                earliest = Some(earliest.map_or(until, |t| t.min(until)));
                                continue;
                            }
                        }
                        return Ok(reading);
                    }
                    Err(error) => error,
                };
                if error.context_full {
                    too_large = true;
                    reason = Reason::ContextLimit;
                    continue;
                }
                if !has_backups && (error.tier_unavailable || error.status == Some(402)) {
                    return Err(error.script_failure());
                }
                let delay = match error.retry {
                    _ if error.tier_unavailable => {
                        reason = Reason::Billing;
                        // This condition affects the whole Gemini project.
                        for other in &pool.0 {
                            if other.name == route.name {
                                other.defer(Duration::from_secs(900), reason);
                            }
                        }
                        Duration::from_secs(900)
                    }
                    _ if error.status == Some(402) => {
                        reason = Reason::Billing;
                        Duration::from_secs(300)
                    }
                    Retry::Limited => {
                        reason = if error.daily {
                            Reason::Daily
                        } else {
                            Reason::Rate
                        };
                        error
                            .retry_after
                            .unwrap_or(Duration::from_secs(if error.daily { 3600 } else { 60 }))
                    }
                    _ if has_backups
                        && (matches!(error.retry, Retry::Unavailable | Retry::Unreachable)
                            || matches!(error.error, ModelError::DeadlineExceeded)) =>
                    {
                        reason = Reason::Unavailable;
                        error.retry_after.unwrap_or(Duration::from_secs(15))
                    }
                    _ => return Err(error.script_failure()),
                };
                let until = route.defer(delay.max(Duration::from_secs(1)), reason);
                earliest = Some(earliest.map_or(until, |t| t.min(until)));
            }
            if too_large && earliest.is_none() {
                return Err(ModelError::Config("This request exceeds the available models’ context windows. Shorten the prompt or choose a larger model.".into()));
            }
            let until = earliest.expect("the primary route is always present");
            let delay = until.saturating_duration_since(Instant::now());
            if !waited && delay <= Duration::from_secs(8) && until < plan.ctx.deadline {
                waited = true;
                plan.events
                    .emit(BrainEvent::Progress(
                        "Waiting for a model to become available…".into(),
                    ))
                    .await?;
                tokio::time::sleep_until(until).await;
                continue;
            }
            let seconds = (delay.as_secs_f64().ceil() as u64).max(1);
            let unit = if seconds == 1 { "second" } else { "seconds" };
            if let Some(task) = &plan.chat.assignment {
                task.report(crate::config::sessions::Signal::Cooling(delay));
            }
            let target = if pinned.is_some() {
                "The selected model is cooling down"
            } else {
                "All configured models are cooling down"
            };
            return Err(ModelError::Transport(format!(
                "{}. {target}. Retry available in {seconds} {unit}.",
                reason.label()
            )));
        }
    }
}

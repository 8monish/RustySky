//! Gemini generateContent uses ordered Parts. Replay the model's original
//! parts, including any thought signatures, when returning function results.
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    ModelError, MotorMode, ProfileConfig,
    chat::Call,
    media::Vision,
    tools::strip_additional_properties,
    transport::{AttemptError, Transport, invalid_response},
};
use crate::models::exchange::bounded::{Assistant, Client, Codec, Prompt, Settings};

pub(crate) const OPERATIONAL: bool = true;

pub(in crate::models) type GeminiHttp = Client<Gemini>;
#[derive(Clone)]
pub(in crate::models) struct Gemini;

pub(in crate::models) fn endpoint(base: &str, model: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.ends_with(":generateContent") {
        return base.to_owned();
    }
    let model = model.strip_prefix("models/").unwrap_or(model);
    let version = if base.ends_with("/v1beta") || base.ends_with("/v1") {
        ""
    } else {
        "/v1beta"
    };
    format!("{base}{version}/models/{model}:generateContent")
}

/// The quickest thinking setting that each model family accepts. Every step of
/// a job waits for one reply, so a slow start is felt on each of them.
fn thinking(model: &str) -> Option<Value> {
    let version = model.split_once("gemini-").map_or("", |(_, rest)| rest);
    let mut numbers = version
        .split('-')
        .next()
        .unwrap_or_default()
        .split('.')
        .map(|n| n.parse::<u32>().ok());
    let major = numbers.next().flatten()?;
    let minor = numbers.next().flatten().unwrap_or(0);
    match major {
        4.. => Some(json!({"thinkingLevel":"low"})),
        _ if !model.contains("flash") => None,
        3 if minor >= 8 => Some(json!({"thinkingLevel":"low"})),
        3 => Some(json!({"thinkingLevel":"minimal"})),
        _ => Some(json!({"thinkingBudget":0})),
    }
}

impl GeminiHttp {
    pub(in crate::models) fn new(
        profile: &ProfileConfig,
        key: Option<&str>,
        motor: MotorMode,
        vision: Vision,
    ) -> Result<Self, ModelError> {
        let (codec, transport) = Self::wire(profile, key)?;
        Self::create(codec, transport, profile, motor, vision)
    }

    pub(in crate::models) fn wire(
        profile: &ProfileConfig,
        key: Option<&str>,
    ) -> Result<(Gemini, Transport), ModelError> {
        let model = profile
            .model_id()
            .ok_or_else(|| ModelError::Config("Gemini HTTP requires a model".into()))?;
        let url = endpoint(profile.endpoint_url()?, &model);
        let transport = Transport::new(&url, key, "x-goog-api-key")?;
        Ok((Gemini, transport))
    }
}

#[derive(Default)]
pub(in crate::models) struct Reply {
    text: String,
    calls: Vec<Call>,
    parts: Vec<Value>,
    stopped: bool,
}

impl Codec for Gemini {
    type Reply = Reply;
    const RELAXES: bool = true;

    fn user(&self, text: &str) -> Value {
        json!({"role":"user","parts":[{"text":text}]})
    }
    fn attach_image(&self, turn: &mut Vec<Value>, data: String, _: &str) -> Result<(), ModelError> {
        let last = turn.last_mut().ok_or_else(invalid_response)?;
        last["parts"]
            .as_array_mut()
            .ok_or_else(invalid_response)?
            .push(json!({"inlineData":{"mimeType":"image/jpeg","data":data}}));
        Ok(())
    }

    fn prune_images(&self, turn: &mut [Value]) {
        for item in turn {
            if item["role"] == "user"
                && let Some(parts) = item["parts"].as_array_mut()
            {
                parts.retain(|part| part.get("inlineData").is_none());
            }
        }
    }

    fn answer(&self, call: &Call, result: &Value) -> Value {
        let mut response = json!({"name":call.name,"response":{"result":result}});
        if let Some(id) = &call.extra_content {
            response["id"] = id.clone();
        }
        json!({"functionResponse":response})
    }
    fn answers(&self, parts: Vec<Value>) -> Vec<Value> {
        vec![json!({"role":"user","parts":parts})]
    }

    fn request(
        &self,
        cfg: &Settings,
        mut tools: Vec<Value>,
        prompt: Prompt<'_>,
        history: &[Value],
        turn: &[Value],
    ) -> reqwest::RequestBuilder {
        for tool in &mut tools {
            strip_additional_properties(tool);
        }
        let mut body = json!({"contents":history.iter().chain(turn).collect::<Vec<_>>()});
        if !tools.is_empty() {
            body["tools"] = json!([{"functionDeclarations":tools}]);
        }
        let system: Vec<_> = [prompt.script, prompt.reference]
            .into_iter()
            .filter(|text| !text.is_empty())
            .map(|text| json!({"text":text}))
            .collect();
        if !system.is_empty() {
            body["systemInstruction"] = json!({"parts":system});
        }
        if prompt.script.is_empty() {
            return cfg.transport.post("").json(&body);
        }
        let thinking =
            thinking(cfg.model.as_deref().unwrap_or_default()).filter(|_| !prompt.relaxed);
        // Thinking counts against the output limit. Leave it room unless it is off.
        let quick = thinking
            .as_ref()
            .is_some_and(|t| t["thinkingBudget"] == 0 || t["thinkingLevel"] == "minimal");
        body["generationConfig"] = json!({
            "temperature":0.2,
            "maxOutputTokens": if quick { 2048 } else { 8192 },
        });
        if let Some(thinking) = thinking {
            body["generationConfig"]["thinkingConfig"] = thinking;
        }
        let request = if prompt.buffered {
            cfg.transport.post("")
        } else {
            cfg.transport.gemini_stream()
        };
        request.json(&body)
    }

    fn absorb(&self, reply: &mut Reply, mut record: Value) -> Result<bool, AttemptError> {
        // A stream may end with a chunk that only counts tokens.
        if record.get("candidates").is_none()
            && record.get("promptFeedback").is_none()
            && record.get("usageMetadata").is_some()
        {
            return Ok(false);
        }
        let candidate = record
            .pointer_mut("/candidates/0")
            .ok_or_else(invalid_response)?;
        if let Some(reason) = candidate["finishReason"].as_str()
            && reason != "STOP"
        {
            return Err(ModelError::Protocol("Incomplete Gemini response".into()).into());
        }
        reply.stopped |= candidate["finishReason"] == "STOP";
        if reply.stopped && candidate["content"]["parts"].is_null() {
            return Ok(true);
        }
        let parts = candidate["content"]["parts"]
            .as_array_mut()
            .ok_or_else(invalid_response)?;
        for part in parts.drain(..) {
            if let Some(function) = part.get("functionCall") {
                let id = function.get("id").and_then(Value::as_str);
                reply.calls.push(Call {
                    id: id
                        .map(str::to_owned)
                        .unwrap_or_else(|| Uuid::new_v4().to_string()),
                    name: function["name"]
                        .as_str()
                        .ok_or_else(invalid_response)?
                        .into(),
                    arguments: function
                        .get("args")
                        .map_or_else(|| "{}".into(), Value::to_string),
                    extra_content: id.map(|s| json!(s)),
                });
            } else if part["thought"] != true
                && let Some(text) = part["text"].as_str()
            {
                reply.text.push_str(text);
            }
            reply.parts.push(part);
        }
        Ok(true)
    }

    fn text(reply: &Reply) -> &str {
        &reply.text
    }
    // Every streamed chunk carries text. Only the last one gives a reason.
    fn ended(reply: &Reply, _: bool) -> bool {
        reply.stopped
    }
    fn finish(&self, reply: Reply, completed: bool, _: bool) -> Result<Assistant, ModelError> {
        if !completed || (reply.text.is_empty() && reply.calls.is_empty()) {
            return Err(invalid_response());
        }
        Ok(Assistant {
            text: reply.text,
            calls: reply.calls,
            items: vec![json!({"role":"model","parts":reply.parts})],
        })
    }
}

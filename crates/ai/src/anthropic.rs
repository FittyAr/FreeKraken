//! API de mensajes de Anthropic (`POST /v1/messages`).

use serde_json::{Value, json};

use crate::{AiError, Config, Reply, Request, Result, read_reply, status_error};

const DEFAULT_BASE: &str = "https://api.anthropic.com";
const API_VERSION: &str = "2026-10-21";
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
/// Tope de la respuesta; los textos que se piden son cortos.
const MAX_TOKENS: u32 = 16_000;

/// Modelos que aceptan `output_config.effort`.
fn supports_effort(model: &str) -> bool {
    [
        "claude-opus-5",
        "claude-sonnet-5",
        "claude-haiku-5",
        "claude-fable-",
        "claude-mythos-",
        "claude-opus-4-6",
        "claude-opus-4-7",
        "claude-opus-4-8",
        "claude-sonnet-4-6",
    ]
    .iter()
    .any(|prefix| model.starts_with(prefix))
}

/// Modelos con respaldo en el servidor si un filtro de seguridad rechaza
/// la petición.
fn supports_fallback(model: &str) -> bool {
    [
        "claude-fable-5-2",
        "claude-fable-5-1",
        "claude-opus-5-5",
        "claude-opus-5",
        "claude-sonnet-5-5",
    ]
    .contains(&model)
}

/// Cuerpo de la petición.
pub(crate) fn body(config: &Config, request: &Request) -> Value {
    let mut body = json!({
        "model": config.model,
        "max_tokens": MAX_TOKENS,
        "system": request.system,
        "messages": [{"role": "user", "content": request.user}],
    });
    if supports_effort(&config.model) {
        // Tareas sencillas: poco razonamiento basta.
        body["output_config"] = json!({"effort": "low"});
    }
    if supports_fallback(&config.model) {
        body["fallbacks"] = json!("default");
    }
    body
}

pub(crate) fn send(
    agent: &ureq::Agent,
    config: &Config,
    key: &str,
    request: &Request,
) -> Result<Reply> {
    let base = config
        .base_url
        .as_deref()
        .unwrap_or(DEFAULT_BASE)
        .trim_end_matches('/');
    let mut req = agent
        .post(format!("{base}/v1/messages"))
        .header("x-api-key", key)
        .header("anthropic-version", API_VERSION)
        .header("content-type", "application/json");
    if supports_fallback(&config.model) {
        req = req.header("anthropic-beta", FALLBACK_BETA);
    }
    read_reply(req.send(body(config, request).to_string()))
}

/// Texto de la respuesta: une los bloques `text` (los de razonamiento se
/// ignoran).
pub(crate) fn parse(reply: &Reply) -> Result<String> {
    if !(200..300).contains(&reply.status) {
        return Err(status_error(reply.status, &reply.body));
    }
    let value: Value =
        serde_json::from_str(&reply.body).map_err(|err| AiError::Parse(err.to_string()))?;
    if value.get("stop_reason").and_then(Value::as_str) == Some("refusal") {
        let category = value
            .pointer("/stop_details/category")
            .and_then(Value::as_str)
            .map(str::to_owned);
        return Err(AiError::Refused(category));
    }
    let text: String = value
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect();
    let text = text.trim();
    if text.is_empty() {
        Err(AiError::Empty)
    } else {
        Ok(text.to_owned())
    }
}

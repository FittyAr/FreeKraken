//! API de chat compatible con `OpenAI` (`POST {base}/chat/completions`).

use serde_json::{Value, json};

use crate::{AiError, Config, Reply, Request, Result, read_reply, status_error};

pub(crate) fn body(config: &Config, request: &Request) -> Value {
    json!({
        "model": config.model,
        "messages": [
            {"role": "system", "content": request.system},
            {"role": "user", "content": request.user},
        ],
    })
}

pub(crate) fn send(
    agent: &ureq::Agent,
    config: &Config,
    key: Option<&str>,
    request: &Request,
) -> Result<Reply> {
    let base = config
        .base_url
        .as_deref()
        .ok_or(AiError::MissingBaseUrl)?
        .trim_end_matches('/');
    let mut req = agent
        .post(format!("{base}/chat/completions"))
        .header("content-type", "application/json");
    if let Some(key) = key {
        req = req.header("authorization", format!("Bearer {key}"));
    }
    read_reply(req.send(body(config, request).to_string()))
}

pub(crate) fn parse(reply: &Reply) -> Result<String> {
    if !(200..300).contains(&reply.status) {
        return Err(status_error(reply.status, &reply.body));
    }
    let value: Value =
        serde_json::from_str(&reply.body).map_err(|err| AiError::Parse(err.to_string()))?;
    let choice = value
        .pointer("/choices/0")
        .ok_or_else(|| AiError::Parse("sin opciones".into()))?;
    if choice.get("finish_reason").and_then(Value::as_str) == Some("content_filter") {
        return Err(AiError::Refused(None));
    }
    let text = choice
        .pointer("/message/content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if text.is_empty() {
        Err(AiError::Empty)
    } else {
        Ok(text.to_owned())
    }
}

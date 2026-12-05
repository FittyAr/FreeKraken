use pretty_assertions::assert_eq;
use serde_json::json;

use crate::prompts::{clean_message, commit_message, split_title};
use crate::*;

fn reply(status: u16, body: &serde_json::Value) -> Reply {
    Reply {
        status,
        retry_after: None,
        body: body.to_string(),
    }
}

#[test]
fn config_fills_defaults_and_checks_required_fields() {
    let config = Config::resolve(Provider::Anthropic, Some("  "), None).unwrap();
    assert_eq!(config.model, DEFAULT_ANTHROPIC_MODEL);
    assert_eq!(
        Config::resolve(
            Provider::OpenAiCompatible,
            None,
            Some("http://localhost:11434/v1")
        ),
        Err(AiError::MissingModel)
    );
    assert_eq!(
        Config::resolve(Provider::OpenAiCompatible, Some("llama"), None),
        Err(AiError::MissingBaseUrl)
    );
}

#[test]
fn anthropic_body_uses_low_effort_and_fallbacks_on_current_models() {
    let config = Config::resolve(Provider::Anthropic, None, None).unwrap();
    let body = anthropic::body(&config, &commit_message("diff", "Spanish"));
    assert_eq!(body["model"], "claude-opus-5-5");
    assert_eq!(body["output_config"]["effort"], "low");
    assert_eq!(body["fallbacks"], "default");
    assert_eq!(body["messages"][0]["role"], "user");
    assert!(body.get("thinking").is_none());

    let old = Config::resolve(Provider::Anthropic, Some("claude-haiku-4-5"), None).unwrap();
    let body = anthropic::body(&old, &commit_message("diff", "Spanish"));
    assert!(body.get("output_config").is_none());
    assert!(body.get("fallbacks").is_none());
}

#[test]
fn anthropic_replies_are_parsed() {
    let ok = reply(
        200,
        &json!({"stop_reason": "end_turn", "content": [
            {"type": "thinking", "thinking": ""},
            {"type": "text", "text": "  Añade el README\n"}
        ]}),
    );
    assert_eq!(anthropic::parse(&ok).unwrap(), "Añade el README");

    let refused = reply(
        200,
        &json!({"stop_reason": "refusal", "stop_details": {"category": "cyber"}, "content": []}),
    );
    assert_eq!(
        anthropic::parse(&refused),
        Err(AiError::Refused(Some("cyber".into())))
    );
    let bad_key = reply(401, &json!({"error": {"message": "invalid x-api-key"}}));
    assert_eq!(anthropic::parse(&bad_key), Err(AiError::Unauthorized));
    let overloaded = reply(529, &json!({"error": {"message": "Overloaded"}}));
    let err = anthropic::parse(&overloaded).unwrap_err();
    assert!(err.retryable());
    assert_eq!(
        anthropic::parse(&reply(200, &json!({"content": []}))),
        Err(AiError::Empty)
    );
}

#[test]
fn openai_replies_are_parsed() {
    let ok = reply(
        200,
        &json!({"choices": [{"finish_reason": "stop", "message": {"content": "Fix typo"}}]}),
    );
    assert_eq!(openai::parse(&ok).unwrap(), "Fix typo");
    let filtered = reply(
        200,
        &json!({"choices": [{"finish_reason": "content_filter"}]}),
    );
    assert_eq!(openai::parse(&filtered), Err(AiError::Refused(None)));
    assert_eq!(
        openai::parse(&reply(429, &json!({}))),
        Err(AiError::RateLimited)
    );
}

#[test]
fn oversized_or_empty_input_is_rejected_before_sending() {
    let config = Config::resolve(Provider::Anthropic, None, None).unwrap();
    let huge = commit_message(&"x".repeat(MAX_INPUT_BYTES), "Spanish");
    assert!(matches!(
        complete(&config, Some("key"), &huge),
        Err(AiError::TooLarge { .. })
    ));
    let empty = Request {
        system: "s".into(),
        user: " ".into(),
    };
    assert_eq!(
        complete(&config, Some("key"), &empty),
        Err(AiError::NothingToSend)
    );
    let small = commit_message("diff", "Spanish");
    assert_eq!(complete(&config, None, &small), Err(AiError::MissingKey));
}

#[test]
fn responses_are_cleaned() {
    assert_eq!(clean_message("```text\nFix bug\n```"), "Fix bug");
    assert_eq!(clean_message("  Fix bug  "), "Fix bug");
    assert_eq!(
        split_title("# Nuevo panel\n\nResumen\n- a"),
        ("Nuevo panel".to_owned(), "Resumen\n- a".to_owned())
    );
    assert_eq!(language_name("en-US"), "English");
    assert_eq!(language_name("es"), "Spanish");
}

#[test]
fn memory_keys_round_trip() {
    let keys = MemoryKeys::default();
    assert_eq!(keys.get(Provider::Anthropic).unwrap(), None);
    keys.set(Provider::Anthropic, "sk").unwrap();
    assert_eq!(
        keys.get(Provider::Anthropic).unwrap().as_deref(),
        Some("sk")
    );
    keys.delete(Provider::Anthropic).unwrap();
    assert_eq!(keys.get(Provider::Anthropic).unwrap(), None);
}

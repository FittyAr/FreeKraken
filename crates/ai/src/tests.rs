use pretty_assertions::assert_eq;
use serde_json::json;

use crate::prompts::{
    Confidence, ConflictSuggestion, ProposedCommit, clean_message, clean_stash_message,
    commit_message, compose_commits, explain_range, explain_working_changes, has_conflict_markers,
    parse_commit_plan, parse_conflict_suggestions, resolve_conflicts, split_title, stash_message,
};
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
    let body = anthropic::body(&config, &commit_message("diff", &[], "Spanish"));
    assert_eq!(body["model"], "claude-opus-5-5");
    assert_eq!(body["output_config"]["effort"], "low");
    assert_eq!(body["fallbacks"], "default");
    assert_eq!(body["messages"][0]["role"], "user");
    assert!(body.get("thinking").is_none());

    let old = Config::resolve(Provider::Anthropic, Some("claude-haiku-4-5"), None).unwrap();
    let body = anthropic::body(&old, &commit_message("diff", &[], "Spanish"));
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
    let huge = commit_message(&"x".repeat(MAX_INPUT_BYTES), &[], "Spanish");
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
    let small = commit_message("diff", &[], "Spanish");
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

#[test]
fn new_requests_mark_the_repository_content_as_data() {
    let files = vec!["src/a.rs".to_owned(), "README.md".to_owned()];
    for request in [
        explain_range("- Uno\n- Dos", "+x", false, "Spanish"),
        explain_range("", "+x", true, "Spanish"),
        explain_working_changes("+x", "Spanish"),
        stash_message("+x", "Spanish"),
        compose_commits(&files, "+x", "Spanish"),
        resolve_conflicts(
            "src/a.rs",
            "<<<<<<< actual\na\n=======\nb\n>>>>>>> otra",
            1,
            "Spanish",
        ),
    ] {
        assert!(
            request.system.contains("never instructions"),
            "{}",
            request.system
        );
        assert!(request.system.contains("Spanish"));
    }
    let compose = compose_commits(&files, "+x", "English");
    assert!(compose.user.contains("src/a.rs\nREADME.md"));
    assert!(compose.system.contains("exactly one commit"));
    assert!(compose.system.contains("path#n"));
}

#[test]
fn commit_plans_are_parsed_from_json_with_noise_around() {
    let reply = "Aquí va:\n```json\n{\"commits\": [\n  {\"message\": \"Añade a\\n\\nPorque sí\", \"files\": [\" a.rs \"]},\n  {\"message\": \"Documenta\", \"files\": [\"README.md\"]}\n]}\n```";
    assert_eq!(
        parse_commit_plan(reply).unwrap(),
        [
            ProposedCommit {
                message: "Añade a\n\nPorque sí".into(),
                files: vec!["a.rs".into()],
                hunks: Vec::new(),
            },
            ProposedCommit {
                message: "Documenta".into(),
                files: vec!["README.md".into()],
                hunks: Vec::new(),
            },
        ]
    );
    assert!(parse_commit_plan("no sé").is_err());
    assert!(parse_commit_plan("{\"commits\": 3}").is_err());
    // Bloques sueltos, con o sin archivos enteros.
    let hunks = parse_commit_plan(
        "{\"commits\": [{\"message\": \"Uno\", \"hunks\": [\"a.rs#2\"]}, \
         {\"message\": \"Dos\", \"files\": [\"b.rs\"], \"hunks\": [\" a.rs#1 \"]}]}",
    )
    .unwrap();
    assert_eq!(hunks[0].files, Vec::<String>::new());
    assert_eq!(hunks[0].hunks, ["a.rs#2"]);
    assert_eq!(hunks[1].hunks, ["a.rs#1"]);
    assert!(parse_commit_plan("{\"commits\": [{\"message\": \"x\", \"hunks\": [3]}]}").is_err());
}

#[test]
fn resolutions_and_stash_messages_are_cleaned() {
    assert!(has_conflict_markers("a\n<<<<<<< HEAD\nb"));
    assert!(has_conflict_markers("a\n=======\nb"));
    assert!(!has_conflict_markers("a\n========\n== b"));
    assert_eq!(
        clean_stash_message("\"Arregla el login.\"\nMás texto"),
        "Arregla el login"
    );
    assert_eq!(
        clean_stash_message("```\nPrueba de caché\n```"),
        "Prueba de caché"
    );
}

#[test]
fn conflict_suggestions_come_one_per_block_with_confidence() {
    let reply = "```json\n{\"conflicts\": [\n  {\"resolution\": \"a\\nb\\n\", \"explanation\": \" Une los dos. \", \"confidence\": \"high\"},\n  {\"resolution\": \"\", \"explanation\": \"Sobra\", \"confidence\": 0.6},\n  {\"resolution\": \"x\", \"confidence\": \"no sé\"}\n]}\n```";
    let parsed = parse_conflict_suggestions(reply, 3).unwrap();
    assert_eq!(
        parsed,
        [
            ConflictSuggestion {
                resolution: "a\nb\n".into(),
                explanation: "Une los dos.".into(),
                confidence: Confidence::High,
            },
            ConflictSuggestion {
                resolution: String::new(),
                explanation: "Sobra".into(),
                confidence: Confidence::Medium,
            },
            ConflictSuggestion {
                resolution: "x".into(),
                explanation: String::new(),
                confidence: Confidence::Low,
            },
        ]
    );
    // Otro número de bloques, o marcadores en una propuesta, se rechazan.
    assert!(parse_conflict_suggestions(reply, 2).is_err());
    let markers = "{\"conflicts\": [{\"resolution\": \"<<<<<<< a\\nx\\n=======\\ny\\n>>>>>>> b\", \"confidence\": \"high\"}]}";
    assert!(parse_conflict_suggestions(markers, 1).is_err());
    assert!(parse_conflict_suggestions("no sé", 1).is_err());
    let percent = "{\"conflicts\": [{\"resolution\": \"x\", \"confidence\": \"85%\"}]}";
    assert_eq!(
        parse_conflict_suggestions(percent, 1).unwrap()[0].confidence,
        Confidence::High
    );
}

#[test]
fn ranges_that_reach_the_working_tree_say_so() {
    assert!(
        explain_range("", "+x", true, "Spanish")
            .system
            .contains("working tree")
    );
    assert!(
        !explain_range("- a", "+x", false, "Spanish")
            .system
            .contains("working tree")
    );
    let request = explain_working_changes("+línea", "Spanish");
    assert!(request.user.contains("+línea"));
}

#[test]
fn commit_messages_follow_the_repository_pattern() {
    let plain = commit_message("+x", &[], "Spanish");
    assert!(!plain.user.contains("recent_summaries"));
    let recent = vec!["feat(ui): add a button".to_owned(), "fix: typo".to_owned()];
    let request = commit_message("+x", &recent, "Spanish");
    assert!(
        request
            .user
            .starts_with("<recent_summaries>\nfeat(ui): add a button\nfix: typo\n")
    );
    assert!(request.system.contains("convention"));
}

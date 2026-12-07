//! El plugin de ejemplo del registro (`examples/plugins/conventional-commits`)
//! pasa `check` y hace lo que promete.

use std::collections::BTreeMap;
use std::path::PathBuf;

use pretty_assertions::assert_eq;
use serde_json::json;

use crate::call::{Call, CallContext, ColumnCommit, Reply};
use crate::manifest::{Hook, Manifest};
use crate::panel::PanelEvent;
use crate::permission::Policy;
use crate::runtime::{Limits, Runtime, Setup};
use crate::texts::Texts;

fn example_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins/conventional-commits")
}

fn runtime(mode: &str) -> Runtime {
    let dir = example_dir();
    let manifest = Manifest::load(&dir).unwrap();
    let stored = BTreeMap::from([("mode".to_owned(), toml::Value::String(mode.into()))]);
    let setup = Setup {
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        dir: dir.clone(),
        policy: Policy {
            granted: manifest
                .permissions
                .iter()
                .map(|p| p.parse().unwrap())
                .collect(),
            ..Policy::default()
        },
        texts: Texts::load(&dir, &manifest),
        locale: "en".into(),
        settings: crate::settings::resolve(&manifest.settings, &stored),
        panels: manifest.panels.iter().map(|p| p.id.clone()).collect(),
        limits: Limits::default(),
        events: None,
    };
    Runtime::load(setup).unwrap()
}

fn before_commit(runtime: &Runtime, message: &str) -> Reply {
    let call = Call::Hook {
        hook: Hook::BeforeCommit,
        data: json!({ "message": message }),
    };
    runtime.call(&call, &CallContext::default()).unwrap()
}

#[test]
fn the_example_passes_check() {
    let report = crate::devtools::check(&example_dir());
    assert_eq!(report.errors, Vec::<String>::new());
    assert_eq!(report.warnings, Vec::<String>::new());
}

#[test]
fn block_mode_vetoes_unconventional_messages() {
    let runtime = runtime("block");
    assert_eq!(
        before_commit(&runtime, "fix(api): retry once"),
        Reply::Veto(None)
    );
    assert_eq!(
        before_commit(&runtime, "feat!: new format"),
        Reply::Veto(None)
    );
    assert_eq!(
        before_commit(&runtime, "Merge branch 'x'"),
        Reply::Veto(None)
    );
    let Reply::Veto(Some(reason)) = before_commit(&runtime, "arreglos varios") else {
        panic!("debería cancelar el commit");
    };
    assert!(reason.contains("feat, fix"), "{reason}");
    // Un tipo que no está en la lista tampoco vale.
    assert!(matches!(
        before_commit(&runtime, "wip: algo"),
        Reply::Veto(Some(_))
    ));
}

#[test]
fn warn_mode_lets_the_commit_through() {
    assert_eq!(before_commit(&runtime("warn"), "algo"), Reply::Veto(None));
}

#[test]
fn the_message_is_guessed_from_the_staged_files() {
    let runtime = runtime("warn");
    let ask = |message: &str, staged: &[&str]| {
        let call = Call::CommitMessage {
            data: json!({ "message": message, "staged": staged, "unstaged": [] }),
        };
        runtime.call(&call, &CallContext::default()).unwrap()
    };
    assert_eq!(
        ask("", &["docs/guide.md", "docs/api.md"]),
        Reply::Message(Some("docs(docs): update 2 files".into()))
    );
    assert_eq!(
        ask("handle empty input\n\nDetails.", &["src/parse.rs"]),
        Reply::Message(Some("feat(src): handle empty input\n\nDetails.".into()))
    );
    assert_eq!(
        ask("", &["Cargo.lock"]),
        Reply::Message(Some("build: update Cargo.lock".into()))
    );
    // Si ya sigue el formato no propone nada.
    assert_eq!(ask("fix: ok", &["a.rs"]), Reply::Message(None));
}

#[test]
fn the_column_shows_the_type() {
    let commits = ["feat(ui): x", "fix!: y", "otra cosa"]
        .iter()
        .enumerate()
        .map(|(ix, summary)| ColumnCommit {
            oid: format!("{ix}"),
            summary: (*summary).to_owned(),
            author: "a".into(),
        })
        .collect();
    let call = Call::Column {
        id: "type".into(),
        commits,
    };
    let reply = runtime("warn")
        .call(&call, &CallContext::default())
        .unwrap();
    let expected = BTreeMap::from([
        ("0".to_owned(), "feat".to_owned()),
        ("1".into(), "fix!".into()),
    ]);
    assert_eq!(reply, Reply::Cells(expected));
}

#[test]
fn the_form_builds_the_message() {
    let runtime = runtime("warn");
    let render = runtime
        .call(
            &Call::PanelRender {
                id: "compose".into(),
            },
            &CallContext::default(),
        )
        .unwrap();
    assert!(matches!(render, Reply::Panel(Some(_))));
    let submit = |description: &str| {
        let values = BTreeMap::from([
            ("type".to_owned(), json!("fix")),
            ("scope".to_owned(), json!("api")),
            ("description".to_owned(), json!(description)),
            ("body".to_owned(), json!("")),
            ("breaking".to_owned(), json!(true)),
        ]);
        let call = Call::PanelEvent {
            id: "compose".into(),
            event: PanelEvent::Submit {
                form: "message".into(),
                values,
            },
        };
        let Reply::Panel(Some(panel)) = runtime.call(&call, &CallContext::default()).unwrap()
        else {
            panic!("debería devolver un panel");
        };
        serde_json::to_string(&panel).unwrap()
    };
    assert!(submit("no retry").contains("fix(api)!: no retry"));
    assert!(submit("  ").contains("cannot be empty"));
}

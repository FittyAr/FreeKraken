//! El credential helper propio con el `git` de verdad (AUTH-01): git lo
//! lanza como `credential.helper`, el helper consulta al servidor de la app
//! (aquí, un hilo) y git usa o descarta lo que responde. Sin red: se usan
//! `git credential fill` y `git credential reject`.

#![allow(clippy::unwrap_used, reason = "tests")]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use freekraken_askpass::{AskpassServer, Purpose, helper::helper_config};
use pretty_assertions::assert_eq;

fn program() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_freekraken-askpass-test"))
}

/// `git credential <action>` con el helper propio y la entrada `input`.
fn credential(server: &AskpassServer, home: &Path, action: &str, input: &str) -> String {
    let global = home.join("gitconfig");
    std::fs::write(&global, "").unwrap();
    let mut child = Command::new("git")
        .args([
            "-c",
            &format!("credential.helper={}", helper_config(&program())),
        ])
        .args(["credential", action])
        .envs(server.env())
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", &global)
        .env("GIT_TERMINAL_PROMPT", "0")
        // Sin askpass: si el helper no responde, `fill` falla.
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn git_gets_saved_answers_and_reports_rejected_ones() {
    let log: Arc<Mutex<Vec<(Purpose, String)>>> = Arc::default();
    let seen = log.clone();
    let server = AskpassServer::start(program(), move |request| {
        seen.lock()
            .unwrap()
            .push((request.purpose, request.prompt.clone()));
        let answer = match (request.purpose, request.prompt.as_str()) {
            (Purpose::Lookup, "Username for 'https://git.test': ") => Some("ana".to_owned()),
            (Purpose::Lookup, "Password for 'https://ana@git.test': ") => Some("s3".to_owned()),
            _ => None,
        };
        request.answer(answer);
    })
    .unwrap();
    let home = tempfile::tempdir().unwrap();

    let filled = credential(
        &server,
        home.path(),
        "fill",
        "protocol=https\nhost=git.test\n\n",
    );
    assert!(filled.contains("username=ana\n"), "{filled}");
    assert!(filled.contains("password=s3\n"), "{filled}");

    // Lo que no se sabe no se inventa: git se queda sin respuesta.
    log.lock().unwrap().clear();
    let unknown = credential(
        &server,
        home.path(),
        "fill",
        "protocol=https\nhost=otro.test\n\n",
    );
    assert!(!unknown.contains("password="), "{unknown}");
    assert!(
        log.lock()
            .unwrap()
            .iter()
            .all(|(purpose, _)| *purpose == Purpose::Lookup)
    );

    log.lock().unwrap().clear();
    credential(
        &server,
        home.path(),
        "reject",
        "protocol=https\nhost=git.test\nusername=ana\npassword=s3\n\n",
    );
    assert_eq!(
        *log.lock().unwrap(),
        [
            (
                Purpose::Reject,
                "Username for 'https://git.test': ".to_owned()
            ),
            (
                Purpose::Reject,
                "Password for 'https://ana@git.test': ".to_owned()
            ),
        ]
    );
}

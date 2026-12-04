//! Registro de auditoría.
//!
//! Se escribe con llamadas explícitas (no a través de filtros de `tracing`)
//! para que ninguna configuración de logs pueda descartar una entrada.

use std::sync::Arc;

use freekraken_db::Database;
pub use freekraken_db::audit::{NewAudit, Origin};

/// Escribe entradas en `audit_log`.
#[derive(Clone)]
pub struct Auditor {
    db: Arc<Database>,
}

impl std::fmt::Debug for Auditor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Auditor").finish_non_exhaustive()
    }
}

impl Auditor {
    pub fn new(db: Arc<Database>) -> Self {
        Self { db }
    }

    /// Registra una operación. El comando se redacta antes de guardarlo.
    pub fn record(&self, mut entry: NewAudit) {
        if entry.at_ms == 0 {
            entry.at_ms = freekraken_db::now_ms();
        }
        entry.command = entry.command.map(|c| redact(&c));
        if let Err(err) = freekraken_db::audit::insert(&self.db, &entry) {
            tracing::error!(%err, operation = %entry.operation, "no se pudo escribir la auditoría");
        }
    }
}

/// Une argumentos de un comando en una sola línea redactada.
pub fn redact_args<S: AsRef<str>>(args: &[S]) -> String {
    let joined = args
        .iter()
        .map(|a| {
            let a = a.as_ref();
            if a.is_empty() || a.contains(char::is_whitespace) {
                format!("'{a}'")
            } else {
                a.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    redact(&joined)
}

/// Quita credenciales de un texto:
/// - `scheme://usuario:clave@host` → `scheme://***@host`
/// - cabeceras `Authorization: …` → `Authorization: ***`
/// - parámetros `token=`, `password=`, `access_token=` → `***`
pub fn redact(text: &str) -> String {
    let text = redact_url_userinfo(text);
    let text = redact_after(&text, "Authorization:", |c| {
        c == '\'' || c == '"' || c == '\n'
    });
    let text = redact_after(&text, "authorization:", |c| {
        c == '\'' || c == '"' || c == '\n'
    });
    let mut out = text;
    for key in ["access_token=", "token=", "password=", "passwd="] {
        out = redact_after(&out, key, |c| c.is_whitespace() || c == '&' || c == '\'');
    }
    out
}

fn redact_url_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find("://") {
        let (head, tail) = rest.split_at(pos + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c == '/' || c.is_whitespace() || c == '\'' || c == '"')
            .unwrap_or(tail.len());
        let authority = &tail[..end];
        if let Some(at) = authority.rfind('@') {
            out.push_str("***");
            out.push_str(&authority[at..]);
        } else {
            out.push_str(authority);
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn redact_after(text: &str, marker: &str, stop: impl Fn(char) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(marker) {
        let (head, tail) = rest.split_at(pos + marker.len());
        out.push_str(head);
        let value_start = tail.len() - tail.trim_start_matches(' ').len();
        out.push_str(&tail[..value_start]);
        let value = &tail[value_start..];
        let end = value.find(&stop).unwrap_or(value.len());
        if end > 0 {
            out.push_str("***");
        }
        rest = &value[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case(
        "git push https://ana:s3cr3t@github.com/o/r.git main",
        "git push https://***@github.com/o/r.git main"
    )]
    #[case(
        "git fetch https://x-access-token:ghp_abc@host/r",
        "git fetch https://***@host/r"
    )]
    #[case(
        "git clone ssh://git@host:22/r.git",
        "git clone ssh://***@host:22/r.git"
    )]
    #[case("git fetch https://host/r.git", "git fetch https://host/r.git")]
    #[case(
        "-c 'http.extraHeader=Authorization: Bearer abc123' fetch",
        "-c 'http.extraHeader=Authorization: ***' fetch"
    )]
    #[case(
        "curl https://api/x?access_token=abc&y=1",
        "curl https://api/x?access_token=***&y=1"
    )]
    #[case("login password=hunter2 user", "login password=*** user")]
    fn redacts_credentials(#[case] input: &str, #[case] expected: &str) {
        assert_eq!(redact(input), expected);
    }

    #[test]
    fn redacts_and_quotes_args() {
        let line = redact_args(&["git", "commit", "-m", "mensaje con espacios", ""]);
        assert_eq!(line, "git commit -m 'mensaje con espacios' ''");
    }

    #[test]
    fn auditor_writes_redacted_command() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let auditor = Auditor::new(db.clone());
        auditor.record(NewAudit {
            origin: Some(Origin::User),
            operation: "push".into(),
            command: Some("git push https://u:p@host/r.git".into()),
            exit_code: Some(0),
            ..NewAudit::default()
        });

        let stored = freekraken_db::audit::latest(&db, 1).unwrap().remove(0);
        assert_eq!(
            stored.command.as_deref(),
            Some("git push https://***@host/r.git")
        );
        assert_eq!(stored.origin, "user");
        assert!(stored.at_ms > 0);
    }
}

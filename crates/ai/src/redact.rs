//! Redacción de secretos antes de enviar texto al proveedor (AI-07).
//!
//! Busca los formatos de secreto más comunes (claves privadas, tokens de
//! los servicios conocidos, JWT, cadenas de conexión con contraseña y
//! asignaciones del estilo `password = …`) y los sustituye por marcas
//! numeradas (`[REDACTED-1]`, el mismo número para el mismo secreto). Los
//! secretos quedan en el equipo; [`Redacted::restore`] los devuelve a una
//! respuesta que deba escribirse en disco (la resolución de un conflicto).
//! No es infalible: es una red de seguridad, no un permiso para enviar
//! archivos con secretos.

use std::sync::LazyLock;

use regex::Regex;

/// Comienzo de la marca que sustituye a cada secreto.
const MARK: &str = "[REDACTED";

/// Texto ya redactado y los secretos que se taparon (no salen del equipo).
#[derive(Clone, PartialEq, Eq)]
pub struct Redacted {
    pub text: String,
    /// Veces que se tapó un secreto.
    pub count: usize,
    secrets: Vec<String>,
}

impl std::fmt::Debug for Redacted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Redacted")
            .field("text", &self.text)
            .field("count", &self.count)
            .finish_non_exhaustive()
    }
}

impl Redacted {
    /// Devuelve a `answer` los secretos que se taparon.
    #[must_use]
    pub fn restore(&self, answer: &str) -> String {
        // Del número más alto al más bajo: `[REDACTED-1]` no pisa a `-10`.
        self.secrets
            .iter()
            .enumerate()
            .rev()
            .fold(answer.to_owned(), |text, (ix, secret)| {
                text.replace(&marker(ix), secret)
            })
    }
}

fn marker(ix: usize) -> String {
    format!("{MARK}-{}]", ix + 1)
}

/// Guarda `secret` y devuelve su marca.
fn mark(secrets: &mut Vec<String>, secret: &str) -> String {
    let ix = secrets.iter().position(|s| s == secret).unwrap_or_else(|| {
        secrets.push(secret.to_owned());
        secrets.len() - 1
    });
    marker(ix)
}

/// Patrones que se tapan enteros.
static WHOLE: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        // Claves privadas PEM/OpenSSH (el bloque completo).
        r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----",
        // AWS.
        r"\b(?:AKIA|ASIA|AGPA|AIDA|AROA|ANPA)[0-9A-Z]{16}\b",
        // GitHub (clásicos y de grano fino).
        r"\bgh[pousr]_[A-Za-z0-9]{30,}\b",
        r"\bgithub_pat_[A-Za-z0-9_]{40,}\b",
        // GitLab.
        r"\bglpat-[A-Za-z0-9_\-]{20,}\b",
        // Slack.
        r"\bxox[abposr]-[A-Za-z0-9\-]{10,}\b",
        // Stripe.
        r"\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}\b",
        // Google.
        r"\bAIza[0-9A-Za-z_\-]{35}\b",
        // Claves de API de proveedores de IA.
        r"\bsk-(?:ant-|proj-)?[A-Za-z0-9_\-]{20,}\b",
        // JWT.
        r"\beyJ[A-Za-z0-9_\-]{8,}\.eyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}\b",
    ]
    .iter()
    .map(|p| Regex::new(p).expect("patrón válido"))
    .collect()
});

/// Contraseña dentro de una URL (`esquema://usuario:contraseña@host`): se
/// tapa solo la contraseña.
static URL_PASSWORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?P<pre>[a-zA-Z][a-zA-Z0-9+.\-]*://[^\s:/@]+:)(?P<secret>[^\s@/]+)(?P<post>@)")
        .expect("patrón válido")
});

/// `clave = valor` con un nombre que suena a secreto: se tapa el valor.
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(?P<pre>\b[\w.\-]*(?:password|passwd|pwd|secret|token|api[_\-]?key|access[_\-]?key|private[_\-]?key|client[_\-]?secret|auth)[\w.\-]*["']?\s*[:=]\s*["']?)(?P<secret>[A-Za-z0-9_\-+/=.~!#%^*@:]{6,})"#,
    )
    .expect("patrón válido")
});

/// Si el valor de una asignación parece un secreto y no código: no lo son
/// una marca ya puesta, una variable (`$X`), una expresión con puntos
/// (`self.token`), un tipo (`String`) ni los literales habituales.
fn looks_secret(value: &str) -> bool {
    let identifier = |part: &str| {
        part.chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
            && part.chars().all(|c| c.is_alphanumeric() || c == '_')
    };
    let dotted = value.contains('.') && value.split('.').all(identifier);
    let path = value.contains("::") && value.split("::").all(identifier);
    let type_name = value.starts_with(|c: char| c.is_ascii_uppercase())
        && value.chars().all(char::is_alphabetic);
    let literal = [
        "true",
        "false",
        "null",
        "none",
        "undefined",
        "required",
        "optional",
    ]
    .contains(&value.to_lowercase().as_str());
    !(value.starts_with(MARK) || value.starts_with('$') || dotted || path || type_name || literal)
}

/// Tapa los secretos de `text`.
#[must_use]
pub fn redact_secrets(text: &str) -> Redacted {
    let mut count = 0;
    let mut secrets = Vec::new();
    let mut out = text.to_owned();
    for pattern in WHOLE.iter() {
        let replaced = pattern.replace_all(&out, |caps: &regex::Captures<'_>| {
            count += 1;
            mark(&mut secrets, &caps[0])
        });
        out = replaced.into_owned();
    }
    for pattern in [&*URL_PASSWORD, &*ASSIGNMENT] {
        let replaced = pattern.replace_all(&out, |caps: &regex::Captures<'_>| {
            let secret = &caps["secret"];
            if !looks_secret(secret) {
                return caps[0].to_owned();
            }
            count += 1;
            let post = caps.name("post").map_or("", |m| m.as_str());
            format!("{}{}{post}", &caps["pre"], mark(&mut secrets, secret))
        });
        out = replaced.into_owned();
    }
    Redacted {
        text: out,
        count,
        secrets,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn known_token_formats_are_hidden() {
        let text = "\
+AWS_KEY=AKIAIOSFODNN7EXAMPLE
+gh = \"ghp_abcdefghijklmnopqrstuvwxyz0123456789\"
+jwt: eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U
+url = https://ana:hunter2secret@example.com/repo.git
";
        let redacted = redact_secrets(text);
        for secret in [
            "AKIAIOSFODNN7EXAMPLE",
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "eyJhbGciOiJIUzI1NiJ9",
            "hunter2secret",
        ] {
            assert!(!redacted.text.contains(secret), "{secret}");
        }
        assert_eq!(redacted.count, 4);
        assert!(
            redacted
                .text
                .contains("https://ana:[REDACTED-4]@example.com")
        );
        // La respuesta recupera los secretos sin que hayan salido.
        assert_eq!(redacted.restore(&redacted.text), text);
    }

    #[test]
    fn the_same_secret_gets_the_same_mark() {
        let text = "a = ghp_abcdefghijklmnopqrstuvwxyz0123456789\nb = ghp_abcdefghijklmnopqrstuvwxyz0123456789";
        let redacted = redact_secrets(text);
        assert_eq!(redacted.text, "a = [REDACTED-1]\nb = [REDACTED-1]");
        assert_eq!(redacted.count, 2);
        assert!(!format!("{redacted:?}").contains("ghp_"));
    }

    #[test]
    fn private_keys_and_assignments_are_hidden() {
        let text = "\
-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAA
-----END OPENSSH PRIVATE KEY-----
DB_PASSWORD=supersecreta
client_secret: 'abc123def456'
password = $FROM_ENV
";
        let redacted = redact_secrets(text);
        assert!(!redacted.text.contains("b3BlbnNzaC1rZXktdjEAAAAA"));
        assert!(redacted.text.contains("DB_PASSWORD=[REDACTED-2]"));
        assert!(redacted.text.contains("client_secret: '[REDACTED-3]'"));
        // Una referencia a una variable no es un secreto.
        assert!(redacted.text.contains("password = $FROM_ENV"));
        assert_eq!(redacted.count, 3);
    }

    #[test]
    fn ordinary_code_is_left_alone() {
        let text = "fn token_count(tokens: &[Token]) -> usize { tokens.len() }\n\
                    let key = map.get(k);\n\
                    struct Login { password: String, token: Option<String> }\n\
                    let token = self.token.clone();\n\
                    secret: true";
        let redacted = redact_secrets(text);
        assert_eq!(redacted.text, text);
        assert_eq!(redacted.count, 0);
    }
}

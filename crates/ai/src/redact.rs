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

/// Comienzo de una clave privada: en un diff, el bloque va por líneas.
static PRIVATE_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----").expect("patrón válido")
});

/// Archivo que suele guardar secretos por su nombre: variables de entorno,
/// claves y almacenes de certificados. Las plantillas (`.env.example`) no
/// cuentan.
pub fn is_sensitive_file(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let name = name.to_lowercase();
    let template = ["example", "sample", "template", "dist", "defaults"]
        .iter()
        .any(|word| name.contains(word));
    let known = [
        "id_rsa",
        "id_dsa",
        "id_ecdsa",
        "id_ed25519",
        ".netrc",
        ".pypirc",
        ".git-credentials",
    ]
    .contains(&name.as_str());
    let store = name.rsplit_once('.').is_some_and(|(_, ext)| {
        [
            "env", "pem", "key", "p12", "pfx", "jks", "keystore", "kdbx", "ppk",
        ]
        .contains(&ext)
    });
    !template && (name.starts_with(".env.") || known || store)
}

/// Si una línea de texto lleva un token o una clave privada reconocible.
/// No mira las asignaciones del estilo `password = …`, que dan muchas
/// falsas alarmas.
pub fn has_secret(line: &str) -> bool {
    PRIVATE_KEY.is_match(line) || WHOLE.iter().any(|p| p.is_match(line))
}

/// Trozos de un diff de git, uno por archivo, con la ruta nueva de cada uno.
fn diff_files(diff: &str) -> Vec<(&str, &str)> {
    let starts: Vec<usize> = diff
        .match_indices("diff --git ")
        .map(|(ix, _)| ix)
        .filter(|ix| *ix == 0 || diff.as_bytes()[ix - 1] == b'\n')
        .collect();
    starts
        .iter()
        .enumerate()
        .map(|(n, &start)| {
            let part = &diff[start..starts.get(n + 1).copied().unwrap_or(diff.len())];
            let header = part.lines().next().unwrap_or_default();
            let path = header
                .rsplit_once(" b/")
                .map_or("", |(_, path)| path.trim_end_matches('"'));
            (path, part)
        })
        .collect()
}

/// Archivos de un diff que añaden un secreto o que suelen guardarlos.
pub fn files_with_secrets(diff: &str) -> Vec<String> {
    diff_files(diff)
        .into_iter()
        .filter(|(path, part)| {
            let added = |line: &&str| line.starts_with('+') && !line.starts_with("+++");
            let mut added = part.lines().filter(added).peekable();
            added.peek().is_some() && (is_sensitive_file(path) || added.any(has_secret))
        })
        .map(|(path, _)| path.to_owned())
        .collect()
}

/// El diff sin el contenido de los archivos que suelen guardar secretos:
/// queda que cambiaron, no qué dicen.
#[must_use]
pub fn omit_sensitive_files(text: &str) -> String {
    let mut out = text.to_owned();
    for (path, part) in diff_files(text) {
        if is_sensitive_file(path)
            && let Some(hunks) = part.find("\n@@")
        {
            // Lo que va detrás del diff (otra sección del mensaje) se queda.
            let body_end = part[hunks + 1..]
                .split_inclusive('\n')
                .take_while(|line| line.starts_with(['@', '+', '-', ' ', '\\']))
                .map(str::len)
                .sum::<usize>();
            let body = &part[hunks + 1..hunks + 1 + body_end];
            out = out.replacen(body, "[contents omitted: sensitive file]\n", 1);
        }
    }
    out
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
    fn sensitive_files_are_found_and_left_out() {
        for path in [".env", "app/.env.local", "certs/server.PEM", "id_ed25519"] {
            assert!(is_sensitive_file(path), "{path}");
        }
        for path in [
            ".env.example",
            "src/environment.rs",
            "keymap.toml",
            "id_rsa.pub",
        ] {
            assert!(!is_sensitive_file(path), "{path}");
        }
        let diff = "\
diff --git a/.env b/.env
--- a/.env
+++ b/.env
@@ -1 +1 @@
-CLAVE=uno
+CLAVE=dos
diff --git a/src/a.rs b/src/a.rs
--- a/src/a.rs
+++ b/src/a.rs
@@ -1 +1,2 @@
 fn a() {}
+const T: &str = \"ghp_abcdefghijklmnopqrstuvwxyz0123456789\";
diff --git a/b.rs b/b.rs
--- a/b.rs
+++ b/b.rs
@@ -1 +1 @@
-let t = \"ghp_abcdefghijklmnopqrstuvwxyz0123456789\";
+let password = leer_clave();
";
        // Quitar un secreto no es añadirlo.
        assert_eq!(files_with_secrets(diff), [".env", "src/a.rs"]);
        let sent = omit_sensitive_files(&format!("{diff}\nUntracked files:\nx"));
        assert!(!sent.contains("CLAVE="), "{sent}");
        assert!(sent.contains("diff --git a/.env b/.env"));
        assert!(sent.contains("leer_clave()") && sent.ends_with("Untracked files:\nx"));
        assert_eq!(omit_sensitive_files("nada"), "nada");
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

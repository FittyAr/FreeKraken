//! Rechazos de `git push` que explica el proveedor: secretos bloqueados
//! por su protección de push y falta de permiso de escritura. Se leen del
//! texto que el servidor devuelve (líneas `remote:`), que no se traduce.

/// Un secreto que el proveedor bloqueó.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockedSecret {
    /// Tipo de secreto según el proveedor (`GitHub Personal Access Token`).
    pub kind: String,
    /// Dónde aparece: `commit ruta:línea`.
    pub locations: Vec<String>,
    /// Página del proveedor para permitir este secreto, si la ofrece.
    pub allow_url: Option<String>,
}

/// Push rechazado por la protección de secretos del proveedor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PushProtection {
    pub secrets: Vec<BlockedSecret>,
    /// Guía del proveedor para resolver el bloqueo.
    pub help_url: Option<String>,
    /// El proveedor permite saltarse la protección desde el mensaje del
    /// commit o con una opción de push (GitLab), en lugar de una página.
    pub skip_by_message: bool,
}

/// Líneas que manda el servidor, sin el prefijo `remote:`.
fn remote_lines(error: &str) -> impl Iterator<Item = &str> {
    error.lines().map(|line| {
        line.trim_start()
            .strip_prefix("remote:")
            .unwrap_or(line)
            .trim()
    })
}

/// Si el push lo rechazó la protección de secretos del proveedor, qué
/// secretos, dónde están y cómo desbloquearlos.
pub fn push_protection(error: &str) -> Option<PushProtection> {
    let github = error.contains("GH013") || error.contains("PUSH PROTECTION");
    let gitlab = error.contains("PUSH BLOCKED: Secrets detected");
    if !github && !gitlab {
        return None;
    }
    let mut out = PushProtection {
        skip_by_message: gitlab,
        ..PushProtection::default()
    };
    let mut commit: Option<String> = None;
    let mut allow_next = false;
    for line in remote_lines(error) {
        if let Some(kind) = line.strip_prefix("——") {
            // GitHub: `—— Tipo de secreto ————`; las líneas solo de rayas
            // separan secciones.
            let kind = kind.trim_matches(|c: char| c == '—' || c.is_whitespace());
            if !kind.is_empty() {
                out.secrets.push(BlockedSecret {
                    kind: kind.to_owned(),
                    ..BlockedSecret::default()
                });
            }
        } else if let Some(sha) = line.strip_prefix("- commit:") {
            commit = Some(sha.trim().to_owned());
        } else if let Some(path) = line.strip_prefix("path:") {
            if let Some(secret) = out.secrets.last_mut() {
                let at = commit.as_deref().unwrap_or_default();
                secret
                    .locations
                    .push(format!("{at} {}", path.trim()).trim().to_owned());
            }
        } else if line.contains("allow the secret") {
            allow_next = true;
        } else if line.starts_with("https://") {
            if allow_next {
                if let Some(secret) = out.secrets.last_mut() {
                    secret.allow_url = Some(line.to_owned());
                }
                allow_next = false;
            } else if out.help_url.is_none() {
                out.help_url = Some(line.to_owned());
            }
        } else if let Some(sha) = line
            .split_once("following secrets in commit:")
            .map(|(_, sha)| sha.trim())
        {
            // GitLab: `… found the following secrets in commit: sha`.
            commit = Some(sha.to_owned());
        } else if let Some(found) = line.strip_prefix("-- ") {
            // GitLab: `-- ruta:línea | Tipo de secreto`.
            let (path, kind) = found.split_once('|').unwrap_or((found, ""));
            let at = commit.as_deref().unwrap_or_default();
            out.secrets.push(BlockedSecret {
                kind: kind.trim().to_owned(),
                locations: vec![format!("{at} {}", path.trim()).trim().to_owned()],
                allow_url: None,
            });
        }
    }
    Some(out)
}

/// Si el push falló por no tener permiso de escritura en el repo (se puede
/// ofrecer un fork).
pub fn push_denied(error: &str) -> bool {
    let lower = error.to_lowercase();
    (lower.contains("permission to ") && lower.contains(" denied to "))
        || lower.contains("you are not allowed to push code")
        || lower.contains("permission denied for writing")
        || lower.contains("the requested url returned error: 403")
}

/// Scope que le falta al token según el rechazo del push: GitHub no deja
/// tocar `.github/workflows` con un token OAuth sin `workflow`. `None` si el
/// rechazo es por otra cosa.
pub fn push_missing_scope(error: &str) -> Option<String> {
    let lower = error.to_lowercase();
    if !lower.contains("refusing to allow") || !lower.contains("scope") {
        return None;
    }
    // «… without `workflow` scope)».
    let before = &error[..lower.rfind("scope")?];
    let scope = before.trim_end().trim_end_matches('`');
    let start = scope.rfind(['`', ' ']).map_or(0, |at| at + 1);
    Some(scope[start..].to_owned()).filter(|s| !s.is_empty())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn missing_workflow_scope_is_recognized() {
        let err = "To https://github.com/org/app.git
 ! [remote rejected] main -> main (refusing to allow an OAuth App to create or update workflow `.github/workflows/ci.yml` without `workflow` scope)
error: failed to push some refs";
        assert_eq!(push_missing_scope(err).as_deref(), Some("workflow"));
        assert_eq!(push_missing_scope("! [rejected] main (fetch first)"), None);
    }

    const GITHUB: &str =
        "remote: error: GH013: Repository rule violations found for refs/heads/main.
remote:
remote: - GITHUB PUSH PROTECTION
remote:   —————————————————————————————————————————
remote:     Resolve the following violations before pushing again
remote:
remote:     - Push cannot contain secrets
remote:
remote:      (?) Learn how to resolve a blocked push
remote:      https://docs.github.com/code-security/secret-scanning/resolving-a-blocked-push
remote:
remote:       —— GitHub Personal Access Token ——————————————————————
remote:        locations:
remote:          - commit: 8728a5c67
remote:            path: README.md:4
remote:
remote:        (?) To push, remove secret from commit(s) or follow this URL to allow the secret.
remote:        https://github.com/eq/app/security/secret-scanning/unblock-secret/1a2b3c
remote:
To https://github.com/eq/app.git
 ! [remote rejected] main -> main (push declined due to repository rule violations)";

    const GITLAB: &str = "remote: PUSH BLOCKED: Secrets detected in code changes
remote:
remote: Secret push protection found the following secrets in commit: 123abc
remote:   -- config.env:2 | GitLab Personal Access Token
remote:
remote: To push your changes you must remove the identified secrets.
To https://gitlab.com/eq/app.git
 ! [remote rejected] main -> main (pre-receive hook declined)";

    #[test]
    fn github_secrets_come_with_their_location_and_allow_link() {
        let blocked = push_protection(GITHUB).unwrap();
        assert_eq!(
            blocked.secrets,
            [BlockedSecret {
                kind: "GitHub Personal Access Token".into(),
                locations: vec!["8728a5c67 README.md:4".into()],
                allow_url: Some(
                    "https://github.com/eq/app/security/secret-scanning/unblock-secret/1a2b3c"
                        .into()
                ),
            }]
        );
        assert_eq!(
            blocked.help_url.as_deref(),
            Some("https://docs.github.com/code-security/secret-scanning/resolving-a-blocked-push")
        );
        assert!(!blocked.skip_by_message);
    }

    #[test]
    fn gitlab_secrets_are_listed_and_skippable_by_message() {
        let blocked = push_protection(GITLAB).unwrap();
        assert_eq!(
            blocked.secrets,
            [BlockedSecret {
                kind: "GitLab Personal Access Token".into(),
                locations: vec!["123abc config.env:2".into()],
                allow_url: None,
            }]
        );
        assert!(blocked.skip_by_message);
    }

    #[test]
    fn other_rejections_are_not_push_protection() {
        assert_eq!(
            push_protection(" ! [rejected] main -> main (fetch first)"),
            None
        );
    }

    #[test]
    fn write_permission_denials_are_recognized() {
        assert!(push_denied(
            "remote: Permission to eq/app.git denied to ana.\nfatal: unable to access"
        ));
        assert!(push_denied(
            "remote: You are not allowed to push code to this project."
        ));
        assert!(push_denied(
            "fatal: unable to access 'https://x/': The requested URL returned error: 403"
        ));
        assert!(!push_denied(" ! [rejected] main -> main (fetch first)"));
    }
}

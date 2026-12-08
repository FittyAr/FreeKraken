//! PR que trajo un commit (DIFF-01): se deduce del mensaje que deja cada
//! proveedor al fusionar, sin llamar a la red.

use crate::{ProviderKind, RepoRef, WebTarget, web_url_in};

/// Número del PR fusionado por el commit con este `summary` y `body`, si
/// su mensaje es el que deja el proveedor al fusionar o al hacer squash.
pub fn merged_pull_number(kind: ProviderKind, summary: &str, body: &str) -> Option<u64> {
    let summary = summary.trim();
    match kind {
        ProviderKind::GitHub | ProviderKind::Gitea => {
            // «Merge pull request #12 from dueño/rama» o, con squash,
            // «Título (#12)».
            summary
                .strip_prefix("Merge pull request #")
                .and_then(leading_number)
                .or_else(|| trailing_hash_number(summary))
        }
        ProviderKind::GitLab => body.lines().find_map(|line| {
            // «See merge request grupo/proyecto!12».
            let rest = line.trim().strip_prefix("See merge request ")?;
            leading_number(rest.rsplit_once('!')?.1)
        }),
        ProviderKind::Bitbucket => {
            // «Merged in rama (pull request #12)».
            let (_, rest) = summary.rsplit_once("(pull request #")?;
            leading_number(rest)
        }
        // «Merged PR 12: título».
        ProviderKind::AzureDevOps => summary.strip_prefix("Merged PR ").and_then(leading_number),
        // «Merge pull request #12 in PROY/repo from rama to main» o, con
        // squash, «Pull request #12: título».
        ProviderKind::BitbucketServer => summary
            .strip_prefix("Merge pull request #")
            .or_else(|| summary.strip_prefix("Pull request #"))
            .and_then(leading_number),
    }
}

/// Dirección del PR `number` en la web del proveedor.
pub fn pull_web_url(repo: &RepoRef, number: u64) -> String {
    pull_web_url_in(None, repo, number)
}

/// Como [`pull_web_url`], con la raíz de la web del servidor si se conoce
/// (ver [`crate::web_root`]).
pub fn pull_web_url_in(root: Option<&str>, repo: &RepoRef, number: u64) -> String {
    let base = web_url_in(root, repo, WebTarget::Repo);
    match repo.kind {
        ProviderKind::GitHub => format!("{base}/pull/{number}"),
        ProviderKind::Gitea => format!("{base}/pulls/{number}"),
        ProviderKind::GitLab => format!("{base}/-/merge_requests/{number}"),
        ProviderKind::Bitbucket | ProviderKind::BitbucketServer => {
            format!("{base}/pull-requests/{number}")
        }
        ProviderKind::AzureDevOps => format!("{base}/pullrequest/{number}"),
    }
}

/// Número al principio de `text` (`12 from…`, `12)`).
fn leading_number(text: &str) -> Option<u64> {
    let digits: &str = &text[..text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len())];
    digits.parse().ok()
}

/// `(#12)` al final del resumen.
fn trailing_hash_number(summary: &str) -> Option<u64> {
    let inner = summary.strip_suffix(')')?;
    let (_, number) = inner.rsplit_once("(#")?;
    number.parse().ok()
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn numbers_come_from_each_provider_message() {
        use ProviderKind::*;
        let n = merged_pull_number;
        assert_eq!(
            n(GitHub, "Merge pull request #42 from ana/arreglo", ""),
            Some(42)
        );
        assert_eq!(n(GitHub, "Arregla el login (#7)", ""), Some(7));
        assert_eq!(n(Gitea, "Añade tests (#108)", ""), Some(108));
        assert_eq!(n(GitHub, "Arregla el login", ""), None);
        assert_eq!(n(GitHub, "Ver (#abc)", ""), None);
        assert_eq!(
            n(
                GitLab,
                "Merge branch 'tema' into 'main'",
                "Arregla cosas\n\nSee merge request grupo/sub/proyecto!31"
            ),
            Some(31)
        );
        assert_eq!(n(GitLab, "Merge branch 'tema'", "sin más"), None);
        assert_eq!(
            n(Bitbucket, "Merged in tema (pull request #5)", ""),
            Some(5)
        );
        assert_eq!(n(AzureDevOps, "Merged PR 77: Arregla", ""), Some(77));
        assert_eq!(
            n(
                BitbucketServer,
                "Merge pull request #9 in PROY/app from tema to main",
                ""
            ),
            Some(9)
        );
        assert_eq!(
            n(BitbucketServer, "Pull request #10: Arregla", ""),
            Some(10)
        );
        assert_eq!(n(AzureDevOps, "Merge pull request #1", ""), None);
    }

    #[test]
    fn pull_urls_follow_each_provider() {
        let repo = |kind, host: &str| RepoRef {
            kind,
            host: host.into(),
            owner: "ana".into(),
            name: "proyecto".into(),
        };
        assert_eq!(
            pull_web_url(&repo(ProviderKind::GitHub, "github.com"), 3),
            "https://github.com/ana/proyecto/pull/3"
        );
        assert_eq!(
            pull_web_url(&repo(ProviderKind::GitLab, "gitlab.com"), 3),
            "https://gitlab.com/ana/proyecto/-/merge_requests/3"
        );
        assert_eq!(
            pull_web_url(&repo(ProviderKind::Gitea, "codeberg.org"), 3),
            "https://codeberg.org/ana/proyecto/pulls/3"
        );
    }
}

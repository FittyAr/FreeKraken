//! Direcciones de la web del proveedor para abrir en el navegador: el repo,
//! una rama, un commit, un archivo, una comparación o una issue nueva. No
//! hacen llamadas a la red.

use crate::http::encode_segment;
use crate::{Account, ProviderKind, RepoRef};

/// Qué abrir en la web del proveedor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebTarget<'a> {
    /// Portada del repo.
    Repo,
    /// Árbol de una rama.
    Branch(&'a str),
    /// Un commit.
    Commit(&'a str),
    /// Un archivo en una revisión (rama o commit).
    File { rev: &'a str, path: &'a str },
    /// Comparación de `head` contra `base`.
    Compare { base: &'a str, head: &'a str },
    /// Formulario de issue nueva (work item en Azure DevOps).
    NewIssue,
}

/// Codifica cada tramo de una ruta y conserva las `/` (`feature/x`,
/// `src/main.rs`).
fn encode_path(text: &str) -> String {
    text.split('/')
        .map(encode_segment)
        .collect::<Vec<_>>()
        .join("/")
}

/// Si `rev` parece un hash de commit y no una rama. Una rama de 7 o más
/// caracteres hexadecimales se toma por commit: es raro y la web la
/// muestra igual si el prefijo existe.
fn looks_like_sha(rev: &str) -> bool {
    (7..=64).contains(&rev.len()) && rev.bytes().all(|b| b.is_ascii_hexdigit())
}

/// URL de `target` en la web del proveedor de `repo`.
pub fn web_url(repo: &RepoRef, target: WebTarget) -> String {
    web_url_in(None, repo, target)
}

/// Raíz de la web de un servidor propio que no está en la raíz de su host
/// (Bitbucket Data Center con ruta de contexto: `https://host/bitbucket`).
/// Sale de la URL de la cuenta o, sin ella, de la URL https del remoto (lo
/// que va antes de `/scm/`). `None` en los demás proveedores o si no se
/// sabe: entonces se supone la raíz del host.
pub fn web_root(
    repo: &RepoRef,
    account: Option<&Account>,
    remote_url: Option<&str>,
) -> Option<String> {
    if repo.kind != ProviderKind::BitbucketServer {
        return None;
    }
    if let Some(account) =
        account.filter(|a| a.api_base.as_deref().is_some_and(|b| !b.trim().is_empty()))
    {
        return Some(crate::bitbucket_server::server_root(account));
    }
    let url = remote_url?.trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    let (root, _) = url.split_once("/scm/")?;
    // Sin el usuario de la URL (`https://ana@host/…`).
    let (scheme, rest) = root.split_once("://")?;
    let rest = rest.split_once('@').map_or(rest, |(_, host)| host);
    Some(format!("{scheme}://{rest}"))
}

/// Como [`web_url`], con la raíz de la web del servidor si se conoce (ver
/// [`web_root`]).
pub fn web_url_in(root: Option<&str>, repo: &RepoRef, target: WebTarget) -> String {
    match repo.kind {
        ProviderKind::GitHub => github(repo, target),
        ProviderKind::Gitea => gitea(repo, target),
        ProviderKind::GitLab => gitlab(repo, target),
        ProviderKind::Bitbucket => bitbucket(repo, target),
        ProviderKind::AzureDevOps => azure(repo, target),
        ProviderKind::BitbucketServer => bitbucket_server(root, repo, target),
    }
}

fn repo_base(repo: &RepoRef) -> String {
    format!(
        "https://{}/{}/{}",
        repo.host,
        encode_path(&repo.owner),
        encode_segment(&repo.name)
    )
}

fn github(repo: &RepoRef, target: WebTarget) -> String {
    let base = repo_base(repo);
    match target {
        WebTarget::Repo => base,
        WebTarget::Branch(branch) => format!("{base}/tree/{}", encode_path(branch)),
        WebTarget::Commit(sha) => format!("{base}/commit/{}", encode_segment(sha)),
        WebTarget::File { rev, path } => {
            format!("{base}/blob/{}/{}", encode_path(rev), encode_path(path))
        }
        WebTarget::Compare { base: from, head } => {
            format!(
                "{base}/compare/{}...{}",
                encode_path(from),
                encode_path(head)
            )
        }
        WebTarget::NewIssue => format!("{base}/issues/new"),
    }
}

/// Gitea y Forgejo distinguen en la ruta si la revisión es una rama o un
/// commit (`src/branch/…`, `src/commit/…`).
fn gitea(repo: &RepoRef, target: WebTarget) -> String {
    let base = repo_base(repo);
    let src = |rev: &str| {
        let kind = if looks_like_sha(rev) {
            "commit"
        } else {
            "branch"
        };
        format!("{base}/src/{kind}/{}", encode_path(rev))
    };
    match target {
        WebTarget::Repo => base,
        WebTarget::Branch(branch) => format!("{base}/src/branch/{}", encode_path(branch)),
        WebTarget::Commit(sha) => format!("{base}/commit/{}", encode_segment(sha)),
        WebTarget::File { rev, path } => format!("{}/{}", src(rev), encode_path(path)),
        WebTarget::Compare { base: from, head } => {
            format!(
                "{base}/compare/{}...{}",
                encode_path(from),
                encode_path(head)
            )
        }
        WebTarget::NewIssue => format!("{base}/issues/new"),
    }
}

fn gitlab(repo: &RepoRef, target: WebTarget) -> String {
    let base = repo_base(repo);
    match target {
        WebTarget::Repo => base,
        WebTarget::Branch(branch) => format!("{base}/-/tree/{}", encode_path(branch)),
        WebTarget::Commit(sha) => format!("{base}/-/commit/{}", encode_segment(sha)),
        WebTarget::File { rev, path } => {
            format!("{base}/-/blob/{}/{}", encode_path(rev), encode_path(path))
        }
        WebTarget::Compare { base: from, head } => format!(
            "{base}/-/compare/{}...{}",
            encode_path(from),
            encode_path(head)
        ),
        WebTarget::NewIssue => format!("{base}/-/issues/new"),
    }
}

/// La comparación de Bitbucket separa las ramas con un retorno de carro
/// codificado (`%0D`) y va de la rama de origen a la de destino. No está
/// documentado si las `/` de las ramas deben ir codificadas; se dejan tal
/// cual, como en el resto de rutas.
fn bitbucket(repo: &RepoRef, target: WebTarget) -> String {
    let base = repo_base(repo);
    match target {
        WebTarget::Repo => base,
        WebTarget::Branch(branch) => format!("{base}/src/{}", encode_path(branch)),
        WebTarget::Commit(sha) => format!("{base}/commits/{}", encode_segment(sha)),
        WebTarget::File { rev, path } => {
            format!("{base}/src/{}/{}", encode_path(rev), encode_path(path))
        }
        WebTarget::Compare { base: from, head } => format!(
            "{base}/branches/compare/{}%0D{}",
            encode_path(head),
            encode_path(from)
        ),
        WebTarget::NewIssue => format!("{base}/issues/new"),
    }
}

/// Bitbucket Data Center: `projects/CLAVE/repos/slug` (o `users/usuario`
/// en los repos personales, cuyo dueño es `~usuario`) y la revisión en
/// `?at=`. No tiene issues: «issue nueva» abre el repo. Sin `root` se
/// supone el servidor en la raíz del host (sin ruta de contexto).
fn bitbucket_server(root: Option<&str>, repo: &RepoRef, target: WebTarget) -> String {
    let owner = match repo.owner.strip_prefix('~') {
        Some(user) => format!("users/{}", encode_segment(user)),
        None => format!("projects/{}", encode_segment(&repo.owner)),
    };
    let root = root.map_or_else(
        || format!("https://{}", repo.host),
        |r| r.trim_end_matches('/').to_owned(),
    );
    let base = format!("{root}/{owner}/repos/{}", encode_segment(&repo.name));
    let at = |rev: &str| {
        if looks_like_sha(rev) {
            encode_segment(rev)
        } else {
            encode_segment(&format!("refs/heads/{rev}"))
        }
    };
    match target {
        WebTarget::Repo | WebTarget::NewIssue => base,
        WebTarget::Branch(branch) => format!("{base}/browse?at={}", at(branch)),
        WebTarget::Commit(sha) => format!("{base}/commits/{}", encode_segment(sha)),
        WebTarget::File { rev, path } => {
            format!("{base}/browse/{}?at={}", encode_path(path), at(rev))
        }
        WebTarget::Compare { base: from, head } => format!(
            "{base}/compare/diff?sourceBranch={}&targetBranch={}",
            at(head),
            at(from)
        ),
    }
}

/// Azure DevOps: el dueño es `organización/proyecto` y la revisión va en
/// la consulta (`GB` rama, `GC` commit). En los hosts antiguos
/// `organización.visualstudio.com` la organización ya está en el host.
fn azure(repo: &RepoRef, target: WebTarget) -> String {
    let (org, project) = repo
        .owner
        .split_once('/')
        .unwrap_or((repo.owner.as_str(), ""));
    let project_base = if repo
        .host
        .to_ascii_lowercase()
        .ends_with(".visualstudio.com")
    {
        format!("https://{}/{}", repo.host, encode_segment(project))
    } else {
        format!(
            "https://{}/{}/{}",
            repo.host,
            encode_segment(org),
            encode_segment(project)
        )
    };
    let base = format!("{project_base}/_git/{}", encode_segment(&repo.name));
    let version = |rev: &str| {
        let kind = if looks_like_sha(rev) { "GC" } else { "GB" };
        format!("{kind}{}", encode_segment(rev))
    };
    match target {
        WebTarget::Repo => base,
        WebTarget::Branch(branch) => format!("{base}?version=GB{}", encode_segment(branch)),
        WebTarget::Commit(sha) => format!("{base}/commit/{}", encode_segment(sha)),
        WebTarget::File { rev, path } => format!(
            "{base}?path=/{}&version={}",
            encode_path(path.trim_start_matches('/')),
            version(rev)
        ),
        WebTarget::Compare { base: from, head } => format!(
            "{base}/branchCompare?baseVersion=GB{}&targetVersion=GB{}",
            encode_segment(from),
            encode_segment(head)
        ),
        WebTarget::NewIssue => format!("{project_base}/_workitems/create/Issue"),
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn repo(kind: ProviderKind, host: &str, owner: &str, name: &str) -> RepoRef {
        RepoRef {
            kind,
            host: host.to_owned(),
            owner: owner.to_owned(),
            name: name.to_owned(),
        }
    }

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    /// Todas las direcciones de un repo, en el orden de [`WebTarget`].
    fn all(repo: &RepoRef) -> Vec<String> {
        [
            WebTarget::Repo,
            WebTarget::Branch("feature/x y"),
            WebTarget::Commit(SHA),
            WebTarget::File {
                rev: "main",
                path: "src/a b.rs",
            },
            WebTarget::Compare {
                base: "main",
                head: "feature/x",
            },
            WebTarget::NewIssue,
        ]
        .into_iter()
        .map(|target| web_url(repo, target))
        .collect()
    }

    #[test]
    fn github_urls() {
        let r = repo(ProviderKind::GitHub, "github.com", "org", "app");
        assert_eq!(
            all(&r),
            [
                "https://github.com/org/app".to_owned(),
                "https://github.com/org/app/tree/feature/x%20y".to_owned(),
                format!("https://github.com/org/app/commit/{SHA}"),
                "https://github.com/org/app/blob/main/src/a%20b.rs".to_owned(),
                "https://github.com/org/app/compare/main...feature/x".to_owned(),
                "https://github.com/org/app/issues/new".to_owned(),
            ]
        );
    }

    #[test]
    fn gitea_urls() {
        let r = repo(ProviderKind::Gitea, "codeberg.org", "yo", "app");
        assert_eq!(
            all(&r),
            [
                "https://codeberg.org/yo/app".to_owned(),
                "https://codeberg.org/yo/app/src/branch/feature/x%20y".to_owned(),
                format!("https://codeberg.org/yo/app/commit/{SHA}"),
                "https://codeberg.org/yo/app/src/branch/main/src/a%20b.rs".to_owned(),
                "https://codeberg.org/yo/app/compare/main...feature/x".to_owned(),
                "https://codeberg.org/yo/app/issues/new".to_owned(),
            ]
        );
        assert_eq!(
            web_url(
                &r,
                WebTarget::File {
                    rev: SHA,
                    path: "README.md"
                }
            ),
            format!("https://codeberg.org/yo/app/src/commit/{SHA}/README.md")
        );
    }

    #[test]
    fn gitlab_urls_keep_subgroups() {
        let r = repo(ProviderKind::GitLab, "gitlab.com", "grupo/sub", "app");
        assert_eq!(
            all(&r),
            [
                "https://gitlab.com/grupo/sub/app".to_owned(),
                "https://gitlab.com/grupo/sub/app/-/tree/feature/x%20y".to_owned(),
                format!("https://gitlab.com/grupo/sub/app/-/commit/{SHA}"),
                "https://gitlab.com/grupo/sub/app/-/blob/main/src/a%20b.rs".to_owned(),
                "https://gitlab.com/grupo/sub/app/-/compare/main...feature/x".to_owned(),
                "https://gitlab.com/grupo/sub/app/-/issues/new".to_owned(),
            ]
        );
    }

    #[test]
    fn bitbucket_server_urls() {
        let r = repo(
            ProviderKind::BitbucketServer,
            "git.empresa.test",
            "PROY",
            "app",
        );
        assert_eq!(
            all(&r),
            [
                "https://git.empresa.test/projects/PROY/repos/app".to_owned(),
                "https://git.empresa.test/projects/PROY/repos/app/browse?at=refs%2Fheads%2Ffeature%2Fx%20y"
                    .to_owned(),
                format!("https://git.empresa.test/projects/PROY/repos/app/commits/{SHA}"),
                "https://git.empresa.test/projects/PROY/repos/app/browse/src/a%20b.rs?at=refs%2Fheads%2Fmain"
                    .to_owned(),
                "https://git.empresa.test/projects/PROY/repos/app/compare/diff?sourceBranch=refs%2Fheads%2Ffeature%2Fx&targetBranch=refs%2Fheads%2Fmain"
                    .to_owned(),
                "https://git.empresa.test/projects/PROY/repos/app".to_owned(),
            ]
        );
        let personal = repo(
            ProviderKind::BitbucketServer,
            "git.empresa.test",
            "~ana",
            "x",
        );
        assert_eq!(
            web_url(&personal, WebTarget::Repo),
            "https://git.empresa.test/users/ana/repos/x"
        );
    }

    #[test]
    fn bitbucket_server_context_path() {
        let r = repo(
            ProviderKind::BitbucketServer,
            "git.empresa.test",
            "PROY",
            "app",
        );
        // De la URL https del remoto, sin el usuario.
        let root = web_root(
            &r,
            None,
            Some("https://ana@git.empresa.test/bitbucket/scm/proy/app.git"),
        );
        assert_eq!(root.as_deref(), Some("https://git.empresa.test/bitbucket"));
        assert_eq!(
            web_url_in(root.as_deref(), &r, WebTarget::Commit("abc1234")),
            "https://git.empresa.test/bitbucket/projects/PROY/repos/app/commits/abc1234"
        );
        assert_eq!(
            crate::pull_web_url_in(root.as_deref(), &r, 7),
            "https://git.empresa.test/bitbucket/projects/PROY/repos/app/pull-requests/7"
        );
        // La URL de la cuenta manda, también si es la de la API.
        let account = Account {
            kind: ProviderKind::BitbucketServer,
            host: "git.empresa.test".into(),
            username: "ana".into(),
            api_base: Some("http://git.empresa.test:7990/bb/rest/api/1.0/".into()),
        };
        assert_eq!(
            web_root(&r, Some(&account), Some("https://otro/scm/proy/app.git")).as_deref(),
            Some("http://git.empresa.test:7990/bb")
        );
        // Por ssh no se sabe: raíz del host.
        assert_eq!(
            web_root(
                &r,
                None,
                Some("ssh://git@git.empresa.test:7999/proy/app.git")
            ),
            None
        );
        let github = repo(ProviderKind::GitHub, "github.com", "a", "b");
        assert_eq!(
            web_root(&github, None, Some("https://github.com/scm/a/b")),
            None
        );
    }

    #[test]
    fn bitbucket_urls() {
        let r = repo(ProviderKind::Bitbucket, "bitbucket.org", "eq", "app");
        assert_eq!(
            all(&r),
            [
                "https://bitbucket.org/eq/app".to_owned(),
                "https://bitbucket.org/eq/app/src/feature/x%20y".to_owned(),
                format!("https://bitbucket.org/eq/app/commits/{SHA}"),
                "https://bitbucket.org/eq/app/src/main/src/a%20b.rs".to_owned(),
                "https://bitbucket.org/eq/app/branches/compare/feature/x%0Dmain".to_owned(),
                "https://bitbucket.org/eq/app/issues/new".to_owned(),
            ]
        );
    }

    #[test]
    fn azure_urls() {
        let r = repo(
            ProviderKind::AzureDevOps,
            "dev.azure.com",
            "miorg/Mi Proyecto",
            "app",
        );
        let base = "https://dev.azure.com/miorg/Mi%20Proyecto/_git/app";
        assert_eq!(
            all(&r),
            [
                base.to_owned(),
                format!("{base}?version=GBfeature%2Fx%20y"),
                format!("{base}/commit/{SHA}"),
                format!("{base}?path=/src/a%20b.rs&version=GBmain"),
                format!("{base}/branchCompare?baseVersion=GBmain&targetVersion=GBfeature%2Fx"),
                "https://dev.azure.com/miorg/Mi%20Proyecto/_workitems/create/Issue".to_owned(),
            ]
        );
        assert_eq!(
            web_url(
                &r,
                WebTarget::File {
                    rev: "abc1234",
                    path: "/a.rs"
                }
            ),
            format!("{base}?path=/a.rs&version=GCabc1234")
        );
        // Host antiguo: la organización va en el host.
        let old = repo(
            ProviderKind::AzureDevOps,
            "miorg.visualstudio.com",
            "miorg/P",
            "app",
        );
        assert_eq!(
            web_url(&old, WebTarget::Repo),
            "https://miorg.visualstudio.com/P/_git/app"
        );
    }
}

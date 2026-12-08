//! Aceptación contra cuentas reales de los proveedores (los cinco y
//! Bitbucket Data Center).
//!
//! Ignoradas por defecto: necesitan red, una cuenta de prueba y un token.
//! Cada proveedor se activa con sus variables (ver `docs/HOSTING-E2E.md`);
//! sin ellas, su test no hace nada. Ejecutar con:
//!
//! ```sh
//! cargo nextest run -p freekraken-hosting --run-ignored only real_
//! ```
//!
//! Con `FREEKRAKEN_E2E_WRITE=1` también escriben en el repo de prueba:
//! crean una issue, la comentan y la cierran; y, si se da una rama con
//! `…_PR_BRANCH`, abren un PR en borrador desde ella, lo comentan y lo
//! cierran.

#![allow(clippy::unwrap_used, clippy::print_stderr, reason = "tests")]

use freekraken_hosting::{
    Account, Host, HostError, IssueUpdate, ListState, NewIssue, NewPullRequest, ProviderKind,
    PullUpdate, RepoRef, Thread, connect,
};

/// Configuración de un proveedor leída del entorno.
struct Config {
    host: std::sync::Arc<dyn Host>,
    repo: RepoRef,
    write: bool,
    pr_branch: Option<String>,
}

/// Lee `FREEKRAKEN_E2E_<PREFIX>_*`. `None` (y un aviso) si falta algo.
fn config(kind: ProviderKind, prefix: &str) -> Option<Config> {
    let var = |name: &str| {
        std::env::var(format!("FREEKRAKEN_E2E_{prefix}_{name}"))
            .ok()
            .filter(|v| !v.trim().is_empty())
    };
    let (Some(token), Some(user), Some(repo)) = (var("TOKEN"), var("USER"), var("REPO")) else {
        eprintln!("{prefix}: sin FREEKRAKEN_E2E_{prefix}_TOKEN, _USER y _REPO; se omite");
        return None;
    };
    let host = var("HOST").unwrap_or_else(|| kind.default_host().to_owned());
    let (owner, name) = repo.rsplit_once('/').expect("_REPO es owner/nombre");
    let account = Account {
        kind,
        host: host.clone(),
        username: user,
        api_base: var("API"),
    };
    Some(Config {
        host: connect(&account, &token),
        repo: RepoRef {
            kind,
            host,
            owner: owner.to_owned(),
            name: name.to_owned(),
        },
        write: std::env::var("FREEKRAKEN_E2E_WRITE").is_ok_and(|v| v == "1"),
        pr_branch: var("PR_BRANCH"),
    })
}

/// Un resultado que el proveedor puede no admitir.
fn optional<T>(what: &str, result: Result<T, HostError>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(HostError::Unsupported) => {
            eprintln!("{what}: el proveedor no lo admite");
            None
        }
        Err(err) => panic!("{what}: {err}"),
    }
}

fn stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    format!("FreeKraken e2e {secs}")
}

/// Lecturas: usuario, repos, PRs (con detalle y revisiones), issues,
/// colaboradores y elementos de la cuenta.
fn read_flow(config: &Config) {
    let host = config.host.as_ref();
    let repo = &config.repo;
    let me = host.current_user().expect("usuario del token");
    assert!(!me.login.is_empty(), "el usuario no tiene login");

    let repos = host.repos().expect("repos de la cuenta");
    assert!(
        repos
            .iter()
            .any(|r| r.full_name.eq_ignore_ascii_case(&repo.full_name())),
        "{} no está entre los repos de la cuenta",
        repo.full_name()
    );

    let pulls = host
        .pull_requests(repo, ListState::All)
        .expect("PRs del repo");
    if let Some(pr) = pulls.first() {
        let detail = host.pull_request(repo, pr.number).expect("detalle del PR");
        assert_eq!(detail.pr.number, pr.number);
        optional("revisiones", host.reviews(repo, pr.number));
    }
    optional("issues", host.issues(repo, ListState::All));
    optional("colaboradores", host.collaborators(repo));
    optional("elementos de la cuenta", host.my_items());
}

/// Escrituras: issue (crear, comentar, cerrar) y, con una rama, PR en
/// borrador (crear, comentar).
fn write_flow(config: &Config) {
    let host = config.host.as_ref();
    let repo = &config.repo;
    let title = stamp();
    let new = NewIssue {
        title: title.clone(),
        body: "Creada por las pruebas de aceptación de FreeKraken.".into(),
        ..NewIssue::default()
    };
    if let Some(issue) = optional("crear issue", host.create_issue(repo, &new)) {
        assert_eq!(issue.title, title);
        host.comment(repo, Thread::Issue(issue.number), "Comentario de prueba")
            .expect("comentar la issue");
        let close = IssueUpdate {
            open: Some(false),
            ..IssueUpdate::default()
        };
        optional(
            "cerrar issue",
            host.update_issue(repo, issue.number, &close),
        );
    }
    let Some(branch) = &config.pr_branch else {
        return;
    };
    let default = host
        .repos()
        .unwrap()
        .into_iter()
        .find(|r| r.full_name.eq_ignore_ascii_case(&repo.full_name()))
        .and_then(|r| r.default_branch)
        .unwrap_or_else(|| "main".into());
    let new = NewPullRequest {
        title: stamp(),
        body: "PR de prueba de FreeKraken.".into(),
        source_branch: branch.clone(),
        target_branch: default,
        draft: true,
        ..NewPullRequest::default()
    };
    let pr = host.create_pull_request(repo, &new).expect("crear PR");
    host.comment(repo, Thread::PullRequest(pr.number), "Comentario de prueba")
        .expect("comentar el PR");
    let detail = host.pull_request(repo, pr.number).expect("detalle del PR");
    assert!(
        detail
            .comments
            .iter()
            .any(|c| c.body == "Comentario de prueba"),
        "el comentario no aparece en el PR"
    );
    let close = PullUpdate {
        open: Some(false),
        ..PullUpdate::default()
    };
    if optional(
        "cerrar PR",
        host.update_pull_request(repo, pr.number, &close),
    )
    .is_none()
    {
        eprintln!(
            "PR de prueba #{} abierto: ciérralo a mano ({})",
            pr.number, pr.web_url
        );
    }
}

fn run(kind: ProviderKind, prefix: &str) {
    let Some(config) = config(kind, prefix) else {
        return;
    };
    read_flow(&config);
    if config.write {
        write_flow(&config);
    }
}

#[test]
#[ignore = "necesita una cuenta real de GitHub"]
fn real_github() {
    run(ProviderKind::GitHub, "GITHUB");
}

#[test]
#[ignore = "necesita una cuenta real de GitLab"]
fn real_gitlab() {
    run(ProviderKind::GitLab, "GITLAB");
}

#[test]
#[ignore = "necesita una cuenta real de Bitbucket"]
fn real_bitbucket() {
    run(ProviderKind::Bitbucket, "BITBUCKET");
}

#[test]
#[ignore = "necesita un servidor real de Bitbucket Data Center"]
fn real_bitbucket_server() {
    run(ProviderKind::BitbucketServer, "BITBUCKET_SERVER");
}

#[test]
#[ignore = "necesita una organización real de Azure DevOps"]
fn real_azure() {
    run(ProviderKind::AzureDevOps, "AZURE");
}

#[test]
#[ignore = "necesita una cuenta real de Gitea o Forgejo"]
fn real_gitea() {
    run(ProviderKind::Gitea, "GITEA");
}

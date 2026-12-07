//! Flujos completos de PR e issue contra el servidor simulado, uno por
//! proveedor, en el orden en que los recorre la app: ver la lista, abrir el
//! detalle con comentarios, checks y revisiones, comentar, aprobar, fusionar,
//! relanzar checks, trabajar con issues, sugerir personas para `@` y llenar
//! el Launchpad con los elementos de la cuenta.
//!
//! No sustituyen a las cuentas de prueba reales: las respuestas son las
//! documentadas por cada API, no las de un servidor vivo.

#![allow(clippy::unwrap_used, reason = "tests")]

use pretty_assertions::assert_eq;

use crate::mock::MockServer;
use crate::{
    Account, AccountItems, CheckStatus, Host, HostError, IssueUpdate, ListState, MergeMethod,
    NewIssue, PrState, ProviderKind, RepoRef, ReviewVerdict, Thread, connect,
};

fn account(kind: ProviderKind, server: &MockServer) -> Account {
    Account {
        kind,
        host: kind.default_host().to_owned(),
        username: "yo".to_owned(),
        api_base: Some(server.base.clone()),
    }
}

fn repo(kind: ProviderKind, owner: &str, name: &str) -> RepoRef {
    RepoRef {
        kind,
        host: kind.default_host().to_owned(),
        owner: owner.to_owned(),
        name: name.to_owned(),
    }
}

/// Lo que devuelve un recorrido completo.
struct Flow {
    pulls: usize,
    detail: crate::PullRequestDetail,
    verdicts: Vec<(String, ReviewVerdict)>,
    issues: crate::Result<usize>,
    issue_edits: crate::Result<()>,
    people: crate::Result<Vec<String>>,
    mine: crate::Result<AccountItems>,
    rerun: crate::Result<()>,
}

/// Recorre los flujos de PR e issue de la app sobre `host`.
fn run(host: &dyn Host, repo: &RepoRef, pr: u64, issue: u64) -> Flow {
    let pulls = host.pull_requests(repo, ListState::Open).unwrap().len();
    let detail = host.pull_request(repo, pr).unwrap();
    let reviews = host.reviews(repo, pr).unwrap();
    host.comment(repo, Thread::PullRequest(pr), "Mira esto @ana 🎉")
        .unwrap();
    host.submit_review(repo, pr, ReviewVerdict::Approve, "")
        .unwrap();
    host.merge_pull_request(repo, pr, MergeMethod::Squash)
        .unwrap();
    let rerun = host.rerun_checks(repo, pr);
    let issues = host.issues(repo, ListState::Open).map(|i| i.len());
    let issue_edits = (|| {
        let created = host.create_issue(
            repo,
            &NewIssue {
                title: "Falla".into(),
                body: "Pasos".into(),
                ..NewIssue::default()
            },
        )?;
        assert_eq!(created.number, issue);
        host.comment(repo, Thread::Issue(issue), "Lo miro")?;
        let comments = host.issue_comments(repo, issue)?;
        assert!(!comments.is_empty());
        let closed = host.update_issue(
            repo,
            issue,
            &IssueUpdate {
                open: Some(false),
                ..IssueUpdate::default()
            },
        )?;
        assert_eq!(closed.number, issue);
        Ok(())
    })();
    let people = host
        .collaborators(repo)
        .map(|users| users.into_iter().map(|u| u.login).collect());
    let mine = host.my_items();
    Flow {
        pulls,
        detail,
        verdicts: crate::latest_verdicts(&reviews),
        issues,
        issue_edits,
        people,
        mine,
        rerun,
    }
}

/// Peticiones `(método, ruta)` recibidas, sin la consulta.
fn calls(server: &MockServer) -> Vec<(String, String)> {
    server
        .requests()
        .into_iter()
        .map(|r| {
            let path = r.target.split('?').next().unwrap_or_default().to_owned();
            (r.method, path)
        })
        .collect()
}

fn assert_called(server: &MockServer, expected: &[(&str, &str)]) {
    let calls = calls(server);
    for (method, path) in expected {
        assert!(
            calls.iter().any(|(m, p)| m == method && p == path),
            "falta {method} {path} en {calls:#?}"
        );
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "rutas simuladas y llamadas esperadas"
)]
fn github_full_flow() {
    let s = MockServer::start();
    let pull = r#"{"number":7,"title":"Tema","state":"open","user":{"login":"ana",
        "avatar_url":"https://avatars.example/ana"},"head":{"ref":"tema","sha":"abc"},
        "base":{"ref":"main"},"html_url":"u","requested_reviewers":[{"login":"yo"}]}"#;
    s.route("GET", "/repos/o/r/pulls", 200, &format!("[{pull}]"));
    s.route("GET", "/repos/o/r/pulls/7", 200, pull);
    s.route(
        "GET",
        "/repos/o/r/issues/7/comments",
        200,
        r#"[{"user":{"login":"bruno","avatar_url":"https://avatars.example/b"},"body":"ok",
            "created_at":"2026-01-01T00:00:00Z"}]"#,
    );
    s.route(
        "GET",
        "/repos/o/r/commits/abc/check-runs",
        200,
        r#"{"check_runs":[{"name":"ci","status":"completed","conclusion":"failure"}]}"#,
    );
    s.route(
        "GET",
        "/repos/o/r/pulls/7/reviews",
        200,
        r#"[{"user":{"login":"luis"},"state":"CHANGES_REQUESTED"},
            {"user":{"login":"luis"},"state":"APPROVED"}]"#,
    );
    s.route("POST", "/repos/o/r/issues/7/comments", 201, "{}");
    s.route("POST", "/repos/o/r/pulls/7/reviews", 200, "{}");
    s.route("PUT", "/repos/o/r/pulls/7/merge", 200, "{}");
    s.route(
        "GET",
        "/repos/o/r/actions/runs",
        200,
        r#"{"workflow_runs":[{"id":99}]}"#,
    );
    s.route(
        "POST",
        "/repos/o/r/actions/runs/99/rerun-failed-jobs",
        201,
        "{}",
    );
    let issue =
        r#"{"number":5,"title":"Falla","state":"open","user":{"login":"yo"},"html_url":"i"}"#;
    s.route("GET", "/repos/o/r/issues", 200, &format!("[{issue}]"));
    s.route("POST", "/repos/o/r/issues", 201, issue);
    s.route("POST", "/repos/o/r/issues/5/comments", 201, "{}");
    s.route(
        "GET",
        "/repos/o/r/issues/5/comments",
        200,
        r#"[{"user":{"login":"yo"},"body":"Lo miro"}]"#,
    );
    s.route(
        "PATCH",
        "/repos/o/r/issues/5",
        200,
        &issue.replace("open", "closed"),
    );
    s.route(
        "GET",
        "/repos/o/r/assignees",
        200,
        r#"[{"login":"ana","avatar_url":"a"},{"login":"luis"}]"#,
    );
    s.route(
        "GET",
        "/search/issues",
        200,
        &format!(
            r#"{{"items":[{{"number":3,"title":"Otro","state":"open","user":{{"login":"yo"}},
                "repository_url":"{}/repos/ext/lib","html_url":"x","pull_request":{{}}}}]}}"#,
            s.base
        ),
    );

    let kind = ProviderKind::GitHub;
    let host = connect(&account(kind, &s), "t");
    let flow = run(host.as_ref(), &repo(kind, "o", "r"), 7, 5);
    assert_eq!(flow.pulls, 1);
    assert_eq!(
        flow.detail.pr.author_avatar.as_deref(),
        Some("https://avatars.example/ana")
    );
    assert_eq!(
        flow.detail.comments[0].author_avatar.as_deref(),
        Some("https://avatars.example/b")
    );
    assert_eq!(
        CheckStatus::combine(&flow.detail.checks),
        Some(CheckStatus::Failure)
    );
    assert_eq!(flow.verdicts, [("luis".into(), ReviewVerdict::Approve)]);
    assert_eq!(flow.issues, Ok(1));
    assert_eq!(flow.issue_edits, Ok(()));
    assert_eq!(flow.rerun, Ok(()));
    assert_eq!(flow.people.unwrap(), ["ana", "luis"]);
    let mine = flow.mine.unwrap();
    // Tres búsquedas con la misma respuesta: un solo PR y una issue.
    assert_eq!(mine.pulls.len(), 1);
    assert_eq!(mine.pulls[0].0, repo(kind, "ext", "lib"));
    assert_eq!(mine.issues.len(), 1);
    let searches: Vec<String> = s
        .requests()
        .into_iter()
        .filter(|r| r.target.starts_with("/search/issues"))
        .map(|r| r.target)
        .collect();
    assert!(searches[0].contains("author%3A%40me"), "{searches:?}");
    assert!(searches[1].contains("review-requested%3A%40me"));
    assert!(searches[2].contains("assignee%3A%40me"));
    let merge = s
        .requests()
        .into_iter()
        .find(|r| r.method == "PUT")
        .unwrap();
    assert_eq!(merge.body, r#"{"merge_method":"squash"}"#);
}

#[test]
fn gitlab_full_flow() {
    let s = MockServer::start();
    let p = "/projects/grupo%2Fapp";
    let mr = r#"{"iid":7,"title":"Tema","state":"opened","author":{"username":"ana",
        "avatar_url":"https://gitlab.example/ana.png"},"source_branch":"tema",
        "target_branch":"main","sha":"abc","web_url":"u",
        "references":{"full":"grupo/app!7"},"reviewers":[{"username":"yo"}],
        "head_pipeline":{"id":40,"status":"failed"}}"#;
    s.route(
        "GET",
        &format!("{p}/merge_requests"),
        200,
        &format!("[{mr}]"),
    );
    s.route("GET", &format!("{p}/merge_requests/7"), 200, mr);
    s.route(
        "GET",
        &format!("{p}/merge_requests/7/notes"),
        200,
        r#"[{"author":{"username":"bruno"},"body":"ok","system":false},
            {"author":{"username":"bot"},"body":"cambió","system":true}]"#,
    );
    s.route(
        "GET",
        &format!("{p}/merge_requests/7/pipelines"),
        200,
        r#"[{"id":40,"status":"failed","web_url":"w"}]"#,
    );
    s.route(
        "GET",
        &format!("{p}/merge_requests/7/approvals"),
        200,
        r#"{"approved_by":[{"user":{"username":"luis"}}]}"#,
    );
    s.route("POST", &format!("{p}/merge_requests/7/notes"), 201, "{}");
    s.route("POST", &format!("{p}/merge_requests/7/approve"), 201, "{}");
    s.route("PUT", &format!("{p}/merge_requests/7/merge"), 200, "{}");
    s.route("POST", &format!("{p}/pipelines/40/retry"), 201, "{}");
    let issue = r#"{"iid":5,"title":"Falla","state":"opened","author":{"username":"yo"},
        "web_url":"i","references":{"full":"grupo/app#5"}}"#;
    s.route("GET", &format!("{p}/issues"), 200, &format!("[{issue}]"));
    s.route("POST", &format!("{p}/issues"), 201, issue);
    s.route("POST", &format!("{p}/issues/5/notes"), 201, "{}");
    s.route(
        "GET",
        &format!("{p}/issues/5/notes"),
        200,
        r#"[{"author":{"username":"yo"},"body":"Lo miro"}]"#,
    );
    s.route(
        "PUT",
        &format!("{p}/issues/5"),
        200,
        &issue.replace("opened", "closed"),
    );
    s.route(
        "GET",
        &format!("{p}/users"),
        200,
        r#"[{"username":"ana","name":"Ana"}]"#,
    );
    s.route("GET", "/merge_requests", 200, &format!("[{mr}]"));
    s.route("GET", "/issues", 200, &format!("[{issue}]"));

    let kind = ProviderKind::GitLab;
    let host = connect(&account(kind, &s), "t");
    let target = repo(kind, "grupo", "app");
    let flow = run(host.as_ref(), &target, 7, 5);
    assert_eq!(flow.pulls, 1);
    assert_eq!(flow.detail.comments.len(), 1);
    assert_eq!(
        flow.detail.pr.author_avatar.as_deref(),
        Some("https://gitlab.example/ana.png")
    );
    assert_eq!(
        CheckStatus::combine(&flow.detail.checks),
        Some(CheckStatus::Failure)
    );
    assert_eq!(flow.verdicts, [("luis".into(), ReviewVerdict::Approve)]);
    assert_eq!(flow.issue_edits, Ok(()));
    // Relanzar reintenta el pipeline de la rama del MR.
    assert_eq!(flow.rerun, Ok(()));
    assert_eq!(flow.people.unwrap(), ["ana"]);
    let mine = flow.mine.unwrap();
    assert_eq!(mine.pulls, [(target.clone(), mine.pulls[0].1.clone())]);
    assert_eq!(mine.issues[0].0, target);
    let reviewer = s
        .requests()
        .into_iter()
        .find(|r| r.target.contains("reviewer_username=yo"));
    assert!(reviewer.is_some());
    assert_called(
        &s,
        &[
            ("POST", &format!("{p}/merge_requests/7/approve")),
            ("PUT", &format!("{p}/merge_requests/7/merge")),
            ("POST", &format!("{p}/pipelines/40/retry")),
        ],
    );
}

#[test]
fn gitea_full_flow() {
    let s = MockServer::start();
    let pull = r#"{"number":7,"title":"Tema","state":"open","user":{"login":"ana",
        "avatar_url":"https://codeberg.example/ana"},"head":{"ref":"tema","sha":"abc"},
        "base":{"ref":"main"},"html_url":"u"}"#;
    s.route("GET", "/repos/o/r/pulls", 200, &format!("[{pull}]"));
    s.route("GET", "/repos/o/r/pulls/7", 200, pull);
    s.route("GET", "/repos/o/r/issues/7/comments", 200, "[]");
    s.route(
        "GET",
        "/repos/o/r/commits/abc/status",
        200,
        r#"{"statuses":[{"context":"ci","status":"success"}]}"#,
    );
    s.route(
        "GET",
        "/repos/o/r/pulls/7/reviews",
        200,
        r#"[{"user":{"login":"luis"},"state":"REQUEST_CHANGES"}]"#,
    );
    s.route("POST", "/repos/o/r/issues/7/comments", 201, "{}");
    s.route("POST", "/repos/o/r/pulls/7/reviews", 200, "{}");
    s.route("POST", "/repos/o/r/pulls/7/merge", 200, "");
    let issue =
        r#"{"number":5,"title":"Falla","state":"open","user":{"login":"yo"},"html_url":"i"}"#;
    s.route("GET", "/repos/o/r/issues", 200, &format!("[{issue}]"));
    s.route("POST", "/repos/o/r/issues", 201, issue);
    s.route("POST", "/repos/o/r/issues/5/comments", 201, "{}");
    s.route(
        "GET",
        "/repos/o/r/issues/5/comments",
        200,
        r#"[{"user":{"login":"yo"},"body":"x"}]"#,
    );
    s.route("PATCH", "/repos/o/r/issues/5", 201, issue);
    s.route(
        "GET",
        "/repos/o/r/assignees",
        200,
        r#"[{"login":"ana","full_name":"Ana"}]"#,
    );
    s.route(
        "GET",
        "/repos/issues/search",
        200,
        r#"[{"number":9,"title":"Fuera","state":"open","user":{"login":"yo"},
            "repository":{"owner":"ext","name":"lib","full_name":"ext/lib"},"html_url":"x"}]"#,
    );

    let kind = ProviderKind::Gitea;
    let host = connect(&account(kind, &s), "t");
    let flow = run(host.as_ref(), &repo(kind, "o", "r"), 7, 5);
    assert_eq!(flow.pulls, 1);
    assert_eq!(
        CheckStatus::combine(&flow.detail.checks),
        Some(CheckStatus::Success)
    );
    assert_eq!(
        flow.verdicts,
        [("luis".into(), ReviewVerdict::RequestChanges)]
    );
    assert_eq!(flow.issue_edits, Ok(()));
    assert_eq!(flow.rerun, Err(HostError::Unsupported));
    assert_eq!(flow.people.unwrap(), ["ana"]);
    let mine = flow.mine.unwrap();
    assert_eq!(mine.pulls[0].0, repo(kind, "ext", "lib"));
    assert_eq!(mine.issues.len(), 1);
    let flags: Vec<String> = s
        .requests()
        .into_iter()
        .filter(|r| r.target.starts_with("/repos/issues/search"))
        .map(|r| r.target)
        .collect();
    assert!(flags[0].contains("created=true"));
    assert!(flags[1].contains("review_requested=true"));
    assert!(flags[2].contains("assigned=true"));
}

#[test]
fn bitbucket_full_flow() {
    let s = MockServer::start();
    let base = "/repositories/eq/app";
    let pull = r#"{"id":7,"title":"Tema","state":"OPEN","author":{"display_name":"Ana",
        "links":{"avatar":{"href":"https://bb.example/ana"}}},
        "source":{"branch":{"name":"tema"},"commit":{"hash":"abc"}},
        "destination":{"branch":{"name":"main"},"repository":{"full_name":"eq/app"}},
        "links":{"html":{"href":"u"}},
        "participants":[{"user":{"display_name":"Luis"},"state":"approved"}]}"#;
    s.route(
        "GET",
        &format!("{base}/pullrequests"),
        200,
        &format!(r#"{{"values":[{pull}]}}"#),
    );
    s.route("GET", &format!("{base}/pullrequests/7"), 200, pull);
    s.route(
        "GET",
        &format!("{base}/pullrequests/7/comments"),
        200,
        r#"{"values":[{"user":{"display_name":"Bruno"},"content":{"raw":"ok"}}]}"#,
    );
    s.route(
        "GET",
        &format!("{base}/pullrequests/7/statuses"),
        200,
        r#"{"values":[{"key":"ci","state":"INPROGRESS"}]}"#,
    );
    s.route(
        "POST",
        &format!("{base}/pullrequests/7/comments"),
        201,
        "{}",
    );
    s.route("POST", &format!("{base}/pullrequests/7/approve"), 200, "{}");
    s.route("POST", &format!("{base}/pullrequests/7/merge"), 200, pull);
    let issue = r#"{"id":5,"title":"Falla","state":"new","reporter":{"display_name":"Yo"},
        "links":{"html":{"href":"i"}}}"#;
    s.route(
        "GET",
        &format!("{base}/issues"),
        200,
        &format!(r#"{{"values":[{issue}]}}"#),
    );
    s.route("POST", &format!("{base}/issues"), 201, issue);
    s.route("POST", &format!("{base}/issues/5/comments"), 201, "{}");
    s.route(
        "GET",
        &format!("{base}/issues/5/comments"),
        200,
        r#"{"values":[{"user":{"display_name":"Yo"},"content":{"raw":"x"}}]}"#,
    );
    s.route(
        "PUT",
        &format!("{base}/issues/5"),
        200,
        &issue.replace("new", "resolved"),
    );
    s.route(
        "GET",
        "/pullrequests/yo",
        200,
        &format!(r#"{{"values":[{pull}]}}"#),
    );
    s.route(
        "GET",
        "/workspaces/eq/members",
        200,
        r#"{"values":[{"user":{"display_name":"Ana","nickname":"ana"}}]}"#,
    );
    s.route("GET", "/user", 200, r#"{"username":"yo","uuid":"{yo}"}"#);
    s.route(
        "GET",
        "/repositories",
        200,
        r#"{"values":[{"full_name":"eq/app","has_issues":true}]}"#,
    );

    let kind = ProviderKind::Bitbucket;
    let host = connect(&account(kind, &s), "yo:clave");
    let target = repo(kind, "eq", "app");
    let flow = run(host.as_ref(), &target, 7, 5);
    assert_eq!(flow.pulls, 1);
    assert_eq!(
        flow.detail.pr.author_avatar.as_deref(),
        Some("https://bb.example/ana")
    );
    assert_eq!(
        CheckStatus::combine(&flow.detail.checks),
        Some(CheckStatus::Pending)
    );
    assert_eq!(flow.verdicts, [("Luis".into(), ReviewVerdict::Approve)]);
    assert_eq!(flow.issue_edits, Ok(()));
    // Las personas son los miembros del workspace.
    assert_eq!(flow.people.unwrap(), ["ana"]);
    let mine = flow.mine.unwrap();
    // El PR propio también sale al buscar revisiones en el repo: una vez.
    assert_eq!(mine.pulls.len(), 1);
    assert_eq!(mine.pulls[0].0, target);
    // Las issues asignadas se buscan repo a repo.
    assert_eq!(mine.issues.len(), 1);
    assert_eq!(mine.issues[0].0, target);
}

#[test]
fn azure_full_flow() {
    let s = MockServer::start();
    let base = "/Proyecto/_apis/git/repositories/app";
    let pull = r#"{"pullRequestId":7,"title":"Tema","status":"active",
        "createdBy":{"displayName":"Ana","imageUrl":"https://az.example/ana"},
        "sourceRefName":"refs/heads/tema","targetRefName":"refs/heads/main",
        "lastMergeSourceCommit":{"commitId":"abc"},
        "repository":{"name":"app","project":{"name":"Proyecto"}},
        "reviewers":[{"displayName":"Luis","vote":10}]}"#;
    s.route(
        "GET",
        &format!("{base}/pullrequests"),
        200,
        &format!(r#"{{"value":[{pull}]}}"#),
    );
    s.route("GET", &format!("{base}/pullrequests/7"), 200, pull);
    s.route(
        "GET",
        &format!("{base}/pullrequests/7/threads"),
        200,
        r#"{"value":[{"comments":[{"author":{"displayName":"Bruno"},"content":"ok",
            "commentType":"text"}]}]}"#,
    );
    s.route(
        "GET",
        &format!("{base}/pullrequests/7/statuses"),
        200,
        r#"{"value":[{"context":{"name":"ci"},"state":"failed"}]}"#,
    );
    s.route("POST", &format!("{base}/pullrequests/7/threads"), 200, "{}");
    s.route(
        "PUT",
        &format!("{base}/pullrequests/7/reviewers/me-id"),
        200,
        "{}",
    );
    s.route("PATCH", &format!("{base}/pullrequests/7"), 200, pull);
    s.route(
        "GET",
        "/_apis/connectionData",
        200,
        r#"{"authenticatedUser":{"id":"me-id","providerDisplayName":"Yo"}}"#,
    );
    s.route(
        "GET",
        "/_apis/git/pullrequests",
        200,
        &format!(r#"{{"value":[{pull}]}}"#),
    );

    let kind = ProviderKind::AzureDevOps;
    // En Azure DevOps la cuenta es la organización.
    let mut org = account(kind, &s);
    org.username = "miorg".into();
    let host = connect(&org, "pat");
    let target = repo(kind, "miorg/Proyecto", "app");
    let pulls = host.pull_requests(&target, ListState::Open).unwrap();
    assert_eq!(pulls[0].state, PrState::Open);
    let detail = host.pull_request(&target, 7).unwrap();
    assert_eq!(detail.comments[0].author, "Bruno");
    assert_eq!(
        detail.pr.author_avatar.as_deref(),
        Some("https://az.example/ana")
    );
    assert_eq!(
        CheckStatus::combine(&detail.checks),
        Some(CheckStatus::Failure)
    );
    host.comment(&target, Thread::PullRequest(7), "hola")
        .unwrap();
    host.merge_pull_request(&target, 7, MergeMethod::Squash)
        .unwrap();
    // Las issues son los work items del proyecto.
    s.route(
        "POST",
        "/Proyecto/_apis/wit/wiql",
        200,
        r#"{"workItems":[]}"#,
    );
    assert_eq!(host.issues(&target, ListState::Open), Ok(Vec::new()));
    let mine = host.my_items().unwrap();
    // Creador y revisor devuelven el mismo PR: aparece una vez.
    assert_eq!(mine.pulls.len(), 1);
    assert_eq!(mine.pulls[0].0, target);
    let criteria: Vec<String> = s
        .requests()
        .into_iter()
        .filter(|r| r.target.starts_with("/_apis/git/pullrequests"))
        .map(|r| r.target)
        .collect();
    assert!(criteria[0].contains("searchCriteria.creatorId=me-id"));
    assert!(criteria[1].contains("searchCriteria.reviewerId=me-id"));
    let merge = s
        .requests()
        .into_iter()
        .find(|r| r.method == "PATCH")
        .unwrap();
    assert!(merge.body.contains(r#""mergeStrategy":"squash""#));
}

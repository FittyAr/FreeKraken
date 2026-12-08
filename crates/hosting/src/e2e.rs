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
#[allow(
    clippy::too_many_lines,
    reason = "rutas simuladas y llamadas esperadas"
)]
fn bitbucket_server_full_flow() {
    let s = MockServer::start();
    let base = "/rest/api/1.0/projects/PROY/repos/app";
    let repo_json = r#"{"slug":"app","project":{"key":"PROY"},"public":false,
        "links":{"clone":[{"name":"http","href":"https://git.dc.test/scm/proy/app.git"},
        {"name":"ssh","href":"ssh://git@git.dc.test:7999/proy/app.git"}],
        "self":[{"href":"https://git.dc.test/projects/PROY/repos/app/browse"}]}}"#;
    let pull = format!(
        r#"{{"id":7,"version":3,"title":"Tema","description":"Cuerpo","state":"OPEN",
        "author":{{"user":{{"name":"ana","displayName":"Ana",
            "avatarUrl":"/users/ana/avatar.png?s=64"}}}},
        "fromRef":{{"id":"refs/heads/tema","displayId":"tema","latestCommit":"abc",
            "repository":{repo_json}}},
        "toRef":{{"id":"refs/heads/main","displayId":"main","repository":{repo_json}}},
        "reviewers":[{{"user":{{"name":"luis"}},"status":"NEEDS_WORK"}},
            {{"user":{{"name":"eva"}},"status":"APPROVED"}}],
        "participants":[],"updatedDate":1767225600000,
        "links":{{"self":[{{"href":"https://git.dc.test/projects/PROY/repos/app/pull-requests/7"}}]}}}}"#
    );
    s.route(
        "GET",
        &format!("{base}/pull-requests"),
        200,
        &format!(r#"{{"values":[{pull}],"isLastPage":true}}"#),
    );
    s.route("GET", &format!("{base}/pull-requests/7"), 200, &pull);
    s.route(
        "GET",
        &format!("{base}/pull-requests/7/activities"),
        200,
        r#"{"values":[
            {"action":"COMMENTED","comment":{"text":"Mejor así:\n```suggestion\nlet x = 2;\n```",
                "author":{"name":"luis"},"createdDate":1767225700000},
             "commentAnchor":{"path":"src/a.rs","line":4,"lineType":"ADDED","fileType":"TO"}},
            {"action":"COMMENTED","comment":{"text":"ok","author":{"name":"bruno"},
                "createdDate":1767225600000}},
            {"action":"APPROVED","user":{"name":"eva"}}],"isLastPage":true}"#,
    );
    s.route(
        "GET",
        "/rest/build-status/1.0/commits/abc",
        200,
        r#"{"values":[{"key":"ci","name":"CI","state":"FAILED","url":"https://ci/1"}],
            "isLastPage":true}"#,
    );
    s.route(
        "POST",
        &format!("{base}/pull-requests/7/comments"),
        201,
        "{}",
    );
    s.route(
        "PUT",
        &format!("{base}/pull-requests/7/participants/yo"),
        200,
        "{}",
    );
    s.route("POST", &format!("{base}/pull-requests/7/merge"), 200, &pull);
    s.route(
        "GET",
        "/rest/api/1.0/users",
        200,
        r#"{"values":[{"name":"ana","displayName":"Ana"},{"name":"luis"}],"isLastPage":true}"#,
    );
    s.route(
        "GET",
        "/rest/api/1.0/dashboard/pull-requests",
        200,
        &format!(r#"{{"values":[{pull}],"isLastPage":true}}"#),
    );

    let kind = ProviderKind::BitbucketServer;
    let host = connect(&account(kind, &s), "token-http");
    let target = repo(kind, "PROY", "app");
    let flow = run(host.as_ref(), &target, 7, 5);
    assert_eq!(flow.pulls, 1);
    let pr = &flow.detail.pr;
    assert_eq!(
        (pr.author.as_str(), pr.source_branch.as_str()),
        ("ana", "tema")
    );
    assert_eq!(pr.reviewers, ["luis", "eva"]);
    // El avatar relativo pasa a absoluto en el servidor de la cuenta.
    assert_eq!(
        pr.author_avatar.as_deref(),
        Some(format!("{}/users/ana/avatar.png?s=64", s.base).as_str())
    );
    assert!(!pr.from_fork);
    assert_eq!(pr.updated, 1_767_225_600);
    // Solo el comentario general; el de la línea es de revisión.
    assert_eq!(flow.detail.comments.len(), 1);
    assert_eq!(flow.detail.comments[0].author, "bruno");
    assert_eq!(flow.detail.head_sha.as_deref(), Some("abc"));
    assert_eq!(
        CheckStatus::combine(&flow.detail.checks),
        Some(CheckStatus::Failure)
    );
    assert_eq!(
        flow.verdicts,
        [
            ("luis".into(), ReviewVerdict::RequestChanges),
            ("eva".into(), ReviewVerdict::Approve)
        ]
    );
    // Sin issues propias (se enlaza con Jira) ni relanzar checks.
    assert_eq!(flow.issues, Err(HostError::Unsupported));
    assert_eq!(flow.issue_edits, Err(HostError::Unsupported));
    assert_eq!(flow.rerun, Err(HostError::Unsupported));
    assert_eq!(flow.people.unwrap(), ["ana", "luis"]);
    let mine = flow.mine.unwrap();
    // Propio y con revisión pedida: el mismo PR, una vez.
    assert_eq!(mine.pulls.len(), 1);
    assert_eq!(mine.pulls[0].0, target);
    // Las sugerencias salen de los comentarios anclados.
    let review = host.review_comments(&target, 7).unwrap();
    assert_eq!(review.len(), 1);
    assert_eq!(
        (review[0].path.as_str(), review[0].line),
        ("src/a.rs", Some(4))
    );
    assert_eq!(crate::suggestions(&review[0]).len(), 1);

    let sent = s.requests();
    assert!(
        sent.iter()
            .all(|r| r.header("authorization") == Some("Bearer token-http"))
    );
    // El merge lleva la versión del PR y la estrategia.
    let merge = sent
        .iter()
        .find(|r| r.method == "POST" && r.target.contains("/merge"))
        .unwrap();
    assert!(merge.target.ends_with("?version=3"), "{}", merge.target);
    assert!(merge.body.contains(r#""strategyId":"squash""#));
    let approve = sent.iter().find(|r| r.method == "PUT").unwrap();
    assert!(approve.body.contains(r#""status":"APPROVED""#));
    let people = sent
        .iter()
        .find(|r| r.target.starts_with("/rest/api/1.0/users?"))
        .unwrap();
    assert!(people.target.contains("permission.1.projectKey=PROY"));
    assert_called(
        &s,
        &[
            ("GET", "/rest/api/1.0/dashboard/pull-requests"),
            (
                "POST",
                "/rest/api/1.0/projects/PROY/repos/app/pull-requests/7/comments",
            ),
        ],
    );
}

#[test]
fn bitbucket_server_accounts_pages_and_rules() {
    let s = MockServer::start();
    // La cuenta sin usuario lo toma de la cabecera `X-AUSERNAME`.
    s.route_with(
        "GET",
        "/rest/api/1.0/application-properties",
        200,
        r#"{"version":"9.4.1"}"#,
        &[("X-AUSERNAME", "yo")],
    );
    s.route(
        "GET",
        "/rest/api/1.0/users/yo",
        200,
        r#"{"name":"yo","displayName":"Yo Mismo","emailAddress":"yo@empresa.test"}"#,
    );
    s.route(
        "GET",
        "/rest/api/1.0/repos",
        200,
        r#"{"values":[{"slug":"app","project":{"key":"PROY"},"public":true,
            "origin":{"slug":"app","project":{"key":"BASE"},
                "links":{"clone":[{"name":"http","href":"https://git.dc.test/scm/base/app.git"}]}},
            "links":{"clone":[{"name":"http","href":"https://git.dc.test/scm/proy/app.git"}],
                "self":[{"href":"https://git.dc.test/projects/PROY/repos/app/browse"}]}}],
            "isLastPage":false,"nextPageStart":1}"#,
    );
    s.route(
        "GET",
        "/rest/branch-permissions/2.0/projects/PROY/repos/app/restrictions",
        200,
        r#"{"values":[
            {"type":"no-deletes","matcher":{"id":"refs/heads/tema","displayId":"tema","type":{"id":"BRANCH"}}},
            {"type":"pull-request-only","matcher":{"id":"release/*","type":{"id":"PATTERN"}}},
            {"type":"read-only","matcher":{"id":"refs/heads/main","displayId":"main","type":{"id":"BRANCH"}}},
            {"type":"fast-forward-only","matcher":{"id":"development","displayId":"Development","type":{"id":"MODEL_BRANCH"}}},
            {"type":"pull-request-only","matcher":{"id":"HOTFIX","displayId":"Hotfix","type":{"id":"MODEL_CATEGORY"}}}],
            "isLastPage":true}"#,
    );
    s.route(
        "GET",
        "/rest/branch-utils/1.0/projects/PROY/repos/app/branchmodel",
        200,
        r#"{"development":{"id":"refs/heads/develop","displayId":"develop"},
            "types":[{"id":"HOTFIX","displayName":"Hotfix","prefix":"hotfix/"},
                     {"id":"FEATURE","displayName":"Feature","prefix":"feature/"}]}"#,
    );
    s.route(
        "GET",
        "/rest/api/1.0/projects/PROY/repos/app/default-branch",
        200,
        r#"{"id":"refs/heads/trunk","displayId":"trunk"}"#,
    );
    s.route(
        "POST",
        "/rest/api/1.0/projects/~yo/repos",
        201,
        r#"{"slug":"nuevo","project":{"key":"~yo"},"links":{"clone":[],"self":[]}}"#,
    );
    let mut acc = account(ProviderKind::BitbucketServer, &s);
    acc.username.clear();
    // También vale la URL de la API.
    acc.api_base = Some(format!("{}/rest/api/1.0/", s.base));
    let host = connect(&acc, "usuario:clave");
    let user = host.current_user().unwrap();
    assert_eq!(
        (user.login.as_str(), user.name.as_deref()),
        ("yo", Some("Yo Mismo"))
    );
    assert_eq!(host.emails().unwrap(), ["yo@empresa.test"]);
    assert_eq!(
        host.server_info().unwrap().version.as_deref(),
        Some("9.4.1")
    );
    let repos = host.repos().unwrap();
    // Dos páginas de la misma respuesta simulada (hasta el tope de
    // páginas, porque nunca llega la última).
    assert!(repos.len() >= 2);
    assert_eq!(repos[0].full_name, "PROY/app");
    // La rama principal llega en otra llamada.
    assert_eq!(repos[0].default_branch.as_deref(), Some("trunk"));
    assert!(repos[0].fork && !repos[0].private);
    assert_eq!(
        repos[0].parent_clone_url.as_deref(),
        Some("https://git.dc.test/scm/base/app.git")
    );
    let pages: Vec<String> = s
        .requests()
        .into_iter()
        .filter(|r| r.target.starts_with("/rest/api/1.0/repos"))
        .map(|r| r.target)
        .collect();
    assert!(!pages[0].contains("start="));
    assert!(pages[1].contains("start=1") && pages[1].contains("permission=REPO_READ"));
    let target = repo(ProviderKind::BitbucketServer, "PROY", "app");
    assert!(host.branch_rules(&target, "main").unwrap().protected);
    assert!(host.branch_rules(&target, "release/2.0").unwrap().protected);
    // `no-deletes` no impide el push.
    assert!(!host.branch_rules(&target, "tema").unwrap().protected);
    // Por el modelo de ramas: la de desarrollo y los hotfix.
    assert!(host.branch_rules(&target, "develop").unwrap().protected);
    assert!(
        host.branch_rules(&target, "hotfix/caida")
            .unwrap()
            .protected
    );
    assert!(!host.branch_rules(&target, "feature/x").unwrap().protected);
    let created = host
        .create_repo(&crate::NewRepo {
            name: "nuevo".into(),
            ..crate::NewRepo::default()
        })
        .unwrap();
    assert_eq!(created.full_name, "~yo/nuevo");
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

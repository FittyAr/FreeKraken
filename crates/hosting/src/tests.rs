#![allow(clippy::unwrap_used, reason = "tests")]

use pretty_assertions::assert_eq;

use crate::mock::MockServer;
use crate::{
    Account, CheckRun, CheckStatus, DeviceFlow, DevicePoll, HostError, ListState, MemoryStore,
    MergeMethod, NewPullRequest, PrState, ProviderKind, RepoRef, Thread, TokenStore as _, connect,
    parse_remote,
};

fn none(_: &str) -> Option<ProviderKind> {
    None
}

fn repo(kind: ProviderKind, owner: &str, name: &str) -> RepoRef {
    RepoRef {
        kind,
        host: kind.default_host().to_owned(),
        owner: owner.to_owned(),
        name: name.to_owned(),
    }
}

fn account(kind: ProviderKind, server: &MockServer) -> Account {
    Account {
        kind,
        host: kind.default_host().to_owned(),
        username: "yo".to_owned(),
        api_base: Some(server.base.clone()),
    }
}

#[test]
fn remotes_of_every_provider() {
    let parse = |url: &str| parse_remote(url, &none);
    let gh = parse("https://github.com/org/proyecto.git").unwrap();
    assert_eq!(gh, repo(ProviderKind::GitHub, "org", "proyecto"));
    assert_eq!(parse("git@github.com:org/proyecto.git"), Some(gh.clone()));
    assert_eq!(
        parse("ssh://git@github.com:22/org/proyecto"),
        Some(gh.clone())
    );
    assert_eq!(
        parse("https://usuario@gitlab.com/grupo/sub/app.git").unwrap(),
        repo(ProviderKind::GitLab, "grupo/sub", "app")
    );
    assert_eq!(
        parse("git@bitbucket.org:equipo/app.git").unwrap(),
        repo(ProviderKind::Bitbucket, "equipo", "app")
    );
    let azure = repo(ProviderKind::AzureDevOps, "miorg/Proyecto", "app");
    assert_eq!(
        parse("https://miorg@dev.azure.com/miorg/Proyecto/_git/app").unwrap(),
        azure
    );
    assert_eq!(
        parse("git@ssh.dev.azure.com:v3/miorg/Proyecto/app").unwrap(),
        azure
    );
    assert_eq!(
        parse("https://miorg.visualstudio.com/Proyecto/_git/app").unwrap(),
        azure
    );
    // Hosts propios: solo si hay una cuenta que los conoce.
    assert_eq!(parse("https://git.empresa.com/a/b.git"), None);
    let known = |host: &str| (host == "git.empresa.com").then_some(ProviderKind::Gitea);
    assert_eq!(
        parse_remote("https://git.empresa.com/a/b.git", &known)
            .unwrap()
            .kind,
        ProviderKind::Gitea
    );
    assert_eq!(parse("/ruta/local/repo"), None);
    // Bitbucket Data Center: `scm/CLAVE/repo` por https (con ruta de
    // contexto o sin ella) y `CLAVE/repo` por ssh.
    let dc = |host: &str| (host == "git.dc.test").then_some(ProviderKind::BitbucketServer);
    let expected = RepoRef {
        kind: ProviderKind::BitbucketServer,
        host: "git.dc.test".into(),
        owner: "PROY".into(),
        name: "app".into(),
    };
    for url in [
        "https://ana@git.dc.test/scm/proy/app.git",
        "https://git.dc.test/bitbucket/scm/PROY/app.git",
        "ssh://git@git.dc.test:7999/proy/app.git",
    ] {
        assert_eq!(parse_remote(url, &dc).as_ref(), Some(&expected), "{url}");
    }
    assert_eq!(
        parse_remote("https://git.dc.test/scm/~ana/x.git", &dc)
            .unwrap()
            .owner,
        "~ana"
    );
}

#[test]
fn accounts_match_their_repos() {
    let mut acc = Account {
        kind: ProviderKind::GitHub,
        host: "github.com".into(),
        username: "yo".into(),
        api_base: None,
    };
    assert!(acc.matches(&repo(ProviderKind::GitHub, "org", "x")));
    assert!(!acc.matches(&repo(ProviderKind::GitLab, "org", "x")));
    acc.kind = ProviderKind::AzureDevOps;
    acc.host = "dev.azure.com".into();
    acc.username = "miorg".into();
    assert!(acc.matches(&repo(ProviderKind::AzureDevOps, "MiOrg/P", "x")));
    assert!(!acc.matches(&repo(ProviderKind::AzureDevOps, "otra/P", "x")));
    assert_eq!(acc.key(), "azure:dev.azure.com:miorg");

    // Servidor propio con puerto: la cuenta lo lleva, el remoto quizá no
    // (o lleva el de ssh).
    let own = Account {
        kind: ProviderKind::Gitea,
        host: "git.casa.test:3300".into(),
        username: "yo".into(),
        api_base: None,
    };
    let known = |host: &str| own.serves_host(host).then_some(own.kind);
    for url in [
        "http://git.casa.test:3300/yo/app.git",
        "ssh://git@git.casa.test:2222/yo/app.git",
        "git@git.casa.test:yo/app.git",
    ] {
        let repo = parse_remote(url, &known).unwrap();
        assert_eq!(repo.host, "git.casa.test");
        assert!(own.matches(&repo), "{url}");
    }
    assert!(!own.serves_host("otro.casa.test"));
    assert_eq!(crate::hostname("yo@[::1]:3000"), "[::1]");
    assert_eq!(crate::hostname("127.0.0.1:3300"), "127.0.0.1");
    assert_eq!(ProviderKind::from_id("gitlab"), Some(ProviderKind::GitLab));
    assert_eq!(
        ProviderKind::GitLab.pull_ref(7).as_deref(),
        Some("merge-requests/7/head")
    );
}

#[test]
fn checks_are_combined() {
    let run = |status| CheckRun {
        name: "ci".into(),
        status,
        url: None,
        id: None,
    };
    assert_eq!(CheckStatus::combine(&[]), None);
    assert_eq!(
        CheckStatus::combine(&[run(CheckStatus::Success), run(CheckStatus::Pending)]),
        Some(CheckStatus::Pending)
    );
    assert_eq!(
        CheckStatus::combine(&[run(CheckStatus::Failure), run(CheckStatus::Pending)]),
        Some(CheckStatus::Failure)
    );
}

#[test]
fn github_lists_pages_and_creates_pull_requests() {
    let server = MockServer::start();
    let next = format!("<{}/page2>; rel=\"next\"", server.base);
    server.route_with(
        "GET",
        "/repos/org/app/pulls",
        200,
        r#"[{"number":1,"title":"Uno","state":"open","draft":true,"user":{"login":"ana"},
            "head":{"ref":"tema","repo":{"full_name":"ana/app","clone_url":"https://x/ana/app.git"}},
            "base":{"ref":"main","repo":{"full_name":"org/app"}},
            "html_url":"https://github.com/org/app/pull/1","updated_at":"2026-01-02T03:04:05Z",
            "labels":[{"name":"bug"}],"requested_reviewers":[{"login":"luis"}]}]"#,
        &[("Link", &next)],
    );
    server.route(
        "GET",
        "/page2",
        200,
        r#"[{"number":2,"title":"Dos","state":"closed","merged_at":"2026-01-01T00:00:00Z",
            "user":{"login":"luis"},"head":{"ref":"b"},"base":{"ref":"main"},"html_url":"u"}]"#,
    );
    server.route(
        "POST",
        "/repos/org/app/pulls",
        201,
        r#"{"number":3,"title":"Nuevo","state":"open","user":{"login":"yo"},
            "head":{"ref":"tema"},"base":{"ref":"main"},"html_url":"u3"}"#,
    );
    server.route(
        "POST",
        "/repos/org/app/pulls/3/requested_reviewers",
        201,
        "{}",
    );
    server.route("POST", "/repos/org/app/issues/3/labels", 200, "[]");
    server.route(
        "PUT",
        "/repos/org/app/pulls/3/merge",
        200,
        r#"{"merged":true}"#,
    );
    server.route(
        "GET",
        "/repos/org/app/issues",
        200,
        r#"[{"number":4,"title":"Issue","state":"open","user":{"login":"ana"},"html_url":"i"},
            {"number":1,"title":"PR","pull_request":{},"user":{"login":"ana"}}]"#,
    );

    let host = connect(&account(ProviderKind::GitHub, &server), "secreto");
    let target = repo(ProviderKind::GitHub, "org", "app");
    let prs = host.pull_requests(&target, ListState::Open).unwrap();
    assert_eq!(prs.len(), 2);
    assert_eq!(prs[0].author, "ana");
    assert!(prs[0].draft && prs[0].from_fork);
    assert_eq!(prs[0].labels, ["bug"]);
    assert_eq!(prs[0].reviewers, ["luis"]);
    assert_eq!(prs[0].updated, 1_767_323_045);
    assert_eq!(prs[1].state, PrState::Merged);

    let created = host
        .create_pull_request(
            &target,
            &NewPullRequest {
                title: "Nuevo".into(),
                source_branch: "tema".into(),
                target_branch: "main".into(),
                reviewers: vec!["luis".into()],
                labels: vec!["bug".into()],
                ..NewPullRequest::default()
            },
        )
        .unwrap();
    assert_eq!(created.number, 3);
    host.merge_pull_request(&target, 3, MergeMethod::Squash)
        .unwrap();
    let issues = host.issues(&target, ListState::Open).unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].number, 4);

    let requests = server.requests();
    assert_eq!(requests[0].header("authorization"), Some("Bearer secreto"));
    assert!(requests[0].target.contains("state=open"));
    let merge = requests.iter().find(|r| r.method == "PUT").unwrap();
    assert_eq!(merge.body, r#"{"merge_method":"squash"}"#);
}

#[test]
fn github_errors_are_typed() {
    let server = MockServer::start();
    server.route("GET", "/user", 401, r#"{"message":"Bad credentials"}"#);
    server.route(
        "GET",
        "/repos/org/app/pulls/9",
        422,
        r#"{"message":"Validation Failed"}"#,
    );
    let host = connect(&account(ProviderKind::GitHub, &server), "x");
    assert_eq!(host.current_user(), Err(HostError::Unauthorized));
    assert_eq!(
        host.pull_request(&repo(ProviderKind::GitHub, "org", "app"), 9),
        Err(HostError::Status {
            code: 422,
            message: "Validation Failed".into()
        })
    );
    assert_eq!(
        host.pull_requests(&repo(ProviderKind::GitHub, "no", "existe"), ListState::Open),
        Err(HostError::NotFound)
    );
}

#[test]
fn gitlab_merge_requests_use_the_encoded_project() {
    let server = MockServer::start();
    server.route(
        "GET",
        "/projects/grupo%2Fsub%2Fapp/merge_requests",
        200,
        r#"[{"iid":5,"title":"MR","description":"d","state":"opened","draft":false,
            "author":{"username":"ana"},"source_branch":"tema","target_branch":"main",
            "source_project_id":1,"target_project_id":1,"web_url":"w","labels":["ui"],
            "reviewers":[{"username":"luis"}]}]"#,
    );
    server.route(
        "POST",
        "/projects/grupo%2Fsub%2Fapp/merge_requests/5/notes",
        201,
        "{}",
    );
    let host = connect(&account(ProviderKind::GitLab, &server), "glpat");
    let target = repo(ProviderKind::GitLab, "grupo/sub", "app");
    let mrs = host.pull_requests(&target, ListState::Open).unwrap();
    assert_eq!(mrs[0].number, 5);
    assert_eq!(mrs[0].labels, ["ui"]);
    assert!(!mrs[0].from_fork);
    host.comment(&target, Thread::PullRequest(5), "hola")
        .unwrap();
    assert_eq!(
        host.merge_pull_request(&target, 5, MergeMethod::Rebase),
        Err(HostError::Unsupported)
    );
    let requests = server.requests();
    assert_eq!(requests[0].header("private-token"), Some("glpat"));
    assert!(requests[0].target.contains("state=opened"));
}

#[test]
fn gitea_bitbucket_and_azure() {
    let server = MockServer::start();
    server.route("POST", "/repos/o/r/pulls/2/merge", 200, "");
    let gitea = connect(&account(ProviderKind::Gitea, &server), "tk");
    gitea
        .merge_pull_request(&repo(ProviderKind::Gitea, "o", "r"), 2, MergeMethod::Rebase)
        .unwrap();
    let merge = server.requests().pop().unwrap();
    assert_eq!(merge.header("authorization"), Some("token tk"));
    assert_eq!(merge.body, r#"{"Do":"rebase"}"#);

    let next = format!("{}/bb2", server.base);
    server.route(
        "GET",
        "/repositories/eq/app/pullrequests",
        200,
        &format!(
            r#"{{"values":[{{"id":1,"title":"A","state":"OPEN","author":{{"display_name":"Ana"}},
                "source":{{"branch":{{"name":"t"}}}},"destination":{{"branch":{{"name":"main"}}}},
                "links":{{"html":{{"href":"h"}}}}}}],"next":"{next}"}}"#
        ),
    );
    server.route(
        "GET",
        "/bb2",
        200,
        r#"{"values":[{"id":2,"title":"B","state":"OPEN","author":{"display_name":"Luis"}}]}"#,
    );
    server.route("GET", "/repositories/eq/app/issues", 404, "{}");
    let bb = connect(&account(ProviderKind::Bitbucket, &server), "yo:clave");
    let target = repo(ProviderKind::Bitbucket, "eq", "app");
    let prs = bb.pull_requests(&target, ListState::Open).unwrap();
    assert_eq!(prs.iter().map(|p| p.number).collect::<Vec<_>>(), [1, 2]);
    // Sin gestor de issues, el repo no las admite.
    assert_eq!(
        bb.issues(&target, ListState::Open),
        Err(HostError::Unsupported)
    );
    let auth = server
        .requests()
        .iter()
        .rev()
        .find(|r| r.target.starts_with("/repositories"))
        .and_then(|r| r.header("authorization").map(str::to_owned));
    assert_eq!(auth.as_deref(), Some("Basic eW86Y2xhdmU="));

    server.route(
        "GET",
        "/Proyecto/_apis/git/repositories/app/pullrequests",
        200,
        r#"{"value":[{"pullRequestId":8,"title":"Az","status":"active","isDraft":true,
            "createdBy":{"displayName":"Ana"},"sourceRefName":"refs/heads/tema",
            "targetRefName":"refs/heads/main","creationDate":"2026-01-01T00:00:00Z"}]}"#,
    );
    let az = connect(&account(ProviderKind::AzureDevOps, &server), "pat");
    let target = repo(ProviderKind::AzureDevOps, "miorg/Proyecto", "app");
    let prs = az.pull_requests(&target, ListState::Open).unwrap();
    assert_eq!(prs[0].source_branch, "tema");
    assert!(prs[0].draft);
    assert_eq!(
        prs[0].web_url,
        "https://dev.azure.com/miorg/Proyecto/_git/app/pullrequest/8"
    );
    // Sin la API de work items (404), el repo no admite issues.
    assert_eq!(
        az.issues(&target, ListState::Open),
        Err(HostError::Unsupported)
    );
}

#[test]
fn device_flow_polls_until_the_token_arrives() {
    let server = MockServer::start();
    server.route(
        "POST",
        "/code",
        200,
        r#"{"device_code":"dc","user_code":"ABCD-1234","verification_uri":"https://x/device","interval":1}"#,
    );
    server.route(
        "POST",
        "/token",
        200,
        r#"{"error":"authorization_pending"}"#,
    );
    let flow = DeviceFlow::with_urls(
        format!("{}/code", server.base),
        format!("{}/token", server.base),
        "cliente",
        "repo",
    );
    let code = flow.start().unwrap();
    assert_eq!(code.user_code, "ABCD-1234");
    assert_eq!(flow.poll(&code).unwrap(), DevicePoll::Pending);
    let sent = server.requests().pop().unwrap();
    assert!(sent.body.contains("device_code=dc"));
    assert!(DeviceFlow::new(ProviderKind::Bitbucket, "bitbucket.org", "x").is_none());
}

#[test]
fn memory_store_keeps_tokens_per_account() {
    let store = MemoryStore::default();
    let acc = Account {
        kind: ProviderKind::GitHub,
        host: "github.com".into(),
        username: "yo".into(),
        api_base: None,
    };
    assert_eq!(store.get(&acc), Err(HostError::MissingToken));
    store.set(&acc, "t1").unwrap();
    assert_eq!(store.get(&acc).unwrap(), "t1");
    store.delete(&acc).unwrap();
    assert_eq!(store.get(&acc), Err(HostError::MissingToken));
}

#[test]
fn issues_show_their_comments_and_can_be_edited_and_closed() {
    use crate::{IssueState, IssueUpdate};

    let server = MockServer::start();
    server.route(
        "GET",
        "/repos/org/app/issues/4/comments",
        200,
        r#"[{"user":{"login":"luis"},"body":"Me pasa también","created_at":"2026-01-02T03:04:05Z"}]"#,
    );
    server.route(
        "PATCH",
        "/repos/org/app/issues/4",
        200,
        r#"{"number":4,"title":"Nuevo título","body":"","state":"closed","user":{"login":"ana"},
            "labels":[],"html_url":"w","updated_at":"2026-01-02T03:04:05Z"}"#,
    );
    let host = connect(&account(ProviderKind::GitHub, &server), "x");
    let target = repo(ProviderKind::GitHub, "org", "app");
    let comments = host.issue_comments(&target, 4).unwrap();
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0].author, "luis");
    let closed = host
        .update_issue(
            &target,
            4,
            &IssueUpdate {
                title: Some("Nuevo título".into()),
                open: Some(false),
                ..IssueUpdate::default()
            },
        )
        .unwrap();
    assert_eq!(closed.state, IssueState::Closed);
    let patch = server
        .requests()
        .into_iter()
        .find(|r| r.method == "PATCH")
        .unwrap();
    let sent: serde_json::Value = serde_json::from_str(&patch.body).unwrap();
    assert_eq!(
        sent,
        serde_json::json!({ "state": "closed", "title": "Nuevo título" })
    );

    // GitLab cierra con `state_event` y no muestra las notas del sistema.
    let server = MockServer::start();
    server.route(
        "GET",
        "/projects/g%2Fapp/issues/7/notes",
        200,
        r#"[{"system":true,"author":{"username":"bot"},"body":"cerró","created_at":"2026-01-02T03:04:05Z"},
            {"system":false,"author":{"username":"ana"},"body":"hola","created_at":"2026-01-02T03:04:05Z"}]"#,
    );
    server.route(
        "PUT",
        "/projects/g%2Fapp/issues/7",
        200,
        r#"{"iid":7,"title":"t","description":"","state":"opened","author":{"username":"ana"},
            "labels":[],"web_url":"w","updated_at":"2026-01-02T03:04:05Z"}"#,
    );
    let host = connect(&account(ProviderKind::GitLab, &server), "glpat");
    let target = repo(ProviderKind::GitLab, "g", "app");
    let notes = host.issue_comments(&target, 7).unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].body, "hola");
    let reopened = host
        .update_issue(
            &target,
            7,
            &IssueUpdate {
                open: Some(true),
                ..IssueUpdate::default()
            },
        )
        .unwrap();
    assert_eq!(reopened.state, IssueState::Open);
    let put = server
        .requests()
        .into_iter()
        .find(|r| r.method == "PUT")
        .unwrap();
    assert_eq!(put.body, r#"{"state_event":"reopen"}"#);
}

#[test]
fn pull_request_reviews_are_listed_and_submitted() {
    use crate::{ReviewVerdict, latest_verdicts};

    let server = MockServer::start();
    server.route(
        "GET",
        "/repos/org/app/pulls/3/reviews",
        200,
        r#"[{"user":{"login":"luis"},"state":"CHANGES_REQUESTED","body":"Falta un test","submitted_at":"2026-01-02T03:04:05Z"},
            {"user":{"login":"luis"},"state":"COMMENTED","body":"Y otra cosa","submitted_at":"2026-01-02T03:05:05Z"},
            {"user":{"login":"eva"},"state":"APPROVED","body":"","submitted_at":"2026-01-02T03:06:05Z"},
            {"user":{"login":"yo"},"state":"PENDING","body":"borrador"}]"#,
    );
    server.route("POST", "/repos/org/app/pulls/3/reviews", 200, "{}");
    let host = connect(&account(ProviderKind::GitHub, &server), "x");
    let target = repo(ProviderKind::GitHub, "org", "app");
    let reviews = host.reviews(&target, 3).unwrap();
    assert_eq!(reviews.len(), 3, "el borrador no cuenta");
    assert_eq!(
        latest_verdicts(&reviews),
        vec![
            ("luis".to_owned(), ReviewVerdict::RequestChanges),
            ("eva".to_owned(), ReviewVerdict::Approve)
        ]
    );
    host.submit_review(&target, 3, ReviewVerdict::Approve, "Bien")
        .unwrap();
    let post = server
        .requests()
        .into_iter()
        .find(|r| r.method == "POST")
        .unwrap();
    let sent: serde_json::Value = serde_json::from_str(&post.body).unwrap();
    assert_eq!(
        sent,
        serde_json::json!({ "event": "APPROVE", "body": "Bien" })
    );

    // Gitea usa otros nombres para el mismo evento.
    let server = MockServer::start();
    server.route("POST", "/repos/org/app/pulls/3/reviews", 200, "{}");
    let host = connect(&account(ProviderKind::Gitea, &server), "x");
    host.submit_review(&target, 3, ReviewVerdict::Approve, "")
        .unwrap();
    let sent: serde_json::Value = serde_json::from_str(&server.requests()[0].body).unwrap();
    assert_eq!(sent["event"], "APPROVED");
}

#[test]
fn account_items_follow_every_page() {
    let s = MockServer::start();
    let item = |number: u64| {
        format!(
            r#"{{"number":{number},"title":"PR {number}","state":"open","user":{{"login":"yo"}},
                "repository_url":"{}/repos/o/r","html_url":"x","pull_request":{{}}}}"#,
            s.base
        )
    };
    let next = format!(r#"<{}/search/page2>; rel="next""#, s.base);
    s.route_with(
        "GET",
        "/search/issues",
        200,
        &format!(r#"{{"items":[{}]}}"#, item(1)),
        &[("Link", &next)],
    );
    s.route(
        "GET",
        "/search/page2",
        200,
        &format!(r#"{{"items":[{}]}}"#, item(2)),
    );
    let host = connect(&account(ProviderKind::GitHub, &s), "t");
    let mine = host.my_items().unwrap();
    let numbers: Vec<u64> = mine.pulls.iter().map(|(_, pr)| pr.number).collect();
    assert_eq!(numbers, [1, 2]);
    let first = s
        .requests()
        .into_iter()
        .find(|r| r.target.starts_with("/search/issues"))
        .unwrap();
    assert!(first.target.contains("per_page=100"), "{}", first.target);
    assert!(first.target.contains("sort=updated"), "{}", first.target);
}

#[test]
fn gitlab_account_items_follow_every_page() {
    let s = MockServer::start();
    let mr = |iid: u64| {
        format!(
            r#"{{"iid":{iid},"title":"MR {iid}","state":"opened","author":{{"username":"yo"}},
                "references":{{"full":"g/app!{iid}"}},"web_url":"x"}}"#
        )
    };
    let next = format!(r#"<{}/merge_requests_p2>; rel="next""#, s.base);
    s.route_with(
        "GET",
        "/merge_requests",
        200,
        &format!("[{}]", mr(1)),
        &[("Link", &next)],
    );
    s.route("GET", "/merge_requests_p2", 200, &format!("[{}]", mr(2)));
    s.route("GET", "/issues", 200, "[]");
    let host = connect(&account(ProviderKind::GitLab, &s), "t");
    let mine = host.my_items().unwrap();
    let numbers: Vec<u64> = mine.pulls.iter().map(|(_, pr)| pr.number).collect();
    assert_eq!(numbers, [1, 2]);
}

#[test]
fn remote_repos_know_if_archived_and_their_parent() {
    let s = MockServer::start();
    s.route(
        "GET",
        "/user/repos",
        200,
        r#"[{"full_name":"yo/app","clone_url":"c","html_url":"h","archived":true,"fork":true,
            "parent":{"clone_url":"https://github.com/org/app.git"}}]"#,
    );
    let gh = connect(&account(ProviderKind::GitHub, &s), "t");
    let repos = gh.repos().unwrap();
    assert!(repos[0].archived && repos[0].fork);
    assert_eq!(
        repos[0].parent_clone_url.as_deref(),
        Some("https://github.com/org/app.git")
    );
    assert_eq!(repos[0].owner(), "yo");

    let s = MockServer::start();
    s.route(
        "GET",
        "/projects",
        200,
        r#"[{"path_with_namespace":"grupo/sub/app","http_url_to_repo":"c","web_url":"w",
            "archived":true,"forked_from_project":{"http_url_to_repo":"https://gitlab.com/o/app.git"}}]"#,
    );
    let gl = connect(&account(ProviderKind::GitLab, &s), "t");
    let repos = gl.repos().unwrap();
    assert!(repos[0].archived && repos[0].fork);
    assert_eq!(
        repos[0].parent_clone_url.as_deref(),
        Some("https://gitlab.com/o/app.git")
    );
    assert_eq!(repos[0].owner(), "grupo/sub");

    let s = MockServer::start();
    s.route(
        "GET",
        "/repositories",
        200,
        r#"{"values":[{"full_name":"eq/app","links":{"html":{"href":"h"}},
            "parent":{"full_name":"otro/app","links":{"html":{"href":"https://bitbucket.org/otro/app"}}}},
            {"full_name":"eq/b","parent":null}]}"#,
    );
    let bb = connect(&account(ProviderKind::Bitbucket, &s), "t");
    let repos = bb.repos().unwrap();
    assert_eq!(
        repos[0].parent_clone_url.as_deref(),
        Some("https://bitbucket.org/otro/app.git")
    );
    assert_eq!(repos[1].parent_clone_url, None);
    assert!(!repos[1].fork);

    let s = MockServer::start();
    s.route(
        "GET",
        "/_apis/git/repositories",
        200,
        r#"{"value":[{"name":"app","project":{"name":"P"},"remoteUrl":"r","isDisabled":true,
            "isFork":true,"parentRepository":{"remoteUrl":"https://dev.azure.com/o/P/_git/base"}}]}"#,
    );
    let az = connect(&account(ProviderKind::AzureDevOps, &s), "t");
    let repos = az.repos().unwrap();
    assert!(repos[0].archived && repos[0].fork);
    assert_eq!(
        repos[0].parent_clone_url.as_deref(),
        Some("https://dev.azure.com/o/P/_git/base")
    );
    assert_eq!(repos[0].owner(), "P");
}

#[test]
fn forks_of_a_repo() {
    let cases = [
        (
            ProviderKind::GitHub,
            "/repos/org/app/forks",
            r#"[{"full_name":"ana/app","clone_url":"c","ssh_url":"git@github.com:ana/app.git"}]"#,
        ),
        (
            ProviderKind::GitLab,
            "/projects/org%2Fapp/forks",
            r#"[{"path_with_namespace":"ana/app","http_url_to_repo":"c"}]"#,
        ),
        (
            ProviderKind::Gitea,
            "/repos/org/app/forks",
            r#"[{"full_name":"ana/app","clone_url":"c"}]"#,
        ),
        (
            ProviderKind::Bitbucket,
            "/repositories/org/app/forks",
            r#"{"values":[{"full_name":"ana/app"}]}"#,
        ),
    ];
    for (kind, path, body) in cases {
        let s = MockServer::start();
        s.route("GET", path, 200, body);
        let host = connect(&account(kind, &s), "t");
        let forks = host.forks(&repo(kind, "org", "app")).unwrap();
        assert_eq!(forks.len(), 1, "{kind:?}");
        assert_eq!(forks[0].full_name, "ana/app", "{kind:?}");
    }
    let s = MockServer::start();
    let azure = connect(&account(ProviderKind::AzureDevOps, &s), "t");
    let repo = repo(ProviderKind::AzureDevOps, "o/P", "app");
    assert!(matches!(azure.forks(&repo), Err(HostError::Unsupported)));
}

/// Cuerpo JSON de la primera petición `method` a `path`.
fn sent_to(server: &MockServer, method: &str, path: &str) -> serde_json::Value {
    let request = server
        .requests()
        .into_iter()
        .find(|r| r.method == method && r.target.split('?').next() == Some(path))
        .unwrap_or_else(|| panic!("falta {method} {path}"));
    serde_json::from_str(&request.body).unwrap()
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "rutas simuladas y llamadas esperadas"
)]
fn assignees_are_read_and_sent() {
    use crate::{IssueUpdate, NewIssue};
    use serde_json::json;

    // GitHub: en las issues van en el cuerpo; en los PRs, después, con el
    // endpoint de asignados de la issue.
    let s = MockServer::start();
    let issue = r#"{"number":4,"title":"t","state":"open","user":{"login":"ana"},
        "assignees":[{"login":"luis"},{"login":"eva"}],"html_url":"i"}"#;
    s.route("POST", "/repos/o/r/issues", 201, issue);
    s.route("PATCH", "/repos/o/r/issues/4", 200, issue);
    s.route(
        "POST",
        "/repos/o/r/pulls",
        201,
        r#"{"number":3,"title":"t","state":"open","user":{"login":"yo"},"html_url":"u"}"#,
    );
    s.route("POST", "/repos/o/r/issues/3/assignees", 201, "{}");
    let gh = connect(&account(ProviderKind::GitHub, &s), "t");
    let target = repo(ProviderKind::GitHub, "o", "r");
    let created = gh
        .create_issue(
            &target,
            &NewIssue {
                title: "t".into(),
                assignees: vec!["luis".into()],
                ..NewIssue::default()
            },
        )
        .unwrap();
    assert_eq!(created.assignees, ["luis", "eva"]);
    assert_eq!(
        sent_to(&s, "POST", "/repos/o/r/issues")["assignees"],
        json!(["luis"])
    );
    gh.update_issue(
        &target,
        4,
        &IssueUpdate {
            assignees: Some(Vec::new()),
            ..IssueUpdate::default()
        },
    )
    .unwrap();
    assert_eq!(
        sent_to(&s, "PATCH", "/repos/o/r/issues/4"),
        json!({ "assignees": [] })
    );
    gh.create_pull_request(
        &target,
        &NewPullRequest {
            title: "t".into(),
            assignees: vec!["eva".into()],
            ..NewPullRequest::default()
        },
    )
    .unwrap();
    assert_eq!(
        sent_to(&s, "POST", "/repos/o/r/issues/3/assignees"),
        json!({ "assignees": ["eva"] })
    );

    // GitLab: los asignados van por id.
    let s = MockServer::start();
    s.route("GET", "/users", 200, r#"[{"id":42,"username":"luis"}]"#);
    let issue = r#"{"iid":5,"title":"t","state":"opened","author":{"username":"ana"},
        "assignees":[{"username":"luis"}],"web_url":"w"}"#;
    s.route("POST", "/projects/g%2Fapp/issues", 201, issue);
    s.route("PUT", "/projects/g%2Fapp/issues/5", 200, issue);
    let gl = connect(&account(ProviderKind::GitLab, &s), "t");
    let target = repo(ProviderKind::GitLab, "g", "app");
    let created = gl
        .create_issue(
            &target,
            &NewIssue {
                title: "t".into(),
                assignees: vec!["luis".into()],
                ..NewIssue::default()
            },
        )
        .unwrap();
    assert_eq!(created.assignees, ["luis"]);
    assert_eq!(
        sent_to(&s, "POST", "/projects/g%2Fapp/issues")["assignee_ids"],
        json!([42])
    );
    gl.update_issue(
        &target,
        5,
        &IssueUpdate {
            assignees: Some(vec!["luis".into()]),
            ..IssueUpdate::default()
        },
    )
    .unwrap();
    assert_eq!(
        sent_to(&s, "PUT", "/projects/g%2Fapp/issues/5"),
        json!({ "assignee_ids": [42] })
    );

    // Bitbucket: uno solo, buscado entre los miembros por su apodo.
    let s = MockServer::start();
    s.route(
        "GET",
        "/workspaces/eq/members",
        200,
        r#"{"values":[{"user":{"display_name":"Luis","nickname":"luis","uuid":"{u-1}","account_id":"a-1"}}]}"#,
    );
    let issue = r#"{"id":6,"title":"t","state":"new","reporter":{"display_name":"Ana"},
        "assignee":{"display_name":"Luis","nickname":"luis"},"links":{"html":{"href":"i"}}}"#;
    s.route("POST", "/repositories/eq/app/issues", 201, issue);
    s.route("PUT", "/repositories/eq/app/issues/6", 200, issue);
    let bb = connect(&account(ProviderKind::Bitbucket, &s), "t");
    let target = repo(ProviderKind::Bitbucket, "eq", "app");
    let created = bb
        .create_issue(
            &target,
            &NewIssue {
                title: "t".into(),
                assignees: vec!["luis".into(), "eva".into()],
                ..NewIssue::default()
            },
        )
        .unwrap();
    assert_eq!(created.assignees, ["luis"]);
    assert_eq!(
        sent_to(&s, "POST", "/repositories/eq/app/issues")["assignee"],
        json!({ "uuid": "{u-1}", "account_id": "a-1" })
    );
    bb.update_issue(
        &target,
        6,
        &IssueUpdate {
            assignees: Some(Vec::new()),
            ..IssueUpdate::default()
        },
    )
    .unwrap();
    assert_eq!(
        sent_to(&s, "PUT", "/repositories/eq/app/issues/6"),
        json!({ "assignee": null })
    );

    // Gitea: también en la creación del PR.
    let s = MockServer::start();
    s.route(
        "POST",
        "/repos/o/r/pulls",
        201,
        r#"{"number":3,"title":"t","state":"open","user":{"login":"yo"},"html_url":"u"}"#,
    );
    let gt = connect(&account(ProviderKind::Gitea, &s), "t");
    gt.create_pull_request(
        &repo(ProviderKind::Gitea, "o", "r"),
        &NewPullRequest {
            title: "t".into(),
            assignees: vec!["eva".into()],
            ..NewPullRequest::default()
        },
    )
    .unwrap();
    assert_eq!(
        sent_to(&s, "POST", "/repos/o/r/pulls")["assignees"],
        json!(["eva"])
    );
}

#[test]
fn pull_requests_can_be_edited_closed_and_reopened() {
    use crate::PullUpdate;
    use serde_json::json;

    let close = PullUpdate {
        title: Some("Nuevo".into()),
        open: Some(false),
        ..PullUpdate::default()
    };
    let reopen = PullUpdate {
        open: Some(true),
        ..PullUpdate::default()
    };

    // GitHub y Gitea: `PATCH pulls/N` con el estado.
    for kind in [ProviderKind::GitHub, ProviderKind::Gitea] {
        let s = MockServer::start();
        s.route(
            "PATCH",
            "/repos/o/r/pulls/3",
            200,
            r#"{"number":3,"title":"Nuevo","state":"closed","user":{"login":"yo"},"html_url":"u"}"#,
        );
        let host = connect(&account(kind, &s), "t");
        let pr = host
            .update_pull_request(&repo(kind, "o", "r"), 3, &close)
            .unwrap();
        assert_eq!(pr.state, PrState::Closed);
        assert_eq!(
            sent_to(&s, "PATCH", "/repos/o/r/pulls/3"),
            json!({ "title": "Nuevo", "state": "closed" })
        );
    }

    // GitLab: `state_event`.
    let s = MockServer::start();
    s.route(
        "PUT",
        "/projects/g%2Fapp/merge_requests/5",
        200,
        r#"{"iid":5,"title":"t","state":"opened","author":{"username":"yo"},"web_url":"w"}"#,
    );
    let gl = connect(&account(ProviderKind::GitLab, &s), "t");
    let pr = gl
        .update_pull_request(&repo(ProviderKind::GitLab, "g", "app"), 5, &reopen)
        .unwrap();
    assert_eq!(pr.state, PrState::Open);
    assert_eq!(
        sent_to(&s, "PUT", "/projects/g%2Fapp/merge_requests/5"),
        json!({ "state_event": "reopen" })
    );

    // Bitbucket: el título con PUT y el cierre con `decline`; no reabre.
    let s = MockServer::start();
    let pull = r#"{"id":7,"title":"Nuevo","state":"OPEN","author":{"display_name":"Yo"}}"#;
    s.route("PUT", "/repositories/eq/app/pullrequests/7", 200, pull);
    s.route(
        "POST",
        "/repositories/eq/app/pullrequests/7/decline",
        200,
        &pull.replace("OPEN", "DECLINED"),
    );
    let bb = connect(&account(ProviderKind::Bitbucket, &s), "t");
    let target = repo(ProviderKind::Bitbucket, "eq", "app");
    let pr = bb.update_pull_request(&target, 7, &close).unwrap();
    assert_eq!(pr.state, PrState::Closed);
    assert_eq!(
        sent_to(&s, "PUT", "/repositories/eq/app/pullrequests/7"),
        json!({ "title": "Nuevo" })
    );
    assert_eq!(
        bb.update_pull_request(&target, 7, &reopen),
        Err(HostError::Unsupported)
    );

    // Azure DevOps: cerrar es abandonar.
    let s = MockServer::start();
    s.route(
        "PATCH",
        "/P/_apis/git/repositories/app/pullrequests/8",
        200,
        r#"{"pullRequestId":8,"title":"Nuevo","status":"abandoned"}"#,
    );
    let az = connect(&account(ProviderKind::AzureDevOps, &s), "t");
    let pr = az
        .update_pull_request(&repo(ProviderKind::AzureDevOps, "o/P", "app"), 8, &close)
        .unwrap();
    assert_eq!(pr.state, PrState::Closed);
    assert_eq!(
        sent_to(&s, "PATCH", "/P/_apis/git/repositories/app/pullrequests/8"),
        json!({ "title": "Nuevo", "status": "abandoned" })
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "rutas simuladas y llamadas esperadas"
)]
fn azure_work_items_are_issues() {
    use crate::{IssueState, IssueUpdate, NewIssue};
    use serde_json::json;

    let s = MockServer::start();
    let item = |id: u64, state: &str| {
        format!(
            r#"{{"id":{id},"fields":{{"System.Title":"Falla {id}","System.Description":"<p>Pasos</p>",
                "System.State":"{state}","System.TeamProject":"Mi Proyecto",
                "System.CreatedBy":{{"displayName":"Ana","imageUrl":"https://az.example/ana"}},
                "System.AssignedTo":{{"displayName":"Luis","uniqueName":"luis@x.com"}},
                "System.Tags":"ui; urgente","System.ChangedDate":"2026-01-02T03:04:05.123Z"}}}}"#
        )
    };
    s.route(
        "POST",
        "/Mi%20Proyecto/_apis/wit/wiql",
        200,
        r#"{"workItems":[{"id":3},{"id":9}]}"#,
    );
    s.route(
        "GET",
        "/_apis/wit/workitems",
        200,
        &format!(r#"{{"value":[{},null]}}"#, item(3, "Active")),
    );
    s.route(
        "GET",
        "/Mi%20Proyecto/_apis/wit/workitemtypes",
        200,
        r#"{"value":[{"name":"Task"},{"name":"Bug"}]}"#,
    );
    s.route(
        "POST",
        "/Mi%20Proyecto/_apis/wit/workitems/$Bug",
        200,
        &item(10, "New"),
    );
    s.route(
        "GET",
        "/Mi%20Proyecto/_apis/wit/workItems/3/comments",
        200,
        r#"{"comments":[{"text":"segundo","createdBy":{"displayName":"Luis"},"createdDate":"2026-01-03T00:00:00Z"},
            {"text":"primero","createdBy":{"displayName":"Ana"},"createdDate":"2026-01-02T00:00:00Z"},
            {"text":"x","isDeleted":true,"createdDate":"2026-01-01T00:00:00Z"}]}"#,
    );
    s.route(
        "POST",
        "/Mi%20Proyecto/_apis/wit/workItems/3/comments",
        200,
        "{}",
    );
    s.route(
        "GET",
        "/_apis/wit/workitems/3",
        200,
        r#"{"id":3,"fields":{"System.WorkItemType":"User Story"}}"#,
    );
    s.route(
        "GET",
        "/Mi%20Proyecto/_apis/wit/workitemtypes/User%20Story/states",
        200,
        r#"{"value":[{"name":"New","category":"Proposed"},{"name":"Active","category":"InProgress"},
            {"name":"Closed","category":"Completed"}]}"#,
    );
    s.route("PATCH", "/_apis/wit/workitems/3", 200, &item(3, "Closed"));

    let mut org = account(ProviderKind::AzureDevOps, &s);
    org.username = "miorg".into();
    let az = connect(&org, "pat");
    let target = repo(ProviderKind::AzureDevOps, "miorg/Mi Proyecto", "app");

    let issues = az.issues(&target, ListState::Open).unwrap();
    assert_eq!(issues.len(), 1, "el borrado (null) no cuenta");
    let issue = &issues[0];
    assert_eq!(issue.number, 3);
    assert_eq!(issue.title, "Falla 3");
    assert_eq!(issue.author, "Ana");
    assert_eq!(issue.labels, ["ui", "urgente"]);
    assert_eq!(issue.assignees, ["luis@x.com"]);
    assert_eq!(issue.state, IssueState::Open);
    assert_eq!(
        issue.web_url,
        format!("{}/Mi%20Proyecto/_workitems/edit/3", s.base)
    );
    let requests = s.requests();
    let wiql = requests.iter().find(|r| r.method == "POST").unwrap();
    assert!(wiql.target.contains("%24top=200") || wiql.target.contains("$top=200"));
    let query: serde_json::Value = serde_json::from_str(&wiql.body).unwrap();
    let query = query["query"].as_str().unwrap();
    assert!(query.contains("[System.TeamProject] = @project"), "{query}");
    assert!(query.contains("NOT IN ('Closed'"), "{query}");
    assert!(
        query.ends_with("ORDER BY [System.ChangedDate] DESC"),
        "{query}"
    );
    let batch = requests
        .iter()
        .find(|r| r.target.starts_with("/_apis/wit/workitems?"))
        .unwrap();
    assert!(
        batch.target.contains("ids=3%2C9") || batch.target.contains("ids=3,9"),
        "{}",
        batch.target
    );

    // Crear usa el primer tipo disponible y JSON Patch.
    let created = az
        .create_issue(
            &target,
            &NewIssue {
                title: "Nueva".into(),
                body: "Texto".into(),
                labels: vec!["ui".into()],
                assignees: vec!["luis@x.com".into()],
            },
        )
        .unwrap();
    assert_eq!(created.number, 10);
    let create = s
        .requests()
        .into_iter()
        .find(|r| r.target.contains("/workitems/$Bug"))
        .unwrap();
    assert_eq!(
        create.header("content-type"),
        Some("application/json-patch+json")
    );
    let ops: serde_json::Value = serde_json::from_str(&create.body).unwrap();
    assert_eq!(
        ops,
        json!([
            { "op": "add", "path": "/fields/System.Title", "value": "Nueva" },
            { "op": "add", "path": "/fields/System.Description", "value": "Texto" },
            { "op": "add", "path": "/fields/System.Tags", "value": "ui" },
            { "op": "add", "path": "/fields/System.AssignedTo", "value": "luis@x.com" },
        ])
    );

    // Comentarios, del más antiguo al más nuevo.
    let comments = az.issue_comments(&target, 3).unwrap();
    let bodies: Vec<&str> = comments.iter().map(|c| c.body.as_str()).collect();
    assert_eq!(bodies, ["primero", "segundo"]);
    az.comment(&target, Thread::Issue(3), "Lo miro").unwrap();
    let post = s
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.target.contains("/comments"))
        .unwrap();
    assert!(post.target.contains("api-version=7.1-preview.4"));
    assert_eq!(post.body, r#"{"text":"Lo miro"}"#);

    // Cerrar busca el estado de la categoría «Completed» del tipo.
    let closed = az
        .update_issue(
            &target,
            3,
            &IssueUpdate {
                open: Some(false),
                ..IssueUpdate::default()
            },
        )
        .unwrap();
    assert_eq!(closed.state, IssueState::Closed);
    let patch = s
        .requests()
        .into_iter()
        .find(|r| r.method == "PATCH")
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&patch.body).unwrap(),
        json!([{ "op": "add", "path": "/fields/System.State", "value": "Closed" }])
    );
}

#[test]
fn azure_collaborators_and_assigned_work_items() {
    let s = MockServer::start();
    s.route(
        "GET",
        "/_apis/projects/P/teams",
        200,
        r#"{"value":[{"id":"t1","name":"A"},{"id":"t2","name":"B"},{"id":"t3","name":"C"}]}"#,
    );
    s.route(
        "GET",
        "/_apis/projects/P/teams/t1/members",
        200,
        r#"{"value":[{"identity":{"displayName":"Ana","uniqueName":"ana@x.com","imageUrl":"i"}}]}"#,
    );
    s.route(
        "GET",
        "/_apis/projects/P/teams/t2/members",
        200,
        r#"{"value":[{"identity":{"displayName":"Ana","uniqueName":"ana@x.com"}},
            {"identity":{"displayName":"Luis","uniqueName":"luis@x.com"}}]}"#,
    );
    // El equipo t3 falla (sin ruta): se salta.
    s.route(
        "GET",
        "/_apis/connectionData",
        200,
        r#"{"authenticatedUser":{"id":"me"}}"#,
    );
    s.route("GET", "/_apis/git/pullrequests", 200, r#"{"value":[]}"#);
    s.route(
        "POST",
        "/_apis/wit/wiql",
        200,
        r#"{"workItems":[{"id":4}]}"#,
    );
    s.route(
        "GET",
        "/_apis/wit/workitems",
        200,
        r#"{"value":[{"id":4,"fields":{"System.Title":"Mía","System.State":"New",
            "System.TeamProject":"P"}}]}"#,
    );
    let mut org = account(ProviderKind::AzureDevOps, &s);
    org.username = "miorg".into();
    let az = connect(&org, "pat");
    let target = repo(ProviderKind::AzureDevOps, "miorg/P", "app");

    let people = az.collaborators(&target).unwrap();
    let logins: Vec<&str> = people.iter().map(|u| u.login.as_str()).collect();
    assert_eq!(logins, ["ana@x.com", "luis@x.com"]);
    assert_eq!(people[0].avatar_url.as_deref(), Some("i"));

    let mine = az.my_items().unwrap();
    assert_eq!(mine.issues.len(), 1);
    let (project, issue) = &mine.issues[0];
    assert_eq!(project, &repo(ProviderKind::AzureDevOps, "miorg/P", "P"));
    assert_eq!(issue.title, "Mía");
    let wiql = s
        .requests()
        .into_iter()
        .find(|r| r.target.starts_with("/_apis/wit/wiql"))
        .unwrap();
    assert!(
        wiql.body.contains("[System.AssignedTo] = @Me"),
        "{}",
        wiql.body
    );
}

#[test]
fn bitbucket_people_fall_back_to_repo_permissions() {
    let s = MockServer::start();
    s.route(
        "GET",
        "/workspaces/eq/members",
        403,
        r#"{"error":{"message":"Forbidden"}}"#,
    );
    s.route(
        "GET",
        "/repositories/eq/app/permissions-config/users",
        200,
        r#"{"values":[{"permission":"write","user":{"display_name":"Ana","nickname":"ana",
            "links":{"avatar":{"href":"https://bb.example/ana"}}}},
            {"permission":"read","user":{"display_name":"Ana","nickname":"ana"}}]}"#,
    );
    let bb = connect(&account(ProviderKind::Bitbucket, &s), "t");
    let people = bb
        .collaborators(&repo(ProviderKind::Bitbucket, "eq", "app"))
        .unwrap();
    assert_eq!(people.len(), 1);
    assert_eq!(people[0].login, "ana");
    assert_eq!(people[0].name.as_deref(), Some("Ana"));
    assert_eq!(
        people[0].avatar_url.as_deref(),
        Some("https://bb.example/ana")
    );
    // Sin ninguna de las dos listas, no hay colaboradores.
    assert_eq!(
        bb.collaborators(&repo(ProviderKind::Bitbucket, "otro", "x")),
        Err(HostError::Unsupported)
    );
}

#[test]
fn bitbucket_account_items_scan_recent_repos() {
    let s = MockServer::start();
    s.route("GET", "/pullrequests/yo", 200, r#"{"values":[]}"#);
    s.route("GET", "/user", 200, r#"{"username":"yo","uuid":"{me}"}"#);
    s.route(
        "GET",
        "/repositories",
        200,
        r#"{"values":[{"full_name":"eq/app","has_issues":true},
            {"full_name":"eq/roto","has_issues":true},
            {"full_name":"eq/sin","has_issues":false}]}"#,
    );
    s.route(
        "GET",
        "/repositories/eq/app/pullrequests",
        200,
        r#"{"values":[{"id":3,"title":"Revisar","state":"OPEN","author":{"display_name":"Ana"},
            "destination":{"repository":{"full_name":"eq/app"}}}]}"#,
    );
    s.route(
        "GET",
        "/repositories/eq/app/issues",
        200,
        r#"{"values":[{"id":8,"title":"Mía","state":"open","reporter":{"display_name":"Ana"}}]}"#,
    );
    s.route("GET", "/repositories/eq/roto/pullrequests", 500, "{}");
    s.route(
        "GET",
        "/repositories/eq/sin/pullrequests",
        200,
        r#"{"values":[]}"#,
    );
    let bb = connect(&account(ProviderKind::Bitbucket, &s), "t");
    let mine = bb.my_items().unwrap();
    assert_eq!(mine.pulls.len(), 1);
    assert_eq!(mine.pulls[0].0, repo(ProviderKind::Bitbucket, "eq", "app"));
    assert_eq!(mine.issues.len(), 1);
    assert_eq!(mine.issues[0].1.number, 8);

    let requests = s.requests();
    let listing = requests
        .iter()
        .find(|r| r.target.starts_with("/repositories?"))
        .unwrap();
    assert!(listing.target.contains("pagelen=20"), "{}", listing.target);
    assert!(listing.target.contains("sort=-updated_on"));
    let reviewing = requests
        .iter()
        .find(|r| r.target.starts_with("/repositories/eq/app/pullrequests"))
        .unwrap();
    assert!(
        reviewing.target.contains("reviewers.uuid"),
        "{}",
        reviewing.target
    );
    // Sin gestor de issues no se pregunta por ellas.
    assert!(
        !requests
            .iter()
            .any(|r| r.target.starts_with("/repositories/eq/sin/issues"))
    );
}

#[test]
fn repos_are_created_in_organizations_with_a_description() {
    use crate::NewRepo;
    use serde_json::json;

    let new = NewRepo {
        name: "app".into(),
        description: Some("Mi app".into()),
        private: true,
        owner: Some("org".into()),
    };
    let created = r#"{"full_name":"org/app","clone_url":"c","html_url":"h"}"#;

    // GitHub y Gitea: `orgs/{org}/repos` y la lista de organizaciones.
    for kind in [ProviderKind::GitHub, ProviderKind::Gitea] {
        let s = MockServer::start();
        s.route("POST", "/orgs/org/repos", 201, created);
        s.route("POST", "/user/repos", 201, created);
        s.route(
            "GET",
            "/user/orgs",
            200,
            r#"[{"login":"org","username":"org"},{"login":"otra","username":"otra"}]"#,
        );
        let host = connect(&account(kind, &s), "t");
        assert_eq!(host.create_repo(&new).unwrap().full_name, "org/app");
        assert_eq!(
            sent_to(&s, "POST", "/orgs/org/repos"),
            json!({ "name": "app", "private": true, "description": "Mi app" })
        );
        host.create_repo(&NewRepo {
            name: "x".into(),
            ..NewRepo::default()
        })
        .unwrap();
        assert_eq!(
            sent_to(&s, "POST", "/user/repos"),
            json!({ "name": "x", "private": false })
        );
        assert_eq!(host.owners().unwrap(), ["org", "otra"]);
    }

    // GitLab: el grupo se convierte en `namespace_id`.
    let s = MockServer::start();
    s.route(
        "GET",
        "/namespaces/grupo%2Fsub",
        200,
        r#"{"id":77,"full_path":"grupo/sub"}"#,
    );
    s.route(
        "POST",
        "/projects",
        201,
        r#"{"path_with_namespace":"grupo/sub/app","http_url_to_repo":"c","web_url":"w"}"#,
    );
    s.route("GET", "/groups", 200, r#"[{"full_path":"grupo/sub"}]"#);
    let gl = connect(&account(ProviderKind::GitLab, &s), "t");
    gl.create_repo(&NewRepo {
        owner: Some("grupo/sub".into()),
        ..new.clone()
    })
    .unwrap();
    assert_eq!(
        sent_to(&s, "POST", "/projects"),
        json!({ "name": "app", "visibility": "private", "description": "Mi app", "namespace_id": 77 })
    );
    assert_eq!(gl.owners().unwrap(), ["grupo/sub"]);
    let groups = s
        .requests()
        .into_iter()
        .find(|r| r.target.starts_with("/groups"))
        .unwrap();
    assert!(groups.target.contains("min_access_level=30"));

    // Bitbucket: el workspace va en la ruta; el personal no es un dueño
    // aparte.
    let s = MockServer::start();
    s.route(
        "POST",
        "/repositories/eq/app",
        200,
        r#"{"full_name":"eq/app","links":{"html":{"href":"h"}}}"#,
    );
    s.route(
        "GET",
        "/user/permissions/workspaces",
        200,
        r#"{"values":[{"workspace":{"slug":"yo"}},{"workspace":{"slug":"eq"}}]}"#,
    );
    let bb = connect(&account(ProviderKind::Bitbucket, &s), "t");
    bb.create_repo(&NewRepo {
        owner: Some("eq".into()),
        ..new.clone()
    })
    .unwrap();
    assert_eq!(
        sent_to(&s, "POST", "/repositories/eq/app"),
        json!({ "scm": "git", "is_private": true, "description": "Mi app" })
    );
    assert_eq!(bb.owners().unwrap(), ["eq"]);

    let s = MockServer::start();
    let az = connect(&account(ProviderKind::AzureDevOps, &s), "t");
    assert_eq!(az.create_repo(&new), Err(HostError::Unsupported));
    assert_eq!(az.owners().unwrap(), Vec::<String>::new());
}

#[test]
fn server_versions_are_detected() {
    use crate::ServerInfo;

    let s = MockServer::start();
    s.route("GET", "/meta", 200, r#"{"installed_version":"3.14.2"}"#);
    let gh = connect(&account(ProviderKind::GitHub, &s), "t");
    assert_eq!(
        gh.server_info().unwrap(),
        ServerInfo {
            version: Some("3.14.2".into()),
            features: vec!["enterprise".into()],
        }
    );
    // github.com no publica versión.
    let s = MockServer::start();
    s.route(
        "GET",
        "/meta",
        200,
        r#"{"verifiable_password_authentication":true}"#,
    );
    let gh = connect(&account(ProviderKind::GitHub, &s), "t");
    assert_eq!(gh.server_info().unwrap(), ServerInfo::default());

    let s = MockServer::start();
    s.route(
        "GET",
        "/version",
        200,
        r#"{"version":"17.5.1-ee","revision":"abc","enterprise":true}"#,
    );
    let gl = connect(&account(ProviderKind::GitLab, &s), "t");
    assert_eq!(
        gl.server_info().unwrap(),
        ServerInfo {
            version: Some("17.5.1-ee".into()),
            features: vec!["enterprise".into()],
        }
    );

    let s = MockServer::start();
    s.route(
        "GET",
        "/version",
        200,
        r#"{"version":"9.0.0+gitea-1.22.0"}"#,
    );
    let forgejo = connect(&account(ProviderKind::Gitea, &s), "t");
    assert_eq!(
        forgejo.server_info().unwrap().features,
        ["forgejo".to_owned()]
    );

    let s = MockServer::start();
    s.route(
        "GET",
        "/_apis/connectionData",
        200,
        r#"{"authenticatedUser":{"id":"me"},"deploymentType":"onPremises"}"#,
    );
    let az = connect(&account(ProviderKind::AzureDevOps, &s), "t");
    assert_eq!(
        az.server_info().unwrap(),
        ServerInfo {
            version: None,
            features: vec!["onPremises".into()],
        }
    );

    let bb = connect(&account(ProviderKind::Bitbucket, &s), "t");
    assert_eq!(bb.server_info(), Err(HostError::Unsupported));
}

#[test]
fn short_lived_tokens_are_renewed_before_they_expire() {
    use std::sync::Arc;

    use crate::{RefreshInfo, TokenStore, connect_stored, load_refresh, save_refresh};

    let server = MockServer::start();
    server.route(
        "POST",
        "/token",
        200,
        r#"{"access_token":"nuevo","refresh_token":"r2","expires_in":28800}"#,
    );
    server.route("GET", "/user", 200, r#"{"login":"yo"}"#);
    let acc = account(ProviderKind::GitHub, &server);
    let store: Arc<dyn TokenStore> = Arc::new(MemoryStore::default());
    store.set(&acc, "viejo").unwrap();
    let info = RefreshInfo {
        refresh_token: "r1".into(),
        expires_at: 1,
        token_url: format!("{}/token", server.base),
        client_id: "cliente".into(),
        client_secret: None,
        scope: None,
    };
    save_refresh(store.as_ref(), &acc, Some(&info)).unwrap();
    let host = connect_stored(&acc, store.clone()).unwrap();
    assert_eq!(host.current_user().unwrap().login, "yo");
    let sent = server.requests();
    assert!(sent[0].body.contains("grant_type=refresh_token"));
    assert!(sent[0].body.contains("refresh_token=r1"));
    assert_eq!(sent[1].header("authorization"), Some("Bearer nuevo"));
    assert_eq!(store.get(&acc).unwrap(), "nuevo");
    let saved = load_refresh(store.as_ref(), &acc).unwrap();
    assert_eq!(saved.refresh_token, "r2");
    assert!(saved.expires_at > 1);
    // Sin información de renovación, el cliente es el de siempre.
    save_refresh(store.as_ref(), &acc, None).unwrap();
    assert!(load_refresh(store.as_ref(), &acc).is_none());
}

#[test]
fn renewals_repeat_the_secret_and_the_scope() {
    use std::sync::Arc;

    use crate::{RefreshInfo, TokenStore, connect_stored, load_refresh, save_refresh};

    let server = MockServer::start();
    server.route(
        "POST",
        "/token",
        200,
        r#"{"access_token":"nuevo","refresh_token":"r2","expires_in":7200}"#,
    );
    server.route("GET", "/user", 200, r#"{"username":"yo"}"#);
    server.route(
        "GET",
        "/_apis/connectionData",
        200,
        r#"{"authenticatedUser":{"providerDisplayName":"Yo"}}"#,
    );
    // Bitbucket Cloud: el cliente se identifica con su secreto.
    let bb = account(ProviderKind::Bitbucket, &server);
    let store: Arc<dyn TokenStore> = Arc::new(MemoryStore::default());
    store.set(&bb, "viejo").unwrap();
    let info = RefreshInfo {
        refresh_token: "r1".into(),
        expires_at: 1,
        token_url: format!("{}/token", server.base),
        client_id: "cliente".into(),
        client_secret: Some("secreto".into()),
        scope: None,
    };
    save_refresh(store.as_ref(), &bb, Some(&info)).unwrap();
    let host = connect_stored(&bb, store.clone()).unwrap();
    let _ = host.current_user();
    let renewal = server.requests().remove(0);
    assert_eq!(
        renewal.header("authorization"),
        Some("Basic Y2xpZW50ZTpzZWNyZXRv")
    );
    // El secreto se conserva para la próxima renovación.
    let saved = load_refresh(store.as_ref(), &bb).unwrap();
    assert_eq!(saved.client_secret.as_deref(), Some("secreto"));
    assert_eq!(saved.refresh_token, "r2");

    // Azure DevOps con Entra ID: repite los scopes y el token va como Bearer.
    let az = account(ProviderKind::AzureDevOps, &server);
    store
        .set(&az, &crate::stored_token(az.kind, "viejo"))
        .unwrap();
    let info = RefreshInfo {
        client_secret: None,
        scope: Some(crate::device::AZURE_SCOPE.into()),
        ..info
    };
    save_refresh(store.as_ref(), &az, Some(&info)).unwrap();
    let before = server.requests().len();
    let host = connect_stored(&az, store.clone()).unwrap();
    let _ = host.current_user();
    let sent = server.requests();
    assert!(sent[before].body.contains("scope=499b84ac"));
    assert!(sent[before].header("authorization").is_none());
    assert_eq!(store.get(&az).unwrap(), "oauth:nuevo");
    assert_eq!(
        sent[before + 1].header("authorization"),
        Some("Bearer nuevo")
    );
}

#[test]
fn azure_signs_in_with_entra_device_flow() {
    let flow = crate::DeviceFlow::new(ProviderKind::AzureDevOps, "dev.azure.com", "app").unwrap();
    assert!(
        flow.token_url()
            .starts_with("https://login.microsoftonline.com/")
    );
    // Azure DevOps Server no usa Entra ID.
    assert!(crate::DeviceFlow::new(ProviderKind::AzureDevOps, "tfs.empresa.test", "app").is_none());
    let grant = crate::Grant {
        access_token: "a".into(),
        refresh_token: Some("r".into()),
        expires_in: Some(3600),
    };
    let info = flow.refresh_info(&grant).unwrap();
    assert_eq!(info.scope.as_deref(), Some(crate::device::AZURE_SCOPE));
    let github = crate::DeviceFlow::new(ProviderKind::GitHub, "github.com", "app").unwrap();
    assert_eq!(github.refresh_info(&grant).unwrap().scope, None);
}

#[test]
fn sso_and_missing_scopes_ask_to_authorize_again() {
    let server = MockServer::start();
    server.route_with(
        "GET",
        "/repos/org/app/pulls",
        403,
        r#"{"message":"Resource protected by organization SAML enforcement."}"#,
        &[(
            "X-GitHub-SSO",
            "required; url=https://github.com/orgs/org/sso?x=1",
        )],
    );
    server.route_with(
        "GET",
        "/repos/org/app/issues",
        404,
        r#"{"message":"Not Found"}"#,
        &[
            ("X-Accepted-OAuth-Scopes", "repo"),
            ("X-OAuth-Scopes", "read:org"),
        ],
    );
    let gh = connect(&account(ProviderKind::GitHub, &server), "t");
    let repo = repo(ProviderKind::GitHub, "org", "app");
    let err = gh.pull_requests(&repo, ListState::Open).unwrap_err();
    assert_eq!(
        err,
        HostError::SsoRequired(Some("https://github.com/orgs/org/sso?x=1".into()))
    );
    assert!(err.needs_reauth());
    assert_eq!(
        gh.issues(&repo, ListState::Open).unwrap_err(),
        HostError::MissingScopes("repo".into())
    );
}

#[test]
#[allow(clippy::too_many_lines, reason = "un escenario por API del proveedor")]
fn github_rules_emails_keys_and_job_steps() {
    use crate::{BranchRules, CheckStep, PatternOperator, RulePattern};

    let server = MockServer::start();
    server.route(
        "GET",
        "/repos/org/app/branches/main",
        200,
        r#"{"name":"main","protected":true}"#,
    );
    server.route(
        "GET",
        "/repos/org/app/rules/branches/main",
        200,
        r#"[{"type":"commit_message_pattern","parameters":{"operator":"starts_with","pattern":"[","negate":false}},
            {"type":"commit_author_email_pattern","parameters":{"operator":"ends_with","pattern":"@empresa.com","negate":false}}]"#,
    );
    server.route(
        "GET",
        "/user/emails",
        200,
        r#"[{"email":"yo@empresa.com","verified":true},{"email":"x@y.z","verified":false}]"#,
    );
    server.route("GET", "/user", 200, r#"{"login":"yo","id":7}"#);
    server.route("POST", "/user/keys", 201, r#"{"id":1}"#);
    server.route(
        "GET",
        "/repos/org/app/actions/jobs/55",
        200,
        r#"{"html_url":"https://x/job/55","steps":[{"name":"Compilar","status":"completed","conclusion":"success"},{"name":"Tests","status":"completed","conclusion":"failure"}]}"#,
    );
    server.route(
        "GET",
        "/repos/org/app/pulls/3/comments",
        200,
        r#"[{"user":{"login":"ana"},"body":"```suggestion\nlet x = 2;\n```","path":"src/a.rs","line":12,"start_line":10,"created_at":"2026-01-01T00:00:00Z"}]"#,
    );
    let gh = connect(&account(ProviderKind::GitHub, &server), "t");
    let repo = repo(ProviderKind::GitHub, "org", "app");
    let rules = gh.branch_rules(&repo, "main").unwrap();
    assert_eq!(
        rules,
        BranchRules {
            protected: true,
            message_pattern: Some(RulePattern {
                operator: PatternOperator::StartsWith,
                pattern: "[".into(),
                negate: false,
            }),
            email_pattern: Some(RulePattern {
                operator: PatternOperator::EndsWith,
                pattern: "@empresa.com".into(),
                negate: false,
            }),
        }
    );
    assert!(
        rules
            .message_pattern
            .as_ref()
            .unwrap()
            .allows("[app] arreglo")
    );
    assert!(!rules.message_pattern.as_ref().unwrap().allows("arreglo"));
    assert_eq!(
        gh.emails().unwrap(),
        [
            "yo@empresa.com",
            "7+yo@users.noreply.github.com",
            "yo@users.noreply.github.com"
        ]
    );
    gh.add_ssh_key("portátil", "ssh-ed25519 AAAA yo@pc")
        .unwrap();
    let sent = server.requests().pop().unwrap();
    assert!(sent.body.contains(r#""title":"portátil""#));
    let check = CheckRun {
        name: "build".into(),
        status: CheckStatus::Failure,
        url: None,
        id: Some("55".into()),
    };
    assert_eq!(
        gh.check_steps(&repo, &check).unwrap(),
        [
            CheckStep {
                name: "Compilar".into(),
                status: CheckStatus::Success,
                url: Some("https://x/job/55".into()),
            },
            CheckStep {
                name: "Tests".into(),
                status: CheckStatus::Failure,
                url: Some("https://x/job/55".into()),
            },
        ]
    );
    let comments = gh.review_comments(&repo, 3).unwrap();
    assert_eq!(comments[0].path, "src/a.rs");
    assert_eq!(
        (comments[0].start_line, comments[0].line),
        (Some(10), Some(12))
    );
}

#[test]
fn pulls_from_a_fork_name_the_fork() {
    let server = MockServer::start();
    server.route(
        "POST",
        "/repos/org/app/pulls",
        201,
        r#"{"number":9,"title":"t","state":"open","head":{"ref":"tema"},"base":{"ref":"main"}}"#,
    );
    let gh = connect(&account(ProviderKind::GitHub, &server), "t");
    let new = NewPullRequest {
        title: "t".into(),
        source_branch: "tema".into(),
        target_branch: "main".into(),
        source_owner: Some("yo".into()),
        ..NewPullRequest::default()
    };
    gh.create_pull_request(&repo(ProviderKind::GitHub, "org", "app"), &new)
        .unwrap();
    assert!(server.requests()[0].body.contains(r#""head":"yo:tema""#));

    let server = MockServer::start();
    server.route("GET", "/projects/org%2Fapp", 200, r#"{"id":42}"#);
    server.route(
        "POST",
        "/projects/yo%2Fapp/merge_requests",
        201,
        r#"{"iid":3,"title":"t","state":"opened"}"#,
    );
    let gl = connect(&account(ProviderKind::GitLab, &server), "t");
    gl.create_pull_request(&repo(ProviderKind::GitLab, "org", "app"), &new)
        .unwrap();
    let sent = server.requests().pop().unwrap();
    assert!(sent.body.contains(r#""target_project_id":42"#));
}

#[test]
fn gitlab_rules_jobs_and_review_notes() {
    use crate::PatternOperator;

    let server = MockServer::start();
    server.route(
        "GET",
        "/projects/g%2Fapp/protected_branches",
        200,
        r#"[{"name":"release/*"}]"#,
    );
    server.route(
        "GET",
        "/projects/g%2Fapp/push_rule",
        200,
        r#"{"commit_message_regex":"^(feat|fix):","author_email_regex":"@empresa\\.com$"}"#,
    );
    server.route(
        "GET",
        "/projects/g%2Fapp/pipelines/77/jobs",
        200,
        r#"[{"name":"unit","stage":"test","status":"failed","web_url":"https://x/j/1"}]"#,
    );
    server.route(
        "GET",
        "/projects/g%2Fapp/merge_requests/4/discussions",
        200,
        r#"[{"notes":[{"author":{"username":"ana"},"body":"mira","position":{"new_path":"a.rs","new_line":3},"created_at":"2026-01-01T00:00:00Z"},{"author":{"username":"bot"},"body":"general","position":null}]}]"#,
    );
    server.route(
        "POST",
        "/projects/g%2Fapp/merge_requests/4/pipelines",
        201,
        r#"{"id":78}"#,
    );
    let gl = connect(&account(ProviderKind::GitLab, &server), "t");
    let repo = repo(ProviderKind::GitLab, "g", "app");
    let rules = gl.branch_rules(&repo, "release/2.0").unwrap();
    assert!(rules.protected);
    assert!(!gl.branch_rules(&repo, "main").unwrap().protected);
    let message = rules.message_pattern.unwrap();
    assert_eq!(message.operator, PatternOperator::Regex);
    assert!(message.allows("feat: algo"));
    assert!(!message.allows("algo"));
    assert!(!rules.email_pattern.unwrap().allows("yo@casa.com"));
    let check = CheckRun {
        name: "pipeline #77".into(),
        status: CheckStatus::Failure,
        url: None,
        id: Some("77".into()),
    };
    let steps = gl.check_steps(&repo, &check).unwrap();
    assert_eq!(steps[0].name, "test · unit");
    assert_eq!(steps[0].status, CheckStatus::Failure);
    let notes = gl.review_comments(&repo, 4).unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!((notes[0].path.as_str(), notes[0].line), ("a.rs", Some(3)));
    gl.rerun_all_checks(&repo, 4).unwrap();
}

#[test]
fn bitbucket_and_azure_send_reviewers_and_labels() {
    let server = MockServer::start();
    server.route(
        "GET",
        "/workspaces/equipo/members",
        200,
        r#"{"values":[{"user":{"nickname":"ana","uuid":"{u-1}","account_id":"a1"}}]}"#,
    );
    server.route(
        "POST",
        "/repositories/equipo/app/pullrequests",
        201,
        r#"{"id":5,"title":"t","state":"OPEN"}"#,
    );
    let bb = connect(&account(ProviderKind::Bitbucket, &server), "t");
    let new = NewPullRequest {
        title: "t".into(),
        source_branch: "tema".into(),
        target_branch: "main".into(),
        reviewers: vec!["ana".into(), "nadie".into()],
        labels: vec!["ui".into()],
        ..NewPullRequest::default()
    };
    bb.create_pull_request(&repo(ProviderKind::Bitbucket, "equipo", "app"), &new)
        .unwrap();
    let sent = server.requests().pop().unwrap();
    let body: serde_json::Value = serde_json::from_str(&sent.body).unwrap();
    assert_eq!(
        body["reviewers"],
        serde_json::json!([{"account_id": "a1", "uuid": "{u-1}"}])
    );

    let server = MockServer::start();
    server.route(
        "GET",
        "/_apis/projects/Proyecto/teams",
        200,
        r#"{"value":[{"id":"t1"}]}"#,
    );
    server.route(
        "GET",
        "/_apis/projects/Proyecto/teams/t1/members",
        200,
        r#"{"value":[{"identity":{"id":"id-ana","uniqueName":"ana@empresa.com","displayName":"Ana"}}]}"#,
    );
    server.route(
        "POST",
        "/Proyecto/_apis/git/repositories/app/pullrequests",
        201,
        r#"{"pullRequestId":6,"title":"t","status":"active","repository":{"project":{"name":"Proyecto"}}}"#,
    );
    let az = connect(&account(ProviderKind::AzureDevOps, &server), "t");
    let new = NewPullRequest {
        reviewers: vec!["ana@empresa.com".into()],
        ..new
    };
    az.create_pull_request(
        &repo(ProviderKind::AzureDevOps, "miorg/Proyecto", "app"),
        &new,
    )
    .unwrap();
    let sent = server.requests().pop().unwrap();
    let body: serde_json::Value = serde_json::from_str(&sent.body).unwrap();
    assert_eq!(body["reviewers"], serde_json::json!([{"id": "id-ana"}]));
    assert_eq!(body["labels"], serde_json::json!([{"name": "ui"}]));
}

#[test]
fn globs_and_wildcard_email_rules() {
    use crate::{glob_match, wildcard_rule};
    assert!(glob_match("release/*", "release/2.0"));
    assert!(glob_match("*", "main"));
    assert!(glob_match("ma?n", "main"));
    assert!(glob_match("*/x*", "a/b/xy"));
    assert!(!glob_match("release/*", "main"));
    assert!(!glob_match("main", "main2"));
    let only_company = wildcard_rule(&["*@empresa.test".into()]).unwrap();
    assert!(only_company.allows("ana@empresa.test"));
    assert!(only_company.allows("ANA@Empresa.test"));
    assert!(!only_company.allows("ana@gmail.com"));
    let not_gmail = wildcard_rule(&["!*@gmail.com".into()]).unwrap();
    assert!(not_gmail.allows("ana@empresa.test"));
    assert!(!not_gmail.allows("ana@gmail.com"));
    assert_eq!(wildcard_rule(&[" ".into()]), None);
}

#[test]
fn bitbucket_pipeline_steps_and_push_restrictions() {
    let s = MockServer::start();
    let base = "/repositories/eq/app";
    s.route(
        "GET",
        &format!("{base}/pullrequests/7"),
        200,
        r#"{"id":7,"source":{"commit":{"hash":"abc"}}}"#,
    );
    s.route(
        "GET",
        &format!("{base}/pullrequests/7/comments"),
        200,
        r#"{"values":[]}"#,
    );
    s.route(
        "GET",
        &format!("{base}/pullrequests/7/statuses"),
        200,
        r#"{"values":[{"key":"p","name":"Pipeline #42","state":"FAILED",
            "url":"https://bitbucket.org/eq/app/addon/pipelines/home#!/results/42"},
            {"key":"x","state":"SUCCESSFUL","url":"https://ci.example/9"}]}"#,
    );
    s.route(
        "GET",
        &format!("{base}/pipelines/42"),
        200,
        r#"{"uuid":"{p-1}","build_number":42}"#,
    );
    s.route(
        "GET",
        &format!("{base}/pipelines/%7Bp-1%7D/steps"),
        200,
        r#"{"values":[
            {"uuid":"{s-1}","name":"Compilar","state":{"name":"COMPLETED","result":{"name":"SUCCESSFUL"}}},
            {"uuid":"{s-2}","name":"Tests","state":{"name":"COMPLETED","result":{"name":"FAILED"}}},
            {"uuid":"{s-3}","name":"Desplegar","state":{"name":"PENDING"}}]}"#,
    );
    s.route(
        "GET",
        &format!("{base}/branch-restrictions"),
        200,
        r#"{"values":[
            {"kind":"force","branch_match_kind":"glob","pattern":"*"},
            {"kind":"push","branch_match_kind":"glob","pattern":"main"},
            {"kind":"push","branch_match_kind":"branching_model","branch_type":"release"}]}"#,
    );
    s.route(
        "GET",
        &format!("{base}/branching-model"),
        200,
        r#"{"development":{"name":"develop"},
            "branch_types":[{"kind":"release","prefix":"release/"}]}"#,
    );
    let bb = connect(&account(ProviderKind::Bitbucket, &s), "t");
    let target = repo(ProviderKind::Bitbucket, "eq", "app");
    let detail = bb.pull_request(&target, 7).unwrap();
    assert_eq!(detail.checks[0].id.as_deref(), Some("42"));
    assert_eq!(detail.checks[1].id, None);
    let steps = bb.check_steps(&target, &detail.checks[0]).unwrap();
    let summary: Vec<(&str, CheckStatus)> =
        steps.iter().map(|s| (s.name.as_str(), s.status)).collect();
    assert_eq!(
        summary,
        [
            ("Compilar", CheckStatus::Success),
            ("Tests", CheckStatus::Failure),
            ("Desplegar", CheckStatus::Pending)
        ]
    );
    assert!(
        steps[1]
            .url
            .as_deref()
            .unwrap()
            .ends_with("/eq/app/pipelines/results/42/steps/{s-2}")
    );
    assert_eq!(
        bb.check_steps(&target, &detail.checks[1]),
        Err(HostError::Unsupported)
    );
    assert!(bb.branch_rules(&target, "main").unwrap().protected);
    assert!(bb.branch_rules(&target, "release/1.0").unwrap().protected);
    // `force` solo impide reescribir: no cuenta.
    assert!(!bb.branch_rules(&target, "tema").unwrap().protected);
}

#[test]
fn azure_build_steps_and_branch_policies() {
    let s = MockServer::start();
    let base = "/Proyecto/_apis/git/repositories/app";
    s.route(
        "GET",
        &format!("{base}/pullrequests/3"),
        200,
        r#"{"pullRequestId":3,"lastMergeSourceCommit":{"commitId":"abc"}}"#,
    );
    s.route(
        "GET",
        &format!("{base}/pullrequests/3/threads"),
        200,
        r#"{"value":[]}"#,
    );
    s.route(
        "GET",
        &format!("{base}/pullrequests/3/statuses"),
        200,
        r#"{"value":[{"context":{"name":"CI"},"state":"failed",
            "targetUrl":"https://dev.azure.com/org/Proyecto/_build/results?buildId=123"}]}"#,
    );
    s.route(
        "GET",
        "/Proyecto/_apis/build/builds/123/timeline",
        200,
        r#"{"records":[
            {"id":"j1","type":"Job","name":"Job","order":1,"state":"completed","result":"failed"},
            {"id":"t2","parentId":"j1","type":"Task","name":"Tests","order":2,"state":"completed","result":"failed"},
            {"id":"t1","parentId":"j1","type":"Task","name":"Compilar","order":1,"state":"completed","result":"succeeded"},
            {"id":"s1","type":"Stage","name":"Etapa","order":1,"state":"completed","result":"failed"}]}"#,
    );
    s.route("GET", base, 200, r#"{"id":"guid-1","name":"app"}"#);
    s.route(
        "GET",
        "/Proyecto/_apis/git/policy/configurations",
        200,
        r#"{"value":[
            {"isEnabled":true,"isBlocking":true,"type":{"id":"fa4e907d-c16b-4a4c-9dfa-4906e5d171dd"},
             "settings":{"scope":[{"refName":"refs/heads/main","matchKind":"Exact"}]}},
            {"isEnabled":true,"isBlocking":true,"type":{"id":"77ed4bd3-b063-4689-934a-175e4d0a78d7"},
             "settings":{"authorEmailPatterns":["*@empresa.test"],"scope":[{"repositoryId":null}]}},
            {"isEnabled":false,"isBlocking":true,"type":{"id":"otra"},
             "settings":{"scope":[{"refName":"refs/heads/","matchKind":"Prefix"}]}}]}"#,
    );
    let mut acc = account(ProviderKind::AzureDevOps, &s);
    acc.username = "org".into();
    let az = connect(&acc, "pat");
    let target = repo(ProviderKind::AzureDevOps, "org/Proyecto", "app");
    let detail = az.pull_request(&target, 3).unwrap();
    assert_eq!(detail.checks[0].id.as_deref(), Some("123"));
    // Un solo job: sus tareas, en orden.
    let steps = az.check_steps(&target, &detail.checks[0]).unwrap();
    let names: Vec<&str> = steps.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Compilar", "Tests"]);
    assert_eq!(steps[1].status, CheckStatus::Failure);
    assert!(
        steps[1]
            .url
            .as_deref()
            .unwrap()
            .ends_with("&view=logs&t=t2")
    );
    let rules = az.branch_rules(&target, "main").unwrap();
    assert!(rules.protected);
    let email = rules.email_pattern.unwrap();
    assert!(email.allows("ana@empresa.test") && !email.allows("ana@gmail.com"));
    let other = az.branch_rules(&target, "tema").unwrap();
    assert!(!other.protected);
    let sent = s.requests();
    let query = sent
        .iter()
        .find(|r| r.target.contains("policy/configurations"))
        .unwrap();
    assert!(query.target.contains("repositoryId=guid-1"));
    assert!(query.target.contains("refName=refs%2Fheads%2Fmain"));
}

#[test]
fn gitea_action_steps() {
    let s = MockServer::start();
    s.route(
        "GET",
        "/repos/o/r/pulls/2",
        200,
        r#"{"number":2,"head":{"ref":"tema","sha":"abc"},"base":{"ref":"main"}}"#,
    );
    s.route("GET", "/repos/o/r/issues/2/comments", 200, "[]");
    s.route(
        "GET",
        "/repos/o/r/commits/abc/status",
        200,
        r#"{"statuses":[{"context":"ci / test","status":"failure",
            "target_url":"https://codeberg.org/o/r/actions/runs/12/jobs/1"}]}"#,
    );
    s.route(
        "GET",
        "/repos/o/r/actions/runs",
        200,
        r#"{"workflow_runs":[{"id":900,"run_number":12}]}"#,
    );
    s.route(
        "GET",
        "/repos/o/r/actions/runs/900/jobs",
        200,
        r#"{"jobs":[{"name":"build","status":"completed","conclusion":"success","steps":[]},
            {"name":"test","status":"completed","conclusion":"failure",
             "html_url":"https://codeberg.org/o/r/actions/runs/12/jobs/1",
             "steps":[{"name":"Checkout","status":"completed","conclusion":"success"},
                      {"name":"cargo test","status":"completed","conclusion":"failure"}]}]}"#,
    );
    let gitea = connect(&account(ProviderKind::Gitea, &s), "t");
    let target = repo(ProviderKind::Gitea, "o", "r");
    let detail = gitea.pull_request(&target, 2).unwrap();
    assert_eq!(detail.checks[0].id.as_deref(), Some("12/1"));
    let steps = gitea.check_steps(&target, &detail.checks[0]).unwrap();
    let summary: Vec<(&str, CheckStatus)> =
        steps.iter().map(|s| (s.name.as_str(), s.status)).collect();
    assert_eq!(
        summary,
        [
            ("Checkout", CheckStatus::Success),
            ("cargo test", CheckStatus::Failure)
        ]
    );
    // Un servidor sin API de Actions.
    let old = MockServer::start();
    let gitea = connect(&account(ProviderKind::Gitea, &old), "t");
    assert_eq!(
        gitea.check_steps(&target, &detail.checks[0]),
        Err(HostError::Unsupported)
    );
}

#[test]
fn pull_request_people_labels_target_and_draft_can_change() {
    use crate::PullUpdate;
    use serde_json::json;

    let names = |list: &[&str]| Some(list.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>());
    let update = PullUpdate {
        target_branch: Some("estable".into()),
        draft: Some(false),
        reviewers: names(&["eva"]),
        assignees: names(&["luis"]),
        labels: names(&["ui"]),
        ..PullUpdate::default()
    };

    // GitHub: cada cosa por su ruta y el borrador por GraphQL.
    let s = MockServer::start();
    let pull = r#"{"number":3,"node_id":"PR_x","title":"t","state":"open","draft":true,
        "user":{"login":"yo"},"requested_reviewers":[{"login":"ana"}],"html_url":"u"}"#;
    s.route("PATCH", "/repos/o/r/pulls/3", 200, pull);
    s.route("GET", "/repos/o/r/pulls/3", 200, pull);
    s.route("PUT", "/repos/o/r/issues/3/labels", 200, "[]");
    s.route("PATCH", "/repos/o/r/issues/3", 200, "{}");
    s.route("POST", "/repos/o/r/pulls/3/requested_reviewers", 201, "{}");
    s.route(
        "DELETE",
        "/repos/o/r/pulls/3/requested_reviewers",
        200,
        "{}",
    );
    s.route("POST", "/graphql", 200, r#"{"data":{}}"#);
    connect(&account(ProviderKind::GitHub, &s), "t")
        .update_pull_request(&repo(ProviderKind::GitHub, "o", "r"), 3, &update)
        .unwrap();
    assert_eq!(
        sent_to(&s, "PATCH", "/repos/o/r/pulls/3"),
        json!({ "base": "estable" })
    );
    let reviewers = "/repos/o/r/pulls/3/requested_reviewers";
    assert_eq!(
        sent_to(&s, "POST", reviewers),
        json!({ "reviewers": ["eva"] })
    );
    assert_eq!(
        sent_to(&s, "DELETE", reviewers),
        json!({ "reviewers": ["ana"] })
    );
    assert_eq!(
        sent_to(&s, "PUT", "/repos/o/r/issues/3/labels"),
        json!({ "labels": ["ui"] })
    );
    assert!(
        sent_to(&s, "POST", "/graphql")["query"]
            .as_str()
            .unwrap()
            .contains("markPullRequestReadyForReview")
    );

    // Gitea: las etiquetas por identificador y el borrador en el título.
    let s = MockServer::start();
    let pull = r#"{"number":3,"title":"WIP: t","state":"open","user":{"login":"yo"},
        "requested_reviewers":[{"login":"eva"}],"html_url":"u"}"#;
    s.route("PATCH", "/repos/o/r/pulls/3", 200, pull);
    s.route("GET", "/repos/o/r/pulls/3", 200, pull);
    s.route("GET", "/repos/o/r/labels", 200, r#"[{"id":8,"name":"ui"}]"#);
    connect(&account(ProviderKind::Gitea, &s), "t")
        .update_pull_request(&repo(ProviderKind::Gitea, "o", "r"), 3, &update)
        .unwrap();
    assert_eq!(
        sent_to(&s, "PATCH", "/repos/o/r/pulls/3"),
        json!({ "base": "estable", "assignees": ["luis"], "labels": [8], "title": "t" })
    );

    // GitLab: todo en una llamada; quitar a todos es el 0.
    let s = MockServer::start();
    s.route("GET", "/users", 200, r#"[{"id":4,"username":"eva"}]"#);
    let mr =
        r#"{"iid":5,"title":"Draft: t","state":"opened","author":{"username":"yo"},"web_url":"w"}"#;
    s.route("GET", "/projects/g%2Fapp/merge_requests/5", 200, mr);
    s.route("PUT", "/projects/g%2Fapp/merge_requests/5", 200, mr);
    let edit = PullUpdate {
        assignees: names(&[]),
        ..update.clone()
    };
    connect(&account(ProviderKind::GitLab, &s), "t")
        .update_pull_request(&repo(ProviderKind::GitLab, "g", "app"), 5, &edit)
        .unwrap();
    assert_eq!(
        sent_to(&s, "PUT", "/projects/g%2Fapp/merge_requests/5"),
        json!({
            "target_branch": "estable", "title": "t", "labels": "ui",
            "reviewer_ids": [4], "assignee_ids": [0],
        })
    );
}

#[test]
fn bitbucket_edits_carry_the_current_title() {
    use crate::PullUpdate;
    use serde_json::json;

    let s = MockServer::start();
    let path = "/repositories/o/r/pullrequests/3";
    let pull = r#"{"id":3,"title":"Actual","state":"OPEN"}"#;
    s.route("GET", path, 200, pull);
    s.route("PUT", path, 200, pull);
    let update = PullUpdate {
        target_branch: Some("estable".into()),
        ..PullUpdate::default()
    };
    connect(&account(ProviderKind::Bitbucket, &s), "t")
        .update_pull_request(&repo(ProviderKind::Bitbucket, "o", "r"), 3, &update)
        .unwrap();
    assert_eq!(
        sent_to(&s, "PUT", path),
        json!({ "title": "Actual", "destination": { "branch": { "name": "estable" } } })
    );
}

#[test]
fn draft_prefixes_are_added_once_and_removed() {
    let marks = ["Draft:", "[Draft]"];
    assert_eq!(crate::draft_title("draft: x", &marks, true), "Draft: x");
    assert_eq!(crate::draft_title("[Draft] Draft: x", &marks, false), "x");
    assert_eq!(crate::draft_title("Ñu", &marks, true), "Draft: Ñu");
}

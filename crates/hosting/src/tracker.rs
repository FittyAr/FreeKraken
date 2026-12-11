//! Gestores de issues fuera del proveedor del repo (ISS-01): Jira (Cloud y
//! Data Center, con JQL) y Trello (las tarjetas de un tablero). Se leen y
//! se crean issues o tarjetas; editar y comentar se hace en su web.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::http::{Auth, Http, Json as _, Paging};
use crate::{HostError, Issue, IssueState, NewIssue, Result, timestamp};

/// Gestor externo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TrackerKind {
    Jira,
    Trello,
}

impl TrackerKind {
    pub const ALL: [TrackerKind; 2] = [TrackerKind::Jira, TrackerKind::Trello];

    pub fn name(self) -> &'static str {
        match self {
            TrackerKind::Jira => "Jira",
            TrackerKind::Trello => "Trello",
        }
    }
}

/// Gestor externo de un repo. El token no está aquí: va al llavero con
/// [`TrackerConfig::secret_key`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerConfig {
    pub kind: TrackerKind,
    /// Jira: la URL del sitio (`https://empresa.atlassian.net`). Trello: la
    /// de la API (vacía: `https://api.trello.com`).
    pub url: String,
    /// Jira Cloud: el email de la cuenta (vacío en Data Center, que usa un
    /// token personal). Trello: la clave de la API.
    pub user: String,
    /// Jira: la consulta JQL. Trello: el id corto del tablero (el de su URL).
    pub query: String,
}

impl TrackerConfig {
    /// Clave del llavero donde va el token.
    pub fn secret_key(&self) -> String {
        let kind = match self.kind {
            TrackerKind::Jira => "jira",
            TrackerKind::Trello => "trello",
        };
        format!("tracker:{kind}:{}:{}", self.base_url(), self.user)
    }

    fn base_url(&self) -> String {
        let url = self.url.trim().trim_end_matches('/');
        match (self.kind, url.is_empty()) {
            (TrackerKind::Trello, true) => "https://api.trello.com".to_owned(),
            (_, _) if url.starts_with("http://") || url.starts_with("https://") => url.to_owned(),
            _ => format!("https://{url}"),
        }
    }

    /// Dirección web del gestor (para abrir en el navegador).
    pub fn web_url(&self) -> String {
        match self.kind {
            TrackerKind::Jira => self.base_url(),
            TrackerKind::Trello => format!("https://trello.com/b/{}", self.query.trim()),
        }
    }
}

/// Issues abiertas del gestor, de la más reciente a la más vieja. Bloquea.
pub fn tracker_issues(config: &TrackerConfig, token: &str) -> Result<Vec<Issue>> {
    match config.kind {
        TrackerKind::Jira => jira_issues(config, token),
        TrackerKind::Trello => trello_cards(config, token),
    }
}

/// Crea una issue en Jira (en `project`, la clave del proyecto) o una
/// tarjeta en la primera lista abierta del tablero de Trello. Bloquea.
pub fn create_tracker_issue(
    config: &TrackerConfig,
    token: &str,
    project: &str,
    new: &NewIssue,
) -> Result<Issue> {
    match config.kind {
        TrackerKind::Jira => create_jira_issue(config, token, project, new),
        TrackerKind::Trello => create_trello_card(config, token, new),
    }
}

/// Proyecto de Jira donde crear issues: el de la consulta JQL
/// (`project = APP`, `project in (APP)`) o el de la clave de alguna issue
/// ya cargada (`APP-7`).
pub fn jira_project_hint(query: &str, issues: &[Issue]) -> Option<String> {
    let lower = query.to_ascii_lowercase();
    let from_query = lower.find("project").and_then(|at| {
        let rest = query[at + "project".len()..].trim_start();
        let rest = rest
            .strip_prefix('=')
            .or_else(|| {
                rest.get(..2)
                    .filter(|p| p.eq_ignore_ascii_case("in"))
                    .map(|_| &rest[2..])
            })?
            .trim_start()
            .trim_start_matches('(')
            .trim_start_matches(['"', '\'']);
        let key: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        (!key.is_empty()).then(|| key.to_ascii_uppercase())
    });
    from_query.or_else(|| {
        issues.iter().find_map(|i| {
            i.key
                .as_deref()?
                .rsplit_once('-')
                .map(|(p, _)| p.to_owned())
        })
    })
}

/// Campos de una issue de Jira que se piden.
const JIRA_FIELDS: &str = "summary,description,status,reporter,labels,updated,assignee";

/// Cliente de la API 2 de Jira (Cloud con email y token; Data Center con
/// token personal).
fn jira_http(config: &TrackerConfig, token: &str) -> Http {
    let auth = if config.user.trim().is_empty() {
        Auth::Bearer(token.to_owned())
    } else {
        Auth::Basic(config.user.trim().to_owned(), token.to_owned())
    };
    Http::new(format!("{}/rest/api/2", config.base_url()), auth)
}

/// Crea la issue con el tipo «Tarea» del proyecto (o el primero que no sea
/// subtarea) y la devuelve como la da Jira.
fn create_jira_issue(
    config: &TrackerConfig,
    token: &str,
    project: &str,
    new: &NewIssue,
) -> Result<Issue> {
    let project = project.trim();
    if project.is_empty() {
        return Err(HostError::NotFound);
    }
    let http = jira_http(config, token);
    let meta = http.get(
        &format!("project/{}", crate::http::encode_segment(project)),
        &[],
    )?;
    let types: Vec<&Value> = meta
        .list("/issueTypes")
        .into_iter()
        .filter(|t| !t.bool_at("/subtask"))
        .collect();
    let task = types
        .iter()
        .find(|t| {
            t.str_at("/name")
                .is_some_and(|n| ["task", "tarea"].contains(&n.to_lowercase().as_str()))
        })
        .or_else(|| types.first())
        .ok_or(HostError::Unsupported)?;
    let mut fields = serde_json::json!({
        "project": { "key": project },
        "summary": new.title,
        "description": new.body,
        "issuetype": { "id": task.string("/id") },
    });
    if !new.labels.is_empty() {
        // Jira no admite espacios en las etiquetas.
        fields["labels"] = new
            .labels
            .iter()
            .map(|l| l.replace(' ', "_"))
            .collect::<Vec<_>>()
            .into();
    }
    let created = http.send("POST", "issue", &serde_json::json!({ "fields": fields }))?;
    let key = created.string("/key");
    let issue = http.get(
        &format!("issue/{}", crate::http::encode_segment(&key)),
        &[("fields", JIRA_FIELDS)],
    )?;
    Ok(jira_issue(&config.base_url(), &issue))
}

/// Crea la tarjeta en la primera lista abierta del tablero.
fn create_trello_card(config: &TrackerConfig, token: &str, new: &NewIssue) -> Result<Issue> {
    let board = config.query.trim();
    if board.is_empty() {
        return Err(HostError::NotFound);
    }
    let http = Http::new(config.base_url(), Auth::None);
    let key = config.user.trim();
    let auth = [("key", key), ("token", token)];
    let lists = http.get(
        &format!("1/boards/{}/lists", crate::http::encode_segment(board)),
        &[auth[0], auth[1], ("filter", "open")],
    )?;
    let list = lists
        .list("")
        .first()
        .and_then(|l| l.opt_string("/id"))
        .ok_or(HostError::NotFound)?;
    // La autenticación de Trello va en la consulta también al crear.
    let query: String = [
        ("key", key),
        ("token", token),
        ("idList", list.as_str()),
        ("pos", "top"),
    ]
    .iter()
    .map(|(k, v)| format!("{k}={}", crate::http::encode_segment(v)))
    .collect::<Vec<_>>()
    .join("&");
    let card = http.send(
        "POST",
        &format!("1/cards?{query}"),
        &serde_json::json!({ "name": new.title, "desc": new.body }),
    )?;
    Ok(trello_card(&card))
}

fn jira_issues(config: &TrackerConfig, token: &str) -> Result<Vec<Issue>> {
    let base = config.base_url();
    let http = jira_http(config, token);
    let jql = if config.query.trim().is_empty() {
        "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC"
    } else {
        config.query.trim()
    };
    let query = [("jql", jql), ("fields", JIRA_FIELDS), ("maxResults", "100")];
    // Jira Cloud pasó la búsqueda a `search/jql`; Data Center sigue con
    // `search`.
    let page = match http.get("search/jql", &query) {
        Err(HostError::NotFound | HostError::Status { code: 410, .. }) => {
            http.get("search", &query)?
        }
        other => other?,
    };
    Ok(page
        .list("/issues")
        .into_iter()
        .map(|v| jira_issue(&base, v))
        .collect())
}

fn jira_issue(base: &str, v: &Value) -> Issue {
    let key = v.string("/key");
    Issue {
        number: v
            .str_at("/id")
            .and_then(|id| id.parse().ok())
            .unwrap_or_default(),
        title: v.string("/fields/summary"),
        body: crate::jira_markup::to_markdown(&v.string("/fields/description")),
        state: if v.str_at("/fields/status/statusCategory/key") == Some("done") {
            IssueState::Closed
        } else {
            IssueState::Open
        },
        author: v.string("/fields/reporter/displayName"),
        labels: v
            .list("/fields/labels")
            .iter()
            .filter_map(|l| l.as_str().map(str::to_owned))
            .chain(v.opt_string("/fields/status/name"))
            .collect(),
        web_url: format!("{base}/browse/{key}"),
        updated: jira_time(v.str_at("/fields/updated")),
        author_avatar: v.opt_string("/fields/reporter/avatarUrls/48x48"),
        assignees: v
            .opt_string("/fields/assignee/displayName")
            .into_iter()
            .collect(),
        key: Some(key).filter(|k| !k.is_empty()),
    }
}

/// Jira da las fechas como `2026-01-02T03:04:05.000+0100`, sin `:` en la
/// zona.
fn jira_time(value: Option<&str>) -> i64 {
    let Some(value) = value else { return 0 };
    let fixed = match value.len().checked_sub(5).map(|at| value.split_at(at)) {
        Some((head, zone))
            if (zone.starts_with('+') || zone.starts_with('-'))
                && zone[1..].bytes().all(|b| b.is_ascii_digit()) =>
        {
            format!("{head}{}:{}", &zone[..3], &zone[3..])
        }
        _ => value.to_owned(),
    };
    timestamp(Some(&fixed))
}

fn trello_cards(config: &TrackerConfig, token: &str) -> Result<Vec<Issue>> {
    let board = config.query.trim();
    if board.is_empty() {
        return Err(HostError::NotFound);
    }
    let http = Http::new(config.base_url(), Auth::None);
    let key = config.user.trim();
    let cards = http.get_all(
        &format!("1/boards/{}/cards/open", crate::http::encode_segment(board)),
        &[
            ("key", key),
            ("token", token),
            (
                "fields",
                "name,desc,idShort,url,dateLastActivity,labels,closed",
            ),
        ],
        Paging::Link,
    )?;
    let mut issues: Vec<Issue> = cards.iter().map(trello_card).collect();
    issues.sort_by_key(|i| std::cmp::Reverse(i.updated));
    Ok(issues)
}

fn trello_card(v: &Value) -> Issue {
    Issue {
        number: v.u64_at("/idShort").unwrap_or_default(),
        title: v.string("/name"),
        body: v.string("/desc"),
        state: if v.bool_at("/closed") {
            IssueState::Closed
        } else {
            IssueState::Open
        },
        author: String::new(),
        labels: v
            .list("/labels")
            .iter()
            .filter_map(|l| l.opt_string("/name"))
            .collect(),
        web_url: v.string("/url"),
        updated: timestamp(v.str_at("/dateLastActivity")),
        author_avatar: None,
        assignees: Vec::new(),
        key: None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use super::*;
    use crate::mock::MockServer;

    #[test]
    fn jira_searches_with_jql_and_falls_back_on_data_center() {
        let server = MockServer::start();
        server.route(
            "GET",
            "/rest/api/2/search",
            200,
            r#"{"issues":[{"id":"10001","key":"APP-7","fields":{"summary":"Botón roto","description":"No responde","status":{"name":"En curso","statusCategory":{"key":"indeterminate"}},"reporter":{"displayName":"Ana"},"labels":["ui"],"updated":"2026-01-02T03:04:05.000+0100","assignee":{"displayName":"Yo"}}}]}"#,
        );
        let config = TrackerConfig {
            kind: TrackerKind::Jira,
            url: server.base.clone(),
            user: String::new(),
            query: "project = APP".into(),
        };
        let issues = tracker_issues(&config, "pat").unwrap();
        assert_eq!(issues.len(), 1);
        let issue = &issues[0];
        assert_eq!(issue.reference(), "APP-7");
        assert_eq!(issue.number, 10001);
        assert_eq!(issue.labels, ["ui", "En curso"]);
        assert_eq!(issue.web_url, format!("{}/browse/APP-7", server.base));
        assert_eq!(issue.updated, 1_767_319_445);
        let sent = server.requests();
        // Primero la búsqueda nueva (404 aquí) y luego la de siempre.
        assert!(sent[0].target.starts_with("/rest/api/2/search/jql?"));
        assert!(
            sent[1].target.contains("jql=project+%3D+APP")
                || sent[1].target.contains("jql=project%20%3D%20APP")
        );
        assert_eq!(sent[1].header("authorization"), Some("Bearer pat"));
        assert!(config.secret_key().starts_with("tracker:jira:http://"));
    }

    #[test]
    fn jira_creates_issues_with_the_task_type() {
        let server = MockServer::start();
        server.route(
            "GET",
            "/rest/api/2/project/APP",
            200,
            r#"{"key":"APP","issueTypes":[{"id":"5","name":"Sub-task","subtask":true},
                {"id":"1","name":"Error","subtask":false},{"id":"3","name":"Tarea","subtask":false}]}"#,
        );
        server.route(
            "POST",
            "/rest/api/2/issue",
            201,
            r#"{"id":"10002","key":"APP-8"}"#,
        );
        server.route(
            "GET",
            "/rest/api/2/issue/APP-8",
            200,
            r#"{"id":"10002","key":"APP-8","fields":{"summary":"Nueva","status":{"name":"Por hacer","statusCategory":{"key":"new"}}}}"#,
        );
        let config = TrackerConfig {
            kind: TrackerKind::Jira,
            url: server.base.clone(),
            user: "ana@empresa.test".into(),
            query: String::new(),
        };
        let new = NewIssue {
            title: "Nueva".into(),
            body: "Pasos".into(),
            labels: vec!["mi etiqueta".into()],
            assignees: Vec::new(),
        };
        let issue = create_tracker_issue(&config, "tok", "APP", &new).unwrap();
        assert_eq!(issue.reference(), "APP-8");
        let sent = server.requests();
        let post = sent.iter().find(|r| r.method == "POST").unwrap();
        let body: Value = serde_json::from_str(&post.body).unwrap();
        assert_eq!(body.string("/fields/issuetype/id"), "3");
        assert_eq!(body.string("/fields/project/key"), "APP");
        assert_eq!(body.string("/fields/labels/0"), "mi_etiqueta");
        assert!(post.header("authorization").unwrap().starts_with("Basic "));
        assert_eq!(
            create_tracker_issue(&config, "tok", " ", &new),
            Err(HostError::NotFound)
        );
    }

    #[test]
    fn jira_projects_come_from_the_query_or_the_keys() {
        assert_eq!(
            jira_project_hint("project = app AND status = Open", &[]).as_deref(),
            Some("APP")
        );
        assert_eq!(
            jira_project_hint("Project IN (\"WEB\", APP)", &[]).as_deref(),
            Some("WEB")
        );
        let mut issue = Issue {
            number: 1,
            title: String::new(),
            body: String::new(),
            state: IssueState::Open,
            author: String::new(),
            labels: Vec::new(),
            web_url: String::new(),
            updated: 0,
            author_avatar: None,
            assignees: Vec::new(),
            key: Some("OPS-12".into()),
        };
        assert_eq!(
            jira_project_hint("assignee = currentUser()", std::slice::from_ref(&issue)).as_deref(),
            Some("OPS")
        );
        issue.key = None;
        assert_eq!(jira_project_hint("", &[issue]), None);
    }

    #[test]
    fn trello_creates_cards_in_the_first_list() {
        let server = MockServer::start();
        server.route(
            "GET",
            "/1/boards/abc123/lists",
            200,
            r#"[{"id":"l1","name":"Por hacer"},{"id":"l2","name":"Hecho"}]"#,
        );
        server.route(
            "POST",
            "/1/cards",
            200,
            r#"{"idShort":9,"name":"Nueva","desc":"Hacer","url":"https://trello.com/c/z"}"#,
        );
        let config = TrackerConfig {
            kind: TrackerKind::Trello,
            url: server.base.clone(),
            user: "clave".into(),
            query: "abc123".into(),
        };
        let new = NewIssue {
            title: "Nueva".into(),
            body: "Hacer".into(),
            ..NewIssue::default()
        };
        let card = create_tracker_issue(&config, "tok", "", &new).unwrap();
        assert_eq!((card.number, card.title.as_str()), (9, "Nueva"));
        let post = server
            .requests()
            .into_iter()
            .find(|r| r.method == "POST")
            .unwrap();
        assert!(post.target.contains("idList=l1"));
        assert!(post.target.contains("key=clave") && post.target.contains("token=tok"));
        assert!(post.body.contains(r#""name":"Nueva""#));
    }

    #[test]
    fn trello_lists_the_open_cards_of_a_board() {
        let server = MockServer::start();
        server.route(
            "GET",
            "/1/boards/abc123/cards/open",
            200,
            r#"[{"idShort":4,"name":"Vieja","desc":"","url":"https://trello.com/c/x","dateLastActivity":"2026-01-01T00:00:00.000Z","labels":[]},
                {"idShort":5,"name":"Nueva","desc":"Hacer","url":"https://trello.com/c/y","dateLastActivity":"2026-02-01T00:00:00.000Z","labels":[{"name":"urgente"}]}]"#,
        );
        let config = TrackerConfig {
            kind: TrackerKind::Trello,
            url: server.base.clone(),
            user: "clave".into(),
            query: "abc123".into(),
        };
        let cards = tracker_issues(&config, "tok").unwrap();
        assert_eq!(cards[0].title, "Nueva");
        assert_eq!(cards[0].reference(), "#5");
        assert_eq!(cards[0].labels, ["urgente"]);
        let sent = server.requests().pop().unwrap();
        assert!(sent.target.contains("key=clave"));
        assert!(sent.target.contains("token=tok"));
        assert_eq!(sent.header("authorization"), None);
        assert_eq!(config.web_url(), "https://trello.com/b/abc123");
    }
}

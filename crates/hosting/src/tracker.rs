//! Gestores de issues fuera del proveedor del repo (ISS-01): Jira (Cloud y
//! Data Center, con JQL) y Trello (las tarjetas de un tablero). Solo se
//! leen: crear, editar y comentar se hace en su web.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::http::{Auth, Http, Json as _, Paging};
use crate::{HostError, Issue, IssueState, Result, timestamp};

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

/// Campos de una issue de Jira que se piden.
const JIRA_FIELDS: &str = "summary,description,status,reporter,labels,updated,assignee";

fn jira_issues(config: &TrackerConfig, token: &str) -> Result<Vec<Issue>> {
    let base = config.base_url();
    let auth = if config.user.trim().is_empty() {
        Auth::Bearer(token.to_owned())
    } else {
        Auth::Basic(config.user.trim().to_owned(), token.to_owned())
    };
    let http = Http::new(format!("{base}/rest/api/2"), auth);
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
        body: v.string("/fields/description"),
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
    let mut issues: Vec<Issue> = cards
        .iter()
        .map(|v| Issue {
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
        })
        .collect();
    issues.sort_by_key(|i| std::cmp::Reverse(i.updated));
    Ok(issues)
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

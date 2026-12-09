//! GitLab.com y GitLab self-managed (API v4). Los PRs son merge requests.

use serde_json::{Value, json};

use crate::http::{Auth, Http, Json as _, Paging, encode_segment};
use crate::{
    Account, CheckRun, CheckStatus, Comment, Host, HostError, Issue, IssueState, ListState,
    MergeMethod, NewIssue, NewPullRequest, PrState, ProviderKind, PullRequest, PullRequestDetail,
    RemoteRepo, RepoRef, Result, Thread, User, timestamp,
};
use crate::{AccountItems, IssueUpdate, NewRepo, PullUpdate, Review, ReviewVerdict, ServerInfo};
use crate::{BranchRules, CheckStep, PatternOperator, ReviewComment, RulePattern};

/// Estado de un pipeline o un job de GitLab.
fn pipeline_status(v: &Value) -> CheckStatus {
    match v.str_at("/status") {
        Some("success") => CheckStatus::Success,
        Some("failed") => CheckStatus::Failure,
        Some("canceled" | "skipped" | "manual") => CheckStatus::Neutral,
        _ => CheckStatus::Pending,
    }
}

/// Si `branch` cae en el patrón de rama protegida `pattern` (admite `*`).
fn glob_matches(pattern: &str, branch: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == branch;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !branch.starts_with(first) || !branch[first.len()..].ends_with(last) {
        return false;
    }
    let mut rest = &branch[first.len()..branch.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
}

/// Regla de una expresión regular de las reglas de push.
fn regex_rule(v: &Value, key: &str, negate: bool) -> Option<RulePattern> {
    Some(RulePattern {
        operator: PatternOperator::Regex,
        pattern: v.opt_string(key)?,
        negate,
    })
}

/// Prefijos del título que marcan un borrador; el primero es el que se pone.
const DRAFT_PREFIXES: &[&str] = &["Draft:", "[Draft]", "(Draft)"];

pub(crate) struct GitLab {
    http: Http,
    host: String,
    username: String,
}

fn state_param(state: ListState) -> &'static str {
    match state {
        ListState::Open => "opened",
        ListState::Closed => "closed",
        ListState::All => "all",
    }
}

fn repo_of(v: &Value) -> RemoteRepo {
    RemoteRepo {
        full_name: v.string("/path_with_namespace"),
        clone_url: v.string("/http_url_to_repo"),
        ssh_url: v.opt_string("/ssh_url_to_repo"),
        web_url: v.string("/web_url"),
        private: v.str_at("/visibility") != Some("public"),
        fork: v.get("forked_from_project").is_some_and(|f| !f.is_null()),
        description: v.opt_string("/description"),
        default_branch: v.opt_string("/default_branch"),
        archived: v.bool_at("/archived"),
        parent_clone_url: v.opt_string("/forked_from_project/http_url_to_repo"),
    }
}

fn labels(v: &Value) -> Vec<String> {
    v.list("/labels")
        .iter()
        .filter_map(|l| l.as_str().map(str::to_owned))
        .collect()
}

fn mr_of(v: &Value) -> PullRequest {
    PullRequest {
        number: v.u64_at("/iid").unwrap_or_default(),
        title: v.string("/title"),
        body: v.string("/description"),
        state: match v.str_at("/state") {
            Some("merged") => PrState::Merged,
            Some("closed" | "locked") => PrState::Closed,
            _ => PrState::Open,
        },
        draft: v.bool_at("/draft") || v.bool_at("/work_in_progress"),
        author: v.string("/author/username"),
        source_branch: v.string("/source_branch"),
        target_branch: v.string("/target_branch"),
        from_fork: v.u64_at("/source_project_id") != v.u64_at("/target_project_id"),
        source_clone_url: None,
        web_url: v.string("/web_url"),
        updated: timestamp(v.str_at("/updated_at")),
        labels: labels(v),
        reviewers: v
            .list("/reviewers")
            .iter()
            .map(|r| r.string("/username"))
            .collect(),
        assignees: v
            .list("/assignees")
            .iter()
            .map(|r| r.string("/username"))
            .collect(),
        author_avatar: v.opt_string("/author/avatar_url"),
    }
}

fn issue_of(v: &Value) -> Issue {
    Issue {
        key: None,
        number: v.u64_at("/iid").unwrap_or_default(),
        title: v.string("/title"),
        body: v.string("/description"),
        state: if v.str_at("/state") == Some("closed") {
            IssueState::Closed
        } else {
            IssueState::Open
        },
        author: v.string("/author/username"),
        labels: labels(v),
        web_url: v.string("/web_url"),
        updated: timestamp(v.str_at("/updated_at")),
        author_avatar: v.opt_string("/author/avatar_url"),
        assignees: v
            .list("/assignees")
            .iter()
            .map(|a| a.string("/username"))
            .collect(),
    }
}

fn user_of(v: &Value) -> User {
    User {
        login: v.string("/username"),
        name: v.opt_string("/name"),
        avatar_url: v.opt_string("/avatar_url"),
    }
}

/// Repo de una MR o issue por su referencia completa (`grupo/app!12`).
fn repo_of_reference(host: &str, v: &Value) -> Option<RepoRef> {
    let full = v.str_at("/references/full")?;
    let path = full.rsplit_once(['!', '#']).map_or(full, |(path, _)| path);
    let (owner, name) = path.rsplit_once('/')?;
    Some(RepoRef {
        kind: ProviderKind::GitLab,
        host: host.to_owned(),
        owner: owner.to_owned(),
        name: name.to_owned(),
    })
}

impl GitLab {
    pub(crate) fn new(account: &Account, token: &str) -> Self {
        let base = account
            .api_base
            .clone()
            .unwrap_or_else(|| format!("https://{}/api/v4", account.host));
        // Los tokens OAuth van como Bearer; los personales, en su cabecera.
        let auth = if token.starts_with("oauth:") {
            Auth::Bearer(token.trim_start_matches("oauth:").to_owned())
        } else {
            Auth::PrivateToken(token.to_owned())
        };
        Self {
            http: Http::new(base, auth),
            host: account.host.clone(),
            username: account.username.clone(),
        }
    }

    fn project(repo: &RepoRef, rest: &str) -> String {
        format!("projects/{}/{rest}", encode_segment(&repo.full_name()))
    }

    /// Ids de usuario para asignar revisores o asignados. Los nombres que no
    /// existen se omiten.
    fn user_ids(&self, names: &[String]) -> Vec<u64> {
        names
            .iter()
            .filter_map(|name| {
                self.http
                    .get("users", &[("username", name)])
                    .ok()?
                    .list("")
                    .first()?
                    .u64_at("/id")
            })
            .collect()
    }
}

impl Host for GitLab {
    fn kind(&self) -> ProviderKind {
        ProviderKind::GitLab
    }

    fn current_user(&self) -> Result<User> {
        Ok(user_of(&self.http.get("user", &[])?))
    }

    fn collaborators(&self, repo: &RepoRef) -> Result<Vec<User>> {
        Ok(self
            .http
            .get_all(
                &Self::project(repo, "users"),
                &[("per_page", "100")],
                Paging::Link,
            )?
            .iter()
            .map(user_of)
            .collect())
    }

    fn my_items(&self) -> Result<AccountItems> {
        let mut items = AccountItems::default();
        let mine: [&[(&str, &str)]; 2] = [
            &[("scope", "created_by_me")],
            &[
                ("scope", "all"),
                ("reviewer_username", self.username.as_str()),
            ],
        ];
        for query in mine {
            let mut params = vec![("state", "opened"), ("per_page", "100")];
            params.extend_from_slice(query);
            for v in &self.http.get_all("merge_requests", &params, Paging::Link)? {
                if let Some(repo) = repo_of_reference(&self.host, v) {
                    items.pulls.push((repo, mr_of(v)));
                }
            }
        }
        let issues = self.http.get_all(
            "issues",
            &[
                ("state", "opened"),
                ("scope", "assigned_to_me"),
                ("per_page", "100"),
            ],
            Paging::Link,
        )?;
        for v in &issues {
            if let Some(repo) = repo_of_reference(&self.host, v) {
                items.issues.push((repo, issue_of(v)));
            }
        }
        items.dedup();
        Ok(items)
    }

    fn repos(&self) -> Result<Vec<RemoteRepo>> {
        let items = self.http.get_all(
            "projects",
            &[
                ("membership", "true"),
                ("order_by", "last_activity_at"),
                ("per_page", "100"),
            ],
            Paging::Link,
        )?;
        Ok(items.iter().map(repo_of).collect())
    }

    fn pull_requests(&self, repo: &RepoRef, state: ListState) -> Result<Vec<PullRequest>> {
        let items = self.http.get_all(
            &Self::project(repo, "merge_requests"),
            &[("state", state_param(state)), ("per_page", "50")],
            Paging::Link,
        )?;
        Ok(items.iter().map(mr_of).collect())
    }

    fn pull_request(&self, repo: &RepoRef, number: u64) -> Result<PullRequestDetail> {
        let v = self.http.get(
            &Self::project(repo, &format!("merge_requests/{number}")),
            &[],
        )?;
        let pr = mr_of(&v);
        let comments = self
            .http
            .get_all(
                &Self::project(repo, &format!("merge_requests/{number}/notes")),
                &[("sort", "asc"), ("per_page", "100")],
                Paging::Link,
            )?
            .iter()
            .filter(|n| !n.bool_at("/system"))
            .map(|n| Comment {
                author: n.string("/author/username"),
                body: n.string("/body"),
                created: timestamp(n.str_at("/created_at")),
                author_avatar: n.opt_string("/author/avatar_url"),
            })
            .collect();
        let checks = self
            .http
            .get(
                &Self::project(repo, &format!("merge_requests/{number}/pipelines")),
                &[],
            )
            .map_or_default(|v| {
                v.list("").first().map_or_default(|p| {
                    vec![CheckRun {
                        name: format!("pipeline #{}", p.u64_at("/id").unwrap_or_default()),
                        status: pipeline_status(p),
                        url: p.opt_string("/web_url"),
                        id: p.u64_at("/id").map(|id| id.to_string()),
                    }]
                })
            });
        Ok(PullRequestDetail {
            pr,
            comments,
            checks,
            head_sha: v.opt_string("/sha"),
        })
    }

    fn create_pull_request(&self, repo: &RepoRef, new: &NewPullRequest) -> Result<PullRequest> {
        let title = if new.draft {
            crate::draft_title(&new.title, DRAFT_PREFIXES, true)
        } else {
            new.title.clone()
        };
        let mut body = json!({
            "title": title,
            "description": new.body,
            "source_branch": new.source_branch,
            "target_branch": new.target_branch,
            "labels": new.labels.join(","),
            "reviewer_ids": self.user_ids(&new.reviewers),
            "assignee_ids": self.user_ids(&new.assignees),
        });
        // Desde un fork, el MR se crea en el fork apuntando al original.
        let path = match &new.source_owner {
            Some(owner) => {
                let target = self.http.get(
                    &format!("projects/{}", encode_segment(&repo.full_name())),
                    &[],
                )?;
                body["target_project_id"] = target.u64_at("/id").ok_or(HostError::NotFound)?.into();
                format!(
                    "projects/{}/merge_requests",
                    encode_segment(&format!("{owner}/{}", repo.name))
                )
            }
            None => Self::project(repo, "merge_requests"),
        };
        let v = self.http.send("POST", &path, &body)?;
        Ok(mr_of(&v))
    }

    fn merge_pull_request(&self, repo: &RepoRef, number: u64, method: MergeMethod) -> Result<()> {
        if method == MergeMethod::Rebase {
            return Err(HostError::Unsupported);
        }
        self.http.send(
            "PUT",
            &Self::project(repo, &format!("merge_requests/{number}/merge")),
            &json!({ "squash": method == MergeMethod::Squash }),
        )?;
        Ok(())
    }

    fn issues(&self, repo: &RepoRef, state: ListState) -> Result<Vec<Issue>> {
        let items = self.http.get_all(
            &Self::project(repo, "issues"),
            &[("state", state_param(state)), ("per_page", "50")],
            Paging::Link,
        )?;
        Ok(items.iter().map(issue_of).collect())
    }

    fn create_issue(&self, repo: &RepoRef, new: &NewIssue) -> Result<Issue> {
        let v = self.http.send(
            "POST",
            &Self::project(repo, "issues"),
            &json!({
                "title": new.title,
                "description": new.body,
                "labels": new.labels.join(","),
                "assignee_ids": self.user_ids(&new.assignees),
            }),
        )?;
        Ok(issue_of(&v))
    }

    fn comment(&self, repo: &RepoRef, thread: Thread, body: &str) -> Result<()> {
        let path = match thread {
            Thread::PullRequest(n) => format!("merge_requests/{n}/notes"),
            Thread::Issue(n) => format!("issues/{n}/notes"),
        };
        self.http.send(
            "POST",
            &Self::project(repo, &path),
            &json!({ "body": body }),
        )?;
        Ok(())
    }

    fn issue_comments(&self, repo: &RepoRef, number: u64) -> Result<Vec<Comment>> {
        Ok(self
            .http
            .get_all(
                &Self::project(repo, &format!("issues/{number}/notes")),
                &[("sort", "asc"), ("per_page", "100")],
                Paging::Link,
            )?
            .iter()
            .filter(|n| !n.bool_at("/system"))
            .map(|n| Comment {
                author: n.string("/author/username"),
                body: n.string("/body"),
                created: timestamp(n.str_at("/created_at")),
                author_avatar: n.opt_string("/author/avatar_url"),
            })
            .collect())
    }

    fn update_issue(&self, repo: &RepoRef, number: u64, update: &IssueUpdate) -> Result<Issue> {
        let mut body = serde_json::Map::new();
        if let Some(title) = &update.title {
            body.insert("title".into(), title.clone().into());
        }
        if let Some(text) = &update.body {
            body.insert("description".into(), text.clone().into());
        }
        if let Some(open) = update.open {
            body.insert(
                "state_event".into(),
                if open { "reopen" } else { "close" }.into(),
            );
        }
        if let Some(assignees) = &update.assignees {
            // Una lista vacía quita a todos los asignados.
            body.insert("assignee_ids".into(), json!(self.user_ids(assignees)));
        }
        let v = self.http.send(
            "PUT",
            &Self::project(repo, &format!("issues/{number}")),
            &serde_json::Value::Object(body),
        )?;
        Ok(issue_of(&v))
    }

    fn update_pull_request(
        &self,
        repo: &RepoRef,
        number: u64,
        update: &PullUpdate,
    ) -> Result<PullRequest> {
        let mut body = serde_json::Map::new();
        if let Some(title) = &update.title {
            body.insert("title".into(), title.clone().into());
        }
        if let Some(text) = &update.body {
            body.insert("description".into(), text.clone().into());
        }
        if let Some(open) = update.open {
            body.insert(
                "state_event".into(),
                if open { "reopen" } else { "close" }.into(),
            );
        }
        let path = Self::project(repo, &format!("merge_requests/{number}"));
        if let Some(branch) = &update.target_branch {
            body.insert("target_branch".into(), branch.clone().into());
        }
        if let Some(draft) = update.draft {
            let title = match &update.title {
                Some(title) => title.clone(),
                None => self.http.get(&path, &[])?.string("/title"),
            };
            let title = crate::draft_title(&title, DRAFT_PREFIXES, draft);
            body.insert("title".into(), title.into());
        }
        if let Some(labels) = &update.labels {
            body.insert("labels".into(), labels.join(",").into());
        }
        for (key, names) in [
            ("reviewer_ids", &update.reviewers),
            ("assignee_ids", &update.assignees),
        ] {
            if let Some(names) = names {
                let mut ids = Vec::new();
                for name in names {
                    let id = self.user_ids(std::slice::from_ref(name));
                    if id.is_empty() {
                        return Err(HostError::UnknownUser(name.clone()));
                    }
                    ids.extend(id);
                }
                // El 0 es «nadie»: una lista vacía se ignora.
                if ids.is_empty() {
                    ids.push(0);
                }
                body.insert(key.into(), json!(ids));
            }
        }
        let v = self.http.send("PUT", &path, &Value::Object(body))?;
        Ok(mr_of(&v))
    }

    /// GitLab solo registra aprobaciones: cada una cuenta como revisión.
    fn reviews(&self, repo: &RepoRef, number: u64) -> Result<Vec<Review>> {
        let v = self.http.get(
            &Self::project(repo, &format!("merge_requests/{number}/approvals")),
            &[],
        )?;
        Ok(v.list("/approved_by")
            .into_iter()
            .map(|a| Review {
                author: a.string("/user/username"),
                verdict: ReviewVerdict::Approve,
                body: String::new(),
                submitted: 0,
                author_avatar: a.opt_string("/user/avatar_url"),
            })
            .collect())
    }

    /// Aprobar usa la API de aprobaciones; comentar, una nota. GitLab no
    /// tiene «pedir cambios» en su API de aprobaciones.
    fn submit_review(
        &self,
        repo: &RepoRef,
        number: u64,
        verdict: ReviewVerdict,
        body: &str,
    ) -> Result<()> {
        match verdict {
            ReviewVerdict::RequestChanges => Err(HostError::Unsupported),
            ReviewVerdict::Comment => self.comment(repo, Thread::PullRequest(number), body),
            ReviewVerdict::Approve => {
                self.http.send(
                    "POST",
                    &Self::project(repo, &format!("merge_requests/{number}/approve")),
                    &json!({}),
                )?;
                if !body.trim().is_empty() {
                    self.comment(repo, Thread::PullRequest(number), body)?;
                }
                Ok(())
            }
        }
    }

    /// En un grupo, el proyecto va a su espacio de nombres
    /// (`namespaces/:id` acepta la ruta completa codificada).
    fn create_repo(&self, new: &NewRepo) -> Result<RemoteRepo> {
        let mut body = json!({
            "name": new.name,
            "visibility": if new.private { "private" } else { "public" },
        });
        if let Some(description) = &new.description {
            body["description"] = description.clone().into();
        }
        if let Some(group) = &new.owner {
            let namespace = self
                .http
                .get(&format!("namespaces/{}", encode_segment(group)), &[])?;
            body["namespace_id"] = namespace.u64_at("/id").ok_or(HostError::NotFound)?.into();
        }
        Ok(repo_of(&self.http.send("POST", "projects", &body)?))
    }

    /// Grupos donde la cuenta es al menos Developer (nivel 30), el mínimo
    /// para crear proyectos con la configuración por defecto.
    fn owners(&self) -> Result<Vec<String>> {
        Ok(self
            .http
            .get_all(
                "groups",
                &[("min_access_level", "30"), ("per_page", "100")],
                Paging::Link,
            )?
            .iter()
            .filter_map(|g| g.opt_string("/full_path"))
            .collect())
    }

    /// Lanza un pipeline nuevo para el MR.
    fn rerun_all_checks(&self, repo: &RepoRef, number: u64) -> Result<()> {
        self.http.send(
            "POST",
            &Self::project(repo, &format!("merge_requests/{number}/pipelines")),
            &Value::Null,
        )?;
        Ok(())
    }

    /// Los jobs del pipeline.
    fn check_steps(&self, repo: &RepoRef, check: &CheckRun) -> Result<Vec<CheckStep>> {
        let id = check.id.as_deref().ok_or(HostError::Unsupported)?;
        Ok(self
            .http
            .get_all(
                &Self::project(repo, &format!("pipelines/{id}/jobs")),
                &[("per_page", "100")],
                Paging::Link,
            )?
            .iter()
            .map(|job| CheckStep {
                name: match job.opt_string("/stage") {
                    Some(stage) => format!("{stage} · {}", job.string("/name")),
                    None => job.string("/name"),
                },
                status: pipeline_status(job),
                url: job.opt_string("/web_url"),
            })
            .collect())
    }

    /// Notas de las discusiones con posición en el diff.
    fn review_comments(&self, repo: &RepoRef, number: u64) -> Result<Vec<ReviewComment>> {
        let discussions = self.http.get_all(
            &Self::project(repo, &format!("merge_requests/{number}/discussions")),
            &[("per_page", "100")],
            Paging::Link,
        )?;
        Ok(discussions
            .iter()
            .flat_map(|d| d.list("/notes"))
            .filter(|n| n.get("position").is_some_and(|p| !p.is_null()))
            .map(|n| ReviewComment {
                author: n.string("/author/username"),
                author_avatar: n.opt_string("/author/avatar_url"),
                body: n.string("/body"),
                path: n.string("/position/new_path"),
                line: n.u64_at("/position/new_line"),
                start_line: n.u64_at("/position/line_range/start/new_line"),
                created: timestamp(n.str_at("/created_at")),
            })
            .collect())
    }

    /// Ramas protegidas (también por comodín) y reglas de push (solo en
    /// las ediciones que las tienen).
    fn branch_rules(&self, repo: &RepoRef, branch: &str) -> Result<BranchRules> {
        let protected = self.http.get_all(
            &Self::project(repo, "protected_branches"),
            &[("per_page", "100")],
            Paging::Link,
        )?;
        let mut rules = BranchRules {
            protected: protected.iter().any(|p| {
                p.str_at("/name")
                    .is_some_and(|name| glob_matches(name, branch))
            }),
            ..BranchRules::default()
        };
        if let Ok(push) = self.http.get(&Self::project(repo, "push_rule"), &[]) {
            rules.message_pattern = regex_rule(&push, "/commit_message_regex", false)
                .or_else(|| regex_rule(&push, "/commit_message_negative_regex", true));
            rules.email_pattern = regex_rule(&push, "/author_email_regex", false);
        }
        Ok(rules)
    }

    fn emails(&self) -> Result<Vec<String>> {
        let user = self.http.get("user", &[])?;
        let mut emails: Vec<String> = ["/email", "/commit_email", "/public_email"]
            .iter()
            .filter_map(|key| user.opt_string(key))
            .collect();
        if let Ok(list) = self.http.get_all("user/emails", &[], Paging::Link) {
            emails.extend(
                list.iter()
                    .filter(|e| e.str_at("/confirmed_at").is_some())
                    .filter_map(|e| e.opt_string("/email")),
            );
        }
        emails.dedup();
        Ok(emails)
    }

    fn add_ssh_key(&self, title: &str, public_key: &str) -> Result<()> {
        self.http.send(
            "POST",
            "user/keys",
            &json!({ "title": title, "key": public_key }),
        )?;
        Ok(())
    }

    /// Reintenta los trabajos fallidos del pipeline de la rama del MR.
    fn rerun_checks(&self, repo: &RepoRef, number: u64) -> Result<()> {
        let mr = self.http.get(
            &Self::project(repo, &format!("merge_requests/{number}")),
            &[],
        )?;
        let pipeline = mr.u64_at("/head_pipeline/id").ok_or(HostError::NotFound)?;
        self.http.send(
            "POST",
            &Self::project(repo, &format!("pipelines/{pipeline}/retry")),
            &Value::Null,
        )?;
        Ok(())
    }

    fn server_info(&self) -> Result<ServerInfo> {
        let v = self.http.get("version", &[])?;
        Ok(ServerInfo {
            version: v.opt_string("/version"),
            features: v
                .bool_at("/enterprise")
                .then(|| "enterprise".to_owned())
                .into_iter()
                .collect(),
        })
    }

    fn forks(&self, repo: &RepoRef) -> Result<Vec<RemoteRepo>> {
        let v = self.http.get(
            &Self::project(repo, "forks"),
            &[("order_by", "last_activity_at"), ("per_page", "100")],
        )?;
        Ok(v.list("").into_iter().map(repo_of).collect())
    }

    fn fork(&self, repo: &RepoRef) -> Result<RemoteRepo> {
        let v = self
            .http
            .send("POST", &Self::project(repo, "fork"), &Value::Null)?;
        Ok(repo_of(&v))
    }
}

#[cfg(test)]
mod tests {
    use super::glob_matches;

    #[test]
    fn protected_branch_patterns_accept_wildcards() {
        assert!(glob_matches("main", "main"));
        assert!(!glob_matches("main", "main2"));
        assert!(glob_matches("release/*", "release/1.0"));
        assert!(!glob_matches("release/*", "hotfix/1.0"));
        assert!(glob_matches("*-stable", "1-0-stable"));
        assert!(glob_matches("v*.*", "v1.2"));
        assert!(!glob_matches("v*.*", "v12"));
    }
}

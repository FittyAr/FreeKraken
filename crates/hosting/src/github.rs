//! GitHub y GitHub Enterprise Server (API REST v3).

use serde_json::{Value, json};

use crate::http::{Auth, Http, Json as _, Paging};
use crate::{
    Account, CheckRun, CheckStatus, Comment, Host, HostError, Issue, IssueState, ListState,
    MergeMethod, NewIssue, NewPullRequest, PrState, ProviderKind, PullRequest, PullRequestDetail,
    RemoteRepo, RepoRef, Result, Thread, User, timestamp,
};
use crate::{AccountItems, IssueUpdate, NewRepo, PullUpdate, Review, ReviewVerdict, ServerInfo};
use crate::{BranchRules, CheckStep, PatternOperator, ReviewComment, RulePattern};

pub(crate) struct GitHub {
    http: Http,
    /// Dirección de GraphQL: en un servidor propio no cuelga de la de REST.
    graphql: String,
    host: String,
}

/// URL de la API de un host de GitHub.
fn api_base(account: &Account) -> String {
    account.api_base.clone().unwrap_or_else(|| {
        if account.host.eq_ignore_ascii_case("github.com") {
            "https://api.github.com".to_owned()
        } else {
            format!("https://{}/api/v3", account.host)
        }
    })
}

fn state_param(state: ListState) -> &'static str {
    match state {
        ListState::Open => "open",
        ListState::Closed => "closed",
        ListState::All => "all",
    }
}

pub(crate) fn repo_of(v: &Value) -> RemoteRepo {
    RemoteRepo {
        full_name: v.string("/full_name"),
        clone_url: v.string("/clone_url"),
        ssh_url: v.opt_string("/ssh_url"),
        web_url: v.string("/html_url"),
        private: v.bool_at("/private"),
        fork: v.bool_at("/fork"),
        description: v.opt_string("/description"),
        default_branch: v.opt_string("/default_branch"),
        archived: v.bool_at("/archived"),
        // `parent` solo viene en la ficha de un repo, no en los listados.
        parent_clone_url: v.opt_string("/parent/clone_url"),
    }
}

/// PR de GitHub o Gitea (mismos campos).
pub(crate) fn pull_of(v: &Value) -> PullRequest {
    let merged = v.bool_at("/merged") || v.str_at("/merged_at").is_some();
    let state = match (v.str_at("/state"), merged) {
        (_, true) => PrState::Merged,
        (Some("closed"), _) => PrState::Closed,
        _ => PrState::Open,
    };
    let head_repo = v.str_at("/head/repo/full_name");
    let base_repo = v.str_at("/base/repo/full_name");
    PullRequest {
        number: v.u64_at("/number").unwrap_or_default(),
        title: v.string("/title"),
        body: v.string("/body"),
        state,
        draft: v.bool_at("/draft"),
        author: v.string("/user/login"),
        source_branch: v.string("/head/ref"),
        target_branch: v.string("/base/ref"),
        from_fork: head_repo.is_some() && head_repo != base_repo,
        source_clone_url: v.opt_string("/head/repo/clone_url"),
        web_url: v.string("/html_url"),
        updated: timestamp(v.str_at("/updated_at")),
        labels: v
            .list("/labels")
            .iter()
            .map(|l| l.string("/name"))
            .collect(),
        reviewers: v
            .list("/requested_reviewers")
            .iter()
            .map(|r| r.string("/login"))
            .collect(),
        assignees: v
            .list("/assignees")
            .iter()
            .map(|u| u.string("/login"))
            .collect(),
        author_avatar: v.opt_string("/user/avatar_url"),
    }
}

pub(crate) fn issue_of(v: &Value) -> Issue {
    Issue {
        key: None,
        number: v.u64_at("/number").unwrap_or_default(),
        title: v.string("/title"),
        body: v.string("/body"),
        state: if v.str_at("/state") == Some("closed") {
            IssueState::Closed
        } else {
            IssueState::Open
        },
        author: v.string("/user/login"),
        labels: v
            .list("/labels")
            .iter()
            .map(|l| l.string("/name"))
            .collect(),
        web_url: v.string("/html_url"),
        updated: timestamp(v.str_at("/updated_at")),
        author_avatar: v.opt_string("/user/avatar_url"),
        assignees: v
            .list("/assignees")
            .iter()
            .map(|a| a.string("/login"))
            .collect(),
    }
}

/// Cuerpo de `PATCH issues/N` (GitHub y Gitea).
pub(crate) fn issue_patch(update: &IssueUpdate) -> Value {
    let mut body = serde_json::Map::new();
    if let Some(title) = &update.title {
        body.insert("title".into(), title.clone().into());
    }
    if let Some(text) = &update.body {
        body.insert("body".into(), text.clone().into());
    }
    if let Some(open) = update.open {
        body.insert("state".into(), if open { "open" } else { "closed" }.into());
    }
    if let Some(assignees) = &update.assignees {
        body.insert("assignees".into(), json!(assignees));
    }
    Value::Object(body)
}

/// Cuerpo de `PATCH pulls/N` (GitHub y Gitea).
pub(crate) fn pull_patch(update: &PullUpdate) -> Value {
    let mut body = issue_patch(&IssueUpdate {
        title: update.title.clone(),
        body: update.body.clone(),
        open: update.open,
        assignees: None,
    });
    if let Some(base) = &update.target_branch {
        body["base"] = base.clone().into();
    }
    body
}

/// Pide y retira revisiones hasta que solo queden `wanted` (GitHub y Gitea).
pub(crate) fn set_reviewers(
    http: &Http,
    path: &str,
    current: &[String],
    wanted: &[String],
) -> Result<()> {
    let (add, remove) = crate::list_changes(current, wanted);
    for (method, names) in [("POST", add), ("DELETE", remove)] {
        if !names.is_empty() {
            http.send(method, path, &json!({ "reviewers": names }))?;
        }
    }
    Ok(())
}

/// Ruta para crear un repo (GitHub y Gitea): en una organización o en la
/// cuenta.
pub(crate) fn create_repo_path(new: &NewRepo) -> String {
    new.owner.as_deref().map_or_else(
        || "user/repos".to_owned(),
        |org| format!("orgs/{org}/repos"),
    )
}

/// Cuerpo para crear un repo (GitHub y Gitea).
pub(crate) fn create_repo_body(new: &NewRepo) -> Value {
    let mut body = json!({ "name": new.name, "private": new.private });
    if let Some(description) = &new.description {
        body["description"] = description.clone().into();
    }
    body
}

/// Revisión de la API de GitHub o de Gitea. Las pendientes (borradores)
/// y las de «revisión pedida» no cuentan.
pub(crate) fn review_of(v: &Value) -> Option<Review> {
    let verdict = match v.str_at("/state")? {
        "APPROVED" => ReviewVerdict::Approve,
        "CHANGES_REQUESTED" | "REQUEST_CHANGES" => ReviewVerdict::RequestChanges,
        "COMMENTED" | "COMMENT" | "DISMISSED" => ReviewVerdict::Comment,
        _ => return None,
    };
    let dismissed = v.pointer("/dismissed").and_then(Value::as_bool) == Some(true);
    Some(Review {
        author: v.string("/user/login"),
        verdict: if dismissed {
            ReviewVerdict::Comment
        } else {
            verdict
        },
        body: v.string("/body"),
        submitted: timestamp(v.str_at("/submitted_at")),
        author_avatar: v.opt_string("/user/avatar_url"),
    })
}

pub(crate) fn comment_of(v: &Value) -> Comment {
    Comment {
        author: v.string("/user/login"),
        body: v.string("/body"),
        created: timestamp(v.str_at("/created_at")),
        author_avatar: v.opt_string("/user/avatar_url"),
    }
}

/// Usuario de la API de GitHub o de Gitea.
pub(crate) fn user_of(v: &Value) -> User {
    User {
        login: v.string("/login"),
        name: v
            .opt_string("/name")
            .or_else(|| v.opt_string("/full_name"))
            .filter(|n| !n.is_empty()),
        avatar_url: v.opt_string("/avatar_url"),
    }
}

/// Repo de una URL de la API (`…/repos/dueño/nombre`).
pub(crate) fn repo_from_api_url(kind: ProviderKind, host: &str, url: &str) -> Option<RepoRef> {
    let (_, path) = url.split_once("/repos/")?;
    let (owner, name) = path.trim_end_matches('/').split_once('/')?;
    Some(RepoRef {
        kind,
        host: host.to_owned(),
        owner: owner.to_owned(),
        name: name.to_owned(),
    })
}

/// Estado de un check o un paso de GitHub (y de Gitea Actions).
pub(crate) fn run_status(v: &Value) -> CheckStatus {
    match (v.str_at("/status"), v.str_at("/conclusion")) {
        (Some("completed"), Some("success")) => CheckStatus::Success,
        (Some("completed"), Some("failure" | "timed_out" | "cancelled" | "action_required")) => {
            CheckStatus::Failure
        }
        (Some("completed"), _) => CheckStatus::Neutral,
        _ => CheckStatus::Pending,
    }
}

fn check_of(v: &Value) -> CheckRun {
    CheckRun {
        name: v.string("/name"),
        status: run_status(v),
        url: v.opt_string("/html_url"),
        id: v.u64_at("/id").map(|id| id.to_string()),
    }
}

/// Comentario de revisión de GitHub o Gitea.
pub(crate) fn review_comment_of(v: &Value) -> ReviewComment {
    ReviewComment {
        author: v.string("/user/login"),
        author_avatar: v.opt_string("/user/avatar_url"),
        body: v.string("/body"),
        path: v.string("/path"),
        line: v.u64_at("/line").or_else(|| v.u64_at("/new_position")),
        start_line: v.u64_at("/start_line"),
        created: timestamp(v.str_at("/created_at")),
    }
}

/// Regla de patrón de un conjunto de reglas de GitHub.
fn rule_pattern(v: &Value) -> RulePattern {
    RulePattern {
        operator: match v.str_at("/parameters/operator") {
            Some("starts_with") => PatternOperator::StartsWith,
            Some("ends_with") => PatternOperator::EndsWith,
            Some("contains") => PatternOperator::Contains,
            _ => PatternOperator::Regex,
        },
        pattern: v.string("/parameters/pattern"),
        negate: v.bool_at("/parameters/negate"),
    }
}

/// `head` de un PR nuevo: la rama, o `dueño:rama` si sale de un fork.
pub(crate) fn pull_head(new: &NewPullRequest) -> String {
    match &new.source_owner {
        Some(owner) => format!("{owner}:{}", new.source_branch),
        None => new.source_branch.clone(),
    }
}

impl GitHub {
    pub(crate) fn new(account: &Account, token: &str) -> Self {
        let base = api_base(account);
        let graphql = format!("{}/graphql", base.trim_end_matches("/v3"));
        Self {
            http: Http::new(base, Auth::Bearer(token.to_owned())),
            graphql,
            host: account.host.clone(),
        }
    }

    fn repo_path(repo: &RepoRef, rest: &str) -> String {
        format!("repos/{}/{}/{rest}", repo.owner, repo.name)
    }

    /// Pasa un PR a borrador o a listo para revisar: solo está en GraphQL.
    fn set_draft(&self, node_id: &str, draft: bool) -> Result<()> {
        let mutation = if draft {
            "convertPullRequestToDraft"
        } else {
            "markPullRequestReadyForReview"
        };
        let query = format!(
            "mutation($id: ID!) {{ {mutation}(input: {{ pullRequestId: $id }}) \
             {{ pullRequest {{ id }} }} }}"
        );
        let v = self.http.send(
            "POST",
            &self.graphql,
            &json!({ "query": query, "variables": { "id": node_id } }),
        )?;
        // GraphQL responde 200 también cuando falla.
        match v.str_at("/errors/0/message") {
            Some(message) => Err(HostError::Parse(message.to_owned())),
            None => Ok(()),
        }
    }
}

impl Host for GitHub {
    fn kind(&self) -> ProviderKind {
        ProviderKind::GitHub
    }

    fn current_user(&self) -> Result<User> {
        Ok(user_of(&self.http.get("user", &[])?))
    }

    fn collaborators(&self, repo: &RepoRef) -> Result<Vec<User>> {
        // Los asignables: los colaboradores sin necesitar permiso de push.
        Ok(self
            .http
            .get_all(
                &Self::repo_path(repo, "assignees"),
                &[("per_page", "100")],
                Paging::Link,
            )?
            .iter()
            .map(user_of)
            .collect())
    }

    fn my_items(&self) -> Result<AccountItems> {
        // Todas las páginas (hasta el límite general), lo más reciente
        // primero.
        let search = |q: &str| -> Result<Vec<Value>> {
            self.http.get_all(
                "search/issues",
                &[("q", q), ("per_page", "100"), ("sort", "updated")],
                Paging::LinkItems,
            )
        };
        let repo = |v: &Value| {
            repo_from_api_url(
                ProviderKind::GitHub,
                &self.host,
                v.str_at("/repository_url")?,
            )
        };
        let mut items = AccountItems::default();
        for q in [
            "is:open is:pr archived:false author:@me",
            "is:open is:pr archived:false review-requested:@me",
        ] {
            for v in search(q)? {
                if let Some(repo) = repo(&v) {
                    items.pulls.push((repo, pull_of(&v)));
                }
            }
        }
        for v in search("is:open is:issue archived:false assignee:@me")? {
            if let Some(repo) = repo(&v) {
                items.issues.push((repo, issue_of(&v)));
            }
        }
        items.dedup();
        Ok(items)
    }

    fn repos(&self) -> Result<Vec<RemoteRepo>> {
        let items = self.http.get_all(
            "user/repos",
            &[("per_page", "100"), ("sort", "updated")],
            Paging::Link,
        )?;
        Ok(items.iter().map(repo_of).collect())
    }

    fn pull_requests(&self, repo: &RepoRef, state: ListState) -> Result<Vec<PullRequest>> {
        let items = self.http.get_all(
            &Self::repo_path(repo, "pulls"),
            &[("state", state_param(state)), ("per_page", "50")],
            Paging::Link,
        )?;
        Ok(items.iter().map(pull_of).collect())
    }

    fn pull_request(&self, repo: &RepoRef, number: u64) -> Result<PullRequestDetail> {
        let v = self
            .http
            .get(&Self::repo_path(repo, &format!("pulls/{number}")), &[])?;
        let pr = pull_of(&v);
        let head_sha = v.opt_string("/head/sha");
        let comments = self
            .http
            .get_all(
                &Self::repo_path(repo, &format!("issues/{number}/comments")),
                &[("per_page", "100")],
                Paging::Link,
            )?
            .iter()
            .map(comment_of)
            .collect();
        let checks = match &head_sha {
            Some(sha) => self
                .http
                .get(
                    &Self::repo_path(repo, &format!("commits/{sha}/check-runs")),
                    &[("per_page", "100")],
                )
                .map_or_default(|v| v.list("/check_runs").into_iter().map(check_of).collect()),
            None => Vec::new(),
        };
        Ok(PullRequestDetail {
            pr,
            comments,
            checks,
            head_sha,
        })
    }

    fn create_pull_request(&self, repo: &RepoRef, new: &NewPullRequest) -> Result<PullRequest> {
        let v = self.http.send(
            "POST",
            &Self::repo_path(repo, "pulls"),
            &json!({
                "title": new.title,
                "body": new.body,
                "head": pull_head(new),
                "base": new.target_branch,
                "draft": new.draft,
            }),
        )?;
        let pr = pull_of(&v);
        if !new.reviewers.is_empty() {
            self.http.send(
                "POST",
                &Self::repo_path(repo, &format!("pulls/{}/requested_reviewers", pr.number)),
                &json!({ "reviewers": new.reviewers }),
            )?;
        }
        if !new.labels.is_empty() {
            self.http.send(
                "POST",
                &Self::repo_path(repo, &format!("issues/{}/labels", pr.number)),
                &json!({ "labels": new.labels }),
            )?;
        }
        // Los PRs se asignan como issues.
        if !new.assignees.is_empty() {
            self.http.send(
                "POST",
                &Self::repo_path(repo, &format!("issues/{}/assignees", pr.number)),
                &json!({ "assignees": new.assignees }),
            )?;
        }
        Ok(pr)
    }

    fn merge_pull_request(&self, repo: &RepoRef, number: u64, method: MergeMethod) -> Result<()> {
        let method = match method {
            MergeMethod::Merge => "merge",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "rebase",
        };
        self.http.send(
            "PUT",
            &Self::repo_path(repo, &format!("pulls/{number}/merge")),
            &json!({ "merge_method": method }),
        )?;
        Ok(())
    }

    fn issues(&self, repo: &RepoRef, state: ListState) -> Result<Vec<Issue>> {
        let items = self.http.get_all(
            &Self::repo_path(repo, "issues"),
            &[("state", state_param(state)), ("per_page", "50")],
            Paging::Link,
        )?;
        // La API de issues también devuelve los PRs.
        Ok(items
            .iter()
            .filter(|v| v.get("pull_request").is_none())
            .map(issue_of)
            .collect())
    }

    fn create_issue(&self, repo: &RepoRef, new: &NewIssue) -> Result<Issue> {
        let v = self.http.send(
            "POST",
            &Self::repo_path(repo, "issues"),
            &json!({
                "title": new.title,
                "body": new.body,
                "labels": new.labels,
                "assignees": new.assignees,
            }),
        )?;
        Ok(issue_of(&v))
    }

    fn comment(&self, repo: &RepoRef, thread: Thread, body: &str) -> Result<()> {
        let (Thread::PullRequest(number) | Thread::Issue(number)) = thread;
        self.http.send(
            "POST",
            &Self::repo_path(repo, &format!("issues/{number}/comments")),
            &json!({ "body": body }),
        )?;
        Ok(())
    }

    fn issue_comments(&self, repo: &RepoRef, number: u64) -> Result<Vec<Comment>> {
        Ok(self
            .http
            .get_all(
                &Self::repo_path(repo, &format!("issues/{number}/comments")),
                &[("per_page", "100")],
                Paging::Link,
            )?
            .iter()
            .map(comment_of)
            .collect())
    }

    fn update_issue(&self, repo: &RepoRef, number: u64, update: &IssueUpdate) -> Result<Issue> {
        let v = self.http.send(
            "PATCH",
            &Self::repo_path(repo, &format!("issues/{number}")),
            &issue_patch(update),
        )?;
        Ok(issue_of(&v))
    }

    fn update_pull_request(
        &self,
        repo: &RepoRef,
        number: u64,
        update: &PullUpdate,
    ) -> Result<PullRequest> {
        let path = Self::repo_path(repo, &format!("pulls/{number}"));
        let fields = pull_patch(update);
        let mut v = if fields.as_object().is_some_and(serde_json::Map::is_empty) {
            self.http.get(&path, &[])?
        } else {
            self.http.send("PATCH", &path, &fields)?
        };
        // Etiquetas, asignados, revisores y borrador van cada uno por su
        // lado.
        let before = pull_of(&v);
        let issue = |rest: &str| Self::repo_path(repo, &format!("issues/{number}{rest}"));
        let mut changed = false;
        if let Some(labels) = &update.labels {
            self.http
                .send("PUT", &issue("/labels"), &json!({ "labels": labels }))?;
            changed = true;
        }
        if let Some(assignees) = &update.assignees {
            self.http
                .send("PATCH", &issue(""), &json!({ "assignees": assignees }))?;
            changed = true;
        }
        if let Some(reviewers) = &update.reviewers {
            let path = format!("{path}/requested_reviewers");
            set_reviewers(&self.http, &path, &before.reviewers, reviewers)?;
            changed = true;
        }
        if let Some(draft) = update.draft.filter(|d| *d != before.draft) {
            self.set_draft(&v.string("/node_id"), draft)?;
            changed = true;
        }
        if changed {
            v = self.http.get(&path, &[])?;
        }
        Ok(pull_of(&v))
    }

    fn reviews(&self, repo: &RepoRef, number: u64) -> Result<Vec<Review>> {
        Ok(self
            .http
            .get_all(
                &Self::repo_path(repo, &format!("pulls/{number}/reviews")),
                &[("per_page", "100")],
                Paging::Link,
            )?
            .iter()
            .filter_map(review_of)
            .collect())
    }

    fn submit_review(
        &self,
        repo: &RepoRef,
        number: u64,
        verdict: ReviewVerdict,
        body: &str,
    ) -> Result<()> {
        let event = match verdict {
            ReviewVerdict::Approve => "APPROVE",
            ReviewVerdict::RequestChanges => "REQUEST_CHANGES",
            ReviewVerdict::Comment => "COMMENT",
        };
        self.http.send(
            "POST",
            &Self::repo_path(repo, &format!("pulls/{number}/reviews")),
            &json!({ "event": event, "body": body }),
        )?;
        Ok(())
    }

    fn create_repo(&self, new: &NewRepo) -> Result<RemoteRepo> {
        Ok(repo_of(&self.http.send(
            "POST",
            &create_repo_path(new),
            &create_repo_body(new),
        )?))
    }

    fn owners(&self) -> Result<Vec<String>> {
        Ok(self
            .http
            .get_all("user/orgs", &[("per_page", "100")], Paging::Link)?
            .iter()
            .filter_map(|o| o.opt_string("/login"))
            .collect())
    }

    /// `meta` solo trae `installed_version` en GitHub Enterprise Server.
    fn server_info(&self) -> Result<ServerInfo> {
        let v = self.http.get("meta", &[])?;
        let version = v.opt_string("/installed_version");
        Ok(ServerInfo {
            features: version
                .is_some()
                .then(|| "enterprise".to_owned())
                .into_iter()
                .collect(),
            version,
        })
    }

    fn forks(&self, repo: &RepoRef) -> Result<Vec<RemoteRepo>> {
        let v = self.http.get(
            &Self::repo_path(repo, "forks"),
            &[("sort", "newest"), ("per_page", "100")],
        )?;
        Ok(v.list("").into_iter().map(repo_of).collect())
    }

    fn fork(&self, repo: &RepoRef) -> Result<RemoteRepo> {
        let v = self
            .http
            .send("POST", &Self::repo_path(repo, "forks"), &Value::Null)?;
        Ok(repo_of(&v))
    }

    /// Relanza todos los workflows de la punta del PR.
    fn rerun_all_checks(&self, repo: &RepoRef, number: u64) -> Result<()> {
        let detail = self.pull_request(repo, number)?;
        let sha = detail.head_sha.ok_or(HostError::NotFound)?;
        let runs = self.http.get(
            &Self::repo_path(repo, "actions/runs"),
            &[("head_sha", &sha)],
        )?;
        for run in runs.list("/workflow_runs") {
            // Uno en curso no se puede relanzar: se deja.
            if run.str_at("/status") != Some("completed") {
                continue;
            }
            if let Some(id) = run.u64_at("/id") {
                self.http.send(
                    "POST",
                    &Self::repo_path(repo, &format!("actions/runs/{id}/rerun")),
                    &Value::Null,
                )?;
            }
        }
        Ok(())
    }

    /// En GitHub Actions el id del check es el del job, que trae sus pasos.
    /// Los checks de otras aplicaciones no tienen pasos.
    fn check_steps(&self, repo: &RepoRef, check: &CheckRun) -> Result<Vec<CheckStep>> {
        let id = check.id.as_deref().ok_or(HostError::Unsupported)?;
        let job = match self
            .http
            .get(&Self::repo_path(repo, &format!("actions/jobs/{id}")), &[])
        {
            Err(HostError::NotFound) => return Ok(Vec::new()),
            other => other?,
        };
        let url = job.opt_string("/html_url");
        Ok(job
            .list("/steps")
            .into_iter()
            .map(|step| CheckStep {
                name: step.string("/name"),
                status: run_status(step),
                url: url.clone(),
            })
            .collect())
    }

    fn review_comments(&self, repo: &RepoRef, number: u64) -> Result<Vec<ReviewComment>> {
        Ok(self
            .http
            .get_all(
                &Self::repo_path(repo, &format!("pulls/{number}/comments")),
                &[("per_page", "100")],
                Paging::Link,
            )?
            .iter()
            .map(review_comment_of)
            .collect())
    }

    /// Protección clásica de la rama y conjuntos de reglas que se le
    /// aplican (patrones de mensaje y de email del autor).
    fn branch_rules(&self, repo: &RepoRef, branch: &str) -> Result<BranchRules> {
        let encoded = crate::http::encode_segment(branch);
        let mut rules = BranchRules::default();
        match self
            .http
            .get(&Self::repo_path(repo, &format!("branches/{encoded}")), &[])
        {
            Ok(v) => rules.protected = v.bool_at("/protected"),
            // Rama sin publicar: no tiene reglas propias, pero los
            // conjuntos de reglas pueden aplicarse por patrón.
            Err(HostError::NotFound) => {}
            Err(err) => return Err(err),
        }
        let sets = match self.http.get(
            &Self::repo_path(repo, &format!("rules/branches/{encoded}")),
            &[],
        ) {
            Ok(v) => v,
            // Servidores sin conjuntos de reglas.
            Err(HostError::NotFound) => return Ok(rules),
            Err(err) => return Err(err),
        };
        for rule in sets.list("") {
            match rule.str_at("/type") {
                Some("commit_message_pattern") => rules.message_pattern = Some(rule_pattern(rule)),
                Some("commit_author_email_pattern") => {
                    rules.email_pattern = Some(rule_pattern(rule));
                }
                Some("update" | "non_fast_forward" | "pull_request" | "deletion") => {
                    rules.protected = true;
                }
                _ => {}
            }
        }
        Ok(rules)
    }

    fn emails(&self) -> Result<Vec<String>> {
        let mut emails: Vec<String> = self
            .http
            .get_all("user/emails", &[("per_page", "100")], Paging::Link)?
            .iter()
            .filter(|e| e.bool_at("/verified"))
            .filter_map(|e| e.opt_string("/email"))
            .collect();
        // Los emails anónimos de GitHub también son de la cuenta.
        if let Ok(user) = self.http.get("user", &[]) {
            let login = user.string("/login");
            if let Some(id) = user.u64_at("/id") {
                emails.push(format!("{id}+{login}@users.noreply.{}", self.host));
            }
            emails.push(format!("{login}@users.noreply.{}", self.host));
        }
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

    fn rerun_checks(&self, repo: &RepoRef, number: u64) -> Result<()> {
        let detail = self.pull_request(repo, number)?;
        let sha = detail.head_sha.ok_or(HostError::NotFound)?;
        let runs = self.http.get(
            &Self::repo_path(repo, "actions/runs"),
            &[("head_sha", &sha), ("status", "failure")],
        )?;
        for run in runs.list("/workflow_runs") {
            if let Some(id) = run.u64_at("/id") {
                self.http.send(
                    "POST",
                    &Self::repo_path(repo, &format!("actions/runs/{id}/rerun-failed-jobs")),
                    &Value::Null,
                )?;
            }
        }
        Ok(())
    }
}

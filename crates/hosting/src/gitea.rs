//! Gitea y Forgejo (API v1, parecida a la de GitHub).

use serde_json::{Value, json};

use crate::ServerInfo;
use crate::github::{
    comment_of, create_repo_body, create_repo_path, issue_of, issue_patch, pull_of, pull_patch,
    repo_of, review_of, set_reviewers, user_of,
};
use crate::http::{Auth, Http, Json as _, Paging};
use crate::{
    Account, CheckRun, CheckStatus, Host, Issue, ListState, MergeMethod, NewIssue, NewPullRequest,
    ProviderKind, PullRequest, PullRequestDetail, RemoteRepo, RepoRef, Result, Thread, User,
};
use crate::{AccountItems, Comment, IssueUpdate, NewRepo, PullUpdate, Review, ReviewVerdict};
use crate::{BranchRules, CheckStep, HostError, ReviewComment, timestamp};

/// Prefijos del título que marcan un borrador; el primero es el que se pone.
const DRAFT_PREFIXES: &[&str] = &["WIP:", "[WIP]"];

pub(crate) struct Gitea {
    http: Http,
    host: String,
}

/// Ejecución (y job, si lo trae) de Gitea Actions en la dirección de un
/// estado: `…/actions/runs/12/jobs/0` → `12/0`.
fn action_id(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("/actions/runs/")?;
    let mut parts = rest.split('/');
    let run = parts
        .next()
        .filter(|r| r.bytes().all(|b| b.is_ascii_digit()))?;
    if run.is_empty() {
        return None;
    }
    match (parts.next(), parts.next()) {
        (Some("jobs"), Some(job)) if job.bytes().all(|b| b.is_ascii_digit()) && !job.is_empty() => {
            Some(format!("{run}/{job}"))
        }
        _ => Some(run.to_owned()),
    }
}

fn state_param(state: ListState) -> &'static str {
    match state {
        ListState::Open => "open",
        ListState::Closed => "closed",
        ListState::All => "all",
    }
}

impl Gitea {
    pub(crate) fn new(account: &Account, token: &str) -> Self {
        let base = account
            .api_base
            .clone()
            .unwrap_or_else(|| format!("https://{}/api/v1", account.host));
        Self {
            http: Http::new(base, Auth::Token(token.to_owned())),
            host: account.host.clone(),
        }
    }

    fn repo_path(repo: &RepoRef, rest: &str) -> String {
        format!("repos/{}/{}/{rest}", repo.owner, repo.name)
    }

    /// Identificadores de las etiquetas, del repo o de su organización: la
    /// API no las acepta por nombre. Las que no existen se omiten.
    fn label_ids(&self, repo: &RepoRef, names: &[String]) -> Result<Vec<u64>> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let mut known = self
            .http
            .get_all(&Self::repo_path(repo, "labels"), &[], Paging::Link)?;
        // Un usuario no tiene etiquetas de organización: falla y no importa.
        known.extend(
            self.http
                .get_all(&format!("orgs/{}/labels", repo.owner), &[], Paging::Link)
                .unwrap_or_default(),
        );
        Ok(names
            .iter()
            .filter_map(|name| {
                known
                    .iter()
                    .find(|l| l.string("/name").eq_ignore_ascii_case(name))?
                    .u64_at("/id")
            })
            .collect())
    }
}

impl Host for Gitea {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Gitea
    }

    fn current_user(&self) -> Result<User> {
        Ok(user_of(&self.http.get("user", &[])?))
    }

    fn collaborators(&self, repo: &RepoRef) -> Result<Vec<User>> {
        Ok(self
            .http
            .get_all(
                &Self::repo_path(repo, "assignees"),
                &[("limit", "50")],
                Paging::Link,
            )?
            .iter()
            .map(user_of)
            .collect())
    }

    fn my_items(&self) -> Result<AccountItems> {
        let search = |query: &[(&str, &str)]| -> Result<Vec<Value>> {
            let mut params = vec![("state", "open"), ("limit", "50")];
            params.extend_from_slice(query);
            self.http
                .get_all("repos/issues/search", &params, Paging::Link)
        };
        let repo = |v: &Value| {
            Some(RepoRef {
                kind: ProviderKind::Gitea,
                host: self.host.clone(),
                owner: v.str_at("/repository/owner")?.to_owned(),
                name: v.str_at("/repository/name")?.to_owned(),
            })
        };
        let mut items = AccountItems::default();
        for flag in ["created", "review_requested"] {
            for v in search(&[("type", "pulls"), (flag, "true")])? {
                if let Some(repo) = repo(&v) {
                    items.pulls.push((repo, pull_of(&v)));
                }
            }
        }
        for v in search(&[("type", "issues"), ("assigned", "true")])? {
            if let Some(repo) = repo(&v) {
                items.issues.push((repo, issue_of(&v)));
            }
        }
        items.dedup();
        Ok(items)
    }

    fn repos(&self) -> Result<Vec<RemoteRepo>> {
        let items = self
            .http
            .get_all("user/repos", &[("limit", "50")], Paging::Link)?;
        Ok(items.iter().map(repo_of).collect())
    }

    fn pull_requests(&self, repo: &RepoRef, state: ListState) -> Result<Vec<PullRequest>> {
        let items = self.http.get_all(
            &Self::repo_path(repo, "pulls"),
            &[("state", state_param(state)), ("limit", "50")],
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
                &[],
                Paging::Link,
            )?
            .iter()
            .map(comment_of)
            .collect();
        let checks = match &head_sha {
            Some(sha) => self
                .http
                .get(
                    &Self::repo_path(repo, &format!("commits/{sha}/status")),
                    &[],
                )
                .map_or_default(|v| {
                    v.list("/statuses")
                        .into_iter()
                        .map(|s| CheckRun {
                            name: s.string("/context"),
                            status: match s.str_at("/status") {
                                Some("success") => CheckStatus::Success,
                                Some("failure" | "error") => CheckStatus::Failure,
                                Some("pending") => CheckStatus::Pending,
                                _ => CheckStatus::Neutral,
                            },
                            url: s.opt_string("/target_url"),
                            // Los de Gitea Actions llevan su ejecución.
                            id: s.str_at("/target_url").and_then(action_id),
                        })
                        .collect()
                }),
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
        // Los borradores en Gitea se marcan con el prefijo del título.
        let title = if new.draft {
            crate::draft_title(&new.title, DRAFT_PREFIXES, true)
        } else {
            new.title.clone()
        };
        // `assignees` va en la creación: Gitea lo acepta en los PRs igual
        // que en las issues.
        let mut body = json!({
            "title": title,
            "body": new.body,
            "head": crate::github::pull_head(new),
            "base": new.target_branch,
            "assignees": new.assignees,
        });
        if !new.labels.is_empty() {
            body["labels"] = json!(self.label_ids(repo, &new.labels)?);
        }
        let v = self
            .http
            .send("POST", &Self::repo_path(repo, "pulls"), &body)?;
        let pr = pull_of(&v);
        if !new.reviewers.is_empty() {
            self.http.send(
                "POST",
                &Self::repo_path(repo, &format!("pulls/{}/requested_reviewers", pr.number)),
                &json!({ "reviewers": new.reviewers }),
            )?;
        }
        Ok(pr)
    }

    /// Comentarios de cada revisión del PR. En Gitea `position` es la línea
    /// en la versión nueva del archivo.
    fn review_comments(&self, repo: &RepoRef, number: u64) -> Result<Vec<ReviewComment>> {
        let reviews = self.http.get_all(
            &Self::repo_path(repo, &format!("pulls/{number}/reviews")),
            &[],
            Paging::Link,
        )?;
        let mut out = Vec::new();
        for review in &reviews {
            let Some(id) = review.u64_at("/id") else {
                continue;
            };
            let comments = self.http.get_all(
                &Self::repo_path(repo, &format!("pulls/{number}/reviews/{id}/comments")),
                &[],
                Paging::Link,
            )?;
            out.extend(comments.iter().map(|c| ReviewComment {
                author: c.string("/user/login"),
                author_avatar: c.opt_string("/user/avatar_url"),
                body: c.string("/body"),
                path: c.string("/path"),
                line: c.u64_at("/position").filter(|line| *line > 0),
                start_line: None,
                created: timestamp(c.str_at("/created_at")),
            }));
        }
        Ok(out)
    }

    /// Pasos de un job de Gitea Actions. La web numera las ejecuciones por
    /// repo y la API por id: se busca la ejecución por su número entre las
    /// recientes. Sin API de Actions (servidores viejos, Forgejo sin ella),
    /// `Unsupported`.
    fn check_steps(&self, repo: &RepoRef, check: &CheckRun) -> Result<Vec<CheckStep>> {
        let id = check.id.as_deref().ok_or(HostError::Unsupported)?;
        let (number, job) = match id.split_once('/') {
            Some((run, job)) => (run, job.parse::<usize>().ok()),
            None => (id, None),
        };
        let unsupported = |err: HostError| match err {
            HostError::NotFound => HostError::Unsupported,
            err => err,
        };
        let runs = self
            .http
            .get(&Self::repo_path(repo, "actions/runs"), &[("limit", "50")])
            .map_err(unsupported)?;
        let run_id = runs
            .list("/workflow_runs")
            .iter()
            .find(|r| r.u64_at("/run_number").map(|n| n.to_string()).as_deref() == Some(number))
            .and_then(|r| r.u64_at("/id"))
            .map_or_else(|| number.to_owned(), |id| id.to_string());
        let jobs = self
            .http
            .get(
                &Self::repo_path(repo, &format!("actions/runs/{run_id}/jobs")),
                &[],
            )
            .map_err(unsupported)?;
        let jobs = jobs.list("/jobs");
        let step_of = |v: &Value, url: Option<String>| CheckStep {
            name: v.string("/name"),
            status: crate::github::run_status(v),
            url,
        };
        // El job de la dirección (o el único): sus pasos; si no, los jobs.
        let chosen = match (job, jobs.as_slice()) {
            (Some(ix), list) => list.get(ix).copied(),
            (None, [only]) => Some(*only),
            _ => None,
        };
        Ok(match chosen {
            Some(job) => {
                let url = job.opt_string("/html_url").or_else(|| check.url.clone());
                job.list("/steps")
                    .into_iter()
                    .map(|step| step_of(step, url.clone()))
                    .collect()
            }
            None => jobs
                .into_iter()
                .map(|j| step_of(j, j.opt_string("/html_url")))
                .collect(),
        })
    }

    fn branch_rules(&self, repo: &RepoRef, branch: &str) -> Result<BranchRules> {
        let encoded = crate::http::encode_segment(branch);
        match self
            .http
            .get(&Self::repo_path(repo, &format!("branches/{encoded}")), &[])
        {
            Ok(v) => Ok(BranchRules {
                protected: v.bool_at("/protected"),
                ..BranchRules::default()
            }),
            Err(HostError::NotFound) => Ok(BranchRules::default()),
            Err(err) => Err(err),
        }
    }

    fn emails(&self) -> Result<Vec<String>> {
        Ok(self
            .http
            .get_all("user/emails", &[], Paging::Link)?
            .iter()
            .filter(|e| e.bool_at("/verified"))
            .filter_map(|e| e.opt_string("/email"))
            .collect())
    }

    fn add_ssh_key(&self, title: &str, public_key: &str) -> Result<()> {
        self.http.send(
            "POST",
            "user/keys",
            &json!({ "title": title, "key": public_key }),
        )?;
        Ok(())
    }

    fn merge_pull_request(&self, repo: &RepoRef, number: u64, method: MergeMethod) -> Result<()> {
        let method = match method {
            MergeMethod::Merge => "merge",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "rebase",
        };
        self.http.send(
            "POST",
            &Self::repo_path(repo, &format!("pulls/{number}/merge")),
            &json!({ "Do": method }),
        )?;
        Ok(())
    }

    fn issues(&self, repo: &RepoRef, state: ListState) -> Result<Vec<Issue>> {
        let items = self.http.get_all(
            &Self::repo_path(repo, "issues"),
            &[
                ("state", state_param(state)),
                ("type", "issues"),
                ("limit", "50"),
            ],
            Paging::Link,
        )?;
        Ok(items.iter().map(issue_of).collect())
    }

    fn create_issue(&self, repo: &RepoRef, new: &NewIssue) -> Result<Issue> {
        let mut body = json!({ "title": new.title, "body": new.body, "assignees": new.assignees });
        if !new.labels.is_empty() {
            body["labels"] = json!(self.label_ids(repo, &new.labels)?);
        }
        let v = self
            .http
            .send("POST", &Self::repo_path(repo, "issues"), &body)?;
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
                &[],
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
        let mut fields = pull_patch(update);
        if let Some(assignees) = &update.assignees {
            fields["assignees"] = json!(assignees);
        }
        if let Some(labels) = &update.labels {
            fields["labels"] = json!(self.label_ids(repo, labels)?);
        }
        if let Some(draft) = update.draft {
            let title = match &update.title {
                Some(title) => title.clone(),
                None => self.http.get(&path, &[])?.string("/title"),
            };
            fields["title"] = crate::draft_title(&title, DRAFT_PREFIXES, draft).into();
        }
        let mut v = if fields.as_object().is_some_and(serde_json::Map::is_empty) {
            self.http.get(&path, &[])?
        } else {
            self.http.send("PATCH", &path, &fields)?
        };
        if let Some(reviewers) = &update.reviewers {
            let current = pull_of(&v).reviewers;
            let reviewers_path = format!("{path}/requested_reviewers");
            set_reviewers(&self.http, &reviewers_path, &current, reviewers)?;
            v = self.http.get(&path, &[])?;
        }
        Ok(pull_of(&v))
    }

    fn reviews(&self, repo: &RepoRef, number: u64) -> Result<Vec<Review>> {
        Ok(self
            .http
            .get_all(
                &Self::repo_path(repo, &format!("pulls/{number}/reviews")),
                &[],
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
            ReviewVerdict::Approve => "APPROVED",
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
            .get_all("user/orgs", &[("limit", "50")], Paging::Link)?
            .iter()
            .filter_map(|o| o.opt_string("/username").or_else(|| o.opt_string("/name")))
            .collect())
    }

    /// Forgejo publica su versión con el sufijo de la de Gitea de la que
    /// parte (`7.0.0+gitea-1.21.0`): así se distinguen.
    fn server_info(&self) -> Result<ServerInfo> {
        let version = self.http.get("version", &[])?.opt_string("/version");
        let forgejo = version.as_deref().is_some_and(|v| v.contains("+gitea"));
        Ok(ServerInfo {
            version,
            features: forgejo.then(|| "forgejo".to_owned()).into_iter().collect(),
        })
    }

    fn forks(&self, repo: &RepoRef) -> Result<Vec<RemoteRepo>> {
        let v = self
            .http
            .get(&Self::repo_path(repo, "forks"), &[("limit", "50")])?;
        Ok(v.list("").into_iter().map(repo_of).collect())
    }

    fn fork(&self, repo: &RepoRef) -> Result<RemoteRepo> {
        let v = self
            .http
            .send("POST", &Self::repo_path(repo, "forks"), &Value::Null)?;
        Ok(repo_of(&v))
    }
}

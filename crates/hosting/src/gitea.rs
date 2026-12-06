//! Gitea y Forgejo (API v1, parecida a la de GitHub).

use serde_json::{Value, json};

use crate::github::{comment_of, issue_of, issue_patch, pull_of, repo_of, review_of};
use crate::http::{Auth, Http, Json as _, Paging};
use crate::{
    Account, CheckRun, CheckStatus, Host, Issue, ListState, MergeMethod, NewIssue, NewPullRequest,
    ProviderKind, PullRequest, PullRequestDetail, RemoteRepo, RepoRef, Result, Thread, User,
};
use crate::{Comment, IssueUpdate, Review, ReviewVerdict};

pub(crate) struct Gitea {
    http: Http,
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
        }
    }

    fn repo_path(repo: &RepoRef, rest: &str) -> String {
        format!("repos/{}/{}/{rest}", repo.owner, repo.name)
    }
}

impl Host for Gitea {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Gitea
    }

    fn current_user(&self) -> Result<User> {
        let v = self.http.get("user", &[])?;
        Ok(User {
            login: v.string("/login"),
            name: v.opt_string("/full_name"),
            avatar_url: v.opt_string("/avatar_url"),
        })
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
            format!("WIP: {}", new.title)
        } else {
            new.title.clone()
        };
        let v = self.http.send(
            "POST",
            &Self::repo_path(repo, "pulls"),
            &json!({
                "title": title,
                "body": new.body,
                "head": new.source_branch,
                "base": new.target_branch,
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
        Ok(pr)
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
        let v = self.http.send(
            "POST",
            &Self::repo_path(repo, "issues"),
            &json!({ "title": new.title, "body": new.body }),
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

    fn create_repo(&self, name: &str, private: bool) -> Result<RemoteRepo> {
        let v = self.http.send(
            "POST",
            "user/repos",
            &json!({ "name": name, "private": private }),
        )?;
        Ok(repo_of(&v))
    }

    fn fork(&self, repo: &RepoRef) -> Result<RemoteRepo> {
        let v = self
            .http
            .send("POST", &Self::repo_path(repo, "forks"), &Value::Null)?;
        Ok(repo_of(&v))
    }
}

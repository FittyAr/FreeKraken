//! Azure DevOps Services y Server (API de Git). Los issues son work items
//! y no están cubiertos.

use serde_json::{Value, json};

use crate::AccountItems;
use crate::http::{Auth, Http, Json as _, Paging, encode_segment};
use crate::{
    Account, CheckRun, CheckStatus, Comment, Host, HostError, Issue, ListState, MergeMethod,
    NewIssue, NewPullRequest, PrState, ProviderKind, PullRequest, PullRequestDetail, PullUpdate,
    RemoteRepo, RepoRef, Result, Thread, User, timestamp,
};

const API: (&str, &str) = ("api-version", "7.1");

pub(crate) struct Azure {
    http: Http,
    host: String,
    org: String,
}

fn branch(reference: &str) -> String {
    reference
        .strip_prefix("refs/heads/")
        .unwrap_or(reference)
        .to_owned()
}

fn repo_of(v: &Value) -> RemoteRepo {
    RemoteRepo {
        full_name: format!("{}/{}", v.string("/project/name"), v.string("/name")),
        clone_url: v.string("/remoteUrl"),
        ssh_url: v.opt_string("/sshUrl"),
        web_url: v.string("/webUrl"),
        private: v.str_at("/project/visibility") != Some("public"),
        fork: v.bool_at("/isFork"),
        description: None,
        default_branch: v.str_at("/defaultBranch").map(branch),
        // Un repo deshabilitado no admite cambios: es lo más parecido a
        // archivado.
        archived: v.bool_at("/isDisabled"),
        parent_clone_url: v.opt_string("/parentRepository/remoteUrl"),
    }
}

impl Azure {
    pub(crate) fn new(account: &Account, token: &str) -> Self {
        let base = account
            .api_base
            .clone()
            .unwrap_or_else(|| format!("https://dev.azure.com/{}", account.username));
        Self {
            http: Http::new(base, Auth::Basic(String::new(), token.to_owned())),
            host: account.host.clone(),
            org: account.username.clone(),
        }
    }

    /// Ruta de un recurso del repo; `owner` es `organización/proyecto`.
    fn repo_path(repo: &RepoRef, rest: &str) -> String {
        let project = repo.owner.split_once('/').map_or("", |(_, p)| p);
        format!(
            "{}/_apis/git/repositories/{}/{rest}",
            encode_segment(project),
            encode_segment(&repo.name)
        )
    }

    fn pull_of(repo: &RepoRef, v: &Value, web_base: &str) -> PullRequest {
        let number = v.u64_at("/pullRequestId").unwrap_or_default();
        let project = repo.owner.split_once('/').map_or("", |(_, p)| p);
        PullRequest {
            number,
            title: v.string("/title"),
            body: v.string("/description"),
            state: match v.str_at("/status") {
                Some("completed") => PrState::Merged,
                Some("abandoned") => PrState::Closed,
                _ => PrState::Open,
            },
            draft: v.bool_at("/isDraft"),
            author: v.string("/createdBy/displayName"),
            source_branch: v.str_at("/sourceRefName").map_or_default(branch),
            target_branch: v.str_at("/targetRefName").map_or_default(branch),
            from_fork: v.get("forkSource").is_some_and(|f| !f.is_null()),
            source_clone_url: None,
            web_url: format!(
                "{web_base}/{}/_git/{}/pullrequest/{number}",
                encode_segment(project),
                encode_segment(&repo.name)
            ),
            updated: timestamp(v.str_at("/creationDate")),
            labels: v
                .list("/labels")
                .iter()
                .map(|l| l.string("/name"))
                .collect(),
            reviewers: v
                .list("/reviewers")
                .iter()
                .map(|r| r.string("/displayName"))
                .collect(),
            author_avatar: v.opt_string("/createdBy/imageUrl"),
        }
    }

    fn web_base(repo: &RepoRef) -> String {
        let org = repo.owner.split('/').next().unwrap_or_default();
        format!("https://dev.azure.com/{}", encode_segment(org))
    }
}

impl Host for Azure {
    fn kind(&self) -> ProviderKind {
        ProviderKind::AzureDevOps
    }

    fn current_user(&self) -> Result<User> {
        let v = self.http.get("_apis/connectionData", &[])?;
        Ok(User {
            login: v.string("/authenticatedUser/properties/Account/$value"),
            name: v.opt_string("/authenticatedUser/providerDisplayName"),
            avatar_url: None,
        })
    }

    /// PRs activos de la organización creados por la cuenta o con su
    /// revisión. Los work items no están cubiertos.
    fn my_items(&self) -> Result<AccountItems> {
        let me = self.http.get("_apis/connectionData", &[])?;
        let id = me.string("/authenticatedUser/id");
        let mut items = AccountItems::default();
        for criterion in ["searchCriteria.creatorId", "searchCriteria.reviewerId"] {
            let found = self.http.get_all(
                "_apis/git/pullrequests",
                &[
                    API,
                    (criterion, id.as_str()),
                    ("searchCriteria.status", "active"),
                ],
                Paging::Value,
            )?;
            for v in &found {
                let repo = RepoRef {
                    kind: ProviderKind::AzureDevOps,
                    host: self.host.clone(),
                    owner: format!("{}/{}", self.org, v.string("/repository/project/name")),
                    name: v.string("/repository/name"),
                };
                let web = Self::web_base(&repo);
                let pr = Self::pull_of(&repo, v, &web);
                items.pulls.push((repo, pr));
            }
        }
        items.dedup();
        Ok(items)
    }

    fn repos(&self) -> Result<Vec<RemoteRepo>> {
        let items = self
            .http
            .get_all("_apis/git/repositories", &[API], Paging::Value)?;
        Ok(items.iter().map(repo_of).collect())
    }

    fn pull_requests(&self, repo: &RepoRef, state: ListState) -> Result<Vec<PullRequest>> {
        let status = match state {
            ListState::Open => "active",
            ListState::Closed => "completed",
            ListState::All => "all",
        };
        let items = self.http.get_all(
            &Self::repo_path(repo, "pullrequests"),
            &[API, ("searchCriteria.status", status), ("$top", "50")],
            Paging::Value,
        )?;
        let web = Self::web_base(repo);
        Ok(items.iter().map(|v| Self::pull_of(repo, v, &web)).collect())
    }

    fn pull_request(&self, repo: &RepoRef, number: u64) -> Result<PullRequestDetail> {
        let v = self.http.get(
            &Self::repo_path(repo, &format!("pullrequests/{number}")),
            &[API],
        )?;
        let comments = self
            .http
            .get_all(
                &Self::repo_path(repo, &format!("pullrequests/{number}/threads")),
                &[API],
                Paging::Value,
            )?
            .iter()
            .flat_map(|thread| thread.list("/comments"))
            .filter(|c| c.str_at("/commentType") == Some("text"))
            .map(|c| Comment {
                author: c.string("/author/displayName"),
                body: c.string("/content"),
                created: timestamp(c.str_at("/publishedDate")),
                author_avatar: c.opt_string("/author/imageUrl"),
            })
            .collect();
        let checks = self
            .http
            .get_all(
                &Self::repo_path(repo, &format!("pullrequests/{number}/statuses")),
                &[API],
                Paging::Value,
            )
            .map_or_default(|items| {
                items
                    .iter()
                    .map(|s| CheckRun {
                        name: s.string("/context/name"),
                        status: match s.str_at("/state") {
                            Some("succeeded") => CheckStatus::Success,
                            Some("failed" | "error") => CheckStatus::Failure,
                            Some("pending") => CheckStatus::Pending,
                            _ => CheckStatus::Neutral,
                        },
                        url: s.opt_string("/targetUrl"),
                    })
                    .collect()
            });
        Ok(PullRequestDetail {
            pr: Self::pull_of(repo, &v, &Self::web_base(repo)),
            comments,
            checks,
            head_sha: v.opt_string("/lastMergeSourceCommit/commitId"),
        })
    }

    fn create_pull_request(&self, repo: &RepoRef, new: &NewPullRequest) -> Result<PullRequest> {
        let v = self.http.send(
            "POST",
            &format!("{}?api-version=7.1", Self::repo_path(repo, "pullrequests")),
            &json!({
                "title": new.title,
                "description": new.body,
                "sourceRefName": format!("refs/heads/{}", new.source_branch),
                "targetRefName": format!("refs/heads/{}", new.target_branch),
                "isDraft": new.draft,
            }),
        )?;
        Ok(Self::pull_of(repo, &v, &Self::web_base(repo)))
    }

    fn merge_pull_request(&self, repo: &RepoRef, number: u64, method: MergeMethod) -> Result<()> {
        let detail = self.pull_request(repo, number)?;
        let commit = detail.head_sha.ok_or(HostError::NotFound)?;
        let strategy = match method {
            MergeMethod::Merge => "noFastForward",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "rebase",
        };
        self.http.send(
            "PATCH",
            &format!(
                "{}?api-version=7.1",
                Self::repo_path(repo, &format!("pullrequests/{number}"))
            ),
            &json!({
                "status": "completed",
                "lastMergeSourceCommit": { "commitId": commit },
                "completionOptions": { "mergeStrategy": strategy },
            }),
        )?;
        Ok(())
    }

    /// Cerrar es abandonar el PR (`abandoned`); reabrir, volver a `active`.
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
                "status".into(),
                if open { "active" } else { "abandoned" }.into(),
            );
        }
        let v = self.http.send(
            "PATCH",
            &format!(
                "{}?api-version=7.1",
                Self::repo_path(repo, &format!("pullrequests/{number}"))
            ),
            &Value::Object(body),
        )?;
        Ok(Self::pull_of(repo, &v, &Self::web_base(repo)))
    }

    fn issues(&self, _: &RepoRef, _: ListState) -> Result<Vec<Issue>> {
        Err(HostError::Unsupported)
    }

    fn create_issue(&self, _: &RepoRef, _: &NewIssue) -> Result<Issue> {
        Err(HostError::Unsupported)
    }

    fn comment(&self, repo: &RepoRef, thread: Thread, body: &str) -> Result<()> {
        let Thread::PullRequest(number) = thread else {
            return Err(HostError::Unsupported);
        };
        self.http.send(
            "POST",
            &format!(
                "{}?api-version=7.1",
                Self::repo_path(repo, &format!("pullrequests/{number}/threads"))
            ),
            &json!({ "comments": [{ "content": body, "commentType": 1 }], "status": 1 }),
        )?;
        Ok(())
    }

    fn create_repo(&self, _: &str, _: bool) -> Result<RemoteRepo> {
        Err(HostError::Unsupported)
    }

    fn fork(&self, _: &RepoRef) -> Result<RemoteRepo> {
        Err(HostError::Unsupported)
    }
}

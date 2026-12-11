//! Bitbucket Cloud (API 2.0).

use serde_json::{Value, json};

use crate::ReviewComment;
use crate::http::{Auth, Http, Json as _, Paging};
use crate::{
    Account, CheckRun, CheckStatus, Comment, Host, HostError, Issue, IssueState, ListState,
    MergeMethod, NewIssue, NewPullRequest, PrState, ProviderKind, PullRequest, PullRequestDetail,
    RemoteRepo, RepoRef, Result, Thread, User, timestamp,
};
use crate::{AccountItems, IssueUpdate, NewRepo, PullUpdate, Review, ReviewVerdict};
use crate::{BranchRules, CheckStep, glob_match};

/// Repos recorridos al buscar PRs con revisión pedida e issues asignadas:
/// Bitbucket no tiene una búsqueda global, así que se miran los repos de la
/// cuenta cambiados más recientemente. Lo de repos más antiguos no aparece.
const MAX_SCANNED_REPOS: &str = "20";

pub(crate) struct Bitbucket {
    http: Http,
    host: String,
    username: String,
}

fn clone_link(v: &Value, name: &str) -> Option<String> {
    v.list("/links/clone")
        .into_iter()
        .find(|l| l.str_at("/name") == Some(name))
        .and_then(|l| l.opt_string("/href"))
}

fn repo_of(v: &Value) -> RemoteRepo {
    RemoteRepo {
        full_name: v.string("/full_name"),
        clone_url: clone_link(v, "https").unwrap_or_default(),
        ssh_url: clone_link(v, "ssh"),
        web_url: v.string("/links/html/href"),
        private: v.bool_at("/is_private"),
        fork: v.get("parent").is_some_and(|p| !p.is_null()),
        description: v.opt_string("/description"),
        default_branch: v.opt_string("/mainbranch/name"),
        // Bitbucket no archiva repos.
        archived: false,
        parent_clone_url: v.get("parent").filter(|p| !p.is_null()).and_then(|p| {
            clone_link(p, "https").or_else(|| {
                p.opt_string("/links/html/href")
                    .map(|html| format!("{}.git", html.trim_end_matches('/')))
            })
        }),
    }
}

fn pull_of(v: &Value) -> PullRequest {
    let source = v.str_at("/source/repository/full_name");
    let target = v.str_at("/destination/repository/full_name");
    PullRequest {
        number: v.u64_at("/id").unwrap_or_default(),
        title: v.string("/title"),
        body: v.string("/description"),
        state: match v.str_at("/state") {
            Some("MERGED") => PrState::Merged,
            Some("DECLINED" | "SUPERSEDED") => PrState::Closed,
            _ => PrState::Open,
        },
        draft: v.bool_at("/draft"),
        author: v.string("/author/display_name"),
        source_branch: v.string("/source/branch/name"),
        target_branch: v.string("/destination/branch/name"),
        from_fork: source.is_some() && source != target,
        source_clone_url: None,
        web_url: v.string("/links/html/href"),
        updated: timestamp(v.str_at("/updated_on")),
        labels: Vec::new(),
        reviewers: v
            .list("/reviewers")
            .iter()
            .map(|r| r.string("/display_name"))
            .collect(),
        assignees: Vec::new(),
        author_avatar: v.opt_string("/author/links/avatar/href"),
    }
}

fn issue_of(v: &Value) -> Issue {
    Issue {
        key: None,
        number: v.u64_at("/id").unwrap_or_default(),
        title: v.string("/title"),
        body: v.string("/content/raw"),
        state: match v.str_at("/state") {
            Some("new" | "open" | "on hold") => IssueState::Open,
            _ => IssueState::Closed,
        },
        author: v.string("/reporter/display_name"),
        labels: v.opt_string("/kind").into_iter().collect(),
        web_url: v.string("/links/html/href"),
        updated: timestamp(v.str_at("/updated_on")),
        author_avatar: v.opt_string("/reporter/links/avatar/href"),
        // Bitbucket admite un solo asignado.
        assignees: v
            .get("assignee")
            .filter(|a| !a.is_null())
            .map(user_login)
            .into_iter()
            .collect(),
    }
}

fn status_of(state: Option<&str>) -> CheckStatus {
    match state {
        Some("SUCCESSFUL") => CheckStatus::Success,
        Some("FAILED") => CheckStatus::Failure,
        Some("INPROGRESS") => CheckStatus::Pending,
        _ => CheckStatus::Neutral,
    }
}

/// Número de ejecución de Pipelines en la dirección de un estado
/// (`…/pipelines/results/42` o `…/addon/pipelines/home#!/results/42`).
fn pipeline_number(url: &str) -> Option<String> {
    let (_, rest) = url.rsplit_once("/results/")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    (!digits.is_empty()).then_some(digits)
}

/// Estado de un paso de Pipelines.
fn step_status(v: &Value) -> CheckStatus {
    match (v.str_at("/state/name"), v.str_at("/state/result/name")) {
        (Some("COMPLETED"), Some("SUCCESSFUL")) => CheckStatus::Success,
        (Some("COMPLETED"), Some("FAILED" | "ERROR")) => CheckStatus::Failure,
        (Some("COMPLETED"), _) => CheckStatus::Neutral,
        _ => CheckStatus::Pending,
    }
}

/// Si `branch` es del tipo `kind` del modelo de ramas: la de desarrollo o
/// la de producción por nombre, y las demás (`feature`, `release`…) por
/// prefijo.
fn in_branch_type(model: &Value, kind: Option<&str>, branch: &str) -> bool {
    match kind {
        Some(kind @ ("development" | "production")) => {
            let name = model
                .str_at(&format!("/{kind}/branch/name"))
                .or_else(|| model.str_at(&format!("/{kind}/name")));
            name == Some(branch)
        }
        Some(kind) => model
            .list("/branch_types")
            .iter()
            .filter(|t| t.str_at("/kind") == Some(kind))
            .filter_map(|t| t.str_at("/prefix"))
            .any(|prefix| !prefix.is_empty() && branch.starts_with(prefix)),
        None => false,
    }
}

/// Login de un usuario de Bitbucket: el apodo (`nickname`) o, si falta, el
/// nombre visible.
fn user_login(v: &Value) -> String {
    v.opt_string("/nickname")
        .unwrap_or_else(|| v.string("/display_name"))
}

impl Bitbucket {
    pub(crate) fn new(account: &Account, token: &str) -> Self {
        let base = account
            .api_base
            .clone()
            .unwrap_or_else(|| "https://api.bitbucket.org/2.0".to_owned());
        // Contraseña de aplicación (`usuario:contraseña`) o token de acceso.
        let auth = match token.split_once(':') {
            Some((user, pass)) => Auth::Basic(user.to_owned(), pass.to_owned()),
            None => Auth::Bearer(token.to_owned()),
        };
        Self {
            http: Http::new(base, auth),
            host: account.host.clone(),
            username: account.username.clone(),
        }
    }

    fn repo_path(repo: &RepoRef, rest: &str) -> String {
        format!("repositories/{}/{}/{rest}", repo.owner, repo.name)
    }

    /// Usuarios que pueden participar en el repo: los miembros del
    /// workspace o, si la cuenta no puede verlos (404 o 403), los que tienen
    /// permiso explícito en el repo. Si tampoco, `Unsupported`.
    fn members(&self, repo: &RepoRef) -> Result<Vec<Value>> {
        let users = |path: &str| -> Result<Vec<Value>> {
            Ok(self
                .http
                .get_all(path, &[("pagelen", "50")], Paging::BodyNext)?
                .into_iter()
                .filter_map(|m| m.get("user").cloned())
                .collect())
        };
        match users(&format!("workspaces/{}/members", repo.owner)) {
            Err(HostError::NotFound | HostError::Status { code: 403, .. }) => {}
            other => return other,
        }
        users(&Self::repo_path(repo, "permissions-config/users"))
            .map_err(|_| HostError::Unsupported)
    }

    /// Valor de `assignee` para el primero de `logins`. Bitbucket admite un
    /// solo asignado y lo identifica por `uuid` o `account_id`, no por apodo:
    /// se busca entre los miembros y, si no aparece, no se asigna.
    fn assignee(&self, repo: &RepoRef, logins: &[String]) -> Option<Value> {
        let login = logins.first()?;
        let members = self.members(repo).ok()?;
        let user = members.iter().find(|u| {
            u.str_at("/nickname") == Some(login.as_str())
                || u.str_at("/display_name") == Some(login.as_str())
        })?;
        let ids: serde_json::Map<String, Value> = ["uuid", "account_id"]
            .into_iter()
            .filter_map(|key| Some((key.to_owned(), user.get(key)?.clone())))
            .collect();
        (!ids.is_empty()).then_some(Value::Object(ids))
    }
}

impl Host for Bitbucket {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Bitbucket
    }

    fn current_user(&self) -> Result<User> {
        let v = self.http.get("user", &[])?;
        Ok(User {
            login: v.string("/username"),
            name: v.opt_string("/display_name"),
            avatar_url: v.opt_string("/links/avatar/href"),
        })
    }

    /// Miembros del workspace del repo o, si no se pueden ver, los usuarios
    /// con permiso en el repo.
    fn collaborators(&self, repo: &RepoRef) -> Result<Vec<User>> {
        let mut users: Vec<User> = Vec::new();
        for v in self.members(repo)? {
            let login = user_login(&v);
            if login.is_empty() || users.iter().any(|u| u.login == login) {
                continue;
            }
            users.push(User {
                login,
                name: v.opt_string("/display_name"),
                avatar_url: v.opt_string("/links/avatar/href"),
            });
        }
        Ok(users)
    }

    /// Los PRs abiertos propios en todos los repos y, en los
    /// [`MAX_SCANNED_REPOS`] repos cambiados más recientemente, los PRs con
    /// revisión pedida y las issues asignadas. Un repo que falla se salta.
    fn my_items(&self) -> Result<AccountItems> {
        let mut items = AccountItems::default();
        let pulls = self.http.get_all(
            &format!("pullrequests/{}", self.username),
            &[("state", "OPEN")],
            Paging::BodyNext,
        )?;
        for v in &pulls {
            let Some((owner, name)) = v
                .str_at("/destination/repository/full_name")
                .and_then(|f| f.split_once('/'))
            else {
                continue;
            };
            let repo = RepoRef {
                kind: ProviderKind::Bitbucket,
                host: self.host.clone(),
                owner: owner.to_owned(),
                name: name.to_owned(),
            };
            items.pulls.push((repo, pull_of(v)));
        }
        let uuid = self.http.get("user", &[])?.string("/uuid");
        let repos = self.http.get(
            "repositories",
            &[
                ("role", "member"),
                ("sort", "-updated_on"),
                ("pagelen", MAX_SCANNED_REPOS),
            ],
        )?;
        let reviewing = format!(r#"reviewers.uuid="{uuid}" AND state="OPEN""#);
        let assigned = format!(r#"assignee.uuid="{uuid}" AND (state="new" OR state="open")"#);
        for v in repos.list("/values") {
            let Some((owner, name)) = v.str_at("/full_name").and_then(|f| f.split_once('/')) else {
                continue;
            };
            let repo = RepoRef {
                kind: ProviderKind::Bitbucket,
                host: self.host.clone(),
                owner: owner.to_owned(),
                name: name.to_owned(),
            };
            let query = |rest: &str, q: &str| {
                self.http
                    .get(
                        &Self::repo_path(&repo, rest),
                        &[("q", q), ("pagelen", "50")],
                    )
                    .map(|page| {
                        page.list("/values")
                            .into_iter()
                            .cloned()
                            .collect::<Vec<_>>()
                    })
            };
            if let Ok(pulls) = query("pullrequests", &reviewing) {
                for pr in &pulls {
                    items.pulls.push((repo.clone(), pull_of(pr)));
                }
            }
            if v.bool_at("/has_issues")
                && let Ok(issues) = query("issues", &assigned)
            {
                for issue in &issues {
                    items.issues.push((repo.clone(), issue_of(issue)));
                }
            }
        }
        items.dedup();
        Ok(items)
    }

    fn repos(&self) -> Result<Vec<RemoteRepo>> {
        let items = self.http.get_all(
            "repositories",
            &[
                ("role", "member"),
                ("pagelen", "50"),
                ("sort", "-updated_on"),
            ],
            Paging::BodyNext,
        )?;
        Ok(items.iter().map(repo_of).collect())
    }

    fn pull_requests(&self, repo: &RepoRef, state: ListState) -> Result<Vec<PullRequest>> {
        let states: &[(&str, &str)] = match state {
            ListState::Open => &[("state", "OPEN")],
            ListState::Closed => &[("state", "MERGED"), ("state", "DECLINED")],
            ListState::All => &[
                ("state", "OPEN"),
                ("state", "MERGED"),
                ("state", "DECLINED"),
            ],
        };
        let items = self.http.get_all(
            &Self::repo_path(repo, "pullrequests"),
            states,
            Paging::BodyNext,
        )?;
        Ok(items.iter().map(pull_of).collect())
    }

    fn pull_request(&self, repo: &RepoRef, number: u64) -> Result<PullRequestDetail> {
        let v = self.http.get(
            &Self::repo_path(repo, &format!("pullrequests/{number}")),
            &[],
        )?;
        let comments = self
            .http
            .get_all(
                &Self::repo_path(repo, &format!("pullrequests/{number}/comments")),
                &[],
                Paging::BodyNext,
            )?
            .iter()
            .filter(|c| !c.bool_at("/deleted"))
            .map(|c| Comment {
                author: c.string("/user/display_name"),
                body: c.string("/content/raw"),
                created: timestamp(c.str_at("/created_on")),
                author_avatar: c.opt_string("/user/links/avatar/href"),
            })
            .collect();
        let checks = self
            .http
            .get_all(
                &Self::repo_path(repo, &format!("pullrequests/{number}/statuses")),
                &[],
                Paging::BodyNext,
            )
            .map_or_default(|items| {
                items
                    .iter()
                    .map(|s| CheckRun {
                        name: s.opt_string("/name").unwrap_or_else(|| s.string("/key")),
                        status: status_of(s.str_at("/state")),
                        url: s.opt_string("/url"),
                        // Los de Pipelines llevan el número de ejecución.
                        id: s.str_at("/url").and_then(pipeline_number),
                    })
                    .collect()
            });
        Ok(PullRequestDetail {
            pr: pull_of(&v),
            comments,
            checks,
            head_sha: v.opt_string("/source/commit/hash"),
        })
    }

    fn create_pull_request(&self, repo: &RepoRef, new: &NewPullRequest) -> Result<PullRequest> {
        let mut body = json!({
            "title": new.title,
            "description": new.body,
            "source": { "branch": { "name": new.source_branch } },
            "destination": { "branch": { "name": new.target_branch } },
            "draft": new.draft,
        });
        // Desde un fork: la rama está en el repo del fork.
        if let Some(owner) = &new.source_owner {
            body["source"]["repository"] = json!({ "full_name": format!("{owner}/{}", repo.name) });
        }
        // Los revisores se identifican por `uuid` o `account_id`; los que
        // no aparecen entre los miembros se omiten. Bitbucket Cloud no tiene
        // etiquetas en los PRs.
        if !new.reviewers.is_empty() {
            let reviewers: Vec<Value> = new
                .reviewers
                .iter()
                .filter_map(|login| self.assignee(repo, std::slice::from_ref(login)))
                .collect();
            body["reviewers"] = Value::Array(reviewers);
        }
        let v = self
            .http
            .send("POST", &Self::repo_path(repo, "pullrequests"), &body)?;
        Ok(pull_of(&v))
    }

    /// Comentarios del PR anclados a líneas (`inline`).
    fn review_comments(&self, repo: &RepoRef, number: u64) -> Result<Vec<ReviewComment>> {
        Ok(self
            .http
            .get_all(
                &Self::repo_path(repo, &format!("pullrequests/{number}/comments")),
                &[("pagelen", "100")],
                Paging::BodyNext,
            )?
            .iter()
            .filter(|c| c.get("inline").is_some_and(|i| !i.is_null()))
            .filter(|c| !c.bool_at("/deleted"))
            .map(|c| ReviewComment {
                author: c
                    .opt_string("/user/nickname")
                    .unwrap_or_else(|| c.string("/user/display_name")),
                author_avatar: c.opt_string("/user/links/avatar/href"),
                body: c.string("/content/raw"),
                path: c.string("/inline/path"),
                line: c.u64_at("/inline/to"),
                start_line: c.u64_at("/inline/start_to"),
                created: timestamp(c.str_at("/created_on")),
            })
            .collect())
    }

    /// Pasos de una ejecución de Pipelines.
    fn check_steps(&self, repo: &RepoRef, check: &CheckRun) -> Result<Vec<CheckStep>> {
        let number = check.id.as_deref().ok_or(HostError::Unsupported)?;
        let pipeline = self
            .http
            .get(&Self::repo_path(repo, &format!("pipelines/{number}")), &[])?;
        let uuid = pipeline.string("/uuid");
        let web = format!(
            "https://{}/{}/{}/pipelines/results/{number}",
            self.host, repo.owner, repo.name
        );
        Ok(self
            .http
            .get_all(
                &Self::repo_path(
                    repo,
                    &format!("pipelines/{}/steps", crate::http::encode_segment(&uuid)),
                ),
                &[],
                Paging::BodyNext,
            )?
            .iter()
            .map(|step| CheckStep {
                name: step.string("/name"),
                status: step_status(step),
                url: Some(match step.str_at("/uuid") {
                    Some(id) => format!("{web}/steps/{id}"),
                    None => web.clone(),
                }),
            })
            .collect())
    }

    /// Restricciones de la rama: protegida si el push está limitado a
    /// algunas personas (`push`). Las del modelo de ramas se comparan con
    /// el modelo del repo.
    fn branch_rules(&self, repo: &RepoRef, branch: &str) -> Result<BranchRules> {
        let restrictions = self.http.get_all(
            &Self::repo_path(repo, "branch-restrictions"),
            &[("pagelen", "100")],
            Paging::BodyNext,
        )?;
        let pushes: Vec<&Value> = restrictions
            .iter()
            .filter(|r| r.str_at("/kind") == Some("push"))
            .collect();
        let mut model: Option<Value> = None;
        let mut protected = false;
        for rule in pushes {
            let applies = match rule.str_at("/branch_match_kind") {
                Some("branching_model") => {
                    if model.is_none() {
                        model = Some(
                            self.http
                                .get(&Self::repo_path(repo, "branching-model"), &[])
                                .unwrap_or(Value::Null),
                        );
                    }
                    model
                        .as_ref()
                        .is_some_and(|m| in_branch_type(m, rule.str_at("/branch_type"), branch))
                }
                _ => glob_match(rule.str_at("/pattern").unwrap_or_default(), branch),
            };
            protected |= applies;
        }
        Ok(BranchRules {
            protected,
            ..BranchRules::default()
        })
    }

    fn emails(&self) -> Result<Vec<String>> {
        Ok(self
            .http
            .get_all("user/emails", &[], Paging::BodyNext)?
            .iter()
            .filter(|e| e.bool_at("/is_confirmed"))
            .filter_map(|e| e.opt_string("/email"))
            .collect())
    }

    fn add_ssh_key(&self, title: &str, public_key: &str) -> Result<()> {
        let uuid = self.http.get("user", &[])?.string("/uuid");
        self.http.send(
            "POST",
            &format!("users/{}/ssh-keys", crate::http::encode_segment(&uuid)),
            &json!({ "key": public_key, "label": title }),
        )?;
        Ok(())
    }

    fn merge_pull_request(&self, repo: &RepoRef, number: u64, method: MergeMethod) -> Result<()> {
        let strategy = match method {
            MergeMethod::Merge => "merge_commit",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "fast_forward",
        };
        self.http.send(
            "POST",
            &Self::repo_path(repo, &format!("pullrequests/{number}/merge")),
            &json!({ "merge_strategy": strategy }),
        )?;
        Ok(())
    }

    fn issues(&self, repo: &RepoRef, state: ListState) -> Result<Vec<Issue>> {
        let query = match state {
            ListState::Open => r#"state="new" OR state="open""#,
            ListState::Closed => r#"state="resolved" OR state="closed""#,
            ListState::All => "",
        };
        let params: Vec<(&str, &str)> = if query.is_empty() {
            Vec::new()
        } else {
            vec![("q", query)]
        };
        // Sin gestor de issues activado, Bitbucket responde 404: el repo no
        // admite issues y la interfaz lo explica.
        match self
            .http
            .get_all(&Self::repo_path(repo, "issues"), &params, Paging::BodyNext)
        {
            Ok(items) => Ok(items.iter().map(issue_of).collect()),
            Err(HostError::NotFound) => Err(HostError::Unsupported),
            Err(err) => Err(err),
        }
    }

    fn create_issue(&self, repo: &RepoRef, new: &NewIssue) -> Result<Issue> {
        let mut body = json!({ "title": new.title, "content": { "raw": new.body } });
        if let Some(user) = self.assignee(repo, &new.assignees) {
            body["assignee"] = user;
        }
        let v = self
            .http
            .send("POST", &Self::repo_path(repo, "issues"), &body)?;
        Ok(issue_of(&v))
    }

    fn comment(&self, repo: &RepoRef, thread: Thread, body: &str) -> Result<()> {
        let path = match thread {
            Thread::PullRequest(n) => format!("pullrequests/{n}/comments"),
            Thread::Issue(n) => format!("issues/{n}/comments"),
        };
        self.http.send(
            "POST",
            &Self::repo_path(repo, &path),
            &json!({ "content": { "raw": body } }),
        )?;
        Ok(())
    }

    fn issue_comments(&self, repo: &RepoRef, number: u64) -> Result<Vec<Comment>> {
        Ok(self
            .http
            .get_all(
                &Self::repo_path(repo, &format!("issues/{number}/comments")),
                &[],
                Paging::BodyNext,
            )?
            .iter()
            .map(|c| Comment {
                author: c.string("/user/display_name"),
                body: c.string("/content/raw"),
                created: timestamp(c.str_at("/created_on")),
                author_avatar: c.opt_string("/user/links/avatar/href"),
            })
            .collect())
    }

    fn update_issue(&self, repo: &RepoRef, number: u64, update: &IssueUpdate) -> Result<Issue> {
        let mut body = serde_json::Map::new();
        if let Some(title) = &update.title {
            body.insert("title".into(), title.clone().into());
        }
        if let Some(text) = &update.body {
            body.insert("content".into(), serde_json::json!({ "raw": text }));
        }
        if let Some(open) = update.open {
            body.insert(
                "state".into(),
                if open { "open" } else { "resolved" }.into(),
            );
        }
        match update.assignees.as_deref() {
            Some([]) => {
                body.insert("assignee".into(), Value::Null);
            }
            Some(logins) => {
                if let Some(user) = self.assignee(repo, logins) {
                    body.insert("assignee".into(), user);
                }
            }
            None => {}
        }
        let v = self.http.send(
            "PUT",
            &Self::repo_path(repo, &format!("issues/{number}")),
            &serde_json::Value::Object(body),
        )?;
        Ok(issue_of(&v))
    }

    /// Cerrar es rechazar (`decline`); Bitbucket no deja reabrir un PR
    /// rechazado, así que reabrir es `Unsupported`.
    fn update_pull_request(
        &self,
        repo: &RepoRef,
        number: u64,
        update: &PullUpdate,
    ) -> Result<PullRequest> {
        if update.open == Some(true) {
            return Err(HostError::Unsupported);
        }
        let path = Self::repo_path(repo, &format!("pullrequests/{number}"));
        let mut body = serde_json::Map::new();
        if let Some(title) = &update.title {
            body.insert("title".into(), title.clone().into());
        }
        if let Some(text) = &update.body {
            body.insert("description".into(), text.clone().into());
        }
        if let Some(branch) = &update.target_branch {
            body.insert(
                "destination".into(),
                json!({ "branch": { "name": branch } }),
            );
        }
        if let Some(draft) = update.draft {
            body.insert("draft".into(), draft.into());
        }
        if let Some(names) = &update.reviewers {
            let mut reviewers = Vec::new();
            for name in names {
                let user = self
                    .assignee(repo, std::slice::from_ref(name))
                    .ok_or_else(|| HostError::UnknownUser(name.clone()))?;
                reviewers.push(user);
            }
            body.insert("reviewers".into(), Value::Array(reviewers));
        }
        // Cambiar algo exige el título: si no cambia, va el que tenga ahora.
        if !body.is_empty() && !body.contains_key("title") {
            let current = self.http.get(&path, &[])?;
            body.insert("title".into(), current.string("/title").into());
        }
        let mut v = if body.is_empty() {
            None
        } else {
            Some(self.http.send("PUT", &path, &Value::Object(body))?)
        };
        if update.open == Some(false) {
            v = Some(
                self.http
                    .send("POST", &format!("{path}/decline"), &Value::Null)?,
            );
        }
        let v = match v {
            Some(v) => v,
            None => self.http.get(&path, &[])?,
        };
        Ok(pull_of(&v))
    }

    /// Bitbucket guarda el estado de cada participante, no un historial.
    fn reviews(&self, repo: &RepoRef, number: u64) -> Result<Vec<Review>> {
        let v = self.http.get(
            &Self::repo_path(repo, &format!("pullrequests/{number}")),
            &[],
        )?;
        Ok(v.list("/participants")
            .into_iter()
            .filter_map(|p| {
                let verdict = match p.str_at("/state")? {
                    "approved" => ReviewVerdict::Approve,
                    "changes_requested" => ReviewVerdict::RequestChanges,
                    _ => return None,
                };
                Some(Review {
                    author: p.string("/user/display_name"),
                    verdict,
                    body: String::new(),
                    submitted: timestamp(p.str_at("/participated_on")),
                    author_avatar: p.opt_string("/user/links/avatar/href"),
                })
            })
            .collect())
    }

    fn submit_review(
        &self,
        repo: &RepoRef,
        number: u64,
        verdict: ReviewVerdict,
        body: &str,
    ) -> Result<()> {
        let action = match verdict {
            ReviewVerdict::Approve => "approve",
            ReviewVerdict::RequestChanges => "request-changes",
            ReviewVerdict::Comment => {
                return self.comment(repo, Thread::PullRequest(number), body);
            }
        };
        self.http.send(
            "POST",
            &Self::repo_path(repo, &format!("pullrequests/{number}/{action}")),
            &Value::Null,
        )?;
        if !body.trim().is_empty() {
            self.comment(repo, Thread::PullRequest(number), body)?;
        }
        Ok(())
    }

    /// El repo va al workspace `owner` o al del usuario.
    fn create_repo(&self, new: &NewRepo) -> Result<RemoteRepo> {
        let workspace = new.owner.as_deref().unwrap_or(&self.username);
        let mut body = json!({ "scm": "git", "is_private": new.private });
        if let Some(description) = &new.description {
            body["description"] = description.clone().into();
        }
        let v = self.http.send(
            "POST",
            &format!("repositories/{workspace}/{}", new.name),
            &body,
        )?;
        Ok(repo_of(&v))
    }

    /// Workspaces de la cuenta, sin el personal.
    fn owners(&self) -> Result<Vec<String>> {
        Ok(self
            .http
            .get_all(
                "user/permissions/workspaces",
                &[("pagelen", "50")],
                Paging::BodyNext,
            )?
            .iter()
            .filter_map(|p| p.opt_string("/workspace/slug"))
            .filter(|slug| *slug != self.username)
            .collect())
    }

    fn forks(&self, repo: &RepoRef) -> Result<Vec<RemoteRepo>> {
        let v = self.http.get(
            &Self::repo_path(repo, "forks"),
            &[("pagelen", "100"), ("sort", "-updated_on")],
        )?;
        Ok(v.list("/values").into_iter().map(repo_of).collect())
    }

    fn fork(&self, repo: &RepoRef) -> Result<RemoteRepo> {
        let v = self
            .http
            .send("POST", &Self::repo_path(repo, "forks"), &json!({}))?;
        Ok(repo_of(&v))
    }
}

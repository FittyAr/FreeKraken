//! Bitbucket Data Center (y Server): API REST 1.0, distinta de la de
//! Bitbucket Cloud. Los repos viven en proyectos (`CLAVE/slug`, o
//! `~usuario/slug` los personales) y no hay gestor de issues propio.
//!
//! Se usan varias API del servidor, todas bajo `/rest`: `api/1.0` (repos,
//! PRs, usuarios), `build-status/1.0` (comprobaciones de un commit),
//! `branch-permissions/2.0` (restricciones de ramas) y `ssh/1.0` (claves).

use serde_json::{Value, json};

use crate::http::{Auth, Http, Json as _, Paging, encode_segment};
use crate::{
    Account, AccountItems, BranchRules, CheckRun, CheckStatus, Comment, Host, HostError, Issue,
    ListState, MergeMethod, NewIssue, NewPullRequest, NewRepo, PrState, ProviderKind, PullRequest,
    PullRequestDetail, PullUpdate, RemoteRepo, RepoRef, Result, Review, ReviewComment,
    ReviewVerdict, ServerInfo, Thread, User, glob_match,
};

/// Restricciones de rama que impiden el push directo de cualquiera.
const BLOCKING_RESTRICTIONS: [&str; 3] = ["read-only", "fast-forward-only", "pull-request-only"];

pub(crate) struct BitbucketServer {
    http: Http,
    host: String,
    username: String,
}

/// Milisegundos de la API en segundos Unix.
fn seconds(v: &Value, path: &str) -> i64 {
    v.pointer(path)
        .and_then(Value::as_i64)
        .map_or(0, |ms| ms / 1000)
}

/// Enlace de clonado `name` (`http` o `ssh`) de un repo.
fn clone_link(v: &Value, name: &str) -> Option<String> {
    v.list("/links/clone")
        .into_iter()
        .find(|l| l.str_at("/name") == Some(name))
        .and_then(|l| l.opt_string("/href"))
}

/// Primera dirección web (`links.self`).
fn self_link(v: &Value) -> String {
    v.list("/links/self")
        .first()
        .map(|l| l.string("/href"))
        .unwrap_or_default()
}

/// Dueño de un repo de la API: la clave del proyecto (`~usuario` en los
/// personales).
fn owner_of(repo: &Value) -> String {
    repo.string("/project/key")
}

pub(crate) fn repo_of(v: &Value) -> RemoteRepo {
    let origin = v.get("origin").filter(|o| !o.is_null());
    RemoteRepo {
        full_name: format!("{}/{}", owner_of(v), v.string("/slug")),
        clone_url: clone_link(v, "http").unwrap_or_default(),
        ssh_url: clone_link(v, "ssh"),
        web_url: self_link(v),
        private: !v.bool_at("/public"),
        fork: origin.is_some(),
        description: v.opt_string("/description"),
        // La rama principal se pide aparte (`default-branch`).
        default_branch: None,
        archived: v.bool_at("/archived"),
        parent_clone_url: origin.and_then(|o| clone_link(o, "http")),
    }
}

/// Login de un usuario de la API (`name`; `slug` si falta).
fn login(user: &Value) -> String {
    user.opt_string("/name")
        .unwrap_or_else(|| user.string("/slug"))
}

fn pull_of(v: &Value) -> PullRequest {
    let repo_id = |side: &str| {
        let repo = v.pointer(&format!("/{side}/repository"));
        repo.map(|r| (owner_of(r), r.string("/slug")))
    };
    let from_fork = repo_id("fromRef") != repo_id("toRef");
    PullRequest {
        number: v.u64_at("/id").unwrap_or_default(),
        title: v.string("/title"),
        body: v.string("/description"),
        state: match v.str_at("/state") {
            Some("MERGED") => PrState::Merged,
            Some("DECLINED") => PrState::Closed,
            _ => PrState::Open,
        },
        draft: v.bool_at("/draft"),
        author: v.pointer("/author/user").map(login).unwrap_or_default(),
        source_branch: v.string("/fromRef/displayId"),
        target_branch: v.string("/toRef/displayId"),
        from_fork,
        source_clone_url: if from_fork {
            v.pointer("/fromRef/repository")
                .and_then(|r| clone_link(r, "http"))
        } else {
            None
        },
        web_url: self_link(v),
        updated: seconds(v, "/updatedDate"),
        // Bitbucket Data Center no tiene etiquetas en los PRs.
        labels: Vec::new(),
        reviewers: v
            .list("/reviewers")
            .iter()
            .filter_map(|r| r.get("user").map(login))
            .collect(),
        // Los avatares de la API son relativos al servidor y piden sesión.
        author_avatar: None,
    }
}

fn check_status(state: Option<&str>) -> CheckStatus {
    match state {
        Some("SUCCESSFUL") => CheckStatus::Success,
        Some("FAILED") => CheckStatus::Failure,
        Some("INPROGRESS") => CheckStatus::Pending,
        _ => CheckStatus::Neutral,
    }
}

/// Si una restricción (`matcher`) se aplica a `branch`. Las del modelo de
/// ramas (`MODEL_BRANCH`, `MODEL_CATEGORY`) necesitan el modelo del repo y
/// no se cuentan.
fn matcher_applies(matcher: &Value, branch: &str) -> bool {
    let full = format!("refs/heads/{branch}");
    let id = matcher.string("/id");
    match matcher.str_at("/type/id") {
        Some("BRANCH") => id == full || matcher.str_at("/displayId") == Some(branch),
        Some("PATTERN") => {
            // Un patrón sin `refs/` vale para el nombre corto o el final de
            // la ref.
            glob_match(&id, &full)
                || glob_match(&id, branch)
                || (!id.starts_with("refs/") && glob_match(&format!("*/{id}"), &full))
        }
        Some("ANY_REF") => true,
        _ => false,
    }
}

impl BitbucketServer {
    pub(crate) fn new(account: &Account, token: &str) -> Self {
        let root = account
            .api_base
            .clone()
            .unwrap_or_else(|| format!("https://{}", account.host));
        // Se acepta también la URL de la API (`…/rest/api/1.0`).
        let root = root.trim_end_matches('/');
        let root = root
            .strip_suffix("/rest/api/1.0")
            .or_else(|| root.strip_suffix("/rest/api/latest"))
            .or_else(|| root.strip_suffix("/rest"))
            .unwrap_or(root);
        // Token HTTP de acceso (Bearer) o `usuario:contraseña`.
        let auth = match token.split_once(':') {
            Some((user, pass)) => Auth::Basic(user.to_owned(), pass.to_owned()),
            None => Auth::Bearer(token.to_owned()),
        };
        Self {
            http: Http::new(format!("{root}/rest"), auth),
            host: account.host.clone(),
            username: account.username.clone(),
        }
    }

    fn repo_path(repo: &RepoRef, rest: &str) -> String {
        format!(
            "api/1.0/projects/{}/repos/{}/{rest}",
            encode_segment(&repo.owner),
            encode_segment(&repo.name)
        )
    }

    fn pull_path(repo: &RepoRef, number: u64, rest: &str) -> String {
        let path = Self::repo_path(repo, &format!("pull-requests/{number}"));
        if rest.is_empty() {
            path
        } else {
            format!("{path}/{rest}")
        }
    }

    /// Login de la cuenta: el de la cuenta guardada o, al validarla, el de
    /// la cabecera `X-AUSERNAME` que el servidor añade a cada respuesta
    /// autenticada.
    fn me(&self) -> Result<String> {
        if !self.username.is_empty() {
            return Ok(self.username.clone());
        }
        let (_, user) =
            self.http
                .get_with_header("api/1.0/application-properties", &[], "x-ausername")?;
        user.filter(|u| !u.is_empty())
            .ok_or(HostError::Unauthorized)
    }

    /// Versión actual del PR: la API la exige al cambiarlo, para no pisar
    /// cambios ajenos.
    fn version(&self, repo: &RepoRef, number: u64) -> Result<(Value, u64)> {
        let v = self.http.get(&Self::pull_path(repo, number, ""), &[])?;
        let version = v.u64_at("/version").unwrap_or_default();
        Ok((v, version))
    }

    /// Repo de la API para un `fromRef` o `toRef`.
    fn ref_body(owner: &str, slug: &str, branch: &str) -> Value {
        json!({
            "id": format!("refs/heads/{branch}"),
            "repository": { "slug": slug, "project": { "key": owner } },
        })
    }

    /// Actividad del PR (comentarios generales y en líneas).
    fn activities(&self, repo: &RepoRef, number: u64) -> Result<Vec<Value>> {
        self.http.get_all(
            &Self::pull_path(repo, number, "activities"),
            &[("limit", "100")],
            Paging::Start,
        )
    }

    fn repo_ref(&self, repo: &Value) -> RepoRef {
        RepoRef {
            kind: ProviderKind::BitbucketServer,
            host: self.host.clone(),
            owner: owner_of(repo),
            name: repo.string("/slug"),
        }
    }
}

impl Host for BitbucketServer {
    fn kind(&self) -> ProviderKind {
        ProviderKind::BitbucketServer
    }

    fn current_user(&self) -> Result<User> {
        let name = self.me()?;
        let v = self
            .http
            .get(&format!("api/1.0/users/{}", encode_segment(&name)), &[])?;
        Ok(User {
            login: v.opt_string("/name").unwrap_or(name),
            name: v.opt_string("/displayName"),
            avatar_url: None,
        })
    }

    fn server_info(&self) -> Result<ServerInfo> {
        let v = self.http.get("api/1.0/application-properties", &[])?;
        Ok(ServerInfo {
            version: v.opt_string("/version"),
            features: vec!["dataCenter".to_owned()],
        })
    }

    fn repos(&self) -> Result<Vec<RemoteRepo>> {
        let items = self.http.get_all(
            "api/1.0/repos",
            &[("permission", "REPO_READ"), ("limit", "100")],
            Paging::Start,
        )?;
        Ok(items.iter().map(repo_of).collect())
    }

    fn pull_requests(&self, repo: &RepoRef, state: ListState) -> Result<Vec<PullRequest>> {
        let param = match state {
            ListState::Open => "OPEN",
            ListState::Closed | ListState::All => "ALL",
        };
        let items = self.http.get_all(
            &Self::repo_path(repo, "pull-requests"),
            &[("state", param), ("limit", "50")],
            Paging::Start,
        )?;
        // Cerrados son los fusionados y los rechazados.
        Ok(items
            .iter()
            .map(pull_of)
            .filter(|pr| state != ListState::Closed || pr.state != PrState::Open)
            .collect())
    }

    fn pull_request(&self, repo: &RepoRef, number: u64) -> Result<PullRequestDetail> {
        let v = self.http.get(&Self::pull_path(repo, number, ""), &[])?;
        let mut comments: Vec<Comment> = self
            .activities(repo, number)?
            .iter()
            .filter(|a| a.str_at("/action") == Some("COMMENTED"))
            .filter(|a| a.get("commentAnchor").is_none_or(Value::is_null))
            .filter_map(|a| a.get("comment"))
            .map(|c| Comment {
                author: c.pointer("/author").map(login).unwrap_or_default(),
                body: c.string("/text"),
                created: seconds(c, "/createdDate"),
                author_avatar: None,
            })
            .collect();
        // La actividad llega de la más nueva a la más vieja.
        comments.sort_by_key(|c| c.created);
        let head_sha = v.opt_string("/fromRef/latestCommit");
        let checks = match &head_sha {
            Some(sha) => self
                .http
                .get_all(
                    &format!("build-status/1.0/commits/{}", encode_segment(sha)),
                    &[],
                    Paging::Start,
                )
                .map_or_default(|items| {
                    items
                        .iter()
                        .map(|s| CheckRun {
                            name: s.opt_string("/name").unwrap_or_else(|| s.string("/key")),
                            status: check_status(s.str_at("/state")),
                            url: s.opt_string("/url"),
                            id: None,
                        })
                        .collect()
                }),
            None => Vec::new(),
        };
        Ok(PullRequestDetail {
            pr: pull_of(&v),
            comments,
            checks,
            head_sha,
        })
    }

    fn create_pull_request(&self, repo: &RepoRef, new: &NewPullRequest) -> Result<PullRequest> {
        // Desde un fork, la rama está en el repo del fork (el personal del
        // dueño, con el mismo nombre).
        let source_owner = new.source_owner.as_deref().unwrap_or(&repo.owner);
        let mut body = json!({
            "title": new.title,
            "description": new.body,
            "fromRef": Self::ref_body(source_owner, &repo.name, &new.source_branch),
            "toRef": Self::ref_body(&repo.owner, &repo.name, &new.target_branch),
            "reviewers": new
                .reviewers
                .iter()
                .map(|name| json!({ "user": { "name": name } }))
                .collect::<Vec<_>>(),
        });
        // Los servidores anteriores a los borradores rechazan el campo.
        if new.draft {
            body["draft"] = true.into();
        }
        let v = self
            .http
            .send("POST", &Self::repo_path(repo, "pull-requests"), &body)?;
        Ok(pull_of(&v))
    }

    fn merge_pull_request(&self, repo: &RepoRef, number: u64, method: MergeMethod) -> Result<()> {
        let (_, version) = self.version(repo, number)?;
        let strategy = match method {
            MergeMethod::Merge => "no-ff",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "rebase-ff-only",
        };
        self.http.send(
            "POST",
            &format!(
                "{}?version={version}",
                Self::pull_path(repo, number, "merge")
            ),
            &json!({ "strategyId": strategy }),
        )?;
        Ok(())
    }

    /// Cambia título y descripción (conservando los revisores, que la API
    /// quita si no se mandan), rechaza (`decline`) o reabre.
    fn update_pull_request(
        &self,
        repo: &RepoRef,
        number: u64,
        update: &PullUpdate,
    ) -> Result<PullRequest> {
        let (mut current, mut version) = self.version(repo, number)?;
        if update.title.is_some() || update.body.is_some() {
            let reviewers: Vec<Value> = current
                .list("/reviewers")
                .iter()
                .filter_map(|r| {
                    r.get("user")
                        .map(|u| json!({ "user": { "name": login(u) } }))
                })
                .collect();
            let body = json!({
                "version": version,
                "title": update.title.clone().unwrap_or_else(|| current.string("/title")),
                "description": update
                    .body
                    .clone()
                    .unwrap_or_else(|| current.string("/description")),
                "reviewers": reviewers,
            });
            current = self
                .http
                .send("PUT", &Self::pull_path(repo, number, ""), &body)?;
            version = current.u64_at("/version").unwrap_or(version + 1);
        }
        if let Some(open) = update.open {
            let action = if open { "reopen" } else { "decline" };
            current = self.http.send(
                "POST",
                &format!(
                    "{}?version={version}",
                    Self::pull_path(repo, number, action)
                ),
                &Value::Null,
            )?;
        }
        Ok(pull_of(&current))
    }

    /// Bitbucket guarda el estado de cada revisor, no un historial.
    fn reviews(&self, repo: &RepoRef, number: u64) -> Result<Vec<Review>> {
        let v = self.http.get(&Self::pull_path(repo, number, ""), &[])?;
        Ok(v.list("/reviewers")
            .into_iter()
            .chain(v.list("/participants"))
            .filter_map(|p| {
                let verdict = match p.str_at("/status")? {
                    "APPROVED" => ReviewVerdict::Approve,
                    "NEEDS_WORK" => ReviewVerdict::RequestChanges,
                    _ => return None,
                };
                Some(Review {
                    author: p.get("user").map(login).unwrap_or_default(),
                    verdict,
                    body: String::new(),
                    submitted: 0,
                    author_avatar: None,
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
        let status = match verdict {
            ReviewVerdict::Approve => "APPROVED",
            ReviewVerdict::RequestChanges => "NEEDS_WORK",
            ReviewVerdict::Comment => {
                return self.comment(repo, Thread::PullRequest(number), body);
            }
        };
        let me = self.me()?;
        self.http.send(
            "PUT",
            &Self::pull_path(
                repo,
                number,
                &format!("participants/{}", encode_segment(&me)),
            ),
            &json!({ "user": { "name": me }, "status": status }),
        )?;
        if !body.trim().is_empty() {
            self.comment(repo, Thread::PullRequest(number), body)?;
        }
        Ok(())
    }

    fn comment(&self, repo: &RepoRef, thread: Thread, body: &str) -> Result<()> {
        let Thread::PullRequest(number) = thread else {
            return Err(HostError::Unsupported);
        };
        self.http.send(
            "POST",
            &Self::pull_path(repo, number, "comments"),
            &json!({ "text": body }),
        )?;
        Ok(())
    }

    /// Comentarios anclados a líneas de un archivo (en la versión nueva).
    fn review_comments(&self, repo: &RepoRef, number: u64) -> Result<Vec<ReviewComment>> {
        Ok(self
            .activities(repo, number)?
            .iter()
            .filter(|a| a.str_at("/action") == Some("COMMENTED"))
            .filter_map(|a| {
                let anchor = a.get("commentAnchor").filter(|x| !x.is_null())?;
                let comment = a.get("comment")?;
                let line = (anchor.str_at("/fileType") != Some("FROM"))
                    .then(|| anchor.u64_at("/line"))
                    .flatten();
                Some(ReviewComment {
                    author: comment.pointer("/author").map(login).unwrap_or_default(),
                    author_avatar: None,
                    body: comment.string("/text"),
                    path: anchor.string("/path"),
                    line,
                    start_line: None,
                    created: seconds(comment, "/createdDate"),
                })
            })
            .collect())
    }

    /// Bitbucket Data Center no tiene issues: se enlaza con Jira.
    fn issues(&self, _: &RepoRef, _: ListState) -> Result<Vec<Issue>> {
        Err(HostError::Unsupported)
    }

    fn create_issue(&self, _: &RepoRef, _: &NewIssue) -> Result<Issue> {
        Err(HostError::Unsupported)
    }

    /// Usuarios con permiso de lectura en el repo.
    fn collaborators(&self, repo: &RepoRef) -> Result<Vec<User>> {
        let items = self.http.get_all(
            "api/1.0/users",
            &[
                ("permission.1", "REPO_READ"),
                ("permission.1.projectKey", &repo.owner),
                ("permission.1.repositorySlug", &repo.name),
                ("limit", "100"),
            ],
            Paging::Start,
        )?;
        Ok(items
            .iter()
            .map(|u| User {
                login: login(u),
                name: u.opt_string("/displayName"),
                avatar_url: None,
            })
            .collect())
    }

    /// PRs abiertos de la cuenta en todo el servidor: propios y con revisión
    /// pedida (el panel de la cuenta).
    fn my_items(&self) -> Result<AccountItems> {
        let mut items = AccountItems::default();
        for role in ["AUTHOR", "REVIEWER"] {
            let pulls = self.http.get_all(
                "api/1.0/dashboard/pull-requests",
                &[("state", "OPEN"), ("role", role), ("limit", "50")],
                Paging::Start,
            )?;
            for v in &pulls {
                let Some(repo) = v.pointer("/toRef/repository") else {
                    continue;
                };
                items.pulls.push((self.repo_ref(repo), pull_of(v)));
            }
        }
        items.dedup();
        Ok(items)
    }

    /// Restricciones de la rama: protegida si alguna impide el push directo
    /// (solo lectura, solo avance rápido o solo por PR).
    fn branch_rules(&self, repo: &RepoRef, branch: &str) -> Result<BranchRules> {
        let path = format!(
            "branch-permissions/2.0/projects/{}/repos/{}/restrictions",
            encode_segment(&repo.owner),
            encode_segment(&repo.name)
        );
        let restrictions = self
            .http
            .get_all(&path, &[("limit", "100")], Paging::Start)?;
        let protected = restrictions.iter().any(|r| {
            r.str_at("/type")
                .is_some_and(|t| BLOCKING_RESTRICTIONS.contains(&t))
                && r.get("matcher").is_some_and(|m| matcher_applies(m, branch))
        });
        Ok(BranchRules {
            protected,
            ..BranchRules::default()
        })
    }

    fn emails(&self) -> Result<Vec<String>> {
        let me = self.me()?;
        let v = self
            .http
            .get(&format!("api/1.0/users/{}", encode_segment(&me)), &[])?;
        Ok(v.opt_string("/emailAddress").into_iter().collect())
    }

    fn add_ssh_key(&self, title: &str, public_key: &str) -> Result<()> {
        self.http.send(
            "POST",
            "ssh/1.0/keys",
            &json!({ "text": public_key, "label": title }),
        )?;
        Ok(())
    }

    /// El repo va al proyecto `owner` o al personal (`~usuario`).
    fn create_repo(&self, new: &NewRepo) -> Result<RemoteRepo> {
        let owner = match &new.owner {
            Some(owner) => owner.clone(),
            None => format!("~{}", self.me()?),
        };
        let mut body = json!({ "name": new.name, "scmId": "git", "public": !new.private });
        if let Some(description) = &new.description {
            body["description"] = description.clone().into();
        }
        let v = self.http.send(
            "POST",
            &format!("api/1.0/projects/{}/repos", encode_segment(&owner)),
            &body,
        )?;
        Ok(repo_of(&v))
    }

    /// Proyectos donde la cuenta puede crear repos.
    fn owners(&self) -> Result<Vec<String>> {
        Ok(self
            .http
            .get_all(
                "api/1.0/projects",
                &[("permission", "PROJECT_ADMIN"), ("limit", "100")],
                Paging::Start,
            )?
            .iter()
            .filter_map(|p| p.opt_string("/key"))
            .collect())
    }

    /// El fork va al proyecto personal de la cuenta.
    fn fork(&self, repo: &RepoRef) -> Result<RemoteRepo> {
        let v = self.http.send(
            "POST",
            &format!(
                "api/1.0/projects/{}/repos/{}",
                encode_segment(&repo.owner),
                encode_segment(&repo.name)
            ),
            &json!({}),
        )?;
        Ok(repo_of(&v))
    }
}

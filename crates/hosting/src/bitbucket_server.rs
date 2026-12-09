//! Bitbucket Data Center (y Server): API REST 1.0, distinta de la de
//! Bitbucket Cloud. Los repos viven en proyectos (`CLAVE/slug`, o
//! `~usuario/slug` los personales) y no hay gestor de issues propio.
//!
//! Se usan varias API del servidor, todas bajo `/rest`: `api/1.0` (repos,
//! PRs, usuarios), `build-status/1.0` (comprobaciones de un commit),
//! `branch-permissions/2.0` (restricciones de ramas), `branch-utils/1.0`
//! (modelo de ramas) y `ssh/1.0` (claves).
//!
//! El servidor puede vivir bajo una ruta de contexto (`https://host/bitbucket`):
//! la raíz se toma de la URL de la API de la cuenta.
//!
//! Las comprobaciones no tienen pasos: ni `build-status` ni la API de builds
//! de cada commit (`…/commits/{id}/builds`) los publican, solo el estado, el
//! enlace, la duración y el recuento de tests de cada build.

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

/// Tamaño de los avatares que se piden a la API (`avatarSize`).
const AVATAR_SIZE: &str = "64";
/// Repos de la lista a los que se pide la rama principal (va en otra
/// llamada por repo), y cuántas a la vez.
const DEFAULT_BRANCH_LIMIT: usize = 100;
const DEFAULT_BRANCH_THREADS: usize = 4;

pub(crate) struct BitbucketServer {
    http: Http,
    host: String,
    username: String,
    /// Raíz del servidor, con la ruta de contexto si la hay y sin `/` final
    /// (`https://host/bitbucket`).
    root: String,
}

/// Raíz del servidor a partir de la URL de la cuenta, que puede ser la de
/// la web o la de la API (`…/rest/api/1.0`).
pub(crate) fn server_root(account: &Account) -> String {
    let root = account
        .api_base
        .clone()
        .filter(|b| !b.trim().is_empty())
        .unwrap_or_else(|| format!("https://{}", account.host));
    let root = root.trim_end_matches('/');
    root.strip_suffix("/rest/api/1.0")
        .or_else(|| root.strip_suffix("/rest/api/latest"))
        .or_else(|| root.strip_suffix("/rest"))
        .unwrap_or(root)
        .trim_end_matches('/')
        .to_owned()
}

/// Token HTTP de acceso (Bearer) o `usuario:contraseña` (Basic).
fn auth_of(token: &str) -> Auth {
    match token.split_once(':') {
        Some((user, pass)) => Auth::Basic(user.to_owned(), pass.to_owned()),
        None => Auth::Bearer(token.to_owned()),
    }
}

/// Origen (`https://host:puerto`) y ruta de contexto (`/bitbucket`, o vacía)
/// de la raíz del servidor.
fn split_root(root: &str) -> (&str, &str) {
    let after_scheme = root.find("://").map_or(0, |at| at + 3);
    match root[after_scheme..].find('/') {
        Some(at) => root.split_at(after_scheme + at),
        None => (root, ""),
    }
}

/// Dirección absoluta de un avatar de la API. Los del propio servidor
/// llegan relativos (`/users/ana/avatar.png?s=64`, con o sin la ruta de
/// contexto delante); los de Gravatar, absolutos.
pub(crate) fn absolute_avatar(root: &str, url: &str) -> Option<String> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    if url.starts_with("https://") || url.starts_with("http://") {
        return Some(url.to_owned());
    }
    if let Some(rest) = url.strip_prefix("//") {
        return Some(format!("https://{rest}"));
    }
    let (origin, context) = split_root(root);
    let Some(path) = url.strip_prefix('/') else {
        return Some(format!("{root}/{url}"));
    };
    let path = format!("/{path}");
    let with_context =
        !context.is_empty() && (path == context || path.starts_with(&format!("{context}/")));
    Some(if with_context {
        format!("{origin}{path}")
    } else {
        format!("{origin}{context}{path}")
    })
}

/// Prefijo de las direcciones de los avatares del servidor de `account` y
/// la cabecera `Authorization` con que pedirlos: la API los sirve solo con
/// sesión. Fuera de ese prefijo (Gravatar) no se manda el token.
pub fn avatar_auth(account: &Account, token: &str) -> Option<(String, String)> {
    if account.kind != ProviderKind::BitbucketServer || token.is_empty() {
        return None;
    }
    let header = match auth_of(token) {
        Auth::Bearer(token) => format!("Bearer {token}"),
        Auth::Basic(user, pass) => {
            use base64::Engine as _;
            let raw = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
            format!("Basic {raw}")
        }
        _ => return None,
    };
    Some((format!("{}/", server_root(account)), header))
}

/// Ramas del modelo de ramas del repo: desarrollo, producción y los
/// prefijos de cada tipo (`FEATURE` → `feature/`).
#[derive(Debug, Default)]
struct BranchModel {
    development: Option<String>,
    production: Option<String>,
    prefixes: Vec<(String, String)>,
}

impl BranchModel {
    fn from_json(v: &Value) -> Self {
        Self {
            development: v.opt_string("/development/displayId"),
            production: v.opt_string("/production/displayId"),
            prefixes: v
                .list("/types")
                .iter()
                .filter_map(|t| Some((t.opt_string("/id")?, t.opt_string("/prefix")?)))
                .filter(|(_, prefix)| !prefix.is_empty())
                .collect(),
        }
    }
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
        .map_or_default(|l| l.string("/href"))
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

/// Avatar de un usuario de la API (pedido con `avatarSize`).
fn avatar_of(root: &str, user: &Value) -> Option<String> {
    user.opt_string("/avatarUrl")
        .and_then(|url| absolute_avatar(root, &url))
}

fn pull_of(v: &Value, root: &str) -> PullRequest {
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
        author: v.pointer("/author/user").map_or_default(login),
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
        // Relativos al servidor y con sesión: la caché de avatares los pide
        // con el token de la cuenta (`avatar_auth`).
        assignees: Vec::new(),
        author_avatar: v.pointer("/author/user").and_then(|u| avatar_of(root, u)),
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
/// ramas (`MODEL_BRANCH`: la de desarrollo o la de producción;
/// `MODEL_CATEGORY`: un tipo, por su prefijo) se miran en `model`; sin él no
/// se cuentan.
fn matcher_applies(matcher: &Value, branch: &str, model: Option<&BranchModel>) -> bool {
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
        Some("MODEL_BRANCH") => model.is_some_and(|m| {
            let target = if id.eq_ignore_ascii_case("production") {
                m.production.as_deref()
            } else if id.eq_ignore_ascii_case("development") {
                m.development.as_deref()
            } else {
                None
            };
            target == Some(branch)
        }),
        Some("MODEL_CATEGORY") => model.is_some_and(|m| {
            m.prefixes
                .iter()
                .any(|(kind, prefix)| kind.eq_ignore_ascii_case(&id) && branch.starts_with(prefix))
        }),
        _ => false,
    }
}

/// Si la restricción usa el modelo de ramas.
fn uses_model(restriction: &Value) -> bool {
    matches!(
        restriction.str_at("/matcher/type/id"),
        Some("MODEL_BRANCH" | "MODEL_CATEGORY")
    )
}

impl BitbucketServer {
    pub(crate) fn new(account: &Account, token: &str) -> Self {
        // Se acepta también la URL de la API (`…/rest/api/1.0`).
        let root = server_root(account);
        Self {
            http: Http::new(format!("{root}/rest"), auth_of(token)),
            host: account.host.clone(),
            username: account.username.clone(),
            root,
        }
    }

    fn pull_of(&self, v: &Value) -> PullRequest {
        pull_of(v, &self.root)
    }

    fn avatar(&self, user: &Value) -> Option<String> {
        avatar_of(&self.root, user)
    }

    /// Rama principal de un repo: `default-branch` (servidores 7.5 en
    /// adelante) o, en los anteriores, `branches/default`. `None` si el repo
    /// está vacío o la API no la da.
    fn default_branch(&self, owner: &str, slug: &str) -> Option<String> {
        let path = |rest: &str| {
            format!(
                "api/1.0/projects/{}/repos/{}/{rest}",
                encode_segment(owner),
                encode_segment(slug)
            )
        };
        let v = match self.http.get(&path("default-branch"), &[]) {
            Err(HostError::NotFound) => self.http.get(&path("branches/default"), &[]),
            other => other,
        }
        .ok()?;
        v.opt_string("/displayId")
    }

    /// Modelo de ramas del repo.
    fn branch_model(&self, repo: &RepoRef) -> Option<BranchModel> {
        let path = format!(
            "branch-utils/1.0/projects/{}/repos/{}/branchmodel",
            encode_segment(&repo.owner),
            encode_segment(&repo.name)
        );
        self.http
            .get(&path, &[])
            .ok()
            .map(|v| BranchModel::from_json(&v))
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
            &[("limit", "100"), ("avatarSize", AVATAR_SIZE)],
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
        let v = self.http.get(
            &format!("api/1.0/users/{}", encode_segment(&name)),
            &[("avatarSize", AVATAR_SIZE)],
        )?;
        Ok(User {
            login: v.opt_string("/name").unwrap_or(name),
            name: v.opt_string("/displayName"),
            avatar_url: self.avatar(&v),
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
        let mut repos: Vec<RemoteRepo> = items.iter().map(repo_of).collect();
        // La rama principal no viene en la lista: se pide aparte, para los
        // primeros repos y unos pocos a la vez.
        let wanted = repos.len().min(DEFAULT_BRANCH_LIMIT);
        let per_thread = wanted.div_ceil(DEFAULT_BRANCH_THREADS).max(1);
        std::thread::scope(|scope| {
            for chunk in repos[..wanted].chunks_mut(per_thread) {
                scope.spawn(move || {
                    for repo in chunk {
                        let (owner, slug) = repo
                            .full_name
                            .rsplit_once('/')
                            .map_or_else(Default::default, |(o, s)| (o.to_owned(), s.to_owned()));
                        repo.default_branch = self.default_branch(&owner, &slug);
                    }
                });
            }
        });
        Ok(repos)
    }

    fn pull_requests(&self, repo: &RepoRef, state: ListState) -> Result<Vec<PullRequest>> {
        let param = match state {
            ListState::Open => "OPEN",
            ListState::Closed | ListState::All => "ALL",
        };
        let items = self.http.get_all(
            &Self::repo_path(repo, "pull-requests"),
            &[
                ("state", param),
                ("limit", "50"),
                ("avatarSize", AVATAR_SIZE),
            ],
            Paging::Start,
        )?;
        // Cerrados son los fusionados y los rechazados.
        Ok(items
            .iter()
            .map(|v| self.pull_of(v))
            .filter(|pr| state != ListState::Closed || pr.state != PrState::Open)
            .collect())
    }

    fn pull_request(&self, repo: &RepoRef, number: u64) -> Result<PullRequestDetail> {
        let v = self.http.get(
            &Self::pull_path(repo, number, ""),
            &[("avatarSize", AVATAR_SIZE)],
        )?;
        let mut comments: Vec<Comment> = self
            .activities(repo, number)?
            .iter()
            .filter(|a| a.str_at("/action") == Some("COMMENTED"))
            .filter(|a| a.get("commentAnchor").is_none_or(Value::is_null))
            .filter_map(|a| a.get("comment"))
            .map(|c| Comment {
                author: c.pointer("/author").map_or_default(login),
                body: c.string("/text"),
                created: seconds(c, "/createdDate"),
                author_avatar: c.pointer("/author").and_then(|u| self.avatar(u)),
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
            pr: self.pull_of(&v),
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
        Ok(self.pull_of(&v))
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
        if (PullUpdate {
            open: None,
            ..update.clone()
        }) != PullUpdate::default()
        {
            let reviewers = update.reviewers.clone().unwrap_or_else(|| {
                current
                    .list("/reviewers")
                    .iter()
                    .filter_map(|r| r.get("user").map(login))
                    .collect()
            });
            let reviewers: Vec<Value> = reviewers
                .iter()
                .map(|name| json!({ "user": { "name": name } }))
                .collect();
            let mut body = json!({
                "version": version,
                "title": update.title.clone().unwrap_or_else(|| current.string("/title")),
                "description": update
                    .body
                    .clone()
                    .unwrap_or_else(|| current.string("/description")),
                "reviewers": reviewers,
            });
            if let Some(branch) = &update.target_branch {
                body["toRef"] = Self::ref_body(&repo.owner, &repo.name, branch);
            }
            // Los servidores anteriores a los borradores rechazan el campo.
            if let Some(draft) = update.draft {
                body["draft"] = draft.into();
            }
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
        Ok(self.pull_of(&current))
    }

    /// Bitbucket guarda el estado de cada revisor, no un historial.
    fn reviews(&self, repo: &RepoRef, number: u64) -> Result<Vec<Review>> {
        let v = self.http.get(
            &Self::pull_path(repo, number, ""),
            &[("avatarSize", AVATAR_SIZE)],
        )?;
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
                    author: p.get("user").map_or_default(login),
                    verdict,
                    body: String::new(),
                    submitted: 0,
                    author_avatar: p.get("user").and_then(|u| self.avatar(u)),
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
                    author: comment.pointer("/author").map_or_default(login),
                    author_avatar: comment.pointer("/author").and_then(|u| self.avatar(u)),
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
                ("avatarSize", AVATAR_SIZE),
            ],
            Paging::Start,
        )?;
        Ok(items
            .iter()
            .map(|u| User {
                login: login(u),
                name: u.opt_string("/displayName"),
                avatar_url: self.avatar(u),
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
                &[
                    ("state", "OPEN"),
                    ("role", role),
                    ("limit", "50"),
                    ("avatarSize", AVATAR_SIZE),
                ],
                Paging::Start,
            )?;
            for v in &pulls {
                let Some(repo) = v.pointer("/toRef/repository") else {
                    continue;
                };
                items.pulls.push((self.repo_ref(repo), self.pull_of(v)));
            }
        }
        items.dedup();
        Ok(items)
    }

    /// Restricciones de la rama: protegida si alguna impide el push directo
    /// (solo lectura, solo avance rápido o solo por PR), también las que
    /// apuntan al modelo de ramas (la de desarrollo, la de producción o un
    /// tipo de rama por su prefijo).
    fn branch_rules(&self, repo: &RepoRef, branch: &str) -> Result<BranchRules> {
        let path = format!(
            "branch-permissions/2.0/projects/{}/repos/{}/restrictions",
            encode_segment(&repo.owner),
            encode_segment(&repo.name)
        );
        let restrictions = self
            .http
            .get_all(&path, &[("limit", "100")], Paging::Start)?;
        let blocking: Vec<&Value> = restrictions
            .iter()
            .filter(|r| {
                r.str_at("/type")
                    .is_some_and(|t| BLOCKING_RESTRICTIONS.contains(&t))
            })
            .collect();
        // El modelo de ramas solo se pide si alguna restricción lo usa.
        let model = blocking
            .iter()
            .any(|r| uses_model(r))
            .then(|| self.branch_model(repo))
            .flatten();
        let protected = blocking.iter().any(|r| {
            r.get("matcher")
                .is_some_and(|m| matcher_applies(m, branch, model.as_ref()))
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
    fn forks(&self, repo: &RepoRef) -> Result<Vec<RemoteRepo>> {
        let v = self
            .http
            .get(&Self::repo_path(repo, "forks"), &[("limit", "100")])?;
        Ok(v.list("/values").into_iter().map(repo_of).collect())
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avatars_become_absolute_on_the_server() {
        let root = "https://git.dc.test/bitbucket";
        assert_eq!(
            absolute_avatar(root, "/users/ana/avatar.png?s=64").as_deref(),
            Some("https://git.dc.test/bitbucket/users/ana/avatar.png?s=64")
        );
        // Ya con la ruta de contexto delante.
        assert_eq!(
            absolute_avatar(root, "/bitbucket/users/ana/avatar.png").as_deref(),
            Some("https://git.dc.test/bitbucket/users/ana/avatar.png")
        );
        assert_eq!(
            absolute_avatar("https://git.dc.test", "/users/ana/avatar.png").as_deref(),
            Some("https://git.dc.test/users/ana/avatar.png")
        );
        // Gravatar llega absoluto, a veces sin esquema.
        assert_eq!(
            absolute_avatar(root, "//secure.gravatar.com/avatar/x").as_deref(),
            Some("https://secure.gravatar.com/avatar/x")
        );
        assert_eq!(absolute_avatar(root, " "), None);
    }

    #[test]
    fn avatar_auth_only_covers_the_server() {
        let account = Account {
            kind: ProviderKind::BitbucketServer,
            host: "git.dc.test".into(),
            username: "ana".into(),
            api_base: Some("https://git.dc.test/bitbucket/rest/api/1.0".into()),
        };
        let (prefix, header) = avatar_auth(&account, "secreto").unwrap();
        assert_eq!(prefix, "https://git.dc.test/bitbucket/");
        assert_eq!(header, "Bearer secreto");
        let (_, basic) = avatar_auth(&account, "ana:clave").unwrap();
        assert!(basic.starts_with("Basic "));
        let cloud = Account {
            kind: ProviderKind::Bitbucket,
            ..account
        };
        assert!(avatar_auth(&cloud, "secreto").is_none());
    }

    #[test]
    fn restrictions_follow_the_branch_model() {
        let model = BranchModel::from_json(&serde_json::json!({
            "development": {"id": "refs/heads/develop", "displayId": "develop"},
            "production": {"id": "refs/heads/main", "displayId": "main"},
            "types": [
                {"id": "FEATURE", "displayName": "Feature", "prefix": "feature/"},
                {"id": "RELEASE", "displayName": "Release", "prefix": "release/"}
            ]
        }));
        let matcher = |kind: &str, id: &str| serde_json::json!({"id": id, "displayId": id, "type": {"id": kind}});
        let production = matcher("MODEL_BRANCH", "production");
        assert!(matcher_applies(&production, "main", Some(&model)));
        assert!(!matcher_applies(&production, "develop", Some(&model)));
        assert!(matcher_applies(
            &matcher("MODEL_BRANCH", "development"),
            "develop",
            Some(&model)
        ));
        let release = matcher("MODEL_CATEGORY", "RELEASE");
        assert!(matcher_applies(&release, "release/2.0", Some(&model)));
        assert!(!matcher_applies(&release, "feature/x", Some(&model)));
        // Sin modelo no se cuentan.
        assert!(!matcher_applies(&production, "main", None));
    }
}

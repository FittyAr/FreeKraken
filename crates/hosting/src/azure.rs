//! Azure DevOps Services y Server (API de Git y de work items). Las issues
//! son work items: se buscan con WIQL y se editan con JSON Patch.

use serde_json::{Value, json};

use crate::AccountItems;
use crate::http::{Auth, Http, Json as _, Paging, encode_segment};
use crate::{
    Account, CheckRun, CheckStatus, Comment, Host, HostError, Issue, ListState, MergeMethod,
    NewIssue, NewPullRequest, PrState, ProviderKind, PullRequest, PullRequestDetail, PullUpdate,
    RemoteRepo, RepoRef, Result, Thread, User, timestamp,
};
use crate::{BranchRules, CheckStep, IssueState, IssueUpdate, NewRepo, ServerInfo, wildcard_rule};

const API: (&str, &str) = ("api-version", "7.1");
/// Los comentarios de work items siguen en vista previa en la 7.1.
const COMMENTS_API: (&str, &str) = ("api-version", "7.1-preview.4");
const JSON_PATCH: &str = "application/json-patch+json";
/// Tipos de directiva que se comprueban al hacer push en todo el repo, no
/// por rama: validación del email del autor, tamaño de archivo, largo de
/// ruta, nombres reservados y nombres de archivo. No hacen que la rama
/// exija PRs.
const PUSH_POLICIES: [&str; 5] = [
    "77ed4bd3-b063-4689-934a-175e4d0a78d7",
    "2e26e725-8201-4edd-8bf5-978563c34a80",
    "001a79cf-fda1-4c4e-9e7c-bac40ee5ead8",
    "db2b9b4c-180d-4529-9701-01541d19f36b",
    "51c78909-e838-41a2-9496-c647091e3c61",
];
/// Directiva de validación del email del autor.
const EMAIL_POLICY: &str = "77ed4bd3-b063-4689-934a-175e4d0a78d7";
/// Tope de work items por consulta WIQL.
const WIQL_TOP: usize = 200;
/// La API de work items devuelve como mucho 200 por petición.
const BATCH: usize = 200;
/// Equipos cuyos miembros se consultan para las sugerencias de `@`.
const MAX_TEAMS: usize = 10;
/// Campos de un work item que se piden.
const FIELDS: &str = "System.Id,System.Title,System.Description,System.State,\
System.CreatedBy,System.Tags,System.ChangedDate,System.TeamProject,System.AssignedTo,\
System.WorkItemType";
/// Estados que cuentan como cerrados en las plantillas de proceso que trae
/// Azure DevOps (Basic, Agile, Scrum y CMMI). «Resolved» cuenta como
/// cerrado aunque su categoría sea otra. Un proceso propio puede tener
/// otros: sus work items se verán abiertos.
const CLOSED_STATES: [&str; 5] = ["Closed", "Done", "Removed", "Resolved", "Completed"];
/// Tipos de work item que hacen de issue, por preferencia.
const ISSUE_TYPES: [&str; 3] = ["Issue", "Bug", "Task"];

pub(crate) struct Azure {
    http: Http,
    host: String,
    org: String,
    /// URL de la organización (o de la colección en Azure DevOps Server):
    /// base de la API y de la web de los work items.
    api_base: String,
}

/// Condición WIQL del estado pedido.
fn state_clause(state: ListState) -> String {
    let list = CLOSED_STATES
        .iter()
        .map(|s| format!("'{s}'"))
        .collect::<Vec<_>>()
        .join(", ");
    match state {
        ListState::Open => format!(" AND [System.State] NOT IN ({list})"),
        ListState::Closed => format!(" AND [System.State] IN ({list})"),
        ListState::All => String::new(),
    }
}

/// Login de un campo de identidad (`System.AssignedTo`): su `uniqueName`.
/// Build de la dirección de un estado (`…/_build/results?buildId=123`).
fn build_id(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("buildId=")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    (!digits.is_empty()).then_some(digits)
}

/// Estado de un registro de la línea de tiempo de un build.
fn record_status(v: &Value) -> CheckStatus {
    match (v.str_at("/state"), v.str_at("/result")) {
        (Some("completed"), Some("succeeded" | "succeededWithIssues")) => CheckStatus::Success,
        (Some("completed"), Some("failed")) => CheckStatus::Failure,
        (Some("completed"), _) => CheckStatus::Neutral,
        _ => CheckStatus::Pending,
    }
}

/// Si una directiva se aplica a `refname` según su ámbito (sin ámbito de
/// rama: a todas).
fn policy_applies(policy: &Value, refname: &str) -> bool {
    let scopes = policy.list("/settings/scope");
    scopes.is_empty()
        || scopes.iter().any(|scope| match scope.str_at("/refName") {
            None => true,
            Some(name) if scope.str_at("/matchKind") == Some("Prefix") => refname.starts_with(name),
            Some(name) => name.eq_ignore_ascii_case(refname),
        })
}

/// Las versiones viejas de la API lo dan como texto `Nombre <correo>`.
fn identity_login(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()).filter(|s| !s.is_empty()),
        v => v
            .opt_string("/uniqueName")
            .or_else(|| v.opt_string("/displayName")),
    }
}

/// Operación JSON Patch que fija un campo de un work item.
fn set_field(field: &str, value: impl Into<Value>) -> Value {
    json!({ "op": "add", "path": format!("/fields/{field}"), "value": value.into() })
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
        let base = base.trim_end_matches('/').to_owned();
        Self {
            // Token personal (Basic con usuario vacío) o, del inicio de
            // sesión con Entra ID, OAuth (Bearer, marcado con `oauth:`).
            http: Http::new(
                base.clone(),
                match token.strip_prefix("oauth:") {
                    Some(oauth) => Auth::Bearer(oauth.to_owned()),
                    None => Auth::Basic(String::new(), token.to_owned()),
                },
            ),
            host: account.host.clone(),
            org: account.username.clone(),
            api_base: base,
        }
    }

    /// Proyecto de un repo (`organización/proyecto`).
    fn project(repo: &RepoRef) -> &str {
        repo.owner.split_once('/').map_or("", |(_, p)| p)
    }

    /// Ids de los work items que cumplen `condition`, lo cambiado más
    /// recientemente primero. Con `project`, la consulta va al proyecto
    /// (y vale `@project`); sin él, a toda la organización.
    fn wiql(&self, project: Option<&str>, condition: &str) -> Result<Vec<u64>> {
        let scope = project.map_or_default(|p| format!("{}/", encode_segment(p)));
        let query = format!(
            "SELECT [System.Id] FROM WorkItems WHERE {condition} \
             ORDER BY [System.ChangedDate] DESC"
        );
        let v = self.http.send(
            "POST",
            &format!("{scope}_apis/wit/wiql?api-version=7.1&$top={WIQL_TOP}"),
            &json!({ "query": query }),
        )?;
        Ok(v.list("/workItems")
            .iter()
            .filter_map(|w| w.u64_at("/id"))
            .collect())
    }

    /// Work items con sus campos, en el orden de `ids`, en tandas de
    /// [`BATCH`]. Los borrados o sin acceso se omiten.
    fn work_items(&self, ids: &[u64]) -> Result<Vec<Value>> {
        let mut items = Vec::new();
        for chunk in ids.chunks(BATCH) {
            let ids = chunk
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let v = self.http.get(
                "_apis/wit/workitems",
                &[
                    API,
                    ("ids", &ids),
                    ("fields", FIELDS),
                    ("errorPolicy", "omit"),
                ],
            )?;
            items.extend(
                v.list("/value")
                    .into_iter()
                    .filter(|w| !w.is_null())
                    .cloned(),
            );
        }
        Ok(items)
    }

    /// Issue de un work item; `project` si el work item no trae el suyo.
    fn issue_of(&self, v: &Value, project: &str) -> Issue {
        let number = v
            .u64_at("/id")
            .or_else(|| v.u64_at("/fields/System.Id"))
            .unwrap_or_default();
        let project = v
            .opt_string("/fields/System.TeamProject")
            .unwrap_or_else(|| project.to_owned());
        let closed = v
            .str_at("/fields/System.State")
            .is_some_and(|s| CLOSED_STATES.contains(&s));
        Issue {
            key: None,
            number,
            title: v.string("/fields/System.Title"),
            // La descripción es HTML.
            body: v.string("/fields/System.Description"),
            state: if closed {
                IssueState::Closed
            } else {
                IssueState::Open
            },
            author: v.string("/fields/System.CreatedBy/displayName"),
            labels: v.str_at("/fields/System.Tags").map_or_default(|tags| {
                tags.split(';')
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned)
                    .collect()
            }),
            web_url: format!(
                "{}/{}/_workitems/edit/{number}",
                self.api_base,
                encode_segment(&project)
            ),
            updated: timestamp(v.str_at("/fields/System.ChangedDate")),
            author_avatar: v.opt_string("/fields/System.CreatedBy/imageUrl"),
            assignees: identity_login(v.pointer("/fields/System.AssignedTo"))
                .into_iter()
                .collect(),
        }
    }

    /// Work items abiertos asignados a la cuenta en toda la organización.
    fn assigned_issues(&self) -> Result<Vec<(RepoRef, Issue)>> {
        let condition = format!("[System.AssignedTo] = @Me{}", state_clause(ListState::Open));
        let ids = self.wiql(None, &condition)?;
        Ok(self
            .work_items(&ids)?
            .iter()
            .map(|v| {
                let project = v.string("/fields/System.TeamProject");
                let repo = RepoRef {
                    kind: ProviderKind::AzureDevOps,
                    host: self.host.clone(),
                    owner: format!("{}/{project}", self.org),
                    name: project,
                };
                (repo, self.issue_of(v, ""))
            })
            .collect())
    }

    /// Estado de la categoría `category` (`Proposed`, `Completed`) para el
    /// tipo del work item `number`.
    fn state_for(&self, project: &str, number: u64, category: &str) -> Result<String> {
        let current = self.http.get(
            &format!("_apis/wit/workitems/{number}"),
            &[API, ("fields", "System.WorkItemType")],
        )?;
        let kind = current.string("/fields/System.WorkItemType");
        let states = self.http.get_all(
            &format!(
                "{}/_apis/wit/workitemtypes/{}/states",
                encode_segment(project),
                encode_segment(&kind)
            ),
            &[API],
            Paging::Value,
        )?;
        states
            .iter()
            .find(|s| s.str_at("/category") == Some(category))
            .and_then(|s| s.opt_string("/name"))
            .ok_or(HostError::Unsupported)
    }

    fn comments_path(project: &str, number: u64) -> String {
        format!(
            "{}/_apis/wit/workItems/{number}/comments",
            encode_segment(project)
        )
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
            assignees: Vec::new(),
            author_avatar: v.opt_string("/createdBy/imageUrl"),
        }
    }

    /// Ids de identidad de `logins` entre los miembros de los equipos del
    /// proyecto. Los que no aparecen se omiten.
    fn identity_ids(&self, repo: &RepoRef, logins: &[String]) -> Vec<String> {
        let members = self.team_members(repo).unwrap_or_default();
        logins
            .iter()
            .filter_map(|login| {
                members.iter().find_map(|m| {
                    let matches = m
                        .str_at("/identity/uniqueName")
                        .is_some_and(|u| u.eq_ignore_ascii_case(login))
                        || m.str_at("/identity/displayName") == Some(login.as_str());
                    matches.then(|| m.opt_string("/identity/id")).flatten()
                })
            })
            .collect()
    }

    /// Miembros de los primeros [`MAX_TEAMS`] equipos del proyecto.
    fn team_members(&self, repo: &RepoRef) -> Result<Vec<Value>> {
        let project = encode_segment(Self::project(repo));
        let top = MAX_TEAMS.to_string();
        let teams = self.http.get_all(
            &format!("_apis/projects/{project}/teams"),
            &[API, ("$top", &top)],
            Paging::Value,
        )?;
        let mut out = Vec::new();
        for team in teams.iter().take(MAX_TEAMS) {
            let Some(id) = team.str_at("/id") else {
                continue;
            };
            // Un equipo que falla no tumba la lista.
            if let Ok(members) = self.http.get_all(
                &format!("_apis/projects/{project}/teams/{id}/members"),
                &[API],
                Paging::Value,
            ) {
                out.extend(members);
            }
        }
        Ok(out)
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
    /// revisión, y work items abiertos asignados a ella. El repo de un work
    /// item es su proyecto (`organización/proyecto`, nombre = proyecto).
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
        // Los work items son un extra: un token solo con permiso de código
        // no impide ver los PRs.
        if let Ok(issues) = self.assigned_issues() {
            items.issues = issues;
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
                        // Los de builds llevan su número.
                        id: s.str_at("/targetUrl").and_then(build_id),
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
        let mut body = json!({
            "title": new.title,
            "description": new.body,
            "sourceRefName": format!("refs/heads/{}", new.source_branch),
            "targetRefName": format!("refs/heads/{}", new.target_branch),
            "isDraft": new.draft,
        });
        if !new.labels.is_empty() {
            body["labels"] = new
                .labels
                .iter()
                .map(|name| json!({ "name": name }))
                .collect();
        }
        // Los revisores van por id de identidad: se buscan entre los
        // miembros de los equipos del proyecto por `uniqueName` o nombre.
        if !new.reviewers.is_empty() {
            let ids = self.identity_ids(repo, &new.reviewers);
            body["reviewers"] = ids.into_iter().map(|id| json!({ "id": id })).collect();
        }
        let v = self.http.send(
            "POST",
            &format!("{}?api-version=7.1", Self::repo_path(repo, "pullrequests")),
            &body,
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
        if let Some(branch) = &update.target_branch {
            body.insert(
                "targetRefName".into(),
                format!("refs/heads/{branch}").into(),
            );
        }
        if let Some(draft) = update.draft {
            body.insert("isDraft".into(), draft.into());
        }
        let path = |rest: &str| {
            format!(
                "{}?api-version=7.1",
                Self::repo_path(repo, &format!("pullrequests/{number}{rest}"))
            )
        };
        let read = || self.http.get(&path(""), &[]);
        let mut v = if body.is_empty() {
            read()?
        } else {
            self.http.send("PATCH", &path(""), &Value::Object(body))?
        };
        // Revisores y etiquetas se ponen y se quitan de uno en uno.
        let before = Self::pull_of(repo, &v, &Self::web_base(repo));
        if let Some(reviewers) = &update.reviewers {
            let (add, remove) = crate::list_changes(&before.reviewers, reviewers);
            for name in add {
                let id = self
                    .identity_ids(repo, std::slice::from_ref(&name))
                    .pop()
                    .ok_or(HostError::UnknownUser(name))?;
                self.http.send(
                    "PUT",
                    &path(&format!("/reviewers/{id}")),
                    &json!({ "id": id, "vote": 0 }),
                )?;
            }
            for reviewer in v.list("/reviewers") {
                if remove.contains(&reviewer.string("/displayName")) {
                    let id = reviewer.string("/id");
                    self.http
                        .send("DELETE", &path(&format!("/reviewers/{id}")), &Value::Null)?;
                }
            }
        }
        if let Some(labels) = &update.labels {
            // La respuesta de un cambio puede venir sin etiquetas.
            let current: Vec<String> = self
                .http
                .get(&path("/labels"), &[])?
                .list("/value")
                .iter()
                .map(|l| l.string("/name"))
                .collect();
            let (add, remove) = crate::list_changes(&current, labels);
            for name in add {
                self.http
                    .send("POST", &path("/labels"), &json!({ "name": name }))?;
            }
            for name in remove {
                self.http.send(
                    "DELETE",
                    &path(&format!("/labels/{}", encode_segment(&name))),
                    &Value::Null,
                )?;
            }
        }
        if update.reviewers.is_some() || update.labels.is_some() {
            v = read()?;
        }
        Ok(Self::pull_of(repo, &v, &Self::web_base(repo)))
    }

    /// Work items del proyecto del repo: Azure DevOps no los ata a un repo.
    fn issues(&self, repo: &RepoRef, state: ListState) -> Result<Vec<Issue>> {
        let project = Self::project(repo);
        let condition = format!("[System.TeamProject] = @project{}", state_clause(state));
        // Sin Boards en el proyecto no hay API de work items (404): el repo
        // no admite issues y la interfaz lo explica.
        let ids = match self.wiql(Some(project), &condition) {
            Err(HostError::NotFound) => return Err(HostError::Unsupported),
            other => other?,
        };
        Ok(self
            .work_items(&ids)?
            .iter()
            .map(|v| self.issue_of(v, project))
            .collect())
    }

    /// Crea un work item del primer tipo de [`ISSUE_TYPES`] que tenga el
    /// proceso del proyecto. Solo cuenta el primer asignado.
    fn create_issue(&self, repo: &RepoRef, new: &NewIssue) -> Result<Issue> {
        let project = Self::project(repo);
        let types = self.http.get_all(
            &format!("{}/_apis/wit/workitemtypes", encode_segment(project)),
            &[API],
            Paging::Value,
        )?;
        let kind = ISSUE_TYPES
            .into_iter()
            .find(|kind| types.iter().any(|t| t.str_at("/name") == Some(kind)))
            .ok_or(HostError::Unsupported)?;
        let mut ops = vec![
            set_field("System.Title", new.title.as_str()),
            set_field("System.Description", new.body.as_str()),
        ];
        if !new.labels.is_empty() {
            ops.push(set_field("System.Tags", new.labels.join("; ")));
        }
        if let Some(assignee) = new.assignees.first() {
            ops.push(set_field("System.AssignedTo", assignee.as_str()));
        }
        let v = self.http.send_as(
            "POST",
            &format!(
                "{}/_apis/wit/workitems/${}?api-version=7.1",
                encode_segment(project),
                encode_segment(kind)
            ),
            &Value::Array(ops),
            JSON_PATCH,
        )?;
        Ok(self.issue_of(&v, project))
    }

    fn issue_comments(&self, repo: &RepoRef, number: u64) -> Result<Vec<Comment>> {
        let v = self.http.get(
            &Self::comments_path(Self::project(repo), number),
            &[COMMENTS_API, ("order", "asc")],
        )?;
        let mut comments: Vec<Comment> = v
            .list("/comments")
            .into_iter()
            .filter(|c| !c.bool_at("/isDeleted"))
            .map(|c| Comment {
                author: c.string("/createdBy/displayName"),
                // El texto es HTML.
                body: c.string("/text"),
                created: timestamp(c.str_at("/createdDate")),
                author_avatar: c.opt_string("/createdBy/imageUrl"),
            })
            .collect();
        comments.sort_by_key(|c| c.created);
        Ok(comments)
    }

    /// Cerrar y reabrir pasan al primer estado de la categoría `Completed`
    /// o `Proposed` del tipo del work item. Solo cuenta el primer asignado.
    fn update_issue(&self, repo: &RepoRef, number: u64, update: &IssueUpdate) -> Result<Issue> {
        let project = Self::project(repo);
        let mut ops = Vec::new();
        if let Some(title) = &update.title {
            ops.push(set_field("System.Title", title.as_str()));
        }
        if let Some(text) = &update.body {
            ops.push(set_field("System.Description", text.as_str()));
        }
        if let Some(open) = update.open {
            let category = if open { "Proposed" } else { "Completed" };
            ops.push(set_field(
                "System.State",
                self.state_for(project, number, category)?,
            ));
        }
        if let Some(assignees) = &update.assignees {
            // Vacío quita al asignado.
            let first = assignees.first().cloned().unwrap_or_default();
            ops.push(set_field("System.AssignedTo", first));
        }
        let path = format!("_apis/wit/workitems/{number}");
        let v = if ops.is_empty() {
            self.http.get(&path, &[API])?
        } else {
            self.http.send_as(
                "PATCH",
                &format!("{path}?api-version=7.1"),
                &Value::Array(ops),
                JSON_PATCH,
            )?
        };
        Ok(self.issue_of(&v, project))
    }

    /// Miembros de los primeros [`MAX_TEAMS`] equipos del proyecto, sin
    /// repetir. El login es el `uniqueName` (normalmente el correo).
    fn collaborators(&self, repo: &RepoRef) -> Result<Vec<User>> {
        let mut users: Vec<User> = Vec::new();
        for m in &self.team_members(repo)? {
            let login = m.string("/identity/uniqueName");
            if login.is_empty() || users.iter().any(|u| u.login == login) {
                continue;
            }
            users.push(User {
                login,
                name: m.opt_string("/identity/displayName"),
                avatar_url: m.opt_string("/identity/imageUrl"),
            });
        }
        Ok(users)
    }

    fn comment(&self, repo: &RepoRef, thread: Thread, body: &str) -> Result<()> {
        let number = match thread {
            Thread::PullRequest(number) => number,
            Thread::Issue(number) => {
                self.http.send(
                    "POST",
                    &format!(
                        "{}?api-version={}",
                        Self::comments_path(Self::project(repo), number),
                        COMMENTS_API.1
                    ),
                    &json!({ "text": body }),
                )?;
                return Ok(());
            }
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

    fn create_repo(&self, _: &NewRepo) -> Result<RemoteRepo> {
        Err(HostError::Unsupported)
    }

    /// `connectionData` dice si es el servicio en la nube (`hosted`) o un
    /// servidor propio (`onPremises`). La versión no siempre viene.
    fn server_info(&self) -> Result<ServerInfo> {
        let v = self.http.get("_apis/connectionData", &[])?;
        Ok(ServerInfo {
            version: v.opt_string("/serverVersion"),
            features: v.opt_string("/deploymentType").into_iter().collect(),
        })
    }

    fn fork(&self, _: &RepoRef) -> Result<RemoteRepo> {
        Err(HostError::Unsupported)
    }

    /// Pasos de un build: sus jobs o, si tiene uno solo, las tareas de ese
    /// job (de la línea de tiempo del build).
    fn check_steps(&self, repo: &RepoRef, check: &CheckRun) -> Result<Vec<CheckStep>> {
        let id = check.id.as_deref().ok_or(HostError::Unsupported)?;
        let timeline = self.http.get(
            &format!(
                "{}/_apis/build/builds/{id}/timeline",
                encode_segment(Self::project(repo))
            ),
            &[API],
        )?;
        let mut records: Vec<&Value> = timeline.list("/records");
        records.sort_by_key(|r| r.u64_at("/order").unwrap_or(u64::MAX));
        let of_type = |kind: &str| -> Vec<&Value> {
            records
                .iter()
                .copied()
                .filter(|r| r.str_at("/type") == Some(kind))
                .collect()
        };
        let jobs = of_type("Job");
        let (list, param) = match jobs.as_slice() {
            [job] => {
                let parent = job.str_at("/id");
                let tasks: Vec<&Value> = of_type("Task")
                    .into_iter()
                    .filter(|t| t.str_at("/parentId") == parent)
                    .collect();
                (tasks, "t")
            }
            _ => (jobs, "j"),
        };
        Ok(list
            .into_iter()
            .map(|r| CheckStep {
                name: r.string("/name"),
                status: record_status(r),
                url: check
                    .url
                    .as_ref()
                    .zip(r.str_at("/id"))
                    .map(|(url, rid)| format!("{url}&view=logs&{param}={rid}")),
            })
            .collect())
    }

    /// Directivas de la rama: protegida si alguna directiva activa y
    /// obligatoria se le aplica (la rama exige PRs); la de validación de
    /// emails da el patrón de emails.
    fn branch_rules(&self, repo: &RepoRef, branch: &str) -> Result<BranchRules> {
        let refname = format!("refs/heads/{branch}");
        let repo_id = self
            .http
            .get(Self::repo_path(repo, "").trim_end_matches('/'), &[API])?
            .string("/id");
        let policies = self.http.get_all(
            &format!(
                "{}/_apis/git/policy/configurations",
                encode_segment(Self::project(repo))
            ),
            &[API, ("repositoryId", &repo_id), ("refName", &refname)],
            Paging::Value,
        )?;
        let mut rules = BranchRules::default();
        for policy in policies {
            if !policy.bool_at("/isEnabled")
                || policy.bool_at("/isDeleted")
                || !policy_applies(&policy, &refname)
            {
                continue;
            }
            let kind = policy.str_at("/type/id").unwrap_or_default();
            if kind == EMAIL_POLICY {
                let patterns: Vec<String> = match policy.pointer("/settings/authorEmailPatterns") {
                    Some(Value::Array(list)) => list
                        .iter()
                        .filter_map(|p| p.as_str().map(str::to_owned))
                        .collect(),
                    // A veces llega como texto separado por `;`.
                    Some(Value::String(text)) => text.split(';').map(str::to_owned).collect(),
                    _ => Vec::new(),
                };
                rules.email_pattern = wildcard_rule(&patterns);
            } else if policy.bool_at("/isBlocking") && !PUSH_POLICIES.contains(&kind) {
                rules.protected = true;
            }
        }
        Ok(rules)
    }
}

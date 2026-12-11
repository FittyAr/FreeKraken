//! Integraciones con proveedores de hosting Git (Fase 4).
//!
//! Cada proveedor implementa [`Host`] sobre su API REST con un cliente HTTP
//! bloqueante: las llamadas se hacen desde hilos de fondo. Los tokens viven
//! en el llavero del sistema ([`TokenStore`]); aquí solo se describen las
//! cuentas.

mod azure;
mod bitbucket;
mod bitbucket_server;
mod credentials;
mod device;
mod gitea;
mod github;
mod gitlab;
mod http;
mod jira_markup;
mod loopback;
mod merged;
mod refresh;
mod remote;
mod ssh_keys;
mod stack;
mod store;
mod suggestion;
mod tracker;
mod watch;
mod web;

#[cfg(test)]
mod e2e;
#[cfg(test)]
mod mock;
#[cfg(test)]
mod tests;

pub use bitbucket_server::avatar_auth;
pub use credentials::GitPrompt;
pub use device::{DeviceCode, DeviceFlow, DevicePoll, Grant, refresh_grant};
pub use loopback::{CodeFlow, LOOPBACK_PORT, PendingLogin};
pub use merged::{merged_pull_number, pull_web_url, pull_web_url_in};
pub use refresh::{RefreshInfo, connect_stored, load_refresh, save_refresh, stored_token};
pub use remote::{RepoRef, hostname, parse_remote};
pub use ssh_keys::{KeygenError, SshKey, generate as generate_ssh_key, list_keys as list_ssh_keys};
pub use stack::{pull_stack, stack_parents};
pub use store::{KeyringStore, MemoryStore, TokenStore};
pub use suggestion::{Suggestion, apply_suggestion, apply_suggestions, suggestions};
pub use tracker::{
    TrackerConfig, TrackerKind, create_tracker_issue, jira_project_hint, tracker_issues,
};
pub use watch::{PullFilter, WatchEvent, Watched, watch_events};
pub use web::{WebTarget, web_root, web_url, web_url_in};

use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// Proveedor de hosting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderKind {
    GitHub,
    GitLab,
    Bitbucket,
    AzureDevOps,
    /// Gitea y Forgejo (misma API).
    Gitea,
    /// Bitbucket Data Center (y Server): instalación propia con la API REST
    /// 1.0, distinta de la de Bitbucket Cloud.
    BitbucketServer,
}

impl ProviderKind {
    pub const ALL: [ProviderKind; 6] = [
        ProviderKind::GitHub,
        ProviderKind::GitLab,
        ProviderKind::Bitbucket,
        ProviderKind::BitbucketServer,
        ProviderKind::AzureDevOps,
        ProviderKind::Gitea,
    ];

    /// Identificador estable (base de datos y llavero).
    pub fn id(self) -> &'static str {
        match self {
            ProviderKind::GitHub => "github",
            ProviderKind::GitLab => "gitlab",
            ProviderKind::Bitbucket => "bitbucket",
            ProviderKind::AzureDevOps => "azure",
            ProviderKind::Gitea => "gitea",
            ProviderKind::BitbucketServer => "bitbucket-server",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.id() == id)
    }

    /// Nombre visible.
    pub fn name(self) -> &'static str {
        match self {
            ProviderKind::GitHub => "GitHub",
            ProviderKind::GitLab => "GitLab",
            ProviderKind::Bitbucket => "Bitbucket",
            ProviderKind::AzureDevOps => "Azure DevOps",
            ProviderKind::Gitea => "Gitea / Forgejo",
            ProviderKind::BitbucketServer => "Bitbucket Data Center",
        }
    }

    /// Si los PRs se asignan a personas, además de tener revisores.
    pub fn pulls_have_assignees(self) -> bool {
        matches!(
            self,
            ProviderKind::GitHub | ProviderKind::GitLab | ProviderKind::Gitea
        )
    }

    /// Si los PRs llevan etiquetas.
    pub fn pulls_have_labels(self) -> bool {
        self.pulls_have_assignees() || self == ProviderKind::AzureDevOps
    }

    /// Host público por defecto (vacío si el proveedor solo existe como
    /// instalación propia).
    pub fn default_host(self) -> &'static str {
        match self {
            ProviderKind::GitHub => "github.com",
            ProviderKind::GitLab => "gitlab.com",
            ProviderKind::Bitbucket => "bitbucket.org",
            ProviderKind::AzureDevOps => "dev.azure.com",
            ProviderKind::Gitea => "codeberg.org",
            ProviderKind::BitbucketServer => "",
        }
    }

    /// Proveedor de un host conocido.
    pub fn detect(host: &str) -> Option<Self> {
        let host = host.to_ascii_lowercase();
        match host.as_str() {
            "github.com" => Some(ProviderKind::GitHub),
            "gitlab.com" => Some(ProviderKind::GitLab),
            "bitbucket.org" => Some(ProviderKind::Bitbucket),
            "dev.azure.com" | "ssh.dev.azure.com" => Some(ProviderKind::AzureDevOps),
            "codeberg.org" => Some(ProviderKind::Gitea),
            h if h.ends_with(".visualstudio.com") => Some(ProviderKind::AzureDevOps),
            _ => None,
        }
    }

    /// Ref que publica el proveedor para la rama de un PR, para hacer
    /// checkout sin añadir el remoto del fork.
    pub fn pull_ref(self, number: u64) -> Option<String> {
        match self {
            ProviderKind::GitHub | ProviderKind::Gitea => Some(format!("pull/{number}/head")),
            ProviderKind::GitLab => Some(format!("merge-requests/{number}/head")),
            ProviderKind::AzureDevOps => Some(format!("pull/{number}/merge")),
            ProviderKind::BitbucketServer => Some(format!("refs/pull-requests/{number}/from")),
            ProviderKind::Bitbucket => None,
        }
    }
}

/// Una cuenta en un proveedor. El token no está aquí: va al llavero.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Account {
    pub kind: ProviderKind,
    /// Host del proveedor (`github.com`, `gitlab.empresa.com`).
    pub host: String,
    /// Usuario; en Azure DevOps, la organización.
    pub username: String,
    /// URL base de la API, si no es la habitual (instancias propias, tests).
    pub api_base: Option<String>,
}

impl Account {
    /// Clave en el llavero.
    pub fn key(&self) -> String {
        format!("{}:{}:{}", self.kind.id(), self.host, self.username)
    }

    /// Si la cuenta es del servidor `host`. Se compara solo el nombre: la
    /// cuenta puede llevar el puerto de la web (`git.casa:3000`) y el remoto
    /// otro (ssh) o ninguno.
    pub fn serves_host(&self, host: &str) -> bool {
        hostname(&self.host).eq_ignore_ascii_case(hostname(host))
    }

    /// Si esta cuenta sirve para `repo`.
    pub fn matches(&self, repo: &RepoRef) -> bool {
        if self.kind != repo.kind || !self.serves_host(&repo.host) {
            return false;
        }
        // En Azure DevOps la cuenta es de una organización.
        self.kind != ProviderKind::AzureDevOps
            || repo
                .owner
                .split('/')
                .next()
                .is_some_and(|org| org.eq_ignore_ascii_case(&self.username))
    }
}

/// Errores de las integraciones.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum HostError {
    #[error("sin conexión con el proveedor: {0}")]
    Network(String),
    #[error("el token no es válido o caducó")]
    Unauthorized,
    #[error("no existe o no tienes acceso")]
    NotFound,
    #[error("el proveedor respondió {code}: {message}")]
    Status { code: u16, message: String },
    #[error("respuesta inesperada del proveedor: {0}")]
    Parse(String),
    /// Nadie del proyecto se llama así en el proveedor.
    #[error("no se encuentra a «{0}» en el proveedor")]
    UnknownUser(String),
    #[error("este proveedor no lo permite")]
    Unsupported,
    #[error("no hay token guardado para la cuenta")]
    MissingToken,
    #[error("llavero del sistema: {0}")]
    Keyring(String),
    /// La organización exige autorizar el token con su inicio de sesión
    /// único (SSO/SAML); trae la dirección para hacerlo, si el proveedor la
    /// da.
    #[error("la organización exige autorizar el token con su inicio de sesión único")]
    SsoRequired(Option<String>),
    /// Al token le faltan permisos (scopes) para esta operación.
    #[error("al token le faltan permisos: {0}")]
    MissingScopes(String),
}

impl HostError {
    /// Si hay que volver a conectar la cuenta (o autorizar el token) para
    /// seguir.
    pub fn needs_reauth(&self) -> bool {
        matches!(
            self,
            HostError::Unauthorized
                | HostError::MissingToken
                | HostError::SsoRequired(_)
                | HostError::MissingScopes(_)
        )
    }
}

pub type Result<T, E = HostError> = std::result::Result<T, E>;

/// Usuario autenticado.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct User {
    pub login: String,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
}

/// Repo en el proveedor.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteRepo {
    /// `owner/nombre`.
    pub full_name: String,
    pub clone_url: String,
    pub ssh_url: Option<String>,
    pub web_url: String,
    pub private: bool,
    pub fork: bool,
    pub description: Option<String>,
    pub default_branch: Option<String>,
    /// Archivado: solo lectura en el proveedor.
    pub archived: bool,
    /// URL de clonado del repo del que es fork, si el proveedor la da (en
    /// los listados suele faltar; en la ficha de un repo, no).
    pub parent_clone_url: Option<String>,
}

impl RemoteRepo {
    /// Dueño: lo que va antes de la última `/` de `full_name` (usuario,
    /// organización, `grupo/subgrupo` o `organización/proyecto`).
    pub fn owner(&self) -> &str {
        self.full_name
            .rsplit_once('/')
            .map_or("", |(owner, _)| owner)
    }
}

/// Estado de un PR.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PrState {
    Open,
    Closed,
    Merged,
}

/// Estado de un check o pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CheckStatus {
    Pending,
    Success,
    Failure,
    Neutral,
}

impl CheckStatus {
    /// Resumen de varios checks: falla si alguno falla, pendiente si
    /// alguno sigue en curso.
    pub fn combine(checks: &[CheckRun]) -> Option<CheckStatus> {
        if checks.is_empty() {
            return None;
        }
        let any = |s| checks.iter().any(|c| c.status == s);
        Some(if any(CheckStatus::Failure) {
            CheckStatus::Failure
        } else if any(CheckStatus::Pending) {
            CheckStatus::Pending
        } else if any(CheckStatus::Success) {
            CheckStatus::Success
        } else {
            CheckStatus::Neutral
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRun {
    pub name: String,
    pub status: CheckStatus,
    pub url: Option<String>,
    /// Identificador en el proveedor (job de GitHub Actions, pipeline de
    /// GitLab), para pedir sus pasos.
    #[serde(default)]
    pub id: Option<String>,
}

/// Paso de un check: un paso de un job (GitHub Actions) o un job de un
/// pipeline (GitLab).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckStep {
    pub name: String,
    pub status: CheckStatus,
    pub url: Option<String>,
}

/// Comentario de revisión sobre unas líneas de un archivo del PR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewComment {
    pub author: String,
    #[serde(default)]
    pub author_avatar: Option<String>,
    pub body: String,
    /// Ruta del archivo en la rama del PR.
    pub path: String,
    /// Última línea comentada en la versión nueva del archivo (1 en
    /// adelante); `None` si el comentario quedó obsoleto.
    pub line: Option<u64>,
    /// Primera línea, si el comentario abarca varias.
    #[serde(default)]
    pub start_line: Option<u64>,
    pub created: i64,
}

/// Condición de una regla del repo sobre un texto (mensaje o email).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulePattern {
    pub operator: PatternOperator,
    pub pattern: String,
    /// La regla exige que el texto **no** cumpla la condición.
    pub negate: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PatternOperator {
    StartsWith,
    EndsWith,
    Contains,
    Regex,
}

impl RulePattern {
    /// Si la expresión regular se entiende (las demás reglas, siempre).
    pub fn is_valid(&self) -> bool {
        self.operator != PatternOperator::Regex || regex::Regex::new(&self.pattern).is_ok()
    }

    /// Si `text` cumple la regla. Una expresión regular que no se entiende
    /// se da por cumplida: el proveedor dirá la última palabra.
    pub fn allows(&self, text: &str) -> bool {
        let found = match self.operator {
            PatternOperator::StartsWith => text.starts_with(&self.pattern),
            PatternOperator::EndsWith => text.ends_with(&self.pattern),
            PatternOperator::Contains => text.contains(&self.pattern),
            PatternOperator::Regex => match regex::Regex::new(&self.pattern) {
                Ok(re) => re.is_match(text),
                Err(_) => return true,
            },
        };
        found != self.negate
    }
}

/// Protección y reglas de una rama en el proveedor.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchRules {
    /// La rama está protegida (no admite push directo o lo limita).
    pub protected: bool,
    /// Patrón que debe cumplir el mensaje de cada commit.
    pub message_pattern: Option<RulePattern>,
    /// Patrón que debe cumplir el email del autor.
    pub email_pattern: Option<RulePattern>,
}

/// Pull request (merge request en GitLab).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub state: PrState,
    pub draft: bool,
    pub author: String,
    pub source_branch: String,
    pub target_branch: String,
    /// Viene de otro repo (fork).
    pub from_fork: bool,
    /// URL de clonado del repo de origen, si se conoce.
    pub source_clone_url: Option<String>,
    pub web_url: String,
    /// Segundos desde la época Unix.
    pub updated: i64,
    pub labels: Vec<String>,
    pub reviewers: Vec<String>,
    #[serde(default)]
    pub assignees: Vec<String>,
    /// Avatar del autor en el proveedor.
    #[serde(default)]
    pub author_avatar: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub author: String,
    pub body: String,
    pub created: i64,
    /// Avatar del autor en el proveedor.
    #[serde(default)]
    pub author_avatar: Option<String>,
}

/// PR con sus comentarios y checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestDetail {
    pub pr: PullRequest,
    pub comments: Vec<Comment>,
    pub checks: Vec<CheckRun>,
    /// Commit de la rama del PR.
    pub head_sha: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IssueState {
    Open,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub state: IssueState,
    pub author: String,
    pub labels: Vec<String>,
    pub web_url: String,
    pub updated: i64,
    /// Avatar del autor en el proveedor.
    #[serde(default)]
    pub author_avatar: Option<String>,
    /// Personas asignadas (su login). Bitbucket y Azure DevOps admiten una
    /// sola.
    #[serde(default)]
    pub assignees: Vec<String>,
    /// Clave visible en gestores que no numeran (`PROJ-123` en Jira); sin
    /// ella se muestra `#número`.
    #[serde(default)]
    pub key: Option<String>,
}

impl Issue {
    /// Referencia para mostrar: la clave o `#número`.
    pub fn reference(&self) -> String {
        self.key
            .clone()
            .unwrap_or_else(|| format!("#{}", self.number))
    }
}

/// Datos para crear un PR.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewPullRequest {
    pub title: String,
    pub body: String,
    pub source_branch: String,
    pub target_branch: String,
    pub draft: bool,
    pub reviewers: Vec<String>,
    pub labels: Vec<String>,
    /// Personas asignadas (su login). Bitbucket y Azure DevOps no tienen
    /// asignados en los PRs: ahí se ignoran.
    pub assignees: Vec<String>,
    /// Dueño del fork de donde sale la rama, cuando el PR va del fork al
    /// repo original (`dueño:rama` en GitHub y Gitea).
    pub source_owner: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewIssue {
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    /// Personas asignadas (su login). En Bitbucket y Azure DevOps solo
    /// cuenta la primera.
    pub assignees: Vec<String>,
}

/// Datos para crear un repo en el proveedor.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewRepo {
    pub name: String,
    pub description: Option<String>,
    pub private: bool,
    /// Organización, grupo o workspace donde crearlo (uno de
    /// [`Host::owners`]); `None` crea el repo en la cuenta del usuario.
    pub owner: Option<String>,
}

/// Cómo fusionar un PR en el proveedor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MergeMethod {
    #[default]
    Merge,
    Squash,
    Rebase,
}

/// Qué listar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListState {
    #[default]
    Open,
    Closed,
    All,
}

/// A qué se comenta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thread {
    PullRequest(u64),
    Issue(u64),
}

/// API de un proveedor. Todas las llamadas bloquean.
pub trait Host: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn current_user(&self) -> Result<User>;
    fn repos(&self) -> Result<Vec<RemoteRepo>>;
    fn pull_requests(&self, repo: &RepoRef, state: ListState) -> Result<Vec<PullRequest>>;
    fn pull_request(&self, repo: &RepoRef, number: u64) -> Result<PullRequestDetail>;
    fn create_pull_request(&self, repo: &RepoRef, new: &NewPullRequest) -> Result<PullRequest>;
    fn merge_pull_request(&self, repo: &RepoRef, number: u64, method: MergeMethod) -> Result<()>;
    fn issues(&self, repo: &RepoRef, state: ListState) -> Result<Vec<Issue>>;
    fn create_issue(&self, repo: &RepoRef, new: &NewIssue) -> Result<Issue>;
    fn comment(&self, repo: &RepoRef, thread: Thread, body: &str) -> Result<()>;
    fn create_repo(&self, new: &NewRepo) -> Result<RemoteRepo>;
    fn fork(&self, repo: &RepoRef) -> Result<RemoteRepo>;
    /// Forks de `repo`, los más recientes (hasta 100).
    fn forks(&self, _: &RepoRef) -> Result<Vec<RemoteRepo>> {
        Err(HostError::Unsupported)
    }
    /// Organizaciones, grupos o workspaces donde la cuenta puede crear
    /// repos, además de la suya.
    fn owners(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    /// Versión y capacidades del servidor, para adaptar la app a las
    /// instancias propias.
    fn server_info(&self) -> Result<ServerInfo> {
        Err(HostError::Unsupported)
    }
    /// Relanza los checks fallidos de un PR.
    fn rerun_checks(&self, _repo: &RepoRef, _number: u64) -> Result<()> {
        Err(HostError::Unsupported)
    }
    /// Comentarios de una issue, del más antiguo al más nuevo.
    fn issue_comments(&self, _repo: &RepoRef, _number: u64) -> Result<Vec<Comment>> {
        Err(HostError::Unsupported)
    }
    /// Cambia el título, la descripción o el estado de una issue.
    fn update_issue(&self, _repo: &RepoRef, _number: u64, _update: &IssueUpdate) -> Result<Issue> {
        Err(HostError::Unsupported)
    }
    /// Cambia el título, la descripción o el estado (cerrar o reabrir) de un
    /// PR.
    fn update_pull_request(
        &self,
        _repo: &RepoRef,
        _number: u64,
        _update: &PullUpdate,
    ) -> Result<PullRequest> {
        Err(HostError::Unsupported)
    }
    /// Revisiones de un PR, de la más antigua a la más nueva.
    fn reviews(&self, _repo: &RepoRef, _number: u64) -> Result<Vec<Review>> {
        Err(HostError::Unsupported)
    }
    /// Personas que se pueden mencionar o asignar en el repo.
    fn collaborators(&self, _repo: &RepoRef) -> Result<Vec<User>> {
        Err(HostError::Unsupported)
    }
    /// PRs e issues abiertos de la cuenta en todos sus repos: PRs propios o
    /// con revisión pedida e issues asignadas.
    fn my_items(&self) -> Result<AccountItems> {
        Err(HostError::Unsupported)
    }
    /// Relanza todos los checks del PR, no solo los fallidos.
    fn rerun_all_checks(&self, _repo: &RepoRef, _number: u64) -> Result<()> {
        Err(HostError::Unsupported)
    }
    /// Pasos de un check (los pasos de un job o los jobs de un pipeline).
    fn check_steps(&self, _repo: &RepoRef, _check: &CheckRun) -> Result<Vec<CheckStep>> {
        Err(HostError::Unsupported)
    }
    /// Comentarios de revisión sobre líneas de archivos del PR (de donde
    /// salen las sugerencias de código).
    fn review_comments(&self, _repo: &RepoRef, _number: u64) -> Result<Vec<ReviewComment>> {
        Err(HostError::Unsupported)
    }
    /// Protección y reglas de `branch` (sin regla: todo vacío).
    fn branch_rules(&self, _repo: &RepoRef, _branch: &str) -> Result<BranchRules> {
        Err(HostError::Unsupported)
    }
    /// Emails de la cuenta (verificados cuando el proveedor lo distingue).
    fn emails(&self) -> Result<Vec<String>> {
        Err(HostError::Unsupported)
    }
    /// Sube una clave SSH pública a la cuenta.
    fn add_ssh_key(&self, _title: &str, _public_key: &str) -> Result<()> {
        Err(HostError::Unsupported)
    }
    /// Publica una revisión: aprobar, pedir cambios o solo comentar.
    fn submit_review(
        &self,
        _repo: &RepoRef,
        _number: u64,
        _verdict: ReviewVerdict,
        _body: &str,
    ) -> Result<()> {
        Err(HostError::Unsupported)
    }
}

/// PRs e issues abiertos de una cuenta, con el repo de cada uno.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountItems {
    pub pulls: Vec<(RepoRef, PullRequest)>,
    pub issues: Vec<(RepoRef, Issue)>,
}

impl AccountItems {
    /// Quita los repetidos (un PR propio con revisión pedida a uno mismo).
    pub fn dedup(&mut self) {
        let mut seen = std::collections::HashSet::new();
        self.pulls
            .retain(|(repo, pr)| seen.insert((repo.clone(), pr.number)));
        seen.clear();
        self.issues
            .retain(|(repo, issue)| seen.insert((repo.clone(), issue.number)));
    }
}

/// Veredicto de una revisión de PR.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewVerdict {
    Approve,
    RequestChanges,
    /// Solo un comentario, sin aprobar ni pedir cambios.
    Comment,
}

/// Revisión publicada en un PR.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    pub author: String,
    pub verdict: ReviewVerdict,
    pub body: String,
    /// Segundos desde la época Unix (0 si el proveedor no lo da).
    pub submitted: i64,
    /// Avatar del autor en el proveedor.
    #[serde(default)]
    pub author_avatar: Option<String>,
}

/// Último veredicto de cada revisor, en el orden en que revisaron. Los
/// comentarios no anulan una aprobación ni un pedido de cambios anterior.
pub fn latest_verdicts(reviews: &[Review]) -> Vec<(String, ReviewVerdict)> {
    let mut out: Vec<(String, ReviewVerdict)> = Vec::new();
    for review in reviews {
        match out.iter_mut().find(|(author, _)| *author == review.author) {
            Some(entry) => {
                if review.verdict != ReviewVerdict::Comment {
                    entry.1 = review.verdict;
                }
            }
            None => out.push((review.author.clone(), review.verdict)),
        }
    }
    out
}

/// Cambios de una issue: solo se envían los campos con valor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssueUpdate {
    pub title: Option<String>,
    pub body: Option<String>,
    /// `Some(false)` la cierra; `Some(true)` la reabre.
    pub open: Option<bool>,
    /// Sustituye a los asignados; `Some(vec![])` los quita todos. En
    /// Bitbucket y Azure DevOps solo cuenta el primero.
    pub assignees: Option<Vec<String>>,
}

/// Versión y capacidades del servidor del proveedor.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerInfo {
    /// Versión del servidor; `None` en los servicios en la nube que no la
    /// publican (github.com).
    pub version: Option<String>,
    /// Rasgos detectados (`enterprise`, `forgejo`, `hosted`, `onPremises`…).
    pub features: Vec<String>,
}

/// Cambios de un PR: solo se envían los campos con valor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullUpdate {
    pub title: Option<String>,
    pub body: Option<String>,
    /// `Some(false)` lo cierra sin fusionar; `Some(true)` lo reabre.
    pub open: Option<bool>,
    /// Rama destino.
    pub target_branch: Option<String>,
    pub draft: Option<bool>,
    /// Listas completas: quien no esté se quita.
    pub reviewers: Option<Vec<String>>,
    pub assignees: Option<Vec<String>>,
    pub labels: Option<Vec<String>>,
}

/// Lo que hay que añadir y lo que hay que quitar para pasar de `current` a
/// `wanted`.
pub(crate) fn list_changes(current: &[String], wanted: &[String]) -> (Vec<String>, Vec<String>) {
    let missing = |from: &[String], of: &[String]| -> Vec<String> {
        from.iter()
            .filter(|x| !of.iter().any(|y| y.eq_ignore_ascii_case(x)))
            .cloned()
            .collect()
    };
    (missing(wanted, current), missing(current, wanted))
}

/// Título con el prefijo de borrador del proveedor, o sin ninguno de
/// `prefixes`.
pub(crate) fn draft_title(title: &str, prefixes: &[&str], draft: bool) -> String {
    let mut bare = title.trim();
    while let Some(rest) = prefixes.iter().find_map(|p| {
        bare.get(..p.len())
            .filter(|head| head.eq_ignore_ascii_case(p))
            .map(|_| bare[p.len()..].trim_start())
    }) {
        bare = rest;
    }
    if draft {
        format!("{} {bare}", prefixes[0])
    } else {
        bare.to_owned()
    }
}

/// Cliente del proveedor de `account` con `token`.
pub fn connect(account: &Account, token: &str) -> Arc<dyn Host> {
    match account.kind {
        ProviderKind::GitHub => Arc::new(github::GitHub::new(account, token)),
        ProviderKind::GitLab => Arc::new(gitlab::GitLab::new(account, token)),
        ProviderKind::Bitbucket => Arc::new(bitbucket::Bitbucket::new(account, token)),
        ProviderKind::AzureDevOps => Arc::new(azure::Azure::new(account, token)),
        ProviderKind::Gitea => Arc::new(gitea::Gitea::new(account, token)),
        ProviderKind::BitbucketServer => {
            Arc::new(bitbucket_server::BitbucketServer::new(account, token))
        }
    }
}

/// Si `name` cumple el patrón `pattern`, donde `*` vale cualquier texto
/// (también `/`) y `?` un carácter. Es la forma de los patrones de ramas de
/// Bitbucket y de las listas de emails de Azure DevOps.
pub(crate) fn glob_match(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    // Recorrido con retroceso al último `*`.
    let (mut pi, mut ni) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        match p.get(pi) {
            Some('*') => {
                star = Some((pi, ni));
                pi += 1;
            }
            Some(c) if *c == '?' || *c == n[ni] => {
                pi += 1;
                ni += 1;
            }
            _ => match star {
                Some((sp, sn)) => {
                    pi = sp + 1;
                    ni = sn + 1;
                    star = Some((sp, sn + 1));
                }
                None => return false,
            },
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// Patrones con comodines (`*@empresa.com`, `!*@gmail.com`) como una regla
/// de expresión regular: los positivos permiten y los que empiezan por `!`
/// excluyen. Con ambos se usan solo los positivos (la regla admite una
/// sola condición).
pub(crate) fn wildcard_rule(patterns: &[String]) -> Option<RulePattern> {
    let to_regex = |glob: &str| {
        glob.chars()
            .map(|c| match c {
                '*' => ".*".to_owned(),
                '?' => ".".to_owned(),
                c => regex::escape(&c.to_string()),
            })
            .collect::<String>()
    };
    let (excluded, allowed): (Vec<&str>, Vec<&str>) = patterns
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .partition(|p| p.starts_with('!'));
    let (list, negate) = if allowed.is_empty() {
        (
            excluded
                .iter()
                .map(|p| p.trim_start_matches('!'))
                .collect::<Vec<_>>(),
            true,
        )
    } else {
        (allowed, false)
    };
    if list.is_empty() {
        return None;
    }
    let alternatives: Vec<String> = list.iter().map(|p| to_regex(p)).collect();
    Some(RulePattern {
        operator: PatternOperator::Regex,
        pattern: format!("(?i)^(?:{})$", alternatives.join("|")),
        negate,
    })
}

/// Fecha ISO 8601 de la API en segundos Unix (0 si no se entiende).
pub(crate) fn timestamp(value: Option<&str>) -> i64 {
    value
        .and_then(|s| s.parse::<jiff::Timestamp>().ok())
        .map_or(0, jiff::Timestamp::as_second)
}

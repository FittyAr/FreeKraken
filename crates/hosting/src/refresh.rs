//! Tokens de vida corta (HOST-03): los que entrega el inicio de sesión
//! OAuth de una aplicación con caducidad (GitHub Apps, GitLab, Azure DevOps
//! con Entra ID, Bitbucket Cloud) se guardan con su `refresh_token`, y el
//! cliente los renueva antes de que caduquen o cuando el proveedor los
//! rechaza.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::device::{Grant, refresh_grant};
use crate::{
    Account, AccountItems, BranchRules, CheckRun, CheckStep, Comment, Host, HostError, Issue,
    IssueUpdate, ListState, MergeMethod, NewIssue, NewPullRequest, NewRepo, ProviderKind,
    PullRequest, PullRequestDetail, PullUpdate, RemoteRepo, RepoRef, Result, Review, ReviewComment,
    ReviewVerdict, ServerInfo, Thread, TokenStore, User, connect,
};

/// Margen con el que se renueva un token antes de que caduque.
const EARLY_SECS: i64 = 120;

/// Con qué renovar el token de una cuenta. Va al llavero, junto al token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshInfo {
    pub refresh_token: String,
    /// Segundos Unix en que caduca el token; 0 si no se sabe.
    pub expires_at: i64,
    pub token_url: String,
    pub client_id: String,
    /// Secreto del cliente OAuth, si el proveedor lo exige al renovar
    /// (Bitbucket Cloud).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// Scopes que se repiten al renovar (Entra ID).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl RefreshInfo {
    /// Información de renovación de `grant`, si es de vida corta.
    pub fn from_grant(grant: &Grant, token_url: &str, client_id: &str) -> Option<Self> {
        Some(Self {
            refresh_token: grant.refresh_token.clone()?,
            expires_at: grant.expires_in.map_or(0, |secs| {
                now() + i64::try_from(secs).unwrap_or(i64::MAX / 2)
            }),
            token_url: token_url.to_owned(),
            client_id: client_id.to_owned(),
            client_secret: None,
            scope: None,
        })
    }

    fn expiring(&self) -> bool {
        self.expires_at != 0 && self.expires_at - EARLY_SECS <= now()
    }
}

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// Entrada del llavero con la información de renovación de `account`.
fn refresh_entry(account: &Account) -> Account {
    Account {
        username: format!("{}#refresh", account.username),
        ..account.clone()
    }
}

/// Texto que se guarda como token: los tokens OAuth de GitLab y de Azure
/// DevOps van como Bearer (los personales no) y se marcan con `oauth:`.
pub fn stored_token(kind: ProviderKind, access_token: &str) -> String {
    if matches!(kind, ProviderKind::GitLab | ProviderKind::AzureDevOps) {
        format!("oauth:{access_token}")
    } else {
        access_token.to_owned()
    }
}

/// Guarda (o, con `None`, borra) la información de renovación de `account`.
pub fn save_refresh(
    store: &dyn TokenStore,
    account: &Account,
    info: Option<&RefreshInfo>,
) -> Result<()> {
    let entry = refresh_entry(account);
    match info {
        Some(info) => {
            let text =
                serde_json::to_string(info).map_err(|err| HostError::Parse(err.to_string()))?;
            store.set(&entry, &text)
        }
        None => store.delete(&entry),
    }
}

/// Información de renovación guardada de `account`, si la tiene.
pub fn load_refresh(store: &dyn TokenStore, account: &Account) -> Option<RefreshInfo> {
    let text = store.get(&refresh_entry(account)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Cliente de `account` con el token del llavero que, si el token es de
/// vida corta, lo renueva solo (antes de que caduque o cuando el proveedor
/// lo rechaza) y guarda el nuevo. Sin red hasta la primera llamada.
pub fn connect_stored(account: &Account, store: Arc<dyn TokenStore>) -> Result<Arc<dyn Host>> {
    let token = store.get(account)?;
    let refresh = load_refresh(store.as_ref(), account);
    let inner = connect(account, &token);
    if refresh.is_none() {
        return Ok(inner);
    }
    Ok(Arc::new(Refreshing {
        account: account.clone(),
        store,
        state: Mutex::new((inner, refresh)),
    }))
}

/// Cliente que renueva su token.
struct Refreshing {
    account: Account,
    store: Arc<dyn TokenStore>,
    state: Mutex<(Arc<dyn Host>, Option<RefreshInfo>)>,
}

impl Refreshing {
    /// Renueva el token, lo guarda y cambia el cliente.
    fn renew(&self, info: &RefreshInfo) -> Result<Arc<dyn Host>> {
        let grant = refresh_grant(info)?;
        let token = stored_token(self.account.kind, &grant.access_token);
        self.store.set(&self.account, &token)?;
        // Algunos proveedores no rotan el `refresh_token`: se conserva.
        let next = RefreshInfo::from_grant(&grant, &info.token_url, &info.client_id)
            .map(|fresh| RefreshInfo {
                client_secret: info.client_secret.clone(),
                scope: info.scope.clone(),
                ..fresh
            })
            .or_else(|| {
                Some(RefreshInfo {
                    expires_at: 0,
                    ..info.clone()
                })
            });
        save_refresh(self.store.as_ref(), &self.account, next.as_ref())?;
        let host = connect(&self.account, &token);
        let mut state = self
            .state
            .lock()
            .map_err(|_| HostError::Keyring("bloqueo envenenado".into()))?;
        *state = (host.clone(), next);
        Ok(host)
    }

    /// Hace `call` con un token vigente y, si el proveedor lo rechaza, lo
    /// renueva y lo reintenta una vez.
    fn call<T>(&self, call: impl Fn(&dyn Host) -> Result<T>) -> Result<T> {
        let (host, info) = {
            let state = self
                .state
                .lock()
                .map_err(|_| HostError::Keyring("bloqueo envenenado".into()))?;
            (state.0.clone(), state.1.clone())
        };
        let host = match &info {
            Some(info) if info.expiring() => self.renew(info)?,
            _ => host,
        };
        match (call(host.as_ref()), info) {
            (Err(HostError::Unauthorized), Some(info)) => call(self.renew(&info)?.as_ref()),
            (other, _) => other,
        }
    }
}

impl Host for Refreshing {
    fn kind(&self) -> ProviderKind {
        self.account.kind
    }
    fn current_user(&self) -> Result<User> {
        self.call(|h| h.current_user())
    }
    fn repos(&self) -> Result<Vec<RemoteRepo>> {
        self.call(|h| h.repos())
    }
    fn pull_requests(&self, repo: &RepoRef, state: ListState) -> Result<Vec<PullRequest>> {
        self.call(|h| h.pull_requests(repo, state))
    }
    fn pull_request(&self, repo: &RepoRef, number: u64) -> Result<PullRequestDetail> {
        self.call(|h| h.pull_request(repo, number))
    }
    fn create_pull_request(&self, repo: &RepoRef, new: &NewPullRequest) -> Result<PullRequest> {
        self.call(|h| h.create_pull_request(repo, new))
    }
    fn merge_pull_request(&self, repo: &RepoRef, number: u64, method: MergeMethod) -> Result<()> {
        self.call(|h| h.merge_pull_request(repo, number, method))
    }
    fn issues(&self, repo: &RepoRef, state: ListState) -> Result<Vec<Issue>> {
        self.call(|h| h.issues(repo, state))
    }
    fn create_issue(&self, repo: &RepoRef, new: &NewIssue) -> Result<Issue> {
        self.call(|h| h.create_issue(repo, new))
    }
    fn comment(&self, repo: &RepoRef, thread: Thread, body: &str) -> Result<()> {
        self.call(|h| h.comment(repo, thread, body))
    }
    fn create_repo(&self, new: &NewRepo) -> Result<RemoteRepo> {
        self.call(|h| h.create_repo(new))
    }
    fn fork(&self, repo: &RepoRef) -> Result<RemoteRepo> {
        self.call(|h| h.fork(repo))
    }
    fn forks(&self, repo: &RepoRef) -> Result<Vec<RemoteRepo>> {
        self.call(|h| h.forks(repo))
    }
    fn owners(&self) -> Result<Vec<String>> {
        self.call(|h| h.owners())
    }
    fn server_info(&self) -> Result<ServerInfo> {
        self.call(|h| h.server_info())
    }
    fn rerun_checks(&self, repo: &RepoRef, number: u64) -> Result<()> {
        self.call(|h| h.rerun_checks(repo, number))
    }
    fn rerun_all_checks(&self, repo: &RepoRef, number: u64) -> Result<()> {
        self.call(|h| h.rerun_all_checks(repo, number))
    }
    fn check_steps(&self, repo: &RepoRef, check: &CheckRun) -> Result<Vec<CheckStep>> {
        self.call(|h| h.check_steps(repo, check))
    }
    fn review_comments(&self, repo: &RepoRef, number: u64) -> Result<Vec<ReviewComment>> {
        self.call(|h| h.review_comments(repo, number))
    }
    fn branch_rules(&self, repo: &RepoRef, branch: &str) -> Result<BranchRules> {
        self.call(|h| h.branch_rules(repo, branch))
    }
    fn emails(&self) -> Result<Vec<String>> {
        self.call(|h| h.emails())
    }
    fn add_ssh_key(&self, title: &str, public_key: &str) -> Result<()> {
        self.call(|h| h.add_ssh_key(title, public_key))
    }
    fn issue_comments(&self, repo: &RepoRef, number: u64) -> Result<Vec<Comment>> {
        self.call(|h| h.issue_comments(repo, number))
    }
    fn update_issue(&self, repo: &RepoRef, number: u64, update: &IssueUpdate) -> Result<Issue> {
        self.call(|h| h.update_issue(repo, number, update))
    }
    fn update_pull_request(
        &self,
        repo: &RepoRef,
        number: u64,
        update: &PullUpdate,
    ) -> Result<PullRequest> {
        self.call(|h| h.update_pull_request(repo, number, update))
    }
    fn reviews(&self, repo: &RepoRef, number: u64) -> Result<Vec<Review>> {
        self.call(|h| h.reviews(repo, number))
    }
    fn collaborators(&self, repo: &RepoRef) -> Result<Vec<User>> {
        self.call(|h| h.collaborators(repo))
    }
    fn my_items(&self) -> Result<AccountItems> {
        self.call(|h| h.my_items())
    }
    fn submit_review(
        &self,
        repo: &RepoRef,
        number: u64,
        verdict: ReviewVerdict,
        body: &str,
    ) -> Result<()> {
        self.call(|h| h.submit_review(repo, number, verdict, body))
    }
}

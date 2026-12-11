//! Cuentas de hosting y los PRs e issues del repo activo: estado, carga en
//! segundo plano, secciones del panel izquierdo y diálogo de cuentas.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use freekraken_db::hosting_cache;
use freekraken_hosting::{
    Account, AccountItems, DeviceFlow, DevicePoll, Host, HostError, Issue, ListState, ProviderKind,
    PullFilter, PullRequest, RepoRef, User, WebTarget, connect, parse_remote, web_url,
};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::Repository;
use freekraken_telemetry::ACTIVITY_TARGET;
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputState};
use gpui::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, EntityId,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div, px,
};

use crate::Workspace;

/// Repo del proveedor que corresponde a un repo local.
struct Resolved {
    repo: RepoRef,
    /// Remoto del que salen PRs e issues.
    remote: String,
    account: Option<Account>,
    has_fork_pair: bool,
    fork: Option<(String, RepoRef)>,
}

/// Dato remoto que se carga en segundo plano.
#[derive(Debug, Clone, Default)]
pub(crate) enum Remote<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Remote<T> {
    pub(crate) fn ready(&self) -> Option<&T> {
        match self {
            Remote::Ready(value) => Some(value),
            _ => None,
        }
    }
}

/// PRs e issues de un repo abierto.
pub(crate) struct RepoHosting {
    pub repo: RepoRef,
    /// Remoto del que sale (`origin`).
    pub remote: String,
    pub account: Option<Account>,
    pub prs: Remote<Vec<PullRequest>>,
    pub issues: Remote<Vec<Issue>>,
    pub loaded_at: Option<Instant>,
    /// Hay una recarga en curso. Mientras tanto se siguen mostrando (y
    /// usando) las listas anteriores.
    pub refreshing: bool,
    /// Colaboradores del repo, para sugerir `@`.
    pub people: Vec<User>,
    /// Las listas que se muestran son viejas (de la caché o de antes de un
    /// error): hora (ms) en que se trajeron.
    pub cached_at: Option<i64>,
    /// Hora (ms) de la última carga correcta.
    pub fetched_ms: Option<i64>,
    /// Error de la última actualización mientras se muestran datos
    /// guardados.
    pub offline: Option<String>,
    /// La cuenta no tiene token, el proveedor lo rechazó, le faltan permisos
    /// o la organización exige autorizarlo con SSO: hay que volver a
    /// conectarla (o autorizarla).
    pub auth_error: Option<HostError>,
    /// El proveedor no tiene issues para este repo (gestor desactivado o
    /// sin API): la sección lo explica en vez de quedar vacía.
    pub issues_unsupported: bool,
    /// El repo tiene `upstream` y `origin` en el mismo proveedor: se puede
    /// elegir entre contribuir al original o usar el fork (FORK-02).
    pub has_fork_pair: bool,
    /// Al contribuir al original: remoto y repo del fork, donde se publican
    /// las ramas de los PRs.
    pub fork: Option<(String, RepoRef)>,
}

/// Cuentas que sirven para un repo (con su id) y la que usa.
pub(crate) type AccountChoice = (Vec<(i32, Account)>, Option<Account>);

/// Si el error pide volver a conectar la cuenta.
pub(crate) fn needs_reauth(err: &HostError) -> bool {
    err.needs_reauth()
}

/// Texto del aviso para volver a conectar `user` según `err`.
pub(crate) fn reauth_text(err: &HostError, user: &str, provider: &str) -> String {
    match err {
        HostError::SsoRequired(_) => {
            t_with("accounts.sso", &[("user", user), ("provider", provider)])
        }
        HostError::MissingScopes(scopes) => t_with(
            "accounts.scopes",
            &[("user", user), ("provider", provider), ("scopes", scopes)],
        ),
        _ => t_with("accounts.reauth", &[("user", user), ("provider", provider)]),
    }
}

/// PRs, issues y colaboradores de una recarga, cada uno con su error.
type HostLists = (
    Result<Vec<PullRequest>, HostError>,
    Result<Vec<Issue>, HostError>,
    Result<Vec<User>, HostError>,
);

impl RepoHosting {
    /// Carga lo último que se guardó de `keys` (PRs, issues y personas).
    fn restore(&mut self, db: &freekraken_db::Database, keys: &[String; 3]) {
        let prs = recall::<Vec<PullRequest>>(db, &keys[0]);
        let issues = recall::<Vec<Issue>>(db, &keys[1]);
        if let Some(people) = recall::<Vec<User>>(db, &keys[2]) {
            self.people = people.value;
        }
        self.cached_at = prs.as_ref().map(|c| c.fetched_at_ms);
        self.fetched_ms = self.cached_at;
        if let Some(prs) = prs {
            self.prs = Remote::Ready(prs.value);
            self.issues = issues.map_or(Remote::Ready(Vec::new()), |i| Remote::Ready(i.value));
        }
    }

    /// Aplica el resultado de una recarga.
    fn apply(&mut self, result: Result<HostLists, HostError>) {
        let (prs, issues, people) = match result {
            Ok(lists) => lists,
            Err(err) => (Err(err.clone()), Err(err.clone()), Err(err)),
        };
        self.auth_error = prs.as_ref().err().filter(|e| needs_reauth(e)).cloned();
        if let Ok(people) = people {
            self.people = people;
        }
        match (prs, issues) {
            (Ok(prs), Ok(issues)) => {
                self.prs = Remote::Ready(prs);
                self.issues = Remote::Ready(issues);
                self.cached_at = None;
                self.fetched_ms = Some(freekraken_db::now_ms());
                self.offline = None;
            }
            // Sin conexión con datos guardados: se siguen mostrando
            // con su antigüedad.
            (Err(err), _) | (_, Err(err)) if self.prs.ready().is_some() => {
                self.offline = Some(err.to_string());
                self.cached_at = self.cached_at.or(self.fetched_ms);
            }
            (prs, issues) => {
                self.prs = prs.map_or_else(|e| Remote::Failed(e.to_string()), Remote::Ready);
                self.issues = issues.map_or_else(|e| Remote::Failed(e.to_string()), Remote::Ready);
            }
        }
    }
}

/// PRs e issues de una cuenta en todos sus repos (Launchpad y avisos).
#[derive(Default)]
pub(crate) struct AccountHosting {
    pub items: Remote<AccountItems>,
    /// Los datos que se muestran son viejos: hora (ms) en que se trajeron.
    pub cached_at: Option<i64>,
    /// Hora (ms) de la última carga correcta.
    pub fetched_ms: Option<i64>,
    pub offline: Option<String>,
    pub loaded_at: Option<Instant>,
    pub refreshing: bool,
}

/// A qué se refiere un aviso del sistema, para el diálogo que se abre al
/// hacer clic.
#[derive(Debug, Clone)]
pub(crate) struct NoticeTarget {
    pub account: Account,
    pub repo: RepoRef,
    pub number: u64,
    pub title: String,
    pub web_url: String,
}

/// Clave de la caché de hosting: cuenta, repo (si lo hay) y qué se guarda.
pub(crate) fn cache_key(account: &Account, repo: Option<&RepoRef>, what: &str) -> String {
    match repo {
        Some(repo) => format!(
            "{}|{}/{}|{what}",
            account.key(),
            repo.host,
            repo.full_name()
        ),
        None => format!("{}||{what}", account.key()),
    }
}

/// Guarda en la caché; un fallo solo se anota (la caché es opcional).
pub(crate) fn remember<T: serde::Serialize>(db: &freekraken_db::Database, key: &str, value: &T) {
    if let Err(err) = hosting_cache::put(db, key, value) {
        tracing::warn!(%err, "no se pudo guardar en la caché de hosting");
    }
}

/// Lee de la caché.
pub(crate) fn recall<T: serde::de::DeserializeOwned>(
    db: &freekraken_db::Database,
    key: &str,
) -> Option<hosting_cache::Cached<T>> {
    hosting_cache::get(db, key).unwrap_or_else(|err| {
        tracing::warn!(%err, "no se pudo leer la caché de hosting");
        None
    })
}

/// Estado de las integraciones en la ventana.
#[derive(Default)]
pub(crate) struct HostingState {
    /// Cuentas con su id en la base.
    pub accounts: Vec<(i32, Account)>,
    pub repos: HashMap<EntityId, RepoHosting>,
    /// PR o issue abierto en el panel derecho.
    pub view: Option<crate::pulls::ItemView>,
    /// Grupo de PRs que muestra el panel izquierdo.
    pub pull_group: crate::pull_groups::PullGroup,
    /// PR que se crea en cuanto termine el push de su rama.
    pub pending_pr: Option<(EntityId, freekraken_hosting::NewPullRequest)>,
    /// Operación que sigue a otra cuando esta acaba bien.
    pub next_op: Option<NextOp>,
    /// Vista previa de un PR esperando al fetch de su punta.
    pub preview: Option<crate::pulls::PullPreview>,
    pub launchpad: crate::launchpad::LaunchpadState,
    /// Elementos de cada cuenta, por id de cuenta.
    pub accounts_items: HashMap<i32, AccountHosting>,
    /// Avisos mostrados, por clave.
    pub notices: HashMap<String, NoticeTarget>,
    /// Ya se avisó de que la app sigue abierta al cerrar la ventana.
    pub background_announced: bool,
    /// Estado de CI y de revisión de los PRs.
    pub statuses: crate::pull_status::PullStatuses,
    /// Cuentas sin token (sesión cerrada).
    pub signed_out: std::collections::HashSet<i32>,
    /// Versión y rasgos del servidor de cada cuenta (instancias propias),
    /// ya preparados para mostrar; vacío si no se publican.
    pub servers: HashMap<i32, String>,
    /// Ramas creadas desde una issue, por id de repo en la base (ISS-03).
    pub issue_links: HashMap<i32, crate::issue_links::BranchLinks>,
    /// Repo cuyo commit de sugerencias, al acabar bien, ofrece publicar la
    /// rama.
    pub push_after_suggestions: Option<EntityId>,
    /// Prefijo de las direcciones de avatares de cada servidor de
    /// Bitbucket Data Center con cuenta y la cabecera con que pedirlos (los
    /// sirve solo con sesión).
    pub avatar_auth: Vec<(String, String)>,
}

/// Texto de la versión del servidor: `17.2 · enterprise`. `None` si el
/// proveedor no publica nada (servicios en la nube).
pub(crate) fn server_label(info: &freekraken_hosting::ServerInfo) -> Option<String> {
    let parts: Vec<&str> = info
        .version
        .iter()
        .map(String::as_str)
        .chain(info.features.iter().map(String::as_str))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// Operación encadenada: se lanza cuando la de tipo `after` acaba bien.
pub(crate) struct NextOp {
    pub repo: EntityId,
    pub after: &'static str,
    pub op: freekraken_repo_state::Operation,
}

/// Cuenta de una fila de la base.
fn account_of(row: &freekraken_db::accounts::AccountRow) -> Option<Account> {
    Some(Account {
        kind: ProviderKind::from_id(&row.kind)?,
        host: row.host.clone(),
        username: row.username.clone(),
        api_base: row.api_base.clone(),
    })
}

impl Workspace {
    /// Lee las cuentas de la base.
    pub(crate) fn load_accounts(&mut self) {
        match freekraken_db::accounts::list(&self.services.db) {
            Ok(rows) => {
                self.hosting.accounts = rows
                    .iter()
                    .filter_map(|row| Some((row.id, account_of(row)?)))
                    .collect();
                let tokens = &self.services.tokens;
                self.hosting.signed_out = self
                    .hosting
                    .accounts
                    .iter()
                    .filter(|(_, a)| matches!(tokens.get(a), Err(HostError::MissingToken)))
                    .map(|(id, _)| *id)
                    .collect();
                // Los avatares de Bitbucket Data Center se piden con sesión.
                self.hosting.avatar_auth = self
                    .hosting
                    .accounts
                    .iter()
                    .filter(|(_, a)| a.kind == ProviderKind::BitbucketServer)
                    .filter_map(|(_, a)| freekraken_hosting::avatar_auth(a, &tokens.get(a).ok()?))
                    .collect();
            }
            Err(err) => tracing::warn!(%err, "no se pudieron leer las cuentas"),
        }
    }

    /// Vuelve a leer las cuentas y refresca los repos abiertos.
    pub fn reload_accounts(&mut self, cx: &mut Context<Self>) {
        self.load_accounts();
        self.refresh_hosting(cx);
        cx.notify();
    }

    /// Cuentas conectadas como `(proveedor, usuario)`.
    pub fn account_names(&self) -> Vec<(String, String)> {
        self.hosting
            .accounts
            .iter()
            .map(|(_, a)| (a.kind.id().to_owned(), a.username.clone()))
            .collect()
    }

    /// Cliente para `account` con su token del llavero. Si el token es de
    /// vida corta, el cliente lo renueva solo (HOST-03).
    pub(crate) fn host_for(&self, account: &Account) -> Result<Arc<dyn Host>, HostError> {
        freekraken_hosting::connect_stored(account, self.services.tokens.clone())
    }

    /// Repo del proveedor y cuenta para `repo` (sin red).
    fn resolve_hosting(&self, repo: &Entity<Repository>, cx: &App) -> Option<Resolved> {
        let snapshot = repo.read(cx).snapshot()?.clone();
        let remotes = &snapshot.refs.remotes;
        let accounts = &self.hosting.accounts;
        let known = |host: &str| {
            accounts
                .iter()
                .find(|(_, a)| a.serves_host(host))
                .map(|(_, a)| a.kind)
        };
        let parsed = |remote: &freekraken_git::Remote| {
            let repo_ref = parse_remote(remote.url.as_deref()?, &known)?;
            Some((remote.clone(), repo_ref))
        };
        let named = |name: &str| remotes.iter().find(|r| r.name == name).and_then(parsed);
        let db_id = self
            .tabs
            .iter()
            .find(|t| t.repo == *repo)
            .and_then(|t| t.db_id);
        let origin = named("origin");
        let upstream =
            named("upstream").filter(|(_, r)| origin.as_ref().is_none_or(|(_, o)| o != r));
        let has_fork_pair = matches!(
            (&origin, &upstream),
            (Some((_, o)), Some((_, u))) if o.kind == u.kind && o.host == u.host
        );
        let own = self.fork_mode(db_id) == crate::fork_mode::ForkMode::Own;
        // En un fork se colabora con el original (`upstream`) si hay cuenta
        // para él y no se eligió usar el fork como propio; si no, `origin` o
        // el primer remoto.
        let contributing = upstream
            .clone()
            .filter(|_| !own)
            .filter(|(_, r)| accounts.iter().any(|(_, a)| a.matches(r)));
        let fork = contributing
            .as_ref()
            .and(origin.clone())
            .filter(|_| has_fork_pair)
            .map(|(remote, r)| (remote.name, r));
        let (remote, repo_ref) = contributing
            .or_else(|| origin.clone())
            .or_else(|| remotes.first().and_then(parsed))?;
        let assigned = db_id
            .and_then(|id| freekraken_db::accounts::assigned(&self.services.db, id).ok())
            .flatten();
        let account = accounts
            .iter()
            .find(|(id, a)| Some(*id) == assigned && a.matches(&repo_ref))
            .or_else(|| accounts.iter().find(|(_, a)| a.matches(&repo_ref)))
            .map(|(_, a)| a.clone());
        Some(Resolved {
            repo: repo_ref,
            remote: remote.name.clone(),
            account,
            has_fork_pair,
            fork,
        })
    }

    /// Actualiza los PRs e issues de `repo` si están viejos (o siempre con
    /// `force`).
    #[allow(clippy::too_many_lines, reason = "carga en segundo plano con caché")]
    pub(crate) fn sync_hosting(
        &mut self,
        repo: &Entity<Repository>,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let id = repo.entity_id();
        self.ensure_issue_links(repo);
        self.sync_tracker(repo, force, cx);
        let Some(Resolved {
            repo: repo_ref,
            remote,
            account,
            has_fork_pair,
            fork,
        }) = self.resolve_hosting(repo, cx)
        else {
            self.hosting.repos.remove(&id);
            return;
        };
        let refresh = Duration::from_secs(u64::from(self.settings.hosting.refresh_minutes) * 60);
        let db = self.services.db.clone();
        let entry = self.hosting.repos.entry(id).or_insert_with(|| RepoHosting {
            repo: repo_ref.clone(),
            remote: remote.clone(),
            account: None,
            prs: Remote::Idle,
            issues: Remote::Idle,
            loaded_at: None,
            refreshing: false,
            people: Vec::new(),
            cached_at: None,
            fetched_ms: None,
            offline: None,
            auth_error: None,
            issues_unsupported: false,
            has_fork_pair: false,
            fork: None,
        });
        let changed = entry.repo != repo_ref || entry.account != account;
        let check_account = account.clone();
        entry.repo = repo_ref.clone();
        entry.remote = remote;
        entry.account.clone_from(&account);
        entry.has_fork_pair = has_fork_pair;
        entry.fork = fork;
        let stale = entry
            .loaded_at
            .is_none_or(|at| !refresh.is_zero() && at.elapsed() >= refresh);
        let loading = entry.refreshing;
        self.sync_commit_check(repo, check_account.as_ref(), &repo_ref, cx);
        let Some(entry) = self.hosting.repos.get_mut(&id) else {
            return;
        };
        let Some(account) = account else {
            entry.prs = Remote::Idle;
            entry.issues = Remote::Idle;
            entry.people.clear();
            return;
        };
        let keys = [
            cache_key(&account, Some(&repo_ref), "prs"),
            cache_key(&account, Some(&repo_ref), "issues"),
            cache_key(&account, Some(&repo_ref), "people"),
        ];
        // Sin datos todavía: lo último que se guardó, mientras llega lo
        // nuevo (o si no hay conexión).
        if changed || entry.prs.ready().is_none() {
            entry.restore(&db, &keys);
        }
        if loading || !(force || changed || stale) {
            return;
        }
        // Las listas ya cargadas se conservan durante la recarga: así los
        // botones del PR o la issue abiertos siguen encontrándolos.
        if changed || entry.prs.ready().is_none() {
            entry.prs = Remote::Loading;
        }
        if changed || entry.issues.ready().is_none() {
            entry.issues = Remote::Loading;
        }
        entry.refreshing = true;
        entry.loaded_at = Some(Instant::now());
        let host = self.host_for(&account);
        let task = cx.background_spawn(async move {
            let host = host?;
            let prs = host.pull_requests(&repo_ref, ListState::Open);
            let issues = host.issues(&repo_ref, ListState::Open);
            let unsupported = matches!(issues, Err(HostError::Unsupported));
            let issues = if unsupported { Ok(Vec::new()) } else { issues };
            let people = host.collaborators(&repo_ref);
            if let (Ok(prs), Ok(issues)) = (&prs, &issues) {
                remember(&db, &keys[0], prs);
                remember(&db, &keys[1], issues);
            }
            if let Ok(people) = &people {
                remember(&db, &keys[2], people);
            }
            Ok::<_, HostError>(((prs, issues, people), unsupported))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(entry) = this.hosting.repos.get_mut(&id) else {
                    return;
                };
                entry.refreshing = false;
                let result = result.map(|(lists, unsupported)| {
                    entry.issues_unsupported = unsupported;
                    lists
                });
                entry.apply(result);
                this.refresh_pull_statuses(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Dirección de `target` en la web del proveedor del remoto `remote`
    /// del repo activo (sin remoto: `origin` o el del hosting), con el
    /// nombre del proveedor. `None` si el remoto no es de un proveedor
    /// conocido.
    pub(crate) fn provider_url(
        &self,
        remote: Option<&str>,
        target: WebTarget,
        cx: &App,
    ) -> Option<(String, &'static str)> {
        let tab = self.active_tab()?;
        let snapshot = tab.repo.read(cx).snapshot()?;
        let remotes = &snapshot.refs.remotes;
        let found = match remote {
            Some(name) => remotes.iter().find(|r| r.name == name),
            None => remotes.iter().find(|r| r.name == "origin").or_else(|| {
                let name = self.active_hosting()?.remote.as_str();
                remotes.iter().find(|r| r.name == name)
            }),
        }?;
        let accounts = &self.hosting.accounts;
        let known = |host: &str| {
            accounts
                .iter()
                .find(|(_, a)| a.serves_host(host))
                .map(|(_, a)| a.kind)
        };
        let url = found.url.as_deref()?;
        let repo = parse_remote(url, &known)?;
        // Servidores bajo una ruta de contexto (Bitbucket Data Center).
        let account = accounts.iter().map(|(_, a)| a).find(|a| a.matches(&repo));
        let root = freekraken_hosting::web_root(&repo, account, Some(url));
        Some((
            freekraken_hosting::web_url_in(root.as_deref(), &repo, target),
            repo.kind.name(),
        ))
    }

    /// Proveedor de la URL de un remoto (también de hosts propios con
    /// cuenta).
    pub(crate) fn remote_provider(&self, url: Option<&str>) -> Option<ProviderKind> {
        let accounts = &self.hosting.accounts;
        let known = |host: &str| {
            accounts
                .iter()
                .find(|(_, a)| a.serves_host(host))
                .map(|(_, a)| a.kind)
        };
        parse_remote(url?, &known).map(|r| r.kind)
    }

    /// Remoto y rama de un upstream (`origin/tema/x` → `origin`, `tema/x`).
    pub(crate) fn split_upstream<'a>(
        &self,
        upstream: &'a str,
        cx: &App,
    ) -> Option<(String, &'a str)> {
        let snapshot = self.active_tab()?.repo.read(cx).snapshot()?;
        snapshot.refs.remotes.iter().find_map(|r| {
            let branch = upstream.strip_prefix(r.name.as_str())?.strip_prefix('/')?;
            Some((r.name.clone(), branch))
        })
    }

    /// PRs e issues del repo activo.
    pub(crate) fn active_hosting(&self) -> Option<&RepoHosting> {
        let tab = self.active_tab()?;
        self.hosting.repos.get(&tab.repo.entity_id())
    }

    /// Vuelve a pedir los datos de todos los repos abiertos y de las
    /// cuentas.
    pub(crate) fn refresh_hosting(&mut self, cx: &mut Context<Self>) {
        let repos: Vec<Entity<Repository>> = self.tabs.iter().map(|t| t.repo.clone()).collect();
        for repo in repos {
            self.sync_hosting(&repo, true, cx);
        }
        self.sync_account_items(true, cx);
    }

    // ── Panel izquierdo ────────────────────────────────────────────────────

    /// Secciones de pull requests e issues.
    #[allow(clippy::too_many_lines, reason = "vista declarativa")]
    pub(crate) fn hosting_sections(
        &self,
        filter: &str,
        rows: &mut crate::left_sections::PanelRows,
        cx: &mut Context<Self>,
    ) {
        let Some(hosting) = self.active_hosting() else {
            return;
        };
        let me = hosting.account.as_ref().map(|a| a.username.as_str());
        let typed = filter;
        let filter = PullFilter::parse(filter, me);
        // Los grupos solo afectan a los PRs; las issues siguen el filtro.
        let pull_filter = self.hosting.pull_group.narrow(filter.clone(), me);
        if hosting.account.is_none() {
            if !filter.is_empty() {
                return;
            }
            let (expanded, header) = self.section_header("pulls", "left.pulls", 0, cx);
            rows.header("pulls", header);
            if expanded {
                rows.push(
                    hint_row(
                        "connect-account",
                        t_with("hosting.connect", &[("provider", hosting.repo.kind.name())]),
                        cx,
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.open_accounts(window, cx)))
                    .into_any_element(),
                );
            }
            return;
        }
        let pulls: Vec<&PullRequest> = hosting
            .prs
            .ready()
            .map_or_default(|prs| prs.iter().filter(|p| pull_filter.matches_pull(p)).collect());
        let issues: Vec<&Issue> = hosting
            .issues
            .ready()
            .map_or_default(|list| list.iter().filter(|i| filter.matches_issue(i)).collect());
        let (expanded, header) = self.section_header("pulls", "left.pulls", pulls.len(), cx);
        rows.header("pulls", header);
        if expanded && let Some(err) = &hosting.auth_error {
            let user = hosting.account.as_ref().map_or("", |a| a.username.as_str());
            // Con SSO se autoriza el token en la web; si no, se vuelve a
            // conectar la cuenta.
            let sso = match err {
                HostError::SsoRequired(url) => url.clone(),
                _ => None,
            };
            rows.push(
                hint_row(
                    "pulls-reauth",
                    reauth_text(err, user, hosting.repo.kind.name()),
                    cx,
                )
                .text_color(cx.theme().danger)
                .on_click(cx.listener(move |this, _, window, cx| match &sso {
                    Some(url) => cx.open_url(url),
                    None => this.open_accounts(window, cx),
                }))
                .into_any_element(),
            );
        }
        if expanded && hosting.prs.ready().is_some() {
            rows.push(self.pull_groups_row(typed, cx));
        }
        if expanded && let Some(row) = self.account_choice_row(cx) {
            rows.push(row);
        }
        if expanded && let Some(row) = self.fork_choice_row(cx) {
            rows.push(row);
        }
        if expanded && let Some(row) = self.prune_pulls_row(cx) {
            rows.push(row);
        }
        if expanded
            && let Some(text) = stored_data_hint(hosting.cached_at, hosting.offline.as_deref())
        {
            rows.push(
                hint_row("pulls-cached", text, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_hosting(cx)))
                    .into_any_element(),
            );
        }
        if expanded {
            match &hosting.prs {
                Remote::Loading | Remote::Idle => {
                    rows.push(hint_row("pulls-loading", t("right.loading"), cx).into_any_element());
                }
                Remote::Failed(err) => {
                    rows.push(hint_row("pulls-error", err.clone(), cx).into_any_element());
                }
                Remote::Ready(_) => {
                    for pr in pulls {
                        rows.push(self.pull_row(pr, cx));
                    }
                }
            }
        }
        let (expanded, header) = self.section_header("issues", "left.issues", issues.len(), cx);
        rows.header("issues", header);
        if expanded && hosting.issues_unsupported {
            rows.push(
                hint_row(
                    "issues-unsupported",
                    t_with(
                        "issues.unsupported",
                        &[("provider", hosting.repo.kind.name())],
                    ),
                    cx,
                )
                .into_any_element(),
            );
            // Sin issues en el proveedor: se puede usar Jira o Trello.
            let has_tracker = self
                .active_tab()
                .and_then(|tab| self.trackers.repos.get(&tab.repo.entity_id()))
                .is_some_and(Option::is_some);
            if !has_tracker {
                rows.push(
                    hint_row("issues-tracker", t("trackers.connect"), cx)
                        .text_color(cx.theme().link)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_tracker_form(window, cx)),
                        )
                        .into_any_element(),
                );
            }
        } else if expanded {
            match &hosting.issues {
                Remote::Failed(err) => {
                    rows.push(hint_row("issues-error", err.clone(), cx).into_any_element());
                }
                Remote::Ready(_) => {
                    for issue in issues {
                        rows.push(self.issue_row(issue, cx));
                    }
                }
                _ => {}
            }
        }
    }

    fn pull_row(&self, pr: &PullRequest, cx: &mut Context<Self>) -> AnyElement {
        let number = pr.number;
        let url = pr.web_url.clone();
        let view = cx.entity();
        let avatar = self.provider_avatar(pr.author_avatar.as_deref(), cx);
        let status = self
            .active_hosting()
            .and_then(|h| self.pull_status(&h.repo, number));
        // Al pasar el ratón: ramas, etiquetas, revisores y checks (LEFT-09).
        let mut meta = preview_meta(
            &format!("{} → {}", pr.source_branch, pr.target_branch),
            &pr.labels,
        );
        if !pr.reviewers.is_empty() {
            meta.push('\n');
            meta.push_str(&t_with(
                "left.reviewers",
                &[("names", &pr.reviewers.join(", "))],
            ));
        }
        if let Some(checks) = status.and_then(|s| s.checks) {
            meta.push('\n');
            meta.push_str(&t(crate::pull_status::checks_icon(checks).1));
        }
        let status = crate::launchpad::status_cell(
            usize::try_from(number).unwrap_or_default(),
            status,
            cx.theme(),
        );
        item_row(
            SharedString::from(format!("pr-{number}")),
            if pr.draft {
                IconName::GitPullRequestArrow
            } else {
                IconName::GitMerge
            },
            format!("#{number}"),
            &pr.title,
            Some(pr.author.clone()),
            avatar,
            cx,
        )
        .child(status)
        .tooltip(preview_tooltip(pr.title.clone(), meta, &pr.body))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_pull(number, window, cx);
        }))
        .context_menu(move |menu, _, _| {
            let (checkout, worktree, preview, url, copy) = (
                view.clone(),
                view.clone(),
                view.clone(),
                url.clone(),
                url.clone(),
            );
            menu.item(
                PopupMenuItem::new(t("pulls.checkout")).on_click(move |_, _, cx| {
                    checkout.update(cx, |this, cx| this.checkout_pull(number, false, cx));
                }),
            )
            .item(
                PopupMenuItem::new(t("pulls.checkout_worktree")).on_click(move |_, _, cx| {
                    worktree.update(cx, |this, cx| this.checkout_pull(number, true, cx));
                }),
            )
            .item(
                PopupMenuItem::new(t("pulls.preview")).on_click(move |_, _, cx| {
                    preview.update(cx, |this, cx| this.preview_pull(number, cx));
                }),
            )
            .separator()
            .item(
                PopupMenuItem::new(t("hosting.open_web"))
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            )
            .item(
                PopupMenuItem::new(t("hosting.copy_url")).on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                }),
            )
        })
        .into_any_element()
    }

    fn issue_row(&self, issue: &Issue, cx: &mut Context<Self>) -> AnyElement {
        let number = issue.number;
        let url = issue.web_url.clone();
        let view = cx.entity();
        let avatar = self.provider_avatar(issue.author_avatar.as_deref(), cx);
        let new_issue = self
            .active_hosting()
            .map(|h| (web_url(&h.repo, WebTarget::NewIssue), h.repo.kind.name()));
        item_row(
            SharedString::from(format!("issue-{number}")),
            IconName::CircleAlert,
            format!("#{number}"),
            &issue.title,
            None,
            avatar,
            cx,
        )
        .tooltip(preview_tooltip(
            issue.title.clone(),
            preview_meta(&issue.author, &issue.labels),
            &issue.body,
        ))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_issue(number, window, cx);
        }))
        .context_menu(move |menu, _, _| {
            let (branch, url) = (view.clone(), url.clone());
            let menu = menu
                .item(PopupMenuItem::new(t("issues.create_branch")).on_click(
                    move |_, window, cx| {
                        branch.update(cx, |this, cx| this.branch_from_issue(number, window, cx));
                    },
                ))
                .item(
                    PopupMenuItem::new(t("hosting.open_web"))
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                );
            match new_issue.clone() {
                Some((new_url, provider)) => menu.separator().item(
                    PopupMenuItem::new(t_with("issues.new_on_provider", &[("provider", provider)]))
                        .on_click(move |_, _, cx| cx.open_url(&new_url)),
                ),
                None => menu,
            }
        })
        .into_any_element()
    }

    /// Carga en el diálogo de clonado los repos de todas las cuentas.
    pub(crate) fn load_account_repos(
        &self,
        form: &Entity<crate::repo_tools::CloneForm>,
        cx: &mut Context<Self>,
    ) {
        let hosts: Vec<Arc<dyn Host>> = self
            .hosting
            .accounts
            .iter()
            .filter_map(|(_, account)| self.host_for(account).ok())
            .collect();
        if hosts.is_empty() {
            return;
        }
        form.update(cx, |form, _| form.repos = Remote::Loading);
        let task = cx.background_spawn(async move {
            let mut all = Vec::new();
            let mut error = None;
            for host in hosts {
                match host.repos() {
                    Ok(repos) => all.extend(repos),
                    Err(err) => error = Some(err.to_string()),
                }
            }
            all.sort_by(|a, b| a.full_name.cmp(&b.full_name));
            match error {
                Some(err) if all.is_empty() => Remote::Failed(err),
                _ => Remote::Ready(all),
            }
        });
        let form = form.downgrade();
        cx.spawn(async move |_, cx| {
            let repos = task.await;
            let _ = form.update(cx, |form, cx| {
                form.repos = repos;
                cx.notify();
            });
        })
        .detach();
    }

    /// Diálogo para publicar el repo activo (sin remotos) en una cuenta.
    pub(crate) fn open_publish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        if self.hosting.accounts.is_empty() {
            self.open_accounts(window, cx);
            return;
        }
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let repo = tab.repo.clone();
        let name = repo
            .read(cx)
            .path()
            .file_name()
            .map_or_default(|n| n.to_string_lossy().into_owned());
        let described = repo.read(cx).git().description().unwrap_or_default();
        let accounts = self.hosting.accounts.clone();
        let hosts: Vec<Option<Arc<dyn Host>>> = accounts
            .iter()
            .map(|(_, account)| self.host_for(account).ok())
            .collect();
        let form = cx.new(|cx| PublishForm::new(accounts, &name, described, window, cx));
        // Dónde más puede crearlo cada cuenta (organizaciones, grupos…).
        let owners = cx.background_spawn(async move {
            hosts
                .iter()
                .map(|host| {
                    host.as_ref()
                        .and_then(|h| h.owners().ok())
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
        });
        let weak = form.downgrade();
        cx.spawn(async move |_, cx| {
            let owners = owners.await;
            let _ = weak.update(cx, |form, cx| {
                form.owners = owners;
                cx.notify();
            });
        })
        .detach();
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let publish = {
                let (this, form, repo) = (this.clone(), form.clone(), repo.clone());
                Button::new("publish-start")
                    .primary()
                    .label(t("publish.start"))
                    .on_click(move |_, window, cx| {
                        let (account, new) = form.read(cx).values(cx);
                        if new.name.is_empty() {
                            return;
                        }
                        let _ = this.update(cx, |this, cx| {
                            this.publish(&repo, &account, new, window, cx);
                        });
                        window.close_dialog(cx);
                    })
            };
            dialog
                .title(t("publish.title"))
                .w(px(480.))
                .child(form.clone())
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("publish-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(publish),
                )
        });
    }

    /// Crea el repo en el proveedor, lo añade como `origin` y publica la
    /// rama actual.
    fn publish(
        &mut self,
        repo: &Entity<Repository>,
        account: &Account,
        new: freekraken_hosting::NewRepo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host = self.host_for(account);
        let task = cx.background_spawn(async move { host?.create_repo(&new) });
        let branch = self.current_branch(cx);
        let repo = repo.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(created) => {
                    tracing::info!(
                        target: ACTIVITY_TARGET,
                        "{}",
                        t_with("publish.done", &[("name", &created.full_name)])
                    );
                    if let Some(branch) = branch {
                        this.hosting.next_op = Some(NextOp {
                            repo: repo.entity_id(),
                            after: "add_remote",
                            op: freekraken_repo_state::Operation::Push(
                                freekraken_git_cli::PushOptions {
                                    remote: "origin".into(),
                                    branch,
                                    remote_branch: None,
                                    set_upstream: true,
                                    force_with_lease: false,
                                    follow_tags: false,
                                },
                            ),
                        });
                    }
                    this.run_on(
                        &repo,
                        freekraken_repo_state::Operation::AddRemote {
                            name: "origin".into(),
                            url: created.clone_url,
                        },
                        cx,
                    );
                }
                Err(err) => crate::view::notify_error(window, err.to_string(), cx),
            });
        })
        .detach();
    }

    /// Hace un fork del repo activo y lo añade como remoto con el nombre
    /// del usuario.
    pub(crate) fn fork_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.clone();
        let Some(hosting) = self.active_hosting() else {
            return;
        };
        let Some(account) = hosting.account.clone() else {
            self.open_accounts(window, cx);
            return;
        };
        let target = hosting.repo.clone();
        // Como es habitual: el fork pasa a `origin` y el original a
        // `upstream`, salvo que el repo ya tenga un `upstream` o no salga de
        // `origin` (entonces el fork se añade con el nombre del usuario).
        let has_upstream = repo
            .read(cx)
            .snapshot()
            .is_some_and(|s| s.refs.remotes.iter().any(|r| r.name == "upstream"));
        let swap = hosting.remote == "origin" && !has_upstream;
        let host = self.host_for(&account);
        let task = cx.background_spawn(async move { host?.fork(&target) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(fork) => {
                    tracing::info!(
                        target: ACTIVITY_TARGET,
                        "{}",
                        t_with("fork.done", &[("name", &fork.full_name)])
                    );
                    let op = if swap {
                        freekraken_repo_state::Operation::UseFork {
                            url: fork.clone_url,
                        }
                    } else {
                        freekraken_repo_state::Operation::AddRemote {
                            name: account.username.clone(),
                            url: fork.clone_url,
                        }
                    };
                    this.run_on(&repo, op, cx);
                }
                Err(err) => crate::view::notify_error(window, err.to_string(), cx),
            });
        })
        .detach();
    }

    /// Lanza `op` en `repo` (aunque no sea la pestaña activa).
    #[allow(clippy::unused_self, reason = "simétrico con run_operation")]
    pub(crate) fn run_on(
        &mut self,
        repo: &Entity<Repository>,
        op: freekraken_repo_state::Operation,
        cx: &mut Context<Self>,
    ) {
        repo.update(cx, |repo, cx| repo.run(op, cx));
    }

    // ── Cuentas ────────────────────────────────────────────────────────────

    /// Diálogo de cuentas: lista, alta con token o en el navegador.
    pub fn open_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let workspace = cx.entity().downgrade();
        let clients = OAuthClients::from_settings(&self.settings.hosting);
        let suggested = self.active_hosting().map(|h| h.repo.clone());
        self.load_server_info(cx);
        let form = cx.new(|cx| AccountsForm::new(workspace, clients, suggested, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(t("accounts.title"))
                .w(px(620.))
                .child(form.clone())
        });
    }

    /// Pide en segundo plano la versión del servidor de cada cuenta con
    /// sesión que aún no la tenga.
    fn load_server_info(&mut self, cx: &mut Context<Self>) {
        let pending: Vec<(i32, Account)> = self
            .hosting
            .accounts
            .iter()
            .filter(|(id, _)| {
                !self.hosting.servers.contains_key(id) && !self.hosting.signed_out.contains(id)
            })
            .cloned()
            .collect();
        for (id, account) in pending {
            let Ok(host) = self.host_for(&account) else {
                continue;
            };
            // Marca la cuenta para no repetir la consulta mientras llega.
            self.hosting.servers.insert(id, String::new());
            let task = cx.background_spawn(async move { host.server_info() });
            cx.spawn(async move |this, cx| {
                let info = task.await;
                let _ = this.update(cx, |this, cx| {
                    let label = info.ok().as_ref().and_then(server_label);
                    this.hosting.servers.insert(id, label.unwrap_or_default());
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// Guarda una cuenta validada y su token.
    pub(crate) fn add_account(
        &mut self,
        account: &Account,
        token: &str,
        refresh: Option<&freekraken_hosting::RefreshInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = self.services.tokens.set(account, token) {
            crate::view::notify_error(window, err.to_string(), cx);
            return;
        }
        // Un token personal nuevo sustituye al de vida corta: sin renovación.
        if let Err(err) =
            freekraken_hosting::save_refresh(self.services.tokens.as_ref(), account, refresh)
        {
            tracing::warn!(%err, "no se pudo guardar la renovación del token");
        }
        let saved = freekraken_db::accounts::add(
            &self.services.db,
            account.kind.id(),
            &account.host,
            &account.username,
            account.api_base.as_deref(),
        );
        if let Err(err) = saved {
            crate::view::notify_error(window, err.to_string(), cx);
            return;
        }
        tracing::info!(
            target: ACTIVITY_TARGET,
            "{}",
            t_with(
                "accounts.added",
                &[("provider", account.kind.name()), ("user", &account.username)]
            )
        );
        self.load_accounts();
        self.refresh_hosting(cx);
        cx.notify();
    }

    /// Cuentas que sirven para el repo activo, con la que se usa.
    pub(crate) fn matching_accounts(&self) -> Option<AccountChoice> {
        let hosting = self.active_hosting()?;
        let matching = self
            .hosting
            .accounts
            .iter()
            .filter(|(_, a)| a.matches(&hosting.repo))
            .cloned()
            .collect();
        Some((matching, hosting.account.clone()))
    }

    /// Fila con la cuenta del repo y un menú para elegir otra, si hay
    /// varias que sirven.
    fn account_choice_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (matching, current) = self.matching_accounts()?;
        if matching.len() < 2 {
            return None;
        }
        let view = cx.entity();
        let label = current.as_ref().map_or_default(|a| a.username.clone());
        Some(
            h_flex()
                .id("account-choice")
                .px_3()
                .gap_1()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(t("accounts.for_repo"))
                .child(
                    Button::new("account-choice-menu")
                        .xsmall()
                        .ghost()
                        .label(label)
                        .dropdown_menu(move |mut menu, _, _| {
                            for (id, account) in &matching {
                                let (id, view) = (*id, view.clone());
                                menu = menu.item(
                                    PopupMenuItem::new(format!(
                                        "{} · {}",
                                        account.username, account.host
                                    ))
                                    .checked(current.as_ref() == Some(account))
                                    .on_click(
                                        move |_, _, cx| {
                                            view.update(cx, |this, cx| this.assign_account(id, cx));
                                        },
                                    ),
                                );
                            }
                            menu
                        }),
                )
                .into_any_element(),
        )
    }

    /// Usa la cuenta `id` para el repo activo (se recuerda por repo).
    pub(crate) fn assign_account(&mut self, id: i32, cx: &mut Context<Self>) {
        self.assign_account_choice(Some(id), cx);
    }

    /// Usa la cuenta `id` para el repo activo, o con `None` la que sirva
    /// (la primera de ese proveedor).
    pub(crate) fn assign_account_choice(&mut self, id: Option<i32>, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let (repo, db_id) = (tab.repo.clone(), tab.db_id);
        if let Some(db_id) = db_id
            && let Err(err) = freekraken_db::accounts::assign(&self.services.db, db_id, id)
        {
            tracing::warn!(%err, "no se pudo asignar la cuenta al repo");
        }
        self.sync_hosting(&repo, true, cx);
        cx.notify();
    }

    /// Cierra la sesión de una cuenta: borra su token y lo guardado de ella,
    /// pero conserva la cuenta y los repos que la tienen asignada, para
    /// volver a iniciarla con otro token.
    pub(crate) fn sign_out_account(&mut self, id: i32, cx: &mut Context<Self>) {
        if let Some((_, account)) = self.hosting.accounts.iter().find(|(i, _)| *i == id) {
            if let Err(err) = self.services.tokens.delete(account) {
                tracing::warn!(%err, "no se pudo borrar el token");
            }
            let _ = freekraken_hosting::save_refresh(self.services.tokens.as_ref(), account, None);
            let prefix = format!("{}|", account.key());
            if let Err(err) = hosting_cache::forget(&self.services.db, &prefix) {
                tracing::warn!(%err, "no se pudo vaciar la caché de la cuenta");
            }
        }
        self.hosting.accounts_items.remove(&id);
        self.load_accounts();
        self.refresh_hosting(cx);
        cx.notify();
    }

    pub(crate) fn remove_account(&mut self, id: i32, cx: &mut Context<Self>) {
        if let Some((_, account)) = self.hosting.accounts.iter().find(|(i, _)| *i == id) {
            let _ = self.services.tokens.delete(account);
            let _ = freekraken_hosting::save_refresh(self.services.tokens.as_ref(), account, None);
            // Lo guardado de la cuenta no debe sobrevivirla: tampoco su
            // identidad, que sin la cuenta ya no se podría quitar de aquí.
            self.forget_account_identity(account);
            let prefix = format!("{}|", account.key());
            if let Err(err) = hosting_cache::forget(&self.services.db, &prefix) {
                tracing::warn!(%err, "no se pudo vaciar la caché de la cuenta");
            }
        }
        if let Err(err) = freekraken_db::accounts::remove(&self.services.db, id) {
            tracing::warn!(%err, "no se pudo quitar la cuenta");
        }
        self.load_accounts();
        self.refresh_hosting(cx);
        cx.notify();
    }
}

/// El servidor respondió en http a una conexión https: pasa con servidores
/// propios sin TLS cuando no se indicó la URL de la API.
fn speaks_plain_http(err: &freekraken_hosting::HostError) -> bool {
    matches!(err, freekraken_hosting::HostError::Network(message)
        if message.contains("InvalidContentType") || message.contains("wrong version number"))
}

/// Fila de aviso dentro de una sección.
pub(crate) fn hint_row(id: &'static str, text: String, cx: &App) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_3()
        .py_1()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .cursor_pointer()
        .child(text)
}

/// Texto que avisa de que se muestran datos guardados, con su antigüedad.
pub(crate) fn stored_data_hint(cached_at: Option<i64>, offline: Option<&str>) -> Option<String> {
    let cached_at = cached_at?;
    let age = freekraken_graph_view::format::relative_time(
        cached_at / 1000,
        freekraken_db::now_ms() / 1000,
    );
    Some(match offline {
        Some(error) => t_with("hosting.offline", &[("age", &age), ("error", error)]),
        None => t_with("hosting.cached", &[("age", &age)]),
    })
}

/// Siglas del proveedor para su insignia: no se usan logotipos de marca.
pub(crate) fn provider_initials(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::GitHub => "GH",
        ProviderKind::GitLab => "GL",
        ProviderKind::Bitbucket => "BB",
        ProviderKind::AzureDevOps => "AZ",
        ProviderKind::Gitea => "GT",
        ProviderKind::BitbucketServer => "BD",
    }
}

/// Logotipo del proveedor entre los assets de la app (Simple Icons). Azure
/// DevOps no tiene: se muestran sus iniciales.
pub(crate) fn provider_logo(kind: ProviderKind) -> Option<SharedString> {
    let name = match kind {
        ProviderKind::GitHub => "github",
        ProviderKind::GitLab => "gitlab",
        ProviderKind::Bitbucket | ProviderKind::BitbucketServer => "bitbucket",
        ProviderKind::Gitea => "gitea",
        ProviderKind::AzureDevOps => return None,
    };
    freekraken_ui::logo_path(name)
}

/// Insignia del proveedor de un remoto (HOST-05): su logotipo o, sin él,
/// sus iniciales, con su nombre al pasar el ratón.
pub(crate) fn provider_badge(id: SharedString, kind: ProviderKind, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let badge = div()
        .id(id)
        .flex_shrink_0()
        .text_color(theme.muted_foreground)
        .tooltip(move |window, cx| {
            gpui::component::tooltip::Tooltip::new(kind.name()).build(window, cx)
        });
    match provider_logo(kind) {
        Some(logo) => badge
            .child(
                gpui::svg()
                    .path(logo)
                    .size(px(12.))
                    .text_color(theme.muted_foreground),
            )
            .into_any_element(),
        None => badge
            .px_1()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .text_size(px(9.))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .child(provider_initials(kind))
            .into_any_element(),
    }
}

/// Avatar redondo del proveedor o, sin él, el icono.
pub(crate) fn avatar_or_icon(
    avatar: Option<Arc<gpui::Image>>,
    icon: IconName,
    size: gpui::Pixels,
    cx: &App,
) -> AnyElement {
    match avatar {
        Some(image) => gpui::StyledImage::object_fit(
            gpui::img(image).size(size).flex_shrink_0().rounded_full(),
            gpui::ObjectFit::Cover,
        )
        .into_any_element(),
        None => Icon::new(icon)
            .xsmall()
            .text_color(cx.theme().muted_foreground)
            .into_any_element(),
    }
}

/// Fila de un PR o issue.
pub(crate) fn item_row(
    id: SharedString,
    icon: IconName,
    reference: String,
    title: &str,
    detail: Option<String>,
    avatar: Option<Arc<gpui::Image>>,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .h(px(24.))
        .pl(px(22.))
        .pr_2()
        .gap_1p5()
        .text_sm()
        .cursor_pointer()
        .hover(|s| s.bg(theme.list_hover))
        .child(Icon::new(icon).xsmall().text_color(theme.muted_foreground))
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(reference),
        )
        .when_some(avatar, |this, image| {
            this.child(avatar_or_icon(Some(image), icon, px(14.), cx))
        })
        .child(div().flex_1().min_w_0().truncate().child(title.to_owned()))
        .when_some(detail, |this, detail| {
            this.child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(detail),
            )
        })
}

/// Vista previa de un PR o una issue al pasar el ratón (ISS-01): título,
/// autor y etiquetas, y el principio de la descripción.
pub(crate) fn preview_tooltip(
    title: String,
    meta: String,
    body: &str,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    const MAX: usize = 400;
    let body = body.trim();
    let excerpt = match body.char_indices().nth(MAX) {
        Some((at, _)) => format!("{}…", &body[..at]),
        None => body.to_owned(),
    };
    move |window, cx| {
        let (title, meta, excerpt) = (title.clone(), meta.clone(), excerpt.clone());
        gpui::component::tooltip::Tooltip::element(move |_, cx| {
            let theme = cx.theme();
            v_flex()
                .max_w(px(380.))
                .py_1()
                .gap_1()
                .child(
                    div()
                        .whitespace_normal()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(title.clone()),
                )
                .when(!meta.is_empty(), |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(meta.clone()),
                    )
                })
                .when(!excerpt.is_empty(), |this| {
                    this.child(div().text_xs().whitespace_normal().child(excerpt.clone()))
                })
        })
        .build(window, cx)
    }
}

/// Autor y etiquetas para la vista previa.
pub(crate) fn preview_meta(author: &str, labels: &[String]) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if !author.is_empty() {
        parts.push(author);
    }
    parts.extend(labels.iter().map(String::as_str));
    parts.join(" · ")
}

/// Aplicaciones OAuth configuradas para iniciar sesión en el navegador.
#[derive(Clone, Default)]
pub(crate) struct OAuthClients {
    github: Option<String>,
    gitlab: Option<String>,
    /// Aplicación de Microsoft Entra ID (Azure DevOps).
    azure: Option<String>,
    /// «Consumer» de Bitbucket Cloud con su secreto.
    bitbucket: Option<(String, Option<String>)>,
}

impl OAuthClients {
    fn from_settings(settings: &freekraken_settings::HostingSettings) -> Self {
        let id = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        Self {
            github: id(&settings.github_client_id),
            gitlab: id(&settings.gitlab_client_id),
            azure: id(&settings.azure_client_id),
            bitbucket: id(&settings.bitbucket_client_id)
                .map(|client| (client, id(&settings.bitbucket_client_secret))),
        }
    }
}

/// Tiempo máximo para autorizar en el navegador con el flujo de código.
const BROWSER_LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

/// Formulario de cuentas.
pub(crate) struct AccountsForm {
    workspace: WeakEntity<Workspace>,
    kind: ProviderKind,
    host: Entity<InputState>,
    token: Entity<InputState>,
    /// Organización (Azure DevOps) o usuario (Bitbucket).
    user: Entity<InputState>,
    api_base: Entity<InputState>,
    status: Option<String>,
    busy: bool,
    clients: OAuthClients,
    /// Sondeo del inicio de sesión en el navegador.
    device: Option<gpui::Task<()>>,
    /// Cancela la espera del inicio de sesión con el flujo de código.
    cancel_login: Arc<std::sync::atomic::AtomicBool>,
    /// Redibuja la lista de cuentas al añadir o quitar una.
    _accounts_changed: Option<gpui::Subscription>,
}

impl AccountsForm {
    fn new(
        workspace: WeakEntity<Workspace>,
        clients: OAuthClients,
        suggested: Option<RepoRef>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let kind = suggested.as_ref().map_or(ProviderKind::GitHub, |r| r.kind);
        let host = cx.new(|cx| InputState::new(window, cx).placeholder(t("accounts.host")));
        let initial_host = suggested
            .as_ref()
            .map_or_else(|| kind.default_host().to_owned(), |r| r.host.clone());
        host.update(cx, |input, cx| input.set_value(initial_host, window, cx));
        let user = cx.new(|cx| InputState::new(window, cx).placeholder(t("accounts.user")));
        if let Some(repo) = suggested.filter(|r| r.kind == ProviderKind::AzureDevOps) {
            let org = repo.owner.split('/').next().unwrap_or_default().to_owned();
            user.update(cx, |input, cx| input.set_value(org, window, cx));
        }
        let accounts_changed = workspace
            .upgrade()
            .map(|ws| cx.observe(&ws, |_, _, cx| cx.notify()));
        Self {
            workspace,
            kind,
            host,
            token: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(t("accounts.token"))
            }),
            user,
            api_base: cx.new(|cx| InputState::new(window, cx).placeholder(t("accounts.api_base"))),
            status: None,
            busy: false,
            clients,
            device: None,
            cancel_login: Arc::default(),
            _accounts_changed: accounts_changed,
        }
    }

    fn set_kind(&mut self, kind: ProviderKind, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = kind;
        self.host.update(cx, |input, cx| {
            input.set_value(kind.default_host(), window, cx);
        });
        cx.notify();
    }

    fn client_id(&self) -> Option<&str> {
        match self.kind {
            ProviderKind::GitHub => self.clients.github.as_deref(),
            ProviderKind::GitLab => self.clients.gitlab.as_deref(),
            ProviderKind::AzureDevOps => self.clients.azure.as_deref(),
            ProviderKind::Bitbucket => self.clients.bitbucket.as_ref().map(|(id, _)| id.as_str()),
            _ => None,
        }
    }

    /// Si se puede entrar en el navegador con la cuenta del formulario.
    fn browser_login(&self, cx: &App) -> bool {
        let account = self.draft_account(cx);
        let Some(id) = self.client_id() else {
            return false;
        };
        match account.kind {
            ProviderKind::Bitbucket => {
                let secret = self
                    .clients
                    .bitbucket
                    .as_ref()
                    .and_then(|(_, s)| s.as_deref());
                freekraken_hosting::CodeFlow::new(account.kind, &account.host, id, secret).is_some()
            }
            kind => DeviceFlow::new(kind, &account.host, id).is_some(),
        }
    }

    fn draft_account(&self, cx: &App) -> Account {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        let api = text(&self.api_base);
        Account {
            kind: self.kind,
            host: text(&self.host).trim_start_matches("https://").to_owned(),
            username: text(&self.user),
            api_base: (!api.is_empty()).then_some(api),
        }
    }

    /// Valida el token contra el proveedor y guarda la cuenta.
    fn validate(
        &mut self,
        token: String,
        refresh: Option<freekraken_hosting::RefreshInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut account = self.draft_account(cx);
        if account.kind == ProviderKind::AzureDevOps && account.username.is_empty() {
            self.status = Some(t("accounts.need_org"));
            cx.notify();
            return;
        }
        self.busy = true;
        self.status = Some(t("accounts.checking"));
        let probe = account.clone();
        let check_token = token.clone();
        let task = cx.background_spawn(async move { connect(&probe, &check_token).current_user() });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(user) => {
                        if account.kind != ProviderKind::AzureDevOps || account.username.is_empty()
                        {
                            account.username = user.login;
                        }
                        this.status = Some(t_with(
                            "accounts.added",
                            &[
                                ("provider", account.kind.name()),
                                ("user", &account.username),
                            ],
                        ));
                        // El formulario queda listo para otra cuenta.
                        let kind = this.kind;
                        this.host.update(cx, |input, cx| {
                            input.set_value(kind.default_host(), window, cx);
                        });
                        for input in [&this.token, &this.user, &this.api_base] {
                            input.update(cx, |input, cx| input.set_value("", window, cx));
                        }
                        let _ = this.workspace.update(cx, |ws, cx| {
                            ws.add_account(&account, &token, refresh.as_ref(), window, cx);
                        });
                    }
                    Err(err) => {
                        let mut text = err.to_string();
                        if speaks_plain_http(&err) && account.api_base.is_none() {
                            text = format!("{text}\n{}", t("accounts.http_hint"));
                        }
                        this.status = Some(text);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Inicio de sesión en el navegador: flujo de código con vuelta a
    /// loopback (Bitbucket Cloud) o de dispositivo (el resto).
    fn device_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let account = self.draft_account(cx);
        // En Azure DevOps la cuenta es de una organización: hace falta antes.
        if account.kind == ProviderKind::AzureDevOps && account.username.is_empty() {
            self.status = Some(t("accounts.need_org"));
            cx.notify();
            return;
        }
        if account.kind == ProviderKind::Bitbucket {
            self.code_login(&account, window, cx);
            return;
        }
        let Some(flow) = self
            .client_id()
            .and_then(|id| DeviceFlow::new(account.kind, &account.host, id))
        else {
            return;
        };
        self.busy = true;
        self.status = Some(t("accounts.device_starting"));
        let executor = cx.background_executor().clone();
        self.device = Some(cx.spawn_in(window, async move |this, cx| {
            let start = {
                let flow = flow.clone();
                cx.background_spawn(async move { flow.start() }).await
            };
            let code = match start {
                Ok(code) => code,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.busy = false;
                        this.status = Some(err.to_string());
                        cx.notify();
                    });
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.status = Some(t_with(
                    "accounts.device_code",
                    &[("code", &code.user_code), ("url", &code.verification_uri)],
                ));
                cx.write_to_clipboard(ClipboardItem::new_string(code.user_code.clone()));
                cx.open_url(&code.verification_uri);
                cx.notify();
            });
            let mut interval = code.interval.max(1);
            loop {
                executor.timer(Duration::from_secs(interval)).await;
                let poll = {
                    let (flow, code) = (flow.clone(), code.clone());
                    cx.background_spawn(async move { flow.poll(&code) }).await
                };
                match poll {
                    Ok(DevicePoll::Pending) => {}
                    Ok(DevicePoll::SlowDown) => interval += 5,
                    Ok(DevicePoll::Token(grant)) => {
                        // Los tokens OAuth de GitLab van como Bearer.
                        let token =
                            freekraken_hosting::stored_token(account.kind, &grant.access_token);
                        // Los de vida corta se guardan con su renovación.
                        let refresh = flow.refresh_info(&grant);
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.validate(token, refresh, window, cx);
                        });
                        return;
                    }
                    Ok(DevicePoll::Denied | DevicePoll::Expired) | Err(_) => {
                        let _ = this.update(cx, |this, cx| {
                            this.busy = false;
                            this.status = Some(t("accounts.device_failed"));
                            cx.notify();
                        });
                        return;
                    }
                }
            }
        }));
        cx.notify();
    }

    /// Inicio de sesión con el flujo de código: abre la autorización en el
    /// navegador y espera la vuelta en loopback.
    fn code_login(&mut self, account: &Account, window: &mut Window, cx: &mut Context<Self>) {
        let secret = self
            .clients
            .bitbucket
            .as_ref()
            .and_then(|(_, s)| s.as_deref());
        let Some(flow) = self.client_id().and_then(|id| {
            freekraken_hosting::CodeFlow::new(account.kind, &account.host, id, secret)
        }) else {
            return;
        };
        // Un inicio anterior que siga esperando deja de hacerlo.
        self.cancel_login
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.cancel_login = cancel.clone();
        self.busy = true;
        self.status = Some(t("accounts.loopback_waiting"));
        let kind = account.kind;
        let done_page = t("accounts.loopback_done");
        self.device = Some(cx.spawn_in(window, async move |this, cx| {
            let login = {
                let flow = flow.clone();
                cx.background_spawn(async move { flow.start() }).await
            };
            let login = match login {
                Ok(login) => login,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.busy = false;
                        this.status = Some(err.to_string());
                        cx.notify();
                    });
                    return;
                }
            };
            let _ = this.update(cx, |_, cx| cx.open_url(&login.url));
            let grant = {
                let flow = flow.clone();
                cx.background_spawn(async move {
                    flow.finish(&login, &done_page, BROWSER_LOGIN_TIMEOUT, &cancel)
                })
                .await
            };
            match grant {
                Ok(grant) => {
                    let token = freekraken_hosting::stored_token(kind, &grant.access_token);
                    let refresh = flow.refresh_info(&grant);
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.validate(token, refresh, window, cx);
                    });
                }
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.busy = false;
                        this.status = Some(format!("{}\n{err}", t("accounts.device_failed")));
                        cx.notify();
                    });
                }
            }
        }));
        cx.notify();
    }
}

impl Drop for AccountsForm {
    fn drop(&mut self) {
        // Al cerrar el diálogo no se sigue esperando al navegador.
        self.cancel_login
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Render for AccountsForm {
    #[allow(clippy::too_many_lines, reason = "formulario declarativo")]
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (accounts, signed_out, servers) = self.workspace.upgrade().map_or_default(|ws| {
            let hosting = &ws.read(cx).hosting;
            (
                hosting.accounts.clone(),
                hosting.signed_out.clone(),
                hosting.servers.clone(),
            )
        });
        let workspace = self.workspace.clone();
        let needs_user = matches!(
            self.kind,
            ProviderKind::AzureDevOps | ProviderKind::Bitbucket
        );
        let device = self.browser_login(cx);
        v_flex()
            .gap_3()
            .child(
                v_flex()
                    .gap_1()
                    .when(accounts.is_empty(), |this| {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(t("accounts.none")),
                        )
                    })
                    .children(accounts.into_iter().map(|(id, account)| {
                        let workspace = workspace.clone();
                        let out = signed_out.contains(&id);
                        let sign_out = workspace.clone();
                        let (identity, of) = (workspace.clone(), account.clone());
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .child(div().w(px(120.)).child(account.kind.name()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(format!("{} · {}", account.username, account.host)),
                            )
                            .children(servers.get(&id).filter(|v| !v.is_empty()).map(|v| {
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(t_with("accounts.server", &[("version", v)]))
                            }))
                            .when(out, |row| {
                                row.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.warning)
                                        .child(t("accounts.signed_out")),
                                )
                            })
                            .child(
                                Button::new(("account-identity", id.unsigned_abs() as usize))
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(IconName::User))
                                    .hint(t("accounts.identity"))
                                    .on_click(move |_, window, cx| {
                                        let _ = identity.update(cx, |ws, cx| {
                                            ws.prompt_account_identity(&of, window, cx);
                                        });
                                    }),
                            )
                            .when(!out, |row| {
                                row.child(
                                    Button::new(("account-sign-out", id.unsigned_abs() as usize))
                                        .ghost()
                                        .xsmall()
                                        .icon(Icon::new(IconName::LogOut))
                                        .hint(t("accounts.sign_out"))
                                        .on_click(move |_, _, cx| {
                                            let _ = sign_out.update(cx, |ws, cx| {
                                                ws.sign_out_account(id, cx);
                                            });
                                        }),
                                )
                            })
                            .child(
                                Button::new(("account-remove", id.unsigned_abs() as usize))
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(IconName::Trash))
                                    .hint(t("accounts.remove"))
                                    .on_click({
                                        let body = t_with(
                                            "accounts.remove_body",
                                            &[("user", &account.username), ("host", &account.host)],
                                        );
                                        move |_, window, cx| {
                                            let body = body.clone();
                                            let _ = workspace.update(cx, |ws, cx| {
                                                ws.confirm(
                                                    t("accounts.remove_title"),
                                                    body,
                                                    t("accounts.remove_ok"),
                                                    true,
                                                    std::rc::Rc::new(move |ws, _, cx| {
                                                        ws.remove_account(id, cx);
                                                    }),
                                                    window,
                                                    cx,
                                                );
                                            });
                                        }
                                    }),
                            )
                    })),
            )
            .child(
                h_flex()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(t("accounts.add")),
                    )
                    .child(
                        Button::new("accounts-ssh")
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(IconName::KeyRound))
                            .label(t("ssh.title"))
                            .on_click({
                                let workspace = self.workspace.clone();
                                move |_, window, cx| {
                                    let _ = workspace.update(cx, |ws, cx| {
                                        ws.open_ssh_keys(window, cx);
                                    });
                                }
                            }),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .children(ProviderKind::ALL.into_iter().map(|kind| {
                        Button::new(SharedString::from(format!("kind-{}", kind.id())))
                            .small()
                            .label(kind.name())
                            .selected(self.kind == kind)
                            .when(
                                self.kind == kind,
                                gpui::component::button::ButtonVariants::primary,
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.set_kind(kind, window, cx);
                            }))
                    })),
            )
            .child(Input::new(&self.host))
            .when(needs_user, |this| this.child(Input::new(&self.user)))
            .child(Input::new(&self.token).mask_toggle())
            .child(Input::new(&self.api_base))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t("accounts.token_hint")),
            )
            .when_some(self.status.clone(), |this, status| {
                this.child(div().text_sm().whitespace_normal().child(status))
            })
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .when(device, |this| {
                        this.child(
                            Button::new("account-device")
                                .label(t("accounts.browser"))
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.device_login(window, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("account-add")
                            .primary()
                            .label(t("accounts.add_token"))
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let token = this.token.read(cx).value().trim().to_owned();
                                if !token.is_empty() {
                                    this.validate(token, None, window, cx);
                                }
                            })),
                    ),
            )
    }
}

/// Formulario para publicar un repo.
pub(crate) struct PublishForm {
    accounts: Vec<(i32, Account)>,
    selected: usize,
    name: Entity<InputState>,
    description: Entity<InputState>,
    private: bool,
    /// Organizaciones, grupos o workspaces de cada cuenta (mismo orden que
    /// `accounts`), cuando llegan.
    owners: Vec<Vec<String>>,
    /// Dónde crearlo; `None` en la cuenta del usuario.
    owner: Option<String>,
}

impl PublishForm {
    fn new(
        accounts: Vec<(i32, Account)>,
        name: &str,
        described: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t("publish.name")));
        let name = name.to_owned();
        input.update(cx, |input, cx| input.set_value(name, window, cx));
        let description = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t("publish.description"))
                .default_value(described)
        });
        Self {
            accounts,
            selected: 0,
            name: input,
            description,
            private: true,
            owners: Vec::new(),
            owner: None,
        }
    }

    fn values(&self, cx: &App) -> (Account, freekraken_hosting::NewRepo) {
        let description = self.description.read(cx).value().trim().to_owned();
        let new = freekraken_hosting::NewRepo {
            name: self.name.read(cx).value().trim().to_owned(),
            description: (!description.is_empty()).then_some(description),
            private: self.private,
            owner: self.owner.clone(),
        };
        (self.accounts[self.selected].1.clone(), new)
    }
}

impl Render for PublishForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .children(self.accounts.iter().enumerate().map(|(ix, (_, account))| {
                        Button::new(("publish-account", ix))
                            .small()
                            .label(format!("{} · {}", account.kind.name(), account.username))
                            .selected(self.selected == ix)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.selected = ix;
                                this.owner = None;
                                cx.notify();
                            }))
                    })),
            )
            .when_some(
                self.owners.get(self.selected).filter(|o| !o.is_empty()),
                |this, owners| {
                    let user = self.accounts[self.selected].1.username.clone();
                    let choices = std::iter::once(None).chain(owners.iter().cloned().map(Some));
                    this.child(
                        h_flex()
                            .gap_1()
                            .flex_wrap()
                            .children(choices.enumerate().map(|(ix, owner)| {
                                Button::new(("publish-owner", ix))
                                    .xsmall()
                                    .ghost()
                                    .label(owner.clone().unwrap_or_else(|| user.clone()))
                                    .selected(self.owner == owner)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.owner.clone_from(&owner);
                                        cx.notify();
                                    }))
                            })),
                    )
                },
            )
            .child(Input::new(&self.name))
            .child(Input::new(&self.description))
            .child(
                gpui::component::checkbox::Checkbox::new("publish-private")
                    .label(t("publish.private"))
                    .checked(self.private)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.private = *checked;
                        cx.notify();
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use freekraken_hosting::ServerInfo;

    use super::server_label;

    #[test]
    fn server_labels_join_version_and_features() {
        let info = ServerInfo {
            version: Some("17.2.1".into()),
            features: vec!["enterprise".into()],
        };
        assert_eq!(server_label(&info).as_deref(), Some("17.2.1 · enterprise"));
        assert_eq!(server_label(&ServerInfo::default()), None);
    }
}

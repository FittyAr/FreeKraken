//! Cuentas de hosting y los PRs e issues del repo activo: estado, carga en
//! segundo plano, secciones del panel izquierdo y diálogo de cuentas.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use freekraken_hosting::{
    Account, DeviceFlow, DevicePoll, Host, HostError, Issue, ListState, ProviderKind, PullRequest,
    RepoRef, connect, parse_remote,
};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::Repository;
use freekraken_telemetry::ACTIVITY_TARGET;
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputState};
use gpui::component::menu::{ContextMenuExt as _, PopupMenuItem};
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
}

/// Estado de las integraciones en la ventana.
#[derive(Default)]
pub(crate) struct HostingState {
    /// Cuentas con su id en la base.
    pub accounts: Vec<(i32, Account)>,
    pub repos: HashMap<EntityId, RepoHosting>,
    /// PR o issue abierto en el panel derecho.
    pub view: Option<crate::pulls::ItemView>,
    /// PR que se crea en cuanto termine el push de su rama.
    pub pending_pr: Option<(EntityId, freekraken_hosting::NewPullRequest)>,
    /// Operación que sigue a otra cuando esta acaba bien.
    pub next_op: Option<NextOp>,
    pub launchpad: crate::launchpad::LaunchpadState,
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

    /// Cliente para `account` con su token del llavero.
    pub(crate) fn host_for(&self, account: &Account) -> Result<Arc<dyn Host>, HostError> {
        let token = self.services.tokens.get(account)?;
        Ok(connect(account, &token))
    }

    /// Repo del proveedor y cuenta para `repo` (sin red).
    fn resolve_hosting(
        &self,
        repo: &Entity<Repository>,
        cx: &App,
    ) -> Option<(RepoRef, String, Option<Account>)> {
        let snapshot = repo.read(cx).snapshot()?.clone();
        let remotes = &snapshot.refs.remotes;
        let remote = remotes
            .iter()
            .find(|r| r.name == "origin")
            .or_else(|| remotes.first())?;
        let accounts = &self.hosting.accounts;
        let known = |host: &str| {
            accounts
                .iter()
                .find(|(_, a)| a.serves_host(host))
                .map(|(_, a)| a.kind)
        };
        let repo_ref = parse_remote(remote.url.as_deref()?, &known)?;
        let db_id = self
            .tabs
            .iter()
            .find(|t| t.repo == *repo)
            .and_then(|t| t.db_id);
        let assigned = db_id
            .and_then(|id| freekraken_db::accounts::assigned(&self.services.db, id).ok())
            .flatten();
        let account = accounts
            .iter()
            .find(|(id, a)| Some(*id) == assigned && a.matches(&repo_ref))
            .or_else(|| accounts.iter().find(|(_, a)| a.matches(&repo_ref)))
            .map(|(_, a)| a.clone());
        Some((repo_ref, remote.name.clone(), account))
    }

    /// Actualiza los PRs e issues de `repo` si están viejos (o siempre con
    /// `force`).
    pub(crate) fn sync_hosting(
        &mut self,
        repo: &Entity<Repository>,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let id = repo.entity_id();
        let Some((repo_ref, remote, account)) = self.resolve_hosting(repo, cx) else {
            self.hosting.repos.remove(&id);
            return;
        };
        let refresh = Duration::from_secs(u64::from(self.settings.hosting.refresh_minutes) * 60);
        let entry = self.hosting.repos.entry(id).or_insert_with(|| RepoHosting {
            repo: repo_ref.clone(),
            remote: remote.clone(),
            account: None,
            prs: Remote::Idle,
            issues: Remote::Idle,
            loaded_at: None,
            refreshing: false,
        });
        let changed = entry.repo != repo_ref || entry.account != account;
        entry.repo = repo_ref.clone();
        entry.remote = remote;
        entry.account.clone_from(&account);
        let stale = entry
            .loaded_at
            .is_none_or(|at| !refresh.is_zero() && at.elapsed() >= refresh);
        let loading = entry.refreshing;
        let Some(account) = account else {
            entry.prs = Remote::Idle;
            entry.issues = Remote::Idle;
            return;
        };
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
            let issues = match host.issues(&repo_ref, ListState::Open) {
                Err(HostError::Unsupported) => Ok(Vec::new()),
                other => other,
            };
            Ok::<_, HostError>((prs, issues))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(entry) = this.hosting.repos.get_mut(&id) else {
                    return;
                };
                entry.refreshing = false;
                match result {
                    Ok((prs, issues)) => {
                        entry.prs =
                            prs.map_or_else(|e| Remote::Failed(e.to_string()), Remote::Ready);
                        entry.issues =
                            issues.map_or_else(|e| Remote::Failed(e.to_string()), Remote::Ready);
                    }
                    Err(err) => {
                        entry.prs = Remote::Failed(err.to_string());
                        entry.issues = Remote::Failed(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// PRs e issues del repo activo.
    pub(crate) fn active_hosting(&self) -> Option<&RepoHosting> {
        let tab = self.active_tab()?;
        self.hosting.repos.get(&tab.repo.entity_id())
    }

    /// Vuelve a pedir los datos de todos los repos abiertos.
    pub(crate) fn refresh_hosting(&mut self, cx: &mut Context<Self>) {
        let repos: Vec<Entity<Repository>> = self.tabs.iter().map(|t| t.repo.clone()).collect();
        for repo in repos {
            self.sync_hosting(&repo, true, cx);
        }
    }

    // ── Panel izquierdo ────────────────────────────────────────────────────

    /// Secciones de pull requests e issues.
    pub(crate) fn hosting_sections(
        &self,
        filter: &str,
        rows: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        let Some(hosting) = self.active_hosting() else {
            return;
        };
        let filter = filter.trim().to_lowercase();
        let matches = |title: &str, number: u64| {
            filter.is_empty()
                || title.to_lowercase().contains(&filter)
                || number.to_string() == filter.trim_start_matches('#')
        };
        if hosting.account.is_none() {
            if !filter.is_empty() {
                return;
            }
            let (expanded, header) = self.section_header("pulls", "left.pulls", 0, cx);
            rows.push(header);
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
            .map_or_default(|prs| prs.iter().filter(|p| matches(&p.title, p.number)).collect());
        let issues: Vec<&Issue> = hosting.issues.ready().map_or_default(|list| {
            list.iter()
                .filter(|i| matches(&i.title, i.number))
                .collect()
        });
        let (expanded, header) = self.section_header("pulls", "left.pulls", pulls.len(), cx);
        rows.push(header);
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
        rows.push(header);
        if expanded {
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

    #[allow(
        clippy::unused_self,
        reason = "fila de la vista, como el resto de render_*"
    )]
    fn pull_row(&self, pr: &PullRequest, cx: &mut Context<Self>) -> AnyElement {
        let number = pr.number;
        let url = pr.web_url.clone();
        let view = cx.entity();
        item_row(
            SharedString::from(format!("pr-{number}")),
            if pr.draft {
                IconName::GitPullRequestArrow
            } else {
                IconName::GitMerge
            },
            number,
            &pr.title,
            Some(pr.author.clone()),
            cx,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_pull(number, window, cx);
        }))
        .context_menu(move |menu, _, _| {
            let (checkout, worktree, url, copy) =
                (view.clone(), view.clone(), url.clone(), url.clone());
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

    #[allow(
        clippy::unused_self,
        reason = "fila de la vista, como el resto de render_*"
    )]
    fn issue_row(&self, issue: &Issue, cx: &mut Context<Self>) -> AnyElement {
        let number = issue.number;
        let url = issue.web_url.clone();
        let view = cx.entity();
        item_row(
            SharedString::from(format!("issue-{number}")),
            IconName::CircleAlert,
            number,
            &issue.title,
            None,
            cx,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_issue(number, window, cx);
        }))
        .context_menu(move |menu, _, _| {
            let (branch, url) = (view.clone(), url.clone());
            menu.item(PopupMenuItem::new(t("issues.create_branch")).on_click(
                move |_, window, cx| {
                    branch.update(cx, |this, cx| this.branch_from_issue(number, window, cx));
                },
            ))
            .item(
                PopupMenuItem::new(t("hosting.open_web"))
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            )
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
        let accounts = self.hosting.accounts.clone();
        let form = cx.new(|cx| PublishForm::new(accounts, &name, window, cx));
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let publish = {
                let (this, form, repo) = (this.clone(), form.clone(), repo.clone());
                Button::new("publish-start")
                    .primary()
                    .label(t("publish.start"))
                    .on_click(move |_, window, cx| {
                        let (account, name, private) = form.read(cx).values(cx);
                        if name.is_empty() {
                            return;
                        }
                        let _ = this.update(cx, |this, cx| {
                            this.publish(&repo, &account, name, private, window, cx);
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
        name: String,
        private: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host = self.host_for(account);
        let task = cx.background_spawn(async move { host?.create_repo(&name, private) });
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
                    this.run_on(
                        &repo,
                        freekraken_repo_state::Operation::AddRemote {
                            name: account.username.clone(),
                            url: fork.clone_url,
                        },
                        cx,
                    );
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
        let github = self.settings.hosting.github_client_id.clone();
        let gitlab = self.settings.hosting.gitlab_client_id.clone();
        let suggested = self.active_hosting().map(|h| h.repo.clone());
        let form = cx.new(|cx| AccountsForm::new(workspace, github, gitlab, suggested, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(t("accounts.title"))
                .w(px(620.))
                .child(form.clone())
        });
    }

    /// Guarda una cuenta validada y su token.
    pub(crate) fn add_account(
        &mut self,
        account: &Account,
        token: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = self.services.tokens.set(account, token) {
            crate::view::notify_error(window, err.to_string(), cx);
            return;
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

    pub(crate) fn remove_account(&mut self, id: i32, cx: &mut Context<Self>) {
        if let Some((_, account)) = self.hosting.accounts.iter().find(|(i, _)| *i == id) {
            let _ = self.services.tokens.delete(account);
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
fn hint_row(id: &'static str, text: String, cx: &App) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_3()
        .py_1()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .cursor_pointer()
        .child(text)
}

/// Fila de un PR o issue.
fn item_row(
    id: SharedString,
    icon: IconName,
    number: u64,
    title: &str,
    detail: Option<String>,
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
                .child(format!("#{number}")),
        )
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
    client_ids: (Option<String>, Option<String>),
    /// Sondeo del inicio de sesión en el navegador.
    device: Option<gpui::Task<()>>,
    /// Redibuja la lista de cuentas al añadir o quitar una.
    _accounts_changed: Option<gpui::Subscription>,
}

impl AccountsForm {
    fn new(
        workspace: WeakEntity<Workspace>,
        github: Option<String>,
        gitlab: Option<String>,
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
            client_ids: (github, gitlab),
            device: None,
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
            ProviderKind::GitHub => self.client_ids.0.as_deref(),
            ProviderKind::GitLab => self.client_ids.1.as_deref(),
            _ => None,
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
    fn validate(&mut self, token: String, window: &mut Window, cx: &mut Context<Self>) {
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
                            ws.add_account(&account, &token, window, cx);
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

    /// Inicio de sesión en el navegador con el flujo de dispositivo.
    fn device_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let account = self.draft_account(cx);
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
                    Ok(DevicePoll::Token(token)) => {
                        // Los tokens OAuth de GitLab van como Bearer.
                        let token = if account.kind == ProviderKind::GitLab {
                            format!("oauth:{token}")
                        } else {
                            token
                        };
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.validate(token, window, cx);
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
}

impl Render for AccountsForm {
    #[allow(clippy::too_many_lines, reason = "formulario declarativo")]
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let accounts: Vec<(i32, Account)> = self
            .workspace
            .upgrade()
            .map_or_default(|ws| ws.read(cx).hosting.accounts.clone());
        let workspace = self.workspace.clone();
        let needs_user = matches!(
            self.kind,
            ProviderKind::AzureDevOps | ProviderKind::Bitbucket
        );
        let device = self.client_id().is_some();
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
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(t("accounts.add")),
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
                                    this.validate(token, window, cx);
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
    private: bool,
}

impl PublishForm {
    fn new(
        accounts: Vec<(i32, Account)>,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t("publish.name")));
        let name = name.to_owned();
        input.update(cx, |input, cx| input.set_value(name, window, cx));
        Self {
            accounts,
            selected: 0,
            name: input,
            private: true,
        }
    }

    fn values(&self, cx: &App) -> (Account, String, bool) {
        (
            self.accounts[self.selected].1.clone(),
            self.name.read(cx).value().trim().to_owned(),
            self.private,
        )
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
                                cx.notify();
                            }))
                    })),
            )
            .child(Input::new(&self.name))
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

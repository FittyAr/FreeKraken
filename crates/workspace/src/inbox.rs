//! Lo que llega de las cuentas aunque el repo no esté abierto: los PRs e
//! issues de cada cuenta (para el Launchpad) y los avisos del sistema sobre
//! los PRs propios (checks que fallan, revisiones y comentarios nuevos).
//! También las fuentes del autocompletado y los avatares del proveedor.

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use freekraken_db::Database;
use freekraken_hosting::{
    Account, AccountItems, Host, HostError, RepoRef, ReviewVerdict, WatchEvent, Watched,
    watch_events,
};
use freekraken_i18n::{t, t_with};
use gpui::component::WindowExt as _;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{ActiveTheme as _, h_flex, v_flex};
use gpui::{
    AppContext as _, Context, EntityId, IntoElement as _, ParentElement as _, Styled as _, Window,
    div, px,
};

use crate::Workspace;
use crate::autocomplete::{SourcesFn, hosting_sources};
use crate::hosting::{AccountHosting, NoticeTarget, Remote, cache_key, recall, remember};
use crate::services::SystemNotice;

/// PRs propios que se vuelven a pedir como máximo por cuenta y
/// actualización (cada uno cuesta dos o tres llamadas a la API). Se siguen
/// todos: los que no caben se piden en la siguiente, porque siguen
/// teniendo motivo.
const MAX_FETCHED: usize = 30;

/// Cada cuánto se repasa un PR sin cambios aparentes: relanzar un check no
/// cambia la fecha de actualización del PR.
const RECHECK_MS: i64 = 60 * 60 * 1000;

/// Por qué hay que volver a pedir un PR propio, de más a menos urgente.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Refetch {
    /// Cambió desde la última vez (comentario, revisión, commit nuevo).
    Changed,
    /// Tenía checks en curso: pueden haber fallado.
    Pending,
    /// No se había visto nunca: solo se toma como referencia.
    New,
    /// Hace mucho que no se repasa.
    Stale,
}

/// Si hay que volver a pedir `pr` dado lo que se guardó de él. Solo se
/// pide lo que cambió desde la última vez, lo que tenía checks en curso y,
/// de vez en cuando, el resto.
pub(crate) fn refetch_reason(
    prev: Option<&freekraken_db::hosting_cache::Cached<Watched>>,
    pr: &freekraken_hosting::PullRequest,
    now_ms: i64,
) -> Option<Refetch> {
    let Some(prev) = prev else {
        return Some(Refetch::New);
    };
    let detail = &prev.value.detail;
    if detail.pr.updated != pr.updated {
        Some(Refetch::Changed)
    } else if detail
        .checks
        .iter()
        .any(|c| c.status == freekraken_hosting::CheckStatus::Pending)
    {
        Some(Refetch::Pending)
    } else if now_ms.saturating_sub(prev.fetched_at_ms) >= RECHECK_MS {
        Some(Refetch::Stale)
    } else {
        None
    }
}

/// Qué avisos quiere el usuario.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NoticeKinds {
    pub checks: bool,
    pub reviews: bool,
    pub comments: bool,
}

impl NoticeKinds {
    fn any(self) -> bool {
        self.checks || self.reviews || self.comments
    }

    fn wants(self, event: &WatchEvent) -> bool {
        match event {
            WatchEvent::ChecksFailed { .. } => self.checks,
            WatchEvent::Reviewed { .. } => self.reviews,
            WatchEvent::Commented { .. } => self.comments,
        }
    }
}

/// Clave de un aviso: la cuenta, el repo y el PR.
pub(crate) fn notice_key(account: &Account, repo: &RepoRef, number: u64) -> String {
    cache_key(account, Some(repo), &format!("pr:{number}"))
}

/// Título y texto de un aviso.
pub(crate) fn notice_text(event: &WatchEvent) -> (String, String) {
    match event {
        WatchEvent::ChecksFailed {
            number,
            title,
            checks,
        } => (
            t_with("notices.checks_failed", &[("number", &number.to_string())]),
            format!("{title}\n{}", checks.join(", ")),
        ),
        WatchEvent::Reviewed {
            number,
            title,
            author,
            verdict,
        } => {
            let key = match verdict {
                ReviewVerdict::Approve => "notices.approved",
                ReviewVerdict::RequestChanges => "notices.changes_requested",
                ReviewVerdict::Comment => "notices.reviewed",
            };
            (
                t_with(key, &[("author", author), ("number", &number.to_string())]),
                title.clone(),
            )
        }
        WatchEvent::Commented {
            number,
            title,
            author,
            body,
        } => {
            let mut excerpt: String = body.chars().take(160).collect();
            if excerpt.len() < body.len() {
                excerpt.push('…');
            }
            (
                t_with(
                    "notices.commented",
                    &[("author", author), ("number", &number.to_string())],
                ),
                format!("{title}\n{excerpt}"),
            )
        }
    }
}

/// Sigue los PRs propios de `items`: compara cada uno con lo guardado la
/// vez anterior y devuelve las novedades. Bloquea: llamar en segundo plano.
pub(crate) fn watch_own_pulls(
    host: &dyn Host,
    db: &Database,
    account: &Account,
    items: &AccountItems,
) -> Vec<(RepoRef, String, WatchEvent)> {
    let me = host.current_user().ok();
    let is_me = |author: &str| {
        author.eq_ignore_ascii_case(&account.username)
            || me.as_ref().is_some_and(|me| {
                author.eq_ignore_ascii_case(&me.login) || me.name.as_deref() == Some(author)
            })
    };
    let now = freekraken_db::now_ms();
    let mut due: Vec<_> = items
        .pulls
        .iter()
        .filter(|(_, pr)| is_me(&pr.author))
        .filter_map(|(repo, pr)| {
            let key = cache_key(account, Some(repo), &format!("watch:{}", pr.number));
            let prev = recall::<Watched>(db, &key);
            let reason = refetch_reason(prev.as_ref(), pr, now)?;
            Some((reason, repo, pr, key, prev.map(|c| c.value)))
        })
        .collect();
    // Lo más urgente primero; a igualdad, lo actualizado más recientemente.
    due.sort_by(|a, b| a.0.cmp(&b.0).then(b.2.updated.cmp(&a.2.updated)));
    let mut events = Vec::new();
    for (_, repo, pr, key, prev) in due.into_iter().take(MAX_FETCHED) {
        let Ok(detail) = host.pull_request(repo, pr.number) else {
            continue;
        };
        let reviews = host.reviews(repo, pr.number).unwrap_or_default();
        let next = Watched { detail, reviews };
        events.extend(
            watch_events(prev.as_ref(), &next, is_me)
                .into_iter()
                .map(|event| (repo.clone(), pr.web_url.clone(), event)),
        );
        remember(db, &key, &next);
    }
    events
}

impl Workspace {
    /// Imagen del avatar de proveedor en `url`, pidiéndola si hace falta.
    pub(crate) fn provider_avatar(
        &self,
        url: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<Arc<gpui::Image>> {
        let url = url?;
        let authorizations = self.hosting.avatar_auth.clone();
        self.avatars.update(cx, |store, cx| {
            store.set_authorizations(authorizations);
            store.request_url(url, cx);
        });
        self.avatars.read(cx).image_url(url)
    }

    /// Fuentes del autocompletado para el repo `repo`: sus colaboradores y
    /// los PRs e issues cargados.
    pub(crate) fn completion_sources(repo: EntityId, cx: &Context<Self>) -> SourcesFn {
        let workspace = cx.weak_entity();
        Rc::new(move |cx| {
            workspace
                .upgrade()
                .and_then(|ws| ws.read(cx).hosting.repos.get(&repo).map(hosting_sources))
                .unwrap_or_default()
        })
    }

    /// Colaboradores del repo `repo` en su proveedor (para los avatares de
    /// los co-autores).
    pub(crate) fn provider_people(
        repo: EntityId,
        cx: &Context<Self>,
    ) -> crate::co_authors::ProviderPeople {
        let workspace = cx.weak_entity();
        Rc::new(move |cx| {
            workspace
                .upgrade()
                .and_then(|ws| {
                    ws.read(cx)
                        .hosting
                        .repos
                        .get(&repo)
                        .map(|h| h.people.clone())
                })
                .unwrap_or_default()
        })
    }

    pub(crate) fn notice_kinds(&self) -> NoticeKinds {
        let hosting = &self.settings.hosting;
        NoticeKinds {
            checks: hosting.notify_checks,
            reviews: hosting.notify_reviews,
            comments: hosting.notify_comments,
        }
    }

    /// Actualiza los PRs e issues de cada cuenta si están viejos (o siempre
    /// con `force`) y avisa de las novedades de los PRs propios.
    pub(crate) fn sync_account_items(&mut self, force: bool, cx: &mut Context<Self>) {
        let refresh = Duration::from_secs(u64::from(self.settings.hosting.refresh_minutes) * 60);
        let kinds = self.notice_kinds();
        let accounts = self.hosting.accounts.clone();
        self.hosting
            .accounts_items
            .retain(|id, _| accounts.iter().any(|(a, _)| a == id));
        for (id, account) in accounts {
            let db = self.services.db.clone();
            let key = cache_key(&account, None, "items");
            let entry = self.hosting.accounts_items.entry(id).or_default();
            if entry.items.ready().is_none()
                && let Some(cached) = recall::<AccountItems>(&db, &key)
            {
                entry.items = Remote::Ready(cached.value);
                entry.cached_at = Some(cached.fetched_at_ms);
                entry.fetched_ms = entry.cached_at;
            }
            let stale = entry
                .loaded_at
                .is_none_or(|at| !refresh.is_zero() && at.elapsed() >= refresh);
            if entry.refreshing || !(force || stale) {
                continue;
            }
            entry.refreshing = true;
            entry.loaded_at = Some(Instant::now());
            if entry.items.ready().is_none() {
                entry.items = Remote::Loading;
            }
            let host = self.host_for(&account);
            let notifier = self.services.notifier.clone();
            let task = cx.background_spawn(async move {
                let host = host?;
                let items = match host.my_items() {
                    Err(HostError::Unsupported) => AccountItems::default(),
                    other => other?,
                };
                remember(&db, &key, &items);
                let events = if kinds.any() {
                    watch_own_pulls(host.as_ref(), &db, &account, &items)
                } else {
                    Vec::new()
                };
                let mut shown = Vec::new();
                for (repo, web_url, event) in events {
                    if !kinds.wants(&event) {
                        continue;
                    }
                    let (title, body) = notice_text(&event);
                    let key = notice_key(&account, &repo, event.number());
                    notifier.notify(SystemNotice {
                        title,
                        body,
                        key: key.clone(),
                    });
                    let pr_title = match &event {
                        WatchEvent::ChecksFailed { title, .. }
                        | WatchEvent::Reviewed { title, .. }
                        | WatchEvent::Commented { title, .. } => title.clone(),
                    };
                    shown.push((
                        key,
                        NoticeTarget {
                            account: account.clone(),
                            repo,
                            number: event.number(),
                            title: pr_title,
                            web_url,
                        },
                    ));
                }
                Ok::<_, HostError>((items, shown))
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this, cx| {
                    let Some(entry) = this.hosting.accounts_items.get_mut(&id) else {
                        return;
                    };
                    apply_account_result(entry, result.as_ref().map(|(items, _)| items));
                    if let Ok((_, shown)) = result {
                        this.hosting.notices.extend(shown);
                    }
                    this.refresh_pull_statuses(cx);
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// Cada minuto: los repos abiertos y las cuentas cuyos datos ya están
    /// viejos según `[hosting] refresh_minutes`.
    pub(crate) fn hosting_tick(&mut self, cx: &mut Context<Self>) {
        if self.settings.hosting.refresh_minutes == 0 || self.hosting.accounts.is_empty() {
            return;
        }
        let repos: Vec<_> = self.tabs.iter().map(|t| t.repo.clone()).collect();
        for repo in repos {
            self.sync_hosting(&repo, false, cx);
        }
        self.sync_account_items(false, cx);
    }

    /// Escucha los clics en los avisos del sistema.
    pub(crate) fn listen_notice_clicks(
        mut clicks: futures::channel::mpsc::UnboundedReceiver<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(key) = clicks.next().await {
                let shown = this.update_in(cx, |this, window, cx| {
                    this.open_notice(&key, window, cx);
                });
                if shown.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Diálogo de un aviso: ir al PR o relanzar sus checks.
    pub fn open_notice(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        window.activate_window();
        // El aviso de que la app sigue abierta solo devuelve la ventana.
        let Some(target) = self.hosting.notices.get(key).cloned() else {
            return;
        };
        if window.root::<gpui::base::Root>().flatten().is_none() {
            // Sin raíz de gpui-kit (tests): directamente al PR.
            self.go_to_notice(&target, window, cx);
            return;
        }
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let go = {
                let (this, target) = (this.clone(), target.clone());
                Button::new("notice-go")
                    .primary()
                    .label(t("notices.go_to_pull"))
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        let _ = this.update(cx, |this, cx| this.go_to_notice(&target, window, cx));
                    })
            };
            let rerun = {
                let (this, target) = (this.clone(), target.clone());
                Button::new("notice-rerun")
                    .label(t("notices.rerun"))
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        let _ = this.update(cx, |this, cx| {
                            this.rerun_notice_checks(&target, window, cx);
                        });
                    })
            };
            dialog
                .title(t_with(
                    "notices.title",
                    &[("number", &target.number.to_string())],
                ))
                .w(px(460.))
                .child(
                    v_flex()
                        .gap_1()
                        .child(div().child(target.title.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(target.repo.full_name()),
                        ),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("notice-close")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(rerun)
                        .child(go)
                        .into_any_element(),
                )
        });
    }

    /// Abre el PR del aviso: en su pestaña si el repo está abierto, si no en
    /// el navegador.
    fn go_to_notice(&mut self, target: &NoticeTarget, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self
            .hosting
            .repos
            .iter()
            .find_map(|(id, hosting)| (hosting.repo == target.repo).then_some(*id));
        match tab.and_then(|id| self.tabs.iter().position(|t| t.repo.entity_id() == id)) {
            Some(ix) => {
                self.hosting.launchpad.open = false;
                self.activate_tab(ix, window, cx);
                self.open_pull(target.number, window, cx);
            }
            None => cx.open_url(&target.web_url),
        }
    }

    fn rerun_notice_checks(
        &mut self,
        target: &NoticeTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host = self.host_for(&target.account);
        let (repo, number) = (target.repo.clone(), target.number);
        let task = cx.background_spawn(async move { host?.rerun_checks(&repo, number) });
        cx.spawn_in(window, async move |_, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| match result {
                Ok(()) => tracing::info!(
                    target: freekraken_telemetry::ACTIVITY_TARGET,
                    "{}",
                    t("pulls.rerun_started")
                ),
                Err(err) => crate::view::notify_error(window, err.to_string(), cx),
            });
        })
        .detach();
    }
}

/// Aplica el resultado de actualizar una cuenta. Sin conexión se conservan
/// los datos que había, con su antigüedad.
fn apply_account_result(entry: &mut AccountHosting, result: Result<&AccountItems, &HostError>) {
    entry.refreshing = false;
    match result {
        Ok(items) => {
            entry.items = Remote::Ready(items.clone());
            entry.cached_at = None;
            entry.fetched_ms = Some(freekraken_db::now_ms());
            entry.offline = None;
        }
        Err(err) if entry.items.ready().is_some() => {
            entry.offline = Some(err.to_string());
            entry.cached_at = entry.cached_at.or(entry.fetched_ms);
        }
        Err(err) => entry.items = Remote::Failed(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use freekraken_hosting::{
        CheckRun, CheckStatus, Comment, PrState, ProviderKind, PullRequest, PullRequestDetail,
        Review, User,
    };
    use pretty_assertions::assert_eq;

    use super::*;

    fn pull(number: u64, author: &str) -> PullRequest {
        PullRequest {
            number,
            title: format!("PR {number}"),
            body: String::new(),
            state: PrState::Open,
            draft: false,
            author: author.into(),
            source_branch: "t".into(),
            target_branch: "main".into(),
            from_fork: false,
            source_clone_url: None,
            web_url: format!("https://x/{number}"),
            updated: 0,
            labels: Vec::new(),
            reviewers: Vec::new(),
            assignees: Vec::new(),
            author_avatar: None,
        }
    }

    /// Proveedor en memoria: cada llamada devuelve el estado actual.
    struct Fake {
        checks: std::sync::Mutex<CheckStatus>,
        comments: std::sync::Mutex<Vec<Comment>>,
        reviews: std::sync::Mutex<Vec<Review>>,
        /// PRs pedidos en detalle.
        fetched: std::sync::Mutex<Vec<u64>>,
    }

    impl Default for Fake {
        fn default() -> Self {
            Self {
                checks: std::sync::Mutex::new(CheckStatus::Pending),
                comments: std::sync::Mutex::default(),
                reviews: std::sync::Mutex::default(),
                fetched: std::sync::Mutex::default(),
            }
        }
    }

    impl Fake {
        fn take_fetched(&self) -> Vec<u64> {
            std::mem::take(&mut *self.fetched.lock().unwrap())
        }
    }

    impl Host for Fake {
        fn kind(&self) -> ProviderKind {
            ProviderKind::GitHub
        }
        fn current_user(&self) -> freekraken_hosting::Result<User> {
            Ok(User {
                login: "yo".into(),
                name: Some("Yo Mismo".into()),
                avatar_url: None,
            })
        }
        fn repos(&self) -> freekraken_hosting::Result<Vec<freekraken_hosting::RemoteRepo>> {
            Ok(Vec::new())
        }
        fn pull_requests(
            &self,
            _: &RepoRef,
            _: freekraken_hosting::ListState,
        ) -> freekraken_hosting::Result<Vec<PullRequest>> {
            Ok(Vec::new())
        }
        fn pull_request(
            &self,
            _: &RepoRef,
            number: u64,
        ) -> freekraken_hosting::Result<PullRequestDetail> {
            self.fetched.lock().unwrap().push(number);
            Ok(PullRequestDetail {
                pr: pull(number, "yo"),
                comments: self.comments.lock().unwrap().clone(),
                checks: vec![CheckRun {
                    name: "ci".into(),
                    status: *self.checks.lock().unwrap(),
                    url: None,
                    id: None,
                }],
                head_sha: Some("abc".into()),
            })
        }
        fn create_pull_request(
            &self,
            _: &RepoRef,
            _: &freekraken_hosting::NewPullRequest,
        ) -> freekraken_hosting::Result<PullRequest> {
            Err(HostError::Unsupported)
        }
        fn merge_pull_request(
            &self,
            _: &RepoRef,
            _: u64,
            _: freekraken_hosting::MergeMethod,
        ) -> freekraken_hosting::Result<()> {
            Err(HostError::Unsupported)
        }
        fn issues(
            &self,
            _: &RepoRef,
            _: freekraken_hosting::ListState,
        ) -> freekraken_hosting::Result<Vec<freekraken_hosting::Issue>> {
            Ok(Vec::new())
        }
        fn create_issue(
            &self,
            _: &RepoRef,
            _: &freekraken_hosting::NewIssue,
        ) -> freekraken_hosting::Result<freekraken_hosting::Issue> {
            Err(HostError::Unsupported)
        }
        fn comment(
            &self,
            _: &RepoRef,
            _: freekraken_hosting::Thread,
            _: &str,
        ) -> freekraken_hosting::Result<()> {
            Ok(())
        }
        fn create_repo(
            &self,
            _: &freekraken_hosting::NewRepo,
        ) -> freekraken_hosting::Result<freekraken_hosting::RemoteRepo> {
            Err(HostError::Unsupported)
        }
        fn fork(&self, _: &RepoRef) -> freekraken_hosting::Result<freekraken_hosting::RemoteRepo> {
            Err(HostError::Unsupported)
        }
        fn reviews(&self, _: &RepoRef, _: u64) -> freekraken_hosting::Result<Vec<Review>> {
            Ok(self.reviews.lock().unwrap().clone())
        }
    }

    #[test]
    fn own_pulls_are_watched_between_refreshes() {
        let db = Database::open_in_memory().unwrap();
        let account = Account {
            kind: ProviderKind::GitHub,
            host: "github.com".into(),
            username: "yo".into(),
            api_base: None,
        };
        let repo = RepoRef {
            kind: ProviderKind::GitHub,
            host: "github.com".into(),
            owner: "o".into(),
            name: "r".into(),
        };
        let items = AccountItems {
            // Solo el propio se sigue.
            pulls: vec![
                (repo.clone(), pull(1, "yo")),
                (repo.clone(), pull(2, "ana")),
            ],
            issues: Vec::new(),
        };
        let fake = Fake::default();
        *fake.checks.lock().unwrap() = CheckStatus::Pending;
        // La primera vez solo se toma nota.
        assert_eq!(watch_own_pulls(&fake, &db, &account, &items), []);

        *fake.checks.lock().unwrap() = CheckStatus::Failure;
        fake.comments.lock().unwrap().extend([
            Comment {
                author: "Yo Mismo".into(),
                body: "propio".into(),
                created: 1,
                author_avatar: None,
            },
            Comment {
                author: "ana".into(),
                body: "¿Y esto?".into(),
                created: 2,
                author_avatar: None,
            },
        ]);
        fake.reviews.lock().unwrap().push(Review {
            author: "luis".into(),
            verdict: ReviewVerdict::RequestChanges,
            body: String::new(),
            submitted: 3,
            author_avatar: None,
        });
        let events = watch_own_pulls(&fake, &db, &account, &items);
        let texts: Vec<(String, String)> = events.iter().map(|(_, _, e)| notice_text(e)).collect();
        assert_eq!(events.len(), 3, "{texts:?}");
        assert!(
            events
                .iter()
                .all(|(r, url, _)| *r == repo && url == "https://x/1")
        );
        let kinds = NoticeKinds {
            checks: true,
            reviews: false,
            comments: true,
        };
        let wanted = events.iter().filter(|(_, _, e)| kinds.wants(e)).count();
        assert_eq!(wanted, 2);
        // Nada nuevo la tercera vez.
        assert_eq!(watch_own_pulls(&fake, &db, &account, &items), []);
    }

    fn test_account() -> (Account, RepoRef) {
        let account = Account {
            kind: ProviderKind::GitHub,
            host: "github.com".into(),
            username: "yo".into(),
            api_base: None,
        };
        let repo = RepoRef {
            kind: ProviderKind::GitHub,
            host: "github.com".into(),
            owner: "o".into(),
            name: "r".into(),
        };
        (account, repo)
    }

    #[test]
    fn only_what_changed_is_fetched_again() {
        let db = Database::open_in_memory().unwrap();
        let (account, repo) = test_account();
        // Más PRs propios de los que caben en una actualización.
        let count = MAX_FETCHED as u64 + 5;
        let items = AccountItems {
            pulls: (1..=count).map(|n| (repo.clone(), pull(n, "yo"))).collect(),
            issues: Vec::new(),
        };
        let fake = Fake::default();
        *fake.checks.lock().unwrap() = CheckStatus::Success;
        watch_own_pulls(&fake, &db, &account, &items);
        assert_eq!(fake.take_fetched().len(), MAX_FETCHED);
        // Los que no cupieron entran en la siguiente; los demás no cambiaron.
        watch_own_pulls(&fake, &db, &account, &items);
        assert_eq!(fake.take_fetched().len(), 5);
        watch_own_pulls(&fake, &db, &account, &items);
        assert_eq!(fake.take_fetched(), Vec::<u64>::new());

        // Uno cambió (comentario nuevo): solo se pide ese.
        let mut changed = items.clone();
        changed.pulls[3].1.updated = 99;
        watch_own_pulls(&fake, &db, &account, &changed);
        assert_eq!(fake.take_fetched(), [4]);
    }

    #[test]
    fn refetch_reasons() {
        use freekraken_db::hosting_cache::Cached;
        let pr = pull(1, "yo");
        let watched = |status: CheckStatus, updated: i64| Watched {
            detail: PullRequestDetail {
                pr: PullRequest {
                    updated,
                    ..pull(1, "yo")
                },
                comments: Vec::new(),
                checks: vec![CheckRun {
                    name: "ci".into(),
                    status,
                    url: None,
                    id: None,
                }],
                head_sha: None,
            },
            reviews: Vec::new(),
        };
        let cached = |value, fetched_at_ms| Cached {
            value,
            fetched_at_ms,
        };
        let now = 10 * RECHECK_MS;
        assert_eq!(refetch_reason(None, &pr, now), Some(Refetch::New));
        let fresh = cached(watched(CheckStatus::Success, 0), now);
        assert_eq!(refetch_reason(Some(&fresh), &pr, now), None);
        let moved = cached(watched(CheckStatus::Success, 5), now);
        assert_eq!(
            refetch_reason(Some(&moved), &pr, now),
            Some(Refetch::Changed)
        );
        let running = cached(watched(CheckStatus::Pending, 0), now);
        assert_eq!(
            refetch_reason(Some(&running), &pr, now),
            Some(Refetch::Pending)
        );
        let old = cached(watched(CheckStatus::Failure, 0), now - RECHECK_MS);
        assert_eq!(refetch_reason(Some(&old), &pr, now), Some(Refetch::Stale));
        assert!(Refetch::Changed < Refetch::Pending && Refetch::New < Refetch::Stale);
    }

    #[test]
    fn offline_keeps_the_previous_items() {
        let mut entry = AccountHosting::default();
        apply_account_result(&mut entry, Err(&HostError::Network("x".into())));
        assert!(matches!(entry.items, Remote::Failed(_)));
        let items = AccountItems::default();
        apply_account_result(&mut entry, Ok(&items));
        assert_eq!(entry.cached_at, None);
        apply_account_result(&mut entry, Err(&HostError::Network("sin red".into())));
        assert!(entry.items.ready().is_some());
        assert_eq!(
            entry.offline.as_deref(),
            Some("sin conexión con el proveedor: sin red")
        );
        assert!(entry.cached_at.is_some());
    }
}

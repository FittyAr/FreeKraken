//! Launchpad: los PRs e issues abiertos de todos los repos con cuenta y los
//! de la cuenta en otros repos, en una sola lista, con fijar y posponer, un
//! filtro de texto, vistas filtradas guardadas y el estado de CI y de
//! revisión de cada PR; y los cambios sin confirmar de las pestañas
//! abiertas.

use std::collections::HashMap;
use std::rc::Rc;

use freekraken_hosting::{Account, PullFilter};
use freekraken_i18n::{t, t_with};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, EntityId, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    img, px,
};

use freekraken_hosting::{Issue, PullRequest, RepoRef};

use crate::Workspace;
use crate::pulls::Item;

/// Un día en milisegundos (lo que dura posponer).
const SNOOZE_MS: i64 = 24 * 60 * 60 * 1000;

/// Qué tipo de elementos se muestran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Show {
    #[default]
    All,
    Pulls,
    Issues,
    /// Cambios sin confirmar de los repos abiertos.
    Wips,
    /// Solo lo pospuesto.
    Snoozed,
}

impl Show {
    const ALL: [Show; 5] = [
        Show::All,
        Show::Pulls,
        Show::Issues,
        Show::Wips,
        Show::Snoozed,
    ];

    /// Identificador estable (vistas guardadas).
    pub(crate) fn id(self) -> &'static str {
        match self {
            Show::All => "all",
            Show::Pulls => "pulls",
            Show::Issues => "issues",
            Show::Wips => "wips",
            Show::Snoozed => "snoozed",
        }
    }

    pub(crate) fn from_id(id: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|s| s.id() == id)
            .unwrap_or_default()
    }

    fn label(self) -> &'static str {
        match self {
            Show::All => "launchpad.all",
            Show::Pulls => "launchpad.pulls",
            Show::Issues => "launchpad.issues",
            Show::Wips => "launchpad.wips",
            Show::Snoozed => "launchpad.snoozed",
        }
    }
}

#[derive(Default)]
pub(crate) struct LaunchpadState {
    pub open: bool,
    pub show: Show,
    /// Fijados y pospuestos, por clave de elemento.
    pub marks: HashMap<String, freekraken_db::accounts::LaunchpadState>,
    /// Caja del filtro y su texto.
    pub filter: Option<gpui::Entity<InputState>>,
    pub filter_text: String,
    pub filter_changes: Option<gpui::Subscription>,
    /// Vistas guardadas.
    pub views: Vec<freekraken_db::accounts::LaunchpadView>,
}

impl LaunchpadState {
    /// Vista guardada que coincide con lo que se muestra ahora.
    pub(crate) fn current_view(&self) -> Option<&str> {
        self.views
            .iter()
            .find(|v| v.show == self.show.id() && v.filter.trim() == self.filter_text.trim())
            .map(|v| v.name.as_str())
    }
}

/// Fila del Launchpad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LaunchItem {
    pub key: String,
    /// Pestaña que lo muestra; `None` si es de un repo que no está abierto.
    pub repo: Option<EntityId>,
    pub web_url: String,
    pub repo_name: String,
    /// Repo en el proveedor y cuenta con la que se ve (para pedir su CI).
    pub remote: RepoRef,
    pub account: Option<Account>,
    pub item: Item,
    pub title: String,
    pub author: String,
    pub avatar: Option<String>,
    /// Rama del PR.
    pub branch: Option<String>,
    pub reviewers: Vec<String>,
    pub updated: i64,
    pub draft: bool,
    pub pinned: bool,
    pub snoozed: bool,
}

/// Si una fila pasa el filtro. Las palabras del texto deben estar todas en
/// el título, el repo o la rama (o ser el número); `@yo` es cualquiera de
/// las cuentas conectadas.
pub(crate) fn matches_filter(filter: &PullFilter, item: &LaunchItem, mine: &[String]) -> bool {
    let is = |value: &str, name: &str| {
        let name = name.to_lowercase();
        if matches!(value, "yo" | "me") {
            mine.iter().any(|m| m.eq_ignore_ascii_case(&name))
        } else {
            name.contains(value)
        }
    };
    let number = match item.item {
        Item::Pull(n) | Item::Issue(n) => n.to_string(),
    };
    let haystack = format!(
        "{} {} {}",
        item.title.to_lowercase(),
        item.repo_name.to_lowercase(),
        item.branch.as_deref().unwrap_or_default().to_lowercase()
    );
    let text = filter
        .text
        .split_whitespace()
        .all(|word| haystack.contains(word) || word.trim_start_matches('#') == number);
    let author = filter.author.as_deref().is_none_or(|a| is(a, &item.author));
    let reviewer = filter.reviewer.as_deref().is_none_or(|r| {
        matches!(item.item, Item::Pull(_)) && item.reviewers.iter().any(|name| is(r, name))
    });
    text && author && reviewer
}

/// Clave estable de un PR o issue (no depende de la pestaña).
pub(crate) fn item_key(repo: &freekraken_hosting::RepoRef, item: Item) -> String {
    let (kind, number) = match item {
        Item::Pull(n) => ("pr", n),
        Item::Issue(n) => ("issue", n),
    };
    format!("{}/{}#{kind}{number}", repo.host, repo.full_name())
}

/// Deja un elemento por clave: el de la pestaña con menor `rank`; los de
/// repos sin pestaña, solo si ninguna lo muestra.
pub(crate) fn dedup_items<R: Ord>(items: &mut Vec<LaunchItem>, rank: impl Fn(EntityId) -> R) {
    items.sort_by(|a, b| {
        a.key
            .cmp(&b.key)
            .then_with(|| a.repo.is_none().cmp(&b.repo.is_none()))
            .then_with(|| a.repo.map(&rank).cmp(&b.repo.map(&rank)))
    });
    items.dedup_by(|later, first| later.key == first.key);
}

/// Filas de los PRs e issues dados, según lo que se muestra. Sin fijar ni
/// posponer: eso se marca después.
pub(crate) fn launch_items<'a>(
    repo: Option<EntityId>,
    account: Option<&Account>,
    pulls: impl Iterator<Item = (&'a RepoRef, &'a PullRequest)>,
    issues: impl Iterator<Item = (&'a RepoRef, &'a Issue)>,
    show: Show,
) -> Vec<LaunchItem> {
    let row = |remote: &RepoRef, item: Item, title: &str, author: &str| LaunchItem {
        key: item_key(remote, item),
        repo,
        web_url: String::new(),
        repo_name: remote.full_name(),
        remote: remote.clone(),
        account: account.cloned(),
        item,
        title: title.to_owned(),
        author: author.to_owned(),
        avatar: None,
        branch: None,
        reviewers: Vec::new(),
        updated: 0,
        draft: false,
        pinned: false,
        snoozed: false,
    };
    let mut items = Vec::new();
    if matches!(show, Show::All | Show::Pulls | Show::Snoozed) {
        items.extend(pulls.map(|(remote, pr)| LaunchItem {
            web_url: pr.web_url.clone(),
            updated: pr.updated,
            draft: pr.draft,
            avatar: pr.author_avatar.clone(),
            branch: Some(pr.source_branch.clone()).filter(|b| !b.is_empty()),
            reviewers: pr.reviewers.clone(),
            ..row(remote, Item::Pull(pr.number), &pr.title, &pr.author)
        }));
    }
    if matches!(show, Show::All | Show::Issues | Show::Snoozed) {
        items.extend(issues.map(|(remote, issue)| LaunchItem {
            web_url: issue.web_url.clone(),
            updated: issue.updated,
            avatar: issue.author_avatar.clone(),
            ..row(
                remote,
                Item::Issue(issue.number),
                &issue.title,
                &issue.author,
            )
        }));
    }
    items
}

/// Un repo abierto con cambios sin confirmar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WipItem {
    pub tab: usize,
    pub name: String,
    pub branch: Option<String>,
    pub staged: u32,
    /// Sin preparar, sin seguimiento y en conflicto.
    pub unstaged: u32,
}

/// El WIP de una pestaña, si tiene cambios.
pub(crate) fn wip_item(
    tab: usize,
    name: String,
    snapshot: &freekraken_repo_state::RepoSnapshot,
) -> Option<WipItem> {
    let status = &snapshot.status;
    if status.is_clean() {
        return None;
    }
    let branch = match &snapshot.refs.head {
        freekraken_git::Head::Branch { name, .. } => Some(name.clone()),
        freekraken_git::Head::Detached(_) => None,
    };
    Some(WipItem {
        tab,
        name,
        branch,
        staged: status.staged,
        unstaged: status.unstaged + status.untracked + status.conflicted,
    })
}

/// Ordena: fijados primero y luego lo más reciente.
pub(crate) fn sort_items(items: &mut [LaunchItem]) {
    items.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then(b.updated.cmp(&a.updated))
            .then(a.key.cmp(&b.key))
    });
}

impl Workspace {
    /// Crea la caja del filtro del Launchpad.
    pub(crate) fn init_launchpad(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(t("launchpad.filter")));
        self.hosting.launchpad.filter_changes = Some(cx.subscribe(
            &filter,
            |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.hosting.launchpad.filter_text = input.read(cx).value().to_string();
                    this.refresh_pull_statuses(cx);
                    cx.notify();
                }
            },
        ));
        self.hosting.launchpad.filter = Some(filter);
    }

    fn load_launchpad_views(&mut self) {
        match freekraken_db::accounts::launchpad_views(&self.services.db) {
            Ok(views) => self.hosting.launchpad.views = views,
            Err(err) => tracing::warn!(%err, "no se pudieron leer las vistas del Launchpad"),
        }
    }

    /// Aplica una vista guardada.
    fn apply_launchpad_view(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let launchpad = &mut self.hosting.launchpad;
        let Some(view) = launchpad.views.iter().find(|v| v.name == name).cloned() else {
            return;
        };
        launchpad.show = Show::from_id(&view.show);
        launchpad.filter_text.clone_from(&view.filter);
        if let Some(filter) = launchpad.filter.clone() {
            filter.update(cx, |input, cx| input.set_value(view.filter, window, cx));
        }
        self.refresh_pull_statuses(cx);
        cx.notify();
    }

    /// Pide un nombre y guarda lo que se muestra como vista.
    fn save_launchpad_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let initial = self
            .hosting
            .launchpad
            .current_view()
            .map_or_default(str::to_owned);
        self.prompt_text(
            t("launchpad.save_view"),
            t("launchpad.view_name"),
            initial,
            Rc::new(|this, name, _, cx| {
                let name = name.trim();
                if name.is_empty() {
                    return;
                }
                let launchpad = &this.hosting.launchpad;
                let saved = freekraken_db::accounts::save_launchpad_view(
                    &this.services.db,
                    name,
                    launchpad.show.id(),
                    launchpad.filter_text.trim(),
                );
                match saved {
                    Ok(()) => tracing::info!(
                        target: freekraken_telemetry::ACTIVITY_TARGET,
                        "{}",
                        t_with("launchpad.view_saved", &[("name", name)])
                    ),
                    Err(err) => tracing::warn!(%err, "no se pudo guardar la vista"),
                }
                this.load_launchpad_views();
                cx.notify();
            }),
            window,
            cx,
        );
    }

    fn delete_launchpad_view(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Err(err) = freekraken_db::accounts::delete_launchpad_view(&self.services.db, name) {
            tracing::warn!(%err, "no se pudo borrar la vista");
        }
        self.load_launchpad_views();
        cx.notify();
    }

    /// Usuarios de las cuentas conectadas (para `@yo`).
    fn my_logins(&self) -> Vec<String> {
        self.hosting
            .accounts
            .iter()
            .map(|(_, a)| a.username.clone())
            .collect()
    }

    pub(crate) fn load_launchpad_marks(&mut self) {
        match freekraken_db::accounts::launchpad_states(&self.services.db) {
            Ok(states) => {
                self.hosting.launchpad.marks = states
                    .into_iter()
                    .map(|s| (s.item_key.clone(), s))
                    .collect();
            }
            Err(err) => tracing::warn!(%err, "no se pudo leer el Launchpad"),
        }
    }

    /// Abre o cierra el Launchpad.
    pub fn toggle_launchpad(&mut self, cx: &mut Context<Self>) {
        let launchpad = &mut self.hosting.launchpad;
        launchpad.open = !launchpad.open;
        if launchpad.open {
            self.preferences = None;
            self.load_launchpad_marks();
            self.load_launchpad_views();
            let repos: Vec<_> = self.tabs.iter().map(|t| t.repo.clone()).collect();
            for repo in repos {
                self.sync_hosting(&repo, false, cx);
            }
            self.sync_account_items(false, cx);
            self.refresh_pull_statuses(cx);
        }
        cx.notify();
    }

    pub fn is_launchpad_open(&self) -> bool {
        self.hosting.launchpad.open
    }

    /// Elementos del Launchpad según los filtros.
    pub(crate) fn launchpad_items(&self) -> Vec<LaunchItem> {
        let now = freekraken_db::now_ms();
        let launchpad = &self.hosting.launchpad;
        let mark = |key: &str| launchpad.marks.get(key);
        let mut items = Vec::new();
        for (repo, hosting) in &self.hosting.repos {
            let pulls = hosting.prs.ready().map_or(&[][..], Vec::as_slice);
            let issues = hosting.issues.ready().map_or(&[][..], Vec::as_slice);
            let pulls = pulls.iter().map(|pr| (&hosting.repo, pr));
            let issues = issues.iter().map(|issue| (&hosting.repo, issue));
            let account = hosting.account.as_ref();
            items.extend(launch_items(
                Some(*repo),
                account,
                pulls,
                issues,
                launchpad.show,
            ));
        }
        for (id, entry) in &self.hosting.accounts_items {
            let account = self
                .hosting
                .accounts
                .iter()
                .find_map(|(a, account)| (a == id).then_some(account));
            if let Some(mine) = entry.items.ready() {
                let pulls = mine.pulls.iter().map(|(repo, pr)| (repo, pr));
                let issues = mine.issues.iter().map(|(repo, issue)| (repo, issue));
                items.extend(launch_items(None, account, pulls, issues, launchpad.show));
            }
        }
        for item in &mut items {
            item.pinned = mark(&item.key).is_some_and(|m| m.pinned);
            item.snoozed = mark(&item.key)
                .and_then(|m| m.snoozed_until_ms)
                .is_some_and(|until| until > now);
        }
        let filter = PullFilter::parse(&launchpad.filter_text, None);
        let mine = self.my_logins();
        let snoozed = launchpad.show == Show::Snoozed;
        items.retain(|i| i.snoozed == snoozed && matches_filter(&filter, i, &mine));
        // Un clon y un worktree del mismo remoto traen los mismos elementos:
        // se muestran una vez, desde la pestaña activa o la primera.
        let rank = |repo: EntityId| {
            let active = self
                .active_tab()
                .is_some_and(|t| t.repo.entity_id() == repo);
            let position = self
                .tabs
                .iter()
                .position(|t| t.repo.entity_id() == repo)
                .unwrap_or(usize::MAX);
            (!active, position)
        };
        dedup_items(&mut items, rank);
        sort_items(&mut items);
        items
    }

    /// Pestañas abiertas con cambios sin confirmar.
    pub(crate) fn launchpad_wips(&self, cx: &gpui::App) -> Vec<WipItem> {
        self.tabs
            .iter()
            .enumerate()
            .filter_map(|(ix, tab)| {
                let snapshot = tab.repo.read(cx).snapshot()?.clone();
                wip_item(ix, tab.title(cx), &snapshot)
            })
            .collect()
    }

    /// Hay datos de la cuenta guardados (sin conexión o aún sin recargar):
    /// la hora más antigua y el error, si lo hay.
    fn launchpad_stored(&self) -> Option<String> {
        let mut accounts = self.hosting.accounts_items.values();
        let cached_at = accounts.clone().filter_map(|a| a.cached_at).min();
        let offline = accounts.find_map(|a| a.offline.as_deref());
        crate::hosting::stored_data_hint(cached_at, offline)
    }

    pub(crate) fn set_pinned(&mut self, key: &str, pinned: bool, cx: &mut Context<Self>) {
        if let Err(err) = freekraken_db::accounts::set_pinned(&self.services.db, key, pinned) {
            tracing::warn!(%err, "no se pudo fijar");
        }
        self.load_launchpad_marks();
        cx.notify();
    }

    pub(crate) fn snooze(&mut self, key: &str, snooze: bool, cx: &mut Context<Self>) {
        let until = snooze.then(|| freekraken_db::now_ms() + SNOOZE_MS);
        if let Err(err) = freekraken_db::accounts::snooze(&self.services.db, key, until) {
            tracing::warn!(%err, "no se pudo posponer");
        }
        self.load_launchpad_marks();
        cx.notify();
    }

    fn open_launch_item(&mut self, item: &LaunchItem, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = item
            .repo
            .and_then(|repo| self.tabs.iter().position(|t| t.repo.entity_id() == repo))
        else {
            // De un repo que no está abierto: en el navegador.
            cx.open_url(&item.web_url);
            return;
        };
        self.hosting.launchpad.open = false;
        self.activate_tab(ix, window, cx);
        match item.item {
            Item::Pull(n) => self.open_pull(n, window, cx),
            Item::Issue(n) => self.open_issue(n, window, cx),
        }
    }

    #[allow(clippy::too_many_lines, reason = "vista declarativa")]
    pub(crate) fn render_launchpad(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let launchpad = &self.hosting.launchpad;
        let items = self.launchpad_items();
        let loading = self
            .hosting
            .repos
            .values()
            .any(|h| matches!(h.prs, crate::hosting::Remote::Loading));
        let views_menu = {
            let view = cx.entity();
            let views: Vec<String> = launchpad.views.iter().map(|v| v.name.clone()).collect();
            let current = launchpad.current_view().map(str::to_owned);
            Button::new("launchpad-views")
                .xsmall()
                .ghost()
                .icon(Icon::new(IconName::Layers))
                .label(current.clone().unwrap_or_else(|| t("launchpad.views")))
                .selected(current.is_some())
                .dropdown_menu(move |mut menu, _, _| {
                    if views.is_empty() {
                        menu =
                            menu.item(PopupMenuItem::new(t("launchpad.no_views")).disabled(true));
                    }
                    for name in &views {
                        let (apply, view) = (name.clone(), view.clone());
                        menu = menu.item(
                            PopupMenuItem::new(name.clone())
                                .checked(current.as_deref() == Some(name.as_str()))
                                .on_click(move |_, window, cx| {
                                    view.update(cx, |this, cx| {
                                        this.apply_launchpad_view(&apply, window, cx);
                                    });
                                }),
                        );
                    }
                    menu = menu.separator();
                    let save = view.clone();
                    menu = menu.item(PopupMenuItem::new(t("launchpad.save_view")).on_click(
                        move |_, window, cx| {
                            save.update(cx, |this, cx| this.save_launchpad_view(window, cx));
                        },
                    ));
                    if let Some(name) = current.clone() {
                        let delete = view.clone();
                        menu = menu.item(
                            PopupMenuItem::new(t_with("launchpad.delete_view", &[("name", &name)]))
                                .on_click(move |_, _, cx| {
                                    delete.update(cx, |this, cx| {
                                        this.delete_launchpad_view(&name, cx);
                                    });
                                }),
                        );
                    }
                    menu
                })
        };
        let header = h_flex()
            .h(px(40.))
            .px_3()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(Icon::new(IconName::Inbox).small())
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(t("launchpad.title")),
            )
            .child(div().w(px(12.)))
            .children(Show::ALL.into_iter().map(|show| {
                Button::new(SharedString::from(show.label()))
                    .xsmall()
                    .ghost()
                    .label(t(show.label()))
                    .selected(launchpad.show == show)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hosting.launchpad.show = show;
                        this.refresh_pull_statuses(cx);
                        cx.notify();
                    }))
            }))
            .child(div().flex_1())
            .when_some(launchpad.filter.clone(), |header, filter| {
                header.child(
                    div()
                        .w(px(260.))
                        .child(Input::new(&filter).xsmall().cleanable(true)),
                )
            })
            .child(views_menu)
            .child(
                Button::new("launchpad-refresh")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::RefreshCw))
                    .loading(loading)
                    .hint(t("launchpad.refresh"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_hosting(cx))),
            )
            .child(
                Button::new("launchpad-close")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::X))
                    .hint(t("launchpad.close"))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_launchpad(cx))),
            );
        let wips = if launchpad.show == Show::Wips {
            self.launchpad_wips(cx)
        } else {
            Vec::new()
        };
        let empty = if launchpad.show == Show::Wips {
            wips.is_empty().then(|| t("launchpad.no_wips"))
        } else if self.hosting.accounts.is_empty() {
            Some(t("launchpad.no_accounts"))
        } else if items.is_empty() {
            Some(t("launchpad.empty"))
        } else {
            None
        };
        let rows: Vec<_> = items
            .into_iter()
            .enumerate()
            .map(|(ix, item)| {
                let (icon, number) = match item.item {
                    Item::Pull(n) if item.draft => (IconName::GitPullRequestArrow, n),
                    Item::Pull(n) => (IconName::GitMerge, n),
                    Item::Issue(n) => (IconName::CircleAlert, n),
                };
                let date = jiff::Timestamp::from_second(item.updated).map_or_default(|ts| {
                    ts.to_zoned_datetime(jiff::tz::TimeZone::system())
                        .strftime("%Y-%m-%d")
                        .to_string()
                });
                let (pin_key, snooze_key) = (item.key.clone(), item.key.clone());
                let (pinned, snoozed) = (item.pinned, item.snoozed);
                let elsewhere = item.repo.is_none();
                let status = match item.item {
                    Item::Pull(n) => self.pull_status(&item.remote, n),
                    Item::Issue(_) => None,
                };
                let avatar = self.provider_avatar(item.avatar.as_deref(), cx);
                let open = item.clone();
                h_flex()
                    .id(("launch-item", ix))
                    .h(px(34.))
                    .px_3()
                    .gap_2()
                    .text_sm()
                    .border_b_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .when(snoozed, |s| s.opacity(0.6))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_launch_item(&open, window, cx);
                    }))
                    .child(Icon::new(icon).xsmall().text_color(theme.muted_foreground))
                    .child(
                        div()
                            .w(px(200.))
                            .flex_shrink_0()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{} #{number}", item.repo_name)),
                    )
                    .child(status_cell(ix, status, &theme))
                    .child(div().flex_1().min_w_0().truncate().child(item.title))
                    .when_some(item.branch.clone(), |row, branch| {
                        row.child(
                            div()
                                .id(("launch-branch", ix))
                                .max_w(px(180.))
                                .flex_shrink_0()
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(branch.clone())
                                .tooltip(move |window, cx| {
                                    gpui::component::tooltip::Tooltip::new(t_with(
                                        "launchpad.branch",
                                        &[("branch", &branch)],
                                    ))
                                    .build(window, cx)
                                }),
                        )
                    })
                    .when(elsewhere, |row| {
                        row.child(
                            div()
                                .id(("launch-web", ix))
                                .flex_shrink_0()
                                .child(
                                    Icon::new(IconName::ExternalLink)
                                        .xsmall()
                                        .text_color(theme.muted_foreground),
                                )
                                .tooltip(|window, cx| {
                                    gpui::component::tooltip::Tooltip::new(t("launchpad.not_open"))
                                        .build(window, cx)
                                }),
                        )
                    })
                    .when_some(avatar, |row, image| {
                        row.child(img(image).size(px(16.)).rounded_full().flex_shrink_0())
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{} · {date}", item.author)),
                    )
                    .child(
                        Button::new(("launch-pin", ix))
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(if pinned {
                                IconName::PinOff
                            } else {
                                IconName::Pin
                            }))
                            .hint(t(if pinned {
                                "launchpad.unpin"
                            } else {
                                "launchpad.pin"
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.set_pinned(&pin_key, !pinned, cx);
                            })),
                    )
                    .child(
                        Button::new(("launch-snooze", ix))
                            .xsmall()
                            .ghost()
                            .icon(Icon::new(if snoozed {
                                IconName::Eye
                            } else {
                                IconName::EyeOff
                            }))
                            .hint(t(if snoozed {
                                "launchpad.unsnooze"
                            } else {
                                "launchpad.snooze"
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.snooze(&snooze_key, !snoozed, cx);
                            })),
                    )
            })
            .collect();
        let wip_rows = wips.into_iter().map(|wip| {
            let tab = wip.tab;
            let counts = freekraken_i18n::t_with(
                "launchpad.wip_counts",
                &[
                    ("staged", &wip.staged.to_string()),
                    ("unstaged", &wip.unstaged.to_string()),
                ],
            );
            h_flex()
                .id(("launch-wip", tab))
                .h(px(34.))
                .px_3()
                .gap_2()
                .text_sm()
                .border_b_1()
                .border_color(theme.border)
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.hosting.launchpad.open = false;
                    this.activate_tab(tab, window, cx);
                }))
                .child(
                    Icon::new(IconName::GitBranch)
                        .xsmall()
                        .text_color(theme.muted_foreground),
                )
                .child(div().w(px(200.)).flex_shrink_0().truncate().child(wip.name))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(wip.branch.unwrap_or_else(|| t("launchpad.detached"))),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(counts),
                )
        });
        let stored = self.launchpad_stored();
        v_flex()
            .id("launchpad")
            .size_full()
            .child(header)
            .when_some(empty, |this, text| {
                this.child(
                    div()
                        .p_6()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(text),
                )
            })
            .child(
                v_flex()
                    .id("launchpad-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows)
                    .children(wip_rows),
            )
            .child(
                h_flex()
                    .px_3()
                    .py_1()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(freekraken_i18n::t_count(
                        "launchpad.scope",
                        self.hosting.repos.len(),
                        &[],
                    ))
                    .when_some(stored, |footer, hint| {
                        footer.child(div().flex_1()).child(
                            div()
                                .id("launchpad-stored")
                                .cursor_pointer()
                                .child(hint)
                                .on_click(cx.listener(|this, _, _, cx| this.refresh_hosting(cx))),
                        )
                    }),
            )
            .into_any_element()
    }
}

/// Celda de estado de un PR: checks y revisiones (vacía en las issues o
/// mientras no se conoce).
pub(crate) fn status_cell(
    ix: usize,
    status: Option<crate::pull_status::PullStatus>,
    theme: &gpui::component::Theme,
) -> AnyElement {
    use crate::pull_status::{checks_icon, review_icon};
    let mut cell = h_flex().w(px(36.)).flex_shrink_0().gap_0p5();
    let Some(status) = status else {
        return cell.into_any_element();
    };
    if let Some(checks) = status.checks {
        let (icon, key) = checks_icon(checks);
        let color = match checks {
            freekraken_hosting::CheckStatus::Success => theme.success,
            freekraken_hosting::CheckStatus::Failure => theme.danger,
            freekraken_hosting::CheckStatus::Pending => theme.warning,
            freekraken_hosting::CheckStatus::Neutral => theme.muted_foreground,
        };
        cell = cell.child(
            div()
                .id(("launch-ci", ix))
                .child(Icon::new(icon).xsmall().text_color(color))
                .tooltip(move |window, cx| {
                    gpui::component::tooltip::Tooltip::new(t(key)).build(window, cx)
                }),
        );
    }
    if let Some(review) = status.review {
        let (icon, key) = review_icon(review);
        cell = cell.child(
            div()
                .id(("launch-review", ix))
                .child(Icon::new(icon).xsmall().text_color(theme.muted_foreground))
                .tooltip(move |window, cx| {
                    gpui::component::tooltip::Tooltip::new(t(key)).build(window, cx)
                }),
        );
    }
    cell.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &str, pinned: bool, updated: i64) -> LaunchItem {
        LaunchItem {
            key: key.to_owned(),
            repo: Some(EntityId::from(1u64)),
            web_url: String::new(),
            repo_name: "a/b".into(),
            remote: freekraken_hosting::RepoRef {
                kind: freekraken_hosting::ProviderKind::GitHub,
                host: "github.com".into(),
                owner: "a".into(),
                name: "b".into(),
            },
            account: None,
            item: Item::Pull(1),
            title: String::new(),
            author: String::new(),
            avatar: None,
            branch: None,
            reviewers: Vec::new(),
            updated,
            draft: false,
            pinned,
            snoozed: false,
        }
    }

    #[test]
    fn rows_are_filtered_by_text_author_and_reviewer() {
        let mut pr = item("a", false, 1);
        pr.item = Item::Pull(42);
        pr.title = "Arreglar el login".into();
        pr.author = "Ana".into();
        pr.branch = Some("fix/sesion".into());
        pr.reviewers = vec!["yo".into(), "luis".into()];
        let mine = vec!["yo".to_owned()];
        let passes = |text: &str| matches_filter(&PullFilter::parse(text, None), &pr, &mine);
        assert!(passes(""));
        assert!(passes("login"));
        assert!(passes("LOGIN a/b"), "palabras en el título y el repo");
        assert!(passes("sesion"), "la rama cuenta");
        assert!(passes("#42"));
        assert!(!passes("login otra"));
        assert!(passes("autor:ana"));
        assert!(!passes("autor:@yo"));
        assert!(passes("revisor:@yo"));
        assert!(passes("reviewer:@me login"));
        assert!(!passes("revisor:pepe"));
        let mut issue = pr.clone();
        issue.item = Item::Issue(3);
        assert!(!matches_filter(
            &PullFilter::parse("revisor:@yo", None),
            &issue,
            &mine
        ));
    }

    #[test]
    fn show_ids_round_trip() {
        for show in Show::ALL {
            assert_eq!(Show::from_id(show.id()), show);
        }
        assert_eq!(Show::from_id("otra"), Show::All);
    }

    #[test]
    fn pinned_items_come_first_then_newest() {
        let mut items = vec![item("a", false, 5), item("b", true, 1), item("c", false, 9)];
        sort_items(&mut items);
        let keys: Vec<_> = items.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys, ["b", "c", "a"]);
    }

    #[test]
    fn items_shared_by_several_tabs_appear_once() {
        let mut other = item("a", false, 5);
        other.repo = Some(EntityId::from(2u64));
        let mut account = item("a", false, 5);
        account.repo = None;
        let mut items = vec![account, item("a", false, 5), other, item("b", false, 1)];
        // La pestaña 2 es la activa: gana. El de la cuenta sobra.
        dedup_items(&mut items, |repo| repo != EntityId::from(2u64));
        let kept: Vec<_> = items.iter().map(|i| (i.key.as_str(), i.repo)).collect();
        assert_eq!(
            kept,
            [
                ("a", Some(EntityId::from(2u64))),
                ("b", Some(EntityId::from(1u64)))
            ]
        );
    }

    #[test]
    fn account_items_of_closed_repos_are_kept_and_filtered_by_kind() {
        let remote = freekraken_hosting::RepoRef {
            kind: freekraken_hosting::ProviderKind::GitLab,
            host: "gitlab.com".into(),
            owner: "ana".into(),
            name: "api".into(),
        };
        let pr: PullRequest = serde_json::from_value(serde_json::json!({
            "number": 3, "title": "Login", "body": "", "state": "Open", "draft": true,
            "author": "ana", "source_branch": "a", "target_branch": "main",
            "from_fork": false, "source_clone_url": null,
            "web_url": "https://gitlab.com/ana/api/-/merge_requests/3",
            "updated": 7, "labels": [], "reviewers": []
        }))
        .unwrap();
        let issue: Issue = serde_json::from_value(serde_json::json!({
            "number": 4, "title": "Caída", "body": "", "state": "Open", "author": "bea",
            "web_url": "https://gitlab.com/ana/api/-/issues/4", "updated": 9,
            "labels": []
        }))
        .unwrap();
        let pulls = [(remote.clone(), pr)];
        let issues = [(remote, issue)];
        let all = launch_items(
            None,
            None,
            pulls.iter().map(|(r, p)| (r, p)),
            issues.iter().map(|(r, i)| (r, i)),
            Show::All,
        );
        let mut items = all.clone();
        dedup_items(&mut items, |_| 0);
        assert_eq!(items.len(), 2, "sin pestaña que los muestre, se quedan");
        assert_eq!(all[0].key, "gitlab.com/ana/api#pr3");
        assert!(all[0].draft && all[0].repo.is_none());
        assert_eq!(all[1].web_url, "https://gitlab.com/ana/api/-/issues/4");
        let only_issues = launch_items(
            None,
            None,
            pulls.iter().map(|(r, p)| (r, p)),
            issues.iter().map(|(r, i)| (r, i)),
            Show::Issues,
        );
        assert_eq!(only_issues.len(), 1);
        let wips = launch_items(
            None,
            None,
            pulls.iter().map(|(r, p)| (r, p)),
            issues.iter().map(|(r, i)| (r, i)),
            Show::Wips,
        );
        assert!(wips.is_empty());
    }

    #[test]
    fn keys_identify_provider_repo_and_kind() {
        let repo = freekraken_hosting::RepoRef {
            kind: freekraken_hosting::ProviderKind::GitHub,
            host: "github.com".into(),
            owner: "ana".into(),
            name: "web".into(),
        };
        assert_eq!(item_key(&repo, Item::Issue(7)), "github.com/ana/web#issue7");
    }
}

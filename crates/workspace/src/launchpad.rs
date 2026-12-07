//! Launchpad: los PRs e issues abiertos de todos los repos con cuenta y los
//! de la cuenta en otros repos, en una sola lista, con fijar y posponer; y
//! los cambios sin confirmar de las pestañas abiertas.

use std::collections::HashMap;

use freekraken_i18n::t;
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, EntityId, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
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
}

#[derive(Default)]
pub(crate) struct LaunchpadState {
    pub open: bool,
    pub show: Show,
    pub show_snoozed: bool,
    /// Fijados y pospuestos, por clave de elemento.
    pub marks: HashMap<String, freekraken_db::accounts::LaunchpadState>,
}

/// Fila del Launchpad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LaunchItem {
    pub key: String,
    /// Pestaña que lo muestra; `None` si es de un repo que no está abierto.
    pub repo: Option<EntityId>,
    pub web_url: String,
    pub repo_name: String,
    pub item: Item,
    pub title: String,
    pub author: String,
    pub updated: i64,
    pub draft: bool,
    pub pinned: bool,
    pub snoozed: bool,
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
    pulls: impl Iterator<Item = (&'a RepoRef, &'a PullRequest)>,
    issues: impl Iterator<Item = (&'a RepoRef, &'a Issue)>,
    show: Show,
) -> Vec<LaunchItem> {
    let row = |remote: &RepoRef, item: Item, title: &str, author: &str| LaunchItem {
        key: item_key(remote, item),
        repo,
        web_url: String::new(),
        repo_name: remote.full_name(),
        item,
        title: title.to_owned(),
        author: author.to_owned(),
        updated: 0,
        draft: false,
        pinned: false,
        snoozed: false,
    };
    let mut items = Vec::new();
    if matches!(show, Show::All | Show::Pulls) {
        items.extend(pulls.map(|(remote, pr)| LaunchItem {
            web_url: pr.web_url.clone(),
            updated: pr.updated,
            draft: pr.draft,
            ..row(remote, Item::Pull(pr.number), &pr.title, &pr.author)
        }));
    }
    if matches!(show, Show::All | Show::Issues) {
        items.extend(issues.map(|(remote, issue)| LaunchItem {
            web_url: issue.web_url.clone(),
            updated: issue.updated,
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
            let repos: Vec<_> = self.tabs.iter().map(|t| t.repo.clone()).collect();
            for repo in repos {
                self.sync_hosting(&repo, false, cx);
            }
            self.sync_account_items(false, cx);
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
            items.extend(launch_items(Some(*repo), pulls, issues, launchpad.show));
        }
        for account in self.hosting.accounts_items.values() {
            if let Some(mine) = account.items.ready() {
                let pulls = mine.pulls.iter().map(|(repo, pr)| (repo, pr));
                let issues = mine.issues.iter().map(|(repo, issue)| (repo, issue));
                items.extend(launch_items(None, pulls, issues, launchpad.show));
            }
        }
        for item in &mut items {
            item.pinned = mark(&item.key).is_some_and(|m| m.pinned);
            item.snoozed = mark(&item.key)
                .and_then(|m| m.snoozed_until_ms)
                .is_some_and(|until| until > now);
        }
        items.retain(|i| launchpad.show_snoozed || !i.snoozed);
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
        let shows = [
            (Show::All, "launchpad.all"),
            (Show::Pulls, "launchpad.pulls"),
            (Show::Issues, "launchpad.issues"),
            (Show::Wips, "launchpad.wips"),
        ];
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
            .children(shows.into_iter().map(|(show, key)| {
                Button::new(SharedString::from(key))
                    .xsmall()
                    .ghost()
                    .label(t(key))
                    .selected(launchpad.show == show)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hosting.launchpad.show = show;
                        cx.notify();
                    }))
            }))
            .child(
                Button::new("launchpad-snoozed")
                    .xsmall()
                    .ghost()
                    .label(t("launchpad.show_snoozed"))
                    .selected(launchpad.show_snoozed)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let launchpad = &mut this.hosting.launchpad;
                        launchpad.show_snoozed = !launchpad.show_snoozed;
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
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
        let rows = items.into_iter().enumerate().map(|(ix, item)| {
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
                .child(div().flex_1().min_w_0().truncate().child(item.title))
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
        });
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

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &str, pinned: bool, updated: i64) -> LaunchItem {
        LaunchItem {
            key: key.to_owned(),
            repo: Some(EntityId::from(1u64)),
            web_url: String::new(),
            repo_name: "a/b".into(),
            item: Item::Pull(1),
            title: String::new(),
            author: String::new(),
            updated,
            draft: false,
            pinned,
            snoozed: false,
        }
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
            pulls.iter().map(|(r, p)| (r, p)),
            issues.iter().map(|(r, i)| (r, i)),
            Show::Issues,
        );
        assert_eq!(only_issues.len(), 1);
        let wips = launch_items(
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

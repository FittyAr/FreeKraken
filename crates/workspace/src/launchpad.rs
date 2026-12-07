//! Launchpad: los PRs e issues abiertos de todos los repos con cuenta, en
//! una sola lista, con fijar y posponer.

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
    pub repo: EntityId,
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

/// Deja un elemento por clave: el de la pestaña con menor `rank`.
pub(crate) fn dedup_items<R: Ord>(items: &mut Vec<LaunchItem>, rank: impl Fn(EntityId) -> R) {
    items.sort_by(|a, b| {
        a.key
            .cmp(&b.key)
            .then_with(|| rank(a.repo).cmp(&rank(b.repo)))
    });
    items.dedup_by(|later, first| later.key == first.key);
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
            let name = hosting.repo.full_name();
            let mut push = |item: Item, title: &str, author: &str, updated: i64, draft: bool| {
                let key = item_key(&hosting.repo, item);
                let pinned = mark(&key).is_some_and(|m| m.pinned);
                let snoozed = mark(&key)
                    .and_then(|m| m.snoozed_until_ms)
                    .is_some_and(|until| until > now);
                items.push(LaunchItem {
                    key,
                    repo: *repo,
                    repo_name: name.clone(),
                    item,
                    title: title.to_owned(),
                    author: author.to_owned(),
                    updated,
                    draft,
                    pinned,
                    snoozed,
                });
            };
            if launchpad.show != Show::Issues
                && let Some(prs) = hosting.prs.ready()
            {
                for pr in prs {
                    push(
                        Item::Pull(pr.number),
                        &pr.title,
                        &pr.author,
                        pr.updated,
                        pr.draft,
                    );
                }
            }
            if launchpad.show != Show::Pulls
                && let Some(issues) = hosting.issues.ready()
            {
                for issue in issues {
                    push(
                        Item::Issue(issue.number),
                        &issue.title,
                        &issue.author,
                        issue.updated,
                        false,
                    );
                }
            }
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
        let Some(ix) = self
            .tabs
            .iter()
            .position(|t| t.repo.entity_id() == item.repo)
        else {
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
        let empty = if self.hosting.accounts.is_empty() {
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
                    .children(rows),
            )
            .child(
                div()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(freekraken_i18n::t_count(
                        "launchpad.scope",
                        self.hosting.repos.len(),
                        &[],
                    )),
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
            repo: EntityId::from(1u64),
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
        other.repo = EntityId::from(2u64);
        let mut items = vec![item("a", false, 5), other, item("b", false, 1)];
        // La pestaña 2 es la activa: gana.
        dedup_items(&mut items, |repo| repo != EntityId::from(2u64));
        let kept: Vec<_> = items.iter().map(|i| (i.key.as_str(), i.repo)).collect();
        assert_eq!(
            kept,
            [("a", EntityId::from(2u64)), ("b", EntityId::from(1u64))]
        );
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

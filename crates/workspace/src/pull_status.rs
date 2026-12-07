//! Estado de CI y de revisión de cada PR, para la columna del Launchpad,
//! los iconos de la lista de PRs y la insignia del PR de la rama actual.
//!
//! Las listas de los proveedores no traen el estado de los checks: se pide
//! el detalle de cada PR en segundo plano, solo de los que cambiaron desde
//! la última vez (o tenían checks en curso), y se guarda en la caché de
//! hosting para mostrarlo al abrir y sin conexión.

use std::collections::HashMap;

use freekraken_hosting::{
    Account, CheckStatus, HostError, PullRequest, RepoRef, Review, ReviewVerdict, latest_verdicts,
};
use freekraken_i18n::{t, t_with};
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _};
use gpui::{
    AnyElement, App, AppContext as _, Context, InteractiveElement as _, IntoElement as _,
    Styled as _,
};
use serde::{Deserialize, Serialize};

use crate::Workspace;
use crate::hosting::{cache_key, recall, remember};
use crate::launchpad::item_key;
use crate::pulls::Item;

/// PRs que se piden como máximo en cada tanda (dos llamadas por PR).
const MAX_PER_ROUND: usize = 40;

/// Cada cuánto se vuelve a mirar un PR con checks en curso.
const PENDING_RECHECK_MS: i64 = 3 * 60 * 1000;

/// Lo que se sabe de un PR.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PullStatus {
    /// Fecha de actualización del PR cuando se miró.
    pub updated: i64,
    pub checks: Option<CheckStatus>,
    pub review: Option<ReviewVerdict>,
    pub fetched_ms: i64,
}

/// Estados conocidos y los que se están pidiendo, por clave de elemento.
#[derive(Default)]
pub(crate) struct PullStatuses {
    pub known: HashMap<String, PullStatus>,
    pub loading: std::collections::HashSet<String>,
}

/// Un PR del que se quiere el estado.
#[derive(Debug, Clone)]
pub(crate) struct Wanted {
    pub account: Account,
    pub repo: RepoRef,
    pub number: u64,
    pub updated: i64,
}

impl Wanted {
    fn key(&self) -> String {
        item_key(&self.repo, Item::Pull(self.number))
    }

    fn cache_key(&self) -> String {
        cache_key(
            &self.account,
            Some(&self.repo),
            &format!("status:{}", self.number),
        )
    }
}

/// Si hay que (volver a) pedir el estado de un PR.
pub(crate) fn needs_status(prev: Option<&PullStatus>, updated: i64, now_ms: i64) -> bool {
    prev.is_none_or(|prev| {
        prev.updated != updated
            || (prev.checks == Some(CheckStatus::Pending)
                && now_ms.saturating_sub(prev.fetched_ms) >= PENDING_RECHECK_MS)
    })
}

/// Resumen de las revisiones: si alguien pide cambios, eso; si no, si
/// alguien aprobó; si solo hay comentarios, comentado.
pub(crate) fn review_summary(reviews: &[Review]) -> Option<ReviewVerdict> {
    let verdicts = latest_verdicts(reviews);
    let any = |v| verdicts.iter().any(|(_, verdict)| *verdict == v);
    if any(ReviewVerdict::RequestChanges) {
        Some(ReviewVerdict::RequestChanges)
    } else if any(ReviewVerdict::Approve) {
        Some(ReviewVerdict::Approve)
    } else if verdicts.is_empty() {
        None
    } else {
        Some(ReviewVerdict::Comment)
    }
}

/// Icono y clave de texto del estado de los checks.
pub(crate) fn checks_icon(status: CheckStatus) -> (IconName, &'static str) {
    match status {
        CheckStatus::Success => (IconName::CircleCheck, "pulls.ci_success"),
        CheckStatus::Failure => (IconName::CircleX, "pulls.ci_failure"),
        CheckStatus::Pending => (IconName::Clock, "pulls.ci_pending"),
        CheckStatus::Neutral => (IconName::CircleDot, "pulls.ci_neutral"),
    }
}

/// Icono y clave de texto del resumen de revisiones.
pub(crate) fn review_icon(verdict: ReviewVerdict) -> (IconName, &'static str) {
    match verdict {
        ReviewVerdict::Approve => (IconName::ThumbsUp, "pulls.review_approved"),
        ReviewVerdict::RequestChanges => (IconName::FileDiff, "pulls.review_changes"),
        ReviewVerdict::Comment => (IconName::MessageSquare, "pulls.review_commented"),
    }
}

/// PR abierto de `branch` entre `prs`: el del mismo repo (no de un fork).
pub(crate) fn pull_of_branch<'a>(prs: &'a [PullRequest], branch: &str) -> Option<&'a PullRequest> {
    prs.iter()
        .find(|pr| !pr.from_fork && pr.source_branch == branch)
}

impl Workspace {
    /// PR abierto de la rama actual del repo activo.
    pub(crate) fn current_branch_pull(&self, cx: &App) -> Option<PullRequest> {
        let tab = self.active_tab()?;
        let repo = tab.repo.read(cx);
        let branch = repo.snapshot()?.refs.head.branch_name()?.to_owned();
        let prs = self.active_hosting()?.prs.ready()?;
        pull_of_branch(prs, &branch).cloned()
    }

    /// Insignia de la barra con el PR de la rama actual y el estado
    /// combinado de sus checks; un clic lo abre.
    pub(crate) fn render_branch_pull(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pr = self.current_branch_pull(cx)?;
        let number = pr.number;
        let status = self
            .active_hosting()
            .and_then(|h| self.pull_status(&h.repo, number));
        let theme = cx.theme();
        let (icon, color, state) = match status.and_then(|s| s.checks) {
            Some(checks) => {
                let (icon, key) = checks_icon(checks);
                let color = match checks {
                    CheckStatus::Success => theme.success,
                    CheckStatus::Failure => theme.danger,
                    CheckStatus::Pending => theme.warning,
                    CheckStatus::Neutral => theme.muted_foreground,
                };
                (icon, color, t(key))
            }
            None => (
                IconName::GitMerge,
                theme.muted_foreground,
                t("pulls.ci_unknown"),
            ),
        };
        let mut tip = t_with(
            "pulls.branch_badge",
            &[("number", &number.to_string()), ("title", &pr.title)],
        );
        tip.push('\n');
        tip.push_str(&state);
        if let Some(review) = status.and_then(|s| s.review) {
            tip.push_str(" · ");
            tip.push_str(&t(review_icon(review).1));
        }
        Some(
            Button::new("branch-pull")
                .debug_selector(|| "toolbar-branch-pull".into())
                .ghost()
                .small()
                .icon(Icon::new(icon).text_color(color))
                .label(format!("#{number}"))
                .tooltip(tip)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.hosting.launchpad.open = false;
                    this.open_pull(number, window, cx);
                }))
                .into_any_element(),
        )
    }

    /// Estado conocido del PR `number` de `repo`.
    pub(crate) fn pull_status(&self, repo: &RepoRef, number: u64) -> Option<PullStatus> {
        let key = item_key(repo, Item::Pull(number));
        self.hosting.statuses.known.get(&key).copied()
    }

    /// Pide en segundo plano el estado de los PRs de `wanted` que no se
    /// conocen o cambiaron. Lo guardado en la caché se usa al momento.
    pub(crate) fn request_pull_statuses(&mut self, wanted: Vec<Wanted>, cx: &mut Context<Self>) {
        let now = freekraken_db::now_ms();
        let db = self.services.db.clone();
        let mut due = Vec::new();
        for want in wanted {
            let key = want.key();
            if self.hosting.statuses.loading.contains(&key) {
                continue;
            }
            let statuses = &mut self.hosting.statuses.known;
            if !statuses.contains_key(&key)
                && let Some(cached) = recall::<PullStatus>(&db, &want.cache_key())
            {
                statuses.insert(key.clone(), cached.value);
            }
            if needs_status(statuses.get(&key), want.updated, now) {
                due.push(want);
            }
        }
        due.sort_by_key(|w| std::cmp::Reverse(w.updated));
        due.truncate(MAX_PER_ROUND);
        if due.is_empty() {
            return;
        }
        // Una tarea por cuenta, que pide sus PRs uno tras otro.
        let mut by_account: HashMap<String, (Account, Vec<Wanted>)> = HashMap::new();
        for want in due {
            self.hosting.statuses.loading.insert(want.key());
            by_account
                .entry(want.account.key())
                .or_insert_with(|| (want.account.clone(), Vec::new()))
                .1
                .push(want);
        }
        for (account, wanted) in by_account.into_values() {
            let host = self.host_for(&account);
            let db = db.clone();
            let task = cx.background_spawn(async move {
                let mut found = Vec::new();
                let Ok(host) = host else {
                    return (wanted, found);
                };
                for want in &wanted {
                    let detail = match host.pull_request(&want.repo, want.number) {
                        Ok(detail) => detail,
                        // Sin conexión se deja de intentar en esta tanda.
                        Err(HostError::Network(_)) => break,
                        Err(_) => continue,
                    };
                    let reviews = host.reviews(&want.repo, want.number).unwrap_or_default();
                    let status = PullStatus {
                        updated: detail.pr.updated,
                        checks: CheckStatus::combine(&detail.checks),
                        review: review_summary(&reviews),
                        fetched_ms: freekraken_db::now_ms(),
                    };
                    remember(&db, &want.cache_key(), &status);
                    found.push((want.key(), status));
                }
                (wanted, found)
            });
            cx.spawn(async move |this, cx| {
                let (wanted, found) = task.await;
                let _ = this.update(cx, |this, cx| {
                    let statuses = &mut this.hosting.statuses;
                    for want in &wanted {
                        statuses.loading.remove(&want.key());
                    }
                    statuses.known.extend(found);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// Pide el estado de los PRs que se ven: los del Launchpad (si está
    /// abierto) y los del repo activo.
    pub(crate) fn refresh_pull_statuses(&mut self, cx: &mut Context<Self>) {
        let mut wanted = Vec::new();
        if self.hosting.launchpad.open {
            wanted.extend(self.launchpad_items().into_iter().filter_map(|item| {
                let Item::Pull(number) = item.item else {
                    return None;
                };
                Some(Wanted {
                    account: item.account?,
                    repo: item.remote,
                    number,
                    updated: item.updated,
                })
            }));
        }
        if let Some(hosting) = self.active_hosting()
            && let (Some(account), Some(prs)) = (&hosting.account, hosting.prs.ready())
        {
            wanted.extend(prs.iter().map(|pr| Wanted {
                account: account.clone(),
                repo: hosting.repo.clone(),
                number: pr.number,
                updated: pr.updated,
            }));
        }
        self.request_pull_statuses(wanted, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn review(author: &str, verdict: ReviewVerdict) -> Review {
        Review {
            author: author.into(),
            verdict,
            body: String::new(),
            submitted: 0,
            author_avatar: None,
        }
    }

    #[test]
    fn statuses_are_requested_again_only_when_they_may_have_changed() {
        let status = |updated, checks, fetched_ms| PullStatus {
            updated,
            checks,
            review: None,
            fetched_ms,
        };
        let now = 10 * PENDING_RECHECK_MS;
        assert!(needs_status(None, 1, now));
        let done = status(1, Some(CheckStatus::Success), now);
        assert!(!needs_status(Some(&done), 1, now));
        assert!(needs_status(Some(&done), 2, now), "el PR cambió");
        let running = status(1, Some(CheckStatus::Pending), now - 1000);
        assert!(!needs_status(Some(&running), 1, now), "se miró hace poco");
        let old = status(1, Some(CheckStatus::Pending), now - PENDING_RECHECK_MS);
        assert!(needs_status(Some(&old), 1, now));
    }

    #[test]
    fn the_branch_pull_is_the_one_from_this_repo() {
        let pr = |number: u64, branch: &str, from_fork: bool| -> PullRequest {
            serde_json::from_value(serde_json::json!({
                "number": number, "title": "t", "body": "", "state": "Open", "draft": false,
                "author": "a", "source_branch": branch, "target_branch": "main",
                "from_fork": from_fork, "source_clone_url": null, "web_url": "",
                "updated": 0, "labels": [], "reviewers": []
            }))
            .unwrap()
        };
        let prs = [
            pr(1, "feature", true),
            pr(2, "feature", false),
            pr(3, "otra", false),
        ];
        assert_eq!(pull_of_branch(&prs, "feature").map(|p| p.number), Some(2));
        assert_eq!(pull_of_branch(&prs, "main").map(|p| p.number), None);
    }

    #[test]
    fn reviews_are_summarised() {
        assert_eq!(review_summary(&[]), None);
        assert_eq!(
            review_summary(&[review("a", ReviewVerdict::Comment)]),
            Some(ReviewVerdict::Comment)
        );
        assert_eq!(
            review_summary(&[
                review("a", ReviewVerdict::Approve),
                review("b", ReviewVerdict::Comment)
            ]),
            Some(ReviewVerdict::Approve)
        );
        assert_eq!(
            review_summary(&[
                review("a", ReviewVerdict::Approve),
                review("b", ReviewVerdict::RequestChanges),
            ]),
            Some(ReviewVerdict::RequestChanges)
        );
    }
}

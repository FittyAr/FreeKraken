//! Avisos antes del commit (COMMIT-09): rama protegida en el proveedor,
//! reglas del repo sobre el mensaje o el email del autor, y un email que no
//! es de ninguna cuenta conectada. Solo avisan: el commit se puede hacer
//! igual (el proveedor decide al hacer push).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use freekraken_hosting::{Account, BranchRules, HostError, RepoRef, RulePattern};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::Repository;
use freekraken_ui::IconName;
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EntityId, IntoElement, ParentElement as _,
    Styled as _, div,
};

use crate::Workspace;

/// Cada cuánto se vuelven a pedir las reglas de una rama.
const RULES_TTL: Duration = Duration::from_mins(15);

/// Lo que se sabe para avisar antes del commit en un repo.
#[derive(Debug, Clone, Default)]
pub(crate) struct CommitCheck {
    /// Rama a la que se refieren las reglas.
    pub branch: String,
    pub rules: Option<BranchRules>,
    /// `user.email` del repo.
    pub email: Option<String>,
    /// Emails de la cuenta del repo; `None` si el proveedor no los da.
    pub account_emails: Option<Vec<String>>,
    pub loaded_at: Option<Instant>,
    pub loading: bool,
}

/// Avisos del commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CommitWarning {
    Protected(String),
    /// Está entre las protegidas de las preferencias.
    ProtectedHere(String),
    Message(String),
    Email(String, String),
    UnknownEmail(String),
}

impl CommitWarning {
    fn text(&self) -> String {
        match self {
            CommitWarning::Protected(branch) => t_with("wip.warn_protected", &[("branch", branch)]),
            CommitWarning::ProtectedHere(branch) => {
                t_with("wip.warn_protected_here", &[("branch", branch)])
            }
            CommitWarning::Message(rule) => t_with("wip.warn_message", &[("rule", rule)]),
            CommitWarning::Email(email, rule) => {
                t_with("wip.warn_email_rule", &[("email", email), ("rule", rule)])
            }
            CommitWarning::UnknownEmail(email) => {
                t_with("wip.warn_unknown_email", &[("email", email)])
            }
        }
    }
}

/// Descripción legible de una regla.
fn describe(rule: &RulePattern) -> String {
    use freekraken_hosting::PatternOperator;
    let key = match (rule.operator, rule.negate) {
        (PatternOperator::StartsWith, false) => "wip.rule_starts",
        (PatternOperator::StartsWith, true) => "wip.rule_not_starts",
        (PatternOperator::EndsWith, false) => "wip.rule_ends",
        (PatternOperator::EndsWith, true) => "wip.rule_not_ends",
        (PatternOperator::Contains, false) => "wip.rule_contains",
        (PatternOperator::Contains, true) => "wip.rule_not_contains",
        (PatternOperator::Regex, false) => "wip.rule_regex",
        (PatternOperator::Regex, true) => "wip.rule_not_regex",
    };
    t_with(key, &[("pattern", &rule.pattern)])
}

/// Si `email` es de la cuenta: coincide con uno de sus emails, sin
/// distinguir mayúsculas.
fn known_email(email: &str, emails: &[String]) -> bool {
    emails.iter().any(|e| e.eq_ignore_ascii_case(email))
}

/// Avisos para un commit con `message` según `check`.
pub(crate) fn commit_warnings(check: &CommitCheck, message: &str) -> Vec<CommitWarning> {
    let mut out = Vec::new();
    if let Some(rules) = &check.rules {
        if rules.protected {
            out.push(CommitWarning::Protected(check.branch.clone()));
        }
        if let Some(rule) = &rules.message_pattern
            && !message.trim().is_empty()
            && !rule.allows(message)
        {
            out.push(CommitWarning::Message(describe(rule)));
        }
        if let (Some(rule), Some(email)) = (&rules.email_pattern, &check.email)
            && !rule.allows(email)
        {
            out.push(CommitWarning::Email(email.clone(), describe(rule)));
        }
    }
    if let (Some(email), Some(emails)) = (&check.email, &check.account_emails)
        && !emails.is_empty()
        && !known_email(email, emails)
    {
        out.push(CommitWarning::UnknownEmail(email.clone()));
    }
    out
}

/// Estado de los avisos, por repo abierto.
#[derive(Default)]
pub(crate) struct CommitChecks {
    pub repos: HashMap<EntityId, CommitCheck>,
}

impl Workspace {
    /// Pide en segundo plano las reglas de la rama actual de `repo`, su
    /// `user.email` y los emails de la cuenta, si cambió la rama o son
    /// viejos.
    pub(crate) fn sync_commit_check(
        &mut self,
        repo: &Entity<Repository>,
        account: Option<&Account>,
        repo_ref: &RepoRef,
        cx: &mut Context<Self>,
    ) {
        let id = repo.entity_id();
        let state = repo.read(cx);
        let Some(branch) = state
            .snapshot()
            .and_then(|s| s.refs.branches.iter().find(|b| b.is_head))
            .map(|b| b.name.clone())
        else {
            self.commit_checks.repos.remove(&id);
            return;
        };
        let git = state.git().clone();
        let entry = self.commit_checks.repos.entry(id).or_default();
        let fresh =
            entry.branch == branch && entry.loaded_at.is_some_and(|at| at.elapsed() < RULES_TTL);
        if fresh || entry.loading {
            return;
        }
        entry.loading = true;
        if entry.branch != branch {
            entry.rules = None;
        }
        entry.branch.clone_from(&branch);
        let host = account.map(|a| self.host_for(a));
        let repo_ref = repo_ref.clone();
        let task = cx.background_spawn(async move {
            let email = git.config_get("user.email");
            let (rules, emails) = match host {
                Some(Ok(host)) => {
                    let rules = match host.branch_rules(&repo_ref, &branch) {
                        Ok(rules) => Some(rules),
                        Err(HostError::Unsupported) => None,
                        Err(err) => {
                            tracing::debug!(%err, "no se pudieron leer las reglas de la rama");
                            None
                        }
                    };
                    (rules, host.emails().ok())
                }
                _ => (None, None),
            };
            (branch, email, rules, emails)
        });
        cx.spawn(async move |this, cx| {
            let (branch, email, rules, emails) = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(entry) = this.commit_checks.repos.get_mut(&id) else {
                    return;
                };
                entry.loading = false;
                if entry.branch != branch {
                    return;
                }
                entry.rules = rules;
                entry.email = email;
                entry.account_emails = emails;
                entry.loaded_at = Some(Instant::now());
                cx.notify();
            });
        })
        .detach();
    }

    /// Avisos encima del botón de commit.
    pub(crate) fn render_commit_warnings(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let tab = self.active_tab()?;
        let mut warnings = self
            .commit_checks
            .repos
            .get(&tab.repo.entity_id())
            .map_or_default(|check| commit_warnings(check, &tab.commit.full_message(cx)));
        // Las protegidas en las preferencias, aunque no haya proveedor.
        let local = tab
            .repo
            .read(cx)
            .snapshot()
            .and_then(|s| s.refs.branches.iter().find(|b| b.is_head))
            .map(|b| b.name.clone())
            .filter(|b| freekraken_git_cli::is_protected(&self.settings.git.protected_branches, b));
        if let Some(branch) = local
            && !matches!(warnings.first(), Some(CommitWarning::Protected(_)))
        {
            warnings.insert(0, CommitWarning::ProtectedHere(branch));
        }
        if warnings.is_empty() {
            return None;
        }
        let from_provider = warnings
            .iter()
            .any(|w| !matches!(w, CommitWarning::ProtectedHere(_)));
        let theme = cx.theme();
        Some(
            v_flex()
                .gap_1()
                .children(warnings.iter().map(|w| {
                    h_flex()
                        .gap_1()
                        .items_start()
                        .text_xs()
                        .text_color(theme.warning)
                        .child(Icon::new(IconName::ShieldAlert).xsmall())
                        .child(div().flex_1().min_w_0().whitespace_normal().child(w.text()))
                }))
                .when(from_provider, |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t("wip.warn_hint")),
                    )
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use freekraken_hosting::PatternOperator;

    use super::*;

    #[test]
    fn warnings_follow_the_rules_and_the_account_emails() {
        let mut check = CommitCheck {
            branch: "main".into(),
            rules: Some(BranchRules {
                protected: true,
                message_pattern: Some(RulePattern {
                    operator: PatternOperator::Regex,
                    pattern: "^(feat|fix):".into(),
                    negate: false,
                }),
                email_pattern: Some(RulePattern {
                    operator: PatternOperator::EndsWith,
                    pattern: "@empresa.com".into(),
                    negate: false,
                }),
            }),
            email: Some("yo@casa.com".into()),
            account_emails: Some(vec!["Yo@Empresa.com".into()]),
            ..CommitCheck::default()
        };
        let warnings = commit_warnings(&check, "arreglo");
        assert!(matches!(warnings[0], CommitWarning::Protected(ref b) if b == "main"));
        assert!(matches!(warnings[1], CommitWarning::Message(_)));
        assert!(matches!(warnings[2], CommitWarning::Email(..)));
        assert!(matches!(warnings[3], CommitWarning::UnknownEmail(_)));
        // Mensaje vacío: todavía no se avisa por el patrón.
        assert_eq!(commit_warnings(&check, " ").len(), 3);
        check.email = Some("yo@empresa.com".into());
        check.rules = None;
        assert!(commit_warnings(&check, "fix: x").is_empty());
        // Sin emails de la cuenta no se sabe si es suyo.
        check.email = Some("otro@x.com".into());
        check.account_emails = None;
        assert!(commit_warnings(&check, "x").is_empty());
    }
}

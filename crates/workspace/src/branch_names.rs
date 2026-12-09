//! Crear, renombrar y borrar ramas con cuidado: el nombre se escribe en la
//! fila del commit o en un diálogo y cumple la regla del repo (BR-01),
//! borrar avisa si hay un PR abierto (BR-05) y trabajar sin rama se ve
//! siempre sobre el grafo (BR-10).

use std::rc::Rc;

use freekraken_git::{Head, Oid};
use freekraken_hosting::{PatternOperator, PullRequest, RulePattern};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{Operation, RepoSnapshot};
use freekraken_ui::IconName;
use gpui::component::button::Button;
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::{
    AnyElement, AppContext as _, Context, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Styled as _, Window, div,
};

use crate::Workspace;

/// Expresión regular que deben cumplir los nombres de rama. Es
/// configuración de git: vale la del repo o, si no tiene, la global.
pub(crate) const BRANCH_PATTERN: &str = "freekraken.branchPattern";

/// Qué hacer con el nombre ya validado.
type WithName = Rc<dyn Fn(&mut Workspace, String, &mut Window, &mut Context<Workspace>)>;

/// Regla de nombres de rama a partir de su expresión regular.
pub(crate) fn branch_rule(pattern: &str) -> RulePattern {
    RulePattern {
        operator: PatternOperator::Regex,
        pattern: pattern.to_owned(),
        negate: false,
    }
}

/// Commit al que apunta `start`: `HEAD`, un SHA o el nombre de una ref.
fn resolve_start(snapshot: &RepoSnapshot, start: &str) -> Option<Oid> {
    if start == "HEAD" {
        return snapshot.refs.head.oid();
    }
    if let Ok(oid) = start.parse::<Oid>() {
        return Some(oid);
    }
    let refs = &snapshot.refs;
    let local = refs.branches.iter().find(|b| b.name == start);
    local.map(|b| b.target).or_else(|| {
        refs.remote_branches
            .iter()
            .find(|b| b.short_name() == start)
            .map(|b| b.target)
    })
}

/// Aviso de que las ramas `names` tienen un PR abierto entre `prs`. Con
/// `remote`, se va a borrar la rama publicada.
fn pull_notice(prs: &[PullRequest], names: &[&str], remote: bool) -> Option<String> {
    let open: Vec<String> = names
        .iter()
        .filter_map(|name| crate::pull_status::pull_of_branch(prs, name))
        .map(|pr| format!("#{} {}", pr.number, pr.title))
        .collect();
    (!open.is_empty()).then(|| {
        t_with(
            if remote {
                "menu.delete_closes_pulls"
            } else {
                "menu.delete_open_pulls"
            },
            &[("pulls", &open.join("\n"))],
        )
    })
}

impl Workspace {
    /// Pide el nombre de una rama nueva que nace en `start`: en la fila de
    /// su commit si el grafo está a la vista; si no, en un diálogo.
    pub(crate) fn prompt_new_branch(
        &mut self,
        start: String,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.active_tab()
            && self.is_graph_shown(cx)
            && let Some(oid) = tab
                .repo
                .read(cx)
                .snapshot()
                .and_then(|s| resolve_start(s, &start))
        {
            let graph = tab.graph.clone();
            let inline = graph.update(cx, |graph, cx| {
                graph.edit_new_branch(oid, start.clone(), initial, window, cx)
            });
            if inline {
                return;
            }
        }
        self.prompt_text(
            t("ops.new_branch_title"),
            t("ops.new_branch_placeholder"),
            initial.to_owned(),
            Rc::new(move |this, name, window, cx| {
                this.create_named_branch(&name, &start, window, cx);
            }),
            window,
            cx,
        );
    }

    /// Crea la rama escrita por el usuario si cumple la regla del repo; si
    /// no, la vuelve a pedir.
    pub(crate) fn create_named_branch(
        &mut self,
        name: &str,
        start: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = freekraken_git::sanitize_branch_name(name);
        if name.is_empty() {
            return;
        }
        if self.check_branch_rule(&name, window, cx) {
            self.create_branch(&name, start, cx);
        } else {
            self.prompt_new_branch(start.to_owned(), &name, window, cx);
        }
    }

    /// Sigue con `name` si cumple la regla del repo; si no, pide otro
    /// nombre en un diálogo hasta que la cumpla.
    pub(crate) fn with_valid_branch_name(
        &mut self,
        name: String,
        then: WithName,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.check_branch_rule(&name, window, cx) {
            then(self, name, window, cx);
            return;
        }
        self.prompt_text(
            t("ops.new_branch_title"),
            t("ops.new_branch_placeholder"),
            name,
            Rc::new(move |this, name, window, cx| {
                let name = freekraken_git::sanitize_branch_name(&name);
                if !name.is_empty() {
                    this.with_valid_branch_name(name, then.clone(), window, cx);
                }
            }),
            window,
            cx,
        );
    }

    /// Si `name` cumple la regla de nombres del repo; si no, avisa.
    pub(crate) fn check_branch_rule(
        &self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pattern) = self
            .active_tab()
            .and_then(|tab| tab.repo.read(cx).git().config_get(BRANCH_PATTERN))
        else {
            return true;
        };
        if branch_rule(&pattern).allows(name) {
            return true;
        }
        crate::view::notify_error(
            window,
            t_with(
                "ops.branch_rule",
                &[("name", name), ("pattern", pattern.as_str())],
            ),
            cx,
        );
        false
    }

    /// Si en el centro se ve el grafo del repo activo.
    fn is_graph_shown(&self, cx: &gpui::App) -> bool {
        let covered = self.preferences.is_some()
            || self.hosting.launchpad.open
            || self.agents.open
            || self.home.open;
        !covered
            && self
                .active_tab()
                .is_some_and(|tab| tab.center(cx).0.entity_id() == tab.graph.entity_id())
    }

    /// `body` y, si alguna de las ramas `names` tiene un PR abierto, el
    /// aviso de lo que le pasará.
    pub(crate) fn with_pull_notice(&self, body: String, names: &[&str], remote: bool) -> String {
        let notice = self
            .active_hosting()
            .and_then(|hosting| hosting.prs.ready())
            .and_then(|prs| pull_notice(prs, names, remote));
        match notice {
            Some(notice) => format!("{body}\n\n{notice}"),
            None => body,
        }
    }

    /// Confirma y borra una rama. Si el usuario no quiere confirmaciones,
    /// solo pregunta cuando `force` (se perderían commits) o hay un PR
    /// abierto.
    pub(crate) fn confirm_delete_branch(
        &mut self,
        op: Operation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, remote, force) = match &op {
            Operation::DeleteBranch { name, force } => (name.clone(), false, *force),
            Operation::DeleteRemoteBranch { name, .. } => (name.clone(), true, false),
            _ => return,
        };
        let (plain, ok) = if force {
            (
                t_with("menu.delete_unmerged", &[("name", &name)]),
                t("menu.delete_anyway"),
            )
        } else {
            (op.label(), t("wip.confirm"))
        };
        let mut body = self.with_pull_notice(plain.clone(), &[&name], remote);
        if freekraken_git_cli::is_protected(&self.settings.git.protected_branches, &name) {
            body = format!(
                "{}\n\n{body}",
                t_with("menu.delete_protected", &[("name", &name)])
            );
        }
        if !force && body == plain && !self.settings.git.confirm_discard {
            self.run_operation(op, cx);
            return;
        }
        self.confirm(
            t("menu.delete_title"),
            body,
            ok,
            true,
            Rc::new(move |this, _, cx| this.run_operation(op.clone(), cx)),
            window,
            cx,
        );
    }

    /// Vuelve a la última rama en la que se estuvo o, si no se encuentra,
    /// a la principal.
    fn return_to_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.read(cx);
        let Some(snapshot) = repo.snapshot() else {
            return;
        };
        let branches: Vec<String> = snapshot
            .refs
            .branches
            .iter()
            .map(|b| b.name.clone())
            .collect();
        let git = repo.git().clone();
        let task = cx.background_spawn(async move { git.last_branch(&branches) });
        cx.spawn_in(window, async move |this, cx| {
            let branch = task.await;
            let _ = this.update_in(cx, |this, window, cx| match branch {
                Some(branch) => this.ask_local_changes(window, cx, move |this, changes, cx| {
                    this.checkout_branch_with(&branch, changes, cx);
                }),
                None => crate::view::notify_error(window, t("detached.no_branch"), cx),
            });
        })
        .detach();
    }

    /// Aviso sobre el grafo mientras no se está en ninguna rama. Con una
    /// operación a medias manda su propio aviso, y en un repo de Jujutsu
    /// trabajar sin rama es lo normal.
    pub(crate) fn render_detached_head(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let snapshot = self.active_snapshot(cx)?;
        let Head::Detached(oid) = snapshot.refs.head else {
            return None;
        };
        if snapshot.in_progress.is_some() || self.active_is_jj() {
            return None;
        }
        let theme = cx.theme();
        Some(
            h_flex()
                .id("detached-head")
                .flex_shrink_0()
                .px_3()
                .py_2()
                .gap_3()
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.warning.opacity(0.12))
                .text_sm()
                .child(Icon::new(IconName::TriangleAlert).text_color(theme.warning))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .truncate()
                                .child(t_with("detached.title", &[("sha", &oid.short(7))])),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(t("detached.body")),
                        ),
                )
                .child(
                    div().debug_selector(|| "detached-return".into()).child(
                        Button::new("detached-return")
                            .small()
                            .label(t("detached.return"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.return_to_branch(window, cx);
                            })),
                    ),
                )
                .child(
                    Button::new("detached-branch")
                        .small()
                        .label(t("detached.create"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.prompt_new_branch("HEAD".to_owned(), "", window, cx);
                        })),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleting_a_branch_names_its_open_pulls() {
        let pull = |number, branch: &str, from_fork| PullRequest {
            number,
            title: format!("PR {number}"),
            body: String::new(),
            state: freekraken_hosting::PrState::Open,
            draft: false,
            author: "ana".into(),
            source_branch: branch.into(),
            target_branch: "main".into(),
            from_fork,
            source_clone_url: None,
            web_url: String::new(),
            updated: 0,
            labels: Vec::new(),
            reviewers: Vec::new(),
            assignees: Vec::new(),
            author_avatar: None,
        };
        let prs = [pull(1, "tema", false), pull(2, "otra", true)];
        let notice = pull_notice(&prs, &["main", "tema"], true).unwrap();
        assert!(notice.contains("#1 PR 1"), "{notice}");
        // El de un fork es de otra rama con el mismo nombre.
        assert_eq!(pull_notice(&prs, &["otra"], false), None);
    }

    #[test]
    fn branch_names_follow_the_rule() {
        let rule = branch_rule("^(tema|arreglo)/[a-z0-9-]+$");
        assert!(rule.allows("tema/nombres-de-rama"));
        assert!(!rule.allows("nombres-de-rama"));
        // Una expresión que no se entiende no bloquea.
        assert!(branch_rule("(").allows("lo-que-sea"));
        assert!(!branch_rule("(").is_valid());
        assert!(rule.is_valid());
    }
}

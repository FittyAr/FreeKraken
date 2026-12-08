//! Pila de PRs en la vista de un PR (PR-07): los PRs sobre los que está
//! apilado y los que tiene encima, para ir de uno a otro, y «Rebasear la
//! pila», que lleva toda la pila sobre la rama base actualizada y publica
//! sus ramas.

use std::rc::Rc;

use freekraken_hosting::{PullRequest, pull_stack};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::Operation;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div,
};

use crate::Workspace;
use crate::pulls::section_title;

/// Qué hace falta para rebasear una pila.
pub(crate) struct StackPlan {
    /// Rama remota sobre la que va la base de la pila (`origin/main`).
    pub onto: String,
    /// Rama de la cima.
    pub top: String,
    /// Remoto donde se publican las ramas de la pila.
    pub remote: String,
    /// Ramas de la pila, de la base a la cima.
    pub branches: Vec<String>,
}

/// Plan de rebase de `stack` (de la base a la cima), si todas sus ramas
/// están en el repo local. `base_remote` es el remoto del repo del
/// proveedor y `push_remote` el de las ramas (el fork, al contribuir).
pub(crate) fn stack_plan(
    stack: &[PullRequest],
    local: &[String],
    base_remote: &str,
    push_remote: &str,
) -> Option<StackPlan> {
    let (bottom, top) = (stack.first()?, stack.last()?);
    let branches: Vec<String> = stack.iter().map(|pr| pr.source_branch.clone()).collect();
    branches
        .iter()
        .all(|b| local.contains(b))
        .then(|| StackPlan {
            onto: format!("{base_remote}/{}", bottom.target_branch),
            top: top.source_branch.clone(),
            remote: push_remote.to_owned(),
            branches,
        })
}

impl Workspace {
    /// Pila del PR `number` entre los PRs abiertos cargados.
    fn stack_of(&self, number: u64) -> Vec<PullRequest> {
        self.active_hosting()
            .and_then(|h| h.prs.ready())
            .map_or_default(|prs| pull_stack(prs, number))
    }

    /// Plan para rebasear la pila de `number`, si se puede.
    fn plan_for(&self, stack: &[PullRequest], cx: &Context<Self>) -> Option<StackPlan> {
        let hosting = self.active_hosting()?;
        let local: Vec<String> = self
            .active_tab()?
            .repo
            .read(cx)
            .snapshot()?
            .refs
            .branches
            .iter()
            .map(|b| b.name.clone())
            .collect();
        let push_remote = hosting
            .fork
            .as_ref()
            .map_or(hosting.remote.as_str(), |(remote, _)| remote.as_str());
        stack_plan(stack, &local, &hosting.remote, push_remote)
    }

    /// Sección «Pila de PRs» del PR `number`, si está apilado.
    pub(crate) fn render_pull_stack(
        &self,
        number: u64,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let stack = self.stack_of(number);
        if stack.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let can_rebase = self.plan_for(&stack, cx).is_some();
        let rows = stack.iter().enumerate().map(|(ix, pr)| {
            let current = pr.number == number;
            let target = pr.number;
            h_flex()
                .id(("pull-stack", ix))
                .gap_2()
                .px_2()
                .py_0p5()
                .rounded(theme.radius)
                .text_xs()
                .when(current, |this| this.bg(theme.secondary))
                .when(!current, |this| {
                    this.cursor_pointer()
                        .hover(|this| this.bg(theme.secondary))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_pull(target, window, cx);
                        }))
                })
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(theme.muted_foreground)
                        .child(format!("{}.", ix + 1)),
                )
                .child(div().flex_shrink_0().child(format!("#{}", pr.number)))
                .child(div().flex_1().min_w_0().truncate().child(pr.title.clone()))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(theme.muted_foreground)
                        .child(format!("{} → {}", pr.source_branch, pr.target_branch)),
                )
        });
        Some(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(Icon::new(IconName::Layers).xsmall())
                        .child(section_title(
                            &t_with("pulls.stack", &[("count", &stack.len().to_string())]),
                            cx,
                        ))
                        .child(div().flex_1())
                        .child(
                            Button::new("pull-stack-rebase")
                                .xsmall()
                                .ghost()
                                .icon(Icon::new(IconName::GitBranch))
                                .label(t("pulls.stack_rebase"))
                                .disabled(busy || !can_rebase)
                                .when(!can_rebase, |this| {
                                    this.tooltip(t("pulls.stack_rebase_missing"))
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.confirm_rebase_stack(number, window, cx);
                                })),
                        ),
                )
                .children(rows)
                .into_any_element(),
        )
    }

    /// Pide confirmar el rebase de la pila de `number` y lo encola: traer el
    /// remoto y rebasear con push de todas las ramas.
    fn confirm_rebase_stack(&mut self, number: u64, window: &mut Window, cx: &mut Context<Self>) {
        let stack = self.stack_of(number);
        let Some(plan) = self.plan_for(&stack, cx) else {
            return;
        };
        let body = t_with(
            "pulls.stack_rebase_body",
            &[
                ("onto", &plan.onto),
                ("branches", &plan.branches.join(" → ")),
                ("remote", &plan.remote),
            ],
        );
        let fetch_remote = plan
            .onto
            .split_once('/')
            .map(|(remote, _)| remote.to_owned());
        let plan = Rc::new(plan);
        self.confirm(
            t("pulls.stack_rebase"),
            body,
            t("pulls.stack_rebase_ok"),
            true,
            Rc::new(move |this, _, cx| {
                this.run_operation(
                    Operation::Fetch {
                        remote: fetch_remote.clone(),
                    },
                    cx,
                );
                this.run_operation(
                    Operation::RebaseStack {
                        onto: plan.onto.clone(),
                        top: plan.top.clone(),
                        remote: plan.remote.clone(),
                        push: plan.branches.clone(),
                    },
                    cx,
                );
            }),
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use freekraken_hosting::PrState;

    use super::*;

    fn pr(number: u64, source: &str, target: &str) -> PullRequest {
        PullRequest {
            number,
            title: String::new(),
            body: String::new(),
            state: PrState::Open,
            draft: false,
            author: String::new(),
            source_branch: source.into(),
            target_branch: target.into(),
            from_fork: false,
            source_clone_url: None,
            web_url: String::new(),
            updated: 0,
            labels: Vec::new(),
            reviewers: Vec::new(),
            author_avatar: None,
        }
    }

    #[test]
    fn stacks_rebase_onto_the_remote_base_and_push_every_branch() {
        let stack = [pr(1, "uno", "main"), pr(2, "dos", "uno")];
        let local = ["main".to_owned(), "uno".to_owned(), "dos".to_owned()];
        let plan = stack_plan(&stack, &local, "upstream", "origin").unwrap();
        assert_eq!(plan.onto, "upstream/main");
        assert_eq!(plan.top, "dos");
        assert_eq!(plan.remote, "origin");
        assert_eq!(plan.branches, ["uno", "dos"]);
        // Falta una rama local: no se puede.
        assert!(stack_plan(&stack, &local[..2], "origin", "origin").is_none());
        assert!(stack_plan(&[], &local, "origin", "origin").is_none());
    }
}

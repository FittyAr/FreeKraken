//! Pila de PRs en la vista de un PR (PR-07): los PRs sobre los que está
//! apilado y todos los que tiene encima (también cuando la pila se abre en
//! varios), para ir de uno a otro, y «Rebasear la pila», que lleva toda la
//! pila sobre la rama base actualizada y publica sus ramas. Las ramas que
//! no estén en local se traen del remoto.

use std::rc::Rc;

use freekraken_hosting::{PullRequest, pull_stack, stack_parents};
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
    /// Rama de la primera cima: con ella se mueven las de debajo.
    pub top: String,
    /// Las demás cimas, si la pila se abre, con la rama de la que sale
    /// cada una (de abajo arriba).
    pub above: Vec<(String, String)>,
    /// Remoto donde se publican las ramas de la pila.
    pub remote: String,
    /// Ramas de la pila, de la base a las cimas.
    pub branches: Vec<String>,
    /// Ramas que no están en local: se crean desde `remote`.
    pub missing: Vec<String>,
}

/// Plan de rebase de `stack` (de [`pull_stack`]). `base_remote` es el
/// remoto del repo del proveedor y `push_remote` el de las ramas (el fork,
/// al contribuir); `local` son las ramas locales.
pub(crate) fn stack_plan(
    stack: &[PullRequest],
    local: &[String],
    base_remote: &str,
    push_remote: &str,
) -> Option<StackPlan> {
    let bottom = stack.first()?;
    let parents = stack_parents(stack);
    let is_parent = |ix: usize| parents.contains(&Some(ix));
    let mut tops = (0..stack.len()).filter(|ix| !is_parent(*ix));
    let first = tops.next()?;
    // Lo que ya se mueve con las cimas anteriores.
    let mut moved = vec![false; stack.len()];
    let mark = |mut ix: usize, moved: &mut [bool]| -> Option<usize> {
        loop {
            if moved[ix] {
                return Some(ix);
            }
            moved[ix] = true;
            ix = parents[ix]?;
        }
    };
    mark(first, &mut moved);
    let above = tops
        .filter_map(|ix| {
            let below = mark(ix, &mut moved)?;
            Some((
                stack[ix].source_branch.clone(),
                stack[below].source_branch.clone(),
            ))
        })
        .collect();
    let branches: Vec<String> = stack.iter().map(|pr| pr.source_branch.clone()).collect();
    let missing = branches
        .iter()
        .filter(|b| !local.contains(b))
        .cloned()
        .collect();
    Some(StackPlan {
        onto: format!("{base_remote}/{}", bottom.target_branch),
        top: stack[first].source_branch.clone(),
        above,
        remote: push_remote.to_owned(),
        branches,
        missing,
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
        let parents = stack_parents(&stack);
        let depth = |mut ix: usize| {
            let mut depth: u16 = 0;
            while let Some(parent) = parents[ix] {
                depth = depth.saturating_add(1);
                ix = parent;
            }
            depth
        };
        let rows = stack.iter().enumerate().map(|(ix, pr)| {
            let current = pr.number == number;
            let target = pr.number;
            // Sangría por altura en la pila: se ve dónde se abre.
            let indent = gpui::px(8.0 + 12.0 * f32::from(depth(ix)));
            h_flex()
                .id(("pull-stack", ix))
                .gap_2()
                .pl(indent)
                .pr_2()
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
        let mut body = t_with(
            "pulls.stack_rebase_body",
            &[
                ("onto", &plan.onto),
                ("branches", &plan.branches.join(" → ")),
                ("remote", &plan.remote),
            ],
        );
        if !plan.above.is_empty() {
            let tops: Vec<&str> = std::iter::once(plan.top.as_str())
                .chain(plan.above.iter().map(|(top, _)| top.as_str()))
                .collect();
            body = format!(
                "{body}\n\n{}",
                t_with("pulls.stack_rebase_tops", &[("tops", &tops.join(", "))])
            );
        }
        if !plan.missing.is_empty() {
            body = format!(
                "{body}\n\n{}",
                t_with(
                    "pulls.stack_rebase_fetch",
                    &[
                        ("branches", &plan.missing.join(", ")),
                        ("remote", &plan.remote),
                    ],
                )
            );
        }
        // Se trae el remoto de la base y, si es otro, el de las ramas.
        let mut fetch: Vec<String> = plan
            .onto
            .split_once('/')
            .map(|(remote, _)| remote.to_owned())
            .into_iter()
            .collect();
        if !fetch.contains(&plan.remote) {
            fetch.push(plan.remote.clone());
        }
        let plan = Rc::new(plan);
        self.confirm(
            t("pulls.stack_rebase"),
            body,
            t("pulls.stack_rebase_ok"),
            true,
            Rc::new(move |this, _, cx| {
                for remote in &fetch {
                    this.run_operation(
                        Operation::Fetch {
                            remote: Some(remote.clone()),
                        },
                        cx,
                    );
                }
                this.run_operation(
                    Operation::RebaseStack {
                        onto: plan.onto.clone(),
                        top: plan.top.clone(),
                        above: plan.above.clone(),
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
            assignees: Vec::new(),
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
        assert!(plan.above.is_empty());
        assert_eq!(plan.remote, "origin");
        assert_eq!(plan.branches, ["uno", "dos"]);
        assert!(plan.missing.is_empty());
        // Falta una rama local: se traerá del remoto.
        let plan = stack_plan(&stack, &local[..2], "origin", "origin").unwrap();
        assert_eq!(plan.missing, ["dos"]);
        assert!(stack_plan(&[], &local, "origin", "origin").is_none());
    }

    #[test]
    fn forked_stacks_rebase_every_top_from_where_it_leaves() {
        let pulls = [
            pr(1, "uno", "main"),
            pr(2, "dos", "uno"),
            pr(3, "tres", "dos"),
            pr(4, "otra", "uno"),
            pr(5, "cinco", "otra"),
            pr(6, "seis", "dos"),
        ];
        let stack = pull_stack(&pulls, 1);
        let plan = stack_plan(&stack, &[], "origin", "origin").unwrap();
        assert_eq!(plan.top, "tres");
        assert_eq!(
            plan.above,
            [
                ("seis".to_owned(), "dos".to_owned()),
                ("cinco".to_owned(), "uno".to_owned())
            ]
        );
        assert_eq!(plan.missing.len(), 6);
    }
}

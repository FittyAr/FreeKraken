//! Acciones Git de la barra de herramientas y la paleta: deshacer, rehacer,
//! fetch, pull, push, ramas y stash (Fase 2).

use std::fmt::Write as _;
use std::rc::Rc;

use freekraken_git::RefsSnapshot;
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{Operation, PullMode, PushOptions, RepoSnapshot};
use freekraken_settings::PullStrategy;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, IntoElement, ParentElement as _, Styled as _,
    Window, div,
};

use crate::Workspace;
use crate::actions::{Fetch, NewBranch, PopStash, Pull, Push, Redo, StashChanges, Undo};

/// Lo que se hace con el texto de un diálogo de una línea.
pub(crate) type Submit = Rc<dyn Fn(&mut Workspace, String, &mut Window, &mut Context<Workspace>)>;

/// Opciones de push de la rama actual.
pub(crate) fn push_options(refs: &RefsSnapshot) -> Result<PushOptions, String> {
    let Some(branch) = refs.head.branch_name() else {
        return Err(t("ops.push_detached"));
    };
    push_branch_options(refs, branch)
}

/// Opciones de push de `branch`: a su upstream o, si no tiene, al remoto
/// `origin` (o el primero) creando el upstream.
pub(crate) fn push_branch_options(
    refs: &RefsSnapshot,
    branch: &str,
) -> Result<PushOptions, String> {
    let upstream = refs
        .branches
        .iter()
        .find(|b| b.name == branch)
        .and_then(|b| b.upstream.as_deref());
    if let Some(upstream) = upstream
        && let Some(remote) = refs
            .remotes
            .iter()
            .map(|r| r.name.as_str())
            .filter(|r| {
                upstream
                    .strip_prefix(r)
                    .is_some_and(|rest| rest.starts_with('/'))
            })
            .max_by_key(|r| r.len())
    {
        return Ok(PushOptions {
            remote: remote.to_owned(),
            branch: branch.to_owned(),
            remote_branch: Some(upstream[remote.len() + 1..].to_owned()),
            set_upstream: false,
            force_with_lease: false,
        });
    }
    let remote = refs
        .remotes
        .iter()
        .find(|r| r.name == "origin")
        .or_else(|| refs.remotes.first())
        .ok_or_else(|| t("ops.no_remote"))?;
    Ok(PushOptions {
        remote: remote.name.clone(),
        branch: branch.to_owned(),
        remote_branch: None,
        set_upstream: true,
        force_with_lease: false,
    })
}

fn pull_mode(strategy: PullStrategy) -> PullMode {
    match strategy {
        PullStrategy::FastForwardOrMerge => PullMode::Merge,
        PullStrategy::FastForwardOnly => PullMode::FastForwardOnly,
        PullStrategy::Rebase => PullMode::Rebase,
    }
}

impl Workspace {
    fn active_snapshot(&self, cx: &App) -> Option<std::sync::Arc<RepoSnapshot>> {
        self.active_tab()
            .and_then(|tab| tab.repo.read(cx).snapshot().cloned())
    }

    pub(crate) fn on_undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab() {
            tab.repo.update(cx, freekraken_repo_state::Repository::undo);
        }
    }

    pub(crate) fn on_redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab() {
            tab.repo.update(cx, freekraken_repo_state::Repository::redo);
        }
    }

    pub(crate) fn on_fetch(&mut self, _: &Fetch, _: &mut Window, cx: &mut Context<Self>) {
        self.run_operation(Operation::Fetch { remote: None }, cx);
    }

    pub(crate) fn on_pull(&mut self, _: &Pull, _: &mut Window, cx: &mut Context<Self>) {
        let mode = pull_mode(self.settings.git.pull);
        self.run_operation(Operation::Pull(mode), cx);
    }

    pub(crate) fn on_push(&mut self, _: &Push, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.active_snapshot(cx) else {
            return;
        };
        match push_options(&snapshot.refs) {
            Ok(options) => self.run_operation(Operation::Push(options), cx),
            Err(err) => crate::view::notify_error(window, err, cx),
        }
    }

    pub(crate) fn on_stash(&mut self, _: &StashChanges, _: &mut Window, cx: &mut Context<Self>) {
        self.run_operation(
            Operation::StashPush {
                message: None,
                include_untracked: true,
                paths: Vec::new(),
            },
            cx,
        );
    }

    pub(crate) fn on_pop_stash(&mut self, _: &PopStash, _: &mut Window, cx: &mut Context<Self>) {
        let has_stash = self
            .active_snapshot(cx)
            .is_some_and(|s| !s.refs.stashes.is_empty());
        if has_stash {
            self.run_operation(Operation::StashPop(0), cx);
        }
    }

    pub(crate) fn on_new_branch(
        &mut self,
        _: &NewBranch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = self.branch_start(cx);
        self.prompt_text(
            t("ops.new_branch_title"),
            t("ops.new_branch_placeholder"),
            String::new(),
            Rc::new(move |this, name, _, cx| this.create_branch(&name, &start, cx)),
            window,
            cx,
        );
    }

    /// Commit desde el que nace una rama nueva: el seleccionado o HEAD.
    fn branch_start(&self, cx: &App) -> String {
        self.active_tab()
            .and_then(|tab| match tab.repo.read(cx).selected() {
                Some(freekraken_repo_state::NodeId::Commit(oid)) => Some(oid.to_string()),
                _ => None,
            })
            .unwrap_or_else(|| "HEAD".to_owned())
    }

    /// Crea la rama `name` en `start` y cambia a ella.
    pub fn create_branch(&mut self, name: &str, start: &str, cx: &mut Context<Self>) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        self.run_operation(
            Operation::CreateBranch {
                name: name.to_owned(),
                start: start.to_owned(),
                checkout: true,
            },
            cx,
        );
    }

    /// Diálogo con un campo de texto. En ventanas sin la raíz de gpui-kit
    /// (tests) no hace nada.
    pub(crate) fn prompt_text(
        &mut self,
        title: String,
        placeholder: String,
        initial: String,
        submit: Submit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(placeholder);
            state.set_value(initial, window, cx);
            state
        });
        let this = cx.entity().downgrade();
        let run = {
            let this = this.clone();
            let input = input.clone();
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let value = input.read(cx).value().to_string();
                let submit = submit.clone();
                let _ = this.update(cx, |this, cx| submit(this, value, window, cx));
                window.close_dialog(cx);
            })
        };
        let on_enter = run.clone();
        self.prompt_subscription = Some(cx.subscribe_in(
            &input,
            window,
            move |_, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    on_enter(window, cx);
                }
            },
        ));
        let focus = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if focus.replace(false) {
                let handle = gpui::Focusable::focus_handle(input.read(cx), cx);
                window.focus(&handle, cx);
            }
            let run = run.clone();
            dialog
                .title(title.clone())
                .w(gpui::px(420.))
                .child(Input::new(&input))
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("prompt-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("prompt-ok")
                                .primary()
                                .label(t("wip.confirm"))
                                .on_click(move |_, window, cx| run(window, cx)),
                        ),
                )
        });
    }

    /// Operación en curso en la barra de estado, con su progreso y un botón
    /// para cancelarla si usa la red.
    pub(crate) fn render_running_op(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tab = self.active_tab()?;
        let repo = tab.repo.read(cx);
        let running = repo.running()?;
        let mut text = t_with("ops.running", &[("name", &running.label)]);
        if let Some(progress) = &running.progress {
            text.push_str(" · ");
            text.push_str(&progress.stage);
            if let Some(percent) = progress.percent {
                let _ = write!(text, " {percent} %");
            }
        }
        let queued = repo.queued();
        let network = running.network;
        let repo = tab.repo.clone();
        Some(
            h_flex()
                .gap_2()
                .child(Icon::new(IconName::LoaderCircle).xsmall())
                .child(div().child(text))
                .when(queued > 0, |this| {
                    this.child(
                        div()
                            .text_color(cx.theme().muted_foreground)
                            .child(t_with("ops.queued", &[("count", &queued.to_string())])),
                    )
                })
                .when(network, |this| {
                    this.child(
                        Button::new("cancel-op")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .tooltip(t("ops.cancel"))
                            .on_click(move |_, _, cx| repo.read(cx).cancel_operation()),
                    )
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freekraken_git::{Branch, Head, Oid, Remote};
    use pretty_assertions::assert_eq;

    fn snapshot(upstream: Option<&str>, remotes: &[&str]) -> RefsSnapshot {
        RefsSnapshot {
            head: Head::Branch {
                name: "feature/x".into(),
                oid: Some(Oid::ZERO),
            },
            branches: vec![Branch {
                name: "feature/x".into(),
                target: Oid::ZERO,
                upstream: upstream.map(Into::into),
                ahead_behind: None,
                is_head: true,
            }],
            remote_branches: Vec::new(),
            tags: Vec::new(),
            stashes: Vec::new(),
            remotes: remotes
                .iter()
                .map(|name| Remote {
                    name: (*name).into(),
                    url: None,
                })
                .collect(),
            worktrees: Vec::new(),
            submodules: Vec::new(),
        }
    }

    #[test]
    fn push_goes_to_the_upstream_or_creates_it() {
        let with_upstream = push_options(&snapshot(Some("my/fork/feature/x"), &["my", "my/fork"]));
        assert_eq!(
            with_upstream,
            Ok(PushOptions {
                remote: "my/fork".into(),
                branch: "feature/x".into(),
                remote_branch: Some("feature/x".into()),
                set_upstream: false,
                force_with_lease: false,
            })
        );
        let new = push_options(&snapshot(None, &["upstream", "origin"])).unwrap();
        assert_eq!((new.remote.as_str(), new.set_upstream), ("origin", true));
        assert!(push_options(&snapshot(None, &[])).is_err());
    }
}

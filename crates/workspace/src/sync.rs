//! Diálogos de sincronización: push rechazado por commits nuevos en el
//! remoto (SYNC-04) y force push con confirmación (SYNC-03).

use std::cell::Cell;
use std::rc::Rc;

use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{Operation, PullMode, PushOptions};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::checkbox::Checkbox;
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::{Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    Styled as _, Window, div,
};

use crate::Workspace;

impl Workspace {
    /// El remoto rechazó el push de `options` porque tiene commits nuevos:
    /// ofrece hacer pull y repetir el push (si es la rama actual) o forzarlo
    /// con `--force-with-lease`.
    pub(crate) fn offer_push_rejected(
        &mut self,
        options: PushOptions,
        error: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let current = self.active_tab().is_some_and(|tab| {
            tab.repo.read(cx).snapshot().is_some_and(|s| {
                matches!(&s.refs.head, freekraken_git::Head::Branch { name, .. } if *name == options.branch)
            })
        });
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let pull = {
                let (this, options) = (this.clone(), options.clone());
                move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| {
                    let options = options.clone();
                    let _ = this.update(cx, |this, cx| this.pull_and_push(options, cx));
                    window.close_dialog(cx);
                }
            };
            let force = {
                let (this, options) = (this.clone(), options.clone());
                move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| {
                    let forced = PushOptions {
                        force_with_lease: true,
                        ..options.clone()
                    };
                    let _ = this.update(cx, |this, cx| {
                        this.run_operation(Operation::Push(forced), cx);
                    });
                    window.close_dialog(cx);
                }
            };
            dialog
                .title(t("ops.push_rejected"))
                .w(gpui::px(520.))
                .child(
                    v_flex()
                        .gap_2()
                        .text_sm()
                        .child(t("ops.push_rejected_body"))
                        .child(div().text_xs().child(error.clone())),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("push-rejected-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            div().debug_selector(|| "push-rejected-force".into()).child(
                                Button::new("push-rejected-force")
                                    .danger()
                                    .label(t("ops.force_push"))
                                    .on_click(force),
                            ),
                        )
                        .when(current, |this| {
                            this.child(
                                div().debug_selector(|| "push-rejected-pull".into()).child(
                                    Button::new("push-rejected-pull")
                                        .primary()
                                        .label(t("ops.pull_and_push"))
                                        .on_click(pull),
                                ),
                            )
                        }),
                )
        });
    }

    /// Pull de la rama actual con la estrategia de las preferencias y,
    /// detrás en la cola, el push que se rechazó.
    pub fn pull_and_push(&mut self, options: PushOptions, cx: &mut Context<Self>) {
        let mode = crate::git_actions::pull_mode(self.settings.git.pull);
        self.run_operation(Operation::Pull(mode), cx);
        self.run_operation(Operation::Push(options), cx);
    }

    /// Force push (`--force-with-lease`) de `options`, con confirmación si
    /// las preferencias la piden. El diálogo permite no volver a preguntar.
    pub(crate) fn force_push(
        &mut self,
        options: PushOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let forced = PushOptions {
            force_with_lease: true,
            ..options
        };
        let can_ask = window.root::<gpui::base::Root>().flatten().is_some();
        let target = forced.remote_branch.as_deref().unwrap_or(&forced.branch);
        let protected =
            freekraken_git_cli::is_protected(&self.settings.git.protected_branches, target);
        if !(self.settings.git.confirm_force_push || protected) || !can_ask {
            self.run_operation(Operation::Push(forced), cx);
            return;
        }
        let this = cx.entity().downgrade();
        let dont_ask = Rc::new(Cell::new(false));
        let label = format!(
            "{}/{}",
            forced.remote,
            forced.remote_branch.as_deref().unwrap_or(&forced.branch)
        );
        window.open_dialog(cx, move |dialog, _, _| {
            let confirm = {
                let (this, forced, dont_ask) = (this.clone(), forced.clone(), dont_ask.clone());
                move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| {
                    let forced = forced.clone();
                    let skip = dont_ask.get();
                    let _ = this.update(cx, |this, cx| {
                        if skip {
                            this.update_settings(cx, |s| s.git.confirm_force_push = false);
                        }
                        this.run_operation(Operation::Push(forced), cx);
                    });
                    window.close_dialog(cx);
                }
            };
            let toggle = dont_ask.clone();
            dialog
                .title(t_with("sync.force_title", &[("name", &label)]))
                .w(gpui::px(480.))
                .child(
                    v_flex()
                        .gap_3()
                        .text_sm()
                        .child(t("sync.force_body"))
                        .child(
                            Checkbox::new("force-push-dont-ask")
                                .label(t("sync.dont_ask"))
                                .checked(dont_ask.get())
                                .on_click(move |checked: &bool, window, _| {
                                    toggle.set(*checked);
                                    window.refresh();
                                }),
                        ),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("force-push-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            div().debug_selector(|| "force-push-confirm".into()).child(
                                Button::new("force-push-confirm")
                                    .danger()
                                    .label(t("ops.force_push"))
                                    .on_click(confirm),
                            ),
                        ),
                )
        });
    }

    /// Flecha junto a «Pull» con las variantes (SYNC-01): fetch de todos los
    /// remotos y pull con avance rápido o merge, solo avance rápido o
    /// rebase. La marcada es la de las preferencias (la del botón).
    pub(crate) fn render_pull_menu(&self, enabled: bool, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity();
        let default = crate::git_actions::pull_mode(self.settings.git.pull);
        Button::new("pull-menu")
            .debug_selector(|| "toolbar-pull-menu".into())
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::ChevronDown))
            .hint(t("sync.pull_menu"))
            .disabled(!enabled)
            .dropdown_menu(move |menu, _, _| {
                let item = |label: String, op: Operation, checked: bool| {
                    let view = view.clone();
                    PopupMenuItem::new(label)
                        .checked(checked)
                        .on_click(move |_, _, cx| {
                            let op = op.clone();
                            view.update(cx, |this, cx| this.run_operation(op, cx));
                        })
                };
                menu.item(item(
                    t("sync.fetch_all"),
                    Operation::Fetch { remote: None },
                    false,
                ))
                .separator()
                .item(item(
                    t("prefs.git.pull_merge"),
                    Operation::Pull(PullMode::Merge),
                    default == PullMode::Merge,
                ))
                .item(item(
                    t("prefs.git.pull_ff"),
                    Operation::Pull(PullMode::FastForwardOnly),
                    default == PullMode::FastForwardOnly,
                ))
                .item(item(
                    t("prefs.git.pull_rebase"),
                    Operation::Pull(PullMode::Rebase),
                    default == PullMode::Rebase,
                ))
            })
            .into_any_element()
    }
}

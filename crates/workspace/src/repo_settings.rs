//! Ajustes del repo (REPO-13): identidad local, ruta de hooks (HOOK-03),
//! URL de los remotos y acceso al `.gitignore`, que se guardan en la
//! configuración local del repo con `git config`; y la cuenta del
//! proveedor y el uso del fork, que se guardan en la base de la app al
//! elegirlos.

use std::path::Path;

use freekraken_i18n::{t, t_with};
use freekraken_repo_state::Operation;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputState};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::{ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, IntoElement as _, ParentElement as _,
    Styled as _, WeakEntity, Window, div, px,
};

use crate::Workspace;
use crate::branch_names::{BRANCH_PATTERN, branch_rule};

/// Claves de la configuración local que se editan, con su etiqueta.
const CONFIG_KEYS: [(&str, &str); 4] = [
    ("user.name", "repo_settings.user_name"),
    ("user.email", "repo_settings.user_email"),
    ("core.hooksPath", "repo_settings.hooks_path"),
    (BRANCH_PATTERN, "repo_settings.branch_pattern"),
];

/// Lo leído del repo al abrir el diálogo.
struct Current {
    config: Vec<Option<String>>,
    /// Lo que se usa si no hay valor local (la configuración global).
    global: Vec<Option<String>>,
    remotes: Vec<(String, String)>,
}

impl Workspace {
    /// Abre el diálogo de ajustes del repo activo.
    pub fn open_repo_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.clone();
        let git = repo.read(cx).git().clone();
        let remotes: Vec<(String, String)> = repo.read(cx).snapshot().map_or_else(Vec::new, |s| {
            s.refs
                .remotes
                .iter()
                .map(|r| (r.name.clone(), r.url.clone().unwrap_or_default()))
                .collect()
        });
        let task = cx.background_spawn(async move {
            Current {
                config: CONFIG_KEYS
                    .iter()
                    .map(|(key, _)| git.local_config_get(key))
                    .collect(),
                global: CONFIG_KEYS
                    .iter()
                    .map(|(key, _)| git.global_config_get(key))
                    .collect(),
                remotes,
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let current = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.show_repo_settings(current, window, cx);
            });
        })
        .detach();
    }

    #[allow(
        clippy::unused_self,
        clippy::too_many_lines,
        reason = "render declarativo del diálogo, llamado como método"
    )]
    fn show_repo_settings(
        &mut self,
        current: Current,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let input = |value: &Option<String>,
                     placeholder: Option<String>,
                     window: &mut Window,
                     cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut state = InputState::new(window, cx);
                if let Some(placeholder) = placeholder {
                    state = state.placeholder(placeholder);
                }
                state.set_value(value.clone().unwrap_or_default(), window, cx);
                state
            })
        };
        let config: Vec<Entity<InputState>> = current
            .config
            .iter()
            .zip(&current.global)
            .map(|(value, global)| {
                let placeholder = global
                    .as_ref()
                    .map(|g| t_with("repo_settings.global_value", &[("value", g)]));
                input(value, placeholder, window, cx)
            })
            .collect();
        let remotes: Vec<(String, String, Entity<InputState>)> = current
            .remotes
            .iter()
            .map(|(name, url)| {
                (
                    name.clone(),
                    url.clone(),
                    input(&Some(url.clone()), None, window, cx),
                )
            })
            .collect();
        let previous = current.config;
        let this = cx.entity().downgrade();
        let save = {
            let (config, remotes, this) = (config.clone(), remotes.clone(), this.clone());
            move |window: &mut Window, cx: &mut App| {
                let entries: Vec<(String, Option<String>)> = CONFIG_KEYS
                    .iter()
                    .zip(&config)
                    .zip(&previous)
                    .filter_map(|(((key, _), input), before)| {
                        let value = input.read(cx).value().trim().to_owned();
                        let value = (!value.is_empty()).then_some(value);
                        (value != *before).then(|| ((*key).to_owned(), value))
                    })
                    .collect();
                let urls: Vec<(String, String)> = remotes
                    .iter()
                    .filter_map(|(name, before, input)| {
                        let url = input.read(cx).value().trim().to_owned();
                        (!url.is_empty() && url != *before).then(|| (name.clone(), url))
                    })
                    .collect();
                let invalid = entries.iter().find_map(|(key, value)| {
                    let pattern = value.as_ref().filter(|_| key == BRANCH_PATTERN)?;
                    (!branch_rule(pattern).is_valid()).then(|| pattern.clone())
                });
                if let Some(pattern) = invalid {
                    crate::view::notify_error(
                        window,
                        t_with("repo_settings.bad_pattern", &[("pattern", &pattern)]),
                        cx,
                    );
                    return;
                }
                let _ = this.update(cx, |this, cx| {
                    if !entries.is_empty() {
                        this.run_operation(Operation::SetLocalConfig { entries }, cx);
                    }
                    for (name, url) in urls {
                        this.run_operation(Operation::SetRemoteUrl { name, url }, cx);
                    }
                });
                window.close_dialog(cx);
            }
        };
        let theme = cx.theme().clone();
        window.open_dialog(cx, move |dialog, _, cx| {
            let label = |key: &str| {
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t(key))
            };
            let mut body = v_flex().gap_1().text_sm();
            body = body.child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(t("repo_settings.identity")),
            );
            for ((_, key), input) in CONFIG_KEYS.iter().zip(&config) {
                body = body.child(label(key)).child(Input::new(input).small());
            }
            body = body.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t("repo_settings.hooks_hint")),
            );
            if !remotes.is_empty() {
                body = body.child(
                    div()
                        .pt_2()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(t("repo_settings.remotes")),
                );
                for (name, _, input) in &remotes {
                    body = body
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(name.clone()),
                        )
                        .child(Input::new(input).small());
                }
            }
            if let Some(provider) = provider_section(&this, cx) {
                body = body.child(provider);
            }
            let save = save.clone();
            let this = this.clone();
            let signing = this.clone();
            dialog
                .title(t("repo_settings.title"))
                .w(px(520.))
                .child(body)
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(
                            Button::new("repo-settings-gitignore")
                                .ghost()
                                .label(t("repo_settings.edit_gitignore"))
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = this.update(cx, |this, cx| {
                                        this.edit_file(Path::new(".gitignore"), window, cx);
                                    });
                                }),
                        )
                        .child(
                            Button::new("repo-settings-signing")
                                .ghost()
                                .label(t("repo_settings.signing"))
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = signing.update(cx, |this, cx| {
                                        this.open_signing(
                                            freekraken_git_cli::SigningScope::Local,
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                        )
                        .child(div().flex_1())
                        .child(
                            Button::new("repo-settings-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("repo-settings-save")
                                .primary()
                                .label(t("repo_settings.save"))
                                .on_click(move |_, window, cx| save(window, cx)),
                        ),
                )
        });
    }
}

/// Cuenta del proveedor y uso del fork del repo activo (REPO-13). Se lee
/// en cada pintado: lo elegido se aplica en el momento, como en el panel
/// del proveedor.
fn provider_section(view: &WeakEntity<Workspace>, cx: &App) -> Option<AnyElement> {
    let entity = view.upgrade()?;
    let workspace = entity.read(cx);
    let theme = cx.theme();
    let (matching, current) = workspace.matching_accounts()?;
    let hosting = workspace.active_hosting()?;
    let db_id = workspace.active_tab().and_then(|tab| tab.db_id);
    let fork = hosting.has_fork_pair.then(|| workspace.fork_mode(db_id));
    let label = |key: &str| {
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(t(key))
    };
    let mut section = v_flex().gap_1().child(
        div()
            .pt_2()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .child(t("repo_settings.provider")),
    );
    section = section.child(label("repo_settings.account"));
    if matching.is_empty() {
        section = section.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t("repo_settings.no_account")),
        );
    } else {
        let current_label = current.as_ref().map_or_else(
            || t("repo_settings.account_auto"),
            |a| format!("{} · {}", a.username, a.host),
        );
        let view = entity.clone();
        section = section.child(
            Button::new("repo-settings-account")
                .small()
                .outline()
                .label(current_label)
                .dropdown_menu(move |mut menu, _, _| {
                    let auto = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t("repo_settings.account_auto")).on_click(
                            move |_, _, cx| {
                                auto.update(cx, |this, cx| this.assign_account_choice(None, cx));
                            },
                        ),
                    );
                    for (id, account) in &matching {
                        let (id, view) = (*id, view.clone());
                        menu = menu.item(
                            PopupMenuItem::new(format!("{} · {}", account.username, account.host))
                                .checked(current.as_ref() == Some(account))
                                .on_click(move |_, _, cx| {
                                    view.update(cx, |this, cx| this.assign_account(id, cx));
                                }),
                        );
                    }
                    menu
                }),
        );
    }
    if let Some(mode) = fork {
        use crate::fork_mode::ForkMode;
        let view = entity.clone();
        section = section.child(label("fork.label")).child(
            Button::new("repo-settings-fork")
                .small()
                .outline()
                .label(t(mode.label_key()))
                .dropdown_menu(move |mut menu, _, _| {
                    for choice in [ForkMode::Contribute, ForkMode::Own] {
                        let view = view.clone();
                        menu = menu.item(
                            PopupMenuItem::new(t(choice.label_key()))
                                .checked(choice == mode)
                                .on_click(move |_, _, cx| {
                                    view.update(cx, |this, cx| this.set_fork_mode(choice, cx));
                                }),
                        );
                    }
                    menu
                }),
        );
        section = section.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t("repo_settings.fork_hint")),
        );
    }
    Some(section.into_any_element())
}

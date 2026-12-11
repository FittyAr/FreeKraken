//! Pantalla de preferencias.
//!
//! Cada campo lee y escribe `settings.toml` a través de la vista raíz: los
//! cambios se aplican al momento y se guardan en segundo plano.

use std::rc::Rc;

use freekraken_i18n::{t, t_with};
use freekraken_launcher::AppKind;
use freekraken_settings::{AiProvider, Settings, TerminalCursor, ThemeChoice};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::setting::{
    AnySettingField, NumberFieldOptions, SettingField, SettingGroup, SettingItem, SettingPage,
    Settings as SettingsView,
};
use gpui::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, App, AppContext as _, Axis, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, Styled as _, Subscription, div,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::Workspace;
use crate::onboarding::ThemeOption;

/// Apps externas detectadas al abrir las preferencias (buscar en el PATH en
/// cada fotograma sería caro).
#[derive(Debug, Clone, Default)]
pub(crate) struct DetectedApps {
    editors: Vec<(String, String)>,
    terminals: Vec<(String, String)>,
    /// Las que encuentra git; se buscan en segundo plano.
    diff_tools: Vec<(String, String)>,
    merge_tools: Vec<(String, String)>,
}

impl DetectedApps {
    fn detect() -> Self {
        let list = |kind| {
            freekraken_launcher::detect(kind)
                .into_iter()
                .map(|app| (app.id, app.name))
                .collect()
        };
        Self {
            editors: list(AppKind::Editor),
            terminals: list(AppKind::Terminal),
            ..Self::default()
        }
    }
}

/// Clave en minúsculas con la que serde guarda una variante.
fn variant_key<T: Serialize>(value: &T) -> SharedString {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
        .into()
}

fn variant_from<T: DeserializeOwned>(key: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(key.to_owned())).ok()
}

fn options(pairs: &[(&str, &str)]) -> Vec<(SharedString, SharedString)> {
    pairs
        .iter()
        .map(|(key, label)| (SharedString::from((*key).to_owned()), t(label).into()))
        .collect()
}

/// Constructores de campos enlazados a un valor de las preferencias.
struct Fields(Entity<Workspace>);

impl Fields {
    fn read<T: 'static>(&self, get: fn(&Settings) -> T) -> impl Fn(&App) -> T + 'static {
        let ws = self.0.clone();
        move |cx| get(&ws.read(cx).settings)
    }

    fn write<T: 'static>(&self, set: fn(&mut Settings, T)) -> impl Fn(T, &mut App) + 'static {
        let ws = self.0.clone();
        move |value, cx| {
            ws.update(cx, |ws, cx| ws.update_settings(cx, |s| set(s, value)));
        }
    }

    fn switch(
        &self,
        get: fn(&Settings) -> bool,
        set: fn(&mut Settings, bool),
    ) -> SettingField<bool> {
        SettingField::switch(self.read(get), self.write(set))
    }

    fn number(
        &self,
        (min, max, step): (f64, f64, f64),
        get: fn(&Settings) -> f64,
        set: fn(&mut Settings, f64),
    ) -> SettingField<f64> {
        SettingField::number_input(NumberFieldOptions { min, max, step }, self.read(get), {
            let write = self.write(set);
            move |value: f64, cx: &mut App| write(value.clamp(min, max), cx)
        })
    }

    /// Campo de texto; `key` es la clave de su título.
    fn text(
        &self,
        key: &str,
        get: fn(&Settings) -> Option<String>,
        set: fn(&mut Settings, Option<String>),
    ) -> SettingField<SharedString> {
        let read = self.read(get);
        let write = self.write(set);
        text_field(
            t(key),
            move |cx| read(cx).unwrap_or_default().into(),
            move |value: SharedString, cx| {
                let value = value.trim();
                write((!value.is_empty()).then(|| value.to_owned()), cx);
            },
        )
    }

    fn choice(
        &self,
        options: Vec<(SharedString, SharedString)>,
        get: fn(&Settings) -> SharedString,
        set: fn(&mut Settings, &str),
    ) -> SettingField<SharedString> {
        let read = self.read(get);
        let ws = self.0.clone();
        dropdown(options, read, move |value: SharedString, cx| {
            ws.update(cx, |ws, cx| ws.update_settings(cx, |s| set(s, &value)));
        })
    }

    /// Botón que lanza una acción de la vista raíz.
    fn button(
        &self,
        id: &'static str,
        label: &'static str,
        run: fn(&mut Workspace, &mut gpui::Window, &mut Context<Workspace>),
    ) -> SettingField<SharedString> {
        let ws = self.0.clone();
        SettingField::render(move |_, _, _| {
            let ws = ws.clone();
            Button::new(id)
                .outline()
                .label(t(label))
                .on_click(move |_, window, cx| {
                    ws.update(cx, |ws, cx| run(ws, window, cx));
                })
        })
    }
}

fn item(key: &str, field: impl AnySettingField + 'static) -> SettingItem {
    SettingItem::new(t(key), field)
}

/// Campo con una explicación debajo (clave `<clave>_hint`).
fn described(key: &str, field: impl AnySettingField + 'static) -> SettingItem {
    SettingItem::new(t(key), field).description(t(&format!("{key}_hint")))
}

/// Texto de un campo de preferencias y el último valor guardado que se vio.
struct TextFieldState {
    input: Entity<InputState>,
    saved: SharedString,
    _subscription: Subscription,
}

/// Campo de texto. Lo que se guarda va sin espacios sobrantes (y las listas,
/// normalizadas), así que no siempre es igual a lo escrito: el de gpui-kit
/// pondría el valor guardado con cada tecla y borraría el espacio o la coma
/// que se acaban de escribir. Aquí el texto solo se sustituye si el valor
/// cambia por otro lado.
fn text_field(
    title: impl Into<SharedString>,
    read: impl Fn(&App) -> SharedString + 'static,
    write: impl Fn(SharedString, &mut App) + 'static,
) -> SettingField<SharedString> {
    let title = title.into();
    let (read, write) = (Rc::new(read), Rc::new(write));
    SettingField::render(move |render, window, cx| {
        let saved = read(cx);
        let key = format!(
            "pref-text-{}-{}-{}",
            render.page_ix(),
            render.group_ix(),
            render.item_ix()
        );
        let state = window.use_keyed_state(SharedString::from(key), cx, {
            let (read, write, saved) = (read.clone(), write.clone(), saved.clone());
            |window, cx| {
                let input = cx.new(|cx| InputState::new(window, cx).default_value(saved.clone()));
                let subscription = cx.subscribe(
                    &input,
                    move |this: &mut TextFieldState, input, event, cx| {
                        if matches!(event, InputEvent::Change) {
                            write(input.read(cx).value(), cx);
                            this.saved = read(cx);
                        }
                    },
                );
                TextFieldState {
                    input,
                    saved,
                    _subscription: subscription,
                }
            }
        });
        state.update(cx, |state, cx| {
            if state.saved != saved {
                state.saved = saved.clone();
                state
                    .input
                    .update(cx, |input, cx| input.set_value(saved, window, cx));
            }
        });
        div()
            .debug_selector(|| "pref-text".into())
            .map(|this| {
                // El título ocupa hasta 3/5 del ancho: con los 16 rem de
                // gpui-kit, el campo se saldría del panel.
                if render.layout() == Axis::Vertical {
                    this.w_full()
                } else {
                    this.w_56()
                }
            })
            .child(
                Input::new(&state.read(cx).input)
                    .aria_label(title.clone())
                    .disabled(render.is_disabled())
                    .with_size(render.size()),
            )
    })
}

/// Desplegable de opciones. El de gpui-kit abre el menú alineado a la
/// derecha del botón; cuando el campo ocupa todo el ancho (debajo del
/// título) se abre alineado a la izquierda, justo debajo.
fn dropdown(
    options: Vec<(SharedString, SharedString)>,
    read: impl Fn(&App) -> SharedString + 'static,
    write: impl Fn(SharedString, &mut App) + 'static,
) -> SettingField<SharedString> {
    let options = Rc::new(options);
    let write = Rc::new(write);
    SettingField::render(move |render, _, cx| {
        let current = read(cx);
        let label = options
            .iter()
            .find(|(value, _)| *value == current)
            .map_or_else(|| current.clone(), |(_, label)| label.clone());
        let vertical = render.layout() == Axis::Vertical;
        let anchor = if vertical {
            Anchor::TopLeft
        } else {
            Anchor::TopRight
        };
        let (options, write) = (options.clone(), write.clone());
        Button::new("btn")
            .when(vertical, gpui::Styled::w_full)
            .label(label)
            .dropdown_caret(true)
            .outline()
            .disabled(render.is_disabled())
            .with_size(render.size())
            .dropdown_menu_with_anchor(anchor, move |menu, _, _| {
                options.iter().fold(menu, |menu, (value, label)| {
                    let (value, write) = (value.clone(), write.clone());
                    menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(value == current)
                            .on_click(move |_, _, cx| write(value.clone(), cx)),
                    )
                })
            })
    })
}

/// Agentes de código de `[tools]`: nombre y comando de cada uno, con
/// botones para quitarlo y para añadir otro.
fn agents_group(ws: &Entity<Workspace>, count: usize) -> SettingGroup {
    let field = |ix: usize, command: bool| {
        let (read, write) = (ws.clone(), ws.clone());
        let title = if command {
            "prefs.tools.agent_command"
        } else {
            "prefs.tools.agent_name"
        };
        text_field(
            format!("{} {}", t(title), ix + 1),
            move |cx| {
                read.read(cx)
                    .settings
                    .tools
                    .agents
                    .get(ix)
                    .map(|a| if command { &a.command } else { &a.name })
                    .cloned()
                    .unwrap_or_default()
                    .into()
            },
            move |value: SharedString, cx| {
                write.update(cx, |ws, cx| {
                    ws.update_settings(cx, |s| {
                        if let Some(agent) = s.tools.agents.get_mut(ix) {
                            let value = value.trim().to_owned();
                            if command {
                                agent.command = value;
                            } else {
                                agent.name = value;
                            }
                        }
                    });
                });
            },
        )
    };
    let mut group = SettingGroup::new()
        .title(t("prefs.tools.agents"))
        .description(t("prefs.tools.agents_hint"));
    for ix in 0..count {
        let number = ix + 1;
        let remove = ws.clone();
        group = group
            .item(SettingItem::new(
                format!("{} {number}", t("prefs.tools.agent_name")),
                field(ix, false),
            ))
            .item(SettingItem::new(
                format!("{} {number}", t("prefs.tools.agent_command")),
                field(ix, true),
            ))
            .item(SettingItem::render(move |_, _, _| {
                let remove = remove.clone();
                h_flex().w_full().justify_end().child(
                    Button::new(("prefs-agent-remove", ix))
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::Trash))
                        .label(t("prefs.tools.remove_agent"))
                        .on_click(move |_, _, cx| {
                            remove.update(cx, |ws, cx| {
                                ws.update_settings(cx, |s| {
                                    if ix < s.tools.agents.len() {
                                        s.tools.agents.remove(ix);
                                    }
                                });
                            });
                        }),
                )
            }));
    }
    let add = ws.clone();
    group.item(SettingItem::render(move |_, _, _| {
        let add = add.clone();
        h_flex().w_full().child(
            Button::new("prefs-agent-add")
                .outline()
                .small()
                .icon(Icon::new(IconName::Plus))
                .label(t("prefs.tools.add_agent"))
                .on_click(move |_, _, cx| {
                    add.update(cx, |ws, cx| {
                        ws.update_settings(cx, |s| {
                            s.tools
                                .agents
                                .push(freekraken_settings::AgentTool::default());
                        });
                    });
                }),
        )
    }))
}

/// Lista de apps para elegir: la automática y las detectadas.
fn app_options(found: &[(String, String)]) -> Vec<(SharedString, SharedString)> {
    let mut list = vec![(SharedString::default(), t("prefs.tools.auto").into())];
    list.extend(
        found
            .iter()
            .map(|(id, name)| (id.clone().into(), name.clone().into())),
    );
    list
}

/// Lista de herramientas de git: la configurada y las detectadas.
fn tool_options(found: &[(String, String)]) -> Vec<(SharedString, SharedString)> {
    let mut list = app_options(found);
    list[0].1 = t("prefs.git.tool_default").into();
    list
}

impl Workspace {
    /// Abre o cierra la pantalla de preferencias.
    pub fn toggle_preferences(&mut self, cx: &mut Context<Self>) {
        if self.preferences.is_some() {
            self.preferences = None;
        } else {
            self.preferences = Some(DetectedApps::detect());
            self.detect_git_tools(cx);
            self.refresh_connection_info(cx);
            self.hosting.launchpad.open = false;
        }
        cx.notify();
    }

    /// Busca las herramientas de diff y merge que hay en el equipo (EXT-03).
    fn detect_git_tools(&self, cx: &mut Context<Self>) {
        let git = self.git_for_config(cx);
        let list = |tools: Vec<freekraken_git_cli::ExternalTool>| {
            tools.into_iter().map(|t| (t.id, t.name)).collect()
        };
        let task = cx.background_spawn(async move { (git.diff_tools(), git.merge_tools()) });
        cx.spawn(async move |this, cx| {
            let (diff, merge) = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(apps) = &mut this.preferences {
                    apps.diff_tools = list(diff);
                    apps.merge_tools = list(merge);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Pregunta la rama inicial de los repos nuevos (`init.defaultBranch`).
    fn prompt_default_branch(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        const KEY: &str = "init.defaultBranch";
        let git = self.base_git_cli();
        let current = git
            .global_config_get(KEY)
            .unwrap_or_else(|| "main".to_owned());
        self.prompt_fields(
            t("prefs.git.default_branch"),
            vec![(t("prefs.git.default_branch"), current)],
            Rc::new(move |_, values, window, cx| {
                let name = values.first().map_or("", |v| v.trim());
                if name.is_empty() {
                    return;
                }
                match git.global_config_set(KEY, name) {
                    Ok(()) => crate::view::notify_info(
                        window,
                        freekraken_i18n::t_with(
                            "prefs.git.default_branch_saved",
                            &[("name", name)],
                        ),
                        cx,
                    ),
                    Err(err) => crate::view::notify_error(window, err.to_string(), cx),
                }
            }),
            window,
            cx,
        );
    }

    pub fn is_preferences_open(&self) -> bool {
        self.preferences.is_some()
    }

    #[allow(clippy::too_many_lines, reason = "una entrada por preferencia")]
    pub(crate) fn render_preferences(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let apps = self.preferences.clone().unwrap_or_default();
        let f = Fields(cx.entity());

        let general = SettingPage::new(t("prefs.general.title"))
            .icon(Icon::new(IconName::Settings))
            .group(
                SettingGroup::new()
                    .item(item(
                        "prefs.general.language",
                        f.choice(
                            options(&[
                                ("", "prefs.general.language_system"),
                                ("es", "prefs.general.language_es"),
                                ("en", "prefs.general.language_en"),
                            ]),
                            |s| s.general.locale.clone().unwrap_or_default().into(),
                            |s, v| s.general.locale = (!v.is_empty()).then(|| v.to_owned()),
                        ),
                    ))
                    .item(item(
                        "prefs.general.restore_tabs",
                        f.switch(
                            |s| s.general.restore_tabs,
                            |s, v| s.general.restore_tabs = v,
                        ),
                    ))
                    .item(item(
                        "prefs.general.confirm_trash_repo",
                        f.switch(
                            |s| s.general.confirm_trash_repo,
                            |s, v| s.general.confirm_trash_repo = v,
                        ),
                    ))
                    .item(described(
                        "prefs.general.auto_fetch",
                        f.number(
                            (0.0, 240.0, 1.0),
                            |s| f64::from(s.general.auto_fetch_minutes),
                            |s, v| s.general.auto_fetch_minutes = to_u32(v),
                        ),
                    ))
                    .item(item(
                        "prefs.general.initial_commits",
                        f.number(
                            (500.0, 100_000.0, 100.0),
                            |s| f64::from(s.general.initial_graph_commits),
                            |s, v| s.general.initial_graph_commits = to_u32(v),
                        ),
                    )),
            );

        let profile = SettingPage::new(t("prefs.profile.title"))
            .icon(Icon::new(IconName::User))
            .description(t_with(
                "prefs.profile.description",
                &[("profile", &self.profile_label())],
            ))
            .group(
                SettingGroup::new()
                    .item(described(
                        "prefs.profile.avatar",
                        f.text(
                            "prefs.profile.avatar",
                            |s| s.profile.avatar.clone(),
                            |s, v| s.profile.avatar = v,
                        ),
                    ))
                    .item(described(
                        "prefs.profile.git_name",
                        f.text(
                            "prefs.profile.git_name",
                            |s| s.profile.git_name.clone(),
                            |s, v| s.profile.git_name = v,
                        ),
                    ))
                    .item(described(
                        "prefs.profile.git_email",
                        f.text(
                            "prefs.profile.git_email",
                            |s| s.profile.git_email.clone(),
                            |s, v| s.profile.git_email = v,
                        ),
                    ))
                    .item(item(
                        "prefs.profile.switch",
                        f.button(
                            "prefs-profiles",
                            "prefs.profile.switch_button",
                            |ws, window, cx| {
                                ws.open_profile_picker(window, cx);
                            },
                        ),
                    )),
            );

        let mut themes: Vec<(SharedString, SharedString)> = crate::onboarding::theme_options(cx)
            .into_iter()
            .map(|(option, label)| {
                let key = match option {
                    ThemeOption::Mode(choice) => format!("mode:{}", variant_key(&choice)),
                    ThemeOption::Named(name) => format!("named:{name}"),
                };
                (key.into(), label.into())
            })
            .collect();
        themes.dedup();
        let appearance = SettingPage::new(t("prefs.appearance.title"))
            .icon(Icon::new(IconName::Sun))
            .group(
                SettingGroup::new()
                    .item(item(
                        "prefs.appearance.theme",
                        f.choice(
                            themes,
                            |s| match &s.appearance.custom_theme {
                                Some(name) => format!("named:{name}").into(),
                                None => format!("mode:{}", variant_key(&s.appearance.theme)).into(),
                            },
                            |s, v| {
                                if let Some(name) = v.strip_prefix("named:") {
                                    s.appearance.custom_theme = Some(name.to_owned());
                                } else if let Some(choice) = v
                                    .strip_prefix("mode:")
                                    .and_then(variant_from::<ThemeChoice>)
                                {
                                    s.appearance.theme = choice;
                                    s.appearance.custom_theme = None;
                                }
                            },
                        ),
                    ))
                    .item(item(
                        "prefs.appearance.density",
                        f.choice(
                            options(&[
                                ("compact", "prefs.appearance.density_compact"),
                                ("normal", "prefs.appearance.density_normal"),
                                ("comfortable", "prefs.appearance.density_comfortable"),
                            ]),
                            |s| variant_key(&s.appearance.density),
                            |s, v| {
                                if let Some(d) = variant_from(v) {
                                    s.appearance.density = d;
                                }
                            },
                        ),
                    ))
                    .item(item(
                        "prefs.appearance.avatars",
                        f.choice(
                            options(&[
                                ("avatar", "prefs.appearance.avatars_image"),
                                ("initials", "prefs.appearance.avatars_initials"),
                            ]),
                            |s| variant_key(&s.appearance.avatars),
                            |s, v| {
                                if let Some(a) = variant_from(v) {
                                    s.appearance.avatars = a;
                                }
                            },
                        ),
                    ))
                    .item(item(
                        "prefs.appearance.absolute_dates",
                        f.switch(
                            |s| s.appearance.absolute_dates,
                            |s, v| s.appearance.absolute_dates = v,
                        ),
                    ))
                    .item(item(
                        "prefs.appearance.date_format",
                        f.choice(
                            options(&[
                                ("iso", "prefs.appearance.date_iso"),
                                ("day_first", "prefs.appearance.date_day_first"),
                                ("month_first", "prefs.appearance.date_month_first"),
                            ]),
                            |s| variant_key(&s.appearance.date_format),
                            |s, v| {
                                if let Some(d) = variant_from(v) {
                                    s.appearance.date_format = d;
                                }
                            },
                        ),
                    ))
                    .item(item(
                        "prefs.appearance.zoom",
                        f.number(
                            (80.0, 300.0, 10.0),
                            |s| f64::from(s.appearance.clamped_zoom() * 100.0).round(),
                            |s, v| s.appearance.zoom = to_f32(v) / 100.0,
                        ),
                    ))
                    .item(described(
                        "prefs.appearance.code_font",
                        f.text(
                            "prefs.appearance.code_font",
                            |s| s.appearance.code_font_family.clone(),
                            |s, v| s.appearance.code_font_family = v,
                        ),
                    ))
                    .item(item(
                        "prefs.appearance.code_font_size",
                        f.number(
                            (8.0, 32.0, 1.0),
                            |s| f64::from(s.appearance.code_font_size.unwrap_or(13.0)),
                            |s, v| s.appearance.code_font_size = Some(to_f32(v)),
                        ),
                    ))
                    .item(item(
                        "prefs.appearance.toolbar_labels",
                        f.switch(
                            |s| s.appearance.toolbar_labels,
                            |s, v| s.appearance.toolbar_labels = v,
                        ),
                    ))
                    .item(item(
                        "prefs.appearance.reduce_motion",
                        f.switch(
                            |s| s.appearance.reduce_motion,
                            |s, v| s.appearance.reduce_motion = v,
                        ),
                    ))
                    .item(item(
                        "prefs.appearance.group_worktree_tabs",
                        f.switch(
                            |s| s.appearance.group_worktree_tabs,
                            |s, v| s.appearance.group_worktree_tabs = v,
                        ),
                    ))
                    .item(item(
                        "prefs.appearance.notifications",
                        f.choice(
                            options(&[
                                ("top_right", "prefs.appearance.notif_top_right"),
                                ("top_left", "prefs.appearance.notif_top_left"),
                                ("top_center", "prefs.appearance.notif_top_center"),
                                ("bottom_right", "prefs.appearance.notif_bottom_right"),
                                ("bottom_left", "prefs.appearance.notif_bottom_left"),
                                ("bottom_center", "prefs.appearance.notif_bottom_center"),
                            ]),
                            |s| variant_key(&s.appearance.notification_position),
                            |s, v| {
                                if let Some(p) = variant_from(v) {
                                    s.appearance.notification_position = p;
                                }
                            },
                        ),
                    )),
            );

        let graph = SettingPage::new(t("prefs.graph.title"))
            .icon(Icon::new(IconName::GitCommitHorizontal))
            .group(
                SettingGroup::new()
                    .item(item(
                        "prefs.graph.show_refs",
                        f.switch(|s| s.graph.show_refs, |s, v| s.graph.show_refs = v),
                    ))
                    .item(item(
                        "prefs.graph.show_author",
                        f.switch(|s| s.graph.show_author, |s, v| s.graph.show_author = v),
                    ))
                    .item(item(
                        "prefs.graph.show_date",
                        f.switch(|s| s.graph.show_date, |s, v| s.graph.show_date = v),
                    ))
                    .item(item(
                        "prefs.graph.show_sha",
                        f.switch(|s| s.graph.show_sha, |s, v| s.graph.show_sha = v),
                    ))
                    .item(item(
                        "prefs.graph.highlight",
                        f.switch(
                            |s| s.graph.highlight_on_hover,
                            |s, v| s.graph.highlight_on_hover = v,
                        ),
                    ))
                    .item(item(
                        "prefs.graph.minimap",
                        f.switch(|s| s.graph.show_minimap, |s, v| s.graph.show_minimap = v),
                    ))
                    .item(item(
                        "prefs.graph.hide_ambiguous",
                        f.switch(
                            |s| s.graph.hide_ambiguous_refs,
                            |s, v| s.graph.hide_ambiguous_refs = v,
                        ),
                    ))
                    .item(item(
                        "prefs.graph.hide_prefetch",
                        f.switch(
                            |s| s.graph.hide_prefetch_refs,
                            |s, v| s.graph.hide_prefetch_refs = v,
                        ),
                    ))
                    .item(item(
                        "prefs.graph.hide_notes",
                        f.switch(|s| s.graph.hide_notes, |s, v| s.graph.hide_notes = v),
                    ))
                    .item(item(
                        "prefs.graph.signatures",
                        f.switch(
                            |s| s.graph.show_signatures,
                            |s, v| s.graph.show_signatures = v,
                        ),
                    )),
            )
            .group(
                SettingGroup::new()
                    .title(t("prefs.diff.title"))
                    .item(item(
                        "prefs.diff.layout",
                        f.choice(
                            options(&[
                                ("unified", "prefs.diff.unified"),
                                ("inline", "prefs.diff.inline"),
                                ("split", "prefs.diff.split"),
                            ]),
                            |s| variant_key(&s.diff.layout),
                            |s, v| {
                                if let Some(l) = variant_from(v) {
                                    s.diff.layout = l;
                                }
                            },
                        ),
                    ))
                    .item(item(
                        "prefs.diff.full_file",
                        f.switch(|s| s.diff.full_file, |s, v| s.diff.full_file = v),
                    ))
                    .item(item(
                        "prefs.diff.wrap",
                        f.switch(|s| s.diff.wrap, |s, v| s.diff.wrap = v),
                    ))
                    .item(item(
                        "prefs.diff.ignore_whitespace",
                        f.switch(
                            |s| s.diff.ignore_whitespace,
                            |s, v| s.diff.ignore_whitespace = v,
                        ),
                    ))
                    .item(item(
                        "prefs.diff.image_mode",
                        f.choice(
                            options(&[
                                ("side_by_side", "prefs.diff.image_side_by_side"),
                                ("swipe", "prefs.diff.image_swipe"),
                                ("onion_skin", "prefs.diff.image_onion_skin"),
                                ("difference", "prefs.diff.image_difference"),
                            ]),
                            |s| variant_key(&s.diff.image_mode),
                            |s, v| {
                                if let Some(m) = variant_from(v) {
                                    s.diff.image_mode = m;
                                }
                            },
                        ),
                    ))
                    .item(item(
                        "prefs.diff.context",
                        f.number(
                            (0.0, 50.0, 1.0),
                            |s| f64::from(s.diff.context_lines),
                            |s, v| s.diff.context_lines = to_u32(v),
                        ),
                    ))
                    .item(item(
                        "prefs.diff.tab_size",
                        f.number(
                            (1.0, 16.0, 1.0),
                            |s| f64::from(s.diff.tab_size),
                            |s, v| s.diff.tab_size = u8::try_from(to_u32(v)).unwrap_or(4),
                        ),
                    ))
                    .item(item(
                        "prefs.diff.line_numbers",
                        f.switch(|s| s.diff.line_numbers, |s, v| s.diff.line_numbers = v),
                    ))
                    .item(item(
                        "prefs.diff.minimap",
                        f.switch(|s| s.diff.show_minimap, |s, v| s.diff.show_minimap = v),
                    )),
            );

        let git = SettingPage::new(t("prefs.git.title"))
            .icon(Icon::new(IconName::GitBranch))
            .group(
                SettingGroup::new()
                    .item(item(
                        "prefs.git.pull",
                        f.choice(
                            options(&[
                                ("fast_forward_or_merge", "prefs.git.pull_merge"),
                                ("fast_forward_only", "prefs.git.pull_ff"),
                                ("rebase", "prefs.git.pull_rebase"),
                            ]),
                            |s| variant_key(&s.git.pull),
                            |s, v| {
                                if let Some(p) = variant_from(v) {
                                    s.git.pull = p;
                                }
                            },
                        ),
                    ))
                    .item(item(
                        "prefs.git.confirm_discard",
                        f.switch(|s| s.git.confirm_discard, |s, v| s.git.confirm_discard = v),
                    ))
                    .item(item(
                        "prefs.git.sign_off",
                        f.switch(|s| s.git.sign_off, |s, v| s.git.sign_off = v),
                    ))
                    .item(described(
                        "prefs.git.signing",
                        f.button(
                            "prefs-signing",
                            "prefs.git.signing_button",
                            |ws, window, cx| {
                                ws.open_signing(
                                    freekraken_git_cli::SigningScope::Global,
                                    window,
                                    cx,
                                );
                            },
                        ),
                    ))
                    .item(described(
                        "prefs.git.local_changes",
                        f.choice(
                            options(&[
                                ("ask", "prefs.git.local_changes_ask"),
                                ("keep", "prefs.git.local_changes_keep"),
                                ("stash", "prefs.git.local_changes_stash"),
                            ]),
                            |s| variant_key(&s.git.local_changes),
                            |s, v| {
                                if let Some(p) = variant_from(v) {
                                    s.git.local_changes = p;
                                }
                            },
                        ),
                    ))
                    .item(described(
                        "prefs.git.summary_limit",
                        f.number(
                            (0.0, 200.0, 1.0),
                            |s| f64::from(s.git.summary_limit),
                            |s, v| s.git.summary_limit = to_u32(v),
                        ),
                    ))
                    .item(described(
                        "prefs.git.auto_fast_forward",
                        f.switch(
                            |s| s.git.auto_fast_forward,
                            |s, v| s.git.auto_fast_forward = v,
                        ),
                    ))
                    .item(item(
                        "prefs.git.confirm_force_push",
                        f.switch(
                            |s| s.git.confirm_force_push,
                            |s, v| s.git.confirm_force_push = v,
                        ),
                    ))
                    .item(described(
                        "prefs.git.protected",
                        f.text(
                            "prefs.git.protected",
                            |s| {
                                (!s.git.protected_branches.is_empty())
                                    .then(|| s.git.protected_branches.join(", "))
                            },
                            |s, v| {
                                s.git.protected_branches =
                                    crate::pulls::split_list(&v.unwrap_or_default());
                            },
                        ),
                    ))
                    .item(described(
                        "prefs.git.check_secrets",
                        f.switch(|s| s.git.check_secrets, |s, v| s.git.check_secrets = v),
                    ))
                    .item(described(
                        "prefs.git.default_branch",
                        f.button(
                            "prefs-default-branch",
                            "prefs.git.default_branch_button",
                            Workspace::prompt_default_branch,
                        ),
                    ))
                    .item(described(
                        "prefs.git.path",
                        f.text(
                            "prefs.git.path",
                            |s| s.git.git_path.clone(),
                            |s, v| s.git.git_path = v,
                        ),
                    ))
                    .item(described(
                        "prefs.git.prune_gone",
                        f.switch(
                            |s| s.git.prune_gone_branches,
                            |s, v| s.git.prune_gone_branches = v,
                        ),
                    ))
                    .item(described(
                        "prefs.git.merge_tool",
                        f.choice(
                            tool_options(&apps.merge_tools),
                            |s| s.git.merge_tool.clone().unwrap_or_default().into(),
                            |s, v| s.git.merge_tool = (!v.is_empty()).then(|| v.to_owned()),
                        ),
                    ))
                    .item(described(
                        "prefs.git.diff_tool",
                        f.choice(
                            tool_options(&apps.diff_tools),
                            |s| s.git.diff_tool.clone().unwrap_or_default().into(),
                            |s, v| s.git.diff_tool = (!v.is_empty()).then(|| v.to_owned()),
                        ),
                    ))
                    .item(described(
                        "prefs.git.follow_tags",
                        f.switch(|s| s.git.follow_tags, |s, v| s.git.follow_tags = v),
                    ))
                    .item(described(
                        "prefs.git.spell_check",
                        f.switch(|s| s.git.spell_check, |s, v| s.git.spell_check = v),
                    ))
                    .item(described(
                        "prefs.git.spell_languages",
                        f.text(
                            "prefs.git.spell_languages",
                            |s| {
                                (!s.git.spell_languages.is_empty())
                                    .then(|| s.git.spell_languages.join(", "))
                            },
                            |s, v| {
                                s.git.spell_languages = v
                                    .unwrap_or_default()
                                    .split([',', ' '])
                                    .map(str::trim)
                                    .filter(|l| !l.is_empty())
                                    .map(str::to_owned)
                                    .collect();
                            },
                        ),
                    ))
                    .item(described(
                        "prefs.git.dictionaries",
                        crate::dictionaries::dictionaries_field(&f.0),
                    ))
                    .item(described(
                        "prefs.git.login_shell_env",
                        f.switch(|s| s.git.login_shell_env, |s, v| s.git.login_shell_env = v),
                    ))
                    .items(
                        // En Windows no hay shell de inicio de sesión que leer.
                        cfg!(not(windows)).then(|| {
                            described(
                                "prefs.git.shell_env_reload",
                                f.button(
                                    "prefs-shell-env",
                                    "prefs.git.shell_env_reload_button",
                                    Workspace::reload_shell_env,
                                ),
                            )
                        }),
                    ),
            )
            .group(self.connection_settings(cx))
            .group(
                SettingGroup::new()
                    .title(t("prefs.network.title"))
                    .item(described(
                        "prefs.network.proxy",
                        f.choice(
                            options(&[
                                ("system", "prefs.network.proxy_system"),
                                ("git", "prefs.network.proxy_git"),
                                ("none", "prefs.network.proxy_none"),
                                ("manual", "prefs.network.proxy_manual"),
                            ]),
                            |s| variant_key(&s.git.proxy),
                            |s, v| {
                                if let Some(p) = variant_from(v) {
                                    s.git.proxy = p;
                                }
                            },
                        ),
                    ))
                    .item(described(
                        "prefs.network.proxy_url",
                        f.text(
                            "prefs.network.proxy_url",
                            |s| s.git.proxy_url.clone(),
                            |s, v| s.git.proxy_url = v,
                        ),
                    ))
                    .item(described(
                        "prefs.network.credential_manager",
                        f.switch(
                            |s| s.git.credential_manager,
                            |s, v| s.git.credential_manager = v,
                        ),
                    )),
            )
            .group(
                SettingGroup::new()
                    .title(t("prefs.hosting.title"))
                    .item(item(
                        "prefs.hosting.accounts",
                        f.button(
                            "prefs-accounts",
                            "prefs.hosting.manage",
                            |ws, window, cx| {
                                ws.open_accounts(window, cx);
                            },
                        ),
                    ))
                    .item(item(
                        "prefs.hosting.ssh_keys",
                        f.button(
                            "prefs-ssh-keys",
                            "prefs.hosting.ssh_manage",
                            |ws, window, cx| {
                                ws.open_ssh_keys(window, cx);
                            },
                        ),
                    ))
                    .item(item(
                        "prefs.hosting.refresh",
                        f.number(
                            (1.0, 240.0, 1.0),
                            |s| f64::from(s.hosting.refresh_minutes),
                            |s, v| s.hosting.refresh_minutes = to_u32(v),
                        ),
                    ))
                    .item(described(
                        "prefs.hosting.github_client",
                        f.text(
                            "prefs.hosting.github_client",
                            |s| s.hosting.github_client_id.clone(),
                            |s, v| s.hosting.github_client_id = v,
                        ),
                    ))
                    .item(described(
                        "prefs.hosting.gitlab_client",
                        f.text(
                            "prefs.hosting.gitlab_client",
                            |s| s.hosting.gitlab_client_id.clone(),
                            |s, v| s.hosting.gitlab_client_id = v,
                        ),
                    ))
                    .item(described(
                        "prefs.hosting.azure_client",
                        f.text(
                            "prefs.hosting.azure_client",
                            |s| s.hosting.azure_client_id.clone(),
                            |s, v| s.hosting.azure_client_id = v,
                        ),
                    ))
                    .item(described(
                        "prefs.hosting.bitbucket_client",
                        f.text(
                            "prefs.hosting.bitbucket_client",
                            |s| s.hosting.bitbucket_client_id.clone(),
                            |s, v| s.hosting.bitbucket_client_id = v,
                        ),
                    ))
                    .item(described(
                        "prefs.hosting.bitbucket_secret",
                        f.text(
                            "prefs.hosting.bitbucket_secret",
                            |s| s.hosting.bitbucket_client_secret.clone(),
                            |s, v| s.hosting.bitbucket_client_secret = v,
                        ),
                    )),
            )
            .group(
                SettingGroup::new()
                    .title(t("prefs.hosting.notify"))
                    .description(t("prefs.hosting.notify_hint"))
                    .item(item(
                        "prefs.hosting.notify_checks",
                        f.switch(
                            |s| s.hosting.notify_checks,
                            |s, v| s.hosting.notify_checks = v,
                        ),
                    ))
                    .item(item(
                        "prefs.hosting.notify_reviews",
                        f.switch(
                            |s| s.hosting.notify_reviews,
                            |s, v| s.hosting.notify_reviews = v,
                        ),
                    ))
                    .item(item(
                        "prefs.hosting.notify_comments",
                        f.switch(
                            |s| s.hosting.notify_comments,
                            |s, v| s.hosting.notify_comments = v,
                        ),
                    ))
                    .item(described(
                        "prefs.hosting.keep_running",
                        f.switch(
                            |s| s.hosting.keep_running,
                            |s, v| s.hosting.keep_running = v,
                        ),
                    )),
            );

        let tools = SettingPage::new(t("prefs.tools.title"))
            .icon(Icon::new(IconName::SquareTerminal))
            .group(
                SettingGroup::new()
                    .title(t("prefs.tools.external"))
                    .item(item("prefs.tools.editor", {
                        let ids: Vec<String> =
                            apps.editors.iter().map(|(id, _)| id.clone()).collect();
                        let ws = cx.entity();
                        dropdown(
                            app_options(&apps.editors),
                            move |cx| {
                                let value = ws
                                    .read(cx)
                                    .settings
                                    .tools
                                    .editor
                                    .clone()
                                    .unwrap_or_default();
                                if ids.contains(&value) {
                                    value.into()
                                } else {
                                    SharedString::default()
                                }
                            },
                            {
                                let ws = cx.entity();
                                move |value: SharedString, cx| {
                                    ws.update(cx, |ws, cx| {
                                        ws.update_settings(cx, |s| {
                                            s.tools.editor =
                                                (!value.is_empty()).then(|| value.to_string());
                                        });
                                    });
                                }
                            },
                        )
                    }))
                    .item(described(
                        "prefs.tools.editor_custom",
                        f.text(
                            "prefs.tools.editor_custom",
                            |s| s.tools.editor.clone(),
                            |s, v| s.tools.editor = v,
                        ),
                    ))
                    .item(item("prefs.tools.terminal", {
                        let ids: Vec<String> =
                            apps.terminals.iter().map(|(id, _)| id.clone()).collect();
                        let ws = cx.entity();
                        dropdown(
                            app_options(&apps.terminals),
                            move |cx| {
                                let value = ws
                                    .read(cx)
                                    .settings
                                    .tools
                                    .terminal
                                    .clone()
                                    .unwrap_or_default();
                                if ids.contains(&value) {
                                    value.into()
                                } else {
                                    SharedString::default()
                                }
                            },
                            {
                                let ws = cx.entity();
                                move |value: SharedString, cx| {
                                    ws.update(cx, |ws, cx| {
                                        ws.update_settings(cx, |s| {
                                            s.tools.terminal =
                                                (!value.is_empty()).then(|| value.to_string());
                                        });
                                    });
                                }
                            },
                        )
                    }))
                    .item(described(
                        "prefs.tools.terminal_custom",
                        f.text(
                            "prefs.tools.terminal_custom",
                            |s| s.tools.terminal.clone(),
                            |s, v| s.tools.terminal = v,
                        ),
                    )),
            )
            .group(agents_group(&cx.entity(), self.settings.tools.agents.len()))
            .group(
                SettingGroup::new()
                    .title(t("prefs.terminal.title"))
                    .item(described(
                        "prefs.terminal.shell",
                        f.text(
                            "prefs.terminal.shell",
                            |s| s.terminal.shell.clone(),
                            |s, v| s.terminal.shell = v,
                        ),
                    ))
                    .item(item(
                        "prefs.terminal.font_size",
                        f.number(
                            (8.0, 32.0, 1.0),
                            |s| f64::from(s.terminal.font_size),
                            #[allow(clippy::cast_possible_truncation, reason = "acotado a 8–32")]
                            |s, v| s.terminal.font_size = v as f32,
                        ),
                    ))
                    .item(item(
                        "prefs.terminal.scrollback",
                        f.number(
                            (1000.0, 200_000.0, 1000.0),
                            |s| f64::from(s.terminal.scrollback),
                            |s, v| s.terminal.scrollback = to_u32(v),
                        ),
                    ))
                    .item(item(
                        "prefs.terminal.line_height",
                        f.number(
                            (1.0, 2.0, 0.05),
                            |s| (f64::from(s.terminal.line_height) * 100.0).round() / 100.0,
                            |s, v| s.terminal.line_height = to_f32(v),
                        ),
                    ))
                    .item(described(
                        "prefs.terminal.font_family",
                        f.text(
                            "prefs.terminal.font_family",
                            |s| s.terminal.font_family.clone(),
                            |s, v| s.terminal.font_family = v,
                        ),
                    ))
                    .item(item(
                        "prefs.terminal.cursor",
                        f.choice(
                            options(&[
                                ("block", "prefs.terminal.cursor_block"),
                                ("bar", "prefs.terminal.cursor_bar"),
                                ("underline", "prefs.terminal.cursor_underline"),
                            ]),
                            |s| variant_key(&s.terminal.cursor),
                            |s, v| {
                                if let Some(c) = variant_from::<TerminalCursor>(v) {
                                    s.terminal.cursor = c;
                                }
                            },
                        ),
                    ))
                    .item(described(
                        "prefs.terminal.announce_output",
                        f.switch(
                            |s| s.terminal.announce_output,
                            |s, v| s.terminal.announce_output = v,
                        ),
                    )),
            );

        let ai = SettingPage::new(t("prefs.ai.title"))
            .icon(Icon::new(IconName::Sparkles))
            .description(t("prefs.ai.description"))
            .group(
                SettingGroup::new()
                    .item(described(
                        "prefs.ai.enabled",
                        f.switch(
                            |s| s.ai.enabled && s.ai.acknowledged,
                            |s, v| {
                                s.ai.enabled = v;
                                // Activarlo aquí cuenta como aceptar el aviso,
                                // que se muestra en la descripción.
                                s.ai.acknowledged = s.ai.acknowledged || v;
                            },
                        ),
                    ))
                    .item(item(
                        "prefs.ai.provider",
                        f.choice(
                            options(&[
                                ("anthropic", "prefs.ai.anthropic"),
                                ("open_ai", "prefs.ai.openai"),
                                ("gemini", "prefs.ai.gemini"),
                                ("azure_open_ai", "prefs.ai.azure"),
                                ("open_ai_compatible", "prefs.ai.compatible"),
                            ]),
                            |s| variant_key(&s.ai.provider),
                            |s, v| {
                                if let Some(p) = variant_from::<AiProvider>(v) {
                                    s.ai.provider = p;
                                }
                            },
                        ),
                    ))
                    .item(described(
                        "prefs.ai.model",
                        f.text(
                            "prefs.ai.model",
                            |s| s.ai.model.clone(),
                            |s, v| s.ai.model = v,
                        ),
                    ))
                    .item(described(
                        "prefs.ai.base_url",
                        f.text(
                            "prefs.ai.base_url",
                            |s| s.ai.base_url.clone(),
                            |s, v| s.ai.base_url = v,
                        ),
                    ))
                    .item(item(
                        "prefs.ai.key",
                        f.button("prefs-ai-key", "prefs.ai.key_button", |ws, window, cx| {
                            ws.open_ai_key(None, window, cx);
                        }),
                    ))
                    .item(described(
                        "prefs.ai.instructions",
                        f.text(
                            "prefs.ai.instructions",
                            |s| s.ai.instructions.clone(),
                            |s, v| s.ai.instructions = v,
                        ),
                    )),
            )
            .group(
                SettingGroup::new()
                    .title(t("prefs.ai.models_title"))
                    .description(t("prefs.ai.models_hint"))
                    .item(item(
                        "prefs.ai.model_commit",
                        f.text(
                            "prefs.ai.model_commit",
                            |s| s.ai.models.commit_message.clone(),
                            |s, v| s.ai.models.commit_message = v,
                        ),
                    ))
                    .item(item(
                        "prefs.ai.model_explain",
                        f.text(
                            "prefs.ai.model_explain",
                            |s| s.ai.models.explain.clone(),
                            |s, v| s.ai.models.explain = v,
                        ),
                    ))
                    .item(item(
                        "prefs.ai.model_pull_request",
                        f.text(
                            "prefs.ai.model_pull_request",
                            |s| s.ai.models.pull_request.clone(),
                            |s, v| s.ai.models.pull_request = v,
                        ),
                    ))
                    .item(item(
                        "prefs.ai.model_compose",
                        f.text(
                            "prefs.ai.model_compose",
                            |s| s.ai.models.compose.clone(),
                            |s, v| s.ai.models.compose = v,
                        ),
                    ))
                    .item(item(
                        "prefs.ai.model_conflicts",
                        f.text(
                            "prefs.ai.model_conflicts",
                            |s| s.ai.models.conflicts.clone(),
                            |s, v| s.ai.models.conflicts = v,
                        ),
                    )),
            )
            .group(
                SettingGroup::new()
                    .title(t("prefs.ai.privacy_title"))
                    .item(described(
                        "prefs.ai.preview",
                        f.switch(|s| s.ai.preview, |s, v| s.ai.preview = v),
                    ))
                    .item(described(
                        "prefs.ai.redact",
                        f.switch(|s| s.ai.redact_secrets, |s, v| s.ai.redact_secrets = v),
                    ))
                    .item(described(
                        "prefs.ai.usage",
                        f.button(
                            "prefs-ai-usage",
                            "prefs.ai.usage_button",
                            |ws, window, cx| {
                                ws.show_ai_usage(window, cx);
                            },
                        ),
                    )),
            );

        let plugins = SettingPage::new(t("prefs.plugins.title"))
            .icon(Icon::new(IconName::Puzzle))
            .description(t("prefs.plugins.description"))
            .group(
                SettingGroup::new()
                    .item(described(
                        "prefs.plugins.enabled",
                        f.switch(|s| s.plugins.enabled, |s, v| s.plugins.enabled = v),
                    ))
                    .item(described(
                        "prefs.plugins.safe_mode",
                        f.switch(|s| s.plugins.safe_mode, |s, v| s.plugins.safe_mode = v),
                    ))
                    .item(described(
                        "prefs.plugins.developer_mode",
                        f.switch(
                            |s| s.plugins.developer_mode,
                            |s, v| s.plugins.developer_mode = v,
                        ),
                    ))
                    .item(item(
                        "prefs.plugins.manage",
                        f.button(
                            "prefs-plugins-manage",
                            "prefs.plugins.manage_button",
                            Workspace::open_plugin_manager,
                        ),
                    )),
            )
            .group(
                SettingGroup::new()
                    .title(t("prefs.plugins.registry_title"))
                    .item(described(
                        "prefs.plugins.registry",
                        f.text(
                            "prefs.plugins.registry",
                            |s| s.plugins.registry.clone(),
                            |s, v| s.plugins.registry = v,
                        ),
                    ))
                    .item(described(
                        "prefs.plugins.max_age",
                        f.number(
                            (1.0, 365.0, 1.0),
                            |s| f64::from(s.plugins.registry_max_age_days),
                            |s, v| s.plugins.registry_max_age_days = to_u32(v),
                        ),
                    )),
            )
            .group(
                SettingGroup::new()
                    .title(t("prefs.plugins.limits_title"))
                    .description(t("prefs.plugins.limits_hint"))
                    .item(item(
                        "prefs.plugins.time_limit",
                        f.number(
                            (100.0, 60_000.0, 100.0),
                            |s| f64::from(s.plugins.time_limit_ms),
                            |s, v| s.plugins.time_limit_ms = to_u32(v),
                        ),
                    ))
                    .item(item(
                        "prefs.plugins.memory_limit",
                        f.number(
                            (8.0, 1024.0, 8.0),
                            |s| f64::from(s.plugins.memory_limit_mb),
                            |s, v| s.plugins.memory_limit_mb = to_u32(v),
                        ),
                    )),
            );

        let privacy = SettingPage::new(t("prefs.privacy.title"))
            .icon(Icon::new(IconName::ShieldCheck))
            .group(
                SettingGroup::new()
                    .item(described(
                        "prefs.privacy.telemetry",
                        f.switch(
                            |s| s.privacy.telemetry.enabled,
                            |s, v| s.privacy.telemetry.decide(v, jiff::Timestamp::now()),
                        ),
                    ))
                    .item(described(
                        "prefs.privacy.queue",
                        f.button(
                            "telemetry-queue-show",
                            "prefs.privacy.queue_show",
                            Workspace::open_telemetry_queue,
                        ),
                    ))
                    .item(described(
                        "prefs.privacy.crash_reports",
                        f.switch(
                            |s| s.privacy.crash_reports.enabled,
                            |s, v| s.privacy.crash_reports.decide(v, jiff::Timestamp::now()),
                        ),
                    ))
                    .item(described(
                        "prefs.privacy.remote_avatars",
                        f.switch(
                            |s| s.privacy.remote_avatars,
                            |s, v| s.privacy.remote_avatars = v,
                        ),
                    ))
                    .item(item(
                        "prefs.privacy.activity_days",
                        f.number(
                            (1.0, 3650.0, 1.0),
                            |s| f64::from(s.privacy.activity_log_retention_days),
                            |s, v| s.privacy.activity_log_retention_days = to_u32(v),
                        ),
                    ))
                    .item(described(
                        "prefs.privacy.audit_export",
                        f.button(
                            "audit-export",
                            "prefs.privacy.audit_export_button",
                            Workspace::export_audit,
                        ),
                    ))
                    .item(item(
                        "prefs.privacy.audit_days",
                        f.number(
                            (1.0, 3650.0, 1.0),
                            |s| f64::from(s.privacy.audit_log_retention_days),
                            |s, v| s.privacy.audit_log_retention_days = to_u32(v),
                        ),
                    )),
            )
            .group(
                SettingGroup::new()
                    .title(t("prefs.updates.title"))
                    .item(described(
                        "prefs.updates.check",
                        f.switch(|s| s.updates.check, |s, v| s.updates.check = v),
                    ))
                    .item(described(
                        "prefs.updates.repo",
                        f.text(
                            "prefs.updates.repo",
                            |s| s.updates.repo.clone(),
                            |s, v| s.updates.repo = v,
                        ),
                    )),
            )
            .group(
                SettingGroup::new()
                    .title(t("prefs.logging.title"))
                    .item(item(
                        "prefs.logging.level",
                        f.choice(
                            options(&[
                                ("error", "prefs.logging.error"),
                                ("warn", "prefs.logging.warn"),
                                ("info", "prefs.logging.info"),
                                ("debug", "prefs.logging.debug"),
                                ("trace", "prefs.logging.trace"),
                            ]),
                            |s| s.logging.level.clone().into(),
                            |s, v| v.clone_into(&mut s.logging.level),
                        ),
                    ))
                    .item(described(
                        "prefs.logging.support",
                        f.button(
                            "support-package",
                            "prefs.logging.support_button",
                            Workspace::save_support_package,
                        ),
                    ))
                    .item(item(
                        "prefs.logging.retention",
                        f.number(
                            (1.0, 365.0, 1.0),
                            |s| f64::from(s.logging.retention_days),
                            |s, v| s.logging.retention_days = to_u32(v),
                        ),
                    )),
            );

        let theme = cx.theme();
        let close = cx.listener(|this, _, _, cx| this.toggle_preferences(cx));
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(div().text_base().child(t("prefs.title")))
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t("prefs.saved_hint")),
                    )
                    .child(
                        Button::new("prefs-close")
                            .ghost()
                            .icon(Icon::new(IconName::X))
                            .hint(t("prefs.close"))
                            .on_click(close),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(SettingsView::new("preferences").pages([
                        general, profile, appearance, graph, git, tools, ai, plugins, privacy,
                    ])),
            )
    }
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "valores pequeños de los campos numéricos"
)]
fn to_f32(value: f64) -> f32 {
    value as f32
}

/// Número de un campo a entero sin signo (los campos ya acotan el rango).
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "valores acotados por el campo"
)]
fn to_u32(value: f64) -> u32 {
    value.round().max(0.0) as u32
}

#[cfg(test)]
mod tests {
    use freekraken_settings::{
        AiProvider, AvatarStyle, Density, DiffLayout, PullStrategy, TerminalCursor, ThemeChoice,
    };

    use gpui::component::setting::{SettingGroup, SettingItem, SettingPage, Settings};
    use gpui::{
        AppContext as _, Context, IntoElement, Modifiers, ParentElement as _, Render, Styled as _,
        TestAppContext, Window, div,
    };

    use super::{text_field, variant_from, variant_key};

    /// Pantalla con un campo que guarda una lista separada por comas.
    struct ListPage {
        saved: gpui::Entity<Vec<String>>,
    }

    impl Render for ListPage {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let (read, write) = (self.saved.clone(), self.saved.clone());
            let field = text_field(
                "Lista",
                move |cx| read.read(cx).join(", ").into(),
                move |value, cx| {
                    write.update(cx, |list, cx| {
                        *list = value
                            .split(',')
                            .map(|v| v.trim().to_owned())
                            .filter(|v| !v.is_empty())
                            .collect();
                        cx.notify();
                    });
                },
            );
            div().size_full().child(
                Settings::new("test").page(
                    SettingPage::new("Página")
                        .group(SettingGroup::new().item(SettingItem::new("Lista", field))),
                ),
            )
        }
    }

    /// Lo guardado va normalizado, pero lo que se escribe no se toca:
    /// si no, no se podría escribir un espacio ni una coma.
    #[gpui::test]
    fn text_fields_keep_spaces_and_commas_while_typing(cx: &mut TestAppContext) {
        cx.update(freekraken_ui::init);
        let saved = cx.new(|_| Vec::<String>::new());
        let for_view = saved.clone();
        let (_, cx) = cx.add_window_view(move |_, cx| {
            cx.observe(&for_view, |_, _, cx| cx.notify()).detach();
            ListPage { saved: for_view }
        });
        cx.run_until_parked();
        let field = cx.debug_bounds("pref-text").unwrap();
        cx.simulate_click(field.center(), Modifiers::default());
        // Tecla a tecla, dibujando entre una y otra.
        for key in "una rama, dos,".chars() {
            cx.simulate_input(&key.to_string());
            cx.run_until_parked();
        }
        saved.read_with(cx, |list, _| assert_eq!(*list, ["una rama", "dos"]));
        // Un cambio desde fuera sí se ve en el campo.
        saved.update(cx, |list, cx| {
            *list = vec!["otra".into()];
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_input("s");
        cx.run_until_parked();
        saved.read_with(cx, |list, _| assert_eq!(*list, ["otras"]));
    }

    /// Las claves de las listas desplegables son las que serde escribe en
    /// `settings.toml`.
    #[test]
    fn dropdown_keys_match_the_settings_file() {
        let keys = [
            variant_key(&PullStrategy::FastForwardOrMerge),
            variant_key(&PullStrategy::FastForwardOnly),
            variant_key(&PullStrategy::Rebase),
            variant_key(&AiProvider::Anthropic),
            variant_key(&AiProvider::OpenAiCompatible),
            variant_key(&AiProvider::OpenAi),
            variant_key(&AiProvider::Gemini),
            variant_key(&AiProvider::AzureOpenAi),
            variant_key(&TerminalCursor::Block),
            variant_key(&TerminalCursor::Bar),
            variant_key(&TerminalCursor::Underline),
            variant_key(&Density::Compact),
            variant_key(&Density::Comfortable),
            variant_key(&AvatarStyle::Initials),
            variant_key(&DiffLayout::Split),
            variant_key(&ThemeChoice::Dark),
        ];
        assert_eq!(
            keys.map(|k| k.to_string()),
            [
                "fast_forward_or_merge",
                "fast_forward_only",
                "rebase",
                "anthropic",
                "open_ai_compatible",
                "open_ai",
                "gemini",
                "azure_open_ai",
                "block",
                "bar",
                "underline",
                "compact",
                "comfortable",
                "initials",
                "split",
                "dark",
            ]
            .map(str::to_owned)
        );
        assert_eq!(
            variant_from::<PullStrategy>("rebase"),
            Some(PullStrategy::Rebase)
        );
        assert_eq!(variant_from::<PullStrategy>("otra"), None);
    }
}

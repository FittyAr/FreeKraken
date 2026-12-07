//! Página de inicio y gestor de repos (REPO-02, TAB-02).
//!
//! Se muestra sin pestañas abiertas o al pulsar «+». Lista los repos
//! conocidos agrupados en favoritos, grupos del usuario y recientes, con
//! búsqueda difusa, alias y acciones por fila.

#![allow(clippy::too_many_lines, reason = "funciones de render declarativas")]

use std::path::PathBuf;
use std::sync::Arc;

use freekraken_db::Database;
use freekraken_db::repositories::{self, Repository};
use freekraken_fuzzy::Fuzzy;
use freekraken_i18n::{t, t_with};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, px,
};

use crate::Workspace;
use crate::actions::OpenRepository;
use crate::bulk::BulkAction;

const PAGE_WIDTH: f32 = 720.0;

/// Qué se está editando en línea.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditKind {
    Alias,
    Group,
}

/// Estado de la página de inicio.
pub(crate) struct HomeState {
    pub open: bool,
    pub repos: Vec<Repository>,
    pub groups: Vec<String>,
    pub filter: Entity<InputState>,
    pub editing: Option<(i32, EditKind)>,
    pub edit_input: Entity<InputState>,
    _subscriptions: [Subscription; 2],
}

impl HomeState {
    pub fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(t("home.search")));
        let edit_input = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = [
            cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe_in(
                &edit_input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.commit_edit(window, cx),
                    InputEvent::Blur => {
                        this.home.editing = None;
                        cx.notify();
                    }
                    InputEvent::Change | InputEvent::Focus => {}
                },
            ),
        ];
        Self {
            open: false,
            repos: Vec::new(),
            groups: Vec::new(),
            filter,
            editing: None,
            edit_input,
            _subscriptions: subscriptions,
        }
    }
}

/// Sección de la lista.
struct Section {
    title: SharedString,
    rows: Vec<usize>,
    /// Grupo (espacio de trabajo) al que pertenece, con sus acciones en lote.
    group: Option<String>,
}

/// Si `path` sigue siendo un repo: tiene `.git` (carpeta o archivo de un
/// worktree) o es un repo bare.
pub(crate) fn looks_like_repo(path: &std::path::Path) -> bool {
    path.join(".git").exists() || (path.join("HEAD").is_file() && path.join("objects").is_dir())
}

impl Workspace {
    /// Muestra la página de inicio (la pestaña «+»).
    pub fn show_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.home.open = true;
        self.reload_repos(cx);
        let focus = self.home.filter.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub fn is_home_open(&self) -> bool {
        self.home.open || self.active.is_none()
    }

    /// Repos conocidos (para tests y la paleta).
    pub fn known_repos(&self) -> &[Repository] {
        &self.home.repos
    }

    /// Vuelve a leer la lista de repos de la base.
    pub fn reload_known_repos(&mut self, cx: &mut Context<Self>) {
        self.reload_repos(cx);
    }

    pub(crate) fn reload_repos(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db.clone();
        let task = cx.background_executor().spawn(async move {
            let mut repos = repositories::all(&db)?;
            // Una carpeta que ya no es un repo (borrada, o sin `.git`) se
            // marca como no disponible.
            for repo in &mut repos {
                let missing = !looks_like_repo(std::path::Path::new(&repo.path));
                if missing != repo.missing {
                    repositories::set_missing(&db, repo.id, missing)?;
                    repo.missing = missing;
                }
            }
            Ok::<_, freekraken_db::DbError>((repos, repositories::groups(&db)?))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((repos, groups)) => {
                        // El alias se ve también en las pestañas.
                        for tab in &mut this.tabs {
                            if let Some(repo) = repos.iter().find(|r| Some(r.id) == tab.db_id) {
                                tab.alias.clone_from(&repo.alias);
                            }
                        }
                        this.home.repos = repos;
                        this.home.groups = groups;
                    }
                    Err(err) => tracing::warn!(%err, "no se pudo leer la lista de repos"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Ejecuta un cambio en la base fuera del hilo de la UI y recarga la lista.
    pub(crate) fn update_repo(
        &mut self,
        change: impl FnOnce(&Database) -> freekraken_db::Result<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let db = self.services.db.clone();
        let task = cx.background_executor().spawn(async move { change(&db) });
        cx.spawn(async move |this, cx| {
            if let Err(err) = task.await {
                tracing::warn!(%err, "no se pudo actualizar el repo");
            }
            let _ = this.update(cx, |this, cx| {
                this.reload_repos(cx);
            });
        })
        .detach();
    }

    fn start_edit(&mut self, id: i32, kind: EditKind, window: &mut Window, cx: &mut Context<Self>) {
        let current = self
            .home
            .repos
            .iter()
            .find(|r| r.id == id)
            .and_then(|r| match kind {
                EditKind::Alias => r.alias.clone(),
                // Un grupo nuevo se escribe desde cero.
                EditKind::Group => None,
            })
            .unwrap_or_default();
        let placeholder = match kind {
            EditKind::Alias => t("home.alias_placeholder"),
            EditKind::Group => t("home.group_placeholder"),
        };
        self.home.editing = Some((id, kind));
        self.home.edit_input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx);
            input.set_value(current, window, cx);
        });
        let focus = self.home.edit_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, kind)) = self.home.editing.take() else {
            return;
        };
        let value = self.home.edit_input.read(cx).value().trim().to_owned();
        let value = (!value.is_empty()).then_some(value);
        self.update_repo(
            move |db| match kind {
                EditKind::Alias => repositories::set_alias(db, id, value.as_deref()),
                EditKind::Group => match value {
                    Some(group) => repositories::add_to_group(db, id, &group),
                    None => Ok(()),
                },
            },
            cx,
        );
        let focus = self.home.filter.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Secciones visibles según el filtro.
    fn home_sections(&self, cx: &gpui::App) -> Vec<Section> {
        let repos = &self.home.repos;
        let query = self.home.filter.read(cx).value();
        if !query.trim().is_empty() {
            let keys: Vec<String> = repos
                .iter()
                .map(|r| format!("{} {}", r.display_name(), r.path))
                .collect();
            let rows = Fuzzy::for_paths()
                .rank(&query, keys.iter().map(String::as_str))
                .into_iter()
                .map(|m| m.index)
                .collect();
            return vec![Section {
                title: t("home.results").into(),
                rows,
                group: None,
            }];
        }
        let mut sections = Vec::new();
        let favorites: Vec<usize> = (0..repos.len()).filter(|&i| repos[i].favorite).collect();
        if !favorites.is_empty() {
            sections.push(Section {
                title: t("home.favorites").into(),
                rows: favorites,
                group: None,
            });
        }
        for group in &self.home.groups {
            let rows: Vec<usize> = (0..repos.len())
                .filter(|&i| !repos[i].favorite && repos[i].in_group(group))
                .collect();
            // Un grupo con todos sus repos en favoritos sigue mostrando su
            // cabecera para las acciones en lote.
            let any = repos.iter().any(|r| r.in_group(group));
            if any {
                sections.push(Section {
                    title: group.clone().into(),
                    rows,
                    group: Some(group.clone()),
                });
            }
        }
        let rest: Vec<usize> = (0..repos.len())
            .filter(|&i| !repos[i].favorite && repos[i].groups.is_empty())
            .collect();
        if !rest.is_empty() {
            sections.push(Section {
                title: t("home.recent").into(),
                rows: rest,
                group: None,
            });
        }
        sections
    }

    pub(crate) fn render_home(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let sections = self.home_sections(cx);
        let empty = self.home.repos.is_empty();
        v_flex()
            .id("home")
            .size_full()
            .items_center()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w(px(PAGE_WIDTH))
                    .max_w_full()
                    .px_4()
                    .py_8()
                    .gap_4()
                    .child(
                        h_flex()
                            .gap_3()
                            .flex_wrap()
                            .child(
                                Icon::new(IconName::FolderGit2)
                                    .size(px(32.))
                                    .text_color(theme.primary),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w(px(240.))
                                    .child(div().text_xl().child(t(if self.tabs.is_empty() {
                                        "empty.title"
                                    } else {
                                        "empty.title_more"
                                    })))
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(theme.muted_foreground)
                                            .child(t("empty.subtitle")),
                                    ),
                            )
                            .child(
                                Button::new("home-open")
                                    .primary()
                                    .icon(Icon::new(IconName::FolderOpen))
                                    .label(t("empty.open"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.on_open_repository(&OpenRepository, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("home-clone")
                                    .outline()
                                    .icon(Icon::new(IconName::Download))
                                    .label(t("empty.clone"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_clone_dialog(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("home-create")
                                    .outline()
                                    .icon(Icon::new(IconName::FolderPlus))
                                    .label(t("empty.create"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.init_repository(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("home-tutorial")
                                    .ghost()
                                    .icon(Icon::new(IconName::GraduationCap))
                                    .label(t("empty.tutorial"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_tutorial(window, cx);
                                    })),
                            ),
                    )
                    .when(!empty, |this| {
                        this.child(
                            Input::new(&self.home.filter)
                                .prefix(Icon::new(IconName::Search).xsmall()),
                        )
                    })
                    .when(empty, |this| {
                        this.child(
                            div()
                                .py_6()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(t("empty.no_recent")),
                        )
                    })
                    .children(sections.into_iter().enumerate().map(|(s, section)| {
                        v_flex()
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .min_h_6()
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(section.title.to_uppercase()),
                                    )
                                    .children(
                                        section
                                            .group
                                            .as_deref()
                                            .map(|group| self.render_bulk_actions(s, group, cx)),
                                    ),
                            )
                            .children(
                                section
                                    .rows
                                    .iter()
                                    .map(|&ix| self.render_repo_row(s, ix, cx)),
                            )
                    })),
            )
    }

    /// Acciones en lote de un grupo: abrir todos, fetch y pull.
    fn render_bulk_actions(
        &self,
        section: usize,
        group: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some((_, done, total)) = self.bulk_progress(group) {
            return div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(t_with(
                    "bulk.progress",
                    &[("done", &done.to_string()), ("total", &total.to_string())],
                ))
                .into_any_element();
        }
        let busy = self.bulk.is_some();
        let button =
            |id: &'static str, icon: IconName, label: &str, tip: &str, action: BulkAction| {
                let group = group.to_owned();
                Button::new((id, section))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(icon))
                    .label(t(label))
                    .tooltip(t_with(tip, &[("group", &group)]))
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run_bulk(&group, action, window, cx);
                    }))
            };
        h_flex()
            .gap_1()
            .child(button(
                "bulk-open",
                IconName::FolderOpen,
                "bulk.open",
                "bulk.open_tip",
                BulkAction::Open,
            ))
            .child(button(
                "bulk-fetch",
                IconName::RefreshCw,
                "bulk.fetch",
                "bulk.fetch_tip",
                BulkAction::Fetch,
            ))
            .child(button(
                "bulk-pull",
                IconName::ArrowDownToLine,
                "bulk.pull",
                "bulk.pull_tip",
                BulkAction::Pull,
            ))
            .child({
                let view = cx.entity();
                let group = group.to_owned();
                Button::new(("bulk-more", section))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Settings))
                    .hint(t("bulk.more"))
                    .disabled(busy)
                    .dropdown_menu(move |menu, _, _| {
                        type GroupAction =
                            fn(&mut Workspace, String, &mut Window, &mut Context<Workspace>);
                        let entries: [(&str, GroupAction); 5] = [
                            ("bulk.clone_many", Workspace::prompt_bulk_clone),
                            ("bulk.locate", Workspace::locate_group),
                            ("bulk.rename_group", Workspace::prompt_rename_group),
                            ("bulk.remove_repos", Workspace::confirm_remove_group_repos),
                            ("bulk.delete_group", Workspace::confirm_delete_group),
                        ];
                        entries.into_iter().fold(menu, |menu, (key, action)| {
                            let (view, group) = (view.clone(), group.clone());
                            menu.item(PopupMenuItem::new(t(key)).on_click(move |_, window, cx| {
                                let group = group.clone();
                                view.update(cx, |this, cx| action(this, group, window, cx));
                            }))
                        })
                    })
            })
            .into_any_element()
    }

    fn render_repo_row(&self, section: usize, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let repo = &self.home.repos[ix];
        let id = repo.id;
        let favorite = repo.favorite;
        let path = PathBuf::from(&repo.path);
        let group_name = format!("repo-row-{section}-{ix}");
        let editing = self.home.editing.filter(|(edit_id, _)| *edit_id == id);
        let groups: Arc<[String]> = self.home.groups.iter().cloned().collect();
        let current_groups = repo.groups.clone();
        let row_id = SharedString::from(group_name.clone());

        let name: AnyElement = match editing {
            Some(_) => div()
                .w(px(220.))
                .child(Input::new(&self.home.edit_input).xsmall())
                .into_any_element(),
            None => div()
                .flex_shrink_0()
                .max_w(px(260.))
                .truncate()
                .child(repo.display_name().to_owned())
                .into_any_element(),
        };

        h_flex()
            .id(row_id)
            .group(group_name.clone())
            .h(px(32.))
            .gap_2()
            .px_2()
            .rounded(theme.radius)
            .text_sm()
            .cursor_pointer()
            .hover(|s| s.bg(theme.list_hover))
            .when(repo.missing, |this| this.opacity(0.5))
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.home.editing.is_none() {
                    this.open_paths(vec![path.clone()], window, cx);
                }
            }))
            .child(
                Button::new(("home-fav", ix))
                    .ghost()
                    .xsmall()
                    .icon(
                        Icon::new(if favorite {
                            IconName::StarFill
                        } else {
                            IconName::Star
                        })
                        .when(favorite, |icon| icon.text_color(theme.warning)),
                    )
                    .hint(if favorite {
                        t("home.unfavorite")
                    } else {
                        t("home.favorite")
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.update_repo(
                            move |db| repositories::set_favorite(db, id, !favorite),
                            cx,
                        );
                    })),
            )
            .child(name)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(repo.path.clone()),
            )
            .when(repo.missing, |this| {
                // Solo se mira el disco para los marcados, que son pocos.
                let key = if std::path::Path::new(&repo.path).is_dir() {
                    "home.not_a_repo"
                } else {
                    "home.missing"
                };
                this.child(div().text_xs().text_color(theme.danger).child(t(key)))
            })
            .child(
                h_flex()
                    .gap_0p5()
                    .invisible()
                    .group_hover(group_name, gpui::Styled::visible)
                    .child(
                        Button::new(("home-alias", ix))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Pencil))
                            .hint(t("home.rename"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.start_edit(id, EditKind::Alias, window, cx);
                            })),
                    )
                    .child({
                        let view = cx.entity();
                        Button::new(("home-group", ix))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Folders))
                            .hint(t("home.group"))
                            .dropdown_menu(move |menu, _, _| {
                                let mut menu = menu;
                                for group in groups.iter() {
                                    let view = view.clone();
                                    let name = group.clone();
                                    // Un repo puede estar en varios grupos:
                                    // cada uno se marca o desmarca.
                                    let member = current_groups.contains(group);
                                    menu = menu.item(
                                        PopupMenuItem::new(group.clone()).checked(member).on_click(
                                            move |_, _, cx| {
                                                let name = name.clone();
                                                view.update(cx, |this, cx| {
                                                    this.update_repo(
                                                        move |db| {
                                                            if member {
                                                                repositories::remove_from_group(
                                                                    db, id, &name,
                                                                )
                                                            } else {
                                                                repositories::add_to_group(
                                                                    db, id, &name,
                                                                )
                                                            }
                                                        },
                                                        cx,
                                                    );
                                                });
                                            },
                                        ),
                                    );
                                }
                                if !groups.is_empty() {
                                    menu = menu.separator();
                                }
                                let new_view = view.clone();
                                let none_view = view.clone();
                                menu.item(PopupMenuItem::new(t("home.new_group")).on_click(
                                    move |_, window, cx| {
                                        new_view.update(cx, |this, cx| {
                                            this.start_edit(id, EditKind::Group, window, cx);
                                        });
                                    },
                                ))
                                .item(
                                    PopupMenuItem::new(t("home.no_group"))
                                        .disabled(current_groups.is_empty())
                                        .on_click(move |_, _, cx| {
                                            none_view.update(cx, |this, cx| {
                                                this.update_repo(
                                                    move |db| repositories::clear_groups(db, id),
                                                    cx,
                                                );
                                            });
                                        }),
                                )
                            })
                    })
                    .child(
                        Button::new(("home-remove", ix))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Trash))
                            .hint(t("home.remove"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.update_repo(move |db| repositories::remove(db, id), cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}

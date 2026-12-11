//! Issues de Jira o Trello en el panel izquierdo (ISS-01). Cada repo puede
//! tener un gestor externo, configurado con su URL, la consulta (JQL o
//! tablero) y un token que va al llavero. Funciona también en repos sin
//! cuenta de hosting. Desde la sección se crean issues de Jira (en el
//! proyecto que se indique) o tarjetas de Trello (en la primera lista del
//! tablero).

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use freekraken_hosting::{
    HostError, Issue, NewIssue, TrackerConfig, TrackerKind, create_tracker_issue,
    jira_project_hint, tracker_issues,
};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::Repository;
use freekraken_telemetry::ACTIVITY_TARGET;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants};
use gpui::component::input::{Input, InputState, Textarea, TextareaState};
use gpui::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui::component::text::TextView;
use gpui::component::{
    ActiveTheme as _, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EntityId, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, px,
};

use crate::Workspace;
use crate::hosting::{Remote, item_row, preview_meta, preview_tooltip};

/// Ajuste del repo con la configuración del gestor (JSON, sin el token).
const SETTING: &str = "issue_tracker";

/// Gestor externo de un repo abierto.
pub(crate) struct TrackerState {
    pub config: TrackerConfig,
    pub issues: Remote<Vec<Issue>>,
    pub loaded_at: Option<Instant>,
}

/// Gestores por repo abierto; `None` si el repo no tiene.
#[derive(Default)]
pub(crate) struct Trackers {
    pub repos: HashMap<EntityId, Option<TrackerState>>,
}

/// Rama sugerida para una issue de un gestor externo: con la clave de Jira
/// (`APP-7-titulo`) para que Jira la reconozca, o el número de la tarjeta.
fn tracker_branch(issue: &Issue) -> String {
    let base = crate::pulls::issue_branch(issue.number, &issue.title);
    match &issue.key {
        Some(key) => match base.split_once('-') {
            Some((_, slug)) if !slug.is_empty() && !base.starts_with("issue-") => {
                format!("{key}-{slug}")
            }
            _ => key.clone(),
        },
        None => base,
    }
}

/// Alguna de las configuraciones guardadas usa el token de `key`.
fn uses_token(configs: &[String], key: &str) -> bool {
    configs
        .iter()
        .filter_map(|text| serde_json::from_str::<TrackerConfig>(text).ok())
        .any(|config| config.secret_key() == key)
}

impl Workspace {
    fn db_id_of(&self, repo: &Entity<Repository>) -> Option<i32> {
        self.tabs
            .iter()
            .find(|t| t.repo == *repo)
            .and_then(|t| t.db_id)
    }

    /// Lee la configuración del gestor de `repo` (una vez) y pide sus
    /// issues si son viejas o con `force`.
    pub(crate) fn sync_tracker(
        &mut self,
        repo: &Entity<Repository>,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let id = repo.entity_id();
        if !self.trackers.repos.contains_key(&id) {
            let config = self.db_id_of(repo).and_then(|db_id| {
                freekraken_db::repo_settings::get(&self.services.db, db_id, SETTING)
                    .ok()
                    .flatten()
                    .and_then(|text| serde_json::from_str::<TrackerConfig>(&text).ok())
            });
            self.trackers.repos.insert(
                id,
                config.map(|config| TrackerState {
                    config,
                    issues: Remote::Idle,
                    loaded_at: None,
                }),
            );
        }
        let refresh = Duration::from_secs(u64::from(self.settings.hosting.refresh_minutes) * 60);
        let Some(Some(state)) = self.trackers.repos.get_mut(&id) else {
            return;
        };
        let outdated = state
            .loaded_at
            .is_none_or(|at| !refresh.is_zero() && at.elapsed() >= refresh);
        if matches!(state.issues, Remote::Loading) || !(force || outdated) {
            return;
        }
        if state.issues.ready().is_none() {
            state.issues = Remote::Loading;
        }
        state.loaded_at = Some(Instant::now());
        let config = state.config.clone();
        let store = self.services.tokens.clone();
        let task = cx.background_spawn(async move {
            let token = store.get_key(&config.secret_key())?;
            tracker_issues(&config, &token)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(Some(state)) = this.trackers.repos.get_mut(&id) {
                    state.issues = match result {
                        Ok(issues) => Remote::Ready(issues),
                        Err(HostError::MissingToken) => Remote::Failed(t("trackers.no_token")),
                        Err(err) => Remote::Failed(err.to_string()),
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Guarda (o, con `None`, quita) el gestor del repo activo y su token.
    fn save_tracker(
        &mut self,
        config: Option<&(TrackerConfig, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let (repo, db_id) = (tab.repo.clone(), tab.db_id);
        let Some(db_id) = db_id else { return };
        let previous = self
            .trackers
            .repos
            .get(&repo.entity_id())
            .and_then(|s| s.as_ref().map(|s| s.config.clone()));
        let result = if let Some((config, token)) = config {
            let text = serde_json::to_string(config).unwrap_or_default();
            let token_saved = if token.is_empty() {
                Ok(())
            } else {
                self.services
                    .tokens
                    .set_key(&config.secret_key(), token)
                    .map_err(|err| err.to_string())
            };
            token_saved.and_then(|()| {
                freekraken_db::repo_settings::set(&self.services.db, db_id, SETTING, Some(&text))
                    .map_err(|err| err.to_string())
            })
        } else {
            freekraken_db::repo_settings::set(&self.services.db, db_id, SETTING, None)
                .map_err(|err| err.to_string())
        };
        if let Err(err) = result {
            crate::view::notify_error(window, err, cx);
            return;
        }
        if let Some(previous) = &previous {
            self.forget_tracker_token(&previous.secret_key());
        }
        if let Some((config, _)) = config {
            tracing::info!(
                target: ACTIVITY_TARGET,
                "{}",
                t_with("trackers.saved", &[("tracker", config.kind.name())])
            );
        }
        self.trackers.repos.remove(&repo.entity_id());
        self.sync_tracker(&repo, true, cx);
        cx.notify();
    }

    /// Borra del llavero el token de un gestor si ya no lo usa ningún repo:
    /// varios pueden compartir el mismo.
    fn forget_tracker_token(&self, key: &str) {
        let configs =
            freekraken_db::repo_settings::all(&self.services.db, SETTING).unwrap_or_default();
        if !uses_token(&configs, key) {
            let _ = self.services.tokens.delete_key(key);
        }
    }

    /// Diálogo para conectar (o cambiar) el gestor externo del repo activo.
    pub(crate) fn open_tracker_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let Some(tab) = self.active_tab() else { return };
        let current = self
            .trackers
            .repos
            .get(&tab.repo.entity_id())
            .and_then(|s| s.as_ref().map(|s| s.config.clone()));
        let has_current = current.is_some();
        let form = cx.new(|cx| TrackerForm::new(current.as_ref(), window, cx));
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let save = {
                let (this, form) = (this.clone(), form.clone());
                Button::new("tracker-save")
                    .primary()
                    .label(t("issues.save"))
                    .on_click(move |_, window, cx| {
                        let Some(values) = form.read(cx).values(cx) else {
                            return;
                        };
                        let _ = this.update(cx, |this, cx| {
                            this.save_tracker(Some(&values), window, cx);
                        });
                        window.close_dialog(cx);
                    })
            };
            let remove = has_current.then(|| {
                let this = this.clone();
                Button::new("tracker-remove")
                    .danger()
                    .label(t("trackers.remove"))
                    .on_click(move |_, window, cx| {
                        let _ = this.update(cx, |this, cx| this.save_tracker(None, window, cx));
                        window.close_dialog(cx);
                    })
            });
            dialog
                .title(t("trackers.title"))
                .w(px(560.))
                .child(form.clone())
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .children(remove)
                        .child(div().flex_1())
                        .child(
                            Button::new("tracker-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(save),
                )
        });
    }

    /// Formulario para crear una issue (Jira) o una tarjeta (Trello) en el
    /// gestor del repo activo.
    pub(crate) fn open_tracker_issue_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.clone();
        let Some(Some(state)) = self.trackers.repos.get(&repo.entity_id()) else {
            return;
        };
        let config = state.config.clone();
        let project = match config.kind {
            TrackerKind::Jira => jira_project_hint(
                &config.query,
                state.issues.ready().map_or(&[][..], Vec::as_slice),
            )
            .unwrap_or_default(),
            TrackerKind::Trello => String::new(),
        };
        let form = cx.new(|cx| TrackerIssueForm::new(config.kind, project, window, cx));
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let submit = {
                let (this, form, repo, config) =
                    (this.clone(), form.clone(), repo.clone(), config.clone());
                Button::new("tracker-issue-submit")
                    .primary()
                    .label(t("issues.create"))
                    .on_click(move |_, window, cx| {
                        let (project, new) = form.read(cx).values(cx);
                        if new.title.is_empty()
                            || (config.kind == TrackerKind::Jira && project.is_empty())
                        {
                            return;
                        }
                        let _ = this.update(cx, |this, cx| {
                            this.submit_tracker_issue(
                                &repo,
                                config.clone(),
                                project,
                                new,
                                window,
                                cx,
                            );
                        });
                        window.close_dialog(cx);
                    })
            };
            let title = match config.kind {
                TrackerKind::Jira => t("trackers.new_jira"),
                TrackerKind::Trello => t("trackers.new_trello"),
            };
            dialog.title(title).w(px(600.)).child(form.clone()).footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("tracker-issue-cancel")
                            .label(t("wip.cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(submit),
            )
        });
    }

    /// Crea la issue o tarjeta en segundo plano y recarga la sección.
    fn submit_tracker_issue(
        &mut self,
        repo: &Entity<Repository>,
        config: TrackerConfig,
        project: String,
        new: NewIssue,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.services.tokens.clone();
        let task = cx.background_spawn(async move {
            let token = store.get_key(&config.secret_key())?;
            create_tracker_issue(&config, &token, &project, &new)
        });
        let repo = repo.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(issue) => {
                    tracing::info!(
                        target: ACTIVITY_TARGET,
                        "{}",
                        t_with("trackers.created", &[("issue", &issue.reference())])
                    );
                    this.sync_tracker(&repo, true, cx);
                }
                Err(HostError::MissingToken) => {
                    crate::view::notify_error(window, t("trackers.no_token"), cx);
                }
                Err(err) => crate::view::notify_error(window, err.to_string(), cx),
            });
        })
        .detach();
    }

    /// Sección con las issues del gestor externo del repo activo.
    pub(crate) fn tracker_section(
        &self,
        filter: &str,
        rows: &mut crate::left_sections::PanelRows,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let Some(Some(state)) = self.trackers.repos.get(&tab.repo.entity_id()) else {
            return;
        };
        let needle = filter.trim().to_lowercase();
        let issues: Vec<&Issue> = state.issues.ready().map_or_default(|list| {
            list.iter()
                .filter(|i| {
                    needle.is_empty()
                        || i.title.to_lowercase().contains(&needle)
                        || i.reference().to_lowercase().contains(&needle)
                })
                .collect()
        });
        if !needle.is_empty() && issues.is_empty() {
            return;
        }
        let label = match state.config.kind {
            TrackerKind::Jira => "left.jira",
            TrackerKind::Trello => "left.trello",
        };
        let (expanded, header) = self.section_header("tracker", label, issues.len(), cx);
        rows.header("tracker", header);
        if !expanded {
            return;
        }
        match &state.issues {
            Remote::Idle | Remote::Loading => rows.push(hint(t("right.loading"), cx)),
            Remote::Failed(err) => rows.push(
                div()
                    .id("tracker-error")
                    .pl(px(22.))
                    .pr_2()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .whitespace_normal()
                    .cursor_pointer()
                    .child(err.clone())
                    .on_click(cx.listener(|this, _, window, cx| this.open_tracker_form(window, cx)))
                    .into_any_element(),
            ),
            Remote::Ready(_) => {
                for (ix, issue) in issues.into_iter().enumerate() {
                    rows.push(Self::tracker_row(ix, issue, cx));
                }
            }
        }
    }

    fn branch_from_tracker(&mut self, issue: &Issue, window: &mut Window, cx: &mut Context<Self>) {
        let (issue, name) = (issue.clone(), tracker_branch(issue));
        self.with_valid_branch_name(
            name,
            Rc::new(move |this, name, _, cx| this.branch_for_issue(&issue, name, cx)),
            window,
            cx,
        );
    }

    /// Detalle de una issue o tarjeta del gestor externo: lo que trae la
    /// lista, sin salir de la app.
    #[allow(clippy::unused_self, reason = "parte de la vista")]
    fn open_tracker_issue(&mut self, issue: &Issue, window: &mut Window, cx: &mut Context<Self>) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let this = cx.entity().downgrade();
        let issue = issue.clone();
        window.open_dialog(cx, move |dialog, _, cx| {
            let (this, for_branch, url) = (this.clone(), issue.clone(), issue.web_url.clone());
            let mut facts = vec![issue.reference()];
            facts.extend(Some(issue.author.clone()).filter(|a| !a.is_empty()));
            if !issue.assignees.is_empty() {
                facts.push(t_with(
                    "issues.assigned",
                    &[("names", &issue.assignees.join(", "))],
                ));
            }
            facts.extend(issue.labels.iter().cloned());
            dialog
                .title(issue.title.clone())
                .w(px(640.))
                .child(
                    v_flex()
                        .gap_3()
                        .text_sm()
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(facts.join(" · ")),
                        )
                        .child(
                            div()
                                .id("tracker-issue-body")
                                .max_h(px(420.))
                                .overflow_y_scroll()
                                .child(TextView::markdown(
                                    "tracker-issue",
                                    if issue.body.trim().is_empty() {
                                        t("issues.no_body")
                                    } else {
                                        issue.body.clone()
                                    },
                                )),
                        ),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("tracker-issue-web")
                                .label(t("hosting.open_web"))
                                .on_click(move |_, _, cx| cx.open_url(&url)),
                        )
                        .child(
                            Button::new("tracker-issue-branch")
                                .primary()
                                .label(t("issues.create_branch"))
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = this.update(cx, |this, cx| {
                                        this.branch_from_tracker(&for_branch, window, cx);
                                    });
                                }),
                        ),
                )
        });
    }

    fn tracker_row(ix: usize, issue: &Issue, cx: &mut Context<Self>) -> AnyElement {
        let url = issue.web_url.clone();
        let view = cx.entity();
        let menu_issue = issue.clone();
        item_row(
            SharedString::from(format!("tracker-{ix}")),
            IconName::CircleDot,
            issue.reference(),
            &issue.title,
            issue.assignees.first().cloned(),
            None,
            cx,
        )
        .tooltip(preview_tooltip(
            issue.title.clone(),
            preview_meta(&issue.author, &issue.labels),
            &issue.body,
        ))
        .on_click({
            let issue = issue.clone();
            cx.listener(move |this, _, window, cx| this.open_tracker_issue(&issue, window, cx))
        })
        .context_menu(move |menu, _, _| {
            let (view, issue, url) = (view.clone(), menu_issue.clone(), url.clone());
            menu.item(PopupMenuItem::new(t("issues.create_branch")).on_click(
                move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        this.branch_from_tracker(&issue, window, cx);
                    });
                },
            ))
            .item(
                PopupMenuItem::new(t("hosting.open_web"))
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            )
        })
        .into_any_element()
    }
}

fn hint(text: String, cx: &Context<Workspace>) -> AnyElement {
    div()
        .pl(px(22.))
        .pr_2()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
        .into_any_element()
}

/// Formulario de una issue o tarjeta nueva del gestor externo.
pub(crate) struct TrackerIssueForm {
    kind: TrackerKind,
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    /// Jira: la clave del proyecto.
    project: Entity<InputState>,
    /// Jira: etiquetas separadas por comas.
    labels: Entity<InputState>,
}

impl TrackerIssueForm {
    fn new(
        kind: TrackerKind,
        project: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| InputState::new(window, cx).placeholder(t("pulls.title")));
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(6, 16)
                .placeholder(t("pulls.body"))
        });
        let project = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t("trackers.jira_project"))
                .default_value(project)
        });
        let labels = cx.new(|cx| InputState::new(window, cx).placeholder(t("pulls.labels")));
        let handle = gpui::Focusable::focus_handle(title.read(cx), cx);
        window.focus(&handle, cx);
        Self {
            kind,
            title,
            body,
            project,
            labels,
        }
    }

    /// Proyecto (en Jira) y datos de la issue escritos.
    fn values(&self, cx: &gpui::App) -> (String, NewIssue) {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        let labels = match self.kind {
            TrackerKind::Jira => text(&self.labels)
                .split(',')
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect(),
            TrackerKind::Trello => Vec::new(),
        };
        (
            text(&self.project).to_ascii_uppercase(),
            NewIssue {
                title: text(&self.title),
                body: self.body.read(cx).value().trim().to_owned(),
                labels,
                assignees: Vec::new(),
            },
        )
    }
}

impl Render for TrackerIssueForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let jira = self.kind == TrackerKind::Jira;
        let hint = if jira {
            t("trackers.new_jira_hint")
        } else {
            t("trackers.new_trello_hint")
        };
        v_flex()
            .gap_2()
            .when(jira, |this| this.child(Input::new(&self.project)))
            .child(Input::new(&self.title))
            .child(Textarea::new(&self.body))
            .when(jira, |this| this.child(Input::new(&self.labels)))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .whitespace_normal()
                    .child(hint),
            )
    }
}

/// Formulario del gestor externo.
pub(crate) struct TrackerForm {
    kind: TrackerKind,
    url: Entity<InputState>,
    user: Entity<InputState>,
    token: Entity<InputState>,
    query: Entity<InputState>,
    /// El gestor ya conectado: su token se conserva si se deja vacío.
    current: Option<TrackerConfig>,
}

impl TrackerForm {
    fn new(current: Option<&TrackerConfig>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let kind = current.as_ref().map_or(TrackerKind::Jira, |c| c.kind);
        let value = |f: fn(&TrackerConfig) -> &String| current.map(f).cloned().unwrap_or_default();
        let url = cx.new(|cx| InputState::new(window, cx).default_value(value(|c| &c.url)));
        let user = cx.new(|cx| InputState::new(window, cx).default_value(value(|c| &c.user)));
        let query = cx.new(|cx| InputState::new(window, cx).default_value(value(|c| &c.query)));
        let token = cx.new(|cx| InputState::new(window, cx).masked(true));
        let mut form = Self {
            kind,
            url,
            user,
            token,
            query,
            current: current.cloned(),
        };
        form.set_kind(kind, window, cx);
        form
    }

    fn set_kind(&mut self, kind: TrackerKind, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = kind;
        let (url, user, query) = match kind {
            TrackerKind::Jira => (
                "trackers.jira_url",
                "trackers.jira_user",
                "trackers.jira_query",
            ),
            TrackerKind::Trello => (
                "trackers.trello_url",
                "trackers.trello_key",
                "trackers.trello_board",
            ),
        };
        for (input, key) in [(&self.url, url), (&self.user, user), (&self.query, query)] {
            input.update(cx, |input, cx| input.set_placeholder(t(key), window, cx));
        }
        self.token.update(cx, |input, cx| {
            input.set_placeholder(t("trackers.token"), window, cx);
        });
        cx.notify();
    }

    /// Cambia de gestor: los datos de uno no valen para el otro.
    fn switch_kind(&mut self, kind: TrackerKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.kind == kind {
            return;
        }
        let saved = self.current.as_ref().filter(|c| c.kind == kind);
        let value = |f: fn(&TrackerConfig) -> &String| saved.map(f).cloned().unwrap_or_default();
        for (input, text) in [
            (&self.url, value(|c| &c.url)),
            (&self.user, value(|c| &c.user)),
            (&self.query, value(|c| &c.query)),
            (&self.token, String::new()),
        ] {
            input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
        self.set_kind(kind, window, cx);
    }

    /// Lo escrito, sin el token.
    fn config(&self, cx: &gpui::App) -> TrackerConfig {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        TrackerConfig {
            kind: self.kind,
            url: text(&self.url),
            user: text(&self.user),
            query: text(&self.query),
        }
    }

    /// Ya hay un token guardado para lo escrito: dejarlo vacío lo conserva.
    fn has_token(&self, cx: &gpui::App) -> bool {
        self.current
            .as_ref()
            .is_some_and(|c| c.secret_key() == self.config(cx).secret_key())
    }

    /// Configuración y token escritos; `None` si falta lo imprescindible.
    fn values(&self, cx: &gpui::App) -> Option<(TrackerConfig, String)> {
        let config = self.config(cx);
        let token = self.token.read(cx).value().trim().to_owned();
        let missing = match self.kind {
            TrackerKind::Jira => config.url.is_empty(),
            TrackerKind::Trello => config.user.is_empty() || config.query.is_empty(),
        };
        (!missing && (self.has_token(cx) || !token.is_empty())).then_some((config, token))
    }
}

impl Render for TrackerForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let hint_key = match self.kind {
            TrackerKind::Jira => "trackers.jira_hint",
            TrackerKind::Trello => "trackers.trello_hint",
        };
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_1()
                    .children(TrackerKind::ALL.into_iter().map(|kind| {
                        Button::new(SharedString::from(format!("tracker-kind-{}", kind.name())))
                            .small()
                            .label(kind.name())
                            .selected(self.kind == kind)
                            .when(self.kind == kind, ButtonVariants::primary)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.switch_kind(kind, window, cx);
                            }))
                    })),
            )
            .child(Input::new(&self.url))
            .child(Input::new(&self.user))
            .child(Input::new(&self.token).mask_toggle())
            .child(Input::new(&self.query))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .whitespace_normal()
                    .child(t(hint_key)),
            )
            .when(self.has_token(cx), |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(t("trackers.keep_token")),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(number: u64, key: Option<&str>, title: &str) -> Issue {
        Issue {
            number,
            title: title.into(),
            body: String::new(),
            state: freekraken_hosting::IssueState::Open,
            author: String::new(),
            labels: Vec::new(),
            web_url: String::new(),
            updated: 0,
            author_avatar: None,
            assignees: Vec::new(),
            key: key.map(str::to_owned),
        }
    }

    #[test]
    fn tracker_branches_keep_the_jira_key() {
        assert_eq!(
            tracker_branch(&issue(10001, Some("APP-7"), "Botón roto")),
            "APP-7-boton-roto"
        );
        assert_eq!(tracker_branch(&issue(10001, Some("APP-7"), "¡!")), "APP-7");
        assert_eq!(
            tracker_branch(&issue(5, None, "Nueva tarjeta")),
            "5-nueva-tarjeta"
        );
    }

    #[test]
    fn a_token_shared_by_another_repo_is_kept() {
        let config = |user: &str, query: &str| TrackerConfig {
            kind: TrackerKind::Jira,
            url: "https://e.atlassian.net".into(),
            user: user.into(),
            query: query.into(),
        };
        let saved = [serde_json::to_string(&config("ana", "project = A")).unwrap()];
        assert!(uses_token(&saved, &config("ana", "").secret_key()));
        assert!(!uses_token(&saved, &config("luis", "").secret_key()));
    }
}

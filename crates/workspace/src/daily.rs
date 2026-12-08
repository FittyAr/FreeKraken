//! Lo que completa el flujo diario (Fase 2, tercera tanda) en la lista de
//! cambios y la caja de commit: selección múltiple con Mayús/Ctrl y teclas
//! S/U (STAGE-03), vista en árbol (STAGE-02), aviso de finales de línea y
//! espacios (STAGE-09), vista sin cambios con acciones (STAGE-10), push tras
//! el commit recordado por repo (COMMIT-04/06), editar el mensaje de HEAD
//! (COMMIT-07) y stashes ocultos (STASH-01).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use freekraken_diff_view::WipAction;
use freekraken_git::{Oid, WipSide, WorkingStatus};
use freekraken_git_cli::WhitespaceReport;
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{Operation, Repository};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EntityId, FocusHandle,
    InteractiveElement as _, IntoElement, KeyBinding, Modifiers, ParentElement as _, Styled as _,
    Window, actions, div,
};

use crate::Workspace;

/// Contexto de teclado de las listas de archivos del WIP.
pub const WIP_FILES_CONTEXT: &str = "WipFiles";

/// Ajuste por repo: hacer push tras cada commit.
const PUSH_AFTER_COMMIT: &str = "push_after_commit";
/// Ajuste por repo: stashes ocultos (sus commits, en JSON).
const HIDDEN_STASHES: &str = "hidden_stashes";
/// Preferencia de la vista en árbol de la lista de cambios.
const TREE_VIEW_KEY: &str = "wip.tree_view";

actions!(
    freekraken_daily,
    [
        StageSelection,
        UnstageSelection,
        DiscardSelection,
        SelectAllFiles,
        ToggleWipTree
    ]
);

/// Atajos de la lista de cambios.
pub fn init(cx: &mut App) {
    let ctx = Some(WIP_FILES_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("s", StageSelection, ctx),
        KeyBinding::new("u", UnstageSelection, ctx),
        KeyBinding::new("delete", DiscardSelection, ctx),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-a"
            } else {
                "ctrl-a"
            },
            SelectAllFiles,
            ctx,
        ),
    ]);
}

/// Archivos elegidos en una de las dos listas del WIP.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct WipSelection {
    pub repo: Option<EntityId>,
    pub side: Option<WipSide>,
    pub paths: BTreeSet<PathBuf>,
    /// Fila desde la que se extiende con Mayús.
    pub anchor: Option<usize>,
}

impl WipSelection {
    /// Aplica un clic en la fila `ix` de `side` (`list` son las rutas de
    /// esa lista, en orden): `range` con Mayús, `toggle` con Ctrl (Cmd en
    /// macOS). Devuelve si fue un clic simple, que además abre el diff.
    pub fn click(
        &mut self,
        repo: EntityId,
        side: WipSide,
        ix: usize,
        list: &[PathBuf],
        range: bool,
        toggle: bool,
    ) -> bool {
        let Some(path) = list.get(ix).cloned() else {
            return false;
        };
        let same_list = self.repo == Some(repo) && self.side == Some(side);
        if range
            && same_list
            && let Some(anchor) = self.anchor
        {
            let (from, to) = if anchor <= ix {
                (anchor, ix)
            } else {
                (ix, anchor)
            };
            self.paths = list[from..=to.min(list.len() - 1)]
                .iter()
                .cloned()
                .collect();
            return false;
        }
        if toggle {
            if !same_list {
                self.paths.clear();
            }
            self.repo = Some(repo);
            self.side = Some(side);
            if !self.paths.remove(&path) {
                self.paths.insert(path);
            }
            self.anchor = Some(ix);
            return false;
        }
        *self = Self {
            repo: Some(repo),
            side: Some(side),
            paths: BTreeSet::from([path]),
            anchor: Some(ix),
        };
        true
    }

    pub fn contains(&self, repo: EntityId, side: WipSide, path: &std::path::Path) -> bool {
        self.repo == Some(repo) && self.side == Some(side) && self.paths.contains(path)
    }

    /// Quita lo que ya no está en el WIP.
    pub fn retain_existing(&mut self, working: &WorkingStatus) {
        let Some(side) = self.side else { return };
        let files = match side {
            WipSide::Staged => &working.staged,
            WipSide::Unstaged => &working.unstaged,
        };
        self.paths.retain(|p| files.iter().any(|f| &f.path == p));
    }
}

/// Estado de la lista de cambios y la caja de commit de esta tanda.
#[derive(Default)]
pub(crate) struct DailyState {
    pub selection: WipSelection,
    /// Lista de cambios en árbol de carpetas en lugar de rutas.
    pub tree_view: bool,
    /// Carpetas plegadas de la vista en árbol (`lado:ruta`).
    pub collapsed: HashSet<String>,
    /// Foco de las listas del WIP (para S, U, Supr y Ctrl+A).
    pub focus: Option<FocusHandle>,
    /// Push tras el commit, por repo (se lee de la base al abrirlo).
    pub push_after_commit: HashMap<EntityId, bool>,
    /// Commits de los stashes ocultos, por repo.
    pub hidden_stashes: HashMap<EntityId, HashSet<String>>,
    /// Mostrar también los stashes ocultos en el panel izquierdo.
    pub show_hidden_stashes: bool,
    /// Último aviso de espacios y finales de línea calculado, por repo,
    /// con el estado para el que se calculó.
    pub whitespace: HashMap<EntityId, (Arc<WorkingStatus>, Arc<WhitespaceReport>)>,
    /// Commits sin publicar por repo, con la firma de las ramas para la
    /// que se calcularon (GRAPH-18, TAG-02).
    pub unpublished: HashMap<EntityId, (u64, Arc<HashSet<Oid>>)>,
    /// Ramas locales elegidas con Ctrl/Mayús en el panel izquierdo.
    pub branches: BTreeSet<String>,
    pub branch_anchor: Option<String>,
    /// Corrector ortográfico.
    pub spell: crate::spelling::SpellState,
}

impl Workspace {
    /// Crea el foco de las listas y lee las preferencias guardadas.
    pub(crate) fn init_daily(&mut self, cx: &mut Context<Self>) {
        self.daily.focus = Some(cx.focus_handle());
        self.daily.tree_view =
            freekraken_db::app_state::get::<bool>(&self.services.db, TREE_VIEW_KEY)
                .ok()
                .flatten()
                .unwrap_or(false);
    }

    fn tab_db_id(&self, repo: &Entity<Repository>) -> Option<i32> {
        self.tabs
            .iter()
            .find(|t| t.repo == *repo)
            .and_then(|t| t.db_id)
    }

    /// Lee de la base los ajustes por repo de esta tanda.
    pub(crate) fn load_daily_settings(&mut self, repo: &Entity<Repository>) {
        let Some(id) = self.tab_db_id(repo) else {
            return;
        };
        let db = &self.services.db;
        let push = freekraken_db::repo_settings::get(db, id, PUSH_AFTER_COMMIT)
            .ok()
            .flatten()
            .is_some_and(|v| v == "true");
        self.daily.push_after_commit.insert(repo.entity_id(), push);
        let hidden: HashSet<String> = freekraken_db::repo_settings::get(db, id, HIDDEN_STASHES)
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default();
        self.daily.hidden_stashes.insert(repo.entity_id(), hidden);
    }

    /// Tras cada snapshot: ajustes del repo (la primera vez), aviso de
    /// espacios, corrector y commits sin publicar.
    pub(crate) fn daily_on_snapshot(&mut self, repo: &Entity<Repository>, cx: &mut Context<Self>) {
        if !self.daily.push_after_commit.contains_key(&repo.entity_id()) {
            self.load_daily_settings(repo);
        }
        if self.daily.selection.repo == Some(repo.entity_id())
            && let Some(snapshot) = repo.read(cx).snapshot()
        {
            let working = snapshot.working.clone();
            self.daily.selection.retain_existing(&working);
        }
        self.refresh_whitespace(repo, cx);
        self.ensure_speller(cx);
        self.refresh_unpublished(repo, cx);
    }

    // ── Selección múltiple ───────────────────────────────────────────────

    /// Clic en una fila de las listas del WIP: con Ctrl o Mayús cambia la
    /// selección; sin modificadores elige solo ese archivo y abre su diff.
    pub(crate) fn wip_row_clicked(
        &mut self,
        side: WipSide,
        ix: usize,
        list: &[PathBuf],
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = self.active_repo() else {
            return;
        };
        if let Some(focus) = &self.daily.focus {
            window.focus(focus, cx);
        }
        let (range, toggle) = (modifiers.shift, modifiers.secondary(cx));
        let plain = self
            .daily
            .selection
            .click(repo.entity_id(), side, ix, list, range, toggle);
        if plain && let Some(path) = list.get(ix) {
            self.open_wip_diff(path.clone(), side, window, cx);
        }
        cx.notify();
    }

    /// Rutas elegidas en la pestaña activa (de un solo lado).
    pub(crate) fn wip_selection(&self, cx: &App) -> Option<(WipSide, Vec<PathBuf>)> {
        let repo = self.active_repo()?;
        let selection = &self.daily.selection;
        if selection.repo != Some(repo.entity_id()) || selection.paths.is_empty() {
            return None;
        }
        let mut selection = selection.clone();
        if let Some(snapshot) = repo.read(cx).snapshot() {
            selection.retain_existing(&snapshot.working);
        }
        let side = selection.side?;
        (!selection.paths.is_empty()).then(|| (side, selection.paths.into_iter().collect()))
    }

    /// Stagea, quita del stage o descarta lo elegido (teclas S, U, Supr).
    pub(crate) fn act_on_selection(
        &mut self,
        action: WipAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((side, paths)) = self.wip_selection(cx) else {
            return;
        };
        let valid = match action {
            WipAction::Stage | WipAction::Discard => side == WipSide::Unstaged,
            WipAction::Unstage => side == WipSide::Staged,
        };
        if !valid {
            return;
        }
        self.daily.selection = WipSelection::default();
        self.wip_action(paths, action, window, cx);
    }

    /// Elige todos los archivos de la lista donde estaba la selección (o la
    /// de sin stagear).
    pub(crate) fn select_all_files(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.active_repo() else {
            return;
        };
        let side = self.daily.selection.side.unwrap_or(WipSide::Unstaged);
        let Some(snapshot) = repo.read(cx).snapshot() else {
            return;
        };
        let files = match side {
            WipSide::Staged => &snapshot.working.staged,
            WipSide::Unstaged => &snapshot.working.unstaged,
        };
        self.daily.selection = WipSelection {
            repo: Some(repo.entity_id()),
            side: Some(side),
            paths: files.iter().map(|f| f.path.clone()).collect(),
            anchor: Some(0),
        };
        cx.notify();
    }

    /// Guarda en un stash los archivos elegidos.
    fn stash_selection(&mut self, cx: &mut Context<Self>) {
        let Some((_, paths)) = self.wip_selection(cx) else {
            return;
        };
        self.daily.selection = WipSelection::default();
        self.run_operation(
            Operation::StashPush {
                message: None,
                include_untracked: true,
                paths,
            },
            cx,
        );
    }

    /// Barra con las acciones sobre la selección, si hay más de un archivo.
    pub(crate) fn render_selection_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (side, paths) = self.wip_selection(cx)?;
        if paths.len() < 2 {
            return None;
        }
        let count = paths.len();
        let theme = cx.theme();
        let button = |id: &'static str, icon: IconName, label: String| {
            Button::new(id)
                .xsmall()
                .ghost()
                .icon(Icon::new(icon))
                .hint(label)
        };
        Some(
            h_flex()
                .debug_selector(|| "wip-selection-bar".into())
                .gap_1()
                .px_1()
                .py_0p5()
                .rounded(theme.radius)
                .bg(theme.list_active)
                .text_xs()
                .child(
                    div()
                        .flex_1()
                        .child(freekraken_i18n::t_count("wip.selected", count, &[])),
                )
                .map(|this| match side {
                    WipSide::Unstaged => this
                        .child(
                            button("wip-sel-stage", IconName::Plus, t("wip.stage_selected"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.act_on_selection(WipAction::Stage, window, cx);
                                })),
                        )
                        .child(
                            button(
                                "wip-sel-discard",
                                IconName::Undo2,
                                t("wip.discard_selected"),
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.act_on_selection(WipAction::Discard, window, cx);
                                },
                            )),
                        ),
                    WipSide::Staged => this.child(
                        button(
                            "wip-sel-unstage",
                            IconName::Minus,
                            t("wip.unstage_selected"),
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.act_on_selection(WipAction::Unstage, window, cx);
                        })),
                    ),
                })
                .child(
                    button("wip-sel-stash", IconName::Archive, t("wip.stash_selected"))
                        .on_click(cx.listener(|this, _, _, cx| this.stash_selection(cx))),
                )
                .child(
                    button("wip-sel-clear", IconName::X, t("wip.clear_selection")).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.daily.selection = WipSelection::default();
                            cx.notify();
                        }),
                    ),
                )
                .into_any_element(),
        )
    }

    // ── Vista en árbol ───────────────────────────────────────────────────

    /// Alterna la lista de cambios entre rutas y árbol de carpetas, y lo
    /// recuerda.
    pub fn toggle_wip_tree(&mut self, cx: &mut Context<Self>) {
        self.daily.tree_view = !self.daily.tree_view;
        if let Err(err) =
            freekraken_db::app_state::put(&self.services.db, TREE_VIEW_KEY, &self.daily.tree_view)
        {
            tracing::warn!(%err, "no se pudo guardar la vista de la lista de cambios");
        }
        cx.notify();
    }

    pub fn is_wip_tree(&self) -> bool {
        self.daily.tree_view
    }

    pub(crate) fn toggle_wip_folder(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.daily.collapsed.remove(&key) {
            self.daily.collapsed.insert(key);
        }
        cx.notify();
    }

    // ── Espacios y finales de línea ──────────────────────────────────────

    /// Recalcula en segundo plano el aviso de espacios y finales de línea
    /// del repo si su WIP cambió.
    pub(crate) fn refresh_whitespace(&mut self, repo: &Entity<Repository>, cx: &mut Context<Self>) {
        let Some(snapshot) = repo.read(cx).snapshot() else {
            return;
        };
        let working = snapshot.working.clone();
        let id = repo.entity_id();
        if self
            .daily
            .whitespace
            .get(&id)
            .is_some_and(|(w, _)| Arc::ptr_eq(w, &working))
        {
            return;
        }
        // Mientras se calcula, se da por bueno el anterior.
        let previous = self
            .daily
            .whitespace
            .get(&id)
            .map_or_else(Arc::default, |(_, r)| r.clone());
        self.daily
            .whitespace
            .insert(id, (working.clone(), previous));
        if working.staged.is_empty() && working.unstaged.is_empty() {
            self.daily.whitespace.insert(id, (working, Arc::default()));
            return;
        }
        let git = repo.read(cx).git().clone();
        let task = cx.background_spawn(async move { git.whitespace_report().unwrap_or_default() });
        cx.spawn(async move |this, cx| {
            let report = Arc::new(task.await);
            let _ = this.update(cx, |this, cx| {
                if let Some(entry) = this.daily.whitespace.get_mut(&id)
                    && Arc::ptr_eq(&entry.0, &working)
                {
                    entry.1 = report;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Aviso de los archivos con cambios solo de finales de línea o de
    /// espacios, con lo que se puede hacer.
    pub(crate) fn render_whitespace_warning(&self, cx: &App) -> Option<AnyElement> {
        let repo = self.active_repo()?;
        let (_, report) = self.daily.whitespace.get(&repo.entity_id())?;
        if report.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let names = |paths: &[PathBuf]| {
            const SHOWN: usize = 3;
            let mut text = paths
                .iter()
                .take(SHOWN)
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            if paths.len() > SHOWN {
                text.push_str(&freekraken_i18n::t_count(
                    "wip.and_more",
                    paths.len() - SHOWN,
                    &[],
                ));
            }
            text
        };
        let autocrlf = report
            .autocrlf
            .clone()
            .unwrap_or_else(|| t("wip.autocrlf_unset"));
        Some(
            v_flex()
                .debug_selector(|| "wip-whitespace-warning".into())
                .gap_0p5()
                .p_1()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.warning)
                .text_xs()
                .when(!report.line_endings.is_empty(), |this| {
                    this.child(div().text_color(theme.warning).child(t_with(
                        "wip.line_endings_warning",
                        &[("files", &names(&report.line_endings))],
                    )))
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(t_with("wip.line_endings_hint", &[("autocrlf", &autocrlf)])),
                    )
                })
                .when(!report.whitespace.is_empty(), |this| {
                    this.child(div().text_color(theme.warning).child(t_with(
                        "wip.whitespace_warning",
                        &[("files", &names(&report.whitespace))],
                    )))
                })
                .into_any_element(),
        )
    }

    // ── Sin cambios ──────────────────────────────────────────────────────

    /// Vista cuando no hay nada sin commitear: acciones habituales.
    #[allow(clippy::too_many_lines, reason = "render declarativo")]
    pub(crate) fn render_no_changes(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let (needs_publish, stashes) = self
            .active_repo()
            .and_then(|repo| {
                let snapshot = repo.read(cx).snapshot()?;
                let branch = snapshot.refs.head.branch_name()?.to_owned();
                let upstream = snapshot
                    .refs
                    .branches
                    .iter()
                    .find(|b| b.name == branch)
                    .and_then(|b| b.upstream.clone());
                let has_remotes = !snapshot.refs.remotes.is_empty();
                Some((
                    upstream.is_none() && has_remotes,
                    snapshot.refs.stashes.len(),
                ))
            })
            .unwrap_or((false, 0));
        let action = |id: &'static str, icon: IconName, label: String| {
            Button::new(id)
                .small()
                .ghost()
                .w_full()
                .justify_start()
                .icon(Icon::new(icon))
                .label(label)
        };
        v_flex()
            .debug_selector(|| "wip-no-changes".into())
            .gap_1()
            .p_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(t("wip.no_changes_title")),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t("wip.no_changes_body")),
            )
            .child(
                action(
                    "wip-empty-editor",
                    IconName::Pencil,
                    t("tools.open_in_editor"),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    let path = this
                        .active_repo()
                        .map(|repo| repo.read(cx).path().to_path_buf());
                    this.open_in_editor(path, window, cx);
                })),
            )
            .child(
                action(
                    "wip-empty-reveal",
                    IconName::FolderOpen,
                    t("wip.reveal_repo"),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(repo) = this.active_repo() {
                        let path = repo.read(cx).path().to_path_buf();
                        cx.reveal_path(&path);
                    }
                })),
            )
            .when(needs_publish, |this| {
                this.child(
                    action(
                        "wip-empty-publish",
                        IconName::ArrowUpFromLine,
                        t("wip.publish_branch"),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.on_push(&crate::actions::Push, window, cx);
                    })),
                )
            })
            .child(
                action(
                    "wip-empty-pr",
                    IconName::GitPullRequestArrow,
                    t("wip.create_pr"),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(branch) = this.current_branch(cx) {
                        this.open_create_pull(&branch, window, cx);
                    }
                })),
            )
            .when(stashes > 0, |this| {
                this.child(
                    action(
                        "wip-empty-stash",
                        IconName::Archive,
                        freekraken_i18n::t_count("wip.show_stashes", stashes, &[]),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.collapsed.remove("section:stashes");
                        this.open_left_panel(cx);
                    })),
                )
            })
            .into_any_element()
    }

    // ── Push tras el commit ──────────────────────────────────────────────

    /// Si en este repo se hace push tras cada commit.
    pub(crate) fn push_after_commit(&self, repo: &Entity<Repository>) -> bool {
        self.daily
            .push_after_commit
            .get(&repo.entity_id())
            .copied()
            .unwrap_or(false)
    }

    /// Cambia (y guarda para el repo) el push tras el commit.
    pub fn set_push_after_commit(&mut self, value: bool, cx: &mut Context<Self>) {
        let Some(repo) = self.active_repo() else {
            return;
        };
        self.daily.push_after_commit.insert(repo.entity_id(), value);
        if let Some(id) = self.tab_db_id(&repo)
            && let Err(err) = freekraken_db::repo_settings::set(
                &self.services.db,
                id,
                PUSH_AFTER_COMMIT,
                value.then_some("true"),
            )
        {
            tracing::warn!(%err, "no se pudo guardar el push tras el commit");
        }
        cx.notify();
    }

    /// Tras un commit correcto, el push si está activado para el repo.
    pub(crate) fn after_commit(
        &mut self,
        repo: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.push_after_commit(repo) {
            return;
        }
        if self.active_repo().as_ref() == Some(repo) {
            self.on_push(&crate::actions::Push, window, cx);
        }
    }

    // ── Mensaje de HEAD ──────────────────────────────────────────────────

    /// Pide el mensaje nuevo del último commit (amend solo del mensaje).
    pub(crate) fn prompt_reword_head(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.active_repo() else {
            return;
        };
        let repo = repo.read(cx);
        let Some(head) = repo.snapshot().and_then(|s| s.refs.head.oid()) else {
            return;
        };
        let Ok(detail) = repo.reader().commit_detail(head) else {
            return;
        };
        let body = detail.body.trim().to_owned();
        self.prompt_fields(
            t("detail.reword_title"),
            vec![
                (t("wip.summary"), detail.info.summary.clone()),
                (t("wip.body"), body),
            ],
            std::rc::Rc::new(|this, values, window, cx| {
                let mut values = values.into_iter().map(|v| v.trim().to_owned());
                let summary = values.next().unwrap_or_default();
                let body = values.next().unwrap_or_default();
                if summary.is_empty() {
                    crate::view::notify_error(window, t("wip.empty_message"), cx);
                    return;
                }
                let message = if body.is_empty() {
                    summary
                } else {
                    format!("{summary}\n\n{body}")
                };
                this.run_operation(Operation::RewordHead { message }, cx);
            }),
            window,
            cx,
        );
    }

    // ── Commits y tags sin publicar ──────────────────────────────────────

    /// Recalcula en segundo plano los commits de ramas locales que no están
    /// en ningún remoto, si cambió alguna rama, y los marca en el grafo.
    pub(crate) fn refresh_unpublished(
        &mut self,
        repo: &Entity<Repository>,
        cx: &mut Context<Self>,
    ) {
        use std::hash::{Hash as _, Hasher as _};
        let Some(snapshot) = repo.read(cx).snapshot() else {
            return;
        };
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for b in &snapshot.refs.branches {
            (&b.name, b.target.to_string()).hash(&mut hasher);
        }
        for b in &snapshot.refs.remote_branches {
            (&b.remote, &b.name, b.target.to_string()).hash(&mut hasher);
        }
        let signature = hasher.finish();
        let id = repo.entity_id();
        if self
            .daily
            .unpublished
            .get(&id)
            .is_some_and(|(s, _)| *s == signature)
        {
            return;
        }
        let previous = self
            .daily
            .unpublished
            .get(&id)
            .map_or_else(Arc::default, |(_, set)| set.clone());
        self.daily.unpublished.insert(id, (signature, previous));
        let git = repo.read(cx).git().clone();
        let task =
            cx.background_spawn(async move { git.unpublished_commits(5000).unwrap_or_default() });
        let repo = repo.clone();
        cx.spawn(async move |this, cx| {
            let set: HashSet<Oid> = task.await.into_iter().collect();
            let _ = this.update(cx, |this, cx| {
                let Some(entry) = this.daily.unpublished.get_mut(&id) else {
                    return;
                };
                if entry.0 != signature {
                    return;
                }
                entry.1 = Arc::new(set.clone());
                if let Some(tab) = this.tabs.iter().find(|t| t.repo == repo) {
                    tab.graph
                        .update(cx, |graph, cx| graph.set_unpublished(set, cx));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Commits sin publicar del repo activo (para marcar los tags).
    pub(crate) fn unpublished_commits(&self) -> Arc<HashSet<Oid>> {
        self.active_repo()
            .and_then(|repo| self.daily.unpublished.get(&repo.entity_id()))
            .map_or_else(Arc::default, |(_, set)| set.clone())
    }

    // ── Varias ramas elegidas (LEFT-07) ──────────────────────────────────

    /// Añade o quita una rama de la selección; con Mayús elige el tramo
    /// desde la última elegida.
    pub(crate) fn toggle_branch_selected(
        &mut self,
        name: &str,
        range: bool,
        cx: &mut Context<Self>,
    ) {
        let names: Vec<String> = self
            .active_repo()
            .and_then(|repo| {
                let snapshot = repo.read(cx).snapshot()?;
                Some(
                    snapshot
                        .refs
                        .branches
                        .iter()
                        .filter(|b| !b.is_head)
                        .map(|b| b.name.clone())
                        .collect(),
                )
            })
            .unwrap_or_default();
        let anchor = self
            .daily
            .branch_anchor
            .as_ref()
            .and_then(|a| names.iter().position(|n| n == a));
        let here = names.iter().position(|n| n == name);
        if range && let (Some(a), Some(h)) = (anchor, here) {
            let (from, to) = if a <= h { (a, h) } else { (h, a) };
            self.daily.branches.extend(names[from..=to].iter().cloned());
        } else {
            if !self.daily.branches.remove(name) {
                self.daily.branches.insert(name.to_owned());
            }
            self.daily.branch_anchor = Some(name.to_owned());
        }
        self.daily.branches.retain(|b| names.contains(b));
        cx.notify();
    }

    /// Barra de las ramas elegidas: borrarlas todas o limpiar.
    pub(crate) fn render_branch_selection(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let count = self.daily.branches.len();
        if count == 0 {
            return None;
        }
        let theme = cx.theme().clone();
        Some(
            h_flex()
                .gap_1()
                .px_2()
                .py_0p5()
                .text_xs()
                .bg(theme.list_active)
                .child(div().flex_1().child(t_with(
                    "left.branches_selected",
                    &[("count", &count.to_string())],
                )))
                .child(
                    Button::new("left-delete-branches")
                        .xsmall()
                        .danger()
                        .icon(Icon::new(IconName::Trash))
                        .label(t("left.delete_branches"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.delete_selected_branches(window, cx);
                        })),
                )
                .child(
                    Button::new("left-clear-branches")
                        .xsmall()
                        .ghost()
                        .icon(Icon::new(IconName::X))
                        .hint(t("wip.clear_selection"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.daily.branches.clear();
                            this.daily.branch_anchor = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    /// Borra las ramas elegidas tras confirmar; las que no están en la rama
    /// actual se fuerzan solo si el aviso lo dice.
    fn delete_selected_branches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.active_repo() else {
            return;
        };
        let Some(snapshot) = repo.read(cx).snapshot().cloned() else {
            return;
        };
        let branches: Vec<(String, bool)> = snapshot
            .refs
            .branches
            .iter()
            .filter(|b| !b.is_head && self.daily.branches.contains(&b.name))
            .map(|b| {
                // Si no se sabe (commit sin cargar), no se fuerza: Git
                // rechaza el borrado si se perderían commits.
                let merged = snapshot.head_contains(b.target) != Some(false);
                (b.name.clone(), merged)
            })
            .collect();
        if branches.is_empty() {
            return;
        }
        let unmerged = branches.iter().filter(|(_, merged)| !merged).count();
        let list = branches
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let mut body = t_with("left.delete_branches_body", &[("branches", &list)]);
        if unmerged > 0 {
            body.push_str("\n\n");
            body.push_str(&t_with(
                "left.delete_branches_unmerged",
                &[("count", &unmerged.to_string())],
            ));
        }
        self.confirm(
            t("left.delete_branches"),
            body,
            t("left.delete_branches"),
            true,
            std::rc::Rc::new(move |this, _, cx| {
                for (name, merged) in &branches {
                    this.run_operation(
                        Operation::DeleteBranch {
                            name: name.clone(),
                            force: !merged,
                        },
                        cx,
                    );
                }
                this.daily.branches.clear();
                this.daily.branch_anchor = None;
                cx.notify();
            }),
            window,
            cx,
        );
    }

    // ── Stashes ocultos ──────────────────────────────────────────────────

    /// Si el stash con este commit está oculto en el repo activo.
    pub(crate) fn is_stash_hidden(&self, repo: EntityId, oid: &str) -> bool {
        self.daily
            .hidden_stashes
            .get(&repo)
            .is_some_and(|h| h.contains(oid))
    }

    /// Cuántos stashes ocultos hay en el repo.
    pub(crate) fn hidden_stash_count(&self, repo: EntityId) -> usize {
        self.daily.hidden_stashes.get(&repo).map_or(0, HashSet::len)
    }

    /// Oculta o vuelve a mostrar un stash (se recuerda por repo).
    pub fn toggle_stash_hidden(&mut self, oid: String, cx: &mut Context<Self>) {
        let Some(repo) = self.active_repo() else {
            return;
        };
        let hidden = self
            .daily
            .hidden_stashes
            .entry(repo.entity_id())
            .or_default();
        if !hidden.remove(&oid) {
            hidden.insert(oid);
        }
        // Los que ya no existen se olvidan.
        if let Some(snapshot) = repo.read(cx).snapshot() {
            hidden.retain(|h| {
                snapshot
                    .refs
                    .stashes
                    .iter()
                    .any(|s| s.oid.to_string() == *h)
            });
        }
        let value = serde_json::to_string(&hidden.iter().collect::<Vec<_>>()).ok();
        if let Some(id) = self.tab_db_id(&repo)
            && let Err(err) = freekraken_db::repo_settings::set(
                &self.services.db,
                id,
                HIDDEN_STASHES,
                value.as_deref().filter(|v| *v != "[]"),
            )
        {
            tracing::warn!(%err, "no se pudo guardar los stashes ocultos");
        }
        cx.notify();
    }

    pub fn toggle_show_hidden_stashes(&mut self, cx: &mut Context<Self>) {
        self.daily.show_hidden_stashes = !self.daily.show_hidden_stashes;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn selection_follows_ctrl_and_shift() {
        let repo = EntityId::from(1_u64);
        let list = paths(&["a", "b", "c", "d"]);
        let mut sel = WipSelection::default();

        assert!(sel.click(repo, WipSide::Unstaged, 1, &list, false, false));
        assert!(!sel.click(repo, WipSide::Unstaged, 3, &list, true, false));
        assert_eq!(sel.paths, paths(&["b", "c", "d"]).into_iter().collect());
        assert!(!sel.click(repo, WipSide::Unstaged, 2, &list, false, true));
        assert_eq!(sel.paths, paths(&["b", "d"]).into_iter().collect());
        // Otra lista empieza de cero.
        assert!(!sel.click(repo, WipSide::Staged, 0, &list, false, true));
        assert_eq!(sel.paths, paths(&["a"]).into_iter().collect());
        assert_eq!(sel.side, Some(WipSide::Staged));
        assert!(sel.contains(repo, WipSide::Staged, std::path::Path::new("a")));
    }
}

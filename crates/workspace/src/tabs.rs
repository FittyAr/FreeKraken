//! Pestañas de repos: abrir, cerrar, activar y restaurar la sesión
//! (REPO-01, TAB-01, TAB-04).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use freekraken_db::session::{self, TabToSave};
use freekraken_diff_view::{ConflictView, DiffTarget, DiffView, DiffViewEvent};
use freekraken_git::{Oid, RepoReader};
use freekraken_graph_view::{GraphView, GraphViewEvent};
use freekraken_history_view::{BlameView, FileHistoryView, HistoryEvent};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::Operation;
use freekraken_repo_state::{CompareState, DetailState, NodeId, RepoEvent, Repository};
use freekraken_telemetry::{ACTIVITY_TARGET, UsageEvent};
use gpui::component::input::InputEvent;
use gpui::{
    AnyView, AppContext as _, Context, Entity, FocusHandle, Focusable as _, PathPromptOptions,
    Subscription, Window,
};

use crate::Workspace;
use crate::actions::{CloseTab, NextTab, OpenRepository, PreviousTab, Refresh};

/// Perfil de sesión por defecto (los perfiles llegan más adelante).
pub(crate) const PROFILE: &str = "default";

/// Una pestaña con su repo, su grafo y su vista de diff.
pub(crate) struct RepoTab {
    pub repo: Entity<Repository>,
    pub graph: Entity<GraphView>,
    /// Ocupa el centro en lugar del grafo mientras tiene un archivo abierto.
    pub diff: Entity<DiffView>,
    /// Historial de un archivo; se apila sobre el diff.
    pub history: Entity<FileHistoryView>,
    /// Blame de un archivo; se apila sobre todo lo demás.
    pub blame: Entity<BlameView>,
    /// Herramienta de conflictos; se apila sobre el diff.
    pub conflict: Entity<ConflictView>,
    /// Editor integrado; se apila sobre los conflictos y el diff.
    pub editor: Entity<freekraken_editor_view::FileEditor>,
    /// Terminales integradas del repo (la primera se crea al abrir el panel).
    pub terminals: Vec<crate::tools::TerminalSlot>,
    /// Terminal visible del panel.
    pub active_terminal: usize,
    pub db_id: Option<i32>,
    pub alias: Option<String>,
    /// Mensaje y opciones del próximo commit.
    pub commit: crate::wip::CommitBox,
    /// Vista Jujutsu, si el repo es un repo jj colocado.
    pub jj: crate::jj::JjTab,
    /// Archivos elegidos con Ctrl+clic en el detalle de un commit, para
    /// restaurarlos juntos.
    pub file_picks: crate::detail::FilePicks,
    _subscriptions: Vec<Subscription>,
}

impl RepoTab {
    /// Vista que ocupa el centro: la más alta de la pila blame › historial ›
    /// editor › conflictos › diff › grafo, con su foco.
    pub fn center(&self, cx: &gpui::App) -> (AnyView, FocusHandle) {
        if let Some(jj) = self.jj.active_view() {
            (jj.clone().into(), jj.focus_handle(cx))
        } else if self.blame.read(cx).is_open() {
            (self.blame.clone().into(), self.blame.focus_handle(cx))
        } else if self.history.read(cx).is_open() {
            (self.history.clone().into(), self.history.focus_handle(cx))
        } else if self.editor.read(cx).is_open() {
            (self.editor.clone().into(), self.editor.focus_handle(cx))
        } else if self.conflict.read(cx).is_open() {
            (self.conflict.clone().into(), self.conflict.focus_handle(cx))
        } else if self.diff.read(cx).is_open() {
            (self.diff.clone().into(), self.diff.focus_handle(cx))
        } else {
            (self.graph.clone().into(), self.graph.focus_handle(cx))
        }
    }

    pub fn title(&self, cx: &gpui::App) -> String {
        self.alias
            .clone()
            .unwrap_or_else(|| self.repo.read(cx).display_name())
    }
}

/// Resultado de abrir un repo en segundo plano.
struct Opened {
    reader: Arc<dyn RepoReader>,
    db_id: Option<i32>,
    alias: Option<String>,
}

impl Workspace {
    /// Abre cada ruta en una pestaña (o activa la que ya la muestra).
    pub fn open_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let db = self.services.db.clone();
        cx.spawn_in(window, async move |this, cx| {
            for path in paths {
                let db = db.clone();
                let target = path.clone();
                let opened = cx
                    .background_spawn(async move {
                        let reader = Repository::open(&normalize(&target))?;
                        let root = repo_root(reader.as_ref());
                        let known = freekraken_db::repositories::touch(&db, &root)
                            .map_err(|err| tracing::warn!(%err, "no se pudo registrar el repo"))
                            .ok();
                        if let Some(known) = &known {
                            crate::repo_manager::remember_remote_url(
                                &db,
                                known.id,
                                reader.as_ref(),
                            );
                        }
                        Ok::<_, freekraken_git::GitError>(Opened {
                            reader,
                            db_id: known.as_ref().map(|r| r.id),
                            alias: known.and_then(|r| r.alias),
                        })
                    })
                    .await;
                let alive = this.update_in(cx, |this, window, cx| match opened {
                    Ok(opened) => {
                        this.add_tab(opened.reader, opened.db_id, opened.alias, true, window, cx);
                    }
                    Err(err) => this.report_open_error(&path, &err, window, cx),
                });
                if alive.is_err() {
                    break;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.save_session(cx);
                this.reload_repos(cx);
            });
        })
        .detach();
    }

    fn report_open_error(
        &mut self,
        path: &Path,
        err: &freekraken_git::GitError,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Un repo jj no colocado: se ofrece colocarlo.
        if matches!(err, freekraken_git::GitError::NotARepo(_))
            && self.offer_colocate(path, window, cx)
        {
            return;
        }
        // Una carpeta que no es un repo: se ofrece crear uno ahí.
        if matches!(err, freekraken_git::GitError::NotARepo(_))
            && path.is_dir()
            && window.root::<gpui::base::Root>().flatten().is_some()
        {
            self.offer_init(path.to_path_buf(), window, cx);
            return;
        }
        // De otro dueño: se ofrece agregarla a `safe.directory` (REPO-02).
        if let freekraken_git::GitError::SafeDirectory(dir) = err
            && window.root::<gpui::base::Root>().flatten().is_some()
        {
            self.offer_safe_directory(dir.clone(), window, cx);
            return;
        }
        let message = match err {
            freekraken_git::GitError::NotARepo(_) => t_with(
                "errors.not_a_repo",
                &[("path", &path.display().to_string())],
            ),
            freekraken_git::GitError::SafeDirectory(dir) => t_with(
                "errors.unsafe_repo",
                &[("path", &dir.display().to_string())],
            ),
            other => t_with(
                "errors.open_failed",
                &[
                    ("path", &path.display().to_string()),
                    ("error", &other.to_string()),
                ],
            ),
        };
        tracing::error!(target: ACTIVITY_TARGET, "{message}");
        crate::view::notify_error(window, message, cx);
    }

    /// Añade una pestaña. Si el repo ya está abierto, la activa.
    #[allow(
        clippy::too_many_lines,
        reason = "crea y conecta las vistas de una pestaña"
    )]
    pub(crate) fn add_tab(
        &mut self,
        reader: Arc<dyn RepoReader>,
        db_id: Option<i32>,
        alias: Option<String>,
        activate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = repo_root(reader.as_ref());
        if let Some(ix) = self
            .tabs
            .iter()
            .position(|tab| normalize(tab.repo.read(cx).path()) == root)
        {
            if activate {
                self.activate_tab(ix, window, cx);
            }
            return;
        }

        let name = reader.info().display_name();
        let watch = self.services.watch_files;
        let git_env = self.services.git_env.clone();
        let git_trash = self.services.git_trash;
        let limit = self.settings.general.initial_graph_commits as usize;
        let repo = cx.new(|cx| {
            let mut repo = Repository::with_commit_limit(reader, watch, limit, cx);
            repo.configure_git(|git| {
                let git = if git_trash { git } else { git.without_trash() };
                git_env
                    .into_iter()
                    .fold(git, |git, (key, value)| git.with_env(key, value))
            });
            self.apply_session_trust(&mut repo);
            repo
        });
        let row_height = freekraken_ui::row_height(self.settings.appearance.density);
        let graph_settings = self.settings.graph.clone();
        let repo_id = repo.entity_id();
        let avatars = self.avatars.clone();
        let graph = cx.new(|cx| {
            GraphView::new(
                repo.clone(),
                row_height,
                graph_settings,
                avatars,
                window,
                cx,
            )
        });
        let row_menu = crate::ref_menu::graph_row_menu(cx.entity());
        graph.update(cx, |graph, _| graph.set_row_menu(row_menu));
        self.load_graph_columns(&graph, db_id, cx);
        let diff_settings = self.settings.diff.clone();
        let reader = repo.read(cx).reader().clone();
        let diff = cx.new(|cx| DiffView::new(reader.clone(), diff_settings.clone(), cx));
        let diff_buttons = self.plugin_diff_buttons();
        diff.update(cx, |view, cx| view.set_extra_actions(diff_buttons, cx));
        let history = cx.new(|cx| FileHistoryView::new(reader.clone(), diff_settings, cx));
        let blame_settings = self.settings.blame.clone();
        let blame = cx.new(|cx| {
            let mut view = BlameView::new(reader, cx);
            view.set_settings(&blame_settings, cx);
            view
        });
        let conflict = cx.new(|cx| ConflictView::new(window, cx));
        let editor = cx.new(freekraken_editor_view::FileEditor::new);
        let mut subscriptions = vec![
            cx.subscribe_in(&editor, window, |this, _, event, window, cx| {
                this.on_editor_event(event, window, cx);
            }),
            cx.subscribe_in(&conflict, window, |this, _, event, window, cx| {
                this.on_conflict_event(event, window, cx);
            }),
            cx.subscribe_in(&repo, window, |this, repo, event, window, cx| {
                this.on_repo_event(repo, *event, window, cx);
            }),
            cx.subscribe_in(&diff, window, |this, _, event, window, cx| {
                this.on_diff_event(event, window, cx);
            }),
            cx.subscribe_in(&history, window, |this, _, event, window, cx| {
                this.on_history_event(event, window, cx);
            }),
            cx.subscribe_in(&blame, window, |this, _, event, window, cx| {
                this.on_history_event(event, window, cx);
            }),
            cx.subscribe_in(
                &graph,
                window,
                move |this, _, event: &GraphViewEvent, window, cx| match event {
                    GraphViewEvent::OpenDiff => this.open_first_diff(window, cx),
                    GraphViewEvent::OpenWorktree(path) => {
                        this.open_paths(vec![path.clone()], window, cx);
                    }
                    GraphViewEvent::RefDropped { source, target } => {
                        this.on_ref_dropped(source, target, window, cx);
                    }
                    GraphViewEvent::LabelActivated(label) => {
                        this.on_label_activated(label, window, cx);
                    }
                    GraphViewEvent::CommitDropped {
                        commit,
                        target,
                        onto,
                    } => {
                        this.on_commit_dropped(commit, target, Some(*onto), window, cx);
                    }
                    GraphViewEvent::ColumnsChanged(layout) => {
                        let db_id = this
                            .tabs
                            .iter()
                            .find(|tab| tab.repo.entity_id() == repo_id)
                            .and_then(|tab| tab.db_id);
                        this.save_graph_columns(db_id, layout, cx);
                    }
                    GraphViewEvent::RenameStash { index, message } => {
                        this.run_operation(
                            freekraken_repo_state::Operation::StashRename {
                                index: *index,
                                message: message.clone(),
                            },
                            cx,
                        );
                    }
                    GraphViewEvent::CreateBranch { name, start } => {
                        this.create_named_branch(name, start, window, cx);
                    }
                    GraphViewEvent::SettingsChanged(graph) => {
                        let graph = graph.clone();
                        for tab in &this.tabs {
                            tab.graph
                                .update(cx, |view, cx| view.set_settings(graph.clone(), cx));
                        }
                        this.update_settings(cx, |settings| settings.graph = graph);
                    }
                    GraphViewEvent::AvatarsChanged { enabled, network } => {
                        let (enabled, network) = (*enabled, *network);
                        this.avatars
                            .update(cx, |store, cx| store.configure(enabled, network, cx));
                        this.update_settings(cx, |settings| {
                            settings.appearance.avatars = if enabled {
                                freekraken_settings::AvatarStyle::Avatar
                            } else {
                                freekraken_settings::AvatarStyle::Initials
                            };
                            settings.privacy.remote_avatars = network;
                        });
                    }
                },
            ),
        ];
        let sources = Self::completion_sources(repo.entity_id(), cx);
        let avatars = crate::co_authors::AvatarSource {
            store: self.avatars.clone(),
            provider: Self::provider_people(repo.entity_id(), cx),
        };
        let commit =
            crate::wip::CommitBox::new(self.settings.git.sign_off, &sources, avatars, window, cx);
        let filter_changed = cx.subscribe(&commit.filter, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        subscriptions.push(filter_changed);
        // El contador del largo del resumen (COMMIT-01) y los borradores
        // por rama (COMMIT-11).
        subscriptions.push(cx.subscribe(&commit.summary, {
            let repo = repo.clone();
            move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.save_commit_draft(&repo, cx);
                    cx.notify();
                }
            }
        }));
        subscriptions.push(cx.subscribe(&commit.body, {
            let repo = repo.clone();
            move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.save_commit_draft(&repo, cx);
                }
            }
        }));
        subscriptions.push(cx.subscribe_in(
            &commit.co_authors.picker,
            window,
            Self::on_co_author_picked,
        ));
        self.load_commit_template(&repo, window, cx);
        self.load_co_author_candidates(&repo, window, cx);
        self.tabs.push(RepoTab {
            repo,
            graph,
            diff,
            history,
            blame,
            conflict,
            editor,
            terminals: Vec::new(),
            active_terminal: 0,
            db_id,
            alias,
            commit,
            jj: crate::jj::JjTab::default(),
            file_picks: crate::detail::FilePicks::default(),
            _subscriptions: subscriptions,
        });
        tracing::info!(target: ACTIVITY_TARGET, "{}", t_with("activity.repo_opened", &[("name", &name)]));
        self.watch_tutorial_tab(cx);
        let opened = self.tabs[self.tabs.len() - 1].repo.clone();
        Self::detect_jj(&opened, window, cx);
        self.services.usage.record(&UsageEvent::RepoOpened);
        // Un worktree se abre junto a las demás pestañas de su repo.
        let mut ix = self.tabs.len() - 1;
        if self.settings.appearance.group_worktree_tabs {
            let key = self.group_key(ix, cx);
            if let Some(last) = (0..ix)
                .rev()
                .find(|&other| self.group_key(other, cx) == key)
                && last + 1 < ix
            {
                let active = self.active.map(|a| self.tabs[a].repo.entity_id());
                let tab = self.tabs.remove(ix);
                self.tabs.insert(last + 1, tab);
                ix = last + 1;
                self.active =
                    active.and_then(|id| self.tabs.iter().position(|t| t.repo.entity_id() == id));
            }
        }
        if activate || self.active.is_none() {
            self.activate_tab(ix, window, cx);
        }
        cx.notify();
    }

    /// Carpeta `.git` común del repo de la pestaña `ix`: la comparten un
    /// repo y sus worktrees.
    pub(crate) fn group_key(&self, ix: usize, cx: &gpui::App) -> PathBuf {
        let info = self.tabs[ix].repo.read(cx).reader().info();
        normalize(&info.common_dir)
    }

    /// Pestañas del mismo grupo que `ix` (ella incluida), en orden; sin
    /// agrupar, solo ella.
    pub fn tab_group(&self, ix: usize, cx: &gpui::App) -> Vec<usize> {
        if ix >= self.tabs.len() {
            return Vec::new();
        }
        if !self.settings.appearance.group_worktree_tabs {
            return vec![ix];
        }
        let key = self.group_key(ix, cx);
        (0..self.tabs.len())
            .filter(|&other| other == ix || self.group_key(other, cx) == key)
            .collect()
    }

    /// Cierra la pestaña `ix` y las de su grupo.
    pub fn close_tab_group(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        for close in self.tab_group(ix, cx).into_iter().rev() {
            self.close_tab(close, window, cx);
        }
    }

    /// Lee `commit.template` en segundo plano y la pone en la caja.
    #[allow(
        clippy::unused_self,
        reason = "método de la vista por coherencia con el resto"
    )]
    fn load_commit_template(
        &self,
        repo: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let git = repo.read(cx).git().clone();
        let repo = repo.clone();
        let task = cx.background_spawn(async move { git.commit_template() });
        cx.spawn_in(window, async move |this, cx| {
            let Some(template) = task.await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.repo == repo) {
                    tab.commit.set_template(template, window, cx);
                }
            });
        })
        .detach();
    }

    fn on_repo_event(
        &mut self,
        repo: &Entity<Repository>,
        event: RepoEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            RepoEvent::SelectionChanged => {
                // Al elegir un commit, el PR o issue del panel derecho se cierra.
                if self
                    .hosting
                    .view
                    .as_ref()
                    .is_some_and(|v| v.repo == repo.entity_id())
                {
                    self.hosting.view = None;
                }
                // Otro commit seleccionado: el diff abierto ya no corresponde.
                let wip_selected = repo.read(cx).selected() == Some(NodeId::Wip);
                let expected = diff_source(repo.read(cx));
                if let Some(tab) = self.tabs.iter().find(|t| t.repo == *repo) {
                    let stale = tab.diff.read(cx).target().is_some_and(|target| {
                        if target.wip.is_some() {
                            !wip_selected
                        } else {
                            expected != Some((target.commit, target.base))
                        }
                    });
                    if stale {
                        tab.diff.update(cx, DiffView::close);
                    }
                }
            }
            RepoEvent::SnapshotChanged => {
                self.sync_commit_draft(repo, window, cx);
                self.refresh_jj(repo, window, cx);
                self.refresh_extras(repo, cx);
                self.sync_hosting(repo, false, cx);
                self.sync_wip_diff(repo, window, cx);
                self.sync_conflict_view(repo, window, cx);
                self.reload_workdir_diff(repo, window, cx);
                self.plugins_on_snapshot(repo, cx);
                self.agents_on_snapshot(repo, cx);
                self.daily_on_snapshot(repo, cx);
                self.apply_pending_links(repo, window, cx);
            }
            // La comparación con el árbol de trabajo se recalculó.
            RepoEvent::DetailChanged => self.reload_workdir_diff(repo, window, cx),
            RepoEvent::OperationFinished => self.on_operation_finished(repo, window, cx),
            _ => {}
        }

        let is_active = self
            .active_tab()
            .is_some_and(|tab| tab.repo.entity_id() == repo.entity_id());
        if is_active {
            if event == RepoEvent::SnapshotChanged {
                // La primera carga (o un error) se anota en el Activity Log.
                if let Some(ms) = repo.read(cx).last_load_ms()
                    && self.logged_loads.insert(repo.entity_id())
                {
                    let name = repo.read(cx).display_name();
                    let repo_id = self
                        .tabs
                        .iter()
                        .find(|t| t.repo == *repo)
                        .and_then(|t| t.db_id);
                    tracing::info!(
                        target: ACTIVITY_TARGET,
                        repo_id,
                        duration_ms = ms,
                        "{}",
                        t_with("activity.repo_loaded", &[("name", &name)])
                    );
                }
            }
            cx.notify();
        }
    }

    fn on_diff_event(
        &mut self,
        event: &DiffViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            DiffViewEvent::Closed => self.focus_center(window, cx),
            DiffViewEvent::SettingsChanged(diff) => {
                let diff = diff.clone();
                for tab in &self.tabs {
                    tab.diff
                        .update(cx, |view, cx| view.set_settings(diff.clone(), cx));
                    tab.history
                        .update(cx, |view, cx| view.set_settings(diff.clone(), cx));
                    if let Some(jj) = &tab.jj.view {
                        jj.update(cx, |view, cx| view.set_diff_settings(diff.clone(), cx));
                    }
                }
                self.update_settings(cx, |settings| settings.diff = diff);
            }
            DiffViewEvent::ShowHistory { commit, path } => {
                self.open_file_history(*commit, path.clone(), window, cx);
            }
            DiffViewEvent::ShowBlame { commit, path } => {
                self.open_blame(*commit, path.clone(), window, cx);
            }
            DiffViewEvent::WipFile { path, action, .. } => {
                self.wip_action(vec![path.clone()], *action, window, cx);
            }
            DiffViewEvent::OpenSubmodule(path) => {
                if let Some(root) = self.active_tab().and_then(|tab| {
                    tab.repo
                        .read(cx)
                        .snapshot()
                        .and_then(|s| s.info.workdir.clone())
                }) {
                    self.open_paths(vec![root.join(path)], window, cx);
                }
            }
            DiffViewEvent::ExtraAction { id, target } => {
                self.run_diff_button(id, target, window, cx);
            }
            DiffViewEvent::External { path, commit, base } => {
                let (path, commit, base) = (path.clone(), *commit, *base);
                self.launch_difftool(&path, commit, base, window, cx);
            }
            DiffViewEvent::StashPatch { patch } => {
                self.run_operation(
                    Operation::StashPatch {
                        patch: patch.clone(),
                        message: None,
                    },
                    cx,
                );
            }
            DiffViewEvent::ApplyPatch {
                patch,
                cached,
                reverse,
            } => {
                let op = Operation::ApplyPatch {
                    patch: patch.clone(),
                    cached: *cached,
                    reverse: *reverse,
                };
                if *cached {
                    self.run_operation(op, cx);
                } else {
                    self.run_confirmed(op, t("wip.discard_title"), window, cx);
                }
            }
        }
        cx.notify();
    }

    fn on_history_event(
        &mut self,
        event: &HistoryEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            HistoryEvent::Closed => self.focus_center(window, cx),
            HistoryEvent::ShowCommit(oid) => {
                if let Some(tab) = self.active_tab() {
                    let (history, blame, repo) =
                        (tab.history.clone(), tab.blame.clone(), tab.repo.clone());
                    history.update(cx, FileHistoryView::close);
                    blame.update(cx, BlameView::close);
                    repo.update(cx, |repo, cx| repo.select(NodeId::Commit(*oid), cx));
                }
                self.focus_center(window, cx);
            }
            HistoryEvent::Diff(event) => self.on_diff_event(event, window, cx),
            HistoryEvent::BlameSettingsChanged(blame) => {
                // Las demás pestañas lo aplican; la que lo cambió ya lo tiene.
                for tab in &self.tabs {
                    if tab.blame.read(cx).settings() != *blame {
                        tab.blame
                            .update(cx, |view, cx| view.set_settings(blame, cx));
                    }
                }
                let blame = blame.clone();
                self.update_settings(cx, |settings| settings.blame = blame);
            }
        }
        cx.notify();
    }

    /// Enfoca la vista que ocupa el centro de la pestaña activa.
    fn focus_center(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab() {
            let (_, focus) = tab.center(cx);
            window.focus(&focus, cx);
        }
    }

    /// Abre el historial de `path` hasta `start` en la pestaña activa.
    pub fn open_file_history(
        &mut self,
        start: Oid,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.active_tab() {
            let history = tab.history.clone();
            history.update(cx, |view, cx| view.open(start, path, window, cx));
            cx.notify();
        }
    }

    /// Abre el blame de `path` en `commit` en la pestaña activa.
    pub fn open_blame(
        &mut self,
        commit: Oid,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.active_tab() {
            let blame = tab.blame.clone();
            blame.update(cx, |view, cx| view.open(commit, path, window, cx));
            cx.notify();
        }
    }

    /// Historial de la pestaña activa (para tests).
    pub fn active_history(&self) -> Option<Entity<FileHistoryView>> {
        self.active_tab().map(|tab| tab.history.clone())
    }

    /// Blame de la pestaña activa (para tests).
    pub fn active_blame(&self) -> Option<Entity<BlameView>> {
        self.active_tab().map(|tab| tab.blame.clone())
    }

    /// Abre el diff de `path` en el commit seleccionado de la pestaña activa,
    /// o en la comparación de dos commits si la hay.
    /// Diff del primer archivo de lo seleccionado: el commit, la comparación
    /// o los cambios sin commitear.
    pub(crate) fn open_first_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.read(cx);
        let first = match (repo.comparison(), repo.detail()) {
            (CompareState::Ready(comparison), _) => comparison.files.first(),
            (CompareState::None, DetailState::Ready(detail)) => detail.files.first(),
            _ => None,
        };
        if let Some(path) = first.map(|f| f.path.clone()) {
            self.open_file_diff(path, window, cx);
            return;
        }
        if repo.selected() != Some(freekraken_repo_state::NodeId::Wip) {
            return;
        }
        let working = repo.snapshot().map(|s| s.working.clone());
        let Some(working) = working else { return };
        let first = [
            (freekraken_git::WipSide::Unstaged, &working.unstaged),
            (freekraken_git::WipSide::Staged, &working.staged),
        ]
        .into_iter()
        .find_map(|(side, files)| Some((side, files.first()?.path.clone())));
        if let Some((side, path)) = first {
            self.open_wip_diff(path, side, window, cx);
        }
    }

    pub fn open_file_diff(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.read(cx);
        let target = match (repo.comparison(), repo.detail()) {
            (CompareState::Ready(comparison), _) => DiffTarget {
                commit: comparison.target,
                base: Some(comparison.base),
                path,
                files: comparison.files.iter().map(|f| f.path.clone()).collect(),
                wip: None,
            },
            (CompareState::None, DetailState::Ready(detail)) => DiffTarget {
                commit: detail.info.oid,
                base: None,
                path,
                files: detail.files.iter().map(|f| f.path.clone()).collect(),
                wip: None,
            },
            _ => return,
        };
        let diff = tab.diff.clone();
        diff.update(cx, |diff, cx| diff.open(target, window, cx));
        cx.notify();
    }

    /// El diff abierto compara un commit con el árbol de trabajo: se vuelve
    /// a calcular porque el disco pudo cambiar.
    fn reload_workdir_diff(
        &mut self,
        repo: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|t| t.repo == *repo) else {
            return;
        };
        let diff = tab.diff.clone();
        if diff.read(cx).target().is_some_and(DiffTarget::is_workdir) {
            diff.update(cx, |diff, cx| diff.reload(window, cx));
        }
    }

    /// Vista de diff de la pestaña activa (para tests y para la barra de estado).
    pub fn active_diff(&self) -> Option<Entity<DiffView>> {
        self.active_tab().map(|tab| tab.diff.clone())
    }

    /// Pestaña de repo visible. Con la página de inicio delante no hay
    /// ninguna: la barra, los paneles y los atajos no actúan sobre un repo
    /// que no se ve.
    pub(crate) fn active_tab(&self) -> Option<&RepoTab> {
        if self.home.open {
            return None;
        }
        self.active.and_then(|ix| self.tabs.get(ix))
    }

    /// Activa la pestaña `ix` (atajos, paleta y tests). Fuera de rango, nada.
    pub fn activate_tab_at(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.tabs.len() {
            self.activate_tab(ix, window, cx);
        }
    }

    /// Ctrl+1…8 y Ctrl+9 (la última).
    pub(crate) fn register_tab_numbers(
        div: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        use crate::actions::{
            SelectLastTab, SelectTab1, SelectTab2, SelectTab3, SelectTab4, SelectTab5, SelectTab6,
            SelectTab7, SelectTab8,
        };
        use gpui::InteractiveElement as _;
        macro_rules! nth {
            ($div:expr, $action:ty, $ix:expr) => {
                $div.on_action(cx.listener(|this, _: &$action, window, cx| {
                    this.activate_tab_at($ix, window, cx);
                }))
            };
        }
        let div = nth!(div, SelectTab1, 0);
        let div = nth!(div, SelectTab2, 1);
        let div = nth!(div, SelectTab3, 2);
        let div = nth!(div, SelectTab4, 3);
        let div = nth!(div, SelectTab5, 4);
        let div = nth!(div, SelectTab6, 5);
        let div = nth!(div, SelectTab7, 6);
        let div = nth!(div, SelectTab8, 7);
        div.on_action(cx.listener(|this, _: &SelectLastTab, window, cx| {
            let last = this.tabs.len().saturating_sub(1);
            this.activate_tab_at(last, window, cx);
        }))
    }

    /// Títulos de las pestañas, en orden. Si dos se llaman igual, se añade
    /// la carpeta que las contiene para distinguirlas.
    pub fn tab_titles(&self, cx: &gpui::App) -> Vec<String> {
        let titles: Vec<String> = self.tabs.iter().map(|tab| tab.title(cx)).collect();
        titles
            .iter()
            .zip(&self.tabs)
            .map(|(title, tab)| {
                let repeated = titles.iter().filter(|t| *t == title).count() > 1;
                let parent = tab
                    .repo
                    .read(cx)
                    .path()
                    .parent()
                    .and_then(|p| p.file_name())
                    .map(|p| p.to_string_lossy().into_owned());
                match parent {
                    Some(parent) if repeated => format!("{title} · {parent}"),
                    _ => title.clone(),
                }
            })
            .collect()
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub(crate) fn activate_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        self.active = Some(ix);
        self.home.open = false;
        self.hosting.launchpad.open = false;
        self.agents.open = false;
        let repo = self.tabs[ix].repo.clone();
        self.sync_hosting(&repo, false, cx);
        self.refresh_agents_if_shown(cx);
        if self.terminal_open {
            // La terminal de esta pestaña (se crea si aún no tiene).
            self.ensure_terminal(window, cx);
        } else {
            let (_, focus) = self.tabs[ix].center(cx);
            window.focus(&focus, cx);
        }
        self.save_session(cx);
        cx.notify();
    }

    pub fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        // Con cambios sin guardar en su editor, primero se decide qué hacer.
        if self.tabs[ix].editor.read(cx).is_dirty(cx) {
            if self.active != Some(ix) {
                self.activate_tab(ix, window, cx);
            }
            let editor = self.tabs[ix].editor.clone();
            editor.update(cx, freekraken_editor_view::FileEditor::close);
            crate::view::notify_warning(window, t("editor.unsaved_warning"), cx);
            return;
        }
        let tab = self.tabs.remove(ix);
        self.logged_loads.remove(&tab.repo.entity_id());
        self.extras.remove(&tab.repo.entity_id());
        self.active = match self.active {
            _ if self.tabs.is_empty() => None,
            Some(active) if active > ix => Some(active - 1),
            Some(active) if active == ix => Some(ix.min(self.tabs.len() - 1)),
            other => other,
        };
        if let Some(active) = self.active {
            self.activate_tab(active, window, cx);
        } else {
            window.focus(&self.focus_handle, cx);
            self.save_session(cx);
            self.reload_repos(cx);
        }
        cx.notify();
    }

    /// Mueve la pestaña `from` a la posición `to` (arrastrar y soltar).
    pub fn move_tab(
        &mut self,
        from: usize,
        to: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        let active = self.active.map(|ix| self.tabs[ix].repo.entity_id());
        let group = self.tab_group(from, cx);
        if group.contains(&to) || group.len() < 2 && self.tab_group(to, cx).len() < 2 {
            // Dentro del mismo grupo, o entre pestañas sueltas.
            let tab = self.tabs.remove(from);
            self.tabs.insert(to, tab);
        } else {
            // El grupo se mueve entero y no parte otro grupo: cae antes o
            // después del grupo de destino.
            let target = self.tab_group(to, cx);
            let anchor = self.tabs[if from < to {
                *target.last().unwrap_or(&to)
            } else {
                *target.first().unwrap_or(&to)
            }]
            .repo
            .entity_id();
            let mut moved = Vec::new();
            for ix in group.iter().rev() {
                moved.push(self.tabs.remove(*ix));
            }
            moved.reverse();
            let at = self
                .tabs
                .iter()
                .position(|t| t.repo.entity_id() == anchor)
                .map_or(self.tabs.len(), |pos| if from < to { pos + 1 } else { pos });
            for (offset, tab) in moved.into_iter().enumerate() {
                self.tabs.insert(at + offset, tab);
            }
        }
        self.active = active.and_then(|id| self.tabs.iter().position(|t| t.repo.entity_id() == id));
        if let Some(active) = self.active
            && !self.home.open
        {
            self.activate_tab(active, window, cx);
        } else {
            self.save_session(cx);
        }
        cx.notify();
    }

    /// Cierra todas las pestañas menos `keep`.
    pub fn close_other_tabs(&mut self, keep: usize, window: &mut Window, cx: &mut Context<Self>) {
        if keep >= self.tabs.len() {
            return;
        }
        for ix in (keep + 1..self.tabs.len()).rev() {
            self.close_tab(ix, window, cx);
        }
        for ix in (0..keep).rev() {
            self.close_tab(ix, window, cx);
        }
    }

    /// Cierra las pestañas a la derecha de `ix`.
    pub fn close_tabs_to_right(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        for close in (ix + 1..self.tabs.len()).rev() {
            self.close_tab(close, window, cx);
        }
    }

    /// Pestañas a guardar en la sesión.
    fn session_tabs(&self) -> Vec<TabToSave> {
        self.tabs
            .iter()
            .enumerate()
            .filter_map(|(ix, tab)| {
                Some(TabToSave {
                    repository_id: tab.db_id?,
                    alias: tab.alias.clone(),
                    active: self.active == Some(ix),
                })
            })
            .collect()
    }

    /// Guarda las pestañas ya, sin esperar (antes de cambiar de perfil).
    pub(crate) fn save_session_now(&self) {
        if let Err(err) = session::save(&self.services.db, PROFILE, &self.session_tabs()) {
            tracing::warn!(%err, "no se pudo guardar la sesión");
        }
    }

    /// Guarda las pestañas abiertas en segundo plano.
    pub(crate) fn save_session(&self, cx: &mut Context<Self>) {
        let tabs = self.session_tabs();
        let db = self.services.db.clone();
        cx.background_spawn(async move {
            if let Err(err) = session::save(&db, PROFILE, &tabs) {
                tracing::warn!(%err, "no se pudo guardar la sesión");
            }
        })
        .detach();
    }

    /// Reabre las pestañas de la sesión anterior, si las preferencias lo
    /// piden.
    pub fn restore_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.settings.general.restore_tabs {
            return;
        }
        let db = self.services.db.clone();
        cx.spawn_in(window, async move |this, cx| {
            let restored = cx
                .background_spawn(async move {
                    let saved = session::load(&db, PROFILE).unwrap_or_default();
                    saved
                        .into_iter()
                        .map(|tab| {
                            let reader =
                                Repository::open(&normalize(Path::new(&tab.repository.path)));
                            if reader.is_err() {
                                let _ = freekraken_db::repositories::set_missing(
                                    &db,
                                    tab.repository.id,
                                    true,
                                );
                            }
                            (tab, reader)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let mut active = None;
                for (tab, reader) in restored {
                    match reader {
                        Ok(reader) => {
                            this.add_tab(
                                reader,
                                Some(tab.repository.id),
                                tab.alias,
                                false,
                                window,
                                cx,
                            );
                            if tab.active {
                                active = Some(this.tabs.len() - 1);
                            }
                        }
                        Err(err) => tracing::warn!(
                            target: ACTIVITY_TARGET,
                            "{}",
                            t_with(
                                "errors.restore_failed",
                                &[("path", &tab.repository.path), ("error", &err.to_string())]
                            )
                        ),
                    }
                }
                if let Some(ix) = active.or_else(|| (!this.tabs.is_empty()).then_some(0)) {
                    this.activate_tab(ix, window, cx);
                }
                this.reload_repos(cx);
            });
        })
        .detach();
    }

    // ── Acciones ─────────────────────────────────────────────────────────

    #[allow(clippy::unused_self, reason = "firma de manejador de acción")]
    pub(crate) fn on_open_repository(
        &mut self,
        _: &OpenRepository,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some(t("empty.open").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Some(paths) = freekraken_ui::picked(paths, cx).await {
                let _ = this.update_in(cx, |this, window, cx| this.open_paths(paths, window, cx));
            }
        })
        .detach();
    }

    pub(crate) fn on_close_tab(
        &mut self,
        _: &CloseTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.active {
            self.close_tab(ix, window, cx);
        }
    }

    pub(crate) fn on_next_tab(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.activate_tab((ix + 1) % self.tabs.len(), window, cx);
        }
    }

    pub(crate) fn on_previous_tab(
        &mut self,
        _: &PreviousTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.active {
            let len = self.tabs.len();
            self.activate_tab((ix + len - 1) % len, window, cx);
        }
    }

    pub(crate) fn on_refresh(&mut self, _: &Refresh, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.active_jj_view() {
            view.update(cx, |view, cx| view.refresh(window, cx));
        }
        if let Some(tab) = self.active_tab() {
            tab.repo.update(cx, Repository::reload);
        }
    }
}

/// Carpeta raíz del repo (la de trabajo o, en repos bare, la `.git`).
/// Commit (y base) cuyo diff corresponde a la selección actual del repo.
fn diff_source(repo: &Repository) -> Option<(Oid, Option<Oid>)> {
    if let Some((base, target)) = repo.comparison().pair() {
        return Some((target, Some(base)));
    }
    match repo.selected() {
        Some(NodeId::Commit(oid)) => Some((oid, None)),
        _ => None,
    }
}

fn repo_root(reader: &dyn RepoReader) -> PathBuf {
    let info = reader.info();
    normalize(&info.workdir.unwrap_or(info.git_dir))
}

/// Ruta absoluta sin enlaces simbólicos, para que un repo abierto por dos
/// caminos sea la misma pestaña. En Windows evita el prefijo `\\?\` y los
/// nombres cortos (`RUNNER~1`), que se verían en la interfaz.
pub(crate) fn normalize(path: &Path) -> PathBuf {
    let canonical = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    without_verbatim_unc(canonical)
}

/// `dunce` deja las rutas de red en su forma `\\?\UNC\servidor\…` (las
/// de WSL, `\\?\UNC\wsl.localhost\…`): se pasan a `\\servidor\…`, que
/// es como se escriben y se muestran.
fn without_verbatim_unc(path: PathBuf) -> PathBuf {
    match path
        .to_str()
        .and_then(|text| text.strip_prefix(r"\\?\UNC\"))
    {
        Some(rest) => PathBuf::from(format!(r"\\{rest}")),
        None => path,
    }
}

#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn verbatim_network_paths_lose_their_prefix() {
        assert_eq!(
            without_verbatim_unc(PathBuf::from(r"\\?\UNC\wsl.localhost\Ubuntu\root\repo")),
            PathBuf::from(r"\\wsl.localhost\Ubuntu\root\repo")
        );
        assert_eq!(
            without_verbatim_unc(PathBuf::from(r"C:\repos\demo")),
            PathBuf::from(r"C:\repos\demo")
        );
    }
}

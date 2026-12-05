//! Pestañas de repos: abrir, cerrar, activar y restaurar la sesión
//! (REPO-01, TAB-01, TAB-04).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use freekraken_db::session::{self, TabToSave};
use freekraken_diff_view::{DiffTarget, DiffView, DiffViewEvent};
use freekraken_git::{Oid, RepoReader};
use freekraken_graph_view::{GraphView, GraphViewEvent};
use freekraken_history_view::{BlameView, FileHistoryView, HistoryEvent};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{DetailState, NodeId, RepoEvent, Repository};
use freekraken_telemetry::{ACTIVITY_TARGET, RepoId, UsageEvent};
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
    pub db_id: Option<i32>,
    pub alias: Option<String>,
    _subscriptions: [Subscription; 5],
}

impl RepoTab {
    /// Vista que ocupa el centro: la más alta de la pila blame › historial ›
    /// diff › grafo, con su foco.
    pub fn center(&self, cx: &gpui::App) -> (AnyView, FocusHandle) {
        if self.blame.read(cx).is_open() {
            (self.blame.clone().into(), self.blame.focus_handle(cx))
        } else if self.history.read(cx).is_open() {
            (self.history.clone().into(), self.history.focus_handle(cx))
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
                        let reader = Repository::open(&target)?;
                        let root = repo_root(reader.as_ref());
                        let db_id = freekraken_db::repositories::touch(&db, &root)
                            .map_err(|err| tracing::warn!(%err, "no se pudo registrar el repo"))
                            .ok()
                            .map(|r| r.id);
                        Ok::<_, freekraken_git::GitError>(Opened { reader, db_id })
                    })
                    .await;
                let alive = this.update_in(cx, |this, window, cx| match opened {
                    Ok(opened) => {
                        this.add_tab(opened.reader, opened.db_id, None, true, window, cx);
                    }
                    Err(err) => this.report_open_error(&path, &err, window, cx),
                });
                if alive.is_err() {
                    break;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.save_session(cx);
                this.reload_recent(cx);
            });
        })
        .detach();
    }

    #[allow(
        clippy::unused_self,
        reason = "método para mantener el acceso al estado"
    )]
    fn report_open_error(
        &mut self,
        path: &Path,
        err: &freekraken_git::GitError,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = match err {
            freekraken_git::GitError::NotARepo(_) => t_with(
                "errors.not_a_repo",
                &[("path", &path.display().to_string())],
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
            .position(|tab| tab.repo.read(cx).path() == root)
        {
            if activate {
                self.activate_tab(ix, window, cx);
            }
            return;
        }

        let name = reader.info().display_name();
        let watch = self.services.watch_files;
        let repo = cx.new(|cx| Repository::new(reader, watch, cx));
        let row_height = freekraken_ui::row_height(self.settings.appearance.density);
        let graph_settings = self.settings.graph.clone();
        let graph =
            cx.new(|cx| GraphView::new(repo.clone(), row_height, graph_settings, window, cx));
        let diff_settings = self.settings.diff.clone();
        let reader = repo.read(cx).reader().clone();
        let diff = cx.new(|cx| DiffView::new(reader.clone(), diff_settings.clone(), cx));
        let history = cx.new(|cx| FileHistoryView::new(reader.clone(), diff_settings, cx));
        let blame = cx.new(|cx| BlameView::new(reader, cx));
        let subscriptions = [
            cx.subscribe(&repo, |this, repo, event, cx| {
                this.on_repo_event(&repo, *event, cx);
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
            cx.subscribe(&graph, |this, _, event: &GraphViewEvent, cx| match event {
                GraphViewEvent::SettingsChanged(graph) => {
                    let graph = graph.clone();
                    for tab in &this.tabs {
                        tab.graph
                            .update(cx, |view, cx| view.set_settings(graph.clone(), cx));
                    }
                    this.update_settings(cx, |settings| settings.graph = graph);
                }
            }),
        ];
        self.tabs.push(RepoTab {
            repo,
            graph,
            diff,
            history,
            blame,
            db_id,
            alias,
            _subscriptions: subscriptions,
        });
        tracing::info!(target: ACTIVITY_TARGET, "{}", t_with("activity.repo_opened", &[("name", &name)]));
        self.services.usage.record(&UsageEvent::RepoOpened {
            repo: RepoId::new(&self.services.paths.install_salt(), &root.to_string_lossy()),
        });
        if activate || self.active.is_none() {
            self.activate_tab(self.tabs.len() - 1, window, cx);
        }
        cx.notify();
    }

    fn on_repo_event(
        &mut self,
        repo: &Entity<Repository>,
        event: RepoEvent,
        cx: &mut Context<Self>,
    ) {
        if event == RepoEvent::SelectionChanged {
            // Otro commit seleccionado: el diff abierto ya no corresponde.
            let selected = repo.read(cx).selected();
            if let Some(tab) = self.tabs.iter().find(|t| t.repo == *repo) {
                let stale = tab
                    .diff
                    .read(cx)
                    .target()
                    .is_some_and(|target| selected != Some(NodeId::Commit(target.commit)));
                if stale {
                    tab.diff.update(cx, DiffView::close);
                }
            }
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
                    tracing::info!(
                        target: ACTIVITY_TARGET,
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
                }
                self.update_settings(cx, |settings| settings.diff = diff);
            }
            DiffViewEvent::ShowHistory { commit, path } => {
                self.open_file_history(*commit, path.clone(), window, cx);
            }
            DiffViewEvent::ShowBlame { commit, path } => {
                self.open_blame(*commit, path.clone(), window, cx);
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

    /// Abre el diff de `path` en el commit seleccionado de la pestaña activa.
    pub fn open_file_diff(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let DetailState::Ready(detail) = tab.repo.read(cx).detail().clone() else {
            return;
        };
        let target = DiffTarget {
            commit: detail.info.oid,
            path,
            files: detail.files.iter().map(|f| f.path.clone()).collect(),
        };
        let diff = tab.diff.clone();
        diff.update(cx, |diff, cx| diff.open(target, window, cx));
        cx.notify();
    }

    /// Vista de diff de la pestaña activa (para tests y para la barra de estado).
    pub fn active_diff(&self) -> Option<Entity<DiffView>> {
        self.active_tab().map(|tab| tab.diff.clone())
    }

    pub(crate) fn active_tab(&self) -> Option<&RepoTab> {
        self.active.and_then(|ix| self.tabs.get(ix))
    }

    pub(crate) fn activate_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        self.active = Some(ix);
        let (_, focus) = self.tabs[ix].center(cx);
        window.focus(&focus, cx);
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(ix);
        self.logged_loads.remove(&tab.repo.entity_id());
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
            self.reload_recent(cx);
        }
        cx.notify();
    }

    /// Guarda las pestañas abiertas en segundo plano.
    pub(crate) fn save_session(&self, cx: &mut Context<Self>) {
        let tabs: Vec<TabToSave> = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(ix, tab)| {
                Some(TabToSave {
                    repository_id: tab.db_id?,
                    alias: tab.alias.clone(),
                    active: self.active == Some(ix),
                })
            })
            .collect();
        let db = self.services.db.clone();
        cx.background_spawn(async move {
            if let Err(err) = session::save(&db, PROFILE, &tabs) {
                tracing::warn!(%err, "no se pudo guardar la sesión");
            }
        })
        .detach();
    }

    /// Reabre las pestañas de la sesión anterior.
    pub fn restore_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let db = self.services.db.clone();
        cx.spawn_in(window, async move |this, cx| {
            let restored = cx
                .background_spawn(async move {
                    let saved = session::load(&db, PROFILE).unwrap_or_default();
                    saved
                        .into_iter()
                        .map(|tab| {
                            let reader = Repository::open(Path::new(&tab.repository.path));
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
                this.reload_recent(cx);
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
            if let Ok(Ok(Some(paths))) = paths.await {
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

    pub(crate) fn on_refresh(&mut self, _: &Refresh, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab() {
            tab.repo.update(cx, Repository::reload);
        }
    }
}

/// Carpeta raíz del repo (la de trabajo o, en repos bare, la `.git`).
fn repo_root(reader: &dyn RepoReader) -> PathBuf {
    let info = reader.info();
    let root = info.workdir.unwrap_or(info.git_dir);
    root.canonicalize().unwrap_or(root)
}

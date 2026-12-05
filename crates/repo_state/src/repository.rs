//! Entidad GPUI de un repo abierto.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use freekraken_git::{CommitDetail, FileChange, GitError, Oid, RepoReader};
use freekraken_git_gix::GixRepo;
use gpui::{AppContext as _, Context, EventEmitter, SharedString, Task};

use crate::filter::RefFilter;
use crate::snapshot::{NodeId, RepoSnapshot, SnapshotOptions, build_snapshot};
use crate::watch::{Change, RepoWatcher};

/// Estado de la carga del snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadState {
    Loading,
    Ready,
    Failed(SharedString),
}

/// Estado del detalle del commit seleccionado.
#[derive(Debug, Clone)]
pub enum DetailState {
    None,
    Loading(Oid),
    Ready(Arc<CommitDetail>),
    Failed(SharedString),
}

/// Comparación entre dos commits (GRAPH-17).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    /// El commit más antiguo de los dos.
    pub base: Oid,
    /// El más nuevo.
    pub target: Oid,
    pub files: Vec<FileChange>,
}

/// Estado de la comparación en curso.
#[derive(Debug, Clone)]
pub enum CompareState {
    None,
    Loading { base: Oid, target: Oid },
    Ready(Arc<Comparison>),
    Failed(SharedString),
}

impl CompareState {
    /// Commits comparados, si hay comparación.
    pub fn pair(&self) -> Option<(Oid, Oid)> {
        match self {
            CompareState::Loading { base, target } => Some((*base, *target)),
            CompareState::Ready(c) => Some((c.base, c.target)),
            CompareState::None | CompareState::Failed(_) => None,
        }
    }
}

/// Eventos para las vistas que observan el repo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoEvent {
    /// Hay un snapshot nuevo (o falló la carga).
    SnapshotChanged,
    SelectionChanged,
    /// Se cargó el detalle del commit seleccionado.
    DetailChanged,
    /// Cambió la rama resaltada al pasar el cursor.
    HighlightChanged,
}

/// Un repo abierto en una pestaña.
pub struct Repository {
    reader: Arc<dyn RepoReader>,
    path: PathBuf,
    snapshot: Option<Arc<RepoSnapshot>>,
    state: LoadState,
    options: SnapshotOptions,
    cancel: Arc<AtomicBool>,
    load_task: Option<Task<()>>,
    status_task: Option<Task<()>>,
    selected: Option<NodeId>,
    detail: DetailState,
    detail_task: Option<Task<()>>,
    compare: CompareState,
    compare_partner: Option<Oid>,
    compare_task: Option<Task<()>>,
    last_load_ms: Option<u64>,
    /// Rama cuyos commits se resaltan (nombre de la etiqueta).
    highlight: Option<String>,
    _watcher: Option<RepoWatcher>,
}

impl std::fmt::Debug for Repository {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Repository")
            .field("path", &self.path)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<RepoEvent> for Repository {}

impl Repository {
    /// Abre el repo que contiene `path`. Es síncrono: llamarlo fuera del hilo de la UI.
    pub fn open(path: &Path) -> Result<Arc<dyn RepoReader>, GitError> {
        Ok(Arc::new(GixRepo::discover(path)?))
    }

    /// Crea la entidad y empieza la carga. Con `watch`, además vigila los
    /// cambios en disco y se recarga sola.
    pub fn new(reader: Arc<dyn RepoReader>, watch: bool, cx: &mut Context<Self>) -> Self {
        let info = reader.info();
        let path = info.workdir.clone().unwrap_or_else(|| info.git_dir.clone());
        let watcher = if watch { Self::watch(&info, cx) } else { None };
        let mut this = Self {
            reader,
            path,
            snapshot: None,
            state: LoadState::Loading,
            options: SnapshotOptions::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            load_task: None,
            status_task: None,
            selected: None,
            detail: DetailState::None,
            detail_task: None,
            compare: CompareState::None,
            compare_partner: None,
            compare_task: None,
            last_load_ms: None,
            highlight: None,
            _watcher: watcher,
        };
        this.reload(cx);
        this
    }

    fn watch(info: &freekraken_git::RepoInfo, cx: &mut Context<Self>) -> Option<RepoWatcher> {
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let watcher = RepoWatcher::spawn(
            info.workdir.as_deref(),
            &info.git_dir,
            &info.common_dir,
            move |change| {
                let _ = tx.unbounded_send(change);
            },
        );
        match watcher {
            Ok(watcher) => {
                cx.spawn(async move |this, cx| {
                    use futures::StreamExt as _;
                    while let Some(change) = rx.next().await {
                        let alive = this.update(cx, |this, cx| match change {
                            Change::Repository => this.reload(cx),
                            Change::WorkingTree => this.refresh_status(cx),
                        });
                        if alive.is_err() {
                            break;
                        }
                    }
                })
                .detach();
                Some(watcher)
            }
            Err(err) => {
                tracing::warn!(%err, "sin vigilancia de cambios del repo");
                None
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn reader(&self) -> &Arc<dyn RepoReader> {
        &self.reader
    }

    pub fn snapshot(&self) -> Option<&Arc<RepoSnapshot>> {
        self.snapshot.as_ref()
    }

    pub fn state(&self) -> &LoadState {
        &self.state
    }

    pub fn selected(&self) -> Option<NodeId> {
        self.selected
    }

    pub fn detail(&self) -> &DetailState {
        &self.detail
    }

    /// Duración de la última carga completa.
    pub fn comparison(&self) -> &CompareState {
        &self.compare
    }

    /// Segundo commit marcado para comparar con el seleccionado.
    pub fn compare_partner(&self) -> Option<Oid> {
        self.compare_partner
    }

    /// Compara el commit seleccionado con `other`. El más antiguo de los dos
    /// (el que queda más abajo en el grafo) hace de base.
    pub fn compare_with(&mut self, other: Oid, cx: &mut Context<Self>) {
        let Some(NodeId::Commit(selected)) = self.selected else {
            self.select(NodeId::Commit(other), cx);
            return;
        };
        if selected == other {
            self.clear_compare(cx);
            return;
        }
        let row = |oid: Oid| {
            self.snapshot
                .as_ref()
                .and_then(|s| s.items.iter().position(|i| i.oid() == Some(oid)))
        };
        let (base, target) = if row(other) >= row(selected) {
            (other, selected)
        } else {
            (selected, other)
        };
        self.compare_partner = Some(other);
        self.compare = CompareState::Loading { base, target };
        let reader = self.reader.clone();
        let task = cx.background_spawn(async move { reader.compare(base, target) });
        self.compare_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.compare.pair() != Some((base, target)) {
                    return;
                }
                this.compare = match result {
                    Ok(files) => CompareState::Ready(Arc::new(Comparison {
                        base,
                        target,
                        files,
                    })),
                    Err(err) => CompareState::Failed(err.to_string().into()),
                };
                cx.emit(RepoEvent::DetailChanged);
                cx.notify();
            });
        }));
        cx.emit(RepoEvent::SelectionChanged);
        cx.notify();
    }

    /// Vuelve al detalle de un solo commit.
    pub fn clear_compare(&mut self, cx: &mut Context<Self>) {
        if self.compare_partner.take().is_some() {
            self.compare = CompareState::None;
            self.compare_task = None;
            cx.emit(RepoEvent::SelectionChanged);
            cx.notify();
        }
    }

    pub fn last_load_ms(&self) -> Option<u64> {
        self.last_load_ms
    }

    pub fn pinned(&self) -> Option<Oid> {
        self.options.pinned
    }

    /// Refs ocultas o en modo «solo».
    pub fn filter(&self) -> &RefFilter {
        &self.options.filter
    }

    /// Cambia el filtro de refs y recarga el grafo.
    pub fn update_filter(&mut self, change: impl FnOnce(&mut RefFilter), cx: &mut Context<Self>) {
        let before = self.options.filter.clone();
        change(&mut self.options.filter);
        if self.options.filter != before {
            self.reload(cx);
            cx.notify();
        }
    }

    pub fn highlight(&self) -> Option<&str> {
        self.highlight.as_deref()
    }

    /// Resalta los commits de la rama `name` (o deja de hacerlo).
    pub fn set_highlight(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        if self.highlight != name {
            self.highlight = name;
            cx.emit(RepoEvent::HighlightChanged);
            cx.notify();
        }
    }

    /// Nombre visible por defecto.
    pub fn display_name(&self) -> String {
        self.reader.info().display_name()
    }

    /// Recarga refs, status e historial. Cancela la carga anterior.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        if self.snapshot.is_none() {
            self.state = LoadState::Loading;
        }

        let reader = self.reader.clone();
        let options = self.options.clone();
        let started = Instant::now();
        let task =
            cx.background_spawn(async move { build_snapshot(reader.as_ref(), &options, &cancel) });
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(snapshot) => {
                        this.last_load_ms =
                            Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
                        this.snapshot = Some(Arc::new(snapshot));
                        this.state = LoadState::Ready;
                        this.status_task = None;
                    }
                    Err(GitError::Cancelled) => return,
                    Err(err) => {
                        tracing::error!(%err, "no se pudo leer el repo");
                        this.state = LoadState::Failed(err.to_string().into());
                    }
                }
                cx.emit(RepoEvent::SnapshotChanged);
                cx.notify();
            });
        }));
    }

    /// Recalcula solo el status (cambios en el árbol de trabajo).
    pub fn refresh_status(&mut self, cx: &mut Context<Self>) {
        if self.snapshot.is_none() || self.load_task_running() {
            return;
        }
        let reader = self.reader.clone();
        let cancel = self.cancel.clone();
        let task = cx.background_spawn(async move { reader.status(&cancel) });
        self.status_task = Some(cx.spawn(async move |this, cx| {
            let Ok(status) = task.await else { return };
            let _ = this.update(cx, |this, cx| {
                let Some(current) = this.snapshot.as_ref() else {
                    return;
                };
                if current.status == status {
                    return;
                }
                this.snapshot = Some(Arc::new(current.with_status(status, this.options.pinned)));
                cx.emit(RepoEvent::SnapshotChanged);
                cx.notify();
            });
        }));
    }

    fn load_task_running(&self) -> bool {
        // La tarea se reemplaza al terminar; si el snapshot aún no existe,
        // hay una carga en curso.
        self.load_task.is_some() && self.state == LoadState::Loading
    }

    /// Carga todo el historial (GRAPH-14 «mostrar todos»).
    pub fn load_all(&mut self, cx: &mut Context<Self>) {
        self.options.commit_limit = usize::MAX;
        self.reload(cx);
    }

    /// Fija una rama a la izquierda (o la suelta con `None`).
    pub fn set_pinned(&mut self, pinned: Option<Oid>, cx: &mut Context<Self>) {
        if self.options.pinned != pinned {
            self.options.pinned = pinned;
            self.reload(cx);
        }
    }

    /// Selecciona una fila y carga el detalle si es un commit.
    pub fn select(&mut self, node: NodeId, cx: &mut Context<Self>) {
        if self.selected == Some(node) && self.compare_partner.is_none() {
            return;
        }
        self.compare_partner = None;
        self.compare = CompareState::None;
        self.compare_task = None;
        if self.selected == Some(node) {
            cx.emit(RepoEvent::SelectionChanged);
            cx.notify();
            return;
        }
        self.selected = Some(node);
        cx.emit(RepoEvent::SelectionChanged);

        let NodeId::Commit(oid) = node else {
            self.detail = DetailState::None;
            self.detail_task = None;
            cx.emit(RepoEvent::DetailChanged);
            cx.notify();
            return;
        };
        self.detail = DetailState::Loading(oid);
        let reader = self.reader.clone();
        let task = cx.background_spawn(async move { reader.commit_detail(oid) });
        self.detail_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.selected != Some(NodeId::Commit(oid)) {
                    return;
                }
                this.detail = match result {
                    Ok(detail) => DetailState::Ready(Arc::new(detail)),
                    Err(err) => DetailState::Failed(err.to_string().into()),
                };
                cx.emit(RepoEvent::DetailChanged);
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Mueve la selección `delta` filas (flechas del teclado).
    pub fn select_relative(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        if snapshot.items.is_empty() {
            return;
        }
        let current = self
            .selected
            .and_then(|id| snapshot.items.iter().position(|i| i.node_id() == id));
        let next = match current {
            Some(i) => i.saturating_add_signed(delta).min(snapshot.items.len() - 1),
            None => 0,
        };
        self.select(snapshot.items[next].node_id(), cx);
    }
}

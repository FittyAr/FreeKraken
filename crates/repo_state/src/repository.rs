//! Entidad GPUI de un repo abierto.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use freekraken_git::{CommitDetail, FileChange, GitError, Oid, RepoReader};
use freekraken_git_cli::{GitCli, Progress, SignatureStatus};
use freekraken_git_gix::GixRepo;
use freekraken_i18n::t_with;
use gpui::{AppContext as _, Context, EventEmitter, SharedString, Task};

use freekraken_git_cli::Rescue;

use crate::ops::{Job, JournalEntry, OpOutcome, OpRecord, Operation, Recorded, RunningOp, run_job};

use crate::filter::{RefFilter, RefKey};
use crate::snapshot::{
    NodeId, RepoSnapshot, SnapshotOptions, build_exact_snapshot, build_snapshot,
};
use crate::watch::{Change, RepoWatcher};

/// Líneas de salida en vivo que se guardan de la operación en curso.
const MAX_OUTPUT_LINES: usize = 200;
/// Firmas que se verifican en cada llamada a `git log`.
const SIGNATURE_BATCH: usize = 20;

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

/// Comparación entre dos commits o entre un commit y el árbol de trabajo
/// (GRAPH-17).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    /// El commit más antiguo de los dos.
    pub base: Oid,
    /// El más nuevo, o [`Oid::ZERO`] para el árbol de trabajo.
    pub target: Oid,
    pub files: Vec<FileChange>,
}

impl Comparison {
    /// Si el lado nuevo es el árbol de trabajo.
    pub fn to_workdir(&self) -> bool {
        self.target.is_zero()
    }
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
    /// Cambiaron solo las filas de los otros worktrees.
    WorktreesChanged,
    SelectionChanged,
    /// Se cargó el detalle del commit seleccionado.
    DetailChanged,
    /// Cambió la rama resaltada al pasar el cursor.
    HighlightChanged,
    /// Empezó una operación de escritura o avanzó su progreso.
    OperationProgress,
    /// Terminó una operación; el resultado está en [`Repository::last_outcome`].
    OperationFinished,
}

/// Mínimo de commits que se cargan al abrir un repo (GRAPH-14).
pub const MIN_COMMIT_LIMIT: usize = 500;

/// Cada cuánto se consulta un repo que no se puede vigilar.
const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(4);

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
    /// Llegaron cambios mientras se calculaba el status: hay que repetirlo
    /// al terminar.
    status_again: bool,
    selected: Option<NodeId>,
    detail: DetailState,
    /// Firma del último commit cuyo detalle se cargó.
    signature: Option<(Oid, SignatureStatus)>,
    detail_task: Option<Task<()>>,
    compare: CompareState,
    compare_partner: Option<Oid>,
    compare_task: Option<Task<()>>,
    /// Commits marcados además del seleccionado (selección múltiple).
    marked: Vec<Oid>,
    /// La selección múltiple es un tramo (Mayús+clic): se compara como
    /// diff combinado aunque sean dos commits.
    marked_range: bool,
    /// Extremo móvil del tramo (Mayús+clic o Mayús+flechas); el otro es el
    /// seleccionado.
    range_end: Option<Oid>,
    last_load_ms: Option<u64>,
    /// Rama cuyos commits se resaltan (nombre de la etiqueta).
    highlight: Option<String>,
    git: GitCli,
    queue: VecDeque<Job>,
    running: Option<RunningOp>,
    op_cancel: Arc<AtomicBool>,
    op_task: Option<Task<()>>,
    /// Firmas ya verificadas de los commits a la vista (GRAPH-19).
    signatures: std::collections::HashMap<Oid, SignatureStatus>,
    signature_queue: Vec<Oid>,
    signature_task: Option<Task<()>>,
    /// Entrada que se está deshaciendo (`true`) o rehaciendo.
    restoring: Option<(JournalEntry, bool)>,
    undo: Vec<JournalEntry>,
    redo: Vec<JournalEntry>,
    last_outcome: Option<OpOutcome>,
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
        Self::with_commit_limit(reader, watch, SnapshotOptions::default().commit_limit, cx)
    }

    /// Como [`Self::new`], cargando al principio `limit` commits (GRAPH-14;
    /// nunca menos de [`MIN_COMMIT_LIMIT`]).
    pub fn with_commit_limit(
        reader: Arc<dyn RepoReader>,
        watch: bool,
        limit: usize,
        cx: &mut Context<Self>,
    ) -> Self {
        let info = reader.info();
        let path = info.workdir.clone().unwrap_or_else(|| info.git_dir.clone());
        let watcher = if watch { Self::watch(&info, cx) } else { None };
        let git = GitCli::new(info.workdir.clone().unwrap_or_else(|| info.git_dir.clone()));
        let mut this = Self {
            reader,
            path,
            snapshot: None,
            state: LoadState::Loading,
            options: SnapshotOptions {
                commit_limit: limit.max(MIN_COMMIT_LIMIT),
                ..SnapshotOptions::default()
            },
            cancel: Arc::new(AtomicBool::new(false)),
            load_task: None,
            status_task: None,
            status_again: false,
            selected: None,
            detail: DetailState::None,
            signature: None,
            detail_task: None,
            compare: CompareState::None,
            compare_partner: None,
            compare_task: None,
            marked: Vec::new(),
            marked_range: false,
            range_end: None,
            last_load_ms: None,
            highlight: None,
            git,
            queue: VecDeque::new(),
            running: None,
            op_cancel: Arc::new(AtomicBool::new(false)),
            op_task: None,
            signatures: std::collections::HashMap::new(),
            signature_queue: Vec::new(),
            signature_task: None,
            restoring: None,
            undo: Vec::new(),
            redo: Vec::new(),
            last_outcome: None,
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
                // Pasa, por ejemplo, en las carpetas de WSL (`\\wsl.localhost`),
                // donde Windows no avisa de cambios: lo que haga allí un agente
                // no se vería hasta refrescar a mano.
                tracing::warn!(%err, "sin vigilancia de cambios del repo: se consulta cada pocos segundos");
                Self::poll_changes(cx);
                None
            }
        }
    }

    /// Sin vigilancia de archivos, consulta el repo cada [`POLL_INTERVAL`]:
    /// si cambiaron las refs recarga todo y, si no, solo el status.
    fn poll_changes(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                let Ok(reader) = this.read_with(cx, |this, _| this.reader.clone()) else {
                    break;
                };
                let refs = cx.background_spawn(async move { reader.refs() }).await;
                let alive = this.update(cx, |this, cx| {
                    let moved = match (&refs, this.snapshot.as_ref()) {
                        (Ok(refs), Some(current)) => *refs != current.refs,
                        _ => false,
                    };
                    if moved && !this.load_task_running() {
                        this.reload(cx);
                    } else {
                        this.refresh_status(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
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

    /// Estado de la firma de `oid`, si ya se verificó.
    pub fn signature(&self, oid: Oid) -> Option<&SignatureStatus> {
        self.signature
            .as_ref()
            .filter(|(of, _)| *of == oid)
            .map(|(_, signature)| signature)
    }

    /// Firma de un commit del grafo, si ya se pidió y se verificó.
    pub fn graph_signature(&self, oid: Oid) -> Option<&SignatureStatus> {
        self.signatures.get(&oid)
    }

    /// Verifica en segundo plano la firma de `oid`, por tandas: cada una
    /// puede llamar a gpg o a ssh.
    pub fn request_signature(&mut self, oid: Oid, cx: &mut Context<Self>) {
        if self.signatures.contains_key(&oid) || self.signature_queue.contains(&oid) {
            return;
        }
        self.signature_queue.push(oid);
        if self.signature_task.is_none() {
            self.verify_signatures(cx);
        }
    }

    fn verify_signatures(&mut self, cx: &mut Context<Self>) {
        let git = self.git.clone();
        self.signature_task = Some(cx.spawn(async move |this, cx| {
            loop {
                // Lo último que se pidió es lo que está a la vista.
                let Ok(batch) = this.update(cx, |this, _| {
                    let from = this.signature_queue.len().saturating_sub(SIGNATURE_BATCH);
                    this.signature_queue[from..].to_vec()
                }) else {
                    return;
                };
                let git = git.clone();
                let wanted = batch.clone();
                let found = cx
                    .background_spawn(async move {
                        if wanted.is_empty() {
                            Vec::new()
                        } else {
                            git.signatures(&wanted).unwrap_or_default()
                        }
                    })
                    .await;
                let more = this.update(cx, |this, cx| {
                    this.signature_queue.retain(|oid| !batch.contains(oid));
                    // Los que git no contestó no se vuelven a pedir.
                    this.signatures
                        .extend(batch.iter().map(|oid| (*oid, SignatureStatus::unsigned())));
                    this.signatures.extend(found);
                    cx.notify();
                    if this.signature_queue.is_empty() {
                        this.signature_task = None;
                        return false;
                    }
                    true
                });
                if !matches!(more, Ok(true)) {
                    return;
                }
            }
        }));
    }

    pub fn detail(&self) -> &DetailState {
        &self.detail
    }

    /// Duración de la última carga completa.
    pub fn comparison(&self) -> &CompareState {
        &self.compare
    }

    /// Segundo commit marcado para comparar con el seleccionado. Es
    /// [`Oid::ZERO`] cuando el otro lado es el árbol de trabajo (el nodo WIP).
    pub fn compare_partner(&self) -> Option<Oid> {
        self.compare_partner
    }

    /// Compara el commit seleccionado con `other`. El más antiguo de los dos
    /// (el que queda más abajo en el grafo) hace de base. Con el WIP
    /// seleccionado, compara `other` con el árbol de trabajo.
    pub fn compare_with(&mut self, other: Oid, cx: &mut Context<Self>) {
        if self.selected == Some(NodeId::Wip) {
            self.compare_with_workdir(other, cx);
            return;
        }
        let Some(NodeId::Commit(selected)) = self.selected else {
            self.select(NodeId::Commit(other), cx);
            return;
        };
        if selected == other {
            self.clear_compare(cx);
            return;
        }
        self.marked = vec![other];
        self.marked_range = false;
        self.compare_selection(cx);
    }

    /// Compara `base` con el árbol de trabajo, como `git diff <base>`
    /// (GRAPH-17). Si no estaba seleccionado ni `base` ni el WIP, selecciona
    /// `base`; el otro lado queda marcado como pareja de la comparación.
    pub fn compare_with_workdir(&mut self, base: Oid, cx: &mut Context<Self>) {
        let partner = if self.selected == Some(NodeId::Wip) {
            base
        } else {
            if self.selected != Some(NodeId::Commit(base)) {
                self.select(NodeId::Commit(base), cx);
            }
            Oid::ZERO
        };
        self.compare_partner = Some(partner);
        self.start_compare(base, Oid::ZERO, false, cx);
    }

    /// Compara dos commits cualesquiera, estén o no en el grafo (la
    /// previsualización de un PR: la base común con la rama destino contra
    /// la punta del PR).
    pub fn compare_range(&mut self, base: Oid, target: Oid, cx: &mut Context<Self>) {
        if self.compare.pair() == Some((base, target)) {
            return;
        }
        self.compare_partner = Some(base);
        self.start_compare(base, target, false, cx);
    }

    /// Calcula la comparación en segundo plano. Con `quiet` (refresco de una
    /// comparación con el árbol de trabajo) no pasa por «cargando».
    fn start_compare(&mut self, base: Oid, target: Oid, quiet: bool, cx: &mut Context<Self>) {
        if !quiet {
            self.compare = CompareState::Loading { base, target };
        }
        let reader = self.reader.clone();
        let task = cx.background_spawn(async move { reader.compare(base, target) });
        self.compare_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.compare.pair() != Some((base, target)) {
                    return;
                }
                let next = match result {
                    Ok(files) => CompareState::Ready(Arc::new(Comparison {
                        base,
                        target,
                        files,
                    })),
                    Err(err) => CompareState::Failed(err.to_string().into()),
                };
                if quiet
                    && let (CompareState::Ready(old), CompareState::Ready(new)) =
                        (&this.compare, &next)
                    && old == new
                {
                    return;
                }
                this.compare = next;
                cx.emit(RepoEvent::DetailChanged);
                cx.notify();
            });
        }));
        if !quiet {
            cx.emit(RepoEvent::SelectionChanged);
            cx.notify();
        }
    }

    /// Recalcula la comparación con el árbol de trabajo tras un cambio en disco.
    fn refresh_workdir_compare(&mut self, cx: &mut Context<Self>) {
        if let CompareState::Ready(c) = &self.compare
            && c.target.is_zero()
        {
            let base = c.base;
            self.start_compare(base, Oid::ZERO, true, cx);
        }
    }

    /// Commits seleccionados (el seleccionado y los marcados con Ctrl+clic
    /// o Mayús+clic), en el orden del grafo: del más nuevo al más antiguo.
    pub fn selection(&self) -> Vec<Oid> {
        let mut all: Vec<Oid> = match self.selected {
            Some(NodeId::Commit(oid)) => vec![oid],
            _ => Vec::new(),
        };
        all.extend(self.marked.iter().copied());
        self.sort_by_row(&mut all);
        all
    }

    /// Si `oid` está marcado en una selección múltiple.
    pub fn is_marked(&self, oid: Oid) -> bool {
        self.marked.contains(&oid)
    }

    /// Ordena commits por su fila en el grafo (los que no están, al final).
    fn sort_by_row(&self, oids: &mut [Oid]) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        oids.sort_by_key(|oid| {
            snapshot
                .items
                .iter()
                .position(|i| i.oid() == Some(*oid))
                .unwrap_or(usize::MAX)
        });
    }

    /// Ctrl+clic: añade `oid` a la selección o lo quita. Con el WIP
    /// seleccionado, compara `oid` con el árbol de trabajo.
    pub fn toggle_marked(&mut self, oid: Oid, cx: &mut Context<Self>) {
        let selected = match self.selected {
            Some(NodeId::Wip) => {
                self.compare_with_workdir(oid, cx);
                return;
            }
            Some(NodeId::Commit(selected)) if self.compare_partner != Some(Oid::ZERO) => selected,
            _ => {
                self.select(NodeId::Commit(oid), cx);
                return;
            }
        };
        self.marked_range = false;
        if oid == selected {
            // Quitar el seleccionado: otro marcado pasa a serlo.
            if self.marked.is_empty() {
                return;
            }
            let mut rest = std::mem::take(&mut self.marked);
            let next = rest.remove(0);
            self.select(NodeId::Commit(next), cx);
            self.marked = rest;
        } else if let Some(at) = self.marked.iter().position(|m| *m == oid) {
            self.marked.remove(at);
        } else {
            self.marked.push(oid);
        }
        self.compare_selection(cx);
    }

    /// Mayús+clic: selecciona el tramo de commits entre el seleccionado y
    /// `oid` y muestra su diff combinado.
    pub fn select_range(&mut self, oid: Oid, cx: &mut Context<Self>) {
        let (Some(NodeId::Commit(anchor)), Some(snapshot)) = (self.selected, self.snapshot.clone())
        else {
            self.select(NodeId::Commit(oid), cx);
            return;
        };
        let row = |oid: Oid| snapshot.items.iter().position(|i| i.oid() == Some(oid));
        let (Some(a), Some(b)) = (row(anchor), row(oid)) else {
            return;
        };
        let (from, to) = (a.min(b), a.max(b));
        self.marked = snapshot.items[from..=to]
            .iter()
            .filter_map(|item| match item {
                crate::GraphItem::Commit(c) if c.oid != anchor => Some(c.oid),
                _ => None,
            })
            .collect();
        self.marked_range = true;
        self.range_end = Some(oid);
        self.compare_selection(cx);
    }

    /// Fila a la vista de la selección: el extremo móvil del tramo o, si
    /// no hay tramo, la seleccionada.
    pub fn selection_cursor(&self) -> Option<NodeId> {
        match self.range_end {
            Some(end) if self.marked_range && !self.marked.is_empty() => Some(NodeId::Commit(end)),
            _ => self.selected,
        }
    }

    /// Mayús+flechas: mueve el extremo del tramo seleccionado `delta` filas
    /// (saltando las que no son commits). Si vuelve al seleccionado, queda
    /// solo él. Sin un commit seleccionado, mueve la selección.
    pub fn extend_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let Some(NodeId::Commit(anchor)) = self.selected else {
            self.select_relative(delta, cx);
            return;
        };
        let cursor = match self.selection_cursor() {
            Some(NodeId::Commit(oid)) => oid,
            _ => anchor,
        };
        let is_commit = |item: &crate::GraphItem, oid: Oid| matches!(item, crate::GraphItem::Commit(c) if c.oid == oid);
        let Some(mut row) = snapshot.items.iter().position(|i| is_commit(i, cursor)) else {
            return;
        };
        loop {
            let Some(next) = row
                .checked_add_signed(delta)
                .filter(|n| *n < snapshot.items.len())
            else {
                return;
            };
            row = next;
            if let crate::GraphItem::Commit(c) = &snapshot.items[row] {
                if c.oid == anchor {
                    self.range_end = None;
                    self.clear_compare(cx);
                } else {
                    self.select_range(c.oid, cx);
                }
                return;
            }
        }
    }

    /// Compara lo seleccionado: dos commits marcados uno a uno, entre sí;
    /// un tramo o más de dos, el diff combinado desde el padre del más
    /// antiguo hasta el más nuevo.
    fn compare_selection(&mut self, cx: &mut Context<Self>) {
        let all = self.selection();
        let (Some(&newest), Some(&oldest)) = (all.first(), all.last()) else {
            return;
        };
        if all.len() < 2 {
            self.marked.clear();
            self.clear_compare(cx);
            return;
        }
        let base = if all.len() == 2 && !self.marked_range {
            oldest
        } else {
            // En la raíz no hay padre: se compara desde ella.
            self.snapshot
                .as_ref()
                .and_then(|s| {
                    s.items.iter().find_map(|item| match item {
                        crate::GraphItem::Commit(c) if c.oid == oldest => {
                            c.parents.first().copied()
                        }
                        _ => None,
                    })
                })
                .unwrap_or(oldest)
        };
        self.compare_partner = Some(oldest);
        if self.compare.pair() == Some((base, newest)) {
            cx.emit(RepoEvent::SelectionChanged);
            cx.notify();
            return;
        }
        self.start_compare(base, newest, false, cx);
    }

    /// Vuelve al detalle de un solo commit.
    pub fn clear_compare(&mut self, cx: &mut Context<Self>) {
        self.marked.clear();
        self.marked_range = false;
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

    /// Rama fijada en el carril 0 (GRAPH-12).
    pub fn pinned(&self) -> Option<&RefKey> {
        self.options.pinned.as_ref()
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

    /// Archivos con cambios de cada worktree: los de los otros se ven como
    /// filas del grafo (GRAPH-07).
    pub fn set_worktree_changes(&mut self, changes: Vec<(PathBuf, usize)>, cx: &mut Context<Self>) {
        if self.options.worktree_changes == changes {
            return;
        }
        self.options.worktree_changes = changes;
        if let Some(snapshot) = &self.snapshot {
            self.snapshot = Some(Arc::new(
                snapshot.with_worktrees(&self.options.worktree_changes),
            ));
            cx.emit(RepoEvent::WorktreesChanged);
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
        let task = {
            let (reader, options, cancel) = (reader.clone(), options.clone(), cancel.clone());
            cx.background_spawn(async move { build_snapshot(reader.as_ref(), &options, &cancel) })
        };
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let approximate = matches!(&result, Ok(s) if s.approximate);
            let _ = this.update(cx, |this, cx| this.apply_snapshot(result, started, cx));
            if !approximate {
                return;
            }
            // La primera página salió por fecha: se pinta ya y el orden
            // exacto llega cuando termina el recorrido completo.
            let exact = cx
                .background_spawn(async move {
                    build_exact_snapshot(reader.as_ref(), &options, &cancel)
                })
                .await;
            if exact.is_ok() {
                let _ = this.update(cx, |this, cx| this.apply_snapshot(exact, started, cx));
            }
        }));
    }

    fn apply_snapshot(
        &mut self,
        result: Result<RepoSnapshot, GitError>,
        started: Instant,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(snapshot) => {
                // Lo que cuenta es lo que tardó en pintarse la primera
                // página, no el orden exacto que llega después.
                if snapshot.approximate || !self.was_approximate() {
                    self.last_load_ms =
                        Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
                }
                self.snapshot = Some(Arc::new(snapshot));
                self.state = LoadState::Ready;
                self.status_task = None;
                self.status_again = false;
            }
            Err(GitError::Cancelled) => return,
            Err(err) => {
                tracing::error!(%err, "no se pudo leer el repo");
                self.state = LoadState::Failed(err.to_string().into());
            }
        }
        self.refresh_workdir_compare(cx);
        cx.emit(RepoEvent::SnapshotChanged);
        cx.notify();
    }

    /// El snapshot actual es una primera página aproximada.
    fn was_approximate(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|s| s.approximate)
    }

    /// Recalcula solo el status (cambios en el árbol de trabajo).
    pub fn refresh_status(&mut self, cx: &mut Context<Self>) {
        if self.snapshot.is_none() || self.load_task_running() {
            return;
        }
        // En árboles enormes que cambian sin parar (una carpeta personal),
        // empezar de nuevo con cada cambio no dejaría terminar nunca: se
        // espera al status en curso y luego se repite una sola vez.
        if self.status_task.is_some() {
            self.status_again = true;
            return;
        }
        let reader = self.reader.clone();
        let cancel = self.cancel.clone();
        let task = cx.background_spawn(async move { reader.working_status(&cancel) });
        self.status_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.status_task = None;
                if std::mem::take(&mut this.status_again) {
                    this.refresh_status(cx);
                }
                let Ok(working) = result else { return };
                // El contenido pudo cambiar sin que cambie el status.
                this.refresh_workdir_compare(cx);
                let Some(current) = this.snapshot.as_ref() else {
                    return;
                };
                if *current.working == working {
                    return;
                }
                this.snapshot = Some(Arc::new(current.with_working(Arc::new(working))));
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

    /// Commits que se cargan al principio (`usize::MAX` tras «mostrar todo»).
    pub fn commit_limit(&self) -> usize {
        self.options.commit_limit
    }

    /// Cambia los commits que se cargan al principio y recarga. No deshace
    /// «mostrar todo».
    pub fn set_commit_limit(&mut self, limit: usize, cx: &mut Context<Self>) {
        let limit = limit.max(MIN_COMMIT_LIMIT);
        if self.options.commit_limit == usize::MAX || self.options.commit_limit == limit {
            return;
        }
        self.options.commit_limit = limit;
        self.reload(cx);
    }

    /// Carga todo el historial (GRAPH-14 «mostrar todos»).
    pub fn load_all(&mut self, cx: &mut Context<Self>) {
        self.options.commit_limit = usize::MAX;
        self.reload(cx);
    }

    /// Ajusta el ejecutor de `git` (entorno de askpass, identidad en tests…).
    pub fn configure_git(&mut self, configure: impl FnOnce(GitCli) -> GitCli) {
        self.git = configure(self.git.clone());
    }

    pub fn git(&self) -> &GitCli {
        &self.git
    }

    /// Operación en curso, con su progreso.
    pub fn running(&self) -> Option<&RunningOp> {
        self.running.as_ref()
    }

    /// Operaciones esperando turno.
    pub fn queued(&self) -> usize {
        self.queue.len()
    }

    pub fn last_outcome(&self) -> Option<&OpOutcome> {
        self.last_outcome.as_ref()
    }

    /// Texto de lo que desharía «Deshacer».
    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|e| e.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|e| e.label.as_str())
    }

    /// Encola una operación de escritura.
    pub fn run(&mut self, op: Operation, cx: &mut Context<Self>) {
        self.queue.push_back(Job::Run(op));
        self.pump(cx);
    }

    /// Deshace la última operación del diario.
    pub fn undo(&mut self, cx: &mut Context<Self>) {
        self.restore(true, cx);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.restore(false, cx);
    }

    fn restore(&mut self, undo: bool, cx: &mut Context<Self>) {
        if self.restoring.is_some() {
            return;
        }
        let stack = if undo { &mut self.undo } else { &mut self.redo };
        let Some(entry) = stack.pop() else { return };
        let (key, from, to) = if undo {
            ("ops.undo", entry.after.clone(), entry.before.clone())
        } else {
            ("ops.redo", entry.before.clone(), entry.after.clone())
        };
        let label = t_with(key, &[("name", &entry.label)]);
        // Deshacer una tarea creada la quita; deshacer una descartada la recrea.
        let worktree = entry.worktree.clone().map(|wt| {
            let present = wt.created != undo;
            (wt, present)
        });
        let rescue = entry.rescue.clone().map(|rescue| Box::new((rescue, undo)));
        self.restoring = Some((entry, undo));
        self.queue.push_back(Job::Restore {
            label,
            from,
            to,
            worktree,
            rescue,
        });
        self.pump(cx);
    }

    /// Pide cancelar la operación de red en curso.
    pub fn cancel_operation(&self) {
        self.op_cancel.store(true, Ordering::Relaxed);
    }

    fn pump(&mut self, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        let Some(job) = self.queue.pop_front() else {
            return;
        };
        self.running = Some(RunningOp {
            label: job.label(),
            progress: None,
            network: job.is_network(),
            cancelable: job.is_cancelable(),
            overall: None,
            output: Vec::new(),
        });
        let mut overall = freekraken_git_cli::OverallProgress::new(job.progress_kind());
        let cancel = Arc::new(AtomicBool::new(false));
        self.op_cancel = cancel.clone();
        let git = self.git.clone();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Progress>();
        let task = cx.background_spawn(async move {
            let mut send = |progress| {
                let _ = tx.unbounded_send(progress);
            };
            let outcome = run_job(&job, &git, &cancel, &mut send);
            // Un fallo que deja conflictos no es un error para el usuario:
            // toca resolverlos. Sin conflictos (un paso vacío, un hook…), sí.
            let conflicts = outcome.0.is_err() && git.has_conflicts().unwrap_or(true);
            (job, outcome, conflicts)
        });
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(progress) = rx.next().await {
                let alive = this.update(cx, |this, cx| {
                    if let Some(running) = &mut this.running {
                        if let Some(line) = progress.output {
                            // Salida en vivo: se guardan las últimas líneas.
                            if running.output.len() >= MAX_OUTPUT_LINES {
                                running.output.remove(0);
                            }
                            running.output.push(line);
                        } else {
                            running.overall = Some(overall.update(&progress));
                            running.progress = Some(progress);
                        }
                        cx.emit(RepoEvent::OperationProgress);
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        self.op_task = Some(cx.spawn(async move |this, cx| {
            let (job, (result, recorded, record), conflicts) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.finish_job(&job, (result, recorded, record), conflicts, cx);
            });
        }));
        cx.emit(RepoEvent::OperationProgress);
        cx.notify();
    }

    fn finish_job(
        &mut self,
        job: &Job,
        (result, recorded, record): (
            freekraken_git::Result<freekraken_git_cli::CmdOutput>,
            Option<Recorded>,
            OpRecord,
        ),
        conflicts: bool,
        cx: &mut Context<Self>,
    ) {
        self.running = None;
        self.op_task = None;
        let ok = result.is_ok();
        let label = job.label();
        let kind = match job {
            Job::Run(op) => op.kind(),
            Job::Restore { .. } => "restore",
        };
        let mut restored_message = None;
        match job {
            Job::Run(op) => {
                if let Some(recorded) = recorded {
                    self.undo.push(JournalEntry {
                        label: label.clone(),
                        before: recorded.before,
                        after: recorded.after,
                        rescue: recorded.rescue,
                        message: match op {
                            Operation::Commit(options) if !options.amend => {
                                Some(options.message.clone())
                            }
                            _ => None,
                        },
                        worktree: op.task_worktree(),
                    });
                    self.redo.clear();
                }
            }
            Job::Restore { .. } => {
                if let Some((entry, undo)) = self.restoring.take() {
                    if !ok {
                        // Sin red, deshacer en el remoto se puede reintentar.
                        if entry.rescue.as_ref().is_some_and(Rescue::is_network) {
                            let stack = if undo { &mut self.undo } else { &mut self.redo };
                            stack.push(entry);
                        }
                    } else if undo {
                        restored_message.clone_from(&entry.message);
                        self.redo.push(entry);
                    } else {
                        self.undo.push(entry);
                    }
                }
            }
        }
        let stopped = !ok
            && conflicts
            && matches!(job, Job::Run(op) if op.journaled() || matches!(op, Operation::Continue(_) | Operation::ContinueEdit | Operation::Skip(_)))
            && self
                .snapshot
                .as_ref()
                .and_then(|s| freekraken_git::InProgress::detect(&s.info.git_dir))
                .is_some();
        self.last_outcome = Some(OpOutcome {
            stopped,
            restored_message,
            record,
            label,
            op: match job {
                Job::Run(op) => Some(op.clone()),
                Job::Restore { .. } => None,
            },
            kind,
            result: result
                .map(|out| out.combined())
                .map_err(|err| err.to_string()),
        });
        cx.emit(RepoEvent::OperationFinished);
        self.reload(cx);
        self.pump(cx);
        cx.notify();
    }

    /// Fija una rama a la izquierda (o la suelta con `None`).
    pub fn set_pinned(&mut self, pinned: Option<RefKey>, cx: &mut Context<Self>) {
        if self.options.pinned != pinned {
            self.options.pinned = pinned;
            self.reload(cx);
        }
    }

    /// Selecciona una fila y carga el detalle si es un commit.
    pub fn select(&mut self, node: NodeId, cx: &mut Context<Self>) {
        if self.selected == Some(node) && self.compare_partner.is_none() && self.marked.is_empty() {
            return;
        }
        self.marked.clear();
        self.marked_range = false;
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
        let git = self.git.clone();
        let task = cx.background_spawn(async move { reader.commit_detail(oid) });
        self.detail_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let wanted = this
                .update(cx, |this, cx| {
                    if this.selected != Some(NodeId::Commit(oid)) {
                        return false;
                    }
                    this.detail = match result {
                        Ok(detail) => DetailState::Ready(Arc::new(detail)),
                        Err(err) => DetailState::Failed(err.to_string().into()),
                    };
                    cx.emit(RepoEvent::DetailChanged);
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !wanted {
                return;
            }
            // La firma va aparte: verificarla puede llamar a gpg o ssh.
            let signature = cx
                .background_spawn(async move { git.signature(oid).ok() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(signature) = signature {
                    this.signature = Some((oid, signature));
                    cx.notify();
                }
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

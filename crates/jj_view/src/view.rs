//! Entidad GPUI de la vista jj.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use freekraken_diff_view::{ConflictView, DiffTarget, DiffView, DiffViewEvent, status_color};
use freekraken_git::RepoReader;
use freekraken_graph::Row;
use freekraken_graph_view::format::{full_date, relative_time};
use freekraken_i18n::{t, t_count, t_with};
use freekraken_jj_cli::{
    Change, ChangedFile, JjBackend, JjCommand, JjSnapshot, OpEntry, RebaseMode,
    combine_descriptions,
};
use freekraken_settings::DiffSettings;
use freekraken_ui::ButtonHint as _;
use freekraken_ui::{IconName, lane_color};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::checkbox::Checkbox;
use gpui::component::input::{Input, InputState, Textarea, TextareaState};
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, BorderStyle, Bounds, Context, Entity, EventEmitter, FocusHandle,
    Focusable, Hsla, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    PathBuilder, Pixels, Render, ScrollStrategy, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, UniformListScrollHandle, Window, canvas, div, fill, outline,
    point, px, size, uniform_list,
};

use crate::rows::{ChangeRow, layout_changes, undo_label};

mod parts;

use crate::{CloseDiff, JJ_CONTEXT, SelectNext, SelectPrevious};
use parts::{Conflicts, SplitDiff, TextPanel};

/// Changes que se piden a `jj log` (el revset por defecto ya es acotado).
const LOG_LIMIT: usize = 500;
const ROW_HEIGHT: f32 = 30.0;
const LANE_WIDTH: f32 = 14.0;
const GRAPH_PAD: f32 = 6.0;
const NODE: f32 = 9.0;
/// Diámetro del anillo del working copy.
const RING: f32 = NODE + 3.0;
const DETAIL_WIDTH: f32 = 420.0;
const OP_LOG_HEIGHT: f32 = 220.0;

/// Eventos para el workspace.
#[derive(Debug, Clone, PartialEq)]
pub enum JjViewEvent {
    /// El usuario quiere volver a la vista Git del repo.
    Close,
    /// Terminó una mutación: el workspace la anota en el Activity Log y
    /// recarga la vista Git (jj exporta sus cambios a las refs de Git).
    OperationFinished {
        label: String,
        result: Result<String, String>,
    },
    /// El usuario cambió una preferencia desde la barra del diff: el
    /// workspace la guarda y la pasa al resto de vistas.
    DiffSettingsChanged(DiffSettings),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LoadState {
    Loading,
    Ready,
    Failed(SharedString),
}

enum Files {
    None,
    Loading,
    Ready(Arc<Vec<ChangedFile>>),
    Failed(SharedString),
}

/// Qué cambia en la vista al terminar una operación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JobKind {
    Undo,
    Redo,
    Other,
}

type Job = Box<dyn FnOnce(&dyn JjBackend) -> freekraken_jj_cli::Result<String> + Send>;

/// Operación que espera confirmación del usuario.
struct Pending {
    message: SharedString,
    command: JjCommand,
}

/// Vista Jujutsu de un repo colocado.
pub struct JjView {
    backend: Arc<dyn JjBackend>,
    /// Lector Git del repo colocado (diffs y blobs del split por líneas).
    reader: Arc<dyn RepoReader>,
    state: LoadState,
    snapshot: Arc<JjSnapshot>,
    rows: Arc<Vec<ChangeRow>>,
    /// Change elegido (por su id, que sobrevive a las reescrituras).
    selected: Option<String>,
    files: Files,
    /// Commit cuyos archivos se muestran.
    files_commit: Option<String>,
    /// Archivos marcados para separarlos con «Split».
    split_paths: BTreeSet<String>,
    /// Líneas marcadas por archivo (split por bloques o líneas): índices en
    /// las líneas del diff completo del archivo.
    split_lines: BTreeMap<String, BTreeSet<usize>>,
    /// Archivos desplegados para elegir bloques o líneas.
    split_expanded: BTreeSet<String>,
    /// Diffs con contexto completo de los archivos desplegados.
    split_diffs: HashMap<String, SplitDiff>,
    split_tasks: Vec<Task<()>>,
    /// Padre contra el que se compara un merge; `None`, los padres
    /// combinados (como `jj diff`).
    compare_parent: Option<String>,
    /// Padre con el que se cargaron los archivos.
    files_compare: Option<String>,
    /// Conflictos del change elegido.
    conflicts: Conflicts,
    conflicts_task: Option<Task<()>>,
    /// Texto de jj (un conflicto o el diff de un merge) en lugar del
    /// detalle.
    text: Option<TextPanel>,
    text_task: Option<Task<()>>,
    /// Herramienta de conflictos a tres vías (ocupa el centro de la vista).
    conflict: Entity<ConflictView>,
    /// Change (revset) del conflicto abierto en la herramienta.
    conflict_revision: Option<String>,
    conflict_task: Option<Task<()>>,
    /// Ruta cuya resolución se está guardando: al terminar bien se cierra
    /// la herramienta; si falla, sigue abierta con lo editado.
    saving_conflict: Option<String>,
    diff: Entity<DiffView>,
    pub(crate) description: Entity<TextareaState>,
    /// Descripción cargada en la caja: si el usuario no la tocó, se
    /// actualiza cuando cambia en el repo.
    loaded_description: String,
    bookmark: Entity<InputState>,
    destination: Entity<InputState>,
    split_message: Entity<InputState>,
    placeholder_locale: String,
    show_ops: bool,
    selected_op: Option<String>,
    running: Option<SharedString>,
    error: Option<SharedString>,
    confirm: Option<Pending>,
    /// La última operación propia fue un «Deshacer» (o un «Rehacer»).
    redo_available: bool,
    focus_handle: FocusHandle,
    scroll: UniformListScrollHandle,
    op_scroll: UniformListScrollHandle,
    load_task: Option<Task<()>>,
    reload_again: bool,
    files_task: Option<Task<()>>,
    op_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<JjViewEvent> for JjView {}

impl Focusable for JjView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl JjView {
    pub fn new(
        backend: Arc<dyn JjBackend>,
        reader: Arc<dyn RepoReader>,
        settings: DiffSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let diff = cx.new(|cx| {
            DiffView::new(reader.clone(), settings, cx)
                .without_history_button()
                .without_autofocus()
        });
        let description = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(t("jj.description_placeholder"))
                .auto_grow(3, 10)
        });
        let input = |key: &str, window: &mut Window, cx: &mut Context<Self>| {
            let text = t(key);
            cx.new(|cx| InputState::new(window, cx).placeholder(text))
        };
        let bookmark = input("jj.bookmark_placeholder", window, cx);
        let destination = input("jj.destination_placeholder", window, cx);
        let split_message = input("jj.split_placeholder", window, cx);
        let conflict = cx.new(|cx| ConflictView::new(window, cx).without_index_actions());
        let subscriptions = vec![
            cx.observe(&diff, |_, _, cx| cx.notify()),
            cx.observe(&conflict, |_, _, cx| cx.notify()),
            cx.subscribe_in(&conflict, window, |this, _, event, window, cx| {
                this.on_conflict_event(event, window, cx);
            }),
            cx.subscribe(&diff, |_, _, event: &DiffViewEvent, cx| {
                if let DiffViewEvent::SettingsChanged(settings) = event {
                    cx.emit(JjViewEvent::DiffSettingsChanged(settings.clone()));
                }
            }),
        ];
        let mut view = Self {
            backend,
            reader,
            state: LoadState::Loading,
            snapshot: Arc::default(),
            rows: Arc::default(),
            selected: None,
            files: Files::None,
            files_commit: None,
            split_paths: BTreeSet::new(),
            split_lines: BTreeMap::new(),
            split_expanded: BTreeSet::new(),
            split_diffs: HashMap::new(),
            split_tasks: Vec::new(),
            compare_parent: None,
            files_compare: None,
            conflicts: Conflicts::None,
            conflicts_task: None,
            text: None,
            text_task: None,
            conflict,
            conflict_revision: None,
            conflict_task: None,
            saving_conflict: None,
            diff,
            description,
            loaded_description: String::new(),
            bookmark,
            destination,
            split_message,
            placeholder_locale: freekraken_i18n::locale(),
            show_ops: true,
            selected_op: None,
            running: None,
            error: None,
            confirm: None,
            redo_available: false,
            focus_handle: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            op_scroll: UniformListScrollHandle::new(),
            load_task: None,
            reload_again: false,
            files_task: None,
            op_task: None,
            _subscriptions: subscriptions,
        };
        view.refresh(window, cx);
        view
    }

    pub fn snapshot(&self) -> &JjSnapshot {
        &self.snapshot
    }

    pub fn is_loading(&self) -> bool {
        self.state == LoadState::Loading
    }

    /// Error de la última carga u operación.
    pub fn error(&self) -> Option<&SharedString> {
        match &self.state {
            LoadState::Failed(err) => Some(err),
            _ => self.error.as_ref(),
        }
    }

    /// Operación en curso.
    pub fn running(&self) -> Option<&SharedString> {
        self.running.as_ref()
    }

    pub fn selected_change(&self) -> Option<&Change> {
        let id = self.selected.as_deref()?;
        self.snapshot.changes.iter().find(|c| c.change_id == id)
    }

    /// Archivos del change elegido, si ya se cargaron.
    pub fn files(&self) -> Option<&[ChangedFile]> {
        match &self.files {
            Files::Ready(files) => Some(files),
            _ => None,
        }
    }

    pub fn diff(&self) -> &Entity<DiffView> {
        &self.diff
    }

    /// Aplica preferencias del diff que cambiaron fuera de la vista.
    pub fn set_diff_settings(&mut self, settings: DiffSettings, cx: &mut Context<Self>) {
        self.diff
            .update(cx, |diff, cx| diff.set_settings(settings, cx));
    }

    /// Texto de lo que desharía «Deshacer» (la operación actual de jj).
    pub fn undo_label(&self) -> Option<&str> {
        undo_label(&self.snapshot.operations)
    }

    /// Hay algo que rehacer tras un «Deshacer» de esta vista.
    pub fn redo_available(&self) -> bool {
        self.redo_available
    }

    /// Vuelve a leer changes, operation log y bookmarks. Si ya hay una
    /// lectura en curso, se repite al terminar.
    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.load_task.is_some() {
            self.reload_again = true;
            return;
        }
        let backend = self.backend.clone();
        let task = cx.background_spawn(async move { backend.snapshot(None, LOG_LIMIT) });
        self.load_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.load_task = None;
                match result {
                    Ok(snapshot) => this.apply_snapshot(snapshot, window, cx),
                    Err(err) => {
                        tracing::warn!(%err, "no se pudo leer el repo jj");
                        this.state = LoadState::Failed(err.to_string().into());
                    }
                }
                if std::mem::take(&mut this.reload_again) {
                    this.refresh(window, cx);
                }
                cx.notify();
            });
        }));
    }

    fn apply_snapshot(
        &mut self,
        snapshot: JjSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rows = Arc::new(layout_changes(&snapshot.changes));
        self.snapshot = Arc::new(snapshot);
        self.state = LoadState::Ready;
        if self
            .selected_op
            .as_ref()
            .is_some_and(|id| !self.snapshot.operations.iter().any(|op| &op.id == id))
        {
            self.selected_op = None;
        }
        let keep = self.selected_change().map(|c| c.change_id.clone());
        let target = keep.or_else(|| {
            self.snapshot
                .working_copy()
                .or_else(|| self.snapshot.changes.first())
                .map(|c| c.change_id.clone())
        });
        match target {
            Some(id) if Some(&id) == self.selected.as_ref() => self.sync_selected(window, cx),
            Some(id) => self.select(&id, window, cx),
            None => {
                self.selected = None;
                self.files = Files::None;
                self.files_commit = None;
            }
        }
    }

    /// El change elegido sigue ahí pero pudo reescribirse: nueva
    /// descripción o nuevo commit.
    fn sync_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(change) = self.selected_change().cloned() else {
            return;
        };
        let current = self.description.read(cx).value().to_string();
        let description = change.description.trim_end().to_owned();
        if current == self.loaded_description && description != self.loaded_description {
            self.set_description(&description, window, cx);
        }
        if self.files_commit.as_deref() != Some(change.commit_id.as_str()) {
            if self
                .compare_parent
                .as_ref()
                .is_some_and(|p| !change.parents.contains(p))
            {
                self.compare_parent = None;
            }
            self.reset_split_lines();
            self.text = None;
            self.load_files(&change.commit_id, cx);
            self.load_conflicts(&change, cx);
            self.diff.update(cx, DiffView::close);
        }
    }

    fn set_description(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        text.clone_into(&mut self.loaded_description);
        let text = text.to_owned();
        self.description
            .update(cx, |state, cx| state.set_value(text, window, cx));
    }

    /// Elige el change `change_id`.
    pub fn select(&mut self, change_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self
            .snapshot
            .changes
            .iter()
            .position(|c| c.change_id == change_id)
        else {
            return;
        };
        let change = self.snapshot.changes[ix].clone();
        if self.selected.as_ref() != Some(&change.change_id) {
            self.close_conflict(cx);
        }
        self.selected = Some(change.change_id.clone());
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        self.set_description(change.description.trim_end(), window, cx);
        self.split_paths.clear();
        self.reset_split_lines();
        self.compare_parent = None;
        self.text = None;
        self.diff.update(cx, DiffView::close);
        self.load_files(&change.commit_id, cx);
        self.load_conflicts(&change, cx);
        cx.notify();
    }

    fn selected_index(&self) -> Option<usize> {
        let id = self.selected.as_deref()?;
        self.snapshot.changes.iter().position(|c| c.change_id == id)
    }

    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.snapshot.changes.len();
        if len == 0 {
            return;
        }
        let next = self
            .selected_index()
            .map_or(0, |ix| ix.saturating_add_signed(delta).min(len - 1));
        let id = self.snapshot.changes[next].change_id.clone();
        self.select(&id, window, cx);
        window.focus(&self.focus_handle, cx);
    }

    fn load_files(&mut self, commit_id: &str, cx: &mut Context<Self>) {
        self.files = Files::Loading;
        self.files_commit = Some(commit_id.to_owned());
        self.files_compare.clone_from(&self.compare_parent);
        let backend = self.backend.clone();
        let commit = commit_id.to_owned();
        let compare = self.compare_parent.clone();
        let task = cx.background_spawn(async move {
            match compare {
                Some(parent) => backend.changed_files_between(&parent, &commit),
                None => backend.changed_files(&commit),
            }
        });
        let commit = commit_id.to_owned();
        let compare = self.compare_parent.clone();
        self.files_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.files_commit.as_deref() != Some(commit.as_str())
                    || this.files_compare != compare
                {
                    return;
                }
                this.files = match result {
                    Ok(files) => Files::Ready(Arc::new(files)),
                    Err(err) => Files::Failed(err.to_string().into()),
                };
                cx.notify();
            });
        }));
    }

    /// Muestra el diff de `path` en el change elegido. En un merge comparado
    /// con sus padres combinados, el diff lo calcula jj y se ve como texto.
    pub fn open_diff(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(change) = self.selected_change() else {
            return;
        };
        if change.parents.len() > 1 && self.compare_parent.is_none() {
            let revision = change.revset().to_owned();
            self.open_text(parts::TextKind::Patch, revision, path.to_owned(), cx);
            return;
        }
        let Some(commit) = change.oid() else {
            return;
        };
        let base = self.compare_parent.as_deref().and_then(|p| p.parse().ok());
        let files: Arc<[PathBuf]> = self
            .files()
            .unwrap_or_default()
            .iter()
            .map(|f| PathBuf::from(&f.path))
            .collect();
        self.text = None;
        let target = DiffTarget {
            commit,
            base,
            path: PathBuf::from(path),
            files,
            wip: None,
        };
        self.diff
            .update(cx, |diff, cx| diff.open(target, window, cx));
        cx.notify();
    }

    fn close_diff(&mut self, cx: &mut Context<Self>) {
        if self.text.take().is_some() {
            cx.notify();
            return;
        }
        self.diff.update(cx, DiffView::close);
    }

    // --- Operaciones -----------------------------------------------------

    /// Ejecuta una mutación (una a la vez) y luego vuelve a leer el repo.
    pub fn run(&mut self, command: JjCommand, window: &mut Window, cx: &mut Context<Self>) {
        let kind = match command {
            JjCommand::Undo => JobKind::Undo,
            JjCommand::Redo => JobKind::Redo,
            _ => JobKind::Other,
        };
        let label = t(command.label_key());
        self.run_job(
            label,
            kind,
            Box::new(move |backend| backend.execute(&command)),
            window,
            cx,
        );
    }

    fn run_job(
        &mut self,
        label: String,
        kind: JobKind,
        job: Job,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.running.is_some() {
            return;
        }
        self.running = Some(label.clone().into());
        self.error = None;
        self.confirm = None;
        let backend = self.backend.clone();
        let task = cx.background_spawn(async move { job(backend.as_ref()) });
        self.op_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_job(label, kind, result, window, cx);
            });
        }));
        cx.notify();
    }

    fn finish_job(
        &mut self,
        label: String,
        kind: JobKind,
        result: freekraken_jj_cli::Result<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.running = None;
        let result = result.map_err(|err| err.to_string());
        if self.saving_conflict.take().is_some() && result.is_ok() {
            self.close_conflict(cx);
        }
        match (&result, kind) {
            (Err(err), _) => self.error = Some(err.clone().into()),
            (Ok(_), JobKind::Undo | JobKind::Redo) => self.redo_available = true,
            (Ok(_), JobKind::Other) => self.redo_available = false,
        }
        cx.emit(JjViewEvent::OperationFinished { label, result });
        self.refresh(window, cx);
        cx.notify();
    }

    /// Pide confirmación antes de una operación destructiva.
    fn ask(&mut self, message: String, command: JjCommand, cx: &mut Context<Self>) {
        self.confirm = Some(Pending {
            message: message.into(),
            command,
        });
        cx.notify();
    }

    pub fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.undo_label().is_some() {
            self.run(JjCommand::Undo, window, cx);
        }
    }

    pub fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run(JjCommand::Redo, window, cx);
    }

    /// Cambio vacío encima del change elegido (o de `@`).
    pub fn new_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parents = self
            .selected_change()
            .map_or_default(|c| vec![c.revset().to_owned()]);
        self.run(
            JjCommand::New {
                parents,
                message: None,
            },
            window,
            cx,
        );
    }

    pub fn edit_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(change) = self.selected_change() {
            let revision = change.revset().to_owned();
            self.run(JjCommand::Edit { revision }, window, cx);
        }
    }

    pub fn describe_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(change) = self.selected_change() else {
            return;
        };
        let revision = change.revset().to_owned();
        let message = self.description.read(cx).value().trim_end().to_owned();
        self.run(JjCommand::Describe { revision, message }, window, cx);
    }

    /// Squash del change elegido en su padre o en el destino. Las dos
    /// descripciones se juntan aquí para que jj no abra un editor.
    pub fn squash_selected(
        &mut self,
        into_destination: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(change) = self.selected_change() else {
            return;
        };
        let into = if into_destination {
            let Some(destination) = self.destination_revset(cx) else {
                return;
            };
            Some(destination)
        } else {
            None
        };
        let from = change.revset().to_owned();
        let from_description = change.description.clone();
        let command_label = JjCommand::Squash {
            from: String::new(),
            into: None,
            message: None,
        }
        .label_key();
        let job: Job = Box::new(move |backend| {
            let target = into.clone().unwrap_or_else(|| format!("{from}-"));
            let into_description = backend.description(&target)?;
            let message = combine_descriptions(&into_description, &from_description);
            backend.execute(&JjCommand::Squash {
                from,
                into,
                message: Some(message),
            })
        });
        self.run_job(t(command_label), JobKind::Other, job, window, cx);
    }

    pub fn abandon_selected(&mut self, cx: &mut Context<Self>) {
        let Some(change) = self.selected_change() else {
            return;
        };
        let message = t_with("jj.confirm_abandon", &[("id", &change.short_id)]);
        let revision = change.revset().to_owned();
        self.ask(message, JjCommand::Abandon { revision }, cx);
    }

    fn destination_revset(&self, cx: &gpui::App) -> Option<String> {
        let value = self.destination.read(cx).value().trim().to_owned();
        (!value.is_empty()).then_some(value)
    }

    /// Usa el change `ix` de la lista como destino (clic derecho).
    fn set_destination(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(change) = self.snapshot.changes.get(ix) else {
            return;
        };
        let value = change.short_id.clone();
        self.destination
            .update(cx, |state, cx| state.set_value(value, window, cx));
        cx.notify();
    }

    pub fn rebase_selected(
        &mut self,
        mode: RebaseMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(change), Some(onto)) = (self.selected_change(), self.destination_revset(cx))
        else {
            return;
        };
        let revision = change.revset().to_owned();
        self.run(
            JjCommand::Rebase {
                revision,
                onto,
                mode,
            },
            window,
            cx,
        );
    }

    pub fn split_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.split_lines.is_empty() {
            self.split_partial(window, cx);
            return;
        }
        let Some(change) = self.selected_change() else {
            return;
        };
        if self.split_paths.is_empty() {
            return;
        }
        let revision = change.revset().to_owned();
        // `jj split` no sabe de renombrados: el origen va con el archivo.
        let mut paths: Vec<String> = self.split_paths.iter().cloned().collect();
        if let Some(files) = self.files() {
            paths.extend(
                files
                    .iter()
                    .filter(|f| {
                        f.status == freekraken_git::FileStatus::Renamed
                            && self.split_paths.contains(&f.path)
                    })
                    .filter_map(|f| f.source.clone()),
            );
        }
        let message = self.split_message.read(cx).value().trim().to_owned();
        self.split_message
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.run(
            JjCommand::Split {
                revision,
                paths,
                message,
            },
            window,
            cx,
        );
    }

    fn toggle_split_path(&mut self, path: &str, checked: bool, cx: &mut Context<Self>) {
        // El archivo entero sustituye a las líneas sueltas, y al revés.
        self.split_lines.remove(path);
        if checked {
            self.split_paths.insert(path.to_owned());
        } else {
            self.split_paths.remove(path);
        }
        cx.notify();
    }

    /// Crea el bookmark escrito en el change elegido, o lo mueve ahí si ya
    /// existe.
    pub fn set_bookmark(&mut self, create: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(change) = self.selected_change() else {
            return;
        };
        let name = self.bookmark.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return;
        }
        let revision = change.revset().to_owned();
        self.bookmark
            .update(cx, |state, cx| state.set_value("", window, cx));
        let command = if create {
            JjCommand::CreateBookmark { name, revision }
        } else {
            JjCommand::SetBookmark { name, revision }
        };
        self.run(command, window, cx);
    }

    fn delete_bookmark(&mut self, name: String, cx: &mut Context<Self>) {
        let message = t_with("jj.confirm_delete_bookmark", &[("name", &name)]);
        self.ask(message, JjCommand::DeleteBookmark { name }, cx);
    }

    pub fn fetch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run(JjCommand::GitFetch { remote: None }, window, cx);
    }

    /// Sube los bookmarks seguidos (o solo `bookmark`) tras confirmarlo.
    pub fn push(&mut self, bookmark: Option<String>, cx: &mut Context<Self>) {
        let message = match &bookmark {
            Some(name) => t_with("jj.confirm_push_bookmark", &[("name", name)]),
            None => t("jj.confirm_push"),
        };
        self.ask(
            message,
            JjCommand::GitPush {
                remote: None,
                bookmark,
            },
            cx,
        );
    }

    fn selected_operation(&self) -> Option<&OpEntry> {
        let id = self.selected_op.as_deref()?;
        self.snapshot.operations.iter().find(|op| op.id == id)
    }

    pub fn restore_operation(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(op) = self.snapshot.operations.iter().find(|op| op.id == id) else {
            return;
        };
        let message = t_with(
            "jj.confirm_restore",
            &[("id", op.short_id()), ("description", &op.description)],
        );
        let id = op.id.clone();
        self.ask(message, JjCommand::RestoreOperation { id }, cx);
    }

    pub fn revert_operation(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.run(JjCommand::RevertOperation { id: id.to_owned() }, window, cx);
    }

    pub(crate) fn accept_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pending) = self.confirm.take() {
            self.run(pending.command, window, cx);
        }
    }

    // --- Render ------------------------------------------------------------

    #[allow(clippy::too_many_lines, reason = "elementos de la interfaz")]
    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let busy = self.running.is_some();
        let change = self.selected_change();
        let has_change = change.is_some_and(|c| !c.root);
        let mutable = change.is_some_and(|c| !c.immutable && !c.root);
        let editable = mutable && change.is_some_and(|c| !c.working_copy);
        let undo = self.undo_label().map(str::to_owned);
        let tool = |id: &'static str, icon: IconName, label: &str| {
            Button::new(id)
                .ghost()
                .small()
                .icon(Icon::new(icon))
                .label(t(label))
                .disabled(busy)
        };
        h_flex()
            .id("jj-toolbar")
            .h(px(36.))
            .px_2()
            .gap_1()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .text_sm()
            .child(
                Button::new("jj-back")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ArrowLeft))
                    .label(t("jj.back_to_git"))
                    .hint(t("jj.back_to_git_hint"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(JjViewEvent::Close))),
            )
            .child(div().w(px(1.)).h(px(20.)).bg(theme.border))
            .child(
                tool("jj-new", IconName::Plus, "jj.new")
                    .disabled(busy || !has_change && change.is_some())
                    .hint(t("jj.new_hint"))
                    .on_click(cx.listener(|this, _, window, cx| this.new_change(window, cx))),
            )
            .child(
                tool("jj-edit", IconName::Pencil, "jj.edit")
                    .disabled(busy || !editable)
                    .hint(t("jj.edit_hint"))
                    .on_click(cx.listener(|this, _, window, cx| this.edit_selected(window, cx))),
            )
            .child(
                tool("jj-squash", IconName::Blend, "jj.squash")
                    .disabled(busy || !mutable)
                    .hint(t("jj.squash_hint"))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.squash_selected(false, window, cx)),
                    ),
            )
            .child(
                tool("jj-abandon", IconName::Trash, "jj.abandon")
                    .disabled(busy || !mutable)
                    .hint(t("jj.abandon_hint"))
                    .on_click(cx.listener(|this, _, _, cx| this.abandon_selected(cx))),
            )
            .child(div().w(px(1.)).h(px(20.)).bg(theme.border))
            .child(
                tool("jj-fetch", IconName::ArrowDownToLine, "jj.fetch")
                    .on_click(cx.listener(|this, _, window, cx| this.fetch(window, cx))),
            )
            .child(
                tool("jj-push", IconName::ArrowUpFromLine, "jj.push")
                    .on_click(cx.listener(|this, _, _, cx| this.push(None, cx))),
            )
            .child(div().w(px(1.)).h(px(20.)).bg(theme.border))
            .child(
                tool("jj-undo", IconName::Undo2, "jj.undo")
                    .disabled(busy || undo.is_none())
                    .when_some(undo, |this, label| {
                        this.tooltip(t_with("ops.undo", &[("name", &label)]))
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx))),
            )
            .child(
                tool("jj-redo", IconName::Redo2, "jj.redo")
                    .disabled(busy || !self.redo_available)
                    .on_click(cx.listener(|this, _, window, cx| this.redo(window, cx))),
            )
            .child(div().flex_1())
            .when_some(self.running.clone(), |this, label| {
                this.child(
                    h_flex()
                        .gap_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(IconName::LoaderCircle).xsmall())
                        .child(label),
                )
            })
            .child(
                Button::new("jj-oplog")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Activity))
                    .label(t("jj.op_log"))
                    .selected(self.show_ops)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_ops = !this.show_ops;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("jj-refresh")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::RefreshCw))
                    .hint(t("jj.refresh"))
                    .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
            )
    }

    fn render_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        if let Some(pending) = &self.confirm {
            return Some(
                h_flex()
                    .id("jj-confirm")
                    .px_3()
                    .py_1()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .text_sm()
                    .child(Icon::new(IconName::CircleAlert).text_color(theme.warning))
                    .child(div().flex_1().min_w_0().child(pending.message.clone()))
                    .child(
                        Button::new("jj-confirm-yes")
                            .small()
                            .danger()
                            .label(t("jj.confirm"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.accept_confirm(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("jj-confirm-no")
                            .small()
                            .ghost()
                            .label(t("jj.cancel"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm = None;
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }
        let error = self.error.clone()?;
        Some(
            h_flex()
                .id("jj-error")
                .px_3()
                .py_1()
                .gap_2()
                .border_b_1()
                .border_color(theme.border)
                .text_sm()
                .text_color(theme.danger)
                .child(Icon::new(IconName::CircleX))
                .child(div().flex_1().min_w_0().child(error))
                .child(
                    Button::new("jj-error-close")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::X))
                        .hint(t("jj.dismiss"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.error = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    #[allow(clippy::too_many_lines, reason = "elementos de la interfaz")]
    fn render_changes(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let snapshot = self.snapshot.clone();
        let rows = self.rows.clone();
        let selected = self.selected_index();
        let lanes = rows.iter().map(|r| r.row.width).max().unwrap_or(1).max(1);
        let graph_width = px(GRAPH_PAD * 2.0 + f32::from(lanes) * LANE_WIDTH);
        let now = now();
        let mono = cx.theme().mono_font_family.clone();
        let dark = cx.theme().is_dark();
        uniform_list("jj-changes", snapshot.changes.len(), move |range, _, cx| {
            range
                .map(|ix| {
                    let change = &snapshot.changes[ix];
                    let row = &rows[ix];
                    let theme = cx.theme();
                    let background = if Some(ix) == selected {
                        theme.list_active
                    } else {
                        theme.background
                    };
                    let left = view.clone();
                    let right = view.clone();
                    let summary: SharedString = if change.root {
                        t("jj.root").into()
                    } else if change.description.trim().is_empty() {
                        t("jj.no_description").into()
                    } else {
                        change.summary().to_owned().into()
                    };
                    let muted_summary = change.root || change.description.trim().is_empty();
                    h_flex()
                        .id(("jj-change", ix))
                        .h(px(ROW_HEIGHT))
                        .w_full()
                        .pr_2()
                        .gap_2()
                        .text_sm()
                        .cursor_pointer()
                        .when(Some(ix) == selected, |this| this.bg(theme.list_active))
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |_, window, cx| {
                            left.update(cx, |this, cx| {
                                let id = this.snapshot.changes.get(ix).map(|c| c.change_id.clone());
                                if let Some(id) = id {
                                    this.select(&id, window, cx);
                                    window.focus(&this.focus_handle, cx);
                                }
                            });
                        })
                        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                            right.update(cx, |this, cx| this.set_destination(ix, window, cx));
                        })
                        .child(render_graph_cell(
                            row,
                            change,
                            graph_width,
                            px(ROW_HEIGHT),
                            dark,
                            background,
                            theme.danger,
                        ))
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(mono.clone())
                                .text_xs()
                                .text_color(if change.working_copy {
                                    theme.primary
                                } else {
                                    theme.muted_foreground
                                })
                                .child(if change.working_copy {
                                    format!("@ {}", change.short_id)
                                } else {
                                    change.short_id.clone()
                                }),
                        )
                        .children(
                            change
                                .bookmarks
                                .iter()
                                .map(|name| chip(name, theme.primary)),
                        )
                        .children(
                            change
                                .remote_bookmarks
                                .iter()
                                .map(|name| chip(name, theme.muted_foreground)),
                        )
                        .children(change.tags.iter().map(|name| chip(name, theme.warning)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when(muted_summary, |this| {
                                    this.italic().text_color(theme.muted_foreground)
                                })
                                .child(summary),
                        )
                        .when(change.conflict, |this| {
                            this.child(badge(t("jj.conflict"), theme.danger))
                        })
                        .when(change.divergent, |this| {
                            this.child(badge(t("jj.divergent"), theme.warning))
                        })
                        .when(change.empty && !change.root, |this| {
                            this.child(badge(t("jj.empty"), theme.muted_foreground))
                        })
                        .when(!change.root, |this| {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(px(140.))
                                    .truncate()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(change.author.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(relative_time(change.author.time, now)),
                            )
                        })
                })
                .collect()
        })
        .track_scroll(&self.scroll)
        .size_full()
    }

    #[allow(clippy::too_many_lines, reason = "elementos de la interfaz")]
    fn render_op_log(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let view = cx.entity();
        let operations: Arc<Vec<OpEntry>> = Arc::new(self.snapshot.operations.clone());
        let selected = self.selected_op.clone();
        let busy = self.running.is_some();
        let mono = theme.mono_font_family.clone();
        let now = now();
        let chosen = self.selected_operation().filter(|op| !op.current).cloned();
        let header = h_flex()
            .h(px(30.))
            .px_2()
            .gap_2()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .text_xs()
            .child(Icon::new(IconName::Activity).xsmall())
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(t("jj.op_log")),
            )
            .child(div().flex_1())
            .when_some(chosen, |this, op| {
                let restore = op.id.clone();
                let revert = op.id;
                this.child(
                    Button::new("jj-op-restore")
                        .xsmall()
                        .outline()
                        .icon(Icon::new(IconName::RotateCcw))
                        .label(t("jj.op_restore"))
                        .hint(t("jj.op_restore_hint"))
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.restore_operation(&restore, cx);
                        })),
                )
                .child(
                    Button::new("jj-op-revert")
                        .xsmall()
                        .outline()
                        .icon(Icon::new(IconName::Undo))
                        .label(t("jj.op_revert"))
                        .hint(t("jj.op_revert_hint"))
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.revert_operation(&revert, window, cx);
                        })),
                )
            });
        let list = uniform_list("jj-operations", operations.len(), move |range, _, cx| {
            range
                .map(|ix| {
                    let op = &operations[ix];
                    let theme = cx.theme();
                    let view = view.clone();
                    let id = op.id.clone();
                    h_flex()
                        .id(("jj-op", ix))
                        .h(px(24.))
                        .px_2()
                        .gap_2()
                        .text_xs()
                        .cursor_pointer()
                        .when(selected.as_ref() == Some(&op.id), |this| {
                            this.bg(theme.list_active)
                        })
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                this.selected_op = Some(id.clone());
                                cx.notify();
                            });
                        })
                        .child(
                            div()
                                .w(px(8.))
                                .flex_shrink_0()
                                .text_color(theme.primary)
                                .child(if op.current { "●" } else { "" }),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(mono.clone())
                                .text_color(theme.muted_foreground)
                                .child(op.short_id().to_owned()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when(op.current, |this| {
                                    this.font_weight(gpui::FontWeight::SEMIBOLD)
                                })
                                .when(op.snapshot, |this| this.text_color(theme.muted_foreground))
                                .child(op.description.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .max_w(px(160.))
                                .truncate()
                                .text_color(theme.muted_foreground)
                                .child(op.user.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground)
                                .child(relative_time(op.time, now)),
                        )
                })
                .collect()
        })
        .track_scroll(&self.op_scroll)
        .size_full();
        v_flex()
            .h(px(OP_LOG_HEIGHT))
            .flex_shrink_0()
            .border_t_1()
            .border_color(theme.border)
            .child(header)
            .child(div().flex_1().min_h_0().child(list))
    }

    #[allow(clippy::too_many_lines, reason = "secciones del panel de detalle")]
    fn render_detail(&self, change: &Change, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let busy = self.running.is_some();
        let mutable = !change.immutable && !change.root;
        let mono = theme.mono_font_family.clone();
        let has_destination = self.destination_revset(cx).is_some();
        let section = |title: String| {
            div()
                .pt_2()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(title)
        };
        let tracked = |name: &str| {
            self.snapshot
                .bookmarks
                .iter()
                .any(|b| b.tracked && b.remote.is_some() && b.display_name() == name)
        };

        let header = v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .font_family(mono.clone())
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.primary)
                            .child(change.short_id.clone()),
                    )
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(
                                change
                                    .commit_id
                                    .get(..12)
                                    .unwrap_or(&change.commit_id)
                                    .to_owned(),
                            ),
                    )
                    .when(change.working_copy, |this| {
                        this.child(badge(t("jj.working_copy"), theme.primary))
                    })
                    .when(change.immutable, |this| {
                        this.child(badge(t("jj.immutable"), theme.muted_foreground))
                    })
                    .when(change.conflict, |this| {
                        this.child(badge(t("jj.conflict"), theme.danger))
                    })
                    .when(change.divergent, |this| {
                        this.child(badge(t("jj.divergent"), theme.warning))
                    }),
            )
            .when(!change.root, |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "{} <{}> · {}",
                            change.author.name,
                            change.author.email,
                            full_date(change.author.time)
                        )),
                )
            });

        let describe = v_flex()
            .gap_1()
            .child(section(t("jj.description")))
            .child(Textarea::new(&self.description))
            .child(
                h_flex().justify_end().child(
                    Button::new("jj-describe")
                        .small()
                        .primary()
                        .label(t("jj.describe"))
                        .disabled(busy || !mutable)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.describe_selected(window, cx)),
                        ),
                ),
            );

        let bookmark_chips = change
            .bookmarks
            .iter()
            .map(|name| {
                let delete = name.clone();
                let push = name.clone();
                h_flex()
                    .gap_0p5()
                    .child(chip(name, theme.primary))
                    .child(
                        Button::new(SharedString::from(format!("jj-push-{name}")))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::ArrowUpFromLine))
                            .hint(t("jj.push_bookmark"))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.push(Some(push.clone()), cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("jj-del-{name}")))
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .hint(t("jj.delete_bookmark"))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.delete_bookmark(delete.clone(), cx);
                            })),
                    )
                    .into_any_element()
            })
            .chain(change.remote_bookmarks.iter().map(|full| {
                let is_tracked = tracked(full);
                let track = full
                    .rsplit_once('@')
                    .map(|(n, r)| (n.to_owned(), r.to_owned()));
                h_flex()
                    .gap_0p5()
                    .child(chip(full, theme.muted_foreground))
                    .when(!is_tracked, |this| {
                        this.when_some(track, |this, (name, remote)| {
                            this.child(
                                Button::new(SharedString::from(format!("jj-track-{full}")))
                                    .ghost()
                                    .xsmall()
                                    .label(t("jj.track"))
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.run(
                                            JjCommand::TrackBookmark {
                                                name: name.clone(),
                                                remote: remote.clone(),
                                            },
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                        })
                    })
                    .into_any_element()
            }))
            .collect::<Vec<_>>();
        let bookmarks = v_flex()
            .gap_1()
            .child(section(t("jj.bookmarks")))
            .child(h_flex().flex_wrap().gap_1().children(bookmark_chips))
            .child(
                h_flex()
                    .gap_1()
                    .child(div().flex_1().child(Input::new(&self.bookmark).small()))
                    .child(
                        Button::new("jj-bookmark-create")
                            .small()
                            .outline()
                            .icon(Icon::new(IconName::GitBranch))
                            .label(t("jj.create_bookmark"))
                            .disabled(busy || change.root)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_bookmark(true, window, cx);
                            })),
                    )
                    .child(
                        Button::new("jj-bookmark-move")
                            .small()
                            .outline()
                            .label(t("jj.move_bookmark"))
                            .hint(t("jj.move_bookmark_hint"))
                            .disabled(busy || change.root)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_bookmark(false, window, cx);
                            })),
                    ),
            );

        let destination = v_flex()
            .gap_1()
            .child(section(t("jj.destination")))
            .child(Input::new(&self.destination).small())
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        Button::new("jj-rebase-revision")
                            .small()
                            .outline()
                            .icon(Icon::new(IconName::GitMerge))
                            .label(t("jj.rebase_revision"))
                            .hint(t("jj.rebase_revision_hint"))
                            .disabled(busy || !mutable || !has_destination)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.rebase_selected(RebaseMode::Revision, window, cx);
                            })),
                    )
                    .child(
                        Button::new("jj-rebase-source")
                            .small()
                            .outline()
                            .label(t("jj.rebase_source"))
                            .hint(t("jj.rebase_source_hint"))
                            .disabled(busy || !mutable || !has_destination)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.rebase_selected(RebaseMode::Source, window, cx);
                            })),
                    )
                    .child(
                        Button::new("jj-squash-into")
                            .small()
                            .outline()
                            .icon(Icon::new(IconName::Blend))
                            .label(t("jj.squash_into"))
                            .disabled(busy || !mutable || !has_destination)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.squash_selected(true, window, cx);
                            })),
                    ),
            );

        let files = self.render_files(mutable, cx);
        let parents = self.render_parent_choice(change, cx);
        let conflicts = self.render_conflicts(change, cx);

        v_flex()
            .id("jj-detail")
            .size_full()
            .p_3()
            .gap_2()
            .overflow_y_scroll()
            .child(header)
            .child(describe)
            .child(bookmarks)
            .child(destination)
            .children(conflicts)
            .children(parents)
            .child(files)
    }

    #[allow(clippy::too_many_lines, reason = "elementos de la interfaz")]
    fn render_files(&self, mutable: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let busy = self.running.is_some();
        let title = match &self.files {
            Files::Ready(files) => t_count("jj.files", files.len(), &[]),
            _ => t("jj.files_title"),
        };
        let body: AnyElement = match &self.files {
            Files::None => div().into_any_element(),
            Files::Loading => muted(t("jj.loading"), cx).into_any_element(),
            Files::Failed(err) => div()
                .text_xs()
                .text_color(theme.danger)
                .child(err.clone())
                .into_any_element(),
            Files::Ready(files) if files.is_empty() => {
                muted(t("jj.no_files"), cx).into_any_element()
            }
            Files::Ready(files) => v_flex()
                .children(files.iter().enumerate().map(|(ix, file)| {
                    let checked = self.split_paths.contains(&file.path);
                    let toggle = file.path.clone();
                    let open = file.path.clone();
                    let expand = file.path.clone();
                    let can_pick = mutable && self.can_pick_lines(file);
                    let expanded = can_pick && self.split_expanded.contains(&file.path);
                    let picked = self.split_lines.get(&file.path).map_or(0, BTreeSet::len);
                    let label = match &file.source {
                        Some(source) => format!("{source} → {}", file.path),
                        None => file.path.clone(),
                    };
                    let row = h_flex()
                        .id(("jj-file", ix))
                        .gap_2()
                        .px_1()
                        .py_0p5()
                        .text_sm()
                        .rounded(theme.radius)
                        .hover(|s| s.bg(theme.list_hover))
                        .child(
                            Checkbox::new(("jj-split-file", ix))
                                .checked(checked)
                                .disabled(busy || !mutable)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    this.toggle_split_path(&toggle, *checked, cx);
                                })),
                        )
                        .child(
                            div()
                                .w(px(10.))
                                .flex_shrink_0()
                                .text_xs()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(status_color(file.status, cx))
                                .child(file.status.letter().to_string()),
                        )
                        .child(
                            div()
                                .id(("jj-file-open", ix))
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .cursor_pointer()
                                .child(label)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_diff(&open, window, cx);
                                })),
                        )
                        .when(picked > 0, |this| {
                            this.child(badge(t_count("jj.split_lines", picked, &[]), theme.primary))
                        })
                        .when(
                            picked == 0 && self.split_lines.contains_key(&file.path),
                            |this| this.child(badge(t("jj.split_rename_only"), theme.primary)),
                        )
                        .when(can_pick, |this| {
                            this.child(
                                Button::new(("jj-split-expand", ix))
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(if expanded {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    }))
                                    .hint(t("jj.split_pick_lines"))
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_split_expanded(&expand, cx);
                                    })),
                            )
                        });
                    v_flex()
                        .child(row)
                        .when(expanded, |this| {
                            this.child(self.render_split_blocks(&file.path, ix, cx))
                        })
                        .into_any_element()
                }))
                .into_any_element(),
        };
        let total = self.files().map_or(0, <[ChangedFile]>::len);
        let can_split = mutable
            && ((!self.split_paths.is_empty() && self.split_paths.len() < total)
                || !self.split_lines.is_empty());
        v_flex()
            .gap_1()
            .child(
                div()
                    .pt_2()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(title),
            )
            .child(body)
            .when(
                mutable && (total > 1 || !self.split_lines.is_empty()),
                |this| {
                    this.child(
                        h_flex()
                            .gap_1()
                            .child(
                                div()
                                    .flex_1()
                                    .child(Input::new(&self.split_message).small()),
                            )
                            .child(
                                Button::new("jj-split")
                                    .small()
                                    .outline()
                                    .icon(Icon::new(IconName::SquareSplitHorizontal))
                                    .label(t("jj.split"))
                                    .hint(t("jj.split_hint"))
                                    .disabled(busy || !can_split)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.split_selected(window, cx);
                                    })),
                            ),
                    )
                },
            )
            .into_any_element()
    }
}

impl Render for JjView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        freekraken_ui::sync_placeholders(
            &mut self.placeholder_locale,
            &[
                (&self.bookmark, "jj.bookmark_placeholder"),
                (&self.destination, "jj.destination_placeholder"),
                (&self.split_message, "jj.split_placeholder"),
            ],
            window,
            cx,
        );
        let theme = cx.theme().clone();
        let left: AnyElement = match &self.state {
            LoadState::Loading if self.snapshot.changes.is_empty() => {
                muted(t("jj.loading"), cx).into_any_element()
            }
            LoadState::Failed(err) if self.snapshot.changes.is_empty() => div()
                .size_full()
                .p_4()
                .text_sm()
                .text_color(theme.danger)
                .child(t_with("jj.load_failed", &[("error", err)]))
                .into_any_element(),
            _ => self.render_changes(cx).into_any_element(),
        };
        let right: AnyElement = if let Some(text) = &self.text {
            self.render_text(text, cx).into_any_element()
        } else if self.diff.read(cx).is_open() {
            self.diff.clone().into_any_element()
        } else if let Some(change) = self.selected_change().cloned() {
            self.render_detail(&change, cx).into_any_element()
        } else {
            muted(t("jj.nothing_selected"), cx).into_any_element()
        };
        v_flex()
            .id("jj-view")
            .key_context(JJ_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(theme.background)
            .on_action(cx.listener(|this, _: &SelectPrevious, window, cx| {
                this.step(-1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectNext, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &CloseDiff, _, cx| this.close_diff(cx)))
            .child(self.render_toolbar(cx))
            .children(self.render_banner(cx))
            .children(self.render_conflict_tool(cx))
            .when(!self.conflict.read(cx).is_open(), |this| {
                this.child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .child(div().flex_1().min_h_0().child(left))
                                .when(self.show_ops, |this| this.child(self.render_op_log(cx))),
                        )
                        .child(
                            div()
                                .w(px(DETAIL_WIDTH))
                                .h_full()
                                .flex_shrink_0()
                                .border_l_1()
                                .border_color(theme.border)
                                .bg(theme.sidebar)
                                .child(right),
                        ),
                )
            })
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn muted(text: impl Into<SharedString>, cx: &gpui::App) -> gpui::Div {
    div()
        .size_full()
        .p_4()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

/// Etiqueta de un bookmark o tag.
fn chip(name: &str, color: Hsla) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .px_1()
        .rounded_sm()
        .border_1()
        .border_color(color)
        .text_xs()
        .text_color(color)
        .child(name.to_owned())
}

/// Marca de estado (conflicto, vacío…).
fn badge(text: String, color: Hsla) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .px_1()
        .rounded_sm()
        .bg(color.opacity(0.15))
        .text_xs()
        .text_color(color)
        .child(text)
}

fn lane_x(origin: Pixels, lane: u16) -> Pixels {
    origin + px(GRAPH_PAD + f32::from(lane) * LANE_WIDTH + LANE_WIDTH / 2.0)
}

/// Celda del grafo: líneas de los carriles y el nodo del change.
fn render_graph_cell(
    row: &ChangeRow,
    change: &Change,
    width: Pixels,
    height: Pixels,
    dark: bool,
    background: Hsla,
    conflict: Hsla,
) -> impl IntoElement {
    let row = row.clone();
    let node = Node {
        working_copy: change.working_copy,
        immutable: change.immutable || change.root,
        conflict: change.conflict,
    };
    div()
        .relative()
        .w(width)
        .h(height)
        .flex_shrink_0()
        .overflow_hidden()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    paint_edges(bounds, &row.row, dark, window);
                    if row.elided {
                        paint_elided(bounds, &row.row, dark, window);
                    }
                    let color = if node.conflict {
                        conflict
                    } else {
                        lane_color(row.row.color as usize, dark)
                    };
                    paint_node(bounds, &row.row, node, color, background, window);
                },
            )
            .absolute()
            .size_full(),
        )
}

#[derive(Debug, Clone, Copy)]
struct Node {
    working_copy: bool,
    immutable: bool,
    conflict: bool,
}

fn paint_edges(bounds: Bounds<Pixels>, row: &Row, dark: bool, window: &mut Window) {
    let top = bounds.origin.y;
    let bottom = bounds.origin.y + bounds.size.height;
    let mid = top + bounds.size.height / 2.0;
    let x = |lane: u16| lane_x(bounds.origin.x, lane);
    let node = point(x(row.lane), mid);
    for edge in &row.edges {
        let mut path = PathBuilder::stroke(px(2.));
        match (edge.top, edge.bottom) {
            (Some(t), Some(b)) => {
                path.move_to(point(x(t), top));
                path.line_to(point(x(b), bottom));
            }
            (Some(t), None) => {
                path.move_to(point(x(t), top));
                if t == row.lane {
                    path.line_to(node);
                } else {
                    path.curve_to(node, point(x(t), mid));
                }
            }
            (None, Some(b)) => {
                path.move_to(node);
                if b == row.lane {
                    path.line_to(point(x(b), bottom));
                } else {
                    path.curve_to(point(x(b), bottom), point(x(b), mid));
                }
            }
            (None, None) => continue,
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, lane_color(edge.color as usize, dark));
        }
    }
}

/// Línea punteada bajo el nodo: hay padres que no se listan.
fn paint_elided(bounds: Bounds<Pixels>, row: &Row, dark: bool, window: &mut Window) {
    let x = lane_x(bounds.origin.x, row.lane);
    let mid = bounds.origin.y + bounds.size.height / 2.0;
    let mut path = PathBuilder::stroke(px(1.5)).dash_array(&[px(2.), px(2.)]);
    path.move_to(point(x, mid));
    path.line_to(point(x, bounds.origin.y + bounds.size.height));
    if let Ok(path) = path.build() {
        window.paint_path(path, lane_color(row.color as usize, dark).opacity(0.6));
    }
}

fn paint_node(
    bounds: Bounds<Pixels>,
    row: &Row,
    node: Node,
    color: Hsla,
    background: Hsla,
    window: &mut Window,
) {
    let center = point(
        lane_x(bounds.origin.x, row.lane),
        bounds.origin.y + bounds.size.height / 2.0,
    );
    let square = |d: f32| {
        Bounds::new(
            point(center.x - px(d / 2.0), center.y - px(d / 2.0)),
            size(px(d), px(d)),
        )
    };
    if node.working_copy {
        // El working copy: anillo con el centro vacío.
        let b = square(RING);
        window.paint_quad(fill(b, background).corner_radii(px(RING * 0.5)));
        window.paint_quad(
            outline(b, color, BorderStyle::Solid)
                .corner_radii(px(RING * 0.5))
                .border_widths(px(2.)),
        );
    } else if node.immutable {
        // Inmutable: cuadrado, como el rombo de jj.
        window.paint_quad(fill(square(NODE - 1.0), color).corner_radii(px(1.)));
    } else {
        window.paint_quad(fill(square(NODE), color).corner_radii(px(NODE / 2.0)));
    }
}

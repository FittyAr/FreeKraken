//! Vista de diff de un archivo de un commit (DIFF-02 a DIFF-09): unificada
//! o dividida, sin espacios, con búsqueda, salto entre cambios, imágenes en
//! tres modos, binarios que se abren fuera y punteros de Git LFS.
//!
//! El diff se calcula con gitoxide e imara-diff sobre el archivo completo y se
//! pinta con el componente de diff de gpui-kit, que aporta la lista
//! virtualizada, las vistas unificada y dividida, los cambios dentro de la
//! línea, el resaltado de sintaxis (syntect) y el plegado del contexto.

extern crate gpui_kit as gpui;

mod binary;
mod conflict;
mod display;
mod pixels;
mod preview;
mod search;
mod visible;

pub use binary::LfsInfo;
pub use conflict::{
    BlockSuggestion, ConflictChoice, ConflictEvent, ConflictView, SuggestionConfidence,
    SuggestionState,
};

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use freekraken_git::{
    DiffLineKind, FULL_CONTEXT, FileDiff, FileStatus, GitError, LineSide, Oid, RepoReader,
    SubmoduleState, WipSide, change_blocks, changes_between, partial_patch_picks,
};
use freekraken_i18n::{t, t_with};
use freekraken_settings::{DiffLayout, DiffSettings, ImageDiffMode};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::{IconName, MinimapColors, MinimapMark};
use gpui::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui::component::diff::{
    Diff, DiffChangeIndicator, DiffFile, DiffGutterMarker, DiffHoverHighlight, DiffHunkSeparator,
    DiffLinePosition, DiffMode, DiffSide, DiffSpanHighlight, DiffState,
};
use gpui::component::input::{Copy, Input, InputEvent, InputState, SelectAll};
use gpui::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui::component::slider::{SliderEvent, SliderState};
use gpui::component::{ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _};
use gpui::component::{h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, FocusHandle,
    Focusable, Hsla, Image, InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _,
    Render, SharedString, Styled as _, Task, WeakEntity, Window, actions, div, px,
};

use binary::BinaryContent;

/// Contexto de teclado de la vista.
pub const CONTEXT: &str = "DiffView";
/// El diff con el foco fuera de la búsqueda: las teclas sueltas no escriben.
const LINES_CONTEXT: &str = "DiffLines";
/// La herramienta de conflictos, con el foco fuera del resultado y de la
/// búsqueda.
const CONFLICT_CONTEXT: &str = "ConflictBlocks";
/// Contexto de la caja de búsqueda (Esc la cierra en vez de cerrar el diff).
pub(crate) const SEARCH_CONTEXT: &str = "DiffSearch";

actions!(
    diff_view,
    [
        CloseDiff,
        PreviousFile,
        NextFile,
        PreviousChange,
        NextChange,
        SearchDiff,
        CloseSearch,
        OpenExternalDiff,
        ApplyLines,
        PreviousConflict,
        NextConflict,
        SaveConflict
    ]
);

/// Registra los atajos de la vista.
pub fn init(cx: &mut App) {
    let ctx = Some(CONTEXT);
    let find = if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    };
    cx.bind_keys([
        KeyBinding::new("escape", CloseDiff, ctx),
        KeyBinding::new("alt-up", PreviousFile, ctx),
        KeyBinding::new("alt-down", NextFile, ctx),
        KeyBinding::new("f7", NextChange, ctx),
        KeyBinding::new("shift-f7", PreviousChange, ctx),
        KeyBinding::new(find, SearchDiff, ctx),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-d"
            } else {
                "ctrl-d"
            },
            OpenExternalDiff,
            ctx,
        ),
        KeyBinding::new("space", ApplyLines, Some(LINES_CONTEXT)),
        KeyBinding::new("up", PreviousConflict, Some(CONFLICT_CONTEXT)),
        KeyBinding::new("down", NextConflict, Some(CONFLICT_CONTEXT)),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-s"
            } else {
                "ctrl-s"
            },
            SaveConflict,
            Some(conflict::CONTEXT),
        ),
        KeyBinding::new("escape", CloseSearch, Some(SEARCH_CONTEXT)),
    ]);
}

/// Color de la letra de estado de un archivo.
pub fn status_color(status: FileStatus, cx: &App) -> Hsla {
    let theme = cx.theme();
    match status {
        FileStatus::Added | FileStatus::Copied | FileStatus::Untracked => theme.success,
        FileStatus::Deleted | FileStatus::Conflicted => theme.danger,
        FileStatus::Renamed | FileStatus::TypeChange => theme.info,
        FileStatus::Modified => theme.warning,
    }
}

/// Archivo que se muestra y los demás archivos del commit, para navegar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffTarget {
    /// Commit del lado nuevo.
    pub commit: Oid,
    /// Commit del lado viejo al comparar dos commits; `None` compara con el
    /// primer padre de `commit`.
    pub base: Option<Oid>,
    pub path: PathBuf,
    pub files: Arc<[PathBuf]>,
    /// Lado del WIP; con `Some`, `commit` no se usa y el diff es de los
    /// cambios sin commitear.
    pub wip: Option<WipSide>,
}

impl DiffTarget {
    /// Compara `base` con el árbol de trabajo: el lado nuevo es el disco
    /// (`commit` es [`Oid::ZERO`], como en `git diff --raw`).
    pub fn is_workdir(&self) -> bool {
        self.wip.is_none() && self.commit.is_zero()
    }
}

/// Acción sobre un archivo entero del WIP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WipAction {
    Stage,
    Unstage,
    Discard,
}

/// Eventos para el workspace.
#[derive(Debug, Clone, PartialEq)]
pub enum DiffViewEvent {
    /// El usuario cerró la vista (Esc o el botón de volver).
    Closed,
    /// El usuario cambió una preferencia desde la barra.
    SettingsChanged(DiffSettings),
    /// Pidió el historial del archivo hasta `commit`.
    ShowHistory { commit: Oid, path: PathBuf },
    /// Pidió el blame del archivo en `commit`.
    ShowBlame { commit: Oid, path: PathBuf },
    /// Stagear, quitar del stage o descartar el archivo del WIP.
    WipFile {
        path: PathBuf,
        side: WipSide,
        action: WipAction,
    },
    /// Aplicar un parche parcial al índice (`cached`) o al árbol de trabajo.
    /// `patch` lleva las líneas en la codificación del archivo.
    ApplyPatch {
        patch: Vec<u8>,
        cached: bool,
        reverse: bool,
    },
    /// Guardar en un stash las líneas elegidas del WIP sin preparar y
    /// quitarlas del árbol de trabajo (STASH-02). `patch` va hacia delante.
    StashPatch { patch: Vec<u8> },
    /// Abrir el archivo en la herramienta de diff externa (Ctrl+D):
    /// `commit` nuevo (`None`, el árbol de trabajo) contra `base`.
    External {
        path: PathBuf,
        commit: Option<Oid>,
        base: Option<Oid>,
    },
    /// Abrir el submódulo `path` (relativo al repo) en una pestaña.
    OpenSubmodule(PathBuf),
    /// Pidió una acción extra de la barra (las de los plugins) sobre el
    /// archivo mostrado.
    ExtraAction {
        id: SharedString,
        target: DiffTarget,
    },
}

/// Botón extra de la barra del diff (acciones de los plugins).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtraAction {
    pub id: SharedString,
    pub title: SharedString,
}

enum Content {
    Loading,
    Text(Arc<FileDiff>),
    Binary(BinaryContent),
    /// Un submódulo: commits antes y después y su estado en disco
    /// (DIFF-11).
    Submodule(Arc<FileDiff>, Option<SubmoduleState>),
    Failed(SharedString),
}

/// Resultado de la carga en segundo plano.
struct Loaded {
    diff: FileDiff,
    files: Vec<DiffFile>,
    old_image: Option<Arc<Image>>,
    new_image: Option<Arc<Image>>,
    /// Los dos lados son punteros de Git LFS (o uno de ellos).
    lfs: Option<LfsInfo>,
    /// Estado del submódulo en disco, si el archivo es un submódulo.
    submodule: Option<SubmoduleState>,
    /// El diff se calculó sin los cambios de espacios.
    whitespace_hidden: bool,
}

impl Loaded {
    fn is_binary(&self) -> bool {
        self.diff.binary || self.diff.too_large || self.lfs.is_some()
    }
}

/// Caja de búsqueda del diff y sus coincidencias.
struct SearchState {
    input: Entity<InputState>,
    matches: Vec<search::Match<DiffLinePosition>>,
    current: Option<usize>,
    _subscription: gpui::Subscription,
}

/// Diff de un archivo con su barra de herramientas.
pub struct DiffView {
    reader: Arc<dyn RepoReader>,
    target: Option<DiffTarget>,
    content: Content,
    state: Entity<DiffState>,
    settings: DiffSettings,
    focus_handle: FocusHandle,
    load_task: Option<Task<()>>,
    /// Mostrar el botón de historial (no tiene sentido dentro del historial).
    history_button: bool,
    /// Enfocar el diff al abrirlo. Dentro del historial el foco sigue en la lista.
    autofocus: bool,
    /// El diff mostrado no tiene los cambios de espacios: no se pueden
    /// elegir líneas para stagear.
    whitespace_hidden: bool,
    /// Búsqueda abierta (Ctrl+F).
    search: Option<SearchState>,
    /// Divisor (deslizar) u opacidad (piel de cebolla), de 0 a 100.
    image_slider: Entity<SliderState>,
    /// Error al abrir un binario con el programa del sistema.
    open_error: Option<SharedString>,
    open_task: Option<Task<()>>,
    /// Cálculo de la imagen del modo diferencia.
    difference_task: Option<Task<()>>,
    /// Diff que supera el límite suave: se guarda sin pintar hasta que el
    /// usuario pide verlo (DIFF-10).
    held: Option<Vec<DiffFile>>,
    /// Archivo cuyo diff enorme el usuario pidió ver igualmente.
    forced_large: Option<std::path::PathBuf>,
    /// Botones extra de la barra, que pone quien contiene la vista.
    extra_actions: Vec<ExtraAction>,
    /// Filas que la lista pintó en el último cuadro: la zona visible del
    /// minimapa.
    visible: Rc<visible::VisibleRows>,
    /// El diff se vuelve a medir tras pintarse (el ancho de las columnas en
    /// «Dividido»); hay que redibujar cuando lo pide.
    _state_changed: gpui::Subscription,
    _slider_changed: gpui::Subscription,
}

impl EventEmitter<DiffViewEvent> for DiffView {}

impl Focusable for DiffView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn mode(layout: DiffLayout) -> DiffMode {
    match layout {
        DiffLayout::Unified | DiffLayout::Inline => DiffMode::Unified,
        DiffLayout::Split => DiffMode::Split,
    }
}

/// Contexto visible: todo el archivo (siempre en «Inline») o las líneas
/// configuradas.
fn context_lines(settings: &DiffSettings) -> Option<usize> {
    (!settings.full_file && settings.layout != DiffLayout::Inline)
        .then(|| settings.clamped_context() as usize)
}

/// Cómo se marcan los fragmentos y las líneas cambiadas en cada modo:
/// «Hunk» con la cabecera `@@` y signos; «Inline» con un separador fino y
/// una barra de color, como un archivo corrido.
fn decorations(layout: DiffLayout) -> (DiffHunkSeparator, DiffChangeIndicator) {
    match layout {
        DiffLayout::Inline => (DiffHunkSeparator::Simple, DiffChangeIndicator::Bars),
        DiffLayout::Unified | DiffLayout::Split => {
            (DiffHunkSeparator::Metadata, DiffChangeIndicator::Signs)
        }
    }
}

impl DiffView {
    pub fn new(
        reader: Arc<dyn RepoReader>,
        settings: DiffSettings,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = cx.new(|cx| {
            DiffState::new(Vec::new(), cx)
                .with_mode(mode(settings.layout))
                .with_context_lines(context_lines(&settings))
        });
        let state_changed = cx.observe(&state, |_, _, cx| cx.notify());
        let image_slider = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(100.)
                .step(1.)
                .default_value(50.)
        });
        let slider_changed = cx.subscribe(&image_slider, |_, _, _: &SliderEvent, cx| cx.notify());
        Self {
            reader,
            target: None,
            content: Content::Loading,
            state,
            settings,
            focus_handle: cx.focus_handle(),
            load_task: None,
            history_button: true,
            autofocus: true,
            extra_actions: Vec::new(),
            whitespace_hidden: false,
            search: None,
            image_slider,
            open_error: None,
            open_task: None,
            difference_task: None,
            held: None,
            forced_large: None,
            visible: Rc::default(),
            _state_changed: state_changed,
            _slider_changed: slider_changed,
        }
    }

    /// Oculta el botón de historial (la vista ya está dentro del historial).
    #[must_use]
    pub fn without_history_button(mut self) -> Self {
        self.history_button = false;
        self
    }

    /// No toma el foco al abrir un archivo.
    #[must_use]
    pub fn without_autofocus(mut self) -> Self {
        self.autofocus = false;
        self
    }

    pub fn is_open(&self) -> bool {
        self.target.is_some()
    }

    pub fn target(&self) -> Option<&DiffTarget> {
        self.target.as_ref()
    }

    /// Cambia los botones extra de la barra; al pulsarlos se emite
    /// [`DiffViewEvent::ExtraAction`].
    pub fn set_extra_actions(&mut self, actions: Vec<ExtraAction>, cx: &mut Context<Self>) {
        if self.extra_actions != actions {
            self.extra_actions = actions;
            cx.notify();
        }
    }

    /// Diff cargado, si es de texto o binario.
    pub fn file_diff(&self) -> Option<&FileDiff> {
        match &self.content {
            Content::Text(diff)
            | Content::Binary(BinaryContent { diff, .. })
            | Content::Submodule(diff, _) => Some(diff),
            Content::Loading | Content::Failed(_) => None,
        }
    }

    /// Punteros de Git LFS del archivo, si lo es.
    pub fn lfs(&self) -> Option<&LfsInfo> {
        match &self.content {
            Content::Binary(content) => content.lfs.as_ref(),
            _ => None,
        }
    }

    /// Hay imagen en el lado viejo y en el nuevo.
    pub fn has_both_images(&self) -> bool {
        matches!(&self.content, Content::Binary(c) if c.both_images())
    }

    /// El diff mostrado oculta los cambios de espacios.
    pub fn whitespace_hidden(&self) -> bool {
        self.whitespace_hidden
    }

    /// Se muestra un diff de texto (se puede buscar y saltar entre cambios).
    fn is_text(&self) -> bool {
        matches!(self.content, Content::Text(_))
    }

    /// Error de la última carga.
    pub fn error(&self) -> Option<&SharedString> {
        match &self.content {
            Content::Failed(err) => Some(err),
            _ => None,
        }
    }

    pub fn state(&self) -> &Entity<DiffState> {
        &self.state
    }

    pub fn settings(&self) -> &DiffSettings {
        &self.settings
    }

    /// Muestra el diff de `target`. No hace nada si ya es el actual.
    pub fn open(&mut self, target: DiffTarget, window: &mut Window, cx: &mut Context<Self>) {
        if self.target.as_ref() == Some(&target) {
            return;
        }
        self.target = Some(target.clone());
        self.content = Content::Loading;
        self.visible.reset();
        self.load_target(target, window, cx);
        if self.autofocus {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    /// Vuelve a calcular el diff abierto (el WIP cambió en disco).
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.target.clone() {
            self.load_target(target, window, cx);
        }
    }

    fn load_target(&mut self, target: DiffTarget, window: &mut Window, cx: &mut Context<Self>) {
        let reader = self.reader.clone();
        let ignore_whitespace = self.settings.ignore_whitespace;
        let tab_size = self.settings.tab_size();
        let task = cx.background_spawn(async move {
            load_with(reader.as_ref(), &target, ignore_whitespace, tab_size)
        });
        self.load_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| this.apply(result, window, cx));
        }));
    }

    fn apply(
        &mut self,
        result: Result<Loaded, GitError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let still_wanted = match (&result, &self.target) {
            (Ok(loaded), Some(target)) => loaded.diff.path == target.path,
            (Err(_), Some(_)) => true,
            (_, None) => false,
        };
        if !still_wanted {
            return;
        }
        self.open_error = None;
        self.held = None;
        self.content = match result {
            Ok(loaded) if loaded.diff.submodule => {
                self.whitespace_hidden = false;
                Content::Submodule(Arc::new(loaded.diff), loaded.submodule)
            }
            Ok(loaded) if loaded.is_binary() => {
                self.whitespace_hidden = false;
                Content::Binary(BinaryContent {
                    diff: Arc::new(loaded.diff),
                    old: loaded.old_image,
                    new: loaded.new_image,
                    lfs: loaded.lfs,
                    difference: None,
                })
            }
            Ok(loaded) => {
                let same = matches!(&self.content, Content::Text(old) if **old == loaded.diff)
                    && self.whitespace_hidden == loaded.whitespace_hidden;
                if same {
                    return;
                }
                self.whitespace_hidden = loaded.whitespace_hidden;
                let reloading = matches!(self.content, Content::Text(_));
                self.show_files(&loaded.diff, loaded.files, cx);
                if self.autofocus && !reloading {
                    let focus = self.state.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
                }
                Content::Text(Arc::new(loaded.diff))
            }
            Err(err) => {
                tracing::warn!(%err, "no se pudo calcular el diff");
                Content::Failed(err.to_string().into())
            }
        };
        self.difference_task = None;
        self.ensure_difference(cx);
        self.refresh_search(cx);
        cx.notify();
    }

    /// Pasa el diff al componente, salvo que supere el límite suave y el
    /// usuario no haya pedido verlo: entonces se guarda.
    fn show_files(&mut self, diff: &FileDiff, files: Vec<DiffFile>, cx: &mut Context<Self>) {
        let hold = display::exceeds_soft_limit(diff)
            && self.forced_large.as_deref() != Some(diff.path.as_path());
        let (visible, kept) = if hold {
            (Vec::new(), Some(files))
        } else {
            (files, None)
        };
        self.held = kept;
        self.state
            .update(cx, |state, cx| state.set_files(visible, cx));
    }

    /// «Mostrar de todos modos» en un diff enorme.
    fn show_held(&mut self, cx: &mut Context<Self>) {
        let Some(files) = self.held.take() else {
            return;
        };
        if let Content::Text(diff) = &self.content {
            self.forced_large = Some(diff.path.clone());
        }
        self.state
            .update(cx, |state, cx| state.set_files(files, cx));
        self.refresh_search(cx);
        cx.notify();
    }

    /// Calcula en segundo plano la imagen del modo diferencia si hace falta.
    fn ensure_difference(&mut self, cx: &mut Context<Self>) {
        if self.settings.image_mode != ImageDiffMode::Difference || self.difference_task.is_some() {
            return;
        }
        let Content::Binary(content) = &self.content else {
            return;
        };
        let (Some(old), Some(new)) = (content.old.clone(), content.new.clone()) else {
            return;
        };
        if content.difference.is_some() {
            return;
        }
        let task = cx.background_spawn(async move {
            let old = pixels::decode(old.format(), old.bytes())?;
            let new = pixels::decode(new.format(), new.bytes())?;
            Some(pixels::difference(&old, &new))
        });
        self.difference_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.difference_task = None;
                if let Content::Binary(content) = &mut this.content {
                    content.difference = Some(Arc::new(match result {
                        Some(d) => binary::DifferenceImage::Ready {
                            percent: d.percent(),
                            image: Arc::new(Image::from_bytes(gpui::ImageFormat::Png, d.png)),
                        },
                        None => binary::DifferenceImage::Failed,
                    }));
                }
                cx.notify();
            });
        }));
    }

    /// Cierra la vista y avisa al workspace.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.target.take().is_some() {
            self.load_task = None;
            self.search = None;
            self.open_error = None;
            self.held = None;
            self.content = Content::Loading;
            self.state
                .update(cx, |state, cx| state.set_files(Vec::new(), cx));
            cx.emit(DiffViewEvent::Closed);
            cx.notify();
        }
    }

    /// Aplica preferencias que llegan de fuera (archivo de ajustes).
    pub fn set_settings(&mut self, settings: DiffSettings, cx: &mut Context<Self>) {
        if settings == self.settings {
            return;
        }
        // Ocultar o mostrar los espacios, o cambiar la tabulación, exige
        // recalcular el diff.
        let rediff = settings.ignore_whitespace != self.settings.ignore_whitespace
            || settings.tab_size() != self.settings.tab_size();
        let wants_difference = settings.image_mode == ImageDiffMode::Difference
            && self.settings.image_mode != ImageDiffMode::Difference;
        let new_mode = mode(settings.layout);
        let new_context = context_lines(&settings);
        self.state.update(cx, |state, cx| {
            if state.mode() != new_mode {
                state.set_mode(new_mode, cx);
            }
            if state.context_lines() != new_context {
                state.set_context_lines(new_context, cx);
            }
        });
        self.settings = settings;
        if rediff && let Some(target) = self.target.clone() {
            let reader = self.reader.clone();
            let ignore_whitespace = self.settings.ignore_whitespace;
            let tab_size = self.settings.tab_size();
            let task = cx.background_spawn(async move {
                load_with(reader.as_ref(), &target, ignore_whitespace, tab_size)
            });
            self.load_task = Some(cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this, cx| this.apply_settled(result, cx));
            }));
        }
        if wants_difference {
            self.ensure_difference(cx);
        }
        cx.notify();
    }

    /// Como [`Self::apply`], sin ventana (el foco no cambia al recalcular).
    fn apply_settled(&mut self, result: Result<Loaded, GitError>, cx: &mut Context<Self>) {
        let still_wanted = match (&result, &self.target) {
            (Ok(loaded), Some(target)) => loaded.diff.path == target.path,
            (Err(_), Some(_)) => true,
            (_, None) => false,
        };
        if !still_wanted {
            return;
        }
        match result {
            Ok(loaded) if loaded.diff.submodule => {
                self.content = Content::Submodule(Arc::new(loaded.diff), loaded.submodule);
            }
            Ok(loaded) if !loaded.is_binary() => {
                self.whitespace_hidden = loaded.whitespace_hidden;
                self.show_files(&loaded.diff, loaded.files, cx);
                self.content = Content::Text(Arc::new(loaded.diff));
            }
            Ok(_) => {}
            Err(err) => self.content = Content::Failed(err.to_string().into()),
        }
        self.refresh_search(cx);
        cx.notify();
    }

    /// Cambia preferencias como lo hace la barra: las aplica y avisa al workspace.
    pub fn change_settings(
        &mut self,
        change: impl FnOnce(&mut DiffSettings),
        cx: &mut Context<Self>,
    ) {
        let mut settings = self.settings.clone();
        change(&mut settings);
        if settings != self.settings {
            self.set_settings(settings.clone(), cx);
            cx.emit(DiffViewEvent::SettingsChanged(settings));
        }
    }

    /// Abre el archivo `delta` posiciones antes o después en el commit.
    pub fn step_file(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = &self.target else { return };
        let Some(next) = neighbor(&target.files, &target.path, delta) else {
            return;
        };
        let next = DiffTarget {
            commit: target.commit,
            base: target.base,
            path: next.clone(),
            files: target.files.clone(),
            wip: target.wip,
        };
        self.open(next, window, cx);
    }

    fn position(&self) -> Option<(usize, usize)> {
        let target = self.target.as_ref()?;
        let ix = target.files.iter().position(|p| *p == target.path)?;
        Some((ix, target.files.len()))
    }

    /// El lado nuevo es un commit (no el WIP ni el árbol de trabajo): tiene
    /// sentido pedir su historial o su blame.
    fn commit_side(&self) -> bool {
        self.target
            .as_ref()
            .is_some_and(|t| t.wip.is_none() && !t.is_workdir())
    }

    /// Salta al cambio siguiente (`true`) o anterior del diff de texto.
    pub fn step_change(&mut self, forward: bool, cx: &mut Context<Self>) {
        if !self.is_text() {
            return;
        }
        self.state.update(cx, |state, cx| {
            if forward {
                state.next_change(cx);
            } else {
                state.previous_change(cx);
            }
        });
    }

    /// Abre la búsqueda (o la enfoca si ya estaba abierta).
    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_text() {
            return;
        }
        if self.search.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder(t("diff.search_placeholder")));
            let subscription = cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => {
                        this.refresh_search(cx);
                        this.step_match(0, cx);
                    }
                    InputEvent::PressEnter { shift, .. } => {
                        this.step_match(if *shift { -1 } else { 1 }, cx);
                    }
                    InputEvent::Focus | InputEvent::Blur => {}
                },
            );
            self.search = Some(SearchState {
                input,
                matches: Vec::new(),
                current: None,
                _subscription: subscription,
            });
        }
        if let Some(search) = &self.search {
            let focus = search.input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Cierra la búsqueda y devuelve el foco al diff.
    pub fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.take().is_some() {
            let focus = self.state.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
        }
    }

    /// Escribe una búsqueda, como si la tecleara el usuario.
    pub fn set_search_query(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_search(window, cx);
        if let Some(search) = &self.search {
            search.input.update(cx, |input, cx| {
                input.set_value(query.to_owned(), window, cx);
            });
        }
        self.refresh_search(cx);
        self.step_match(0, cx);
    }

    /// Coincidencias de la búsqueda y la actual, si hay búsqueda abierta.
    pub fn search_results(&self) -> Option<(usize, Option<usize>)> {
        self.search.as_ref().map(|s| (s.matches.len(), s.current))
    }

    /// Recalcula las coincidencias sobre las líneas del diff.
    fn refresh_search(&mut self, cx: &mut Context<Self>) {
        let Some(query) = self
            .search
            .as_ref()
            .map(|s| s.input.read(cx).value().to_string())
        else {
            return;
        };
        let matches = if self.is_text() {
            let state = self.state.read(cx);
            search::find(
                state
                    .files()
                    .iter()
                    .flat_map(DiffFile::source_lines)
                    .map(|(pos, text)| (pos, text.as_ref())),
                &query,
            )
        } else {
            Vec::new()
        };
        if let Some(search) = &mut self.search {
            search.matches = matches;
            search.current = None;
        }
        cx.notify();
    }

    /// Va a la coincidencia siguiente (`1`), anterior (`-1`) o a la primera (`0`).
    pub fn step_match(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(search) = &mut self.search else {
            return;
        };
        search.current = search::step(search.current, search.matches.len(), delta);
        let position = search
            .current
            .and_then(|ix| search.matches.get(ix))
            .map(|m| m.line.clone());
        if let Some(position) = position {
            self.state
                .update(cx, |state, cx| state.scroll_to_line(position, cx));
        }
        cx.notify();
    }

    /// Resaltado de las coincidencias; la actual, más intensa.
    fn search_highlights(&self, cx: &App) -> Vec<DiffSpanHighlight> {
        let Some(search) = &self.search else {
            return Vec::new();
        };
        let theme = cx.theme();
        search
            .matches
            .iter()
            .enumerate()
            .map(|(ix, m)| {
                let highlight = DiffSpanHighlight::new(m.line.clone(), m.span.clone());
                if search.current == Some(ix) {
                    highlight
                        .with_background(theme.warning)
                        .with_foreground(theme.warning_foreground)
                } else {
                    highlight
                }
            })
            .collect()
    }

    /// Posición del deslizador de imágenes, de 0 a 1.
    fn image_ratio(&self, cx: &App) -> f32 {
        (self.image_slider.read(cx).value().start() / 100.).clamp(0., 1.)
    }

    /// Se puede abrir ese lado con el programa del sistema: hay blob, objeto
    /// LFS descargado o archivo en disco.
    fn can_open(&self, content: &BinaryContent, side: LineSide) -> bool {
        let diff = &content.diff;
        let lfs_local = content.lfs.as_ref().is_some_and(|l| match side {
            LineSide::Old => l.old_local.is_some(),
            LineSide::New => l.new_local.is_some(),
        });
        let on_disk = side == LineSide::New
            && self
                .target
                .as_ref()
                .is_some_and(|t| t.wip == Some(WipSide::Unstaged) || t.is_workdir());
        match side {
            _ if content.lfs.is_some() => lfs_local || on_disk,
            LineSide::Old => diff.old_blob.is_some(),
            LineSide::New => diff.new_blob.is_some() || on_disk,
        }
    }

    /// Abre un lado del binario con el programa predeterminado del sistema.
    pub fn open_external(&mut self, side: LineSide, cx: &mut Context<Self>) {
        let (Some(target), Content::Binary(content)) = (self.target.clone(), &self.content) else {
            return;
        };
        let reader = self.reader.clone();
        let diff = content.diff.clone();
        let lfs = content.lfs.clone();
        let task = cx.background_spawn(async move {
            let path = binary::external_file(reader.as_ref(), &target, &diff, lfs.as_ref(), side)
                .map_err(|err| err.to_string())?;
            freekraken_launcher::open_default(&path).map_err(|err| err.to_string())
        });
        self.open_error = None;
        self.open_task = Some(cx.spawn(async move |this, cx| {
            if let Err(err) = task.await {
                tracing::warn!(%err, "no se pudo abrir el binario");
                let _ = this.update(cx, |this, cx| {
                    this.open_error = Some(t_with("diff.open_failed", &[("error", &err)]).into());
                    cx.notify();
                });
            }
        }));
    }

    /// «base → destino» al comparar dos commits o un commit con el disco.
    fn compared_label(&self) -> Option<String> {
        let target = self.target.as_ref().filter(|t| t.wip.is_none())?;
        let base = target.base?;
        let to = if target.is_workdir() {
            t("diff.workdir")
        } else {
            target.commit.short(7)
        };
        Some(format!("{} → {to}", base.short(7)))
    }

    /// Lado del WIP que se muestra, si es un diff de cambios sin commitear.
    pub fn wip_side(&self) -> Option<WipSide> {
        self.target.as_ref().and_then(|t| t.wip)
    }

    /// Líneas cambiadas dentro de la selección del gutter.
    pub fn selection_picks(&self, cx: &App) -> Vec<(usize, Vec<usize>)> {
        let (Some(diff), Some(range)) = (self.file_diff(), self.state.read(cx).selected_lines())
        else {
            return Vec::new();
        };
        let to_u32 = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        changes_between(
            diff,
            (line_side(range.side()), to_u32(range.start())),
            (line_side(range.end_side()), to_u32(range.end())),
        )
    }

    /// Stagea (o quita del stage) las líneas elegidas; con `discard`, las
    /// descarta del árbol de trabajo.
    pub fn apply_picks(
        &mut self,
        picks: &[(usize, Vec<usize>)],
        discard: bool,
        cx: &mut Context<Self>,
    ) {
        let (Some(side), Some(diff)) = (self.wip_side(), self.file_diff()) else {
            return;
        };
        // (parche invertido, al índice, `git apply --reverse`)
        let (reverse_patch, cached, reverse) = match (side, discard) {
            (WipSide::Unstaged, false) => (false, true, false),
            (WipSide::Unstaged, true) => (true, false, true),
            (WipSide::Staged, _) => (true, true, true),
        };
        let Some(patch) = partial_patch_picks(diff, picks, reverse_patch) else {
            return;
        };
        self.state
            .update(cx, |state, cx| state.set_selected_lines(None, cx));
        cx.emit(DiffViewEvent::ApplyPatch {
            patch,
            cached,
            reverse,
        });
    }

    /// Pide guardar en un stash las líneas elegidas (solo sin preparar).
    pub fn stash_picks(&mut self, picks: &[(usize, Vec<usize>)], cx: &mut Context<Self>) {
        if self.wip_side() != Some(WipSide::Unstaged) {
            return;
        }
        let Some(patch) = self
            .file_diff()
            .and_then(|diff| partial_patch_picks(diff, picks, false))
        else {
            return;
        };
        self.state
            .update(cx, |state, cx| state.set_selected_lines(None, cx));
        cx.emit(DiffViewEvent::StashPatch { patch });
    }

    /// Diff de un commit con su padre, de texto: sus bloques se pueden
    /// revertir en el árbol de trabajo (DIFF-12).
    pub fn can_revert_lines(&self) -> bool {
        self.target
            .as_ref()
            .is_some_and(|t| t.wip.is_none() && t.base.is_none() && !t.commit.is_zero())
            && self.can_pick_lines()
    }

    /// Deshace en el árbol de trabajo las líneas elegidas del commit (como
    /// descartar: el parche invertido, aplicado al revés).
    pub fn revert_picks(&mut self, picks: &[(usize, Vec<usize>)], cx: &mut Context<Self>) {
        if !self.can_revert_lines() {
            return;
        }
        let Some(diff) = self.file_diff() else { return };
        let Some(patch) = partial_patch_picks(diff, picks, true) else {
            return;
        };
        self.state
            .update(cx, |state, cx| state.set_selected_lines(None, cx));
        cx.emit(DiffViewEvent::ApplyPatch {
            patch,
            cached: false,
            reverse: true,
        });
    }

    /// Revierte el bloque de cambios `block` del commit.
    pub fn revert_block(&mut self, block: usize, cx: &mut Context<Self>) {
        let Some(diff) = self.file_diff() else { return };
        let Some(pick) = change_blocks(diff).into_iter().nth(block) else {
            return;
        };
        self.revert_picks(&[pick], cx);
    }

    /// Pide el historial del archivo hasta el commit mostrado.
    fn show_history(&mut self, cx: &mut Context<Self>) {
        if let Some(target) = &self.target {
            cx.emit(DiffViewEvent::ShowHistory {
                commit: target.commit,
                path: target.path.clone(),
            });
        }
    }

    /// Pide el blame del archivo en el commit mostrado (si no lo borra).
    fn show_blame(&mut self, cx: &mut Context<Self>) {
        let Some(target) = &self.target else { return };
        let deleted = self
            .file_diff()
            .is_some_and(|d| d.status == FileStatus::Deleted);
        if !deleted {
            cx.emit(DiffViewEvent::ShowBlame {
                commit: target.commit,
                path: target.path.clone(),
            });
        }
    }

    /// Pide abrir el archivo en la herramienta de diff externa.
    pub fn open_in_diff_tool(&mut self, cx: &mut Context<Self>) {
        let Some(target) = &self.target else { return };
        let (commit, base) = match target.wip {
            Some(_) => (None, None),
            None if target.is_workdir() => (None, target.base),
            None => (Some(target.commit), target.base),
        };
        cx.emit(DiffViewEvent::External {
            path: target.path.clone(),
            commit,
            base,
        });
    }

    /// Aplica a las líneas seleccionadas la acción del lado del WIP.
    pub fn apply_selection(&mut self, discard: bool, cx: &mut Context<Self>) {
        let picks = self.selection_picks(cx);
        self.apply_picks(&picks, discard, cx);
    }

    /// Espacio: stagea (o quita del stage) las líneas elegidas o, sin
    /// selección, el único bloque del archivo.
    fn apply_lines(&mut self, cx: &mut Context<Self>) {
        if self.wip_side().is_none() || !self.can_pick_lines() {
            return;
        }
        if !self.selection_picks(cx).is_empty() {
            self.apply_selection(false, cx);
        } else if self.file_diff().map(|d| change_blocks(d).len()) == Some(1) {
            self.apply_block(0, cx);
        }
    }

    /// Líneas del bloque de cambios `block`.
    fn block_picks(&self, block: usize) -> Vec<(usize, Vec<usize>)> {
        self.file_diff()
            .and_then(|diff| change_blocks(diff).into_iter().nth(block))
            .into_iter()
            .collect()
    }

    /// Descarta del árbol de trabajo el bloque de cambios `block` (STAGE-04).
    pub fn discard_block(&mut self, block: usize, cx: &mut Context<Self>) {
        if self.wip_side() == Some(WipSide::Unstaged) {
            self.apply_picks(&self.block_picks(block), true, cx);
        }
    }

    /// Stagea o quita del stage el bloque de cambios `block`.
    pub fn apply_block(&mut self, block: usize, cx: &mut Context<Self>) {
        let Some(diff) = self.file_diff() else { return };
        let Some(pick) = change_blocks(diff).into_iter().nth(block) else {
            return;
        };
        self.apply_picks(&[pick], false, cx);
    }

    /// Acción sobre el archivo entero del WIP.
    pub fn file_action(&mut self, action: WipAction, cx: &mut Context<Self>) {
        let Some(target) = &self.target else { return };
        let Some(side) = target.wip else { return };
        cx.emit(DiffViewEvent::WipFile {
            path: target.path.clone(),
            side,
            action,
        });
    }

    /// Posición de la primera línea de cada bloque, para los marcadores.
    fn block_positions(&self, cx: &App) -> Vec<DiffLinePosition> {
        let Some(diff) = self.file_diff().filter(|_| self.can_pick_lines()) else {
            return Vec::new();
        };
        let Some(path) = self
            .state
            .read(cx)
            .files()
            .first()
            .map(|f| f.path().clone())
        else {
            return Vec::new();
        };
        change_blocks(diff)
            .into_iter()
            .filter_map(|(hunk, lines)| {
                let line = diff.hunks.get(hunk)?.lines.get(*lines.first()?)?;
                let (side, n) = if line.kind == DiffLineKind::Removed {
                    (DiffSide::Original, line.old_line?)
                } else {
                    (DiffSide::Modified, line.new_line?)
                };
                Some(DiffLinePosition::new(path.clone(), side, n as usize))
            })
            .collect()
    }

    /// Se pueden elegir líneas o bloques para stagearlos: archivo de texto
    /// modificado y con los espacios visibles (sin ellos el parche no casa).
    fn can_pick_lines(&self) -> bool {
        self.is_text()
            && !self.whitespace_hidden
            && self
                .file_diff()
                .is_some_and(|d| d.status == FileStatus::Modified)
    }

    #[allow(clippy::too_many_lines, reason = "render declarativo de la barra")]
    fn render_wip_actions(&self, side: WipSide, cx: &mut Context<Self>) -> impl IntoElement {
        let has_selection = !self.selection_picks(cx).is_empty();
        let partial = self.can_pick_lines();
        let whitespace_blocks = self.whitespace_hidden
            && self
                .file_diff()
                .is_some_and(|d| d.status == FileStatus::Modified);
        h_flex()
            .gap_1()
            .min_w_0()
            .when((partial && !has_selection) || whitespace_blocks, |this| {
                this.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t(if whitespace_blocks {
                            "diff.whitespace_no_lines"
                        } else {
                            "diff.lines_hint"
                        })),
                )
            })
            .map(|this| match side {
                WipSide::Unstaged => this
                    .when(partial && has_selection, |this| {
                        this.child(
                            Button::new("wip-stage-lines")
                                .small()
                                .outline()
                                .icon(Icon::new(IconName::Plus))
                                .label(t("diff.stage_lines"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.apply_selection(false, cx);
                                })),
                        )
                        .child(
                            Button::new("wip-discard-lines")
                                .small()
                                .outline()
                                .icon(Icon::new(IconName::Undo2))
                                .label(t("diff.discard_lines"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.apply_selection(true, cx);
                                })),
                        )
                        .child(
                            Button::new("wip-stash-lines")
                                .small()
                                .outline()
                                .icon(Icon::new(IconName::Archive))
                                .hint(t("diff.stash_lines"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let picks = this.selection_picks(cx);
                                    this.stash_picks(&picks, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("wip-stage-file")
                            .small()
                            .primary()
                            .icon(Icon::new(IconName::Plus))
                            .label(t("diff.stage_file"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.file_action(WipAction::Stage, cx);
                            })),
                    )
                    .child(
                        Button::new("wip-discard-file")
                            .small()
                            .ghost()
                            .icon(Icon::new(IconName::Undo2))
                            .hint(t("diff.discard_file"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.file_action(WipAction::Discard, cx);
                            })),
                    ),
                WipSide::Staged => this
                    .when(partial && has_selection, |this| {
                        this.child(
                            Button::new("wip-unstage-lines")
                                .small()
                                .outline()
                                .icon(Icon::new(IconName::Minus))
                                .label(t("diff.unstage_lines"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.apply_selection(false, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("wip-unstage-file")
                            .small()
                            .outline()
                            .icon(Icon::new(IconName::Minus))
                            .label(t("diff.unstage_file"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.file_action(WipAction::Unstage, cx);
                            })),
                    ),
            })
    }

    #[allow(clippy::too_many_lines, reason = "render declarativo de la barra")]
    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let diff = self.file_diff();
        let path = self
            .target
            .as_ref()
            .map_or_default(|t| t.path.display().to_string());
        // En paneles estrechos (historial, zoom alto) los controles pasan a
        // una segunda línea en vez de quedar cortados.
        h_flex()
            .min_h(px(36.))
            .py_1()
            .px_2()
            .gap_2()
            .flex_wrap()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .text_sm()
            .child(
                Button::new("diff-back")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ArrowLeft))
                    .hint(t("diff.back"))
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .when_some(diff, |this, diff| {
                this.child(
                    div()
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(status_color(diff.status, cx))
                        .child(diff.status.letter().to_string()),
                )
            })
            .child(div().min_w_0().truncate().child(path))
            .when_some(self.wip_side(), |this, side| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .px_1()
                        .rounded(theme.radius)
                        .bg(theme.muted)
                        .text_xs()
                        .child(match side {
                            WipSide::Staged => t("diff.wip_staged"),
                            WipSide::Unstaged => t("diff.wip_unstaged"),
                        }),
                )
            })
            .when_some(self.compared_label(), |this, label| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .px_1()
                        .rounded(theme.radius)
                        .bg(theme.muted)
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .child(label),
                )
            })
            .when_some(diff.and_then(|d| d.old_path.as_ref()), |this, old| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(t_with(
                            "diff.renamed_from",
                            &[("path", &old.display().to_string())],
                        )),
                )
            })
            .when_some(diff.filter(|_| self.is_text()), |this, diff| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.success)
                        .child(format!("+{}", diff.additions())),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.danger)
                        .child(format!("−{}", diff.deletions())),
                )
            })
            .child(div().flex_1())
            .when_some(self.wip_side(), |this, side| {
                this.child(self.render_wip_actions(side, cx))
            })
            .when(self.can_revert_lines(), |this| {
                let selected = !self.selection_picks(cx).is_empty();
                this.child(if selected {
                    Button::new("diff-revert-lines")
                        .small()
                        .outline()
                        .icon(Icon::new(IconName::Undo2))
                        .label(t("diff.revert_lines"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let picks = this.selection_picks(cx);
                            this.revert_picks(&picks, cx);
                        }))
                        .into_any_element()
                } else {
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t("diff.revert_hint"))
                        .into_any_element()
                })
            })
            .children(self.extra_actions.iter().enumerate().map(|(ix, action)| {
                let id = action.id.clone();
                Button::new(("diff-extra", ix))
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Puzzle))
                    .hint(action.title.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(target) = this.target.clone() {
                            cx.emit(DiffViewEvent::ExtraAction {
                                id: id.clone(),
                                target,
                            });
                        }
                    }))
            }))
            .child(
                Button::new("diff-external")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ExternalLink))
                    .hint(t("diff.external"))
                    .on_click(cx.listener(|this, _, _, cx| this.open_in_diff_tool(cx))),
            )
            .child(self.render_controls(cx))
    }

    /// Navegación entre archivos y opciones de presentación.
    #[allow(clippy::too_many_lines, reason = "render declarativo de la barra")]
    fn render_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let position = self.position();
        let at_first = position.is_none_or(|(ix, _)| ix == 0);
        let at_last = position.is_none_or(|(ix, total)| ix + 1 >= total);
        let layout = self.settings.layout;

        h_flex()
            .gap_2()
            .flex_wrap()
            .when_some(
                position.filter(|(_, total)| *total > 1),
                |this, (ix, total)| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t_with(
                                "diff.position",
                                &[("n", &(ix + 1).to_string()), ("total", &total.to_string())],
                            )),
                    )
                },
            )
            .child(
                Button::new("diff-prev")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ChevronUp))
                    .hint(t("diff.previous_file"))
                    .disabled(at_first)
                    .on_click(cx.listener(|this, _, window, cx| this.step_file(-1, window, cx))),
            )
            .child(
                Button::new("diff-next")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ChevronDown))
                    .hint(t("diff.next_file"))
                    .disabled(at_last)
                    .on_click(cx.listener(|this, _, window, cx| this.step_file(1, window, cx))),
            )
            .child(self.render_change_nav(cx))
            .when(self.history_button && self.commit_side(), |this| {
                this.child(
                    Button::new("diff-history")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::FileClock))
                        .hint(t("diff.history"))
                        .on_click(cx.listener(|this, _, _, cx| this.show_history(cx))),
                )
            })
            .when(self.commit_side(), |this| {
                this.child(
                    Button::new("diff-blame")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::ScanText))
                        .hint(t("diff.blame"))
                        .on_click(cx.listener(|this, _, _, cx| this.show_blame(cx))),
                )
            })
            .child(
                ButtonGroup::new("diff-layout")
                    .small()
                    .outline()
                    .child(
                        Button::new("diff-unified")
                            .icon(Icon::new(IconName::Rows2))
                            .label(t("diff.unified"))
                            .hint(t("diff.unified_hint"))
                            .selected(layout == DiffLayout::Unified),
                    )
                    .child(
                        Button::new("diff-inline")
                            .icon(Icon::new(IconName::FileText))
                            .label(t("diff.inline"))
                            .hint(t("diff.inline_hint"))
                            .selected(layout == DiffLayout::Inline),
                    )
                    .child(
                        Button::new("diff-split")
                            .icon(Icon::new(IconName::Columns2))
                            .label(t("diff.split"))
                            .hint(t("diff.split_hint"))
                            .selected(layout == DiffLayout::Split),
                    )
                    .on_click(cx.listener(|this, clicked: &Vec<usize>, _, cx| {
                        let layout = if clicked.contains(&2) {
                            DiffLayout::Split
                        } else if clicked.contains(&1) {
                            DiffLayout::Inline
                        } else {
                            DiffLayout::Unified
                        };
                        this.change_settings(|s| s.layout = layout, cx);
                    })),
            )
            .child(
                Button::new("diff-full-file")
                    .small()
                    .outline()
                    .icon(Icon::new(IconName::UnfoldVertical))
                    .hint(t("diff.full_file"))
                    .selected(self.settings.full_file)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.change_settings(|s| s.full_file = !s.full_file, cx);
                    })),
            )
            .child(
                Button::new("diff-wrap")
                    .small()
                    .outline()
                    .icon(Icon::new(IconName::TextWrap))
                    .hint(t("diff.wrap"))
                    .selected(self.settings.wrap)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.change_settings(|s| s.wrap = !s.wrap, cx);
                    })),
            )
            .child(
                Button::new("diff-whitespace")
                    .small()
                    .outline()
                    .icon(Icon::new(IconName::Space))
                    .hint(t("diff.ignore_whitespace"))
                    .selected(self.settings.ignore_whitespace)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.change_settings(|s| s.ignore_whitespace = !s.ignore_whitespace, cx);
                    })),
            )
            .child({
                let view = cx.entity();
                let current = self.settings.tab_size();
                Button::new("diff-tab-size")
                    .small()
                    .outline()
                    .icon(Icon::new(IconName::ArrowRightToLine))
                    .label(t_with("diff.tab_size", &[("n", &current.to_string())]))
                    .hint(t("diff.tab_size_hint"))
                    .dropdown_menu(move |menu, _, _| {
                        [2u8, 3, 4, 8].into_iter().fold(menu, |menu, n| {
                            let view = view.clone();
                            menu.item(
                                PopupMenuItem::new(n.to_string())
                                    .checked(usize::from(n) == current)
                                    .on_click(move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            this.change_settings(|s| s.tab_size = n, cx);
                                        });
                                    }),
                            )
                        })
                    })
            })
            .child(
                Button::new("diff-minimap")
                    .small()
                    .outline()
                    .icon(Icon::new(IconName::Map))
                    .hint(t("diff.minimap"))
                    .selected(self.settings.show_minimap)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.change_settings(|s| s.show_minimap = !s.show_minimap, cx);
                    })),
            )
    }

    /// Minimapa del archivo: líneas añadidas y quitadas y coincidencias de la
    /// búsqueda; un clic lleva a esa línea (DIFF-06).
    ///
    /// Devuelve también la fila del minimapa de cada línea, para las sondas
    /// que anotan la zona visible (ver [`visible`]).
    fn render_minimap(
        &self,
        diff: &FileDiff,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, ProbeRows)> {
        let path = self.state.read(cx).files().first()?.path().clone();
        let lines = display::minimap_lines(diff);
        if lines.is_empty() {
            return None;
        }
        let rows: ProbeRows = Rc::new(
            lines
                .iter()
                .enumerate()
                .map(|(row, l)| {
                    let side = if l.old_side {
                        DiffSide::Original
                    } else {
                        DiffSide::Modified
                    };
                    (
                        DiffLinePosition::new(path.clone(), side, l.line as usize),
                        row,
                    )
                })
                .collect(),
        );
        let theme = cx.theme();
        let mut marks: Vec<MinimapMark> = lines
            .iter()
            .enumerate()
            .filter_map(|(row, l)| {
                let color = match l.kind {
                    DiffLineKind::Added => theme.success,
                    DiffLineKind::Removed => theme.danger,
                    DiffLineKind::Context => return None,
                };
                Some(MinimapMark {
                    row,
                    color,
                    strong: false,
                })
            })
            .collect();
        if let Some(search) = &self.search {
            let row_of = |side: DiffSide, n: usize| {
                lines.iter().position(|l| {
                    l.line as usize == n && l.old_side == (side == DiffSide::Original)
                })
            };
            marks.extend(search.matches.iter().filter_map(|m| {
                let p = &m.line;
                Some(MinimapMark {
                    row: row_of(p.side(), p.line())?,
                    color: theme.warning,
                    strong: true,
                })
            }));
        }
        let total = lines.len();
        let lines = Arc::new(lines);
        let state = self.state.clone();
        let visible = self.visible.clone();
        let minimap = freekraken_ui::minimap_live(
            "diff-minimap",
            total,
            Arc::new(marks),
            move || visible.take(),
            MinimapColors {
                background: theme.secondary,
                viewport: theme.muted_foreground.opacity(0.25),
            },
            move |row, _, cx| {
                let Some(line) = lines.get(row) else { return };
                let side = if line.old_side {
                    DiffSide::Original
                } else {
                    DiffSide::Modified
                };
                let position = DiffLinePosition::new(path.clone(), side, line.line as usize);
                state.update(cx, |state, cx| state.scroll_to_line(position, cx));
            },
        )
        .into_any_element();
        Some((minimap, rows))
    }

    /// Cambio anterior y siguiente y la búsqueda (solo en diffs de texto).
    fn render_change_nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let text = self.is_text();
        h_flex()
            .child(
                Button::new("diff-prev-change")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ArrowUp))
                    .hint(t("diff.previous_change"))
                    .disabled(!text)
                    .on_click(cx.listener(|this, _, _, cx| this.step_change(false, cx))),
            )
            .child(
                Button::new("diff-next-change")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ArrowDown))
                    .hint(t("diff.next_change"))
                    .disabled(!text)
                    .on_click(cx.listener(|this, _, _, cx| this.step_change(true, cx))),
            )
            .child(
                Button::new("diff-search")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Search))
                    .hint(t("diff.search"))
                    .disabled(!text)
                    .selected(self.search.is_some())
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.search.is_some() {
                            this.close_search(window, cx);
                        } else {
                            this.open_search(window, cx);
                        }
                    })),
            )
    }

    /// Caja de búsqueda con el contador y las flechas.
    fn render_search(search: &SearchState, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let total = search.matches.len();
        let count = match (search.current, total) {
            (_, 0) if search.input.read(cx).value().is_empty() => String::new(),
            (_, 0) => t("diff.search_none"),
            (Some(ix), _) => t_with(
                "diff.search_count",
                &[("n", &(ix + 1).to_string()), ("total", &total.to_string())],
            ),
            (None, _) => t_with(
                "diff.search_count",
                &[("n", "0"), ("total", &total.to_string())],
            ),
        };
        h_flex()
            .key_context(SEARCH_CONTEXT)
            .on_action(cx.listener(|this, _: &CloseSearch, window, cx| {
                this.close_search(window, cx);
            }))
            .h(px(34.))
            .flex_shrink_0()
            .px_2()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .child(
                div().w(px(320.)).flex_shrink_1().child(
                    Input::new(&search.input)
                        .small()
                        .prefix(Icon::new(IconName::Search).xsmall()),
                ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(count),
            )
            .child(
                Button::new("diff-prev-match")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::ChevronUp))
                    .hint(t("diff.previous_match"))
                    .disabled(total == 0)
                    .on_click(cx.listener(|this, _, _, cx| this.step_match(-1, cx))),
            )
            .child(
                Button::new("diff-next-match")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::ChevronDown))
                    .hint(t("diff.next_match"))
                    .disabled(total == 0)
                    .on_click(cx.listener(|this, _, _, cx| this.step_match(1, cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("diff-close-search")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::X))
                    .hint(t("diff.close_search"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_search(window, cx))),
            )
    }

    #[allow(clippy::too_many_lines, reason = "una rama por tipo de contenido")]
    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.content {
            Content::Loading => message(t("diff.loading"), cx),
            Content::Failed(err) => message(err.clone(), cx),
            Content::Text(diff)
                if self.whitespace_hidden && !diff.has_changes() && !diff.hunks.is_empty() =>
            {
                message(t("diff.whitespace_only"), cx)
            }
            Content::Text(file_diff) if self.held.is_some() => {
                let lines = display::line_count(file_diff).to_string();
                v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t_with("diff.large", &[("lines", &lines)]))
                    .child(
                        Button::new("diff-show-large")
                            .small()
                            .outline()
                            .label(t("diff.show_anyway"))
                            .on_click(cx.listener(|this, _, _, cx| this.show_held(cx))),
                    )
                    .into_any_element()
            }
            Content::Text(file_diff) => {
                let (minimap, probes) = self
                    .settings
                    .show_minimap
                    .then(|| self.render_minimap(file_diff, cx))
                    .flatten()
                    .unzip();
                let (separator, indicator) = decorations(self.settings.layout);
                let diff = Diff::new(&self.state)
                    .header_visible(false)
                    .line_number(self.settings.line_numbers)
                    .hunk_separator(separator)
                    .change_indicator(indicator)
                    .soft_wrap(self.settings.wrap)
                    .hover_highlight(DiffHoverHighlight::Line)
                    .span_highlights(self.search_highlights(cx))
                    .size_full();
                let body = if let Some(side) = self.wip_side() {
                    let view = cx.entity().downgrade();
                    div()
                        .id("wip-diff-body")
                        .size_full()
                        .child(self.with_markers(diff, self.block_markers(side, cx), probes))
                        .context_menu(move |popup, _, cx| match view.upgrade() {
                            Some(view) => wip_menu(&view, side, popup, cx),
                            None => popup,
                        })
                        .into_any_element()
                } else {
                    let real = if self.can_revert_lines() {
                        self.revert_markers(cx)
                    } else {
                        None
                    };
                    let view = cx.entity().downgrade();
                    div()
                        .id("commit-diff-body")
                        .size_full()
                        .child(self.with_markers(diff, real, probes))
                        .context_menu(move |popup, _, cx| match view.upgrade() {
                            Some(view) => commit_menu(&view, popup, cx),
                            None => popup,
                        })
                        .into_any_element()
                };
                // Con otra tabulación, copiar devuelve las tabulaciones
                // (el componente pinta espacios). Va en la fase de captura
                // para adelantarse a la copia del componente.
                let body = div()
                    .id("diff-text")
                    .size_full()
                    .capture_action(cx.listener(|this, _: &Copy, window, cx| {
                        this.copy_with_tabs(window, cx);
                    }))
                    .child(body);
                match minimap {
                    Some(minimap) => h_flex()
                        .size_full()
                        .items_stretch()
                        .child(
                            div()
                                .id("diff-with-minimap")
                                .debug_selector(|| "diff-with-minimap".into())
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                // La rueda mueve la lista sin repintar sus
                                // filas: se repinta la vista para que las
                                // sondas anoten la zona visible nueva.
                                .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
                                .child(body),
                        )
                        .child(minimap)
                        .into_any_element(),
                    None => body.into_any_element(),
                }
            }
            Content::Binary(content) => self.render_binary(content, cx),
            Content::Submodule(diff, state) => Self::render_submodule(diff, state.as_ref(), cx),
        }
    }

    /// Submódulo: commit registrado antes y después, el que tiene sacado
    /// en disco y si tiene cambios, con un botón para abrirlo.
    fn render_submodule(
        diff: &FileDiff,
        state: Option<&SubmoduleState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let mono = theme.mono_font_family.clone();
        let muted = theme.muted_foreground;
        let row = |label: String, oid: Option<Oid>| {
            h_flex()
                .gap_2()
                .child(div().w(px(150.)).text_color(muted).child(label))
                .child(
                    div()
                        .font_family(mono.clone())
                        .child(oid.map_or_else(|| t("diff.submodule_none"), |oid| oid.short(12))),
                )
        };
        let path = diff.path.clone();
        let mut panel = v_flex()
            .gap_2()
            .p_4()
            .text_sm()
            .child(
                h_flex()
                    .gap_2()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(Icon::new(IconName::Package))
                    .child(t_with(
                        "diff.submodule_title",
                        &[("path", &diff.path.display().to_string())],
                    )),
            )
            .child(row(t("diff.submodule_old"), diff.old_blob))
            .child(row(t("diff.submodule_new"), diff.new_blob));
        panel = match state {
            Some(state) => {
                let dirty = !state.changes.is_clean();
                panel
                    .child(row(t("diff.submodule_checked_out"), state.head))
                    .child(
                        div()
                            .text_xs()
                            .text_color(if dirty { theme.warning } else { muted })
                            .child(if dirty {
                                t_with(
                                    "diff.submodule_dirty",
                                    &[("count", &state.changes.total().to_string())],
                                )
                            } else {
                                t("diff.submodule_clean")
                            }),
                    )
                    .child(
                        h_flex().child(
                            Button::new("diff-open-submodule")
                                .small()
                                .outline()
                                .icon(Icon::new(IconName::FolderGit2))
                                .label(t("diff.submodule_open"))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(DiffViewEvent::OpenSubmodule(path.clone()));
                                })),
                        ),
                    )
            }
            None => panel.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(t("diff.submodule_not_initialized")),
            ),
        };
        div().size_full().child(panel).into_any_element()
    }
}

/// Cómo se pinta una marca del margen.
type MarkerRender = Rc<dyn Fn(&DiffGutterMarker, &mut Window, &mut App) -> AnyElement>;
/// Marcas del margen y cómo se pintan.
type Markers = (Vec<DiffGutterMarker>, MarkerRender);
/// Fila del minimapa de cada línea del diff.
type ProbeRows = Rc<HashMap<DiffLinePosition, usize>>;

impl DiffView {
    /// Botón en el gutter al inicio de cada bloque del commit para
    /// revertirlo en el árbol de trabajo.
    fn revert_markers(&self, cx: &mut Context<Self>) -> Option<Markers> {
        let positions = Rc::new(self.block_positions(cx));
        if positions.is_empty() {
            return None;
        }
        let tooltip: SharedString = t("diff.revert_block").into();
        let markers: Vec<DiffGutterMarker> = positions
            .iter()
            .enumerate()
            .map(|(ix, pos)| {
                DiffGutterMarker::new(("revert-block", ix), pos.clone()).with_label(tooltip.clone())
            })
            .collect();
        let this = cx.entity().downgrade();
        let render: MarkerRender = Rc::new(move |marker, _, _| {
            let block = positions.iter().position(|p| p == marker.position());
            let this = this.clone();
            Button::new(marker.id().clone())
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::Undo2))
                .tooltip(marker.label().clone())
                .on_click(move |_, _, cx| {
                    if let Some(block) = block {
                        let _ = this.update(cx, |this, cx| this.revert_block(block, cx));
                    }
                })
                .into_any_element()
        });
        Some((markers, render))
    }

    /// Botón en el gutter al inicio de cada bloque para stagearlo o quitarlo.
    fn block_markers(&self, side: WipSide, cx: &mut Context<Self>) -> Option<Markers> {
        let positions = Rc::new(self.block_positions(cx));
        if positions.is_empty() {
            return None;
        }
        let (icon, tooltip) = match side {
            WipSide::Unstaged => (IconName::Plus, t("diff.stage_block_more")),
            WipSide::Staged => (IconName::Minus, t("diff.unstage_block")),
        };
        let markers: Vec<DiffGutterMarker> = positions
            .iter()
            .enumerate()
            .map(|(ix, pos)| {
                DiffGutterMarker::new(("wip-block", ix), pos.clone()).with_label(tooltip.clone())
            })
            .collect();
        let this = cx.entity().downgrade();
        let render: MarkerRender = Rc::new(move |marker, _, cx| {
            let block = positions.iter().position(|p| p == marker.position());
            let menu_view = this.clone();
            let this = this.clone();
            let button = Button::new(marker.id().clone())
                .ghost()
                .xsmall()
                .icon(Icon::new(icon))
                .tooltip(marker.label().clone())
                .on_click(move |_, _, cx| {
                    if let Some(block) = block {
                        let _ = this.update(cx, |this, cx| this.apply_block(block, cx));
                    }
                });
            let Some(block) = block.filter(|_| side == WipSide::Unstaged) else {
                return button.into_any_element();
            };
            // En el carril solo cabe un botón: el resto va en su menú.
            div()
                .id(("wip-block-menu", block))
                // El menú no hereda la letra del código.
                .font_family(cx.theme().font_family.clone())
                .child(button)
                .context_menu(move |popup, _, _| block_menu(&menu_view, block, popup))
                .into_any_element()
        });
        Some((markers, render))
    }

    /// Pone en el margen los botones de cada bloque (`real`) y, con el
    /// minimapa abierto, una sonda vacía en cada línea que anota qué filas
    /// se pintan (ver [`visible`]). Las sondas no llevan etiqueta; los
    /// botones, sí.
    fn with_markers(&self, diff: Diff, real: Option<Markers>, probes: Option<ProbeRows>) -> Diff {
        let (mut markers, real_render) = real.unzip();
        let markers_ref = markers.get_or_insert_with(Vec::new);
        if let Some(rows) = &probes {
            // Un botón y una sonda en la misma línea: se queda el botón
            // (el primero de la lista), que también anota su fila.
            markers_ref.extend(rows.iter().map(|(position, row)| {
                DiffGutterMarker::new(("diff-probe", *row), position.clone())
            }));
        }
        let Some(markers) = markers.filter(|m| !m.is_empty()) else {
            return diff;
        };
        let visible = self.visible.clone();
        diff.gutter_markers(markers)
            .render_gutter_marker(move |marker, window, cx| {
                if let Some(row) = probes.as_ref().and_then(|rows| rows.get(marker.position())) {
                    visible.record(*row);
                }
                match &real_render {
                    Some(render) if !marker.label().is_empty() => render(marker, window, cx),
                    _ => div().into_any_element(),
                }
            })
    }

    /// Copia la selección con sus tabulaciones si la tabulación no es la
    /// nativa; si no, deja que copie el componente.
    fn copy_with_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Content::Text(diff) = &self.content else {
            return;
        };
        let state = self.state.read(cx);
        if !state.focus_handle(cx).contains_focused(window, cx) {
            return;
        }
        let copied = state.selected_text(cx);
        if let Some(text) = display::original_copy_text(diff, self.settings.tab_size(), &copied) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            cx.stop_propagation();
        }
    }
}

/// Menú del botón de un bloque sin preparar: stagearlo, descartarlo o
/// guardarlo en un stash.
fn block_menu(view: &WeakEntity<DiffView>, block: usize, popup: PopupMenu) -> PopupMenu {
    let item = |key: &str, run: fn(&mut DiffView, usize, &mut Context<DiffView>)| {
        let view = view.clone();
        PopupMenuItem::new(t(key)).on_click(move |_, _, cx| {
            let _ = view.update(cx, |this, cx| run(this, block, cx));
        })
    };
    popup
        .item(item("diff.stage_block", DiffView::apply_block))
        .item(item("diff.discard_block", DiffView::discard_block))
        .item(item("diff.stash_block", |this, block, cx| {
            let picks = this.block_picks(block);
            this.stash_picks(&picks, cx);
        }))
}

/// Entradas del menú comunes a todos los diffs de texto: copiar,
/// seleccionar todo y ver el archivo entero (DIFF-13).
fn text_items(view: &Entity<DiffView>, popup: PopupMenu, cx: &App) -> PopupMenu {
    let state = view.read(cx).state.clone();
    let folds = state.read(cx).context_lines().is_some();
    let popup = popup
        .action_context(state.read(cx).focus_handle(cx))
        .menu(t("diff.copy"), Box::new(Copy))
        .menu(t("diff.select_all"), Box::new(SelectAll));
    if !folds {
        return popup;
    }
    let expand = state.clone();
    popup
        .separator()
        .item(
            PopupMenuItem::new(t("diff.expand_all")).on_click(move |_, _, cx| {
                expand.update(cx, DiffState::expand_unchanged);
            }),
        )
        .item(
            PopupMenuItem::new(t("diff.collapse_all")).on_click(move |_, _, cx| {
                state.update(cx, DiffState::collapse_unchanged);
            }),
        )
}

/// Menú contextual del diff de un commit o de una comparación (DIFF-13).
fn commit_menu(view: &Entity<DiffView>, popup: PopupMenu, cx: &App) -> PopupMenu {
    let this = view.read(cx);
    let picks = if this.can_revert_lines() {
        Some(this.selection_picks(cx))
    } else {
        None
    };
    let (commit_side, has_history) = (this.commit_side(), this.history_button);
    let mut popup = text_items(view, popup, cx).separator();
    if let Some(picks) = picks {
        let view = view.clone();
        popup = popup.item(
            PopupMenuItem::new(t("diff.revert_lines"))
                .disabled(picks.is_empty())
                .on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| this.revert_picks(&picks, cx));
                }),
        );
    }
    for (key, run, shown) in [
        (
            "diff.history",
            DiffView::show_history as fn(&mut DiffView, &mut Context<DiffView>),
            commit_side && has_history,
        ),
        ("diff.blame", DiffView::show_blame, commit_side),
    ] {
        if shown {
            let view = view.clone();
            popup = popup
                .item(PopupMenuItem::new(t(key)).on_click(move |_, _, cx| view.update(cx, run)));
        }
    }
    let view = view.clone();
    popup.item(
        PopupMenuItem::new(t("diff.external_menu")).on_click(move |_, _, cx| {
            view.update(cx, DiffView::open_in_diff_tool);
        }),
    )
}

/// Menú contextual del diff del WIP: las mismas acciones que la barra, sobre
/// las líneas seleccionadas en el margen o el archivo entero.
fn wip_menu(view: &Entity<DiffView>, side: WipSide, popup: PopupMenu, cx: &App) -> PopupMenu {
    let this = view.read(cx);
    let partial = this.can_pick_lines();
    // La selección se toma al abrir el menú: el clic en una opción puede
    // llegar al diff y deshacerla antes de que se ejecute.
    let picks = Rc::new(if partial {
        this.selection_picks(cx)
    } else {
        Vec::new()
    });
    let has_selection = !picks.is_empty();
    let lines = |label: String, discard: bool| {
        let (view, picks) = (view.clone(), picks.clone());
        PopupMenuItem::new(label)
            .disabled(!has_selection)
            .on_click(move |_, _, cx| {
                view.update(cx, |this, cx| this.apply_picks(&picks, discard, cx));
            })
    };
    let stash = {
        let (view, picks) = (view.clone(), picks.clone());
        PopupMenuItem::new(t("diff.stash_lines"))
            .disabled(!has_selection)
            .on_click(move |_, _, cx| {
                view.update(cx, |this, cx| this.stash_picks(&picks, cx));
            })
    };
    let file = |label: String, action: WipAction| {
        let view = view.clone();
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            view.update(cx, |this, cx| this.file_action(action, cx));
        })
    };
    let popup = text_items(view, popup, cx).separator();
    match side {
        WipSide::Unstaged => popup
            .item(lines(t("diff.stage_lines"), false))
            .item(lines(t("diff.discard_lines"), true))
            .item(stash)
            .separator()
            .item(file(t("diff.stage_file"), WipAction::Stage))
            .item(file(t("diff.discard_file"), WipAction::Discard)),
        WipSide::Staged => popup
            .item(lines(t("diff.unstage_lines"), false))
            .separator()
            .item(file(t("diff.unstage_file"), WipAction::Unstage)),
    }
}

fn line_side(side: DiffSide) -> LineSide {
    match side {
        DiffSide::Original => LineSide::Old,
        DiffSide::Modified => LineSide::New,
    }
}

impl Render for DiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let searching = self
            .search
            .as_ref()
            .is_some_and(|s| s.input.read(cx).focus_handle(cx).is_focused(window));
        let context = if searching {
            CONTEXT.to_owned()
        } else {
            format!("{CONTEXT} {LINES_CONTEXT}")
        };
        v_flex()
            .id("diff-view")
            .key_context(context.as_str())
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().background)
            .on_action(cx.listener(|this, _: &CloseDiff, window, cx| {
                // Con la búsqueda abierta, Esc la cierra antes que el diff.
                if this.search.is_some() {
                    this.close_search(window, cx);
                } else {
                    this.close(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PreviousFile, window, cx| {
                this.step_file(-1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextFile, window, cx| this.step_file(1, window, cx)))
            .on_action(cx.listener(|this, _: &NextChange, _, cx| this.step_change(true, cx)))
            .on_action(cx.listener(|this, _: &PreviousChange, _, cx| {
                this.step_change(false, cx);
            }))
            .on_action(cx.listener(|this, _: &ApplyLines, _, cx| this.apply_lines(cx)))
            .on_action(cx.listener(|this, _: &OpenExternalDiff, _, cx| {
                this.open_in_diff_tool(cx);
            }))
            .on_action(cx.listener(|this, _: &SearchDiff, window, cx| {
                this.open_search(window, cx);
            }))
            .child(self.render_toolbar(cx))
            .when_some(self.search.as_ref(), |this, search| {
                this.child(Self::render_search(search, cx))
            })
            .child(div().flex_1().min_h_0().child(self.render_body(cx)))
    }
}

/// Archivo vecino en la lista del commit.
fn neighbor<'a>(files: &'a [PathBuf], current: &PathBuf, delta: isize) -> Option<&'a PathBuf> {
    let ix = files.iter().position(|p| p == current)?;
    files.get(ix.checked_add_signed(delta)?)
}

/// Calcula el diff y prepara lo que la vista necesita, fuera del hilo de la UI.
#[cfg(test)]
fn load(reader: &dyn RepoReader, target: &DiffTarget) -> Result<Loaded, GitError> {
    load_with(reader, target, false, display::NATIVE_TAB)
}

/// Como `load`, ocultando o no los cambios de espacios y con la tabulación
/// `tab_size`.
fn load_with(
    reader: &dyn RepoReader,
    target: &DiffTarget,
    ignore_whitespace: bool,
    tab_size: usize,
) -> Result<Loaded, GitError> {
    let mut diff = match (target.wip, target.base) {
        (Some(side), _) => reader.wip_file_diff(&target.path, side, FULL_CONTEXT)?,
        (None, Some(base)) => {
            reader.compare_file_diff(base, target.commit, &target.path, FULL_CONTEXT)?
        }
        (None, None) => reader.commit_file_diff(target.commit, &target.path, FULL_CONTEXT)?,
    };
    if diff.submodule {
        let submodule = reader.submodule_state(&diff.path).ok().flatten();
        return Ok(Loaded {
            diff,
            files: Vec::new(),
            old_image: None,
            new_image: None,
            lfs: None,
            submodule,
            whitespace_hidden: false,
        });
    }
    if diff.binary || diff.too_large {
        let image = |path: &std::path::Path, blob: Option<Oid>| -> Option<Arc<Image>> {
            if !preview::is_image(path) {
                return None;
            }
            let bytes = reader.blob(blob?, preview::MAX_IMAGE_BYTES).ok()??;
            preview::image_from_bytes(path, bytes).map(Arc::new)
        };
        let old_path = diff.old_path.as_deref().unwrap_or(&diff.path);
        let old_image = image(old_path, diff.old_blob);
        let new_image =
            image(&diff.path, diff.new_blob).or_else(|| worktree_image(reader, target, &diff));
        return Ok(Loaded {
            diff,
            files: Vec::new(),
            old_image,
            new_image,
            lfs: None,
            submodule: None,
            whitespace_hidden: false,
        });
    }
    if let Some(lfs) = binary::lfs_info(&diff, &reader.info().common_dir) {
        let old_path = diff.old_path.clone().unwrap_or_else(|| diff.path.clone());
        return Ok(Loaded {
            old_image: binary::lfs_image(&old_path, lfs.old_local.as_ref()),
            new_image: binary::lfs_image(&diff.path, lfs.new_local.as_ref()),
            diff,
            files: Vec::new(),
            lfs: Some(lfs),
            submodule: None,
            whitespace_hidden: false,
        });
    }
    if ignore_whitespace {
        diff = diff.ignoring_whitespace();
    }
    let shown = display::with_tab_size(&diff, tab_size);
    let files = DiffFile::parse(&shown.as_ref().unwrap_or(&diff).to_patch())
        .map_err(|err| GitError::Backend(err.message().to_string()))?;
    Ok(Loaded {
        diff,
        files,
        old_image: None,
        new_image: None,
        lfs: None,
        submodule: None,
        whitespace_hidden: ignore_whitespace,
    })
}

/// Imagen del árbol de trabajo (lado nuevo sin blob en el WIP o al comparar
/// con el disco).
fn worktree_image(
    reader: &dyn RepoReader,
    target: &DiffTarget,
    diff: &FileDiff,
) -> Option<Arc<Image>> {
    let on_disk =
        diff.new_blob.is_none() && (target.wip == Some(WipSide::Unstaged) || target.is_workdir());
    if !on_disk {
        return None;
    }
    if !preview::is_image(&diff.path) {
        return None;
    }
    let full = reader.info().workdir?.join(&diff.path);
    if std::fs::metadata(&full).ok()?.len() > preview::MAX_IMAGE_BYTES {
        return None;
    }
    preview::image_from_bytes(&diff.path, std::fs::read(full).ok()?).map(Arc::new)
}

fn message(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
        .into_any_element()
}

#[cfg(test)]
mod tests;

//! Vista del grafo de commits (docs/UI.md §5).
//!
//! Una fila por commit en una lista virtualizada. Cada fila pinta sus
//! segmentos de carril desde el layout precalculado en `repo_state`, así que
//! el coste de pintar no depende del tamaño del historial.

extern crate gpui_kit as gpui;

mod a11y;
mod avatars;
pub mod columns;
pub mod format;
#[cfg(test)]
mod frame_bench;
pub mod search;

pub use avatars::AvatarStore;
pub use columns::{Column, ColumnId, ColumnLayout};
pub use search::AuthorGroup;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use freekraken_git::{CommitQuery, GitError, RefKind, RefLabel, is_bot};
use freekraken_git_cli::SignatureStatus;
use freekraken_graph::Row;
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{
    GraphItem, LoadState, NodeId, RefKey, RepoEvent, RepoSnapshot, Repository,
};
use freekraken_settings::GraphSettings;
use freekraken_ui::ButtonHint as _;
use freekraken_ui::{IconName, MinimapColors, MinimapMark, lane_color};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, BorderStyle, Bounds, Context, Entity, EventEmitter, FocusHandle,
    Focusable, Hsla, InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _,
    PathBuilder, Pixels, Render, ScrollStrategy, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, Subscription, Task, UniformListScrollHandle, Window, actions,
    canvas, div, fill, outline, point, px, size, uniform_list,
};

/// Contexto de teclado del grafo.
pub const CONTEXT: &str = "CommitGraph";
/// Contexto de teclado del buscador del grafo.
pub const SEARCH_CONTEXT: &str = "GraphSearch";

actions!(
    commit_graph,
    [
        SelectPrevious,
        SelectNext,
        ExtendPrevious,
        ExtendNext,
        SelectFirst,
        SelectLast,
        ShowAll,
        FocusSearch,
        ClearSearch,
        BranchNext,
        BranchPrevious,
        OpenDiff
    ]
);

/// Ancho de cada carril.
const LANE_WIDTH: f32 = 16.0;
/// Margen a cada lado de los carriles.
const GRAPH_PAD: f32 = 6.0;
/// Ancho mínimo de la columna del grafo para que quepa su título.
const GRAPH_TITLE_MIN: f32 = 56.0;
/// Diámetro del nodo con iniciales.
const AVATAR: f32 = 18.0;
/// Diámetro del punto de merge.
const MERGE_DOT: f32 = 8.0;
/// Lado del recuento de co-autores, en la esquina del nodo.
const CO_AUTHORS: f32 = 11.0;

/// Ancho de una columna de texto: crece con el zoom igual que la letra.
fn column(width_at_100: f32) -> gpui::Rems {
    gpui::rems(width_at_100 / 16.0)
}
/// Opacidad de las filas que no cumplen la búsqueda, el autor o el resaltado.
const DIMMED: f32 = 0.35;
/// Autores que se ofrecen en el filtro.
const AUTHOR_LIMIT: usize = 30;

/// Registra los atajos del grafo.
pub fn init(cx: &mut App) {
    let ctx = Some(CONTEXT);
    let find = if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    };
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevious, ctx),
        KeyBinding::new("down", SelectNext, ctx),
        KeyBinding::new("k", SelectPrevious, ctx),
        KeyBinding::new("j", SelectNext, ctx),
        // Mayús+flechas amplían o encogen el tramo seleccionado (GRAPH-17).
        KeyBinding::new("shift-up", ExtendPrevious, ctx),
        KeyBinding::new("shift-down", ExtendNext, ctx),
        KeyBinding::new("home", SelectFirst, ctx),
        KeyBinding::new("end", SelectLast, ctx),
        KeyBinding::new("ctrl-home", SelectFirst, ctx),
        KeyBinding::new("ctrl-end", SelectLast, ctx),
        // Mayús+J/K siguen la misma rama, saltando las demás filas.
        KeyBinding::new("shift-j", BranchNext, ctx),
        KeyBinding::new("shift-k", BranchPrevious, ctx),
        KeyBinding::new("enter", OpenDiff, ctx),
        KeyBinding::new(find, FocusSearch, ctx),
        KeyBinding::new("escape", ClearSearch, Some(SEARCH_CONTEXT)),
        // Esc también limpia la búsqueda con el foco en la lista.
        KeyBinding::new("escape", ClearSearch, ctx),
    ]);
}

/// Eventos del grafo para el workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphViewEvent {
    /// Doble clic en la fila de otro worktree: abrirlo (GRAPH-07).
    OpenWorktree(std::path::PathBuf),
    /// Enter: abrir el diff del primer archivo de la fila seleccionada.
    OpenDiff,
    /// El usuario cambió columnas u opciones desde la barra.
    SettingsChanged(GraphSettings),
    /// Cambió el uso de avatares: mostrarlos y descargarlos de internet.
    AvatarsChanged { enabled: bool, network: bool },
    /// Doble clic en la etiqueta de una rama, propia o fantasma (GRAPH-09):
    /// cambiar a ella.
    LabelActivated(RefLabel),
    /// Se soltó una rama sobre una fila: fusionar, rebase, avance rápido…
    RefDropped {
        source: DraggedRef,
        target: DropTarget,
    },
    /// Se soltaron uno o varios commits sobre la fila del commit `onto`:
    /// cherry-pick si tiene una rama local, o cambiarlos de sitio.
    CommitDropped {
        commit: DraggedCommit,
        target: DropTarget,
        onto: freekraken_git::Oid,
    },
    /// Cambió el orden, el ancho o la visibilidad de las columnas de este
    /// repo (GRAPH-03): hay que guardarlo.
    ColumnsChanged(ColumnLayout),
    /// Se renombró un stash en su fila (GRAPH-05).
    RenameStash { index: usize, message: String },
    /// Se escribió en su fila el nombre de una rama nueva (BR-01), que
    /// nace en `start`.
    CreateBranch { name: String, start: String },
}

/// Cabecera de columna que se arrastra para cambiarla de sitio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraggedColumn {
    pub id: ColumnId,
    pub title: SharedString,
}

impl Render for DraggedColumn {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_0p5()
            .rounded(cx.theme().radius)
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .text_xs()
            .child(self.title.clone())
    }
}

/// Borde de una columna que se arrastra para cambiar su ancho.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ResizeColumn(ColumnId);

impl Render for ResizeColumn {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// Rama nueva cuyo nombre se escribe en la fila de su commit.
struct BranchEdit {
    oid: freekraken_git::Oid,
    start: String,
    input: Entity<InputState>,
    _subscription: Subscription,
}

/// Stash que se está renombrando en su fila.
struct StashEdit {
    index: usize,
    original: String,
    input: Entity<InputState>,
    _subscription: Subscription,
}

/// Commit que se arrastra desde el grafo (sobre una rama: cherry-pick;
/// sobre otro commit: cambiarlo de sitio). Si la fila es parte de una
/// selección múltiple, se arrastra la selección entera.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraggedCommit {
    /// La fila que se arrastró.
    pub oid: freekraken_git::Oid,
    pub summary: String,
    /// Todos los commits arrastrados, del más antiguo al más nuevo.
    pub commits: Vec<freekraken_git::Oid>,
}

impl DraggedCommit {
    /// Un solo commit.
    pub fn single(oid: freekraken_git::Oid, summary: String) -> Self {
        Self {
            oid,
            summary,
            commits: vec![oid],
        }
    }
}

impl Render for DraggedCommit {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .px_2()
            .py_1()
            .gap_1()
            .max_w(px(360.))
            .rounded(cx.theme().radius)
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .text_sm()
            .child(Icon::new(IconName::GitCommitHorizontal).xsmall())
            .child(
                div()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .child(self.oid.short(7)),
            )
            .child(div().truncate().child(self.summary.clone()))
            .when(self.commits.len() > 1, |this| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(freekraken_i18n::t_count(
                            "graph.drag_more",
                            self.commits.len() - 1,
                            &[],
                        )),
                )
            })
    }
}

/// Rama que se arrastra (desde el grafo o el panel izquierdo).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraggedRef {
    /// `tema` o `origin/tema`.
    pub name: String,
    /// Rama local (las remotas no se pueden mover con un rebase).
    pub local: bool,
}

impl Render for DraggedRef {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .px_2()
            .py_1()
            .gap_1()
            .rounded(cx.theme().radius)
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .text_sm()
            .child(
                Icon::new(if self.local {
                    IconName::GitBranch
                } else {
                    IconName::Cloud
                })
                .xsmall(),
            )
            .child(self.name.clone())
    }
}

/// Dónde se soltó una rama en el grafo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropTarget {
    /// Una fila con una rama local: se suelta sobre esa rama.
    Branch { name: String, current: bool },
    /// Una rama remota (`origin/tema`) sin ramas locales en la fila.
    RemoteBranch {
        name: String,
        oid: freekraken_git::Oid,
    },
    /// Un commit sin ramas.
    Commit(freekraken_git::Oid),
}

/// Dónde cae una rama soltada sobre una fila con estas etiquetas: la rama
/// local de la fila, si no la remota y si no el commit.
pub fn drop_target(item: &GraphItem, labels: &[RefLabel]) -> Option<DropTarget> {
    let GraphItem::Commit(commit) = item else {
        return None;
    };
    let local = labels.iter().find(|l| l.kind == RefKind::LocalBranch);
    let remote = labels.iter().find(|l| l.kind == RefKind::RemoteBranch);
    Some(match (local, remote) {
        (Some(label), _) => DropTarget::Branch {
            name: label.name.clone(),
            current: label.is_head,
        },
        (None, Some(label)) => DropTarget::RemoteBranch {
            name: label.name.clone(),
            oid: commit.oid,
        },
        (None, None) => DropTarget::Commit(commit.oid),
    })
}

/// Construye el menú contextual de una fila del grafo.
pub type RowMenu = std::rc::Rc<
    dyn Fn(
        freekraken_repo_state::NodeId,
        PopupMenu,
        &mut Window,
        &mut Context<PopupMenu>,
    ) -> PopupMenu,
>;

/// Columna aportada desde fuera del grafo (los plugins): título, ancho y
/// texto de cada commit.
#[derive(Clone)]
pub struct ExtraColumn {
    pub title: SharedString,
    pub width: f32,
    pub cells: Arc<std::collections::HashMap<freekraken_git::Oid, SharedString>>,
}

/// Vista del grafo de un repo.
pub struct GraphView {
    repo: Entity<Repository>,
    scroll: UniformListScrollHandle,
    focus_handle: FocusHandle,
    row_height: Pixels,
    settings: GraphSettings,
    search: Entity<InputState>,
    /// Idioma de los placeholders.
    placeholder_locale: String,
    /// Búsqueda analizada (texto libre y operadores).
    parsed: CommitQuery,
    /// Correo del usuario para `@me` (se lee la primera vez que hace falta).
    me: std::cell::OnceCell<Option<String>>,
    /// Filas que coinciden con la búsqueda, en orden.
    matches: Arc<Vec<usize>>,
    /// Búsqueda profunda (`message:`, `file:`) en curso.
    deep_search: Option<(Task<()>, Arc<AtomicBool>)>,
    /// Posición en `matches` de la coincidencia actual.
    current_match: Option<usize>,
    /// Persona o dominio filtrado.
    author: Option<AuthorGroup>,
    /// Personas y dominios que se ofrecen en el filtro. Se calculan en
    /// segundo plano cuando cambia el historial.
    authors: Arc<(Vec<AuthorGroup>, Vec<AuthorGroup>)>,
    authors_task: Option<Task<()>>,
    /// Filas de HEAD y de la selección, para no buscarlas en cada dibujo.
    marked_rows: std::cell::RefCell<Option<MarkedRows>>,
    hovered_row: Option<usize>,
    /// El usuario descartó la propuesta de generar el commit-graph.
    commit_graph_dismissed: bool,
    avatars: Entity<AvatarStore>,
    row_menu: Option<RowMenu>,
    /// Columnas de los plugins, tras las de serie.
    extra_columns: Vec<ExtraColumn>,
    /// Orden, ancho y visibilidad de las columnas en este repo.
    columns: ColumnLayout,
    /// Columna que se está redimensionando: posición del puntero y ancho
    /// al empezar.
    resize_origin: Option<(ColumnId, Pixels, f32)>,
    stash_edit: Option<StashEdit>,
    branch_edit: Option<BranchEdit>,
    /// Commits de ramas locales que no están en ningún remoto (GRAPH-18).
    unpublished: Arc<std::collections::HashSet<freekraken_git::Oid>>,
    remote_tags: Option<Arc<std::collections::BTreeSet<String>>>,
    _subscriptions: [Subscription; 3],
}

/// Filas que marca el minimapa en un historial y con una selección.
struct MarkedRows {
    snapshot: std::sync::Weak<RepoSnapshot>,
    selected: Option<NodeId>,
    head_row: Option<usize>,
    selected_row: Option<usize>,
}

impl EventEmitter<GraphViewEvent> for GraphView {}

impl GraphView {
    pub fn new(
        repo: Entity<Repository>,
        row_height: Pixels,
        settings: GraphSettings,
        avatars: Entity<AvatarStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t("graph.search")));
        let subscriptions = [
            cx.subscribe(&repo, |this, _, event, cx| match event {
                RepoEvent::SelectionChanged => {
                    this.scroll_to_selection(cx);
                    cx.notify();
                }
                RepoEvent::SnapshotChanged | RepoEvent::WorktreesChanged => {
                    this.refresh_matches(cx);
                    this.refresh_authors(cx);
                    cx.notify();
                }
                RepoEvent::DetailChanged | RepoEvent::HighlightChanged => cx.notify(),
                RepoEvent::OperationProgress | RepoEvent::OperationFinished => {}
            }),
            cx.subscribe_in(
                &search,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.refresh_matches(cx);
                        this.step_match(0, cx);
                    }
                    InputEvent::PressEnter { shift, .. } => {
                        this.step_match(if *shift { -1 } else { 1 }, cx);
                        let _ = window;
                    }
                    InputEvent::Focus | InputEvent::Blur => {}
                },
            ),
            cx.observe(&avatars, |_, _, cx| cx.notify()),
        ];
        let mut this = Self {
            repo,
            scroll: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            row_height,
            settings,
            search,
            placeholder_locale: freekraken_i18n::locale(),
            parsed: CommitQuery::default(),
            me: std::cell::OnceCell::new(),
            matches: Arc::default(),
            deep_search: None,
            current_match: None,
            author: None,
            authors: Arc::default(),
            authors_task: None,
            marked_rows: std::cell::RefCell::default(),
            hovered_row: None,
            commit_graph_dismissed: false,
            row_menu: None,
            extra_columns: Vec::new(),
            columns: ColumnLayout::default(),
            resize_origin: None,
            stash_edit: None,
            branch_edit: None,
            unpublished: Arc::default(),
            remote_tags: None,
            avatars,
            _subscriptions: subscriptions,
        };
        this.refresh_authors(cx);
        this
    }

    pub fn repo(&self) -> &Entity<Repository> {
        &self.repo
    }

    /// Filas a la vista (con decimales), o `None` antes del primer dibujo.
    pub fn visible_rows(&self) -> Option<std::ops::Range<f32>> {
        let state = self.scroll.0.borrow();
        let base = &state.base_handle;
        let height = f32::from(base.bounds().size.height);
        let row = f32::from(self.row_height).max(1.0);
        let first = -f32::from(base.offset().y) / row;
        (height > 0.0).then(|| first..first + height / row)
    }

    pub fn set_row_height(&mut self, height: Pixels, cx: &mut Context<Self>) {
        if self.row_height != height {
            self.row_height = height;
            cx.notify();
        }
    }

    pub fn settings(&self) -> &GraphSettings {
        &self.settings
    }

    /// Aplica preferencias que llegan del archivo de ajustes.
    pub fn set_settings(&mut self, settings: GraphSettings, cx: &mut Context<Self>) {
        if self.settings != settings {
            self.settings = settings;
            cx.notify();
        }
    }

    /// Cambia preferencias desde la barra y avisa al workspace.
    pub fn change_settings(
        &mut self,
        change: impl FnOnce(&mut GraphSettings),
        cx: &mut Context<Self>,
    ) {
        let mut settings = self.settings.clone();
        change(&mut settings);
        if settings != self.settings {
            self.settings = settings.clone();
            cx.emit(GraphViewEvent::SettingsChanged(settings));
            cx.notify();
        }
    }

    /// Filas que coinciden con la búsqueda actual.
    pub fn matches(&self) -> &[usize] {
        &self.matches
    }

    pub fn author_filter(&self) -> Option<&AuthorGroup> {
        self.author.as_ref()
    }

    /// Filtra (atenúa) los commits que no son de `email`.
    pub fn set_author_filter(&mut self, email: Option<String>, cx: &mut Context<Self>) {
        let group = email.map(|email| {
            let email = email.to_lowercase();
            AuthorGroup {
                label: email.clone(),
                emails: vec![email],
                commits: 0,
                domain: false,
            }
        });
        self.set_author_group(group, cx);
    }

    /// Filtra (atenúa) los commits que no son de una persona o un dominio
    /// (GRAPH-16).
    pub fn set_author_group(&mut self, group: Option<AuthorGroup>, cx: &mut Context<Self>) {
        self.author = group;
        cx.notify();
    }

    /// Columnas en orden, con su ancho y si se ven (GRAPH-03).
    pub fn columns(&self) -> Vec<Column> {
        self.columns.resolve(&self.settings, &self.extra_specs())
    }

    pub fn column_layout(&self) -> &ColumnLayout {
        &self.columns
    }

    /// Aplica las columnas guardadas del repo (sin avisar).
    pub fn set_column_layout(&mut self, layout: ColumnLayout, cx: &mut Context<Self>) {
        self.columns = layout;
        cx.notify();
    }

    fn extra_specs(&self) -> Vec<(String, f32)> {
        self.extra_columns
            .iter()
            .map(|c| (c.title.to_string(), c.width))
            .collect()
    }

    fn change_columns(
        &mut self,
        change: impl FnOnce(&mut ColumnLayout, &GraphSettings, &[(String, f32)]),
        cx: &mut Context<Self>,
    ) {
        let extra = self.extra_specs();
        let mut layout = self.columns.clone();
        change(&mut layout, &self.settings, &extra);
        if layout != self.columns {
            self.columns = layout.clone();
            cx.emit(GraphViewEvent::ColumnsChanged(layout));
            cx.notify();
        }
    }

    /// Muestra u oculta una columna en este repo.
    pub fn toggle_column(&mut self, id: &ColumnId, cx: &mut Context<Self>) {
        self.change_columns(
            |layout, settings, extra| layout.toggle(id, settings, extra),
            cx,
        );
    }

    /// Pone la columna `moved` en el sitio de `target`.
    pub fn move_column(&mut self, moved: &ColumnId, target: &ColumnId, cx: &mut Context<Self>) {
        self.change_columns(
            |layout, settings, extra| layout.move_column(moved, target, settings, extra),
            cx,
        );
    }

    /// Fija el ancho (al 100 % de zoom) de una columna.
    pub fn set_column_width(&mut self, id: &ColumnId, width: f32, cx: &mut Context<Self>) {
        self.change_columns(|layout, _, _| layout.set_width(id, width), cx);
    }

    /// Vuelve a las columnas de las preferencias en este repo.
    pub fn reset_columns(&mut self, cx: &mut Context<Self>) {
        self.change_columns(|layout, _, _| *layout = ColumnLayout::default(), cx);
    }

    /// Empieza a renombrar en su fila el stash `index` (GRAPH-05).
    pub fn edit_stash(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(message) = self.repo.read(cx).snapshot().and_then(|s| {
            s.refs
                .stashes
                .iter()
                .find(|st| st.index == index)
                .map(|st| st.message.clone())
        }) else {
            return;
        };
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(message.clone(), window, cx);
            state
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.finish_stash_edit(true, window, cx),
                InputEvent::Blur => this.finish_stash_edit(false, window, cx),
                InputEvent::Change | InputEvent::Focus => {}
            },
        );
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.stash_edit = Some(StashEdit {
            index,
            original: message,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// Stash que se está renombrando.
    pub fn editing_stash(&self) -> Option<usize> {
        self.stash_edit.as_ref().map(|e| e.index)
    }

    /// Termina de renombrar: con `save`, si el texto cambió, avisa al
    /// workspace para que lo guarde.
    pub fn finish_stash_edit(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.stash_edit.take() else {
            return;
        };
        let message = edit.input.read(cx).value().trim().to_owned();
        if save && !message.is_empty() && message != edit.original {
            cx.emit(GraphViewEvent::RenameStash {
                index: edit.index,
                message,
            });
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Pide en la fila de `oid` el nombre de una rama nueva que nace en
    /// `start`. Devuelve `false` si no hay dónde escribirlo (el commit no
    /// está cargado o la columna de refs está oculta).
    pub fn edit_new_branch(
        &mut self,
        oid: freekraken_git::Oid,
        start: String,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let row = self
            .repo
            .read(cx)
            .snapshot()
            .and_then(|s| s.items.iter().position(|item| item.oid() == Some(oid)));
        let visible = self
            .columns()
            .iter()
            .any(|c| c.visible && c.id == ColumnId::Refs);
        let Some(row) = row.filter(|_| visible) else {
            return false;
        };
        let input = cx.new(|cx| {
            let mut state =
                InputState::new(window, cx).placeholder(t("ops.new_branch_placeholder"));
            state.set_value(initial.to_owned(), window, cx);
            state
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.finish_branch_edit(true, window, cx),
                InputEvent::Blur => this.finish_branch_edit(false, window, cx),
                InputEvent::Change | InputEvent::Focus => {}
            },
        );
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.branch_edit = Some(BranchEdit {
            oid,
            start,
            input,
            _subscription: subscription,
        });
        self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        cx.notify();
        true
    }

    /// Campo del nombre de la rama nueva, si se está escribiendo.
    pub fn branch_input(&self) -> Option<&Entity<InputState>> {
        self.branch_edit.as_ref().map(|e| &e.input)
    }

    /// Termina de escribir el nombre de la rama: con `save`, avisa al
    /// workspace para que la cree.
    pub fn finish_branch_edit(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.branch_edit.take() else {
            return;
        };
        window.focus(&self.focus_handle, cx);
        let name = edit.input.read(cx).value().trim().to_owned();
        if save && !name.is_empty() {
            cx.emit(GraphViewEvent::CreateBranch {
                name,
                start: edit.start,
            });
        }
        cx.notify();
    }

    /// Escribe una búsqueda (como si la tecleara el usuario).
    pub fn set_query(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |state, cx| {
            state.set_value(query.to_owned(), window, cx);
        });
        self.refresh_matches(cx);
        self.step_match(0, cx);
    }

    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().to_string()
    }

    /// ¿Hay una búsqueda profunda en curso?
    pub fn is_searching(&self) -> bool {
        self.deep_search.is_some()
    }

    /// Recalcula en segundo plano los autores que ofrece el filtro. Hasta
    /// que termina se ven los anteriores.
    fn refresh_authors(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.repo.read(cx).snapshot().cloned() else {
            return;
        };
        let groups = cx
            .background_spawn(async move { search::author_groups(&snapshot.items, AUTHOR_LIMIT) });
        self.authors_task = Some(cx.spawn(async move |this, cx| {
            let groups = groups.await;
            let _ = this.update(cx, |this, cx| {
                this.authors = Arc::new(groups);
                cx.notify();
            });
        }));
    }

    /// Filas de HEAD y de la selección en `snapshot`.
    fn marked_rows(
        &self,
        snapshot: &Arc<RepoSnapshot>,
        selected: Option<NodeId>,
    ) -> (Option<usize>, Option<usize>) {
        let mut cache = self.marked_rows.borrow_mut();
        if let Some(rows) = cache.as_ref()
            && std::ptr::eq(rows.snapshot.as_ptr(), Arc::as_ptr(snapshot))
            && rows.selected == selected
        {
            return (rows.head_row, rows.selected_row);
        }
        let head_row = snapshot
            .refs
            .head
            .oid()
            .and_then(|head| snapshot.row_of(head));
        let selected_row =
            selected.and_then(|node| snapshot.items.iter().position(|i| i.node_id() == node));
        *cache = Some(MarkedRows {
            snapshot: Arc::downgrade(snapshot),
            selected,
            head_row,
            selected_row,
        });
        (head_row, selected_row)
    }

    fn refresh_matches(&mut self, cx: &mut Context<Self>) {
        self.parsed = CommitQuery::parse_local(&self.query(cx));
        let me = if self.parsed.me {
            self.me
                .get_or_init(|| self.repo.read(cx).reader().user_email())
                .clone()
        } else {
            None
        };
        let snapshot = self.repo.read(cx).snapshot().cloned();
        let candidates = snapshot
            .as_ref()
            .map_or_default(|s| search::find_matches(&s.items, &self.parsed, me.as_deref()));
        self.current_match = None;
        if let Some((_, cancel)) = self.deep_search.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        match snapshot {
            Some(snapshot) if !self.parsed.deep.is_empty() && !candidates.is_empty() => {
                self.matches = Arc::default();
                let reader = self.repo.read(cx).reader().clone();
                let oids = search::commit_oids(&snapshot.items, &candidates);
                let deep = self.parsed.deep.clone();
                let cancel = Arc::new(AtomicBool::new(false));
                let flag = cancel.clone();
                let found =
                    cx.background_spawn(async move { reader.search_commits(&oids, &deep, &flag) });
                let task = cx.spawn(async move |this, cx| {
                    let found = found.await;
                    let _ = this.update(cx, |this, cx| {
                        this.deep_search = None;
                        match found {
                            Ok(found) => {
                                this.matches = Arc::new(search::keep_found(
                                    &snapshot.items,
                                    &candidates,
                                    &found,
                                ));
                                this.step_match(0, cx);
                            }
                            Err(GitError::Cancelled) => {}
                            Err(err) => tracing::warn!(%err, "la búsqueda en el historial falló"),
                        }
                        cx.notify();
                    });
                });
                self.deep_search = Some((task, cancel));
            }
            _ => self.matches = Arc::new(candidates),
        }
        cx.notify();
    }

    /// Va a la coincidencia siguiente (`1`), anterior (`-1`) o a la primera (`0`).
    pub fn step_match(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.matches.is_empty() {
            self.current_match = None;
            cx.notify();
            return;
        }
        let len = self.matches.len();
        let next = match (self.current_match, delta) {
            (None, d) if d < 0 => len - 1,
            (None, _) | (Some(_), 0) => 0,
            (Some(i), d) if d < 0 => (i + len - 1) % len,
            (Some(i), _) => (i + 1) % len,
        };
        self.current_match = Some(next);
        self.select_index(self.matches[next], cx);
    }

    fn scroll_to_selection(&self, cx: &App) {
        let repo = self.repo.read(cx);
        let (Some(snapshot), Some(selected)) = (repo.snapshot(), repo.selection_cursor()) else {
            return;
        };
        if let Some(ix) = snapshot.items.iter().position(|i| i.node_id() == selected) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
    }

    /// Selecciona la punta de la rama fijada y la muestra (GRAPH-12).
    pub fn jump_to_pinned(&mut self, cx: &mut Context<Self>) {
        let row = self
            .repo
            .read(cx)
            .snapshot()
            .and_then(|s| s.row_of(s.pinned?));
        if let Some(ix) = row {
            self.select_index(ix, cx);
            self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        }
    }

    fn select_index(&mut self, ix: usize, cx: &mut Context<Self>) {
        let id = self
            .repo
            .read(cx)
            .snapshot()
            .and_then(|s| s.items.get(ix))
            .map(GraphItem::node_id);
        if let Some(id) = id {
            self.repo.update(cx, |repo, cx| repo.select(id, cx));
        }
    }

    /// Fija el constructor del menú contextual de las filas.
    /// Marca los commits que aún no se publicaron en ningún remoto.
    pub fn set_unpublished(
        &mut self,
        unpublished: std::collections::HashSet<freekraken_git::Oid>,
        cx: &mut Context<Self>,
    ) {
        if *self.unpublished != unpublished {
            self.unpublished = Arc::new(unpublished);
            cx.notify();
        }
    }

    /// Tags que tienen los remotos; los que faltan se marcan como sin
    /// publicar (GRAPH-18). `None` si no se sabe.
    pub fn set_remote_tags(
        &mut self,
        tags: Option<Arc<std::collections::BTreeSet<String>>>,
        cx: &mut Context<Self>,
    ) {
        if self.remote_tags != tags {
            self.remote_tags = tags;
            cx.notify();
        }
    }

    pub fn set_row_menu(&mut self, menu: RowMenu) {
        self.row_menu = Some(menu);
    }

    /// Sustituye las columnas de los plugins.
    pub fn set_extra_columns(&mut self, columns: Vec<ExtraColumn>, cx: &mut Context<Self>) {
        self.extra_columns = columns;
        cx.notify();
    }

    /// Ctrl+clic (⌘+clic): añade la fila `ix` a la selección o la quita.
    /// Dos commits se comparan entre sí; más, con su diff combinado. El WIP
    /// y un commit, el commit frente al árbol de trabajo.
    pub fn compare_index(&mut self, ix: usize, cx: &mut Context<Self>) {
        let oid = self
            .repo
            .read(cx)
            .snapshot()
            .and_then(|s| s.items.get(ix))
            .and_then(|item| match item {
                GraphItem::Commit(c) => Some(c.oid),
                _ => None,
            });
        let wip = matches!(
            self.repo.read(cx).snapshot().and_then(|s| s.items.get(ix)),
            Some(GraphItem::Wip(_))
        );
        let selected = match self.repo.read(cx).selected() {
            Some(NodeId::Commit(oid)) => Some(oid),
            _ => None,
        };
        match (oid, wip, selected) {
            (Some(oid), _, _) => self.repo.update(cx, |repo, cx| repo.toggle_marked(oid, cx)),
            // WIP + commit: el commit frente al árbol de trabajo.
            (None, true, Some(base)) => self
                .repo
                .update(cx, |repo, cx| repo.compare_with_workdir(base, cx)),
            _ => self.select_index(ix, cx),
        }
    }

    /// Mayús+clic: selecciona el tramo hasta la fila `ix` y muestra el diff
    /// combinado de sus commits (GRAPH-17).
    pub fn range_index(&mut self, ix: usize, cx: &mut Context<Self>) {
        let oid = self
            .repo
            .read(cx)
            .snapshot()
            .and_then(|s| s.items.get(ix))
            .and_then(|item| match item {
                GraphItem::Commit(c) => Some(c.oid),
                _ => None,
            });
        match oid {
            Some(oid) => self.repo.update(cx, |repo, cx| repo.select_range(oid, cx)),
            None => self.select_index(ix, cx),
        }
    }

    fn set_hovered(&mut self, ix: Option<usize>, cx: &mut Context<Self>) {
        if self.hovered_row != ix {
            self.hovered_row = ix;
            cx.notify();
        }
    }

    fn on_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.repo
            .update(cx, |repo, cx| repo.select_relative(-1, cx));
    }

    fn on_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.repo.update(cx, |repo, cx| repo.select_relative(1, cx));
    }

    fn on_extend_previous(&mut self, _: &ExtendPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.repo
            .update(cx, |repo, cx| repo.extend_selection(-1, cx));
    }

    fn on_extend_next(&mut self, _: &ExtendNext, _: &mut Window, cx: &mut Context<Self>) {
        self.repo
            .update(cx, |repo, cx| repo.extend_selection(1, cx));
    }

    fn on_first(&mut self, _: &SelectFirst, _: &mut Window, cx: &mut Context<Self>) {
        self.select_index(0, cx);
    }

    fn on_last(&mut self, _: &SelectLast, _: &mut Window, cx: &mut Context<Self>) {
        let last = self
            .repo
            .read(cx)
            .snapshot()
            .map_or(0, |s| s.items.len().saturating_sub(1));
        self.select_index(last, cx);
    }

    fn on_branch_next(&mut self, _: &BranchNext, _: &mut Window, cx: &mut Context<Self>) {
        self.step_branch(true, cx);
    }

    fn on_branch_previous(&mut self, _: &BranchPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.step_branch(false, cx);
    }

    /// Va al primer padre del commit seleccionado (`older`) o al hijo que
    /// lo sigue en la misma línea.
    fn step_branch(&mut self, older: bool, cx: &mut Context<Self>) {
        let repo = self.repo.read(cx);
        let Some(snapshot) = repo.snapshot() else {
            return;
        };
        let next = match (repo.selected(), older) {
            (Some(NodeId::Commit(oid)), true) => snapshot
                .items
                .iter()
                .find_map(|item| match item {
                    GraphItem::Commit(c) if c.oid == oid => c.parents.first().copied(),
                    _ => None,
                })
                .and_then(|parent| snapshot.row_of(parent)),
            (Some(NodeId::Commit(oid)), false) => snapshot.items.iter().position(
                |item| matches!(item, GraphItem::Commit(c) if c.parents.first() == Some(&oid)),
            ),
            (_, true) => snapshot
                .refs
                .head
                .oid()
                .and_then(|oid| snapshot.row_of(oid)),
            (_, false) => None,
        };
        if let Some(ix) = next {
            self.select_index(ix, cx);
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
    }

    fn on_show_all(&mut self, _: &ShowAll, _: &mut Window, cx: &mut Context<Self>) {
        self.repo.update(cx, Repository::load_all);
    }

    fn on_focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.search.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    fn search_focused(&self, window: &Window, cx: &App) -> bool {
        self.search.read(cx).focus_handle(cx).is_focused(window)
    }

    fn on_clear_search(&mut self, _: &ClearSearch, window: &mut Window, cx: &mut Context<Self>) {
        if self.stash_edit.is_some() {
            self.finish_stash_edit(false, window, cx);
            return;
        }
        if self.branch_edit.is_some() {
            self.finish_branch_edit(false, window, cx);
            return;
        }
        // Sin búsqueda, Esc sigue su camino (cerrar el panel o la vista).
        if self.search.read(cx).value().is_empty() && !self.search_focused(window, cx) {
            cx.propagate();
            return;
        }
        self.search
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        self.refresh_matches(cx);
        window.focus(&self.focus_handle, cx);
    }

    #[allow(clippy::too_many_lines, reason = "render declarativo de la barra")]
    fn render_toolbar(
        &self,
        snapshot: Option<&Arc<RepoSnapshot>>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let has_query = !self.query(cx).trim().is_empty();
        let count = match (has_query, self.current_match) {
            (false, _) => None,
            (true, _) if self.is_searching() => Some(t("graph.searching")),
            (true, Some(i)) => Some(t_with(
                "graph.match_position",
                &[
                    ("n", &(i + 1).to_string()),
                    ("total", &self.matches.len().to_string()),
                ],
            )),
            (true, None) => Some(freekraken_i18n::t_count(
                "graph.match_count",
                self.matches.len(),
                &[],
            )),
        };
        let no_matches = self.matches.is_empty();
        let authors = self.authors.clone();
        let (people, _) = &*authors;
        let author_label = self.author.as_ref().map_or_else(
            || t("graph.all_authors"),
            |group| {
                // Un correo suelto (desde fuera) se muestra con su nombre.
                people
                    .iter()
                    .find(|p| !group.domain && p.emails == group.emails)
                    .map_or_else(|| group.label.clone(), |p| p.label.clone())
            },
        );
        let filtering = self.repo.read(cx).filter().is_active();
        // GRAPH-12: rama fijada en el carril 0.
        let pinned = self.repo.read(cx).pinned().and_then(|key| match key {
            RefKey::Local(name) => Some(name.clone()),
            RefKey::Remote(remote, name) => Some(format!("{remote}/{name}")),
            _ => None,
        });
        let pinned_loaded = snapshot.and_then(|s| s.pinned).is_some();
        let settings = self.settings.clone();
        let view = cx.entity();

        h_flex()
            .h(px(34.))
            .flex_shrink_0()
            .px_2()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .key_context(SEARCH_CONTEXT)
                    .w(px(320.))
                    .flex_shrink_0()
                    .on_action(cx.listener(Self::on_clear_search))
                    .child(
                        Input::new(&self.search)
                            .small()
                            .prefix(Icon::new(IconName::Search).xsmall()),
                    ),
            )
            .child({
                // Ayuda de los operadores; si alguno no se entiende, el aviso.
                let invalid = &self.parsed.invalid;
                let (icon, tip) = if invalid.is_empty() {
                    (IconName::Info, t("graph.search_help"))
                } else {
                    (
                        IconName::CircleAlert,
                        t_with("graph.search_invalid", &[("terms", &invalid.join(" "))]),
                    )
                };
                Button::new("graph-search-help")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(icon))
                    .hint(tip)
            })
            .when_some(count, |this, count| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(count),
                )
                .child(
                    Button::new("graph-prev-match")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::ChevronUp))
                        .hint(t("graph.previous_match"))
                        .disabled(no_matches)
                        .on_click(cx.listener(|this, _, _, cx| this.step_match(-1, cx))),
                )
                .child(
                    Button::new("graph-next-match")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::ChevronDown))
                        .hint(t("graph.next_match"))
                        .disabled(no_matches)
                        .on_click(cx.listener(|this, _, _, cx| this.step_match(1, cx))),
                )
            })
            .child(div().flex_1())
            .when(filtering, |this| {
                this.child(
                    Button::new("graph-clear-filter")
                        .xsmall()
                        .outline()
                        .icon(Icon::new(IconName::EyeOff))
                        .label(t("graph.filter_active"))
                        .tooltip(t("graph.clear_filter"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.repo.update(cx, |repo, cx| {
                                repo.update_filter(freekraken_repo_state::RefFilter::clear, cx);
                            });
                        })),
                )
            })
            .child({
                let focused = self.repo.read(cx).filter().focused;
                Button::new("graph-focused")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::Crosshair))
                    .selected(focused)
                    .hint(t("graph.focused"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.repo.update(cx, |repo, cx| {
                            repo.update_filter(|f| f.focused = !f.focused, cx);
                        });
                    }))
            })
            .when_some(pinned, |this, name| {
                this.child(
                    h_flex()
                        .child(
                            Button::new("graph-pinned")
                                .xsmall()
                                .outline()
                                .icon(Icon::new(IconName::Pin))
                                .label(name.clone())
                                .disabled(!pinned_loaded)
                                .tooltip(t_with("graph.pinned_jump", &[("name", &name)]))
                                .on_click(cx.listener(|this, _, _, cx| this.jump_to_pinned(cx))),
                        )
                        .child(
                            Button::new("graph-unpin")
                                .xsmall()
                                .ghost()
                                .icon(Icon::new(IconName::PinOff))
                                .hint(t("graph.unpin"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.repo.update(cx, |repo, cx| repo.set_pinned(None, cx));
                                })),
                        ),
                )
            })
            .child({
                let view = view.clone();
                let current = self.author.clone();
                Button::new("graph-author")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::User))
                    .label(author_label)
                    .selected(self.author.is_some())
                    .dropdown_menu(move |menu, _, _| {
                        let view_all = view.clone();
                        let mut menu = menu.item(
                            PopupMenuItem::new(t("graph.all_authors"))
                                .checked(current.is_none())
                                .on_click(move |_, _, cx| {
                                    view_all.update(cx, |this, cx| this.set_author_group(None, cx));
                                }),
                        );
                        let item = |group: &AuthorGroup| {
                            let view = view.clone();
                            let chosen = group.clone();
                            let label = if group.domain || group.emails.len() < 2 {
                                format!("{} ({})", group.label, group.commits)
                            } else {
                                t_with(
                                    "graph.author_emails",
                                    &[
                                        ("name", &group.label),
                                        ("emails", &group.emails.len().to_string()),
                                        ("commits", &group.commits.to_string()),
                                    ],
                                )
                            };
                            PopupMenuItem::new(label)
                                .checked(current.as_ref().is_some_and(|c| c.emails == group.emails))
                                .on_click(move |_, _, cx| {
                                    let chosen = chosen.clone();
                                    view.update(cx, |this, cx| {
                                        this.set_author_group(Some(chosen), cx);
                                    });
                                })
                        };
                        menu = menu.separator();
                        let (people, domains) = &*authors;
                        for person in people {
                            menu = menu.item(item(person));
                        }
                        if !domains.is_empty() {
                            menu = menu.separator().label(t("graph.author_domains"));
                            for domain in domains {
                                menu = menu.item(item(domain));
                            }
                        }
                        menu
                    })
            })
            .child({
                let view = view.clone();
                let (avatars, network) = {
                    let store = self.avatars.read(cx);
                    (store.enabled(), store.network())
                };
                let columns = self.columns();
                Button::new("graph-columns")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::Columns2))
                    .hint(t("graph.columns"))
                    .dropdown_menu(move |menu, _, _| {
                        let avatar_toggle = |label: &str, checked: bool, next: (bool, bool)| {
                            let view = view.clone();
                            PopupMenuItem::new(t(label)).checked(checked).on_click(
                                move |_, _, cx| {
                                    view.update(cx, |_, cx| {
                                        cx.emit(GraphViewEvent::AvatarsChanged {
                                            enabled: next.0,
                                            network: next.1,
                                        });
                                    });
                                },
                            )
                        };
                        let toggle =
                            |label: &str, checked: bool, change: fn(&mut GraphSettings)| {
                                let view = view.clone();
                                PopupMenuItem::new(t(label)).checked(checked).on_click(
                                    move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            this.change_settings(change, cx);
                                        });
                                    },
                                )
                            };
                        column_items(menu, &view, &columns)
                            .separator()
                            .item(toggle(
                                "graph.highlight_on_hover",
                                settings.highlight_on_hover,
                                |s| s.highlight_on_hover = !s.highlight_on_hover,
                            ))
                            .item(toggle("graph.minimap", settings.show_minimap, |s| {
                                s.show_minimap = !s.show_minimap;
                            }))
                            .item(toggle(
                                "graph.hide_ambiguous",
                                settings.hide_ambiguous_refs,
                                |s| s.hide_ambiguous_refs = !s.hide_ambiguous_refs,
                            ))
                            .item(toggle(
                                "graph.hide_prefetch",
                                settings.hide_prefetch_refs,
                                |s| s.hide_prefetch_refs = !s.hide_prefetch_refs,
                            ))
                            .item(toggle("graph.hide_notes", settings.hide_notes, |s| {
                                s.hide_notes = !s.hide_notes;
                            }))
                            .item(toggle("graph.signatures", settings.show_signatures, |s| {
                                s.show_signatures = !s.show_signatures;
                            }))
                            .separator()
                            .item(avatar_toggle("graph.avatars", avatars, (!avatars, network)))
                            .item(avatar_toggle(
                                "graph.remote_avatars",
                                network,
                                (avatars || !network, !network),
                            ))
                    })
            })
    }

    /// Propuesta de generar el commit-graph en un historial grande que no lo
    /// tiene: sin él, ordenar el historial obliga a leerlo entero.
    fn render_commit_graph_banner(
        &self,
        snapshot: &RepoSnapshot,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let busy = self.repo.read(cx).running().is_some();
        if snapshot.commit_graph
            || !snapshot.has_more
            || snapshot.info.is_shallow
            || self.commit_graph_dismissed
            || busy
        {
            return None;
        }
        let theme = cx.theme();
        Some(
            h_flex()
                .flex_shrink_0()
                .px_3()
                .py_1()
                .gap_2()
                .bg(theme.secondary)
                .border_b_1()
                .border_color(theme.border)
                .text_xs()
                .child(Icon::new(IconName::Info).xsmall())
                .child(div().flex_1().child(t("graph.commit_graph_missing")))
                .child(
                    Button::new("graph-write-commit-graph")
                        .xsmall()
                        .primary()
                        .label(t("graph.commit_graph_write"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.repo.update(cx, |repo, cx| {
                                repo.run(freekraken_repo_state::Operation::WriteCommitGraph, cx);
                            });
                        })),
                )
                .child(
                    Button::new("graph-dismiss-commit-graph")
                        .xsmall()
                        .ghost()
                        .label(t("graph.commit_graph_dismiss"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.commit_graph_dismissed = true;
                            cx.notify();
                        })),
                ),
        )
    }

    /// Minimapa del historial cargado: coincidencias, HEAD, selección y la
    /// parte visible (GRAPH-21).
    fn render_minimap(
        &self,
        snapshot: &Arc<RepoSnapshot>,
        selected: Option<NodeId>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let total = snapshot.items.len();
        let (head_row, selected_row) = self.marked_rows(snapshot, selected);
        let mut marks: Vec<MinimapMark> = self
            .matches
            .iter()
            .map(|&row| MinimapMark {
                row,
                color: theme.warning,
                strong: false,
            })
            .collect();
        for (row, color) in [(head_row, theme.success), (selected_row, theme.primary)] {
            if let Some(row) = row {
                marks.push(MinimapMark {
                    row,
                    color,
                    strong: true,
                });
            }
        }
        let visible = self.visible_rows();
        let view = cx.entity();
        freekraken_ui::minimap(
            "graph-minimap",
            total,
            Arc::new(marks),
            visible,
            MinimapColors {
                background: theme.secondary,
                viewport: theme.muted_foreground.opacity(0.25),
            },
            move |row, _, cx| {
                view.update(cx, |this, cx| {
                    this.scroll.scroll_to_item(row, ScrollStrategy::Center);
                    cx.notify();
                });
            },
        )
    }

    fn render_header(&self, graph_width: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let columns = self.columns();
        let view = cx.entity();
        let menu_columns = columns.clone();
        let cells: Vec<gpui::AnyElement> = columns
            .iter()
            .filter(|c| c.visible)
            .map(|column| {
                let id = column.id.clone();
                let key = id.key();
                let title = column_title(&id, &self.extra_columns);
                let cell = div()
                    .id(SharedString::from(format!("graph-col-{key}")))
                    .debug_selector(|| format!("graph-col-{key}"))
                    .relative()
                    .h_full()
                    .flex()
                    .items_center()
                    .px_2()
                    .cursor_grab()
                    .on_drag(
                        DraggedColumn {
                            id: id.clone(),
                            title: title.clone(),
                        },
                        |dragged, _, _, cx| cx.new(|_| dragged.clone()),
                    )
                    .drag_over::<DraggedColumn>(|style, _, _, cx| style.bg(cx.theme().drop_target))
                    .on_drop(cx.listener({
                        let id = id.clone();
                        move |this, dragged: &DraggedColumn, _, cx| {
                            this.move_column(&dragged.id, &id, cx);
                        }
                    }));
                let cell = match (&id, column.width) {
                    (ColumnId::Graph, _) => cell
                        .w(graph_width)
                        .flex_shrink_0()
                        // Con uno o dos carriles el título no cabe: basta el icono.
                        .when(graph_width < px(GRAPH_TITLE_MIN), |this| {
                            this.child(Icon::new(IconName::GitCommitHorizontal).xsmall())
                        })
                        .when(graph_width >= px(GRAPH_TITLE_MIN), |this| {
                            this.child(div().truncate().child(title))
                        }),
                    (_, Some(width)) => cell
                        .w(crate::column(width))
                        .flex_shrink_0()
                        .child(div().truncate().child(title))
                        .child(Self::render_resize_handle(&id, width, cx)),
                    (_, None) => cell.flex_1().min_w_0().child(div().truncate().child(title)),
                };
                cell.into_any_element()
            })
            .collect();
        h_flex()
            .id("graph-header")
            .h(px(24.))
            // La franja de marcas ocupa ese ancho en las filas.
            .when(self.settings.show_minimap, |this| {
                this.pr(px(freekraken_ui::MINIMAP_WIDTH))
            })
            .flex_shrink_0()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .bg(cx.theme().table_head)
            .border_b_1()
            .border_color(cx.theme().border)
            .children(cells)
            .on_drag_move(cx.listener(
                |this, event: &gpui::DragMoveEvent<ResizeColumn>, window, cx| {
                    let Some((id, start_x, start_width)) = this.resize_origin.clone() else {
                        return;
                    };
                    if event.drag(cx).0 != id {
                        return;
                    }
                    // Los anchos se guardan al 100 % de zoom.
                    let scale = f32::from(window.rem_size()) / 16.0;
                    let delta = f32::from(event.event.position.x - start_x) / scale.max(0.1);
                    this.columns.set_width(&id, start_width + delta);
                    cx.notify();
                },
            ))
            .context_menu(move |menu, _, _| {
                column_items(menu, &view, &menu_columns).separator().item({
                    let view = view.clone();
                    PopupMenuItem::new(t("graph.columns_reset")).on_click(move |_, _, cx| {
                        view.update(cx, GraphView::reset_columns);
                    })
                })
            })
    }

    /// Borde derecho de una columna: se arrastra para cambiar su ancho.
    fn render_resize_handle(id: &ColumnId, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let key = id.key();
        let origin_id = id.clone();
        div()
            .id(SharedString::from(format!("graph-col-resize-{key}")))
            .debug_selector(|| format!("graph-col-resize-{key}"))
            .absolute()
            .top_0()
            .right_0()
            .h_full()
            .w(px(6.))
            .occlude()
            .cursor_col_resize()
            .hover(|s| s.bg(cx.theme().border))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, _| {
                    this.resize_origin = Some((origin_id.clone(), event.position.x, width));
                }),
            )
            .on_drag(ResizeColumn(id.clone()), |dragged, _, _, cx| {
                cx.stop_propagation();
                cx.new(|_| dragged.clone())
            })
    }

    /// Fin de un cambio de ancho: se guarda.
    fn finish_resize(&mut self, cx: &mut Context<Self>) {
        if self.resize_origin.take().is_some() {
            cx.emit(GraphViewEvent::ColumnsChanged(self.columns.clone()));
            cx.notify();
        }
    }

    fn render_message(text: &str, cx: &App) -> gpui::Div {
        div()
            .flex_1()
            .min_w_0()
            .px_2()
            .truncate()
            .text_color(cx.theme().foreground)
            .child(text.to_owned())
    }

    fn render_footer(snapshot: &RepoSnapshot, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        snapshot.has_more.then(|| {
            h_flex()
                .h(px(32.))
                .flex_shrink_0()
                .justify_center()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(
                    Button::new("graph-show-all")
                        .ghost()
                        .xsmall()
                        .label(freekraken_i18n::t_count(
                            "graph.show_all",
                            snapshot.items.len(),
                            &[],
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.on_show_all(&ShowAll, window, cx);
                        })),
                )
        })
    }

    fn render_placeholder(text: SharedString, cx: &App) -> impl IntoElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(text)
    }
}

impl Focusable for GraphView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Lo necesario para pintar una fila, copiado fuera de la entidad.
#[allow(clippy::struct_excessive_bools, reason = "estado visual de la fila")]
struct RowData {
    ix: usize,
    item: GraphItem,
    row: Row,
    labels: Vec<RefLabel>,
    /// Rama dueña, para la etiqueta fantasma.
    ghost: Option<RefLabel>,
    /// Lo que se lee al pasar el ratón por su tag: la anotación y si falta
    /// en el remoto (TAG-04, GRAPH-18).
    tag_note: Option<String>,
    /// El tag de la etiqueta no está en ningún remoto.
    tag_unpublished: bool,
    /// Firma verificada del commit (GRAPH-19).
    signature: Option<SignatureStatus>,
    selected: bool,
    /// Segundo commit de una comparación.
    compared: bool,
    /// Marcado en una selección múltiple (Ctrl+clic o Mayús+clic).
    marked: bool,
    dimmed: bool,
}

/// Lo común a todas las filas de un frame.
struct RowContext {
    view: Entity<GraphView>,
    row_menu: Option<RowMenu>,
    extra_columns: Vec<ExtraColumn>,
    /// Columnas visibles, en orden.
    columns: Vec<Column>,
    /// Nombres de refs con ambigüedad (GRAPH-22).
    ambiguous: std::collections::HashSet<String>,
    /// Icono y nombre del proveedor de cada remoto (GRAPH-04).
    remotes: std::collections::HashMap<String, (RemoteIcon, Option<&'static str>)>,
    /// Operación a medias: la fila WIP lo dice (GRAPH-08).
    progress: Option<freekraken_git::InProgress>,
    /// Stash que se renombra en su fila y su campo.
    stash_edit: Option<(usize, Entity<InputState>)>,
    /// Commit en cuya fila se escribe el nombre de una rama nueva.
    branch_edit: Option<(freekraken_git::Oid, Entity<InputState>)>,
    unpublished: Arc<std::collections::HashSet<freekraken_git::Oid>>,
    /// Selección múltiple (del más nuevo al más antiguo; vacía con uno
    /// solo): arrastrar una de sus filas arrastra todas.
    selection: Arc<Vec<freekraken_git::Oid>>,
    avatars: Entity<AvatarStore>,
    repo: Entity<Repository>,
    settings: GraphSettings,
    graph_width: Pixels,
    row_height: Pixels,
    dark: bool,
    now: i64,
    /// Filas totales, para que el lector diga «n de m».
    rows: usize,
}

impl Render for GraphView {
    #[allow(clippy::too_many_lines, reason = "render declarativo de la lista")]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        freekraken_ui::sync_placeholders(
            &mut self.placeholder_locale,
            &[(&self.search, "graph.search")],
            window,
            cx,
        );
        let repo = self.repo.read(cx);
        let state = repo.state().clone();
        let snapshot = repo.snapshot().cloned();
        let selected = repo.selected();
        let partner = repo.compare_partner();
        let selection = repo.selection();
        let marked: Arc<Vec<freekraken_git::Oid>> = Arc::new(if selection.len() > 1 {
            selection
        } else {
            Vec::new()
        });
        let highlight = repo
            .highlight()
            .filter(|_| self.settings.highlight_on_hover)
            .map(str::to_owned);

        let base = v_flex()
            .id("commit-graph")
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .role(gpui::Role::ListBox)
            .aria_label(a11y::list_label(
                snapshot.as_ref().map_or(0, |s| s.items.len()),
            ))
            .on_action(cx.listener(Self::on_previous))
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_extend_previous))
            .on_action(cx.listener(Self::on_extend_next))
            .on_action(cx.listener(Self::on_first))
            .on_action(cx.listener(Self::on_last))
            .on_action(cx.listener(Self::on_branch_next))
            .on_action(cx.listener(Self::on_branch_previous))
            .on_action(cx.listener(|this, _: &OpenDiff, window, cx| {
                // En un campo (buscar, renombrar) Enter es suyo.
                if this.focus_handle.is_focused(window) {
                    cx.emit(GraphViewEvent::OpenDiff);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(Self::on_show_all))
            .on_action(cx.listener(Self::on_focus_search))
            .on_action(cx.listener(Self::on_clear_search))
            .on_drop(cx.listener(|this, _: &ResizeColumn, _, cx| this.finish_resize(cx)))
            // Al cambiar el ancho, el ratón puede soltarse fuera del grafo.
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_resize(cx)),
            )
            .size_full()
            .bg(cx.theme().background)
            .child(self.render_toolbar(snapshot.as_ref(), cx));

        let Some(snapshot) = snapshot else {
            let text = match state {
                LoadState::Failed(err) => err,
                _ => t("graph.loading").into(),
            };
            return base.child(Self::render_placeholder(text, cx));
        };
        if snapshot.items.is_empty() {
            return base.child(Self::render_placeholder(t("graph.empty").into(), cx));
        }

        let lanes = f32::from(snapshot.max_width().clamp(1, 24));
        let graph_width = px(lanes * LANE_WIDTH + 2.0 * GRAPH_PAD);
        let list_snapshot: Arc<RepoSnapshot> = snapshot.clone();
        let has_query = !self.parsed.is_empty();
        let matches = self.matches.clone();
        let author = self.author.clone();
        let hovered = self.hovered_row;
        let ambiguous = snapshot.refs.ambiguous_names();
        let hide_ambiguous = self.settings.hide_ambiguous_refs;
        // Prefetch y notes (GRAPH-22), detrás de las demás etiquetas.
        let extra_labels = std::rc::Rc::new(extra_labels(&snapshot.refs, &self.settings));
        let ctx = std::rc::Rc::new(RowContext {
            view: cx.entity(),
            row_menu: self.row_menu.clone(),
            extra_columns: self.extra_columns.clone(),
            columns: self.columns().into_iter().filter(|c| c.visible).collect(),
            remotes: snapshot
                .refs
                .remotes
                .iter()
                .map(|r| {
                    let url = r.url.as_deref();
                    (
                        r.name.clone(),
                        (RemoteIcon::of(url), url.and_then(provider_name)),
                    )
                })
                .collect(),
            progress: snapshot.in_progress.clone(),
            ambiguous: ambiguous.clone(),
            stash_edit: self.stash_edit.as_ref().map(|e| (e.index, e.input.clone())),
            branch_edit: self.branch_edit.as_ref().map(|e| (e.oid, e.input.clone())),
            unpublished: self.unpublished.clone(),
            selection: marked.clone(),
            avatars: self.avatars.clone(),
            repo: self.repo.clone(),
            settings: self.settings.clone(),
            graph_width,
            row_height: self.row_height,
            dark: cx.theme().is_dark(),
            now: jiff::Timestamp::now().as_second(),
            rows: snapshot.items.len(),
        });

        let remote_tags = self.remote_tags.clone();
        let list = uniform_list(
            "commit-graph-rows",
            snapshot.items.len(),
            move |range, _window, cx| {
                range
                    .map(|ix| {
                        let item = list_snapshot.items[ix].clone();
                        if let GraphItem::Commit(c) = &item
                            && !c.is_merge()
                        {
                            ctx.avatars
                                .update(cx, |store, cx| store.request(&c.author.email, cx));
                        }
                        let mut labels = item
                            .oid()
                            .and_then(|oid| list_snapshot.labels.get(&oid).cloned())
                            .unwrap_or_default();
                        if hide_ambiguous {
                            labels.retain(|l| !ambiguous.contains(&l.name));
                        }
                        if let Some(extra) = item.oid().and_then(|oid| extra_labels.get(&oid)) {
                            labels.extend(extra.iter().cloned());
                        }
                        let owner = list_snapshot.owner_of(ix);
                        let is_selected = selected == Some(item.node_id());
                        // El commit seleccionado nunca se atenúa.
                        let dimmed = !is_selected
                            && ((has_query && matches.binary_search(&ix).is_err())
                                || author.as_ref().is_some_and(|a| {
                                    search::author_email(&item).is_none_or(|e| !a.contains(&e))
                                })
                                || highlight
                                    .as_ref()
                                    .is_some_and(|h| owner.is_none_or(|o| o.name != *h)));
                        let ghost = (labels.is_empty() && (is_selected || hovered == Some(ix)))
                            .then(|| owner.cloned())
                            .flatten();
                        let is_marked =
                            !is_selected && item.oid().is_some_and(|oid| marked.contains(&oid));
                        let tag = labels
                            .first()
                            .filter(|l| l.kind == RefKind::Tag)
                            .map(|l| l.name.clone());
                        let tag_unpublished = tag.as_ref().is_some_and(|tag| {
                            remote_tags.as_ref().is_some_and(|set| !set.contains(tag))
                        });
                        let tag_note = tag.and_then(|tag| {
                            list_snapshot
                                .refs
                                .tags
                                .iter()
                                .find(|t| t.name == tag)
                                .and_then(|t| t.message.clone())
                        });
                        let signature = match &item {
                            GraphItem::Commit(c) if ctx.settings.show_signatures => {
                                ctx.repo
                                    .update(cx, |repo, cx| repo.request_signature(c.oid, cx));
                                ctx.repo.read(cx).graph_signature(c.oid).cloned()
                            }
                            _ => None,
                        };
                        let data = RowData {
                            tag_note,
                            tag_unpublished,
                            signature,
                            selected: is_selected,
                            compared: match partner {
                                // El árbol de trabajo es la fila del WIP.
                                Some(p) if p.is_zero() => matches!(item, GraphItem::Wip(_)),
                                p => !is_marked && p.is_some() && item.oid() == p,
                            },
                            marked: is_marked,
                            ix,
                            row: list_snapshot.rows[ix].clone(),
                            item,
                            labels,
                            ghost,
                            dimmed,
                        };
                        render_row(&data, &ctx, cx)
                    })
                    .collect()
            },
        )
        .track_scroll(&self.scroll)
        .flex_1();

        let body = h_flex()
            .flex_1()
            .min_h_0()
            .items_stretch()
            .child(list)
            .when(self.settings.show_minimap, |this| {
                this.child(self.render_minimap(&snapshot, selected, cx))
            });
        base.children(self.render_commit_graph_banner(&snapshot, cx))
            .child(self.render_header(graph_width, cx).into_any_element())
            .child(body)
            .children(Self::render_footer(&snapshot, cx))
    }
}

#[allow(clippy::too_many_lines, reason = "render declarativo de una fila")]
fn render_row(data: &RowData, ctx: &RowContext, cx: &App) -> gpui::AnyElement {
    let theme = cx.theme();
    let node_color = lane_color(data.row.color as usize, ctx.dark);
    let (message, author, when, sha, muted) = match &data.item {
        GraphItem::Wip(status) => (
            wip_text(status, ctx.progress.as_ref()),
            String::new(),
            String::new(),
            String::new(),
            false,
        ),
        GraphItem::Commit(c) => (
            c.summary.clone(),
            match c.other_authors().count() {
                0 => c.author.name.clone(),
                others => format!("{} +{others}", c.author.name),
            },
            format::time_label(c.author.time, ctx.now),
            c.oid.short(7),
            false,
        ),
        GraphItem::Stash(s) => (
            s.message.clone(),
            String::new(),
            format::time_label(s.time, ctx.now),
            s.oid.short(7),
            true,
        ),
        GraphItem::Worktree(w) => (
            freekraken_i18n::t_count(
                "graph.worktree_wip",
                w.changed,
                &[("name", &worktree_label(w))],
            ),
            String::new(),
            String::new(),
            String::new(),
            true,
        ),
    };
    let avatar = match &data.item {
        GraphItem::Commit(c) if !c.is_merge() => {
            Some(match ctx.avatars.read(cx).image(&c.author.email) {
                Some(image) => NodeAvatar::Image(image),
                None if is_bot(&c.author.name, &c.author.email) => NodeAvatar::Bot,
                None => NodeAvatar::Initials(format::initials(&c.author.name)),
            })
        }
        _ => None,
    };
    let ix = data.ix;
    let is_wip = matches!(data.item, GraphItem::Wip(_));
    let double_click = match &data.item {
        GraphItem::Worktree(w) => Some(w.path.clone()),
        _ => None,
    };
    let mut signature = data
        .signature
        .as_ref()
        .filter(|s| s.is_signed())
        .map(|s| signature_mark(ix, s, cx));
    let view = ctx.view.clone();
    let hover_view = ctx.view.clone();
    let right_view = ctx.view.clone();
    let drop = drop_target(&data.item, &data.labels).map(|target| (target, ctx.view.clone()));
    // Los commits se sueltan sobre cualquier commit: cherry-pick en su
    // rama local o cambiarlos de sitio.
    let commit_drop = drop
        .clone()
        .zip(data.item.oid())
        .map(|((target, view), onto)| (target, view, onto));
    // Las filas de commit se arrastran (con la selección entera si son
    // parte de ella).
    let dragged_commit = match &data.item {
        GraphItem::Commit(c) => Some(DraggedCommit {
            oid: c.oid,
            summary: c.summary.clone(),
            commits: if ctx.selection.contains(&c.oid) {
                ctx.selection.iter().rev().copied().collect()
            } else {
                vec![c.oid]
            },
        }),
        _ => None,
    };
    let unpublished = data
        .item
        .oid()
        .is_some_and(|oid| ctx.unpublished.contains(&oid));

    h_flex()
        .id(("graph-row", ix))
        .debug_selector(move || format!("graph-row-{ix}"))
        .role(gpui::Role::ListBoxOption)
        .aria_label(a11y::row_label(&data.item, &data.labels, ctx.now))
        .aria_selected(data.selected || data.marked)
        .aria_position_in_set(ix + 1)
        .aria_size_of_set(ctx.rows)
        .when(
            data.selected,
            gpui::StatefulInteractiveElement::aria_active_descendant,
        )
        .h(ctx.row_height)
        .w_full()
        .text_sm()
        .cursor_pointer()
        .when(data.selected || data.compared || data.marked, |this| {
            this.bg(theme.list_active)
        })
        .when(data.compared, |this| {
            this.border_y_1().border_color(theme.primary)
        })
        .when(!data.selected && !data.compared && !data.marked, |this| {
            this.hover(|s| s.bg(theme.list_hover))
        })
        .when(data.dimmed, |this| this.opacity(DIMMED))
        .when_some(drop, |this, (target, view)| {
            this.drag_over::<DraggedRef>(|style, _, _, cx| style.bg(cx.theme().drop_target))
                .on_drop(move |dragged: &DraggedRef, _, cx| {
                    let event = GraphViewEvent::RefDropped {
                        source: dragged.clone(),
                        target: target.clone(),
                    };
                    view.update(cx, |_, cx| cx.emit(event));
                })
        })
        .when_some(commit_drop, |this, (target, view, onto)| {
            this.drag_over::<DraggedCommit>(|style, _, _, cx| style.bg(cx.theme().drop_target))
                .on_drop(move |dragged: &DraggedCommit, _, cx| {
                    let event = GraphViewEvent::CommitDropped {
                        commit: dragged.clone(),
                        target: target.clone(),
                        onto,
                    };
                    view.update(cx, |_, cx| cx.emit(event));
                })
        })
        .when_some(dragged_commit, |this, dragged| {
            this.on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
        })
        .on_hover(move |hovered, _, cx| {
            hover_view.update(cx, |this, cx| {
                if *hovered {
                    this.set_hovered(Some(ix), cx);
                } else if this.hovered_row == Some(ix) {
                    this.set_hovered(None, cx);
                }
            });
        })
        // El clic derecho selecciona la fila (salvo que ya forme parte de la
        // selección), para que el menú y el panel de detalle hablen del mismo
        // commit.
        .when(!(data.selected || data.marked), |this| {
            let view = right_view.clone();
            this.on_mouse_down(gpui::MouseButton::Right, move |_, window, cx| {
                view.update(cx, |this, cx| {
                    window.focus(&this.focus_handle, cx);
                    this.select_index(ix, cx);
                });
            })
        })
        .on_click(move |event, window, cx| {
            if event.click_count() >= 2 {
                let event = match &double_click {
                    Some(path) => GraphViewEvent::OpenWorktree(path.clone()),
                    None if is_wip => GraphViewEvent::OpenDiff,
                    None => return,
                };
                view.update(cx, |_, cx| cx.emit(event));
                return;
            }
            let modifiers = event.modifiers();
            let toggle = modifiers.secondary(cx);
            let range = modifiers.shift;
            view.update(cx, |this, cx| {
                window.focus(&this.focus_handle, cx);
                if range {
                    this.range_index(ix, cx);
                } else if toggle {
                    this.compare_index(ix, cx);
                } else {
                    this.select_index(ix, cx);
                }
            });
        })
        .children(ctx.columns.iter().map(|col| {
            let width = col.width.map(column);
            let text_cell = |text: String| {
                let cell = div()
                    .flex_shrink_0()
                    .px_2()
                    .truncate()
                    .text_color(theme.muted_foreground)
                    .child(text);
                match width {
                    Some(w) => cell.w(w),
                    None => cell,
                }
            };
            match &col.id {
                ColumnId::Refs => match &ctx.branch_edit {
                    Some((oid, input)) if data.item.oid() == Some(*oid) => div()
                        .when_some(width, gpui::Styled::w)
                        .flex_shrink_0()
                        .px_1()
                        .child(
                            Input::new(input)
                                .xsmall()
                                .prefix(Icon::new(IconName::GitBranch).xsmall()),
                        )
                        .into_any_element(),
                    _ => render_labels(data, node_color, width, ctx, cx).into_any_element(),
                },
                ColumnId::Graph => h_flex()
                    .flex_shrink_0()
                    .child(render_graph_cell(
                        data,
                        avatar.clone(),
                        ctx,
                        theme.background,
                        theme.danger,
                    ))
                    // Commit de una rama local que no está en ningún remoto (GRAPH-18).
                    .when(unpublished, |this| {
                        this.child(
                            div()
                                .id(("graph-unpublished", ix))
                                .flex_shrink_0()
                                .pl_2()
                                .debug_selector(|| "graph-unpublished".into())
                                .tooltip(|window, cx| {
                                    gpui::component::tooltip::Tooltip::new(freekraken_i18n::t(
                                        "graph.unpublished",
                                    ))
                                    .build(window, cx)
                                })
                                .child(
                                    gpui::component::Icon::new(IconName::ArrowUp)
                                        .xsmall()
                                        .text_color(theme.warning),
                                ),
                        )
                    })
                    .children(signature.take())
                    .into_any_element(),
                ColumnId::Message => match (&data.item, &ctx.stash_edit) {
                    (GraphItem::Stash(stash), Some((index, input))) if stash.index == *index => {
                        div()
                            .flex_1()
                            .min_w_0()
                            .px_1()
                            .child(Input::new(input).xsmall())
                            .into_any_element()
                    }
                    (GraphItem::Stash(stash), _) => {
                        let index = stash.index;
                        let view = ctx.view.clone();
                        GraphView::render_message(&message, cx)
                            .id(("stash-message", ix))
                            .text_color(theme.muted_foreground)
                            .italic()
                            .on_click(move |event, window, cx| {
                                if event.click_count() >= 2 {
                                    view.update(cx, |this, cx| this.edit_stash(index, window, cx));
                                }
                            })
                            .into_any_element()
                    }
                    _ => GraphView::render_message(&message, cx)
                        .when(muted, |this| {
                            this.text_color(theme.muted_foreground).italic()
                        })
                        .into_any_element(),
                },
                ColumnId::Author => text_cell(author.clone()).into_any_element(),
                ColumnId::Date => text_cell(when.clone()).into_any_element(),
                ColumnId::Sha => text_cell(sha.clone())
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .into_any_element(),
                ColumnId::Extra(title) => {
                    let text = ctx
                        .extra_columns
                        .iter()
                        .find(|c| c.title.as_ref() == title)
                        .and_then(|c| data.item.oid().and_then(|oid| c.cells.get(&oid).cloned()))
                        .unwrap_or_default();
                    text_cell(text.to_string()).into_any_element()
                }
            }
        }))
        .map(|row| match ctx.row_menu.clone() {
            Some(menu) => {
                let node = data.item.node_id();
                row.context_menu(move |popup, window, cx| menu(node, popup, window, cx))
                    .into_any_element()
            }
            None => row.into_any_element(),
        })
}

/// Etiquetas de prefetch y de notes por commit, sin las que se ocultan.
fn extra_labels(
    refs: &freekraken_git::RefsSnapshot,
    settings: &GraphSettings,
) -> std::collections::HashMap<freekraken_git::Oid, Vec<RefLabel>> {
    if settings.hide_prefetch_refs && settings.hide_notes {
        return std::collections::HashMap::new();
    }
    let mut labels = refs.extra_labels();
    labels.retain(|_, list| {
        list.retain(|l| match l.kind {
            RefKind::Prefetch => !settings.hide_prefetch_refs,
            RefKind::Notes => !settings.hide_notes,
            _ => true,
        });
        !list.is_empty()
    });
    labels
}

fn label_icon(label: &RefLabel) -> IconName {
    match label.kind {
        RefKind::Head => IconName::GitCommitHorizontal,
        RefKind::LocalBranch => IconName::Laptop,
        RefKind::RemoteBranch => IconName::Cloud,
        RefKind::Tag => IconName::Tag,
        RefKind::Prefetch => IconName::Download,
        RefKind::Notes => IconName::MessageSquare,
    }
}

/// Título de una columna en la cabecera y en los menús.
fn column_title(id: &ColumnId, extra: &[ExtraColumn]) -> SharedString {
    match id {
        ColumnId::Refs => t("graph.col.refs").into(),
        ColumnId::Graph => t("graph.col.graph").into(),
        ColumnId::Message => t("graph.col.message").into(),
        ColumnId::Author => t("graph.col.author").into(),
        ColumnId::Date => t("graph.col.date").into(),
        ColumnId::Sha => t("graph.col.sha").into(),
        ColumnId::Extra(title) => extra
            .iter()
            .find(|c| c.title.as_ref() == title)
            .map_or_else(|| title.clone().into(), |c| c.title.clone()),
    }
}

/// Una casilla por columna (menos el mensaje, que siempre se ve) para
/// mostrarla u ocultarla en este repo, también las de los plugins.
fn column_items(menu: PopupMenu, view: &Entity<GraphView>, columns: &[Column]) -> PopupMenu {
    let extra: Vec<ExtraColumn> = Vec::new();
    columns
        .iter()
        .filter(|c| c.id.can_hide())
        .fold(menu, |menu, column| {
            let view = view.clone();
            let id = column.id.clone();
            let title = match &id {
                ColumnId::Extra(title) => SharedString::from(title.clone()),
                other => column_title(other, &extra),
            };
            menu.item(PopupMenuItem::new(title).checked(column.visible).on_click(
                move |_, _, cx| {
                    view.update(cx, |this, cx| this.toggle_column(&id, cx));
                },
            ))
        })
}

/// Icono de un remoto según el proveedor de su URL (GRAPH-04).
#[derive(Debug, Clone, PartialEq, Eq)]
enum RemoteIcon {
    Icon(IconName),
    /// Ruta del logotipo del proveedor entre los assets.
    Logo(SharedString),
}

impl RemoteIcon {
    fn of(url: Option<&str>) -> Self {
        let Some(url) = url.map(str::to_ascii_lowercase) else {
            return Self::Icon(IconName::Cloud);
        };
        // Rutas locales y `file://`: otro repo del disco.
        if url.starts_with('/') || url.starts_with("file:") || url.starts_with('.') {
            return Self::Icon(IconName::HardDrive);
        }
        let logo = ["github", "gitlab", "bitbucket", "gitea"]
            .into_iter()
            .find(|name| url.contains(name))
            .and_then(freekraken_ui::logo_path);
        if let Some(logo) = logo {
            return Self::Logo(logo);
        }
        let known = provider_name(&url).is_some();
        Self::Icon(if known {
            IconName::Server
        } else {
            IconName::Cloud
        })
    }

    fn render(&self, color: Hsla) -> gpui::AnyElement {
        match self {
            Self::Icon(icon) => Icon::new(*icon)
                .xsmall()
                .text_color(color)
                .into_any_element(),
            Self::Logo(path) => gpui::svg()
                .path(path.clone())
                .size(px(11.))
                .flex_shrink_0()
                .text_color(color)
                .into_any_element(),
        }
    }
}

/// Nombre de un worktree y su rama.
fn worktree_label(worktree: &freekraken_repo_state::WorktreeWip) -> String {
    match &worktree.branch {
        Some(branch) => format!("{} · {branch}", worktree.name()),
        None => worktree.name(),
    }
}

/// Texto de la fila WIP: los cambios o, con una operación a medias, cuál es
/// y cuántos archivos quedan en conflicto.
fn wip_text(
    status: &freekraken_git::StatusSummary,
    progress: Option<&freekraken_git::InProgress>,
) -> String {
    use freekraken_git::InProgressKind;
    let Some(progress) = progress.filter(|p| p.kind != InProgressKind::Bisect) else {
        return freekraken_i18n::t_count("graph.wip", status.total() as usize, &[]);
    };
    let name = t(match progress.kind {
        InProgressKind::Merge | InProgressKind::Bisect => "graph.progress_merge",
        InProgressKind::Rebase => "graph.progress_rebase",
        InProgressKind::CherryPick => "graph.progress_cherry_pick",
        InProgressKind::Revert => "graph.progress_revert",
        InProgressKind::ApplyMailbox => "graph.progress_apply",
    });
    if status.conflicted == 0 {
        t_with("graph.progress_ready", &[("name", &name)])
    } else {
        freekraken_i18n::t_count(
            "graph.progress_conflicts",
            status.conflicted as usize,
            &[("name", &name)],
        )
    }
}

/// Insignia de la firma de un commit, con su detalle al pasar el ratón.
fn signature_mark(ix: usize, signature: &SignatureStatus, cx: &App) -> gpui::AnyElement {
    let theme = cx.theme();
    let (icon, color) = match signature.code {
        'G' => (IconName::ShieldCheck, theme.success),
        'U' => (IconName::ShieldCheck, theme.warning),
        'X' | 'Y' => (IconName::ShieldAlert, theme.warning),
        'E' => (IconName::ShieldAlert, theme.muted_foreground),
        _ => (IconName::ShieldAlert, theme.danger),
    };
    let tip: SharedString = if signature.signer.is_empty() {
        t(signature.text_key()).into()
    } else {
        format!("{} · {}", t(signature.text_key()), signature.signer).into()
    };
    div()
        .id(("graph-signature", ix))
        .flex_shrink_0()
        .pl_1()
        .debug_selector(move || format!("graph-signature-{ix}"))
        .tooltip(move |window, cx| {
            gpui::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
        })
        .child(Icon::new(icon).xsmall().text_color(color))
        .into_any_element()
}

/// Nombre del proveedor de una URL, para el tooltip del icono.
fn provider_name(url: &str) -> Option<&'static str> {
    let url = url.to_ascii_lowercase();
    [
        ("github", "GitHub"),
        ("gitlab", "GitLab"),
        ("bitbucket", "Bitbucket"),
        ("dev.azure.com", "Azure DevOps"),
        ("visualstudio.com", "Azure DevOps"),
        ("codeberg", "Codeberg"),
        ("gitea", "Gitea"),
        ("forgejo", "Forgejo"),
    ]
    .into_iter()
    .find(|(needle, _)| url.contains(needle))
    .map(|(_, name)| name)
}

/// Etiqueta principal con el color del carril y «+N» si hay más. Sin
/// etiquetas propias, muestra traslúcida la rama dueña (etiqueta fantasma).
#[allow(clippy::too_many_lines, reason = "render declarativo de las etiquetas")]
fn render_labels(
    data: &RowData,
    color: Hsla,
    width: Option<gpui::Rems>,
    ctx: &RowContext,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let ghost = data.labels.is_empty() && data.ghost.is_some();
    let main = data.labels.first().or(data.ghost.as_ref());
    let pill = main.map(|label| {
        // Las ramas propias de la fila se pueden arrastrar sobre otra.
        let dragged = (!ghost
            && matches!(label.kind, RefKind::LocalBranch | RefKind::RemoteBranch))
        .then(|| DraggedRef {
            name: label.name.clone(),
            local: label.kind == RefKind::LocalBranch,
        });
        let bg = color.opacity(if ctx.dark { 0.22 } else { 0.16 });
        let repo = ctx.repo.clone();
        let name = label.name.clone();
        let highlight = ctx.settings.highlight_on_hover;
        let view = ctx.view.clone();
        let activated = label.clone();
        let ambiguous = !ghost && ctx.ambiguous.contains(&label.name);
        // Icono del proveedor en las ramas remotas y en la marca de la
        // remota unida a la local.
        let remote_of = |name: &str| {
            ctx.remotes
                .get(name)
                .map_or(RemoteIcon::Icon(IconName::Cloud), |(icon, _)| icon.clone())
        };
        let icon = match label.kind {
            RefKind::RemoteBranch => label
                .name
                .split_once('/')
                .map_or(RemoteIcon::Icon(IconName::Cloud), |(remote, _)| {
                    remote_of(remote)
                }),
            _ => RemoteIcon::Icon(label_icon(label)),
        };
        let merged_icon = label.merged_remote.as_deref().map(remote_of);
        let tip: Option<SharedString> = if ambiguous {
            Some(t_with("graph.ambiguous_ref", &[("name", &label.name)]).into())
        } else if label.kind == RefKind::Prefetch {
            Some(t_with("graph.prefetch_ref", &[("name", &label.name)]).into())
        } else if label.kind == RefKind::Notes {
            Some(t_with("graph.notes_ref", &[("name", &label.name)]).into())
        } else if label.kind == RefKind::Tag {
            let mut lines = vec![label.name.clone()];
            lines.extend(data.tag_note.clone());
            if data.tag_unpublished {
                lines.push(t("graph.tag_unpublished"));
            }
            (lines.len() > 1).then(|| lines.join("\n").into())
        } else {
            let remote = match label.kind {
                RefKind::RemoteBranch => label.name.split_once('/').map(|(r, _)| r),
                _ => label.merged_remote.as_deref(),
            };
            remote
                .and_then(|r| ctx.remotes.get(r).and_then(|(_, p)| p.map(|p| (r, p))))
                .map(|(remote, provider)| format!("{} · {remote} ({provider})", label.name).into())
        };
        h_flex()
            .id(("ref-pill", data.ix))
            .debug_selector(|| format!("ref-pill-{}", data.ix))
            .min_w_0()
            .gap_1()
            .px_1p5()
            .h(px(18.))
            .rounded(px(4.))
            .border_1()
            .border_color(color)
            .bg(bg)
            .text_xs()
            .when(ghost, |this| this.opacity(0.5).border_dashed())
            .when(highlight, |this| {
                this.on_hover(move |hovered, _, cx| {
                    let name = hovered.then(|| name.clone());
                    repo.update(cx, |repo, cx| repo.set_highlight(name, cx));
                })
            })
            .child(icon.render(color))
            .when_some(merged_icon, |this, icon| this.child(icon.render(color)))
            .when(ambiguous, |this| {
                this.child(
                    Icon::new(IconName::TriangleAlert)
                        .xsmall()
                        .text_color(cx.theme().warning),
                )
            })
            .when_some(tip, |this, tip| {
                this.tooltip(move |window, cx| {
                    gpui::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
            })
            .when(label.is_head && !ghost, |this| {
                this.child(Icon::new(IconName::Check).xsmall().text_color(color))
            })
            .child(div().truncate().child(label.name.clone()))
            .when(data.tag_unpublished && label.kind == RefKind::Tag, |this| {
                this.child(
                    Icon::new(IconName::ArrowUp)
                        .xsmall()
                        .text_color(cx.theme().warning),
                )
            })
            .on_click(move |event, _, cx| {
                if event.click_count() >= 2 {
                    let label = activated.clone();
                    view.update(cx, |_, cx| cx.emit(GraphViewEvent::LabelActivated(label)));
                }
            })
            .when_some(dragged, |this, dragged| {
                this.cursor_grab()
                    .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            })
    });
    let more = data.labels.len().saturating_sub(1);
    let tooltip: SharedString = data
        .labels
        .iter()
        .map(|l| l.name.as_str())
        .collect::<Vec<_>>()
        .join("\n")
        .into();
    h_flex()
        .when_some(width, gpui::Styled::w)
        .flex_shrink_0()
        .px_2()
        .gap_1()
        .children(pill)
        .when(more > 0, |this| {
            this.child(
                div()
                    .id("more-refs")
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("+{more}"))
                    .tooltip(move |window, cx| {
                        gpui::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
                    }),
            )
        })
}

fn lane_x(origin: Pixels, lane: u16) -> Pixels {
    origin + px(GRAPH_PAD + f32::from(lane) * LANE_WIDTH + LANE_WIDTH / 2.0)
}

/// Celda del grafo: líneas pintadas en un canvas y el nodo encima.
/// Lo que se pinta dentro del nodo de un commit.
#[derive(Clone)]
enum NodeAvatar {
    Initials(String),
    /// Cuenta automática sin imagen.
    Bot,
    Image(Arc<gpui::Image>),
}

/// Quién firma un commit: lo que dicen su nodo y su etiqueta (GRAPH-20).
struct Attribution {
    bot: bool,
    /// Co-autores, sin contar al autor.
    others: usize,
    text: String,
}

fn attribution(item: &GraphItem) -> Option<Attribution> {
    let GraphItem::Commit(commit) = item else {
        return None;
    };
    let bot = is_bot(&commit.author.name, &commit.author.email);
    let others: Vec<&str> = commit.other_authors().map(|p| p.name.as_str()).collect();
    let mut text = if bot {
        t_with("graph.node_bot", &[("name", &commit.author.name)])
    } else {
        commit.author.name.clone()
    };
    if !others.is_empty() {
        text.push('\n');
        text.push_str(&t_with("graph.node_with", &[("names", &others.join(", "))]));
    }
    Some(Attribution {
        bot,
        others: others.len(),
        text,
    })
}

fn render_graph_cell(
    data: &RowData,
    avatar: Option<NodeAvatar>,
    ctx: &RowContext,
    background: Hsla,
    danger: Hsla,
) -> impl IntoElement {
    let (ix, item, row) = (data.ix, &data.item, data.row.clone());
    let (width, height, dark) = (ctx.graph_width, ctx.row_height, ctx.dark);
    let kind = match item {
        GraphItem::Wip(status) if status.conflicted > 0 => NodeKind::Conflict,
        GraphItem::Wip(_) | GraphItem::Worktree(_) => NodeKind::Wip,
        GraphItem::Stash(_) => NodeKind::Stash,
        GraphItem::Commit(c) if c.is_merge() => NodeKind::Merge,
        GraphItem::Commit(_) => NodeKind::Commit,
    };
    let node_color = lane_color(row.color as usize, dark);
    let node_x = px(GRAPH_PAD + f32::from(row.lane) * LANE_WIDTH + LANE_WIDTH / 2.0);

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
                    paint_edges(bounds, &row, dark, kind, window);
                    paint_node(bounds, &row, kind, node_color, background, danger, window);
                },
            )
            .absolute()
            .size_full(),
        )
        .when_some(avatar.zip(attribution(item)), |this, (avatar, who)| {
            // Los bots llevan un nodo cuadrado; las personas, redondo.
            let corner = if who.bot { px(4.) } else { px(AVATAR) };
            let tip: SharedString = who.text.into();
            let node = div()
                .id(("graph-node", ix))
                .tooltip(move |window, cx| {
                    gpui::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                })
                .absolute()
                .left(node_x - px(AVATAR / 2.0))
                .top(height / 2.0 - px(AVATAR / 2.0))
                .size(px(AVATAR))
                .rounded(corner)
                .overflow_hidden()
                .bg(node_color)
                .border_2()
                .border_color(node_color)
                .flex()
                .items_center()
                .justify_center();
            this.child(match avatar {
                NodeAvatar::Initials(initials) => node
                    .text_size(px(8.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(gpui::black())
                    .child(initials),
                NodeAvatar::Bot => node.child(
                    Icon::new(IconName::Bot)
                        .size(px(AVATAR - 6.))
                        .text_color(gpui::black()),
                ),
                NodeAvatar::Image(image) => node.child(
                    gpui::img(image)
                        .size_full()
                        .rounded(corner)
                        .object_fit(gpui::ObjectFit::Cover),
                ),
            })
            // Cuántas personas más firman el commit.
            .when(who.others > 0, |this| {
                this.child(
                    div()
                        .absolute()
                        .left(node_x + px(AVATAR / 2.0 - CO_AUTHORS * 0.6))
                        .top(height / 2.0 + px(AVATAR / 2.0 - CO_AUTHORS * 0.7))
                        .size(px(CO_AUTHORS))
                        .rounded_full()
                        .bg(background)
                        .border_1()
                        .border_color(node_color)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(7.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .debug_selector(move || format!("graph-co-authors-{ix}"))
                        .child(if who.others > 9 {
                            "+".to_owned()
                        } else {
                            format!("+{}", who.others)
                        }),
                )
            })
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeKind {
    Commit,
    Merge,
    Wip,
    /// El WIP con archivos en conflicto.
    Conflict,
    Stash,
}

fn paint_edges(bounds: Bounds<Pixels>, row: &Row, dark: bool, kind: NodeKind, window: &mut Window) {
    let top = bounds.origin.y;
    let bottom = bounds.origin.y + bounds.size.height;
    let mid = top + bounds.size.height / 2.0;
    let x = |lane: u16| lane_x(bounds.origin.x, lane);
    let node = point(x(row.lane), mid);

    for edge in &row.edges {
        let color = lane_color(edge.color as usize, dark);
        let mut path = PathBuilder::stroke(px(2.));
        // La línea que sale del WIP hacia HEAD va punteada.
        if matches!(kind, NodeKind::Wip | NodeKind::Conflict) && edge.top.is_none() {
            path = path.dash_array(&[px(3.), px(3.)]);
        }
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
            window.paint_path(path, color);
        }
    }
}

fn paint_node(
    bounds: Bounds<Pixels>,
    row: &Row,
    kind: NodeKind,
    color: Hsla,
    background: Hsla,
    danger: Hsla,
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
    match kind {
        // El avatar con iniciales se pinta encima como elemento.
        NodeKind::Commit => {}
        NodeKind::Merge => {
            window.paint_quad(fill(square(MERGE_DOT), color).corner_radii(px(MERGE_DOT / 2.0)));
        }
        NodeKind::Wip => {
            let b = square(AVATAR - 4.0);
            window.paint_quad(fill(b, background).corner_radii(px(AVATAR / 2.0)));
            window.paint_quad(
                outline(b, color, BorderStyle::Dashed)
                    .corner_radii(px(AVATAR / 2.0))
                    .border_widths(px(2.)),
            );
        }
        NodeKind::Conflict => {
            let b = square(AVATAR - 4.0);
            window.paint_quad(fill(b, danger.opacity(0.25)).corner_radii(px(AVATAR / 2.0)));
            window.paint_quad(
                outline(b, danger, BorderStyle::Solid)
                    .corner_radii(px(AVATAR / 2.0))
                    .border_widths(px(2.)),
            );
        }
        NodeKind::Stash => {
            let b = square(AVATAR - 6.0);
            window.paint_quad(fill(b, background).corner_radii(px(3.)));
            window.paint_quad(
                outline(b, color, BorderStyle::Solid)
                    .corner_radii(px(3.))
                    .border_widths(px(2.)),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freekraken_git::{CommitInfo, Oid, Signature};

    fn commit(oid: Oid) -> GraphItem {
        let who = Signature {
            name: "Ana".into(),
            email: "ana@example.com".into(),
            time: 0,
            offset: 0,
        };
        GraphItem::Commit(CommitInfo {
            oid,
            parents: Vec::new(),
            author: who.clone(),
            committer: who,
            summary: "x".into(),
            co_authors: Vec::new(),
        })
    }

    fn label(kind: RefKind, name: &str, is_head: bool) -> RefLabel {
        RefLabel {
            kind,
            name: name.into(),
            merged_remote: None,
            is_head,
        }
    }

    #[test]
    fn drops_land_on_the_local_branch_of_the_row_or_its_commit() {
        let oid: Oid = "1111111111111111111111111111111111111111".parse().unwrap();
        let item = commit(oid);
        assert_eq!(drop_target(&item, &[]), Some(DropTarget::Commit(oid)));
        // Los tags no son destino: queda el commit.
        let tag = [label(RefKind::Tag, "v1", false)];
        assert_eq!(drop_target(&item, &tag), Some(DropTarget::Commit(oid)));
        // Sin rama local, la remota.
        let remote = [
            label(RefKind::Tag, "v1", false),
            label(RefKind::RemoteBranch, "origin/main", false),
        ];
        assert_eq!(
            drop_target(&item, &remote),
            Some(DropTarget::RemoteBranch {
                name: "origin/main".into(),
                oid
            })
        );
        let labels = [
            label(RefKind::RemoteBranch, "origin/main", false),
            label(RefKind::LocalBranch, "main", true),
        ];
        assert_eq!(
            drop_target(&item, &labels),
            Some(DropTarget::Branch {
                name: "main".into(),
                current: true
            })
        );
        // Sobre la fila del WIP no se suelta nada.
        let wip = GraphItem::Wip(freekraken_git::StatusSummary::default());
        assert_eq!(drop_target(&wip, &labels), None);
    }
}

//! Vista de diff de un archivo de un commit (DIFF-02, DIFF-03, DIFF-05, parte
//! de DIFF-06 y la comparación lado a lado de DIFF-08).
//!
//! El diff se calcula con gitoxide e imara-diff sobre el archivo completo y se
//! pinta con el componente de diff de gpui-kit, que aporta la lista
//! virtualizada, las vistas unificada y dividida, los cambios dentro de la
//! línea, el resaltado de sintaxis (syntect) y el plegado del contexto.

extern crate gpui_kit as gpui;

mod conflict;
mod preview;

pub use conflict::{ConflictChoice, ConflictEvent, ConflictView};

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use freekraken_git::{
    DiffLineKind, FULL_CONTEXT, FileDiff, FileStatus, GitError, LineSide, Oid, RepoReader, WipSide,
    change_blocks, changes_between, partial_patch_picks,
};
use freekraken_i18n::{t, t_with};
use freekraken_settings::{DiffLayout, DiffSettings};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui::component::diff::{
    Diff, DiffFile, DiffGutterMarker, DiffHoverHighlight, DiffLinePosition, DiffMode, DiffSide,
    DiffState,
};
use gpui::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui::component::{ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _};
use gpui::component::{h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    Image, InteractiveElement as _, IntoElement, KeyBinding, ObjectFit, ParentElement as _, Render,
    SharedString, Styled as _, StyledImage as _, Task, Window, actions, div, img, px,
};

use preview::format_size;

/// Contexto de teclado de la vista.
pub const CONTEXT: &str = "DiffView";

actions!(diff_view, [CloseDiff, PreviousFile, NextFile]);

/// Registra los atajos de la vista.
pub fn init(cx: &mut App) {
    let ctx = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("escape", CloseDiff, ctx),
        KeyBinding::new("alt-up", PreviousFile, ctx),
        KeyBinding::new("alt-down", NextFile, ctx),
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
    ApplyPatch {
        patch: String,
        cached: bool,
        reverse: bool,
    },
}

enum Content {
    Loading,
    Text(Arc<FileDiff>),
    Binary {
        diff: Arc<FileDiff>,
        old: Option<Arc<Image>>,
        new: Option<Arc<Image>>,
    },
    Failed(SharedString),
}

/// Resultado de la carga en segundo plano.
struct Loaded {
    diff: FileDiff,
    files: Vec<DiffFile>,
    old_image: Option<Arc<Image>>,
    new_image: Option<Arc<Image>>,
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
    /// El diff se vuelve a medir tras pintarse (el ancho de las columnas en
    /// «Dividido»); hay que redibujar cuando lo pide.
    _state_changed: gpui::Subscription,
}

impl EventEmitter<DiffViewEvent> for DiffView {}

impl Focusable for DiffView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn mode(layout: DiffLayout) -> DiffMode {
    match layout {
        DiffLayout::Unified => DiffMode::Unified,
        DiffLayout::Split => DiffMode::Split,
    }
}

/// Contexto visible: todo el archivo o las líneas configuradas.
fn context_lines(settings: &DiffSettings) -> Option<usize> {
    (!settings.full_file).then(|| settings.clamped_context() as usize)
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
            _state_changed: state_changed,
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

    /// Diff cargado, si es de texto o binario.
    pub fn file_diff(&self) -> Option<&FileDiff> {
        match &self.content {
            Content::Text(diff) | Content::Binary { diff, .. } => Some(diff),
            Content::Loading | Content::Failed(_) => None,
        }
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
        let task = cx.background_spawn(async move { load(reader.as_ref(), &target) });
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
        self.content = match result {
            Ok(loaded) if loaded.diff.binary || loaded.diff.too_large => Content::Binary {
                diff: Arc::new(loaded.diff),
                old: loaded.old_image,
                new: loaded.new_image,
            },
            Ok(loaded) => {
                let same = matches!(&self.content, Content::Text(old) if **old == loaded.diff);
                if same {
                    return;
                }
                let reloading = matches!(self.content, Content::Text(_));
                self.state
                    .update(cx, |state, cx| state.set_files(loaded.files, cx));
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
        cx.notify();
    }

    /// Cierra la vista y avisa al workspace.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.target.take().is_some() {
            self.load_task = None;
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

    /// Aplica a las líneas seleccionadas la acción del lado del WIP.
    pub fn apply_selection(&mut self, discard: bool, cx: &mut Context<Self>) {
        let picks = self.selection_picks(cx);
        self.apply_picks(&picks, discard, cx);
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
        let Some(diff) = self.file_diff() else {
            return Vec::new();
        };
        if diff.status != FileStatus::Modified {
            return Vec::new();
        }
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

    fn render_wip_actions(&self, side: WipSide, cx: &mut Context<Self>) -> impl IntoElement {
        let has_selection = !self.selection_picks(cx).is_empty();
        let partial = self
            .file_diff()
            .is_some_and(|d| d.status == FileStatus::Modified && !d.binary && !d.too_large);
        h_flex()
            .gap_1()
            .min_w_0()
            .when(partial && !has_selection, |this| {
                this.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t("diff.lines_hint")),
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
            .when_some(diff.filter(|d| !d.binary && !d.too_large), |this, diff| {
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
            .when(self.history_button && self.commit_side(), |this| {
                this.child(
                    Button::new("diff-history")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::FileClock))
                        .hint(t("diff.history"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(target) = &this.target {
                                cx.emit(DiffViewEvent::ShowHistory {
                                    commit: target.commit,
                                    path: target.path.clone(),
                                });
                            }
                        })),
                )
            })
            .when(self.commit_side(), |this| {
                this.child(
                    Button::new("diff-blame")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::ScanText))
                        .hint(t("diff.blame"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let Some(target) = &this.target else { return };
                            let deleted = this
                                .file_diff()
                                .is_some_and(|d| d.status == FileStatus::Deleted);
                            if !deleted {
                                cx.emit(DiffViewEvent::ShowBlame {
                                    commit: target.commit,
                                    path: target.path.clone(),
                                });
                            }
                        })),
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
                            .selected(layout == DiffLayout::Unified),
                    )
                    .child(
                        Button::new("diff-split")
                            .icon(Icon::new(IconName::Columns2))
                            .label(t("diff.split"))
                            .selected(layout == DiffLayout::Split),
                    )
                    .on_click(cx.listener(|this, clicked: &Vec<usize>, _, cx| {
                        let layout = if clicked.contains(&1) {
                            DiffLayout::Split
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
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.content {
            Content::Loading => message(t("diff.loading"), cx),
            Content::Failed(err) => message(err.clone(), cx),
            Content::Text(_) => {
                let diff = Diff::new(&self.state)
                    .header_visible(false)
                    .soft_wrap(self.settings.wrap)
                    .hover_highlight(DiffHoverHighlight::Line)
                    .size_full();
                match self.wip_side() {
                    Some(side) => {
                        let view = cx.entity().downgrade();
                        div()
                            .id("wip-diff-body")
                            .size_full()
                            .child(self.with_block_markers(diff, side, cx))
                            .context_menu(move |popup, _, cx| match view.upgrade() {
                                Some(view) => wip_menu(&view, side, popup, cx),
                                None => popup,
                            })
                            .into_any_element()
                    }
                    None => diff.into_any_element(),
                }
            }
            Content::Binary { diff, old, new } => {
                render_binary(diff, old.as_ref(), new.as_ref(), cx)
            }
        }
    }
}

impl DiffView {
    /// Botón en el gutter al inicio de cada bloque para stagearlo o quitarlo.
    fn with_block_markers(&self, diff: Diff, side: WipSide, cx: &mut Context<Self>) -> Diff {
        let positions = Rc::new(self.block_positions(cx));
        if positions.is_empty() {
            return diff;
        }
        let (icon, tooltip) = match side {
            WipSide::Unstaged => (IconName::Plus, t("diff.stage_block")),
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
        diff.gutter_markers(markers)
            .render_gutter_marker(move |marker, _, _| {
                let block = positions.iter().position(|p| p == marker.position());
                let this = this.clone();
                Button::new(marker.id().clone())
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(icon))
                    .tooltip(marker.label().clone())
                    .on_click(move |_, _, cx| {
                        if let Some(block) = block {
                            let _ = this.update(cx, |this, cx| this.apply_block(block, cx));
                        }
                    })
            })
    }
}

/// Menú contextual del diff del WIP: las mismas acciones que la barra, sobre
/// las líneas seleccionadas en el margen o el archivo entero.
fn wip_menu(view: &Entity<DiffView>, side: WipSide, popup: PopupMenu, cx: &App) -> PopupMenu {
    let this = view.read(cx);
    let partial = this
        .file_diff()
        .is_some_and(|d| d.status == FileStatus::Modified && !d.binary && !d.too_large);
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
    let file = |label: String, action: WipAction| {
        let view = view.clone();
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            view.update(cx, |this, cx| this.file_action(action, cx));
        })
    };
    match side {
        WipSide::Unstaged => popup
            .item(lines(t("diff.stage_lines"), false))
            .item(lines(t("diff.discard_lines"), true))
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("diff-view")
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().background)
            .on_action(cx.listener(|this, _: &CloseDiff, _, cx| this.close(cx)))
            .on_action(cx.listener(|this, _: &PreviousFile, window, cx| {
                this.step_file(-1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextFile, window, cx| this.step_file(1, window, cx)))
            .child(self.render_toolbar(cx))
            .child(div().flex_1().min_h_0().child(self.render_body(cx)))
    }
}

/// Archivo vecino en la lista del commit.
fn neighbor<'a>(files: &'a [PathBuf], current: &PathBuf, delta: isize) -> Option<&'a PathBuf> {
    let ix = files.iter().position(|p| p == current)?;
    files.get(ix.checked_add_signed(delta)?)
}

/// Calcula el diff y prepara lo que la vista necesita, fuera del hilo de la UI.
fn load(reader: &dyn RepoReader, target: &DiffTarget) -> Result<Loaded, GitError> {
    let diff = match (target.wip, target.base) {
        (Some(side), _) => reader.wip_file_diff(&target.path, side, FULL_CONTEXT)?,
        (None, Some(base)) => {
            reader.compare_file_diff(base, target.commit, &target.path, FULL_CONTEXT)?
        }
        (None, None) => reader.commit_file_diff(target.commit, &target.path, FULL_CONTEXT)?,
    };
    if diff.binary || diff.too_large {
        let image = |path: &std::path::Path, blob: Option<Oid>| -> Option<Arc<Image>> {
            let format = preview::image_format(path)?;
            let bytes = reader.blob(blob?, preview::MAX_IMAGE_BYTES).ok()??;
            Some(Arc::new(Image::from_bytes(format, bytes)))
        };
        let old_path = diff.old_path.as_deref().unwrap_or(&diff.path);
        let old_image = image(old_path, diff.old_blob);
        let new_image = image(&diff.path, diff.new_blob);
        return Ok(Loaded {
            diff,
            files: Vec::new(),
            old_image,
            new_image,
        });
    }
    let files = DiffFile::parse(&diff.to_patch())
        .map_err(|err| GitError::Backend(err.message().to_string()))?;
    Ok(Loaded {
        diff,
        files,
        old_image: None,
        new_image: None,
    })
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

fn render_binary(
    diff: &FileDiff,
    old: Option<&Arc<Image>>,
    new: Option<&Arc<Image>>,
    cx: &App,
) -> AnyElement {
    if diff.too_large {
        let size = format_size(diff.old_size.max(diff.new_size));
        return message(t_with("diff.too_large", &[("size", &size)]), cx);
    }
    if old.is_none() && new.is_none() {
        let sizes = t_with(
            "diff.binary_sizes",
            &[
                ("before", &format_size(diff.old_size)),
                ("after", &format_size(diff.new_size)),
            ],
        );
        return message(format!("{} · {sizes}", t("diff.binary")), cx);
    }
    let theme = cx.theme();
    let side = |title: String, image: Option<&Arc<Image>>, exists: bool, size: u64| {
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .gap_2()
            .p_3()
            .child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(title.to_uppercase())
                    .when(exists, |this| this.child(format_size(size))),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius)
                    .map(|this| match image {
                        Some(image) => this.child(
                            img(image.clone())
                                .max_w_full()
                                .max_h_full()
                                .object_fit(ObjectFit::ScaleDown),
                        ),
                        None => {
                            this.text_sm()
                                .text_color(theme.muted_foreground)
                                .child(if exists {
                                    t("diff.binary")
                                } else {
                                    t("diff.missing")
                                })
                        }
                    }),
            )
    };
    h_flex()
        .size_full()
        .child(side(
            t("diff.before"),
            old,
            diff.status != FileStatus::Added,
            diff.old_size,
        ))
        .child(side(
            t("diff.after"),
            new,
            diff.status != FileStatus::Deleted,
            diff.new_size,
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests;

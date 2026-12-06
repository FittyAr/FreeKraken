//! Herramienta de conflictos: muestra el archivo con las partes «nuestra»,
//! «base» y «suya» de cada conflicto y deja elegir una resolución por
//! bloque, o tomar un lado entero, antes de guardar y marcarlo resuelto.

use std::path::PathBuf;
use std::sync::Arc;

use freekraken_i18n::{t, t_with};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::diff::{Diff, DiffConflictResolution, DiffEvent, DiffFile, DiffState};
use gpui::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, Window, div, px,
};

use crate::{CloseDiff, NextFile, PreviousFile, message, neighbor};

/// Lado que se toma entero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictChoice {
    Ours,
    Theirs,
}

/// Eventos para el workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictEvent {
    Closed,
    /// Abrir otro archivo en conflicto.
    Open(PathBuf),
    /// Resolver tomando un lado entero.
    TakeSide {
        path: PathBuf,
        side: ConflictChoice,
    },
    /// Guardar el resultado elegido bloque a bloque.
    Save {
        path: PathBuf,
        content: String,
    },
    /// Marcar resuelto con el contenido actual del archivo.
    MarkResolved(PathBuf),
    /// Abrir la herramienta de merge externa.
    External(PathBuf),
}

/// Herramienta de resolución de conflictos de un archivo.
pub struct ConflictView {
    path: Option<PathBuf>,
    files: Arc<[PathBuf]>,
    state: Entity<DiffState>,
    error: Option<SharedString>,
    focus_handle: FocusHandle,
    _subscription: Subscription,
}

impl EventEmitter<ConflictEvent> for ConflictView {}

impl Focusable for ConflictView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ConflictView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| DiffState::new(Vec::new(), cx));
        let subscription = cx.subscribe(&state, |_, _, event: &DiffEvent, cx| {
            if matches!(event, DiffEvent::ConflictResolved(..)) {
                cx.notify();
            }
        });
        Self {
            path: None,
            files: Arc::from([]),
            state,
            error: None,
            focus_handle: cx.focus_handle(),
            _subscription: subscription,
        }
    }

    pub fn is_open(&self) -> bool {
        self.path.is_some()
    }

    pub fn path(&self) -> Option<&PathBuf> {
        self.path.as_ref()
    }

    /// Muestra `text` (el archivo con marcas de conflicto) de `path`.
    /// `files` son todos los archivos en conflicto, para navegar.
    pub fn open(
        &mut self,
        path: PathBuf,
        text: &str,
        files: Arc<[PathBuf]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = path.display().to_string();
        let parsed = DiffFile::parse_conflicts(name.clone(), text)
            .or_else(|_| Ok::<_, ()>(DiffFile::unchanged(name, text)));
        self.error = None;
        if let Ok(file) = parsed {
            self.state
                .update(cx, |state, cx| state.set_files([file], cx));
        }
        self.path = Some(path);
        self.files = files;
        window.focus(&self.state.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    /// Muestra un error en lugar del archivo.
    pub fn fail(&mut self, path: PathBuf, error: String, cx: &mut Context<Self>) {
        self.path = Some(path);
        self.error = Some(error.into());
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.path.take().is_some() {
            self.state
                .update(cx, |state, cx| state.set_files(Vec::new(), cx));
            cx.emit(ConflictEvent::Closed);
            cx.notify();
        }
    }

    /// Conflictos del archivo y cuántos tienen ya resolución.
    pub fn counts(&self, cx: &gpui::App) -> (usize, usize) {
        let Some(path) = &self.path else {
            return (0, 0);
        };
        let key = path.display().to_string();
        let state = self.state.read(cx);
        let total = state
            .files()
            .first()
            .map_or(0, |file| file.conflicts().len());
        let resolved = (0..total)
            .filter(|ix| state.conflict_resolution(&key, *ix).is_some())
            .count();
        (resolved, total)
    }

    /// Resuelve todos los bloques del mismo modo (sin guardar).
    pub fn resolve_all(&mut self, resolution: DiffConflictResolution, cx: &mut Context<Self>) {
        let Some(path) = &self.path else { return };
        let key = path.display().to_string();
        let (_, total) = self.counts(cx);
        self.state.update(cx, |state, cx| {
            for ix in 0..total {
                state.resolve_conflict(&key, ix, Some(resolution), cx);
            }
        });
        cx.notify();
    }

    /// El archivo con las resoluciones elegidas, si están todas.
    pub fn resolved_text(&self, cx: &gpui::App) -> Option<String> {
        let path = self.path.as_ref()?;
        self.state
            .read(cx)
            .resolved_text(&path.display().to_string())
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(path) = &self.path else { return };
        if let Some(next) = neighbor(&self.files, path, delta) {
            cx.emit(ConflictEvent::Open(next.clone()));
        }
    }

    fn emit_with_path(&self, cx: &mut Context<Self>, make: impl FnOnce(PathBuf) -> ConflictEvent) {
        if let Some(path) = self.path.clone() {
            cx.emit(make(path));
        }
    }

    #[allow(clippy::too_many_lines, reason = "render declarativo de la barra")]
    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (resolved, total) = self.counts(cx);
        let ready = self.resolved_text(cx).is_some() && total > 0;
        let position = self
            .path
            .as_ref()
            .and_then(|p| self.files.iter().position(|f| f == p));
        let at_first = position.is_none_or(|ix| ix == 0);
        let at_last = position.is_none_or(|ix| ix + 1 >= self.files.len());
        h_flex()
            .h(px(36.))
            .px_2()
            .gap_2()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .text_sm()
            .child(
                Button::new("conflict-back")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ArrowLeft))
                    .hint(t("diff.back"))
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .child(
                div()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.danger)
                    .child("C"),
            )
            .child(
                div().min_w_0().truncate().child(
                    self.path
                        .as_ref()
                        .map_or_default(|p| p.display().to_string()),
                ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .px_1()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .text_xs()
                    .child(if total == 0 {
                        t("conflict.none_left")
                    } else {
                        t_with(
                            "conflict.progress",
                            &[
                                ("resolved", &resolved.to_string()),
                                ("total", &total.to_string()),
                            ],
                        )
                    }),
            )
            .child(div().flex_1())
            .child(
                Button::new("conflict-ours")
                    .small()
                    .ghost()
                    .label(t("conflict.take_ours"))
                    .tooltip(t("conflict.take_ours_tip"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.emit_with_path(cx, |path| ConflictEvent::TakeSide {
                            path,
                            side: ConflictChoice::Ours,
                        });
                    })),
            )
            .child(
                Button::new("conflict-theirs")
                    .small()
                    .ghost()
                    .label(t("conflict.take_theirs"))
                    .tooltip(t("conflict.take_theirs_tip"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.emit_with_path(cx, |path| ConflictEvent::TakeSide {
                            path,
                            side: ConflictChoice::Theirs,
                        });
                    })),
            )
            .child(
                Button::new("conflict-external")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::ExternalLink))
                    .hint(t("conflict.external"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.emit_with_path(cx, ConflictEvent::External);
                    })),
            )
            .child(
                Button::new("conflict-mark")
                    .small()
                    .ghost()
                    .label(t("conflict.mark_resolved"))
                    .tooltip(t("conflict.mark_resolved_tip"))
                    .disabled(total > 0)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.emit_with_path(cx, ConflictEvent::MarkResolved);
                    })),
            )
            .child(
                Button::new("conflict-save")
                    .small()
                    .primary()
                    .flex_shrink_0()
                    .label(t("conflict.save"))
                    .disabled(!ready)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(content) = this.resolved_text(cx) {
                            this.emit_with_path(cx, |path| ConflictEvent::Save { path, content });
                        }
                    })),
            )
            .child(
                Button::new("conflict-prev")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ChevronUp))
                    .hint(t("diff.previous_file"))
                    .disabled(at_first)
                    .on_click(cx.listener(|this, _, _, cx| this.step(-1, cx))),
            )
            .child(
                Button::new("conflict-next")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ChevronDown))
                    .hint(t("diff.next_file"))
                    .disabled(at_last)
                    .on_click(cx.listener(|this, _, _, cx| this.step(1, cx))),
            )
    }
}

impl Render for ConflictView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.error {
            Some(err) => message(err.clone(), cx),
            None => Diff::new(&self.state)
                .header_visible(false)
                .size_full()
                .into_any_element(),
        };
        v_flex()
            .id("conflict-view")
            .key_context(crate::CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().background)
            .on_action(cx.listener(|this, _: &CloseDiff, _, cx| this.close(cx)))
            .on_action(cx.listener(|this, _: &PreviousFile, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &NextFile, _, cx| this.step(1, cx)))
            .child(self.render_toolbar(cx))
            .child(
                div()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(t("conflict.hint")),
            )
            .child(div().flex_1().min_h_0().child(body))
    }
}

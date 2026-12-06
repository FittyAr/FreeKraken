//! Lista de commits que cambiaron un archivo, con el diff del seleccionado.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use freekraken_diff_view::{DiffTarget, DiffView, DiffViewEvent, status_color};
use freekraken_git::{FileRevision, Oid, RepoReader};
use freekraken_graph_view::format::relative_time;
use freekraken_i18n::{t, t_with};
use freekraken_settings::DiffSettings;
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, UniformListScrollHandle,
    Window, div, px, uniform_list,
};

use crate::{Close, HISTORY_CONTEXT, HistoryEvent, SelectNext, SelectPrevious};

const LIST_WIDTH: f32 = 340.0;
const ROW_HEIGHT: f32 = 44.0;

enum State {
    Loading,
    Ready(Arc<Vec<FileRevision>>),
    Failed(SharedString),
}

/// Historial de un archivo.
pub struct FileHistoryView {
    reader: Arc<dyn RepoReader>,
    path: Option<PathBuf>,
    state: State,
    selected: usize,
    diff: Entity<DiffView>,
    scroll: UniformListScrollHandle,
    focus_handle: FocusHandle,
    cancel: Arc<AtomicBool>,
    load_task: Option<Task<()>>,
    _subscription: Subscription,
}

impl EventEmitter<HistoryEvent> for FileHistoryView {}

impl Focusable for FileHistoryView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl FileHistoryView {
    pub fn new(
        reader: Arc<dyn RepoReader>,
        settings: DiffSettings,
        cx: &mut Context<Self>,
    ) -> Self {
        let diff = cx.new(|cx| {
            DiffView::new(reader.clone(), settings, cx)
                .without_history_button()
                .without_autofocus()
        });
        let subscription = cx.subscribe(&diff, |this, _, event: &DiffViewEvent, cx| {
            if *event == DiffViewEvent::Closed {
                // El botón de volver del diff cierra todo el historial.
                if this.path.is_some() {
                    this.close(cx);
                }
            } else {
                cx.emit(HistoryEvent::Diff(event.clone()));
            }
        });
        Self {
            reader,
            path: None,
            state: State::Loading,
            selected: 0,
            diff,
            scroll: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            cancel: Arc::new(AtomicBool::new(false)),
            load_task: None,
            _subscription: subscription,
        }
    }

    pub fn is_open(&self) -> bool {
        self.path.is_some()
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn revisions(&self) -> Option<&[FileRevision]> {
        match &self.state {
            State::Ready(revisions) => Some(revisions),
            _ => None,
        }
    }

    pub fn selected(&self) -> Option<&FileRevision> {
        self.revisions()?.get(self.selected)
    }

    pub fn diff(&self) -> &Entity<DiffView> {
        &self.diff
    }

    /// Carga el historial de `path` desde `start` y selecciona su primer commit.
    pub fn open(&mut self, start: Oid, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.path = Some(path.clone());
        self.state = State::Loading;
        self.selected = 0;
        let reader = self.reader.clone();
        let task = cx.background_spawn(async move { reader.file_history(start, &path, &cancel) });
        self.load_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.state = match result {
                    Ok(revisions) => State::Ready(Arc::new(revisions)),
                    Err(freekraken_git::GitError::Cancelled) => return,
                    Err(err) => State::Failed(err.to_string().into()),
                };
                this.select(0, window, cx);
            });
        }));
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.path.take().is_some() {
            self.cancel.store(true, Ordering::Relaxed);
            self.load_task = None;
            self.state = State::Loading;
            self.diff.update(cx, DiffView::close);
            cx.emit(HistoryEvent::Closed);
            cx.notify();
        }
    }

    pub fn set_settings(&mut self, settings: DiffSettings, cx: &mut Context<Self>) {
        self.diff
            .update(cx, |diff, cx| diff.set_settings(settings, cx));
    }

    /// Selecciona la revisión `ix` y muestra su diff.
    pub fn select(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(revision) = self.revisions().and_then(|r| r.get(ix)).cloned() else {
            cx.notify();
            return;
        };
        self.selected = ix;
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        let target = DiffTarget {
            commit: revision.commit.oid,
            base: None,
            files: Arc::from([revision.path.clone()]),
            path: revision.path,
            wip: None,
        };
        self.diff
            .update(cx, |diff, cx| diff.open(target, window, cx));
        // El foco vuelve a la lista para seguir navegando con las flechas.
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.revisions().map_or(0, <[FileRevision]>::len);
        if len == 0 {
            return;
        }
        let next = self.selected.saturating_add_signed(delta).min(len - 1);
        if next != self.selected {
            self.select(next, window, cx);
        }
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let path = self
            .path
            .as_ref()
            .map_or_default(|p| p.display().to_string());
        let count = self.revisions().map(<[FileRevision]>::len);
        let selected = self.selected().map(|r| r.commit.oid);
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
                Button::new("history-back")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ArrowLeft))
                    .hint(t("history.back"))
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .child(Icon::new(IconName::FileClock).text_color(theme.muted_foreground))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(t_with("history.title", &[("path", &path)])),
            )
            .when_some(count, |this, count| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(t_with("history.count", &[("count", &count.to_string())])),
                )
            })
            .child(div().flex_1())
            .when_some(selected, |this, oid| {
                this.child(
                    Button::new("history-show-commit")
                        .small()
                        .outline()
                        .icon(Icon::new(IconName::GitCommitHorizontal))
                        .label(t("history.show_commit"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.emit(HistoryEvent::ShowCommit(oid));
                            this.close(cx);
                        })),
                )
            })
    }

    fn render_list(
        &self,
        revisions: &Arc<Vec<FileRevision>>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let view = cx.entity();
        let revisions = revisions.clone();
        let selected = self.selected;
        let now = jiff::Timestamp::now().as_second();
        let mono = cx.theme().mono_font_family.clone();
        uniform_list("file-history", revisions.len(), move |range, _, cx| {
            range
                .map(|ix| {
                    let revision = &revisions[ix];
                    let theme = cx.theme();
                    let view = view.clone();
                    let renamed = revision.status == freekraken_git::FileStatus::Renamed;
                    v_flex()
                        .id(("revision", ix))
                        .h(gpui::rems(ROW_HEIGHT / 16.0))
                        .w_full()
                        .px_2()
                        .justify_center()
                        .gap_0p5()
                        .border_b_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .when(ix == selected, |this| this.bg(theme.list_active))
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |_, window, cx| {
                            view.update(cx, |this, cx| this.select(ix, window, cx));
                        })
                        .child(
                            h_flex()
                                .gap_2()
                                .text_sm()
                                .child(
                                    div()
                                        .w(px(10.))
                                        .flex_shrink_0()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(status_color(revision.status, cx))
                                        .child(revision.status.letter().to_string()),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .child(revision.commit.summary.clone()),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .pl(px(18.))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .child(revision.commit.author.name.clone()),
                                )
                                .child(relative_time(revision.commit.author.time, now))
                                .child(
                                    div()
                                        .font_family(mono.clone())
                                        .child(revision.commit.oid.short(7)),
                                )
                                .when(renamed, |this| {
                                    this.child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .child(revision.path.display().to_string()),
                                    )
                                }),
                        )
                })
                .collect()
        })
        .track_scroll(&self.scroll)
        .size_full()
    }
}

impl Render for FileHistoryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.state {
            State::Loading => placeholder(t("history.loading"), cx).into_any_element(),
            State::Failed(err) => placeholder(err.clone(), cx).into_any_element(),
            State::Ready(revisions) if revisions.is_empty() => {
                placeholder(t("history.empty"), cx).into_any_element()
            }
            State::Ready(revisions) => {
                let revisions = revisions.clone();
                h_flex()
                    .size_full()
                    .child(
                        div()
                            .w(px(LIST_WIDTH))
                            .h_full()
                            .flex_shrink_0()
                            .border_r_1()
                            .border_color(cx.theme().border)
                            .bg(cx.theme().sidebar)
                            .child(self.render_list(&revisions, cx)),
                    )
                    .child(div().flex_1().min_w_0().h_full().child(self.diff.clone()))
                    .into_any_element()
            }
        };
        v_flex()
            .id("file-history-view")
            .key_context(HISTORY_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().background)
            .on_action(cx.listener(|this, _: &Close, _, cx| this.close(cx)))
            .on_action(
                cx.listener(|this, _: &SelectPrevious, window, cx| this.step(-1, window, cx)),
            )
            .on_action(cx.listener(|this, _: &SelectNext, window, cx| this.step(1, window, cx)))
            .child(self.render_toolbar(cx))
            .child(div().flex_1().min_h_0().child(body))
    }
}

pub(crate) fn placeholder(text: impl Into<SharedString>, cx: &gpui::App) -> gpui::Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

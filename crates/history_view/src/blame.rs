//! Blame: cada línea del archivo con el commit que la introdujo.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use freekraken_git::{Blame, CommitInfo, Oid, RepoReader};
use freekraken_graph_view::format::relative_time;
use freekraken_i18n::{t, t_with};
use freekraken_settings::BlameSettings;
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, UniformListScrollHandle, Window, div, px,
    uniform_list,
};

use crate::history::placeholder;
use crate::{BLAME_CONTEXT, Close, HistoryEvent, SelectNext, SelectPrevious};

const GUTTER_WIDTH: f32 = 280.0;
const ROW_HEIGHT: f32 = 20.0;
const TAB: &str = "    ";

/// Fila del blame ya preparada para pintar.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BlameRow {
    /// Índice en `Blame::commits`.
    pub commit: usize,
    /// Primera línea de su tramo: ahí se escribe el commit.
    pub first: bool,
    /// Antigüedad de 0 (el commit más viejo) a 1 (el más nuevo).
    pub age: f32,
    /// Autor, numerado por orden de aparición (para su color).
    pub author: usize,
}

/// Blame con una fila por línea.
pub(crate) struct BlameModel {
    pub blame: Blame,
    pub rows: Vec<BlameRow>,
}

impl BlameModel {
    pub fn new(blame: Blame) -> Self {
        let index_of = |oid: Oid| blame.commits.iter().position(|c| c.oid == oid);
        let times = blame.commits.iter().map(|c| c.committer.time);
        let (oldest, newest) = (
            times.clone().min().unwrap_or_default(),
            times.max().unwrap_or_default(),
        );
        #[allow(clippy::cast_precision_loss, reason = "solo para un color")]
        let age = |commit: &CommitInfo| {
            if newest == oldest {
                1.0
            } else {
                (commit.committer.time - oldest) as f32 / (newest - oldest) as f32
            }
        };
        // Autores por correo (sin mayúsculas), en orden de aparición.
        let mut authors: Vec<String> = Vec::new();
        let author_of = |commit: &CommitInfo, authors: &mut Vec<String>| {
            let email = commit.author.email.to_lowercase();
            authors.iter().position(|a| *a == email).unwrap_or_else(|| {
                authors.push(email);
                authors.len() - 1
            })
        };
        let mut rows = vec![
            BlameRow {
                commit: 0,
                first: false,
                age: 0.0,
                author: 0,
            };
            blame.lines.len()
        ];
        for hunk in &blame.hunks {
            let Some(commit) = index_of(hunk.commit) else {
                continue;
            };
            let start = hunk.start as usize - 1;
            let author = author_of(&blame.commits[commit], &mut authors);
            for (offset, row) in rows
                .iter_mut()
                .skip(start)
                .take(hunk.len as usize)
                .enumerate()
            {
                *row = BlameRow {
                    commit,
                    first: offset == 0,
                    age: age(&blame.commits[commit]),
                    author,
                };
            }
        }
        Self { blame, rows }
    }
}

enum State {
    Loading,
    Ready(Arc<BlameModel>),
    Failed(SharedString),
}

/// Vista de blame de un archivo en un commit.
pub struct BlameView {
    reader: Arc<dyn RepoReader>,
    target: Option<(Oid, PathBuf)>,
    state: State,
    selected: usize,
    scroll: UniformListScrollHandle,
    focus_handle: FocusHandle,
    load_task: Option<Task<()>>,
    /// Color de la barra: por autor o por antigüedad (HIST-02).
    color_by_author: bool,
    /// Escribir el commit en cada línea, no solo en la primera de su tramo.
    every_line: bool,
}

impl EventEmitter<HistoryEvent> for BlameView {}

impl Focusable for BlameView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl BlameView {
    pub fn new(reader: Arc<dyn RepoReader>, cx: &mut Context<Self>) -> Self {
        Self {
            reader,
            target: None,
            state: State::Loading,
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            load_task: None,
            color_by_author: false,
            every_line: false,
        }
    }

    /// Colorea la barra de cada línea por autor (o por antigüedad).
    pub fn set_color_by_author(&mut self, by_author: bool, cx: &mut Context<Self>) {
        self.color_by_author = by_author;
        cx.notify();
    }

    /// Lo que se guarda entre sesiones (HIST-02).
    pub fn settings(&self) -> BlameSettings {
        BlameSettings {
            color_by_author: self.color_by_author,
            every_line: self.every_line,
        }
    }

    /// Aplica lo guardado sin avisar (al crear la vista o si otra pestaña
    /// lo cambió).
    pub fn set_settings(&mut self, settings: &BlameSettings, cx: &mut Context<Self>) {
        self.color_by_author = settings.color_by_author;
        self.every_line = settings.every_line;
        cx.notify();
    }

    /// El usuario elige el color por autor (o por antigüedad): se guarda.
    pub fn choose_color_by_author(&mut self, by_author: bool, cx: &mut Context<Self>) {
        self.change_settings(|this| this.color_by_author = by_author, cx);
    }

    /// El usuario elige anotar cada línea (o solo cada tramo): se guarda.
    pub fn choose_every_line(&mut self, every_line: bool, cx: &mut Context<Self>) {
        self.change_settings(|this| this.every_line = every_line, cx);
    }

    /// El usuario cambió una opción: se aplica y se avisa para guardarla.
    fn change_settings(&mut self, change: impl FnOnce(&mut Self), cx: &mut Context<Self>) {
        change(self);
        cx.emit(HistoryEvent::BlameSettingsChanged(self.settings()));
        cx.notify();
    }

    pub fn color_by_author(&self) -> bool {
        self.color_by_author
    }

    /// Escribe el commit en cada línea (o solo al empezar cada tramo).
    pub fn set_every_line(&mut self, every_line: bool, cx: &mut Context<Self>) {
        self.every_line = every_line;
        cx.notify();
    }

    pub fn every_line(&self) -> bool {
        self.every_line
    }

    pub fn is_open(&self) -> bool {
        self.target.is_some()
    }

    pub fn path(&self) -> Option<&Path> {
        self.target.as_ref().map(|(_, path)| path.as_path())
    }

    pub fn blame(&self) -> Option<&Blame> {
        match &self.state {
            State::Ready(model) => Some(&model.blame),
            _ => None,
        }
    }

    /// Commit de la línea seleccionada.
    pub fn selected_commit(&self) -> Option<&CommitInfo> {
        let State::Ready(model) = &self.state else {
            return None;
        };
        let row = model.rows.get(self.selected)?;
        model.blame.commits.get(row.commit)
    }

    pub fn open(
        &mut self,
        commit: Oid,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.target = Some((commit, path.clone()));
        self.state = State::Loading;
        self.selected = 0;
        let reader = self.reader.clone();
        let task = cx.background_spawn(async move { reader.blame(commit, &path) });
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.state = match result {
                    Ok(blame) => State::Ready(Arc::new(BlameModel::new(blame))),
                    Err(err) => State::Failed(err.to_string().into()),
                };
                cx.notify();
            });
        }));
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.target.take().is_some() {
            self.load_task = None;
            self.state = State::Loading;
            cx.emit(HistoryEvent::Closed);
            cx.notify();
        }
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.selected = ix;
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let State::Ready(model) = &self.state else {
            return;
        };
        if model.rows.is_empty() {
            return;
        }
        let next = self
            .selected
            .saturating_add_signed(delta)
            .min(model.rows.len() - 1);
        self.select(next, cx);
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let path = self.path().map_or_default(|p| p.display().to_string());
        let selected = self.selected_commit().map(|c| c.oid);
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
                Button::new("blame-back")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ArrowLeft))
                    .hint(t("history.back"))
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .child(Icon::new(IconName::ScanText).text_color(theme.muted_foreground))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(t_with("blame.title", &[("path", &path)])),
            )
            .child(div().flex_1())
            .child(
                ButtonGroup::new("blame-color")
                    .small()
                    .outline()
                    .child(
                        Button::new("blame-by-age")
                            .icon(Icon::new(IconName::Clock))
                            .hint(t("blame.by_age"))
                            .selected(!self.color_by_author),
                    )
                    .child(
                        Button::new("blame-by-author")
                            .icon(Icon::new(IconName::Users))
                            .hint(t("blame.by_author"))
                            .selected(self.color_by_author),
                    )
                    .on_click(cx.listener(|this, clicked: &Vec<usize>, _, cx| {
                        this.choose_color_by_author(clicked.contains(&1), cx);
                    })),
            )
            .child(
                Button::new("blame-every-line")
                    .small()
                    .outline()
                    .icon(Icon::new(IconName::ListOrdered))
                    .hint(t("blame.every_line"))
                    .selected(self.every_line)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let every = !this.every_line;
                        this.choose_every_line(every, cx);
                    })),
            )
            .when_some(selected, |this, oid| {
                this.child(
                    Button::new("blame-show-commit")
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

    #[allow(clippy::too_many_lines, reason = "render declarativo de una fila")]
    fn render_lines(&self, model: &Arc<BlameModel>, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let model = model.clone();
        let selected = self.selected;
        let by_author = self.color_by_author;
        let every_line = self.every_line;
        let now = jiff::Timestamp::now().as_second();
        let mono = cx.theme().mono_font_family.clone();
        let digits = u16::try_from(model.rows.len().to_string().len()).unwrap_or(8);
        uniform_list("blame-lines", model.rows.len(), move |range, _, cx| {
            let theme = cx.theme();
            let dark = theme.is_dark();
            range
                .map(|ix| {
                    let row = &model.rows[ix];
                    let commit = &model.blame.commits[row.commit];
                    let view = view.clone();
                    let text = model.blame.lines[ix].replace('\t', TAB);
                    let tooltip: SharedString =
                        format!("{} · {}", commit.oid.short(10), commit.summary).into();
                    h_flex()
                        .id(("blame-line", ix))
                        .h(gpui::rems(ROW_HEIGHT / 16.0))
                        .text_xs()
                        .when(row.first && ix > 0, |this| {
                            this.border_t_1().border_color(theme.border)
                        })
                        .when(ix == selected, |this| this.bg(theme.list_active))
                        .on_click({
                            let oid = commit.oid;
                            move |event: &gpui::ClickEvent, _, cx| {
                                view.update(cx, |this, cx| {
                                    this.select(ix, cx);
                                    // Doble clic: ir al commit de la línea.
                                    if event.click_count() >= 2 {
                                        cx.emit(HistoryEvent::ShowCommit(oid));
                                        this.close(cx);
                                    }
                                });
                            }
                        })
                        .child(
                            div()
                                .w(px(if by_author { 4. } else { 3. }))
                                .h_full()
                                .flex_shrink_0()
                                .bg(if by_author {
                                    freekraken_ui::lane_color(row.author, dark)
                                } else {
                                    theme.primary.opacity(0.15 + 0.85 * row.age)
                                }),
                        )
                        .child(
                            h_flex()
                                .id(("blame-gutter", ix))
                                .w(px(GUTTER_WIDTH))
                                .h_full()
                                .px_2()
                                .gap_2()
                                .flex_shrink_0()
                                .border_r_1()
                                .border_color(theme.border)
                                .text_color(theme.muted_foreground)
                                .tooltip(move |window, cx| {
                                    gpui::component::tooltip::Tooltip::new(tooltip.clone())
                                        .build(window, cx)
                                })
                                .when(row.first || every_line, |this| {
                                    this.child(
                                        div().font_family(mono.clone()).child(commit.oid.short(7)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .child(commit.author.name.clone()),
                                    )
                                    .child(relative_time(commit.author.time, now))
                                }),
                        )
                        .child(
                            div()
                                .w(px(8.0 * f32::from(digits) + 16.0))
                                .flex_shrink_0()
                                .px_2()
                                .text_right()
                                .font_family(mono.clone())
                                .text_color(theme.muted_foreground)
                                .child((ix + 1).to_string()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .font_family(mono.clone())
                                .child(text),
                        )
                })
                .collect()
        })
        .track_scroll(&self.scroll)
        .size_full()
    }
}

impl Render for BlameView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.state {
            State::Loading => placeholder(t("blame.loading"), cx).into_any_element(),
            State::Failed(err) => placeholder(err.clone(), cx).into_any_element(),
            State::Ready(model) => {
                let model = model.clone();
                self.render_lines(&model, cx).into_any_element()
            }
        };
        v_flex()
            .id("blame-view")
            .key_context(BLAME_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().background)
            .on_action(cx.listener(|this, _: &Close, _, cx| this.close(cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, cx)))
            .child(self.render_toolbar(cx))
            .child(div().flex_1().min_h_0().child(body))
    }
}

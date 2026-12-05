//! Vista del grafo de commits (docs/UI.md §5).
//!
//! Una fila por commit en una lista virtualizada. Cada fila pinta sus
//! segmentos de carril desde el layout precalculado en `repo_state`, así que
//! el coste de pintar no depende del tamaño del historial.

extern crate gpui_kit as gpui;

pub mod format;

use std::sync::Arc;

use freekraken_git::{RefKind, RefLabel};
use freekraken_graph::Row;
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{GraphItem, LoadState, RepoEvent, RepoSnapshot, Repository};
use freekraken_ui::{IconName, lane_color};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, BorderStyle, Bounds, Context, Entity, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, PathBuilder, Pixels,
    Render, ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, UniformListScrollHandle, Window, actions, canvas, div, fill, outline, point, px,
    size, uniform_list,
};

/// Contexto de teclado del grafo.
pub const CONTEXT: &str = "CommitGraph";

actions!(
    commit_graph,
    [SelectPrevious, SelectNext, SelectFirst, SelectLast, ShowAll]
);

/// Ancho de cada carril.
const LANE_WIDTH: f32 = 16.0;
/// Margen a cada lado de los carriles.
const GRAPH_PAD: f32 = 6.0;
/// Diámetro del nodo con iniciales.
const AVATAR: f32 = 18.0;
/// Diámetro del punto de merge.
const MERGE_DOT: f32 = 8.0;
const REFS_WIDTH: f32 = 180.0;
const AUTHOR_WIDTH: f32 = 140.0;
const DATE_WIDTH: f32 = 90.0;
const SHA_WIDTH: f32 = 72.0;

/// Registra los atajos del grafo.
pub fn init(cx: &mut App) {
    let ctx = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevious, ctx),
        KeyBinding::new("down", SelectNext, ctx),
        KeyBinding::new("k", SelectPrevious, ctx),
        KeyBinding::new("j", SelectNext, ctx),
        KeyBinding::new("home", SelectFirst, ctx),
        KeyBinding::new("end", SelectLast, ctx),
    ]);
}

/// Vista del grafo de un repo.
pub struct GraphView {
    repo: Entity<Repository>,
    scroll: UniformListScrollHandle,
    focus_handle: FocusHandle,
    row_height: Pixels,
    _subscription: Subscription,
}

impl GraphView {
    pub fn new(repo: Entity<Repository>, row_height: Pixels, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(&repo, |this, _, event, cx| match event {
            RepoEvent::SelectionChanged => {
                this.scroll_to_selection(cx);
                cx.notify();
            }
            RepoEvent::SnapshotChanged | RepoEvent::DetailChanged => cx.notify(),
        });
        Self {
            repo,
            scroll: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            row_height,
            _subscription: subscription,
        }
    }

    pub fn repo(&self) -> &Entity<Repository> {
        &self.repo
    }

    pub fn set_row_height(&mut self, height: Pixels, cx: &mut Context<Self>) {
        if self.row_height != height {
            self.row_height = height;
            cx.notify();
        }
    }

    fn scroll_to_selection(&self, cx: &App) {
        let repo = self.repo.read(cx);
        let (Some(snapshot), Some(selected)) = (repo.snapshot(), repo.selected()) else {
            return;
        };
        if let Some(ix) = snapshot.items.iter().position(|i| i.node_id() == selected) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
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

    fn on_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.repo
            .update(cx, |repo, cx| repo.select_relative(-1, cx));
    }

    fn on_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.repo.update(cx, |repo, cx| repo.select_relative(1, cx));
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

    fn on_show_all(&mut self, _: &ShowAll, _: &mut Window, cx: &mut Context<Self>) {
        self.repo.update(cx, Repository::load_all);
    }

    fn render_header(graph_width: Pixels, cx: &App) -> impl IntoElement {
        let cell = |w: Option<f32>, key: &str| {
            let d = div().px_2().truncate().child(t(key));
            match w {
                Some(w) => d.w(px(w)).flex_shrink_0(),
                None => d.flex_1().min_w_0(),
            }
        };
        h_flex()
            .h(px(24.))
            .flex_shrink_0()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .bg(cx.theme().table_head)
            .border_b_1()
            .border_color(cx.theme().border)
            .child(cell(Some(REFS_WIDTH), "graph.col.refs"))
            .child(
                div()
                    .w(graph_width)
                    .flex_shrink_0()
                    .px_2()
                    .truncate()
                    .child(t("graph.col.graph")),
            )
            .child(cell(None, "graph.col.message"))
            .child(cell(Some(AUTHOR_WIDTH), "graph.col.author"))
            .child(cell(Some(DATE_WIDTH), "graph.col.date"))
            .child(cell(Some(SHA_WIDTH), "graph.col.sha"))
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
                        .label(t_with(
                            "graph.show_all",
                            &[("count", &snapshot.items.len().to_string())],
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
struct RowData {
    ix: usize,
    item: GraphItem,
    row: Row,
    labels: Vec<RefLabel>,
    selected: bool,
}

impl Render for GraphView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let repo = self.repo.read(cx);
        let state = repo.state().clone();
        let snapshot = repo.snapshot().cloned();
        let selected = repo.selected();

        let base = v_flex()
            .id("commit-graph")
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_previous))
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_first))
            .on_action(cx.listener(Self::on_last))
            .on_action(cx.listener(Self::on_show_all))
            .size_full()
            .bg(cx.theme().background);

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
        let row_height = self.row_height;
        let dark = cx.theme().is_dark();
        let now = jiff::Timestamp::now().as_second();
        let list_snapshot: Arc<RepoSnapshot> = snapshot.clone();
        let view = cx.entity();

        let list = uniform_list(
            "commit-graph-rows",
            snapshot.items.len(),
            move |range, _window, cx| {
                range
                    .map(|ix| {
                        let item = list_snapshot.items[ix].clone();
                        let labels = item
                            .oid()
                            .and_then(|oid| list_snapshot.labels.get(&oid).cloned())
                            .unwrap_or_default();
                        let data = RowData {
                            selected: selected == Some(item.node_id()),
                            ix,
                            row: list_snapshot.rows[ix].clone(),
                            item,
                            labels,
                        };
                        render_row(&data, &view, graph_width, row_height, dark, now, cx)
                    })
                    .collect()
            },
        )
        .track_scroll(&self.scroll)
        .flex_1();

        base.child(Self::render_header(graph_width, cx))
            .child(list)
            .children(Self::render_footer(&snapshot, cx))
    }
}

fn render_row(
    data: &RowData,
    view: &Entity<GraphView>,
    graph_width: Pixels,
    row_height: Pixels,
    dark: bool,
    now: i64,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let node_color = lane_color(data.row.color as usize, dark);
    let (message, author, when, sha, muted) = match &data.item {
        GraphItem::Wip(status) => (
            t_with("graph.wip", &[("count", &status.total().to_string())]),
            String::new(),
            String::new(),
            String::new(),
            false,
        ),
        GraphItem::Commit(c) => (
            c.summary.clone(),
            c.author.name.clone(),
            format::relative_time(c.author.time, now),
            c.oid.short(7),
            false,
        ),
        GraphItem::Stash(s) => (
            s.message.clone(),
            String::new(),
            format::relative_time(s.time, now),
            s.oid.short(7),
            true,
        ),
    };
    let initials = match &data.item {
        GraphItem::Commit(c) if !c.is_merge() => Some(format::initials(&c.author.name)),
        _ => None,
    };
    let ix = data.ix;
    let view = view.clone();

    h_flex()
        .id(("graph-row", ix))
        .h(row_height)
        .w_full()
        .text_sm()
        .cursor_pointer()
        .when(data.selected, |this| this.bg(theme.list_active))
        .when(!data.selected, |this| {
            this.hover(|s| s.bg(theme.list_hover))
        })
        .on_click(move |_, window, cx| {
            view.update(cx, |this, cx| {
                window.focus(&this.focus_handle, cx);
                this.select_index(ix, cx);
            });
        })
        .child(render_labels(&data.labels, node_color, dark, cx))
        .child(render_graph_cell(
            &data.row,
            &data.item,
            initials,
            graph_width,
            row_height,
            dark,
            theme.background,
        ))
        .child(GraphView::render_message(&message, cx).when(muted, |this| {
            this.text_color(theme.muted_foreground).italic()
        }))
        .child(
            div()
                .w(px(AUTHOR_WIDTH))
                .flex_shrink_0()
                .px_2()
                .truncate()
                .text_color(theme.muted_foreground)
                .child(author),
        )
        .child(
            div()
                .w(px(DATE_WIDTH))
                .flex_shrink_0()
                .px_2()
                .truncate()
                .text_color(theme.muted_foreground)
                .child(when),
        )
        .child(
            div()
                .w(px(SHA_WIDTH))
                .flex_shrink_0()
                .px_2()
                .font_family(cx.theme().mono_font_family.clone())
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(sha),
        )
        .into_any_element()
}

fn label_icon(label: &RefLabel) -> IconName {
    match label.kind {
        RefKind::Head => IconName::GitCommitHorizontal,
        RefKind::LocalBranch => IconName::Laptop,
        RefKind::RemoteBranch => IconName::Cloud,
        RefKind::Tag => IconName::Tag,
    }
}

/// Etiqueta principal con el color del carril y «+N» si hay más.
fn render_labels(labels: &[RefLabel], color: Hsla, dark: bool, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let pill = labels.first().map(|label| {
        let bg = color.opacity(if dark { 0.22 } else { 0.16 });
        h_flex()
            .min_w_0()
            .gap_1()
            .px_1p5()
            .h(px(18.))
            .rounded(px(4.))
            .border_1()
            .border_color(color)
            .bg(bg)
            .text_xs()
            .child(Icon::new(label_icon(label)).xsmall().text_color(color))
            .when(label.merged_remote.is_some(), |this| {
                this.child(Icon::new(IconName::Cloud).xsmall().text_color(color))
            })
            .when(label.is_head, |this| {
                this.child(Icon::new(IconName::Check).xsmall().text_color(color))
            })
            .child(div().truncate().child(label.name.clone()))
    });
    let more = labels.len().saturating_sub(1);
    let tooltip: SharedString = labels
        .iter()
        .map(|l| l.name.as_str())
        .collect::<Vec<_>>()
        .join("\n")
        .into();
    h_flex()
        .w(px(REFS_WIDTH))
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
fn render_graph_cell(
    row: &Row,
    item: &GraphItem,
    initials: Option<String>,
    width: Pixels,
    height: Pixels,
    dark: bool,
    background: Hsla,
) -> impl IntoElement {
    let row = row.clone();
    let kind = match item {
        GraphItem::Wip(_) => NodeKind::Wip,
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
                    paint_node(bounds, &row, kind, node_color, background, window);
                },
            )
            .absolute()
            .size_full(),
        )
        .when_some(initials, |this, initials| {
            this.child(
                div()
                    .absolute()
                    .left(node_x - px(AVATAR / 2.0))
                    .top(height / 2.0 - px(AVATAR / 2.0))
                    .size(px(AVATAR))
                    .rounded_full()
                    .bg(node_color)
                    .border_2()
                    .border_color(node_color)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(8.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(gpui::black())
                    .child(initials),
            )
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeKind {
    Commit,
    Merge,
    Wip,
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
        if kind == NodeKind::Wip && edge.top.is_none() {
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

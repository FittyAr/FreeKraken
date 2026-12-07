//! Acciones de IA que cambian el repo: la propuesta se revisa (y se puede
//! editar) antes de aplicarla.
//!
//! - Componer commits: reparto de lo preparado en varios commits.
//! - Ayuda con conflictos: una propuesta por bloque, con explicación y
//!   confianza, que se acepta o rechaza en la herramienta de conflictos.

use std::path::PathBuf;

use freekraken_ai::prompts::{Confidence, ProposedCommit};
use freekraken_diff_view::{BlockSuggestion, SuggestionConfidence};
use freekraken_git_cli::{CommitGroup, CommitOptions, HunkRef, StagedFile, check_groups};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{Operation, Repository};
use freekraken_settings::AiProvider;
use freekraken_ui::{ButtonHint as _, IconName};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Textarea, TextareaState};
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div, px,
};

use crate::Workspace;
use crate::ai::AiAction;

/// Últimas propuestas mostradas (los tests las revisan sin abrir el
/// diálogo).
#[derive(Default)]
pub(crate) struct AiReviews {
    pub plan: Option<Entity<CommitPlanReview>>,
}

/// Qué lleva un commit propuesto: un archivo entero o un bloque.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanItem {
    File(PathBuf),
    Hunk(HunkRef),
}

/// Lee un identificador `ruta#n` (n desde 1). Uno mal formado queda como
/// un bloque que no existe, para que la validación lo señale.
fn parse_hunk_id(id: &str) -> HunkRef {
    let (path, index) = id
        .rsplit_once('#')
        .and_then(|(path, n)| Some((path, n.trim().parse::<usize>().ok()?.checked_sub(1)?)))
        .unwrap_or((id, usize::MAX));
    HunkRef {
        path: PathBuf::from(path.trim()),
        index,
    }
}

/// Un commit propuesto, con su mensaje editable.
struct PlanRow {
    message: Entity<TextareaState>,
    items: Vec<PlanItem>,
}

/// Contenido del diálogo de componer commits.
pub struct CommitPlanReview {
    rows: Vec<PlanRow>,
    staged: Vec<StagedFile>,
    repo: WeakEntity<Repository>,
}

impl CommitPlanReview {
    fn new(
        plan: Vec<ProposedCommit>,
        staged: Vec<StagedFile>,
        repo: WeakEntity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let rows = plan
            .into_iter()
            .map(|commit| {
                let message = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 6));
                message.update(cx, |state, cx| state.set_value(commit.message, window, cx));
                let items = commit
                    .files
                    .into_iter()
                    .map(|f| PlanItem::File(PathBuf::from(f)))
                    .chain(
                        commit
                            .hunks
                            .iter()
                            .map(|id| PlanItem::Hunk(parse_hunk_id(id))),
                    )
                    .collect();
                PlanRow { message, items }
            })
            .collect();
        Self { rows, staged, repo }
    }

    /// Los commits con los mensajes tal como están ahora.
    pub fn groups(&self, cx: &gpui::App) -> Vec<CommitGroup> {
        self.rows
            .iter()
            .map(|row| {
                let mut group = CommitGroup {
                    message: row.message.read(cx).value().trim().to_owned(),
                    ..CommitGroup::default()
                };
                for item in &row.items {
                    match item {
                        PlanItem::File(path) => group.paths.push(path.clone()),
                        PlanItem::Hunk(hunk) => group.hunks.push(hunk.clone()),
                    }
                }
                group
            })
            .collect()
    }

    /// Lo que lleva cada commit, en orden.
    pub fn items(&self) -> Vec<Vec<PlanItem>> {
        self.rows.iter().map(|row| row.items.clone()).collect()
    }

    /// Pasa el elemento `item` del commit `row` al commit anterior
    /// (`delta` < 0) o al siguiente; si el commit se queda vacío, se quita.
    pub fn move_item(&mut self, row: usize, item: usize, delta: isize, cx: &mut Context<Self>) {
        let Some(target) = row.checked_add_signed(delta) else {
            return;
        };
        if target >= self.rows.len() || item >= self.rows[row].items.len() {
            return;
        }
        let moved = self.rows[row].items.remove(item);
        self.rows[target].items.push(moved);
        if self.rows[row].items.is_empty() {
            self.rows.remove(row);
        }
        cx.notify();
    }

    /// Texto de un elemento: la ruta o la ruta con el bloque y su cabecera.
    fn item_label(&self, item: &PlanItem) -> String {
        match item {
            PlanItem::File(path) => path.display().to_string(),
            PlanItem::Hunk(hunk) => {
                let file = self.staged.iter().find(|f| f.path == hunk.path);
                let total = file.map_or(0, |f| f.hunks.len());
                let header = file
                    .and_then(|f| f.hunks.get(hunk.index))
                    .and_then(|h| h.lines().next())
                    .unwrap_or_default();
                format!(
                    "{} · {} {header}",
                    hunk.path.display(),
                    t_with(
                        "ai.plan_hunk",
                        &[
                            ("n", &hunk.index.saturating_add(1).to_string()),
                            ("total", &total.to_string())
                        ]
                    )
                )
            }
        }
    }

    /// Por qué no se puede aplicar, si es el caso.
    pub fn problem(&self, cx: &gpui::App) -> Option<String> {
        check_groups(&self.groups(cx), &self.staged)
            .err()
            .map(|err| t_with("ai.plan_invalid", &[("error", &err.to_string())]))
    }

    /// Crea los commits (una sola operación, que se deshace de una vez).
    pub fn apply(&self, cx: &mut gpui::App) -> bool {
        if self.problem(cx).is_some() {
            return false;
        }
        let groups = self.groups(cx);
        self.repo
            .update(cx, |repo, cx| {
                repo.run(
                    Operation::ComposeCommits {
                        groups,
                        options: CommitOptions::default(),
                    },
                    cx,
                );
            })
            .is_ok()
    }
}

impl Render for CommitPlanReview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let total = self.rows.len();
        let problem = self.problem(cx);
        v_flex()
            .id("ai-plan")
            .gap_3()
            .max_h(px(480.))
            .overflow_y_scroll()
            .child(
                div()
                    .text_sm()
                    .whitespace_normal()
                    .text_color(theme.muted_foreground)
                    .child(t("ai.plan_intro")),
            )
            .children(self.rows.iter().enumerate().map(|(ix, row)| {
                let items: Vec<_> = row
                    .items
                    .iter()
                    .enumerate()
                    .map(|(item_ix, item)| {
                        let id = ix * 1000 + item_ix;
                        h_flex()
                            .gap_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(self.item_label(item)),
                            )
                            .when(total > 1, |this| {
                                this.child(
                                    Button::new(("ai-plan-up", id))
                                        .xsmall()
                                        .ghost()
                                        .icon(Icon::new(IconName::ArrowUp))
                                        .hint(t("ai.plan_move_up"))
                                        .disabled(ix == 0)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.move_item(ix, item_ix, -1, cx);
                                        })),
                                )
                                .child(
                                    Button::new(("ai-plan-down", id))
                                        .xsmall()
                                        .ghost()
                                        .icon(Icon::new(IconName::ArrowDown))
                                        .hint(t("ai.plan_move_down"))
                                        .disabled(ix + 1 >= total)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.move_item(ix, item_ix, 1, cx);
                                        })),
                                )
                            })
                    })
                    .collect();
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(t_with(
                                "ai.plan_step",
                                &[("n", &(ix + 1).to_string()), ("total", &total.to_string())],
                            )),
                    )
                    .child(Textarea::new(&row.message))
                    .child(
                        v_flex()
                            .pl_2()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .children(items),
                    )
            }))
            .when_some(problem, |this, problem| {
                this.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .whitespace_normal()
                        .bg(theme.warning.opacity(0.15))
                        .child(problem),
                )
            })
    }
}

/// Para tests: la acción a la que responde [`Workspace::ai_answer_for_tests`].
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiTestAction {
    StashMessage,
    ComposeCommits,
    /// Archivo en conflicto, relativo a la raíz.
    ResolveConflict(PathBuf),
}

impl Workspace {
    /// Para tests: entrega `text` como si fuera la respuesta del modelo a
    /// `action` en la pestaña activa (sin red).
    #[doc(hidden)]
    pub fn ai_answer_for_tests(
        &mut self,
        action: AiTestAction,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.clone();
        let git = repo.read(cx).git().clone();
        let (action, staged, conflict_blocks) = match action {
            AiTestAction::StashMessage => (AiAction::StashMessage, Vec::new(), 0),
            AiTestAction::ComposeCommits => (
                AiAction::ComposeCommits,
                git.staged_files().unwrap_or_default(),
                0,
            ),
            AiTestAction::ResolveConflict(path) => {
                let [ours, base, theirs] = crate::sequence::conflict_labels();
                let original = git
                    .conflict_text(&path, [&ours, &base, &theirs])
                    .unwrap_or_default();
                let blocks = freekraken_git::ConflictDoc::parse(&original)
                    .map_or(0, |doc| doc.conflicts().count());
                (AiAction::ResolveConflict(path), Vec::new(), blocks)
            }
        };
        let answer = crate::ai::Answer {
            text: text.to_owned(),
            staged,
            conflict_blocks,
        };
        self.deliver_ai(action, &repo, &answer, window, cx);
    }

    /// Para tests: la última propuesta de commits mostrada.
    #[doc(hidden)]
    pub fn plan_review_for_tests(&self) -> Option<Entity<CommitPlanReview>> {
        self.ai_reviews.plan.clone()
    }

    /// Nombre del destino de los datos para los avisos.
    pub(crate) fn ai_destination(&self) -> String {
        let ai = &self.settings.ai;
        match ai.provider {
            AiProvider::Anthropic => "Anthropic".to_owned(),
            AiProvider::OpenAiCompatible => ai
                .base_url
                .clone()
                .unwrap_or_else(|| t("ai.compatible_server")),
        }
    }

    /// Explica los commits entre los dos de la comparación abierta.
    pub fn explain_compared_range(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.read(cx);
        let Some((base, target)) = repo.comparison().pair() else {
            crate::view::notify_error(window, t("ai.no_range"), cx);
            return;
        };
        // Del más antiguo al más nuevo, sea cual sea el orden del clic.
        let git = repo.git().clone();
        let newer_base = git
            .run(
                &[
                    "merge-base",
                    "--is-ancestor",
                    &target.to_string(),
                    &base.to_string(),
                ],
                None,
            )
            .is_ok();
        let (from, to) = if newer_base {
            (target, base)
        } else {
            (base, target)
        };
        self.run_ai(AiAction::ExplainRange { from, to }, window, cx);
    }

    /// Guarda los cambios en un stash con un mensaje generado.
    pub fn ai_stash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_ai(AiAction::StashMessage, window, cx);
    }

    /// Propone cómo repartir lo preparado en varios commits.
    pub fn ai_compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_ai(AiAction::ComposeCommits, window, cx);
    }

    /// Archivo en conflicto sobre el que pedir ayuda: el abierto en la
    /// herramienta de conflictos o, si no hay, el primero.
    fn conflict_for_ai(&self, cx: &gpui::App) -> Option<PathBuf> {
        let tab = self.active_tab()?;
        tab.conflict
            .read(cx)
            .path()
            .cloned()
            .or_else(|| self.conflicted_files(cx).into_iter().next())
    }

    /// Pide una propuesta de resolución para el archivo en conflicto. Envía
    /// el archivo entero, así que antes se avisa de ello.
    pub fn ai_resolve_conflict(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.conflict_for_ai(cx) else {
            crate::view::notify_error(window, t("ai.no_conflict"), cx);
            return;
        };
        if !(self.settings.ai.enabled && self.settings.ai.acknowledged)
            || window.root::<gpui::base::Root>().flatten().is_none()
        {
            // El aviso general del asistente va primero.
            self.run_ai(AiAction::ResolveConflict(path), window, cx);
            return;
        }
        let description = t_with(
            "ai.resolve_consent",
            &[
                ("path", &path.display().to_string()),
                ("provider", &self.ai_destination()),
            ],
        );
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            let path = path.clone();
            alert
                .title(t("ai.resolve_title"))
                .description(description.clone())
                .show_cancel(true)
                .ok_text(t("ai.resolve_send"))
                .cancel_text(t("wip.cancel"))
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.run_ai(AiAction::ResolveConflict(path.clone()), window, cx);
                    });
                    true
                })
        });
    }

    /// Muestra la propuesta de commits para revisarla y aplicarla.
    pub(crate) fn review_commit_plan(
        &mut self,
        repo: &Entity<Repository>,
        plan: Vec<ProposedCommit>,
        staged: &[StagedFile],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let repo = repo.downgrade();
        let staged = staged.to_vec();
        let review = cx.new(|cx| CommitPlanReview::new(plan, staged, repo, window, cx));
        self.ai_reviews.plan = Some(review.clone());
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        window.open_dialog(cx, move |dialog, _, cx| {
            let ok = review.read(cx).problem(cx).is_none();
            let count = review.read(cx).rows.len();
            let apply = {
                let review = review.clone();
                Button::new("ai-plan-apply")
                    .primary()
                    .label(freekraken_i18n::t_count("ai.plan_apply", count, &[]))
                    .disabled(!ok)
                    .on_click(move |_, window, cx| {
                        if review.update(cx, |review, cx| review.apply(cx)) {
                            window.close_dialog(cx);
                        }
                    })
            };
            dialog
                .title(t("ai.plan_title"))
                .w(px(640.))
                .child(review.clone())
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("ai-plan-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(apply),
                )
        });
    }

    /// Lleva las propuestas a la herramienta de conflictos de la pestaña
    /// de `repo`, abriendo `path` en ella si muestra otro archivo.
    pub(crate) fn show_conflict_suggestions(
        &mut self,
        repo: &Entity<Repository>,
        path: PathBuf,
        suggestions: Vec<freekraken_ai::prompts::ConflictSuggestion>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|tab| &tab.repo == repo) else {
            return;
        };
        let view = tab.conflict.clone();
        let blocks = suggestions.len();
        let suggestions = suggestions
            .into_iter()
            .map(|s| BlockSuggestion {
                text: s.resolution,
                explanation: s.explanation,
                confidence: match s.confidence {
                    Confidence::High => SuggestionConfidence::High,
                    Confidence::Medium => SuggestionConfidence::Medium,
                    Confidence::Low => SuggestionConfidence::Low,
                },
            })
            .collect();
        let shown = view.update(cx, |view, cx| {
            view.set_suggestions(path.clone(), suggestions, cx)
        });
        tracing::info!(
            target: freekraken_telemetry::ACTIVITY_TARGET,
            "{}",
            freekraken_i18n::t_count(
                "ai.conflict_ready",
                blocks,
                &[("path", &path.display().to_string())]
            )
        );
        let open_here = self.active_tab().is_some_and(|tab| &tab.repo == repo);
        if !shown && open_here {
            // Se muestran al terminar de abrir el archivo.
            self.open_conflict(path, window, cx);
        }
    }
}

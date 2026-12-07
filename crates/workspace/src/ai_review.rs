//! Acciones de IA que cambian el repo: la propuesta se revisa (y se puede
//! editar) antes de aplicarla.
//!
//! - Componer commits: reparto de lo preparado en varios commits.
//! - Ayuda con conflictos: el archivo resuelto, que se guarda y marca como
//!   resuelto solo si el usuario lo acepta.

use std::path::PathBuf;

use freekraken_ai::prompts::ProposedCommit;
use freekraken_git_cli::{CommitGroup, CommitOptions, check_groups};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{Operation, Repository};
use freekraken_settings::AiProvider;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Editor, EditorState, Textarea, TextareaState};
use gpui::component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};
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
    pub resolution: Option<Entity<ResolutionReview>>,
}

/// Un commit propuesto, con su mensaje editable.
struct PlanRow {
    message: Entity<TextareaState>,
    files: Vec<PathBuf>,
}

/// Contenido del diálogo de componer commits.
pub struct CommitPlanReview {
    rows: Vec<PlanRow>,
    staged: Vec<PathBuf>,
    repo: WeakEntity<Repository>,
}

impl CommitPlanReview {
    fn new(
        plan: Vec<ProposedCommit>,
        staged: Vec<PathBuf>,
        repo: WeakEntity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let rows = plan
            .into_iter()
            .map(|commit| {
                let message = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 6));
                message.update(cx, |state, cx| state.set_value(commit.message, window, cx));
                PlanRow {
                    message,
                    files: commit.files.into_iter().map(PathBuf::from).collect(),
                }
            })
            .collect();
        Self { rows, staged, repo }
    }

    /// Los commits con los mensajes tal como están ahora.
    pub fn groups(&self, cx: &gpui::App) -> Vec<CommitGroup> {
        self.rows
            .iter()
            .map(|row| CommitGroup {
                message: row.message.read(cx).value().trim().to_owned(),
                paths: row.files.clone(),
            })
            .collect()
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
                            .children(row.files.iter().map(|f| f.display().to_string())),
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

/// Contenido del diálogo de revisión de una resolución.
pub struct ResolutionReview {
    editor: Entity<EditorState>,
    repo: WeakEntity<Repository>,
    path: PathBuf,
}

impl ResolutionReview {
    pub fn text(&self, cx: &gpui::App) -> String {
        self.editor.read(cx).value().to_string()
    }

    /// Guarda la resolución tal como está en el editor y marca el archivo
    /// como resuelto. Se niega si aún quedan marcadores de conflicto.
    pub fn apply(&self, cx: &mut gpui::App) -> bool {
        let content = self.text(cx);
        if freekraken_ai::prompts::has_conflict_markers(&content) {
            return false;
        }
        let path = self.path.clone();
        self.repo
            .update(cx, |repo, cx| {
                repo.run(Operation::WriteResolution { path, content }, cx);
            })
            .is_ok()
    }
}

impl Render for ResolutionReview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let still = freekraken_ai::prompts::has_conflict_markers(&self.text(cx));
        v_flex()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .whitespace_normal()
                    .text_color(theme.muted_foreground)
                    .child(t("ai.resolution_intro")),
            )
            .child(
                div()
                    .h(px(380.))
                    .border_1()
                    .border_color(theme.border)
                    .child(Editor::new(&self.editor).h_full().bordered(false)),
            )
            .when(still, |this| {
                this.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .bg(theme.warning.opacity(0.15))
                        .child(t("ai.still_conflicted")),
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
        let (action, staged, trailing_newline) = match action {
            AiTestAction::StashMessage => (AiAction::StashMessage, Vec::new(), false),
            AiTestAction::ComposeCommits => (
                AiAction::ComposeCommits,
                git.staged_paths().unwrap_or_default(),
                false,
            ),
            AiTestAction::ResolveConflict(path) => {
                let [ours, base, theirs] = crate::sequence::conflict_labels();
                let original = git
                    .conflict_text(&path, [&ours, &base, &theirs])
                    .unwrap_or_default();
                (
                    AiAction::ResolveConflict(path),
                    Vec::new(),
                    original.ends_with('\n'),
                )
            }
        };
        let answer = crate::ai::Answer {
            text: text.to_owned(),
            staged,
            trailing_newline,
        };
        self.deliver_ai(action, &repo, &answer, window, cx);
    }

    /// Para tests: la última propuesta de commits mostrada.
    #[doc(hidden)]
    pub fn plan_review_for_tests(&self) -> Option<Entity<CommitPlanReview>> {
        self.ai_reviews.plan.clone()
    }

    /// Para tests: la última resolución propuesta mostrada.
    #[doc(hidden)]
    pub fn resolution_review_for_tests(&self) -> Option<Entity<ResolutionReview>> {
        self.ai_reviews.resolution.clone()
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
        staged: &[PathBuf],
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
        let count = review.read(cx).rows.len();
        window.open_dialog(cx, move |dialog, _, cx| {
            let ok = review.read(cx).problem(cx).is_none();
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

    /// Muestra la resolución propuesta, editable, antes de guardarla.
    pub(crate) fn review_resolution(
        &mut self,
        repo: &Entity<Repository>,
        path: &std::path::Path,
        resolved: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let language = freekraken_editor_view::language_for(path);
        let editor = cx.new(|cx| EditorState::new(window, cx).language(language));
        editor.update(cx, |state, cx| state.set_value(resolved, window, cx));
        let review = cx.new(|_| ResolutionReview {
            editor,
            repo: repo.downgrade(),
            path: path.to_path_buf(),
        });
        self.ai_reviews.resolution = Some(review.clone());
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let title = t_with(
            "ai.resolution_title",
            &[("path", &path.display().to_string())],
        );
        window.open_dialog(cx, move |dialog, _, _| {
            let apply = {
                let review = review.clone();
                Button::new("ai-resolution-apply")
                    .primary()
                    .label(t("ai.resolution_apply"))
                    .on_click(move |_, window, cx| {
                        if review.update(cx, |review, cx| review.apply(cx)) {
                            window.close_dialog(cx);
                        }
                    })
            };
            dialog
                .title(title.clone())
                .w(px(760.))
                .child(review.clone())
                .footer(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("ai-resolution-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(apply),
                )
        });
    }
}

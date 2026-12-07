//! Tutorial guiado sobre el repo de práctica.
//!
//! Una tarjeta indica el paso actual y resalta la zona de la interfaz donde
//! se hace. El paso no avanza con un botón: se deduce del estado real del
//! repo (lo preparado, los commits de `main`, si la rama `practica` está
//! fusionada y las ramas creadas), así que avanza en cuanto el usuario hace
//! la acción, sea con el ratón, el teclado o la terminal.

use std::path::{Path, PathBuf};

use freekraken_git_cli::GitCli;
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::Repository;
use freekraken_telemetry::ACTIVITY_TARGET;
use freekraken_ui::{ButtonHint as _, IconName};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::live_region::LiveRegion;
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Styled as _, Subscription, Window, div, px,
};

use crate::Workspace;

/// Commits de `main` al crear el repo de práctica.
const INITIAL_MAIN_COMMITS: usize = 2;
/// Ramas al crear el repo de práctica (`main` y `practica`).
const INITIAL_BRANCHES: usize = 2;
const NOTES: &str = "notas.txt";
const PRACTICE_BRANCH: &str = "practica";

/// Paso del tutorial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TutorialStep {
    /// Preparar el cambio pendiente de `notas.txt`.
    Stage,
    /// Hacer commit de lo preparado.
    Commit,
    /// Fusionar la rama `practica` en `main`.
    Merge,
    /// Crear una rama propia.
    Branch,
    Done,
}

/// Zona de la interfaz que se resalta en cada paso.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TutorialTarget {
    /// Lista de cambios sin preparar del panel derecho.
    Changes,
    /// Caja de commit.
    CommitBox,
    /// Ramas del panel izquierdo.
    Branches,
    /// Botón de rama nueva de la barra de herramientas.
    NewBranch,
}

impl TutorialStep {
    pub const COUNT: usize = 4;

    /// Número del paso (1…4; el final cuenta como el último).
    pub fn number(self) -> usize {
        match self {
            Self::Stage => 1,
            Self::Commit => 2,
            Self::Merge => 3,
            Self::Branch | Self::Done => 4,
        }
    }

    pub fn target(self) -> Option<TutorialTarget> {
        match self {
            Self::Stage => Some(TutorialTarget::Changes),
            Self::Commit => Some(TutorialTarget::CommitBox),
            Self::Merge => Some(TutorialTarget::Branches),
            Self::Branch => Some(TutorialTarget::NewBranch),
            Self::Done => None,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Stage => "stage",
            Self::Commit => "commit",
            Self::Merge => "merge",
            Self::Branch => "branch",
            Self::Done => "done",
        }
    }

    pub fn title(self) -> String {
        t(&format!("guide.{}_title", self.key()))
    }

    pub fn body(self) -> String {
        t(&format!("guide.{}_body", self.key()))
    }
}

/// Lo que se mira del repo de práctica.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TutorialProbe {
    /// `notas.txt` tiene cambios preparados.
    pub notes_staged: bool,
    /// Commits de `main`.
    pub main_commits: usize,
    /// `practica` está fusionada en `main`.
    pub practice_merged: bool,
    /// Ramas locales.
    pub branches: usize,
}

impl TutorialProbe {
    /// Lee el estado del repo de práctica (bloquea: en segundo plano).
    pub fn read(git: &GitCli) -> Result<Self, String> {
        let text = |args: &[&str]| {
            git.run(args, None)
                .map(|out| out.stdout)
                .map_err(|err| err.to_string())
        };
        let staged = text(&["diff", "--cached", "--name-only", "-z"])?;
        let main_commits = text(&["rev-list", "--count", "main"])?
            .trim()
            .parse()
            .unwrap_or_default();
        let practice_merged = git
            .run(
                &["merge-base", "--is-ancestor", PRACTICE_BRANCH, "main"],
                None,
            )
            .is_ok();
        let branches = text(&["for-each-ref", "--format=%(refname)", "refs/heads"])?
            .lines()
            .filter(|l| !l.is_empty())
            .count();
        Ok(Self {
            notes_staged: staged.split('\0').any(|p| p == NOTES),
            main_commits,
            practice_merged,
            branches,
        })
    }

    /// El primer paso que falta.
    pub fn step(&self) -> TutorialStep {
        let committed = self.main_commits > INITIAL_MAIN_COMMITS;
        if !committed && !self.notes_staged {
            TutorialStep::Stage
        } else if !committed {
            TutorialStep::Commit
        } else if !self.practice_merged {
            TutorialStep::Merge
        } else if self.branches <= INITIAL_BRANCHES {
            TutorialStep::Branch
        } else {
            TutorialStep::Done
        }
    }
}

/// Tutorial en curso.
pub(crate) struct Tutorial {
    path: PathBuf,
    step: TutorialStep,
    checking: bool,
    recheck: bool,
    watch: Option<Subscription>,
}

impl Workspace {
    /// Paso del tutorial en curso, si lo hay.
    pub fn tutorial_step(&self) -> Option<TutorialStep> {
        self.tutorial.as_ref().map(|t| t.step)
    }

    /// Si `target` se resalta ahora (solo en la pestaña del repo de
    /// práctica).
    pub(crate) fn tutorial_highlights(&self, target: TutorialTarget, cx: &gpui::App) -> bool {
        let Some(tutorial) = &self.tutorial else {
            return false;
        };
        tutorial.step.target() == Some(target)
            && self
                .active_tab()
                .is_some_and(|tab| same_path(tab.repo.read(cx).path(), &tutorial.path))
    }

    /// Empieza el tutorial guiado sobre el repo de práctica en `path`.
    pub(crate) fn start_tutorial(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tutorial = Some(Tutorial {
            path: path.clone(),
            step: TutorialStep::Stage,
            checking: false,
            recheck: false,
            watch: None,
        });
        self.open_paths(vec![path], window, cx);
        self.watch_tutorial_tab(cx);
    }

    /// Termina el tutorial (la tarjeta desaparece).
    pub fn close_tutorial(&mut self, cx: &mut Context<Self>) {
        self.tutorial = None;
        cx.notify();
    }

    /// Si la pestaña del repo de práctica está abierta, sigue sus cambios.
    pub(crate) fn watch_tutorial_tab(&mut self, cx: &mut Context<Self>) {
        let Some(tutorial) = &self.tutorial else {
            return;
        };
        if tutorial.watch.is_some() {
            return;
        }
        let Some(repo) = self
            .tabs
            .iter()
            .map(|tab| tab.repo.clone())
            .find(|repo| same_path(repo.read(cx).path(), &tutorial.path))
        else {
            return;
        };
        let watch = cx.observe(&repo, |this, repo, cx| this.check_tutorial(&repo, cx));
        if let Some(tutorial) = &mut self.tutorial {
            tutorial.watch = Some(watch);
        }
        self.check_tutorial(&repo, cx);
    }

    /// Vuelve a mirar el repo de práctica y avanza el paso si hace falta.
    fn check_tutorial(&mut self, repo: &Entity<Repository>, cx: &mut Context<Self>) {
        let Some(tutorial) = &mut self.tutorial else {
            return;
        };
        if tutorial.checking {
            tutorial.recheck = true;
            return;
        }
        tutorial.checking = true;
        let git = repo.read(cx).git().clone();
        let task = cx.background_spawn(async move { TutorialProbe::read(&git) });
        let repo = repo.downgrade();
        cx.spawn(async move |this, cx| {
            let probe = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(tutorial) = &mut this.tutorial else {
                    return;
                };
                tutorial.checking = false;
                if let Ok(probe) = probe {
                    let step = probe.step();
                    if step != tutorial.step {
                        tutorial.step = step;
                        tracing::info!(
                            target: ACTIVITY_TARGET,
                            "{}",
                            t_with(
                                "guide.reached",
                                &[("n", &step.number().to_string()), ("title", &step.title())]
                            )
                        );
                    }
                }
                if std::mem::take(&mut tutorial.recheck)
                    && let Some(repo) = repo.upgrade()
                {
                    this.check_tutorial(&repo, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Tarjeta del paso actual, sobre la esquina inferior derecha.
    pub(crate) fn render_tutorial(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tutorial = self.tutorial.as_ref()?;
        let on_tab = self
            .active_tab()
            .is_some_and(|tab| same_path(tab.repo.read(cx).path(), &tutorial.path));
        if !on_tab {
            return None;
        }
        let theme = cx.theme().clone();
        let step = tutorial.step;
        let done = step == TutorialStep::Done;
        let progress = t_with(
            "guide.progress",
            &[
                ("n", &step.number().to_string()),
                ("total", &TutorialStep::COUNT.to_string()),
            ],
        );
        let announcement = format!("{progress}. {}. {}", step.title(), step.body());
        Some(
            v_flex()
                .id("tutorial-card")
                .absolute()
                .bottom(px(44.))
                .right(px(16.))
                .w(px(340.))
                .p_3()
                .gap_2()
                .rounded(px(8.))
                .border_2()
                .border_color(theme.primary)
                .bg(theme.popover)
                .shadow_lg()
                .occlude()
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Icon::new(if done {
                                IconName::CircleCheck
                            } else {
                                IconName::GraduationCap
                            })
                            .small()
                            .text_color(theme.primary),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(if done { t("guide.finished") } else { progress }),
                        )
                        .child(
                            Button::new("tutorial-close")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::X))
                                .hint(t("guide.close"))
                                .on_click(cx.listener(|this, _, _, cx| this.close_tutorial(cx))),
                        ),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(step.title()),
                )
                .child(div().text_sm().whitespace_normal().child(step.body()))
                .when(done, |this| {
                    this.child(
                        h_flex().justify_end().child(
                            Button::new("tutorial-finish")
                                .small()
                                .primary()
                                .label(t("guide.finish"))
                                .on_click(cx.listener(|this, _, _, cx| this.close_tutorial(cx))),
                        ),
                    )
                })
                // El lector de pantalla anuncia cada paso nuevo sin mover el foco.
                .child(
                    div()
                        .absolute()
                        .size_0()
                        .overflow_hidden()
                        .child(LiveRegion::new("tutorial-live", announcement)),
                )
                .into_any_element(),
        )
    }
}

/// Estilo de una zona resaltada por el tutorial.
pub(crate) fn highlight<E: gpui::Styled>(element: E, on: bool, cx: &gpui::App) -> E {
    if on {
        element
            .border_2()
            .border_color(cx.theme().primary)
            .rounded(px(6.))
    } else {
        element
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| dunce::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    a == b || canon(a) == canon(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn steps_follow_what_the_user_did_in_the_practice_repo() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tutorial");
        let base = GitCli::new(dir.path())
            .with_env("GIT_CONFIG_GLOBAL", "/dev/null")
            .with_env("GIT_CONFIG_NOSYSTEM", "1")
            .with_env("GIT_AUTHOR_NAME", "Ana")
            .with_env("GIT_AUTHOR_EMAIL", "ana@example.invalid")
            .with_env("GIT_COMMITTER_NAME", "Ana")
            .with_env("GIT_COMMITTER_EMAIL", "ana@example.invalid");
        crate::onboarding::create_tutorial_repo(&path, &base).unwrap();
        let git = base.at(path.clone());
        let step = || TutorialProbe::read(&git).unwrap().step();

        assert_eq!(step(), TutorialStep::Stage);
        git.run(&["add", NOTES], None).unwrap();
        assert_eq!(step(), TutorialStep::Commit);
        git.run(&["commit", "-q", "-m", "Mi primer commit"], None)
            .unwrap();
        assert_eq!(step(), TutorialStep::Merge);
        git.run(&["merge", "-q", "--no-edit", PRACTICE_BRANCH], None)
            .unwrap();
        assert_eq!(step(), TutorialStep::Branch);
        git.run(&["branch", "mi-rama"], None).unwrap();
        assert_eq!(step(), TutorialStep::Done);
    }

    #[test]
    fn every_step_has_texts_and_a_place_to_look_at() {
        for step in [
            TutorialStep::Stage,
            TutorialStep::Commit,
            TutorialStep::Merge,
            TutorialStep::Branch,
        ] {
            assert!(!step.title().starts_with("guide."), "{step:?}");
            assert!(!step.body().starts_with("guide."), "{step:?}");
            assert!(step.target().is_some());
        }
        assert_eq!(TutorialStep::Done.target(), None);
        assert_eq!(TutorialStep::Done.number(), TutorialStep::COUNT);
    }
}

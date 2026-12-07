//! Tutorial guiado sobre el repo de práctica.
//!
//! Una tarjeta indica el paso actual y resalta la zona de la interfaz donde
//! se hace. El paso no avanza con un botón: se deduce del estado real del
//! repo (lo preparado, los commits de `main`, si la rama `practica` está
//! fusionada, las ramas creadas y lo que hay en el remoto), así que avanza
//! en cuanto el usuario hace la acción, sea con el ratón, el teclado o la
//! terminal.
//!
//! El repo de práctica tiene un remoto `origin` local (un repo `bare` en una
//! carpeta hermana): los pasos de push y de pull request se hacen contra él,
//! sin cuenta ni red. Como un remoto local no tiene pull requests, el último
//! paso hace a mano lo que haría un pull request aprobado: fusionar la rama
//! publicada en `main` y subir `main`.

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
const REMOTE_MAIN: &str = "refs/remotes/origin/main";

/// Paso del tutorial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TutorialStep {
    /// Preparar el cambio pendiente de `notas.txt`.
    Stage,
    /// Hacer commit de lo preparado.
    Commit,
    /// Fusionar la rama `practica` en `main`.
    Merge,
    /// Subir `main` (con el commit y la fusión) al remoto.
    Push,
    /// Crear una rama propia.
    Branch,
    /// Hacer un commit en la rama propia y publicarla en el remoto.
    Publish,
    /// Integrar la rama publicada en `main` del remoto, como un pull request.
    PullRequest,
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
    /// Botón de push de la barra de herramientas.
    Push,
}

impl TutorialStep {
    pub const COUNT: usize = 7;

    /// Todos los pasos, en orden.
    pub const ALL: [Self; 7] = [
        Self::Stage,
        Self::Commit,
        Self::Merge,
        Self::Push,
        Self::Branch,
        Self::Publish,
        Self::PullRequest,
    ];

    /// Número del paso (1…7; el final cuenta como el último).
    pub fn number(self) -> usize {
        Self::ALL
            .iter()
            .position(|step| *step == self)
            .map_or(Self::COUNT, |ix| ix + 1)
    }

    pub fn target(self) -> Option<TutorialTarget> {
        match self {
            Self::Stage => Some(TutorialTarget::Changes),
            Self::Commit => Some(TutorialTarget::CommitBox),
            Self::Merge | Self::PullRequest => Some(TutorialTarget::Branches),
            Self::Push | Self::Publish => Some(TutorialTarget::Push),
            Self::Branch => Some(TutorialTarget::NewBranch),
            Self::Done => None,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Stage => "stage",
            Self::Commit => "commit",
            Self::Merge => "merge",
            Self::Push => "push",
            Self::Branch => "branch",
            Self::Publish => "publish",
            Self::PullRequest => "pr",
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
#[allow(
    clippy::struct_excessive_bools,
    reason = "cada campo es una comprobación independiente del repo"
)]
pub struct TutorialProbe {
    /// `notas.txt` tiene cambios preparados.
    pub notes_staged: bool,
    /// Commits de `main`.
    pub main_commits: usize,
    /// `practica` está fusionada en `main`.
    pub practice_merged: bool,
    /// Ramas locales.
    pub branches: usize,
    /// `main` del remoto ya tiene la rama `practica` fusionada.
    pub main_pushed: bool,
    /// El remoto tiene una rama propia con al menos un commit nuevo.
    pub branch_published: bool,
    /// Esa rama ya está fusionada en `main` del remoto.
    pub branch_integrated: bool,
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
        let is_ancestor = |a: &str, b: &str| {
            git.run(&["merge-base", "--is-ancestor", a, b], None)
                .is_ok()
        };
        let main_pushed = is_ancestor(PRACTICE_BRANCH, REMOTE_MAIN);
        let (mut branch_published, mut branch_integrated) = (false, false);
        if main_pushed {
            // Base de las ramas propias: el primer commit de `main` del
            // remoto (por la línea de primeros padres) que ya contiene
            // `practica`, es decir, la fusión del paso 3. Un commit de una
            // rama propia que no está en esa base es del usuario.
            let after = text(&[
                "rev-list",
                "--first-parent",
                "--ancestry-path",
                &format!("{PRACTICE_BRANCH}..{REMOTE_MAIN}"),
            ])?;
            let base = after
                .lines()
                .rfind(|l| !l.is_empty())
                .unwrap_or(PRACTICE_BRANCH)
                .to_owned();
            let remote_branches =
                text(&["for-each-ref", "--format=%(refname)", "refs/remotes/origin"])?;
            for name in remote_branches.lines().filter(|l| !l.is_empty()) {
                let short = name.trim_start_matches("refs/remotes/origin/");
                if matches!(short, "main" | "HEAD" | PRACTICE_BRANCH) {
                    continue;
                }
                let own = text(&["rev-list", "--count", &format!("{base}..{name}")])?
                    .trim()
                    .parse::<usize>()
                    .unwrap_or_default();
                if own > 0 {
                    branch_published = true;
                    branch_integrated |= is_ancestor(name, REMOTE_MAIN);
                }
            }
        }
        Ok(Self {
            notes_staged: staged.split('\0').any(|p| p == NOTES),
            main_commits,
            practice_merged,
            branches,
            main_pushed,
            branch_published,
            branch_integrated,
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
        } else if !self.main_pushed {
            TutorialStep::Push
        } else if self.branches <= INITIAL_BRANCHES && !self.branch_published {
            TutorialStep::Branch
        } else if !self.branch_published {
            TutorialStep::Publish
        } else if !self.branch_integrated {
            TutorialStep::PullRequest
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
        assert_eq!(step(), TutorialStep::Push);
        // El remoto local existe y solo tiene `main` (sin la fusión).
        assert!(
            crate::onboarding::tutorial_remote_path(&path)
                .join("HEAD")
                .exists()
        );
        git.run(&["push", "-q", "origin", "main"], None).unwrap();
        assert_eq!(step(), TutorialStep::Branch);
        git.run(&["switch", "-q", "-c", "mi-rama"], None).unwrap();
        assert_eq!(step(), TutorialStep::Publish);
        // Publicar la rama sin commits propios no basta.
        git.run(&["push", "-q", "-u", "origin", "mi-rama"], None)
            .unwrap();
        assert_eq!(step(), TutorialStep::Publish);
        std::fs::write(path.join("propio.txt"), "mío\n").unwrap();
        git.run(&["add", "propio.txt"], None).unwrap();
        git.run(&["commit", "-q", "-m", "Cambio propio"], None)
            .unwrap();
        assert_eq!(step(), TutorialStep::Publish);
        git.run(&["push", "-q", "origin", "mi-rama"], None).unwrap();
        assert_eq!(step(), TutorialStep::PullRequest);
        // Lo que haría un pull request aprobado: fusionar en `main` y subir.
        git.run(&["switch", "-q", "main"], None).unwrap();
        git.run(&["merge", "-q", "--no-ff", "--no-edit", "mi-rama"], None)
            .unwrap();
        assert_eq!(step(), TutorialStep::PullRequest);
        git.run(&["push", "-q", "origin", "main"], None).unwrap();
        assert_eq!(step(), TutorialStep::Done);
    }

    /// Un repo de práctica de una versión anterior (sin remoto) recibe uno
    /// al abrir el tutorial, sin perder lo hecho.
    #[test]
    fn old_practice_repos_get_a_local_remote() {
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
        git.run(&["remote", "remove", "origin"], None).unwrap();
        std::fs::remove_dir_all(crate::onboarding::tutorial_remote_path(&path)).unwrap();
        git.run(&["add", NOTES], None).unwrap();

        crate::onboarding::create_tutorial_repo(&path, &base).unwrap();
        let url = git.run(&["remote", "get-url", "origin"], None).unwrap();
        assert!(url.stdout.trim().ends_with("tutorial-remoto.git"));
        assert_eq!(
            TutorialProbe::read(&git).unwrap().step(),
            TutorialStep::Commit
        );
        // Abrirlo otra vez no cambia nada.
        crate::onboarding::create_tutorial_repo(&path, &base).unwrap();
    }

    #[test]
    fn every_step_has_texts_and_a_place_to_look_at() {
        for step in TutorialStep::ALL {
            assert!(!step.title().starts_with("guide."), "{step:?}");
            assert!(!step.body().starts_with("guide."), "{step:?}");
            assert!(step.target().is_some());
        }
        assert_eq!(TutorialStep::Done.target(), None);
        assert_eq!(TutorialStep::Done.number(), TutorialStep::COUNT);
        assert_eq!(TutorialStep::PullRequest.number(), TutorialStep::COUNT);
        assert_eq!(TutorialStep::Stage.number(), 1);
    }
}

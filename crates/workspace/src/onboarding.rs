//! Bienvenida (identidad de git, tema, primeros pasos), selector de temas y
//! repo de práctica.

use std::path::{Path, PathBuf};

use freekraken_git_cli::GitCli;
use freekraken_i18n::t;
use freekraken_settings::ThemeChoice;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputState};
use gpui::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, WeakEntity, Window, div, px,
};

use crate::Workspace;

/// Una opción del selector de temas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ThemeOption {
    Mode(ThemeChoice),
    Named(SharedString),
}

/// Etiqueta visible de un tema por nombre (los incluidos, traducidos).
fn theme_label(name: &str) -> String {
    match name {
        freekraken_ui::HIGH_CONTRAST_DARK => t("theme.high_contrast_dark"),
        freekraken_ui::HIGH_CONTRAST_LIGHT => t("theme.high_contrast_light"),
        other => other.to_owned(),
    }
}

/// Todas las opciones de tema con su etiqueta.
pub(crate) fn theme_options(cx: &gpui::App) -> Vec<(ThemeOption, String)> {
    let mut options = vec![
        (ThemeOption::Mode(ThemeChoice::System), t("theme.system")),
        (ThemeOption::Mode(ThemeChoice::Light), t("theme.light")),
        (ThemeOption::Mode(ThemeChoice::Dark), t("theme.dark")),
    ];
    options.extend(
        freekraken_ui::named_themes(cx)
            .into_iter()
            .map(|(name, _)| (ThemeOption::Named(name.clone()), theme_label(&name))),
    );
    options
}

/// Archivos del repo de práctica: (ruta, contenido, mensaje del commit).
fn tutorial_steps() -> Vec<(&'static str, String, String)> {
    vec![
        (
            "README.md",
            t("tutorial.readme"),
            t("tutorial.commit_readme"),
        ),
        ("notas.txt", t("tutorial.notes"), t("tutorial.commit_notes")),
    ]
}

/// Remoto `bare` del repo de práctica: una carpeta hermana, para practicar
/// push y pull requests sin cuenta ni red.
pub(crate) fn tutorial_remote_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map_or_else(|| "tutorial".into(), |n| n.to_string_lossy().into_owned());
    path.with_file_name(format!("{name}-remoto.git"))
}

/// Da al repo de práctica un remoto `origin` local (`bare`) con `main`
/// subida, si aún no tiene. Los repos de práctica de versiones anteriores
/// no lo tenían.
pub(crate) fn ensure_tutorial_remote(path: &Path, base: &GitCli) -> Result<(), String> {
    let err = |e: &dyn std::fmt::Display| e.to_string();
    let git = base.at(path.to_path_buf());
    if git.run(&["remote", "get-url", "origin"], None).is_ok() {
        return Ok(());
    }
    let remote = tutorial_remote_path(path);
    if !remote.join("HEAD").exists() {
        std::fs::create_dir_all(&remote).map_err(|e| err(&e))?;
        base.at(remote.clone())
            .run(&["init", "-q", "--bare", "--initial-branch=main"], None)
            .map_err(|e| err(&e))?;
    }
    let url = remote.to_string_lossy().into_owned();
    git.run(&["remote", "add", "origin", &url], None)
        .map_err(|e| err(&e))?;
    // Solo `main`: `practica` y las ramas propias se publican en el tutorial.
    // El remoto es de la app: si quedó uno de un repo de práctica anterior,
    // se sobrescribe.
    git.run(
        &[
            "push",
            "-q",
            "-u",
            "--force",
            "--no-verify",
            "origin",
            "main",
        ],
        None,
    )
    .map_err(|e| err(&e))?;
    Ok(())
}

/// Crea el repo de práctica en `path` con unos commits, una rama, un
/// cambio sin guardar para probar el stage y un remoto local.
pub(crate) fn create_tutorial_repo(path: &Path, base: &GitCli) -> Result<(), String> {
    let err = |e: &dyn std::fmt::Display| e.to_string();
    if path.join(".git").exists() {
        return ensure_tutorial_remote(path, base);
    }
    freekraken_git_cli::init(path, Some("main"), base).map_err(|e| err(&e))?;
    let git = base
        .at(path.to_path_buf())
        .with_env("GIT_AUTHOR_NAME", "FreeKraken")
        .with_env("GIT_AUTHOR_EMAIL", "tutorial@freekraken.invalid")
        .with_env("GIT_COMMITTER_NAME", "FreeKraken")
        .with_env("GIT_COMMITTER_EMAIL", "tutorial@freekraken.invalid");
    for (file, content, message) in tutorial_steps() {
        std::fs::write(path.join(file), content).map_err(|e| err(&e))?;
        git.run(&["add", file], None).map_err(|e| err(&e))?;
        git.run(&["commit", "-q", "--no-verify", "-m", &message], None)
            .map_err(|e| err(&e))?;
    }
    git.run(&["switch", "-q", "-c", "practica"], None)
        .map_err(|e| err(&e))?;
    std::fs::write(path.join("idea.txt"), t("tutorial.idea")).map_err(|e| err(&e))?;
    git.run(&["add", "idea.txt"], None).map_err(|e| err(&e))?;
    git.run(
        &[
            "commit",
            "-q",
            "--no-verify",
            "-m",
            &t("tutorial.commit_idea"),
        ],
        None,
    )
    .map_err(|e| err(&e))?;
    git.run(&["switch", "-q", "main"], None)
        .map_err(|e| err(&e))?;
    ensure_tutorial_remote(path, base)?;
    // Un cambio sin stagear para el primer commit propio.
    let notes = path.join("notas.txt");
    let mut text = std::fs::read_to_string(&notes).map_err(|e| err(&e))?;
    text.push_str(&t("tutorial.pending_line"));
    std::fs::write(notes, text).map_err(|e| err(&e))?;
    Ok(())
}

impl Workspace {
    /// Aplica y guarda un tema.
    pub(crate) fn choose_theme(
        &mut self,
        option: &ThemeOption,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match option {
            ThemeOption::Mode(choice) => {
                freekraken_ui::apply_theme(*choice, Some(window), cx);
                let choice = *choice;
                self.update_settings(cx, |s| {
                    s.appearance.theme = choice;
                    s.appearance.custom_theme = None;
                });
            }
            ThemeOption::Named(name) => {
                if freekraken_ui::apply_named_theme(name, Some(window), cx) {
                    let name = name.to_string();
                    self.update_settings(cx, |s| s.appearance.custom_theme = Some(name));
                }
            }
        }
        cx.notify();
    }

    fn current_theme(&self) -> ThemeOption {
        match &self.settings.appearance.custom_theme {
            Some(name) => ThemeOption::Named(name.clone().into()),
            None => ThemeOption::Mode(self.settings.appearance.theme),
        }
    }

    /// Diálogo para elegir el tema.
    pub fn open_theme_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let workspace = cx.entity().downgrade();
        let picker = cx.new(|_| ThemePicker { workspace });
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(t("theme.title"))
                .w(px(420.))
                .child(picker.clone())
        });
    }

    /// La bienvenida, si no se mostró antes.
    pub fn show_welcome_if_needed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.settings.general.onboarded {
            self.open_welcome(window, cx);
        }
    }

    /// Diálogo de bienvenida.
    pub fn open_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let git = self.base_git_cli();
        let name = git.global_config_get("user.name").unwrap_or_default();
        let email = git.global_config_get("user.email").unwrap_or_default();
        let workspace = cx.entity().downgrade();
        let form = cx.new(|cx| WelcomeForm::new(workspace, &name, &email, window, cx));
        self.update_settings(cx, |s| s.general.onboarded = true);
        window.open_dialog(cx, move |dialog, _, _| {
            let save = {
                let form = form.clone();
                Button::new("welcome-start")
                    .primary()
                    .label(t("welcome.start"))
                    .on_click(move |_, window, cx| {
                        form.update(cx, |form, cx| form.save_identity(window, cx));
                        window.close_dialog(cx);
                    })
            };
            dialog
                .title(t("welcome.title"))
                .w(px(560.))
                .child(form.clone())
                .footer(h_flex().w_full().justify_end().child(save))
        });
    }

    /// `git` con el entorno de la app, fuera de cualquier repo.
    pub(crate) fn base_git_cli(&self) -> GitCli {
        let home = directories::UserDirs::new()
            .map_or_else(std::env::temp_dir, |d| d.home_dir().to_path_buf());
        self.base_git(&home)
    }

    /// Crea (si hace falta) y abre el repo de práctica con el tutorial
    /// guiado.
    pub fn open_tutorial(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path: PathBuf = self.services.paths.data_dir.join("tutorial");
        match create_tutorial_repo(&path, &self.base_git_cli()) {
            Ok(()) => self.start_tutorial(path, window, cx),
            Err(err) => crate::view::notify_error(window, err, cx),
        }
    }
}

/// Lista de temas del diálogo.
struct ThemePicker {
    workspace: WeakEntity<Workspace>,
}

impl Render for ThemePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self
            .workspace
            .upgrade()
            .map(|ws| ws.read(cx).current_theme());
        let workspace = self.workspace.clone();
        v_flex()
            .gap_1()
            .children(
                theme_options(cx)
                    .into_iter()
                    .enumerate()
                    .map(|(ix, (option, label))| {
                        let workspace = workspace.clone();
                        let selected = current.as_ref() == Some(&option);
                        Button::new(("theme-option", ix))
                            .w_full()
                            .ghost()
                            .label(label)
                            .selected(selected)
                            .when(selected, |b| b.icon(Icon::new(IconName::Check)))
                            .on_click(move |_, window, cx| {
                                let option = option.clone();
                                let _ = workspace
                                    .update(cx, |ws, cx| ws.choose_theme(&option, window, cx));
                            })
                    }),
            )
            .child(
                div()
                    .pt_2()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("theme.custom_hint")),
            )
    }
}

/// Contenido de la bienvenida.
struct WelcomeForm {
    workspace: WeakEntity<Workspace>,
    name: Entity<InputState>,
    email: Entity<InputState>,
    had_identity: bool,
}

impl WelcomeForm {
    fn new(
        workspace: WeakEntity<Workspace>,
        name: &str,
        email: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input =
            |placeholder: &str, value: &str, window: &mut Window, cx: &mut Context<Self>| {
                let state = cx.new(|cx| InputState::new(window, cx).placeholder(t(placeholder)));
                let value = value.to_owned();
                state.update(cx, |input, cx| input.set_value(value, window, cx));
                state
            };
        Self {
            workspace,
            had_identity: !name.is_empty() && !email.is_empty(),
            name: input("welcome.name", name, window, cx),
            email: input("welcome.email", email, window, cx),
        }
    }

    /// Guarda la identidad global si cambió.
    fn save_identity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_owned();
        let email = self.email.read(cx).value().trim().to_owned();
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let git = workspace.read(cx).base_git_cli();
        for (key, value) in [("user.name", &name), ("user.email", &email)] {
            if value.is_empty() || git.global_config_get(key).as_deref() == Some(value.as_str()) {
                continue;
            }
            if let Err(err) = git.global_config_set(key, value) {
                crate::view::notify_error(window, err.to_string(), cx);
                return;
            }
        }
    }
}

impl Render for WelcomeForm {
    #[allow(clippy::too_many_lines, reason = "el formulario se monta de una vez")]
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let workspace = self.workspace.clone();
        let form = cx.entity().downgrade();
        let step = |icon: IconName, key: &str| {
            h_flex()
                .gap_2()
                .text_sm()
                .child(Icon::new(icon).small().text_color(theme.muted_foreground))
                .child(div().flex_1().whitespace_normal().child(t(key)))
        };
        let action =
            |id: &'static str,
             icon: IconName,
             key: &str,
             run: fn(&mut Workspace, &mut Window, &mut Context<Workspace>)| {
                let workspace = workspace.clone();
                let form = form.clone();
                div().debug_selector(move || id.into()).child(
                    Button::new(id)
                        .small()
                        .icon(Icon::new(icon))
                        .label(t(key))
                        .on_click(move |_, window, cx| {
                            // Lo escrito en nombre y correo no se pierde por
                            // ir a otra cosa desde la bienvenida.
                            let _ = form.update(cx, |form, cx| form.save_identity(window, cx));
                            window.close_dialog(cx);
                            let _ = workspace.update(cx, |ws, cx| run(ws, window, cx));
                        }),
                )
            };
        v_flex()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .whitespace_normal()
                    .child(t("welcome.intro")),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(step(IconName::FolderGit2, "welcome.step_open"))
                    .child(step(IconName::GitCommitHorizontal, "welcome.step_commit"))
                    .child(step(IconName::GitBranch, "welcome.step_branch"))
                    .child(step(IconName::Command, "welcome.step_palette")),
            )
            .child(
                div()
                    .pt_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if self.had_identity {
                        t("welcome.identity_ok")
                    } else {
                        t("welcome.identity_missing")
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .debug_selector(|| "welcome-name".into())
                            .child(Input::new(&self.name)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .debug_selector(|| "welcome-email".into())
                            .child(Input::new(&self.email)),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .whitespace_normal()
                    .child(t("welcome.accounts_hint")),
            )
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(action(
                        "welcome-accounts",
                        IconName::User,
                        "welcome.accounts",
                        Workspace::open_accounts,
                    ))
                    .child(action(
                        "welcome-tutorial",
                        IconName::Star,
                        "welcome.tutorial",
                        Workspace::open_tutorial,
                    ))
                    .child(action(
                        "welcome-clone",
                        IconName::Download,
                        "welcome.clone",
                        Workspace::open_clone_dialog,
                    ))
                    .child(action(
                        "welcome-theme",
                        IconName::Sun,
                        "welcome.theme",
                        Workspace::open_theme_picker,
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tutorial_repo_has_history_a_branch_and_a_pending_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tutorial");
        let base = GitCli::new(dir.path())
            .with_env("GIT_CONFIG_GLOBAL", "/dev/null")
            .with_env("GIT_CONFIG_NOSYSTEM", "1");
        create_tutorial_repo(&path, &base).unwrap();
        let git = base.at(path.clone());
        let log = git.run(&["log", "--oneline", "--all"], None).unwrap();
        assert_eq!(log.stdout.lines().count(), 3);
        let branches = git.run(&["branch", "--list"], None).unwrap();
        assert!(branches.stdout.contains("practica"));
        let status = git.run(&["status", "--porcelain"], None).unwrap();
        assert!(status.stdout.contains("notas.txt"));
        // Una segunda vez no rehace nada.
        create_tutorial_repo(&path, &base).unwrap();
    }
}

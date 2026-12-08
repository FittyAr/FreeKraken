//! Cambiar de perfil sin reiniciar, renombrarlo y darle avatar e identidad
//! de git propios.
//!
//! Cada perfil tiene su configuración, su base de datos (cuentas, repos
//! recientes, sesión) y su caché. Cambiar de perfil guarda la sesión del
//! actual y sustituye la vista raíz por otra creada con los servicios y las
//! preferencias del nuevo, en la misma ventana y el mismo proceso.
//!
//! La identidad de git del perfil vive en un archivo de configuración global
//! propio (`<config>/gitconfig`, activado con `GIT_CONFIG_GLOBAL`) que
//! incluye la configuración global del usuario. Lo que la app escriba con
//! `--global` mientras está activo queda en ese archivo, es decir, en el
//! perfil.

use std::path::{Path, PathBuf};

use std::rc::Rc;
use std::sync::Arc;

use freekraken_git_cli::GitCli;
use freekraken_i18n::{t, t_with};
use freekraken_settings::{AppPaths, ProfileSettings, Settings};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, Focusable as _, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, WeakEntity, Window, div, px,
};

use crate::{Services, Workspace};

/// Abre los servicios y las preferencias de un perfil (`None`: el
/// predeterminado). Lo aporta la app, que sabe crear la base de datos, el
/// registro de actividad y el resto.
pub type ProfileLoader =
    Arc<dyn Fn(Option<&str>) -> anyhow::Result<(Services, Settings)> + Send + Sync>;

/// Perfiles disponibles y el que está en uso.
#[derive(Clone)]
pub struct Profiles {
    /// Directorios del perfil predeterminado (los demás cuelgan de ellos).
    pub root: AppPaths,
    /// Perfil en uso (`None`: el predeterminado).
    pub current: Option<String>,
    pub load: ProfileLoader,
}

impl Profiles {
    /// Nombres de los perfiles creados, sin el predeterminado.
    pub fn names(&self) -> Vec<String> {
        freekraken_settings::list_profiles(&self.root)
    }
}

/// Variable de entorno que apunta git al archivo global del perfil.
pub(crate) const GLOBAL_CONFIG_ENV: &str = "GIT_CONFIG_GLOBAL";

/// Archivo global de git del perfil en `paths`.
pub(crate) fn profile_gitconfig(paths: &AppPaths) -> PathBuf {
    paths.config_dir.join("gitconfig")
}

/// Deja el archivo global de git del perfil al día con su identidad y
/// devuelve la ruta si existe (entonces hay que activarlo).
///
/// - Con identidad y sin archivo, lo crea incluyendo la configuración
///   global que git usaría (`previous_global` si ya había un
///   `GIT_CONFIG_GLOBAL`, o la de `home`).
/// - Con archivo, cambia solo `user.name` y `user.email` (o los quita si
///   ya no hay identidad), sin tocar lo demás que se haya escrito en él.
pub(crate) fn sync_profile_identity(
    paths: &AppPaths,
    profile: &ProfileSettings,
    base: &GitCli,
    home: &Path,
    previous_global: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    let file = profile_gitconfig(paths);
    let exists = file.exists();
    let name = file.to_string_lossy().into_owned();
    match profile.identity() {
        Some((user, email)) if !exists => {
            let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
            let previous = previous_global.filter(|p| *p != file.as_path());
            let includes = freekraken_settings::global_git_configs(home, xdg.as_deref(), previous);
            std::fs::create_dir_all(&paths.config_dir).map_err(|e| e.to_string())?;
            std::fs::write(
                &file,
                freekraken_settings::identity_gitconfig(user, email, &includes),
            )
            .map_err(|e| e.to_string())?;
        }
        Some((user, email)) => {
            for (key, value) in [("user.name", user), ("user.email", email)] {
                base.run(&["config", "--file", &name, key, value], None)
                    .map_err(|e| e.to_string())?;
            }
        }
        None if exists => {
            for key in ["user.name", "user.email"] {
                // Sin la clave, git sale con 5: no es un error.
                let _ = base.run(&["config", "--file", &name, "--unset-all", key], None);
            }
        }
        None => {}
    }
    Ok(file.exists().then_some(file))
}

/// Lo que el workspace pide a quien lo contiene.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceEvent {
    /// Cambiar al perfil indicado (`None`: el predeterminado).
    SwitchProfile(Option<String>),
}

impl EventEmitter<WorkspaceEvent> for Workspace {}

impl Workspace {
    /// Perfil en uso, si la app permite cambiarlo.
    pub fn current_profile(&self) -> Option<&str> {
        self.services
            .profiles
            .as_ref()
            .and_then(|p| p.current.as_deref())
    }

    /// Aplica la identidad de git del perfil a los servicios y a los repos
    /// abiertos (bloquea un momento: escribe un archivo pequeño).
    pub(crate) fn apply_profile_identity(&mut self, cx: &mut Context<Self>) {
        let base = self.base_git_cli();
        let home = directories::UserDirs::new()
            .map_or_else(std::env::temp_dir, |d| d.home_dir().to_path_buf());
        let previous = self
            .services
            .git_env
            .iter()
            .rev()
            .find(|(key, _)| key == GLOBAL_CONFIG_ENV)
            .map(|(_, value)| PathBuf::from(value))
            .or_else(|| std::env::var_os(GLOBAL_CONFIG_ENV).map(PathBuf::from));
        let file = match sync_profile_identity(
            &self.services.paths,
            &self.settings.profile,
            &base,
            &home,
            previous.as_deref(),
        ) {
            Ok(file) => file,
            Err(err) => {
                tracing::error!(target: freekraken_telemetry::ACTIVITY_TARGET, %err, "{}", t("profiles.identity_failed"));
                return;
            }
        };
        let Some(file) = file else { return };
        let value = file.to_string_lossy().into_owned();
        let already = self
            .services
            .git_env
            .iter()
            .any(|(key, v)| key == GLOBAL_CONFIG_ENV && *v == value);
        if already {
            return;
        }
        self.services
            .git_env
            .retain(|(key, _)| key != GLOBAL_CONFIG_ENV);
        self.services
            .git_env
            .push((GLOBAL_CONFIG_ENV.to_owned(), value.clone()));
        for tab in &self.tabs {
            let value = value.clone();
            tab.repo.update(cx, |repo, _| {
                repo.configure_git(|git| git.with_env(GLOBAL_CONFIG_ENV, value));
            });
        }
    }

    /// Nombre visible del perfil en uso.
    pub fn profile_label(&self) -> String {
        self.current_profile()
            .map_or_else(|| t("profiles.default"), str::to_owned)
    }

    /// Avatar del perfil en uso.
    pub fn profile_avatar(&self) -> String {
        freekraken_settings::profile_avatar(
            self.settings.profile.avatar.as_deref(),
            &self.profile_label(),
        )
    }

    /// Cambia el avatar y la identidad de git del perfil en uso.
    pub fn set_profile_settings(&mut self, profile: ProfileSettings, cx: &mut Context<Self>) {
        let clean =
            |value: Option<String>| value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
        let profile = ProfileSettings {
            avatar: clean(profile.avatar),
            git_name: clean(profile.git_name),
            git_email: clean(profile.git_email),
        };
        self.update_settings(cx, |s| s.profile = profile);
        self.apply_profile_identity(cx);
    }

    /// Renombra un perfil que no está en uso.
    pub fn rename_profile(&mut self, old: &str, new: &str) -> Result<String, String> {
        let Some(profiles) = &self.services.profiles else {
            return Err(t("profiles.rename_unavailable"));
        };
        if profiles.current.as_deref() == Some(old) {
            return Err(t("profiles.rename_current"));
        }
        freekraken_settings::rename_profile(&profiles.root, old, new)
            .map_err(|_| t("profiles.rename_failed"))
    }

    /// Pide el nombre nuevo de `old` y lo renombra.
    fn prompt_rename_profile(&mut self, old: String, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt_text(
            t_with("profiles.rename_title", &[("profile", &old)]),
            t("profiles.new_placeholder"),
            old.clone(),
            Rc::new(
                move |this, name, window, cx| match this.rename_profile(&old, &name) {
                    Ok(new) => tracing::info!(
                        target: freekraken_telemetry::ACTIVITY_TARGET,
                        "{}",
                        t_with("profiles.renamed", &[("old", &old), ("new", &new)])
                    ),
                    Err(err) => crate::view::notify_error(window, err, cx),
                },
            ),
            window,
            cx,
        );
    }

    /// Pide cambiar a `profile`: guarda antes la sesión de este perfil.
    pub fn switch_profile(&mut self, profile: Option<String>, cx: &mut Context<Self>) {
        let Some(profiles) = &self.services.profiles else {
            return;
        };
        if profiles.current == profile {
            return;
        }
        self.save_session_now();
        cx.emit(WorkspaceEvent::SwitchProfile(profile));
    }

    /// Diálogo para elegir o crear un perfil.
    pub fn open_profile_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.services.profiles.is_none() || window.root::<gpui::base::Root>().flatten().is_none()
        {
            return;
        }
        let workspace = cx.entity().downgrade();
        let picker = cx.new(|_| ProfilePicker { workspace });
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(t("profiles.title"))
                .w(px(420.))
                .child(picker.clone())
        });
    }

    /// Pide el nombre de un perfil nuevo y cambia a él.
    fn prompt_new_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt_text(
            t("profiles.new_title"),
            t("profiles.new_placeholder"),
            String::new(),
            Rc::new(|this, name, window, cx| {
                match freekraken_settings::validate_profile_name(&name) {
                    Ok(name) => this.switch_profile(Some(name), cx),
                    Err(_) => crate::view::notify_error(window, t("profiles.invalid"), cx),
                }
            }),
            window,
            cx,
        );
    }
}

/// Lista de perfiles del diálogo.
struct ProfilePicker {
    workspace: WeakEntity<Workspace>,
}

impl Render for ProfilePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(workspace) = self.workspace.upgrade() else {
            return v_flex();
        };
        let Some(profiles) = workspace.read(cx).services.profiles.clone() else {
            return v_flex();
        };
        let mut options: Vec<(Option<String>, String)> = vec![(None, t("profiles.default"))];
        options.extend(profiles.names().into_iter().map(|n| (Some(n.clone()), n)));
        let weak = self.workspace.clone();
        let theme = cx.theme().clone();
        let current_avatar = workspace.read(cx).profile_avatar();
        v_flex()
            .gap_1()
            .children(options.into_iter().enumerate().map(|(ix, (name, label))| {
                let selected = profiles.current == name;
                // Solo se conoce el avatar elegido del perfil en uso; los
                // demás muestran su inicial.
                let avatar = if selected {
                    current_avatar.clone()
                } else {
                    freekraken_settings::profile_avatar(None, &label)
                };
                let switch = {
                    let weak = weak.clone();
                    let name = name.clone();
                    Button::new(("profile-option", ix))
                        .flex_1()
                        .ghost()
                        .label(label.clone())
                        .selected(selected)
                        .when(selected, |b| b.icon(Icon::new(IconName::Check)))
                        .on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            let name = name.clone();
                            let _ = weak.update(cx, |ws, cx| ws.switch_profile(name, cx));
                        })
                };
                let renamable = name.is_some() && !selected;
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(avatar_badge(&avatar, &label, &theme))
                    .child(switch)
                    .when_some(name.filter(|_| renamable), |this, name| {
                        let weak = weak.clone();
                        this.child(
                            Button::new(("profile-rename", ix))
                                .ghost()
                                .small()
                                .icon(Icon::new(IconName::Pencil))
                                .hint(t("profiles.rename"))
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let name = name.clone();
                                    let _ = weak.update(cx, |ws, cx| {
                                        ws.prompt_rename_profile(name, window, cx);
                                    });
                                }),
                        )
                    })
            }))
            .child(
                Button::new("profile-edit")
                    .w_full()
                    .ghost()
                    .icon(Icon::new(IconName::User))
                    .label(t("profiles.edit_current"))
                    .on_click({
                        let weak = weak.clone();
                        move |_, window, cx| {
                            window.close_dialog(cx);
                            let _ = weak.update(cx, |ws, cx| {
                                if !ws.is_preferences_open() {
                                    ws.toggle_preferences(cx);
                                }
                            });
                        }
                    }),
            )
            .child(
                Button::new("profile-new")
                    .w_full()
                    .ghost()
                    .icon(Icon::new(IconName::Plus))
                    .label(t("profiles.new"))
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        let _ = weak.update(cx, |ws, cx| ws.prompt_new_profile(window, cx));
                    }),
            )
            .child(
                div()
                    .pt_2()
                    .text_xs()
                    .whitespace_normal()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("profiles.hint")),
            )
    }
}

/// Círculo con el avatar de un perfil, con el nombre como texto
/// accesible.
pub(crate) fn avatar_badge(
    avatar: &str,
    label: &str,
    theme: &gpui::component::theme::Theme,
) -> impl IntoElement {
    let _ = label;
    div()
        .flex_shrink_0()
        .size(px(24.))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.primary.opacity(0.18))
        .text_color(theme.primary)
        .text_xs()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(avatar.to_owned())
}

/// Vista raíz de la ventana: contiene el workspace del perfil en uso y lo
/// sustituye al cambiar de perfil.
pub struct ProfileHost {
    workspace: Entity<Workspace>,
    _subscription: Subscription,
}

impl ProfileHost {
    /// Crea el workspace con `services` y `settings`; `init` lo prepara
    /// (restaurar la sesión, abrir rutas…).
    pub fn new(
        mut services: Services,
        settings: Settings,
        init: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Las preguntas de credenciales llegan a la ventana, no al perfil:
        // las escucha el anfitrión y las pasa al workspace en uso.
        let askpass = services.askpass.take().and_then(|requests| requests.take());
        let workspace = cx.new(|cx| {
            let mut workspace = Workspace::new(services, settings, window, cx);
            init(&mut workspace, window, cx);
            workspace
        });
        if let Some(requests) = askpass {
            Self::listen_askpass(requests, window, cx);
        }
        let subscription = Self::subscribe(&workspace, window, cx);
        Self {
            workspace,
            _subscription: subscription,
        }
    }

    /// Workspace del perfil en uso.
    pub fn workspace(&self) -> &Entity<Workspace> {
        &self.workspace
    }

    fn subscribe(
        workspace: &Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(
            workspace,
            window,
            |this, _, event: &WorkspaceEvent, window, cx| match event {
                WorkspaceEvent::SwitchProfile(profile) => {
                    this.switch_to(profile.clone(), window, cx);
                }
            },
        )
    }

    fn listen_askpass(
        mut requests: futures::channel::mpsc::UnboundedReceiver<freekraken_askpass::Request>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(request) = requests.next().await {
                let shown = this.update_in(cx, |this, window, cx| {
                    this.workspace
                        .update(cx, |ws, cx| ws.show_askpass(request, window, cx));
                });
                if shown.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Sustituye el workspace por el de `profile`.
    pub fn switch_to(
        &mut self,
        profile: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profiles) = self.workspace.read(cx).services.profiles.clone() else {
            return;
        };
        // Lo no guardado en el editor se decide antes de cambiar.
        if self
            .workspace
            .update(cx, |ws, cx| ws.warn_unsaved_edits(window, cx))
        {
            return;
        }
        let (mut services, settings) = match (profiles.load)(profile.as_deref()) {
            Ok(loaded) => loaded,
            Err(err) => {
                let message = t_with("profiles.failed", &[("error", &err.to_string())]);
                crate::view::notify_error(window, message, cx);
                return;
            }
        };
        services.askpass = None;
        services.profiles = Some(Profiles {
            current: profile.clone(),
            ..profiles
        });
        // Tema e idioma del perfil nuevo.
        freekraken_i18n::init(settings.general.locale.as_deref());
        freekraken_ui::apply_appearance(
            settings.appearance.theme,
            settings.appearance.custom_theme.as_deref(),
            Some(window),
            cx,
        );
        freekraken_ui::set_notification_position(settings.appearance.notification_position, cx);
        services
            .crash_reports
            .set(settings.privacy.crash_reports.enabled);
        let workspace = cx.new(|cx| {
            let mut workspace = Workspace::new(services, settings, window, cx);
            workspace.restore_session(window, cx);
            workspace
        });
        let subscription = Self::subscribe(&workspace, window, cx);
        *self = Self {
            workspace,
            _subscription: subscription,
        };
        let focus = self.workspace.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        let name = profile.unwrap_or_else(|| t("profiles.default"));
        tracing::info!(
            target: freekraken_telemetry::ACTIVITY_TARGET,
            "{}",
            t_with("profiles.switched", &[("profile", &name)])
        );
        cx.notify();
    }
}

impl Render for ProfileHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.workspace.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// Con el archivo del perfil, git usa su identidad en vez de la global,
    /// sigue viendo el resto de la configuración global y la identidad de
    /// cada repo manda. Al cambiarla se conserva lo demás del archivo.
    #[test]
    fn the_profile_identity_replaces_the_global_one_but_not_the_local_one() {
        let dir = tempfile::tempdir().unwrap();
        let global = dir.path().join("global");
        std::fs::write(
            &global,
            "[user]\n\tname = Global\n\temail = g@example.invalid\n[alias]\n\tst = status\n",
        )
        .unwrap();
        let paths = AppPaths::under(&dir.path().join("app"));
        let repo = dir.path().join("repo");
        let base = GitCli::new(dir.path())
            .with_env("GIT_CONFIG_NOSYSTEM", "1")
            .with_env(GLOBAL_CONFIG_ENV, global.to_string_lossy().into_owned());
        freekraken_git_cli::init(&repo, Some("main"), &base).unwrap();
        let sync = |profile: &ProfileSettings| {
            sync_profile_identity(&paths, profile, &base, dir.path(), Some(&global)).unwrap()
        };

        // Sin identidad no hay archivo: se queda la configuración global.
        assert_eq!(sync(&ProfileSettings::default()), None);

        let mut profile = ProfileSettings {
            avatar: None,
            git_name: Some("Ana \"la\" de C:\\".into()),
            git_email: Some("ana@example.invalid".into()),
        };
        let file = sync(&profile).unwrap();
        let git = base
            .at(repo.clone())
            .with_env(GLOBAL_CONFIG_ENV, file.to_string_lossy().into_owned());
        let get = |key: &str| {
            git.run(&["config", key], None)
                .map_or_default(|out| out.stdout.trim().to_owned())
        };
        assert_eq!(get("user.name"), "Ana \"la\" de C:\\");
        assert_eq!(get("user.email"), "ana@example.invalid");
        assert_eq!(get("alias.st"), "status");

        // Lo que se escriba con `--global` queda en el perfil y se conserva.
        git.run(&["config", "--global", "core.autocrlf", "input"], None)
            .unwrap();
        profile.git_name = Some("Ana".into());
        sync(&profile);
        assert_eq!(get("user.name"), "Ana");
        assert_eq!(get("core.autocrlf"), "input");

        // La identidad del repo manda.
        git.run(&["config", "--local", "user.name", "Local"], None)
            .unwrap();
        assert_eq!(get("user.name"), "Local");
        git.run(&["config", "--local", "--unset", "user.name"], None)
            .unwrap();

        // Sin identidad, vuelve la global y el archivo sigue con lo suyo.
        assert_eq!(sync(&ProfileSettings::default()), Some(file));
        assert_eq!(get("user.name"), "Global");
        assert_eq!(get("core.autocrlf"), "input");
    }
}

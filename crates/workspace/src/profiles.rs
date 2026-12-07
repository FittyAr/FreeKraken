//! Cambiar de perfil sin reiniciar.
//!
//! Cada perfil tiene su configuración, su base de datos (cuentas, repos
//! recientes, sesión) y su caché. Cambiar de perfil guarda la sesión del
//! actual y sustituye la vista raíz por otra creada con los servicios y las
//! preferencias del nuevo, en la misma ventana y el mismo proceso.

use std::rc::Rc;
use std::sync::Arc;

use freekraken_i18n::{t, t_with};
use freekraken_settings::{AppPaths, Settings};
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{ActiveTheme as _, Icon, Selectable as _, WindowExt as _, v_flex};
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
        v_flex()
            .gap_1()
            .children(options.into_iter().enumerate().map(|(ix, (name, label))| {
                let weak = weak.clone();
                let selected = profiles.current == name;
                Button::new(("profile-option", ix))
                    .w_full()
                    .ghost()
                    .label(label)
                    .selected(selected)
                    .when(selected, |b| b.icon(Icon::new(IconName::Check)))
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        let name = name.clone();
                        let _ = weak.update(cx, |ws, cx| ws.switch_profile(name, cx));
                    })
            }))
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

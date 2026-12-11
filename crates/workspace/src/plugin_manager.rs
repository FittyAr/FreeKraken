//! Gestor de plugins: buscar en el registro, ver el detalle y los permisos,
//! instalar (confirmando los permisos), actualizar, activar o desactivar,
//! configurar y desinstalar. También los interruptores globales (plugins
//! activados, modo seguro, modo desarrollador).

use std::collections::HashMap;

use freekraken_i18n::{t, t_with};
use freekraken_plugins::{
    IndexEntry, Permission, PluginInfo, PluginStatus, RegistryClient, SettingDecl, SettingKind,
    SettingValue, Source, is_newer,
};
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::checkbox::Checkbox;
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::switch::Switch;
use gpui::component::tab::{Tab, TabBar};
use gpui::component::text::TextView;
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, Image, InteractiveElement as _, IntoElement,
    ObjectFit, ParentElement as _, PathPromptOptions, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Subscription, Task, WeakEntity,
    Window, div, img, px,
};

use crate::Workspace;
use crate::plugin_images::{PluginImages, local_images, remote_images};

/// Pestaña del gestor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Installed,
    Available,
}

/// Confirmación pendiente en el detalle.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Confirm {
    /// Instalar o actualizar `entry` aceptando estos permisos nuevos.
    Install(Box<IndexEntry>),
    Uninstall(String),
}

/// Contenido del diálogo.
pub(crate) struct PluginManagerView {
    workspace: WeakEntity<Workspace>,
    page: Page,
    search: Entity<InputState>,
    selected: Option<String>,
    confirm: Option<Confirm>,
    /// Instalación en curso (nombre del plugin).
    busy: Option<String>,
    /// Campos de texto de los ajustes del plugin elegido.
    setting_inputs: HashMap<String, Entity<InputState>>,
    /// Ayuda abierta en el detalle.
    show_help: bool,
    /// Icono y capturas ya cargados, por [`image_key`].
    images: HashMap<String, PluginImages>,
    /// Cargas de imágenes en curso, por [`image_key`].
    image_tasks: HashMap<String, Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// Clave de las imágenes de una versión de un plugin, instalada o del
/// registro.
fn image_key(installed: bool, name: &str, version: &str) -> String {
    let origin = if installed { "installed" } else { "registry" };
    format!("{origin}:{name}@{version}")
}

impl Workspace {
    /// Abre el gestor de plugins.
    pub(crate) fn open_plugin_manager(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.plugins.manager.is_none() || window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        if self.plugins.index.is_none() {
            self.refresh_plugin_registry(cx);
        }
        let workspace = cx.entity().downgrade();
        let view = cx.new(|cx| PluginManagerView::new(workspace, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(t("plugins.title"))
                .w(px(860.))
                .h(px(600.))
                .child(view.clone())
        });
    }
}

/// Texto de un permiso para el usuario.
fn permission_text(permission: &str) -> String {
    match permission.parse::<Permission>() {
        Ok(Permission::RepoRead) => t("plugins.perm_repo_read"),
        Ok(Permission::RepoWrite) => t("plugins.perm_repo_write"),
        Ok(Permission::Net(host)) => t_with("plugins.perm_net", &[("host", &host)]),
        Ok(Permission::Fs(path)) => t_with("plugins.perm_fs", &[("path", &path)]),
        Err(_) => permission.to_owned(),
    }
}

fn status_text(status: &PluginStatus) -> String {
    match status {
        PluginStatus::Running => t("plugins.status_running"),
        PluginStatus::Disabled => t("plugins.status_disabled"),
        PluginStatus::Failed(reason) => t_with("plugins.status_failed", &[("reason", reason)]),
        PluginStatus::Blocked(reason) => t_with("plugins.status_blocked", &[("reason", reason)]),
        PluginStatus::NeedsApproval(_) => t("plugins.status_needs_approval"),
        PluginStatus::Invalid(reason) => t_with("plugins.status_invalid", &[("reason", reason)]),
    }
}

impl PluginManagerView {
    fn new(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(t("plugins.search_placeholder")));
        let subscriptions = vec![cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })];
        let this = Self {
            workspace,
            page: Page::Installed,
            search,
            selected: None,
            confirm: None,
            busy: None,
            setting_inputs: HashMap::new(),
            show_help: false,
            images: HashMap::new(),
            image_tasks: HashMap::new(),
            _subscriptions: subscriptions,
        };
        // Se crea dentro de una actualización del `Workspace`, que todavía no
        // se puede leer: las imágenes se piden cuando esa termina.
        cx.defer_in(window, |this, _, cx| this.load_installed_images(cx));
        this
    }

    /// Lee en segundo plano el icono y las capturas de los plugins
    /// instalados que aún no se cargaron.
    fn load_installed_images(&mut self, cx: &mut Context<Self>) {
        for info in self.installed(cx) {
            let Some(manifest) = info.manifest else {
                continue;
            };
            let key = image_key(true, &info.name, &manifest.version);
            if self.images.contains_key(&key) || self.image_tasks.contains_key(&key) {
                continue;
            }
            let dir = info.dir;
            let task = cx
                .background_executor()
                .spawn(async move { local_images(&dir, &manifest) });
            self.spawn_image_load(key, task, cx);
        }
    }

    /// Descarga del registro el icono y las capturas de `entry`.
    fn load_registry_images(&mut self, entry: IndexEntry, cx: &mut Context<Self>) {
        let key = image_key(false, &entry.name, &entry.version);
        if self.images.contains_key(&key) || self.image_tasks.contains_key(&key) {
            return;
        }
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let (location, max_age) = {
            let settings = &workspace.read(cx).settings.plugins;
            (settings.registry.clone(), settings.registry_max_age_days)
        };
        let task = cx.background_executor().spawn(async move {
            RegistryClient::for_location(location.as_deref(), max_age)
                .and_then(|client| remote_images(&client, &entry))
                .unwrap_or_else(|err| {
                    tracing::debug!("imágenes del plugin {}: {err}", entry.name);
                    PluginImages::default()
                })
        });
        self.spawn_image_load(key, task, cx);
    }

    fn spawn_image_load(&mut self, key: String, task: Task<PluginImages>, cx: &mut Context<Self>) {
        let task = cx.spawn({
            let key = key.clone();
            async move |this, cx| {
                let images = task.await;
                let _ = this.update(cx, |this, cx| {
                    this.image_tasks.remove(&key);
                    this.images.insert(key, images);
                    cx.notify();
                });
            }
        });
        self.image_tasks.insert(key, task);
    }

    /// Clave de las imágenes del plugin elegido en la página actual.
    fn selected_image_key(&self, cx: &gpui::App) -> Option<String> {
        let name = self.selected.as_deref()?;
        let installed = self.page == Page::Installed;
        let version = if installed {
            let ws = self.workspace.upgrade()?;
            ws.read(cx)
                .plugins
                .manager
                .as_ref()?
                .info(name)?
                .manifest?
                .version
        } else {
            self.index_entry(name, cx)?.version
        };
        Some(image_key(installed, name, &version))
    }

    /// Icono de una fila o del detalle; el genérico si el plugin no tiene.
    fn icon_element(&self, key: Option<&str>, size: f32, cx: &gpui::App) -> AnyElement {
        match key.and_then(|key| self.images.get(key)?.icon.clone()) {
            Some(icon) => img(icon)
                .size(px(size))
                .flex_shrink_0()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => Icon::new(IconName::Puzzle)
                .size(px(size))
                .flex_shrink_0()
                .text_color(cx.theme().muted_foreground)
                .into_any_element(),
        }
    }

    /// Capturas del plugin elegido, en una fila con desplazamiento.
    fn render_screenshots(&self, key: &str, cx: &gpui::App) -> Option<AnyElement> {
        let images = self.images.get(key).filter(|i| !i.screenshots.is_empty())?;
        let border = cx.theme().border;
        let shot = |image: &std::sync::Arc<Image>| {
            img(image.clone())
                .h(px(180.))
                .max_w(px(320.))
                .flex_shrink_0()
                .rounded_md()
                .border_1()
                .border_color(border)
                .object_fit(ObjectFit::Contain)
        };
        Some(
            h_flex()
                .id("plugin-screenshots")
                .gap_2()
                .overflow_x_scroll()
                .children(images.screenshots.iter().map(shot))
                .into_any_element(),
        )
    }

    fn select(&mut self, name: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = name;
        self.confirm = None;
        self.show_help = false;
        self.setting_inputs.clear();
        let Some(name) = self.selected.clone() else {
            cx.notify();
            return;
        };
        if self.page == Page::Available {
            if let Some(entry) = self.index_entry(&name, cx) {
                self.load_registry_images(entry, cx);
            }
        } else {
            self.load_installed_images(cx);
        }
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let (decls, values) = {
            let ws = workspace.read(cx);
            let Some(manager) = &ws.plugins.manager else {
                return;
            };
            let decls = manager
                .info(&name)
                .and_then(|i| i.manifest)
                .map_or_default(|m| m.settings);
            (decls, manager.settings(&name))
        };
        for (key, decl) in decls {
            if matches!(
                decl.kind,
                SettingKind::String | SettingKind::Integer | SettingKind::Number
            ) {
                let value = values
                    .get(&key)
                    .map_or_default(freekraken_plugins::settings::display_value);
                let input = cx.new(|cx| {
                    let mut state = InputState::new(window, cx);
                    state.set_value(value, window, cx);
                    state
                });
                self.setting_inputs.insert(key, input);
            }
        }
        cx.notify();
    }

    /// Aplica `edit` al gestor y avisa si falla.
    fn with_manager(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut freekraken_plugins::PluginManager) -> freekraken_plugins::Result<()>,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let result = workspace.update(cx, |ws, cx| {
            cx.notify();
            let result = ws.plugins.manager.as_mut().map(edit);
            ws.plugins_changed(cx);
            result
        });
        if let Some(Err(err)) = result {
            crate::view::notify_error(window, err.to_string(), cx);
        }
        cx.notify();
    }

    fn installed(&self, cx: &gpui::App) -> Vec<PluginInfo> {
        let query = self.search.read(cx).value().to_lowercase();
        self.workspace
            .upgrade()
            .and_then(|ws| {
                ws.read(cx)
                    .plugins
                    .manager
                    .as_ref()
                    .map(freekraken_plugins::PluginManager::plugins)
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|p| {
                query.is_empty()
                    || p.name.to_lowercase().contains(&query)
                    || p.manifest
                        .as_ref()
                        .is_some_and(|m| m.description.to_lowercase().contains(&query))
            })
            .collect()
    }

    fn available(&self, cx: &gpui::App) -> Vec<IndexEntry> {
        let query = self.search.read(cx).value().to_string();
        self.workspace
            .upgrade()
            .and_then(|ws| ws.read(cx).plugins.index.clone())
            .map_or_default(|index| {
                index
                    .plugins
                    .into_values()
                    .filter(|e| e.matches(&query))
                    .collect()
            })
    }

    fn index_entry(&self, name: &str, cx: &gpui::App) -> Option<IndexEntry> {
        self.workspace
            .upgrade()?
            .read(cx)
            .plugins
            .index
            .as_ref()?
            .plugins
            .get(name)
            .cloned()
    }

    /// Pide confirmar los permisos antes de instalar o actualizar.
    fn ask_install(&mut self, entry: IndexEntry, window: &mut Window, cx: &mut Context<Self>) {
        let granted = self
            .workspace
            .upgrade()
            .and_then(|ws| {
                ws.read(cx)
                    .plugins
                    .manager
                    .as_ref()
                    .and_then(|m| m.info(&entry.name))
            })
            .map_or_default(|info| info.state.granted);
        let new_permissions: Vec<&String> = entry
            .permissions
            .iter()
            .filter(|p| !granted.contains(p))
            .collect();
        if new_permissions.is_empty() && !entry.requires_trust {
            self.install(entry, window, cx);
        } else {
            // La confirmación se muestra en el detalle de «Disponibles»,
            // también al actualizar desde «Instalados».
            self.page = Page::Available;
            self.selected = Some(entry.name.clone());
            self.confirm = Some(Confirm::Install(Box::new(entry)));
            cx.notify();
        }
    }

    /// Descarga, verifica e instala en segundo plano.
    fn install(&mut self, entry: IndexEntry, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let (location, max_age, blocklist, plugins_dir) = {
            let ws = workspace.read(cx);
            let Some(manager) = &ws.plugins.manager else {
                return;
            };
            (
                ws.settings.plugins.registry.clone(),
                ws.settings.plugins.registry_max_age_days,
                manager.blocklist().clone(),
                manager.plugins_dir().to_path_buf(),
            )
        };
        self.confirm = None;
        self.busy = Some(entry.name.clone());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let client = RegistryClient::for_location(location.as_deref(), max_age)?;
            freekraken_plugins::install::install_from_registry(
                &client,
                &entry,
                &blocklist,
                &plugins_dir,
            )
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = None;
                match result {
                    Ok(manifest) => {
                        let name = manifest.name.clone();
                        this.with_manager(window, cx, |m| {
                            m.installed(&manifest, Source::Registry, manifest.permissions.clone());
                            Ok(())
                        });
                        tracing::info!(
                            target: freekraken_telemetry::ACTIVITY_TARGET,
                            "{}",
                            t_with("plugins.installed", &[("plugin", &name)])
                        );
                        this.page = Page::Installed;
                        this.select(Some(name), window, cx);
                    }
                    Err(err) => {
                        let message =
                            t_with("plugins.install_failed", &[("error", &err.to_string())]);
                        crate::view::notify_error(window, message, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Instala la carpeta de un plugin en desarrollo (modo desarrollador).
    fn install_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plugins_dir) = self.workspace.upgrade().and_then(|ws| {
            ws.read(cx)
                .plugins
                .manager
                .as_ref()
                .map(|m| m.plugins_dir().to_path_buf())
        }) else {
            return;
        };
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(paths) = freekraken_ui::picked(paths, cx).await else {
                return;
            };
            let Some(source) = paths.into_iter().next() else {
                return;
            };
            let result = freekraken_plugins::install::install_local(&source, &plugins_dir);
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(manifest) => {
                    let name = manifest.name.clone();
                    this.with_manager(window, cx, |m| {
                        m.installed(&manifest, Source::Local, manifest.permissions.clone());
                        Ok(())
                    });
                    this.page = Page::Installed;
                    this.select(Some(name), window, cx);
                }
                Err(err) => {
                    let message = t_with("plugins.install_failed", &[("error", &err.to_string())]);
                    crate::view::notify_error(window, message, cx);
                }
            });
        })
        .detach();
    }

    fn update_global(
        &self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut freekraken_settings::Settings),
    ) {
        if let Some(workspace) = self.workspace.upgrade() {
            workspace.update(cx, |ws, cx| ws.update_settings(cx, edit));
        }
        cx.notify();
    }

    // ── Dibujo ─────────────────────────────────────────────────────────────

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (selected_bg, hover, muted) =
            (theme.list_active, theme.list_hover, theme.muted_foreground);
        let installed = self.page == Page::Installed;
        let rows: Vec<(String, String, String)> = match self.page {
            Page::Installed => self
                .installed(cx)
                .into_iter()
                .map(|p| {
                    let version = p.manifest.as_ref().map_or_default(|m| m.version.clone());
                    (p.name, version, status_text(&p.status))
                })
                .collect(),
            Page::Available => self
                .available(cx)
                .into_iter()
                .map(|e| (e.name.clone(), e.version.clone(), e.author.clone()))
                .collect(),
        };
        let empty = match self.page {
            Page::Installed => t("plugins.none_installed"),
            Page::Available => {
                let ws = self.workspace.upgrade();
                let state = ws.as_ref().map(|ws| &ws.read(cx).plugins);
                match state {
                    Some(s) if s.refreshing => t("plugins.registry_loading"),
                    Some(s) if s.registry_error.is_some() => t_with(
                        "plugins.registry_failed",
                        &[("error", s.registry_error.as_deref().unwrap_or_default())],
                    ),
                    _ => t("plugins.none_available"),
                }
            }
        };
        v_flex()
            .id("plugin-list")
            .w(px(240.))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(cx.theme().border)
            .when(rows.is_empty(), |this| {
                this.child(
                    div()
                        .p_2()
                        .text_xs()
                        .whitespace_normal()
                        .text_color(muted)
                        .child(empty),
                )
            })
            .children(
                rows.into_iter()
                    .enumerate()
                    .map(|(ix, (name, version, detail))| {
                        let selected = self.selected.as_deref() == Some(name.as_str());
                        let key = image_key(installed, &name, &version);
                        h_flex()
                            .id(("plugin-row", ix))
                            .gap_2()
                            .px_2()
                            .py_1()
                            .cursor_pointer()
                            .when(selected, |this| this.bg(selected_bg))
                            .hover(move |s| s.bg(hover))
                            .child(self.icon_element(Some(&key), 24., cx))
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .child(div().text_sm().truncate().child(name.clone()))
                                            .child(
                                                div().text_xs().text_color(muted).child(version),
                                            ),
                                    )
                                    .child(
                                        div().text_xs().text_color(muted).truncate().child(detail),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select(Some(name.clone()), window, cx);
                            }))
                    }),
            )
            .into_any_element()
    }

    fn render_permissions(
        permissions: &[String],
        requires_trust: bool,
        cx: &gpui::App,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(t("plugins.permissions")),
            )
            .when(permissions.is_empty(), |this| {
                this.child(div().text_sm().child(t("plugins.no_permissions")))
            })
            .children(permissions.iter().map(|p| {
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(Icon::new(IconName::ShieldCheck).xsmall())
                    .child(div().whitespace_normal().child(permission_text(p)))
            }))
            .when(requires_trust, |this| {
                this.child(
                    div()
                        .text_sm()
                        .whitespace_normal()
                        .text_color(cx.theme().warning)
                        .child(t("plugins.requires_trust")),
                )
            })
            .into_any_element()
    }

    fn render_setting(
        &self,
        plugin: &str,
        key: &str,
        decl: &SettingDecl,
        value: Option<&SettingValue>,
        label: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("plugin-setting-{key}"));
        let plugin = plugin.to_owned();
        let key = key.to_owned();
        match decl.kind {
            SettingKind::Bool => {
                let checked = value.and_then(SettingValue::as_bool).unwrap_or(false);
                Checkbox::new(id)
                    .label(label)
                    .checked(checked)
                    .on_click(cx.listener(move |this, checked: &bool, window, cx| {
                        let (plugin, key, value) =
                            (plugin.clone(), key.clone(), SettingValue::Boolean(*checked));
                        this.with_manager(window, cx, |m| m.set_setting(&plugin, &key, value));
                    }))
                    .into_any_element()
            }
            SettingKind::Choice => {
                let current = value.and_then(SettingValue::as_str).map(str::to_owned);
                v_flex()
                    .gap_1()
                    .child(div().text_xs().child(label))
                    .child(h_flex().flex_wrap().gap_1().children(
                        decl.options.iter().enumerate().map(|(ix, option)| {
                            let (plugin, key) = (plugin.clone(), key.clone());
                            let value = SettingValue::String(option.clone());
                            Button::new(SharedString::from(format!("{id}-{ix}")))
                                .xsmall()
                                .outline()
                                .label(option.clone())
                                .selected(current.as_deref() == Some(option))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let (plugin, key, value) =
                                        (plugin.clone(), key.clone(), value.clone());
                                    this.with_manager(window, cx, |m| {
                                        m.set_setting(&plugin, &key, value)
                                    });
                                }))
                        }),
                    ))
                    .into_any_element()
            }
            SettingKind::String | SettingKind::Integer | SettingKind::Number => {
                let Some(input) = self.setting_inputs.get(&key).cloned() else {
                    return div().into_any_element();
                };
                let decl = decl.clone();
                v_flex()
                    .gap_1()
                    .child(div().text_xs().child(label))
                    .child(
                        h_flex()
                            .gap_1()
                            .child(div().flex_1().child(Input::new(&input).small()))
                            .child(Button::new(id).small().label(t("plugins.save")).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    let text = input.read(cx).value().to_string();
                                    let Some(value) = decl.parse_input(&text) else {
                                        crate::view::notify_error(
                                            window,
                                            t("plugins.invalid_value"),
                                            cx,
                                        );
                                        return;
                                    };
                                    let (plugin, key) = (plugin.clone(), key.clone());
                                    this.with_manager(window, cx, |m| {
                                        m.set_setting(&plugin, &key, value)
                                    });
                                }),
                            )),
                    )
                    .into_any_element()
            }
        }
    }

    #[allow(clippy::too_many_lines, reason = "detalle declarativo de un plugin")]
    fn render_installed_detail(&self, info: &PluginInfo, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let name = info.name.clone();
        let Some(workspace) = self.workspace.upgrade() else {
            return div().into_any_element();
        };
        let (values, help, labels, description) = {
            let ws = workspace.read(cx);
            let Some(manager) = &ws.plugins.manager else {
                return div().into_any_element();
            };
            let labels: HashMap<String, String> = info.manifest.as_ref().map_or_default(|m| {
                m.settings
                    .iter()
                    .map(|(key, decl)| {
                        let label = decl.label.as_deref().unwrap_or(key);
                        (key.clone(), manager.label(&name, label))
                    })
                    .collect()
            });
            (
                manager.settings(&name),
                manager.help(&name),
                labels,
                manager.description(&name),
            )
        };
        let update = info.manifest.as_ref().and_then(|m| {
            let entry = self.index_entry(&name, cx)?;
            (info.state.source == Source::Registry && is_newer(&entry.version, &m.version))
                .then_some(entry)
        });
        let enabled = info.state.enabled;
        let confirm_uninstall = self.confirm == Some(Confirm::Uninstall(name.clone()));
        let mut detail = v_flex().gap_3();
        if let Some(m) = &info.manifest {
            detail = detail
                .child(
                    h_flex()
                        .gap_2()
                        .items_baseline()
                        .child(
                            div()
                                .text_lg()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(m.name.clone()),
                        )
                        .child(div().text_sm().text_color(muted).child(m.version.clone()))
                        .child(div().text_sm().text_color(muted).child(m.author.clone())),
                )
                .child(
                    div()
                        .text_sm()
                        .whitespace_normal()
                        .child(description.unwrap_or_else(|| m.description.clone())),
                )
                .child(div().text_xs().text_color(muted).child(t_with(
                    "plugins.license",
                    &[("license", m.license.as_deref().unwrap_or("—"))],
                )));
        }
        detail = detail.child(
            div()
                .text_sm()
                .whitespace_normal()
                .when(!matches!(info.status, PluginStatus::Running), |this| {
                    this.text_color(cx.theme().warning)
                })
                .child(status_text(&info.status)),
        );
        // Acciones.
        let mut actions = h_flex().flex_wrap().gap_2();
        {
            let name = name.clone();
            actions = actions.child(
                Button::new("plugin-toggle")
                    .small()
                    .label(if enabled {
                        t("plugins.disable")
                    } else {
                        t("plugins.enable")
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let name = name.clone();
                        this.with_manager(window, cx, |m| m.set_enabled(&name, !enabled));
                    })),
            );
        }
        if let PluginStatus::NeedsApproval(_) = &info.status {
            let name = name.clone();
            actions = actions.child(
                Button::new("plugin-approve")
                    .small()
                    .primary()
                    .label(t("plugins.approve"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let name = name.clone();
                        this.with_manager(window, cx, |m| m.approve(&name));
                    })),
            );
        }
        if let Some(entry) = update {
            let label = t_with("plugins.update_to", &[("version", &entry.version)]);
            actions = actions.child(
                Button::new("plugin-update")
                    .small()
                    .primary()
                    .label(label)
                    .disabled(self.busy.is_some())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.ask_install(entry.clone(), window, cx);
                    })),
            );
        }
        if help.is_some() {
            actions = actions.child(
                Button::new("plugin-help")
                    .small()
                    .ghost()
                    .label(t("plugins.help"))
                    .selected(self.show_help)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_help = !this.show_help;
                        cx.notify();
                    })),
            );
        }
        {
            let name = name.clone();
            actions = actions.child(
                Button::new("plugin-uninstall")
                    .small()
                    .danger()
                    .label(t("plugins.uninstall"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm = Some(Confirm::Uninstall(name.clone()));
                        cx.notify();
                    })),
            );
        }
        detail = detail.child(actions);
        if confirm_uninstall {
            let name = name.clone();
            detail = detail.child(
                h_flex()
                    .gap_2()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().danger)
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .whitespace_normal()
                            .child(t_with("plugins.uninstall_confirm", &[("plugin", &name)])),
                    )
                    .child(
                        Button::new("plugin-uninstall-yes")
                            .small()
                            .danger()
                            .label(t("plugins.uninstall"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let name = name.clone();
                                this.with_manager(window, cx, |m| m.uninstall(&name));
                                this.select(None, window, cx);
                            })),
                    )
                    .child(
                        Button::new("plugin-uninstall-no")
                            .small()
                            .ghost()
                            .label(t("plugins.cancel"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm = None;
                                cx.notify();
                            })),
                    ),
            );
        }
        if let (true, Some(help)) = (self.show_help, help) {
            detail = detail.child(
                div()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(TextView::markdown("plugin-help-text", help)),
            );
        }
        if let Some(m) = &info.manifest {
            detail = detail.child(Self::render_permissions(&m.permissions, false, cx));
            if m.requires_trust {
                let name = name.clone();
                let trusted = info.state.trusted;
                detail = detail.child(
                    v_flex()
                        .gap_1()
                        .child(
                            Switch::new("plugin-trusted")
                                .checked(trusted)
                                .label(t("plugins.trusted"))
                                .on_click(cx.listener(move |this, checked: &bool, window, cx| {
                                    let (name, checked) = (name.clone(), *checked);
                                    this.with_manager(window, cx, |m| {
                                        m.set_trusted(&name, checked)
                                    });
                                })),
                        )
                        .child(div().text_xs().whitespace_normal().text_color(muted).child(
                            t_with(
                                "plugins.trusted_hint",
                                &[("programs", &m.programs.join(", "))],
                            ),
                        )),
                );
            }
            if !m.settings.is_empty() {
                let mut settings = v_flex().gap_2().child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(t("plugins.settings")),
                );
                for (key, decl) in &m.settings {
                    let label = labels.get(key).cloned().unwrap_or_else(|| key.clone());
                    settings = settings.child(self.render_setting(
                        &name,
                        key,
                        decl,
                        values.get(key),
                        label,
                        cx,
                    ));
                }
                detail = detail.child(settings);
            }
        }
        detail.into_any_element()
    }

    #[allow(clippy::too_many_lines, reason = "detalle declarativo de un plugin")]
    fn render_available_detail(&self, entry: IndexEntry, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let locale = freekraken_i18n::locale();
        let installed = self.workspace.upgrade().and_then(|ws| {
            ws.read(cx)
                .plugins
                .manager
                .as_ref()
                .and_then(|m| m.info(&entry.name))
        });
        let installed_version = installed
            .as_ref()
            .and_then(|i| i.manifest.as_ref().map(|m| m.version.clone()));
        let confirming = matches!(&self.confirm, Some(Confirm::Install(e)) if e.name == entry.name);
        let busy = self.busy.as_deref() == Some(entry.name.as_str());
        let can_install = installed_version
            .as_deref()
            .is_none_or(|v| is_newer(&entry.version, v));
        let button_label = match (&installed_version, busy) {
            (_, true) => t("plugins.installing"),
            (Some(_), false) => t_with("plugins.update_to", &[("version", &entry.version)]),
            (None, false) => t("plugins.install"),
        };
        let mut detail = v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .items_baseline()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(entry.name.clone()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child(entry.version.clone()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child(entry.author.clone()),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .whitespace_normal()
                    .child(entry.description_for(&locale).to_owned()),
            )
            .child(div().text_xs().text_color(muted).child(t_with(
                "plugins.license",
                &[("license", entry.license.as_deref().unwrap_or("—"))],
            )))
            .when_some(entry.homepage.clone(), |this, homepage| {
                this.child(div().text_xs().text_color(cx.theme().link).child(homepage))
            })
            .child(Self::render_permissions(
                &entry.permissions,
                entry.requires_trust,
                cx,
            ));
        if let Some(version) = installed_version {
            detail = detail.child(div().text_xs().text_color(muted).child(t_with(
                "plugins.installed_version",
                &[("version", &version)],
            )));
        }
        if confirming {
            let entry = entry.clone();
            detail = detail.child(
                v_flex()
                    .gap_2()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().warning)
                    .child(div().text_sm().whitespace_normal().child(t_with(
                        "plugins.confirm_permissions",
                        &[("plugin", &entry.name)],
                    )))
                    .child(
                        h_flex()
                            .gap_2()
                            .justify_end()
                            .child(
                                Button::new("plugin-install-no")
                                    .small()
                                    .ghost()
                                    .label(t("plugins.cancel"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("plugin-install-yes")
                                    .small()
                                    .primary()
                                    .label(t("plugins.accept_install"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.install(entry.clone(), window, cx);
                                    })),
                            ),
                    ),
            );
        } else if can_install {
            detail = detail.child(
                h_flex().child(
                    Button::new("plugin-install")
                        .small()
                        .primary()
                        .icon(Icon::new(IconName::Download))
                        .label(button_label)
                        .disabled(self.busy.is_some())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.ask_install(entry.clone(), window, cx);
                        })),
                ),
            );
        }
        detail.into_any_element()
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let content = match (self.page, self.selected.clone()) {
            (_, None) => None,
            (Page::Installed, Some(name)) => self
                .workspace
                .upgrade()
                .and_then(|ws| {
                    ws.read(cx)
                        .plugins
                        .manager
                        .as_ref()
                        .and_then(|m| m.info(&name))
                })
                .map(|info| self.render_installed_detail(&info, cx)),
            (Page::Available, Some(name)) => self
                .index_entry(&name, cx)
                .map(|entry| self.render_available_detail(entry, cx)),
        };
        let key = self.selected_image_key(cx);
        let content = content.map(|content| {
            v_flex()
                .gap_3()
                .child(
                    h_flex()
                        .gap_3()
                        .items_start()
                        .child(self.icon_element(key.as_deref(), 48., cx))
                        .child(div().flex_1().min_w_0().child(content)),
                )
                .children(key.and_then(|key| self.render_screenshots(&key, cx)))
                .into_any_element()
        });
        div()
            .id("plugin-detail")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .p_3()
            .child(content.unwrap_or_else(|| {
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("plugins.select_hint"))
                    .into_any_element()
            }))
            .into_any_element()
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(settings) = self
            .workspace
            .upgrade()
            .map(|ws| ws.read(cx).settings.plugins.clone())
        else {
            return div().into_any_element();
        };
        h_flex()
            .gap_4()
            .flex_wrap()
            .pt_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                Switch::new("plugins-enabled")
                    .checked(settings.enabled)
                    .label(t("plugins.enabled"))
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        let checked = *checked;
                        this.update_global(cx, |s| s.plugins.enabled = checked);
                    })),
            )
            .child(
                Switch::new("plugins-safe-mode")
                    .checked(settings.safe_mode)
                    .label(t("plugins.safe_mode"))
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        let checked = *checked;
                        this.update_global(cx, |s| s.plugins.safe_mode = checked);
                    })),
            )
            .child(
                Switch::new("plugins-developer")
                    .checked(settings.developer_mode)
                    .label(t("plugins.developer_mode"))
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        let checked = *checked;
                        this.update_global(cx, |s| s.plugins.developer_mode = checked);
                    })),
            )
            .child(div().flex_1())
            .when(settings.developer_mode, |this| {
                this.child(
                    Button::new("plugins-install-folder")
                        .small()
                        .icon(Icon::new(IconName::FolderOpen))
                        .label(t("plugins.install_folder"))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.install_folder(window, cx)),
                        ),
                )
            })
            .child(
                Button::new("plugins-refresh")
                    .small()
                    .ghost()
                    .icon(Icon::new(IconName::RefreshCw))
                    .label(t("plugins.refresh"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(ws) = this.workspace.upgrade() {
                            ws.update(cx, super::view::Workspace::refresh_plugin_registry);
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }
}

impl Render for PluginManagerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page_ix = match self.page {
            Page::Installed => 0,
            Page::Available => 1,
        };
        v_flex()
            .size_full()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        TabBar::new("plugin-pages")
                            .segmented()
                            .small()
                            .selected_index(page_ix)
                            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                                this.page = if *ix == 0 {
                                    Page::Installed
                                } else {
                                    Page::Available
                                };
                                this.selected = None;
                                this.confirm = None;
                                cx.notify();
                            }))
                            .child(Tab::new().label(t("plugins.installed_tab")))
                            .child(Tab::new().label(t("plugins.available_tab"))),
                    )
                    .child(div().flex_1().child(Input::new(&self.search).small())),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(self.render_list(cx))
                    .child(self.render_detail(cx)),
            )
            .child(self.render_footer(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_versions_are_detected() {
        assert!(is_newer("1.2.0", "1.1.9"));
        assert!(!is_newer("1.0.0", "1.0.0"));
        assert!(!is_newer("nope", "1.0.0"));
    }
}

#[cfg(test)]
mod manager_tests {
    use freekraken_settings::Settings;
    use gpui::base::Root;
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::Services;

    /// El gestor se abre aunque el registro no esté disponible. Antes leía el
    /// `Workspace` mientras este lo creaba, y eso era un panic (en Windows,
    /// la app se cerraba).
    #[gpui::test]
    fn the_manager_opens_without_reading_the_busy_workspace(cx: &mut TestAppContext) {
        cx.update(|cx| {
            freekraken_ui::init(cx);
            crate::init(cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let mut services = Services::for_tests(dir.path()).unwrap();
        services.load_plugins = true;
        let mut settings = Settings::default();
        settings.plugins.enabled = true;
        settings.plugins.registry = Some(dir.path().join("registro").display().to_string());
        let mut workspace = None;
        let window = cx.add_window(|window, cx| {
            let ws = cx.new(|cx| Workspace::new(services, settings, window, cx));
            workspace = Some(ws.clone());
            Root::new(ws, window, cx)
        });
        let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
        cx.run_until_parked();
        let ws = workspace.unwrap();
        assert!(ws.read_with(cx, |ws, _| ws.plugins.manager.is_some()));

        ws.update_in(cx, Workspace::open_plugin_manager);
        cx.run_until_parked();
        assert!(
            cx.update(gpui::component::WindowExt::has_active_dialog),
            "el diálogo del gestor no se abrió"
        );
    }
}

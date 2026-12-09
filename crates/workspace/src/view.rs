//! Vista raíz.

use std::collections::HashSet;
use std::path::PathBuf;

use freekraken_db::activity::ActivityEntry;
use freekraken_graph_view::AvatarStore;
use freekraken_i18n::{t, t_with};
use freekraken_settings::{Appearance, AvatarStyle, FileWatcher, Settings};
use freekraken_telemetry::ACTIVITY_TARGET;
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{InputEvent, InputState};
use gpui::component::live_region::LiveRegion;
use gpui::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui::component::notification::Notification;
use gpui::component::status_bar::StatusBar;
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, TitleBar,
    WindowExt as _, h_flex, h_resizable, resizable_panel, v_flex, v_resizable,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, EntityId, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};

use crate::Services;
use crate::actions::{
    CONTEXT, Fetch, FocusFilter, NewBranch, PopStash, Pull, Push, QuickOpen, Redo, StashChanges,
    ToggleActivityLog, ToggleCommandPalette, ToggleFullscreen, ToggleLeftPanel, ToggleRightPanel,
    ToggleTheme, Undo, ZoomIn, ZoomOut, ZoomReset,
};
use crate::palette::PaletteMode;
use crate::services::AskpassRequests;
use crate::tabs::RepoTab;

const BASE_REM: f32 = 16.0;
const ZOOM_STEP: f32 = 0.1;
const ACTIVITY_LIMIT: i64 = 200;

/// Vista raíz de la ventana principal.
#[allow(
    clippy::struct_excessive_bools,
    reason = "estado independiente de cada panel"
)]
pub struct Workspace {
    pub(crate) services: Services,
    pub(crate) settings: Settings,
    left_open: bool,
    pub(crate) right_open: bool,
    activity_open: bool,
    pub(crate) home: crate::home::HomeState,
    pub(crate) palette: Option<crate::palette::Palette>,
    activity: Vec<ActivityEntry>,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) tabs: Vec<RepoTab>,
    pub(crate) active: Option<usize>,
    /// Secciones y carpetas plegadas del panel izquierdo.
    pub(crate) collapsed: HashSet<String>,
    /// Secciones ocultas y con alto fijo del panel izquierdo (LEFT-06).
    pub(crate) left_sections: crate::left_sections::SectionLayout,
    /// Sección del panel izquierdo que ocupa todo el panel.
    pub(crate) maximized_section: Option<String>,
    /// Cambio de alto en curso: sección, posición inicial y alto inicial.
    pub(crate) section_resize: Option<(&'static str, gpui::Pixels, f32)>,
    /// Commit cuyo mensaje largo se muestra entero en el detalle.
    pub(crate) expanded_body: Option<freekraken_git::Oid>,
    pub(crate) filter: Entity<InputState>,
    /// Repos cuya primera carga ya se anotó en el Activity Log.
    pub(crate) logged_loads: HashSet<EntityId>,
    /// Avatares compartidos por todas las pestañas.
    pub(crate) avatars: Entity<AvatarStore>,
    /// Suscripciones a los campos del diálogo de texto abierto.
    pub(crate) prompt_subscriptions: Vec<Subscription>,
    /// Credenciales de git recordadas en la sesión.
    pub(crate) credentials: crate::git_actions::GitCredentials,
    /// Bucle del fetch automático.
    pub(crate) auto_fetch_task: Option<gpui::Task<()>>,
    /// Último fetch de cada repo (manual o automático).
    pub(crate) last_fetch: std::collections::HashMap<EntityId, std::time::Instant>,
    /// Repos con un fetch automático en curso: sus fallos no se notifican.
    pub(crate) background_ops: HashSet<EntityId>,
    /// Clonado en curso.
    pub(crate) cloning: Option<crate::repo_tools::CloneJob>,
    /// Cuentas, PRs, issues y Launchpad.
    pub(crate) hosting: crate::hosting::HostingState,
    /// Reglas y emails para avisar antes del commit (COMMIT-09).
    pub(crate) commit_checks: crate::commit_rules::CommitChecks,
    /// Gestores de issues externos (Jira, Trello) de cada repo.
    pub(crate) trackers: crate::trackers::Trackers,
    /// Terminal integrada visible bajo el área central.
    pub(crate) terminal_open: bool,
    /// Vista de worktrees y agentes de código.
    pub(crate) agents: crate::agents::AgentsState,
    /// Hay una petición de IA en curso.
    pub(crate) ai_busy: bool,
    /// Número de la última petición de IA: al detenerla cambia y la
    /// respuesta que llegue después se descarta.
    pub(crate) ai_generation: u64,
    /// Propuestas de la IA abiertas para revisar.
    pub(crate) ai_reviews: crate::ai_review::AiReviews,
    /// Tutorial guiado en curso.
    pub(crate) tutorial: Option<crate::tutorial::Tutorial>,
    /// Acción en lote en curso sobre un grupo de repos y la última hecha.
    pub(crate) bulk: Option<crate::bulk::BulkJob>,
    pub(crate) last_bulk: Option<crate::bulk::BulkSummary>,
    /// Pantalla de preferencias abierta (con las apps detectadas al abrirla).
    pub(crate) preferences: Option<crate::preferences::DetectedApps>,
    /// Gitflow, sparse checkout y predicción de conflictos de cada repo.
    pub(crate) extras: std::collections::HashMap<EntityId, crate::flow::RepoExtras>,
    /// Plugins instalados y su registro.
    pub(crate) plugins: crate::plugins::PluginsState,
    /// Proxy, credenciales y entorno del shell para git.
    pub(crate) git_env: crate::git_env::GitEnvState,
    /// Estado de la tercera tanda de la Fase 2 (selección múltiple, vista
    /// en árbol, corrector, stashes ocultos…).
    pub(crate) daily: crate::daily::DailyState,
    /// Enlaces `freekraken://open` con rama, PR o archivo que esperan a que
    /// su repo termine de cargar.
    pub(crate) pending_links: Vec<(PathBuf, freekraken_launcher::LinkTarget)>,
    /// Versión que el actualizador instaló y espera un reinicio.
    pub(crate) installed_update: Option<String>,
    _settings_watcher: Option<FileWatcher>,
    /// Vigila `keymap.toml`.
    pub(crate) keymap_watcher: Option<FileWatcher>,
    /// Idioma de los placeholders de los campos.
    placeholder_locale: String,
    _subscriptions: Vec<Subscription>,
}

#[allow(
    clippy::unused_self,
    reason = "los métodos render_* se mantienen como métodos para acceder al estado en fases siguientes"
)]
impl Workspace {
    #[allow(
        clippy::too_many_lines,
        reason = "inicializa el estado de todas las partes de la ventana"
    )]
    pub fn new(
        services: Services,
        settings: Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let watcher = Self::watch_settings(&services, cx);
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(t("left.filter")));
        let subscriptions = vec![
            cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            // Si lo enfocado desaparece (un diálogo cerrado, un panel que se
            // oculta), el foco vuelve al workspace: sin él, los atajos salen
            // de la raíz de la ventana y no llegan a ningún manejador. Se
            // espera a que el diálogo termine de cerrarse, porque él mismo
            // devuelve el foco a lo que lo tenía antes.
            cx.on_focus_lost(window, |_, window, cx| {
                cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(400))
                        .await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        if window.focused(cx).is_none() {
                            window.focus(&this.focus_handle, cx);
                        }
                    });
                })
                .detach();
            }),
            // Al volver a la ventana se refresca el status (PLAN §4.3).
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active()
                    && let Some(tab) = this.active_tab()
                {
                    tab.repo
                        .update(cx, freekraken_repo_state::Repository::refresh_status);
                }
            }),
        ];
        let home = crate::home::HomeState::new(window, cx);
        let avatars = cx.new(|_| {
            AvatarStore::new(
                services.paths.avatars_dir(),
                settings.appearance.avatars == AvatarStyle::Avatar,
                settings.privacy.remote_avatars,
            )
        });
        let mut this = Self {
            services,
            settings,
            avatars,
            prompt_subscriptions: Vec::new(),
            credentials: crate::git_actions::GitCredentials::default(),
            auto_fetch_task: None,
            last_fetch: std::collections::HashMap::new(),
            background_ops: HashSet::new(),
            cloning: None,
            hosting: crate::hosting::HostingState::default(),
            commit_checks: crate::commit_rules::CommitChecks::default(),
            trackers: crate::trackers::Trackers::default(),
            terminal_open: false,
            agents: crate::agents::AgentsState::default(),
            ai_busy: false,
            ai_generation: 0,
            ai_reviews: crate::ai_review::AiReviews::default(),
            tutorial: None,
            preferences: None,
            extras: std::collections::HashMap::new(),
            plugins: crate::plugins::PluginsState::default(),
            git_env: crate::git_env::GitEnvState::default(),
            daily: crate::daily::DailyState::default(),
            bulk: None,
            last_bulk: None,
            left_open: true,
            right_open: true,
            activity_open: false,
            home,
            palette: None,
            activity: Vec::new(),
            focus_handle,
            tabs: Vec::new(),
            active: None,
            collapsed: HashSet::from(["section:tags".to_owned()]),
            left_sections: crate::left_sections::SectionLayout::default(),
            maximized_section: None,
            section_resize: None,
            expanded_body: None,
            filter,
            logged_loads: HashSet::new(),
            pending_links: Vec::new(),
            installed_update: None,
            _settings_watcher: watcher,
            keymap_watcher: None,
            placeholder_locale: freekraken_i18n::locale(),
            _subscriptions: subscriptions,
        };
        Self::intercept_window_close(window, cx);
        this.init_launchpad(window, cx);
        this.apply_profile_identity(cx);
        this.init_keymap(window, cx);
        this.init_git_env(cx);
        this.init_daily(cx);
        this.check_git_installed(window, cx);
        this.reload_repos(cx);
        this.left_sections = crate::left_sections::SectionLayout::load(&this.services.db);
        this.load_accounts();
        if this.services.watch_files {
            this.start_auto_fetch(cx);
        }
        this.start_plugins(window, cx);
        if let Some(requests) = this
            .services
            .askpass
            .as_ref()
            .and_then(AskpassRequests::take)
        {
            this.listen_askpass(requests, window, cx);
        }
        if let Some(clicks) = this
            .services
            .notice_clicks
            .as_ref()
            .and_then(crate::services::NoticeClicks::take)
        {
            Self::listen_notice_clicks(clicks, window, cx);
        }
        if let Some(events) = this.services.update_events.clone() {
            Self::listen_updates(events, window, cx);
        }
        this
    }

    /// Repos abiertos, en el orden de las pestañas.
    pub fn open_repo_paths(&self, cx: &App) -> Vec<PathBuf> {
        self.tabs
            .iter()
            .map(|tab| tab.repo.read(cx).path().to_path_buf())
            .collect()
    }

    pub fn active_index(&self) -> Option<usize> {
        self.active
    }

    /// Repo de la pestaña activa.
    pub fn active_repo(&self) -> Option<Entity<freekraken_repo_state::Repository>> {
        self.active_tab().map(|tab| tab.repo.clone())
    }

    /// Herramienta de conflictos de la pestaña activa.
    pub fn active_conflict_view(&self) -> Option<Entity<freekraken_diff_view::ConflictView>> {
        self.active_tab().map(|tab| tab.conflict.clone())
    }

    pub fn active_graph(&self) -> Option<Entity<freekraken_graph_view::GraphView>> {
        self.active_tab().map(|tab| tab.graph.clone())
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn is_left_open(&self) -> bool {
        self.left_open
    }

    pub fn is_right_open(&self) -> bool {
        self.right_open
    }

    pub fn is_activity_open(&self) -> bool {
        self.activity_open
    }

    /// Recarga en caliente: el watcher corre en otro hilo y envía las
    /// preferencias nuevas al hilo de la UI por un canal.
    fn watch_settings(services: &Services, cx: &mut Context<Self>) -> Option<FileWatcher> {
        if !services.watch_files {
            return None;
        }
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let watcher = FileWatcher::spawn(&services.paths.settings_file(), move |path| {
            match freekraken_settings::load(path) {
                Ok(settings) => {
                    let _ = tx.unbounded_send(settings);
                }
                Err(err) => tracing::warn!(%err, "configuración inválida; se mantiene la anterior"),
            }
        });
        match watcher {
            Ok(watcher) => {
                cx.spawn(async move |this, cx| {
                    use futures::StreamExt as _;
                    while let Some(settings) = rx.next().await {
                        let updated = this.update(cx, |this, cx| this.apply_settings(settings, cx));
                        if updated.is_err() {
                            break;
                        }
                    }
                })
                .detach();
                Some(watcher)
            }
            Err(err) => {
                tracing::warn!(%err, "sin recarga en caliente de preferencias");
                None
            }
        }
    }

    fn apply_settings(&mut self, settings: Settings, cx: &mut Context<Self>) {
        if settings == self.settings {
            return;
        }
        self.apply_changes(settings, cx);
        tracing::info!(target: ACTIVITY_TARGET, "{}", t("activity.settings_reloaded"));
        cx.refresh_windows();
    }

    /// Aplica a la vista lo que cambia entre las preferencias actuales y
    /// `settings` (tema, idioma, grafo, diff…) y las adopta.
    fn apply_changes(&mut self, settings: Settings, cx: &mut Context<Self>) {
        if settings.appearance.theme != self.settings.appearance.theme
            || settings.appearance.custom_theme != self.settings.appearance.custom_theme
        {
            freekraken_ui::apply_appearance(
                settings.appearance.theme,
                settings.appearance.custom_theme.as_deref(),
                None,
                cx,
            );
        }
        freekraken_ui::set_notification_position(settings.appearance.notification_position, cx);
        if settings.general.locale != self.settings.general.locale {
            freekraken_i18n::init(settings.general.locale.as_deref());
        }
        self.services
            .usage
            .set_enabled(settings.privacy.telemetry.enabled);
        self.services
            .crash_reports
            .set(settings.privacy.crash_reports.enabled);
        if settings.general.initial_graph_commits != self.settings.general.initial_graph_commits {
            let limit = settings.general.initial_graph_commits as usize;
            for tab in &self.tabs {
                tab.repo
                    .update(cx, |repo, cx| repo.set_commit_limit(limit, cx));
            }
        }
        if settings.appearance.density != self.settings.appearance.density {
            let height = freekraken_ui::row_height(settings.appearance.density);
            for tab in &self.tabs {
                tab.graph
                    .update(cx, |graph, cx| graph.set_row_height(height, cx));
            }
        }
        self.avatars.update(cx, |store, cx| {
            store.configure(
                settings.appearance.avatars == AvatarStyle::Avatar,
                settings.privacy.remote_avatars,
                cx,
            );
        });
        if settings.graph != self.settings.graph {
            for tab in &self.tabs {
                let graph = settings.graph.clone();
                tab.graph
                    .update(cx, |view, cx| view.set_settings(graph, cx));
            }
        }
        if settings.diff != self.settings.diff {
            for tab in &self.tabs {
                let diff = settings.diff.clone();
                tab.diff
                    .update(cx, |view, cx| view.set_settings(diff.clone(), cx));
                tab.history
                    .update(cx, |view, cx| view.set_settings(diff.clone(), cx));
                if let Some(jj) = &tab.jj.view {
                    jj.update(cx, |view, cx| view.set_diff_settings(diff, cx));
                }
            }
        }
        let profile_changed = settings.profile != self.settings.profile;
        let git_changed = settings.git != self.settings.git;
        let want_shell = settings.git.login_shell_env && !self.settings.git.login_shell_env;
        if settings.plugins != self.settings.plugins
            || settings.general.locale != self.settings.general.locale
        {
            self.plugins_settings_changed(&settings, cx);
        }
        self.settings = settings;
        if profile_changed {
            self.apply_profile_identity(cx);
        }
        if want_shell {
            self.init_git_env(cx);
        } else if git_changed {
            self.apply_git_env(cx);
        }
        if git_changed {
            // Idiomas del corrector o el propio corrector: se recarga ya.
            self.ensure_speller(cx);
        }
        cx.notify();
    }

    /// Cambia las preferencias desde la UI y las guarda en segundo plano.
    pub(crate) fn update_settings(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Settings),
    ) {
        let mut next = self.settings.clone();
        edit(&mut next);
        self.apply_changes(next, cx);
        let path = self.services.paths.settings_file();
        let snapshot = self.settings.clone();
        cx.background_executor()
            .spawn(async move {
                if let Err(err) = freekraken_settings::save(&path, &snapshot) {
                    tracing::error!(target: ACTIVITY_TARGET, %err, "{}", t("activity.settings_error"));
                }
            })
            .detach();
        cx.notify();
    }

    fn reload_activity(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db.clone();
        let task = cx
            .background_executor()
            .spawn(async move { freekraken_db::activity::latest_all(&db, ACTIVITY_LIMIT) });
        cx.spawn(async move |this, cx| {
            let entries = task.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.activity = entries;
                cx.notify();
            });
        })
        .detach();
    }

    fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        let zoom = Appearance {
            zoom,
            ..self.settings.appearance.clone()
        }
        .clamped_zoom();
        let zoom = (zoom * 10.0).round() / 10.0;
        self.update_settings(cx, |s| s.appearance.zoom = zoom);
    }

    fn decide_consent(&mut self, accepted: bool, cx: &mut Context<Self>) {
        let now = jiff::Timestamp::now();
        self.services.usage.set_enabled(accepted);
        self.services.crash_reports.set(accepted);
        self.update_settings(cx, |s| {
            s.privacy.telemetry.decide(accepted, now);
            s.privacy.crash_reports.decide(accepted, now);
        });
    }

    // ── Acciones ─────────────────────────────────────────────────────────

    fn on_toggle_left(&mut self, _: &ToggleLeftPanel, _: &mut Window, cx: &mut Context<Self>) {
        self.left_open = !self.left_open;
        cx.notify();
    }

    fn on_toggle_right(&mut self, _: &ToggleRightPanel, _: &mut Window, cx: &mut Context<Self>) {
        self.right_open = !self.right_open;
        cx.notify();
    }

    fn on_toggle_activity(
        &mut self,
        _: &ToggleActivityLog,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activity_open = !self.activity_open;
        if self.activity_open {
            self.reload_activity(cx);
        }
        cx.notify();
    }

    fn on_toggle_theme(&mut self, _: &ToggleTheme, window: &mut Window, cx: &mut Context<Self>) {
        let choice = freekraken_ui::toggle_theme(Some(window), cx);
        self.update_settings(cx, |s| {
            s.appearance.theme = choice;
            s.appearance.custom_theme = None;
        });
    }

    fn on_fullscreen(&mut self, _: &ToggleFullscreen, window: &mut Window, _: &mut Context<Self>) {
        window.toggle_fullscreen();
    }

    fn on_zoom_in(&mut self, _: &ZoomIn, _: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(self.settings.appearance.clamped_zoom() + ZOOM_STEP, cx);
    }

    fn on_zoom_out(&mut self, _: &ZoomOut, _: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(self.settings.appearance.clamped_zoom() - ZOOM_STEP, cx);
    }

    fn on_zoom_reset(&mut self, _: &ZoomReset, _: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(1.0, cx);
    }

    /// Abre el panel izquierdo si estaba cerrado.
    pub(crate) fn open_left_panel(&mut self, cx: &mut Context<Self>) {
        self.left_open = true;
        cx.notify();
    }

    /// Ctrl+K: muestra los cambios sin commitear y lleva el foco al resumen
    /// del mensaje.
    fn focus_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.home.open = false;
        let Some(tab) = self.active_tab() else { return };
        let summary = tab.commit.summary.read(cx).focus_handle(cx);
        tab.repo.update(cx, |repo, cx| {
            if repo.selected() != Some(freekraken_repo_state::NodeId::Wip) {
                repo.select(freekraken_repo_state::NodeId::Wip, cx);
            }
        });
        self.right_open = true;
        window.focus(&summary, cx);
        cx.notify();
    }

    fn on_focus_filter(&mut self, _: &FocusFilter, window: &mut Window, cx: &mut Context<Self>) {
        self.left_open = true;
        let handle = self.filter.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    // ── Render ───────────────────────────────────────────────────────────

    #[allow(
        clippy::too_many_lines,
        reason = "render declarativo de la barra de pestañas"
    )]
    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme_icon = if cx.theme().is_dark() {
            IconName::Sun
        } else {
            IconName::Moon
        };
        let view = cx.entity();
        let titles = self.tab_titles(cx);
        // Worktrees de un mismo repo: borde inferior común con un color por
        // grupo y separación con el resto.
        let groups: Vec<Option<(usize, bool)>> = (0..self.tabs.len())
            .map(|ix| {
                let group = self.tab_group(ix, cx);
                (group.len() > 1).then(|| {
                    let first = group[0];
                    (first, group.last() == Some(&ix))
                })
            })
            .collect();
        let tabs = self.tabs.iter().enumerate().map(|(ix, tab)| {
            let tab_path = tab.repo.read(cx).path().to_path_buf();
            let info = tab.repo.read(cx).reader().info();
            let is_worktree = info.git_dir != info.common_dir;
            let shallow = self.is_shallow(ix);
            let group = groups[ix];
            let group_size = self.tab_group(ix, cx).len();
            let active = self.active == Some(ix) && !self.home.open;
            let title = titles[ix].clone();
            let path: SharedString = tab.repo.read(cx).path().display().to_string().into();
            h_flex()
                .id(("repo-tab", ix))
                // En Windows la barra de título responde como zona de
                // arrastre del sistema salvo donde algo la tapa: sin esto, el
                // clic movería la ventana en vez de activar la pestaña.
                .occlude()
                .h(px(28.))
                .pl_3()
                .pr_1()
                .gap_1()
                .rounded_t(px(6.))
                .text_sm()
                .cursor_pointer()
                .when(active, |this| {
                    this.bg(cx.theme().background)
                        .text_color(cx.theme().foreground)
                })
                .when(!active, |this| {
                    this.text_color(cx.theme().muted_foreground)
                        .hover(|s| s.bg(cx.theme().list_hover))
                })
                .tooltip(move |window, cx| {
                    gpui::component::tooltip::Tooltip::new(path.clone()).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.activate_tab(ix, window, cx);
                }))
                .on_drag(
                    DraggedTab {
                        ix,
                        title: title.clone().into(),
                    },
                    |tab, _, _, cx| cx.new(|_| tab.clone()),
                )
                .drag_over::<DraggedTab>(|style, _, _, cx| {
                    style
                        .bg(cx.theme().list_hover)
                        .border_b_2()
                        .border_color(cx.theme().primary)
                })
                .on_drop(cx.listener(move |this, dragged: &DraggedTab, window, cx| {
                    this.move_tab(dragged.ix, ix, window, cx);
                }))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, window, cx| this.close_tab(ix, window, cx)),
                )
                .when_some(group, |this, (first, last)| {
                    this.border_b_2()
                        .border_color(freekraken_ui::lane_color(first, cx.theme().is_dark()))
                        .when(last, gpui::Styled::mr_2)
                })
                .child(
                    Icon::new(if is_worktree {
                        IconName::GitBranch
                    } else {
                        IconName::FolderGit2
                    })
                    .xsmall(),
                )
                .child(div().max_w(px(180.)).truncate().child(title))
                // Clon superficial: la historia está incompleta (REPO-18).
                .when(shallow, |this| {
                    this.child(
                        div()
                            .id(("shallow-tab", ix))
                            .tooltip(|window, cx| {
                                gpui::component::tooltip::Tooltip::new(t("tabs.shallow"))
                                    .build(window, cx)
                            })
                            .child(
                                Icon::new(IconName::Layers)
                                    .xsmall()
                                    .text_color(cx.theme().warning),
                            ),
                    )
                })
                .child(
                    Button::new(("close-tab", ix))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::X))
                        .hint(t("tabs.close"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_tab(ix, window, cx);
                        })),
                )
                .context_menu(tab_menu(view.clone(), ix, tab_path.clone(), group_size))
        });
        let workspace = cx.weak_entity();
        TitleBar::new()
            // Linux: el botón de cerrar lo dibuja la app.
            .on_close_window(move |_, window, cx| {
                if workspace
                    .update(cx, |this, cx| this.close_window(window, cx))
                    .is_err()
                {
                    window.remove_window();
                }
            })
            .child(
                h_flex()
                    .id("title-bar-content")
                    .w_full()
                    .pr_2()
                    .gap_2()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap_1()
                            .min_w_0()
                            // El menú de la app (TAB-07).
                            .child(
                                div().occlude().flex_shrink_0().child(
                                    crate::app_menu::menu_button(self.active_tab().is_some()),
                                ),
                            )
                            .child(
                                div().occlude().child(
                                    Button::new("tab-launchpad")
                                        .ghost()
                                        .xsmall()
                                        .icon(Icon::new(IconName::Inbox))
                                        .label(t("tabs.launchpad"))
                                        .selected(self.hosting.launchpad.open)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.toggle_launchpad(cx);
                                        })),
                                ),
                            )
                            .children(tabs)
                            .when(self.home.open && !self.tabs.is_empty(), |this| {
                                this.child(
                                    h_flex()
                                        .id("home-tab")
                                        .h(px(28.))
                                        .px_3()
                                        .gap_1()
                                        .rounded_t(px(6.))
                                        .text_sm()
                                        .bg(cx.theme().background)
                                        .text_color(cx.theme().foreground)
                                        .child(Icon::new(IconName::House).xsmall())
                                        .child(t("tabs.home")),
                                )
                            })
                            .child(
                                div().occlude().child(
                                    Button::new("tab-new")
                                        .ghost()
                                        .xsmall()
                                        .icon(Icon::new(IconName::Plus))
                                        .hint(t("tabs.new_tab"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.show_home(window, cx);
                                        })),
                                ),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .flex_shrink_0()
                            // Solo botones: no es zona de arrastre (ver las pestañas).
                            .occlude()
                            .when(self.services.profiles.is_some(), |this| {
                                // El perfil en uso, con su avatar: abre el
                                // selector de perfiles.
                                this.child(
                                    Button::new("profile-switcher")
                                        .ghost()
                                        .xsmall()
                                        .label(self.profile_avatar())
                                        .hint(t_with(
                                            "profiles.current_hint",
                                            &[("profile", &self.profile_label())],
                                        ))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_profile_picker(window, cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("toggle-theme")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(theme_icon))
                                    .hint(t("toolbar.toggle_theme"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.on_toggle_theme(&ToggleTheme, window, cx);
                                    })),
                            ),
                    ),
            )
    }

    /// Migas «repo › rama» de la barra (CMD-02, BR-11): el repo abre el
    /// selector de repos (Ctrl+Mayús+O) y la rama, el de ramas.
    /// Devuelve también el ancho estimado de sus textos (ver
    /// [`toolbar_needs_compact`]).
    fn render_breadcrumb(&self, cx: &mut Context<Self>) -> Option<(AnyElement, f32)> {
        // Los botones de la ruta no recortan su texto: un nombre largo de repo,
        // worktree o rama se acorta aquí.
        let ix = self.active?;
        let tab = self.tabs.get(ix)?;
        let title = self.tab_titles(cx).into_iter().nth(ix)?;
        let snapshot = tab.repo.read(cx).snapshot().cloned();
        let branch = snapshot.as_ref().map(|s| match &s.refs.head {
            freekraken_git::Head::Branch { name, .. } => name.clone(),
            freekraken_git::Head::Detached(oid) => oid.short(7),
        });
        let focus = self.focus_handle.clone();
        let focus_branch = self.focus_handle.clone();
        let repo_label = short_label(&title, BREADCRUMB_CHARS);
        let branch_label = branch.map(|b| short_label(&b, BREADCRUMB_CHARS));
        let worktree = self.render_worktree_selector(&title, cx);
        let width = crumbs_width(
            std::iter::once(repo_label.as_str())
                .chain(worktree.as_ref().map(|(_, l)| l.as_str()))
                .chain(branch_label.as_deref()),
        );
        let element = h_flex()
            .gap_0p5()
            .min_w_0()
            // Si aun así no cabe, se recorta en lugar de pintarse encima
            // de los botones de al lado.
            .overflow_hidden()
            .child(
                Button::new("breadcrumb-repo")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::FolderGit2))
                    .label(repo_label)
                    .hint(t("toolbar.switch_repo"))
                    .on_click(move |_, window, cx| {
                        dispatch_from(&focus, &crate::actions::SwitchRepository, window, cx);
                    }),
            )
            .children(worktree.map(|(button, _)| button))
            .when_some(branch_label, |this, branch| {
                this.child(
                    Icon::new(IconName::ChevronRight)
                        .xsmall()
                        .text_color(cx.theme().muted_foreground),
                )
                .child(
                    Button::new("breadcrumb-branch")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::GitBranch))
                        .label(branch)
                        .hint(t("toolbar.switch_branch"))
                        .on_click(move |_, window, cx| {
                            dispatch_from(&focus_branch, &crate::actions::SwitchBranch, window, cx);
                        }),
                )
            })
            .into_any_element();
        Some((element, width))
    }

    #[allow(clippy::too_many_lines, reason = "render declarativo de la barra")]
    fn render_toolbar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.active_tab().map(|tab| tab.repo.read(cx));
        let has_repo = active.is_some();
        // Con la vista jj a la vista, Deshacer y Rehacer usan su operation log.
        let (undo, redo) = self.jj_undo_labels(cx).unwrap_or_else(|| {
            (
                active.and_then(|r| r.undo_label()).map(str::to_owned),
                active.and_then(|r| r.redo_label()).map(str::to_owned),
            )
        });
        let has_stash = active
            .and_then(|r| r.snapshot())
            .is_some_and(|s| !s.refs.stashes.is_empty());
        let dirty = active
            .and_then(|r| r.snapshot())
            .is_some_and(|s| !s.working.is_clean());
        let breadcrumb = self.render_breadcrumb(cx);
        // Con nombres largos o la ventana estrecha, los botones del centro
        // muestran solo su icono (con el nombre en el tooltip) para dejar
        // sitio a la ruta.
        let compact = toolbar_needs_compact(
            f32::from(window.viewport_size().width),
            breadcrumb.as_ref().map_or(0.0, |(_, width)| *width),
            TOOL_LABELS.iter().map(|key| t(key)),
        );
        let focus = self.focus_handle.clone();
        let tool = |id: &'static str,
                    icon: IconName,
                    label: &str,
                    tooltip: Option<String>,
                    enabled: bool,
                    action: Box<dyn gpui::Action>| {
            let button = Button::new(id)
                .debug_selector(move || format!("toolbar-{id}"))
                .ghost()
                .small()
                .icon(Icon::new(icon))
                .accessibility_label(t(label))
                .disabled(!enabled);
            // Compacta, el nombre pasa al tooltip si no tiene otro.
            let button = match (compact, tooltip) {
                (false, tooltip) => button.label(t(label)).when_some(tooltip, Button::tooltip),
                (true, tooltip) => button.tooltip(tooltip.unwrap_or_else(|| t(label))),
            };
            button.on_click({
                let focus = focus.clone();
                move |_, window, cx| dispatch_from(&focus, action.as_ref(), window, cx)
            })
        };
        let undo_tip = undo.as_ref().map(|l| t_with("ops.undo", &[("name", l)]));
        let redo_tip = redo.as_ref().map(|l| t_with("ops.redo", &[("name", l)]));
        h_flex()
            .id("toolbar")
            .h(px(40.))
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().tab_bar)
            .child(
                Button::new("toggle-left")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::PanelLeft))
                    .hint(t("toolbar.toggle_left"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.on_toggle_left(&ToggleLeftPanel, window, cx);
                    })),
            )
            .children(breadcrumb.map(|(element, _)| element))
            .child(div().w(px(1.)).h(px(20.)).bg(cx.theme().border))
            .child(tool(
                "undo",
                IconName::Undo2,
                "toolbar.undo",
                undo_tip,
                undo.is_some(),
                Box::new(Undo),
            ))
            .child(tool(
                "redo",
                IconName::Redo2,
                "toolbar.redo",
                redo_tip,
                redo.is_some(),
                Box::new(Redo),
            ))
            .child(tool(
                "fetch",
                IconName::RefreshCw,
                "toolbar.fetch",
                None,
                has_repo,
                Box::new(Fetch),
            ))
            .child(tool(
                "pull",
                IconName::ArrowDownToLine,
                "toolbar.pull",
                None,
                has_repo,
                Box::new(Pull),
            ))
            .child(self.render_pull_menu(has_repo, cx))
            .child(crate::tutorial::highlight(
                div().child(tool(
                    "push",
                    IconName::ArrowUpFromLine,
                    "toolbar.push",
                    None,
                    has_repo,
                    Box::new(Push),
                )),
                self.tutorial_highlights(crate::tutorial::TutorialTarget::Push, cx),
                cx,
            ))
            .child(crate::tutorial::highlight(
                div().child(tool(
                    "branch",
                    IconName::GitBranch,
                    "toolbar.branch",
                    None,
                    has_repo,
                    Box::new(NewBranch),
                )),
                self.tutorial_highlights(crate::tutorial::TutorialTarget::NewBranch, cx),
                cx,
            ))
            .child(tool(
                "stash",
                IconName::Archive,
                "toolbar.stash",
                None,
                dirty,
                Box::new(StashChanges),
            ))
            .child(tool(
                "pop",
                IconName::ArchiveRestore,
                "toolbar.pop",
                None,
                has_stash,
                Box::new(PopStash),
            ))
            .child(
                Button::new("terminal")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::SquareTerminal))
                    .when(!compact, |b| b.label(t("toolbar.terminal")))
                    .accessibility_label(t("toolbar.terminal"))
                    .disabled(!has_repo)
                    .selected(self.terminal_open)
                    .tooltip(t("toolbar.terminal_tip"))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_terminal(window, cx))),
            )
            .when(self.active_is_jj(), |this| {
                this.child(
                    Button::new("jj-view")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::GitCommitHorizontal))
                        .label(t("jj.switch"))
                        .selected(self.active_jj_view().is_some())
                        .tooltip(t("jj.switch_hint"))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_jj_view(window, cx)),
                        ),
                )
            })
            .children(self.render_prediction(cx))
            .children(self.render_branch_pull(cx))
            .child(div().flex_1())
            .child(
                Button::new("agents")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Bot))
                    .label(t("toolbar.agents"))
                    .disabled(!has_repo)
                    .selected(self.agents.open)
                    .tooltip(t("toolbar.agents_tip"))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_agents(cx))),
            )
            .child(
                Button::new("launchpad")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Inbox))
                    .label(t("toolbar.launchpad"))
                    .selected(self.hosting.launchpad.open)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_launchpad(cx))),
            )
            .child(
                Button::new("preferences")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Settings))
                    .selected(self.preferences.is_some())
                    .hint(t("toolbar.preferences"))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_preferences(cx))),
            )
            .child(
                Button::new("accounts")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::User))
                    .hint(t("toolbar.accounts"))
                    .on_click(cx.listener(|this, _, window, cx| this.open_accounts(window, cx))),
            )
            .child(
                Button::new("toggle-right")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::PanelRight))
                    .hint(t("toolbar.toggle_right"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.on_toggle_right(&ToggleRightPanel, window, cx);
                    })),
            )
    }

    fn render_center(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pending_consent = self.settings.privacy.telemetry.is_pending();
        let center = v_flex()
            .id("center")
            .size_full()
            .bg(cx.theme().background)
            .when(pending_consent, |this| this.child(self.render_consent(cx)));
        if self.preferences.is_some() {
            return center.child(div().flex_1().min_h_0().child(self.render_preferences(cx)));
        }
        if self.hosting.launchpad.open {
            return center.child(div().flex_1().min_h_0().child(self.render_launchpad(cx)));
        }
        if self.agents.open && self.active_tab().is_some() {
            return center.child(div().flex_1().min_h_0().child(self.render_agents(cx)));
        }
        match self.active_tab() {
            Some(tab) if !self.home.open => {
                let (body, _) = tab.center(cx);
                let center = center
                    .children(self.render_lfs_filters_banner(cx))
                    .children(self.render_in_progress(cx))
                    .children(self.render_detached_head(cx))
                    .children(self.render_conflict_list(cx));
                let terminal = tab
                    .terminals
                    .get(tab.active_terminal)
                    .filter(|_| self.terminal_open)
                    .map(|slot| slot.view.clone());
                match terminal {
                    None => center.child(div().flex_1().min_h_0().child(body)),
                    Some(terminal) => {
                        let ws = cx.entity().downgrade();
                        let split = v_resizable("center-split")
                            .child(resizable_panel().child(body))
                            .child(
                                resizable_panel()
                                    .size(px(self.settings.terminal.panel_height))
                                    .size_range(px(120.)..px(4000.))
                                    .fixed()
                                    .child(self.render_terminal_panel(terminal, cx)),
                            )
                            .on_resize(move |state, _, cx| {
                                let Some(height) = state.read(cx).sizes().get(1).copied() else {
                                    return;
                                };
                                let _ = ws.update(cx, |ws, cx| {
                                    ws.set_terminal_height(f32::from(height), cx);
                                });
                            });
                        center.child(div().flex_1().min_h_0().child(split))
                    }
                }
            }
            _ => center.child(div().flex_1().min_h_0().child(self.render_home(cx))),
        }
    }

    fn render_consent(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .id("consent-banner")
            .m_3()
            .p_3()
            .gap_3()
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().secondary)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().text_sm().child(t("consent.title")))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(t("consent.body")),
                    ),
            )
            .child(
                Button::new("consent-decline")
                    .flex_shrink_0()
                    .ghost()
                    .small()
                    .label(t("consent.decline"))
                    .on_click(cx.listener(|this, _, _, cx| this.decide_consent(false, cx))),
            )
            .child(
                Button::new("consent-accept")
                    .flex_shrink_0()
                    .primary()
                    .small()
                    .label(t("consent.accept"))
                    .on_click(cx.listener(|this, _, _, cx| this.decide_consent(true, cx))),
            )
    }

    fn render_activity_log(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let format_time = |at_ms: i64| -> SharedString {
            jiff::Timestamp::from_millisecond(at_ms)
                .map_or_default(|ts| {
                    ts.to_zoned_datetime(jiff::tz::TimeZone::system())
                        .strftime("%H:%M:%S")
                        .to_string()
                })
                .into()
        };
        v_flex()
            .id("activity-log")
            .h(px(180.))
            .border_t_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .px_3()
                    .h(px(28.))
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("activity.title").to_uppercase()),
            )
            .child(
                v_flex()
                    .id("activity-entries")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_3()
                    .when(self.activity.is_empty(), |this| {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(t("activity.empty")),
                        )
                    })
                    .children(self.activity.iter().map(|entry| {
                        let color = match entry.level.as_str() {
                            "error" => cx.theme().danger,
                            "warn" => cx.theme().warning,
                            _ => cx.theme().foreground,
                        };
                        h_flex()
                            .gap_3()
                            .text_xs()
                            .child(
                                div()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format_time(entry.at_ms)),
                            )
                            .when_some(
                                entry
                                    .repository_id
                                    .and_then(|id| self.home.repos.iter().find(|r| r.id == id)),
                                |this, repo| {
                                    this.child(
                                        div()
                                            .flex_shrink_0()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(repo.display_name().to_owned()),
                                    )
                                },
                            )
                            .child(div().text_color(color).child(entry.message.clone()))
                            .when_some(entry.duration_ms, |this, ms| {
                                this.child(
                                    div()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!("{ms} ms")),
                                )
                            })
                    })),
            )
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let percent = format!("{:.0}", self.settings.appearance.clamped_zoom() * 100.0);
        StatusBar::new()
            .left(
                h_flex()
                    .gap_3()
                    .child(
                        LiveRegion::new("status-announce", self.announcement(cx))
                            .absolute()
                            .size_0()
                            .overflow_hidden(),
                    )
                    .child(self.status_text(cx))
                    .children(self.render_running_op(cx))
                    .children(self.render_clone_status(cx))
                    .child(
                        Button::new("status-activity")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Activity))
                            .label(t("status.activity_log"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.on_toggle_activity(&ToggleActivityLog, window, cx);
                            })),
                    ),
            )
            .right(
                h_flex()
                    .gap_3()
                    .child(t_with("status.zoom", &[("percent", &percent)]))
                    .child(
                        Button::new("status-about")
                            .ghost()
                            .xsmall()
                            .label(concat!("v", env!("CARGO_PKG_VERSION")))
                            .hint(t("status.about"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_about(window, cx);
                            })),
                    ),
            )
    }
}

impl Workspace {
    /// Lo que los lectores de pantalla anuncian al cambiar: la operación en
    /// curso o cómo terminó la última, y el avance de las acciones en lote.
    pub fn announcement(&self, cx: &App) -> String {
        if let Some(job) = &self.bulk {
            return freekraken_i18n::t_count(
                "a11y.bulk",
                job.total,
                &[("group", &job.group), ("done", &job.done.to_string())],
            );
        }
        let Some(tab) = self.active_tab() else {
            return String::new();
        };
        let repo = tab.repo.read(cx);
        if let Some(running) = repo.running() {
            return t_with("a11y.running", &[("op", &running.label)]);
        }
        match repo.last_outcome() {
            Some(outcome) if outcome.stopped => t_with("a11y.stopped", &[("op", &outcome.label)]),
            Some(outcome) => match &outcome.result {
                Ok(_) => t_with("a11y.done", &[("op", &outcome.label)]),
                Err(err) => t_with(
                    "a11y.failed",
                    &[
                        ("op", &outcome.label),
                        ("error", err.lines().next().unwrap_or_default()),
                    ],
                ),
            },
            None => String::new(),
        }
    }

    fn status_text(&self, cx: &App) -> String {
        let Some(tab) = self.active_tab() else {
            return t("status.no_repo");
        };
        let repo = tab.repo.read(cx);
        let Some(snapshot) = repo.snapshot() else {
            return t("graph.loading");
        };
        let head = match &snapshot.refs.head {
            freekraken_git::Head::Branch { name, .. } => name.clone(),
            freekraken_git::Head::Detached(oid) => {
                t_with("status.detached", &[("sha", &oid.short(7))])
            }
        };
        let mut text = format!("{} · {head}", repo.display_name());
        if let Some(ms) = repo.last_load_ms() {
            text.push_str(" · ");
            text.push_str(&freekraken_i18n::t_count(
                "status.loaded",
                snapshot.items.len(),
                &[("ms", &ms.to_string())],
            ));
        }
        if let Some(at) = self.last_fetch.get(&tab.repo.entity_id()) {
            let elapsed = i64::try_from(at.elapsed().as_secs()).unwrap_or(i64::MAX);
            text.push_str(" · ");
            text.push_str(&if elapsed < 60 {
                t("status.last_fetch_now")
            } else {
                let ago = freekraken_graph_view::format::relative_time(0, elapsed);
                t_with("status.last_fetch", &[("ago", &ago)])
            });
        }
        text
    }
}

/// Muestra un error como notificación si la ventana tiene la raíz de
/// gpui-kit (en los tests sin raíz solo queda en el log).
/// Pestaña que se arrastra para reordenarla.
#[derive(Clone)]
struct DraggedTab {
    ix: usize,
    title: SharedString,
}

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .h(px(28.))
            .px_3()
            .gap_1()
            .rounded(px(6.))
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .text_sm()
            .child(Icon::new(IconName::FolderGit2).xsmall())
            .child(self.title.clone())
    }
}

/// Menú contextual de una pestaña.
#[allow(clippy::too_many_lines, reason = "una entrada por acción")]
fn tab_menu(
    view: Entity<Workspace>,
    ix: usize,
    path: PathBuf,
    group_size: usize,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |menu, _, cx| {
        let sparse = view.read(cx).sparse_dirs(ix, cx);
        let shallow = view.read(cx).is_shallow(ix);
        let scheduled = view.read(cx).maintenance_scheduled(ix, cx);
        let submodule = view.read(cx).superproject_of(ix, cx).is_some();
        let item =
            |key: &str, action: fn(&mut Workspace, usize, &mut Window, &mut Context<Workspace>)| {
                let view = view.clone();
                PopupMenuItem::new(t(key)).on_click(move |_, window, cx| {
                    view.update(cx, |this, cx| action(this, ix, window, cx));
                })
            };
        let copy_path = path.clone();
        let reveal_path = path.clone();
        menu.item(item("tabs.menu.alias", Workspace::prompt_tab_alias))
            .separator()
            .item(item("tabs.menu.close", Workspace::close_tab))
            .when(group_size > 1, |menu| {
                menu.item(item("tabs.menu.close_group", Workspace::close_tab_group))
            })
            .when(submodule, |menu| {
                menu.item(item(
                    "tabs.menu.close_submodule",
                    Workspace::close_submodule,
                ))
            })
            .item(item("tabs.menu.close_others", Workspace::close_other_tabs))
            .item(item(
                "tabs.menu.close_right",
                Workspace::close_tabs_to_right,
            ))
            .separator()
            .item(
                PopupMenuItem::new(t("tabs.menu.copy_path")).on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        copy_path.display().to_string(),
                    ));
                }),
            )
            .item(
                PopupMenuItem::new(t("tabs.menu.reveal")).on_click(move |_, _, cx| {
                    cx.reveal_path(&reveal_path);
                }),
            )
            .item({
                let (view, path) = (view.clone(), path.clone());
                PopupMenuItem::new(t("tabs.menu.open_editor")).on_click(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        this.open_in_editor(Some(path.clone()), window, cx);
                    });
                })
            })
            .item({
                let view = view.clone();
                PopupMenuItem::new(t("tabs.menu.open_difftool")).on_click(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        this.activate_tab(ix, window, cx);
                        this.launch_dir_difftool(window, cx);
                    });
                })
            })
            .item({
                let view = view.clone();
                PopupMenuItem::new(t("tabs.menu.open_terminal")).on_click(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        this.activate_tab(ix, window, cx);
                        this.open_in_terminal(window, cx);
                    });
                })
            })
            .separator()
            .item({
                let view = view.clone();
                PopupMenuItem::new(t("tabs.menu.maintenance")).on_click(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        this.activate_tab(ix, window, cx);
                        this.run_maintenance(cx);
                    });
                })
            })
            .item({
                let view = view.clone();
                let key = if scheduled {
                    "tabs.menu.unschedule_maintenance"
                } else {
                    "tabs.menu.schedule_maintenance"
                };
                PopupMenuItem::new(t(key)).on_click(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        this.activate_tab(ix, window, cx);
                        this.run_operation(
                            freekraken_repo_state::Operation::ScheduleMaintenance(!scheduled),
                            cx,
                        );
                    });
                })
            })
            .item({
                let view = view.clone();
                PopupMenuItem::new(t("tabs.menu.gc")).on_click(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        this.activate_tab(ix, window, cx);
                        this.run_gc(cx);
                    });
                })
            })
            .item({
                let view = view.clone();
                PopupMenuItem::new(t(if sparse.is_some() {
                    "tabs.menu.sparse_edit"
                } else {
                    "tabs.menu.sparse"
                }))
                .on_click(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        this.activate_tab(ix, window, cx);
                        this.prompt_sparse_checkout(window, cx);
                    });
                })
            })
            .when(sparse.is_some(), |menu| {
                let view = view.clone();
                menu.item(PopupMenuItem::new(t("tabs.menu.sparse_reapply")).on_click(
                    move |_, window, cx| {
                        view.update(cx, |this, cx| {
                            this.activate_tab(ix, window, cx);
                            this.run_operation(freekraken_repo_state::Operation::SparseReapply, cx);
                        });
                    },
                ))
            })
            .when(shallow, |menu| {
                let view = view.clone();
                menu.item(PopupMenuItem::new(t("tabs.menu.unshallow")).on_click(
                    move |_, window, cx| {
                        view.update(cx, |this, cx| {
                            this.activate_tab(ix, window, cx);
                            this.run_operation(freekraken_repo_state::Operation::Unshallow, cx);
                        });
                    },
                ))
            })
            .when(sparse.is_some(), |menu| {
                let view = view.clone();
                menu.item(PopupMenuItem::new(t("tabs.menu.sparse_off")).on_click(
                    move |_, window, cx| {
                        view.update(cx, |this, cx| {
                            this.activate_tab(ix, window, cx);
                            this.run_operation(
                                freekraken_repo_state::Operation::SparseCheckout(None),
                                cx,
                            );
                        });
                    },
                ))
            })
            .item({
                let view = view.clone();
                PopupMenuItem::new(t("tabs.menu.lfs")).on_click(move |_, window, cx| {
                    view.update(cx, |this, cx| this.open_lfs(ix, window, cx));
                })
            })
            .item({
                let view = view.clone();
                PopupMenuItem::new(t("tabs.menu.add_submodule")).on_click(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        this.activate_tab(ix, window, cx);
                        this.prompt_add_submodule(window, cx);
                    });
                })
            })
    }
}

pub(crate) fn notify_error(window: &mut Window, message: String, cx: &mut App) {
    if window.root::<gpui::base::Root>().flatten().is_some() {
        window.push_notification(Notification::error(message), cx);
    }
}

/// Advertencia (no es un error, pero conviene mirarla).
pub(crate) fn notify_warning(window: &mut Window, message: String, cx: &mut App) {
    if window.root::<gpui::base::Root>().flatten().is_some() {
        window.push_notification(Notification::warning(message), cx);
    }
}

/// Aviso informativo (no es un error).
pub(crate) fn notify_info(window: &mut Window, message: String, cx: &mut App) {
    if window.root::<gpui::base::Root>().flatten().is_some() {
        window.push_notification(Notification::info(message), cx);
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Despacha `action` desde lo enfocado si está dentro del workspace y, si
/// no, desde el propio workspace. Tras cerrar un diálogo la ventana puede
/// quedar sin foco: la acción saldría de la raíz y no llegaría a ningún
/// manejador, y el botón parecería no responder.
fn dispatch_from(
    focus: &FocusHandle,
    action: &dyn gpui::Action,
    window: &mut Window,
    cx: &mut App,
) {
    if focus.contains_focused(window, cx) {
        window.dispatch_action(action.boxed_clone(), cx);
    } else {
        window.focus(focus, cx);
        focus.dispatch_action(action, window, cx);
    }
}

impl Render for Workspace {
    #[allow(
        clippy::too_many_lines,
        reason = "registra todas las acciones de la ventana"
    )]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        freekraken_ui::sync_placeholders(
            &mut self.placeholder_locale,
            &[
                (&self.filter, "left.filter"),
                (&self.home.filter, "home.search"),
            ],
            window,
            cx,
        );
        window.set_rem_size(px(BASE_REM * self.settings.appearance.clamped_zoom()));
        self.warn_pac_engine_missing(window, cx);

        // Los tres paneles están siempre; ocultar uno conserva su sitio y su
        // ancho, así vuelve igual que estaba.
        let left: AnyElement = if self.left_open {
            self.render_left_panel(cx).into_any_element()
        } else {
            div().into_any_element()
        };
        let right: AnyElement = if self.right_open {
            match self.render_docked_panel(cx) {
                Some(docked) => v_flex()
                    .size_full()
                    .child(docked)
                    .child(div().flex_1().min_h_0().child(self.render_right_panel(cx)))
                    .into_any_element(),
                None => self.render_right_panel(cx).into_any_element(),
            }
        } else {
            div().into_any_element()
        };
        let panels = h_resizable("main-panels")
            .child(
                resizable_panel()
                    .size(px(240.))
                    .size_range(px(160.)..px(480.))
                    .visible(self.left_open)
                    .child(left),
            )
            .child(resizable_panel().child(self.render_center(cx).into_any_element()))
            .child(
                resizable_panel()
                    .size(px(320.))
                    .size_range(px(240.)..px(560.))
                    .visible(self.right_open)
                    .child(right),
            );

        let activity: Option<AnyElement> = self
            .activity_open
            .then(|| self.render_activity_log(cx).into_any_element());

        let content = Self::register_tab_numbers(v_flex().id("workspace"), cx)
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            // REPO-01: soltar carpetas en la ventana las abre.
            .drag_over::<gpui::ExternalPaths>(|style, _, _, cx| {
                style.border_2().border_color(cx.theme().primary)
            })
            .on_drop(
                cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
                    this.open_dropped(paths, window, cx);
                }),
            )
            .on_action(cx.listener(Self::on_toggle_left))
            .on_action(cx.listener(Self::on_toggle_right))
            .on_action(cx.listener(Self::on_toggle_activity))
            .on_action(cx.listener(Self::on_toggle_theme))
            .on_action(cx.listener(Self::on_fullscreen))
            .on_action(cx.listener(Self::on_zoom_in))
            .on_action(cx.listener(Self::on_zoom_out))
            .on_action(cx.listener(Self::on_zoom_reset))
            .on_action(cx.listener(Self::on_focus_filter))
            .on_action(cx.listener(Self::on_open_repository))
            .on_action(cx.listener(Self::on_close_tab))
            .on_action(cx.listener(Self::on_next_tab))
            .on_action(cx.listener(Self::on_previous_tab))
            .on_action(cx.listener(Self::on_refresh))
            .on_action(
                cx.listener(|this, _: &crate::actions::StageAllAndCommit, window, cx| {
                    this.stage_all_and_commit(window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &crate::actions::StageAll, _, cx| {
                this.run_operation(freekraken_repo_state::Operation::StageAll, cx);
            }))
            .on_action(cx.listener(|this, _: &crate::actions::UnstageAll, _, cx| {
                this.run_operation(freekraken_repo_state::Operation::UnstageAll, cx);
            }))
            .on_action(cx.listener(|this, _: &crate::actions::NewTab, window, cx| {
                this.show_home(window, cx);
            }))
            .on_action(cx.listener(Self::on_undo))
            .on_action(cx.listener(Self::on_redo))
            .on_action(cx.listener(Self::on_fetch))
            .on_action(cx.listener(Self::on_pull))
            .on_action(cx.listener(Self::on_push))
            .on_action(cx.listener(Self::on_stash))
            .on_action(cx.listener(Self::on_pop_stash))
            .on_action(cx.listener(Self::on_new_branch))
            .on_action(
                cx.listener(|this, _: &crate::actions::CloneRepository, window, cx| {
                    this.open_clone_dialog(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::InitRepository, window, cx| {
                    this.init_repository(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::MergeBranch, window, cx| {
                    this.open_branch_picker(crate::BranchPurpose::Merge, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::CompareBranch, window, cx| {
                    this.open_branch_picker(crate::BranchPurpose::Compare, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::UpdateFromDefault, window, cx| {
                    this.update_from_default(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::FocusCommitMessage, window, cx| {
                    this.focus_commit_message(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::ShowHome, window, cx| {
                    this.show_home(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::RebaseBranch, window, cx| {
                    this.open_branch_picker(crate::BranchPurpose::Rebase, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::ContinueOperation, window, cx| {
                    this.sequence_step(crate::SequenceStep::Continue, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::AbortOperation, window, cx| {
                    this.sequence_step(crate::SequenceStep::Abort, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::SkipCommit, window, cx| {
                    this.sequence_step(crate::SequenceStep::Skip, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::ApplyPatchFile, window, cx| {
                    this.apply_patch_prompt(true, window, cx);
                }),
            )
            .on_action(cx.listener(
                |this, _: &crate::actions::ApplyPatchToWorkingTree, window, cx| {
                    this.apply_patch_prompt(false, window, cx);
                },
            ))
            .on_action(
                cx.listener(|this, _: &crate::actions::RepoSettings, window, cx| {
                    this.open_repo_settings(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::UpdateSubmodules, _, cx| {
                    this.run_operation(freekraken_repo_state::Operation::UpdateSubmodules, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &crate::actions::LfsPull, _, cx| {
                this.run_operation(freekraken_repo_state::Operation::LfsPull, cx);
            }))
            .on_action(
                cx.listener(|this, _: &crate::actions::ManageAccounts, window, cx| {
                    this.open_accounts(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::ManageSshKeys, window, cx| {
                    this.open_ssh_keys(window, cx);
                }),
            )
            .on_action(cx.listener(
                |this, _: &crate::actions::ConfigureIssueTracker, window, cx| {
                    this.open_tracker_form(window, cx);
                },
            ))
            .on_action(
                cx.listener(|this, _: &crate::actions::ToggleLaunchpad, _, cx| {
                    this.toggle_launchpad(cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::ToggleAgents, _, cx| {
                    if this.active_tab().is_some() {
                        this.toggle_agents(cx);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::NewAgentTask, window, cx| {
                    this.new_task_dialog(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::RefreshHosting, _, cx| {
                    this.refresh_hosting(cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::CreatePullRequest, window, cx| {
                    if let Some(branch) = this.current_branch(cx) {
                        this.open_create_pull(&branch, window, cx);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::CreateIssue, window, cx| {
                    this.open_issue_form(None, None, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::PublishRepository, window, cx| {
                    this.open_publish(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::ForkRepository, window, cx| {
                    this.fork_repository(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::ToggleTerminal, window, cx| {
                    this.toggle_terminal(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::NewTerminal, window, cx| {
                    if this.active_tab().is_some() {
                        this.new_terminal(window, cx);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::OpenInEditor, window, cx| {
                    this.open_in_editor(None, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::OpenInDiffTool, window, cx| {
                    this.launch_dir_difftool(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::OpenInTerminal, window, cx| {
                    this.open_in_terminal(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::RevealRepository, _, cx| {
                    if let Some(tab) = this.active_tab() {
                        cx.reveal_path(tab.repo.read(cx).path());
                    }
                }),
            )
            .on_action(cx.listener(
                |this, _: &crate::actions::GenerateCommitMessage, window, cx| {
                    this.generate_commit_message(window, cx);
                },
            ))
            .on_action(
                cx.listener(|this, _: &crate::actions::ExplainCommit, window, cx| {
                    this.explain_selected_commit(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::SetAiKey, window, cx| {
                    this.open_ai_key(None, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::OpenPreferences, _, cx| {
                    this.toggle_preferences(cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::ShowAbout, window, cx| {
                    this.open_about(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::RunMaintenance, _, cx| {
                    this.run_maintenance(cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::NewFile, window, cx| {
                    this.prompt_new_file(None, window, cx);
                }),
            )
            // Salir con cambios sin guardar en el editor: primero se pregunta
            // (el manejador global de `Quit` solo actúa si este no lo hace).
            .on_action(cx.listener(|this, _: &crate::actions::Quit, window, cx| {
                if !this.warn_unsaved_edits(window, cx) {
                    cx.quit();
                }
            }))
            .map(|el| crate::extra_actions::register(el, cx))
            .map(|el| crate::jj::register(el, cx))
            .on_action(
                cx.listener(|this, _: &crate::actions::ShowShortcuts, window, cx| {
                    this.open_shortcuts(window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &ToggleCommandPalette, window, cx| {
                this.toggle_palette(PaletteMode::Commands, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &crate::actions::SwitchRepository, window, cx| {
                    this.toggle_palette(PaletteMode::Repos, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::actions::SwitchBranch, window, cx| {
                    this.toggle_palette(PaletteMode::Branches, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &QuickOpen, window, cx| {
                this.toggle_palette(PaletteMode::QuickOpen, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &crate::actions::FindFile, window, cx| {
                    this.toggle_palette(PaletteMode::Files, window, cx);
                }),
            )
            .relative()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_title_bar(cx))
            .child(self.render_toolbar(window, cx))
            .child(div().flex_1().min_h_0().child(panels))
            .children(activity)
            .child(self.render_status_bar(cx))
            .children(self.render_tutorial(cx))
            .children(self.render_palette(cx));
        // El marco de la ventana lo pone `Root` (gpui::open_window): otro
        // `window_border()` aquí dibujaría un segundo marco dentro.
        content
    }
}

/// Caracteres de cada parte de la ruta de la barra (repo, worktree, rama).
pub(crate) const BREADCRUMB_CHARS: usize = 28;

/// Claves de los textos de los botones del centro de la barra.
const TOOL_LABELS: [&str; 9] = [
    "toolbar.undo",
    "toolbar.redo",
    "toolbar.fetch",
    "toolbar.pull",
    "toolbar.push",
    "toolbar.branch",
    "toolbar.stash",
    "toolbar.pop",
    "toolbar.terminal",
];

/// Ancho medio estimado de un carácter de la barra, en píxeles.
const TOOLBAR_CHAR_PX: f32 = 7.3;

/// Ancho estimado de `text` en la barra.
fn text_px(text: &str) -> f32 {
    let chars = u16::try_from(text.chars().count()).unwrap_or(u16::MAX);
    TOOLBAR_CHAR_PX * f32::from(chars)
}

/// Ancho estimado de las partes de la ruta: su texto, y el icono, el
/// margen y el separador de cada una.
fn crumbs_width<'a>(labels: impl Iterator<Item = &'a str>) -> f32 {
    const CRUMB_PX: f32 = 60.0;
    labels.map(|label| CRUMB_PX + text_px(label)).sum()
}

/// Si la barra no cabe en `window_width` con los textos de los botones
/// del centro (`labels`) y una ruta de `crumbs` píxeles. El resto de la
/// barra (iconos, márgenes, el grupo de la derecha) ocupa unos 630 px,
/// medidos con la interfaz en español.
fn toolbar_needs_compact(
    window_width: f32,
    crumbs: f32,
    labels: impl Iterator<Item = String>,
) -> bool {
    const REST_PX: f32 = 630.0;
    let labels: f32 = labels.map(|label| text_px(&label)).sum();
    REST_PX + crumbs + labels > window_width
}

/// `text` con como mucho `max` caracteres, terminado en `…` si se acortó.
pub(crate) fn short_label(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(max.saturating_sub(1)).collect();
    short.push('…');
    short
}

#[cfg(test)]
mod short_label_tests {
    use super::short_label;

    #[test]
    fn long_names_make_the_toolbar_compact() {
        use super::{TOOL_LABELS, crumbs_width, toolbar_needs_compact};
        freekraken_i18n::set_locale("es");
        let labels = || TOOL_LABELS.iter().map(|key| freekraken_i18n::t(key));
        let short = crumbs_width(["ansi", "main"].into_iter());
        let long = crumbs_width(
            ["demo-wsl-arregla-el-bug-de…", "task/arregla-el-bug-de-pru…"].into_iter(),
        );
        assert!(!toolbar_needs_compact(1280.0, short, labels()));
        assert!(toolbar_needs_compact(1280.0, long, labels()));
        assert!(!toolbar_needs_compact(1920.0, long, labels()));
    }

    #[test]
    fn long_labels_end_in_an_ellipsis() {
        assert_eq!(short_label("main", 8), "main");
        assert_eq!(short_label("demo-wsl-arregla-el-bug", 8), "demo-ws…");
        assert_eq!(short_label("añoñoño", 4), "año…");
    }
}

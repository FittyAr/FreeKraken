//! Vista raíz.

use freekraken_db::activity::{ActivityEntry, Scope};
use freekraken_db::repositories::Repository;
use freekraken_i18n::{t, t_with};
use freekraken_settings::{Appearance, Settings, SettingsWatcher};
use freekraken_telemetry::ACTIVITY_TARGET;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::status_bar::StatusBar;
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, TitleBar, h_flex, h_resizable,
    resizable_panel, v_flex, window_border,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Context, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, px,
};

use crate::Services;
use crate::actions::{
    CONTEXT, ToggleActivityLog, ToggleFullscreen, ToggleLeftPanel, ToggleRightPanel, ToggleTheme,
    ZoomIn, ZoomOut, ZoomReset,
};

const BASE_REM: f32 = 16.0;
const ZOOM_STEP: f32 = 0.1;
const RECENT_LIMIT: i64 = 8;
const ACTIVITY_LIMIT: i64 = 200;

/// Vista raíz de la ventana principal.
pub struct Workspace {
    services: Services,
    settings: Settings,
    left_open: bool,
    right_open: bool,
    activity_open: bool,
    recent: Vec<Repository>,
    activity: Vec<ActivityEntry>,
    focus_handle: FocusHandle,
    _settings_watcher: Option<SettingsWatcher>,
}

#[allow(
    clippy::unused_self,
    reason = "los métodos render_* se mantienen como métodos para acceder al estado en fases siguientes"
)]
impl Workspace {
    pub fn new(
        services: Services,
        settings: Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let watcher = Self::watch_settings(&services, cx);
        let mut this = Self {
            services,
            settings,
            left_open: true,
            right_open: true,
            activity_open: false,
            recent: Vec::new(),
            activity: Vec::new(),
            focus_handle,
            _settings_watcher: watcher,
        };
        this.reload_recent(cx);
        this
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
    fn watch_settings(services: &Services, cx: &mut Context<Self>) -> Option<SettingsWatcher> {
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let watcher = SettingsWatcher::spawn(&services.paths.settings_file(), move |settings| {
            let _ = tx.unbounded_send(settings);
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
        if settings.appearance.theme != self.settings.appearance.theme {
            freekraken_ui::apply_theme(settings.appearance.theme, None, cx);
        }
        if settings.general.locale != self.settings.general.locale {
            freekraken_i18n::init(settings.general.locale.as_deref());
        }
        self.services
            .usage
            .set_enabled(settings.privacy.telemetry.enabled);
        self.settings = settings;
        tracing::info!(target: ACTIVITY_TARGET, "{}", t("activity.settings_reloaded"));
        cx.refresh_windows();
        cx.notify();
    }

    /// Cambia las preferencias desde la UI y las guarda en segundo plano.
    fn update_settings(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Settings)) {
        edit(&mut self.settings);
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

    fn reload_recent(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db.clone();
        let task = cx
            .background_executor()
            .spawn(async move { freekraken_db::repositories::recent(&db, RECENT_LIMIT) });
        cx.spawn(async move |this, cx| {
            let recent = task.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.recent = recent;
                cx.notify();
            });
        })
        .detach();
    }

    fn reload_activity(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db.clone();
        let task = cx
            .background_executor()
            .spawn(async move { freekraken_db::activity::latest(&db, Scope::App, ACTIVITY_LIMIT) });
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
        self.update_settings(cx, |s| s.appearance.theme = choice);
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

    // ── Render ───────────────────────────────────────────────────────────

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme_icon = if cx.theme().is_dark() {
            IconName::Sun
        } else {
            IconName::Moon
        };
        TitleBar::new().child(
            h_flex()
                .id("title-bar-content")
                .w_full()
                .pr_2()
                .gap_2()
                .justify_between()
                .child(
                    h_flex()
                        .gap_2()
                        .child(Icon::new(IconName::FolderGit2).text_color(cx.theme().primary))
                        .child(div().text_sm().child(t("app.name")))
                        .child(
                            Button::new("tab-launchpad")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Inbox))
                                .label(t("tabs.launchpad"))
                                .disabled(true)
                                .tooltip(t("toolbar.coming_soon")),
                        )
                        .child(
                            Button::new("tab-new")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Plus))
                                .tooltip(t("tabs.new_tab"))
                                .disabled(true),
                        ),
                )
                .child(
                    Button::new("toggle-theme")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(theme_icon))
                        .tooltip(t("toolbar.toggle_theme"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.on_toggle_theme(&ToggleTheme, window, cx);
                        })),
                ),
        )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tool = |id: &'static str, icon: IconName, label: &str| {
            Button::new(id)
                .ghost()
                .small()
                .icon(Icon::new(icon))
                .label(t(label))
                .disabled(true)
                .tooltip(t("toolbar.coming_soon"))
        };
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
                    .tooltip(t("toolbar.toggle_left"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.on_toggle_left(&ToggleLeftPanel, window, cx);
                    })),
            )
            .child(div().w(px(1.)).h(px(20.)).bg(cx.theme().border))
            .child(tool("undo", IconName::Undo2, "toolbar.undo"))
            .child(tool("redo", IconName::Redo2, "toolbar.redo"))
            .child(tool("pull", IconName::ArrowDownToLine, "toolbar.pull"))
            .child(tool("push", IconName::ArrowUpFromLine, "toolbar.push"))
            .child(tool("branch", IconName::GitBranch, "toolbar.branch"))
            .child(tool("stash", IconName::Archive, "toolbar.stash"))
            .child(tool("pop", IconName::ArchiveRestore, "toolbar.pop"))
            .child(tool(
                "terminal",
                IconName::SquareTerminal,
                "toolbar.terminal",
            ))
            .child(div().flex_1())
            .child(
                Button::new("toggle-right")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::PanelRight))
                    .tooltip(t("toolbar.toggle_right"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.on_toggle_right(&ToggleRightPanel, window, cx);
                    })),
            )
    }

    fn render_left_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sections = [
            "left.local",
            "left.remote",
            "left.worktrees",
            "left.pull_requests",
            "left.issues",
            "left.tags",
            "left.stashes",
            "left.submodules",
        ];
        v_flex()
            .id("left-panel")
            .size_full()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .py_2()
            .children(sections.iter().map(|key| {
                h_flex()
                    .px_3()
                    .h(px(26.))
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t(key).to_uppercase())
            }))
            .child(
                div()
                    .px_3()
                    .pt_4()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("left.empty")),
            )
    }

    fn render_center(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pending_consent = self.settings.privacy.telemetry.is_pending();
        v_flex()
            .id("center")
            .size_full()
            .bg(cx.theme().background)
            .when(pending_consent, |this| this.child(self.render_consent(cx)))
            .child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child(
                        Icon::new(IconName::FolderGit2)
                            .size(px(48.))
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(div().text_xl().child(t("empty.title")))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t("empty.subtitle")),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .pt_2()
                            .child(
                                Button::new("empty-open")
                                    .primary()
                                    .icon(Icon::new(IconName::FolderOpen))
                                    .label(t("empty.open"))
                                    .disabled(true)
                                    .tooltip(t("toolbar.coming_soon")),
                            )
                            .child(
                                Button::new("empty-clone")
                                    .outline()
                                    .label(t("empty.clone"))
                                    .disabled(true),
                            )
                            .child(
                                Button::new("empty-create")
                                    .outline()
                                    .label(t("empty.create"))
                                    .disabled(true),
                            ),
                    )
                    .child(self.render_recent(cx)),
            )
    }

    fn render_recent(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .pt_6()
            .w(px(360.))
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("empty.recent").to_uppercase()),
            )
            .when(self.recent.is_empty(), |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t("empty.no_recent")),
                )
            })
            .children(self.recent.iter().map(|repo| {
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(Icon::new(IconName::FolderGit2))
                    .child(repo.display_name().to_owned())
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(repo.path.clone()),
                    )
            }))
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

    fn render_right_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("right-panel")
            .size_full()
            .bg(cx.theme().sidebar)
            .p_3()
            .gap_2()
            .child(div().text_sm().child(t("right.title")))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("right.empty")),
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
                h_flex().gap_3().child(t("status.no_repo")).child(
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
                    .child(concat!("v", env!("CARGO_PKG_VERSION"))),
            )
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(BASE_REM * self.settings.appearance.clamped_zoom()));

        let mut panels = h_resizable("main-panels");
        if self.left_open {
            panels = panels.child(
                resizable_panel()
                    .size(px(240.))
                    .size_range(px(160.)..px(480.))
                    .child(self.render_left_panel(cx).into_any_element()),
            );
        }
        panels = panels.child(resizable_panel().child(self.render_center(cx).into_any_element()));
        if self.right_open {
            panels = panels.child(
                resizable_panel()
                    .size(px(320.))
                    .size_range(px(240.)..px(560.))
                    .child(self.render_right_panel(cx).into_any_element()),
            );
        }

        let activity: Option<AnyElement> = self
            .activity_open
            .then(|| self.render_activity_log(cx).into_any_element());

        let content = v_flex()
            .id("workspace")
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_toggle_left))
            .on_action(cx.listener(Self::on_toggle_right))
            .on_action(cx.listener(Self::on_toggle_activity))
            .on_action(cx.listener(Self::on_toggle_theme))
            .on_action(cx.listener(Self::on_fullscreen))
            .on_action(cx.listener(Self::on_zoom_in))
            .on_action(cx.listener(Self::on_zoom_out))
            .on_action(cx.listener(Self::on_zoom_reset))
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_title_bar(cx))
            .child(self.render_toolbar(cx))
            .child(div().flex_1().min_h_0().child(panels))
            .children(activity)
            .child(self.render_status_bar(cx));
        window_border().child(content)
    }
}

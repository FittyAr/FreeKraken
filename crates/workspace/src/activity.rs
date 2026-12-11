//! Panel de actividad (LOG-01) y registros de la app (LOG-02).
//!
//! Pestañas: lo de la app, lo del repo activo, los avisos y errores, lo que
//! más tardó y el log técnico. Desde aquí se exporta la auditoría y se crea
//! el paquete de soporte.

use std::collections::HashSet;
use std::path::PathBuf;

use freekraken_db::activity::{ActivityEntry, Scope};
use freekraken_i18n::{t, t_with};
use freekraken_settings::Settings;
use freekraken_telemetry::{ACTIVITY_TARGET, support};
use freekraken_ui::{ButtonHint as _, IconName};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::switch::Switch;
use gpui::component::tab::{Tab, TabBar};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use crate::Workspace;

const ACTIVITY_LIMIT: i64 = 200;
const LOG_LINES: usize = 500;
const PANEL_HEIGHT: f32 = 220.0;
/// Lo que se espera antes de releer: las entradas se guardan en otro hilo.
const WRITE_DELAY: std::time::Duration = std::time::Duration::from_millis(150);
/// Niveles que se ven con el logging extendido.
const EXTENDED_LEVELS: [&str; 2] = ["debug", "trace"];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ActivityTab {
    App,
    #[default]
    Repo,
    Problems,
    Performance,
    Log,
}

impl ActivityTab {
    const ALL: [Self; 5] = [
        Self::App,
        Self::Repo,
        Self::Problems,
        Self::Performance,
        Self::Log,
    ];

    fn label(self) -> String {
        t(match self {
            Self::App => "activity.app",
            Self::Repo => "activity.repo",
            Self::Problems => "activity.problems",
            Self::Performance => "activity.performance",
            Self::Log => "activity.log",
        })
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }
}

/// Lo que muestra el panel.
enum Content {
    Entries(Vec<ActivityEntry>),
    Log(Vec<String>),
}

pub(crate) struct ActivityPanel {
    pub open: bool,
    tab: ActivityTab,
    content: Content,
    /// Entradas con sus detalles a la vista.
    expanded: HashSet<i32>,
}

impl Default for ActivityPanel {
    fn default() -> Self {
        Self {
            open: false,
            tab: ActivityTab::default(),
            content: Content::Entries(Vec::new()),
            expanded: HashSet::new(),
        }
    }
}

/// Duración legible: `340 ms`, `1.2 s`, `2 min 5 s`.
pub(crate) fn format_duration(ms: i64) -> String {
    let seconds = ms / 1_000;
    match ms {
        ..1_000 => format!("{ms} ms"),
        1_000..60_000 => format!("{seconds}.{} s", ms % 1_000 / 100),
        _ => format!("{} min {} s", seconds / 60, seconds % 60),
    }
}

/// Preferencias que ayudan a entender un fallo, sin nombres, rutas ni
/// servidores del usuario.
fn shareable_settings(settings: &Settings) -> Settings {
    let mut git = settings.git.clone();
    git.proxy_url = None;
    git.git_path = None;
    git.protected_branches.clear();
    let mut privacy = settings.privacy.clone();
    privacy.collector_dsn = None;
    let mut updates = settings.updates.clone();
    updates.repo = None;
    Settings {
        general: settings.general.clone(),
        appearance: settings.appearance.clone(),
        graph: settings.graph.clone(),
        diff: settings.diff.clone(),
        logging: settings.logging.clone(),
        git,
        privacy,
        updates,
        ..Settings::default()
    }
}

impl Workspace {
    /// Relee el panel si está abierto, tras dar tiempo a que se guarden las
    /// entradas nuevas.
    pub(crate) fn refresh_activity(&mut self, cx: &mut Context<Self>) {
        if !self.activity.open {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(WRITE_DELAY).await;
            let _ = this.update(cx, Self::reload_activity);
        })
        .detach();
    }

    pub(crate) fn reload_activity(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db.clone();
        let logs = self.services.paths.logs_dir();
        let tab = self.activity.tab;
        let repo = self.active_tab().and_then(|tab| tab.db_id);
        let task = cx.background_executor().spawn(async move {
            use freekraken_db::activity;
            let entries = match tab {
                ActivityTab::Log => return Content::Log(support::tail(&logs, LOG_LINES)),
                ActivityTab::App => activity::latest(&db, Scope::App, ACTIVITY_LIMIT),
                ActivityTab::Repo => match repo {
                    Some(id) => activity::latest_of_repo(&db, id, ACTIVITY_LIMIT),
                    None => activity::latest(&db, Scope::Repo, ACTIVITY_LIMIT),
                },
                ActivityTab::Problems => activity::latest_problems(&db, ACTIVITY_LIMIT),
                ActivityTab::Performance => activity::slowest(&db, ACTIVITY_LIMIT),
            };
            Content::Entries(entries.unwrap_or_default())
        });
        cx.spawn(async move |this, cx| {
            let content = task.await;
            let _ = this.update(cx, |this, cx| {
                // Si se cambió de pestaña mientras tanto, llegará la otra.
                if this.activity.tab == tab {
                    this.activity.content = content;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn select_activity_tab(&mut self, tab: ActivityTab, cx: &mut Context<Self>) {
        self.activity.tab = tab;
        self.activity.content = Content::Entries(Vec::new());
        self.activity.expanded.clear();
        self.reload_activity(cx);
        cx.notify();
    }

    /// Guarda la auditoría entera como JSON Lines donde elija el usuario.
    pub(crate) fn export_audit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let db = self.services.db.clone();
        self.save_log_file(
            "freekraken-auditoria.jsonl",
            move |path| {
                let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
                freekraken_db::audit::export_jsonl(&db, &mut file)
                    .map_err(std::io::Error::other)?;
                std::io::Write::flush(&mut file)
            },
            window,
            cx,
        );
    }

    /// Crea el paquete de soporte donde elija el usuario (LOG-02).
    pub(crate) fn save_support_package(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let services = self.services.clone();
        let settings = shareable_settings(&self.settings);
        let git = freekraken_git_cli::GitCli::new(services.paths.data_dir.clone());
        self.save_log_file(
            "freekraken-soporte.zip",
            move |path| {
                let environment = crate::about::environment_report(git.version().as_deref());
                let settings =
                    freekraken_settings::to_toml(&settings).map_err(std::io::Error::other)?;
                support::write_package(
                    path,
                    &environment,
                    &settings,
                    &services.db,
                    &services.paths.logs_dir(),
                )
            },
            window,
            cx,
        );
    }

    /// Pide dónde guardar `name` y lo escribe en segundo plano.
    fn save_log_file(
        &mut self,
        name: &str,
        write: impl FnOnce(&PathBuf) -> std::io::Result<()> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir = directories::UserDirs::new().map_or_else(
            || self.services.paths.data_dir.clone(),
            |dirs| dirs.home_dir().to_path_buf(),
        );
        let chosen = cx.prompt_for_new_path(&dir, Some(name));
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = freekraken_ui::picked(chosen, cx).await else {
                return;
            };
            let result = cx
                .background_spawn(async move { write(&path).map(|()| path) })
                .await;
            let _ = this.update_in(cx, |_, window, cx| match result {
                Ok(path) => {
                    crate::view::notify_info(
                        window,
                        t_with("activity.saved", &[("path", &path.display().to_string())]),
                        cx,
                    );
                    cx.reveal_path(&path);
                }
                Err(err) => crate::view::notify_error(window, err.to_string(), cx),
            });
        })
        .detach();
    }

    /// Los eventos de uso que esperan para enviarse, tal como saldrían.
    pub(crate) fn open_telemetry_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let events = freekraken_db::telemetry_queue::peek(&self.services.db, ACTIVITY_LIMIT)
            .unwrap_or_default();
        window.open_dialog(cx, move |dialog, _, cx| {
            let body: AnyElement = if events.is_empty() {
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t("activity.queue_empty"))
                    .into_any_element()
            } else {
                v_flex()
                    .id("telemetry-queue")
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .gap_1()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .children(
                        events
                            .iter()
                            .map(|event| div().child(format!("{} {}", event.name, event.payload))),
                    )
                    .into_any_element()
            };
            dialog.title(t("activity.queue_title")).w(px(560.)).child(
                v_flex()
                    .gap_3()
                    .child(div().text_sm().child(t("activity.queue_hint")))
                    .child(body),
            )
        });
    }

    #[allow(clippy::too_many_lines, reason = "render declarativo del panel")]
    pub(crate) fn render_activity_log(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let extended = EXTENDED_LEVELS.contains(&self.settings.logging.level.as_str());
        let empty = match &self.activity.content {
            Content::Entries(entries) => entries.is_empty(),
            Content::Log(lines) => lines.is_empty(),
        };
        let rows: Vec<AnyElement> = match &self.activity.content {
            Content::Entries(entries) => entries
                .iter()
                .map(|entry| self.activity_row(entry, cx))
                .collect(),
            Content::Log(lines) => lines
                .iter()
                .map(|line| {
                    div()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_xs()
                        .child(line.clone())
                        .into_any_element()
                })
                .collect(),
        };
        let button = |id: &'static str, icon: IconName, hint: &str| {
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(Icon::new(icon))
                .hint(t(hint))
        };
        v_flex()
            .id("activity-log")
            .h(px(PANEL_HEIGHT))
            .flex_shrink_0()
            .border_t_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .px_3()
                    .gap_2()
                    .child(
                        TabBar::new("activity-tabs")
                            .underline()
                            .small()
                            .selected_index(self.activity.tab.index())
                            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                                let tab = ActivityTab::ALL.get(*ix).copied().unwrap_or_default();
                                this.select_activity_tab(tab, cx);
                            }))
                            .children(
                                ActivityTab::ALL
                                    .iter()
                                    .map(|tab| Tab::new().label(tab.label())),
                            ),
                    )
                    .child(div().flex_1())
                    .child(
                        Switch::new("activity-extended")
                            .small()
                            .label(t("activity.extended"))
                            .tooltip(t("activity.extended_hint"))
                            .checked(extended)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                let level = if *on { "debug" } else { "info" };
                                this.update_settings(cx, |s| {
                                    level.clone_into(&mut s.logging.level);
                                });
                            })),
                    )
                    .child(
                        button(
                            "activity-folder",
                            IconName::FolderOpen,
                            "activity.open_folder",
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.reveal_path(&this.services.paths.logs_dir());
                        })),
                    )
                    .child(
                        button(
                            "activity-audit",
                            IconName::Download,
                            "activity.export_audit",
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.export_audit(window, cx);
                        })),
                    )
                    .child(
                        button("activity-support", IconName::Package, "activity.support").on_click(
                            cx.listener(|this, _, window, cx| {
                                this.save_support_package(window, cx);
                            }),
                        ),
                    ),
            )
            .child(
                v_flex()
                    .id("activity-entries")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_3()
                    .py_1()
                    .when(empty, |this| {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(t("activity.empty")),
                        )
                    })
                    .children(rows),
            )
    }

    /// Una entrada; un clic muestra sus detalles (salida de git y hooks,
    /// comandos).
    fn activity_row(&self, entry: &ActivityEntry, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let color = match entry.level.as_str() {
            "error" => theme.danger,
            "warn" => theme.warning,
            _ => theme.foreground,
        };
        let muted = theme.muted_foreground;
        let time: SharedString = jiff::Timestamp::from_millisecond(entry.at_ms)
            .map_or_default(|ts| {
                ts.to_zoned_datetime(jiff::tz::TimeZone::system())
                    .strftime("%d/%m %H:%M:%S")
                    .to_string()
            })
            .into();
        let repo = entry
            .repository_id
            .filter(|_| self.activity.tab != ActivityTab::Repo || self.active_tab().is_none())
            .and_then(|id| self.home.repos.iter().find(|r| r.id == id))
            .map(|repo| repo.display_name().to_owned());
        let id = entry.id;
        let expanded = self.activity.expanded.contains(&id);
        let details = entry.details.clone().filter(|_| expanded);
        let has_details = entry.details.is_some();
        // La primera línea basta; el resto está en los detalles.
        let message = entry.message.lines().next().unwrap_or_default().to_owned();
        v_flex()
            .child(
                h_flex()
                    .id(("activity-entry", usize::try_from(id).unwrap_or_default()))
                    .gap_3()
                    .text_xs()
                    .when(has_details, |this| {
                        this.cursor_pointer()
                            .hover(|s| s.bg(theme.list_hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.activity.expanded.remove(&id) {
                                    this.activity.expanded.insert(id);
                                }
                                cx.notify();
                            }))
                    })
                    .child(div().w(px(12.)).flex_shrink_0().when(has_details, |this| {
                        this.child(
                            Icon::new(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .xsmall()
                            .text_color(muted),
                        )
                    }))
                    .child(div().flex_shrink_0().text_color(muted).child(time))
                    .when_some(repo, |this, repo| {
                        this.child(div().flex_shrink_0().text_color(muted).child(repo))
                    })
                    .child(div().min_w_0().truncate().text_color(color).child(message))
                    .when_some(entry.duration_ms, |this, ms| {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .text_color(muted)
                                .child(format_duration(ms)),
                        )
                    }),
            )
            .when_some(details, |this, details| {
                this.child(
                    div()
                        .pl_8()
                        .py_1()
                        .font_family(theme.mono_font_family.clone())
                        .text_xs()
                        .text_color(muted)
                        .child(details),
                )
            })
            .into_any_element()
    }
}

/// Escribe en el Activity Log una operación terminada: su texto, cuánto
/// tardó y, como detalles, los comandos y la salida.
pub(crate) fn log_operation(
    level: tracing::Level,
    repo_id: Option<i32>,
    message: &str,
    record: &freekraken_repo_state::OpRecord,
    output: &str,
) {
    let duration_ms = record.duration_ms;
    let mut details = String::new();
    for command in &record.commands {
        details.push_str("$ ");
        details.push_str(&freekraken_telemetry::audit::redact(command));
        details.push('\n');
    }
    details.push_str(output.trim());
    let details = details.trim_end();
    // El nivel de un evento es fijo en cada llamada.
    macro_rules! log {
        ($name:ident) => {
            tracing::$name!(target: ACTIVITY_TARGET, scope = "repo", repo_id, duration_ms, details, "{message}")
        };
    }
    if level == tracing::Level::ERROR {
        log!(error);
    } else if level == tracing::Level::WARN {
        log!(warn);
    } else {
        log!(info);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn durations_are_readable() {
        assert_eq!(format_duration(340), "340 ms");
        assert_eq!(format_duration(1_250), "1.2 s");
        assert_eq!(format_duration(125_000), "2 min 5 s");
    }

    #[test]
    fn the_support_settings_have_nothing_personal() {
        let mut settings = Settings::default();
        settings.git.proxy_url = Some("http://ana:clave@proxy".into());
        settings.git.git_path = Some("/home/ana/bin/git".into());
        settings.git.protected_branches = vec!["cliente-secreto".into()];
        settings.profile.git_name = Some("Ana".into());
        settings.tools.editor = Some("/home/ana/bin/ed".into());
        settings.diff.wrap = true;
        let text = freekraken_settings::to_toml(&shareable_settings(&settings)).unwrap();
        assert!(text.contains("wrap = true"), "{text}");
        for personal in ["Ana", "ana:clave", "/home/ana", "cliente-secreto"] {
            assert!(!text.contains(personal), "{text}");
        }
    }
}

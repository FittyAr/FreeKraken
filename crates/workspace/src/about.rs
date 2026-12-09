//! Diálogo «Acerca de»: versión y entorno, enlaces del proyecto,
//! actualizaciones, la licencia de FreeKraken y las de las librerías que
//! incluye.
//!
//! La lista de librerías (`third_party.tsv`) sale de `cargo tree` con las
//! dependencias normales del workspace para todas las plataformas. Un test
//! comprueba que esté al día; para regenerarla:
//! `UPDATE_THIRD_PARTY=1 cargo nextest run -p freekraken-workspace third_party`.

use std::rc::Rc;
use std::sync::LazyLock;

use freekraken_i18n::{t, t_count, t_with};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::switch::Switch;
use gpui::component::tab::{Tab, TabBar};
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div, px, uniform_list,
};

use crate::Workspace;
use crate::services::UpdateSupport;

/// Página web del proyecto.
const WEBSITE: &str = "https://freekraken.fitty.ar";
/// Licencias de FreeKraken, a elección de quien lo usa.
const LICENSE_MIT: &str = include_str!("../../../LICENSE-MIT");
const LICENSE_APACHE: &str = include_str!("../../../LICENSE-APACHE");
/// Librerías de terceros: `nombre\tversión\tlicencia\trepositorio`.
const THIRD_PARTY: &str = include_str!("../third_party.tsv");

/// Alto del contenido de cada página: igual en todas para que el diálogo
/// no cambie de tamaño al pasar de una a otra.
const PAGE_HEIGHT: f32 = 400.0;
const LIBRARY_ROW_HEIGHT: f32 = 26.0;

/// Una librería de terceros incluida en la app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Library {
    pub name: &'static str,
    pub version: &'static str,
    /// Expresión SPDX tal como la declara la librería.
    pub license: &'static str,
    pub repository: &'static str,
}

impl Library {
    fn matches(&self, filter: &str) -> bool {
        filter.is_empty()
            || self.name.to_lowercase().contains(filter)
            || self.license.to_lowercase().contains(filter)
    }
}

fn parse_libraries(text: &'static str) -> Vec<Library> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| {
            let mut fields = line.split('\t');
            Some(Library {
                name: fields.next()?,
                version: fields.next()?,
                license: fields.next()?,
                repository: fields.next().unwrap_or_default(),
            })
        })
        .collect()
}

/// Lo que la app incluye sin ser un crate: los logotipos de los
/// proveedores (`crates/ui/assets/logos`).
const BUNDLED_ASSETS: [Library; 1] = [Library {
    name: "simple-icons",
    version: "13.21.0",
    license: "CC0-1.0",
    repository: "https://github.com/simple-icons/simple-icons",
}];

pub(crate) fn libraries() -> &'static [Library] {
    static LIST: LazyLock<Vec<Library>> = LazyLock::new(|| {
        let mut list = parse_libraries(THIRD_PARTY);
        for asset in BUNDLED_ASSETS {
            let at = list.partition_point(|library| library.name < asset.name);
            list.insert(at, asset);
        }
        list
    });
    &LIST
}

/// Repositorio de las releases: el configurado o el oficial.
fn release_repo(configured: Option<&str>) -> &str {
    configured
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .unwrap_or(freekraken_updater::DEFAULT_REPO)
}

fn github_url(repo: &str, path: &str) -> String {
    format!("https://github.com/{repo}{path}")
}

/// Nombre legible del sistema operativo.
fn os_name() -> &'static str {
    match std::env::consts::OS {
        "linux" => "Linux",
        "windows" => "Windows",
        "macos" => "macOS",
        "freebsd" => "FreeBSD",
        other => other,
    }
}

/// Versión, sistema y git en texto plano, para pegarlo en un reporte. No
/// incluye rutas.
pub(crate) fn environment_report(git: Option<&str>) -> String {
    let mut version = env!("CARGO_PKG_VERSION").to_owned();
    if cfg!(debug_assertions) {
        version = format!("{version} ({})", t("about.dev_build"));
    }
    let target = freekraken_updater::current_target().unwrap_or(std::env::consts::ARCH);
    [
        format!("{} {version}", t("app.name")),
        format!("{}: {} ({target})", t("about.platform"), os_name()),
        format!(
            "{}: {}",
            t("about.git"),
            git.map_or_else(|| t("about.git_missing"), str::to_owned)
        ),
    ]
    .join("\n")
}

/// Estado de la búsqueda manual de actualizaciones.
#[derive(Debug, Clone, PartialEq, Eq)]
enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Installed(String),
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Info,
    License,
    Libraries,
}

impl Page {
    const ALL: [Self; 3] = [Self::Info, Self::License, Self::Libraries];

    fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|p| *p == self)
            .unwrap_or_default()
    }
}

impl Workspace {
    /// Abre el diálogo «Acerca de».
    pub fn open_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let git = self.base_git_cli().version();
        let workspace = cx.entity();
        let updates = self.services.updates.clone();
        let paths = (
            self.services.paths.data_dir.clone(),
            self.services.paths.config_dir.clone(),
        );
        let about = cx.new(|cx| AboutDialog::new(workspace, updates, git, paths, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(t("about.title"))
                .w(px(640.))
                .child(about.clone())
        });
    }
}

/// Contenido del diálogo.
struct AboutDialog {
    workspace: Entity<Workspace>,
    updates: UpdateSupport,
    git: Option<String>,
    data_dir: std::path::PathBuf,
    config_dir: std::path::PathBuf,
    page: Page,
    /// 0: MIT, 1: Apache 2.0.
    license: usize,
    update: UpdateStatus,
    filter: Entity<InputState>,
    /// Índices de las librerías que pasan el filtro.
    visible: Rc<[usize]>,
    _subscriptions: Vec<Subscription>,
}

impl AboutDialog {
    fn new(
        workspace: Entity<Workspace>,
        updates: UpdateSupport,
        git: Option<String>,
        (data_dir, config_dir): (std::path::PathBuf, std::path::PathBuf),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter =
            cx.new(|cx| InputState::new(window, cx).placeholder(t("about.libraries_filter")));
        let subscriptions = vec![
            cx.subscribe(&filter, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.refilter(cx);
                }
            }),
            // El interruptor de actualizaciones lee las preferencias.
            cx.observe(&workspace, |_, _, cx| cx.notify()),
        ];
        Self {
            workspace,
            updates,
            git,
            data_dir,
            config_dir,
            page: Page::Info,
            license: 0,
            update: UpdateStatus::Idle,
            filter,
            visible: (0..libraries().len()).collect(),
            _subscriptions: subscriptions,
        }
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let filter = self.filter.read(cx).value().trim().to_lowercase();
        self.visible = libraries()
            .iter()
            .enumerate()
            .filter(|(_, lib)| lib.matches(&filter))
            .map(|(ix, _)| ix)
            .collect();
        cx.notify();
    }

    fn check_updates(&mut self, cx: &mut Context<Self>) {
        let UpdateSupport::Builtin(runner) = self.updates.clone() else {
            return;
        };
        if self.update == UpdateStatus::Checking {
            return;
        }
        let repo = self.workspace.read(cx).settings.updates.repo.clone();
        self.update = UpdateStatus::Checking;
        cx.notify();
        let task = cx.background_spawn(async move { runner(repo.as_deref()) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.update = match result {
                    Ok(Some(version)) => UpdateStatus::Installed(version),
                    Ok(None) => UpdateStatus::UpToDate,
                    Err(message) => UpdateStatus::Failed(message),
                };
                cx.notify();
            });
        })
        .detach();
    }

    // ── Información ────────────────────────────────────────────────────────

    fn render_info(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let mut version = env!("CARGO_PKG_VERSION").to_owned();
        if cfg!(debug_assertions) {
            version = format!("{version} · {}", t("about.dev_build"));
        }
        let target = freekraken_updater::current_target().unwrap_or(std::env::consts::ARCH);
        let header = h_flex()
            .gap_3()
            .child(
                Icon::new(IconName::FolderGit2)
                    .size(px(40.))
                    .text_color(theme.primary),
            )
            .child(
                v_flex().child(div().text_xl().child(t("app.name"))).child(
                    div()
                        .text_sm()
                        .text_color(muted)
                        .child(t("about.description")),
                ),
            );

        let row = |label: String, value: AnyElement| {
            h_flex()
                .gap_3()
                .min_h(px(24.))
                .child(div().w(px(120.)).flex_none().text_color(muted).child(label))
                .child(div().flex_1().min_w_0().child(value))
        };
        let path_value = |id: &'static str, path: &std::path::Path| {
            let shown: SharedString = path.display().to_string().into();
            let path = path.to_path_buf();
            h_flex()
                .gap_1()
                .child(div().min_w_0().truncate().child(shown))
                .child(
                    Button::new(id)
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::FolderOpen))
                        .hint(t("about.reveal"))
                        .on_click(move |_, _, cx| cx.reveal_path(&path)),
                )
                .into_any_element()
        };
        let details = v_flex()
            .text_sm()
            .child(row(
                t("about.version"),
                div().child(version).into_any_element(),
            ))
            .child(row(
                t("about.platform"),
                div()
                    .child(format!("{} · {target}", os_name()))
                    .into_any_element(),
            ))
            .child(row(
                t("about.git"),
                div()
                    .when_none(&self.git, |d| d.text_color(theme.danger))
                    .child(self.git.clone().unwrap_or_else(|| t("about.git_missing")))
                    .into_any_element(),
            ))
            .child(row(
                t("about.config_dir"),
                path_value("about-reveal-config", &self.config_dir),
            ))
            .child(row(
                t("about.data_dir"),
                path_value("about-reveal-data", &self.data_dir),
            ));

        v_flex()
            .id("about-info")
            .size_full()
            .overflow_y_scroll()
            .gap_4()
            .child(header)
            .child(details)
            .child(self.render_links())
            .child(self.render_updates(cx))
            .into_any_element()
    }

    /// Enlaces del proyecto y copia de la versión para un reporte.
    fn render_links(&self) -> impl IntoElement + use<> {
        let link = |id: &'static str, icon: IconName, label: &str, url: String| {
            Button::new(id)
                .outline()
                .small()
                .icon(Icon::new(icon))
                .label(t(label))
                .on_click(move |_, _, cx| cx.open_url(&url))
        };
        let report = environment_report(self.git.as_deref());
        h_flex()
            .flex_wrap()
            .gap_2()
            .child(link(
                "about-website",
                IconName::Globe,
                "about.website",
                WEBSITE.to_owned(),
            ))
            .child(link(
                "about-source",
                IconName::FolderGit2,
                "about.source",
                github_url(freekraken_updater::DEFAULT_REPO, ""),
            ))
            .child(link(
                "about-report",
                IconName::Bug,
                "about.report",
                github_url(freekraken_updater::DEFAULT_REPO, "/issues/new"),
            ))
            .child(
                Button::new("about-copy")
                    .outline()
                    .small()
                    .icon(Icon::new(IconName::Copy))
                    .label(t("about.copy"))
                    .on_click(move |_, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(report.clone()));
                        crate::view::notify_info(window, t("about.copied"), cx);
                    }),
            )
    }

    fn render_updates(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let settings = &self.workspace.read(cx).settings.updates;
        let releases = github_url(release_repo(settings.repo.as_deref()), "/releases");
        let builtin = matches!(self.updates, UpdateSupport::Builtin(_));
        let status: Option<(String, Option<gpui::Hsla>)> = match (&self.updates, &self.update) {
            (UpdateSupport::Store, _) => Some((t("about.updates_store"), None)),
            (UpdateSupport::Unavailable, _) => Some((t("about.updates_dev"), None)),
            (UpdateSupport::Builtin(_), UpdateStatus::Idle) => None,
            (UpdateSupport::Builtin(_), UpdateStatus::Checking) => {
                Some((t("about.checking"), None))
            }
            (UpdateSupport::Builtin(_), UpdateStatus::UpToDate) => {
                Some((t("about.up_to_date"), Some(theme.success)))
            }
            (UpdateSupport::Builtin(_), UpdateStatus::Installed(version)) => Some((
                t_with("updates.ready", &[("version", version)]),
                Some(theme.success),
            )),
            (UpdateSupport::Builtin(_), UpdateStatus::Failed(message)) => {
                Some((message.clone(), Some(theme.danger)))
            }
        };
        let auto = settings.check;
        let workspace = self.workspace.clone();
        let checking = self.update == UpdateStatus::Checking;
        // Instalada aquí o por la búsqueda del arranque: se puede reiniciar.
        let restart = {
            let ws = self.workspace.read(cx);
            ws.can_restart()
                && (matches!(self.update, UpdateStatus::Installed(_))
                    || ws.installed_update().is_some())
        };
        let restart_target = self.workspace.clone();
        v_flex()
            .gap_2()
            .pt_3()
            .border_t_1()
            .border_color(theme.border)
            .child(div().text_sm().child(t("about.updates_title")))
            .when_some(status, |this, (text, color)| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(color.unwrap_or(theme.muted_foreground))
                        .child(text),
                )
            })
            .when(!matches!(self.updates, UpdateSupport::Store), |this| {
                this.child(
                    Switch::new("about-auto-update")
                        .checked(auto)
                        .label(t("about.auto_update"))
                        .on_click(move |checked, _, cx| {
                            let checked = *checked;
                            workspace.update(cx, |ws, cx| {
                                ws.update_settings(cx, |s| s.updates.check = checked);
                            });
                        }),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .when(builtin, |this| {
                        this.child(
                            Button::new("about-check-updates")
                                .primary()
                                .small()
                                .icon(Icon::new(IconName::RefreshCw))
                                .label(t("about.check_now"))
                                .loading(checking)
                                .disabled(checking)
                                .on_click(cx.listener(|this, _, _, cx| this.check_updates(cx))),
                        )
                    })
                    .when(restart, |this| {
                        this.child(
                            Button::new("about-restart")
                                .small()
                                .icon(Icon::new(IconName::RefreshCw))
                                .label(t("updates.restart_now"))
                                .on_click(move |_, window, cx| {
                                    restart_target.update(cx, |ws, cx| ws.restart_now(window, cx));
                                }),
                        )
                    })
                    .child(
                        Button::new("about-releases")
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::ExternalLink))
                            .label(t("about.release_notes"))
                            .on_click(move |_, _, cx| cx.open_url(&releases)),
                    ),
            )
    }

    // ── Licencia ───────────────────────────────────────────────────────────

    fn render_license(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let text = if self.license == 0 {
            LICENSE_MIT
        } else {
            LICENSE_APACHE
        };
        v_flex()
            .size_full()
            .gap_3()
            .child(div().text_sm().child(t("about.license_summary")))
            .child(
                TabBar::new("about-license-tabs")
                    .segmented()
                    .small()
                    .selected_index(self.license)
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        this.license = *ix;
                        cx.notify();
                    }))
                    .child(Tab::new().label(t("about.license_mit")))
                    .child(Tab::new().label(t("about.license_apache"))),
            )
            .child(
                div()
                    .id(("about-license-text", self.license))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.muted)
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .child(text),
            )
            .into_any_element()
    }

    // ── Librerías ──────────────────────────────────────────────────────────

    fn render_libraries(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let visible = self.visible.clone();
        let list: AnyElement = if visible.is_empty() {
            div()
                .flex_1()
                .p_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(t("about.libraries_none"))
                .into_any_element()
        } else {
            uniform_list("about-libraries", visible.len(), move |range, _, cx| {
                range
                    .filter_map(|ix| {
                        let lib = libraries().get(*visible.get(ix)?)?;
                        Some(library_row(ix, lib, cx))
                    })
                    .collect()
            })
            .flex_1()
            .min_h_0()
            .into_any_element()
        };
        v_flex()
            .size_full()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .child(t_count("about.libraries_intro", libraries().len(), &[])),
            )
            .child(Input::new(&self.filter).small().cleanable(true))
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .child(list),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t("about.libraries_hint")),
            )
            .into_any_element()
    }
}

/// Una fila de la lista de librerías: abre su repositorio al hacer clic.
fn library_row(ix: usize, lib: &'static Library, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let has_repo = !lib.repository.is_empty();
    h_flex()
        .id(("about-library", ix))
        .w_full()
        .h(px(LIBRARY_ROW_HEIGHT))
        .px_2()
        .gap_2()
        .text_sm()
        .when(has_repo, |row| {
            row.cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .on_click(move |_, _, cx| cx.open_url(lib.repository))
        })
        .child(div().min_w_0().truncate().child(lib.name))
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(lib.version),
        )
        .child(div().flex_1())
        .child(
            div()
                .min_w_0()
                .max_w(px(260.))
                .truncate()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(lib.license),
        )
        .when(has_repo, |row| {
            row.child(
                Icon::new(IconName::ExternalLink)
                    .xsmall()
                    .text_color(theme.muted_foreground),
            )
        })
        .into_any_element()
}

/// Pestaña con icono y texto (con `Tab::icon` solo se vería el icono).
fn page_tab(icon: IconName, label: &str) -> Tab {
    Tab::new()
        .prefix(Icon::new(icon).small().ml_2())
        .label(t(label))
}

impl Render for AboutDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.page {
            Page::Info => self.render_info(cx),
            Page::License => self.render_license(cx),
            Page::Libraries => self.render_libraries(cx),
        };
        v_flex()
            .gap_3()
            .child(
                TabBar::new("about-tabs")
                    .underline()
                    .selected_index(self.page.index())
                    .on_click(cx.listener(|this, ix: &usize, window, cx| {
                        this.page = Page::ALL.get(*ix).copied().unwrap_or(Page::Info);
                        if this.page == Page::Libraries {
                            this.filter.update(cx, |input, cx| input.focus(window, cx));
                        }
                        cx.notify();
                    }))
                    .children([
                        page_tab(IconName::Info, "about.tab_info"),
                        page_tab(IconName::Scale, "about.tab_license"),
                        page_tab(IconName::Package, "about.tab_libraries"),
                    ]),
            )
            .child(div().h(px(PAGE_HEIGHT)).child(content))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn every_library_has_name_version_and_license() {
        let all = libraries();
        assert!(all.len() > 100, "solo {} librerías", all.len());
        for lib in all {
            assert!(!lib.name.is_empty(), "{lib:?}");
            assert!(
                lib.version.starts_with(|c: char| c.is_ascii_digit()),
                "{lib:?}"
            );
            assert!(!lib.license.is_empty(), "{lib:?} no declara licencia");
            assert!(
                lib.repository.is_empty() || lib.repository.starts_with("http"),
                "{lib:?}"
            );
        }
        // Las de la propia app no están en la lista.
        assert!(!all.iter().any(|lib| lib.name.starts_with("freekraken")));
        // Los logotipos de los proveedores, sí.
        assert!(
            all.iter()
                .any(|lib| lib.name == "simple-icons" && lib.license == "CC0-1.0")
        );
    }

    #[test]
    fn the_filter_matches_name_or_license() {
        let lib = Library {
            name: "gix-hash",
            version: "1.0.0",
            license: "MIT OR Apache-2.0",
            repository: "",
        };
        assert!(lib.matches(""));
        assert!(lib.matches("gix"));
        assert!(lib.matches("apache"));
        assert!(!lib.matches("mpl"));
    }

    #[test]
    fn the_report_has_no_paths() {
        let report = environment_report(Some("2.47.1"));
        assert!(report.contains(env!("CARGO_PKG_VERSION")), "{report}");
        assert!(report.contains("2.47.1"), "{report}");
        assert!(!report.contains('/') && !report.contains('\\'), "{report}");
    }

    #[test]
    fn releases_use_the_configured_repo() {
        assert_eq!(release_repo(Some("  ")), freekraken_updater::DEFAULT_REPO);
        assert_eq!(release_repo(Some("otra/app")), "otra/app");
    }

    #[test]
    fn both_licenses_are_bundled() {
        assert!(LICENSE_MIT.contains("MIT License") || LICENSE_MIT.contains("Permission"));
        assert!(LICENSE_APACHE.contains("Apache License"));
    }

    /// Lista de `cargo tree`: dependencias normales (no de build ni de
    /// tests) de todo el workspace, para todas las plataformas.
    fn dependency_tree() -> String {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
        let output = std::process::Command::new(cargo)
            .args([
                "tree",
                // El CI pone CARGO_TERM_COLOR=always, que colorea la marca `(*)`.
                "--color",
                "never",
                "--workspace",
                "--locked",
                "--edges",
                "normal",
                "--target",
                "all",
                "--prefix",
                "none",
                "--format",
                "{p}\t{l}\t{r}",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .expect("cargo tree");
        assert!(
            output.status.success(),
            "cargo tree falló: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut rows = BTreeSet::new();
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let line = line.trim_end().trim_end_matches(" (*)");
            let mut fields = line.split('\t');
            let (Some(package), license, repository) = (
                fields.next(),
                fields.next().unwrap_or_default(),
                fields.next().unwrap_or_default(),
            ) else {
                continue;
            };
            let package = package.trim_end_matches(" (proc-macro)");
            // Los crates del workspace llevan su ruta entre paréntesis.
            if package.ends_with(')') {
                continue;
            }
            let Some((name, version)) = package.split_once(" v") else {
                continue;
            };
            rows.insert(format!("{name}\t{version}\t{license}\t{repository}"));
        }
        rows.into_iter().map(|row| row + "\n").collect()
    }

    /// `third_party.tsv` refleja las dependencias actuales.
    #[test]
    fn third_party_list_is_up_to_date() {
        let current = dependency_tree();
        if std::env::var_os("UPDATE_THIRD_PARTY").is_some() {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("third_party.tsv");
            std::fs::write(path, &current).expect("escribir third_party.tsv");
            return;
        }
        // En Windows el checkout puede convertir los saltos de línea a CRLF.
        let saved: Vec<&str> = THIRD_PARTY.lines().collect();
        let expected: Vec<&str> = current.lines().collect();
        let first_diff = saved
            .iter()
            .zip(&expected)
            .find(|(a, b)| a != b)
            .map(|(a, b)| format!("guardada: {a}\nactual:   {b}"));
        assert!(
            saved == expected,
            "third_party.tsv está desactualizado ({} líneas guardadas, {} actuales; {}); \
             regenerarlo con UPDATE_THIRD_PARTY=1 cargo nextest run -p freekraken-workspace \
             third_party",
            saved.len(),
            expected.len(),
            first_diff.unwrap_or_else(|| "difieren al final".to_owned()),
        );
    }
}

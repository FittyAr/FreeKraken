//! Editor y terminal integrados, apps externas («Abrir con…») y
//! mantenimiento del repo.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use freekraken_editor_view::{EditorEvent, FileEditor};
use freekraken_i18n::{t, t_with};
use freekraken_launcher::{AppKind, ExternalApp, custom_app, detect};
use freekraken_repo_state::Operation;
use freekraken_telemetry::ACTIVITY_TARGET;
use freekraken_terminal_view::{TerminalEvent, TerminalOptions, TerminalView};
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window, div,
};

use crate::Workspace;
use crate::ref_menu::MenuAction;

/// Una terminal del panel.
pub struct TerminalSlot {
    pub view: Entity<TerminalView>,
    /// Número para nombrarla mientras el shell no ponga un título.
    pub number: usize,
    /// Nombre del agente de código que corre en ella, si lo hay.
    pub agent: Option<String>,
    _subscription: gpui::Subscription,
}

/// App externa elegida en los ajustes (id detectado o línea de comando) o
/// la primera que se encuentre.
pub(crate) fn preferred_app(kind: AppKind, choice: Option<&str>) -> Option<ExternalApp> {
    let detected = detect(kind);
    match choice.map(str::trim).filter(|c| !c.is_empty()) {
        Some(choice) => detected
            .iter()
            .find(|app| app.id == choice)
            .cloned()
            .or_else(|| custom_app(kind, choice)),
        None => detected.into_iter().next(),
    }
}

impl Workspace {
    fn active_root(&self, cx: &gpui::App) -> Option<PathBuf> {
        Some(self.active_tab()?.repo.read(cx).path().to_path_buf())
    }

    fn launch_external(
        &self,
        kind: AppKind,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let choice = match kind {
            AppKind::Editor => self.settings.tools.editor.as_deref(),
            AppKind::Terminal => self.settings.tools.terminal.as_deref(),
        };
        let Some(app) = preferred_app(kind, choice) else {
            let key = match kind {
                AppKind::Editor => "tools.no_editor",
                AppKind::Terminal => "tools.no_terminal",
            };
            crate::view::notify_error(window, t(key), cx);
            return;
        };
        self.launch_app(&app, path, window, cx);
    }

    #[allow(
        clippy::unused_self,
        reason = "método de la vista para usar desde los menús"
    )]
    fn launch_app(
        &self,
        app: &ExternalApp,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match app.launch(path) {
            Ok(()) => tracing::info!(
                target: ACTIVITY_TARGET,
                "{}",
                t_with("tools.opened", &[("app", &app.name)])
            ),
            Err(err) => crate::view::notify_error(
                window,
                t_with(
                    "tools.failed",
                    &[("app", &app.name), ("error", &err.to_string())],
                ),
                cx,
            ),
        }
    }

    /// Abre `path` (o la carpeta del repo) en el editor externo.
    pub fn open_in_editor(
        &mut self,
        path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(path) = path.or_else(|| self.active_root(cx)) {
            self.launch_external(AppKind::Editor, &path, window, cx);
        }
    }

    /// Abre la carpeta del repo en la terminal externa.
    pub fn open_in_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(root) = self.active_root(cx) {
            self.launch_external(AppKind::Terminal, &root, window, cx);
        }
    }

    /// Entradas «Abrir con…» para `path`: cada editor detectado.
    pub(crate) fn open_with_entries(path: &Path) -> Vec<Option<(String, MenuAction)>> {
        detect(AppKind::Editor)
            .into_iter()
            .map(|app| {
                let path = path.to_path_buf();
                let label = t_with("tools.open_with", &[("app", &app.name)]);
                let action: MenuAction = Rc::new(move |this: &mut Workspace, window, cx| {
                    this.launch_app(&app, &path, window, cx);
                });
                Some((label, action))
            })
            .collect()
    }

    // ── Editor integrado ───────────────────────────────────────────────────

    /// Abre un archivo del repo activo (ruta relativa o absoluta) en el
    /// editor integrado.
    pub fn edit_file(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let root = tab.repo.read(cx).path().to_path_buf();
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            root.join(path)
        };
        let editor = tab.editor.clone();
        editor.update(cx, |editor, cx| editor.open(absolute, window, cx));
        cx.notify();
    }

    /// Editor del repo activo (para tests).
    pub fn active_editor(&self) -> Option<Entity<FileEditor>> {
        self.active_tab().map(|tab| tab.editor.clone())
    }

    pub(crate) fn on_editor_event(
        &mut self,
        event: &EditorEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            EditorEvent::Closed => {
                if let Some(tab) = self.active_tab() {
                    let (_, focus) = tab.center(cx);
                    window.focus(&focus, cx);
                }
                cx.notify();
            }
            EditorEvent::Saved(path) | EditorEvent::SaveAndStage(path) => {
                tracing::info!(
                    target: ACTIVITY_TARGET,
                    "{}",
                    t_with("editor.saved", &[("path", &path.display().to_string())])
                );
                let Some(tab) = self.active_tab() else { return };
                let repo = tab.repo.clone();
                if matches!(event, EditorEvent::SaveAndStage(_)) {
                    let root = repo.read(cx).path().to_path_buf();
                    let relative = path.strip_prefix(&root).unwrap_or(path).to_path_buf();
                    self.run_on(&repo, Operation::Stage(vec![relative]), cx);
                } else {
                    repo.update(cx, freekraken_repo_state::Repository::refresh_status);
                }
            }
        }
    }

    // ── Terminal integrada ─────────────────────────────────────────────────

    pub fn is_terminal_open(&self) -> bool {
        self.terminal_open
    }

    /// Muestra u oculta la terminal del repo activo (la crea la primera vez).
    pub fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_open = !self.terminal_open;
        if self.terminal_open {
            self.ensure_terminal(window, cx);
        } else if let Some(tab) = self.active_tab() {
            let (_, focus) = tab.center(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Da el foco a la terminal visible de la pestaña activa; si no tiene
    /// ninguna, la crea.
    pub(crate) fn ensure_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        match tab.terminals.get(tab.active_terminal) {
            Some(slot) => {
                let focus = slot.view.focus_handle(cx);
                window.focus(&focus, cx);
            }
            None => self.new_terminal(window, cx),
        }
    }

    /// Abre otra terminal en la carpeta del repo activo y la muestra.
    pub fn new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.spawn_terminal(ix, None, window, cx);
        }
    }

    /// Abre una terminal en la pestaña `ix` y la muestra. Con `agent`
    /// (nombre y programa con sus argumentos), lanza ese programa en lugar
    /// del shell.
    pub(crate) fn spawn_terminal(
        &mut self,
        ix: usize,
        agent: Option<(String, Vec<String>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(ix) else { return };
        let (agent, command) = agent.unzip();
        let options = TerminalOptions {
            cwd: tab.repo.read(cx).path().to_path_buf(),
            shell: self.settings.terminal.shell.clone(),
            font_size: self.settings.terminal.font_size.clamp(8.0, 32.0),
            scrollback: usize::try_from(self.settings.terminal.scrollback).unwrap_or(10_000),
            announce_output: self.settings.terminal.announce_output,
            // Al terminar el agente, la terminal sigue con el shell.
            shell_after_command: command.is_some(),
            command,
        };
        let spawn = self.services.spawn_shells;
        let view = cx.new(|cx| {
            if spawn {
                TerminalView::new(&options, cx)
            } else {
                TerminalView::without_shell(&options, cx)
            }
        });
        if let Some(err) = view.read(cx).error() {
            tracing::warn!(%err, "no se pudo lanzar el shell");
        }
        let subscription = cx.subscribe(&view, |this, _, event: &TerminalEvent, cx| {
            this.on_terminal_event(event, cx);
        });
        let focus = view.focus_handle(cx);
        let Some(tab) = self.tabs.get_mut(ix) else {
            return;
        };
        let number = tab.terminals.iter().map(|t| t.number).max().unwrap_or(0) + 1;
        tab.terminals.push(TerminalSlot {
            view,
            number,
            agent,
            _subscription: subscription,
        });
        tab.active_terminal = tab.terminals.len() - 1;
        self.terminal_open = true;
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Muestra otra terminal de la pestaña activa.
    pub fn select_terminal(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|ix| self.tabs.get_mut(ix)) else {
            return;
        };
        if index < tab.terminals.len() {
            tab.active_terminal = index;
            self.ensure_terminal(window, cx);
            cx.notify();
        }
    }

    /// Cierra una terminal (y su shell). Sin terminales, se oculta el panel.
    pub fn close_terminal(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|ix| self.tabs.get_mut(ix)) else {
            return;
        };
        if index >= tab.terminals.len() {
            return;
        }
        tab.terminals.remove(index);
        if tab.active_terminal >= index && tab.active_terminal > 0 {
            tab.active_terminal -= 1;
        }
        if tab.terminals.is_empty() {
            self.terminal_open = false;
            let (_, focus) = tab.center(cx);
            window.focus(&focus, cx);
        } else {
            self.ensure_terminal(window, cx);
        }
        cx.notify();
    }

    /// Terminales de la pestaña activa: (título, terminó) de cada una y la
    /// visible.
    pub fn terminal_titles(&self, cx: &gpui::App) -> (Vec<(String, bool)>, usize) {
        self.active_tab().map_or_else(
            || (Vec::new(), 0),
            |tab| {
                let titles = tab
                    .terminals
                    .iter()
                    .map(|slot| {
                        let view = slot.view.read(cx);
                        let title = if let Some(agent) = &slot.agent {
                            agent.clone()
                        } else if view.title().trim().is_empty() {
                            t_with("terminal.tab", &[("n", &slot.number.to_string())])
                        } else {
                            view.title().trim().to_owned()
                        };
                        (title, view.has_exited())
                    })
                    .collect();
                (titles, tab.active_terminal)
            },
        )
    }

    /// Panel de terminales: una pestaña por terminal, botones para abrir otra
    /// y ocultar el panel, y la terminal visible.
    pub(crate) fn render_terminal_panel(
        &self,
        terminal: Entity<TerminalView>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (titles, active) = self.terminal_titles(cx);
        let theme = cx.theme();
        let tabs = titles.into_iter().enumerate().map(|(ix, (title, exited))| {
            let selected = ix == active;
            h_flex()
                .id(("terminal-tab", ix))
                .gap_1()
                .pl_2()
                .pr_1()
                .h_full()
                .max_w_48()
                .border_r_1()
                .border_color(theme.border)
                .when(selected, |this| this.bg(theme.background))
                .text_color(if exited || !selected {
                    theme.muted_foreground
                } else {
                    theme.foreground
                })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_terminal(ix, window, cx);
                }))
                .child(Icon::new(IconName::SquareTerminal).xsmall())
                .child(div().flex_1().min_w_0().truncate().text_xs().child(title))
                .child(
                    Button::new(("terminal-close", ix))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::X))
                        .hint(t("terminal.close"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_terminal(ix, window, cx);
                        })),
                )
        });
        v_flex()
            .size_full()
            .border_t_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .h_7()
                    .flex_shrink_0()
                    .bg(theme.secondary)
                    .border_b_1()
                    .border_color(theme.border)
                    .children(tabs)
                    .child(
                        Button::new("terminal-new")
                            .ghost()
                            .xsmall()
                            .mx_1()
                            .icon(Icon::new(IconName::Plus))
                            .hint(t("terminal.new"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.new_terminal(window, cx);
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("terminal-hide")
                            .ghost()
                            .xsmall()
                            .mr_1()
                            .icon(Icon::new(IconName::ChevronDown))
                            .hint(t("terminal.hide"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_terminal(window, cx);
                            })),
                    ),
            )
            .child(div().flex_1().min_h_0().child(terminal))
    }

    /// Guarda el alto del panel de terminales tras arrastrar su borde.
    pub(crate) fn set_terminal_height(&mut self, height: f32, cx: &mut Context<Self>) {
        let height = height.clamp(120.0, 4000.0).round();
        if (self.settings.terminal.panel_height - height).abs() >= 1.0 {
            self.update_settings(cx, |s| s.terminal.panel_height = height);
        }
    }

    /// Atiende lo que llega por la línea de comandos, otra instancia o un
    /// enlace `freekraken://`.
    pub fn handle_requests(
        &mut self,
        requests: Vec<freekraken_launcher::Request>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut paths = Vec::new();
        for request in requests {
            match request {
                freekraken_launcher::Request::Open(path) => paths.push(path),
                freekraken_launcher::Request::Clone { url, branch } => {
                    self.open_clone_dialog_with(Some(url), branch, window, cx);
                }
                freekraken_launcher::Request::Focus => {}
            }
        }
        if !paths.is_empty() {
            self.open_paths(paths, window, cx);
        }
        window.activate_window();
    }

    /// Mantenimiento del repo activo.
    pub(crate) fn run_maintenance(&mut self, cx: &mut Context<Self>) {
        self.run_operation(Operation::Maintenance, cx);
    }

    /// `git gc` en el repo activo.
    pub(crate) fn run_gc(&mut self, cx: &mut Context<Self>) {
        self.run_operation(Operation::Gc, cx);
    }

    #[allow(clippy::unused_self, reason = "firma de los manejadores de eventos")]
    pub(crate) fn on_terminal_event(&mut self, event: &TerminalEvent, cx: &mut Context<Self>) {
        // El título y el fin del shell se ven en las pestañas del panel (y
        // el fin de un agente, en su tarjeta).
        if matches!(
            event,
            TerminalEvent::Exited | TerminalEvent::CommandExited | TerminalEvent::TitleChanged(_)
        ) {
            cx.notify();
        }
    }
}

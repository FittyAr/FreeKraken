//! Editor y terminal integrados, apps externas («Abrir con…») y
//! mantenimiento del repo.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use freekraken_editor_view::{EditorEvent, FileEditor};
use freekraken_i18n::{t, t_with};
use freekraken_launcher::{AppKind, ExternalApp, custom_app, detect};
use freekraken_repo_state::Operation;
use freekraken_telemetry::ACTIVITY_TARGET;
use freekraken_terminal_view::{CursorShape, TerminalEvent, TerminalOptions, TerminalView};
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

/// Opciones de una terminal con el shell en `cwd`, según las preferencias.
fn terminal_options(
    settings: &freekraken_settings::TerminalSettings,
    cwd: PathBuf,
) -> TerminalOptions {
    TerminalOptions {
        cwd,
        shell: settings.shell.clone(),
        font_size: settings.font_size.clamp(8.0, 32.0),
        line_height: settings.line_height.clamp(1.0, 2.0),
        scrollback: usize::try_from(settings.scrollback).unwrap_or(10_000),
        announce_output: settings.announce_output,
        command: None,
        font_family: settings.font_family.clone(),
        cursor: match settings.cursor {
            freekraken_settings::TerminalCursor::Block => CursorShape::Block,
            freekraken_settings::TerminalCursor::Bar => CursorShape::Bar,
            freekraken_settings::TerminalCursor::Underline => CursorShape::Underline,
        },
        shell_after_command: false,
    }
}

impl Workspace {
    fn active_root(&self, cx: &gpui::App) -> Option<PathBuf> {
        Some(self.active_tab()?.repo.read(cx).path().to_path_buf())
    }

    fn launch_external(
        &mut self,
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
            // Sin ninguna detectada ni elegida (ERR-01).
            let retry: MenuAction = {
                let path = path.to_path_buf();
                Rc::new(move |this: &mut Self, window, cx| {
                    this.launch_external(kind, &path, window, cx);
                })
            };
            self.offer_missing_app(
                &crate::error_dialogs::MissingApp::NotFound(kind),
                Some(retry),
                window,
                cx,
            );
            return;
        };
        self.launch_app(&app, path, window, cx);
    }

    fn launch_app(
        &mut self,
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
            // La app elegida no arranca (desinstalada, ruta mal escrita…):
            // se ofrece reintentar o elegir otra (ERR-01).
            Err(err) => {
                let retry: MenuAction = {
                    let (app, path) = (app.clone(), path.to_path_buf());
                    Rc::new(move |this: &mut Self, window, cx| {
                        this.launch_app(&app, &path, window, cx);
                    })
                };
                self.offer_missing_app(
                    &crate::error_dialogs::MissingApp::Failed {
                        kind: app.kind,
                        name: app.name.clone(),
                        error: err.to_string(),
                    },
                    Some(retry),
                    window,
                    cx,
                );
            }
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
            EditorEvent::NewFileRequested(dir) => {
                self.prompt_new_file(dir.as_deref(), window, cx);
            }
            EditorEvent::DeleteRequested(path) => {
                self.confirm_delete_file(path.clone(), window, cx);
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

    /// Pide la ruta de un archivo nuevo (relativa al repo; con `dir`, se
    /// propone esa carpeta), lo crea vacío y lo abre en el editor.
    pub fn prompt_new_file(
        &mut self,
        dir: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.active_root(cx) else {
            return;
        };
        let initial = dir
            .and_then(|dir| dir.strip_prefix(&root).ok())
            .filter(|rel| !rel.as_os_str().is_empty())
            .map_or_default(|rel| format!("{}/", rel.to_string_lossy().replace('\\', "/")));
        self.prompt_text(
            t("editor.new_file_title"),
            t("editor.new_file_placeholder"),
            initial,
            Rc::new(|this, value, window, cx| {
                this.create_file(Path::new(value.trim()), window, cx);
            }),
            window,
            cx,
        );
    }

    /// Crea `relative` (vacío) en el repo activo y lo abre en el editor.
    pub fn create_file(&mut self, relative: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.clone();
        let git = repo.read(cx).git().clone();
        match git.create_file(relative) {
            Ok(path) => {
                tracing::info!(
                    target: ACTIVITY_TARGET,
                    "{}",
                    t_with("editor.created", &[("path", &relative.display().to_string())])
                );
                repo.update(cx, freekraken_repo_state::Repository::refresh_status);
                self.edit_file(&path, window, cx);
            }
            Err(err) => crate::view::notify_error(
                window,
                t_with("editor.create_failed", &[("error", &err.to_string())]),
                cx,
            ),
        }
    }

    /// Pide confirmación y borra `path` (a la papelera si está activada).
    pub(crate) fn confirm_delete_file(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let body = if self.services.git_trash {
            t_with("editor.delete_body_trash", &[("file", &name)])
        } else {
            t_with("editor.delete_body", &[("file", &name)])
        };
        self.confirm(
            t("editor.delete_title"),
            body,
            t("editor.delete_ok"),
            true,
            Rc::new(
                move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                    this.delete_file(&path, window, cx);
                },
            ),
            window,
            cx,
        );
    }

    /// Borra `path` del repo activo; si estaba abierto en el editor, lo
    /// cierra sin guardar.
    pub fn delete_file(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let trash = self.services.git_trash;
        self.delete_file_with(path, trash, window, cx);
    }

    /// Borra `path`, a la papelera o no. Si la papelera falla, ofrece
    /// reintentar o borrarlo definitivamente (ERR-01).
    fn delete_file_with(
        &mut self,
        path: &Path,
        trash: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let (repo, editor) = (tab.repo.clone(), tab.editor.clone());
        let root = repo.read(cx).path().to_path_buf();
        let relative = path.strip_prefix(&root).unwrap_or(path).to_path_buf();
        let mut git = repo.read(cx).git().clone();
        if !trash {
            git = git.without_trash();
        }
        match git.delete_file(&relative) {
            Ok(()) => {
                let absolute = root.join(&relative);
                if editor.read(cx).path() == Some(absolute.as_path()) {
                    editor.update(cx, freekraken_editor_view::FileEditor::discard);
                }
                tracing::info!(
                    target: ACTIVITY_TARGET,
                    "{}",
                    t_with("editor.deleted", &[("path", &relative.display().to_string())])
                );
                repo.update(cx, freekraken_repo_state::Repository::refresh_status);
            }
            Err(err) if freekraken_git_cli::trash_failed(&err) => {
                let absolute = root.join(&relative);
                let attempt = |trash: bool| -> MenuAction {
                    let absolute = absolute.clone();
                    Rc::new(move |this: &mut Self, window, cx| {
                        this.delete_file_with(&absolute, trash, window, cx);
                    })
                };
                self.offer_trash_failed(
                    relative.display().to_string(),
                    err.to_string(),
                    attempt(true),
                    attempt(false),
                    window,
                    cx,
                );
            }
            Err(err) => crate::view::notify_error(
                window,
                t_with("editor.delete_failed", &[("error", &err.to_string())]),
                cx,
            ),
        }
    }

    /// Si algún editor tiene cambios sin guardar, lo muestra, pregunta qué
    /// hacer con ellos y devuelve `true` (quien llama no debe seguir).
    pub fn warn_unsaved_edits(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(ix) = self
            .tabs
            .iter()
            .position(|tab| tab.editor.read(cx).is_dirty(cx))
        else {
            return false;
        };
        if self.active != Some(ix) {
            self.activate_tab(ix, window, cx);
        }
        self.home.open = false;
        let editor = self.tabs[ix].editor.clone();
        editor.update(cx, freekraken_editor_view::FileEditor::close);
        crate::view::notify_warning(window, t("editor.unsaved_warning"), cx);
        cx.notify();
        true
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

    /// Aplica las preferencias de la terminal a las que ya están abiertas.
    pub(crate) fn restyle_terminals(&self, cx: &mut Context<Self>) {
        for slot in self.tabs.iter().flat_map(|t| &t.terminals) {
            slot.view.update(cx, |view, cx| {
                let options = terminal_options(&self.settings.terminal, PathBuf::new());
                view.restyle(&options, cx);
            });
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
        let cwd = tab.repo.read(cx).path().to_path_buf();
        let options = TerminalOptions {
            // Al terminar el agente, la terminal sigue con el shell.
            shell_after_command: command.is_some(),
            command,
            ..terminal_options(&self.settings.terminal, cwd)
        };
        let spawn = self.services.spawn_shells;
        let repo = tab.repo.downgrade();
        let view = cx.new(|cx| {
            let mut view = if spawn {
                TerminalView::new(&options, cx)
            } else {
                TerminalView::without_shell(&options, cx)
            };
            view.set_words_source(Rc::new(move |cx: &gpui::App| git_words(&repo, cx)));
            view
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

    /// Cierra todas las terminales de la pestaña activa (y sus shells).
    pub fn close_all_terminals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|ix| self.tabs.get_mut(ix)) else {
            return;
        };
        tab.terminals.clear();
        tab.active_terminal = 0;
        self.terminal_open = false;
        let (_, focus) = tab.center(cx);
        window.focus(&focus, cx);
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
                    .child({
                        let terminal = terminal.clone();
                        Button::new("terminal-complete")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Sparkles))
                            .hint(t("terminal.complete_hint"))
                            .on_click(move |_, window, cx| {
                                terminal.update(cx, TerminalView::complete_git);
                                let focus = terminal.focus_handle(cx);
                                window.focus(&focus, cx);
                            })
                    })
                    .child(
                        Button::new("terminal-kill-all")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Trash))
                            .hint(t("terminal.kill_all"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_all_terminals(window, cx);
                            })),
                    )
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
                freekraken_launcher::Request::Show { path, target } => {
                    let loaded = self.tabs.iter().position(|tab| {
                        let repo = tab.repo.read(cx);
                        repo.snapshot().is_some()
                            && crate::tabs::normalize(&path)
                                .starts_with(crate::tabs::normalize(repo.path()))
                    });
                    if let Some(ix) = loaded {
                        self.activate_tab(ix, window, cx);
                        let repo = self.tabs[ix].repo.clone();
                        self.show_link_target(&repo, &target, window, cx);
                    } else {
                        self.pending_links.push((path.clone(), target));
                        paths.push(path);
                    }
                }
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

    /// El repo `repo` ya cargó: aplica los enlaces que lo esperaban.
    pub(crate) fn apply_pending_links(
        &mut self,
        repo: &Entity<freekraken_repo_state::Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending_links.is_empty() || repo.read(cx).snapshot().is_none() {
            return;
        }
        let root = crate::tabs::normalize(repo.read(cx).path());
        let (ready, waiting) = std::mem::take(&mut self.pending_links)
            .into_iter()
            .partition(|(path, _)| crate::tabs::normalize(path).starts_with(&root));
        self.pending_links = waiting;
        let ready: Vec<(PathBuf, freekraken_launcher::LinkTarget)> = ready;
        if ready.is_empty() {
            return;
        }
        if let Some(ix) = self.tabs.iter().position(|tab| tab.repo == *repo)
            && self.active != Some(ix)
        {
            self.activate_tab(ix, window, cx);
        }
        for (_, target) in ready {
            self.show_link_target(repo, &target, window, cx);
        }
    }

    /// Muestra lo que pide un enlace en el repo `repo` (que es el activo):
    /// selecciona la rama en el grafo, abre el PR o el archivo.
    fn show_link_target(
        &mut self,
        repo: &Entity<freekraken_repo_state::Repository>,
        target: &freekraken_launcher::LinkTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.home.open = false;
        if let Some(branch) = &target.branch {
            let tip = repo.read(cx).snapshot().and_then(|snapshot| {
                let refs = &snapshot.refs;
                refs.branches
                    .iter()
                    .find(|b| b.name == *branch)
                    .map(|b| b.target)
                    .or_else(|| {
                        refs.remote_branches
                            .iter()
                            .find(|b| b.short_name() == *branch || b.name == *branch)
                            .map(|b| b.target)
                    })
            });
            match tip {
                Some(oid) => repo.update(cx, |repo, cx| {
                    repo.select(freekraken_repo_state::NodeId::Commit(oid), cx);
                }),
                None => crate::view::notify_error(
                    window,
                    t_with("tools.link_branch_missing", &[("branch", branch)]),
                    cx,
                ),
            }
        }
        if let Some(number) = target.pr {
            self.right_open = true;
            self.open_pull(number, window, cx);
        }
        if let Some(file) = &target.file {
            self.edit_file(file, window, cx);
        }
        cx.notify();
    }

    /// Mantenimiento del repo activo.
    pub(crate) fn run_maintenance(&mut self, cx: &mut Context<Self>) {
        self.run_operation(Operation::Maintenance, cx);
    }

    /// Si el repo de la pestaña `ix` tiene el mantenimiento programado.
    pub(crate) fn maintenance_scheduled(&self, ix: usize, cx: &gpui::App) -> bool {
        self.tabs
            .get(ix)
            .is_some_and(|tab| tab.repo.read(cx).git().maintenance_scheduled())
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

/// Ramas, etiquetas y remotos del repo para completar órdenes `git` en la
/// terminal.
fn git_words(
    repo: &gpui::WeakEntity<freekraken_repo_state::Repository>,
    cx: &gpui::App,
) -> freekraken_complete::git::GitWords {
    let Some(snapshot) = repo
        .upgrade()
        .and_then(|repo| repo.read(cx).snapshot().cloned())
    else {
        return freekraken_complete::git::GitWords::default();
    };
    let refs = &snapshot.refs;
    freekraken_complete::git::GitWords {
        branches: refs.branches.iter().map(|b| b.name.clone()).collect(),
        remote_branches: refs
            .remote_branches
            .iter()
            .map(freekraken_git::RemoteBranch::short_name)
            .collect(),
        tags: refs.tags.iter().map(|t| t.name.clone()).collect(),
        remotes: refs.remotes.iter().map(|r| r.name.clone()).collect(),
    }
}

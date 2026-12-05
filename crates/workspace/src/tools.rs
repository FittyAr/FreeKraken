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
use gpui::{AppContext as _, Context, Entity, Focusable as _, Window};

use crate::Workspace;
use crate::ref_menu::MenuAction;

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

    /// Crea la terminal de la pestaña activa si no tiene y le da el foco.
    pub(crate) fn ensure_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else { return };
        let Some(tab) = self.tabs.get(ix) else { return };
        if let Some(terminal) = tab.terminal.as_ref().filter(|t| !t.read(cx).has_exited()) {
            let focus = terminal.focus_handle(cx);
            window.focus(&focus, cx);
            return;
        }
        let options = TerminalOptions {
            cwd: tab.repo.read(cx).path().to_path_buf(),
            shell: self.settings.terminal.shell.clone(),
            font_size: self.settings.terminal.font_size.clamp(8.0, 32.0),
            scrollback: usize::try_from(self.settings.terminal.scrollback).unwrap_or(10_000),
        };
        let terminal = cx.new(|cx| TerminalView::new(&options, cx));
        if let Some(err) = terminal.read(cx).error() {
            tracing::warn!(%err, "no se pudo lanzar el shell");
        }
        let subscription = cx.subscribe(&terminal, |this, _, event: &TerminalEvent, cx| {
            this.on_terminal_event(event, cx);
        });
        let focus = terminal.focus_handle(cx);
        if let Some(tab) = self.tabs.get_mut(ix) {
            tab.terminal = Some(terminal);
            tab.terminal_subscription = Some(subscription);
        }
        window.focus(&focus, cx);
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
                freekraken_launcher::Request::Clone(url) => {
                    self.open_clone_dialog_with(Some(url), window, cx);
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

    #[allow(clippy::unused_self, reason = "firma de los manejadores de eventos")]
    pub(crate) fn on_terminal_event(&mut self, event: &TerminalEvent, cx: &mut Context<Self>) {
        if *event == TerminalEvent::Exited {
            cx.notify();
        }
    }
}

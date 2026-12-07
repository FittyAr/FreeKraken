//! Vista Jujutsu de las pestañas (JJ-01, JJ-02).
//!
//! Al abrir un repo se busca un `.jj` colocado (sin ejecutar `jj`); si lo
//! hay, se ofrece la vista jj, que se crea al pedirla por primera vez y
//! reemplaza el centro de la pestaña hasta volver a la vista Git. Mientras
//! está activa, Deshacer y Rehacer usan el operation log de jj.
//!
//! Un repo Git se puede convertir en repo jj colocado desde la paleta
//! («Inicializar Jujutsu»), y al abrir un repo jj no colocado (sin `.git`
//! junto a `.jj`) se ofrece colocarlo, porque las vistas Git lo necesitan.

use std::path::PathBuf;
use std::sync::Arc;

use freekraken_i18n::{t, t_with};
use freekraken_jj_cli::{JjBackend, JjCli};
use freekraken_jj_view::{JjView, JjViewEvent};
use freekraken_repo_state::Repository;
use freekraken_telemetry::ACTIVITY_TARGET;
use gpui::{
    AppContext as _, Context, Div, Entity, Focusable as _, InteractiveElement as _, Stateful,
    Subscription, Window, actions,
};

use crate::Workspace;

actions!(freekraken, [ToggleJjView, InitJj]);

/// Estado jj de una pestaña.
#[derive(Default)]
pub(crate) struct JjTab {
    /// Raíz del workspace jj colocado, si el repo lo es.
    pub root: Option<PathBuf>,
    /// La vista, creada la primera vez que se muestra.
    pub view: Option<Entity<JjView>>,
    /// La vista jj ocupa el centro en lugar de la vista Git.
    pub active: bool,
    _subscription: Option<Subscription>,
}

impl JjTab {
    /// La vista jj, si está a la vista.
    pub fn active_view(&self) -> Option<&Entity<JjView>> {
        self.view.as_ref().filter(|_| self.active)
    }
}

/// Añade el manejador de la acción a la raíz del workspace.
pub(crate) fn register(el: Stateful<Div>, cx: &mut Context<Workspace>) -> Stateful<Div> {
    el.on_action(cx.listener(|this, _: &ToggleJjView, window, cx| {
        this.toggle_jj_view(window, cx);
    }))
    .on_action(cx.listener(|this, _: &InitJj, window, cx| {
        this.init_jj(window, cx);
    }))
}

impl Workspace {
    /// Busca un `.jj` colocado junto al repo de la pestaña y, si lo hay,
    /// ofrece la vista jj.
    pub(crate) fn detect_jj(
        repo: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workdir) = repo.read(cx).reader().info().workdir else {
            return;
        };
        let name = repo.read(cx).display_name();
        let repo = repo.clone();
        let task = cx.background_spawn(async move {
            freekraken_jj_cli::find_workspace(&workdir)
                .filter(|found| found.colocated && found.root == workdir)
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(found) = task.await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.repo == repo) else {
                    return;
                };
                tab.jj.root = Some(found.root);
                crate::view::notify_info(window, t_with("jj.offer", &[("name", &name)]), cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// La pestaña activa es un repo jj colocado.
    pub fn active_is_jj(&self) -> bool {
        self.active_tab().is_some_and(|tab| tab.jj.root.is_some())
    }

    /// La pestaña activa muestra la vista jj en lugar de la vista Git.
    pub fn is_jj_view_shown(&self) -> bool {
        self.active_jj_view().is_some()
    }

    /// La vista jj de la pestaña activa, si está a la vista.
    pub(crate) fn active_jj_view(&self) -> Option<Entity<JjView>> {
        self.active_tab()
            .and_then(|tab| tab.jj.active_view().cloned())
    }

    /// Alterna entre la vista Git y la vista jj de la pestaña activa.
    pub(crate) fn toggle_jj_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active.filter(|_| !self.home.open) else {
            return;
        };
        let Some(root) = self.tabs[ix].jj.root.clone() else {
            crate::view::notify_info(window, t("jj.palette_unavailable"), cx);
            return;
        };
        if self.tabs[ix].jj.view.is_none() {
            let view = self.create_jj_view(ix, root.clone(), window, cx);
            let subscription = cx.subscribe_in(&view, window, Self::on_jj_event);
            // Sin vista, la pestaña aún no pudo estar en modo jj.
            self.tabs[ix].jj = JjTab {
                root: Some(root),
                view: Some(view),
                active: false,
                _subscription: Some(subscription),
            };
        } else if !self.tabs[ix].jj.active {
            // Lo que cambió mientras se usaba la vista Git.
            if let Some(view) = self.tabs[ix].jj.view.clone() {
                view.update(cx, |view, cx| view.refresh(window, cx));
            }
        }
        let tab = &mut self.tabs[ix];
        tab.jj.active = !tab.jj.active;
        let (_, focus) = tab.center(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Ejecutor de `jj` en `root` con el entorno de los comandos Git
    /// (askpass, `HOME` de los tests…).
    fn jj_cli(&self, root: PathBuf) -> JjCli {
        self.services
            .git_env
            .iter()
            .fold(JjCli::new(root), |cli, (key, value)| {
                cli.with_env(key, value)
            })
    }

    /// Convierte el repo Git de la pestaña activa en un repo jj colocado
    /// (`jj git init --colocate`) y muestra la vista jj. Git sigue
    /// funcionando igual: jj guarda sus datos en `.jj`.
    pub(crate) fn init_jj(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active.filter(|_| !self.home.open) else {
            return;
        };
        if self.tabs[ix].jj.root.is_some() {
            if self.tabs[ix].jj.active_view().is_none() {
                self.toggle_jj_view(window, cx);
            }
            return;
        }
        let repo = self.tabs[ix].repo.clone();
        let Some(workdir) = repo.read(cx).reader().info().workdir else {
            crate::view::notify_error(window, t("jj.init_bare"), cx);
            return;
        };
        let cli = self.jj_cli(workdir.clone());
        let task = cx.background_spawn(async move {
            cli.check_version()?;
            cli.init_colocated()
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(_) => {
                        tracing::info!(target: ACTIVITY_TARGET, "{}", t("jj.init_done"));
                        let Some(ix) = this.tabs.iter().position(|t| t.repo == repo) else {
                            return;
                        };
                        this.tabs[ix].jj.root = Some(workdir);
                        if this.active == Some(ix) && this.tabs[ix].jj.active_view().is_none() {
                            this.toggle_jj_view(window, cx);
                        }
                        // jj importa las ramas y crea su working copy commit.
                        repo.update(cx, Repository::reload);
                    }
                    Err(err) => {
                        let message = t_with("jj.init_failed", &[("error", &err.to_string())]);
                        tracing::warn!(target: ACTIVITY_TARGET, "{message}");
                        crate::view::notify_error(window, message, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `path` no es un repo Git pero sí un workspace jj no colocado: se
    /// ofrece colocarlo (`jj git colocation enable`) y abrirlo. Devuelve
    /// `false` si no es el caso.
    pub(crate) fn offer_colocate(
        &mut self,
        path: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(found) = freekraken_jj_cli::find_workspace(path).filter(|w| !w.colocated) else {
            return false;
        };
        let root = found.root;
        let name = root.file_name().map_or_else(
            || root.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let then: crate::ref_menu::MenuAction =
            std::rc::Rc::new(move |this: &mut Workspace, window, cx| {
                this.colocate_jj(root.clone(), window, cx);
            });
        self.confirm(
            t("jj.colocate_title"),
            t_with("jj.colocate_body", &[("name", &name)]),
            t("jj.colocate"),
            false,
            then,
            window,
            cx,
        );
        true
    }

    fn colocate_jj(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let cli = self.jj_cli(root.clone());
        let task = cx.background_spawn(async move {
            cli.check_version()?;
            cli.colocate()
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(_) => {
                    tracing::info!(target: ACTIVITY_TARGET, "{}", t("jj.colocate_done"));
                    this.open_paths(vec![root.clone()], window, cx);
                }
                Err(err) => {
                    let message = t_with("jj.colocate_failed", &[("error", &err.to_string())]);
                    tracing::warn!(target: ACTIVITY_TARGET, "{message}");
                    crate::view::notify_error(window, message, cx);
                }
            });
        })
        .detach();
    }

    fn create_jj_view(
        &self,
        ix: usize,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<JjView> {
        let backend: Arc<dyn JjBackend> = Arc::new(self.jj_cli(root));
        let reader = self.tabs[ix].repo.read(cx).reader().clone();
        let settings = self.settings.diff.clone();
        cx.new(|cx| JjView::new(backend, reader, settings, window, cx))
    }

    fn on_jj_event(
        &mut self,
        view: &Entity<JjView>,
        event: &JjViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .tabs
            .iter_mut()
            .find(|tab| tab.jj.view.as_ref() == Some(view))
        else {
            return;
        };
        match event {
            JjViewEvent::Close => {
                tab.jj.active = false;
                let focus = tab.graph.focus_handle(cx);
                window.focus(&focus, cx);
                cx.notify();
            }
            JjViewEvent::OperationFinished { label, result } => {
                match result {
                    Ok(_) => {
                        tracing::info!(target: ACTIVITY_TARGET, "{}", t_with("jj.activity", &[("name", label)]));
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: ACTIVITY_TARGET,
                            "{}",
                            t_with("jj.activity_failed", &[("name", label), ("error", error)])
                        );
                    }
                }
                // jj exporta sus cambios a las refs de Git: la vista Git
                // también cambia.
                tab.repo.update(cx, Repository::reload);
            }
            JjViewEvent::DiffSettingsChanged(diff) => {
                // Igual que un cambio desde la barra del diff de la vista Git:
                // `apply_changes` lo lleva a todas las vistas (también a esta).
                let diff = diff.clone();
                self.update_settings(cx, |settings| settings.diff = diff);
            }
        }
    }

    /// Deshacer con la vista jj activa usa el operation log de jj.
    pub(crate) fn jj_undo(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(view) = self.active_jj_view() else {
            return false;
        };
        view.update(cx, |view, cx| view.undo(window, cx));
        true
    }

    pub(crate) fn jj_redo(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(view) = self.active_jj_view() else {
            return false;
        };
        view.update(cx, |view, cx| view.redo(window, cx));
        true
    }

    /// Textos de Deshacer y Rehacer de la barra cuando manda la vista jj
    /// (`None` si la vista activa es la Git).
    pub(crate) fn jj_undo_labels(
        &self,
        cx: &gpui::App,
    ) -> Option<(Option<String>, Option<String>)> {
        let view = self.active_jj_view()?;
        let view = view.read(cx);
        let undo = view.undo_label().map(str::to_owned);
        let redo = view.redo_available().then(|| t("jj.op.redo"));
        Some((undo, redo))
    }

    /// El repo cambió en disco: la vista jj, si está a la vista, se vuelve
    /// a leer.
    pub(crate) fn refresh_jj(
        &mut self,
        repo: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = self
            .tabs
            .iter()
            .find(|tab| tab.repo == *repo)
            .and_then(|tab| tab.jj.active_view().cloned());
        if let Some(view) = view {
            view.update(cx, |view, cx| view.refresh(window, cx));
        }
    }
}

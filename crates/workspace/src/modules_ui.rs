//! Submódulos y Git LFS en la interfaz: estado de cada submódulo con sus
//! acciones (SUB-01, SUB-02), y patrones seguidos y bloqueos de archivos
//! LFS (LFS-02).

use std::path::{Path, PathBuf};
use std::rc::Rc;

use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{
    LfsLock, Operation, RepoEvent, Repository, SubmoduleState, SubmoduleStatus,
};
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputState};
use gpui::component::menu::{PopupMenu, PopupMenuItem};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    div, px,
};

use crate::Workspace;
use crate::ref_menu::MenuAction;

/// Texto del estado de un submódulo; `None` si está al día.
pub(crate) fn submodule_state_label(state: SubmoduleState) -> Option<String> {
    match state {
        SubmoduleState::UpToDate => None,
        SubmoduleState::Uninitialized => Some(t("submodule.uninitialized")),
        SubmoduleState::OutOfSync => Some(t("submodule.out_of_sync")),
        SubmoduleState::Conflicted => Some(t("submodule.conflicted")),
    }
}

/// Entradas de LFS del menú de un archivo de la lista de cambios: seguir
/// su extensión (si aún no se sigue) y bloquearlo (si el repo usa LFS).
pub(crate) fn lfs_file_items(
    view: &Entity<Workspace>,
    menu: PopupMenu,
    path: &Path,
    cx: &App,
) -> PopupMenu {
    let patterns = view.read(cx).lfs_patterns(cx);
    let pattern = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|ext| format!("*.{ext}"))
        .filter(|p| !patterns.contains(p));
    let uses_lfs = !patterns.is_empty();
    if pattern.is_none() && !uses_lfs {
        return menu;
    }
    let item = |label: String, op: Operation| {
        let view = view.clone();
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            let op = op.clone();
            view.update(cx, |this, cx| this.run_operation(op, cx));
        })
    };
    let mut menu = menu.separator();
    if let Some(pattern) = pattern {
        menu = menu.item(item(
            t_with("lfs.track_ext", &[("pattern", &pattern)]),
            Operation::LfsTrack(pattern),
        ));
    }
    if uses_lfs {
        menu = menu.item(item(
            t("lfs.lock_file"),
            Operation::LfsLock(path.to_path_buf()),
        ));
    }
    menu
}

impl Workspace {
    /// Estado de los submódulos del repo activo.
    pub(crate) fn submodule_states(&self, _: &App) -> Vec<SubmoduleStatus> {
        self.active_tab()
            .and_then(|tab| self.extras.get(&tab.repo.entity_id()))
            .map_or_default(|e| e.submodules.clone())
    }

    /// Patrones de LFS del repo activo.
    pub(crate) fn lfs_patterns(&self, _: &App) -> Vec<String> {
        self.active_tab()
            .and_then(|tab| self.extras.get(&tab.repo.entity_id()))
            .map_or_default(|e| e.lfs_patterns.clone())
    }

    /// Acciones del submódulo `path` según su estado: inicializarlo,
    /// volver al commit registrado o registrar el que tiene sacado.
    pub(crate) fn submodule_entries(
        &self,
        path: &Path,
        cx: &App,
    ) -> Vec<Option<(String, MenuAction)>> {
        let state = self
            .submodule_states(cx)
            .into_iter()
            .find(|s| s.path == path)
            .map(|s| s.state);
        let op = |op: Operation| -> MenuAction {
            Rc::new(move |this, _, cx| this.run_operation(op.clone(), cx))
        };
        let path = path.to_path_buf();
        match state {
            Some(SubmoduleState::Uninitialized) => vec![Some((
                t("submodule.init"),
                op(Operation::UpdateSubmodule(path)),
            ))],
            Some(SubmoduleState::OutOfSync) => vec![
                Some((
                    t("submodule.record"),
                    op(Operation::Stage(vec![path.clone()])),
                )),
                Some((t("submodule.discard"), op(Operation::UpdateSubmodule(path)))),
            ],
            _ => Vec::new(),
        }
    }

    /// Abre el diálogo de Git LFS del repo de la pestaña `ix`.
    pub fn open_lfs(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.tabs.get(ix).map(|tab| tab.repo.clone()) else {
            return;
        };
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let panel = cx.new(|cx| LfsPanel::new(repo, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(t("lfs.title"))
                .w(px(560.))
                .child(panel.clone())
        });
    }
}

/// Bloqueos del servidor LFS (se piden a mano: necesitan red).
enum Locks {
    NotLoaded,
    Loading,
    Ready(Vec<LfsLock>),
    Failed(String),
}

/// Patrones seguidos y bloqueos de Git LFS de un repo.
pub(crate) struct LfsPanel {
    repo: Entity<Repository>,
    patterns: Vec<String>,
    locks: Locks,
    pattern: Entity<InputState>,
    lock_path: Entity<InputState>,
    _subscription: Subscription,
}

impl LfsPanel {
    fn new(repo: Entity<Repository>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pattern =
            cx.new(|cx| InputState::new(window, cx).placeholder(t("lfs.pattern_placeholder")));
        let lock_path =
            cx.new(|cx| InputState::new(window, cx).placeholder(t("lfs.path_placeholder")));
        // Al terminar una operación de LFS se vuelve a leer lo que cambió.
        let subscription = cx.subscribe(&repo, |this, repo, event, cx| {
            if *event != RepoEvent::OperationFinished {
                return;
            }
            let kind = repo.read(cx).last_outcome().map(|o| o.kind);
            match kind {
                Some("lfs_track" | "lfs_untrack") => this.load_patterns(cx),
                Some("lfs_lock" | "lfs_unlock") => this.load_locks(cx),
                _ => {}
            }
        });
        let mut panel = Self {
            repo,
            patterns: Vec::new(),
            locks: Locks::NotLoaded,
            pattern,
            lock_path,
            _subscription: subscription,
        };
        panel.load_patterns(cx);
        panel
    }

    fn load_patterns(&mut self, cx: &mut Context<Self>) {
        let git = self.repo.read(cx).git().clone();
        let task = cx.background_spawn(async move { git.lfs_tracked_patterns() });
        cx.spawn(async move |this, cx| {
            let patterns = task.await;
            let _ = this.update(cx, |this, cx| {
                this.patterns = patterns;
                cx.notify();
            });
        })
        .detach();
    }

    fn load_locks(&mut self, cx: &mut Context<Self>) {
        self.locks = Locks::Loading;
        cx.notify();
        let git = self.repo.read(cx).git().clone();
        let task = cx.background_spawn(async move { git.lfs_locks() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.locks = match result {
                    Ok(locks) => Locks::Ready(locks),
                    Err(err) => Locks::Failed(err.to_string()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn run(&self, op: Operation, cx: &mut Context<Self>) {
        self.repo.update(cx, |repo, cx| repo.run(op, cx));
    }

    /// Toma el texto de `input`, lo vacía y lo devuelve si no está vacío.
    fn take(
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let value = input.read(cx).value().trim().to_owned();
        if value.is_empty() {
            return None;
        }
        input.update(cx, |input, cx| input.set_value("", window, cx));
        Some(value)
    }

    fn section_title(text: &str, cx: &App) -> impl IntoElement {
        div()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(text.to_uppercase())
    }

    fn render_patterns(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        v_flex()
            .gap_1()
            .child(Self::section_title(&t("lfs.patterns"), cx))
            .when(self.patterns.is_empty(), |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(t("lfs.no_patterns")),
                )
            })
            .children(self.patterns.iter().enumerate().map(|(ix, pattern)| {
                let untrack = pattern.clone();
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme.mono_font_family.clone())
                            .child(pattern.clone()),
                    )
                    .child(
                        Button::new(("lfs-untrack", ix))
                            .ghost()
                            .xsmall()
                            .label(t("lfs.untrack"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.run(Operation::LfsUntrack(untrack.clone()), cx);
                            })),
                    )
            }))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.pattern).small()))
                    .child(
                        Button::new("lfs-track")
                            .small()
                            .primary()
                            .label(t("lfs.track"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(pattern) = Self::take(&this.pattern, window, cx) {
                                    this.run(Operation::LfsTrack(pattern), cx);
                                }
                            })),
                    ),
            )
    }

    #[allow(clippy::too_many_lines, reason = "render declarativo de la lista")]
    fn render_locks(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let note = |text: String| {
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let body: Vec<gpui::AnyElement> = match &self.locks {
            Locks::NotLoaded => vec![note(t("lfs.locks_hint")).into_any_element()],
            Locks::Loading => vec![note(t("lfs.locks_loading")).into_any_element()],
            Locks::Failed(err) => vec![
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(err.clone())
                    .into_any_element(),
            ],
            Locks::Ready(locks) if locks.is_empty() => {
                vec![note(t("lfs.no_locks")).into_any_element()]
            }
            Locks::Ready(locks) => locks
                .iter()
                .enumerate()
                .map(|(ix, lock)| {
                    let (unlock, force) = (lock.path.clone(), lock.path.clone());
                    h_flex()
                        .id(("lfs-lock", ix))
                        .gap_2()
                        .text_sm()
                        .child(Icon::new(IconName::KeyRound).xsmall())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(lock.path.display().to_string()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(lock.owner.clone()),
                        )
                        .child(
                            Button::new(("lfs-unlock", ix))
                                .ghost()
                                .xsmall()
                                .label(t("lfs.unlock"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run(
                                        Operation::LfsUnlock {
                                            path: unlock.clone(),
                                            force: false,
                                        },
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new(("lfs-force-unlock", ix))
                                .ghost()
                                .xsmall()
                                .label(t("lfs.force_unlock"))
                                .tooltip(t("lfs.force_unlock_tip"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run(
                                        Operation::LfsUnlock {
                                            path: force.clone(),
                                            force: true,
                                        },
                                        cx,
                                    );
                                })),
                        )
                        .into_any_element()
                })
                .collect(),
        };
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .justify_between()
                    .child(Self::section_title(&t("lfs.locks"), cx))
                    .child(
                        Button::new("lfs-load-locks")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::RefreshCw))
                            .label(t("lfs.load_locks"))
                            .on_click(cx.listener(|this, _, _, cx| this.load_locks(cx))),
                    ),
            )
            .child(
                v_flex()
                    .id("lfs-locks")
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .gap_1()
                    .children(body),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.lock_path).small()))
                    .child(
                        Button::new("lfs-lock")
                            .small()
                            .label(t("lfs.lock"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(path) = Self::take(&this.lock_path, window, cx) {
                                    this.run(Operation::LfsLock(PathBuf::from(path)), cx);
                                }
                            })),
                    ),
            )
    }
}

impl Render for LfsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_4()
            .child(self.render_patterns(cx))
            .child(self.render_locks(cx))
    }
}

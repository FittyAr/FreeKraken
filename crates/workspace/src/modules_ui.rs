//! Submódulos y Git LFS en la interfaz: estado de cada submódulo con sus
//! acciones (añadir, editar, borrar, mantenerlos actualizados; SUB-01,
//! SUB-02), patrones seguidos, bloqueos y limpieza de archivos LFS, aviso
//! de filtros globales desactualizados y etiqueta LFS en la lista de
//! cambios (LFS-01, LFS-02). También el parche de archivos sueltos (OP-16).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use freekraken_git::Oid;
use freekraken_git_cli::RepoSummary;
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{
    LfsFilters, LfsLock, Operation, RepoEvent, RepoSnapshot, Repository, SubmoduleState,
    SubmoduleStatus,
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

/// Cada cuánto se vuelve a leer el estado de los otros worktrees (un
/// `git status` en cada uno) aunque no hayan cambiado las refs.
const WORKTREE_STATUS_TTL: Duration = Duration::from_secs(30);
/// Archivos con cambios por los que se pregunta a git si van por LFS.
const LFS_LABEL_LIMIT: usize = 5_000;

/// Lo que se lee aparte sobre worktrees, submódulos y LFS de un repo.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StructureExtras {
    /// Rama, cambios y distancia al upstream de cada worktree (solo si
    /// hay más de uno; WT-02).
    pub worktrees: WorktreeStatus,
    /// Worktrees de la última lectura y cuándo se hizo.
    worktrees_read: Option<(Vec<PathBuf>, Instant)>,
    /// Motivo del bloqueo de los worktrees bloqueados.
    pub worktree_locks: Vec<(PathBuf, Option<String>)>,
    /// Archivos con cambios que van por LFS (LFS-02).
    pub lfs_files: HashSet<PathBuf>,
    /// Filtros globales de LFS, si el repo usa LFS y git-lfs está
    /// instalado (LFS-01).
    pub lfs_filters: Option<LfsFilters>,
    /// El aviso de filtros se cerró en esta sesión.
    pub lfs_banner_hidden: bool,
    /// `submodule.recurse`: los submódulos se actualizan solos (SUB-02).
    pub submodules_follow: bool,
}

/// Estado de cada worktree: ruta y resumen de `git status`.
type WorktreeStatus = Vec<(PathBuf, RepoSummary)>;

/// Lo leído en segundo plano por `refresh_structure`.
struct StructureRead {
    /// Worktrees leídos y su estado.
    worktrees: Option<(Vec<PathBuf>, WorktreeStatus)>,
    worktree_locks: Vec<(PathBuf, Option<String>)>,
    lfs_files: HashSet<PathBuf>,
    lfs_filters: Option<LfsFilters>,
    submodules_follow: bool,
}

/// Carpeta que `git submodule add` usaría para `url`: el último tramo sin
/// `.git` (`https://host/grupo/lib.git` → `lib`).
pub(crate) fn submodule_dir_from_url(url: &str) -> Option<String> {
    let last = url
        .trim()
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\', ':'])
        .next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    (!name.is_empty() && name != "." && name != "..").then(|| name.to_owned())
}

/// Texto del aviso de filtros de LFS.
fn lfs_filters_text(state: LfsFilters) -> String {
    t(match state {
        LfsFilters::Missing => "lfs.filters_missing",
        LfsFilters::Custom => "lfs.filters_custom",
        LfsFilters::Outdated | LfsFilters::Current => "lfs.filters_outdated",
    })
}

/// Botón que arregla los filtros de LFS.
fn lfs_filters_action(state: LfsFilters) -> String {
    t(match state {
        LfsFilters::Missing => "lfs.filters_install",
        LfsFilters::Custom => "lfs.filters_force",
        LfsFilters::Outdated | LfsFilters::Current => "lfs.filters_update",
    })
}

/// Etiqueta «LFS» de un archivo de la lista de cambios que va por LFS.
pub(crate) fn lfs_badge(
    view: &Entity<Workspace>,
    path: &Path,
    cx: &App,
) -> Option<gpui::AnyElement> {
    let ws = view.read(cx);
    let tab = ws.active_tab()?;
    let extras = ws.extras.get(&tab.repo.entity_id())?;
    extras
        .structure
        .lfs_files
        .contains(path)
        .then(|| file_badge("lfs", path, "lfs.badge", "lfs.badge_tip", cx))
}

/// Etiqueta de un submódulo en la lista de cambios (STAGE-01).
pub(crate) fn submodule_badge(
    view: &Entity<Workspace>,
    path: &Path,
    cx: &App,
) -> Option<gpui::AnyElement> {
    let snapshot = view.read(cx).active_snapshot(cx)?;
    let known = snapshot.refs.submodules.iter().any(|s| s.path == path);
    known.then(|| file_badge("submodule", path, "wip.submodule", "wip.submodule_tip", cx))
}

/// Etiqueta corta de un archivo, con su explicación al pasar el ratón.
fn file_badge(id: &str, path: &Path, label: &str, tip: &'static str, cx: &App) -> gpui::AnyElement {
    div()
        .id(gpui::SharedString::from(format!("{id}-{}", path.display())))
        .flex_shrink_0()
        .px_1()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
        .text_color(cx.theme().muted_foreground)
        .text_xs()
        .child(t(label))
        .tooltip(move |window, cx| gpui::component::tooltip::Tooltip::new(t(tip)).build(window, cx))
        .into_any_element()
}

/// Entradas extra del menú de un archivo de la lista de cambios: las de
/// LFS y guardar sus cambios como parche.
pub(crate) fn file_extra_items(
    view: &Entity<Workspace>,
    menu: PopupMenu,
    path: &Path,
    cx: &App,
) -> PopupMenu {
    let menu = lfs_file_items(view, menu, path, cx);
    let (view, paths) = (view.clone(), vec![path.to_path_buf()]);
    menu.item(
        PopupMenuItem::new(t("patch.save_file")).on_click(move |_, window, cx| {
            let paths = paths.clone();
            view.update(cx, |this, cx| {
                this.save_files_patch(None, paths, window, cx);
            });
        }),
    )
}

/// Entrada «Guardar el archivo como parche» del menú de un archivo en el
/// detalle de un commit (`commit`) o frente al árbol de trabajo (`None`).
pub(crate) fn file_patch_entry(commit: Option<Oid>, path: &Path) -> (String, MenuAction) {
    let paths = vec![path.to_path_buf()];
    (
        t("patch.save_file"),
        Rc::new(
            move |this: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                this.save_files_patch(commit, paths.clone(), window, cx);
            },
        ),
    )
}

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
    /// Repo padre de la pestaña `ix` si es un submódulo.
    pub(crate) fn superproject_of(&self, ix: usize, cx: &App) -> Option<PathBuf> {
        let tab = self.tabs.get(ix)?;
        freekraken_repo_state::superproject(tab.repo.read(cx).path())
    }

    /// Cierra la pestaña del submódulo `ix` y vuelve al repo padre,
    /// abriéndolo si no lo estaba.
    pub fn close_submodule(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(parent) = self.superproject_of(ix, cx) else {
            crate::view::notify_warning(window, t("submodule.not_a_submodule"), cx);
            return;
        };
        let before = self.tabs.len();
        self.close_tab(ix, window, cx);
        // Con cambios sin guardar en el editor la pestaña sigue abierta.
        if self.tabs.len() < before {
            self.open_paths(vec![parent], window, cx);
        }
    }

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

    /// Editar, borrar, añadir otro y mantenerlos actualizados: entradas
    /// del menú de un submódulo (`name` en `path`).
    pub(crate) fn submodule_admin_entries(
        &self,
        path: &Path,
        cx: &App,
    ) -> Vec<Option<(String, MenuAction)>> {
        let name = self
            .active_snapshot(cx)
            .and_then(|s| {
                s.refs
                    .submodules
                    .iter()
                    .find(|m| m.path == path)
                    .map(|m| m.name.clone())
            })
            .unwrap_or_else(|| path.display().to_string());
        let name = name.as_str();
        let follow = self
            .active_tab()
            .and_then(|tab| self.extras.get(&tab.repo.entity_id()))
            .is_some_and(|e| e.structure.submodules_follow);
        let (edit_name, edit_path) = (name.to_owned(), path.to_path_buf());
        let (remove_name, remove_path) = (name.to_owned(), path.to_path_buf());
        vec![
            None,
            Some((
                t("submodule.edit"),
                Rc::new(
                    move |this: &mut Workspace,
                          window: &mut Window,
                          cx: &mut Context<Workspace>| {
                        this.prompt_edit_submodule(
                            edit_name.clone(),
                            edit_path.clone(),
                            window,
                            cx,
                        );
                    },
                ),
            )),
            Some((
                t("submodule.add"),
                Rc::new(
                    |this: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                        this.prompt_add_submodule(window, cx);
                    },
                ),
            )),
            Some((
                t(if follow {
                    "submodule.unfollow"
                } else {
                    "submodule.follow"
                }),
                Rc::new(
                    move |this: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
                        this.run_operation(Operation::FollowSubmodules(!follow), cx);
                    },
                ),
            )),
            Some((
                t("submodule.remove"),
                Rc::new(
                    move |this: &mut Workspace,
                          window: &mut Window,
                          cx: &mut Context<Workspace>| {
                        let op = Operation::RemoveSubmodule(remove_path.clone());
                        this.confirm(
                            t_with("submodule.remove_title", &[("name", &remove_name)]),
                            t("submodule.remove_body"),
                            t("submodule.remove"),
                            true,
                            Rc::new(
                                move |this: &mut Workspace,
                                      _: &mut Window,
                                      cx: &mut Context<Workspace>| {
                                    this.run_operation(op.clone(), cx);
                                },
                            ),
                            window,
                            cx,
                        );
                    },
                ),
            )),
        ]
    }

    /// Pide URL, ruta y rama (opcional) y añade el submódulo.
    pub(crate) fn prompt_add_submodule(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_tab().is_none() {
            return;
        }
        self.prompt_fields(
            t("submodule.add_title"),
            vec![
                (t("submodule.url_placeholder"), String::new()),
                (t("submodule.path_placeholder"), String::new()),
                (t("submodule.branch_placeholder"), String::new()),
            ],
            Rc::new(|this, values, window, cx| {
                let [url, path, branch] = <[String; 3]>::try_from(values).unwrap_or_default();
                let (url, path) = (url.trim().to_owned(), path.trim().to_owned());
                // Sin ruta, la carpeta se llama como el repo de la URL.
                let path = if path.is_empty() {
                    submodule_dir_from_url(&url).unwrap_or_default()
                } else {
                    path
                };
                if url.is_empty() || path.is_empty() {
                    crate::view::notify_error(window, t("submodule.add_invalid"), cx);
                    return;
                }
                this.run_operation(
                    Operation::AddSubmodule {
                        url,
                        path: PathBuf::from(path),
                        branch: Some(branch.trim().to_owned()).filter(|b| !b.is_empty()),
                    },
                    cx,
                );
            }),
            window,
            cx,
        );
    }

    /// Pide la URL y la rama nuevas del submódulo `name` (con las de
    /// `.gitmodules` de entrada).
    fn prompt_edit_submodule(
        &mut self,
        name: String,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        // Leer `.gitmodules` es un `git config` local: rápido.
        let config = tab.repo.read(cx).git().submodule_config(&name);
        let title = t_with("submodule.edit_title", &[("name", &name)]);
        self.prompt_fields(
            title,
            vec![
                (
                    t("submodule.url_placeholder"),
                    config.url.unwrap_or_default(),
                ),
                (
                    t("submodule.branch_placeholder"),
                    config.branch.unwrap_or_default(),
                ),
            ],
            Rc::new(move |this, values, window, cx| {
                let [url, branch] = <[String; 2]>::try_from(values).unwrap_or_default();
                if url.trim().is_empty() {
                    crate::view::notify_error(window, t("submodule.add_invalid"), cx);
                    return;
                }
                this.run_operation(
                    Operation::EditSubmodule {
                        name: name.clone(),
                        path: path.clone(),
                        url: url.trim().to_owned(),
                        branch: Some(branch.trim().to_owned()).filter(|b| !b.is_empty()),
                    },
                    cx,
                );
            }),
            window,
            cx,
        );
    }

    /// Vuelve a leer en segundo plano el estado de los worktrees, qué
    /// archivos con cambios van por LFS, los filtros globales de LFS y
    /// `submodule.recurse`.
    pub(crate) fn refresh_structure(
        &mut self,
        repo: &Entity<Repository>,
        snapshot: &RepoSnapshot,
        cx: &mut Context<Self>,
    ) {
        let id = repo.entity_id();
        let previous = self
            .extras
            .get(&id)
            .and_then(|e| e.structure.worktrees_read.clone());
        let paths: Vec<PathBuf> = snapshot
            .refs
            .worktrees
            .iter()
            .map(|w| w.path.clone())
            .collect();
        // El estado de los otros worktrees se relee si cambió la lista o
        // pasó un rato.
        let worktrees = (paths.len() > 1
            && previous.is_none_or(|(old, at)| old != paths || at.elapsed() > WORKTREE_STATUS_TTL))
        .then_some(paths);
        let locked = snapshot.refs.worktrees.iter().any(|w| w.locked);
        let has_submodules = !snapshot.refs.submodules.is_empty();
        let changed: Vec<PathBuf> = snapshot
            .working
            .staged
            .iter()
            .chain(&snapshot.working.unstaged)
            .map(|f| f.path.clone())
            .take(LFS_LABEL_LIMIT)
            .collect();
        let git = repo.read(cx).git().clone();
        let read = cx.background_spawn(async move {
            let worktrees = worktrees.map(|paths| {
                let status = paths
                    .iter()
                    .filter_map(|p| Some((p.clone(), git.at(p.clone()).repo_summary().ok()?)))
                    .collect();
                (paths, status)
            });
            let worktree_locks = if locked {
                git.worktree_locks().unwrap_or_default()
            } else {
                Vec::new()
            };
            let (lfs_files, lfs_filters) = if git.lfs_tracked_patterns().is_empty() {
                (HashSet::new(), None)
            } else {
                let filters = git.lfs_filters();
                // Sin git-lfs no se avisa de los filtros: no hay con qué arreglarlos.
                let filters =
                    (filters == LfsFilters::Current || git.lfs_installed()).then_some(filters);
                (git.lfs_files(&changed).into_iter().collect(), filters)
            };
            StructureRead {
                worktrees,
                worktree_locks,
                lfs_files,
                lfs_filters,
                submodules_follow: has_submodules && git.submodules_follow(),
            }
        });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |this, cx| {
                let old = &this.extras.entry(id).or_default().structure;
                let mut new = StructureExtras {
                    worktree_locks: read.worktree_locks,
                    lfs_files: read.lfs_files,
                    lfs_filters: read.lfs_filters,
                    submodules_follow: read.submodules_follow,
                    ..old.clone()
                };
                if let Some((paths, status)) = read.worktrees {
                    new.worktrees = status;
                    new.worktrees_read = Some((paths, Instant::now()));
                }
                let changed = *old != new;
                // Los otros worktrees con cambios se ven en el grafo.
                let rows: Vec<(PathBuf, usize)> = new
                    .worktrees
                    .iter()
                    .filter(|(_, summary)| summary.is_dirty())
                    .map(|(path, summary)| (path.clone(), summary.total_changes()))
                    .collect();
                if let Some(tab) = this.tabs.iter().find(|t| t.repo.entity_id() == id) {
                    tab.repo
                        .update(cx, |repo, cx| repo.set_worktree_changes(rows, cx));
                }
                let structure = &mut this.extras.entry(id).or_default().structure;
                if changed {
                    *structure = new;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Guarda en un archivo el parche de `paths`: de un commit (con autor y
    /// mensaje) o, sin él, sus cambios frente a HEAD.
    pub(crate) fn save_files_patch(
        &mut self,
        commit: Option<Oid>,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.read(cx);
        let git = repo.git().clone();
        let dir = repo.path().to_path_buf();
        let stem = match paths.as_slice() {
            [one] => one.file_name().map_or_else(
                || "cambios".to_owned(),
                |n| n.to_string_lossy().into_owned(),
            ),
            _ => "cambios".to_owned(),
        };
        let name = match commit {
            Some(oid) => format!("{stem}-{}.patch", oid.short(7)),
            None => format!("{stem}.patch"),
        };
        let chosen = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let Some(file) = freekraken_ui::picked(chosen, cx).await else {
                return;
            };
            let result = cx
                .background_spawn(async move {
                    let patch = git.create_files_patch(commit, &paths)?;
                    if patch.trim().is_empty() {
                        return Ok(None);
                    }
                    std::fs::write(&file, patch)?;
                    Ok::<_, freekraken_git::GitError>(Some(file))
                })
                .await;
            let _ = this.update_in(cx, |_, window, cx| match result {
                Ok(Some(file)) => tracing::info!(
                    target: freekraken_telemetry::ACTIVITY_TARGET,
                    "{}",
                    t_with("patch.saved", &[("path", &file.display().to_string())])
                ),
                Ok(None) => crate::view::notify_error(window, t("patch.empty"), cx),
                Err(err) => crate::view::notify_error(window, err.to_string(), cx),
            });
        })
        .detach();
    }

    /// Filtros de LFS del repo activo que merecen aviso (no los actuales),
    /// si el aviso no se cerró.
    fn lfs_filters_warning(&self) -> Option<LfsFilters> {
        let tab = self.active_tab()?;
        let structure = &self.extras.get(&tab.repo.entity_id())?.structure;
        structure
            .lfs_filters
            .filter(|f| *f != LfsFilters::Current && !structure.lfs_banner_hidden)
    }

    /// Aviso sobre el grafo de filtros globales de LFS que faltan o están
    /// desactualizados, con el botón que los arregla (LFS-01).
    pub(crate) fn render_lfs_filters_banner(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let state = self.lfs_filters_warning()?;
        let theme = cx.theme().clone();
        Some(
            h_flex()
                .id("lfs-filters")
                .w_full()
                .px_3()
                .py_1()
                .gap_2()
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.warning.opacity(0.12))
                .text_sm()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .small()
                        .text_color(theme.warning),
                )
                .child(div().flex_1().child(lfs_filters_text(state)))
                .child(
                    Button::new("lfs-filters-fix")
                        .small()
                        .primary()
                        .label(lfs_filters_action(state))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.fix_lfs_filters(state, window, cx);
                        })),
                )
                .child(
                    Button::new("lfs-filters-hide")
                        .small()
                        .ghost()
                        .label(t("lfs.dismiss"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(tab) = this.active_tab() {
                                let id = tab.repo.entity_id();
                                this.extras
                                    .entry(id)
                                    .or_default()
                                    .structure
                                    .lfs_banner_hidden = true;
                                cx.notify();
                            }
                        })),
                )
                .into_any_element(),
        )
    }

    /// Escribe los filtros de LFS; sustituir valores ajenos se confirma.
    pub(crate) fn fix_lfs_filters(
        &mut self,
        state: LfsFilters,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if state != LfsFilters::Custom {
            self.run_operation(Operation::LfsInstall(state), cx);
            return;
        }
        self.confirm(
            t("lfs.filters_force_title"),
            t("lfs.filters_force_body"),
            t("lfs.filters_force"),
            true,
            Rc::new(
                |this: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
                    this.run_operation(Operation::LfsInstall(LfsFilters::Custom), cx);
                },
            ),
            window,
            cx,
        );
    }

    /// Abre el diálogo de Git LFS del repo de la pestaña `ix`.
    pub fn open_lfs(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.tabs.get(ix).map(|tab| tab.repo.clone()) else {
            return;
        };
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let filters = self
            .extras
            .get(&repo.entity_id())
            .and_then(|e| e.structure.lfs_filters);
        let workspace = cx.entity().downgrade();
        let panel = cx.new(|cx| LfsPanel::new(repo, workspace, filters, window, cx));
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
    /// Filtros globales de LFS al abrir el diálogo.
    filters: Option<LfsFilters>,
    workspace: gpui::WeakEntity<Workspace>,
    _subscription: Subscription,
}

impl LfsPanel {
    fn new(
        repo: Entity<Repository>,
        workspace: gpui::WeakEntity<Workspace>,
        filters: Option<LfsFilters>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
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
            filters,
            workspace,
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

impl LfsPanel {
    /// Limpieza de archivos antiguos y estado de los filtros globales.
    fn render_maintenance(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let filters = self.filters;
        v_flex()
            .gap_1()
            .child(Self::section_title(&t("lfs.maintenance"), cx))
            .when_some(
                filters.filter(|f| *f != LfsFilters::Current),
                |this, state| {
                    this.child(
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .child(
                                Icon::new(IconName::TriangleAlert)
                                    .xsmall()
                                    .text_color(theme.warning),
                            )
                            .child(div().flex_1().child(lfs_filters_text(state)))
                            .child(
                                Button::new("lfs-panel-filters")
                                    .xsmall()
                                    .label(lfs_filters_action(state))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let Some(ws) = this.workspace.upgrade() else {
                                            return;
                                        };
                                        ws.update(cx, |ws, cx| {
                                            ws.fix_lfs_filters(state, window, cx);
                                        });
                                        this.filters = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                },
            )
            .child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(
                        div()
                            .flex_1()
                            .text_color(theme.muted_foreground)
                            .child(t("lfs.prune_tip")),
                    )
                    .child(
                        Button::new("lfs-prune")
                            .xsmall()
                            .icon(Icon::new(IconName::Trash))
                            .label(t("lfs.prune"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.run(Operation::LfsPrune, cx);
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
            .child(self.render_maintenance(cx))
    }
}

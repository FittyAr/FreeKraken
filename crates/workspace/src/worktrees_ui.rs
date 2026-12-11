//! Worktrees en la interfaz: renombrar, mover, bloquear y desbloquear desde
//! su menú (WT-01), y el selector de worktrees de la barra con el estado de
//! cada uno (WT-02).

use std::path::{Path, PathBuf};
use std::rc::Rc;

use freekraken_git_cli::RepoSummary;
use freekraken_i18n::{t, t_count, t_with};
use freekraken_repo_state::{Operation, renamed_worktree_path};
use freekraken_ui::{ButtonHint as _, IconName};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::{Icon, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{AnyElement, Context, IntoElement as _, PathPromptOptions, Window};

use crate::Workspace;
use crate::ref_menu::MenuAction;

/// Nombre visible de un worktree: su carpeta.
pub(crate) fn worktree_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Texto del estado de un worktree para el selector: rama, cambios y
/// distancia al upstream.
pub(crate) fn worktree_status_label(
    name: &str,
    branch: Option<&str>,
    summary: Option<&RepoSummary>,
) -> String {
    let mut parts = vec![name.to_owned()];
    if let Some(branch) = summary.and_then(|s| s.branch.as_deref()).or(branch) {
        parts.push(branch.to_owned());
    }
    if let Some(summary) = summary {
        let changes = summary.changed + usize::from(summary.untracked && summary.changed == 0);
        parts.push(if summary.is_dirty() {
            t_count("worktree.changes", changes, &[])
        } else {
            t("worktree.clean")
        });
        if let Some((ahead, behind)) = summary.ahead_behind.filter(|ab| *ab != (0, 0)) {
            parts.push(format!("↑{ahead} ↓{behind}"));
        }
    }
    parts.join(" · ")
}

/// Detalle de un worktree en el panel izquierdo: su rama y, si está
/// bloqueado, el aviso (con el motivo si lo tiene).
pub(crate) fn worktree_detail(
    branch: Option<&str>,
    locked: bool,
    reason: Option<String>,
) -> Option<String> {
    let lock = locked.then(|| match reason {
        Some(reason) => t_with("worktree.locked_reason", &[("reason", &reason)]),
        None => t("worktree.locked"),
    });
    match (lock, branch) {
        (Some(lock), Some(branch)) => Some(format!("{lock} · {branch}")),
        (lock, branch) => lock.or_else(|| branch.map(str::to_owned)),
    }
}

impl Workspace {
    /// Si el worktree de `path` está abierto en alguna pestaña.
    fn worktree_in_tab(&self, path: &Path, cx: &gpui::App) -> bool {
        self.tabs.iter().any(|tab| tab.repo.read(cx).path() == path)
    }

    /// Motivo del bloqueo del worktree de `path` en el repo activo.
    pub(crate) fn worktree_lock_reason(&self, path: &Path) -> Option<String> {
        let tab = self.active_tab()?;
        let extras = self.extras.get(&tab.repo.entity_id())?;
        extras
            .structure
            .worktree_locks
            .iter()
            .find(|(p, _)| p == path)
            .and_then(|(_, reason)| reason.clone())
    }

    /// Entradas del menú de un worktree que no es el principal: renombrar,
    /// mover, bloquear o desbloquear.
    pub(crate) fn worktree_entries(
        &self,
        path: &Path,
        main: bool,
        cx: &gpui::App,
    ) -> Vec<Option<(String, MenuAction)>> {
        if main {
            return Vec::new();
        }
        let locked = self
            .active_snapshot(cx)
            .and_then(|s| {
                s.refs
                    .worktrees
                    .iter()
                    .find(|w| w.path == path)
                    .map(|w| w.locked)
            })
            .unwrap_or(false);
        let action = |f: fn(&mut Workspace, PathBuf, &mut Window, &mut Context<Workspace>)| {
            let path = path.to_path_buf();
            Rc::new(
                move |this: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                    f(this, path.clone(), window, cx);
                },
            ) as MenuAction
        };
        let mut entries = Vec::new();
        if locked {
            let path = path.to_path_buf();
            entries.push(Some((
                t("worktree.unlock"),
                Rc::new(
                    move |this: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
                        this.run_operation(Operation::UnlockWorktree(path.clone()), cx);
                    },
                ) as MenuAction,
            )));
        } else {
            // Git no mueve un worktree bloqueado.
            entries.push(Some((
                t("worktree.rename"),
                action(Self::prompt_rename_worktree),
            )));
            entries.push(Some((
                t("worktree.move"),
                action(Self::prompt_move_worktree),
            )));
            entries.push(Some((
                t("worktree.lock"),
                action(Self::prompt_lock_worktree),
            )));
        }
        entries
    }

    /// Un worktree abierto en una pestaña no se mueve: la pestaña se
    /// quedaría sin carpeta.
    fn check_worktree_movable(
        &self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.worktree_in_tab(path, cx) {
            crate::view::notify_error(window, t("worktree.open_in_tab"), cx);
            return false;
        }
        true
    }

    fn prompt_rename_worktree(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.check_worktree_movable(&path, window, cx) {
            return;
        }
        let name = worktree_name(&path);
        self.prompt_text(
            t_with("worktree.rename_title", &[("name", &name)]),
            t("worktree.name_placeholder"),
            name,
            Rc::new(
                move |this, value, window, cx| match renamed_worktree_path(&path, &value) {
                    Ok(to) if to != path => this.run_operation(
                        Operation::MoveWorktree {
                            from: path.clone(),
                            to,
                        },
                        cx,
                    ),
                    Ok(_) => {}
                    Err(err) => crate::view::notify_error(window, err.to_string(), cx),
                },
            ),
            window,
            cx,
        );
    }

    /// Pide la carpeta de destino: el worktree se mueve dentro de ella con
    /// el mismo nombre.
    fn prompt_move_worktree(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !self.check_worktree_movable(&path, window, cx) {
            return;
        }
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t("worktree.move_prompt").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(dirs) = freekraken_ui::picked(chosen, cx).await else {
                return;
            };
            let Some(dir) = dirs.into_iter().next() else {
                return;
            };
            let Some(name) = path.file_name() else { return };
            let to = dir.join(name);
            if to == path {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                this.run_operation(Operation::MoveWorktree { from: path, to }, cx);
            });
        })
        .detach();
    }

    fn prompt_lock_worktree(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let name = worktree_name(&path);
        self.prompt_text(
            t_with("worktree.lock_title", &[("name", &name)]),
            t("worktree.reason_placeholder"),
            String::new(),
            Rc::new(move |this, reason, _, cx| {
                let reason = Some(reason.trim().to_owned()).filter(|r| !r.is_empty());
                this.run_operation(
                    Operation::LockWorktree {
                        path: path.clone(),
                        reason,
                    },
                    cx,
                );
            }),
            window,
            cx,
        );
    }

    /// Selector de worktrees en la barra (WT-02): solo si el repo activo
    /// tiene más de uno. Cada entrada dice su rama, si tiene cambios y la
    /// distancia al upstream; elegir uno lo abre (o salta a su pestaña).
    /// Devuelve también el texto visible: si el nombre del worktree es el
    /// de la pestaña (`tab_title`), el botón muestra solo el icono.
    pub(crate) fn render_worktree_selector(
        &self,
        tab_title: &str,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, String)> {
        let tab = self.active_tab()?;
        let snapshot = tab.repo.read(cx).snapshot()?.clone();
        if snapshot.refs.worktrees.len() < 2 {
            return None;
        }
        let current = snapshot.info.workdir.clone();
        let status = self
            .extras
            .get(&tab.repo.entity_id())
            .map_or_default(|e| e.structure.worktrees.clone());
        let items: Vec<(PathBuf, String, bool)> = snapshot
            .refs
            .worktrees
            .iter()
            .map(|w| {
                let summary = status.iter().find(|(p, _)| *p == w.path).map(|(_, s)| s);
                let mut name = worktree_name(&w.path);
                if w.is_main {
                    name = t_with("worktree.main", &[("name", &name)]);
                }
                if w.locked {
                    name = format!("{name} ({})", t("worktree.locked"));
                }
                let label = worktree_status_label(&name, w.branch.as_deref(), summary);
                (
                    w.path.clone(),
                    label,
                    current.as_deref() == Some(w.path.as_path()),
                )
            })
            .collect();
        let shown = current.as_deref().map_or_else(String::new, worktree_name);
        let shown = if shown == tab_title {
            String::new()
        } else {
            crate::view::short_label(&shown, crate::view::BREADCRUMB_CHARS)
        };
        let view = cx.entity();
        let button = Button::new("breadcrumb-worktree")
            .ghost()
            .small()
            .icon(Icon::new(IconName::Folders))
            .when(!shown.is_empty(), |b| b.label(shown.clone()))
            .hint(t("worktree.selector"))
            .dropdown_menu(move |menu, _, _| {
                items.iter().fold(menu, |menu, (path, label, current)| {
                    let (view, path) = (view.clone(), path.clone());
                    menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(*current)
                            .on_click(move |_, window, cx| {
                                let path = path.clone();
                                view.update(cx, |this, cx| {
                                    this.open_paths(vec![path], window, cx);
                                });
                            }),
                    )
                })
            })
            .into_any_element();
        Some((button, shown))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn status_label_shows_branch_changes_and_distance() {
        freekraken_i18n::set_locale("es");
        let summary = RepoSummary {
            branch: Some("tema".into()),
            ahead_behind: Some((2, 1)),
            changed: 3,
            untracked: false,
        };
        assert_eq!(
            worktree_status_label("repo-tema", None, Some(&summary)),
            "repo-tema · tema · 3 cambios · ↑2 ↓1"
        );
        let clean = RepoSummary {
            branch: None,
            ahead_behind: Some((0, 0)),
            ..RepoSummary::default()
        };
        assert_eq!(
            worktree_status_label("repo", Some("main"), Some(&clean)),
            "repo · main · sin cambios"
        );
        // Solo archivos nuevos: cuenta como un cambio.
        let untracked = RepoSummary {
            untracked: true,
            ..RepoSummary::default()
        };
        assert_eq!(
            worktree_status_label("w", None, Some(&untracked)),
            "w · 1 cambio"
        );
        assert_eq!(worktree_status_label("w", Some("x"), None), "w · x");
    }
}

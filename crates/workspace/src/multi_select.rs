//! Acciones sobre varios commits seleccionados en el grafo (Ctrl+clic o
//! Mayús+clic): cherry-pick, revert, squash con mensaje editable, parche de
//! varios commits y cherry-pick a una rama nueva (OP-07, OP-10, OP-16).

use std::rc::Rc;

use freekraken_git::Oid;
use freekraken_i18n::{t, t_count, t_with};
use freekraken_repo_state::{GraphItem, Operation, RepoSnapshot, squash_steps};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Textarea, TextareaState};
use gpui::component::{ActiveTheme as _, WindowExt as _, h_flex};
use gpui::{
    App, AppContext as _, ClipboardItem, Context, ParentElement as _, Styled as _, Window, div, px,
};

use crate::Workspace;
use crate::rebase::{commits_since, published_commits};
use crate::ref_menu::MenuAction;

/// Primer padre de `oid` según el grafo.
fn first_parent(snapshot: &RepoSnapshot, oid: Oid) -> Option<Oid> {
    snapshot.items.iter().find_map(|item| match item {
        GraphItem::Commit(c) if c.oid == oid => c.parents.first().copied(),
        _ => None,
    })
}

/// Base y tramo (de la base excluida a HEAD, del más antiguo al más nuevo)
/// para unir `commits` con un rebase interactivo. Todos deben estar en la
/// historia de primeros padres de HEAD, sin merges desde el más antiguo.
pub(crate) fn squash_range(
    snapshot: &RepoSnapshot,
    commits: &[Oid],
) -> Result<(Oid, Vec<Oid>), String> {
    let oldest = *commits
        .last()
        .ok_or_else(|| t("multi.squash_unavailable"))?;
    let base = first_parent(snapshot, oldest).ok_or_else(|| t("multi.squash_unavailable"))?;
    let chain: Vec<Oid> = commits_since(snapshot, base)?
        .into_iter()
        .map(|(oid, _)| oid)
        .collect();
    if commits.iter().all(|c| chain.contains(c)) {
        Ok((base, chain))
    } else {
        Err(t("multi.squash_unavailable"))
    }
}

impl Workspace {
    /// Menú contextual de una selección de varios `commits` (del más nuevo
    /// al más antiguo).
    pub(crate) fn multi_commit_entries(
        &self,
        commits: &[Oid],
        cx: &App,
    ) -> Vec<Option<(String, MenuAction)>> {
        let Some(snapshot) = self.active_snapshot(cx) else {
            return Vec::new();
        };
        let count = commits.len();
        let oldest_first: Vec<Oid> = commits.iter().rev().copied().collect();
        let busy = snapshot.in_progress.is_some();
        let mut entries: Vec<Option<(String, MenuAction)>> = Vec::new();
        if !busy {
            // Lo que ya está en la rama actual no se vuelve a aplicar.
            let missing: Vec<Oid> = oldest_first
                .iter()
                .copied()
                .filter(|c| snapshot.head_contains(*c) != Some(true))
                .collect();
            if !missing.is_empty() {
                let picked = missing.clone();
                entries.push(Some((
                    t_count("multi.cherry_pick", missing.len(), &[]),
                    Rc::new(move |this: &mut Workspace, _: &mut Window, cx| {
                        this.run_operation(Operation::CherryPick(picked.clone()), cx);
                    }),
                )));
            }
            let all = oldest_first.clone();
            entries.push(Some((
                t_count("multi.cherry_pick_new_branch", count, &[]),
                Rc::new(move |this: &mut Workspace, window: &mut Window, cx| {
                    this.cherry_pick_to_new_branch(all.clone(), window, cx);
                }),
            )));
            let newest_first = commits.to_vec();
            entries.push(Some((
                t_count("multi.revert", count, &[]),
                Rc::new(move |this: &mut Workspace, _: &mut Window, cx| {
                    this.run_operation(Operation::RevertCommits(newest_first.clone()), cx);
                }),
            )));
            // Los últimos de la rama, todos seguidos: se pueden llevar a otra.
            if let Ok((base, chain)) = squash_range(&snapshot, commits)
                && chain.len() == count
            {
                entries.push(Some((
                    t_count("multi.rebase_onto", count, &[]),
                    Rc::new(move |this: &mut Workspace, window: &mut Window, cx| {
                        this.open_branch_picker(crate::BranchPurpose::RebaseFrom(base), window, cx);
                    }),
                )));
            }
            if squash_range(&snapshot, commits).is_ok() {
                let selected = commits.to_vec();
                entries.push(Some((
                    t_count("multi.squash", count, &[]),
                    Rc::new(move |this: &mut Workspace, window: &mut Window, cx| {
                        this.squash_commits(&selected, window, cx);
                    }),
                )));
            }
        }
        entries.push(None);
        let series = oldest_first.clone();
        entries.push(Some((
            t_count("multi.save_patch", count, &[]),
            Rc::new(move |this: &mut Workspace, window: &mut Window, cx| {
                this.save_patch_series(series.clone(), window, cx);
            }),
        )));
        let shas = commits
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        entries.push(Some((
            t("multi.copy_shas"),
            Rc::new(move |_: &mut Workspace, _: &mut Window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(shas.clone()));
            }),
        )));
        entries
    }

    /// Pide el nombre de una rama nueva y su punto de partida (la rama
    /// por defecto del remoto, o HEAD) y aplica `commits` (del más antiguo
    /// al más nuevo) en ella.
    pub fn cherry_pick_to_new_branch(
        &mut self,
        commits: Vec<Oid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = self
            .active_snapshot(cx)
            .and_then(|s| crate::sequence::default_branch(&s))
            .or_else(|| self.current_branch(cx))
            .unwrap_or_else(|| "HEAD".to_owned());
        self.prompt_fields(
            t_count("multi.new_branch_title", commits.len(), &[]),
            vec![
                (t("multi.new_branch_name"), String::new()),
                (t("multi.new_branch_start"), start),
            ],
            Rc::new(move |this, values, window, cx| {
                let mut values = values.into_iter();
                let name = values.next().unwrap_or_default().trim().to_owned();
                let start = values.next().unwrap_or_default().trim().to_owned();
                if name.is_empty() {
                    return;
                }
                let start = if start.is_empty() {
                    "HEAD".to_owned()
                } else {
                    start
                };
                let commits = commits.clone();
                this.ask_local_changes(window, cx, move |this, changes, cx| {
                    this.run_operation(
                        Operation::CherryPickToNewBranch {
                            name: name.clone(),
                            start: start.clone(),
                            commits: commits.clone(),
                            changes,
                        },
                        cx,
                    );
                });
            }),
            window,
            cx,
        );
    }

    /// Une `commits` (del más nuevo al más antiguo) en uno con un mensaje
    /// que se puede editar; de entrada, los mensajes de todos.
    pub fn squash_commits(&mut self, commits: &[Oid], window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let Some(snapshot) = self.active_snapshot(cx) else {
            return;
        };
        let (base, chain) = match squash_range(&snapshot, commits) {
            Ok(range) => range,
            Err(err) => {
                crate::view::notify_error(window, err, cx);
                return;
            }
        };
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let git = tab.repo.read(cx).git().clone();
        let oldest_first: Vec<Oid> = commits.iter().rev().copied().collect();
        let messages = {
            let oldest_first = oldest_first.clone();
            cx.background_spawn(async move { git.commit_messages(&oldest_first) })
        };
        let published = published_commits(&snapshot, chain.len());
        cx.spawn_in(window, async move |this, cx| {
            let messages = match messages.await {
                Ok(messages) => messages,
                Err(err) => {
                    let _ = this.update_in(cx, |_, window, cx| {
                        crate::view::notify_error(window, err.to_string(), cx);
                    });
                    return;
                }
            };
            let _ = this.update_in(cx, |_, window, cx| {
                Self::open_squash_dialog(
                    base,
                    chain,
                    oldest_first,
                    &messages,
                    published,
                    window,
                    cx,
                );
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments, reason = "datos del squash ya calculados")]
    fn open_squash_dialog(
        base: Oid,
        chain: Vec<Oid>,
        selected: Vec<Oid>,
        messages: &[String],
        published: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(6, 16));
        input.update(cx, |input, cx| {
            input.set_value(messages.join("\n\n"), window, cx);
        });
        let this = cx.entity().downgrade();
        let count = selected.len();
        window.open_dialog(cx, move |dialog, _, cx| {
            let ok = {
                let this = this.clone();
                let input = input.clone();
                let chain = chain.clone();
                let selected = selected.clone();
                Button::new("squash-ok")
                    .primary()
                    .label(t("multi.squash_ok"))
                    .on_click(move |_, window, cx| {
                        let message = input.read(cx).value().trim().to_owned();
                        if message.is_empty() {
                            return;
                        }
                        let steps = squash_steps(&chain, &selected, &message);
                        let _ = this.update(cx, |this, cx| {
                            this.run_operation(
                                Operation::SquashCommits {
                                    base: base.to_string(),
                                    steps,
                                },
                                cx,
                            );
                        });
                        window.close_dialog(cx);
                    })
            };
            dialog
                .title(t_count("multi.squash_title", count, &[]))
                .w(px(620.))
                .when_published(published, cx)
                .child(Textarea::new(&input))
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("squash-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(ok),
                )
        });
    }

    /// Guarda `commits` (del más antiguo al más nuevo) en un solo archivo
    /// de parche, que se aplica con `git am`.
    pub fn save_patch_series(
        &mut self,
        commits: Vec<Oid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.read(cx);
        let git = repo.git().clone();
        let dir = repo.path().to_path_buf();
        let name = match (commits.first(), commits.last()) {
            (Some(first), Some(last)) => format!("{}..{}.patch", first.short(7), last.short(7)),
            _ => return,
        };
        let chosen = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let Some(file) = freekraken_ui::picked(chosen, cx).await else {
                return;
            };
            let result = cx
                .background_spawn(async move {
                    let patch = git.create_patch_series(&commits)?;
                    std::fs::write(&file, patch)?;
                    Ok::<_, freekraken_git::GitError>(file)
                })
                .await;
            let _ = this.update_in(cx, |_, window, cx| match result {
                Ok(file) => tracing::info!(
                    target: freekraken_telemetry::ACTIVITY_TARGET,
                    "{}",
                    t_with("patch.saved", &[("path", &file.display().to_string())])
                ),
                Err(err) => crate::view::notify_error(window, err.to_string(), cx),
            });
        })
        .detach();
    }
}

/// Aviso de que los commits ya publicados obligan a forzar el push.
trait PublishedNote {
    fn when_published(self, published: usize, cx: &App) -> Self;
}

impl PublishedNote for gpui::component::dialog::Dialog {
    fn when_published(self, published: usize, cx: &App) -> Self {
        if published == 0 {
            return self;
        }
        self.child(
            div()
                .text_sm()
                .text_color(cx.theme().warning)
                .child(t_count("rebase.published", published, &[])),
        )
    }
}

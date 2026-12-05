//! Menús contextuales de ramas, remotos, tags, stashes y commits, y la
//! acción del doble clic en el panel izquierdo (BRANCH-*, TAG-*, STASH-*).

use std::rc::Rc;

use freekraken_git::Oid;
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{LocalChanges, NodeId, Operation};
use gpui::component::menu::{PopupMenu, PopupMenuItem};
use gpui::{App, ClipboardItem, Context, Entity, Window};

use crate::Workspace;
use crate::git_actions::push_branch_options;

/// Elemento del panel izquierdo o del grafo con menú propio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RefMenu {
    Local {
        name: String,
        current: bool,
        upstream: Option<String>,
    },
    Remote {
        remote: String,
        name: String,
    },
    Tag(String),
    Stash(usize),
    Commit(Oid),
}

/// Lo que hace una entrada de menú sobre el workspace.
type MenuAction = Rc<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

impl Workspace {
    /// Doble clic: cambiar a la rama, seguir la remota o aplicar el stash.
    pub(crate) fn ref_default_action(
        &mut self,
        menu: &RefMenu,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match menu {
            RefMenu::Local {
                name,
                current: false,
                ..
            } => self.checkout_branch(name, cx),
            RefMenu::Remote { remote, name } => self.checkout_remote(remote, name, cx),
            RefMenu::Stash(index) => self.run_operation(Operation::StashApply(*index), cx),
            _ => {}
        }
    }

    /// Cambia a la rama local `name`.
    pub fn checkout_branch(&mut self, name: &str, cx: &mut Context<Self>) {
        self.run_operation(
            Operation::Checkout {
                target: name.to_owned(),
                detach: false,
                changes: LocalChanges::Keep,
            },
            cx,
        );
    }

    /// Cambia a una rama local que sigue a `remote/name`; si ya existe una
    /// local con ese nombre, cambia a ella.
    pub fn checkout_remote(&mut self, remote: &str, name: &str, cx: &mut Context<Self>) {
        let exists = self.active_tab().is_some_and(|tab| {
            tab.repo
                .read(cx)
                .snapshot()
                .is_some_and(|s| s.refs.branches.iter().any(|b| b.name == name))
        });
        if exists {
            self.checkout_branch(name, cx);
        } else {
            self.run_operation(
                Operation::CheckoutRemote {
                    remote_branch: format!("{remote}/{name}"),
                    changes: LocalChanges::Keep,
                },
                cx,
            );
        }
    }

    fn snapshot_refs(
        &self,
        cx: &App,
    ) -> Option<std::sync::Arc<freekraken_repo_state::RepoSnapshot>> {
        self.active_tab()
            .and_then(|tab| tab.repo.read(cx).snapshot().cloned())
    }

    /// Entradas del menú de `menu`, como (clave de texto, acción, peligrosa).
    #[allow(
        clippy::too_many_lines,
        reason = "una lista de entradas por tipo de ref"
    )]
    fn menu_entries(&self, menu: &RefMenu, cx: &App) -> Vec<Option<(String, MenuAction)>> {
        let op = |op: Operation| -> MenuAction {
            Rc::new(
                move |this: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
                    this.run_operation(op.clone(), cx);
                },
            )
        };
        let confirmed = |op: Operation, title: String| -> MenuAction {
            Rc::new(
                move |this: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                    this.run_confirmed(op.clone(), title.clone(), window, cx);
                },
            )
        };
        let copy = |text: String| -> MenuAction {
            Rc::new(
                move |_: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                },
            )
        };
        let new_branch = |start: String| -> MenuAction {
            Rc::new(
                move |this: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                    let start = start.clone();
                    this.prompt_text(
                        t("ops.new_branch_title"),
                        t("ops.new_branch_placeholder"),
                        String::new(),
                        Rc::new(move |this, name, _, cx| this.create_branch(&name, &start, cx)),
                        window,
                        cx,
                    );
                },
            )
        };
        let new_tag = |target: String| -> MenuAction {
            Rc::new(
                move |this: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                    let target = target.clone();
                    this.prompt_text(
                        t("ops.new_tag_title"),
                        t("ops.new_tag_placeholder"),
                        String::new(),
                        Rc::new(move |this, name, _, cx| {
                            let name = name.trim().to_owned();
                            if !name.is_empty() {
                                this.run_operation(
                                    Operation::CreateTag {
                                        name,
                                        target: target.clone(),
                                        message: None,
                                    },
                                    cx,
                                );
                            }
                        }),
                        window,
                        cx,
                    );
                },
            )
        };
        let refs = self.snapshot_refs(cx);
        let default_remote = refs.as_ref().and_then(|s| {
            s.refs
                .remotes
                .iter()
                .find(|r| r.name == "origin")
                .or_else(|| s.refs.remotes.first())
                .map(|r| r.name.clone())
        });
        let mut entries: Vec<Option<(String, MenuAction)>> = Vec::new();
        match menu {
            RefMenu::Local {
                name,
                current,
                upstream,
            } => {
                if !current {
                    let n = name.clone();
                    entries.push(Some((
                        t_with("menu.checkout", &[("name", name)]),
                        Rc::new(
                            move |this: &mut Workspace,
                                  _: &mut Window,
                                  cx: &mut Context<Workspace>| {
                                this.checkout_branch(&n, cx);
                            },
                        ),
                    )));
                }
                if let Some(push) = refs
                    .as_ref()
                    .and_then(|s| push_branch_options(&s.refs, name).ok())
                {
                    entries.push(Some((
                        t_with("menu.push", &[("name", name)]),
                        op(Operation::Push(push)),
                    )));
                }
                entries.push(None);
                entries.push(Some((t("menu.new_branch_here"), new_branch(name.clone()))));
                entries.push(Some((t("menu.new_tag_here"), new_tag(name.clone()))));
                let old = name.clone();
                entries.push(Some((
                    t("menu.rename"),
                    Rc::new(
                        move |this: &mut Workspace,
                              window: &mut Window,
                              cx: &mut Context<Workspace>| {
                            let old = old.clone();
                            this.prompt_text(
                                t_with("menu.rename_title", &[("name", &old)]),
                                t("ops.new_branch_placeholder"),
                                old.clone(),
                                Rc::new(move |this, new, _, cx| {
                                    let new = new.trim().to_owned();
                                    if !new.is_empty() && new != old {
                                        this.run_operation(
                                            Operation::RenameBranch {
                                                old: old.clone(),
                                                new,
                                            },
                                            cx,
                                        );
                                    }
                                }),
                                window,
                                cx,
                            );
                        },
                    ),
                )));
                if upstream.is_some() {
                    entries.push(Some((
                        t("menu.unset_upstream"),
                        op(Operation::SetUpstream {
                            branch: name.clone(),
                            upstream: None,
                        }),
                    )));
                }
                if !current {
                    entries.push(Some((
                        t_with("menu.delete_branch", &[("name", name)]),
                        confirmed(
                            Operation::DeleteBranch {
                                name: name.clone(),
                                force: false,
                            },
                            t("menu.delete_title"),
                        ),
                    )));
                }
                entries.push(None);
                entries.push(Some((t("menu.copy_name"), copy(name.clone()))));
            }
            RefMenu::Remote { remote, name } => {
                let (r, n) = (remote.clone(), name.clone());
                entries.push(Some((
                    t_with("menu.checkout", &[("name", name)]),
                    Rc::new(
                        move |this: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
                            this.checkout_remote(&r, &n, cx);
                        },
                    ),
                )));
                let short = format!("{remote}/{name}");
                entries.push(Some((t("menu.new_branch_here"), new_branch(short.clone()))));
                entries.push(None);
                entries.push(Some((
                    t_with("menu.delete_remote_branch", &[("name", &short)]),
                    confirmed(
                        Operation::DeleteRemoteBranch {
                            remote: remote.clone(),
                            name: name.clone(),
                        },
                        t("menu.delete_title"),
                    ),
                )));
                entries.push(None);
                entries.push(Some((t("menu.copy_name"), copy(short))));
            }
            RefMenu::Tag(name) => {
                if let Some(remote) = &default_remote {
                    entries.push(Some((
                        t_with("menu.push_tag", &[("remote", remote)]),
                        op(Operation::PushTag {
                            remote: remote.clone(),
                            name: name.clone(),
                            delete: false,
                        }),
                    )));
                }
                entries.push(Some((t("menu.new_branch_here"), new_branch(name.clone()))));
                entries.push(None);
                entries.push(Some((
                    t_with("menu.delete_tag", &[("name", name)]),
                    confirmed(Operation::DeleteTag(name.clone()), t("menu.delete_title")),
                )));
                if let Some(remote) = &default_remote {
                    entries.push(Some((
                        t_with("menu.delete_remote_tag", &[("remote", remote)]),
                        confirmed(
                            Operation::PushTag {
                                remote: remote.clone(),
                                name: name.clone(),
                                delete: true,
                            },
                            t("menu.delete_title"),
                        ),
                    )));
                }
                entries.push(None);
                entries.push(Some((t("menu.copy_name"), copy(name.clone()))));
            }
            RefMenu::Stash(index) => {
                let index = *index;
                entries.push(Some((
                    t("menu.stash_apply"),
                    op(Operation::StashApply(index)),
                )));
                entries.push(Some((t("menu.stash_pop"), op(Operation::StashPop(index)))));
                entries.push(Some((
                    t("menu.rename"),
                    Rc::new(
                        move |this: &mut Workspace,
                              window: &mut Window,
                              cx: &mut Context<Workspace>| {
                            this.prompt_text(
                                t("menu.stash_rename_title"),
                                t("menu.stash_message"),
                                String::new(),
                                Rc::new(move |this, message, _, cx| {
                                    let message = message.trim().to_owned();
                                    if !message.is_empty() {
                                        this.run_operation(
                                            Operation::StashRename { index, message },
                                            cx,
                                        );
                                    }
                                }),
                                window,
                                cx,
                            );
                        },
                    ),
                )));
                entries.push(None);
                entries.push(Some((
                    t("menu.stash_drop"),
                    confirmed(Operation::StashDrop(index), t("menu.delete_title")),
                )));
            }
            RefMenu::Commit(oid) => {
                let sha = oid.to_string();
                entries.push(Some((t("menu.new_branch_here"), new_branch(sha.clone()))));
                entries.push(Some((t("menu.new_tag_here"), new_tag(sha.clone()))));
                entries.push(Some((
                    t("menu.checkout_detached"),
                    op(Operation::Checkout {
                        target: sha.clone(),
                        detach: true,
                        changes: LocalChanges::Keep,
                    }),
                )));
                entries.push(None);
                entries.push(Some((t("menu.copy_sha"), copy(sha))));
            }
        }
        entries
    }
}

/// Constructor del menú contextual de `menu` para `context_menu`.
pub(crate) fn ref_menu(
    view: Entity<Workspace>,
    menu: RefMenu,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |popup, _, cx| build_menu(&view, &menu, popup, cx)
}

fn build_menu(view: &Entity<Workspace>, menu: &RefMenu, popup: PopupMenu, cx: &App) -> PopupMenu {
    let entries = view.read(cx).menu_entries(menu, cx);
    entries.into_iter().fold(popup, |popup, entry| match entry {
        None => popup.separator(),
        Some((label, action)) => {
            let view = view.clone();
            popup.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                let action = action.clone();
                view.update(cx, |this, cx| action(this, window, cx));
            }))
        }
    })
}

/// Menú de las filas del grafo (commits y stashes).
pub(crate) fn graph_row_menu(view: Entity<Workspace>) -> freekraken_graph_view::RowMenu {
    Rc::new(move |node, popup, _, cx| {
        let NodeId::Commit(oid) = node else {
            return popup;
        };
        // Las filas de stash también son commits; su menú es el del stash.
        let stash = view.read(cx).snapshot_refs(cx).and_then(|s| {
            s.refs
                .stashes
                .iter()
                .find(|st| st.oid == oid)
                .map(|st| st.index)
        });
        let menu = stash.map_or(RefMenu::Commit(oid), RefMenu::Stash);
        build_menu(&view, &menu, popup, cx)
    })
}

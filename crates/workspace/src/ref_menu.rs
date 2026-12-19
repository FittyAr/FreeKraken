//! Menús contextuales de ramas, remotos, tags, stashes y commits, y la
//! acción del doble clic en el panel izquierdo (BRANCH-*, TAG-*, STASH-*).

use std::rc::Rc;

use freekraken_git::{Oid, RefKind, RefLabel};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{LocalChanges, NodeId, Operation, RefKey};
use freekraken_settings::LocalChangesPolicy;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::menu::{PopupMenu, PopupMenuItem};
use gpui::component::{WindowExt as _, h_flex};
use gpui::{App, ClipboardItem, Context, Entity, ParentElement as _, Styled as _, Window, div};

use freekraken_hosting::WebTarget;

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
    Worktree {
        path: std::path::PathBuf,
        main: bool,
        current: bool,
    },
    Submodule(std::path::PathBuf),
    Gitflow(GitflowItem),
    /// Un remoto (su carpeta en el panel izquierdo).
    RemoteRepo {
        name: String,
        url: Option<String>,
    },
}

/// Entrada de la sección «Gitflow» del panel izquierdo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GitflowItem {
    Init,
    Start(freekraken_repo_state::FlowKind),
    /// Una rama en curso (nombre sin el prefijo).
    Branch {
        kind: freekraken_repo_state::FlowKind,
        name: String,
        branch: String,
        current: bool,
    },
}

/// Continuación tras elegir qué hacer con los cambios locales.
type ThenChanges = Rc<dyn Fn(&mut Workspace, LocalChanges, &mut Context<Workspace>)>;

/// Lo que hace una entrada de menú sobre el workspace.
pub(crate) type MenuAction = Rc<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

impl Workspace {
    /// Doble clic: cambiar a la rama, seguir la remota o aplicar el stash.
    pub(crate) fn ref_default_action(
        &mut self,
        menu: &RefMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match menu {
            RefMenu::Local {
                name,
                current: false,
                ..
            } => {
                let name = name.clone();
                self.ask_local_changes(window, cx, move |this, changes, cx| {
                    this.checkout_branch_with(&name, changes, cx);
                });
            }
            RefMenu::Remote { remote, name } => {
                let (remote, name) = (remote.clone(), name.clone());
                self.ask_local_changes(window, cx, move |this, changes, cx| {
                    this.checkout_remote_with(&remote, &name, changes, cx);
                });
            }
            RefMenu::Stash(index) => self.run_operation(Operation::StashApply(*index), cx),
            RefMenu::Worktree {
                path,
                current: false,
                ..
            } => self.open_paths(vec![path.clone()], window, cx),
            RefMenu::Gitflow(GitflowItem::Init) => self.prompt_gitflow_init(window, cx),
            RefMenu::Gitflow(GitflowItem::Start(kind)) => {
                self.prompt_gitflow_start(*kind, window, cx);
            }
            RefMenu::Gitflow(GitflowItem::Branch { kind, name, .. }) => {
                self.prompt_gitflow_finish(*kind, name.clone(), false, false, window, cx);
            }
            RefMenu::Submodule(path) => {
                let root = self
                    .active_tab()
                    .map(|tab| tab.repo.read(cx).path().to_path_buf());
                if let Some(root) = root {
                    self.open_paths(vec![root.join(path)], window, cx);
                }
            }
            _ => {}
        }
    }

    /// Doble clic en una etiqueta del grafo (propia o fantasma): lo mismo
    /// que el doble clic en la rama del panel izquierdo.
    pub(crate) fn on_label_activated(
        &mut self,
        label: &RefLabel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let menu = match label.kind {
            RefKind::LocalBranch => Some(RefMenu::Local {
                name: label.name.clone(),
                current: label.is_head,
                upstream: None,
            }),
            RefKind::RemoteBranch => self.snapshot_refs(cx).and_then(|s| {
                s.refs
                    .remote_branches
                    .iter()
                    .find(|b| b.short_name() == label.name)
                    .map(|b| RefMenu::Remote {
                        remote: b.remote.clone(),
                        name: b.name.clone(),
                    })
            }),
            RefKind::Head | RefKind::Tag | RefKind::Prefetch | RefKind::Notes => None,
        };
        if let Some(menu) = menu {
            self.ref_default_action(&menu, window, cx);
        }
    }

    /// Cambia a la rama local `name` llevando los cambios locales.
    pub fn checkout_branch(&mut self, name: &str, cx: &mut Context<Self>) {
        self.checkout_branch_with(name, LocalChanges::Keep, cx);
    }

    pub fn checkout_branch_with(
        &mut self,
        name: &str,
        changes: LocalChanges,
        cx: &mut Context<Self>,
    ) {
        self.run_operation(
            Operation::Checkout {
                target: name.to_owned(),
                detach: false,
                changes,
            },
            cx,
        );
    }

    /// Pide nombre y mensaje de un tag nuevo en `target`.
    pub(crate) fn prompt_new_tag(
        &mut self,
        target: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // El título dice dónde se crea. Con tags de versión, se propone el
        // siguiente parche y el título dice el último y las otras opciones.
        let place = self.describe_target(&target, cx);
        let (title, suggested) = match self.next_tag_suggestion(cx) {
            Some(next) => (
                t_with(
                    "ops.new_tag_title_next",
                    &[
                        ("target", &place),
                        ("latest", &next.latest),
                        ("patch", &next.patch),
                        ("minor", &next.minor),
                        ("major", &next.major),
                    ],
                ),
                next.patch,
            ),
            None => (
                t_with("ops.new_tag_title", &[("target", &place)]),
                String::new(),
            ),
        };
        self.prompt_fields(
            title,
            vec![
                (t("ops.new_tag_placeholder"), suggested),
                (t("ops.new_tag_message"), String::new()),
            ],
            Rc::new(move |this, values, _, cx| {
                let mut values = values.into_iter();
                let name = values.next().unwrap_or_default().trim().to_owned();
                let message = values
                    .next()
                    .map(|m| m.trim().to_owned())
                    .filter(|m| !m.is_empty());
                if !name.is_empty() {
                    this.run_operation(
                        Operation::CreateTag {
                            name,
                            target: target.clone(),
                            message,
                        },
                        cx,
                    );
                }
            }),
            window,
            cx,
        );
    }

    /// Texto para un destino de rama o de tag: el nombre de la rama, o el
    /// SHA corto y el resumen del commit.
    pub(crate) fn describe_target(&self, target: &str, cx: &App) -> String {
        let snapshot = self.active_snapshot(cx);
        let oid = match target.parse::<Oid>() {
            Ok(oid) => Some(oid),
            Err(_) if target == "HEAD" => {
                if let Some(branch) = self.current_branch(cx) {
                    return branch;
                }
                snapshot.as_ref().and_then(|s| s.refs.head.oid())
            }
            Err(_) => return target.to_owned(),
        };
        let Some(oid) = oid else {
            return target.to_owned();
        };
        let summary = snapshot.and_then(|s| {
            s.items.iter().find_map(|item| match item {
                freekraken_repo_state::GraphItem::Commit(c) if c.oid == oid => {
                    Some(c.summary.clone())
                }
                _ => None,
            })
        });
        match summary {
            Some(summary) => format!("{} «{summary}»", oid.short(7)),
            None => oid.short(7),
        }
    }

    /// Si hay cambios sin commitear y la ventana puede mostrar diálogos,
    /// pregunta qué hacer con ellos antes de cambiar de rama.
    pub(crate) fn ask_local_changes(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl Fn(&mut Workspace, LocalChanges, &mut Context<Workspace>) + 'static,
    ) {
        let dirty = self.active_tab().is_some_and(|tab| {
            tab.repo
                .read(cx)
                .snapshot()
                .is_some_and(|s| !s.working.is_clean())
        });
        let can_ask = window.root::<gpui::base::Root>().flatten().is_some();
        let policy = match self.settings.git.local_changes {
            LocalChangesPolicy::Ask if dirty && can_ask => None,
            LocalChangesPolicy::Stash if dirty => Some(LocalChanges::Stash),
            _ => Some(LocalChanges::Keep),
        };
        if let Some(changes) = policy {
            then(self, changes, cx);
            return;
        }
        let this = cx.entity().downgrade();
        let then: ThenChanges = Rc::new(then);
        window.open_dialog(cx, move |dialog, _, _| {
            let choice = |id: &'static str, key: &str, changes: LocalChanges, primary: bool| {
                let this = this.clone();
                let then = then.clone();
                let button = Button::new(id)
                    .label(t(key))
                    .on_click(move |_, window, cx| {
                        let then = then.clone();
                        let _ = this.update(cx, |this, cx| then(this, changes, cx));
                        window.close_dialog(cx);
                    });
                if primary { button.primary() } else { button }
            };
            dialog
                .title(t("checkout.title"))
                .w(gpui::px(600.))
                .child(div().text_sm().child(t("checkout.body")))
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("checkout-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(choice(
                            "checkout-discard",
                            "checkout.discard",
                            LocalChanges::Discard,
                            false,
                        ))
                        .child(choice(
                            "checkout-stash",
                            "checkout.stash",
                            LocalChanges::Stash,
                            false,
                        ))
                        .child(choice(
                            "checkout-keep",
                            "checkout.keep",
                            LocalChanges::Keep,
                            true,
                        )),
                )
        });
    }

    /// Cambia a una rama local que sigue a `remote/name`; si ya existe una
    /// local con ese nombre, cambia a ella y, si la sigue y solo está por
    /// detrás, la avanza.
    pub fn checkout_remote(&mut self, remote: &str, name: &str, cx: &mut Context<Self>) {
        self.checkout_remote_with(remote, name, LocalChanges::Keep, cx);
    }

    pub fn checkout_remote_with(
        &mut self,
        remote: &str,
        name: &str,
        changes: LocalChanges,
        cx: &mut Context<Self>,
    ) {
        let remote_branch = format!("{remote}/{name}");
        let local = self
            .snapshot_refs(cx)
            .and_then(|s| s.refs.branches.iter().find(|b| b.name == name).cloned());
        let Some(local) = local else {
            self.run_operation(
                Operation::CheckoutRemote {
                    remote_branch,
                    changes,
                },
                cx,
            );
            return;
        };
        self.checkout_branch_with(name, changes, cx);
        // Solo si sigue a esa remota y no tiene commits propios (BR-04).
        let behind = local.upstream.as_deref() == Some(remote_branch.as_str())
            && matches!(local.ahead_behind, Some((0, behind)) if behind > 0);
        if behind {
            self.run_operation(
                Operation::FastForward {
                    branch: name.to_owned(),
                    to: remote_branch,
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

    /// Siguientes tags posibles según los de versión del repo activo
    /// (TAG-05); el diálogo de tag nuevo propone el parche.
    pub fn next_tag_suggestion(&self, cx: &App) -> Option<freekraken_git::NextTags> {
        let snapshot = self.snapshot_refs(cx)?;
        freekraken_git::next_tags(snapshot.refs.tags.iter().map(|tag| tag.name.as_str()))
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
        let delete = |op: Operation| -> MenuAction {
            Rc::new(
                move |this: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                    this.confirm_delete_branch(op.clone(), window, cx);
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
        // «Ver en <proveedor>» si el remoto es de un proveedor conocido.
        let on_provider = |remote: Option<&str>, target: WebTarget| {
            self.provider_url(remote, target, cx)
                .map(|(url, provider)| {
                    let action: MenuAction = Rc::new(
                        move |_: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
                            cx.open_url(&url);
                        },
                    );
                    (
                        t_with("menu.open_provider", &[("provider", provider)]),
                        action,
                    )
                })
        };
        let new_branch = |start: String| -> MenuAction {
            Rc::new(
                move |this: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                    this.prompt_new_branch(start.clone(), "", window, cx);
                },
            )
        };
        let new_tag = |target: String| -> MenuAction {
            Rc::new(
                move |this: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                    this.prompt_new_tag(target.clone(), window, cx);
                },
            )
        };
        // GRAPH-12: fijar la rama en el carril 0 o soltarla.
        let pinned = self
            .active_tab()
            .and_then(|tab| tab.repo.read(cx).pinned().cloned());
        let pin = |key: RefKey| -> (String, MenuAction) {
            let is_pinned = pinned.as_ref() == Some(&key);
            let label = t(if is_pinned {
                "menu.unpin"
            } else {
                "menu.pin_left"
            });
            let action: MenuAction = Rc::new(
                move |this: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
                    let next = (!is_pinned).then(|| key.clone());
                    if let Some(tab) = this.active_tab() {
                        tab.repo.update(cx, |repo, cx| repo.set_pinned(next, cx));
                    }
                },
            );
            (label, action)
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
                                  window: &mut Window,
                                  cx: &mut Context<Workspace>| {
                                let n = n.clone();
                                this.ask_local_changes(window, cx, move |this, changes, cx| {
                                    this.checkout_branch_with(&n, changes, cx);
                                });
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
                if self.active_hosting().is_some() {
                    let branch = name.clone();
                    entries.push(Some((
                        t("menu.create_pull"),
                        Rc::new(
                            move |this: &mut Workspace,
                                  window: &mut Window,
                                  cx: &mut Context<Workspace>| {
                                this.open_create_pull(&branch, window, cx);
                            },
                        ),
                    )));
                }
                entries.push(None);
                entries.push(Some((t("menu.new_branch_here"), new_branch(name.clone()))));
                entries.push(Some((t("menu.new_tag_here"), new_tag(name.clone()))));
                if !current {
                    let branch = name.clone();
                    entries.push(Some((
                        t("menu.new_worktree"),
                        Rc::new(
                            move |this: &mut Workspace,
                                  window: &mut Window,
                                  cx: &mut Context<Workspace>| {
                                this.prompt_worktree(branch.clone(), window, cx);
                            },
                        ),
                    )));
                }
                let old = name.clone();
                let tracked = upstream.clone();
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
                                {
                                    let tracked = tracked.clone();
                                    Rc::new(move |this, new, window, cx| {
                                        let new = freekraken_git::sanitize_branch_name(&new);
                                        if new.is_empty()
                                            || new == old
                                            || !this.check_branch_rule(&new, window, cx)
                                        {
                                            return;
                                        }
                                        // Git conserva el upstream: un push iría a la
                                        // rama remota con el nombre viejo.
                                        if let Some(upstream) = &tracked {
                                            crate::view::notify_info(
                                                window,
                                                t_with(
                                                    "menu.rename_upstream",
                                                    &[("name", &new), ("upstream", upstream)],
                                                ),
                                                cx,
                                            );
                                        }
                                        this.run_operation(
                                            Operation::RenameBranch {
                                                old: old.clone(),
                                                new,
                                            },
                                            cx,
                                        );
                                    })
                                },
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
                    // Si sus commits no están en la rama actual, Git no la
                    // borra sin forzar: se avisa antes de que se pierdan.
                    let merged = refs.as_ref().is_some_and(|s| {
                        s.refs
                            .branches
                            .iter()
                            .find(|b| b.name == *name)
                            .and_then(|b| s.head_contains(b.target))
                            == Some(true)
                    });
                    let op = Operation::DeleteBranch {
                        name: name.clone(),
                        force: !merged,
                    };
                    let action = delete(op);
                    entries.push(Some((
                        t_with("menu.delete_branch", &[("name", name)]),
                        action,
                    )));
                }
                entries.extend(crate::daily_menu::local_branch(
                    name,
                    *current,
                    upstream.as_deref(),
                    refs.as_deref(),
                ));
                entries.push(None);
                entries.push(Some(pin(RefKey::Local(name.clone()))));
                let tracked = upstream.as_deref().and_then(|u| self.split_upstream(u, cx));
                if let Some((remote, branch)) = tracked {
                    entries.push(on_provider(Some(&remote), WebTarget::Branch(branch)));
                }
                entries.push(Some((t("menu.copy_name"), copy(name.clone()))));
            }
            RefMenu::Remote { remote, name } => {
                let (r, n) = (remote.clone(), name.clone());
                entries.push(Some((
                    t_with("menu.checkout", &[("name", name)]),
                    Rc::new(
                        move |this: &mut Workspace,
                              window: &mut Window,
                              cx: &mut Context<Workspace>| {
                            let (r, n) = (r.clone(), n.clone());
                            this.ask_local_changes(window, cx, move |this, changes, cx| {
                                this.checkout_remote_with(&r, &n, changes, cx);
                            });
                        },
                    ),
                )));
                let short = format!("{remote}/{name}");
                entries.push(Some((t("menu.new_branch_here"), new_branch(short.clone()))));
                entries.push(None);
                entries.push(Some((
                    t_with("menu.delete_remote_branch", &[("name", &short)]),
                    delete(Operation::DeleteRemoteBranch {
                        remote: remote.clone(),
                        name: name.clone(),
                    }),
                )));
                entries.push(None);
                entries.push(Some(pin(RefKey::Remote(remote.clone(), name.clone()))));
                if let Some(entry) = on_provider(Some(remote), WebTarget::Branch(name)) {
                    entries.push(Some(entry));
                }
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
                entries.extend(crate::daily_menu::tag(name, default_remote.as_deref()));
                entries.push(None);
                entries.push(Some((t("menu.copy_name"), copy(name.clone()))));
            }
            RefMenu::RemoteRepo { name, url } => {
                entries.extend(crate::daily_menu::remote(name, url.as_deref()));
            }
            RefMenu::Stash(index) => {
                let index = *index;
                let current_message = refs
                    .as_ref()
                    .and_then(|s| s.refs.stashes.iter().find(|st| st.index == index))
                    .map_or_default(|st| {
                        // Git guarda «On rama: mensaje»; se edita el mensaje.
                        let message = st.message.as_str();
                        match message.split_once(": ") {
                            Some((prefix, rest))
                                if prefix.starts_with("On ") || prefix.starts_with("WIP on ") =>
                            {
                                rest.to_owned()
                            }
                            _ => message.to_owned(),
                        }
                    });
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
                            let current = current_message.clone();
                            this.prompt_text(
                                t("menu.stash_rename_title"),
                                t("menu.stash_message"),
                                current_message.clone(),
                                Rc::new(move |this, message, _, cx| {
                                    let message = message.trim().to_owned();
                                    if !message.is_empty() && message != current {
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
                // Ocultar o volver a mostrar el stash (STASH-01).
                if let Some(oid) = refs
                    .as_ref()
                    .and_then(|s| s.refs.stashes.iter().find(|st| st.index == index))
                    .map(|st| st.oid.to_string())
                {
                    let hidden = self
                        .active_repo()
                        .is_some_and(|repo| self.is_stash_hidden(repo.entity_id(), &oid));
                    entries.push(Some((
                        t(if hidden {
                            "menu.stash_show"
                        } else {
                            "menu.stash_hide"
                        }),
                        Rc::new(
                            move |this: &mut Workspace,
                                  _: &mut Window,
                                  cx: &mut Context<Workspace>| {
                                this.toggle_stash_hidden(oid.clone(), cx);
                            },
                        ),
                    )));
                }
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
                let commit = *oid;
                entries.push(Some((
                    t("menu.checkout_detached"),
                    Rc::new(
                        move |this: &mut Workspace,
                              window: &mut Window,
                              cx: &mut Context<Workspace>| {
                            this.checkout_detached(commit, window, cx);
                        },
                    ),
                )));
                let base = *oid;
                entries.push(Some((
                    t("menu.new_worktree_here"),
                    Rc::new(
                        move |this: &mut Workspace,
                              window: &mut Window,
                              cx: &mut Context<Workspace>| {
                            this.prompt_worktree_at(commit, window, cx);
                        },
                    ),
                )));
                entries.push(Some((
                    t("menu.compare_workdir"),
                    Rc::new(
                        move |this: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
                            this.compare_with_workdir(base, cx);
                        },
                    ),
                )));
                entries.push(None);
                if let Some(entry) = on_provider(None, WebTarget::Commit(&sha)) {
                    entries.push(Some(entry));
                }
                entries.push(Some((t("menu.copy_sha"), copy(sha))));
            }
            RefMenu::Worktree {
                path,
                main,
                current,
            } => {
                if !current {
                    let open = path.clone();
                    entries.push(Some((
                        t("menu.open_worktree"),
                        Rc::new(
                            move |this: &mut Workspace,
                                  window: &mut Window,
                                  cx: &mut Context<Workspace>| {
                                this.open_paths(vec![open.clone()], window, cx);
                            },
                        ),
                    )));
                    let here = path.clone();
                    entries.push(Some((
                        t("menu.open_worktree_here"),
                        Rc::new(
                            move |this: &mut Workspace,
                                  window: &mut Window,
                                  cx: &mut Context<Workspace>| {
                                this.open_worktree_here(&here, window, cx);
                            },
                        ),
                    )));
                }
                entries.extend(self.worktree_entries(path, *main, cx));
                if !main && !current {
                    entries.push(Some((
                        t("menu.remove_worktree"),
                        confirmed(
                            Operation::RemoveWorktree {
                                path: path.clone(),
                                force: false,
                            },
                            t("menu.delete_title"),
                        ),
                    )));
                    // Con rama propia, quitarlo y borrarla de una vez.
                    let branch = refs.as_ref().and_then(|s| {
                        s.refs
                            .worktrees
                            .iter()
                            .find(|w| w.path == *path)
                            .and_then(|w| w.branch.clone())
                    });
                    if let Some(branch) = branch {
                        // Su copia publicada, si la tiene.
                        let remote = refs.as_ref().and_then(|s| s.refs.published_branch(&branch));
                        entries.push(Some((
                            t_with("menu.remove_worktree_branch", &[("name", &branch)]),
                            confirmed(
                                Operation::RemoveWorktreeAndBranch {
                                    path: path.clone(),
                                    branch: branch.clone(),
                                    remote: None,
                                },
                                t("menu.delete_title"),
                            ),
                        )));
                        if let Some((remote, name)) = remote {
                            entries.push(Some((
                                t_with(
                                    "menu.remove_worktree_branch_remote",
                                    &[("name", &branch), ("remote", &remote)],
                                ),
                                confirmed(
                                    Operation::RemoveWorktreeAndBranch {
                                        path: path.clone(),
                                        branch,
                                        remote: Some((remote, name)),
                                    },
                                    t("menu.delete_title"),
                                ),
                            )));
                        }
                    }
                }
                entries.push(None);
                entries.push(Some((
                    t("menu.copy_path"),
                    copy(path.display().to_string()),
                )));
            }
            RefMenu::Submodule(path) => {
                let open = path.clone();
                entries.push(Some((
                    t("menu.open_submodule"),
                    Rc::new(
                        move |this: &mut Workspace,
                              window: &mut Window,
                              cx: &mut Context<Workspace>| {
                            let menu = RefMenu::Submodule(open.clone());
                            this.ref_default_action(&menu, window, cx);
                        },
                    ),
                )));
                entries.extend(self.submodule_entries(path, cx));
                entries.push(Some((
                    t("menu.update_submodules"),
                    op(Operation::UpdateSubmodules),
                )));
                entries.extend(self.submodule_admin_entries(path, cx));
                entries.push(None);
                entries.push(Some((
                    t("menu.copy_path"),
                    copy(path.display().to_string()),
                )));
            }
            RefMenu::Gitflow(GitflowItem::Branch {
                kind,
                name,
                branch,
                current,
            }) => {
                let finish = |rebase: bool, keep: bool| -> MenuAction {
                    let (kind, name) = (*kind, name.clone());
                    Rc::new(
                        move |this: &mut Workspace,
                              window: &mut Window,
                              cx: &mut Context<Workspace>| {
                            this.prompt_gitflow_finish(
                                kind,
                                name.clone(),
                                rebase,
                                keep,
                                window,
                                cx,
                            );
                        },
                    )
                };
                entries.push(Some((t("gitflow.finish"), finish(false, false))));
                if *kind == freekraken_repo_state::FlowKind::Feature {
                    entries.push(Some((t("gitflow.finish_rebase"), finish(true, false))));
                }
                entries.push(Some((t("gitflow.finish_keep"), finish(false, true))));
                if !current {
                    let target = branch.clone();
                    entries.push(None);
                    entries.push(Some((
                        t_with("menu.checkout", &[("name", branch)]),
                        Rc::new(
                            move |this: &mut Workspace,
                                  window: &mut Window,
                                  cx: &mut Context<Workspace>| {
                                let target = target.clone();
                                this.ask_local_changes(window, cx, move |this, changes, cx| {
                                    this.checkout_branch_with(&target, changes, cx);
                                });
                            },
                        ),
                    )));
                }
            }
            RefMenu::Gitflow(_) => {}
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
    let mut entries = view.read(cx).menu_entries(menu, cx);
    // Merge, rebase… antes del último grupo (copiar).
    let extra = view.read(cx).sequence_entries(menu, cx);
    let at = entries
        .iter()
        .rposition(Option::is_none)
        .unwrap_or(entries.len());
    entries.splice(at..at, extra);
    entries.extend(view.read(cx).plugin_ref_entries(menu));
    fill_menu(view, entries, popup)
}

/// Añade `entries` a `popup` (`None` es un separador).
pub(crate) fn fill_menu(
    view: &Entity<Workspace>,
    entries: Vec<Option<(String, MenuAction)>>,
    popup: PopupMenu,
) -> PopupMenu {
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
        // Clic derecho dentro de una selección múltiple: acciones para todos.
        let selection = view
            .read(cx)
            .active_tab()
            .map_or_default(|tab| tab.repo.read(cx).selection());
        if selection.len() > 1 && selection.contains(&oid) {
            let entries = view.read(cx).multi_commit_entries(&selection, cx);
            return fill_menu(&view, entries, popup);
        }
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

//! Entradas de menú del flujo diario que completan la Fase 2: avanzar una
//! rama sin cambiar a ella (BR-07), cambiar el upstream (BR-06), borrar la
//! rama local y la remota a la vez (BR-05), force push (SYNC-03), remotos
//! (SYNC-07), anotar un tag y borrarlo en los dos lados (TAG-01, TAG-03) y
//! confirmar el cambio a un commit sin rama (BR-10).

use std::rc::Rc;

use freekraken_git::Oid;
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{Operation, RepoSnapshot};
use gpui::{Context, Window};

use crate::Workspace;
use crate::git_actions::push_branch_options;
use crate::ref_menu::MenuAction;

/// Entradas: texto y acción; `None` es un separador.
pub(crate) type Entries = Vec<Option<(String, MenuAction)>>;

fn action(
    f: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> MenuAction {
    Rc::new(f)
}

/// Extras del menú de una rama local.
pub(crate) fn local_branch(
    name: &str,
    current: bool,
    upstream: Option<&str>,
    snapshot: Option<&RepoSnapshot>,
) -> Entries {
    let mut entries = Entries::new();
    let branch = snapshot.and_then(|s| s.refs.branches.iter().find(|b| b.name == name));
    // BR-07: avanzar hasta el upstream si solo está por detrás.
    if let (Some(upstream), Some((0, behind))) = (upstream, branch.and_then(|b| b.ahead_behind))
        && behind > 0
    {
        let (n, u) = (name.to_owned(), upstream.to_owned());
        entries.push(Some((
            t_with("sync.fast_forward_to", &[("name", upstream)]),
            action(move |this, _, cx| {
                this.run_operation(
                    Operation::FastForward {
                        branch: n.clone(),
                        target: u.clone(),
                    },
                    cx,
                );
            }),
        )));
    }
    // SYNC-03: force push con confirmación.
    if let Some(push) = snapshot.and_then(|s| push_branch_options(&s.refs, name).ok())
        && !push.set_upstream
    {
        entries.push(Some((
            t("sync.force_push"),
            action(move |this, window, cx| this.force_push(push.clone(), window, cx)),
        )));
    }
    // BR-06: fijar o cambiar el upstream.
    let n = name.to_owned();
    let initial = upstream.unwrap_or_default().to_owned();
    entries.push(Some((
        t("sync.set_upstream"),
        action(move |this, window, cx| this.prompt_upstream(&n, &initial, window, cx)),
    )));
    // BR-05: borrar la local y la remota a la vez.
    if !current
        && let Some((remote, remote_name)) = upstream.and_then(|u| split_upstream(u, snapshot))
    {
        let n = name.to_owned();
        entries.push(Some((
            t("sync.delete_both"),
            action(move |this, window, cx| {
                let (n, remote, remote_name) = (n.clone(), remote.clone(), remote_name.clone());
                this.confirm(
                    t("menu.delete_title"),
                    t_with("menu.delete_unmerged", &[("name", &n)]),
                    t("sync.delete_both"),
                    true,
                    Rc::new(move |this, _, cx| {
                        this.run_operation(
                            Operation::DeleteBranch {
                                name: n.clone(),
                                force: true,
                            },
                            cx,
                        );
                        this.run_operation(
                            Operation::DeleteRemoteBranch {
                                remote: remote.clone(),
                                name: remote_name.clone(),
                            },
                            cx,
                        );
                    }),
                    window,
                    cx,
                );
            }),
        )));
    }
    entries
}

/// `origin/tema/x` → (`origin`, `tema/x`) con el remoto más largo que
/// encaje.
fn split_upstream(upstream: &str, snapshot: Option<&RepoSnapshot>) -> Option<(String, String)> {
    let remote = snapshot?
        .refs
        .remotes
        .iter()
        .map(|r| r.name.as_str())
        .filter(|r| {
            upstream
                .strip_prefix(r)
                .is_some_and(|rest| rest.starts_with('/'))
        })
        .max_by_key(|r| r.len())?;
    Some((remote.to_owned(), upstream[remote.len() + 1..].to_owned()))
}

/// Extras del menú de un tag.
pub(crate) fn tag(name: &str, default_remote: Option<&str>) -> Entries {
    let mut entries = Entries::new();
    let n = name.to_owned();
    entries.push(Some((
        t("sync.tag_annotate"),
        action(move |this, window, cx| {
            let n = n.clone();
            this.prompt_text(
                t_with("sync.tag_annotate_title", &[("name", &n)]),
                t("ops.new_tag_message"),
                String::new(),
                Rc::new(move |this, message, _, cx| {
                    let message = message.trim().to_owned();
                    if !message.is_empty() {
                        this.run_operation(
                            Operation::AnnotateTag {
                                name: n.clone(),
                                message,
                            },
                            cx,
                        );
                    }
                }),
                window,
                cx,
            );
        }),
    )));
    if let Some(remote) = default_remote {
        let (n, remote) = (name.to_owned(), remote.to_owned());
        entries.push(Some((
            t("sync.tag_delete_both"),
            action(move |this, window, cx| {
                let (n, remote) = (n.clone(), remote.clone());
                this.confirm(
                    t("menu.delete_title"),
                    t_with("menu.delete_tag", &[("name", &n)]),
                    t("sync.tag_delete_both"),
                    true,
                    Rc::new(move |this, _, cx| {
                        this.run_operation(Operation::DeleteTag(n.clone()), cx);
                        this.run_operation(
                            Operation::PushTag {
                                remote: remote.clone(),
                                name: n.clone(),
                                delete: true,
                            },
                            cx,
                        );
                    }),
                    window,
                    cx,
                );
            }),
        )));
    }
    entries
}

/// Menú de un remoto (la carpeta del panel izquierdo).
pub(crate) fn remote(name: &str, url: Option<&str>) -> Entries {
    let mut entries = Entries::new();
    let n = name.to_owned();
    entries.push(Some((
        t("sync.remote_rename"),
        action(move |this, window, cx| {
            let n = n.clone();
            this.prompt_text(
                t_with("sync.remote_rename_title", &[("name", &n)]),
                t("sync.remote_name"),
                n.clone(),
                Rc::new(move |this, new, _, cx| {
                    let new = new.trim().to_owned();
                    if !new.is_empty() && new != n {
                        this.run_operation(
                            Operation::RenameRemote {
                                old: n.clone(),
                                new,
                            },
                            cx,
                        );
                    }
                }),
                window,
                cx,
            );
        }),
    )));
    let (n, current) = (name.to_owned(), url.unwrap_or_default().to_owned());
    entries.push(Some((
        t("sync.remote_edit_url"),
        action(move |this, window, cx| {
            let n = n.clone();
            this.prompt_text(
                t_with("sync.remote_edit_url_title", &[("name", &n)]),
                t("sync.remote_url"),
                current.clone(),
                Rc::new(move |this, url, _, cx| {
                    let url = url.trim().to_owned();
                    if !url.is_empty() {
                        this.run_operation(
                            Operation::SetRemoteUrl {
                                name: n.clone(),
                                url,
                            },
                            cx,
                        );
                    }
                }),
                window,
                cx,
            );
        }),
    )));
    entries.push(None);
    let n = name.to_owned();
    entries.push(Some((
        t("sync.remote_remove"),
        action(move |this, window, cx| {
            let n = n.clone();
            this.confirm(
                t_with("sync.remote_remove_title", &[("name", &n)]),
                t("sync.remote_remove_body"),
                t("sync.remote_remove"),
                true,
                Rc::new(move |this, _, cx| {
                    this.run_operation(Operation::RemoveRemote(n.clone()), cx);
                }),
                window,
                cx,
            );
        }),
    )));
    entries
}

impl Workspace {
    /// Diálogo para fijar o cambiar el upstream de `branch` (BR-06). La
    /// rama remota tiene que existir.
    pub(crate) fn prompt_upstream(
        &mut self,
        branch: &str,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let branch = branch.to_owned();
        self.prompt_text(
            t_with("sync.set_upstream_title", &[("name", &branch)]),
            t("sync.set_upstream_placeholder"),
            initial.to_owned(),
            Rc::new(move |this, upstream, window, cx| {
                if let Err(err) = this.set_upstream(&branch, upstream.trim(), cx) {
                    crate::view::notify_error(window, err, cx);
                }
            }),
            window,
            cx,
        );
    }

    /// Fija el upstream de `branch` en `upstream` (`remoto/rama`), si esa
    /// rama remota existe.
    pub fn set_upstream(
        &mut self,
        branch: &str,
        upstream: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let exists = self.active_tab().is_some_and(|tab| {
            tab.repo.read(cx).snapshot().is_some_and(|s| {
                s.refs
                    .remote_branches
                    .iter()
                    .any(|r| r.short_name() == upstream)
            })
        });
        if !exists {
            return Err(t_with("sync.unknown_upstream", &[("name", upstream)]));
        }
        self.run_operation(
            Operation::SetUpstream {
                branch: branch.to_owned(),
                upstream: Some(upstream.to_owned()),
            },
            cx,
        );
        Ok(())
    }

    /// Diálogo para añadir un remoto por URL (SYNC-07).
    pub(crate) fn prompt_add_remote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt_fields(
            t("sync.remote_add_title"),
            vec![
                (t("sync.remote_name"), String::new()),
                (t("sync.remote_url"), String::new()),
            ],
            Rc::new(|this, values, window, cx| {
                let mut values = values.into_iter().map(|v| v.trim().to_owned());
                let name = values.next().unwrap_or_default();
                let url = values.next().unwrap_or_default();
                if name.is_empty() || url.is_empty() {
                    crate::view::notify_error(window, t("sync.invalid_remote"), cx);
                    return;
                }
                this.run_operation(Operation::AddRemote { name, url }, cx);
            }),
            window,
            cx,
        );
    }

    /// Cambia a `commit` sin rama tras avisar de lo que implica (BR-10).
    pub(crate) fn checkout_detached(
        &mut self,
        commit: Oid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sha = commit.short(7);
        self.confirm(
            t_with("sync.detached_title", &[("sha", &sha)]),
            t("sync.detached_body"),
            t("sync.detached_confirm"),
            false,
            Rc::new(move |this, window, cx| {
                this.ask_local_changes(window, cx, move |this, changes, cx| {
                    this.run_operation(
                        Operation::Checkout {
                            target: commit.to_string(),
                            detach: true,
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
}

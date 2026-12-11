//! Detalle de PRs e issues en el panel derecho, checkout de un PR, merge en
//! el proveedor, comentarios y creación de PRs.

use std::path::Path;

use freekraken_hosting::{
    CheckStatus, Comment, HostError, Issue, IssueState, IssueUpdate, MergeMethod, NewIssue,
    NewPullRequest, PullRequest, PullRequestDetail, PullUpdate, Review, ReviewVerdict, Thread,
    latest_verdicts,
};
use freekraken_i18n::{t, t_with};
use freekraken_repo_state::{Operation, Repository};
use freekraken_telemetry::ACTIVITY_TARGET;
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants};
use gpui::component::checkbox::Checkbox;
use gpui::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EntityId, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, WeakEntity, Window, div, px,
};

use std::rc::Rc;

use crate::Workspace;
use crate::hosting::{Remote, cache_key, recall, remember};

/// Qué muestra el panel derecho.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Item {
    Pull(u64),
    Issue(u64),
}

/// PR o issue abierto en el panel derecho.
pub(crate) struct ItemView {
    pub repo: EntityId,
    pub item: Item,
    pub detail: Remote<PullRequestDetail>,
    /// La issue tal como la devolvió el proveedor tras editarla o cerrarla
    /// (la lista solo trae las abiertas).
    pub issue: Option<Issue>,
    /// Comentarios de la issue.
    pub comments: Remote<Vec<Comment>>,
    /// Revisiones del PR.
    pub reviews: Remote<Vec<Review>>,
    /// Comentarios de revisión sobre líneas (para las sugerencias de
    /// código).
    pub review_comments: Vec<freekraken_hosting::ReviewComment>,
    /// Sugerencias marcadas para aplicarlas juntas en un commit, por
    /// posición en la lista.
    pub picked: std::collections::BTreeSet<usize>,
    /// Pasos de las comprobaciones desplegadas, por posición.
    pub steps: std::collections::HashMap<usize, Remote<Vec<freekraken_hosting::CheckStep>>>,
    pub comment: Entity<TextareaState>,
    /// La caja de comentario con autocompletado de `@`, `#` y `:`.
    pub comment_box: Entity<crate::autocomplete::Autocomplete>,
    pub busy: bool,
    /// Sin conexión, lo que se muestra es lo guardado: hora (ms) y error.
    pub stored: Option<(i64, String)>,
}

/// Ref local donde se trae la punta de un PR para ver sus cambios sin
/// crear ninguna rama.
pub(crate) fn preview_ref(number: u64) -> String {
    format!("refs/freekraken/pr/{number}")
}

/// De dónde se trae la punta de un PR: el remoto (o la URL del fork) y la
/// ref en él.
pub(crate) fn pull_source(
    kind: freekraken_hosting::ProviderKind,
    remote: &str,
    pr: &PullRequest,
) -> (String, String) {
    let branch = format!("refs/heads/{}", pr.source_branch);
    if !pr.from_fork {
        return (remote.to_owned(), branch);
    }
    match (kind.pull_ref(pr.number), &pr.source_clone_url) {
        (Some(pull_ref), _) => (remote.to_owned(), pull_ref),
        (None, Some(url)) => (url.clone(), branch),
        (None, None) => (remote.to_owned(), branch),
    }
}

/// Guarda `fetched` en la caché si llegó bien; si no, devuelve lo guardado
/// la última vez con su hora y el error. Bloquea.
pub(crate) fn with_cache<T: serde::Serialize + serde::de::DeserializeOwned>(
    db: &freekraken_db::Database,
    key: &str,
    fetched: Result<T, HostError>,
) -> Result<(T, Option<(i64, String)>), HostError> {
    match fetched {
        Ok(value) => {
            remember(db, key, &value);
            Ok((value, None))
        }
        Err(err) => match recall::<T>(db, key) {
            Some(cached) => Ok((cached.value, Some((cached.fetched_at_ms, err.to_string())))),
            None => Err(err),
        },
    }
}

/// Base común con la rama destino y punta de un PR ya traído. Bloquea.
pub(crate) fn pull_range(
    git: &freekraken_git_cli::GitCli,
    preview: &PullPreview,
) -> Result<(freekraken_git::Oid, freekraken_git::Oid), String> {
    let head = git
        .resolve(&preview_ref(preview.number))
        .ok_or_else(|| t("pulls.preview_failed"))?;
    let target = preview
        .targets
        .iter()
        .find(|target| git.resolve(target).is_some())
        .ok_or_else(|| t("pulls.preview_no_target"))?;
    let base = git
        .run(&["merge-base", target.as_str(), &head.to_string()], None)
        .ok()
        .and_then(|out| out.stdout.trim().parse().ok())
        .ok_or_else(|| t("pulls.preview_failed"))?;
    Ok((base, head))
}

/// Vista previa pedida: espera a que termine el fetch de la punta del PR.
pub(crate) struct PullPreview {
    pub repo: EntityId,
    pub number: u64,
    /// La rama destino en el remoto (`refs/remotes/origin/main`) y, si no
    /// se trajo nunca, la local.
    pub targets: [String; 2],
}

/// Nombre de la rama local de un PR traído por su ref.
pub(crate) fn pull_branch(number: u64) -> String {
    format!("pr/{number}")
}

/// Rama sugerida para trabajar en una issue: `123-titulo-corto`.
pub(crate) fn issue_branch(number: u64, title: &str) -> String {
    use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
    let mut slug = String::new();
    // «botón» → «boton»: se descompone cada letra y se quitan las tildes.
    for c in title.nfd().filter(|c| !is_combining_mark(*c)) {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
        if slug.len() >= 40 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        format!("issue-{number}")
    } else {
        format!("{number}-{slug}")
    }
}

/// Plantilla de PR del repo, si tiene.
pub(crate) fn pull_template(root: &Path) -> Option<String> {
    const CANDIDATES: [&str; 8] = [
        ".github/pull_request_template.md",
        ".github/PULL_REQUEST_TEMPLATE.md",
        "pull_request_template.md",
        "PULL_REQUEST_TEMPLATE.md",
        "docs/pull_request_template.md",
        ".gitlab/merge_request_templates/Default.md",
        ".gitea/pull_request_template.md",
        ".azuredevops/pull_request_template.md",
    ];
    CANDIDATES
        .iter()
        .find_map(|rel| std::fs::read_to_string(root.join(rel)).ok())
}

/// Lista separada por comas, sin vacíos.
pub(crate) fn split_list(text: &str) -> Vec<String> {
    text.split(',')
        .map(|s| s.trim().trim_start_matches('@').to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

impl Workspace {
    /// El PR `number` de la lista o, si no está, el del panel derecho.
    fn find_pull(&self, number: u64) -> Option<PullRequest> {
        self.active_hosting()
            .and_then(|h| h.prs.ready())
            .and_then(|prs| prs.iter().find(|p| p.number == number))
            .or_else(|| match self.hosting.view.as_ref().map(|v| &v.detail) {
                Some(Remote::Ready(detail)) if detail.pr.number == number => Some(&detail.pr),
                _ => None,
            })
            .cloned()
    }

    /// La issue `number` de la lista o, si no está (cerrada o la lista se
    /// está cargando), la del panel derecho.
    fn find_issue(&self, number: u64) -> Option<Issue> {
        self.active_hosting()
            .and_then(|h| h.issues.ready())
            .and_then(|issues| issues.iter().find(|i| i.number == number))
            .or_else(|| {
                self.hosting
                    .view
                    .as_ref()
                    .and_then(|v| v.issue.as_ref())
                    .filter(|i| i.number == number)
            })
            .cloned()
    }

    fn open_item(&mut self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.entity_id();
        let comment = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .placeholder(t("pulls.comment_placeholder"))
        });
        let sources = Self::completion_sources(repo, cx);
        let target = crate::autocomplete::Target::Area(comment.clone());
        let comment_box =
            cx.new(|cx| crate::autocomplete::Autocomplete::new(target, sources, window, cx));
        let issue = match item {
            Item::Issue(number) => self.find_issue(number),
            Item::Pull(_) => None,
        };
        self.hosting.view = Some(ItemView {
            repo,
            item,
            detail: Remote::Idle,
            issue,
            comments: Remote::Idle,
            reviews: Remote::Idle,
            review_comments: Vec::new(),
            picked: std::collections::BTreeSet::new(),
            steps: std::collections::HashMap::new(),
            comment,
            comment_box,
            busy: false,
            stored: None,
        });
        self.load_item(cx);
    }

    /// Abre un PR en el panel derecho y pide su detalle.
    pub(crate) fn open_pull(&mut self, number: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.open_item(Item::Pull(number), window, cx);
    }

    /// Abre una issue en el panel derecho.
    pub(crate) fn open_issue(&mut self, number: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.open_item(Item::Issue(number), window, cx);
    }

    /// Cierra el PR o issue del panel derecho.
    pub(crate) fn close_item(&mut self, cx: &mut Context<Self>) {
        if self.hosting.view.take().is_some() {
            cx.notify();
        }
    }

    fn load_item(&mut self, cx: &mut Context<Self>) {
        let Some(view) = &self.hosting.view else {
            return;
        };
        let item = view.item;
        let Some(hosting) = self.hosting.repos.get(&view.repo) else {
            return;
        };
        let Some(account) = hosting.account.clone() else {
            return;
        };
        let repo = hosting.repo.clone();
        let host = self.host_for(&account);
        let db = self.services.db.clone();
        let Some(view) = &mut self.hosting.view else {
            return;
        };
        match item {
            Item::Pull(number) => {
                view.detail = Remote::Loading;
                view.reviews = Remote::Loading;
                view.steps.clear();
                let key = cache_key(&account, Some(&repo), &format!("pr:{number}"));
                let task = cx.background_spawn(async move {
                    // Los comentarios de revisión solo sirven para las
                    // sugerencias: si fallan, no hay sugerencias.
                    let notes = host
                        .as_ref()
                        .ok()
                        .and_then(|host| host.review_comments(&repo, number).ok())
                        .unwrap_or_default();
                    let fetched = host.and_then(|host| {
                        let detail = host.pull_request(&repo, number)?;
                        let reviews = match host.reviews(&repo, number) {
                            // Proveedores sin esta API: sin revisiones.
                            Err(HostError::Unsupported) => Vec::new(),
                            other => other?,
                        };
                        Ok((detail, reviews))
                    });
                    (with_cache(&db, &key, fetched), notes)
                });
                cx.spawn(async move |this, cx| {
                    let (result, notes) = task.await;
                    let _ = this.update(cx, |this, cx| {
                        if let Some(view) = &mut this.hosting.view
                            && view.item == item
                        {
                            if view.review_comments != notes {
                                view.picked.clear();
                            }
                            view.review_comments = notes;
                            match result {
                                Ok(((detail, reviews), stored)) => {
                                    view.detail = Remote::Ready(detail);
                                    view.reviews = Remote::Ready(reviews);
                                    view.stored = stored;
                                }
                                Err(err) => {
                                    view.detail = Remote::Failed(err.to_string());
                                    view.reviews = Remote::Failed(err.to_string());
                                }
                            }
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            Item::Issue(number) => {
                view.comments = Remote::Loading;
                let key = cache_key(&account, Some(&repo), &format!("issue:{number}:comments"));
                let task = cx.background_spawn(async move {
                    let fetched = host.and_then(|host| match host.issue_comments(&repo, number) {
                        // Proveedores sin esta API: sin comentarios.
                        Err(HostError::Unsupported) => Ok(Vec::new()),
                        other => other,
                    });
                    with_cache(&db, &key, fetched)
                });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    let _ = this.update(cx, |this, cx| {
                        if let Some(view) = &mut this.hosting.view
                            && view.item == item
                        {
                            match result {
                                Ok((comments, stored)) => {
                                    view.comments = Remote::Ready(comments);
                                    view.stored = stored;
                                }
                                Err(err) => view.comments = Remote::Failed(err.to_string()),
                            }
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// Lanza una llamada al proveedor del repo del panel y recarga al acabar.
    pub(crate) fn hosting_call(
        &mut self,
        label: String,
        fetch_after: bool,
        call: impl FnOnce(
            &dyn freekraken_hosting::Host,
            &freekraken_hosting::RepoRef,
        ) -> freekraken_hosting::Result<()>
        + Send
        + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hosting_call_or(label, fetch_after, call, |_, _, _| {}, window, cx);
    }

    /// Como [`Self::hosting_call`], con lo que hay que hacer si falla: volver
    /// a poner lo que se había escrito.
    fn hosting_call_or(
        &mut self,
        label: String,
        fetch_after: bool,
        call: impl FnOnce(
            &dyn freekraken_hosting::Host,
            &freekraken_hosting::RepoRef,
        ) -> freekraken_hosting::Result<()>
        + Send
        + 'static,
        on_error: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = &mut self.hosting.view else {
            return;
        };
        let Some(hosting) = self.hosting.repos.get(&view.repo) else {
            return;
        };
        let Some(account) = hosting.account.clone() else {
            return;
        };
        let repo = hosting.repo.clone();
        view.busy = true;
        let host = self.host_for(&account);
        let task = cx.background_spawn(async move { call(host?.as_ref(), &repo) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(view) = &mut this.hosting.view {
                    view.busy = false;
                }
                match result {
                    Ok(()) => {
                        tracing::info!(target: ACTIVITY_TARGET, "{label}");
                        this.load_item(cx);
                        if let Some(tab) = this.active_tab() {
                            let repo = tab.repo.clone();
                            this.sync_hosting(&repo, true, cx);
                            // Tras fusionar en el proveedor, la rama destino
                            // remota avanzó: se trae para verla en el grafo.
                            if fetch_after {
                                repo.update(cx, |repo, cx| {
                                    repo.run(Operation::Fetch { remote: None }, cx);
                                });
                            }
                        }
                    }
                    Err(err) => {
                        crate::view::notify_error(window, err.to_string(), cx);
                        on_error(this, window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Devuelve a su caja un comentario que no se pudo enviar, salvo que ya
    /// se haya escrito otro.
    fn restore_comment(
        view: &ItemView,
        text: String,
    ) -> impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + use<> {
        let input = view.comment.clone();
        move |_, window, cx| {
            input.update(cx, |input, cx| {
                if input.value().is_empty() {
                    input.set_value(text, window, cx);
                }
            });
        }
    }

    fn send_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = &self.hosting.view else {
            return;
        };
        let body = view.comment.read(cx).value().trim().to_owned();
        if body.is_empty() {
            return;
        }
        let thread = match view.item {
            Item::Pull(n) => Thread::PullRequest(n),
            Item::Issue(n) => Thread::Issue(n),
        };
        view.comment
            .update(cx, |input, cx| input.set_value("", window, cx));
        let restore = Self::restore_comment(view, body.clone());
        self.hosting_call_or(
            t("pulls.commented"),
            false,
            move |host, repo| host.comment(repo, thread, &body),
            restore,
            window,
            cx,
        );
    }

    /// Publica una revisión con el texto de la caja de comentarios.
    fn send_review(&mut self, verdict: ReviewVerdict, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = &self.hosting.view else {
            return;
        };
        let Item::Pull(number) = view.item else {
            return;
        };
        let body = view.comment.read(cx).value().trim().to_owned();
        view.comment
            .update(cx, |input, cx| input.set_value("", window, cx));
        let key = match verdict {
            ReviewVerdict::Approve => "pulls.approved",
            ReviewVerdict::RequestChanges => "pulls.changes_requested",
            ReviewVerdict::Comment => "pulls.commented",
        };
        let label = t_with(key, &[("number", &number.to_string())]);
        let restore = Self::restore_comment(view, body.clone());
        self.hosting_call_or(
            label,
            false,
            move |host, repo| host.submit_review(repo, number, verdict, &body),
            restore,
            window,
            cx,
        );
    }

    fn merge_pull(
        &mut self,
        number: u64,
        method: MergeMethod,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = t_with("pulls.merged", &[("number", &number.to_string())]);
        self.hosting_call(
            label,
            true,
            move |host, repo| host.merge_pull_request(repo, number, method),
            window,
            cx,
        );
    }

    /// Cambia el título, la descripción o el estado de un PR en el proveedor.
    pub(crate) fn update_pull(
        &mut self,
        number: u64,
        update: PullUpdate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hosting_call(
            t_with("pulls.updated", &[("number", &number.to_string())]),
            false,
            move |host, repo| host.update_pull_request(repo, number, &update).map(|_| ()),
            window,
            cx,
        );
    }

    /// Guarda lo editado de `old`. Si el proveedor lo rechaza, el formulario
    /// vuelve a abrirse con lo escrito; pudo aplicarse una parte, así que el
    /// panel se recarga igual.
    pub(crate) fn save_pull(
        &mut self,
        old: PullRequest,
        new: PullRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let number = old.number;
        let update = crate::pull_edit::changes(&old, &new);
        if update == PullUpdate::default() {
            return;
        }
        self.hosting_call_or(
            t_with("pulls.updated", &[("number", &number.to_string())]),
            false,
            move |host, repo| host.update_pull_request(repo, number, &update).map(|_| ()),
            move |this, window, cx| {
                this.load_item(cx);
                if let Some(tab) = this.active_tab() {
                    let repo = tab.repo.clone();
                    this.sync_hosting(&repo, true, cx);
                }
                let open = this.hosting.view.as_ref().map(|v| v.item) == Some(Item::Pull(number));
                if open {
                    this.open_pull_edit(&old, Some(&new), window, cx);
                }
            },
            window,
            cx,
        );
    }

    fn rerun_checks(&mut self, number: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.hosting_call(
            t("pulls.rerun_started"),
            false,
            move |host, repo| host.rerun_checks(repo, number),
            window,
            cx,
        );
    }

    /// Cambia a la rama del PR (o la abre en un worktree nuevo).
    pub(crate) fn checkout_pull(&mut self, number: u64, worktree: bool, cx: &mut Context<Self>) {
        let Some(pr) = self.find_pull(number) else {
            return;
        };
        let Some(tab) = self.active_tab() else { return };
        let Some(hosting) = self.active_hosting() else {
            return;
        };
        let repo = tab.repo.read(cx);
        let Some(snapshot) = repo.snapshot().cloned() else {
            return;
        };
        let remote = hosting.remote.clone();
        let kind = hosting.repo.kind;
        let worktree_path = worktree.then(|| {
            let root = repo.path();
            let name = root
                .file_name()
                .map_or_else(|| "repo".into(), |n| n.to_string_lossy().into_owned());
            root.with_file_name(format!("{name}-pr-{number}"))
        });
        let repo_id = tab.repo.entity_id();
        // PR del mismo repo: se trabaja en su rama de origen con su
        // upstream, así un push actualiza el PR en vez de publicar otra rama.
        if !pr.from_fork {
            let source = pr.source_branch.clone();
            let fetched = snapshot
                .refs
                .remote_branches
                .iter()
                .any(|b| b.remote == remote && b.name == source);
            let local = snapshot.refs.branches.iter().any(|b| b.name == source);
            let op = match worktree_path {
                // `git worktree add` crea la rama local siguiendo la remota.
                Some(path) => Operation::AddWorktree {
                    path,
                    branch: source.clone(),
                    new_branch: false,
                },
                None if local => Operation::Checkout {
                    target: source.clone(),
                    detach: false,
                    changes: freekraken_git_cli::LocalChanges::Keep,
                },
                None => Operation::CheckoutRemote {
                    remote_branch: format!("{remote}/{source}"),
                    changes: freekraken_git_cli::LocalChanges::Keep,
                },
            };
            if fetched {
                self.run_operation(op, cx);
            } else {
                self.hosting.next_op = Some(crate::hosting::NextOp {
                    repo: repo_id,
                    after: "fetch_ref",
                    op,
                });
                let refspec = format!("+refs/heads/{source}:refs/remotes/{remote}/{source}");
                self.run_operation(Operation::FetchRefspec { remote, refspec }, cx);
            }
            return;
        }
        // De un fork: se trae la ref del PR a una rama local `pr/N`.
        let branch = pull_branch(number);
        let (source, from) = pull_source(kind, &remote, &pr);
        let refspec = format!("+{from}:refs/heads/{branch}");
        let next = match worktree_path {
            Some(path) => Operation::AddWorktree {
                path,
                branch,
                new_branch: false,
            },
            None => Operation::Checkout {
                target: branch,
                detach: false,
                changes: freekraken_git_cli::LocalChanges::Keep,
            },
        };
        self.hosting.next_op = Some(crate::hosting::NextOp {
            repo: repo_id,
            after: "fetch_ref",
            op: next,
        });
        self.run_operation(
            Operation::FetchRefspec {
                remote: source,
                refspec,
            },
            cx,
        );
    }

    /// Trae la punta del PR a una ref interna y compara su base común con
    /// la rama destino contra ella, en el panel de comparación.
    pub(crate) fn preview_pull(&mut self, number: u64, cx: &mut Context<Self>) {
        let Some(pr) = self.find_pull(number) else {
            return;
        };
        let Some(tab) = self.active_tab() else { return };
        let Some(hosting) = self.active_hosting() else {
            return;
        };
        let remote = hosting.remote.clone();
        let (source, from) = pull_source(hosting.repo.kind, &remote, &pr);
        self.hosting.preview = Some(PullPreview {
            repo: tab.repo.entity_id(),
            number,
            targets: [
                format!("refs/remotes/{remote}/{}", pr.target_branch),
                format!("refs/heads/{}", pr.target_branch),
            ],
        });
        self.run_operation(
            Operation::FetchRefspec {
                remote: source,
                refspec: format!("+{from}:{}", preview_ref(number)),
            },
            cx,
        );
    }

    /// Con la punta del PR ya traída: base común y comparación.
    fn show_pull_changes(
        repo: &Entity<Repository>,
        preview: PullPreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let git = repo.read(cx).git().clone();
        let task = cx.background_spawn(async move { pull_range(&git, &preview) });
        let repo = repo.downgrade();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok((base, head)) => {
                    // El panel derecho muestra la comparación en lugar del PR.
                    this.hosting.view = None;
                    let _ = repo.update(cx, |repo, cx| repo.compare_range(base, head, cx));
                    cx.notify();
                }
                Err(err) => crate::view::notify_error(window, err, cx),
            });
        })
        .detach();
    }

    /// Tras una operación: crea el PR que esperaba al push o cambia a la
    /// rama del PR recién traída.
    pub(crate) fn after_hosting_operation(
        &mut self,
        repo: &Entity<Repository>,
        kind: &str,
        ok: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = repo.entity_id();
        if let Some(next) = self
            .hosting
            .next_op
            .take_if(|n| n.repo == id && n.after == kind)
            && ok
        {
            self.run_on(repo, next.op, cx);
        }
        if kind == "fetch_ref"
            && let Some(preview) = self.hosting.preview.take_if(|p| p.repo == id)
            && ok
        {
            Self::show_pull_changes(repo, preview, window, cx);
        }
        if kind == "push"
            && let Some((_, new)) = self.hosting.pending_pr.take_if(|(r, _)| *r == id)
            && ok
        {
            self.submit_pull(repo, new, window, cx);
        }
        if kind == "commit_paths"
            && self
                .hosting
                .push_after_suggestions
                .take_if(|r| *r == id)
                .is_some()
            && ok
        {
            self.offer_push_suggestions(repo, window, cx);
        }
    }

    /// Tras el commit de las sugerencias, ofrece publicar la rama del PR
    /// (la activa) para que el PR las recoja.
    fn offer_push_suggestions(
        &mut self,
        repo: &Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_repo().as_ref() != Some(repo) {
            return;
        }
        let Some(branch) = repo
            .read(cx)
            .snapshot()
            .and_then(|s| s.refs.head.branch_name().map(str::to_owned))
        else {
            return;
        };
        self.confirm(
            t("pulls.suggestions_push_title"),
            t_with("pulls.suggestions_push_body", &[("branch", &branch)]),
            t("pulls.suggestions_push_ok"),
            false,
            std::rc::Rc::new(|this, window, cx| {
                this.on_push(&crate::actions::Push, window, cx);
            }),
            window,
            cx,
        );
    }

    /// Crea una rama para trabajar en una issue y cambia a ella.
    pub(crate) fn branch_from_issue(
        &mut self,
        number: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(issue) = self.find_issue(number) else {
            return;
        };
        self.with_valid_branch_name(
            issue_branch(number, &issue.title),
            std::rc::Rc::new(move |this, name, _, cx| this.branch_for_issue(&issue, name, cx)),
            window,
            cx,
        );
    }

    /// Crea la rama `name` para `issue`, cambia a ella y la vincula a la
    /// issue (ISS-03).
    pub(crate) fn branch_for_issue(&mut self, issue: &Issue, name: String, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.clone();
        let link = crate::issue_links::IssueLink {
            reference: issue.reference(),
            title: issue.title.clone(),
            url: issue.web_url.clone(),
        };
        self.link_branch_to_issue(&repo, name.clone(), link, cx);
        self.run_operation(
            Operation::CreateBranch {
                name,
                start: "HEAD".to_owned(),
                checkout: true,
            },
            cx,
        );
    }

    // ── Crear PR ───────────────────────────────────────────────────────────

    /// Diálogo para abrir un PR desde `branch`.
    pub(crate) fn open_create_pull(
        &mut self,
        branch: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_pull_form(branch, None, None, window, cx);
    }

    /// Diálogo para abrir un PR desde `branch` en `base` (sin el remoto; por
    /// defecto, la rama por defecto).
    pub(crate) fn open_create_pull_into(
        &mut self,
        branch: &str,
        base: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_pull_form(branch, base, None, window, cx);
    }

    /// Formulario de PR desde `branch`, relleno con `prefill` si viene de un
    /// intento que falló.
    #[allow(clippy::too_many_lines, reason = "arma el formulario y su diálogo")]
    fn open_pull_form(
        &mut self,
        branch: &str,
        base: Option<&str>,
        prefill: Option<&NewPullRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.clone();
        let Some(hosting) = self.active_hosting() else {
            return;
        };
        if hosting.account.is_none() {
            self.open_accounts(window, cx);
            return;
        }
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let state = repo.read(cx);
        let Some(snapshot) = state.snapshot().cloned() else {
            return;
        };
        // La API quiere el nombre de la rama en el servidor, sin el remoto.
        let target = base.map_or_else(
            || {
                crate::sequence::default_branch(&snapshot).map_or_else(
                    || "main".to_owned(),
                    |name| strip_remote(&name, &hosting.remote).to_owned(),
                )
            },
            str::to_owned,
        );
        let title = snapshot
            .refs
            .branches
            .iter()
            .find(|b| b.name == branch)
            .and_then(|b| {
                snapshot.items.iter().find_map(|item| match item {
                    freekraken_repo_state::GraphItem::Commit(c) if c.oid == b.target => {
                        Some(c.summary.clone())
                    }
                    _ => None,
                })
            })
            .unwrap_or_else(|| branch.to_owned());
        let template = pull_template(state.path()).unwrap_or_default();
        let git = state.git().clone();
        let workspace = cx.entity().downgrade();
        let remote = hosting.remote.clone();
        let check_remote = remote.clone();
        let open = hosting.prs.ready().map_or_default(|prs| {
            prs.iter()
                .map(|pr| (pr.number, pr.source_branch.clone()))
                .collect()
        });
        let form = cx.new(|cx| {
            let mut form = PullForm::new(
                workspace,
                remote,
                branch.to_owned(),
                &target,
                &title,
                &template,
                window,
                cx,
            );
            if let Some(prefill) = prefill {
                form.fill(prefill, window, cx);
            }
            form.start_checks(git, check_remote, open, cx);
            form
        });
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let create = {
                let (this, form, repo) = (this.clone(), form.clone(), repo.clone());
                Button::new("pull-create")
                    .primary()
                    .label(t("pulls.create"))
                    .on_click(move |_, window, cx| {
                        let new = form.read(cx).build(cx);
                        if new.title.trim().is_empty() {
                            return;
                        }
                        let _ = this.update(cx, |this, cx| {
                            this.create_pull(&repo, new, window, cx);
                        });
                        window.close_dialog(cx);
                    })
            };
            dialog
                .title(t("pulls.create_title"))
                .w(px(640.))
                .child(form.clone())
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("pull-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(create),
                )
        });
    }

    /// Publica la rama si hace falta y crea el PR.
    pub(crate) fn create_pull(
        &mut self,
        repo: &Entity<Repository>,
        mut new: NewPullRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = repo.read(cx).snapshot().cloned() else {
            return;
        };
        let Some(hosting) = self.hosting.repos.get(&repo.entity_id()) else {
            return;
        };
        // Al contribuir desde un fork, la rama se publica en el fork y el
        // PR sale de él hacia el original.
        let remote = match &hosting.fork {
            Some((remote, fork)) => {
                new.source_owner = Some(fork.owner.clone());
                remote.clone()
            }
            None => hosting.remote.clone(),
        };
        let branch = snapshot
            .refs
            .branches
            .iter()
            .find(|b| b.name == new.source_branch);
        // Ya publicada y al día: por su upstream o, si no lo tiene, porque
        // la rama remota del mismo nombre apunta al mismo commit.
        let published = branch.is_some_and(|b| {
            let tracked =
                b.upstream.is_some() && b.ahead_behind.is_none_or(|(ahead, _)| ahead == 0);
            let same_on_remote = snapshot
                .refs
                .remote_branches
                .iter()
                .any(|r| r.remote == remote && r.name == b.name && r.target == b.target);
            tracked || same_on_remote
        });
        if published {
            self.submit_pull(repo, new, window, cx);
            return;
        }
        let options = freekraken_git_cli::PushOptions {
            remote,
            branch: new.source_branch.clone(),
            remote_branch: None,
            set_upstream: true,
            force_with_lease: false,
            follow_tags: false,
        };
        self.hosting.pending_pr = Some((repo.entity_id(), new));
        self.run_operation(Operation::Push(options), cx);
    }

    fn submit_pull(
        &mut self,
        repo: &Entity<Repository>,
        new: NewPullRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hosting) = self.hosting.repos.get(&repo.entity_id()) else {
            return;
        };
        let Some(account) = hosting.account.clone() else {
            return;
        };
        let target = hosting.repo.clone();
        let host = self.host_for(&account);
        let attempt = new.clone();
        let task = cx.background_spawn(async move { host?.create_pull_request(&target, &new) });
        let repo = repo.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(pr) => {
                    tracing::info!(
                        target: ACTIVITY_TARGET,
                        "{}",
                        t_with("pulls.created", &[("number", &pr.number.to_string())])
                    );
                    this.sync_hosting(&repo, true, cx);
                    this.open_pull(pr.number, window, cx);
                }
                Err(err) => {
                    crate::view::notify_error(window, err.to_string(), cx);
                    // Lo escrito no se pierde: el formulario vuelve a abrirse.
                    if this.active_tab().is_some_and(|tab| tab.repo == repo) {
                        let branch = attempt.source_branch.clone();
                        this.open_pull_form(&branch, None, Some(&attempt), window, cx);
                    }
                }
            });
        })
        .detach();
    }

    // ── Panel derecho ──────────────────────────────────────────────────────

    /// PR o issue abierto, si es del repo activo.
    pub(crate) fn render_item_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.hosting.view.as_ref()?;
        let tab = self.active_tab()?;
        if tab.repo.entity_id() != view.repo {
            return None;
        }
        let panel = match view.item {
            Item::Pull(number) => {
                let pr = match &view.detail {
                    Remote::Ready(detail) => Some(detail.pr.clone()),
                    _ => self.find_pull(number),
                };
                self.render_pull(number, pr.as_ref(), view, cx)
            }
            Item::Issue(number) => {
                let issue = view.issue.clone().or_else(|| self.find_issue(number))?;
                self.render_issue(&issue, view, cx)
            }
        };
        let hint = view.stored.as_ref().and_then(|(at, error)| {
            crate::hosting::stored_data_hint(Some(*at), Some(error.as_str()))
        });
        Some(match hint {
            Some(hint) => v_flex()
                .child(
                    div()
                        .id("item-stored")
                        .px_3()
                        .pt_2()
                        .text_xs()
                        .text_color(cx.theme().warning)
                        .cursor_pointer()
                        .child(hint)
                        .on_click(cx.listener(|this, _, _, cx| this.load_item(cx))),
                )
                .child(panel)
                .into_any_element(),
            None => panel,
        })
    }

    #[allow(clippy::too_many_lines, reason = "vista declarativa")]
    fn render_pull(
        &self,
        number: u64,
        pr: Option<&PullRequest>,
        view: &ItemView,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let header = item_header(
            format!("#{number}"),
            pr.map_or_default(|p| p.title.clone()),
            cx,
        );
        let mut body = v_flex().p_3().gap_3().child(header);
        if let Some(pr) = pr {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t_with(
                        "pulls.branches",
                        &[
                            ("author", &pr.author),
                            ("source", &pr.source_branch),
                            ("target", &pr.target_branch),
                        ],
                    )),
            );
            if !pr.labels.is_empty() {
                body = body.child(tags(&pr.labels, cx));
            }
            let people = [
                ("pulls.draft_badge", pr.draft, String::new()),
                (
                    "pulls.reviewed_by",
                    !pr.reviewers.is_empty(),
                    pr.reviewers.join(", "),
                ),
                (
                    "issues.assigned",
                    !pr.assignees.is_empty(),
                    pr.assignees.join(", "),
                ),
            ];
            body = body.children(
                people
                    .into_iter()
                    .filter(|(_, show, _)| *show)
                    .map(|(key, _, names)| muted(t_with(key, &[("names", &names)]), cx)),
            );
            body = body.children(self.render_pull_stack(number, view.busy, cx));
            let busy = view.busy;
            let open = pr.state == freekraken_hosting::PrState::Open;
            let url = pr.web_url.clone();
            let state = match pr.state {
                freekraken_hosting::PrState::Open => None,
                freekraken_hosting::PrState::Merged => Some((t("pulls.state_merged"), theme.info)),
                freekraken_hosting::PrState::Closed => {
                    Some((t("pulls.state_closed"), theme.danger))
                }
            };
            if let Some((label, color)) = state {
                body = body.child(
                    h_flex().child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded(theme.radius)
                            .border_1()
                            .border_color(color)
                            .text_color(color)
                            .text_xs()
                            .child(label),
                    ),
                );
            }
            let edit_pull = pr.clone();
            let merged = pr.state == freekraken_hosting::PrState::Merged;
            // La rama de un PR fusionado o cerrado ya no se trabaja.
            body = body.child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .when(open, |this| {
                        this.child(
                            Button::new("pull-checkout")
                                .small()
                                .icon(Icon::new(IconName::GitBranch))
                                .label(t("pulls.checkout"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.checkout_pull(number, false, cx);
                                })),
                        )
                        .child(
                            Button::new("pull-worktree")
                                .small()
                                .ghost()
                                .icon(Icon::new(IconName::Folders))
                                .hint(t("pulls.checkout_worktree"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.checkout_pull(number, true, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("pull-preview")
                            .small()
                            .ghost()
                            .icon(Icon::new(IconName::FileDiff))
                            .hint(t("pulls.preview"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.preview_pull(number, cx);
                            })),
                    )
                    .child(
                        Button::new("pull-edit")
                            .small()
                            .ghost()
                            .icon(Icon::new(IconName::Pencil))
                            .hint(t("pulls.edit"))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_pull_edit(&edit_pull, None, window, cx);
                            })),
                    )
                    .when(!merged, |this| {
                        this.child(
                            Button::new("pull-state")
                                .small()
                                .ghost()
                                .icon(Icon::new(if open {
                                    IconName::CircleX
                                } else {
                                    IconName::RotateCcw
                                }))
                                .hint(if open {
                                    t("pulls.close_pull")
                                } else {
                                    t("pulls.reopen")
                                })
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let update = PullUpdate {
                                        open: Some(!open),
                                        ..PullUpdate::default()
                                    };
                                    this.update_pull(number, update, window, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("pull-web")
                            .small()
                            .ghost()
                            .icon(Icon::new(IconName::ExternalLink))
                            .hint(t("hosting.open_web"))
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    ),
            );
            if open {
                let methods = [
                    (MergeMethod::Merge, "pulls.merge"),
                    (MergeMethod::Squash, "pulls.squash"),
                    (MergeMethod::Rebase, "pulls.rebase"),
                ];
                body = body.child(
                    h_flex()
                        .flex_wrap()
                        .gap_1()
                        .children(methods.into_iter().map(|(method, key)| {
                            Button::new(SharedString::from(format!("pull-{key}")))
                                .small()
                                .when(method == MergeMethod::Merge, ButtonVariants::primary)
                                .label(t(key))
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.confirm_merge(number, method, key, window, cx);
                                }))
                        })),
                );
            }
            if !pr.body.trim().is_empty() {
                body = body.child(text_block(&pr.body, cx));
            }
        }
        match &view.detail {
            Remote::Loading | Remote::Idle => {
                body = body.child(muted(t("right.loading"), cx));
            }
            Remote::Failed(err) => body = body.child(muted(err.clone(), cx)),
            Remote::Ready(detail) => {
                if let Some(status) = CheckStatus::combine(&detail.checks) {
                    let failed = status == CheckStatus::Failure;
                    let rerun_all =
                        crate::pull_extras::can_rerun_all(detail.checks.iter().map(|c| c.status));
                    body = body.child(
                        h_flex()
                            .gap_2()
                            .child(section_title(&t("pulls.checks"), cx))
                            .child(check_badge(status, cx))
                            .child(div().flex_1())
                            .when(rerun_all, |this| {
                                this.child(
                                    Button::new("pull-rerun-all")
                                        .xsmall()
                                        .ghost()
                                        .icon(Icon::new(IconName::RotateCcw))
                                        .hint(t("pulls.rerun_all"))
                                        .disabled(view.busy)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.rerun_all_checks(number, window, cx);
                                        })),
                                )
                            })
                            .when(failed, |this| {
                                this.child(
                                    Button::new("pull-rerun")
                                        .xsmall()
                                        .ghost()
                                        .icon(Icon::new(IconName::RefreshCw))
                                        .label(t("pulls.rerun"))
                                        .disabled(view.busy)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.rerun_checks(number, window, cx);
                                        })),
                                )
                            }),
                    );
                    for (ix, check) in detail.checks.iter().enumerate() {
                        let url = check.url.clone();
                        let expanded = view.steps.contains_key(&ix);
                        // Un clic despliega los pasos del job; el icono
                        // abre la comprobación en el proveedor.
                        body = body.child(
                            h_flex()
                                .id(("pull-check", ix))
                                .gap_2()
                                .text_xs()
                                .cursor_pointer()
                                .child(
                                    Icon::new(if expanded {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .xsmall(),
                                )
                                .child(check_badge(check.status, cx))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .child(check.name.clone()),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_check_steps(ix, cx);
                                }))
                                .when_some(url, |this, url| {
                                    this.child(
                                        Button::new(("pull-check-web", ix))
                                            .xsmall()
                                            .ghost()
                                            .icon(Icon::new(IconName::ExternalLink))
                                            .hint(t("hosting.open_web"))
                                            .on_click(move |_, _, cx| cx.open_url(&url)),
                                    )
                                }),
                        );
                        body = body.children(self.render_check_steps(ix, cx));
                    }
                }
                if let Remote::Ready(reviews) = &view.reviews
                    && !reviews.is_empty()
                {
                    body = body
                        .child(section_title(&t("pulls.reviews"), cx))
                        .child(
                            h_flex().gap_1().flex_wrap().children(
                                latest_verdicts(reviews)
                                    .into_iter()
                                    .map(|(author, verdict)| verdict_badge(author, verdict, cx)),
                            ),
                        )
                        .children({
                            let written: Vec<(Comment, _)> = reviews
                                .iter()
                                .filter(|r| !r.body.trim().is_empty())
                                .map(|r| {
                                    let avatar =
                                        self.provider_avatar(r.author_avatar.as_deref(), cx);
                                    let comment = Comment {
                                        author: format!(
                                            "{} · {}",
                                            r.author,
                                            verdict_text(r.verdict)
                                        ),
                                        body: r.body.clone(),
                                        created: r.submitted,
                                        author_avatar: r.author_avatar.clone(),
                                    };
                                    (comment, avatar)
                                })
                                .collect();
                            written
                                .into_iter()
                                .map(|(c, avatar)| comment_block(&c, avatar, cx))
                                .collect::<Vec<_>>()
                        });
                }
                if let Some(pr) = pr {
                    body = body.children(self.render_suggestions(
                        &pr.source_branch,
                        number,
                        &view.review_comments,
                        cx,
                    ));
                }
                body = body.child(section_title(
                    &t_with(
                        "pulls.comments",
                        &[("count", &detail.comments.len().to_string())],
                    ),
                    cx,
                ));
                let avatars: Vec<_> = detail
                    .comments
                    .iter()
                    .map(|c| self.provider_avatar(c.author_avatar.as_deref(), cx))
                    .collect();
                body = body.children(
                    detail
                        .comments
                        .iter()
                        .zip(avatars)
                        .map(|(c, avatar)| comment_block(c, avatar, cx)),
                );
            }
        }
        let review = pr.is_some_and(|pr| pr.state == freekraken_hosting::PrState::Open);
        body.child(self.comment_box(view, review, cx))
            .into_any_element()
    }

    /// Pide confirmar el merge en el proveedor, diciendo con qué método.
    fn confirm_merge(
        &mut self,
        number: u64,
        method: MergeMethod,
        label_key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let body_key = match method {
            MergeMethod::Merge => "pulls.merge_confirm_merge",
            MergeMethod::Squash => "pulls.merge_confirm_squash",
            MergeMethod::Rebase => "pulls.merge_confirm_rebase",
        };
        let number_text = number.to_string();
        let target = match self.hosting.view.as_ref().map(|v| &v.detail) {
            Some(Remote::Ready(detail)) => detail.pr.target_branch.clone(),
            _ => self.find_pull(number).map_or_default(|pr| pr.target_branch),
        };
        let mut text = t_with(body_key, &[("number", &number_text), ("target", &target)]);
        // Avisa si alguien pidió cambios y no volvió a aprobar.
        if let Some(Remote::Ready(reviews)) = self.hosting.view.as_ref().map(|v| &v.reviews) {
            let blocking: Vec<String> = latest_verdicts(reviews)
                .into_iter()
                .filter(|(_, verdict)| *verdict == ReviewVerdict::RequestChanges)
                .map(|(author, _)| author)
                .collect();
            if !blocking.is_empty() {
                text.push_str("\n\n");
                text.push_str(&freekraken_i18n::t_count(
                    "pulls.merge_changes_requested",
                    blocking.len(),
                    &[("reviewers", &blocking.join(", "))],
                ));
            }
        }
        self.confirm(
            t("pulls.merge_title"),
            text,
            t(label_key),
            false,
            Rc::new(move |this, window, cx| this.merge_pull(number, method, window, cx)),
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_lines, reason = "vista declarativa")]
    fn render_issue(&self, issue: &Issue, view: &ItemView, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let number = issue.number;
        let url = issue.web_url.clone();
        let open = issue.state == IssueState::Open;
        let busy = view.busy;
        let mut body = v_flex()
            .p_3()
            .gap_3()
            .child(item_header(format!("#{number}"), issue.title.clone(), cx))
            .child(muted(issue.author.clone(), cx));
        if !open {
            body = body.child(
                h_flex().child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(theme.danger)
                        .text_color(theme.danger)
                        .text_xs()
                        .child(t("issues.state_closed")),
                ),
            );
        }
        if !issue.labels.is_empty() {
            body = body.child(tags(&issue.labels, cx));
        }
        if !issue.assignees.is_empty() {
            body = body.child(muted(
                t_with("issues.assigned", &[("names", &issue.assignees.join(", "))]),
                cx,
            ));
        }
        let edit_issue = issue.clone();
        body = body.child(
            h_flex()
                .gap_1()
                .flex_wrap()
                .when(open, |this| {
                    this.child(
                        Button::new("issue-branch")
                            .small()
                            .icon(Icon::new(IconName::GitBranch))
                            .label(t("issues.create_branch"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.branch_from_issue(number, window, cx);
                            })),
                    )
                })
                .child(
                    Button::new("issue-edit")
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::Pencil))
                        .label(t("issues.edit"))
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_issue_form(Some(&edit_issue), None, window, cx);
                        })),
                )
                .child(
                    Button::new("issue-state")
                        .small()
                        .ghost()
                        .icon(Icon::new(if open {
                            IconName::CircleCheck
                        } else {
                            IconName::RotateCcw
                        }))
                        .label(if open {
                            t("issues.close")
                        } else {
                            t("issues.reopen")
                        })
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let update = IssueUpdate {
                                open: Some(!open),
                                ..IssueUpdate::default()
                            };
                            this.update_issue(number, update, window, cx);
                        })),
                )
                .child(
                    Button::new("issue-web")
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::ExternalLink))
                        .hint(t("hosting.open_web"))
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                ),
        );
        if !issue.body.trim().is_empty() {
            body = body.child(text_block(&issue.body, cx));
        }
        match &view.comments {
            Remote::Loading | Remote::Idle => body = body.child(muted(t("right.loading"), cx)),
            Remote::Failed(err) => body = body.child(muted(err.clone(), cx)),
            Remote::Ready(comments) => {
                body = body.child(section_title(
                    &t_with("pulls.comments", &[("count", &comments.len().to_string())]),
                    cx,
                ));
                let avatars: Vec<_> = comments
                    .iter()
                    .map(|c| self.provider_avatar(c.author_avatar.as_deref(), cx))
                    .collect();
                body = body.children(
                    comments
                        .iter()
                        .zip(avatars)
                        .map(|(c, avatar)| comment_block(c, avatar, cx)),
                );
            }
        }
        body.child(self.comment_box(view, false, cx))
            .into_any_element()
    }

    /// Edita o cierra una issue en el proveedor y muestra el resultado.
    fn update_issue(
        &mut self,
        number: u64,
        update: IssueUpdate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = &mut self.hosting.view else {
            return;
        };
        let Some(hosting) = self.hosting.repos.get(&view.repo) else {
            return;
        };
        let Some(account) = hosting.account.clone() else {
            return;
        };
        let repo = hosting.repo.clone();
        view.busy = true;
        let host = self.host_for(&account);
        let task = cx.background_spawn(async move { host?.update_issue(&repo, number, &update) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(view) = &mut this.hosting.view {
                    view.busy = false;
                }
                match result {
                    Ok(issue) => {
                        tracing::info!(
                            target: ACTIVITY_TARGET,
                            "{}",
                            t_with("issues.updated", &[("number", &number.to_string())])
                        );
                        if let Some(view) = &mut this.hosting.view
                            && view.item == Item::Issue(number)
                        {
                            view.issue = Some(issue);
                        }
                        if let Some(tab) = this.active_tab() {
                            let repo = tab.repo.clone();
                            this.sync_hosting(&repo, true, cx);
                        }
                    }
                    Err(err) => crate::view::notify_error(window, err.to_string(), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Formulario para crear una issue o editar `editing`. `prefill`
    /// devuelve lo escrito si el proveedor rechazó el envío.
    pub(crate) fn open_issue_form(
        &mut self,
        editing: Option<&Issue>,
        prefill: Option<&NewIssue>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.clone();
        let Some(hosting) = self.active_hosting() else {
            return;
        };
        if hosting.account.is_none() {
            self.open_accounts(window, cx);
            return;
        }
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let initial = prefill.cloned().unwrap_or_else(|| NewIssue {
            title: editing.map_or_default(|i| i.title.clone()),
            body: editing.map_or_default(|i| i.body.clone()),
            labels: editing.map_or_default(|i| i.labels.clone()),
            assignees: editing.map_or_default(|i| i.assignees.clone()),
        });
        let number = editing.map(|i| i.number);
        let kind = if number.is_some() {
            FormKind::EditIssue
        } else {
            FormKind::NewIssue
        };
        let form = cx.new(|cx| IssueForm::new(&initial, kind, window, cx));
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let submit = {
                let (this, form, repo) = (this.clone(), form.clone(), repo.clone());
                Button::new("issue-submit")
                    .primary()
                    .label(if number.is_some() {
                        t("issues.save")
                    } else {
                        t("issues.create")
                    })
                    .on_click(move |_, window, cx| {
                        let new = form.read(cx).build(cx);
                        if new.title.trim().is_empty() {
                            return;
                        }
                        let _ = this.update(cx, |this, cx| {
                            this.submit_issue(&repo, number, new, window, cx);
                        });
                        window.close_dialog(cx);
                    })
            };
            dialog
                .title(if number.is_some() {
                    t("issues.edit_title")
                } else {
                    t("issues.create_title")
                })
                .w(px(600.))
                .child(form.clone())
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("issue-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(submit),
                )
        });
    }

    /// Crea la issue (o guarda la edición de `number`) y la abre.
    fn submit_issue(
        &mut self,
        repo: &Entity<Repository>,
        number: Option<u64>,
        new: NewIssue,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hosting) = self.hosting.repos.get(&repo.entity_id()) else {
            return;
        };
        let Some(account) = hosting.account.clone() else {
            return;
        };
        let target = hosting.repo.clone();
        let host = self.host_for(&account);
        let attempt = new.clone();
        let task = cx.background_spawn(async move {
            let host = host?;
            match number {
                Some(number) => host.update_issue(
                    &target,
                    number,
                    &IssueUpdate {
                        title: Some(new.title),
                        body: Some(new.body),
                        assignees: Some(new.assignees),
                        ..IssueUpdate::default()
                    },
                ),
                None => host.create_issue(&target, &new),
            }
        });
        let repo = repo.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(issue) => {
                    let key = if number.is_some() {
                        "issues.updated"
                    } else {
                        "issues.created"
                    };
                    tracing::info!(
                        target: ACTIVITY_TARGET,
                        "{}",
                        t_with(key, &[("number", &issue.number.to_string())])
                    );
                    this.sync_hosting(&repo, true, cx);
                    if this.active_tab().is_some_and(|tab| tab.repo == repo) {
                        let number = issue.number;
                        this.open_issue(number, window, cx);
                        if let Some(view) = &mut this.hosting.view {
                            view.issue = Some(issue);
                        }
                    }
                }
                Err(err) => {
                    crate::view::notify_error(window, err.to_string(), cx);
                    if this.active_tab().is_some_and(|tab| tab.repo == repo) {
                        let editing = number.and_then(|n| {
                            this.hosting
                                .view
                                .as_ref()
                                .and_then(|v| v.issue.clone())
                                .filter(|i| i.number == n)
                        });
                        this.open_issue_form(editing.as_ref(), Some(&attempt), window, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Caja de comentarios. En un PR abierto también permite aprobar o
    /// pedir cambios con el texto escrito.
    #[allow(clippy::unused_self, reason = "parte de la vista")]
    fn comment_box(
        &self,
        view: &ItemView,
        review: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let review_button = |id: &'static str, key: &str, icon: IconName, verdict| {
            Button::new(id)
                .small()
                .ghost()
                .icon(Icon::new(icon))
                .label(t(key))
                .disabled(view.busy)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.send_review(verdict, window, cx);
                }))
        };
        v_flex().gap_1().child(view.comment_box.clone()).child(
            h_flex()
                .gap_1()
                .flex_wrap()
                .justify_end()
                .when(review, |this| {
                    this.child(review_button(
                        "item-request-changes",
                        "pulls.request_changes",
                        IconName::CircleX,
                        ReviewVerdict::RequestChanges,
                    ))
                    .child(review_button(
                        "item-approve",
                        "pulls.approve",
                        IconName::CircleCheck,
                        ReviewVerdict::Approve,
                    ))
                })
                .child(
                    Button::new("item-comment")
                        .small()
                        .label(t("pulls.comment"))
                        .disabled(view.busy)
                        .on_click(cx.listener(|this, _, window, cx| this.send_comment(window, cx))),
                ),
        )
    }
}

fn item_header(number: String, title: String, cx: &mut Context<Workspace>) -> impl IntoElement {
    h_flex()
        .gap_2()
        .items_start()
        .child(
            div()
                .flex_shrink_0()
                .text_color(cx.theme().muted_foreground)
                .child(number),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(
            Button::new("item-close")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::X))
                .hint(t("pulls.close"))
                .on_click(cx.listener(|this, _, _, cx| this.close_item(cx))),
        )
}

pub(crate) fn muted(text: String, cx: &App) -> impl IntoElement {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .whitespace_normal()
        .child(text)
}

pub(crate) fn section_title(text: &str, cx: &App) -> impl IntoElement {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.to_uppercase())
}

fn text_block(text: &str, cx: &App) -> impl IntoElement {
    div()
        .p_2()
        .rounded(cx.theme().radius)
        .bg(cx.theme().secondary)
        .text_sm()
        .whitespace_normal()
        .child(text.trim().to_owned())
}

fn tags(labels: &[String], cx: &App) -> impl IntoElement {
    h_flex()
        .gap_1()
        .flex_wrap()
        .children(labels.iter().map(|label| {
            div()
                .px_1p5()
                .rounded(cx.theme().radius)
                .border_1()
                .border_color(cx.theme().border)
                .text_xs()
                .child(label.clone())
        }))
}

fn comment_block(
    comment: &freekraken_hosting::Comment,
    avatar: Option<std::sync::Arc<gpui::Image>>,
    cx: &App,
) -> impl IntoElement + use<> {
    v_flex()
        .gap_0p5()
        .child(
            h_flex()
                .gap_1()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .when_some(avatar, |this, image| {
                    this.child(crate::hosting::avatar_or_icon(
                        Some(image),
                        IconName::User,
                        px(16.),
                        cx,
                    ))
                })
                .child(comment.author.clone()),
        )
        .child(
            div()
                .text_sm()
                .whitespace_normal()
                .child(comment.body.clone()),
        )
}

fn verdict_text(verdict: ReviewVerdict) -> String {
    t(match verdict {
        ReviewVerdict::Approve => "pulls.verdict_approved",
        ReviewVerdict::RequestChanges => "pulls.verdict_changes",
        ReviewVerdict::Comment => "pulls.verdict_commented",
    })
}

/// Revisor con su último veredicto.
fn verdict_badge(author: String, verdict: ReviewVerdict, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let (icon, color) = match verdict {
        ReviewVerdict::Approve => (IconName::CircleCheck, theme.success),
        ReviewVerdict::RequestChanges => (IconName::CircleX, theme.danger),
        ReviewVerdict::Comment => (IconName::MessageSquare, theme.muted_foreground),
    };
    h_flex()
        .gap_1()
        .px_1p5()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .text_xs()
        .child(Icon::new(icon).xsmall().text_color(color))
        .child(author)
        .child(
            div()
                .text_color(theme.muted_foreground)
                .child(verdict_text(verdict)),
        )
}

/// Icono de color para el estado de un check.
pub(crate) fn check_badge(status: CheckStatus, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let (icon, color) = match status {
        CheckStatus::Success => (IconName::Check, theme.success),
        CheckStatus::Failure => (IconName::X, theme.danger),
        CheckStatus::Pending => (IconName::LoaderCircle, theme.warning),
        CheckStatus::Neutral => (IconName::Minus, theme.muted_foreground),
    };
    Icon::new(icon).xsmall().text_color(color)
}

/// Formulario para crear un PR.
pub(crate) struct PullForm {
    workspace: WeakEntity<Workspace>,
    remote: String,
    branch: String,
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    target: Entity<InputState>,
    reviewers: Entity<InputState>,
    assignees: Entity<InputState>,
    labels: Entity<InputState>,
    draft: bool,
    /// Comprobaciones antes de crear (PR-02, PR-07).
    checks: Option<PullChecks>,
}

/// Lo que se averigua en segundo plano mientras se escribe el PR.
struct PullChecks {
    git: freekraken_git_cli::GitCli,
    /// Remoto donde está la rama destino.
    remote: String,
    /// PRs abiertos: número y rama de origen, para detectar PRs apilados.
    open: Vec<(u64, String)>,
    /// Destino para el que se calcularon `conflicts`.
    checked: String,
    /// Archivos que darían conflicto con el destino.
    conflicts: Remote<Vec<String>>,
    /// PR abierto del que sale esta rama: se sugiere como destino.
    stack: Option<(u64, String)>,
    _target_changes: gpui::Subscription,
}

impl PullForm {
    #[allow(clippy::too_many_arguments, reason = "valores iniciales de cada campo")]
    fn new(
        workspace: WeakEntity<Workspace>,
        remote: String,
        branch: String,
        target: &str,
        title: &str,
        template: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input =
            |placeholder: &str, value: &str, window: &mut Window, cx: &mut Context<Self>| {
                let state = cx.new(|cx| InputState::new(window, cx).placeholder(t(placeholder)));
                let value = value.to_owned();
                state.update(cx, |input, cx| input.set_value(value, window, cx));
                state
            };
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(6, 16)
                .placeholder(t("pulls.body"))
        });
        let template = template.to_owned();
        body.update(cx, |input, cx| input.set_value(template, window, cx));
        Self {
            title: input("pulls.title", title, window, cx),
            target: input("pulls.target", target, window, cx),
            reviewers: input("pulls.reviewers", "", window, cx),
            assignees: input("pulls.assignees", "", window, cx),
            labels: input("pulls.labels", "", window, cx),
            body,
            workspace,
            remote,
            branch,
            draft: false,
            checks: None,
        }
    }

    /// Empieza a comprobar conflictos con el destino y si la rama sale de
    /// otro PR abierto; se repite al cambiar el destino.
    fn start_checks(
        &mut self,
        git: freekraken_git_cli::GitCli,
        remote: String,
        open: Vec<(u64, String)>,
        cx: &mut Context<Self>,
    ) {
        let changes = cx.subscribe(&self.target, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                this.run_checks(cx);
            }
        });
        self.checks = Some(PullChecks {
            git,
            remote,
            open,
            checked: String::new(),
            conflicts: Remote::Idle,
            stack: None,
            _target_changes: changes,
        });
        self.run_checks(cx);
    }

    fn run_checks(&mut self, cx: &mut Context<Self>) {
        let target = strip_remote(self.target.read(cx).value().trim(), &self.remote).to_owned();
        let Some(checks) = self.checks.as_mut() else {
            return;
        };
        if target.is_empty() || (checks.checked == target && checks.conflicts.ready().is_some()) {
            return;
        }
        checks.checked.clone_from(&target);
        checks.conflicts = Remote::Loading;
        let (git, remote, open) = (
            checks.git.clone(),
            checks.remote.clone(),
            checks.open.clone(),
        );
        let branch = self.branch.clone();
        let task = cx.background_spawn(async move {
            let target_ref = format!("{remote}/{target}");
            let conflicts = git
                .predict_conflicts(&target_ref, &branch)
                .map(|files| {
                    files
                        .iter()
                        .map(|f| f.to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                })
                .map_err(|err| err.to_string());
            let stack = stacked_on(&git, &remote, &branch, &target, &target_ref, &open);
            (target, conflicts, stack)
        });
        cx.spawn(async move |this, cx| {
            let (target, conflicts, stack) = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(checks) = this.checks.as_mut()
                    && checks.checked == target
                {
                    checks.conflicts = match conflicts {
                        Ok(files) => Remote::Ready(files),
                        Err(err) => Remote::Failed(err),
                    };
                    checks.stack = stack;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Avisos de conflictos y de PR apilado, bajo el destino.
    fn render_checks(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let checks = self.checks.as_ref()?;
        let muted = cx.theme().muted_foreground;
        let conflicts = match &checks.conflicts {
            Remote::Loading => Some(
                div()
                    .text_color(muted)
                    .child(t("pulls.checking_conflicts"))
                    .into_any_element(),
            ),
            Remote::Ready(files) if files.is_empty() => Some(
                div()
                    .text_color(cx.theme().success)
                    .child(t_with("pulls.no_conflicts", &[("target", &checks.checked)]))
                    .into_any_element(),
            ),
            Remote::Ready(files) => {
                let shown = files.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
                let more = files.len().saturating_sub(5);
                let mut text = t_with(
                    "pulls.conflicts_warning",
                    &[
                        ("target", &checks.checked),
                        ("count", &files.len().to_string()),
                        ("files", &shown),
                    ],
                );
                if more > 0 {
                    text.push_str(&t_with(
                        "pulls.conflicts_more",
                        &[("count", &more.to_string())],
                    ));
                }
                Some(
                    div()
                        .text_color(cx.theme().warning)
                        .child(text)
                        .into_any_element(),
                )
            }
            Remote::Idle | Remote::Failed(_) => None,
        };
        let stack = checks
            .stack
            .clone()
            .filter(|(_, source)| *source != checks.checked)
            .map(|(number, source)| {
                h_flex()
                    .gap_2()
                    .child(div().text_color(muted).child(t_with(
                        "pulls.stacked_hint",
                        &[("number", &number.to_string()), ("branch", &source)],
                    )))
                    .child(
                        Button::new("pull-stack-target")
                            .xsmall()
                            .ghost()
                            .label(t("pulls.stacked_use"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let value = source.clone();
                                this.target
                                    .update(cx, |input, cx| input.set_value(value, window, cx));
                                this.run_checks(cx);
                            })),
                    )
                    .into_any_element()
            });
        if conflicts.is_none() && stack.is_none() {
            return None;
        }
        Some(
            v_flex()
                .gap_1()
                .text_xs()
                .children(conflicts)
                .children(stack)
                .into_any_element(),
        )
    }

    /// Recupera lo escrito en un intento anterior.
    fn fill(&mut self, new: &NewPullRequest, window: &mut Window, cx: &mut Context<Self>) {
        let set = |input: &Entity<InputState>,
                   value: String,
                   window: &mut Window,
                   cx: &mut Context<Self>| {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        };
        set(&self.title, new.title.clone(), window, cx);
        set(&self.target, new.target_branch.clone(), window, cx);
        set(&self.reviewers, new.reviewers.join(", "), window, cx);
        set(&self.assignees, new.assignees.join(", "), window, cx);
        set(&self.labels, new.labels.join(", "), window, cx);
        let body = new.body.clone();
        self.body
            .update(cx, |input, cx| input.set_value(body, window, cx));
        self.draft = new.draft;
    }

    /// Rellena título y descripción con lo que generó la IA.
    pub(crate) fn set_generated(
        &mut self,
        title: &str,
        body: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, body) = (title.to_owned(), body.to_owned());
        if !title.is_empty() {
            self.title
                .update(cx, |input, cx| input.set_value(title, window, cx));
        }
        self.body
            .update(cx, |input, cx| input.set_value(body, window, cx));
        cx.notify();
    }

    fn generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let action = crate::ai::AiAction::PullDescription {
            form: cx.entity().downgrade(),
            branch: self.branch.clone(),
            target: self.target.read(cx).value().trim().to_owned(),
            remote: self.remote.clone(),
        };
        let _ = self
            .workspace
            .update(cx, |workspace, cx| workspace.run_ai(action, window, cx));
    }

    pub(crate) fn build(&self, cx: &App) -> NewPullRequest {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        NewPullRequest {
            title: text(&self.title),
            body: self.body.read(cx).value().to_string(),
            source_branch: self.branch.clone(),
            target_branch: strip_remote(&text(&self.target), &self.remote).to_owned(),
            draft: self.draft,
            reviewers: split_list(&text(&self.reviewers)),
            labels: split_list(&text(&self.labels)),
            assignees: split_list(&text(&self.assignees)),
            source_owner: None,
        }
    }
}

impl Render for PullForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let checks = self.render_checks(cx);
        let label = |key: &str| {
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(t(key))
        };
        v_flex()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .child(t_with("pulls.from_branch", &[("branch", &self.branch)])),
            )
            .child(label("pulls.title"))
            .child(Input::new(&self.title))
            .child(label("pulls.target"))
            .child(Input::new(&self.target))
            .children(checks)
            .child(
                h_flex()
                    .child(label("pulls.body"))
                    .child(div().flex_1())
                    .when_some(
                        self.workspace
                            .upgrade()
                            .filter(|w| w.read(cx).settings.ai.enabled),
                        |this, workspace| {
                            let busy = workspace.read(cx).is_ai_busy();
                            this.child(
                                Button::new("pull-ai")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(if busy {
                                        IconName::LoaderCircle
                                    } else {
                                        IconName::Sparkles
                                    }))
                                    .label(t("ai.generate"))
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.generate(window, cx);
                                    })),
                            )
                        },
                    ),
            )
            .child(Textarea::new(&self.body))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.reviewers)))
                    .child(div().flex_1().child(Input::new(&self.assignees))),
            )
            .child(Input::new(&self.labels))
            .child(
                Checkbox::new("pull-draft")
                    .label(t("pulls.draft"))
                    .checked(self.draft)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.draft = *checked;
                        cx.notify();
                    })),
            )
    }
}

/// PR abierto cuya rama de origen contiene a `branch` sin estar ya en el
/// destino: la rama se apiló sobre él. Si hay varios, el más cercano.
fn stacked_on(
    git: &freekraken_git_cli::GitCli,
    remote: &str,
    branch: &str,
    target: &str,
    target_ref: &str,
    open: &[(u64, String)],
) -> Option<(u64, String)> {
    let reference = |source: &str| {
        [source.to_owned(), format!("{remote}/{source}")]
            .into_iter()
            .find(|r| git.is_ancestor(r, branch) && !git.is_ancestor(r, target_ref))
    };
    let mut best: Option<(u64, String, String)> = None;
    for (number, source) in open {
        if source == branch || source == target {
            continue;
        }
        let Some(found) = reference(source) else {
            continue;
        };
        if best
            .as_ref()
            .is_none_or(|(_, _, current)| git.is_ancestor(current, &found))
        {
            best = Some((*number, source.clone(), found));
        }
    }
    best.map(|(number, source, _)| (number, source))
}

/// `origin/main` → `main` si `origin` es el remoto del PR; el resto, igual.
fn strip_remote<'a>(branch: &'a str, remote: &str) -> &'a str {
    branch
        .strip_prefix(remote)
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(branch)
}

/// Campos del formulario de una issue.
pub(crate) struct IssueForm {
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    labels: Entity<InputState>,
    assignees: Entity<InputState>,
    kind: FormKind,
}

/// Qué edita el formulario de título y descripción.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormKind {
    /// Issue nueva: también etiquetas y asignados.
    NewIssue,
    /// Issue existente: también asignados (las etiquetas solo al crearla).
    EditIssue,
}

impl IssueForm {
    fn new(
        initial: &NewIssue,
        kind: FormKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input =
            |placeholder: &str, value: String, window: &mut Window, cx: &mut Context<Self>| {
                let state = cx.new(|cx| InputState::new(window, cx).placeholder(t(placeholder)));
                state.update(cx, |input, cx| input.set_value(value, window, cx));
                state
            };
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(6, 16)
                .placeholder(t("pulls.body"))
        });
        let text = initial.body.clone();
        body.update(cx, |input, cx| input.set_value(text, window, cx));
        let title = input("pulls.title", initial.title.clone(), window, cx);
        let handle = gpui::Focusable::focus_handle(title.read(cx), cx);
        window.focus(&handle, cx);
        Self {
            title,
            body,
            labels: input("pulls.labels", initial.labels.join(", "), window, cx),
            assignees: input("pulls.assignees", initial.assignees.join(", "), window, cx),
            kind,
        }
    }

    fn build(&self, cx: &App) -> NewIssue {
        NewIssue {
            title: self.title.read(cx).value().trim().to_owned(),
            body: self.body.read(cx).value().trim().to_owned(),
            labels: self
                .labels
                .read(cx)
                .value()
                .split(',')
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect(),
            assignees: split_list(self.assignees.read(cx).value().trim()),
        }
    }
}

impl Render for IssueForm {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_2()
            .child(Input::new(&self.title))
            .child(Textarea::new(&self.body))
            .when(self.kind == FormKind::NewIssue, |this| {
                this.child(Input::new(&self.labels))
            })
            .child(Input::new(&self.assignees))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_branches_are_slugged() {
        assert_eq!(
            issue_branch(12, "Arreglar: el botón ¡Guardar!"),
            "12-arreglar-el-boton-guardar"
        );
        assert_eq!(issue_branch(3, "¿?"), "issue-3");
        assert_eq!(issue_branch(7, "Año de la canción"), "7-ano-de-la-cancion");
    }

    #[test]
    fn target_branches_lose_the_remote() {
        assert_eq!(strip_remote("origin/main", "origin"), "main");
        assert_eq!(strip_remote("origin/feature/x", "origin"), "feature/x");
        assert_eq!(strip_remote("main", "origin"), "main");
        assert_eq!(strip_remote("upstream/main", "origin"), "upstream/main");
        assert_eq!(strip_remote("originales/x", "origin"), "originales/x");
        assert_eq!(strip_remote("origin/", "origin"), "origin/");
    }

    #[test]
    fn lists_are_split_by_commas() {
        assert_eq!(split_list(" @ana, ,luis "), vec!["ana", "luis"]);
    }

    fn pull(from_fork: bool, clone_url: Option<&str>) -> PullRequest {
        PullRequest {
            number: 9,
            title: String::new(),
            body: String::new(),
            state: freekraken_hosting::PrState::Open,
            draft: false,
            author: String::new(),
            source_branch: "arreglo".into(),
            target_branch: "main".into(),
            from_fork,
            source_clone_url: clone_url.map(Into::into),
            web_url: String::new(),
            updated: 0,
            labels: Vec::new(),
            reviewers: Vec::new(),
            assignees: Vec::new(),
            author_avatar: None,
        }
    }

    #[test]
    fn pull_tips_come_from_the_branch_or_the_provider_ref() {
        use freekraken_hosting::ProviderKind;
        let same = pull(false, None);
        assert_eq!(
            pull_source(ProviderKind::GitHub, "origin", &same),
            ("origin".into(), "refs/heads/arreglo".into())
        );
        let fork = pull(true, Some("https://example.invalid/fork.git"));
        assert_eq!(
            pull_source(ProviderKind::GitLab, "origin", &fork),
            ("origin".into(), "merge-requests/9/head".into())
        );
        assert_eq!(
            pull_source(ProviderKind::Bitbucket, "origin", &fork),
            (
                "https://example.invalid/fork.git".into(),
                "refs/heads/arreglo".into()
            )
        );
        assert_eq!(preview_ref(9), "refs/freekraken/pr/9");
    }

    #[test]
    fn offline_loads_fall_back_to_the_last_saved_copy() {
        let db = freekraken_db::Database::open_in_memory().unwrap();
        let offline = || Err::<Vec<u64>, _>(HostError::Network("sin red".into()));
        assert!(with_cache(&db, "k", offline()).is_err());
        let (fresh, stored) = with_cache(&db, "k", Ok(vec![1, 2])).unwrap();
        assert_eq!((fresh, stored), (vec![1, 2], None));
        let (value, stored) = with_cache(&db, "k", offline()).unwrap();
        assert_eq!(value, vec![1, 2]);
        let (_, error) = stored.unwrap();
        assert!(error.contains("sin red"));
    }

    #[test]
    fn pull_changes_start_at_the_merge_base_with_the_target() {
        use freekraken_git_cli::GitCli;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let base = GitCli::new(path)
            .with_env("GIT_CONFIG_GLOBAL", "/dev/null")
            .with_env("GIT_CONFIG_NOSYSTEM", "1")
            .with_env("GIT_AUTHOR_NAME", "Test")
            .with_env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .with_env("GIT_COMMITTER_NAME", "Test")
            .with_env("GIT_COMMITTER_EMAIL", "test@example.invalid");
        freekraken_git_cli::init(path, Some("main"), &base).unwrap();
        let git = base.at(path.to_path_buf());
        let commit = |file: &str| {
            std::fs::write(path.join(file), file).unwrap();
            git.run(&["add", file], None).unwrap();
            git.run(&["commit", "-qm", file], None).unwrap();
            git.head().unwrap()
        };
        let fork_point = commit("a");
        git.run(&["checkout", "-qb", "arreglo"], None).unwrap();
        let tip = commit("b");
        git.run(&["update-ref", &preview_ref(9), &tip.to_string()], None)
            .unwrap();
        git.run(&["checkout", "-q", "main"], None).unwrap();
        commit("c");
        let preview = PullPreview {
            repo: EntityId::from(1u64),
            number: 9,
            targets: ["refs/remotes/origin/main".into(), "refs/heads/main".into()],
        };
        assert_eq!(pull_range(&git, &preview), Ok((fork_point, tip)));
        let missing = PullPreview {
            targets: ["refs/remotes/origin/x".into(), "refs/heads/x".into()],
            ..preview
        };
        assert_eq!(
            pull_range(&git, &missing),
            Err(t("pulls.preview_no_target"))
        );
    }
}

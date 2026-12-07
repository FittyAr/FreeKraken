//! Clonar e iniciar repos, parches, worktrees, submódulos, herramientas
//! externas y arrastrar una rama sobre otra.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use freekraken_git::Oid;
use freekraken_git_cli::{CloneOptions, GitCli, Progress};
use freekraken_i18n::{t, t_count, t_with};
use freekraken_repo_state::{MergeMode, Operation};
use freekraken_telemetry::ACTIVITY_TARGET;
use freekraken_ui::ButtonHint as _;
use freekraken_ui::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::checkbox::Checkbox;
use gpui::component::input::{Input, InputState};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, ClipboardItem, Context, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, PathPromptOptions, Render, StatefulInteractiveElement as _,
    Styled as _, Task, Window, div, px,
};

use crate::Workspace;
use crate::ref_menu::MenuAction;
use freekraken_graph_view::{DraggedRef, DropTarget};

/// Clonado en curso.
pub(crate) struct CloneJob {
    label: String,
    progress: Option<Progress>,
    cancel: Arc<AtomicBool>,
    _task: Task<()>,
}

/// Formulario de clonado.
pub(crate) struct CloneForm {
    url: Entity<InputState>,
    parent: Entity<InputState>,
    shallow: bool,
    blobless: bool,
    submodules: bool,
    /// Repos de las cuentas conectadas, para elegir en lugar de pegar la URL.
    pub(crate) repos: crate::hosting::Remote<Vec<freekraken_hosting::RemoteRepo>>,
}

/// Carpeta que `git clone` crearía para `url`.
pub(crate) fn repo_name_from_url(url: &str) -> Option<String> {
    let trimmed = url.trim().trim_end_matches('/');
    let last = trimmed.rsplit(['/', ':', '\\']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    (!name.is_empty()).then(|| name.to_owned())
}

/// Clave de la última carpeta de clonado en `app_state`.
const CLONE_PARENT_KEY: &str = "clone.parent";

/// Lo que se escribió en el campo de URL del clonado, listo para `git
/// clone`: `dueño/repo` se completa como un repo de GitHub y se rechazan
/// los transportes que lanzan otros procesos (`ext::`, `fd::`) y los valores
/// que git tomaría por opciones.
pub(crate) fn clone_url(input: &str) -> Result<String, String> {
    let url = input.trim();
    let lower = url.to_ascii_lowercase();
    if url.starts_with('-') || lower.starts_with("ext::") || lower.starts_with("fd::") {
        return Err(t("clone.insecure"));
    }
    let shorthand = !url.contains("://")
        && !url.contains(':')
        && !url.starts_with(['/', '.', '~', '\\'])
        && url.matches('/').count() == 1
        && url.split('/').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        });
    if shorthand {
        let url = url.strip_suffix(".git").unwrap_or(url);
        return Ok(format!("https://github.com/{url}.git"));
    }
    Ok(url.to_owned())
}

fn home_dir() -> PathBuf {
    directories::UserDirs::new().map_or_else(|| PathBuf::from("."), |d| d.home_dir().to_path_buf())
}

impl CloneForm {
    fn new(last_parent: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let url = cx.new(|cx| InputState::new(window, cx).placeholder(t("clone.url_placeholder")));
        let parent = cx.new(|cx| InputState::new(window, cx).placeholder(t("clone.parent")));
        let start = last_parent.filter(|p| p.is_dir()).unwrap_or_else(home_dir);
        parent.update(cx, |input, cx| {
            input.set_value(start.display().to_string(), window, cx);
        });
        Self {
            url,
            parent,
            shallow: false,
            blobless: false,
            submodules: true,
            repos: crate::hosting::Remote::Idle,
        }
    }

    fn options(&self, cx: &gpui::App) -> Option<CloneOptions> {
        let url = clone_url(&self.url.read(cx).value()).ok()?;
        let name = repo_name_from_url(&url)?;
        let parent = PathBuf::from(self.parent.read(cx).value().trim());
        Some(CloneOptions {
            url,
            dest: parent.join(name),
            branch: None,
            depth: self.shallow.then_some(1),
            blobless: self.blobless,
            recurse_submodules: self.submodules,
        })
    }
}

impl Render for CloneForm {
    #[allow(clippy::too_many_lines, reason = "formulario declarativo")]
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dest = self
            .options(cx)
            .map(|o| t_with("clone.dest", &[("path", &o.dest.display().to_string())]));
        let url_error = clone_url(&self.url.read(cx).value()).err();
        let query = self.url.read(cx).value().trim().to_lowercase();
        let repos: Vec<freekraken_hosting::RemoteRepo> =
            self.repos.ready().map_or_default(|list| {
                list.iter()
                    .filter(|r| {
                        query.is_empty()
                            || r.full_name.to_lowercase().contains(&query)
                            || r.clone_url.to_lowercase() == query
                    })
                    .take(50)
                    .cloned()
                    .collect()
            });
        let loading = matches!(self.repos, crate::hosting::Remote::Loading);
        v_flex()
            .gap_2()
            .child(Input::new(&self.url))
            .when_some(url_error, |this, error| {
                this.child(div().text_xs().text_color(cx.theme().danger).child(error))
            })
            .when(loading, |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t("clone.loading_repos")),
                )
            })
            .when(!repos.is_empty(), |this| {
                let theme = cx.theme().clone();
                this.child(
                    v_flex()
                        .id("clone-repos")
                        .max_h(px(180.))
                        .overflow_y_scroll()
                        .border_1()
                        .border_color(theme.border)
                        .rounded(theme.radius)
                        .children(repos.into_iter().enumerate().map(|(ix, repo)| {
                            let url = repo.clone_url.clone();
                            h_flex()
                                .id(("clone-repo", ix))
                                .px_2()
                                .py_0p5()
                                .gap_2()
                                .text_sm()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.list_hover))
                                .child(div().flex_1().truncate().child(repo.full_name))
                                .when(repo.private, |this| {
                                    this.child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(t("clone.private")),
                                    )
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let url = url.clone();
                                    this.url.update(cx, |input, cx| {
                                        input.set_value(url, window, cx);
                                    });
                                    cx.notify();
                                }))
                        })),
                )
            })
            .child(Input::new(&self.parent))
            .when_some(dest, |this, dest| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(dest),
                )
            })
            .child(
                Checkbox::new("clone-shallow")
                    .label(t("clone.shallow"))
                    .checked(self.shallow)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.shallow = *checked;
                        cx.notify();
                    })),
            )
            .child(
                Checkbox::new("clone-blobless")
                    .label(t("clone.blobless"))
                    .checked(self.blobless)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.blobless = *checked;
                        cx.notify();
                    })),
            )
            .child(
                Checkbox::new("clone-submodules")
                    .label(t("clone.submodules"))
                    .checked(self.submodules)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.submodules = *checked;
                        cx.notify();
                    })),
            )
    }
}

impl Workspace {
    /// `git` con el entorno de la app (askpass) y los certificados
    /// aceptados en la sesión, en `dir`.
    pub(crate) fn base_git(&self, dir: &Path) -> GitCli {
        let git = self
            .services
            .git_env
            .iter()
            .fold(GitCli::new(dir), |git, (key, value)| {
                git.with_env(key.clone(), value.clone())
            });
        self.with_session_trust(git)
    }

    /// Diálogo para clonar un repo.
    pub fn open_clone_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_clone_dialog_with(None, window, cx);
    }

    /// Diálogo de clonado con la URL ya escrita (enlaces `freekraken://`).
    pub fn open_clone_dialog_with(
        &mut self,
        url: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let last_parent =
            freekraken_db::app_state::get::<PathBuf>(&self.services.db, CLONE_PARENT_KEY)
                .ok()
                .flatten();
        let form = cx.new(|cx| CloneForm::new(last_parent, window, cx));
        if let Some(url) = url {
            let input = form.read(cx).url.clone();
            input.update(cx, |input, cx| input.set_value(url, window, cx));
        }
        let url_changed = cx.subscribe(&form.read(cx).url.clone(), {
            let form = form.clone();
            move |_, _, _: &gpui::component::input::InputEvent, cx| {
                form.update(cx, |_, cx| cx.notify());
            }
        });
        self.prompt_subscriptions = vec![url_changed];
        self.load_account_repos(&form, cx);
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let start = {
                let this = this.clone();
                let form = form.clone();
                Button::new("clone-start")
                    .primary()
                    .label(t("clone.start"))
                    .on_click(move |_, window, cx| {
                        let Some(options) = form.read(cx).options(cx) else {
                            return;
                        };
                        let _ = this.update(cx, |this, cx| this.start_clone(options, window, cx));
                        window.close_dialog(cx);
                    })
            };
            dialog
                .title(t("clone.title"))
                .w(px(560.))
                .child(form.clone())
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("clone-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(start),
                )
        });
    }

    /// Clona en segundo plano y abre el repo al terminar.
    pub fn start_clone(
        &mut self,
        options: CloneOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cloning.is_some() {
            return;
        }
        let base = self.base_git(&home_dir());
        let retry_options = options.clone();
        if let Some(parent) = options.dest.parent()
            && let Err(err) =
                freekraken_db::app_state::put(&self.services.db, CLONE_PARENT_KEY, &parent)
        {
            tracing::debug!(%err, "no se pudo recordar la carpeta de clonado");
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Progress>();
        let dest = options.dest.clone();
        let label = repo_name_from_url(&options.url).unwrap_or_default();
        tracing::info!(target: ACTIVITY_TARGET, "{}", t_with("clone.started", &[("name", &label)]));
        let task = cx.background_spawn({
            let cancel = cancel.clone();
            async move {
                freekraken_git_cli::clone(&options, &base, &cancel, &mut |p| {
                    let _ = tx.unbounded_send(p);
                })
            }
        });
        let job_task = cx.spawn_in(window, async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(progress) = rx.next().await {
                let _ = this.update(cx, |this, cx| {
                    if let Some(job) = &mut this.cloning {
                        job.progress = Some(progress);
                        cx.notify();
                    }
                });
            }
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.cloning = None;
                // Las credenciales que se pidió guardar, solo si sirvieron.
                let auth_failed = result
                    .as_ref()
                    .is_err_and(|err| crate::git_actions::is_auth_error(&err.to_string()));
                this.credentials
                    .operation_finished(auth_failed, &this.services.git_credentials);
                match result {
                    Ok(_) => {
                        this.home.open = false;
                        this.open_paths(vec![dest], window, cx);
                    }
                    Err(err) => {
                        let title = t("clone.failed");
                        tracing::error!(target: ACTIVITY_TARGET, "{title}: {err}");
                        crate::view::notify_error(window, format!("{title}\n{err}"), cx);
                        let err = err.to_string();
                        // Un certificado no verificado: se ofrece aceptarlo y
                        // repetir el clonado.
                        if let Some(server) = freekraken_git_cli::certificate_failure(&err) {
                            let retry: crate::connection::Retry =
                                Rc::new(move |this, window, cx| {
                                    this.start_clone(retry_options.clone(), window, cx);
                                });
                            this.offer_certificate_trust(server, err, retry, window, cx);
                        }
                    }
                }
                cx.notify();
            });
        });
        self.cloning = Some(CloneJob {
            label,
            progress: None,
            cancel,
            _task: job_task,
        });
        cx.notify();
    }

    /// Indicador del clonado en la barra de estado.
    pub(crate) fn render_clone_status(&self, _: &mut Context<Self>) -> Option<AnyElement> {
        let job = self.cloning.as_ref()?;
        let mut text = t_with("clone.running", &[("name", &job.label)]);
        if let Some(progress) = &job.progress {
            text.push_str(" · ");
            text.push_str(&progress.stage);
            if let Some(percent) = progress.percent {
                let _ = write!(text, " {percent} %");
            }
        }
        let cancel = job.cancel.clone();
        Some(
            h_flex()
                .gap_2()
                .child(Icon::new(IconName::LoaderCircle).xsmall())
                .child(div().child(text))
                .child(
                    Button::new("cancel-clone")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::X))
                        .hint(t("ops.cancel"))
                        .on_click(move |_, _, _| cancel.store(true, Ordering::Relaxed)),
                )
                .into_any_element(),
        )
    }

    /// Elige una carpeta, crea un repo vacío en ella y lo abre. Antes
    /// comprueba la carpeta: la raíz no se permite, dentro de un repo se
    /// ofrece abrirlo y la carpeta personal o con contenido se confirma.
    pub fn init_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t("init.prompt").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let target = path.clone();
            let check = cx
                .background_spawn(async move { check_init_target(&target, &home_dir()) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.init_after_check(path, check, window, cx);
            });
        })
        .detach();
    }

    /// Se intentó abrir `path` y no es un repo: ofrece crear uno ahí, con
    /// las mismas comprobaciones que «Crear un repositorio».
    #[allow(clippy::unused_self)]
    pub(crate) fn offer_init(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = path.clone();
        let check = cx.background_spawn(async move { check_init_target(&target, &home_dir()) });
        cx.spawn_in(window, async move |this, cx| {
            let check = check.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let not_a_repo = t_with(
                    "errors.not_a_repo",
                    &[("path", &path.display().to_string())],
                );
                let detail = match check {
                    InitCheck::Ready => t("init.empty_folder"),
                    InitCheck::Confirm { home: true, .. } => t("init.confirm_home"),
                    InitCheck::Confirm { entries, .. } => {
                        t_count("init.confirm_body", entries, &[])
                    }
                    InitCheck::Refused | InitCheck::InsideRepo(_) => {
                        crate::view::notify_error(window, not_a_repo, cx);
                        return;
                    }
                };
                let home = matches!(check, InitCheck::Confirm { home: true, .. });
                let create: MenuAction = Rc::new(move |this, window, cx| {
                    this.create_repository(path.clone(), window, cx);
                });
                this.confirm(
                    t("init.not_a_repo_title"),
                    format!("{not_a_repo}\n\n{detail}"),
                    t("init.here"),
                    home,
                    create,
                    window,
                    cx,
                );
            });
        })
        .detach();
    }

    fn init_after_check(
        &mut self,
        path: PathBuf,
        check: InitCheck,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match check {
            InitCheck::Ready => self.create_repository(path, window, cx),
            InitCheck::Refused => crate::view::notify_error(window, t("init.refused"), cx),
            InitCheck::InsideRepo(root) => {
                let body = t_with("init.inside_body", &[("path", &root.display().to_string())]);
                let open: MenuAction = Rc::new(move |this, window, cx| {
                    this.home.open = false;
                    this.open_paths(vec![root.clone()], window, cx);
                });
                self.confirm(
                    t("init.inside_title"),
                    body,
                    t("init.open_existing"),
                    false,
                    open,
                    window,
                    cx,
                );
            }
            InitCheck::Confirm { home, entries } => {
                let body = if home {
                    t("init.confirm_home")
                } else {
                    t_count("init.confirm_body", entries, &[])
                };
                let create: MenuAction = Rc::new(move |this, window, cx| {
                    this.create_repository(path.clone(), window, cx);
                });
                self.confirm(
                    t("init.confirm_title"),
                    body,
                    t("init.create"),
                    home,
                    create,
                    window,
                    cx,
                );
            }
        }
    }

    /// `git init` en `path` y lo abre.
    /// La carpeta es de otro usuario y Git no confía en ella: se ofrece
    /// agregarla a `safe.directory` y volver a abrirla.
    pub(crate) fn offer_safe_directory(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let body = t_with(
            "errors.unsafe_repo",
            &[("path", &path.display().to_string())],
        );
        let trust: MenuAction = Rc::new(move |this, window, cx| {
            let base = this.base_git(&home_dir());
            let target = path.clone();
            cx.spawn_in(window, async move |this, cx| {
                let dir = target.clone();
                let result = cx
                    .background_spawn(async move { base.add_safe_directory(&dir) })
                    .await;
                let _ = this.update_in(cx, |this, window, cx| match result {
                    Ok(()) => this.open_paths(vec![target], window, cx),
                    Err(err) => crate::view::notify_error(window, err.to_string(), cx),
                });
            })
            .detach();
        });
        self.confirm(
            t("errors.unsafe_repo_title"),
            format!("{body}\n\n{}", t("errors.unsafe_repo_detail")),
            t("errors.unsafe_repo_trust"),
            false,
            trust,
            window,
            cx,
        );
    }

    fn create_repository(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let base = self.base_git(&home_dir());
        cx.spawn_in(window, async move |this, cx| {
            let target = path.clone();
            let result = cx
                .background_spawn(async move { freekraken_git_cli::init(&target, None, &base) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(_) => {
                    this.home.open = false;
                    this.open_paths(vec![path], window, cx);
                }
                Err(err) => crate::view::notify_error(window, err.to_string(), cx),
            });
        })
        .detach();
    }

    // ── Parches ────────────────────────────────────────────────────────────

    /// Guarda `oid` como archivo de parche.
    pub fn save_patch(&mut self, oid: Oid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.read(cx);
        let git = repo.git().clone();
        let dir = repo.path().to_path_buf();
        let chosen = cx.prompt_for_new_path(&dir, Some(&format!("{}.patch", oid.short(7))));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(file))) = chosen.await else {
                return;
            };
            let result = cx
                .background_spawn(async move {
                    let patch = git.create_patch(oid)?;
                    std::fs::write(&file, patch)?;
                    Ok::<_, freekraken_git::GitError>(file)
                })
                .await;
            let _ = this.update_in(cx, |_, window, cx| match result {
                Ok(file) => tracing::info!(
                    target: ACTIVITY_TARGET,
                    "{}",
                    t_with("patch.saved", &[("path", &file.display().to_string())])
                ),
                Err(err) => crate::view::notify_error(window, err.to_string(), cx),
            });
        })
        .detach();
    }

    /// Elige un archivo de parche y lo aplica como commits (`git am`).
    pub fn apply_patch_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_tab().is_none() {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t("patch.apply").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            if let Some(file) = paths.into_iter().next() {
                let _ = this.update(cx, |this, cx| {
                    this.run_operation(Operation::ApplyPatchFile { file, am: true }, cx);
                });
            }
        })
        .detach();
    }

    // ── Archivos de un commit ──────────────────────────────────────────────

    /// Entradas del menú de un archivo en el detalle de un commit.
    #[allow(
        clippy::unused_self,
        reason = "método de la vista, como el resto de menús"
    )]
    pub(crate) fn commit_file_entries(
        &self,
        commit: Oid,
        base: Option<Oid>,
        path: &Path,
        cx: &gpui::App,
    ) -> Vec<Option<(String, MenuAction)>> {
        let root = self
            .active_tab()
            .map(|tab| tab.repo.read(cx).path().to_path_buf());
        // Frente al árbol de trabajo (`commit` nulo) se restaura la versión
        // del commit base y la herramienta externa compara con el disco.
        let workdir = commit.is_zero();
        let restore_from = if workdir {
            base.unwrap_or(commit)
        } else {
            commit
        };
        let tool_commit = (!workdir).then_some(commit);
        let restore = {
            let path = path.to_path_buf();
            Rc::new(
                move |this: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                    let op = Operation::RestoreFile {
                        commit: restore_from,
                        path: path.clone(),
                    };
                    this.run_confirmed(op, t("menu.restore_title"), window, cx);
                },
            ) as MenuAction
        };
        let external = {
            let path = path.to_path_buf();
            Rc::new(
                move |this: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                    this.launch_difftool(&path, tool_commit, base, window, cx);
                },
            ) as MenuAction
        };
        let copy = {
            let text = path.display().to_string();
            Rc::new(
                move |_: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                },
            ) as MenuAction
        };
        let mut entries = vec![
            Some((t("menu.restore_file"), restore)),
            Some((t("menu.external_diff"), external)),
            None,
            Some((t("menu.copy_path"), copy)),
        ];
        // En un stash: aplicar solo este archivo (STASH-02).
        let stash = self.active_snapshot(cx).and_then(|s| {
            s.refs
                .stashes
                .iter()
                .find(|st| st.oid == commit)
                .map(|st| st.index)
        });
        if let Some(index) = stash {
            let path = path.to_path_buf();
            let apply = Rc::new(
                move |this: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
                    this.run_operation(
                        Operation::StashApplyPaths {
                            index,
                            paths: vec![path.clone()],
                        },
                        cx,
                    );
                },
            ) as MenuAction;
            entries.insert(0, Some((t("menu.stash_apply_file"), apply)));
        }
        if let Some(root) = &root
            && root.join(path).is_file()
        {
            let edit = {
                let path = path.to_path_buf();
                Rc::new(
                    move |this: &mut Workspace,
                          window: &mut Window,
                          cx: &mut Context<Workspace>| {
                        this.edit_file(&path, window, cx);
                    },
                ) as MenuAction
            };
            entries.push(None);
            entries.push(Some((t("editor.edit_file"), edit)));
            entries.extend(Workspace::open_with_entries(&root.join(path)));
        }
        entries
    }

    /// Abre la herramienta de diff externa.
    pub(crate) fn launch_difftool(
        &mut self,
        path: &Path,
        commit: Option<Oid>,
        base: Option<Oid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let git = tab.repo.read(cx).git().clone();
        let tool = self.settings.git.diff_tool.clone();
        if let Err(err) = git.launch_difftool(path, commit, base, tool.as_deref()) {
            crate::view::notify_error(window, err.to_string(), cx);
        }
    }

    // ── Worktrees y submódulos ─────────────────────────────────────────────

    /// Pide la carpeta y crea un worktree para `branch`.
    pub(crate) fn prompt_worktree(
        &mut self,
        branch: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let root = tab.repo.read(cx).path().to_path_buf();
        let suggested = root.with_file_name(format!(
            "{}-{}",
            root.file_name()
                .map_or_default(|n| n.to_string_lossy().into_owned()),
            branch.replace('/', "-")
        ));
        self.prompt_text(
            t_with("menu.worktree_title", &[("name", &branch)]),
            t("menu.worktree_path"),
            suggested.display().to_string(),
            Rc::new(move |this, path, _, cx| {
                let path = path.trim();
                if !path.is_empty() {
                    this.run_operation(
                        Operation::AddWorktree {
                            path: PathBuf::from(path),
                            branch: branch.clone(),
                            new_branch: false,
                        },
                        cx,
                    );
                }
            }),
            window,
            cx,
        );
    }

    /// Una rama soltada sobre otra (en el panel izquierdo o en el grafo) o
    /// sobre un commit del grafo: ofrece fusionar o hacer rebase.
    pub(crate) fn on_ref_dropped(
        &mut self,
        source: &DraggedRef,
        target: &DropTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.current_branch(cx);
        let choices = drop_choices(source, target, current.as_deref());
        if choices.is_empty() || window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let this = cx.entity().downgrade();
        let body = match target {
            DropTarget::Branch { current: true, .. } => t("menu.drop_body"),
            DropTarget::Branch { .. } => t("menu.drop_body_other"),
            DropTarget::Commit(_) => t("menu.drop_body_commit"),
        };
        window.open_dialog(cx, move |dialog, _, _| {
            let buttons = choices.iter().enumerate().map(|(ix, choice)| {
                let (this, choice) = (this.clone(), choice.clone());
                Button::new(("drop-choice", ix))
                    .when(ix == 0, gpui::component::button::ButtonVariants::primary)
                    .label(choice.label())
                    .on_click(move |_, window, cx| {
                        let choice = choice.clone();
                        let _ = this.update(cx, |this, cx| match choice {
                            DropChoice::Merge { source, .. } => {
                                this.merge_into_current(source, MergeMode::Default, window, cx);
                            }
                            DropChoice::Rebase { onto, branch, .. } => {
                                this.run_operation(Operation::Rebase { onto, branch }, cx);
                            }
                        });
                        window.close_dialog(cx);
                    })
            });
            dialog
                .title(t("menu.drop_title"))
                .w(px(520.))
                .child(div().text_sm().child(body.clone()))
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("drop-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .children(buttons),
                )
        });
    }
}

/// Lo que se ofrece al soltar una rama.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DropChoice {
    /// Fusionar `source` en la rama actual (`into`).
    Merge { source: String, into: String },
    /// Rebase de `branch` (o de la actual, `shown`) sobre `onto`.
    Rebase {
        onto: String,
        branch: Option<String>,
        shown: String,
        onto_shown: String,
    },
}

impl DropChoice {
    fn label(&self) -> String {
        match self {
            DropChoice::Merge { source, into } => {
                t_with("menu.merge_into", &[("name", source), ("current", into)])
            }
            DropChoice::Rebase {
                shown, onto_shown, ..
            } => t_with(
                "menu.rebase_onto",
                &[("name", onto_shown), ("current", shown)],
            ),
        }
    }
}

/// Qué se puede hacer al soltar `source` sobre `target` con la rama
/// `current` activa. Sobre una rama: fusionar la arrastrada en ella (si es la
/// actual) o hacer rebase de ella sobre la arrastrada. Sobre un commit:
/// mover la rama arrastrada (si es local) encima del commit o, si es la
/// actual, fusionar el commit en ella.
pub(crate) fn drop_choices(
    source: &DraggedRef,
    target: &DropTarget,
    current: Option<&str>,
) -> Vec<DropChoice> {
    let mut choices = Vec::new();
    match target {
        DropTarget::Branch { name, .. } if *name == source.name => {}
        DropTarget::Branch {
            name,
            current: is_current,
        } => {
            if *is_current {
                choices.push(DropChoice::Merge {
                    source: source.name.clone(),
                    into: name.clone(),
                });
            }
            choices.push(DropChoice::Rebase {
                onto: source.name.clone(),
                branch: (!is_current).then(|| name.clone()),
                shown: name.clone(),
                onto_shown: source.name.clone(),
            });
        }
        DropTarget::Commit(oid) => {
            let is_current = current == Some(source.name.as_str());
            if is_current {
                choices.push(DropChoice::Merge {
                    source: oid.to_string(),
                    into: source.name.clone(),
                });
            }
            if source.local {
                choices.push(DropChoice::Rebase {
                    onto: oid.to_string(),
                    branch: (!is_current).then(|| source.name.clone()),
                    shown: source.name.clone(),
                    onto_shown: oid.short(7),
                });
            }
        }
    }
    choices
}

#[cfg(test)]
mod drop_tests {
    use super::*;

    fn branch(name: &str, local: bool) -> DraggedRef {
        DraggedRef {
            name: name.into(),
            local,
        }
    }

    #[test]
    fn dropping_on_a_branch_merges_into_the_current_or_rebases_it() {
        let on_current = DropTarget::Branch {
            name: "main".into(),
            current: true,
        };
        let choices = drop_choices(&branch("origin/tema", false), &on_current, Some("main"));
        assert_eq!(
            choices,
            [
                DropChoice::Merge {
                    source: "origin/tema".into(),
                    into: "main".into()
                },
                DropChoice::Rebase {
                    onto: "origin/tema".into(),
                    branch: None,
                    shown: "main".into(),
                    onto_shown: "origin/tema".into()
                }
            ]
        );
        let on_other = DropTarget::Branch {
            name: "tema".into(),
            current: false,
        };
        let choices = drop_choices(&branch("main", true), &on_other, Some("main"));
        assert_eq!(
            choices,
            [DropChoice::Rebase {
                onto: "main".into(),
                branch: Some("tema".into()),
                shown: "tema".into(),
                onto_shown: "main".into()
            }]
        );
        assert!(drop_choices(&branch("tema", true), &on_other, None).is_empty());
    }

    #[test]
    fn dropping_on_a_commit_moves_the_branch_there() {
        let oid: Oid = "2222222222222222222222222222222222222222".parse().unwrap();
        let target = DropTarget::Commit(oid);
        let choices = drop_choices(&branch("main", true), &target, Some("main"));
        assert_eq!(choices.len(), 2);
        assert!(matches!(&choices[0], DropChoice::Merge { into, .. } if into == "main"));
        assert!(matches!(
            &choices[1],
            DropChoice::Rebase { branch: None, .. }
        ));
        let choices = drop_choices(&branch("tema", true), &target, Some("main"));
        assert!(matches!(
            choices.as_slice(),
            [DropChoice::Rebase { branch: Some(b), .. }] if b == "tema"
        ));
        // Una rama remota no se mueve: soltarla en un commit no ofrece nada.
        assert!(drop_choices(&branch("origin/tema", false), &target, Some("main")).is_empty());
    }
}

/// Qué hacer antes de crear un repo en una carpeta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InitCheck {
    /// Carpeta vacía: se crea sin preguntar.
    Ready,
    /// Raíz del sistema: no se permite.
    Refused,
    /// La carpeta ya está dentro del repo de esta ruta.
    InsideRepo(PathBuf),
    /// Carpeta personal o con contenido: hay que confirmarlo.
    Confirm { home: bool, entries: usize },
}

/// Revisa `path` antes de `git init` (lee el disco).
pub(crate) fn check_init_target(path: &Path, home: &Path) -> InitCheck {
    let path = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if path.parent().is_none() {
        return InitCheck::Refused;
    }
    if let Some(root) = path.ancestors().find(|dir| dir.join(".git").exists()) {
        return InitCheck::InsideRepo(root.to_path_buf());
    }
    let home = dunce::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let entries = std::fs::read_dir(&path).map_or(0, Iterator::count);
    if path == home {
        InitCheck::Confirm {
            home: true,
            entries,
        }
    } else if entries > 0 {
        InitCheck::Confirm {
            home: false,
            entries,
        }
    } else {
        InitCheck::Ready
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::{InitCheck, check_init_target, clone_url, repo_name_from_url};

    #[test]
    fn clone_urls_expand_shorthands_and_reject_insecure_transports() {
        assert_eq!(
            clone_url(" ana/app ").as_deref(),
            Ok("https://github.com/ana/app.git")
        );
        assert_eq!(
            clone_url("ana/app.git").as_deref(),
            Ok("https://github.com/ana/app.git")
        );
        for url in [
            "https://git.test/ana/app.git",
            "git@git.test:ana/app.git",
            "/home/ana/app",
            "./app/x",
            "ssh://git.test/ana/app",
        ] {
            assert_eq!(clone_url(url).as_deref(), Ok(url), "{url}");
        }
        for url in [
            "ext::sh -c touch% /tmp/x",
            "FD::17",
            "--upload-pack=x",
            "-x/y",
        ] {
            assert!(clone_url(url).is_err(), "{url}");
        }
    }

    #[test]
    fn init_targets_are_checked() {
        let home = tempfile::tempdir().unwrap();
        let home = dunce::canonicalize(home.path()).unwrap();
        let empty = home.join("vacia");
        std::fs::create_dir(&empty).unwrap();
        assert_eq!(check_init_target(&empty, &home), InitCheck::Ready);

        std::fs::write(empty.join("a.txt"), "a").unwrap();
        assert_eq!(
            check_init_target(&empty, &home),
            InitCheck::Confirm {
                home: false,
                entries: 1
            }
        );
        assert_eq!(
            check_init_target(&home, &home),
            InitCheck::Confirm {
                home: true,
                entries: 1
            }
        );

        let repo = home.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        assert_eq!(
            check_init_target(&repo.join("src"), &home),
            InitCheck::InsideRepo(repo.clone())
        );
        assert_eq!(check_init_target(&repo, &home), InitCheck::InsideRepo(repo));

        let root = home.ancestors().last().unwrap();
        assert_eq!(check_init_target(root, &home), InitCheck::Refused);
    }

    #[test]
    fn repo_names_from_urls() {
        assert_eq!(
            repo_name_from_url("https://example.com/org/proyecto.git").as_deref(),
            Some("proyecto")
        );
        assert_eq!(
            repo_name_from_url("git@example.com:org/otro.git/").as_deref(),
            Some("otro")
        );
        assert_eq!(
            repo_name_from_url("/srv/repos/local").as_deref(),
            Some("local")
        );
        assert_eq!(repo_name_from_url("  "), None);
    }
}

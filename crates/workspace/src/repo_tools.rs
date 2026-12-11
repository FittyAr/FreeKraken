//! Clonar e iniciar repos, parches, worktrees, submódulos, herramientas
//! externas.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use freekraken_git::Oid;
use freekraken_git_cli::{CloneOptions, GitCli, Progress, RepoSetup};
use freekraken_i18n::{t, t_count, t_with};
use freekraken_repo_state::Operation;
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

/// Clonado en curso.
pub(crate) struct CloneJob {
    label: String,
    progress: Option<Progress>,
    cancel: Arc<AtomicBool>,
    _task: Task<()>,
}

/// Formulario de clonado.
#[allow(clippy::struct_excessive_bools, reason = "casillas del formulario")]
pub(crate) struct CloneForm {
    url: Entity<InputState>,
    parent: Entity<InputState>,
    /// Rama que se trae (vacío: la por defecto).
    branch: Entity<InputState>,
    shallow: bool,
    /// Profundidad y fecha del clon superficial.
    depth: Entity<InputState>,
    since: Entity<InputState>,
    blobless: bool,
    submodules: bool,
    sparse: bool,
    /// Carpetas del sparse checkout.
    sparse_dirs: Entity<InputState>,
    /// Opciones de `git clone` escritas a mano.
    extra: Entity<InputState>,
    /// Repos de las cuentas conectadas, para elegir en lugar de pegar la URL.
    pub(crate) repos: crate::hosting::Remote<Vec<freekraken_hosting::RemoteRepo>>,
    /// URL del repo original cuando se eligió un fork de la lista: se añade
    /// como `upstream` tras clonar.
    upstream: Option<(String, String)>,
}

/// Repos de la lista con la cabecera de su propietario delante del primero
/// de cada uno (la lista llega ordenada por nombre completo).
fn with_owner_headers(
    repos: &[freekraken_hosting::RemoteRepo],
) -> Vec<(Option<&str>, &freekraken_hosting::RemoteRepo)> {
    let mut last = None;
    repos
        .iter()
        .map(|repo| {
            let owner = repo.owner();
            let header = (last != Some(owner)).then_some(owner);
            last = Some(owner);
            (header, repo)
        })
        .collect()
}

/// Carpeta que `git clone` crearía para `url`.
pub(crate) fn repo_name_from_url(url: &str) -> Option<String> {
    let trimmed = url.trim().trim_end_matches('/');
    let last = trimmed.rsplit(['/', ':', '\\']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    (!name.is_empty()).then(|| name.to_owned())
}

/// Clave de la última carpeta de clonado en `app_state`.
pub(crate) const CLONE_PARENT_KEY: &str = "clone.parent";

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

/// Lo escrito en el formulario de clonado.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "casillas del formulario")]
pub(crate) struct CloneInput {
    pub url: String,
    pub parent: String,
    pub branch: String,
    pub shallow: bool,
    pub depth: String,
    pub since: String,
    pub blobless: bool,
    pub submodules: bool,
    pub sparse: bool,
    pub sparse_dirs: String,
    pub extra: String,
}

/// Opciones de `git clone` para lo escrito, o `None` si falta la URL, la
/// profundidad no es un número o las opciones propias no se entienden
/// (comillas sin cerrar).
pub(crate) fn clone_options(input: &CloneInput) -> Option<CloneOptions> {
    let url = clone_url(&input.url).ok()?;
    let name = repo_name_from_url(&url)?;
    let parent = PathBuf::from(input.parent.trim());
    let depth = match (input.shallow, input.depth.trim(), input.since.trim()) {
        (false, _, _) => None,
        // Con fecha y sin profundidad, solo la fecha.
        (true, "", since) if !since.is_empty() => None,
        (true, "", _) => Some(1),
        (true, depth, _) => Some(depth.parse().ok().filter(|d| *d > 0)?),
    };
    let since = input.since.trim();
    let branch = input.branch.trim();
    Some(CloneOptions {
        url,
        dest: parent.join(name),
        branch: (!branch.is_empty()).then(|| branch.to_owned()),
        depth,
        blobless: input.blobless,
        recurse_submodules: input.submodules,
        shallow_since: (input.shallow && !since.is_empty()).then(|| since.to_owned()),
        sparse: input
            .sparse
            .then(|| crate::flow::sparse_dirs(&input.sparse_dirs)),
        extra_args: shell_words::split(input.extra.trim()).ok()?,
    })
}

pub(crate) fn home_dir() -> PathBuf {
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
        let mut field = |key: &str, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(t(key)))
        };
        let branch = field("clone.branch", cx);
        let depth = field("clone.depth", cx);
        let since = field("clone.since", cx);
        let sparse_dirs = field("clone.sparse_dirs", cx);
        let extra = field("clone.extra", cx);
        Self {
            url,
            parent,
            branch,
            shallow: false,
            depth,
            since,
            blobless: false,
            submodules: true,
            sparse: false,
            sparse_dirs,
            extra,
            repos: crate::hosting::Remote::Idle,
            upstream: None,
        }
    }

    /// `upstream` que añadir tras clonar, si la URL sigue siendo la del fork
    /// elegido.
    fn upstream(&self, cx: &gpui::App) -> Option<String> {
        let url = self.url.read(cx).value();
        let (fork, parent) = self.upstream.as_ref()?;
        (url.trim() == fork).then(|| parent.clone())
    }

    fn options(&self, cx: &gpui::App) -> Option<CloneOptions> {
        let text = |input: &Entity<InputState>| input.read(cx).value().to_string();
        clone_options(&CloneInput {
            url: text(&self.url),
            parent: text(&self.parent),
            branch: text(&self.branch),
            shallow: self.shallow,
            depth: text(&self.depth),
            since: text(&self.since),
            blobless: self.blobless,
            submodules: self.submodules,
            sparse: self.sparse,
            sparse_dirs: text(&self.sparse_dirs),
            extra: text(&self.extra),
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
                        .children(with_owner_headers(&repos).into_iter().enumerate().map(
                            |(ix, (header, repo))| {
                                let url = repo.clone_url.clone();
                                let parent = repo.parent_clone_url.clone();
                                let tag = |key: &str| {
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(t(key))
                                };
                                let row = h_flex()
                                    .id(("clone-repo", ix))
                                    .px_2()
                                    .py_0p5()
                                    .gap_2()
                                    .text_sm()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.list_hover))
                                    .child(div().flex_1().truncate().child(repo.full_name.clone()))
                                    .when(repo.fork, |this| this.child(tag("clone.fork")))
                                    .when(repo.archived, |this| this.child(tag("clone.archived")))
                                    .when(repo.private, |this| this.child(tag("clone.private")))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let url = url.clone();
                                        this.upstream =
                                            parent.clone().map(|parent| (url.clone(), parent));
                                        this.url.update(cx, |input, cx| {
                                            input.set_value(url, window, cx);
                                        });
                                        cx.notify();
                                    }));
                                v_flex()
                                    .when_some(header, |this, owner| {
                                        this.child(
                                            div()
                                                .px_2()
                                                .pt_1()
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(theme.muted_foreground)
                                                .child(owner.to_owned()),
                                        )
                                    })
                                    .child(row)
                            },
                        )),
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
            .child(Input::new(&self.branch))
            .child(
                Checkbox::new("clone-shallow")
                    .label(t("clone.shallow"))
                    .checked(self.shallow)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.shallow = *checked;
                        cx.notify();
                    })),
            )
            .when(self.shallow, |this| {
                this.child(
                    h_flex()
                        .gap_2()
                        .pl_6()
                        .child(div().w(px(140.)).child(Input::new(&self.depth)))
                        .child(div().flex_1().child(Input::new(&self.since))),
                )
            })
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
            .child(
                Checkbox::new("clone-sparse")
                    .label(t("clone.sparse"))
                    .checked(self.sparse)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.sparse = *checked;
                        cx.notify();
                    })),
            )
            .when(self.sparse, |this| {
                this.child(div().pl_6().child(Input::new(&self.sparse_dirs)))
            })
            .child(Input::new(&self.extra))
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
        self.open_clone_dialog_with(None, None, window, cx);
    }

    /// Diálogo de clonado con la URL ya escrita y, si se da, la rama
    /// (línea de comandos y enlaces `freekraken://`).
    pub fn open_clone_dialog_with(
        &mut self,
        url: Option<String>,
        branch: Option<String>,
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
        if let Some(branch) = branch {
            let input = form.read(cx).branch.clone();
            input.update(cx, |input, cx| input.set_value(branch, window, cx));
        }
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
                        let upstream = form.read(cx).upstream(cx);
                        let _ = this.update(cx, |this, cx| {
                            this.start_clone(options, upstream, window, cx);
                        });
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
    /// Con `upstream` (al clonar un fork), lo añade como remoto `upstream`.
    pub fn start_clone(
        &mut self,
        options: CloneOptions,
        upstream: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cloning.is_some() {
            return;
        }
        let base = self.base_git(&home_dir());
        // Con un proxy automático, el de este servidor se resuelve antes
        // (los de los remotos abiertos ya están en el entorno de git).
        let pac_origin = self.pac_origin_for(&options.url);
        let retry_options = options.clone();
        let retry_upstream = upstream.clone();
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
                let (base, resolved) = crate::git_env::with_pac_proxy(base, pac_origin);
                let cloned = freekraken_git_cli::clone(&options, &base, &cancel, &mut |p| {
                    let _ = tx.unbounded_send(p);
                });
                if let (Ok(_), Some(url)) = (&cloned, upstream) {
                    // Sin `upstream` el clon sigue sirviendo: solo se avisa.
                    if let Err(err) = base.at(options.dest.clone()).remote_add("upstream", &url) {
                        tracing::warn!(%err, "no se pudo añadir upstream al fork clonado");
                    }
                }
                (cloned, resolved)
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
            let (result, resolved) = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.cloning = None;
                if let Some(resolved) = resolved {
                    this.remember_pac_proxy(resolved, cx);
                }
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
                                    this.start_clone(
                                        retry_options.clone(),
                                        retry_upstream.clone(),
                                        window,
                                        cx,
                                    );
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

    /// Comprueba la carpeta de `setup` y, si se puede, crea el repo y lo abre.
    #[allow(clippy::unused_self)]
    pub(crate) fn check_and_create(
        &mut self,
        setup: RepoSetup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = setup.path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let check = cx
                .background_spawn(async move { check_init_target(&target, &home_dir()) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.init_after_check(setup, check, window, cx);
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
                let setup = RepoSetup {
                    path: path.clone(),
                    ..RepoSetup::default()
                };
                let create: MenuAction = Rc::new(move |this, window, cx| {
                    this.create_repository(setup.clone(), window, cx);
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
        setup: RepoSetup,
        check: InitCheck,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match check {
            InitCheck::Ready => self.create_repository(setup, window, cx),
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
                    this.create_repository(setup.clone(), window, cx);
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

    /// Crea el repo de `setup` y lo abre.
    fn create_repository(&mut self, setup: RepoSetup, window: &mut Window, cx: &mut Context<Self>) {
        let base = self.base_git(&home_dir());
        cx.spawn_in(window, async move |this, cx| {
            let path = setup.path.clone();
            let result = cx
                .background_spawn(async move { setup.create(&base) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(lfs_error) => {
                    this.home.open = false;
                    this.open_paths(vec![path], window, cx);
                    if let Some(err) = lfs_error {
                        let text = format!("{}\n{err}", t("init.lfs_failed"));
                        crate::view::notify_error(window, text, cx);
                    }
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
            let Some(file) = freekraken_ui::picked(chosen, cx).await else {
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

    /// Pide un archivo de parche y lo aplica: con `am`, como commits; sin
    /// él, solo sobre el árbol de trabajo y el índice.
    pub fn apply_patch_prompt(&mut self, am: bool, window: &mut Window, cx: &mut Context<Self>) {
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
            let Some(paths) = freekraken_ui::picked(paths, cx).await else {
                return;
            };
            if let Some(file) = paths.into_iter().next() {
                let _ = this.update(cx, |this, cx| {
                    this.run_operation(Operation::ApplyPatchFile { file, am }, cx);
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
    #[allow(
        clippy::too_many_lines,
        reason = "lista declarativa de entradas del menú"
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
        // Con varios elegidos y el menú en uno de ellos, se restauran todos.
        let paths = self
            .active_tab()
            .and_then(|tab| tab.file_picks.of(commit, base))
            .filter(|picks| picks.contains(path))
            .map_or_else(
                || vec![path.to_path_buf()],
                |picks| picks.iter().cloned().collect(),
            );
        let restore_label = if paths.len() > 1 {
            t_count("menu.restore_files", paths.len(), &[])
        } else {
            t("menu.restore_file")
        };
        let restore = {
            Rc::new(
                move |this: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                    let op = Operation::RestoreFiles {
                        commit: restore_from,
                        paths: paths.clone(),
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
            Some((restore_label, restore)),
            Some((t("menu.external_diff"), external)),
            None,
            Some((t("menu.copy_path"), copy)),
        ];
        // Parche de solo este archivo en el commit (OP-16); no en una
        // comparación.
        if !workdir && base.is_none() {
            entries.push(Some(crate::modules_ui::file_patch_entry(
                Some(commit),
                path,
            )));
        }
        // «Ver en <proveedor>» el archivo en ese commit (HOST-06).
        if !workdir {
            let rev = commit.to_string();
            let file = path.to_string_lossy().replace('\\', "/");
            let target = freekraken_hosting::WebTarget::File {
                rev: &rev,
                path: &file,
            };
            if let Some((url, provider)) = self.provider_url(None, target, cx) {
                let open = Rc::new(
                    move |_: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>| {
                        cx.open_url(&url);
                    },
                ) as MenuAction;
                entries.push(Some((
                    t_with("menu.open_provider", &[("provider", provider)]),
                    open,
                )));
            }
        }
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

    /// Compara todo el repo (`HEAD` frente al árbol de trabajo) en la
    /// herramienta de diff externa.
    pub(crate) fn launch_dir_difftool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let git = tab.repo.read(cx).git().clone();
        let tool = self.settings.git.diff_tool.clone();
        if tool.is_none() && git.config_get("diff.tool").is_none() {
            crate::view::notify_error(window, t("difftool.missing"), cx);
            return;
        }
        if let Err(err) = git.launch_dir_difftool(tool.as_deref()) {
            crate::view::notify_error(window, err.to_string(), cx);
        }
    }

    // ── Worktrees y submódulos ─────────────────────────────────────────────

    /// Pide la carpeta y, si se quiere, una rama nueva, y crea un worktree
    /// en el commit `commit`.
    pub(crate) fn prompt_worktree_at(
        &mut self,
        commit: Oid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let root = tab.repo.read(cx).path().to_path_buf();
        let short = commit.short(7);
        let suggested = root.with_file_name(format!(
            "{}-{short}",
            root.file_name()
                .map_or_default(|n| n.to_string_lossy().into_owned()),
        ));
        self.prompt_fields(
            t_with("menu.worktree_here_title", &[("name", &short)]),
            vec![
                (t("menu.worktree_path"), suggested.display().to_string()),
                (t("menu.worktree_branch"), String::new()),
            ],
            Rc::new(move |this, values, window, cx| {
                let mut values = values.into_iter().map(|v| v.trim().to_owned());
                let path = PathBuf::from(values.next().unwrap_or_default());
                if path.as_os_str().is_empty() {
                    return;
                }
                let add = move |path: PathBuf, branch| Operation::AddWorktreeAt {
                    path,
                    branch,
                    start: commit,
                };
                match values.next().filter(|b| !b.is_empty()) {
                    None => this.run_operation(add(path, None), cx),
                    Some(branch) => this.with_valid_branch_name(
                        branch,
                        Rc::new(move |this, branch, _, cx| {
                            this.run_operation(add(path.clone(), Some(branch)), cx);
                        }),
                        window,
                        cx,
                    ),
                }
            }),
            window,
            cx,
        );
    }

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
    use super::{
        CloneInput, InitCheck, check_init_target, clone_options, clone_url, repo_name_from_url,
        with_owner_headers,
    };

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
    fn clone_options_follow_the_form() {
        let base = CloneInput {
            url: " https://example.com/a/proyecto.git ".into(),
            parent: "/tmp".into(),
            submodules: true,
            ..CloneInput::default()
        };
        let plain = clone_options(&base).unwrap();
        assert_eq!(plain.url, "https://example.com/a/proyecto.git");
        assert_eq!(plain.dest, std::path::Path::new("/tmp/proyecto"));
        assert_eq!(
            (plain.branch, plain.depth, plain.sparse),
            (None, None, None)
        );
        assert!(plain.recurse_submodules && plain.extra_args.is_empty());

        // Superficial: por defecto un commit; con fecha, solo la fecha.
        let shallow = CloneInput {
            shallow: true,
            ..base.clone()
        };
        assert_eq!(clone_options(&shallow).unwrap().depth, Some(1));
        let since = CloneInput {
            since: "2026-01-01".into(),
            ..shallow.clone()
        };
        let options = clone_options(&since).unwrap();
        assert_eq!(options.depth, None);
        assert_eq!(options.shallow_since.as_deref(), Some("2026-01-01"));
        let deep = CloneInput {
            depth: "50".into(),
            ..shallow.clone()
        };
        assert_eq!(clone_options(&deep).unwrap().depth, Some(50));
        let wrong = CloneInput {
            depth: "mucho".into(),
            ..shallow
        };
        assert_eq!(clone_options(&wrong), None);

        // Rama, sparse y opciones propias.
        let full = CloneInput {
            branch: " develop ".into(),
            sparse: true,
            sparse_dirs: "docs, src/app".into(),
            extra: "--origin arriba -c 'user.name=Ana Pérez'".into(),
            ..base.clone()
        };
        let options = clone_options(&full).unwrap();
        assert_eq!(options.branch.as_deref(), Some("develop"));
        assert_eq!(
            options.sparse,
            Some(vec!["docs".to_owned(), "src/app".to_owned()])
        );
        assert_eq!(
            options.extra_args,
            ["--origin", "arriba", "-c", "user.name=Ana Pérez"]
        );
        let unclosed = CloneInput {
            extra: "--origin 'arriba".into(),
            ..base
        };
        assert_eq!(clone_options(&unclosed), None);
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
    fn account_repos_are_grouped_by_owner() {
        let repo = |name: &str| freekraken_hosting::RemoteRepo {
            full_name: name.into(),
            ..freekraken_hosting::RemoteRepo::default()
        };
        let repos = [repo("ana/a"), repo("ana/b"), repo("equipo/c")];
        let headers: Vec<Option<&str>> = with_owner_headers(&repos)
            .into_iter()
            .map(|(header, _)| header)
            .collect();
        assert_eq!(headers, [Some("ana"), None, Some("equipo")]);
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

//! Sesiones de agentes de código en worktrees (AGENT-01 a AGENT-03).
//!
//! Una vista con una tarjeta de estado por worktree del repo activo (rama,
//! cambios, último commit, commits por delante y por detrás de su base y si
//! el agente de su terminal sigue en marcha); crear un worktree para una
//! tarea y lanzar en él un agente (cualquier programa configurado en
//! `[tools] agents`); revisar su diff contra la base con la vista de
//! comparación; y fusionarlo o descartarlo, con deshacer en el diario.
//!
//! Las mismas tarjetas, en pequeño, están en la sección «Agentes» del panel
//! izquierdo. Además de los agentes que lanza la app, se detectan los que
//! alguien lanzó a mano: cada pocos segundos, mientras se ven las tarjetas,
//! se buscan sus programas entre los procesos de cada terminal integrada y
//! entre los que tienen su carpeta de trabajo dentro de un worktree (una
//! terminal externa, o la distribución de un worktree de WSL)
//! ([`freekraken_launcher::find_agents`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use freekraken_i18n::{t, t_count, t_with};
use freekraken_repo_state::{
    OpOutcome, Operation, RepoWatcher, Repository, TaskMerge, WorktreeCard, load_card,
    suggest_task_names,
};
use freekraken_ui::{ButtonHint as _, IconName};
use gpui::component::button::{Button, ButtonVariants};
use gpui::component::input::{Input, InputState};
use gpui::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Task, Window,
    div, px,
};

use crate::Workspace;
use crate::tabs::normalize;

/// Estado de la vista de worktrees y agentes.
#[derive(Default)]
pub(crate) struct AgentsState {
    pub open: bool,
    /// Tarjetas del repo activo, con las rutas normalizadas.
    pub cards: Vec<WorktreeCard>,
    pub loading: bool,
    refresh_task: Option<Task<()>>,
    /// Llegó otro cambio mientras se leían las tarjetas.
    again: bool,
    /// Vigilantes de los worktrees que no están abiertos en una pestaña.
    watchers: Vec<(PathBuf, RepoWatcher)>,
    /// Agente que lanzar al terminar de crear la tarea de cada carpeta
    /// (`None`: solo abrirla en una pestaña).
    pending: HashMap<PathBuf, (String, Option<usize>)>,
    /// Agentes encontrados en los shells de las terminales, por carpeta
    /// del worktree (normalizada): nombre del agente.
    pub detected: HashMap<PathBuf, String>,
    /// Búsqueda periódica de agentes en las terminales.
    scan_task: Option<Task<()>>,
}

/// Cada cuánto se buscan agentes lanzados a mano.
const SCAN_EVERY: std::time::Duration = std::time::Duration::from_secs(3);

/// Si el agente de un worktree sigue en marcha.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentStatus {
    /// Ninguna terminal de ese worktree lanzó un agente.
    None,
    Running,
    /// Un agente que alguien lanzó a mano en un shell de la terminal.
    Detected,
    Exited,
}

/// Datos de una tarea nueva; lo vacío se deduce del nombre.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewTask {
    pub task: String,
    pub branch: Option<String>,
    pub base: Option<String>,
    pub path: Option<PathBuf>,
    /// Índice en `[tools] agents` del agente que lanzar al crearla.
    pub agent: Option<usize>,
}

type Then = Box<dyn FnOnce(&mut Workspace, usize, &mut Window, &mut Context<Workspace>)>;

impl Workspace {
    pub fn is_agents_open(&self) -> bool {
        self.agents.open
    }

    /// Tarjetas de los worktrees del repo activo.
    pub fn agent_cards(&self) -> &[WorktreeCard] {
        &self.agents.cards
    }

    /// Muestra u oculta la vista de worktrees y agentes.
    pub fn toggle_agents(&mut self, cx: &mut Context<Self>) {
        self.agents.open = !self.agents.open;
        if self.agents.open {
            self.hosting.launchpad.open = false;
            self.home.open = false;
            self.refresh_agents(cx);
        } else if !self.left_agents_wanted(cx) {
            self.agents.watchers.clear();
        }
        cx.notify();
    }

    /// La sección «Agentes» del panel izquierdo está a la vista: panel
    /// abierto, sección desplegada y el repo activo con worktrees enlazados.
    pub(crate) fn left_agents_wanted(&self, cx: &App) -> bool {
        self.is_left_open()
            && !self.collapsed.contains("section:agents")
            && self
                .active_tab()
                .and_then(|tab| tab.repo.read(cx).snapshot())
                .is_some_and(|s| s.refs.worktrees.len() > 1)
    }

    /// Las tarjetas se ven en algún sitio.
    fn agent_cards_wanted(&self, cx: &App) -> bool {
        self.agents.open || self.left_agents_wanted(cx)
    }

    /// Relee las tarjetas si se ven (al cambiar de pestaña o desplegar la
    /// sección del panel izquierdo).
    pub(crate) fn refresh_agents_if_shown(&mut self, cx: &mut Context<Self>) {
        if self.agent_cards_wanted(cx) {
            self.refresh_agents(cx);
        }
    }

    /// Un repo tiene foto nueva: si es del repo de la vista, se releen las
    /// tarjetas.
    pub(crate) fn agents_on_snapshot(&mut self, repo: &Entity<Repository>, cx: &mut Context<Self>) {
        if !self.agent_cards_wanted(cx) {
            return;
        }
        let Some(active) = self.active_tab().map(|tab| tab.repo.clone()) else {
            return;
        };
        let common = |r: &Entity<Repository>, cx: &App| r.read(cx).reader().info().common_dir;
        if common(repo, cx) == common(&active, cx) {
            self.refresh_agents(cx);
        }
    }

    /// Relee las tarjetas en segundo plano. Con la vigilancia de archivos,
    /// espera un poco para juntar una ráfaga de cambios en una lectura.
    pub(crate) fn refresh_agents(&mut self, cx: &mut Context<Self>) {
        if self.agents.refresh_task.is_some() {
            self.agents.again = true;
            return;
        }
        let Some(snapshot) = self
            .active_tab()
            .and_then(|tab| tab.repo.read(cx).snapshot().cloned())
        else {
            self.agents.cards.clear();
            return;
        };
        let mut worktrees = snapshot.refs.worktrees.clone();
        if worktrees.is_empty()
            && let Some(path) = snapshot.info.workdir.clone()
        {
            // Sin worktrees enlazados la foto no los lista: solo el principal.
            worktrees.push(freekraken_git::Worktree {
                path,
                branch: snapshot.refs.head.branch_name().map(str::to_owned),
                head: snapshot.refs.head.oid(),
                is_main: true,
                locked: false,
            });
        }
        let debounce = self.services.watch_files;
        self.agents.loading = true;
        self.agents.refresh_task = Some(cx.spawn(async move |this, cx| {
            if debounce {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
            }
            let cards = cx
                .background_spawn(async move {
                    let cancel = std::sync::atomic::AtomicBool::new(false);
                    worktrees
                        .iter()
                        .map(|w| {
                            let mut card = load_card(w, &snapshot.refs, &cancel);
                            card.path = normalize(&card.path);
                            card
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.agents.cards = cards;
                this.agents.loading = false;
                this.agents.refresh_task = None;
                this.sync_agent_watchers(cx);
                this.ensure_agent_scan(cx);
                if std::mem::take(&mut this.agents.again) {
                    this.refresh_agents(cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Vigila los worktrees de las tarjetas que no tienen pestaña (las
    /// pestañas ya vigilan el suyo y avisan con su foto nueva).
    fn sync_agent_watchers(&mut self, cx: &mut Context<Self>) {
        if !self.services.watch_files || !self.agent_cards_wanted(cx) {
            self.agents.watchers.clear();
            return;
        }
        let open: Vec<PathBuf> = self
            .tabs
            .iter()
            .map(|tab| normalize(tab.repo.read(cx).path()))
            .collect();
        let wanted: Vec<PathBuf> = self
            .agents
            .cards
            .iter()
            .filter(|c| c.error.is_none() && !open.contains(&c.path))
            .map(|c| c.path.clone())
            .collect();
        self.agents
            .watchers
            .retain(|(path, _)| wanted.contains(path));
        for path in wanted {
            if self.agents.watchers.iter().any(|(p, _)| *p == path) {
                continue;
            }
            let Some(git_dir) = worktree_git_dir(&path) else {
                continue;
            };
            let (tx, mut rx) = futures::channel::mpsc::unbounded();
            let watcher = RepoWatcher::spawn(Some(&path), &git_dir, &git_dir, move |_| {
                let _ = tx.unbounded_send(());
            });
            match watcher {
                Ok(watcher) => {
                    cx.spawn(async move |this, cx| {
                        use futures::StreamExt as _;
                        while rx.next().await.is_some() {
                            if this.update(cx, Workspace::refresh_agents).is_err() {
                                break;
                            }
                        }
                    })
                    .detach();
                    self.agents.watchers.push((path, watcher));
                }
                Err(err) => tracing::warn!(%err, "no se pudo vigilar el worktree"),
            }
        }
    }

    /// Si hay un agente en alguna terminal del worktree en `path`: lanzado
    /// por la app o encontrado en un shell.
    pub fn agent_status(&self, path: &Path, cx: &App) -> AgentStatus {
        let target = normalize(path);
        let mut status = AgentStatus::None;
        for tab in &self.tabs {
            if normalize(tab.repo.read(cx).path()) != target {
                continue;
            }
            for slot in tab.terminals.iter().filter(|s| s.agent.is_some()) {
                let view = slot.view.read(cx);
                if view.has_exited() || view.command_finished() {
                    status = AgentStatus::Exited;
                } else {
                    return AgentStatus::Running;
                }
            }
        }
        if self.agents.detected.contains_key(&target) {
            return AgentStatus::Detected;
        }
        status
    }

    /// Nombre del agente encontrado en un shell del worktree en `path`.
    pub fn detected_agent(&self, path: &Path) -> Option<&str> {
        self.agents
            .detected
            .get(&normalize(path))
            .map(String::as_str)
    }

    /// Arranca la búsqueda periódica de agentes en los shells, si hay
    /// agentes configurados y tarjetas a la vista. Se para sola cuando deja
    /// de hacer falta.
    pub(crate) fn ensure_agent_scan(&mut self, cx: &mut Context<Self>) {
        if self.agents.scan_task.is_some()
            || !self.services.spawn_shells
            || self.settings.tools.agents.is_empty()
        {
            return;
        }
        self.agents.scan_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let shells = this.update(cx, |this, cx| {
                    if !this.agent_cards_wanted(cx) || this.settings.tools.agents.is_empty() {
                        return None;
                    }
                    Some(this.agent_shells(cx))
                });
                let Ok(Some((shells, worktrees, lines))) = shells else {
                    break;
                };
                let pids: Vec<u32> = shells.iter().map(|(_, pid)| *pid).collect();
                let roots = worktrees.clone();
                let found = cx
                    .background_spawn(async move {
                        freekraken_launcher::find_agents(&pids, &roots, &lines)
                    })
                    .await;
                let alive = this.update(cx, |this, cx| {
                    let by_shell = shells
                        .iter()
                        .filter_map(|(path, pid)| Some((path, *found.shells.get(pid)?)));
                    let by_folder = found
                        .worktrees
                        .iter()
                        .filter_map(|(ix, agent)| Some((worktrees.get(*ix)?, *agent)));
                    let mut detected: HashMap<PathBuf, String> = HashMap::new();
                    for (path, agent) in by_shell.chain(by_folder) {
                        let Some(agent) = this.settings.tools.agents.get(agent) else {
                            continue;
                        };
                        let name = if agent.name.trim().is_empty() {
                            freekraken_launcher::agent_program(&agent.command).unwrap_or_default()
                        } else {
                            agent.name.clone()
                        };
                        detected.entry(path.clone()).or_insert(name);
                    }
                    if detected != this.agents.detected {
                        this.agents.detected = detected;
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
                cx.background_executor().timer(SCAN_EVERY).await;
            }
            let _ = this.update(cx, |this, cx| {
                this.agents.scan_task = None;
                if !this.agents.detected.is_empty() {
                    this.agents.detected.clear();
                    cx.notify();
                }
            });
        }));
    }

    /// Shells vivos de las terminales (carpeta del worktree y pid), las
    /// carpetas de los worktrees del repo activo (para los agentes de una
    /// terminal externa o de WSL) y las líneas de los agentes configurados.
    fn agent_shells(&self, cx: &App) -> (Vec<(PathBuf, u32)>, Vec<PathBuf>, Vec<String>) {
        let shells = self
            .tabs
            .iter()
            .flat_map(|tab| {
                let path = normalize(tab.repo.read(cx).path());
                tab.terminals.iter().filter_map(move |slot| {
                    let view = slot.view.read(cx);
                    // Un agente lanzado por la app ya se sabe; tras él, su
                    // terminal sigue con un shell donde pueden lanzar otro.
                    let own_agent_running = slot.agent.is_some() && !view.command_finished();
                    (!view.has_exited() && !own_agent_running)
                        .then(|| view.process_id())
                        .flatten()
                        .map(|pid| (path.clone(), pid))
                })
            })
            .collect();
        let lines = self
            .settings
            .tools
            .agents
            .iter()
            .map(|a| a.command.clone())
            .collect();
        let worktrees = self.agents.cards.iter().map(|c| c.path.clone()).collect();
        (shells, worktrees, lines)
    }

    // ── Crear una tarea ────────────────────────────────────────────────────

    /// Crea el worktree de una tarea; al terminar se abre en una pestaña y,
    /// si se eligió, con el agente en su terminal.
    pub fn create_task(&mut self, new: NewTask, window: &mut Window, cx: &mut Context<Self>) {
        let task = new.task.trim().to_owned();
        let Some(repo) = self.active_tab().map(|tab| tab.repo.clone()) else {
            return;
        };
        if task.is_empty() {
            crate::view::notify_error(window, t("agents.task_required"), cx);
            return;
        }
        let root = repo.read(cx).path().to_path_buf();
        let (branch, path) = suggest_task_names(&root, &task);
        let branch = new
            .branch
            .map(|b| freekraken_git::sanitize_branch_name(&b))
            .filter(|b| !b.is_empty())
            .unwrap_or(branch);
        let path = new
            .path
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(path);
        let Some(base) = new
            .base
            .map(|b| b.trim().to_owned())
            .filter(|b| !b.is_empty())
            .or_else(|| self.current_branch(cx))
        else {
            crate::view::notify_error(window, t("agents.base_required"), cx);
            return;
        };
        if path.exists() {
            crate::view::notify_error(
                window,
                t_with(
                    "agents.path_exists",
                    &[("path", &path.display().to_string())],
                ),
                cx,
            );
            return;
        }
        self.agents
            .pending
            .insert(normalize_new(&path), (task.clone(), new.agent));
        self.run_on(
            &repo,
            Operation::CreateTask {
                path,
                branch,
                base,
                task,
            },
            cx,
        );
    }

    /// Tras una operación: abre la tarea recién creada y relee las tarjetas.
    pub(crate) fn after_task_operation(
        &mut self,
        outcome: &OpOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(Operation::CreateTask { path, .. }) = &outcome.op
            && let Some((task, agent)) = self.agents.pending.remove(&normalize_new(path))
            && outcome.result.is_ok()
        {
            self.agents.open = false;
            self.open_worktree(path, agent.map(|a| (a, task)), window, cx);
        }
        // Deshacer una tarea creada quita su worktree: su pestaña sobra.
        if outcome.kind == "restore" && outcome.result.is_ok() {
            while let Some(ix) = self
                .tabs
                .iter()
                .position(|tab| !tab.repo.read(cx).path().exists())
            {
                self.close_tab(ix, window, cx);
            }
        }
        if self.agents.open
            && matches!(
                outcome.kind,
                "create_task" | "merge_task" | "discard_task" | "restore"
            )
        {
            self.refresh_agents(cx);
        }
    }

    /// Diálogo para crear una tarea: nombre, rama, base, carpeta y con qué
    /// agente abrirla.
    #[allow(clippy::too_many_lines, reason = "diálogo declarativo")]
    pub fn new_task_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_tab().is_none() || window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let base = self.current_branch(cx).unwrap_or_default();
        let field =
            |placeholder: String, value: String, window: &mut Window, cx: &mut Context<Self>| {
                cx.new(|cx| {
                    let mut state = InputState::new(window, cx).placeholder(placeholder);
                    state.set_value(value, window, cx);
                    state
                })
            };
        let task = field(t("agents.field_task"), String::new(), window, cx);
        let branch = field(t("agents.field_branch"), String::new(), window, cx);
        let base_input = field(t("agents.field_base"), base, window, cx);
        let folder = field(t("agents.field_folder"), String::new(), window, cx);
        let agents: Vec<String> = self
            .settings
            .tools
            .agents
            .iter()
            .map(|a| a.name.clone())
            .collect();
        let this = cx.entity().downgrade();
        let submit = {
            let inputs = [
                task.clone(),
                branch.clone(),
                base_input.clone(),
                folder.clone(),
            ];
            Rc::new(
                move |agent: Option<usize>, window: &mut Window, cx: &mut App| {
                    let [task, branch, base, folder] =
                        inputs.clone().map(|i| i.read(cx).value().trim().to_owned());
                    let some = |v: String| (!v.is_empty()).then_some(v);
                    let new = NewTask {
                        task,
                        branch: some(branch),
                        base: some(base),
                        path: some(folder).map(PathBuf::from),
                        agent,
                    };
                    let _ = this.update(cx, |this, cx| this.create_task(new, window, cx));
                },
            )
        };
        self.prompt_subscriptions = Vec::new();
        let focus = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if focus.replace(false) {
                let handle = gpui::Focusable::focus_handle(task.read(cx), cx);
                window.focus(&handle, cx);
            }
            let default_agent = (!agents.is_empty()).then_some(0);
            let on_ok = {
                let submit = submit.clone();
                move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                    submit(default_agent, window, cx);
                    true
                }
            };
            let label = |key: &str| {
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t(key))
            };
            let launch = agents.iter().enumerate().map(|(ix, name)| {
                let submit = submit.clone();
                Button::new(("task-agent", ix))
                    .when(ix == 0, ButtonVariants::primary)
                    .icon(Icon::new(IconName::Bot))
                    .label(t_with("agents.create_with", &[("agent", name)]))
                    .on_click(move |_, window, cx| {
                        submit(Some(ix), window, cx);
                        window.close_dialog(cx);
                    })
            });
            let open_only = {
                let submit = submit.clone();
                Button::new("task-open")
                    .when(agents.is_empty(), ButtonVariants::primary)
                    .label(t("agents.create_open"))
                    .on_click(move |_, window, cx| {
                        submit(None, window, cx);
                        window.close_dialog(cx);
                    })
            };
            dialog
                .title(t("agents.new_title"))
                .w(px(520.))
                .on_ok(on_ok)
                .child(
                    v_flex()
                        .gap_2()
                        .child(label("agents.field_task"))
                        .child(Input::new(&task))
                        .child(label("agents.field_branch_hint"))
                        .child(Input::new(&branch))
                        .child(label("agents.field_base"))
                        .child(Input::new(&base_input))
                        .child(label("agents.field_folder_hint"))
                        .child(Input::new(&folder))
                        .when(agents.is_empty(), |this| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t("agents.no_agents")),
                            )
                        }),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("task-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(open_only)
                        .children(launch),
                )
        });
    }

    // ── Abrir y lanzar el agente ───────────────────────────────────────────

    /// Abre el worktree en `path` en una pestaña (o la activa) y, con
    /// `agent` (índice y tarea), lanza el agente en una terminal suya.
    pub fn open_worktree(
        &mut self,
        path: &Path,
        agent: Option<(usize, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.agents.open = false;
        self.with_tab(
            path,
            Box::new(move |this, ix, window, cx| {
                if let Some((agent, task)) = agent {
                    this.launch_agent(ix, agent, &task, window, cx);
                }
            }),
            window,
            cx,
        );
    }

    /// Lanza el agente `agent` de `[tools]` en una terminal de la pestaña `ix`.
    pub(crate) fn launch_agent(
        &mut self,
        ix: usize,
        agent: usize,
        task: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tool) = self.settings.tools.agents.get(agent).cloned() else {
            return;
        };
        let Some(path) = self
            .tabs
            .get(ix)
            .map(|tab| tab.repo.read(cx).path().to_path_buf())
        else {
            return;
        };
        // En WSL el agente corre dentro de la distribución: `{path}` es su
        // ruta de Linux.
        let agent_path =
            freekraken_git::wsl::on_host(&path).map_or(path, |wsl| PathBuf::from(wsl.linux));
        let Some(command) = freekraken_launcher::agent_command(&tool.command, &agent_path, task)
        else {
            crate::view::notify_error(
                window,
                t_with("agents.bad_command", &[("agent", &tool.name)]),
                cx,
            );
            return;
        };
        let name = if tool.name.trim().is_empty() {
            command[0].clone()
        } else {
            tool.name.clone()
        };
        tracing::info!(
            target: freekraken_telemetry::ACTIVITY_TARGET,
            "{}",
            t_with("agents.launched", &[("agent", &name)])
        );
        self.spawn_terminal(ix, Some((name, command)), window, cx);
    }

    /// Activa la pestaña de `path` (abriéndola si hace falta) y sigue con `then`.
    fn with_tab(&mut self, path: &Path, then: Then, window: &mut Window, cx: &mut Context<Self>) {
        let root = normalize(path);
        if let Some(ix) = self.tab_of(&root, cx) {
            self.activate_tab(ix, window, cx);
            then(self, ix, window, cx);
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let target = root.clone();
            let reader = cx
                .background_spawn(async move { Repository::open(&target) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match reader {
                Ok(reader) => {
                    this.add_tab(reader, None, None, true, window, cx);
                    this.save_session(cx);
                    if let Some(ix) = this.tab_of(&root, cx) {
                        then(this, ix, window, cx);
                    }
                }
                Err(err) => crate::view::notify_error(window, err.to_string(), cx),
            });
        })
        .detach();
    }

    /// Abre el worktree en el sitio de la pestaña activa, que se cierra. Si
    /// ya tenía una pestaña propia, solo se va a ella.
    pub(crate) fn open_worktree_here(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let already_open = self.tab_of(&normalize(path), cx).is_some();
        let old = self.active_tab().map(|tab| tab.repo.entity_id());
        self.with_tab(
            path,
            Box::new(move |this, ix, window, cx| {
                let place = this
                    .tabs
                    .iter()
                    .position(|tab| Some(tab.repo.entity_id()) == old);
                let Some(place) = place.filter(|place| !already_open && *place != ix) else {
                    return;
                };
                let tab = this.tabs.remove(ix);
                // Queda justo donde estaba la otra, que pasa a su derecha.
                let place = if ix < place { place - 1 } else { place };
                this.tabs.insert(place, tab);
                this.active = Some(place);
                this.close_tab(place + 1, window, cx);
            }),
            window,
            cx,
        );
    }

    fn tab_of(&self, root: &Path, cx: &App) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| normalize(tab.repo.read(cx).path()) == root)
    }

    fn card(&self, path: &Path) -> Option<WorktreeCard> {
        let path = normalize(path);
        self.agents.cards.iter().find(|c| c.path == path).cloned()
    }

    // ── Revisar, fusionar y descartar ──────────────────────────────────────

    /// Abre el worktree y compara su base común con la rama base con su
    /// árbol de trabajo (lo commiteado y lo que no) en la vista de comparación.
    pub fn review_task(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(base) = self.card(path).and_then(|c| c.base) else {
            return;
        };
        self.agents.open = false;
        self.right_open = true;
        self.with_tab(
            path,
            Box::new(move |this, ix, window, cx| {
                let repo = this.tabs[ix].repo.clone();
                let git = repo.read(cx).git().clone();
                let task = cx.background_spawn(async move {
                    git.run(&["merge-base", "--end-of-options", &base, "HEAD"], None)
                        .ok()
                        .and_then(|out| out.stdout.trim().parse::<freekraken_git::Oid>().ok())
                });
                cx.spawn_in(window, async move |_, cx| {
                    let merge_base = task.await;
                    let _ = cx.update(|window, cx| match merge_base {
                        Some(oid) => repo.update(cx, |r, cx| r.compare_with_workdir(oid, cx)),
                        None => crate::view::notify_error(window, t("agents.no_merge_base"), cx),
                    });
                })
                .detach();
            }),
            window,
            cx,
        );
    }

    /// Repo en el que correr una operación sobre el worktree `target`: la
    /// pestaña activa, salvo que sea ese worktree (va a desaparecer); en tal
    /// caso, otra pestaña del mismo repo.
    fn task_host(&self, target: &Path, cx: &App) -> Option<Entity<Repository>> {
        let target = normalize(target);
        let active = self.active_tab()?.repo.clone();
        if normalize(active.read(cx).path()) != target {
            return Some(active);
        }
        let common = active.read(cx).reader().info().common_dir;
        self.tabs.iter().map(|tab| tab.repo.clone()).find(|repo| {
            let repo = repo.read(cx);
            normalize(repo.path()) != target && repo.reader().info().common_dir == common
        })
    }

    /// Corre `op` en el repo anfitrión de `target` (si no hay, abre el
    /// worktree principal en una pestaña y lo corre ahí).
    fn run_for_task(
        &mut self,
        target: &Path,
        op: Operation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(host) = self.task_host(target, cx) {
            self.run_on(&host, op, cx);
            return;
        }
        let Some(main) = self
            .agents
            .cards
            .iter()
            .find(|c| c.is_main)
            .map(|c| c.path.clone())
        else {
            return;
        };
        self.with_tab(
            &main,
            Box::new(move |this, ix, _, cx| {
                let repo = this.tabs[ix].repo.clone();
                this.run_on(&repo, op, cx);
            }),
            window,
            cx,
        );
    }

    /// Fusiona la tarea en su base (merge, squash o rebase).
    pub fn merge_task(
        &mut self,
        path: &Path,
        mode: TaskMerge,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(card) = self.card(path).filter(WorktreeCard::is_task) else {
            return;
        };
        let (Some(branch), Some(base)) = (card.branch.clone(), card.base.clone()) else {
            return;
        };
        let message = t_with(
            "agents.merge_message",
            &[("task", &card.title()), ("branch", &branch)],
        );
        self.run_for_task(
            path,
            Operation::MergeTask {
                branch,
                base,
                mode,
                message,
            },
            window,
            cx,
        );
    }

    /// Quita el worktree de la tarea y su rama (cierra antes su pestaña).
    /// Con `keep_ignored`, guarda también sus archivos ignorados para que
    /// deshacer los devuelva.
    pub fn discard_task(
        &mut self,
        path: &Path,
        keep_ignored: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(card) = self.card(path).filter(|c| !c.is_main) else {
            return;
        };
        let Some(branch) = card.branch.clone() else {
            return;
        };
        let op = Operation::DiscardTask {
            path: card.path.clone(),
            branch,
            base: card.base.clone(),
            task: card.task.clone(),
            keep_ignored,
        };
        // Sin otra pestaña del repo, primero se abre el principal para que
        // la operación (y su deshacer) tenga dónde correr.
        self.run_for_task(path, op, window, cx);
        if let Some(ix) = self.tab_of(&card.path, cx) {
            self.close_tab(ix, window, cx);
        }
    }

    /// Pregunta cómo fusionar la tarea.
    pub fn ask_merge_task(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.card(path).filter(WorktreeCard::is_task) else {
            return;
        };
        if window.root::<gpui::base::Root>().flatten().is_none() {
            return;
        }
        let this = cx.entity().downgrade();
        let path = card.path.clone();
        let mut body = t_with(
            "agents.merge_body",
            &[
                ("branch", card.branch.as_deref().unwrap_or_default()),
                ("base", card.base.as_deref().unwrap_or_default()),
            ],
        );
        if let Some(changes) = card.changes.as_ref().filter(|c| !c.is_clean()) {
            body.push_str("\n\n");
            body.push_str(&t_count(
                "agents.merge_uncommitted",
                changes.total() as usize,
                &[],
            ));
        }
        let title = t_with("agents.merge_title", &[("task", &card.title())]);
        window.open_dialog(cx, move |dialog, _, _| {
            let choice = |id: &'static str, key: &str, mode: TaskMerge, primary: bool| {
                let this = this.clone();
                let path = path.clone();
                let button = Button::new(id)
                    .label(t(key))
                    .on_click(move |_, window, cx| {
                        let _ =
                            this.update(cx, |this, cx| this.merge_task(&path, mode, window, cx));
                        window.close_dialog(cx);
                    });
                if primary { button.primary() } else { button }
            };
            dialog
                .title(title.clone())
                .w(px(500.))
                .child(div().text_sm().whitespace_normal().child(body.clone()))
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("merge-task-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(choice(
                            "merge-task-rebase",
                            "agents.mode_rebase",
                            TaskMerge::Rebase,
                            false,
                        ))
                        .child(choice(
                            "merge-task-squash",
                            "agents.mode_squash",
                            TaskMerge::Squash,
                            false,
                        ))
                        .child(choice(
                            "merge-task-merge",
                            "agents.mode_merge",
                            TaskMerge::Merge,
                            true,
                        )),
                )
        });
    }

    /// Pide confirmación para descartar la tarea.
    pub fn ask_discard_task(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.card(path).filter(|c| !c.is_main && c.branch.is_some()) else {
            return;
        };
        if window.root::<gpui::base::Root>().flatten().is_none() {
            self.discard_task(path, false, window, cx);
            return;
        }
        let this = cx.entity().downgrade();
        let path = card.path.clone();
        let body = t_with(
            "agents.discard_body",
            &[
                ("path", &card.path.display().to_string()),
                ("branch", card.branch.as_deref().unwrap_or_default()),
            ],
        );
        let title = t_with("agents.discard_title", &[("task", &card.title())]);
        let cx_muted = cx.theme().muted_foreground;
        window.open_dialog(cx, move |dialog, _, _| {
            let discard_button = |id: &'static str, label: &str, keep_ignored: bool| {
                let this = this.clone();
                let path = path.clone();
                let button = Button::new(id)
                    .label(t(label))
                    .on_click(move |_, window, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.discard_task(&path, keep_ignored, window, cx);
                        });
                        window.close_dialog(cx);
                    });
                if keep_ignored {
                    button
                } else {
                    button.danger()
                }
            };
            dialog
                .title(title.clone())
                .w(px(520.))
                .child(
                    v_flex()
                        .gap_2()
                        .text_sm()
                        .whitespace_normal()
                        .child(body.clone())
                        .child(
                            div()
                                .text_color(cx_muted)
                                .child(t("agents.discard_ignored_hint")),
                        ),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("discard-task-cancel")
                                .label(t("wip.cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(discard_button(
                            "discard-task-keep-ignored",
                            "agents.discard_keep_ignored",
                            true,
                        ))
                        .child(discard_button("discard-task-ok", "agents.discard", false)),
                )
        });
    }

    // ── Vista ──────────────────────────────────────────────────────────────

    #[allow(clippy::too_many_lines, reason = "vista declarativa")]
    pub(crate) fn render_agents(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let header = h_flex()
            .h(px(40.))
            .px_3()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(Icon::new(IconName::Bot).small())
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(t("agents.title")),
            )
            .child(div().flex_1())
            .child(
                Button::new("agents-new")
                    .xsmall()
                    .primary()
                    .icon(Icon::new(IconName::Plus))
                    .label(t("agents.new"))
                    .on_click(cx.listener(|this, _, window, cx| this.new_task_dialog(window, cx))),
            )
            .child(
                Button::new("agents-refresh")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::RefreshCw))
                    .loading(self.agents.loading)
                    .hint(t("agents.refresh"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_agents(cx))),
            )
            .child(
                Button::new("agents-close")
                    .xsmall()
                    .ghost()
                    .icon(Icon::new(IconName::X))
                    .hint(t("agents.close"))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_agents(cx))),
            );
        let now = jiff::Timestamp::now().as_second();
        let agents = self.settings.tools.agents.clone();
        let cards = self.agents.cards.iter().enumerate().map(|(ix, card)| {
            let status = self.agent_status(&card.path, cx);
            Self::render_card(ix, card, status, &agents, now, cx)
        });
        let hint = (self.agents.cards.len() <= 1 && !self.agents.loading).then(|| {
            div()
                .px_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(t("agents.empty"))
        });
        v_flex()
            .size_full()
            .child(header)
            .child(
                div()
                    .id("agents-cards")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        h_flex()
                            .flex_wrap()
                            .items_start()
                            .gap_3()
                            .p_3()
                            .children(cards),
                    )
                    .children(hint),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_lines, reason = "vista declarativa")]
    fn render_card(
        ix: usize,
        card: &WorktreeCard,
        status: AgentStatus,
        agents: &[freekraken_settings::AgentTool],
        now: i64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let muted = |text: String| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let badge = status_badge(status, &theme);
        let branch_line = match (&card.branch, &card.base) {
            (Some(branch), Some(base)) if !card.is_main => {
                t_with("agents.branch_base", &[("branch", branch), ("base", base)])
            }
            (Some(branch), _) => branch.clone(),
            (None, _) => t("agents.detached"),
        };
        let changes = card.changes.as_ref().map(|c| {
            if c.is_clean() {
                t("agents.clean")
            } else {
                t_count("agents.changes", c.total() as usize, &[])
            }
        });
        let commit = card.last_commit.as_ref().map(|c| {
            format!(
                "{} · {}",
                c.summary,
                freekraken_graph_view::format::time_label(c.author.time, now)
            )
        });
        let ahead = card.ahead_behind.map(|(ahead, behind)| {
            t_with(
                "agents.ahead_behind",
                &[
                    ("ahead", &ahead.to_string()),
                    ("behind", &behind.to_string()),
                    ("base", card.base.as_deref().unwrap_or_default()),
                ],
            )
        });
        let path = card.path.clone();
        let task = card.title();
        let is_task = card.is_task();
        let can_discard = !card.is_main && card.branch.is_some();
        let open = {
            let path = path.clone();
            Button::new(("card-open", ix))
                .xsmall()
                .icon(Icon::new(IconName::FolderOpen))
                .label(t("agents.open"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_worktree(&path, None, window, cx);
                }))
        };
        let launch = agents.iter().enumerate().map(|(agent, tool)| {
            let path = path.clone();
            let task = task.clone();
            Button::new(SharedString::from(format!("card-agent-{ix}-{agent}")))
                .xsmall()
                .icon(Icon::new(IconName::Bot))
                .label(tool.name.clone())
                .hint(t_with("agents.launch", &[("agent", &tool.name)]))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_worktree(&path, Some((agent, task.clone())), window, cx);
                }))
        });
        let review = {
            let path = path.clone();
            Button::new(("card-review", ix))
                .xsmall()
                .icon(Icon::new(IconName::GitCompare))
                .label(t("agents.review"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.review_task(&path, window, cx);
                }))
        };
        let merge = {
            let path = path.clone();
            Button::new(("card-merge", ix))
                .xsmall()
                .icon(Icon::new(IconName::GitMerge))
                .label(t("agents.merge"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.ask_merge_task(&path, window, cx);
                }))
        };
        let discard_path = path.clone();
        let discard = Button::new(("card-discard", ix))
            .xsmall()
            .ghost()
            .icon(Icon::new(IconName::Trash))
            .hint(t("agents.discard"))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.ask_discard_task(&discard_path, window, cx);
            }));
        v_flex()
            .id(("agent-card", ix))
            .w(px(340.))
            .p_3()
            .gap_1()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(
                if matches!(status, AgentStatus::Running | AgentStatus::Detected) {
                    theme.success
                } else {
                    theme.border
                },
            )
            .bg(theme.secondary)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Icon::new(if card.is_main {
                            IconName::Folder
                        } else {
                            IconName::FolderGit2
                        })
                        .small(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(task.clone()),
                    )
                    .when(card.is_main, |this| this.child(muted(t("agents.main"))))
                    .children(badge.map(|(text, color)| {
                        h_flex()
                            .gap_1()
                            .text_xs()
                            .text_color(color)
                            .child(Icon::new(IconName::Bot).xsmall())
                            .child(text)
                    })),
            )
            .child(
                h_flex()
                    .gap_1()
                    .text_xs()
                    .child(Icon::new(IconName::GitBranch).xsmall())
                    .child(div().truncate().child(branch_line)),
            )
            .child(muted(card.path.display().to_string()))
            .children(changes.map(&muted))
            .children(commit.map(|c| muted(c).truncate()))
            .children(ahead.map(&muted))
            .children(card.error.clone().map(|err| {
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .whitespace_normal()
                    .child(err)
            }))
            .child(
                h_flex()
                    .pt_1()
                    .gap_1()
                    .flex_wrap()
                    .child(open)
                    .when(!card.is_main, |this| this.children(launch))
                    .when(is_task, |this| this.child(review).child(merge))
                    .when(can_discard, |this| this.child(discard)),
            )
    }
}

impl Workspace {
    /// Sección «Agentes» del panel izquierdo: las tarjetas en pequeño (una
    /// fila por worktree con su estado), con abrir, revisar y fusionar.
    pub(crate) fn left_agents_section(
        &self,
        filter: &str,
        rows: &mut crate::left_sections::PanelRows,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = self
            .active_tab()
            .and_then(|tab| tab.repo.read(cx).snapshot().cloned())
        else {
            return;
        };
        if snapshot.refs.worktrees.len() < 2 {
            return;
        }
        // Tarjetas de otro repo (aún no se releyeron tras cambiar de pestaña).
        let active = snapshot.info.workdir.as_deref().map(normalize);
        let current = active
            .as_ref()
            .is_some_and(|path| self.agents.cards.iter().any(|c| &c.path == path));
        let needle = filter.trim().to_lowercase();
        let cards: Vec<&WorktreeCard> = if current {
            self.agents
                .cards
                .iter()
                .filter(|c| {
                    needle.is_empty()
                        || c.title().to_lowercase().contains(&needle)
                        || c.branch
                            .as_deref()
                            .is_some_and(|b| b.to_lowercase().contains(&needle))
                })
                .collect()
        } else {
            Vec::new()
        };
        if !needle.is_empty() && cards.is_empty() {
            return;
        }
        let (expanded, header) =
            self.section_header("agents", "left.agents", snapshot.refs.worktrees.len(), cx);
        rows.header("agents", header);
        if !expanded {
            return;
        }
        let theme = cx.theme().clone();
        if !current {
            rows.push(
                div()
                    .px_6()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t("agents.loading"))
                    .into_any_element(),
            );
            return;
        }
        for (ix, card) in cards.into_iter().enumerate() {
            rows.push(self.left_agent_row(ix, card, &theme, cx));
        }
    }

    fn left_agent_row(
        &self,
        ix: usize,
        card: &WorktreeCard,
        theme: &gpui::component::Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let status = self.agent_status(&card.path, cx);
        let badge = status_badge(status, theme);
        let title = card.title();
        let mut detail: Vec<String> = Vec::new();
        if let Some(branch) = &card.branch {
            detail.push(branch.clone());
        }
        if let Some(changes) = card.changes.as_ref().filter(|c| !c.is_clean()) {
            detail.push(t_count("agents.changes", changes.total() as usize, &[]));
        }
        if let Some((ahead, behind)) = card.ahead_behind.filter(|ab| *ab != (0, 0)) {
            detail.push(format!("↑{ahead} ↓{behind}"));
        }
        if let Some(name) = self.detected_agent(&card.path) {
            detail.push(name.to_owned());
        }
        let group = SharedString::from(format!("left-agent-{ix}"));
        let open = card.path.clone();
        let review = card.path.clone();
        let merge = card.path.clone();
        let is_task = card.is_task();
        h_flex()
            .id(("left-agent", ix))
            .group(group.clone())
            .min_h(px(24.))
            .pl(px(20.))
            .pr_2()
            .py_0p5()
            .gap_1p5()
            .text_sm()
            .cursor_pointer()
            .hover(|s| s.bg(theme.list_hover))
            .child(
                Icon::new(if card.is_main {
                    IconName::Folder
                } else {
                    IconName::Bot
                })
                .xsmall()
                .text_color(match status {
                    AgentStatus::Running | AgentStatus::Detected => theme.success,
                    _ => theme.muted_foreground,
                }),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(title))
                    .when(!detail.is_empty(), |this| {
                        this.child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(detail.join(" · ")),
                        )
                    }),
            )
            .children(badge.map(|(text, color)| {
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(color)
                    .child(text)
            }))
            .when(is_task, |this| {
                this.child(
                    h_flex()
                        .invisible()
                        .group_hover(group.clone(), gpui::Styled::visible)
                        .child(
                            Button::new(("left-agent-review", ix))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::GitCompare))
                                .hint(t("agents.review"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.review_task(&review, window, cx);
                                })),
                        )
                        .child(
                            Button::new(("left-agent-merge", ix))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::GitMerge))
                                .hint(t("agents.merge"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.ask_merge_task(&merge, window, cx);
                                })),
                        ),
                )
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_worktree(&open, None, window, cx);
            }))
            .into_any_element()
    }
}

/// Texto y color de la insignia del agente de una tarjeta.
fn status_badge(
    status: AgentStatus,
    theme: &gpui::component::Theme,
) -> Option<(String, gpui::Hsla)> {
    match status {
        AgentStatus::Running => Some((t("agents.running"), theme.success)),
        AgentStatus::Detected => Some((t("agents.detected"), theme.success)),
        AgentStatus::Exited => Some((t("agents.exited"), theme.muted_foreground)),
        AgentStatus::None => None,
    }
}

/// Carpeta Git de un worktree: `.git` si es una carpeta, o la que indica
/// el archivo `.git` de un worktree enlazado (`gitdir: …`).
fn worktree_git_dir(path: &Path) -> Option<PathBuf> {
    let dot_git = path.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let dir = PathBuf::from(text.strip_prefix("gitdir:")?.trim());
    Some(if dir.is_absolute() {
        dir
    } else {
        path.join(dir)
    })
}

/// Normaliza una carpeta que quizá aún no existe: la carpeta que la
/// contiene y el nombre.
fn normalize_new(path: &Path) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => normalize(parent).join(name),
        _ => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_git_dir_of_linked_worktrees() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        std::fs::create_dir_all(main.join(".git")).unwrap();
        assert_eq!(worktree_git_dir(&main), Some(main.join(".git")));
        let linked = dir.path().join("linked");
        std::fs::create_dir_all(&linked).unwrap();
        let target = dir.path().join("r/.git/worktrees/linked");
        std::fs::write(
            linked.join(".git"),
            format!("gitdir: {}\n", target.display()),
        )
        .unwrap();
        assert_eq!(worktree_git_dir(&linked), Some(target));
        std::fs::write(linked.join(".git"), "gitdir: ../main/.git/worktrees/l\n").unwrap();
        assert_eq!(
            worktree_git_dir(&linked),
            Some(linked.join("../main/.git/worktrees/l"))
        );
        assert_eq!(worktree_git_dir(&dir.path().join("nada")), None);
        assert_eq!(
            normalize_new(&main.join("nueva")),
            normalize(&main).join("nueva")
        );
    }
}

//! Plugins en la ventana: arranque del gestor, eventos que mandan los
//! plugins, comandos en la paleta y los menús, hooks del ciclo de vida,
//! proveedores del mensaje de commit, columnas del grafo y acciones de diff.
//!
//! El gestor y los hilos viven en `freekraken-plugins` (sin GPUI); aquí solo
//! se traduce entre lo que piden los plugins y las operaciones de la app,
//! que pasan por `Repository::run` como cualquier otra (con su deshacer).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use freekraken_diff_view::{DiffTarget, ExtraAction};
use freekraken_git::{Oid, WipSide};
use freekraken_i18n::{t, t_with};
use freekraken_plugins::{
    Call, CallContext, ColumnCommit, CommandContext, Hook, Index, Level, Limits, PluginEvent,
    PluginManager, RegistryClient, Reply, RepoOp, RuntimeConfig, Target,
};
use freekraken_repo_state::{GraphItem, LocalChanges, OpOutcome, Operation, Repository};
use freekraken_settings::Settings;
use freekraken_telemetry::ACTIVITY_TARGET;
use gpui::component::WindowExt as _;
use gpui::component::notification::Notification;
use gpui::{AppContext as _, Context, Entity, EntityId, SharedString, Window};
use serde_json::json;

use crate::Workspace;
use crate::ref_menu::{MenuAction, RefMenu};

/// Commits por llamada al pedir las columnas de los plugins. Se piden
/// todos los commits cargados en el grafo, por lotes y uno tras otro (la
/// cola de cada plugin es corta y cada llamada tiene su límite de tiempo).
const COLUMN_BATCH: usize = 300;

/// Celdas de las columnas de plugins ya calculadas para un repo. Una celda
/// depende solo del commit, así que con cada foto nueva se piden solo los
/// commits que faltan.
#[derive(Default)]
struct ColumnCache {
    /// Generación de los plugins de estas celdas.
    generation: u64,
    /// Celdas por columna (`plugin`, `id`).
    cells: HashMap<(String, String), HashMap<Oid, SharedString>>,
    /// Commits ya pedidos (tengan celda o no).
    asked: std::collections::HashSet<Oid>,
    running: bool,
    /// Llegó otra foto mientras se pedían.
    again: bool,
}

/// Estado de los plugins en el workspace.
#[derive(Default)]
pub(crate) struct PluginsState {
    /// `None` si la app no carga plugins (tests) o aún no arrancó.
    pub(crate) manager: Option<PluginManager>,
    /// Índice del registro verificado (para el gestor).
    pub(crate) index: Option<Index>,
    /// Por qué no se pudo leer el registro.
    pub(crate) registry_error: Option<String>,
    /// Hay una descarga del índice en curso.
    pub(crate) refreshing: bool,
    /// Rama de cada repo abierto la última vez (para `branch_changed`).
    heads: HashMap<EntityId, Option<String>>,
    /// Columnas calculadas por repo.
    columns: HashMap<EntityId, ColumnCache>,
    /// Sube cada vez que cambian los plugins (activar, ajustes, instalar…):
    /// las celdas calculadas antes dejan de valer.
    generation: u64,
    /// Panel de un plugin acoplado en la columna derecha.
    pub(crate) docked: Option<Entity<crate::plugin_panel::PluginPanel>>,
    /// Hay una recarga por cambio de preferencias en un hilo de fondo.
    rescanning: bool,
    /// Las preferencias volvieron a cambiar mientras tanto.
    rescan_again: bool,
}

/// Qué hace una entrada de los plugins en la paleta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PluginAction {
    Command { plugin: String, id: String },
    Panel { plugin: String, id: String },
    CommitMessage { plugin: String },
    OpenManager,
}

/// Separa el plugin y la acción en el id de los botones de diff.
const DIFF_ACTION_SEPARATOR: char = '\u{1f}';

/// De dónde sale el archivo de un menú contextual (para su diff).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileOrigin {
    Wip(WipSide),
    /// Archivo de un commit (o de una comparación con `base`).
    Commit {
        commit: Oid,
        base: Option<Oid>,
    },
}

/// Configuración del runtime a partir de las preferencias.
fn runtime_config(settings: &Settings, plugins_dir: PathBuf) -> RuntimeConfig {
    let mut config = RuntimeConfig::new(plugins_dir);
    config.enabled = settings.plugins.enabled;
    config.safe_mode = settings.plugins.safe_mode;
    config.limits = limits(settings);
    config.locale = freekraken_i18n::locale();
    config
}

fn limits(settings: &Settings) -> Limits {
    Limits {
        call_timeout: std::time::Duration::from_millis(u64::from(
            settings.plugins.time_limit_ms.max(100),
        )),
        memory: (settings.plugins.memory_limit_mb.max(8) as usize).saturating_mul(1024 * 1024),
        ..Limits::default()
    }
}

/// Traduce lo que pide un plugin a una operación de la app.
fn operation(op: RepoOp) -> Operation {
    match op {
        RepoOp::CreateBranch {
            name,
            start,
            checkout,
        } => Operation::CreateBranch {
            name,
            start,
            checkout,
        },
        RepoOp::Checkout { branch } => Operation::Checkout {
            target: branch,
            detach: false,
            changes: LocalChanges::Keep,
        },
        RepoOp::CreateTag {
            name,
            target,
            message,
        } => Operation::CreateTag {
            name,
            target,
            message,
        },
        RepoOp::Stage { paths } => Operation::Stage(paths.into_iter().map(PathBuf::from).collect()),
        RepoOp::Unstage { paths } => {
            Operation::Unstage(paths.into_iter().map(PathBuf::from).collect())
        }
        RepoOp::Fetch { remote } => Operation::Fetch { remote },
        RepoOp::Stash { message } => Operation::StashPush {
            message,
            include_untracked: true,
            paths: Vec::new(),
        },
    }
}

/// Pinta en el grafo las columnas con las celdas calculadas hasta ahora.
fn show_columns(
    graph: &Entity<freekraken_graph_view::GraphView>,
    columns: &[freekraken_plugins::Contribution],
    cache: &ColumnCache,
    cx: &mut gpui::App,
) {
    let extra = columns
        .iter()
        .map(|column| freekraken_graph_view::ExtraColumn {
            title: column.title.clone().into(),
            width: f32::from(u16::try_from(column.width).unwrap_or(u16::MAX)),
            cells: Arc::new(
                cache
                    .cells
                    .get(&(column.plugin.clone(), column.id.clone()))
                    .cloned()
                    .unwrap_or_default(),
            ),
        })
        .collect();
    graph.update(cx, |graph, cx| graph.set_extra_columns(extra, cx));
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

impl Workspace {
    /// Carga los plugins instalados y escucha sus eventos. Después lee en
    /// segundo plano la lista de bloqueo y el índice del registro.
    ///
    /// Leer el estado, comprobar la firma y los hashes de cada plugin del
    /// registro y arrancar sus hilos se hace fuera del hilo de la UI: la
    /// ventana se abre sin esperar, y los plugins aparecen al terminar.
    pub(crate) fn start_plugins(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.services.load_plugins {
            return;
        }
        let mut config = runtime_config(&self.settings, self.services.paths.plugins_dir());
        config.synchronous = self.services.synchronous_plugins;
        let task = cx.background_spawn(async move {
            let (mut manager, events) = PluginManager::new(config);
            manager.scan();
            (manager, events)
        });
        cx.spawn_in(window, async move |this, cx| {
            use futures::StreamExt as _;
            let (manager, mut events) = task.await;
            let loaded = this.update(cx, |this, cx| {
                this.plugins.manager = Some(manager);
                // Las preferencias pudieron cambiar mientras se cargaban.
                let settings = this.settings.clone();
                this.plugins_settings_changed(&settings, cx);
                this.refresh_plugin_registry(cx);
                this.sync_plugin_diff_actions(cx);
                // Pestañas abiertas mientras tanto: «repo abierto» y columnas.
                let repos: Vec<Entity<Repository>> =
                    this.tabs.iter().map(|tab| tab.repo.clone()).collect();
                for repo in &repos {
                    this.plugins_on_snapshot(repo, cx);
                }
                cx.notify();
            });
            if loaded.is_err() {
                return;
            }
            while let Some(event) = events.next().await {
                let handled = this.update_in(cx, |this, window, cx| {
                    this.on_plugin_event(event, window, cx);
                });
                if handled.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Descarga y verifica la lista de bloqueo y el índice del registro.
    pub(crate) fn refresh_plugin_registry(&mut self, cx: &mut Context<Self>) {
        let Some(manager) = &self.plugins.manager else {
            return;
        };
        if self.plugins.refreshing {
            return;
        }
        self.plugins.refreshing = true;
        let (index_serial, blocklist_serial) = manager.serials();
        let location = self.settings.plugins.registry.clone();
        let max_age = self.settings.plugins.registry_max_age_days;
        let task = cx.background_executor().spawn(async move {
            let client = RegistryClient::for_location(location.as_deref(), max_age)?;
            let blocklist = client.fetch_blocklist(blocklist_serial);
            let index = client.fetch_index(index_serial)?;
            Ok::<_, freekraken_plugins::PluginError>((blocklist, index))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.plugins.refreshing = false;
                let Some(manager) = &mut this.plugins.manager else {
                    return;
                };
                match result {
                    Ok((blocklist, (index, file))) => {
                        match blocklist {
                            Ok((blocklist, file)) => {
                                for name in manager.apply_blocklist(blocklist, Some(&file)) {
                                    tracing::warn!(
                                        target: ACTIVITY_TARGET,
                                        "{}",
                                        t_with("plugins.blocked_now", &[("plugin", &name)])
                                    );
                                }
                            }
                            Err(err) => tracing::warn!(%err, "lista de bloqueo no disponible"),
                        }
                        manager.index_accepted(&file);
                        this.plugins.index = Some(index);
                        this.plugins.registry_error = None;
                    }
                    Err(err) => {
                        tracing::warn!(%err, "registro de plugins no disponible");
                        this.plugins.registry_error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Las preferencias cambiaron: límites, modo seguro, idioma. Si eso
    /// obliga a recargar los plugins, se leen y comprueban en un hilo de
    /// fondo (firmas y hashes de los del registro) y al volver se arrancan;
    /// mientras tanto siguen los de antes.
    pub(crate) fn plugins_settings_changed(&mut self, settings: &Settings, cx: &mut Context<Self>) {
        if self.plugins.rescanning {
            self.plugins.rescan_again = true;
            return;
        }
        let Some(rescan) = self.plugins.manager.as_ref().and_then(|manager| {
            manager.rescan(
                settings.plugins.enabled,
                settings.plugins.safe_mode,
                limits(settings),
                &freekraken_i18n::locale(),
            )
        }) else {
            return;
        };
        self.plugins.rescanning = true;
        let task = cx.background_spawn(async move { rescan.run() });
        cx.spawn(async move |this, cx| {
            let scanned = task.await;
            let _ = this.update(cx, |this, cx| {
                this.plugins.rescanning = false;
                let applied = this
                    .plugins
                    .manager
                    .as_mut()
                    .is_some_and(|manager| manager.apply_rescan(scanned));
                if applied {
                    this.plugins_changed(cx);
                    cx.notify();
                }
                // Si se instaló o desinstaló algo mientras tanto, o las
                // preferencias cambiaron otra vez, se lee de nuevo.
                if !applied || std::mem::take(&mut this.plugins.rescan_again) {
                    let settings = this.settings.clone();
                    this.plugins_settings_changed(&settings, cx);
                }
            });
        })
        .detach();
    }

    /// Los plugins cambiaron (se activó, desactivó, instaló o configuró
    /// alguno): las columnas se calculan de nuevo.
    pub(crate) fn plugins_changed(&mut self, cx: &mut Context<Self>) {
        self.plugins.generation += 1;
        self.sync_plugin_diff_actions(cx);
        // El panel acoplado se cierra si su plugin ya no lo ofrece.
        if let Some(docked) = &self.plugins.docked {
            let (plugin, id) = docked.read(cx).key();
            let offered = self
                .plugins
                .manager
                .as_ref()
                .is_some_and(|m| m.panels().iter().any(|c| c.plugin == plugin && c.id == id));
            if !offered {
                self.plugins.docked = None;
            }
        }
        let repos: Vec<Entity<Repository>> = self.tabs.iter().map(|tab| tab.repo.clone()).collect();
        for repo in &repos {
            self.refresh_plugin_columns(repo, cx);
        }
    }

    /// Contexto de una llamada: el repo de la pestaña activa.
    pub(crate) fn plugin_context(&self, cx: &gpui::App) -> CallContext {
        CallContext {
            repo: self
                .active_tab()
                .map(|tab| tab.repo.read(cx).path().to_path_buf()),
        }
    }

    /// Llama a un plugin y pasa la respuesta a `then`. Los fallos se avisan
    /// (el gestor desactiva el plugin y llega su evento).
    pub(crate) fn call_plugin(
        &mut self,
        plugin: &str,
        call: Call,
        ctx: CallContext,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Reply, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(manager) = &self.plugins.manager else {
            return;
        };
        let rx = match manager.call(plugin, call, ctx) {
            Ok(rx) => rx,
            Err(err) => {
                let message = t_with(
                    "plugins.call_failed",
                    &[("plugin", plugin), ("error", &err.to_string())],
                );
                crate::view::notify_error(window, message, cx);
                return;
            }
        };
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(reply)) = rx.await {
                let _ = this.update_in(cx, |this, window, cx| then(this, reply, window, cx));
            }
        })
        .detach();
    }

    /// Atiende lo que manda un plugin.
    fn on_plugin_event(&mut self, event: PluginEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            PluginEvent::Notify {
                plugin,
                level,
                message,
            } => {
                let text = format!("{plugin}: {message}");
                if window.root::<gpui::base::Root>().flatten().is_some() {
                    let notification = match level {
                        Level::Info => Notification::info(text),
                        Level::Warning => Notification::warning(text),
                        Level::Error => Notification::error(text),
                    };
                    window.push_notification(notification, cx);
                }
            }
            PluginEvent::Operation { plugin, repo, op } => {
                let Some(tab) = self
                    .tabs
                    .iter()
                    .find(|tab| tab.repo.read(cx).path() == repo)
                else {
                    return;
                };
                let op = operation(op);
                tracing::info!(
                    target: ACTIVITY_TARGET,
                    "{}",
                    t_with(
                        "plugins.operation",
                        &[("plugin", &plugin), ("operation", &op.label())]
                    )
                );
                tab.repo.update(cx, |repo, cx| repo.run(op, cx));
            }
            PluginEvent::OpenPanel { plugin, panel } => {
                self.open_plugin_panel(&plugin, panel, window, cx);
            }
            PluginEvent::SetCommitMessage { message, .. } => {
                if let Some(tab) = self.active_tab() {
                    let (summary, body) = freekraken_git::split_message(&message);
                    tab.commit.set_message(summary, body.trim(), window, cx);
                }
            }
            PluginEvent::Failed { plugin, reason } => {
                let event = PluginEvent::Failed {
                    plugin: plugin.clone(),
                    reason: reason.clone(),
                };
                if let Some(manager) = &mut self.plugins.manager {
                    manager.handle_event(&event);
                }
                let message = t_with(
                    "plugins.failed",
                    &[("plugin", &plugin), ("reason", &reason)],
                );
                tracing::warn!(target: ACTIVITY_TARGET, "{message}");
                if window.root::<gpui::base::Root>().flatten().is_some() {
                    window.push_notification(Notification::warning(message), cx);
                }
                cx.notify();
            }
        }
    }

    // ── Hooks ──────────────────────────────────────────────────────────────

    /// Avisa de `hook` sin esperar respuesta.
    fn broadcast_hook(
        &self,
        hook: Hook,
        data: &serde_json::Value,
        repo: &Entity<Repository>,
        cx: &gpui::App,
    ) {
        if let Some(manager) = &self.plugins.manager {
            let ctx = CallContext {
                repo: Some(repo.read(cx).path().to_path_buf()),
            };
            // Las respuestas no importan: los fallos llegan como eventos.
            drop(manager.broadcast(hook, data, &ctx));
        }
    }

    /// Nueva instantánea de un repo: la primera es «repo abierto»; si cambia
    /// la rama, «cambio de rama». También se piden las columnas del grafo.
    pub(crate) fn plugins_on_snapshot(
        &mut self,
        repo: &Entity<Repository>,
        cx: &mut Context<Self>,
    ) {
        if self.plugins.manager.is_none() {
            return;
        }
        let Some(snapshot) = repo.read(cx).snapshot().cloned() else {
            return;
        };
        let branch = snapshot.refs.head.branch_name().map(str::to_owned);
        match self.plugins.heads.insert(repo.entity_id(), branch.clone()) {
            None => {
                let data = json!({ "branch": branch });
                self.broadcast_hook(Hook::RepoOpened, &data, repo, cx);
            }
            Some(previous) if previous != branch => {
                let data = json!({ "from": previous, "to": branch });
                self.broadcast_hook(Hook::BranchChanged, &data, repo, cx);
            }
            Some(_) => {}
        }
        self.refresh_plugin_columns(repo, cx);
    }

    /// Una operación terminó bien: commit, fetch (o pull) y push.
    pub(crate) fn plugins_on_operation(
        &self,
        repo: &Entity<Repository>,
        outcome: &OpOutcome,
        cx: &gpui::App,
    ) {
        if outcome.result.is_err() {
            return;
        }
        let hook = match outcome.kind {
            "commit" => Hook::AfterCommit,
            "fetch" | "pull" => Hook::Fetch,
            "push" => Hook::Push,
            _ => return,
        };
        let data = json!({ "operation": outcome.kind });
        self.broadcast_hook(hook, &data, repo, cx);
    }

    /// Commit que primero pregunta a los plugins con `before_commit`: si
    /// alguno lo veta se avisa con su motivo y no se hace.
    pub(crate) fn commit_through_plugins(
        &mut self,
        options: freekraken_repo_state::CommitOptions,
        stage_all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.clone();
        let receivers = match &self.plugins.manager {
            Some(manager) if !manager.subscribers(Hook::BeforeCommit).is_empty() => {
                let working = repo
                    .read(cx)
                    .snapshot()
                    .map_or_default(|s| s.working.clone());
                let staged: Vec<String> =
                    working.staged.iter().map(|f| path_text(&f.path)).collect();
                let data = json!({
                    "message": options.message,
                    "amend": options.amend,
                    "staged": staged,
                });
                let ctx = CallContext {
                    repo: Some(repo.read(cx).path().to_path_buf()),
                };
                manager.broadcast(Hook::BeforeCommit, &data, &ctx)
            }
            _ => Vec::new(),
        };
        let commit = move |repo: &Entity<Repository>, cx: &mut gpui::App| {
            repo.update(cx, |repo, cx| {
                if stage_all {
                    repo.run(Operation::StageAll, cx);
                }
                repo.run(Operation::Commit(options), cx);
            });
        };
        if receivers.is_empty() {
            commit(&repo, cx);
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let mut veto = None;
            for (plugin, rx) in receivers {
                // Un plugin que falla o no responde no bloquea el commit.
                if let Ok(Ok(Reply::Veto(Some(reason)))) = rx.await {
                    veto = Some((plugin, reason));
                    break;
                }
            }
            let _ = this.update_in(cx, |_, window, cx| match veto {
                Some((plugin, reason)) => {
                    let message = t_with(
                        "plugins.commit_vetoed",
                        &[("plugin", &plugin), ("reason", &reason)],
                    );
                    crate::view::notify_error(window, message, cx);
                }
                None => commit(&repo, cx),
            });
        })
        .detach();
    }

    // ── Columnas del grafo ─────────────────────────────────────────────────

    /// Pide a los plugins el texto de sus columnas para los commits cargados
    /// que aún no lo tienen, por lotes y en segundo plano.
    #[allow(
        clippy::too_many_lines,
        reason = "preparar los lotes, pedirlos y guardar la caché van juntos"
    )]
    fn refresh_plugin_columns(&mut self, repo: &Entity<Repository>, cx: &mut Context<Self>) {
        let Some(manager) = &self.plugins.manager else {
            return;
        };
        let Some(tab) = self.tabs.iter().find(|tab| tab.repo == *repo) else {
            return;
        };
        let graph = tab.graph.clone();
        let columns = manager.columns();
        let id = repo.entity_id();
        if columns.is_empty() {
            self.plugins.columns.remove(&id);
            graph.update(cx, |graph, cx| graph.set_extra_columns(Vec::new(), cx));
            return;
        }
        let Some(snapshot) = repo.read(cx).snapshot().cloned() else {
            return;
        };
        let generation = self.plugins.generation;
        let cache = self.plugins.columns.entry(id).or_default();
        if cache.generation != generation {
            // Un cálculo en curso de la generación vieja sigue marcado: al
            // terminar ve el cambio y vuelve a empezar.
            *cache = ColumnCache {
                generation,
                running: cache.running,
                ..ColumnCache::default()
            };
        }
        if cache.running {
            cache.again = true;
            return;
        }
        let missing: Vec<ColumnCommit> = snapshot
            .items
            .iter()
            .filter_map(|item| match item {
                GraphItem::Commit(c) if !cache.asked.contains(&c.oid) => Some(ColumnCommit {
                    oid: c.oid.to_hex(),
                    summary: c.summary.clone(),
                    author: c.author.name.clone(),
                }),
                _ => None,
            })
            .collect();
        show_columns(&graph, &columns, cache, cx);
        if missing.is_empty() {
            return;
        }
        cache.running = true;
        let ctx = CallContext {
            repo: Some(repo.read(cx).path().to_path_buf()),
        };
        let repo = repo.clone();
        cx.spawn(async move |this, cx| {
            for batch in missing.chunks(COLUMN_BATCH) {
                for column in &columns {
                    let call = Call::Column {
                        id: column.id.clone(),
                        commits: batch.to_vec(),
                    };
                    let rx = this.update(cx, |this, _| {
                        let manager = this.plugins.manager.as_ref()?;
                        manager.call(&column.plugin, call, ctx.clone()).ok()
                    });
                    let Ok(rx) = rx else { return };
                    let cells: HashMap<Oid, SharedString> = match rx {
                        Some(rx) => match rx.await {
                            Ok(Ok(Reply::Cells(cells))) => cells
                                .into_iter()
                                .filter_map(|(oid, text)| {
                                    Some((oid.parse::<Oid>().ok()?, SharedString::from(text)))
                                })
                                .collect(),
                            _ => HashMap::new(),
                        },
                        None => HashMap::new(),
                    };
                    let alive = this.update(cx, |this, _| {
                        let Some(cache) = this.plugins.columns.get_mut(&id) else {
                            return;
                        };
                        if cache.generation == generation {
                            cache
                                .cells
                                .entry((column.plugin.clone(), column.id.clone()))
                                .or_default()
                                .extend(cells);
                        }
                    });
                    if alive.is_err() {
                        return;
                    }
                }
                // Cada lote se ve en cuanto llega.
                let alive = this.update(cx, |this, cx| {
                    let Some(cache) = this.plugins.columns.get_mut(&id) else {
                        return false;
                    };
                    if cache.generation != generation {
                        return false;
                    }
                    cache
                        .asked
                        .extend(batch.iter().filter_map(|c| c.oid.parse::<Oid>().ok()));
                    show_columns(&graph, &columns, cache, cx);
                    true
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
            let _ = this.update(cx, |this, cx| {
                let again = this.plugins.columns.get_mut(&id).is_some_and(|cache| {
                    cache.running = false;
                    std::mem::take(&mut cache.again) || cache.generation != generation
                });
                if again {
                    this.refresh_plugin_columns(&repo, cx);
                }
            });
        })
        .detach();
    }

    // ── Paleta ─────────────────────────────────────────────────────────────

    /// Entradas de los plugins para la paleta: `(texto, detalle, acción)`.
    pub(crate) fn plugin_palette_entries(&self) -> Vec<(String, String, PluginAction)> {
        let Some(manager) = &self.plugins.manager else {
            return Vec::new();
        };
        let mut entries = vec![(
            t("plugins.palette_entry"),
            String::new(),
            PluginAction::OpenManager,
        )];
        let detail = |plugin: &str| t_with("plugins.kind_plugin", &[("plugin", plugin)]);
        for c in manager.commands(CommandContext::Palette) {
            entries.push((
                c.title,
                detail(&c.plugin),
                PluginAction::Command {
                    plugin: c.plugin,
                    id: c.id,
                },
            ));
        }
        for c in manager.panels() {
            entries.push((
                c.title,
                detail(&c.plugin),
                PluginAction::Panel {
                    plugin: c.plugin,
                    id: c.id,
                },
            ));
        }
        if self.active_tab().is_some() {
            for c in manager.commit_message_providers() {
                entries.push((
                    t_with("plugins.commit_message_entry", &[("title", &c.title)]),
                    detail(&c.plugin),
                    PluginAction::CommitMessage { plugin: c.plugin },
                ));
            }
        }
        entries
    }

    /// Botones de los proveedores del mensaje de commit para la cabecera de
    /// la caja de commit (uno por plugin, con su título de ayuda).
    pub(crate) fn plugin_message_buttons(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        use freekraken_ui::ButtonHint as _;
        use gpui::IntoElement as _;
        use gpui::component::button::{Button, ButtonVariants as _};
        use gpui::component::{Icon, Sizable as _};

        let Some(manager) = &self.plugins.manager else {
            return Vec::new();
        };
        manager
            .commit_message_providers()
            .into_iter()
            .enumerate()
            .map(|(ix, c)| {
                let plugin = c.plugin.clone();
                Button::new(("wip-plugin-message", ix))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(freekraken_ui::IconName::Puzzle))
                    .hint(t_with(
                        "plugins.message_button",
                        &[("title", &c.title), ("plugin", &c.plugin)],
                    ))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.request_commit_message(&plugin, window, cx);
                    }))
                    .into_any_element()
            })
            .collect()
    }

    /// Ejecuta una entrada de los plugins de la paleta.
    pub(crate) fn run_plugin_action(
        &mut self,
        action: PluginAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            PluginAction::Command { plugin, id } => {
                self.run_plugin_command(&plugin, id, Target::Palette, window, cx);
            }
            PluginAction::Panel { plugin, id } => self.open_plugin_panel(&plugin, id, window, cx),
            PluginAction::CommitMessage { plugin } => {
                self.request_commit_message(&plugin, window, cx);
            }
            PluginAction::OpenManager => self.open_plugin_manager(window, cx),
        }
    }

    fn run_plugin_command(
        &mut self,
        plugin: &str,
        id: String,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ctx = self.plugin_context(cx);
        self.call_plugin(
            plugin,
            Call::Command { id, target },
            ctx,
            window,
            cx,
            |_, _, _, _| {},
        );
    }

    /// Pide el mensaje de commit a un plugin y lo pone en la caja del WIP.
    pub(crate) fn request_commit_message(
        &mut self,
        plugin: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let repo = tab.repo.clone();
        let working = repo
            .read(cx)
            .snapshot()
            .map_or_default(|s| s.working.clone());
        let staged: Vec<String> = working.staged.iter().map(|f| path_text(&f.path)).collect();
        let unstaged: Vec<String> = working
            .unstaged
            .iter()
            .map(|f| path_text(&f.path))
            .collect();
        let branch = repo
            .read(cx)
            .snapshot()
            .and_then(|s| s.refs.head.branch_name().map(str::to_owned));
        let data = json!({
            "message": tab.commit.message(cx),
            "staged": staged,
            "unstaged": unstaged,
            "branch": branch,
        });
        let ctx = self.plugin_context(cx);
        self.call_plugin(
            plugin,
            Call::CommitMessage { data },
            ctx,
            window,
            cx,
            move |this, reply, window, cx| {
                if let Reply::Message(Some(message)) = reply
                    && let Some(tab) = this.tabs.iter().find(|tab| tab.repo == repo)
                {
                    let (summary, body) = freekraken_git::split_message(&message);
                    tab.commit.set_message(summary, body.trim(), window, cx);
                }
            },
        );
    }

    // ── Menús contextuales ─────────────────────────────────────────────────

    /// Comandos de los plugins para el menú de una rama o un commit.
    pub(crate) fn plugin_ref_entries(&self, menu: &RefMenu) -> Vec<Option<(String, MenuAction)>> {
        let Some(manager) = &self.plugins.manager else {
            return Vec::new();
        };
        let (context, target) = match menu {
            RefMenu::Local { name, .. } => (
                CommandContext::Branch,
                Target::Branch {
                    name: name.clone(),
                    remote: None,
                },
            ),
            RefMenu::Remote { remote, name } => (
                CommandContext::Branch,
                Target::Branch {
                    name: name.clone(),
                    remote: Some(remote.clone()),
                },
            ),
            RefMenu::Commit(oid) => (CommandContext::Commit, Target::Commit { oid: oid.to_hex() }),
            _ => return Vec::new(),
        };
        let entries: Vec<_> = manager
            .commands(context)
            .into_iter()
            .map(|c| {
                let target = target.clone();
                let action: MenuAction = Rc::new(move |this, window, cx| {
                    this.run_plugin_command(&c.plugin, c.id.clone(), target.clone(), window, cx);
                });
                Some((c.title.clone(), action))
            })
            .collect();
        separated(entries)
    }

    /// Comandos de archivo y acciones de diff de los plugins.
    pub(crate) fn plugin_file_entries(
        &self,
        path: &Path,
        origin: FileOrigin,
    ) -> Vec<Option<(String, MenuAction)>> {
        let Some(manager) = &self.plugins.manager else {
            return Vec::new();
        };
        let rel = path_text(path);
        let mut entries: Vec<_> = manager
            .commands(CommandContext::File)
            .into_iter()
            .map(|c| {
                let target = Target::File { path: rel.clone() };
                let action: MenuAction = Rc::new(move |this, window, cx| {
                    this.run_plugin_command(&c.plugin, c.id.clone(), target.clone(), window, cx);
                });
                Some((c.title.clone(), action))
            })
            .collect();
        for c in manager.diff_actions() {
            let path = path.to_path_buf();
            let action: MenuAction = Rc::new(move |this, window, cx| {
                this.run_diff_action(&c.plugin, &c.id, &path, origin, window, cx);
            });
            entries.push(Some((c.title.clone(), action)));
        }
        separated(entries)
    }

    /// Acciones de diff de los plugins como botones de la barra del diff.
    /// El id une el plugin y la acción con [`DIFF_ACTION_SEPARATOR`].
    pub(crate) fn plugin_diff_buttons(&self) -> Vec<ExtraAction> {
        let Some(manager) = &self.plugins.manager else {
            return Vec::new();
        };
        manager
            .diff_actions()
            .into_iter()
            .map(|c| ExtraAction {
                id: format!("{}{DIFF_ACTION_SEPARATOR}{}", c.plugin, c.id).into(),
                title: t_with(
                    "plugins.diff_button",
                    &[("title", &c.title), ("plugin", &c.plugin)],
                )
                .into(),
            })
            .collect()
    }

    /// Pone las acciones de diff de los plugins en las vistas de diff abiertas.
    pub(crate) fn sync_plugin_diff_actions(&mut self, cx: &mut Context<Self>) {
        let actions = self.plugin_diff_buttons();
        for tab in &self.tabs {
            tab.diff
                .update(cx, |view, cx| view.set_extra_actions(actions.clone(), cx));
        }
    }

    /// Ejecuta una acción de diff pulsada en la barra de la vista de diff.
    pub(crate) fn run_diff_button(
        &mut self,
        id: &str,
        target: &DiffTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((plugin, action)) = id.split_once(DIFF_ACTION_SEPARATOR) else {
            return;
        };
        let origin = match target.wip {
            Some(side) => FileOrigin::Wip(side),
            None => FileOrigin::Commit {
                commit: target.commit,
                base: target.base,
            },
        };
        self.run_diff_action(plugin, action, &target.path, origin, window, cx);
    }

    /// Calcula el diff del archivo en segundo plano y se lo pasa al plugin.
    fn run_diff_action(
        &mut self,
        plugin: &str,
        id: &str,
        path: &Path,
        origin: FileOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let reader = tab.repo.read(cx).reader().clone();
        let file = path.to_path_buf();
        let task = cx.background_executor().spawn(async move {
            let diff = match origin {
                FileOrigin::Wip(side) => reader.wip_file_diff(&file, side, 3),
                FileOrigin::Commit {
                    commit,
                    base: Some(base),
                } => reader.compare_file_diff(base, commit, &file, 3),
                FileOrigin::Commit { commit, base: None } => {
                    reader.commit_file_diff(commit, &file, 3)
                }
            };
            diff.map(|d| d.to_patch())
        });
        let (plugin, id, rel) = (plugin.to_owned(), id.to_owned(), path_text(path));
        cx.spawn_in(window, async move |this, cx| {
            let diff = task.await;
            let _ = this.update_in(cx, |this, window, cx| match diff {
                Ok(diff) => {
                    let ctx = this.plugin_context(cx);
                    let call = Call::DiffAction {
                        id,
                        path: rel,
                        diff,
                    };
                    this.call_plugin(&plugin, call, ctx, window, cx, |_, _, _, _| {});
                }
                Err(err) => crate::view::notify_error(window, err.to_string(), cx),
            });
        })
        .detach();
    }
}

/// Antepone un separador si hay entradas.
fn separated(entries: Vec<Option<(String, MenuAction)>>) -> Vec<Option<(String, MenuAction)>> {
    if entries.is_empty() {
        return entries;
    }
    std::iter::once(None).chain(entries).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn plugin_operations_map_to_app_operations() {
        assert_eq!(
            operation(RepoOp::Checkout {
                branch: "main".into()
            }),
            Operation::Checkout {
                target: "main".into(),
                detach: false,
                changes: LocalChanges::Keep,
            }
        );
        assert_eq!(
            operation(RepoOp::Stage {
                paths: vec!["a.txt".into()]
            }),
            Operation::Stage(vec![PathBuf::from("a.txt")])
        );
        assert_eq!(
            operation(RepoOp::Stash { message: None }),
            Operation::StashPush {
                message: None,
                include_untracked: true,
                paths: Vec::new(),
            }
        );
    }

    #[test]
    fn limits_follow_the_settings() {
        let mut settings = Settings::default();
        settings.plugins.time_limit_ms = 500;
        settings.plugins.memory_limit_mb = 16;
        let limits = limits(&settings);
        assert_eq!(limits.call_timeout, std::time::Duration::from_millis(500));
        assert_eq!(limits.memory, 16 * 1024 * 1024);
    }
}

#[cfg(test)]
#[path = "plugins_tests.rs"]
mod gpui_tests;

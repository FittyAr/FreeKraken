//! Máquina Lua de un plugin: sandbox, límites de tiempo y memoria, y la
//! API `freekraken.*`. Vive siempre en el hilo del plugin.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use freekraken_git::{FileStatus, Head, LogQuery, RepoReader as _};
use freekraken_git_gix::GixRepo;
use futures::channel::mpsc::UnboundedSender;
use mlua::chunk::ChunkMode;
use mlua::{
    Function, HookTriggers, Lua, LuaOptions, LuaSerdeExt as _, MultiValue, StdLib, Table, Value,
    VmState,
};
use serde_json::json;

use crate::call::{Call, CallContext, Level, PluginEvent, Reply, RepoOp};
use crate::manifest::{Hook, MAIN_FILE, is_safe_relative};
use crate::panel::Panel;
use crate::permission::Policy;
use crate::texts::Texts;

/// Límites de cada plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Tiempo de CPU de cada llamada (sin contar la espera de red o de
    /// programas, que tienen su propio tope).
    pub call_timeout: Duration,
    /// Memoria total de la máquina Lua.
    pub memory: usize,
    /// Tope de cada petición HTTP y de cada programa externo.
    pub io_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            call_timeout: Duration::from_secs(2),
            memory: 64 * 1024 * 1024,
            io_timeout: Duration::from_secs(20),
        }
    }
}

const MAX_READ: u64 = 8 * 1024 * 1024;
const MAX_LOG: usize = 1000;
const HOOK_EVERY: u32 = 1000;
/// Destino de los logs que escriben los plugins.
const LUA_TARGET: &str = "freekraken_plugins::lua";

/// Lo que hace falta para arrancar un plugin.
#[derive(Debug, Clone)]
pub struct Setup {
    pub name: String,
    pub version: String,
    pub dir: PathBuf,
    pub policy: Policy,
    pub texts: Texts,
    pub locale: String,
    pub settings: BTreeMap<String, toml::Value>,
    pub panels: Vec<String>,
    pub limits: Limits,
    pub events: Option<UnboundedSender<PluginEvent>>,
}

/// Estado que comparten las funciones de la API.
struct Shared {
    name: String,
    dir: PathBuf,
    policy: Policy,
    texts: Texts,
    locale: String,
    panels: Vec<String>,
    limits: Limits,
    events: Option<UnboundedSender<PluginEvent>>,
    repo: RefCell<Option<PathBuf>>,
    readers: RefCell<HashMap<PathBuf, Rc<GixRepo>>>,
    deadline: Cell<Instant>,
    /// Hay una llamada del plugin en curso: solo entonces cuenta el plazo.
    /// Fuera de ella la app también toca la máquina Lua (leer el módulo,
    /// pasar los datos), y `mlua` lo hace con llamadas protegidas que
    /// disparan el gancho; con el plazo de la llamada anterior, ya vencido,
    /// cualquier plugin fallaría tras unos segundos sin uso.
    armed: Cell<bool>,
    timed_out: Cell<bool>,
}

impl Shared {
    fn send(&self, event: PluginEvent) {
        if let Some(events) = &self.events {
            let _ = events.unbounded_send(event);
        }
    }

    /// Una espera de E/S no cuenta para el límite de tiempo.
    fn pause<R>(&self, f: impl FnOnce() -> R) -> R {
        let start = Instant::now();
        let out = f();
        self.deadline.set(self.deadline.get() + start.elapsed());
        out
    }

    fn repo_root(&self) -> mlua::Result<PathBuf> {
        self.repo
            .borrow()
            .clone()
            .ok_or_else(|| mlua::Error::runtime("no hay ningún repo abierto"))
    }

    fn reader(&self) -> mlua::Result<Rc<GixRepo>> {
        self.policy.can_read_repo().map_err(mlua::Error::external)?;
        let root = self.repo_root()?;
        if let Some(reader) = self.readers.borrow().get(&root) {
            return Ok(reader.clone());
        }
        let reader = Rc::new(GixRepo::discover(&root).map_err(mlua::Error::external)?);
        self.readers.borrow_mut().insert(root, reader.clone());
        Ok(reader)
    }
}

/// Máquina Lua cargada con el `main.lua` del plugin.
pub struct Runtime {
    lua: Lua,
    module: mlua::RegistryKey,
    shared: Rc<Shared>,
}

impl std::fmt::Debug for Runtime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runtime")
            .field("plugin", &self.shared.name)
            .finish_non_exhaustive()
    }
}

impl Runtime {
    /// Crea la sandbox, carga `main.lua` y llama a `setup` si existe.
    pub fn load(setup: Setup) -> Result<Self, String> {
        let source = std::fs::read_to_string(setup.dir.join(MAIN_FILE))
            .map_err(|err| format!("{MAIN_FILE}: {err}"))?;
        Self::load_source(setup, &source)
    }

    pub fn load_source(setup: Setup, source: &str) -> Result<Self, String> {
        let shared = Rc::new(Shared {
            name: setup.name.clone(),
            dir: setup.dir.clone(),
            policy: setup.policy,
            texts: setup.texts,
            locale: setup.locale,
            panels: setup.panels,
            limits: setup.limits,
            events: setup.events,
            repo: RefCell::new(None),
            readers: RefCell::new(HashMap::new()),
            deadline: Cell::new(Instant::now() + setup.limits.call_timeout),
            armed: Cell::new(false),
            timed_out: Cell::new(false),
        });
        let lua = sandbox(&shared).map_err(|err| describe(&err))?;
        install_api(&lua, &shared, &setup.version, &setup.settings)
            .map_err(|err| describe(&err))?;
        let mut runtime = Self {
            module: lua
                .create_registry_value(Value::Nil)
                .map_err(|e| describe(&e))?,
            lua,
            shared,
        };
        let module = runtime.guarded(|lua| {
            let value: Value = lua
                .load(source)
                .set_name(format!("@{MAIN_FILE}"))
                .set_mode(ChunkMode::Text)
                .eval()?;
            match value {
                Value::Table(table) => Ok(table),
                _ => Err(mlua::Error::runtime("main.lua debe devolver una tabla")),
            }
        })?;
        runtime.module = runtime
            .lua
            .create_registry_value(module.clone())
            .map_err(|e| describe(&e))?;
        if let Ok(Value::Function(setup)) = module.get::<Value>("setup") {
            runtime.guarded(|_| setup.call::<()>(()))?;
        }
        Ok(runtime)
    }

    /// Memoria en uso de la máquina Lua.
    pub fn used_memory(&self) -> usize {
        self.lua.used_memory()
    }

    /// Ejecuta `f` con el límite de tiempo. Si el tiempo se agotó, falla
    /// aunque el plugin haya atrapado el error con `pcall`.
    fn guarded<R>(&self, f: impl FnOnce(&Lua) -> mlua::Result<R>) -> Result<R, String> {
        let limits = self.shared.limits;
        self.shared
            .deadline
            .set(Instant::now() + limits.call_timeout);
        self.shared.timed_out.set(false);
        self.shared.armed.set(true);
        let result = f(&self.lua);
        self.shared.armed.set(false);
        if self.shared.timed_out.get() {
            return Err(format!(
                "superó el tiempo límite ({} ms)",
                limits.call_timeout.as_millis()
            ));
        }
        result.map_err(|err| describe(&err))
    }

    fn module(&self) -> Result<Table, String> {
        self.lua
            .registry_value(&self.module)
            .map_err(|e| describe(&e))
    }

    /// Busca `M.<group>.<id>` (o `M.<group>` si `id` es `None`).
    fn function(&self, group: &str, id: Option<&str>) -> Result<Option<Function>, String> {
        let module = self.module()?;
        let value: Value = module.get(group).map_err(|e| describe(&e))?;
        let value = match (value, id) {
            (Value::Table(table), Some(id)) => table.get(id).map_err(|e| describe(&e))?,
            (value, None) => value,
            _ => Value::Nil,
        };
        match value {
            Value::Function(f) => Ok(Some(f)),
            Value::Nil => Ok(None),
            _ => Err(format!("{group}.{} no es una función", id.unwrap_or(""))),
        }
    }

    fn to_lua(&self, value: &serde_json::Value) -> mlua::Result<Value> {
        to_lua(&self.lua, value)
    }

    /// Ejecuta una llamada. Cualquier error (del plugin, del sandbox o de
    /// un límite) se devuelve como texto; quien llama desactiva el plugin.
    #[allow(clippy::too_many_lines, reason = "un brazo por tipo de llamada")]
    pub fn call(&self, call: &Call, ctx: &CallContext) -> Result<Reply, String> {
        self.shared.repo.replace(ctx.repo.clone());
        let repo = ctx.repo.as_ref().map(|p| p.to_string_lossy().into_owned());
        match call {
            Call::Command { id, target } => {
                let f = self
                    .function("commands", Some(id))?
                    .ok_or_else(|| format!("commands.{id} no está implementado"))?;
                let mut data = serde_json::to_value(target).unwrap_or_default();
                data["repo"] = json!(repo);
                self.guarded(|_| f.call::<()>(self.to_lua(&data)?))?;
                Ok(Reply::Done)
            }
            Call::Hook { hook, data } => {
                let Some(f) = self.function("hooks", Some(hook.as_str()))? else {
                    return Ok(if *hook == Hook::BeforeCommit {
                        Reply::Veto(None)
                    } else {
                        Reply::Done
                    });
                };
                let mut data = data.clone();
                data["repo"] = json!(repo);
                let out = self.guarded(|_| f.call::<MultiValue>(self.to_lua(&data)?))?;
                if *hook != Hook::BeforeCommit {
                    return Ok(Reply::Done);
                }
                let mut values = out.into_iter();
                Ok(match values.next() {
                    Some(Value::Boolean(false)) => Reply::Veto(Some(
                        values
                            .next()
                            .and_then(|v| v.as_string().map(mlua::LuaString::to_string_lossy))
                            .unwrap_or_else(|| format!("{} canceló el commit", self.shared.name)),
                    )),
                    _ => Reply::Veto(None),
                })
            }
            Call::CommitMessage { data } => {
                let Some(f) = self.function("commit_message", None)? else {
                    return Ok(Reply::Message(None));
                };
                let mut data = data.clone();
                data["repo"] = json!(repo);
                let out = self.guarded(|_| f.call::<Option<String>>(self.to_lua(&data)?))?;
                Ok(Reply::Message(out.filter(|m| !m.trim().is_empty())))
            }
            Call::Column { id, commits } => {
                let f = self
                    .function("columns", Some(id))?
                    .ok_or_else(|| format!("columns.{id} no está implementado"))?;
                let data = serde_json::to_value(commits).unwrap_or_default();
                let out = self.guarded(|lua| {
                    let table: Option<Table> = f.call(to_lua(lua, &data)?)?;
                    let mut cells = BTreeMap::new();
                    if let Some(table) = table {
                        for pair in table.pairs::<String, String>() {
                            let (oid, text) = pair?;
                            cells.insert(oid, text.chars().take(200).collect());
                        }
                    }
                    Ok(cells)
                })?;
                Ok(Reply::Cells(out))
            }
            Call::DiffAction { id, path, diff } => {
                let f = self
                    .function("diff_actions", Some(id))?
                    .ok_or_else(|| format!("diff_actions.{id} no está implementado"))?;
                let data = json!({ "path": path, "diff": diff, "repo": repo });
                self.guarded(|_| f.call::<()>(self.to_lua(&data)?))?;
                Ok(Reply::Done)
            }
            Call::PanelRender { id } => {
                let f = self
                    .panel_function(id, "render")?
                    .ok_or_else(|| format!("panels.{id}.render no está implementado"))?;
                let data = json!({ "repo": repo });
                let value = self.guarded(|lua| {
                    let value: Value = f.call(to_lua(lua, &data)?)?;
                    lua.from_value::<serde_json::Value>(value)
                })?;
                Ok(Reply::Panel(Some(
                    Panel::from_json(value).map_err(|e| format!("panels.{id}: {e}"))?,
                )))
            }
            Call::PanelEvent { id, event } => {
                let Some(f) = self.panel_function(id, "on_event")? else {
                    return Ok(Reply::Panel(None));
                };
                let event = serde_json::to_value(event).unwrap_or_default();
                let data = json!({ "repo": repo });
                let value = self.guarded(|lua| {
                    let value: Value = f.call((to_lua(lua, &event)?, to_lua(lua, &data)?))?;
                    match value {
                        Value::Nil => Ok(None),
                        value => lua.from_value::<serde_json::Value>(value).map(Some),
                    }
                })?;
                match value {
                    None => Ok(Reply::Panel(None)),
                    Some(value) => Ok(Reply::Panel(Some(
                        Panel::from_json(value).map_err(|e| format!("panels.{id}: {e}"))?,
                    ))),
                }
            }
        }
    }

    fn panel_function(&self, id: &str, name: &str) -> Result<Option<Function>, String> {
        let module = self.module()?;
        let panels: Option<Table> = module.get("panels").map_err(|e| describe(&e))?;
        let Some(panels) = panels else {
            return Ok(None);
        };
        let panel: Option<Table> = panels.get(id).map_err(|e| describe(&e))?;
        let Some(panel) = panel else {
            return Ok(None);
        };
        panel.get(name).map_err(|e| describe(&e))
    }

    /// Nombres de las funciones que define el módulo, para `plugin check`:
    /// `commands.x`, `hooks.y`, `commit_message`, `panels.z.render`…
    pub fn exported(&self) -> Vec<String> {
        let mut out = Vec::new();
        let Ok(module) = self.module() else {
            return out;
        };
        for pair in module.pairs::<String, Value>().flatten() {
            match pair {
                (key, Value::Function(_)) => out.push(key),
                (group, Value::Table(table)) => {
                    for (id, value) in table.pairs::<String, Value>().flatten() {
                        match value {
                            Value::Function(_) => out.push(format!("{group}.{id}")),
                            Value::Table(inner) => {
                                for (name, v) in inner.pairs::<String, Value>().flatten() {
                                    if matches!(v, Value::Function(_)) {
                                        out.push(format!("{group}.{id}.{name}"));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        out.sort();
        out
    }
}

/// Texto de un error de Lua, sin la traza completa.
fn describe(err: &mlua::Error) -> String {
    let mut err = err;
    while let mlua::Error::CallbackError { cause, .. } = err {
        err = cause;
    }
    match err {
        mlua::Error::MemoryError(_) => "superó el límite de memoria".to_owned(),
        mlua::Error::ExternalError(inner) => inner.to_string(),
        other => {
            let text = other.to_string();
            let first = text.lines().next().unwrap_or_default();
            first.chars().take(500).collect()
        }
    }
}

fn to_lua(lua: &Lua, value: &serde_json::Value) -> mlua::Result<Value> {
    lua.to_value_with(
        value,
        mlua::serde::SerializeOptions::new()
            .serialize_none_to_null(false)
            .serialize_unit_to_null(false)
            .set_array_metatable(false),
    )
}

/// Máquina Lua sin `io`, `os`, `package` ni `debug`, sin cargar código
/// desde archivos o bytecode, con límite de memoria y de tiempo.
fn sandbox(shared: &Rc<Shared>) -> mlua::Result<Lua> {
    let lua = Lua::new_with(
        StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8 | StdLib::COROUTINE,
        LuaOptions::default(),
    )?;
    lua.set_memory_limit(shared.limits.memory)?;
    let globals = lua.globals();
    for name in [
        "dofile",
        "loadfile",
        "load",
        "loadstring",
        "collectgarbage",
        "require",
    ] {
        globals.raw_set(name, Value::Nil)?;
    }
    let string: Table = globals.get("string")?;
    string.raw_set("dump", Value::Nil)?;

    // Cada N instrucciones y en cada llamada: si el tiempo se agotó, el
    // error salta también en el código que llama a `pcall`, así que un
    // plugin no puede atraparlo para seguir.
    let hook = shared.clone();
    lua.set_hook(
        HookTriggers::new()
            .on_calls()
            .every_nth_instruction(HOOK_EVERY),
        move |_, _| {
            if hook.armed.get() && Instant::now() > hook.deadline.get() {
                hook.timed_out.set(true);
                Err(mlua::Error::runtime("tiempo agotado"))
            } else {
                Ok(VmState::Continue)
            }
        },
    )?;

    // `print` va al log de la app.
    let name = shared.name.clone();
    globals.raw_set(
        "print",
        lua.create_function(move |_, args: MultiValue| {
            let text = args
                .iter()
                .map(|v| v.to_string().unwrap_or_default())
                .collect::<Vec<_>>()
                .join("\t");
            tracing::info!(target: LUA_TARGET, plugin = %name, "{text}");
            Ok(())
        })?,
    )?;

    // `require` solo carga módulos de la carpeta del plugin.
    lua.set_named_registry_value("freekraken.loaded", lua.create_table()?)?;
    let dir = shared.dir.clone();
    globals.raw_set(
        "require",
        lua.create_function(move |lua, module: String| require(lua, &dir, &module))?,
    )?;
    Ok(lua)
}

fn require(lua: &Lua, dir: &Path, module: &str) -> mlua::Result<Value> {
    let valid = !module.is_empty()
        && module.split('.').all(|part| {
            !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
    if !valid {
        return Err(mlua::Error::runtime(format!("módulo «{module}» no válido")));
    }
    let loaded: Table = lua.named_registry_value("freekraken.loaded")?;
    let cached: Value = loaded.get(module)?;
    if !cached.is_nil() {
        return Ok(cached);
    }
    let relative = format!("{}.lua", module.replace('.', "/"));
    let path = dir.join(&relative);
    let inside = path
        .canonicalize()
        .ok()
        .zip(dir.canonicalize().ok())
        .is_some_and(|(p, d)| p.starts_with(d));
    if !inside {
        return Err(mlua::Error::runtime(format!(
            "no existe el módulo «{module}»"
        )));
    }
    let source = std::fs::read_to_string(&path).map_err(mlua::Error::external)?;
    let value: Value = lua
        .load(source)
        .set_name(format!("@{relative}"))
        .set_mode(ChunkMode::Text)
        .eval()?;
    let value = if value.is_nil() {
        Value::Boolean(true)
    } else {
        value
    };
    loaded.set(module, value.clone())?;
    Ok(value)
}

#[allow(clippy::too_many_lines, reason = "una función por entrada de la API")]
fn install_api(
    lua: &Lua,
    shared: &Rc<Shared>,
    version: &str,
    settings: &BTreeMap<String, toml::Value>,
) -> mlua::Result<()> {
    let fk = lua.create_table()?;
    let plugin = lua.create_table()?;
    plugin.set("name", shared.name.clone())?;
    plugin.set("version", version)?;
    fk.set("plugin", plugin)?;
    fk.set("locale", shared.locale.clone())?;
    let settings = serde_json::to_value(settings).unwrap_or_default();
    fk.set("settings", to_lua(lua, &settings)?)?;

    // freekraken.log
    let log = lua.create_table()?;
    for level in ["debug", "info", "warn", "error"] {
        let name = shared.name.clone();
        log.set(
            level,
            lua.create_function(move |_, text: String| {
                match level {
                    "debug" => tracing::debug!(target: LUA_TARGET, plugin = %name, "{text}"),
                    "info" => tracing::info!(target: LUA_TARGET, plugin = %name, "{text}"),
                    "warn" => tracing::warn!(target: LUA_TARGET, plugin = %name, "{text}"),
                    _ => tracing::error!(target: LUA_TARGET, plugin = %name, "{text}"),
                }
                Ok(())
            })?,
        )?;
    }
    fk.set("log", log)?;

    // freekraken.t
    let s = shared.clone();
    fk.set(
        "t",
        lua.create_function(move |_, (key, vars): (String, Option<Table>)| {
            let mut pairs = Vec::new();
            if let Some(vars) = vars {
                for pair in vars.pairs::<String, Value>() {
                    let (k, v) = pair?;
                    pairs.push((k, v.to_string()?));
                }
            }
            Ok(s.texts.translate(&s.locale, &key, &pairs))
        })?,
    )?;

    // freekraken.notify
    let s = shared.clone();
    fk.set(
        "notify",
        lua.create_function(move |_, (message, level): (String, Option<String>)| {
            let level = match level.as_deref() {
                Some("warn" | "warning") => Level::Warning,
                Some("error") => Level::Error,
                _ => Level::Info,
            };
            s.send(PluginEvent::Notify {
                plugin: s.name.clone(),
                level,
                message: message.chars().take(2000).collect(),
            });
            Ok(())
        })?,
    )?;

    // freekraken.json
    let json_table = lua.create_table()?;
    json_table.set(
        "encode",
        lua.create_function(|lua, value: Value| {
            let value: serde_json::Value = lua.from_value(value)?;
            serde_json::to_string(&value).map_err(mlua::Error::external)
        })?,
    )?;
    json_table.set(
        "decode",
        lua.create_function(|lua, text: String| {
            let value: serde_json::Value =
                serde_json::from_str(&text).map_err(mlua::Error::external)?;
            to_lua(lua, &value)
        })?,
    )?;
    fk.set("json", json_table)?;

    fk.set("repo", repo_api(lua, shared)?)?;
    fk.set("fs", fs_api(lua, shared)?)?;
    fk.set("http", http_api(lua, shared)?)?;
    fk.set("process", process_api(lua, shared)?)?;

    // freekraken.ui
    let ui = lua.create_table()?;
    let s = shared.clone();
    ui.set(
        "open_panel",
        lua.create_function(move |_, id: String| {
            if !s.panels.contains(&id) {
                return Err(mlua::Error::runtime(format!(
                    "el panel «{id}» no está declarado"
                )));
            }
            s.send(PluginEvent::OpenPanel {
                plugin: s.name.clone(),
                panel: id,
            });
            Ok(())
        })?,
    )?;
    let s = shared.clone();
    ui.set(
        "set_commit_message",
        lua.create_function(move |_, message: String| {
            s.send(PluginEvent::SetCommitMessage {
                plugin: s.name.clone(),
                message: message.chars().take(20_000).collect(),
            });
            Ok(())
        })?,
    )?;
    fk.set("ui", ui)?;

    lua.globals().raw_set("freekraken", fk)?;
    Ok(())
}

fn status_name(status: FileStatus) -> &'static str {
    match status {
        FileStatus::Added => "added",
        FileStatus::Modified => "modified",
        FileStatus::Deleted => "deleted",
        FileStatus::Renamed => "renamed",
        FileStatus::Copied => "copied",
        FileStatus::TypeChange => "type_change",
        FileStatus::Untracked => "untracked",
        FileStatus::Conflicted => "conflicted",
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[allow(clippy::too_many_lines, reason = "una función por entrada de la API")]
fn repo_api(lua: &Lua, shared: &Rc<Shared>) -> mlua::Result<Table> {
    let repo = lua.create_table()?;
    let cancel = Rc::new(AtomicBool::new(false));

    let s = shared.clone();
    repo.set(
        "root",
        lua.create_function(move |_, ()| {
            s.policy.can_read_repo().map_err(mlua::Error::external)?;
            Ok(path_text(&s.repo_root()?))
        })?,
    )?;

    let s = shared.clone();
    repo.set(
        "head",
        lua.create_function(move |lua, ()| {
            let refs = s.reader()?.refs().map_err(mlua::Error::external)?;
            let value = match refs.head {
                Head::Branch { name, oid } => json!({
                    "branch": name, "oid": oid.map(|o| o.to_hex()), "detached": false
                }),
                Head::Detached(oid) => json!({ "oid": oid.to_hex(), "detached": true }),
            };
            to_lua(lua, &value)
        })?,
    )?;

    let s = shared.clone();
    repo.set(
        "branches",
        lua.create_function(move |lua, ()| {
            let refs = s.reader()?.refs().map_err(mlua::Error::external)?;
            let list: Vec<_> = refs
                .branches
                .iter()
                .map(|b| {
                    json!({
                        "name": b.name, "oid": b.target.to_hex(), "upstream": b.upstream,
                        "current": b.is_head,
                        "ahead": b.ahead_behind.map(|a| a.0), "behind": b.ahead_behind.map(|a| a.1),
                    })
                })
                .collect();
            to_lua(lua, &json!(list))
        })?,
    )?;

    let s = shared.clone();
    repo.set(
        "tags",
        lua.create_function(move |lua, ()| {
            let refs = s.reader()?.refs().map_err(mlua::Error::external)?;
            let list: Vec<_> = refs
                .tags
                .iter()
                .map(|t| json!({ "name": t.name, "oid": t.target.to_hex(), "annotated": t.annotated }))
                .collect();
            to_lua(lua, &json!(list))
        })?,
    )?;

    let s = shared.clone();
    repo.set(
        "remotes",
        lua.create_function(move |lua, ()| {
            let refs = s.reader()?.refs().map_err(mlua::Error::external)?;
            let list: Vec<_> = refs
                .remotes
                .iter()
                .map(|r| json!({ "name": r.name, "url": r.url }))
                .collect();
            to_lua(lua, &json!(list))
        })?,
    )?;

    let s = shared.clone();
    let c = cancel.clone();
    repo.set(
        "status",
        lua.create_function(move |lua, ()| {
            let reader = s.reader()?;
            let status = s
                .pause(|| reader.working_status(&c))
                .map_err(mlua::Error::external)?;
            let files = |list: &[freekraken_git::WipFile]| -> Vec<serde_json::Value> {
                list.iter()
                    .map(|f| json!({ "path": path_text(&f.path), "status": status_name(f.status) }))
                    .collect()
            };
            to_lua(
                lua,
                &json!({ "staged": files(&status.staged), "unstaged": files(&status.unstaged) }),
            )
        })?,
    )?;

    let s = shared.clone();
    let c = cancel.clone();
    repo.set(
        "log",
        lua.create_function(move |lua, limit: Option<usize>| {
            let reader = s.reader()?;
            let refs = reader.refs().map_err(mlua::Error::external)?;
            let tips = match refs.head {
                Head::Branch { oid: Some(oid), .. } | Head::Detached(oid) => vec![oid],
                Head::Branch { oid: None, .. } => return to_lua(lua, &json!([])),
            };
            let query = LogQuery {
                tips,
                limit: Some(limit.unwrap_or(50).clamp(1, MAX_LOG)),
            };
            let commits = s
                .pause(|| reader.log(&query, &c))
                .map_err(mlua::Error::external)?;
            let list: Vec<_> = commits
                .iter()
                .map(|c| {
                    json!({
                        "oid": c.oid.to_hex(), "summary": c.summary,
                        "author": c.author.name, "email": c.author.email, "time": c.author.time,
                        "parents": c.parents.iter().map(freekraken_git::Oid::to_hex).collect::<Vec<_>>(),
                    })
                })
                .collect();
            to_lua(lua, &json!(list))
        })?,
    )?;

    let s = shared.clone();
    repo.set(
        "commit",
        lua.create_function(move |lua, oid: String| {
            let reader = s.reader()?;
            let oid: freekraken_git::Oid = oid.parse().map_err(mlua::Error::external)?;
            let detail = s
                .pause(|| reader.commit_detail(oid))
                .map_err(mlua::Error::external)?;
            let files: Vec<_> = detail
                .files
                .iter()
                .map(|f| {
                    json!({
                        "path": path_text(&f.path), "status": status_name(f.status),
                        "additions": f.additions, "deletions": f.deletions,
                    })
                })
                .collect();
            to_lua(
                lua,
                &json!({
                    "oid": detail.info.oid.to_hex(), "summary": detail.info.summary,
                    "body": detail.body, "author": detail.info.author.name,
                    "email": detail.info.author.email, "time": detail.info.author.time,
                    "parents": detail.info.parents.iter().map(freekraken_git::Oid::to_hex).collect::<Vec<_>>(),
                    "files": files,
                }),
            )
        })?,
    )?;

    let s = shared.clone();
    repo.set(
        "run",
        lua.create_function(move |lua, op: Value| {
            s.policy.can_write_repo().map_err(mlua::Error::external)?;
            let root = s.repo_root()?;
            let op: RepoOp = lua.from_value(op)?;
            let paths_ok = match &op {
                RepoOp::Stage { paths } | RepoOp::Unstage { paths } => {
                    !paths.is_empty() && paths.iter().all(|p| is_safe_relative(p))
                }
                _ => true,
            };
            if !paths_ok {
                return Err(mlua::Error::runtime("rutas no válidas"));
            }
            s.send(PluginEvent::Operation {
                plugin: s.name.clone(),
                repo: root,
                op,
            });
            Ok(())
        })?,
    )?;
    Ok(repo)
}

fn fs_api(lua: &Lua, shared: &Rc<Shared>) -> mlua::Result<Table> {
    let fs = lua.create_table()?;
    let resolve = |s: &Shared, path: &str| -> mlua::Result<PathBuf> {
        let root = s.repo_root()?;
        s.policy
            .resolve_fs(&root, path)
            .map_err(mlua::Error::external)
    };

    let s = shared.clone();
    fs.set(
        "read",
        lua.create_function(move |_, path: String| {
            let full = resolve(&s, &path)?;
            let mut text = String::new();
            std::fs::File::open(&full)
                .and_then(|f| f.take(MAX_READ).read_to_string(&mut text))
                .map_err(mlua::Error::external)?;
            Ok(text)
        })?,
    )?;

    let s = shared.clone();
    fs.set(
        "write",
        lua.create_function(move |_, (path, text): (String, String)| {
            let full = resolve(&s, &path)?;
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).map_err(mlua::Error::external)?;
            }
            std::fs::write(&full, text).map_err(mlua::Error::external)
        })?,
    )?;

    let s = shared.clone();
    fs.set(
        "exists",
        lua.create_function(move |_, path: String| Ok(resolve(&s, &path)?.exists()))?,
    )?;

    let s = shared.clone();
    fs.set(
        "list",
        lua.create_function(move |_, path: Option<String>| {
            let full = resolve(&s, path.as_deref().unwrap_or("."))?;
            let mut names: Vec<String> = std::fs::read_dir(&full)
                .map_err(mlua::Error::external)?
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n != ".git")
                .collect();
            names.sort();
            Ok(names)
        })?,
    )?;
    Ok(fs)
}

fn http_api(lua: &Lua, shared: &Rc<Shared>) -> mlua::Result<Table> {
    let http = lua.create_table()?;
    for method in ["get", "post"] {
        let s = shared.clone();
        http.set(
            method,
            lua.create_function(move |lua, (url, options): (String, Option<Table>)| {
                let url = s.policy.can_fetch(&url).map_err(mlua::Error::external)?;
                let mut headers = Vec::new();
                let mut body = None;
                if let Some(options) = options {
                    if let Some(table) = options.get::<Option<Table>>("headers")? {
                        for pair in table.pairs::<String, String>() {
                            headers.push(pair?);
                        }
                    }
                    body = options.get::<Option<String>>("body")?;
                }
                let response = s
                    .pause(|| fetch(method, url.as_str(), &headers, body, s.limits.io_timeout))
                    .map_err(mlua::Error::runtime)?;
                to_lua(lua, &json!({ "status": response.0, "body": response.1 }))
            })?,
        )?;
    }
    Ok(http)
}

/// Petición HTTP sin seguir redirecciones (no pueden saltar a otro host).
fn fetch(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<String>,
    timeout: Duration,
) -> Result<(u16, String), String> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .max_redirects(0)
        .user_agent(concat!("FreeKraken-plugin/", env!("CARGO_PKG_VERSION")))
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut response = if method == "post" {
        let mut request = agent.post(url);
        for (k, v) in headers {
            request = request.header(k, v);
        }
        request.send(body.unwrap_or_default())
    } else {
        let mut request = agent.get(url);
        for (k, v) in headers {
            request = request.header(k, v);
        }
        request.call()
    }
    .map_err(|err| err.to_string())?;
    let status = response.status().as_u16();
    let mut text = String::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_READ)
        .read_to_string(&mut text)
        .map_err(|err| err.to_string())?;
    Ok((status, text))
}

fn process_api(lua: &Lua, shared: &Rc<Shared>) -> mlua::Result<Table> {
    let process = lua.create_table()?;
    let s = shared.clone();
    process.set(
        "run",
        lua.create_function(move |lua, (program, args): (String, Option<Vec<String>>)| {
            s.policy.can_run(&program).map_err(mlua::Error::external)?;
            let root = s.repo_root()?;
            let out = s
                .pause(|| {
                    run_program(
                        &program,
                        &args.unwrap_or_default(),
                        &root,
                        s.limits.io_timeout,
                    )
                })
                .map_err(mlua::Error::runtime)?;
            to_lua(
                lua,
                &json!({ "code": out.0, "stdout": out.1, "stderr": out.2 }),
            )
        })?,
    )?;
    Ok(process)
}

/// Ejecuta un programa sin shell, en el repo, con tope de tiempo y de salida.
fn run_program(
    program: &str,
    args: &[String],
    cwd: &Path,
    timeout: Duration,
) -> Result<(i32, String, String), String> {
    use std::process::{Command, Stdio};
    let mut child = freekraken_git::hide_console(&mut Command::new(program))
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("{program}: {err}"))?;
    let read = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(pipe) = pipe {
                let _ = pipe.take(MAX_READ).read_to_end(&mut out);
            }
            String::from_utf8_lossy(&out).into_owned()
        })
    };
    let stdout = read(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = read(child.stderr.take().map(|p| Box::new(p) as _));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{program}: superó el tiempo límite"));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    Ok((
        status.code().unwrap_or(-1),
        stdout.join().unwrap_or_default(),
        stderr.join().unwrap_or_default(),
    ))
}

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;

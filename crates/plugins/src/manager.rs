//! Plugins instalados: los descubre, aplica la lista de bloqueo, arranca
//! un hilo por cada uno que esté activo y reparte las llamadas.
//!
//! La red (registro, instalación) no pasa por aquí: se hace en un hilo de
//! fondo con [`crate::registry`] y [`crate::install`], y el resultado se
//! registra con [`PluginManager::installed`] o
//! [`PluginManager::apply_blocklist`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

use crate::call::{Call, CallContext, PluginEvent};
use crate::install::{SIGNATURE_FILE, verify_installed};
use crate::manifest::{CommandContext, Hook, MANIFEST_FILE, Manifest};
use crate::permission::{Permission, Policy};
use crate::registry::{BLOCKLIST_FILE, Blocklist, SignedFile, verify_signed};
use crate::runtime::{Limits, Setup};
use crate::state::{PluginState, Source, StateFile};
use crate::texts::Texts;
use crate::worker::{ReplyReceiver, Worker};
use crate::{PluginError, Result};

/// Configuración del sistema de plugins (de las preferencias de la app).
#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    /// `<datos>/plugins`: una carpeta por plugin, `state.toml` y la caché
    /// del registro en `.registry/`.
    pub plugins_dir: PathBuf,
    /// Interruptor global; apagado no arranca ningún plugin.
    pub enabled: bool,
    pub safe_mode: bool,
    pub limits: Limits,
    pub locale: String,
    /// Clave pública con la que se firmó el registro.
    pub public_key: String,
}

impl RuntimeConfig {
    pub fn new(plugins_dir: PathBuf) -> Self {
        Self {
            plugins_dir,
            enabled: true,
            safe_mode: false,
            limits: Limits::default(),
            locale: "en".to_owned(),
            public_key: freekraken_updater::RELEASE_PUBLIC_KEY.to_owned(),
        }
    }

    fn state_file(&self) -> PathBuf {
        self.plugins_dir.join("state.toml")
    }

    fn cache_dir(&self) -> PathBuf {
        self.plugins_dir.join(".registry")
    }
}

/// Estado visible de un plugin instalado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginStatus {
    Running,
    /// Desactivado por el usuario (o con los plugins apagados).
    Disabled,
    /// Se desactivó solo: falló o superó un límite.
    Failed(String),
    /// En la lista de bloqueo.
    Blocked(String),
    /// Declara permisos que el usuario aún no aceptó.
    NeedsApproval(Vec<String>),
    /// Manifiesto dañado, archivos cambiados o versión de la app vieja.
    Invalid(String),
}

/// Plugin instalado.
#[derive(Debug, Clone)]
pub struct PluginInfo {
    pub name: String,
    pub dir: PathBuf,
    pub manifest: Option<Manifest>,
    pub state: PluginState,
    pub status: PluginStatus,
}

/// Algo que un plugin añade a la interfaz.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contribution {
    pub plugin: String,
    pub id: String,
    /// Título ya traducido.
    pub title: String,
    /// Ancho (columnas del grafo).
    pub width: u32,
}

struct Loaded {
    dir: PathBuf,
    manifest: Option<Manifest>,
    texts: Texts,
    status: PluginStatus,
    worker: Option<Worker>,
}

/// Plugins instalados y sus hilos.
pub struct PluginManager {
    config: RuntimeConfig,
    state: StateFile,
    blocklist: Blocklist,
    plugins: BTreeMap<String, Loaded>,
    events: UnboundedSender<PluginEvent>,
}

impl std::fmt::Debug for PluginManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginManager")
            .field("plugins", &self.plugins.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl PluginManager {
    /// Crea el gestor (sin arrancar nada) y la cola de eventos de los
    /// plugins hacia la app.
    pub fn new(config: RuntimeConfig) -> (Self, UnboundedReceiver<PluginEvent>) {
        let (events, rx) = unbounded();
        let state = StateFile::load(&config.state_file());
        let mut manager = Self {
            config,
            state,
            blocklist: Blocklist::default(),
            plugins: BTreeMap::new(),
            events,
        };
        manager.blocklist = manager.cached_blocklist().unwrap_or_default();
        (manager, rx)
    }

    pub fn config(&self) -> &RuntimeConfig {
        &self.config
    }

    pub fn plugins_dir(&self) -> &Path {
        &self.config.plugins_dir
    }

    /// Lista de bloqueo vigente.
    pub fn blocklist(&self) -> &Blocklist {
        &self.blocklist
    }

    /// Último serial aceptado del índice y de la lista de bloqueo.
    pub fn serials(&self) -> (u64, u64) {
        (self.state.index_serial, self.state.blocklist_serial)
    }

    /// Lista de bloqueo guardada la última vez (se vuelve a comprobar la
    /// firma; sin conexión se sigue aplicando).
    fn cached_blocklist(&self) -> Option<Blocklist> {
        let dir = self.config.cache_dir();
        let data = std::fs::read(dir.join(BLOCKLIST_FILE)).ok()?;
        let signature =
            std::fs::read_to_string(dir.join(format!("{BLOCKLIST_FILE}.minisig"))).ok()?;
        let key = freekraken_updater::parse_public_key(&self.config.public_key).ok()?;
        verify_signed(&key, BLOCKLIST_FILE, &data, &signature, 0, None, 0).ok()?;
        Blocklist::parse(&String::from_utf8_lossy(&data)).ok()
    }

    fn save(&self) {
        if let Err(err) = self.state.save(&self.config.state_file()) {
            tracing::warn!(%err, "no se pudo guardar el estado de los plugins");
        }
    }

    /// Lee los plugins instalados y arranca los activos. Se puede volver a
    /// llamar: para los hilos y empieza de nuevo.
    pub fn scan(&mut self) {
        self.plugins.clear();
        let Ok(entries) = std::fs::read_dir(&self.config.plugins_dir) else {
            return;
        };
        let mut names: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
            .filter(|(name, _)| !name.starts_with('.'))
            .collect();
        names.sort();
        for (name, dir) in names {
            let loaded = self.load(&name, dir);
            self.plugins.insert(name.clone(), loaded);
            self.start(&name);
        }
    }

    fn load(&self, name: &str, dir: PathBuf) -> Loaded {
        let state = self.state.plugins.get(name).cloned().unwrap_or_default();
        let invalid = |reason: String, manifest: Option<Manifest>| Loaded {
            dir: dir.clone(),
            texts: Texts::default(),
            manifest,
            status: PluginStatus::Invalid(reason),
            worker: None,
        };
        let manifest = match Manifest::load(&dir) {
            Ok(m) if m.name == name => m,
            Ok(m) => return invalid(format!("la carpeta no se llama {}", m.name), Some(m)),
            Err(err) => return invalid(err.to_string(), None),
        };
        if let Err(err) = self.check_integrity(&dir, &manifest, state.source) {
            return invalid(err.to_string(), Some(manifest));
        }
        if !manifest.supports(&crate::app_version()) {
            let min = manifest.min_freekraken.clone().unwrap_or_default();
            return invalid(
                PluginError::TooNew(name.to_owned(), min).to_string(),
                Some(manifest),
            );
        }
        let texts = Texts::load(&dir, &manifest);
        let status = self.status_for(name, &manifest, &state);
        Loaded {
            dir,
            manifest: Some(manifest),
            texts,
            status,
            worker: None,
        }
    }

    /// Un plugin del registro conserva la firma de su manifiesto y los
    /// hashes de sus archivos: si alguien los cambió, no se carga.
    fn check_integrity(&self, dir: &Path, manifest: &Manifest, source: Source) -> Result<()> {
        if source == Source::Local {
            return Ok(());
        }
        let data = std::fs::read(dir.join(MANIFEST_FILE))?;
        let signature = std::fs::read_to_string(dir.join(SIGNATURE_FILE))
            .map_err(|_| PluginError::Signature(format!("falta {SIGNATURE_FILE}")))?;
        let key = freekraken_updater::parse_public_key(&self.config.public_key)
            .map_err(|e| PluginError::Signature(e.to_string()))?;
        crate::registry::verify_manifest(&key, &manifest.registry_path(), &data, &signature)?;
        verify_installed(dir, manifest)
    }

    fn status_for(&self, name: &str, manifest: &Manifest, state: &PluginState) -> PluginStatus {
        if let Some(reason) = self.blocklist.reason(name, &manifest.version) {
            return PluginStatus::Blocked(reason.to_owned());
        }
        if let Some(reason) = &state.failure {
            return PluginStatus::Failed(reason.clone());
        }
        let missing: Vec<String> = manifest
            .permissions
            .iter()
            .filter(|p| !state.granted.contains(p))
            .cloned()
            .collect();
        if !missing.is_empty() {
            return PluginStatus::NeedsApproval(missing);
        }
        if state.enabled && self.config.enabled {
            PluginStatus::Running
        } else {
            PluginStatus::Disabled
        }
    }

    /// Arranca el hilo de `name` si le toca correr.
    fn start(&mut self, name: &str) {
        let state = self.state.plugins.get(name).cloned().unwrap_or_default();
        let Some(loaded) = self.plugins.get_mut(name) else {
            return;
        };
        loaded.worker = None;
        if loaded.status != PluginStatus::Running {
            return;
        }
        let Some(manifest) = &loaded.manifest else {
            return;
        };
        let granted: Vec<Permission> = manifest
            .parsed_permissions()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| state.granted.contains(&p.to_string()))
            .collect();
        let setup = Setup {
            name: name.to_owned(),
            version: manifest.version.clone(),
            dir: loaded.dir.clone(),
            policy: Policy {
                granted,
                trusted: state.trusted && manifest.requires_trust,
                safe_mode: self.config.safe_mode,
                programs: manifest.programs.clone(),
            },
            texts: loaded.texts.clone(),
            locale: self.config.locale.clone(),
            settings: crate::settings::resolve(&manifest.settings, &state.settings),
            panels: manifest.panels.iter().map(|p| p.id.clone()).collect(),
            limits: self.config.limits,
            events: Some(self.events.clone()),
        };
        match Worker::spawn(setup) {
            Ok(worker) => loaded.worker = Some(worker),
            Err(err) => loaded.status = PluginStatus::Failed(err.to_string()),
        }
    }

    fn restart(&mut self, name: &str) {
        let Some(loaded) = self.plugins.get(name) else {
            return;
        };
        let (dir, manifest) = (loaded.dir.clone(), loaded.manifest.clone());
        let state = self.state.plugins.get(name).cloned().unwrap_or_default();
        let status = manifest.as_ref().map(|m| self.status_for(name, m, &state));
        if let Some(loaded) = self.plugins.get_mut(name) {
            if let Some(status) = status
                && !matches!(loaded.status, PluginStatus::Invalid(_))
            {
                loaded.status = status;
            }
            loaded.dir = dir;
        }
        self.start(name);
    }

    /// Plugins instalados, en orden alfabético.
    pub fn plugins(&self) -> Vec<PluginInfo> {
        self.plugins
            .iter()
            .map(|(name, loaded)| PluginInfo {
                name: name.clone(),
                dir: loaded.dir.clone(),
                manifest: loaded.manifest.clone(),
                state: self.state.plugins.get(name).cloned().unwrap_or_default(),
                status: loaded.status.clone(),
            })
            .collect()
    }

    pub fn info(&self, name: &str) -> Option<PluginInfo> {
        self.plugins().into_iter().find(|p| p.name == name)
    }

    /// Texto de un plugin en el idioma de la app.
    pub fn label(&self, plugin: &str, key: &str) -> String {
        self.plugins.get(plugin).map_or_else(
            || key.to_owned(),
            |l| l.texts.label(&self.config.locale, key),
        )
    }

    /// Ayuda del plugin en el idioma de la app.
    pub fn help(&self, plugin: &str) -> Option<String> {
        let loaded = self.plugins.get(plugin)?;
        crate::texts::help(&loaded.dir, loaded.manifest.as_ref()?, &self.config.locale)
    }

    fn running(&self) -> impl Iterator<Item = (&String, &Loaded, &Manifest)> {
        self.plugins.iter().filter_map(|(name, loaded)| {
            let manifest = loaded.manifest.as_ref()?;
            loaded
                .worker
                .as_ref()
                .is_some_and(Worker::is_alive)
                .then_some((name, loaded, manifest))
        })
    }

    fn contribution(
        &self,
        plugin: &str,
        loaded: &Loaded,
        id: &str,
        title: &str,
        width: u32,
    ) -> Contribution {
        Contribution {
            plugin: plugin.to_owned(),
            id: id.to_owned(),
            title: loaded.texts.label(&self.config.locale, title),
            width,
        }
    }

    /// Comandos de los plugins activos para `context`.
    pub fn commands(&self, context: CommandContext) -> Vec<Contribution> {
        self.running()
            .flat_map(|(name, loaded, manifest)| {
                manifest
                    .commands
                    .iter()
                    .filter(move |c| c.contexts.contains(&context))
                    .map(move |c| self.contribution(name, loaded, &c.id, &c.title, 0))
            })
            .collect()
    }

    pub fn columns(&self) -> Vec<Contribution> {
        self.running()
            .flat_map(|(name, loaded, manifest)| {
                manifest
                    .columns
                    .iter()
                    .map(move |c| self.contribution(name, loaded, &c.id, &c.title, c.width))
            })
            .collect()
    }

    pub fn diff_actions(&self) -> Vec<Contribution> {
        self.running()
            .flat_map(|(name, loaded, manifest)| {
                manifest
                    .diff_actions
                    .iter()
                    .map(move |c| self.contribution(name, loaded, &c.id, &c.title, 0))
            })
            .collect()
    }

    pub fn panels(&self) -> Vec<Contribution> {
        self.running()
            .flat_map(|(name, loaded, manifest)| {
                manifest
                    .panels
                    .iter()
                    .map(move |c| self.contribution(name, loaded, &c.id, &c.title, 0))
            })
            .collect()
    }

    /// Proveedores del mensaje de commit (el id es el del plugin).
    pub fn commit_message_providers(&self) -> Vec<Contribution> {
        self.running()
            .filter_map(|(name, loaded, manifest)| {
                let provider = manifest.commit_message.as_ref()?;
                Some(self.contribution(name, loaded, name, &provider.title, 0))
            })
            .collect()
    }

    /// Plugins activos que escuchan `hook`.
    pub fn subscribers(&self, hook: Hook) -> Vec<String> {
        self.running()
            .filter(|(_, _, m)| m.hooks.contains(&hook))
            .map(|(name, _, _)| name.clone())
            .collect()
    }

    /// Encola una llamada en el hilo de `plugin`.
    pub fn call(&self, plugin: &str, call: Call, ctx: CallContext) -> Result<ReplyReceiver> {
        let worker = self
            .plugins
            .get(plugin)
            .and_then(|l| l.worker.as_ref())
            .ok_or_else(|| PluginError::NotFound(plugin.to_owned()))?;
        worker
            .send(call, ctx)
            .map_err(|e| PluginError::Manifest(format!("{plugin}: {e}")))
    }

    /// Avisa de `hook` a todos los que lo escuchan.
    pub fn broadcast(
        &self,
        hook: Hook,
        data: &serde_json::Value,
        ctx: &CallContext,
    ) -> Vec<(String, ReplyReceiver)> {
        self.subscribers(hook)
            .into_iter()
            .filter_map(|name| {
                let call = Call::Hook {
                    hook,
                    data: data.clone(),
                };
                let rx = self.call(&name, call, ctx.clone()).ok()?;
                Some((name, rx))
            })
            .collect()
    }

    /// Atiende un evento de un plugin que afecta al gestor: si falló, queda
    /// desactivado (también tras reiniciar) hasta que el usuario lo active.
    pub fn handle_event(&mut self, event: &PluginEvent) {
        if let PluginEvent::Failed { plugin, reason } = event {
            if let Some(loaded) = self.plugins.get_mut(plugin) {
                loaded.worker = None;
                loaded.status = PluginStatus::Failed(reason.clone());
            }
            self.state
                .plugins
                .entry(plugin.clone())
                .or_default()
                .failure = Some(reason.clone());
            self.save();
        }
    }

    fn state_mut(&mut self, name: &str) -> Result<&mut PluginState> {
        if !self.plugins.contains_key(name) {
            return Err(PluginError::NotFound(name.to_owned()));
        }
        Ok(self.state.plugins.entry(name.to_owned()).or_default())
    }

    /// Activa o desactiva un plugin. Activar borra el fallo anterior.
    pub fn set_enabled(&mut self, name: &str, enabled: bool) -> Result<()> {
        let state = self.state_mut(name)?;
        state.enabled = enabled;
        if enabled {
            state.failure = None;
        }
        self.save();
        self.restart(name);
        Ok(())
    }

    /// Modo de confianza (solo si el plugin lo pide).
    pub fn set_trusted(&mut self, name: &str, trusted: bool) -> Result<()> {
        self.state_mut(name)?.trusted = trusted;
        self.save();
        self.restart(name);
        Ok(())
    }

    /// Acepta todos los permisos que declara el plugin.
    pub fn approve(&mut self, name: &str) -> Result<()> {
        let declared = self
            .plugins
            .get(name)
            .and_then(|l| l.manifest.as_ref())
            .map(|m| m.permissions.clone())
            .ok_or_else(|| PluginError::NotFound(name.to_owned()))?;
        self.state_mut(name)?.granted = declared;
        self.save();
        self.restart(name);
        Ok(())
    }

    /// Guarda un ajuste (validado con su declaración) y reinicia el plugin.
    pub fn set_setting(&mut self, name: &str, key: &str, value: toml::Value) -> Result<()> {
        let decl = self
            .plugins
            .get(name)
            .and_then(|l| l.manifest.as_ref())
            .and_then(|m| m.settings.get(key))
            .cloned()
            .ok_or_else(|| PluginError::NotFound(format!("{name}.{key}")))?;
        if !decl.accepts(&value) {
            return Err(PluginError::Manifest(format!("{key}: valor no válido")));
        }
        let state = self.state_mut(name)?;
        if value == decl.default {
            state.settings.remove(key);
        } else {
            state.settings.insert(key.to_owned(), value);
        }
        self.save();
        self.restart(name);
        Ok(())
    }

    /// Ajustes efectivos de un plugin.
    pub fn settings(&self, name: &str) -> BTreeMap<String, toml::Value> {
        let stored = self
            .state
            .plugins
            .get(name)
            .map_or_else(BTreeMap::new, |s| s.settings.clone());
        self.plugins
            .get(name)
            .and_then(|l| l.manifest.as_ref())
            .map_or_else(BTreeMap::new, |m| {
                crate::settings::resolve(&m.settings, &stored)
            })
    }

    /// Registra un plugin recién instalado o actualizado (ya en su
    /// carpeta). `granted` son los permisos que el usuario confirmó.
    pub fn installed(&mut self, manifest: &Manifest, source: Source, granted: Vec<String>) {
        let state = self.state.plugins.entry(manifest.name.clone()).or_default();
        state.source = source;
        state.granted = granted;
        state.failure = None;
        self.save();
        let dir = self.config.plugins_dir.join(&manifest.name);
        let loaded = self.load(&manifest.name, dir);
        self.plugins.insert(manifest.name.clone(), loaded);
        self.start(&manifest.name);
    }

    /// Desinstala: borra la carpeta y su estado.
    pub fn uninstall(&mut self, name: &str) -> Result<()> {
        self.plugins.remove(name);
        self.state.plugins.remove(name);
        self.save();
        crate::install::uninstall(&self.config.plugins_dir, name)
    }

    /// Permisos de `manifest` que el usuario no aceptó para la versión
    /// instalada (los que hay que confirmar al actualizar).
    pub fn new_permissions(&self, manifest: &Manifest) -> Vec<String> {
        let granted = self
            .state
            .plugins
            .get(&manifest.name)
            .map_or_else(Vec::new, |s| s.granted.clone());
        manifest
            .permissions
            .iter()
            .filter(|p| !granted.contains(p))
            .cloned()
            .collect()
    }

    /// Guarda el serial del índice recién aceptado.
    pub fn index_accepted(&mut self, file: &SignedFile) {
        self.state.index_serial = self.state.index_serial.max(file.signed.serial);
        self.save();
    }

    /// Aplica una lista de bloqueo recién verificada: la guarda para usarla
    /// sin conexión y detiene los plugins bloqueados. Devuelve sus nombres.
    pub fn apply_blocklist(
        &mut self,
        blocklist: Blocklist,
        file: Option<&SignedFile>,
    ) -> Vec<String> {
        if let Some(file) = file {
            self.state.blocklist_serial = self.state.blocklist_serial.max(file.signed.serial);
            let dir = self.config.cache_dir();
            let cached = std::fs::create_dir_all(&dir)
                .and_then(|()| std::fs::write(dir.join(BLOCKLIST_FILE), &file.data))
                .and_then(|()| {
                    std::fs::write(
                        dir.join(format!("{BLOCKLIST_FILE}.minisig")),
                        &file.signature,
                    )
                });
            if let Err(err) = cached {
                tracing::warn!(%err, "no se pudo guardar la lista de bloqueo");
            }
            self.save();
        }
        self.blocklist = blocklist;
        let mut blocked = Vec::new();
        let names: Vec<String> = self.plugins.keys().cloned().collect();
        for name in names {
            let was_blocked = matches!(
                self.plugins.get(&name).map(|l| &l.status),
                Some(PluginStatus::Blocked(_))
            );
            let version = self
                .plugins
                .get(&name)
                .and_then(|l| l.manifest.as_ref())
                .map(|m| m.version.clone());
            let now_blocked = version
                .as_deref()
                .is_some_and(|v| self.blocklist.reason(&name, v).is_some());
            if now_blocked != was_blocked {
                self.restart(&name);
                if now_blocked {
                    blocked.push(name);
                }
            }
        }
        blocked
    }

    /// Cambia los límites, el modo seguro o el idioma y reinicia todo.
    /// Devuelve si algo cambió (y los plugins se cargaron de nuevo).
    pub fn reconfigure(
        &mut self,
        enabled: bool,
        safe_mode: bool,
        limits: Limits,
        locale: &str,
    ) -> bool {
        let changed = self.config.enabled != enabled
            || self.config.safe_mode != safe_mode
            || self.config.limits != limits
            || self.config.locale != locale;
        if changed {
            self.config.enabled = enabled;
            self.config.safe_mode = safe_mode;
            self.config.limits = limits;
            locale.clone_into(&mut self.config.locale);
            self.scan();
        }
        changed
    }
}

#[cfg(test)]
#[path = "manager_tests.rs"]
mod tests;

//! Servicios compartidos que la app inyecta en la vista raíz.

use std::sync::Arc;

use futures::channel::mpsc::UnboundedReceiver;

use freekraken_db::Database;
use freekraken_settings::AppPaths;
use freekraken_telemetry::{Auditor, ConsentFlag, UsageRecorder};

/// Dependencias de la UI que viven fuera de GPUI.
#[derive(Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "interruptores independientes que los tests desactivan"
)]
pub struct Services {
    pub paths: AppPaths,
    pub db: Arc<Database>,
    pub usage: UsageRecorder,
    /// Consentimiento de los reportes de errores, que se consulta en cada
    /// panic.
    pub crash_reports: ConsentFlag,
    pub auditor: Auditor,
    /// Cambia el nivel de los logs en caliente (`None`: en los tests).
    pub log_filter: Option<freekraken_telemetry::FilterSetter>,
    /// Vigilar cambios en disco (preferencias y repos). Los tests lo
    /// desactivan: los hilos del watcher no son deterministas.
    pub watch_files: bool,
    /// Lanzar un shell real en cada terminal integrada. Los tests lo
    /// desactivan: el hilo del PTY despertaría tareas de GPUI.
    pub spawn_shells: bool,
    /// Cargar y arrancar los plugins instalados. Los tests lo desactivan
    /// salvo los de plugins, que además usan [`Self::synchronous_plugins`].
    pub load_plugins: bool,
    /// Cada llamada a un plugin termina antes de volver y sus avisos llegan
    /// desde el hilo de la interfaz: el hilo del plugin no despierta tareas
    /// de GPUI, algo que el planificador de test no admite.
    pub synchronous_plugins: bool,
    /// Variables extra para cada `git` (los tests aíslan la configuración).
    pub git_env: Vec<(String, String)>,
    /// Mover a la papelera lo que se descarta (los tests lo borran).
    pub git_trash: bool,
    /// Preguntas de credenciales de git y ssh para mostrar en la ventana.
    pub askpass: Option<AskpassRequests>,
    /// Tokens de las cuentas de hosting (llavero del sistema).
    pub tokens: Arc<dyn freekraken_hosting::TokenStore>,
    /// Claves de API del asistente de IA (llavero del sistema).
    pub ai_keys: Arc<dyn freekraken_ai::KeyStore>,
    /// Credenciales de git y ssh que el usuario pidió guardar (llavero).
    pub git_credentials: freekraken_askpass::SavedCredentials,
    /// Cómo se actualiza esta compilación (lo muestra «Acerca de»).
    pub updates: UpdateSupport,
    /// Avisos del sistema (checks, revisiones y comentarios de los PRs
    /// propios). Solo se usan si el usuario los activa.
    pub notifier: Arc<dyn Notifier>,
    /// Clics en esos avisos, con la clave que se les dio.
    pub notice_clicks: Option<NoticeClicks>,
    /// Perfiles entre los que se puede cambiar sin reiniciar (`None`: no se
    /// puede, como en los tests).
    pub profiles: Option<crate::profiles::Profiles>,
    /// Versiones que el actualizador dejó instaladas en segundo plano (para
    /// avisar de que hay que reiniciar).
    pub update_events: Option<UpdateEvents>,
    /// Reinicia la app con la versión instalada (`None`: no se puede).
    pub restart: Option<RestartHook>,
}

/// Arranca otra vez la app en el perfil indicado (`None`: el
/// predeterminado) tras soltar la instancia única; quien llama cierra
/// después la ventana.
pub type RestartHook = Arc<dyn Fn(Option<&str>) -> std::io::Result<()> + Send + Sync>;

/// Cola de versiones instaladas en segundo plano; la toma la primera
/// ventana.
#[derive(Clone)]
pub struct UpdateEvents(Arc<std::sync::Mutex<Option<UnboundedReceiver<String>>>>);

impl UpdateEvents {
    pub fn new(rx: UnboundedReceiver<String>) -> Self {
        Self(Arc::new(std::sync::Mutex::new(Some(rx))))
    }

    pub(crate) fn take(&self) -> Option<UnboundedReceiver<String>> {
        self.0.lock().ok()?.take()
    }

    /// Devuelve la cola (la ventana que la tenía cambió de perfil).
    pub(crate) fn put_back(&self, rx: UnboundedReceiver<String>) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some(rx);
        }
    }
}

/// Aviso del sistema operativo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemNotice {
    pub title: String,
    pub body: String,
    /// Clave que vuelve por [`NoticeClicks`] si se hace clic en el aviso.
    pub key: String,
}

/// Muestra avisos del sistema. Se llama desde hilos de fondo.
pub trait Notifier: Send + Sync {
    fn notify(&self, notice: SystemNotice);
}

/// Guarda los avisos en memoria en lugar de mostrarlos (tests).
#[derive(Debug, Default)]
pub struct MemoryNotifier(std::sync::Mutex<Vec<SystemNotice>>);

impl MemoryNotifier {
    /// Avisos enviados hasta ahora.
    pub fn sent(&self) -> Vec<SystemNotice> {
        self.0.lock().map_or_else(|_| Vec::new(), |v| v.clone())
    }
}

impl Notifier for MemoryNotifier {
    fn notify(&self, notice: SystemNotice) {
        if let Ok(mut sent) = self.0.lock() {
            sent.push(notice);
        }
    }
}

/// Cola de clics en los avisos; la toma la primera ventana.
#[derive(Clone)]
pub struct NoticeClicks(Arc<std::sync::Mutex<Option<UnboundedReceiver<String>>>>);

impl NoticeClicks {
    pub fn new(rx: UnboundedReceiver<String>) -> Self {
        Self(Arc::new(std::sync::Mutex::new(Some(rx))))
    }

    pub(crate) fn take(&self) -> Option<UnboundedReceiver<String>> {
        self.0.lock().ok()?.take()
    }
}

/// Busca e instala la última versión publicada. Recibe el repositorio
/// configurado (`None`: el oficial) y devuelve la versión instalada, `None`
/// si ya es la última, o el error listo para mostrar. Bloquea: llamar desde
/// un hilo de fondo.
pub type UpdateRunner = Arc<dyn Fn(Option<&str>) -> Result<Option<String>, String> + Send + Sync>;

/// Cómo se actualiza la app.
#[derive(Clone)]
pub enum UpdateSupport {
    /// Con el actualizador propio.
    Builtin(UpdateRunner),
    /// Desde la tienda en la que se instaló.
    Store,
    /// No se actualiza sola (compilaciones de desarrollo y tests).
    Unavailable,
}

/// Cola de preguntas de askpass; la toma la primera ventana.
#[derive(Clone)]
pub struct AskpassRequests(
    Arc<std::sync::Mutex<Option<UnboundedReceiver<freekraken_askpass::Request>>>>,
);

impl AskpassRequests {
    pub fn new(rx: UnboundedReceiver<freekraken_askpass::Request>) -> Self {
        Self(Arc::new(std::sync::Mutex::new(Some(rx))))
    }

    pub(crate) fn take(&self) -> Option<UnboundedReceiver<freekraken_askpass::Request>> {
        self.0.lock().ok()?.take()
    }
}

impl std::fmt::Debug for Services {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Services")
            .field("paths", &self.paths)
            .finish_non_exhaustive()
    }
}

impl Services {
    /// Servicios sobre una base en memoria y directorios temporales (tests).
    pub fn for_tests(root: &std::path::Path) -> anyhow::Result<Self> {
        let paths = AppPaths::under(root);
        paths.ensure()?;
        let db = Arc::new(Database::open_in_memory()?);
        Ok(Self {
            paths,
            usage: UsageRecorder::new(db.clone(), false),
            crash_reports: ConsentFlag::new(false),
            auditor: Auditor::new(db.clone()),
            db,
            log_filter: None,
            watch_files: false,
            spawn_shells: false,
            load_plugins: false,
            synchronous_plugins: true,
            git_env: Vec::new(),
            git_trash: false,
            askpass: None,
            tokens: Arc::new(freekraken_hosting::MemoryStore::default()),
            ai_keys: Arc::new(freekraken_ai::MemoryKeys::default()),
            git_credentials: freekraken_askpass::SavedCredentials::in_memory(),
            updates: UpdateSupport::Unavailable,
            notifier: Arc::new(MemoryNotifier::default()),
            notice_clicks: None,
            profiles: None,
            update_events: None,
            restart: None,
        })
    }
}

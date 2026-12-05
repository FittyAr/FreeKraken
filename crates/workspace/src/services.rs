//! Servicios compartidos que la app inyecta en la vista raíz.

use std::sync::Arc;

use freekraken_db::Database;
use freekraken_settings::AppPaths;
use freekraken_telemetry::{Auditor, UsageRecorder};

/// Dependencias de la UI que viven fuera de GPUI.
#[derive(Clone)]
pub struct Services {
    pub paths: AppPaths,
    pub db: Arc<Database>,
    pub usage: UsageRecorder,
    pub auditor: Auditor,
    /// Vigilar cambios en disco (preferencias y repos). Los tests lo
    /// desactivan: los hilos del watcher no son deterministas.
    pub watch_files: bool,
    /// Variables extra para cada `git` (los tests aíslan la configuración).
    pub git_env: Vec<(String, String)>,
    /// Mover a la papelera lo que se descarta (los tests lo borran).
    pub git_trash: bool,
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
            auditor: Auditor::new(db.clone()),
            db,
            watch_files: false,
            git_env: Vec::new(),
            git_trash: false,
        })
    }
}

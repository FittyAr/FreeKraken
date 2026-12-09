//! Recarga en caliente de los archivos de configuración.

use std::path::{Path, PathBuf};
use std::time::Duration;

use notify_debouncer_full::notify::RecursiveMode;
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};

use crate::Result;

const DEBOUNCE: Duration = Duration::from_millis(200);

/// Vigila un archivo de configuración. Al soltarlo deja de vigilar.
pub struct FileWatcher {
    _debouncer: Debouncer<notify_debouncer_full::notify::RecommendedWatcher, RecommendedCache>,
}

impl std::fmt::Debug for FileWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileWatcher").finish_non_exhaustive()
    }
}

impl FileWatcher {
    /// Llama a `on_change` con la ruta cada vez que el archivo cambia.
    /// Quien la recibe lo lee y decide qué hacer si está a medio guardar.
    pub fn spawn(path: &Path, on_change: impl Fn(&Path) + Send + 'static) -> Result<Self> {
        let target: PathBuf = path.to_owned();
        let dir = path.parent().unwrap_or_else(|| Path::new(".")).to_owned();
        std::fs::create_dir_all(&dir).map_err(|source| crate::SettingsError::Io {
            path: dir.clone(),
            source,
        })?;

        let mut debouncer = new_debouncer(DEBOUNCE, None, move |result: DebounceEventResult| {
            let Ok(events) = result else { return };
            if events
                .iter()
                .any(|event| event.paths.iter().any(|p| p == &target))
            {
                on_change(&target);
            }
        })?;
        debouncer.watch(&dir, RecursiveMode::NonRecursive)?;
        Ok(Self {
            _debouncer: debouncer,
        })
    }
}

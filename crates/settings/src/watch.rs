//! Recarga en caliente de `settings.toml`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use notify_debouncer_full::notify::RecursiveMode;
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};

use crate::{Result, Settings, load};

const DEBOUNCE: Duration = Duration::from_millis(200);

/// Vigila el archivo de preferencias. Al soltarlo deja de vigilar.
pub struct SettingsWatcher {
    _debouncer: Debouncer<notify_debouncer_full::notify::RecommendedWatcher, RecommendedCache>,
}

impl std::fmt::Debug for SettingsWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettingsWatcher").finish_non_exhaustive()
    }
}

impl SettingsWatcher {
    /// Llama a `on_change` con las preferencias recargadas cada vez que el
    /// archivo cambia. Los errores de lectura se registran y se ignoran, para
    /// que un archivo a medio guardar no rompa la aplicación.
    pub fn spawn(path: &Path, on_change: impl Fn(Settings) + Send + 'static) -> Result<Self> {
        let target: PathBuf = path.to_owned();
        let dir = path.parent().unwrap_or_else(|| Path::new(".")).to_owned();
        std::fs::create_dir_all(&dir).map_err(|source| crate::SettingsError::Io {
            path: dir.clone(),
            source,
        })?;

        let watched = target.clone();
        let mut debouncer = new_debouncer(DEBOUNCE, None, move |result: DebounceEventResult| {
            let Ok(events) = result else { return };
            let touches_file = events
                .iter()
                .any(|event| event.paths.iter().any(|p| p == &watched));
            if !touches_file {
                return;
            }
            match load(&watched) {
                Ok(settings) => on_change(settings),
                Err(err) => tracing::warn!(%err, "configuración inválida; se mantiene la anterior"),
            }
        })?;
        debouncer.watch(&dir, RecursiveMode::NonRecursive)?;
        Ok(Self {
            _debouncer: debouncer,
        })
    }
}

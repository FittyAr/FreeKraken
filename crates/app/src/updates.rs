//! Actualizaciones automáticas propias.
//!
//! Al arrancar, en un hilo aparte, se consulta la última release estable;
//! si es más nueva se descarga el paquete del sistema, se verifica su firma
//! minisign con la clave pública incluida en la app y se reemplaza el
//! ejecutable. La versión nueva se usa en el siguiente arranque: la ventana
//! avisa y ofrece reiniciar ya. «Acerca de» permite lanzar la misma
//! búsqueda a mano. No se envía ningún dato de uso.
//! La compilación para la tienda de Microsoft (`--features msstore`) no
//! incluye esto: se actualiza por la tienda.

use freekraken_settings::Updates;
use freekraken_workspace::UpdateSupport;

#[cfg(not(feature = "msstore"))]
mod builtin {
    use std::path::Path;
    use std::sync::{Mutex, PoisonError};

    use freekraken_i18n::{t, t_with};
    use freekraken_telemetry::ACTIVITY_TARGET;
    use freekraken_updater::{Result, UpdateError, Updater};

    /// Clave pública con la que se firman las releases.
    const PUBLIC_KEY: &str = include_str!("../../../packaging/minisign.pub");

    /// Versión ya instalada en esta sesión. El cerrojo evita que la
    /// búsqueda del arranque y la manual reemplacen el ejecutable a la vez.
    static INSTALLED: Mutex<Option<String>> = Mutex::new(None);

    /// Busca, descarga, verifica e instala la última versión. Devuelve la
    /// versión instalada o `None` si ya es la última.
    pub fn check_and_install(repo: Option<&str>, cache_dir: &Path) -> Result<Option<String>> {
        let mut installed = INSTALLED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(version) = installed.as_ref() {
            return Ok(Some(version.clone()));
        }
        let repo = repo
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .unwrap_or(freekraken_updater::DEFAULT_REPO);
        let updater = Updater::new(repo, PUBLIC_KEY, env!("CARGO_PKG_VERSION"))?;
        let Some(release) = updater.check()? else {
            return Ok(None);
        };
        let package = updater.download(&release, &cache_dir.join("updates"))?;
        let exe = std::env::current_exe()?;
        updater.install(&package, &exe)?;
        let _ = std::fs::remove_file(&package);
        let version = release.version.to_string();
        *installed = Some(version.clone());
        Ok(Some(version))
    }

    /// Texto para el usuario de un error del actualizador.
    pub fn describe(err: &UpdateError) -> String {
        match err {
            UpdateError::Io(io) if io.kind() == std::io::ErrorKind::PermissionDenied => {
                t("updates.no_permission")
            }
            other => format!("{}: {other}", t("updates.failed")),
        }
    }

    /// Deja el resultado en el Activity Log.
    pub fn report(result: &Result<Option<String>>) {
        match result {
            Ok(Some(version)) => tracing::info!(
                target: ACTIVITY_TARGET,
                "{}",
                t_with("updates.ready", &[("version", version)])
            ),
            Ok(None) => {}
            Err(err @ UpdateError::Io(io)) if io.kind() == std::io::ErrorKind::PermissionDenied => {
                tracing::warn!(target: ACTIVITY_TARGET, %err, "{}", t("updates.no_permission"));
            }
            Err(err) => {
                tracing::warn!(target: ACTIVITY_TARGET, %err, "{}", t("updates.failed"));
            }
        }
    }
}

/// Lanza la comprobación si está activada y es una compilación publicada.
/// La versión instalada llega por `installed` para avisar en la ventana.
#[cfg(not(feature = "msstore"))]
pub fn check_in_background(
    settings: &Updates,
    cache_dir: std::path::PathBuf,
    installed: futures::channel::mpsc::UnboundedSender<String>,
) {
    // Las compilaciones de desarrollo no se reemplazan solas.
    if !settings.check || cfg!(debug_assertions) {
        return;
    }
    let repo = settings.repo.clone();
    let spawned = std::thread::Builder::new()
        .name("freekraken-updates".into())
        .spawn(move || {
            let result = builtin::check_and_install(repo.as_deref(), &cache_dir);
            builtin::report(&result);
            if let Ok(Some(version)) = result {
                let _ = installed.unbounded_send(version);
            }
        });
    if let Err(err) = spawned {
        tracing::warn!(%err, "no se pudo lanzar la comprobación de actualizaciones");
    }
}

/// Búsqueda manual para «Acerca de» (no en compilaciones de desarrollo).
#[cfg(not(feature = "msstore"))]
pub fn support(cache_dir: std::path::PathBuf) -> UpdateSupport {
    if cfg!(debug_assertions) {
        return UpdateSupport::Unavailable;
    }
    UpdateSupport::Builtin(std::sync::Arc::new(move |repo| {
        let result = builtin::check_and_install(repo, &cache_dir);
        builtin::report(&result);
        result.map_err(|err| builtin::describe(&err))
    }))
}

#[cfg(feature = "msstore")]
use freekraken_updater as _;

/// En la tienda de Microsoft las actualizaciones las gestiona la tienda.
#[cfg(feature = "msstore")]
pub fn check_in_background(
    _settings: &Updates,
    _cache_dir: std::path::PathBuf,
    _installed: futures::channel::mpsc::UnboundedSender<String>,
) {
}

#[cfg(feature = "msstore")]
pub fn support(_cache_dir: std::path::PathBuf) -> UpdateSupport {
    UpdateSupport::Store
}

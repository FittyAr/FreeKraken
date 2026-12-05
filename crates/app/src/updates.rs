//! Actualizaciones automáticas propias.
//!
//! Al arrancar, en un hilo aparte, se consulta la última release estable;
//! si es más nueva se descarga el paquete del sistema, se verifica su firma
//! minisign con la clave pública incluida en la app y se reemplaza el
//! ejecutable. La versión nueva se usa en el siguiente arranque. No se envía
//! ningún dato de uso. La compilación para la tienda de Microsoft
//! (`--features msstore`) no incluye esto: se actualiza por la tienda.

use freekraken_settings::Updates;

/// Clave pública con la que se firman las releases.
#[cfg(not(feature = "msstore"))]
const PUBLIC_KEY: &str = include_str!("../../../packaging/minisign.pub");

/// Lanza la comprobación si está activada y es una compilación publicada.
#[cfg(not(feature = "msstore"))]
pub fn check_in_background(settings: &Updates, cache_dir: std::path::PathBuf) {
    use freekraken_i18n::{t, t_with};
    use freekraken_telemetry::ACTIVITY_TARGET;

    // Las compilaciones de desarrollo no se reemplazan solas.
    if !settings.check || cfg!(debug_assertions) {
        return;
    }
    let repo = settings
        .repo
        .clone()
        .filter(|r| !r.trim().is_empty())
        .unwrap_or_else(|| freekraken_updater::DEFAULT_REPO.to_owned());
    let updater =
        match freekraken_updater::Updater::new(&repo, PUBLIC_KEY, env!("CARGO_PKG_VERSION")) {
            Ok(updater) => updater,
            Err(err) => {
                tracing::debug!(%err, "actualizador no disponible");
                return;
            }
        };
    let spawned = std::thread::Builder::new()
        .name("freekraken-updates".into())
        .spawn(move || {
            let run = || -> freekraken_updater::Result<Option<String>> {
                let Some(release) = updater.check()? else {
                    return Ok(None);
                };
                let package = updater.download(&release, &cache_dir.join("updates"))?;
                let exe = std::env::current_exe()?;
                updater.install(&package, &exe)?;
                let _ = std::fs::remove_file(&package);
                Ok(Some(release.version.to_string()))
            };
            match run() {
                Ok(Some(version)) => tracing::info!(
                    target: ACTIVITY_TARGET,
                    "{}",
                    t_with("updates.ready", &[("version", &version)])
                ),
                Ok(None) => {}
                Err(freekraken_updater::UpdateError::Io(err))
                    if err.kind() == std::io::ErrorKind::PermissionDenied =>
                {
                    tracing::warn!(target: ACTIVITY_TARGET, %err, "{}", t("updates.no_permission"));
                }
                Err(err) => {
                    tracing::warn!(target: ACTIVITY_TARGET, %err, "{}", t("updates.failed"));
                }
            }
        });
    if let Err(err) = spawned {
        tracing::warn!(%err, "no se pudo lanzar la comprobación de actualizaciones");
    }
}

#[cfg(feature = "msstore")]
use freekraken_updater as _;

/// En la tienda de Microsoft las actualizaciones las gestiona la tienda.
#[cfg(feature = "msstore")]
pub fn check_in_background(_settings: &Updates, _cache_dir: std::path::PathBuf) {}

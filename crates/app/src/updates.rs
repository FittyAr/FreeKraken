//! Actualizaciones automáticas con Velopack.
//!
//! Solo funcionan en instalaciones hechas con el instalador; en modo
//! portable o al ejecutar desde el código fuente no se hace nada. La
//! comprobación consulta el canal de releases y no envía datos de uso.

use freekraken_i18n::{t, t_with};
use freekraken_settings::Updates;
use freekraken_telemetry::ACTIVITY_TARGET;
use velopack::sources::{GithubSource, HttpSource, UpdateSource};
use velopack::{UpdateCheck, UpdateManager};

/// Releases del proyecto.
const DEFAULT_REPO: &str = "https://github.com/FittyAr/FreeKraken";

/// Ganchos del instalador (instalación, desinstalación…) y actualización
/// descargada pendiente. Debe ser lo primero de `main`: en esos casos el
/// proceso termina o se reinicia aquí.
pub fn handle_installer_hooks() {
    let mut app = velopack::VelopackApp::build();
    #[cfg(target_os = "windows")]
    let mut app = app
        .on_after_install_fast_callback(|_| register_url_scheme(true))
        .on_after_update_fast_callback(|_| register_url_scheme(true))
        .on_before_uninstall_fast_callback(|_| register_url_scheme(false));
    app.run();
}

/// Registra (o quita) el manejador de enlaces `freekraken://` para el
/// usuario actual. En Linux lo hace el archivo `.desktop` y en macOS el
/// `Info.plist` del paquete.
#[cfg(target_os = "windows")]
fn register_url_scheme(install: bool) {
    const KEY: &str = r"HKCU\Software\Classes\freekraken";
    let reg = |args: &[&str]| {
        let _ = std::process::Command::new("reg").args(args).status();
    };
    if !install {
        reg(&["delete", KEY, "/f"]);
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let command = format!("\"{}\" \"%1\"", exe.display());
    reg(&["add", KEY, "/ve", "/d", "URL:FreeKraken", "/f"]);
    reg(&["add", KEY, "/v", "URL Protocol", "/d", "", "/f"]);
    let open = format!(r"{KEY}\shell\open\command");
    reg(&["add", &open, "/ve", "/d", &command, "/f"]);
}

fn source(settings: &Updates) -> Box<dyn UpdateSource> {
    match settings
        .url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        Some(url) if url.starts_with("https://github.com/") => {
            Box::new(GithubSource::new(url, None, false))
        }
        Some(url) => Box::new(HttpSource::new(url)),
        None => Box::new(GithubSource::new(DEFAULT_REPO, None, false)),
    }
}

/// Busca y descarga la actualización en un hilo aparte; se instala en el
/// siguiente arranque ([`handle_installer_hooks`]).
pub fn check_in_background(settings: &Updates) {
    if !settings.check {
        return;
    }
    let manager = match UpdateManager::new_boxed(source(settings), None, None) {
        Ok(manager) => manager,
        // Sin instalador (portable o desarrollo): nada que actualizar.
        Err(err) => {
            tracing::debug!(%err, "actualizaciones no disponibles");
            return;
        }
    };
    if manager.get_is_portable() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("freekraken-updates".into())
        .spawn(move || {
            if let Err(err) = check_and_download(&manager) {
                tracing::warn!(target: ACTIVITY_TARGET, %err, "{}", t("updates.failed"));
            }
        });
    if let Err(err) = spawned {
        tracing::warn!(%err, "no se pudo lanzar la comprobación de actualizaciones");
    }
}

fn check_and_download(manager: &UpdateManager) -> Result<(), velopack::Error> {
    let UpdateCheck::UpdateAvailable(update) = manager.check_for_updates()? else {
        return Ok(());
    };
    let version = update.TargetFullRelease.Version.clone();
    manager.download_updates(&update, None)?;
    tracing::info!(
        target: ACTIVITY_TARGET,
        "{}",
        t_with("updates.ready", &[("version", &version)])
    );
    Ok(())
}

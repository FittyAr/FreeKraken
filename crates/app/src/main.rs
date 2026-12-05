//! Punto de entrada de FreeKraken.

extern crate gpui_kit as gpui;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Context as _;
use clap::Parser;
use freekraken_db::Database;
use freekraken_settings::{AppPaths, Settings};
use freekraken_telemetry::audit::{NewAudit, Origin};
use freekraken_telemetry::{
    ACTIVITY_TARGET, Auditor, TelemetryConfig, TelemetryGuard, UsageEvent, UsageRecorder,
};
use freekraken_workspace::{Services, Workspace};
use gpui::component::TitleBar;
use gpui::{AppContext as _, Bounds, WindowBounds, WindowDecorations, WindowOptions, px, size};

const DAY_MS: i64 = 86_400_000;

/// Cliente Git de escritorio libre.
#[derive(Debug, Parser)]
#[command(name = "freekraken", version, about)]
struct Cli {
    /// Guarda configuración, datos y caché bajo este directorio (modo portable).
    #[arg(long, value_name = "DIR")]
    data_dir: Option<PathBuf>,

    /// Imprime el esquema JSON de `settings.toml` y termina.
    #[arg(long)]
    print_settings_schema: bool,

    /// Repos a abrir en pestañas. Sin rutas se restaura la sesión anterior.
    #[arg(value_name = "RUTA")]
    paths: Vec<PathBuf>,
}

struct Bootstrap {
    services: Services,
    settings: Settings,
    telemetry: TelemetryGuard,
}

fn main() -> anyhow::Result<()> {
    // Lanzado por git o ssh como askpass: responder y salir.
    if let Some(code) = freekraken_askpass::client_main() {
        std::process::exit(code);
    }
    let started = Instant::now();
    let cli = Cli::parse();

    if cli.print_settings_schema {
        #[allow(clippy::print_stdout)]
        {
            println!("{}", freekraken_settings::json_schema());
        }
        return Ok(());
    }

    let boot = bootstrap(&cli)?;
    let services = boot.services.clone();
    let settings = boot.settings.clone();
    let initial_paths: Vec<PathBuf> = cli
        .paths
        .iter()
        .map(|p| std::path::absolute(p).unwrap_or_else(|_| p.clone()))
        .collect();

    gpui::application()
        .with_assets(freekraken_ui::FreeKrakenAssets)
        .run(move |cx| {
            freekraken_ui::init(cx);
            freekraken_workspace::init(cx);
            freekraken_ui::apply_theme(settings.appearance.theme, None, cx);

            let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(800.), px(500.))),
                app_id: Some("dev.freekraken.FreeKraken".into()),
                // La barra de título la dibuja la app (pestañas, menú).
                window_decorations: Some(WindowDecorations::Client),
                ..TitleBar::window_options()
            };
            let services = services.clone();
            let settings = settings.clone();
            let initial_paths = initial_paths.clone();
            let opened = gpui::open_window(options, cx, move |window, cx| {
                cx.new(|cx| {
                    let mut workspace = Workspace::new(services, settings, window, cx);
                    if initial_paths.is_empty() {
                        workspace.restore_session(window, cx);
                    } else {
                        workspace.open_paths(initial_paths, window, cx);
                    }
                    workspace
                })
            });
            if let Err(err) = opened {
                tracing::error!(%err, "no se pudo abrir la ventana principal");
                cx.quit();
                return;
            }
            cx.activate(true);

            let startup_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            tracing::info!(
                target: ACTIVITY_TARGET,
                duration_ms = startup_ms,
                "{}",
                freekraken_i18n::t("activity.started")
            );
            boot.services.usage.record(&UsageEvent::AppStarted {
                version: env!("CARGO_PKG_VERSION"),
                os: std::env::consts::OS,
                arch: std::env::consts::ARCH,
                startup_ms,
            });
        });

    drop(boot.telemetry);
    Ok(())
}

fn bootstrap(cli: &Cli) -> anyhow::Result<Bootstrap> {
    let paths = match &cli.data_dir {
        Some(dir) => AppPaths::under(dir),
        None => AppPaths::from_system().context("no se encontró el directorio de usuario")?,
    };
    paths
        .ensure()
        .context("no se pudieron crear los directorios de la aplicación")?;

    let (settings, settings_error) = match freekraken_settings::load(&paths.settings_file()) {
        Ok(settings) => (settings, None),
        Err(err) => (Settings::default(), Some(err)),
    };

    let db = Arc::new(
        Database::open(&paths.database_file()).context("no se pudo abrir la base de datos")?,
    );

    let privacy = &settings.privacy;
    let telemetry = freekraken_telemetry::init(TelemetryConfig {
        logs_dir: paths.logs_dir(),
        filter: settings.logging.level.clone(),
        json: settings.logging.json,
        retention_days: settings.logging.retention_days,
        release: concat!("freekraken@", env!("CARGO_PKG_VERSION")),
        otlp_endpoint: privacy
            .telemetry
            .enabled
            .then(|| privacy.otlp_endpoint.clone())
            .flatten(),
        crash_dsn: privacy
            .crash_reports
            .enabled
            .then(|| privacy.crash_dsn.clone())
            .flatten(),
        activity_sink: Some(Box::new(db.clone())),
    })?;

    if let Some(err) = settings_error {
        tracing::warn!(%err, "settings.toml inválido; se usan los valores por defecto");
    }
    let locale = freekraken_i18n::init(settings.general.locale.as_deref());
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        locale,
        data_dir = %paths.data_dir.display(),
        "FreeKraken arrancando"
    );

    purge_old_logs(&db, &settings);

    let auditor = Auditor::new(db.clone());
    auditor.record(NewAudit {
        origin: Some(Origin::System),
        operation: "app_started".into(),
        ..NewAudit::default()
    });

    let (askpass_env, askpass) = start_askpass();
    let services = Services {
        usage: UsageRecorder::new(db.clone(), privacy.telemetry.enabled),
        auditor,
        paths,
        db,
        watch_files: true,
        git_env: askpass_env,
        git_trash: true,
        askpass,
        tokens: std::sync::Arc::new(freekraken_hosting::KeyringStore),
    };
    Ok(Bootstrap {
        services,
        settings,
        telemetry,
    })
}

/// Arranca el servidor de askpass. Sin él, git usa solo los credential
/// helpers y ssh-agent (y falla si necesita preguntar).
fn start_askpass() -> (
    Vec<(String, String)>,
    Option<freekraken_workspace::AskpassRequests>,
) {
    let program = match std::env::current_exe() {
        Ok(program) => program,
        Err(err) => {
            tracing::warn!(%err, "sin askpass: no se conoce la ruta del ejecutable");
            return (Vec::new(), None);
        }
    };
    let (tx, rx) = futures::channel::mpsc::unbounded();
    match freekraken_askpass::AskpassServer::start(program, move |request| {
        let _ = tx.unbounded_send(request);
    }) {
        Ok(server) => (
            server.env(),
            Some(freekraken_workspace::AskpassRequests::new(rx)),
        ),
        Err(err) => {
            tracing::warn!(%err, "sin askpass");
            (Vec::new(), None)
        }
    }
}

/// Aplica la retención configurada al Activity Log y a la auditoría.
fn purge_old_logs(db: &Database, settings: &Settings) {
    let now = freekraken_db::now_ms();
    let activity_cutoff = now - i64::from(settings.privacy.activity_log_retention_days) * DAY_MS;
    // La auditoría conserva como mínimo un día (lo exige la base).
    let audit_days = settings.privacy.audit_log_retention_days.max(1);
    let audit_cutoff = now - i64::from(audit_days) * DAY_MS;
    if let Err(err) = freekraken_db::activity::purge_older_than(db, activity_cutoff) {
        tracing::warn!(%err, "no se pudo purgar el Activity Log");
    }
    if let Err(err) = freekraken_db::audit::purge_older_than(db, audit_cutoff) {
        tracing::warn!(%err, "no se pudo purgar la auditoría");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_is_well_formed() {
        use clap::CommandFactory as _;
        Cli::command().debug_assert();
    }

    #[test]
    fn purge_keeps_recent_entries() {
        let db = Database::open_in_memory().unwrap();
        let now = freekraken_db::now_ms();
        for at_ms in [now - 400 * DAY_MS, now] {
            freekraken_db::audit::insert(
                &db,
                &NewAudit {
                    at_ms,
                    operation: "x".into(),
                    ..NewAudit::default()
                },
            )
            .unwrap();
        }
        purge_old_logs(&db, &Settings::default());
        assert_eq!(freekraken_db::audit::latest(&db, 10).unwrap().len(), 1);
    }
}

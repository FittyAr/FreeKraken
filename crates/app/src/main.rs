//! Punto de entrada de FreeKraken.

// En Windows, sin ventana de consola junto a la app (las compilaciones de
// desarrollo la conservan para ver los logs).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

extern crate gpui_kit as gpui;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::Context as _;
use clap::Parser;
use freekraken_db::Database;
use freekraken_settings::{AppPaths, Settings};
use freekraken_telemetry::audit::{NewAudit, Origin};
use freekraken_telemetry::{
    ACTIVITY_TARGET, Auditor, Collector, ConsentFlag, TelemetryConfig, TelemetryGuard, UsageEvent,
    UsageRecorder,
};
use freekraken_workspace::{ProfileHost, Profiles, Services, Workspace};
use gpui::component::TitleBar;
use gpui::{
    AppContext as _, WindowBackgroundAppearance, WindowDecorations, WindowOptions, px, size,
};

mod console;
mod notices;
mod plugin_cli;
mod updates;

const DAY_MS: i64 = 86_400_000;

/// Cliente Git de escritorio libre.
#[derive(Debug, Parser)]
#[command(name = "freekraken", version, about)]
struct Cli {
    /// Guarda configuración, datos y caché bajo este directorio (modo portable).
    #[arg(long, value_name = "DIR")]
    data_dir: Option<PathBuf>,

    /// Perfil: configuración, cuentas, repos recientes y sesión propios
    /// (por ejemplo, `trabajo` y `personal`).
    #[arg(long, value_name = "NOMBRE", value_parser = parse_profile)]
    profile: Option<String>,

    /// Abre otra ventana independiente aunque ya haya una abierta.
    #[arg(long)]
    new_instance: bool,

    /// Imprime el esquema JSON de `settings.toml` y termina.
    #[arg(long)]
    print_settings_schema: bool,

    /// Activa o desactiva la actualización automática y termina. La usan
    /// los instaladores para guardar lo que eligió el usuario.
    #[arg(long, value_name = "on|off")]
    auto_update: Option<Switch>,

    /// Repos a abrir en pestañas o enlaces `freekraken://`. Sin argumentos
    /// se restaura la sesión anterior (o se trae al frente la ventana
    /// abierta).
    #[arg(value_name = "RUTA|ENLACE")]
    paths: Vec<String>,

    #[command(subcommand)]
    command: Option<Command>,
}

/// Subcomandos (lo mismo que las rutas y los enlaces, más explícito).
#[derive(Debug, clap::Subcommand)]
enum Command {
    /// Abre repos en pestañas.
    Open {
        #[arg(value_name = "RUTA", required = true)]
        paths: Vec<String>,
    },
    /// Abre el diálogo de clonado con la URL (u `owner/nombre`, que se
    /// busca en las cuentas conectadas) y la rama. No clona sin confirmar.
    Clone {
        /// Rama que se clona.
        #[arg(short = 'b', long, value_name = "RAMA")]
        branch: Option<String>,
        #[arg(value_name = "URL|OWNER/NOMBRE")]
        target: String,
    },
    /// Crear, comprobar y empaquetar plugins (no abre la ventana).
    #[command(subcommand)]
    Plugin(plugin_cli::PluginCommand),
}

/// Lo que piden los argumentos.
fn requests_of(cli: &Cli, cwd: &Path) -> anyhow::Result<Vec<freekraken_launcher::Request>> {
    match &cli.command {
        Some(Command::Open { paths }) => Ok(freekraken_launcher::parse_args(paths, cwd)),
        Some(Command::Clone { branch, target }) => {
            freekraken_launcher::clone_request(target, branch.clone())
                .map(|request| vec![request])
                .ok_or_else(|| anyhow::anyhow!("destino de clonado o rama no válidos: {target}"))
        }
        Some(Command::Plugin(_)) => Ok(Vec::new()),
        None => Ok(freekraken_launcher::parse_args(&cli.paths, cwd)),
    }
}

/// Valor de una opción que se enciende o se apaga.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Switch {
    On,
    Off,
}

/// Guarda `updates.check` en las preferencias, sin tocar el resto.
fn set_auto_update(paths: &AppPaths, on: bool) -> anyhow::Result<()> {
    paths
        .ensure()
        .context("no se pudieron crear los directorios de la aplicación")?;
    let file = paths.settings_file();
    let mut settings = freekraken_settings::load(&file)
        .with_context(|| format!("{} no es válido", file.display()))?;
    settings.updates.check = on;
    freekraken_settings::save(&file, &settings)
        .with_context(|| format!("no se pudo guardar {}", file.display()))
}

/// Nombre de perfil: letras, números, `-` y `_`.
fn parse_profile(name: &str) -> Result<String, String> {
    freekraken_settings::validate_profile_name(name)
}

/// Lo que es de la ventana y no del perfil: se conserva al cambiar de
/// perfil.
struct WindowHooks {
    instance: SingleInstance,
    update_events: freekraken_workspace::UpdateEvents,
    restart: freekraken_workspace::RestartHook,
}

struct Bootstrap {
    services: Services,
    settings: Settings,
    telemetry: TelemetryGuard,
}

/// Registro de actividad que escribe en la base del perfil en uso: al
/// cambiar de perfil se redirige sin reiniciar los logs.
#[derive(Clone)]
struct ActivityRouter(Arc<std::sync::Mutex<Arc<Database>>>);

impl ActivityRouter {
    fn new(db: Arc<Database>) -> Self {
        Self(Arc::new(std::sync::Mutex::new(db)))
    }

    fn point_to(&self, db: Arc<Database>) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = db;
    }
}

impl freekraken_telemetry::ActivitySink for ActivityRouter {
    fn record(&self, entry: freekraken_db::activity::NewActivity) {
        let db = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        freekraken_telemetry::ActivitySink::record(&db, entry);
    }
}

/// Socket de la instancia única, que sigue al perfil en uso (`tx` es `None`
/// con `--new-instance`).
#[derive(Clone)]
struct SingleInstance {
    tx: Option<futures::channel::mpsc::UnboundedSender<Vec<freekraken_launcher::Request>>>,
    listening: Arc<std::sync::Mutex<Option<freekraken_launcher::Listening>>>,
}

impl SingleInstance {
    fn keep(&self, listening: freekraken_launcher::Listening) {
        *self
            .listening
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(listening);
    }

    /// Suelta el socket del perfil anterior y escucha en el de `data_dir`.
    /// Si otra ventana ya tiene ese perfil, esta se queda sin socket.
    fn follow(&self, data_dir: &Path) {
        let Some(tx) = &self.tx else { return };
        let mut slot = self
            .listening
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        drop(slot.take());
        let tx = tx.clone();
        let on_request = move |requests| {
            let _ = tx.unbounded_send(requests);
        };
        match freekraken_launcher::listen(data_dir, on_request) {
            Ok(listening) => *slot = listening,
            Err(err) => tracing::warn!(%err, "sin instancia única para el perfil"),
        }
    }
}

/// Reinicio tras una actualización: suelta la instancia única (para que la
/// nueva no le pase sus peticiones a esta) y arranca el ejecutable instalado
/// con el mismo directorio de datos y el perfil en uso, que restaura la
/// sesión.
fn restart_hook(
    data_dir: Option<&Path>,
    instance: SingleInstance,
) -> freekraken_workspace::RestartHook {
    let data_dir = data_dir.and_then(|dir| resolve_data_dir(dir).ok());
    Arc::new(move |profile: Option<&str>| {
        let exe = std::env::current_exe()?;
        drop(
            instance
                .listening
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take(),
        );
        std::process::Command::new(exe)
            .args(restart_args(data_dir.as_deref(), profile))
            .spawn()
            .map(drop)
    })
}

/// Argumentos del reinicio: sin rutas, para que se restaure la sesión.
fn restart_args(data_dir: Option<&Path>, profile: Option<&str>) -> Vec<std::ffi::OsString> {
    let mut args = Vec::new();
    if let Some(dir) = data_dir {
        args.push("--data-dir".into());
        args.push(dir.as_os_str().to_owned());
    }
    if let Some(profile) = profile {
        args.push("--profile".into());
        args.push(profile.into());
    }
    args
}

/// Almacenes del llavero del perfil en `paths`: cada perfil guarda sus
/// tokens, claves de IA y credenciales de git aparte.
fn keyring_stores(
    paths: &AppPaths,
    profile: Option<&str>,
) -> (
    Arc<dyn freekraken_hosting::TokenStore>,
    Arc<dyn freekraken_ai::KeyStore>,
    freekraken_askpass::SavedCredentials,
) {
    let service = freekraken_settings::keyring_service(paths, profile);
    (
        Arc::new(freekraken_hosting::KeyringStore::new(service.clone())),
        Arc::new(freekraken_ai::KeyringKeys::new(service.clone())),
        freekraken_askpass::SavedCredentials::new(Arc::new(
            freekraken_askpass::KeyringSecrets::new(service),
        )),
    )
}

/// Ventana principal: barra de título propia y, en Linux, fondo transparente
/// para la franja de sombra y redimensionado que deja el marco.
/// Abre con el tamaño y la posición de la última sesión, si caben.
fn window_options(db: &Database, cx: &gpui::App) -> WindowOptions {
    let min = size(px(800.), px(500.));
    let bounds =
        freekraken_workspace::initial_window_bounds(db, size(px(1280.), px(800.)), min, cx);
    WindowOptions {
        window_bounds: Some(bounds),
        window_min_size: Some(min),
        app_id: Some("dev.freekraken.FreeKraken".into()),
        // La barra de título la dibuja la app (pestañas, menú).
        window_decorations: Some(WindowDecorations::Client),
        // Con la ventana opaca, la franja de 20 px se vería negra.
        window_background: if cfg!(target_os = "linux") {
            WindowBackgroundAppearance::Transparent
        } else {
            WindowBackgroundAppearance::Opaque
        },
        ..TitleBar::window_options()
    }
}

impl WindowHooks {
    /// Ganchos de la ventana y el emisor por el que el actualizador avisa
    /// de la versión instalada.
    fn new(
        cli: &Cli,
        instance: SingleInstance,
    ) -> (Self, futures::channel::mpsc::UnboundedSender<String>) {
        let (installed_tx, installed_rx) = futures::channel::mpsc::unbounded();
        let hooks = Self {
            update_events: freekraken_workspace::UpdateEvents::new(installed_rx),
            restart: restart_hook(cli.data_dir.as_deref(), instance.clone()),
            instance,
        };
        (hooks, installed_tx)
    }
}

/// Instancia única: si ya hay una ventana para estos datos, se le pasan las
/// peticiones y devuelve `None` (esta ejecución termina).
fn single_instance(
    cli: &Cli,
    paths: &freekraken_settings::AppPaths,
    requests: &[freekraken_launcher::Request],
    incoming_tx: futures::channel::mpsc::UnboundedSender<Vec<freekraken_launcher::Request>>,
) -> Option<SingleInstance> {
    let instance = SingleInstance {
        tx: (!cli.new_instance).then(|| incoming_tx.clone()),
        listening: Arc::default(),
    };
    if let Some(tx) = &instance.tx {
        let tx = tx.clone();
        let on_request = move |requests| {
            let _ = tx.unbounded_send(requests);
        };
        match freekraken_launcher::acquire(&paths.data_dir, requests, on_request) {
            Ok(freekraken_launcher::Instance::Secondary) => return None,
            Ok(freekraken_launcher::Instance::Primary(listening)) => instance.keep(listening),
            // Sin socket se sigue sin instancia única.
            Err(err) => eprintln_warning(&err),
        }
    }
    // Solo quedan los emisores de la instancia: sin ella, el canal se cierra.
    drop(incoming_tx);
    Some(instance)
}

/// Lee los argumentos. `--help`, `--version` y los errores de uso imprimen en
/// la consola desde la que se lanzó la app y terminan.
fn parse_cli() -> Cli {
    Cli::try_parse().unwrap_or_else(|error| {
        console::attach_parent();
        error.exit()
    })
}

fn main() -> anyhow::Result<()> {
    // Lanzado por git o ssh como askpass: responder y salir.
    if let Some(code) = freekraken_askpass::client_main() {
        std::process::exit(code);
    }
    let started = Instant::now();
    let cli = parse_cli();
    if let Some(Command::Plugin(command)) = cli.command {
        console::attach_parent();
        return plugin_cli::run(command);
    }

    if cli.print_settings_schema {
        console::attach_parent();
        #[allow(clippy::print_stdout)]
        {
            println!("{}", freekraken_settings::json_schema());
        }
        return Ok(());
    }

    let root = root_paths(&cli)?;
    let paths = freekraken_settings::profile_paths(&root, cli.profile.as_deref());
    if let Some(switch) = cli.auto_update {
        return set_auto_update(&paths, switch == Switch::On);
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let requests = requests_of(&cli, &cwd)?;
    let (incoming_tx, mut incoming) = futures::channel::mpsc::unbounded();
    let url_tx = incoming_tx.clone();
    let Some(instance) = single_instance(&cli, &paths, &requests, incoming_tx) else {
        return Ok(());
    };

    let (window_hooks, installed_tx) = WindowHooks::new(&cli, instance);
    let boot = bootstrap(paths, root, cli.profile.clone(), window_hooks)?;
    let services = boot.services.clone();
    let settings = boot.settings.clone();
    updates::check_in_background(
        &settings.updates,
        services.paths.cache_dir.clone(),
        installed_tx,
    );
    let restore = requests
        .iter()
        .all(|r| matches!(r, freekraken_launcher::Request::Focus));

    let app = gpui::application().with_assets(freekraken_ui::FreeKrakenAssets);
    forward_open_urls(&app, url_tx);
    app.run(move |cx| {
        freekraken_ui::init(cx);
        freekraken_workspace::init(cx);
        apply_startup_theme(&services, &settings, cx);

        let options = window_options(&services.db, cx);
        let services = services.clone();
        let settings = settings.clone();
        let requests = requests.clone();
        let opened = gpui::open_window(options, cx, move |window, cx| {
            cx.new(|cx| {
                let init = move |workspace: &mut Workspace,
                                 window: &mut gpui::Window,
                                 cx: &mut gpui::Context<Workspace>| {
                    if restore {
                        workspace.restore_session(window, cx);
                    } else {
                        workspace.handle_requests(requests, window, cx);
                    }
                };
                ProfileHost::new(services, settings, init, window, cx)
            })
        });
        let (handle, host) = match opened {
            Ok(opened) => opened,
            Err(err) => {
                tracing::error!(%err, "no se pudo abrir la ventana principal");
                cx.quit();
                return;
            }
        };
        // Peticiones de otras ejecuciones (rutas, enlaces), al workspace del
        // perfil en uso.
        cx.spawn(async move |cx| {
            use futures::StreamExt as _;
            while let Some(requests) = incoming.next().await {
                let host = host.clone();
                let _ = cx.update_window(handle, move |_, window, cx| {
                    let workspace = host.read(cx).workspace().clone();
                    workspace.update(cx, |ws, cx| ws.handle_requests(requests, window, cx));
                });
            }
        })
        .detach();
        cx.activate(true);

        let startup_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        tracing::info!(
            target: ACTIVITY_TARGET,
            duration_ms = startup_ms,
            "{}",
            freekraken_i18n::t("activity.started")
        );
        boot.services
            .usage
            .record(&UsageEvent::AppStarted { startup_ms });
    });

    drop(boot.telemetry);
    Ok(())
}

/// En macOS los enlaces `freekraken://` llegan como eventos, no como
/// argumentos: se reenvían a la cola de peticiones.
fn forward_open_urls(
    app: &gpui::Application,
    tx: futures::channel::mpsc::UnboundedSender<Vec<freekraken_launcher::Request>>,
) {
    app.on_open_urls(move |urls| {
        let requests: Vec<_> = urls
            .iter()
            .filter_map(|url| freekraken_launcher::parse_link(url))
            .collect();
        if !requests.is_empty() {
            let _ = tx.unbounded_send(requests);
        }
    });
}

/// Tema guardado y vigilancia de la carpeta de temas propios: al (re)cargarla
/// se vuelve a aplicar el elegido por si es uno de ellos.
fn apply_startup_theme(services: &Services, settings: &Settings, cx: &mut gpui::App) {
    let appearance = settings.appearance.clone();
    freekraken_ui::apply_appearance(
        appearance.theme,
        appearance.custom_theme.as_deref(),
        None,
        cx,
    );
    freekraken_ui::set_notification_position(appearance.notification_position, cx);
    freekraken_ui::watch_user_themes(services.paths.themes_dir(), cx, move |cx| {
        if let Some(name) = appearance.custom_theme.as_deref() {
            freekraken_ui::apply_named_theme(name, None, cx);
        }
    });
}

/// Directorios del perfil predeterminado según `--data-dir` (los perfiles
/// cuelgan de ellos).
fn root_paths(cli: &Cli) -> anyhow::Result<AppPaths> {
    match &cli.data_dir {
        Some(dir) => Ok(AppPaths::under(&resolve_data_dir(dir)?)),
        None => AppPaths::from_system().context("no se encontró el directorio de usuario"),
    }
}

/// Ruta canónica de `--data-dir`: la instancia única se identifica por
/// ella, así que `datos`, `./datos` y la ruta completa deben coincidir.
fn resolve_data_dir(dir: &std::path::Path) -> anyhow::Result<std::path::PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("no se pudo crear {}", dir.display()))?;
    dunce::canonicalize(dir).with_context(|| format!("no se pudo resolver {}", dir.display()))
}

/// Aviso antes de que existan los logs.
#[allow(clippy::print_stderr, reason = "aún no hay logs a los que escribir")]
fn eprintln_warning(err: &std::io::Error) {
    eprintln!("FreeKraken: sin instancia única ({err})");
}

const RELEASE: &str = concat!("freekraken@", env!("CARGO_PKG_VERSION"));

/// Servidor de telemetría del proyecto. Lo pone el flujo de release al
/// compilar; las compilaciones locales no lo traen y no envían nada.
const PROJECT_COLLECTOR: Option<&str> = option_env!("FREEKRAKEN_TELEMETRY_DSN");

/// El servidor configurado en las preferencias o, si no hay, el del proyecto.
fn collector(configured: Option<&str>) -> Option<Collector> {
    configured
        .filter(|dsn| !dsn.trim().is_empty())
        .or(PROJECT_COLLECTOR)
        .and_then(Collector::from_dsn)
}

/// Preferencias de un perfil (con su error si el archivo no es válido) y
/// su base de datos.
fn open_profile_data(
    paths: &AppPaths,
) -> anyhow::Result<(
    Settings,
    Option<freekraken_settings::SettingsError>,
    Arc<Database>,
)> {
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
    Ok((settings, settings_error, db))
}

/// Cargador de perfiles para cambiar sin reiniciar: abre los datos del
/// perfil pedido y reutiliza lo que es de la ventana (askpass, consentimiento
/// de errores, actualizador). El registro de actividad pasa a su base.
fn profile_loader(
    root: AppPaths,
    template: Services,
    router: ActivityRouter,
    collector: Option<Collector>,
    instance: SingleInstance,
) -> freekraken_workspace::ProfileLoader {
    Arc::new(move |profile: Option<&str>| {
        let paths = freekraken_settings::profile_paths(&root, profile);
        let (settings, settings_error, db) = open_profile_data(&paths)?;
        instance.follow(&paths.data_dir);
        let (tokens, ai_keys, git_credentials) = keyring_stores(&paths, profile);
        if let Some(err) = settings_error {
            tracing::warn!(%err, "settings.toml inválido; se usan los valores por defecto");
        }
        purge_old_logs(&db, &settings);
        router.point_to(db.clone());
        let usage = UsageRecorder::new(db.clone(), settings.privacy.telemetry.enabled);
        if let Some(collector) = &collector {
            freekraken_telemetry::start_uploads(&usage, collector, RELEASE);
        }
        let services = Services {
            auditor: Auditor::new(db.clone()),
            usage,
            paths,
            db,
            askpass: None,
            tokens,
            ai_keys,
            git_credentials,
            ..template.clone()
        };
        Ok((services, settings))
    })
}

fn bootstrap(
    paths: AppPaths,
    root: AppPaths,
    profile: Option<String>,
    hooks: WindowHooks,
) -> anyhow::Result<Bootstrap> {
    let (settings, settings_error, db) = open_profile_data(&paths)?;

    let router = ActivityRouter::new(db.clone());
    let privacy = &settings.privacy;
    let collector = collector(privacy.collector_dsn.as_deref());
    let crash_reports = ConsentFlag::new(privacy.crash_reports.enabled);
    let telemetry = freekraken_telemetry::init(TelemetryConfig {
        logs_dir: paths.logs_dir(),
        filter: settings.logging.level.clone(),
        json: settings.logging.json,
        retention_days: settings.logging.retention_days,
        release: RELEASE,
        collector: collector.clone(),
        crash_reports: crash_reports.clone(),
        activity_sink: Some(Box::new(router.clone())),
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

    let usage = UsageRecorder::new(db.clone(), privacy.telemetry.enabled);
    if let Some(collector) = &collector {
        freekraken_telemetry::start_uploads(&usage, collector, RELEASE);
    }

    let (askpass_env, askpass) = start_askpass();
    let cache_dir = paths.cache_dir.clone();
    let (notifier, notice_clicks) = notices::SystemNotifier::new(&paths.data_dir);
    let (tokens, ai_keys, git_credentials) = keyring_stores(&paths, profile.as_deref());
    let services = Services {
        usage,
        crash_reports,
        auditor,
        paths,
        db,
        log_filter: Some(telemetry.filter_setter()),
        watch_files: true,
        spawn_shells: true,
        load_plugins: true,
        synchronous_plugins: false,
        git_env: askpass_env,
        git_trash: true,
        askpass,
        tokens,
        ai_keys,
        git_credentials,
        updates: updates::support(cache_dir),
        notifier: std::sync::Arc::new(notifier),
        notice_clicks: Some(notice_clicks),
        profiles: None,
        update_events: Some(hooks.update_events),
        restart: Some(hooks.restart),
    };
    let load = profile_loader(
        root.clone(),
        services.clone(),
        router,
        collector,
        hooks.instance,
    );
    let services = Services {
        profiles: Some(Profiles {
            root,
            current: profile,
            load,
        }),
        ..services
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

    /// La misma carpeta escrita de dos formas da la misma instancia.
    #[test]
    fn data_dirs_are_resolved_before_naming_the_instance() {
        let dir = tempfile::tempdir().unwrap();
        let full = dir.path().join("datos");
        let relative = dir.path().join("otra").join("..").join("datos");
        let a = resolve_data_dir(&full).unwrap();
        std::fs::create_dir(dir.path().join("otra")).unwrap();
        let b = resolve_data_dir(&relative).unwrap();
        assert_eq!(a, b);
        assert_eq!(
            freekraken_launcher::socket_name(&AppPaths::under(&a).data_dir),
            freekraken_launcher::socket_name(&AppPaths::under(&b).data_dir)
        );
    }

    #[test]
    fn restarts_keep_the_data_dir_and_the_profile() {
        assert!(restart_args(None, None).is_empty());
        let args = restart_args(Some(Path::new("/datos")), Some("trabajo"));
        let cli = Cli::try_parse_from(std::iter::once("freekraken".into()).chain(args)).unwrap();
        assert_eq!(cli.data_dir.as_deref(), Some(Path::new("/datos")));
        assert_eq!(cli.profile.as_deref(), Some("trabajo"));
        assert!(cli.paths.is_empty() && cli.command.is_none());
    }

    #[test]
    fn cli_is_well_formed() {
        use clap::CommandFactory as _;
        Cli::command().debug_assert();
    }

    #[test]
    fn open_and_clone_subcommands_become_requests() {
        use freekraken_launcher::Request;
        let cwd = Path::new("/trabajo");
        let parse = |args: &[&str]| {
            let cli =
                Cli::try_parse_from(std::iter::once("freekraken").chain(args.iter().copied()))
                    .unwrap();
            requests_of(&cli, cwd)
        };
        assert_eq!(
            parse(&["open", "web", "/abs"]).unwrap(),
            vec![
                Request::Open("/trabajo/web".into()),
                Request::Open("/abs".into())
            ]
        );
        assert_eq!(
            parse(&["--profile", "trabajo", "clone", "-b", "dev", "ana/web"]).unwrap(),
            vec![Request::Clone {
                url: "ana/web".into(),
                branch: Some("dev".into()),
            }]
        );
        assert!(parse(&["clone", "file:///etc"]).is_err());
        // Sin subcomando, las rutas de siempre.
        assert_eq!(
            parse(&["web"]).unwrap(),
            vec![Request::Open("/trabajo/web".into())]
        );
    }

    #[test]
    fn plugin_subcommands_and_paths_coexist() {
        let cli = Cli::try_parse_from(["freekraken", "plugin", "check", "mi-plugin"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Plugin(plugin_cli::PluginCommand::Check {
                dir: Some(_)
            }))
        ));
        let cli = Cli::try_parse_from(["freekraken", "/ruta/al/repo"]).unwrap();
        assert!(cli.command.is_none());
        assert_eq!(cli.paths, vec!["/ruta/al/repo".to_owned()]);
    }

    #[test]
    fn plugin_new_and_check_work_from_the_command_line() {
        let dir = tempfile::tempdir().unwrap();
        plugin_cli::run(plugin_cli::PluginCommand::New {
            name: "hola".into(),
            author: "FittyAr".into(),
            dir: Some(dir.path().to_path_buf()),
        })
        .unwrap();
        let plugin = dir.path().join("hola");
        plugin_cli::run(plugin_cli::PluginCommand::Check {
            dir: Some(plugin.clone()),
        })
        .unwrap();
        plugin_cli::run(plugin_cli::PluginCommand::Pack {
            dir: Some(plugin.clone()),
            out: Some(dir.path().join("registro")),
        })
        .unwrap();
        assert!(dir.path().join("registro/registry/index.toml").is_file());
        std::fs::remove_file(plugin.join("main.lua")).unwrap();
        assert!(plugin_cli::run(plugin_cli::PluginCommand::Check { dir: Some(plugin) }).is_err());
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

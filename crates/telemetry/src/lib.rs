//! Observabilidad de FreeKraken.
//!
//! | Señal | Destino | Por defecto |
//! |---|---|---|
//! | Logs técnicos | stderr + archivo rotativo diario | activos |
//! | Activity Log | tabla `activity_log` ([`ACTIVITY_TARGET`]) | activo |
//! | Auditoría | tabla `audit_log` ([`Auditor`]) | activa |
//! | Telemetría de uso | cola local ([`UsageRecorder`]) → logs OTLP al [`Collector`] | **opt-in** |
//! | Reportes de errores | panics depurados → [`Collector`] (protocolo de Sentry) | **opt-in** |
//!
//! Los logs técnicos, el Activity Log y la auditoría nunca salen del equipo.
//! `docs/TELEMETRIA.md` detalla qué se envía.

mod activity;
pub mod audit;
mod collector;
pub mod crash;
pub mod events;
pub mod panic_log;
pub mod support;
#[cfg(feature = "otlp")]
mod upload;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{EnvFilter, Layer, Registry, reload};

pub use activity::{ACTIVITY_TARGET, ActivityLayer, ActivitySink};
pub use audit::Auditor;
pub use collector::Collector;
pub use events::{OperationResult, UsageEvent, UsageRecorder};

/// Consentimiento que se puede cambiar en caliente desde la interfaz.
#[derive(Debug, Clone, Default)]
pub struct ConsentFlag(Arc<AtomicBool>);

impl ConsentFlag {
    pub fn new(enabled: bool) -> Self {
        Self(Arc::new(AtomicBool::new(enabled)))
    }

    pub fn is_enabled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    pub fn set(&self, enabled: bool) {
        self.0.store(enabled, Ordering::Relaxed);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    #[error("filtro de logs inválido «{0}»")]
    Filter(String),
    #[error("no se pudo crear el archivo de logs: {0}")]
    Appender(String),
    #[error("no se pudo instalar el sistema de logs: {0}")]
    Install(String),
}

/// Configuración de arranque.
pub struct TelemetryConfig {
    pub logs_dir: PathBuf,
    pub filter: String,
    pub json: bool,
    pub retention_days: u32,
    pub release: &'static str,
    /// Servidor de telemetría; `None` en las compilaciones que no lo traen.
    pub collector: Option<Collector>,
    /// Consentimiento para los reportes de errores. Se consulta en cada
    /// panic, así que retirarlo tiene efecto inmediato.
    pub crash_reports: ConsentFlag,
    /// Destino del Activity Log.
    pub activity_sink: Option<Box<dyn ActivitySink>>,
}

impl std::fmt::Debug for TelemetryConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryConfig")
            .field("logs_dir", &self.logs_dir)
            .field("filter", &self.filter)
            .field("collector", &self.collector)
            .field("crash_reports", &self.crash_reports.is_enabled())
            .finish_non_exhaustive()
    }
}

struct BoxedSink(Box<dyn ActivitySink>);

impl ActivitySink for BoxedSink {
    fn record(&self, entry: freekraken_db::activity::NewActivity) {
        self.0.record(entry);
    }
}

type Base = tracing_subscriber::layer::Layered<reload::Layer<EnvFilter, Registry>, Registry>;
type BoxedLayer = Box<dyn Layer<Base> + Send + Sync>;

/// Mantiene vivos los hilos de logs y exportadores. Soltarlo vacía los buffers.
pub struct TelemetryGuard {
    reload: reload::Handle<EnvFilter, Registry>,
    _file: tracing_appender::non_blocking::WorkerGuard,
    #[cfg(feature = "crash-reporting")]
    _sentry: Option<sentry::ClientInitGuard>,
}

impl std::fmt::Debug for TelemetryGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryGuard").finish_non_exhaustive()
    }
}

impl TelemetryGuard {
    /// Función que cambia el filtro de logs en caliente. Con `RUST_LOG`, que
    /// tiene prioridad, no hace nada.
    pub fn filter_setter(&self) -> FilterSetter {
        let reload = self.reload.clone();
        let fixed = env_filter().is_some();
        Arc::new(move |filter| {
            if fixed {
                return Ok(());
            }
            reload
                .reload(parse_filter(filter)?)
                .map_err(|e| TelemetryError::Install(e.to_string()))
        })
    }
}

/// Cambia el filtro de logs en caliente.
pub type FilterSetter = Arc<dyn Fn(&str) -> Result<(), TelemetryError> + Send + Sync>;

fn env_filter() -> Option<String> {
    std::env::var("RUST_LOG").ok().filter(|f| !f.is_empty())
}

fn parse_filter(filter: &str) -> Result<EnvFilter, TelemetryError> {
    EnvFilter::try_new(filter).map_err(|_| TelemetryError::Filter(filter.to_owned()))
}

/// Instala el sistema de observabilidad global. Llamar una sola vez al
/// arrancar. `RUST_LOG` tiene prioridad sobre `config.filter`.
pub fn init(config: TelemetryConfig) -> Result<TelemetryGuard, TelemetryError> {
    let filter = parse_filter(env_filter().as_deref().unwrap_or(&config.filter))?;
    let (filter_layer, reload) = reload::Layer::new(filter);

    // Reportes de errores: se inicializa antes que nada para capturar panics.
    #[cfg(feature = "crash-reporting")]
    let sentry_guard = config
        .collector
        .as_ref()
        .map(|collector| init_crash_reports(collector, config.release, config.crash_reports));

    let appender = tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("freekraken")
        .filename_suffix("log")
        .max_log_files(usize::try_from(config.retention_days.max(1)).unwrap_or(7))
        .build(&config.logs_dir)
        .map_err(|e| TelemetryError::Appender(e.to_string()))?;
    let (file_writer, file_guard) = tracing_appender::non_blocking(appender);

    let mut layers: Vec<BoxedLayer> = Vec::new();
    let file_layer = tracing_subscriber::fmt::layer()
        .with_writer(file_writer)
        .with_ansi(false);
    layers.push(if config.json {
        file_layer.json().boxed()
    } else {
        file_layer.boxed()
    });
    // Después del archivo: los campos de un span los da formato la primera
    // capa y los comparten todas, y los de la consola llevan colores.
    layers.push(
        tracing_subscriber::fmt::layer()
            .with_writer(std::io::stderr)
            .with_target(true)
            .boxed(),
    );
    if let Some(sink) = config.activity_sink {
        layers.push(ActivityLayer::new(BoxedSink(sink)).boxed());
    }

    tracing_subscriber::registry()
        .with(filter_layer)
        .with(layers)
        .try_init()
        .map_err(|e| TelemetryError::Install(e.to_string()))?;
    panic_log::install(config.logs_dir.clone());

    Ok(TelemetryGuard {
        reload,
        _file: file_guard,
        #[cfg(feature = "crash-reporting")]
        _sentry: sentry_guard,
    })
}

/// Cliente de reportes de errores. Solo captura panics (no los errores de
/// los logs, que pueden nombrar rutas o ramas) y cada evento pasa por
/// [`crash::sanitize_event`]. Sin consentimiento, el evento se descarta antes
/// de salir.
#[cfg(feature = "crash-reporting")]
fn init_crash_reports(
    collector: &Collector,
    release: &'static str,
    consent: ConsentFlag,
) -> sentry::ClientInitGuard {
    let before_send = move |event| consent.is_enabled().then(|| crash::sanitize_event(event));
    let mut options = sentry::ClientOptions::new()
        .release(release)
        .send_default_pii(false)
        .before_send(before_send)
        .before_breadcrumb(|_| None)
        .max_breadcrumbs(0);
    // Sin nombre del equipo (el cliente pondría el hostname).
    options.server_name = Some("".into());
    options.in_app_include = vec!["freekraken"];
    sentry::init((collector.dsn(), options))
}

/// Empieza a enviar la cola de uso al servidor (si la compilación lo trae).
/// Solo se envía mientras `recorder` tenga el consentimiento activo.
pub fn start_uploads(recorder: &UsageRecorder, collector: &Collector, release: &'static str) {
    #[cfg(feature = "otlp")]
    upload::spawn(recorder.clone(), collector, release);
    #[cfg(not(feature = "otlp"))]
    let _ = (recorder, collector, release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_filter() {
        assert!(parse_filter("info,[[[").is_err());
        assert!(parse_filter("freekraken=debug,info").is_ok());
    }
}

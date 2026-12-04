//! Observabilidad de FreeKraken.
//!
//! | Señal | Destino | Por defecto |
//! |---|---|---|
//! | Logs técnicos | stderr + archivo rotativo diario | activos |
//! | Activity Log | tabla `activity_log` ([`ACTIVITY_TARGET`]) | activo |
//! | Auditoría | tabla `audit_log` ([`Auditor`]) | activa |
//! | Telemetría de uso | cola local ([`UsageRecorder`]) | **opt-in** |
//! | Trazas OTLP | endpoint configurado | **opt-in** |
//! | Reportes de errores | DSN configurado | **opt-in** |

mod activity;
pub mod audit;
pub mod events;

use std::path::PathBuf;

use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{EnvFilter, Layer, Registry, reload};

pub use activity::{ACTIVITY_TARGET, ActivityLayer, ActivitySink};
pub use audit::Auditor;
pub use events::{RepoId, UsageEvent, UsageRecorder};

#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    #[error("filtro de logs inválido «{0}»")]
    Filter(String),
    #[error("no se pudo crear el archivo de logs: {0}")]
    Appender(String),
    #[error("no se pudo instalar el sistema de logs: {0}")]
    Install(String),
}

/// Configuración de arranque. Los destinos remotos se pasan solo si el
/// usuario dio su consentimiento.
pub struct TelemetryConfig {
    pub logs_dir: PathBuf,
    pub filter: String,
    pub json: bool,
    pub retention_days: u32,
    pub release: &'static str,
    /// Endpoint OTLP/HTTP; `None` si no hay consentimiento.
    pub otlp_endpoint: Option<String>,
    /// DSN de reportes de errores; `None` si no hay consentimiento.
    pub crash_dsn: Option<String>,
    /// Destino del Activity Log.
    pub activity_sink: Option<Box<dyn ActivitySink>>,
}

impl std::fmt::Debug for TelemetryConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryConfig")
            .field("logs_dir", &self.logs_dir)
            .field("filter", &self.filter)
            .field("otlp", &self.otlp_endpoint.is_some())
            .field("crash_reports", &self.crash_dsn.is_some())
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
    #[cfg(feature = "otlp")]
    otel: Option<opentelemetry_sdk::trace::SdkTracerProvider>,
    #[cfg(feature = "crash-reporting")]
    _sentry: Option<sentry::ClientInitGuard>,
}

impl std::fmt::Debug for TelemetryGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryGuard").finish_non_exhaustive()
    }
}

impl TelemetryGuard {
    /// Cambia el filtro de logs en caliente.
    pub fn set_filter(&self, filter: &str) -> Result<(), TelemetryError> {
        let filter = parse_filter(filter)?;
        self.reload
            .reload(filter)
            .map_err(|e| TelemetryError::Install(e.to_string()))
    }
}

impl Drop for TelemetryGuard {
    fn drop(&mut self) {
        #[cfg(feature = "otlp")]
        if let Some(provider) = self.otel.take()
            && let Err(err) = provider.shutdown()
        {
            eprintln!("freekraken: error al cerrar el exportador OTLP: {err}");
        }
    }
}

fn parse_filter(filter: &str) -> Result<EnvFilter, TelemetryError> {
    EnvFilter::try_new(filter).map_err(|_| TelemetryError::Filter(filter.to_owned()))
}

/// Instala el sistema de observabilidad global. Llamar una sola vez al
/// arrancar. `RUST_LOG` tiene prioridad sobre `config.filter`.
pub fn init(config: TelemetryConfig) -> Result<TelemetryGuard, TelemetryError> {
    let filter = match std::env::var("RUST_LOG") {
        Ok(env) if !env.is_empty() => parse_filter(&env)?,
        _ => parse_filter(&config.filter)?,
    };
    let (filter_layer, reload) = reload::Layer::new(filter);

    // Reportes de errores: se inicializa antes que nada para capturar panics.
    #[cfg(feature = "crash-reporting")]
    let sentry_guard = config.crash_dsn.as_deref().map(|dsn| {
        sentry::init((
            dsn,
            sentry::ClientOptions::new()
                .release(config.release)
                .send_default_pii(false)
                .attach_stacktrace(true),
        ))
    });

    let appender = tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("freekraken")
        .filename_suffix("log")
        .max_log_files(usize::try_from(config.retention_days.max(1)).unwrap_or(7))
        .build(&config.logs_dir)
        .map_err(|e| TelemetryError::Appender(e.to_string()))?;
    let (file_writer, file_guard) = tracing_appender::non_blocking(appender);

    let mut layers: Vec<BoxedLayer> = Vec::new();
    layers.push(
        tracing_subscriber::fmt::layer()
            .with_writer(std::io::stderr)
            .with_target(true)
            .boxed(),
    );
    let file_layer = tracing_subscriber::fmt::layer()
        .with_writer(file_writer)
        .with_ansi(false);
    layers.push(if config.json {
        file_layer.json().boxed()
    } else {
        file_layer.boxed()
    });
    if let Some(sink) = config.activity_sink {
        layers.push(ActivityLayer::new(BoxedSink(sink)).boxed());
    }

    #[cfg(feature = "otlp")]
    let otel = match config.otlp_endpoint.as_deref() {
        Some(endpoint) => {
            let (provider, layer) = otlp_layer(endpoint, config.release)?;
            layers.push(layer);
            Some(provider)
        }
        None => None,
    };

    #[cfg(feature = "crash-reporting")]
    if sentry_guard.is_some() {
        // Los avisos quedan como migas de pan; los errores se reportan.
        layers.push(sentry::integrations::tracing::BreadcrumbLayer::new().boxed());
        layers.push(sentry::integrations::tracing::ErrorLayer::new().boxed());
    }

    tracing_subscriber::registry()
        .with(filter_layer)
        .with(layers)
        .try_init()
        .map_err(|e| TelemetryError::Install(e.to_string()))?;

    Ok(TelemetryGuard {
        reload,
        _file: file_guard,
        #[cfg(feature = "otlp")]
        otel,
        #[cfg(feature = "crash-reporting")]
        _sentry: sentry_guard,
    })
}

#[cfg(feature = "otlp")]
fn otlp_layer(
    endpoint: &str,
    release: &'static str,
) -> Result<(opentelemetry_sdk::trace::SdkTracerProvider, BoxedLayer), TelemetryError> {
    use opentelemetry::trace::TracerProvider as _;
    use opentelemetry_otlp::WithExportConfig as _;

    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(endpoint)
        .build()
        .map_err(|e| TelemetryError::Install(e.to_string()))?;
    let resource = opentelemetry_sdk::Resource::builder()
        .with_service_name("freekraken")
        .with_attribute(opentelemetry::KeyValue::new("service.version", release))
        .build();
    let provider = opentelemetry_sdk::trace::SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .with_resource(resource)
        .build();
    let tracer = provider.tracer("freekraken");
    let layer = tracing_opentelemetry::layer().with_tracer(tracer).boxed();
    Ok((provider, layer))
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

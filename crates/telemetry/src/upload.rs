//! Envío de la cola de uso al servidor, como logs OTLP.
//!
//! Un hilo propio revisa la cola cada cierto tiempo. Solo envía si el usuario
//! sigue dando su consentimiento, y quita de la cola lo que el servidor
//! confirmó. Si no hay red, los eventos esperan al siguiente intento.

use std::time::{Duration, SystemTime};

use freekraken_db::telemetry_queue::{self, QueuedEvent};
use opentelemetry::logs::{AnyValue, LogRecord as _, Logger as _, LoggerProvider as _, Severity};
use opentelemetry_otlp::{WithExportConfig as _, WithHttpConfig as _};
use opentelemetry_sdk::logs::{BatchConfigBuilder, BatchLogProcessor, SdkLoggerProvider};

use crate::{Collector, UsageEvent, UsageRecorder};

/// Espera antes del primer envío, para no competir con el arranque.
const FIRST_DELAY: Duration = Duration::from_secs(30);
/// Cada cuánto se revisa la cola.
const INTERVAL: Duration = Duration::from_mins(15);
/// Eventos por envío.
const BATCH: i64 = 200;

/// Arranca el hilo que envía la cola de `recorder` a `collector`.
pub(crate) fn spawn(recorder: UsageRecorder, collector: &Collector, release: &'static str) {
    let provider = match provider(collector, release) {
        Ok(provider) => provider,
        Err(err) => {
            tracing::warn!(%err, "no se pudo preparar el envío de telemetría");
            return;
        }
    };
    let spawned = std::thread::Builder::new()
        .name("telemetry-upload".into())
        .spawn(move || {
            std::thread::sleep(FIRST_DELAY);
            loop {
                if recorder.is_enabled() {
                    upload_pending(&recorder, &provider);
                }
                std::thread::sleep(INTERVAL);
            }
        });
    if let Err(err) = spawned {
        tracing::warn!(%err, "no se pudo crear el hilo de telemetría");
    }
}

fn provider(collector: &Collector, release: &'static str) -> Result<SdkLoggerProvider, String> {
    let exporter = opentelemetry_otlp::LogExporter::builder()
        .with_http()
        .with_endpoint(collector.logs_url())
        .with_headers(std::collections::HashMap::from([(
            "authorization".to_owned(),
            format!("Bearer {}", collector.key()),
        )]))
        .with_timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    // Solo se exporta al llamar a `force_flush`, para saber si el envío fue
    // bien antes de quitar los eventos de la cola.
    let processor = BatchLogProcessor::builder(exporter)
        .with_batch_config(
            BatchConfigBuilder::default()
                .with_scheduled_delay(Duration::from_hours(365 * 24))
                .with_max_export_batch_size(usize::try_from(BATCH * 2).unwrap_or(512))
                .with_max_queue_size(usize::try_from(BATCH * 4).unwrap_or(2048))
                .build(),
        )
        .build();
    Ok(SdkLoggerProvider::builder()
        .with_log_processor(processor)
        .with_resource(resource(release))
        .build())
}

/// Lo único que acompaña a cada evento: versión, sistema y arquitectura.
fn resource(release: &'static str) -> opentelemetry_sdk::Resource {
    let version = release.rsplit('@').next().unwrap_or(release);
    opentelemetry_sdk::Resource::builder_empty()
        .with_service_name("freekraken")
        .with_attributes([
            opentelemetry::KeyValue::new("service.version", version),
            opentelemetry::KeyValue::new("os.type", std::env::consts::OS),
            opentelemetry::KeyValue::new("host.arch", std::env::consts::ARCH),
        ])
        .build()
}

fn upload_pending(recorder: &UsageRecorder, provider: &SdkLoggerProvider) {
    let logger = provider.logger("freekraken");
    loop {
        let events = match telemetry_queue::peek(recorder.db(), BATCH) {
            Ok(events) => events,
            Err(err) => {
                tracing::warn!(%err, "no se pudo leer la cola de telemetría");
                return;
            }
        };
        let Some(last_id) = events.last().map(|e| e.id) else {
            return;
        };
        for event in &events {
            if let Some((name, attributes)) = to_attributes(event) {
                let mut record = logger.create_log_record();
                record.set_event_name(name);
                record.set_body(AnyValue::from(name));
                record.set_severity_number(Severity::Info);
                record.set_severity_text("INFO");
                record.set_timestamp(timestamp(event.at_ms));
                record.add_attributes(attributes);
                logger.emit(record);
            }
        }
        if let Err(err) = provider.force_flush() {
            // Sin red o servidor caído: se reintenta en el próximo ciclo.
            tracing::debug!(%err, "no se pudo enviar la telemetría");
            return;
        }
        // Si el usuario retiró el consentimiento mientras tanto, la cola ya
        // está vacía y esto no borra nada.
        if let Err(err) = telemetry_queue::ack(recorder.db(), last_id) {
            tracing::warn!(%err, "no se pudo vaciar la cola de telemetría");
            return;
        }
        if i64::try_from(events.len()).unwrap_or(BATCH) < BATCH {
            return;
        }
    }
}

fn timestamp(at_ms: i64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_millis(u64::try_from(at_ms).unwrap_or(0))
}

/// Nombre y atributos que se envían de un evento de la cola: solo los campos
/// de su esquema, y solo si son números, booleanos o nombres cortos.
fn to_attributes(event: &QueuedEvent) -> Option<(&'static str, Vec<(&'static str, AnyValue)>)> {
    let (name, fields) = UsageEvent::schema(&event.name)?;
    let payload: serde_json::Value = serde_json::from_str(&event.payload).ok()?;
    let mut attributes = Vec::with_capacity(fields.len());
    for &field in fields {
        let value = match payload.get(field)? {
            serde_json::Value::Bool(b) => AnyValue::Boolean(*b),
            serde_json::Value::Number(n) => AnyValue::Int(n.as_i64()?),
            serde_json::Value::String(s) if is_code_name(s) => AnyValue::from(s.clone()),
            _ => return None,
        };
        attributes.push((field, value));
    }
    Some((name, attributes))
}

/// Un nombre del código (`commit`, `workspace::Fetch`): nada que pueda ser
/// una ruta, una rama ni un texto del usuario.
fn is_code_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queued(name: &str, payload: &str) -> QueuedEvent {
        QueuedEvent {
            id: 1,
            at_ms: 0,
            name: name.to_owned(),
            payload: payload.to_owned(),
        }
    }

    #[test]
    fn sends_only_the_schema_fields() {
        // Un evento de una versión anterior, con más datos de los actuales.
        let (name, attributes) = to_attributes(&queued(
            "app_started",
            r#"{"event":"app_started","version":"1.0.0","os":"linux","startup_ms":420}"#,
        ))
        .unwrap();
        assert_eq!(name, "app_started");
        assert_eq!(attributes, vec![("startup_ms", AnyValue::Int(420))]);

        let (_, attributes) = to_attributes(&queued(
            "repo_opened",
            r#"{"event":"repo_opened","repo":"9f86d081884c7d659a2feaa0"}"#,
        ))
        .unwrap();
        assert!(attributes.is_empty());
    }

    #[test]
    fn rejects_unknown_events_and_free_text() {
        assert_eq!(to_attributes(&queued("repo_closed", "{}")), None);
        assert_eq!(
            to_attributes(&queued(
                "command_invoked",
                r#"{"command":"/home/ana/secreto"}"#
            )),
            None
        );
        assert_eq!(
            to_attributes(&queued("command_invoked", r#"{"command":"feature/login"}"#)),
            None
        );
        assert_eq!(to_attributes(&queued("command_invoked", "{}")), None);
    }

    #[test]
    fn code_names_are_accepted() {
        let (_, attributes) = to_attributes(&queued(
            "operation_finished",
            r#"{"operation":"cherry_pick","result":"auth_failed","background":true}"#,
        ))
        .unwrap();
        assert_eq!(attributes.len(), 3);
        assert!(is_code_name("workspace::Fetch"));
    }
}

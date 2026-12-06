//! Telemetría de uso, opt-in.
//!
//! Los eventos son tipos cerrados: solo llevan nombres fijos del código
//! (`&'static str`), números y booleanos, así que no hay forma de adjuntar
//! rutas, URLs, nombres de rama, mensajes ni contenido. Tampoco llevan ningún
//! identificador de la instalación, del usuario ni del repositorio: en el
//! servidor no se puede saber qué eventos vienen de la misma persona.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use freekraken_db::Database;
use serde::Serialize;

/// Máximo de eventos pendientes. Sin conexión durante mucho tiempo se
/// descartan los más viejos en lugar de crecer sin límite.
pub const QUEUE_LIMIT: i64 = 5_000;

/// Evento de uso. Añadir variantes aquí es la única forma de enviar datos;
/// `docs/TELEMETRIA.md` debe listar cada una.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum UsageEvent {
    /// La aplicación arrancó y tardó `startup_ms` en mostrar la ventana.
    AppStarted { startup_ms: u64 },
    /// Se abrió un repositorio (sin decir cuál).
    RepoOpened,
    /// Se ejecutó una acción desde la paleta de comandos.
    CommandInvoked {
        /// Nombre de la acción en el código, como `workspace::Fetch`.
        command: &'static str,
    },
    /// Terminó una operación de Git.
    OperationFinished {
        /// Tipo de operación, como `commit` o `push`.
        operation: &'static str,
        result: OperationResult,
        /// La lanzó la aplicación sola (el fetch automático).
        background: bool,
    },
}

/// Cómo terminó una operación, sin el mensaje de error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationResult {
    Ok,
    /// Se detuvo por conflictos que hay que resolver.
    Stopped,
    /// El servidor pidió credenciales o las rechazó.
    AuthFailed,
    /// El servidor rechazó el push (hay commits remotos nuevos).
    Rejected,
    Failed,
}

impl UsageEvent {
    pub fn name(&self) -> &'static str {
        match self {
            UsageEvent::AppStarted { .. } => "app_started",
            UsageEvent::RepoOpened => "repo_opened",
            UsageEvent::CommandInvoked { .. } => "command_invoked",
            UsageEvent::OperationFinished { .. } => "operation_finished",
        }
    }

    /// Nombre estático y campos que se envían de un evento guardado en la
    /// cola. `None` si no es uno de los actuales. Lo que la cola tenga de
    /// más (por ejemplo, de una versión anterior) no sale del equipo.
    pub fn schema(name: &str) -> Option<(&'static str, &'static [&'static str])> {
        const SCHEMAS: [(&str, &[&str]); 4] = [
            ("app_started", &["startup_ms"]),
            ("repo_opened", &[]),
            ("command_invoked", &["command"]),
            ("operation_finished", &["operation", "result", "background"]),
        ];
        SCHEMAS.into_iter().find(|(known, _)| *known == name)
    }
}

/// Encola eventos de uso solo si el usuario dio su consentimiento.
#[derive(Clone)]
pub struct UsageRecorder {
    db: Arc<Database>,
    enabled: Arc<AtomicBool>,
}

impl std::fmt::Debug for UsageRecorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsageRecorder")
            .field("enabled", &self.is_enabled())
            .finish_non_exhaustive()
    }
}

impl UsageRecorder {
    pub fn new(db: Arc<Database>, enabled: bool) -> Self {
        Self {
            db,
            enabled: Arc::new(AtomicBool::new(enabled)),
        }
    }

    pub(crate) fn db(&self) -> &Arc<Database> {
        &self.db
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Cambia el consentimiento. Al revocarlo se vacía la cola pendiente.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
        if !enabled && let Err(err) = freekraken_db::telemetry_queue::clear(&self.db) {
            tracing::warn!(%err, "no se pudo vaciar la cola de telemetría");
        }
    }

    pub fn record(&self, event: &UsageEvent) {
        if !self.is_enabled() {
            return;
        }
        let payload = match serde_json::to_string(event) {
            Ok(p) => p,
            Err(err) => {
                tracing::warn!(%err, "evento de telemetría no serializable");
                return;
            }
        };
        if let Err(err) = freekraken_db::telemetry_queue::push(
            &self.db,
            freekraken_db::now_ms(),
            event.name(),
            &payload,
        )
        .and_then(|()| freekraken_db::telemetry_queue::trim(&self.db, QUEUE_LIMIT))
        {
            tracing::warn!(%err, "no se pudo encolar telemetría");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finished() -> UsageEvent {
        UsageEvent::OperationFinished {
            operation: "push",
            result: OperationResult::AuthFailed,
            background: false,
        }
    }

    #[test]
    fn nothing_is_queued_without_consent() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let recorder = UsageRecorder::new(db.clone(), false);
        recorder.record(&UsageEvent::RepoOpened);
        assert_eq!(
            freekraken_db::telemetry_queue::peek(&db, 10).unwrap(),
            [] as [freekraken_db::telemetry_queue::QueuedEvent; 0]
        );
    }

    #[test]
    fn payload_has_only_fixed_names_and_numbers() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let recorder = UsageRecorder::new(db.clone(), true);
        recorder.record(&finished());
        recorder.record(&UsageEvent::RepoOpened);

        let queued = freekraken_db::telemetry_queue::peek(&db, 10).unwrap();
        assert_eq!(queued[0].name, "operation_finished");
        assert_eq!(
            queued[0].payload,
            r#"{"event":"operation_finished","operation":"push","result":"auth_failed","background":false}"#
        );
        assert_eq!(queued[1].payload, r#"{"event":"repo_opened"}"#);
    }

    #[test]
    fn revoking_consent_clears_the_queue() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let recorder = UsageRecorder::new(db.clone(), true);
        recorder.record(&UsageEvent::CommandInvoked {
            command: "workspace::Fetch",
        });
        recorder.set_enabled(false);
        assert_eq!(
            freekraken_db::telemetry_queue::peek(&db, 10).unwrap(),
            [] as [freekraken_db::telemetry_queue::QueuedEvent; 0]
        );
    }

    #[test]
    fn schema_lists_exactly_the_serialized_fields() {
        for event in [
            UsageEvent::AppStarted { startup_ms: 1 },
            UsageEvent::RepoOpened,
            UsageEvent::CommandInvoked { command: "x" },
            finished(),
        ] {
            let (name, fields) = UsageEvent::schema(event.name()).unwrap();
            assert_eq!(name, event.name());
            let value = serde_json::to_value(&event).unwrap();
            let mut keys: Vec<_> = value
                .as_object()
                .unwrap()
                .keys()
                .filter(|k| *k != "event")
                .cloned()
                .collect();
            keys.sort();
            let mut expected: Vec<_> = fields.iter().map(|f| (*f).to_owned()).collect();
            expected.sort();
            assert_eq!(keys, expected, "{name}");
        }
        assert_eq!(UsageEvent::schema("repo_closed"), None);
    }
}

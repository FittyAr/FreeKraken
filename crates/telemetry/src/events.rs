//! Telemetría de uso, opt-in.
//!
//! Los eventos son tipos cerrados: no hay forma de adjuntar rutas, URLs,
//! nombres de rama ni contenido. Los repos se identifican con un hash salado
//! que no se puede revertir ni cruzar entre instalaciones.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use freekraken_db::Database;
use serde::Serialize;
use sha2::{Digest as _, Sha256};

/// Evento de uso. Añadir variantes aquí es la única forma de enviar datos.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum UsageEvent {
    AppStarted {
        version: &'static str,
        os: &'static str,
        arch: &'static str,
        startup_ms: u64,
    },
    RepoOpened {
        repo: RepoId,
    },
    CommandInvoked {
        command: &'static str,
    },
}

impl UsageEvent {
    pub fn name(&self) -> &'static str {
        match self {
            UsageEvent::AppStarted { .. } => "app_started",
            UsageEvent::RepoOpened { .. } => "repo_opened",
            UsageEvent::CommandInvoked { .. } => "command_invoked",
        }
    }
}

/// Identificador anónimo de un repo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct RepoId(String);

impl RepoId {
    /// `salt` es un valor aleatorio por instalación.
    pub fn new(salt: &str, repo_path: &str) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(salt.as_bytes());
        hasher.update([0]);
        hasher.update(repo_path.as_bytes());
        let mut hex = format!("{:x}", hasher.finalize());
        hex.truncate(24);
        Self(hex)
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
        ) {
            tracing::warn!(%err, "no se pudo encolar telemetría");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(path: &str) -> UsageEvent {
        UsageEvent::RepoOpened {
            repo: RepoId::new("salt", path),
        }
    }

    #[test]
    fn nothing_is_queued_without_consent() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let recorder = UsageRecorder::new(db.clone(), false);
        recorder.record(&opened("/home/ana/secreto"));
        assert_eq!(
            freekraken_db::telemetry_queue::peek(&db, 10).unwrap(),
            [] as [freekraken_db::telemetry_queue::QueuedEvent; 0]
        );
    }

    #[test]
    fn queued_payload_never_contains_the_path() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let recorder = UsageRecorder::new(db.clone(), true);
        recorder.record(&opened("/home/ana/secreto"));

        let queued = freekraken_db::telemetry_queue::peek(&db, 10).unwrap();
        assert_eq!(queued[0].name, "repo_opened");
        assert!(!queued[0].payload.contains("secreto"));
        assert!(queued[0].payload.contains("\"event\":\"repo_opened\""));
    }

    #[test]
    fn revoking_consent_clears_the_queue() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let recorder = UsageRecorder::new(db.clone(), true);
        recorder.record(&UsageEvent::CommandInvoked { command: "fetch" });
        recorder.set_enabled(false);
        assert_eq!(
            freekraken_db::telemetry_queue::peek(&db, 10).unwrap(),
            [] as [freekraken_db::telemetry_queue::QueuedEvent; 0]
        );
    }

    #[test]
    fn repo_id_depends_on_salt() {
        assert_eq!(RepoId::new("a", "/r"), RepoId::new("a", "/r"));
        assert_ne!(RepoId::new("a", "/r"), RepoId::new("b", "/r"));
        assert_eq!(RepoId::new("a", "/r").0.len(), 24);
    }
}

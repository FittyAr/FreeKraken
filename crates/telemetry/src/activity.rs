//! Capa de `tracing` que alimenta el Activity Log.
//!
//! Solo procesa eventos con `target: ACTIVITY_TARGET`. La escritura ocurre en un
//! hilo propio para no bloquear a quien emite el evento (por ejemplo, la UI).
//!
//! ```ignore
//! tracing::info!(
//!     target: freekraken_telemetry::ACTIVITY_TARGET,
//!     scope = "repo",
//!     repo_id = 3,
//!     duration_ms = 120,
//!     "Fetch completado",
//! );
//! ```

use std::fmt::Write as _;
use std::sync::Arc;

use freekraken_db::Database;
use freekraken_db::activity::{Level, NewActivity, Scope};
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

/// Target de los eventos que van al Activity Log.
pub const ACTIVITY_TARGET: &str = "freekraken::activity";

/// Destino de las entradas del Activity Log.
pub trait ActivitySink: Send + 'static {
    fn record(&self, entry: NewActivity);
}

impl ActivitySink for Arc<Database> {
    fn record(&self, entry: NewActivity) {
        if let Err(err) = freekraken_db::activity::insert(self, &entry) {
            // No se usa `tracing` aquí para no entrar en recursión.
            eprintln!("freekraken: no se pudo guardar el Activity Log: {err}");
        }
    }
}

/// Capa que reenvía eventos de actividad a un [`ActivitySink`].
pub struct ActivityLayer {
    tx: crossbeam_channel::Sender<NewActivity>,
}

impl ActivityLayer {
    /// Crea la capa y el hilo que escribe en `sink`. El hilo termina cuando
    /// se suelta la capa.
    pub fn new(sink: impl ActivitySink) -> Self {
        let (tx, rx) = crossbeam_channel::unbounded::<NewActivity>();
        std::thread::Builder::new()
            .name("activity-log".into())
            .spawn(move || {
                for entry in rx {
                    sink.record(entry);
                }
            })
            .expect("no se pudo crear el hilo del Activity Log");
        Self { tx }
    }
}

impl<S: Subscriber> Layer<S> for ActivityLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        if meta.target() != ACTIVITY_TARGET {
            return;
        }
        let mut visitor = ActivityVisitor::default();
        event.record(&mut visitor);

        let level = match *meta.level() {
            tracing::Level::ERROR => Level::Error,
            tracing::Level::WARN => Level::Warn,
            tracing::Level::INFO => Level::Info,
            _ => Level::Debug,
        };
        let scope = if visitor.scope.as_deref() == Some("repo") || visitor.repo_id.is_some() {
            Scope::Repo
        } else {
            Scope::App
        };
        let entry = NewActivity {
            at_ms: freekraken_db::now_ms(),
            scope,
            repository_id: visitor.repo_id,
            level,
            message: visitor.message,
            duration_ms: visitor.duration_ms,
            details: (!visitor.details.is_empty()).then_some(visitor.details),
        };
        // Si el hilo terminó (apagado), se descarta en silencio.
        let _ = self.tx.send(entry);
    }
}

#[derive(Default)]
struct ActivityVisitor {
    message: String,
    scope: Option<String>,
    repo_id: Option<i32>,
    duration_ms: Option<i64>,
    details: String,
}

impl ActivityVisitor {
    fn push_detail(&mut self, field: &Field, value: &dyn std::fmt::Display) {
        if !self.details.is_empty() {
            self.details.push('\n');
        }
        let _ = write!(self.details, "{}: {value}", field.name());
    }
}

impl Visit for ActivityVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "message" => value.clone_into(&mut self.message),
            "scope" => self.scope = Some(value.to_owned()),
            // Texto ya listo para leer: sin el nombre del campo.
            "details" => self.details.insert_str(0, value),
            _ => self.push_detail(field, &value),
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        match field.name() {
            "repo_id" => self.repo_id = i32::try_from(value).ok(),
            "duration_ms" => self.duration_ms = Some(value),
            _ => self.push_detail(field, &value),
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        match field.name() {
            "repo_id" => self.repo_id = i32::try_from(value).ok(),
            "duration_ms" => self.duration_ms = i64::try_from(value).ok(),
            _ => self.push_detail(field, &value),
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            self.push_detail(field, &format_args!("{value:?}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tracing_subscriber::layer::SubscriberExt as _;

    #[derive(Clone, Default)]
    struct MemorySink(Arc<Mutex<Vec<NewActivity>>>);

    impl ActivitySink for MemorySink {
        fn record(&self, entry: NewActivity) {
            self.0.lock().unwrap().push(entry);
        }
    }

    fn wait_for(sink: &MemorySink, n: usize) -> Vec<NewActivity> {
        for _ in 0..200 {
            let entries = sink.0.lock().unwrap().clone();
            if entries.len() >= n {
                return entries;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        sink.0.lock().unwrap().clone()
    }

    #[test]
    fn captures_only_activity_events() {
        let sink = MemorySink::default();
        let subscriber = tracing_subscriber::registry().with(ActivityLayer::new(sink.clone()));

        tracing::subscriber::with_default(subscriber, || {
            tracing::info!("evento técnico, no va al Activity Log");
            tracing::info!(
                target: ACTIVITY_TARGET,
                scope = "repo",
                repo_id = 7,
                duration_ms = 120,
                remote = "origin",
                "Fetch completado"
            );
            tracing::error!(target: ACTIVITY_TARGET, "La app no pudo leer la configuración");
        });

        let entries = wait_for(&sink, 2);
        assert_eq!(entries.len(), 2);

        let fetch = &entries[0];
        assert_eq!(fetch.message, "Fetch completado");
        assert_eq!(fetch.scope, Scope::Repo);
        assert_eq!(fetch.repository_id, Some(7));
        assert_eq!(fetch.duration_ms, Some(120));
        assert_eq!(fetch.details.as_deref(), Some("remote: origin"));

        assert_eq!(entries[1].scope, Scope::App);
        assert_eq!(entries[1].level, Level::Error);
    }

    #[test]
    fn writes_to_database() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let subscriber = tracing_subscriber::registry().with(ActivityLayer::new(db.clone()));
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(target: ACTIVITY_TARGET, "FreeKraken iniciado");
        });

        let mut stored = Vec::new();
        for _ in 0..200 {
            stored = freekraken_db::activity::latest(&db, Scope::App, 10).unwrap();
            if !stored.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(stored[0].message, "FreeKraken iniciado");
    }
}

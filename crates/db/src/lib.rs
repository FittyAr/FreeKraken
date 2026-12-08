//! Persistencia local de FreeKraken (SQLite + Diesel).
//!
//! - Las migraciones van embebidas en el binario y se aplican al abrir.
//! - Antes de migrar una base existente se hace una copia `*.bak-<n>`.
//! - Los secretos nunca se guardan aquí: van al llavero del sistema.

pub mod accounts;
pub mod activity;
pub mod ai_usage;
pub mod app_state;
pub mod audit;
pub mod hosting_cache;
pub mod repo_groups;
pub mod repo_settings;
pub mod repositories;
pub mod schema;
pub mod session;
pub mod telemetry_queue;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use diesel::connection::SimpleConnection as _;
use diesel::prelude::*;
use diesel::sqlite::SqliteConnection;
use diesel_migrations::{EmbeddedMigrations, MigrationHarness as _, embed_migrations};

pub const MIGRATIONS: EmbeddedMigrations = embed_migrations!("migrations");

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("no se pudo abrir la base de datos {path}: {source}")]
    Open {
        path: PathBuf,
        source: diesel::ConnectionError,
    },
    #[error("error al migrar la base de datos: {0}")]
    Migration(String),
    #[error("error de base de datos: {0}")]
    Query(#[from] diesel::result::Error),
    #[error("no se pudo copiar la base antes de migrar: {0}")]
    Backup(String),
    #[error("error de E/S: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T, E = DbError> = std::result::Result<T, E>;

/// Conexión compartida a la base local.
///
/// SQLite con una sola conexión protegida por mutex es suficiente para una app
/// de escritorio; las llamadas se hacen desde hilos de fondo.
pub struct Database {
    conn: Mutex<SqliteConnection>,
    path: Option<PathBuf>,
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl Database {
    /// Abre (o crea) la base en `path` y aplica las migraciones pendientes.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let existed = path.exists();
        let mut conn = SqliteConnection::establish(&path.to_string_lossy()).map_err(|source| {
            DbError::Open {
                path: path.to_owned(),
                source,
            }
        })?;
        configure(&mut conn)?;

        let pending = conn
            .pending_migrations(MIGRATIONS)
            .map_err(|e| DbError::Migration(e.to_string()))?;
        if existed && !pending.is_empty() {
            backup(&mut conn, path)?;
        }
        migrate(&mut conn)?;

        Ok(Self {
            conn: Mutex::new(conn),
            path: Some(path.to_owned()),
        })
    }

    /// Base en memoria con el esquema aplicado (tests).
    pub fn open_in_memory() -> Result<Self> {
        let mut conn = SqliteConnection::establish(":memory:").map_err(|source| DbError::Open {
            path: PathBuf::from(":memory:"),
            source,
        })?;
        configure(&mut conn)?;
        migrate(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            path: None,
        })
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Ejecuta `f` con la conexión. Llamar solo desde hilos de fondo.
    pub fn with<R>(&self, f: impl FnOnce(&mut SqliteConnection) -> Result<R>) -> Result<R> {
        f(&mut self.lock())
    }

    /// Ejecuta `f` dentro de una transacción.
    pub fn transaction<R>(&self, f: impl FnOnce(&mut SqliteConnection) -> Result<R>) -> Result<R> {
        self.lock().transaction(f)
    }

    fn lock(&self) -> MutexGuard<'_, SqliteConnection> {
        // Si otro hilo entró en pánico con la conexión tomada, la conexión
        // sigue siendo utilizable: SQLite revierte la transacción abierta.
        self.conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn configure(conn: &mut SqliteConnection) -> Result<()> {
    conn.batch_execute(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
    )?;
    Ok(())
}

fn migrate(conn: &mut SqliteConnection) -> Result<()> {
    let applied = conn
        .run_pending_migrations(MIGRATIONS)
        .map_err(|e| DbError::Migration(e.to_string()))?;
    for version in applied {
        tracing::info!(%version, "migración aplicada");
    }
    Ok(())
}

/// Copia consistente de la base con `VACUUM INTO` antes de migrar.
fn backup(conn: &mut SqliteConnection, path: &Path) -> Result<PathBuf> {
    let mut n = 1u32;
    let target = loop {
        let candidate = path.with_extension(format!("db.bak-{n}"));
        if !candidate.exists() {
            break candidate;
        }
        n += 1;
    };
    let escaped = target.to_string_lossy().replace('\'', "''");
    conn.batch_execute(&format!("VACUUM INTO '{escaped}';"))
        .map_err(|e| DbError::Backup(e.to_string()))?;
    tracing::info!(backup = %target.display(), "copia de seguridad antes de migrar");
    Ok(target)
}

/// Milisegundos Unix actuales.
pub fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_creates_and_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data/freekraken.db");

        let db = Database::open(&path).unwrap();
        repositories::touch(&db, Path::new("/tmp/repo")).unwrap();
        drop(db);

        let db = Database::open(&path).unwrap();
        assert_eq!(repositories::recent(&db, 10).unwrap().len(), 1);
        // Sin migraciones pendientes no se crea copia.
        assert!(!path.with_extension("db.bak-1").exists());
    }

    #[test]
    fn foreign_keys_are_enforced() {
        let db = Database::open_in_memory().unwrap();
        let result = db.with(|conn| {
            diesel::sql_query("INSERT INTO session_tabs (position, repository_id) VALUES (0, 999)")
                .execute(conn)
                .map_err(DbError::from)
        });
        assert!(result.is_err());
    }

    #[test]
    fn migrations_can_be_reverted() {
        let mut conn = SqliteConnection::establish(":memory:").unwrap();
        conn.run_pending_migrations(MIGRATIONS).unwrap();
        conn.revert_all_migrations(MIGRATIONS).unwrap();
        conn.run_pending_migrations(MIGRATIONS).unwrap();
    }
}

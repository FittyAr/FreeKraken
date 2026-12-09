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

    /// Las rutas `\\?\UNC\…` de versiones anteriores pasan a `\\…`, y las
    /// dos entradas de un mismo repo se funden sin perder nada.
    #[test]
    fn extended_network_paths_are_rewritten_and_merged() {
        let db = Database::open_in_memory().unwrap();
        let plain = Path::new(r"\\wsl.localhost\Ubuntu\root\web");
        let old = repositories::touch(&db, Path::new(r"\\?\UNC\wsl.localhost\Ubuntu\root\web"));
        let old = old.unwrap().id;
        let new = repositories::touch(&db, plain).unwrap().id;
        let alone = repositories::touch(&db, Path::new(r"\\?\UNC\nas\git\api")).unwrap();
        let local = repositories::touch(&db, Path::new(r"C:\code\app")).unwrap();
        repositories::set_alias(&db, old, Some("Web")).unwrap();
        repositories::set_favorite(&db, old, true).unwrap();
        repositories::add_to_group(&db, old, "Trabajo").unwrap();
        repositories::add_to_group(&db, new, "Trabajo").unwrap();
        repositories::add_to_group(&db, old, "Cliente").unwrap();
        db.with(|conn| {
            conn.batch_execute(&format!(
                r"INSERT INTO session_tabs (position, repository_id) VALUES (0, {old});
                  INSERT INTO repo_settings VALUES ({old}, 'a', 'vieja'), ({old}, 'b', 'vieja'),
                      ({new}, 'a', 'nueva');
                  INSERT INTO app_state VALUES
                      ('commit-draft:\\?\UNC\nas\git\api:main', '1', 0),
                      ('commit-draft:C:\code\app:main', '2', 0);"
            ))?;
            conn.batch_execute(include_str!(
                "../migrations/2026-12-09-000000_plain_unc_paths/up.sql"
            ))?;
            Ok(())
        })
        .unwrap();

        let repos = repositories::all(&db).unwrap();
        let find = |id: i32| repos.iter().find(|r| r.id == id);
        assert!(find(old).is_none());
        let merged = find(new).unwrap();
        assert_eq!(merged.path, plain.to_str().unwrap());
        assert_eq!(merged.alias.as_deref(), Some("Web"));
        assert!(merged.favorite);
        assert_eq!(merged.groups, ["Cliente", "Trabajo"]);
        assert_eq!(find(alone.id).unwrap().path, r"\\nas\git\api");
        assert_eq!(find(local.id).unwrap().path, r"C:\code\app");

        db.with(|conn| {
            let tabs: Vec<i32> = schema::session_tabs::table
                .select(schema::session_tabs::repository_id)
                .load(conn)?;
            assert_eq!(tabs, [new]);
            let settings: Vec<(String, String)> = schema::repo_settings::table
                .filter(schema::repo_settings::repository_id.eq(new))
                .order(schema::repo_settings::setting)
                .select((schema::repo_settings::setting, schema::repo_settings::value))
                .load(conn)?;
            let pair = |k: &str, v: &str| (k.to_owned(), v.to_owned());
            assert_eq!(settings, [pair("a", "nueva"), pair("b", "vieja")]);
            let drafts: Vec<String> = schema::app_state::table
                .order(schema::app_state::payload)
                .select(schema::app_state::state_key)
                .load(conn)?;
            assert_eq!(
                drafts,
                [
                    r"commit-draft:\\nas\git\api:main",
                    r"commit-draft:C:\code\app:main"
                ]
            );
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn migrations_can_be_reverted() {
        let mut conn = SqliteConnection::establish(":memory:").unwrap();
        conn.run_pending_migrations(MIGRATIONS).unwrap();
        conn.revert_all_migrations(MIGRATIONS).unwrap();
        conn.run_pending_migrations(MIGRATIONS).unwrap();
    }
}

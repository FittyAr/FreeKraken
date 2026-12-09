//! Activity Log: eventos visibles para el usuario.

use diesel::prelude::*;

use crate::schema::activity_log;
use crate::{Database, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    App,
    Repo,
}

impl Scope {
    fn as_str(self) -> &'static str {
        match self {
            Scope::App => "app",
            Scope::Repo => "repo",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Error => "error",
            Level::Warn => "warn",
            Level::Info => "info",
            Level::Debug => "debug",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Queryable, Selectable)]
#[diesel(table_name = activity_log)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct ActivityEntry {
    pub id: i32,
    pub at_ms: i64,
    pub scope: String,
    pub repository_id: Option<i32>,
    pub level: String,
    pub message: String,
    pub duration_ms: Option<i64>,
    pub details: Option<String>,
}

/// Entrada nueva del Activity Log.
#[derive(Debug, Clone)]
pub struct NewActivity {
    pub at_ms: i64,
    pub scope: Scope,
    pub repository_id: Option<i32>,
    pub level: Level,
    pub message: String,
    pub duration_ms: Option<i64>,
    pub details: Option<String>,
}

#[derive(Insertable)]
#[diesel(table_name = activity_log)]
struct Row<'a> {
    at_ms: i64,
    scope: &'a str,
    repository_id: Option<i32>,
    level: &'a str,
    message: &'a str,
    duration_ms: Option<i64>,
    details: Option<&'a str>,
}

pub fn insert(db: &Database, entry: &NewActivity) -> Result<()> {
    db.with(|conn| {
        diesel::insert_into(activity_log::table)
            .values(Row {
                at_ms: entry.at_ms,
                scope: entry.scope.as_str(),
                repository_id: entry.repository_id,
                level: entry.level.as_str(),
                message: &entry.message,
                duration_ms: entry.duration_ms,
                details: entry.details.as_deref(),
            })
            .execute(conn)?;
        Ok(())
    })
}

/// Últimas entradas, de la más nueva a la más vieja.
pub fn latest(db: &Database, scope: Scope, limit: i64) -> Result<Vec<ActivityEntry>> {
    db.with(|conn| {
        activity_log::table
            .filter(activity_log::scope.eq(scope.as_str()))
            .order((activity_log::at_ms.desc(), activity_log::id.desc()))
            .limit(limit)
            .select(ActivityEntry::as_select())
            .load(conn)
            .map_err(Into::into)
    })
}

/// Últimas entradas del repo `id`, de la más nueva a la más vieja.
pub fn latest_of_repo(db: &Database, id: i32, limit: i64) -> Result<Vec<ActivityEntry>> {
    db.with(|conn| {
        activity_log::table
            .filter(activity_log::repository_id.eq(id))
            .order((activity_log::at_ms.desc(), activity_log::id.desc()))
            .limit(limit)
            .select(ActivityEntry::as_select())
            .load(conn)
            .map_err(Into::into)
    })
}

/// Últimos avisos y errores, de la app y de todos los repos.
pub fn latest_problems(db: &Database, limit: i64) -> Result<Vec<ActivityEntry>> {
    db.with(|conn| {
        activity_log::table
            .filter(activity_log::level.eq_any([Level::Warn.as_str(), Level::Error.as_str()]))
            .order((activity_log::at_ms.desc(), activity_log::id.desc()))
            .limit(limit)
            .select(ActivityEntry::as_select())
            .load(conn)
            .map_err(Into::into)
    })
}

/// Lo que más tardó de todo lo registrado, de más a menos.
pub fn slowest(db: &Database, limit: i64) -> Result<Vec<ActivityEntry>> {
    db.with(|conn| {
        activity_log::table
            .filter(activity_log::duration_ms.is_not_null())
            .order((activity_log::duration_ms.desc(), activity_log::id.desc()))
            .limit(limit)
            .select(ActivityEntry::as_select())
            .load(conn)
            .map_err(Into::into)
    })
}

/// Borra entradas anteriores a `cutoff_ms`. Devuelve cuántas se borraron.
pub fn purge_older_than(db: &Database, cutoff_ms: i64) -> Result<usize> {
    db.with(|conn| {
        diesel::delete(activity_log::table.filter(activity_log::at_ms.lt(cutoff_ms)))
            .execute(conn)
            .map_err(Into::into)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(at_ms: i64, message: &str) -> NewActivity {
        NewActivity {
            at_ms,
            scope: Scope::App,
            repository_id: None,
            level: Level::Info,
            message: message.into(),
            duration_ms: Some(12),
            details: Some("stdout".into()),
        }
    }

    #[test]
    fn insert_list_and_purge() {
        let db = Database::open_in_memory().unwrap();
        insert(&db, &entry(1_000, "vieja")).unwrap();
        insert(&db, &entry(2_000, "nueva")).unwrap();

        let all = latest(&db, Scope::App, 10).unwrap();
        assert_eq!(all[0].message, "nueva");
        assert_eq!(all[0].duration_ms, Some(12));
        assert!(latest(&db, Scope::Repo, 10).unwrap().is_empty());

        assert_eq!(purge_older_than(&db, 1_500).unwrap(), 1);
        assert_eq!(latest(&db, Scope::App, 10).unwrap().len(), 1);

        // Las de un repo van aparte.
        let repo = crate::repositories::touch(&db, std::path::Path::new("/tmp/r")).unwrap();
        insert(
            &db,
            &NewActivity {
                scope: Scope::Repo,
                repository_id: Some(repo.id),
                ..entry(3_000, "fetch")
            },
        )
        .unwrap();
        let of_repo = latest_of_repo(&db, repo.id, 10).unwrap();
        assert_eq!(of_repo.len(), 1);
        assert_eq!(of_repo[0].message, "fetch");
        assert_eq!(slowest(&db, 10).unwrap().len(), 2);
        assert!(latest_problems(&db, 10).unwrap().is_empty());
    }
}

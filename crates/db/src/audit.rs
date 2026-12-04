//! Registro de auditoría: cada operación que cambia un repo o la app.
//!
//! La tabla es append-only (lo garantizan triggers en SQLite).

use diesel::prelude::*;
use serde::{Deserialize, Serialize};

use crate::schema::audit_log;
use crate::{Database, Result};

/// Quién originó la operación.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    User,
    Background,
    Ai,
    System,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::User => "user",
            Origin::Background => "background",
            Origin::Ai => "ai",
            Origin::System => "system",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Queryable, Selectable, Serialize)]
#[diesel(table_name = audit_log)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct AuditEntry {
    pub id: i32,
    pub at_ms: i64,
    pub origin: String,
    pub repository_path: Option<String>,
    pub operation: String,
    pub command: Option<String>,
    pub exit_code: Option<i32>,
    pub refs_before: Option<String>,
    pub refs_after: Option<String>,
}

/// Entrada nueva. `command` debe venir ya redactado (sin credenciales).
#[derive(Debug, Clone, Default)]
pub struct NewAudit {
    pub at_ms: i64,
    pub origin: Option<Origin>,
    pub repository_path: Option<String>,
    pub operation: String,
    pub command: Option<String>,
    pub exit_code: Option<i32>,
    pub refs_before: Option<String>,
    pub refs_after: Option<String>,
}

#[derive(Insertable)]
#[diesel(table_name = audit_log)]
struct Row<'a> {
    at_ms: i64,
    origin: &'a str,
    repository_path: Option<&'a str>,
    operation: &'a str,
    command: Option<&'a str>,
    exit_code: Option<i32>,
    refs_before: Option<&'a str>,
    refs_after: Option<&'a str>,
}

pub fn insert(db: &Database, entry: &NewAudit) -> Result<()> {
    db.with(|conn| {
        diesel::insert_into(audit_log::table)
            .values(Row {
                at_ms: entry.at_ms,
                origin: entry.origin.unwrap_or(Origin::System).as_str(),
                repository_path: entry.repository_path.as_deref(),
                operation: &entry.operation,
                command: entry.command.as_deref(),
                exit_code: entry.exit_code,
                refs_before: entry.refs_before.as_deref(),
                refs_after: entry.refs_after.as_deref(),
            })
            .execute(conn)?;
        Ok(())
    })
}

pub fn latest(db: &Database, limit: i64) -> Result<Vec<AuditEntry>> {
    db.with(|conn| {
        audit_log::table
            .order((audit_log::at_ms.desc(), audit_log::id.desc()))
            .limit(limit)
            .select(AuditEntry::as_select())
            .load(conn)
            .map_err(Into::into)
    })
}

/// Purga por retención. Las entradas de menos de un día nunca se borran.
pub fn purge_older_than(db: &Database, cutoff_ms: i64) -> Result<usize> {
    db.with(|conn| {
        diesel::delete(audit_log::table.filter(audit_log::at_ms.lt(cutoff_ms)))
            .execute(conn)
            .map_err(Into::into)
    })
}

/// Exporta todas las entradas como JSON Lines.
pub fn export_jsonl(db: &Database, out: &mut impl std::io::Write) -> Result<usize> {
    let entries = db.with(|conn| {
        audit_log::table
            .order(audit_log::id.asc())
            .select(AuditEntry::as_select())
            .load(conn)
            .map_err(Into::into)
    })?;
    for entry in &entries {
        let line = serde_json::to_string(entry).map_err(std::io::Error::other)?;
        writeln!(out, "{line}")?;
    }
    Ok(entries.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::now_ms;

    fn entry(at_ms: i64) -> NewAudit {
        NewAudit {
            at_ms,
            origin: Some(Origin::User),
            repository_path: Some("/code/a".into()),
            operation: "commit".into(),
            command: Some("git commit -F -".into()),
            exit_code: Some(0),
            refs_before: Some("refs/heads/main=aaa".into()),
            refs_after: Some("refs/heads/main=bbb".into()),
        }
    }

    #[test]
    fn entries_cannot_be_updated() {
        let db = Database::open_in_memory().unwrap();
        insert(&db, &entry(now_ms())).unwrap();
        let result = db.with(|conn| {
            diesel::update(audit_log::table)
                .set(audit_log::operation.eq("otra"))
                .execute(conn)
                .map_err(Into::into)
        });
        assert!(result.is_err());
    }

    #[test]
    fn recent_entries_cannot_be_deleted_but_old_ones_can() {
        let db = Database::open_in_memory().unwrap();
        let old = now_ms() - 3 * 86_400_000;
        insert(&db, &entry(old)).unwrap();
        insert(&db, &entry(now_ms())).unwrap();

        assert!(
            purge_older_than(&db, now_ms() + 1).is_err(),
            "no debe borrar lo reciente"
        );
        assert_eq!(purge_older_than(&db, old + 1).unwrap(), 1);
        assert_eq!(latest(&db, 10).unwrap().len(), 1);
    }

    #[test]
    fn exports_jsonl() {
        let db = Database::open_in_memory().unwrap();
        insert(&db, &entry(1)).unwrap();
        insert(&db, &entry(2)).unwrap();
        let mut out = Vec::new();
        assert_eq!(export_jsonl(&db, &mut out).unwrap(), 2);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(text.contains("\"operation\":\"commit\""));
    }
}

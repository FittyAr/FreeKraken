//! Cola local de eventos de telemetría (solo con consentimiento).
//!
//! El usuario puede inspeccionarla desde Preferencias antes de que se envíe.

use diesel::prelude::*;

use crate::schema::telemetry_queue;
use crate::{Database, Result};

#[derive(Debug, Clone, PartialEq, Eq, Queryable, Selectable)]
#[diesel(table_name = telemetry_queue)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct QueuedEvent {
    pub id: i32,
    pub at_ms: i64,
    pub name: String,
    pub payload: String,
}

#[derive(Insertable)]
#[diesel(table_name = telemetry_queue)]
struct Row<'a> {
    at_ms: i64,
    name: &'a str,
    payload: &'a str,
}

pub fn push(db: &Database, at_ms: i64, name: &str, payload: &str) -> Result<()> {
    db.with(|conn| {
        diesel::insert_into(telemetry_queue::table)
            .values(Row {
                at_ms,
                name,
                payload,
            })
            .execute(conn)?;
        Ok(())
    })
}

/// Eventos pendientes en orden de llegada, sin quitarlos de la cola.
pub fn peek(db: &Database, limit: i64) -> Result<Vec<QueuedEvent>> {
    db.with(|conn| {
        telemetry_queue::table
            .order(telemetry_queue::id.asc())
            .limit(limit)
            .select(QueuedEvent::as_select())
            .load(conn)
            .map_err(Into::into)
    })
}

/// Quita de la cola los eventos ya enviados (ids hasta `last_id` inclusive).
pub fn ack(db: &Database, last_id: i32) -> Result<usize> {
    db.with(|conn| {
        diesel::delete(telemetry_queue::table.filter(telemetry_queue::id.le(last_id)))
            .execute(conn)
            .map_err(Into::into)
    })
}

/// Vacía la cola (por ejemplo, al revocar el consentimiento).
pub fn clear(db: &Database) -> Result<usize> {
    db.with(|conn| {
        diesel::delete(telemetry_queue::table)
            .execute(conn)
            .map_err(Into::into)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_peek_ack_clear() {
        let db = Database::open_in_memory().unwrap();
        push(&db, 1, "app_started", "{}").unwrap();
        push(&db, 2, "repo_opened", "{\"repo\":\"hash\"}").unwrap();

        let events = peek(&db, 10).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].name, "app_started");

        assert_eq!(ack(&db, events[0].id).unwrap(), 1);
        assert_eq!(peek(&db, 10).unwrap().len(), 1);
        assert_eq!(clear(&db).unwrap(), 1);
    }
}

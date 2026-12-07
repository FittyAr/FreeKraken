//! Registro local de uso del asistente de IA (AI-07): una fila por petición
//! con la función, el proveedor, el modelo y los tamaños. Nunca guarda el
//! contenido enviado ni la respuesta.

use diesel::prelude::*;

use crate::schema::ai_usage;
use crate::{Database, Result};

/// Una petición registrada.
#[derive(Debug, Clone, PartialEq, Eq, Queryable, Selectable)]
#[diesel(table_name = ai_usage)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct AiUsage {
    pub id: i32,
    pub at_ms: i64,
    pub feature: String,
    pub provider: String,
    pub model: String,
    pub sent_bytes: i64,
    pub received_bytes: i64,
    /// Secretos tapados antes de enviar.
    pub redacted: i32,
    /// Si la petición terminó bien.
    pub ok: bool,
}

/// Petición nueva.
#[derive(Debug, Clone, Default, PartialEq, Eq, Insertable)]
#[diesel(table_name = ai_usage)]
pub struct NewAiUsage {
    pub at_ms: i64,
    pub feature: String,
    pub provider: String,
    pub model: String,
    pub sent_bytes: i64,
    pub received_bytes: i64,
    pub redacted: i32,
    pub ok: bool,
}

/// Totales desde una fecha.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageTotals {
    pub requests: i64,
    pub failed: i64,
    pub sent_bytes: i64,
    pub received_bytes: i64,
    pub redacted: i64,
}

pub fn insert(db: &Database, entry: &NewAiUsage) -> Result<()> {
    db.with(|conn| {
        diesel::insert_into(ai_usage::table)
            .values(entry)
            .execute(conn)?;
        Ok(())
    })
}

/// Las `limit` peticiones más recientes.
pub fn latest(db: &Database, limit: i64) -> Result<Vec<AiUsage>> {
    db.with(|conn| {
        ai_usage::table
            .order((ai_usage::at_ms.desc(), ai_usage::id.desc()))
            .limit(limit)
            .select(AiUsage::as_select())
            .load(conn)
            .map_err(Into::into)
    })
}

/// Totales de las peticiones desde `since_ms`.
pub fn totals_since(db: &Database, since_ms: i64) -> Result<UsageTotals> {
    let rows: Vec<(i64, i64, i32, bool)> = db.with(|conn| {
        ai_usage::table
            .filter(ai_usage::at_ms.ge(since_ms))
            .select((
                ai_usage::sent_bytes,
                ai_usage::received_bytes,
                ai_usage::redacted,
                ai_usage::ok,
            ))
            .load(conn)
            .map_err(Into::into)
    })?;
    Ok(rows.into_iter().fold(
        UsageTotals::default(),
        |mut totals, (sent, received, redacted, ok)| {
            totals.requests += 1;
            totals.failed += i64::from(!ok);
            totals.sent_bytes += sent;
            totals.received_bytes += received;
            totals.redacted += i64::from(redacted);
            totals
        },
    ))
}

/// Borra todo el registro.
pub fn clear(db: &Database) -> Result<usize> {
    db.with(|conn| {
        diesel::delete(ai_usage::table)
            .execute(conn)
            .map_err(Into::into)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_is_recorded_and_summed() {
        let db = Database::open_in_memory().unwrap();
        for (at_ms, ok) in [(10, true), (20, false), (30, true)] {
            insert(
                &db,
                &NewAiUsage {
                    at_ms,
                    feature: "commit_message".into(),
                    provider: "anthropic".into(),
                    model: "m".into(),
                    sent_bytes: 100,
                    received_bytes: 10,
                    redacted: 1,
                    ok,
                },
            )
            .unwrap();
        }
        let latest = latest(&db, 2).unwrap();
        assert_eq!(latest.iter().map(|u| u.at_ms).collect::<Vec<_>>(), [30, 20]);
        let totals = totals_since(&db, 15).unwrap();
        assert_eq!(
            totals,
            UsageTotals {
                requests: 2,
                failed: 1,
                sent_bytes: 200,
                received_bytes: 20,
                redacted: 2,
            }
        );
        assert_eq!(clear(&db).unwrap(), 3);
        assert_eq!(totals_since(&db, 0).unwrap(), UsageTotals::default());
    }
}

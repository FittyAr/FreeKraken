//! Valores pequeños que la app recuerda entre sesiones (la última carpeta
//! de clonado, los borradores de mensaje de commit), en JSON por clave.

use diesel::prelude::*;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::schema::app_state;
use crate::{Database, Result, now_ms};

/// Guarda `value` en `key`.
pub fn put<T: Serialize>(db: &Database, key: &str, value: &T) -> Result<()> {
    let payload = serde_json::to_string(value)
        .map_err(|e| diesel::result::Error::SerializationError(Box::new(e)))?;
    let now = now_ms();
    db.with(|conn| {
        diesel::insert_into(app_state::table)
            .values((
                app_state::state_key.eq(key),
                app_state::payload.eq(&payload),
                app_state::updated_at_ms.eq(now),
            ))
            .on_conflict(app_state::state_key)
            .do_update()
            .set((
                app_state::payload.eq(&payload),
                app_state::updated_at_ms.eq(now),
            ))
            .execute(conn)?;
        Ok(())
    })
}

/// Lo guardado en `key`. Un valor que ya no se entiende cuenta como
/// ausente.
pub fn get<T: DeserializeOwned>(db: &Database, key: &str) -> Result<Option<T>> {
    let payload: Option<String> = db.with(|conn| {
        app_state::table
            .find(key)
            .select(app_state::payload)
            .first(conn)
            .optional()
            .map_err(Into::into)
    })?;
    Ok(payload.and_then(|p| serde_json::from_str(&p).ok()))
}

/// Borra `key` (no es un error que no exista).
pub fn remove(db: &Database, key: &str) -> Result<()> {
    db.with(|conn| {
        diesel::delete(app_state::table.find(key)).execute(conn)?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_round_trip_and_can_be_removed() {
        let db = Database::open_in_memory().unwrap();
        assert_eq!(get::<String>(&db, "clone.dir").unwrap(), None);
        put(&db, "clone.dir", &"/home/ana/src").unwrap();
        put(&db, "clone.dir", &"/home/ana/otra").unwrap();
        assert_eq!(
            get::<String>(&db, "clone.dir").unwrap().as_deref(),
            Some("/home/ana/otra")
        );
        // Otro formato: ausente.
        assert_eq!(get::<u32>(&db, "clone.dir").unwrap(), None);
        remove(&db, "clone.dir").unwrap();
        remove(&db, "clone.dir").unwrap();
        assert_eq!(get::<String>(&db, "clone.dir").unwrap(), None);
    }
}

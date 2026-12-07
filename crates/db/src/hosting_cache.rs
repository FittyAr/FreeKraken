//! Caché de los proveedores de hosting: la última respuesta de cada lista o
//! detalle, en JSON, con la hora en que se trajo. Sirve para mostrar algo
//! sin conexión y para saber qué hay de nuevo (notificaciones).

use diesel::prelude::*;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::schema::hosting_cache;
use crate::{Database, Result, now_ms};

/// Un valor guardado y cuándo se trajo del proveedor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cached<T> {
    pub value: T,
    /// Milisegundos Unix.
    pub fetched_at_ms: i64,
}

/// Guarda `value` en `key` con la hora actual.
pub fn put<T: Serialize>(db: &Database, key: &str, value: &T) -> Result<()> {
    put_at(db, key, value, now_ms())
}

/// Guarda `value` en `key` con la hora `fetched_at_ms`.
pub fn put_at<T: Serialize>(db: &Database, key: &str, value: &T, fetched_at_ms: i64) -> Result<()> {
    let payload = serde_json::to_string(value)
        .map_err(|e| diesel::result::Error::SerializationError(Box::new(e)))?;
    db.with(|conn| {
        diesel::insert_into(hosting_cache::table)
            .values((
                hosting_cache::cache_key.eq(key),
                hosting_cache::payload.eq(&payload),
                hosting_cache::fetched_at_ms.eq(fetched_at_ms),
            ))
            .on_conflict(hosting_cache::cache_key)
            .do_update()
            .set((
                hosting_cache::payload.eq(&payload),
                hosting_cache::fetched_at_ms.eq(fetched_at_ms),
            ))
            .execute(conn)?;
        Ok(())
    })
}

/// Lo guardado en `key`. Un valor que ya no se entiende (cambió el formato
/// entre versiones) cuenta como ausente.
pub fn get<T: DeserializeOwned>(db: &Database, key: &str) -> Result<Option<Cached<T>>> {
    let row: Option<(String, i64)> = db.with(|conn| {
        hosting_cache::table
            .find(key)
            .select((hosting_cache::payload, hosting_cache::fetched_at_ms))
            .first(conn)
            .optional()
            .map_err(Into::into)
    })?;
    Ok(row.and_then(
        |(payload, fetched_at_ms)| match serde_json::from_str(&payload) {
            Ok(value) => Some(Cached {
                value,
                fetched_at_ms,
            }),
            Err(err) => {
                tracing::debug!(%err, "entrada de caché ilegible");
                None
            }
        },
    ))
}

/// Borra las entradas cuyas claves empiezan por `prefix` (al quitar una
/// cuenta).
pub fn forget(db: &Database, prefix: &str) -> Result<usize> {
    let pattern = format!(
        "{}%",
        prefix
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    );
    db.with(|conn| {
        diesel::delete(
            hosting_cache::table.filter(hosting_cache::cache_key.like(pattern).escape('\\')),
        )
        .execute(conn)
        .map_err(Into::into)
    })
}

/// Borra lo que lleva más de `max_age_ms` sin actualizarse.
pub fn prune(db: &Database, max_age_ms: i64) -> Result<usize> {
    let limit = now_ms() - max_age_ms;
    db.with(|conn| {
        diesel::delete(hosting_cache::table.filter(hosting_cache::fetched_at_ms.lt(limit)))
            .execute(conn)
            .map_err(Into::into)
    })
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn values_round_trip_and_are_replaced() {
        let db = Database::open_in_memory().unwrap();
        assert_eq!(get::<Vec<u32>>(&db, "k").unwrap(), None);
        put_at(&db, "k", &vec![1, 2], 10).unwrap();
        put_at(&db, "k", &vec![3], 20).unwrap();
        let cached = get::<Vec<u32>>(&db, "k").unwrap().unwrap();
        assert_eq!(
            cached,
            Cached {
                value: vec![3],
                fetched_at_ms: 20
            }
        );
        // Otro formato: como si no hubiera nada.
        assert_eq!(get::<String>(&db, "k").unwrap(), None);
    }

    #[test]
    fn entries_are_forgotten_by_prefix_and_age() {
        let db = Database::open_in_memory().unwrap();
        put_at(&db, "github:x:ana|a", &1, 0).unwrap();
        put_at(&db, "github:x:ana|b", &2, now_ms()).unwrap();
        put_at(&db, "github:x:an_|c", &3, now_ms()).unwrap();
        assert_eq!(prune(&db, 60_000).unwrap(), 1);
        // `_` no es comodín.
        assert_eq!(forget(&db, "github:x:an_|").unwrap(), 1);
        assert_eq!(get::<i32>(&db, "github:x:ana|b").unwrap().unwrap().value, 2);
    }
}

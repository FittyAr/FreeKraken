//! Ajustes de cada repo que la app recuerda entre sesiones (clave y valor
//! de texto). Se borran con el repo.

use diesel::prelude::*;

use crate::schema::repo_settings;
use crate::{Database, Result};

/// Rama objetivo de la predicción de conflictos (OP-14).
pub const PREDICTION_TARGET: &str = "prediction_target";

/// URL del remoto principal, para volver a clonar el repo si su carpeta
/// desaparece (REPO-07).
pub const REMOTE_URL: &str = "remote_url";

/// Orden, ancho y visibilidad de las columnas del grafo, en JSON (GRAPH-03).
pub const GRAPH_COLUMNS: &str = "graph_columns";

/// Valor de `setting` en el repo `repository_id`.
pub fn get(db: &Database, repository_id: i32, setting: &str) -> Result<Option<String>> {
    db.with(|conn| {
        repo_settings::table
            .find((repository_id, setting))
            .select(repo_settings::value)
            .first(conn)
            .optional()
            .map_err(Into::into)
    })
}

/// Valores de `setting` en todos los repos que lo tienen.
pub fn all(db: &Database, setting: &str) -> Result<Vec<String>> {
    db.with(|conn| {
        repo_settings::table
            .filter(repo_settings::setting.eq(setting))
            .select(repo_settings::value)
            .load(conn)
            .map_err(Into::into)
    })
}

/// Guarda (o, con `None`, borra) `setting` en el repo `repository_id`.
pub fn set(db: &Database, repository_id: i32, setting: &str, value: Option<&str>) -> Result<()> {
    db.with(|conn| {
        match value {
            Some(value) => {
                diesel::insert_into(repo_settings::table)
                    .values((
                        repo_settings::repository_id.eq(repository_id),
                        repo_settings::setting.eq(setting),
                        repo_settings::value.eq(value),
                    ))
                    .on_conflict((repo_settings::repository_id, repo_settings::setting))
                    .do_update()
                    .set(repo_settings::value.eq(value))
                    .execute(conn)?;
            }
            None => {
                diesel::delete(repo_settings::table.find((repository_id, setting)))
                    .execute(conn)?;
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn settings_are_saved_replaced_cleared_and_removed_with_the_repo() {
        let db = Database::open_in_memory().unwrap();
        let repo = crate::repositories::touch(&db, std::path::Path::new("/tmp/r")).unwrap();
        let other = crate::repositories::touch(&db, std::path::Path::new("/tmp/o")).unwrap();
        assert_eq!(get(&db, repo.id, PREDICTION_TARGET).unwrap(), None);

        set(&db, repo.id, PREDICTION_TARGET, Some("develop")).unwrap();
        set(&db, other.id, PREDICTION_TARGET, Some("main")).unwrap();
        set(&db, repo.id, PREDICTION_TARGET, Some("origin/main")).unwrap();
        assert_eq!(
            get(&db, repo.id, PREDICTION_TARGET).unwrap().as_deref(),
            Some("origin/main")
        );

        let mut values = all(&db, PREDICTION_TARGET).unwrap();
        values.sort();
        assert_eq!(values, ["main", "origin/main"]);

        set(&db, other.id, PREDICTION_TARGET, None).unwrap();
        assert_eq!(get(&db, other.id, PREDICTION_TARGET).unwrap(), None);

        crate::repositories::remove(&db, repo.id).unwrap();
        assert_eq!(get(&db, repo.id, PREDICTION_TARGET).unwrap(), None);
    }
}

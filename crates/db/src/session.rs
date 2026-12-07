//! Pestañas abiertas por perfil, para restaurarlas al arrancar (TAB-04).

use diesel::prelude::*;

use crate::repositories::{Repository, Row, attach_groups};
use crate::schema::{repositories, session_tabs};
use crate::{Database, Result};

/// Pestaña guardada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedTab {
    pub repository: Repository,
    pub alias: Option<String>,
    pub active: bool,
}

/// Pestaña a guardar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabToSave {
    pub repository_id: i32,
    pub alias: Option<String>,
    pub active: bool,
}

#[derive(Insertable)]
#[diesel(table_name = session_tabs)]
struct NewTab<'a> {
    profile: &'a str,
    position: i32,
    repository_id: i32,
    alias: Option<&'a str>,
    active: bool,
}

/// Reemplaza las pestañas del perfil por `tabs`, en orden.
pub fn save(db: &Database, profile: &str, tabs: &[TabToSave]) -> Result<()> {
    db.transaction(|conn| {
        diesel::delete(session_tabs::table.filter(session_tabs::profile.eq(profile)))
            .execute(conn)?;
        let rows: Vec<NewTab<'_>> = tabs
            .iter()
            .enumerate()
            .map(|(position, tab)| NewTab {
                profile,
                position: i32::try_from(position).unwrap_or(i32::MAX),
                repository_id: tab.repository_id,
                alias: tab.alias.as_deref(),
                active: tab.active,
            })
            .collect();
        diesel::insert_into(session_tabs::table)
            .values(&rows)
            .execute(conn)?;
        Ok(())
    })
}

/// Pestañas guardadas del perfil, en orden.
pub fn load(db: &Database, profile: &str) -> Result<Vec<SavedTab>> {
    db.with(|conn| {
        let rows: Vec<(Row, Option<String>, bool)> = session_tabs::table
            .inner_join(repositories::table)
            .filter(session_tabs::profile.eq(profile))
            .order(session_tabs::position.asc())
            .select((Row::as_select(), session_tabs::alias, session_tabs::active))
            .load(conn)?;
        let (repos, extra): (Vec<_>, Vec<_>) = rows
            .into_iter()
            .map(|(row, alias, active)| (row, (alias, active)))
            .unzip();
        Ok(attach_groups(conn, repos)?
            .into_iter()
            .zip(extra)
            .map(|(repository, (alias, active))| SavedTab {
                repository,
                alias,
                active,
            })
            .collect())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn saves_and_restores_tabs_in_order() {
        let db = Database::open_in_memory().unwrap();
        let a = crate::repositories::touch(&db, Path::new("/r/a")).unwrap();
        let b = crate::repositories::touch(&db, Path::new("/r/b")).unwrap();
        save(
            &db,
            "default",
            &[
                TabToSave {
                    repository_id: b.id,
                    alias: Some("bee".into()),
                    active: false,
                },
                TabToSave {
                    repository_id: a.id,
                    alias: None,
                    active: true,
                },
            ],
        )
        .unwrap();
        let tabs = load(&db, "default").unwrap();
        let summary: Vec<_> = tabs
            .iter()
            .map(|t| (t.repository.path.as_str(), t.alias.as_deref(), t.active))
            .collect();
        assert_eq!(
            summary,
            vec![("/r/b", Some("bee"), false), ("/r/a", None, true)]
        );

        // Guardar de nuevo reemplaza; otros perfiles no se tocan.
        save(&db, "default", &[]).unwrap();
        assert!(load(&db, "default").unwrap().is_empty());
        assert!(load(&db, "otro").unwrap().is_empty());
    }

    #[test]
    fn removing_a_repository_removes_its_tabs() {
        let db = Database::open_in_memory().unwrap();
        let a = crate::repositories::touch(&db, Path::new("/r/a")).unwrap();
        save(
            &db,
            "default",
            &[TabToSave {
                repository_id: a.id,
                alias: None,
                active: true,
            }],
        )
        .unwrap();
        crate::repositories::remove(&db, a.id).unwrap();
        assert!(load(&db, "default").unwrap().is_empty());
    }
}

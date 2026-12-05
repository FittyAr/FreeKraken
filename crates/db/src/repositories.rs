//! Repositorios conocidos por la aplicación.

use std::path::Path;

use diesel::prelude::*;

use crate::schema::repositories;
use crate::{Database, Result, now_ms};

#[derive(Debug, Clone, PartialEq, Eq, Queryable, Selectable, Identifiable)]
#[diesel(table_name = repositories)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct Repository {
    pub id: i32,
    pub path: String,
    pub alias: Option<String>,
    pub favorite: bool,
    pub missing: bool,
    pub created_at_ms: i64,
    pub last_opened_at_ms: Option<i64>,
    /// Grupo del gestor de repos.
    pub group_name: Option<String>,
}

impl Repository {
    /// Nombre visible: el alias o el nombre de la carpeta.
    pub fn display_name(&self) -> &str {
        self.alias.as_deref().unwrap_or_else(|| {
            Path::new(&self.path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&self.path)
        })
    }
}

#[derive(Insertable)]
#[diesel(table_name = repositories)]
struct NewRepository<'a> {
    path: &'a str,
    created_at_ms: i64,
    last_opened_at_ms: Option<i64>,
}

/// Registra que se abrió `path`: lo crea si no existe y actualiza la fecha.
pub fn touch(db: &Database, path: &Path) -> Result<Repository> {
    let path = path.to_string_lossy();
    let now = now_ms();
    db.with(|conn| {
        diesel::insert_into(repositories::table)
            .values(&NewRepository {
                path: &path,
                created_at_ms: now,
                last_opened_at_ms: Some(now),
            })
            .on_conflict(repositories::path)
            .do_update()
            .set((
                repositories::last_opened_at_ms.eq(Some(now)),
                repositories::missing.eq(false),
            ))
            .returning(Repository::as_returning())
            .get_result(conn)
            .map_err(Into::into)
    })
}

/// Repos ordenados por último uso.
pub fn recent(db: &Database, limit: i64) -> Result<Vec<Repository>> {
    db.with(|conn| {
        repositories::table
            .order(repositories::last_opened_at_ms.desc())
            .limit(limit)
            .select(Repository::as_select())
            .load(conn)
            .map_err(Into::into)
    })
}

/// Todos los repos conocidos: favoritos primero y luego por último uso.
pub fn all(db: &Database) -> Result<Vec<Repository>> {
    db.with(|conn| {
        repositories::table
            .order((
                repositories::favorite.desc(),
                repositories::last_opened_at_ms.desc(),
                repositories::id.desc(),
            ))
            .select(Repository::as_select())
            .load(conn)
            .map_err(Into::into)
    })
}

/// Nombres de los grupos en uso, en orden alfabético.
pub fn groups(db: &Database) -> Result<Vec<String>> {
    db.with(|conn| {
        repositories::table
            .filter(repositories::group_name.is_not_null())
            .select(repositories::group_name.assume_not_null())
            .distinct()
            .order(repositories::group_name)
            .load(conn)
            .map_err(Into::into)
    })
}

pub fn set_group(db: &Database, id: i32, group: Option<&str>) -> Result<()> {
    let group = group.map(str::trim).filter(|g| !g.is_empty());
    db.with(|conn| {
        diesel::update(repositories::table.find(id))
            .set(repositories::group_name.eq(group))
            .execute(conn)?;
        Ok(())
    })
}

pub fn set_alias(db: &Database, id: i32, alias: Option<&str>) -> Result<()> {
    let alias = alias.map(str::trim).filter(|a| !a.is_empty());
    db.with(|conn| {
        diesel::update(repositories::table.find(id))
            .set(repositories::alias.eq(alias))
            .execute(conn)?;
        Ok(())
    })
}

pub fn set_favorite(db: &Database, id: i32, favorite: bool) -> Result<()> {
    db.with(|conn| {
        diesel::update(repositories::table.find(id))
            .set(repositories::favorite.eq(favorite))
            .execute(conn)?;
        Ok(())
    })
}

pub fn set_missing(db: &Database, id: i32, missing: bool) -> Result<()> {
    db.with(|conn| {
        diesel::update(repositories::table.find(id))
            .set(repositories::missing.eq(missing))
            .execute(conn)?;
        Ok(())
    })
}

pub fn remove(db: &Database, id: i32) -> Result<()> {
    db.with(|conn| {
        diesel::delete(repositories::table.find(id)).execute(conn)?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn touch_is_idempotent_and_updates_order() {
        let db = Database::open_in_memory().unwrap();
        let a = touch(&db, Path::new("/code/a")).unwrap();
        let b = touch(&db, Path::new("/code/b")).unwrap();
        assert_ne!(a.id, b.id);

        std::thread::sleep(std::time::Duration::from_millis(2));
        let a_again = touch(&db, Path::new("/code/a")).unwrap();
        assert_eq!(a_again.id, a.id);

        let names: Vec<_> = recent(&db, 10)
            .unwrap()
            .iter()
            .map(|r| r.display_name().to_owned())
            .collect();
        assert_eq!(names, ["a", "b"]);
    }

    #[test]
    fn groups_and_full_listing() {
        let db = Database::open_in_memory().unwrap();
        let a = touch(&db, Path::new("/code/a")).unwrap();
        let b = touch(&db, Path::new("/code/b")).unwrap();
        let c = touch(&db, Path::new("/code/c")).unwrap();
        set_group(&db, a.id, Some("Trabajo")).unwrap();
        set_group(&db, b.id, Some("  Personal ")).unwrap();
        set_group(&db, c.id, Some("Trabajo")).unwrap();
        assert_eq!(groups(&db).unwrap(), ["Personal", "Trabajo"]);
        // Un nombre vacío quita el grupo.
        set_group(&db, b.id, Some(" ")).unwrap();
        assert_eq!(groups(&db).unwrap(), ["Trabajo"]);

        set_favorite(&db, a.id, true).unwrap();
        let names: Vec<_> = all(&db)
            .unwrap()
            .iter()
            .map(|r| r.display_name().to_owned())
            .collect();
        assert_eq!(names, ["a", "c", "b"]);
    }

    #[test]
    fn alias_favorite_missing_and_remove() {
        let db = Database::open_in_memory().unwrap();
        let repo = touch(&db, Path::new("/code/proyecto")).unwrap();

        set_alias(&db, repo.id, Some("Mi proyecto")).unwrap();
        set_favorite(&db, repo.id, true).unwrap();
        set_missing(&db, repo.id, true).unwrap();
        let stored = recent(&db, 1).unwrap().remove(0);
        assert_eq!(stored.display_name(), "Mi proyecto");
        assert!(stored.favorite && stored.missing);

        // Volver a abrirlo lo marca como presente.
        assert!(!touch(&db, Path::new("/code/proyecto")).unwrap().missing);

        remove(&db, repo.id).unwrap();
        assert!(recent(&db, 10).unwrap().is_empty());
    }
}

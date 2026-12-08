//! Repositorios conocidos por la aplicación.

use std::path::Path;

use diesel::prelude::*;

use crate::schema::{repositories, repository_groups};
use crate::{Database, Result, now_ms};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    pub id: i32,
    pub path: String,
    pub alias: Option<String>,
    pub favorite: bool,
    pub missing: bool,
    pub created_at_ms: i64,
    pub last_opened_at_ms: Option<i64>,
    /// Grupos (espacios de trabajo) del gestor de repos en los que está, en
    /// orden alfabético. Un repo puede estar en varios.
    pub groups: Vec<String>,
}

/// Fila de `repositories` (los grupos van en otra tabla).
#[derive(Queryable, Selectable)]
#[diesel(table_name = repositories)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub(crate) struct Row {
    id: i32,
    path: String,
    alias: Option<String>,
    favorite: bool,
    missing: bool,
    created_at_ms: i64,
    last_opened_at_ms: Option<i64>,
}

impl Row {
    fn with_groups(self, groups: Vec<String>) -> Repository {
        Repository {
            id: self.id,
            path: self.path,
            alias: self.alias,
            favorite: self.favorite,
            missing: self.missing,
            created_at_ms: self.created_at_ms,
            last_opened_at_ms: self.last_opened_at_ms,
            groups,
        }
    }
}

/// Completa las filas con sus grupos.
pub(crate) fn attach_groups(
    conn: &mut SqliteConnection,
    rows: Vec<Row>,
) -> Result<Vec<Repository>> {
    let ids: Vec<i32> = rows.iter().map(|r| r.id).collect();
    let pairs: Vec<(i32, String)> = repository_groups::table
        .filter(repository_groups::repository_id.eq_any(&ids))
        .order(repository_groups::group_name)
        .select((
            repository_groups::repository_id,
            repository_groups::group_name,
        ))
        .load(conn)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let groups = pairs
                .iter()
                .filter(|(id, _)| *id == row.id)
                .map(|(_, name)| name.clone())
                .collect();
            row.with_groups(groups)
        })
        .collect())
}

impl Repository {
    /// Si está en el grupo `group`.
    pub fn in_group(&self, group: &str) -> bool {
        self.groups.iter().any(|g| g == group)
    }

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
        let row = diesel::insert_into(repositories::table)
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
            .returning(Row::as_returning())
            .get_result(conn)?;
        Ok(attach_groups(conn, vec![row])?.remove(0))
    })
}

/// Repos ordenados por último uso.
pub fn recent(db: &Database, limit: i64) -> Result<Vec<Repository>> {
    db.with(|conn| {
        let rows = repositories::table
            .order(repositories::last_opened_at_ms.desc())
            .limit(limit)
            .select(Row::as_select())
            .load(conn)?;
        attach_groups(conn, rows)
    })
}

/// Todos los repos conocidos: favoritos primero y luego por último uso.
pub fn all(db: &Database) -> Result<Vec<Repository>> {
    db.with(|conn| {
        let rows = repositories::table
            .order((
                repositories::favorite.desc(),
                repositories::last_opened_at_ms.desc(),
                repositories::id.desc(),
            ))
            .select(Row::as_select())
            .load(conn)?;
        attach_groups(conn, rows)
    })
}

/// Nombres de los grupos en uso, en orden alfabético.
pub fn groups(db: &Database) -> Result<Vec<String>> {
    db.with(|conn| {
        repository_groups::table
            .select(repository_groups::group_name)
            .distinct()
            .order(repository_groups::group_name)
            .load(conn)
            .map_err(Into::into)
    })
}

/// Añade el repo al grupo `group` (sin quitarlo de los demás). Un nombre
/// vacío no hace nada.
pub fn add_to_group(db: &Database, id: i32, group: &str) -> Result<()> {
    let group = group.trim();
    if group.is_empty() {
        return Ok(());
    }
    db.with(|conn| {
        diesel::insert_or_ignore_into(repository_groups::table)
            .values((
                repository_groups::repository_id.eq(id),
                repository_groups::group_name.eq(group),
            ))
            .execute(conn)?;
        Ok(())
    })
}

/// Quita el repo del grupo `group`.
pub fn remove_from_group(db: &Database, id: i32, group: &str) -> Result<()> {
    db.with(|conn| {
        diesel::delete(
            repository_groups::table
                .filter(repository_groups::repository_id.eq(id))
                .filter(repository_groups::group_name.eq(group)),
        )
        .execute(conn)?;
        Ok(())
    })
}

/// Quita el repo de todos sus grupos.
pub fn clear_groups(db: &Database, id: i32) -> Result<()> {
    db.with(|conn| {
        diesel::delete(repository_groups::table.filter(repository_groups::repository_id.eq(id)))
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

/// Cambia la carpeta del repo `id` (se movió de sitio) y lo marca como
/// presente. Si ya hay otro repo registrado en `path`, se borra ese: el
/// que se conserva es el que tiene alias, grupos y ajustes.
pub fn set_path(db: &Database, id: i32, path: &Path) -> Result<()> {
    let path = path.to_string_lossy();
    db.transaction(|conn| {
        diesel::delete(
            repositories::table
                .filter(repositories::path.eq(path.as_ref()))
                .filter(repositories::id.ne(id)),
        )
        .execute(conn)?;
        diesel::update(repositories::table.find(id))
            .set((
                repositories::path.eq(path.as_ref()),
                repositories::missing.eq(false),
            ))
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

/// Cambia la carpeta de un repo (se movió de sitio) y lo da por presente.
pub fn set_path(db: &Database, id: i32, path: &Path) -> Result<()> {
    let path = path.to_string_lossy().into_owned();
    db.with(|conn| {
        diesel::update(repositories::table.find(id))
            .set((repositories::path.eq(path), repositories::missing.eq(false)))
            .execute(conn)?;
        Ok(())
    })
}

/// Renombra un grupo en todos sus repos. Si ya existía `new`, se juntan.
pub fn rename_group(db: &Database, old: &str, new: &str) -> Result<()> {
    let new = new.trim();
    if new.is_empty() || new == old {
        return Ok(());
    }
    db.transaction(|conn| {
        let ids: Vec<i32> = repository_groups::table
            .filter(repository_groups::group_name.eq(old))
            .select(repository_groups::repository_id)
            .load(conn)?;
        for id in ids {
            diesel::insert_or_ignore_into(repository_groups::table)
                .values((
                    repository_groups::repository_id.eq(id),
                    repository_groups::group_name.eq(new),
                ))
                .execute(conn)?;
        }
        diesel::delete(repository_groups::table.filter(repository_groups::group_name.eq(old)))
            .execute(conn)?;
        Ok(())
    })
}

/// Borra un grupo: sus repos siguen en el gestor.
pub fn delete_group(db: &Database, group: &str) -> Result<()> {
    db.with(|conn| {
        diesel::delete(repository_groups::table.filter(repository_groups::group_name.eq(group)))
            .execute(conn)?;
        Ok(())
    })
}

/// Quita del gestor (no del disco) todos los repos de un grupo. Devuelve
/// cuántos.
pub fn remove_group_repos(db: &Database, group: &str) -> Result<usize> {
    db.transaction(|conn| {
        let ids: Vec<i32> = repository_groups::table
            .filter(repository_groups::group_name.eq(group))
            .select(repository_groups::repository_id)
            .load(conn)?;
        diesel::delete(
            repository_groups::table.filter(repository_groups::repository_id.eq_any(&ids)),
        )
        .execute(conn)?;
        let removed = diesel::delete(repositories::table.filter(repositories::id.eq_any(&ids)))
            .execute(conn)?;
        Ok(removed)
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
        add_to_group(&db, a.id, "Trabajo").unwrap();
        add_to_group(&db, b.id, "  Personal ").unwrap();
        add_to_group(&db, c.id, "Trabajo").unwrap();
        assert_eq!(groups(&db).unwrap(), ["Personal", "Trabajo"]);
        // Un nombre vacío no crea grupo.
        add_to_group(&db, b.id, " ").unwrap();
        remove_from_group(&db, b.id, "Personal").unwrap();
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
    fn a_repo_can_be_in_several_groups() {
        let db = Database::open_in_memory().unwrap();
        let a = touch(&db, Path::new("/code/a")).unwrap();
        let b = touch(&db, Path::new("/code/b")).unwrap();
        add_to_group(&db, a.id, "Trabajo").unwrap();
        add_to_group(&db, a.id, "Cliente").unwrap();
        // Repetirlo no lo duplica.
        add_to_group(&db, a.id, "Trabajo").unwrap();
        add_to_group(&db, b.id, "Trabajo").unwrap();

        let repos = all(&db).unwrap();
        let a_now = repos.iter().find(|r| r.id == a.id).unwrap();
        assert_eq!(a_now.groups, ["Cliente", "Trabajo"]);
        assert!(a_now.in_group("Cliente") && !a_now.in_group("Personal"));
        assert_eq!(
            touch(&db, Path::new("/code/a")).unwrap().groups,
            a_now.groups
        );

        remove_from_group(&db, a.id, "Trabajo").unwrap();
        assert_eq!(
            recent(&db, 10)
                .unwrap()
                .iter()
                .find(|r| r.id == a.id)
                .unwrap()
                .groups,
            ["Cliente"]
        );
        clear_groups(&db, a.id).unwrap();
        assert_eq!(groups(&db).unwrap(), ["Trabajo"]);

        // Borrar el repo borra sus grupos.
        remove(&db, b.id).unwrap();
        assert!(groups(&db).unwrap().is_empty());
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

    #[test]
    fn set_path_moves_the_repo_and_replaces_a_duplicate() {
        let db = Database::open_in_memory().unwrap();
        let old = touch(&db, Path::new("/code/viejo")).unwrap();
        set_alias(&db, old.id, Some("Proyecto")).unwrap();
        set_missing(&db, old.id, true).unwrap();
        // La carpeta nueva ya se había abierto por su cuenta.
        touch(&db, Path::new("/code/nuevo")).unwrap();

        set_path(&db, old.id, Path::new("/code/nuevo")).unwrap();
        let all = all(&db).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, old.id);
        assert_eq!(all[0].path, "/code/nuevo");
        assert_eq!(all[0].display_name(), "Proyecto");
        assert!(!all[0].missing);
    }

    #[test]
    fn groups_can_be_renamed_deleted_and_emptied() {
        let db = Database::open_in_memory().unwrap();
        let a = touch(&db, Path::new("/code/a")).unwrap();
        let b = touch(&db, Path::new("/code/b")).unwrap();
        let c = touch(&db, Path::new("/code/c")).unwrap();
        add_to_group(&db, a.id, "trabajo").unwrap();
        add_to_group(&db, b.id, "trabajo").unwrap();
        add_to_group(&db, b.id, "empleo").unwrap();
        add_to_group(&db, c.id, "otros").unwrap();

        rename_group(&db, "trabajo", "empleo").unwrap();
        assert_eq!(groups(&db).unwrap(), ["empleo", "otros"]);
        let in_empleo = all(&db)
            .unwrap()
            .iter()
            .filter(|r| r.in_group("empleo"))
            .count();
        assert_eq!(in_empleo, 2);

        delete_group(&db, "otros").unwrap();
        assert_eq!(groups(&db).unwrap(), ["empleo"]);
        assert_eq!(all(&db).unwrap().len(), 3);

        assert_eq!(remove_group_repos(&db, "empleo").unwrap(), 2);
        let left: Vec<_> = all(&db).unwrap().into_iter().map(|r| r.path).collect();
        assert_eq!(left, ["/code/c"]);

        set_path(&db, c.id, Path::new("/nuevo/c")).unwrap();
        assert_eq!(all(&db).unwrap()[0].path, "/nuevo/c");
    }
}

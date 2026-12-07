//! Cuentas de hosting, la cuenta asignada a cada repo, el estado de los
//! elementos del Launchpad (fijados y pospuestos) y sus vistas guardadas.

use diesel::prelude::*;

use crate::schema::{accounts, launchpad_items, launchpad_views, repository_accounts};
use crate::{Database, Result, now_ms};

#[derive(Debug, Clone, PartialEq, Eq, Queryable, Selectable, Identifiable)]
#[diesel(table_name = accounts)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct AccountRow {
    pub id: i32,
    /// Identificador del proveedor (`github`, `gitlab`…).
    pub kind: String,
    pub host: String,
    pub username: String,
    pub api_base: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Insertable)]
#[diesel(table_name = accounts)]
struct NewAccount<'a> {
    kind: &'a str,
    host: &'a str,
    username: &'a str,
    api_base: Option<&'a str>,
    created_at_ms: i64,
}

/// Añade una cuenta (o actualiza su URL de API si ya existía).
pub fn add(
    db: &Database,
    kind: &str,
    host: &str,
    username: &str,
    api_base: Option<&str>,
) -> Result<AccountRow> {
    db.with(|conn| {
        diesel::insert_into(accounts::table)
            .values(&NewAccount {
                kind,
                host,
                username,
                api_base,
                created_at_ms: now_ms(),
            })
            .on_conflict((accounts::kind, accounts::host, accounts::username))
            .do_update()
            .set(accounts::api_base.eq(api_base))
            .returning(AccountRow::as_returning())
            .get_result(conn)
            .map_err(Into::into)
    })
}

/// Todas las cuentas, en orden de alta.
pub fn list(db: &Database) -> Result<Vec<AccountRow>> {
    db.with(|conn| {
        accounts::table
            .order(accounts::id)
            .select(AccountRow::as_select())
            .load(conn)
            .map_err(Into::into)
    })
}

pub fn remove(db: &Database, id: i32) -> Result<()> {
    db.with(|conn| {
        diesel::delete(repository_accounts::table.filter(repository_accounts::account_id.eq(id)))
            .execute(conn)?;
        diesel::delete(accounts::table.find(id)).execute(conn)?;
        Ok(())
    })
}

/// Asigna (o quita, con `None`) la cuenta de un repo.
pub fn assign(db: &Database, repository_id: i32, account_id: Option<i32>) -> Result<()> {
    db.with(|conn| {
        match account_id {
            Some(account_id) => {
                diesel::insert_into(repository_accounts::table)
                    .values((
                        repository_accounts::repository_id.eq(repository_id),
                        repository_accounts::account_id.eq(account_id),
                    ))
                    .on_conflict(repository_accounts::repository_id)
                    .do_update()
                    .set(repository_accounts::account_id.eq(account_id))
                    .execute(conn)?;
            }
            None => {
                diesel::delete(repository_accounts::table.find(repository_id)).execute(conn)?;
            }
        }
        Ok(())
    })
}

/// Cuenta asignada a un repo.
pub fn assigned(db: &Database, repository_id: i32) -> Result<Option<i32>> {
    db.with(|conn| {
        repository_accounts::table
            .find(repository_id)
            .select(repository_accounts::account_id)
            .first(conn)
            .optional()
            .map_err(Into::into)
    })
}

/// Estado de un elemento del Launchpad.
#[derive(Debug, Clone, PartialEq, Eq, Queryable, Selectable)]
#[diesel(table_name = launchpad_items)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct LaunchpadState {
    pub item_key: String,
    pub pinned: bool,
    pub snoozed_until_ms: Option<i64>,
}

fn upsert(db: &Database, state: &LaunchpadState) -> Result<()> {
    db.with(|conn| {
        diesel::insert_into(launchpad_items::table)
            .values((
                launchpad_items::item_key.eq(&state.item_key),
                launchpad_items::pinned.eq(state.pinned),
                launchpad_items::snoozed_until_ms.eq(state.snoozed_until_ms),
            ))
            .on_conflict(launchpad_items::item_key)
            .do_update()
            .set((
                launchpad_items::pinned.eq(state.pinned),
                launchpad_items::snoozed_until_ms.eq(state.snoozed_until_ms),
            ))
            .execute(conn)?;
        Ok(())
    })
}

/// Estado guardado de todos los elementos.
pub fn launchpad_states(db: &Database) -> Result<Vec<LaunchpadState>> {
    db.with(|conn| {
        launchpad_items::table
            .select(LaunchpadState::as_select())
            .load(conn)
            .map_err(Into::into)
    })
}

fn state_of(db: &Database, key: &str) -> Result<LaunchpadState> {
    Ok(launchpad_states(db)?
        .into_iter()
        .find(|s| s.item_key == key)
        .unwrap_or(LaunchpadState {
            item_key: key.to_owned(),
            pinned: false,
            snoozed_until_ms: None,
        }))
}

pub fn set_pinned(db: &Database, key: &str, pinned: bool) -> Result<()> {
    let state = state_of(db, key)?;
    upsert(db, &LaunchpadState { pinned, ..state })
}

/// Aplaza hasta `until_ms` (o deja de posponer con `None`).
pub fn snooze(db: &Database, key: &str, until_ms: Option<i64>) -> Result<()> {
    let state = state_of(db, key)?;
    upsert(
        db,
        &LaunchpadState {
            snoozed_until_ms: until_ms,
            ..state
        },
    )
}

/// Vista filtrada guardada del Launchpad.
#[derive(Debug, Clone, PartialEq, Eq, Queryable, Selectable)]
#[diesel(table_name = launchpad_views)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct LaunchpadView {
    pub name: String,
    /// Qué se muestra (`all`, `pulls`, `issues`, `wips`, `snoozed`).
    pub show: String,
    /// Texto del filtro.
    pub filter: String,
    pub created_at_ms: i64,
}

/// Vistas guardadas, por nombre.
pub fn launchpad_views(db: &Database) -> Result<Vec<LaunchpadView>> {
    db.with(|conn| {
        launchpad_views::table
            .order(launchpad_views::name)
            .select(LaunchpadView::as_select())
            .load(conn)
            .map_err(Into::into)
    })
}

/// Guarda una vista; si ya hay una con ese nombre, la reemplaza.
pub fn save_launchpad_view(db: &Database, name: &str, show: &str, filter: &str) -> Result<()> {
    db.with(|conn| {
        diesel::insert_into(launchpad_views::table)
            .values((
                launchpad_views::name.eq(name),
                launchpad_views::show.eq(show),
                launchpad_views::filter.eq(filter),
                launchpad_views::created_at_ms.eq(now_ms()),
            ))
            .on_conflict(launchpad_views::name)
            .do_update()
            .set((
                launchpad_views::show.eq(show),
                launchpad_views::filter.eq(filter),
            ))
            .execute(conn)?;
        Ok(())
    })
}

pub fn delete_launchpad_view(db: &Database, name: &str) -> Result<()> {
    db.with(|conn| {
        diesel::delete(launchpad_views::table.find(name)).execute(conn)?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::path::Path;

    #[test]
    fn accounts_assignments_and_launchpad() {
        let db = Database::open_in_memory().unwrap();
        let gh = add(&db, "github", "github.com", "yo", None).unwrap();
        let again = add(&db, "github", "github.com", "yo", Some("http://x")).unwrap();
        assert_eq!(gh.id, again.id);
        assert_eq!(again.api_base.as_deref(), Some("http://x"));
        let gl = add(&db, "gitlab", "gitlab.com", "yo", None).unwrap();
        assert_eq!(list(&db).unwrap().len(), 2);

        let repo = crate::repositories::touch(&db, Path::new("/code/a")).unwrap();
        assert_eq!(assigned(&db, repo.id).unwrap(), None);
        assign(&db, repo.id, Some(gl.id)).unwrap();
        assign(&db, repo.id, Some(gh.id)).unwrap();
        assert_eq!(assigned(&db, repo.id).unwrap(), Some(gh.id));
        remove(&db, gh.id).unwrap();
        assert_eq!(assigned(&db, repo.id).unwrap(), None);
        assert_eq!(list(&db).unwrap(), [gl]);

        set_pinned(&db, "k1", true).unwrap();
        snooze(&db, "k1", Some(1_000)).unwrap();
        snooze(&db, "k2", Some(5)).unwrap();
        let states = launchpad_states(&db).unwrap();
        assert_eq!(
            states.iter().find(|s| s.item_key == "k1").unwrap(),
            &LaunchpadState {
                item_key: "k1".into(),
                pinned: true,
                snoozed_until_ms: Some(1_000)
            }
        );
        assert_eq!(states.len(), 2);
    }

    #[test]
    fn launchpad_views_are_saved_replaced_and_deleted() {
        let db = Database::open_in_memory().unwrap();
        save_launchpad_view(&db, "Revisar", "pulls", "revisor:@yo").unwrap();
        save_launchpad_view(&db, "Mías", "issues", "").unwrap();
        save_launchpad_view(&db, "Revisar", "all", "revisor:@yo ci").unwrap();
        let views = launchpad_views(&db).unwrap();
        let names: Vec<_> = views.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["Mías", "Revisar"]);
        assert_eq!(views[1].show, "all");
        assert_eq!(views[1].filter, "revisor:@yo ci");
        delete_launchpad_view(&db, "Revisar").unwrap();
        assert_eq!(launchpad_views(&db).unwrap().len(), 1);
    }
}

//! Aspecto de los grupos del gestor de repos (REPO-03): orden, color y si
//! están ocultos. Los grupos en sí son los nombres de `repository_groups`;
//! aquí solo se guarda cómo se muestran, en `app_state`.

use serde::{Deserialize, Serialize};

use crate::{Database, Result, app_state};

const KEY: &str = "repo_groups.layout";

/// Cómo se muestra un grupo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupLayout {
    pub name: String,
    /// Índice de la paleta de colores de los carriles; `None`, sin color.
    #[serde(default)]
    pub color: Option<usize>,
    /// Oculto en el gestor (sus repos siguen en «Recientes» si no tienen
    /// otro grupo visible).
    #[serde(default)]
    pub hidden: bool,
}

impl GroupLayout {
    fn named(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            color: None,
            hidden: false,
        }
    }
}

/// Lo guardado, sin mezclar con los grupos en uso.
pub fn saved(db: &Database) -> Result<Vec<GroupLayout>> {
    Ok(app_state::get(db, KEY)?.unwrap_or_default())
}

fn save(db: &Database, layout: &[GroupLayout]) -> Result<()> {
    app_state::put(db, KEY, &layout)
}

/// Grupos en uso (`names`) en el orden y con el aspecto guardados. Los que
/// no tienen nada guardado van al final, en el orden en que llegan.
pub fn arrange(names: &[String], saved: &[GroupLayout]) -> Vec<GroupLayout> {
    let mut out: Vec<GroupLayout> = saved
        .iter()
        .filter(|g| names.contains(&g.name))
        .cloned()
        .collect();
    for name in names {
        if !out.iter().any(|g| g.name == *name) {
            out.push(GroupLayout::named(name));
        }
    }
    out
}

/// Grupos en uso con su aspecto, en orden.
pub fn layout(db: &Database) -> Result<Vec<GroupLayout>> {
    let names = crate::repositories::groups(db)?;
    Ok(arrange(&names, &saved(db)?))
}

/// Cambia el aspecto de `group` (y fija el orden actual de todos).
pub fn update(db: &Database, group: &str, change: impl FnOnce(&mut GroupLayout)) -> Result<()> {
    let mut all = layout(db)?;
    if let Some(entry) = all.iter_mut().find(|g| g.name == group) {
        change(entry);
    } else {
        let mut entry = GroupLayout::named(group);
        change(&mut entry);
        all.push(entry);
    }
    save(db, &all)
}

/// Mueve `group` `delta` puestos (negativo: hacia arriba). Fuera de rango
/// se queda en el extremo.
pub fn move_group(db: &Database, group: &str, delta: isize) -> Result<()> {
    let mut all = layout(db)?;
    let Some(from) = all.iter().position(|g| g.name == group) else {
        return Ok(());
    };
    let to = from.saturating_add_signed(delta).min(all.len() - 1);
    let entry = all.remove(from);
    all.insert(to, entry);
    save(db, &all)
}

/// Pone `group` en el sitio de `target` (al arrastrarlo y soltarlo sobre
/// él): si venía de arriba queda justo debajo de `target`; si venía de
/// abajo, justo encima.
pub fn move_group_to(db: &Database, group: &str, target: &str) -> Result<()> {
    let mut all = layout(db)?;
    let from = all.iter().position(|g| g.name == group);
    let to = all.iter().position(|g| g.name == target);
    let (Some(from), Some(to)) = (from, to) else {
        return Ok(());
    };
    if from == to {
        return Ok(());
    }
    let entry = all.remove(from);
    all.insert(to, entry);
    save(db, &all)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use pretty_assertions::assert_eq;

    use super::*;
    use crate::repositories::{add_to_group, touch};

    fn names(list: &[GroupLayout]) -> Vec<&str> {
        list.iter().map(|g| g.name.as_str()).collect()
    }

    #[test]
    fn arrange_keeps_saved_order_and_appends_new_groups() {
        let saved = vec![
            GroupLayout {
                name: "Trabajo".into(),
                color: Some(2),
                hidden: false,
            },
            GroupLayout::named("Borrado"),
            GroupLayout::named("Equipo"),
        ];
        let in_use: Vec<String> = ["Equipo", "Personal", "Trabajo"].map(String::from).to_vec();
        let arranged = arrange(&in_use, &saved);
        assert_eq!(names(&arranged), ["Trabajo", "Equipo", "Personal"]);
        assert_eq!(arranged[0].color, Some(2));
    }

    #[test]
    fn dropping_a_group_on_another_takes_its_place() {
        let db = Database::open_in_memory().unwrap();
        let a = touch(&db, Path::new("/code/a")).unwrap();
        for group in ["A", "B", "C", "D"] {
            add_to_group(&db, a.id, group).unwrap();
        }
        // Hacia abajo queda debajo del destino; hacia arriba, encima.
        move_group_to(&db, "A", "C").unwrap();
        assert_eq!(names(&layout(&db).unwrap()), ["B", "C", "A", "D"]);
        move_group_to(&db, "D", "B").unwrap();
        assert_eq!(names(&layout(&db).unwrap()), ["D", "B", "C", "A"]);
        // Sobre sí mismo o sobre un grupo que no existe, nada cambia.
        move_group_to(&db, "B", "B").unwrap();
        move_group_to(&db, "B", "Z").unwrap();
        assert_eq!(names(&layout(&db).unwrap()), ["D", "B", "C", "A"]);
    }

    #[test]
    fn order_color_and_hidden_persist() {
        let db = Database::open_in_memory().unwrap();
        let a = touch(&db, Path::new("/code/a")).unwrap();
        for group in ["A", "B", "C"] {
            add_to_group(&db, a.id, group).unwrap();
        }
        assert_eq!(names(&layout(&db).unwrap()), ["A", "B", "C"]);

        move_group(&db, "C", -1).unwrap();
        assert_eq!(names(&layout(&db).unwrap()), ["A", "C", "B"]);
        move_group(&db, "A", 10).unwrap();
        assert_eq!(names(&layout(&db).unwrap()), ["C", "B", "A"]);
        move_group(&db, "B", -10).unwrap();
        assert_eq!(names(&layout(&db).unwrap()), ["B", "C", "A"]);

        update(&db, "C", |g| {
            g.color = Some(4);
            g.hidden = true;
        })
        .unwrap();
        let c = layout(&db).unwrap().remove(1);
        assert_eq!((c.color, c.hidden), (Some(4), true));

        // Un grupo que se queda sin repos desaparece, pero se recuerda su
        // aspecto (y su puesto) por si vuelve.
        crate::repositories::remove_from_group(&db, a.id, "C").unwrap();
        assert_eq!(names(&layout(&db).unwrap()), ["B", "A"]);
        add_to_group(&db, a.id, "C").unwrap();
        let back = layout(&db).unwrap();
        assert_eq!(names(&back), ["B", "C", "A"]);
        assert!(back[1].hidden);
    }
}

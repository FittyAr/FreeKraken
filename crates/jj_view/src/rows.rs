//! Cálculos de la vista sin GPUI: carriles del grafo de changes y textos.

use std::collections::HashMap;

use freekraken_graph::{GraphLayout, Node, Row};
use freekraken_jj_cli::{Change, OpEntry};

/// Fila del grafo de un change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeRow {
    pub row: Row,
    /// Algún padre no está en la lista (jj lo marca como «revisiones
    /// omitidas»): la línea termina en el nodo.
    pub elided: bool,
}

/// Carriles de los changes, que llegan de hijos a padres. Solo se dibujan
/// las aristas hacia padres listados; las demás se marcan como omitidas.
pub fn layout_changes(changes: &[Change]) -> Vec<ChangeRow> {
    let index: HashMap<&str, u32> = changes
        .iter()
        .enumerate()
        .filter_map(|(ix, c)| Some((c.commit_id.as_str(), u32::try_from(ix).ok()?)))
        .collect();
    let mut layout = GraphLayout::new();
    changes
        .iter()
        .enumerate()
        .map(|(ix, change)| {
            let mut elided = false;
            let parents = change
                .parents
                .iter()
                .filter_map(|p| {
                    let found = index.get(p.as_str()).copied();
                    // El padre de todo es el commit raíz virtual (ceros).
                    if found.is_none() && !is_root_id(p) {
                        elided = true;
                    }
                    found
                })
                .collect();
            let row = layout.push(&Node {
                id: u32::try_from(ix).unwrap_or(u32::MAX),
                parents,
            });
            ChangeRow { row, elided }
        })
        .collect()
}

fn is_root_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b == b'0')
}

/// Lo que desharía «Deshacer»: la operación actual, salvo la inicial del
/// repo (no hay nada antes).
pub fn undo_label(operations: &[OpEntry]) -> Option<&str> {
    let current = operations.iter().position(|op| op.current)?;
    // La última de la lista es la más antigua: el workspace recién creado.
    (current + 1 < operations.len()).then(|| operations[current].description.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn change(id: &str, parents: &[&str]) -> Change {
        Change {
            change_id: format!("c{id}"),
            commit_id: id.to_owned(),
            parents: parents.iter().map(|p| (*p).to_owned()).collect(),
            ..Change::default()
        }
    }

    #[test]
    fn lanes_follow_parents_and_mark_elided_ones() {
        let root = "0".repeat(40);
        let changes = vec![
            change("a", &["b"]),
            change("x", &["fuera"]),
            change("b", &[&root]),
        ];
        let rows = layout_changes(&changes);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].row.lane, 0);
        assert!(!rows[0].elided);
        // `x` no tiene padre listado: va en otro carril y queda omitido.
        assert_eq!(rows[1].row.lane, 1);
        assert!(rows[1].elided);
        // `b` cuelga del commit raíz: no se marca como omitido.
        assert_eq!(rows[2].row.lane, 0);
        assert!(!rows[2].elided);
    }

    #[test]
    fn merges_get_two_parent_edges() {
        let changes = vec![change("m", &["a", "b"]), change("a", &[]), change("b", &[])];
        let rows = layout_changes(&changes);
        assert!(rows[0].row.is_merge);
    }

    #[test]
    fn undo_label_skips_the_initial_operation() {
        let op = |description: &str, current: bool| OpEntry {
            id: description.into(),
            description: description.into(),
            current,
            ..OpEntry::default()
        };
        assert_eq!(
            undo_label(&[op("new empty commit", true), op("add workspace", false)]),
            Some("new empty commit")
        );
        assert_eq!(undo_label(&[op("add workspace", true)]), None);
        assert_eq!(undo_label(&[]), None);
    }
}

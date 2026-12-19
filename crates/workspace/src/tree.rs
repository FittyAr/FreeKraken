//! Árbol de ramas por carpetas (`feature/x` → carpeta `feature`), aplanado en
//! filas para pintarlo como lista (LEFT-03).

use std::collections::{BTreeMap, HashSet};

/// Fila del árbol aplanado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TreeRow {
    Folder {
        depth: usize,
        /// Clave única para recordar si está plegada (`prefijo:feature/sub`).
        key: String,
        name: String,
        expanded: bool,
        count: usize,
    },
    Leaf {
        depth: usize,
        /// Índice en la lista original.
        index: usize,
        name: String,
    },
}

#[derive(Default)]
struct Node {
    children: BTreeMap<String, Node>,
    leaf: Option<usize>,
}

impl Node {
    fn count(&self) -> usize {
        usize::from(self.leaf.is_some()) + self.children.values().map(Node::count).sum::<usize>()
    }
}

/// Aplana `names` en filas. Con filtro, solo quedan las coincidencias
/// (sin distinguir mayúsculas) y todas las carpetas se muestran abiertas.
pub(crate) fn flatten(
    names: &[&str],
    collapsed: &HashSet<String>,
    key_prefix: &str,
    filter: &str,
) -> Vec<TreeRow> {
    let filter = filter.trim().to_lowercase();
    let mut root = Node::default();
    for (index, name) in names.iter().enumerate() {
        if !filter.is_empty() && !name.to_lowercase().contains(&filter) {
            continue;
        }
        let mut node = &mut root;
        for part in name.split('/') {
            node = node.children.entry(part.to_owned()).or_default();
        }
        node.leaf = Some(index);
    }
    let mut rows = Vec::new();
    walk(
        &root,
        0,
        "",
        collapsed,
        key_prefix,
        !filter.is_empty(),
        &mut rows,
    );
    rows
}

fn walk(
    node: &Node,
    depth: usize,
    path: &str,
    collapsed: &HashSet<String>,
    key_prefix: &str,
    force_open: bool,
    rows: &mut Vec<TreeRow>,
) {
    // Primero las carpetas, luego las ramas sueltas (como un explorador).
    // Orden alfabético sin distinguir mayúsculas (`Feature` junto a `fix`).
    let mut children: Vec<_> = node.children.iter().collect();
    children.sort_by_cached_key(|(name, _)| (name.to_lowercase(), (*name).clone()));
    let (folders, leaves): (Vec<_>, Vec<_>) = children
        .into_iter()
        .partition(|(_, child)| !child.children.is_empty());
    for (name, child) in folders {
        let full = if path.is_empty() {
            name.clone()
        } else {
            format!("{path}/{name}")
        };
        let key = format!("{key_prefix}:{full}");
        let expanded = force_open || !collapsed.contains(&key);
        rows.push(TreeRow::Folder {
            depth,
            key,
            name: name.clone(),
            expanded,
            count: child.count(),
        });
        if expanded {
            if let Some(index) = child.leaf {
                // Una rama que también es prefijo de otras (`a` y `a/b`).
                rows.push(TreeRow::Leaf {
                    depth: depth + 1,
                    index,
                    name: name.clone(),
                });
            }
            walk(
                child,
                depth + 1,
                &full,
                collapsed,
                key_prefix,
                force_open,
                rows,
            );
        }
    }
    for (name, child) in leaves {
        if let Some(index) = child.leaf {
            rows.push(TreeRow::Leaf {
                depth,
                index,
                name: name.clone(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn render(rows: &[TreeRow]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                TreeRow::Folder {
                    depth,
                    name,
                    expanded,
                    count,
                    ..
                } => format!(
                    "{}{} {name} ({count})",
                    "  ".repeat(*depth),
                    if *expanded { "▾" } else { "▸" }
                ),
                TreeRow::Leaf { depth, name, index } => {
                    format!("{}{name} #{index}", "  ".repeat(*depth))
                }
            })
            .collect()
    }

    const NAMES: &[&str] = &["main", "feature/a", "feature/ui/b", "fix/c", "dev"];

    #[test]
    fn groups_by_prefix_folders_first() {
        let rows = flatten(NAMES, &HashSet::new(), "local", "");
        assert_eq!(
            render(&rows),
            vec![
                "▾ feature (2)",
                "  ▾ ui (1)",
                "    b #2",
                "  a #1",
                "▾ fix (1)",
                "  c #3",
                "dev #4",
                "main #0",
            ]
        );
    }

    #[test]
    fn sorts_ignoring_case() {
        let rows = flatten(
            &["main", "Feature-nueva", "conflicto", "Zeta"],
            &HashSet::new(),
            "local",
            "",
        );
        assert_eq!(
            render(&rows),
            vec!["conflicto #2", "Feature-nueva #1", "main #0", "Zeta #3"]
        );
    }

    #[test]
    fn collapsed_folders_hide_children() {
        let collapsed = HashSet::from(["local:feature".to_owned()]);
        let rows = flatten(NAMES, &collapsed, "local", "");
        assert_eq!(
            render(&rows),
            vec!["▸ feature (2)", "▾ fix (1)", "  c #3", "dev #4", "main #0"]
        );
    }

    #[test]
    fn filter_keeps_matches_and_opens_folders() {
        let collapsed = HashSet::from(["local:feature".to_owned()]);
        let rows = flatten(NAMES, &collapsed, "local", "UI");
        assert_eq!(
            render(&rows),
            vec!["▾ feature (1)", "  ▾ ui (1)", "    b #2"]
        );
        assert!(flatten(NAMES, &collapsed, "local", "zzz").is_empty());
    }

    #[test]
    fn branch_that_is_also_a_folder() {
        let rows = flatten(&["a", "a/b"], &HashSet::new(), "local", "");
        assert_eq!(render(&rows), vec!["▾ a (2)", "  a #0", "  b #1"]);
    }
}

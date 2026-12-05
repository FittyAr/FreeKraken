//! Snapshot inmutable de un repo, construido en un hilo de fondo.
//!
//! No depende de GPUI: se testea con repos reales de `test_support`.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use freekraken_git::{
    CommitInfo, LogQuery, Oid, RefLabel, RefsSnapshot, RepoInfo, RepoReader, Result, Stash,
    StatusSummary,
};
use freekraken_graph::{GraphLayout, Node, Row};

/// Identidad de un nodo del grafo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeId {
    /// Cambios sin commitear (siempre arriba).
    Wip,
    Commit(Oid),
}

/// Qué representa una fila del grafo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphItem {
    Wip(StatusSummary),
    Commit(CommitInfo),
    Stash(Stash),
}

impl GraphItem {
    pub fn node_id(&self) -> NodeId {
        match self {
            GraphItem::Wip(_) => NodeId::Wip,
            GraphItem::Commit(c) => NodeId::Commit(c.oid),
            GraphItem::Stash(s) => NodeId::Commit(s.oid),
        }
    }

    pub fn oid(&self) -> Option<Oid> {
        match self.node_id() {
            NodeId::Wip => None,
            NodeId::Commit(oid) => Some(oid),
        }
    }
}

/// Estado completo de un repo en un instante.
#[derive(Debug, Clone)]
pub struct RepoSnapshot {
    pub info: RepoInfo,
    pub refs: RefsSnapshot,
    pub labels: HashMap<Oid, Vec<RefLabel>>,
    pub status: StatusSummary,
    pub items: Vec<GraphItem>,
    pub rows: Vec<Row>,
    /// Hay más commits que los cargados.
    pub has_more: bool,
}

impl RepoSnapshot {
    /// Fila del commit `oid`, si está cargado.
    pub fn row_of(&self, oid: Oid) -> Option<usize> {
        self.items.iter().position(|i| i.oid() == Some(oid))
    }

    /// Copia con un status nuevo: añade, actualiza o quita la fila WIP sin
    /// volver a leer el historial.
    #[must_use]
    pub fn with_status(&self, status: StatusSummary, pinned: Option<Oid>) -> Self {
        let mut items: Vec<GraphItem> = self
            .items
            .iter()
            .filter(|i| !matches!(i, GraphItem::Wip(_)))
            .cloned()
            .collect();
        if !status.is_clean() {
            items.insert(0, GraphItem::Wip(status.clone()));
        }
        let rows = layout_items(&items, self.refs.head.oid(), pinned);
        Self {
            info: self.info.clone(),
            refs: self.refs.clone(),
            labels: self.labels.clone(),
            status,
            items,
            rows,
            has_more: self.has_more,
        }
    }

    /// Carriles máximos entre las filas cargadas.
    pub fn max_width(&self) -> u16 {
        self.rows.iter().map(|r| r.width).max().unwrap_or(0)
    }
}

/// Opciones de construcción.
#[derive(Debug, Clone)]
pub struct SnapshotOptions {
    /// Commits a cargar (GRAPH-14: 2 000 por defecto).
    pub commit_limit: usize,
    /// Rama fijada en el carril 0 (GRAPH-12).
    pub pinned: Option<Oid>,
}

impl Default for SnapshotOptions {
    fn default() -> Self {
        Self {
            commit_limit: 2000,
            pinned: None,
        }
    }
}

/// Lee refs, status y los primeros commits, y calcula el layout del grafo.
pub fn build_snapshot(
    reader: &dyn RepoReader,
    options: &SnapshotOptions,
    cancel: &AtomicBool,
) -> Result<RepoSnapshot> {
    let info = reader.info();
    let refs = reader.refs()?;
    let status = reader.status(cancel)?;

    let mut commits = reader.log(
        &LogQuery {
            tips: refs.tips(),
            limit: Some(options.commit_limit.saturating_add(1)),
        },
        cancel,
    )?;
    let has_more = commits.len() > options.commit_limit;
    commits.truncate(options.commit_limit);

    let items = assemble_items(commits, &refs, &status);
    let rows = layout_items(&items, refs.head.oid(), options.pinned);

    Ok(RepoSnapshot {
        labels: refs.labels(),
        info,
        refs,
        status,
        items,
        rows,
        has_more,
    })
}

/// Ordena las filas: WIP arriba (si hay cambios) y cada stash justo antes de
/// su commit base, de modo que el orden sigue siendo topológico.
fn assemble_items(
    commits: Vec<CommitInfo>,
    refs: &RefsSnapshot,
    status: &StatusSummary,
) -> Vec<GraphItem> {
    let mut stashes_by_base: HashMap<Oid, Vec<&Stash>> = HashMap::new();
    for stash in &refs.stashes {
        stashes_by_base.entry(stash.base).or_default().push(stash);
    }

    let mut items = Vec::with_capacity(commits.len() + refs.stashes.len() + 1);
    if !status.is_clean() {
        items.push(GraphItem::Wip(status.clone()));
    }
    for commit in commits {
        if let Some(stashes) = stashes_by_base.get(&commit.oid) {
            items.extend(stashes.iter().map(|s| GraphItem::Stash((*s).clone())));
        }
        items.push(GraphItem::Commit(commit));
    }
    items
}

fn parents_of(item: &GraphItem, head: Option<Oid>) -> Vec<NodeId> {
    match item {
        GraphItem::Wip(_) => head.map(NodeId::Commit).into_iter().collect(),
        GraphItem::Commit(c) => c.parents.iter().copied().map(NodeId::Commit).collect(),
        GraphItem::Stash(s) => vec![NodeId::Commit(s.base)],
    }
}

fn layout_items(items: &[GraphItem], head: Option<Oid>, pinned: Option<Oid>) -> Vec<Row> {
    let mut graph = match pinned {
        Some(oid) => GraphLayout::with_pinned(NodeId::Commit(oid)),
        None => GraphLayout::new(),
    };
    items
        .iter()
        .map(|item| {
            graph.push(&Node {
                id: item.node_id(),
                parents: parents_of(item, head),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use freekraken_git_gix::GixRepo;
    use freekraken_test_support::TestRepo;
    use pretty_assertions::assert_eq;

    fn build(repo: &TestRepo) -> RepoSnapshot {
        let reader = GixRepo::discover(repo.path()).unwrap();
        build_snapshot(
            &reader,
            &SnapshotOptions::default(),
            &AtomicBool::new(false),
        )
        .unwrap()
    }

    fn kinds(snapshot: &RepoSnapshot) -> Vec<String> {
        snapshot
            .items
            .iter()
            .map(|i| match i {
                GraphItem::Wip(s) => format!("wip {}", s.total()),
                GraphItem::Commit(c) => c.summary.clone(),
                GraphItem::Stash(s) => format!("stash {}", s.index),
            })
            .collect()
    }

    #[test]
    fn clean_repo_has_no_wip_row() {
        let repo = TestRepo::new();
        repo.commit("a", "1\n", "Uno");
        repo.commit("a", "2\n", "Dos");
        let snapshot = build(&repo);
        assert_eq!(kinds(&snapshot), vec!["Dos", "Uno"]);
        assert_eq!(snapshot.rows.len(), 2);
        assert!(!snapshot.has_more);
    }

    #[test]
    fn wip_row_on_top_linked_to_head() {
        let repo = TestRepo::new();
        repo.commit("a", "1\n", "Uno");
        repo.write("a", "cambio\n");
        let snapshot = build(&repo);
        assert_eq!(kinds(&snapshot), vec!["wip 1", "Uno"]);
        // La línea del WIP sale hacia el carril del commit HEAD.
        let wip = &snapshot.rows[0];
        let head = &snapshot.rows[1];
        assert!(
            wip.edges
                .iter()
                .any(|e| e.top.is_none() && e.bottom == Some(head.lane))
        );
    }

    #[test]
    fn stash_rows_sit_before_their_base() {
        let repo = TestRepo::new();
        repo.commit("a", "1\n", "Base");
        repo.write("a", "guardado\n");
        repo.git(&["stash", "push", "--quiet", "-m", "pendiente"]);
        repo.commit("a", "2\n", "Después");
        let snapshot = build(&repo);
        assert_eq!(kinds(&snapshot), vec!["Después", "stash 0", "Base"]);
        assert_eq!(snapshot.rows.len(), 3);
        // El stash ocupa un carril propio junto a la línea principal.
        assert_ne!(snapshot.rows[1].lane, snapshot.rows[2].lane);
    }

    #[test]
    fn with_status_toggles_the_wip_row() {
        let repo = TestRepo::new();
        repo.commit("a", "1\n", "Uno");
        let clean = build(&repo);
        let dirty = clean.with_status(
            StatusSummary {
                unstaged: 2,
                ..StatusSummary::default()
            },
            None,
        );
        assert_eq!(kinds(&dirty), vec!["wip 2", "Uno"]);
        assert_eq!(dirty.rows.len(), 2);
        let clean_again = dirty.with_status(StatusSummary::default(), None);
        assert_eq!(kinds(&clean_again), vec!["Uno"]);
    }

    #[test]
    fn limit_marks_has_more() {
        let repo = TestRepo::new();
        for n in 0..5 {
            repo.commit("a", &format!("{n}\n"), &format!("C{n}"));
        }
        let reader = GixRepo::discover(repo.path()).unwrap();
        let snapshot = build_snapshot(
            &reader,
            &SnapshotOptions {
                commit_limit: 3,
                pinned: None,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(snapshot.items.len(), 3);
        assert!(snapshot.has_more);
    }

    #[test]
    fn labels_and_row_lookup() {
        let repo = TestRepo::new();
        let first = repo.commit("a", "1\n", "Uno");
        repo.tag("v1");
        repo.commit("a", "2\n", "Dos");
        let snapshot = build(&repo);
        let oid: Oid = first.parse().unwrap();
        assert_eq!(snapshot.row_of(oid), Some(1));
        assert_eq!(snapshot.labels[&oid][0].name, "v1");
    }
}

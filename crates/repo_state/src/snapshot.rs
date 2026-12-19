//! Snapshot inmutable de un repo, construido en un hilo de fondo.
//!
//! No depende de GPUI: se testea con repos reales de `test_support`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use freekraken_git::{
    CommitInfo, InProgress, LogQuery, Oid, RefLabel, RefsSnapshot, RepoInfo, RepoReader, Result,
    Stash, StatusSummary, WorkingStatus,
};
use freekraken_graph::{GraphLayout, Node, Row};

use crate::filter::{RefFilter, RefKey};

/// Identidad de un nodo del grafo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeId {
    /// Cambios sin commitear (siempre arriba).
    Wip,
    Commit(Oid),
    /// Cambios sin commitear de otro worktree (su posición en
    /// [`RefsSnapshot::worktrees`]).
    Worktree(usize),
}

/// Otro worktree del repo con cambios sin commitear (GRAPH-07).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeWip {
    /// Posición en [`RefsSnapshot::worktrees`].
    pub index: usize,
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: Oid,
    /// Archivos con cambios, contando los que no se siguen.
    pub changed: usize,
}

impl WorktreeWip {
    /// Nombre de su carpeta.
    pub fn name(&self) -> String {
        self.path.file_name().map_or_else(
            || self.path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        )
    }
}

/// Qué representa una fila del grafo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphItem {
    Wip(StatusSummary),
    Commit(CommitInfo),
    Stash(Stash),
    Worktree(WorktreeWip),
}

impl GraphItem {
    pub fn node_id(&self) -> NodeId {
        match self {
            GraphItem::Wip(_) => NodeId::Wip,
            GraphItem::Commit(c) => NodeId::Commit(c.oid),
            GraphItem::Stash(s) => NodeId::Commit(s.oid),
            GraphItem::Worktree(w) => NodeId::Worktree(w.index),
        }
    }

    pub fn oid(&self) -> Option<Oid> {
        match self.node_id() {
            NodeId::Wip | NodeId::Worktree(_) => None,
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
    /// Archivos del WIP, preparados y sin preparar.
    pub working: Arc<WorkingStatus>,
    pub items: Vec<GraphItem>,
    pub rows: Vec<Row>,
    /// Carriles máximos entre las filas cargadas (se pide en cada dibujo).
    lanes: u16,
    /// Para cada fila, la etiqueta de la rama más cercana desde la que se
    /// llega a ella por primeros padres (índice en `owner_labels`). Sirve para
    /// las etiquetas fantasma (GRAPH-09) y el resaltado de rama (GRAPH-10).
    pub owners: Vec<Option<u32>>,
    pub owner_labels: Vec<RefLabel>,
    /// Hay más commits que los cargados.
    pub has_more: bool,
    /// Merge, rebase o similar a medias.
    pub in_progress: Option<InProgress>,
    /// El repo tiene commit-graph (si falta, se propone generarlo).
    pub commit_graph: bool,
    /// Primera página aproximada (por fecha) mientras se calcula el orden
    /// exacto en segundo plano.
    pub approximate: bool,
    /// Commit de la rama fijada en el carril 0, si está cargada (GRAPH-12).
    pub pinned: Option<Oid>,
}

impl RepoSnapshot {
    /// Fila del commit `oid`, si está cargado.
    pub fn row_of(&self, oid: Oid) -> Option<usize> {
        self.items.iter().position(|i| i.oid() == Some(oid))
    }

    /// Copia con un status nuevo: añade, actualiza o quita la fila WIP sin
    /// volver a leer el historial.
    #[must_use]
    pub fn with_working(&self, working: Arc<WorkingStatus>) -> Self {
        let status = working.summary();
        let in_progress = InProgress::detect(&self.info.git_dir);
        let mut items: Vec<GraphItem> = self
            .items
            .iter()
            .filter(|i| !matches!(i, GraphItem::Wip(_)))
            .cloned()
            .collect();
        if shows_wip(&status, in_progress.as_ref()) {
            items.insert(0, GraphItem::Wip(status.clone()));
        }
        self.with_items(items, status, working, in_progress)
    }

    /// Copia con las filas de los otros worktrees que tienen cambios
    /// (GRAPH-07).
    #[must_use]
    pub fn with_worktrees(&self, changes: &[(PathBuf, usize)]) -> Self {
        let mut items: Vec<GraphItem> = self
            .items
            .iter()
            .filter(|i| !matches!(i, GraphItem::Worktree(_)))
            .cloned()
            .collect();
        insert_worktrees(&mut items, &self.info, &self.refs, changes);
        self.with_items(
            items,
            self.status.clone(),
            self.working.clone(),
            self.in_progress.clone(),
        )
    }

    fn with_items(
        &self,
        items: Vec<GraphItem>,
        status: StatusSummary,
        working: Arc<WorkingStatus>,
        in_progress: Option<InProgress>,
    ) -> Self {
        let (owners, owner_labels) = compute_owners(&items, &self.labels);
        let hints = color_hints(&items, &self.labels, &self.refs);
        let rows = layout_items(&items, self.refs.head.oid(), self.pinned, &hints);
        Self {
            info: self.info.clone(),
            refs: self.refs.clone(),
            labels: self.labels.clone(),
            status,
            working,
            items,
            lanes: widest(&rows),
            rows,
            owners,
            owner_labels,
            has_more: self.has_more,
            in_progress,
            commit_graph: self.commit_graph,
            approximate: self.approximate,
            pinned: self.pinned,
        }
    }

    /// Etiqueta de la rama dueña de la fila `ix`.
    pub fn owner_of(&self, ix: usize) -> Option<&RefLabel> {
        let owner = (*self.owners.get(ix)?)?;
        self.owner_labels.get(owner as usize)
    }

    /// Si `oid` ya está en la rama actual (es HEAD o uno de sus
    /// antecesores), mirando solo los commits cargados. `None` si no se
    /// puede saber: HEAD no está cargado o el camino sale de lo cargado.
    pub fn head_contains(&self, oid: Oid) -> Option<bool> {
        let head = self.refs.head.oid()?;
        let parents: HashMap<Oid, &[Oid]> = self
            .items
            .iter()
            .filter_map(|item| match item {
                GraphItem::Commit(c) => Some((c.oid, c.parents.as_slice())),
                _ => None,
            })
            .collect();
        let mut seen = std::collections::HashSet::new();
        let mut pending = vec![head];
        let mut complete = true;
        while let Some(current) = pending.pop() {
            if current == oid {
                return Some(true);
            }
            if !seen.insert(current) {
                continue;
            }
            match parents.get(&current) {
                Some(list) => pending.extend_from_slice(list),
                None => complete = false,
            }
        }
        complete.then_some(false)
    }

    /// Carriles máximos entre las filas cargadas.
    pub fn max_width(&self) -> u16 {
        self.lanes
    }
}

fn widest(rows: &[Row]) -> u16 {
    rows.iter().map(|r| r.width).max().unwrap_or(0)
}

/// Opciones de construcción.
#[derive(Debug, Clone)]
pub struct SnapshotOptions {
    /// Commits a cargar (GRAPH-14: 2 000 por defecto).
    pub commit_limit: usize,
    /// Rama fijada en el carril 0 (GRAPH-12). Se guarda por nombre para que
    /// el carril siga a la rama cuando avanza.
    pub pinned: Option<RefKey>,
    /// Refs ocultas o en modo «solo» (GRAPH-11).
    pub filter: RefFilter,
    /// Archivos con cambios de cada worktree, por su ruta.
    pub worktree_changes: Vec<(PathBuf, usize)>,
}

impl Default for SnapshotOptions {
    fn default() -> Self {
        Self {
            commit_limit: 2000,
            pinned: None,
            filter: RefFilter::default(),
            worktree_changes: Vec::new(),
        }
    }
}

/// Lee refs, status y los primeros commits, y calcula el layout del grafo.
///
/// Si el orden exacto exige leer todo el historial (repo grande sin
/// commit-graph), la primera página puede ser aproximada
/// ([`RepoSnapshot::approximate`]): se pinta enseguida y luego se sustituye
/// por la de [`build_exact_snapshot`].
pub fn build_snapshot(
    reader: &dyn RepoReader,
    options: &SnapshotOptions,
    cancel: &AtomicBool,
) -> Result<RepoSnapshot> {
    build(reader, options, false, cancel)
}

/// Como [`build_snapshot`], siempre con el orden topológico exacto.
pub fn build_exact_snapshot(
    reader: &dyn RepoReader,
    options: &SnapshotOptions,
    cancel: &AtomicBool,
) -> Result<RepoSnapshot> {
    build(reader, options, true, cancel)
}

fn build(
    reader: &dyn RepoReader,
    options: &SnapshotOptions,
    exact: bool,
    cancel: &AtomicBool,
) -> Result<RepoSnapshot> {
    let info = reader.info();
    let refs = reader.refs()?;
    let working = Arc::new(reader.working_status(cancel)?);
    let status = working.summary();

    let visible = options.filter.apply(&refs);
    let tips = options.filter.tips(&refs);
    let (mut commits, exact) = if tips.is_empty() {
        (Vec::new(), true)
    } else {
        let query = LogQuery {
            tips,
            limit: Some(options.commit_limit.saturating_add(1)),
        };
        if exact || options.commit_limit == usize::MAX {
            (reader.log(&query, cancel)?, true)
        } else {
            reader.log_quick(&query, cancel)?
        }
    };
    let has_more = commits.len() > options.commit_limit;
    commits.truncate(options.commit_limit);

    let in_progress = InProgress::detect(&info.git_dir);
    let mut items = assemble_items(commits, &visible);
    if shows_wip(&status, in_progress.as_ref()) {
        items.insert(0, GraphItem::Wip(status.clone()));
    }
    insert_worktrees(&mut items, &info, &refs, &options.worktree_changes);
    let pinned = options
        .pinned
        .as_ref()
        .and_then(|key| key.target(&refs))
        .filter(|oid| items.iter().any(|i| i.oid() == Some(*oid)));
    let labels = visible.labels();
    let (owners, owner_labels) = compute_owners(&items, &labels);
    let hints = color_hints(&items, &labels, &refs);
    let rows = layout_items(&items, refs.head.oid(), pinned, &hints);

    Ok(RepoSnapshot {
        info,
        refs,
        labels,
        status,
        working,
        items,
        lanes: widest(&rows),
        rows,
        owners,
        owner_labels,
        has_more,
        in_progress,
        commit_graph: reader.has_commit_graph(),
        approximate: !exact,
        pinned,
    })
}

/// La fila WIP se ve con cambios sin commitear y, aunque no los haya,
/// mientras hay un merge, un rebase o similar a medias (GRAPH-08).
fn shows_wip(status: &StatusSummary, in_progress: Option<&InProgress>) -> bool {
    !status.is_clean()
        || in_progress.is_some_and(|p| p.kind != freekraken_git::InProgressKind::Bisect)
}

/// Pone la fila de cada worktree con cambios, salvo el abierto, justo antes
/// de su commit. Los que están en un commit sin cargar no se ven.
fn insert_worktrees(
    items: &mut Vec<GraphItem>,
    info: &RepoInfo,
    refs: &RefsSnapshot,
    changes: &[(PathBuf, usize)],
) {
    for (index, worktree) in refs.worktrees.iter().enumerate() {
        if info.workdir.as_ref() == Some(&worktree.path) {
            continue;
        }
        let files = changes
            .iter()
            .find(|(path, _)| *path == worktree.path)
            .map_or(0, |(_, files)| *files);
        let Some(head) = worktree.head.filter(|_| files > 0) else {
            continue;
        };
        let row = items
            .iter()
            .position(|item| matches!(item, GraphItem::Commit(c) if c.oid == head));
        if let Some(row) = row {
            items.insert(
                row,
                GraphItem::Worktree(WorktreeWip {
                    index,
                    path: worktree.path.clone(),
                    branch: worktree.branch.clone(),
                    head,
                    changed: files,
                }),
            );
        }
    }
}

/// Ordena las filas: cada stash va justo antes de su commit base, de modo
/// que el orden sigue siendo topológico.
fn assemble_items(commits: Vec<CommitInfo>, refs: &RefsSnapshot) -> Vec<GraphItem> {
    let mut stashes_by_base: HashMap<Oid, Vec<&Stash>> = HashMap::new();
    for stash in &refs.stashes {
        stashes_by_base.entry(stash.base).or_default().push(stash);
    }

    let mut items = Vec::with_capacity(commits.len() + refs.stashes.len() + 1);
    for commit in commits {
        if let Some(stashes) = stashes_by_base.get(&commit.oid) {
            items.extend(stashes.iter().map(|s| GraphItem::Stash((*s).clone())));
        }
        items.push(GraphItem::Commit(commit));
    }
    items
}

/// Asigna a cada fila la rama más cercana que llega a ella por primeros
/// padres. Las filas vienen en orden topológico (hijos antes que padres), así
/// que basta una pasada: cada commit con etiqueta es dueño de sí mismo y
/// cede su dueño a su primer padre si este aún no tiene.
fn compute_owners(
    items: &[GraphItem],
    labels: &HashMap<Oid, Vec<RefLabel>>,
) -> (Vec<Option<u32>>, Vec<RefLabel>) {
    let row_of: HashMap<Oid, usize> = items
        .iter()
        .enumerate()
        .filter_map(|(ix, item)| match item {
            GraphItem::Commit(c) => Some((c.oid, ix)),
            _ => None,
        })
        .collect();
    let mut owners: Vec<Option<u32>> = vec![None; items.len()];
    let mut owner_labels: Vec<RefLabel> = Vec::new();
    for (ix, item) in items.iter().enumerate() {
        let GraphItem::Commit(commit) = item else {
            continue;
        };
        // Solo las ramas son dueñas: un tag marca un commit, no una línea.
        let branch = labels.get(&commit.oid).and_then(|l| {
            l.iter().find(|label| {
                matches!(
                    label.kind,
                    freekraken_git::RefKind::LocalBranch | freekraken_git::RefKind::RemoteBranch
                )
            })
        });
        if let Some(label) = branch {
            let id = u32::try_from(owner_labels.len()).unwrap_or(u32::MAX);
            owner_labels.push(label.clone());
            owners[ix] = Some(id);
        }
        let Some(owner) = owners[ix] else { continue };
        if let Some(parent) = commit.parents.first().and_then(|p| row_of.get(p))
            && owners[*parent].is_none()
        {
            owners[*parent] = Some(owner);
        }
    }
    (owners, owner_labels)
}

fn parents_of(item: &GraphItem, head: Option<Oid>) -> Vec<NodeId> {
    match item {
        GraphItem::Wip(_) => head.map(NodeId::Commit).into_iter().collect(),
        GraphItem::Commit(c) => c.parents.iter().copied().map(NodeId::Commit).collect(),
        GraphItem::Stash(s) => vec![NodeId::Commit(s.base)],
        GraphItem::Worktree(w) => vec![NodeId::Commit(w.head)],
    }
}

/// Color de las puntas de rama: el de la rama, derivado de su nombre, para
/// que conserve su color al recargar o al cambiar el orden de las demás. La
/// rama remota comparte color con la local del mismo nombre, y los cambios
/// sin commitear, con la rama actual.
fn color_hints(
    items: &[GraphItem],
    labels: &HashMap<Oid, Vec<RefLabel>>,
    refs: &RefsSnapshot,
) -> HashMap<NodeId, u32> {
    let mut hints = HashMap::new();
    for item in items {
        let hint = match item {
            GraphItem::Commit(commit) => labels.get(&commit.oid).and_then(|labels| {
                let branches = || {
                    labels.iter().filter(|l| {
                        matches!(
                            l.kind,
                            freekraken_git::RefKind::LocalBranch
                                | freekraken_git::RefKind::RemoteBranch
                        )
                    })
                };
                branches()
                    .find(|l| l.is_head)
                    .or_else(|| branches().find(|l| l.kind == freekraken_git::RefKind::LocalBranch))
                    .or_else(|| branches().next())
                    .map(|label| branch_color(local_name(label, refs)))
            }),
            GraphItem::Stash(stash) => Some(branch_color(&stash.oid.to_string())),
            GraphItem::Worktree(w) => w.branch.as_deref().map(branch_color),
            GraphItem::Wip(_) => None,
        };
        if let Some(hint) = hint {
            hints.insert(item.node_id(), hint);
        }
    }
    if let Some(head) = refs.head.oid()
        && let Some(&hint) = hints.get(&NodeId::Commit(head))
    {
        hints.insert(NodeId::Wip, hint);
    }
    hints
}

/// Nombre de la rama sin el remoto: `origin/main` → `main`.
fn local_name<'a>(label: &'a RefLabel, refs: &RefsSnapshot) -> &'a str {
    if label.kind != freekraken_git::RefKind::RemoteBranch {
        return &label.name;
    }
    refs.remotes
        .iter()
        .find_map(|remote| {
            label
                .name
                .strip_prefix(remote.name.as_str())
                .and_then(|rest| rest.strip_prefix('/'))
        })
        .unwrap_or(&label.name)
}

/// Índice de color estable para un nombre de rama (FNV-1a). El primer color
/// de la paleta queda para `main`, `master` y `trunk`; el resto de ramas se
/// reparten entre los demás.
fn branch_color(name: &str) -> u32 {
    if matches!(name, "main" | "master" | "trunk") {
        return 0;
    }
    let hash = name.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    1 + hash % (freekraken_graph::LANE_COLORS - 1)
}

fn layout_items(
    items: &[GraphItem],
    head: Option<Oid>,
    pinned: Option<Oid>,
    hints: &HashMap<NodeId, u32>,
) -> Vec<Row> {
    let mut graph = match pinned {
        Some(oid) => {
            let id = NodeId::Commit(oid);
            GraphLayout::with_pinned_color(id, hints.get(&id).copied().unwrap_or(0))
        }
        None => GraphLayout::new(),
    };
    items
        .iter()
        .map(|item| {
            graph.push_hinted(
                &Node {
                    id: item.node_id(),
                    parents: parents_of(item, head),
                },
                |id| hints.get(&id).copied(),
            )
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
                GraphItem::Worktree(w) => format!("worktree {} {}", w.name(), w.changed),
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
    fn other_worktrees_with_changes_get_a_row() {
        let repo = TestRepo::new();
        repo.commit("a", "1\n", "Uno");
        repo.git(&["branch", "tema"]);
        repo.commit("a", "2\n", "Dos");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("otro");
        repo.git(&["worktree", "add", path.to_str().unwrap(), "tema"]);
        let snapshot = build(&repo);
        assert_eq!(kinds(&snapshot), vec!["Dos", "Uno"]);
        let path = snapshot
            .refs
            .worktrees
            .iter()
            .find(|w| !w.is_main)
            .unwrap()
            .path
            .clone();
        let with = snapshot.with_worktrees(&[(path.clone(), 3)]);
        assert_eq!(kinds(&with), vec!["Dos", "worktree otro 3", "Uno"]);
        assert_eq!(with.rows.len(), 3);
        // Sin cambios deja de verse; con otro status, sigue.
        let refreshed = with.with_working(with.working.clone());
        assert_eq!(kinds(&refreshed), kinds(&with));
        assert_eq!(
            kinds(&with.with_worktrees(&[(path, 0)])),
            vec!["Dos", "Uno"]
        );
    }

    #[test]
    fn an_operation_in_progress_keeps_its_row() {
        let repo = TestRepo::new();
        repo.commit("a", "1\n", "Uno");
        let head = repo.git(&["rev-parse", "HEAD"]);
        std::fs::write(repo.path().join(".git/MERGE_HEAD"), head).unwrap();
        assert_eq!(kinds(&build(&repo)), vec!["wip 0", "Uno"]);
    }

    #[test]
    fn the_focused_view_shows_the_current_and_main_branches() {
        let repo = TestRepo::new();
        repo.commit("a", "1\n", "Base");
        repo.git(&["switch", "-c", "ajena"]);
        repo.commit("b", "1\n", "Ajeno");
        repo.git(&["tag", "v1"]);
        repo.git(&["switch", "-c", "mia", "main"]);
        repo.commit("c", "1\n", "Mío");
        let reader = GixRepo::discover(repo.path()).unwrap();
        let mut options = SnapshotOptions::default();
        options.filter.focused = true;
        let snapshot = build_snapshot(&reader, &options, &AtomicBool::new(false)).unwrap();
        assert_eq!(kinds(&snapshot), vec!["Mío", "Base"]);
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
    fn pinned_branch_follows_its_tip_into_lane_zero() {
        let repo = TestRepo::new();
        repo.commit("a", "1\n", "Base");
        let main = repo.current_branch();
        repo.branch("feature");
        repo.checkout("feature");
        repo.commit("f", "1\n", "Feature uno");
        repo.checkout(&main);
        repo.commit("a", "2\n", "Main dos");

        let reader = GixRepo::discover(repo.path()).unwrap();
        let options = SnapshotOptions {
            pinned: Some(RefKey::Local("feature".into())),
            ..SnapshotOptions::default()
        };
        let cancel = AtomicBool::new(false);
        let lane_of = |snapshot: &RepoSnapshot, message: &str| {
            let ix = snapshot
                .items
                .iter()
                .position(|i| matches!(i, GraphItem::Commit(c) if c.summary == message))
                .unwrap();
            snapshot.rows[ix].lane
        };
        let snapshot = build_snapshot(&reader, &options, &cancel).unwrap();
        assert_eq!(lane_of(&snapshot, "Feature uno"), 0);
        assert_ne!(lane_of(&snapshot, "Main dos"), 0);

        // La rama avanza: el carril 0 la acompaña.
        repo.checkout("feature");
        repo.commit("f", "2\n", "Feature dos");
        let reader = GixRepo::discover(repo.path()).unwrap();
        let snapshot = build_snapshot(&reader, &options, &cancel).unwrap();
        assert_eq!(lane_of(&snapshot, "Feature dos"), 0);
        assert_eq!(lane_of(&snapshot, "Feature uno"), 0);
        // Y el WIP no la mueve.
        let dirty = snapshot.with_working(Arc::new(WorkingStatus {
            staged: vec![],
            unstaged: vec![freekraken_git::WipFile {
                path: "f".into(),
                old_path: None,
                status: freekraken_git::FileStatus::Modified,
            }],
        }));
        assert_eq!(lane_of(&dirty, "Feature dos"), 0);
    }

    #[test]
    fn branch_colors_survive_new_branches() {
        let repo = TestRepo::new();
        repo.commit("a", "1\n", "Base");
        let main = repo.current_branch();
        repo.branch("feature");
        repo.checkout("feature");
        repo.commit("f", "1\n", "Feature uno");
        repo.checkout(&main);
        repo.commit("a", "2\n", "Main dos");
        let color_of = |snapshot: &RepoSnapshot, message: &str| {
            let ix = snapshot
                .items
                .iter()
                .position(|i| matches!(i, GraphItem::Commit(c) if c.summary == message))
                .unwrap();
            snapshot.rows[ix].color
        };
        let before = build(&repo);
        let feature = color_of(&before, "Feature uno");
        assert_eq!(color_of(&before, "Main dos"), 0);

        // Una rama nueva, más reciente, aparece antes en el grafo: las demás
        // no cambian de color.
        repo.branch("otra");
        repo.checkout("otra");
        repo.commit("o", "1\n", "Otra uno");
        repo.checkout(&main);
        let after = build(&repo);
        assert_eq!(color_of(&after, "Feature uno"), feature);
        assert_eq!(color_of(&after, "Main dos"), 0);
        assert_eq!(branch_color("feature"), feature);
    }

    #[test]
    fn with_status_toggles_the_wip_row() {
        let repo = TestRepo::new();
        repo.commit("a", "1\n", "Uno");
        let clean = build(&repo);
        let file = |path: &str| freekraken_git::WipFile {
            path: path.into(),
            old_path: None,
            status: freekraken_git::FileStatus::Modified,
        };
        let dirty = clean.with_working(Arc::new(WorkingStatus {
            staged: vec![],
            unstaged: vec![file("a"), file("b")],
        }));
        assert_eq!(kinds(&dirty), vec!["wip 2", "Uno"]);
        assert_eq!(dirty.rows.len(), 2);
        let clean_again = dirty.with_working(Arc::default());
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
                ..SnapshotOptions::default()
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(snapshot.items.len(), 3);
        assert!(snapshot.has_more);
    }

    #[test]
    fn owners_follow_first_parents_from_each_label() {
        let repo = TestRepo::new();
        repo.commit("a", "1\n", "Base");
        repo.branch("feature");
        repo.checkout("feature");
        repo.commit("b", "1\n", "F1");
        repo.commit("b", "2\n", "F2");
        repo.checkout("main");
        repo.commit("a", "2\n", "M1");
        // Un tag en un commit de la rama no la sustituye como dueña.
        repo.git(&["tag", "v1", "feature~1"]);
        let snapshot = build(&repo);
        let owner = |summary: &str| {
            let ix = snapshot
                .items
                .iter()
                .position(|i| matches!(i, GraphItem::Commit(c) if c.summary == summary))
                .unwrap();
            snapshot.owner_of(ix).map(|l| l.name.clone())
        };
        assert_eq!(owner("F2").as_deref(), Some("feature"));
        assert_eq!(owner("F1").as_deref(), Some("feature"));
        assert_eq!(owner("M1").as_deref(), Some("main"));
        // La base la alcanza primero la rama que aparece antes en el orden.
        assert!(owner("Base").is_some());
    }

    #[test]
    fn hidden_branches_leave_the_graph() {
        let repo = TestRepo::new();
        repo.commit("a", "1\n", "Base");
        repo.branch("feature");
        repo.checkout("feature");
        repo.commit("b", "1\n", "Solo en feature");
        repo.checkout("main");
        let reader = GixRepo::discover(repo.path()).unwrap();
        let mut options = SnapshotOptions::default();
        options
            .filter
            .toggle_hidden(crate::RefKey::Local("feature".into()));
        let snapshot = build_snapshot(&reader, &options, &AtomicBool::new(false)).unwrap();
        assert_eq!(kinds(&snapshot), vec!["Base"]);
        // El panel izquierdo sigue viendo la rama oculta.
        assert_eq!(snapshot.refs.branches.len(), 2);
        assert!(
            snapshot
                .labels
                .values()
                .flatten()
                .all(|l| l.name != "feature")
        );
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

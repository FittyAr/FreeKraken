//! Orden topológico incremental del grafo (aceptación de la Fase 1).
//!
//! Es el algoritmo de `git rev-list --topo-order` (revision.c): un recorrido
//! de «grados de entrada» por números de generación que solo baja lo justo
//! para poder emitir el siguiente commit, y una pila (LIFO) con los commits
//! listos. Con el archivo commit-graph, la generación, la fecha y los padres
//! salen del grafo sin leer objetos, así que la primera página de un
//! historial enorme no espera a recorrerlo entero. Los commits que no están
//! en el commit-graph (los posteriores a la última vez que se escribió)
//! tienen generación infinita y se leen del almacén de objetos, como hace git.
//! Sin commit-graph el resultado es el mismo, pero hay que leerlo todo.
//!
//! Para ese caso, [`date_window`] da una primera página aproximada: los
//! commits más recientes por fecha, ordenados topológicamente entre ellos.

use std::cmp::Ordering as CmpOrdering;
use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicBool, Ordering};

use freekraken_git::{GitError, Result};
use gix::ObjectId;
use gix::commitgraph::Graph;

use crate::be;

/// Generación de los commits que no están en el commit-graph.
const INFINITY: u64 = u64::MAX;
/// Cada cuántos pasos se mira si hay que cancelar.
const CANCEL_EVERY: usize = 4096;

/// Un commit ya leído.
struct Node {
    id: ObjectId,
    parents: Vec<ObjectId>,
    generation: u64,
    /// Fecha del committer (segundos).
    time: i64,
    /// 0: sin ver; 1: listo; n > 1: le quedan n − 1 hijos por emitir.
    indegree: i32,
    in_indegree_queue: bool,
}

/// Entrada de la cola de grados: la generación más alta primero y, a
/// igualdad, la fecha más reciente (como `compare_commits_by_gen_then_commit_date`).
#[derive(PartialEq, Eq)]
struct QueueEntry {
    generation: u64,
    time: i64,
    /// Orden de llegada, para desempatar de forma estable (el primero gana).
    seq: std::cmp::Reverse<u64>,
    node: usize,
}

impl Ord for QueueEntry {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        self.generation
            .cmp(&other.generation)
            .then(self.time.cmp(&other.time))
            .then(self.seq.cmp(&other.seq))
    }
}

impl PartialOrd for QueueEntry {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

/// Lector de commits: del commit-graph si están, del almacén si no.
struct Commits<'r> {
    repo: &'r gix::Repository,
    graph: Option<Graph>,
    /// El commit-graph trae fechas corregidas (generación v2).
    corrected: bool,
    nodes: Vec<Node>,
    /// Con el hash propio de los ids (ya son hashes): el historial entero
    /// de un repo grande son millones de entradas.
    index: gix::hashtable::HashMap<ObjectId, usize>,
}

impl<'r> Commits<'r> {
    fn new(repo: &'r gix::Repository, graph: Option<Graph>) -> Self {
        // Sin números de generación calculados el grafo solo sirve para
        // leer padres y fechas: la generación queda infinita.
        let graph = graph.filter(Graph::generation_numbers_available);
        let corrected = graph
            .as_ref()
            .is_some_and(Graph::corrected_commit_dates_available);
        Self {
            repo,
            graph,
            corrected,
            nodes: Vec::new(),
            index: gix::hashtable::HashMap::default(),
        }
    }

    /// Índice del nodo de `id`, leyéndolo si es la primera vez.
    fn node(&mut self, id: ObjectId) -> Result<usize> {
        if let Some(&ix) = self.index.get(&id) {
            return Ok(ix);
        }
        let node = self.read(id)?;
        let ix = self.nodes.len();
        self.nodes.push(node);
        self.index.insert(id, ix);
        Ok(ix)
    }

    fn read(&self, id: ObjectId) -> Result<Node> {
        if let Some(graph) = &self.graph
            && let Some(pos) = graph.lookup(id)
        {
            let commit = graph.commit_at(pos);
            let generation = if self.corrected {
                commit
                    .corrected_commit_date()
                    .map_err(be)?
                    .unwrap_or(INFINITY)
            } else {
                u64::from(commit.generation())
            };
            let parents = commit
                .iter_parents()
                .map(|p| p.map(|p| graph.id_at(p).to_owned()))
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(be)?;
            return Ok(Node {
                id,
                parents,
                generation,
                time: i64::try_from(commit.committer_timestamp()).unwrap_or(i64::MAX),
                indegree: 0,
                in_indegree_queue: false,
            });
        }
        let commit = self
            .repo
            .find_commit(id)
            .map_err(|_| GitError::ObjectNotFound(id.to_string()))?;
        let decoded = commit.decode().map_err(be)?;
        let time = decoded
            .committer()
            .ok()
            .and_then(|c| c.time().ok())
            .map_or(0, |t| t.seconds);
        Ok(Node {
            id,
            parents: decoded.parents().collect(),
            generation: INFINITY,
            time,
            indegree: 0,
            in_indegree_queue: false,
        })
    }
}

/// Tips sin repetir, del más reciente al más antiguo (estable), como
/// `commit_list_sort_by_date` antes del recorrido.
fn sorted_tips(commits: &mut Commits<'_>, tips: &[ObjectId]) -> Result<Vec<usize>> {
    let mut nodes = Vec::with_capacity(tips.len());
    for &tip in tips {
        let ix = commits.node(tip)?;
        if !nodes.contains(&ix) {
            nodes.push(ix);
        }
    }
    nodes.sort_by_key(|&ix| std::cmp::Reverse(commits.nodes[ix].time));
    Ok(nodes)
}

/// Recorrido topológico incremental de git.
struct TopoWalk<'r> {
    commits: Commits<'r>,
    indegree_queue: BinaryHeap<QueueEntry>,
    /// Commits listos (LIFO).
    topo_stack: Vec<usize>,
    min_generation: u64,
    seq: u64,
    steps: usize,
}

impl<'r> TopoWalk<'r> {
    fn new(
        repo: &'r gix::Repository,
        graph: Option<Graph>,
        tips: &[ObjectId],
        cancel: &AtomicBool,
    ) -> Result<Self> {
        let mut commits = Commits::new(repo, graph);
        let tips = sorted_tips(&mut commits, tips)?;
        let mut walk = Self {
            commits,
            indegree_queue: BinaryHeap::new(),
            topo_stack: Vec::new(),
            min_generation: INFINITY,
            seq: 0,
            steps: 0,
        };
        for &tip in &tips {
            walk.enqueue(tip);
            let node = &mut walk.commits.nodes[tip];
            node.indegree = 1;
            walk.min_generation = walk.min_generation.min(node.generation);
        }
        walk.compute_indegrees_to_depth(walk.min_generation, cancel)?;
        // La pila se llena en orden inverso para que salga primero el tip
        // más reciente (`prio_queue_reverse` en git).
        for &tip in tips.iter().rev() {
            if walk.commits.nodes[tip].indegree == 1 {
                walk.topo_stack.push(tip);
            }
        }
        Ok(walk)
    }

    fn enqueue(&mut self, node: usize) {
        let n = &mut self.commits.nodes[node];
        if n.in_indegree_queue {
            return;
        }
        n.in_indegree_queue = true;
        self.seq += 1;
        self.indegree_queue.push(QueueEntry {
            generation: n.generation,
            time: n.time,
            seq: std::cmp::Reverse(self.seq),
            node,
        });
    }

    fn check_cancel(&mut self, cancel: &AtomicBool) -> Result<()> {
        self.steps += 1;
        if self.steps.is_multiple_of(CANCEL_EVERY) && cancel.load(Ordering::Relaxed) {
            return Err(GitError::Cancelled);
        }
        Ok(())
    }

    /// Cuenta los hijos de todo lo que tiene generación ≥ `cutoff`.
    fn compute_indegrees_to_depth(&mut self, cutoff: u64, cancel: &AtomicBool) -> Result<()> {
        while self
            .indegree_queue
            .peek()
            .is_some_and(|top| top.generation >= cutoff)
        {
            self.check_cancel(cancel)?;
            let Some(entry) = self.indegree_queue.pop() else {
                break;
            };
            for p in 0..self.commits.nodes[entry.node].parents.len() {
                let parent = self.commits.nodes[entry.node].parents[p];
                let ix = self.commits.node(parent)?;
                let node = &mut self.commits.nodes[ix];
                node.indegree = if node.indegree == 0 {
                    2
                } else {
                    node.indegree + 1
                };
                self.enqueue(ix);
            }
        }
        Ok(())
    }

    /// Siguiente commit en orden topológico.
    fn next(&mut self, cancel: &AtomicBool) -> Result<Option<ObjectId>> {
        let Some(ix) = self.topo_stack.pop() else {
            return Ok(None);
        };
        self.commits.nodes[ix].indegree = 0;
        for n in 0..self.commits.nodes[ix].parents.len() {
            let parent = self.commits.nodes[ix].parents[n];
            let p = self.commits.node(parent)?;
            let generation = self.commits.nodes[p].generation;
            if generation < self.min_generation {
                self.min_generation = generation;
                self.compute_indegrees_to_depth(generation, cancel)?;
            }
            let node = &mut self.commits.nodes[p];
            node.indegree -= 1;
            if node.indegree == 1 {
                self.topo_stack.push(p);
            }
        }
        Ok(Some(self.commits.nodes[ix].id))
    }
}

/// Hasta `limit` commits alcanzables desde `tips` en el orden de
/// `git rev-list --topo-order`.
pub(crate) fn topo_order(
    repo: &gix::Repository,
    tips: &[ObjectId],
    limit: usize,
    cancel: &AtomicBool,
) -> Result<Vec<ObjectId>> {
    let graph = commit_graph(repo);
    let mut walk = TopoWalk::new(repo, graph, tips, cancel)?;
    let mut out = Vec::with_capacity(limit.min(4096));
    while out.len() < limit {
        match walk.next(cancel)? {
            Some(id) => out.push(id),
            None => break,
        }
    }
    Ok(out)
}

/// El commit-graph, si git lo usaría (`core.commitGraph`) y sirve: un repo
/// shallow no lo puede usar (sus padres no coinciden con los del grafo).
pub(crate) fn commit_graph(repo: &gix::Repository) -> Option<Graph> {
    if repo.is_shallow().unwrap_or(true) {
        return None;
    }
    repo.commit_graph_if_enabled().ok().flatten()
}

/// Historial a partir del cual la primera página es aproximada aunque haya
/// commit-graph: con cientos de refs (tags antiguos) el orden exacto tarda
/// más de un segundo incluso en git (2 s para 50 filas de linux.git).
pub(crate) const LARGE_HISTORY: u32 = 200_000;

/// ¿Conviene una primera página por fecha y el orden exacto en segundo
/// plano? Sí si ordenar obliga a leer todo el historial (no hay commit-graph
/// con generaciones, o no trae ninguno de los tips) o si es muy grande.
pub(crate) fn prefers_date_window(repo: &gix::Repository, tips: &[ObjectId]) -> bool {
    match commit_graph(repo).filter(Graph::generation_numbers_available) {
        Some(graph) => {
            graph.num_commits() > LARGE_HISTORY || !tips.iter().any(|t| graph.lookup(t).is_some())
        }
        None => true,
    }
}

/// Primera página aproximada: los `limit` commits más recientes por fecha
/// del committer y, entre ellos, un orden topológico (hijos antes que
/// padres) con la misma pila que git. Lee solo esos commits. Devuelve
/// `None` si el historial entero cabe en la ventana: entonces el orden
/// exacto es igual de barato.
pub(crate) fn date_window(
    repo: &gix::Repository,
    tips: &[ObjectId],
    limit: usize,
    cancel: &AtomicBool,
) -> Result<Option<Vec<ObjectId>>> {
    let mut commits = Commits::new(repo, None);
    let tips = sorted_tips(&mut commits, tips)?;
    // Por fecha, el más reciente primero.
    let mut queue: BinaryHeap<(i64, std::cmp::Reverse<u64>, usize)> = BinaryHeap::new();
    let mut seq = 0u64;
    let mut seen = vec![false; commits.nodes.len()];
    for &tip in &tips {
        seq += 1;
        queue.push((commits.nodes[tip].time, std::cmp::Reverse(seq), tip));
        seen[tip] = true;
    }
    let mut taken = Vec::with_capacity(limit.min(4096));
    while taken.len() < limit {
        let Some((_, _, ix)) = queue.pop() else {
            break;
        };
        if taken.len().is_multiple_of(CANCEL_EVERY) && cancel.load(Ordering::Relaxed) {
            return Err(GitError::Cancelled);
        }
        taken.push(ix);
        for parent in commits.nodes[ix].parents.clone() {
            let p = commits.node(parent)?;
            if seen.len() <= p {
                seen.resize(p + 1, false);
            }
            if !seen[p] {
                seen[p] = true;
                seq += 1;
                queue.push((commits.nodes[p].time, std::cmp::Reverse(seq), p));
            }
        }
    }

    if queue.is_empty() {
        return Ok(None);
    }

    // Kahn dentro de la ventana: grados de entrada contando solo los hijos
    // que también están en ella.
    let mut in_window = vec![false; commits.nodes.len()];
    for &ix in &taken {
        in_window[ix] = true;
    }
    for &ix in &taken {
        for parent in commits.nodes[ix].parents.clone() {
            let p = commits.index[&parent];
            if in_window[p] {
                commits.nodes[p].indegree += 1;
            }
        }
    }
    // Los que no tienen hijos en la ventana, en el orden de fecha.
    let mut stack: Vec<usize> = taken
        .iter()
        .copied()
        .filter(|&ix| commits.nodes[ix].indegree == 0)
        .collect();
    stack.reverse();
    let mut out = Vec::with_capacity(taken.len());
    while let Some(ix) = stack.pop() {
        out.push(commits.nodes[ix].id);
        for parent in commits.nodes[ix].parents.clone() {
            let p = commits.index[&parent];
            if in_window[p] {
                let node = &mut commits.nodes[p];
                node.indegree -= 1;
                if node.indegree == 0 {
                    stack.push(p);
                }
            }
        }
    }
    Ok(Some(out))
}

use freekraken_test_support::TestRepo;
use pretty_assertions::assert_eq;
use proptest::prelude::*;

use super::*;

fn node(id: u32, parents: &[u32]) -> Node<u32> {
    Node {
        id,
        parents: parents.to_vec(),
    }
}

/// Comprueba que cada arista hijo → padre es una línea continua: sale del
/// nodo hijo por el carril L, atraviesa recta cada fila intermedia y entra al
/// nodo padre por L. Los padres ausentes (fuera de la página) dejan su carril
/// abierto hasta el final.
fn assert_connected<Id: Copy + Eq + std::fmt::Debug>(nodes: &[Node<Id>], rows: &[Row]) {
    let position = |id: Id| nodes.iter().position(|n| n.id == id);
    for (r, n) in nodes.iter().enumerate() {
        let outgoing: Vec<u16> = rows[r]
            .edges
            .iter()
            .filter(|e| e.top.is_none())
            .filter_map(|e| e.bottom)
            .collect();
        assert_eq!(
            outgoing.len(),
            n.parents.len(),
            "fila {r}: una línea de salida por padre"
        );
        for (parent, lane) in n.parents.iter().zip(&outgoing) {
            let end = position(*parent).unwrap_or(nodes.len());
            assert!(
                end > r,
                "orden topológico: {parent:?} después de la fila {r}"
            );
            for (q, row) in rows.iter().enumerate().take(end).skip(r + 1) {
                assert!(
                    row.edges
                        .iter()
                        .any(|e| e.top == Some(*lane) && e.bottom == Some(*lane)),
                    "fila {q}: falta la línea del carril {lane} hacia {parent:?}"
                );
            }
            if end < nodes.len() {
                assert!(
                    rows[end]
                        .edges
                        .iter()
                        .any(|e| e.top == Some(*lane) && e.bottom.is_none()),
                    "fila {end}: la línea del carril {lane} no entra al nodo"
                );
            }
        }
        let row = &rows[r];
        assert!(row.lane < row.width.max(1));
        for e in &row.edges {
            assert!(e.top.is_none_or(|t| t < row.width));
            assert!(e.bottom.is_none_or(|b| b < row.width));
        }
    }
}

#[test]
fn linear_history_uses_one_lane() {
    let nodes = [node(3, &[2]), node(2, &[1]), node(1, &[])];
    let rows = layout(&nodes);
    assert!(rows.iter().all(|r| r.lane == 0 && r.width == 1));
    assert!(rows.iter().all(|r| r.color == rows[0].color));
    assert_connected(&nodes, &rows);
}

#[test]
fn merge_and_fork_snapshot() {
    // 6: merge de 5 (main) y 4 (feature); 3: otra rama que sale de 1.
    let nodes = [
        node(7, &[3]),
        node(6, &[5, 4]),
        node(5, &[2]),
        node(4, &[2]),
        node(3, &[1]),
        node(2, &[1]),
        node(1, &[]),
    ];
    let rows = layout(&nodes);
    assert_connected(&nodes, &rows);
    let ids: Vec<u32> = nodes.iter().map(|n| n.id).collect();
    insta::assert_snapshot!(render_ascii(&rows, &ids));
}

#[test]
fn first_parent_chain_keeps_its_column() {
    // 7 fusiona 6 (rama lateral); 6 salió de 4, que también es ancestro de 5.
    let nodes = [
        node(7, &[5, 6]),
        node(6, &[4]),
        node(5, &[4]),
        node(4, &[3]),
        node(3, &[]),
    ];
    let rows = layout(&nodes);
    assert_connected(&nodes, &rows);
    let main: Vec<u16> = [0, 2, 3, 4].iter().map(|&i| rows[i].lane).collect();
    assert_eq!(main, [0, 0, 0, 0]);
    assert_eq!(rows[1].lane, 1);
}

#[test]
fn pinned_branch_stays_in_lane_zero() {
    // `9` es la punta fijada aunque aparece después de otra rama.
    let nodes = [node(10, &[1]), node(9, &[8]), node(8, &[1]), node(1, &[])];
    let mut graph = GraphLayout::with_pinned(9);
    let rows: Vec<Row> = nodes.iter().map(|n| graph.push(n)).collect();
    assert_eq!(rows[0].lane, 1);
    assert_eq!(rows[1].lane, 0);
    assert_eq!(rows[2].lane, 0);
    assert_eq!(rows[3].lane, 0);
    assert_connected(&nodes, &rows);
    // Antes de la punta fijada no se pinta nada en el carril 0.
    assert!(rows[0].edges.iter().all(|e| e.top != Some(0)));
    assert!(rows[1].edges.iter().all(|e| e.top != Some(0)));
}

#[test]
fn hinted_colors_do_not_depend_on_order() {
    // Dos ramas, 10 y 9, que salen de 1. Con la sugerencia, cada una tiene su
    // color aunque cambie cuál aparece primero.
    let hint = |id: u32| match id {
        10 => Some(7),
        9 | 8 => Some(3),
        _ => None,
    };
    let run = |nodes: &[Node<u32>]| {
        let mut graph = GraphLayout::new();
        nodes
            .iter()
            .map(|n| (n.id, graph.push_hinted(n, hint).color))
            .collect::<Vec<_>>()
    };
    let a = run(&[node(10, &[1]), node(9, &[8]), node(8, &[1]), node(1, &[])]);
    let b = run(&[node(9, &[8]), node(8, &[1]), node(10, &[1]), node(1, &[])]);
    let color_of = |rows: &[(u32, u32)], id| rows.iter().find(|r| r.0 == id).unwrap().1;
    for id in [10, 9, 8] {
        assert_eq!(color_of(&a, id), color_of(&b, id), "commit {id}");
    }
    assert_eq!(color_of(&a, 10), 7);
    assert_eq!(color_of(&a, 8), 3);

    // El segundo padre de un merge abre su carril con el color sugerido.
    let mut graph = GraphLayout::new();
    let merge = graph.push_hinted(&node(5, &[4, 3]), |id| (id == 3).then_some(6));
    assert_eq!(
        merge
            .edges
            .iter()
            .find(|e| e.bottom == Some(1))
            .unwrap()
            .color,
        6
    );
}

#[test]
fn open_lanes_do_not_share_a_hinted_color() {
    // 10 y 9 sugieren el mismo color y sus carriles están abiertos a la vez.
    let mut graph = GraphLayout::new();
    let a = graph.push_hinted(&node(10, &[1]), |_| Some(4));
    let b = graph.push_hinted(&node(9, &[1]), |_| Some(4));
    assert_eq!(a.color, 4);
    assert_eq!(b.color, 5);
    // Una sugerencia fuera de la paleta se reduce a ella.
    let mut graph = GraphLayout::new();
    assert_eq!(
        graph
            .push_hinted(&node(3, &[]), |_| Some(LANE_COLORS + 2))
            .color,
        2
    );
}

#[test]
fn missing_parents_keep_their_lane_open() {
    // Página parcial: el padre 1 no está cargado todavía.
    let nodes = [node(3, &[2]), node(2, &[1])];
    let rows = layout(&nodes);
    assert_connected(&nodes, &rows);
    assert_eq!(rows[1].edges.last().unwrap().bottom, Some(0));
}

#[test]
fn incremental_equals_batch() {
    let nodes = [
        node(5, &[4, 3]),
        node(4, &[2]),
        node(3, &[2]),
        node(2, &[1]),
        node(1, &[]),
    ];
    let mut graph = GraphLayout::new();
    let first: Vec<Row> = nodes[..2].iter().map(|n| graph.push(n)).collect();
    let rest: Vec<Row> = nodes[2..].iter().map(|n| graph.push(n)).collect();
    assert_eq!([first, rest].concat(), layout(&nodes));
}

/// Commits de un repo real en el orden de `git log --graph`, con los SHA
/// convertidos en índices.
fn git_nodes(repo: &TestRepo) -> Vec<Node<u32>> {
    let output = repo.git(&["log", "--all", "--graph", "--topo-order", "--format=%H %P"]);
    let lines: Vec<Vec<&str>> = output
        .lines()
        .map(|l| l.trim_start_matches(|c: char| !c.is_ascii_hexdigit()))
        .filter(|l| !l.is_empty())
        .map(|l| l.split_whitespace().collect())
        .collect();
    let index = |sha: &str| u32::try_from(lines.iter().position(|l| l[0] == sha).unwrap()).unwrap();
    lines
        .iter()
        .map(|l| Node {
            id: index(l[0]),
            parents: l[1..].iter().map(|p| index(p)).collect(),
        })
        .collect()
}

#[test]
fn matches_git_log_graph_on_real_repo() {
    let repo = TestRepo::new();
    repo.commit("a", "1\n", "Inicio");
    repo.branch("feature");
    repo.branch("hotfix");
    repo.checkout("feature");
    repo.commit("f", "1\n", "Feature 1");
    repo.commit("f", "2\n", "Feature 2");
    repo.checkout("hotfix");
    repo.commit("h", "1\n", "Hotfix");
    repo.checkout("main");
    repo.commit("a", "2\n", "Main 2");
    repo.merge("hotfix", "Merge hotfix");
    repo.merge("feature", "Merge feature");
    repo.commit("a", "3\n", "Main 3");
    repo.branch("dev");
    repo.checkout("dev");
    repo.commit("d", "1\n", "Dev");

    let nodes = git_nodes(&repo);
    assert_eq!(nodes.len(), 9);
    let rows = layout(&nodes);
    assert_connected(&nodes, &rows);

    // Mismo número de carriles simultáneos que `git log --graph`: como mucho
    // tres ramas vivas a la vez en este historial.
    assert!(rows.iter().map(|r| r.width).max().unwrap() <= 3);
}

/// DAG aleatorio en orden topológico: el nodo `i` solo tiene padres `> i`.
fn arb_dag() -> impl Strategy<Value = Vec<Node<u32>>> {
    (1usize..60).prop_flat_map(|n| {
        proptest::collection::vec(
            proptest::collection::vec(any::<prop::sample::Index>(), 0..4),
            n,
        )
        .prop_map(move |choices| {
            (0..n)
                .map(|i| {
                    let mut parents: Vec<u32> = if i + 1 < n {
                        choices[i]
                            .iter()
                            .map(|c| u32::try_from(i + 1 + c.index(n - i - 1)).unwrap())
                            .collect()
                    } else {
                        Vec::new()
                    };
                    let mut seen = std::collections::HashSet::new();
                    parents.retain(|p| seen.insert(*p));
                    Node {
                        id: u32::try_from(i).unwrap(),
                        parents,
                    }
                })
                .collect()
        })
    })
}

proptest! {
    #[test]
    fn every_edge_is_continuous(nodes in arb_dag()) {
        let rows = layout(&nodes);
        assert_connected(&nodes, &rows);
    }

    #[test]
    fn layout_is_incremental(nodes in arb_dag(), split in any::<prop::sample::Index>()) {
        let at = split.index(nodes.len() + 1);
        let mut graph = GraphLayout::new();
        let mut rows: Vec<Row> = nodes[..at].iter().map(|n| graph.push(n)).collect();
        rows.extend(nodes[at..].iter().map(|n| graph.push(n)));
        prop_assert_eq!(rows, layout(&nodes));
    }

    #[test]
    fn pinned_layout_is_connected(nodes in arb_dag(), pick in any::<prop::sample::Index>()) {
        let tip = nodes[pick.index(nodes.len())].id;
        let mut graph = GraphLayout::with_pinned(tip);
        let rows: Vec<Row> = nodes.iter().map(|n| graph.push(n)).collect();
        assert_connected(&nodes, &rows);
        let pinned_row = nodes.iter().position(|n| n.id == tip).unwrap();
        prop_assert_eq!(rows[pinned_row].lane, 0);
    }
}

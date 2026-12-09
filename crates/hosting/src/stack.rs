//! Pilas de PRs (PR-07): un PR cuyo destino es la rama de otro PR abierto
//! está apilado sobre él. La pila es el árbol entero: de la base (el PR que
//! apunta a una rama que no es de ningún PR, normalmente la principal)
//! hacia arriba, también cuando sobre un PR hay varios.

use crate::{PrState, PullRequest};

/// Pila del PR `number` entre los `pulls` abiertos del repo: la base y,
/// en profundidad, todo lo que tiene encima (cada PR antes que los suyos;
/// entre hermanos, por número). Vacía si el PR no está apilado (ni tiene
/// nada encima ni está sobre otro).
pub fn pull_stack(pulls: &[PullRequest], number: u64) -> Vec<PullRequest> {
    let open: Vec<&PullRequest> = pulls
        .iter()
        .filter(|pr| pr.state == PrState::Open && !pr.from_fork)
        .collect();
    let Some(start) = open.iter().find(|pr| pr.number == number) else {
        return Vec::new();
    };
    // Hacia abajo, hasta la base: el PR cuya rama es el destino del de
    // abajo. Un ciclo se corta al repetir.
    let mut base: &PullRequest = start;
    let mut seen = vec![base.number];
    while let Some(below) = open
        .iter()
        .find(|pr| pr.source_branch == base.target_branch && pr.number != base.number)
    {
        if seen.contains(&below.number) {
            break;
        }
        seen.push(below.number);
        base = below;
    }
    // Hacia arriba, en profundidad desde la base.
    let mut stack: Vec<PullRequest> = Vec::new();
    let mut pending = vec![base];
    while let Some(pr) = pending.pop() {
        if stack.iter().any(|s| s.number == pr.number) {
            continue;
        }
        stack.push(pr.clone());
        let mut above: Vec<&PullRequest> = open
            .iter()
            .copied()
            .filter(|p| p.target_branch == pr.source_branch && p.number != pr.number)
            .collect();
        // El de número más bajo, el primero en salir.
        above.sort_by_key(|p| std::cmp::Reverse(p.number));
        pending.extend(above);
    }
    if stack.len() < 2 {
        stack.clear();
    }
    stack
}

/// Para cada PR de `stack` (de [`pull_stack`]), la posición del PR sobre el
/// que está (`None` en la base).
pub fn stack_parents(stack: &[PullRequest]) -> Vec<Option<usize>> {
    stack
        .iter()
        .enumerate()
        .map(|(ix, pr)| {
            stack[..ix]
                .iter()
                .rposition(|below| below.source_branch == pr.target_branch)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(number: u64, source: &str, target: &str) -> PullRequest {
        PullRequest {
            number,
            title: format!("PR {number}"),
            body: String::new(),
            state: PrState::Open,
            draft: false,
            author: String::new(),
            source_branch: source.into(),
            target_branch: target.into(),
            from_fork: false,
            source_clone_url: None,
            web_url: String::new(),
            updated: 0,
            labels: Vec::new(),
            reviewers: Vec::new(),
            assignees: Vec::new(),
            author_avatar: None,
        }
    }

    fn numbers(stack: &[PullRequest]) -> Vec<u64> {
        stack.iter().map(|pr| pr.number).collect()
    }

    #[test]
    fn stacks_go_from_the_base_to_every_top() {
        let pulls = [
            pr(3, "c", "b"),
            pr(1, "a", "main"),
            pr(2, "b", "a"),
            pr(9, "suelto", "main"),
            pr(5, "otra", "c"),
            pr(4, "d", "c"),
            pr(6, "e", "d"),
        ];
        // Sobre 3 hay dos PRs: la pila sigue por los dos.
        for number in [1, 2, 3, 4, 5, 6] {
            assert_eq!(numbers(&pull_stack(&pulls, number)), [1, 2, 3, 4, 6, 5]);
        }
        let stack = pull_stack(&pulls, 2);
        assert_eq!(
            stack_parents(&stack),
            [None, Some(0), Some(1), Some(2), Some(3), Some(2)]
        );
        assert!(pull_stack(&pulls, 9).is_empty());
        assert!(pull_stack(&pulls, 42).is_empty());
    }

    #[test]
    fn closed_pulls_forks_and_cycles_are_left_out() {
        let mut merged = pr(1, "a", "main");
        merged.state = PrState::Merged;
        let mut fork = pr(3, "c", "b");
        fork.from_fork = true;
        let pulls = [merged, pr(2, "b", "a"), fork];
        assert!(pull_stack(&pulls, 2).is_empty());
        let cycle = [pr(1, "a", "b"), pr(2, "b", "a")];
        assert_eq!(numbers(&pull_stack(&cycle, 1)), [2, 1]);
    }
}

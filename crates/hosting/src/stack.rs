//! Pilas de PRs (PR-07): un PR cuyo destino es la rama de otro PR abierto
//! está apilado sobre él. La pila va de la base (el PR que apunta a una
//! rama que no es de ningún PR, normalmente la principal) a la cima.

use crate::{PrState, PullRequest};

/// Pila del PR `number` entre los `pulls` abiertos del repo, de la base a
/// la cima. Si un PR tiene varios PRs encima, la pila sigue por el de
/// número más bajo. Vacía si el PR no está apilado (ni tiene nada encima
/// ni está sobre otro).
pub fn pull_stack(pulls: &[PullRequest], number: u64) -> Vec<PullRequest> {
    let open: Vec<&PullRequest> = pulls
        .iter()
        .filter(|pr| pr.state == PrState::Open && !pr.from_fork)
        .collect();
    let Some(start) = open.iter().find(|pr| pr.number == number) else {
        return Vec::new();
    };
    let mut stack = vec![(*start).clone()];
    // Hacia abajo: el PR cuya rama es el destino del de abajo.
    while stack.len() <= open.len() {
        let bottom = &stack[0];
        let Some(below) = open
            .iter()
            .find(|pr| pr.source_branch == bottom.target_branch && pr.number != bottom.number)
        else {
            break;
        };
        if stack.iter().any(|pr| pr.number == below.number) {
            break;
        }
        stack.insert(0, (*below).clone());
    }
    // Hacia arriba: los PRs cuyo destino es la rama del de arriba.
    while stack.len() <= open.len() {
        let top = &stack[stack.len() - 1];
        let Some(above) = open
            .iter()
            .filter(|pr| pr.target_branch == top.source_branch && pr.number != top.number)
            .min_by_key(|pr| pr.number)
        else {
            break;
        };
        if stack.iter().any(|pr| pr.number == above.number) {
            break;
        }
        stack.push((*above).clone());
    }
    if stack.len() < 2 {
        stack.clear();
    }
    stack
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
            author_avatar: None,
        }
    }

    fn numbers(stack: &[PullRequest]) -> Vec<u64> {
        stack.iter().map(|pr| pr.number).collect()
    }

    #[test]
    fn stacks_go_from_the_base_to_the_top() {
        let pulls = [
            pr(3, "c", "b"),
            pr(1, "a", "main"),
            pr(2, "b", "a"),
            pr(9, "suelto", "main"),
            pr(4, "d", "c"),
            pr(5, "otra", "c"),
        ];
        assert_eq!(numbers(&pull_stack(&pulls, 2)), [1, 2, 3, 4]);
        assert_eq!(numbers(&pull_stack(&pulls, 1)), [1, 2, 3, 4]);
        // Una rama lateral: la base y lo que tiene debajo.
        assert_eq!(numbers(&pull_stack(&pulls, 5)), [1, 2, 3, 5]);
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

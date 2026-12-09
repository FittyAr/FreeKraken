//! Ramas protegidas en este equipo (las del proveedor las dice su API).

/// Si `branch` está entre las ramas protegidas de las preferencias. Cada
/// entrada es un nombre, con `*` para cualquier texto (`release/*`).
pub fn is_protected(patterns: &[String], branch: &str) -> bool {
    patterns.iter().any(|p| matches_wildcard(p.trim(), branch))
}

fn matches_wildcard(pattern: &str, text: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == text,
        Some((start, rest)) => text.strip_prefix(start).is_some_and(|tail| {
            rest.is_empty()
                || tail
                    .char_indices()
                    .map(|(ix, _)| &tail[ix..])
                    .chain([""])
                    .any(|tail| matches_wildcard(rest, tail))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_branches_accept_wildcards() {
        let patterns = vec![
            "main".to_owned(),
            "release/*".to_owned(),
            "*-lts".to_owned(),
        ];
        for branch in ["main", "release/1.0", "v2-lts", "release/"] {
            assert!(is_protected(&patterns, branch), "{branch}");
        }
        for branch in ["main2", "mi/main", "release", "lts-v2"] {
            assert!(!is_protected(&patterns, branch), "{branch}");
        }
        assert!(!is_protected(&[], "main"));
    }
}

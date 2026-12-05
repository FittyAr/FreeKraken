//! Búsqueda y filtro de autor del grafo (GRAPH-15, GRAPH-16).

use std::collections::HashMap;

use freekraken_repo_state::GraphItem;

/// Texto normalizado para comparar sin distinguir mayúsculas.
pub fn normalize(query: &str) -> String {
    query.trim().to_lowercase()
}

/// ¿La fila coincide con la búsqueda? Busca en el mensaje, el autor (nombre
/// y email) y el SHA (por prefijo). `query` ya viene normalizada.
pub fn matches(item: &GraphItem, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    match item {
        GraphItem::Wip(_) => false,
        GraphItem::Commit(c) => {
            c.summary.to_lowercase().contains(query)
                || c.author.name.to_lowercase().contains(query)
                || c.author.email.to_lowercase().contains(query)
                || c.oid.to_string().starts_with(query)
        }
        GraphItem::Stash(s) => {
            s.message.to_lowercase().contains(query) || s.oid.to_string().starts_with(query)
        }
    }
}

/// Filas que coinciden, en orden.
pub fn find_matches(items: &[GraphItem], query: &str) -> Vec<usize> {
    let query = normalize(query);
    if query.is_empty() {
        return Vec::new();
    }
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| matches(item, &query))
        .map(|(ix, _)| ix)
        .collect()
}

/// Email normalizado del autor de la fila, si es un commit.
pub fn author_email(item: &GraphItem) -> Option<String> {
    match item {
        GraphItem::Commit(c) => Some(c.author.email.to_lowercase()),
        _ => None,
    }
}

/// Autor con su número de commits entre los cargados.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorCount {
    pub name: String,
    pub email: String,
    pub commits: usize,
}

/// Autores de las filas, del que más commits tiene al que menos.
pub fn authors(items: &[GraphItem], limit: usize) -> Vec<AuthorCount> {
    let mut by_email: HashMap<String, AuthorCount> = HashMap::new();
    for item in items {
        if let GraphItem::Commit(c) = item {
            let email = c.author.email.to_lowercase();
            by_email
                .entry(email.clone())
                .or_insert_with(|| AuthorCount {
                    name: c.author.name.clone(),
                    email,
                    commits: 0,
                })
                .commits += 1;
        }
    }
    let mut authors: Vec<AuthorCount> = by_email.into_values().collect();
    authors.sort_by(|a, b| b.commits.cmp(&a.commits).then_with(|| a.name.cmp(&b.name)));
    authors.truncate(limit);
    authors
}

#[cfg(test)]
mod tests {
    use super::*;
    use freekraken_git::{CommitInfo, Oid, Signature, StatusSummary};
    use pretty_assertions::assert_eq;

    fn commit(n: u8, summary: &str, author: &str) -> GraphItem {
        let sig = Signature {
            name: author.into(),
            email: format!("{}@example.com", author.to_lowercase()),
            time: 0,
            offset: 0,
        };
        GraphItem::Commit(CommitInfo {
            oid: Oid::from_bytes(&[n; 20]).unwrap(),
            parents: vec![],
            author: sig.clone(),
            committer: sig,
            summary: summary.into(),
        })
    }

    fn items() -> Vec<GraphItem> {
        vec![
            GraphItem::Wip(StatusSummary::default()),
            commit(0xab, "Arregla el login", "Ana"),
            commit(0xcd, "Añade tests", "Luis"),
            commit(0xef, "Refactor del LOGIN", "Ana"),
        ]
    }

    #[test]
    fn searches_message_author_and_sha() {
        assert_eq!(find_matches(&items(), "login"), vec![1, 3]);
        assert_eq!(find_matches(&items(), "  LUIS "), vec![2]);
        assert_eq!(find_matches(&items(), "cdcd"), vec![2]);
        assert_eq!(find_matches(&items(), "ana@example"), vec![1, 3]);
        assert!(find_matches(&items(), "").is_empty());
        assert!(find_matches(&items(), "nada").is_empty());
    }

    #[test]
    fn authors_are_ranked_by_commits() {
        let authors = authors(&items(), 10);
        assert_eq!(
            authors
                .iter()
                .map(|a| (a.name.as_str(), a.commits))
                .collect::<Vec<_>>(),
            vec![("Ana", 2), ("Luis", 1)]
        );
        assert_eq!(
            author_email(&items()[1]).as_deref(),
            Some("ana@example.com")
        );
        assert_eq!(author_email(&items()[0]), None);
    }
}

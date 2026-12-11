//! Búsqueda con operadores y filtro de autor del grafo (GRAPH-15, GRAPH-16,
//! GRAPH-21). El análisis de la búsqueda está en [`freekraken_git::CommitQuery`].

use std::collections::{HashMap, HashSet};

use freekraken_git::{CommitQuery, Oid};
use freekraken_repo_state::GraphItem;

/// ¿La fila cumple la parte de la búsqueda que no necesita el repo?
/// `me` es el correo del usuario para `@me`.
pub fn matches(item: &GraphItem, query: &CommitQuery, me: Option<&str>) -> bool {
    if query.is_empty() {
        return true;
    }
    match item {
        GraphItem::Wip(_) | GraphItem::Worktree(_) => false,
        GraphItem::Commit(c) => query.matches_shallow(c, me),
        GraphItem::Stash(s) => query.matches_text(&s.message, &s.oid.to_string()),
    }
}

/// Filas que cumplen la parte superficial de la búsqueda, en orden.
pub fn find_matches(items: &[GraphItem], query: &CommitQuery, me: Option<&str>) -> Vec<usize> {
    if query.is_empty() {
        return Vec::new();
    }
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| matches(item, query, me))
        .map(|(ix, _)| ix)
        .collect()
}

/// De las filas `candidates`, las que siguen tras la búsqueda profunda
/// (`found`: los commits que cumplen `message:` y `file:`).
pub fn keep_found(items: &[GraphItem], candidates: &[usize], found: &[Oid]) -> Vec<usize> {
    let found: HashSet<Oid> = found.iter().copied().collect();
    candidates
        .iter()
        .copied()
        .filter(|&ix| {
            items
                .get(ix)
                .and_then(GraphItem::oid)
                .is_some_and(|oid| found.contains(&oid))
        })
        .collect()
}

/// Commits de las filas `rows` (para la búsqueda profunda).
pub fn commit_oids(items: &[GraphItem], rows: &[usize]) -> Vec<Oid> {
    rows.iter()
        .filter_map(|&ix| match items.get(ix) {
            Some(GraphItem::Commit(c)) => Some(c.oid),
            _ => None,
        })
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

/// Filtro de autor (GRAPH-16): una persona, con todos los correos con los
/// que firmó, o todos los correos de un dominio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorGroup {
    /// Nombre de la persona o `@dominio`.
    pub label: String,
    /// Correos en minúsculas, ordenados.
    pub emails: Vec<String>,
    pub commits: usize,
    /// Es un dominio, no una persona.
    pub domain: bool,
}

impl AuthorGroup {
    /// ¿El correo `email` (en minúsculas) entra en el grupo?
    pub fn contains(&self, email: &str) -> bool {
        self.emails
            .binary_search_by(|e| e.as_str().cmp(email))
            .is_ok()
    }
}

/// Personas (los correos de un mismo nombre juntos) y dominios con más de
/// un correo, de más a menos commits. Se ofrecen como mucho `limit` de cada.
pub fn author_groups(items: &[GraphItem], limit: usize) -> (Vec<AuthorGroup>, Vec<AuthorGroup>) {
    let all = authors(items, usize::MAX);
    let mut people: Vec<AuthorGroup> = Vec::new();
    let mut domains: Vec<AuthorGroup> = Vec::new();
    // Posición de cada grupo en su lista: con decenas de miles de autores,
    // buscarla recorriendo la lista sería cuadrático.
    let mut people_ix: HashMap<String, usize> = HashMap::new();
    let mut domains_ix: HashMap<String, usize> = HashMap::new();
    let add = |groups: &mut Vec<AuthorGroup>,
               index: &mut HashMap<String, usize>,
               key: String,
               label: String,
               author: &AuthorCount,
               domain: bool| {
        let ix = *index.entry(key).or_insert_with(|| {
            groups.push(AuthorGroup {
                label,
                emails: Vec::new(),
                commits: 0,
                domain,
            });
            groups.len() - 1
        });
        groups[ix].emails.push(author.email.clone());
        groups[ix].commits += author.commits;
    };
    for author in &all {
        let key = author.name.trim().to_lowercase();
        let name = author.name.clone();
        add(&mut people, &mut people_ix, key, name, author, false);
        if let Some((_, domain)) = author.email.rsplit_once('@') {
            let label = format!("@{domain}");
            let key = label.clone();
            add(&mut domains, &mut domains_ix, key, label, author, true);
        }
    }
    domains.retain(|d| d.emails.len() > 1);
    for list in [&mut people, &mut domains] {
        for group in list.iter_mut() {
            group.emails.sort();
            group.emails.dedup();
        }
        list.sort_by(|a, b| {
            b.commits
                .cmp(&a.commits)
                .then_with(|| a.label.cmp(&b.label))
        });
        list.truncate(limit);
    }
    (people, domains)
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
            co_authors: Vec::new(),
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

    fn find(query: &str) -> Vec<usize> {
        let query = CommitQuery::parse(query, &jiff::tz::TimeZone::UTC);
        find_matches(&items(), &query, Some("luis@example.com"))
    }

    #[test]
    fn searches_message_author_and_sha() {
        assert_eq!(find("login"), vec![1, 3]);
        assert_eq!(find("  LUIS "), vec![2]);
        assert_eq!(find("cdcd"), vec![2]);
        assert_eq!(find("ana@example"), vec![1, 3]);
        assert!(find("").is_empty());
        assert!(find("nada").is_empty());
    }

    #[test]
    fn operators_combine_with_text() {
        assert_eq!(find("author:ana"), vec![1, 3]);
        assert_eq!(find("author:ana login"), vec![1, 3]);
        assert_eq!(find("author:ana arregla"), vec![1]);
        assert_eq!(find("@me"), vec![2]);
        assert_eq!(find("@me author:ana"), vec![1, 2, 3]);
        assert!(find("is:merge").is_empty());
    }

    #[test]
    fn deep_results_filter_candidates() {
        let items = items();
        let candidates = vec![0, 1, 2, 3];
        assert_eq!(commit_oids(&items, &candidates).len(), 3);
        let found = [Oid::from_bytes(&[0xef; 20]).unwrap()];
        assert_eq!(keep_found(&items, &candidates, &found), vec![3]);
    }

    #[test]
    fn people_join_their_emails_and_domains_group_people() {
        let sig = |name: &str, email: &str| Signature {
            name: name.into(),
            email: email.into(),
            time: 0,
            offset: 0,
        };
        let by = |n: u8, name: &str, email: &str| {
            GraphItem::Commit(CommitInfo {
                oid: Oid::from_bytes(&[n; 20]).unwrap(),
                parents: vec![],
                author: sig(name, email),
                committer: sig(name, email),
                summary: String::new(),
                co_authors: Vec::new(),
            })
        };
        let items = vec![
            // El nombre que se muestra es el del correo con más commits.
            by(1, "ana", "ana@casa.org"),
            by(2, "Ana", "Ana@Empresa.com"),
            by(3, "Ana", "ana@empresa.com"),
            by(4, "Luis", "luis@empresa.com"),
            by(5, "Eva", "eva@otra.net"),
        ];
        let (people, domains) = author_groups(&items, 10);
        assert_eq!(people[0].label, "Ana");
        assert_eq!(people[0].emails, ["ana@casa.org", "ana@empresa.com"]);
        assert_eq!(people[0].commits, 3);
        assert!(people[0].contains("ana@casa.org") && !people[0].contains("luis@empresa.com"));
        assert_eq!(people.len(), 3);
        // Solo los dominios con más de un correo.
        assert_eq!(domains.len(), 1);
        assert_eq!(domains[0].label, "@empresa.com");
        assert_eq!(domains[0].emails, ["ana@empresa.com", "luis@empresa.com"]);
        assert_eq!(domains[0].commits, 3);
        assert!(domains[0].domain);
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

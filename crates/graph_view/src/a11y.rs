//! Textos para el lector de pantalla: cada fila del grafo se lee como una
//! oración completa (qué es, mensaje, autor, fecha, SHA y referencias), porque
//! los carriles y los colores no tienen equivalente hablado.

use freekraken_git::{RefKind, RefLabel};
use freekraken_i18n::{t_count, t_with};
use freekraken_repo_state::GraphItem;

use crate::format;

/// Etiqueta accesible de una fila del grafo.
pub fn row_label(item: &GraphItem, labels: &[RefLabel], now: i64) -> String {
    let main = match item {
        GraphItem::Wip(status) => t_count("graph.a11y.wip", status.total() as usize, &[]),
        GraphItem::Commit(c) => t_with(
            if c.is_merge() {
                "graph.a11y.merge"
            } else {
                "graph.a11y.commit"
            },
            &[
                ("sha", &c.oid.short(7)),
                ("message", &c.summary),
                ("author", &c.author.name),
                ("when", &format::relative_time(c.author.time, now)),
            ],
        ),
        GraphItem::Stash(s) => t_with(
            "graph.a11y.stash",
            &[
                ("message", &s.message),
                ("when", &format::relative_time(s.time, now)),
            ],
        ),
        GraphItem::Worktree(w) => t_count(
            "graph.worktree_wip",
            w.changed,
            &[("name", &crate::worktree_label(w))],
        ),
    };
    let others: Vec<&str> = match item {
        GraphItem::Commit(c) => c.other_authors().map(|p| p.name.as_str()).collect(),
        _ => Vec::new(),
    };
    let main = if others.is_empty() {
        main
    } else {
        format!(
            "{main} {}",
            t_with("graph.a11y.co_authors", &[("names", &others.join(", "))])
        )
    };
    if labels.is_empty() {
        return main;
    }
    let refs = labels.iter().map(ref_text).collect::<Vec<_>>().join(", ");
    format!("{main} {}", t_with("graph.a11y.refs", &[("refs", &refs)]))
}

/// Nombre de una referencia con su tipo, para que no haga falta ver el color.
fn ref_text(label: &RefLabel) -> String {
    let key = match label.kind {
        RefKind::Head => "graph.a11y.ref_head",
        RefKind::LocalBranch if label.is_head => "graph.a11y.ref_current",
        RefKind::LocalBranch => "graph.a11y.ref_local",
        RefKind::RemoteBranch => "graph.a11y.ref_remote",
        RefKind::Tag => "graph.a11y.ref_tag",
        RefKind::Prefetch => "graph.a11y.ref_prefetch",
        RefKind::Notes => "graph.a11y.ref_notes",
    };
    t_with(key, &[("name", &label.name)])
}

/// Etiqueta de la lista entera.
pub fn list_label(rows: usize) -> String {
    t_count("graph.a11y.list", rows, &[])
}

#[cfg(test)]
mod tests {
    use super::*;
    use freekraken_git::{CommitInfo, Oid, Signature, Stash, StatusSummary};
    use pretty_assertions::assert_eq;

    const NOW: i64 = 1_000_000_000;

    fn commit(parents: usize) -> GraphItem {
        let sig = Signature {
            name: "Ana Prueba".into(),
            email: "ana@example.com".into(),
            time: NOW - 3 * 3600,
            offset: 0,
        };
        GraphItem::Commit(CommitInfo {
            oid: Oid::from_bytes(&[0xab; 20]).unwrap(),
            parents: vec![Oid::from_bytes(&[1; 20]).unwrap(); parents],
            author: sig.clone(),
            committer: sig,
            summary: "Arregla el login".into(),
            co_authors: Vec::new(),
        })
    }

    fn label(kind: RefKind, name: &str, is_head: bool) -> RefLabel {
        RefLabel {
            kind,
            name: name.into(),
            merged_remote: None,
            is_head,
        }
    }

    #[test]
    fn a_commit_reads_as_a_sentence() {
        freekraken_i18n::set_locale("es");
        assert_eq!(
            row_label(&commit(1), &[], NOW),
            "Commit abababa: Arregla el login. Ana Prueba, 3 h."
        );
        assert_eq!(
            row_label(&commit(2), &[], NOW),
            "Merge abababa: Arregla el login. Ana Prueba, 3 h."
        );
    }

    #[test]
    fn co_authors_are_named_once() {
        freekraken_i18n::set_locale("es");
        let GraphItem::Commit(mut info) = commit(1) else {
            unreachable!()
        };
        info.co_authors = vec![
            freekraken_git::Person::new("Luis", "luis@example.com"),
            // El autor repetido como co-autor no se cuenta.
            freekraken_git::Person::new("Ana", "ANA@example.com"),
        ];
        assert_eq!(
            row_label(&GraphItem::Commit(info), &[], NOW),
            "Commit abababa: Arregla el login. Ana Prueba, 3 h. Con Luis."
        );
    }

    #[test]
    fn references_are_named_with_their_kind() {
        freekraken_i18n::set_locale("es");
        let labels = [
            label(RefKind::LocalBranch, "main", true),
            label(RefKind::RemoteBranch, "origin/main", false),
            label(RefKind::Tag, "v1.0", false),
        ];
        assert_eq!(
            row_label(&commit(1), &labels, NOW),
            "Commit abababa: Arregla el login. Ana Prueba, 3 h. \
             Referencias: rama actual main, rama remota origin/main, etiqueta v1.0."
        );
    }

    #[test]
    fn wip_and_stash_rows() {
        freekraken_i18n::set_locale("es");
        let wip = GraphItem::Wip(StatusSummary::default());
        assert_eq!(row_label(&wip, &[], NOW), "Cambios sin commitear: 0");
        let stash = GraphItem::Stash(Stash {
            index: 0,
            message: "WIP en main".into(),
            oid: Oid::from_bytes(&[2; 20]).unwrap(),
            base: Oid::from_bytes(&[1; 20]).unwrap(),
            time: NOW - 5 * 60,
        });
        assert_eq!(row_label(&stash, &[], NOW), "Stash: WIP en main, 5 min.");
        assert_eq!(list_label(3), "Grafo de commits, 3 filas");
        freekraken_i18n::set_locale("en");
        assert_eq!(list_label(1), "Commit graph, 1 row");
    }
}

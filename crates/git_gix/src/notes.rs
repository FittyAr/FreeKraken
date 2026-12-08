//! Refs de prefetch y de notes (GRAPH-22): las primeras las deja
//! `git maintenance` en `refs/prefetch/remotes/<remoto>/<rama>`; las
//! segundas guardan en `refs/notes/<nombre>` un árbol con una nota por
//! commit, con el SHA del commit como nombre (repartido en carpetas de dos
//! caracteres cuando hay muchas).

use freekraken_git::{CommitNote, ExtraRefs, NotesRef, Oid, RemoteBranch};
use gix::bstr::ByteSlice as _;

use crate::to_oid;

/// Lee las refs de prefetch y de notes. Lo que no se pueda leer se salta:
/// son un añadido y no deben impedir abrir el repo.
pub(crate) fn read_extra(repo: &gix::Repository) -> ExtraRefs {
    let Ok(platform) = repo.references() else {
        return ExtraRefs::default();
    };
    let mut extra = ExtraRefs::default();
    if let Ok(iter) = platform.prefixed("refs/prefetch/remotes/") {
        for mut reference in iter.flatten() {
            let Ok(target) = reference.peel_to_id() else {
                continue;
            };
            let full = reference.name().as_bstr().to_str_lossy().into_owned();
            let Some((remote, name)) = full
                .strip_prefix("refs/prefetch/remotes/")
                .and_then(|rest| rest.split_once('/'))
            else {
                continue;
            };
            extra.prefetch.push(RemoteBranch {
                remote: remote.to_owned(),
                name: name.to_owned(),
                target: to_oid(target),
            });
        }
    }
    if let Ok(iter) = platform.prefixed("refs/notes/") {
        for mut reference in iter.flatten() {
            let full = reference.name().as_bstr().to_str_lossy().into_owned();
            let Some(name) = full.strip_prefix("refs/notes/").map(str::to_owned) else {
                continue;
            };
            let Ok(commit) = reference.peel_to_commit() else {
                continue;
            };
            let Ok(tree) = commit.tree() else {
                continue;
            };
            extra.notes.push(NotesRef {
                name,
                annotated: annotated_commits(&tree),
            });
        }
    }
    extra
}

/// Commits con nota en el árbol de una ref de notes.
fn annotated_commits(tree: &gix::Tree<'_>) -> Vec<Oid> {
    let mut recorder = gix::traverse::tree::Recorder::default();
    if tree.traverse().breadthfirst(&mut recorder).is_err() {
        return Vec::new();
    }
    let mut annotated: Vec<Oid> = recorder
        .records
        .iter()
        .filter(|entry| entry.mode.is_blob())
        .filter_map(|entry| {
            let hex: String = entry
                .filepath
                .to_str_lossy()
                .chars()
                .filter(|c| *c != '/')
                .collect();
            hex.parse::<Oid>().ok()
        })
        .collect();
    annotated.sort();
    annotated.dedup();
    annotated
}

/// Notas del commit `oid` en cada ref de notes.
pub(crate) fn notes_of(repo: &gix::Repository, oid: Oid) -> Vec<CommitNote> {
    let Ok(platform) = repo.references() else {
        return Vec::new();
    };
    let Ok(iter) = platform.prefixed("refs/notes/") else {
        return Vec::new();
    };
    let hex = oid.to_string();
    let mut notes = Vec::new();
    for mut reference in iter.flatten() {
        let full = reference.name().as_bstr().to_str_lossy().into_owned();
        let Some(name) = full.strip_prefix("refs/notes/").map(str::to_owned) else {
            continue;
        };
        let Ok(commit) = reference.peel_to_commit() else {
            continue;
        };
        let Ok(tree) = commit.tree() else {
            continue;
        };
        if let Some(text) = note_text(&tree, &hex) {
            notes.push(CommitNote {
                notes_ref: name,
                text,
            });
        }
    }
    notes
}

/// Texto de la nota de `hex`, con o sin carpetas de reparto (`ab/cdef…`).
fn note_text(tree: &gix::Tree<'_>, hex: &str) -> Option<String> {
    (0..=3).find_map(|depth| {
        let mut path = String::with_capacity(hex.len() + depth);
        for level in 0..depth {
            path.push_str(&hex[level * 2..level * 2 + 2]);
            path.push('/');
        }
        path.push_str(&hex[depth * 2..]);
        let entry = tree.lookup_entry_by_path(&path).ok()??;
        let blob = entry.object().ok()?;
        Some(blob.data.to_str_lossy().trim_end().to_owned())
    })
}

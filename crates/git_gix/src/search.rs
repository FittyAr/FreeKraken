//! Términos «profundos» de la búsqueda del grafo: mensaje completo y
//! archivos cambiados (GRAPH-21).

use std::sync::atomic::{AtomicBool, Ordering};

use freekraken_git::{DeepQuery, GitError, Oid, Result};
use gix::bstr::ByteSlice as _;

use crate::{find_commit, tree_changes};

/// De `oids`, los que cumplen `query`, en el mismo orden.
pub(crate) fn search_commits(
    repo: &gix::Repository,
    oids: &[Oid],
    query: &DeepQuery,
    cancel: &AtomicBool,
) -> Result<Vec<Oid>> {
    if query.is_empty() {
        return Ok(oids.to_vec());
    }
    let mut found = Vec::new();
    for (ix, &oid) in oids.iter().enumerate() {
        if ix % 64 == 0 && cancel.load(Ordering::Relaxed) {
            return Err(GitError::Cancelled);
        }
        // Un commit que no está (un clon parcial) no coincide.
        let Ok(commit) = find_commit(repo, oid) else {
            continue;
        };
        if !query.messages.is_empty() {
            let message = commit.message_raw_sloppy().to_str_lossy();
            if !query.message_matches(&message) {
                continue;
            }
        }
        if !query.files.is_empty() {
            let Ok(changes) = tree_changes(repo, &commit) else {
                continue;
            };
            let paths: Vec<String> = changes
                .iter()
                .map(|c| c.location().to_str_lossy().into_owned())
                .collect();
            if !query.files_match(&paths) {
                continue;
            }
        }
        found.push(oid);
    }
    Ok(found)
}

/// Correo de `user.email` (o del committer que git usaría).
pub(crate) fn user_email(repo: &gix::Repository) -> Option<String> {
    // `committer()` exige nombre y correo; para «@me» basta el correo.
    let email = if let Some(Ok(me)) = repo.committer() {
        me.email.to_str_lossy().into_owned()
    } else {
        let config = repo.config_snapshot();
        config
            .string("committer.email")
            .or_else(|| config.string("user.email"))?
            .to_str_lossy()
            .into_owned()
    };
    let email = email.trim().to_owned();
    (!email.is_empty()).then_some(email)
}

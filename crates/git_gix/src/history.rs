//! Historial de un archivo siguiendo renombres, y blame con gix-blame.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use freekraken_git::{Blame, BlameHunk, FileRevision, FileStatus, GitError, Result};

use crate::{MAX_TEXT_BYTES, be, commit_info, path_of, to_oid};

/// Blob de `path` en `tree`, o `None` si no existe o no es un archivo.
fn entry_id(tree: &gix::Tree<'_>, path: &Path) -> Result<Option<gix::ObjectId>> {
    let entry = tree.lookup_entry_by_path(path).map_err(be)?;
    Ok(entry.filter(|e| !e.mode().is_tree()).map(|e| e.object_id()))
}

fn commit_tree(repo: &gix::Repository, id: gix::ObjectId) -> Result<gix::Tree<'_>> {
    repo.find_commit(id).map_err(be)?.tree().map_err(be)
}

/// Ruta anterior de `path` si `commit` lo renombró respecto a `parent`.
fn renamed_from(
    repo: &gix::Repository,
    parent: &gix::Tree<'_>,
    tree: &gix::Tree<'_>,
    path: &Path,
) -> Result<Option<PathBuf>> {
    use gix::object::tree::diff::ChangeDetached as C;
    let changes = repo
        .diff_tree_to_tree(Some(parent), Some(tree), None)
        .map_err(be)?;
    Ok(changes.into_iter().find_map(|change| match change {
        C::Rewrite {
            source_location,
            location,
            copy: false,
            ..
        } if path_of(location.as_ref()) == path => Some(path_of(source_location.as_ref())),
        _ => None,
    }))
}

pub(crate) fn file_history(
    repo: &gix::Repository,
    start: gix::ObjectId,
    path: &Path,
    cancel: &AtomicBool,
) -> Result<Vec<FileRevision>> {
    let walk = repo
        .rev_walk([start])
        .sorting(gix::revision::walk::Sorting::TopoOrder)
        .all()
        .map_err(be)?;
    let mut tracked = path.to_path_buf();
    let mut out = Vec::new();
    for (n, info) in walk.enumerate() {
        if n % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return Err(GitError::Cancelled);
        }
        let info = info.map_err(be)?;
        let commit = info.object().map_err(be)?;
        let tree = commit.tree().map_err(be)?;
        let entry = entry_id(&tree, &tracked)?;
        let parents: Vec<gix::ObjectId> = info.parent_ids().map(gix::Id::detach).collect();
        let mut parent_trees = Vec::with_capacity(parents.len());
        let mut parent_entries = Vec::with_capacity(parents.len());
        for parent in &parents {
            let parent_tree = commit_tree(repo, *parent)?;
            parent_entries.push(entry_id(&parent_tree, &tracked)?);
            parent_trees.push(parent_tree);
        }
        // Igual que en algún padre (o inexistente en todos): no lo cambió.
        let first_parent = parent_entries.first().copied().flatten();
        if parent_entries.contains(&entry) || (parents.is_empty() && entry.is_none()) {
            continue;
        }
        let status = match (first_parent, entry) {
            (Some(_), Some(_)) => FileStatus::Modified,
            (Some(_), None) => FileStatus::Deleted,
            (None, Some(_)) => FileStatus::Added,
            (None, None) => continue,
        };
        let revision_path = tracked.clone();
        let status = if status == FileStatus::Added
            && let Some(parent_tree) = parent_trees.first()
            && let Some(old) = renamed_from(repo, parent_tree, &tree, &tracked)?
        {
            tracked = old;
            FileStatus::Renamed
        } else {
            status
        };
        out.push(FileRevision {
            commit: commit_info(&commit)?,
            path: revision_path,
            status,
        });
    }
    Ok(out)
}

pub(crate) fn blame(repo: &gix::Repository, commit: gix::ObjectId, path: &Path) -> Result<Blame> {
    let tree = commit_tree(repo, commit)?;
    let id = entry_id(&tree, path)?
        .ok_or_else(|| GitError::ObjectNotFound(path.display().to_string()))?;
    let size = repo.find_header(id).map_err(be)?.size();
    if size > MAX_TEXT_BYTES {
        return Err(GitError::TooLarge(size));
    }
    let location =
        gix::path::to_unix_separators_on_windows(gix::path::into_bstr(path).map_err(be)?);
    let outcome = repo
        .blame_file(
            location.as_ref(),
            commit,
            gix::repository::blame_file::Options::default(),
        )
        .map_err(be)?;

    // Un archivo en ANSI (u otra codificación heredada) se lee como tal.
    let lines = freekraken_git::decode_sides(&[], &outcome.blob)
        .new
        .lines()
        .map(str::to_owned)
        .collect();
    let mut seen = HashSet::new();
    let mut commits = Vec::new();
    let hunks = outcome
        .entries
        .iter()
        .map(|entry| {
            if seen.insert(entry.commit_id) {
                let commit = repo.find_commit(entry.commit_id).map_err(be)?;
                commits.push(commit_info(&commit)?);
            }
            Ok(BlameHunk {
                start: entry.start_in_blamed_file + 1,
                len: entry.len.get(),
                commit: to_oid(entry.commit_id),
                source_path: entry
                    .source_file_name
                    .as_ref()
                    .map(|name| path_of(name.as_ref())),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    commits.sort_by_key(|c| std::cmp::Reverse(c.committer.time));
    Ok(Blame {
        path: path.to_path_buf(),
        lines,
        hunks,
        commits,
    })
}

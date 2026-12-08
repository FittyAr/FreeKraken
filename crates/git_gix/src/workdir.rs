//! Comparación de un commit con el árbol de trabajo (`git diff <commit>`).
//!
//! gitoxide calcula el status con el árbol del commit en lugar del de HEAD:
//! los cambios árbol → índice y los de índice → árbol de trabajo dan la
//! lista de rutas que pueden diferir. Para cada una se compara el blob del commit con
//! lo que hay en disco (o en el índice, si el archivo en disco coincide con
//! él). No se buscan renombres, igual que `git diff` sin `-M`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use freekraken_git::{FileChange, FileDiff, FileStatus, GitError, Oid, Result};

use crate::worktree::worktree_side;
use crate::{Side, TextHunks, be, find_commit, load_side, path_of, to_oid};

/// Lado nuevo de una ruta que puede diferir.
enum NewSide {
    /// El archivo en disco coincide con el índice: basta con su blob.
    Index(Option<gix::ObjectId>),
    /// El archivo en disco difiere del índice: hay que leerlo.
    Worktree,
}

/// Rutas que pueden diferir entre el commit y el árbol de trabajo.
fn candidates(repo: &gix::Repository, tree: gix::ObjectId) -> Result<BTreeMap<PathBuf, NewSide>> {
    let mut out = BTreeMap::new();
    if repo.workdir().is_none() {
        return Err(GitError::Backend(
            "un repo bare no tiene árbol de trabajo".into(),
        ));
    }
    let iter = repo
        .status(gix::progress::Discard)
        .map_err(be)?
        .head_tree(tree)
        .tree_index_track_renames(gix::status::tree_index::TrackRenames::Disabled)
        .index_worktree_rewrites(None)
        .untracked_files(gix::status::UntrackedFiles::None)
        .into_iter(Vec::new())
        .map_err(be)?;
    for item in iter {
        match item.map_err(be)? {
            gix::status::Item::TreeIndex(change) => {
                use gix::diff::index::ChangeRef as C;
                let (location, id) = match &change {
                    C::Addition { location, id, .. } | C::Modification { location, id, .. } => {
                        (location, Some(id.clone().into_owned()))
                    }
                    C::Deletion { location, .. } => (location, None),
                    C::Rewrite { location, id, .. } => (location, Some(id.clone().into_owned())),
                };
                out.entry(path_of(location.as_ref()))
                    .or_insert(NewSide::Index(id));
            }
            gix::status::Item::IndexWorktree(item) => {
                if item.summary().is_some() {
                    out.insert(path_of(item.rela_path()), NewSide::Worktree);
                }
            }
        }
    }
    Ok(out)
}

/// Un archivo que cambia del commit al árbol de trabajo.
struct Change {
    path: PathBuf,
    status: FileStatus,
    old_id: Option<gix::ObjectId>,
    old: Side,
    new: Side,
    /// Blob del lado nuevo cuando está en el índice.
    new_id: Option<gix::ObjectId>,
}

fn tree_of(repo: &gix::Repository, base: Oid) -> Result<gix::Tree<'_>> {
    find_commit(repo, base)?.tree().map_err(be)
}

fn blob_in(tree: &gix::Tree<'_>, path: &Path) -> Result<Option<gix::ObjectId>> {
    let entry = tree.lookup_entry_by_path(path).map_err(be)?;
    Ok(entry.filter(|e| !e.mode().is_tree()).map(|e| e.object_id()))
}

/// Compara la ruta `path` del commit con el árbol de trabajo. `None` si no
/// hay diferencia (un cambio en el índice que el disco deshace, por ejemplo).
fn change_at(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    path: &Path,
    new_side: &NewSide,
) -> Result<Option<Change>> {
    let old_id = blob_in(tree, path)?;
    let (new, new_id) = match new_side {
        NewSide::Index(id) => {
            if *id == old_id {
                return Ok(None);
            }
            (load_side(repo, *id, false)?, *id)
        }
        NewSide::Worktree => {
            let new = worktree_side(repo, path)?;
            if let (Some(old_id), Side::Data(data)) = (old_id, &new) {
                let hash =
                    gix::objs::compute_hash(repo.object_hash(), gix::object::Kind::Blob, data)
                        .map_err(be)?;
                if hash == old_id {
                    return Ok(None);
                }
            }
            (new, None)
        }
    };
    let status = match (old_id, &new) {
        (None, Side::Missing) => return Ok(None),
        (None, _) => FileStatus::Added,
        (Some(_), Side::Missing) => FileStatus::Deleted,
        (Some(_), _) => FileStatus::Modified,
    };
    Ok(Some(Change {
        path: path.to_path_buf(),
        status,
        old_id,
        old: load_side(repo, old_id, false)?,
        new,
        new_id,
    }))
}

/// Archivos que cambian de `base` al árbol de trabajo.
pub(crate) fn compare(repo: &gix::Repository, base: Oid) -> Result<Vec<FileChange>> {
    let tree = tree_of(repo, base)?;
    let mut files = Vec::new();
    for (path, new_side) in candidates(repo, tree.id)? {
        let Some(change) = change_at(repo, &tree, &path, &new_side)? else {
            continue;
        };
        let binary = change.old.is_binary()
            || change.new.is_binary()
            || change.old.too_large()
            || change.new.too_large();
        let (additions, deletions) = if binary {
            (0, 0)
        } else {
            freekraken_git::count_changes(&change.old.text(), &change.new.text())
        };
        files.push(FileChange {
            path: change.path,
            old_path: None,
            status: change.status,
            additions,
            deletions,
            binary,
        });
    }
    Ok(files)
}

/// Diff de `path` entre `base` y el árbol de trabajo.
pub(crate) fn file_diff(
    repo: &gix::Repository,
    base: Oid,
    path: &Path,
    context: u32,
) -> Result<FileDiff> {
    let tree = tree_of(repo, base)?;
    let not_found = || GitError::ObjectNotFound(path.display().to_string());
    let new_side = candidates(repo, tree.id)?
        .remove(path)
        .ok_or_else(not_found)?;
    let change = change_at(repo, &tree, path, &new_side)?.ok_or_else(not_found)?;
    let too_large = change.old.too_large() || change.new.too_large();
    let binary = !too_large && (change.old.is_binary() || change.new.is_binary());
    let text = if binary || too_large {
        TextHunks::EMPTY
    } else {
        TextHunks::new(&change.old, &change.new, context)
    };
    Ok(FileDiff {
        submodule: false,
        encoding: text.encoding,
        crlf: text.crlf,
        path: change.path,
        old_path: None,
        status: change.status,
        binary,
        too_large,
        old_size: change.old.size(),
        new_size: change.new.size(),
        old_blob: change.old_id.map(to_oid),
        new_blob: change.new_id.map(to_oid),
        hunks: text.hunks,
    })
}

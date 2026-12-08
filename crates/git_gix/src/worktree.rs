//! Estado del árbol de trabajo por archivo y diffs del WIP.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use freekraken_git::{FileDiff, FileStatus, GitError, Result, WipFile, WipSide, WorkingStatus};
use gix::bstr::{BStr, BString};

use crate::{MAX_TEXT_BYTES, Side, TextHunks, be, load_side, path_of, to_oid};

/// Archivos preparados y sin preparar, como `git status`.
pub(crate) fn working_status(repo: &gix::Repository, cancel: &AtomicBool) -> Result<WorkingStatus> {
    use gix::status::index_worktree::iter::Summary;

    let mut status = WorkingStatus::default();
    if repo.workdir().is_none() {
        return Ok(status);
    }
    let iter = repo
        .status(gix::progress::Discard)
        .map_err(be)?
        .untracked_files(gix::status::UntrackedFiles::Files)
        .into_iter(Vec::new())
        .map_err(be)?;
    for (n, item) in iter.enumerate() {
        if n % 512 == 0 && cancel.load(Ordering::Relaxed) {
            return Err(GitError::Cancelled);
        }
        match item.map_err(be)? {
            gix::status::Item::TreeIndex(change) => status.staged.push(staged_file(&change)),
            gix::status::Item::IndexWorktree(item) => {
                let kind = match item.summary() {
                    Some(Summary::Added) => FileStatus::Untracked,
                    Some(Summary::Removed) => FileStatus::Deleted,
                    Some(Summary::Conflict) => FileStatus::Conflicted,
                    Some(Summary::TypeChange) => FileStatus::TypeChange,
                    Some(
                        Summary::Modified
                        | Summary::Renamed
                        | Summary::Copied
                        | Summary::IntentToAdd,
                    ) => FileStatus::Modified,
                    None => continue,
                };
                let path = path_of(item.rela_path());
                // Un conflicto aparece una vez por etapa del índice.
                if kind == FileStatus::Conflicted && status.unstaged.iter().any(|f| f.path == path)
                {
                    continue;
                }
                status.unstaged.push(WipFile {
                    path,
                    old_path: None,
                    status: kind,
                });
            }
        }
    }
    // Los conflictos no están preparados aunque difieran de HEAD.
    let conflicted: Vec<PathBuf> = status
        .unstaged
        .iter()
        .filter(|f| f.status == FileStatus::Conflicted)
        .map(|f| f.path.clone())
        .collect();
    status.staged.retain(|f| !conflicted.contains(&f.path));
    status.staged.sort_by(|a, b| a.path.cmp(&b.path));
    status.unstaged.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(status)
}

fn staged_file(change: &gix::diff::index::Change) -> WipFile {
    use gix::diff::index::ChangeRef as C;
    match change {
        C::Addition { location, .. } => WipFile {
            path: path_of(location.as_ref()),
            old_path: None,
            status: FileStatus::Added,
        },
        C::Deletion { location, .. } => WipFile {
            path: path_of(location.as_ref()),
            old_path: None,
            status: FileStatus::Deleted,
        },
        C::Modification {
            location,
            previous_entry_mode,
            entry_mode,
            ..
        } => WipFile {
            path: path_of(location.as_ref()),
            old_path: None,
            status: if previous_entry_mode.to_tree_entry_mode().map(|m| m.kind())
                == entry_mode.to_tree_entry_mode().map(|m| m.kind())
            {
                FileStatus::Modified
            } else {
                FileStatus::TypeChange
            },
        },
        C::Rewrite {
            source_location,
            location,
            copy,
            ..
        } => WipFile {
            path: path_of(location.as_ref()),
            old_path: Some(path_of(source_location.as_ref())),
            status: if *copy {
                FileStatus::Copied
            } else {
                FileStatus::Renamed
            },
        },
    }
}

fn to_bstring(path: &Path) -> Result<BString> {
    let path = gix::path::into_bstr(path).map_err(be)?;
    Ok(gix::path::to_unix_separators_on_windows(path).into_owned())
}

/// Blob de `path` en el árbol de HEAD.
fn head_blob(repo: &gix::Repository, path: &Path) -> Result<Option<gix::ObjectId>> {
    let Ok(tree) = repo.head_tree() else {
        // Repo sin commits: nada en HEAD.
        return Ok(None);
    };
    let entry = tree.lookup_entry_by_path(path).map_err(be)?;
    Ok(entry.filter(|e| !e.mode().is_tree()).map(|e| e.object_id()))
}

/// Blob de `path` en la etapa 0 del índice.
fn index_blob(repo: &gix::Repository, path: &BStr) -> Result<Option<gix::ObjectId>> {
    let index = repo.index_or_empty().map_err(be)?;
    Ok(index
        .entry_by_path_and_stage(path, gix::index::entry::Stage::Unconflicted)
        .map(|e| e.id))
}

/// Si el índice tiene etapas de conflicto para `path`.
fn is_conflicted(repo: &gix::Repository, path: &BStr) -> Result<bool> {
    let index = repo.index_or_empty().map_err(be)?;
    Ok(index
        .entry_by_path(path)
        .is_some_and(|e| e.stage_raw() != 0))
}

/// Diff de un submódulo del WIP (DIFF-11): el commit registrado antes y
/// después. En lo preparado, HEAD contra el índice; en lo no preparado, el
/// índice contra el commit que el submódulo tiene sacado en disco. `None` si
/// `path` no es un submódulo en ninguno de los dos lados.
fn submodule_wip_diff(
    repo: &gix::Repository,
    path: &Path,
    rela: &BStr,
    side: WipSide,
) -> Result<Option<FileDiff>> {
    let in_head = head_gitlink(repo, path)?;
    let in_index = index_gitlink(repo, rela)?;
    let (old_id, new_id) = match side {
        WipSide::Staged => (in_head, in_index),
        WipSide::Unstaged => (in_index, checked_out_gitlink(repo, path)),
    };
    // Basta con que el submódulo esté registrado en el lado viejo: si se
    // borró la carpeta, el nuevo no tiene commit.
    let registered = match side {
        WipSide::Staged => in_head.is_some() || in_index.is_some(),
        WipSide::Unstaged => in_index.is_some(),
    };
    if !registered {
        return Ok(None);
    }
    let status = match (old_id, new_id) {
        (Some(_), Some(_)) => FileStatus::Modified,
        (None, Some(_)) => FileStatus::Added,
        (Some(_), None) => FileStatus::Deleted,
        (None, None) => return Err(GitError::ObjectNotFound(path.display().to_string())),
    };
    Ok(Some(FileDiff {
        submodule: true,
        encoding: None,
        crlf: false,
        path: path.to_path_buf(),
        old_path: None,
        status,
        binary: false,
        too_large: false,
        old_size: 0,
        new_size: 0,
        old_blob: old_id.map(to_oid),
        new_blob: new_id.map(to_oid),
        hunks: Vec::new(),
    }))
}

/// Commit al que apunta el submódulo `path` en el árbol de HEAD.
fn head_gitlink(repo: &gix::Repository, path: &Path) -> Result<Option<gix::ObjectId>> {
    let Ok(tree) = repo.head_tree() else {
        return Ok(None);
    };
    let entry = tree.lookup_entry_by_path(path).map_err(be)?;
    Ok(entry
        .filter(|e| e.mode().is_commit())
        .map(|e| e.object_id()))
}

/// Commit al que apunta el submódulo `path` en la etapa 0 del índice.
fn index_gitlink(repo: &gix::Repository, path: &BStr) -> Result<Option<gix::ObjectId>> {
    let index = repo.index_or_empty().map_err(be)?;
    Ok(index
        .entry_by_path_and_stage(path, gix::index::entry::Stage::Unconflicted)
        .filter(|e| e.mode == gix::index::entry::Mode::COMMIT)
        .map(|e| e.id))
}

/// Commit que el submódulo `path` tiene sacado en disco (`None` si no está
/// inicializado o su carpeta no existe).
fn checked_out_gitlink(repo: &gix::Repository, path: &Path) -> Option<gix::ObjectId> {
    let dir = repo.workdir()?.join(path);
    if !dir.join(".git").exists() {
        return None;
    }
    let sub = gix::open(&dir).ok()?;
    sub.head_id().ok().map(gix::Id::detach)
}

/// Contenido del archivo en el árbol de trabajo.
pub(crate) fn worktree_side(repo: &gix::Repository, path: &Path) -> Result<Side> {
    let Some(workdir) = repo.workdir() else {
        return Ok(Side::Missing);
    };
    let full = workdir.join(path);
    let meta = match std::fs::symlink_metadata(&full) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Side::Missing),
        Err(err) => return Err(err.into()),
    };
    if meta.is_dir() {
        return Ok(Side::Other);
    }
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(&full)?;
        return Ok(Side::Data(
            gix::path::into_bstr(target)
                .map_err(be)?
                .into_owned()
                .into(),
        ));
    }
    if meta.len() > MAX_TEXT_BYTES {
        return Ok(Side::TooLarge(meta.len()));
    }
    Ok(Side::Data(std::fs::read(full)?))
}

/// Diff de un archivo del WIP.
pub(crate) fn wip_file_diff(
    repo: &gix::Repository,
    path: &Path,
    side: WipSide,
    context: u32,
) -> Result<FileDiff> {
    let rela = to_bstring(path)?;
    if let Some(diff) = submodule_wip_diff(repo, path, rela.as_ref(), side)? {
        return Ok(diff);
    }
    let (old_id, new_id, old, new, status) = match side {
        WipSide::Staged => {
            let old_id = head_blob(repo, path)?;
            let new_id = index_blob(repo, rela.as_ref())?;
            let status = match (old_id, new_id) {
                (Some(_), Some(_)) => FileStatus::Modified,
                (None, Some(_)) => FileStatus::Added,
                (Some(_), None) => FileStatus::Deleted,
                (None, None) => return Err(GitError::ObjectNotFound(path.display().to_string())),
            };
            (
                old_id,
                new_id,
                load_side(repo, old_id, false)?,
                load_side(repo, new_id, false)?,
                status,
            )
        }
        WipSide::Unstaged => {
            let conflicted = is_conflicted(repo, rela.as_ref())?;
            // En un conflicto se compara con HEAD («nuestra» versión).
            let old_id = if conflicted {
                head_blob(repo, path)?
            } else {
                index_blob(repo, rela.as_ref())?
            };
            let new = worktree_side(repo, path)?;
            let status = match (old_id, &new) {
                _ if conflicted => FileStatus::Conflicted,
                (None, Side::Missing) => {
                    return Err(GitError::ObjectNotFound(path.display().to_string()));
                }
                (None, _) => FileStatus::Untracked,
                (Some(_), Side::Missing) => FileStatus::Deleted,
                (Some(_), _) => FileStatus::Modified,
            };
            (old_id, None, load_side(repo, old_id, false)?, new, status)
        }
    };
    let too_large = old.too_large() || new.too_large();
    let binary = !too_large && (old.is_binary() || new.is_binary());
    let text = if binary || too_large {
        TextHunks::EMPTY
    } else {
        TextHunks::new(&old, &new, context)
    };
    Ok(FileDiff {
        submodule: false,
        encoding: text.encoding,
        crlf: text.crlf,
        path: path.to_path_buf(),
        old_path: None,
        status,
        binary,
        too_large,
        old_size: old.size(),
        new_size: new.size(),
        old_blob: old_id.map(to_oid),
        new_blob: new_id.map(to_oid),
        hunks: text.hunks,
    })
}

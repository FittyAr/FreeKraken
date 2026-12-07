//! Repartir lo preparado en varios commits.
//!
//! Cada commit se arma en un índice temporal (`GIT_INDEX_FILE`) que parte de
//! `HEAD` y recibe, de los archivos de su grupo, la versión preparada del
//! índice real. Así el árbol de trabajo y los cambios sin preparar no se
//! tocan, y los hooks y la firma de `git commit` siguen funcionando. Al
//! terminar, el índice real coincide con el último commit en esos archivos:
//! ya no queda nada preparado.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use freekraken_git::{GitError, Oid, Result};

use crate::{CommitOptions, GitCli};

/// Un commit de la división: su mensaje y sus archivos (relativos a la raíz
/// del repo).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitGroup {
    pub message: String,
    pub paths: Vec<PathBuf>,
}

/// Por qué no se puede aplicar una división.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupsError {
    Empty,
    MissingMessage,
    NoFiles,
    NotStaged(String),
    Repeated(String),
    Missing(String),
}

impl std::fmt::Display for GroupsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "no hay commits en la propuesta"),
            Self::MissingMessage => write!(f, "un commit no tiene mensaje"),
            Self::NoFiles => write!(f, "un commit no tiene archivos"),
            Self::NotStaged(path) => write!(f, "{path} no está preparado"),
            Self::Repeated(path) => write!(f, "{path} aparece en más de un commit"),
            Self::Missing(path) => {
                write!(f, "{path} está preparado pero no aparece en ningún commit")
            }
        }
    }
}

impl std::error::Error for GroupsError {}

/// Comprueba que `groups` reparta exactamente los archivos de `staged`:
/// cada uno en un solo commit y ninguno de más.
pub fn check_groups(
    groups: &[CommitGroup],
    staged: &[PathBuf],
) -> std::result::Result<(), GroupsError> {
    if groups.is_empty() {
        return Err(GroupsError::Empty);
    }
    let staged: BTreeSet<&Path> = staged.iter().map(PathBuf::as_path).collect();
    let mut seen = BTreeSet::new();
    for group in groups {
        if group.message.trim().is_empty() {
            return Err(GroupsError::MissingMessage);
        }
        if group.paths.is_empty() {
            return Err(GroupsError::NoFiles);
        }
        for path in &group.paths {
            let name = || path.display().to_string();
            if !staged.contains(path.as_path()) {
                return Err(GroupsError::NotStaged(name()));
            }
            if !seen.insert(path.as_path()) {
                return Err(GroupsError::Repeated(name()));
            }
        }
    }
    match staged.iter().find(|path| !seen.contains(*path)) {
        Some(path) => Err(GroupsError::Missing(path.display().to_string())),
        None => Ok(()),
    }
}

impl GitCli {
    /// Archivos preparados, relativos a la raíz. Un renombrado aparece como
    /// el archivo borrado y el nuevo, para poder repartirlos.
    pub fn staged_paths(&self) -> Result<Vec<PathBuf>> {
        let out = self.run(
            &["diff", "--cached", "--name-only", "--no-renames", "-z"],
            None,
        )?;
        Ok(out
            .stdout
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .collect())
    }

    /// Crea un commit por grupo, en orden, con la versión preparada de sus
    /// archivos. Devuelve los commits creados.
    pub fn commit_staged_in_groups(
        &self,
        groups: &[CommitGroup],
        options: &CommitOptions,
    ) -> Result<Vec<Oid>> {
        let staged = self.staged_paths()?;
        check_groups(groups, &staged).map_err(|err| GitError::Backend(err.to_string()))?;
        let git_dir = self
            .run(&["rev-parse", "--absolute-git-dir"], None)?
            .stdout
            .trim()
            .to_owned();
        let index = PathBuf::from(git_dir).join("freekraken-compose-index");
        let result = self.commit_groups_with(&index, groups, options);
        let _ = std::fs::remove_file(&index);
        result
    }

    fn commit_groups_with(
        &self,
        index: &Path,
        groups: &[CommitGroup],
        options: &CommitOptions,
    ) -> Result<Vec<Oid>> {
        let temp = self.clone().with_env("GIT_INDEX_FILE", index);
        let mut created = Vec::with_capacity(groups.len());
        for group in groups {
            let _ = std::fs::remove_file(index);
            if self.head().is_some() {
                temp.run(&["read-tree", "HEAD"], None)?;
            } else {
                temp.run(&["read-tree", "--empty"], None)?;
            }
            let mut ls = vec!["ls-files", "--stage", "-z", "--"];
            let names: Vec<String> = group
                .paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            ls.extend(names.iter().map(String::as_str));
            // Entradas del índice real: modo, objeto y ruta.
            let entries = self.run(&ls, None)?.stdout;
            let present: BTreeSet<&str> = entries
                .split('\0')
                .filter_map(|entry| entry.split_once('\t').map(|(_, path)| path))
                .collect();
            if !entries.is_empty() {
                temp.run(
                    &["update-index", "-z", "--index-info"],
                    Some(entries.as_bytes()),
                )?;
            }
            // Lo que el índice real ya no tiene es un borrado preparado.
            let removed: Vec<&str> = names
                .iter()
                .map(String::as_str)
                .filter(|name| !present.contains(name))
                .collect();
            if !removed.is_empty() {
                let mut rm = vec!["rm", "--cached", "--quiet", "--ignore-unmatch", "--"];
                rm.extend(removed);
                temp.run(&rm, None)?;
            }
            let (oid, _) = temp.commit(&CommitOptions {
                message: group.message.clone(),
                amend: false,
                ..options.clone()
            })?;
            created.push(oid);
        }
        Ok(created)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn group(message: &str, paths: &[&str]) -> CommitGroup {
        CommitGroup {
            message: message.to_owned(),
            paths: paths.iter().map(PathBuf::from).collect(),
        }
    }

    #[test]
    fn groups_must_cover_every_staged_file_once() {
        let staged: Vec<PathBuf> = ["a.txt", "b.txt"].iter().map(PathBuf::from).collect();
        assert_eq!(check_groups(&[], &staged), Err(GroupsError::Empty));
        assert_eq!(
            check_groups(&[group("A", &["a.txt"])], &staged),
            Err(GroupsError::Missing("b.txt".into()))
        );
        assert_eq!(
            check_groups(
                &[group("A", &["a.txt", "b.txt"]), group("B", &["b.txt"])],
                &staged
            ),
            Err(GroupsError::Repeated("b.txt".into()))
        );
        assert_eq!(
            check_groups(&[group("A", &["a.txt", "b.txt", "c.txt"])], &staged),
            Err(GroupsError::NotStaged("c.txt".into()))
        );
        assert_eq!(
            check_groups(&[group(" ", &["a.txt", "b.txt"])], &staged),
            Err(GroupsError::MissingMessage)
        );
        assert_eq!(
            check_groups(&[group("A", &["a.txt", "b.txt"]), group("B", &[])], &staged),
            Err(GroupsError::NoFiles)
        );
        assert_eq!(
            check_groups(&[group("A", &["b.txt"]), group("B", &["a.txt"])], &staged),
            Ok(())
        );
    }
}

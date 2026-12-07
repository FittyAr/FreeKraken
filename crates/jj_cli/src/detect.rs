//! Detección de workspaces jj sin ejecutar `jj`.

use std::path::{Path, PathBuf};

/// Un workspace jj encontrado en disco.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JjWorkspace {
    /// Carpeta que contiene `.jj`.
    pub root: PathBuf,
    /// Hay un `.git` en la misma carpeta: Git y jj comparten el repo.
    pub colocated: bool,
}

/// Busca el workspace jj que contiene `path`, subiendo por sus carpetas.
///
/// Un `.jj` válido tiene la carpeta `repo` (o el archivo `repo` que apunta
/// al repo compartido en los workspaces secundarios); así no se confunde con
/// una carpeta cualquiera llamada `.jj`.
pub fn find_workspace(path: &Path) -> Option<JjWorkspace> {
    let start = if path.is_file() { path.parent()? } else { path };
    start.ancestors().find_map(|dir| {
        let jj = dir.join(".jj");
        let repo = jj.join("repo");
        (jj.is_dir() && repo.exists()).then(|| JjWorkspace {
            root: dir.to_path_buf(),
            colocated: dir.join(".git").exists(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn mkdir(path: &Path) {
        std::fs::create_dir_all(path).expect("crear carpeta");
    }

    #[test]
    fn finds_colocated_workspaces_from_subfolders() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        mkdir(&root.join(".jj/repo/store"));
        mkdir(&root.join(".git"));
        mkdir(&root.join("src/deep"));
        let found = find_workspace(&root.join("src/deep")).expect("workspace");
        assert_eq!(found.root, root);
        assert!(found.colocated);
    }

    #[test]
    fn a_workspace_without_git_is_not_colocated() {
        let dir = tempfile::tempdir().expect("tempdir");
        mkdir(&dir.path().join(".jj/repo"));
        let found = find_workspace(dir.path()).expect("workspace");
        assert!(!found.colocated);
    }

    #[test]
    fn secondary_workspaces_point_to_the_repo_with_a_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        mkdir(&dir.path().join(".jj"));
        std::fs::write(dir.path().join(".jj/repo"), "../main/.jj/repo").expect("escribir");
        assert!(find_workspace(dir.path()).is_some());
    }

    #[test]
    fn plain_git_repos_and_stray_folders_are_ignored() {
        let dir = tempfile::tempdir().expect("tempdir");
        mkdir(&dir.path().join(".git"));
        assert_eq!(find_workspace(dir.path()), None);
        // Una carpeta `.jj` sin `repo` no es un workspace.
        mkdir(&dir.path().join(".jj"));
        assert_eq!(find_workspace(dir.path()), None);
    }

    #[test]
    fn files_start_the_search_at_their_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        mkdir(&dir.path().join(".jj/repo"));
        let file = dir.path().join("README.md");
        std::fs::write(&file, "hola").expect("escribir");
        assert_eq!(
            find_workspace(&file).map(|w| w.root),
            Some(dir.path().to_path_buf())
        );
    }
}

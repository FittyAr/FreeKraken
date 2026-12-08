//! Acciones sobre worktrees ya creados: mover, renombrar (mover a una
//! carpeta hermana con otro nombre), bloquear y desbloquear (WT-01).

use std::path::{Path, PathBuf};

use freekraken_git::{GitError, Result};

use crate::runner::{CmdOutput, GitCli};

/// Carpeta nueva de un worktree al renombrarlo: la misma carpeta padre con
/// `name`. El nombre no puede estar vacío, ser `.` o `..`, ni llevar
/// separadores de ruta.
pub fn renamed_worktree_path(path: &Path, name: &str) -> Result<PathBuf> {
    let name = name.trim();
    let invalid = name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\'])
        || name.starts_with('-');
    if invalid {
        return Err(GitError::Backend(format!(
            "nombre de worktree no válido: {name}"
        )));
    }
    let parent = path
        .parent()
        .ok_or_else(|| GitError::Backend(format!("ruta sin carpeta padre: {}", path.display())))?;
    Ok(parent.join(name))
}

impl GitCli {
    /// Mueve el worktree de `from` a `to` (`git worktree move`). Git se
    /// niega a mover el worktree principal y los que tienen submódulos.
    pub fn worktree_move(&self, from: &Path, to: &Path) -> Result<CmdOutput> {
        if to.exists() {
            return Err(GitError::Backend(format!(
                "ya existe la carpeta {}",
                to.display()
            )));
        }
        let args: Vec<std::ffi::OsString> = vec![
            "worktree".into(),
            "move".into(),
            "--".into(),
            from.as_os_str().to_owned(),
            to.as_os_str().to_owned(),
        ];
        self.run(&args, None)
    }

    /// Bloquea el worktree de `path` para que `git worktree prune` no lo
    /// quite (por ejemplo, en un disco que no siempre está montado).
    pub fn worktree_lock(&self, path: &Path, reason: Option<&str>) -> Result<CmdOutput> {
        let mut args: Vec<std::ffi::OsString> = vec!["worktree".into(), "lock".into()];
        if let Some(reason) = reason.map(str::trim).filter(|r| !r.is_empty()) {
            args.push("--reason".into());
            args.push(reason.into());
        }
        args.push("--".into());
        args.push(path.as_os_str().to_owned());
        self.run(&args, None)
    }

    pub fn worktree_unlock(&self, path: &Path) -> Result<CmdOutput> {
        let args: Vec<std::ffi::OsString> = vec![
            "worktree".into(),
            "unlock".into(),
            "--".into(),
            path.as_os_str().to_owned(),
        ];
        self.run(&args, None)
    }

    /// Motivo del bloqueo de cada worktree bloqueado (`worktree list
    /// --porcelain`): `None` si se bloqueó sin motivo.
    pub fn worktree_locks(&self) -> Result<Vec<(PathBuf, Option<String>)>> {
        let out = self.run(&["worktree", "list", "--porcelain"], None)?;
        Ok(parse_worktree_locks(&out.stdout))
    }
}

/// Worktrees bloqueados en la salida de `git worktree list --porcelain`.
pub fn parse_worktree_locks(output: &str) -> Vec<(PathBuf, Option<String>)> {
    let mut locks = Vec::new();
    let mut current: Option<PathBuf> = None;
    for line in output.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            current = Some(PathBuf::from(path));
        } else if line == "locked" || line.starts_with("locked ") {
            let reason = line
                .strip_prefix("locked ")
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .map(str::to_owned);
            if let Some(path) = current.clone() {
                locks.push((path, reason));
            }
        }
    }
    locks
}

#[cfg(test)]
mod tests {
    use freekraken_test_support::TestRepo;
    use pretty_assertions::assert_eq;

    use super::*;

    fn cli(repo: &TestRepo) -> GitCli {
        repo.isolated_env()
            .into_iter()
            .fold(GitCli::new(repo.path()).without_trash(), |git, (k, v)| {
                git.with_env(k, v)
            })
    }

    /// Ruta con «/» para comparar igual en Windows.
    fn slash(path: &Path) -> String {
        path.display().to_string().replace('\\', "/")
    }

    #[test]
    fn renaming_keeps_the_parent_folder() {
        let path = Path::new("/trabajo/repo-tema");
        assert_eq!(
            slash(&renamed_worktree_path(path, " repo-otro ").unwrap()),
            "/trabajo/repo-otro"
        );
        for bad in ["", "..", ".", "a/b", "a\\b", "-x"] {
            assert!(renamed_worktree_path(path, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_locked_worktrees() {
        let out = "worktree /r\nHEAD 1\nbranch refs/heads/main\n\nworktree /w1\nHEAD 2\nlocked\n\nworktree /w2\nHEAD 3\nlocked disco externo\n";
        assert_eq!(
            parse_worktree_locks(out),
            vec![
                (PathBuf::from("/w1"), None),
                (PathBuf::from("/w2"), Some("disco externo".to_owned())),
            ]
        );
    }

    #[test]
    fn moves_locks_and_unlocks_a_worktree() {
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        let git = cli(&repo);
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("tema");
        git.worktree_add(&first, "tema", true).unwrap();

        // Renombrar es moverlo a una carpeta hermana.
        let renamed = renamed_worktree_path(&first, "tema-2").unwrap();
        git.worktree_move(&first, &renamed).unwrap();
        assert!(!first.exists());
        assert!(renamed.join("a.txt").exists());
        // No se pisa una carpeta que ya existe.
        std::fs::create_dir(&first).unwrap();
        assert!(git.worktree_move(&renamed, &first).is_err());

        git.worktree_lock(&renamed, Some("disco externo")).unwrap();
        let locks = git.worktree_locks().unwrap();
        assert_eq!(locks.len(), 1);
        assert!(slash(&locks[0].0).ends_with("/tema-2"), "{locks:?}");
        assert_eq!(locks[0].1.as_deref(), Some("disco externo"));
        // Bloqueado no se puede mover.
        let moved = dir.path().join("otro");
        assert!(git.worktree_move(&renamed, &moved).is_err());

        git.worktree_unlock(&renamed).unwrap();
        assert!(git.worktree_locks().unwrap().is_empty());
        git.worktree_move(&renamed, &moved).unwrap();
        assert!(moved.join("a.txt").exists());
    }
}

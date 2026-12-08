//! Tareas en worktrees (sesiones de agentes de código): crear un worktree
//! con su rama desde una base, fusionarlo en esa base y descartarlo.
//!
//! La rama base y el nombre de la tarea se guardan en la configuración de
//! la rama (`branch.<rama>.freekrakenBase` y `.freekrakenTask`), así viajan
//! con el repo y los ve cualquier worktree.
//!
//! Descartar guarda antes los cambios sin commitear (también los archivos
//! nuevos) en un commit de stash apuntado por `refs/freekraken/parked/<rama>`,
//! fuera de `refs/heads` y `refs/tags`: el diario no lo ve y deshacer puede
//! devolverlos al recrear el worktree.

use std::path::{Path, PathBuf};

use freekraken_git::{GitError, Oid, Result};

use crate::advanced::MergeMode;
use crate::runner::{CmdOutput, GitCli};

/// Clave de la rama base en la sección de la rama.
pub const BASE_KEY: &str = "freekrakenBase";
/// Clave del nombre de la tarea en la sección de la rama.
pub const TASK_KEY: &str = "freekrakenTask";

/// Cómo se lleva una tarea a su rama base.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskMerge {
    /// Commit de merge (`--no-ff`) que conserva la historia de la tarea.
    Merge,
    /// Todos los cambios de la tarea en un solo commit sobre la base.
    Squash,
    /// Rebase de la tarea sobre la base y avance rápido de la base.
    Rebase,
}

/// Ref donde se guardan los cambios sin commitear de una tarea descartada.
pub fn parked_ref(branch: &str) -> String {
    format!("refs/freekraken/parked/{branch}")
}

impl GitCli {
    /// Crea la rama `branch` desde `base`, un worktree en `path` con ella y
    /// apunta la base y la tarea en la configuración de la rama.
    pub fn task_create(
        &self,
        path: &Path,
        branch: &str,
        base: &str,
        task: &str,
    ) -> Result<CmdOutput> {
        self.check_branch_name(branch)?;
        let base_oid = self
            .resolve(base)
            .ok_or_else(|| GitError::Backend(format!("no existe la rama base «{base}»")))?;
        let args: Vec<std::ffi::OsString> = vec![
            "worktree".into(),
            "add".into(),
            "-b".into(),
            branch.into(),
            "--".into(),
            path.as_os_str().to_owned(),
            base_oid.to_string().into(),
        ];
        let out = self.run(&args, None)?;
        self.set_task_meta(branch, Some(base), Some(task))?;
        Ok(out)
    }

    /// Guarda (o borra, con `None`) la base y la tarea de `branch`.
    pub fn set_task_meta(
        &self,
        branch: &str,
        base: Option<&str>,
        task: Option<&str>,
    ) -> Result<()> {
        for (key, value) in [(BASE_KEY, base), (TASK_KEY, task)] {
            let name = format!("branch.{branch}.{key}");
            match value.map(str::trim).filter(|v| !v.is_empty()) {
                Some(value) => {
                    self.run(&["config", "--local", &name, value], None)?;
                }
                None => {
                    // Sin la clave, `--unset` sale con 5: no es un error.
                    let _ = self.run_code(&["config", "--local", "--unset", &name])?;
                }
            }
        }
        Ok(())
    }

    /// Carpeta del worktree que tiene `branch` en su HEAD.
    pub fn worktree_of(&self, branch: &str) -> Result<Option<PathBuf>> {
        let out = self.run(&["worktree", "list", "--porcelain"], None)?;
        let wanted = format!("refs/heads/{branch}");
        let mut path = None;
        for line in out.stdout.lines() {
            if let Some(rest) = line.strip_prefix("worktree ") {
                path = Some(self.output_path(rest));
            } else if line.strip_prefix("branch ") == Some(wanted.as_str()) {
                return Ok(path);
            } else if line.is_empty() {
                path = None;
            }
        }
        Ok(None)
    }

    /// Lleva `branch` a `base` según `mode`. Fusionar y squash corren en el
    /// worktree que tiene la base; el rebase, en el de la tarea, y si choca
    /// se aborta para dejarlo como estaba.
    pub fn task_merge(
        &self,
        branch: &str,
        base: &str,
        mode: TaskMerge,
        message: &str,
    ) -> Result<CmdOutput> {
        self.check_branch_name(branch)?;
        let base_dir = self.worktree_of(base)?.ok_or_else(|| {
            GitError::Backend(format!(
                "la rama base «{base}» no está en ningún worktree: cámbiate a ella para fusionar"
            ))
        })?;
        let in_base = self.at(base_dir);
        match mode {
            TaskMerge::Merge => in_base.merge(branch, MergeMode::NoFastForward, Some(message)),
            TaskMerge::Squash => {
                let mut out = in_base.merge(branch, MergeMode::Squash, None)?;
                let commit = in_base.run(&["commit", "--no-edit", "-m", message], None)?;
                out.stdout.push_str(&commit.stdout);
                out.stderr.push_str(&commit.stderr);
                Ok(out)
            }
            TaskMerge::Rebase => {
                let task_dir = self.worktree_of(branch)?.ok_or_else(|| {
                    GitError::Backend(format!("la rama «{branch}» no está en ningún worktree"))
                })?;
                let in_task = self.at(task_dir);
                let mut out = match in_task.rebase(base, None) {
                    Ok(out) => out,
                    Err(err) => {
                        let _ = in_task.run(&["rebase", "--abort"], None);
                        return Err(err);
                    }
                };
                let ff = in_base.merge(branch, MergeMode::FastForwardOnly, None)?;
                out.stdout.push_str(&ff.stdout);
                out.stderr.push_str(&ff.stderr);
                Ok(out)
            }
        }
    }

    /// Guarda los cambios sin commitear del worktree en `path` (también los
    /// archivos nuevos) bajo [`parked_ref`] y quita el worktree. La rama queda.
    pub fn task_park(&self, path: &Path, branch: &str) -> Result<Option<Oid>> {
        let mut parked = None;
        if path.is_dir() {
            let in_task = self.at(path.to_path_buf());
            // El índice se tira con el worktree: añadirlo todo deja que
            // `stash create` guarde también los archivos nuevos.
            in_task.run(&["add", "-A"], None)?;
            let created = in_task.run(&["stash", "create"], None)?;
            if let Ok(oid) = created.stdout.trim().parse::<Oid>() {
                self.update_ref(&parked_ref(branch), Some(oid), None)?;
                parked = Some(oid);
            }
            let args: Vec<std::ffi::OsString> = vec![
                "worktree".into(),
                "remove".into(),
                "--force".into(),
                "--force".into(),
                path.as_os_str().to_owned(),
            ];
            self.run(&args, None)?;
        } else {
            // Alguien borró la carpeta: basta con olvidar el worktree.
            self.run(&["worktree", "prune"], None)?;
        }
        Ok(parked)
    }

    /// Aparca el worktree y borra la rama de la tarea.
    pub fn task_discard(&self, path: &Path, branch: &str) -> Result<CmdOutput> {
        self.check_branch_name(branch)?;
        self.task_park(path, branch)?;
        self.delete_branch(branch, true)
    }

    /// Vuelve a crear el worktree de una tarea descartada (la rama ya existe):
    /// su configuración y los cambios que se aparcaron.
    pub fn task_restore(
        &self,
        path: &Path,
        branch: &str,
        base: Option<&str>,
        task: Option<&str>,
    ) -> Result<CmdOutput> {
        self.check_branch_name(branch)?;
        let args: Vec<std::ffi::OsString> = vec![
            "worktree".into(),
            "add".into(),
            "--".into(),
            path.as_os_str().to_owned(),
            branch.into(),
        ];
        let out = self.run(&args, None)?;
        self.set_task_meta(branch, base, task)?;
        let parked = parked_ref(branch);
        if let Some(oid) = self.resolve(&parked) {
            self.at(path.to_path_buf())
                .run(&["stash", "apply", "--index", &oid.to_string()], None)?;
            self.update_ref(&parked, None, Some(oid))?;
        }
        Ok(out)
    }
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

    /// Repo con un commit en main y una carpeta temporal para los worktrees.
    fn setup() -> (TestRepo, tempfile::TempDir, GitCli) {
        let repo = TestRepo::new();
        repo.commit("a.txt", "uno\n", "Inicio");
        let dir = tempfile::tempdir().unwrap();
        let git = cli(&repo);
        (repo, dir, git)
    }

    /// Crea la tarea y le hace un commit dentro de su worktree.
    fn task_with_commit(git: &GitCli, path: &Path, branch: &str) {
        git.task_create(path, branch, "main", "Arreglar el error")
            .unwrap();
        std::fs::write(path.join("b.txt"), "tarea\n").unwrap();
        let in_task = git.at(path.to_path_buf());
        in_task.run(&["add", "b.txt"], None).unwrap();
        in_task
            .run(&["commit", "-q", "-m", "Hecho por el agente"], None)
            .unwrap();
    }

    #[test]
    fn creates_a_task_worktree_with_its_base() {
        let (repo, dir, git) = setup();
        let path = dir.path().join("tarea");
        git.task_create(&path, "tarea/error", "main", "Arreglar el error")
            .unwrap();
        assert!(path.join("a.txt").is_file());
        assert_eq!(
            git.config_get("branch.tarea/error.freekrakenBase")
                .as_deref(),
            Some("main")
        );
        assert_eq!(
            git.config_get("branch.tarea/error.freekrakenTask")
                .as_deref(),
            Some("Arreglar el error")
        );
        let found = git.worktree_of("tarea/error").unwrap().unwrap();
        assert_eq!(found.canonicalize().unwrap(), path.canonicalize().unwrap());
        assert_eq!(
            git.worktree_of("main")
                .unwrap()
                .unwrap()
                .canonicalize()
                .unwrap(),
            repo.path().canonicalize().unwrap()
        );
        assert_eq!(git.worktree_of("no-existe").unwrap(), None);
        // Un nombre de rama inválido o una base que no existe no crean nada.
        assert!(
            git.task_create(&dir.path().join("x"), "-x", "main", "x")
                .is_err()
        );
        assert!(
            git.task_create(&dir.path().join("y"), "y", "nada", "y")
                .is_err()
        );
        assert!(!dir.path().join("y").exists());
    }

    #[test]
    fn merges_a_task_three_ways() {
        for mode in [TaskMerge::Merge, TaskMerge::Squash, TaskMerge::Rebase] {
            let (repo, dir, git) = setup();
            let path = dir.path().join("tarea");
            task_with_commit(&git, &path, "tarea");
            // La base avanza mientras tanto: el rebase tiene trabajo que hacer.
            repo.commit("c.txt", "base\n", "Avanza main");
            git.task_merge("tarea", "main", mode, "Tarea: arreglar el error")
                .unwrap();
            assert_eq!(
                std::fs::read_to_string(repo.path().join("b.txt")).unwrap(),
                "tarea\n"
            );
            let parents = repo.git(&["log", "-1", "--format=%P"]);
            let subject = repo.git(&["log", "-1", "--format=%s"]);
            match mode {
                TaskMerge::Merge => {
                    assert_eq!(parents.split(' ').count(), 2);
                    assert_eq!(subject, "Tarea: arreglar el error");
                }
                TaskMerge::Squash => {
                    assert_eq!(parents.split(' ').count(), 1);
                    assert_eq!(subject, "Tarea: arreglar el error");
                }
                TaskMerge::Rebase => {
                    assert_eq!(subject, "Hecho por el agente");
                    assert_eq!(
                        repo.git(&["rev-parse", "main"]),
                        repo.git(&["rev-parse", "tarea"])
                    );
                }
            }
        }
    }

    #[test]
    fn a_conflicting_rebase_is_aborted() {
        let (repo, dir, git) = setup();
        let path = dir.path().join("tarea");
        git.task_create(&path, "tarea", "main", "t").unwrap();
        std::fs::write(path.join("a.txt"), "de la tarea\n").unwrap();
        git.at(path.clone())
            .run(&["commit", "-qam", "Tarea"], None)
            .unwrap();
        repo.commit("a.txt", "de main\n", "Main");
        let before = repo.git(&["rev-parse", "tarea"]);
        assert!(
            git.task_merge("tarea", "main", TaskMerge::Rebase, "m")
                .is_err()
        );
        assert_eq!(repo.git(&["rev-parse", "tarea"]), before);
        assert!(!git.at(path).has_conflicts().unwrap());
        // Sin la base en ningún worktree no se puede fusionar.
        repo.git(&["checkout", "-q", "--detach"]);
        assert!(
            git.task_merge("tarea", "main", TaskMerge::Merge, "m")
                .is_err()
        );
    }

    #[test]
    fn discarding_parks_the_changes_and_restoring_brings_them_back() {
        let (repo, dir, git) = setup();
        let path = dir.path().join("tarea");
        task_with_commit(&git, &path, "tarea");
        let tip = repo.git(&["rev-parse", "tarea"]);
        std::fs::write(path.join("a.txt"), "editado\n").unwrap();
        std::fs::write(path.join("nuevo.txt"), "nuevo\n").unwrap();

        git.task_discard(&path, "tarea").unwrap();
        assert!(!path.exists());
        assert!(git.resolve("refs/heads/tarea").is_none());
        assert!(git.resolve(&parked_ref("tarea")).is_some());

        // Deshacer: el diario devuelve la rama; esto, el worktree y sus cambios.
        git.update_ref("refs/heads/tarea", Some(tip.parse().unwrap()), None)
            .unwrap();
        git.task_restore(&path, "tarea", Some("main"), Some("Arreglar"))
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(path.join("a.txt")).unwrap(),
            "editado\n"
        );
        assert_eq!(
            std::fs::read_to_string(path.join("nuevo.txt")).unwrap(),
            "nuevo\n"
        );
        assert_eq!(
            std::fs::read_to_string(path.join("b.txt")).unwrap(),
            "tarea\n"
        );
        assert!(git.resolve(&parked_ref("tarea")).is_none());
        assert_eq!(
            git.config_get("branch.tarea.freekrakenTask").as_deref(),
            Some("Arreglar")
        );

        // Un worktree limpio o cuya carpeta ya no existe también se descarta.
        repo.git(&["-C", path.to_str().unwrap(), "reset", "-q", "--hard"]);
        repo.git(&["-C", path.to_str().unwrap(), "clean", "-qfd"]);
        assert_eq!(git.task_park(&path, "tarea").unwrap(), None);
        git.task_restore(&path, "tarea", None, None).unwrap();
        std::fs::remove_dir_all(&path).unwrap();
        git.task_discard(&path, "tarea").unwrap();
        assert!(git.worktree_of("tarea").unwrap().is_none());
        assert_eq!(git.config_get("branch.tarea.freekrakenTask"), None);
    }
}

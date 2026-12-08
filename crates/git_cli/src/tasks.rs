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
//! devolverlos al recrear el worktree. Si se pide, los archivos ignorados
//! (salidas de compilación) se guardan aparte, en un commit apuntado por
//! `refs/freekraken/parked-ignored/<rama>`, y al recuperar la tarea se
//! escriben en su carpeta sin pasar por el índice.

use std::fmt::Write as _;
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

/// Ref donde se guardan los archivos ignorados de una tarea descartada.
pub fn parked_ignored_ref(branch: &str) -> String {
    format!("refs/freekraken/parked-ignored/{branch}")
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
    /// se aborta para dejarlo como estaba. Si la base no está en ningún
    /// worktree, se fusiona sin árbol de trabajo (ver
    /// [`Self::task_merge_detached`]).
    pub fn task_merge(
        &self,
        branch: &str,
        base: &str,
        mode: TaskMerge,
        message: &str,
    ) -> Result<CmdOutput> {
        self.check_branch_name(branch)?;
        self.check_branch_name(base)?;
        let Some(base_dir) = self.worktree_of(base)? else {
            return self.task_merge_detached(branch, base, mode, message);
        };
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
                let mut out = self.rebase_task(branch, base)?;
                let ff = in_base.merge(branch, MergeMode::FastForwardOnly, None)?;
                out.stdout.push_str(&ff.stdout);
                out.stderr.push_str(&ff.stderr);
                Ok(out)
            }
        }
    }

    /// Rebase de `branch` sobre `base` en el worktree de la tarea; si choca,
    /// se aborta.
    fn rebase_task(&self, branch: &str, base: &str) -> Result<CmdOutput> {
        let task_dir = self.worktree_of(branch)?.ok_or_else(|| {
            GitError::Backend(format!("la rama «{branch}» no está en ningún worktree"))
        })?;
        let in_task = self.at(task_dir);
        in_task.rebase(base, None).inspect_err(|_| {
            let _ = in_task.run(&["rebase", "--abort"], None);
        })
    }

    /// Fusiona con la base fuera de cualquier worktree: `git merge-tree`
    /// calcula el árbol resultante sin tocar ningún archivo y, si no hay
    /// conflictos, un commit nuevo (de merge con los dos padres, o de squash
    /// con la base como único padre) pasa a ser la punta de la base con
    /// `update-ref`, que comprueba que la base no se movió entretanto. Con
    /// conflictos no se cambia nada y el error los nombra. El rebase sigue
    /// en el worktree de la tarea y la base avanza también con `update-ref`.
    /// Los hooks de commit y de merge no corren: no hay árbol de trabajo
    /// donde correrlos.
    pub fn task_merge_detached(
        &self,
        branch: &str,
        base: &str,
        mode: TaskMerge,
        message: &str,
    ) -> Result<CmdOutput> {
        let base_ref = format!("refs/heads/{base}");
        let missing = |name: &str| GitError::Backend(format!("no existe la rama «{name}»"));
        let base_oid = self.resolve(&base_ref).ok_or_else(|| missing(base))?;
        let new = if mode == TaskMerge::Rebase {
            self.rebase_task(branch, base)?;
            self.resolve(&format!("refs/heads/{branch}"))
                .ok_or_else(|| missing(branch))?
        } else {
            let branch_oid = self
                .resolve(&format!("refs/heads/{branch}"))
                .ok_or_else(|| missing(branch))?;
            let tree = self.merge_tree(base_oid, branch_oid)?;
            let parents: &[Oid] = if mode == TaskMerge::Merge {
                &[base_oid, branch_oid]
            } else {
                &[base_oid]
            };
            self.commit_tree(&tree, parents, message)?
        };
        let mut out = self.update_ref(&base_ref, Some(new), Some(base_oid))?;
        let _ = writeln!(out.stdout, "{base}: {base_oid} → {new}");
        Ok(out)
    }

    /// Árbol de fusionar `theirs` en `ours` sin árbol de trabajo. Si hay
    /// conflictos, un error con los archivos.
    fn merge_tree(&self, ours: Oid, theirs: Oid) -> Result<String> {
        let (code, out) = self.run_code(&[
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "--end-of-options",
            &ours.to_string(),
            &theirs.to_string(),
        ])?;
        let mut lines = out.stdout.lines();
        let tree = lines.next().unwrap_or_default().trim().to_owned();
        match code {
            Some(0) if !tree.is_empty() => Ok(tree),
            Some(1) => {
                let files: Vec<&str> = lines.filter(|l| !l.is_empty()).collect();
                Err(GitError::Backend(format!(
                    "la fusión tiene conflictos en {}: cámbiate a la rama base para resolverlos",
                    files.join(", ")
                )))
            }
            _ => Err(GitError::Command {
                command: "merge-tree".into(),
                code,
                stderr: out.stderr.trim().to_owned(),
            }),
        }
    }

    /// Guarda los cambios sin commitear del worktree en `path` (también los
    /// archivos nuevos) bajo [`parked_ref`] y quita el worktree. La rama
    /// queda. Con `ignored`, guarda también los archivos ignorados bajo
    /// [`parked_ignored_ref`].
    pub fn task_park(&self, path: &Path, branch: &str, ignored: bool) -> Result<Option<Oid>> {
        let mut parked = None;
        if path.is_dir() {
            let in_task = self.at(path.to_path_buf());
            if ignored {
                in_task.park_ignored(branch)?;
            }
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

    /// Guarda los archivos ignorados de este worktree en un commit bajo
    /// [`parked_ignored_ref`], con un índice temporal: el del worktree no
    /// se toca. Sin archivos ignorados no guarda nada.
    fn park_ignored(&self, branch: &str) -> Result<Option<Oid>> {
        let list = self.run(
            &[
                "ls-files",
                "-z",
                "--others",
                "--ignored",
                "--exclude-standard",
            ],
            None,
        )?;
        if list.stdout.trim_matches('\0').is_empty() {
            return Ok(None);
        }
        let tree = self.with_temp_index(|temp| {
            temp.run(
                &["update-index", "--add", "-z", "--stdin"],
                Some(list.stdout.as_bytes()),
            )?;
            Ok(temp.run(&["write-tree"], None)?.stdout.trim().to_owned())
        })?;
        let commit = self.commit_tree(&tree, &[], &format!("Archivos ignorados de «{branch}»"))?;
        self.update_ref(&parked_ignored_ref(branch), Some(commit), None)?;
        Ok(Some(commit))
    }

    /// Escribe en este worktree los archivos ignorados guardados de
    /// `branch` (con un índice temporal: no quedan en el índice) y olvida
    /// la ref.
    fn unpark_ignored(&self, branch: &str) -> Result<()> {
        let parked = parked_ignored_ref(branch);
        let Some(oid) = self.resolve(&parked) else {
            return Ok(());
        };
        self.with_temp_index(|temp| {
            temp.run(&["read-tree", &oid.to_string()], None)?;
            temp.run(&["checkout-index", "-a", "-f"], None)
        })?;
        self.update_ref(&parked, None, Some(oid))?;
        Ok(())
    }

    /// Corre `f` con un índice temporal en la carpeta de git del worktree
    /// (el suyo no se toca) y lo borra al terminar.
    fn with_temp_index<T>(&self, f: impl FnOnce(&GitCli) -> Result<T>) -> Result<T> {
        let index = self.git_dir()?.join("freekraken-ignored-index");
        let _ = std::fs::remove_file(&index);
        let result = f(&self.clone().with_env("GIT_INDEX_FILE", &index));
        let _ = std::fs::remove_file(&index);
        result
    }

    /// Aparca el worktree (con sus archivos ignorados si `ignored`) y borra
    /// la rama de la tarea.
    pub fn task_discard(&self, path: &Path, branch: &str, ignored: bool) -> Result<CmdOutput> {
        self.check_branch_name(branch)?;
        self.task_park(path, branch, ignored)?;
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
        self.at(path.to_path_buf()).unpark_ignored(branch)?;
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
    fn merges_a_task_whose_base_is_in_no_worktree() {
        for mode in [TaskMerge::Merge, TaskMerge::Squash, TaskMerge::Rebase] {
            let (repo, dir, git) = setup();
            let path = dir.path().join("tarea");
            task_with_commit(&git, &path, "tarea");
            // La base no está en ningún worktree: el principal pasa a otra rama.
            repo.commit("c.txt", "base\n", "Avanza main");
            repo.git(&["switch", "-q", "-c", "otra"]);
            let before = repo.git(&["rev-parse", "main"]);
            git.task_merge("tarea", "main", mode, "Tarea: arreglar el error")
                .unwrap();
            assert_eq!(repo.git(&["show", "main:b.txt"]), "tarea");
            assert_eq!(repo.git(&["show", "main:c.txt"]), "base");
            let parents = repo.git(&["log", "-1", "--format=%P", "main"]);
            let subject = repo.git(&["log", "-1", "--format=%s", "main"]);
            match mode {
                TaskMerge::Merge => {
                    assert_eq!(parents.split(' ').next(), Some(before.as_str()));
                    assert_eq!(parents.split(' ').count(), 2);
                    assert_eq!(subject, "Tarea: arreglar el error");
                }
                TaskMerge::Squash => {
                    assert_eq!(parents, before);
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
            // El worktree principal no se tocó.
            assert!(!repo.path().join("b.txt").exists());
            assert_eq!(repo.git(&["status", "--porcelain"]), "");
        }
    }

    #[test]
    fn a_conflicting_detached_merge_changes_nothing() {
        let (repo, dir, git) = setup();
        let path = dir.path().join("tarea");
        git.task_create(&path, "tarea", "main", "t").unwrap();
        std::fs::write(path.join("a.txt"), "de la tarea\n").unwrap();
        git.at(path.clone())
            .run(&["commit", "-qam", "Tarea"], None)
            .unwrap();
        repo.commit("a.txt", "de main\n", "Main");
        repo.git(&["switch", "-q", "-c", "otra"]);
        let before = repo.git(&["rev-parse", "main"]);
        let err = git
            .task_merge("tarea", "main", TaskMerge::Merge, "m")
            .unwrap_err();
        assert!(err.to_string().contains("a.txt"), "{err}");
        assert_eq!(repo.git(&["rev-parse", "main"]), before);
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
        // Sin la base en ningún worktree, con conflictos tampoco se fusiona.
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

        git.task_discard(&path, "tarea", false).unwrap();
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
        assert_eq!(git.task_park(&path, "tarea", false).unwrap(), None);
        git.task_restore(&path, "tarea", None, None).unwrap();
        std::fs::remove_dir_all(&path).unwrap();
        git.task_discard(&path, "tarea", false).unwrap();
        assert!(git.worktree_of("tarea").unwrap().is_none());
        assert_eq!(git.config_get("branch.tarea.freekrakenTask"), None);
    }

    #[test]
    fn ignored_files_are_kept_only_when_asked() {
        for keep in [false, true] {
            let (repo, dir, git) = setup();
            let path = dir.path().join("tarea");
            task_with_commit(&git, &path, "tarea");
            let tip = repo.git(&["rev-parse", "tarea"]);
            std::fs::write(path.join(".gitignore"), "target/\n").unwrap();
            std::fs::create_dir_all(path.join("target/debug")).unwrap();
            std::fs::write(path.join("target/debug/app"), "binario\n").unwrap();

            git.task_discard(&path, "tarea", keep).unwrap();
            assert_eq!(git.resolve(&parked_ignored_ref("tarea")).is_some(), keep);
            git.update_ref("refs/heads/tarea", Some(tip.parse().unwrap()), None)
                .unwrap();
            git.task_restore(&path, "tarea", None, None).unwrap();

            assert_eq!(path.join("target/debug/app").is_file(), keep);
            if keep {
                assert_eq!(
                    std::fs::read_to_string(path.join("target/debug/app")).unwrap(),
                    "binario\n"
                );
            }
            // Los ignorados no acaban en el índice ni en el estado.
            let status = repo.git(&["-C", path.to_str().unwrap(), "status", "--porcelain"]);
            assert_eq!(status, "A  .gitignore");
            assert!(git.resolve(&parked_ignored_ref("tarea")).is_none());
        }
    }
}

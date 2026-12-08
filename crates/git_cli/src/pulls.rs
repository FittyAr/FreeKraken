//! Operaciones de los pull requests: un commit con solo unos archivos
//! (sugerencias de la revisión aplicadas juntas) y el rebase de una pila de
//! ramas apiladas (PR-07).

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use freekraken_git::{GitError, Result};

use crate::{CmdOutput, CommitOptions, GitCli, Progress};

impl GitCli {
    /// Commit de solo `paths` con su contenido del árbol de trabajo
    /// (`git commit --only`): lo demás que estuviera preparado sigue
    /// preparado y fuera del commit.
    pub fn commit_paths(&self, options: &CommitOptions, paths: &[PathBuf]) -> Result<CmdOutput> {
        if paths.is_empty() {
            return Err(GitError::Backend("no hay archivos para el commit".into()));
        }
        let file = self.git_dir()?.join("FREEKRAKEN_COMMIT_MSG");
        std::fs::write(&file, options.message.as_bytes()).map_err(GitError::Io)?;
        let mut args: Vec<std::ffi::OsString> = ["commit", "--quiet", "--cleanup=strip", "-F"]
            .into_iter()
            .map(Into::into)
            .collect();
        args.push(file.clone().into_os_string());
        if options.signoff {
            args.push("--signoff".into());
        }
        if options.no_verify {
            args.push("--no-verify".into());
        }
        args.push("--only".into());
        args.push("--".into());
        args.extend(paths.iter().map(|p| p.as_os_str().to_owned()));
        let result = self.run(&args, None);
        let _ = std::fs::remove_file(&file);
        result
    }

    /// Rebase de la cima de una pila (`top`) sobre `onto` moviendo con ella
    /// las ramas intermedias (`--update-refs`) y guardando antes los
    /// cambios locales (`--autostash`). Si termina sin conflictos y hay
    /// `push`, publica esas ramas en el remoto con `--force-with-lease`.
    pub fn rebase_stack(
        &self,
        onto: &str,
        top: &str,
        push: Option<(&str, &[String])>,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        self.check_branch_name(top)?;
        let rebased = self.run(
            &[
                "rebase",
                "--update-refs",
                "--autostash",
                "--end-of-options",
                onto,
                top,
            ],
            None,
        )?;
        let Some((remote, branches)) = push.filter(|(_, b)| !b.is_empty()) else {
            return Ok(rebased);
        };
        let mut args = vec![
            "push".to_owned(),
            "--progress".to_owned(),
            "--force-with-lease".to_owned(),
            "--end-of-options".to_owned(),
            remote.to_owned(),
        ];
        for branch in branches {
            self.check_branch_name(branch)?;
            args.push(format!("refs/heads/{branch}:refs/heads/{branch}"));
        }
        self.run_with_progress(&args, cancel, on_progress)
    }
}

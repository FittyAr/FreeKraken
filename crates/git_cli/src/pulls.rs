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

    /// Rebase de una pila de ramas sobre `onto`. La cima `top` se rebasea
    /// moviendo con ella las ramas intermedias (`--update-refs`) y
    /// guardando antes los cambios locales (`--autostash`). Cuando la pila
    /// se abre (varios PRs sobre una misma rama), cada otra cima de `above`
    /// va con la rama de la que sale (`(cima, rama de debajo)`, de abajo
    /// arriba): se lleva con `--onto` desde la punta que tenía esa rama
    /// antes de empezar hasta la nueva, sin repetir los commits de debajo.
    ///
    /// Con `push`, las ramas de la pila que falten en local se crean antes
    /// desde su rama remota (`remoto/rama`) y, si todo termina sin
    /// conflictos, se publican en el remoto con `--force-with-lease`.
    pub fn rebase_stack(
        &self,
        onto: &str,
        top: &str,
        above: &[(String, String)],
        push: Option<(&str, &[String])>,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        self.check_branch_name(top)?;
        if let Some((remote, branches)) = push {
            self.fetch_missing_branches(remote, branches)?;
        }
        // Las puntas de debajo de cada otra cima, antes de mover nada.
        let mut others = Vec::with_capacity(above.len());
        for (other, below) in above {
            self.check_branch_name(other)?;
            self.check_branch_name(below)?;
            let old = self
                .resolve(&format!("refs/heads/{below}"))
                .ok_or_else(|| GitError::Backend(format!("no existe la rama {below}")))?;
            others.push((other, below, old.to_string()));
        }
        let mut rebased = self.run(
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
        for (other, below, old) in others {
            rebased = self.run(
                &[
                    "rebase",
                    "--update-refs",
                    "--autostash",
                    "--onto",
                    below,
                    "--end-of-options",
                    &old,
                    other,
                ],
                None,
            )?;
        }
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

    /// Crea en local, siguiendo a su rama remota, las ramas de `branches`
    /// que solo están en `remote` (la pila de PRs de otra persona, o de
    /// otra copia).
    fn fetch_missing_branches(&self, remote: &str, branches: &[String]) -> Result<()> {
        for branch in branches {
            self.check_branch_name(branch)?;
            if self.resolve(&format!("refs/heads/{branch}")).is_some() {
                continue;
            }
            let tracking = format!("refs/remotes/{remote}/{branch}");
            if self.resolve(&tracking).is_none() {
                return Err(GitError::Backend(format!(
                    "la rama {branch} no está en local ni en {remote}"
                )));
            }
            self.run(
                &["branch", "--track", "--end-of-options", branch, &tracking],
                None,
            )?;
        }
        Ok(())
    }
}

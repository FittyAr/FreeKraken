//! Lo que completa la Fase 2 en la tercera tanda: stash de bloques sueltos
//! (STASH-02), reescribir el mensaje de HEAD (COMMIT-07), avisos de espacios
//! y finales de línea (STAGE-09), commits sin publicar (GRAPH-18) y la
//! lectura de los errores de git que merecen un diálogo propio (BR-03,
//! HOOK-02, ERR-01).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use freekraken_git::{GitError, Oid, Result};

use crate::ops::CommitOptions;
use crate::runner::{CmdOutput, GitCli};

/// Archivos del WIP cuyos cambios son solo de finales de línea o de
/// espacios (STAGE-09).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WhitespaceReport {
    /// Solo cambian los finales de línea (CRLF ↔ LF).
    pub line_endings: Vec<PathBuf>,
    /// Solo cambian espacios o tabulaciones.
    pub whitespace: Vec<PathBuf>,
    /// Valor de `core.autocrlf`, si está configurado.
    pub autocrlf: Option<String>,
}

impl WhitespaceReport {
    pub fn is_empty(&self) -> bool {
        self.line_endings.is_empty() && self.whitespace.is_empty()
    }
}

/// Hook que hizo fallar una operación (HOOK-02).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookFailure {
    /// Nombre del hook (`pre-commit`, `commit-msg`, `pre-push`…).
    pub hook: String,
    /// Lo que escribió (o el error de git).
    pub output: String,
}

/// Resumen de un repo para el gestor de repos (REPO-04).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoSummary {
    /// Rama actual (`None` con HEAD desacoplado).
    pub branch: Option<String>,
    /// Commits por delante y por detrás del upstream, si tiene.
    pub ahead_behind: Option<(u32, u32)>,
    /// Archivos seguidos con cambios.
    pub changed: usize,
    /// Archivos no seguidos.
    pub untracked: usize,
}

impl RepoSummary {
    /// Lee la salida de `git status --porcelain=v2 --branch`.
    pub fn parse(status: &str) -> Self {
        let mut summary = Self::default();
        for line in status.lines() {
            if let Some(head) = line.strip_prefix("# branch.head ") {
                summary.branch = (head != "(detached)").then(|| head.to_owned());
            } else if let Some(ab) = line.strip_prefix("# branch.ab ") {
                let mut parts = ab.split_whitespace();
                let ahead = parts
                    .next()
                    .and_then(|a| a.trim_start_matches('+').parse().ok());
                let behind = parts
                    .next()
                    .and_then(|b| b.trim_start_matches('-').parse().ok());
                if let (Some(a), Some(b)) = (ahead, behind) {
                    summary.ahead_behind = Some((a, b));
                }
            } else if line.starts_with('?') {
                summary.untracked += 1;
            } else if !line.starts_with('#') && !line.starts_with('!') && !line.is_empty() {
                summary.changed += 1;
            }
        }
        summary
    }

    /// Archivos con cambios, contando los no seguidos.
    pub fn total_changes(&self) -> usize {
        self.changed + self.untracked
    }

    pub fn is_dirty(&self) -> bool {
        self.total_changes() > 0
    }
}

impl GitCli {
    /// Rama, distancia al upstream y cambios del repo (REPO-04). No
    /// refresca el índice en disco (`--no-optional-locks`).
    pub fn repo_summary(&self) -> Result<RepoSummary> {
        let out = self.run(
            &[
                "--no-optional-locks",
                "status",
                "--porcelain=v2",
                "--branch",
                "--untracked-files=normal",
            ],
            None,
        )?;
        Ok(RepoSummary::parse(&out.stdout))
    }

    /// Guarda en un stash nuevo los cambios de `patch` (un parche del
    /// árbol de trabajo respecto al índice, como los de stagear líneas) y
    /// los quita del árbol de trabajo. El resto de cambios no se toca.
    ///
    /// El stash se construye como `git stash`: un commit con el índice (sin
    /// cambios: el de `HEAD`) y otro con el árbol, que es `HEAD` más el
    /// parche. Si el archivo tiene cambios preparados y el parche no entra
    /// sobre `HEAD`, se usa el índice como base.
    pub fn stash_patch(&self, patch: &[u8], message: Option<&str>) -> Result<()> {
        let head = self
            .head()
            .ok_or_else(|| GitError::Backend("HEAD no apunta a ningún commit".into()))?;
        // Que el parche se pueda quitar del árbol antes de crear nada.
        self.run(
            &[
                "apply",
                "--recount",
                "--whitespace=nowarn",
                "--check",
                "--reverse",
                "-",
            ],
            Some(patch),
        )?;
        let git_dir = self.git_dir()?;
        let index = git_dir.join("freekraken-stash-index");
        let result = self.stash_tree(&index, head, patch);
        let _ = std::fs::remove_file(&index);
        let tree = result?;
        let head_tree = self.run(&["rev-parse", &format!("{head}^{{tree}}")], None)?;
        let head_tree = head_tree.stdout.trim().to_owned();
        let branch = self
            .symbolic_head()
            .and_then(|h| h.strip_prefix("refs/heads/").map(str::to_owned))
            .unwrap_or_else(|| "(no branch)".to_owned());
        let subject = self
            .run(&["log", "-1", "--format=%h %s", &head.to_string()], None)?
            .stdout
            .trim()
            .to_owned();
        let index_commit = self.commit_tree(
            &head_tree,
            &[head],
            &format!("index on {branch}: {subject}"),
        )?;
        let title = match message.map(str::trim).filter(|m| !m.is_empty()) {
            Some(message) => format!("On {branch}: {message}"),
            None => format!("WIP on {branch}: {subject}"),
        };
        let stash = self.commit_tree(&tree, &[head, index_commit], &title)?;
        self.run(&["stash", "store", "-m", &title, &stash.to_string()], None)?;
        self.apply_patch(patch, false, true)?;
        Ok(())
    }

    /// Árbol de `HEAD` (o del índice) con `patch` aplicado, en un índice
    /// temporal.
    fn stash_tree(&self, index: &Path, head: Oid, patch: &[u8]) -> Result<String> {
        let temp = self.clone().with_env("GIT_INDEX_FILE", index);
        let apply = ["apply", "--cached", "--recount", "--whitespace=nowarn", "-"];
        temp.run(&["read-tree", &head.to_string()], None)?;
        if temp.run(&apply, Some(patch)).is_err() {
            let current = self.run(&["write-tree"], None)?.stdout.trim().to_owned();
            temp.run(&["read-tree", &current], None)?;
            temp.run(&apply, Some(patch))?;
        }
        Ok(temp.run(&["write-tree"], None)?.stdout.trim().to_owned())
    }

    pub(crate) fn commit_tree(&self, tree: &str, parents: &[Oid], message: &str) -> Result<Oid> {
        let mut args = vec!["commit-tree".to_owned(), tree.to_owned()];
        for parent in parents {
            args.push("-p".into());
            args.push(parent.to_string());
        }
        args.extend(["-m".into(), message.to_owned()]);
        let out = self.run(&args, None)?;
        out.stdout
            .trim()
            .parse()
            .map_err(|_| GitError::Backend("commit-tree".into()))
    }

    /// Como [`Self::commit`], pero se puede cancelar mientras corren los
    /// hooks y su salida llega en vivo a `on_progress` (HOOK-02): el
    /// mensaje va por un archivo en `.git` porque la entrada estándar no
    /// queda disponible.
    pub fn commit_cancelable(
        &self,
        options: &CommitOptions,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(crate::Progress),
    ) -> Result<CmdOutput> {
        let file = self.git_dir()?.join("FREEKRAKEN_COMMIT_MSG");
        std::fs::write(&file, options.message.as_bytes()).map_err(GitError::Io)?;
        let path = file.to_string_lossy().into_owned();
        let mut args = vec!["commit", "--quiet", "--cleanup=strip", "-F", &path];
        if options.amend {
            args.push("--amend");
        }
        if options.signoff {
            args.push("--signoff");
        }
        if options.no_verify {
            args.push("--no-verify");
        }
        if options.allow_empty {
            args.push("--allow-empty");
        }
        let result = self.run_with_output(&args, cancel, on_progress);
        let _ = std::fs::remove_file(&file);
        result
    }

    /// Cambia el mensaje del último commit sin incluir lo preparado
    /// (`commit --amend --only`).
    pub fn reword_head(&self, message: &str, no_verify: bool) -> Result<CmdOutput> {
        if message.trim().is_empty() {
            return Err(GitError::Backend("mensaje vacío".into()));
        }
        let mut args = vec![
            "commit",
            "--quiet",
            "--amend",
            "--only",
            "--allow-empty",
            "--cleanup=strip",
            "-F",
            "-",
        ];
        if no_verify {
            args.push("--no-verify");
        }
        self.run(&args, Some(message.as_bytes()))
    }

    /// Archivos con cambios solo de finales de línea o solo de espacios,
    /// preparados o no.
    pub fn whitespace_report(&self) -> Result<WhitespaceReport> {
        let names = |extra: &[&str], cached: bool| -> Result<BTreeSet<PathBuf>> {
            let mut args = vec!["diff", "--no-ext-diff", "--no-renames", "--name-only", "-z"];
            if cached {
                args.push("--cached");
            }
            args.extend(extra);
            let out = self.run(&args, None)?;
            Ok(out
                .stdout
                .split('\0')
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .collect())
        };
        let mut report = WhitespaceReport {
            autocrlf: self.config_get("core.autocrlf"),
            ..WhitespaceReport::default()
        };
        for cached in [false, true] {
            let all = names(&[], cached)?;
            if all.is_empty() {
                continue;
            }
            let without_cr = names(&["--ignore-cr-at-eol"], cached)?;
            let without_space = names(&["--ignore-all-space"], cached)?;
            for path in all {
                let list = if !without_cr.contains(&path) {
                    &mut report.line_endings
                } else if !without_space.contains(&path) {
                    &mut report.whitespace
                } else {
                    continue;
                };
                if !list.contains(&path) {
                    list.push(path);
                }
            }
        }
        Ok(report)
    }

    /// Commits de las ramas locales que no están en ninguna rama remota
    /// (como mucho `limit`).
    pub fn unpublished_commits(&self, limit: usize) -> Result<Vec<Oid>> {
        let has_remotes = !self.run(&["remote"], None)?.stdout.trim().is_empty();
        if !has_remotes {
            return Ok(Vec::new());
        }
        let limit = format!("--max-count={limit}");
        let out = self.run(
            &["rev-list", &limit, "--branches", "--not", "--remotes"],
            None,
        )?;
        Ok(out
            .stdout
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect())
    }

    /// Ruta del hook `name` si existe y se puede ejecutar (respeta
    /// `core.hooksPath`).
    pub fn hook_path(&self, name: &str) -> Option<PathBuf> {
        let out = self
            .run(&["rev-parse", "--git-path", &format!("hooks/{name}")], None)
            .ok()?;
        let path = self.output_path(out.stdout.trim());
        let path = if path.is_absolute() {
            path
        } else {
            self.workdir().join(path)
        };
        is_executable(&path).then_some(path)
    }

    /// Si `error` de la operación `kind` (`commit` o `push`) lo causó un
    /// hook: git no lo dice, así que se deduce de qué hooks hay y de que el
    /// error no sea uno propio de git.
    pub fn hook_failure(&self, kind: &str, error: &str) -> Option<HookFailure> {
        let hooks: &[&str] = match kind {
            "commit" | "reword_head" => &["pre-commit", "prepare-commit-msg", "commit-msg"],
            "push" => &["pre-push"],
            "merge" | "pull" => &["pre-merge-commit", "commit-msg"],
            "rebase" => &["pre-rebase"],
            _ => return None,
        };
        let git_error = match kind {
            "push" => {
                !error.contains("failed to push some refs")
                    || error.contains("[rejected]")
                    || error.contains("[remote rejected]")
                    || error.contains("fatal:")
            }
            _ => error.lines().any(|l| {
                let l = l.trim_start();
                l.starts_with("fatal:") || l.starts_with("nothing to commit")
            }),
        };
        if git_error {
            return None;
        }
        let hook = hooks.iter().find(|h| self.hook_path(h).is_some())?;
        Some(HookFailure {
            hook: (*hook).to_owned(),
            output: error.trim().to_owned(),
        })
    }

    /// Valor de la configuración local del repo (`.git/config`).
    pub fn local_config_get(&self, key: &str) -> Option<String> {
        let out = self.run(&["config", "--local", "--get", key], None).ok()?;
        let value = out.stdout.trim().to_owned();
        (!value.is_empty()).then_some(value)
    }

    /// Cambia claves de la configuración local; `None` (o vacío) la borra
    /// si estaba.
    pub fn set_local_config(&self, entries: &[(String, Option<String>)]) -> Result<()> {
        for (key, value) in entries {
            if key.starts_with('-') || key.trim().is_empty() {
                return Err(GitError::Backend(format!("clave no válida: {key}")));
            }
            match value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                Some(value) => {
                    self.run(&["config", "--local", "--", key, value], None)?;
                }
                None if self.local_config_get(key).is_some() => {
                    self.run(&["config", "--local", "--unset-all", "--", key], None)?;
                }
                None => {}
            }
        }
        Ok(())
    }

    /// Añade `path` a `safe.directory` de la configuración global.
    pub fn trust_directory(&self, path: &Path) -> Result<CmdOutput> {
        let path = crate::ops::safe_directory_value(path);
        self.run(
            &["config", "--global", "--add", "safe.directory", &path],
            None,
        )
    }
}

/// Archivos que git se niega a sobrescribir al cambiar de rama, hacer pull
/// o fusionar (BR-03). `None` si el error es otro.
pub fn local_changes_overwritten(error: &str) -> Option<Vec<PathBuf>> {
    // Git traduce el mensaje: se reconoce por la palabra «sobrescribir» en
    // los idiomas más comunes y por la lista de archivos con tabulador.
    const OVERWRITTEN: [&str; 6] = [
        "overwritten",
        "sobrescrit",
        "überschrieben",
        "écrasé",
        "sovrascritt",
        "перезаписан",
    ];
    let mut lines = error.lines();
    lines.by_ref().find(|l| {
        let lower = l.to_lowercase();
        l.trim_end().ends_with(':') && OVERWRITTEN.iter().any(|w| lower.contains(w))
    })?;
    let files: Vec<PathBuf> = lines
        .take_while(|l| l.starts_with('\t') || l.starts_with("    "))
        .map(|l| PathBuf::from(l.trim()))
        .collect();
    (!files.is_empty()).then_some(files)
}

/// Carpeta que git rechaza por ser de otro usuario («dubious ownership»):
/// se puede marcar como segura (ERR-01).
pub fn dubious_ownership(error: &str) -> Option<PathBuf> {
    // La sugerencia `git config --global --add safe.directory <ruta>` no
    // se traduce, a diferencia del resto del mensaje.
    error.lines().find_map(|line| {
        let (_, rest) = line.split_once("--add safe.directory")?;
        let path = rest.trim().trim_matches('\'').trim_matches('"');
        (!path.is_empty()).then(|| PathBuf::from(path))
    })
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn parses_overwritten_files() {
        let error = "error: Your local changes to the following files would be overwritten by checkout:\n\ta.txt\n\tdir/b.txt\nPlease commit your changes or stash them before you switch branches.\nAborting";
        assert_eq!(
            local_changes_overwritten(error),
            Some(vec![PathBuf::from("a.txt"), PathBuf::from("dir/b.txt")])
        );
        assert_eq!(local_changes_overwritten("fatal: otra cosa"), None);
        // Git en español.
        let error = "error: Los cambios locales de los siguientes archivos serán sobrescritos al hacer checkout:\n\ta.txt\nPor favor, confirma tus cambios.\nAbortando";
        assert_eq!(
            local_changes_overwritten(error),
            Some(vec![PathBuf::from("a.txt")])
        );
    }

    #[test]
    fn parses_dubious_ownership() {
        let error = "fatal: detected dubious ownership in repository at '/srv/repo'\nTo add an exception for this directory, call:\n\n\tgit config --global --add safe.directory /srv/repo";
        assert_eq!(dubious_ownership(error), Some(PathBuf::from("/srv/repo")));
        assert_eq!(dubious_ownership("fatal: not a git repository"), None);
    }
}

#[cfg(test)]
mod summary_tests {
    use super::RepoSummary;
    use pretty_assertions::assert_eq;

    #[test]
    fn parses_branch_distance_and_changes() {
        let status = "# branch.oid abc\n# branch.head main\n# branch.upstream origin/main\n\
                      # branch.ab +2 -1\n1 .M N... 100644 100644 100644 a b src/a.rs\n\
                      ? nuevo.txt\n";
        assert_eq!(
            RepoSummary::parse(status),
            RepoSummary {
                branch: Some("main".into()),
                ahead_behind: Some((2, 1)),
                changed: 1,
                untracked: 1,
            }
        );
        let detached = RepoSummary::parse("# branch.oid abc\n# branch.head (detached)\n");
        assert_eq!(detached.branch, None);
        assert!(!detached.is_dirty());
    }
}

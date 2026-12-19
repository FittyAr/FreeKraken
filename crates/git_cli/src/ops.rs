//! Operaciones de escritura sobre el repo.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use freekraken_git::{GitError, Oid, Result};

use crate::progress::Progress;

/// Comienzo del mensaje de error cuando no se pudo mover algo a la
/// papelera (ERR-01): la UI ofrece reintentar o borrar definitivamente.
const TRASH_FAILED: &str = "no se pudo mover a la papelera: ";

/// Si el error vino de la papelera del sistema (no del borrado en sí).
pub fn trash_failed(err: &GitError) -> bool {
    matches!(err, GitError::Backend(message) if message.starts_with(TRASH_FAILED))
}

/// Si el error es que no se encontró el binario `git`, también con el
/// texto ya convertido en mensaje (ERR-01).
pub fn git_not_found(error: &str) -> bool {
    let sample = GitError::GitNotFound(String::new()).to_string();
    error.contains(sample.trim_end_matches(": ").trim_end())
}
use crate::runner::{CmdOutput, GitCli};

/// Opciones de un commit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "son las opciones de `git commit`"
)]
pub struct CommitOptions {
    /// Mensaje completo (resumen, línea en blanco y cuerpo).
    pub message: String,
    pub amend: bool,
    /// Añadir `Signed-off-by`.
    pub signoff: bool,
    /// Saltar los hooks `pre-commit` y `commit-msg`.
    pub no_verify: bool,
    pub allow_empty: bool,
}

/// Qué hacer con los cambios locales al cambiar de rama.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LocalChanges {
    /// Llevarlos a la otra rama si git puede (por defecto).
    #[default]
    Keep,
    /// Guardarlos en un stash asociado a la rama actual, que se vuelve a
    /// aplicar al regresar a ella (STASH-04).
    Stash,
    /// Descartarlos.
    Discard,
}

/// Mensaje del stash automático de `branch` al cambiar de rama.
pub fn auto_stash_message(branch: &str) -> String {
    format!("FreeKraken: cambios de la rama {branch}")
}

/// Modo de `git pull`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PullMode {
    /// Fusiona si hace falta.
    #[default]
    Merge,
    /// Solo avance rápido; falla si las ramas divergen.
    FastForwardOnly,
    Rebase,
}

/// Opciones de `git push`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PushOptions {
    pub remote: String,
    /// Rama local que se publica.
    pub branch: String,
    /// Nombre en el remoto; por defecto, el mismo.
    pub remote_branch: Option<String>,
    pub set_upstream: bool,
    pub force_with_lease: bool,
    /// Publicar también los tags anotados de los commits que se suben
    /// (`--follow-tags`, TAG-02).
    pub follow_tags: bool,
}

/// Tipo de reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetMode {
    Soft,
    Mixed,
    Hard,
}

fn paths_args(base: &[&str], paths: &[PathBuf]) -> Vec<OsString> {
    let mut args: Vec<OsString> = base.iter().map(OsString::from).collect();
    args.push("--".into());
    args.extend(paths.iter().map(|p| p.as_os_str().to_owned()));
    args
}

/// Trae también los commits nuevos de los submódulos que los necesiten
/// (SYNC-08), salvo que el usuario lo haya configurado a su manera.
fn recurse_submodules_flag(configured: Option<&str>) -> Option<&'static str> {
    configured
        .is_none()
        .then_some("--recurse-submodules=on-demand")
}

impl GitCli {
    /// Comprueba que `name` sea un nombre de rama válido.
    pub fn check_branch_name(&self, name: &str) -> Result<()> {
        if name.starts_with('-') {
            return Err(invalid_name(name));
        }
        self.run(&["check-ref-format", "--branch", name], None)
            .map(drop)
            .map_err(|_| invalid_name(name))
    }

    fn check_tag_name(&self, name: &str) -> Result<()> {
        if name.starts_with('-') {
            return Err(invalid_name(name));
        }
        self.run(&["check-ref-format", &format!("refs/tags/{name}")], None)
            .map(drop)
            .map_err(|_| invalid_name(name))
    }

    /// OID al que apunta `rev`, o `None` si no existe.
    pub fn resolve(&self, rev: &str) -> Option<Oid> {
        self.run(
            &["rev-parse", "--verify", "--quiet", "--end-of-options", rev],
            None,
        )
        .ok()
        .and_then(|out| out.stdout.trim().parse().ok())
    }

    pub fn head(&self) -> Option<Oid> {
        self.resolve("HEAD")
    }

    // ── Staging ────────────────────────────────────────────────────────────

    /// Prepara archivos (incluidos borrados y nuevos).
    pub fn stage(&self, paths: &[PathBuf]) -> Result<CmdOutput> {
        self.run(&paths_args(&["add", "--all"], paths), None)
    }

    pub fn stage_all(&self) -> Result<CmdOutput> {
        self.run(&["add", "--all"], None)
    }

    /// Saca archivos del índice sin tocar el árbol de trabajo.
    pub fn unstage(&self, paths: &[PathBuf]) -> Result<CmdOutput> {
        if self.head().is_some() {
            self.run(&paths_args(&["reset", "-q"], paths), None)
        } else {
            self.run(&paths_args(&["rm", "--cached", "-r", "-q"], paths), None)
        }
    }

    pub fn unstage_all(&self) -> Result<CmdOutput> {
        if self.head().is_some() {
            self.run(&["reset", "-q"], None)
        } else {
            self.run(&["rm", "--cached", "-r", "-q", "."], None)
        }
    }

    /// Aplica un parche al índice (`cached`) o al árbol de trabajo.
    pub fn apply_patch(&self, patch: &[u8], cached: bool, reverse: bool) -> Result<CmdOutput> {
        let mut args = vec!["apply", "--recount", "--whitespace=nowarn"];
        if cached {
            args.push("--cached");
        }
        if reverse {
            args.push("--reverse");
        }
        args.push("-");
        self.run(&args, Some(patch))
    }

    /// Descarta los cambios sin preparar de `paths`. Los archivos actuales
    /// van a la papelera, así que el descarte se puede recuperar.
    pub fn discard(&self, tracked: &[PathBuf], untracked: &[PathBuf]) -> Result<()> {
        for path in tracked.iter().chain(untracked) {
            let full = self.workdir().join(path);
            if full.symlink_metadata().is_ok() {
                self.remove(&full)?;
            }
        }
        if !tracked.is_empty() {
            self.run(&paths_args(&["checkout", "-q"], tracked), None)?;
        }
        Ok(())
    }

    /// Añade `pattern` al `.gitignore` de la raíz (si no está ya). Con
    /// `untrack`, todos los archivos seguidos que coinciden dejan de
    /// seguirse (`rm --cached`: siguen en el disco).
    pub fn ignore(&self, pattern: &str, untrack: bool) -> Result<CmdOutput> {
        let file = self.workdir().join(".gitignore");
        let current = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(err) => return Err(err.into()),
        };
        if !current.lines().any(|line| line.trim() == pattern) {
            let mut text = current;
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(pattern);
            text.push('\n');
            std::fs::write(&file, text)?;
        }
        if !untrack {
            return Ok(CmdOutput::default());
        }
        let exclude = format!("--exclude={pattern}");
        let tracked = self
            .run(&["ls-files", "-z", "--cached", "--ignored", &exclude], None)?
            .stdout;
        if tracked.is_empty() {
            return Ok(CmdOutput::default());
        }
        self.run(
            &[
                "rm",
                "--cached",
                "-q",
                "--ignore-unmatch",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ],
            Some(tracked.as_bytes()),
        )
    }

    /// Valor de una clave de configuración (`git config --get`).
    pub fn config_get(&self, key: &str) -> Option<String> {
        let out = self.run(&["config", "--get", key], None).ok()?;
        let value = out.stdout.trim().to_owned();
        (!value.is_empty()).then_some(value)
    }

    /// Valor de la configuración global del usuario (`git config --global`).
    pub fn global_config_get(&self, key: &str) -> Option<String> {
        let out = self.run(&["config", "--global", "--get", key], None).ok()?;
        let value = out.stdout.trim().to_owned();
        (!value.is_empty()).then_some(value)
    }

    /// Versión del binario `git` (`2.47.1`), o `None` si no se encuentra.
    pub fn version(&self) -> Option<String> {
        let out = self.run(&["--version"], None).ok()?;
        let line = out.stdout.trim();
        let version = line.strip_prefix("git version ").unwrap_or(line).trim();
        (!version.is_empty()).then(|| version.to_owned())
    }

    /// Guarda una clave en la configuración global del usuario.
    pub fn global_config_set(&self, key: &str, value: &str) -> Result<()> {
        self.run(&["config", "--global", key, value], None)
            .map(|_| ())
    }

    /// Marca `path` como de confianza (`safe.directory`) en la configuración
    /// global: Git se niega a trabajar en repos de otro dueño si no está.
    pub fn add_safe_directory(&self, path: &Path) -> Result<()> {
        let path = safe_directory_value(path);
        self.run(
            &["config", "--global", "--add", "safe.directory", &path],
            None,
        )
        .map(|_| ())
    }

    /// Contenido de la plantilla de mensaje (`commit.template`), sin las
    /// líneas de comentario.
    pub fn commit_template(&self) -> Option<String> {
        let path = self.config_get("commit.template")?;
        let path = if let Some(rest) = path.strip_prefix("~/") {
            std::env::var_os("HOME").map(PathBuf::from)?.join(rest)
        } else if Path::new(&path).is_absolute() {
            PathBuf::from(path)
        } else {
            self.workdir().join(path)
        };
        let text = std::fs::read_to_string(path).ok()?;
        let text: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
        let text = text.join("\n").trim().to_owned();
        (!text.is_empty()).then_some(text)
    }

    /// Mueve `path` (un archivo o una carpeta entera, como la de un repo
    /// que se quita del gestor) a la papelera del sistema. Sin papelera
    /// (tests), lo borra.
    pub fn move_to_trash(&self, path: &Path) -> Result<()> {
        self.remove(path)
    }

    /// Ruta absoluta de `relative` dentro del árbol de trabajo, o `None` si
    /// se sale de él (`..`, raíz, prefijo de unidad).
    pub fn inside_workdir(&self, relative: &Path) -> Option<PathBuf> {
        use std::path::Component;
        let relative = relative.strip_prefix(self.workdir()).unwrap_or(relative);
        let inside = relative.components().next().is_some()
            && relative
                .components()
                .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        let in_git_dir = relative
            .components()
            .next()
            .is_some_and(|c| c.as_os_str() == ".git");
        (inside && !in_git_dir).then(|| self.workdir().join(relative))
    }

    /// Crea un archivo vacío (y sus carpetas) en el árbol de trabajo.
    /// Falla si ya existe o si la ruta se sale del repo.
    pub fn create_file(&self, relative: &Path) -> Result<PathBuf> {
        let path = self.inside_workdir(relative).ok_or_else(|| {
            GitError::Backend(format!(
                "ruta fuera del repositorio: {}",
                relative.display()
            ))
        })?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        Ok(path)
    }

    /// Borra un archivo del árbol de trabajo (a la papelera si está
    /// activada). Si estaba en el índice, el borrado queda como cambio.
    pub fn delete_file(&self, relative: &Path) -> Result<()> {
        let path = self.inside_workdir(relative).ok_or_else(|| {
            GitError::Backend(format!(
                "ruta fuera del repositorio: {}",
                relative.display()
            ))
        })?;
        if !path.is_file() {
            return Err(GitError::Backend(format!(
                "no es un archivo: {}",
                relative.display()
            )));
        }
        self.remove(&path)
    }

    fn remove(&self, path: &Path) -> Result<()> {
        if self.use_trash {
            trash::delete(path).map_err(|err| GitError::Backend(format!("{TRASH_FAILED}{err}")))
        } else if path.is_dir() {
            std::fs::remove_dir_all(path).map_err(Into::into)
        } else {
            std::fs::remove_file(path).map_err(Into::into)
        }
    }

    // ── Commits ────────────────────────────────────────────────────────────

    /// Crea un commit con el índice actual y devuelve su OID y la salida
    /// de los hooks.
    pub fn commit(&self, options: &CommitOptions) -> Result<(Oid, CmdOutput)> {
        let mut args = vec!["commit", "--quiet", "--cleanup=strip", "-F", "-"];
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
        let output = self.run(&args, Some(options.message.as_bytes()))?;
        let oid = self
            .head()
            .ok_or_else(|| GitError::Backend("HEAD no apunta a ningún commit".into()))?;
        Ok((oid, output))
    }

    pub fn reset(&self, mode: ResetMode, target: Oid) -> Result<CmdOutput> {
        let mode = match mode {
            ResetMode::Soft => "--soft",
            ResetMode::Mixed => "--mixed",
            ResetMode::Hard => "--hard",
        };
        self.run(&["reset", "-q", mode, &target.to_string()], None)
    }

    /// Mueve una ref con la comprobación de su valor anterior (diario de
    /// operaciones). `new = None` la borra.
    pub fn update_ref(&self, name: &str, new: Option<Oid>, old: Option<Oid>) -> Result<CmdOutput> {
        let mut args: Vec<String> = vec!["update-ref".into(), "-m".into(), "FreeKraken".into()];
        if let Some(new) = new {
            args.push(name.into());
            args.push(new.to_string());
        } else {
            args.push("-d".into());
            args.push(name.into());
        }
        if let Some(old) = old {
            args.push(old.to_string());
        }
        self.run(&args, None)
    }

    /// Ref simbólica a la que apunta HEAD (`refs/heads/main`), o `None` si
    /// está separada.
    pub fn symbolic_head(&self) -> Option<String> {
        self.run(&["symbolic-ref", "-q", "HEAD"], None)
            .ok()
            .map(|o| o.stdout.trim().to_owned())
    }

    // ── Ramas ──────────────────────────────────────────────────────────────

    /// Crea `name` en `start` y, si `checkout`, cambia a ella.
    pub fn create_branch(&self, name: &str, start: &str, checkout: bool) -> Result<CmdOutput> {
        self.check_branch_name(name)?;
        if checkout {
            self.run(
                &["switch", "-q", "-c", name, "--end-of-options", start],
                None,
            )
        } else {
            self.run(&["branch", "--end-of-options", name, start], None)
        }
    }

    /// Cambia a la rama `name` (o a un commit si `detach`). Con
    /// [`LocalChanges::Stash`] los cambios se quedan en un stash de la rama
    /// actual. Al llegar a una rama con el árbol limpio, se vuelve a aplicar
    /// su stash automático, si tiene.
    pub fn checkout(&self, target: &str, detach: bool, changes: LocalChanges) -> Result<CmdOutput> {
        self.checkout_with_progress(
            target,
            detach,
            changes,
            &AtomicBool::new(false),
            &mut |_| {},
        )
    }

    /// Como [`Self::checkout`], informando del avance al actualizar los
    /// archivos (repos grandes, BR-12).
    pub fn checkout_with_progress(
        &self,
        target: &str,
        detach: bool,
        changes: LocalChanges,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        let mut args = vec!["switch", "-q", "--progress"];
        if detach {
            args.push("--detach");
        }
        match changes {
            LocalChanges::Keep => {}
            LocalChanges::Discard => args.push("--discard-changes"),
            LocalChanges::Stash => {
                self.stash_for_branch_change()?;
            }
        }
        args.extend(["--end-of-options", target]);
        let output = self.run_with_progress(&args, cancel, on_progress)?;
        if !detach {
            self.restore_branch_stash(target)?;
        }
        Ok(output)
    }

    /// Guarda los cambios (también los nuevos) en el stash automático de la
    /// rama actual. Devuelve si había algo que guardar.
    pub fn stash_for_branch_change(&self) -> Result<bool> {
        let message = match self.symbolic_head() {
            Some(head) => auto_stash_message(head.strip_prefix("refs/heads/").unwrap_or(&head)),
            None => "FreeKraken: cambios en HEAD separado".to_owned(),
        };
        self.stash_push(Some(&message), true, &[])
    }

    /// Posición del stash automático de `branch`, si tiene.
    pub fn branch_stash(&self, branch: &str) -> Option<usize> {
        let wanted = auto_stash_message(branch);
        let out = self.run(&["stash", "list", "--format=%gs"], None).ok()?;
        out.stdout.lines().position(|subject| {
            // `On <rama>: <mensaje>` (o `WIP on …` sin mensaje).
            subject
                .split_once(": ")
                .is_some_and(|(_, message)| message == wanted)
        })
    }

    /// Si el árbol está limpio, aplica y quita el stash automático de
    /// `branch`. Con conflictos, git deja el stash en la lista.
    pub fn restore_branch_stash(&self, branch: &str) -> Result<bool> {
        let Some(index) = self.branch_stash(branch) else {
            return Ok(false);
        };
        let status = self.run(&["status", "--porcelain", "--untracked-files=all"], None)?;
        if !status.stdout.trim().is_empty() {
            return Ok(false);
        }
        self.stash_pop(index)?;
        Ok(true)
    }

    pub fn rename_branch(&self, old: &str, new: &str) -> Result<CmdOutput> {
        self.check_branch_name(new)?;
        self.run(&["branch", "-m", "--end-of-options", old, new], None)
    }

    pub fn delete_branch(&self, name: &str, force: bool) -> Result<CmdOutput> {
        let flag = if force { "-D" } else { "-d" };
        self.run(&["branch", flag, "--end-of-options", name], None)
    }

    /// Borra las ramas locales cuyo upstream ya no existe en el remoto
    /// (`[gone]` tras un fetch con poda) y que están fusionadas en HEAD. Nunca
    /// la rama actual ni las que tienen commits sin fusionar: se borran con
    /// `git branch -d`. La salida lista las ramas borradas, una por línea.
    /// Las de `keep` no se tocan.
    pub fn prune_gone_branches(&self, keep: &dyn Fn(&str) -> bool) -> Result<CmdOutput> {
        let refs = self.run(
            &[
                "for-each-ref",
                "--format=%(refname:short)%00%(upstream:track)%00%(HEAD)",
                "refs/heads",
            ],
            None,
        )?;
        let deleted: Vec<String> = gone_branches(&refs.stdout)
            .into_iter()
            .filter(|name| !keep(name) && self.delete_branch(name, false).is_ok())
            .collect();
        Ok(CmdOutput {
            stdout: deleted.join("\n"),
            stderr: String::new(),
        })
    }

    /// Fija (o quita, con `None`) la rama remota de `branch`.
    pub fn set_upstream(&self, branch: &str, upstream: Option<&str>) -> Result<CmdOutput> {
        match upstream {
            Some(upstream) => self.run(
                &[
                    "branch",
                    &format!("--set-upstream-to={upstream}"),
                    "--end-of-options",
                    branch,
                ],
                None,
            ),
            None => self.run(
                &["branch", "--unset-upstream", "--end-of-options", branch],
                None,
            ),
        }
    }

    // ── Tags ───────────────────────────────────────────────────────────────

    /// Crea un tag ligero o, con `message`, anotado.
    pub fn create_tag(&self, name: &str, target: &str, message: Option<&str>) -> Result<CmdOutput> {
        self.check_tag_name(name)?;
        match message {
            Some(message) => self.run(
                &["tag", "-a", "-F", "-", "--end-of-options", name, target],
                Some(message.as_bytes()),
            ),
            None => self.run(&["tag", "--end-of-options", name, target], None),
        }
    }

    pub fn delete_tag(&self, name: &str) -> Result<CmdOutput> {
        self.run(&["tag", "-d", "--end-of-options", name], None)
    }

    // ── Stash ──────────────────────────────────────────────────────────────

    /// Guarda los cambios en un stash. Devuelve `false` si no había nada.
    pub fn stash_push(
        &self,
        message: Option<&str>,
        include_untracked: bool,
        paths: &[PathBuf],
    ) -> Result<bool> {
        let before = self.resolve("refs/stash");
        // Sin `-q`: con él, Git calla también el motivo de un fallo (por
        // ejemplo, que la rama aún no tiene commits).
        let mut args: Vec<OsString> = vec!["stash".into(), "push".into()];
        if include_untracked {
            args.push("--include-untracked".into());
        }
        if let Some(message) = message {
            args.push("-m".into());
            args.push(message.into());
        }
        if !paths.is_empty() {
            args.push("--".into());
            args.extend(paths.iter().map(|p| {
                let mut literal = OsString::from(":(literal)");
                literal.push(p.as_os_str());
                literal
            }));
        }
        self.run(&args, None)?;
        Ok(self.resolve("refs/stash") != before)
    }

    pub fn stash_apply(&self, index: usize) -> Result<CmdOutput> {
        self.run(
            &["stash", "apply", "-q", &format!("stash@{{{index}}}")],
            None,
        )
    }

    pub fn stash_pop(&self, index: usize) -> Result<CmdOutput> {
        self.run(&["stash", "pop", "-q", &format!("stash@{{{index}}}")], None)
    }

    pub fn stash_drop(&self, index: usize) -> Result<CmdOutput> {
        self.run(
            &["stash", "drop", "-q", &format!("stash@{{{index}}}")],
            None,
        )
    }

    /// Cambia el mensaje de un stash (se vuelve a guardar arriba del todo).
    /// Conserva la rama en la que se guardó (`On <rama>: …`), como hace Git.
    pub fn stash_rename(&self, index: usize, message: &str) -> Result<()> {
        let oid = self
            .resolve(&format!("stash@{{{index}}}"))
            .ok_or_else(|| GitError::ObjectNotFound(format!("stash@{{{index}}}")))?;
        let branch = self
            .run(&["stash", "list", "--format=%gs"], None)
            .ok()
            .and_then(|out| out.stdout.lines().nth(index).and_then(stash_branch));
        let title = match branch {
            Some(branch) => format!("On {branch}: {message}"),
            None => message.to_owned(),
        };
        self.stash_drop(index)?;
        self.run(&["stash", "store", "-m", &title, &oid.to_string()], None)?;
        Ok(())
    }

    // ── Remotos ────────────────────────────────────────────────────────────

    /// `git fetch` de un remoto (o de todos con `None`).
    pub fn fetch(
        &self,
        remote: Option<&str>,
        prune: bool,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        let mut args = vec!["fetch", "--progress", "--tags"];
        if prune {
            args.push("--prune");
        }
        args.extend(recurse_submodules_flag(
            self.config_get("fetch.recurseSubmodules").as_deref(),
        ));
        match remote {
            Some(remote) => args.extend(["--end-of-options", remote]),
            None => args.push("--all"),
        }
        self.run_with_progress(&args, cancel, on_progress)
    }

    /// Si el repo es un clon superficial (le falta historia).
    pub fn is_shallow(&self) -> Result<bool> {
        let out = self.run(&["rev-parse", "--is-shallow-repository"], None)?;
        Ok(out.stdout.trim() == "true")
    }

    /// Completa la historia de un clon superficial (`fetch --unshallow`).
    pub fn unshallow(
        &self,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        self.run_with_progress(&["fetch", "--progress", "--unshallow"], cancel, on_progress)
    }

    /// `git pull` de la rama actual desde su upstream.
    pub fn pull(
        &self,
        mode: PullMode,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        let mode = match mode {
            PullMode::Merge => "--no-rebase",
            PullMode::FastForwardOnly => "--ff-only",
            PullMode::Rebase => "--rebase",
        };
        let mut args = vec!["pull", "--progress", mode];
        args.extend(recurse_submodules_flag(
            self.config_get("fetch.recurseSubmodules").as_deref(),
        ));
        self.run_with_progress(&args, cancel, on_progress)
    }

    pub fn push(
        &self,
        options: &PushOptions,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        let mut args = vec!["push".to_owned(), "--progress".to_owned()];
        if options.set_upstream {
            args.push("--set-upstream".into());
        }
        if options.force_with_lease {
            args.push("--force-with-lease".into());
        }
        if options.follow_tags {
            args.push("--follow-tags".into());
        }
        let remote_branch = options.remote_branch.as_deref().unwrap_or(&options.branch);
        args.extend([
            "--end-of-options".into(),
            options.remote.clone(),
            format!("refs/heads/{}:refs/heads/{remote_branch}", options.branch),
        ]);
        // La salida del `pre-push` y los avisos del remoto, en vivo.
        self.run_with_output(&args, cancel, on_progress)
    }

    /// Borra una rama del remoto.
    pub fn delete_remote_branch(
        &self,
        remote: &str,
        name: &str,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        self.run_with_progress(
            &[
                "push",
                "--progress",
                "--end-of-options",
                remote,
                &format!(":refs/heads/{name}"),
            ],
            cancel,
            on_progress,
        )
    }

    /// Publica un tag (o lo borra del remoto con `delete`).
    pub fn push_tag(
        &self,
        remote: &str,
        name: &str,
        delete: bool,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        let refspec = if delete {
            format!(":refs/tags/{name}")
        } else {
            format!("refs/tags/{name}:refs/tags/{name}")
        };
        self.run_with_progress(
            &["push", "--progress", "--end-of-options", remote, &refspec],
            cancel,
            on_progress,
        )
    }
}

fn invalid_name(name: &str) -> GitError {
    GitError::Backend(format!("nombre no válido: «{name}»"))
}

/// Valor de `safe.directory` para `path`. En Windows, git compara con
/// barras normales (`C:/ruta`), que es la forma que propone su propio aviso.
pub(crate) fn safe_directory_value(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        windows_safe_directory(&text)
    } else {
        text.into_owned()
    }
}

/// Forma de Windows de [`safe_directory_value`]: sin el prefijo de ruta
/// extendida (`\\?\`), con barras normales y, en una carpeta de red,
/// precedida de `%(prefix)/` (`%(prefix)///servidor/recurso/repo`). Git
/// para Windows toma un valor que empieza por `/` como relativo a su carpeta
/// de instalación; tras `%(prefix)/` una ruta absoluta queda tal cual, y gix
/// la entiende igual.
fn windows_safe_directory(text: &str) -> String {
    if text.starts_with("%(prefix)/") {
        return text.replace('\\', "/");
    }
    let text = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(text).to_owned()
    };
    let text = text.replace('\\', "/");
    if text.starts_with("//") {
        format!("%(prefix)/{text}")
    } else {
        text
    }
}

/// Ramas de la salida de `for-each-ref` (nombre, seguimiento y HEAD
/// separados por NUL) cuyo upstream desapareció, salvo la actual.
fn gone_branches(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split('\0');
            let (name, track, head) = (fields.next()?, fields.next()?, fields.next()?);
            (track == "[gone]" && head != "*").then(|| name.to_owned())
        })
        .collect()
}

/// Rama de un asunto de stash: `On main: …` o `WIP on main: …` → `main`.
fn stash_branch(subject: &str) -> Option<String> {
    let (head, _) = subject.split_once(": ")?;
    head.strip_prefix("On ")
        .or_else(|| head.strip_prefix("WIP on "))
        .map(str::to_owned)
}

#[cfg(test)]
mod safe_directory_tests {
    use super::windows_safe_directory as value;

    #[test]
    fn windows_values_use_the_form_git_expects() {
        assert_eq!(value(r"C:\code\repo"), "C:/code/repo");
        assert_eq!(value(r"\\?\C:\code\repo"), "C:/code/repo");
        assert_eq!(
            value(r"\\?\UNC\wsl.localhost\Ubuntu\root\repo"),
            "%(prefix)///wsl.localhost/Ubuntu/root/repo"
        );
        assert_eq!(value(r"\\srv\share\repo"), "%(prefix)///srv/share/repo");
        // La sugerencia del propio git ya viene con el prefijo.
        assert_eq!(
            value("%(prefix)///srv/share/repo"),
            "%(prefix)///srv/share/repo"
        );
    }
}

#[cfg(test)]
mod flag_tests {
    #[test]
    fn submodules_are_fetched_on_demand_unless_configured() {
        assert_eq!(
            super::recurse_submodules_flag(None),
            Some("--recurse-submodules=on-demand")
        );
        assert_eq!(super::recurse_submodules_flag(Some("false")), None);
    }
}

//! Mutaciones del flujo diario que completan la Fase 2: avance rápido de
//! ramas sin cambiar a ellas (BR-07 y BR-08), gestión de remotos (SYNC-07),
//! stash de lo preparado y aplicar archivos sueltos de un stash (STASH-02) y
//! anotar un tag existente (TAG-01).

use std::ffi::OsString;
use std::path::PathBuf;

use freekraken_git::{GitError, Result};

use crate::runner::{CmdOutput, GitCli};

/// Rama local que avanzó tras el fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FastForwarded {
    pub branch: String,
    pub upstream: String,
}

impl GitCli {
    /// Avanza `branch` hasta `target` sin cambiar a ella, solo si es un
    /// avance rápido. Si `branch` es la rama actual se usa
    /// `merge --ff-only` (actualiza el árbol). Devuelve si se movió.
    pub fn fast_forward_branch(&self, branch: &str, target: &str) -> Result<bool> {
        self.check_branch_name(branch)?;
        let full = format!("refs/heads/{branch}");
        let old = self
            .resolve(&full)
            .ok_or_else(|| GitError::ObjectNotFound(branch.to_owned()))?;
        let new = self
            .resolve(&format!("{target}^{{commit}}"))
            .ok_or_else(|| GitError::ObjectNotFound(target.to_owned()))?;
        if old == new {
            return Ok(false);
        }
        if !self.contains_commit(&old.to_string(), &new.to_string()) {
            return Err(GitError::Backend(format!(
                "{branch} no se puede avanzar hasta {target}: las ramas divergieron"
            )));
        }
        if self.symbolic_head().as_deref() == Some(full.as_str()) {
            self.run(
                &[
                    "merge",
                    "--ff-only",
                    "-q",
                    "--end-of-options",
                    &new.to_string(),
                ],
                None,
            )?;
        } else {
            if self.checked_out_elsewhere(&full) {
                return Err(GitError::Backend(format!(
                    "{branch} está en uso en otro worktree"
                )));
            }
            self.update_ref(&full, Some(new), Some(old))?;
        }
        Ok(true)
    }

    /// Última rama en la que se estuvo, de entre `branches` (las locales), o
    /// la principal si el historial no la recuerda.
    pub fn last_branch(&self, branches: &[String]) -> Option<String> {
        const RECENT: usize = 20;
        (1..=RECENT)
            .map_while(|n| {
                let name = format!("@{{-{n}}}");
                self.run(&["rev-parse", "--abbrev-ref", &name], None).ok()
            })
            .map(|out| out.stdout.trim().to_owned())
            .find(|name| branches.contains(name))
            .or_else(|| {
                ["main", "master", "trunk", "develop"]
                    .iter()
                    .map(|name| (*name).to_owned())
                    .find(|name| branches.contains(name))
            })
            .or_else(|| branches.first().cloned())
    }

    /// Tras un fetch: avanza cada rama local que sigue a un upstream que
    /// está por delante (sin commits propios). La rama actual solo si
    /// `include_current` (el llamador sabe si el árbol está limpio). Las
    /// ramas que no se pueden avanzar se dejan como están.
    pub fn fast_forward_tracking(&self, include_current: bool) -> Result<Vec<FastForwarded>> {
        let out = self.run(
            &[
                "for-each-ref",
                "--format=%(refname:short)%00%(upstream:short)%00%(upstream:track)",
                "refs/heads",
            ],
            None,
        )?;
        let current = self.symbolic_head();
        let mut moved = Vec::new();
        for line in out.stdout.lines() {
            let mut parts = line.split('\0');
            let (Some(branch), Some(upstream), Some(track)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            if upstream.is_empty() || !track.contains("behind") || track.contains("ahead") {
                continue;
            }
            let is_current = current.as_deref() == Some(format!("refs/heads/{branch}").as_str());
            if is_current && !include_current {
                continue;
            }
            match self.fast_forward_branch(branch, upstream) {
                Ok(true) => moved.push(FastForwarded {
                    branch: branch.to_owned(),
                    upstream: upstream.to_owned(),
                }),
                Ok(false) => {}
                Err(err) => tracing::debug!(%err, branch, "no se pudo avanzar la rama"),
            }
        }
        Ok(moved)
    }

    /// `a` es antepasado de `b` (o el mismo commit).
    fn contains_commit(&self, a: &str, b: &str) -> bool {
        matches!(
            self.run_code(&["merge-base", "--is-ancestor", "--end-of-options", a, b]),
            Ok((Some(0), _))
        )
    }

    /// La rama `full` (`refs/heads/x`) está activa en otro worktree.
    fn checked_out_elsewhere(&self, full: &str) -> bool {
        let Ok(out) = self.run(&["worktree", "list", "--porcelain"], None) else {
            return false;
        };
        let here = self.symbolic_head();
        out.stdout
            .lines()
            .filter_map(|l| l.strip_prefix("branch "))
            .any(|b| b == full && here.as_deref() != Some(full))
    }

    // ── Remotos ────────────────────────────────────────────────────────────

    pub fn remote_remove(&self, name: &str) -> Result<CmdOutput> {
        check_remote_name(name)?;
        self.run(&["remote", "remove", "--", name], None)
    }

    pub fn remote_rename(&self, old: &str, new: &str) -> Result<CmdOutput> {
        check_remote_name(old)?;
        check_remote_name(new)?;
        self.run(&["remote", "rename", "--", old, new], None)
    }

    /// Cambia la URL de `name` (la de fetch y la de push si no tiene otra).
    pub fn remote_set_url(&self, name: &str, url: &str) -> Result<CmdOutput> {
        check_remote_name(name)?;
        if url.starts_with('-') || url.trim().is_empty() {
            return Err(GitError::Backend(format!("URL no válida: {url}")));
        }
        self.run(&["remote", "set-url", "--", name, url], None)
    }

    // ── Stash ──────────────────────────────────────────────────────────────

    /// Guarda en un stash solo lo preparado (los bloques o líneas que se
    /// stagearon) y lo quita del índice y del árbol. Devuelve `false` si no
    /// había nada preparado.
    pub fn stash_staged(&self, message: Option<&str>) -> Result<bool> {
        let before = self.resolve("refs/stash");
        let mut args = vec!["stash", "push", "-q", "--staged"];
        if let Some(message) = message {
            args.extend(["-m", message]);
        }
        self.run(&args, None)?;
        Ok(self.resolve("refs/stash") != before)
    }

    /// Aplica al árbol de trabajo los cambios de `paths` que guarda el
    /// stash `index`, sin tocar el resto ni quitar el stash. Usa una mezcla
    /// a tres bandas, así que los cambios locales de esos archivos se
    /// conservan si no chocan. Los archivos nuevos del stash (sin seguir)
    /// se restauran tal cual si no existen.
    pub fn stash_apply_paths(&self, index: usize, paths: &[PathBuf]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let stash = format!("stash@{{{index}}}");
        // Archivos seguidos: mezcla a tres bandas de cada uno (base del
        // stash, lo del stash y lo que hay ahora en el árbol de trabajo).
        for path in paths {
            self.apply_stashed_file(&stash, path)?;
        }
        // Archivos sin seguir: viven en el tercer padre del stash.
        let untracked = format!("{stash}^3");
        if self.resolve(&untracked).is_some() {
            for path in paths {
                let spec = format!("{untracked}:{}", path.to_string_lossy());
                if self.resolve(&spec).is_some() && !self.workdir_path(path).exists() {
                    let blob = self.run_bytes(&["show", &spec])?;
                    let target = self.workdir_path(path);
                    if let Some(parent) = target.parent() {
                        std::fs::create_dir_all(parent).map_err(|err| io_error(&err))?;
                    }
                    std::fs::write(&target, blob).map_err(|err| io_error(&err))?;
                }
            }
        }
        Ok(())
    }

    // ── Tags ───────────────────────────────────────────────────────────────

    /// Convierte un tag ligero en anotado (o cambia el mensaje de uno
    /// anotado), en el mismo commit.
    pub fn annotate_tag(&self, name: &str, message: &str) -> Result<CmdOutput> {
        let target = format!("refs/tags/{name}^{{}}");
        let commit = self
            .resolve(&target)
            .ok_or_else(|| GitError::ObjectNotFound(name.to_owned()))?;
        self.run(
            &[
                "tag",
                "-a",
                "-f",
                "-F",
                "-",
                "--end-of-options",
                name,
                &commit.to_string(),
            ],
            Some(message.as_bytes()),
        )
    }

    /// Ruta en el árbol de trabajo.
    /// Lleva al árbol de trabajo el cambio que `stash` guarda para `path`
    /// (un archivo seguido). Si el archivo también cambió aquí, mezcla los
    /// dos cambios; si chocan, no toca nada y lo dice.
    fn apply_stashed_file(&self, stash: &str, path: &std::path::Path) -> Result<()> {
        let spec = |rev: &str| format!("{rev}:{}", path.to_string_lossy());
        let base = self.resolve(&spec(&format!("{stash}^1")));
        let stashed = self.resolve(&spec(stash));
        if base == stashed {
            return Ok(());
        }
        let target = self.workdir_path(path);
        let current = std::fs::read(&target).ok();
        let blob = |id: Option<freekraken_git::Oid>| -> Result<Option<Vec<u8>>> {
            id.map(|id| self.run_bytes(&["cat-file", "blob", &id.to_string()]))
                .transpose()
        };
        let (base_bytes, stashed_bytes) = (blob(base)?, blob(stashed)?);
        if current == stashed_bytes {
            return Ok(());
        }
        let conflict = || {
            GitError::Backend(format!(
                "el cambio del stash en {} choca con el del árbol de trabajo",
                path.display()
            ))
        };
        let merged = if current == base_bytes {
            stashed_bytes
        } else {
            let (Some(base), Some(stashed), Some(_)) = (base, stashed, &current) else {
                return Err(conflict());
            };
            let mut hash: Vec<OsString> = vec!["hash-object".into(), "-w".into(), "--".into()];
            hash.push(path.as_os_str().to_owned());
            let ours = self.run(&hash, None)?.stdout.trim().to_owned();
            let (code, out) = self.run_code(&[
                "merge-file",
                "-p",
                "--object-id",
                &ours,
                &base.to_string(),
                &stashed.to_string(),
            ])?;
            if code != Some(0) {
                return Err(conflict());
            }
            Some(out.stdout.into_bytes())
        };
        match merged {
            Some(bytes) => {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent).map_err(|err| io_error(&err))?;
                }
                std::fs::write(&target, bytes).map_err(|err| io_error(&err))
            }
            None => match std::fs::remove_file(&target) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(io_error(&err)),
                _ => Ok(()),
            },
        }
    }

    /// De `paths` (relativas al árbol de trabajo), los archivos que pesan
    /// más de `limit` bytes y no van por Git LFS (atributo `filter=lfs`),
    /// con su tamaño. Solo pregunta a git por los atributos si hay alguno
    /// grande.
    pub fn large_files(&self, paths: &[PathBuf], limit: u64) -> Vec<(PathBuf, u64)> {
        let large: Vec<(PathBuf, u64)> = paths
            .iter()
            .filter_map(|path| {
                let meta = std::fs::symlink_metadata(self.workdir_path(path)).ok()?;
                (meta.is_file() && meta.len() > limit).then(|| (path.clone(), meta.len()))
            })
            .collect();
        if large.is_empty() {
            return large;
        }
        let mut args: Vec<std::ffi::OsString> = ["check-attr", "-z", "filter", "--"]
            .iter()
            .map(std::ffi::OsString::from)
            .collect();
        args.extend(large.iter().map(|(p, _)| p.as_os_str().to_owned()));
        let lfs: Vec<PathBuf> = self.run(&args, None).map_or_else(
            |_| Vec::new(),
            |out| {
                let fields: Vec<&str> = out.stdout.split('\0').collect();
                fields
                    .chunks(3)
                    .filter(|f| f.len() == 3 && f[2] == "lfs")
                    .map(|f| PathBuf::from(f[0]))
                    .collect()
            },
        );
        large
            .into_iter()
            .filter(|(p, _)| !lfs.contains(p))
            .collect()
    }

    fn workdir_path(&self, path: &std::path::Path) -> PathBuf {
        self.workdir().join(path)
    }
}

fn check_remote_name(name: &str) -> Result<()> {
    if name.is_empty() || name.starts_with('-') || name.contains(char::is_whitespace) {
        return Err(GitError::Backend(format!(
            "nombre de remoto no válido: {name}"
        )));
    }
    Ok(())
}

/// Archivo de bloqueo (`…/index.lock`, `…/HEAD.lock`, …) que impidió la
/// operación de `error` y que sigue existiendo: otro git lo tiene abierto o
/// terminó mal y lo dejó. git traduce el resto del mensaje, así que se busca
/// la ruta entre comillas que acaba en `.lock`.
pub fn stale_lock_file(error: &str) -> Option<std::path::PathBuf> {
    error
        .split('\'')
        .map(std::path::PathBuf::from)
        .find(|path| {
            path.extension().is_some_and(|ext| ext == "lock")
                && path.is_absolute()
                && path.is_file()
        })
}

fn io_error(err: &std::io::Error) -> GitError {
    GitError::Backend(err.to_string())
}

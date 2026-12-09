//! Lo necesario para deshacer las operaciones que no mueven ramas ni tags
//! locales (OP-13): descartar, borrar un stash, quitar un remoto y borrar
//! una rama remota.
//!
//! Antes de la operación se guarda lo que se va a perder. El contenido de
//! los archivos descartados va a la base de objetos del repo como blobs
//! sueltos: git los limpia solo pasadas unas semanas.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use freekraken_git::{GitError, Oid, Result};

use crate::progress::Progress;
use crate::runner::{CmdOutput, GitCli};

/// Por encima de este tamaño total, un descarte no se guarda (los archivos
/// siguen en la papelera).
const MAX_SAVED_BYTES: u64 = 256 * 1024 * 1024;

/// Rutas por cada llamada a `git hash-object`.
const HASH_CHUNK: usize = 200;

/// Contenido guardado de un archivo del árbol de trabajo.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SavedContent {
    blob: Oid,
    symlink: bool,
    /// Permisos de Unix (en Windows, siempre 0).
    mode: u32,
}

/// Archivo descartado: cómo estaba y cómo quedó (`None`: no existía).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedFile {
    path: PathBuf,
    before: Option<SavedContent>,
    after: Option<SavedContent>,
}

/// Lo que hace falta para deshacer y rehacer una operación.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rescue {
    Discard {
        tracked: Vec<PathBuf>,
        untracked: Vec<PathBuf>,
        files: Vec<SavedFile>,
    },
    /// Parche que se quitó del árbol de trabajo.
    Patch(Vec<u8>),
    Stash {
        oid: Oid,
        message: String,
    },
    RemoteBranch {
        remote: String,
        name: String,
        oid: Oid,
    },
    Remote {
        name: String,
        /// Configuración del remoto y de las ramas que lo seguían.
        config: Vec<(String, String)>,
        /// Ramas remotas: nombre, destino y, si es simbólica, a cuál apunta.
        refs: Vec<(String, Oid, Option<String>)>,
    },
}

impl Rescue {
    /// Deshacer o rehacer usa la red.
    pub fn is_network(&self) -> bool {
        matches!(self, Rescue::RemoteBranch { .. })
    }
}

fn parse_oid(text: &str) -> Result<Oid> {
    text.trim()
        .parse()
        .map_err(|err| GitError::Backend(format!("{err}")))
}

fn changed_since(path: &Path) -> GitError {
    GitError::Backend(format!(
        "{} cambió después de la operación; no se puede deshacer",
        path.display()
    ))
}

#[cfg(unix)]
fn mode_of(meta: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    meta.permissions().mode() & 0o7777
}

#[cfg(not(unix))]
fn mode_of(_: &std::fs::Metadata) -> u32 {
    0
}

#[cfg(unix)]
fn link_target(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::os::unix::ffi::OsStringExt as _;
    Ok(std::fs::read_link(path)?.into_os_string().into_vec())
}

#[cfg(not(unix))]
fn link_target(path: &Path) -> std::io::Result<Vec<u8>> {
    Ok(std::fs::read_link(path)?
        .to_string_lossy()
        .into_owned()
        .into_bytes())
}

#[cfg(unix)]
fn create_link(target: &[u8], path: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt as _;
    std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(target), path)
}

#[cfg(not(unix))]
fn create_link(target: &[u8], path: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(String::from_utf8_lossy(target).as_ref(), path)
}

fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

impl GitCli {
    /// Contenido actual de `paths` (`None` en los que no existen). Con
    /// `write`, además queda guardado en el repo. Devuelve `None` si hay
    /// algo que no se puede guardar (una carpeta) o es demasiado grande.
    fn contents(
        &self,
        paths: &[PathBuf],
        write: bool,
    ) -> Result<Option<Vec<Option<SavedContent>>>> {
        let mut found: Vec<Option<SavedContent>> = vec![None; paths.len()];
        let mut regular: Vec<(usize, u32)> = Vec::new();
        let mut total = 0;
        for (ix, path) in paths.iter().enumerate() {
            let full = self.workdir().join(path);
            let Ok(meta) = full.symlink_metadata() else {
                continue;
            };
            if meta.is_dir() {
                return Ok(None);
            }
            total += meta.len();
            if write && total > MAX_SAVED_BYTES {
                return Ok(None);
            }
            if meta.file_type().is_symlink() {
                let target = link_target(&full)?;
                let mut args = vec!["hash-object", "--stdin"];
                if write {
                    args.push("-w");
                }
                let out = self.run(&args, Some(&target))?;
                found[ix] = Some(SavedContent {
                    blob: parse_oid(&out.stdout)?,
                    symlink: true,
                    mode: 0,
                });
            } else {
                regular.push((ix, mode_of(&meta)));
            }
        }
        for chunk in regular.chunks(HASH_CHUNK) {
            // Los bytes tal cual: sin filtros de fin de línea ni de LFS.
            let mut args: Vec<std::ffi::OsString> =
                vec!["hash-object".into(), "--no-filters".into()];
            if write {
                args.push("-w".into());
            }
            args.push("--".into());
            args.extend(
                chunk
                    .iter()
                    .map(|(ix, _)| paths[*ix].clone().into_os_string()),
            );
            let out = self.run(&args, None)?;
            let mut blobs = out.stdout.lines();
            for (ix, mode) in chunk {
                let blob = blobs
                    .next()
                    .ok_or_else(|| GitError::Backend("hash-object sin resultado".into()))?;
                found[*ix] = Some(SavedContent {
                    blob: parse_oid(blob)?,
                    symlink: false,
                    mode: *mode,
                });
            }
        }
        Ok(Some(found))
    }

    /// Guarda lo que se perdería al descartar. `None` si no se puede
    /// guardar: el descarte sigue yendo a la papelera.
    pub fn rescue_discard(
        &self,
        tracked: &[PathBuf],
        untracked: &[PathBuf],
    ) -> Result<Option<Rescue>> {
        let paths: Vec<PathBuf> = tracked.iter().chain(untracked).cloned().collect();
        let Some(before) = self.contents(&paths, true)? else {
            return Ok(None);
        };
        Ok(Some(Rescue::Discard {
            tracked: tracked.to_vec(),
            untracked: untracked.to_vec(),
            files: paths
                .into_iter()
                .zip(before)
                .map(|(path, before)| SavedFile {
                    path,
                    before,
                    after: None,
                })
                .collect(),
        }))
    }

    /// Completa lo guardado con el estado en que quedó todo tras la
    /// operación, para no pisar después cambios nuevos.
    pub fn rescue_settle(&self, rescue: &mut Rescue) -> Result<()> {
        if let Rescue::Discard { files, .. } = rescue {
            let paths: Vec<PathBuf> = files.iter().map(|f| f.path.clone()).collect();
            let after = self.contents(&paths, false)?.unwrap_or_default();
            for (file, after) in files.iter_mut().zip(after) {
                file.after = after;
            }
        }
        Ok(())
    }

    /// Stash `index`, para volver a guardarlo si se borra.
    pub fn rescue_stash(&self, index: usize) -> Result<Option<Rescue>> {
        Ok(self
            .stash_entries()?
            .into_iter()
            .nth(index)
            .map(|(oid, message)| Rescue::Stash { oid, message }))
    }

    /// Rama `name` de `remote`, donde se vio por última vez.
    pub fn rescue_remote_branch(&self, remote: &str, name: &str) -> Option<Rescue> {
        let oid = self.resolve(&format!("refs/remotes/{remote}/{name}"))?;
        Some(Rescue::RemoteBranch {
            remote: remote.to_owned(),
            name: name.to_owned(),
            oid,
        })
    }

    /// Configuración y ramas del remoto `name`.
    pub fn rescue_remote(&self, name: &str) -> Result<Rescue> {
        let all = self.local_config()?;
        let prefix = format!("remote.{name}.");
        let followers: Vec<&str> = all
            .iter()
            .filter(|(key, value)| value == name && key.starts_with("branch."))
            .filter_map(|(key, _)| key.strip_suffix(".remote"))
            .collect();
        let config = all
            .iter()
            .filter(|(key, value)| {
                key.starts_with(&prefix)
                    || (value == name
                        && (key == "remote.pushdefault"
                            || (key.starts_with("branch.") && key.ends_with(".pushremote"))))
                    || followers.iter().any(|branch| {
                        key.strip_prefix(branch)
                            .is_some_and(|rest| matches!(rest, ".remote" | ".merge"))
                    })
            })
            .cloned()
            .collect();
        let out = self.run(
            &[
                "for-each-ref",
                "--format=%(objectname) %(refname) %(symref)",
                &format!("refs/remotes/{name}/"),
            ],
            None,
        )?;
        let refs = out
            .stdout
            .lines()
            .filter_map(|line| {
                let mut parts = line.splitn(3, ' ');
                let oid = parts.next()?.parse().ok()?;
                let refname = parts.next()?.to_owned();
                let symref = parts.next().filter(|s| !s.is_empty()).map(str::to_owned);
                Some((refname, oid, symref))
            })
            .collect();
        Ok(Rescue::Remote {
            name: name.to_owned(),
            config,
            refs,
        })
    }

    /// Deshace la operación de la que se guardó `rescue`.
    pub fn rescue_undo(
        &self,
        rescue: &Rescue,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        match rescue {
            Rescue::Discard { files, .. } => {
                self.expect_contents(files, |file| file.after.as_ref())?;
                for file in files {
                    self.put_content(&file.path, file.before.as_ref())?;
                }
                Ok(CmdOutput::default())
            }
            Rescue::Patch(patch) => self.apply_patch(patch, false, false),
            Rescue::Stash { oid, message } => {
                self.run(&["stash", "store", "-m", message, &oid.to_string()], None)
            }
            Rescue::RemoteBranch { remote, name, oid } => self.run_with_progress(
                &[
                    "push",
                    "--progress",
                    // Solo si nadie la volvió a crear entretanto.
                    &format!("--force-with-lease=refs/heads/{name}:"),
                    "--end-of-options",
                    remote,
                    &format!("{oid}:refs/heads/{name}"),
                ],
                cancel,
                on_progress,
            ),
            Rescue::Remote { name, config, refs } => {
                let current = self.local_config()?;
                let prefix = format!("remote.{name}.");
                if current.iter().any(|(key, _)| key.starts_with(&prefix)) {
                    return Err(GitError::Backend(format!(
                        "ya existe otro remoto {name}; no se puede deshacer"
                    )));
                }
                for (key, value) in config {
                    if !current.contains(&(key.clone(), value.clone())) {
                        self.run(&["config", "--local", "--add", key, value], None)?;
                    }
                }
                for (refname, oid, _) in refs.iter().filter(|(_, _, symref)| symref.is_none()) {
                    self.update_ref(refname, Some(*oid), None)?;
                }
                for (refname, _, symref) in refs {
                    if let Some(target) = symref {
                        self.run(&["symbolic-ref", refname, target], None)?;
                    }
                }
                Ok(CmdOutput::default())
            }
        }
    }

    /// Repite la operación deshecha.
    pub fn rescue_redo(
        &self,
        rescue: &Rescue,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        match rescue {
            Rescue::Discard {
                tracked,
                untracked,
                files,
            } => {
                self.expect_contents(files, |file| file.before.as_ref())?;
                self.discard(tracked, untracked)
                    .map(|()| CmdOutput::default())
            }
            Rescue::Patch(patch) => self.apply_patch(patch, false, true),
            Rescue::Stash { oid, .. } => {
                let index = self
                    .stash_entries()?
                    .iter()
                    .position(|(other, _)| other == oid)
                    .ok_or_else(|| GitError::ObjectNotFound(oid.to_string()))?;
                self.stash_drop(index)
            }
            Rescue::RemoteBranch { remote, name, oid } => self.run_with_progress(
                &[
                    "push",
                    "--progress",
                    &format!("--force-with-lease=refs/heads/{name}:{oid}"),
                    "--end-of-options",
                    remote,
                    &format!(":refs/heads/{name}"),
                ],
                cancel,
                on_progress,
            ),
            Rescue::Remote { name, .. } => self.remote_remove(name),
        }
    }

    /// Falla, sin tocar nada, si algún archivo no está como se espera.
    fn expect_contents(
        &self,
        files: &[SavedFile],
        expected: impl Fn(&SavedFile) -> Option<&SavedContent>,
    ) -> Result<()> {
        let paths: Vec<PathBuf> = files.iter().map(|f| f.path.clone()).collect();
        let current = self.contents(&paths, false)?;
        let Some(current) = current else {
            return Err(changed_since(self.workdir()));
        };
        for (file, now) in files.iter().zip(&current) {
            if now.as_ref().map(|c| c.blob) != expected(file).map(|c| c.blob) {
                return Err(changed_since(&file.path));
            }
        }
        Ok(())
    }

    /// Deja `path` con `content` (o lo quita, sin contenido).
    fn put_content(&self, path: &Path, content: Option<&SavedContent>) -> Result<()> {
        let full = self.workdir().join(path);
        let exists = full.symlink_metadata().is_ok();
        let Some(content) = content else {
            if exists {
                std::fs::remove_file(&full)?;
            }
            return Ok(());
        };
        let bytes = self.run_bytes(&["cat-file", "blob", &content.blob.to_string()])?;
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if content.symlink {
            if exists {
                std::fs::remove_file(&full)?;
            }
            create_link(&bytes, &full)?;
        } else {
            if full.is_symlink() {
                std::fs::remove_file(&full)?;
            }
            std::fs::write(&full, bytes)?;
            set_mode(&full, content.mode)?;
        }
        Ok(())
    }

    /// Stashes del más nuevo al más viejo, con su mensaje.
    fn stash_entries(&self) -> Result<Vec<(Oid, String)>> {
        let out = self.run(&["stash", "list", "--format=%H %gs"], None)?;
        Ok(out
            .stdout
            .lines()
            .filter_map(|line| {
                let (oid, message) = line.split_once(' ')?;
                Some((oid.parse().ok()?, message.to_owned()))
            })
            .collect())
    }

    /// Configuración propia del repo, clave a clave.
    fn local_config(&self) -> Result<Vec<(String, String)>> {
        let out = self.run(&["config", "--local", "--null", "--list"], None)?;
        Ok(out
            .stdout
            .split('\0')
            .filter(|entry| !entry.is_empty())
            .map(|entry| {
                let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
                (key.to_owned(), value.to_owned())
            })
            .collect())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;

    use freekraken_test_support::TestRepo;
    use pretty_assertions::assert_eq;

    use super::Rescue;
    use crate::GitCli;

    fn cli(repo: &TestRepo) -> GitCli {
        repo.isolated_env()
            .into_iter()
            .fold(GitCli::new(repo.path()).without_trash(), |git, (k, v)| {
                git.with_env(k, v)
            })
    }

    fn undo(git: &GitCli, rescue: &Rescue) -> freekraken_git::Result<()> {
        git.rescue_undo(rescue, &AtomicBool::new(false), &mut |_| {})
            .map(drop)
    }

    fn redo(git: &GitCli, rescue: &Rescue) -> freekraken_git::Result<()> {
        git.rescue_redo(rescue, &AtomicBool::new(false), &mut |_| {})
            .map(drop)
    }

    #[test]
    fn a_discard_comes_back_byte_by_byte() {
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        repo.commit("b.txt", "b\n", "Otro");
        let git = cli(&repo);
        repo.write("a.txt", "cambiado\r\nsin fin de línea");
        repo.write("dir/nuevo.txt", "nuevo\n");
        std::fs::remove_file(repo.path().join("b.txt")).unwrap();
        let tracked = [PathBuf::from("a.txt"), PathBuf::from("b.txt")];
        let untracked = [PathBuf::from("dir/nuevo.txt")];
        let status = repo.git(&["status", "--porcelain", "-uall"]);

        let mut rescue = git.rescue_discard(&tracked, &untracked).unwrap().unwrap();
        git.discard(&tracked, &untracked).unwrap();
        git.rescue_settle(&mut rescue).unwrap();
        assert_eq!(repo.git(&["status", "--porcelain"]), "");

        undo(&git, &rescue).unwrap();
        assert_eq!(repo.git(&["status", "--porcelain", "-uall"]), status);
        let text = std::fs::read_to_string(repo.path().join("a.txt")).unwrap();
        assert_eq!(text, "cambiado\r\nsin fin de línea");

        redo(&git, &rescue).unwrap();
        assert_eq!(repo.git(&["status", "--porcelain"]), "");

        // Con cambios nuevos encima no se pisa nada.
        repo.write("a.txt", "otra cosa\n");
        assert!(undo(&git, &rescue).is_err());
        let text = std::fs::read_to_string(repo.path().join("a.txt")).unwrap();
        assert_eq!(text, "otra cosa\n");
        assert!(!repo.path().join("dir/nuevo.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_discard_keeps_links_and_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        let git = cli(&repo);
        repo.write("guion.sh", "#!/bin/sh\n");
        let script = repo.path().join("guion.sh");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("a.txt", repo.path().join("enlace")).unwrap();
        let untracked = [PathBuf::from("guion.sh"), PathBuf::from("enlace")];

        let mut rescue = git.rescue_discard(&[], &untracked).unwrap().unwrap();
        git.discard(&[], &untracked).unwrap();
        git.rescue_settle(&mut rescue).unwrap();
        undo(&git, &rescue).unwrap();
        assert_eq!(
            script.metadata().unwrap().permissions().mode() & 0o777,
            0o755
        );
        let link = std::fs::read_link(repo.path().join("enlace")).unwrap();
        assert_eq!(link, PathBuf::from("a.txt"));
    }

    #[test]
    fn a_dropped_stash_is_stored_again() {
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        let git = cli(&repo);
        for text in ["uno", "dos"] {
            repo.write("a.txt", text);
            git.stash_push(Some(text), false, &[]).unwrap();
        }
        let before = repo.git(&["stash", "list", "--format=%H %gs"]);
        let rescue = git.rescue_stash(1).unwrap().unwrap();
        git.stash_drop(1).unwrap();
        undo(&git, &rescue).unwrap();
        let mut sorted: Vec<&str> = before.lines().collect();
        sorted.reverse();
        let after = repo.git(&["stash", "list", "--format=%H %gs"]);
        assert_eq!(after.lines().collect::<Vec<_>>(), sorted);
        redo(&git, &rescue).unwrap();
        assert_eq!(repo.git(&["stash", "list"]).lines().count(), 1);
        assert_eq!(git.rescue_stash(5).unwrap(), None);
    }

    #[test]
    fn a_removed_remote_returns_with_its_branches() {
        let origin = TestRepo::new();
        origin.commit("a.txt", "a\n", "Base");
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        let git = cli(&repo);
        let url = origin.path().display().to_string();
        repo.git(&["remote", "add", "origin", &url]);
        repo.git(&["fetch", "-q", "origin"]);
        repo.git(&["remote", "set-head", "origin", "main"]);
        repo.git(&["branch", "-q", "--track", "sigue", "origin/main"]);
        repo.git(&["config", "remote.pushDefault", "origin"]);
        let refs = repo.git(&["for-each-ref"]);
        let sorted_config = || {
            let mut lines: Vec<String> = repo
                .git(&["config", "--local", "--list"])
                .lines()
                .map(str::to_owned)
                .collect();
            lines.sort();
            lines
        };
        let config = sorted_config();

        let rescue = git.rescue_remote("origin").unwrap();
        git.remote_remove("origin").unwrap();
        undo(&git, &rescue).unwrap();
        assert_eq!(repo.git(&["for-each-ref"]), refs);
        assert_eq!(sorted_config(), config);
        assert!(undo(&git, &rescue).is_err(), "ya está puesto");
        redo(&git, &rescue).unwrap();
        assert_eq!(repo.git(&["remote"]), "");
    }

    #[test]
    fn a_deleted_remote_branch_is_pushed_again() {
        let origin = tempfile::tempdir().unwrap();
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        let git = cli(&repo);
        let url = origin.path().display().to_string();
        repo.git(&["init", "-q", "--bare", &url]);
        repo.git(&["remote", "add", "origin", &url]);
        repo.git(&["push", "-q", "origin", "main:refs/heads/tema"]);
        let remote = || repo.git(&["ls-remote", "--heads", "origin"]);
        let before = remote();

        let rescue = git.rescue_remote_branch("origin", "tema").unwrap();
        git.delete_remote_branch("origin", "tema", &AtomicBool::new(false), &mut |_| {})
            .unwrap();
        assert_eq!(remote(), "");
        undo(&git, &rescue).unwrap();
        assert_eq!(remote(), before);
        redo(&git, &rescue).unwrap();
        assert_eq!(remote(), "");
        // Si alguien la volvió a crear, no se pisa.
        repo.commit("b.txt", "b\n", "Otro");
        repo.git(&["push", "-q", "origin", "main:refs/heads/tema"]);
        assert!(undo(&git, &rescue).is_err());
        assert!(git.rescue_remote_branch("origin", "no").is_none());
    }
}

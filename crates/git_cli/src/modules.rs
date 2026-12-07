//! Estado de cada submódulo y Git LFS desde la interfaz: patrones seguidos
//! y bloqueos de archivos (SUB-01, SUB-02, LFS-02).

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use freekraken_git::{GitError, Oid, Result};

use crate::progress::Progress;
use crate::runner::{CmdOutput, GitCli};

/// En qué punto está un submódulo respecto a lo registrado en el padre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmoduleState {
    /// Declarado pero sin clonar (`git submodule update --init`).
    Uninitialized,
    /// En el commit que registra el padre.
    UpToDate,
    /// En otro commit: falta registrarlo en el padre o volver al registrado.
    OutOfSync,
    /// Con conflictos de merge en el padre.
    Conflicted,
}

/// Una línea de `git submodule status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmoduleStatus {
    pub path: PathBuf,
    pub state: SubmoduleState,
    /// Commit que tiene sacado (o el registrado, si no está inicializado).
    pub commit: Option<Oid>,
}

/// Analiza la salida de `git submodule status`: un carácter de estado, el
/// SHA, la ruta y (opcional) la descripción entre paréntesis.
pub fn parse_submodule_status(output: &str) -> Vec<SubmoduleStatus> {
    output
        .lines()
        .filter_map(|line| {
            let mut chars = line.chars();
            let state = match chars.next()? {
                '-' => SubmoduleState::Uninitialized,
                '+' => SubmoduleState::OutOfSync,
                'U' => SubmoduleState::Conflicted,
                ' ' => SubmoduleState::UpToDate,
                _ => return None,
            };
            let rest = chars.as_str();
            let (sha, rest) = rest.split_once(' ')?;
            // La descripción (`(v1.0)`) va tras la ruta, separada por un espacio.
            let path = match rest.rfind(" (") {
                Some(at) if rest.ends_with(')') => &rest[..at],
                _ => rest,
            };
            Some(SubmoduleStatus {
                path: PathBuf::from(path),
                state,
                commit: sha.parse().ok().filter(|o: &Oid| !o.is_zero()),
            })
        })
        .collect()
}

/// Un archivo bloqueado en el servidor LFS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LfsLock {
    pub id: String,
    pub path: PathBuf,
    pub owner: String,
}

/// Analiza `git lfs locks --json`.
pub fn parse_lfs_locks(json: &str) -> Result<Vec<LfsLock>> {
    #[derive(serde::Deserialize)]
    struct Owner {
        #[serde(default)]
        name: String,
    }
    #[derive(serde::Deserialize)]
    struct Raw {
        id: String,
        path: String,
        owner: Option<Owner>,
    }
    let raw: Vec<Raw> = serde_json::from_str(json.trim())
        .map_err(|err| GitError::Backend(format!("git lfs locks: {err}")))?;
    Ok(raw
        .into_iter()
        .map(|r| LfsLock {
            id: r.id,
            path: PathBuf::from(r.path),
            owner: r.owner.map_or_default(|o| o.name),
        })
        .collect())
}

/// Patrones con `filter=lfs` en un `.gitattributes`.
pub fn lfs_patterns_in(attributes: &str) -> Vec<String> {
    attributes
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            // Un patrón con espacios va entre comillas.
            let (pattern, attrs) = match line.strip_prefix('"') {
                Some(quoted) => quoted.split_once('"')?,
                None => line.split_once(char::is_whitespace)?,
            };
            attrs
                .split_whitespace()
                .any(|attr| attr == "filter=lfs")
                .then(|| pattern.to_owned())
        })
        .collect()
}

/// Un patrón o una ruta que se pasa a `git lfs` no puede parecer una opción.
fn check_lfs_arg(arg: &str) -> Result<()> {
    if arg.is_empty() || arg.starts_with('-') {
        return Err(GitError::Backend(format!("argumento no válido: {arg}")));
    }
    Ok(())
}

impl GitCli {
    /// Estado de cada submódulo (sin recorrer los anidados).
    pub fn submodule_status(&self) -> Result<Vec<SubmoduleStatus>> {
        let out = self.run(&["submodule", "status"], None)?;
        Ok(parse_submodule_status(&out.stdout))
    }

    /// Inicializa (si hace falta) y lleva el submódulo `path` al commit que
    /// registra el padre.
    pub fn submodule_update_path(
        &self,
        path: &Path,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        let mut args: Vec<std::ffi::OsString> = ["submodule", "update", "--init", "--recursive"]
            .map(Into::into)
            .into();
        args.push("--progress".into());
        args.push("--".into());
        args.push(path.as_os_str().to_owned());
        self.run_with_progress(&args, cancel, on_progress)
    }

    /// Patrones que sigue LFS en el `.gitattributes` de la raíz.
    pub fn lfs_tracked_patterns(&self) -> Vec<String> {
        std::fs::read_to_string(self.workdir().join(".gitattributes"))
            .map_or_default(|text| lfs_patterns_in(&text))
    }

    /// Sigue `pattern` con LFS (lo añade a `.gitattributes`).
    pub fn lfs_track(&self, pattern: &str) -> Result<CmdOutput> {
        check_lfs_arg(pattern)?;
        self.run(&["lfs", "track", pattern], None)
    }

    /// Deja de seguir `pattern` con LFS.
    pub fn lfs_untrack(&self, pattern: &str) -> Result<CmdOutput> {
        check_lfs_arg(pattern)?;
        self.run(&["lfs", "untrack", pattern], None)
    }

    /// Bloqueos del remoto (necesita red).
    pub fn lfs_locks(&self) -> Result<Vec<LfsLock>> {
        let out = self.run(&["lfs", "locks", "--json"], None)?;
        parse_lfs_locks(&out.stdout)
    }

    /// Bloquea `path` en el servidor LFS.
    pub fn lfs_lock(&self, path: &Path) -> Result<CmdOutput> {
        let arg = path.to_string_lossy();
        check_lfs_arg(&arg)?;
        self.run(&["lfs", "lock", &arg], None)
    }

    /// Desbloquea `path`; con `force`, también el bloqueo de otra persona.
    pub fn lfs_unlock(&self, path: &Path, force: bool) -> Result<CmdOutput> {
        let arg = path.to_string_lossy();
        check_lfs_arg(&arg)?;
        let mut args = vec!["lfs", "unlock"];
        if force {
            args.push("--force");
        }
        args.push(&arg);
        self.run(&args, None)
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

    #[test]
    fn parses_submodule_status_lines() {
        let sha = "1".repeat(40);
        let out = format!(
            "-{sha} libs/sin iniciar\n {sha} vendor/ok (v1.0)\n+{sha} vendor/otro (heads/main)\nU{} conflicto\n",
            "0".repeat(40)
        );
        let parsed = parse_submodule_status(&out);
        let states: Vec<_> = parsed
            .iter()
            .map(|s| (s.path.display().to_string(), s.state))
            .collect();
        assert_eq!(
            states,
            vec![
                ("libs/sin iniciar".to_owned(), SubmoduleState::Uninitialized),
                ("vendor/ok".to_owned(), SubmoduleState::UpToDate),
                ("vendor/otro".to_owned(), SubmoduleState::OutOfSync),
                ("conflicto".to_owned(), SubmoduleState::Conflicted),
            ]
        );
        assert_eq!(parsed[0].commit, sha.parse().ok());
        assert_eq!(parsed[3].commit, None);
    }

    #[test]
    fn reads_the_state_of_real_submodules() {
        let lib = TestRepo::new();
        lib.commit("lib.txt", "1\n", "Lib");
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        let url = lib.path().display().to_string();
        repo.git(&[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--quiet",
            &url,
            "libs/lib",
        ]);
        repo.commit_staged("Añade lib");
        let git = cli(&repo);
        let status = git.submodule_status().unwrap();
        assert_eq!(status.len(), 1);
        assert_eq!(status[0].state, SubmoduleState::UpToDate);

        // Un commit nuevo dentro del submódulo lo desincroniza.
        repo.git(&[
            "-C",
            "libs/lib",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "Más",
        ]);
        assert_eq!(
            git.submodule_status().unwrap()[0].state,
            SubmoduleState::OutOfSync
        );
        // Volver a lo registrado lo sincroniza.
        let never = AtomicBool::new(false);
        git.clone()
            .with_env("GIT_CONFIG_COUNT", "1")
            .with_env("GIT_CONFIG_KEY_0", "protocol.file.allow")
            .with_env("GIT_CONFIG_VALUE_0", "always")
            .submodule_update_path(Path::new("libs/lib"), &never, &mut |_| {})
            .unwrap();
        assert_eq!(
            git.submodule_status().unwrap()[0].state,
            SubmoduleState::UpToDate
        );
    }

    #[test]
    fn parses_lfs_locks() {
        let json = r#"[{"id":"7","path":"arte/logo.psd","owner":{"name":"Ana"},"locked_at":"2026-01-01T00:00:00Z"}]"#;
        assert_eq!(
            parse_lfs_locks(json).unwrap(),
            vec![LfsLock {
                id: "7".into(),
                path: PathBuf::from("arte/logo.psd"),
                owner: "Ana".into(),
            }]
        );
        assert_eq!(parse_lfs_locks("[]").unwrap(), vec![]);
        assert!(parse_lfs_locks("no es json").is_err());
    }

    #[test]
    fn finds_lfs_patterns_in_gitattributes() {
        let text = "# arte\n*.psd filter=lfs diff=lfs merge=lfs -text\n*.txt text\n\"*.big file\" filter=lfs\n";
        assert_eq!(lfs_patterns_in(text), vec!["*.psd", "*.big file"]);
    }

    #[test]
    fn tracks_and_untracks_patterns_when_lfs_is_installed() {
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        let git = cli(&repo);
        if git.run(&["lfs", "version"], None).is_err() {
            return;
        }
        assert!(git.lfs_track("-x").is_err());
        git.lfs_track("*.psd").unwrap();
        assert_eq!(git.lfs_tracked_patterns(), vec!["*.psd"]);
        git.lfs_untrack("*.psd").unwrap();
        assert!(git.lfs_tracked_patterns().is_empty());
    }
}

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

/// URL y rama que declara un submódulo en `.gitmodules`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubmoduleConfig {
    pub url: Option<String>,
    pub branch: Option<String>,
}

/// Estado de los filtros de Git LFS en la configuración de git (los que
/// escribe `git lfs install`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LfsFilters {
    /// Con los valores de la versión actual de Git LFS.
    Current,
    /// Sin filtros: Git LFS no está inicializado.
    Missing,
    /// Con valores de una versión antigua (`git lfs install` los actualiza).
    Outdated,
    /// Con valores que no son de Git LFS (hace falta `--force`).
    Custom,
}

/// Valores que espera Git LFS en `filter.lfs.*`: `clean`, `smudge`,
/// `process` y `required`.
const LFS_FILTERS: [(&str, &str); 4] = [
    ("clean", "git-lfs clean -- %f"),
    ("smudge", "git-lfs smudge -- %f"),
    ("process", "git-lfs filter-process"),
    ("required", "true"),
];

/// Clasifica los valores de `filter.lfs.{clean,smudge,process,required}`.
/// El programa puede llevar ruta (`/usr/bin/git-lfs`, `git-lfs.exe`).
pub fn lfs_filters_state(values: [Option<&str>; 4]) -> LfsFilters {
    if values.iter().all(Option::is_none) {
        return LfsFilters::Missing;
    }
    let matches = |value: &str, expected: &str| {
        let Some((_, args)) = expected.split_once(' ') else {
            return value.eq_ignore_ascii_case(expected);
        };
        value
            .strip_suffix(args)
            .map(|program| program.trim_end().trim_end_matches(".exe"))
            .is_some_and(|program| {
                program == "git-lfs"
                    || program.ends_with("/git-lfs")
                    || program.ends_with("\\git-lfs")
            })
    };
    let current = values
        .iter()
        .zip(LFS_FILTERS)
        .all(|(value, (_, expected))| value.is_some_and(|v| matches(v.trim(), expected)));
    if current {
        return LfsFilters::Current;
    }
    // Los valores que dejan versiones viejas siguen llamando a git-lfs.
    let from_lfs = values
        .iter()
        .take(3)
        .flatten()
        .all(|v| v.contains("git-lfs"));
    if from_lfs {
        LfsFilters::Outdated
    } else {
        LfsFilters::Custom
    }
}

/// Archivos con `filter=lfs` en la salida de `git check-attr -z`.
fn lfs_paths_in(check_attr: &str) -> Vec<PathBuf> {
    let fields: Vec<&str> = check_attr.split('\0').collect();
    fields
        .chunks(3)
        .filter(|f| f.len() == 3 && f[2] == "lfs")
        .map(|f| PathBuf::from(f[0]))
        .collect()
}

/// Una URL o una ruta de submódulo que se pasa a git no puede parecer una
/// opción ni estar vacía.
fn check_submodule_arg(arg: &str) -> Result<()> {
    if arg.trim().is_empty() || arg.starts_with('-') {
        return Err(GitError::Backend(format!("argumento no válido: {arg}")));
    }
    Ok(())
}

/// Nombre de rama de un submódulo: sin espacios ni aspecto de opción.
fn check_submodule_branch(branch: &str) -> Result<()> {
    check_submodule_arg(branch)?;
    if branch.contains(char::is_whitespace) {
        return Err(GitError::Backend(format!("rama no válida: {branch}")));
    }
    Ok(())
}

impl GitCli {
    // ── Submódulos: añadir, editar, borrar ─────────────────────────────────

    /// Añade el submódulo `url` en `path` (opcionalmente siguiendo
    /// `branch`). Deja `.gitmodules` y la ruta preparados para el commit.
    pub fn submodule_add(
        &self,
        url: &str,
        path: &Path,
        branch: Option<&str>,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        check_submodule_arg(url)?;
        check_submodule_arg(&path.to_string_lossy())?;
        let mut args: Vec<std::ffi::OsString> = vec!["submodule".into(), "add".into()];
        args.push("--progress".into());
        if let Some(branch) = branch.map(str::trim).filter(|b| !b.is_empty()) {
            check_submodule_branch(branch)?;
            args.push("-b".into());
            args.push(branch.into());
        }
        args.push("--".into());
        args.push(url.trim().into());
        args.push(path.as_os_str().to_owned());
        self.run_with_progress(&args, cancel, on_progress)
    }

    /// URL y rama del submódulo `name` en `.gitmodules`.
    pub fn submodule_config(&self, name: &str) -> SubmoduleConfig {
        let get = |key: &str| {
            let key = format!("submodule.{name}.{key}");
            self.run(&["config", "-f", ".gitmodules", "--get", &key], None)
                .ok()
                .map(|out| out.stdout.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        SubmoduleConfig {
            url: get("url"),
            branch: get("branch"),
        }
    }

    /// Cambia la URL y la rama del submódulo `name` (en `path`) en
    /// `.gitmodules`, sincroniza su configuración (`submodule sync`) y
    /// prepara `.gitmodules` para el commit. Sin rama se quita la que
    /// tuviera.
    pub fn submodule_edit(
        &self,
        name: &str,
        path: &Path,
        url: &str,
        branch: Option<&str>,
    ) -> Result<CmdOutput> {
        check_submodule_arg(name)?;
        check_submodule_arg(url)?;
        let file = ["config", "-f", ".gitmodules"];
        let url_key = format!("submodule.{name}.url");
        let mut args: Vec<&str> = file.to_vec();
        args.extend(["--", &url_key, url.trim()]);
        self.run(&args, None)?;
        let branch_key = format!("submodule.{name}.branch");
        match branch.map(str::trim).filter(|b| !b.is_empty()) {
            Some(branch) => {
                check_submodule_branch(branch)?;
                let mut args: Vec<&str> = file.to_vec();
                args.extend(["--", &branch_key, branch]);
                self.run(&args, None)?;
            }
            None if self.submodule_config(name).branch.is_some() => {
                let mut args: Vec<&str> = file.to_vec();
                args.extend(["--unset-all", "--", &branch_key]);
                self.run(&args, None)?;
            }
            None => {}
        }
        let sync: Vec<std::ffi::OsString> = vec![
            "submodule".into(),
            "sync".into(),
            "--".into(),
            path.as_os_str().to_owned(),
        ];
        self.run(&sync, None)?;
        self.run(&["add", "--", ".gitmodules"], None)
    }

    /// Quita el submódulo de `path`: lo desinicializa (vacía su carpeta) y
    /// lo borra del índice y de `.gitmodules`. Git conserva su repo en
    /// `.git/modules` para poder volver a commits antiguos.
    pub fn submodule_remove(&self, path: &Path) -> Result<CmdOutput> {
        check_submodule_arg(&path.to_string_lossy())?;
        let with = |cmd: &[&str]| {
            let mut args: Vec<std::ffi::OsString> = cmd.iter().map(Into::into).collect();
            args.push("--".into());
            args.push(path.as_os_str().to_owned());
            args
        };
        self.run(&with(&["submodule", "deinit", "-f"]), None)?;
        self.run(&with(&["rm", "-f"]), None)
    }

    /// Si los submódulos se actualizan solos al cambiar de rama, hacer
    /// pull o checkout (`submodule.recurse` en la configuración local).
    pub fn submodules_follow(&self) -> bool {
        self.local_config_get("submodule.recurse")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    }

    /// Activa o desactiva `submodule.recurse` en la configuración local.
    pub fn set_submodules_follow(&self, follow: bool) -> Result<CmdOutput> {
        self.set_local_config(&[(
            "submodule.recurse".to_owned(),
            follow.then(|| "true".to_owned()),
        )])?;
        Ok(CmdOutput::default())
    }

    // ── Git LFS: prune, filtros y archivos ─────────────────────────────────

    /// Si el binario `git-lfs` está instalado.
    pub fn lfs_installed(&self) -> bool {
        self.run(&["lfs", "version"], None).is_ok()
    }

    /// Estado de los filtros `filter.lfs.*` en la configuración efectiva
    /// (global o del sistema).
    pub fn lfs_filters(&self) -> LfsFilters {
        let values = LFS_FILTERS.map(|(key, _)| {
            self.run(&["config", "--get", &format!("filter.lfs.{key}")], None)
                .ok()
                .map(|out| out.stdout.trim().to_owned())
        });
        lfs_filters_state([
            values[0].as_deref(),
            values[1].as_deref(),
            values[2].as_deref(),
            values[3].as_deref(),
        ])
    }

    /// Escribe los filtros de Git LFS en la configuración global según su
    /// estado: sin ellos, `git lfs install` (también instala los hooks del
    /// repo); con valores antiguos, los actualiza; con valores ajenos, los
    /// sustituye (`--force`).
    pub fn lfs_install(&self, state: LfsFilters) -> Result<CmdOutput> {
        let args: &[&str] = match state {
            LfsFilters::Missing => &["lfs", "install"],
            LfsFilters::Outdated | LfsFilters::Current => &["lfs", "install", "--skip-repo"],
            LfsFilters::Custom => &["lfs", "install", "--skip-repo", "--force"],
        };
        self.run(args, None)
    }

    /// Borra las copias locales de archivos LFS antiguos que ya no hacen
    /// falta (`git lfs prune`).
    pub fn lfs_prune(&self) -> Result<CmdOutput> {
        self.run(&["lfs", "prune"], None)
    }

    /// De `paths` (relativas al árbol de trabajo), las que van por Git LFS
    /// (`filter=lfs` en sus atributos).
    pub fn lfs_files(&self, paths: &[PathBuf]) -> Vec<PathBuf> {
        if paths.is_empty() {
            return Vec::new();
        }
        let mut input = Vec::new();
        for path in paths {
            input.extend_from_slice(path.to_string_lossy().as_bytes());
            input.push(0);
        }
        self.run(&["check-attr", "-z", "--stdin", "filter"], Some(&input))
            .map_or_default(|out| lfs_paths_in(&out.stdout))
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

    /// `cli` con permiso para clonar por `file://` (lo piden los submódulos).
    fn cli_file(repo: &TestRepo) -> GitCli {
        cli(repo)
            .with_env("GIT_CONFIG_COUNT", "1")
            .with_env("GIT_CONFIG_KEY_0", "protocol.file.allow")
            .with_env("GIT_CONFIG_VALUE_0", "always")
    }

    #[test]
    fn adds_edits_and_removes_a_submodule() {
        let lib = TestRepo::new();
        lib.commit("lib.txt", "1\n", "Lib");
        lib.git(&["branch", "estable"]);
        let other = TestRepo::new();
        other.commit("otro.txt", "1\n", "Otro");
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        let git = cli_file(&repo);
        let never = AtomicBool::new(false);
        let url = lib.path().display().to_string();

        assert!(
            git.submodule_add("-x", Path::new("libs/lib"), None, &never, &mut |_| {})
                .is_err()
        );
        git.submodule_add(
            &url,
            Path::new("libs/lib"),
            Some("estable"),
            &never,
            &mut |_| {},
        )
        .unwrap();
        assert!(repo.path().join("libs/lib/lib.txt").exists());
        // `.gitmodules` y la ruta quedan preparados.
        let staged = repo.git(&["diff", "--cached", "--name-only"]);
        assert_eq!(staged, ".gitmodules\nlibs/lib");
        let config = git.submodule_config("libs/lib");
        assert_eq!(config.branch.as_deref(), Some("estable"));
        assert_eq!(config.url.as_deref(), Some(url.as_str()));
        repo.commit_staged("Añade lib");

        // Editar cambia la URL (también en la configuración del repo) y
        // quita la rama.
        let new_url = other.path().display().to_string();
        git.submodule_edit("libs/lib", Path::new("libs/lib"), &new_url, None)
            .unwrap();
        let config = git.submodule_config("libs/lib");
        assert_eq!(config.url.as_deref(), Some(new_url.as_str()));
        assert_eq!(config.branch, None);
        assert_eq!(
            repo.git(&["config", "--get", "submodule.libs/lib.url"]),
            new_url
        );
        assert_eq!(
            repo.git(&["diff", "--cached", "--name-only"]),
            ".gitmodules"
        );
        repo.commit_staged("Cambia la URL");

        // Borrar lo quita del índice, de `.gitmodules` y del disco.
        git.submodule_remove(Path::new("libs/lib")).unwrap();
        assert!(!repo.path().join("libs/lib/lib.txt").exists());
        assert!(git.submodule_status().unwrap().is_empty());
        let gitmodules = std::fs::read_to_string(repo.path().join(".gitmodules")).unwrap();
        assert!(!gitmodules.contains("libs/lib"), "{gitmodules}");
    }

    #[test]
    fn follows_submodules_with_submodule_recurse() {
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        let git = cli(&repo);
        assert!(!git.submodules_follow());
        git.set_submodules_follow(true).unwrap();
        assert!(git.submodules_follow());
        assert_eq!(repo.git(&["config", "--get", "submodule.recurse"]), "true");
        git.set_submodules_follow(false).unwrap();
        assert!(!git.submodules_follow());
    }

    #[test]
    fn classifies_lfs_filters() {
        let current = [
            Some("git-lfs clean -- %f"),
            Some("git-lfs smudge -- %f"),
            Some("git-lfs filter-process"),
            Some("true"),
        ];
        assert_eq!(lfs_filters_state(current), LfsFilters::Current);
        assert_eq!(lfs_filters_state([None; 4]), LfsFilters::Missing);
        // Con ruta al programa (como en Windows) también vale.
        let windows = [
            Some("C:\\Git\\mingw64\\bin\\git-lfs.exe clean -- %f"),
            Some("/usr/bin/git-lfs smudge -- %f"),
            Some("git-lfs.exe filter-process"),
            Some("TRUE"),
        ];
        assert_eq!(lfs_filters_state(windows), LfsFilters::Current);
        // Valores de versiones antiguas: sin `--` y sin `process`.
        let old = [
            Some("git-lfs clean %f"),
            Some("git-lfs smudge %f"),
            None,
            Some("true"),
        ];
        assert_eq!(lfs_filters_state(old), LfsFilters::Outdated);
        let custom = [Some("cat"), Some("cat"), None, None];
        assert_eq!(lfs_filters_state(custom), LfsFilters::Custom);
    }

    #[test]
    fn lfs_filters_prune_and_files_when_lfs_is_installed() {
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        let global = repo.path().join(".gitconfig-prueba");
        std::fs::write(&global, "").unwrap();
        let git = cli(&repo).with_env("GIT_CONFIG_GLOBAL", global.display().to_string());
        if !git.lfs_installed() {
            return;
        }
        assert_eq!(git.lfs_filters(), LfsFilters::Missing);
        git.lfs_install(LfsFilters::Missing).unwrap();
        assert_eq!(git.lfs_filters(), LfsFilters::Current);

        // Valores antiguos se detectan y se actualizan sin `--force`.
        repo.git(&[
            "config",
            "-f",
            ".gitconfig-prueba",
            "filter.lfs.clean",
            "git-lfs clean %f",
        ]);
        assert_eq!(git.lfs_filters(), LfsFilters::Outdated);
        git.lfs_install(LfsFilters::Outdated).unwrap();
        assert_eq!(git.lfs_filters(), LfsFilters::Current);
        // Los ajenos piden `--force`.
        repo.git(&[
            "config",
            "-f",
            ".gitconfig-prueba",
            "filter.lfs.clean",
            "cat",
        ]);
        assert_eq!(git.lfs_filters(), LfsFilters::Custom);
        git.lfs_install(LfsFilters::Custom).unwrap();
        assert_eq!(git.lfs_filters(), LfsFilters::Current);

        git.lfs_track("*.bin").unwrap();
        repo.write("datos.bin", "binario\n");
        repo.write("nota.txt", "texto\n");
        let lfs = git.lfs_files(&[PathBuf::from("datos.bin"), PathBuf::from("nota.txt")]);
        assert_eq!(lfs, vec![PathBuf::from("datos.bin")]);
        assert!(git.lfs_files(&[]).is_empty());
        repo.git(&["add", "."]);
        repo.commit_staged("Datos");
        git.lfs_prune().unwrap();
    }
}

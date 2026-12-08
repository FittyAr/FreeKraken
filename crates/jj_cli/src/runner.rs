//! Ejecución del binario `jj` con un entorno controlado.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::command::JjCommand;
use crate::model::{ChangedFile, JjSnapshot};
use crate::split::PartialSplit;
use crate::template::{self, parse_version};
use crate::{JjBackend, JjError, Result};

/// Versión mínima de `jj`: la primera con `rebase --onto`, `split --message`,
/// `diff -T`, `redo` y `operation revert`.
pub const MIN_VERSION: (u32, u32, u32) = (0, 36, 0);

/// Variable de entorno con la ruta del binario `jj` (gana a la del `PATH`).
const PROGRAM_ENV: &str = "FREEKRAKEN_JJ";

/// Editor que no existe: jj falla al instante en lugar de quedarse esperando
/// un editor de terminal que nadie ve.
const NO_EDITOR: &str = "freekraken-sin-editor";

/// Opciones globales de cada invocación. `--config` gana a la configuración
/// del usuario (y a `$JJ_EDITOR`).
fn global_args() -> Vec<String> {
    vec![
        "--no-pager".into(),
        "--color=never".into(),
        format!("--config=ui.editor={NO_EDITOR}"),
        format!("--config=ui.diff-editor={NO_EDITOR}"),
        format!("--config=ui.merge-editor={NO_EDITOR}"),
        "--config=ui.log-word-wrap=false".into(),
    ]
}

/// Busca `jj`: primero `$FREEKRAKEN_JJ`, luego el `PATH`.
pub fn find_program() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(PROGRAM_ENV).filter(|p| !p.is_empty()) {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    let names: &[&str] = if cfg!(windows) {
        &["jj.exe", "jj"]
    } else {
        &["jj"]
    };
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| candidate.is_file())
}

/// Ejecutor de `jj` en un workspace.
#[derive(Debug, Clone)]
pub struct JjCli {
    root: PathBuf,
    program: PathBuf,
    env: Vec<(OsString, OsString)>,
    /// `--config` extra (identidad en los tests…).
    config: Vec<String>,
}

impl JjCli {
    /// Ejecutor en `root` con el `jj` que encuentre [`find_program`].
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            program: find_program().unwrap_or_else(|| PathBuf::from("jj")),
            env: Vec::new(),
            config: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = program.into();
        self
    }

    /// Variable de entorno extra (askpass, `HOME` de los tests…).
    #[must_use]
    pub fn with_env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Opción de configuración extra (`clave=valor`, como `--config`).
    #[must_use]
    pub fn with_config(mut self, setting: impl Into<String>) -> Self {
        self.config.push(setting.into());
        self
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    /// El mismo ejecutor (programa, entorno y configuración) en otra carpeta.
    pub(crate) fn at(&self, root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            ..self.clone()
        }
    }

    fn command<S: AsRef<OsStr>>(&self, args: &[S]) -> Command {
        let mut cmd = Command::new(&self.program);
        freekraken_git::hide_console(&mut cmd);
        cmd.current_dir(&self.root)
            .args(global_args())
            .args(self.config.iter().map(|c| format!("--config={c}")))
            .args(args)
            // jj hace fetch y push con `git`: nunca preguntar por la terminal.
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in &self.env {
            cmd.env(key, value);
        }
        cmd
    }

    /// Ejecuta `jj args…` y devuelve la salida estándar. Con error, el
    /// mensaje es el stderr de jj.
    pub fn run<S: AsRef<OsStr>>(&self, args: &[S]) -> Result<(String, String)> {
        let name = subcommand(args);
        tracing::debug!(command = %name, "jj");
        let output = self
            .command(args)
            .output()
            .map_err(|err| match err.kind() {
                std::io::ErrorKind::NotFound => {
                    JjError::NotFound(self.program.display().to_string())
                }
                _ => JjError::Io(err),
            })?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        if output.status.success() {
            Ok((stdout, stderr))
        } else {
            let message = if stderr.trim().is_empty() {
                stdout.trim().to_owned()
            } else {
                stderr.trim().to_owned()
            };
            Err(JjError::Command {
                command: name,
                code: output.status.code(),
                stderr: message,
            })
        }
    }

    /// Versión de `jj` (mayor, menor, parche).
    pub fn version(&self) -> Result<(u32, u32, u32)> {
        let (stdout, _) = self.run(&["--version"])?;
        parse_version(&stdout).ok_or_else(|| JjError::Parse(format!("jj --version: {stdout}")))
    }

    /// Falla si `jj` no está o es más antiguo que [`MIN_VERSION`].
    pub fn check_version(&self) -> Result<(u32, u32, u32)> {
        let version = self.version()?;
        if version < MIN_VERSION {
            let show = |(a, b, c): (u32, u32, u32)| format!("{a}.{b}.{c}");
            return Err(JjError::TooOld {
                found: show(version),
                required: show(MIN_VERSION),
            });
        }
        Ok(version)
    }

    /// Crea un repo jj colocado en `root` (en un repo Git existente, lo
    /// adopta). Lo usan los tests y la acción «Inicializar jj».
    pub fn init_colocated(&self) -> Result<String> {
        let (_, stderr) = self.run(&["git", "init", "--colocate"])?;
        Ok(stderr)
    }

    /// Convierte un workspace no colocado en colocado: jj crea `.git`
    /// junto a `.jj` con el repo Git interno.
    pub fn colocate(&self) -> Result<String> {
        let (_, stderr) = self.run(&["git", "colocation", "enable"])?;
        Ok(stderr)
    }
}

impl JjBackend for JjCli {
    fn root(&self) -> &Path {
        &self.root
    }

    fn snapshot(&self, revset: Option<&str>, limit: usize) -> Result<JjSnapshot> {
        // `jj log` primero: hace el snapshot del árbol de trabajo, así el op
        // log que se lee después ya lo incluye.
        let mut args = vec![
            "log".to_owned(),
            "--no-graph".to_owned(),
            format!("--template={}", template::LOG),
            format!("--limit={limit}"),
        ];
        if let Some(revset) = revset.filter(|r| !r.trim().is_empty()) {
            args.push(format!("--revision={revset}"));
        }
        let (log, _) = self.run(&args)?;
        let changes = template::parse_changes(&log)?;
        let (ops, _) = self.run(&[
            "--ignore-working-copy".to_owned(),
            "operation".to_owned(),
            "log".to_owned(),
            "--no-graph".to_owned(),
            format!("--template={}", template::OP_LOG),
            "--limit=200".to_owned(),
        ])?;
        let operations = template::parse_operations(&ops)?;
        let (bookmarks, _) = self.run(&[
            "--ignore-working-copy".to_owned(),
            "bookmark".to_owned(),
            "list".to_owned(),
            "--all-remotes".to_owned(),
            format!("--template={}", template::BOOKMARKS),
        ])?;
        let bookmarks = template::parse_bookmarks(&bookmarks)?;
        Ok(JjSnapshot {
            changes,
            operations,
            bookmarks,
        })
    }

    fn description(&self, revision: &str) -> Result<String> {
        let (stdout, _) = self.run(&[
            "log",
            "--no-graph",
            "--template=description",
            &format!("--revision={revision}"),
        ])?;
        Ok(stdout)
    }

    fn changed_files(&self, commit: &str) -> Result<Vec<ChangedFile>> {
        let (stdout, _) = self.run(&[
            "--ignore-working-copy".to_owned(),
            "diff".to_owned(),
            format!("--template={}", template::FILES),
            format!("--revisions={commit}"),
        ])?;
        template::parse_files(&stdout)
    }

    fn changed_files_between(&self, from: &str, to: &str) -> Result<Vec<ChangedFile>> {
        let (stdout, _) = self.run(&[
            "--ignore-working-copy".to_owned(),
            "diff".to_owned(),
            format!("--template={}", template::FILES),
            format!("--from={from}"),
            format!("--to={to}"),
        ])?;
        template::parse_files(&stdout)
    }

    fn conflicted_files(&self, revision: &str) -> Result<Vec<String>> {
        let (stdout, _) = self.run(&[
            "--ignore-working-copy".to_owned(),
            "resolve".to_owned(),
            "--list".to_owned(),
            format!("--revision={revision}"),
        ])?;
        Ok(template::parse_conflict_list(&stdout))
    }

    fn file_text(&self, revision: &str, path: &str) -> Result<String> {
        let (stdout, _) = self.run(&[
            "--ignore-working-copy".to_owned(),
            "file".to_owned(),
            "show".to_owned(),
            format!("--revision={revision}"),
            "--".to_owned(),
            crate::command::root_file(path),
        ])?;
        Ok(stdout)
    }

    fn diff_text(&self, revision: &str, path: &str) -> Result<String> {
        let (stdout, _) = self.run(&[
            "--ignore-working-copy".to_owned(),
            "diff".to_owned(),
            "--git".to_owned(),
            format!("--revisions={revision}"),
            "--".to_owned(),
            crate::command::root_file(path),
        ])?;
        Ok(stdout)
    }

    fn split_partial(&self, plan: &PartialSplit) -> Result<String> {
        JjCli::split_partial(self, plan)
    }

    fn conflict_text(&self, revision: &str, path: &str) -> Result<String> {
        self.conflict_text_git(revision, path)
    }

    fn write_resolution(&self, revision: &str, path: &str, content: &[u8]) -> Result<String> {
        self.write_resolution_in(revision, path, content)
    }

    fn execute(&self, command: &JjCommand) -> Result<String> {
        let mut args = command.args();
        if command.is_network() {
            // La app pide su propia confirmación; jj no puede preguntar.
            args.insert(0, "--config=git.confirm-before-push=never".into());
        }
        let (stdout, stderr) = self.run(&args)?;
        let mut text = stdout.trim_end().to_owned();
        let stderr = stderr.trim_end();
        if !stderr.is_empty() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(stderr);
        }
        Ok(text)
    }
}

/// Nombre del subcomando para logs y errores (sin argumentos con datos).
fn subcommand<S: AsRef<OsStr>>(args: &[S]) -> String {
    args.iter()
        .map(|a| a.as_ref().to_string_lossy())
        .find(|a| !a.starts_with('-'))
        .map_or_else(|| "jj".to_owned(), std::borrow::Cow::into_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn subcommands_skip_options() {
        assert_eq!(subcommand(&["--ignore-working-copy", "log", "-r"]), "log");
        assert_eq!(subcommand::<&str>(&[]), "jj");
    }

    #[test]
    fn a_missing_program_is_reported() {
        let cli = JjCli::new(".").with_program("/no/existe/jj-freekraken");
        let err = cli.version().expect_err("no existe");
        assert!(matches!(err, JjError::NotFound(_)), "{err}");
    }

    #[test]
    fn global_args_never_open_an_editor() {
        let args = global_args();
        assert!(args.contains(&"--no-pager".to_owned()));
        assert!(
            args.iter()
                .any(|a| a == &format!("--config=ui.editor={NO_EDITOR}"))
        );
    }
}

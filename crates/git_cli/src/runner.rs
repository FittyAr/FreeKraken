//! Ejecución del binario `git` con un entorno controlado.

use std::ffi::{OsStr, OsString};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use freekraken_git::{GitError, Result};

use crate::progress::{Progress, ProgressParser};

/// Salida de un comando que terminó bien.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CmdOutput {
    pub stdout: String,
    /// Mensajes de git y de los hooks (sin las líneas de progreso).
    pub stderr: String,
}

impl CmdOutput {
    /// Texto para el Activity Log: salida estándar y de error juntas.
    pub fn combined(&self) -> String {
        let mut text = self.stdout.trim_end().to_owned();
        let stderr = self.stderr.trim_end();
        if !stderr.is_empty() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(stderr);
        }
        text
    }
}

/// Ejecutor de `git` en un árbol de trabajo.
#[derive(Debug, Clone)]
pub struct GitCli {
    workdir: PathBuf,
    program: PathBuf,
    env: Vec<(OsString, OsString)>,
    /// Configuración por comando (`-c clave=valor`).
    pub(crate) config: Vec<(String, String)>,
    pub(crate) use_trash: bool,
    trace: Option<crate::trace::CommandTrace>,
}

impl GitCli {
    pub fn new(workdir: impl Into<PathBuf>) -> Self {
        Self {
            workdir: workdir.into(),
            program: PathBuf::from("git"),
            env: Vec::new(),
            config: Vec::new(),
            use_trash: true,
            trace: None,
        }
    }

    /// Variable de entorno extra (askpass, helper de credenciales…).
    #[must_use]
    pub fn with_env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Sin la variable `key` que se había añadido con [`GitCli::with_env`].
    #[must_use]
    pub fn without_env(mut self, key: impl AsRef<OsStr>) -> Self {
        self.env.retain(|(k, _)| k.as_os_str() != key.as_ref());
        self
    }

    /// Otro binario en lugar de `git` (tests de git ausente).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = program.into();
        self
    }

    /// Apunta en `trace` los comandos que cambian algo.
    #[must_use]
    pub fn with_trace(mut self, trace: crate::trace::CommandTrace) -> Self {
        self.trace = Some(trace);
        self
    }

    /// Descartar borra los archivos en lugar de enviarlos a la papelera (tests).
    #[must_use]
    pub fn without_trash(mut self) -> Self {
        self.use_trash = false;
        self
    }

    pub fn workdir(&self) -> &Path {
        &self.workdir
    }

    /// El mismo ejecutor (entorno incluido) en otro directorio.
    #[must_use]
    pub fn at(&self, workdir: PathBuf) -> Self {
        Self {
            workdir,
            ..self.clone()
        }
    }

    /// Distribución de WSL cuyo `git` corre los comandos: en Windows, la del
    /// repo si está dentro de WSL.
    pub fn wsl(&self) -> Option<crate::wsl::WslPath> {
        crate::wsl::on_host(&self.workdir).filter(|_| self.program == Path::new("git"))
    }

    /// Ruta que escribió git en su salida, vista desde la app: con el `git`
    /// de WSL, las rutas de Linux pasan a `\\wsl.localhost\…`.
    pub fn output_path(&self, text: &str) -> PathBuf {
        let text = text.trim_end_matches(['\r', '\n']);
        match self.wsl() {
            Some(wsl) => crate::wsl::host_path(&wsl.distro, Path::new(text)),
            None => PathBuf::from(text),
        }
    }

    fn command<S: AsRef<OsStr>>(&self, args: &[S]) -> Command {
        // En Windows, un repo dentro de WSL usa el `git` de su distribución.
        let wsl = self.wsl();
        let mut cmd = if let Some(path) = &wsl {
            let mut cmd = Command::new("wsl.exe");
            freekraken_git::hide_console(&mut cmd);
            cmd.args(["-d", &path.distro, "--cd", &path.linux, "--exec", "git"]);
            cmd
        } else {
            let chosen =
                crate::system_path::git_program().filter(|_| self.program == Path::new("git"));
            let mut cmd = Command::new(chosen.as_ref().unwrap_or(&self.program));
            freekraken_git::hide_console(&mut cmd);
            cmd.current_dir(&self.workdir);
            // Con el PATH releído, `git` se busca también en él.
            if let Some(path) = crate::system_path::child_path() {
                cmd.env("PATH", path);
            }
            cmd
        };
        for (key, value) in &self.config {
            cmd.arg("-c").arg(format!("{key}={value}"));
        }
        if let Some(path) = &wsl {
            {
                cmd.args(
                    args.iter()
                        .map(|a| crate::wsl::translate_arg(a.as_ref(), &path.distro)),
                );
                let mut keys: Vec<&OsStr> = [
                    "GIT_TERMINAL_PROMPT",
                    "GIT_EDITOR",
                    "GIT_SEQUENCE_EDITOR",
                    "GIT_MERGE_AUTOEDIT",
                    "GIT_LITERAL_PATHSPECS",
                ]
                .into_iter()
                .map(OsStr::new)
                .collect();
                keys.extend(self.env.iter().map(|(k, _)| k.as_os_str()));
                let existing = std::env::var_os("WSLENV");
                cmd.env("WSLENV", crate::wsl::wslenv(existing.as_deref(), &keys));
            }
        } else {
            cmd.args(args);
        }
        cmd
            // Nunca preguntar por la terminal ni abrir un editor.
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", ":")
            .env("GIT_SEQUENCE_EDITOR", ":")
            .env("GIT_MERGE_AUTOEDIT", "no")
            // Sin terminal, Git LFS no informa del progreso por su cuenta.
            .env("GIT_LFS_FORCE_PROGRESS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Rutas literales, salvo en `stash`: internamente usa la ruta mágica
        // `:/` para limpiar y dejaría los archivos sin seguir en su sitio
        // (sus rutas se marcan con `:(literal)` una a una).
        if args.first().is_none_or(|a| a.as_ref() != "stash") {
            cmd.env("GIT_LITERAL_PATHSPECS", "1");
        }
        for (key, value) in &self.env {
            cmd.env(key, value);
        }
        cmd
    }

    fn spawn<S: AsRef<OsStr>>(&self, args: &[S], stdin: bool) -> Result<Child> {
        if let Some(trace) = &self.trace {
            trace.record(args);
        }
        let mut cmd = self.command(args);
        if stdin {
            cmd.stdin(Stdio::piped());
        }
        cmd.spawn().map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => {
                GitError::GitNotFound(self.program.display().to_string())
            }
            _ => GitError::Io(err),
        })
    }

    /// Lanza `git args…` sin esperar (herramientas gráficas externas). Un
    /// hilo recoge el proceso al terminar.
    pub fn launch<S: AsRef<OsStr>>(&self, args: &[S]) -> Result<()> {
        let mut cmd = self.command(args);
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        let mut child = cmd.spawn().map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => {
                GitError::GitNotFound(self.program.display().to_string())
            }
            _ => GitError::Io(err),
        })?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    /// Ejecuta `git args…`, opcionalmente con `stdin`, y espera.
    pub fn run<S: AsRef<OsStr>>(&self, args: &[S], stdin: Option<&[u8]>) -> Result<CmdOutput> {
        let name = subcommand(args);
        tracing::debug!(command = %name, "git");
        let mut child = self.spawn(args, stdin.is_some())?;
        if let Some(input) = stdin
            && let Some(mut pipe) = child.stdin.take()
        {
            pipe.write_all(input)?;
        }
        let output = child.wait_with_output()?;
        finish(&name, output.status, &output.stdout, &output.stderr)
    }

    /// Como [`Self::run`], con la salida estándar en bytes (contenido binario).
    pub fn run_bytes<S: AsRef<OsStr>>(&self, args: &[S]) -> Result<Vec<u8>> {
        let name = subcommand(args);
        tracing::debug!(command = %name, "git");
        let output = self.spawn(args, false)?.wait_with_output()?;
        finish(&name, output.status, &[], &output.stderr)?;
        Ok(output.stdout)
    }

    /// Como [`Self::run`], pero un código de salida distinto de cero no es
    /// un error: se devuelve junto a la salida (`merge-tree`, `diff --quiet`).
    pub fn run_code<S: AsRef<OsStr>>(&self, args: &[S]) -> Result<(Option<i32>, CmdOutput)> {
        let name = subcommand(args);
        tracing::debug!(command = %name, "git");
        let child = self.spawn(args, false)?;
        let output = child.wait_with_output()?;
        Ok((
            output.status.code(),
            CmdOutput {
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            },
        ))
    }

    /// Como [`Self::run`] pero informa del progreso (`--progress`) y se puede
    /// cancelar: al marcar `cancel` se mata el proceso.
    pub fn run_with_progress<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        self.run_streaming(args, cancel, false, on_progress)
    }

    /// Como [`Self::run_with_progress`], y además entrega cada línea de
    /// mensajes (salida de hooks, avisos del remoto) en cuanto llega, como
    /// [`Progress::output`] (HOOK-02).
    pub fn run_with_output<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        self.run_streaming(args, cancel, true, on_progress)
    }

    fn run_streaming<S: AsRef<OsStr>>(
        &self,
        args: &[S],
        cancel: &AtomicBool,
        lines: bool,
        on_progress: &mut dyn FnMut(Progress),
    ) -> Result<CmdOutput> {
        let name = subcommand(args);
        tracing::debug!(command = %name, "git con progreso");
        let mut child = self.spawn(args, false)?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| GitError::Backend("sin stdout".into()))?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| GitError::Backend("sin stderr".into()))?;
        let out_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            buf
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let err_thread = std::thread::spawn(move || {
            let mut parser = ProgressParser::default();
            let mut chunk = [0u8; 4096];
            loop {
                match stderr.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        for progress in parser.feed(&chunk[..n]) {
                            let _ = tx.send(progress);
                        }
                        if lines {
                            for line in parser.take_lines() {
                                let _ = tx.send(Progress::output(line));
                            }
                        }
                    }
                }
            }
            parser.finish()
        });
        let status = loop {
            while let Ok(progress) = rx.try_recv() {
                on_progress(progress);
            }
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(GitError::Cancelled);
            }
            if let Some(status) = child.try_wait()? {
                break status;
            }
            std::thread::sleep(Duration::from_millis(30));
        };
        let stdout = out_thread.join().unwrap_or_default();
        let messages = err_thread.join().unwrap_or_default();
        while let Ok(progress) = rx.try_recv() {
            on_progress(progress);
        }
        finish(&name, status, &stdout, messages.as_bytes())
    }
}

/// Nombre del subcomando para logs y errores (sin argumentos con datos).
fn subcommand<S: AsRef<OsStr>>(args: &[S]) -> String {
    args.iter()
        .map(|a| a.as_ref().to_string_lossy())
        .find(|a| !a.starts_with('-'))
        .map_or_else(|| "git".to_owned(), std::borrow::Cow::into_owned)
}

fn finish(
    name: &str,
    status: std::process::ExitStatus,
    stdout: &[u8],
    stderr: &[u8],
) -> Result<CmdOutput> {
    let stdout = String::from_utf8_lossy(stdout).into_owned();
    let stderr = String::from_utf8_lossy(stderr).into_owned();
    if status.success() {
        Ok(CmdOutput { stdout, stderr })
    } else {
        let message = if stderr.trim().is_empty() {
            stdout.trim().to_owned()
        } else {
            stderr.trim().to_owned()
        };
        Err(GitError::Command {
            command: name.to_owned(),
            code: status.code(),
            stderr: message,
        })
    }
}

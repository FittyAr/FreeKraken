//! Repos Git de prueba deterministas.
//!
//! Cada commit usa autor, committer y fecha fijos, así que los SHA son
//! reproducibles entre máquinas y ejecuciones. Se usa el binario `git` del
//! sistema, sin leer la configuración global ni la del sistema del usuario.
//!
//! ```no_run
//! use freekraken_test_support::TestRepo;
//!
//! let repo = TestRepo::new();
//! repo.commit("README.md", "hola\n", "Primer commit");
//! repo.branch("feature/x");
//! repo.checkout("feature/x");
//! repo.commit("src/lib.rs", "fn main() {}\n", "Agrega lib");
//! assert_eq!(repo.current_branch(), "feature/x");
//! ```

mod remote;

pub use remote::{GitHttpServer, SshServer, TEST_CERT_PEM};

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Fecha base de los commits (2026-01-01T00:00:00Z). Cada commit suma un minuto.
const BASE_EPOCH: i64 = 1_767_225_600;

/// Repo Git en un directorio temporal que se borra al soltarlo.
pub struct TestRepo {
    dir: tempfile::TempDir,
    clock: Cell<i64>,
}

impl std::fmt::Debug for TestRepo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestRepo")
            .field("path", &self.path())
            .finish()
    }
}

impl Default for TestRepo {
    fn default() -> Self {
        Self::new()
    }
}

impl TestRepo {
    /// Repo vacío con rama inicial `main`.
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("no se pudo crear el directorio temporal");
        let repo = Self {
            dir,
            clock: Cell::new(0),
        };
        repo.git(&["init", "--initial-branch=main", "--quiet"]);
        repo
    }

    /// Repo bare (útil como remoto).
    pub fn bare() -> Self {
        let dir = tempfile::tempdir().expect("no se pudo crear el directorio temporal");
        let repo = Self {
            dir,
            clock: Cell::new(0),
        };
        repo.git(&["init", "--bare", "--initial-branch=main", "--quiet"]);
        repo
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Escribe `content` en `relative` (creando directorios) sin stagear.
    pub fn write(&self, relative: &str, content: &str) -> PathBuf {
        let path = self.path().join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("no se pudo crear el directorio");
        }
        std::fs::write(&path, content).expect("no se pudo escribir el archivo");
        path
    }

    /// Escribe, stagea y commitea un archivo. Devuelve el SHA del commit.
    pub fn commit(&self, relative: &str, content: &str, message: &str) -> String {
        self.write(relative, content);
        self.git(&["add", "--", relative]);
        self.commit_staged(message)
    }

    /// Commitea lo que haya en el índice. Devuelve el SHA.
    pub fn commit_staged(&self, message: &str) -> String {
        self.git(&["commit", "--quiet", "--allow-empty", "-m", message]);
        self.head()
    }

    pub fn branch(&self, name: &str) {
        self.git(&["branch", name]);
    }

    pub fn checkout(&self, name: &str) {
        self.git(&["checkout", "--quiet", name]);
    }

    /// Merge sin fast-forward. Devuelve el SHA del merge.
    pub fn merge(&self, branch: &str, message: &str) -> String {
        self.git(&["merge", "--no-ff", "--quiet", "-m", message, branch]);
        self.head()
    }

    pub fn tag(&self, name: &str) {
        self.git(&["tag", name]);
    }

    pub fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    pub fn current_branch(&self) -> String {
        self.git(&["rev-parse", "--abbrev-ref", "HEAD"])
    }

    /// Escribe bytes en `relative` (creando directorios) sin stagear.
    pub fn write_bytes(&self, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path().join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("no se pudo crear el directorio");
        }
        std::fs::write(&path, bytes).expect("no se pudo escribir el archivo");
        path
    }

    /// Escenario de conflicto binario: `main` y `tema` cambian de forma
    /// distinta el archivo binario `relative`. Queda en `main`, sin fusionar.
    pub fn binary_conflict(&self, relative: &str) {
        let commit = |bytes: &[u8], message: &str| {
            self.write_bytes(relative, bytes);
            self.git(&["add", "--", relative]);
            self.commit_staged(message);
        };
        commit(b"\x89PNG\0base", "Base binaria");
        self.branch("tema");
        commit(b"\x89PNG\0nuestro", "Binario en main");
        self.checkout("tema");
        commit(b"\x89PNG\0suyo!", "Binario en tema");
        self.checkout("main");
    }

    /// Escenario de conflicto de submódulo: `relative` es un repo anidado
    /// con tres commits (base y dos que divergen) y el padre lo apunta a
    /// uno distinto en `main` y en `tema`. Queda en `main`, sin fusionar.
    /// Devuelve los SHA de base, el de `main` y el de `tema`.
    pub fn submodule_conflict(&self, relative: &str) -> [String; 3] {
        let dir = self.path().join(relative);
        std::fs::create_dir_all(&dir).expect("no se pudo crear el submódulo");
        let sub = dir.display().to_string();
        let in_sub = |args: &[&str]| {
            let mut all = vec!["-C", sub.as_str()];
            all.extend_from_slice(args);
            self.git(&all)
        };
        in_sub(&["init", "--initial-branch=main", "--quiet"]);
        let commit = |message: &str| {
            in_sub(&["commit", "--quiet", "--allow-empty", "-m", message]);
            in_sub(&["rev-parse", "HEAD"])
        };
        let base = commit("Sub base");
        let ours = commit("Sub nuestro");
        in_sub(&["checkout", "--quiet", "--detach", &base]);
        let theirs = commit("Sub suyo");
        in_sub(&["checkout", "--quiet", &ours]);
        let link = |sha: &str, message: &str| {
            let info = format!("160000,{sha},{relative}");
            self.git(&["update-index", "--add", "--cacheinfo", &info]);
            self.commit_staged(message);
        };
        link(&base, "Añade el submódulo");
        self.branch("tema");
        link(&ours, "Submódulo en main");
        self.git(&["checkout", "--quiet", "tema"]);
        link(&theirs, "Submódulo en tema");
        self.git(&["checkout", "--quiet", "main"]);
        [base, ours, theirs]
    }

    /// Entorno de identidad y configuración aislada que usan los tests para
    /// que `git` no dependa de la configuración del usuario.
    pub fn isolated_env(&self) -> Vec<(&'static str, String)> {
        vec![
            ("HOME", self.path().display().to_string()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
            ("GIT_AUTHOR_NAME", "Ana Prueba".into()),
            ("GIT_AUTHOR_EMAIL", "ana@example.com".into()),
            ("GIT_COMMITTER_NAME", "Ana Prueba".into()),
            ("GIT_COMMITTER_EMAIL", "ana@example.com".into()),
        ]
    }

    /// Ejecuta git y devuelve stdout recortado. Falla el test si git falla.
    pub fn git(&self, args: &[&str]) -> String {
        let output = self.git_output(args);
        assert!(
            output.status.success(),
            "git {} falló:\n{}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_owned()
    }

    /// Ejecuta git sin comprobar el resultado (para probar fallos).
    pub fn git_output(&self, args: &[&str]) -> Output {
        let tick = self.clock.get();
        self.clock.set(tick + 1);
        let date = format!("{} +0000", BASE_EPOCH + tick * 60);
        Command::new("git")
            .args(args)
            .current_dir(self.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .env("GIT_AUTHOR_NAME", "Ana Prueba")
            .env("GIT_AUTHOR_EMAIL", "ana@example.com")
            .env("GIT_COMMITTER_NAME", "Ana Prueba")
            .env("GIT_COMMITTER_EMAIL", "ana@example.com")
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date)
            .output()
            .expect("no se pudo ejecutar git; ¿está instalado?")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn commits_are_deterministic() {
        let a = TestRepo::new();
        let b = TestRepo::new();
        assert_eq!(
            a.commit("a.txt", "1\n", "uno"),
            b.commit("a.txt", "1\n", "uno"),
        );
    }

    #[test]
    fn builds_branches_merges_and_tags() {
        let repo = TestRepo::new();
        repo.commit("README.md", "hola\n", "Inicio");
        repo.branch("feature");
        repo.checkout("feature");
        repo.commit("f.txt", "f\n", "Feature");
        repo.checkout("main");
        repo.commit("m.txt", "m\n", "Main");
        repo.merge("feature", "Merge feature");
        repo.tag("v1.0.0");

        assert_eq!(repo.current_branch(), "main");
        let parents = repo.git(&["rev-list", "--parents", "-n", "1", "HEAD"]);
        assert_eq!(parents.split_whitespace().count(), 3, "debe ser un merge");
        assert_eq!(repo.git(&["describe", "--tags"]), "v1.0.0");
        assert_eq!(repo.git(&["rev-list", "--count", "HEAD"]), "4");
    }

    #[test]
    fn bare_repo_works_as_remote() {
        let remote = TestRepo::bare();
        let repo = TestRepo::new();
        repo.commit("a", "a\n", "a");
        let url = remote.path().to_string_lossy().into_owned();
        repo.git(&["remote", "add", "origin", &url]);
        repo.git(&["push", "--quiet", "origin", "main"]);
        assert_eq!(remote.git(&["rev-parse", "main"]), repo.head());
    }

    #[test]
    fn failing_commands_are_reported() {
        let repo = TestRepo::new();
        assert!(!repo.git_output(&["checkout", "no-existe"]).status.success());
    }
}

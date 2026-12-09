//! Crear un repo nuevo con sus archivos iniciales (REPO-08): README,
//! `.gitignore`, licencia, `.gitattributes` y Git LFS.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use freekraken_git::{GitError, Result};

use crate::runner::GitCli;

/// Texto que git pone en `.git/description` al crear un repo.
const DEFAULT_DESCRIPTION: &str = "Unnamed repository";

/// Finales de línea normalizados, salvo los guiones que piden los suyos.
const ATTRIBUTES: &str =
    "* text=auto\n*.sh text eol=lf\n*.bat text eol=crlf\n*.cmd text eol=crlf\n";

/// Lo que todo `.gitignore` inicial deja fuera, sea cual sea el lenguaje.
const IGNORE_COMMON: &str = include_str!("../templates/gitignore/common.txt");

/// Plantilla de `.gitignore` por lenguaje o entorno.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IgnoreTemplate {
    pub name: &'static str,
    content: &'static str,
}

macro_rules! ignore_templates {
    ($($name:literal => $file:literal,)*) => {
        /// Plantillas de `.gitignore` disponibles, por nombre.
        pub const IGNORE_TEMPLATES: &[IgnoreTemplate] = &[
            $(IgnoreTemplate {
                name: $name,
                content: include_str!(concat!("../templates/gitignore/", $file, ".txt")),
            },)*
        ];
    };
}

ignore_templates! {
    ".NET" => "dotnet",
    "C / C++" => "cpp",
    "Go" => "go",
    "Java" => "java",
    "Node.js" => "node",
    "PHP" => "php",
    "Python" => "python",
    "Ruby" => "ruby",
    "Rust" => "rust",
    "Unity" => "unity",
}

impl IgnoreTemplate {
    fn text(&self) -> String {
        format!("{}\n{IGNORE_COMMON}", self.content)
    }
}

/// Licencia con su texto completo (identificador SPDX).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct License {
    pub id: &'static str,
    content: &'static str,
}

macro_rules! licenses {
    ($($id:literal,)*) => {
        /// Licencias que se pueden añadir a un repo nuevo.
        pub const LICENSES: &[License] = &[
            $(License {
                id: $id,
                content: include_str!(concat!("../templates/license/", $id, ".txt")),
            },)*
        ];
    };
}

licenses! {
    "MIT",
    "Apache-2.0",
    "BSD-3-Clause",
    "MPL-2.0",
    "GPL-3.0",
    "AGPL-3.0",
    "Unlicense",
}

impl License {
    /// Texto con el año y el titular, en las licencias que los llevan.
    pub fn text(&self, year: i32, holder: &str) -> String {
        self.content
            .replace("{year}", &year.to_string())
            .replace("{holder}", holder)
    }

    /// Si el texto nombra al titular.
    pub fn names_holder(&self) -> bool {
        self.content.contains("{holder}")
    }
}

/// Cómo es el repo que se crea.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoSetup {
    pub path: PathBuf,
    /// Rama inicial; sin ella, la que tenga git por defecto.
    pub branch: Option<String>,
    pub name: String,
    pub description: String,
    pub readme: bool,
    pub ignore: Option<IgnoreTemplate>,
    pub license: Option<License>,
    /// Titular y año de la licencia.
    pub holder: String,
    pub year: i32,
    pub attributes: bool,
    /// Patrones que sigue Git LFS (vacío: sin LFS).
    pub lfs: Vec<String>,
}

/// Escribe `content` en un archivo nuevo: si ya existe, se respeta.
fn write_new(path: &Path, content: &str) -> Result<()> {
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => Ok(file.write_all(content.as_bytes())?),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err.into()),
    }
}

impl RepoSetup {
    /// Crea el repo y sus archivos, sin commitear nada. Los que ya estén en
    /// la carpeta no se tocan. Si lo único que falla es Git LFS, el repo
    /// queda creado y se devuelve ese error para avisar.
    pub fn create(&self, base: &GitCli) -> Result<Option<GitError>> {
        if let Some(branch) = &self.branch {
            base.check_branch_name(branch)?;
        }
        crate::advanced::init(&self.path, self.branch.as_deref(), base)?;
        let git = base.at(self.path.clone());
        let description = self.description.trim();
        if !description.is_empty() {
            let file = self.path.join(".git").join("description");
            std::fs::write(file, format!("{description}\n"))?;
        }
        if self.readme {
            let mut text = format!("# {}\n", self.name);
            if !description.is_empty() {
                text.push('\n');
                text.push_str(description);
                text.push('\n');
            }
            write_new(&self.path.join("README.md"), &text)?;
        }
        if let Some(ignore) = &self.ignore {
            write_new(&self.path.join(".gitignore"), &ignore.text())?;
        }
        if let Some(license) = &self.license {
            let text = license.text(self.year, &self.holder);
            write_new(&self.path.join("LICENSE"), &text)?;
        }
        if self.attributes {
            write_new(&self.path.join(".gitattributes"), ATTRIBUTES)?;
        }
        if self.lfs.is_empty() {
            return Ok(None);
        }
        let lfs = git
            .run(&["lfs", "install", "--local"], None)
            .and_then(|_| self.lfs.iter().try_for_each(|p| git.lfs_track(p).map(drop)));
        Ok(lfs.err())
    }
}

impl GitCli {
    /// Descripción del repo (`.git/description`), si alguien la escribió.
    pub fn description(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.workdir().join(".git").join("description")).ok()?;
        let text = text.trim();
        (!text.is_empty() && !text.starts_with(DEFAULT_DESCRIPTION)).then(|| text.to_owned())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use freekraken_test_support::TestRepo;
    use pretty_assertions::assert_eq;

    use super::{IGNORE_TEMPLATES, LICENSES, RepoSetup};
    use crate::GitCli;

    #[test]
    fn creates_a_repo_with_its_first_files() {
        let repo = TestRepo::new();
        let base = repo
            .isolated_env()
            .into_iter()
            .fold(GitCli::new(repo.path()), |git, (k, v)| git.with_env(k, v));
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("app");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("README.md"), "ya estaba\n").unwrap();
        let setup = RepoSetup {
            path: path.clone(),
            branch: Some("trunk".into()),
            name: "app".into(),
            description: "Una app".into(),
            readme: true,
            ignore: IGNORE_TEMPLATES.iter().find(|i| i.name == "Rust").copied(),
            license: LICENSES.first().copied(),
            holder: "Ana".into(),
            year: 2026,
            attributes: true,
            lfs: Vec::new(),
        };
        assert!(setup.create(&base).unwrap().is_none());

        let git = base.at(path.clone());
        assert_eq!(git.symbolic_head().as_deref(), Some("refs/heads/trunk"));
        assert_eq!(git.description().as_deref(), Some("Una app"));
        let read = |name: &str| std::fs::read_to_string(path.join(name)).unwrap();
        assert_eq!(read("README.md"), "ya estaba\n", "no se pisa lo que había");
        assert!(read(".gitignore").contains("/target/"));
        assert!(read("LICENSE").contains("Copyright (c) 2026 Ana"));
        assert!(read(".gitattributes").starts_with("* text=auto"));

        // Con un nombre de rama que git no admite no se crea nada.
        let other = tmp.path().join("otra");
        let bad = RepoSetup {
            path: other.clone(),
            branch: Some("no vale".into()),
            ..RepoSetup::default()
        };
        assert!(bad.create(&base).is_err());
        assert!(!other.exists());
    }

    #[test]
    fn without_a_description_there_is_none() {
        let repo = TestRepo::new();
        assert_eq!(GitCli::new(repo.path()).description(), None);
    }
}

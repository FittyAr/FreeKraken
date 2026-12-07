//! Permisos declarados en el manifiesto y la política que decide qué puede
//! hacer cada plugin en tiempo de ejecución.

use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use crate::PluginError;

/// Permiso que un plugin declara en `permissions`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Permission {
    /// Leer el repo: refs, estado, historial, commits.
    RepoRead,
    /// Pedir operaciones de la app (con su deshacer).
    RepoWrite,
    /// Peticiones HTTP a un host (`*.dominio` cubre los subdominios).
    Net(String),
    /// Leer y escribir una ruta del repo (`.` es todo el repo).
    Fs(String),
}

impl FromStr for Permission {
    type Err = PluginError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let bad = || PluginError::Manifest(format!("permiso «{text}» no válido"));
        match text {
            "repo:read" => return Ok(Self::RepoRead),
            "repo:write" => return Ok(Self::RepoWrite),
            _ => {}
        }
        if let Some(host) = text.strip_prefix("net:") {
            let host = host.to_ascii_lowercase();
            let bare = host.strip_prefix("*.").unwrap_or(&host);
            let valid = !bare.is_empty()
                && bare.len() <= 253
                && bare.split('.').all(|l| {
                    !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                });
            return if valid {
                Ok(Self::Net(host))
            } else {
                Err(bad())
            };
        }
        if let Some(path) = text.strip_prefix("fs:") {
            let path = path.trim_end_matches('/');
            let valid = path == "."
                || (!path.is_empty()
                    && !path.starts_with('/')
                    && !path.contains('\\')
                    && !path.contains(':')
                    && path
                        .split('/')
                        .all(|p| !p.is_empty() && p != "." && p != ".."));
            let path = if path.is_empty() { "." } else { path };
            let git_dir = path == ".git" || path.starts_with(".git/");
            return if valid && !git_dir {
                Ok(Self::Fs(path.to_owned()))
            } else {
                Err(bad())
            };
        }
        Err(bad())
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RepoRead => f.write_str("repo:read"),
            Self::RepoWrite => f.write_str("repo:write"),
            Self::Net(host) => write!(f, "net:{host}"),
            Self::Fs(path) => write!(f, "fs:{path}"),
        }
    }
}

/// Lo que se le permite a un plugin en ejecución: los permisos que declaró
/// y el usuario aceptó, el modo de confianza y el modo seguro global.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Policy {
    pub granted: Vec<Permission>,
    /// El usuario activó el modo de confianza para este plugin.
    pub trusted: bool,
    /// Modo seguro global: sin red ni programas externos, aunque se
    /// hayan concedido.
    pub safe_mode: bool,
    /// Programas declarados en el manifiesto.
    pub programs: Vec<String>,
}

/// Motivo por el que se negó una llamada.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Denied {
    #[error("falta el permiso {0}")]
    Missing(String),
    #[error("el modo seguro no permite {0}")]
    SafeMode(&'static str),
    #[error("hace falta el modo de confianza para ejecutar programas")]
    NotTrusted,
    #[error("el programa {0} no está declarado")]
    Program(String),
    #[error("la ruta {0} sale del repo")]
    Escape(String),
}

impl Policy {
    pub fn can_read_repo(&self) -> Result<(), Denied> {
        self.has(&Permission::RepoRead)
    }

    pub fn can_write_repo(&self) -> Result<(), Denied> {
        self.has(&Permission::RepoWrite)
    }

    fn has(&self, permission: &Permission) -> Result<(), Denied> {
        if self.granted.contains(permission) {
            Ok(())
        } else {
            Err(Denied::Missing(permission.to_string()))
        }
    }

    /// Si se puede pedir `url`: esquema http(s) y host concedido.
    pub fn can_fetch(&self, url: &str) -> Result<url::Url, Denied> {
        if self.safe_mode {
            return Err(Denied::SafeMode("la red"));
        }
        let parsed = url::Url::parse(url).map_err(|_| Denied::Missing(format!("net:{url}")))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(Denied::Missing(format!("net:{url}")));
        }
        let host = parsed
            .host_str()
            .map(str::to_ascii_lowercase)
            .ok_or_else(|| Denied::Missing(format!("net:{url}")))?;
        let allowed = self.granted.iter().any(|p| match p {
            Permission::Net(rule) => match rule.strip_prefix("*.") {
                Some(domain) => host.ends_with(&format!(".{domain}")),
                None => *rule == host,
            },
            _ => false,
        });
        if allowed {
            Ok(parsed)
        } else {
            Err(Denied::Missing(format!("net:{host}")))
        }
    }

    /// Ruta absoluta de `relative` dentro de `root` si algún `fs:` la cubre.
    /// Rechaza `..`, rutas absolutas, `.git` y enlaces que salgan del repo.
    pub fn resolve_fs(&self, root: &Path, relative: &str) -> Result<PathBuf, Denied> {
        let escape = || Denied::Escape(relative.to_owned());
        let rel = Path::new(relative);
        let mut clean = PathBuf::new();
        for part in rel.components() {
            match part {
                Component::Normal(p) => clean.push(p),
                Component::CurDir => {}
                _ => return Err(escape()),
            }
        }
        if clean
            .components()
            .next()
            .is_some_and(|c| c.as_os_str() == ".git")
        {
            return Err(escape());
        }
        let normalized = clean.to_string_lossy().replace('\\', "/");
        let covered = self.granted.iter().any(|p| match p {
            Permission::Fs(rule) if rule == "." => true,
            Permission::Fs(rule) => {
                normalized == *rule || normalized.starts_with(&format!("{rule}/"))
            }
            _ => false,
        });
        if !covered {
            return Err(Denied::Missing(format!("fs:{normalized}")));
        }
        let full = root.join(&clean);
        // Los enlaces simbólicos no pueden sacar la ruta del repo: se
        // comprueba el antepasado que exista.
        let canonical_root = root.canonicalize().map_err(|_| escape())?;
        let mut probe = full.clone();
        while !probe.exists() {
            if !probe.pop() {
                return Err(escape());
            }
        }
        let canonical = probe.canonicalize().map_err(|_| escape())?;
        if canonical.starts_with(&canonical_root) {
            Ok(full)
        } else {
            Err(escape())
        }
    }

    /// Si se puede ejecutar `program`.
    pub fn can_run(&self, program: &str) -> Result<(), Denied> {
        if self.safe_mode {
            return Err(Denied::SafeMode("programas externos"));
        }
        if !self.trusted {
            return Err(Denied::NotTrusted);
        }
        if self.programs.iter().any(|p| p == program) {
            Ok(())
        } else {
            Err(Denied::Program(program.to_owned()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn policy(perms: &[&str]) -> Policy {
        Policy {
            granted: perms.iter().map(|p| p.parse().unwrap()).collect(),
            ..Policy::default()
        }
    }

    #[test]
    fn parses_and_prints() {
        for text in [
            "repo:read",
            "repo:write",
            "net:api.github.com",
            "net:*.example.org",
            "fs:.",
            "fs:docs",
            "fs:.github",
        ] {
            assert_eq!(text.parse::<Permission>().unwrap().to_string(), text);
        }
        assert_eq!(
            "fs:docs/".parse::<Permission>().unwrap(),
            Permission::Fs("docs".into())
        );
        for bad in [
            "repo:all",
            "net:",
            "net:https://x.com",
            "net:a b",
            "fs:/etc",
            "fs:../x",
            "fs:a/../b",
            "fs:.git",
            "fs:.git/hooks",
            "exec:sh",
        ] {
            assert!(bad.parse::<Permission>().is_err(), "{bad}");
        }
    }

    #[test]
    fn network_needs_the_host() {
        let p = policy(&["net:api.example.com", "net:*.cdn.org"]);
        assert!(p.can_fetch("https://api.example.com/v1").is_ok());
        assert!(p.can_fetch("https://files.cdn.org/x").is_ok());
        assert_eq!(
            p.can_fetch("https://evil.com/").unwrap_err(),
            Denied::Missing("net:evil.com".into())
        );
        assert!(p.can_fetch("https://cdn.org/").is_err());
        assert!(p.can_fetch("file:///etc/passwd").is_err());
        let safe = Policy {
            safe_mode: true,
            ..p
        };
        assert_eq!(
            safe.can_fetch("https://api.example.com").unwrap_err(),
            Denied::SafeMode("la red")
        );
    }

    #[test]
    fn filesystem_stays_in_the_repo() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        let p = policy(&["fs:docs", "fs:CHANGELOG.md"]);
        assert!(p.resolve_fs(root, "docs/a.md").is_ok());
        assert!(p.resolve_fs(root, "CHANGELOG.md").is_ok());
        assert!(matches!(
            p.resolve_fs(root, "src/main.rs"),
            Err(Denied::Missing(_))
        ));
        assert!(matches!(
            p.resolve_fs(root, "docs/../src"),
            Err(Denied::Escape(_))
        ));
        assert!(matches!(
            p.resolve_fs(root, "/etc/passwd"),
            Err(Denied::Escape(_))
        ));
        let all = policy(&["fs:."]);
        assert!(matches!(
            all.resolve_fs(root, ".git/config"),
            Err(Denied::Escape(_))
        ));
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(), root.join("docs/out")).unwrap();
            assert!(matches!(
                p.resolve_fs(root, "docs/out/x"),
                Err(Denied::Escape(_))
            ));
        }
    }

    #[test]
    fn programs_need_trust_and_no_safe_mode() {
        let mut p = Policy {
            programs: vec!["cargo".into()],
            ..Policy::default()
        };
        assert_eq!(p.can_run("cargo"), Err(Denied::NotTrusted));
        p.trusted = true;
        assert!(p.can_run("cargo").is_ok());
        assert_eq!(p.can_run("sh"), Err(Denied::Program("sh".into())));
        p.safe_mode = true;
        assert!(matches!(p.can_run("cargo"), Err(Denied::SafeMode(_))));
    }

    #[test]
    fn repo_permissions() {
        let p = policy(&["repo:read"]);
        assert!(p.can_read_repo().is_ok());
        assert_eq!(
            p.can_write_repo(),
            Err(Denied::Missing("repo:write".into()))
        );
    }
}

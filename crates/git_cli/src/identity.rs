//! Identidad de git por cuenta (COMMIT-10) con los medios de git: un archivo
//! con el nombre y el email, y un `includeIf` en la configuración global que
//! lo aplica a los repos cuyo remoto coincide. Así vale también fuera de la
//! app. Necesita git 2.36 (`hasconfig:remote.*.url`).

use std::path::Path;

use freekraken_git::{GitError, Result};

use crate::GitCli;

/// Identidad de una cuenta. Un campo vacío es el de la identidad global.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountIdentity {
    pub name: String,
    pub email: String,
}

/// Patrones de remoto de `host` (o de `host/dueño`), por HTTPS y por SSH.
pub fn remote_patterns(host: &str, owner: Option<&str>) -> Vec<String> {
    let path = owner.map_or_else(|| "**".to_owned(), |o| format!("{o}/**"));
    vec![
        format!("https://{host}/{path}"),
        format!("https://*@{host}/{path}"),
        // Sin barra delante, `**` no cruza carpetas.
        format!("git@{host}:{}", owner.map_or("*/**", |_| path.as_str())),
        format!("ssh://git@{host}/{path}"),
    ]
}

fn include_key(pattern: &str) -> String {
    format!("includeIf.hasconfig:remote.*.url:{pattern}.path")
}

fn remove_if_exists(file: &Path) -> Result<()> {
    match std::fs::remove_file(file) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(GitError::Io(err)),
        _ => Ok(()),
    }
}

impl GitCli {
    /// La identidad guardada en `file`, si hay.
    pub fn account_identity(&self, file: &Path) -> Option<AccountIdentity> {
        if !file.exists() {
            return None;
        }
        let file = file.to_string_lossy();
        let get = |key: &str| {
            let out = self
                .run(&["config", "--file", &file, "--get", key], None)
                .ok()?;
            Some(out.stdout.trim().to_owned())
        };
        Some(AccountIdentity {
            name: get("user.name").unwrap_or_default(),
            email: get("user.email").unwrap_or_default(),
        })
    }

    /// Guarda la identidad en `file` y la aplica a los repos cuyo remoto
    /// encaja con `patterns`; `None` la quita. Los `includeIf` anteriores de
    /// ese archivo se sustituyen.
    pub fn set_account_identity(
        &self,
        file: &Path,
        patterns: &[String],
        identity: Option<&AccountIdentity>,
    ) -> Result<()> {
        let path = file.to_string_lossy().into_owned();
        for key in self.includes_of(&path)? {
            self.run(&["config", "--global", "--unset-all", "--", &key], None)?;
        }
        let Some(identity) = identity else {
            return remove_if_exists(file);
        };
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // El archivo se escribe de cero: un campo que se vació no queda.
        remove_if_exists(file)?;
        for (key, value) in [
            ("user.name", &identity.name),
            ("user.email", &identity.email),
        ] {
            if value.trim().is_empty() {
                continue;
            }
            self.run(&["config", "--file", &path, "--", key, value.trim()], None)?;
        }
        for pattern in patterns {
            self.run(
                &["config", "--global", "--", &include_key(pattern), &path],
                None,
            )?;
        }
        Ok(())
    }

    /// Claves `includeIf` de la configuración global que apuntan a `path`.
    fn includes_of(&self, path: &str) -> Result<Vec<String>> {
        // 1: no hay ninguna.
        let (code, out) = self.run_code(&[
            "config",
            "--global",
            "--null",
            "--get-regexp",
            r"^includeif\..*\.path$",
        ])?;
        if !matches!(code, Some(0 | 1)) {
            return Err(GitError::Backend(out.stderr.trim().to_owned()));
        }
        Ok(out
            .stdout
            .split('\0')
            .filter_map(|entry| entry.split_once('\n'))
            .filter(|(_, value)| *value == path)
            .map(|(key, _)| key.to_owned())
            .collect())
    }
}

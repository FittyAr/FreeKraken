//! Configuración de red de git: credential helper, certificados y
//! servidores sin verificación (AUTH-02 y AUTH-05).

use std::path::Path;

use freekraken_git::{GitError, Result};

use crate::GitCli;

/// Dónde se lee o escribe una clave de configuración.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigScope {
    /// `~/.gitconfig` (o `GIT_CONFIG_GLOBAL`).
    Global,
    /// `.git/config` del repo.
    Repo,
}

impl ConfigScope {
    fn flag(self) -> &'static str {
        match self {
            ConfigScope::Global => "--global",
            ConfigScope::Repo => "--local",
        }
    }
}

/// Clave de la CA propia de git.
const CA_INFO: &str = "http.sslCAInfo";

impl GitCli {
    /// Configuración extra para cada comando (`git -c clave=valor`), por
    /// ejemplo confiar en un servidor solo durante la sesión.
    #[must_use]
    pub fn with_config(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        let (key, value) = (key.into(), value.into());
        self.config.retain(|(k, _)| !k.eq_ignore_ascii_case(&key));
        self.config.push((key, value));
        self
    }

    /// Credential helper que git usaría para `url`, si hay alguno. Tiene en
    /// cuenta las secciones por URL (`credential.<url>.helper`); un valor
    /// vacío anula los anteriores, así que cuenta como ninguno.
    pub fn credential_helper(&self, url: &str) -> Option<String> {
        let (code, out) = self
            .run_code(&["config", "--get-urlmatch", "credential.helper", url])
            .ok()?;
        let value = out.stdout.trim();
        (code == Some(0) && !value.is_empty()).then(|| value.to_owned())
    }

    /// CA propia (`http.sslCAInfo`) de un ámbito.
    pub fn ssl_ca_info(&self, scope: ConfigScope) -> Option<String> {
        let (code, out) = self
            .run_code(&["config", scope.flag(), "--get", CA_INFO])
            .ok()?;
        let value = out.stdout.trim();
        (code == Some(0) && !value.is_empty()).then(|| value.to_owned())
    }

    /// Fija (o quita, con `None`) la CA propia de un ámbito. El archivo
    /// debe existir.
    pub fn set_ssl_ca_info(&self, scope: ConfigScope, path: Option<&Path>) -> Result<()> {
        match path {
            Some(path) => {
                if !path.is_file() {
                    return Err(GitError::Backend(format!(
                        "no existe el archivo {}",
                        path.display()
                    )));
                }
                let value = path.to_string_lossy();
                self.run(&["config", scope.flag(), CA_INFO, value.as_ref()], None)
                    .map(|_| ())
            }
            None => self.unset(scope, CA_INFO),
        }
    }

    /// Servidores en los que el usuario desactivó la verificación del
    /// certificado de forma permanente (`http.<url>.sslVerify = false` en
    /// la configuración global).
    pub fn unverified_servers(&self) -> Vec<String> {
        let Ok((Some(0), out)) = self.run_code(&[
            "config",
            "--global",
            "--get-regexp",
            r"^http\..+\.sslverify$",
        ]) else {
            return Vec::new();
        };
        out.stdout
            .lines()
            .filter_map(|line| {
                let (key, value) = line.split_once(' ').unwrap_or((line, ""));
                let url = key.strip_prefix("http.")?.strip_suffix(".sslverify")?;
                is_false(value).then(|| url.to_owned())
            })
            .collect()
    }

    /// Activa o desactiva para siempre la verificación del certificado de
    /// `server` (`https://host/`).
    pub fn set_server_verification(&self, server: &str, verify: bool) -> Result<()> {
        let key = verify_key(server);
        if verify {
            self.unset(ConfigScope::Global, &key)
        } else {
            self.run(&["config", "--global", &key, "false"], None)
                .map(|_| ())
        }
    }

    /// `git config --unset`; que la clave no exista no es un error.
    fn unset(&self, scope: ConfigScope, key: &str) -> Result<()> {
        match self.run_code(&["config", scope.flag(), "--unset-all", key])? {
            // 5: la clave no estaba.
            (Some(0 | 5), _) => Ok(()),
            (code, out) => Err(GitError::Command {
                command: "config".into(),
                code,
                stderr: out.stderr.trim().to_owned(),
            }),
        }
    }
}

/// Clave que desactiva la verificación de `server`.
pub fn verify_key(server: &str) -> String {
    format!("http.{server}.sslVerify")
}

fn is_false(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "false" | "no" | "off" | "0" | ""
    )
}

/// Si el error de git es por un certificado que no se pudo verificar,
/// devuelve el servidor (`https://host[:puerto]/`, sin usuario ni ruta).
/// Los mensajes de curl no se traducen; la URL se busca entre comillas
/// porque el resto del texto de git sí puede venir traducido.
pub fn certificate_failure(error: &str) -> Option<String> {
    let lower = error.to_lowercase();
    let is_certificate = [
        "ssl certificate problem",
        "server certificate verification failed",
        "certificate verify failed",
        "unable to get local issuer certificate",
        "self-signed certificate",
        "self signed certificate",
        "does not match target host name",
        "sec_e_untrusted_root",
        "certificate chain was issued by an authority that is not trusted",
    ]
    .iter()
    .any(|needle| lower.contains(needle));
    if !is_certificate {
        return None;
    }
    error.split('\'').find_map(server_of)
}

/// `https://usuario@host:puerto/ruta` → `https://host:puerto/`.
pub fn server_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let authority = rest.split('/').next()?;
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    (!host.is_empty()).then(|| format!("{}://{host}/", scheme.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn certificate_errors_name_their_server() {
        assert_eq!(
            certificate_failure(
                "fatal: unable to access 'https://ana@git.casa.test:8443/equipo/app.git/': SSL certificate problem: self-signed certificate"
            )
            .as_deref(),
            Some("https://git.casa.test:8443/")
        );
        // git en español; el mensaje de GnuTLS no se traduce.
        assert_eq!(
            certificate_failure(
                "fatal: no se pudo acceder a 'https://git.test/x.git/': server certificate verification failed. CAfile: none CRLfile: none"
            )
            .as_deref(),
            Some("https://git.test/")
        );
        assert_eq!(
            certificate_failure(
                "fatal: unable to access 'https://git.test/x.git/': Could not resolve host: git.test"
            ),
            None
        );
        assert_eq!(server_of("ssh://git@host/x"), None);
    }
}

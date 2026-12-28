//! Credenciales guardadas en el llavero del sistema.
//!
//! Si el usuario no tiene un credential helper, git vuelve a preguntar en
//! cada operación. La app puede guardar la respuesta en el llavero
//! (Keychain, Credential Manager o Secret Service) bajo una clave que sale
//! de la pregunta: la URL para el usuario y la contraseña de HTTPS, y la
//! ruta de la clave para la passphrase de ssh. Como el llavero no permite
//! listar entradas, se guarda también un índice para «olvidar todas».

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

/// Servicio de las entradas del llavero (el mismo que los tokens).
const SERVICE: &str = "freekraken";
/// Entrada con la lista de claves guardadas.
const INDEX: &str = "git-credential-index";
/// Prefijo de cada credencial.
const PREFIX: &str = "git-credential:";

/// Error del llavero, listo para mostrar.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("llavero del sistema: {0}")]
pub struct KeyringError(pub String);

/// Almacén de secretos por nombre.
pub trait SecretStore: Send + Sync {
    fn get(&self, name: &str) -> Result<Option<String>, KeyringError>;
    fn set(&self, name: &str, secret: &str) -> Result<(), KeyringError>;
    fn delete(&self, name: &str) -> Result<(), KeyringError>;
}

/// Llavero del sistema, bajo el servicio del perfil.
#[derive(Debug)]
pub struct KeyringSecrets {
    service: String,
}

impl Default for KeyringSecrets {
    fn default() -> Self {
        Self::new(SERVICE)
    }
}

impl KeyringSecrets {
    /// Llavero bajo `service` (uno por perfil).
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    fn entry(&self, name: &str) -> Result<freekraken_keychain::Entry, KeyringError> {
        freekraken_keychain::entry(&self.service, name).map_err(|err| KeyringError(err.to_string()))
    }
}

impl SecretStore for KeyringSecrets {
    fn get(&self, name: &str) -> Result<Option<String>, KeyringError> {
        match self.entry(name)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(freekraken_keychain::Error::NoEntry) => Ok(None),
            Err(err) => Err(KeyringError(err.to_string())),
        }
    }

    fn set(&self, name: &str, secret: &str) -> Result<(), KeyringError> {
        self.entry(name)?
            .set_password(secret)
            .map_err(|err| KeyringError(err.to_string()))
    }

    fn delete(&self, name: &str) -> Result<(), KeyringError> {
        match self.entry(name)?.delete_credential() {
            Ok(()) | Err(freekraken_keychain::Error::NoEntry) => Ok(()),
            Err(err) => Err(KeyringError(err.to_string())),
        }
    }
}

/// Secretos en memoria (tests y modo portátil).
#[derive(Debug, Default)]
pub struct MemorySecrets {
    secrets: Mutex<HashMap<String, String>>,
}

impl MemorySecrets {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, HashMap<String, String>>, KeyringError> {
        self.secrets
            .lock()
            .map_err(|_| KeyringError("bloqueo envenenado".into()))
    }
}

impl SecretStore for MemorySecrets {
    fn get(&self, name: &str) -> Result<Option<String>, KeyringError> {
        Ok(self.lock()?.get(name).cloned())
    }

    fn set(&self, name: &str, secret: &str) -> Result<(), KeyringError> {
        self.lock()?.insert(name.to_owned(), secret.to_owned());
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<(), KeyringError> {
        self.lock()?.remove(name);
        Ok(())
    }
}

/// Qué pide una pregunta que se puede guardar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavedKind {
    /// Usuario de HTTPS (`Username for 'https://host'`).
    Username { url: String },
    /// Contraseña o token de HTTPS (`Password for 'https://user@host'`).
    Password { url: String },
    /// Passphrase de una clave de ssh.
    Passphrase { key: String },
}

impl SavedKind {
    /// Reconoce la pregunta por lo que va entre comillas, así que funciona
    /// con git en cualquier idioma. `None` si no se puede guardar (host
    /// desconocido, preguntas sin URL…).
    pub fn of(prompt: &str) -> Option<Self> {
        let start = prompt.find('\'')? + 1;
        let end = start + prompt[start..].find('\'')?;
        let quoted = &prompt[start..end];
        if let Some(rest) = quoted
            .strip_prefix("https://")
            .or_else(|| quoted.strip_prefix("http://"))
        {
            let authority = rest.split('/').next().unwrap_or_default();
            if authority.is_empty() {
                return None;
            }
            let url = quoted.to_owned();
            return Some(if authority.contains('@') {
                SavedKind::Password { url }
            } else {
                SavedKind::Username { url }
            });
        }
        let lower = prompt.to_lowercase();
        (lower.contains("passphrase") && !quoted.is_empty()).then(|| SavedKind::Passphrase {
            key: quoted.to_owned(),
        })
    }

    /// URL de HTTPS de la pregunta, sin el usuario (para consultar el
    /// credential helper de git).
    pub fn https_url(&self) -> Option<String> {
        let url = match self {
            SavedKind::Username { url } | SavedKind::Password { url } => url,
            SavedKind::Passphrase { .. } => return None,
        };
        let (scheme, rest) = url.split_once("://")?;
        let rest = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
        Some(format!("{scheme}://{rest}"))
    }

    fn name(&self) -> String {
        match self {
            SavedKind::Username { url } => format!("{PREFIX}username:{url}"),
            SavedKind::Password { url } => format!("{PREFIX}password:{url}"),
            SavedKind::Passphrase { key } => format!("{PREFIX}passphrase:{key}"),
        }
    }
}

/// Credenciales de git y ssh guardadas en un [`SecretStore`].
#[derive(Clone)]
pub struct SavedCredentials {
    store: Arc<dyn SecretStore>,
}

impl std::fmt::Debug for SavedCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavedCredentials").finish_non_exhaustive()
    }
}

impl SavedCredentials {
    pub fn new(store: Arc<dyn SecretStore>) -> Self {
        Self { store }
    }

    /// En memoria (tests).
    pub fn in_memory() -> Self {
        Self::new(Arc::new(MemorySecrets::default()))
    }

    /// Respuesta guardada para la pregunta, si la hay.
    pub fn get(&self, prompt: &str) -> Option<String> {
        let kind = SavedKind::of(prompt)?;
        match self.store.get(&kind.name()) {
            Ok(answer) => answer,
            Err(err) => {
                tracing::warn!(%err, "no se pudo leer una credencial guardada");
                None
            }
        }
    }

    /// Guarda la respuesta a la pregunta.
    pub fn save(&self, prompt: &str, answer: &str) -> Result<(), KeyringError> {
        let Some(kind) = SavedKind::of(prompt) else {
            return Ok(());
        };
        let name = kind.name();
        self.store.set(&name, answer)?;
        let mut index = self.index();
        if index.insert(name) {
            self.write_index(&index)?;
        }
        Ok(())
    }

    /// Olvida la respuesta a la pregunta (por ejemplo, si dejó de servir).
    pub fn forget(&self, prompt: &str) -> Result<(), KeyringError> {
        let Some(kind) = SavedKind::of(prompt) else {
            return Ok(());
        };
        let name = kind.name();
        self.store.delete(&name)?;
        let mut index = self.index();
        if index.remove(&name) {
            self.write_index(&index)?;
        }
        Ok(())
    }

    /// Cuántas credenciales hay guardadas.
    pub fn count(&self) -> usize {
        self.index().len()
    }

    /// Olvida todas las credenciales guardadas por la app.
    pub fn forget_all(&self) -> Result<usize, KeyringError> {
        let index = self.index();
        for name in &index {
            self.store.delete(name)?;
        }
        self.store.delete(INDEX)?;
        Ok(index.len())
    }

    fn index(&self) -> BTreeSet<String> {
        match self.store.get(INDEX) {
            Ok(Some(text)) => text.lines().map(str::to_owned).collect(),
            Ok(None) => BTreeSet::new(),
            Err(err) => {
                tracing::warn!(%err, "no se pudo leer el índice de credenciales");
                BTreeSet::new()
            }
        }
    }

    fn write_index(&self, index: &BTreeSet<String>) -> Result<(), KeyringError> {
        if index.is_empty() {
            return self.store.delete(INDEX);
        }
        let text: Vec<&str> = index.iter().map(String::as_str).collect();
        self.store.set(INDEX, &text.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn prompts_map_to_what_they_ask() {
        assert_eq!(
            SavedKind::of("Username for 'https://github.com': "),
            Some(SavedKind::Username {
                url: "https://github.com".into()
            })
        );
        let password = SavedKind::of("Contraseña para 'http://ana@git.casa.test:3000': ").unwrap();
        assert_eq!(
            password,
            SavedKind::Password {
                url: "http://ana@git.casa.test:3000".into()
            }
        );
        assert_eq!(
            password.https_url().as_deref(),
            Some("http://git.casa.test:3000")
        );
        assert_eq!(
            SavedKind::of("Enter passphrase for key '/home/a/.ssh/id_ed25519': "),
            Some(SavedKind::Passphrase {
                key: "/home/a/.ssh/id_ed25519".into()
            })
        );
        assert_eq!(
            SavedKind::of("Are you sure you want to continue connecting (yes/no)? "),
            None
        );
        assert_eq!(SavedKind::of("Password: "), None);
    }

    #[test]
    fn credentials_are_saved_forgotten_and_listed() {
        let saved = SavedCredentials::in_memory();
        let user = "Username for 'https://git.test': ";
        let password = "Password for 'https://ana@git.test': ";
        assert_eq!(saved.get(user), None);
        saved.save(user, "ana").unwrap();
        saved.save(password, "s3creto").unwrap();
        saved.save(password, "otro").unwrap();
        // Ignora lo que no se puede guardar.
        saved.save("Password: ", "x").unwrap();
        assert_eq!(saved.get(user).as_deref(), Some("ana"));
        assert_eq!(saved.get(password).as_deref(), Some("otro"));
        assert_eq!(saved.count(), 2);

        saved.forget(password).unwrap();
        assert_eq!(saved.get(password), None);
        assert_eq!(saved.count(), 1);

        saved.save(password, "s3creto").unwrap();
        assert_eq!(saved.forget_all().unwrap(), 2);
        assert_eq!(saved.get(user), None);
        assert_eq!(saved.get(password), None);
        assert_eq!(saved.count(), 0);
    }
}

//! Dónde se guardan los tokens: el llavero del sistema (o memoria en tests).

use std::collections::HashMap;
use std::sync::Mutex;

use crate::{Account, HostError, Result};

/// Servicio con el que se guardan las entradas del llavero del perfil
/// predeterminado.
const SERVICE: &str = "freekraken";

/// Guarda y lee los tokens de las cuentas (y otros secretos, por clave).
pub trait TokenStore: Send + Sync {
    /// Secreto guardado con la clave `key`.
    fn get_key(&self, key: &str) -> Result<String>;
    fn set_key(&self, key: &str, token: &str) -> Result<()>;
    fn delete_key(&self, key: &str) -> Result<()>;

    fn get(&self, account: &Account) -> Result<String> {
        self.get_key(&account.key())
    }
    fn set(&self, account: &Account, token: &str) -> Result<()> {
        self.set_key(&account.key(), token)
    }
    fn delete(&self, account: &Account) -> Result<()> {
        self.delete_key(&account.key())
    }
}

/// Llavero del sistema (Keychain, Credential Manager o Secret Service),
/// bajo el servicio del perfil.
#[derive(Debug)]
pub struct KeyringStore {
    service: String,
}

impl Default for KeyringStore {
    fn default() -> Self {
        Self::new(SERVICE)
    }
}

impl KeyringStore {
    /// Llavero bajo `service` (uno por perfil).
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }
}

fn keyring_error(err: &freekraken_keychain::Error) -> HostError {
    match err {
        freekraken_keychain::Error::NoEntry => HostError::MissingToken,
        other => HostError::Keyring(other.to_string()),
    }
}

impl TokenStore for KeyringStore {
    fn get_key(&self, key: &str) -> Result<String> {
        freekraken_keychain::entry(&self.service, key)
            .and_then(|entry| entry.get_password())
            .map_err(|err| keyring_error(&err))
    }

    fn set_key(&self, key: &str, token: &str) -> Result<()> {
        freekraken_keychain::entry(&self.service, key)
            .and_then(|entry| entry.set_password(token))
            .map_err(|err| keyring_error(&err))
    }

    fn delete_key(&self, key: &str) -> Result<()> {
        match freekraken_keychain::entry(&self.service, key)
            .and_then(|entry| entry.delete_credential())
        {
            Ok(()) | Err(freekraken_keychain::Error::NoEntry) => Ok(()),
            Err(err) => Err(keyring_error(&err)),
        }
    }
}

/// Tokens en memoria (tests y modo portátil sin llavero).
#[derive(Debug, Default)]
pub struct MemoryStore {
    tokens: Mutex<HashMap<String, String>>,
}

impl TokenStore for MemoryStore {
    fn get_key(&self, key: &str) -> Result<String> {
        self.tokens
            .lock()
            .map_err(|_| HostError::Keyring("bloqueo envenenado".into()))?
            .get(key)
            .cloned()
            .ok_or(HostError::MissingToken)
    }

    fn set_key(&self, key: &str, token: &str) -> Result<()> {
        self.tokens
            .lock()
            .map_err(|_| HostError::Keyring("bloqueo envenenado".into()))?
            .insert(key.to_owned(), token.to_owned());
        Ok(())
    }

    fn delete_key(&self, key: &str) -> Result<()> {
        self.tokens
            .lock()
            .map_err(|_| HostError::Keyring("bloqueo envenenado".into()))?
            .remove(key);
        Ok(())
    }
}

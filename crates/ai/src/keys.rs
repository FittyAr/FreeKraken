//! Dónde se guarda la clave de API: el llavero del sistema (o memoria en
//! tests).

use std::collections::HashMap;
use std::sync::Mutex;

use crate::{AiError, Provider, Result};

const SERVICE: &str = "freekraken";

/// Guarda y lee la clave de cada proveedor.
pub trait KeyStore: Send + Sync {
    /// La clave guardada, o `None` si no hay.
    fn get(&self, provider: Provider) -> Result<Option<String>>;
    fn set(&self, provider: Provider, key: &str) -> Result<()>;
    fn delete(&self, provider: Provider) -> Result<()>;
}

/// Llavero del sistema, bajo el servicio del perfil.
#[derive(Debug)]
pub struct KeyringKeys {
    service: String,
}

impl Default for KeyringKeys {
    fn default() -> Self {
        Self::new(SERVICE)
    }
}

impl KeyringKeys {
    /// Llavero bajo `service` (uno por perfil).
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    fn entry(&self, provider: Provider) -> Result<freekraken_keychain::Entry> {
        freekraken_keychain::entry(&self.service, provider.key_name())
            .map_err(|err| AiError::Keyring(err.to_string()))
    }
}

impl KeyStore for KeyringKeys {
    fn get(&self, provider: Provider) -> Result<Option<String>> {
        match self.entry(provider)?.get_password() {
            Ok(key) => Ok(Some(key)),
            Err(freekraken_keychain::Error::NoEntry) => Ok(None),
            Err(err) => Err(AiError::Keyring(err.to_string())),
        }
    }

    fn set(&self, provider: Provider, key: &str) -> Result<()> {
        self.entry(provider)?
            .set_password(key)
            .map_err(|err| AiError::Keyring(err.to_string()))
    }

    fn delete(&self, provider: Provider) -> Result<()> {
        match self.entry(provider)?.delete_credential() {
            Ok(()) | Err(freekraken_keychain::Error::NoEntry) => Ok(()),
            Err(err) => Err(AiError::Keyring(err.to_string())),
        }
    }
}

/// Claves en memoria (tests).
#[derive(Debug, Default)]
pub struct MemoryKeys {
    keys: Mutex<HashMap<Provider, String>>,
}

impl MemoryKeys {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, HashMap<Provider, String>>> {
        self.keys
            .lock()
            .map_err(|_| AiError::Keyring("bloqueo envenenado".into()))
    }
}

impl KeyStore for MemoryKeys {
    fn get(&self, provider: Provider) -> Result<Option<String>> {
        Ok(self.lock()?.get(&provider).cloned())
    }

    fn set(&self, provider: Provider, key: &str) -> Result<()> {
        self.lock()?.insert(provider, key.to_owned());
        Ok(())
    }

    fn delete(&self, provider: Provider) -> Result<()> {
        self.lock()?.remove(&provider);
        Ok(())
    }
}

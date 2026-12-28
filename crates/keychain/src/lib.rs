//! Llavero del sistema: Secret Service en Linux, Keychain en macOS y
//! Credential Manager en Windows.
//!
//! El almacén se abre en cada operación. Compartir uno durante toda la
//! ejecución (lo que hace el crate `keyring` 4) deja los secretos sin leer
//! hasta reiniciar la app si el servicio de Linux se reinicia o arranca
//! después que ella.

#[cfg(target_os = "macos")]
use apple_native_keyring_store::keychain::Store;
use keyring_core::api::CredentialStoreApi;
pub use keyring_core::{Entry, Error, Result};
#[cfg(windows)]
use windows_native_keyring_store::Store;
#[cfg(all(unix, not(target_os = "macos")))]
use zbus_secret_service_keyring_store::Store;

/// Entrada `name` del servicio `service`, exista o no todavía.
pub fn entry(service: &str, name: &str) -> Result<Entry> {
    Store::new()?.build(service, name, None)
}

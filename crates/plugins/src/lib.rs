//! Plugins de FreeKraken.
//!
//! Los plugins se escriben en Lua 5.4 (incluida en el binario con `mlua`) y
//! corren en una sandbox: sin `io`, `os` ni red salvo lo que su
//! `manifest.toml` declara y el usuario acepta. Cada plugin tiene su propio
//! hilo con una cola de mensajes y límites de tiempo y memoria; si falla o
//! se pasa de un límite, se desactiva con un aviso.
//!
//! Se distribuyen desde la rama huérfana `plugin-registry` del repo: el
//! índice y la lista de bloqueo van firmados con minisign (la clave de las
//! releases) con un serial y una fecha, y cada plugin con su manifiesto
//! firmado y los SHA-256 de sus archivos.
//!
//! Este crate no depende de GPUI: la app dibuja los menús, paneles y
//! formularios a partir de lo que declara cada manifiesto.

pub mod call;
pub mod devtools;
pub mod install;
pub mod manager;
pub mod manifest;
pub mod panel;
pub mod permission;
pub mod registry;
pub mod runtime;
pub mod settings;
pub mod state;
pub mod texts;
mod worker;

#[cfg(test)]
mod example_tests;

pub use call::{Call, CallContext, ColumnCommit, Level, PluginEvent, Reply, RepoOp, Target};
pub use manager::{
    Contribution, PluginInfo, PluginManager, PluginStatus, Rescan, RuntimeConfig, Scanned,
};
pub use manifest::{CommandContext, Hook, Manifest};
pub use panel::{Block, Field, FieldKind, ListItem, Panel, PanelEvent, TextStyle};
pub use permission::{Permission, Policy};
pub use registry::{Blocklist, Index, IndexEntry, RegistryClient};
pub use runtime::Limits;
pub use settings::{SettingDecl, SettingKind};
pub use state::Source;
/// Valor de un ajuste de plugin.
pub use toml::Value as SettingValue;
pub use worker::ReplyReceiver;

/// Errores del sistema de plugins.
#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    #[error("manifiesto no válido: {0}")]
    Manifest(String),
    #[error("registro: {0}")]
    Registry(String),
    #[error("firma no válida: {0}")]
    Signature(String),
    #[error("{0} es más antiguo que el último visto (posible repetición)")]
    Replayed(String),
    #[error("{0} tiene {1} días: el registro parece congelado")]
    Stale(String, i64),
    #[error("el archivo {0} no coincide con su hash")]
    Hash(String),
    #[error("el plugin {0} está bloqueado: {1}")]
    Blocked(String, String),
    #[error("el plugin {0} necesita FreeKraken {1} o posterior")]
    TooNew(String, String),
    #[error("no hay ningún plugin {0}")]
    NotFound(String),
    #[error("red: {0}")]
    Network(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, PluginError>;

/// Versión de la app con la que se comparan los `min_freekraken`.
pub fn app_version() -> semver::Version {
    semver::Version::parse(env!("CARGO_PKG_VERSION"))
        .unwrap_or_else(|_| semver::Version::new(0, 0, 0))
}

/// `true` si `candidate` es una versión (semver) más nueva que `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (
        semver::Version::parse(candidate),
        semver::Version::parse(current),
    ) {
        (Ok(a), Ok(b)) => a > b,
        _ => false,
    }
}

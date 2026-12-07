//! Estado de los plugins instalados (`<datos>/plugins/state.toml`):
//! activados, permisos aceptados, modo de confianza, ajustes y el último
//! serial visto del registro.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// De dónde se instaló un plugin.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Del registro, con la firma y los hashes verificados.
    #[default]
    Registry,
    /// De una carpeta local (modo de desarrollo, sin firma).
    Local,
}

fn yes() -> bool {
    true
}

/// Estado de un plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginState {
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub trusted: bool,
    /// Permisos que el usuario aceptó.
    #[serde(default)]
    pub granted: Vec<String>,
    #[serde(default)]
    pub source: Source,
    /// Motivo por el que se desactivó solo (falló o superó un límite).
    #[serde(default)]
    pub failure: Option<String>,
    /// Ajustes distintos del predeterminado.
    #[serde(default)]
    pub settings: BTreeMap<String, toml::Value>,
}

impl Default for PluginState {
    fn default() -> Self {
        Self {
            enabled: true,
            trusted: false,
            granted: Vec::new(),
            source: Source::Registry,
            failure: None,
            settings: BTreeMap::new(),
        }
    }
}

/// Archivo de estado completo.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StateFile {
    /// Último serial firmado del índice y de la lista de bloqueo: uno
    /// menor es una repetición.
    #[serde(default)]
    pub index_serial: u64,
    #[serde(default)]
    pub blocklist_serial: u64,
    #[serde(default)]
    pub plugins: BTreeMap<String, PluginState>,
}

impl StateFile {
    /// Lee el estado; si falta o está dañado, empieza de cero (los plugins
    /// quedan sin permisos aceptados y no arrancan hasta confirmarlos).
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|err| {
                tracing::warn!(%err, "estado de plugins dañado; se empieza de cero");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    /// Guarda escribiendo antes en un archivo temporal.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn round_trips_and_survives_damage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugins/state.toml");
        assert_eq!(StateFile::load(&path), StateFile::default());
        let mut state = StateFile {
            index_serial: 4,
            ..StateFile::default()
        };
        let mut plugin = PluginState {
            granted: vec!["repo:read".into()],
            ..PluginState::default()
        };
        plugin.settings.insert("n".into(), toml::Value::Integer(2));
        state.plugins.insert("demo".into(), plugin);
        state.save(&path).unwrap();
        assert_eq!(StateFile::load(&path), state);
        std::fs::write(&path, "esto no es toml [").unwrap();
        assert_eq!(StateFile::load(&path), StateFile::default());
    }
}

//! Ubicación de archivos de la aplicación según la plataforma.

use std::path::{Path, PathBuf};

/// Rutas de configuración, datos, caché y logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl AppPaths {
    /// Directorios estándar del sistema operativo (XDG, `AppData`,
    /// `Application Support`).
    pub fn from_system() -> Option<Self> {
        let dirs = directories::ProjectDirs::from("dev", "FreeKraken", "FreeKraken")?;
        Some(Self {
            config_dir: dirs.config_dir().to_owned(),
            data_dir: dirs.data_dir().to_owned(),
            cache_dir: dirs.cache_dir().to_owned(),
        })
    }

    /// Todos los directorios bajo una misma raíz (modo portable y tests).
    pub fn under(root: &Path) -> Self {
        Self {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
        }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.toml")
    }

    pub fn keymap_file(&self) -> PathBuf {
        self.config_dir.join("keymap.toml")
    }

    pub fn themes_dir(&self) -> PathBuf {
        self.config_dir.join("themes")
    }

    pub fn database_file(&self) -> PathBuf {
        self.data_dir.join("freekraken.db")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    /// Plugins instalados, su estado y la caché del registro.
    pub fn plugins_dir(&self) -> PathBuf {
        self.data_dir.join("plugins")
    }

    /// Diccionarios Hunspell propios del corrector (`.aff` + `.dic`) y la
    /// lista de palabras personal.
    pub fn dictionaries_dir(&self) -> PathBuf {
        self.config_dir.join("dictionaries")
    }

    pub fn avatars_dir(&self) -> PathBuf {
        self.cache_dir.join("avatars")
    }

    /// Crea los directorios que la aplicación necesita al arrancar.
    pub fn ensure(&self) -> std::io::Result<()> {
        for dir in [&self.config_dir, &self.data_dir, &self.cache_dir] {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::create_dir_all(self.logs_dir())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_layout() {
        let root = tempfile::tempdir().unwrap();
        let paths = AppPaths::under(root.path());
        paths.ensure().unwrap();
        assert!(paths.logs_dir().is_dir());
        assert_eq!(
            paths.settings_file(),
            root.path().join("config/settings.toml")
        );
        assert_eq!(
            paths.database_file(),
            root.path().join("data/freekraken.db")
        );
    }
}

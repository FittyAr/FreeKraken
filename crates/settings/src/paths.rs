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

    /// Valor aleatorio propio de esta instalación, para anonimizar los
    /// identificadores de la telemetría. Se crea la primera vez que se pide.
    pub fn install_salt(&self) -> String {
        let file = self.data_dir.join("install-salt");
        if let Ok(salt) = std::fs::read_to_string(&file)
            && salt.trim().len() >= 32
        {
            return salt.trim().to_owned();
        }
        let salt = random_hex();
        if let Err(err) =
            std::fs::create_dir_all(&self.data_dir).and_then(|()| std::fs::write(&file, &salt))
        {
            tracing::warn!(%err, "no se pudo guardar la sal de instalación");
        }
        salt
    }
}

/// 32 caracteres hex a partir de las claves aleatorias que el sistema da a
/// cada `RandomState`, mezcladas con la hora y el PID.
fn random_hex() -> String {
    use std::fmt::Write as _;
    use std::hash::{BuildHasher as _, Hasher as _};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut out = String::with_capacity(32);
    for i in 0..2_u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(nanos);
        h.write_u32(std::process::id());
        h.write_u64(i);
        let _ = write!(out, "{:016x}", h.finish());
    }
    out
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

    #[test]
    fn install_salt_is_random_and_stable() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let pa = AppPaths::under(a.path());
        let salt = pa.install_salt();
        assert_eq!(salt.len(), 32);
        assert_eq!(pa.install_salt(), salt);
        assert_ne!(AppPaths::under(b.path()).install_salt(), salt);
    }
}

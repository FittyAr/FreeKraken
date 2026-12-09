//! Preferencias de FreeKraken.
//!
//! Precedencia (de menor a mayor): valores por defecto → `settings.toml` →
//! variables de entorno `FREEKRAKEN_<SECCION>__<CAMPO>`.
//!
//! El guardado conserva comentarios y orden del archivo del usuario.

mod keymap;
mod model;
mod paths;
mod profiles;
mod watch;

use std::io::Write as _;
use std::path::{Path, PathBuf};

use figment2::Figment;
use figment2::providers::{Env, Format as _, Serialized, Toml};

pub use keymap::{Keymap, load_keymap, set_shortcut};
pub use model::*;
pub use paths::AppPaths;
pub use profiles::{
    global_git_configs, identity_gitconfig, keyring_service, list_profiles, profile_avatar,
    profile_paths, rename_profile, validate_profile_name,
};
pub use watch::FileWatcher;

/// Prefijo de las variables de entorno que sobrescriben preferencias.
pub const ENV_PREFIX: &str = "FREEKRAKEN_";

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("no se pudo leer la configuración: {0}")]
    Load(#[from] Box<figment2::Error>),
    #[error("no se pudo serializar la configuración: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("el archivo de configuración {path} no es TOML válido: {source}")]
    Parse {
        path: PathBuf,
        source: toml_edit::TomlError,
    },
    #[error("el archivo de atajos {path} no es válido: {source}")]
    Keymap {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("en {0}, `keys` no es una tabla")]
    KeymapTable(PathBuf),
    #[error("error de E/S en {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("no se pudo vigilar el archivo de configuración: {0}")]
    Watch(#[from] notify_debouncer_full::notify::Error),
}

pub type Result<T, E = SettingsError> = std::result::Result<T, E>;

/// Carga las preferencias aplicando las tres capas.
///
/// Si el archivo no existe se usan los valores por defecto.
pub fn load(path: &Path) -> Result<Settings> {
    // Solo `FREEKRAKEN_SECCION__CAMPO`: otras variables con el mismo prefijo
    // (las de los instaladores, como `FREEKRAKEN_VERSION`) no son
    // preferencias y harían rechazar toda la configuración.
    let env = Env::prefixed(ENV_PREFIX)
        .filter(|key| key.as_str().contains("__"))
        .split("__");
    load_with_env(path, env)
}

fn load_with_env(path: &Path, env: Env) -> Result<Settings> {
    Figment::from(Serialized::defaults(Settings::default()))
        .merge(Toml::file(path))
        .merge(env)
        .extract()
        .map_err(|e| SettingsError::Load(Box::new(e)))
}

/// Guarda las preferencias conservando comentarios, orden y formato del
/// archivo existente. La escritura es atómica.
pub fn save(path: &Path, settings: &Settings) -> Result<()> {
    let existing = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(source) => {
            return Err(SettingsError::Io {
                path: path.to_owned(),
                source,
            });
        }
    };
    let rendered = merge_into_document(&existing, settings, path)?;
    write_atomic(path, rendered.as_bytes())
}

/// Las preferencias como texto TOML.
pub fn to_toml(settings: &Settings) -> Result<String> {
    merge_into_document("", settings, Path::new("settings.toml"))
}

/// Esquema JSON de `settings.toml`, útil para autocompletado en editores.
pub fn json_schema() -> String {
    let schema = schemars::schema_for!(Settings);
    serde_json::to_string_pretty(&schema).unwrap_or_default()
}

fn merge_into_document(existing: &str, settings: &Settings, path: &Path) -> Result<String> {
    let mut doc: toml_edit::DocumentMut =
        existing.parse().map_err(|source| SettingsError::Parse {
            path: path.to_owned(),
            source,
        })?;
    let fresh: toml_edit::DocumentMut =
        toml::to_string(settings)?
            .parse()
            .map_err(|source| SettingsError::Parse {
                path: path.to_owned(),
                source,
            })?;
    merge_tables(doc.as_table_mut(), fresh.as_table());
    Ok(doc.to_string())
}

/// Copia `src` sobre `dst`: actualiza valores existentes manteniendo su
/// decoración (comentarios, espacios), añade claves nuevas y elimina las que
/// ya no existen.
fn merge_tables(dst: &mut toml_edit::Table, src: &toml_edit::Table) {
    let stale: Vec<String> = dst
        .iter()
        .map(|(k, _)| k.to_owned())
        .filter(|k| !src.contains_key(k))
        .collect();
    for key in stale {
        dst.remove(&key);
    }

    for (key, new_item) in src {
        match (dst.get_mut(key), new_item) {
            (Some(toml_edit::Item::Table(dst_table)), toml_edit::Item::Table(src_table)) => {
                merge_tables(dst_table, src_table);
            }
            (Some(toml_edit::Item::Value(old)), toml_edit::Item::Value(new)) => {
                let decor = old.decor().clone();
                *old = new.clone();
                *old.decor_mut() = decor;
            }
            _ => {
                dst.insert(key, new_item.clone());
            }
        }
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let io_err = |source| SettingsError::Io {
        path: path.to_owned(),
        source,
    };
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir).map_err(io_err)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(io_err)?;
    tmp.write_all(bytes).map_err(io_err)?;
    tmp.as_file().sync_all().map_err(io_err)?;
    tmp.persist(path).map_err(|e| io_err(e.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn no_env() -> Env {
        Env::prefixed("FREEKRAKEN_TEST_NEVER_SET_")
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let settings = load_with_env(&dir.path().join("settings.toml"), no_env()).unwrap();
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn partial_file_is_merged_over_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, "[appearance]\ntheme = \"light\"\n").unwrap();

        let settings = load_with_env(&path, no_env()).unwrap();

        assert_eq!(settings.appearance.theme, ThemeChoice::Light);
        assert_eq!(settings.general, General::default());
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, "[appearance]\nthme = \"light\"\n").unwrap();

        assert!(load_with_env(&path, no_env()).is_err());
    }

    #[test]
    fn telemetry_and_crash_reports_are_opt_in() {
        let privacy = Settings::default().privacy;
        assert!(!privacy.telemetry.enabled);
        assert!(privacy.telemetry.is_pending());
        assert!(!privacy.crash_reports.enabled);
    }

    #[test]
    fn old_telemetry_fields_still_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(
            &path,
            "[privacy]\notlp_endpoint = \"http://x\"\ncrash_dsn = \"https://k@h/1\"\n",
        )
        .unwrap();
        let privacy = load_with_env(&path, no_env()).unwrap().privacy;
        assert_eq!(privacy.collector_dsn.as_deref(), Some("https://k@h/1"));
    }

    #[test]
    fn save_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/settings.toml");
        let mut settings = Settings::default();
        settings.general.auto_fetch_minutes = 15;
        settings
            .privacy
            .telemetry
            .decide(true, jiff::Timestamp::UNIX_EPOCH);

        save(&path, &settings).unwrap();

        assert_eq!(load_with_env(&path, no_env()).unwrap(), settings);
    }

    #[test]
    fn coding_agents_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(
            &path,
            "[[tools.agents]]\nname = \"Uno\"\ncommand = \"uno {task}\"\n",
        )
        .unwrap();
        let mut settings = load_with_env(&path, no_env()).unwrap();
        assert_eq!(settings.tools.agents[0].command, "uno {task}");
        settings.tools.agents.push(AgentTool {
            name: "Dos".into(),
            command: "dos --dir {path}".into(),
        });
        save(&path, &settings).unwrap();
        let loaded = load_with_env(&path, no_env()).unwrap();
        assert_eq!(loaded.tools.agents.len(), 2);
        assert_eq!(loaded, settings);
    }

    #[test]
    fn save_preserves_user_comments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(
            &path,
            "# Mis preferencias\n[appearance]\n# claro de día\ntheme = \"light\" # inline\n",
        )
        .unwrap();
        let mut settings = load_with_env(&path, no_env()).unwrap();
        settings.appearance.theme = ThemeChoice::Dark;

        save(&path, &settings).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();

        assert!(text.starts_with("# Mis preferencias\n"), "{text}");
        assert!(
            text.contains("# claro de día\ntheme = \"dark\" # inline"),
            "{text}"
        );
    }

    #[test]
    fn zoom_is_clamped() {
        let mut appearance = Appearance {
            zoom: 10.0,
            ..Appearance::default()
        };
        assert!((appearance.clamped_zoom() - Appearance::MAX_ZOOM).abs() < f32::EPSILON);
        appearance.zoom = f32::NAN;
        assert!((appearance.clamped_zoom() - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn schema_is_valid_json() {
        let schema: serde_json::Value = serde_json::from_str(&json_schema()).unwrap();
        assert!(schema["properties"]["privacy"].is_object());
    }

    #[test]
    fn default_file_snapshot() {
        insta::assert_snapshot!(toml::to_string(&Settings::default()).unwrap());
    }
}

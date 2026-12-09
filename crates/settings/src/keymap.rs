//! Atajos de teclado del usuario (`keymap.toml`).
//!
//! ```toml
//! [keys]
//! "freekraken::Push" = "ctrl-alt-u"
//! "freekraken::Pull" = ["ctrl-shift-l", "f9"]
//! "freekraken::NewBranch" = [] # sin atajo
//! ```
//!
//! Lo que no está en el archivo conserva sus atajos por defecto.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use crate::{Result, SettingsError};

/// Teclas de cada acción que el usuario cambió.
pub type Keymap = BTreeMap<String, Vec<String>>;

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    keys: BTreeMap<String, Keys>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Keys {
    One(String),
    Many(Vec<String>),
}

/// Lee los atajos. Sin archivo, ninguno.
pub fn load_keymap(path: &Path) -> Result<Keymap> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Keymap::new()),
        Err(source) => {
            return Err(SettingsError::Io {
                path: path.to_owned(),
                source,
            });
        }
    };
    let file: File = toml::from_str(&text).map_err(|source| SettingsError::Keymap {
        path: path.to_owned(),
        source,
    })?;
    Ok(file
        .keys
        .into_iter()
        .map(|(action, keys)| {
            let keys = match keys {
                Keys::One(key) => vec![key],
                Keys::Many(keys) => keys,
            };
            (action, keys)
        })
        .collect())
}

/// Cambia los atajos de una acción (`None`: vuelve a los de por defecto) sin
/// tocar el resto del archivo ni sus comentarios.
pub fn set_shortcut(path: &Path, action: &str, keys: Option<&[String]>) -> Result<()> {
    let io = |source| SettingsError::Io {
        path: path.to_owned(),
        source,
    };
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(io(err)),
    };
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|source| SettingsError::Parse {
        path: path.to_owned(),
        source,
    })?;
    let table = doc
        .entry("keys")
        .or_insert_with(toml_edit::table)
        .as_table_like_mut()
        .ok_or_else(|| SettingsError::KeymapTable(path.to_owned()))?;
    match keys {
        None => {
            table.remove(action);
        }
        Some([key]) => {
            table.insert(action, toml_edit::value(key.as_str()));
        }
        Some(keys) => {
            let list: toml_edit::Array = keys.iter().map(String::as_str).collect();
            table.insert(action, toml_edit::value(list));
        }
    }
    crate::write_atomic(path, doc.to_string().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|k| (*k).to_owned()).collect()
    }

    #[test]
    fn missing_file_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            load_keymap(&dir.path().join("keymap.toml")).unwrap(),
            Keymap::new()
        );
    }

    #[test]
    fn shortcuts_are_saved_one_by_one_and_keep_comments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config").join("keymap.toml");
        set_shortcut(&path, "app::Push", Some(&strings(&["ctrl-alt-u"]))).unwrap();
        let text = format!("# mis atajos\n{}", std::fs::read_to_string(&path).unwrap());
        std::fs::write(&path, text).unwrap();
        set_shortcut(&path, "app::Pull", Some(&strings(&["f8", "f9"]))).unwrap();
        set_shortcut(&path, "app::NewBranch", Some(&[])).unwrap();

        let keymap = load_keymap(&path).unwrap();
        assert_eq!(keymap["app::Push"], ["ctrl-alt-u"]);
        assert_eq!(keymap["app::Pull"], ["f8", "f9"]);
        assert!(keymap["app::NewBranch"].is_empty());
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .starts_with("# mis atajos")
        );

        set_shortcut(&path, "app::Push", None).unwrap();
        assert!(!load_keymap(&path).unwrap().contains_key("app::Push"));
    }

    #[test]
    fn a_broken_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keymap.toml");
        std::fs::write(&path, "[keys]\n\"app::Push\" = 3\n").unwrap();
        assert!(load_keymap(&path).is_err());
    }
}

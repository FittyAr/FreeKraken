//! Perfiles: cada uno con su configuración, base de datos (cuentas,
//! recientes, sesión) y caché bajo `<datos>/profiles/<nombre>`. El perfil
//! predeterminado usa los directorios de siempre.

use crate::AppPaths;

/// Comprueba un nombre de perfil: letras, números, `-` y `_` (hasta 64).
pub fn validate_profile_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    let valid = !name.is_empty()
        && name.chars().count() <= 64
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_');
    if valid {
        Ok(name.to_owned())
    } else {
        Err("usa letras, números, `-` o `_`".to_owned())
    }
}

/// Directorios de `profile` (`None`: el predeterminado) a partir de los del
/// predeterminado.
pub fn profile_paths(root: &AppPaths, profile: Option<&str>) -> AppPaths {
    match profile {
        Some(name) => AppPaths::under(&root.data_dir.join("profiles").join(name)),
        None => root.clone(),
    }
}

/// Perfiles creados (sin el predeterminado), en orden alfabético.
pub fn list_profiles(root: &AppPaths) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root.data_dir.join("profiles")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| validate_profile_name(name).as_deref() == Ok(name.as_str()))
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn names_are_checked() {
        assert_eq!(validate_profile_name(" trabajo "), Ok("trabajo".to_owned()));
        assert_eq!(validate_profile_name("año_2"), Ok("año_2".to_owned()));
        for bad in ["", "a/b", "..", "con espacio", &"x".repeat(65)] {
            assert!(validate_profile_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn profiles_live_under_the_default_data_dir() {
        let dir = tempfile::tempdir().unwrap();
        let root = AppPaths::under(dir.path());
        assert_eq!(profile_paths(&root, None), root);
        let work = profile_paths(&root, Some("trabajo"));
        assert_eq!(
            work.settings_file(),
            dir.path()
                .join("data/profiles/trabajo/config/settings.toml")
        );

        assert!(list_profiles(&root).is_empty());
        work.ensure().unwrap();
        profile_paths(&root, Some("Personal")).ensure().unwrap();
        std::fs::write(root.data_dir.join("profiles/suelto.txt"), "").unwrap();
        assert_eq!(list_profiles(&root), ["Personal", "trabajo"]);
    }
}

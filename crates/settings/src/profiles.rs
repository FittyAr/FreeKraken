//! Perfiles: cada uno con su configuración, base de datos (cuentas,
//! recientes, sesión) y caché bajo `<datos>/profiles/<nombre>`. El perfil
//! predeterminado usa los directorios de siempre.
//!
//! Un perfil con identidad de git propia la aplica con un archivo de
//! configuración global suyo (`GIT_CONFIG_GLOBAL`) que incluye primero la
//! configuración global del usuario y después pone `user.name` y
//! `user.email` (ver [`identity_gitconfig`]). Así sustituye a la identidad
//! global, pero la de cada repo (`.git/config`) sigue mandando.

use std::path::{Path, PathBuf};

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

/// Servicio del llavero del sistema de un perfil. El predeterminado usa
/// `freekraken`, como siempre; cada perfil, `freekraken-perfil-<id>`, con
/// un identificador que se crea la primera vez y se guarda en su carpeta
/// (`keyring-id`), así que renombrar el perfil no pierde los tokens ni las
/// claves. Si no se puede guardar, se usa el nombre del perfil.
pub fn keyring_service(paths: &AppPaths, profile: Option<&str>) -> String {
    use std::hash::{BuildHasher as _, Hasher as _};
    let Some(name) = profile else {
        return "freekraken".to_owned();
    };
    let file = paths.config_dir.join("keyring-id");
    let valid = |id: &str| id.len() == 16 && id.chars().all(|c| c.is_ascii_hexdigit());
    let id = match std::fs::read_to_string(&file) {
        Ok(id) if valid(id.trim()) => Some(id.trim().to_owned()),
        _ => {
            let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
            hasher.write(name.as_bytes());
            let id = format!("{:016x}", hasher.finish());
            std::fs::create_dir_all(&paths.config_dir)
                .and_then(|()| std::fs::write(&file, &id))
                .ok()
                .map(|()| id)
        }
    };
    format!("freekraken-perfil-{}", id.as_deref().unwrap_or(name))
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

/// Avatar a mostrar: el elegido (recortado a dos caracteres) o la inicial
/// del nombre en mayúscula.
pub fn profile_avatar(avatar: Option<&str>, name: &str) -> String {
    let chosen: String = avatar.map_or("", str::trim).chars().take(2).collect();
    if chosen.is_empty() {
        name.chars()
            .find(|c| c.is_alphanumeric())
            .map_or_else(|| "?".to_owned(), |c| c.to_uppercase().collect())
    } else {
        chosen
    }
}

/// Renombra el perfil `old` a `new` (mueve su carpeta). No vale para el
/// perfil en uso: su base de datos está abierta.
pub fn rename_profile(root: &AppPaths, old: &str, new: &str) -> Result<String, String> {
    let old = validate_profile_name(old)?;
    let new = validate_profile_name(new)?;
    let base = root.data_dir.join("profiles");
    let from = base.join(&old);
    let to = base.join(&new);
    if !from.is_dir() {
        return Err(format!("no existe el perfil {old}"));
    }
    // Distinto en mayúsculas también choca en sistemas que no las
    // distinguen.
    let taken = list_profiles(root)
        .iter()
        .any(|name| name != &old && name.to_lowercase() == new.to_lowercase());
    if taken || (to.exists() && old.to_lowercase() != new.to_lowercase()) {
        return Err(format!("ya existe el perfil {new}"));
    }
    std::fs::rename(&from, &to).map_err(|err| err.to_string())?;
    Ok(new)
}

/// Archivos de configuración global que git leería sin `GIT_CONFIG_GLOBAL`:
/// el de XDG y `~/.gitconfig`, en ese orden. Si ya había un
/// `GIT_CONFIG_GLOBAL`, solo ese.
pub fn global_git_configs(
    home: &Path,
    xdg_config: Option<&Path>,
    env_global: Option<&Path>,
) -> Vec<PathBuf> {
    if let Some(global) = env_global {
        return vec![global.to_path_buf()];
    }
    let xdg = xdg_config.map_or_else(|| home.join(".config"), Path::to_path_buf);
    vec![xdg.join("git").join("config"), home.join(".gitconfig")]
}

/// Contenido del archivo global de un perfil con identidad propia.
pub fn identity_gitconfig(name: &str, email: &str, includes: &[PathBuf]) -> String {
    use std::fmt::Write as _;

    let quote = |value: &str| {
        let escaped = value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace(['\n', '\r'], " ");
        format!("\"{escaped}\"")
    };
    let mut out = String::from(
        "# Lo genera FreeKraken para la identidad de git del perfil. La sección\n\
         # [user] cambia al cambiar la identidad en Preferencias.\n",
    );
    for path in includes {
        // Rutas con `/` también en Windows: git las entiende y evita
        // escapar las barras invertidas.
        let path = path.to_string_lossy().replace('\\', "/");
        let _ = write!(out, "[include]\n\tpath = {}\n", quote(&path));
    }
    let _ = write!(
        out,
        "[user]\n\tname = {}\n\temail = {}\n",
        quote(name),
        quote(email)
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn each_profile_has_its_own_stable_keyring_service() {
        let dir = tempfile::tempdir().unwrap();
        let root = AppPaths::under(dir.path());
        assert_eq!(keyring_service(&root, None), "freekraken");
        let work = profile_paths(&root, Some("trabajo"));
        let first = keyring_service(&work, Some("trabajo"));
        assert!(first.starts_with("freekraken-perfil-"), "{first}");
        assert_eq!(keyring_service(&work, Some("trabajo")), first);
        let home = profile_paths(&root, Some("casa"));
        assert_ne!(keyring_service(&home, Some("casa")), first);
        // Renombrado: la carpeta (y su identificador) se conserva.
        let profiles = root.data_dir.join("profiles");
        std::fs::rename(profiles.join("trabajo"), profiles.join("empleo")).unwrap();
        let renamed = profile_paths(&root, Some("empleo"));
        assert_eq!(keyring_service(&renamed, Some("empleo")), first);
    }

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

    #[test]
    fn avatars_fall_back_to_the_initial() {
        assert_eq!(profile_avatar(None, "trabajo"), "T");
        assert_eq!(profile_avatar(Some("  "), "_casa"), "C");
        assert_eq!(profile_avatar(Some("🐙"), "x"), "🐙");
        assert_eq!(profile_avatar(Some("ABC"), "x"), "AB");
        assert_eq!(profile_avatar(None, ""), "?");
    }

    #[test]
    fn profiles_are_renamed_by_moving_their_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = AppPaths::under(dir.path());
        profile_paths(&root, Some("trabajo")).ensure().unwrap();
        profile_paths(&root, Some("casa")).ensure().unwrap();
        std::fs::write(
            profile_paths(&root, Some("trabajo")).settings_file(),
            "x = 1",
        )
        .unwrap();
        assert_eq!(
            rename_profile(&root, "trabajo", "oficina"),
            Ok("oficina".into())
        );
        assert_eq!(list_profiles(&root), ["casa", "oficina"]);
        assert!(
            profile_paths(&root, Some("oficina"))
                .settings_file()
                .exists()
        );
        assert!(rename_profile(&root, "oficina", "Casa").is_err());
        assert!(rename_profile(&root, "nadie", "otro").is_err());
        assert!(rename_profile(&root, "casa", "mal nombre").is_err());
        // Cambiar solo mayúsculas sí se puede.
        assert_eq!(rename_profile(&root, "casa", "Casa"), Ok("Casa".into()));
    }

    #[test]
    fn global_configs_follow_git() {
        let home = Path::new("/home/ana");
        assert_eq!(
            global_git_configs(home, None, None),
            [
                PathBuf::from("/home/ana/.config/git/config"),
                PathBuf::from("/home/ana/.gitconfig")
            ]
        );
        assert_eq!(
            global_git_configs(home, Some(Path::new("/x")), None)[0],
            PathBuf::from("/x/git/config")
        );
        assert_eq!(
            global_git_configs(home, None, Some(Path::new("/otra"))),
            [PathBuf::from("/otra")]
        );
    }
}

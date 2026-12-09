//! PATH actualizado para lanzar `git`.
//!
//! En Windows, un programa conserva el PATH con el que arrancó: si el usuario
//! instala git con la app abierta, `git` no aparece hasta reiniciarla. Al
//! pulsar «Volver a comprobar», [`refresh_system_path`] relee el PATH del
//! sistema y del usuario desde el registro y lo pasa a los `git` que se
//! lancen desde entonces. En el resto de sistemas el PATH viene del shell de
//! inicio de sesión y no cambia.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::RwLock;

static FRESH: RwLock<Option<OsString>> = RwLock::new(None);

/// PATH releído con [`refresh_system_path`], si lo hay; si no, los `git`
/// heredan el del proceso.
pub(crate) fn child_path() -> Option<OsString> {
    FRESH.read().ok()?.clone()
}

static PROGRAM: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Ejecutable de git elegido en las preferencias, en lugar del del PATH.
pub fn set_git_program(path: Option<&str>) {
    let path = path
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
    if let Ok(mut program) = PROGRAM.write() {
        *program = path;
    }
}

pub(crate) fn git_program() -> Option<PathBuf> {
    PROGRAM.read().ok()?.clone()
}

/// Vuelve a leer el PATH del sistema y del usuario (solo Windows).
pub fn refresh_system_path() {
    if let Some(path) = registry_path()
        && let Ok(mut fresh) = FRESH.write()
    {
        *fresh = Some(path.into());
    }
}

#[cfg(windows)]
fn registry_path() -> Option<String> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let read = |root, key: &str| {
        RegKey::predef(root)
            .open_subkey(key)
            .and_then(|key| key.get_value::<String, _>("Path"))
            .ok()
    };
    let machine = read(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
    );
    let user = read(HKEY_CURRENT_USER, "Environment");
    join_path(machine.as_deref(), user.as_deref(), |name| {
        std::env::var(name).ok()
    })
}

#[cfg(not(windows))]
fn registry_path() -> Option<String> {
    None
}

/// PATH del sistema seguido del del usuario (como lo arma Windows al iniciar
/// sesión), con las variables `%NOMBRE%` expandidas y sin entradas vacías.
#[cfg_attr(not(windows), allow(dead_code))]
fn join_path(
    machine: Option<&str>,
    user: Option<&str>,
    var: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let entries: Vec<String> = [machine, user]
        .into_iter()
        .flatten()
        .flat_map(|path| path.split(';'))
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| expand_vars(entry, &var))
        .collect();
    (!entries.is_empty()).then(|| entries.join(";"))
}

/// Expande `%NOMBRE%`; las variables que no existen quedan como están.
fn expand_vars(text: &str, var: &impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 => {
                let name = &after[..end];
                if let Some(value) = var(name) {
                    out.push_str(&value);
                } else {
                    out.push('%');
                    out.push_str(name);
                    out.push('%');
                }
                rest = &after[end + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn var(name: &str) -> Option<String> {
        match name {
            "SystemRoot" => Some(r"C:\Windows".to_owned()),
            "USERPROFILE" => Some(r"C:\Users\Iván".to_owned()),
            _ => None,
        }
    }

    #[test]
    fn joins_machine_then_user_and_expands_variables() {
        let path = join_path(
            Some(r"%SystemRoot%\system32;;C:\Program Files\Git\cmd;"),
            Some(r"%USERPROFILE%\AppData\Local\Programs\FreeKraken; "),
            var,
        );
        assert_eq!(
            path.as_deref(),
            Some(
                r"C:\Windows\system32;C:\Program Files\Git\cmd;C:\Users\Iván\AppData\Local\Programs\FreeKraken"
            )
        );
    }

    #[test]
    fn unknown_variables_and_lone_percents_stay() {
        assert_eq!(expand_vars("%NOPE%\\bin", &var), "%NOPE%\\bin");
        assert_eq!(expand_vars("100%", &var), "100%");
        assert_eq!(expand_vars("a%%b", &var), "a%%b");
        assert_eq!(join_path(None, Some(" ; "), var), None);
    }
}

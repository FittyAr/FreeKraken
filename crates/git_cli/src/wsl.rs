//! Repos dentro de WSL (Windows): las carpetas `\\wsl.localhost\<distro>\…`
//! (o `\\wsl$\…`) se abren con el `git` de la propia distribución, a través
//! de `wsl.exe`, que es mucho más rápido que el de Windows sobre la red de
//! 9P y respeta los permisos y los finales de línea de Linux.
//!
//! Las funciones de rutas trabajan con texto para poder probarlas en
//! cualquier sistema; solo [`GitCli`](crate::GitCli) en Windows las usa.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Una ruta dentro de una distribución de WSL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WslPath {
    pub distro: String,
    /// Ruta en Linux, absoluta (`/home/ana/repo`).
    pub linux: String,
}

/// Prefijos de las carpetas de WSL vistas desde Windows.
const PREFIXES: &[&str] = &[
    r"\\?\UNC\wsl.localhost\",
    r"\\?\UNC\wsl$\",
    r"\\wsl.localhost\",
    r"\\wsl$\",
    "//wsl.localhost/",
    "//wsl$/",
];

/// Si `path` está dentro de una distribución de WSL, su distribución y su
/// ruta en Linux.
pub fn wsl_path(path: &Path) -> Option<WslPath> {
    let text = path.to_str()?;
    let rest = PREFIXES.iter().find_map(|prefix| {
        text.get(..prefix.len())
            .filter(|head| head.eq_ignore_ascii_case(prefix))
            .map(|_| &text[prefix.len()..])
    })?;
    let rest = rest.replace('\\', "/");
    let (distro, linux) = rest.split_once('/').unwrap_or((&rest, ""));
    if distro.is_empty() {
        return None;
    }
    let linux = linux.trim_end_matches('/');
    Some(WslPath {
        distro: distro.to_owned(),
        linux: format!("/{linux}"),
    })
}

/// Ruta de Windows de `linux` dentro de `distro`. Las rutas de `/mnt/<letra>`
/// vuelven a su unidad.
pub fn windows_path(distro: &str, linux: &str) -> PathBuf {
    if let Some(rest) = linux.strip_prefix("/mnt/") {
        let mut parts = rest.splitn(2, '/');
        if let Some(drive) = parts
            .next()
            .filter(|d| d.len() == 1 && d.chars().all(|c| c.is_ascii_alphabetic()))
        {
            let tail = parts.next().unwrap_or("").replace('/', "\\");
            return PathBuf::from(format!("{}:\\{tail}", drive.to_ascii_uppercase()));
        }
    }
    PathBuf::from(format!(
        r"\\wsl.localhost\{distro}{}",
        linux.replace('/', "\\")
    ))
}

/// Traduce un argumento para el `git` de la distribución: las rutas de la
/// propia distribución pasan a su ruta en Linux y las de una unidad de
/// Windows (`C:\x`), a `/mnt/c/x`. El resto no se toca.
pub fn translate_arg(arg: &OsStr, distro: &str) -> OsString {
    let Some(text) = arg.to_str() else {
        return arg.to_owned();
    };
    if let Some(path) = wsl_path(Path::new(text))
        && path.distro.eq_ignore_ascii_case(distro)
    {
        return path.linux.into();
    }
    let bytes = text.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let tail = text[3..].replace('\\', "/");
        return format!("/mnt/{drive}/{tail}").into();
    }
    arg.to_owned()
}

/// Valor de `WSLENV` para que `wsl.exe` pase `keys` a Linux. Las variables
/// que son rutas se marcan con `/p` para que se traduzcan.
pub fn wslenv(existing: Option<&OsStr>, keys: &[&OsStr]) -> OsString {
    const PATHS: &[&str] = &["GIT_ASKPASS", "SSH_ASKPASS", "GIT_CONFIG_GLOBAL", "GIT_SSH"];
    let mut parts: Vec<String> = existing.and_then(OsStr::to_str).map_or_default(|e| {
        e.split(':')
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect()
    });
    for key in keys {
        let Some(key) = key.to_str() else { continue };
        let entry = if PATHS.contains(&key) {
            format!("{key}/p")
        } else {
            key.to_owned()
        };
        if !parts.iter().any(|p| p.split('/').next() == Some(key)) {
            parts.push(entry);
        }
    }
    parts.join(":").into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn wsl_folders_are_recognized() {
        let expected = Some(WslPath {
            distro: "Ubuntu".into(),
            linux: "/home/ana/repo".into(),
        });
        assert_eq!(
            wsl_path(Path::new(r"\\wsl.localhost\Ubuntu\home\ana\repo")),
            expected
        );
        assert_eq!(
            wsl_path(Path::new(r"\\WSL$\Ubuntu\home\ana\repo\")),
            expected
        );
        assert_eq!(
            wsl_path(Path::new(r"\\?\UNC\wsl.localhost\Ubuntu\home\ana\repo")),
            expected
        );
        assert_eq!(wsl_path(Path::new("//wsl$/Ubuntu/home/ana/repo")), expected);
        assert_eq!(
            wsl_path(Path::new(r"\\wsl$\Debian")),
            Some(WslPath {
                distro: "Debian".into(),
                linux: "/".into()
            })
        );
        assert_eq!(wsl_path(Path::new(r"C:\code\repo")), None);
        assert_eq!(wsl_path(Path::new(r"\\server\share\repo")), None);
        assert_eq!(wsl_path(Path::new(r"\\wsl$\")), None);
    }

    #[test]
    fn paths_round_trip_between_windows_and_linux() {
        assert_eq!(
            windows_path("Ubuntu", "/home/ana/repo"),
            PathBuf::from(r"\\wsl.localhost\Ubuntu\home\ana\repo")
        );
        assert_eq!(
            windows_path("Ubuntu", "/mnt/c/code/x"),
            PathBuf::from(r"C:\code\x")
        );
        let arg = |a: &str| translate_arg(OsStr::new(a), "Ubuntu");
        assert_eq!(arg(r"\\wsl.localhost\Ubuntu\tmp\msg"), "/tmp/msg");
        assert_eq!(
            arg(r"C:\Users\ana\AppData\msg.txt"),
            "/mnt/c/Users/ana/AppData/msg.txt"
        );
        assert_eq!(arg("--amend"), "--amend");
        assert_eq!(arg("src/main.rs"), "src/main.rs");
        assert_eq!(arg(r"\\wsl$\Debian\x"), r"\\wsl$\Debian\x");
    }

    #[test]
    fn wslenv_passes_the_variables_and_translates_paths() {
        let keys = [OsStr::new("GIT_TERMINAL_PROMPT"), OsStr::new("GIT_ASKPASS")];
        assert_eq!(wslenv(None, &keys), "GIT_TERMINAL_PROMPT:GIT_ASKPASS/p");
        assert_eq!(
            wslenv(Some(OsStr::new("USERPROFILE/p:GIT_ASKPASS")), &keys),
            "USERPROFILE/p:GIT_ASKPASS:GIT_TERMINAL_PROMPT"
        );
    }
}

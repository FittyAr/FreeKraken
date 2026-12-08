//! Repos dentro de WSL (Windows): las carpetas `\\wsl.localhost\<distro>\…`
//! (o `\\wsl$\…`) se abren con el `git` de la propia distribución, a través
//! de `wsl.exe`, que es mucho más rápido que el de Windows sobre la red de
//! 9P y respeta los permisos y los finales de línea de Linux.
//!
//! El `git` de la distribución devuelve rutas de Linux (`/home/ana/repo`)
//! en `rev-parse`, `worktree list` y en los archivos `gitdir` de los
//! worktrees enlazados; [`host_path`] las devuelve a su forma de Windows
//! (`\\wsl.localhost\<distro>\home\ana\repo`, o `C:\…` si están en
//! `/mnt/c`).
//!
//! Las funciones de rutas trabajan con texto para poder probarlas en
//! cualquier sistema; solo [`on_host`] mira si la app corre en Windows.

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
    "//?/UNC/wsl.localhost/",
    "//?/UNC/wsl$/",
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

/// Distribución y ruta en Linux de `path` cuando la app corre en Windows y
/// `path` está dentro de WSL. En el resto de sistemas, siempre `None`: allí
/// no hay nada que traducir.
pub fn on_host(path: &Path) -> Option<WslPath> {
    if cfg!(windows) { wsl_path(path) } else { None }
}

/// Ruta de Windows de una ruta que dio el `git` de `distro` (su salida o
/// un archivo `gitdir` que escribió). Las rutas absolutas de Linux pasan a
/// `\\wsl.localhost\<distro>\…` (o a su unidad si están en `/mnt/<letra>`);
/// las que ya apuntan a WSL, aunque mezclen barras, se normalizan. Las
/// relativas y las de Windows quedan como están.
pub fn host_path(distro: &str, path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    let text = text.trim_end_matches(['\r', '\n']);
    let slashed = text.replace('\\', "/");
    if let Some(found) = wsl_path(Path::new(&slashed)) {
        return windows_path(&found.distro, &found.linux);
    }
    if slashed.starts_with('/') && !slashed.starts_with("//") {
        let linux = match slashed.trim_end_matches('/') {
            "" => "/",
            trimmed => trimmed,
        };
        return windows_path(distro, linux);
    }
    PathBuf::from(text)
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
    if linux == "/" {
        return PathBuf::from(format!(r"\\wsl.localhost\{distro}\"));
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
    const PATHS: &[&str] = &[
        "GIT_ASKPASS",
        "SSH_ASKPASS",
        "GIT_CONFIG_GLOBAL",
        "GIT_SSH",
        // Los índices temporales (stash parcial, compose, ignorados).
        "GIT_INDEX_FILE",
    ];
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

/// Guion con el que se lanza un programa dentro de la distribución: un
/// shell de inicio de sesión (e interactivo con `bash`) carga el `PATH` del
/// usuario (`~/.profile`, `~/.bashrc`), donde suelen estar los agentes
/// instalados con un gestor de versiones; después se sustituye por el
/// programa, que recibe sus argumentos sin pasar por ningún shell.
const LOGIN_EXEC: &str = r#"if command -v bash >/dev/null 2>&1; then exec bash -lic 'exec "$@"' bash "$@"; fi; exec sh -lc 'exec "$@"' sh "$@""#;

/// Argumentos de `wsl.exe` para abrir el shell de la distribución en su
/// carpeta.
pub fn shell_args(wsl: &WslPath) -> Vec<String> {
    vec![
        "-d".into(),
        wsl.distro.clone(),
        "--cd".into(),
        wsl.linux.clone(),
    ]
}

/// Argumentos de `wsl.exe` para lanzar `command` (programa y argumentos)
/// dentro de la distribución, en su carpeta: el programa es el de Linux,
/// no el de Windows. Los argumentos que son rutas de la distribución o de
/// una unidad de Windows pasan a su forma de Linux.
pub fn command_args(wsl: &WslPath, command: &[String]) -> Vec<String> {
    let mut args = shell_args(wsl);
    args.extend(["-e", "sh", "-c", LOGIN_EXEC, "sh"].map(str::to_owned));
    args.extend(command.iter().map(|arg| {
        translate_arg(OsStr::new(arg), &wsl.distro)
            .to_string_lossy()
            .into_owned()
    }));
    args
}

/// Guion que lista los procesos de la distribución: primero las carpetas
/// de trabajo (`ls -l` de los enlaces `/proc/<pid>/cwd`; los de otros
/// usuarios no se pueden leer y quedan sin destino), una línea con `#` y
/// después `ps` con el pid, el del padre y la línea de comando. Son dos
/// programas en total, por muchos procesos que haya.
pub const PROCESS_SCRIPT: &str = "LC_ALL=C; export LC_ALL; ls -l /proc/[0-9]*/cwd 2>/dev/null; echo '#'; ps -eo pid=,ppid=,args=";

/// Argumentos de `wsl.exe` para listar los procesos de `distro` con
/// [`PROCESS_SCRIPT`].
pub fn process_list_args(distro: &str) -> Vec<String> {
    ["-d", distro, "-e", "sh", "-c", PROCESS_SCRIPT]
        .map(str::to_owned)
        .to_vec()
}

/// Un proceso de la distribución, leído de la salida de [`PROCESS_SCRIPT`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxProcess {
    pub pid: u32,
    pub parent: u32,
    /// Carpeta de trabajo, en Linux.
    pub cwd: String,
    /// Programa y, si lo hay, su primer argumento.
    pub args: Vec<String>,
}

/// Lee la salida de [`PROCESS_SCRIPT`]: los procesos con carpeta de
/// trabajo legible. Las líneas que no encajan se saltan.
pub fn parse_processes(output: &str) -> Vec<LinuxProcess> {
    let (links, table) = output.split_once("\n#\n").unwrap_or(("", output));
    let cwds: std::collections::HashMap<u32, &str> = links
        .lines()
        .filter_map(|line| {
            let (link, target) = line.trim_end_matches('\r').split_once(" -> ")?;
            let pid = link
                .rsplit(' ')
                .next()?
                .strip_prefix("/proc/")?
                .strip_suffix("/cwd")?
                .parse()
                .ok()?;
            target.starts_with('/').then_some((pid, target))
        })
        .collect();
    table
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let parent = fields.next()?.parse().ok()?;
            let args: Vec<String> = fields.take(2).map(str::to_owned).collect();
            let cwd = (*cwds.get(&pid)?).to_owned();
            (!args.is_empty()).then_some(LinuxProcess {
                pid,
                parent,
                cwd,
                args,
            })
        })
        .collect()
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

    #[test]
    fn linux_paths_from_git_go_back_to_windows() {
        let host = |p: &str| host_path("Ubuntu", Path::new(p));
        // `rev-parse --show-toplevel`, `--absolute-git-dir`, `worktree list`.
        assert_eq!(
            host("/home/ana/repo\n"),
            PathBuf::from(r"\\wsl.localhost\Ubuntu\home\ana\repo")
        );
        assert_eq!(
            host("/home/ana/repo/.git/"),
            PathBuf::from(r"\\wsl.localhost\Ubuntu\home\ana\repo\.git")
        );
        assert_eq!(host("/"), PathBuf::from(r"\\wsl.localhost\Ubuntu\"));
        // Un worktree en una unidad de Windows montada.
        assert_eq!(host("/mnt/d/trabajo/wt"), PathBuf::from(r"D:\trabajo\wt"));
        // Lo que gix lee de un `gitdir` absoluto de Linux: en Windows, unir
        // `/home/…` a la carpeta UNC deja el prefijo y mezcla las barras.
        assert_eq!(
            host(r"\\wsl.localhost\Ubuntu/home/ana/wt"),
            PathBuf::from(r"\\wsl.localhost\Ubuntu\home\ana\wt")
        );
        assert_eq!(host(r"\\?\UNC\wsl$\Ubuntu\mnt\c\x"), PathBuf::from(r"C:\x"));
        // Otra distribución se respeta.
        assert_eq!(
            host(r"\\wsl.localhost\Debian/srv/x"),
            PathBuf::from(r"\\wsl.localhost\Debian\srv\x")
        );
        // Relativas (submódulos, `--git-path`, archivos) y de Windows, igual.
        assert_eq!(host("libs/lib"), PathBuf::from("libs/lib"));
        assert_eq!(
            host(".git/hooks/pre-commit"),
            PathBuf::from(".git/hooks/pre-commit")
        );
        assert_eq!(host(r"C:\code\repo"), PathBuf::from(r"C:\code\repo"));
        assert_eq!(
            host(r"\\server\share\x"),
            PathBuf::from(r"\\server\share\x")
        );
    }

    #[test]
    fn translated_paths_round_trip_through_the_arguments() {
        for linux in ["/home/ana/repo", "/srv/x y/ñ", "/mnt/c/code"] {
            let host = host_path("Ubuntu", Path::new(linux));
            assert_eq!(translate_arg(host.as_os_str(), "Ubuntu"), linux);
        }
    }

    #[test]
    fn nothing_is_translated_outside_windows() {
        let path = Path::new(r"\\wsl.localhost\Ubuntu\home\ana\repo");
        assert_eq!(on_host(path).is_some(), cfg!(windows));
    }
    #[test]
    fn programs_run_inside_the_distribution() {
        let wsl = wsl_path(Path::new(r"\\wsl.localhost\Ubuntu\home\ana\repo")).unwrap();
        assert_eq!(shell_args(&wsl), ["-d", "Ubuntu", "--cd", "/home/ana/repo"]);
        let command = [
            "agente".to_owned(),
            r"\\wsl.localhost\Ubuntu\home\ana\repo".to_owned(),
            "arregla \"el\" login".to_owned(),
        ];
        let args = command_args(&wsl, &command);
        assert_eq!(
            args[..8],
            [
                "-d",
                "Ubuntu",
                "--cd",
                "/home/ana/repo",
                "-e",
                "sh",
                "-c",
                LOGIN_EXEC
            ]
        );
        assert_eq!(
            args[8..],
            ["sh", "agente", "/home/ana/repo", "arregla \"el\" login"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_login_script_passes_the_arguments_untouched() {
        let out = std::process::Command::new("sh")
            .args([
                "-c", LOGIN_EXEC, "sh", "printf", "%s|", "a b", "\"c\"", "$HOME",
            ])
            .env("HOME", std::env::temp_dir())
            .output()
            .expect("sh");
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.ends_with("a b|\"c\"|$HOME|"), "{text}");
    }

    #[test]
    fn process_lists_are_parsed() {
        let text = "lrwxrwxrwx 1 ana ana 0 Dec  8 10:36 /proc/12/cwd -> /home/ana/mi repo\n\
                    lrwxrwxrwx 1 ana ana 0 Dec  8 10:36 /proc/13/cwd -> /\n\
                    lrwxrwxrwx 1 root root 0 Dec  8 10:36 /proc/1/cwd\n\
                    #\n    1     0 /sbin/init\n   12     1 node /usr/bin/agente --x\n\
                    13    12 sh\n   99     1 sin-carpeta\n  mal\n";
        assert_eq!(
            parse_processes(text),
            [
                LinuxProcess {
                    pid: 12,
                    parent: 1,
                    cwd: "/home/ana/mi repo".into(),
                    args: vec!["node".into(), "/usr/bin/agente".into()],
                },
                LinuxProcess {
                    pid: 13,
                    parent: 12,
                    cwd: "/".into(),
                    args: vec!["sh".into()],
                },
            ]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_process_script_sees_real_processes() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(dir.path())
            .spawn()
            .expect("sleep");
        let out = std::process::Command::new("sh")
            .args(["-c", PROCESS_SCRIPT])
            .output()
            .expect("sh");
        let _ = child.kill();
        let _ = child.wait();
        let processes = parse_processes(&String::from_utf8_lossy(&out.stdout));
        let found = processes
            .iter()
            .find(|p| p.pid == child.id())
            .expect("sleep en la lista");
        assert_eq!(found.parent, std::process::id());
        assert_eq!(found.args, ["sleep", "30"]);
        let cwd = std::fs::canonicalize(dir.path()).unwrap();
        assert_eq!(Path::new(&found.cwd), cwd);
    }
}

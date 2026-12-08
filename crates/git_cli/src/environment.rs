//! Entorno con el que corre `git`: proxy del sistema (AUTH-06), Git
//! Credential Manager (AUTH-07) y las variables del shell de inicio de
//! sesión del usuario para los hooks (HOOK-01).
//!
//! La configuración se pasa con `GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_n`/
//! `GIT_CONFIG_VALUE_n`, que git aplica después de sus archivos, así que
//! llega a todos los `git` que lance la app (y a los de los hooks).

use std::io::Read as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Variables de entorno que pasan `entries` como configuración de git.
/// Sin entradas, `GIT_CONFIG_COUNT=0` anula las que hubiera antes.
pub fn config_env(entries: &[(String, String)]) -> Vec<(String, String)> {
    let mut env = vec![("GIT_CONFIG_COUNT".to_owned(), entries.len().to_string())];
    for (ix, (key, value)) in entries.iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{ix}"), key.clone()));
        env.push((format!("GIT_CONFIG_VALUE_{ix}"), value.clone()));
    }
    env
}

/// Configuración para usar Git Credential Manager si está instalado: se
/// vacía la lista de helpers y se pone `manager`. `None` si no se encuentra.
pub fn credential_manager_config() -> Option<Vec<(String, String)>> {
    let found = ["git-credential-manager", "git-credential-manager-core"]
        .iter()
        .find_map(|name| which::which(name).ok())?;
    Some(vec![
        ("credential.helper".to_owned(), String::new()),
        (
            "credential.helper".to_owned(),
            found.to_string_lossy().replace('\\', "/"),
        ),
    ])
}

/// Proxy configurado en el sistema: variables de entorno y, si no hay, la
/// configuración del escritorio (GNOME, KDE, Windows, macOS). Los proxies
/// automáticos (PAC) no se pueden pasar a git y se ignoran.
pub fn system_proxy() -> Option<String> {
    for key in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if let Ok(value) = std::env::var(key)
            && !value.trim().is_empty()
        {
            return Some(value.trim().to_owned());
        }
    }
    if cfg!(windows) {
        windows_proxy()
    } else if cfg!(target_os = "macos") {
        macos_proxy()
    } else {
        gnome_proxy().or_else(kde_proxy)
    }
}

/// Salida de un programa del sistema, con un tiempo máximo.
fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn gnome_proxy() -> Option<String> {
    let mode = command_output("gsettings", &["get", "org.gnome.system.proxy", "mode"])?;
    if mode.trim().trim_matches('\'') != "manual" {
        return None;
    }
    for scheme in ["https", "http"] {
        let schema = format!("org.gnome.system.proxy.{scheme}");
        let host = command_output("gsettings", &["get", &schema, "host"])?;
        let host = host.trim().trim_matches('\'');
        let port = command_output("gsettings", &["get", &schema, "port"])?;
        let port = port.trim();
        if !host.is_empty() && port != "0" {
            return Some(proxy_url(host, Some(port)));
        }
    }
    None
}

fn kde_proxy() -> Option<String> {
    let read = |key: &str| {
        ["kreadconfig6", "kreadconfig5"].iter().find_map(|program| {
            command_output(
                program,
                &[
                    "--file",
                    "kioslaverc",
                    "--group",
                    "Proxy Settings",
                    "--key",
                    key,
                ],
            )
        })
    };
    // 1 = proxy manual.
    if read("ProxyType")?.trim() != "1" {
        return None;
    }
    ["httpsProxy", "httpProxy"].iter().find_map(|key| {
        let value = read(key)?;
        let value = value.trim();
        // «http://host 8080» o «http://host:8080».
        let (host, port) = match value.rsplit_once(' ') {
            Some((host, port)) => (host, Some(port)),
            None => (value, None),
        };
        (!host.is_empty()).then(|| proxy_url(host, port))
    })
}

fn windows_proxy() -> Option<String> {
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    let enabled = command_output("reg", &["query", key, "/v", "ProxyEnable"])?;
    if !enabled.contains("0x1") {
        return None;
    }
    let server = command_output("reg", &["query", key, "/v", "ProxyServer"])?;
    let value = server
        .lines()
        .find(|l| l.contains("ProxyServer"))?
        .split_whitespace()
        .last()?
        .to_owned();
    parse_windows_proxy(&value)
}

/// `host:puerto` o `http=host:puerto;https=host:puerto`.
fn parse_windows_proxy(value: &str) -> Option<String> {
    if !value.contains('=') {
        return Some(proxy_url(value, None));
    }
    let entries: Vec<(&str, &str)> = value.split(';').filter_map(|e| e.split_once('=')).collect();
    ["https", "http"].iter().find_map(|scheme| {
        entries
            .iter()
            .find(|(s, _)| s.eq_ignore_ascii_case(scheme))
            .map(|(_, server)| proxy_url(server, None))
    })
}

fn macos_proxy() -> Option<String> {
    let out = command_output("scutil", &["--proxy"])?;
    parse_scutil(&out)
}

fn parse_scutil(out: &str) -> Option<String> {
    let value = |key: &str| {
        out.lines().find_map(|line| {
            let (k, v) = line.split_once(':')?;
            (k.trim() == key).then(|| v.trim().to_owned())
        })
    };
    for prefix in ["HTTPS", "HTTP"] {
        if value(&format!("{prefix}Enable")).as_deref() == Some("1")
            && let Some(host) = value(&format!("{prefix}Proxy"))
        {
            let port = value(&format!("{prefix}Port"));
            return Some(proxy_url(&host, port.as_deref()));
        }
    }
    None
}

fn proxy_url(host: &str, port: Option<&str>) -> String {
    let host = host.trim();
    let with_scheme = if host.contains("://") {
        host.to_owned()
    } else {
        format!("http://{host}")
    };
    match port.map(str::trim).filter(|p| !p.is_empty()) {
        Some(port) if !with_scheme.rsplit("://").next().unwrap_or("").contains(':') => {
            format!("{with_scheme}:{port}")
        }
        _ => with_scheme,
    }
}

/// Variables que no se copian del shell de login: son de esa sesión.
const SKIPPED: &[&str] = &[
    "PWD",
    "OLDPWD",
    "SHLVL",
    "_",
    "PS1",
    "PS2",
    "TERM",
    "COLUMNS",
    "LINES",
    "PROMPT_COMMAND",
];

/// Variables de entorno del shell de inicio de sesión del usuario
/// (`$SHELL -i -l -c env`), para que los hooks encuentren lo mismo que en
/// la terminal. Solo en Linux y macOS; `None` si falla o tarda más de
/// `timeout`.
pub fn login_shell_env(timeout: Duration) -> Option<Vec<(String, String)>> {
    if cfg!(windows) {
        return None;
    }
    let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty())?;
    let marker = "__FREEKRAKEN_ENV__";
    let script = format!("echo {marker}; env -0");
    let mut child = Command::new(&shell)
        .args(["-i", "-l", "-c", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let output = reader.join().ok()?;
    let text = String::from_utf8_lossy(&output);
    // Lo que escriban los archivos de arranque antes del marcador se ignora.
    let (_, env) = text.split_once(&format!("{marker}\n"))?;
    Some(parse_env(env))
}

fn parse_env(env: &str) -> Vec<(String, String)> {
    env.split('\0')
        .filter_map(|entry| entry.split_once('='))
        .filter(|(key, _)| !key.is_empty() && !SKIPPED.contains(key))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn config_entries_become_variables() {
        let env = config_env(&[("http.proxy".into(), "http://p:1".into())]);
        assert_eq!(
            env,
            [
                ("GIT_CONFIG_COUNT".to_owned(), "1".to_owned()),
                ("GIT_CONFIG_KEY_0".to_owned(), "http.proxy".to_owned()),
                ("GIT_CONFIG_VALUE_0".to_owned(), "http://p:1".to_owned()),
            ]
        );
        assert_eq!(
            config_env(&[]),
            [("GIT_CONFIG_COUNT".to_owned(), "0".to_owned())]
        );
    }

    #[test]
    fn parses_desktop_proxy_settings() {
        assert_eq!(
            proxy_url("proxy.lan", Some("3128")),
            "http://proxy.lan:3128"
        );
        assert_eq!(
            proxy_url("http://proxy.lan:8080", Some("3128")),
            "http://proxy.lan:8080"
        );
        assert_eq!(
            parse_windows_proxy("http=a:1;https=b:2"),
            Some("http://b:2".to_owned())
        );
        assert_eq!(parse_windows_proxy("c:3"), Some("http://c:3".to_owned()));
        let scutil = "<dictionary> {\n  HTTPEnable : 0\n  HTTPSEnable : 1\n  HTTPSPort : 8443\n  HTTPSProxy : secure.lan\n}";
        assert_eq!(
            parse_scutil(scutil),
            Some("http://secure.lan:8443".to_owned())
        );
    }

    #[test]
    fn parses_the_login_shell_environment() {
        let env = parse_env("PATH=/a:/b\0PWD=/x\0EMPTY=\0NVM_DIR=/n\0");
        assert_eq!(
            env,
            [
                ("PATH".to_owned(), "/a:/b".to_owned()),
                ("EMPTY".to_owned(), String::new()),
                ("NVM_DIR".to_owned(), "/n".to_owned()),
            ]
        );
    }
}

//! Programa y clave SSH por defecto, en `core.sshCommand` de la
//! configuración global de git: valen también en la terminal.

use freekraken_git::Result;

use crate::{GitCli, SigningScope};

/// Lo que dice `core.sshCommand`, si lo escribió la app.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SshDefaults {
    /// Programa; sin valor, el `ssh` de git.
    pub program: Option<String>,
    /// Clave privada que se usa siempre; sin valor, las del agente y las de
    /// `~/.ssh`.
    pub key: Option<String>,
}

/// El cliente OpenSSH que trae Windows, que habla con su servicio de agente.
pub const WINDOWS_SSH: &str = "C:/Windows/System32/OpenSSH/ssh.exe";

impl SshDefaults {
    fn command(&self) -> Option<String> {
        if *self == Self::default() {
            return None;
        }
        let mut out = quote(self.program.as_deref().unwrap_or("ssh"));
        if let Some(key) = &self.key {
            out.push_str(" -i ");
            out.push_str(&quote(key));
            out.push_str(" -o IdentitiesOnly=yes");
        }
        Some(out)
    }

    /// Lee un `core.sshCommand`; `None` si no es de los que escribe la app.
    fn parse(command: &str) -> Option<Self> {
        let words = shell_words(command)?;
        let mut words = words.iter().map(String::as_str);
        let program = words.next()?;
        let key = match words.next() {
            None => None,
            Some("-i") => Some(words.next()?.to_owned()),
            Some(_) => return None,
        };
        let rest: Vec<&str> = words.collect();
        if !(rest.is_empty() || (key.is_some() && rest == ["-o", "IdentitiesOnly=yes"])) {
            return None;
        }
        Some(Self {
            program: (program != "ssh").then(|| program.to_owned()),
            key,
        })
    }
}

/// Entre comillas simples si hace falta: git lo pasa por el shell.
fn quote(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-:~+".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// Palabras de una orden con comillas simples como las de [`quote`].
/// `None` si usa algo más (comillas dobles, variables…).
fn shell_words(command: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = None::<String>;
    let mut chars = command.trim().chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '\\' => word.get_or_insert_default().push(chars.next()?),
            '"' | '$' | '`' | '|' | ';' | '&' | '<' | '>' => return None,
            c if c.is_whitespace() => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    Some(words)
}

impl GitCli {
    /// Programa y clave SSH por defecto. `Err` trae el `core.sshCommand`
    /// propio del usuario, que no se toca.
    pub fn ssh_defaults(&self) -> std::result::Result<SshDefaults, String> {
        match self.global_config_get("core.sshCommand") {
            None => Ok(SshDefaults::default()),
            Some(command) => SshDefaults::parse(&command).ok_or(command),
        }
    }

    pub fn set_ssh_defaults(&self, defaults: &SshDefaults) -> Result<()> {
        self.set_scoped(
            SigningScope::Global,
            "core.sshCommand",
            defaults.command().as_deref(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn commands_round_trip() {
        for defaults in [
            SshDefaults {
                program: Some(WINDOWS_SSH.into()),
                key: None,
            },
            SshDefaults {
                program: None,
                key: Some("/home/ana/mis claves/it's".into()),
            },
            SshDefaults {
                program: Some("C:/Archivos de programa/ssh.exe".into()),
                key: Some("/k/id".into()),
            },
        ] {
            let command = defaults.command().unwrap();
            assert_eq!(SshDefaults::parse(&command), Some(defaults), "{command}");
        }
        assert_eq!(SshDefaults::default().command(), None);
    }

    #[test]
    fn a_custom_command_is_left_alone() {
        for command in [
            "ssh -p 2222",
            "ssh -i \"$HOME/.ssh/k\"",
            "ssh -i /k -o StrictHostKeyChecking=no",
        ] {
            assert_eq!(SshDefaults::parse(command), None, "{command}");
        }
    }
}

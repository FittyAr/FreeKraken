//! Firma de commits y tags (AUTH-08): lo que git tiene configurado, las
//! claves que hay en el equipo y la creación de una clave GPG.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use freekraken_git::{GitError, Result};

use crate::GitCli;

/// Con qué se firma (`gpg.format`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SigningFormat {
    #[default]
    OpenPgp,
    Ssh,
    X509,
}

impl SigningFormat {
    pub const ALL: [Self; 3] = [Self::OpenPgp, Self::Ssh, Self::X509];

    /// Valor de `gpg.format`.
    pub fn key(self) -> &'static str {
        match self {
            Self::OpenPgp => "openpgp",
            Self::Ssh => "ssh",
            Self::X509 => "x509",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.key() == key)
    }

    /// Clave de configuración del programa que firma.
    fn program_key(self) -> &'static str {
        match self {
            Self::OpenPgp => "gpg.program",
            Self::Ssh => "gpg.ssh.program",
            Self::X509 => "gpg.x509.program",
        }
    }

    /// Programa que usa git si no hay otro configurado.
    pub fn default_program(self) -> &'static str {
        match self {
            Self::OpenPgp => "gpg",
            Self::Ssh => "ssh-keygen",
            Self::X509 => "gpgsm",
        }
    }
}

/// Dónde se lee y se guarda la configuración de la firma.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigningScope {
    Global,
    /// Solo el repo actual.
    Local,
}

impl SigningScope {
    fn flag(self) -> &'static str {
        match self {
            Self::Global => "--global",
            Self::Local => "--local",
        }
    }
}

/// Configuración de la firma en un ámbito; `None` es «sin valor».
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SigningConfig {
    pub format: Option<SigningFormat>,
    /// Identificador de la clave o, con SSH, la ruta de la pública.
    pub key: Option<String>,
    pub sign_commits: Option<bool>,
    pub sign_tags: Option<bool>,
    /// Programa que firma, del formato elegido.
    pub program: Option<String>,
    /// Archivo con las claves SSH en las que se confía al verificar.
    pub allowed_signers: Option<String>,
}

/// Clave privada disponible para firmar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigningKey {
    /// Lo que va en `user.signingkey`.
    pub id: String,
    /// A quién pertenece (`Ana <ana@example.com>`).
    pub label: String,
}

const ALLOWED_SIGNERS: &str = "gpg.ssh.allowedSignersFile";

impl GitCli {
    pub fn signing_config(&self, scope: SigningScope) -> SigningConfig {
        let get = |key: &str| {
            let out = self
                .run(&["config", scope.flag(), "--get", key], None)
                .ok()?;
            let value = out.stdout.trim().to_owned();
            (!value.is_empty()).then_some(value)
        };
        let flag = |key: &str| {
            let out = self
                .run(&["config", scope.flag(), "--type=bool", "--get", key], None)
                .ok()?;
            Some(out.stdout.trim() == "true")
        };
        let format = get("gpg.format").and_then(|f| SigningFormat::from_key(&f));
        SigningConfig {
            format,
            key: get("user.signingkey"),
            sign_commits: flag("commit.gpgsign"),
            sign_tags: flag("tag.gpgsign"),
            program: get(format.unwrap_or_default().program_key()),
            allowed_signers: get(ALLOWED_SIGNERS),
        }
    }

    /// Guarda la configuración; lo que va sin valor se quita.
    pub fn set_signing_config(&self, scope: SigningScope, config: &SigningConfig) -> Result<()> {
        let flag = |value: Option<bool>| value.map(|on| on.to_string());
        let program = config.format.unwrap_or_default().program_key();
        let entries = [
            ("gpg.format", config.format.map(|f| f.key().to_owned())),
            ("user.signingkey", config.key.clone()),
            ("commit.gpgsign", flag(config.sign_commits)),
            ("tag.gpgsign", flag(config.sign_tags)),
            (program, config.program.clone()),
            (ALLOWED_SIGNERS, config.allowed_signers.clone()),
        ];
        for (key, value) in entries {
            let value = value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
            self.set_scoped(scope, key, value.as_deref())?;
        }
        Ok(())
    }

    pub(crate) fn set_scoped(
        &self,
        scope: SigningScope,
        key: &str,
        value: Option<&str>,
    ) -> Result<()> {
        if let Some(value) = value {
            self.run(
                &["config", scope.flag(), "--replace-all", "--", key, value],
                None,
            )?;
            return Ok(());
        }
        // 5: la clave no estaba.
        let (code, out) = self.run_code(&["config", scope.flag(), "--unset-all", "--", key])?;
        match code {
            Some(0 | 5) => Ok(()),
            _ => Err(GitError::Backend(out.stderr.trim().to_owned())),
        }
    }
}

/// Claves secretas de GPG o, con X.509, los certificados de `gpgsm`. Las de
/// SSH son archivos: las lista `freekraken_hosting`.
pub fn secret_keys(format: SigningFormat, program: Option<&str>) -> Result<Vec<SigningKey>> {
    if format == SigningFormat::Ssh {
        return Ok(Vec::new());
    }
    let program = program.unwrap_or(format.default_program());
    let out = run_gpg(program, &["--list-secret-keys", "--with-colons"])?;
    Ok(parse_secret_keys(&out))
}

/// Crea una clave ed25519 para firmar, válida dos años. La contraseña la
/// pide el agente de GPG en su propia ventana: la app no la ve. Bloquea
/// hasta que se responde.
pub fn generate_gpg_key(program: Option<&str>, name: &str, email: &str) -> Result<()> {
    let user = format!("{} <{}>", name.trim(), email.trim());
    run_gpg(
        program.unwrap_or(SigningFormat::OpenPgp.default_program()),
        &["--quick-generate-key", &user, "ed25519", "sign", "2y"],
    )
    .map(|_| ())
}

fn run_gpg(program: &str, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new(program);
    freekraken_git::hide_console(&mut cmd);
    let out = cmd
        .args(["--batch", "--no-tty"])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => {
                GitError::Backend(format!("no se encuentra «{program}»"))
            }
            _ => GitError::Io(err),
        })?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(GitError::Backend(
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        ))
    }
}

/// Lee la salida `--with-colons`: cada clave empieza en `sec` (o `crs` en
/// `gpgsm`) y su huella y su titular vienen después.
fn parse_secret_keys(text: &str) -> Vec<SigningKey> {
    let mut keys: Vec<SigningKey> = Vec::new();
    let mut usable = false;
    for line in text.lines() {
        let fields: Vec<&str> = line.split(':').collect();
        let field = |ix: usize| fields.get(ix).copied().unwrap_or_default();
        match field(0) {
            "sec" | "crs" => {
                // Caducada, revocada o no válida: no sirve para firmar.
                usable = !matches!(field(1), "e" | "r" | "i" | "n");
                if usable {
                    keys.push(SigningKey {
                        id: field(4).to_owned(),
                        label: String::new(),
                    });
                }
            }
            // Las subclaves traen su propia huella: no cuentan.
            "ssb" => usable = false,
            "fpr" if usable => {
                if let Some(key) = keys.last_mut()
                    && !field(9).is_empty()
                {
                    field(9).clone_into(&mut key.id);
                }
            }
            "uid" => {
                if let Some(key) = keys.last_mut().filter(|k| k.label.is_empty()) {
                    key.label = field(9).replace("\\x3a", ":");
                }
            }
            _ => {}
        }
    }
    keys
}

/// Añade `email` con su clave pública SSH al archivo de firmantes de
/// confianza, si no estaba. Lo crea si hace falta.
pub fn trust_ssh_signer(file: &Path, email: &str, public_key: &str) -> std::io::Result<bool> {
    let line = format!("{} {}", email.trim(), public_key.trim());
    let mut text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };
    if text.lines().any(|l| l.trim() == line) {
        return Ok(false);
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&line);
    text.push('\n');
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(file, text)?;
    Ok(true)
}

/// Archivo de firmantes de confianza que se propone.
pub fn default_allowed_signers(home: &Path) -> PathBuf {
    home.join(".ssh").join("allowed_signers")
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn secret_keys_skip_the_expired_and_the_subkeys() {
        let text = "\
sec:u:255:22:AAAA:1700000000:::u:::scESC:::+:::23::0:
fpr:::::::::FFFF0001:
uid:u::::1700000000::X::Ana\\x3a Pérez <ana@example.com>::::::::::0:
ssb:u:255:18:BBBB:1700000000::::::e:::+:::23:
fpr:::::::::FFFF0002:
sec:e:255:22:CCCC:1500000000:1600000000::u:::sc:::+:::23::0:
fpr:::::::::FFFF0003:
uid:e::::1500000000::Y::Vieja <v@example.com>::::::::::0:
";
        assert_eq!(
            parse_secret_keys(text),
            vec![SigningKey {
                id: "FFFF0001".into(),
                label: "Ana: Pérez <ana@example.com>".into(),
            }]
        );
    }

    #[test]
    fn a_signer_is_added_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ssh").join("allowed_signers");
        assert!(trust_ssh_signer(&file, "ana@example.com", "ssh-ed25519 AAAA").unwrap());
        assert!(!trust_ssh_signer(&file, "ana@example.com", "ssh-ed25519 AAAA\n").unwrap());
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "ana@example.com ssh-ed25519 AAAA\n"
        );
    }
}

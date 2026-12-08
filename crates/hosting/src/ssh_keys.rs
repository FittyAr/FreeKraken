//! Claves SSH del usuario (AUTH-04): listar las de `~/.ssh` y generar una
//! ed25519 con `ssh-keygen`. Subirlas a un proveedor es
//! [`crate::Host::add_ssh_key`].

use std::path::{Path, PathBuf};
use std::process::Command;

/// Clave pública encontrada en la carpeta de claves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshKey {
    /// Archivo de la clave privada (sin `.pub`).
    pub path: PathBuf,
    /// Contenido de la clave pública (`ssh-ed25519 AAAA… comentario`).
    pub public: String,
    /// Tipo (`ssh-ed25519`, `ssh-rsa`…).
    pub kind: String,
    pub comment: String,
}

impl SshKey {
    fn parse(path: PathBuf, text: &str) -> Option<Self> {
        let line = text.lines().find(|l| !l.trim().is_empty())?.trim();
        let mut parts = line.splitn(3, ' ');
        let kind = parts.next()?;
        let body = parts.next()?;
        if !(kind.starts_with("ssh-") || kind.starts_with("ecdsa-") || kind.starts_with("sk-"))
            || body.len() < 16
        {
            return None;
        }
        Some(Self {
            path,
            public: line.to_owned(),
            kind: kind.to_owned(),
            comment: parts.next().unwrap_or_default().to_owned(),
        })
    }

    /// Nombre del archivo, para mostrar.
    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map_or_default(|n| n.to_string_lossy().into_owned())
    }
}

/// Claves públicas (`*.pub`) de `dir`, ordenadas por nombre. Una carpeta
/// que no existe no tiene claves.
pub fn list_keys(dir: &Path) -> Vec<SshKey> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut keys: Vec<SshKey> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "pub"))
        .filter_map(|p| {
            let text = std::fs::read_to_string(&p).ok()?;
            SshKey::parse(p.with_extension(""), &text)
        })
        .collect();
    keys.sort_by(|a, b| a.path.cmp(&b.path));
    keys
}

/// Errores al generar una clave.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum KeygenError {
    #[error("el nombre de la clave no es válido")]
    InvalidName,
    #[error("ya existe una clave con ese nombre")]
    Exists,
    #[error("no se encontró ssh-keygen")]
    NotFound,
    #[error("ssh-keygen falló: {0}")]
    Failed(String),
}

/// Genera una clave ed25519 sin frase de paso en `dir/name` con el
/// comentario `comment` y la devuelve. La carpeta se crea si falta (con
/// permisos 700 en Unix). Bloquea.
pub fn generate(dir: &Path, name: &str, comment: &str) -> Result<SshKey, KeygenError> {
    let valid = !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if !valid {
        return Err(KeygenError::InvalidName);
    }
    let path = dir.join(name);
    if path.exists() || path.with_extension("pub").exists() {
        return Err(KeygenError::Exists);
    }
    std::fs::create_dir_all(dir).map_err(|err| KeygenError::Failed(err.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let mut keygen = Command::new("ssh-keygen");
    // Sin ventana de consola en Windows (la app es de subsistema gráfico).
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut keygen, 0x0800_0000);
    let output = keygen
        .args(["-q", "-t", "ed25519", "-N", "", "-C", comment, "-f"])
        .arg(&path)
        .output()
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => KeygenError::NotFound,
            _ => KeygenError::Failed(err.to_string()),
        })?;
    if !output.status.success() {
        return Err(KeygenError::Failed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    let text = std::fs::read_to_string(path.with_extension("pub"))
        .map_err(|err| KeygenError::Failed(err.to_string()))?;
    SshKey::parse(path, &text).ok_or(KeygenError::Failed(text))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use super::*;

    #[test]
    fn public_keys_are_listed_and_parsed() {
        let dir = std::env::temp_dir().join(format!("fk-ssh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("id_ed25519.pub"),
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExample yo@pc\n",
        )
        .unwrap();
        std::fs::write(dir.join("config"), "Host *\n").unwrap();
        std::fs::write(dir.join("roto.pub"), "no es una clave").unwrap();
        let keys = list_keys(&dir);
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].kind, "ssh-ed25519");
        assert_eq!(keys[0].comment, "yo@pc");
        assert_eq!(keys[0].file_name(), "id_ed25519");
        assert_eq!(
            generate(&dir, "../fuera", "x"),
            Err(KeygenError::InvalidName)
        );
        assert_eq!(generate(&dir, "id_ed25519", "x"), Err(KeygenError::Exists));
        // Generar de verdad solo si hay ssh-keygen en el sistema.
        if Command::new("ssh-keygen").arg("-?").output().is_ok() {
            let key = generate(&dir, "nueva", "prueba@freekraken").unwrap();
            assert_eq!(key.kind, "ssh-ed25519");
            assert_eq!(key.comment, "prueba@freekraken");
            assert!(dir.join("nueva").exists());
            assert_eq!(list_keys(&dir).len(), 2);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

//! Avatares de los autores de commits y de las personas de los proveedores
//! de hosting.
//!
//! La URL se deriva del correo: las direcciones `noreply` de GitHub usan el
//! avatar de la cuenta y el resto, Gravatar (con el hash SHA-256 del correo;
//! el correo nunca sale del equipo en claro). Las descargas solo se hacen si
//! el usuario lo activa en las preferencias de privacidad.
//!
//! Las imágenes se guardan en disco con el hash del correo como nombre. Los
//! correos sin avatar se recuerdan una semana para no volver a preguntar.
//!
//! Los avatares de PRs, issues y comentarios vienen con su URL en la
//! respuesta del proveedor; se guardan con el hash de esa URL y siguen la
//! misma preferencia de descarga.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use freekraken_net::Client;
use sha2::{Digest as _, Sha256};

/// Lado del avatar que se pide, en píxeles (se pinta al doble en pantallas de alta densidad).
pub const AVATAR_SIZE: u32 = 64;
/// Tamaño máximo aceptado de una imagen descargada.
const MAX_BYTES: u64 = 1024 * 1024;
/// Tiempo que se recuerda que un correo no tiene avatar.
const NEGATIVE_TTL: Duration = Duration::from_hours(7 * 24);
const TIMEOUT: Duration = Duration::from_secs(10);

/// Formato de la imagen, detectado por su firma.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvatarFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
}

/// Imagen de un avatar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Avatar {
    pub format: AvatarFormat,
    pub bytes: Vec<u8>,
}

impl Avatar {
    /// Valida que `bytes` sea una imagen conocida.
    pub fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        let format = detect_format(&bytes)?;
        Some(Self { format, bytes })
    }
}

/// Resultado de buscar en la caché sin usar la red.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    Hit(Avatar),
    /// Se sabe que el correo no tiene avatar.
    Missing,
    /// No está en caché.
    Unknown,
}

#[derive(Debug, thiserror::Error)]
pub enum AvatarError {
    #[error("error de red: {0}")]
    Network(#[from] ureq::Error),
    #[error("error de E/S: {0}")]
    Io(#[from] std::io::Error),
}

/// Normaliza un correo como lo hace Gravatar: sin espacios y en minúsculas.
fn normalize(email: &str) -> String {
    email.trim().to_lowercase()
}

/// Hash SHA-256 en hexadecimal del correo normalizado.
pub fn email_hash(email: &str) -> String {
    let digest = Sha256::digest(normalize(email).as_bytes());
    digest.iter().fold(String::with_capacity(64), |mut out, b| {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// Id numérico de una dirección `ID+usuario@users.noreply.github.com`.
fn github_noreply_id(email: &str) -> Option<&str> {
    let (local, domain) = email.trim().rsplit_once('@')?;
    if !domain.eq_ignore_ascii_case("users.noreply.github.com") {
        return None;
    }
    let (id, _) = local.split_once('+')?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

/// Nombre en la caché del avatar que da un proveedor de hosting por URL.
pub fn url_key(url: &str) -> String {
    let digest = Sha256::digest(url.trim().as_bytes());
    digest.iter().fold(String::from("u-"), |mut out, b| {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// URL del avatar de `email` con el tamaño pedido.
pub fn avatar_url(email: &str, size: u32) -> String {
    match github_noreply_id(email) {
        Some(id) => format!("https://avatars.githubusercontent.com/u/{id}?s={size}&v=4"),
        None => format!(
            "https://gravatar.com/avatar/{}?s={size}&d=404",
            email_hash(email)
        ),
    }
}

/// Detecta el formato por los primeros bytes.
pub fn detect_format(bytes: &[u8]) -> Option<AvatarFormat> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some(AvatarFormat::Png),
        [0xFF, 0xD8, 0xFF, ..] => Some(AvatarFormat::Jpeg),
        [b'G', b'I', b'F', b'8', ..] => Some(AvatarFormat::Gif),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some(AvatarFormat::Webp),
        _ => None,
    }
}

/// Caché en disco y descarga de avatares. Es síncrona: usarla desde hilos de fondo.
#[derive(Debug, Clone)]
pub struct AvatarCache {
    dir: PathBuf,
    client: Client,
}

impl AvatarCache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            client: Client::new(|config| {
                config
                    .timeout_global(Some(TIMEOUT))
                    .user_agent(concat!("FreeKraken/", env!("CARGO_PKG_VERSION")))
                    .build()
            }),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn image_path(&self, key: &str) -> PathBuf {
        self.dir.join(key)
    }

    fn missing_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.none"))
    }

    /// Busca en disco sin usar la red.
    pub fn cached(&self, email: &str) -> Lookup {
        self.lookup(&email_hash(email))
    }

    /// Busca en disco el avatar que un proveedor publica en `url`.
    pub fn cached_url(&self, url: &str) -> Lookup {
        self.lookup(&url_key(url))
    }

    fn lookup(&self, key: &str) -> Lookup {
        if let Ok(bytes) = std::fs::read(self.image_path(key))
            && let Some(avatar) = Avatar::from_bytes(bytes)
        {
            return Lookup::Hit(avatar);
        }
        let fresh = std::fs::metadata(self.missing_path(key))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age < NEGATIVE_TTL);
        if fresh {
            Lookup::Missing
        } else {
            Lookup::Unknown
        }
    }

    /// Avatar de `email`: de la caché o, si `network`, descargándolo.
    pub fn get(&self, email: &str, network: bool) -> Result<Option<Avatar>, AvatarError> {
        match self.cached(email) {
            Lookup::Hit(avatar) => Ok(Some(avatar)),
            Lookup::Unknown if network => {
                self.download(&email_hash(email), &avatar_url(email, AVATAR_SIZE), None)
            }
            Lookup::Missing | Lookup::Unknown => Ok(None),
        }
    }

    /// Avatar de un proveedor de hosting por su URL: de la caché o, si
    /// `network`, descargándolo. Solo se aceptan URLs `https`.
    pub fn get_url(&self, url: &str, network: bool) -> Result<Option<Avatar>, AvatarError> {
        self.get_url_authorized(url, None, network)
    }

    /// Como [`AvatarCache::get_url`], mandando la cabecera `Authorization`
    /// dada (servidores que solo sirven los avatares con sesión, como
    /// Bitbucket Data Center).
    pub fn get_url_authorized(
        &self,
        url: &str,
        authorization: Option<&str>,
        network: bool,
    ) -> Result<Option<Avatar>, AvatarError> {
        match self.cached_url(url) {
            Lookup::Hit(avatar) => Ok(Some(avatar)),
            Lookup::Unknown if network && url.starts_with("https://") => {
                self.download(&url_key(url), url, authorization)
            }
            Lookup::Missing | Lookup::Unknown => Ok(None),
        }
    }

    /// Descarga el avatar y lo guarda (o anota que no existe).
    fn download(
        &self,
        key: &str,
        url: &str,
        authorization: Option<&str>,
    ) -> Result<Option<Avatar>, AvatarError> {
        let mut request = self.client.agent(url).get(url);
        if let Some(value) = authorization {
            request = request.header("Authorization", value);
        }
        let avatar = match request.call() {
            Ok(mut response) => {
                let bytes = response
                    .body_mut()
                    .with_config()
                    .limit(MAX_BYTES)
                    .read_to_vec()?;
                Avatar::from_bytes(bytes)
            }
            // Sin avatar, o uno que pide sesión (Azure DevOps).
            Err(ureq::Error::StatusCode(401 | 403 | 404)) => None,
            Err(err) => return Err(err.into()),
        };
        std::fs::create_dir_all(&self.dir)?;
        match &avatar {
            Some(avatar) => Self::write(&self.image_path(key), &avatar.bytes)?,
            None => Self::write(&self.missing_path(key), b"")?,
        }
        tracing::debug!(found = avatar.is_some(), "avatar descargado");
        Ok(avatar)
    }

    /// Escribe a un temporal y lo renombra, para no dejar archivos a medias.
    fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let tmp = path.with_extension("tmp");
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0];

    #[test]
    fn urls_by_kind_of_email() {
        assert_eq!(
            avatar_url("10284757+alguien@users.noreply.github.com", 64),
            "https://avatars.githubusercontent.com/u/10284757?s=64&v=4"
        );
        // El hash ignora mayúsculas y espacios, como pide Gravatar.
        let url = avatar_url("  Alguien@Example.com ", 32);
        assert_eq!(url, avatar_url("alguien@example.com", 32));
        assert!(url.starts_with("https://gravatar.com/avatar/"));
        assert!(url.ends_with("?s=32&d=404"));
        assert_eq!(
            email_hash("test@example.com"),
            "973dfe463ec85785f5f95af5ba3906eedb2d931c24e69824a89ea65dba4e813b"
        );
        // Una dirección noreply sin id numérico va a Gravatar.
        assert!(avatar_url("alguien@users.noreply.github.com", 64).contains("gravatar"));
    }

    #[test]
    fn formats_are_detected_by_signature() {
        assert_eq!(detect_format(PNG), Some(AvatarFormat::Png));
        assert_eq!(
            detect_format(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(AvatarFormat::Jpeg)
        );
        assert_eq!(detect_format(b"GIF89a"), Some(AvatarFormat::Gif));
        assert_eq!(
            detect_format(b"RIFF\0\0\0\0WEBPVP8 "),
            Some(AvatarFormat::Webp)
        );
        assert_eq!(detect_format(b"<html>"), None);
    }

    #[test]
    fn cache_hits_and_negative_entries_skip_the_network() {
        let dir = tempfile::tempdir().unwrap();
        let cache = AvatarCache::new(dir.path());
        let email = "a@example.com";
        assert_eq!(cache.cached(email), Lookup::Unknown);
        // Sin red no se descarga nada.
        assert_eq!(cache.get(email, false).unwrap(), None);

        AvatarCache::write(&cache.image_path(&email_hash(email)), PNG).unwrap();
        let avatar = cache.get(email, true).unwrap().unwrap();
        assert_eq!(avatar.format, AvatarFormat::Png);

        let other = "b@example.com";
        AvatarCache::write(&cache.missing_path(&email_hash(other)), b"").unwrap();
        assert_eq!(cache.cached(other), Lookup::Missing);
        assert_eq!(cache.get(other, true).unwrap(), None);
    }

    #[test]
    fn provider_avatars_are_cached_by_url() {
        let dir = tempfile::tempdir().unwrap();
        let cache = AvatarCache::new(dir.path());
        let url = "https://avatars.example/u/1";
        assert!(url_key(url).starts_with("u-"));
        assert_ne!(url_key(url), url_key("https://avatars.example/u/2"));
        assert_eq!(cache.cached_url(url), Lookup::Unknown);
        // Sin red, o con una URL que no es https, no se descarga nada.
        assert_eq!(cache.get_url(url, false).unwrap(), None);
        assert_eq!(cache.get_url("http://inseguro/a", true).unwrap(), None);
        AvatarCache::write(&cache.image_path(&url_key(url)), PNG).unwrap();
        let avatar = cache.get_url(url, true).unwrap().unwrap();
        assert_eq!(avatar.format, AvatarFormat::Png);
        // No se mezcla con los avatares por correo.
        assert_eq!(cache.cached(url), Lookup::Unknown);
    }
}

//! Actualizador propio de FreeKraken.
//!
//! Consulta la última release estable del repositorio en GitHub, descarga el
//! paquete del sistema actual y su firma minisign, comprueba la firma con la
//! clave pública incluida en la app (y que el comentario firmado nombra ese
//! mismo archivo y versión) y reemplaza el ejecutable. En macOS, si la app
//! corre dentro de un paquete `.app`, reemplaza el paquete entero para que el
//! sello de la firma siga siendo válido. Bloquea: llamar desde un hilo de
//! fondo. No envía datos de uso: solo descarga.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use freekraken_net::Client;
pub use minisign_verify::PublicKey;
use minisign_verify::Signature;
use semver::Version;
use serde_json::Value;

/// API pública de GitHub.
pub const GITHUB_API: &str = "https://api.github.com";
/// Repositorio de las releases oficiales.
pub const DEFAULT_REPO: &str = "FittyAr/FreeKraken";
/// Clave pública de minisign con la que se firman las releases (y el
/// registro de plugins).
pub const RELEASE_PUBLIC_KEY: &str = include_str!("../../../packaging/minisign.pub");
/// Tope de descarga de un paquete.
const MAX_DOWNLOAD: u64 = 400 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(600);

/// Triple del sistema para el que se compiló la app (nombre de los
/// paquetes de cada release).
#[must_use]
pub const fn current_target() -> Option<&'static str> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("x86_64-unknown-linux-gnu")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("aarch64-unknown-linux-gnu")
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some("x86_64-pc-windows-msvc")
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("aarch64-apple-darwin")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("x86_64-apple-darwin")
    } else {
        None
    }
}

/// Nombre del paquete de una versión para un triple.
#[must_use]
pub fn asset_name(version: &Version, target: &str) -> String {
    let ext = if target.contains("windows") {
        "zip"
    } else {
        "tar.gz"
    };
    format!("freekraken-{version}-{target}.{ext}")
}

/// Nombre del ejecutable dentro del paquete.
fn exe_name(target: &str) -> &'static str {
    if target.contains("windows") {
        "freekraken.exe"
    } else {
        "freekraken"
    }
}

/// Errores del actualizador.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("la clave pública no es válida: {0}")]
    BadPublicKey(String),
    #[error("versión no válida: {0}")]
    BadVersion(String),
    #[error("este sistema no tiene paquetes de actualización")]
    UnsupportedTarget,
    #[error("error de red: {0}")]
    Network(String),
    #[error("respuesta no válida: {0}")]
    Parse(String),
    #[error("la release no incluye {0}")]
    MissingAsset(String),
    #[error("el paquete supera el tamaño máximo")]
    TooLarge,
    #[error("la firma no es válida: {0}")]
    BadSignature(String),
    #[error("la firma no corresponde a {0}")]
    SignatureMismatch(String),
    #[error("el paquete no contiene el ejecutable")]
    MissingExecutable,
    #[error("el paquete contiene una ruta no permitida: {0}")]
    UnsafePath(String),
    #[error("no se pudo escribir: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, UpdateError>;

/// Archivo de una release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
}

/// Release más nueva que la instalada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub tag: String,
    pub notes: String,
    pub package: Asset,
    pub signature: Asset,
}

/// Busca, verifica e instala actualizaciones.
pub struct Updater {
    client: Client,
    api_base: String,
    repo: String,
    public_key: PublicKey,
    current: Version,
    target: String,
}

impl Updater {
    /// `public_key` es el contenido de un archivo `.pub` de minisign (o solo
    /// la línea en base64).
    pub fn new(repo: &str, public_key: &str, current: &str) -> Result<Self> {
        let key = parse_public_key(public_key)?;
        let current =
            Version::parse(current).map_err(|err| UpdateError::BadVersion(err.to_string()))?;
        let target = current_target().ok_or(UpdateError::UnsupportedTarget)?;
        Ok(Self {
            client: Client::new(|config| {
                config
                    .timeout_global(Some(TIMEOUT))
                    .http_status_as_error(false)
                    .user_agent(concat!("FreeKraken-updater/", env!("CARGO_PKG_VERSION")))
                    .build()
            }),
            api_base: GITHUB_API.to_owned(),
            repo: repo.trim().trim_matches('/').to_owned(),
            public_key: key,
            current,
            target: target.to_owned(),
        })
    }

    /// Otra API (tests o un espejo compatible).
    #[must_use]
    pub fn with_api_base(mut self, base: &str) -> Self {
        base.trim_end_matches('/').clone_into(&mut self.api_base);
        self
    }

    /// Otro triple (tests).
    #[must_use]
    pub fn with_target(mut self, target: &str) -> Self {
        target.clone_into(&mut self.target);
        self
    }

    fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
        let mut response = self
            .client
            .agent(url)
            .get(url)
            .header("Accept", "application/octet-stream, application/json")
            .call()
            .map_err(|err| UpdateError::Network(err.to_string()))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(UpdateError::Network(format!("HTTP {status} en {url}")));
        }
        let mut bytes = Vec::new();
        response
            .body_mut()
            .as_reader()
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| UpdateError::Network(err.to_string()))?;
        if bytes.len() as u64 > limit {
            return Err(UpdateError::TooLarge);
        }
        Ok(bytes)
    }

    /// Última release estable si es más nueva que la instalada.
    pub fn check(&self) -> Result<Option<Release>> {
        let url = format!("{}/repos/{}/releases/latest", self.api_base, self.repo);
        let body = self.get(&url, 4 * 1024 * 1024)?;
        let value: Value =
            serde_json::from_slice(&body).map_err(|err| UpdateError::Parse(err.to_string()))?;
        parse_release(&value, &self.current, &self.target)
    }

    /// Descarga el paquete y su firma a `dir` y comprueba la firma. Devuelve
    /// la ruta del paquete verificado.
    pub fn download(&self, release: &Release, dir: &Path) -> Result<PathBuf> {
        let package = self.get(&release.package.url, MAX_DOWNLOAD)?;
        let signature = self.get(&release.signature.url, 64 * 1024)?;
        let signature = String::from_utf8(signature)
            .map_err(|_| UpdateError::BadSignature("no es texto".into()))?;
        verify(
            &self.public_key,
            &package,
            &signature,
            &release.package.name,
            &release.version,
        )?;
        std::fs::create_dir_all(dir)?;
        let path = dir.join(&release.package.name);
        std::fs::write(&path, package)?;
        Ok(path)
    }

    /// Instala `package` sobre `exe` (el ejecutable en marcha incluido).
    ///
    /// Si `exe` vive dentro de un paquete `.app` (macOS) y el paquete trae
    /// uno, se reemplaza el `.app` entero: cambiar solo el ejecutable deja
    /// el sello de la firma (`_CodeSignature`) calculado para otros archivos
    /// y `codesign --verify` falla. Si no, se reemplaza solo el ejecutable.
    pub fn install(&self, package: &Path, exe: &Path) -> Result<()> {
        let bytes = std::fs::read(package)?;
        let is_zip = package.extension().is_some_and(|e| e == "zip");
        // `install.sh` deja un enlace en el PATH hacia el ejecutable del
        // paquete: se mira la ruta real.
        let real = std::fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
        if !is_zip && let Some(bundle) = app_bundle_of(&real) {
            match install_bundle(&bytes, &bundle) {
                Err(UpdateError::MissingExecutable) => {}
                other => return other,
            }
        }
        self.install_executable(&bytes, is_zip, exe)
    }

    /// Reemplaza solo el ejecutable.
    fn install_executable(&self, bytes: &[u8], is_zip: bool, exe: &Path) -> Result<()> {
        let name = exe_name(&self.target);
        let binary = if is_zip {
            extract_zip(bytes, name)?
        } else {
            extract_tar_gz(bytes, name)?
        };
        let staged = exe.with_extension("new");
        std::fs::write(&staged, binary)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))?;
        }
        let running = std::env::current_exe().and_then(std::fs::canonicalize).ok();
        let result = if running.as_deref() == std::fs::canonicalize(exe).ok().as_deref() {
            self_replace::self_replace(&staged)
        } else {
            std::fs::rename(&staged, exe)
        };
        let _ = std::fs::remove_file(&staged);
        result.map_err(UpdateError::Io)
    }
}

/// Lee la respuesta de `releases/latest`.
fn parse_release(value: &Value, current: &Version, target: &str) -> Result<Option<Release>> {
    if value.get("draft").and_then(Value::as_bool) == Some(true)
        || value.get("prerelease").and_then(Value::as_bool) == Some(true)
    {
        return Ok(None);
    }
    let tag = value
        .get("tag_name")
        .and_then(Value::as_str)
        .ok_or_else(|| UpdateError::Parse("sin tag_name".into()))?;
    let version = Version::parse(tag.trim_start_matches('v'))
        .map_err(|err| UpdateError::BadVersion(err.to_string()))?;
    if !version.pre.is_empty() || version <= *current {
        return Ok(None);
    }
    let assets: Vec<Asset> = value
        .get("assets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|asset| {
            Some(Asset {
                name: asset.get("name")?.as_str()?.to_owned(),
                url: asset.get("browser_download_url")?.as_str()?.to_owned(),
            })
        })
        .collect();
    let name = asset_name(&version, target);
    let find = |wanted: &str| {
        assets
            .iter()
            .find(|a| a.name == wanted)
            .cloned()
            .ok_or_else(|| UpdateError::MissingAsset(wanted.to_owned()))
    };
    Ok(Some(Release {
        package: find(&name)?,
        signature: find(&format!("{name}.minisig"))?,
        notes: value
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        tag: tag.to_owned(),
        version,
    }))
}

/// Lee una clave pública de minisign: el archivo `.pub` completo o solo la
/// línea en base64.
pub fn parse_public_key(text: &str) -> Result<PublicKey> {
    let key = text.trim();
    if key.lines().count() > 1 {
        PublicKey::decode(key)
    } else {
        PublicKey::from_base64(key)
    }
    .map_err(|err| UpdateError::BadPublicKey(err.to_string()))
}

/// Comprueba la firma minisign de `data` y devuelve su comentario de
/// confianza (firmado junto con los datos), para que quien llama compruebe
/// lo que tenga que decir.
pub fn verify_signed(key: &PublicKey, data: &[u8], signature: &str) -> Result<String> {
    let signature =
        Signature::decode(signature).map_err(|err| UpdateError::BadSignature(err.to_string()))?;
    key.verify(data, &signature, false)
        .map_err(|err| UpdateError::BadSignature(err.to_string()))?;
    Ok(signature.trusted_comment().to_owned())
}

/// Comprueba la firma y que el comentario firmado diga
/// `file:<nombre> version:<versión>`, para que no se pueda servir otro
/// paquete firmado (de otra versión o sistema) con este nombre.
pub fn verify(
    key: &PublicKey,
    data: &[u8],
    signature: &str,
    name: &str,
    version: &Version,
) -> Result<()> {
    let comment = verify_signed(key, data, signature)?;
    let has = |token: &str| comment.split_whitespace().any(|t| t == token);
    if has(&format!("file:{name}")) && has(&format!("version:{version}")) {
        Ok(())
    } else {
        Err(UpdateError::SignatureMismatch(name.to_owned()))
    }
}

/// Paquete `.app` que contiene `exe`, si `exe` está en
/// `<Nombre>.app/Contents/MacOS/`. Se comprueba la ruta (no el sistema) para
/// poder probarlo en cualquier plataforma.
#[must_use]
pub fn app_bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    let is_bundle = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app";
    is_bundle.then(|| bundle.to_path_buf())
}

/// Reemplaza el paquete `bundle` por el `.app` que trae el `.tar.gz`.
///
/// Extrae a una carpeta hermana (mismo sistema de archivos, para que los
/// `rename` sean atómicos), aparta el paquete viejo, pone el nuevo en su
/// sitio y borra el viejo; si falla a medias, deja el viejo como estaba.
/// Devuelve `MissingExecutable` si el archivo no trae un `.app` con el
/// ejecutable, para que se pueda reemplazar solo el ejecutable.
fn install_bundle(bytes: &[u8], bundle: &Path) -> Result<()> {
    let parent = bundle
        .parent()
        .ok_or_else(|| UpdateError::UnsafePath(bundle.display().to_string()))?;
    let bundle_name = bundle
        .file_name()
        .ok_or_else(|| UpdateError::UnsafePath(bundle.display().to_string()))?
        .to_string_lossy()
        .into_owned();
    let pid = std::process::id();
    let staging = parent.join(format!(".{bundle_name}.update-{pid}"));
    let backup = parent.join(format!(".{bundle_name}.old-{pid}"));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    let result = (|| {
        unpack_tar_gz(bytes, &staging)?;
        let new_bundle = find_bundle(&staging)?;
        swap_dirs(&new_bundle, bundle, &backup)
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// Desempaqueta `bytes` en `dir` conservando permisos y enlaces simbólicos
/// (los frameworks de un `.app` los usan) y rechazando rutas que salgan de
/// `dir`.
fn unpack_tar_gz(bytes: &[u8], dir: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    archive.set_preserve_permissions(true);
    archive.set_overwrite(true);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let escapes = path.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        });
        if escapes {
            return Err(UpdateError::UnsafePath(path.display().to_string()));
        }
        if !entry.unpack_in(dir)? {
            return Err(UpdateError::UnsafePath(path.display().to_string()));
        }
    }
    Ok(())
}

/// Único `.app` de primer nivel en `dir` que trae `Contents/MacOS` con al
/// menos un archivo.
fn find_bundle(dir: &Path) -> Result<PathBuf> {
    let mut found = None;
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "app") && path.is_dir() {
            if found.is_some() {
                return Err(UpdateError::Parse("el paquete trae más de un .app".into()));
            }
            found = Some(path);
        }
    }
    let bundle = found.ok_or(UpdateError::MissingExecutable)?;
    let has_exe = std::fs::read_dir(bundle.join("Contents").join("MacOS"))
        .is_ok_and(|mut entries| entries.any(|e| e.is_ok_and(|e| e.path().is_file())));
    if has_exe {
        Ok(bundle)
    } else {
        Err(UpdateError::MissingExecutable)
    }
}

/// Pone `new` en el lugar de `target` apartando antes `target` en `backup`.
/// Si el segundo paso falla, devuelve `target` a su sitio.
fn swap_dirs(new: &Path, target: &Path, backup: &Path) -> Result<()> {
    let _ = std::fs::remove_dir_all(backup);
    let had_old = target.exists();
    if had_old {
        std::fs::rename(target, backup)?;
    }
    if let Err(err) = std::fs::rename(new, target) {
        if had_old {
            let _ = std::fs::rename(backup, target);
        }
        return Err(err.into());
    }
    if had_old {
        // El proceso en marcha sigue usando su ejecutable aunque se borre:
        // el sistema lo libera al salir.
        let _ = std::fs::remove_dir_all(backup);
    }
    Ok(())
}

fn extract_tar_gz(bytes: &[u8], name: &str) -> Result<Vec<u8>> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let is_exe = entry.path()?.file_name().is_some_and(|file| file == name);
        if is_exe && entry.header().entry_type().is_file() {
            let mut out = Vec::new();
            entry.read_to_end(&mut out)?;
            return Ok(out);
        }
    }
    Err(UpdateError::MissingExecutable)
}

fn extract_zip(bytes: &[u8], name: &str) -> Result<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|err| UpdateError::Parse(err.to_string()))?;
    for ix in 0..archive.len() {
        let mut file = archive
            .by_index(ix)
            .map_err(|err| UpdateError::Parse(err.to_string()))?;
        let matches = file
            .enclosed_name()
            .and_then(|path| path.file_name().map(|f| f == name))
            .unwrap_or(false);
        if matches && file.is_file() {
            let mut out = Vec::new();
            file.read_to_end(&mut out)?;
            return Ok(out);
        }
    }
    Err(UpdateError::MissingExecutable)
}

#[cfg(test)]
mod tests;

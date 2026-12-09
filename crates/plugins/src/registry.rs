//! Cliente del registro de plugins (rama huérfana `plugin-registry`).
//!
//! `registry/index.toml` y `registry/blocklist.toml` llevan una firma
//! minisign con la clave de las releases cuyo comentario de confianza es
//! `file:<nombre> serial:<n> timestamp:<segundos>`. Se rechaza un archivo
//! con la firma alterada, un serial menor que el último visto (alguien
//! repite un índice viejo) o una fecha más vieja que `max_age_days` (alguien
//! congela el registro para que no llegue una lista de bloqueo nueva).

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use freekraken_net::Client;
use freekraken_updater::PublicKey;
use serde::{Deserialize, Serialize};

use crate::manifest::{MANIFEST_FILE, Manifest, registry_path};
use crate::{PluginError, Result};

/// Registro oficial: la rama `plugin-registry` del repo.
pub const DEFAULT_REGISTRY: &str =
    "https://raw.githubusercontent.com/FittyAr/FreeKraken/plugin-registry/registry";
pub const INDEX_FILE: &str = "index.toml";
pub const BLOCKLIST_FILE: &str = "blocklist.toml";
/// Antigüedad máxima por defecto del índice y de la lista de bloqueo.
pub const DEFAULT_MAX_AGE_DAYS: u32 = 30;
/// Margen para relojes adelantados.
const CLOCK_SKEW_SECS: i64 = 24 * 3600;
const MAX_META: u64 = 4 * 1024 * 1024;

/// Plugin en el índice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexEntry {
    /// Lo completa el cliente con la clave de la tabla.
    #[serde(default, skip_serializing)]
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    /// Descripción en otros idiomas (`es = "…"`).
    #[serde(default)]
    pub descriptions: BTreeMap<String, String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub min_freekraken: Option<String>,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub requires_trust: bool,
}

impl IndexEntry {
    /// Descripción en `locale` o la predeterminada.
    pub fn description_for(&self, locale: &str) -> &str {
        let lang = locale.split(['-', '_']).next().unwrap_or_default();
        self.descriptions
            .get(lang)
            .map_or(self.description.as_str(), String::as_str)
    }

    /// Carpeta del plugin dentro de `registry/`.
    pub fn path(&self) -> String {
        registry_path(&self.author, &self.name)
    }

    /// Si coincide con una búsqueda (nombre, descripción o etiquetas).
    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty()
            || self.name.to_lowercase().contains(&query)
            || self.description.to_lowercase().contains(&query)
            || self
                .descriptions
                .values()
                .any(|d| d.to_lowercase().contains(&query))
            || self.tags.iter().any(|t| t.to_lowercase().contains(&query))
    }
}

/// `registry/index.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    #[serde(default)]
    pub plugins: BTreeMap<String, IndexEntry>,
}

impl Index {
    pub fn parse(text: &str) -> Result<Self> {
        let mut index: Self =
            toml::from_str(text).map_err(|e| PluginError::Registry(e.message().to_owned()))?;
        for (name, entry) in &mut index.plugins {
            name.clone_into(&mut entry.name);
        }
        Ok(index)
    }
}

/// Plugin (o versiones) retirados.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockEntry {
    pub name: String,
    /// Versiones bloqueadas; vacío: todas.
    #[serde(default)]
    pub versions: Vec<String>,
    pub reason: String,
}

/// `registry/blocklist.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blocklist {
    #[serde(default)]
    pub blocked: Vec<BlockEntry>,
}

impl Blocklist {
    pub fn parse(text: &str) -> Result<Self> {
        toml::from_str(text).map_err(|e| PluginError::Registry(e.message().to_owned()))
    }

    /// Motivo si `name` en `version` está bloqueado.
    pub fn reason(&self, name: &str, version: &str) -> Option<&str> {
        self.blocked
            .iter()
            .find(|b| {
                b.name == name && (b.versions.is_empty() || b.versions.iter().any(|v| v == version))
            })
            .map(|b| b.reason.as_str())
    }
}

/// Serial y fecha de un archivo firmado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signed {
    pub serial: u64,
    pub timestamp: i64,
}

/// Comprueba la firma de un archivo del registro y su comentario de
/// confianza. `last_serial` es el último serial aceptado; `max_age_days`
/// `None` no mira la antigüedad (copia local ya aceptada antes).
pub fn verify_signed(
    key: &PublicKey,
    file: &str,
    data: &[u8],
    signature: &str,
    last_serial: u64,
    max_age_days: Option<u32>,
    now: i64,
) -> Result<Signed> {
    let comment = freekraken_updater::verify_signed(key, data, signature)
        .map_err(|e| PluginError::Signature(format!("{file}: {e}")))?;
    let token = |name: &str| {
        comment
            .split_whitespace()
            .find_map(|t| t.strip_prefix(name)?.strip_prefix(':'))
    };
    if token("file") != Some(file) {
        return Err(PluginError::Signature(format!(
            "{file}: la firma es de otro archivo"
        )));
    }
    let serial = token("serial")
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(|| PluginError::Signature(format!("{file}: sin serial")))?;
    let timestamp = token("timestamp")
        .and_then(|s| s.parse::<i64>().ok())
        .ok_or_else(|| PluginError::Signature(format!("{file}: sin fecha")))?;
    if serial < last_serial {
        return Err(PluginError::Replayed(file.to_owned()));
    }
    if let Some(days) = max_age_days {
        let age = now - timestamp;
        if age > i64::from(days) * 86_400 || -age > CLOCK_SKEW_SECS {
            return Err(PluginError::Stale(file.to_owned(), age / 86_400));
        }
    }
    Ok(Signed { serial, timestamp })
}

/// Comprueba la firma del manifiesto de un plugin
/// (`file:plugins/<inicial>/<autor>/<nombre>/manifest.toml`).
pub fn verify_manifest(key: &PublicKey, path: &str, data: &[u8], signature: &str) -> Result<()> {
    let comment = freekraken_updater::verify_signed(key, data, signature)
        .map_err(|e| PluginError::Signature(format!("{path}: {e}")))?;
    let expected = format!("file:{path}/{MANIFEST_FILE}");
    if comment.split_whitespace().any(|t| t == expected) {
        Ok(())
    } else {
        Err(PluginError::Signature(format!(
            "{path}: la firma es de otro archivo"
        )))
    }
}

/// Origen de los archivos del registro.
pub trait Fetcher: Send + Sync {
    /// Archivo `path` relativo a `registry/`.
    fn get(&self, path: &str, limit: u64) -> Result<Vec<u8>>;
}

/// Registro publicado en la web (la rama en GitHub o un espejo).
pub struct HttpFetcher {
    base: String,
    client: Client,
}

impl HttpFetcher {
    pub fn new(base: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').to_owned(),
            client: Client::new(|config| {
                config
                    .timeout_global(Some(Duration::from_secs(60)))
                    .http_status_as_error(false)
                    .user_agent(concat!("FreeKraken/", env!("CARGO_PKG_VERSION")))
                    .build()
            }),
        }
    }
}

impl Fetcher for HttpFetcher {
    fn get(&self, path: &str, limit: u64) -> Result<Vec<u8>> {
        let url = format!("{}/{path}", self.base);
        let mut response = self
            .client
            .agent(&url)
            .get(&url)
            .call()
            .map_err(|e| PluginError::Network(e.to_string()))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(PluginError::Network(format!("HTTP {status}: {path}")));
        }
        let mut bytes = Vec::new();
        response
            .body_mut()
            .as_reader()
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| PluginError::Network(e.to_string()))?;
        if bytes.len() as u64 > limit {
            return Err(PluginError::Registry(format!("{path} es demasiado grande")));
        }
        Ok(bytes)
    }
}

/// Registro en una carpeta local: un checkout de la rama `plugin-registry`
/// (o su carpeta `registry/`). Sirve para probar antes de publicar.
pub struct DirFetcher {
    root: PathBuf,
}

impl DirFetcher {
    pub fn new(root: &Path) -> Self {
        let nested = root.join("registry");
        Self {
            root: if nested.is_dir() {
                nested
            } else {
                root.to_path_buf()
            },
        }
    }
}

impl Fetcher for DirFetcher {
    fn get(&self, path: &str, limit: u64) -> Result<Vec<u8>> {
        if !crate::manifest::is_safe_relative(path) {
            return Err(PluginError::Registry(format!("ruta no válida: {path}")));
        }
        let bytes = std::fs::read(self.root.join(path))?;
        if bytes.len() as u64 > limit {
            return Err(PluginError::Registry(format!("{path} es demasiado grande")));
        }
        Ok(bytes)
    }
}

/// Cliente del registro: descarga y verifica.
pub struct RegistryClient {
    fetcher: Box<dyn Fetcher>,
    key: PublicKey,
    max_age_days: u32,
    now: Option<i64>,
}

impl std::fmt::Debug for RegistryClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegistryClient").finish_non_exhaustive()
    }
}

/// Archivo firmado tal como se descargó (para guardarlo y volver a
/// comprobarlo sin conexión).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedFile {
    pub data: Vec<u8>,
    pub signature: String,
    pub signed: Signed,
}

impl RegistryClient {
    pub fn new(fetcher: Box<dyn Fetcher>, key: PublicKey, max_age_days: u32) -> Self {
        Self {
            fetcher,
            key,
            max_age_days,
            now: None,
        }
    }

    /// Cliente para `location` (URL o carpeta local; `None`: el oficial)
    /// con la clave de las releases.
    pub fn for_location(location: Option<&str>, max_age_days: u32) -> Result<Self> {
        let location = location.map(str::trim).filter(|l| !l.is_empty());
        let fetcher: Box<dyn Fetcher> = match location {
            Some(l) if l.starts_with("http://") || l.starts_with("https://") => {
                Box::new(HttpFetcher::new(l))
            }
            Some(l) => Box::new(DirFetcher::new(Path::new(l))),
            None => Box::new(HttpFetcher::new(DEFAULT_REGISTRY)),
        };
        let key = freekraken_updater::parse_public_key(freekraken_updater::RELEASE_PUBLIC_KEY)
            .map_err(|e| PluginError::Signature(e.to_string()))?;
        Ok(Self::new(fetcher, key, max_age_days))
    }

    /// Fija el reloj (tests).
    #[must_use]
    pub fn with_now(mut self, now: i64) -> Self {
        self.now = Some(now);
        self
    }

    pub fn key(&self) -> &PublicKey {
        &self.key
    }

    fn now(&self) -> i64 {
        self.now
            .unwrap_or_else(|| jiff::Timestamp::now().as_second())
    }

    fn signed_file(&self, file: &str, last_serial: u64) -> Result<SignedFile> {
        let data = self.fetcher.get(file, MAX_META)?;
        let signature = self.fetcher.get(&format!("{file}.minisig"), 64 * 1024)?;
        let signature = String::from_utf8(signature)
            .map_err(|_| PluginError::Signature(format!("{file}.minisig")))?;
        let signed = verify_signed(
            &self.key,
            file,
            &data,
            &signature,
            last_serial,
            Some(self.max_age_days),
            self.now(),
        )?;
        Ok(SignedFile {
            data,
            signature,
            signed,
        })
    }

    /// Índice verificado.
    pub fn fetch_index(&self, last_serial: u64) -> Result<(Index, SignedFile)> {
        let file = self.signed_file(INDEX_FILE, last_serial)?;
        let index = Index::parse(&String::from_utf8_lossy(&file.data))?;
        Ok((index, file))
    }

    /// Lista de bloqueo verificada.
    pub fn fetch_blocklist(&self, last_serial: u64) -> Result<(Blocklist, SignedFile)> {
        let file = self.signed_file(BLOCKLIST_FILE, last_serial)?;
        let list = Blocklist::parse(&String::from_utf8_lossy(&file.data))?;
        Ok((list, file))
    }

    /// Manifiesto firmado de un plugin del índice, con su texto y firma.
    pub fn fetch_manifest(&self, entry: &IndexEntry) -> Result<(Manifest, Vec<u8>, String)> {
        let path = entry.path();
        let data = self
            .fetcher
            .get(&format!("{path}/{MANIFEST_FILE}"), MAX_META)?;
        let signature = self
            .fetcher
            .get(&format!("{path}/{MANIFEST_FILE}.minisig"), 64 * 1024)?;
        let signature = String::from_utf8(signature)
            .map_err(|_| PluginError::Signature(format!("{path}/{MANIFEST_FILE}.minisig")))?;
        verify_manifest(&self.key, &path, &data, &signature)?;
        let manifest = Manifest::parse(&String::from_utf8_lossy(&data))?;
        if manifest.name != entry.name
            || manifest.version != entry.version
            || manifest.author != entry.author
        {
            return Err(PluginError::Registry(format!(
                "el manifiesto de {} no coincide con el índice",
                entry.name
            )));
        }
        Ok((manifest, data, signature))
    }

    /// Archivo de la carpeta de un plugin.
    pub fn fetch_file(&self, entry: &IndexEntry, file: &str, limit: u64) -> Result<Vec<u8>> {
        self.fetcher.get(&format!("{}/{file}", entry.path()), limit)
    }
}

#[cfg(test)]
#[path = "registry_tests.rs"]
pub(crate) mod tests;

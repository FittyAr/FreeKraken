//! Instalar, verificar y desinstalar plugins.
//!
//! Desde el registro: el manifiesto tiene que venir firmado, su tabla
//! `[files]` tiene que coincidir con `sha256.sum` y cada archivo con su
//! hash. Todo se descarga a una carpeta temporal y solo al final reemplaza
//! la instalada.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use crate::manifest::{MAIN_FILE, MANIFEST_FILE, Manifest, SUMS_FILE, is_safe_relative};
use crate::registry::{Blocklist, IndexEntry, RegistryClient};
use crate::{PluginError, Result};

/// Topes de un plugin publicado.
pub const MAX_FILES: usize = 500;
pub const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
/// Firma del manifiesto guardada junto al plugin instalado.
pub const SIGNATURE_FILE: &str = "manifest.toml.minisig";

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().fold(String::with_capacity(64), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// Lee `sha256.sum` (`<hash>  <ruta>` por línea).
pub fn parse_sums(text: &str) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (hash, path) = line
            .split_once(char::is_whitespace)
            .ok_or_else(|| PluginError::Registry(format!("{SUMS_FILE}: línea no válida")))?;
        let path = path.trim().trim_start_matches('*');
        let valid_hash = hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit());
        if !valid_hash || !is_safe_relative(path) {
            return Err(PluginError::Registry(format!(
                "{SUMS_FILE}: línea no válida"
            )));
        }
        out.insert(path.to_owned(), hash.to_ascii_lowercase());
    }
    Ok(out)
}

/// Escribe `sha256.sum` a partir de los hashes.
pub fn format_sums(files: &BTreeMap<String, String>) -> String {
    files.iter().fold(String::new(), |mut out, (path, hash)| {
        let _ = writeln!(out, "{hash}  {path}");
        out
    })
}

/// Instala (o actualiza) `entry` desde el registro en `plugins_dir`.
pub fn install_from_registry(
    client: &RegistryClient,
    entry: &IndexEntry,
    blocklist: &Blocklist,
    plugins_dir: &Path,
) -> Result<Manifest> {
    if let Some(reason) = blocklist.reason(&entry.name, &entry.version) {
        return Err(PluginError::Blocked(entry.name.clone(), reason.to_owned()));
    }
    let (manifest, manifest_bytes, signature) = client.fetch_manifest(entry)?;
    check_publishable(&manifest)?;
    let sums_bytes = client.fetch_file(entry, SUMS_FILE, 1024 * 1024)?;
    let sums = parse_sums(&String::from_utf8_lossy(&sums_bytes))?;
    if sums != manifest.files {
        return Err(PluginError::Hash(SUMS_FILE.to_owned()));
    }
    let staging = plugins_dir.join(format!(".staging-{}", manifest.name));
    let _ = std::fs::remove_dir_all(&staging);
    let result = (|| {
        let mut total = 0u64;
        for (path, hash) in &manifest.files {
            let bytes = client.fetch_file(entry, path, MAX_FILE_BYTES)?;
            total += bytes.len() as u64;
            if total > MAX_TOTAL_BYTES {
                return Err(PluginError::Registry(
                    "el plugin es demasiado grande".to_owned(),
                ));
            }
            if sha256_hex(&bytes) != *hash {
                return Err(PluginError::Hash(path.clone()));
            }
            write_file(&staging, path, &bytes)?;
        }
        write_file(&staging, MANIFEST_FILE, &manifest_bytes)?;
        write_file(&staging, SIGNATURE_FILE, signature.as_bytes())?;
        write_file(&staging, SUMS_FILE, &sums_bytes)?;
        Ok(())
    })();
    if let Err(err) = result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(err);
    }
    replace_dir(&staging, &plugins_dir.join(&manifest.name))?;
    Ok(manifest)
}

/// Lo que se exige a un plugin publicado.
fn check_publishable(manifest: &Manifest) -> Result<()> {
    if !crate::manifest::Manifest::supports(manifest, &crate::app_version()) {
        return Err(PluginError::TooNew(
            manifest.name.clone(),
            manifest.min_freekraken.clone().unwrap_or_default(),
        ));
    }
    if !manifest.files.contains_key(MAIN_FILE) {
        return Err(PluginError::Manifest(format!(
            "[files] no incluye {MAIN_FILE}"
        )));
    }
    if manifest.files.len() > MAX_FILES {
        return Err(PluginError::Manifest("demasiados archivos".to_owned()));
    }
    let reserved = [MANIFEST_FILE, SIGNATURE_FILE, SUMS_FILE];
    if manifest
        .files
        .keys()
        .any(|p| reserved.contains(&p.as_str()))
    {
        return Err(PluginError::Manifest(
            "[files] incluye un archivo reservado".to_owned(),
        ));
    }
    Ok(())
}

/// Instala desde una carpeta local (modo de desarrollo): copia los
/// archivos sin exigir firma.
pub fn install_local(source: &Path, plugins_dir: &Path) -> Result<Manifest> {
    let manifest = Manifest::load(source)?;
    if !source.join(MAIN_FILE).is_file() {
        return Err(PluginError::Manifest(format!("falta {MAIN_FILE}")));
    }
    let staging = plugins_dir.join(format!(".staging-{}", manifest.name));
    let _ = std::fs::remove_dir_all(&staging);
    for path in plugin_files(source)? {
        let bytes = std::fs::read(source.join(&path))?;
        write_file(&staging, &path, &bytes)?;
    }
    write_file(
        &staging,
        MANIFEST_FILE,
        &std::fs::read(source.join(MANIFEST_FILE))?,
    )?;
    replace_dir(&staging, &plugins_dir.join(&manifest.name))?;
    Ok(manifest)
}

/// Archivos de un plugin (rutas relativas con `/`), sin los ocultos, el
/// manifiesto, sus firmas ni `sha256.sum`.
pub fn plugin_files(dir: &Path) -> Result<Vec<String>> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                walk(root, &path, out)?;
            } else if kind.is_file() {
                let rel = path
                    .strip_prefix(root)
                    .map_err(|_| PluginError::Manifest(name.clone()))?
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push(rel);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.retain(|p| p != MANIFEST_FILE && p != SUMS_FILE && !p.ends_with(".minisig"));
    out.sort();
    Ok(out)
}

/// Comprueba que los archivos instalados siguen teniendo el hash que firmó
/// el registro (nadie los cambió después).
pub fn verify_installed(dir: &Path, manifest: &Manifest) -> Result<()> {
    for (path, hash) in &manifest.files {
        let bytes = std::fs::read(dir.join(path)).map_err(|_| PluginError::Hash(path.clone()))?;
        if sha256_hex(&bytes) != *hash {
            return Err(PluginError::Hash(path.clone()));
        }
    }
    Ok(())
}

pub fn uninstall(plugins_dir: &Path, name: &str) -> Result<()> {
    if !crate::manifest::is_identifier(name) {
        return Err(PluginError::NotFound(name.to_owned()));
    }
    let dir = plugins_dir.join(name);
    if !dir.is_dir() {
        return Err(PluginError::NotFound(name.to_owned()));
    }
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

fn write_file(root: &Path, relative: &str, bytes: &[u8]) -> Result<()> {
    if !is_safe_relative(relative) {
        return Err(PluginError::Manifest(format!("ruta no válida: {relative}")));
    }
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, bytes)?;
    Ok(())
}

/// Pone `staging` en lugar de `target` con renombres.
fn replace_dir(staging: &Path, target: &Path) -> Result<()> {
    let old: PathBuf = target.with_file_name(format!(
        ".old-{}",
        target.file_name().unwrap_or_default().to_string_lossy()
    ));
    let _ = std::fs::remove_dir_all(&old);
    if target.exists() {
        std::fs::rename(target, &old)?;
    }
    if let Err(err) = std::fs::rename(staging, target) {
        if old.exists() {
            let _ = std::fs::rename(&old, target);
        }
        return Err(err.into());
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

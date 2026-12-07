//! Icono y capturas de los plugins para el gestor.
//!
//! Los de un plugin instalado se leen de su carpeta; los de uno disponible
//! se descargan del registro y se comprueban con el SHA-256 de su manifiesto
//! firmado (una imagen que no coincide no se muestra).

use std::path::Path;
use std::sync::Arc;

use freekraken_plugins::install::sha256_hex;
use freekraken_plugins::manifest::is_safe_relative;
use freekraken_plugins::{IndexEntry, Manifest, RegistryClient};
use gpui::{Image, ImageFormat};

/// Tamaño máximo de cada imagen.
const MAX_IMAGE_BYTES: u64 = 4 * 1024 * 1024;
/// Capturas que se muestran como mucho.
const MAX_SCREENSHOTS: usize = 6;

/// Imágenes de un plugin, ya listas para pintar.
#[derive(Debug, Clone, Default)]
pub(crate) struct PluginImages {
    pub icon: Option<Arc<Image>>,
    pub screenshots: Vec<Arc<Image>>,
}

/// Formato según la extensión; solo los que GPUI pinta sin convertir.
fn image_format(file: &str) -> Option<ImageFormat> {
    let ext = Path::new(file).extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "webp" => ImageFormat::Webp,
        "gif" => ImageFormat::Gif,
        "svg" => ImageFormat::Svg,
        _ => return None,
    })
}

/// Rutas de las imágenes que declara el manifiesto, en orden: el icono
/// primero.
fn image_files(manifest: &Manifest) -> (Option<&str>, Vec<&str>) {
    let usable = |file: &&String| is_safe_relative(file) && image_format(file).is_some();
    let icon = manifest.icon.as_ref().filter(usable).map(String::as_str);
    let screenshots = manifest
        .screenshots
        .iter()
        .filter(usable)
        .take(MAX_SCREENSHOTS)
        .map(String::as_str)
        .collect();
    (icon, screenshots)
}

/// Reúne las imágenes con `read`, que devuelve los bytes de un archivo.
fn collect(manifest: &Manifest, mut read: impl FnMut(&str) -> Option<Vec<u8>>) -> PluginImages {
    let mut load = |file: &str| {
        let bytes = read(file)?;
        Some(Arc::new(Image::from_bytes(image_format(file)?, bytes)))
    };
    let (icon, screenshots) = image_files(manifest);
    PluginImages {
        icon: icon.and_then(&mut load),
        screenshots: screenshots.into_iter().filter_map(load).collect(),
    }
}

/// Imágenes de un plugin instalado, leídas de su carpeta.
pub(crate) fn local_images(dir: &Path, manifest: &Manifest) -> PluginImages {
    collect(manifest, |file| {
        let path = dir.join(file);
        let size = std::fs::metadata(&path).ok()?.len();
        (size <= MAX_IMAGE_BYTES)
            .then(|| std::fs::read(&path).ok())
            .flatten()
    })
}

/// Imágenes de un plugin del registro. Cada archivo tiene que coincidir con
/// el hash del manifiesto firmado.
pub(crate) fn remote_images(
    client: &RegistryClient,
    entry: &IndexEntry,
) -> freekraken_plugins::Result<PluginImages> {
    let (manifest, _, _) = client.fetch_manifest(entry)?;
    Ok(collect(&manifest, |file| {
        let expected = manifest.files.get(file)?;
        let bytes = client.fetch_file(entry, file, MAX_IMAGE_BYTES).ok()?;
        (sha256_hex(&bytes) == *expected).then_some(bytes)
    }))
}

#[cfg(test)]
mod tests {
    use super::{image_format, local_images};

    #[test]
    fn only_paintable_formats_are_used() {
        assert!(image_format("icon.png").is_some());
        assert!(image_format("shots/a.JPG").is_some());
        assert!(image_format("icon.avif").is_none());
        assert!(image_format("icon").is_none());
    }

    #[test]
    fn local_images_skip_missing_and_unsafe_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("icon.png"), b"png").unwrap();
        std::fs::write(dir.path().join("a.png"), b"a").unwrap();
        let mut manifest = freekraken_plugins::Manifest::parse(
            "name = \"demo\"\nversion = \"1.0.0\"\nauthor = \"a\"\ndescription = \"d\"\n\
             languages = [\"en\"]\n",
        )
        .unwrap();
        manifest.icon = Some("icon.png".to_owned());
        manifest.screenshots = vec![
            "a.png".to_owned(),
            "missing.png".to_owned(),
            "../outside.png".to_owned(),
        ];
        let images = local_images(dir.path(), &manifest);
        assert!(images.icon.is_some());
        assert_eq!(images.screenshots.len(), 1);
    }
}

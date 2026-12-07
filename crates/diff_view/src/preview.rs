//! Previsualización de binarios: detección de imágenes y tamaños legibles.

use std::path::Path;

use gpui::{Image, ImageFormat};

use crate::pixels;

/// Tamaño máximo de una imagen que se previsualiza.
pub(crate) const MAX_IMAGE_BYTES: u64 = 32 * 1024 * 1024;

/// Formato de imagen según la extensión, si la vista sabe pintarlo.
pub(crate) fn image_format(path: &Path) -> Option<ImageFormat> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "webp" => ImageFormat::Webp,
        "gif" => ImageFormat::Gif,
        "svg" => ImageFormat::Svg,
        "bmp" => ImageFormat::Bmp,
        "tif" | "tiff" => ImageFormat::Tiff,
        "ico" => ImageFormat::Ico,
        _ => return None,
    })
}

/// ¿Se puede previsualizar `path` como imagen (con GPUI o convirtiéndola)?
pub(crate) fn is_image(path: &Path) -> bool {
    image_format(path).is_some() || extension(path).is_some_and(|e| pixels::is_extra_format(&e))
}

/// Imagen lista para pintar: tal cual si GPUI conoce el formato; si no
/// (AVIF), convertida a PNG.
pub(crate) fn image_from_bytes(path: &Path, bytes: Vec<u8>) -> Option<Image> {
    if let Some(format) = image_format(path) {
        return Some(Image::from_bytes(format, bytes));
    }
    let png = pixels::convert_extra(&extension(path)?, &bytes)?;
    Some(Image::from_bytes(ImageFormat::Png, png))
}

fn extension(path: &Path) -> Option<String> {
    Some(path.extension()?.to_str()?.to_ascii_lowercase())
}

/// Tamaño en bytes con la unidad binaria más cómoda (`512 B`, `1.5 KiB`).
pub(crate) fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    #[allow(clippy::cast_precision_loss, reason = "solo se muestra con un decimal")]
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn detects_images_by_extension() {
        assert_eq!(
            image_format(Path::new("a/logo.PNG")),
            Some(ImageFormat::Png)
        );
        assert_eq!(
            image_format(Path::new("foto.jpeg")),
            Some(ImageFormat::Jpeg)
        );
        assert_eq!(image_format(Path::new("datos.bin")), None);
        assert_eq!(image_format(Path::new("sin_extension")), None);
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1536), "1.5 KiB");
        assert_eq!(format_size(9 * 1024 * 1024), "9.0 MiB");
    }
}

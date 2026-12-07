//! Píxeles de las imágenes del diff (DIFF-08): el modo «diferencia» y los
//! formatos que GPUI no pinta por sí mismo (AVIF).
//!
//! Todo es puro y se prueba sin ventana: se decodifica con el crate `image`
//! (los SVG se rasterizan con `resvg`), se compara píxel a píxel y el
//! resultado se vuelve a codificar en PNG para mostrarlo como cualquier otra
//! imagen.

use std::io::Cursor;

use gpui::ImageFormat;
use image::{ImageBuffer, Rgba, RgbaImage};

/// Lado máximo de un SVG rasterizado para compararlo.
const MAX_SVG_SIDE: f32 = 2048.0;
/// Diferencia por canal por debajo de la cual dos píxeles se consideran
/// iguales (ruido de compresión).
const THRESHOLD: u8 = 8;
/// Color de los píxeles que cambian.
const CHANGED: Rgba<u8> = Rgba([255, 0, 170, 255]);

/// Resultado del modo diferencia.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Difference {
    /// PNG con la imagen nueva atenuada y los píxeles distintos resaltados.
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Píxeles distintos (incluidos los que solo existen en un lado).
    pub changed: u64,
    pub total: u64,
}

impl Difference {
    /// Porcentaje de píxeles distintos, con un decimal.
    pub(crate) fn percent(&self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        #[allow(clippy::cast_precision_loss, reason = "solo se muestra con un decimal")]
        let percent = self.changed as f64 * 100.0 / self.total as f64;
        (percent * 10.0).round() / 10.0
    }
}

/// Decodifica una imagen que GPUI sabe pintar (o un SVG, rasterizado).
pub(crate) fn decode(format: ImageFormat, bytes: &[u8]) -> Option<RgbaImage> {
    let format = match format {
        ImageFormat::Svg => return rasterize_svg(bytes),
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Webp => image::ImageFormat::WebP,
        ImageFormat::Gif => image::ImageFormat::Gif,
        ImageFormat::Bmp => image::ImageFormat::Bmp,
        ImageFormat::Tiff => image::ImageFormat::Tiff,
        ImageFormat::Ico => image::ImageFormat::Ico,
        ImageFormat::Pnm => return None,
    };
    image::load_from_memory_with_format(bytes, format)
        .ok()
        .map(|i| i.to_rgba8())
}

/// Rasteriza un SVG a lo sumo de [`MAX_SVG_SIDE`] de lado. El texto no se
/// pinta: no se cargan las fuentes del sistema para esto.
fn rasterize_svg(bytes: &[u8]) -> Option<RgbaImage> {
    use resvg::{tiny_skia, usvg};

    let tree = usvg::Tree::from_data(bytes, &usvg::Options::default()).ok()?;
    let size = tree.size();
    let scale = (MAX_SVG_SIDE / size.width().max(size.height())).min(1.0);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "tamaño acotado por MAX_SVG_SIDE"
    )]
    let (width, height) = (
        (size.width() * scale).ceil().max(1.0) as u32,
        (size.height() * scale).ceil().max(1.0) as u32,
    );
    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    // tiny-skia guarda el color premultiplicado por el alfa.
    let data = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    RgbaImage::from_raw(width, height, data)
}

/// Compara dos imágenes alineadas arriba a la izquierda. Los píxeles iguales
/// quedan en gris tenue (de la imagen nueva) y los distintos, en magenta.
pub(crate) fn difference(old: &RgbaImage, new: &RgbaImage) -> Difference {
    let width = old.width().max(new.width());
    let height = old.height().max(new.height());
    let mut out: RgbaImage = ImageBuffer::new(width, height);
    let mut changed = 0u64;
    for (x, y, pixel) in out.enumerate_pixels_mut() {
        let a = old.get_pixel_checked(x, y);
        let b = new.get_pixel_checked(x, y);
        let same = match (a, b) {
            (Some(a), Some(b)) => same_pixel(*a, *b),
            (None, None) => true,
            _ => false,
        };
        *pixel = if same {
            dimmed(b.or(a).copied().unwrap_or(Rgba([0, 0, 0, 0])))
        } else {
            changed += 1;
            CHANGED
        };
    }
    Difference {
        png: encode_png(&out),
        width,
        height,
        changed,
        total: u64::from(width) * u64::from(height),
    }
}

/// Iguales salvo ruido; dos píxeles transparentes son iguales sea cual sea
/// su color.
fn same_pixel(old: Rgba<u8>, new: Rgba<u8>) -> bool {
    if old.0[3] == 0 && new.0[3] == 0 {
        return true;
    }
    old.0
        .iter()
        .zip(new.0)
        .all(|(x, y)| x.abs_diff(y) <= THRESHOLD)
}

/// Gris claro y semitransparente: da contexto sin competir con lo cambiado.
fn dimmed(pixel: Rgba<u8>) -> Rgba<u8> {
    let [red, green, blue, alpha] = pixel.0;
    let luma = (u16::from(red) * 3 + u16::from(green) * 6 + u16::from(blue)) / 10;
    #[allow(clippy::cast_possible_truncation, reason = "luma ≤ 255")]
    let luma = luma as u8;
    Rgba([luma, luma, luma, alpha / 3])
}

/// PNG de una imagen RGBA.
pub(crate) fn encode_png(image: &RgbaImage) -> Vec<u8> {
    let mut bytes = Vec::new();
    // Escribir en memoria un PNG de un búfer válido no falla.
    let _ = image.write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png);
    bytes
}

/// Tipos de archivo que no pinta GPUI pero sí se decodifican aquí.
pub(crate) fn is_extra_format(ext: &str) -> bool {
    cfg!(feature = "avif") && ext.eq_ignore_ascii_case("avif")
}

/// PNG equivalente a una imagen en un formato extra (AVIF), para pintarla.
pub(crate) fn convert_extra(ext: &str, bytes: &[u8]) -> Option<Vec<u8>> {
    if !is_extra_format(ext) {
        return None;
    }
    decode_avif(bytes).map(|i| encode_png(&i))
}

#[cfg(feature = "avif")]
fn decode_avif(bytes: &[u8]) -> Option<RgbaImage> {
    image::load_from_memory_with_format(bytes, image::ImageFormat::Avif)
        .ok()
        .map(|i| i.to_rgba8())
}

#[cfg(not(feature = "avif"))]
fn decode_avif(_: &[u8]) -> Option<RgbaImage> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn solid(width: u32, height: u32, color: [u8; 4]) -> RgbaImage {
        ImageBuffer::from_pixel(width, height, Rgba(color))
    }

    #[test]
    fn identical_images_have_no_changes() {
        let a = solid(4, 3, [10, 20, 30, 255]);
        let d = difference(&a, &a);
        assert_eq!((d.width, d.height, d.changed, d.total), (4, 3, 0, 12));
        assert!(d.percent().abs() < f64::EPSILON);
        let decoded = decode(ImageFormat::Png, &d.png).unwrap();
        assert_eq!(decoded.dimensions(), (4, 3));
        assert_ne!(*decoded.get_pixel(0, 0), CHANGED);
    }

    #[test]
    fn changed_pixels_and_sizes_count() {
        let old = solid(2, 2, [0, 0, 0, 255]);
        let mut new = solid(3, 2, [0, 0, 0, 255]);
        new.put_pixel(0, 0, Rgba([255, 255, 255, 255]));
        // Ruido por debajo del umbral: igual.
        new.put_pixel(1, 1, Rgba([4, 4, 4, 255]));
        let d = difference(&old, &new);
        // Un píxel cambiado y la columna nueva (2 píxeles).
        assert_eq!((d.width, d.height, d.changed, d.total), (3, 2, 3, 6));
        assert!((d.percent() - 50.0).abs() < f64::EPSILON);
        let decoded = decode(ImageFormat::Png, &d.png).unwrap();
        assert_eq!(*decoded.get_pixel(0, 0), CHANGED);
        assert_eq!(*decoded.get_pixel(2, 0), CHANGED);
        assert_ne!(*decoded.get_pixel(1, 1), CHANGED);
    }

    #[test]
    fn transparent_pixels_compare_equal() {
        assert!(same_pixel(Rgba([1, 2, 3, 0]), Rgba([200, 100, 0, 0])));
        assert!(!same_pixel(Rgba([0, 0, 0, 255]), Rgba([0, 0, 0, 0])));
    }

    #[test]
    fn svg_is_rasterized() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="4"><rect width="4" height="4" fill="red"/></svg>"#;
        let image = decode(ImageFormat::Svg, svg).unwrap();
        assert_eq!(image.dimensions(), (8, 4));
        assert_eq!(*image.get_pixel(1, 1), Rgba([255, 0, 0, 255]));
        assert_eq!(image.get_pixel(6, 1).0[3], 0);
        assert!(decode(ImageFormat::Svg, b"no es svg").is_none());
        assert!(decode(ImageFormat::Png, b"no es png").is_none());
    }

    #[cfg(feature = "avif")]
    #[test]
    fn avif_is_converted_to_png() {
        // 16×16 rojo (200, 40, 40), codificado con `avifenc`.
        let avif = include_bytes!("../tests/fixtures/red-16.avif");
        let png = convert_extra("AVIF", avif).unwrap();
        let decoded = decode(ImageFormat::Png, &png).unwrap();
        assert_eq!(decoded.dimensions(), (16, 16));
        let p = decoded.get_pixel(8, 8).0;
        assert!(p[0] > 150 && p[1] < 90, "color conservado: {p:?}");
    }

    #[test]
    fn avif_needs_the_feature() {
        assert_eq!(is_extra_format("avif"), cfg!(feature = "avif"));
        assert!(!is_extra_format("png"));
        assert_eq!(convert_extra("png", b""), None);
    }
}

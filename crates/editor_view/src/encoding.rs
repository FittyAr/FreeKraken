//! Leer y escribir archivos respetando su codificación y su BOM.

use encoding_rs::{Encoding, UTF_8};

/// Texto decodificado y cómo volver a escribirlo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    pub text: String,
    pub encoding: &'static Encoding,
    /// El archivo empezaba con BOM.
    pub bom: bool,
    /// Tenía bytes que no se pudieron leer (se sustituyeron).
    pub lossy: bool,
}

/// Decodifica `bytes`: BOM si lo hay, UTF-8 si es válido y, si no, la
/// codificación más probable.
pub fn decode(bytes: &[u8]) -> Decoded {
    if let Some((encoding, len)) = Encoding::for_bom(bytes) {
        let (text, lossy) = encoding.decode_without_bom_handling(&bytes[len..]);
        return Decoded {
            text: text.into_owned(),
            encoding,
            bom: true,
            lossy,
        };
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Decoded {
            text: text.to_owned(),
            encoding: UTF_8,
            bom: false,
            lossy: false,
        };
    }
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    let encoding = detector.guess(None, chardetng::Utf8Detection::Allow);
    let (text, lossy) = encoding.decode_without_bom_handling(bytes);
    Decoded {
        text: text.into_owned(),
        encoding,
        bom: false,
        lossy,
    }
}

/// Codifica `text` como estaba el archivo. UTF-16 no tiene codificador en
/// `encoding_rs`: se escribe a mano.
pub fn encode(text: &str, encoding: &'static Encoding, bom: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() + 3);
    if encoding == encoding_rs::UTF_16LE || encoding == encoding_rs::UTF_16BE {
        let little = encoding == encoding_rs::UTF_16LE;
        if bom {
            out.extend_from_slice(if little { &[0xFF, 0xFE] } else { &[0xFE, 0xFF] });
        }
        for unit in text.encode_utf16() {
            out.extend_from_slice(&if little {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            });
        }
        return out;
    }
    if bom && encoding == UTF_8 {
        out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    let (bytes, _, _) = encoding.encode(text);
    out.extend_from_slice(&bytes);
    out
}

/// Nombre de un lenguaje de resaltado para la extensión de un archivo.
pub fn language_for(path: &std::path::Path) -> String {
    let ext = path
        .extension()
        .map_or_default(|e| e.to_string_lossy().to_lowercase());
    let name = match ext.as_str() {
        "rs" => "rust",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "py" => "python",
        "rb" => "ruby",
        "md" | "markdown" => "markdown",
        "yml" | "yaml" => "yaml",
        "sh" | "bash" | "zsh" => "bash",
        "h" | "c" => "c",
        "hpp" | "hh" | "cc" | "cpp" | "cxx" => "cpp",
        "cs" => "csharp",
        "kt" | "kts" => "kotlin",
        "ex" | "exs" => "elixir",
        "htm" | "html" => "html",
        other => other,
    };
    name.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn utf8_round_trips_with_and_without_bom() {
        let plain = decode("añade ñ".as_bytes());
        assert_eq!((plain.encoding, plain.bom), (UTF_8, false));
        assert_eq!(
            encode(&plain.text, plain.encoding, plain.bom),
            "añade ñ".as_bytes()
        );

        let mut with_bom = vec![0xEF, 0xBB, 0xBF];
        with_bom.extend_from_slice("hola".as_bytes());
        let decoded = decode(&with_bom);
        assert_eq!((decoded.text.as_str(), decoded.bom), ("hola", true));
        assert_eq!(
            encode(&decoded.text, decoded.encoding, decoded.bom),
            with_bom
        );
    }

    #[test]
    fn utf16_with_bom_round_trips() {
        let bytes = [0xFF, 0xFE, b'h', 0, b'i', 0];
        let decoded = decode(&bytes);
        assert_eq!(decoded.encoding, encoding_rs::UTF_16LE);
        assert_eq!(decoded.text, "hi");
        assert_eq!(encode(&decoded.text, decoded.encoding, decoded.bom), bytes);
    }

    #[test]
    fn legacy_text_is_detected_and_kept() {
        // «canción» en Windows-1252.
        let bytes = b"La canci\xf3n del verano y la ma\xf1ana";
        let decoded = decode(bytes);
        assert!(decoded.text.contains("canción"));
        assert!(!decoded.lossy);
        assert_eq!(encode(&decoded.text, decoded.encoding, decoded.bom), bytes);
    }

    #[test]
    fn languages_come_from_the_extension() {
        assert_eq!(language_for("a/b.rs".as_ref()), "rust");
        assert_eq!(language_for("x.YML".as_ref()), "yaml");
        assert_eq!(language_for("Makefile".as_ref()), "");
        assert_eq!(language_for("a.go".as_ref()), "go");
    }
}

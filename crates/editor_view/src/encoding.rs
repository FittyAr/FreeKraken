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

/// Una codificación que se puede elegir a mano, con o sin BOM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodingChoice {
    pub encoding: &'static Encoding,
    pub bom: bool,
}

impl EncodingChoice {
    /// Nombre visible (`UTF-8 BOM`, `windows-1252`…).
    pub fn label(self) -> String {
        if self.bom {
            format!("{} BOM", self.encoding.name())
        } else {
            self.encoding.name().to_owned()
        }
    }
}

/// Codificaciones del menú del editor: las Unicode y las heredadas más
/// comunes de cada región.
pub fn choices() -> Vec<EncodingChoice> {
    let plain = |encoding| EncodingChoice {
        encoding,
        bom: false,
    };
    let with_bom = |encoding| EncodingChoice {
        encoding,
        bom: true,
    };
    vec![
        plain(UTF_8),
        with_bom(UTF_8),
        with_bom(encoding_rs::UTF_16LE),
        with_bom(encoding_rs::UTF_16BE),
        plain(encoding_rs::WINDOWS_1252),
        plain(encoding_rs::ISO_8859_15),
        plain(encoding_rs::WINDOWS_1250),
        plain(encoding_rs::ISO_8859_2),
        plain(encoding_rs::WINDOWS_1251),
        plain(encoding_rs::KOI8_R),
        plain(encoding_rs::WINDOWS_1253),
        plain(encoding_rs::WINDOWS_1254),
        plain(encoding_rs::WINDOWS_1255),
        plain(encoding_rs::WINDOWS_1256),
        plain(encoding_rs::WINDOWS_1257),
        plain(encoding_rs::WINDOWS_874),
        plain(encoding_rs::SHIFT_JIS),
        plain(encoding_rs::EUC_JP),
        plain(encoding_rs::GBK),
        plain(encoding_rs::GB18030),
        plain(encoding_rs::BIG5),
        plain(encoding_rs::EUC_KR),
    ]
}

/// Decodifica `bytes` con la codificación elegida por el usuario. Si el
/// archivo empieza con el BOM de esa codificación, se quita y se conserva.
pub fn decode_as(bytes: &[u8], encoding: &'static Encoding) -> Decoded {
    let (body, bom) = match Encoding::for_bom(bytes) {
        Some((found, len)) if found == encoding => (&bytes[len..], true),
        _ => (bytes, false),
    };
    let (text, lossy) = encoding.decode_without_bom_handling(body);
    Decoded {
        text: text.into_owned(),
        encoding,
        bom,
        lossy,
    }
}

/// El texto tiene caracteres que la codificación no puede representar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unmappable {
    /// El primero de ellos.
    pub first: char,
}

/// Como [`encode`], pero falla si algún carácter no cabe en la codificación
/// en vez de sustituirlo (`encoding_rs` lo cambiaría por `&#…;`).
pub fn try_encode(
    text: &str,
    encoding: &'static Encoding,
    bom: bool,
) -> Result<Vec<u8>, Unmappable> {
    let unicode = [
        UTF_8,
        encoding_rs::UTF_16LE,
        encoding_rs::UTF_16BE,
        encoding_rs::GB18030,
    ];
    if !unicode.contains(&encoding) {
        let (_, _, had_errors) = encoding.encode(text);
        if had_errors {
            let mut buf = [0u8; 4];
            let first = text
                .chars()
                .find(|c| encoding.encode(c.encode_utf8(&mut buf)).2)
                .unwrap_or(char::REPLACEMENT_CHARACTER);
            return Err(Unmappable { first });
        }
    }
    Ok(encode(text, encoding, bom))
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
    fn a_chosen_encoding_reads_the_file_again() {
        // Bytes válidos en UTF-8 que en realidad eran Windows-1252.
        let bytes = b"caf\xc3\xa9";
        assert_eq!(decode(bytes).text, "café");
        let latin = decode_as(bytes, encoding_rs::WINDOWS_1252);
        assert_eq!(latin.text, "cafÃ©");
        assert!(!latin.bom);

        // El BOM de la codificación elegida se reconoce y se conserva.
        let utf16 = [0xFE, 0xFF, 0, b'o', 0, b'k'];
        let decoded = decode_as(&utf16, encoding_rs::UTF_16BE);
        assert_eq!((decoded.text.as_str(), decoded.bom), ("ok", true));
        // Con otra codificación el BOM es parte del texto.
        assert!(!decode_as(&utf16, encoding_rs::WINDOWS_1252).bom);
    }

    #[test]
    fn saving_in_another_encoding_never_drops_characters() {
        assert_eq!(
            try_encode("mañana", encoding_rs::WINDOWS_1252, false).unwrap(),
            b"ma\xf1ana"
        );
        assert_eq!(
            try_encode("ok ✓ ñ", encoding_rs::WINDOWS_1252, false),
            Err(Unmappable { first: '✓' })
        );
        assert_eq!(
            try_encode("ñ", encoding_rs::UTF_16LE, true).unwrap(),
            [0xFF, 0xFE, 0xF1, 0x00]
        );
        assert_eq!(
            try_encode("✓", UTF_8, true).unwrap(),
            [0xEF, 0xBB, 0xBF, 0xE2, 0x9C, 0x93]
        );
    }

    #[test]
    fn the_menu_lists_unicode_first_without_duplicates() {
        let all = choices();
        assert_eq!(all[0].label(), "UTF-8");
        assert_eq!(all[1].label(), "UTF-8 BOM");
        let mut labels: Vec<_> = all.iter().map(|c| c.label()).collect();
        labels.sort();
        labels.dedup();
        assert_eq!(labels.len(), all.len());
    }

    #[test]
    fn languages_come_from_the_extension() {
        assert_eq!(language_for("a/b.rs".as_ref()), "rust");
        assert_eq!(language_for("x.YML".as_ref()), "yaml");
        assert_eq!(language_for("Makefile".as_ref()), "");
        assert_eq!(language_for("a.go".as_ref()), "go");
    }
}

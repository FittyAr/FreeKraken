//! Texto de los dos lados de un diff. Un archivo que no es UTF-8 válido
//! (ANSI de Windows, Latin-1, `Shift_JIS`…) se decodifica con la codificación
//! más probable en lugar de llenarse de caracteres de sustitución, y los
//! parches de líneas se vuelven a escribir en esa codificación para que
//! `git apply` encuentre los bytes del archivo.

use encoding_rs::{Encoding, UTF_8};

/// Los dos lados decodificados y la codificación heredada que se usó, si
/// alguno no era UTF-8.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedSides {
    pub old: String,
    pub new: String,
    /// `None` si ambos lados eran UTF-8.
    pub encoding: Option<&'static Encoding>,
    /// Todas las líneas de ambos lados terminan en `\r\n` (y hay alguna).
    pub crlf: bool,
}

/// Decodifica `old` y `new`. Un lado que es UTF-8 válido se deja tal cual;
/// el otro (o ambos) se lee con la codificación que el detector considera
/// más probable mirando los dos lados juntos.
pub fn decode_sides(old: &[u8], new: &[u8]) -> DecodedSides {
    let old_utf8 = std::str::from_utf8(old).ok();
    let new_utf8 = std::str::from_utf8(new).ok();
    let crlf = uses_crlf(old) && uses_crlf(new) && (old.contains(&b'\n') || new.contains(&b'\n'));
    if let (Some(old), Some(new)) = (old_utf8, new_utf8) {
        return DecodedSides {
            old: old.to_owned(),
            new: new.to_owned(),
            encoding: None,
            crlf,
        };
    }
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    detector.feed(old, false);
    detector.feed(new, true);
    let guess = detector.guess(None, chardetng::Utf8Detection::Deny);
    let decode = |bytes: &[u8], utf8: Option<&str>| match utf8 {
        Some(text) => text.to_owned(),
        None => guess.decode_without_bom_handling(bytes).0.into_owned(),
    };
    DecodedSides {
        old: decode(old, old_utf8),
        new: decode(new, new_utf8),
        encoding: (guess != UTF_8).then_some(guess),
        crlf,
    }
}

/// Cada `\n` de `bytes` va precedido de `\r` (vale para UTF-8 y para las
/// codificaciones de un byte o compatibles con ASCII).
fn uses_crlf(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .enumerate()
        .all(|(ix, b)| *b != b'\n' || (ix > 0 && bytes[ix - 1] == b'\r'))
}

/// Bytes de `text` en `encoding` (UTF-8 si es `None`).
pub(crate) fn encode(text: &str, encoding: Option<&'static Encoding>) -> Vec<u8> {
    match encoding {
        Some(encoding) => encoding.encode(text).0.into_owned(),
        None => text.as_bytes().to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_sides_stay_untouched() {
        let sides = decode_sides("año\n".as_bytes(), "años\n".as_bytes());
        assert_eq!(sides.old, "año\n");
        assert_eq!(sides.new, "años\n");
        assert_eq!(sides.encoding, None);
        assert!(!sides.crlf);
    }

    #[test]
    fn crlf_needs_every_line_of_both_sides() {
        assert!(decode_sides(b"a\r\nb\r\n", b"a\r\nc").crlf);
        assert!(!decode_sides(b"a\r\nb\n", b"a\r\n").crlf);
        assert!(!decode_sides(b"", b"sin fin de linea").crlf);
    }

    #[test]
    fn windows_1252_is_detected_and_round_trips() {
        let old = b"Descripci\xf3n del a\xf1o\r\n";
        let new = b"Descripci\xf3n de los a\xf1os \x80\r\n";
        let sides = decode_sides(old, new);
        assert_eq!(sides.old, "Descripción del año\r\n");
        assert_eq!(sides.new, "Descripción de los años €\r\n");
        let encoding = sides.encoding.unwrap();
        assert_eq!(encoding.name(), "windows-1252");
        assert_eq!(encode(&sides.new, Some(encoding)), new);
    }

    #[test]
    fn a_utf8_side_is_kept_when_the_other_is_legacy() {
        let sides = decode_sides(b"plain ascii\n", b"m\xe9t\xe9o d\xe9j\xe0 l\xe0\n");
        assert_eq!(sides.old, "plain ascii\n");
        assert_eq!(sides.new, "météo déjà là\n");
        assert!(sides.encoding.is_some());
    }
}

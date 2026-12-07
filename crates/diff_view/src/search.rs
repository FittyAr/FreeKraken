//! Búsqueda dentro del diff (DIFF-07): coincidencias por línea, sin
//! distinguir mayúsculas.

use std::ops::Range;

/// Una coincidencia: la línea (`P`, su posición en el diff) y el rango de
/// bytes dentro de su texto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Match<P> {
    pub line: P,
    pub span: Range<usize>,
}

/// Coincidencias de `query` en `lines`, en orden y sin solaparse. Compara
/// carácter a carácter en minúsculas, así que los rangos siempre caen en
/// límites de carácter del texto original.
pub(crate) fn find<'a, P>(
    lines: impl IntoIterator<Item = (P, &'a str)>,
    query: &str,
) -> Vec<Match<P>>
where
    P: Clone,
{
    let needle: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (line, text) in lines {
        let mut start = 0;
        while start < text.len() {
            match match_at(&text[start..], &needle) {
                Some(len) => {
                    out.push(Match {
                        line: line.clone(),
                        span: start..start + len,
                    });
                    start += len;
                }
                None => {
                    start += text[start..].chars().next().map_or(1, char::len_utf8);
                }
            }
        }
    }
    out
}

/// Bytes de `text` que coinciden con `needle` desde el principio.
fn match_at(text: &str, needle: &[char]) -> Option<usize> {
    let mut lowered = Vec::with_capacity(needle.len());
    for (ix, ch) in text.char_indices() {
        lowered.extend(ch.to_lowercase());
        if lowered.len() >= needle.len() {
            return (lowered == needle).then_some(ix + ch.len_utf8());
        }
        if !needle.starts_with(&lowered) {
            return None;
        }
    }
    None
}

/// Índice de la coincidencia a la que se salta: la siguiente (`1`), la
/// anterior (`-1`) o la primera (`0`), dando la vuelta en los extremos.
pub(crate) fn step(current: Option<usize>, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match (current, delta) {
        (None, d) if d < 0 => len - 1,
        (None, _) | (Some(_), 0) => 0,
        (Some(i), d) if d < 0 => (i + len - 1) % len,
        (Some(i), _) => (i + 1) % len,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn spans(lines: &[&str], query: &str) -> Vec<(usize, Range<usize>)> {
        find(lines.iter().copied().enumerate(), query)
            .into_iter()
            .map(|m| (m.line, m.span))
            .collect()
    }

    #[test]
    fn finds_every_match_ignoring_case() {
        assert_eq!(
            spans(&["fn Main() { main(); }", "sin nada", "MAIN"], "main"),
            [(0, 3..7), (0, 12..16), (2, 0..4)]
        );
        assert_eq!(spans(&["aaaa"], "aa"), [(0, 0..2), (0, 2..4)]);
        assert!(spans(&["algo"], "").is_empty());
        assert!(spans(&["algo"], "otro").is_empty());
    }

    #[test]
    fn ranges_respect_multibyte_characters() {
        let lines = ["año, AÑO y Ñandú"];
        let found = spans(&lines, "ñ");
        assert_eq!(found.len(), 3);
        for (_, span) in &found {
            assert_eq!(lines[0][span.clone()].to_lowercase(), "ñ");
        }
        // Una mayúscula que en minúscula ocupa otro número de bytes.
        assert_eq!(spans(&["İx"], "i̇x"), [(0, 0..3)]);
    }

    #[test]
    fn steps_wrap_around() {
        assert_eq!(step(None, 0, 1), None);
        assert_eq!(step(None, 3, 0), Some(0));
        assert_eq!(step(None, 3, -1), Some(2));
        assert_eq!(step(Some(2), 3, 1), Some(0));
        assert_eq!(step(Some(0), 3, -1), Some(2));
        assert_eq!(step(Some(1), 3, 0), Some(0));
    }
}

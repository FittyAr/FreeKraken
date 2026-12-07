//! Texto de la terminal para el lector de pantalla.
//!
//! Cada línea visible se expone como un nodo `TextRun` hijo del nodo
//! `Terminal`, de modo que el lector puede recorrerla línea a línea, palabra a
//! palabra o carácter a carácter, y el cursor de la terminal se publica como
//! la posición del cursor de texto. Solo se expone lo que hay en pantalla: el
//! historial se lee desplazándolo, igual que se ve.

use gpui::A11ySubtreeBuilder;
use gpui::accesskit::{Node, Role, TextPosition, TextSelection};

/// Una línea preparada para el árbol de accesibilidad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    /// Texto sin los espacios de relleno del final; termina en `\n` salvo la
    /// última, para que cada línea sea un párrafo propio.
    pub text: String,
    /// Bytes UTF-8 de cada carácter, como pide AccessKit.
    pub lengths: Vec<u8>,
    /// Índices de carácter donde empieza cada palabra, si caben en `u8`.
    pub word_starts: Option<Vec<u8>>,
}

/// Prepara las filas visibles: quita el relleno del final de cada línea y las
/// líneas vacías finales, salvo la del cursor. Devuelve también el cursor
/// como `(línea, carácter)` dentro del resultado.
pub(crate) fn lines(
    rows: &[&str],
    cursor: Option<(usize, usize)>,
) -> (Vec<Line>, Option<(usize, usize)>) {
    let last_text = rows.iter().rposition(|r| !r.trim_end().is_empty());
    let keep = match (last_text, cursor) {
        (Some(text), Some((row, _))) => text.max(row) + 1,
        (Some(text), None) => text + 1,
        (None, Some((row, _))) => row + 1,
        (None, None) => 0,
    }
    .min(rows.len());
    let mut out = Vec::with_capacity(keep);
    for (ix, row) in rows[..keep].iter().enumerate() {
        let mut text = row.trim_end().to_owned();
        if ix + 1 < keep {
            text.push('\n');
        }
        let lengths = text
            .chars()
            .map(|c| u8::try_from(c.len_utf8()).unwrap_or(4))
            .collect();
        let word_starts = word_starts(&text);
        out.push(Line {
            text,
            lengths,
            word_starts,
        });
    }
    let cursor = cursor.filter(|(row, _)| *row < keep).map(|(row, column)| {
        let line = &out[row];
        // El cursor puede estar en el relleno: se ancla al final del texto.
        let visible = line.lengths.len() - usize::from(line.text.ends_with('\n'));
        (row, column.min(visible))
    });
    (out, cursor)
}

/// Índices de los caracteres que empiezan palabra. `None` si la línea es tan
/// larga que no caben en `u8` (AccessKit los limita así); el lector usa
/// entonces sus propias reglas.
fn word_starts(text: &str) -> Option<Vec<u8>> {
    let mut starts = Vec::new();
    let mut previous_space = true;
    for (ix, c) in text.chars().enumerate() {
        let space = c.is_whitespace();
        if previous_space && !space {
            starts.push(u8::try_from(ix).ok()?);
        }
        previous_space = space;
    }
    Some(starts)
}

/// Añade las líneas como hijos sintéticos del nodo de la terminal.
pub(crate) fn build(
    builder: &mut A11ySubtreeBuilder,
    lines: &[Line],
    cursor: Option<(usize, usize)>,
) {
    let mut ids = Vec::with_capacity(lines.len());
    for (ix, line) in lines.iter().enumerate() {
        let id = builder.synthetic_node_id(ix as u64);
        builder.push_child(id, node(line));
        ids.push(id);
    }
    if let Some((row, column)) = cursor
        && let Some(&node) = ids.get(row)
    {
        let caret = TextPosition {
            node,
            character_index: column,
        };
        builder.parent_node().set_text_selection(TextSelection {
            anchor: caret,
            focus: caret,
        });
    }
}

fn node(line: &Line) -> Node {
    let mut node = Node::new(Role::TextRun);
    node.set_value(line.text.clone());
    node.set_character_lengths(line.lengths.clone());
    if let Some(starts) = &line.word_starts {
        node.set_word_starts(starts.clone());
    }
    node
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn texts(lines: &[Line]) -> Vec<&str> {
        lines.iter().map(|l| l.text.as_str()).collect()
    }

    #[test]
    fn padding_and_trailing_blank_lines_are_dropped() {
        let rows = ["$ git status   ", "En la rama main ", "$ ", "   ", ""];
        let (out, cursor) = lines(&rows, Some((2, 2)));
        assert_eq!(texts(&out), ["$ git status\n", "En la rama main\n", "$"]);
        // El cursor tras «$ » cae en el relleno: se ancla al final.
        assert_eq!(cursor, Some((2, 1)));
    }

    #[test]
    fn the_cursor_line_is_kept_even_if_empty() {
        let rows = ["hola", "", "", ""];
        let (out, cursor) = lines(&rows, Some((2, 0)));
        assert_eq!(texts(&out), ["hola\n", "\n", ""]);
        assert_eq!(cursor, Some((2, 0)));
        let (out, cursor) = lines(&["", ""], None);
        assert!(out.is_empty());
        assert_eq!(cursor, None);
    }

    #[test]
    fn lengths_and_words_follow_the_characters() {
        let (out, _) = lines(&["añade «ñ»  ok"], None);
        let line = &out[0];
        assert_eq!(line.lengths.len(), line.text.chars().count());
        assert_eq!(
            line.lengths.iter().map(|&n| usize::from(n)).sum::<usize>(),
            line.text.len()
        );
        assert_eq!(line.word_starts.as_deref(), Some(&[0u8, 6, 11][..]));
        let long = "x ".repeat(200);
        let (out, _) = lines(&[long.as_str()], None);
        assert_eq!(out[0].word_starts, None);
    }
}

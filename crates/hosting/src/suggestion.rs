//! Sugerencias de código de las revisiones (PR-03): bloques
//! ```` ```suggestion ```` en un comentario sobre unas líneas, que proponen
//! el texto que debería ir en su lugar.

use crate::ReviewComment;

/// Sugerencia lista para aplicar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub path: String,
    /// Primera y última línea que se reemplazan (1 en adelante, inclusive).
    pub start: u64,
    pub end: u64,
    /// Texto nuevo, sin el salto de línea final.
    pub replacement: String,
    pub author: String,
}

/// Sugerencias de un comentario de revisión. Un comentario obsoleto (sin
/// línea) no tiene ninguna. En GitLab `suggestion:-A+B` amplía el rango A
/// líneas hacia arriba y B hacia abajo.
pub fn suggestions(comment: &ReviewComment) -> Vec<Suggestion> {
    let Some(line) = comment.line else {
        return Vec::new();
    };
    let first = comment.start_line.unwrap_or(line).min(line);
    let mut out = Vec::new();
    let mut lines = comment.body.lines();
    while let Some(open) = lines.next() {
        let fence = open.trim_start();
        let Some(info) = fence
            .strip_prefix("```suggestion")
            .or_else(|| fence.strip_prefix("~~~suggestion"))
        else {
            continue;
        };
        let (above, below) = gitlab_range(info);
        let closer = &fence[..3];
        let mut body = Vec::new();
        for text in lines.by_ref() {
            if text.trim_start().starts_with(closer) {
                break;
            }
            body.push(text);
        }
        out.push(Suggestion {
            path: comment.path.clone(),
            start: first.saturating_sub(above).max(1),
            end: line + below,
            replacement: body.join("\n"),
            author: comment.author.clone(),
        });
    }
    out
}

/// `:-2+1` → (2, 1). Cualquier otra cosa: (0, 0).
fn gitlab_range(info: &str) -> (u64, u64) {
    let Some(rest) = info.trim().strip_prefix(":-") else {
        return (0, 0);
    };
    let Some((above, below)) = rest.split_once('+') else {
        return (0, 0);
    };
    (above.parse().unwrap_or(0), below.parse().unwrap_or(0))
}

/// `content` con las líneas `start..=end` cambiadas por `replacement`.
/// Conserva los finales de línea del archivo (`\n` o `\r\n`) y el salto
/// final. `None` si el rango no existe en el archivo.
pub fn apply_suggestion(content: &str, suggestion: &Suggestion) -> Option<String> {
    let crlf = content.contains("\r\n");
    let eol = if crlf { "\r\n" } else { "\n" };
    let trailing = content.ends_with('\n');
    let mut lines: Vec<&str> = content.lines().collect();
    let start = usize::try_from(suggestion.start).ok()?.checked_sub(1)?;
    let end = usize::try_from(suggestion.end).ok()?;
    if start >= end || end > lines.len() {
        return None;
    }
    let new: Vec<&str> = if suggestion.replacement.is_empty() {
        Vec::new()
    } else {
        suggestion.replacement.lines().collect()
    };
    lines.splice(start..end, new);
    let mut out = lines.join(eol);
    if trailing && !lines.is_empty() {
        out.push_str(eol);
    }
    Some(out)
}

/// `content` con varias sugerencias del mismo archivo aplicadas a la vez.
/// Los rangos son los de la versión que se revisó: se aplican de abajo
/// arriba para que no se muevan. `None` si dos se pisan o alguna no cabe.
pub fn apply_suggestions(content: &str, suggestions: &[&Suggestion]) -> Option<String> {
    let mut ordered: Vec<&Suggestion> = suggestions.to_vec();
    ordered.sort_by_key(|s| std::cmp::Reverse((s.start, s.end)));
    if ordered.windows(2).any(|pair| pair[1].end >= pair[0].start) {
        return None;
    }
    ordered
        .into_iter()
        .try_fold(content.to_owned(), |text, s| apply_suggestion(&text, s))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use super::*;

    fn comment(body: &str, start: Option<u64>, line: Option<u64>) -> ReviewComment {
        ReviewComment {
            author: "ana".into(),
            author_avatar: None,
            body: body.into(),
            path: "src/a.rs".into(),
            line,
            start_line: start,
            created: 0,
        }
    }

    #[test]
    fn suggestion_blocks_become_replacements() {
        let c = comment(
            "Mejor así:\n```suggestion\nlet x = 2;\nlet y = 3;\n```\nGracias",
            Some(2),
            Some(3),
        );
        let found = suggestions(&c);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].start, found[0].end), (2, 3));
        assert_eq!(found[0].replacement, "let x = 2;\nlet y = 3;");
        let gitlab = comment("```suggestion:-1+1\nuno\n```", None, Some(5));
        let found = suggestions(&gitlab);
        assert_eq!((found[0].start, found[0].end), (4, 6));
        assert!(suggestions(&comment("sin bloque", None, Some(1))).is_empty());
        assert!(suggestions(&comment("```suggestion\nx\n```", None, None)).is_empty());
    }

    #[test]
    fn suggestions_replace_the_lines_and_keep_line_endings() {
        let s = |start, end, text: &str| Suggestion {
            path: String::new(),
            start,
            end,
            replacement: text.into(),
            author: String::new(),
        };
        let file = "a\nb\nc\nd\n";
        assert_eq!(
            apply_suggestion(file, &s(2, 3, "B\nC\nC2")).unwrap(),
            "a\nB\nC\nC2\nd\n"
        );
        assert_eq!(apply_suggestion(file, &s(4, 4, "")).unwrap(), "a\nb\nc\n");
        assert_eq!(
            apply_suggestion("a\r\nb\r\n", &s(1, 1, "x")).unwrap(),
            "x\r\nb\r\n"
        );
        assert_eq!(apply_suggestion("a\nb", &s(2, 2, "z")).unwrap(), "a\nz");
        assert_eq!(apply_suggestion(file, &s(4, 9, "x")), None);
        assert_eq!(apply_suggestion(file, &s(0, 1, "x")), None);
    }

    #[test]
    fn several_suggestions_apply_from_the_bottom_up() {
        let s = |start, end, text: &str| Suggestion {
            path: String::new(),
            start,
            end,
            replacement: text.into(),
            author: String::new(),
        };
        let file = "a\nb\nc\nd\ne\n";
        let (first, last) = (s(1, 1, "A\nA2"), s(4, 5, "DE"));
        assert_eq!(
            apply_suggestions(file, &[&first, &last]).unwrap(),
            "A\nA2\nb\nc\nDE\n"
        );
        // El orden en que llegan no importa.
        assert_eq!(
            apply_suggestions(file, &[&last, &first]),
            apply_suggestions(file, &[&first, &last])
        );
        // Dos que tocan la misma línea no se pueden juntar.
        assert_eq!(
            apply_suggestions(file, &[&s(2, 3, "x"), &s(3, 3, "y")]),
            None
        );
        assert_eq!(apply_suggestions(file, &[&s(9, 9, "x")]), None);
    }
}

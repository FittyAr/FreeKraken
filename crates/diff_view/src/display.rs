//! Presentación del diff de texto (DIFF-06): tamaño de la tabulación y las
//! filas del minimapa.

use freekraken_git::{DiffLineKind, FileDiff};

/// Tabulación que el componente de diff ya aplica por su cuenta.
pub(crate) const NATIVE_TAB: usize = 4;

/// Sustituye las tabulaciones por espacios hasta la siguiente columna
/// múltiplo de `tab`.
pub(crate) fn expand_tabs(text: &str, tab: usize) -> String {
    if !text.contains('\t') {
        return text.to_owned();
    }
    let tab = tab.max(1);
    let mut out = String::with_capacity(text.len() + 8);
    let mut column = 0;
    for c in text.chars() {
        if c == '\t' {
            let spaces = tab - column % tab;
            out.extend(std::iter::repeat_n(' ', spaces));
            column += spaces;
        } else {
            out.push(c);
            column += 1;
        }
    }
    out
}

/// El diff tal como se pinta con la tabulación `tab`. Con la nativa no se
/// toca (así, copiar conserva las tabulaciones); con otra, se expanden a
/// espacios solo en lo que se muestra: el stage por líneas usa el diff
/// original.
pub(crate) fn with_tab_size(diff: &FileDiff, tab: usize) -> Option<FileDiff> {
    if tab == NATIVE_TAB {
        return None;
    }
    let mut shown = diff.clone();
    for line in shown.hunks.iter_mut().flat_map(|h| h.lines.iter_mut()) {
        if line.text.contains('\t') {
            line.text = expand_tabs(&line.text, tab);
        }
    }
    Some(shown)
}

/// Un lado del diff tal como se pinta, con el original al lado: para cada
/// byte del texto pintado, el byte del original del que sale.
struct ShownSide {
    shown: String,
    original: String,
    origin: Vec<usize>,
}

impl ShownSide {
    fn new(lines: &[&str], tab: usize) -> Self {
        let tab = tab.max(1);
        let mut side = Self {
            shown: String::new(),
            original: String::new(),
            origin: Vec::new(),
        };
        for (ix, line) in lines.iter().enumerate() {
            if ix > 0 {
                side.push_original('\n', '\n');
            }
            let mut column = 0;
            for c in line.chars() {
                if c == '\t' {
                    let spaces = tab - column % tab;
                    let at = side.original.len();
                    side.original.push('\t');
                    for _ in 0..spaces {
                        side.shown.push(' ');
                        side.origin.push(at);
                    }
                    column += spaces;
                } else {
                    side.push_original(c, c);
                    column += 1;
                }
            }
        }
        side
    }

    fn push_original(&mut self, original: char, shown: char) {
        let at = self.original.len();
        self.original.push(original);
        self.shown.push(shown);
        self.origin
            .extend(std::iter::repeat_n(at, shown.len_utf8()));
    }

    /// El original de `copied` si es un trozo de este lado. Un corte en
    /// mitad de una tabulación la incluye entera.
    fn original_of(&self, copied: &str) -> Option<String> {
        let start = self.shown.find(copied)?;
        let end = start + copied.len();
        let from = self.origin[start];
        let last = self.origin[end - 1];
        let to = last
            + self.original[last..]
                .chars()
                .next()
                .map_or(0, char::len_utf8);
        Some(self.original[from..to].to_owned())
    }
}

/// Lo que se copia del diff con una tabulación distinta de la nativa: el
/// componente pinta las tabulaciones como espacios, así que copiaría
/// espacios. Se busca lo copiado en el lado viejo o el nuevo tal como se
/// pintan y se devuelve el trozo original, con sus tabulaciones. Si es una
/// selección de líneas que mezcla los dos lados (vista unificada), se
/// traduce línea a línea. `None` si no hace falta cambiar nada.
pub(crate) fn original_copy_text(diff: &FileDiff, tab: usize, copied: &str) -> Option<String> {
    if tab == NATIVE_TAB || copied.is_empty() || !has_tabs(diff) {
        return None;
    }
    let lines = || diff.hunks.iter().flat_map(|h| &h.lines);
    let old: Vec<&str> = lines()
        .filter(|l| l.kind != DiffLineKind::Added)
        .map(|l| l.text.as_str())
        .collect();
    let new: Vec<&str> = lines()
        .filter(|l| l.kind != DiffLineKind::Removed)
        .map(|l| l.text.as_str())
        .collect();
    for side in [&new, &old] {
        if let Some(text) = ShownSide::new(side, tab).original_of(copied) {
            return (text != copied).then_some(text);
        }
    }
    // Líneas enteras de los dos lados: cada una se cambia por su original.
    let originals: std::collections::HashMap<String, &str> = lines()
        .filter(|l| l.text.contains('\t'))
        .map(|l| (expand_tabs(&l.text, tab), l.text.as_str()))
        .collect();
    let text = copied
        .split('\n')
        .map(|line| originals.get(line).copied().unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    (text != copied).then_some(text)
}

fn has_tabs(diff: &FileDiff) -> bool {
    diff.hunks
        .iter()
        .flat_map(|h| &h.lines)
        .any(|l| l.text.contains('\t'))
}

/// Una fila del minimapa: el tipo de línea y su número en el lado nuevo (o
/// en el viejo, si se quitó).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MinimapLine {
    pub kind: DiffLineKind,
    /// Número de línea (1 en adelante) del lado que la tiene.
    pub line: u32,
    /// `true` si el número es del lado viejo.
    pub old_side: bool,
}

/// Todas las líneas del diff (calculado con el archivo completo), en orden.
pub(crate) fn minimap_lines(diff: &FileDiff) -> Vec<MinimapLine> {
    diff.hunks
        .iter()
        .flat_map(|h| &h.lines)
        .filter_map(|l| {
            let (line, old_side) = match l.kind {
                DiffLineKind::Removed => (l.old_line?, true),
                _ => (l.new_line?, false),
            };
            Some(MinimapLine {
                kind: l.kind,
                line,
                old_side,
            })
        })
        .collect()
}

/// Límite suave (DIFF-10): por encima de estas líneas el diff no se pinta
/// hasta que el usuario lo pide. El límite duro está en la lectura (8 MB por
/// lado, `too_large`).
pub(crate) const SOFT_LIMIT_LINES: usize = 20_000;

/// Líneas que pintaría el diff.
pub(crate) fn line_count(diff: &FileDiff) -> usize {
    diff.hunks.iter().map(|h| h.lines.len()).sum()
}

/// ¿Supera el límite suave?
pub(crate) fn exceeds_soft_limit(diff: &FileDiff) -> bool {
    line_count(diff) > SOFT_LIMIT_LINES
}

#[cfg(test)]
mod tests {
    use super::*;
    use freekraken_git::{DiffLine, FileStatus, Hunk};
    use pretty_assertions::assert_eq;

    fn line(kind: DiffLineKind, old: Option<u32>, new: Option<u32>, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old_line: old,
            new_line: new,
            text: text.into(),
        }
    }

    fn diff() -> FileDiff {
        FileDiff {
            submodule: false,
            encoding: None,
            crlf: false,
            path: "a.rs".into(),
            old_path: None,
            status: FileStatus::Modified,
            binary: false,
            too_large: false,
            old_size: 0,
            new_size: 0,
            old_blob: None,
            new_blob: None,
            hunks: vec![Hunk {
                old_start: 1,
                old_len: 2,
                new_start: 1,
                new_len: 2,
                lines: vec![
                    line(DiffLineKind::Context, Some(1), Some(1), "fn a() {"),
                    line(DiffLineKind::Removed, Some(2), None, "\tviejo"),
                    line(DiffLineKind::Added, None, Some(2), "\tnuevo\tx"),
                ],
            }],
        }
    }

    #[test]
    fn tabs_expand_to_the_next_stop() {
        assert_eq!(expand_tabs("\ta", 2), "  a");
        assert_eq!(expand_tabs("ab\tc", 4), "ab  c");
        assert_eq!(expand_tabs("abcd\te", 4), "abcd    e");
        assert_eq!(expand_tabs("a\tb\tc", 8), "a       b       c");
        assert_eq!(expand_tabs("sin tabs", 3), "sin tabs");
        assert_eq!(expand_tabs("\t", 0), " ");
    }

    #[test]
    fn tab_size_only_changes_what_is_shown() {
        let original = diff();
        assert!(with_tab_size(&original, NATIVE_TAB).is_none());
        let shown = with_tab_size(&original, 2).unwrap();
        assert_eq!(shown.hunks[0].lines[1].text, "  viejo");
        assert_eq!(shown.hunks[0].lines[2].text, "  nuevo x");
        assert_eq!(original.hunks[0].lines[2].text, "\tnuevo\tx");
    }

    #[test]
    fn copying_with_another_tab_size_keeps_the_tabs() {
        let original = diff();
        let shown = |text: &str| expand_tabs(text, 2);
        // Con la tabulación nativa no se toca nada.
        assert_eq!(original_copy_text(&original, NATIVE_TAB, "  nuevo x"), None);
        // Una línea entera del lado nuevo.
        assert_eq!(
            original_copy_text(&original, 2, &shown("\tnuevo\tx")).as_deref(),
            Some("\tnuevo\tx")
        );
        // Un trozo que empieza en mitad de la tabulación la incluye.
        assert_eq!(
            original_copy_text(&original, 2, " nuevo").as_deref(),
            Some("\tnuevo")
        );
        // Varias líneas del lado viejo.
        assert_eq!(
            original_copy_text(&original, 2, "fn a() {\n  viejo").as_deref(),
            Some("fn a() {\n\tviejo")
        );
        // Selección de líneas de los dos lados (vista unificada).
        assert_eq!(
            original_copy_text(&original, 2, "  viejo\n  nuevo x").as_deref(),
            Some("\tviejo\n\tnuevo\tx")
        );
        // Sin tabulaciones en lo copiado, no cambia.
        assert_eq!(original_copy_text(&original, 2, "fn a()"), None);
        // Texto con caracteres de varios bytes.
        let mut wide = diff();
        wide.hunks[0].lines[2].text = "ñ\tü".into();
        assert_eq!(original_copy_text(&wide, 2, "ñ ü").as_deref(), Some("ñ\tü"));
    }

    #[test]
    fn minimap_follows_both_sides() {
        let lines = minimap_lines(&diff());
        assert_eq!(
            lines
                .iter()
                .map(|l| (l.kind, l.line, l.old_side))
                .collect::<Vec<_>>(),
            vec![
                (DiffLineKind::Context, 1, false),
                (DiffLineKind::Removed, 2, true),
                (DiffLineKind::Added, 2, false),
            ]
        );
    }

    #[test]
    fn soft_limit_counts_every_line() {
        let mut big = diff();
        assert_eq!(line_count(&big), 3);
        assert!(!exceeds_soft_limit(&big));
        let lines = big.hunks[0].lines.clone();
        while line_count(&big) <= SOFT_LIMIT_LINES {
            big.hunks.push(Hunk {
                lines: lines.clone(),
                ..big.hunks[0].clone()
            });
        }
        assert!(exceeds_soft_limit(&big));
    }
}

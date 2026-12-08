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

//! Cálculo del split por bloques o líneas, sin GPUI.
//!
//! La vista elige líneas cambiadas de un archivo (por índice dentro de las
//! líneas del diff, sumando todos los hunks) y aquí se calcula el contenido
//! que tendrá el archivo en la primera parte: el del padre con solo los
//! cambios elegidos. Se trabaja con los bytes de los blobs, línea a línea,
//! así los finales de línea (`\r\n`, el salto final que falta) se respetan.

use std::collections::BTreeSet;

use freekraken_git::{DiffLine, DiffLineKind, FileDiff};

/// Un bloque: cambios seguidos (sin contexto entre medias).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Block {
    /// Índices (en [`flat_lines`]) de las líneas cambiadas del bloque.
    pub(crate) lines: Vec<usize>,
}

/// Todas las líneas del diff, en orden.
pub(crate) fn flat_lines(diff: &FileDiff) -> Vec<&DiffLine> {
    diff.hunks.iter().flat_map(|h| &h.lines).collect()
}

/// Agrupa las líneas cambiadas en bloques.
pub(crate) fn blocks(diff: &FileDiff) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    let mut open = false;
    for (ix, line) in flat_lines(diff).into_iter().enumerate() {
        if line.kind == DiffLineKind::Context {
            open = false;
            continue;
        }
        if open && let Some(block) = out.last_mut() {
            block.lines.push(ix);
        } else {
            out.push(Block { lines: vec![ix] });
            open = true;
        }
    }
    out
}

/// Líneas de un blob con su terminador.
fn split_lines(bytes: &[u8]) -> Vec<&[u8]> {
    bytes.split_inclusive(|b| *b == b'\n').collect()
}

/// Contenido de la primera parte: `old` con los cambios de `selected`
/// (índices de [`flat_lines`]). `None` si el diff no cubre el archivo
/// entero (debe calcularse con contexto completo) o no casa con los blobs.
pub(crate) fn partial_content(
    old: &[u8],
    new: &[u8],
    diff: &FileDiff,
    selected: &BTreeSet<usize>,
) -> Option<Vec<u8>> {
    let old_lines = split_lines(old);
    let new_lines = split_lines(new);
    let lines = flat_lines(diff);
    let olds = lines
        .iter()
        .filter(|l| l.kind != DiffLineKind::Added)
        .count();
    let news = lines
        .iter()
        .filter(|l| l.kind != DiffLineKind::Removed)
        .count();
    if olds != old_lines.len() || news != new_lines.len() {
        return None;
    }
    let pick = |lines: &[&[u8]], number: Option<u32>| -> Option<Vec<u8>> {
        let ix = usize::try_from(number?).ok()?.checked_sub(1)?;
        lines.get(ix).map(|l| l.to_vec())
    };
    let mut out = Vec::with_capacity(old.len().max(new.len()));
    for (ix, line) in lines.iter().enumerate() {
        let chosen = selected.contains(&ix);
        let bytes = match line.kind {
            DiffLineKind::Context => pick(&new_lines, line.new_line)?,
            DiffLineKind::Removed if chosen => continue,
            DiffLineKind::Removed => pick(&old_lines, line.old_line)?,
            DiffLineKind::Added if chosen => pick(&new_lines, line.new_line)?,
            DiffLineKind::Added => continue,
        };
        out.extend_from_slice(&bytes);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use freekraken_git::{FileStatus, Hunk};
    use pretty_assertions::assert_eq;

    fn line(kind: DiffLineKind, old: Option<u32>, new: Option<u32>, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old_line: old,
            new_line: new,
            text: text.to_owned(),
        }
    }

    /// `a b c` → `a B c d` (sin salto final en el nuevo).
    fn sample() -> (Vec<u8>, Vec<u8>, FileDiff) {
        use DiffLineKind::{Added, Context, Removed};
        let lines = vec![
            line(Context, Some(1), Some(1), "a"),
            line(Removed, Some(2), None, "b"),
            line(Added, None, Some(2), "B"),
            line(Context, Some(3), Some(3), "c"),
            line(Added, None, Some(4), "d"),
        ];
        let diff = FileDiff {
            path: "f.txt".into(),
            old_path: None,
            status: FileStatus::Modified,
            binary: false,
            submodule: false,
            encoding: None,
            crlf: false,
            too_large: false,
            old_size: 6,
            new_size: 7,
            old_blob: None,
            new_blob: None,
            hunks: vec![Hunk {
                old_start: 1,
                old_len: 3,
                new_start: 1,
                new_len: 4,
                lines,
            }],
        };
        (b"a\nb\nc\n".to_vec(), b"a\r\nB\nc\nd".to_vec(), diff)
    }

    #[test]
    fn changed_lines_group_into_blocks() {
        let (_, _, diff) = sample();
        assert_eq!(
            blocks(&diff),
            vec![Block { lines: vec![1, 2] }, Block { lines: vec![4] }]
        );
    }

    #[test]
    fn nothing_selected_is_the_parent_and_everything_the_change() {
        let (old, new, diff) = sample();
        let none = partial_content(&old, &new, &diff, &BTreeSet::new()).expect("contenido");
        // El contexto se toma del lado nuevo (aquí, con su `\r\n`).
        assert_eq!(none, b"a\r\nb\nc\n");
        let all: BTreeSet<usize> = [1, 2, 4].into();
        assert_eq!(
            partial_content(&old, &new, &diff, &all).expect("contenido"),
            new
        );
    }

    #[test]
    fn single_lines_can_be_picked() {
        let (old, new, diff) = sample();
        // Solo la línea añadida al final, sin salto de línea.
        let last: BTreeSet<usize> = [4].into();
        assert_eq!(
            partial_content(&old, &new, &diff, &last).expect("contenido"),
            b"a\r\nb\nc\nd"
        );
        // Solo el borrado de «b», sin añadir «B».
        let removal: BTreeSet<usize> = [1].into();
        assert_eq!(
            partial_content(&old, &new, &diff, &removal).expect("contenido"),
            b"a\r\nc\n"
        );
    }

    #[test]
    fn diffs_that_do_not_cover_the_file_are_refused() {
        let (old, new, mut diff) = sample();
        diff.hunks[0].lines.remove(0);
        assert_eq!(partial_content(&old, &new, &diff, &BTreeSet::new()), None);
    }
}

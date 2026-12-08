//! Estado del árbol de trabajo (nodo WIP) y parches parciales para preparar
//! o descartar hunks y líneas sueltas.

use std::path::PathBuf;

use crate::{DiffLine, DiffLineKind, FileDiff, FileStatus, Hunk, StatusSummary};

/// Archivo con cambios en el índice o en el árbol de trabajo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WipFile {
    pub path: PathBuf,
    /// Ruta anterior en renombres.
    pub old_path: Option<PathBuf>,
    pub status: FileStatus,
}

/// Cambios sin confirmar, separados en preparados y sin preparar. Un archivo
/// puede aparecer en las dos listas.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkingStatus {
    /// Diferencias entre HEAD y el índice.
    pub staged: Vec<WipFile>,
    /// Diferencias entre el índice y el árbol de trabajo (incluye los no
    /// seguidos y los conflictos).
    pub unstaged: Vec<WipFile>,
}

impl WorkingStatus {
    pub fn is_clean(&self) -> bool {
        self.staged.is_empty() && self.unstaged.is_empty()
    }

    /// Recuento para el nodo WIP del grafo.
    pub fn summary(&self) -> StatusSummary {
        let count = |pred: &dyn Fn(&WipFile) -> bool| {
            u32::try_from(self.unstaged.iter().filter(|f| pred(f)).count()).unwrap_or(u32::MAX)
        };
        StatusSummary {
            staged: u32::try_from(self.staged.len()).unwrap_or(u32::MAX),
            unstaged: count(&|f| {
                !matches!(f.status, FileStatus::Untracked | FileStatus::Conflicted)
            }),
            untracked: count(&|f| f.status == FileStatus::Untracked),
            conflicted: count(&|f| f.status == FileStatus::Conflicted),
        }
    }
}

/// Lado del WIP que muestra un diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WipSide {
    /// HEAD → índice.
    Staged,
    /// Índice → árbol de trabajo.
    Unstaged,
}

/// Parche con solo una parte del hunk `hunk` de `diff`, para `git apply`,
/// con las líneas en la codificación del archivo.
///
/// `lines` son índices dentro de `hunk.lines` de las líneas elegidas; `None`
/// toma todos los cambios del hunk. Con `reverse` el parche está pensado para
/// aplicarse con `--reverse` (sacar del índice o descartar del árbol): las
/// líneas añadidas que no se eligen pasan a contexto y las borradas se
/// omiten; sin `reverse`, al revés.
///
/// Devuelve `None` si el archivo no admite cambios parciales (nuevo, borrado,
/// binario) o si la selección no contiene ningún cambio.
pub fn partial_patch(
    diff: &FileDiff,
    hunk: usize,
    lines: Option<&[usize]>,
    reverse: bool,
) -> Option<Vec<u8>> {
    let source = diff.hunks.get(hunk)?;
    let picks: Vec<usize> = match lines {
        Some(lines) => lines.to_vec(),
        None => (0..source.lines.len()).collect(),
    };
    partial_patch_picks(diff, &[(hunk, picks)], reverse)
}

/// Como [`partial_patch`], pero con líneas de varios hunks a la vez:
/// `picks` son pares (hunk, índices de líneas dentro del hunk).
pub fn partial_patch_picks(
    diff: &FileDiff,
    picks: &[(usize, Vec<usize>)],
    reverse: bool,
) -> Option<Vec<u8>> {
    if diff.binary || diff.too_large || diff.status != FileStatus::Modified {
        return None;
    }
    let hunks: Vec<Hunk> = picks
        .iter()
        .filter_map(|(hunk, lines)| partial_hunk(diff.hunks.get(*hunk)?, lines, reverse))
        .collect();
    if hunks.is_empty() {
        return None;
    }
    let partial = FileDiff {
        hunks,
        old_path: None,
        ..diff.clone()
    };
    Some(partial.to_patch_bytes())
}

fn partial_hunk(source: &Hunk, lines: &[usize], reverse: bool) -> Option<Hunk> {
    let mut out = Vec::with_capacity(source.lines.len());
    let mut changes = 0;
    for (ix, line) in source.lines.iter().enumerate() {
        match line.kind {
            DiffLineKind::Context => out.push(line.clone()),
            _ if lines.contains(&ix) => {
                changes += 1;
                out.push(line.clone());
            }
            // Una línea no elegida queda como está en el lado sobre el que
            // se aplica el parche: como contexto si existe allí, o se omite.
            DiffLineKind::Added if reverse => out.push(DiffLine {
                kind: DiffLineKind::Context,
                ..line.clone()
            }),
            DiffLineKind::Removed if !reverse => out.push(DiffLine {
                kind: DiffLineKind::Context,
                ..line.clone()
            }),
            DiffLineKind::Added | DiffLineKind::Removed => {}
        }
    }
    if changes == 0 {
        return None;
    }
    let count = |kind: DiffLineKind| {
        u32::try_from(
            out.iter()
                .filter(|l| l.kind == kind || l.kind == DiffLineKind::Context)
                .count(),
        )
        .unwrap_or(u32::MAX)
    };
    // El lado sobre el que se aplica conserva su posición; el otro la copia
    // (`git apply --recount` recalcula los tamaños).
    let start = if reverse {
        source.new_start
    } else {
        source.old_start
    };
    Some(Hunk {
        old_start: start,
        old_len: count(DiffLineKind::Removed),
        new_start: start,
        new_len: count(DiffLineKind::Added),
        lines: out,
    })
}

/// Bloques de líneas cambiadas contiguas, como pares (hunk, índices).
pub fn change_blocks(diff: &FileDiff) -> Vec<(usize, Vec<usize>)> {
    let mut blocks = Vec::new();
    for (hunk_ix, hunk) in diff.hunks.iter().enumerate() {
        let mut current: Vec<usize> = Vec::new();
        for (ix, line) in hunk.lines.iter().enumerate() {
            if line.kind == DiffLineKind::Context {
                if !current.is_empty() {
                    blocks.push((hunk_ix, std::mem::take(&mut current)));
                }
            } else {
                current.push(ix);
            }
        }
        if !current.is_empty() {
            blocks.push((hunk_ix, current));
        }
    }
    blocks
}

/// Lado de un número de línea en un diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineSide {
    Old,
    New,
}

/// Líneas cambiadas entre dos posiciones (incluidas), en el orden del
/// parche, agrupadas por hunk. Las posiciones fuera de los hunks no cuentan.
pub fn changes_between(
    diff: &FileDiff,
    start: (LineSide, u32),
    end: (LineSide, u32),
) -> Vec<(usize, Vec<usize>)> {
    let flat: Vec<(usize, usize, &DiffLine)> = diff
        .hunks
        .iter()
        .enumerate()
        .flat_map(|(h, hunk)| hunk.lines.iter().enumerate().map(move |(i, l)| (h, i, l)))
        .collect();
    let find = |(side, n): (LineSide, u32)| {
        flat.iter().position(|(_, _, line)| match side {
            LineSide::Old => line.kind != DiffLineKind::Added && line.old_line == Some(n),
            LineSide::New => line.kind != DiffLineKind::Removed && line.new_line == Some(n),
        })
    };
    let (Some(a), Some(b)) = (find(start), find(end)) else {
        return Vec::new();
    };
    let mut picks: Vec<(usize, Vec<usize>)> = Vec::new();
    for &(hunk, ix, line) in &flat[a.min(b)..=a.max(b)] {
        if line.kind == DiffLineKind::Context {
            continue;
        }
        match picks.last_mut() {
            Some((h, lines)) if *h == hunk => lines.push(ix),
            _ => picks.push((hunk, vec![ix])),
        }
    }
    picks
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn line(kind: DiffLineKind, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old_line: None,
            new_line: None,
            text: text.to_owned(),
        }
    }

    fn sample() -> FileDiff {
        FileDiff {
            submodule: false,
            encoding: None,
            crlf: false,
            path: "a.txt".into(),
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
                old_len: 3,
                new_start: 1,
                new_len: 3,
                lines: vec![
                    line(DiffLineKind::Context, "uno"),
                    line(DiffLineKind::Removed, "dos"),
                    line(DiffLineKind::Added, "DOS"),
                    line(DiffLineKind::Added, "extra"),
                    line(DiffLineKind::Context, "tres"),
                ],
            }],
        }
    }

    fn body(patch: &[u8]) -> Vec<&str> {
        std::str::from_utf8(patch)
            .unwrap()
            .lines()
            .skip_while(|l| !l.starts_with("@@"))
            .collect()
    }

    #[test]
    fn whole_hunk_and_selected_lines() {
        let diff = sample();
        let all = partial_patch(&diff, 0, None, false).unwrap();
        assert_eq!(
            body(&all),
            ["@@ -1,3 +1,4 @@", " uno", "-dos", "+DOS", "+extra", " tres"]
        );
        // Solo la línea añadida «extra»: «dos» queda como contexto.
        let one = partial_patch(&diff, 0, Some(&[3]), false).unwrap();
        assert_eq!(
            body(&one),
            ["@@ -1,3 +1,4 @@", " uno", " dos", "+extra", " tres"]
        );
        // Para sacar del índice solo «extra», «DOS» ya está allí: es contexto.
        let back = partial_patch(&diff, 0, Some(&[3]), true).unwrap();
        assert_eq!(
            body(&back),
            ["@@ -1,3 +1,4 @@", " uno", " DOS", "+extra", " tres"]
        );
    }

    #[test]
    fn nothing_selected_or_unsupported_files_give_no_patch() {
        let diff = sample();
        assert_eq!(partial_patch(&diff, 0, Some(&[0, 4]), false), None);
        assert_eq!(partial_patch(&diff, 3, None, false), None);
        let added = FileDiff {
            status: FileStatus::Added,
            ..sample()
        };
        assert_eq!(partial_patch(&added, 0, None, false), None);
    }

    /// Diff con números de línea: «a b c d e» → «a B c d E F».
    fn numbered() -> FileDiff {
        let l = |kind, old: Option<u32>, new: Option<u32>, text: &str| DiffLine {
            kind,
            old_line: old,
            new_line: new,
            text: text.to_owned(),
        };
        FileDiff {
            hunks: vec![Hunk {
                old_start: 1,
                old_len: 5,
                new_start: 1,
                new_len: 6,
                lines: vec![
                    l(DiffLineKind::Context, Some(1), Some(1), "a"),
                    l(DiffLineKind::Removed, Some(2), None, "b"),
                    l(DiffLineKind::Added, None, Some(2), "B"),
                    l(DiffLineKind::Context, Some(3), Some(3), "c"),
                    l(DiffLineKind::Context, Some(4), Some(4), "d"),
                    l(DiffLineKind::Removed, Some(5), None, "e"),
                    l(DiffLineKind::Added, None, Some(5), "E"),
                    l(DiffLineKind::Added, None, Some(6), "F"),
                ],
            }],
            ..sample()
        }
    }

    #[test]
    fn blocks_and_ranges_pick_changed_lines() {
        let diff = numbered();
        assert_eq!(
            change_blocks(&diff),
            vec![(0, vec![1, 2]), (0, vec![5, 6, 7])]
        );
        // De «c» (contexto) a la nueva línea 5: solo «-e» y «+E».
        assert_eq!(
            changes_between(&diff, (LineSide::New, 3), (LineSide::New, 5)),
            vec![(0, vec![5, 6])]
        );
        // En orden inverso y cruzando lados.
        assert_eq!(
            changes_between(&diff, (LineSide::New, 2), (LineSide::Old, 2)),
            vec![(0, vec![1, 2])]
        );
        assert_eq!(
            changes_between(&diff, (LineSide::Old, 99), (LineSide::New, 1)),
            vec![]
        );
        let patch = partial_patch_picks(&diff, &[(0, vec![5, 6])], false).unwrap();
        assert_eq!(
            body(&patch),
            ["@@ -1,5 +1,5 @@", " a", " b", " c", " d", "-e", "+E"]
        );
    }

    #[test]
    fn summary_counts_each_kind() {
        let file = |status| WipFile {
            path: "x".into(),
            old_path: None,
            status,
        };
        let status = WorkingStatus {
            staged: vec![file(FileStatus::Added)],
            unstaged: vec![
                file(FileStatus::Modified),
                file(FileStatus::Untracked),
                file(FileStatus::Untracked),
                file(FileStatus::Conflicted),
            ],
        };
        assert_eq!(
            status.summary(),
            StatusSummary {
                staged: 1,
                unstaged: 1,
                untracked: 2,
                conflicted: 1,
            }
        );
    }
}

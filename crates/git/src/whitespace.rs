//! Diff que no tiene en cuenta los cambios de espacios (DIFF-04), como
//! `git diff -w`.
//!
//! Se parte del diff ya calculado: cada hunk trae las líneas de ambos lados,
//! así que basta con volver a compararlas sin espacios. Los encabezados no
//! cambian (los dos lados tienen las mismas líneas) y los hunks que se quedan
//! sin cambios desaparecen.

use imara_diff::{Algorithm, Diff, InternedInput};

use crate::{DiffLine, DiffLineKind, FileDiff, Hunk};

/// El texto sin ningún espacio en blanco (`--ignore-all-space`).
fn strip(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Vuelve a comparar las líneas de `hunk` sin espacios. Una línea que solo
/// cambió de espacios pasa a ser contexto y muestra el texto nuevo.
fn rediff(hunk: &Hunk) -> Hunk {
    let old: Vec<&DiffLine> = hunk
        .lines
        .iter()
        .filter(|l| l.kind != DiffLineKind::Added)
        .collect();
    let new: Vec<&DiffLine> = hunk
        .lines
        .iter()
        .filter(|l| l.kind != DiffLineKind::Removed)
        .collect();
    let mut input = InternedInput::default();
    input.update_before(old.iter().map(|l| strip(&l.text)));
    input.update_after(new.iter().map(|l| strip(&l.text)));
    let diff = Diff::compute(Algorithm::Histogram, &input);

    let mut lines = Vec::with_capacity(hunk.lines.len());
    let (mut i, mut j) = (0, 0);
    let context = |lines: &mut Vec<DiffLine>, i: &mut usize, j: &mut usize, until: usize| {
        while *i < until {
            let (o, n): (&DiffLine, &DiffLine) = (old[*i], new[*j]);
            lines.push(DiffLine {
                kind: DiffLineKind::Context,
                old_line: o.old_line,
                new_line: n.new_line,
                text: n.text.clone(),
            });
            *i += 1;
            *j += 1;
        }
    };
    for change in diff.hunks() {
        context(&mut lines, &mut i, &mut j, change.before.start as usize);
        for l in &old[change.before.start as usize..change.before.end as usize] {
            lines.push(DiffLine {
                kind: DiffLineKind::Removed,
                new_line: None,
                ..(*l).clone()
            });
        }
        for l in &new[change.after.start as usize..change.after.end as usize] {
            lines.push(DiffLine {
                kind: DiffLineKind::Added,
                old_line: None,
                ..(*l).clone()
            });
        }
        i = change.before.end as usize;
        j = change.after.end as usize;
    }
    context(&mut lines, &mut i, &mut j, old.len());
    Hunk {
        lines,
        ..hunk.clone()
    }
}

impl FileDiff {
    /// El mismo diff sin los cambios que solo afectan a espacios en blanco.
    /// No sirve para stagear: las líneas de contexto pueden no coincidir con
    /// el lado viejo, así que la vista desactiva el staging parcial.
    #[must_use]
    pub fn ignoring_whitespace(&self) -> FileDiff {
        let hunks = self
            .hunks
            .iter()
            .map(rediff)
            .filter(|h| h.lines.iter().any(|l| l.kind != DiffLineKind::Context))
            .collect();
        FileDiff {
            hunks,
            ..self.clone()
        }
    }

    /// Tiene líneas añadidas o borradas.
    pub fn has_changes(&self) -> bool {
        self.hunks
            .iter()
            .flat_map(|h| &h.lines)
            .any(|l| l.kind != DiffLineKind::Context)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use pretty_assertions::assert_eq;

    use crate::{DiffLine, DiffLineKind, FileDiff, FileStatus, Hunk};

    fn line(kind: DiffLineKind, old: Option<u32>, new: Option<u32>, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old_line: old,
            new_line: new,
            text: text.to_owned(),
        }
    }

    fn diff(lines: Vec<DiffLine>) -> FileDiff {
        FileDiff {
            submodule: false,
            encoding: None,
            crlf: false,
            path: PathBuf::from("a.rs"),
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
                lines,
            }],
        }
    }

    #[test]
    fn whitespace_only_changes_become_context() {
        use DiffLineKind::{Added, Context, Removed};
        let original = diff(vec![
            line(Context, Some(1), Some(1), "fn main() {"),
            line(Removed, Some(2), None, "  uno();"),
            line(Removed, Some(3), None, "dos();"),
            line(Added, None, Some(2), "    uno();"),
            line(Added, None, Some(3), "tres();"),
        ]);
        let hidden = original.ignoring_whitespace();
        let rendered: Vec<_> = hidden.hunks[0]
            .lines
            .iter()
            .map(|l| (l.kind, l.old_line, l.new_line, l.text.as_str()))
            .collect();
        assert_eq!(
            rendered,
            [
                (Context, Some(1), Some(1), "fn main() {"),
                (Context, Some(2), Some(2), "    uno();"),
                (Removed, Some(3), None, "dos();"),
                (Added, None, Some(3), "tres();"),
            ]
        );
        assert_eq!(hidden.hunks[0].header(), original.hunks[0].header());
        assert_eq!((hidden.additions(), hidden.deletions()), (1, 1));
    }

    #[test]
    fn hunks_without_real_changes_disappear() {
        use DiffLineKind::{Added, Context, Removed};
        let original = diff(vec![
            line(Context, Some(1), Some(1), "a"),
            line(Removed, Some(2), None, "b c"),
            line(Added, None, Some(2), "b\tc  "),
        ]);
        assert!(original.has_changes());
        let hidden = original.ignoring_whitespace();
        assert!(hidden.hunks.is_empty());
        assert!(!hidden.has_changes());
    }
}

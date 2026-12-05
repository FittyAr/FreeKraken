//! Construcción de hunks unificados a partir de un diff de líneas de imara-diff.

use freekraken_git::{DiffLine, DiffLineKind, Hunk};
use imara_diff::{Algorithm, Diff, InternedInput};

/// Líneas añadidas y eliminadas.
pub(crate) fn count_changes(before: &str, after: &str) -> (u32, u32) {
    let input = InternedInput::new(before, after);
    let diff = Diff::compute(Algorithm::Histogram, &input);
    (diff.count_additions(), diff.count_removals())
}

/// Hunks con `context` líneas de contexto alrededor de cada cambio, como
/// `git diff -U<context>`. Con `u32::MAX` sale un único hunk con el archivo entero.
pub fn build_hunks(before: &str, after: &str, context: u32) -> Vec<Hunk> {
    let input = InternedInput::new(before, after);
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);

    let old_lines: Vec<&str> = input.before.iter().map(|t| input.interner[*t]).collect();
    let new_lines: Vec<&str> = input.after.iter().map(|t| input.interner[*t]).collect();
    let old_total = u32::try_from(old_lines.len()).unwrap_or(u32::MAX);
    let new_total = u32::try_from(new_lines.len()).unwrap_or(u32::MAX);

    // Agrupa cambios cuyo contexto se solapa.
    let mut groups: Vec<Vec<imara_diff::Hunk>> = Vec::new();
    for change in diff.hunks() {
        match groups.last_mut() {
            Some(group)
                if change.before.start
                    <= group
                        .last()
                        .map_or(0, |h| h.before.end)
                        .saturating_add(context.saturating_mul(2)) =>
            {
                group.push(change);
            }
            _ => groups.push(vec![change]),
        }
    }

    groups
        .into_iter()
        .map(|group| {
            let first = &group[0];
            let last = &group[group.len() - 1];
            let old_start = first.before.start.saturating_sub(context);
            let old_end = last.before.end.saturating_add(context).min(old_total);
            // El desplazamiento entre ambos lados es constante antes del primer cambio.
            let new_start = first.after.start - (first.before.start - old_start);

            let mut lines = Vec::new();
            let mut old_no = old_start;
            let mut new_no = new_start;
            let push_context =
                |lines: &mut Vec<DiffLine>, old_no: &mut u32, new_no: &mut u32, until: u32| {
                    while *old_no < until {
                        lines.push(DiffLine {
                            kind: DiffLineKind::Context,
                            old_line: Some(*old_no + 1),
                            new_line: Some(*new_no + 1),
                            text: trim_eol(old_lines[*old_no as usize]),
                        });
                        *old_no += 1;
                        *new_no += 1;
                    }
                };
            for change in &group {
                push_context(&mut lines, &mut old_no, &mut new_no, change.before.start);
                for i in change.before.clone() {
                    lines.push(DiffLine {
                        kind: DiffLineKind::Removed,
                        old_line: Some(i + 1),
                        new_line: None,
                        text: trim_eol(old_lines[i as usize]),
                    });
                }
                for i in change.after.clone() {
                    lines.push(DiffLine {
                        kind: DiffLineKind::Added,
                        old_line: None,
                        new_line: Some(i + 1),
                        text: trim_eol(new_lines[i as usize]),
                    });
                }
                old_no = change.before.end;
                new_no = change.after.end;
            }
            push_context(&mut lines, &mut old_no, &mut new_no, old_end);
            let new_end = new_no.min(new_total);

            let old_len = old_end - old_start;
            let new_len = new_end - new_start;
            Hunk {
                // Convención de `git diff`: un lado vacío empieza en 0.
                old_start: if old_len == 0 {
                    old_start
                } else {
                    old_start + 1
                },
                old_len,
                new_start: if new_len == 0 {
                    new_start
                } else {
                    new_start + 1
                },
                new_len,
                lines,
            }
        })
        .collect()
}

fn trim_eol(line: &str) -> String {
    line.strip_suffix('\n')
        .map_or(line, |l| l.strip_suffix('\r').unwrap_or(l))
        .to_owned()
}

#[cfg(test)]
#[allow(clippy::format_collect, reason = "datos de prueba legibles")]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn render(hunks: &[Hunk]) -> String {
        let mut out = String::new();
        for h in hunks {
            out.push_str(&h.header());
            out.push('\n');
            for l in &h.lines {
                let sign = match l.kind {
                    DiffLineKind::Context => ' ',
                    DiffLineKind::Added => '+',
                    DiffLineKind::Removed => '-',
                };
                out.push(sign);
                out.push_str(&l.text);
                out.push('\n');
            }
        }
        out
    }

    #[test]
    fn single_change_with_context() {
        let before = "a\nb\nc\nd\ne\nf\ng\n";
        let after = "a\nb\nc\nD\ne\nf\ng\n";
        assert_eq!(
            render(&build_hunks(before, after, 1)),
            "@@ -3,3 +3,3 @@\n c\n-d\n+D\n e\n"
        );
    }

    #[test]
    fn far_changes_make_two_hunks_and_near_ones_merge() {
        let before: String = (1..=20).map(|n| format!("{n}\n")).collect();
        let lines = |swap: &[(u32, &str)]| -> String {
            (1..=20)
                .map(|n| {
                    swap.iter()
                        .find(|(m, _)| *m == n)
                        .map_or_else(|| format!("{n}\n"), |(_, s)| format!("{s}\n"))
                })
                .collect()
        };
        let after = lines(&[(2, "dos"), (19, "diecinueve")]);
        let hunks = build_hunks(&before, &after, 3);
        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].header(), "@@ -1,5 +1,5 @@");
        assert_eq!(hunks[1].header(), "@@ -16,5 +16,5 @@");

        let near = lines(&[(5, "cinco"), (9, "nueve")]);
        assert_eq!(build_hunks(&before, &near, 3).len(), 1);
    }

    #[test]
    fn new_and_deleted_files() {
        assert_eq!(
            render(&build_hunks("", "uno\ndos\n", 3)),
            "@@ -0,0 +1,2 @@\n+uno\n+dos\n"
        );
        assert_eq!(
            render(&build_hunks("uno\n", "", 3)),
            "@@ -1,1 +0,0 @@\n-uno\n"
        );
    }

    #[test]
    fn line_numbers_are_one_based() {
        let hunks = build_hunks("a\nb\n", "a\nB\n", 3);
        let numbers: Vec<_> = hunks[0]
            .lines
            .iter()
            .map(|l| (l.old_line, l.new_line))
            .collect();
        assert_eq!(
            numbers,
            vec![(Some(1), Some(1)), (Some(2), None), (None, Some(2))]
        );
    }

    #[test]
    fn full_context_is_one_hunk_with_every_line() {
        let before: String = (1..=50).map(|n| format!("{n}\n")).collect();
        let after = before
            .replace("3\n", "tres\n")
            .replace("48\n", "cuarenta y ocho\n");
        let hunks = build_hunks(&before, &after, u32::MAX);
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].header(), "@@ -1,50 +1,50 @@");
    }

    #[test]
    fn counts_changes() {
        assert_eq!(count_changes("a\nb\n", "a\nc\nd\n"), (2, 1));
    }
}

//! Operaciones de varios pasos a medias (merge, rebase, cherry-pick…),
//! detectadas por los archivos que git deja en su carpeta.

use std::path::Path;

/// Qué operación quedó a medias.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InProgressKind {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    /// `git am` aplicando parches.
    ApplyMailbox,
    Bisect,
}

/// Estado de una operación a medias.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InProgress {
    pub kind: InProgressKind,
    /// Paso actual y total (rebase y am).
    pub step: Option<(u32, u32)>,
    /// Rama que se está rebasando (`refs/heads/…` sin el prefijo).
    pub branch: Option<String>,
    /// Lo que se fusiona o aplica (`MERGE_MSG`, primera línea). En un
    /// rebase detenido en un `edit`, el asunto de ese commit.
    pub subject: Option<String>,
    /// El rebase se detuvo en un commit marcado `edit` para cambiarlo.
    pub editing: bool,
}

impl InProgress {
    /// Lee el estado de `git_dir`; `None` si no hay nada a medias.
    pub fn detect(git_dir: &Path) -> Option<Self> {
        let read = |name: &str| std::fs::read_to_string(git_dir.join(name)).ok();
        let number = |dir: &str, name: &str| -> Option<u32> {
            read(&format!("{dir}/{name}"))?.trim().parse().ok()
        };
        let subject = || read("MERGE_MSG").and_then(|m| m.lines().next().map(str::to_owned));
        let branch = |dir: &str| {
            read(&format!("{dir}/head-name")).map(|name| {
                let name = name.trim();
                name.strip_prefix("refs/heads/").unwrap_or(name).to_owned()
            })
        };

        for dir in ["rebase-merge", "rebase-apply"] {
            if !git_dir.join(dir).is_dir() {
                continue;
            }
            let am = dir == "rebase-apply" && git_dir.join(dir).join("applying").exists();
            let step = if dir == "rebase-merge" {
                number(dir, "msgnum").zip(number(dir, "end"))
            } else {
                number(dir, "next").zip(number(dir, "last"))
            };
            // git deja `amend` al detenerse en un `edit` (no en un conflicto).
            let editing = !am && git_dir.join(dir).join("amend").exists();
            // El mensaje del commit en el que se detuvo está en `message`.
            let subject = editing
                .then(|| read(&format!("{dir}/message")))
                .flatten()
                .and_then(|m| m.lines().next().map(str::to_owned))
                .filter(|s| !s.is_empty());
            return Some(Self {
                kind: if am {
                    InProgressKind::ApplyMailbox
                } else {
                    InProgressKind::Rebase
                },
                step,
                branch: branch(dir),
                subject,
                editing,
            });
        }
        let simple = |kind| {
            Some(Self {
                kind,
                step: None,
                branch: None,
                subject: subject(),
                editing: false,
            })
        };
        if git_dir.join("MERGE_HEAD").exists() {
            return simple(InProgressKind::Merge);
        }
        if git_dir.join("CHERRY_PICK_HEAD").exists() {
            return simple(InProgressKind::CherryPick);
        }
        if git_dir.join("REVERT_HEAD").exists() {
            return simple(InProgressKind::Revert);
        }
        // Secuencia de varios commits detenida entre dos de ellos.
        if let Some(todo) = read("sequencer/todo") {
            let kind = if todo.trim_start().starts_with("revert") {
                InProgressKind::Revert
            } else {
                InProgressKind::CherryPick
            };
            return simple(kind);
        }
        if git_dir.join("BISECT_LOG").exists() {
            return simple(InProgressKind::Bisect);
        }
        None
    }

    /// Admite «saltar» el paso actual.
    pub fn can_skip(&self) -> bool {
        !matches!(self.kind, InProgressKind::Merge | InProgressKind::Bisect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_each_state() {
        let dir = tempfile::tempdir().unwrap();
        let git = dir.path();
        assert_eq!(InProgress::detect(git), None);

        std::fs::write(git.join("MERGE_HEAD"), "x").unwrap();
        std::fs::write(git.join("MERGE_MSG"), "Merge branch 'tema'\n\n# x").unwrap();
        let merge = InProgress::detect(git).unwrap();
        assert_eq!(merge.kind, InProgressKind::Merge);
        assert_eq!(merge.subject.as_deref(), Some("Merge branch 'tema'"));
        assert!(!merge.can_skip());
        std::fs::remove_file(git.join("MERGE_HEAD")).unwrap();

        let rebase = git.join("rebase-merge");
        std::fs::create_dir(&rebase).unwrap();
        std::fs::write(rebase.join("msgnum"), "2\n").unwrap();
        std::fs::write(rebase.join("end"), "5\n").unwrap();
        std::fs::write(rebase.join("head-name"), "refs/heads/tema\n").unwrap();
        let state = InProgress::detect(git).unwrap();
        assert_eq!(state.kind, InProgressKind::Rebase);
        assert_eq!(state.step, Some((2, 5)));
        assert_eq!(state.branch.as_deref(), Some("tema"));
        assert!(state.can_skip());
        assert!(!state.editing);

        // Detenido en un `edit`: git deja `amend` y el paso en `done`.
        std::fs::write(rebase.join("amend"), "abc\n").unwrap();
        std::fs::write(rebase.join("message"), "Dos y tres\n\nCuerpo\n").unwrap();
        let state = InProgress::detect(git).unwrap();
        assert!(state.editing);
        assert_eq!(state.subject.as_deref(), Some("Dos y tres"));
        std::fs::remove_dir_all(&rebase).unwrap();

        std::fs::create_dir(git.join("sequencer")).unwrap();
        std::fs::write(git.join("sequencer/todo"), "revert abc x\n").unwrap();
        assert_eq!(
            InProgress::detect(git).unwrap().kind,
            InProgressKind::Revert
        );
    }
}

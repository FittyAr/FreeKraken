//! Operaciones sobre varios commits a la vez (selección múltiple del grafo):
//! revertir, unir con squash, parche de varios commits, cherry-pick a una
//! rama nueva y la lista de commits que entrarían al fusionar (OP-07, OP-10,
//! OP-16).

use freekraken_git::{GitError, Oid, Result};

use crate::advanced::{RebaseAction, RebaseStep};
use crate::ops::LocalChanges;
use crate::runner::{CmdOutput, GitCli};

/// Commits que entrarían en una rama: cuántos son y los primeros, del más
/// nuevo al más antiguo.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitPreview {
    pub total: usize,
    /// `(sha, asunto)`, como mucho el límite pedido.
    pub commits: Vec<(Oid, String)>,
}

/// Pasos del rebase interactivo que unen `selected` en un solo commit con
/// `message`. `chain` son los commits de la base (excluida) a HEAD, del más
/// antiguo al más nuevo, y su primer elemento debe ser el seleccionado más
/// antiguo. Los seleccionados se juntan tras él (se reordenan si no eran
/// seguidos) y el resto sigue en su orden.
pub fn squash_steps(chain: &[Oid], selected: &[Oid], message: &str) -> Vec<RebaseStep> {
    let step = |action, commit, message: Option<&str>| RebaseStep {
        action,
        commit,
        message: message.map(str::to_owned),
    };
    let (picked, rest): (Vec<Oid>, Vec<Oid>) = chain.iter().partition(|c| selected.contains(c));
    let mut steps = Vec::with_capacity(chain.len());
    let mut picked = picked.into_iter();
    if let Some(first) = picked.next() {
        steps.push(step(RebaseAction::Reword, first, Some(message)));
    }
    steps.extend(picked.map(|c| step(RebaseAction::Fixup, c, None)));
    steps.extend(rest.into_iter().map(|c| step(RebaseAction::Pick, c, None)));
    steps
}

impl GitCli {
    /// Revierte `commits` (del más nuevo al más antiguo, el orden en que se
    /// deshacen). Si alguno es un merge se toma su primer padre (`-m 1`,
    /// que git acepta también en los commits normales).
    pub fn revert_many(&self, commits: &[Oid]) -> Result<CmdOutput> {
        if commits.is_empty() {
            return Ok(CmdOutput::default());
        }
        let mut args: Vec<String> = vec!["revert".into(), "--no-edit".into()];
        if commits
            .iter()
            .any(|c| self.resolve(&format!("{c}^2")).is_some())
        {
            args.extend(["-m".into(), "1".into()]);
        }
        args.extend(commits.iter().map(ToString::to_string));
        self.run(&args, None)
    }

    /// Parche en formato `format-patch` con `commits` (del más antiguo al
    /// más nuevo), uno tras otro y numerados: se aplica con `git am`.
    pub fn create_patch_series(&self, commits: &[Oid]) -> Result<String> {
        if commits.is_empty() {
            return Ok(String::new());
        }
        // Con `--no-walk=unsorted` format-patch los escribe en el orden
        // inverso al recibido.
        let mut args: Vec<String> = vec![
            "format-patch".into(),
            "--stdout".into(),
            "--no-walk=unsorted".into(),
            "--end-of-options".into(),
        ];
        args.extend(commits.iter().rev().map(ToString::to_string));
        Ok(self.run(&args, None)?.stdout)
    }

    /// Crea la rama `name` en `start`, cambia a ella y aplica `commits`
    /// encima (del más antiguo al más nuevo). Si la rama no se puede crear,
    /// no se aplica nada.
    pub fn cherry_pick_to_new_branch(
        &self,
        name: &str,
        start: &str,
        commits: &[Oid],
        changes: LocalChanges,
    ) -> Result<CmdOutput> {
        self.check_branch_name(name)?;
        let mut args = vec!["switch", "-q"];
        match changes {
            LocalChanges::Keep => {}
            LocalChanges::Discard => args.push("--discard-changes"),
            LocalChanges::Stash => {
                self.stash_for_branch_change()?;
            }
        }
        args.extend(["-c", name, "--end-of-options", start]);
        let switched = self.run(&args, None)?;
        let picked = self.cherry_pick(commits)?;
        Ok(CmdOutput {
            stdout: [switched.stdout, picked.stdout].concat(),
            stderr: [switched.stderr, picked.stderr].concat(),
        })
    }

    /// Commits alcanzables desde `to` que no lo son desde `from` (lo que
    /// entraría en `from` al fusionar `to`), con los `limit` más nuevos.
    pub fn commits_between(&self, from: &str, to: &str, limit: usize) -> Result<CommitPreview> {
        let range = format!("{from}..{to}");
        let count = self.run(&["rev-list", "--count", "--end-of-options", &range], None)?;
        let total = count
            .stdout
            .trim()
            .parse()
            .map_err(|_| GitError::Backend(format!("rev-list --count {range}")))?;
        let max = format!("--max-count={limit}");
        let log = self.run(
            &["log", "--format=%H%x1f%s", &max, "--end-of-options", &range],
            None,
        )?;
        let commits = log
            .stdout
            .lines()
            .filter_map(|line| {
                let (sha, subject) = line.split_once('\x1f')?;
                Some((sha.parse().ok()?, subject.to_owned()))
            })
            .collect();
        Ok(CommitPreview { total, commits })
    }

    /// Mensajes completos de `commits`, en el mismo orden.
    pub fn commit_messages(&self, commits: &[Oid]) -> Result<Vec<String>> {
        commits
            .iter()
            .map(|c| {
                let out = self.run(
                    &[
                        "log",
                        "-1",
                        "--format=%B",
                        "--end-of-options",
                        &c.to_string(),
                    ],
                    None,
                )?;
                Ok(out.stdout.trim_end().to_owned())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use freekraken_test_support::TestRepo;
    use pretty_assertions::assert_eq;

    use super::*;

    fn cli(repo: &TestRepo) -> GitCli {
        repo.isolated_env()
            .into_iter()
            .fold(GitCli::new(repo.path()).without_trash(), |git, (k, v)| {
                git.with_env(k, v)
            })
    }

    fn oid(sha: &str) -> Oid {
        sha.parse().unwrap()
    }

    fn subjects(repo: &TestRepo, range: &str) -> Vec<String> {
        repo.git(&["log", "--format=%s", range])
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn squash_steps_join_the_selection_after_the_oldest() {
        let [a, b, c, d] = [1u8, 2, 3, 4].map(|n| Oid::from_bytes(&[n; 20]).unwrap());
        let steps = squash_steps(&[a, b, c, d], &[a, c], "Unidos");
        let actions: Vec<_> = steps.iter().map(|s| (s.action, s.commit)).collect();
        assert_eq!(
            actions,
            vec![
                (RebaseAction::Reword, a),
                (RebaseAction::Fixup, c),
                (RebaseAction::Pick, b),
                (RebaseAction::Pick, d),
            ]
        );
        assert_eq!(steps[0].message.as_deref(), Some("Unidos"));
    }

    #[test]
    fn squashes_selected_commits_with_a_new_message() {
        let repo = TestRepo::new();
        let base = repo.commit("a.txt", "a\n", "Base");
        let one = repo.commit("b.txt", "b\n", "Uno");
        let two = repo.commit("c.txt", "c\n", "Dos");
        let three = repo.commit("d.txt", "d\n", "Tres");
        let git = cli(&repo);
        let chain = [oid(&one), oid(&two), oid(&three)];
        let steps = squash_steps(&chain, &[oid(&one), oid(&three)], "Uno y tres");
        git.rebase_interactive(&base, &steps).unwrap();
        assert_eq!(
            subjects(&repo, &format!("{base}..HEAD")),
            vec!["Dos", "Uno y tres"]
        );
        // El árbol final es el mismo.
        for file in ["b.txt", "c.txt", "d.txt"] {
            assert!(repo.path().join(file).exists());
        }
    }

    #[test]
    fn reverts_several_commits_newest_first() {
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        let one = repo.commit("b.txt", "b\n", "Uno");
        let two = repo.commit("c.txt", "c\n", "Dos");
        let git = cli(&repo);
        git.revert_many(&[oid(&two), oid(&one)]).unwrap();
        assert_eq!(
            subjects(&repo, "HEAD~2..HEAD"),
            vec!["Revert \"Uno\"", "Revert \"Dos\""]
        );
        assert!(!repo.path().join("b.txt").exists());
        assert!(!repo.path().join("c.txt").exists());
    }

    #[test]
    fn patch_series_keeps_the_given_order() {
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        let one = repo.commit("b.txt", "b\n", "Uno");
        repo.commit("c.txt", "c\n", "Dos");
        let three = repo.commit("d.txt", "d\n", "Tres");
        let git = cli(&repo);
        let patch = git.create_patch_series(&[oid(&one), oid(&three)]).unwrap();
        let subjects: Vec<_> = patch
            .lines()
            .filter(|l| l.starts_with("Subject:"))
            .collect();
        assert_eq!(
            subjects,
            vec!["Subject: [PATCH 1/2] Uno", "Subject: [PATCH 2/2] Tres"]
        );
    }

    #[test]
    fn cherry_picks_onto_a_new_branch() {
        let repo = TestRepo::new();
        let base = repo.commit("a.txt", "a\n", "Base");
        repo.branch("tema");
        repo.checkout("tema");
        let one = repo.commit("b.txt", "b\n", "Uno");
        let two = repo.commit("c.txt", "c\n", "Dos");
        let git = cli(&repo);
        git.cherry_pick_to_new_branch("copia", &base, &[oid(&one), oid(&two)], LocalChanges::Keep)
            .unwrap();
        assert_eq!(repo.current_branch(), "copia");
        assert_eq!(
            subjects(&repo, &format!("{base}..HEAD")),
            vec!["Dos", "Uno"]
        );
        // Un nombre no válido no cambia nada.
        assert!(
            git.cherry_pick_to_new_branch("no válida..", &base, &[oid(&one)], LocalChanges::Keep)
                .is_err()
        );
        assert_eq!(repo.current_branch(), "copia");
    }

    #[test]
    fn previews_the_commits_a_merge_would_bring() {
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        repo.branch("tema");
        repo.checkout("tema");
        repo.commit("b.txt", "b\n", "Uno");
        let two = repo.commit("c.txt", "c\n", "Dos");
        repo.checkout("main");
        let git = cli(&repo);
        let preview = git.commits_between("HEAD", "tema", 1).unwrap();
        assert_eq!(preview.total, 2);
        assert_eq!(preview.commits, vec![(oid(&two), "Dos".to_owned())]);
        assert_eq!(git.commits_between("tema", "HEAD", 5).unwrap().total, 0);
        assert_eq!(
            git.commit_messages(&[oid(&two)]).unwrap(),
            vec!["Dos".to_owned()]
        );
    }
}

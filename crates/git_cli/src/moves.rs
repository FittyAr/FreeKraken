//! Mover ramas y commits (OP-17): lo que se ofrece al soltar una rama o un
//! commit sobre otra rama o un commit del grafo. Avance rápido, mover una
//! rama que no es la actual y cherry-pick sobre otra rama.

use freekraken_git::{GitError, Oid, Result};

use crate::ops::LocalChanges;
use crate::runner::{CmdOutput, GitCli};

impl GitCli {
    /// Base común de `a` y `b`.
    pub fn merge_base(&self, a: &str, b: &str) -> Result<Oid> {
        let out = self.run(&["merge-base", "--end-of-options", a, b], None)?;
        out.stdout
            .trim()
            .parse()
            .map_err(|_| GitError::Backend(format!("sin base común entre {a} y {b}")))
    }

    /// `from` es antecesor estricto de `to`: se puede avanzar `from` hasta
    /// `to` sin fusionar.
    pub fn can_fast_forward(&self, from: &str, to: &str) -> bool {
        match (
            self.resolve(from),
            self.resolve(&format!("{to}^{{commit}}")),
        ) {
            (Some(a), Some(b)) => a != b && self.is_ancestor(&a.to_string(), &b.to_string()),
            _ => false,
        }
    }

    /// Avance rápido de la rama local `branch` hasta `to`. La actual se
    /// avanza con `merge --ff-only` (también el árbol de trabajo); otra, con
    /// `update-ref` comprobando su valor anterior.
    pub fn fast_forward(&self, branch: &str, to: &str) -> Result<CmdOutput> {
        self.check_branch_name(branch)?;
        let full = format!("refs/heads/{branch}");
        if self.symbolic_head().as_deref() == Some(full.as_str()) {
            return self.merge(to, crate::MergeMode::FastForwardOnly, None);
        }
        let old = self
            .resolve(&full)
            .ok_or_else(|| GitError::Backend(format!("no existe la rama {branch}")))?;
        let new = self
            .resolve(&format!("{to}^{{commit}}"))
            .ok_or_else(|| GitError::Backend(format!("no existe {to}")))?;
        if old == new {
            return Ok(CmdOutput::default());
        }
        if !self.is_ancestor(&old.to_string(), &new.to_string()) {
            return Err(GitError::Backend(format!(
                "{branch} no se puede avanzar hasta {to}: las ramas divergen"
            )));
        }
        self.update_ref(&full, Some(new), Some(old))
    }

    /// Mueve la rama `branch` (que no es la actual) a `to`. La actual se
    /// mueve con un reset.
    pub fn move_branch(&self, branch: &str, to: &str) -> Result<CmdOutput> {
        self.check_branch_name(branch)?;
        self.run(&["branch", "-f", "--end-of-options", branch, to], None)
    }

    /// Cambia a `branch` y aplica `commits` encima. Si el cambio de rama
    /// falla, no se aplica nada.
    pub fn cherry_pick_onto(
        &self,
        branch: &str,
        commits: &[Oid],
        changes: LocalChanges,
    ) -> Result<CmdOutput> {
        self.check_branch_name(branch)?;
        let switched = self.checkout(branch, false, changes)?;
        let picked = self.cherry_pick(commits)?;
        Ok(CmdOutput {
            stdout: [switched.stdout, picked.stdout].concat(),
            stderr: [switched.stderr, picked.stderr].concat(),
        })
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

    #[test]
    fn fast_forwards_the_current_branch_and_others() {
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        repo.branch("tema");
        repo.branch("otra");
        repo.checkout("tema");
        let tip = repo.commit("b.txt", "b\n", "En tema");
        repo.checkout("main");
        let git = cli(&repo);
        assert!(git.can_fast_forward("main", "tema"));
        assert!(!git.can_fast_forward("tema", "main"));
        assert!(!git.can_fast_forward("main", "main"));

        // La actual avanza con el árbol de trabajo.
        git.fast_forward("main", "tema").unwrap();
        assert_eq!(repo.head(), tip);
        assert!(repo.path().join("b.txt").exists());

        // Otra rama avanza sin cambiar de rama.
        git.fast_forward("otra", "tema").unwrap();
        assert_eq!(repo.git(&["rev-parse", "otra"]), tip);
        assert_eq!(repo.current_branch(), "main");

        // Si no avanza (la destino queda detrás), no se toca nada.
        repo.checkout("otra");
        repo.commit("c.txt", "c\n", "En otra");
        repo.checkout("main");
        let before = repo.git(&["rev-parse", "otra"]);
        assert!(!git.can_fast_forward("otra", "main"));
        assert!(git.fast_forward("otra", "main").is_err());
        assert_eq!(repo.git(&["rev-parse", "otra"]), before);
    }

    #[test]
    fn moves_a_branch_that_is_not_checked_out() {
        let repo = TestRepo::new();
        let base = repo.commit("a.txt", "a\n", "Base");
        repo.branch("tema");
        let tip = repo.commit("b.txt", "b\n", "Más");
        let git = cli(&repo);
        git.move_branch("tema", &tip).unwrap();
        assert_eq!(repo.git(&["rev-parse", "tema"]), tip);
        git.move_branch("tema", &base).unwrap();
        assert_eq!(repo.git(&["rev-parse", "tema"]), base);
        // La rama actual no se mueve así.
        assert!(git.move_branch("main", &base).is_err());
        assert_eq!(git.merge_base("main", "tema").unwrap().to_string(), base);
    }

    #[test]
    fn cherry_picks_onto_another_branch() {
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        repo.branch("tema");
        let picked = repo.commit("b.txt", "b\n", "Para copiar");
        let git = cli(&repo);
        git.cherry_pick_onto("tema", &[picked.parse().unwrap()], LocalChanges::Keep)
            .unwrap();
        assert_eq!(repo.current_branch(), "tema");
        assert_eq!(repo.git(&["log", "-1", "--format=%s"]), "Para copiar");
        assert_ne!(repo.head(), picked);
    }

    #[test]
    fn cherry_picks_merge_commits_against_their_first_parent() {
        let repo = TestRepo::new();
        repo.commit("a.txt", "a\n", "Base");
        repo.branch("destino");
        repo.branch("tema");
        repo.checkout("tema");
        repo.commit("t.txt", "t\n", "En tema");
        repo.checkout("main");
        repo.commit("m.txt", "m\n", "En main");
        let merge = repo.merge("tema", "Fusiona tema");
        repo.checkout("destino");
        let git = cli(&repo);
        git.cherry_pick(&[merge.parse().unwrap()]).unwrap();
        assert!(repo.path().join("t.txt").exists());
        assert!(!repo.path().join("m.txt").exists());
    }
}

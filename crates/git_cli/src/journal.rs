//! Fotos de las refs para deshacer y rehacer operaciones (docs/PLAN.md §4.5).
//!
//! Antes y después de cada operación que mueve refs se guarda un
//! [`RefState`]. Deshacer devuelve las refs locales y HEAD a la foto
//! anterior: mover la rama actual no toca el índice ni el árbol de trabajo,
//! así que deshacer un commit deja sus cambios preparados.

use std::collections::BTreeMap;

use freekraken_git::{GitError, Oid, Result};

use crate::ops::LocalChanges;
use crate::runner::GitCli;

/// A qué apunta HEAD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadRef {
    /// Rama (nombre completo, `refs/heads/main`).
    Branch(String),
    Detached(Oid),
}

/// Ramas y tags locales con su destino, y HEAD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefState {
    pub head: HeadRef,
    pub refs: BTreeMap<String, Oid>,
}

impl RefState {
    /// Refs que cambian de `self` a `other`: nombre, antes y después.
    pub fn changes(&self, other: &RefState) -> Vec<(String, Option<Oid>, Option<Oid>)> {
        let names: std::collections::BTreeSet<&String> =
            self.refs.keys().chain(other.refs.keys()).collect();
        names
            .into_iter()
            .filter_map(|name| {
                let before = self.refs.get(name).copied();
                let after = other.refs.get(name).copied();
                (before != after).then(|| (name.clone(), before, after))
            })
            .collect()
    }

    /// Si pasar de `self` a `other` no cambia nada.
    pub fn same_as(&self, other: &RefState) -> bool {
        self.head == other.head && self.changes(other).is_empty()
    }
}

impl GitCli {
    /// Foto de las refs locales y de HEAD.
    pub fn ref_state(&self) -> Result<RefState> {
        let out = self.run(
            &[
                "for-each-ref",
                "--format=%(objectname) %(refname)",
                "refs/heads",
                "refs/tags",
            ],
            None,
        )?;
        let refs = out
            .stdout
            .lines()
            .filter_map(|line| {
                let (oid, name) = line.split_once(' ')?;
                Some((name.to_owned(), oid.parse().ok()?))
            })
            .collect();
        let head = match self.symbolic_head() {
            Some(name) => HeadRef::Branch(name),
            None => HeadRef::Detached(
                self.head()
                    .ok_or_else(|| GitError::Backend("HEAD no apunta a ningún commit".into()))?,
            ),
        };
        Ok(RefState { head, refs })
    }

    /// Lleva las refs de `from` (el estado actual esperado) a `to`.
    ///
    /// Falla sin tocar nada si alguna ref afectada cambió desde `from`.
    pub fn restore_refs(&self, from: &RefState, to: &RefState) -> Result<()> {
        let current = self.ref_state()?;
        let changes = from.changes(to);
        let moved = changes
            .iter()
            .any(|(name, before, _)| current.refs.get(name).copied() != *before);
        if moved || current.head != from.head {
            return Err(GitError::Backend(
                "el repo cambió después de la operación; no se puede deshacer".into(),
            ));
        }
        // 1. Crear las refs que faltan (p. ej. la rama a la que se vuelve).
        for (name, before, after) in &changes {
            if before.is_none() {
                self.update_ref(name, *after, None)?;
            }
        }
        // 2. Mover HEAD.
        if to.head != from.head {
            match &to.head {
                HeadRef::Branch(name) => {
                    let short = name.strip_prefix("refs/heads/").unwrap_or(name);
                    self.checkout(short, false, LocalChanges::Keep)?;
                }
                HeadRef::Detached(oid) => {
                    self.checkout(&oid.to_string(), true, LocalChanges::Keep)?;
                }
            }
        }
        // 3. Mover y borrar el resto.
        for (name, before, after) in &changes {
            if before.is_some() {
                self.update_ref(name, *after, *before)?;
            }
        }
        Ok(())
    }

    /// Crea una rama local que sigue a `remote_branch` (`origin/x`) y cambia a ella.
    pub fn checkout_remote(&self, remote_branch: &str, changes: LocalChanges) -> Result<()> {
        let mut args = vec!["switch", "-q", "--track"];
        match changes {
            LocalChanges::Keep => {}
            LocalChanges::Discard => args.push("--discard-changes"),
            LocalChanges::Stash => {
                self.stash_for_branch_change()?;
            }
        }
        args.extend(["--end-of-options", remote_branch]);
        self.run(&args, None).map(drop)
    }
}

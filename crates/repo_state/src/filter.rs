//! Ocultar y «solo» de ramas, remotos, tags y stashes (GRAPH-11).
//!
//! Solo afecta a la vista: el grafo se recorre desde las refs visibles y las
//! ocultas pierden su etiqueta. El panel izquierdo sigue mostrándolas todas.

use std::collections::BTreeSet;

use freekraken_git::{Head, Oid, RefsSnapshot};

/// Una ref o un grupo de refs que se puede ocultar o dejar solo.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RefKey {
    Local(String),
    /// Todas las ramas locales (sección «Local» del panel).
    AllLocals,
    /// Rama de un remoto: `(remoto, rama)`.
    Remote(String, String),
    /// Todas las ramas de un remoto.
    WholeRemote(String),
    /// Todas las ramas remotas (sección «Remotos» del panel).
    AllRemotes,
    Tag(String),
    AllTags,
    /// Un stash, por su commit.
    Stash(Oid),
    Stashes,
}

impl RefKey {
    /// Commit al que apunta hoy la ref (las de grupo no tienen uno).
    pub fn target(&self, refs: &RefsSnapshot) -> Option<Oid> {
        match self {
            RefKey::Local(name) => refs
                .branches
                .iter()
                .find(|b| &b.name == name)
                .map(|b| b.target),
            RefKey::Remote(remote, name) => refs
                .remote_branches
                .iter()
                .find(|b| &b.remote == remote && &b.name == name)
                .map(|b| b.target),
            RefKey::Tag(name) => refs.tags.iter().find(|t| &t.name == name).map(|t| t.target),
            RefKey::Stash(oid) => Some(*oid),
            RefKey::AllLocals
            | RefKey::WholeRemote(_)
            | RefKey::AllRemotes
            | RefKey::AllTags
            | RefKey::Stashes => None,
        }
    }
}

/// Qué refs se muestran en el grafo.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefFilter {
    pub hidden: BTreeSet<RefKey>,
    /// Si no está vacío, solo se muestran estas.
    pub solo: BTreeSet<RefKey>,
    /// Vista enfocada (GRAPH-13): solo la rama actual, la principal y las
    /// remotas que siguen.
    pub focused: bool,
}

impl RefFilter {
    pub fn is_active(&self) -> bool {
        !self.hidden.is_empty() || !self.solo.is_empty() || self.focused
    }

    pub fn is_hidden(&self, key: &RefKey) -> bool {
        self.hidden.contains(key)
    }

    pub fn is_solo(&self, key: &RefKey) -> bool {
        self.solo.contains(key)
    }

    /// Oculta o vuelve a mostrar `key`. Ocultar quita el «solo».
    pub fn toggle_hidden(&mut self, key: RefKey) {
        if !self.hidden.remove(&key) {
            self.solo.remove(&key);
            self.hidden.insert(key);
        }
    }

    /// Añade o quita `key` del «solo». Dejarla sola la vuelve visible.
    pub fn toggle_solo(&mut self, key: RefKey) {
        if !self.solo.remove(&key) {
            self.hidden.remove(&key);
            self.solo.insert(key);
        }
    }

    /// Muestra todo otra vez.
    pub fn clear(&mut self) {
        self.hidden.clear();
        self.solo.clear();
        self.focused = false;
    }

    fn visible(&self, keys: &[RefKey]) -> bool {
        if self.solo.is_empty() {
            !keys.iter().any(|k| self.hidden.contains(k))
        } else {
            keys.iter().any(|k| self.solo.contains(k))
                && !keys.iter().any(|k| self.hidden.contains(k))
        }
    }

    pub fn local_visible(&self, name: &str) -> bool {
        self.visible(&[RefKey::Local(name.to_owned()), RefKey::AllLocals])
    }

    pub fn remote_visible(&self, remote: &str, name: &str) -> bool {
        self.visible(&[
            RefKey::Remote(remote.to_owned(), name.to_owned()),
            RefKey::WholeRemote(remote.to_owned()),
            RefKey::AllRemotes,
        ])
    }

    pub fn tag_visible(&self, name: &str) -> bool {
        self.visible(&[RefKey::Tag(name.to_owned()), RefKey::AllTags])
    }

    pub fn stash_visible(&self, oid: Oid) -> bool {
        self.visible(&[RefKey::Stash(oid), RefKey::Stashes])
    }

    /// Ramas de la vista enfocada: la actual, la principal del remoto, la
    /// local que la sigue y los upstreams de ambas. Los tags y stashes se
    /// quedan, pero solo se ven los que caen en esas ramas.
    fn focus(refs: &mut RefsSnapshot) {
        let main = refs.default_branch(&["upstream", "origin"]);
        let short = main.as_deref().and_then(|m| m.split_once('/')).map(|m| m.1);
        refs.branches.retain(|b| {
            b.is_head
                || main
                    .as_deref()
                    .is_some_and(|m| b.upstream.as_deref() == Some(m))
                || short.map_or(matches!(b.name.as_str(), "main" | "master"), |s| {
                    b.name == s
                })
        });
        let upstreams: BTreeSet<String> = refs
            .branches
            .iter()
            .filter_map(|b| b.upstream.clone())
            .chain(main)
            .collect();
        refs.remote_branches
            .retain(|r| upstreams.contains(&r.short_name()));
    }

    /// Copia de `refs` sin las ramas, tags y stashes ocultos.
    pub fn apply(&self, refs: &RefsSnapshot) -> RefsSnapshot {
        let mut out = refs.clone();
        out.branches.retain(|b| self.local_visible(&b.name));
        out.remote_branches
            .retain(|r| self.remote_visible(&r.remote, &r.name));
        out.tags.retain(|t| self.tag_visible(&t.name));
        out.stashes.retain(|s| self.stash_visible(s.oid));
        if self.focused {
            Self::focus(&mut out);
        }
        out
    }

    /// Puntas desde las que recorrer el grafo. HEAD entra siempre, salvo en
    /// modo «solo» si su rama no está entre las elegidas.
    pub fn tips(&self, refs: &RefsSnapshot) -> Vec<Oid> {
        let mut visible = self.apply(refs);
        if self.focused {
            // Un tag o un stash de otra rama no la trae de vuelta.
            visible.tags.clear();
            visible.stashes.clear();
        }
        let head_visible = match &refs.head {
            _ if self.solo.is_empty() => true,
            Head::Branch { name, .. } => self.local_visible(name),
            Head::Detached(_) => false,
        };
        let mut tips = visible.tips();
        if !head_visible && let Some(head) = refs.head.oid() {
            let from_branches = visible.branches.iter().any(|b| b.target == head)
                || visible.remote_branches.iter().any(|b| b.target == head)
                || visible.tags.iter().any(|t| t.target == head);
            if !from_branches {
                tips.retain(|oid| *oid != head);
            }
        }
        // Los stashes visibles necesitan su commit base en el grafo.
        for stash in &visible.stashes {
            if !tips.contains(&stash.base) {
                tips.push(stash.base);
            }
        }
        tips
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freekraken_git::{Branch, RemoteBranch, Tag};
    use pretty_assertions::assert_eq;

    fn oid(n: u8) -> Oid {
        Oid::from_bytes(&[n; 20]).unwrap()
    }

    fn refs() -> RefsSnapshot {
        RefsSnapshot {
            head: Head::Branch {
                name: "main".into(),
                oid: Some(oid(1)),
            },
            branches: vec![
                Branch {
                    name: "main".into(),
                    target: oid(1),
                    upstream: None,
                    ahead_behind: None,
                    is_head: true,
                },
                Branch {
                    name: "dev".into(),
                    target: oid(2),
                    upstream: None,
                    ahead_behind: None,
                    is_head: false,
                },
            ],
            remote_branches: vec![RemoteBranch {
                remote: "origin".into(),
                name: "main".into(),
                target: oid(3),
            }],
            tags: vec![Tag {
                name: "v1".into(),
                target: oid(4),
                annotated: false,
                message: None,
            }],
            stashes: vec![],
            remotes: vec![],
            worktrees: vec![],
            submodules: vec![],
            extra: freekraken_git::ExtraRefs::default(),
        }
    }

    #[test]
    fn hiding_removes_tips() {
        let mut filter = RefFilter::default();
        assert_eq!(filter.tips(&refs()), vec![oid(1), oid(2), oid(3), oid(4)]);
        filter.toggle_hidden(RefKey::Local("dev".into()));
        filter.toggle_hidden(RefKey::WholeRemote("origin".into()));
        filter.toggle_hidden(RefKey::AllTags);
        assert_eq!(filter.tips(&refs()), vec![oid(1)]);
        let visible = filter.apply(&refs());
        assert_eq!(visible.branches.len(), 1);
        assert!(visible.remote_branches.is_empty() && visible.tags.is_empty());
        filter.toggle_hidden(RefKey::AllTags);
        assert!(filter.tag_visible("v1"));
    }

    #[test]
    fn solo_keeps_only_the_chosen_refs() {
        let mut filter = RefFilter::default();
        filter.toggle_solo(RefKey::Local("dev".into()));
        // HEAD (main) no está entre las elegidas: no se recorre.
        assert_eq!(filter.tips(&refs()), vec![oid(2)]);
        filter.toggle_solo(RefKey::Local("main".into()));
        assert_eq!(filter.tips(&refs()), vec![oid(1), oid(2)]);
        // Ocultar quita el solo.
        filter.toggle_hidden(RefKey::Local("dev".into()));
        assert!(!filter.is_solo(&RefKey::Local("dev".into())));
        assert_eq!(filter.tips(&refs()), vec![oid(1)]);
        filter.clear();
        assert!(!filter.is_active());
    }

    #[test]
    fn whole_sections_hide_and_solo() {
        let mut filter = RefFilter::default();
        filter.toggle_hidden(RefKey::AllRemotes);
        assert!(!filter.remote_visible("origin", "main"));
        assert_eq!(filter.tips(&refs()), vec![oid(1), oid(2), oid(4)]);
        filter.toggle_hidden(RefKey::AllRemotes);
        // «Solo» en la sección local: las ramas locales y nada más.
        filter.toggle_solo(RefKey::AllLocals);
        assert_eq!(filter.tips(&refs()), vec![oid(1), oid(2)]);
        // Una rama oculta dentro de la sección sigue oculta.
        filter.toggle_hidden(RefKey::Local("dev".into()));
        assert_eq!(filter.tips(&refs()), vec![oid(1)]);
    }
}

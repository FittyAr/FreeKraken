use std::collections::HashMap;
use std::path::PathBuf;

use crate::Oid;

/// Hacia dónde apunta HEAD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Head {
    /// En una rama. `oid` es `None` si la rama aún no tiene commits.
    Branch {
        name: String,
        oid: Option<Oid>,
    },
    Detached(Oid),
}

impl Head {
    pub fn oid(&self) -> Option<Oid> {
        match self {
            Head::Branch { oid, .. } => *oid,
            Head::Detached(oid) => Some(*oid),
        }
    }

    pub fn branch_name(&self) -> Option<&str> {
        match self {
            Head::Branch { name, .. } => Some(name),
            Head::Detached(_) => None,
        }
    }
}

/// Rama local.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    /// Nombre corto (`feature/x`).
    pub name: String,
    pub target: Oid,
    /// Upstream como nombre corto de rama remota (`origin/feature/x`).
    pub upstream: Option<String>,
    /// Commits por delante y por detrás del upstream.
    pub ahead_behind: Option<(u32, u32)>,
    pub is_head: bool,
}

/// Rama remota.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBranch {
    pub remote: String,
    /// Nombre dentro del remoto (`feature/x`).
    pub name: String,
    pub target: Oid,
}

impl RemoteBranch {
    /// `origin/feature/x`.
    pub fn short_name(&self) -> String {
        format!("{}/{}", self.remote, self.name)
    }
}

/// Tag, con el commit al que apunta ya resuelto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    pub target: Oid,
    pub annotated: bool,
    /// Anotación (recortada si es muy larga), en los anotados.
    pub message: Option<String>,
}

/// Entrada del stash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stash {
    pub index: usize,
    pub message: String,
    pub oid: Oid,
    /// Commit sobre el que se creó.
    pub base: Oid,
    pub time: i64,
}

/// Remoto configurado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    pub url: Option<String>,
    /// Rama principal según `refs/remotes/<remoto>/HEAD`, si está puesta.
    pub default_branch: Option<String>,
}

/// Worktree (el principal y los enlazados).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: Option<Oid>,
    pub is_main: bool,
    pub locked: bool,
}

/// Submódulo declarado en `.gitmodules`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submodule {
    pub name: String,
    pub path: PathBuf,
    pub url: Option<String>,
    /// Commit registrado en el árbol de HEAD.
    pub head: Option<Oid>,
}

/// Refs que no son ramas ni tags (GRAPH-22).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtraRefs {
    /// Las de `git maintenance` (`refs/prefetch/remotes/<remoto>/<rama>`):
    /// lo último que se trajo en segundo plano, sin tocar las remotas.
    pub prefetch: Vec<RemoteBranch>,
    /// Las de notes (`refs/notes/*`) con los commits que tienen nota.
    pub notes: Vec<NotesRef>,
}

/// Una ref de notes y los commits anotados en ella.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotesRef {
    /// Nombre corto: `commits` para `refs/notes/commits`.
    pub name: String,
    pub annotated: Vec<Oid>,
}

/// Nota de un commit (`git notes`), con la ref en la que está.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitNote {
    /// Nombre corto de la ref de notes (`commits`).
    pub notes_ref: String,
    pub text: String,
}

/// Todas las referencias del repo en un momento dado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefsSnapshot {
    pub head: Head,
    pub branches: Vec<Branch>,
    pub remote_branches: Vec<RemoteBranch>,
    pub tags: Vec<Tag>,
    pub stashes: Vec<Stash>,
    pub remotes: Vec<Remote>,
    pub worktrees: Vec<Worktree>,
    pub submodules: Vec<Submodule>,
    /// Prefetch y notes (GRAPH-22).
    pub extra: ExtraRefs,
}

/// Tipo de etiqueta de ref en el grafo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RefKind {
    /// HEAD desacoplado.
    Head,
    LocalBranch,
    RemoteBranch,
    Tag,
    /// Rama remota traída por `git maintenance` (`refs/prefetch/…`).
    Prefetch,
    /// El commit tiene una nota (`refs/notes/…`).
    Notes,
}

/// Etiqueta que se pinta junto a un commit del grafo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefLabel {
    pub kind: RefKind,
    /// Texto visible: `main`, `origin/main`, `v1.0`.
    pub name: String,
    /// Para ramas locales con una remota en el mismo commit: el remoto (`origin`).
    pub merged_remote: Option<String>,
    pub is_head: bool,
}

impl RefsSnapshot {
    /// Remoto y nombre de la rama publicada que sigue la rama local `name`,
    /// si existe.
    pub fn published_branch(&self, name: &str) -> Option<(String, String)> {
        let upstream = self
            .branches
            .iter()
            .find(|b| b.name == name)?
            .upstream
            .as_ref()?;
        self.remote_branches
            .iter()
            .find(|r| r.short_name() == *upstream)
            .map(|r| (r.remote.clone(), r.name.clone()))
    }

    /// Puntas para recorrer el grafo: HEAD, ramas, remotos y tags.
    pub fn tips(&self) -> Vec<Oid> {
        let mut tips: Vec<Oid> = self.head.oid().into_iter().collect();
        tips.extend(self.branches.iter().map(|b| b.target));
        tips.extend(self.remote_branches.iter().map(|b| b.target));
        tips.extend(self.tags.iter().map(|t| t.target));
        let mut seen = std::collections::HashSet::new();
        tips.retain(|oid| seen.insert(*oid));
        tips
    }

    /// Rama principal (`origin/main`) del primero de los remotos `preferred`
    /// que exista, o del primer remoto: la que dice el propio remoto
    /// (`origin/HEAD`) o, si no se sabe, la primera de los nombres
    /// habituales.
    pub fn default_branch(&self, preferred: &[&str]) -> Option<String> {
        let remote = preferred
            .iter()
            .find_map(|name| self.remotes.iter().find(|r| r.name == *name))
            .or_else(|| self.remotes.first())?;
        remote
            .default_branch
            .as_deref()
            .into_iter()
            .chain(["main", "master", "trunk", "develop"])
            .find_map(|name| {
                self.remote_branches
                    .iter()
                    .find(|b| b.remote == remote.name && b.name == name)
                    .map(RemoteBranch::short_name)
            })
    }

    /// Nombres cortos que Git no resuelve de forma única (GRAPH-22): una
    /// rama local que se llama igual que un tag (`v1.0`) o que una rama
    /// remota (`origin/main`). `git checkout v1.0` o `git log origin/main`
    /// eligen una de ellas y avisan de la ambigüedad.
    pub fn ambiguous_names(&self) -> std::collections::HashSet<String> {
        let mut seen: HashMap<&str, u8> = HashMap::new();
        let names = self
            .branches
            .iter()
            .map(|b| b.name.clone())
            .chain(self.tags.iter().map(|t| t.name.clone()))
            .chain(
                self.remote_branches
                    .iter()
                    .filter(|r| r.name != "HEAD")
                    .map(RemoteBranch::short_name),
            )
            .collect::<Vec<_>>();
        for name in &names {
            *seen.entry(name.as_str()).or_default() += 1;
        }
        seen.into_iter()
            .filter(|(_, count)| *count > 1)
            .map(|(name, _)| name.to_owned())
            .collect()
    }

    /// Etiquetas de prefetch y de notes por commit (GRAPH-22), aparte de
    /// [`Self::labels`]: no dan dueño a las ramas del grafo y se pueden
    /// ocultar. Las de notes se ponen en el commit anotado.
    pub fn extra_labels(&self) -> HashMap<Oid, Vec<RefLabel>> {
        let mut map: HashMap<Oid, Vec<RefLabel>> = HashMap::new();
        for r in &self.extra.prefetch {
            map.entry(r.target).or_default().push(RefLabel {
                kind: RefKind::Prefetch,
                name: format!("prefetch/{}", r.short_name()),
                merged_remote: None,
                is_head: false,
            });
        }
        for notes in &self.extra.notes {
            let name = if notes.name == "commits" {
                "notes".to_owned()
            } else {
                format!("notes/{}", notes.name)
            };
            for oid in &notes.annotated {
                map.entry(*oid).or_default().push(RefLabel {
                    kind: RefKind::Notes,
                    name: name.clone(),
                    merged_remote: None,
                    is_head: false,
                });
            }
        }
        for labels in map.values_mut() {
            labels.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.name.cmp(&b.name)));
        }
        map
    }

    /// Etiquetas por commit, ordenadas: HEAD, local, remota, tag.
    ///
    /// Una rama local y su upstream en el mismo commit se combinan en una sola
    /// etiqueta con `merged_remote`.
    pub fn labels(&self) -> HashMap<Oid, Vec<RefLabel>> {
        let mut map: HashMap<Oid, Vec<RefLabel>> = HashMap::new();

        if let Head::Detached(oid) = self.head {
            map.entry(oid).or_default().push(RefLabel {
                kind: RefKind::Head,
                name: "HEAD".to_owned(),
                merged_remote: None,
                is_head: true,
            });
        }

        let mut merged = std::collections::HashSet::new();
        for b in &self.branches {
            let merged_remote = b.upstream.as_ref().and_then(|up| {
                self.remote_branches
                    .iter()
                    .find(|r| r.short_name() == *up && r.target == b.target)
                    .map(|r| {
                        merged.insert(r.short_name());
                        r.remote.clone()
                    })
            });
            map.entry(b.target).or_default().push(RefLabel {
                kind: RefKind::LocalBranch,
                name: b.name.clone(),
                merged_remote,
                is_head: b.is_head,
            });
        }
        for r in &self.remote_branches {
            let short = r.short_name();
            if r.name == "HEAD" || merged.contains(&short) {
                continue;
            }
            map.entry(r.target).or_default().push(RefLabel {
                kind: RefKind::RemoteBranch,
                name: short,
                merged_remote: None,
                is_head: false,
            });
        }
        for t in &self.tags {
            map.entry(t.target).or_default().push(RefLabel {
                kind: RefKind::Tag,
                name: t.name.clone(),
                merged_remote: None,
                is_head: false,
            });
        }
        for labels in map.values_mut() {
            labels.sort_by(|a, b| {
                b.is_head
                    .cmp(&a.is_head)
                    .then(a.kind.cmp(&b.kind))
                    .then_with(|| a.name.cmp(&b.name))
            });
        }
        map
    }
}

/// Arregla lo que Git no acepta en un nombre de rama y que alguien escribe
/// sin querer: los espacios pasan a guiones, se quitan los caracteres
/// prohibidos (`~ ^ : ? * [ \` y de control), las barras y puntos repetidos
/// o en los extremos y el `.lock` final. Lo que siga siendo inválido lo
/// rechaza Git al crear la rama.
pub fn sanitize_branch_name(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.trim().chars() {
        let c = if c.is_whitespace() { '-' } else { c };
        if c.is_control() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\') {
            continue;
        }
        // Sin «..», «//», «--» seguidos ni «@{».
        let repeated = matches!(c, '.' | '/' | '-') && out.ends_with(c);
        if repeated || (c == '{' && out.ends_with('@')) {
            continue;
        }
        // Ningún componente empieza por punto.
        if c == '.' && (out.is_empty() || out.ends_with('/')) {
            continue;
        }
        out.push(c);
    }
    loop {
        let trimmed = out
            .trim_start_matches(['-', '/'])
            .trim_end_matches(['/', '.'])
            .trim_end_matches(".lock");
        if trimmed.len() == out.len() {
            break;
        }
        out = trimmed.to_owned();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn oid(n: u8) -> Oid {
        Oid::from_bytes(&[n; 20]).unwrap()
    }

    fn snapshot() -> RefsSnapshot {
        RefsSnapshot {
            head: Head::Branch {
                name: "main".into(),
                oid: Some(oid(1)),
            },
            branches: vec![
                Branch {
                    name: "main".into(),
                    target: oid(1),
                    upstream: Some("origin/main".into()),
                    ahead_behind: Some((0, 0)),
                    is_head: true,
                },
                Branch {
                    name: "dev".into(),
                    target: oid(2),
                    upstream: Some("origin/dev".into()),
                    ahead_behind: Some((1, 0)),
                    is_head: false,
                },
            ],
            remote_branches: vec![
                RemoteBranch {
                    remote: "origin".into(),
                    name: "main".into(),
                    target: oid(1),
                },
                RemoteBranch {
                    remote: "origin".into(),
                    name: "dev".into(),
                    target: oid(3),
                },
                RemoteBranch {
                    remote: "origin".into(),
                    name: "HEAD".into(),
                    target: oid(1),
                },
            ],
            tags: vec![Tag {
                name: "v1".into(),
                target: oid(1),
                annotated: true,
                message: None,
            }],
            stashes: vec![],
            remotes: vec![],
            worktrees: vec![],
            submodules: vec![],
            extra: ExtraRefs::default(),
        }
    }

    #[test]
    fn ambiguous_names_collide_across_namespaces() {
        let mut refs = snapshot();
        assert!(refs.ambiguous_names().is_empty());
        refs.branches.push(Branch {
            name: "v1".into(),
            target: oid(4),
            upstream: None,
            ahead_behind: None,
            is_head: false,
        });
        refs.branches.push(Branch {
            name: "origin/dev".into(),
            target: oid(5),
            upstream: None,
            ahead_behind: None,
            is_head: false,
        });
        let mut names: Vec<String> = refs.ambiguous_names().into_iter().collect();
        names.sort();
        assert_eq!(names, ["origin/dev", "v1"]);
    }

    #[test]
    fn merges_local_and_remote_on_same_commit() {
        let labels = snapshot().labels();
        let on_main: Vec<_> = labels[&oid(1)]
            .iter()
            .map(|l| (l.kind, l.name.as_str(), l.merged_remote.as_deref()))
            .collect();
        assert_eq!(
            on_main,
            vec![
                (RefKind::LocalBranch, "main", Some("origin")),
                (RefKind::Tag, "v1", None),
            ]
        );
        assert_eq!(labels[&oid(3)][0].name, "origin/dev");
        assert_eq!(labels[&oid(2)][0].merged_remote, None);
    }

    #[test]
    fn tips_are_deduplicated() {
        assert_eq!(snapshot().tips(), vec![oid(1), oid(2), oid(3)]);
    }
}

#[cfg(test)]
mod default_branch_tests {
    use crate::{Head, RefsSnapshot, Remote, RemoteBranch};

    fn refs(remotes: &[&str], branches: &[(&str, &str)]) -> RefsSnapshot {
        RefsSnapshot {
            head: Head::Detached(crate::Oid::ZERO),
            branches: Vec::new(),
            remote_branches: branches
                .iter()
                .map(|(remote, name)| RemoteBranch {
                    remote: (*remote).into(),
                    name: (*name).into(),
                    target: crate::Oid::ZERO,
                })
                .collect(),
            tags: Vec::new(),
            stashes: Vec::new(),
            remotes: remotes
                .iter()
                .map(|name| Remote {
                    default_branch: None,
                    name: (*name).into(),
                    url: None,
                })
                .collect(),
            worktrees: Vec::new(),
            submodules: Vec::new(),
            extra: crate::ExtraRefs::default(),
        }
    }

    #[test]
    fn forks_update_from_upstream() {
        let fork = refs(
            &["origin", "upstream"],
            &[("origin", "main"), ("upstream", "master")],
        );
        assert_eq!(
            fork.default_branch(&["origin"]).as_deref(),
            Some("origin/main")
        );
        assert_eq!(
            fork.default_branch(&["upstream", "origin"]).as_deref(),
            Some("upstream/master")
        );
        let mut named = fork.clone();
        named.remote_branches.push(RemoteBranch {
            remote: "origin".into(),
            name: "produccion".into(),
            target: crate::Oid::ZERO,
        });
        named.remotes[0].default_branch = Some("produccion".into());
        assert_eq!(
            named.default_branch(&["origin"]).as_deref(),
            Some("origin/produccion")
        );
        let plain = refs(&["otro"], &[("otro", "develop")]);
        assert_eq!(
            plain.default_branch(&["upstream", "origin"]).as_deref(),
            Some("otro/develop")
        );
        assert_eq!(refs(&[], &[]).default_branch(&["origin"]), None);
    }
}

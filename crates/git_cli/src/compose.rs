//! Repartir lo preparado en varios commits.
//!
//! Cada commit se arma en un índice temporal (`GIT_INDEX_FILE`) que parte de
//! `HEAD` y recibe, de los archivos de su grupo, la versión preparada del
//! índice real. Así el árbol de trabajo y los cambios sin preparar no se
//! tocan, y los hooks y la firma de `git commit` siguen funcionando. Al
//! terminar, el índice real coincide con el último commit en esos archivos:
//! ya no queda nada preparado.
//!
//! Un archivo de texto modificado con varios bloques (hunks) se puede
//! repartir por bloques. Para cada commit, el archivo parte de su versión
//! en el `HEAD` del principio y recibe con `git apply --cached` todos sus
//! bloques asignados hasta ese commit (con la numeración de líneas de partida,
//! que sigue valiendo); cuando ya están todos, se toma la versión
//! preparada tal cual.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use freekraken_git::{GitError, Oid, Result};

use crate::{CommitOptions, GitCli};

/// Un bloque (hunk) de un archivo preparado: su posición, desde 0, entre
/// los bloques del archivo.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HunkRef {
    pub path: PathBuf,
    pub index: usize,
}

/// Un commit de la división: su mensaje, los archivos que entran enteros y
/// los bloques sueltos de otros archivos (rutas relativas a la raíz).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommitGroup {
    pub message: String,
    pub paths: Vec<PathBuf>,
    pub hunks: Vec<HunkRef>,
}

/// Un archivo preparado y su diff partido en bloques.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedFile {
    pub path: PathBuf,
    /// Cabecera del diff (`diff --git`, `---`, `+++`…), hasta el primer
    /// bloque.
    pub header: String,
    /// Cada bloque, desde su línea `@@`, con su salto de línea final.
    pub hunks: Vec<String>,
    /// Se puede repartir por bloques: texto modificado (ni nuevo, ni
    /// borrado, ni binario) con más de un bloque.
    pub splittable: bool,
}

impl StagedFile {
    /// Parte la salida de `git diff` de un archivo.
    fn parse(path: PathBuf, diff: &str) -> Self {
        let mut header = String::new();
        let mut hunks: Vec<String> = Vec::new();
        for line in diff.split_inclusive('\n') {
            if line.starts_with("@@") {
                hunks.push(line.to_owned());
            } else if let Some(hunk) = hunks.last_mut() {
                hunk.push_str(line);
            } else {
                header.push_str(line);
            }
        }
        let whole_only = header.lines().any(|line| {
            line.starts_with("new file mode")
                || line.starts_with("deleted file mode")
                || line.starts_with("Binary files")
                || line.starts_with("GIT binary patch")
        });
        let splittable = !whole_only && hunks.len() > 1;
        Self {
            path,
            header,
            hunks,
            splittable,
        }
    }

    /// Bloques que cuenta la validación: los del diff si se puede repartir;
    /// si no, ninguno (el archivo va entero).
    pub fn hunk_count(&self) -> usize {
        if self.splittable { self.hunks.len() } else { 0 }
    }

    /// Parche con solo los bloques `indices` (en orden).
    fn patch(&self, indices: &[usize]) -> String {
        let mut out = self.header.clone();
        for ix in indices {
            if let Some(hunk) = self.hunks.get(*ix) {
                out.push_str(hunk);
                if !hunk.ends_with('\n') {
                    out.push('\n');
                }
            }
        }
        out
    }
}

/// Por qué no se puede aplicar una división.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupsError {
    Empty,
    MissingMessage,
    NoFiles,
    NotStaged(String),
    Repeated(String),
    Missing(String),
    /// Un bloque de un archivo que no se puede repartir (o que no existe).
    BadHunk(String),
}

impl std::fmt::Display for GroupsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "no hay commits en la propuesta"),
            Self::MissingMessage => write!(f, "un commit no tiene mensaje"),
            Self::NoFiles => write!(f, "un commit no tiene archivos"),
            Self::NotStaged(path) => write!(f, "{path} no está preparado"),
            Self::Repeated(path) => write!(f, "{path} aparece en más de un commit"),
            Self::Missing(path) => {
                write!(f, "{path} está preparado pero no aparece en ningún commit")
            }
            Self::BadHunk(hunk) => write!(f, "el bloque {hunk} no existe o no se puede separar"),
        }
    }
}

impl std::error::Error for GroupsError {}

/// Comprueba que `groups` reparta exactamente lo de `staged`: cada archivo
/// entero en un solo commit, o cada uno de sus bloques en un solo commit
/// (sin que el archivo aparezca además entero), y nada de más.
pub fn check_groups(
    groups: &[CommitGroup],
    staged: &[StagedFile],
) -> std::result::Result<(), GroupsError> {
    if groups.is_empty() {
        return Err(GroupsError::Empty);
    }
    let files: BTreeMap<&Path, &StagedFile> =
        staged.iter().map(|f| (f.path.as_path(), f)).collect();
    let mut whole = BTreeSet::new();
    let mut parts: BTreeSet<(&Path, usize)> = BTreeSet::new();
    for group in groups {
        if group.message.trim().is_empty() {
            return Err(GroupsError::MissingMessage);
        }
        if group.paths.is_empty() && group.hunks.is_empty() {
            return Err(GroupsError::NoFiles);
        }
        for path in &group.paths {
            let name = || path.display().to_string();
            if !files.contains_key(path.as_path()) {
                return Err(GroupsError::NotStaged(name()));
            }
            if !whole.insert(path.as_path()) || parts.iter().any(|(p, _)| *p == path.as_path()) {
                return Err(GroupsError::Repeated(name()));
            }
        }
        for hunk in &group.hunks {
            let name = || format!("{}#{}", hunk.path.display(), hunk.index + 1);
            let Some(file) = files.get(hunk.path.as_path()) else {
                return Err(GroupsError::NotStaged(hunk.path.display().to_string()));
            };
            if hunk.index >= file.hunk_count() {
                return Err(GroupsError::BadHunk(name()));
            }
            if whole.contains(hunk.path.as_path())
                || !parts.insert((hunk.path.as_path(), hunk.index))
            {
                return Err(GroupsError::Repeated(name()));
            }
        }
    }
    for file in staged {
        let path = file.path.as_path();
        if whole.contains(path) {
            continue;
        }
        let assigned = parts.iter().filter(|(p, _)| *p == path).count();
        if assigned == 0 {
            return Err(GroupsError::Missing(path.display().to_string()));
        }
        if let Some(ix) = (0..file.hunk_count()).find(|ix| !parts.contains(&(path, *ix))) {
            return Err(GroupsError::Missing(format!(
                "{}#{}",
                path.display(),
                ix + 1
            )));
        }
    }
    Ok(())
}

impl GitCli {
    /// Archivos preparados, relativos a la raíz. Un renombrado aparece como
    /// el archivo borrado y el nuevo, para poder repartirlos.
    pub fn staged_paths(&self) -> Result<Vec<PathBuf>> {
        let out = self.run(
            &["diff", "--cached", "--name-only", "--no-renames", "-z"],
            None,
        )?;
        Ok(out
            .stdout
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .collect())
    }

    /// Archivos preparados con su diff partido en bloques.
    pub fn staged_files(&self) -> Result<Vec<StagedFile>> {
        self.staged_paths()?
            .into_iter()
            .map(|path| {
                let name = path.to_string_lossy().into_owned();
                let diff = self
                    .run(
                        &[
                            "-c",
                            "core.quotepath=false",
                            "diff",
                            "--cached",
                            "--no-color",
                            "--no-ext-diff",
                            "--no-renames",
                            "--binary",
                            "--unified=3",
                            "--",
                            &name,
                        ],
                        None,
                    )?
                    .stdout;
                Ok(StagedFile::parse(path, &diff))
            })
            .collect()
    }

    /// Crea un commit por grupo, en orden, con la versión preparada de sus
    /// archivos (o de sus bloques). Devuelve los commits creados.
    pub fn commit_staged_in_groups(
        &self,
        groups: &[CommitGroup],
        options: &CommitOptions,
    ) -> Result<Vec<Oid>> {
        let staged = self.staged_files()?;
        check_groups(groups, &staged).map_err(|err| GitError::Backend(err.to_string()))?;
        let git_dir = self
            .run(&["rev-parse", "--absolute-git-dir"], None)?
            .stdout
            .trim()
            .to_owned();
        let index = PathBuf::from(git_dir).join("freekraken-compose-index");
        let result = self.commit_groups_with(&index, groups, &staged, options);
        let _ = std::fs::remove_file(&index);
        result
    }

    fn commit_groups_with(
        &self,
        index: &Path,
        groups: &[CommitGroup],
        staged: &[StagedFile],
        options: &CommitOptions,
    ) -> Result<Vec<Oid>> {
        let temp = self.clone().with_env("GIT_INDEX_FILE", index);
        // Entradas de `HEAD` de los archivos que se reparten por bloques,
        // antes de crear ningún commit.
        let original = self.head().map(|oid| oid.to_string());
        let mut assigned: BTreeMap<&Path, Vec<usize>> = BTreeMap::new();
        let mut created = Vec::with_capacity(groups.len());
        for group in groups {
            let _ = std::fs::remove_file(index);
            if self.head().is_some() {
                temp.run(&["read-tree", "HEAD"], None)?;
            } else {
                temp.run(&["read-tree", "--empty"], None)?;
            }
            // Archivos enteros, más los repartidos que ya tienen todos sus
            // bloques: la versión preparada del índice real.
            let mut full: Vec<String> = group
                .paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            let mut touched: BTreeSet<&Path> = BTreeSet::new();
            for hunk in &group.hunks {
                assigned
                    .entry(hunk.path.as_path())
                    .or_default()
                    .push(hunk.index);
                touched.insert(hunk.path.as_path());
            }
            let mut partial = Vec::new();
            for path in touched {
                let Some(file) = staged.iter().find(|f| f.path == path) else {
                    continue;
                };
                let mut indices = assigned.get(path).cloned().unwrap_or_default();
                indices.sort_unstable();
                if indices.len() >= file.hunk_count() {
                    full.push(path.to_string_lossy().into_owned());
                } else {
                    partial.push((file, indices));
                }
            }
            self.copy_staged_entries(&temp, &full)?;
            for (file, indices) in partial {
                let name = file.path.to_string_lossy().into_owned();
                // El archivo vuelve a su versión del principio y recibe
                // todos los bloques asignados hasta ahora.
                if let Some(head) = &original {
                    let entry = self
                        .run(&["ls-tree", "-z", head, "--", &name], None)?
                        .stdout;
                    let entry = entry.trim_end_matches('\0');
                    if let Some((meta, _)) = entry.split_once('\t') {
                        let mut fields = meta.split_whitespace();
                        if let (Some(mode), Some(_), Some(oid)) =
                            (fields.next(), fields.next(), fields.next())
                        {
                            temp.run(
                                &[
                                    "update-index",
                                    "--add",
                                    "--cacheinfo",
                                    &format!("{mode},{oid},{name}"),
                                ],
                                None,
                            )?;
                        }
                    }
                }
                let patch = file.patch(&indices);
                temp.run(
                    &["apply", "--cached", "--whitespace=nowarn", "-"],
                    Some(patch.as_bytes()),
                )?;
            }
            let (oid, _) = temp.commit(&CommitOptions {
                message: group.message.clone(),
                amend: false,
                ..options.clone()
            })?;
            created.push(oid);
        }
        Ok(created)
    }

    /// Pasa al índice `temp` la versión preparada de `names` (o su borrado).
    fn copy_staged_entries(&self, temp: &GitCli, names: &[String]) -> Result<()> {
        if names.is_empty() {
            return Ok(());
        }
        let mut ls = vec!["ls-files", "--stage", "-z", "--"];
        ls.extend(names.iter().map(String::as_str));
        // Entradas del índice real: modo, objeto y ruta.
        let entries = self.run(&ls, None)?.stdout;
        let present: BTreeSet<&str> = entries
            .split('\0')
            .filter_map(|entry| entry.split_once('\t').map(|(_, path)| path))
            .collect();
        if !entries.is_empty() {
            temp.run(
                &["update-index", "-z", "--index-info"],
                Some(entries.as_bytes()),
            )?;
        }
        // Lo que el índice real ya no tiene es un borrado preparado.
        let removed: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|name| !present.contains(name))
            .collect();
        if !removed.is_empty() {
            let mut rm = vec!["rm", "--cached", "--quiet", "--ignore-unmatch", "--"];
            rm.extend(removed);
            temp.run(&rm, None)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn group(message: &str, paths: &[&str]) -> CommitGroup {
        CommitGroup {
            message: message.to_owned(),
            paths: paths.iter().map(PathBuf::from).collect(),
            hunks: Vec::new(),
        }
    }

    fn file(path: &str, hunks: usize) -> StagedFile {
        StagedFile {
            path: path.into(),
            header: String::new(),
            hunks: vec!["@@ -1 +1 @@\n".into(); hunks],
            splittable: hunks > 1,
        }
    }

    fn hunk(path: &str, index: usize) -> HunkRef {
        HunkRef {
            path: path.into(),
            index,
        }
    }

    #[test]
    fn groups_must_cover_every_staged_file_once() {
        let staged = vec![file("a.txt", 1), file("b.txt", 1)];
        assert_eq!(check_groups(&[], &staged), Err(GroupsError::Empty));
        assert_eq!(
            check_groups(&[group("A", &["a.txt"])], &staged),
            Err(GroupsError::Missing("b.txt".into()))
        );
        assert_eq!(
            check_groups(
                &[group("A", &["a.txt", "b.txt"]), group("B", &["b.txt"])],
                &staged
            ),
            Err(GroupsError::Repeated("b.txt".into()))
        );
        assert_eq!(
            check_groups(&[group("A", &["a.txt", "b.txt", "c.txt"])], &staged),
            Err(GroupsError::NotStaged("c.txt".into()))
        );
        assert_eq!(
            check_groups(&[group(" ", &["a.txt", "b.txt"])], &staged),
            Err(GroupsError::MissingMessage)
        );
        assert_eq!(
            check_groups(&[group("A", &["a.txt", "b.txt"]), group("B", &[])], &staged),
            Err(GroupsError::NoFiles)
        );
        assert_eq!(
            check_groups(&[group("A", &["b.txt"]), group("B", &["a.txt"])], &staged),
            Ok(())
        );
    }

    #[test]
    fn hunks_of_a_file_must_all_be_placed_once() {
        let staged = vec![file("a.txt", 3), file("b.txt", 1)];
        let with = |a: &[usize], b: &[usize]| {
            let mut first = group("A", &["b.txt"]);
            first.hunks = a.iter().map(|ix| hunk("a.txt", *ix)).collect();
            let mut second = group("B", &[]);
            second.hunks = b.iter().map(|ix| hunk("a.txt", *ix)).collect();
            check_groups(&[first, second], &staged)
        };
        assert_eq!(with(&[0, 2], &[1]), Ok(()));
        assert_eq!(
            with(&[0], &[1]),
            Err(GroupsError::Missing("a.txt#3".into()))
        );
        assert_eq!(
            with(&[0, 1], &[1, 2]),
            Err(GroupsError::Repeated("a.txt#2".into()))
        );
        assert_eq!(
            with(&[0, 1, 2], &[3]),
            Err(GroupsError::BadHunk("a.txt#4".into()))
        );
        // Un archivo de un solo bloque va entero.
        let mut only = group("A", &["a.txt"]);
        only.hunks = vec![hunk("b.txt", 0)];
        assert_eq!(
            check_groups(&[only], &staged),
            Err(GroupsError::BadHunk("b.txt#1".into()))
        );
        // Entero y además por bloques, no.
        let mut both = group("A", &["a.txt", "b.txt"]);
        both.hunks = vec![hunk("a.txt", 0)];
        assert_eq!(
            check_groups(&[both], &staged),
            Err(GroupsError::Repeated("a.txt#1".into()))
        );
    }

    #[test]
    fn diffs_are_split_into_hunks() {
        let diff = "diff --git a/f b/f\nindex 1..2 100644\n--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n-a\n+b\n c\n@@ -9 +9 @@\n-x\n+y\n";
        let file = StagedFile::parse("f".into(), diff);
        assert_eq!(file.hunks.len(), 2);
        assert!(file.splittable);
        assert_eq!(
            file.patch(&[1]),
            "diff --git a/f b/f\nindex 1..2 100644\n--- a/f\n+++ b/f\n@@ -9 +9 @@\n-x\n+y\n"
        );
        let new = StagedFile::parse(
            "g".into(),
            "diff --git a/g b/g\nnew file mode 100644\n--- /dev/null\n+++ b/g\n@@ -0,0 +1 @@\n+a\n@@ -0,0 +5 @@\n+b\n",
        );
        assert!(!new.splittable);
        assert_eq!(new.hunk_count(), 0);
    }
}

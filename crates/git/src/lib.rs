//! Tipos de dominio Git de FreeKraken.
//!
//! Este crate no depende de ninguna implementación: `git_gix` implementa
//! [`RepoReader`] con gitoxide y `git_cli` (Fase 2) hará las mutaciones con el
//! binario `git`. Las vistas y `repo_state` solo conocen estos tipos.

mod conflict;
mod diff;
mod error;
mod history;
mod hunks;
mod lfs;
mod oid;
mod process;
mod progress_state;
mod query;
mod refs;
mod tag_version;
mod text;
mod trailers;
mod whitespace;
mod worktree;
pub mod wsl;

pub use conflict::{
    ConflictDoc, ConflictHunk, ConflictInfo, ConflictKind, ConflictPick, ConflictStage, HunkChoice,
    Segment, has_conflict_markers,
};
pub use diff::{DiffLine, DiffLineKind, FULL_CONTEXT, FileChange, FileDiff, FileStatus, Hunk};
/// Codificación de texto (de `encoding_rs`), para [`FileDiff::encoding`].
pub use encoding_rs::Encoding as TextEncoding;
pub use error::GitError;
pub use history::{Blame, BlameHunk, FileRevision};
pub use hunks::{build_hunks, count_changes};
pub use lfs::{LfsPointer, MAX_POINTER_BYTES};
pub use oid::{Oid, ParseOidError};
pub use process::{cmd_network_dir, hide_console};
pub use progress_state::{InProgress, InProgressKind};
pub use query::{CommitQuery, DeepQuery};
pub use refs::{
    Branch, CommitNote, ExtraRefs, Head, NotesRef, RefKind, RefLabel, RefsSnapshot, Remote,
    RemoteBranch, Stash, Submodule, Tag, Worktree, sanitize_branch_name,
};
pub use tag_version::{NextTags, next_tags};
pub use text::{DecodedSides, decode_sides};
pub use trailers::{Person, is_bot, take_co_authors, with_co_authors};
pub use worktree::{
    LineSide, WipFile, WipSide, WorkingStatus, change_blocks, changes_between, partial_patch,
    partial_patch_picks,
};

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// Resultado de las operaciones Git.
pub type Result<T, E = GitError> = std::result::Result<T, E>;

/// Firma de autor o committer.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Signature {
    pub name: String,
    pub email: String,
    /// Segundos desde la época Unix.
    pub time: i64,
    /// Desplazamiento de zona horaria en segundos.
    pub offset: i32,
}

/// Datos de un commit necesarios para pintar una fila del grafo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInfo {
    pub oid: Oid,
    pub parents: Vec<Oid>,
    pub author: Signature,
    pub committer: Signature,
    /// Primera línea del mensaje.
    pub summary: String,
    /// Co-autores declarados con `Co-authored-by:`.
    pub co_authors: Vec<Person>,
}

impl CommitInfo {
    pub fn is_merge(&self) -> bool {
        self.parents.len() > 1
    }

    /// Co-autores distintos del autor.
    pub fn other_authors(&self) -> impl Iterator<Item = &Person> {
        self.co_authors
            .iter()
            .filter(|p| !p.email.eq_ignore_ascii_case(&self.author.email))
    }
}

/// Detalle completo de un commit para el panel derecho.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitDetail {
    pub info: CommitInfo,
    /// Mensaje completo, sin la línea de resumen ni la línea en blanco que la sigue.
    pub body: String,
    /// Archivos cambiados respecto al primer padre (o al árbol vacío en la raíz).
    pub files: Vec<FileChange>,
    /// Notas del commit (`git notes`), una por ref de notes (GRAPH-22).
    pub notes: Vec<CommitNote>,
}

/// Información básica del repo abierto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoInfo {
    /// Carpeta de trabajo; `None` en repos bare.
    pub workdir: Option<PathBuf>,
    /// Carpeta `.git` (o la del worktree enlazado).
    pub git_dir: PathBuf,
    /// Carpeta `.git` común (compartida entre worktrees).
    pub common_dir: PathBuf,
    pub is_bare: bool,
    pub is_shallow: bool,
}

impl RepoInfo {
    /// Nombre visible por defecto: la carpeta de trabajo o la del repo bare.
    pub fn display_name(&self) -> String {
        let base = self.workdir.as_deref().unwrap_or(&self.git_dir);
        base.file_name().map_or_else(
            || base.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        )
    }
}

/// Resumen del estado del árbol de trabajo (nodo WIP).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusSummary {
    pub staged: u32,
    pub unstaged: u32,
    pub untracked: u32,
    pub conflicted: u32,
}

/// Estado de un submódulo inicializado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmoduleState {
    /// Commit que tiene sacado (`None` si su repo aún no tiene commits).
    pub head: Option<Oid>,
    /// Cambios sin confirmar dentro del submódulo.
    pub changes: StatusSummary,
}

impl StatusSummary {
    pub fn is_clean(&self) -> bool {
        self.total() == 0
    }

    pub fn total(&self) -> u32 {
        self.staged + self.unstaged + self.untracked + self.conflicted
    }
}

/// Parámetros del recorrido de commits.
#[derive(Debug, Clone, Default)]
pub struct LogQuery {
    /// Puntas desde las que se recorre. Vacío = todas las ramas, remotos y tags.
    pub tips: Vec<Oid>,
    /// Máximo de commits a devolver (`None` = todos).
    pub limit: Option<usize>,
}

/// Lecturas sobre un repo. Las implementaciones son `Send + Sync` para
/// usarse desde hilos de fondo; cada llamada puede cancelarse con `cancel`.
pub trait RepoReader: Send + Sync {
    fn info(&self) -> RepoInfo;

    /// Ramas, remotos, tags, stashes, worktrees y submódulos.
    fn refs(&self) -> Result<RefsSnapshot>;

    /// Commits en orden topológico (hijos antes que padres), el más nuevo
    /// primero dentro de lo que permite la topología.
    fn log(&self, query: &LogQuery, cancel: &AtomicBool) -> Result<Vec<CommitInfo>>;

    /// Como [`Self::log`] con límite, pero si el orden exacto obliga a leer
    /// todo el historial (sin commit-graph) puede devolver una aproximación:
    /// los commits más recientes por fecha, ordenados topológicamente entre
    /// ellos. El booleano dice si el orden es el exacto.
    fn log_quick(&self, query: &LogQuery, cancel: &AtomicBool) -> Result<(Vec<CommitInfo>, bool)> {
        Ok((self.log(query, cancel)?, true))
    }

    fn commit_detail(&self, oid: Oid) -> Result<CommitDetail>;

    /// Diff de un archivo de un commit respecto a su primer padre. Con
    /// [`FULL_CONTEXT`] los hunks traen el archivo completo.
    fn commit_file_diff(&self, oid: Oid, path: &Path, context: u32) -> Result<FileDiff>;

    /// Archivos que cambian de `base` a `target` (dos commits cualesquiera).
    /// Con `target` igual a [`Oid::ZERO`] compara `base` con el árbol de
    /// trabajo, como `git diff <base>`: los archivos sin seguir no cuentan.
    fn compare(&self, base: Oid, target: Oid) -> Result<Vec<FileChange>>;

    /// Diff de un archivo entre dos commits cualesquiera (o entre `base` y
    /// el árbol de trabajo si `target` es [`Oid::ZERO`]).
    fn compare_file_diff(
        &self,
        base: Oid,
        target: Oid,
        path: &Path,
        context: u32,
    ) -> Result<FileDiff>;

    /// Contenido de un blob, hasta `max_bytes`. `None` si es más grande.
    fn blob(&self, id: Oid, max_bytes: u64) -> Result<Option<Vec<u8>>>;

    fn status(&self, cancel: &AtomicBool) -> Result<StatusSummary>;

    /// Archivos con cambios sin confirmar, preparados y sin preparar.
    fn working_status(&self, cancel: &AtomicBool) -> Result<WorkingStatus>;

    /// Diff de un archivo del WIP: HEAD → índice (`Staged`) o índice → árbol
    /// de trabajo (`Unstaged`).
    fn wip_file_diff(&self, path: &Path, side: WipSide, context: u32) -> Result<FileDiff>;

    /// Commits que cambiaron `path` alcanzables desde `start`, del más nuevo
    /// al más antiguo, siguiendo los renombres.
    fn file_history(
        &self,
        start: Oid,
        path: &Path,
        cancel: &AtomicBool,
    ) -> Result<Vec<FileRevision>>;

    /// Blame de `path` tal como está en `commit`.
    fn blame(&self, commit: Oid, path: &Path) -> Result<Blame>;

    /// Personas que aparecen en los últimos `limit` commits (autores y
    /// co-autores) y en el `.mailmap`, con el nombre y el correo canónicos,
    /// sin la identidad del usuario. Las más frecuentes primero.
    fn authors(&self, limit: usize, cancel: &AtomicBool) -> Result<Vec<Person>> {
        let _ = (limit, cancel);
        Ok(Vec::new())
    }

    /// Correo del usuario según la configuración de git (`user.email`), para
    /// el operador `@me` de la búsqueda.
    fn user_email(&self) -> Option<String> {
        None
    }

    /// De `oids`, los commits que cumplen los términos profundos de una
    /// búsqueda (mensaje completo y archivos cambiados respecto al primer
    /// padre), en el mismo orden.
    fn search_commits(
        &self,
        oids: &[Oid],
        query: &DeepQuery,
        cancel: &AtomicBool,
    ) -> Result<Vec<Oid>> {
        let _ = cancel;
        Ok(if query.is_empty() {
            oids.to_vec()
        } else {
            Vec::new()
        })
    }

    /// ¿El repo tiene el archivo commit-graph? Sin él, el orden topológico
    /// de un historial grande tarda mucho más.
    fn has_commit_graph(&self) -> bool {
        true
    }

    /// Estado del submódulo de la carpeta `path` (relativa al árbol de
    /// trabajo) para el diff de submódulos (DIFF-11): el commit que tiene
    /// sacado y sus cambios sin confirmar. `None` si no está inicializado.
    fn submodule_state(&self, path: &Path) -> Result<Option<SubmoduleState>> {
        let _ = path;
        Ok(None)
    }

    /// Archivos del árbol de `commit`, ordenados (para el buscador de
    /// archivos del historial y el blame).
    fn tree_paths(&self, commit: Oid) -> Result<Vec<PathBuf>> {
        let _ = commit;
        Ok(Vec::new())
    }

    /// Commits de `a` que no están en `b` y de `b` que no están en `a`
    /// (por delante y por detrás).
    fn ahead_behind(&self, a: Oid, b: Oid) -> Result<(u32, u32)> {
        let _ = (a, b);
        Err(GitError::Backend("ahead_behind no disponible".into()))
    }

    /// Valor de texto de la configuración del repo (`branch.x.merge`).
    fn config_string(&self, key: &str) -> Option<String> {
        let _ = key;
        None
    }
}

/// Extrae los `Co-authored-by: Nombre <email>` de un mensaje.
pub fn parse_co_authors(message: &str) -> Vec<Person> {
    message
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            if !key.trim().eq_ignore_ascii_case("co-authored-by") {
                return None;
            }
            let value = value.trim();
            let open = value.rfind('<')?;
            let close = value.rfind('>')?;
            (open < close).then(|| Person::new(value[..open].trim(), value[open + 1..close].trim()))
        })
        .collect()
}

/// Separa un mensaje de commit en resumen y cuerpo.
pub fn split_message(message: &str) -> (&str, &str) {
    let message = message.trim_end();
    match message.split_once('\n') {
        Some((summary, rest)) => (summary.trim_end(), rest.trim_start_matches('\n')),
        None => (message, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn branch_names_are_sanitized() {
        assert_eq!(
            sanitize_branch_name("  arreglar el login "),
            "arreglar-el-login"
        );
        assert_eq!(
            sanitize_branch_name("feature//nueva  cosa"),
            "feature/nueva-cosa"
        );
        assert_eq!(sanitize_branch_name("a..b~1^2:c?*[d\\"), "a.b12cd");
        assert_eq!(sanitize_branch_name("-/.oculta/x."), "oculta/x");
        assert_eq!(sanitize_branch_name("rama.lock"), "rama");
        assert_eq!(sanitize_branch_name("v@{1}"), "v@1}");
        assert_eq!(sanitize_branch_name("ñandú/acción"), "ñandú/acción");
    }

    #[test]
    fn parses_co_authors() {
        let msg = "Arregla\n\nCuerpo\n\nCo-authored-by: Luis Pérez <luis@example.com>\nco-authored-by:  Eva <eva@x.y>\nNo-es: nada";
        assert_eq!(
            parse_co_authors(msg),
            vec![
                Person::new("Luis Pérez", "luis@example.com"),
                Person::new("Eva", "eva@x.y"),
            ]
        );
    }

    #[test]
    fn splits_messages() {
        assert_eq!(split_message("Solo resumen\n"), ("Solo resumen", ""));
        assert_eq!(
            split_message("Resumen\n\nCuerpo\nmás\n"),
            ("Resumen", "Cuerpo\nmás")
        );
    }

    #[test]
    fn status_summary_totals() {
        let s = StatusSummary {
            staged: 1,
            unstaged: 2,
            untracked: 3,
            conflicted: 0,
        };
        assert_eq!(s.total(), 6);
        assert!(!s.is_clean());
        assert!(StatusSummary::default().is_clean());
    }
}

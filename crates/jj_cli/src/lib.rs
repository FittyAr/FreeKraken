//! Backend Jujutsu (jj) de FreeKraken (JJ-01, JJ-02; docs/PLAN.md §4.7).
//!
//! Un repo jj *colocado* tiene `.jj` y `.git` en la misma carpeta: los
//! commits de jj son commits Git del mismo almacén, así que las vistas Git
//! siguen funcionando y los diffs se leen con `gix`. Este crate añade lo que
//! Git no sabe: los changes con su id estable, el working copy commit, los
//! bookmarks y el operation log.
//!
//! Igual que con Git, todo pasa por el binario del usuario (`jj`): las
//! lecturas usan plantillas propias (`jj log -T …`) que emiten una línea JSON
//! por registro, y las mutaciones se describen con [`JjCommand`]. No se
//! enlaza `jj-lib`: su API no es estable y el binario respeta la
//! configuración, las firmas y los remotos exactamente como en la terminal.
//!
//! La UI solo conoce el trait [`JjBackend`]; [`JjCli`] es la implementación
//! real y los tests de la UI pueden usar una falsa.

mod command;
mod detect;
mod error;
mod model;
mod resolve;
mod runner;
mod split;
mod template;

pub use command::{JjCommand, RebaseMode, ResolveSide, combine_descriptions};
pub use detect::{JjWorkspace, find_workspace};
pub use error::JjError;
pub use model::{Bookmark, Change, ChangedFile, JjSignature, JjSnapshot, OpEntry};
pub use runner::{JjCli, MIN_VERSION, find_program};
pub use split::{PartialSplit, SplitContent};
pub use template::{
    parse_bookmarks, parse_changes, parse_conflict_list, parse_files, parse_operations,
    parse_version,
};

/// Resultado de las operaciones jj.
pub type Result<T, E = JjError> = std::result::Result<T, E>;

/// Lecturas y mutaciones sobre un repo jj. `Send + Sync` para usarse desde
/// hilos de fondo.
pub trait JjBackend: Send + Sync {
    /// Raíz del workspace jj.
    fn root(&self) -> &std::path::Path;

    /// Changes del revset por defecto (o de `revset`), operation log y
    /// bookmarks. Hace un snapshot del árbol de trabajo, como cualquier
    /// comando jj.
    fn snapshot(&self, revset: Option<&str>, limit: usize) -> Result<JjSnapshot>;

    /// Descripción completa de `revision` (que debe ser una sola revisión).
    fn description(&self, revision: &str) -> Result<String>;

    /// Archivos que cambia `commit` respecto a sus padres.
    fn changed_files(&self, commit: &str) -> Result<Vec<ChangedFile>>;

    /// Archivos que cambian de `from` a `to` (un merge contra uno de sus
    /// padres, por ejemplo).
    fn changed_files_between(&self, from: &str, to: &str) -> Result<Vec<ChangedFile>> {
        let _ = (from, to);
        Err(JjError::Unsupported("diff --from --to"))
    }

    /// Archivos con conflictos sin resolver en `revision`.
    fn conflicted_files(&self, revision: &str) -> Result<Vec<String>> {
        let _ = revision;
        Err(JjError::Unsupported("resolve --list"))
    }

    /// Texto de `path` en `revision`. Si tiene conflictos, con los
    /// marcadores de jj (`<<<<<<<`, `%%%%%%%`, `+++++++`, `>>>>>>>`).
    fn file_text(&self, revision: &str, path: &str) -> Result<String> {
        let _ = (revision, path);
        Err(JjError::Unsupported("file show"))
    }

    /// Texto de `path` en `revision` para resolverlo a tres vías: en un
    /// conflicto de dos lados, con marcas al estilo de `git` en formato
    /// diff3 (lado 1, `|||||||` base, `=======`, lado 2).
    fn conflict_text(&self, revision: &str, path: &str) -> Result<String> {
        self.file_text(revision, path)
    }

    /// Deja `content` como contenido de `path` en `revision` (la resolución
    /// de su conflicto) y devuelve la salida para el Activity Log.
    fn write_resolution(&self, revision: &str, path: &str, content: &[u8]) -> Result<String> {
        let _ = (revision, path, content);
        Err(JjError::Unsupported("resolver a tres vías"))
    }

    /// Diff de `path` en `revision` en formato `git diff`, como lo calcula
    /// jj (un merge, contra sus padres combinados).
    fn diff_text(&self, revision: &str, path: &str) -> Result<String> {
        let _ = (revision, path);
        Err(JjError::Unsupported("diff --git"))
    }

    /// Split por bloques o líneas (ver [`PartialSplit`]).
    fn split_partial(&self, plan: &PartialSplit) -> Result<String> {
        let _ = plan;
        Err(JjError::Unsupported("split parcial"))
    }

    /// Ejecuta una mutación y devuelve la salida para el Activity Log.
    fn execute(&self, command: &JjCommand) -> Result<String>;
}

#[cfg(test)]
mod tests;

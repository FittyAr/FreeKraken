//! Historial y blame de un archivo (HIST-01, HIST-02).

use std::path::PathBuf;

use crate::{CommitInfo, FileStatus, Oid};

/// Commit que cambió el archivo, con la ruta que tenía en ese commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRevision {
    pub commit: CommitInfo,
    pub path: PathBuf,
    pub status: FileStatus,
}

/// Tramo de líneas consecutivas introducidas por un mismo commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameHunk {
    /// Primera línea (desde 1) en el archivo anotado.
    pub start: u32,
    pub len: u32,
    pub commit: Oid,
    /// Ruta en ese commit, si el archivo se llamaba distinto.
    pub source_path: Option<PathBuf>,
}

/// Archivo anotado línea a línea con el commit que la introdujo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blame {
    pub path: PathBuf,
    /// Líneas del archivo sin el salto final.
    pub lines: Vec<String>,
    /// Tramos en orden, cubriendo todas las líneas.
    pub hunks: Vec<BlameHunk>,
    /// Datos de cada commit citado, del más reciente al más antiguo.
    pub commits: Vec<CommitInfo>,
}

impl Blame {
    /// Commit de la línea `line` (desde 1).
    pub fn commit_of_line(&self, line: u32) -> Option<&CommitInfo> {
        let hunk = self
            .hunks
            .iter()
            .find(|h| (h.start..h.start + h.len).contains(&line))?;
        self.commits.iter().find(|c| c.oid == hunk.commit)
    }
}

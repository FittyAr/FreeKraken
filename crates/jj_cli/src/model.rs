//! Tipos de dominio de jj.

use freekraken_git::{FileStatus, Oid};

/// Autor de un change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JjSignature {
    pub name: String,
    pub email: String,
    /// Segundos desde la época Unix.
    pub time: i64,
}

/// Un change: la revisión visible de un id estable que sobrevive a los
/// rebases y a las ediciones.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "marcas independientes de jj")]
pub struct Change {
    /// Id del change completo (alfabeto `k`–`z` de jj).
    pub change_id: String,
    /// Prefijo único más corto (mínimo 8), para mostrarlo y como revset.
    pub short_id: String,
    /// Commit Git del change, en hex.
    pub commit_id: String,
    /// Commits padre, en hex. Pueden no estar entre los changes listados.
    pub parents: Vec<String>,
    /// Descripción completa (puede estar vacía).
    pub description: String,
    pub author: JjSignature,
    /// Bookmarks locales que apuntan aquí.
    pub bookmarks: Vec<String>,
    /// Bookmarks remotos (`nombre@remoto`), sin el seguimiento interno `@git`.
    pub remote_bookmarks: Vec<String>,
    pub tags: Vec<String>,
    /// Es el working copy commit (`@`) de este workspace.
    pub working_copy: bool,
    /// Tiene conflictos sin resolver (jj los guarda dentro del commit).
    pub conflict: bool,
    /// No cambia ningún archivo.
    pub empty: bool,
    /// Pertenece a los commits inmutables (publicados o del tronco).
    pub immutable: bool,
    /// El change tiene más de un commit visible.
    pub divergent: bool,
    /// Commit raíz (virtual) de jj.
    pub root: bool,
}

impl Change {
    /// Primera línea de la descripción.
    pub fn summary(&self) -> &str {
        self.description
            .lines()
            .next()
            .unwrap_or_default()
            .trim_end()
    }

    /// Oid Git del commit, para leer su diff con gix.
    pub fn oid(&self) -> Option<Oid> {
        self.commit_id.parse().ok()
    }

    /// Revset que identifica este commit sin ambigüedad (aunque el change
    /// sea divergente).
    pub fn revset(&self) -> &str {
        &self.commit_id
    }
}

/// Una entrada del operation log.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpEntry {
    /// Id completo de la operación.
    pub id: String,
    /// Primera línea de la descripción (`new empty commit`, `describe commit …`).
    pub description: String,
    /// Fin de la operación, en segundos desde la época Unix.
    pub time: i64,
    /// `usuario@máquina`.
    pub user: String,
    /// Es la operación actual (la cabeza del log).
    pub current: bool,
    /// Solo guardó el árbol de trabajo.
    pub snapshot: bool,
}

impl OpEntry {
    /// Los primeros 12 caracteres del id, como los muestra jj.
    pub fn short_id(&self) -> &str {
        self.id.get(..12).unwrap_or(&self.id)
    }
}

/// Un bookmark local o remoto.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bookmark {
    pub name: String,
    /// `None` para el bookmark local.
    pub remote: Option<String>,
    /// Commit al que apunta (`None` si está borrado o en conflicto).
    pub target: Option<String>,
    /// Apunta a varios commits a la vez.
    pub conflict: bool,
    /// Remoto seguido por el bookmark local del mismo nombre.
    pub tracked: bool,
}

impl Bookmark {
    /// Nombre visible: `nombre` o `nombre@remoto`.
    pub fn display_name(&self) -> String {
        match &self.remote {
            Some(remote) => format!("{}@{remote}", self.name),
            None => self.name.clone(),
        }
    }
}

/// Archivo cambiado por un change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    /// Ruta relativa a la raíz del workspace, con `/`.
    pub path: String,
    /// Ruta anterior en renombres y copias.
    pub source: Option<String>,
    pub status: FileStatus,
}

/// Lo que muestra la vista jj de un repo.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JjSnapshot {
    /// Changes en orden topológico (hijos antes que padres).
    pub changes: Vec<Change>,
    /// Operation log, de la más reciente a la más antigua.
    pub operations: Vec<OpEntry>,
    pub bookmarks: Vec<Bookmark>,
}

impl JjSnapshot {
    /// El working copy commit, si está entre los changes listados.
    pub fn working_copy(&self) -> Option<&Change> {
        self.changes.iter().find(|c| c.working_copy)
    }

    /// La operación actual.
    pub fn current_operation(&self) -> Option<&OpEntry> {
        self.operations.iter().find(|op| op.current)
    }

    pub fn change_by_commit(&self, commit_id: &str) -> Option<&Change> {
        self.changes.iter().find(|c| c.commit_id == commit_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn summary_is_the_first_line() {
        let change = Change {
            description: "Arregla el login\n\nCuerpo\n".into(),
            ..Change::default()
        };
        assert_eq!(change.summary(), "Arregla el login");
        assert_eq!(Change::default().summary(), "");
    }

    #[test]
    fn bookmarks_show_their_remote() {
        let local = Bookmark {
            name: "main".into(),
            ..Bookmark::default()
        };
        let remote = Bookmark {
            name: "main".into(),
            remote: Some("origin".into()),
            ..Bookmark::default()
        };
        assert_eq!(local.display_name(), "main");
        assert_eq!(remote.display_name(), "main@origin");
    }

    #[test]
    fn op_ids_are_shortened() {
        let op = OpEntry {
            id: "0123456789abcdef0123".into(),
            ..OpEntry::default()
        };
        assert_eq!(op.short_id(), "0123456789ab");
        let tiny = OpEntry {
            id: "abc".into(),
            ..OpEntry::default()
        };
        assert_eq!(tiny.short_id(), "abc");
    }
}

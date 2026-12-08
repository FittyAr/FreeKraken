use std::path::{Path, PathBuf};

use crate::Oid;

/// Tipo de cambio de un archivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChange,
    /// Archivo nuevo que Git aún no sigue (solo en el árbol de trabajo).
    Untracked,
    /// Archivo con conflictos sin resolver.
    Conflicted,
}

impl FileStatus {
    /// Letra corta (A, M, D, R, C, T, ?, U).
    pub fn letter(self) -> char {
        match self {
            FileStatus::Added => 'A',
            FileStatus::Modified => 'M',
            FileStatus::Deleted => 'D',
            FileStatus::Renamed => 'R',
            FileStatus::Copied => 'C',
            FileStatus::TypeChange => 'T',
            FileStatus::Untracked => '?',
            FileStatus::Conflicted => 'U',
        }
    }
}

/// Archivo cambiado en un commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: PathBuf,
    /// Ruta anterior en renombres y copias.
    pub old_path: Option<PathBuf>,
    pub status: FileStatus,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
}

/// Tipo de línea en un hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Added,
    Removed,
}

/// Línea de un hunk, sin el salto de línea final.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub text: String,
}

/// Bloque de cambios con su contexto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_len: u32,
    pub new_start: u32,
    pub new_len: u32,
    pub lines: Vec<DiffLine>,
}

impl Hunk {
    /// Encabezado estilo `@@ -1,3 +1,4 @@`.
    pub fn header(&self) -> String {
        format!(
            "@@ -{},{} +{},{} @@",
            self.old_start, self.old_len, self.new_start, self.new_len
        )
    }
}

/// Contexto que abarca el archivo entero: el diff trae todas las líneas y la
/// vista decide cuántas mostrar alrededor de cada cambio.
pub const FULL_CONTEXT: u32 = u32::MAX;

/// Diff completo de un archivo.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "marcas independientes del archivo, no un estado"
)]
pub struct FileDiff {
    pub path: PathBuf,
    pub old_path: Option<PathBuf>,
    pub status: FileStatus,
    pub binary: bool,
    /// Algún lado supera el límite de tamaño y no se compararon sus líneas.
    pub too_large: bool,
    pub old_size: u64,
    pub new_size: u64,
    /// Blob de cada lado, para previsualizar imágenes y binarios.
    pub old_blob: Option<Oid>,
    pub new_blob: Option<Oid>,
    pub hunks: Vec<Hunk>,
    /// Es un submódulo (DIFF-11): `old_blob` y `new_blob` son los commits
    /// registrados antes y después, no blobs, y no hay líneas.
    pub submodule: bool,
    /// Codificación heredada en la que se leyeron las líneas (ANSI de
    /// Windows, Latin-1…); `None` si el archivo es UTF-8. Los parches de
    /// líneas se escriben en ella ([`FileDiff::to_patch_bytes`]).
    pub encoding: Option<&'static encoding_rs::Encoding>,
    /// Las líneas terminan en `\r\n` (el texto de [`DiffLine`] va sin el
    /// fin de línea): los parches de líneas lo reponen.
    pub crlf: bool,
}

impl FileDiff {
    pub fn additions(&self) -> usize {
        self.count(DiffLineKind::Added)
    }

    pub fn deletions(&self) -> usize {
        self.count(DiffLineKind::Removed)
    }

    /// Parche en formato `git diff` (rutas siempre entrecomilladas). Los
    /// binarios y los archivos demasiado grandes llevan solo la cabecera.
    /// Es texto para mostrar: para `git apply`, [`FileDiff::to_patch_bytes`].
    pub fn to_patch(&self) -> String {
        let mut out = String::new();
        self.write_patch(false, |chunk, _| out.push_str(chunk));
        out
    }

    /// Como [`FileDiff::to_patch`], con las líneas en la codificación y con
    /// el fin de línea del archivo: los bytes que `git apply` espera encontrar.
    pub fn to_patch_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write_patch(self.crlf, |chunk, is_line| {
            if is_line {
                out.extend(crate::text::encode(chunk, self.encoding));
            } else {
                out.extend_from_slice(chunk.as_bytes());
            }
        });
        out
    }

    /// Escribe el parche por trozos: `emit(texto, es_el_texto_de_una_línea)`.
    /// Con `crlf`, cada línea termina en `\r\n`.
    fn write_patch(&self, crlf: bool, mut emit: impl FnMut(&str, bool)) {
        use std::fmt::Write as _;

        let new_path = quote(&self.path);
        let old_path = quote(self.old_path.as_deref().unwrap_or(&self.path));
        let mut out = String::new();
        let _ = writeln!(out, "diff --git \"a/{old_path}\" \"b/{new_path}\"");
        match self.status {
            FileStatus::Added | FileStatus::Untracked => out.push_str("new file mode 100644\n"),
            FileStatus::Deleted => out.push_str("deleted file mode 100644\n"),
            FileStatus::Renamed => {
                let _ = writeln!(out, "rename from \"{old_path}\"\nrename to \"{new_path}\"");
            }
            FileStatus::Copied => {
                let _ = writeln!(out, "copy from \"{old_path}\"\ncopy to \"{new_path}\"");
            }
            FileStatus::Modified | FileStatus::TypeChange | FileStatus::Conflicted => {}
        }
        let old_side = if matches!(self.status, FileStatus::Added | FileStatus::Untracked) {
            "/dev/null".to_owned()
        } else {
            format!("\"a/{old_path}\"")
        };
        let new_side = if self.status == FileStatus::Deleted {
            "/dev/null".to_owned()
        } else {
            format!("\"b/{new_path}\"")
        };
        if self.binary || self.too_large {
            let _ = writeln!(out, "Binary files {old_side} and {new_side} differ");
            emit(&out, false);
            return;
        }
        if self.hunks.is_empty() {
            emit(&out, false);
            return;
        }
        let _ = writeln!(out, "--- {old_side}\n+++ {new_side}");
        emit(&out, false);
        for hunk in &self.hunks {
            emit(&hunk.header(), false);
            emit("\n", false);
            for line in &hunk.lines {
                emit(
                    match line.kind {
                        DiffLineKind::Context => " ",
                        DiffLineKind::Added => "+",
                        DiffLineKind::Removed => "-",
                    },
                    false,
                );
                emit(&line.text, true);
                emit(if crlf { "\r\n" } else { "\n" }, false);
            }
        }
    }

    fn count(&self, kind: DiffLineKind) -> usize {
        self.hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| l.kind == kind)
            .count()
    }
}

/// Ruta con el escapado de Git para ir entre comillas: barras invertidas,
/// comillas y caracteres de control en octal.
fn quote(path: &Path) -> String {
    use std::fmt::Write as _;

    let raw = path.to_string_lossy();
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() && c.is_ascii() => {
                let _ = write!(out, "\\{:03o}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn line(kind: DiffLineKind, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old_line: None,
            new_line: None,
            text: text.to_owned(),
        }
    }

    fn file(status: FileStatus, hunks: Vec<Hunk>) -> FileDiff {
        FileDiff {
            submodule: false,
            encoding: None,
            crlf: false,
            path: PathBuf::from("src/a b.rs"),
            old_path: None,
            status,
            binary: false,
            too_large: false,
            old_size: 0,
            new_size: 0,
            old_blob: None,
            new_blob: None,
            hunks,
        }
    }

    #[test]
    fn modified_file_patch() {
        let hunk = Hunk {
            old_start: 1,
            old_len: 2,
            new_start: 1,
            new_len: 2,
            lines: vec![
                line(DiffLineKind::Context, "fn main() {"),
                line(DiffLineKind::Removed, "    uno();"),
                line(DiffLineKind::Added, "    dos();"),
            ],
        };
        assert_eq!(
            file(FileStatus::Modified, vec![hunk]).to_patch(),
            "diff --git \"a/src/a b.rs\" \"b/src/a b.rs\"\n\
             --- \"a/src/a b.rs\"\n\
             +++ \"b/src/a b.rs\"\n\
             @@ -1,2 +1,2 @@\n fn main() {\n-    uno();\n+    dos();\n"
        );
    }

    #[test]
    fn added_deleted_renamed_and_binary() {
        let added = file(FileStatus::Added, vec![]).to_patch();
        assert!(added.contains("new file mode"));
        let mut deleted = file(FileStatus::Deleted, vec![]);
        deleted.binary = true;
        assert!(
            deleted
                .to_patch()
                .ends_with("Binary files \"a/src/a b.rs\" and /dev/null differ\n")
        );
        let mut renamed = file(FileStatus::Renamed, vec![]);
        renamed.old_path = Some(PathBuf::from("viejo.rs"));
        assert!(
            renamed
                .to_patch()
                .contains("rename from \"viejo.rs\"\nrename to \"src/a b.rs\"\n")
        );
    }

    #[test]
    fn quotes_special_characters() {
        assert_eq!(
            quote(Path::new("a\"b\\c\td\u{1}ñ")),
            "a\\\"b\\\\c\\td\\001ñ"
        );
    }
}

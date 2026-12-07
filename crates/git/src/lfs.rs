//! Punteros de Git LFS (DIFF-09).
//!
//! Con LFS, Git guarda en el repo un archivo de texto pequeño en lugar del
//! contenido: la versión de la especificación, el OID del objeto y su tamaño.
//! El contenido real vive en `lfs/objects/` dentro de la carpeta `.git` común
//! cuando se ha descargado.

use std::path::{Path, PathBuf};

/// Primera línea de todo puntero.
const VERSION_PREFIX: &str = "version https://git-lfs.github.com/spec/";
/// Un puntero nunca pasa de este tamaño (la especificación pide < 1024 bytes).
pub const MAX_POINTER_BYTES: usize = 1024;

/// Puntero de Git LFS leído de un blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LfsPointer {
    /// Algoritmo del OID (`sha256`).
    pub algorithm: String,
    /// OID en hexadecimal.
    pub oid: String,
    /// Tamaño del contenido real en bytes.
    pub size: u64,
}

impl LfsPointer {
    /// Lee un puntero. `None` si el texto no lo es.
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() > MAX_POINTER_BYTES || !text.starts_with(VERSION_PREFIX) {
            return None;
        }
        let mut oid = None;
        let mut size = None;
        for line in text.lines().skip(1) {
            let (key, value) = line.split_once(' ')?;
            match key {
                "oid" => {
                    let (algorithm, hex) = value.split_once(':')?;
                    let valid = !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit());
                    if !valid {
                        return None;
                    }
                    oid = Some((algorithm.to_owned(), hex.to_ascii_lowercase()));
                }
                "size" => size = Some(value.parse().ok()?),
                // Claves añadidas por otras versiones de la especificación: se ignoran.
                _ => {}
            }
        }
        let (algorithm, oid) = oid?;
        Some(Self {
            algorithm,
            oid,
            size: size?,
        })
    }

    /// OID abreviado para mostrarlo.
    pub fn short_oid(&self) -> &str {
        &self.oid[..self.oid.len().min(12)]
    }

    /// Ruta del contenido descargado dentro de la carpeta `.git` común
    /// (`lfs/objects/ab/cd/abcd…`), exista o no.
    pub fn object_path(&self, common_dir: &Path) -> Option<PathBuf> {
        if self.oid.len() < 5 {
            return None;
        }
        Some(
            common_dir
                .join("lfs")
                .join("objects")
                .join(&self.oid[0..2])
                .join(&self.oid[2..4])
                .join(&self.oid),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    const POINTER: &str = "version https://git-lfs.github.com/spec/v1\n\
        oid sha256:4D7A214614AB2935C943F9E0FF69D22EADBB8F32B1258DAAA5E2CA24D17E2393\n\
        size 12345\n";

    #[test]
    fn parses_pointers() {
        let pointer = LfsPointer::parse(POINTER).unwrap();
        assert_eq!(pointer.algorithm, "sha256");
        assert_eq!(
            pointer.oid,
            "4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393"
        );
        assert_eq!(pointer.size, 12345);
        assert_eq!(pointer.short_oid(), "4d7a214614ab");
        assert_eq!(
            pointer.object_path(Path::new("/r/.git")).unwrap(),
            Path::new("/r/.git/lfs/objects/4d/7a").join(&pointer.oid)
        );
    }

    #[test]
    fn rejects_other_text() {
        assert_eq!(LfsPointer::parse("hola\n"), None);
        assert_eq!(LfsPointer::parse(""), None);
        let without_size = "version https://git-lfs.github.com/spec/v1\noid sha256:abcd\n";
        assert_eq!(LfsPointer::parse(without_size), None);
        let bad_oid = POINTER.replace("4D7A", "zz7A");
        assert_eq!(LfsPointer::parse(&bad_oid), None);
        let huge = format!("{POINTER}{}", "x".repeat(MAX_POINTER_BYTES));
        assert_eq!(LfsPointer::parse(&huge), None);
    }
}

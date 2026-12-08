//! Split por bloques o líneas (JJ-02).
//!
//! `jj split` solo separa archivos enteros sin un editor de diff
//! interactivo. Para separar parte de un archivo, la app calcula el
//! contenido que debe tener cada archivo en la primera parte y jj lo recibe
//! así:
//!
//! 1. Un workspace temporal (`jj workspace add`, con sparse vacío para no
//!    copiar el repo entero) cuyo working copy es un change nuevo sobre el
//!    padre del change que se separa.
//! 2. Se escriben ahí los archivos de la primera parte y se describe el
//!    change (jj lo guarda al ejecutar el comando).
//! 3. En el workspace principal, el change original y sus descendientes se
//!    mueven encima (`jj rebase -s`): como la primera parte es un
//!    subconjunto de sus cambios, el árbol del original no cambia.
//! 4. Se olvida el workspace temporal y se borra su carpeta.
//!
//! El working copy del usuario no se toca y todo queda en el operation log,
//! así que «Deshacer» de jj lo revierte paso a paso.

use std::path::{Component, Path};

use crate::runner::JjCli;
use crate::{JjError, Result};

/// Contenido de un archivo en la primera parte de un split parcial.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SplitContent {
    /// El archivo existe con estos bytes.
    Bytes(Vec<u8>),
    /// El archivo no existe en la primera parte.
    Absent,
}

/// Split en el que la primera parte se describe archivo por archivo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialSplit {
    /// Change que se separa (revset de una sola revisión, mejor el change id).
    pub revision: String,
    /// Commit padre (único) del change.
    pub parent: String,
    /// Archivos que cambian en la primera parte respecto al padre, con su
    /// contenido. Los que no aparecen quedan como en el padre.
    pub files: Vec<(String, SplitContent)>,
    /// Descripción de la primera parte.
    pub message: String,
}

/// Ruta relativa segura dentro del workspace (sin `..`, absolutas ni `.jj`).
fn safe_relative(path: &str) -> Option<&Path> {
    let rel = Path::new(path);
    let ok = !path.is_empty()
        && rel.components().all(|c| matches!(c, Component::Normal(_)))
        && rel
            .components()
            .next()
            .is_some_and(|c| c.as_os_str() != ".jj" && c.as_os_str() != ".git");
    ok.then_some(rel)
}

/// Escribe en `root` el contenido de la primera parte.
pub(crate) fn write_files(root: &Path, files: &[(String, SplitContent)]) -> Result<()> {
    for (path, content) in files {
        let rel = safe_relative(path)
            .ok_or_else(|| JjError::Parse(format!("ruta no válida en el split: {path}")))?;
        let full = root.join(rel);
        match content {
            SplitContent::Bytes(bytes) => {
                if let Some(parent) = full.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&full, bytes)?;
            }
            SplitContent::Absent => match std::fs::remove_file(&full) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.into()),
                _ => {}
            },
        }
    }
    Ok(())
}

impl JjCli {
    /// Separa la parte descrita por `plan` en un change nuevo, padre del
    /// original. Devuelve la salida de jj para el Activity Log.
    pub fn split_partial(&self, plan: &PartialSplit) -> Result<String> {
        if plan.files.is_empty() {
            return Err(JjError::Parse("split sin cambios elegidos".into()));
        }
        let temp = tempfile::Builder::new()
            .prefix("freekraken-jj-split-")
            .tempdir()?;
        let dest = temp.path().join("ws");
        let name = format!(
            "freekraken-split-{}-{}",
            std::process::id(),
            temp.path()
                .file_name()
                .map_or_default(|n| n.to_string_lossy().into_owned())
        );
        let mut log = Vec::new();
        self.run(&[
            "workspace".to_owned(),
            "add".to_owned(),
            format!("--name={name}"),
            format!("--revision={}", plan.parent),
            "--sparse-patterns=empty".to_owned(),
            "--".to_owned(),
            dest.display().to_string(),
        ])?;
        let result = self.fill_and_rebase(plan, &dest, &mut log);
        // Siempre se olvida el workspace temporal, aunque algo fallara.
        let forget = self.run(&["workspace", "forget", "--", &name]);
        drop(temp);
        result?;
        forget?;
        Ok(log.join("\n"))
    }

    fn fill_and_rebase(
        &self,
        plan: &PartialSplit,
        dest: &Path,
        log: &mut Vec<String>,
    ) -> Result<()> {
        let temp_ws = self.at(dest);
        let mut sparse = vec!["sparse".to_owned(), "set".to_owned()];
        sparse.extend(plan.files.iter().map(|(path, _)| format!("--add={path}")));
        temp_ws.run(&sparse)?;
        write_files(dest, &plan.files)?;
        temp_ws.run(&["describe".to_owned(), format!("--message={}", plan.message)])?;
        let (commit, _) =
            temp_ws.run(&["log", "--no-graph", "--revisions=@", "--template=commit_id"])?;
        let commit = commit.trim().to_owned();
        if commit.is_empty() {
            return Err(JjError::Parse(
                "split: sin commit de la primera parte".into(),
            ));
        }
        // Commit y change del original antes de moverlo: `rebase` conserva
        // su diff, no su árbol, así que después se le devuelve el árbol
        // completo (como hace `jj split`) y sus descendientes quedan igual.
        let (ids, _) = self.run(&[
            "log".to_owned(),
            "--no-graph".to_owned(),
            format!("--revisions={}", plan.revision),
            "--template=commit_id ++ \" \" ++ change_id".to_owned(),
        ])?;
        let Some((original, change)) = ids.trim().split_once(' ') else {
            return Err(JjError::Parse(format!(
                "split: revisión «{}» no válida",
                plan.revision
            )));
        };
        let (original, change) = (original.to_owned(), change.to_owned());
        for args in [
            vec![
                "rebase".to_owned(),
                format!("--source={change}"),
                format!("--onto={commit}"),
            ],
            vec![
                "restore".to_owned(),
                format!("--from={original}"),
                format!("--into={change}"),
            ],
        ] {
            let (out, err) = self.run(&args)?;
            log.extend(
                [out, err]
                    .into_iter()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty()),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_relative_paths_are_written() {
        assert!(safe_relative("src/a.rs").is_some());
        assert!(safe_relative("a b/c.txt").is_some());
        assert!(safe_relative("../fuera").is_none());
        assert!(safe_relative("/etc/passwd").is_none());
        assert!(safe_relative(".jj/repo").is_none());
        assert!(safe_relative(".git/config").is_none());
        assert!(safe_relative("").is_none());
        assert!(safe_relative("a/./b").is_some_and(|p| p == Path::new("a/b")));
    }

    #[test]
    fn files_are_written_and_removed() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("viejo.txt"), "x").expect("escribir");
        write_files(
            dir.path(),
            &[
                (
                    "dir/nuevo.txt".into(),
                    SplitContent::Bytes(b"hola\n".to_vec()),
                ),
                ("viejo.txt".into(), SplitContent::Absent),
                ("no-existe.txt".into(), SplitContent::Absent),
            ],
        )
        .expect("escribir");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("dir/nuevo.txt")).expect("leer"),
            "hola\n"
        );
        assert!(!dir.path().join("viejo.txt").exists());
        let err = write_files(dir.path(), &[("../x".into(), SplitContent::Absent)]);
        assert!(err.is_err());
    }
}

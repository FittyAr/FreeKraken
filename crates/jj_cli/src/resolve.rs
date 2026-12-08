//! Resolución a tres vías de un conflicto de jj (JJ-01).
//!
//! jj guarda los conflictos dentro del commit, no en un índice: para cambiar
//! el contenido de un archivo de un change que no es el working copy hace
//! falta un working copy. Igual que el split parcial:
//!
//! 1. Un workspace temporal (sparse vacío) cuyo working copy es un change
//!    nuevo sobre el change en conflicto; solo se materializa el archivo.
//! 2. Se escribe ahí la resolución y jj la guarda al ejecutar un comando.
//! 3. En el workspace principal, `jj restore --from <temporal> --into
//!    <change>` lleva ese archivo al change (y jj rebasa sus descendientes).
//! 4. Se olvida el workspace y se abandona su change, que jj ha rebasado
//!    sobre el change resuelto.
//!
//! El texto que se edita sale de `jj file show` con
//! `ui.conflict-marker-style=git`: en un conflicto de dos lados, marcas como
//! las de `git` en estilo diff3 (lado 1, base y lado 2). Con más lados jj
//! usa sus propias marcas; la herramienta de conflictos de la app entiende
//! las dos (`freekraken_git::ConflictDoc`) y muestra cada lado en su columna.

use crate::command::root_file;
use crate::runner::JjCli;
use crate::split::{SplitContent, write_files};
use crate::{JjError, Result};

/// Opción que pide a jj las marcas de conflicto al estilo de `git`.
pub(crate) const GIT_MARKERS: &str = "--config=ui.conflict-marker-style=git";

impl JjCli {
    /// Texto de `path` en `revision` con las marcas de conflicto al estilo
    /// de `git` (con la base).
    pub(crate) fn conflict_text_git(&self, revision: &str, path: &str) -> Result<String> {
        let (stdout, _) = self.run(&[
            "--ignore-working-copy".to_owned(),
            GIT_MARKERS.to_owned(),
            "file".to_owned(),
            "show".to_owned(),
            format!("--revision={revision}"),
            "--".to_owned(),
            root_file(path),
        ])?;
        Ok(stdout)
    }

    /// Escribe `content` como contenido de `path` en `revision`, que deja
    /// de estar en conflicto (si `content` no tiene marcas). Devuelve la
    /// salida de jj para el Activity Log.
    pub(crate) fn write_resolution_in(
        &self,
        revision: &str,
        path: &str,
        content: &[u8],
    ) -> Result<String> {
        let (target, _) = self.run(&[
            "log",
            "--no-graph",
            "--template=commit_id ++ \" \" ++ change_id",
            &format!("--revisions={revision}"),
        ])?;
        let Some((commit, change)) = target.trim().split_once(' ') else {
            return Err(JjError::Parse(format!("revisión «{revision}» no válida")));
        };
        let (commit, change) = (commit.to_owned(), change.to_owned());
        let temp = tempfile::Builder::new()
            .prefix("freekraken-jj-resolve-")
            .tempdir()?;
        let dest = temp.path().join("ws");
        let name = format!(
            "freekraken-resolve-{}-{}",
            std::process::id(),
            temp.path()
                .file_name()
                .map_or_default(|n| n.to_string_lossy().into_owned())
        );
        self.run(&[
            "workspace".to_owned(),
            "add".to_owned(),
            format!("--name={name}"),
            format!("--revision={commit}"),
            "--sparse-patterns=empty".to_owned(),
            "--".to_owned(),
            dest.display().to_string(),
        ])?;
        let mut log = Vec::new();
        let result = (|| {
            let temp_ws = self.at(&dest);
            temp_ws.run(&[
                "sparse".to_owned(),
                "set".to_owned(),
                format!("--add={path}"),
            ])?;
            write_files(
                &dest,
                &[(path.to_owned(), SplitContent::Bytes(content.to_vec()))],
            )?;
            // El comando guarda el archivo escrito en el working copy.
            let (temp_change, _) =
                temp_ws.run(&["log", "--no-graph", "--revisions=@", "--template=change_id"])?;
            let temp_change = temp_change.trim().to_owned();
            if temp_change.is_empty() {
                return Err(JjError::Parse("sin el change temporal".into()));
            }
            let (out, err) = self.run(&[
                "restore".to_owned(),
                format!("--from={temp_change}"),
                format!("--into={change}"),
                "--".to_owned(),
                root_file(path),
            ])?;
            log.extend(
                [out, err]
                    .into_iter()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty()),
            );
            Ok(temp_change)
        })();
        let forget = self.run(&["workspace", "forget", "--", &name]);
        drop(temp);
        let temp_change = result?;
        forget?;
        // El change temporal sigue a la vista tras olvidar el workspace:
        // rebasado sobre el change ya resuelto, queda con un conflicto (su
        // diff era «conflicto → resolución»). Se abandona.
        let visible = self
            .run(&[
                "--ignore-working-copy",
                "log",
                "--no-graph",
                "--template=change_id",
                &format!("--revisions=present({temp_change})"),
            ])
            .is_ok_and(|(out, _)| !out.trim().is_empty());
        if visible {
            self.run(&["abandon", &temp_change])?;
        }
        Ok(log.join("\n"))
    }
}

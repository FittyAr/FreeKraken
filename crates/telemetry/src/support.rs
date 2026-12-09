//! Logs técnicos para verlos en la app y paquete de soporte (LOG-02).
//!
//! El paquete es un `.zip` que el usuario guarda y, si quiere, adjunta a un
//! reporte: la app no lo envía. Los logs van sin las entradas del Activity
//! Log (nombran repos y ramas) y con cada línea pasada por
//! [`crate::crash::scrub_text`], que quita rutas, URLs, correos y textos
//! entre comillas.

use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use freekraken_db::Database;

use crate::crash::scrub_text;

/// Lo que se lee del final de cada archivo de log.
const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
/// Operaciones de la auditoría que se resumen.
const MAX_OPERATIONS: i64 = 500;

/// Archivos de log, del más nuevo al más viejo.
pub fn log_files(logs_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(logs_dir) else {
        return Vec::new();
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "log"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort_by(|a, b| b.cmp(a));
    files.into_iter().map(|(_, path)| path).collect()
}

/// Últimas `lines` líneas del log más reciente, de la más nueva a la más
/// vieja.
pub fn tail(logs_dir: &Path, lines: usize) -> Vec<String> {
    let newest = log_files(logs_dir).into_iter().find(|path| {
        path.file_name()
            .is_none_or(|n| n != crate::panic_log::FILE_NAME)
    });
    let text = newest
        .and_then(|path| read_end(&path, MAX_LOG_BYTES).ok())
        .unwrap_or_default();
    text.lines().rev().take(lines).map(str::to_owned).collect()
}

fn read_end(path: &Path, max: u64) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(size.saturating_sub(max)))?;
    file.read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    // La primera línea puede estar cortada.
    Ok(if size > max {
        text.split_once('\n')
            .map_or_default(|(_, rest)| rest.to_owned())
    } else {
        text
    })
}

/// Una línea de log lista para salir del equipo, o `None` si no debe salir.
fn clean_line(line: &str) -> Option<String> {
    (!line.contains(crate::ACTIVITY_TARGET)).then(|| scrub_text(line))
}

/// Escribe el paquete en `out`: `sistema.txt` (versiones), `ajustes.toml`
/// (los que se le den, ya sin datos personales), `operaciones.csv` (tipo,
/// código y fecha, sin repos ni comandos) y los logs depurados.
pub fn write_package(
    out: &Path,
    environment: &str,
    settings: &str,
    db: &Database,
    logs_dir: &Path,
) -> std::io::Result<()> {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(out)?);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut add = |name: &str, text: &str| -> std::io::Result<()> {
        zip.start_file(name, options)?;
        zip.write_all(text.as_bytes())
    };
    add("sistema.txt", environment)?;
    add("ajustes.toml", settings)?;

    let mut operations = String::from("at_ms,origin,operation,exit_code\n");
    for entry in freekraken_db::audit::latest(db, MAX_OPERATIONS).map_err(std::io::Error::other)? {
        use std::fmt::Write as _;
        let code = entry.exit_code.map_or_default(|c| c.to_string());
        let _ = writeln!(
            operations,
            "{},{},{},{code}",
            entry.at_ms, entry.origin, entry.operation
        );
    }
    add("operaciones.csv", &operations)?;

    for path in log_files(logs_dir) {
        let Some(name) = path.file_name() else {
            continue;
        };
        let text: String = read_end(&path, MAX_LOG_BYTES)?
            .lines()
            .filter_map(clean_line)
            .flat_map(|line| [line, "\n".to_owned()])
            .collect();
        add(&format!("logs/{}", name.to_string_lossy()), &text)?;
    }
    zip.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn the_package_has_no_paths_nor_repo_names() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        std::fs::create_dir(&logs).unwrap();
        std::fs::write(
            logs.join("freekraken.2026-12-09.log"),
            "INFO freekraken::activity: Repositorio abierto: secreto\n\
             WARN app: no se pudo leer /home/ana/secreto/.git\n",
        )
        .unwrap();
        let db = Database::open_in_memory().unwrap();
        freekraken_db::audit::insert(
            &db,
            &freekraken_db::audit::NewAudit {
                at_ms: 7,
                operation: "push".into(),
                repository_path: Some("/home/ana/secreto".into()),
                exit_code: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        let out = dir.path().join("soporte.zip");
        write_package(&out, "FreeKraken 0.4.0", "[diff]\n", &db, &logs).unwrap();

        let mut zip = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
        let mut all = String::new();
        for ix in 0..zip.len() {
            zip.by_index(ix).unwrap().read_to_string(&mut all).unwrap();
        }
        assert!(all.contains("7,system,push,1"), "{all}");
        assert!(all.contains("no se pudo leer"), "{all}");
        assert!(!all.contains("secreto") && !all.contains("ana"), "{all}");
    }

    #[test]
    fn the_tail_is_newest_first_and_skips_panics() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("freekraken.log"), "uno\ndos\ntres\n").unwrap();
        std::fs::write(dir.path().join("panics.log"), "pánico\n").unwrap();
        assert_eq!(tail(dir.path(), 2), vec!["tres", "dos"]);
    }
}

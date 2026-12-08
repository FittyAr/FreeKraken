//! Registro local de panics.
//!
//! El log normal se escribe en segundo plano y, en Windows, un panic dentro
//! de la ventana termina el proceso al momento (no puede atravesar el código
//! del sistema): la línea nunca llegaría al archivo. Por eso el panic se
//! escribe también, en el acto, en `panics.log` de la carpeta de logs. Solo
//! queda en el equipo; nunca se envía.

use std::io::Write as _;
use std::path::{Path, PathBuf};

/// Nombre del archivo, dentro de la carpeta de logs.
pub const FILE_NAME: &str = "panics.log";

/// Instala el registro sobre el hook que hubiera (el de los reportes de
/// errores o el de la biblioteca estándar), que se sigue llamando después.
pub fn install(logs_dir: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!(target: "panic", "{info}");
        let _ = append(&logs_dir, &entry(&info.to_string(), &backtrace.to_string()));
        previous(info);
    }));
}

fn entry(panic: &str, backtrace: &str) -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let thread = std::thread::current();
    let thread = thread.name().unwrap_or("sin nombre");
    format!(
        "== {seconds} (segundos Unix), hilo «{thread}», versión {}\n{panic}\n{backtrace}\n",
        env!("CARGO_PKG_VERSION")
    )
}

fn append(dir: &Path, text: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(FILE_NAME))?
        .write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panics_are_written_to_the_file() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path().to_path_buf());
        let result = std::thread::Builder::new()
            .name("prueba".into())
            .spawn(|| panic!("algo salió mal"))
            .unwrap()
            .join();
        assert!(result.is_err());
        let _ = std::panic::take_hook();
        let text = std::fs::read_to_string(dir.path().join(FILE_NAME)).unwrap();
        assert!(text.contains("algo salió mal"), "{text}");
        assert!(text.contains("panic_log.rs"), "{text}");
        assert!(text.contains("hilo «prueba»"), "{text}");
    }
}

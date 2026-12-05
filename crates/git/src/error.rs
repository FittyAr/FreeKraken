use std::path::PathBuf;

/// Errores Git tipados. La UI traduce cada variante en un mensaje con acciones.
#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("{0} no es un repositorio Git")]
    NotARepo(PathBuf),

    #[error("el repositorio {0} no es de confianza (safe.directory)")]
    SafeDirectory(PathBuf),

    #[error("objeto no encontrado: {0}")]
    ObjectNotFound(String),

    #[error("operación cancelada")]
    Cancelled,

    #[error("el archivo es demasiado grande ({0} bytes)")]
    TooLarge(u64),

    #[error("error de E/S: {0}")]
    Io(#[from] std::io::Error),

    /// El binario `git` terminó con error.
    #[error("{stderr}")]
    Command {
        /// Subcomando ejecutado (`commit`, `push`…), sin argumentos con datos.
        command: String,
        code: Option<i32>,
        stderr: String,
    },

    /// No se encontró el binario `git`.
    #[error("no se encontró el programa git: {0}")]
    GitNotFound(String),

    /// Cualquier otro error del backend, con su mensaje original.
    #[error("{0}")]
    Backend(String),
}

impl GitError {
    /// Envuelve un error del backend conservando su mensaje encadenado.
    pub fn backend(err: impl std::error::Error) -> Self {
        let mut message = err.to_string();
        let mut source = err.source();
        while let Some(s) = source {
            let text = s.to_string();
            if !message.contains(&text) {
                message.push_str(": ");
                message.push_str(&text);
            }
            source = s.source();
        }
        Self::Backend(message)
    }
}

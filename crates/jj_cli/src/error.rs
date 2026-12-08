/// Errores del backend jj.
#[derive(Debug, thiserror::Error)]
pub enum JjError {
    /// No se encontró el binario `jj`.
    #[error("no se encontró el programa jj: {0}")]
    NotFound(String),

    /// La versión de `jj` es más antigua que la mínima soportada.
    #[error("jj {found} es demasiado antiguo (se necesita {required} o posterior)")]
    TooOld { found: String, required: String },

    /// El binario `jj` terminó con error.
    #[error("{stderr}")]
    Command {
        /// Subcomando ejecutado (`new`, `squash`…), sin argumentos con datos.
        command: String,
        code: Option<i32>,
        stderr: String,
    },

    /// La salida de una plantilla no tiene el formato esperado.
    #[error("salida de jj inesperada: {0}")]
    Parse(String),

    /// El backend no implementa la operación (backends de prueba).
    #[error("operación no disponible: {0}")]
    Unsupported(&'static str),

    #[error("error de E/S: {0}")]
    Io(#[from] std::io::Error),
}

//! Salida por la terminal en Windows.
//!
//! El ejecutable de Windows es de subsistema gráfico (sin ventana de
//! consola), así que lo que imprime se pierde aunque se lance desde una
//! terminal: `--help`, `--version`, `freekraken plugin …` o los errores. Para
//! los comandos que imprimen y terminan, la app se engancha a la consola de
//! la terminal que la lanzó. No se hace al abrir la ventana: cerrar esa
//! terminal cerraría también la app.

/// Engancha la salida a la consola de la terminal que lanzó la app, si la
/// hay y si la salida no está ya redirigida (git, al usar la app como
/// askpass, le pasa sus propias tuberías).
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn attach_parent() {
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    // SAFETY: llamadas sin punteros de entrada; si no hay consola padre,
    // `AttachConsole` falla sin efectos y la salida se sigue descartando.
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_null() {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// En el resto de sistemas la salida ya va a la terminal.
#[cfg(not(windows))]
pub fn attach_parent() {}

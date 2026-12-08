//! Procesos sin ventana de consola.
//!
//! En Windows, la app es de subsistema gráfico: cada programa de consola que
//! lanza (`git`, `jj`, `wsl.exe`, `reg`…) abriría su propia ventana negra
//! mientras corre. [`hide_console`] lo evita; en el resto de sistemas no
//! hace nada.

use std::process::Command;

/// Lanza `cmd` sin ventana de consola (solo Windows).
pub fn hide_console(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        /// `CREATE_NO_WINDOW` de la API de Windows.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

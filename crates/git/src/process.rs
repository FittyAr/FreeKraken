//! Procesos sin ventana de consola.
//!
//! En Windows, la app es de subsistema gráfico: cada programa de consola que
//! lanza (`git`, `jj`, `wsl.exe`, `reg`…) abriría su propia ventana negra
//! mientras corre. [`hide_console`] lo evita; en el resto de sistemas no
//! hace nada.

use std::path::Path;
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

/// Argumentos que llevan `cmd.exe` a `dir` cuando es una carpeta de red
/// (`\\servidor\recurso\…`, también `\\wsl.localhost\…`), o `None` si
/// el programa no es `cmd` o la carpeta no es de red. `cmd` no acepta una
/// carpeta de red como carpeta de trabajo: avisa y arranca en la de Windows.
/// `pushd` sí entra en ella (le asigna una letra de unidad temporal), así que
/// el programa se lanza sin carpeta de trabajo y con `pushd <dir>` detrás de
/// su `/K`.
pub fn cmd_network_dir(program: &Path, dir: &Path) -> Option<[String; 2]> {
    // Se separa a mano: en Unix `Path` no reconoce `\` como separador.
    let program = program.to_string_lossy();
    let name = program.rsplit(['\\', '/']).next().unwrap_or_default();
    let is_cmd = name.eq_ignore_ascii_case("cmd") || name.eq_ignore_ascii_case("cmd.exe");
    let text = dir.to_string_lossy();
    let text = text
        .strip_prefix(r"\\?\UNC\")
        .map_or_else(|| text.to_string(), |rest| format!(r"\\{rest}"));
    let network = text.starts_with(r"\\") || text.starts_with("//");
    (is_cmd && network && !text.starts_with(r"\\?\")).then(|| ["pushd".to_owned(), text])
}

#[cfg(test)]
mod tests {
    use super::cmd_network_dir;
    use std::path::Path;

    #[test]
    fn cmd_enters_network_folders_with_pushd() {
        let args = |program: &str, dir: &str| cmd_network_dir(Path::new(program), Path::new(dir));
        assert_eq!(
            args("cmd", r"\\wsl.localhost\Ubuntu\root\repo"),
            Some([
                "pushd".to_owned(),
                r"\\wsl.localhost\Ubuntu\root\repo".to_owned()
            ])
        );
        assert_eq!(
            args(r"C:\WINDOWS\system32\CMD.EXE", r"\\?\UNC\srv\share\repo"),
            Some(["pushd".to_owned(), r"\\srv\share\repo".to_owned()])
        );
        assert_eq!(args("cmd", r"C:\repo"), None);
        assert_eq!(args("pwsh", r"\\srv\share\repo"), None);
    }
}

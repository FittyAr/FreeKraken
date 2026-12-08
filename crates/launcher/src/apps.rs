//! Editores y terminales externos: detección por sistema operativo y
//! lanzamiento con la carpeta del repo.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Qué tipo de app externa es.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppKind {
    Editor,
    Terminal,
}

/// Editor o terminal instalado (o definido por el usuario).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalApp {
    /// Identificador estable (`code`, `kitty`, `custom`).
    pub id: String,
    pub name: String,
    pub kind: AppKind,
    pub program: PathBuf,
    /// Argumentos; `{path}` se sustituye por la carpeta o el archivo.
    pub args: Vec<String>,
}

/// App conocida que se busca en el sistema.
struct Candidate {
    id: &'static str,
    name: &'static str,
    kind: AppKind,
    /// Ejecutables que se buscan en el `PATH`, en orden.
    commands: &'static [&'static str],
    args: &'static [&'static str],
    /// Nombre de la app en `/Applications` (macOS, con `open -a`).
    mac_app: Option<&'static str>,
}

const fn editor(
    id: &'static str,
    name: &'static str,
    commands: &'static [&'static str],
    mac_app: Option<&'static str>,
) -> Candidate {
    Candidate {
        id,
        name,
        kind: AppKind::Editor,
        commands,
        args: &["{path}"],
        mac_app,
    }
}

const fn terminal(
    id: &'static str,
    name: &'static str,
    commands: &'static [&'static str],
    args: &'static [&'static str],
    mac_app: Option<&'static str>,
) -> Candidate {
    Candidate {
        id,
        name,
        kind: AppKind::Terminal,
        commands,
        args,
        mac_app,
    }
}

/// Identificador de la terminal de WSL.
const WSL_ID: &str = "wsl";

const CANDIDATES: &[Candidate] = &[
    editor(
        "code",
        "Visual Studio Code",
        &["code"],
        Some("Visual Studio Code"),
    ),
    editor("codium", "VSCodium", &["codium"], Some("VSCodium")),
    editor("cursor", "Cursor", &["cursor"], Some("Cursor")),
    editor("windsurf", "Windsurf", &["windsurf"], Some("Windsurf")),
    editor("zed", "Zed", &["zed", "zeditor"], Some("Zed")),
    editor("subl", "Sublime Text", &["subl"], Some("Sublime Text")),
    editor(
        "idea",
        "IntelliJ IDEA",
        &["idea", "idea64.exe"],
        Some("IntelliJ IDEA"),
    ),
    editor("rustrover", "RustRover", &["rustrover"], Some("RustRover")),
    editor("pycharm", "PyCharm", &["pycharm", "charm"], Some("PyCharm")),
    editor("webstorm", "WebStorm", &["webstorm"], Some("WebStorm")),
    editor("clion", "CLion", &["clion"], Some("CLion")),
    editor("goland", "GoLand", &["goland"], Some("GoLand")),
    editor("phpstorm", "PhpStorm", &["phpstorm"], Some("PhpStorm")),
    editor("rider", "Rider", &["rider"], Some("Rider")),
    editor("rubymine", "RubyMine", &["rubymine"], Some("RubyMine")),
    editor("datagrip", "DataGrip", &["datagrip"], Some("DataGrip")),
    editor(
        "android-studio",
        "Android Studio",
        &["studio", "android-studio", "studio64.exe"],
        Some("Android Studio"),
    ),
    editor("fleet", "Fleet", &["fleet"], Some("Fleet")),
    editor("lapce", "Lapce", &["lapce"], Some("Lapce")),
    editor("kate", "Kate", &["kate"], None),
    // Neovim con interfaz gráfica: el `nvim` de terminal necesita una
    // terminal y se configura como editor personalizado.
    editor(
        "neovim",
        "Neovim",
        &["neovide", "nvim-qt", "gnvim"],
        Some("Neovide"),
    ),
    editor(
        "gedit",
        "Editor de texto (gedit)",
        &["gedit", "gnome-text-editor"],
        None,
    ),
    editor("emacs", "Emacs", &["emacs"], Some("Emacs")),
    editor("notepadpp", "Notepad++", &["notepad++"], None),
    editor("mate", "TextMate", &["mate"], Some("TextMate")),
    editor("bbedit", "BBEdit", &["bbedit"], Some("BBEdit")),
    editor("xcode", "Xcode", &["xed"], Some("Xcode")),
    terminal("wt", "Windows Terminal", &["wt"], &["-d", "{path}"], None),
    terminal(
        "pwsh",
        "PowerShell",
        &["pwsh", "powershell"],
        &["-NoExit"],
        None,
    ),
    terminal("cmd", "Símbolo del sistema", &["cmd"], &["/K"], None),
    terminal(
        "git-bash",
        "Git Bash",
        &["git-bash", "git-bash.exe"],
        &["--cd={path}"],
        None,
    ),
    terminal(WSL_ID, "WSL", &["wsl.exe"], &["--cd", "{path}"], None),
    terminal(
        "kgx",
        "Consola de GNOME",
        &["kgx"],
        &["--working-directory={path}"],
        None,
    ),
    terminal(
        "gnome-terminal",
        "GNOME Terminal",
        &["gnome-terminal"],
        &["--working-directory={path}"],
        None,
    ),
    terminal(
        "ptyxis",
        "Ptyxis",
        &["ptyxis"],
        &["--working-directory={path}"],
        None,
    ),
    terminal(
        "konsole",
        "Konsole",
        &["konsole"],
        &["--workdir", "{path}"],
        None,
    ),
    terminal(
        "kitty",
        "kitty",
        &["kitty"],
        &["--directory", "{path}"],
        Some("kitty"),
    ),
    terminal(
        "alacritty",
        "Alacritty",
        &["alacritty"],
        &["--working-directory", "{path}"],
        Some("Alacritty"),
    ),
    terminal(
        "wezterm",
        "WezTerm",
        &["wezterm"],
        &["start", "--cwd", "{path}"],
        Some("WezTerm"),
    ),
    terminal("ghostty", "Ghostty", &["ghostty"], &[], Some("Ghostty")),
    terminal(
        "foot",
        "foot",
        &["foot"],
        &["--working-directory={path}"],
        None,
    ),
    terminal(
        "xfce4-terminal",
        "Terminal de Xfce",
        &["xfce4-terminal"],
        &["--working-directory={path}"],
        None,
    ),
    terminal(
        "tilix",
        "Tilix",
        &["tilix"],
        &["--working-directory={path}"],
        None,
    ),
    terminal("xterm", "XTerm", &["xterm"], &[], None),
    terminal("macos-terminal", "Terminal", &[], &[], Some("Terminal")),
    terminal("iterm", "iTerm", &[], &[], Some("iTerm")),
    terminal("warp", "Warp", &[], &[], Some("Warp")),
];

/// Apps de `kind` instaladas, en el orden de preferencia.
pub fn detect(kind: AppKind) -> Vec<ExternalApp> {
    CANDIDATES
        .iter()
        .filter(|c| c.kind == kind)
        .filter_map(|c| {
            let program = c
                .commands
                .iter()
                .find_map(|cmd| which::which(cmd).ok())
                .or_else(|| windows_install(c.id));
            if let Some(program) = program {
                return Some(ExternalApp {
                    id: c.id.to_owned(),
                    name: c.name.to_owned(),
                    kind,
                    program,
                    args: c.args.iter().map(|a| (*a).to_owned()).collect(),
                });
            }
            let app = c.mac_app.filter(|_| cfg!(target_os = "macos"))?;
            let bundle = Path::new("/Applications").join(format!("{app}.app"));
            let system = Path::new("/System/Applications/Utilities").join(format!("{app}.app"));
            (bundle.exists() || system.exists()).then(|| ExternalApp {
                id: c.id.to_owned(),
                name: c.name.to_owned(),
                kind,
                program: PathBuf::from("open"),
                args: vec!["-a".into(), app.into(), "{path}".into()],
            })
        })
        .collect()
}

/// Ruta de instalación habitual en Windows de las apps que no suelen estar
/// en el `PATH` (Git Bash).
fn windows_install(id: &str) -> Option<PathBuf> {
    if !cfg!(windows) || id != "git-bash" {
        return None;
    }
    ["ProgramFiles", "ProgramW6432", "LOCALAPPDATA"]
        .iter()
        .filter_map(std::env::var_os)
        .flat_map(|base| {
            let base = PathBuf::from(base);
            [
                base.join("Git").join("git-bash.exe"),
                base.join("Programs").join("Git").join("git-bash.exe"),
            ]
        })
        .find(|p| p.is_file())
}

/// Marcador alternativo de la ruta en las líneas de comando personalizadas.
const TARGET_PATH: &str = "%TARGET_PATH%";

/// App a partir de una línea de comando del usuario (`code -n {path}`).
/// `%TARGET_PATH%` equivale a `{path}`. Sin ninguno de los dos, la ruta se
/// añade al final.
pub fn custom_app(kind: AppKind, command_line: &str) -> Option<ExternalApp> {
    let mut words = shell_words::split(command_line).ok()?.into_iter();
    let program = PathBuf::from(words.next()?);
    let mut args: Vec<String> = words.map(|w| w.replace(TARGET_PATH, "{path}")).collect();
    if !args.iter().any(|a| a.contains("{path}")) && kind == AppKind::Editor {
        args.push("{path}".into());
    }
    Some(ExternalApp {
        id: "custom".into(),
        name: command_line.to_owned(),
        kind,
        program,
        args,
    })
}

/// Abre el programa en una ventana de consola nueva (`CREATE_NEW_CONSOLE`).
#[cfg(windows)]
fn new_console(command: &mut Command) {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    command.creation_flags(CREATE_NEW_CONSOLE);
}

#[cfg(not(windows))]
fn new_console(_: &mut Command) {}

impl ExternalApp {
    /// Comando para abrir `path` (sin lanzarlo).
    pub fn command(&self, path: &Path) -> Command {
        let text = path.display().to_string();
        let mut command = Command::new(&self.program);
        match freekraken_git::wsl::wsl_path(path).filter(|_| self.id == WSL_ID) {
            // La terminal de WSL abre la distribución del repo, no la
            // predeterminada, ya en su carpeta de Linux.
            Some(wsl) => {
                command.args(freekraken_git::wsl::shell_args(&wsl));
            }
            None => {
                command.args(self.args.iter().map(|a| a.replace("{path}", &text)));
            }
        }
        // Las terminales sin opción de carpeta arrancan donde se lanzan.
        let dir = if path.is_dir() {
            Some(path)
        } else {
            path.parent()
        };
        if let Some(dir) = dir.filter(|d| d.is_dir()) {
            match freekraken_git::cmd_network_dir(&self.program, dir).filter(|_| {
                self.args
                    .last()
                    .is_some_and(|a| a.eq_ignore_ascii_case("/K"))
            }) {
                // `cmd` no arranca en una carpeta de red: entra con `pushd`.
                Some(pushd) => {
                    command.args(pushd);
                }
                None => {
                    command.current_dir(dir);
                }
            }
        }
        if self.kind == AppKind::Terminal && cfg!(windows) {
            // En Windows las terminales son programas de consola (PowerShell,
            // cmd, `wsl.exe`): lanzados desde una app gráfica y con la E/S a
            // nulo, no abren ninguna ventana. Necesitan una consola propia.
            new_console(&mut command);
        } else {
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
        }
        command
    }

    /// Lanza la app con `path` sin esperar a que termine.
    pub fn launch(&self, path: &Path) -> std::io::Result<()> {
        let mut child = self.command(path).spawn()?;
        // Se recoge el proceso al terminar para no dejar zombis.
        std::thread::Builder::new()
            .name("app-externa".into())
            .spawn(move || {
                let _ = child.wait();
            })?;
        Ok(())
    }
}

/// Muestra `path` en el gestor de archivos del sistema.
pub fn reveal(path: &Path) -> Result<(), opener::OpenError> {
    opener::reveal(path)
}

/// Abre `target` (archivo o URL) con la app predeterminada del sistema.
pub fn open_default(target: &Path) -> Result<(), opener::OpenError> {
    opener::open(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn custom_commands_get_the_path() {
        let app = custom_app(AppKind::Editor, "my-editor --new-window").unwrap();
        assert_eq!(app.program, PathBuf::from("my-editor"));
        assert_eq!(app.args, ["--new-window", "{path}"]);

        let app = custom_app(AppKind::Editor, "'/opt/my editor/bin' -g {path}:1").unwrap();
        assert_eq!(app.program, PathBuf::from("/opt/my editor/bin"));
        assert_eq!(app.args, ["-g", "{path}:1"]);
        assert!(custom_app(AppKind::Editor, "  ").is_none());

        let app = custom_app(AppKind::Terminal, "term --cwd=%TARGET_PATH%").unwrap();
        assert_eq!(app.args, ["--cwd={path}"]);
    }

    #[test]
    fn commands_substitute_the_path_and_run_in_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let app = ExternalApp {
            id: "t".into(),
            name: "t".into(),
            kind: AppKind::Terminal,
            program: "term".into(),
            args: vec!["--dir={path}".into()],
        };
        let command = app.command(dir.path());
        let args: Vec<_> = command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, [format!("--dir={}", dir.path().display())]);
        assert_eq!(command.get_current_dir(), Some(dir.path()));
    }

    #[test]
    fn cmd_enters_network_folders_with_pushd() {
        let dir = tempfile::tempdir().unwrap();
        let app = ExternalApp {
            id: "cmd".into(),
            name: "cmd".into(),
            kind: AppKind::Terminal,
            program: "cmd".into(),
            args: vec!["/K".into()],
        };
        // Una carpeta local: se arranca en ella.
        let command = app.command(dir.path());
        assert_eq!(command.get_args().count(), 1);
        assert_eq!(command.get_current_dir(), Some(dir.path()));
    }

    #[test]
    fn the_wsl_terminal_opens_the_distribution_of_the_repo() {
        let app = ExternalApp {
            id: WSL_ID.into(),
            name: "WSL".into(),
            kind: AppKind::Terminal,
            program: "wsl.exe".into(),
            args: vec!["--cd".into(), "{path}".into()],
        };
        let args = |path: &str| -> Vec<String> {
            app.command(Path::new(path))
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(
            args(r"\\wsl.localhost\Debian\srv\repo"),
            ["-d", "Debian", "--cd", "/srv/repo"]
        );
        // Fuera de WSL, la distribución predeterminada en esa carpeta.
        assert_eq!(args(r"C:\code\repo"), ["--cd", r"C:\code\repo"]);
    }

    #[test]
    fn detection_only_returns_the_requested_kind() {
        assert!(
            detect(AppKind::Editor)
                .iter()
                .all(|a| a.kind == AppKind::Editor)
        );
        assert!(
            detect(AppKind::Terminal)
                .iter()
                .all(|a| a.kind == AppKind::Terminal)
        );
    }
}

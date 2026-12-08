//! Agentes lanzados a mano (AGENT-01).
//!
//! La app sabe qué agente lanzó ella misma, pero alguien puede abrir una
//! terminal y escribir el comando a mano. Para la tarjeta del worktree se
//! busca un proceso cuyo programa coincida con el de algún agente de
//! `[[tools.agents]]` (la primera palabra de su línea):
//!
//! - entre los descendientes del shell de cada terminal integrada;
//! - en todo el sistema, con su carpeta de trabajo dentro de un worktree del
//!   repo: así se ven los agentes de una terminal externa;
//! - en los worktrees de WSL (con la app en Windows), entre los procesos de
//!   su distribución, que Windows no ve: los lista `wsl.exe -d <distro>`
//!   (ver [`freekraken_git::wsl::PROCESS_SCRIPT`]).
//!
//! La lista de procesos del sistema la da `sysinfo`, que funciona igual en
//! Linux, Windows y macOS.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use freekraken_git::wsl;

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// Nombre del programa de una línea de agente: la primera palabra, sin
/// ruta ni extensión y en minúsculas (`/usr/bin/Agente.exe` → `agente`).
pub fn agent_program(line: &str) -> Option<String> {
    let first = shell_words::split(line.trim()).ok()?.into_iter().next()?;
    program_stem(OsStr::new(&first))
}

/// Nombre comparable de un programa o de un argumento que lo nombra.
fn program_stem(value: &OsStr) -> Option<String> {
    // Las dos barras separan carpetas: una línea pensada para Windows
    // también se entiende en otro sistema.
    let value = value.to_string_lossy();
    let name = value.rsplit(['/', '\\']).next()?.to_lowercase();
    let stem = [".exe", ".cmd", ".bat", ".js", ".mjs", ".py"]
        .iter()
        .find_map(|ext| name.strip_suffix(ext))
        .unwrap_or(&name)
        .to_owned();
    (!stem.is_empty()).then_some(stem)
}

/// Un proceso visto por la búsqueda.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProcessInfo {
    pid: u32,
    parent: Option<u32>,
    /// Nombres con los que puede coincidir: el del proceso, el del
    /// ejecutable y los dos primeros argumentos (un intérprete como `node`
    /// lleva el script del agente en el segundo).
    names: Vec<String>,
    /// Carpeta de trabajo, si se pudo leer.
    cwd: Option<PathBuf>,
}

/// Agentes encontrados por [`find_agents`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoundAgents {
    /// Por pid de shell, el índice del agente que corre bajo él.
    pub shells: HashMap<u32, usize>,
    /// Por índice en la lista de worktrees, el índice del agente que corre
    /// con su carpeta de trabajo dentro de él.
    pub worktrees: HashMap<usize, usize>,
}

/// Índice en `programs` del agente con el que coincide `names`.
fn agent_index(names: &[String], programs: &[Option<String>]) -> Option<usize> {
    programs.iter().position(|program| {
        program
            .as_ref()
            .is_some_and(|p| names.iter().any(|n| n == p))
    })
}

/// Profundidad máxima bajo el shell (shell → envoltorio → intérprete → agente).
const MAX_DEPTH: usize = 6;

/// Para cada shell de `shells`, el índice en `programs` del primer agente
/// que tenga entre sus descendientes.
fn match_agents(
    processes: &[ProcessInfo],
    shells: &[u32],
    programs: &[Option<String>],
) -> HashMap<u32, usize> {
    let mut children: HashMap<u32, Vec<&ProcessInfo>> = HashMap::new();
    for process in processes {
        if let Some(parent) = process.parent {
            children.entry(parent).or_default().push(process);
        }
    }
    let mut found = HashMap::new();
    for &shell in shells {
        let mut seen = HashSet::from([shell]);
        let mut level = vec![shell];
        'search: for _ in 0..MAX_DEPTH {
            let mut next = Vec::new();
            for pid in level {
                for child in children.get(&pid).into_iter().flatten() {
                    if !seen.insert(child.pid) {
                        continue;
                    }
                    if let Some(ix) = agent_index(&child.names, programs) {
                        found.insert(shell, ix);
                        break 'search;
                    }
                    next.push(child.pid);
                }
            }
            if next.is_empty() {
                break;
            }
            level = next;
        }
    }
    found
}

/// Forma comparable de una carpeta: componentes sin `.` ni prefijo
/// verbatim de Windows (`\\?\`) y, en Windows, en minúsculas.
fn comparable(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    let text = text
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| text.strip_prefix(r"\\?\").map(str::to_owned))
        .unwrap_or_else(|| text.into_owned());
    let text = if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    };
    Path::new(&text)
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect()
}

/// Para cada proceso de un agente, el worktree que contiene su carpeta de
/// trabajo (el más interior, si hay worktrees anidados).
fn match_worktrees(
    processes: &[ProcessInfo],
    roots: &[(usize, PathBuf)],
    programs: &[Option<String>],
) -> HashMap<usize, usize> {
    let mut found = HashMap::new();
    for process in processes {
        let Some(cwd) = &process.cwd else { continue };
        let Some(agent) = agent_index(&process.names, programs) else {
            continue;
        };
        let inner = roots
            .iter()
            .filter(|(_, root)| cwd.starts_with(root))
            .max_by_key(|(_, root)| root.components().count());
        if let Some((worktree, _)) = inner {
            found.entry(*worktree).or_insert(agent);
        }
    }
    found
}

/// Procesos del sistema, con su carpeta de trabajo si `cwd`.
fn system_processes(cwd: bool) -> Vec<ProcessInfo> {
    let mut system = System::new();
    let mut kind = ProcessRefreshKind::new()
        .with_cmd(UpdateKind::Always)
        .with_exe(UpdateKind::Always);
    if cwd {
        kind = kind.with_cwd(UpdateKind::Always);
    }
    system.refresh_processes_specifics(ProcessesToUpdate::All, kind);
    system
        .processes()
        .iter()
        .map(|(pid, process)| {
            let mut names: Vec<String> = [Some(process.name())]
                .into_iter()
                .chain([process.exe().map(Path::as_os_str)])
                .chain(process.cmd().iter().take(2).map(|a| Some(a.as_os_str())))
                .flatten()
                .filter_map(program_stem)
                .collect();
            names.dedup();
            ProcessInfo {
                pid: pid.as_u32(),
                parent: process.parent().map(Pid::as_u32),
                names,
                cwd: process
                    .cwd()
                    .filter(|c| !c.as_os_str().is_empty())
                    .map(comparable),
            }
        })
        .collect()
}

/// Procesos de una distribución de WSL, con sus carpetas en Linux. Vacío si
/// `wsl.exe` no responde.
fn wsl_processes(distro: &str) -> Vec<ProcessInfo> {
    // Sin `CREATE_NO_WINDOW`, cada sondeo abriría una consola en Windows.
    let output = freekraken_git::hide_console(&mut std::process::Command::new("wsl.exe"))
        .args(wsl::process_list_args(distro))
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    linux_processes(&String::from_utf8_lossy(&output.stdout))
}

/// Procesos de la salida de [`wsl::PROCESS_SCRIPT`].
fn linux_processes(output: &str) -> Vec<ProcessInfo> {
    wsl::parse_processes(output)
        .into_iter()
        .map(|process| {
            let mut names: Vec<String> = process
                .args
                .iter()
                .filter_map(|a| program_stem(OsStr::new(a)))
                .collect();
            names.dedup();
            ProcessInfo {
                pid: process.pid,
                parent: Some(process.parent),
                names,
                cwd: Some(PathBuf::from(process.cwd)),
            }
        })
        .collect()
}

/// Busca agentes en marcha bajo cada shell de `shells` y con la carpeta de
/// trabajo dentro de alguno de `worktrees`. `lines` son las líneas de
/// comando de `[[tools.agents]]`. Lee la tabla de procesos del sistema (y,
/// para los worktrees de WSL, la de su distribución): llamarla en segundo
/// plano.
pub fn find_agents(shells: &[u32], worktrees: &[PathBuf], lines: &[String]) -> FoundAgents {
    let programs: Vec<Option<String>> = lines.iter().map(|l| agent_program(l)).collect();
    if programs.iter().all(Option::is_none) {
        return FoundAgents::default();
    }
    // Los worktrees de WSL, por distribución, con su ruta en Linux.
    let mut local_roots = Vec::new();
    let mut wsl_roots: HashMap<String, Vec<(usize, PathBuf)>> = HashMap::new();
    for (ix, path) in worktrees.iter().enumerate() {
        if let Some(found) = wsl::on_host(path) {
            wsl_roots
                .entry(found.distro)
                .or_default()
                .push((ix, PathBuf::from(found.linux)));
            continue;
        }
        local_roots.push((ix, comparable(path)));
        if let Ok(real) = std::fs::canonicalize(path) {
            local_roots.push((ix, comparable(&real)));
        }
    }
    let mut found = FoundAgents::default();
    if !shells.is_empty() || !local_roots.is_empty() {
        let processes = system_processes(!local_roots.is_empty());
        found.shells = match_agents(&processes, shells, &programs);
        found.worktrees = match_worktrees(&processes, &local_roots, &programs);
    }
    for (distro, roots) in wsl_roots {
        let processes = wsl_processes(&distro);
        for (worktree, agent) in match_worktrees(&processes, &roots, &programs) {
            found.worktrees.entry(worktree).or_insert(agent);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn process(pid: u32, parent: u32, names: &[&str]) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent: Some(parent),
            names: names.iter().map(|n| (*n).to_owned()).collect(),
            cwd: None,
        }
    }

    fn in_dir(mut process: ProcessInfo, cwd: &str) -> ProcessInfo {
        process.cwd = Some(PathBuf::from(cwd));
        process
    }

    #[test]
    fn programs_are_compared_without_path_or_extension() {
        assert_eq!(
            agent_program("/usr/bin/Agente --x {task}"),
            Some("agente".into())
        );
        assert_eq!(
            agent_program("'C:\\\\Tools\\\\mi agente.exe' {task}"),
            Some("mi agente".into())
        );
        assert_eq!(agent_program("   "), None);
        assert_eq!(agent_program("sin 'cerrar"), None);
    }

    #[test]
    fn agents_are_found_under_their_shell() {
        let processes = vec![
            process(10, 1, &["bash"]),
            process(11, 10, &["node", "agente"]),
            process(20, 1, &["zsh"]),
            process(21, 20, &["vim"]),
            process(22, 21, &["otro"]),
            // Un agente fuera de las terminales no cuenta.
            process(30, 1, &["agente"]),
        ];
        let programs = vec![Some("otro".to_owned()), Some("agente".to_owned())];
        let found = match_agents(&processes, &[10, 20, 99], &programs);
        assert_eq!(found, HashMap::from([(10, 1), (20, 0)]));
        assert!(match_agents(&processes, &[10], &[None]).is_empty());
    }

    #[test]
    fn cycles_in_the_process_table_do_not_hang() {
        let processes = vec![process(10, 11, &["a"]), process(11, 10, &["b"])];
        assert!(match_agents(&processes, &[10], &[Some("z".into())]).is_empty());
    }

    #[test]
    fn agents_are_found_in_the_innermost_worktree() {
        let processes = vec![
            in_dir(process(10, 1, &["agente"]), "/src/repo/sub"),
            in_dir(process(11, 1, &["otro"]), "/src/repo/.wt/tarea/x"),
            in_dir(process(12, 1, &["agente"]), "/src/repos"),
            in_dir(process(13, 1, &["vim"]), "/src/otro"),
            process(14, 1, &["otro"]),
        ];
        let roots = vec![
            (0, PathBuf::from("/src/repo")),
            (1, PathBuf::from("/src/repo/.wt/tarea")),
            (2, PathBuf::from("/src/otro")),
        ];
        let programs = vec![Some("agente".to_owned()), Some("otro".to_owned())];
        assert_eq!(
            match_worktrees(&processes, &roots, &programs),
            HashMap::from([(0, 0), (1, 1)])
        );
    }

    #[test]
    fn processes_of_a_distribution_are_matched_by_their_folder() {
        let output = "lrwxrwxrwx 1 a a 0 Dec  8 10:36 /proc/7/cwd -> /home/ana/repo/src\n\
                      #\n    7     1 node /home/ana/.local/bin/agente.js\n";
        let processes = linux_processes(output);
        let roots = vec![(3, PathBuf::from("/home/ana/repo"))];
        let programs = vec![Some("agente".to_owned())];
        assert_eq!(
            match_worktrees(&processes, &roots, &programs),
            HashMap::from([(3, 0)])
        );
    }

    #[test]
    fn verbatim_prefixes_are_ignored() {
        assert_eq!(
            comparable(Path::new(r"\\?\UNC\wsl$\x")),
            comparable(Path::new(r"\\wsl$\x"))
        );
        assert_eq!(comparable(Path::new("/a/./b")), PathBuf::from("/a/b"));
    }

    #[cfg(unix)]
    #[test]
    fn a_real_child_process_is_found() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("lanzar sleep");
        let me = std::process::id();
        let found = find_agents(&[me], &[], &["sleep {task}".to_owned(), "nada".to_owned()]);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(found.shells.get(&me), Some(&0));
    }

    #[cfg(unix)]
    #[test]
    fn an_agent_in_an_external_terminal_is_found_by_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(worktree.join("src")).unwrap();
        // Un proceso que no desciende de ninguna terminal de la app.
        let mut child = std::process::Command::new("sleep")
            .arg("31")
            .current_dir(worktree.join("src"))
            .spawn()
            .expect("lanzar sleep");
        let worktrees = [dir.path().join("otro"), worktree];
        let lines = ["nada".to_owned(), "sleep {task}".to_owned()];
        // Recién lanzado, el hijo puede no haber cambiado aún de carpeta.
        let mut found = FoundAgents::default();
        for _ in 0..50 {
            found = find_agents(&[], &worktrees, &lines);
            if !found.worktrees.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(found.worktrees.get(&1), Some(&1));
        assert_eq!(found.worktrees.get(&0), None);
    }
}

//! Agentes lanzados a mano en un shell de la terminal integrada (AGENT-01).
//!
//! La app sabe qué agente lanzó ella misma, pero alguien puede abrir una
//! terminal y escribir el comando a mano. Para la tarjeta del worktree se
//! busca, entre los procesos descendientes del shell de cada terminal, uno
//! cuyo programa coincida con el de algún agente de `[[tools.agents]]`
//! (la primera palabra de su línea). La lista de procesos la da `sysinfo`,
//! que funciona igual en Linux, Windows y macOS.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::Path;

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
                    let hit = programs.iter().position(|program| {
                        program
                            .as_ref()
                            .is_some_and(|p| child.names.iter().any(|n| n == p))
                    });
                    if let Some(ix) = hit {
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

/// Busca agentes en marcha bajo cada shell. `lines` son las líneas de
/// comando de `[[tools.agents]]`; devuelve, por pid de shell, el índice
/// del agente encontrado. Lee la tabla de procesos del sistema: llamarla
/// en segundo plano.
pub fn find_agents(shells: &[u32], lines: &[String]) -> HashMap<u32, usize> {
    let programs: Vec<Option<String>> = lines.iter().map(|l| agent_program(l)).collect();
    if shells.is_empty() || programs.iter().all(Option::is_none) {
        return HashMap::new();
    }
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        ProcessRefreshKind::new()
            .with_cmd(UpdateKind::Always)
            .with_exe(UpdateKind::Always),
    );
    let processes: Vec<ProcessInfo> = system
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
            }
        })
        .collect();
    match_agents(&processes, shells, &programs)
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
        }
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

    #[cfg(unix)]
    #[test]
    fn a_real_child_process_is_found() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("lanzar sleep");
        let me = std::process::id();
        let found = find_agents(&[me], &["sleep {task}".to_owned(), "nada".to_owned()]);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(found.get(&me), Some(&0));
    }
}

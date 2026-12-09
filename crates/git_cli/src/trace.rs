//! Qué comandos de git ejecutó una operación, para el Activity Log y la
//! auditoría. No sale del equipo.

use std::ffi::OsStr;
use std::sync::{Arc, Mutex};

/// Comandos que se guardan por operación: una de muchos pasos no llena el
/// registro.
const MAX_COMMANDS: usize = 40;
/// Caracteres de cada argumento (un mensaje de commit largo se corta).
const MAX_ARG: usize = 120;

/// Subcomandos que solo leen: no cuentan como parte de la operación.
const READ_ONLY: &[&str] = &[
    "cat-file",
    "cherry",
    "count-objects",
    "describe",
    "diff",
    "diff-index",
    "diff-tree",
    "for-each-ref",
    "log",
    "ls-files",
    "ls-tree",
    "merge-base",
    "merge-tree",
    "name-rev",
    "rev-list",
    "rev-parse",
    "show",
    "show-ref",
    "status",
    "symbolic-ref",
    "var",
    "version",
];

/// Apunta los comandos que cambian algo, con sus argumentos.
#[derive(Debug, Clone, Default)]
pub struct CommandTrace(Arc<Mutex<Vec<String>>>);

impl CommandTrace {
    pub(crate) fn record<S: AsRef<OsStr>>(&self, args: &[S]) {
        let args: Vec<String> = args
            .iter()
            .map(|a| shorten(&a.as_ref().to_string_lossy()))
            .collect();
        if is_read_only(&args) {
            return;
        }
        if let Ok(mut commands) = self.0.lock()
            && commands.len() < MAX_COMMANDS
        {
            commands.push(format!("git {}", quote(&args)));
        }
    }

    /// Los comandos apuntados, en orden.
    pub fn commands(&self) -> Vec<String> {
        self.0.lock().map_or_else(|_| Vec::new(), |c| c.clone())
    }
}

fn is_read_only(args: &[String]) -> bool {
    let Some(ix) = args.iter().position(|a| !a.starts_with('-')) else {
        return true;
    };
    let rest = &args[ix + 1..];
    match args[ix].as_str() {
        "config" => rest.iter().any(|a| {
            a == "get" || a == "list" || a.starts_with("--get") || a == "--list" || a == "-l"
        }),
        // `git stash list` y `git stash show` solo leen.
        "stash" | "worktree" | "notes" => rest
            .first()
            .is_some_and(|a| matches!(a.as_str(), "list" | "show")),
        name => READ_ONLY.contains(&name),
    }
}

fn shorten(arg: &str) -> String {
    // De un mensaje de varias líneas basta la primera.
    let line = arg.lines().next().unwrap_or_default();
    if line.len() == arg.len() && arg.chars().count() <= MAX_ARG {
        return arg.to_owned();
    }
    let mut short: String = line.chars().take(MAX_ARG).collect();
    short.push('…');
    short
}

fn quote(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if a.is_empty() || a.contains(char::is_whitespace) {
                format!("'{a}'")
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_commands_that_change_something_are_kept() {
        let trace = CommandTrace::default();
        trace.record(&["rev-parse", "HEAD"]);
        trace.record(&["config", "--get", "user.name"]);
        trace.record(&["stash", "list"]);
        trace.record(&["commit", "-m", "Uno\n\nCuerpo largo"]);
        trace.record(&["stash", "push"]);
        assert_eq!(
            trace.commands(),
            vec!["git commit -m Uno…", "git stash push"]
        );
    }
}

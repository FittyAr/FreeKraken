//! Mutaciones jj y sus argumentos.
//!
//! Los revsets se pasan siempre como `--opción=valor`, así un valor que
//! empiece por `-` no se confunde con una opción. Los nombres de bookmark
//! que jj interpreta como patrón van como `exact:"…"` y las rutas como
//! `root-file:"…"` (ruta exacta desde la raíz del workspace).

/// Qué se mueve al hacer rebase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebaseMode {
    /// Solo la revisión; sus descendientes pasan a su padre (`-r`).
    Revision,
    /// La revisión con sus descendientes (`-s`).
    Source,
    /// Toda la rama relativa al destino (`-b`).
    Branch,
}

/// Lado que se queda al resolver un conflicto con las herramientas
/// integradas de jj.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveSide {
    /// El primer lado (`:ours`).
    Ours,
    /// El segundo lado (`:theirs`).
    Theirs,
}

/// Una mutación con el binario `jj`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JjCommand {
    /// Change vacío sobre `parents` (o sobre `@` si está vacío).
    New {
        parents: Vec<String>,
        message: Option<String>,
    },
    /// Cambia la descripción de `revision`.
    Describe {
        revision: String,
        message: String,
    },
    /// Pasa a editar `revision` en el árbol de trabajo.
    Edit {
        revision: String,
    },
    /// Mueve los cambios de `from` a `into` (por defecto, a su padre). El
    /// mensaje evita que jj abra un editor al juntar dos descripciones.
    Squash {
        from: String,
        into: Option<String>,
        message: Option<String>,
    },
    /// Separa `paths` de `revision` en un change nuevo (el primero, con
    /// `message`); el resto se queda en el original.
    Split {
        revision: String,
        paths: Vec<String>,
        message: String,
    },
    Rebase {
        revision: String,
        onto: String,
        mode: RebaseMode,
    },
    Abandon {
        revision: String,
    },
    /// Crea `name` en `revision`.
    CreateBookmark {
        name: String,
        revision: String,
    },
    /// Mueve (o crea) `name` a `revision`, también hacia atrás o de lado.
    SetBookmark {
        name: String,
        revision: String,
    },
    DeleteBookmark {
        name: String,
    },
    /// Empieza a seguir `name@remote`.
    TrackBookmark {
        name: String,
        remote: String,
    },
    GitFetch {
        remote: Option<String>,
    },
    /// Sube los bookmarks seguidos (o solo `bookmark`).
    GitPush {
        remote: Option<String>,
        bookmark: Option<String>,
    },
    /// Resuelve el conflicto de `path` en `revision` quedándose con un lado.
    Resolve {
        revision: String,
        path: String,
        side: ResolveSide,
    },
    /// Deshace la última operación.
    Undo,
    /// Rehace la última operación deshecha.
    Redo,
    /// Deja el repo como estaba tras la operación `id`.
    RestoreOperation {
        id: String,
    },
    /// Aplica la inversa de la operación `id`.
    RevertOperation {
        id: String,
    },
}

/// Literal de cadena de jj (revsets, filesets, nombres exactos): entre `"`,
/// con `\` y `"` escapados.
fn quoted(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Fileset de una ruta exacta desde la raíz del workspace.
pub(crate) fn root_file(path: &str) -> String {
    format!("root-file:{}", quoted(path))
}

fn exact(name: &str) -> String {
    format!("exact:{}", quoted(name))
}

/// Une las descripciones no vacías como lo hace jj al hacer squash: la del
/// destino primero y luego la del origen, separadas por una línea en blanco.
pub fn combine_descriptions(into: &str, from: &str) -> String {
    let parts: Vec<&str> = [into, from]
        .into_iter()
        .map(str::trim_end)
        .filter(|d| !d.trim().is_empty())
        .collect();
    let mut out = parts.join("\n\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

impl JjCommand {
    /// Argumentos tras las opciones globales.
    #[allow(clippy::too_many_lines, reason = "un brazo por comando")]
    pub fn args(&self) -> Vec<String> {
        let mut args: Vec<String> = Vec::new();
        let mut push = |items: &[&str]| args.extend(items.iter().map(|s| (*s).to_owned()));
        match self {
            JjCommand::New { parents, message } => {
                push(&["new"]);
                if let Some(message) = message {
                    args.push(format!("--message={message}"));
                }
                args.push("--".into());
                if parents.is_empty() {
                    args.push("@".into());
                }
                args.extend(parents.iter().cloned());
            }
            JjCommand::Describe { revision, message } => {
                push(&["describe"]);
                args.push(format!("--message={message}"));
                args.push("--".into());
                args.push(revision.clone());
            }
            JjCommand::Edit { revision } => {
                push(&["edit", "--"]);
                args.push(revision.clone());
            }
            JjCommand::Squash {
                from,
                into,
                message,
            } => {
                push(&["squash"]);
                match into {
                    Some(into) => {
                        args.push(format!("--from={from}"));
                        args.push(format!("--into={into}"));
                    }
                    None => args.push(format!("--revision={from}")),
                }
                if let Some(message) = message {
                    args.push(format!("--message={message}"));
                }
            }
            JjCommand::Split {
                revision,
                paths,
                message,
            } => {
                push(&["split"]);
                args.push(format!("--revision={revision}"));
                args.push(format!("--message={message}"));
                args.push("--".into());
                args.extend(paths.iter().map(|p| root_file(p)));
            }
            JjCommand::Rebase {
                revision,
                onto,
                mode,
            } => {
                push(&["rebase"]);
                let flag = match mode {
                    RebaseMode::Revision => "--revision",
                    RebaseMode::Source => "--source",
                    RebaseMode::Branch => "--branch",
                };
                args.push(format!("{flag}={revision}"));
                args.push(format!("--onto={onto}"));
            }
            JjCommand::Abandon { revision } => {
                push(&["abandon", "--"]);
                args.push(revision.clone());
            }
            JjCommand::CreateBookmark { name, revision } => {
                push(&["bookmark", "create"]);
                args.push(format!("--revision={revision}"));
                args.push("--".into());
                args.push(name.clone());
            }
            JjCommand::SetBookmark { name, revision } => {
                push(&["bookmark", "set"]);
                args.push(format!("--revision={revision}"));
                args.push("--".into());
                args.push(name.clone());
            }
            JjCommand::DeleteBookmark { name } => {
                push(&["bookmark", "delete", "--"]);
                args.push(exact(name));
            }
            JjCommand::TrackBookmark { name, remote } => {
                push(&["bookmark", "track", "--"]);
                args.push(format!("{}@{}", quoted(name), quoted(remote)));
            }
            JjCommand::GitFetch { remote } => {
                push(&["git", "fetch"]);
                if let Some(remote) = remote {
                    args.push(format!("--remote={}", exact(remote)));
                }
            }
            JjCommand::GitPush { remote, bookmark } => {
                push(&["git", "push"]);
                if let Some(remote) = remote {
                    args.push(format!("--remote={}", exact(remote)));
                }
                if let Some(bookmark) = bookmark {
                    args.push(format!("--bookmark={}", exact(bookmark)));
                }
            }
            JjCommand::Resolve {
                revision,
                path,
                side,
            } => {
                push(&["resolve"]);
                args.push(format!("--revision={revision}"));
                args.push(
                    match side {
                        ResolveSide::Ours => "--tool=:ours",
                        ResolveSide::Theirs => "--tool=:theirs",
                    }
                    .into(),
                );
                args.push("--".into());
                args.push(root_file(path));
            }
            JjCommand::Undo => push(&["undo"]),
            JjCommand::Redo => push(&["redo"]),
            JjCommand::RestoreOperation { id } => {
                push(&["operation", "restore", "--"]);
                args.push(id.clone());
            }
            JjCommand::RevertOperation { id } => {
                push(&["operation", "revert", "--"]);
                args.push(id.clone());
            }
        }
        args
    }

    /// Usa la red (fetch y push): puede tardar y pedir credenciales.
    pub fn is_network(&self) -> bool {
        matches!(self, JjCommand::GitFetch { .. } | JjCommand::GitPush { .. })
    }

    /// Clave de i18n (`jj.op.*`) que describe la operación en la UI.
    pub fn label_key(&self) -> &'static str {
        match self {
            JjCommand::New { .. } => "jj.op.new",
            JjCommand::Describe { .. } => "jj.op.describe",
            JjCommand::Edit { .. } => "jj.op.edit",
            JjCommand::Squash { .. } => "jj.op.squash",
            JjCommand::Split { .. } => "jj.op.split",
            JjCommand::Rebase { .. } => "jj.op.rebase",
            JjCommand::Abandon { .. } => "jj.op.abandon",
            JjCommand::CreateBookmark { .. } => "jj.op.create_bookmark",
            JjCommand::SetBookmark { .. } => "jj.op.set_bookmark",
            JjCommand::DeleteBookmark { .. } => "jj.op.delete_bookmark",
            JjCommand::TrackBookmark { .. } => "jj.op.track_bookmark",
            JjCommand::GitFetch { .. } => "jj.op.fetch",
            JjCommand::GitPush { .. } => "jj.op.push",
            JjCommand::Resolve { .. } => "jj.op.resolve",
            JjCommand::Undo => "jj.op.undo",
            JjCommand::Redo => "jj.op.redo",
            JjCommand::RestoreOperation { .. } => "jj.op.restore",
            JjCommand::RevertOperation { .. } => "jj.op.revert",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn args(command: &JjCommand) -> Vec<String> {
        command.args()
    }

    #[test]
    fn new_defaults_to_the_working_copy() {
        assert_eq!(
            args(&JjCommand::New {
                parents: Vec::new(),
                message: None
            }),
            vec!["new", "--", "@"]
        );
        assert_eq!(
            args(&JjCommand::New {
                parents: vec!["abc".into(), "def".into()],
                message: Some("Fusión".into()),
            }),
            vec!["new", "--message=Fusión", "--", "abc", "def"]
        );
    }

    #[test]
    fn values_that_look_like_options_stay_values() {
        assert_eq!(
            args(&JjCommand::Describe {
                revision: "abc".into(),
                message: "--help".into()
            }),
            vec!["describe", "--message=--help", "--", "abc"]
        );
        assert_eq!(
            args(&JjCommand::CreateBookmark {
                name: "-raro".into(),
                revision: "abc".into()
            }),
            vec!["bookmark", "create", "--revision=abc", "--", "-raro"]
        );
    }

    #[test]
    fn edit_and_abandon_take_positional_revisions() {
        assert_eq!(
            args(&JjCommand::Edit {
                revision: "abc".into()
            }),
            vec!["edit", "--", "abc"]
        );
        assert_eq!(
            args(&JjCommand::Abandon {
                revision: "abc".into()
            }),
            vec!["abandon", "--", "abc"]
        );
    }

    #[test]
    fn squash_into_the_parent_or_another_change() {
        assert_eq!(
            args(&JjCommand::Squash {
                from: "abc".into(),
                into: None,
                message: None
            }),
            vec!["squash", "--revision=abc"]
        );
        assert_eq!(
            args(&JjCommand::Squash {
                from: "abc".into(),
                into: Some("def".into()),
                message: Some("Junto\n".into()),
            }),
            vec!["squash", "--from=abc", "--into=def", "--message=Junto\n"]
        );
    }

    #[test]
    fn split_selects_exact_files() {
        assert_eq!(
            args(&JjCommand::Split {
                revision: "abc".into(),
                paths: vec!["src/a b.rs".into(), "dir/\"q\".txt".into()],
                message: "Primera parte".into(),
            }),
            vec![
                "split",
                "--revision=abc",
                "--message=Primera parte",
                "--",
                r#"root-file:"src/a b.rs""#,
                r#"root-file:"dir/\"q\".txt""#,
            ]
        );
    }

    #[test]
    fn rebase_modes() {
        let rebase = |mode| {
            args(&JjCommand::Rebase {
                revision: "abc".into(),
                onto: "main".into(),
                mode,
            })
        };
        assert_eq!(
            rebase(RebaseMode::Revision),
            vec!["rebase", "--revision=abc", "--onto=main"]
        );
        assert_eq!(rebase(RebaseMode::Source)[1], "--source=abc");
        assert_eq!(rebase(RebaseMode::Branch)[1], "--branch=abc");
    }

    #[test]
    fn bookmark_patterns_are_exact() {
        assert_eq!(
            args(&JjCommand::DeleteBookmark {
                name: "feat/*".into()
            }),
            vec!["bookmark", "delete", "--", r#"exact:"feat/*""#]
        );
        assert_eq!(
            args(&JjCommand::TrackBookmark {
                name: "main".into(),
                remote: "origin".into()
            }),
            vec!["bookmark", "track", "--", r#""main"@"origin""#]
        );
        assert_eq!(
            args(&JjCommand::GitPush {
                remote: Some("origin".into()),
                bookmark: Some("main".into()),
            }),
            vec![
                "git",
                "push",
                r#"--remote=exact:"origin""#,
                r#"--bookmark=exact:"main""#
            ]
        );
        assert_eq!(
            args(&JjCommand::GitFetch { remote: None }),
            vec!["git", "fetch"]
        );
    }

    #[test]
    fn resolve_keeps_one_side_of_an_exact_file() {
        assert_eq!(
            args(&JjCommand::Resolve {
                revision: "abc".into(),
                path: "src/a b.rs".into(),
                side: ResolveSide::Theirs,
            }),
            vec![
                "resolve",
                "--revision=abc",
                "--tool=:theirs",
                "--",
                r#"root-file:"src/a b.rs""#
            ]
        );
    }

    #[test]
    fn operation_log_commands() {
        assert_eq!(args(&JjCommand::Undo), vec!["undo"]);
        assert_eq!(args(&JjCommand::Redo), vec!["redo"]);
        assert_eq!(
            args(&JjCommand::RestoreOperation { id: "abc".into() }),
            vec!["operation", "restore", "--", "abc"]
        );
        assert_eq!(
            args(&JjCommand::RevertOperation { id: "abc".into() }),
            vec!["operation", "revert", "--", "abc"]
        );
    }

    #[test]
    fn network_commands_and_labels() {
        assert!(JjCommand::GitFetch { remote: None }.is_network());
        assert!(!JjCommand::Undo.is_network());
        assert_eq!(JjCommand::Undo.label_key(), "jj.op.undo");
    }

    #[test]
    fn descriptions_combine_like_jj() {
        assert_eq!(
            combine_descriptions("Destino\n", "Origen\n"),
            "Destino\n\nOrigen\n"
        );
        assert_eq!(combine_descriptions("", "Origen"), "Origen\n");
        assert_eq!(combine_descriptions("Destino\n", "  \n"), "Destino\n");
        assert_eq!(combine_descriptions("", ""), "");
    }
}

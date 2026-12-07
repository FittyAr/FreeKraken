//! Plantillas propias de `jj` y el parseo de su salida.
//!
//! Cada plantilla emite un objeto JSON por línea: los textos pasan por
//! `escape_json()` (las descripciones con saltos de línea, comillas o
//! caracteres de control no rompen el formato), los ids son hex y los
//! booleanos se escriben con `if(…, "true", "false")`. Los campos que falten
//! toman su valor por defecto, así que una versión de jj que añada o quite
//! uno no rompe la lectura.

use freekraken_git::FileStatus;
use serde::Deserialize;

use crate::model::{Bookmark, Change, ChangedFile, JjSignature, OpEntry};
use crate::{JjError, Result};

/// Plantilla de `jj log` (el `self` es un `Commit`).
pub(crate) const LOG: &str = concat!(
    r#"'{"change_id":"' ++ change_id"#,
    r#" ++ '","short":"' ++ change_id.shortest(8)"#,
    r#" ++ '","commit_id":"' ++ commit_id"#,
    r#" ++ '","parents":[' ++ parents.map(|p| '"' ++ p.commit_id() ++ '"').join(",")"#,
    r#" ++ '],"description":' ++ description.escape_json()"#,
    r#" ++ ',"author_name":' ++ author.name().escape_json()"#,
    r#" ++ ',"author_email":' ++ stringify(author.email()).escape_json()"#,
    r#" ++ ',"author_time":' ++ author.timestamp().format("%s")"#,
    r#" ++ ',"bookmarks":[' ++ local_bookmarks.map(|b| stringify(b.name()).escape_json()).join(",")"#,
    r#" ++ '],"remote_bookmarks":[' ++ remote_bookmarks.map(|b| stringify(b.name() ++ "@" ++ b.remote()).escape_json()).join(",")"#,
    r#" ++ '],"tags":[' ++ tags.map(|t| stringify(t.name()).escape_json()).join(",")"#,
    r#" ++ '],"working_copy":' ++ if(current_working_copy, "true", "false")"#,
    r#" ++ ',"conflict":' ++ if(conflict, "true", "false")"#,
    r#" ++ ',"empty":' ++ if(empty, "true", "false")"#,
    r#" ++ ',"immutable":' ++ if(immutable, "true", "false")"#,
    r#" ++ ',"divergent":' ++ if(divergent, "true", "false")"#,
    r#" ++ ',"root":' ++ if(root, "true", "false")"#,
    r#" ++ '}' ++ "\n""#,
);

/// Plantilla de `jj op log` (el `self` es una `Operation`).
pub(crate) const OP_LOG: &str = concat!(
    r#"'{"id":"' ++ id"#,
    r#" ++ '","description":' ++ description.first_line().escape_json()"#,
    r#" ++ ',"time":' ++ time.end().format("%s")"#,
    r#" ++ ',"user":' ++ user.escape_json()"#,
    r#" ++ ',"current":' ++ if(current_operation, "true", "false")"#,
    r#" ++ ',"snapshot":' ++ if(snapshot, "true", "false")"#,
    r#" ++ '}' ++ "\n""#,
);

/// Plantilla de `jj bookmark list` (el `self` es un `CommitRef`).
pub(crate) const BOOKMARKS: &str = concat!(
    r#"'{"name":' ++ stringify(name).escape_json()"#,
    r#" ++ ',"remote":' ++ if(remote, stringify(remote).escape_json(), "null")"#,
    r#" ++ ',"target":' ++ if(normal_target, '"' ++ normal_target.commit_id() ++ '"', "null")"#,
    r#" ++ ',"conflict":' ++ if(conflict, "true", "false")"#,
    r#" ++ ',"tracked":' ++ if(tracked, "true", "false")"#,
    r#" ++ '}' ++ "\n""#,
);

/// Plantilla de `jj diff` (el `self` es un `TreeDiffEntry`).
pub(crate) const FILES: &str = concat!(
    r#"'{"status":"' ++ status_char"#,
    r#" ++ '","path":' ++ stringify(path).escape_json()"#,
    r#" ++ ',"source":' ++ stringify(source.path()).escape_json()"#,
    r#" ++ '}' ++ "\n""#,
);

/// Remoto interno con el que jj sigue las ramas de Git en repos colocados:
/// duplica los bookmarks locales y no se muestra.
const GIT_TRACKING_REMOTE: &str = "git";

#[derive(Deserialize, Default)]
#[serde(default)]
#[allow(clippy::struct_excessive_bools, reason = "marcas independientes de jj")]
struct RawChange {
    change_id: String,
    short: String,
    commit_id: String,
    parents: Vec<String>,
    description: String,
    author_name: String,
    author_email: String,
    author_time: i64,
    bookmarks: Vec<String>,
    remote_bookmarks: Vec<String>,
    tags: Vec<String>,
    working_copy: bool,
    conflict: bool,
    empty: bool,
    immutable: bool,
    divergent: bool,
    root: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawOp {
    id: String,
    description: String,
    time: i64,
    user: String,
    current: bool,
    snapshot: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawBookmark {
    name: String,
    remote: Option<String>,
    target: Option<String>,
    conflict: bool,
    tracked: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawFile {
    status: String,
    path: String,
    source: String,
}

/// Interpreta cada línea no vacía de `output` como un objeto JSON.
fn parse_lines<T: for<'de> Deserialize<'de>>(output: &str, what: &str) -> Result<Vec<T>> {
    output
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(ix, line)| {
            serde_json::from_str(line.trim())
                .map_err(|err| JjError::Parse(format!("{what}, línea {}: {err}", ix + 1)))
        })
        .collect()
}

/// Los nombres de bookmarks y remotos se escriben como símbolos de revset:
/// con comillas si tienen caracteres especiales. Se las quita.
fn unquote_symbol(symbol: &str) -> String {
    if symbol.len() >= 2 && symbol.starts_with('"') && symbol.ends_with('"') {
        serde_json::from_str(symbol).unwrap_or_else(|_| symbol[1..symbol.len() - 1].to_owned())
    } else {
        symbol.to_owned()
    }
}

/// Separa `nombre@remoto` (el remoto no lleva `@`; el nombre sí puede).
fn split_remote(symbol: &str) -> (String, Option<String>) {
    match symbol.rsplit_once('@') {
        Some((name, remote)) if !name.is_empty() => {
            (unquote_symbol(name), Some(unquote_symbol(remote)))
        }
        _ => (unquote_symbol(symbol), None),
    }
}

/// Changes de `jj log -T` con la plantilla [`LOG`].
pub fn parse_changes(output: &str) -> Result<Vec<Change>> {
    let raw: Vec<RawChange> = parse_lines(output, "jj log")?;
    raw.into_iter()
        .map(|raw| {
            if raw.commit_id.is_empty() || raw.change_id.is_empty() {
                return Err(JjError::Parse("jj log: change sin id".into()));
            }
            let remote_bookmarks = raw
                .remote_bookmarks
                .iter()
                .map(|symbol| split_remote(symbol))
                .filter(|(_, remote)| remote.as_deref() != Some(GIT_TRACKING_REMOTE))
                .map(|(name, remote)| match remote {
                    Some(remote) => format!("{name}@{remote}"),
                    None => name,
                })
                .collect();
            let short_id = if raw.short.is_empty() {
                raw.change_id.chars().take(8).collect()
            } else {
                raw.short
            };
            Ok(Change {
                change_id: raw.change_id,
                short_id,
                commit_id: raw.commit_id,
                parents: raw.parents,
                description: raw.description,
                author: JjSignature {
                    name: raw.author_name,
                    email: raw.author_email,
                    time: raw.author_time,
                },
                bookmarks: raw.bookmarks.iter().map(|b| unquote_symbol(b)).collect(),
                remote_bookmarks,
                tags: raw.tags.iter().map(|t| unquote_symbol(t)).collect(),
                working_copy: raw.working_copy,
                conflict: raw.conflict,
                empty: raw.empty,
                immutable: raw.immutable,
                divergent: raw.divergent,
                root: raw.root,
            })
        })
        .collect()
}

/// Operaciones de `jj op log -T` con la plantilla [`OP_LOG`].
pub fn parse_operations(output: &str) -> Result<Vec<OpEntry>> {
    let raw: Vec<RawOp> = parse_lines(output, "jj op log")?;
    Ok(raw
        .into_iter()
        .filter(|op| !op.id.is_empty())
        .map(|op| OpEntry {
            id: op.id,
            description: op.description,
            time: op.time,
            user: op.user,
            current: op.current,
            snapshot: op.snapshot,
        })
        .collect())
}

/// Bookmarks de `jj bookmark list --all-remotes -T` con la plantilla
/// [`BOOKMARKS`], sin el remoto interno `git`.
pub fn parse_bookmarks(output: &str) -> Result<Vec<Bookmark>> {
    let raw: Vec<RawBookmark> = parse_lines(output, "jj bookmark list")?;
    Ok(raw
        .into_iter()
        .filter(|b| !b.name.is_empty())
        .map(|b| Bookmark {
            name: unquote_symbol(&b.name),
            remote: b.remote.map(|r| unquote_symbol(&r)),
            target: b.target,
            conflict: b.conflict,
            tracked: b.tracked,
        })
        .filter(|b| b.remote.as_deref() != Some(GIT_TRACKING_REMOTE))
        .collect())
}

/// Archivos de `jj diff -T` con la plantilla [`FILES`].
pub fn parse_files(output: &str) -> Result<Vec<ChangedFile>> {
    let raw: Vec<RawFile> = parse_lines(output, "jj diff")?;
    Ok(raw
        .into_iter()
        .filter(|f| !f.path.is_empty())
        .map(|f| {
            let status = match f.status.as_str() {
                "A" => FileStatus::Added,
                "D" => FileStatus::Deleted,
                "R" => FileStatus::Renamed,
                "C" => FileStatus::Copied,
                _ => FileStatus::Modified,
            };
            let source = (matches!(status, FileStatus::Renamed | FileStatus::Copied)
                && f.source != f.path
                && !f.source.is_empty())
            .then_some(f.source);
            ChangedFile {
                path: f.path,
                source,
                status,
            }
        })
        .collect())
}

/// Versión de `jj --version` (`jj 0.48.0` o `jj 0.48.0-abc123`).
pub fn parse_version(output: &str) -> Option<(u32, u32, u32)> {
    let word = output.split_whitespace().nth(1)?;
    let core = word.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u32>().ok());
    Some((
        parts.next()??,
        parts.next()??,
        parts.next().flatten().unwrap_or(0),
    ))
}

/// Rutas de `jj resolve --list`: una por línea, seguida de varios espacios
/// y una descripción como `2-sided conflict` o `2-sided conflict including
/// 1 deletion`.
pub fn parse_conflict_list(output: &str) -> Vec<String> {
    output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let path = match line.rfind("-sided conflict") {
                Some(end) => line[..end].trim_end_matches(|c: char| c.is_ascii_digit()),
                None => line.split("  ").next().unwrap_or(line),
            };
            let path = path.trim_end();
            // jj escribe las rutas con el separador del sistema.
            if cfg!(windows) {
                path.replace('\\', "/")
            } else {
                path.to_owned()
            }
        })
        .filter(|path| !path.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// Dos changes tal como los escribe la plantilla: el working copy con una
    /// descripción de varias líneas y comillas, y su padre con bookmarks.
    const LOG_OUTPUT: &str = concat!(
        r#"{"change_id":"zzzzmvtlpkyqrwnqzzzzmvtlpkyqrwnq","short":"zzzzmvtl","commit_id":"1111111111111111111111111111111111111111","parents":["2222222222222222222222222222222222222222"],"description":"Arregla \"login\"\n\nCuerpo\n","author_name":"Ana Prueba","author_email":"ana@example.com","author_time":1767225600,"bookmarks":[],"remote_bookmarks":[],"tags":[],"working_copy":true,"conflict":false,"empty":false,"immutable":false,"divergent":false,"root":false}"#,
        "\n",
        r#"{"change_id":"kkkkmvtlpkyqrwnqzzzzmvtlpkyqrwnq","short":"kkkk","commit_id":"2222222222222222222222222222222222222222","parents":["0000000000000000000000000000000000000000"],"description":"","author_name":"Ana Prueba","author_email":"ana@example.com","author_time":1767225660,"bookmarks":["main","\"raro nombre\""],"remote_bookmarks":["main@origin","main@git"],"tags":["v1"],"working_copy":false,"conflict":true,"empty":true,"immutable":true,"divergent":false,"root":false}"#,
        "\n\n",
    );

    #[test]
    fn parses_changes() {
        let changes = parse_changes(LOG_OUTPUT).expect("parsear");
        assert_eq!(changes.len(), 2);
        let wc = &changes[0];
        assert_eq!(wc.short_id, "zzzzmvtl");
        assert_eq!(wc.summary(), "Arregla \"login\"");
        assert_eq!(wc.description, "Arregla \"login\"\n\nCuerpo\n");
        assert!(wc.working_copy);
        assert_eq!(wc.parents, vec!["2".repeat(40)]);
        assert_eq!(wc.author.time, 1_767_225_600);
        assert!(wc.oid().is_some());
        let parent = &changes[1];
        assert_eq!(parent.bookmarks, vec!["main", "raro nombre"]);
        // El seguimiento interno `@git` no se muestra.
        assert_eq!(parent.remote_bookmarks, vec!["main@origin"]);
        assert_eq!(parent.tags, vec!["v1"]);
        assert!(parent.conflict && parent.empty && parent.immutable);
        assert_eq!(parent.short_id, "kkkk");
    }

    #[test]
    fn missing_fields_take_defaults() {
        let changes = parse_changes(r#"{"change_id":"zz","commit_id":"abcd","campo_nuevo":[1,2]}"#)
            .expect("parsear");
        assert_eq!(changes[0].short_id, "zz");
        assert!(changes[0].parents.is_empty());
        assert!(!changes[0].working_copy);
        // Un commit id que no es un oid Git no rompe nada: solo no hay diff.
        assert_eq!(changes[0].oid(), None);
    }

    #[test]
    fn broken_output_is_an_error_with_its_line() {
        let err = parse_changes("{\"change_id\":\"a\",\"commit_id\":\"b\"}\nno es json\n")
            .expect_err("debe fallar");
        assert!(err.to_string().contains("línea 2"), "{err}");
        let err = parse_changes(r#"{"description":"sin ids"}"#).expect_err("sin ids");
        assert!(matches!(err, JjError::Parse(_)));
    }

    #[test]
    fn parses_the_operation_log() {
        let output = concat!(
            r#"{"id":"aaaabbbbccccddddeeee","description":"new empty commit","time":1767225700,"user":"ana@pc","current":true,"snapshot":false}"#,
            "\n",
            r#"{"id":"1111222233334444","description":"snapshot working copy","time":1767225600,"user":"ana@pc","current":false,"snapshot":true}"#,
            "\n",
        );
        let ops = parse_operations(output).expect("parsear");
        assert_eq!(ops.len(), 2);
        assert!(ops[0].current);
        assert_eq!(ops[0].short_id(), "aaaabbbbcccc");
        assert!(ops[1].snapshot);
        assert_eq!(ops[1].time, 1_767_225_600);
    }

    #[test]
    fn parses_bookmarks_without_git_tracking() {
        let output = concat!(
            r#"{"name":"main","remote":null,"target":"1111111111111111111111111111111111111111","conflict":false,"tracked":false}"#,
            "\n",
            r#"{"name":"main","remote":"origin","target":"1111111111111111111111111111111111111111","conflict":false,"tracked":true}"#,
            "\n",
            r#"{"name":"main","remote":"git","target":"1111111111111111111111111111111111111111","conflict":false,"tracked":true}"#,
            "\n",
            r#"{"name":"lío","remote":null,"target":null,"conflict":true,"tracked":false}"#,
            "\n",
        );
        let bookmarks = parse_bookmarks(output).expect("parsear");
        let names: Vec<String> = bookmarks.iter().map(Bookmark::display_name).collect();
        assert_eq!(names, vec!["main", "main@origin", "lío"]);
        assert!(bookmarks[1].tracked);
        assert!(bookmarks[2].conflict);
        assert_eq!(bookmarks[2].target, None);
    }

    #[test]
    fn parses_changed_files() {
        let output = concat!(
            r#"{"status":"M","path":"src/lib.rs","source":"src/lib.rs"}"#,
            "\n",
            r#"{"status":"R","path":"nuevo.txt","source":"viejo.txt"}"#,
            "\n",
            r#"{"status":"A","path":"con espacio.md","source":"con espacio.md"}"#,
            "\n",
            r#"{"status":"D","path":"fuera","source":"fuera"}"#,
            "\n",
        );
        let files = parse_files(output).expect("parsear");
        assert_eq!(files.len(), 4);
        assert_eq!(files[0].status, FileStatus::Modified);
        assert_eq!(files[0].source, None);
        assert_eq!(files[1].status, FileStatus::Renamed);
        assert_eq!(files[1].source.as_deref(), Some("viejo.txt"));
        assert_eq!(files[2].path, "con espacio.md");
        assert_eq!(files[3].status, FileStatus::Deleted);
    }

    #[test]
    fn parses_conflict_lists() {
        let output = concat!(
            "a.txt    2-sided conflict\n",
            "dir/con espacio.md    3-sided conflict including 1 deletion\n",
            "\n",
        );
        assert_eq!(
            parse_conflict_list(output),
            vec!["a.txt", "dir/con espacio.md"]
        );
        assert_eq!(parse_conflict_list("raro    algo\n"), vec!["raro"]);
    }

    #[test]
    fn symbols_lose_their_quotes() {
        assert_eq!(unquote_symbol("main"), "main");
        assert_eq!(unquote_symbol(r#""con \"comillas\"""#), "con \"comillas\"");
        assert_eq!(split_remote("feat@x@origin").0, "feat@x");
        assert_eq!(split_remote("solo"), ("solo".to_owned(), None));
    }

    #[test]
    fn parses_versions() {
        assert_eq!(parse_version("jj 0.48.0\n"), Some((0, 48, 0)));
        assert_eq!(parse_version("jj 0.36.1-abcdef0123"), Some((0, 36, 1)));
        assert_eq!(parse_version("jj 1.2"), Some((1, 2, 0)));
        assert_eq!(parse_version("otra cosa"), None);
    }

    #[test]
    fn templates_only_use_known_escapes() {
        // jj solo admite estas secuencias dentro de un literal entre `"`.
        for template in [LOG, OP_LOG, BOOKMARKS, FILES] {
            let mut chars = template.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    let next = chars.next();
                    assert!(
                        matches!(next, Some('n' | '"' | '\\' | 't' | 'r' | '0' | 'e' | 'x')),
                        "escape desconocido en {template}"
                    );
                }
            }
            assert!(template.ends_with(r#"'}' ++ "\n""#));
        }
    }
}

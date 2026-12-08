//! Autocompletado de órdenes `git` en la terminal integrada: subórdenes,
//! ramas, etiquetas y remotos del repo. Trabaja sobre el texto de la línea
//! hasta el cursor, sin saber dónde acaba el prompt: busca el último `git `
//! de la línea.

/// Subórdenes que se ofrecen tras `git `.
pub const SUBCOMMANDS: &[&str] = &[
    "add",
    "am",
    "bisect",
    "blame",
    "branch",
    "checkout",
    "cherry-pick",
    "clean",
    "clone",
    "commit",
    "config",
    "describe",
    "diff",
    "fetch",
    "grep",
    "init",
    "log",
    "maintenance",
    "merge",
    "mv",
    "pull",
    "push",
    "range-diff",
    "rebase",
    "reflog",
    "remote",
    "reset",
    "restore",
    "revert",
    "rm",
    "show",
    "stash",
    "status",
    "submodule",
    "switch",
    "tag",
    "worktree",
];

/// Subórdenes cuyo argumento suele ser una referencia.
const TAKES_REF: &[&str] = &[
    "branch",
    "checkout",
    "cherry-pick",
    "diff",
    "log",
    "merge",
    "rebase",
    "reset",
    "restore",
    "revert",
    "show",
    "switch",
    "tag",
    "range-diff",
    "describe",
];

/// Subórdenes que reciben primero un remoto y luego una rama.
const TAKES_REMOTE: &[&str] = &["fetch", "pull", "push"];

/// Nombres del repo que se pueden completar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitWords {
    /// Ramas locales.
    pub branches: Vec<String>,
    /// Ramas remotas (`origin/main`).
    pub remote_branches: Vec<String>,
    pub tags: Vec<String>,
    pub remotes: Vec<String>,
}

/// Resultado de completar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCompletion {
    /// Lo que se está escribiendo (la palabra hasta el cursor).
    pub word: String,
    /// Texto que hay que añadir tras el cursor: lo común a todos los
    /// candidatos, con un espacio si solo hay uno.
    pub insert: String,
    /// Candidatos que empiezan por `word`, ordenados.
    pub candidates: Vec<String>,
}

/// Completa la orden `git` de `line` (el texto hasta el cursor). `None` si
/// la línea no es una orden `git` o nada encaja.
pub fn complete(line: &str, words: &GitWords) -> Option<GitCompletion> {
    let start = git_start(line)?;
    let command = &line[start..];
    let mut args: Vec<&str> = command.split_whitespace().collect();
    // La palabra en curso: vacía si la línea acaba en espacio.
    let word = if command.ends_with(char::is_whitespace) {
        ""
    } else {
        args.pop().unwrap_or("")
    };
    // `args[0]` es `git`; se saltan las opciones globales.
    let positional: Vec<&str> = args
        .iter()
        .skip(1)
        .copied()
        .filter(|a| !a.starts_with('-'))
        .collect();
    if word.starts_with('-') {
        return None;
    }
    let pool: Vec<&str> = match positional.as_slice() {
        [] => SUBCOMMANDS.to_vec(),
        [sub, rest @ ..] if TAKES_REMOTE.contains(sub) => {
            if rest.is_empty() {
                words.remotes.iter().map(String::as_str).collect()
            } else {
                words.branches.iter().map(String::as_str).collect()
            }
        }
        [sub, ..] if TAKES_REF.contains(sub) => words
            .branches
            .iter()
            .chain(&words.remote_branches)
            .chain(&words.tags)
            .map(String::as_str)
            .collect(),
        _ => return None,
    };
    let mut candidates: Vec<String> = pool
        .into_iter()
        .filter(|c| c.starts_with(word))
        .map(str::to_owned)
        .collect();
    candidates.sort();
    candidates.dedup();
    if candidates.is_empty() {
        return None;
    }
    let common = common_prefix(&candidates);
    let mut insert = common[word.len()..].to_owned();
    if candidates.len() == 1 {
        insert.push(' ');
    }
    Some(GitCompletion {
        word: word.to_owned(),
        insert,
        candidates,
    })
}

/// Byte donde empieza el último `git` de la línea que es una palabra suelta
/// seguida de un espacio.
fn git_start(line: &str) -> Option<usize> {
    line.match_indices("git ")
        .map(|(ix, _)| ix)
        .filter(|&ix| {
            line[..ix].chars().next_back().is_none_or(|c| {
                c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | '>' | '$' | '#' | '%')
            })
        })
        .last()
}

fn common_prefix(words: &[String]) -> &str {
    let Some(first) = words.first() else {
        return "";
    };
    let mut len = first.len();
    for word in &words[1..] {
        len = first
            .char_indices()
            .zip(word.chars())
            .take_while(|((_, a), b)| a == b)
            .last()
            .map_or(0, |((ix, a), _)| ix + a.len_utf8())
            .min(len);
    }
    &first[..len]
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn words() -> GitWords {
        GitWords {
            branches: vec!["main".into(), "feature/login".into(), "fix-menu".into()],
            remote_branches: vec!["origin/main".into()],
            tags: vec!["v1.0".into()],
            remotes: vec!["origin".into(), "upstream".into()],
        }
    }

    #[test]
    fn subcommands_complete_after_the_prompt() {
        let done = complete("~/repo $ git che", &words()).unwrap();
        assert_eq!(done.candidates, ["checkout", "cherry-pick"]);
        assert_eq!(done.insert, "");
        let done = complete("PS C:\\repo> git sta", &words()).unwrap();
        assert_eq!(done.candidates, ["stash", "status"]);
        assert_eq!(done.insert, "");
        let done = complete("$ git rese", &words()).unwrap();
        assert_eq!(done.candidates, ["reset"]);
        assert_eq!(done.insert, "t ");
        let done = complete("$ git re", &words()).unwrap();
        assert_eq!(done.insert, "");
        let done = complete("$ git cherry", &words()).unwrap();
        assert_eq!(done.insert, "-pick ");
        let done = complete("$ git comm", &words()).unwrap();
        assert_eq!(done.insert, "it ");
    }

    #[test]
    fn refs_and_remotes_depend_on_the_subcommand() {
        let done = complete("$ git switch fe", &words()).unwrap();
        assert_eq!(done.insert, "ature/login ");
        let done = complete("$ git log -p o", &words()).unwrap();
        assert_eq!(done.candidates, ["origin/main"]);
        let done = complete("$ git push ", &words()).unwrap();
        assert_eq!(done.candidates, ["origin", "upstream"]);
        let done = complete("$ git push origin m", &words()).unwrap();
        assert_eq!(done.candidates, ["main"]);
    }

    #[test]
    fn other_lines_are_left_alone() {
        assert_eq!(complete("$ ls fe", &words()), None);
        assert_eq!(complete("$ digit sta", &words()), None);
        assert_eq!(complete("$ git switch --", &words()), None);
        assert_eq!(complete("$ git zzz", &words()), None);
        assert_eq!(complete("$ git add src", &words()), None);
    }
}

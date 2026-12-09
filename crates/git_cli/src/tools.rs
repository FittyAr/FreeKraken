//! Herramientas externas de diff y merge que git encuentra en el equipo
//! (EXT-03): las que conoce y las que el usuario configuró.

use crate::GitCli;

/// Una herramienta disponible: el nombre para `--tool` y cómo se llama.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalTool {
    pub id: String,
    pub name: String,
}

/// Herramientas que corren en una terminal: la app no tiene dónde abrirlas.
const TERMINAL: &[&str] = &[
    "emerge",
    "nvimdiff",
    "nvimdiff1",
    "nvimdiff2",
    "nvimdiff3",
    "vimdiff",
    "vimdiff1",
    "vimdiff2",
    "vimdiff3",
];

impl GitCli {
    pub fn diff_tools(&self) -> Vec<ExternalTool> {
        self.external_tools("difftool")
    }

    pub fn merge_tools(&self) -> Vec<ExternalTool> {
        self.external_tools("mergetool")
    }

    fn external_tools(&self, command: &str) -> Vec<ExternalTool> {
        // En inglés: el texto de ayuda separa las disponibles del resto.
        self.clone()
            .with_env("LC_ALL", "C")
            .run(&[command, "--tool-help"], None)
            .map_or_else(|_| Vec::new(), |out| parse_tool_help(&out.stdout))
    }
}

fn parse_tool_help(text: &str) -> Vec<ExternalTool> {
    text.lines()
        .take_while(|line| !line.contains("not currently available"))
        .filter(|line| line.starts_with("\t\t") || line.starts_with("        "))
        .filter_map(|line| {
            let line = line.trim();
            let (id, name) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            // Las del usuario salen como `nombre.cmd orden…`.
            let own = id.strip_suffix(".cmd");
            let id = own.unwrap_or(id);
            let name = if own.is_some() {
                id
            } else {
                let name = name.trim();
                let name = name.strip_prefix("Use ").unwrap_or(name);
                name.split(" (requires").next().unwrap_or(name)
            };
            (!id.is_empty() && !TERMINAL.contains(&id)).then(|| ExternalTool {
                id: id.to_owned(),
                name: if name.is_empty() { id } else { name }.to_owned(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn only_the_available_graphical_tools_are_listed() {
        let text = "'git difftool --tool=<tool>' may be set to one of the following:\n\
            \t\tmeld             Use Meld (requires a graphical session)\n\
            \t\tvimdiff          Use Vim\n\n\
            \tuser-defined:\n\
            \t\tmio.cmd /opt/mio $LOCAL $REMOTE\n\n\
            The following tools are valid, but not currently available:\n\
            \t\tkdiff3           Use KDiff3 (requires a graphical session)\n";
        let tool = |id: &str, name: &str| ExternalTool {
            id: id.into(),
            name: name.into(),
        };
        assert_eq!(
            parse_tool_help(text),
            vec![tool("meld", "Meld"), tool("mio", "mio")]
        );
    }
}

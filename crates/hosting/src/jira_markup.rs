//! Del formato de texto de Jira (`h2.`, `{code}`, `[texto|url]`…) a Markdown,
//! que es lo que muestra la app. Lo que no se reconoce queda como está.

/// `text` en Markdown.
pub(crate) fn to_markdown(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    // Cierre del bloque literal abierto: `{code}` o `{noformat}`.
    let mut literal: Option<&str> = None;
    let mut quoted = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(close) = literal {
            match line.split_once(close) {
                Some((before, after)) => {
                    if !before.trim().is_empty() {
                        out.push(before.to_owned());
                    }
                    out.push("```".into());
                    literal = None;
                    if !after.trim().is_empty() {
                        out.push(inline(after));
                    }
                }
                None => out.push(line.to_owned()),
            }
            continue;
        }
        if let Some((name, options, rest)) = macro_at(trimmed)
            && let Some(close) = match name {
                "code" => Some("{code}"),
                "noformat" => Some("{noformat}"),
                _ => None,
            }
        {
            let language = options
                .split('|')
                .next()
                .filter(|o| name == "code" && !o.contains('='))
                .unwrap_or_default();
            out.push(format!("```{language}"));
            // Puede abrirse y cerrarse en la misma línea.
            if let Some((code, after)) = rest.split_once(close) {
                out.push(code.to_owned());
                out.push("```".into());
                if !after.trim().is_empty() {
                    out.push(inline(after));
                }
            } else {
                if !rest.is_empty() {
                    out.push(rest.to_owned());
                }
                literal = Some(close);
            }
            continue;
        }
        let marks = trimmed.matches("{quote}").count();
        let in_quote = quoted || marks > 0;
        if marks % 2 == 1 {
            quoted = !quoted;
        }
        let content = trimmed.replace("{quote}", "");
        if marks > 0 && content.trim().is_empty() {
            // Sin línea en blanco, lo siguiente seguiría en la cita.
            if !quoted {
                out.push(String::new());
            }
            continue;
        }
        let content = block(&content);
        if in_quote {
            out.extend(content.lines().map(|l| format!("> {l}")));
        } else {
            out.push(content);
        }
    }
    // Un bloque sin cerrar no debe tragarse lo que venga detrás.
    if literal.is_some() {
        out.push("```".into());
    }
    out.join("\n")
}

/// Macro al principio de la línea: nombre, opciones y lo que sigue.
fn macro_at(line: &str) -> Option<(&str, &str, &str)> {
    let (head, rest) = line.strip_prefix('{')?.split_once('}')?;
    let (name, options) = head.split_once(':').unwrap_or((head, ""));
    Some((name, options, rest))
}

/// Una línea: título, cita, elemento de lista, cabecera de tabla o texto.
fn block(line: &str) -> String {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix('h')
        && let Some((level, title)) = rest.split_once('.')
        && let Ok(level @ 1..=6) = level.parse::<usize>()
    {
        return format!("{} {}", "#".repeat(level), inline(title.trim()));
    }
    if let Some(rest) = line.strip_prefix("bq. ") {
        return format!("> {}", inline(rest));
    }
    if let Some(rest) = line.strip_prefix("||") {
        let cells: Vec<String> = rest
            .trim_end_matches('|')
            .split("||")
            .map(|c| inline(c.trim()))
            .collect();
        return format!("| {} |\n|{}", cells.join(" | "), "---|".repeat(cells.len()));
    }
    if let Some((marks, item)) = line.split_once(' ')
        && !marks.is_empty()
        && marks.chars().all(|c| matches!(c, '*' | '#' | '-'))
        && !marks.starts_with("--")
    {
        let mark = if marks.ends_with('#') { "1." } else { "-" };
        return format!(
            "{}{mark} {}",
            "   ".repeat(marks.len() - 1),
            inline(item.trim())
        );
    }
    inline(line)
}

/// Negrita, código, enlaces y menciones dentro de una línea.
fn inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some((converted, after)) = span(rest, out.chars().next_back()) {
            out.push_str(&converted);
            rest = after;
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// Si `rest` empieza por una marca, su Markdown y lo que queda.
fn span(rest: &str, before: Option<char>) -> Option<(String, &str)> {
    if let Some(inner) = rest.strip_prefix("{{") {
        let (code, after) = inner.split_once("}}")?;
        return Some((format!("`{code}`"), after));
    }
    if rest.starts_with('{') {
        // Macros que solo dan aspecto.
        let (name, _, after) = macro_at(rest)?;
        return matches!(name, "color" | "panel").then(|| (String::new(), after));
    }
    if let Some(inner) = rest.strip_prefix('[') {
        let (link, after) = inner.split_once(']')?;
        if let Some(user) = link.strip_prefix('~') {
            let user = user.strip_prefix("accountid:").unwrap_or(user);
            return Some((format!("@{user}"), after));
        }
        let (label, target) = match link.split_once('|') {
            // Puede llevar más opciones: `[texto|url|smart-link]`.
            Some((label, target)) => (label, target.split('|').next().unwrap_or(target)),
            None => (link, link),
        };
        let is_url = ["http://", "https://", "mailto:"]
            .iter()
            .any(|p| target.starts_with(p));
        return is_url.then(|| (format!("[{}]({target})", label.trim()), after));
    }
    // `*negrita*`, pegada a las palabras: `2 * 3 * 4` no lo es.
    if let Some(inner) = rest.strip_prefix('*') {
        if before.is_some_and(char::is_alphanumeric) {
            return None;
        }
        let (bold, after) = inner.split_once('*')?;
        let tight = !bold.is_empty() && bold.trim() == bold;
        let closed = !after.starts_with(|c: char| c.is_alphanumeric() || c == '*');
        return (tight && closed).then(|| (format!("**{bold}**"), after));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::to_markdown;

    #[test]
    fn jira_text_becomes_markdown() {
        for (jira, markdown) in [
            ("h2. Pasos", "## Pasos"),
            ("hola. Adiós", "hola. Adiós"),
            ("bq. Una cita", "> Una cita"),
            ("* uno\n** dos\n# tres", "- uno\n   - dos\n1. tres"),
            ("----", "----"),
            ("Mirar el *viento* y {{x}}.", "Mirar el **viento** y `x`."),
            ("2 * 3 * 4 y a*b*c", "2 * 3 * 4 y a*b*c"),
            (
                "Ver [la guía|https://e.test/g] o [https://e.test].",
                "Ver [la guía](https://e.test/g) o [https://e.test](https://e.test).",
            ),
            ("[~ana] mira [esto]", "@ana mira [esto]"),
            ("{color:red}Ojo{color} con {esto}", "Ojo con {esto}"),
            ("||A||B||\n|1|2|", "| A | B |\n|---|---|\n|1|2|"),
            ("", ""),
        ] {
            assert_eq!(to_markdown(jira), markdown, "{jira}");
        }
    }

    #[test]
    fn literal_blocks_are_left_alone() {
        assert_eq!(
            to_markdown("{code:java}\n* no es lista *a*\n{code}\nh1. Fin"),
            "```java\n* no es lista *a*\n```\n# Fin"
        );
        assert_eq!(
            to_markdown("{code:title=x.rs|borderStyle=solid}\nx\n{code}"),
            "```\nx\n```"
        );
        assert_eq!(
            to_markdown("{noformat}a{noformat} y más"),
            "```\na\n```\n y más"
        );
        // Sin cerrar.
        assert_eq!(to_markdown("{code}\nx"), "```\nx\n```");
    }

    #[test]
    fn quotes_cover_every_line() {
        assert_eq!(
            to_markdown("{quote}\nuno\n*dos*\n{quote}\ntres"),
            "> uno\n> **dos**\n\ntres"
        );
        assert_eq!(to_markdown("{quote}uno{quote}"), "> uno");
    }
}

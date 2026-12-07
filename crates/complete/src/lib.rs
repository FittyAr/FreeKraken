//! Autocompletado de textos libres: el mensaje de commit y los comentarios
//! de PRs e issues.
//!
//! - `@` sugiere personas (colaboradores del repo y autores conocidos).
//! - `#` sugiere issues y PRs, por número o por título.
//! - `:` sugiere emoji por su código corto (`:tada:`) y escribe el emoji.
//!
//! El disparador solo cuenta al principio del texto o tras un espacio o un
//! signo de apertura, para no saltar en direcciones de correo, URLs ni en
//! «Nota: …». Todo trabaja con desplazamientos en bytes, como las cajas de
//! texto de la UI.

pub mod git;

use freekraken_fuzzy::Fuzzy;

/// Sugerencias que se muestran como máximo.
pub const LIMIT: usize = 8;

/// Qué se está completando.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TriggerKind {
    /// `@usuario`.
    Mention,
    /// `#123`, issue o PR.
    Reference,
    /// `:codigo:` de un emoji.
    Emoji,
}

impl TriggerKind {
    fn from_char(c: char) -> Option<Self> {
        match c {
            '@' => Some(Self::Mention),
            '#' => Some(Self::Reference),
            ':' => Some(Self::Emoji),
            _ => None,
        }
    }
}

/// Palabra que se está escribiendo tras un disparador.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    pub kind: TriggerKind,
    /// Byte donde está el disparador (`@`, `#` o `:`).
    pub start: usize,
    /// Byte del cursor: lo que se reemplaza es `start..end`.
    pub end: usize,
    /// Lo escrito entre el disparador y el cursor.
    pub query: String,
}

/// Caracteres que pueden ir en lo que se completa.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '+')
}

/// Caracteres tras los que un disparador es válido.
fn opens(c: char) -> bool {
    c.is_whitespace() || matches!(c, '(' | '[' | '{' | '"' | '\'' | ',' | ';')
}

/// Disparador activo con el cursor en `cursor` (byte), si lo hay.
pub fn trigger_at(text: &str, cursor: usize) -> Option<Trigger> {
    let before = text.get(..cursor)?;
    // Lo que sigue al cursor no puede ser parte de la palabra: se completa
    // al final de una palabra, no en medio.
    if text[cursor..].chars().next().is_some_and(is_word) {
        return None;
    }
    let mut start = cursor;
    let mut kind = None;
    for (ix, c) in before.char_indices().rev() {
        if let Some(found) = TriggerKind::from_char(c) {
            kind = Some(found);
            start = ix;
            break;
        }
        if !is_word(c) {
            return None;
        }
    }
    let kind = kind?;
    if before[..start]
        .chars()
        .next_back()
        .is_some_and(|c| !opens(c))
    {
        return None;
    }
    let query = before[start + 1..].to_owned();
    // `:` a secas es demasiado común («ver: …»): pide al menos dos letras.
    if kind == TriggerKind::Emoji && query.chars().count() < 2 {
        return None;
    }
    Some(Trigger {
        kind,
        start,
        end: cursor,
        query,
    })
}

/// Persona que se puede mencionar.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Person {
    pub login: String,
    pub name: Option<String>,
}

/// Issue o PR que se puede referenciar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub number: u64,
    pub title: String,
    pub pull: bool,
}

/// Lo que se puede sugerir en un repo.
#[derive(Debug, Clone, Default)]
pub struct Sources {
    pub people: Vec<Person>,
    pub references: Vec<Reference>,
}

impl Sources {
    /// Añade una persona si no estaba (sin distinguir mayúsculas).
    pub fn add_person(&mut self, login: &str, name: Option<&str>) {
        if login.is_empty() {
            return;
        }
        match self
            .people
            .iter_mut()
            .find(|p| p.login.eq_ignore_ascii_case(login))
        {
            Some(person) => {
                if person.name.is_none() {
                    person.name = name.map(str::to_owned);
                }
            }
            None => self.people.push(Person {
                login: login.to_owned(),
                name: name.map(str::to_owned),
            }),
        }
    }

    /// Añade una issue o PR si no estaba.
    pub fn add_reference(&mut self, number: u64, title: &str, pull: bool) {
        if !self.references.iter().any(|r| r.number == number) {
            self.references.push(Reference {
                number,
                title: title.to_owned(),
                pull,
            });
        }
    }
}

/// Qué tipo de sugerencia es (para el icono).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateKind {
    Person,
    Issue,
    Pull,
    Emoji,
}

/// Una sugerencia.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub kind: CandidateKind,
    /// Texto principal (`@ana`, `#12`, `🎉 :tada:`).
    pub label: String,
    /// Texto secundario (nombre o título).
    pub detail: Option<String>,
    /// Lo que se escribe en lugar del disparador y la consulta. Incluye un
    /// espacio final para seguir escribiendo.
    pub insert: String,
}

/// Sugerencias para `trigger`, de la más a la menos relevante.
pub fn suggest(trigger: &Trigger, sources: &Sources, limit: usize) -> Vec<Candidate> {
    let mut fuzzy = Fuzzy::new();
    match trigger.kind {
        TriggerKind::Mention => {
            let haystack: Vec<String> = sources
                .people
                .iter()
                .map(|p| match &p.name {
                    Some(name) => format!("{} {name}", p.login),
                    None => p.login.clone(),
                })
                .collect();
            fuzzy
                .rank(&trigger.query, haystack.iter().map(String::as_str))
                .into_iter()
                .take(limit)
                .map(|m| {
                    let person = &sources.people[m.index];
                    Candidate {
                        kind: CandidateKind::Person,
                        label: format!("@{}", person.login),
                        detail: person.name.clone(),
                        insert: format!("@{} ", person.login),
                    }
                })
                .collect()
        }
        TriggerKind::Reference => {
            let query = trigger.query.as_str();
            let mut refs: Vec<&Reference> = if query.is_empty() {
                // Sin consulta: los más recientes (número más alto) primero.
                let mut all: Vec<&Reference> = sources.references.iter().collect();
                all.sort_by_key(|r| std::cmp::Reverse(r.number));
                all
            } else if query.chars().all(|c| c.is_ascii_digit()) {
                let mut found: Vec<&Reference> = sources
                    .references
                    .iter()
                    .filter(|r| r.number.to_string().starts_with(query))
                    .collect();
                found.sort_by_key(|r| (r.number.to_string().len(), r.number));
                found
            } else {
                let titles: Vec<&str> = sources
                    .references
                    .iter()
                    .map(|r| r.title.as_str())
                    .collect();
                fuzzy
                    .rank(query, titles)
                    .into_iter()
                    .map(|m| &sources.references[m.index])
                    .collect()
            };
            refs.truncate(limit);
            refs.into_iter()
                .map(|r| Candidate {
                    kind: if r.pull {
                        CandidateKind::Pull
                    } else {
                        CandidateKind::Issue
                    },
                    label: format!("#{}", r.number),
                    detail: Some(r.title.clone()),
                    insert: format!("#{} ", r.number),
                })
                .collect()
        }
        TriggerKind::Emoji => emoji(&trigger.query, limit),
    }
}

/// Emoji cuyo código corto se parece a `query`. Los que empiezan igual van
/// primero.
fn emoji(query: &str, limit: usize) -> Vec<Candidate> {
    let query = query.trim_end_matches(':').to_lowercase();
    let codes: Vec<(&'static emojis::Emoji, &'static str)> = emojis::iter()
        .flat_map(|e| e.shortcodes().map(move |code| (e, code)))
        .collect();
    let mut fuzzy = Fuzzy::new();
    let mut ranked: Vec<(bool, usize, u32)> = fuzzy
        .rank(&query, codes.iter().map(|(_, code)| *code))
        .into_iter()
        .map(|m| (!codes[m.index].1.starts_with(&query), m.index, m.score))
        .collect();
    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(b.2.cmp(&a.2))
            .then(codes[a.1].1.len().cmp(&codes[b.1].1.len()))
    });
    let mut out: Vec<Candidate> = Vec::new();
    for (_, index, _) in ranked {
        let (emoji, code) = codes[index];
        // Un emoji con varios códigos sale una sola vez.
        if out.iter().any(|c| c.insert.starts_with(emoji.as_str())) {
            continue;
        }
        out.push(Candidate {
            kind: CandidateKind::Emoji,
            label: format!("{} :{code}:", emoji.as_str()),
            detail: Some(emoji.name().to_owned()),
            insert: format!("{} ", emoji.as_str()),
        });
        if out.len() == limit {
            break;
        }
    }
    out
}

/// Aplica `candidate` a `text` y devuelve el texto nuevo con la posición
/// del cursor tras lo insertado.
pub fn apply(text: &str, trigger: &Trigger, candidate: &Candidate) -> (String, usize) {
    let mut out = String::with_capacity(text.len() + candidate.insert.len());
    out.push_str(&text[..trigger.start]);
    out.push_str(&candidate.insert);
    let cursor = out.len();
    // Si ya hay un espacio tras el cursor no se duplica.
    let rest = &text[trigger.end..];
    if rest.starts_with(char::is_whitespace) && out.ends_with(' ') {
        out.pop();
        out.push_str(rest);
        return (out, cursor);
    }
    out.push_str(rest);
    (out, cursor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn at_end(text: &str) -> Option<Trigger> {
        trigger_at(text, text.len())
    }

    fn sources() -> Sources {
        let mut s = Sources::default();
        s.add_person("ana", Some("Ana Pérez"));
        s.add_person("bruno", None);
        s.add_person("ANA", Some("otra"));
        s.add_reference(12, "Arreglar el login", false);
        s.add_reference(7, "Nueva pantalla de ajustes", true);
        s.add_reference(120, "Login con OAuth", true);
        s
    }

    #[test]
    fn triggers_need_a_word_boundary() {
        let t = at_end("Hola @an").unwrap();
        assert_eq!(
            (t.kind, t.start, t.query.as_str()),
            (TriggerKind::Mention, 5, "an")
        );
        assert_eq!(at_end("@").unwrap().query, "");
        assert_eq!(at_end("(#12").unwrap().kind, TriggerKind::Reference);
        // Correos, URLs y «Nota:» no disparan nada.
        assert_eq!(at_end("ana@example"), None);
        assert_eq!(at_end("https://x.com/#ancla"), None);
        assert_eq!(at_end("Nota:"), None);
        assert_eq!(at_end("ver :"), None);
        assert_eq!(at_end("ver :t"), None);
        assert_eq!(at_end("ver :ta").unwrap().kind, TriggerKind::Emoji);
        // Un espacio cierra la palabra.
        assert_eq!(at_end("@ana "), None);
        // En medio de una palabra no se completa.
        assert_eq!(trigger_at("@ana", 2), None);
        // Fuera del texto o en medio de un carácter: nada.
        assert_eq!(trigger_at("é", 1), None);
        assert_eq!(trigger_at("x", 9), None);
    }

    #[test]
    fn mentions_are_ranked_and_deduplicated() {
        let s = sources();
        assert_eq!(s.people.len(), 2);
        let t = at_end("@pér").unwrap();
        let found = suggest(&t, &s, LIMIT);
        assert_eq!(found[0].label, "@ana");
        assert_eq!(found[0].detail.as_deref(), Some("Ana Pérez"));
        assert_eq!(found[0].insert, "@ana ");
        // Sin consulta, todos en su orden.
        let all = suggest(&at_end("@").unwrap(), &s, LIMIT);
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn references_by_number_or_title() {
        let s = sources();
        let by_number = suggest(&at_end("#12").unwrap(), &s, LIMIT);
        let labels: Vec<_> = by_number.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["#12", "#120"]);
        let by_title = suggest(&at_end("#oauth").unwrap(), &s, LIMIT);
        assert_eq!(by_title[0].label, "#120");
        assert_eq!(by_title[0].kind, CandidateKind::Pull);
        let recent = suggest(&at_end("#").unwrap(), &s, 2);
        let labels: Vec<_> = recent.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["#120", "#12"]);
    }

    #[test]
    fn emoji_by_shortcode_inserts_the_emoji() {
        let found = suggest(&at_end("listo :tad").unwrap(), &Sources::default(), LIMIT);
        assert_eq!(found[0].insert, "🎉 ");
        assert!(found[0].label.ends_with(":tada:"));
        // Prefijos primero.
        let found = suggest(&at_end(":+1").unwrap(), &Sources::default(), LIMIT);
        assert_eq!(found[0].insert, "👍 ");
        // Cada emoji una sola vez aunque tenga varios códigos.
        let found = suggest(&at_end(":thumbs").unwrap(), &Sources::default(), LIMIT);
        let ups = found.iter().filter(|c| c.insert == "👍 ").count();
        assert!(ups <= 1);
    }

    #[test]
    fn applying_replaces_the_word_and_moves_the_cursor() {
        let text = "Cierra #1 y avisa a @an";
        let trigger = at_end(text).unwrap();
        let candidate = &suggest(&trigger, &sources(), LIMIT)[0];
        let (out, cursor) = apply(text, &trigger, candidate);
        assert_eq!(out, "Cierra #1 y avisa a @ana ");
        assert_eq!(cursor, out.len());
        // Con texto detrás no se duplica el espacio.
        let text = "@an hola";
        let trigger = trigger_at(text, 3).unwrap();
        let (out, cursor) = apply(text, &trigger, candidate);
        assert_eq!(out, "@ana hola");
        assert_eq!(&out[cursor..], "hola");
    }
}

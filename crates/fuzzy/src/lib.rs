//! Búsqueda difusa para la paleta de comandos y los selectores.
//!
//! Envuelve `nucleo-matcher` con una API mínima: dada una consulta y una
//! lista de textos, devuelve los índices que coinciden ordenados por
//! relevancia. Ignora mayúsculas y acentos.

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

/// Coincidencia: índice del texto en la lista original y su puntuación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    pub index: usize,
    pub score: u32,
}

/// Buscador reutilizable (conserva los búferes entre consultas).
pub struct Fuzzy {
    matcher: Matcher,
    buf: Vec<char>,
}

impl Default for Fuzzy {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Fuzzy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fuzzy").finish_non_exhaustive()
    }
}

impl Fuzzy {
    pub fn new() -> Self {
        Self {
            matcher: Matcher::new(Config::DEFAULT),
            buf: Vec::new(),
        }
    }

    /// Optimizado para rutas: premia coincidencias tras `/`.
    pub fn for_paths() -> Self {
        Self {
            matcher: Matcher::new(Config::DEFAULT.match_paths()),
            buf: Vec::new(),
        }
    }

    /// Índices de `items` que coinciden con `query`, de más a menos
    /// relevante; a igual puntuación se respeta el orden original. Una
    /// consulta vacía devuelve todo en el orden original.
    pub fn rank<'a, I>(&mut self, query: &str, items: I) -> Vec<Match>
    where
        I: IntoIterator<Item = &'a str>,
    {
        let query = query.trim();
        if query.is_empty() {
            return items
                .into_iter()
                .enumerate()
                .map(|(index, _)| Match { index, score: 0 })
                .collect();
        }
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        let mut matches: Vec<Match> = items
            .into_iter()
            .enumerate()
            .filter_map(|(index, text)| {
                let score = pattern.score(Utf32Str::new(text, &mut self.buf), &mut self.matcher)?;
                Some(Match { index, score })
            })
            .collect();
        matches.sort_by(|a, b| b.score.cmp(&a.score).then(a.index.cmp(&b.index)));
        matches
    }

    /// Si `text` coincide con `query`.
    pub fn is_match(&mut self, query: &str, text: &str) -> bool {
        !self.rank(query, [text]).is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn ranked(query: &str, items: &[&str]) -> Vec<String> {
        Fuzzy::new()
            .rank(query, items.iter().copied())
            .into_iter()
            .map(|m| items[m.index].to_owned())
            .collect()
    }

    #[test]
    fn ranks_by_relevance_and_ignores_case_and_accents() {
        let items = [
            "Alternar panel izquierdo",
            "Abrir repositorio",
            "Cerrar pestaña",
            "Acción rápida",
        ];
        assert_eq!(ranked("abrep", &items), ["Abrir repositorio"]);
        assert_eq!(ranked("ACCION", &items), ["Acción rápida"]);
        assert_eq!(ranked("pnl", &items), ["Alternar panel izquierdo"]);
        assert!(ranked("zzz", &items).is_empty());
    }

    #[test]
    fn empty_query_keeps_everything_in_order() {
        assert_eq!(ranked("  ", &["b", "a"]), ["b", "a"]);
    }

    #[test]
    fn paths_prefer_file_names() {
        let items = [
            "src/main/view.rs",
            "docs/vista.md",
            "crates/ui/src/view_model.rs",
        ];
        let mut fuzzy = Fuzzy::for_paths();
        let first = fuzzy.rank("view", items.iter().copied())[0].index;
        assert_eq!(items[first], "src/main/view.rs");
        assert!(fuzzy.is_match("vmod", "crates/ui/src/view_model.rs"));
    }
}

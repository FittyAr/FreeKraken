//! Corrector ortográfico del mensaje de commit (COMMIT-04).
//!
//! Usa diccionarios Hunspell (`.aff` + `.dic`) con `spellbook`. No se
//! incluye ninguno con la app: se buscan los instalados en el sistema (los
//! paquetes `hunspell-*` de Linux, `~/Library/Spelling` en macOS, los de
//! `LibreOffice`) y los que el usuario copie en la carpeta `dictionaries` de
//! sus datos, donde también se guardan los que se descargan desde la app
//! ([`download`]). Una palabra es correcta si la acepta cualquiera de los
//! diccionarios cargados o la lista personal.
//!
//! Lo que parece código no se revisa: lo que va entre comillas invertidas,
//! URLs, rutas, `snake_case`, `camelCase`, siglas, palabras con números,
//! menciones (`@x`), referencias (`#12`) y emojis (`:tada:`).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use spellbook::Dictionary;

pub mod download;

/// Un diccionario encontrado en disco.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictionaryFile {
    /// Nombre del archivo sin extensión (`es_ES`, `en_US`).
    pub language: String,
    pub aff: PathBuf,
    pub dic: PathBuf,
}

/// Palabra mal escrita: su posición en bytes dentro del texto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Misspelling {
    pub word: String,
    pub start: usize,
    pub end: usize,
}

/// Carpetas donde se buscan diccionarios, además de las del usuario.
pub fn system_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(var) = std::env::var_os("DICPATH") {
        dirs.extend(std::env::split_paths(&var));
    }
    if cfg!(target_os = "macos") {
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(PathBuf::from(home).join("Library/Spelling"));
        }
        dirs.push("/Library/Spelling".into());
        dirs.push("/Applications/LibreOffice.app/Contents/Resources/extensions".into());
    } else if cfg!(windows) {
        for base in ["ProgramFiles", "ProgramW6432"]
            .iter()
            .filter_map(std::env::var_os)
        {
            dirs.push(PathBuf::from(base).join("LibreOffice/share/extensions"));
        }
    } else {
        dirs.extend(
            [
                "/usr/share/hunspell",
                "/usr/share/myspell",
                "/usr/share/myspell/dicts",
                "/usr/local/share/hunspell",
                "/usr/lib/libreoffice/share/extensions",
                "/opt/libreoffice/share/extensions",
            ]
            .map(PathBuf::from),
        );
    }
    dirs
}

/// Diccionarios de `dirs` (y un nivel de subcarpetas, como las extensiones
/// de `LibreOffice`). Sin repetir idioma: gana el primero encontrado.
pub fn find_dictionaries(dirs: &[PathBuf]) -> Vec<DictionaryFile> {
    let mut found: BTreeMap<String, DictionaryFile> = BTreeMap::new();
    for dir in dirs {
        let mut folders = vec![dir.clone()];
        if let Ok(entries) = std::fs::read_dir(dir) {
            folders.extend(entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()));
        }
        for folder in folders {
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            for path in entries.flatten().map(|e| e.path()) {
                if path.extension().is_none_or(|e| e != "dic") {
                    continue;
                }
                let aff = path.with_extension("aff");
                let Some(language) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                // Los `hyph_*` son de separación silábica.
                if !aff.is_file() || language.starts_with("hyph") {
                    continue;
                }
                found
                    .entry(language.to_owned())
                    .or_insert_with(|| DictionaryFile {
                        language: language.to_owned(),
                        aff,
                        dic: path.clone(),
                    });
            }
        }
    }
    found.into_values().collect()
}

/// Los diccionarios de `available` para los idiomas pedidos (`es`, `en`,
/// `es_AR`…): uno por idioma, prefiriendo la variante exacta.
pub fn pick<'a>(available: &'a [DictionaryFile], languages: &[String]) -> Vec<&'a DictionaryFile> {
    let mut picked: Vec<&DictionaryFile> = Vec::new();
    for wanted in languages {
        let wanted = wanted.replace('-', "_");
        let base = wanted.split('_').next().unwrap_or(&wanted).to_lowercase();
        let exact = available
            .iter()
            .find(|d| d.language.eq_ignore_ascii_case(&wanted));
        let same_language = || {
            available.iter().find(|d| {
                d.language
                    .split(['_', '-'])
                    .next()
                    .is_some_and(|l| l.eq_ignore_ascii_case(&base))
            })
        };
        if let Some(dict) = exact.or_else(same_language)
            && !picked.contains(&dict)
        {
            picked.push(dict);
        }
    }
    picked
}

/// Corrector con los diccionarios cargados y la lista personal.
pub struct Speller {
    dictionaries: Vec<(String, Dictionary)>,
    personal: HashSet<String>,
}

impl Speller {
    /// Carga los diccionarios; los que no se pueden leer se saltan. `None`
    /// si no queda ninguno.
    pub fn load<'a>(files: impl IntoIterator<Item = &'a DictionaryFile>) -> Option<Self> {
        let dictionaries: Vec<_> = files
            .into_iter()
            .filter_map(|file| {
                let aff = read_text(&file.aff)?;
                let dic = read_text(&file.dic)?;
                Dictionary::new(&aff, &dic)
                    .ok()
                    .map(|d| (file.language.clone(), d))
            })
            .collect();
        (!dictionaries.is_empty()).then(|| Self {
            dictionaries,
            personal: HashSet::new(),
        })
    }

    /// Idiomas cargados.
    pub fn languages(&self) -> Vec<String> {
        self.dictionaries.iter().map(|(l, _)| l.clone()).collect()
    }

    /// Palabras que se dan por buenas aunque no estén en los diccionarios.
    pub fn set_personal(&mut self, words: impl IntoIterator<Item = String>) {
        self.personal = words.into_iter().map(|w| w.to_lowercase()).collect();
    }

    pub fn add_personal(&mut self, word: &str) {
        self.personal.insert(word.to_lowercase());
    }

    pub fn check(&self, word: &str) -> bool {
        self.personal.contains(&word.to_lowercase())
            || self.dictionaries.iter().any(|(_, d)| d.check(word))
    }

    /// Palabras de `text` que ningún diccionario acepta.
    pub fn misspelled(&self, text: &str) -> Vec<Misspelling> {
        words(text)
            .into_iter()
            .filter(|(start, end)| !self.check(&text[*start..*end]))
            .map(|(start, end)| Misspelling {
                word: text[start..end].to_owned(),
                start,
                end,
            })
            .collect()
    }

    /// Hasta `limit` sugerencias para `word`.
    pub fn suggest(&self, word: &str, limit: usize) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (_, dict) in &self.dictionaries {
            let mut found = Vec::new();
            dict.suggest(word, &mut found);
            for s in found {
                if !out.contains(&s) {
                    out.push(s);
                }
            }
            if out.len() >= limit {
                break;
            }
        }
        out.truncate(limit);
        out
    }
}

fn read_text(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    // Algunos diccionarios antiguos están en Latin-1: cada byte es un
    // carácter (el `SET` del `.aff` lo indica, pero basta con no perderlos).
    Some(match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => err.into_bytes().iter().map(|&b| char::from(b)).collect(),
    })
}

/// Palabras que se revisan: posiciones en bytes de `text`.
pub fn words(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut in_code = false;
    // Tokens separados por espacios; dentro, las palabras son tramos de
    // letras (con apóstrofo interior).
    let mut pos = 0;
    for token in text.split_inclusive(char::is_whitespace) {
        let start = pos;
        pos += token.len();
        let token_text = token.trim_end();
        let ticks = token_text.matches('`').count();
        let skip_token = in_code || ticks > 0 || looks_like_code(token_text);
        if ticks % 2 == 1 {
            in_code = !in_code;
        }
        if skip_token {
            continue;
        }
        let mut word_start: Option<usize> = None;
        let chars: Vec<(usize, char)> = token_text.char_indices().collect();
        for (i, &(offset, c)) in chars.iter().enumerate() {
            let inner_apostrophe = (c == '\'' || c == '’')
                && word_start.is_some()
                && chars.get(i + 1).is_some_and(|(_, n)| n.is_alphabetic());
            if c.is_alphabetic() || inner_apostrophe {
                word_start.get_or_insert(offset);
            } else if let Some(ws) = word_start.take() {
                push_word(&mut out, token_text, start, ws, offset);
            }
        }
        if let Some(ws) = word_start {
            push_word(&mut out, token_text, start, ws, token_text.len());
        }
    }
    out
}

fn push_word(out: &mut Vec<(usize, usize)>, token: &str, base: usize, from: usize, to: usize) {
    let word = &token[from..to];
    let letters = word.chars().filter(|c| c.is_alphabetic()).count();
    // Una letra suelta, siglas (`HTTP`) y `camelCase` no se revisan.
    let upper_inside = word.chars().skip(1).any(char::is_uppercase);
    if letters < 2 || upper_inside {
        return;
    }
    out.push((base + from, base + to));
}

/// Tokens que no son prosa: URLs, rutas, identificadores, menciones…
fn looks_like_code(token: &str) -> bool {
    let token = token.trim_matches(|c: char| matches!(c, '(' | ')' | ',' | ';' | '"' | '«' | '»'));
    // `:emoji:` antes de quitar la puntuación final.
    if token.starts_with(':') && token.ends_with(':') && token.len() > 2 {
        return true;
    }
    let token = token.trim_end_matches(['.', ':', '!', '?']);
    token.contains("://")
        || token.contains('/')
        || token.contains('\\')
        || token.contains('_')
        || token.contains('=')
        || token.contains('@')
        || token.starts_with('#')
        || token.starts_with('-')
        || (token.starts_with(':') && token.ends_with(':') && token.len() > 2)
        || token.chars().any(|c| c.is_ascii_digit())
        || token.contains("::")
        || token.contains("()")
        || (token.contains('.') && !token.ends_with('.') && !token.contains(".."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn listed(text: &str) -> Vec<&str> {
        words(text).into_iter().map(|(s, e)| &text[s..e]).collect()
    }

    #[test]
    fn skips_code_like_tokens() {
        assert_eq!(
            listed("Arregla el `parse_args` de src/main.rs y README.md para v2 (#12) @ana :tada:"),
            ["Arregla", "el", "de", "para"]
        );
        assert_eq!(
            listed("Usa `cargo run` con HTTP y fooBar, ver https://x.y/z."),
            ["Usa", "con", "ver"]
        );
        assert_eq!(
            listed("don't stop, ¿qué tal?"),
            ["don't", "stop", "qué", "tal"]
        );
    }

    /// Diccionario Hunspell mínimo para las pruebas.
    fn tiny(dir: &Path, name: &str, words: &[&str]) -> DictionaryFile {
        let aff = dir.join(format!("{name}.aff"));
        let dic = dir.join(format!("{name}.dic"));
        std::fs::write(&aff, "SET UTF-8\nTRY esianrtolcdugmphbyfvkwz\n").unwrap();
        std::fs::write(&dic, format!("{}\n{}\n", words.len(), words.join("\n"))).unwrap();
        DictionaryFile {
            language: name.to_owned(),
            aff,
            dic,
        }
    }

    #[test]
    fn finds_dictionaries_and_checks_words() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("dict-es");
        std::fs::create_dir(&nested).unwrap();
        tiny(dir.path(), "en_US", &["fix", "the", "parser"]);
        tiny(&nested, "es_ES", &["arregla", "el", "analizador"]);
        tiny(dir.path(), "hyph_en_US", &["x"]);

        let found = find_dictionaries(&[dir.path().to_path_buf()]);
        let names: Vec<_> = found.iter().map(|d| d.language.as_str()).collect();
        assert_eq!(names, ["en_US", "es_ES"]);
        let picked = pick(&found, &["es-AR".into(), "en".into()]);
        assert_eq!(picked.len(), 2);

        let mut speller = Speller::load(picked).unwrap();
        let text = "Arregla el parser con el analisador";
        let wrong: Vec<_> = speller
            .misspelled(text)
            .into_iter()
            .map(|m| m.word)
            .collect();
        assert_eq!(wrong, ["con", "analisador"]);
        assert!(
            speller
                .suggest("analisador", 3)
                .contains(&"analizador".to_owned())
        );
        speller.add_personal("Con");
        assert_eq!(speller.misspelled(text).len(), 1);
    }
}

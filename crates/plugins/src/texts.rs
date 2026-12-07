//! Traducciones (`lang/<idioma>.toml`) y ayuda (`help/<idioma>.md`) de un
//! plugin, con la misma resolución de idioma que la app: el idioma activo,
//! luego el predeterminado del plugin.

use std::collections::BTreeMap;
use std::path::Path;

use crate::manifest::Manifest;

/// Textos de un plugin por idioma, con las claves aplanadas
/// (`[commands] hello = "…"` → `commands.hello`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Texts {
    default_language: String,
    by_language: BTreeMap<String, BTreeMap<String, String>>,
}

impl Texts {
    /// Lee `lang/*.toml`. Un archivo que no se puede leer se ignora (el
    /// `plugin check` lo señala antes de publicar).
    pub fn load(dir: &Path, manifest: &Manifest) -> Self {
        let mut by_language = BTreeMap::new();
        for lang in manifest.all_languages() {
            let path = dir.join("lang").join(format!("{lang}.toml"));
            if let Ok(text) = std::fs::read_to_string(&path)
                && let Ok(table) = parse(&text)
            {
                by_language.insert(lang, table);
            }
        }
        Self {
            default_language: manifest.default_language.clone(),
            by_language,
        }
    }

    pub fn from_tables(
        default_language: &str,
        by_language: BTreeMap<String, BTreeMap<String, String>>,
    ) -> Self {
        Self {
            default_language: default_language.to_owned(),
            by_language,
        }
    }

    /// Texto de `key` en `locale` o en el idioma predeterminado.
    pub fn get(&self, locale: &str, key: &str) -> Option<&str> {
        let lang = base_language(locale);
        [lang.as_str(), self.default_language.as_str()]
            .into_iter()
            .find_map(|l| self.by_language.get(l)?.get(key))
            .map(String::as_str)
    }

    /// Para títulos del manifiesto: la traducción o, si no hay, el propio
    /// texto (así un plugin de un solo idioma puede escribir texto literal).
    pub fn label(&self, locale: &str, key_or_text: &str) -> String {
        self.get(locale, key_or_text)
            .unwrap_or(key_or_text)
            .to_owned()
    }

    /// Para `freekraken.t`: la traducción con `{var}` reemplazado, o
    /// `[clave]` si falta (se ve enseguida al probar).
    pub fn translate(&self, locale: &str, key: &str, vars: &[(String, String)]) -> String {
        match self.get(locale, key) {
            Some(template) => interpolate(template, vars),
            None => format!("[{key}]"),
        }
    }

    /// Claves de cada idioma (para `plugin check`).
    pub fn keys(&self) -> BTreeMap<&str, Vec<&str>> {
        self.by_language
            .iter()
            .map(|(lang, table)| (lang.as_str(), table.keys().map(String::as_str).collect()))
            .collect()
    }

    pub fn has_language(&self, lang: &str) -> bool {
        self.by_language.contains_key(lang)
    }
}

/// Lee un archivo de idioma y aplana sus tablas.
pub fn parse(text: &str) -> Result<BTreeMap<String, String>, String> {
    let value: toml::Table = toml::from_str(text).map_err(|e| e.message().to_owned())?;
    let mut out = BTreeMap::new();
    flatten("", &value, &mut out)?;
    Ok(out)
}

fn flatten(
    prefix: &str,
    table: &toml::Table,
    out: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    for (key, value) in table {
        let full = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            toml::Value::String(s) => {
                out.insert(full, s.clone());
            }
            toml::Value::Table(t) => flatten(&full, t, out)?,
            _ => return Err(format!("{full}: solo se admiten textos")),
        }
    }
    Ok(())
}

/// Reemplaza `{nombre}` por su valor.
pub fn interpolate(template: &str, vars: &[(String, String)]) -> String {
    vars.iter()
        .fold(template.to_owned(), |text, (name, value)| {
            text.replace(&format!("{{{name}}}"), value)
        })
}

/// `es-AR` → `es`.
fn base_language(locale: &str) -> String {
    locale
        .split(['-', '_', '.'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Ayuda del plugin en `locale` o en su idioma predeterminado.
pub fn help(dir: &Path, manifest: &Manifest, locale: &str) -> Option<String> {
    [base_language(locale), manifest.default_language.clone()]
        .into_iter()
        .find_map(|lang| std::fs::read_to_string(dir.join("help").join(format!("{lang}.md"))).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn texts() -> Texts {
        let mut by = BTreeMap::new();
        by.insert(
            "en".to_owned(),
            parse("[commands]\nhello = \"Hello {name}\"\nonly_en = \"Only\"").unwrap(),
        );
        by.insert(
            "es".to_owned(),
            parse("commands.hello = \"Hola {name}\"").unwrap(),
        );
        Texts::from_tables("en", by)
    }

    #[test]
    fn resolves_language_with_fallback() {
        let t = texts();
        let vars = [("name".to_owned(), "Ana".to_owned())];
        assert_eq!(t.translate("es-AR", "commands.hello", &vars), "Hola Ana");
        assert_eq!(t.translate("en", "commands.hello", &vars), "Hello Ana");
        assert_eq!(t.translate("es", "commands.only_en", &[]), "Only");
        assert_eq!(t.translate("fr", "commands.hello", &[]), "Hello {name}");
        assert_eq!(t.translate("es", "missing", &[]), "[missing]");
        assert_eq!(t.label("es", "Texto literal"), "Texto literal");
    }

    #[test]
    fn rejects_non_text_values() {
        assert!(parse("a = 1").is_err());
        assert!(parse("a = [").is_err());
    }

    #[test]
    fn finds_help() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("help")).unwrap();
        std::fs::write(dir.path().join("help/en.md"), "# Help").unwrap();
        let manifest = Manifest::parse(
            "name = \"x\"\nversion = \"1.0.0\"\nauthor = \"a\"\ndescription = \"d\"",
        )
        .unwrap();
        assert_eq!(help(dir.path(), &manifest, "es").as_deref(), Some("# Help"));
        std::fs::write(dir.path().join("help/es.md"), "# Ayuda").unwrap();
        assert_eq!(
            help(dir.path(), &manifest, "es").as_deref(),
            Some("# Ayuda")
        );
    }
}

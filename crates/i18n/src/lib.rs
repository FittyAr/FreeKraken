//! Traducciones de la interfaz.
//!
//! Los textos viven en `locales/<idioma>.yml` en la raíz del repo. Toda cadena
//! visible para el usuario debe pasar por [`t`] o [`t_with`].

rust_i18n::i18n!("../../locales", fallback = "en");

/// Espacio de nombres de las traducciones de los textos internos de gpui-kit
/// (`locales/gpui-kit.yml`).
pub const KIT_NAMESPACE: &str = "kit";

/// Todas las traducciones de la app, para que otra biblioteca que use
/// rust-i18n busque en ellas (ver [`KIT_NAMESPACE`]).
pub fn backend() -> &'static dyn rust_i18n::Backend {
    _rust_i18n_backend()
}

/// Idiomas incluidos.
pub const SUPPORTED: &[&str] = &["es", "en"];

/// Elige el idioma: el preferido si está soportado; si no, el del sistema;
/// si tampoco, inglés. Devuelve el idioma activado.
pub fn init(preferred: Option<&str>) -> &'static str {
    let system = sys_locale::get_locale();
    let chosen = resolve(preferred, system.as_deref());
    rust_i18n::set_locale(chosen);
    chosen
}

/// Cambia el idioma en caliente.
pub fn set_locale(locale: &str) -> &'static str {
    let chosen = resolve(Some(locale), None);
    rust_i18n::set_locale(chosen);
    chosen
}

pub fn locale() -> String {
    rust_i18n::locale().to_string()
}

fn resolve(preferred: Option<&str>, system: Option<&str>) -> &'static str {
    [preferred, system]
        .into_iter()
        .flatten()
        .find_map(|tag| {
            let lang = tag.split(['-', '_', '.']).next()?.to_ascii_lowercase();
            SUPPORTED.iter().copied().find(|s| *s == lang)
        })
        .unwrap_or("en")
}

/// Texto traducido para `key`.
pub fn t(key: &str) -> String {
    rust_i18n::t!(key).into_owned()
}

/// Texto traducido reemplazando `%{nombre}` por los valores dados.
pub fn t_with(key: &str, args: &[(&str, &str)]) -> String {
    let template = t(key);
    let (names, values): (Vec<&str>, Vec<String>) =
        args.iter().map(|(k, v)| (*k, (*v).to_owned())).unzip();
    rust_i18n::replace_patterns(&template, &names, &values)
}

/// Texto con una cantidad: `{key}_one` si `count` es 1 y `{key}_other` si
/// no (la regla de los idiomas incluidos), con `%{count}` y los demás
/// valores reemplazados.
pub fn t_count(key: &str, count: usize, args: &[(&str, &str)]) -> String {
    let form = if count == 1 { "one" } else { "other" };
    let count = count.to_string();
    let mut all = vec![("count", count.as_str())];
    all.extend_from_slice(args);
    t_with(&format!("{key}_{form}"), &all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn keys(file: &str) -> BTreeSet<String> {
        fn walk(prefix: &str, value: &serde_norway::Value, out: &mut BTreeSet<String>) {
            match value {
                serde_norway::Value::Mapping(map) => {
                    for (k, v) in map {
                        let k = k.as_str().unwrap_or_default();
                        if k == "_version" {
                            continue;
                        }
                        let path = if prefix.is_empty() {
                            k.to_owned()
                        } else {
                            format!("{prefix}.{k}")
                        };
                        walk(&path, v, out);
                    }
                }
                _ => {
                    out.insert(prefix.to_owned());
                }
            }
        }
        let path = format!("{}/../../locales/{file}", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).unwrap();
        let value: serde_norway::Value = serde_norway::from_str(&text).unwrap();
        let mut out = BTreeSet::new();
        walk("", &value, &mut out);
        out
    }

    #[test]
    fn every_locale_has_the_same_keys() {
        let en = keys("en.yml");
        assert!(!en.is_empty());
        for locale in SUPPORTED {
            let other = keys(&format!("{locale}.yml"));
            let missing: Vec<_> = en.symmetric_difference(&other).collect();
            assert!(
                missing.is_empty(),
                "claves distintas en {locale}.yml: {missing:?}"
            );
        }
    }

    #[test]
    fn resolves_locale() {
        assert_eq!(resolve(Some("es-AR"), Some("en-US")), "es");
        assert_eq!(resolve(None, Some("es_ES.UTF-8")), "es");
        assert_eq!(resolve(Some("fr"), Some("de-DE")), "en");
        assert_eq!(resolve(Some("fr"), Some("es")), "es");
    }

    #[test]
    fn translates_with_arguments() {
        rust_i18n::set_locale("es");
        assert_eq!(t("app.name"), "FreeKraken");
        assert_eq!(t("empty.title"), "No hay repositorios abiertos");
        assert_eq!(t_with("status.zoom", &[("percent", "120")]), "120 %");
        assert_eq!(
            t_count("init.confirm_body", 1, &[]),
            "La carpeta tiene 1 elemento. Git empezará a seguir los cambios de todo lo que contiene."
        );
        assert!(t_count("init.confirm_body", 3, &[]).starts_with("La carpeta tiene 3 elementos."));
    }

    /// Cada clave en plural tiene sus dos formas en todos los idiomas.
    #[test]
    fn plurals_come_in_pairs() {
        let en = keys("en.yml");
        for key in &en {
            if let Some(stem) = key.strip_suffix("_one") {
                assert!(en.contains(&format!("{stem}_other")), "falta {stem}_other");
            }
        }
    }
}

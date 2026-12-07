//! Ajustes que un plugin declara en `[settings.<clave>]`: el gestor dibuja
//! un formulario con ellos y el plugin los lee en `freekraken.settings`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Tipo de un ajuste.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingKind {
    Bool,
    String,
    Integer,
    Number,
    /// Una de `options`.
    Choice,
}

/// Declaración de un ajuste.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingDecl {
    #[serde(rename = "type")]
    pub kind: SettingKind,
    pub default: toml::Value,
    /// Clave de traducción (o texto) de la etiqueta; por defecto, la clave
    /// del ajuste.
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub options: Vec<String>,
}

impl SettingDecl {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.kind == SettingKind::Choice && self.options.is_empty() {
            return Err("choice sin options".to_owned());
        }
        if self.kind != SettingKind::Choice && !self.options.is_empty() {
            return Err("options solo vale con type = \"choice\"".to_owned());
        }
        self.accepts(&self.default)
            .then_some(())
            .ok_or_else(|| "default no es del tipo declarado".to_owned())
    }

    /// Si `value` es válido para este ajuste.
    pub fn accepts(&self, value: &toml::Value) -> bool {
        match (self.kind, value) {
            (SettingKind::Bool, toml::Value::Boolean(_))
            | (SettingKind::String, toml::Value::String(_))
            | (SettingKind::Integer, toml::Value::Integer(_))
            | (SettingKind::Number, toml::Value::Float(_) | toml::Value::Integer(_)) => true,
            (SettingKind::Choice, toml::Value::String(s)) => self.options.contains(s),
            _ => false,
        }
    }

    /// Interpreta lo que el usuario escribió en el formulario.
    pub fn parse_input(&self, text: &str) -> Option<toml::Value> {
        let text = text.trim();
        let value = match self.kind {
            SettingKind::Bool => toml::Value::Boolean(match text {
                "true" | "1" | "on" | "yes" | "sí" | "si" => true,
                "false" | "0" | "off" | "no" | "" => false,
                _ => return None,
            }),
            SettingKind::String | SettingKind::Choice => toml::Value::String(text.to_owned()),
            SettingKind::Integer => toml::Value::Integer(text.parse().ok()?),
            SettingKind::Number => toml::Value::Float(text.replace(',', ".").parse().ok()?),
        };
        self.accepts(&value).then_some(value)
    }
}

/// Texto de un valor para el formulario.
pub fn display_value(value: &toml::Value) -> String {
    match value {
        toml::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Valores efectivos: los guardados que sigan siendo válidos y, si no, el
/// predeterminado.
pub fn resolve(
    decls: &BTreeMap<String, SettingDecl>,
    stored: &BTreeMap<String, toml::Value>,
) -> BTreeMap<String, toml::Value> {
    decls
        .iter()
        .map(|(key, decl)| {
            let value = stored
                .get(key)
                .filter(|v| decl.accepts(v))
                .cloned()
                .unwrap_or_else(|| decl.default.clone());
            (key.clone(), value)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn decl(kind: SettingKind, default: toml::Value) -> SettingDecl {
        SettingDecl {
            kind,
            default,
            label: None,
            description: None,
            options: Vec::new(),
        }
    }

    #[test]
    fn validates_defaults_and_inputs() {
        let int = decl(SettingKind::Integer, toml::Value::Integer(3));
        assert!(int.validate().is_ok());
        assert_eq!(int.parse_input(" 12 "), Some(toml::Value::Integer(12)));
        assert_eq!(int.parse_input("x"), None);
        assert!(
            decl(SettingKind::Bool, toml::Value::Integer(1))
                .validate()
                .is_err()
        );
        let mut choice = decl(SettingKind::Choice, toml::Value::String("a".into()));
        assert!(choice.validate().is_err());
        choice.options = vec!["a".into(), "b".into()];
        assert!(choice.validate().is_ok());
        assert_eq!(choice.parse_input("c"), None);
        let number = decl(SettingKind::Number, toml::Value::Float(1.5));
        assert_eq!(number.parse_input("2,5"), Some(toml::Value::Float(2.5)));
        let flag = decl(SettingKind::Bool, toml::Value::Boolean(false));
        assert_eq!(flag.parse_input("sí"), Some(toml::Value::Boolean(true)));
    }

    #[test]
    fn resolves_stored_values() {
        let mut decls = BTreeMap::new();
        decls.insert(
            "n".to_owned(),
            decl(SettingKind::Integer, toml::Value::Integer(3)),
        );
        decls.insert(
            "s".to_owned(),
            decl(SettingKind::String, toml::Value::String("x".into())),
        );
        let mut stored = BTreeMap::new();
        stored.insert("n".to_owned(), toml::Value::String("no".into()));
        stored.insert("s".to_owned(), toml::Value::String("y".into()));
        stored.insert("old".to_owned(), toml::Value::Boolean(true));
        let values = resolve(&decls, &stored);
        assert_eq!(values.len(), 2);
        assert_eq!(values["n"], toml::Value::Integer(3));
        assert_eq!(values["s"], toml::Value::String("y".into()));
    }
}

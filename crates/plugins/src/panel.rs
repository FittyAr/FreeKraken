//! Paneles declarativos: el plugin describe bloques sencillos (texto,
//! listas, formularios y botones) y la app los dibuja con sus componentes.
//! El plugin no toca la interfaz: recibe los eventos y devuelve otro panel.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

const MAX_BLOCKS: usize = 200;
const MAX_ITEMS: usize = 2000;
const MAX_TEXT: usize = 64 * 1024;

/// Panel completo.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Panel {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub blocks: Vec<Block>,
}

/// Estilo de un bloque de texto.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextStyle {
    #[default]
    Normal,
    Heading,
    Muted,
    Mono,
    Error,
}

/// Bloque de un panel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Block {
    Text {
        text: String,
        #[serde(default)]
        style: TextStyle,
    },
    List {
        id: String,
        #[serde(default)]
        items: Vec<ListItem>,
    },
    Form {
        id: String,
        #[serde(default)]
        fields: Vec<Field>,
        /// Texto del botón de enviar.
        #[serde(default)]
        submit: Option<String>,
    },
    Button {
        id: String,
        label: String,
    },
}

/// Fila de una lista.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListItem {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub detail: Option<String>,
}

/// Tipo de un campo de formulario.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    #[default]
    Text,
    Bool,
    Choice,
}

/// Campo de un formulario.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub kind: FieldKind,
    #[serde(default)]
    pub value: serde_json::Value,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
}

/// Lo que hizo el usuario en un panel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PanelEvent {
    /// Clic en una fila.
    Item {
        list: String,
        item: String,
    },
    /// Envío de un formulario con los valores de sus campos.
    Submit {
        form: String,
        values: BTreeMap<String, serde_json::Value>,
    },
    Button {
        id: String,
    },
}

impl Panel {
    /// Lee el panel que devolvió el plugin y comprueba los límites.
    pub fn from_json(value: serde_json::Value) -> Result<Self, String> {
        let panel: Self = serde_json::from_value(value).map_err(|e| e.to_string())?;
        panel.check()?;
        Ok(panel)
    }

    fn check(&self) -> Result<(), String> {
        if self.blocks.len() > MAX_BLOCKS {
            return Err(format!("más de {MAX_BLOCKS} bloques"));
        }
        for block in &self.blocks {
            let (text_len, items) = match block {
                Block::Text { text, .. } => (text.len(), 0),
                Block::List { items, .. } => (
                    items
                        .iter()
                        .map(|i| i.label.len() + i.detail.as_ref().map_or(0, String::len))
                        .sum(),
                    items.len(),
                ),
                Block::Form { fields, .. } => (0, fields.len()),
                Block::Button { label, .. } => (label.len(), 0),
            };
            if text_len > MAX_TEXT * 4 || items > MAX_ITEMS {
                return Err("panel demasiado grande".to_owned());
            }
            if let Block::Form { fields, .. } = block
                && fields
                    .iter()
                    .any(|f| f.kind == FieldKind::Choice && f.options.is_empty())
            {
                return Err("un campo choice necesita options".to_owned());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    #[test]
    fn reads_blocks() {
        let panel = Panel::from_json(json!({
            "title": "Tareas",
            "blocks": [
                {"type": "text", "text": "Hola", "style": "heading"},
                {"type": "list", "id": "l", "items": [{"id": "1", "label": "Uno"}]},
                {"type": "form", "id": "f", "fields": [
                    {"id": "name", "label": "Nombre"},
                    {"id": "kind", "label": "Tipo", "kind": "choice", "options": ["a"], "value": "a"}
                ]},
                {"type": "button", "id": "ok", "label": "OK"}
            ]
        }))
        .unwrap();
        assert_eq!(panel.blocks.len(), 4);
        assert!(matches!(
            panel.blocks[0],
            Block::Text {
                style: TextStyle::Heading,
                ..
            }
        ));
    }

    #[test]
    fn rejects_invalid_panels() {
        assert!(Panel::from_json(json!({"blocks": [{"type": "html", "text": "<b>"}]})).is_err());
        assert!(
            Panel::from_json(json!({"blocks": [{"type": "form", "id": "f",
            "fields": [{"id": "x", "label": "x", "kind": "choice"}]}]}))
            .is_err()
        );
        let many: Vec<_> = (0..=MAX_BLOCKS)
            .map(|_| json!({"type": "text", "text": ""}))
            .collect();
        assert!(Panel::from_json(json!({ "blocks": many })).is_err());
    }

    #[test]
    fn events_round_trip() {
        let event = PanelEvent::Submit {
            form: "f".into(),
            values: BTreeMap::from([("x".to_owned(), json!(true))]),
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["type"], "submit");
        assert_eq!(serde_json::from_value::<PanelEvent>(value).unwrap(), event);
    }
}

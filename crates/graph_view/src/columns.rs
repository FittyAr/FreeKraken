//! Columnas del grafo (GRAPH-03): orden, ancho y visibilidad de cada una,
//! guardados por repo. Las preferencias (`[graph] show_*`) dan la
//! visibilidad por defecto de las columnas de serie; lo que el usuario
//! cambia en un repo se guarda aparte y pesa más. Las columnas de los
//! plugins se identifican por su título.

use std::collections::BTreeMap;

use freekraken_settings::GraphSettings;
use serde::{Deserialize, Serialize};

/// Ancho mínimo de una columna redimensionable.
pub const MIN_WIDTH: f32 = 40.0;
/// Ancho máximo de una columna redimensionable.
pub const MAX_WIDTH: f32 = 800.0;

/// Una columna del grafo.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ColumnId {
    Refs,
    Graph,
    Message,
    Author,
    Date,
    Sha,
    /// Columna de un plugin, por su título.
    Extra(String),
}

impl ColumnId {
    /// Las de serie, en el orden por defecto.
    pub const BUILTIN: [ColumnId; 6] = [
        ColumnId::Refs,
        ColumnId::Graph,
        ColumnId::Message,
        ColumnId::Author,
        ColumnId::Date,
        ColumnId::Sha,
    ];

    /// Clave estable con la que se guarda.
    pub fn key(&self) -> String {
        match self {
            ColumnId::Refs => "refs".into(),
            ColumnId::Graph => "graph".into(),
            ColumnId::Message => "message".into(),
            ColumnId::Author => "author".into(),
            ColumnId::Date => "date".into(),
            ColumnId::Sha => "sha".into(),
            ColumnId::Extra(title) => format!("plugin:{title}"),
        }
    }

    pub fn from_key(key: &str) -> Option<ColumnId> {
        Some(match key {
            "refs" => ColumnId::Refs,
            "graph" => ColumnId::Graph,
            "message" => ColumnId::Message,
            "author" => ColumnId::Author,
            "date" => ColumnId::Date,
            "sha" => ColumnId::Sha,
            other => ColumnId::Extra(other.strip_prefix("plugin:")?.to_owned()),
        })
    }

    /// El mensaje ocupa el espacio libre: no se oculta ni se redimensiona.
    pub fn can_hide(&self) -> bool {
        *self != ColumnId::Message
    }

    /// El ancho del grafo sale del número de carriles y el del mensaje, del
    /// espacio libre.
    pub fn resizable(&self) -> bool {
        !matches!(self, ColumnId::Graph | ColumnId::Message)
    }

    /// Ancho por defecto al 100 % de zoom (`None`: lo calcula la vista).
    pub fn default_width(&self) -> Option<f32> {
        match self {
            ColumnId::Refs => Some(180.0),
            ColumnId::Author => Some(140.0),
            // La fecha con hora no cabe en el ancho de «3 h».
            ColumnId::Date => Some(if crate::format::absolute_dates() {
                136.0
            } else {
                90.0
            }),
            ColumnId::Sha => Some(72.0),
            ColumnId::Graph | ColumnId::Message | ColumnId::Extra(_) => None,
        }
    }

    /// Visibilidad por defecto según las preferencias.
    fn default_visible(&self, settings: &GraphSettings) -> bool {
        match self {
            ColumnId::Refs => settings.show_refs,
            ColumnId::Author => settings.show_author,
            ColumnId::Date => settings.show_date,
            ColumnId::Sha => settings.show_sha,
            ColumnId::Graph | ColumnId::Message | ColumnId::Extra(_) => true,
        }
    }
}

/// Columna ya resuelta: en orden, con su ancho y si se ve.
#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub id: ColumnId,
    /// Ancho al 100 % de zoom; `None` para el grafo y el mensaje.
    pub width: Option<f32>,
    pub visible: bool,
}

/// Lo que el usuario cambió en las columnas de un repo.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColumnLayout {
    /// Claves en el orden elegido. Las que falten van al final.
    pub order: Vec<String>,
    /// Ancho elegido por clave.
    pub widths: BTreeMap<String, f32>,
    /// Visibilidad elegida por clave (pesa más que las preferencias).
    pub visible: BTreeMap<String, bool>,
}

// Los anchos están acotados (nunca NaN): la igualdad es total.
impl Eq for ColumnLayout {}

impl ColumnLayout {
    /// Lee lo guardado. Un texto que no se entiende vale como vacío.
    pub fn from_json(json: &str) -> ColumnLayout {
        serde_json::from_str(json).unwrap_or_default()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn is_empty(&self) -> bool {
        *self == ColumnLayout::default()
    }

    /// Todas las columnas (las de serie y las de los plugins con título
    /// `extra` y su ancho), en orden.
    pub fn resolve(&self, settings: &GraphSettings, extra: &[(String, f32)]) -> Vec<Column> {
        let mut all: Vec<(ColumnId, Option<f32>)> = ColumnId::BUILTIN
            .iter()
            .map(|id| (id.clone(), id.default_width()))
            .chain(
                extra
                    .iter()
                    .map(|(title, width)| (ColumnId::Extra(title.clone()), Some(*width))),
            )
            .collect();
        let rank = |id: &ColumnId| {
            let key = id.key();
            self.order
                .iter()
                .position(|k| *k == key)
                .unwrap_or(usize::MAX)
        };
        // Orden estable: las que el usuario colocó, por su puesto; el
        // resto, detrás y en su orden por defecto.
        all.sort_by_key(|(id, _)| rank(id));
        all.into_iter()
            .map(|(id, default)| {
                let key = id.key();
                let width = default.map(|w| {
                    self.widths
                        .get(&key)
                        .copied()
                        .filter(|_| id.resizable())
                        .unwrap_or(w)
                });
                let visible = !id.can_hide()
                    || self
                        .visible
                        .get(&key)
                        .copied()
                        .unwrap_or_else(|| id.default_visible(settings));
                Column { id, width, visible }
            })
            .collect()
    }

    /// Muestra u oculta `id`.
    pub fn toggle(&mut self, id: &ColumnId, settings: &GraphSettings, extra: &[(String, f32)]) {
        if !id.can_hide() {
            return;
        }
        let shown = self
            .resolve(settings, extra)
            .into_iter()
            .find(|c| c.id == *id)
            .is_none_or(|c| c.visible);
        self.visible.insert(id.key(), !shown);
    }

    /// Fija el ancho de `id`, dentro de los límites.
    pub fn set_width(&mut self, id: &ColumnId, width: f32) {
        if id.resizable() {
            self.widths
                .insert(id.key(), width.clamp(MIN_WIDTH, MAX_WIDTH));
        }
    }

    /// Coloca `moved` en el sitio de `target` (las demás se corren).
    pub fn move_column(
        &mut self,
        moved: &ColumnId,
        target: &ColumnId,
        settings: &GraphSettings,
        extra: &[(String, f32)],
    ) {
        if moved == target {
            return;
        }
        let mut keys: Vec<String> = self
            .resolve(settings, extra)
            .into_iter()
            .map(|c| c.id.key())
            .collect();
        let (moved, target) = (moved.key(), target.key());
        let (Some(from), Some(to)) = (
            keys.iter().position(|k| *k == moved),
            keys.iter().position(|k| *k == target),
        ) else {
            return;
        };
        let key = keys.remove(from);
        keys.insert(to, key);
        self.order = keys;
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn keys(columns: &[Column]) -> Vec<String> {
        columns
            .iter()
            .filter(|c| c.visible)
            .map(|c| c.id.key())
            .collect()
    }

    #[test]
    fn defaults_follow_the_preferences() {
        let mut settings = GraphSettings::default();
        let layout = ColumnLayout::default();
        assert_eq!(
            keys(&layout.resolve(&settings, &[])),
            ["refs", "graph", "message", "author", "date", "sha"]
        );
        settings.show_sha = false;
        settings.show_refs = false;
        let extra = [("CI".to_owned(), 60.0)];
        let columns = layout.resolve(&settings, &extra);
        assert_eq!(
            keys(&columns),
            ["graph", "message", "author", "date", "plugin:CI"]
        );
        assert_eq!(columns.last().unwrap().width, Some(60.0));
    }

    #[test]
    fn reorder_resize_and_hide_are_kept_per_layout() {
        let settings = GraphSettings::default();
        let extra = [("CI".to_owned(), 60.0)];
        let mut layout = ColumnLayout::default();
        layout.move_column(&ColumnId::Sha, &ColumnId::Refs, &settings, &extra);
        layout.move_column(
            &ColumnId::Extra("CI".into()),
            &ColumnId::Graph,
            &settings,
            &extra,
        );
        layout.toggle(&ColumnId::Date, &settings, &extra);
        layout.toggle(&ColumnId::Message, &settings, &extra);
        layout.set_width(&ColumnId::Author, 10.0);
        layout.set_width(&ColumnId::Graph, 300.0);
        layout.set_width(&ColumnId::Extra("CI".into()), 120.0);

        let restored = ColumnLayout::from_json(&layout.to_json());
        assert_eq!(restored, layout);
        let columns = restored.resolve(&settings, &extra);
        assert_eq!(
            keys(&columns),
            ["sha", "refs", "plugin:CI", "graph", "message", "author"]
        );
        let width = |id: ColumnId| columns.iter().find(|c| c.id == id).unwrap().width;
        assert_eq!(width(ColumnId::Author), Some(MIN_WIDTH));
        assert_eq!(width(ColumnId::Graph), None);
        assert_eq!(width(ColumnId::Extra("CI".into())), Some(120.0));

        // Lo elegido en el repo pesa más que las preferencias.
        let mut hide_sha = settings.clone();
        hide_sha.show_sha = false;
        let mut forced = restored.clone();
        forced.toggle(&ColumnId::Sha, &hide_sha, &extra);
        assert!(keys(&forced.resolve(&hide_sha, &extra)).contains(&"sha".to_owned()));
        let mut shown = restored.clone();
        shown.toggle(&ColumnId::Date, &settings, &extra);
        assert!(keys(&shown.resolve(&settings, &extra)).contains(&"date".to_owned()));
    }

    #[test]
    fn unknown_or_broken_data_is_ignored() {
        assert!(ColumnLayout::from_json("no es json").is_empty());
        let layout = ColumnLayout::from_json(r#"{"order":["sha","nada","message"]}"#);
        let settings = GraphSettings::default();
        assert_eq!(
            keys(&layout.resolve(&settings, &[])),
            ["sha", "message", "refs", "graph", "author", "date"]
        );
        assert_eq!(
            ColumnId::from_key("plugin:CI"),
            Some(ColumnId::Extra("CI".into()))
        );
        assert_eq!(ColumnId::from_key("otra"), None);
    }
}

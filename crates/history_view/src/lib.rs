//! Historial de un archivo y blame (HIST-01, HIST-02).
//!
//! [`FileHistoryView`] lista los commits que tocaron el archivo, siguiendo
//! renombres, y muestra el diff del seleccionado. [`BlameView`] anota cada
//! línea con el commit que la introdujo.

extern crate gpui_kit as gpui;

mod blame;
mod history;

pub use blame::BlameView;
pub use history::FileHistoryView;

use freekraken_git::Oid;
use gpui::{App, KeyBinding, actions};

/// Contexto de teclado del historial.
pub const HISTORY_CONTEXT: &str = "FileHistory";
/// Contexto de teclado del blame.
pub const BLAME_CONTEXT: &str = "Blame";

actions!(file_history, [SelectPrevious, SelectNext, Close]);

/// Registra los atajos.
pub fn init(cx: &mut App) {
    for ctx in [HISTORY_CONTEXT, BLAME_CONTEXT] {
        cx.bind_keys([
            KeyBinding::new("escape", Close, Some(ctx)),
            KeyBinding::new("up", SelectPrevious, Some(ctx)),
            KeyBinding::new("down", SelectNext, Some(ctx)),
            KeyBinding::new("k", SelectPrevious, Some(ctx)),
            KeyBinding::new("j", SelectNext, Some(ctx)),
        ]);
    }
}

/// Eventos de las vistas de historial y blame.
#[derive(Debug, Clone, PartialEq)]
pub enum HistoryEvent {
    /// La vista se cerró.
    Closed,
    /// El usuario quiere ver este commit en el grafo.
    ShowCommit(Oid),
    /// Evento del diff embebido que el workspace debe atender.
    Diff(freekraken_diff_view::DiffViewEvent),
    /// El blame cambió el color por autor o la anotación por línea: se
    /// guarda para la próxima vez (HIST-02).
    BlameSettingsChanged(freekraken_settings::BlameSettings),
}

#[cfg(test)]
mod tests;

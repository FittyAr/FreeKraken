//! Vista Jujutsu de un repo colocado (JJ-01, JJ-02).
//!
//! [`JjView`] muestra el grafo de changes con su id, descripción, autor,
//! bookmarks, conflictos y el working copy commit; el detalle del change
//! elegido con sus archivos (el diff reutiliza [`freekraken_diff_view`]); y el
//! operation log. Las mutaciones pasan por [`freekraken_jj_cli::JjBackend`],
//! una a la vez. La vista Git del mismo repo sigue intacta: el workspace
//! alterna entre las dos.

extern crate gpui_kit as gpui;

mod rows;
mod split;
mod view;

pub use rows::{ChangeRow, layout_changes, undo_label};
pub use view::{JjView, JjViewEvent};

use gpui::{App, KeyBinding, actions};

/// Contexto de teclado de la vista jj.
pub const JJ_CONTEXT: &str = "JjView";

actions!(jj_view, [SelectPrevious, SelectNext, CloseDiff]);

/// Registra los atajos.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevious, Some(JJ_CONTEXT)),
        KeyBinding::new("down", SelectNext, Some(JJ_CONTEXT)),
        KeyBinding::new("k", SelectPrevious, Some(JJ_CONTEXT)),
        KeyBinding::new("j", SelectNext, Some(JJ_CONTEXT)),
        KeyBinding::new("escape", CloseDiff, Some(JJ_CONTEXT)),
    ]);
}

#[cfg(test)]
mod tests;

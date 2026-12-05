//! Acciones globales y atajos por defecto (ver docs/UI.md §14).

use gpui_kit::{App, KeyBinding, actions};

/// Contexto de teclado de la ventana principal.
pub const CONTEXT: &str = "Workspace";

actions!(
    freekraken,
    [
        Quit,
        ToggleLeftPanel,
        ToggleRightPanel,
        ToggleActivityLog,
        ToggleTheme,
        ToggleFullscreen,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        OpenRepository,
        CloseTab,
        NextTab,
        PreviousTab,
        Refresh,
        FocusFilter,
        ToggleCommandPalette,
        QuickOpen,
    ]
);

/// Tecla modificadora principal: ⌘ en macOS y Ctrl en el resto.
macro_rules! primary {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}

/// Registra los atajos y las acciones que no dependen de una ventana.
pub fn init(cx: &mut App) {
    let ctx = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new(primary!("q"), Quit, None),
        KeyBinding::new(primary!("j"), ToggleLeftPanel, ctx),
        KeyBinding::new(primary!("shift-j"), ToggleRightPanel, ctx),
        KeyBinding::new(primary!("="), ZoomIn, ctx),
        KeyBinding::new(primary!("+"), ZoomIn, ctx),
        KeyBinding::new(primary!("-"), ZoomOut, ctx),
        KeyBinding::new(primary!("0"), ZoomReset, ctx),
        KeyBinding::new("f11", ToggleFullscreen, ctx),
        KeyBinding::new(primary!("o"), OpenRepository, ctx),
        KeyBinding::new(primary!("w"), CloseTab, ctx),
        KeyBinding::new("ctrl-tab", NextTab, ctx),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, ctx),
        KeyBinding::new("f5", Refresh, ctx),
        KeyBinding::new(primary!("r"), Refresh, ctx),
        KeyBinding::new(primary!("alt-f"), FocusFilter, ctx),
        KeyBinding::new(primary!("shift-p"), ToggleCommandPalette, ctx),
        KeyBinding::new(primary!("p"), QuickOpen, ctx),
    ]);
    freekraken_graph_view::init(cx);
    freekraken_diff_view::init(cx);
    freekraken_history_view::init(cx);
    cx.on_action(|_: &Quit, cx| cx.quit());
}

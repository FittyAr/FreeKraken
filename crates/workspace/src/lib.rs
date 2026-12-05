//! Vista raíz de FreeKraken (Fase 0).
//!
//! Estructura de la ventana (docs/UI.md §1): barra de pestañas, barra de
//! herramientas, panel izquierdo | área central | panel derecho, Activity Log
//! opcional y barra de estado.

extern crate gpui_kit as gpui;

pub mod actions;
mod detail;
mod home;
mod services;
mod sidebar;
mod tabs;
mod tree;
mod view;

pub use actions::{CONTEXT, init};
pub use services::Services;
pub use view::Workspace;
